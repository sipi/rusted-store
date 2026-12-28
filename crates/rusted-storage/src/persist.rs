//! Persistance : journal d'écriture anticipée (WAL) et points de contrôle.
//!
//! Le magasin vit en mémoire ; le répertoire de données ne sert qu'à le reconstruire.
//!
//! ```text
//! LOCK              verrou consultatif : un seul processus ouvre le répertoire
//! checkpoint.bin    dernier point de contrôle complet, de numéro n
//! wal-n.log         transactions validées depuis ce point de contrôle
//! ```
//!
//! * **Journal** — chaque transaction validée y ajoute un enregistrement
//!   `longueur u32 | CRC-32 u32 | charge`. La charge contient les entrées de
//!   dictionnaire créées depuis l'enregistrement précédent puis les modifications
//!   ([`Change`]) de la transaction. Le dictionnaire n'attribuant ses identifiants qu'en
//!   ordre croissant, rejouer les enregistrements dans l'ordre restitue les mêmes
//!   identifiants.
//! * **Point de contrôle** — dictionnaire complet, index SPO et GSPO, graphes nommés,
//!   CRC global. Il est écrit dans un fichier temporaire, synchronisé, puis renommé :
//!   il est complet ou absent. Les sept autres index sont reconstruits par tri à
//!   l'ouverture.
//! * **Reprise** — charger le point de contrôle, rejouer le journal de même numéro et
//!   s'arrêter au premier enregistrement incomplet ou altéré : c'est la trace d'une
//!   écriture interrompue, dont la transaction n'avait pas été acquittée.

use crate::dict::{DictWriter, Dictionary};
use crate::id::{self, Id};
use crate::journal::{self, JournalPosition, JournalState};
use crate::lsm::Key;
use crate::state::State;
use crate::storage::{Change, CommitHook, JournalFiles, Storage, StorageError};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const CHECKPOINT_MAGIC: &[u8; 8] = b"RSTDCKPT";
const WAL_MAGIC: &[u8; 8] = b"RSTDWAL\n";
/// Version du format des fichiers ; toute autre valeur est refusée à l'ouverture.
const FORMAT_VERSION: u32 = 1;
pub(crate) const WAL_HEADER_LEN: u64 = 8 + 4 + 8;
const CHECKPOINT_FILE: &str = "checkpoint.bin";
const CHECKPOINT_TMP: &str = "checkpoint.tmp";
const LOCK_FILE: &str = "LOCK";

/// Réglages de la persistance.
#[derive(Debug, Clone, Copy)]
pub struct PersistOptions {
    /// Synchronise le journal sur le disque (`fsync`) à chaque validation. Sans cela,
    /// une transaction acquittée peut être perdue lors d'une panne du système (pas
    /// lors d'un simple arrêt du processus).
    pub sync: bool,
    /// Taille du journal au-delà de laquelle la validation suivante écrit un point de
    /// contrôle.
    pub checkpoint_wal_bytes: u64,
}

impl Default for PersistOptions {
    fn default() -> Self {
        Self { sync: true, checkpoint_wal_bytes: 64 << 20 }
    }
}

// ----- CRC-32 (IEEE 802.3), par tranches de huit octets -----------------------------

const fn crc_tables() -> [[u32; 256]; 8] {
    let mut tables = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        tables[0][i] = c;
        i += 1;
    }
    let mut t = 1;
    while t < 8 {
        let mut i = 0;
        while i < 256 {
            let previous = tables[t - 1][i];
            tables[t][i] = (previous >> 8) ^ tables[0][(previous & 0xFF) as usize];
            i += 1;
        }
        t += 1;
    }
    tables
}

static CRC_TABLES: [[u32; 256]; 8] = crc_tables();

/// Poursuit le calcul d'un CRC (valeur interne, initialisée à `!0`) : le CRC de ce qui a
/// été présenté par morceaux est le complément de la valeur finale ([`crc32`]).
pub fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let low = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) ^ crc;
        let high = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        crc = CRC_TABLES[7][(low & 0xFF) as usize]
            ^ CRC_TABLES[6][((low >> 8) & 0xFF) as usize]
            ^ CRC_TABLES[5][((low >> 16) & 0xFF) as usize]
            ^ CRC_TABLES[4][(low >> 24) as usize]
            ^ CRC_TABLES[3][(high & 0xFF) as usize]
            ^ CRC_TABLES[2][((high >> 8) & 0xFF) as usize]
            ^ CRC_TABLES[1][((high >> 16) & 0xFF) as usize]
            ^ CRC_TABLES[0][(high >> 24) as usize];
    }
    for &byte in chunks.remainder() {
        crc = CRC_TABLES[0][((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

/// CRC-32 d'une suite d'octets.
pub fn crc32(bytes: &[u8]) -> u32 {
    !crc32_update(!0, bytes)
}

/// Écrivain calculant le CRC de ce qu'il transmet.
pub(crate) struct CrcWriter<W: Write> {
    pub(crate) inner: W,
    pub(crate) crc: u32,
}

impl<W: Write> Write for CrcWriter<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buffer)?;
        self.crc = crc32_update(self.crc, &buffer[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

// ----- encodage ----------------------------------------------------------------------

pub(crate) fn put_u64(out: &mut impl Write, value: u64) -> io::Result<()> {
    out.write_all(&value.to_le_bytes())
}

pub(crate) fn put_varint(out: &mut impl Write, mut value: u64) -> io::Result<()> {
    let mut buffer = [0u8; 10];
    let mut length = 0;
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            buffer[length] = byte;
            length += 1;
            break;
        }
        buffer[length] = byte | 0x80;
        length += 1;
    }
    out.write_all(&buffer[..length])
}

pub(crate) fn put_keys<const N: usize>(out: &mut impl Write, keys: &[Key<N>]) -> io::Result<()> {
    put_varint(out, keys.len() as u64)?;
    for key in keys {
        for &component in key {
            put_u64(out, component)?;
        }
    }
    Ok(())
}

pub(crate) fn corrupted(message: &str) -> StorageError {
    StorageError::Corrupted(message.to_owned())
}

/// Lecteur d'une zone d'octets ; toute lecture au-delà de la fin est une corruption.
pub(crate) struct Reader<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) position: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    pub(crate) fn take(&mut self, length: usize) -> Result<&'a [u8], StorageError> {
        let end = self.position.checked_add(length).filter(|&end| end <= self.bytes.len());
        let end = end.ok_or_else(|| corrupted("fin de zone inattendue"))?;
        let slice = &self.bytes[self.position..end];
        self.position = end;
        Ok(slice)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, StorageError> {
        Ok(self.take(1)?[0])
    }

    pub(crate) fn u32(&mut self) -> Result<u32, StorageError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub(crate) fn u64(&mut self) -> Result<u64, StorageError> {
        let bytes = self.take(8)?;
        let mut array = [0u8; 8];
        array.copy_from_slice(bytes);
        Ok(u64::from_le_bytes(array))
    }

    pub(crate) fn varint(&mut self) -> Result<u64, StorageError> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.u8()?;
            value |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(corrupted("entier de longueur variable trop long"))
    }

    /// Nombre d'éléments de `size` octets annoncé ; refusé s'il dépasse ce qui reste.
    pub(crate) fn count(&mut self, size: usize) -> Result<usize, StorageError> {
        let count = self.varint()?;
        let remaining = (self.bytes.len() - self.position) as u64;
        if count.checked_mul(size as u64).is_none_or(|total| total > remaining) {
            return Err(corrupted("nombre d'éléments incohérent"));
        }
        Ok(count as usize)
    }

    pub(crate) fn keys<const N: usize>(&mut self) -> Result<Vec<Key<N>>, StorageError> {
        let count = self.count(N * 8)?;
        let mut keys = Vec::with_capacity(count);
        for _ in 0..count {
            let mut key = [0u64; N];
            for component in &mut key {
                *component = self.u64()?;
            }
            keys.push(key);
        }
        Ok(keys)
    }

    pub(crate) fn is_at_end(&self) -> bool {
        self.position == self.bytes.len()
    }
}

