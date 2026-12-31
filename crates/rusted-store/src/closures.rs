//! Dépôt des fermetures : les triplets déduits gardés d'une requête à l'autre, tenus à
//! jour au fil des validations et, dans un magasin durable, sauvegardés à côté de lui.
//!
//! Tout l'état partagé de l'inférence d'un magasin est ici, derrière deux verrous que ce
//! module est seul à prendre : celui du dépôt ([`InferenceCache`]) et celui des passes
//! de sauvegarde ([`Saving`]). Le reste de la *crate* ne voit que [`Inference`] — ce qui
//! en est demandé à la fin d'une évaluation, autour d'un point de contrôle, à
//! l'ouverture — et [`SnapshotCache`], la vue qu'en a une requête. Le format des
//! fichiers est dans [`crate::saved`].

use crate::saved::{self, Saved};
use crate::{EntailmentStats, StoreOptions, inference};
use rusted_sparql::{Budget, Closure, ClosureCache, ClosureKey, Earlier, Entailment, EntailmentEngine, EntailmentOptions, OnInconsistent};
use rusted_storage::{Change, CommitObserver, JournalChanges, JournalPosition, JournalState, Snapshot, Storage};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// Triplets déduits gardés d'une requête à l'autre.
///
/// Une fermeture vaut pour un état du magasin, que désigne son numéro
/// ([`Snapshot::version`]) : elle n'est servie qu'à une requête qui lit cet état-là.
/// Aucune fermeture périmée ne peut donc être servie, quel que soit le chemin
/// d'écriture.
///
/// Sous le moteur incrémental, le dépôt tient en outre le **journal** de ce que chaque
/// transaction validée a changé : une fermeture d'un état antérieur est mise à jour, à
/// la première requête qui la demande, à partir de ce que le journal rapporte entre son
/// état et celui de la requête. Le dépôt observe toutes les validations du magasin
/// ([`CommitObserver`]) ; une transaction dont il ignore le contenu fait abandonner les
/// fermetures qu'il tient.
///
/// # Sauvegarde
///
/// Dans un magasin durable, toujours sous le moteur incrémental, les fermetures sont en
/// outre **sauvegardées** ([`StoreOptions::entailment_save`]) : chacune dans un fichier
/// du répertoire du magasin ([`saved`]), qui dit pour quel état elle vaut par la
/// position de cet état dans le journal du magasin ([`Snapshot::journal`]). Elles
/// restent en mémoire ; le fichier n'est lu qu'à défaut.
///
/// * **Écriture à la fin d'une évaluation.** Après une requête ou une mise à jour qui a
///   déposé une fermeture — calculée, mise à jour ou relue —, pour chaque fermeture du
///   dépôt : si elle n'a pas de fichier, si elle a été recalculée depuis qu'il a été
///   écrit, si le journal du magasin ne couvre plus la position du fichier, ou s'il est
///   loin derrière elle ([`saved::rewrite_after`]) — [`Inference::save_due`].
/// * **Écriture à chaque point de contrôle.** Un point de contrôle tronque le journal
///   du magasin : aucun fichier écrit avant lui ne pourrait plus être rattrapé. Les
///   fermetures dont il périme le fichier sont donc portées à l'état courant — mises à
///   jour, jamais recalculées — et réécrites dans la foulée
///   ([`Inference::save_overtaken`]) : après toute validation qui en a entraîné un
///   ([`CommitObserver::published`]) — en mode mémoire, quand le magasin est réécrit en
///   entier ; en mode disque, quand tous les niveaux volatils ont rejoint les fichiers
///   d'index — et autour de celui qu'on demande ([`crate::Store::checkpoint`],
///   [`crate::Store::optimize`]), qui relit d'abord les fermetures que la mémoire ne tient
///   pas ([`Inference::recall`]). Un fichier dont la fermeture n'est pas en mémoire
///   ne traverse pas, lui, un point de contrôle qu'entraîne une validation.
/// * **Relecture.** À la première requête qui demande une fermeture que la mémoire ne
///   tient pas : le fichier est relu, puis mis à jour de ce que le journal du magasin
///   rapporte depuis sa position — [`SnapshotCache::reload`]. Si le journal ne mène pas
///   de cette position à l'état lu, le fichier est écarté et la fermeture recalculée.
///   Ou d'avance, pour toutes celles qui valent encore ([`crate::Store::reload_entailments`]).
pub(crate) struct Inference {
    pub(crate) budget: Arc<Budget>,
    pub(crate) engine: EntailmentEngine,
    /// Nombre de quads modifiés que le journal retient, par transaction et en tout.
    pub(crate) journal_quads: usize,
    /// Nombre de transactions que le journal retient.
    journal_commits: usize,
    /// Vrai si les fermetures peuvent être gardées sur disque ([`StoreOptions::entailment_save`]).
    save: bool,
    cache: Mutex<InferenceCache>,
    /// Tenu le temps d'une passe de sauvegarde : une seule écrit à la fois.
    saving: Mutex<Saving>,
    /// Vrai si une fermeture a été déposée depuis le début de la dernière passe de sauvegarde.
    unsaved: AtomicBool,
    /// Écritures de fichiers manquées d'affilée ; à [`SAVE_ATTEMPTS`], le dépôt cesse
    /// d'écrire (disque plein, répertoire devenu inaccessible).
    save_failures: AtomicU32,
}

/// Nombre d'écritures manquées d'affilée après lequel le dépôt cesse de sauvegarder.
const SAVE_ATTEMPTS: u32 = 3;

/// État des passes de sauvegarde.
#[derive(Default)]
struct Saving {
    /// Vrai une fois le répertoire débarrassé des restes d'un processus précédent.
    swept: bool,
}

/// Fermeture tenue par le dépôt.
struct Held {
    /// Numéro de l'état pour lequel elle vaut.
    version: u64,
    /// Position de cet état dans le journal du magasin, si le magasin est durable :
    /// c'est elle que porte le fichier de la fermeture.
    position: Option<JournalPosition>,
    closure: Arc<Closure>,
}

#[derive(Default)]
struct InferenceCache {
    /// Fermetures, chacune avec l'état pour lequel elle vaut.
    closures: HashMap<ClosureKey, Held>,
    /// Bases des régimes : elles ne dépendent pas de l'état, seulement des identifiants
    /// que le dictionnaire donne au vocabulaire, ce que leur emploi vérifie.
    bases: HashMap<Entailment, Arc<rusted_sparql::entailment::Base>>,
    /// Ce que chaque transaction validée a changé, depuis l'état `journal_start` : la
    /// tranche de rang `i` mène de l'état `journal_start + i` au suivant.
    journal: VecDeque<Arc<[Change]>>,
    journal_start: u64,
    /// Nombre de quads modifiés que rapporte le journal.
    journal_weight: usize,
    /// Ce que le dépôt sait du fichier de chaque fermeture : l'état pour lequel il
    /// vaut, s'il l'a écrit ou relu ; `None` s'il l'a trouvé absent ou inutilisable —
    /// il n'y retourne pas. Sans entrée, le fichier n'a pas encore été consulté.
    files: HashMap<ClosureKey, Option<Saved>>,
}

/// Nombre de quads modifiés au-delà duquel une transaction n'est plus rapportée au
/// journal, et au-delà duquel le journal oublie ses transactions les plus anciennes :
/// les fermetures qu'il ne peut plus mettre à jour sont alors abandonnées, et
/// recalculées si une requête les redemande. Un quad modifié y occupe une trentaine
/// d'octets.
const JOURNAL_QUADS: usize = 1 << 20;
/// Nombre de transactions que le journal retient.
const JOURNAL_COMMITS: usize = 1 << 16;

impl InferenceCache {
    /// Vide le journal : il repart de l'état `version`.
    fn restart_journal(&mut self, version: u64) {
        self.journal.clear();
        self.journal_start = version;
        self.journal_weight = 0;
    }

    /// Numéro de l'état auquel mène le journal.
    fn journal_end(&self) -> u64 {
        self.journal_start + self.journal.len() as u64
    }

    /// Retire du journal sa transaction la plus ancienne : il part de l'état suivant.
    fn forget_oldest_commit(&mut self) {
        if let Some(oldest) = self.journal.pop_front() {
            self.journal_weight -= oldest.iter().map(Change::weight).sum::<usize>();
            self.journal_start += 1;
        }
    }

    /// Vrai si le dépôt connaît un fichier de fermeture qui vaut pour un état.
    fn has_files(&self) -> bool {
        self.files.values().any(Option::is_some)
    }
}

impl Inference {
    pub(crate) fn new(options: &StoreOptions) -> Arc<Self> {
        Self::with_journal(options, JOURNAL_QUADS, JOURNAL_COMMITS)
    }

    fn with_journal(options: &StoreOptions, journal_quads: usize, journal_commits: usize) -> Arc<Self> {
        Arc::new(Inference {
            budget: Arc::new(Budget::new(options.entailment_memory)),
            engine: options.entailment_engine,
            journal_quads,
            journal_commits,
            save: options.entailment_save,
            cache: Mutex::new(InferenceCache::default()),
            saving: Mutex::new(Saving::default()),
            unsaved: AtomicBool::new(false),
            save_failures: AtomicU32::new(0),
        })
    }

    fn lock(&self) -> MutexGuard<'_, InferenceCache> {
        self.cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Vrai si le dépôt se sert des fichiers de fermetures : sous le moteur incrémental
    /// seulement — le moteur de référence ne garde rien d'un état à l'autre.
    fn uses_files(&self) -> bool {
        self.save && self.engine == EntailmentEngine::Incremental
    }

    /// Vrai si le dépôt écrit des fichiers de fermetures : tant que les écritures
    /// aboutissent.
    fn saves(&self) -> bool {
        self.uses_files() && self.save_failures.load(Ordering::Relaxed) < SAVE_ATTEMPTS
    }

