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
//! * **Erreurs d'écriture** — une écriture de fichier qui échoue (disque plein, support
//!   défaillant) fait échouer la transaction ou le point de contrôle en cours, et eux
//!   seuls : le journal est ramené à sa longueur d'avant, le fichier temporaire du
//!   point de contrôle est supprimé, l'état publié ne change pas, et l'écriture
//!   suivante a lieu comme si de rien n'était. Dans deux cas, le magasin refuse en
//!   outre d'écrire jusqu'à sa réouverture : le journal n'a pas pu être ramené à sa
//!   longueur ; ou un point de contrôle est en place sans que le journal qui le suit
//!   ait pu être créé — la transaction qui a entraîné ce point de contrôle y figure, et
//!   elle est acquittée. Les lectures continuent dans tous les cas. Le journal s'écrit
//!   à la position que le magasin tient pour sa longueur, sans curseur à ramener.
//!   Deux limites, que les essais montrent. Une transaction refusée dont
//!   l'enregistrement, écrit en entier, n'a pas pu être retiré du journal est retrouvée
//!   à la réouverture. Et les chaînes qu'une transaction refusée a ajoutées au
//!   dictionnaire partent avec l'écriture suivante : il faut de la place pour elles
//!   aussi.

use crate::dict::{DictWriter, Dictionary};
use crate::disk::io::write_all_at;
use crate::id::{self, Id};
use crate::journal::{self, JournalPosition, JournalState};
use crate::lsm::Key;
use crate::state::State;
use crate::storage::{Change, CommitHook, JournalFiles, Storage, StorageError};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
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

// ----- pannes d'écriture simulées ----------------------------------------------------

/// Opération de fichier qui écrit le journal ou un point de contrôle. Chacune peut
/// échouer, sur un disque plein ou un support défaillant ; les essais les font échouer
/// tour à tour (voir [`Faults`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Operation {
    /// Création d'un fichier de journal, à l'ouverture ou après un point de contrôle.
    JournalCreate,
    /// Écriture de l'en-tête de ce journal.
    JournalHeader,
    /// Synchronisation de ce journal, en-tête écrit.
    JournalHeaderSync,
    /// Écriture de l'enregistrement d'une transaction.
    JournalWrite,
    /// Synchronisation du journal après cet enregistrement.
    JournalSync,
    /// Retour du journal à sa dernière longueur valide.
    JournalTruncate,
    /// Création du fichier temporaire d'un point de contrôle.
    CheckpointCreate,
    /// Écriture dans ce fichier.
    CheckpointWrite,
    /// Synchronisation de ce fichier.
    CheckpointSync,
    /// Renommage de ce fichier, qui installe le point de contrôle.
    CheckpointRename,
}

/// Point d'injection de pannes d'écriture.
///
/// Chaque opération de fichier qui écrit le journal ou un point de contrôle s'annonce
/// ici avant d'avoir lieu. Hors des essais, le type est vide et l'annonce ne fait rien.
/// Dans les essais de ce module, un plan partagé avec le magasin ([`open_with`]) désigne
/// les opérations qui échouent.
#[derive(Clone, Default)]
pub(crate) struct Faults {
    #[cfg(test)]
    plan: std::sync::Arc<std::sync::Mutex<tests::Plan>>,
}

impl Faults {
    /// Erreur si `operation` doit échouer.
    #[inline(always)]
    fn check(&self, _operation: Operation) -> io::Result<()> {
        #[cfg(test)]
        if self.plan.lock().unwrap_or_else(|e| e.into_inner()).refuses(_operation) {
            return Err(io::Error::other(tests::SIMULATED));
        }
        Ok(())
    }

    /// Erreur si l'écriture `operation` de `bytes` doit échouer. Elle en laisse alors la
    /// première moitié dans le fichier, par `write` : une écriture interrompue n'est pas
    /// une écriture qui n'a pas eu lieu.
    #[inline(always)]
    fn interrupt(
        &self,
        operation: Operation,
        bytes: &[u8],
        write: impl FnOnce(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        if let Err(error) = self.check(operation) {
            write(&bytes[..bytes.len() / 2])?;
            return Err(error);
        }
        Ok(())
    }
}

// ----- point de contrôle -------------------------------------------------------------

/// Fichier d'un point de contrôle en cours d'écriture : chacune de ses écritures peut
/// échouer (voir [`Faults`]).
struct CheckpointFile<'a> {
    file: File,
    faults: &'a Faults,
}

impl Write for CheckpointFile<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.faults.interrupt(Operation::CheckpointWrite, buffer, |half| self.file.write_all(half))?;
        self.file.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Écrit un point de contrôle ; renvoie sa somme de contrôle.
fn write_checkpoint_file(
    path: &Path,
    sequence: u64,
    dictionary: &Dictionary,
    state: &State,
    faults: &Faults,
) -> io::Result<u32> {
    faults.check(Operation::CheckpointCreate)?;
    let file = CheckpointFile { file: File::create(path)?, faults };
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
    faults.check(Operation::CheckpointSync)?;
    writer.inner.file.sync_all()?;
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
    /// Longueur du journal, ses enregistrements valides compris et rien d'autre : c'est
    /// là que s'écrit le suivant.
    wal_len: u64,
    sequence: u64,
    watermark: Watermark,
    /// Condensé de départ du journal courant, et condensé de ses enregistrements (voir
    /// [`crate::journal`]).
    seed: u64,
    digest: u64,
    /// Raison pour laquelle le magasin refuse d'écrire jusqu'à sa réouverture. Après un
    /// point de contrôle dont le journal n'a pas pu être créé, ce qu'il écrirait encore
    /// irait dans l'ancien journal, que la réouverture ignore. Après une écriture du
    /// journal qui n'a pas pu être effacée, le fichier n'est plus celui que le magasin
    /// croit avoir : seule la réouverture dira ce qu'il contient.
    poisoned: Option<String>,
    faults: Faults,
}

fn sync_directory(directory: &Path) {
    // Rend durable le renommage ; sans effet là où un répertoire ne s'ouvre pas.
    if let Ok(handle) = File::open(directory) {
        let _ = handle.sync_all();
    }
}