// ----- dictionnaire ------------------------------------------------------------------

/// Nombre d'entrées du dictionnaire déjà enregistrées sur le disque.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Watermark {
    strings: u64,
    datatypes: u64,
    langs: u64,
    triples: u64,
}

impl Watermark {
    fn of(dictionary: &Dictionary) -> Self {
        Self {
            strings: dictionary.string_count(),
            datatypes: dictionary.datatype_count(),
            langs: dictionary.lang_count(),
            triples: dictionary.triple_count(),
        }
    }
}

/// Écrit les entrées du dictionnaire comprises entre deux niveaux.
fn write_dictionary(
    out: &mut impl Write,
    dictionary: &Dictionary,
    from: Watermark,
    to: Watermark,
) -> io::Result<()> {
    put_u64(out, dictionary.bnode_counter())?;
    put_varint(out, from.strings)?;
    put_varint(out, to.strings - from.strings)?;
    for string in from.strings..to.strings {
        let text = dictionary.try_str(string).ok_or_else(|| io::Error::other("chaîne du dictionnaire non publiée"))?;
        put_varint(out, text.len() as u64)?;
        out.write_all(text.as_bytes())?;
    }
    put_varint(out, from.datatypes)?;
    put_varint(out, to.datatypes - from.datatypes)?;
    for datatype in from.datatypes..to.datatypes {
        put_varint(out, dictionary.datatype_string(datatype))?;
    }
    put_varint(out, from.langs)?;
    put_varint(out, to.langs - from.langs)?;
    for lang in from.langs..to.langs {
        put_varint(out, dictionary.lang_string(lang))?;
    }
    put_varint(out, from.triples)?;
    put_varint(out, to.triples - from.triples)?;
    for triple in from.triples..to.triples {
        for component in dictionary.triple(triple) {
            put_u64(out, component)?;
        }
    }
    Ok(())
}

/// Relit des entrées de dictionnaire et vérifie qu'elles reçoivent les identifiants
/// qu'elles avaient à l'écriture.
fn read_dictionary(
    reader: &mut Reader<'_>,
    dictionary: &Dictionary,
    writer: &mut DictWriter,
) -> Result<(), StorageError> {
    let bnode_counter = reader.u64()?;
    let mut interner = dictionary.interner(writer);
    let first = reader.varint()?;
    let count = reader.count(1)? as u64;
    for expected in first..first.saturating_add(count) {
        let length = reader.varint()?;
        let length = usize::try_from(length).map_err(|_| corrupted("longueur de chaîne incohérente"))?;
        let text = std::str::from_utf8(reader.take(length)?).map_err(|_| corrupted("chaîne non UTF-8"))?;
        if interner.string(text) != expected {
            return Err(corrupted("identifiant de chaîne inattendu"));
        }
    }
    let strings = dictionary.string_count();
    let first = reader.varint()?;
    let count = reader.count(1)? as u64;
    for expected in first..first.saturating_add(count) {
        let string = reader.varint()?;
        if string >= strings || interner.restore_datatype(string) != expected {
            return Err(corrupted("type de données inattendu"));
        }
    }
    let first = reader.varint()?;
    let count = reader.count(1)? as u64;
    for expected in first..first.saturating_add(count) {
        let string = reader.varint()?;
        if string >= strings || interner.restore_lang(string) != expected {
            return Err(corrupted("étiquette de langue inattendue"));
        }
    }
    let first = reader.varint()?;
    let count = reader.count(24)? as u64;
    for expected in first..first.saturating_add(count) {
        let (s, p, o) = (reader.u64()?, reader.u64()?, reader.u64()?);
        if id::payload(interner.triple(s, p, o)) != expected {
            return Err(corrupted("terme-triplet inattendu"));
        }
    }
    drop(interner);
    dictionary.set_bnode_counter(bnode_counter);
    Ok(())
}

/// Passe les entrées de dictionnaire d'un enregistrement sans les interpréter.
fn skip_dictionary(reader: &mut Reader<'_>) -> Result<(), StorageError> {
    reader.u64()?;
    reader.varint()?;
    for _ in 0..reader.count(1)? {
        let length = reader.varint()?;
        let length = usize::try_from(length).map_err(|_| corrupted("longueur de chaîne incohérente"))?;
        reader.take(length)?;
    }
    for _ in 0..2 {
        reader.varint()?;
        for _ in 0..reader.count(1)? {
            reader.varint()?;
        }
    }
    reader.varint()?;
    let triples = reader.count(24)?;
    reader.take(triples * 24)?;
    Ok(())
}

/// Les modifications que porte la charge d'un enregistrement du journal.
fn record_changes(payload: &[u8]) -> Result<Vec<Change>, StorageError> {
    let mut reader = Reader::new(payload);
    skip_dictionary(&mut reader)?;
    let changes = read_changes(&mut reader)?;
    if !reader.is_at_end() {
        return Err(corrupted("journal : enregistrement trop long"));
    }
    for change in &changes {
        check_change(change)?;
    }
    Ok(changes)
}

