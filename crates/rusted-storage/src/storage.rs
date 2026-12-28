//! Magasin : dictionnaire partagé, instantané courant et écrivain unique.
//!
//! * Les lecteurs prennent un [`Snapshot`] : une référence partagée sur un [`State`]
//!   immuable. Ils ne bloquent jamais l'écrivain et ne sont jamais bloqués par lui.
//! * Un seul écrivain à la fois ouvre une [`Transaction`]. Il travaille sur une copie
//!   (en temps constant) de l'état courant et la publie atomiquement à la validation.
//!   Abandonner la transaction ne laisse aucune trace, hormis des identifiants de
//!   dictionnaire inutilisés.

use crate::dict::{DictWriter, Dictionary, Interner};
use crate::disk::cache::CacheStats;
use crate::disk::context::{DiskContext, IoStats};
use crate::id::{self, Id};
use crate::journal::{self, JournalChanges, JournalPosition, JournalState};
use crate::lsm::Key;
use crate::state::{GraphSelector, QuadIds, State};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

/// Erreur du moteur de stockage.
#[derive(Debug)]
pub enum StorageError {
    Io(std::io::Error),
    /// Fichier de données illisible ou incohérent.
    Corrupted(String),
    /// Le répertoire de données est déjà ouvert par un autre magasin.
    Locked(std::path::PathBuf),
    /// Le répertoire de données appartient à l'autre mode de stockage.
    Mode(String),
    /// Réglage d'ouverture refusé (budget mémoire trop petit, par exemple).
    Options(String),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageError::Io(e) => write!(f, "erreur d'entrée-sortie : {e}"),
            StorageError::Corrupted(message) => write!(f, "données corrompues : {message}"),
            StorageError::Locked(path) => {
                write!(f, "le répertoire {} est déjà ouvert par un autre processus", path.display())
            }
            StorageError::Mode(message) => write!(f, "mode de stockage : {message}"),
            StorageError::Options(message) => write!(f, "réglage refusé : {message}"),
        }
    }
}

impl std::error::Error for StorageError {}

impl From<std::io::Error> for StorageError {
    fn from(e: std::io::Error) -> Self {
        StorageError::Io(e)
    }
}

/// Modification élémentaire, normalisée, appliquée par une transaction. La suite des
/// modifications d'une transaction suffit à la rejouer (journalisation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Triplets du graphe par défaut, clés dans l'ordre SPO.
    Triples { adds: Vec<Key<3>>, dels: Vec<Key<3>> },
    /// Quads des graphes nommés, clés dans l'ordre GSPO.
    Quads { adds: Vec<Key<4>>, dels: Vec<Key<4>> },
    /// Ensemble des graphes nommés.
    Graphs { adds: Vec<Id>, dels: Vec<Id> },
    /// Vidage du graphe par défaut.
    ClearDefault,
    /// Vidage de tous les graphes nommés (qui continuent d'exister).
    ClearNamed,
}

impl Change {
    /// Applique la modification à un état. Un état en mémoire n'échoue jamais ; en
    /// mode disque, après une erreur d'écriture, l'état ne doit plus être publié.
    pub fn apply(self, state: &mut State) -> Result<(), StorageError> {
        match self {
            Change::Triples { adds, dels } => state.apply_triples(adds, dels),
            Change::Quads { adds, dels } => state.apply_quads(adds, dels),
            Change::Graphs { adds, dels } => state.apply_graphs(
                adds.into_iter().map(|g| [g]).collect(),
                dels.into_iter().map(|g| [g]).collect(),
            ),
            Change::ClearDefault => {
                state.clear_default();
                Ok(())
            }
            Change::ClearNamed => {
                state.clear_named();
                Ok(())
            }
        }
    }

    /// Famille d'index que la modification touche (mode disque : repères de rejeu).
    pub fn family(&self) -> Family {
        match self {
            Change::Triples { .. } | Change::ClearDefault => Family::Default,
            Change::Quads { .. } | Change::ClearNamed => Family::Named,
            Change::Graphs { .. } => Family::Graphs,
        }
    }

    /// Nombre de quads, ou de graphes, que la modification touche.
    pub fn weight(&self) -> usize {
        match self {
            Change::Triples { adds, dels } => adds.len() + dels.len(),
            Change::Quads { adds, dels } => adds.len() + dels.len(),
            Change::Graphs { adds, dels } => adds.len() + dels.len(),
            Change::ClearDefault | Change::ClearNamed => 1,
        }
    }
}

/// Familles d'index qui évoluent ensemble (mode disque).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// Graphe par défaut : SPO, POS, OSP.
    Default,
    /// Graphes nommés : les six permutations.
    Named,
    /// Ensemble des graphes nommés.
    Graphs,
    /// Index texte → identifiant du dictionnaire.
    Dictionary,
}

/// Destinataire des transactions validées (journal, point de reprise).
pub trait CommitHook: Send {
    /// Appelé à la validation, avant la publication du nouvel état. `changes` vaut
    /// `None` lorsque la transaction était trop volumineuse pour être journalisée :
    /// l'état complet doit alors être sauvegardé.
    ///
    /// En mode disque, le destinataire peut modifier la forme de l'état (écrire ses
    /// niveaux volatils dans des fichiers) et consulter l'écrivain du dictionnaire ;
    /// le contenu de l'état ne change pas.
    fn on_commit(
        &mut self,
        dictionary: &Dictionary,
        writer: &mut DictWriter,
        state: &mut State,
        changes: Option<&[Change]>,
    ) -> Result<(), StorageError>;

    /// Sauvegarde l'état complet (point de contrôle demandé explicitement).
    fn checkpoint(&mut self, dictionary: &Dictionary, state: &State) -> Result<(), StorageError>;

    /// Où en est le journal après la dernière validation ou le dernier point de
    /// contrôle : la position de l'état qu'ils ont rendu durable. `None` si le
    /// destinataire ne tient pas de journal.
    fn journal(&self) -> Option<JournalState> {
        None
    }
}

/// Observateur des transactions validées : il apprend ce que chacune a changé, pour
/// tenir à jour ce qu'il a calculé d'un état (les triplets déduits d'un graphe, par
/// exemple) au lieu de le recalculer.
///
/// Il n'y a qu'un écrivain à la fois : les validations sont observées une à une, dans
/// l'ordre des versions.
pub trait CommitObserver: Send + Sync {
    /// Nombre maximal de quads modifiés que l'observateur veut se voir rapporter par
    /// transaction ; `0` s'il ne veut rien en savoir pour l'instant. Demandé à
    /// l'ouverture de chaque transaction : une transaction que personne n'observe ne
    /// garde rien.
    fn wanted(&self) -> usize;

    /// Appelé à la validation, juste avant la publication de l'état de numéro
    /// `version` (voir [`Snapshot::version`]) ; l'état précédent porte le numéro
    /// `version - 1`.
    ///
    /// `changes` est la suite des modifications qui mènent de l'un à l'autre, dans
    /// l'ordre où elles ont été appliquées — vide si la transaction n'a rien changé ;
    /// `None` si elle n'a pas été gardée : trop volumineuse, ou non demandée à
    /// l'ouverture de la transaction.
    ///
    /// L'appel a lieu sous le verrou de l'écrivain : il doit être bref, et ne doit pas
    /// ouvrir de transaction.
    fn committed(&self, version: u64, changes: Option<Vec<Change>>);