fn create_wal(directory: &Path, sequence: u64, faults: &Faults) -> io::Result<File> {
    faults.check(Operation::JournalCreate)?;
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(directory.join(wal_name(sequence)))?;
    let header = wal_header(sequence);
    faults.interrupt(Operation::JournalHeader, &header, |half| file.write_all(half))?;
    file.write_all(&header)?;
    faults.check(Operation::JournalHeaderSync)?;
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
        let written = self.write_record(&record);
        if let Err(error) = written {
            // Efface l'enregistrement, partiel ou complet : la transaction n'est pas
            // validée.
            if self.erase_record().is_err() {
                // Le journal garde ce qui vient d'y être écrit, sur un support qui a
                // refusé deux opérations de suite. Le magasin cesse d'y écrire et le dit,
                // comme le mode disque. C'est une précaution : l'écriture suivante,
                // positionnée, recouvrirait ces octets. Elle a un prix : si c'est
                // l'enregistrement entier qui est resté — écrit, mais non synchronisé —,
                // la réouverture qu'elle exige le rejoue, et le magasin retrouve une
                // transaction qu'il a refusée.
                self.poisoned = Some(format!("le journal n'a pas pu être rétabli après une erreur d'écriture ({error})"));
            }
            return Err(error.into());
        }
        self.wal_len += record.len() as u64;
        self.watermark = to;
        self.digest = journal::chain(self.digest, length, crc);
        Ok(())
    }

    /// Écrit `record` à la suite du dernier enregistrement valide du journal, et le
    /// synchronise si le magasin le demande. L'écriture est positionnée : elle ne dépend
    /// pas de ce qu'une écriture en échec a laissé derrière elle.
    fn write_record(&mut self, record: &[u8]) -> io::Result<()> {
        let (wal, offset) = (&self.wal, self.wal_len);
        self.faults.interrupt(Operation::JournalWrite, record, |half| write_all_at(wal, half, offset))?;
        write_all_at(wal, record, offset)?;
        if self.options.sync {
            self.faults.check(Operation::JournalSync)?;
            self.wal.sync_data()?;
        }
        Ok(())
    }

    /// Ramène le journal à sa dernière longueur valide.
    fn erase_record(&mut self) -> io::Result<()> {
        self.faults.check(Operation::JournalTruncate)?;
        self.wal.set_len(self.wal_len)
    }

    fn write_checkpoint(&mut self, dictionary: &Dictionary, state: &State) -> Result<(), StorageError> {
        let sequence = self.sequence + 1;
        let watermark = Watermark::of(dictionary);
        let temporary = self.directory.join(CHECKPOINT_TMP);
        let installed = write_checkpoint_file(&temporary, sequence, dictionary, state, &self.faults).and_then(|crc| {
            self.faults.check(Operation::CheckpointRename)?;
            fs::rename(&temporary, self.directory.join(CHECKPOINT_FILE))?;
            Ok(crc)
        });
        let crc = match installed {
            Ok(crc) => crc,
            Err(error) => {
                // L'ancien point de contrôle et son journal restent en vigueur. Le
                // fichier inachevé ne sert à rien, et il occupe la place qui a peut-être
                // manqué : il n'attend pas la réouverture pour disparaître.
                let _ = fs::remove_file(&temporary);
                return Err(error.into());
            }
        };
        sync_directory(&self.directory);
        // À partir d'ici le point de contrôle fait foi : il contient l'état `state`, et
        // l'ancien journal est caduc — ce qui y serait encore écrit serait perdu à la
        // réouverture. Les positions partent désormais du début du journal qui le suit,
        // d'un condensé qui désigne ce point de contrôle.
        let created = create_wal(&self.directory, sequence, &self.faults);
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
    open_with(directory, options, Faults::default())
}

