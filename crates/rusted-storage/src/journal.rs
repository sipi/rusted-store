//! Positions dans le journal d'un magasin durable, et relecture de ce qu'il rapporte.
//!
//! Un magasin durable est, à tout instant, ce que disent ses fichiers de référence — le
//! point de contrôle en mode mémoire, le manifeste et les tranches en mode disque —
//! complété par les enregistrements de son journal. Chaque transaction validée y ajoute
//! un enregistrement : la **position** atteinte dans le journal désigne donc un état du
//! magasin, d'une ouverture à l'autre, tant que le fichier de journal existe.
//!
//! C'est ce qui permet de garder sur disque ce qui a été calculé d'un état — les
//! triplets déduits d'un graphe, par exemple — et de le reprendre plus tard : la
//! position dit de quel état il s'agit, et le journal, relu de cette position à celle
//! de l'état courant, dit ce qui a changé depuis ([`crate::Storage::journal_changes`]).
//!
//! Une position porte, outre le numéro du fichier et la longueur atteinte, un
//! **condensé** des enregistrements qui la précèdent dans le fichier. Deux histoires
//! différentes qui mèneraient au même fichier et à la même longueur — un journal dont la
//! fin a été perdue lors d'une panne du système, puis réécrite autrement — n'ont pas le
//! même condensé : une position prise dans l'une n'est pas reconnue dans l'autre.

use crate::persist::crc32;
use crate::storage::{Change, StorageError};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

/// Position d'un état dans le journal d'un magasin durable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JournalPosition {
    /// Numéro du fichier de journal : celui du point de contrôle qu'il complète (mode
    /// mémoire), ou celui du segment (mode disque).
    pub file: u64,
    /// Longueur du fichier, en octets, après le dernier enregistrement qui mène à l'état.
    pub offset: u64,
    /// Condensé des enregistrements du fichier jusqu'à cette longueur.
    pub digest: u64,
}

/// Où en est le journal pour un état publié.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JournalState {
    /// Position de l'état.
    pub position: JournalPosition,
    /// Numéro du plus ancien fichier de journal conservé : les positions prises dans un
    /// fichier antérieur ne désignent plus rien.
    pub origin: u64,
    /// Condensé de départ du fichier courant, d'où part le condensé de ses positions.
    /// En mode mémoire, il dépend du point de contrôle que le fichier complète ; en mode
    /// disque, du magasin et du numéro du segment.
    pub seed: u64,
}

impl JournalState {
    /// Vrai si le journal conservé dit encore tout ce qui a changé depuis `position` :
    /// son fichier existe toujours, et elle n'est pas postérieure à cet état.
    pub fn covers(&self, position: &JournalPosition) -> bool {
        position.file >= self.origin && !self.precedes(position)
    }

    /// Vrai si `position` est postérieure à cet état.
    pub fn precedes(&self, position: &JournalPosition) -> bool {
        (position.file, position.offset) > (self.position.file, self.position.offset)
    }
}

/// Ce que le journal rapporte entre une position et un état.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JournalChanges {
    /// Les modifications des transactions validées de l'une à l'autre : une tranche par
    /// transaction, dans l'ordre. Elles sont normalisées, comme celles que reçoit un
    /// [`crate::CommitObserver`].
    Changes(Vec<Vec<Change>>),
    /// La position est postérieure à l'état : le journal n'a encore rien à en dire.
    Later,
    /// Le journal ne dit plus ce qui a changé depuis la position — son fichier n'existe
    /// plus, ou n'est pas celui où elle a été prise — ou ne le dit pas dans la limite
    /// demandée.
    Lost,
}

/// Mélange d'un mot de 64 bits (finition de SplitMix64).
const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Condensé de départ d'un fichier de journal du mode mémoire : il dépend du numéro du
/// point de contrôle que le fichier complète et de la somme de contrôle de ce point de
/// contrôle (0 s'il n'y en a pas encore).
pub(crate) const fn memory_seed(sequence: u64, checkpoint_crc: u32) -> u64 {
    mix(mix(sequence ^ 0x6D65_6D6F_6972_6521) ^ checkpoint_crc as u64)
}

/// Condensé de départ d'un segment de journal du mode disque : il dépend du numéro du
/// segment et de la graine du magasin, tirée au hasard à sa création — une position
/// prise dans un autre magasin n'est pas reconnue.
pub(crate) const fn disk_seed(store: u64, segment: u64) -> u64 {
    mix(mix(segment ^ 0x6469_7371_7565_2121) ^ store)
}

/// Condensé après un enregistrement de longueur `length` et de somme de contrôle `crc`.
pub(crate) const fn chain(digest: u64, length: u32, crc: u32) -> u64 {
    mix(digest.wrapping_add(0x9E37_79B9_7F4A_7C15) ^ (((length as u64) << 32) | crc as u64))
}