    /// Appelé une fois l'état de numéro `version` publié et le verrou de l'écrivain
    /// relâché, par le fil qui vient de valider — ou d'écrire un point de contrôle, qui
    /// ne change pas le numéro de l'état mais déplace sa position dans le journal
    /// ([`Snapshot::journal`]). L'observateur peut y prendre son temps et lire le
    /// magasin ; d'autres transactions peuvent déjà être en cours, voire validées.
    fn published(&self, _storage: &Storage, _version: u64) {}
}

pub(crate) struct WriterState {
    dict_writer: DictWriter,
    hook: Option<Box<dyn CommitHook>>,
    observer: Option<Arc<dyn CommitObserver>>,
}

/// État publié, et son numéro : chaque validation en publie un nouveau.
struct Published {
    state: Arc<State>,
    version: u64,
    /// Position de l'état dans le journal d'un magasin durable. Un point de contrôle la
    /// déplace sans changer l'état.
    journal: Option<JournalState>,
}

/// Fichiers du journal d'un magasin durable : de quoi les relire.
pub(crate) struct JournalFiles {
    pub(crate) directory: PathBuf,
    /// Vrai si le journal est synchronisé sur le disque à chaque validation.
    pub(crate) sync: bool,
    /// Format d'un fichier de journal : son numéro, puis le condensé de départ du
    /// fichier courant (voir [`JournalState::seed`]).
    pub(crate) format: fn(&JournalFiles, u64, u64) -> journal::Format,
    /// Mode disque : graine propre au magasin, dont dépend le condensé de départ de
    /// chaque segment.
    pub(crate) store_seed: u64,
}

/// Limites d'une transaction, selon le mode de stockage.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// Nombre de quads en attente au-delà duquel ils sont appliqués à l'état de travail.
    pending: usize,
    /// Nombre de quads modifiés au-delà duquel la transaction n'est plus journalisée.
    logged: usize,
}

/// Magasin de quads : état courant, dictionnaire, écrivain unique.
pub struct Storage {
    dictionary: Arc<Dictionary>,
    current: RwLock<Published>,
    writer: Mutex<WriterState>,
    /// Contexte du mode disque ; `None` pour un magasin en mémoire.
    disk: Option<Arc<DiskContext>>,
    limits: Limits,
    /// Fichiers du journal ; `None` pour un magasin qui n'est pas durable.
    journal_files: Option<JournalFiles>,
}

/// Mesures d'un magasin en mode disque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskStats {
    /// Budget mémoire du stockage, en octets.
    pub memory_budget: u64,
    /// Taille des fichiers du répertoire de données, en octets.
    pub file_bytes: u64,
    /// Nombre de tranches triées (fichiers d'index) de l'état courant.
    pub run_files: usize,
    /// Plus grand nombre de niveaux non vides parmi les index.
    pub max_levels: usize,
    /// Entrées d'index tenues en mémoire seulement : ce que le journal protège.
    pub volatile_entries: usize,
    /// Capacité, occupation et activité du cache de blocs.
    pub cache: CacheStats,
    /// Lectures et écritures de fichiers depuis l'ouverture.
    pub io: IoStats,
}

/// Vue immuable et cohérente du magasin.
#[derive(Clone)]
pub struct Snapshot {
    state: Arc<State>,
    dictionary: Arc<Dictionary>,
    version: u64,
    journal: Option<JournalState>,
}

impl Snapshot {
    pub fn state(&self) -> &State {
        &self.state
    }

    /// L'état de l'instantané, partagé : deux instantanés du même état publié rendent
    /// le même `Arc`, et un état publié ne change plus. Sert d'identité à ce qui est
    /// calculé pour un état.
    pub fn shared_state(&self) -> &Arc<State> {
        &self.state
    }

    /// Numéro de l'état de l'instantané : `0` pour l'état que le magasin avait à son
    /// ouverture, puis un de plus à chaque transaction validée, qu'elle ait changé
    /// quelque chose ou non. Deux instantanés de même numéro montrent le même état. Le
    /// numéro ne vaut que pour ce magasin ouvert : il repart de zéro à chaque ouverture.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Où en était le journal du magasin quand l'instantané a été pris : la position
    /// de son état, qui le désigne d'une ouverture à l'autre tant que le journal la
    /// couvre (voir [`crate::journal`]). `None` pour un magasin qui n'est pas durable.
    pub fn journal(&self) -> Option<JournalState> {
        self.journal
    }

    pub fn dictionary(&self) -> &Dictionary {
        &self.dictionary
    }
}

impl Default for Storage {
    fn default() -> Self {
        Self::new()
    }
}

impl Storage {
    /// Crée un magasin vide.
    pub fn new() -> Self {
        let (dictionary, dict_writer) = Dictionary::new();
        Self::from_parts(dictionary, dict_writer, State::new())
    }

    /// Assemble un magasin à partir d'un dictionnaire et d'un état restaurés.
    pub fn from_parts(dictionary: Dictionary, dict_writer: DictWriter, state: State) -> Self {
        Self {
            dictionary: Arc::new(dictionary),
            current: RwLock::new(Published { state: Arc::new(state), version: 0, journal: None }),
            writer: Mutex::new(WriterState { dict_writer, hook: None, observer: None }),
            disk: None,
            limits: Limits { pending: usize::MAX, logged: MAX_LOGGED_CHANGES },
            journal_files: None,
        }
    }

    /// Assemble un magasin en mode disque : les transactions appliquent leurs quads en
    /// attente par lots, pour que leur mémoire reste dans le budget de `context`.
    pub fn from_disk_parts(
        dictionary: Dictionary,
        dict_writer: DictWriter,
        state: State,
        context: Arc<DiskContext>,
    ) -> Self {
        let tuning = context.tuning();
        let limits = Limits { pending: tuning.pending_limit.max(1), logged: tuning.log_limit.min(MAX_LOGGED_CHANGES) };
        Self {
            dictionary: Arc::new(dictionary),
            current: RwLock::new(Published { state: Arc::new(state), version: 0, journal: None }),
            writer: Mutex::new(WriterState { dict_writer, hook: None, observer: None }),
            disk: Some(context),
            limits,
            journal_files: None,
        }
    }

    /// Contexte du mode disque, si le magasin travaille sur disque.
    pub fn disk_context(&self) -> Option<&Arc<DiskContext>> {
        self.disk.as_ref()
    }

    /// Erreur si une lecture sur disque a échoué depuis l'ouverture : les résultats
    /// produits depuis peuvent être incomplets (toujours `Ok` en mode mémoire).
    pub fn health(&self) -> Result<(), StorageError> {
        match &self.disk {
            Some(context) => context.health(),
            None => Ok(()),
        }
    }