/// Comme [`open`] ; les écritures du magasin ouvert s'annoncent à `faults`, par où les
/// essais les font échouer.
pub(crate) fn open_with(directory: &Path, options: PersistOptions, faults: Faults) -> Result<Storage, StorageError> {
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
                (create_wal(directory, sequence, &faults)?, WAL_HEADER_LEN, seed)
            } else {
                let file = OpenOptions::new().read(true).write(true).open(&wal_path)?;
                // Coupe la fin incomplète : le journal ne garde que ce qui a été rejoué.
                faults.check(Operation::JournalTruncate)?;
                file.set_len(valid)?;
                (file, valid, digest)
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            (create_wal(directory, sequence, &faults)?, WAL_HEADER_LEN, seed)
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
        faults,
    })));
    Ok(storage)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::dict::BlankNodeMap;
    use crate::journal::{JournalChanges, JournalPosition};
    use crate::lsm::tests::Rng;
    use crate::state::{GraphSelector, QuadIds};
    use rusted_model::{BlankNode, Direction, Literal, NamedNode, Quad, Subject, Term, Triple};
    use std::collections::{BTreeSet, VecDeque};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// Répertoire temporaire supprimé en fin de test.
    pub(crate) struct TempDir(pub(crate) PathBuf);

    impl TempDir {
        pub(crate) fn new(label: &str) -> Self {
            let parent = std::env::temp_dir();
            let _ = fs::create_dir_all(&parent);
            Self::under(&parent, label).unwrap()
        }

        /// Comme [`TempDir::new`], dans un système de fichiers en mémoire quand il y en a
        /// un (`/dev/shm`, sous Linux) : y synchroniser un fichier ne coûte rien. Pour les
        /// campagnes qui ouvrent des milliers de magasins et n'attendent rien du support.
        fn in_memory(label: &str) -> Self {
            Self::under(Path::new("/dev/shm"), label).unwrap_or_else(|_| Self::new(label))
        }

        fn under(parent: &Path, label: &str) -> io::Result<Self> {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("rusted-persist-{label}-{}-{unique}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path)?;
            Ok(Self(path))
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

    /// Contenu décodé d'un état, trié : indépendant des identifiants.
    fn decoded(dictionary: &Dictionary, state: &State) -> Vec<String> {
        let mut lines: Vec<String> = state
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
        for graph in state.graph_names() {
            lines.push(format!("graphe {:?}", dictionary.decode_graph(graph).unwrap()));
        }
        lines.sort();
        lines
    }

    /// Contenu décodé d'un magasin, trié : indépendant des identifiants.
    pub(crate) fn content(storage: &Storage) -> Vec<String> {
        let snapshot = storage.snapshot();
        let lines = decoded(snapshot.dictionary(), snapshot.state());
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

    // ----- erreurs d'écriture ----------------------------------------------------------
    //
    // Le journal et les points de contrôle s'écrivent par dix opérations de fichier
    // ([`Operation`]), dont chacune peut échouer. Les essais qui suivent les font échouer
    // par le point d'injection [`Faults`], une par une puis ensemble, et vérifient ce que
    // le magasin en dit, ce qu'il garde, et ce que la réouverture retrouve.

    /// Message d'une panne simulée.
    pub(crate) const SIMULATED: &str = "écriture refusée (panne simulée)";

    /// Plan des pannes d'écriture d'un magasin : le sort de ses prochaines opérations de
    /// fichier, et le relevé de celles qui ont eu lieu.
    #[derive(Default)]
    pub(crate) struct Plan {
        /// Sort des prochaines opérations, dans l'ordre : vrai pour un échec.
        script: VecDeque<bool>,
        /// Opérations qui échouent chaque fois, le script épuisé.
        always: Vec<Operation>,
        /// Le script épuisé, une opération sur `.1` échoue, au hasard.
        random: Option<(Rng, u64)>,
        /// Opérations annoncées, dans l'ordre, et sort de chacune.
        trace: Vec<(Operation, bool)>,
    }

    impl Plan {
        pub(crate) fn refuses(&mut self, operation: Operation) -> bool {
            let refused = match self.script.pop_front() {
                Some(refused) => refused,
                None => {
                    self.always.contains(&operation)
                        || self.random.as_mut().is_some_and(|(rng, one_in)| rng.below(*one_in) == 0)
                }
            };
            self.trace.push((operation, refused));
            refused
        }
    }

    impl Faults {
        fn plan(&self) -> std::sync::MutexGuard<'_, Plan> {
            self.plan.lock().unwrap()
        }

        /// Fixe le sort des prochaines opérations ; les suivantes aboutissent.
        fn scripted(script: &[bool]) -> Faults {
            let faults = Faults::default();
            faults.plan().script = script.iter().copied().collect();
            faults
        }

        /// Fait échouer ces opérations, chaque fois qu'elles se présentent.
        fn refuse(&self, operations: &[Operation]) {
            self.plan().always = operations.to_vec();
        }

        /// Fait échouer une opération sur `one_in`, au hasard.
        fn refuse_randomly(&self, seed: u64, one_in: u64) {
            self.plan().random = Some((Rng(seed | 1), one_in));
        }

        /// Plus aucune panne.
        fn calm(&self) {
            let mut plan = self.plan();
            plan.script.clear();
            plan.always.clear();
            plan.random = None;
        }

        /// Nombre d'opérations annoncées jusqu'ici.
        fn mark(&self) -> usize {
            self.plan().trace.len()
        }

        /// Opérations annoncées depuis `mark`, et sort de chacune.
        fn since(&self, mark: usize) -> Vec<(Operation, bool)> {
            self.plan().trace[mark..].to_vec()
        }
    }

    /// Vrai pour les trois opérations qui créent un journal.
    fn creates_journal(operation: Operation) -> bool {
        matches!(operation, Operation::JournalCreate | Operation::JournalHeader | Operation::JournalHeaderSync)
    }

    /// Fichier et longueur du journal à la position `state`.
    fn at(state: &JournalState) -> (u64, u64) {
        (state.position.file, state.position.offset)
    }

    fn refused(trace: &[(Operation, bool)]) -> Vec<Operation> {
        trace.iter().filter(|(_, refused)| *refused).map(|(operation, _)| *operation).collect()
    }

    /// Ce qu'un client a rencontré, d'un bout à l'autre d'un essai.
    #[derive(Debug, Default)]
    struct Seen {
        /// Opérations refusées au moins une fois.
        refused: BTreeSet<Operation>,
        /// Écritures acquittées ; écritures refusées par une panne.
        acknowledged: usize,
        refused_writes: usize,
        /// Points de contrôle demandés : écrits ; refusés par une panne, rien n'étant
        /// installé.
        checkpoints: usize,
        refused_checkpoints: usize,
        /// Points de contrôle en place sans leur journal : à la suite d'une écriture, qui
        /// est acquittée ; à la suite d'une demande, qui échoue.
        acknowledged_without_journal: usize,
        requested_without_journal: usize,
        /// Journaux qui n'ont pas pu être rétablis après une écriture refusée ; et parmi
        /// eux, ceux qui gardaient l'enregistrement entier — la réouverture l'a rejoué.
        unrestored: usize,
        found_again: usize,
        /// Écritures et points de contrôle refusés par un magasin à rouvrir.
        turned_away: usize,
        /// Ouvertures abouties ; ouvertures refusées par une panne.
        openings: usize,
        refused_openings: usize,
        /// Opérations de fichier annoncées avant que les pannes cessent.
        operations: usize,
    }

    impl Seen {
        /// Le bilan, en clair.
        fn summary(&self) -> String {
            format!(
                "{} écritures acquittées, {} refusées ; {} points de contrôle écrits, {} refusés ; \
                 {} ouvertures, {} refusées ; {} points de contrôle en place sans leur journal ; \
                 {} journaux non rétablis, dont {} gardaient une transaction refusée ; \
                 {} demandes écartées par un magasin à rouvrir ; {} opérations de fichier",
                self.acknowledged,
                self.refused_writes,
                self.checkpoints,
                self.refused_checkpoints,
                self.openings,
                self.refused_openings,
                self.acknowledged_without_journal + self.requested_without_journal,
                self.unrestored,
                self.found_again,
                self.turned_away,
                self.operations
            )
        }

        fn add(&mut self, other: Seen) {
            self.refused.extend(other.refused);
            self.acknowledged += other.acknowledged;
            self.refused_writes += other.refused_writes;
            self.checkpoints += other.checkpoints;
            self.refused_checkpoints += other.refused_checkpoints;
            self.acknowledged_without_journal += other.acknowledged_without_journal;
            self.requested_without_journal += other.requested_without_journal;
            self.unrestored += other.unrestored;
            self.found_again += other.found_again;
            self.turned_away += other.turned_away;
            self.openings += other.openings;
            self.refused_openings += other.refused_openings;
            self.operations += other.operations;
        }
    }

    /// Un client du magasin face aux pannes d'écriture. Il écrit, demande des points de
    /// contrôle, rouvre ; il tient le compte de ce qui lui a été acquitté, et vérifie à
    /// chaque pas que le magasin dit des pannes rencontrées ce qu'il doit en dire, qu'il
    /// montre ce qui a été acquitté, et que ses fichiers sont ceux qu'ils doivent être.
    struct Client {
        /// Ce qui désigne l'essai dans un message d'échec.
        label: String,
        dir: TempDir,
        options: PersistOptions,
        faults: Faults,
        storage: Option<Storage>,
        blank_nodes: BlankNodeMap,
        /// Tirage du contenu des transactions.
        rng: Rng,
        next_quad: usize,
        /// Contenu acquitté, et numéros de ses quads.
        content: Vec<String>,
        present: BTreeSet<usize>,
        /// Vrai si le magasin doit refuser d'écrire jusqu'à sa réouverture.
        must_reopen: bool,
        /// Position que la réouverture doit retrouver, quand elle est connue.
        position: Option<JournalPosition>,
        /// Position publiée qu'un point de contrôle demandé, en place sans son journal, a
        /// rendue caduque.
        stale: Option<JournalPosition>,
        /// Transaction refusée dont l'enregistrement est resté entier dans le journal :
        /// le contenu qu'elle aurait publié, et ses quads.
        written_anyway: Option<(Vec<String>, BTreeSet<usize>)>,
        seen: Seen,
    }

    impl Client {
        fn new(label: String, options: PersistOptions, faults: Faults) -> Client {
            let mut client = Client {
                label,
                dir: TempDir::in_memory("pannes"),
                options,
                faults,
                storage: None,
                blank_nodes: BlankNodeMap::default(),
                rng: Rng(0x5EED_1234),
                next_quad: 0,
                content: Vec::new(),
                present: BTreeSet::new(),
                must_reopen: false,
                position: None,
                stale: None,
                written_anyway: None,
                seen: Seen::default(),
            };
            client.open();
            client
        }

        fn storage(&self) -> &Storage {
            self.storage.as_ref().expect("magasin ouvert")
        }

        /// Ouvre le magasin, autant de fois qu'il le faut : une ouverture qui rencontre une
        /// panne échoue, et ne laisse rien qui gêne la suivante. Le magasin ouvert contient
        /// ce qui a été acquitté, à la position où il a été laissé.
        fn open(&mut self) {
            let label = &self.label;
            let mut attempts = 0;
            let storage = loop {
                let mark = self.faults.mark();
                let outcome = open_with(&self.dir.0, self.options, self.faults.clone());
                let refused = refused(&self.faults.since(mark));
                self.seen.refused.extend(&refused);
                match outcome {
                    Ok(storage) => {
                        assert!(refused.is_empty(), "{label} : ouverture aboutie malgré {refused:?}");
                        break storage;
                    }
                    Err(error) => {
                        assert!(!refused.is_empty(), "{label} : ouverture refusée sans panne : {error}");
                        assert!(error.to_string().contains(SIMULATED), "{label} : {error}");
                        self.seen.refused_openings += 1;
                        attempts += 1;
                        assert!(attempts < 500, "{label} : le magasin ne s'ouvre plus");
                    }
                }
            };
            self.seen.openings += 1;
            let journal = storage.snapshot().journal().expect("magasin durable");
            if let Some((content, present)) = self.written_anyway.take() {
                // L'enregistrement de la transaction refusée était entier dans le journal,
                // et rien n'avait pu l'en retirer : la réouverture l'a rejoué. C'est pour
                // cela que le magasin exigeait d'être rouvert.
                self.content = content;
                self.present = present;
                self.seen.found_again += 1;
            }
            assert_eq!(content(&storage), self.content, "{label} : contenu à l'ouverture");
            if let Some(position) = self.position {
                assert_eq!(journal.position, position, "{label} : position à l'ouverture");
            }
            if let Some(stale) = self.stale.take() {
                // La position que le magasin publiait encore ne désigne plus rien.
                assert!(!journal.covers(&stale), "{label} : {stale:?} reconnue par {journal:?}");
                assert_eq!(storage.journal_changes(&stale, &journal, usize::MAX), JournalChanges::Lost, "{label}");
            }
            self.position = Some(journal.position);
            self.must_reopen = false;
            self.blank_nodes = BlankNodeMap::default();
            self.storage = Some(storage);
            self.check_files();
        }

        fn reopen(&mut self) {
            self.storage = None;
            self.open();
        }

        /// Les fichiers d'un magasin qui n'attend pas sa réouverture : son verrou, son
        /// journal, long de ce que dit sa position, et le point de contrôle que ce journal
        /// complète. Ni fichier temporaire, ni journal d'un autre numéro.
        fn check_files(&self) {
            let label = &self.label;
            assert!(!self.dir.0.join(CHECKPOINT_TMP).exists(), "{label} : fichier temporaire laissé");
            if self.must_reopen {
                return;
            }
            let position = self.storage().snapshot().journal().unwrap().position;
            let mut names: Vec<String> = fs::read_dir(&self.dir.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            let mut expected = vec![LOCK_FILE.to_owned(), wal_name(position.file)];
            if position.file > 0 {
                expected.insert(1, CHECKPOINT_FILE.to_owned());
            }
            assert_eq!(names, expected, "{label} : fichiers du répertoire");
            let length = fs::metadata(self.dir.0.join(wal_name(position.file))).unwrap().len();
            assert_eq!(length, position.offset, "{label} : longueur du journal");
        }

        /// Ce que le magasin doit montrer après chaque pas : ce qui a été acquitté. Et ce
        /// que ses fichiers doivent en dire au même instant.
        fn check_content(&self) {
            assert_eq!(content(self.storage()), self.content, "{} : contenu", self.label);
            self.check_files();
            self.check_crash();
        }

        /// Ce qu'un arrêt du processus laisserait maintenant : les fichiers, copiés puis
        /// ouverts ailleurs, rendent ce qui a été acquitté, à la même position — plus la
        /// transaction refusée dont l'enregistrement n'a pas pu être retiré du journal,
        /// s'il y en a une.
        fn check_crash(&self) {
            let label = &self.label;
            let copy = TempDir::in_memory("arret");
            copy_directory(&self.dir.0, &copy.0);
            let storage = open(&copy.0, self.options)
                .unwrap_or_else(|error| panic!("{label} : fichiers illisibles : {error}"));
            let expected = self.written_anyway.as_ref().map_or(&self.content, |(content, _)| content);
            assert_eq!(&content(&storage), expected, "{label} : contenu des fichiers");
            if let Some(position) = self.position {
                assert_eq!(storage.snapshot().journal().unwrap().position, position, "{label} : position des fichiers");
            }
        }

        /// Écrit une transaction — ou l'abandonne, si `rollback`. Selon les pannes qu'elle
        /// rencontre, elle est acquittée ou refusée, et le magasin exige ou non d'être
        /// rouvert.
        fn write(&mut self, rollback: bool) {
            let label = self.label.clone();
            let storage = self.storage.as_ref().expect("magasin ouvert");
            let before = storage.snapshot().journal().unwrap();
            let mark = self.faults.mark();
            let mut present = self.present.clone();
            let mut tx = storage.transaction();
            for _ in 0..1 + self.rng.below(3) {
                let ids = encode(&mut tx, &quad(self.next_quad), &mut self.blank_nodes);
                tx.insert(ids);
                present.insert(self.next_quad);
                self.next_quad += 1;
            }
            // Un quad de sujet anonyme ne se désigne plus après une réouverture.
            let removable: Vec<usize> = present.iter().copied().filter(|n| n % 5 != 0).collect();
            if removable.len() > 3 && self.rng.below(3) == 0 {
                let n = removable[self.rng.below(removable.len() as u64) as usize];
                let ids = encode(&mut tx, &quad(n), &mut self.blank_nodes);
                tx.remove(ids);
                present.remove(&n);
            }
            if self.rng.below(4) == 0 {
                let graph = tx.interner().iri("http://example.org/vide");
                if !tx.create_graph(graph) {
                    tx.drop_graph(graph);
                }
            }
            if rollback {
                // Les chaînes et les nœuds anonymes de la transaction restent dans le
                // dictionnaire : le prochain enregistrement du journal les portera.
                tx.rollback();
                assert!(self.faults.since(mark).is_empty(), "{label} : un abandon n'écrit rien");
                self.check_content();
                return;
            }
            let dictionary = tx.dictionary();
            let planned = decoded(dictionary, tx.state());
            let quads = planned.iter().filter(|line| !line.starts_with("graphe ")).count();
            assert_eq!(quads, present.len(), "{label} : quads de la transaction");

            let outcome = tx.commit();
            let trace = self.faults.since(mark);
            let refused = refused(&trace);
            self.seen.refused.extend(&refused);
            let checkpointed = trace.first().is_some_and(|(operation, _)| *operation == Operation::CheckpointCreate);
            let after = storage.snapshot().journal().unwrap();
            let acknowledged = if self.must_reopen {
                // Le magasin attend sa réouverture : il refuse, sans rien tenter.
                let message = outcome.expect_err(&label).to_string();
                assert!(message.contains("rouvert") && trace.is_empty(), "{label} : {message} {trace:?}");
                self.seen.turned_away += 1;
                false
            } else if refused.is_empty() {
                outcome.unwrap_or_else(|error| panic!("{label} : écriture refusée sans panne : {error}"));
                true
            } else if checkpointed && creates_journal(refused[0]) {
                // Le point de contrôle est en place, et il contient la transaction : elle
                // est acquittée. Sans journal où écrire la suite, le magasin n'écrira plus.
                outcome.unwrap_or_else(|error| panic!("{label} : transaction du point de contrôle refusée : {error}"));
                self.must_reopen = true;
                self.seen.acknowledged_without_journal += 1;
                true
            } else {
                let message = outcome.expect_err(&label).to_string();
                assert!(message.contains(SIMULATED), "{label} : {message}");
                self.seen.refused_writes += 1;
                if refused.contains(&Operation::JournalTruncate) {
                    // Le journal n'a pas retrouvé sa longueur.
                    self.must_reopen = true;
                    self.seen.unrestored += 1;
                    if refused == [Operation::JournalSync, Operation::JournalTruncate] {
                        self.written_anyway = Some((planned.clone(), present.clone()));
                        self.position = None;
                    }
                }
                false
            };
            if acknowledged {
                self.seen.acknowledged += 1;
                self.content = planned;
                self.present = present;
                self.position = Some(after.position);
                if checkpointed {
                    // Le point de contrôle rend caduc le journal qu'il remplace.
                    assert_eq!(at(&after), (before.position.file + 1, WAL_HEADER_LEN), "{label}");
                    assert!(!after.covers(&before.position), "{label}");
                } else {
                    // Le journal porte un enregistrement de plus, et rien d'autre.
                    assert_eq!(after.position.file, before.position.file, "{label}");
                    assert!(after.position.offset > before.position.offset, "{label}");
                    let changes = storage.journal_changes(&before.position, &after, usize::MAX);
                    let one = matches!(&changes, JournalChanges::Changes(changes) if changes.len() == 1);
                    assert!(one, "{label} : {changes:?}");
                }
            } else {
                assert_eq!(after, before, "{label} : position après un refus");
            }
            self.check_content();
        }

        /// Demande un point de contrôle.
        fn checkpoint(&mut self) {
            let label = self.label.clone();
            let storage = self.storage.as_ref().expect("magasin ouvert");
            let before = storage.snapshot().journal().unwrap();
            let mark = self.faults.mark();
            let outcome = storage.checkpoint();
            let trace = self.faults.since(mark);
            let refused = refused(&trace);
            self.seen.refused.extend(&refused);
            let after = storage.snapshot().journal().unwrap();
            if self.must_reopen {
                let message = outcome.expect_err(&label).to_string();
                assert!(message.contains("rouvert") && trace.is_empty(), "{label} : {message} {trace:?}");
                assert_eq!(after, before, "{label}");
                self.seen.turned_away += 1;
            } else if refused.is_empty() {
                assert!(outcome.unwrap_or_else(|error| panic!("{label} : point de contrôle refusé sans panne : {error}")));
                assert_eq!(at(&after), (before.position.file + 1, WAL_HEADER_LEN), "{label}");
                assert!(!after.covers(&before.position), "{label}");
                self.position = Some(after.position);
                self.seen.checkpoints += 1;
            } else {
                let message = outcome.expect_err(&label).to_string();
                assert!(message.contains(SIMULATED), "{label} : {message}");
                // La position publiée est celle d'avant, que le point de contrôle soit en
                // place ou non.
                assert_eq!(after, before, "{label}");
                if creates_journal(refused[0]) {
                    // Il est en place, sans son journal : la demande échoue pour dire que
                    // le magasin n'écrira plus. La réouverture partira de lui, et la
                    // position publiée ne désignera plus rien.
                    self.must_reopen = true;
                    self.stale = Some(before.position);
                    self.position = None;
                    self.seen.requested_without_journal += 1;
                } else {
                    self.seen.refused_checkpoints += 1;
                }
            }
            self.check_content();
        }

        /// Fin de l'essai : les pannes cessent ; le magasin rouvert contient ce qui a été
        /// acquitté, écrit de nouveau, et le garde.
        fn finish(mut self) -> Seen {
            self.faults.calm();
            self.seen.operations = self.faults.mark();
            self.reopen();
            let acknowledged = self.seen.acknowledged;
            self.write(false);
            self.checkpoint();
            self.write(false);
            assert_eq!(self.seen.acknowledged, acknowledged + 2, "{} : écritures après les pannes", self.label);
            self.reopen();
            self.seen
        }
    }

    /// Un pas d'un essai dirigé.
    #[derive(Debug, Clone, Copy)]
    enum Step {
        Write,
        Rollback,
        Checkpoint,
        Reopen,
    }

    /// Joue `steps` sous le plan `faults`. Un magasin qui exige d'être rouvert l'est au
    /// pas suivant, après s'être vu demander une écriture de plus.
    fn play(label: String, options: PersistOptions, faults: &Faults, steps: &[Step]) -> Seen {
        let mut client = Client::new(label, options, faults.clone());
        for step in steps {
            if client.must_reopen {
                client.write(false);
                client.reopen();
            }
            match step {
                Step::Write => client.write(false),
                Step::Rollback => client.write(true),
                Step::Checkpoint => client.checkpoint(),
                Step::Reopen => client.reopen(),
            }
        }
        client.finish()
    }

    /// Joue `steps` sous tous les plans de pannes d'au plus `depth` échecs : chaque
    /// opération de fichier rencontrée échoue à son tour, seule, puis avec chacune de
    /// celles qui la suivent, et ainsi de suite. Renvoie le nombre de plans joués.
    fn explore(options: PersistOptions, steps: &[Step], depth: usize, seen: &mut Seen) -> usize {
        let mut plans = vec![Vec::new()];
        let mut played = 0;
        while let Some(script) = plans.pop() {
            let faults = Faults::scripted(&script);
            let run = play(format!("plan {script:?}, sync {}", options.sync), options, &faults, steps);
            played += 1;
            // Le sort de chaque opération a été celui du plan, jusqu'à ce que les pannes
            // cessent : le déroulement d'un essai ne dépend que de son plan.
            let trace = &faults.since(0)[..run.operations];
            assert!(trace.len() >= script.len(), "plan {script:?} : {} opérations", trace.len());
            for (index, (_, refused)) in trace.iter().enumerate() {
                assert_eq!(*refused, script.get(index).copied().unwrap_or(false), "plan {script:?}, opération {index}");
            }
            seen.add(run);
            if script.iter().filter(|refused| **refused).count() < depth {
                for index in script.len()..trace.len() {
                    let mut next = script.clone();
                    next.resize(index, false);
                    next.push(true);
                    plans.push(next);
                }
            }
        }
        played
    }

    const ALL_OPERATIONS: [Operation; 10] = [
        Operation::JournalCreate,
        Operation::JournalHeader,
        Operation::JournalHeaderSync,
        Operation::JournalWrite,
        Operation::JournalSync,
        Operation::JournalTruncate,
        Operation::CheckpointCreate,
        Operation::CheckpointWrite,
        Operation::CheckpointSync,
        Operation::CheckpointRename,
    ];

    /// Les pas de l'essai dirigé : chaque sorte d'écriture au moins une fois, de part et
    /// d'autre d'un point de contrôle entraîné par la taille du journal — 400 octets : le
    /// troisième ou le quatrième pas en écrit un —, d'un point de contrôle demandé et
    /// d'une réouverture.
    const STEPS: [Step; 9] = {
        use Step::*;
        [Write, Write, Write, Rollback, Write, Checkpoint, Write, Reopen, Write]
    };

    /// Joue [`STEPS`] sous tous les plans d'au plus `depth` pannes, avec et sans
    /// synchronisation du journal. Renvoie le nombre de plans joués.
    fn explore_steps(depth: usize, seen: &mut Seen) -> usize {
        let mut played = 0;
        for sync in [false, true] {
            played += explore(PersistOptions { sync, checkpoint_wal_bytes: 400 }, &STEPS, depth, seen);
        }
        played
    }

    /// Chaque opération a échoué, et chaque suite d'une panne s'est présentée.
    fn check_coverage(seen: &Seen) {
        assert_eq!(seen.refused.iter().copied().collect::<Vec<_>>(), ALL_OPERATIONS, "opérations refusées");
        assert!(seen.refused_writes > 0 && seen.refused_checkpoints > 0 && seen.refused_openings > 0, "{seen:?}");
        assert!(seen.acknowledged_without_journal > 0 && seen.requested_without_journal > 0, "{seen:?}");
        assert!(seen.unrestored > 0 && seen.found_again > 0 && seen.turned_away > 0, "{seen:?}");
    }

    #[test]
    fn every_write_fault_leaves_what_was_acknowledged() {
        let mut seen = Seen::default();
        let played = explore_steps(2, &mut seen);
        println!("{played} plans d'au plus deux pannes : {}", seen.summary());
        check_coverage(&seen);
    }

    /// Un client sous des pannes tirées au hasard, pour chaque graine de `seeds` : `steps`
    /// pas — écritures, abandons, points de contrôle, réouvertures — pendant lesquels les
    /// pannes vont et viennent.
    fn random_faults(seeds: std::ops::RangeInclusive<u64>, steps: usize) -> Seen {
        let mut seen = Seen::default();
        for seed in seeds {
            let sync = seed % 2 == 0;
            let options = PersistOptions { sync, checkpoint_wal_bytes: 300 + 100 * (seed % 5) };
            let faults = Faults::default();
            let mut client = Client::new(format!("graine {seed}"), options, faults.clone());
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut turned_away = 0;
            for step in 0..steps {
                client.label = format!("graine {seed}, pas {step}");
                // Les pannes vont et viennent : aucune, puis une opération sur deux, sur
                // quatre ou sur huit.
                if rng.below(6) == 0 {
                    match rng.below(4) {
                        0 => faults.calm(),
                        rate => faults.refuse_randomly(rng.next(), 1 << rate),
                    }
                }
                // Un magasin à rouvrir reste lisible ; il est rouvert après quelques refus.
                if client.must_reopen {
                    turned_away += 1;
                }
                match rng.below(12) {
                    _ if turned_away > 2 => {
                        turned_away = 0;
                        client.reopen();
                    }
                    0..=6 => client.write(false),
                    7 => client.write(true),
                    8 | 9 => client.checkpoint(),
                    _ => {
                        turned_away = 0;
                        client.reopen();
                    }
                }
            }
            seen.add(client.finish());
        }
        seen
    }

    #[test]
    fn random_write_faults_leave_what_was_acknowledged() {
        let seen = random_faults(1..=24, 120);
        println!("pannes au hasard, 24 graines : {}", seen.summary());
        check_coverage(&seen);
        assert!(seen.acknowledged > 500 && seen.refused_writes > 100 && seen.checkpoints > 50, "{seen:?}");
        assert!(seen.refused_checkpoints > 20 && seen.refused_openings > 20 && seen.turned_away > 20, "{seen:?}");
    }

    /// Campagne longue, hors de la suite ordinaire :
    /// `cargo test -p rusted-storage --lib write_faults_campaign -- --ignored`. Les mêmes
    /// essais, plus loin : quatre pannes par plan au lieu de deux, et 600 graines au lieu
    /// de 24.
    #[test]
    #[ignore = "campagne longue"]
    fn write_faults_campaign() {
        let mut seen = Seen::default();
        let played = explore_steps(4, &mut seen);
        println!("{played} plans d'au plus quatre pannes : {}", seen.summary());
        check_coverage(&seen);
        let seen = random_faults(100..=699, 120);
        println!("pannes au hasard, 600 graines : {}", seen.summary());
        check_coverage(&seen);
    }

    /// Écrit le quad de numéro `n` dans une transaction à lui.
    fn write_quad(storage: &Storage, n: usize) -> Result<(), StorageError> {
        let mut tx = storage.transaction();
        let ids = encode(&mut tx, &quad(n), &mut BlankNodeMap::default());
        tx.insert(ids);
        tx.commit()
    }

    #[test]
    fn a_refused_journal_write_leaves_the_journal_as_it_was() {
        // L'écriture de l'enregistrement s'interrompt à mi-chemin ; ou bien il est écrit
        // en entier, et c'est sa synchronisation qui échoue.
        for operation in [Operation::JournalWrite, Operation::JournalSync] {
            let dir = TempDir::new("journal-refuse");
            let faults = Faults::default();
            let options = PersistOptions { sync: true, ..PersistOptions::default() };
            let storage = open_with(&dir.0, options, faults.clone()).unwrap();
            let states = run_transactions(&storage, 3);
            let journal = dir.0.join(wal_name(0));
            let before = fs::read(&journal).unwrap();
            let position = storage.snapshot().journal().unwrap();

            faults.refuse(&[operation]);
            let message = write_quad(&storage, 40).unwrap_err().to_string();
            assert!(message.contains(SIMULATED), "{message}");
            assert_eq!(refused(&faults.since(0)), [operation]);
            // Le journal est celui d'avant, octet pour octet ; l'état publié aussi.
            assert_eq!(fs::read(&journal).unwrap(), before, "{operation:?}");
            assert_eq!(&content(&storage), states.last().unwrap());
            assert_eq!(storage.snapshot().journal().unwrap(), position);

            // La transaction suivante prend dans le journal la place de celle qui a échoué.
            faults.calm();
            write_quad(&storage, 41).unwrap();
            let after = content(&storage);
            assert_eq!(after.len(), states.last().unwrap().len() + 1);
            let changes = storage.journal_changes(&position.position, &storage.snapshot().journal().unwrap(), usize::MAX);
            assert!(matches!(&changes, JournalChanges::Changes(changes) if changes.len() == 1), "{changes:?}");
            drop(storage);
            assert_eq!(content(&open(&dir.0, options).unwrap()), after, "{operation:?}");
        }
    }

    #[test]
    fn a_journal_that_cannot_be_restored_stops_writes_until_reopening() {
        let dir = TempDir::new("journal-non-retabli");
        let faults = Faults::default();
        let storage = open_with(&dir.0, fast(), faults.clone()).unwrap();
        let states = run_transactions(&storage, 3);
        let position = storage.snapshot().journal().unwrap();

        // L'enregistrement s'interrompt à mi-chemin, et le journal ne se laisse pas
        // ramener à sa longueur : il garde ce début d'enregistrement.
        faults.refuse(&[Operation::JournalWrite, Operation::JournalTruncate]);
        let message = write_quad(&storage, 40).unwrap_err().to_string();
        assert!(message.contains(SIMULATED), "{message}");
        assert_eq!(refused(&faults.since(0)), [Operation::JournalWrite, Operation::JournalTruncate]);
        assert!(fs::metadata(dir.0.join(wal_name(0))).unwrap().len() > position.position.offset);
        faults.calm();
        // Le fichier n'est plus celui que le magasin croit avoir : il refuse d'écrire, sans
        // rien tenter, et reste lisible.
        let mark = faults.mark();
        for n in [41, 42] {
            let message = write_quad(&storage, n).unwrap_err().to_string();
            assert!(message.contains("rouvert") && message.contains("rétabli"), "{message}");
        }
        let message = storage.checkpoint().unwrap_err().to_string();
        assert!(message.contains("rouvert"), "{message}");
        assert!(faults.since(mark).is_empty(), "un magasin à rouvrir ne tente aucune écriture");
        assert_eq!(&content(&storage), states.last().unwrap());
        assert_eq!(storage.snapshot().journal().unwrap(), position);
        drop(storage);

        // La réouverture écarte le début d'enregistrement, et le magasin écrit de nouveau.
        let storage = open(&dir.0, fast()).unwrap();
        assert_eq!(&content(&storage), states.last().unwrap());
        assert_eq!(storage.snapshot().journal().unwrap(), position);
        assert_eq!(fs::metadata(dir.0.join(wal_name(0))).unwrap().len(), position.position.offset);
        write_quad(&storage, 43).unwrap();
        let after = content(&storage);
        drop(storage);
        assert_eq!(content(&open(&dir.0, fast()).unwrap()), after);
    }

    /// La limite de ce qui précède : un enregistrement écrit en entier, dont la
    /// synchronisation échoue, et que le journal ne se laisse pas retirer. La transaction
    /// est refusée, et la réouverture la retrouve. Le magasin l'a signalé à sa façon : en
    /// exigeant d'être rouvert.
    #[test]
    fn a_refused_transaction_whose_record_could_not_be_erased_comes_back() {
        let dir = TempDir::new("journal-entier");
        let faults = Faults::default();
        let options = PersistOptions { sync: true, ..PersistOptions::default() };
        let storage = open_with(&dir.0, options, faults.clone()).unwrap();
        let states = run_transactions(&storage, 3);
        faults.refuse(&[Operation::JournalSync, Operation::JournalTruncate]);
        let message = write_quad(&storage, 41).unwrap_err().to_string();
        assert!(message.contains(SIMULATED), "{message}");
        faults.calm();
        assert_eq!(&content(&storage), states.last().unwrap());
        let message = write_quad(&storage, 42).unwrap_err().to_string();
        assert!(message.contains("rouvert"), "{message}");
        drop(storage);

        let storage = open(&dir.0, options).unwrap();
        let reopened = content(&storage);
        assert_eq!(reopened.len(), states.last().unwrap().len() + 1);
        assert!(states.last().unwrap().iter().all(|line| reopened.contains(line)));
        // C'est bien la transaction refusée : la réécrire ne change rien.
        write_quad(&storage, 41).unwrap();
        assert_eq!(content(&storage), reopened);
    }

    /// Ce qui suit une transaction refusée, avant l'écriture suivante.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Then {
        Nothing,
        Checkpoint,
        Reopening,
    }

    /// Les chaînes d'une transaction refusée restent dans le dictionnaire, comme celles
    /// d'une transaction abandonnée, et partent avec l'écriture suivante : dans son
    /// enregistrement du journal, ou dans un point de contrôle — qui en décharge alors le
    /// journal. Si c'est la place qui a manqué, il en faut donc ensuite pour elles aussi.
    /// Seule la réouverture les oublie : elles n'ont été écrites nulle part.
    #[test]
    fn the_strings_of_a_refused_transaction_leave_with_the_next_write() {
        const LONG: u64 = 4096;
        for then in [Then::Nothing, Then::Checkpoint, Then::Reopening] {
            let dir = TempDir::new("chaines");
            let faults = Faults::default();
            let mut storage = open_with(&dir.0, fast(), faults.clone()).unwrap();
            run_transactions(&storage, 3);
            let before = content(&storage);
            // La transaction refusée : un quad dont l'objet est un IRI de 4 Kio.
            faults.refuse(&[Operation::JournalWrite]);
            let mut tx = storage.transaction();
            let mut ids = encode(&mut tx, &quad(1), &mut BlankNodeMap::default());
            ids[2] = tx.interner().iri(&format!("http://example.org/{}", "x".repeat(LONG as usize)));
            tx.insert(ids);
            assert!(tx.commit().unwrap_err().to_string().contains(SIMULATED));
            faults.calm();
            let mut sequence = 0;
            match then {
                Then::Nothing => {}
                Then::Checkpoint => {
                    assert!(storage.checkpoint().unwrap());
                    assert!(fs::metadata(dir.0.join(CHECKPOINT_FILE)).unwrap().len() > LONG);
                    sequence = 1;
                }
                Then::Reopening => {
                    drop(storage);
                    storage = open(&dir.0, fast()).unwrap();
                    assert_eq!(content(&storage), before);
                }
            }
            // La transaction suivante n'apporte aucun terme : elle retire un quad.
            let journal = dir.0.join(wal_name(sequence));
            let length = fs::metadata(&journal).unwrap().len();
            let mut tx = storage.transaction();
            let ids = encode(&mut tx, &quad(1), &mut BlankNodeMap::default());
            tx.remove(ids);
            tx.commit().unwrap();
            let record = fs::metadata(&journal).unwrap().len() - length;
            if then == Then::Nothing {
                assert!(record > LONG, "{then:?} : enregistrement de {record} octets");
            } else {
                assert!(record < LONG / 16, "{then:?} : enregistrement de {record} octets");
            }
            let after = content(&storage);
            assert_eq!(after.len(), before.len() - 1);
            drop(storage);
            assert_eq!(content(&open(&dir.0, fast()).unwrap()), after, "{then:?}");
        }
    }

    /// Une vraie erreur d'écriture, sans le point d'injection : le fichier temporaire du
    /// point de contrôle est un lien vers `/dev/full`, où toute écriture échoue faute de
    /// place. Le second tour écrit plus d'un mébioctet : l'erreur survient alors au milieu
    /// de l'écriture, et non à sa fin.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_checkpoint_on_a_full_device_fails_alone() {
        use std::os::unix::fs::FileTypeExt;
        assert!(fs::metadata("/dev/full").is_ok_and(|device| device.file_type().is_char_device()), "/dev/full manque");
        for quads in [0, 60_000] {
            let dir = TempDir::new("plein");
            let storage = open(&dir.0, fast()).unwrap();
            run_transactions(&storage, 4);
            if quads > 0 {
                let mut tx = storage.transaction();
                let mut blank_nodes = BlankNodeMap::default();
                for n in 1000..1000 + quads {
                    let ids = encode(&mut tx, &quad(n), &mut blank_nodes);
                    tx.insert(ids);
                }
                tx.commit().unwrap();
            }
            let count = |storage: &Storage| storage.snapshot().state().quads().count();
            let before = count(&storage);
            let position = storage.snapshot().journal().unwrap();

            std::os::unix::fs::symlink("/dev/full", dir.0.join(CHECKPOINT_TMP)).unwrap();
            let error = storage.checkpoint().unwrap_err();
            assert!(matches!(&error, StorageError::Io(error) if error.kind() == io::ErrorKind::StorageFull), "{error}");
            // Le lien a disparu avec l'échec ; rien d'autre n'a changé.
            assert!(fs::symlink_metadata(dir.0.join(CHECKPOINT_TMP)).is_err(), "fichier temporaire laissé");
            assert!(!dir.0.join(CHECKPOINT_FILE).exists());
            assert_eq!(count(&storage), before);
            assert_eq!(storage.snapshot().journal().unwrap(), position);

            // Le magasin écrit toujours : dans son journal, puis dans un point de contrôle.
            write_quad(&storage, 500).unwrap();
            assert!(storage.checkpoint().unwrap());
            write_quad(&storage, 501).unwrap();
            assert_eq!(count(&storage), before + 2);
            drop(storage);
            let storage = open(&dir.0, fast()).unwrap();
            assert_eq!(count(&storage), before + 2, "{quads} quads");
            if quads == 0 {
                // Les index du magasin rouvert s'accordent ; à 60 000 quads, cette
                // vérification — un parcours par quad — serait trop longue.
                content(&storage);
            }
        }
    }
}