/// Format d'un fichier de journal du mode mémoire, pour sa relecture.
fn journal_format(_files: &JournalFiles, sequence: u64, seed: u64) -> journal::Format {
    journal::Format { header: wal_header(sequence), seed, changes: record_changes }
}

// ----- modifications -----------------------------------------------------------------

pub(crate) fn write_changes(out: &mut impl Write, changes: &[Change]) -> io::Result<()> {
    put_varint(out, changes.len() as u64)?;
    for change in changes {
        match change {
            Change::Triples { adds, dels } => {
                out.write_all(&[0])?;
                put_keys(out, adds)?;
                put_keys(out, dels)?;
            }
            Change::Quads { adds, dels } => {
                out.write_all(&[1])?;
                put_keys(out, adds)?;
                put_keys(out, dels)?;
            }
            Change::Graphs { adds, dels } => {
                out.write_all(&[2])?;
                for graphs in [adds, dels] {
                    put_varint(out, graphs.len() as u64)?;
                    for &graph in graphs {
                        put_u64(out, graph)?;
                    }
                }
            }
            Change::ClearDefault => out.write_all(&[3])?,
            Change::ClearNamed => out.write_all(&[4])?,
        }
    }
    Ok(())
}

pub(crate) fn read_changes(reader: &mut Reader<'_>) -> Result<Vec<Change>, StorageError> {
    let count = reader.count(1)?;
    let mut changes = Vec::with_capacity(count);
    for _ in 0..count {
        changes.push(match reader.u8()? {
            0 => Change::Triples { adds: reader.keys()?, dels: reader.keys()? },
            1 => Change::Quads { adds: reader.keys()?, dels: reader.keys()? },
            2 => {
                let adds: Vec<Key<1>> = reader.keys()?;
                let dels: Vec<Key<1>> = reader.keys()?;
                let flat = |keys: Vec<Key<1>>| -> Vec<Id> { keys.into_iter().map(|[g]| g).collect() };
                Change::Graphs { adds: flat(adds), dels: flat(dels) }
            }
            3 => Change::ClearDefault,
            4 => Change::ClearNamed,
            _ => return Err(corrupted("modification de nature inconnue")),
        });
    }
    Ok(changes)
}

/// Vérifie qu'un lot est trié sans doublon, condition des index.
fn check_sorted<const N: usize>(keys: &[Key<N>]) -> Result<(), StorageError> {
    if keys.windows(2).all(|pair| pair[0] < pair[1]) {
        Ok(())
    } else {
        Err(corrupted("clés non triées"))
    }
}

pub(crate) fn check_change(change: &Change) -> Result<(), StorageError> {
    match change {
        Change::Triples { adds, dels } => check_sorted(adds).and(check_sorted(dels)),
        Change::Quads { adds, dels } => check_sorted(adds).and(check_sorted(dels)),
        Change::Graphs { adds, dels } => {
            let sorted = |graphs: &[Id]| graphs.windows(2).all(|pair| pair[0] < pair[1]);
            if sorted(adds) && sorted(dels) { Ok(()) } else { Err(corrupted("graphes non triés")) }
        }
        Change::ClearDefault | Change::ClearNamed => Ok(()),
    }
}

// ----- point de contrôle -------------------------------------------------------------

/// Écrit un point de contrôle ; renvoie sa somme de contrôle.
fn write_checkpoint_file(path: &Path, sequence: u64, dictionary: &Dictionary, state: &State) -> io::Result<u32> {
    let file = File::create(path)?;
    let mut out = BufWriter::with_capacity(1 << 20, CrcWriter { inner: file, crc: !0 });
    out.write_all(CHECKPOINT_MAGIC)?;
    out.write_all(&FORMAT_VERSION.to_le_bytes())?;
    put_u64(&mut out, sequence)?;
    write_dictionary(&mut out, dictionary, Watermark::default(), Watermark::of(dictionary))?;
    put_varint(&mut out, state.graph_names().count() as u64)?;
    for graph in state.graph_names() {
        put_u64(&mut out, graph)?;
    }
    put_varint(&mut out, state.spo.len() as u64)?;
    for key in state.spo.iter() {
        for component in key {
            put_u64(&mut out, component)?;
        }
    }
    put_varint(&mut out, state.gspo.len() as u64)?;
    for key in state.gspo.iter() {
        for component in key {
            put_u64(&mut out, component)?;
        }
    }
    let mut writer = out.into_inner().map_err(|e| e.into_error())?;
    let crc = !writer.crc;
    writer.inner.write_all(&crc.to_le_bytes())?;
    writer.inner.sync_all()?;
    Ok(crc)
}

/// Charge un point de contrôle ; renvoie son numéro et sa somme de contrôle.
fn read_checkpoint(
    bytes: &[u8],
    dictionary: &Dictionary,
    writer: &mut DictWriter,
    state: &mut State,
) -> Result<(u64, u32), StorageError> {
    if bytes.len() < 8 + 4 + 8 + 4 || &bytes[..8] != CHECKPOINT_MAGIC {
        return Err(corrupted("point de contrôle : en-tête invalide"));
    }
    let (body, tail) = bytes.split_at(bytes.len() - 4);
    let crc = u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]);
    if crc32(body) != crc {
        return Err(corrupted("point de contrôle : somme de contrôle invalide"));
    }
    let mut reader = Reader::new(&body[8..]);
    let version = reader.u32()?;
    if version != FORMAT_VERSION {
        return Err(StorageError::Corrupted(format!(
            "point de contrôle : version de format {version} non prise en charge (attendue : {FORMAT_VERSION})"
        )));
    }
    let sequence = reader.u64()?;
    read_dictionary(&mut reader, dictionary, writer)?;
    let graphs: Vec<Key<1>> = reader.keys()?;
    let triples: Vec<Key<3>> = reader.keys()?;
    let quads: Vec<Key<4>> = reader.keys()?;
    if !reader.is_at_end() {
        return Err(corrupted("point de contrôle : données excédentaires"));
    }
    check_sorted(&graphs)?;
    check_sorted(&triples)?;
    check_sorted(&quads)?;
    state.apply_triples(triples, Vec::new())?;
    state.apply_quads(quads, Vec::new())?;
    state.apply_graphs(graphs, Vec::new())?;
    Ok((sequence, crc))
}

// ----- journal -----------------------------------------------------------------------

pub(crate) fn wal_name(sequence: u64) -> String {
    format!("wal-{sequence}.log")
}