    /// Mesures du mode disque ; `None` pour un magasin en mémoire.
    pub fn disk_stats(&self) -> Option<DiskStats> {
        use crate::storage::Family::{Default, Graphs, Named};
        let context = self.disk.as_ref()?;
        let snapshot = self.snapshot();
        let state = snapshot.state();
        let dictionary = self.dictionary.disk_index();
        let file_bytes = std::fs::read_dir(context.directory()).map_or(0, |entries| {
            entries.flatten().filter_map(|entry| entry.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
        });
        Some(DiskStats {
            memory_budget: context.memory_budget(),
            file_bytes,
            run_files: state.run_count() + dictionary.as_ref().map_or(0, |index| index.runs().count()),
            max_levels: state.max_level_count().max(dictionary.as_ref().map_or(0, |index| index.level_count())),
            volatile_entries: [Default, Named, Graphs].into_iter().map(|family| state.volatile_len(family)).sum::<usize>()
                + dictionary.as_ref().map_or(0, |index| index.volatile_len()),
            cache: context.cache().stats(),
            io: context.io_stats(),
        })
    }

    /// Installe le destinataire des transactions validées.
    pub fn set_commit_hook(&self, hook: Option<Box<dyn CommitHook>>) {
        let mut writer = self.lock_writer();
        // L'état courant prend la position que le destinataire lui connaît.
        self.current.write().unwrap_or_else(|e| e.into_inner()).journal = hook.as_ref().and_then(|hook| hook.journal());
        writer.hook = hook;
    }

    /// Déclare les fichiers du journal (à l'ouverture d'un magasin durable).
    pub(crate) fn set_journal_files(&mut self, files: JournalFiles) {
        self.journal_files = Some(files);
    }

    /// Répertoire d'un magasin durable ; `None` pour un magasin qui ne l'est pas.
    pub fn directory(&self) -> Option<&Path> {
        self.journal_files.as_ref().map(|files| files.directory.as_path())
    }

    /// Vrai si le journal est synchronisé sur le disque à chaque validation : ce qui
    /// accompagne le magasin dans son répertoire a lieu de l'être aussi.
    pub fn syncs(&self) -> bool {
        self.journal_files.as_ref().is_some_and(|files| files.sync)
    }

    /// Rend durable le journal jusqu'à la position `position` : son fichier est
    /// synchronisé sur le disque, puis le répertoire — quel que soit le réglage du
    /// magasin. À faire avant d'écrire, à côté du magasin, ce qui se rapporte à cette
    /// position : un tel fichier ne doit pas pouvoir survivre à une panne du système à
    /// laquelle l'état qu'il désigne ne survivrait pas — le magasin reprendrait d'un
    /// état antérieur, et pourrait repasser par la même position avec un autre contenu.
    pub fn sync_journal(&self, position: &JournalPosition) -> std::io::Result<()> {
        let Some(files) = &self.journal_files else { return Ok(()) };
        journal::sync(&files.directory, &crate::persist::wal_name(position.file))
    }

    /// Ce que les transactions validées ont changé entre la position `from` du journal
    /// et l'état `to` (voir [`Snapshot::journal`]), dans la limite de `limit` quads
    /// modifiés. Le journal est relu dans ses fichiers : l'appel ne retient aucun
    /// verrou, et peut avoir lieu pendant qu'une transaction s'écrit.
    ///
    /// La position est vérifiée : si le journal n'y passe pas — parce qu'elle a été
    /// prise dans une autre histoire du magasin, ou que son fichier n'existe plus —, la
    /// réponse est [`JournalChanges::Lost`].
    pub fn journal_changes(&self, from: &JournalPosition, to: &JournalState, limit: usize) -> JournalChanges {
        let Some(files) = &self.journal_files else { return JournalChanges::Lost };
        if to.precedes(from) {
            return JournalChanges::Later;
        }
        if !to.covers(from) {
            return JournalChanges::Lost;
        }
        if (from.file, from.offset) == (to.position.file, to.position.offset) {
            // Même endroit : c'est le même état si c'est la même histoire.
            return if from.digest == to.position.digest { JournalChanges::Changes(Vec::new()) } else { JournalChanges::Lost };
        }
        let mut changes = Vec::new();
        let mut budget = limit;
        for file in from.file..=to.position.file {
            let format = (files.format)(files, file, to.seed);
            let start = (file == from.file).then_some(from);
            let end = (file == to.position.file).then_some(&to.position);
            let path = files.directory.join(crate::persist::wal_name(file));
            if !journal::read_between(&path, &format, start, end, &mut budget, &mut changes) {
                return JournalChanges::Lost;
            }
        }
        JournalChanges::Changes(changes)
    }

    /// Nombre d'octets que le journal a reçus de la position `from` à l'état `to` : la
    /// mesure de ce qu'il faudrait relire pour passer de l'une à l'autre. `None` si le
    /// journal ne couvre plus la position. Les positions ne sont pas vérifiées.
    pub fn journal_distance(&self, from: &JournalPosition, to: &JournalState) -> Option<u64> {
        let files = self.journal_files.as_ref()?;
        if !to.covers(from) {
            return None;
        }
        let mut distance = to.position.offset;
        for file in from.file..to.position.file {
            let path = files.directory.join(crate::persist::wal_name(file));
            distance += std::fs::metadata(path).ok()?.len();
        }
        distance.checked_sub(from.offset)
    }

    /// Installe l'observateur des transactions validées (un seul à la fois). Attend la
    /// fin de la transaction en cours : il observe toutes celles qui s'ouvrent ensuite.
    pub fn set_commit_observer(&self, observer: Option<Arc<dyn CommitObserver>>) {
        self.lock_writer().observer = observer;
    }

    pub fn dictionary(&self) -> &Arc<Dictionary> {
        &self.dictionary
    }

    /// Instantané de l'état courant.
    pub fn snapshot(&self) -> Snapshot {
        let current = self.current.read().unwrap_or_else(|e| e.into_inner());
        Snapshot {
            state: Arc::clone(&current.state),
            dictionary: Arc::clone(&self.dictionary),
            version: current.version,
            journal: current.journal,
        }
    }

    /// Écrit un point de contrôle de l'état courant. Renvoie `false` si le magasin
    /// n'est pas persistant. Attend la fin de la transaction en cours.
    pub fn checkpoint(&self) -> Result<bool, StorageError> {
        if self.disk.is_some() {
            // Mode disque : une transaction sans modification, validée par le manifeste,
            // écrit dans les fichiers tout ce que seul le journal protégeait.
            let mut transaction = self.transaction();
            transaction.changes = None;
            transaction.dirty = true;
            transaction.commit()?;
            return Ok(true);
        }
        let mut guard = self.lock_writer();
        let writer = &mut *guard;
        self.dictionary.publish(&mut writer.dict_writer);
        let state = Arc::clone(&self.current.read().unwrap_or_else(|e| e.into_inner()).state);
        let Some(hook) = &mut writer.hook else { return Ok(false) };
        hook.checkpoint(&self.dictionary, &state)?;
        // L'état n'a pas changé, mais sa position dans le journal n'est plus la même.
        let journal = hook.journal();
        let version = {
            let mut current = self.current.write().unwrap_or_else(|e| e.into_inner());
            current.journal = journal;
            current.version
        };
        let observer = writer.observer.clone();
        drop(guard);
        if let Some(observer) = observer {
            observer.published(self, version);
        }
        Ok(true)
    }

    /// Vrai si les transactions validées sont transmises à un journal.
    pub fn is_persistent(&self) -> bool {
        self.lock_writer().hook.is_some()
    }

    fn lock_writer(&self) -> MutexGuard<'_, WriterState> {
        self.writer.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Essais : numéros des tranches de l'index de travail du dictionnaire.
    #[cfg(test)]
    pub(crate) fn dictionary_run_ids(&self) -> Vec<u64> {
        let writer = self.lock_writer();
        writer.dict_writer.disk.as_ref().map_or_else(Vec::new, |disk| disk.index.runs().map(|run| run.id()).collect())
    }

    /// Ouvre une transaction d'écriture ; attend la fin de la transaction en cours.
    pub fn transaction(&self) -> Transaction<'_> {
        let mut writer = self.lock_writer();
        // L'échec d'une transaction précédente ne condamne pas celle-ci.
        writer.dict_writer.clear_failure();
        let state = State::clone(&self.current.read().unwrap_or_else(|e| e.into_inner()).state);
        let record = writer.hook.is_some();
        let observed_limit = writer.observer.as_ref().map_or(0, |observer| observer.wanted());
        Transaction {
            storage: self,
            writer,
            state,
            triples: Vec::new(),
            quads: Vec::new(),
            removing: false,
            changes: record.then(Vec::new),
            changes_weight: 0,
            observed: (observed_limit > 0).then(Vec::new),
            observed_weight: 0,
            observed_limit,
            dirty: false,
            failure: None,
            limits: self.limits,
        }
    }
}

