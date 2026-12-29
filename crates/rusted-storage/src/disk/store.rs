//! Magasin en mode disque : ouverture, reprise, journal segmenté, validation.
//!
//! # Fichiers
//!
//! ```text
//! LOCK              verrou du répertoire
//! MANIFEST          état durable de référence (voir [`super::manifest`])
//! wal-<n>.log       segments du journal
//! run-<n>.dat       tranches triées des index (voir [`super::run`])
//! strings.dat       textes du dictionnaire (voir [`super::strings`])
//! triples.dat       termes-triplets
//! ```
//!
//! # Familles et repères de rejeu
//!
//! Les index sont groupés en quatre familles qui évoluent ensemble (voir [`Family`]).
//! À chaque famille est attaché un repère : le numéro du premier segment de journal
//! dont les enregistrements ne sont pas contenus dans ses fichiers. L'état d'une
//! famille est celui de ses fichiers, complété par le rejeu du journal à partir de
//! son repère.
//!
//! Le rejeu n'est exact que si une modification n'est jamais appliquée deux fois. La
//! règle qui le garantit : **les fichiers d'une famille ne changent, dans le
//! manifeste, qu'en absorbant tous ses niveaux volatils**, et son repère passe alors
//! au segment suivant.
//!
//! # Validation d'une transaction
//!
//! 1. Les familles dont les fichiers ont changé depuis le dernier manifeste écrivent
//!    leurs niveaux volatils dans des fichiers ; toutes, si la transaction est trop
//!    volumineuse pour le journal ou si le journal conservé est trop long.
//! 2. Si elle est journalisable, la transaction est écrite dans le segment courant,
//!    qui est synchronisé : elle est durable.
//! 3. Si des fichiers ont changé : les fichiers nouveaux et les textes sont
//!    synchronisés, un nouveau segment est créé, le manifeste est remplacé. Les
//!    familles sans niveau volatil prennent pour repère le nouveau segment ; les
//!    segments antérieurs au plus petit repère sont supprimés.
//!
//! # Reprise
//!
//! L'ouverture lit le manifeste, ouvre les tranches qu'il cite, supprime les fichiers
//! qu'il ne cite pas, ramène les textes à leur fin durable, puis rejoue les segments
//! conservés. Sa durée dépend du nombre de tranches et de la longueur du journal, non
//! du volume des données.

use super::context::{DiskContext, DiskOptions, MIN_MEMORY, parse_run_name};
use super::io::{read_exact_at, sync_directory, write_all_at};
use super::manifest::{self, FAMILIES, INDEXES, IndexState, Manifest, family_slot, index_family, slot};
use super::run::RunFile;
use super::strings;
use crate::dict::{DictWriter, Dictionary, DiskDictState, dt};
use crate::hash::FastMap;
use crate::id::{self, Id};
use crate::journal::{self, JournalPosition, JournalState};
use crate::lsm::LsmIndex;
use crate::persist::{
    Reader, check_change, corrupted, crc32, is_memory_store, lock_directory, put_u64, put_varint, read_changes,
    wal_name, write_changes,
};
use crate::state::State;
use crate::storage::{Change, CommitHook, Family, JournalFiles, Storage, StorageError};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const WAL_MAGIC: &[u8; 8] = b"RSTDWALD";
const WAL_VERSION: u32 = 1;
const WAL_HEADER_LEN: u64 = 8 + 4 + 8;
/// Nom du fichier des termes-triplets.
pub const TRIPLES_FILE: &str = "triples.dat";
/// Un terme-triplet : trois identifiants et leur somme de contrôle.
const TRIPLE_RECORD: usize = 3 * 8 + 4;

fn wal_header(segment: u64) -> [u8; WAL_HEADER_LEN as usize] {
    let mut header = [0u8; WAL_HEADER_LEN as usize];
    header[..8].copy_from_slice(WAL_MAGIC);
    header[8..12].copy_from_slice(&WAL_VERSION.to_le_bytes());
    header[12..].copy_from_slice(&segment.to_le_bytes());
    header
}

/// Crée le segment de journal `segment`, vide.
fn create_segment(directory: &Path, segment: u64, sync: bool) -> io::Result<File> {
    let mut file =
        OpenOptions::new().read(true).write(true).create(true).truncate(true).open(directory.join(wal_name(segment)))?;
    file.write_all(&wal_header(segment))?;
    if sync {
        file.sync_all()?;
        sync_directory(directory)?;
    }
    Ok(file)
}

fn parse_wal_name(name: &str) -> Option<u64> {
    name.strip_prefix("wal-")?.strip_suffix(".log")?.parse().ok()
}

// ----- étapes observables (essais de reprise) ----------------------------------------

/// Étapes de la validation auxquelles un essai peut photographier le répertoire : la
/// copie est ce qu'un arrêt brutal du processus à cet instant laisserait sur le disque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Niveaux volatils écrits, rien de validé.
    Flushed,
    /// Enregistrement de journal écrit.
    Journaled,
    /// Nouveau manifeste prêt, pas encore en place.
    ManifestReady,
    /// Nouveau manifeste en place, anciens fichiers encore présents.
    ManifestInstalled,
    /// Validation terminée.
    Done,
}

/// Demande de photographie du répertoire à une étape de la prochaine validation.
#[derive(Default)]
pub struct Probe {
    request: Mutex<Option<(Step, PathBuf)>>,
}

impl Probe {
    /// À l'étape `step` de la prochaine validation qui l'atteint, copie le répertoire
    /// du magasin dans `target`.
    pub fn copy_at(&self, step: Step, target: &Path) {
        *self.request.lock().unwrap_or_else(|e| e.into_inner()) = Some((step, target.to_owned()));
    }

    /// Vrai si la photographie demandée n'a pas encore eu lieu.
    pub fn is_pending(&self) -> bool {
        self.request.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }
}

/// Copie les fichiers de `from` dans `to`.
pub fn copy_directory(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            fs::copy(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

// ----- description des index -----------------------------------------------------------

/// État durable d'un index : ses niveaux sur disque et le nombre de clés qu'ils
/// contiennent. Les niveaux volatils n'en font pas partie : le journal les restitue.
fn describe<const N: usize>(index: &LsmIndex<N>) -> IndexState {
    let levels = index.disk_levels();
    let count = |run: Option<(u64, u64)>| run.map_or(0, |(_, len)| len);
    let adds: u64 = levels.iter().map(|level| count(level.adds)).sum();
    let dels: u64 = levels.iter().map(|level| count(level.dels)).sum();
    debug_assert!(adds >= dels, "plus de suppressions que d'ajouts sur disque");
    IndexState { len: adds.saturating_sub(dels), levels }
}

/// État de chaque index, dans l'ordre du manifeste.
fn describe_indexes(state: &State, dictionary: &LsmIndex<2>) -> [IndexState; INDEXES] {
    [
        describe(&state.spo),
        describe(&state.pos),
        describe(&state.osp),
        describe(&state.gspo),
        describe(&state.gpos),
        describe(&state.gosp),
        describe(&state.spog),
        describe(&state.posg),
        describe(&state.ospg),
        describe(&state.graphs),
        describe(dictionary),
    ]
}

/// Tranches de tous les index.
fn collect_runs(state: &State, dictionary: &LsmIndex<2>) -> FastMap<u64, Arc<RunFile>> {
    let mut runs = FastMap::default();
    let mut add = |run: &Arc<RunFile>| {
        runs.insert(run.id(), Arc::clone(run));
    };
    state.spo.runs().for_each(&mut add);
    state.pos.runs().for_each(&mut add);
    state.osp.runs().for_each(&mut add);
    state.gspo.runs().for_each(&mut add);
    state.gpos.runs().for_each(&mut add);
    state.gosp.runs().for_each(&mut add);
    state.spog.runs().for_each(&mut add);
    state.posg.runs().for_each(&mut add);
    state.ospg.runs().for_each(&mut add);
    state.graphs.runs().for_each(&mut add);
    dictionary.runs().for_each(&mut add);
    runs
}

const STATE_FAMILIES: [Family; 3] = [Family::Default, Family::Named, Family::Graphs];

/// Ce que le journal, ou le manifeste, contient déjà du dictionnaire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DictMark {
    strings_end: u64,
    datatypes: u64,
    langs: u64,
    triples: u64,
}

impl DictMark {
    fn of(dictionary: &Dictionary, writer: &DictWriter) -> Self {
        Self {
            strings_end: writer.disk.as_ref().expect("écrivain en mode disque").strings.end(),
            datatypes: dictionary.datatype_count(),
            langs: dictionary.lang_count(),
            triples: dictionary.triple_count(),
        }
    }
}

fn put_text(out: &mut Vec<u8>, text: &str) -> io::Result<()> {
    put_varint(out, text.len() as u64)?;
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

fn read_text<'a>(reader: &mut Reader<'a>) -> Result<&'a str, StorageError> {
    let length = reader.count(1)?;
    std::str::from_utf8(reader.take(length)?).map_err(|_| corrupted("journal : texte invalide"))
}

/// Enregistrement de journal d'une transaction : ce que le dictionnaire a gagné depuis
/// le dernier enregistrement, puis les modifications. Précédé de sa longueur et de sa
/// somme de contrôle.
fn encode_record(
    dictionary: &Dictionary,
    writer: &DictWriter,
    from: DictMark,
    to: DictMark,
    changes: &[Change],
) -> Result<Vec<u8>, StorageError> {
    let disk = dictionary.disk.as_ref().expect("dictionnaire en mode disque");
    let disk_writer = writer.disk.as_ref().expect("écrivain en mode disque");
    let mut record = vec![0u8; 8];
    // Octets ajoutés au fichier des textes : le rejeu y retrouve les chaînes créées.
    let texts = disk.strings.read_tail(&disk_writer.strings, from.strings_end)?;
    put_varint(&mut record, from.strings_end)?;
    put_varint(&mut record, texts.len() as u64)?;
    record.extend_from_slice(&texts);
    drop(texts);
    put_varint(&mut record, disk_writer.string_count)?;
    put_varint(&mut record, from.datatypes)?;
    put_varint(&mut record, to.datatypes - from.datatypes)?;
    for datatype in from.datatypes..to.datatypes {
        put_text(&mut record, dictionary.datatype_iri(datatype))?;
    }
    put_varint(&mut record, from.langs)?;
    put_varint(&mut record, to.langs - from.langs)?;
    for lang in from.langs..to.langs {
        put_text(&mut record, dictionary.lang_key(lang))?;
    }
    put_varint(&mut record, from.triples)?;
    put_varint(&mut record, to.triples - from.triples)?;
    for triple in from.triples..to.triples {
        for component in dictionary.triple(triple) {
            put_u64(&mut record, component)?;
        }
    }
    put_varint(&mut record, dictionary.bnode_counter())?;
    write_changes(&mut record, changes)?;
    let Ok(length) = u32::try_from(record.len() - 8) else {
        return Err(corrupted("transaction trop volumineuse pour le journal"));
    };
    let crc = crc32(&record[8..]);
    record[..4].copy_from_slice(&length.to_le_bytes());
    record[4..8].copy_from_slice(&crc.to_le_bytes());
    Ok(record)
}