fn wal_header(sequence: u64) -> Vec<u8> {
    let mut header = Vec::with_capacity(WAL_HEADER_LEN as usize);
    header.extend_from_slice(WAL_MAGIC);
    header.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    header.extend_from_slice(&sequence.to_le_bytes());
    header
}

/// Rejoue un journal ; renvoie la longueur de sa partie valide (0 si l'en-tête même
/// est incomplet) et le condensé de ses enregistrements, parti de `seed` (voir
/// [`crate::journal`]).
fn replay_wal(
    bytes: &[u8],
    sequence: u64,
    seed: u64,
    dictionary: &Dictionary,
    writer: &mut DictWriter,
    state: &mut State,
) -> Result<(u64, u64), StorageError> {
    let header_len = WAL_HEADER_LEN as usize;
    if bytes.len() < header_len {
        // Création interrompue : rien n'a pu y être validé.
        return Ok((0, seed));
    }
    if bytes[..header_len] != wal_header(sequence)[..] {
        return Err(corrupted("journal : en-tête invalide"));
    }
    let mut position = header_len;
    let mut digest = seed;
    loop {
        let Some(header) = bytes.get(position..position + 8) else { break };
        let length = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let crc = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        let Some(payload) = bytes.get(position + 8..position + 8 + length) else { break };
        // Un enregistrement n'est jamais vide : une fin de fichier remplie de zéros
        // (allongement du fichier sans ses données, lors d'une panne) n'en est pas un.
        if length == 0 || crc32(payload) != crc {
            break;
        }
        // L'enregistrement est intact : une incohérence serait une vraie corruption.
        let mut reader = Reader::new(payload);
        read_dictionary(&mut reader, dictionary, writer)?;
        let changes = read_changes(&mut reader)?;
        if !reader.is_at_end() {
            return Err(corrupted("journal : enregistrement trop long"));
        }
        for change in changes {
            check_change(&change)?;
            change.apply(state)?;
        }
        position += 8 + length;
        digest = journal::chain(digest, length as u32, crc);
    }
    Ok((position as u64, digest))
}

/// Journal et points de contrôle d'un répertoire de données.
struct Persistence {
    directory: PathBuf,
    options: PersistOptions,
    /// Verrou du répertoire, relâché à la fermeture du fichier.
    _lock: File,
    wal: File,
    wal_len: u64,
    sequence: u64,
    watermark: Watermark,
    /// Condensé de départ du journal courant, et condensé de ses enregistrements (voir
    /// [`crate::journal`]).
    seed: u64,
    digest: u64,
    /// Après un point de contrôle dont le journal n'a pas pu être créé, le magasin
    /// refuse d'écrire jusqu'à sa réouverture : ce qu'il écrirait encore irait dans
    /// l'ancien journal, que la réouverture ignore.
    poisoned: Option<String>,
}

fn sync_directory(directory: &Path) {
    // Rend durable le renommage ; sans effet là où un répertoire ne s'ouvre pas.
    if let Ok(handle) = File::open(directory) {
        let _ = handle.sync_all();
    }
}

fn create_wal(directory: &Path, sequence: u64) -> io::Result<File> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(directory.join(wal_name(sequence)))?;
    file.write_all(&wal_header(sequence))?;
    file.sync_all()?;
    sync_directory(directory);
    Ok(file)
}

impl Persistence {
    fn append(&mut self, dictionary: &Dictionary, changes: &[Change]) -> Result<(), StorageError> {
        let to = Watermark::of(dictionary);
        let mut record = vec![0u8; 8];
        write_dictionary(&mut record, dictionary, self.watermark, to)?;
        write_changes(&mut record, changes)?;
        let Ok(length) = u32::try_from(record.len() - 8) else {
            return Err(corrupted("transaction trop volumineuse pour le journal"));
        };
        let crc = crc32(&record[8..]);
        record[..4].copy_from_slice(&length.to_le_bytes());
        record[4..8].copy_from_slice(&crc.to_le_bytes());
        let written = self.wal.write_all(&record).and_then(|()| {
            if self.options.sync { self.wal.sync_data() } else { Ok(()) }
        });
        if let Err(error) = written {
            // Efface l'enregistrement partiel : la transaction n'est pas validée.
            let _ = self.wal.set_len(self.wal_len);
            let _ = self.wal.seek(SeekFrom::Start(self.wal_len));
            return Err(error.into());
        }
        self.wal_len += record.len() as u64;
        self.watermark = to;
        self.digest = journal::chain(self.digest, length, crc);
        Ok(())
    }

    fn write_checkpoint(&mut self, dictionary: &Dictionary, state: &State) -> Result<(), StorageError> {
        let sequence = self.sequence + 1;
        let watermark = Watermark::of(dictionary);
        let temporary = self.directory.join(CHECKPOINT_TMP);
        let crc = write_checkpoint_file(&temporary, sequence, dictionary, state)?;
        fs::rename(&temporary, self.directory.join(CHECKPOINT_FILE))?;
        sync_directory(&self.directory);
        // À partir d'ici le point de contrôle fait foi : il contient l'état `state`, et
        // l'ancien journal est caduc — ce qui y serait encore écrit serait perdu à la
        // réouverture. Les positions partent désormais du début du journal qui le suit,
        // d'un condensé qui désigne ce point de contrôle.
        let created = create_wal(&self.directory, sequence);
        let previous = std::mem::replace(&mut self.sequence, sequence);
        self.wal_len = WAL_HEADER_LEN;
        self.watermark = watermark;
        self.seed = journal::memory_seed(sequence, crc);
        self.digest = self.seed;
        match created {
            Ok(wal) => {
                self.wal = wal;
                let _ = fs::remove_file(self.directory.join(wal_name(previous)));
                Ok(())
            }
            // Sans journal où écrire la suite, le magasin refuse d'écrire jusqu'à sa
            // réouverture, qui recréera ce journal.
            Err(error) => {
                self.poisoned = Some(format!("le journal qui suit le point de contrôle n'a pas pu être créé ({error})"));
                Err(error.into())
            }
        }
    }

    /// Erreur si le magasin doit être rouvert avant toute écriture.
    fn check_writable(&self) -> Result<(), StorageError> {
        match &self.poisoned {
            Some(message) => Err(StorageError::Io(io::Error::other(format!(
                "le magasin doit être rouvert avant toute écriture : {message}"
            )))),
            None => Ok(()),
        }
    }
}