/// Synchronise sur le disque le fichier `name` du répertoire `directory`, puis le
/// répertoire lui-même : le contenu du fichier, sa création et les renommages qui l'ont
/// précédé sont alors durables.
pub(crate) fn sync(directory: &Path, name: &str) -> std::io::Result<()> {
    // En écriture : certains systèmes ne synchronisent pas un fichier ouvert en lecture.
    std::fs::OpenOptions::new().write(true).open(directory.join(name))?.sync_all()?;
    sync_directory(directory)
}

#[cfg(unix)]
fn sync_directory(directory: &Path) -> std::io::Result<()> {
    crate::disk::io::sync_directory(directory)
}

/// Là où un répertoire ne s'ouvre pas comme un fichier, il n'y a rien à synchroniser.
#[cfg(not(unix))]
fn sync_directory(_directory: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Ce qu'il faut savoir d'un format de journal pour le relire.
pub(crate) struct Format {
    /// En-tête attendu du fichier.
    pub(crate) header: Vec<u8>,
    /// Condensé de départ du fichier.
    pub(crate) seed: u64,
    /// Modifications que porte la charge d'un enregistrement.
    pub(crate) changes: fn(&[u8]) -> Result<Vec<Change>, StorageError>,
}

/// Relit dans le fichier de journal `path` les enregistrements compris entre deux
/// positions et ajoute leurs modifications à `out`, une tranche par enregistrement.
///
/// `from` vaut `None` pour partir du début du fichier, `to` pour aller jusqu'à sa fin
/// (qui doit alors tomber entre deux enregistrements). `budget` est le nombre de quads
/// modifiés encore admis ; il est diminué de ceux qui sont rendus.
///
/// Rend `false` si le fichier ne permet pas de répondre : il manque, n'a pas l'en-tête
/// attendu, ne passe pas par les positions données avec les condensés donnés, porte un
/// enregistrement altéré, ou rapporte plus que `budget`.
pub(crate) fn read_between(
    path: &Path,
    format: &Format,
    from: Option<&JournalPosition>,
    to: Option<&JournalPosition>,
    budget: &mut usize,
    out: &mut Vec<Vec<Change>>,
) -> bool {
    let Ok(file) = File::open(path) else { return false };
    let Ok(total) = file.metadata().map(|metadata| metadata.len()) else { return false };
    let mut reader = BufReader::with_capacity(1 << 16, file);
    let mut header = vec![0u8; format.header.len()];
    if reader.read_exact(&mut header).is_err() || header != format.header {
        return false;
    }
    let mut offset = header.len() as u64;
    let mut digest = format.seed;
    let mut collecting = from.is_none();
    let mut payload = Vec::new();
    loop {
        if let Some(from) = from.filter(|_| !collecting) {
            if offset == from.offset {
                if digest != from.digest {
                    return false;
                }
                collecting = true;
            } else if offset > from.offset {
                // La position ne tombe pas entre deux enregistrements de ce fichier.
                return false;
            }
        }
        if let Some(to) = to {
            if offset == to.offset {
                return collecting && digest == to.digest;
            }
            if offset > to.offset {
                return false;
            }
        }
        if total - offset < 8 {
            // Fin du fichier : elle n'est acceptable que si rien n'est attendu au-delà.
            return to.is_none() && collecting && offset == total;
        }
        let mut head = [0u8; 8];
        if reader.read_exact(&mut head).is_err() {
            return false;
        }
        let length = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        let crc = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        if length == 0 || u64::from(length) > total - offset - 8 {
            return false;
        }
        if collecting {
            payload.resize(length as usize, 0);
            if reader.read_exact(&mut payload).is_err() || crc32(&payload) != crc {
                return false;
            }
            let Ok(changes) = (format.changes)(&payload) else { return false };
            let weight: usize = changes.iter().map(Change::weight).sum();
            if weight > *budget {
                return false;
            }
            *budget -= weight;
            out.push(changes);
        } else if reader.seek_relative(i64::from(length)).is_err() {
            return false;
        }
        digest = chain(digest, length, crc);
        offset += 8 + u64::from(length);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dict::BlankNodeMap;
    use crate::disk::{DiskOptions, Tuning};
    use crate::persist::tests::{TempDir, content, encode, quad};
    use crate::persist::{PersistOptions, WAL_HEADER_LEN};
    use crate::state::GraphSelector;
    use crate::storage::{CommitObserver, Storage};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    /// Observateur qui garde ce que chaque transaction validée a changé.
    #[derive(Default)]
    struct Recorder {
        seen: Mutex<Vec<Option<Vec<Change>>>>,
        published: AtomicUsize,
    }

    impl CommitObserver for Recorder {
        fn wanted(&self) -> usize {
            usize::MAX
        }

        fn committed(&self, _version: u64, changes: Option<Vec<Change>>) {
            self.seen.lock().unwrap().push(changes);
        }

        fn published(&self, storage: &Storage, version: u64) {
            // Le verrou de l'écrivain est relâché : le magasin se lit, et l'état publié
            // est au moins celui qui est annoncé.
            assert!(storage.snapshot().version() >= version);
            self.published.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn memory(directory: &Path) -> Storage {
        crate::persist::open(directory, PersistOptions { sync: false, ..PersistOptions::default() }).unwrap()
    }

    /// Mode disque, niveaux minuscules : quelques quads suffisent à écrire des fichiers,
    /// des manifestes et des segments. Une transaction de plus de quatre quads n'est
    /// pas journalisée.
    fn disk_options(memory_levels: usize, level_base: usize) -> DiskOptions {
        DiskOptions {
            sync: false,
            sync_files: false,
            tuning: Some(Tuning {
                cache_bytes: 32 * 1024,
                memory_levels,
                pending_limit: 8,
                io_buffer: 4096,
                log_limit: 4,
                log_text_bytes: 1 << 16,
                level_base,
                level_fanout_bits: 2,
            }),
            block_bytes: 256,
            ..DiskOptions::default()
        }
    }

    fn state_of(storage: &Storage) -> JournalState {
        storage.snapshot().journal().expect("magasin durable")
    }

    /// Histoire d'un magasin : la position de chaque état publié, et ce que chaque
    /// transaction a changé pour passer de l'un au suivant.
    struct History {
        states: Vec<JournalState>,
        steps: Vec<Option<Vec<Change>>>,
        /// Couples d'états distincts que le journal a su relier, et parmi eux ceux qui
        /// sont dans deux fichiers différents.
        linked: usize,
        across: usize,
    }

    impl History {
        fn start(storage: &Storage) -> (History, Arc<Recorder>) {
            let recorder = Arc::new(Recorder::default());
            storage.set_commit_observer(Some(Arc::clone(&recorder) as Arc<dyn CommitObserver>));
            (History::from(state_of(storage)), recorder)
        }

        fn from(state: JournalState) -> History {
            History { states: vec![state], steps: Vec::new(), linked: 0, across: 0 }
        }

        /// Note l'état publié par la dernière validation, et confronte le journal à
        /// l'histoire.
        fn note(&mut self, storage: &Storage, recorder: &Recorder) {
            let mut seen = recorder.seen.lock().unwrap();
            assert_eq!(seen.len(), 1, "une validation à la fois");
            self.steps.push(seen.pop().unwrap());
            self.states.push(state_of(storage));
            self.check(storage);
        }

        /// Les modifications des transactions menant de l'état `from` à l'état `to`, à la
        /// suite ; `None` si l'une d'elles n'a pas été rapportée.
        fn between(&self, from: usize, to: usize) -> Option<Vec<Change>> {
            let mut all = Vec::new();
            for step in &self.steps[from..to] {
                all.extend(step.as_ref()?.iter().cloned());
            }
            Some(all)
        }

        /// Confronte le journal à l'histoire : de chaque état à l'état courant, il
        /// rapporte exactement ce que les transactions ont changé s'il dit couvrir cet
        /// état, et déclare forfait sinon ; dans l'autre sens, il n'a rien à dire.
        fn check(&mut self, storage: &Storage) {
            let last = self.states.len() - 1;
            let current = self.states[last];
            let same_place = |a: &JournalPosition, b: &JournalPosition| (a.file, a.offset) == (b.file, b.offset);
            for from in 0..=last {
                let position = self.states[from].position;
                let answer = storage.journal_changes(&position, &current, usize::MAX);
                assert_eq!(storage.journal_distance(&position, &current).is_some(), current.covers(&position));
                match answer {
                    JournalChanges::Changes(slices) => {
                        assert!(current.covers(&position), "de l'état {from} à l'état courant");
                        let read: Vec<Change> = slices.into_iter().flatten().collect();
                        assert_eq!(Some(read), self.between(from, last), "de l'état {from} à l'état courant");
                        if !same_place(&position, &current.position) {
                            self.linked += 1;
                            self.across += usize::from(position.file != current.position.file);
                        }
                    }
                    JournalChanges::Lost => assert!(!current.covers(&position), "de l'état {from} à l'état courant"),
                    JournalChanges::Later => panic!("l'état {from} précède l'état courant"),
                }
                // Deux états peuvent être au même endroit : une transaction sans
                // modification n'écrit rien au journal.
                let backwards = storage.journal_changes(&current.position, &self.states[from], usize::MAX);
                if same_place(&position, &current.position) {
                    assert_eq!(backwards, JournalChanges::Changes(Vec::new()));
                } else {
                    assert_eq!(backwards, JournalChanges::Later, "de l'état courant à l'état {from}");
                }
            }
        }
    }

    /// Valide `rounds` petites transactions variées — ajouts, retraits, graphes créés et
    /// supprimés, vidages, transactions sans effet — et note chaque état.
    fn run(storage: &Storage, history: &mut History, recorder: &Recorder, rounds: usize, seed: u64) {
        let mut random = seed;
        let mut next = move |bound: u64| {
            random = mix(random.wrapping_add(0x9E37_79B9_7F4A_7C15));
            (random % bound) as usize
        };
        let mut blank_nodes = BlankNodeMap::default();
        for _ in 0..rounds {
            let mut tx = storage.transaction();
            match next(24) {
                0 => {}
                1 => {
                    let graph = tx.interner().iri("http://example.org/vide");
                    if !tx.create_graph(graph) {
                        tx.drop_graph(graph);
                    }
                }
                2 => tx.clear(GraphSelector::Default),
                3 => {
                    let graph = tx.interner().iri("http://example.org/g0");
                    tx.clear(GraphSelector::Named(graph));
                }
                // Plus de quads que le journal du mode disque n'en accepte ici.
                4 => {
                    for n in 0..6 {
                        let ids = encode(&mut tx, &quad(60 + next(30) + n), &mut blank_nodes);
                        tx.insert(ids);
                    }
                }
                _ => {
                    for _ in 0..1 + next(2) {
                        let ids = encode(&mut tx, &quad(next(40)), &mut blank_nodes);
                        if next(3) == 0 {
                            tx.remove(ids);
                        } else {
                            tx.insert(ids);
                        }
                    }
                }
            }
            tx.commit().unwrap();
            history.note(storage, recorder);
        }
    }

    #[test]
    fn the_memory_mode_journal_reports_what_transactions_changed() {
        let dir = TempDir::new("positions-memoire");
        let storage = memory(&dir.0);
        let (mut history, recorder) = History::start(&storage);
        assert_eq!(history.states[0].position.offset, WAL_HEADER_LEN);
        run(&storage, &mut history, &recorder, 40, 1);
        assert_eq!(recorder.published.load(Ordering::Relaxed), 40);
        // Sans point de contrôle, le journal relie tous les états.
        assert!(history.linked > 500, "{} couples d'états reliés", history.linked);
        // Dans la limite demandée seulement.
        let (first, last) = (history.states[0].position, *history.states.last().unwrap());
        let weight: usize = history.between(0, 40).unwrap().iter().map(Change::weight).sum();
        assert!(matches!(storage.journal_changes(&first, &last, weight), JournalChanges::Changes(_)));
        assert_eq!(storage.journal_changes(&first, &last, weight - 1), JournalChanges::Lost);
        // La distance d'une position à l'autre est ce que le journal a reçu entre-temps.
        assert_eq!(storage.journal_distance(&first, &last), Some(last.position.offset - WAL_HEADER_LEN));
        assert_eq!(storage.journal_distance(&last.position, &last), Some(0));
        let middle = history.states[20].position;
        assert_eq!(storage.journal_distance(&middle, &last), Some(last.position.offset - middle.offset));
        // Une position qui ne tombe pas entre deux enregistrements n'en est pas une.
        let inside = JournalPosition { offset: middle.offset + 1, ..middle };
        assert_eq!(storage.journal_changes(&inside, &last, usize::MAX), JournalChanges::Lost);

        // À la réouverture, l'état retrouvé est à la même position.
        let before = content(&storage);
        drop(storage);
        let storage = memory(&dir.0);
        assert_eq!(content(&storage), before);
        assert_eq!(state_of(&storage), last);
        history.check(&storage);
        assert!(history.linked > 800, "{} couples d'états reliés", history.linked);

        // Un point de contrôle ne change pas l'état, mais sa position : le journal
        // repart de zéro, et ne dit plus rien de ce qui précède.
        let recorder = Arc::new(Recorder::default());
        storage.set_commit_observer(Some(Arc::clone(&recorder) as Arc<dyn CommitObserver>));
        assert!(storage.checkpoint().unwrap());
        assert_eq!(recorder.published.load(Ordering::Relaxed), 1, "le point de contrôle est annoncé");
        let after = state_of(&storage);
        assert_eq!((after.position.file, after.position.offset, after.origin), (last.position.file + 1, WAL_HEADER_LEN, after.position.file));
        assert_ne!(after.seed, last.seed);
        assert_eq!(storage.journal_changes(&after.position, &after, 0), JournalChanges::Changes(Vec::new()));
        for state in &history.states {
            assert_eq!(storage.journal_changes(&state.position, &after, usize::MAX), JournalChanges::Lost);
            assert_eq!(storage.journal_distance(&state.position, &after), None);
        }
        // Le journal reprend à partir du point de contrôle, et à travers une réouverture.
        let mut history = History::from(after);
        run(&storage, &mut history, &recorder, 10, 2);
        drop(storage);
        let storage = memory(&dir.0);
        assert_eq!(state_of(&storage), *history.states.last().unwrap());
        history.check(&storage);
        assert!(history.linked > 50, "{} couples d'états reliés", history.linked);
    }

    #[test]
    fn two_memory_mode_stores_with_the_same_history_are_at_the_same_position() {
        let (one, two) = (TempDir::new("positions-jumeau"), TempDir::new("positions-jumeau"));
        let mut states = Vec::new();
        for dir in [&one, &two] {
            let storage = memory(&dir.0);
            let (mut history, recorder) = History::start(&storage);
            run(&storage, &mut history, &recorder, 8, 5);
            storage.checkpoint().unwrap();
            run(&storage, &mut history, &recorder, 3, 6);
            states.push(state_of(&storage));
        }
        // Le condensé ne dépend que du contenu : point de contrôle et enregistrements.
        assert_eq!(states[0], states[1]);
    }

    #[test]
    fn the_disk_mode_journal_reports_what_transactions_changed() {
        let mut across_total = 0;
        for (memory_levels, level_base) in [(1, 8), (2, 4), (1, 4096)] {
            let options = disk_options(memory_levels, level_base);
            let dir = TempDir::new("positions-disque");
            let storage = crate::disk::store::open(&dir.0, &options).unwrap();
            let (mut history, recorder) = History::start(&storage);
            run(&storage, &mut history, &recorder, 80, 3);
            assert!(history.linked > 100, "{} couples d'états reliés", history.linked);
            across_total += history.across;
            // Une transaction que le journal ne rapporte pas met fin à ce qu'il couvre.
            for (index, step) in history.steps.iter().enumerate() {
                let weight: usize = step.as_ref().unwrap().iter().map(Change::weight).sum();
                if weight > 4 {
                    let (before, after) = (history.states[index].position, history.states[index + 1]);
                    assert!(!after.covers(&before), "transaction non journalisée {index}");
                    assert_eq!((after.position.file, after.position.offset), (after.origin, WAL_HEADER_LEN));
                }
            }

            // À la réouverture, l'état retrouvé est relié aux mêmes états qu'avant —
            // l'ouverture a pu ajouter au journal un enregistrement sans modification.
            let before = content(&storage);
            let last = *history.states.last().unwrap();
            drop(storage);
            let storage = crate::disk::store::open(&dir.0, &options).unwrap();
            assert_eq!(content(&storage), before);
            let reopened = state_of(&storage);
            assert!(!reopened.precedes(&last.position));
            for (index, state) in history.states.iter().enumerate() {
                match storage.journal_changes(&state.position, &reopened, usize::MAX) {
                    JournalChanges::Changes(slices) => {
                        let read: Vec<Change> = slices.into_iter().flatten().collect();
                        assert_eq!(Some(read), history.between(index, history.steps.len()), "depuis l'état {index}");
                    }
                    JournalChanges::Lost => assert!(!reopened.covers(&state.position) || !last.covers(&state.position)),
                    JournalChanges::Later => panic!("l'état {index} précède l'état rouvert"),
                }
            }
            assert!(matches!(storage.journal_changes(&last.position, &reopened, usize::MAX), JournalChanges::Changes(_)));
            // D'un segment à l'autre, la distance compte la fin du premier, les segments
            // intermédiaires en entier, et le début du dernier.
            let covered: Vec<&JournalState> = history.states.iter().filter(|state| reopened.covers(&state.position)).collect();
            for pair in covered.windows(2) {
                let (near, far) = (storage.journal_distance(&pair[1].position, &reopened), storage.journal_distance(&pair[0].position, &reopened));
                assert!(far >= near, "la distance décroît d'un état au suivant");
                if pair[0].position.file == pair[1].position.file {
                    assert_eq!(far.unwrap() - near.unwrap(), pair[1].position.offset - pair[0].position.offset);
                }
            }

            // Un point de contrôle écrit tout dans les fichiers : le journal repart de zéro.
            assert!(storage.checkpoint().unwrap());
            let after = state_of(&storage);
            assert_eq!((after.position.offset, after.origin), (WAL_HEADER_LEN, after.position.file));
            for state in &history.states {
                assert_eq!(storage.journal_changes(&state.position, &after, usize::MAX), JournalChanges::Lost);
            }
            assert!(storage.health().is_ok());
        }
        // Des états pris dans deux segments différents ont été reliés.
        assert!(across_total > 1000, "{across_total} couples d'états reliés d'un segment à l'autre");
    }

    /// Deux histoires qui se séparent après un tronc commun : l'une écrit une transaction,
    /// l'autre une transaction différente dont l'enregistrement a la même longueur. Une
    /// position prise dans la première n'est pas reconnue dans la seconde.
    fn forked_histories(open: &dyn Fn(&Path) -> Storage) {
        let (one, two) = (TempDir::new("positions-fourche"), TempDir::new("positions-fourche"));
        let mut blank_nodes = BlankNodeMap::default();
        let storage = open(&one.0);
        let mut tx = storage.transaction();
        let [s, p, o, _] = encode(&mut tx, &quad(1), &mut blank_nodes);
        let [s2, _, o2, _] = encode(&mut tx, &quad(2), &mut blank_nodes);
        tx.insert([s, p, o, 0]);
        tx.insert([s2, p, o2, 0]);
        tx.commit().unwrap();
        let common = state_of(&storage);
        drop(storage);
        crate::disk::store::copy_directory(&one.0, &two.0).unwrap();

        // Les deux transactions n'emploient que des termes connus : leurs enregistrements
        // ne diffèrent que par un identifiant.
        let storage = open(&one.0);
        assert_eq!(state_of(&storage), common);
        let mut tx = storage.transaction();
        tx.insert([s, p, o2, 0]);
        tx.commit().unwrap();
        let first = state_of(&storage);
        drop(storage);

        let storage = open(&two.0);
        assert_eq!(state_of(&storage), common);
        let mut tx = storage.transaction();
        tx.insert([s2, p, o, 0]);
        tx.commit().unwrap();
        let second = state_of(&storage);
        assert_eq!((first.position.file, first.position.offset), (second.position.file, second.position.offset));
        assert_ne!(first.position.digest, second.position.digest);
        assert_eq!(storage.journal_changes(&first.position, &second, usize::MAX), JournalChanges::Lost);
        // Y compris depuis un état ultérieur, quand le journal doit être relu.
        let mut tx = storage.transaction();
        tx.insert([s2, p, s, 0]);
        tx.commit().unwrap();
        let third = state_of(&storage);
        assert_eq!(storage.journal_changes(&first.position, &third, usize::MAX), JournalChanges::Lost);
        // Le tronc commun, lui, est reconnu.
        match storage.journal_changes(&common.position, &third, usize::MAX) {
            JournalChanges::Changes(slices) => assert_eq!(slices.len(), 2),
            other => panic!("tronc commun non reconnu : {other:?}"),
        }
    }

    #[test]
    fn a_rewritten_journal_tail_is_not_recognised() {
        forked_histories(&memory);
        // Mode disque : rien que le journal, sans manifeste entre-temps.
        forked_histories(&|directory| crate::disk::store::open(directory, &disk_options(1, 4096)).unwrap());
    }

    #[test]
    fn a_position_of_another_disk_mode_store_is_not_recognised() {
        let (one, two) = (TempDir::new("positions-autre"), TempDir::new("positions-autre"));
        let mut states = Vec::new();
        let mut stores = Vec::new();
        for dir in [&one, &two] {
            let storage = crate::disk::store::open(&dir.0, &disk_options(1, 4096)).unwrap();
            let mut tx = storage.transaction();
            let ids = encode(&mut tx, &quad(1), &mut BlankNodeMap::default());
            tx.insert(ids);
            tx.commit().unwrap();
            states.push(state_of(&storage));
            stores.push(storage);
        }
        // Même histoire, même endroit du journal ; mais chaque magasin a sa graine.
        assert_eq!((states[0].position.file, states[0].position.offset), (states[1].position.file, states[1].position.offset));
        assert_ne!(states[0].position.digest, states[1].position.digest);
        assert_eq!(stores[1].journal_changes(&states[0].position, &states[1], usize::MAX), JournalChanges::Lost);
        let mut tx = stores[1].transaction();
        let ids = encode(&mut tx, &quad(2), &mut BlankNodeMap::default());
        tx.insert(ids);
        tx.commit().unwrap();
        assert_eq!(stores[1].journal_changes(&states[0].position, &state_of(&stores[1]), usize::MAX), JournalChanges::Lost);
    }

    /// Observateur qui écrit dans le magasin une fois la validation publiée.
    struct Writer {
        done: AtomicUsize,
    }

    impl CommitObserver for Writer {
        fn wanted(&self) -> usize {
            0
        }

        fn committed(&self, _version: u64, _changes: Option<Vec<Change>>) {}

        fn published(&self, storage: &Storage, version: u64) {
            if self.done.fetch_add(1, Ordering::Relaxed) == 0 {
                // Le verrou de l'écrivain est relâché : une transaction s'ouvre et se valide.
                assert_eq!(storage.snapshot().version(), version);
                let mut tx = storage.transaction();
                let ids = encode(&mut tx, &quad(2), &mut BlankNodeMap::default());
                tx.insert(ids);
                tx.commit().unwrap();
                assert_eq!(storage.snapshot().version(), version + 1);
            }
        }
    }

    #[test]
    fn an_observer_may_use_the_store_once_a_commit_is_published() {
        let dir = TempDir::new("positions-observateur");
        for storage in [Storage::new(), memory(&dir.0)] {
            let writer = Arc::new(Writer { done: AtomicUsize::new(0) });
            storage.set_commit_observer(Some(Arc::clone(&writer) as Arc<dyn CommitObserver>));
            let mut tx = storage.transaction();
            let ids = encode(&mut tx, &quad(1), &mut BlankNodeMap::default());
            tx.insert(ids);
            tx.commit().unwrap();
            // Les deux validations ont été annoncées, chacune une fois.
            assert_eq!(writer.done.load(Ordering::Relaxed), 2);
            assert_eq!(storage.snapshot().state().len(), 2);
            // Une transaction abandonnée ne l'est pas.
            let mut tx = storage.transaction();
            let ids = encode(&mut tx, &quad(3), &mut BlankNodeMap::default());
            tx.insert(ids);
            tx.rollback();
            assert_eq!(writer.done.load(Ordering::Relaxed), 2);
        }
    }

    #[test]
    fn a_store_that_is_not_durable_has_no_journal() {
        let storage = Storage::new();
        assert!(storage.snapshot().journal().is_none());
        assert!(storage.directory().is_none());
        let anywhere = JournalPosition { file: 0, offset: WAL_HEADER_LEN, digest: 0 };
        let state = JournalState { position: anywhere, origin: 0, seed: 0 };
        assert_eq!(storage.journal_changes(&anywhere, &state, usize::MAX), JournalChanges::Lost);
        assert_eq!(storage.journal_distance(&anywhere, &state), None);
        assert!(storage.sync_journal(&anywhere).is_ok());
    }

    #[test]
    fn the_journal_is_made_durable_on_request() {
        let dir = TempDir::new("positions-durables");
        let storage = memory(&dir.0);
        assert_eq!(storage.directory(), Some(dir.0.as_path()));
        assert!(!storage.syncs());
        let mut tx = storage.transaction();
        let ids = encode(&mut tx, &quad(1), &mut BlankNodeMap::default());
        tx.insert(ids);
        tx.commit().unwrap();
        let state = state_of(&storage);
        storage.sync_journal(&state.position).unwrap();
        // Un fichier de journal qui n'existe pas ne peut pas être rendu durable.
        let elsewhere = JournalPosition { file: state.position.file + 7, ..state.position };
        assert!(storage.sync_journal(&elsewhere).is_err());
    }

    /// Ce sur quoi compte qui range un fichier à côté du magasin, dans les deux modes : un
    /// journal qui se rend durable à la demande ; un journal abîmé ou amputé, qui ne
    /// relie plus rien ; une troncature annoncée, et qui périme les positions antérieures.
    #[test]
    fn what_the_journal_no_longer_holds_is_reported_lost() {
        let commit = |storage: &Storage, n: usize| {
            let mut tx = storage.transaction();
            let ids = encode(&mut tx, &quad(n), &mut BlankNodeMap::default());
            tx.insert(ids);
            tx.commit().unwrap();
            state_of(storage)
        };
        let links = |storage: &Storage, from: &JournalState, to: &JournalState| match storage.journal_changes(&from.position, to, usize::MAX) {
            JournalChanges::Changes(slices) => Some(slices.len()),
            JournalChanges::Lost => None,
            JournalChanges::Later => panic!("positions dans le désordre"),
        };
        let on_disk = |directory: &Path| crate::disk::store::open(directory, &disk_options(1, 4096)).unwrap();
        let modes: [(&str, &dyn Fn(&Path) -> Storage); 2] = [("mémoire", &memory), ("disque", &on_disk)];
        for (mode, open) in modes {
            let dir = TempDir::new("positions-perdues");
            let storage = open(&dir.0);
            let recorder = Arc::new(Recorder::default());
            storage.set_commit_observer(Some(Arc::clone(&recorder) as Arc<dyn CommitObserver>));
            let states: Vec<JournalState> = (1..=4).map(|n| commit(&storage, n)).collect();
            let last = states[3];
            assert_eq!(states[0].position.file, last.position.file, "{mode} : un seul fichier de journal");
            assert_eq!(links(&storage, &states[0], &last), Some(3), "{mode}");
            // Le fichier du journal se synchronise à la demande ; pas celui qui n'existe pas.
            storage.sync_journal(&last.position).unwrap();
            assert!(storage.sync_journal(&JournalPosition { file: last.position.file + 7, ..last.position }).is_err(), "{mode}");

            // Un octet altéré dans l'enregistrement qui mène du deuxième état au troisième :
            // le journal ne relie plus ce qui le précède à ce qui le suit.
            let path = dir.0.join(crate::persist::wal_name(last.position.file));
            let intact = std::fs::read(&path).unwrap();
            let mut damaged = intact.clone();
            damaged[(states[1].position.offset + states[2].position.offset) as usize / 2] ^= 0x40;
            std::fs::write(&path, &damaged).unwrap();
            assert_eq!(links(&storage, &states[0], &last), None, "{mode}");
            assert_eq!(links(&storage, &states[1], &last), None, "{mode}");
            assert_eq!(links(&storage, &states[0], &states[1]), Some(1), "{mode}");
            assert_eq!(links(&storage, &states[2], &last), Some(1), "{mode}");
            std::fs::write(&path, &intact).unwrap();
            assert_eq!(links(&storage, &states[0], &last), Some(3), "{mode}");
            // Un journal tronqué, puis retiré.
            std::fs::write(&path, &intact[..states[2].position.offset as usize + 3]).unwrap();
            assert_eq!(links(&storage, &states[0], &last), None, "{mode}");
            assert_eq!(links(&storage, &states[0], &states[2]), Some(2), "{mode}");
            std::fs::remove_file(&path).unwrap();
            assert_eq!(links(&storage, &states[0], &states[2]), None, "{mode}");
            assert_eq!(links(&storage, &last, &last), Some(0), "{mode} : même position, rien à lire");
            assert!(storage.sync_journal(&last.position).is_err(), "{mode}");
            std::fs::write(&path, &intact).unwrap();
            assert_eq!(links(&storage, &states[0], &last), Some(3), "{mode}");

            // Un point de contrôle demandé est annoncé, et périme toutes les positions.
            let announced = recorder.published.load(Ordering::Relaxed);
            assert_eq!(announced, 4, "{mode}");
            assert!(storage.checkpoint().unwrap());
            assert_eq!(recorder.published.load(Ordering::Relaxed), announced + 1, "{mode} : point de contrôle annoncé");
            let after = state_of(&storage);
            assert!(after.position.file > last.position.file, "{mode}");
            for state in &states {
                assert!(!after.covers(&state.position), "{mode}");
                assert_eq!(links(&storage, state, &after), None, "{mode}");
                assert_eq!(storage.journal_distance(&state.position, &after), None, "{mode}");
            }
        }

        // Mode mémoire : le point de contrôle qu'une validation entraîne d'elle-même, quand
        // le journal a assez grossi, périme les positions de la même façon — la validation
        // n'est annoncée qu'une fois.
        let dir = TempDir::new("positions-perdues-seul");
        let storage = crate::persist::open(&dir.0, PersistOptions { sync: false, checkpoint_wal_bytes: 200 }).unwrap();
        let recorder = Arc::new(Recorder::default());
        storage.set_commit_observer(Some(Arc::clone(&recorder) as Arc<dyn CommitObserver>));
        let mut states = vec![state_of(&storage)];
        while states[states.len() - 1].position.file == states[0].position.file {
            assert!(states.len() < 50, "aucun point de contrôle en cinquante validations");
            // Jusque-là, le journal relie tous les états.
            assert_eq!(links(&storage, &states[0], &states[states.len() - 1]), Some(states.len() - 1));
            states.push(commit(&storage, states.len()));
        }
        let commits = states.len() - 1;
        assert!(commits > 2, "point de contrôle dès la validation {commits}");
        assert_eq!(recorder.published.load(Ordering::Relaxed), commits);
        let after = states[commits];
        assert_eq!((after.position.offset, after.origin), (WAL_HEADER_LEN, after.position.file));
        for state in &states[..commits] {
            assert!(!after.covers(&state.position));
            assert_eq!(links(&storage, state, &after), None);
            assert_eq!(storage.journal_distance(&state.position, &after), None);
        }
        // La transaction qui l'a entraîné est dans le point de contrôle.
        assert_eq!(storage.snapshot().state().len(), commits);
        drop(storage);
        let storage = memory(&dir.0);
        assert_eq!((storage.snapshot().state().len(), state_of(&storage)), (commits, after));
    }

    #[test]
    fn digests_depend_on_everything_they_cover() {
        let seed = memory_seed(3, 0xDEAD_BEEF);
        assert_ne!(seed, memory_seed(4, 0xDEAD_BEEF));
        assert_ne!(seed, memory_seed(3, 0xDEAD_BEEE));
        assert_ne!(disk_seed(9, 3), disk_seed(9, 4));
        assert_ne!(disk_seed(9, 3), disk_seed(8, 3));
        assert_ne!(disk_seed(0, 3), memory_seed(3, 0));
        let one = chain(seed, 10, 7);
        assert_ne!(one, seed);
        assert_ne!(one, chain(seed, 11, 7));
        assert_ne!(one, chain(seed, 10, 8));
        // L'ordre des enregistrements compte.
        assert_ne!(chain(chain(seed, 10, 7), 20, 9), chain(chain(seed, 20, 9), 10, 7));
    }

    #[test]
    fn coverage_follows_the_retained_files() {
        let position = |file, offset| JournalPosition { file, offset, digest: 0 };
        let state = JournalState { position: position(5, 100), origin: 4, seed: 0 };
        assert!(state.covers(&position(5, 100)));
        assert!(state.covers(&position(5, 20)));
        assert!(state.covers(&position(4, 900)));
        assert!(!state.covers(&position(3, 20)), "fichier supprimé");
        assert!(!state.covers(&position(5, 101)), "position postérieure");
        assert!(!state.covers(&position(6, 20)), "fichier postérieur");
        assert!(state.precedes(&position(6, 20)));
        assert!(!state.precedes(&position(3, 20)));
    }
}