/// Rejoue un enregistrement du segment `segment` : le dictionnaire toujours (c'est
/// sans effet pour ce qui est déjà en place), ses couples et chaque modification
/// seulement si le segment n'est pas antérieur au repère de leur famille.
fn apply_record(
    payload: &[u8],
    segment: u64,
    markers: &[u64; FAMILIES],
    dictionary: &Dictionary,
    writer: &mut DictWriter,
    state: &mut State,
) -> Result<(), StorageError> {
    let gap = || corrupted("journal : dictionnaire non contigu");
    let mut reader = Reader::new(payload);
    {
        let disk = dictionary.disk.as_ref().expect("dictionnaire en mode disque");
        let disk_writer = writer.disk.as_deref_mut().expect("écrivain en mode disque");
        let position = reader.varint()?;
        let length = reader.count(1)?;
        let texts = reader.take(length)?;
        disk.strings.restore(&mut disk_writer.strings, position, texts)?;
        let string_count = reader.varint()?;
        if segment >= markers[family_slot(Family::Dictionary)] {
            let mut pairs: Vec<[u64; 2]> = Vec::new();
            strings::for_each_record(position, texts, |string, text| pairs.push([dictionary.disk_hash(text), string]))?;
            pairs.sort_unstable();
            debug_assert!(pairs.iter().all(|pair| !disk_writer.index.contains(pair)), "couple du dictionnaire rejoué deux fois");
            disk_writer.index.apply(pairs, Vec::new())?;
            disk_writer.unpublished = true;
        }
        disk_writer.string_count = disk_writer.string_count.max(string_count);
    }
    {
        let mut interner = dictionary.interner(writer);
        let start = reader.varint()?;
        for offset in 0..reader.count(1)? as u64 {
            let iri = read_text(&mut reader)?;
            let (index, known) = (start + offset, dictionary.datatype_count());
            if index > known || (index == known && interner.datatype(iri) != index) {
                return Err(gap());
            }
        }
        let start = reader.varint()?;
        for offset in 0..reader.count(1)? as u64 {
            let key = read_text(&mut reader)?;
            let (index, known) = (start + offset, dictionary.lang_count());
            if index > known || (index == known && interner.restore_lang_key(key) != index) {
                return Err(gap());
            }
        }
        let start = reader.varint()?;
        for offset in 0..reader.count(24)? as u64 {
            let [s, p, o] = [reader.u64()?, reader.u64()?, reader.u64()?];
            let (index, known) = (start + offset, dictionary.triple_count());
            if index > known || (index == known && interner.triple(s, p, o) != id::triple(index, false)) {
                return Err(gap());
            }
        }
    }
    dictionary.set_bnode_counter(reader.varint()?);
    let changes = read_changes(&mut reader)?;
    if !reader.is_at_end() {
        return Err(corrupted("journal : enregistrement trop long"));
    }
    for change in changes {
        check_change(&change)?;
        if segment >= markers[family_slot(change.family())] {
            // Un bloc d'index illisible fait paraître absent ce qu'il porte : le retrait
            // d'un quad qui s'y trouve ressemble à une modification déjà appliquée. Ce
            // n'est pas un rejeu fautif — la lecture en échec a armé le verrou de
            // défaillance, et le magasin refusera de servir.
            debug_assert!(is_normalized(&change, state) || a_read_has_failed(dictionary), "modification rejouée deux fois : {change:?}");
            change.apply(state)?;
        }
    }
    Ok(())
}

/// Vrai si une lecture a échoué depuis l'ouverture : le verrou de défaillance est armé.
/// N'est consulté que par l'assertion de mise au point du rejeu : rien n'en reste dans
/// une construction de livraison.
fn a_read_has_failed(dictionary: &Dictionary) -> bool {
    dictionary.disk.as_ref().is_some_and(|disk| disk.context.health().is_err())
}

/// Les modifications que porte la charge d'un enregistrement, sans rien interpréter de
/// ce qui les précède (voir [`encode_record`]).
fn record_changes(payload: &[u8]) -> Result<Vec<Change>, StorageError> {
    let mut reader = Reader::new(payload);
    // Textes ajoutés au dictionnaire, et nombre de chaînes.
    reader.varint()?;
    let length = reader.count(1)?;
    reader.take(length)?;
    reader.varint()?;
    // Types de données, puis étiquettes de langue.
    for _ in 0..2 {
        reader.varint()?;
        for _ in 0..reader.count(1)? {
            read_text(&mut reader)?;
        }
    }
    // Termes-triplets, puis compteur des nœuds anonymes.
    reader.varint()?;
    let triples = reader.count(24)?;
    reader.take(triples * 24)?;
    reader.varint()?;
    let changes = read_changes(&mut reader)?;
    if !reader.is_at_end() {
        return Err(corrupted("journal : enregistrement trop long"));
    }
    for change in &changes {
        check_change(change)?;
    }
    Ok(changes)
}

/// Format d'un segment du journal, pour sa relecture (voir [`crate::journal`]).
fn journal_format(files: &JournalFiles, segment: u64, _seed: u64) -> journal::Format {
    journal::Format {
        header: wal_header(segment).to_vec(),
        seed: journal::disk_seed(files.store_seed, segment),
        changes: record_changes,
    }
}

/// Vrai si la modification s'applique à l'état sans redite : ses ajouts sont absents,
/// ses suppressions présentes (vérification des essais).
fn is_normalized(change: &Change, state: &State) -> bool {
    match change {
        Change::Triples { adds, dels } => {
            adds.iter().all(|key| !state.spo.contains(key)) && dels.iter().all(|key| state.spo.contains(key))
        }
        Change::Quads { adds, dels } => {
            adds.iter().all(|key| !state.gspo.contains(key)) && dels.iter().all(|key| state.gspo.contains(key))
        }
        Change::Graphs { adds, dels } => {
            adds.iter().all(|&graph| !state.contains_graph(graph)) && dels.iter().all(|&graph| state.contains_graph(graph))
        }
        Change::ClearDefault | Change::ClearNamed => true,
    }
}

/// Rejoue le segment `segment` ; renvoie la longueur de sa partie valide (0 si
/// l'en-tête même est incomplet) et le condensé de ses enregistrements, parti de `seed`
/// (voir [`crate::journal`]). Seul le dernier segment peut finir par un enregistrement
/// incomplet : celui d'une transaction qui n'a pas été acquittée.
fn replay_segment(
    path: &Path,
    segment: u64,
    last: bool,
    seed: u64,
    apply: &mut dyn FnMut(&[u8]) -> Result<(), StorageError>,
) -> Result<(u64, u64), StorageError> {
    let damaged = || corrupted(&format!("journal : segment {segment} altéré"));
    let file = File::open(path)?;
    let total = file.metadata()?.len();
    if total < WAL_HEADER_LEN {
        // Création interrompue : rien n'a pu y être validé.
        return if last { Ok((0, seed)) } else { Err(damaged()) };
    }
    let mut reader = BufReader::with_capacity(1 << 16, file);
    let mut header = [0u8; WAL_HEADER_LEN as usize];
    reader.read_exact(&mut header)?;
    if header != wal_header(segment) {
        return Err(corrupted(&format!("journal : en-tête du segment {segment} invalide")));
    }
    let mut position = WAL_HEADER_LEN;
    let mut digest = seed;
    let mut payload = Vec::new();
    while total - position >= 8 {
        let mut head = [0u8; 8];
        reader.read_exact(&mut head)?;
        let length = u64::from(u32::from_le_bytes([head[0], head[1], head[2], head[3]]));
        let crc = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        // Un enregistrement n'est jamais vide : une fin de fichier remplie de zéros
        // n'en est pas un.
        if length == 0 || length > total - position - 8 {
            break;
        }
        payload.resize(length as usize, 0);
        reader.read_exact(&mut payload)?;
        if crc32(&payload) != crc {
            break;
        }
        // L'enregistrement est intact : une incohérence serait une vraie corruption.
        apply(&payload)?;
        position += 8 + length;
        digest = journal::chain(digest, length as u32, crc);
    }
    if position != total && !last {
        return Err(damaged());
    }
    Ok((position, digest))
}

/// Relit les `count` premiers termes-triplets du fichier et le ramène à cette longueur.
fn read_triples(file: &File, count: u64) -> Result<Vec<[Id; 3]>, StorageError> {
    let damaged = |message: &str| corrupted(&format!("{TRIPLES_FILE} : {message}"));
    let length = count.checked_mul(TRIPLE_RECORD as u64).ok_or_else(|| damaged("taille invalide"))?;
    if file.metadata()?.len() < length {
        return Err(damaged("fichier plus court que ne le dit le manifeste (tronqué ?)"));
    }
    file.set_len(length)?;
    let mut triples = Vec::with_capacity(count as usize);
    let mut buffer = vec![0u8; (TRIPLE_RECORD * 4096).min(length as usize)];
    let mut offset = 0u64;
    while offset < length {
        let chunk = &mut buffer[..((length - offset) as usize).min(TRIPLE_RECORD * 4096)];
        read_exact_at(file, chunk, offset)?;
        for record in chunk.chunks_exact(TRIPLE_RECORD) {
            let (body, crc) = record.split_at(24);
            if crc32(body).to_le_bytes() != crc {
                return Err(damaged("terme-triplet altéré (somme de contrôle)"));
            }
            let component = |i: usize| u64::from_le_bytes(body[i * 8..i * 8 + 8].try_into().expect("8 octets"));
            triples.push([component(0), component(1), component(2)]);
        }
        offset += chunk.len() as u64;
    }
    Ok(triples)
}