impl CommitHook for Persistence {
    fn on_commit(
        &mut self,
        dictionary: &Dictionary,
        _writer: &mut DictWriter,
        state: &mut State,
        changes: Option<&[Change]>,
    ) -> Result<(), StorageError> {
        self.check_writable()?;
        match changes {
            Some(changes) if self.wal_len < self.options.checkpoint_wal_bytes => {
                self.append(dictionary, changes)
            }
            _ => match self.write_checkpoint(dictionary, state) {
                // Le point de contrôle est en place, et il contient cette transaction :
                // elle est validée, même si le journal qui le suit n'a pas pu être créé.
                // Ce sont les écritures suivantes qui seront refusées.
                Err(_) if self.poisoned.is_some() => Ok(()),
                outcome => outcome,
            },
        }
    }

    fn checkpoint(&mut self, dictionary: &Dictionary, state: &State) -> Result<(), StorageError> {
        self.check_writable()?;
        self.write_checkpoint(dictionary, state)
    }

    fn journal(&self) -> Option<JournalState> {
        Some(JournalState {
            position: JournalPosition { file: self.sequence, offset: self.wal_len, digest: self.digest },
            // Le point de contrôle rend caducs les journaux qui le précèdent.
            origin: self.sequence,
            seed: self.seed,
        })
    }
}

/// Prend le verrou du répertoire de données : un seul magasin l'ouvre à la fois. Le
/// verrou est relâché à la fermeture du fichier rendu.
pub(crate) fn lock_directory(directory: &Path) -> Result<File, StorageError> {
    let lock = OpenOptions::new().write(true).create(true).truncate(false).open(directory.join(LOCK_FILE))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(fs::TryLockError::WouldBlock) => Err(StorageError::Locked(directory.to_owned())),
        Err(fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

/// Vrai si `directory` contient un magasin en mode mémoire : un point de contrôle, ou
/// des journaux sans manifeste.
pub fn is_memory_store(directory: &Path) -> bool {
    if directory.join(crate::disk::manifest::FILE_NAME).exists() {
        return false;
    }
    if directory.join(CHECKPOINT_FILE).exists() {
        return true;
    }
    fs::read_dir(directory).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("wal-") && name.ends_with(".log")
        })
    })
}