    /// Options sous lesquelles le dépôt reprend lui-même une fermeture de régime `regime`.
    fn options<'a>(&'a self, regime: Entailment, cache: &'a SnapshotCache<'a>) -> EntailmentOptions<'a> {
        EntailmentOptions {
            regime,
            on_inconsistent: OnInconsistent::default(),
            budget: Some(&self.budget),
            cache: Some(cache),
            engine: self.engine,
        }
    }

    /// Passe de sauvegarde à la fin d'une évaluation : écrit les fermetures du dépôt
    /// qui n'ont pas de fichier, celles dont le fichier est périmé, et celles dont le
    /// fichier est loin derrière. Sans effet si rien n'a été déposé depuis la passe
    /// précédente : une requête qui trouve ses fermetures à jour ne paie que ce coup
    /// d'œil.
    ///
    /// Elle a lieu une fois les résultats produits, dans le fil qui a évalué. Si une
    /// autre passe est en cours, elle est remise à la prochaine évaluation.
    pub(crate) fn save_due(&self, storage: &Storage) {
        if !self.unsaved.swap(false, Ordering::AcqRel) || !self.saves() {
            return;
        }
        let Some(directory) = storage.directory() else { return };
        let mut saving = match self.saving.try_lock() {
            Ok(saving) => saving,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                self.unsaved.store(true, Ordering::Release);
                return;
            }
        };
        let snapshot = storage.snapshot();
        let Some(current) = snapshot.journal() else { return };
        self.sweep(&mut saving, directory, &current);
        let candidates: Vec<(ClosureKey, JournalPosition, Arc<Closure>, Option<Saved>)> = {
            let cache = self.lock();
            let storable = cache.closures.iter().filter(|(key, held)| saved::storable(key) && held.closure.is_storable());
            storable
                .filter_map(|(key, held)| {
                    // La position d'un état peut changer sans lui — un point de contrôle
                    // du mode mémoire — : celle de l'état courant est lue à l'instant.
                    let position = if held.version == snapshot.version() { current.position } else { held.position? };
                    Some((key.clone(), position, Arc::clone(&held.closure), cache.files.get(key).copied().flatten()))
                })
                .collect()
        };
        for (key, position, closure, known) in candidates {
            // L'état de la fermeture doit encore être dans le journal : sinon un point de
            // contrôle est passé depuis, et un fichier écrit pour cette position ne
            // servirait à rien. Elle sera sauvegardée quand une requête l'aura mise à jour.
            if !current.covers(&position) {
                continue;
            }
            let reached = JournalState { position, ..current };
            let due = match known {
                None => true,
                // Le fichier vaut pour cet état, ou pour un état plus récent : une requête
                // attardée ne remplace pas ce qu'une autre a écrit depuis.
                Some(saved) if saved.position == position || reached.precedes(&saved.position) => false,
                // Sans distance, le journal ne mène plus du fichier à la fermeture.
                Some(saved) => storage
                    .journal_distance(&saved.position, &reached)
                    .is_none_or(|distance| distance >= saved::rewrite_after(saved.bytes) || inference::mutation::is("save:always")),
            };
            if due && !inference::mutation::is("save:never") {
                self.write(storage, directory, &key, &closure, &position);
            }
        }
    }

    /// Écrit le fichier de la fermeture `closure`, qui vaut pour l'état de position
    /// `position`. Vrai si le fichier est en place.
    fn write(&self, storage: &Storage, directory: &Path, key: &ClosureKey, closure: &Closure, position: &JournalPosition) -> bool {
        // Mode disque : si une lecture a échoué depuis l'ouverture, cette fermeture a pu
        // être déduite d'un parcours tronqué. En mémoire elle ne sert à personne — le
        // magasin refuse tout jusqu'à sa réouverture — ; dans un fichier, elle lui
        // survivrait, et la réouverture la croirait. Le verrou de défaillance est armé
        // à l'instant où la lecture échoue, donc avant que la fermeture existe : le
        // consulter ici suffit.
        if storage.health().is_err() && !inference::mutation::is("save:after-failed-read") {
            return false;
        }
        // L'état que le fichier désigne doit être durable avant lui : il ne faut pas
        // qu'il survive à une panne du système à laquelle cet état ne survivrait pas.
        match storage.sync_journal(position) {
            Ok(()) => {}
            // Le fichier de journal n'existe plus : une validation en cours l'a déjà
            // remplacé, et la position sera périmée dès qu'elle aura publié son état. Ce
            // n'est pas une écriture manquée ; la fermeture sera sauvegardée plus tard.
            Err(error) if error.kind() == io::ErrorKind::NotFound => return false,
            Err(_) => {
                self.save_failures.fetch_add(1, Ordering::Relaxed);
                return false;
            }
        }
        match saved::write(directory, key, position, closure, storage.syncs()) {
            Ok(bytes) => {
                self.lock().files.insert(key.clone(), Some(Saved { position: *position, bytes }));
                self.budget.note_saved();
                self.save_failures.store(0, Ordering::Relaxed);
                true
            }
            // Le fichier précédent, s'il y en avait un, est resté ce qu'il était.
            Err(_) => {
                self.save_failures.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// Une fois par ouverture, avant la première écriture : retire du répertoire les
    /// restes d'écritures interrompues, et les fichiers de fermetures qui ne serviront
    /// plus — illisibles, ou que le journal ne couvre plus, et qu'aucune requête n'a
    /// redemandés depuis.
    fn sweep(&self, saving: &mut Saving, directory: &Path, current: &JournalState) {
        if std::mem::replace(&mut saving.swept, true) {
            return;
        }
        let listing = saved::list(directory);
        for temporary in listing.temporaries {
            let _ = std::fs::remove_file(temporary);
        }
        for path in listing.files {
            let dead = match saved::Reader::open(&path) {
                Some((_, header)) => !saved::is_file_of(&path, &header.key()) || !current.covers(&header.position),
                None => true,
            };
            if dead {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// Clés des fichiers connus du dépôt dont le journal, dans l'état `state`, ne couvre
    /// plus la position : un point de contrôle est passé.
    fn overtaken(&self, state: &JournalState) -> Vec<ClosureKey> {
        let cache = self.lock();
        let overtaken = cache.files.iter().filter(|(_, saved)| saved.is_some_and(|saved| !state.covers(&saved.position)));
        overtaken.map(|(key, _)| key.clone()).collect()
    }

    /// Passe de sauvegarde après un point de contrôle : chaque fermeture dont le fichier
    /// n'est plus couvert par le journal est portée à l'état courant, puis réécrite. Si
    /// elle n'est plus en mémoire, ou ne peut pas être mise à jour, son fichier est
    /// supprimé : il ne désigne plus rien.
    fn save_overtaken(&self, storage: &Storage) {
        // Sans fichier de fermeture connu, rien à faire : un magasin qui n'emploie pas
        // l'inférence ne paie que ce coup d'œil.
        if !self.uses_files() || !self.lock().has_files() || inference::mutation::is("save:not-at-checkpoint") {
            return;
        }
        let _saving = self.saving.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // L'état est pris sous le verrou : une autre passe a pu faire le travail.
        let snapshot = storage.snapshot();
        let (Some(state), Some(directory)) = (snapshot.journal(), storage.directory()) else { return };
        let view = SnapshotCache::new(self, storage, &snapshot, None);
        for key in self.overtaken(&state) {
            let current = self.bring_up_to_date(&view, &key).filter(|closure| closure.is_storable() && self.saves());
            if !current.is_some_and(|closure| self.write(storage, directory, &key, &closure, &state.position)) {
                saved::remove(directory, &key);
                self.lock().files.insert(key, None);
            }
        }
    }

    /// La fermeture de clé `key` pour l'état que lit `view`, si le dépôt la tient ou
    /// peut y porter celle qu'il tient d'un état antérieur. Elle n'est pas recalculée :
    /// celle qui ne peut pas être mise à jour est abandonnée, et sera recalculée à la
    /// première requête qui la demandera.
    fn bring_up_to_date(&self, view: &SnapshotCache<'_>, key: &ClosureKey) -> Option<Arc<Closure>> {
        let (version, closure) = self.lock().closures.get(key).map(|held| (held.version, Arc::clone(&held.closure)))?;
        if version == view.version {
            return Some(closure);
        }
        let Earlier { closure: old, changes } = view.earlier(key)?;
        let steps: Vec<&[Change]> = changes.iter().map(|commit| &**commit).collect();
        let options = self.options(key.regime, view);
        let (dictionary, state) = (view.snapshot.dictionary(), view.snapshot.state());
        match Closure::advance(&old, dictionary, state, &key.graphs, &steps, &options, None) {
            Ok(Some(updated)) => Some(view.insert(key.clone(), updated)),
            _ => {
                view.forget(key);
                None
            }
        }
    }

    /// Relit en mémoire les fermetures sauvegardées qui valent encore et que le dépôt ne
    /// tient pas, dans la limite du budget : ce qu'il tient déjà n'est jamais rendu pour
    /// leur faire de la place. Rend le nombre de fermetures relues.
    ///
    /// Sert à l'ouverture, à qui veut les avoir en mémoire avant la première requête
    /// ([`crate::Store::reload_entailments`]), et avant un point de contrôle demandé : il va
    /// périmer leurs fichiers, que la passe qui le suit réécrira
    /// ([`Inference::save_overtaken`]).
    pub(crate) fn recall(&self, storage: &Storage) -> usize {
        if !self.uses_files() {
            return 0;
        }
        let snapshot = storage.snapshot();
        let (Some(_), Some(directory)) = (snapshot.journal(), storage.directory()) else { return 0 };
        let view = SnapshotCache::new(self, storage, &snapshot, None).without_eviction();
        let mut reloaded = 0;
        for path in saved::list(directory).files {
            let Some((_, header)) = saved::Reader::open(&path) else { continue };
            let key = header.key();
            if saved::is_file_of(&path, &key) && !self.lock().closures.contains_key(&key) && view.get(&key).is_some() {
                reloaded += 1;
            }
        }
        reloaded
    }

    /// Mesures des fermetures que le dépôt tient, pour un magasin dont `snapshot` est
    /// l'état courant.
    pub(crate) fn stats(&self, snapshot: &Snapshot) -> Vec<EntailmentStats> {
        let cache = self.lock();
        let mut stats: Vec<EntailmentStats> = cache
            .closures
            .iter()
            .map(|(key, Held { version, closure, .. })| {
                let measures = closure.stats();
                EntailmentStats {
                    graphs: key.graphs.iter().filter_map(|&graph| snapshot.dictionary().decode_graph(graph)).collect(),
                    regime: key.regime,
                    derived: measures.derived,
                    base: measures.base,
                    rounds: measures.rounds,
                    duration: Duration::from_micros(measures.micros),
                    bytes: closure.bytes(),
                    updates: measures.updates,
                    reloaded: measures.reloaded,
                    current: *version == snapshot.version(),
                    proved: closure.is_survey(),
                }
            })
            .collect();
        stats.sort_by(|a, b| (a.regime, &a.graphs).cmp(&(b.regime, &b.graphs)));
        stats
    }

    /// Autour d'une opération qui tronque le journal du magasin — un point de contrôle,
    /// un compactage — : les fermetures sauvegardées la traversent.
    pub(crate) fn across<T>(&self, storage: &Storage, operation: impl FnOnce() -> T) -> T {
        if self.saves() {
            self.recall(storage);
        }
        let outcome = operation();
        self.save_overtaken(storage);
        outcome
    }
}

impl CommitObserver for Inference {
    fn wanted(&self) -> usize {
        // Sans fermeture à tenir à jour, les transactions n'ont rien à rapporter : un
        // magasin qui n'emploie pas l'inférence ne paie rien.
        if self.engine == EntailmentEngine::Incremental && !self.lock().closures.is_empty() { self.journal_quads } else { 0 }
    }

    fn committed(&self, version: u64, changes: Option<Vec<Change>>) {
        let mut cache = self.lock();
        if self.engine != EntailmentEngine::Incremental {
            // Moteur de référence : rien n'est gardé d'un état à l'autre. Moteur arrière :
            // le relevé d'un graphe vaut pour un état, et se refait sans rien calculer.
            if !inference::mutation::is("cache:stale") {
                cache.closures.clear();
            }
            return;
        }
        if cache.closures.is_empty() {
            cache.restart_journal(version);
            return;
        }
        // Le journal doit mener à l'état que cette transaction quitte, et en connaître
        // le contenu : sinon rien de ce qu'il tient ne peut plus être mis à jour.
        let follows = cache.journal_end() + 1 == version;
        match changes {
            Some(changes) if follows || inference::mutation::is("cache:journal-gap") => {
                cache.journal_weight += changes.iter().map(Change::weight).sum::<usize>();
                cache.journal.push_back(changes.into());
            }
            None if inference::mutation::is("cache:unknown-changes") => cache.journal.push_back(Vec::new().into()),
            _ => {
                cache.closures.clear();
                cache.restart_journal(version);
                return;
            }
        }
        // Le journal est borné : il oublie d'abord ses transactions les plus anciennes, et
        // avec elles les fermetures qui en auraient eu besoin.
        while cache.journal_weight > self.journal_quads || cache.journal.len() > self.journal_commits {
            cache.forget_oldest_commit();
        }
        let start = cache.journal_start;
        cache.closures.retain(|_, held| held.version >= start);
        // Il ne retient rien non plus de ce qui précède l'état de la plus ancienne
        // fermeture : une fermeture ne se met à jour que vers des états plus récents.
        let states = cache.closures.values().map(|held| held.version);
        let oldest = if inference::mutation::is("cache:journal-trimmed-too-far") { states.max() } else { states.min() };
        match oldest {
            Some(oldest) => {
                while cache.journal_start < oldest && !cache.journal.is_empty() {
                    cache.forget_oldest_commit();
                }
            }
            None => cache.restart_journal(version),
        }
    }

    fn published(&self, storage: &Storage, _version: u64) {
        // Un point de contrôle vient peut-être de passer, qui a tronqué le journal du
        // magasin : en mode mémoire, le magasin a été réécrit en entier ; en mode disque,
        // tous les niveaux volatils ont rejoint les fichiers d'index, et aucun segment
        // antérieur ne sert plus. Les fermetures dont il a périmé le fichier sont portées
        // à l'état courant et réécrites dans la foulée, par le fil qui a validé : c'est
        // ce qui les fait retrouver par la réouverture suivante, même si aucune requête
        // ne les redemande d'ici là.
        if !self.lock().has_files() {
            return;
        }
        let Some(state) = storage.snapshot().journal() else { return };
        if !self.overtaken(&state).is_empty() {
            self.save_overtaken(storage);
        }
    }
}

/// Le dépôt, vu d'une requête qui lit l'état `snapshot`, de numéro `version`.
pub(crate) struct SnapshotCache<'a> {
    inference: &'a Inference,
    storage: &'a Storage,
    snapshot: &'a Snapshot,
    version: u64,
    /// Échéance de l'évaluation : la mise à jour d'une fermeture relue du disque s'y plie.
    deadline: Option<Instant>,
    /// Vrai si ce qui ne tient pas dans le budget peut faire vider le dépôt : c'est le
    /// cas pour une requête, qui a besoin de ce qu'elle demande ; pas quand le dépôt
    /// relit de lui-même des fermetures que personne n'attend.
    evicts: bool,
}

impl<'a> SnapshotCache<'a> {
    pub(crate) fn new(inference: &'a Inference, storage: &'a Storage, snapshot: &'a Snapshot, deadline: Option<Instant>) -> Self {
        SnapshotCache { inference, storage, snapshot, version: snapshot.version(), deadline, evicts: true }
    }

    /// La même vue, qui ne vide jamais le dépôt pour faire de la place.
    fn without_eviction(self) -> Self {
        SnapshotCache { evicts: false, ..self }
    }

    /// Relit du disque la fermeture de clé `key`, que la mémoire ne tient pas, et la
    /// porte à l'état lu : le journal du magasin dit ce qui a changé depuis l'état pour
    /// lequel elle a été écrite. Elle est alors déposée comme si elle venait d'être
    /// calculée.
    ///
    /// Un fichier qui ne servira plus — altéré, étranger, écrit pour un état d'où le
    /// journal ne mène pas à celui-ci, ou portant une fermeture qui ne peut pas être
    /// mise à jour — est supprimé, et le dépôt n'y retourne pas. Un empêchement passager
    /// le laisse en place ([`NotNow`]).
    fn reload(&self, key: &ClosureKey) -> Option<Arc<Closure>> {
        let inference = self.inference;
        if !inference.uses_files() || !saved::storable(key) {
            return None;
        }
        let (state, directory) = (self.snapshot.journal()?, self.storage.directory()?);
        let path = directory.join(saved::file_name(key));
        let started = Instant::now();
        let mutated = inference::mutation::is;
        // Ce que le dépôt sait du fichier avant de le lire. Si un autre fil l'écrit, le
        // relit ou l'écarte pendant cette lecture, c'est ce qu'il en a noté qui fait foi :
        // le fichier lu ici n'est peut-être plus celui qui est en place.
        let known = inference.lock().files.get(key).copied();
        // `Ok(None)` : le fichier ne servira plus ; `Err` : il ne sert pas cette fois.
        let attempt = || -> Result<Option<(Arc<Closure>, Saved)>, NotNow> {
            let Some((mut reader, header)) = saved::Reader::open(&path) else { return Ok(None) };
            if header.key() != *key && !mutated("save:key-not-checked") {
                return Ok(None);
            }
            let changes = match self.storage.journal_changes(&header.position, &state, inference.journal_quads) {
                JournalChanges::Changes(_) if mutated("save:journal-not-replayed") => Vec::new(),
                JournalChanges::Changes(changes) => changes,
                // Le fichier vaut pour un état plus récent que celui que lit cette
                // requête : il n'est pas pour elle, mais il n'est pas périmé.
                JournalChanges::Later => return Err(NotNow),
                JournalChanges::Lost if mutated("save:position-not-checked") => Vec::new(),
                JournalChanges::Lost => return Ok(None),
            };
            let (dictionary, options) = (self.snapshot.dictionary(), inference.options(key.regime, self));
            let read = Closure::read(&mut reader, header.image, dictionary, &options, self.deadline);
            let Some(closure) = read.map_err(|_| NotNow)? else { return Ok(None) };
            if !reader.verified() && !mutated("save:checksum-not-checked") {
                return Ok(None);
            }
            let steps: Vec<&[Change]> = changes.iter().map(Vec::as_slice).collect();
            let resumed = closure
                .resume(started, dictionary, self.snapshot.state(), &key.graphs, &steps, &options, self.deadline)
                .map_err(|_| NotNow)?;
            Ok(resumed.map(|closure| (closure, Saved { position: header.position, bytes: header.bytes })))
        };
        match attempt() {
            Ok(Some((closure, saved))) => {
                {
                    let mut cache = inference.lock();
                    if cache.files.get(key).copied() == known {
                        cache.files.insert(key.clone(), Some(saved));
                    }
                }
                Some(self.insert(key.clone(), closure))
            }
            Ok(None) => {
                // Les fichiers ne sont écrits que par les passes de sauvegarde : sous leur
                // verrou, celui qui est en place est bien celui qui vient d'être lu, tant
                // que le dépôt n'en a rien noté de neuf.
                let _saving = inference.saving.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let mut cache = inference.lock();
                if cache.files.get(key).copied() == known {
                    let _ = std::fs::remove_file(&path);
                    cache.files.insert(key.clone(), None);
                }
                None
            }
            Err(NotNow) => None,
        }
    }
}

impl SnapshotCache<'_> {
    /// Vrai si le dépôt connaît, pour la fermeture de clé `key`, un fichier écrit pour un
    /// état plus récent que celui que lit cette requête.
    fn precedes_file(&self, cache: &InferenceCache, key: &ClosureKey) -> bool {
        match (self.snapshot.journal(), cache.files.get(key)) {
            (Some(state), Some(Some(saved))) => {
                state.precedes(&saved.position) && !inference::mutation::is("save:later-file-replaced")
            }
            _ => false,
        }
    }
}

/// Un fichier de fermeture n'a pas pu servir cette fois, sans être à écarter : il vaut
/// pour un état plus récent que celui qui est lu, l'échéance de la requête est passée,
/// ou le budget mémoire est atteint.
struct NotNow;

impl ClosureCache for SnapshotCache<'_> {
    fn get(&self, key: &ClosureKey) -> Option<Arc<Closure>> {
        {
            let cache = self.inference.lock();
            if let Some(held) = cache.closures.get(key) {
                let current = held.version == self.version || inference::mutation::is("cache:stale");
                return current.then(|| Arc::clone(&held.closure));
            }
            // La mémoire n'a rien sous cette clé : le disque, peut-être — sauf si le
            // dépôt y est déjà allé pour rien.
            if matches!(cache.files.get(key), Some(None)) {
                return None;
            }
        }
        self.reload(key)
    }

    fn insert(&self, key: ClosureKey, closure: Arc<Closure>) -> Arc<Closure> {
        let mut cache = self.inference.lock();
        match cache.closures.get(&key) {
            // Une autre requête, sur le même état, l'a déposée entre-temps.
            Some(held) if held.version == self.version => Arc::clone(&held.closure),
            // Le dépôt tient déjà celle d'un état plus récent : cette requête lit un
            // état ancien, sa fermeture ne servira qu'à elle.
            Some(held) if held.version > self.version => closure,
            // De même s'il en connaît un fichier écrit pour un état plus récent, que la
            // mémoire ne tient plus : la déposer ferait passer ce fichier pour périmé, et
            // la passe de sauvegarde le remplacerait par celui d'un état antérieur.
            _ if self.precedes_file(&cache, &key) => closure,
            _ => {
                // Le journal mène toujours à l'état courant du magasin : il a été tenu, ou
                // remis à cet état, à chaque validation. S'il était en retard, il
                // repartirait d'ici, et rien d'antérieur ne pourrait plus être mis à jour.
                if self.version > cache.journal_end() {
                    cache.closures.clear();
                    cache.restart_journal(self.version);
                }
                // Une fermeture calculée de zéro ne descend pas de celle que porte son
                // fichier : c'est qu'aucune mise à jour n'y menait — vocabulaire nouveau,
                // graphe vidé, retraits trop nombreux —, et aucune n'y mènerait du fichier
                // à la réouverture. Il ne vaut plus rien : la passe de sauvegarde le remplace.
                let stats = closure.stats();
                let computed = stats.updates == 0 && !stats.reloaded;
                let carried_over = cache.closures.get(&key).is_some_and(|held| Arc::ptr_eq(&held.closure, &closure));
                if computed && !carried_over && !inference::mutation::is("save:lineage-not-checked") {
                    if let Some(known @ Some(_)) = cache.files.get_mut(&key) {
                        *known = None;
                    }
                }
                let position = self.snapshot.journal().map(|state| state.position);
                cache.closures.insert(key, Held { version: self.version, position, closure: Arc::clone(&closure) });
                // Ce qui est déposé est à sauvegarder : la passe qui suit l'évaluation en décide.
                self.inference.unsaved.store(true, Ordering::Release);
                closure
            }
        }
    }

    fn base(&self, regime: Entailment) -> Option<Arc<rusted_sparql::entailment::Base>> {
        self.inference.lock().bases.get(&regime).cloned()
    }

    fn insert_base(&self, regime: Entailment, base: Arc<rusted_sparql::entailment::Base>) {
        self.inference.lock().bases.insert(regime, base);
    }

    fn replace_base(
        &self,
        regime: Entailment,
        seen: Option<&Arc<rusted_sparql::entailment::Base>>,
        base: Arc<rusted_sparql::entailment::Base>,
    ) -> Arc<rusted_sparql::entailment::Base> {
        let mut cache = self.inference.lock();
        let replaces = |held: &Arc<rusted_sparql::entailment::Base>| {
            seen.is_some_and(|seen| Arc::ptr_eq(held, seen)) || inference::mutation::is("cache:base-always-replaced")
        };
        match cache.bases.get(&regime) {
            // Une autre requête a déposé la sienne depuis que celle-ci a regardé : elle
            // reste, et toutes les fermetures du régime la partagent.
            Some(held) if !replaces(held) => Arc::clone(held),
            _ => {
                cache.bases.insert(regime, Arc::clone(&base));
                base
            }
        }
    }

    fn evict(&self) {
        if !self.evicts {
            return;
        }
        let mut cache = self.inference.lock();
        cache.closures.clear();
        cache.bases.clear();
    }

    fn earlier(&self, key: &ClosureKey) -> Option<Earlier> {
        let cache = self.inference.lock();
        let Held { version: known, closure, .. } = cache.closures.get(key)?;
        // Le journal doit couvrir tout l'intervalle, de l'état de la fermeture à celui
        // de la requête. Une fermeture peut être plus ancienne que lui : celle qu'une
        // requête attardée sur un état ancien a déposée depuis la dernière validation.
        let reached = *known >= cache.journal_start || inference::mutation::is("cache:journal-start-ignored");
        if *known >= self.version || !reached || self.version > cache.journal_end() {
            return None;
        }
        let from = known.saturating_sub(cache.journal_start) as usize;
        let to = (self.version - cache.journal_start) as usize;
        Some(Earlier { closure: Arc::clone(closure), changes: cache.journal.range(from..to).cloned().collect() })
    }

    fn forget(&self, key: &ClosureKey) {
        let mut cache = self.inference.lock();
        if cache.closures.get(key).is_some_and(|held| held.version < self.version) {
            cache.closures.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;

    const PREFIXES: &str = "PREFIX ex: <http://example.org/>
PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
";

    /// Magasin en mémoire dont le journal des modifications retient au plus `quads`
    /// quads modifiés et `commits` transactions. rdf:type et rdfs:subClassOf sont au
    /// dictionnaire dès le départ.
    fn store(quads: usize, commits: usize) -> Store {
        let options = StoreOptions::default();
        let inference = Inference::with_journal(&options, quads, commits);
        let store = Store::with_inference(Storage::new(), options, inference);
        store.update(&format!("{PREFIXES}INSERT DATA {{ ex:C rdfs:subClassOf ex:D . ex:a0 rdf:type ex:C }}")).unwrap();
        store
    }

    fn insert(store: &Store, text: &str) {
        store.update(&format!("{PREFIXES}INSERT DATA {{ {text} }}")).unwrap();
    }

    /// Nombre de membres de la classe ex:D, dans le graphe par défaut ou dans un graphe nommé.
    fn members(store: &Store, graph: Option<&str>) -> usize {
        let pattern = "?x rdf:type ex:D";
        let pattern = graph.map_or(pattern.to_owned(), |graph| format!("GRAPH ex:{graph} {{ {pattern} }}"));
        let options = QueryOptions { entailment: Some(Entailment::RhoDf), ..QueryOptions::default() };
        match store.query_with(&format!("{PREFIXES}SELECT ?x WHERE {{ {pattern} }}"), &options).unwrap() {
            QueryResults::Solutions { rows, .. } => rows.len(),
            other => panic!("{other:?}"),
        }
    }

    fn activity(store: &Store) -> (u64, u64, u64) {
        let activity = store.entailment_activity();
        (activity.computed, activity.updated, activity.abandoned)
    }

    /// CI-L6 : la base d'un régime n'est gardée qu'une fois. Une requête qui a construit
    /// la sienne pendant qu'une autre déposait la même adopte celle du dépôt ; elle ne
    /// remplace que la base qu'elle y avait vue, et trouvée périmée.
    #[test]
    fn a_base_built_meanwhile_does_not_replace_the_one_held() {
        let regime = Entailment::RhoDf;
        let store = store(1000, 100);
        let snapshot = store.storage.snapshot();
        let cache = SnapshotCache::new(&store.inference, &store.storage, &snapshot, None);
        let held = |expected: &Arc<rusted_sparql::entailment::Base>| cache.base(regime).is_some_and(|base| Arc::ptr_eq(&base, expected));
        assert!(cache.base(regime).is_none());
        assert_eq!(members(&store, None), 1);
        let first = cache.base(regime).expect("la première requête dépose la base du régime");
        // rdfs:domain entre au dictionnaire : la base est périmée. La requête suivante en
        // construit une autre, et la dépose à la place de celle qu'elle a vue.
        insert(&store, "ex:p rdfs:domain ex:C . ex:a1 ex:p ex:b");
        assert_eq!(members(&store, None), 2);
        let second = cache.base(regime).unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        // Une requête qui n'avait rien vu au dépôt, ou une autre base que celle qu'il
        // tient maintenant : quelqu'un a déposé entre-temps, et c'est sa base qui reste.
        for seen in [None, Some(&first)] {
            let kept = cache.replace_base(regime, seen, Arc::clone(&first));
            assert!(Arc::ptr_eq(&kept, &second) && held(&second), "la base déposée entre-temps est gardée");
        }
        // Une requête qui a vu la base que le dépôt tient encore la remplace.
        let kept = cache.replace_base(regime, Some(&second), Arc::clone(&first));
        assert!(Arc::ptr_eq(&kept, &first) && held(&first));
        // Le dépôt ne juge pas de ce qu'on lui donne : la première requête qui a besoin de
        // la base — pour un graphe dont rien n'est encore déduit — trouve celle-ci
        // périmée, construit la sienne, et répond juste.
        insert(&store, "GRAPH ex:g { ex:C rdfs:subClassOf ex:D . ex:g0 rdf:type ex:C }");
        assert_eq!((members(&store, Some("g")), members(&store, None)), (1, 2));
        assert!(!held(&first));
        // Un dépôt vidé prend la base qu'on lui apporte.
        cache.evict();
        assert!(cache.base(regime).is_none());
        let kept = cache.replace_base(regime, Some(&first), Arc::clone(&second));
        assert!(Arc::ptr_eq(&kept, &second) && held(&second));
        assert_eq!(members(&store, None), 2);
    }

    #[test]
    fn the_journal_reaches_back_a_bounded_number_of_commits() {
        let store = store(1000, 3);
        assert_eq!(members(&store, None), 1);
        assert_eq!(activity(&store), (1, 0, 0));
        // Trois transactions : le journal les tient toutes, la fermeture est mise à jour.
        for round in 1..=3 {
            insert(&store, &format!("ex:a{round} rdf:type ex:C"));
        }
        assert_eq!(store.inference.lock().journal.len(), 3);
        assert_eq!(members(&store, None), 4);
        assert_eq!(activity(&store), (1, 1, 0));
        // Quatre : la plus ancienne est oubliée, et avec elle la fermeture qui en dépendait.
        for round in 4..=7 {
            insert(&store, &format!("ex:a{round} rdf:type ex:C"));
        }
        assert!(store.entailment_stats().is_empty(), "la fermeture que le journal ne peut plus mettre à jour est gardée");
        assert!(store.inference.lock().journal.is_empty(), "le journal garde des transactions pour personne");
        assert_eq!(members(&store, None), 8);
        assert_eq!(activity(&store), (2, 1, 0));
    }

    #[test]
    fn the_journal_keeps_only_what_a_closure_may_still_need() {
        let store = store(1000, 100);
        assert_eq!(members(&store, None), 1);
        // Une écriture, une requête, et ainsi de suite : la fermeture suit, et le journal
        // ne retient jamais que la dernière transaction.
        for round in 1..=6 {
            insert(&store, &format!("ex:a{round} rdf:type ex:C"));
            let cache = store.inference.lock();
            assert_eq!((cache.journal.len(), cache.journal_weight), (1, 1), "tour {round}");
            drop(cache);
            assert_eq!(members(&store, None), 1 + round);
        }
        assert_eq!(activity(&store), (1, 6, 0));
        // Sans requête, il retient tout depuis l'état de la fermeture…
        for round in 7..=9 {
            insert(&store, &format!("ex:a{round} rdf:type ex:C . ex:b{round} rdf:type ex:C"));
        }
        let cache = store.inference.lock();
        assert_eq!((cache.journal.len(), cache.journal_weight), (3, 6));
        drop(cache);
        // … et une seconde fermeture, plus récente, n'y change rien.
        insert(&store, "GRAPH ex:g { ex:C rdfs:subClassOf ex:D . ex:g0 rdf:type ex:C }");
        assert_eq!(members(&store, Some("g")), 1);
        insert(&store, "ex:a10 rdf:type ex:C");
        assert_eq!(store.inference.lock().journal.len(), 5);
        // La plus ancienne rattrape l'autre : le journal repart de la moins avancée des deux.
        assert_eq!(members(&store, None), 14);
        insert(&store, "ex:a11 rdf:type ex:C");
        let cache = store.inference.lock();
        assert_eq!((cache.journal.len(), cache.journal_weight), (2, 2));
        drop(cache);
        assert_eq!((members(&store, None), members(&store, Some("g"))), (15, 1));
        assert_eq!(activity(&store), (2, 8, 0));
    }

    #[test]
    fn a_closure_older_than_the_journal_is_computed_again() {
        let store = store(1000, 100);
        let named = |text: &str| insert(&store, &format!("GRAPH ex:g {{ {text} }}"));
        named("ex:C rdfs:subClassOf ex:D . ex:g0 rdf:type ex:C");
        assert_eq!(members(&store, None), 1);
        let default_graph = store.inference.lock().closures.keys().next().cloned().expect("fermeture du graphe par défaut");
        assert_eq!(members(&store, Some("g")), 1);
        // Une requête attardée : elle a calculé la fermeture du graphe nommé pour l'état
        // qu'elle lit, et ne l'a pas encore déposée.
        let snapshot = store.storage.snapshot();
        let late = SnapshotCache::new(&store.inference, &store.storage, &snapshot, None);
        let (key, closure) = {
            let mut cache = store.inference.lock();
            let key = cache.closures.keys().find(|key| **key != default_graph).cloned().expect("fermeture du graphe nommé");
            let Held { version: known, closure, .. } = cache.closures.remove(&key).unwrap();
            assert_eq!(known, late.version);
            (key, closure)
        };
        // Pendant ce temps le magasin avance, et la fermeture du graphe par défaut avec
        // lui : le journal ne retient que ce dont elle a encore besoin.
        named("ex:g1 rdf:type ex:C");
        assert_eq!(members(&store, None), 1);
        insert(&store, "ex:a1 rdf:type ex:C");
        assert_eq!(members(&store, None), 2);
        insert(&store, "ex:a2 rdf:type ex:C");
        let cache = store.inference.lock();
        assert_eq!((cache.journal.len(), cache.journal_start), (1, late.version + 2));
        drop(cache);
        // La requête attardée dépose enfin sa fermeture : elle vaut pour son état, que le
        // journal a quitté.
        assert!(Arc::ptr_eq(&late.insert(key.clone(), Arc::clone(&closure)), &closure));
        assert!(late.get(&key).is_some_and(|kept| Arc::ptr_eq(&kept, &closure)));
        assert!(late.earlier(&key).is_none());
        // Une requête sur l'état courant ne peut pas la mettre à jour : il y manquerait
        // ex:g1, que le journal a oublié. Elle la recalcule.
        let before = activity(&store);
        assert_eq!(members(&store, Some("g")), 2);
        assert_eq!(activity(&store), (before.0 + 1, before.1, before.2));
        // La fermeture périmée a cédé la place ; tout rentre dans l'ordre.
        named("ex:g2 rdf:type ex:C");
        assert_eq!((members(&store, Some("g")), members(&store, None)), (3, 3));
        assert_eq!(activity(&store), (before.0 + 1, before.1 + 2, before.2));
    }

    #[test]
    fn the_journal_holds_a_bounded_number_of_quads() {
        let store = store(10, 100);
        assert_eq!(members(&store, None), 1);
        // Deux transactions de quatre triplets tiennent dans le journal ; pas la troisième.
        let batch = |round: usize| (0..4).map(|i| format!("ex:b{round}x{i} rdf:type ex:C . ")).collect::<String>();
        insert(&store, &batch(1));
        insert(&store, &batch(2));
        assert_eq!(members(&store, None), 9);
        assert_eq!(activity(&store), (1, 1, 0));
        for round in 3..=5 {
            insert(&store, &batch(round));
        }
        assert_eq!(members(&store, None), 21);
        assert_eq!(activity(&store), (2, 1, 0));
        // Une transaction plus grosse que tout le journal n'y entre pas : elle n'est même
        // pas rapportée, et ce qui était gardé est abandonné.
        let large: String = (0..11).map(|i| format!("ex:c{i} rdf:type ex:C . ")).collect();
        insert(&store, &large);
        assert!(store.entailment_stats().is_empty());
        assert_eq!(members(&store, None), 32);
        assert_eq!(activity(&store), (3, 1, 0));
    }

    #[test]
    fn each_closure_is_brought_up_to_date_from_its_own_state() {
        let store = store(1000, 4);
        insert(&store, "GRAPH ex:g { ex:C rdfs:subClassOf ex:D . ex:g0 rdf:type ex:C }");
        assert_eq!(members(&store, None), 1);
        insert(&store, "ex:a1 rdf:type ex:C");
        insert(&store, "GRAPH ex:g { ex:g1 rdf:type ex:C }");
        // La fermeture du graphe nommé est calculée deux transactions après l'autre.
        assert_eq!(members(&store, Some("g")), 2);
        assert_eq!(activity(&store), (2, 0, 0));
        insert(&store, "ex:a2 rdf:type ex:C . GRAPH ex:g { ex:g2 rdf:type ex:C }");
        insert(&store, "ex:a3 rdf:type ex:C");
        // Cinq transactions depuis la première fermeture, trois depuis la seconde : le
        // journal, qui en retient quatre, ne peut plus mettre à jour que la seconde.
        insert(&store, "GRAPH ex:g { ex:g3 rdf:type ex:C }");
        let kept = store.entailment_stats();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].graphs, [GraphName::NamedNode(NamedNode::new("http://example.org/g").unwrap())]);
        assert_eq!(members(&store, Some("g")), 4);
        assert_eq!(activity(&store), (2, 1, 0));
        assert_eq!(members(&store, None), 4);
        assert_eq!(activity(&store), (3, 1, 0));
    }

    #[test]
    fn a_missed_commit_makes_everything_computed_again() {
        let store = store(1000, 100);
        assert_eq!(members(&store, None), 1);
        // Le dépôt cesse d'observer le magasin, qui est modifié à son insu, puis reprend.
        store.storage.set_commit_observer(None);
        insert(&store, "ex:a1 rdf:type ex:C");
        // Rien de périmé n'est servi : la fermeture gardée n'est pas celle de cet état,
        // et le journal n'y mène pas.
        assert_eq!(members(&store, None), 2);
        assert_eq!(activity(&store), (2, 0, 0));
        insert(&store, "ex:a2 rdf:type ex:C");
        store.storage.set_commit_observer(Some(Arc::clone(&store.inference) as Arc<dyn CommitObserver>));
        // La transaction suivante est observée, mais le journal ne mène pas à l'état
        // qu'elle quitte : ce qu'il tient est abandonné.
        insert(&store, "ex:a3 rdf:type ex:C");
        assert!(store.entailment_stats().is_empty());
        assert_eq!(members(&store, None), 4);
        assert_eq!(activity(&store), (3, 0, 0));
        // Puis tout rentre dans l'ordre.
        insert(&store, "ex:a4 rdf:type ex:C");
        assert_eq!(members(&store, None), 5);
        assert_eq!(activity(&store), (3, 1, 0));
    }

    #[test]
    fn stores_that_do_not_reason_keep_no_journal() {
        let store = store(1000, 100);
        for round in 1..=5 {
            insert(&store, &format!("ex:a{round} rdf:type ex:C"));
        }
        let cache = store.inference.lock();
        assert!(cache.journal.is_empty() && cache.closures.is_empty());
        drop(cache);
        // Le moteur de référence n'en tient jamais, et ne garde rien d'un état à l'autre.
        let options = StoreOptions { entailment_engine: EntailmentEngine::Reference, ..StoreOptions::default() };
        let reference = Store::with_options(options);
        insert(&reference, "ex:C rdfs:subClassOf ex:D . ex:a0 rdf:type ex:C");
        assert_eq!(members(&reference, None), 1);
        assert_eq!(reference.entailment_stats().len(), 1);
        insert(&reference, "ex:a1 rdf:type ex:C");
        assert!(reference.entailment_stats().is_empty());
        assert!(reference.inference.lock().journal.is_empty());
        assert_eq!(members(&reference, None), 2);
        assert_eq!(activity(&reference), (2, 0, 0));
    }

    // ----- fermetures sauvegardées -------------------------------------------------------

    /// Répertoire temporaire supprimé en fin de test.
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("rusted-store-depot-{label}-{}-{unique}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Magasin durable, en mode mémoire, du répertoire `directory`.
    fn durable_with(directory: &TempDir, options: StoreOptions) -> Store {
        Store::open_with(&directory.0, StoreOptions { sync: false, storage: Some(StorageMode::Memory), ..options }).unwrap()
    }

    fn durable(directory: &TempDir) -> Store {
        durable_with(directory, StoreOptions::default())
    }

    /// Clé de la fermeture du graphe par défaut sous le régime des essais.
    fn default_graph() -> ClosureKey {
        ClosureKey { graphs: [rusted_storage::id::NONE].into(), regime: Entailment::RhoDf }
    }

    /// Position que porte le fichier de la fermeture du graphe par défaut.
    fn saved_position(directory: &TempDir) -> Option<JournalPosition> {
        let (_, header) = saved::Reader::open(&directory.0.join(saved::file_name(&default_graph())))?;
        Some(header.position)
    }

    fn position(store: &Store) -> JournalPosition {
        store.storage.snapshot().journal().expect("magasin durable").position
    }

    fn saved_count(store: &Store) -> u64 {
        store.entailment_activity().saved
    }

    const SCHEMA: &str = "ex:C rdfs:subClassOf ex:D . ex:a0 rdf:type ex:C";

    /// Le fichier d'une fermeture dit de quelle fermeture et de quel état il s'agit, et
    /// se relit ; un seul octet altéré, où que ce soit, et il n'est plus relu.
    #[test]
    fn a_closure_file_says_what_it_holds() {
        let directory = TempDir::new("fichier");
        let store = durable(&directory);
        insert(&store, SCHEMA);
        assert_eq!(members(&store, None), 1);
        let path = directory.0.join(saved::file_name(&default_graph()));
        let bytes = std::fs::read(&path).expect("fichier de la fermeture");
        let snapshot = store.storage.snapshot();
        let cache = SnapshotCache::new(&store.inference, &store.storage, &snapshot, None);
        let options = store.inference.options(Entailment::RhoDf, &cache);
        // Lit le fichier ; rend la fermeture s'il passe tous les contrôles.
        let read = |path: &Path| -> Option<Closure> {
            let (mut reader, header) = saved::Reader::open(path)?;
            assert_eq!((header.key(), header.bytes), (default_graph(), std::fs::metadata(path).unwrap().len()));
            let closure = Closure::read(&mut reader, header.image, snapshot.dictionary(), &options, None).unwrap()?;
            (reader.verified() && header.position == position(&store)).then_some(closure)
        };
        let closure = read(&path).expect("fichier intact");
        assert_eq!(closure.stats().derived, store.entailment_stats()[0].derived);
        drop(closure);
        let damaged = directory.0.join("altéré");
        for at in 0..bytes.len() {
            let mut copy = bytes.clone();
            copy[at] ^= 0x10;
            std::fs::write(&damaged, &copy).unwrap();
            assert!(read(&damaged).is_none(), "octet {at} altéré sur {}", bytes.len());
        }
        for length in 0..bytes.len() {
            std::fs::write(&damaged, &bytes[..length]).unwrap();
            assert!(read(&damaged).is_none(), "fichier tronqué à {length} octets");
        }
        std::fs::write(&damaged, [&bytes[..], &[0u8]].concat()).unwrap();
        assert!(read(&damaged).is_none(), "octet en trop");
    }

    /// Un fichier écrit par une autre construction du logiciel n'est pas relu, quand bien
    /// même tout le reste en lui est valide : ce qu'il porte a été calculé par un autre
    /// code. L'essai fabrique ce qu'un code fautif aurait laissé — pour l'état courant du
    /// magasin, une fermeture à laquelle il manque un membre de la classe.
    #[test]
    fn a_file_from_another_build_is_set_aside() {
        let directory = TempDir::new("construction");
        let file = directory.0.join(saved::file_name(&default_graph()));
        // La fermeture d'avant le second ajout, et la position de l'état d'après.
        let (state, incomplete) = {
            let store = durable(&directory);
            insert(&store, SCHEMA);
            assert_eq!(members(&store, None), 1);
            let incomplete = Arc::clone(&store.inference.lock().closures[&default_graph()].closure);
            insert(&store, "ex:a1 rdf:type ex:C");
            assert_eq!(members(&store, None), 2);
            (position(&store), incomplete)
        };
        let reloaded = |store: &Store| store.entailment_activity().reloaded;
        // Témoin : sous l'empreinte de cette construction, ce fichier est cru — la
        // réponse est fausse. Rien d'autre en lui ne le distingue d'un fichier juste :
        // c'est le cas que l'empreinte des sources écarte, et lui seul.
        saved::write(&directory.0, &default_graph(), &state, &incomplete, false).unwrap();
        {
            let store = durable(&directory);
            assert_eq!(members(&store, None), 1, "un autre contrôle écarte désormais ce fichier : l'essai est à revoir");
            assert_eq!((activity(&store), reloaded(&store)), ((0, 0, 0), 1));
        }
        // Le même, tel qu'une autre construction l'aurait écrit : il est écarté, la
        // fermeture recalculée, et son fichier remplacé par celui de cette construction.
        saved::write_as(saved::SOURCES ^ 1, &directory.0, &default_graph(), &state, &incomplete, false).unwrap();
        let foreign = std::fs::read(&file).unwrap();
        {
            let store = durable(&directory);
            assert_eq!(members(&store, None), 2, "fichier d'une autre construction relu");
            assert_eq!((activity(&store), reloaded(&store), saved_count(&store)), ((1, 0, 0), 0, 1));
            assert_eq!(saved_position(&directory), Some(state));
            assert_ne!(std::fs::read(&file).unwrap(), foreign);
        }
        // La réouverture suivante relit ce que cette construction a écrit.
        let store = durable(&directory);
        assert_eq!(members(&store, None), 2);
        assert_eq!((activity(&store), reloaded(&store)), ((0, 0, 0), 1));
    }

    /// Un fichier écrit pour un état plus récent que celui que lit une requête attardée
    /// n'est pas pour elle : elle ne s'en sert pas, et le laisse en place — même quand
    /// la mémoire ne tient plus la fermeture, et qu'elle la calcule pour elle-même.
    #[test]
    fn a_file_from_a_later_state_is_left_alone() {
        let directory = TempDir::new("posterieur");
        let store = durable(&directory);
        insert(&store, SCHEMA);
        let earlier = store.storage.snapshot();
        insert(&store, "ex:a1 rdf:type ex:C");
        assert_eq!(members(&store, None), 2);
        assert_eq!(saved_position(&directory), Some(position(&store)));
        let path = directory.0.join(saved::file_name(&default_graph()));
        let written = std::fs::read(&path).unwrap();
        // La mémoire rend ce qu'elle tient ; une requête attardée sur l'état d'avant
        // l'écriture demande la fermeture.
        store.inference.lock().closures.clear();
        let late = SnapshotCache::new(&store.inference, &store.storage, &earlier, None);
        assert!(late.get(&default_graph()).is_none());
        assert_eq!(saved_position(&directory), Some(position(&store)), "le fichier a été touché");
        assert_eq!(store.entailment_activity().reloaded, 0);
        // Elle la calcule donc, et répond pour l'état qu'elle lit. Ce qu'elle a calculé
        // ne sert qu'à elle : le dépôt ne le garde pas, et le fichier reste celui de
        // l'état le plus récent.
        let options = QueryOptions { entailment: Some(Entailment::RhoDf), ..QueryOptions::default() };
        let query = store.prepare_query(&format!("{PREFIXES}SELECT ?x WHERE {{ ?x rdf:type ex:D }}"), &options).unwrap();
        let mut sink = CollectSink::new();
        store.evaluate_query_at(&earlier, &query, &options, &mut sink).unwrap();
        assert!(matches!(sink.into_results(), Some(QueryResults::Solutions { rows, .. }) if rows.len() == 1));
        let activity = store.entailment_activity();
        assert_eq!((activity.computed, activity.reloaded, activity.saved), (2, 0, 1), "{activity:?}");
        assert!(store.inference.lock().closures.is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), written, "le fichier a été remplacé");
        // Une requête sur l'état courant, elle, le relit.
        assert_eq!(members(&store, None), 2);
        let activity = store.entailment_activity();
        assert_eq!((activity.computed, activity.reloaded, activity.saved), (2, 1, 1), "{activity:?}");
    }

    /// Un fichier n'est réécrit que lorsqu'il est loin derrière sa fermeture : après
    /// autant d'octets de journal qu'il en pèse, 64 Kio au moins.
    #[test]
    fn a_file_is_rewritten_once_it_lags_far_behind() {
        let directory = TempDir::new("retard");
        let store = durable(&directory);
        insert(&store, SCHEMA);
        assert_eq!(members(&store, None), 1);
        let path = directory.0.join(saved::file_name(&default_graph()));
        let file_bytes = || std::fs::metadata(&path).unwrap().len();
        // Ce que le fichier porte : la position de son état, et sa taille.
        let mut file = (position(&store), file_bytes());
        assert_eq!((saved_count(&store), saved_position(&directory)), (1, Some(file.0)));
        let (mut writes, mut waits) = (1, Vec::new());
        for round in 0..100 {
            let batch: String = (0..100).map(|i| format!("ex:b{round}x{i} rdf:type ex:C . ")).collect();
            insert(&store, &batch);
            assert_eq!(members(&store, None), 1 + 100 * (round + 1));
            let lag = position(&store).offset - file.0.offset;
            if lag >= saved::rewrite_after(file.1) {
                writes += 1;
                waits.push(lag);
                file = (position(&store), file_bytes());
            }
            assert_eq!((saved_count(&store), saved_position(&directory)), (writes, Some(file.0)), "tour {round}, retard de {lag} octets");
        }
        // Cent écritures et autant de requêtes, pour une poignée de sauvegardes : les
        // premières tous les 64 Kio de journal, les suivantes de plus en plus espacées, à
        // mesure que le fichier grossit.
        assert!((5..=7).contains(&writes), "{writes} écritures de fichier : {waits:?}");
        assert!(waits[0] >= 64 << 10 && waits[0] < 80 << 10, "{waits:?}");
        assert!(waits.windows(2).all(|pair| pair[0] <= pair[1]), "{waits:?}");
        assert!(waits[waits.len() - 1] > 2 * waits[0] && file.1 > 128 << 10, "{waits:?}, fichier de {} octets", file.1);
        assert_eq!(activity(&store), (1, 100, 0));
    }

    /// Un point de contrôle périme les fichiers : les fermetures que le dépôt tient sont
    /// aussitôt portées à l'état courant et réécrites — au point de contrôle demandé
    /// comme à celui qu'une validation déclenche d'elle-même.
    #[test]
    fn checkpoints_rewrite_the_files_they_overtake() {
        let directory = TempDir::new("controle");
        let store = durable_with(&directory, StoreOptions { checkpoint_wal_bytes: 2000, ..StoreOptions::default() });
        insert(&store, SCHEMA);
        assert_eq!(members(&store, None), 1);
        assert_eq!(saved_count(&store), 1);
        // Demandé : le journal repart d'un fichier neuf, et le fichier de la fermeture suit.
        let before = position(&store);
        assert!(store.checkpoint().unwrap());
        let after = position(&store);
        assert_eq!(after.file, before.file + 1);
        assert_eq!((saved_count(&store), saved_position(&directory)), (2, Some(after)));
        // Déclenché par une validation, quand le journal a assez grossi : la fermeture
        // datait de quelques écritures, elle est mise à jour d'abord.
        let mut round = 0;
        while position(&store).file == after.file {
            round += 1;
            insert(&store, &format!("ex:a{round} rdf:type ex:C"));
            assert!(round < 100, "aucun point de contrôle après cent écritures");
        }
        assert!(round > 3, "point de contrôle dès l'écriture {round}");
        assert_eq!((saved_count(&store), saved_position(&directory)), (3, Some(position(&store))));
        let stats = store.entailment_stats();
        assert!(stats.len() == 1 && stats[0].current && stats[0].updates == 1, "{stats:?}");
        assert_eq!(activity(&store), (1, 1, 0));
        assert_eq!(members(&store, None), 1 + round);
        assert_eq!(activity(&store), (1, 1, 0));

        // Une fermeture que la mise à jour ne sait pas porter à l'état courant — le graphe
        // a été vidé d'un bloc — perd son fichier : il ne désignerait plus rien.
        store.update("CLEAR DEFAULT").unwrap();
        assert!(store.checkpoint().unwrap());
        assert_eq!((saved_count(&store), saved_position(&directory)), (3, None));
        assert!(store.entailment_stats().is_empty());
        // La requête suivante la recalcule, et la sauvegarde à nouveau.
        assert_eq!(members(&store, None), 0);
        assert_eq!((saved_count(&store), saved_position(&directory)), (4, Some(position(&store))));
    }

    /// En mode disque, une validation qui écrit tous les niveaux volatils dans les
    /// fichiers d'index tronque le journal du magasin : c'est un point de contrôle, et
    /// les fichiers des fermetures le suivent dans la foulée, sans attendre de requête.
    /// Un arrêt à cet instant ne fait donc rien recalculer.
    #[test]
    fn commits_that_truncate_the_journal_rewrite_the_files_on_disk_too() {
        let directory = TempDir::new("troncature");
        // Sous ces réglages d'essai, chaque validation ou presque écrit les niveaux volatils.
        let open = || {
            let storage = rusted_storage::open_on_disk(&directory.0, &DiskOptions::tiny()).unwrap();
            Store::from_storage(storage, StoreOptions::default())
        };
        let store = open();
        insert(&store, SCHEMA);
        assert_eq!(members(&store, None), 1);
        assert_eq!((saved_count(&store), saved_position(&directory)), (1, Some(position(&store))));
        // Vrai si le journal du magasin mène encore de la position `from` à l'état courant.
        let reaches = |store: &Store, from: &JournalPosition| {
            let state = store.storage.snapshot().journal().unwrap();
            matches!(store.storage.journal_changes(from, &state, usize::MAX), JournalChanges::Changes(_))
        };
        let (mut truncations, mut waits) = (0, 0);
        for round in 1..=20 {
            let file = saved_position(&directory).expect("fichier de la fermeture");
            insert(&store, &format!("ex:a{round} rdf:type ex:C"));
            let state = store.storage.snapshot().journal().unwrap();
            let stats = store.entailment_stats();
            if state.covers(&file) {
                // Le journal mène encore du fichier à l'état courant : rien n'est fait
                // avant la requête suivante.
                waits += 1;
                assert!(!stats[0].current, "tour {round} : {stats:?}");
                assert_eq!(saved_position(&directory), Some(file), "tour {round}");
            } else {
                // La fermeture a été portée à l'état courant et réécrite par la validation.
                truncations += 1;
                assert!(stats[0].current, "tour {round} : {stats:?}");
                assert_eq!(saved_position(&directory), Some(state.position), "tour {round}");
            }
            // Avant comme après la requête, le fichier vaut pour un état d'où le journal
            // mène à l'état courant.
            assert!(reaches(&store, &saved_position(&directory).unwrap()), "tour {round}");
            assert_eq!(members(&store, None), 1 + round);
            assert!(reaches(&store, &saved_position(&directory).unwrap()), "tour {round}");
        }
        assert!(truncations >= 5 && waits >= 1, "{truncations} troncatures et {waits} attentes en vingt écritures");
        assert_eq!(activity(&store), (1, 20, 0));
        // Une dernière écriture qui tronque le journal ; puis l'arrêt, sans requête.
        let mut round = 20;
        loop {
            round += 1;
            let file = saved_position(&directory).unwrap();
            insert(&store, &format!("ex:a{round} rdf:type ex:C"));
            if !store.storage.snapshot().journal().unwrap().covers(&file) {
                break;
            }
            assert!(round < 40, "aucune troncature en vingt écritures");
        }
        drop(store);
        let store = open();
        assert_eq!(members(&store, None), 1 + round);
        let activity = store.entailment_activity();
        assert_eq!((activity.computed, activity.reloaded), (0, 1), "{activity:?}");
    }

    /// Noms des membres de la classe ex:D dans le graphe par défaut, triés.
    fn member_names(store: &Store) -> Vec<String> {
        let options = QueryOptions { entailment: Some(Entailment::RhoDf), ..QueryOptions::default() };
        let query = format!("{PREFIXES}SELECT ?x WHERE {{ ?x rdf:type ex:D }}");
        let mut names: Vec<String> = match store.query_with(&query, &options).unwrap() {
            QueryResults::Solutions { rows, .. } => rows.iter().map(|row| format!("{:?}", row[0])).collect(),
            other => panic!("{other:?}"),
        };
        names.sort();
        names
    }

    /// Mode disque : un arrêt brutal à n'importe quelle étape d'une validation laisse un
    /// fichier de fermeture que la réouverture relit à bon escient ou écarte — que la
    /// transaction interrompue ait survécu ou non, qu'elle ait tronqué le journal ou non.
    #[test]
    fn a_crash_during_a_commit_leaves_files_that_are_reloaded_or_set_aside() {
        use rusted_storage::Tuning;
        use rusted_storage::disk::store::{Step, open_with_probe};
        let tiny = DiskOptions::tiny();
        // Réglages d'essai, où presque chaque validation écrit les niveaux volatils dans
        // les fichiers d'index ; les mêmes, où les petites transactions sont
        // journalisées ; ceux de l'exécutable, où celles-ci ne font que s'ajouter au journal.
        let journaled = DiskOptions { tuning: Some(Tuning { pending_limit: 64, log_limit: 64, level_base: 8, ..tiny.tuning.unwrap() }), ..tiny.clone() };
        let standard = DiskOptions { memory: rusted_storage::MIN_MEMORY, sync: false, ..DiskOptions::default() };
        // Cas rencontrés : transaction perdue ; fichier relu tel quel, relu puis rattrapé
        // par le journal, écarté.
        let (mut lost, mut as_is, mut caught_up, mut set_aside) = (0, 0, 0, 0);
        for (label, options) in [("essai", &tiny), ("journalisé", &journaled), ("ordinaire", &standard)] {
            for step in [Step::Flushed, Step::Journaled, Step::ManifestReady, Step::ManifestInstalled, Step::Done] {
                for size in [1, 12] {
                    let context = format!("réglages « {label} », étape {step:?}, {size} ajout(s)");
                    let directory = TempDir::new("etape");
                    let (storage, probe) = open_with_probe(&directory.0, options).unwrap();
                    let store = Store::from_storage(storage, StoreOptions::default());
                    insert(&store, SCHEMA);
                    for round in 1..=4 {
                        insert(&store, &format!("ex:a{round} rdf:type ex:C"));
                    }
                    let before = member_names(&store);
                    assert_eq!(before.len(), 5);
                    let file = saved_position(&directory).expect("fichier de la fermeture");
                    // La transaction interrompue : un retrait et `size` ajouts. Le répertoire
                    // est copié tel qu'il est à l'étape `step` de sa validation.
                    let copy = TempDir::new("etape-copie");
                    probe.copy_at(step, &copy.0);
                    let added: String = (0..size).map(|i| format!("ex:b{i} rdf:type ex:C . ")).collect();
                    store.update(&format!("{PREFIXES}DELETE DATA {{ ex:a1 rdf:type ex:C }} ; INSERT DATA {{ {added} }}")).unwrap();
                    let after = member_names(&store);
                    assert_eq!(after.len(), 4 + size, "{context}");
                    if probe.is_pending() {
                        // Une transaction que le journal porte n'écrit pas de manifeste, et
                        // réciproquement.
                        continue;
                    }
                    let reopen = |engine| {
                        let storage = rusted_storage::open_on_disk(&copy.0, options).unwrap();
                        Store::from_storage(storage, StoreOptions { entailment_engine: engine, ..StoreOptions::default() })
                    };
                    // Ce que la copie contient, d'après le moteur de référence, qui ne lit
                    // pas les fichiers : tout de la transaction, ou rien.
                    let reference = reopen(EntailmentEngine::Reference);
                    let expected = member_names(&reference);
                    assert_eq!(reference.entailment_activity().reloaded, 0);
                    drop(reference);
                    let durable = expected == after;
                    assert!(durable || expected == before, "{context} : {expected:?}");
                    match step {
                        Step::Flushed | Step::ManifestReady => assert!(!durable, "{context}"),
                        Step::Journaled | Step::ManifestInstalled | Step::Done => assert!(durable, "{context}"),
                    }
                    let reopened = reopen(EntailmentEngine::Incremental);
                    let state = reopened.storage.snapshot().journal().unwrap();
                    assert_eq!(member_names(&reopened), expected, "{context}");
                    let activity = reopened.entailment_activity();
                    let outcome = (activity.computed, activity.reloaded);
                    if state.covers(&file) {
                        // Le journal mène du fichier à l'état retrouvé : la fermeture est
                        // relue, et rattrapée de la transaction si elle a survécu.
                        assert_eq!(outcome, (0, 1), "{context} : fichier {file:?}, état {state:?}");
                        assert_eq!(state.position != file, durable, "{context}");
                        if durable { caught_up += 1 } else { as_is += 1 }
                    } else {
                        // La transaction a tronqué le journal, et l'arrêt a précédé la
                        // réécriture du fichier : il est écarté, la fermeture recalculée.
                        assert_eq!(outcome, (1, 0), "{context} : fichier {file:?}, état {state:?}");
                        assert!(durable, "{context}");
                        set_aside += 1;
                    }
                    lost += usize::from(!durable);
                    // Le fichier que la réouverture laisse vaut pour l'état retrouvé, ou
                    // pour un état d'où le journal y mène.
                    let left = saved_position(&copy).expect("fichier de la fermeture");
                    assert!(state.covers(&left), "{context} : fichier {left:?}, état {state:?}");
                }
            }
        }
        assert!(lost >= 6 && as_is >= 6 && caught_up >= 6 && set_aside >= 4, "{lost} {as_is} {caught_up} {set_aside}");
    }

    /// Après trois écritures de fichier manquées d'affilée, le dépôt cesse d'essayer ;
    /// les requêtes n'en savent rien.
    #[test]
    fn saving_stops_after_repeated_failures() {
        let directory = TempDir::new("echecs");
        let store = durable(&directory);
        insert(&store, SCHEMA);
        // Un répertoire occupe le nom sous lequel le fichier s'écrit d'abord.
        let file = saved::file_name(&default_graph());
        let obstacle = directory.0.join(file.replace(".bin", ".tmp"));
        std::fs::create_dir(&obstacle).unwrap();
        for round in 1..=5 {
            assert_eq!(members(&store, None), round);
            assert_eq!(store.inference.save_failures.load(Ordering::Relaxed), (round as u32).min(SAVE_ATTEMPTS));
            insert(&store, &format!("ex:a{round} rdf:type ex:C"));
        }
        assert!(!store.inference.saves() && store.inference.uses_files());
        std::fs::remove_dir(&obstacle).unwrap();
        assert_eq!(members(&store, None), 6);
        assert_eq!((saved_count(&store), saved_position(&directory)), (0, None));
        assert_eq!(activity(&store), (1, 5, 0));
        // Un point de contrôle n'y change rien.
        assert!(store.checkpoint().unwrap());
        assert_eq!((saved_count(&store), saved_position(&directory)), (0, None));
    }

    /// Mode disque : une fermeture calculée pendant qu'une lecture échoue est
    /// incomplète. Le magasin refuse alors tout jusqu'à sa réouverture ; un fichier
    /// écrit à ce moment-là y survivrait, et la réouverture le croirait. Il n'est donc
    /// pas écrit : la lecture rétablie, le magasin rouvert rend ce que rend un magasin
    /// intact.
    #[test]
    fn closures_computed_from_failed_reads_are_not_saved() {
        const MEMBERS: usize = 20_000;
        let directory = TempDir::new("lecture");
        let options = || StoreOptions { sync: false, storage: Some(StorageMode::Disk), ..StoreOptions::default() };
        // Nombre de membres déduits de la classe ex:D, ou l'erreur de la requête.
        let members = |store: &Store| {
            let query = format!("{PREFIXES}SELECT ?x WHERE {{ ?x rdf:type ex:D }}");
            let options = QueryOptions { entailment: Some(Entailment::RhoDf), ..QueryOptions::default() };
            match store.query_with(&query, &options) {
                Ok(QueryResults::Solutions { rows, .. }) => Ok(rows.len()),
                Ok(other) => panic!("{other:?}"),
                Err(error) => Err(error),
            }
        };
        let file = directory.0.join(saved::file_name(&default_graph()));
        {
            let store = Store::open_with(&directory.0, options()).unwrap();
            let (rdf, rdfs) = ("http://www.w3.org/1999/02/22-rdf-syntax-ns#", "http://www.w3.org/2000/01/rdf-schema#");
            let mut data = format!("<http://example.org/C> <{rdfs}subClassOf> <http://example.org/D> .\n");
            for member in 0..MEMBERS {
                data.push_str(&format!("<http://example.org/a{member}> <{rdf}type> <http://example.org/C> .\n"));
            }
            store.load_str(&data, RdfFormat::NTriples, &LoadOptions::default()).unwrap();
            store.optimize().unwrap();
        }
        assert!(!file.exists());
        // Un octet altéré dans le premier bloc de données de chaque fichier d'index.
        let mut intact = Vec::new();
        for entry in std::fs::read_dir(&directory.0).unwrap() {
            let path = entry.unwrap().path();
            let bytes = std::fs::read(&path).unwrap();
            if path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("run-")) && bytes.len() > 4096 {
                let mut damaged = bytes.clone();
                damaged[40] ^= 0x10;
                std::fs::write(&path, damaged).unwrap();
                intact.push((path, bytes));
            }
        }
        assert!(intact.len() >= 3, "{} fichiers altérés", intact.len());
        {
            // Le calcul lit le graphe : la lecture échoue, et la requête avec elle.
            let store = Store::open_with(&directory.0, options()).unwrap();
            let error = members(&store).expect_err("lecture refusée");
            assert!(matches!(error, Error::Storage(StorageError::Corrupted(_))), "{error:?}");
            assert!(store.health().is_err());
            assert_eq!((saved_count(&store), file.exists()), (0, false), "fermeture incomplète sauvegardée");
            // La requête suivante, un point de contrôle : rien n'est écrit non plus.
            assert!(members(&store).is_err());
            let _ = store.checkpoint();
            assert_eq!((saved_count(&store), file.exists()), (0, false), "fermeture incomplète sauvegardée");
        }
        // La lecture rétablie, le magasin rouvert calcule, répond juste, et sauvegarde.
        for (path, bytes) in &intact {
            std::fs::write(path, bytes).unwrap();
        }
        let store = Store::open_with(&directory.0, options()).unwrap();
        assert_eq!(members(&store).unwrap(), MEMBERS);
        store.health().unwrap();
        assert_eq!((saved_count(&store), file.exists()), (1, true));
        assert_eq!(activity(&store), (1, 0, 0));
    }

    /// Mode disque : une lecture échoue pendant que le dépôt tient une fermeture, ou
    /// juste avant qu'il n'en relise une. Tout ce qu'il en ferait désormais — la mettre à
    /// jour, la réécrire parce que son fichier est loin derrière, la porter à travers un
    /// point de contrôle — partirait d'un parcours peut-être tronqué. Les réponses sont
    /// refusées, et plus aucun fichier de fermeture n'est écrit, par aucun chemin : le
    /// magasin rouvert relit celui d'avant la défaillance, et répond juste.
    #[test]
    fn nothing_is_saved_once_a_read_has_failed() {
        const BATCH: usize = 3000;
        let directory = TempDir::new("defaillance");
        let options = || StoreOptions { sync: false, storage: Some(StorageMode::Disk), ..StoreOptions::default() };
        let file = directory.0.join(saved::file_name(&default_graph()));
        let rhodf = || QueryOptions { entailment: Some(Entailment::RhoDf), ..QueryOptions::default() };
        // Nombre de membres déduits de la classe ex:D, ou l'erreur de la requête.
        let members = |store: &Store| match store.query_with(&format!("{PREFIXES}SELECT ?x WHERE {{ ?x rdf:type ex:D }}"), &rhodf()) {
            Ok(QueryResults::Solutions { rows, .. }) => Ok(rows.len()),
            Ok(other) => panic!("{other:?}"),
            Err(error) => Err(error),
        };
        // Une transaction assez grosse pour que le fichier soit à réécrire : elle met au
        // journal plus d'octets qu'il n'en faut (`saved::rewrite_after`).
        let batch = |store: &Store, from: usize| {
            let rdf = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
            let data: String = (from..from + BATCH).map(|member| format!("<http://example.org/b{member}> <{rdf}type> <http://example.org/C> .\n")).collect();
            store.load_str(&data, RdfFormat::NTriples, &LoadOptions::default()).unwrap();
        };
        let fail = |store: &Store| {
            store.storage.disk_context().expect("mode disque").fail(&StorageError::Corrupted("lecture en échec (essai)".into()));
            assert!(store.health().is_err());
        };
        let refused = |outcome: Result<usize, Error>| {
            let error = outcome.expect_err("réponse refusée");
            assert!(matches!(error, Error::Storage(StorageError::Corrupted(_))), "{error:?}");
        };
        let reloaded = |store: &Store| store.entailment_activity().reloaded;

        // La fermeture est tenue, et la lecture échoue avant sa mise à jour.
        let before = {
            let store = Store::open_with(&directory.0, options()).unwrap();
            insert(&store, SCHEMA);
            assert_eq!(members(&store).unwrap(), 1);
            assert_eq!(saved_count(&store), 1);
            // Témoin : sans défaillance, la mise à jour qui suit une grosse transaction
            // réécrit le fichier.
            batch(&store, 0);
            assert_eq!(members(&store).unwrap(), 1 + BATCH);
            assert_eq!((activity(&store), saved_count(&store)), ((1, 1, 0), 2), "témoin : fichier loin derrière, réécrit");
            let before = std::fs::read(&file).unwrap();
            batch(&store, BATCH);
            fail(&store);
            refused(members(&store));
            // La fermeture a été mise à jour en mémoire, où elle ne sert plus à personne.
            assert_eq!((activity(&store), saved_count(&store)), ((1, 2, 0), 2), "fermeture sauvegardée après une lecture en échec");
            assert_eq!(std::fs::read(&file).unwrap(), before, "fichier réécrit après une lecture en échec");
            // Une mise à jour sous inférence est refusée, elle aussi.
            let update = format!("{PREFIXES}INSERT {{ ?x ex:seen ex:D }} WHERE {{ ?x rdf:type ex:D }}");
            assert!(store.update_with(&update, &UpdateOptions { entailment: Some(Entailment::RhoDf), ..UpdateOptions::default() }).is_err());
            before
        };
        // La fermeture n'est pas tenue : la lecture échoue avant qu'elle ne soit relue,
        // puis mise à jour de ce que le journal rapporte.
        {
            let store = Store::open_with(&directory.0, options()).unwrap();
            fail(&store);
            refused(members(&store));
            assert_eq!((reloaded(&store), activity(&store), saved_count(&store)), (1, (0, 1, 0), 0), "fermeture relue, puis sauvegardée après une lecture en échec");
            assert_eq!(std::fs::read(&file).unwrap(), before, "fichier réécrit après une lecture en échec");
        }
        // Un point de contrôle, un compactage, une relecture demandée : le fichier reste
        // ce qu'il était, ou disparaît — il n'est jamais réécrit.
        {
            let store = Store::open_with(&directory.0, options()).unwrap();
            fail(&store);
            let _ = store.checkpoint();
            let _ = store.optimize();
            store.reload_entailments();
            refused(members(&store));
            assert_eq!(saved_count(&store), 0, "fermeture sauvegardée après une lecture en échec");
            assert!(std::fs::read(&file).map_or(true, |bytes| bytes == before), "fichier réécrit après une lecture en échec");
        }
        // Rouvert, le magasin répond juste : rien de ce qui a suivi la défaillance n'a
        // été validé ni gardé.
        let store = Store::open_with(&directory.0, options()).unwrap();
        assert_eq!(members(&store).unwrap(), 1 + 2 * BATCH);
        let seen = store.query(&format!("{PREFIXES}SELECT ?x WHERE {{ ?x ex:seen ?y }}")).unwrap();
        assert!(matches!(seen, QueryResults::Solutions { ref rows, .. } if rows.is_empty()), "{seen:?}");
        store.health().unwrap();
        // Sain, il sauvegarde de nouveau.
        assert_eq!(saved_count(&store), 1);
    }
}