/// Supprime les fichiers que le manifeste ne cite pas : restes d'une transaction
/// abandonnée, d'une fusion interrompue, ou fichiers remplacés dont la suppression n'a
/// pas eu lieu.
fn remove_orphans(directory: &Path, manifest: &Manifest) -> Result<(), StorageError> {
    let cited: std::collections::HashSet<u64> = manifest.files().collect();
    for entry in fs::read_dir(directory)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        let orphan = match (parse_run_name(&name), parse_wal_name(&name)) {
            (Some(run), _) => !cited.contains(&run),
            (_, Some(segment)) => segment < manifest.oldest_segment() || segment > manifest.segment,
            _ => *name == *manifest::TEMPORARY_NAME,
        };
        if orphan {
            let _ = fs::remove_file(directory.join(&*name));
        }
    }
    Ok(())
}

/// Moment de l'écriture du manifeste où une erreur est survenue.
enum Stage {
    /// L'ancien manifeste est toujours en place : rien n'a changé.
    Before,
    /// Le nouveau manifeste est en place, sans que sa durabilité soit acquise.
    After,
}

/// Journal et manifeste d'un magasin en mode disque : destinataire des transactions
/// validées.
struct DiskStore {
    directory: PathBuf,
    context: Arc<DiskContext>,
    /// Verrou du répertoire, relâché à la fermeture du fichier.
    _lock: File,
    /// Manifeste en vigueur.
    manifest: Manifest,
    /// Tranches que cite le manifeste en vigueur.
    live: FastMap<u64, Arc<RunFile>>,
    /// Segment courant du journal, sa longueur, et le condensé de ses enregistrements
    /// (voir [`crate::journal`]).
    wal: File,
    wal_len: u64,
    digest: u64,
    /// Segments conservés avant le segment courant : numéro et taille.
    older: Vec<(u64, u64)>,
    /// Ce que le journal et le manifeste contiennent du dictionnaire.
    logged: DictMark,
    triples: File,
    /// Après une erreur qui laisse les fichiers en avance sur la mémoire, le magasin
    /// refuse d'écrire jusqu'à sa réouverture.
    poisoned: Option<String>,
    probe: Option<Arc<Probe>>,
}

impl DiskStore {
    fn reached(&self, step: Step) {
        let Some(probe) = &self.probe else { return };
        let mut request = probe.request.lock().unwrap_or_else(|e| e.into_inner());
        if request.as_ref().is_some_and(|(wanted, _)| *wanted == step) {
            let (_, target) = request.take().expect("demande présente");
            copy_directory(&self.directory, &target).expect("copie du répertoire du magasin");
        }
    }

    fn journal_bytes(&self) -> u64 {
        self.older.iter().map(|&(_, bytes)| bytes).sum::<u64>() + self.wal_len
    }

    /// Écrit l'enregistrement de la transaction dans le segment courant.
    fn append(
        &mut self,
        dictionary: &Dictionary,
        writer: &DictWriter,
        to: DictMark,
        changes: &[Change],
    ) -> Result<(), StorageError> {
        let record = encode_record(dictionary, writer, self.logged, to, changes)?;
        let written = self
            .context
            .check_write()
            .and_then(|()| write_all_at(&self.wal, &record, self.wal_len))
            .and_then(|()| if self.context.sync() { self.wal.sync_data() } else { Ok(()) });
        if let Err(error) = written {
            // Efface l'enregistrement partiel : la transaction n'est pas validée.
            if self.wal.set_len(self.wal_len).is_err() {
                self.poisoned = Some(format!("le journal n'a pas pu être rétabli après une erreur d'écriture ({error})"));
            }
            return Err(error.into());
        }
        self.wal_len += record.len() as u64;
        self.logged = to;
        let length = u32::from_le_bytes([record[0], record[1], record[2], record[3]]);
        let crc = u32::from_le_bytes([record[4], record[5], record[6], record[7]]);
        self.digest = journal::chain(self.digest, length, crc);
        Ok(())
    }

    /// Ajoute à `triples.dat` les termes-triplets créés depuis le dernier manifeste.
    fn write_triples(&self, dictionary: &Dictionary, to: u64) -> Result<(), StorageError> {
        let from = self.manifest.triple_count;
        if to == from {
            return Ok(());
        }
        let mut buffer = Vec::with_capacity(((to - from) as usize).min(4096) * TRIPLE_RECORD);
        let mut offset = from * TRIPLE_RECORD as u64;
        for triple in from..to {
            let start = buffer.len();
            for component in dictionary.triple(triple) {
                buffer.extend_from_slice(&component.to_le_bytes());
            }
            let crc = crc32(&buffer[start..]);
            buffer.extend_from_slice(&crc.to_le_bytes());
            if buffer.len() >= 4096 * TRIPLE_RECORD || triple + 1 == to {
                write_all_at(&self.triples, &buffer, offset)?;
                offset += buffer.len() as u64;
                buffer.clear();
            }
        }
        if self.context.sync_files() {
            self.triples.sync_all()?;
        }
        Ok(())
    }

    /// Remplace le manifeste par la description de l'état `state` et ouvre un nouveau
    /// segment de journal.
    fn checkpoint(
        &mut self,
        dictionary: &Dictionary,
        writer: &DictWriter,
        state: &State,
        to: DictMark,
    ) -> Result<(), (Stage, StorageError)> {
        let before = |error: StorageError| (Stage::Before, error);
        let disk = dictionary.disk.as_ref().expect("dictionnaire en mode disque");
        let disk_writer = writer.disk.as_ref().expect("écrivain en mode disque");
        let sync = self.context.sync_files();

        // Tout ce que le manifeste va citer doit être durable avant lui.
        let (strings_end, strings_tail_crc) = disk.strings.sync(&disk_writer.strings).map_err(before)?;
        debug_assert_eq!(strings_end, to.strings_end);
        self.write_triples(dictionary, to.triples).map_err(before)?;
        let runs = collect_runs(state, &disk_writer.index);
        for (number, run) in &runs {
            if !self.live.contains_key(number) {
                run.sync().map_err(before)?;
            }
        }
        // Le segment sortant aussi : des familles en dépendent encore.
        if sync {
            self.wal.sync_data().map_err(|e| before(e.into()))?;
        }
        let segment = self.manifest.segment + 1;
        let wal = create_segment(&self.directory, segment, sync).map_err(|e| before(e.into()))?;

        let mut datatypes = self.manifest.datatypes.clone();
        let mut langs = self.manifest.langs.clone();
        datatypes.extend((datatypes.len() as u64..to.datatypes).map(|i| dictionary.datatype_iri(i).to_owned()));
        langs.extend((langs.len() as u64..to.langs).map(|i| dictionary.lang_key(i).to_owned()));
        let mut markers = self.manifest.markers;
        for family in STATE_FAMILIES {
            if state.volatile_len(family) == 0 {
                markers[family_slot(family)] = segment;
            }
        }
        if disk_writer.index.volatile_len() == 0 {
            markers[family_slot(Family::Dictionary)] = segment;
        }
        let manifest = Manifest {
            next_file: self.context.next_file(),
            segment,
            seed: dictionary.seed(),
            strings_end,
            strings_tail_crc,
            string_count: disk_writer.string_count,
            triple_count: to.triples,
            bnode_counter: dictionary.bnode_counter(),
            datatypes,
            langs,
            indexes: describe_indexes(state, &disk_writer.index),
            markers,
        };
        let temporary = self.directory.join(manifest::TEMPORARY_NAME);
        let installed = (|| -> io::Result<()> {
            self.context.check_write()?;
            let mut file = File::create(&temporary)?;
            file.write_all(&manifest.encode())?;
            if sync {
                file.sync_all()?;
            }
            drop(file);
            self.reached(Step::ManifestReady);
            fs::rename(&temporary, self.directory.join(manifest::FILE_NAME))
        })();
        if let Err(error) = installed {
            // L'ancien manifeste reste en vigueur : le segment préparé et le manifeste
            // inachevé ne servent à rien.
            drop(wal);
            let _ = fs::remove_file(self.directory.join(wal_name(segment)));
            let _ = fs::remove_file(&temporary);
            return Err(before(error.into()));
        }
        self.reached(Step::ManifestInstalled);

        // Le nouveau manifeste fait foi.
        let oldest = manifest.oldest_segment();
        self.older.push((self.manifest.segment, self.wal_len));
        self.older.retain(|&(number, _)| {
            if number < oldest {
                let _ = fs::remove_file(self.directory.join(wal_name(number)));
            }
            number >= oldest
        });
        self.manifest = manifest;
        self.wal = wal;
        self.wal_len = WAL_HEADER_LEN;
        self.digest = journal::disk_seed(self.manifest.seed, segment);
        self.logged = to;
        for (number, run) in &runs {
            if !self.live.contains_key(number) {
                run.mark_live();
            }
        }
        for (number, run) in &self.live {
            if !runs.contains_key(number) {
                run.mark_obsolete();
            }
        }
        self.live = runs;
        if sync {
            sync_directory(&self.directory).map_err(|e| (Stage::After, e.into()))?;
        }
        Ok(())
    }

}