/// Ouvre (ou crée) un magasin persistant dans `directory` : restaure le dernier point
/// de contrôle, rejoue le journal, puis journalise toute transaction validée.
pub fn open(directory: &Path, options: PersistOptions) -> Result<Storage, StorageError> {
    fs::create_dir_all(directory)?;
    let lock = lock_directory(directory)?;
    if directory.join(crate::disk::manifest::FILE_NAME).exists() {
        // Ouvrir ce répertoire ici effacerait ses journaux : il appartient au mode disque.
        return Err(StorageError::Mode(format!(
            "le répertoire {} contient un magasin en mode disque ; il ne s'ouvre pas en mode mémoire \
             (conversion : `rusted dump`, puis `rusted load --storage memory` dans un répertoire neuf)",
            directory.display()
        )));
    }
    // Un fichier temporaire est le reste d'un point de contrôle interrompu.
    let _ = fs::remove_file(directory.join(CHECKPOINT_TMP));

    let (dictionary, mut dict_writer) = Dictionary::new();
    let mut state = State::new();
    // Sans point de contrôle, le journal de numéro 0 part du magasin vide.
    let (mut sequence, mut checkpoint_crc) = (0, 0);
    match fs::read(directory.join(CHECKPOINT_FILE)) {
        Ok(bytes) => (sequence, checkpoint_crc) = read_checkpoint(&bytes, &dictionary, &mut dict_writer, &mut state)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let seed = journal::memory_seed(sequence, checkpoint_crc);

    let wal_path = directory.join(wal_name(sequence));
    let (wal, wal_len, digest) = match fs::read(&wal_path) {
        Ok(bytes) => {
            let (valid, digest) = replay_wal(&bytes, sequence, seed, &dictionary, &mut dict_writer, &mut state)?;
            drop(bytes);
            if valid == 0 {
                (create_wal(directory, sequence)?, WAL_HEADER_LEN, seed)
            } else {
                let mut file = OpenOptions::new().read(true).write(true).open(&wal_path)?;
                // Coupe la fin incomplète pour que les ajouts suivants se raccordent.
                file.set_len(valid)?;
                file.seek(SeekFrom::Start(valid))?;
                (file, valid, digest)
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            (create_wal(directory, sequence)?, WAL_HEADER_LEN, seed)
        }
        Err(error) => return Err(error.into()),
    };
    // Les journaux d'autres numéros sont antérieurs au point de contrôle.
    let current = wal_name(sequence);
    for entry in fs::read_dir(directory)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("wal-") && name.ends_with(".log") && *name != *current {
            let _ = fs::remove_file(directory.join(&*name));
        }
    }

    dictionary.publish(&mut dict_writer);
    let watermark = Watermark::of(&dictionary);
    let mut storage = Storage::from_parts(dictionary, dict_writer, state);
    storage.set_journal_files(JournalFiles {
        directory: directory.to_owned(),
        sync: options.sync,
        format: journal_format,
        store_seed: 0,
    });
    storage.set_commit_hook(Some(Box::new(Persistence {
        directory: directory.to_owned(),
        options,
        _lock: lock,
        wal,
        wal_len,
        sequence,
        watermark,
        seed,
        digest,
        poisoned: None,
    })));
    Ok(storage)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::dict::BlankNodeMap;
    use crate::state::{GraphSelector, QuadIds};
    use rusted_model::{BlankNode, Direction, Literal, NamedNode, Quad, Subject, Term, Triple};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// Répertoire temporaire supprimé en fin de test.
    pub(crate) struct TempDir(pub(crate) PathBuf);

    impl TempDir {
        pub(crate) fn new(label: &str) -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("rusted-persist-{label}-{}-{unique}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fast() -> PersistOptions {
        PersistOptions { sync: false, ..PersistOptions::default() }
    }

    fn iri(text: &str) -> NamedNode {
        NamedNode::new_unchecked(format!("http://example.org/{text}"))
    }

    /// Quad numéro `n`, de forme variée : littéraux, langues, termes-triplets, graphes.
    pub(crate) fn quad(n: usize) -> Quad {
        let subject = if n % 5 == 0 {
            Subject::BlankNode(BlankNode::new_unchecked(format!("b{}", n % 3)))
        } else {
            Subject::NamedNode(iri(&format!("s{}", n % 7)))
        };
        let object = match n % 6 {
            0 => Term::NamedNode(iri(&format!("o{n}"))),
            1 => Term::Literal(Literal::new_simple(format!("valeur {n}"))),
            2 => Term::Literal(Literal::new_typed(n.to_string(), NamedNode::new_unchecked(rusted_model::vocab::xsd::INTEGER))),
            3 => Term::Literal(Literal::new_lang(format!("mot {n}"), "fr").unwrap()),
            4 => Term::Literal(Literal::new_lang_dir(format!("mot {n}"), "ar", Some(Direction::Rtl)).unwrap()),
            _ => Term::Triple(Box::new(Triple {
                subject: Subject::NamedNode(iri("a")),
                predicate: iri("b"),
                object: Term::Literal(Literal::new_typed(format!("{n}.5"), iri("type-maison"))),
            })),
        };
        let graph_name = match n % 4 {
            0 => rusted_model::GraphName::NamedNode(iri(&format!("g{}", n % 3))),
            _ => rusted_model::GraphName::DefaultGraph,
        };
        Quad { subject, predicate: iri(&format!("p{}", n % 4)), object, graph_name }
    }

    pub(crate) fn encode(tx: &mut crate::Transaction<'_>, quad: &Quad, blank_nodes: &mut BlankNodeMap) -> QuadIds {
        let mut interner = tx.interner();
        [
            interner.subject(&quad.subject, blank_nodes),
            interner.iri(quad.predicate.as_str()),
            interner.term(&quad.object, blank_nodes),
            interner.graph_name(&quad.graph_name, blank_nodes),
        ]
    }

    /// Contenu décodé d'un magasin, trié : indépendant des identifiants.
    pub(crate) fn content(storage: &Storage) -> Vec<String> {
        let snapshot = storage.snapshot();
        let dictionary = snapshot.dictionary();
        let mut lines: Vec<String> = snapshot
            .state()
            .quads()
            .map(|[s, p, o, g]| {
                format!(
                    "{} {} {} {:?}",
                    dictionary.decode(s).unwrap(),
                    dictionary.decode(p).unwrap(),
                    dictionary.decode(o).unwrap(),
                    dictionary.decode_graph(g).unwrap()
                )
            })
            .collect();
        for graph in snapshot.state().graph_names() {
            lines.push(format!("graphe {:?}", dictionary.decode_graph(graph).unwrap()));
        }
        // Les permutations doivent rendre le même contenu que l'index principal.
        let state = snapshot.state();
        assert_eq!(state.scan(GraphSelector::Default, 0, 0, 0).count(), state.default_graph_len());
        for [s, p, o, g] in state.quads() {
            let selector = if g == 0 { GraphSelector::Default } else { GraphSelector::Named(g) };
            assert_eq!(state.scan(selector, 0, p, o).filter(|q| q[0] == s).count(), 1);
            assert_eq!(state.scan(selector, s, 0, o).filter(|q| q[1] == p).count(), 1);
            if g != 0 {
                assert_eq!(state.scan(GraphSelector::AnyNamed, s, p, o).filter(|q| q[3] == g).count(), 1);
            }
        }
        lines.sort();
        lines
    }

    /// Exécute une suite de transactions variées ; renvoie le contenu après chacune.
    pub(crate) fn run_transactions(storage: &Storage, count: usize) -> Vec<Vec<String>> {
        let mut blank_nodes = BlankNodeMap::default();
        let mut states = Vec::new();
        for t in 0..count {
            let mut tx = storage.transaction();
            for n in t * 3..t * 3 + 4 {
                let ids = encode(&mut tx, &quad(n), &mut blank_nodes);
                tx.insert(ids);
            }
            if t % 3 == 2 {
                let ids = encode(&mut tx, &quad(t * 3 - 2), &mut blank_nodes);
                tx.remove(ids);
            }
            if t % 5 == 4 {
                let graph = tx.interner().iri("http://example.org/vide");
                if !tx.create_graph(graph) {
                    tx.drop_graph(graph);
                }
            }
            if t == 7 {
                let graph = tx.interner().iri("http://example.org/g0");
                tx.clear(GraphSelector::Named(graph));
            }
            if t == 9 {
                tx.clear(GraphSelector::Default);
            }
            tx.commit().unwrap();
            states.push(content(storage));
        }
        states
    }

    #[test]
    fn crc_reference_values() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b"The quick brown fox jumps over the lazy dog"), 0x414F_A339);
        // Le calcul par tranches et le calcul octet par octet coïncident.
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7 + 3) as u8).collect();
        for split in [0, 1, 7, 8, 9, 500, 999] {
            assert_eq!(!crc32_update(crc32_update(!0, &data[..split]), &data[split..]), crc32(&data));
        }
    }

    #[test]
    fn reopening_restores_everything() {
        let dir = TempDir::new("reopen");
        let storage = open(&dir.0, fast()).unwrap();
        assert!(storage.is_persistent());
        let states = run_transactions(&storage, 12);
        let bnodes = storage.dictionary().bnode_counter();
        drop(storage);
        let storage = open(&dir.0, fast()).unwrap();
        assert_eq!(&content(&storage), states.last().unwrap());
        assert!(storage.dictionary().bnode_counter() >= bnodes);
        // Le magasin rouvert reste modifiable, et ses ajouts survivent à leur tour.
        let more = run_transactions(&storage, 3);
        drop(storage);
        let storage = open(&dir.0, fast()).unwrap();
        assert_eq!(&content(&storage), more.last().unwrap());
    }

    #[test]
    fn checkpoint_then_journal() {
        let dir = TempDir::new("checkpoint");
        let storage = open(&dir.0, fast()).unwrap();
        run_transactions(&storage, 6);
        assert!(storage.checkpoint().unwrap());
        assert!(dir.0.join(CHECKPOINT_FILE).exists());
        assert!(dir.0.join(wal_name(1)).exists() && !dir.0.join(wal_name(0)).exists());
        let expected = content(&storage);
        drop(storage);
        let storage = open(&dir.0, fast()).unwrap();
        assert_eq!(content(&storage), expected);
        // Transactions postérieures au point de contrôle, puis second point de contrôle.
        let states = run_transactions(&storage, 12);
        drop(storage);
        let storage = open(&dir.0, fast()).unwrap();
        assert_eq!(&content(&storage), states.last().unwrap());
        assert!(storage.checkpoint().unwrap());
        drop(storage);
        let storage = open(&dir.0, fast()).unwrap();
        assert_eq!(&content(&storage), states.last().unwrap());
        assert!(dir.0.join(wal_name(2)).exists() && !dir.0.join(wal_name(1)).exists());
    }

    #[test]
    fn automatic_checkpoint_when_journal_is_large() {
        let dir = TempDir::new("auto");
        let options = PersistOptions { sync: false, checkpoint_wal_bytes: 600 };
        let storage = open(&dir.0, options).unwrap();
        let states = run_transactions(&storage, 12);
        assert!(dir.0.join(CHECKPOINT_FILE).exists(), "le seuil devait déclencher un point de contrôle");
        drop(storage);
        let storage = open(&dir.0, options).unwrap();
        assert_eq!(&content(&storage), states.last().unwrap());
    }

    #[test]
    fn directory_is_locked() {
        let dir = TempDir::new("lock");
        let storage = open(&dir.0, fast()).unwrap();
        assert!(matches!(open(&dir.0, fast()), Err(StorageError::Locked(_))));
        drop(storage);
        assert!(open(&dir.0, fast()).is_ok());
    }

    /// Longueur du journal après chaque transaction.
    fn journal_lengths(dir: &Path, sequence: u64, count: usize) -> (Vec<u64>, Vec<Vec<String>>) {
        let storage = open(dir, fast()).unwrap();
        let mut blank_nodes = BlankNodeMap::default();
        let mut lengths = Vec::new();
        let mut states = Vec::new();
        for t in 0..count {
            let mut tx = storage.transaction();
            for n in t * 2..t * 2 + 3 {
                let ids = encode(&mut tx, &quad(n + 100), &mut blank_nodes);
                tx.insert(ids);
            }
            if t % 2 == 1 {
                let ids = encode(&mut tx, &quad(t * 2 + 99), &mut blank_nodes);
                tx.remove(ids);
            }
            tx.commit().unwrap();
            lengths.push(fs::metadata(dir.join(wal_name(sequence))).unwrap().len());
            states.push(content(&storage));
        }
        (lengths, states)
    }

    pub(crate) fn copy_directory(from: &Path, to: &Path) {
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }

    /// Après une coupure du journal à n'importe quel octet, la reprise restitue
    /// exactement les transactions entièrement écrites.
    fn truncation_at_every_byte(with_checkpoint: bool) {
        let dir = TempDir::new("truncate");
        let mut baseline = Vec::new();
        let mut sequence = 0;
        if with_checkpoint {
            let storage = open(&dir.0, fast()).unwrap();
            run_transactions(&storage, 4);
            storage.checkpoint().unwrap();
            baseline = content(&storage);
            sequence = 1;
        }
        let (lengths, states) = journal_lengths(&dir.0, sequence, 6);
        let journal = fs::read(dir.0.join(wal_name(sequence))).unwrap();
        assert_eq!(journal.len() as u64, *lengths.last().unwrap());
        for cut in 0..=journal.len() {
            let copy = TempDir::new("cut");
            copy_directory(&dir.0, &copy.0);
            fs::write(copy.0.join(wal_name(sequence)), &journal[..cut]).unwrap();
            let storage = open(&copy.0, fast()).unwrap();
            let complete = lengths.iter().filter(|&&length| length <= cut as u64).count();
            let expected = if complete == 0 { &baseline } else { &states[complete - 1] };
            assert_eq!(&content(&storage), expected, "coupure à l'octet {cut}");
            // Le magasin repris accepte de nouvelles transactions, durables elles aussi.
            if cut % 7 == 0 {
                let mut tx = storage.transaction();
                let ids = encode(&mut tx, &quad(1000 + cut), &mut BlankNodeMap::default());
                tx.insert(ids);
                tx.commit().unwrap();
                let after = content(&storage);
                drop(storage);
                assert_eq!(content(&open(&copy.0, fast()).unwrap()), after, "reprise après coupure à {cut}");
            }
        }
    }

    #[test]
    fn journal_truncated_at_every_byte() {
        truncation_at_every_byte(false);
    }

    #[test]
    fn journal_truncated_at_every_byte_after_checkpoint() {
        truncation_at_every_byte(true);
    }

    #[test]
    fn altered_record_stops_replay() {
        let dir = TempDir::new("alter");
        let (lengths, states) = journal_lengths(&dir.0, 0, 5);
        let journal = fs::read(dir.0.join(wal_name(0))).unwrap();
        // Altère un octet de la charge de chaque enregistrement tour à tour.
        for record in 0..lengths.len() {
            let start = if record == 0 { WAL_HEADER_LEN } else { lengths[record - 1] };
            for position in [start as usize + 9, lengths[record] as usize - 1] {
                let copy = TempDir::new("alter-copy");
                let mut altered = journal.clone();
                altered[position] ^= 0x40;
                fs::write(copy.0.join(wal_name(0)), &altered).unwrap();
                let storage = open(&copy.0, fast()).unwrap();
                let expected: &[String] = if record == 0 { &[] } else { &states[record - 1] };
                assert_eq!(content(&storage), expected, "enregistrement {record}, octet {position}");
            }
        }
    }

    #[test]
    fn zero_filled_tail_is_not_a_record() {
        let dir = TempDir::new("zeros");
        let (lengths, states) = journal_lengths(&dir.0, 0, 3);
        let journal = fs::read(dir.0.join(wal_name(0))).unwrap();
        // Après une panne, le fichier peut s'être allongé sans que ses données soient
        // écrites : la fin remplie de zéros n'est pas un enregistrement.
        for padding in [1usize, 7, 8, 9, 100] {
            let copy = TempDir::new("zeros-copy");
            let mut padded = journal.clone();
            padded.resize(journal.len() + padding, 0);
            fs::write(copy.0.join(wal_name(0)), &padded).unwrap();
            let storage = open(&copy.0, fast()).unwrap();
            assert_eq!(&content(&storage), states.last().unwrap(), "{padding} octets nuls");
            // La suite se raccorde à la fin du dernier enregistrement valide.
            let mut tx = storage.transaction();
            let ids = encode(&mut tx, &quad(2000 + padding), &mut BlankNodeMap::default());
            tx.insert(ids);
            tx.commit().unwrap();
            let after = content(&storage);
            drop(storage);
            assert!(fs::metadata(copy.0.join(wal_name(0))).unwrap().len() > *lengths.last().unwrap());
            assert_eq!(content(&open(&copy.0, fast()).unwrap()), after, "reprise après {padding} octets nuls");
        }
    }

    #[test]
    fn disk_mode_directories_are_refused() {
        let dir = TempDir::new("mode");
        fs::write(dir.0.join(crate::disk::manifest::FILE_NAME), b"manifeste").unwrap();
        fs::write(dir.0.join(wal_name(3)), b"journal du mode disque").unwrap();
        assert!(!is_memory_store(&dir.0));
        assert!(matches!(open(&dir.0, fast()), Err(StorageError::Mode(_))));
        // Rien n'a été touché.
        assert!(dir.0.join(wal_name(3)).exists());
        let memory = TempDir::new("mode-memoire");
        assert!(!is_memory_store(&memory.0), "un répertoire vide n'a pas encore de mode");
        drop(open(&memory.0, fast()).unwrap());
        assert!(is_memory_store(&memory.0));
    }

    #[test]
    fn damaged_checkpoint_is_refused() {
        let dir = TempDir::new("damaged");
        let storage = open(&dir.0, fast()).unwrap();
        run_transactions(&storage, 4);
        storage.checkpoint().unwrap();
        drop(storage);
        let path = dir.0.join(CHECKPOINT_FILE);
        let original = fs::read(&path).unwrap();
        for position in [0, 9, 20, original.len() / 2, original.len() - 1] {
            let mut altered = original.clone();
            altered[position] ^= 1;
            fs::write(&path, &altered).unwrap();
            assert!(matches!(open(&dir.0, fast()), Err(StorageError::Corrupted(_))), "octet {position}");
        }
        fs::write(&path, &original[..original.len() - 3]).unwrap();
        assert!(matches!(open(&dir.0, fast()), Err(StorageError::Corrupted(_))));
        fs::write(&path, &original).unwrap();
        assert!(open(&dir.0, fast()).is_ok());
    }

    #[test]
    fn a_checkpoint_without_its_journal_stops_writes_until_reopening() {
        // Le point de contrôle est écrit, mais le journal qui le suit ne peut pas être
        // créé : un répertoire porte son nom.
        for explicit in [true, false] {
            let dir = TempDir::new("sans-journal");
            let options = PersistOptions { sync: false, checkpoint_wal_bytes: if explicit { u64::MAX } else { 64 } };
            let storage = open(&dir.0, options).unwrap();
            let mut states = run_transactions(&storage, 2);
            // Le journal dépasse la taille au-delà de laquelle la validation suivante
            // écrit un point de contrôle.
            let mut n = 40;
            while storage.snapshot().journal().unwrap().position.offset < 64 {
                let mut tx = storage.transaction();
                let ids = encode(&mut tx, &quad(n), &mut BlankNodeMap::default());
                tx.insert(ids);
                tx.commit().unwrap();
                states.push(content(&storage));
                n += 1;
            }
            let sequence = storage.snapshot().journal().unwrap().position.file;
            fs::create_dir(dir.0.join(wal_name(sequence + 1))).unwrap();
            if explicit {
                // Le point de contrôle demandé échoue : l'appelant apprend que le magasin
                // n'écrira plus. L'état n'a pas changé.
                assert!(storage.checkpoint().is_err());
                assert_eq!(&content(&storage), states.last().unwrap());
            } else {
                // La transaction qui a entraîné le point de contrôle y est contenue : elle
                // est validée, et la réouverture la retrouvera.
                let mut tx = storage.transaction();
                let ids = encode(&mut tx, &quad(50), &mut BlankNodeMap::default());
                tx.insert(ids);
                tx.commit().unwrap();
                states.push(content(&storage));
                assert_eq!(states.last().unwrap().len(), states[states.len() - 2].len() + 1);
            }
            // L'état publié est désigné par le début du journal qui suit le point de
            // contrôle : c'est là que la réouverture le retrouvera.
            let position = storage.snapshot().journal().unwrap().position;
            if !explicit {
                assert_eq!((position.file, position.offset), (sequence + 1, WAL_HEADER_LEN));
            }
            // Toute écriture est désormais refusée : elle irait dans un journal que la
            // réouverture ignore, et serait perdue après avoir été acquittée.
            for n in [51, 52] {
                let mut tx = storage.transaction();
                let ids = encode(&mut tx, &quad(n), &mut BlankNodeMap::default());
                tx.insert(ids);
                let message = tx.commit().unwrap_err().to_string();
                assert!(message.contains("rouvert"), "{message}");
            }
            assert!(storage.checkpoint().is_err());
            assert_eq!(&content(&storage), states.last().unwrap());
            drop(storage);

            // À la réouverture, le point de contrôle fait foi : le magasin contient ce
            // qu'il a acquitté, ni plus ni moins.
            fs::remove_dir(dir.0.join(wal_name(sequence + 1))).unwrap();
            let storage = open(&dir.0, options).unwrap();
            assert_eq!(&content(&storage), states.last().unwrap());
            if !explicit {
                assert_eq!(storage.snapshot().journal().unwrap().position, position);
            }
            // Le magasin rouvert écrit de nouveau.
            run_transactions(&storage, 1);
        }
    }

    #[test]
    fn interrupted_checkpoint_leaves_previous_state() {
        let dir = TempDir::new("interrupted");
        let storage = open(&dir.0, fast()).unwrap();
        let states = run_transactions(&storage, 5);
        drop(storage);
        // Point de contrôle interrompu avant le renommage : un fichier temporaire.
        fs::write(dir.0.join(CHECKPOINT_TMP), b"incomplet").unwrap();
        let storage = open(&dir.0, fast()).unwrap();
        assert_eq!(&content(&storage), states.last().unwrap());
        assert!(!dir.0.join(CHECKPOINT_TMP).exists());
        // Interruption après le renommage, avant la création du nouveau journal.
        storage.checkpoint().unwrap();
        drop(storage);
        fs::remove_file(dir.0.join(wal_name(1))).unwrap();
        fs::write(dir.0.join(wal_name(0)), wal_header(0)).unwrap();
        let storage = open(&dir.0, fast()).unwrap();
        assert_eq!(&content(&storage), states.last().unwrap());
        assert!(dir.0.join(wal_name(1)).exists() && !dir.0.join(wal_name(0)).exists());
    }

    #[test]
    fn rolled_back_transaction_leaves_no_trace_but_keeps_identifiers_consistent() {
        let dir = TempDir::new("rollback");
        let storage = open(&dir.0, fast()).unwrap();
        let mut blank_nodes = BlankNodeMap::default();
        // Transaction abandonnée : ses chaînes restent dans le dictionnaire en mémoire.
        let mut tx = storage.transaction();
        let ids = encode(&mut tx, &quad(1), &mut blank_nodes);
        tx.insert(ids);
        tx.rollback();
        let mut tx = storage.transaction();
        let ids = encode(&mut tx, &quad(2), &mut blank_nodes);
        tx.insert(ids);
        tx.commit().unwrap();
        let expected = content(&storage);
        assert_eq!(expected.len(), 1);
        drop(storage);
        assert_eq!(content(&open(&dir.0, fast()).unwrap()), expected);
    }
}