/// Au-delà de ce nombre de quads modifiés, une transaction n'est plus journalisée :
/// sa validation sauvegarde l'état complet.
const MAX_LOGGED_CHANGES: usize = 1 << 20;

/// Transaction d'écriture. Sans appel à [`Transaction::commit`], rien n'est publié.
pub struct Transaction<'a> {
    storage: &'a Storage,
    writer: MutexGuard<'a, WriterState>,
    state: State,
    /// Opérations en attente sur le graphe par défaut (ordre SPO) et sur les graphes
    /// nommés (ordre GSPO) : toutes des ajouts, ou toutes des suppressions.
    triples: Vec<Key<3>>,
    quads: Vec<Key<4>>,
    removing: bool,
    changes: Option<Vec<Change>>,
    changes_weight: usize,
    /// Modifications gardées pour l'observateur des validations ; `None` s'il n'en veut
    /// pas, ou dès qu'elles pèsent plus que `observed_limit`. Elles sont tenues à part
    /// de `changes`, qui sert au journal et obéit à ses propres limites.
    observed: Option<Vec<Change>>,
    observed_weight: usize,
    observed_limit: usize,
    dirty: bool,
    /// Première erreur d'écriture (mode disque) : les opérations suivantes sont
    /// ignorées et la validation rend l'erreur.
    failure: Option<StorageError>,
    limits: Limits,
}