impl CommitHook for DiskStore {
    fn on_commit(
        &mut self,
        dictionary: &Dictionary,
        writer: &mut DictWriter,
        state: &mut State,
        changes: Option<&[Change]>,
    ) -> Result<(), StorageError> {
        if let Some(message) = &self.poisoned {
            return Err(StorageError::Io(io::Error::other(format!(
                "le magasin doit être rouvert avant toute écriture : {message}"
            ))));
        }
        let tuning = *self.context.tuning();
        let to = DictMark::of(dictionary, writer);
        let journalable = changes.is_some()
            && to.strings_end - self.logged.strings_end <= tuning.log_text_bytes as u64
            && to.triples - self.logged.triples <= tuning.log_limit as u64;

        // 1. Les familles dont les fichiers ont changé absorbent leurs niveaux volatils.
        let everything = !journalable || self.journal_bytes() > self.context.checkpoint_wal_bytes();
        let mut flush = [everything; FAMILIES];
        {
            let disk_writer = writer.disk.as_ref().expect("écrivain en mode disque");
            let current = describe_indexes(state, &disk_writer.index);
            for (index, (now, then)) in current.iter().zip(&self.manifest.indexes).enumerate() {
                if now.levels != then.levels {
                    flush[family_slot(index_family(index))] = true;
                }
            }
        }
        for family in STATE_FAMILIES {
            if flush[family_slot(family)] {
                state.flush_family(family)?;
            }
        }
        if flush[family_slot(Family::Dictionary)] {
            let disk_writer = writer.disk.as_deref_mut().expect("écrivain en mode disque");
            disk_writer.index.flush_volatile()?;
            disk_writer.unpublished = true;
        }
        self.reached(Step::Flushed);

        // 2. Le journal rend la transaction durable.
        if let (true, Some(changes)) = (journalable, changes) {
            self.append(dictionary, writer, to, changes)?;
            self.reached(Step::Journaled);
        }

        // 3. Le manifeste enregistre les fichiers nouveaux.
        if flush.contains(&true) {
            match self.checkpoint(dictionary, writer, state, to) {
                // Une transaction que le journal ne rapporte pas n'est restituée que par
                // les fichiers : aucun segment antérieur ne sert plus, et les positions
                // qui y ont été prises ne désignent plus rien ([`CommitHook::journal`]).
                Ok(()) => debug_assert!(
                    journalable || self.manifest.oldest_segment() == self.manifest.segment,
                    "transaction non journalisée sans que tous les niveaux volatils soient écrits"
                ),
                // La transaction est durable par le journal : l'ancien manifeste et le
                // rejeu la restituent. Le manifeste sera refait à la validation suivante.
                Err(_) if journalable => {}
                Err((Stage::Before, error)) => return Err(error),
                Err((Stage::After, error)) => {
                    self.poisoned = Some(format!("la durabilité du manifeste n'est pas acquise ({error})"));
                    return Err(error);
                }
            }
        }
        self.reached(Step::Done);
        Ok(())
    }

    fn checkpoint(&mut self, _dictionary: &Dictionary, _state: &State) -> Result<(), StorageError> {
        // En mode disque, un point de contrôle est une transaction vide validée par le
        // manifeste (voir `Storage::checkpoint`).
        Ok(())
    }

    fn journal(&self) -> Option<JournalState> {
        Some(JournalState {
            position: JournalPosition { file: self.manifest.segment, offset: self.wal_len, digest: self.digest },
            // Les segments antérieurs au plus petit repère de rejeu sont supprimés.
            origin: self.manifest.oldest_segment(),
            seed: journal::disk_seed(self.manifest.seed, self.manifest.segment),
        })
    }
}

/// Ouvre (ou crée) un magasin en mode disque dans `directory`.
pub fn open(directory: &Path, options: &DiskOptions) -> Result<Storage, StorageError> {
    open_probed(directory, options, None)
}

/// Comme [`open`], avec de quoi photographier le répertoire à une étape d'une
/// validation (essais de reprise).
pub fn open_with_probe(directory: &Path, options: &DiskOptions) -> Result<(Storage, Arc<Probe>), StorageError> {
    let probe = Arc::new(Probe::default());
    Ok((open_probed(directory, options, Some(Arc::clone(&probe)))?, probe))
}

fn open_probed(directory: &Path, options: &DiskOptions, probe: Option<Arc<Probe>>) -> Result<Storage, StorageError> {
    if options.tuning.is_none() && options.memory < MIN_MEMORY {
        return Err(StorageError::Options(format!(
            "le budget mémoire du stockage en mode disque est de {} octets ; le minimum est de {} Mio",
            options.memory,
            MIN_MEMORY >> 20
        )));
    }
    fs::create_dir_all(directory)?;
    let lock = lock_directory(directory)?;
    let context = Arc::new(DiskContext::new(directory, options));
    let sync = context.sync_files();

    let manifest = match Manifest::read(directory)? {
        Some(manifest) => manifest,
        None => {
            if is_memory_store(directory) {
                return Err(StorageError::Mode(format!(
                    "le répertoire {} contient un magasin en mode mémoire ; il ne s'ouvre pas en mode disque \
                     (conversion : `rusted dump`, puis `rusted load --storage disk` dans un répertoire neuf)",
                    directory.display()
                )));
            }
            // Le manifeste est écrit le premier : c'est lui qui fixe le mode du répertoire.
            use std::hash::{BuildHasher, Hasher};
            let seed = std::collections::hash_map::RandomState::new().build_hasher().finish();
            let manifest = Manifest::empty(seed, dt::WELL_KNOWN.iter().map(|iri| (*iri).to_owned()).collect());
            manifest.write(directory, sync)?;
            manifest
        }
    };
    context.reserve_files_below(manifest.next_file);
    remove_orphans(directory, &manifest)?;

    // Index : les tranches que cite le manifeste.
    fn index<const N: usize>(context: &Arc<DiskContext>, state: &IndexState) -> Result<LsmIndex<N>, StorageError> {
        let Ok(len) = usize::try_from(state.len) else { return Err(corrupted("manifeste : index trop grand")) };
        LsmIndex::from_disk(context, len, &state.levels)
    }
    let indexes = &manifest.indexes;
    let mut state = State {
        spo: index(&context, &indexes[slot::SPO])?,
        pos: index(&context, &indexes[slot::POS])?,
        osp: index(&context, &indexes[slot::OSP])?,
        gspo: index(&context, &indexes[slot::GSPO])?,
        gpos: index(&context, &indexes[slot::GPOS])?,
        gosp: index(&context, &indexes[slot::GOSP])?,
        spog: index(&context, &indexes[slot::SPOG])?,
        posg: index(&context, &indexes[slot::POSG])?,
        ospg: index(&context, &indexes[slot::OSPG])?,
        graphs: index(&context, &indexes[slot::GRAPHS])?,
    };
    let dictionary_index: LsmIndex<2> = index(&context, &indexes[slot::DICTIONARY])?;
    let live = collect_runs(&state, &dictionary_index);

    // Dictionnaire : textes ramenés à leur fin durable, termes-triplets relus.
    let triples_file =
        OpenOptions::new().read(true).write(true).create(true).truncate(false).open(directory.join(TRIPLES_FILE))?;
    let triples = read_triples(&triples_file, manifest.triple_count)?;
    let (dictionary, mut dict_writer) = Dictionary::open_on_disk(
        &context,
        DiskDictState {
            seed: manifest.seed,
            strings_end: manifest.strings_end,
            strings_tail_crc: manifest.strings_tail_crc,
            string_count: manifest.string_count,
            index: dictionary_index,
            datatypes: manifest.datatypes.clone(),
            langs: manifest.langs.clone(),
            triples,
            bnode_counter: manifest.bnode_counter,
        },
    )?;

    // Rejeu des segments conservés.
    let mut older = Vec::new();
    let mut current = None;
    for segment in manifest.oldest_segment()..=manifest.segment {
        let last = segment == manifest.segment;
        let path = directory.join(wal_name(segment));
        if !path.exists() {
            if last {
                break;
            }
            return Err(corrupted(&format!("journal : segment {segment} manquant")));
        }
        let seed = journal::disk_seed(manifest.seed, segment);
        let (valid, digest) = replay_segment(&path, segment, last, seed, &mut |payload| {
            apply_record(payload, segment, &manifest.markers, &dictionary, &mut dict_writer, &mut state)
        })?;
        if last {
            current = Some((path, valid, digest));
        } else {
            older.push((segment, valid));
        }
    }
    let (wal, wal_len, digest) = match current {
        Some((path, valid, digest)) if valid >= WAL_HEADER_LEN => {
            let file = OpenOptions::new().read(true).write(true).open(path)?;
            // Coupe la fin incomplète pour que les ajouts suivants se raccordent.
            file.set_len(valid)?;
            (file, valid, digest)
        }
        _ => (
            create_segment(directory, manifest.segment, sync)?,
            WAL_HEADER_LEN,
            journal::disk_seed(manifest.seed, manifest.segment),
        ),
    };
    dictionary.publish(&mut dict_writer);
    if let Some(error) = dict_writer.failure() {
        return Err(error);
    }
    context.health()?;

    let mut store = DiskStore {
        directory: directory.to_owned(),
        context: Arc::clone(&context),
        _lock: lock,
        logged: DictMark::of(&dictionary, &dict_writer),
        manifest,
        live,
        wal,
        wal_len,
        digest,
        older,
        triples: triples_file,
        poisoned: None,
        probe: None,
    };
    // Si le rejeu a écrit des fichiers, un manifeste les enregistre : la reprise
    // suivante n'aura pas à le refaire.
    let files_changed = {
        let disk_writer = dict_writer.disk.as_ref().expect("écrivain en mode disque");
        let current = describe_indexes(&state, &disk_writer.index);
        current.iter().zip(&store.manifest.indexes).any(|(now, then)| now.levels != then.levels)
    };
    if files_changed {
        store.on_commit(&dictionary, &mut dict_writer, &mut state, Some(&[]))?;
        dictionary.publish(&mut dict_writer);
    }
    store.probe = probe;
    let store_seed = store.manifest.seed;
    let journal_sync = context.sync();
    let mut storage = Storage::from_disk_parts(dictionary, dict_writer, state, context);
    storage.set_journal_files(JournalFiles {
        directory: directory.to_owned(),
        sync: journal_sync,
        format: journal_format,
        store_seed,
    });
    storage.set_commit_hook(Some(Box::new(store)));
    Ok(storage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dict::BlankNodeMap;
    use crate::disk::context::Tuning;
    use crate::lsm::tests::Rng;
    use crate::persist::tests::{TempDir, content, encode, quad, run_transactions};
    use crate::state::GraphSelector;
    use rusted_model::{GraphName, Literal, NamedNode, Quad, Subject, Term, Triple};
    use std::collections::BTreeSet;

    /// Réglages réduits : niveaux minuscules, pour que de petites transactions
    /// provoquent fusions, manifestes et transactions non journalisées.
    fn tiny(memory_levels: usize, level_base: usize, pending_limit: usize, log_limit: usize) -> Tuning {
        Tuning {
            cache_bytes: 32 * 1024,
            memory_levels,
            pending_limit,
            io_buffer: 4096,
            log_limit,
            log_text_bytes: 1 << 16,
            level_base,
            level_fanout_bits: 2,
        }
    }

    fn options(tuning: Tuning) -> DiskOptions {
        DiskOptions { sync: false, sync_files: false, tuning: Some(tuning), block_bytes: 256, ..DiskOptions::default() }
    }

    /// Réglages sous lesquels les petites transactions ne touchent que le journal.
    fn journal_only() -> DiskOptions {
        options(tiny(1, 4096, 4096, 4096))
    }

    fn iri(text: &str) -> NamedNode {
        NamedNode::new_unchecked(format!("http://example.org/{text}"))
    }

    /// Quad numéro `n`, sans nœud anonyme : deux numéros donnent deux quads distincts.
    fn sample(n: usize) -> Quad {
        let object = match n % 7 {
            0 => Term::NamedNode(iri(&format!("o{n}"))),
            1 => Term::Literal(Literal::new_simple(format!("valeur {n}"))),
            2 => Term::Literal(Literal::new_typed(n.to_string(), NamedNode::new_unchecked(rusted_model::vocab::xsd::INTEGER))),
            3 => Term::Literal(Literal::new_lang(format!("mot {n}"), if n % 2 == 0 { "fr" } else { "de" }).unwrap()),
            4 => Term::Literal(Literal::new_typed(format!("{n}.5"), iri(&format!("type-{}", n % 3)))),
            5 => Term::Triple(Box::new(Triple {
                subject: Subject::NamedNode(iri("a")),
                predicate: iri("b"),
                object: Term::Literal(Literal::new_simple(format!("cité {n}"))),
            })),
            // De temps en temps, un texte plus long qu'une page du fichier des textes.
            _ if n % 211 == 6 => Term::Literal(Literal::new_simple(format!("long {n} {}", "é".repeat(12_000)))),
            _ => Term::Literal(Literal::new_simple(format!("{n} {}", "x".repeat(n % 300)))),
        };
        let graph_name = match n % 4 {
            0 => GraphName::NamedNode(iri(&format!("g{}", n % 3))),
            _ => GraphName::DefaultGraph,
        };
        Quad { subject: Subject::NamedNode(iri(&format!("s{}", n % 97))), predicate: iri(&format!("p{}", n % 5)), object, graph_name }
    }

    /// Contenu attendu d'un magasin : numéros des quads présents, graphes existants.
    #[derive(Clone, Default)]
    struct Model {
        quads: BTreeSet<usize>,
        graphs: BTreeSet<String>,
    }

    impl Model {
        fn lines(&self) -> Vec<String> {
            let mut lines: Vec<String> = self
                .quads
                .iter()
                .map(|&n| {
                    let quad = sample(n);
                    format!("{} {} {} {:?}", Term::from(quad.subject), Term::from(quad.predicate), quad.object, quad.graph_name)
                })
                .collect();
            lines.extend(self.graphs.iter().map(|graph| format!("graphe {:?}", GraphName::NamedNode(iri(graph)))));
            lines.sort();
            lines
        }

        fn in_graph(n: usize, graph: &str) -> bool {
            matches!(sample(n).graph_name, GraphName::NamedNode(name) if name == iri(graph))
        }

        fn is_default(n: usize) -> bool {
            sample(n).graph_name == GraphName::DefaultGraph
        }
    }

    fn insert(tx: &mut crate::Transaction<'_>, model: &mut Model, n: usize) {
        let quad = sample(n);
        let ids = encode(tx, &quad, &mut BlankNodeMap::default());
        tx.insert(ids);
        model.quads.insert(n);
        if let GraphName::NamedNode(_) = quad.graph_name {
            model.graphs.insert(format!("g{}", n % 3));
        }
    }

    fn remove(tx: &mut crate::Transaction<'_>, model: &mut Model, n: usize) {
        let ids = encode(tx, &sample(n), &mut BlankNodeMap::default());
        tx.remove(ids);
        model.quads.remove(&n);
    }

    /// Fichiers de tranches présents dans un répertoire.
    fn run_files(directory: &Path) -> BTreeSet<u64> {
        fs::read_dir(directory).unwrap().filter_map(|entry| parse_run_name(&entry.unwrap().file_name().to_string_lossy())).collect()
    }

    fn segments(directory: &Path) -> BTreeSet<u64> {
        fs::read_dir(directory).unwrap().filter_map(|entry| parse_wal_name(&entry.unwrap().file_name().to_string_lossy())).collect()
    }

    /// Un répertoire fermé ne contient que ce que cite son manifeste.
    fn check_files(directory: &Path) -> Manifest {
        let manifest = Manifest::read(directory).unwrap().expect("manifeste");
        assert_eq!(run_files(directory), manifest.files().collect::<BTreeSet<u64>>(), "tranches hors manifeste");
        let expected: BTreeSet<u64> = (manifest.oldest_segment()..=manifest.segment).collect();
        assert_eq!(segments(directory), expected, "segments de journal");
        assert!(!directory.join(manifest::TEMPORARY_NAME).exists());
        manifest
    }

    #[test]
    fn reopening_restores_everything() {
        for tuning in [tiny(1, 8, 16, 64), tiny(2, 4, 8, 4), tiny(1, 4096, 4096, 4096)] {
            let dir = TempDir::new("disque-reprise");
            let options = options(tuning);
            let storage = open(&dir.0, &options).unwrap();
            assert!(storage.is_persistent() && storage.disk_context().is_some());
            assert!(storage.dictionary().is_on_disk());
            let states = run_transactions(&storage, 12);
            let bnodes = storage.dictionary().bnode_counter();
            drop(storage);
            check_files(&dir.0);
            let storage = open(&dir.0, &options).unwrap();
            assert_eq!(&content(&storage), states.last().unwrap());
            assert!(storage.dictionary().bnode_counter() >= bnodes);
            // Le magasin rouvert reste modifiable, et ses ajouts survivent à leur tour.
            let more = run_transactions(&storage, 3);
            drop(storage);
            let storage = open(&dir.0, &options).unwrap();
            assert_eq!(&content(&storage), more.last().unwrap());
            assert!(storage.health().is_ok());
        }
    }

    #[test]
    fn a_new_directory_is_a_disk_store_from_the_start() {
        let dir = TempDir::new("disque-neuf");
        let storage = open(&dir.0, &journal_only()).unwrap();
        assert!(dir.0.join(manifest::FILE_NAME).exists());
        assert!(!is_memory_store(&dir.0));
        assert!(content(&storage).is_empty());
        // Un second magasin ne peut pas ouvrir le même répertoire.
        assert!(matches!(open(&dir.0, &journal_only()), Err(StorageError::Locked(_))));
        drop(storage);
        // Le mode mémoire le refuse, sans y toucher.
        assert!(matches!(crate::persist::open(&dir.0, crate::PersistOptions::default()), Err(StorageError::Mode(_))));
        assert!(open(&dir.0, &journal_only()).is_ok());
        // Et le mode disque refuse un répertoire du mode mémoire.
        let memory = TempDir::new("disque-autre-mode");
        let storage = crate::persist::open(&memory.0, crate::PersistOptions { sync: false, ..Default::default() }).unwrap();
        run_transactions(&storage, 2);
        let expected = content(&storage);
        drop(storage);
        let error = open(&memory.0, &journal_only()).err().expect("mode refusé").to_string();
        assert!(error.contains("mode mémoire"), "{error}");
        assert!(!memory.0.join(manifest::FILE_NAME).exists());
        let storage = crate::persist::open(&memory.0, crate::PersistOptions { sync: false, ..Default::default() }).unwrap();
        assert_eq!(content(&storage), expected);
    }

    /// Ce qu'un scénario a rencontré au moment de ses réouvertures.
    #[derive(Debug, Default)]
    struct Coverage {
        reopenings: usize,
        /// Réouvertures avec des enregistrements de journal à rejouer.
        with_journal: usize,
        /// Réouvertures où les familles n'ont pas toutes le même repère de rejeu.
        with_uneven_markers: usize,
        /// Réouvertures avec plusieurs segments de journal conservés.
        with_several_segments: usize,
        /// Manifestes écrits (d'après le numéro du dernier segment).
        manifests: u64,
        /// Plus grand nombre de tranches citées.
        files: usize,
    }

    impl Coverage {
        fn observe(&mut self, directory: &Path) {
            let manifest = check_files(directory);
            self.reopenings += 1;
            let journal: u64 = (manifest.oldest_segment()..=manifest.segment)
                .map(|segment| fs::metadata(directory.join(wal_name(segment))).unwrap().len() - WAL_HEADER_LEN)
                .sum();
            self.with_journal += usize::from(journal > 0);
            self.with_uneven_markers += usize::from(manifest.markers.iter().any(|&marker| marker != manifest.markers[0]));
            self.with_several_segments += usize::from(manifest.oldest_segment() < manifest.segment);
            self.manifests = manifest.segment - 1;
            self.files = self.files.max(manifest.files().count());
        }
    }

    /// Suite aléatoire de transactions, d'abandons, de points de contrôle, de
    /// compactages et de réouvertures, comparée à un modèle.
    fn scenario(seed: u64, tunings: &[Tuning], rounds: usize, checkpoint_wal_bytes: u64) -> Coverage {
        scenario_with_faults(seed, tunings, rounds, checkpoint_wal_bytes, false).0
    }

    /// Comme [`scenario`] ; avec `faults`, les écritures de fichier d'une transaction
    /// sur trois échouent à partir d'un instant quelconque, comme sur un disque qui se
    /// remplit. Renvoie aussi le nombre de validations refusées et le nombre de celles
    /// qui ont abouti malgré une panne.
    fn scenario_with_faults(
        seed: u64,
        tunings: &[Tuning],
        rounds: usize,
        checkpoint_wal_bytes: u64,
        faults: bool,
    ) -> (Coverage, usize, usize) {
        let (mut refused, mut survived) = (0usize, 0usize);
        let mut coverage = Coverage::default();
        let dir = TempDir::new("disque-scenario");
        let options_for = |tuning: Tuning| DiskOptions { checkpoint_wal_bytes, ..options(tuning) };
        let mut rng = Rng(seed);
        let mut storage = open(&dir.0, &options_for(tunings[0])).unwrap();
        let mut model = Model::default();
        let mut next_quad = 0usize;
        for round in 0..rounds {
            let faulty = faults && rng.below(3) == 0;
            if faulty {
                storage.disk_context().unwrap().refuse_writes_after(Some(rng.below(60)));
            }
            let mut tx = storage.transaction();
            let mut next = model.clone();
            for _ in 0..1 + rng.below(3) {
                match rng.below(24) {
                    0..=11 => {
                        // Ajouts : numéros neufs, parfois déjà présents.
                        let most = if rng.below(5) == 0 { 90 } else { 12 };
                        let count = 1 + rng.below(most) as usize;
                        for _ in 0..count {
                            let n = if rng.below(6) == 0 { rng.below(next_quad as u64 + 1) as usize } else { next_quad };
                            next_quad = next_quad.max(n + 1);
                            insert(&mut tx, &mut next, n);
                        }
                    }
                    12..=17 => {
                        let most = if rng.below(5) == 0 { 60 } else { 8 };
                        let count = 1 + rng.below(most) as usize;
                        for _ in 0..count {
                            remove(&mut tx, &mut next, rng.below(next_quad as u64 + 1) as usize);
                        }
                    }
                    18 => {
                        tx.clear(GraphSelector::Default);
                        next.quads.retain(|&n| !Model::is_default(n));
                    }
                    19 | 20 => {
                        let name = format!("g{}", rng.below(3));
                        let graph = tx.interner().iri(iri(&name).as_str());
                        if rng.below(2) == 0 {
                            tx.clear(GraphSelector::Named(graph));
                        } else {
                            tx.drop_graph(graph);
                            next.graphs.remove(&name);
                        }
                        next.quads.retain(|&n| !Model::in_graph(n, &name));
                    }
                    21 => {
                        let name = format!("vide{}", rng.below(2));
                        let graph = tx.interner().iri(iri(&name).as_str());
                        tx.create_graph(graph);
                        next.graphs.insert(name);
                    }
                    22 => {
                        tx.clear(GraphSelector::AnyNamed);
                        next.quads.retain(|&n| Model::is_default(n));
                    }
                    _ => {
                        tx.drop_named_graphs();
                        next.quads.retain(|&n| Model::is_default(n));
                        next.graphs.clear();
                    }
                }
            }
            if rng.below(10) == 0 {
                tx.compact();
            }
            assert!(faulty || !tx.has_failed());
            if rng.below(6) == 0 {
                tx.rollback();
            } else {
                match tx.commit() {
                    Ok(()) => {
                        survived += usize::from(faulty);
                        model = next;
                    }
                    // Une validation refusée ne laisse rien de la transaction.
                    Err(error) if faulty => {
                        assert!(error.to_string().contains("panne simulée"), "tour {round} : {error}");
                        refused += 1;
                    }
                    Err(error) => panic!("validation du tour {round} : {error}"),
                }
            }
            storage.disk_context().unwrap().refuse_writes_after(None);
            assert_eq!(content(&storage), model.lines(), "contenu après le tour {round} (graine {seed})");
            match rng.below(12) {
                0 => assert!(storage.checkpoint().unwrap()),
                1..=3 => {
                    drop(storage);
                    coverage.observe(&dir.0);
                    let tuning = tunings[rng.below(tunings.len() as u64) as usize];
                    storage = open(&dir.0, &options_for(tuning)).unwrap();
                    assert_eq!(content(&storage), model.lines(), "contenu après réouverture au tour {round} (graine {seed})");
                }
                _ => {}
            }
            assert!(storage.health().is_ok());
        }
        drop(storage);
        coverage.observe(&dir.0);
        // Un dernier contrôle après réouverture avec chacun des réglages.
        for &tuning in tunings {
            let storage = open(&dir.0, &options_for(tuning)).unwrap();
            assert_eq!(content(&storage), model.lines());
        }
        (coverage, refused, survived)
    }

    #[test]
    fn random_transactions_survive_reopening() {
        // Niveaux minuscules, tout sur disque dès quelques quads ; transactions
        // journalisées ou non selon leur taille.
        let first = scenario(1, &[tiny(1, 8, 16, 40)], 150, 64 << 20);
        let second = scenario(2, &[tiny(2, 4, 8, 6)], 150, 64 << 20);
        // Journal conservé très court : les familles sont vidées sans cesse.
        let third = scenario(3, &[tiny(1, 16, 32, 64)], 120, 400);
        // Presque tout en mémoire et dans le journal.
        let fourth = scenario(4, &[tiny(1, 4096, 4096, 4096)], 120, 64 << 20);
        // Les scénarios rencontrent bien les cas qu'ils visent : rejeu d'un journal
        // réparti sur plusieurs segments, familles aux repères différents.
        for coverage in [&first, &second, &third] {
            assert!(coverage.reopenings >= 20 && coverage.manifests >= 40 && coverage.files >= 10, "{coverage:?}");
            assert!(coverage.with_journal >= 5, "{coverage:?}");
        }
        assert!(first.with_uneven_markers >= 10 && first.with_several_segments >= 10, "{first:?}");
        assert!(fourth.with_journal >= 10 && fourth.with_uneven_markers >= 10, "{fourth:?}");
    }

    #[test]
    fn write_errors_fail_the_transaction_only() {
        // Des écritures refusées à un instant quelconque d'une transaction sur trois :
        // dans une fusion, dans le fichier des textes, dans le journal, dans le
        // manifeste. La transaction échoue en entier ou aboutit en entier, et le
        // magasin continue de servir, d'écrire et de se rouvrir.
        let mut totals = (0, 0);
        for (seed, tuning) in [(11, tiny(1, 8, 16, 40)), (12, tiny(2, 4, 8, 6)), (13, tiny(1, 16, 32, 64)), (14, tiny(1, 4096, 4096, 4096))] {
            let (coverage, refused, survived) = scenario_with_faults(seed, &[tuning], 150, 64 << 20, true);
            assert!(coverage.reopenings >= 15, "{coverage:?}");
            assert!(refused >= 5, "graine {seed} : {refused} validations refusées seulement");
            totals = (totals.0 + refused, totals.1 + survived);
        }
        // Certaines pannes surviennent après l'enregistrement de journal, ou jamais :
        // la transaction est alors acquise, et le manifeste refait plus tard.
        assert!(totals.0 >= 40 && totals.1 >= 5, "{totals:?}");
    }

    #[test]
    fn a_full_disk_refuses_writes_and_keeps_serving() {
        let dir = TempDir::new("disque-plein");
        let options = options(tiny(1, 8, 16, 60));
        let storage = open(&dir.0, &options).unwrap();
        let context = Arc::clone(storage.disk_context().unwrap());
        let mut model = Model::default();
        let mut tx = storage.transaction();
        for n in 0..120 {
            insert(&mut tx, &mut model, n);
        }
        tx.commit().unwrap();
        let before = model.lines();
        context.refuse_writes_after(Some(0));
        // Petite transaction : le journal ne peut pas être écrit.
        let mut tx = storage.transaction();
        insert(&mut tx, &mut model.clone(), 500);
        let error = tx.commit().unwrap_err().to_string();
        assert!(error.contains("panne simulée"), "{error}");
        // Grosse transaction : une fusion échoue en cours de route.
        let mut tx = storage.transaction();
        let mut ignored = model.clone();
        for n in 600..900 {
            insert(&mut tx, &mut ignored, n);
        }
        assert!(tx.has_failed());
        assert!(tx.commit().is_err());
        // Point de contrôle et compactage échouent de même.
        assert!(storage.checkpoint().is_err());
        let mut tx = storage.transaction();
        tx.compact();
        assert!(tx.commit().is_err());
        // Les lectures continuent, sur l'état de la dernière transaction acquittée.
        assert_eq!(content(&storage), before);
        assert!(storage.health().is_ok());
        // De la place revient : les écritures reprennent, sans réouverture.
        context.refuse_writes_after(None);
        let mut tx = storage.transaction();
        for n in 600..700 {
            insert(&mut tx, &mut model, n);
        }
        tx.commit().unwrap();
        assert!(storage.checkpoint().unwrap());
        assert_eq!(content(&storage), model.lines());
        drop(storage);
        check_files(&dir.0);
        assert_eq!(content(&open(&dir.0, &options).unwrap()), model.lines());
    }

    /// Campagne longue, hors de la suite ordinaire :
    /// `cargo test -p rusted-storage --lib many_seeds -- --ignored`.
    #[test]
    #[ignore = "campagne longue"]
    fn random_transactions_many_seeds() {
        let tunings = [tiny(1, 8, 16, 40), tiny(2, 4, 8, 6), tiny(1, 16, 32, 64), tiny(2, 8, 64, 200), tiny(1, 8, 4, 4), tiny(1, 4096, 4096, 4096)];
        for seed in 100..160u64 {
            let tuning = tunings[(seed % 6) as usize];
            scenario(seed, &[tuning], 120, if seed % 4 == 0 { 400 } else { 64 << 20 });
            // Réglages changeant d'une ouverture à l'autre (nombre de niveaux volatils).
            scenario(seed + 1000, &[tunings[(seed % 5) as usize], tunings[((seed + 3) % 5) as usize]], 100, 64 << 20);
            // Pannes d'écriture.
            scenario_with_faults(seed + 2000, &[tuning], 120, 64 << 20, true);
        }
    }

    #[test]
    fn stores_reopen_under_another_budget() {
        // Le nombre de niveaux volatils et le seuil d'application changent d'une
        // ouverture à l'autre, comme avec un autre budget mémoire.
        let coverage = scenario(5, &[tiny(1, 8, 16, 40), tiny(2, 8, 64, 200), tiny(1, 8, 4, 4)], 150, 64 << 20);
        assert!(coverage.reopenings >= 20 && coverage.with_journal >= 5, "{coverage:?}");
    }

    /// Photographie le répertoire à l'étape `step` d'une validation et vérifie ce
    /// qu'une reprise en tire.
    fn crash_at(step: Step, journalable: bool) {
        let dir = TempDir::new("disque-panne");
        // Niveau 0 de 8 entrées, journal jusqu'à 60 quads.
        let options = options(tiny(1, 8, 16, 60));
        let (storage, probe) = open_with_probe(&dir.0, &options).unwrap();
        let mut model = Model::default();
        // Un passé fait de fichiers et de journal.
        for round in 0..6 {
            let mut tx = storage.transaction();
            for n in round * 5..round * 5 + if round == 2 { 40 } else { 5 } {
                insert(&mut tx, &mut model, n);
            }
            tx.commit().unwrap();
        }
        let before_model = model.clone();
        let before = model.lines();
        assert_eq!(content(&storage), before);

        // La transaction observée : assez grosse pour changer des fichiers ; au-delà
        // de 60 quads, elle n'est pas journalisée.
        let copy = TempDir::new("disque-panne-copie");
        probe.copy_at(step, &copy.0);
        let mut tx = storage.transaction();
        for n in 1000..1000 + if journalable { 30 } else { 90 } {
            insert(&mut tx, &mut model, n);
        }
        remove(&mut tx, &mut model, 3);
        tx.commit().unwrap();
        let after = model.lines();
        assert_eq!(content(&storage), after);
        if step == Step::Journaled && !journalable {
            assert!(probe.is_pending(), "une transaction non journalisée n'écrit pas dans le journal");
            return;
        }
        assert!(!probe.is_pending(), "étape {step:?} non atteinte");

        // Ce que la reprise restitue : tout ou rien.
        let durable = match step {
            Step::Flushed => false,
            Step::Journaled | Step::ManifestReady => journalable,
            Step::ManifestInstalled | Step::Done => true,
        };
        let recovered = open(&copy.0, &options).unwrap();
        assert_eq!(content(&recovered), if durable { after.clone() } else { before.clone() }, "étape {step:?}");
        assert!(recovered.health().is_ok());
        // Le magasin repris se modifie et se rouvre.
        let mut model = if durable { model } else { before_model };
        let mut tx = recovered.transaction();
        for n in 5000..5012 {
            insert(&mut tx, &mut model, n);
        }
        tx.commit().unwrap();
        assert_eq!(content(&recovered), model.lines());
        drop(recovered);
        check_files(&copy.0);
        assert_eq!(content(&open(&copy.0, &options).unwrap()), model.lines(), "seconde reprise, étape {step:?}");
    }

    #[test]
    fn a_crash_at_any_step_leaves_all_or_nothing() {
        for step in [Step::Flushed, Step::Journaled, Step::ManifestReady, Step::ManifestInstalled, Step::Done] {
            crash_at(step, true);
            crash_at(step, false);
        }
    }

    #[test]
    fn a_crash_during_a_transaction_leaves_the_previous_state() {
        let dir = TempDir::new("disque-panne-transaction");
        let options = options(tiny(1, 8, 16, 60));
        let storage = open(&dir.0, &options).unwrap();
        let mut model = Model::default();
        let mut tx = storage.transaction();
        for n in 0..50 {
            insert(&mut tx, &mut model, n);
        }
        tx.commit().unwrap();
        let before = model.lines();
        // Une transaction volumineuse en cours : ses fichiers existent, non validés.
        let mut tx = storage.transaction();
        let mut ignored = model.clone();
        for n in 100..400 {
            insert(&mut tx, &mut ignored, n);
        }
        tx.flush();
        let manifest = Manifest::read(&dir.0).unwrap().unwrap();
        let cited: BTreeSet<u64> = manifest.files().collect();
        assert!(run_files(&dir.0).len() > cited.len(), "la transaction en cours a écrit des tranches");
        let copy = TempDir::new("disque-panne-transaction-copie");
        copy_directory(&dir.0, &copy.0).unwrap();
        let recovered = open(&copy.0, &options).unwrap();
        assert_eq!(content(&recovered), before);
        drop(recovered);
        check_files(&copy.0);
        // L'abandon de la transaction supprime ses fichiers ; ceux du dictionnaire,
        // qui garde ses chaînes, attendent la prochaine validation.
        tx.rollback();
        let kept: BTreeSet<u64> = cited.iter().copied().chain(storage.dictionary_run_ids()).collect();
        assert_eq!(run_files(&dir.0), kept);
        assert_eq!(content(&storage), before);
        // Les chaînes de la transaction abandonnée sont reprises par la suivante.
        let mut tx = storage.transaction();
        insert(&mut tx, &mut model, 150);
        tx.commit().unwrap();
        drop(storage);
        check_files(&dir.0);
        assert_eq!(content(&open(&dir.0, &options).unwrap()), model.lines());
    }

    #[test]
    fn journal_truncated_at_every_byte() {
        let dir = TempDir::new("disque-coupure");
        let options = journal_only();
        let storage = open(&dir.0, &options).unwrap();
        run_transactions(&storage, 4);
        assert!(storage.checkpoint().unwrap());
        let baseline = content(&storage);
        let segment = Manifest::read(&dir.0).unwrap().unwrap().segment;
        assert_eq!(segments(&dir.0), BTreeSet::from([segment]), "le point de contrôle repart d'un journal vide");
        let journal_path = dir.0.join(wal_name(segment));
        let mut lengths = Vec::new();
        let mut states = Vec::new();
        let mut blank_nodes = BlankNodeMap::default();
        for t in 0..6usize {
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
            lengths.push(fs::metadata(&journal_path).unwrap().len());
            states.push(content(&storage));
        }
        drop(storage);
        let journal = fs::read(&journal_path).unwrap();
        assert_eq!(journal.len() as u64, *lengths.last().unwrap());
        for cut in 0..=journal.len() {
            let copy = TempDir::new("disque-coupure-copie");
            copy_directory(&dir.0, &copy.0).unwrap();
            fs::write(copy.0.join(wal_name(segment)), &journal[..cut]).unwrap();
            let storage = open(&copy.0, &options).unwrap();
            let complete = lengths.iter().filter(|&&length| length <= cut as u64).count();
            let expected = if complete == 0 { &baseline } else { &states[complete - 1] };
            assert_eq!(&content(&storage), expected, "coupure à l'octet {cut}");
            // Le magasin repris accepte de nouvelles transactions, durables elles aussi.
            if cut % 11 == 0 {
                let mut tx = storage.transaction();
                let ids = encode(&mut tx, &quad(1000 + cut), &mut BlankNodeMap::default());
                tx.insert(ids);
                tx.commit().unwrap();
                let after = content(&storage);
                drop(storage);
                assert_eq!(content(&open(&copy.0, &options).unwrap()), after, "reprise après coupure à {cut}");
            }
        }
        // Une fin de fichier remplie de zéros n'est pas un enregistrement.
        let copy = TempDir::new("disque-coupure-zeros");
        copy_directory(&dir.0, &copy.0).unwrap();
        let mut padded = journal.clone();
        padded.resize(journal.len() + 64, 0);
        fs::write(copy.0.join(wal_name(segment)), &padded).unwrap();
        assert_eq!(&content(&open(&copy.0, &options).unwrap()), states.last().unwrap());
        // Un enregistrement altéré arrête le rejeu à la transaction précédente.
        for record in 0..lengths.len() {
            let start = if record == 0 { WAL_HEADER_LEN } else { lengths[record - 1] };
            let copy = TempDir::new("disque-coupure-alteration");
            copy_directory(&dir.0, &copy.0).unwrap();
            let mut altered = journal.clone();
            altered[start as usize + 9] ^= 0x40;
            fs::write(copy.0.join(wal_name(segment)), &altered).unwrap();
            let expected = if record == 0 { &baseline } else { &states[record - 1] };
            assert_eq!(&content(&open(&copy.0, &options).unwrap()), expected, "enregistrement {record}");
        }
    }

    #[test]
    fn orphan_files_are_removed_at_opening() {
        let dir = TempDir::new("disque-orphelins");
        let options = options(tiny(1, 8, 16, 60));
        let storage = open(&dir.0, &options).unwrap();
        let states = run_transactions(&storage, 10);
        drop(storage);
        let manifest = check_files(&dir.0);
        assert!(manifest.files().count() > 0);
        fs::write(dir.0.join(super::super::context::run_name(manifest.next_file + 7)), b"reste d'une fusion").unwrap();
        fs::write(dir.0.join(wal_name(manifest.segment + 1)), b"segment jamais mis en service").unwrap();
        fs::write(dir.0.join(manifest::TEMPORARY_NAME), b"manifeste inacheve").unwrap();
        fs::write(dir.0.join("notes.txt"), b"fichier etranger").unwrap();
        let storage = open(&dir.0, &options).unwrap();
        assert_eq!(&content(&storage), states.last().unwrap());
        drop(storage);
        check_files(&dir.0);
        assert!(dir.0.join("notes.txt").exists(), "un fichier étranger n'est pas touché");
    }

    #[test]
    fn checkpoint_empties_the_journal() {
        let dir = TempDir::new("disque-controle");
        let options = journal_only();
        let storage = open(&dir.0, &options).unwrap();
        let states = run_transactions(&storage, 8);
        let before = Manifest::read(&dir.0).unwrap().unwrap();
        assert_eq!(before.files().count(), 0, "rien n'a encore quitté le journal");
        assert!(fs::metadata(dir.0.join(wal_name(before.segment))).unwrap().len() > WAL_HEADER_LEN);
        assert!(storage.checkpoint().unwrap());
        let after = Manifest::read(&dir.0).unwrap().unwrap();
        assert_eq!(after.segment, before.segment + 1);
        assert_eq!(after.markers, [after.segment; FAMILIES]);
        assert!(after.files().count() > 0);
        assert_eq!(fs::metadata(dir.0.join(wal_name(after.segment))).unwrap().len(), WAL_HEADER_LEN);
        assert_eq!(&content(&storage), states.last().unwrap());
        drop(storage);
        check_files(&dir.0);
        let storage = open(&dir.0, &options).unwrap();
        assert_eq!(&content(&storage), states.last().unwrap());
        // Un point de contrôle sans rien de nouveau ne change que le numéro de segment.
        assert!(storage.checkpoint().unwrap());
        let again = Manifest::read(&dir.0).unwrap().unwrap();
        assert_eq!(again.indexes, after.indexes);
    }

    #[test]
    fn snapshots_keep_replaced_files_alive() {
        let dir = TempDir::new("disque-instantanes");
        let options = options(tiny(1, 8, 16, 60));
        let storage = open(&dir.0, &options).unwrap();
        let mut model = Model::default();
        let mut tx = storage.transaction();
        for n in 0..200 {
            insert(&mut tx, &mut model, n);
        }
        tx.commit().unwrap();
        let old = storage.snapshot();
        // Les tranches des index de quads : ce que l'instantané retient. (Le
        // dictionnaire, lui, se lit toujours dans sa dernière version publiée.)
        let old_manifest = Manifest::read(&dir.0).unwrap().unwrap();
        let old_files: BTreeSet<u64> =
            old_manifest.indexes[..slot::DICTIONARY].iter().flat_map(IndexState::files).collect();
        assert!(old_files.len() >= 3);
        let old_quads: Vec<_> = old.state().quads().collect();
        // Tout est réécrit : suppressions, ajouts, compactage, point de contrôle.
        let mut tx = storage.transaction();
        for n in 0..150 {
            remove(&mut tx, &mut model, n);
        }
        for n in 300..420 {
            insert(&mut tx, &mut model, n);
        }
        tx.compact();
        tx.commit().unwrap();
        assert!(storage.checkpoint().unwrap());
        assert_eq!(content(&storage), model.lines());
        // L'ancien instantané lit toujours ses fichiers, que le manifeste ne cite plus.
        let manifest = Manifest::read(&dir.0).unwrap().unwrap();
        let cited: BTreeSet<u64> = manifest.files().collect();
        assert!(old_files.iter().any(|file| !cited.contains(file)));
        assert!(old_files.is_subset(&run_files(&dir.0)));
        assert_eq!(old.state().quads().collect::<Vec<_>>(), old_quads);
        assert_eq!(old.state().len(), 200);
        drop(old);
        assert_eq!(run_files(&dir.0), cited, "les fichiers remplacés partent avec leur dernier lecteur");
        assert!(storage.health().is_ok());
    }

    #[test]
    fn damaged_files_are_reported() {
        let dir = TempDir::new("disque-alteration");
        let options = options(tiny(1, 8, 16, 60));
        let storage = open(&dir.0, &options).unwrap();
        let mut model = Model::default();
        let mut tx = storage.transaction();
        for n in 0..300 {
            insert(&mut tx, &mut model, n);
        }
        tx.commit().unwrap();
        assert!(storage.checkpoint().unwrap());
        drop(storage);
        let manifest = check_files(&dir.0);

        // Manifeste altéré : le magasin ne s'ouvre pas.
        let copy = TempDir::new("disque-alteration-manifeste");
        copy_directory(&dir.0, &copy.0).unwrap();
        let mut bytes = fs::read(copy.0.join(manifest::FILE_NAME)).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0x04;
        fs::write(copy.0.join(manifest::FILE_NAME), &bytes).unwrap();
        assert!(matches!(open(&copy.0, &options), Err(StorageError::Corrupted(_))));

        // Tranche manquante ou tronquée : le magasin ne s'ouvre pas.
        let victim = manifest.indexes[slot::SPO].files().next().expect("une tranche SPO");
        let name = super::super::context::run_name(victim);
        let copy = TempDir::new("disque-alteration-tranche");
        copy_directory(&dir.0, &copy.0).unwrap();
        fs::remove_file(copy.0.join(&name)).unwrap();
        assert!(matches!(open(&copy.0, &options), Err(StorageError::Corrupted(_))));
        let copy = TempDir::new("disque-alteration-troncature");
        copy_directory(&dir.0, &copy.0).unwrap();
        let bytes = fs::read(copy.0.join(&name)).unwrap();
        fs::write(copy.0.join(&name), &bytes[..bytes.len() - 10]).unwrap();
        assert!(matches!(open(&copy.0, &options), Err(StorageError::Corrupted(_))));

        // Bloc altéré : l'ouverture réussit, la lecture du bloc arme le verrou de
        // défaillance, et plus aucune transaction n'est validée.
        let copy = TempDir::new("disque-alteration-bloc");
        copy_directory(&dir.0, &copy.0).unwrap();
        let mut bytes = fs::read(copy.0.join(&name)).unwrap();
        bytes[40] ^= 0x01;
        fs::write(copy.0.join(&name), &bytes).unwrap();
        let storage = open(&copy.0, &options).unwrap();
        assert!(storage.health().is_ok());
        let seen = storage.snapshot().state().scan(GraphSelector::Default, 0, 0, 0).count();
        assert!(seen < storage.snapshot().state().default_graph_len());
        let error = storage.health().unwrap_err().to_string();
        assert!(error.contains("altéré"), "{error}");
        let mut tx = storage.transaction();
        insert(&mut tx, &mut model.clone(), 9000);
        assert!(tx.commit().is_err());

        // Terme-triplet altéré : le magasin ne s'ouvre pas.
        let copy = TempDir::new("disque-alteration-triplets");
        copy_directory(&dir.0, &copy.0).unwrap();
        let mut bytes = fs::read(copy.0.join(TRIPLES_FILE)).unwrap();
        assert!(!bytes.is_empty());
        bytes[5] ^= 0x01;
        fs::write(copy.0.join(TRIPLES_FILE), &bytes).unwrap();
        assert!(matches!(open(&copy.0, &options), Err(StorageError::Corrupted(_))));
    }

    /// Contenu d'un magasin dont des fichiers sont peut-être illisibles : `None` dès
    /// qu'un terme ne se lit pas.
    fn readable_content(storage: &Storage) -> Option<Vec<String>> {
        let snapshot = storage.snapshot();
        let dictionary = snapshot.dictionary();
        let mut lines = Vec::new();
        for [s, p, o, g] in snapshot.state().quads() {
            lines.push(format!("{} {} {} {:?}", dictionary.decode(s)?, dictionary.decode(p)?, dictionary.decode(o)?, dictionary.decode_graph(g)?));
        }
        for graph in snapshot.state().graph_names() {
            lines.push(format!("graphe {:?}", dictionary.decode_graph(graph)?));
        }
        lines.sort();
        Some(lines)
    }

    /// Le journal se rejoue aussi par-dessus des fichiers abîmés. Ce qu'un bloc illisible
    /// porte paraît absent : le retrait d'un quad qui s'y trouve ressemble alors à une
    /// modification déjà appliquée, ce que le rejeu tient, sous les assertions de mise au
    /// point, pour une faute du programme. Ce n'en est pas une : la lecture en échec a
    /// armé le verrou de défaillance. L'ouverture aboutit donc sans s'interrompre — elle
    /// refuse, ou rend un magasin dont le verrou est armé, ou un magasin juste.
    #[test]
    fn the_journal_is_replayed_over_damaged_files() {
        let dir = TempDir::new("disque-rejeu-abime");
        let options = journal_only();
        let mut model = Model::default();
        {
            let storage = open(&dir.0, &options).unwrap();
            let mut tx = storage.transaction();
            for n in 0..300 {
                insert(&mut tx, &mut model, n);
            }
            tx.commit().unwrap();
            assert!(storage.checkpoint().unwrap());
            // Ce que seul le journal porte : des retraits de quads rangés dans les
            // fichiers d'index, et des ajouts.
            for round in 0..5 {
                let mut tx = storage.transaction();
                for n in (round * 60..round * 60 + 60).step_by(7) {
                    remove(&mut tx, &mut model, n);
                }
                insert(&mut tx, &mut model, 1000 + round);
                tx.commit().unwrap();
            }
            assert_eq!(content(&storage), model.lines());
        }
        let expected = model.lines();
        let runs = run_files(&dir.0);
        assert!(runs.len() >= 4, "{} fichiers de tranches seulement", runs.len());
        let (mut refused, mut armed, mut right) = (0, 0, 0);
        for run in runs {
            let name = super::super::context::run_name(run);
            let bytes = fs::read(dir.0.join(&name)).unwrap();
            for position in (0..bytes.len()).step_by((bytes.len() / 24).max(1)) {
                let copy = TempDir::new("disque-rejeu-abime-copie");
                copy_directory(&dir.0, &copy.0).unwrap();
                let mut damaged = bytes.clone();
                damaged[position] ^= 0x10;
                fs::write(copy.0.join(&name), &damaged).unwrap();
                match open(&copy.0, &options) {
                    Err(_) => refused += 1,
                    Ok(storage) => {
                        let read = readable_content(&storage);
                        match storage.health() {
                            Err(_) => armed += 1,
                            // Sans lecture en échec, le contenu est le bon : l'octet
                            // altéré n'était lu par personne.
                            Ok(()) => {
                                assert_eq!(read.as_ref(), Some(&expected), "{name}, octet {position}");
                                right += 1;
                            }
                        }
                    }
                }
            }
        }
        // Le cas visé s'est présenté : des magasins ouverts sur un fichier illisible,
        // verrou armé.
        assert!(armed > 0, "{refused} refus, {armed} verrous armés, {right} magasins justes");
    }

    #[test]
    fn a_large_load_stays_within_the_pending_limit() {
        let dir = TempDir::new("disque-chargement");
        // Seuil d'application de 64 quads : le chargement s'applique au fil de l'eau.
        let options = options(tiny(1, 16, 64, 64));
        let storage = open(&dir.0, &options).unwrap();
        let mut model = Model::default();
        let mut tx = storage.transaction();
        for n in 0..3000 {
            insert(&mut tx, &mut model, n);
            assert!(tx.pending() < 64);
        }
        // Un lot d'un seul tenant est découpé de même.
        let mut blank_nodes = BlankNodeMap::default();
        let mut triples = Vec::new();
        let mut quads = Vec::new();
        for n in 3000..3500 {
            let [s, p, o, g] = encode(&mut tx, &sample(n), &mut blank_nodes);
            if g == id::NONE { triples.push([s, p, o]) } else { quads.push([g, s, p, o]) }
            model.quads.insert(n);
        }
        tx.insert_batch(triples, quads);
        assert!(tx.pending() < 64);
        tx.commit().unwrap();
        assert_eq!(content(&storage), model.lines());
        drop(storage);
        let manifest = check_files(&dir.0);
        assert_eq!(manifest.markers, [manifest.segment; FAMILIES], "un chargement non journalisé vide toutes les familles");
        let storage = open(&dir.0, &options).unwrap();
        assert_eq!(content(&storage), model.lines());
        assert_eq!(storage.snapshot().state().len(), 3500);
    }
}