impl<'a> Transaction<'a> {
    /// Dictionnaire du magasin. La référence ne dépend pas de l'emprunt de la
    /// transaction : un dictionnaire de requête peut ainsi coexister avec la session
    /// d'encodage ([`Transaction::interner`]).
    pub fn dictionary(&self) -> &'a Dictionary {
        &self.storage.dictionary
    }

    /// Session d'encodage des termes à écrire.
    pub fn interner(&mut self) -> Interner<'_> {
        self.storage.dictionary.interner(&mut self.writer.dict_writer)
    }

    fn set_mode(&mut self, removing: bool) {
        if self.removing != removing {
            self.flush();
            self.removing = removing;
        }
    }

    #[inline]
    fn push(&mut self, [s, p, o, g]: QuadIds) {
        if g == id::NONE {
            self.triples.push([s, p, o]);
        } else {
            self.quads.push([g, s, p, o]);
        }
        if self.triples.len() + self.quads.len() >= self.limits.pending {
            self.flush();
        }
    }

    /// Ajoute un quad (sans effet s'il est déjà présent).
    #[inline]
    pub fn insert(&mut self, quad: QuadIds) {
        self.set_mode(false);
        self.push(quad);
    }

    /// Supprime un quad (sans effet s'il est absent).
    #[inline]
    pub fn remove(&mut self, quad: QuadIds) {
        self.set_mode(true);
        self.push(quad);
    }

    /// Ajoute d'un coup des quads rangés comme la transaction les attend : `triples`
    /// pour le graphe par défaut (`[s, p, o]`), `quads` pour les graphes nommés
    /// (`[g, s, p, o]`). Quand rien n'est en attente, les deux vecteurs sont repris tels
    /// quels : un lot volumineux n'est pas copié.
    pub fn insert_batch(&mut self, triples: Vec<[Id; 3]>, quads: Vec<[Id; 4]>) {
        self.set_mode(false);
        self.push_batch(triples, quads);
    }

    /// Supprime d'un coup des quads, rangés comme pour [`Transaction::insert_batch`].
    pub fn remove_batch(&mut self, triples: Vec<[Id; 3]>, quads: Vec<[Id; 4]>) {
        self.set_mode(true);
        self.push_batch(triples, quads);
    }

    fn push_batch(&mut self, triples: Vec<Key<3>>, quads: Vec<Key<4>>) {
        if triples.len() + quads.len() > self.limits.pending {
            // Mode disque : un lot plus grand que le seuil est appliqué par tranches.
            self.flush();
            for chunk in triples.chunks(self.limits.pending) {
                self.triples = chunk.to_vec();
                self.flush();
            }
            for chunk in quads.chunks(self.limits.pending) {
                self.quads = chunk.to_vec();
                self.flush();
            }
            return;
        }
        if self.triples.is_empty() {
            self.triples = triples;
        } else {
            self.triples.extend(triples);
        }
        if self.quads.is_empty() {
            self.quads = quads;
        } else {
            self.quads.extend(quads);
        }
        if self.triples.len() + self.quads.len() >= self.limits.pending {
            self.flush();
        }
    }

    /// Nombre d'opérations en attente d'application.
    pub fn pending(&self) -> usize {
        self.triples.len() + self.quads.len()
    }

    /// Vrai si la transaction a déjà modifié son état de travail. Les opérations en
    /// attente n'y comptent pas encore : [`Transaction::state`] les applique.
    pub fn changed(&self) -> bool {
        self.dirty
    }

    /// Fait garder les modifications de cette transaction pour l'observateur des
    /// validations, même s'il n'en demandait pas à son ouverture ; au-delà de `limit`
    /// quads modifiés, elles ne sont plus gardées. Sans effet si la transaction a déjà
    /// écrit quelque chose : il est trop tard pour tout rapporter.
    pub fn observe(&mut self, limit: usize) {
        if self.observed.is_none() && !self.dirty && self.pending() == 0 && limit > 0 {
            self.observed = Some(Vec::new());
            self.observed_limit = limit;
        }
    }

    /// Les modifications que la transaction a appliquées jusqu'ici, dans l'ordre, si
    /// elles sont gardées pour l'observateur des validations ; `None` sinon. Les
    /// opérations en attente n'y figurent pas encore : [`Transaction::state`] les
    /// applique.
    pub fn observed_changes(&self) -> Option<&[Change]> {
        self.observed.as_deref()
    }

    fn record(&mut self, change: Change) {
        self.dirty = true;
        if let Some(changes) = &mut self.changes {
            self.changes_weight += change.weight();
            if self.changes_weight > self.limits.logged {
                self.changes = None;
            } else {
                changes.push(change);
            }
        }
    }

    fn apply(&mut self, change: Change) {
        if self.failure.is_some() {
            return;
        }
        if self.changes.is_some() {
            self.record(change.clone());
        } else {
            self.dirty = true;
        }
        if let Some(observed) = &mut self.observed {
            self.observed_weight += change.weight();
            if self.observed_weight > self.observed_limit {
                self.observed = None;
            } else {
                observed.push(change.clone());
            }
        }
        if let Err(error) = change.apply(&mut self.state) {
            self.failure = Some(error);
        }
    }

    /// Erreur d'écriture rencontrée par la transaction, s'il y en a une : sa validation
    /// échouera.
    pub fn failure(&self) -> Option<&StorageError> {
        self.failure.as_ref()
    }

    /// Vrai si la transaction ne pourra pas être validée : une écriture de ses index ou
    /// du dictionnaire a échoué (mode disque). Un chargement peut s'arrêter là.
    pub fn has_failed(&self) -> bool {
        self.failure.is_some() || self.writer.dict_writer.failure().is_some()
    }

    /// Applique les opérations en attente à l'état de travail.
    pub fn flush(&mut self) {
        if self.failure.is_some() {
            self.triples.clear();
            self.quads.clear();
            return;
        }
        if !self.triples.is_empty() {
            let mut keys = std::mem::take(&mut self.triples);
            sort_dedup(&mut keys);
            let removing = self.removing;
            let mut prober = self.state.spo.prober();
            keys.retain(|key| prober.contains(key) == removing);
            if !keys.is_empty() {
                self.apply(if removing {
                    Change::Triples { adds: Vec::new(), dels: keys }
                } else {
                    Change::Triples { adds: keys, dels: Vec::new() }
                });
            }
        }
        if !self.quads.is_empty() {
            let mut keys = std::mem::take(&mut self.quads);
            sort_dedup(&mut keys);
            let removing = self.removing;
            let mut prober = self.state.gspo.prober();
            keys.retain(|key| prober.contains(key) == removing);
            if keys.is_empty() {
                return;
            }
            if removing {
                self.apply(Change::Quads { adds: Vec::new(), dels: keys });
            } else {
                // Tout graphe recevant un quad existe.
                let mut graphs: Vec<Id> = Vec::new();
                for key in &keys {
                    if graphs.last() != Some(&key[0]) && !self.state.contains_graph(key[0]) {
                        graphs.push(key[0]);
                    }
                }
                self.apply(Change::Quads { adds: keys, dels: Vec::new() });
                if !graphs.is_empty() {
                    self.apply(Change::Graphs { adds: graphs, dels: Vec::new() });
                }
            }
        }
    }

    /// État de travail, opérations en attente appliquées : c'est sur lui que s'évaluent
    /// les requêtes internes à la transaction.
    pub fn state(&mut self) -> &State {
        self.flush();
        self.storage.dictionary.publish(&mut self.writer.dict_writer);
        &self.state
    }

    /// Crée un graphe nommé vide ; renvoie `false` s'il existait déjà.
    pub fn create_graph(&mut self, graph: Id) -> bool {
        self.flush();
        if graph == id::NONE || self.state.contains_graph(graph) {
            return false;
        }
        self.apply(Change::Graphs { adds: vec![graph], dels: Vec::new() });
        true
    }

    /// Supprime tous les quads des graphes visés ; les graphes nommés continuent
    /// d'exister.
    pub fn clear(&mut self, graphs: GraphSelector) {
        self.flush();
        match graphs {
            GraphSelector::Default => {
                if self.state.default_graph_len() > 0 {
                    self.apply(Change::ClearDefault);
                }
            }
            GraphSelector::AnyNamed => {
                if self.state.named_graphs_len() > 0 {
                    self.apply(Change::ClearNamed);
                }
            }
            GraphSelector::Named(graph) => {
                // Par tranches : en mode disque, le contenu du graphe ne tient pas
                // nécessairement en mémoire (en mode mémoire, une seule tranche).
                let slice = self.limits.pending;
                loop {
                    let dels: Vec<Key<4>> = self.state.gspo.prefix(&[graph]).take(slice).collect();
                    let last = dels.len() < slice;
                    if !dels.is_empty() {
                        self.apply(Change::Quads { adds: Vec::new(), dels });
                    }
                    if last || self.failure.is_some() {
                        break;
                    }
                }
            }
        }
    }

    /// Supprime un graphe nommé et son contenu ; renvoie `false` s'il n'existait pas.
    pub fn drop_graph(&mut self, graph: Id) -> bool {
        self.clear(GraphSelector::Named(graph));
        if !self.state.contains_graph(graph) {
            return false;
        }
        self.apply(Change::Graphs { adds: Vec::new(), dels: vec![graph] });
        true
    }

    /// Supprime tous les graphes nommés et leur contenu.
    pub fn drop_named_graphs(&mut self) {
        self.clear(GraphSelector::AnyNamed);
        let slice = self.limits.pending;
        loop {
            let graphs: Vec<Id> = self.state.graph_names().take(slice).collect();
            let last = graphs.len() < slice;
            if !graphs.is_empty() {
                self.apply(Change::Graphs { adds: Vec::new(), dels: graphs });
            }
            if last || self.failure.is_some() {
                break;
            }
        }
    }

    /// Fusionne les niveaux des index de l'état de travail.
    pub fn compact(&mut self) {
        self.flush();
        if self.failure.is_some() {
            return;
        }
        if let Err(error) = self.state.compact() {
            self.failure = Some(error);
        }
        if self.storage.disk.is_some() {
            // L'index du dictionnaire se compacte de même, une fois ses couples récents
            // appliqués.
            self.storage.dictionary.publish(&mut self.writer.dict_writer);
            if let Some(disk) = self.writer.dict_writer.disk.as_deref_mut() {
                disk.unpublished = true;
                if let Err(error) = disk.index.compact() {
                    self.failure.get_or_insert(error);
                }
            }
            // Les fichiers ont changé : la validation doit écrire le manifeste.
            self.dirty = true;
        }
    }

    /// Valide la transaction : l'état de travail devient l'état courant du magasin.
    pub fn commit(mut self) -> Result<(), StorageError> {
        self.flush();
        let storage = self.storage;
        storage.dictionary.publish(&mut self.writer.dict_writer);
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        // Le dictionnaire n'a pas pu être écrit : des identifiants ne désignent rien.
        if let Some(error) = self.writer.dict_writer.failure() {
            return Err(error);
        }
        // Une lecture a échoué : ce que la transaction a calculé peut être faux.
        storage.health()?;
        // Seul l'écrivain, dont cette transaction tient le verrou, change la version et
        // la position dans le journal.
        let (previous, mut journal) = {
            let current = storage.current.read().unwrap_or_else(|e| e.into_inner());
            (current.version, current.journal)
        };
        if self.dirty {
            let WriterState { dict_writer, hook, .. } = &mut *self.writer;
            if let Some(hook) = hook {
                hook.on_commit(&storage.dictionary, dict_writer, &mut self.state, self.changes.as_deref())?;
                // Mode disque : la validation a pu changer la forme de l'index du
                // dictionnaire (niveaux écrits dans des fichiers).
                storage.dictionary.publish(dict_writer);
                journal = hook.journal();
            }
        }
        let state = Arc::new(std::mem::take(&mut self.state));
        let version = previous + 1;
        // L'observateur est prévenu avant la publication : aucun lecteur ne voit un état
        // dont il n'aurait pas encore entendu parler.
        let observer = self.writer.observer.clone();
        if let Some(observer) = &observer {
            observer.committed(version, self.observed.take());
        }
        *storage.current.write().unwrap_or_else(|e| e.into_inner()) = Published { state, version, journal };
        // Le verrou de l'écrivain est relâché : l'observateur peut prendre son temps.
        drop(self);
        if let Some(observer) = observer {
            observer.published(storage, version);
        }
        Ok(())
    }

    /// Abandonne la transaction.
    pub fn rollback(self) {}
}

fn sort_dedup<const N: usize>(keys: &mut Vec<Key<N>>) {
    const PARALLEL_SORT_THRESHOLD: usize = 200_000;
    if keys.len() >= PARALLEL_SORT_THRESHOLD {
        // Tri des deux moitiés en parallèle, puis fusion.
        let middle = keys.len() / 2;
        let (left, right) = keys.split_at_mut(middle);
        std::thread::scope(|scope| {
            scope.spawn(|| left.sort_unstable());
            right.sort_unstable();
        });
        let mut merged = Vec::with_capacity(keys.len());
        let (mut i, mut j) = (0, middle);
        while i < middle && j < keys.len() {
            if keys[i] <= keys[j] {
                merged.push(keys[i]);
                i += 1;
            } else {
                merged.push(keys[j]);
                j += 1;
            }
        }
        merged.extend_from_slice(&keys[i..middle]);
        merged.extend_from_slice(&keys[j..]);
        *keys = merged;
    } else {
        keys.sort_unstable();
    }
    keys.dedup();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dict::BlankNodeMap;
    use rusted_model::{Literal, NamedNode, Term};
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn iri(n: u64) -> Id {
        id::iri(1000 + n, false)
    }

    fn all(state: &State) -> BTreeSet<QuadIds> {
        state.quads().collect()
    }

    #[test]
    fn commit_and_rollback() {
        let storage = Storage::new();
        let before = storage.snapshot();
        let mut tx = storage.transaction();
        tx.insert([iri(1), iri(2), iri(3), id::NONE]);
        tx.insert([iri(1), iri(2), iri(3), id::NONE]);
        tx.insert([iri(1), iri(2), iri(4), iri(9)]);
        assert_eq!(tx.pending(), 3);
        assert_eq!(tx.state().len(), 2);
        assert!(tx.state().contains_graph(iri(9)));
        tx.commit().unwrap();
        assert!(before.state().is_empty());
        assert_eq!(storage.snapshot().state().len(), 2);

        let mut tx = storage.transaction();
        tx.remove([iri(1), iri(2), iri(3), id::NONE]);
        tx.insert([iri(7), iri(7), iri(7), id::NONE]);
        assert_eq!(tx.state().len(), 2);
        tx.rollback();
        let snapshot = storage.snapshot();
        assert_eq!(snapshot.state().len(), 2);
        assert!(snapshot.state().contains(&[iri(1), iri(2), iri(3), id::NONE]));
    }

    /// Observateur d'essai : note ce qu'on lui rapporte.
    struct Recorder {
        wanted: AtomicUsize,
        seen: Mutex<Vec<(u64, Option<Vec<Change>>)>>,
    }

    impl CommitObserver for Recorder {
        fn wanted(&self) -> usize {
            self.wanted.load(Ordering::Relaxed)
        }

        fn committed(&self, version: u64, changes: Option<Vec<Change>>) {
            self.seen.lock().unwrap().push((version, changes));
        }
    }

    #[test]
    fn commits_are_observed_in_order_with_their_changes() {
        let storage = Storage::new();
        assert_eq!(storage.snapshot().version(), 0);
        let recorder = Arc::new(Recorder { wanted: AtomicUsize::new(4), seen: Mutex::new(Vec::new()) });
        storage.set_commit_observer(Some(Arc::clone(&recorder) as Arc<dyn CommitObserver>));
        let g = iri(9);
        let (a, b, c) = ([iri(1), iri(2), iri(3)], [iri(1), iri(2), iri(4)], [iri(1), iri(2), iri(5)]);

        // Une transaction : un ajout, un retrait du même triplet, un ajout dans un graphe
        // nommé, qui se met à exister — quatre modifications, autant que l'observateur
        // en demande.
        let mut tx = storage.transaction();
        tx.insert([a[0], a[1], a[2], id::NONE]);
        tx.remove([a[0], a[1], a[2], id::NONE]);
        tx.insert([b[0], b[1], b[2], g]);
        tx.commit().unwrap();
        // Abandonnée : rien n'est rapporté, la version ne change pas.
        let mut tx = storage.transaction();
        tx.insert([c[0], c[1], c[2], id::NONE]);
        tx.rollback();
        assert_eq!(storage.snapshot().version(), 1);
        // Sans modification : validée, donc rapportée, vide.
        storage.transaction().commit().unwrap();
        // Un ajout déjà présent : rien ne change.
        let mut tx = storage.transaction();
        tx.insert([b[0], b[1], b[2], g]);
        tx.commit().unwrap();
        // Trop volumineuse pour ce que l'observateur demande : rapportée sans son contenu.
        let mut tx = storage.transaction();
        for n in 10..15 {
            tx.insert([iri(n), iri(2), iri(3), id::NONE]);
        }
        tx.commit().unwrap();
        // Un vidage pèse pour un.
        let mut tx = storage.transaction();
        tx.clear(GraphSelector::Default);
        tx.commit().unwrap();
        // L'observateur ne veut plus rien savoir : la transaction ne garde rien.
        recorder.wanted.store(0, Ordering::Relaxed);
        let mut tx = storage.transaction();
        tx.insert([c[0], c[1], c[2], id::NONE]);
        tx.commit().unwrap();
        assert_eq!(storage.snapshot().version(), 6);

        let seen = recorder.seen.lock().unwrap();
        let expected: Vec<(u64, Option<Vec<Change>>)> = vec![
            (
                1,
                Some(vec![
                    Change::Triples { adds: vec![a], dels: vec![] },
                    Change::Triples { adds: vec![], dels: vec![a] },
                    Change::Quads { adds: vec![[g, b[0], b[1], b[2]]], dels: vec![] },
                    Change::Graphs { adds: vec![g], dels: vec![] },
                ]),
            ),
            (2, Some(vec![])),
            (3, Some(vec![])),
            (4, None),
            (5, Some(vec![Change::ClearDefault])),
            (6, None),
        ];
        assert_eq!(*seen, expected);
        drop(seen);

        // Sans observateur, les versions avancent de même.
        storage.set_commit_observer(None);
        storage.transaction().commit().unwrap();
        assert_eq!(storage.snapshot().version(), 7);
        assert_eq!(recorder.seen.lock().unwrap().len(), 6);
    }

    #[test]
    fn objects_are_scanned_by_range() {
        let storage = Storage::new();
        let g = iri(9);
        let mut tx = storage.transaction();
        for n in 1..=6 {
            tx.insert([iri(n), iri(2), iri(100 + n), id::NONE]);
            tx.insert([iri(n), iri(3), iri(100 + n), g]);
            tx.insert([iri(n), iri(4), iri(100 + n), iri(8)]);
        }
        tx.commit().unwrap();
        let snapshot = storage.snapshot();
        let state = snapshot.state();
        let collect = |selector: GraphSelector| -> BTreeSet<QuadIds> { state.scan_objects(selector, iri(102), iri(104)).collect() };
        let expected = |predicate: u64, graph: Id| -> BTreeSet<QuadIds> {
            (2..=4).map(|n| [iri(n), iri(predicate), iri(100 + n), graph]).collect()
        };
        assert_eq!(collect(GraphSelector::Default), expected(2, id::NONE));
        assert_eq!(collect(GraphSelector::Named(g)), expected(3, g));
        let both: BTreeSet<QuadIds> = expected(3, g).into_iter().chain(expected(4, iri(8))).collect();
        assert_eq!(collect(GraphSelector::AnyNamed), both);
        assert_eq!(state.scan_objects(GraphSelector::Default, iri(200), iri(300)).count(), 0);
    }

    #[test]
    fn batches_behave_like_single_operations() {
        let storage = Storage::new();
        let (g, h) = (iri(50), iri(51));
        // Lots non triés, avec doublons, mêlés à des opérations unitaires.
        let mut tx = storage.transaction();
        tx.insert([iri(9), iri(2), iri(3), id::NONE]);
        tx.insert_batch(
            vec![[iri(4), iri(2), iri(3)], [iri(1), iri(2), iri(3)], [iri(4), iri(2), iri(3)]],
            vec![[h, iri(1), iri(2), iri(3)], [g, iri(1), iri(2), iri(3)]],
        );
        tx.insert_batch(vec![[iri(5), iri(2), iri(3)]], Vec::new());
        assert_eq!(tx.pending(), 7);
        assert_eq!(tx.state().len(), 6);
        assert!(tx.state().contains_graph(g) && tx.state().contains_graph(h));
        tx.commit().unwrap();
        let expected = BTreeSet::from([
            [iri(1), iri(2), iri(3), id::NONE],
            [iri(4), iri(2), iri(3), id::NONE],
            [iri(5), iri(2), iri(3), id::NONE],
            [iri(9), iri(2), iri(3), id::NONE],
            [iri(1), iri(2), iri(3), g],
            [iri(1), iri(2), iri(3), h],
        ]);
        assert_eq!(all(storage.snapshot().state()), expected);
        // Suppressions par lot : un quad absent est sans effet ; l'ordre des opérations
        // est respecté d'un lot à l'autre.
        let mut tx = storage.transaction();
        tx.remove_batch(
            vec![[iri(4), iri(2), iri(3)], [iri(7), iri(7), iri(7)]],
            vec![[g, iri(1), iri(2), iri(3)], [g, iri(8), iri(8), iri(8)]],
        );
        tx.insert_batch(vec![[iri(4), iri(2), iri(3)]], Vec::new());
        tx.remove_batch(vec![[iri(9), iri(2), iri(3)]], Vec::new());
        tx.commit().unwrap();
        let mut expected = expected;
        expected.remove(&[iri(9), iri(2), iri(3), id::NONE]);
        expected.remove(&[iri(1), iri(2), iri(3), g]);
        assert_eq!(all(storage.snapshot().state()), expected);
        // Un lot vide ne change rien.
        let mut tx = storage.transaction();
        tx.insert_batch(Vec::new(), Vec::new());
        tx.remove_batch(Vec::new(), Vec::new());
        assert_eq!(tx.pending(), 0);
        tx.commit().unwrap();
        assert_eq!(all(storage.snapshot().state()), expected);
    }

    #[test]
    fn operation_order_is_respected() {
        let storage = Storage::new();
        let quad = [iri(1), iri(2), iri(3), id::NONE];
        let mut tx = storage.transaction();
        tx.insert(quad);
        tx.remove(quad);
        assert!(!tx.state().contains(&quad));
        tx.remove(quad);
        tx.insert(quad);
        assert!(tx.state().contains(&quad));
        tx.insert(quad);
        tx.remove(quad);
        tx.insert(quad);
        tx.remove([iri(5), iri(5), iri(5), id::NONE]);
        tx.commit().unwrap();
        assert_eq!(all(storage.snapshot().state()), BTreeSet::from([quad]));
    }

    #[test]
    fn graph_management() {
        let storage = Storage::new();
        let (g1, g2, g3) = (iri(50), iri(51), iri(52));
        let mut tx = storage.transaction();
        for i in 0..10 {
            tx.insert([iri(i), iri(2), iri(3), id::NONE]);
            tx.insert([iri(i), iri(2), iri(3), g1]);
            tx.insert([iri(i), iri(2), iri(3), g2]);
        }
        assert!(tx.create_graph(g3));
        assert!(!tx.create_graph(g3));
        assert!(!tx.create_graph(g1));
        assert_eq!(tx.state().graph_names().collect::<Vec<_>>(), [g1, g2, g3]);
        tx.commit().unwrap();

        let mut tx = storage.transaction();
        tx.clear(GraphSelector::Named(g1));
        assert_eq!(tx.state().count(GraphSelector::Named(g1), 0, 0, 0), 0);
        assert!(tx.state().contains_graph(g1));
        assert!(tx.drop_graph(g2));
        assert!(!tx.drop_graph(g2));
        assert!(tx.drop_graph(g3));
        assert_eq!(tx.state().graph_names().collect::<Vec<_>>(), [g1]);
        assert_eq!(tx.state().len(), 10);
        tx.clear(GraphSelector::Default);
        assert!(tx.state().is_empty());
        tx.insert([iri(1), iri(1), iri(1), g2]);
        tx.drop_named_graphs();
        assert_eq!(tx.state().graph_count(), 0);
        assert!(tx.state().is_empty());
        tx.commit().unwrap();
        assert!(storage.snapshot().state().is_empty());
    }

    #[test]
    fn terms_round_trip_through_a_transaction() {
        let storage = Storage::new();
        let mut blank_nodes = BlankNodeMap::default();
        let subject = Term::NamedNode(NamedNode::new_unchecked("http://e/s"));
        let object = Term::Literal(Literal::new_simple("valeur"));
        let mut tx = storage.transaction();
        let quad = {
            let mut interner = tx.interner();
            let s = interner.term(&subject, &mut blank_nodes);
            let p = interner.iri("http://e/p");
            let o = interner.term(&object, &mut blank_nodes);
            [s, p, o, id::NONE]
        };
        tx.insert(quad);
        tx.commit().unwrap();
        let snapshot = storage.snapshot();
        let dictionary = snapshot.dictionary();
        let o = dictionary.lookup(&object).unwrap();
        let found: Vec<QuadIds> = snapshot.state().scan(GraphSelector::Default, 0, 0, o).collect();
        assert_eq!(found, [quad]);
        assert_eq!(dictionary.decode(found[0][0]), Some(subject));
    }

    #[test]
    fn large_batches() {
        let storage = Storage::new();
        let mut tx = storage.transaction();
        let n = 300_000u64;
        for i in 0..n {
            // Ordre d'insertion mélangé, avec des doublons.
            let j = (i * 7919) % n;
            tx.insert([iri(j / 50), iri(j % 7), iri(j), id::NONE]);
            if i % 10 == 0 {
                tx.insert([iri(j / 50), iri(j % 7), iri(j), iri(1_000_000 + j % 3)]);
            }
        }
        tx.insert([iri(0), iri(0), iri(0), id::NONE]);
        tx.commit().unwrap();
        let snapshot = storage.snapshot();
        let state = snapshot.state();
        assert_eq!(state.default_graph_len(), n as usize);
        assert_eq!(state.named_graphs_len(), (n / 10) as usize);
        assert_eq!(state.graph_count(), 3);
        assert_eq!(state.count(GraphSelector::Default, iri(3), 0, 0), 50);
        let with_predicate_3 = (0..n).filter(|j| j % 7 == 3).count();
        assert_eq!(state.count(GraphSelector::Default, 0, iri(3), 0), with_predicate_3);
        assert_eq!(state.scan(GraphSelector::Default, 0, 0, iri(12345)).count(), 1);
        let mut tx = storage.transaction();
        for i in (0..n).step_by(2) {
            tx.remove([iri(i / 50), iri(i % 7), iri(i), id::NONE]);
        }
        tx.commit().unwrap();
        let snapshot = storage.snapshot();
        assert_eq!(snapshot.state().default_graph_len(), (n / 2) as usize);
        assert_eq!(snapshot.state().count(GraphSelector::Default, iri(3), 0, 0), 25);
    }

    /// Les tableaux de l'index n'occupent que la place de leurs clés : ni la capacité
    /// laissée par la croissance d'une liste d'attente, ni celle des clés supprimées.
    #[test]
    fn index_memory_follows_the_content() {
        let key = 3 * 3 * std::mem::size_of::<Id>(); // trois permutations de trois identifiants
        let storage = Storage::new();
        // Insertions une à une, chaque quad deux fois, par lots de tailles diverses.
        let mut total = 0u64;
        for batch in [1u64, 5, 100, 3_000, 70_000, 150_000] {
            let mut tx = storage.transaction();
            for i in total..total + batch {
                tx.insert([iri(i), iri(i % 7), iri(i / 3), id::NONE]);
                tx.insert([iri(i), iri(i % 7), iri(i / 3), id::NONE]);
            }
            tx.commit().unwrap();
            total += batch;
            let state = storage.snapshot();
            assert_eq!(state.state().len(), total as usize);
            let bytes = state.state().memory_bytes();
            assert_eq!(bytes, total as usize * key, "après un lot de {batch} quads");
        }
        // Suppression d'un quad sur deux : la place des clés supprimées est rendue, à
        // celle près des suppressions encore en attente de fusion (aucune ici : le lot
        // est fusionné dans le niveau qui porte les clés).
        let mut tx = storage.transaction();
        for i in (0..total).step_by(2) {
            tx.remove([iri(i), iri(i % 7), iri(i / 3), id::NONE]);
        }
        tx.commit().unwrap();
        let state = storage.snapshot();
        let left = total as usize - total.div_ceil(2) as usize;
        assert_eq!(state.state().len(), left);
        assert_eq!(state.state().memory_bytes(), left * key);
        // Suppression de tout le reste : il ne reste rien.
        let mut tx = storage.transaction();
        for i in 0..total {
            tx.remove([iri(i), iri(i % 7), iri(i / 3), id::NONE]);
        }
        tx.commit().unwrap();
        let state = storage.snapshot();
        assert!(state.state().is_empty());
        assert_eq!(state.state().memory_bytes(), 0);

        // Quelques suppressions dans un gros niveau restent en attente dans un niveau
        // récent : elles n'occupent que leur place, elles aussi.
        let storage = Storage::new();
        let mut tx = storage.transaction();
        for i in 0..100_000 {
            tx.insert([iri(i), iri(i % 7), iri(i / 3), id::NONE]);
        }
        tx.commit().unwrap();
        let mut tx = storage.transaction();
        for i in 0..10 {
            tx.remove([iri(i), iri(i % 7), iri(i / 3), id::NONE]);
            tx.remove([iri(i), iri(i % 7), iri(i / 3), id::NONE]);
        }
        tx.commit().unwrap();
        let state = storage.snapshot();
        assert_eq!(state.state().len(), 99_990);
        assert_eq!(state.state().memory_bytes(), 100_010 * key);
        // Le compactage fusionne ces suppressions avec les clés qu'elles masquent.
        let mut tx = storage.transaction();
        tx.compact();
        tx.commit().unwrap();
        let state = storage.snapshot();
        assert_eq!(state.state().len(), 99_990);
        assert_eq!(state.state().memory_bytes(), 99_990 * key);
    }

    #[test]
    fn readers_see_consistent_snapshots_during_writes() {
        let storage = Arc::new(Storage::new());
        let stop = Arc::new(AtomicBool::new(false));
        let checks = Arc::new(AtomicUsize::new(0));
        let readers: Vec<_> = (0..2)
            .map(|_| {
                let storage = Arc::clone(&storage);
                let stop = Arc::clone(&stop);
                let checks = Arc::clone(&checks);
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let snapshot = storage.snapshot();
                        let state = snapshot.state();
                        // Chaque transaction ajoute exactement 3 triplets par sujet.
                        let count = state.scan(GraphSelector::Default, 0, 0, 0).count();
                        assert_eq!(count, state.default_graph_len());
                        assert_eq!(count % 3, 0, "instantané incohérent");
                        checks.fetch_add(1, Ordering::Relaxed);
                    }
                })
            })
            .collect();
        // L'écrivain attend, toutes les 250 transactions, qu'un lecteur ait vérifié un
        // instantané de plus : lectures et écritures s'entrelacent quel que soit
        // l'ordonnancement des fils.
        let mut seen = 0;
        for i in 0..2000u64 {
            if i % 250 == 0 {
                while checks.load(Ordering::Relaxed) <= seen {
                    std::thread::yield_now();
                }
                seen = checks.load(Ordering::Relaxed);
            }
            let mut tx = storage.transaction();
            for p in 0..3 {
                tx.insert([iri(i), iri(p), iri(i), id::NONE]);
            }
            tx.commit().unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        for reader in readers {
            reader.join().unwrap();
        }
        assert!(checks.load(Ordering::Relaxed) >= 8);
        assert_eq!(storage.snapshot().state().default_graph_len(), 6000);
    }

    #[test]
    fn commit_hook_receives_changes() {
        struct Recorder(Arc<Mutex<Vec<Vec<Change>>>>);
        impl CommitHook for Recorder {
            fn on_commit(
                &mut self,
                _: &Dictionary,
                _: &mut DictWriter,
                _: &mut State,
                changes: Option<&[Change]>,
            ) -> Result<(), StorageError> {
                self.0.lock().unwrap().push(changes.unwrap_or(&[]).to_vec());
                Ok(())
            }

            fn checkpoint(&mut self, _: &Dictionary, _: &State) -> Result<(), StorageError> {
                Ok(())
            }
        }
        let storage = Storage::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        storage.set_commit_hook(Some(Box::new(Recorder(Arc::clone(&log)))));
        let mut tx = storage.transaction();
        tx.insert([iri(1), iri(2), iri(3), id::NONE]);
        tx.insert([iri(1), iri(2), iri(3), iri(9)]);
        tx.commit().unwrap();
        // Une transaction sans effet n'est pas journalisée.
        let mut tx = storage.transaction();
        tx.insert([iri(1), iri(2), iri(3), id::NONE]);
        tx.commit().unwrap();
        let mut tx = storage.transaction();
        tx.clear(GraphSelector::Default);
        tx.commit().unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 2);
        assert_eq!(
            log[0],
            [
                Change::Triples { adds: vec![[iri(1), iri(2), iri(3)]], dels: vec![] },
                Change::Quads { adds: vec![[iri(9), iri(1), iri(2), iri(3)]], dels: vec![] },
                Change::Graphs { adds: vec![iri(9)], dels: vec![] },
            ]
        );
        assert_eq!(log[1], [Change::ClearDefault]);
        // Rejouer le journal reconstruit l'état.
        let mut replayed = State::new();
        for change in log.iter().flatten() {
            change.clone().apply(&mut replayed).unwrap();
        }
        assert_eq!(all(&replayed), all(storage.snapshot().state()));
    }
}
