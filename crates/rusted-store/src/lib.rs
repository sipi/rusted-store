//! # rusted-store
//!
//! Magasin de quads **RDF 1.2** interrogeable en **SPARQL 1.2**, en mémoire ou durable
//! sur disque.
//!
//! Un magasin durable a l'un de deux modes de stockage, fixé à la création de son
//! répertoire (voir [`StorageMode`]) : **mémoire** — tout le jeu de données en mémoire,
//! le disque ne portant qu'un journal et des points de contrôle — ou **disque** — les
//! données dans des fichiers lus à la demande, la mémoire du stockage étant bornée par
//! un budget.
//!
//! ```
//! use rusted_store::{QueryResults, RdfFormat, Store};
//!
//! let store = Store::new();
//! store.load_str("<http://example.org/a> <http://example.org/p> \"x\"@fr .", RdfFormat::Turtle, &Default::default())?;
//! store.update("INSERT DATA { <http://example.org/b> <http://example.org/p> 42 }")?;
//! match store.query("SELECT ?s WHERE { ?s <http://example.org/p> ?o } ORDER BY ?s")? {
//!     QueryResults::Solutions { rows, .. } => assert_eq!(rows.len(), 2),
//!     _ => unreachable!(),
//! }
//! # Ok::<(), rusted_store::Error>(())
//! ```
//!
//! ## Inférence
//!
//! Sur option, une requête trouve aussi les triplets qui découlent du graphe selon RDFS
//! (voir [`Entailment`] et `docs/inference/`) ; ils ne sont jamais stockés.
//!
//! ```
//! use rusted_store::{Entailment, QueryOptions, QueryResults, RdfFormat, Store};
//!
//! let store = Store::new();
//! let data = "@prefix : <http://example.org/> . @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
//!     :Article rdfs:subClassOf :Publication . :livre a :Article .";
//! store.load_str(data, RdfFormat::Turtle, &Default::default())?;
//! let query = "ASK { <http://example.org/livre> a <http://example.org/Publication> }";
//! assert_eq!(store.query(query)?, QueryResults::Boolean(false));
//! let rdfs = QueryOptions { entailment: Some(Entailment::Rdfs), ..Default::default() };
//! assert_eq!(store.query_with(query, &rdfs)?, QueryResults::Boolean(true));
//! # Ok::<(), rusted_store::Error>(())
//! ```
//!
//! Un [`Store`] se clone à coût constant et se partage entre fils d'exécution. Les
//! lectures (requêtes, exports) travaillent sur un instantané et ne bloquent jamais ;
//! les écritures (chargements, mises à jour) sont atomiques et se succèdent une à une.

#![forbid(unsafe_code)]

mod loader;
pub mod remote;

pub use rusted_io::{RdfFormat, SyntaxError};
pub use rusted_model::{BlankNode, Direction, GraphName, Literal, NamedNode, Quad, Subject, Term, Triple};
pub use rusted_sparql::{
    EvalError, QueryParseError, Query, QueryDataset, QueryForm, QueryResults, ResultSink, ResultsFormat, Update,
    parse_query, parse_query_within, parse_update, parse_update_within,
};
pub use rusted_sparql::algebra::UpdateOperation;
pub use rusted_sparql::{Activity as EntailmentActivity, Entailment, EntailmentEngine, OnInconsistent};
/// Inférence entre graphes, hors du magasin : régimes, types de données reconnus,
/// test « un graphe en entraîne un autre » ([`inference::entails`]).
pub use rusted_inference as inference;
pub use rusted_storage::{CacheStats, DiskStats, IoStats, StorageError};

use rusted_io::serializer::QuadWriter;
use rusted_sparql::{
    Budget, Closure, ClosureCache, ClosureKey, CollectSink, Earlier, EntailmentOptions, GraphResultsWriter, ResultsWriter,
};
use rusted_storage::{
    BlankNodeMap, Change, CommitObserver, DiskOptions, GraphSelector, Id, PersistOptions, Snapshot, Storage, TermDict,
};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Erreur d'une opération sur le magasin.
#[derive(Debug)]
pub enum Error {
    /// Document RDF ou texte SPARQL invalide (ligne, colonne, message).
    Syntax(SyntaxError),
    /// Échec de l'évaluation d'une requête ou d'une mise à jour.
    Evaluation(EvalError),
    /// Échec du moteur de stockage (fichiers de données).
    Storage(StorageError),
    /// Erreur d'entrée-sortie.
    Io(io::Error),
    /// Format inconnu ou non pris en charge pour l'opération demandée.
    UnsupportedFormat(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Syntax(e) => write!(f, "erreur de syntaxe : {e}"),
            Error::Evaluation(e) => e.fmt(f),
            Error::Storage(e) => e.fmt(f),
            Error::Io(e) => write!(f, "erreur d'entrée-sortie : {e}"),
            Error::UnsupportedFormat(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Syntax(e) => Some(e),
            Error::Evaluation(e) => Some(e),
            Error::Storage(e) => Some(e),
            Error::Io(e) => Some(e),
            Error::UnsupportedFormat(_) => None,
        }
    }
}

impl From<SyntaxError> for Error {
    fn from(e: SyntaxError) -> Self {
        Error::Syntax(e)
    }
}

impl From<rusted_io::ParseError> for Error {
    fn from(e: rusted_io::ParseError) -> Self {
        match e {
            rusted_io::ParseError::Syntax(e) => Error::Syntax(e),
            rusted_io::ParseError::Io(e) => Error::Io(e),
        }
    }
}

impl From<QueryParseError> for Error {
    fn from(e: QueryParseError) -> Self {
        match e {
            QueryParseError::Syntax(e) => Error::Syntax(e),
            // L'analyse et l'évaluation partagent le même plafond : même erreur.
            QueryParseError::MemoryLimit => Error::Evaluation(EvalError::MemoryLimit),
        }
    }
}

impl From<EvalError> for Error {
    fn from(e: EvalError) -> Self {
        match e {
            EvalError::Syntax(e) => Error::Syntax(e),
            EvalError::Io(e) => Error::Io(e),
            other => Error::Evaluation(other),
        }
    }
}

impl From<StorageError> for Error {
    fn from(e: StorageError) -> Self {
        Error::Storage(e)
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// Mode de stockage d'un magasin durable. Il est fixé à la création du répertoire de
/// données ; passer de l'un à l'autre se fait par export puis chargement dans un
/// répertoire neuf.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageMode {
    /// Tout le jeu de données en mémoire : le disque porte le journal des
    /// transactions et des points de contrôle, relus en entier à l'ouverture. Le plus
    /// rapide, pour des données qui tiennent en mémoire.
    Memory,
    /// Les données dans des fichiers lus à la demande, la mémoire du stockage étant
    /// bornée par un budget ([`StoreOptions::storage_memory`]). Pour des données plus
    /// grandes que la mémoire ; l'ouverture ne dépend pas de leur volume.
    Disk,
}

impl StorageMode {
    /// Nom du mode, tel que la ligne de commande l'attend.
    pub fn name(self) -> &'static str {
        match self {
            StorageMode::Memory => "memory",
            StorageMode::Disk => "disk",
        }
    }

    /// Mode désigné par `name` (`memory` ou `disk`).
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "memory" => Some(StorageMode::Memory),
            "disk" => Some(StorageMode::Disk),
            _ => None,
        }
    }
}

/// Budget mémoire par défaut du stockage en mode disque, en octets.
pub const DEFAULT_STORAGE_MEMORY: u64 = rusted_storage::DEFAULT_MEMORY;
/// Plus petit budget mémoire accepté en mode disque, en octets.
pub const MIN_STORAGE_MEMORY: u64 = rusted_storage::MIN_MEMORY;

/// Réglages d'un magasin, fixés à sa création.
#[derive(Debug, Clone)]
pub struct StoreOptions {
    /// Magasin persistant : synchronise le journal (`fsync`) à chaque transaction.
    /// Désactivé, une panne du système peut perdre les dernières transactions
    /// acquittées ; un arrêt brutal du seul processus n'en perd aucune.
    pub sync: bool,
    /// Magasin persistant : taille du journal déclenchant un point de contrôle.
    pub checkpoint_wal_bytes: u64,
    /// Durée maximale d'évaluation d'une requête ou d'une clause `WHERE`, sauf
    /// indication contraire de l'appel.
    pub timeout: Option<Duration>,
    /// Plafond, en octets, de la mémoire de travail d'une requête ou d'une mise à
    /// jour, sauf indication contraire de l'appel (voir
    /// [`QueryOptions::memory_limit`]). Sans effet sur les chargements
    /// ([`Store::load_read`] et ses variantes), dont la mémoire dépend du document.
    pub memory_limit: Option<u64>,
    /// Autorise `LOAD <file://…>`.
    pub allow_file_load: bool,
    /// Autorise `SERVICE <http://…>` et `LOAD <http://…>`.
    pub allow_network: bool,
    /// Magasin persistant : mode de stockage. `None` : celui du répertoire s'il
    /// contient déjà un magasin, sinon [`StorageMode::Memory`]. Un mode qui n'est pas
    /// celui du répertoire est refusé à l'ouverture.
    pub storage: Option<StorageMode>,
    /// Mode disque : budget mémoire du stockage, en octets — cache de blocs, niveaux
    /// d'index récents, tampons des fusions. Au moins [`MIN_STORAGE_MEMORY`] ; il peut
    /// changer d'une ouverture à l'autre. La mémoire de travail des requêtes
    /// ([`StoreOptions::memory_limit`]) n'en fait pas partie.
    pub storage_memory: u64,
    /// Régime d'inférence des requêtes et des clauses `WHERE` des mises à jour, sauf
    /// indication contraire de l'appel. Par défaut [`Entailment::Simple`] : aucune
    /// inférence.
    ///
    /// Sous un autre régime, la recherche d'un motif de triplet rend aussi les
    /// triplets que le graphe actif entraîne. Ils ne sont jamais stockés : ils sont
    /// calculés à la première requête qui les demande, gardés en mémoire, puis tenus à
    /// jour au fil des modifications ([`StoreOptions::entailment_engine`]). Voir
    /// `docs/inference/`.
    pub entailment: Entailment,
    /// Plafond, en octets, de la mémoire des triplets déduits, toutes requêtes
    /// confondues. Au-delà, la requête échoue avec [`EvalError::EntailmentMemory`].
    pub entailment_memory: u64,
    /// Conduite face à un graphe incohérent sous le régime d'inférence : refuser la
    /// requête (par défaut), ou répondre quand même.
    pub entailment_inconsistent: OnInconsistent,
    /// Façon de calculer les triplets déduits et de les tenir à jour. Par défaut
    /// [`EntailmentEngine::Incremental`] : après une modification, ils sont mis à jour à
    /// partir de ce qu'elle a changé. [`EntailmentEngine::Reference`] les recalcule de
    /// zéro après chaque modification, par l'algorithme le plus simple : les réponses
    /// sont les mêmes, et c'est à lui que l'autre est comparé.
    pub entailment_engine: EntailmentEngine,
}

/// Plafond par défaut de la mémoire des triplets déduits : 1 Gio.
pub const DEFAULT_ENTAILMENT_MEMORY: u64 = 1 << 30;

impl Default for StoreOptions {
    fn default() -> Self {
        let persist = PersistOptions::default();
        Self {
            sync: persist.sync,
            checkpoint_wal_bytes: persist.checkpoint_wal_bytes,
            timeout: None,
            memory_limit: None,
            allow_file_load: false,
            allow_network: false,
            storage: None,
            storage_memory: DEFAULT_STORAGE_MEMORY,
            entailment: Entailment::Simple,
            entailment_memory: DEFAULT_ENTAILMENT_MEMORY,
            entailment_inconsistent: OnInconsistent::Refuse,
            entailment_engine: EntailmentEngine::Incremental,
        }
    }
}

/// Paramètres d'un chargement de document.
#[derive(Debug, Clone, Default)]
pub struct LoadOptions {
    /// IRI de base des références relatives (Turtle, TriG, RDF/XML).
    pub base_iri: Option<String>,
    /// Graphe recevant les triplets que le document place dans son graphe par défaut.
    pub graph: Option<GraphName>,
}

/// Bilan d'un chargement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadReport {
    /// Quads lus dans le document.
    pub read: u64,
    /// Quads qui n'étaient pas déjà dans le magasin.
    pub added: u64,
}

/// Paramètres d'une requête.
#[derive(Debug, Clone, Default)]
pub struct QueryOptions {
    /// IRI de base du texte de la requête.
    pub base_iri: Option<String>,
    /// Durée maximale d'évaluation (à défaut, celle du magasin).
    pub timeout: Option<Duration>,
    /// Plafond, en octets, de la mémoire de travail de la requête (à défaut, celui du
    /// magasin ; sans plafond, la mémoire n'est pas bornée).
    ///
    /// Sont comptés, par estimation :
    /// - la requête elle-même (texte, unités lexicales, arbre, IRI développées, pile
    ///   du fil qui l'évalue quand il en faut un) et les structures de sa
    ///   planification ;
    /// - les résultats intermédiaires que l'évaluation conserve : tables de jointure,
    ///   lignes à trier, lignes et valeurs distinctes, groupes, nœuds visités par les
    ///   chemins, graphes construits ;
    /// - les termes calculés par la requête, qui vivent jusqu'à sa fin ;
    /// - la réponse d'un appel `SERVICE` : son texte, puis ses solutions décodées ;
    /// - les résultats que [`Store::query`] rend en mémoire (ceux qu'un [`ResultSink`]
    ///   déclare conserver).
    ///
    /// Au-delà, la requête échoue avec [`EvalError::MemoryLimit`] — dès l'analyse si
    /// son texte ou son arbre n'y tiennent pas ([`Store::prepare_query`]). Ne sont
    /// comptés ni le magasin, ni les nœuds du plan, ni les tampons de sortie.
    ///
    /// Un plafond est indispensable pour évaluer des requêtes d'origine non
    /// maîtrisée : sans lui, une requête de quelques lignes peut demander plus de
    /// mémoire que la machine n'en a, ce qui arrête le processus.
    pub memory_limit: Option<u64>,
    /// Jeu de données imposé par le protocole ; il remplace `FROM` et `FROM NAMED`.
    pub dataset: Option<QueryDataset>,
    /// Régime d'inférence de la requête (à défaut, celui du magasin).
    pub entailment: Option<Entailment>,
    /// Conduite face à un graphe incohérent (à défaut, celle du magasin).
    pub entailment_inconsistent: Option<OnInconsistent>,
}

/// Paramètres d'une mise à jour.
#[derive(Debug, Clone, Default)]
pub struct UpdateOptions {
    /// IRI de base du texte de la mise à jour.
    pub base_iri: Option<String>,
    /// Durée maximale d'évaluation de chaque clause `WHERE`.
    pub timeout: Option<Duration>,
    /// Plafond, en octets, de la mémoire de travail de la mise à jour (à défaut, celui
    /// du magasin). La mise à jour elle-même (texte, arbre) l'entame une fois pour
    /// toutes ; chaque opération dispose du reste : évaluation de sa clause `WHERE`,
    /// quads à supprimer et à insérer qui en résultent ; pour `LOAD`, texte du
    /// document, structures de son analyse, quads en attente et termes qu'il ajoute
    /// au dictionnaire. Un quad à écrire compte pour sa place dans la liste d'attente
    /// et pour deux fois ses entrées d'index (les entrées elles-mêmes, et la
    /// réécriture d'un niveau de l'index de la taille du lot). Voir
    /// [`QueryOptions::memory_limit`].
    ///
    /// Ne sont pas comptés : les données déjà dans le magasin, ni la réécriture de
    /// niveaux de l'index plus grands que le lot écrit, que toute écriture peut
    /// déclencher. Les opérations de gestion de graphes (`COPY`, `MOVE`, `ADD`,
    /// `CLEAR GRAPH`, `DROP GRAPH`), dont la mémoire de travail est proportionnelle au
    /// graphe traité, ne sont pas soumises au plafond. Les termes qu'une mise à jour
    /// refusée a déjà inscrits au dictionnaire y restent, sans être référencés.
    pub memory_limit: Option<u64>,
    /// Jeu de données imposé par le protocole ; il remplace `USING` et `USING NAMED`.
    pub dataset: Option<QueryDataset>,
    /// Régime d'inférence des clauses `WHERE` (à défaut, celui du magasin). Elles
    /// voient les triplets déduits ; les triplets supprimés et insérés sont explicites.
    pub entailment: Option<Entailment>,
    /// Conduite face à un graphe incohérent (à défaut, celle du magasin).
    pub entailment_inconsistent: Option<OnInconsistent>,
}

/// Document RDF à écrire dans un graphe (voir [`Store::replace_graph`] et
/// [`Store::extend_graph`]).
pub struct GraphDocument<'a> {
    /// Contenu du document.
    pub reader: &'a mut dyn BufRead,
    /// Format du document : un format de graphe (N-Triples, Turtle, RDF/XML).
    pub format: RdfFormat,
    /// IRI de base des références relatives.
    pub base_iri: Option<&'a str>,
}

/// Mesures d'un magasin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    /// Triplets du graphe par défaut.
    pub default_graph_triples: usize,
    /// Quads des graphes nommés.
    pub named_graph_quads: usize,
    /// Graphes nommés existants, vides compris.
    pub named_graphs: usize,
    /// Chaînes distinctes du dictionnaire (IRI, formes lexicales, étiquettes). En mode
    /// disque, les IRI de types de données, tenues à part, n'y sont pas comptées.
    pub strings: u64,
    /// Termes-triplets distincts.
    pub triple_terms: u64,
    /// Mémoire occupée par les index, en octets (dictionnaire non compris ; en mode
    /// disque : niveaux récents et sommets des fichiers ouverts, cache non compris).
    pub index_bytes: usize,
    /// Vrai si les transactions sont journalisées sur disque.
    pub persistent: bool,
    /// Mode de stockage (un magasin non durable est en mémoire).
    pub storage: StorageMode,
    /// Mode disque : fichiers, niveaux, cache.
    pub disk: Option<DiskStats>,
}

/// Mesures d'une fermeture : les triplets déduits d'un graphe sous un régime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntailmentStats {
    /// Graphes dont la fusion a été complétée (le plus souvent un seul).
    pub graphs: Vec<GraphName>,
    pub regime: Entailment,
    /// Triplets déduits propres au graphe.
    pub derived: usize,
    /// Triplets de la base du régime (la fermeture du graphe vide), partagée.
    pub base: usize,
    /// Tours du dernier calcul : le point fixe, ou la dernière mise à jour.
    pub rounds: usize,
    /// Durée du dernier calcul : calcul complet, ou dernière mise à jour.
    pub duration: Duration,
    /// Mémoire occupée, en octets (hors base).
    pub bytes: u64,
    /// Mises à jour appliquées depuis le calcul complet : zéro pour une fermeture qui
    /// vient d'être calculée de zéro.
    pub updates: usize,
    /// Vrai si la fermeture vaut pour l'état courant du magasin ; sinon elle date
    /// d'avant ses dernières modifications, et sera mise à jour à la prochaine requête
    /// qui la demandera.
    pub current: bool,
}

/// Préfixes proposés par défaut aux sorties Turtle et TriG.
pub const DEFAULT_PREFIXES: [(&str, &str); 3] = [
    ("rdf", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"),
    ("rdfs", "http://www.w3.org/2000/01/rdf-schema#"),
    ("xsd", "http://www.w3.org/2001/XMLSchema#"),
];

fn default_prefixes() -> Vec<(String, String)> {
    DEFAULT_PREFIXES.iter().map(|(prefix, namespace)| ((*prefix).to_owned(), (*namespace).to_owned())).collect()
}

fn check_writable(format: RdfFormat) -> Result<(), Error> {
    if format.supports_writing() {
        Ok(())
    } else {
        Err(Error::UnsupportedFormat(format!("le format {} n'est pris en charge qu'en lecture", format.name())))
    }
}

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
struct Inference {
    budget: Arc<Budget>,
    engine: EntailmentEngine,
    /// Nombre de quads modifiés que le journal retient, par transaction et en tout.
    journal_quads: usize,
    /// Nombre de transactions que le journal retient.
    journal_commits: usize,
    cache: Mutex<InferenceCache>,
}

#[derive(Default)]
struct InferenceCache {
    /// Fermetures, chacune avec le numéro de l'état pour lequel elle vaut.
    closures: HashMap<ClosureKey, (u64, Arc<Closure>)>,
    /// Bases des régimes : elles ne dépendent pas de l'état, seulement des identifiants
    /// que le dictionnaire donne au vocabulaire, ce que leur emploi vérifie.
    bases: HashMap<Entailment, Arc<rusted_sparql::entailment::Base>>,
    /// Ce que chaque transaction validée a changé, depuis l'état `journal_start` : la
    /// tranche de rang `i` mène de l'état `journal_start + i` au suivant.
    journal: VecDeque<Arc<[Change]>>,
    journal_start: u64,
    /// Nombre de quads modifiés que rapporte le journal.
    journal_weight: usize,
}

/// Nombre de quads modifiés au-delà duquel une transaction n'est plus rapportée au
/// journal, et au-delà duquel le journal oublie ses transactions les plus anciennes :
/// les fermetures qu'il ne peut plus mettre à jour sont alors abandonnées, et
/// recalculées si une requête les redemande. Un quad modifié y occupe une trentaine
/// d'octets.
const JOURNAL_QUADS: usize = 1 << 20;
/// Nombre de transactions que le journal retient.
const JOURNAL_COMMITS: usize = 1 << 16;

fn change_weight(change: &Change) -> usize {
    match change {
        Change::Triples { adds, dels } => adds.len() + dels.len(),
        Change::Quads { adds, dels } => adds.len() + dels.len(),
        Change::Graphs { adds, dels } => adds.len() + dels.len(),
        Change::ClearDefault | Change::ClearNamed => 1,
    }
}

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
            self.journal_weight -= oldest.iter().map(change_weight).sum::<usize>();
            self.journal_start += 1;
        }
    }
}

impl Inference {
    fn new(memory: u64, engine: EntailmentEngine) -> Arc<Self> {
        Self::with_journal(memory, engine, JOURNAL_QUADS, JOURNAL_COMMITS)
    }

    fn with_journal(memory: u64, engine: EntailmentEngine, journal_quads: usize, journal_commits: usize) -> Arc<Self> {
        Arc::new(Inference {
            budget: Arc::new(Budget::new(memory)),
            engine,
            journal_quads,
            journal_commits,
            cache: Mutex::new(InferenceCache::default()),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, InferenceCache> {
        self.cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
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
        if self.engine == EntailmentEngine::Reference {
            // Moteur de référence : rien n'est gardé d'un état à l'autre.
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
                cache.journal_weight += changes.iter().map(change_weight).sum::<usize>();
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
        cache.closures.retain(|_, (known, _)| *known >= start);
        // Il ne retient rien non plus de ce qui précède l'état de la plus ancienne
        // fermeture : une fermeture ne se met à jour que vers des états plus récents.
        let states = cache.closures.values().map(|(known, _)| *known);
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
}

/// Le dépôt, vu d'une requête qui lit l'état de numéro `version`.
struct SnapshotCache<'a> {
    inference: &'a Inference,
    version: u64,
}

impl ClosureCache for SnapshotCache<'_> {
    fn get(&self, key: &ClosureKey) -> Option<Arc<Closure>> {
        let cache = self.inference.lock();
        let (known, closure) = cache.closures.get(key)?;
        (*known == self.version || inference::mutation::is("cache:stale")).then(|| Arc::clone(closure))
    }

    fn insert(&self, key: ClosureKey, closure: Arc<Closure>) -> Arc<Closure> {
        let mut cache = self.inference.lock();
        match cache.closures.get(&key) {
            // Une autre requête, sur le même état, l'a déposée entre-temps.
            Some((known, existing)) if *known == self.version => Arc::clone(existing),
            // Le dépôt tient déjà celle d'un état plus récent : cette requête lit un
            // état ancien, sa fermeture ne servira qu'à elle.
            Some((known, _)) if *known > self.version => closure,
            _ => {
                // Le journal mène toujours à l'état courant du magasin : il a été tenu, ou
                // remis à cet état, à chaque validation. S'il était en retard, il
                // repartirait d'ici, et rien d'antérieur ne pourrait plus être mis à jour.
                if self.version > cache.journal_end() {
                    cache.closures.clear();
                    cache.restart_journal(self.version);
                }
                cache.closures.insert(key, (self.version, Arc::clone(&closure)));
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

    fn evict(&self) {
        let mut cache = self.inference.lock();
        cache.closures.clear();
        cache.bases.clear();
    }

    fn earlier(&self, key: &ClosureKey) -> Option<Earlier> {
        let cache = self.inference.lock();
        let (known, closure) = cache.closures.get(key)?;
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
        if cache.closures.get(key).is_some_and(|(known, _)| *known < self.version) {
            cache.closures.remove(key);
        }
    }
}

/// Magasin de quads RDF 1.2.
#[derive(Clone)]
pub struct Store {
    storage: Arc<Storage>,
    options: Arc<StoreOptions>,
    inference: Arc<Inference>,
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    /// Magasin en mémoire, vide.
    pub fn new() -> Self {
        Self::with_options(StoreOptions::default())
    }

    /// Magasin en mémoire, vide, avec des réglages particuliers.
    pub fn with_options(options: StoreOptions) -> Self {
        Self::from_storage(Storage::new(), options)
    }

    /// Ouvre (ou crée) un magasin durable dans le répertoire `path` : son contenu est
    /// restauré, puis chaque transaction validée est journalisée.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::open_with(path, StoreOptions::default())
    }

    /// Comme [`Store::open`], avec des réglages particuliers.
    ///
    /// Le mode de stockage est celui de [`StoreOptions::storage`] ; à défaut, celui du
    /// répertoire s'il contient déjà un magasin, sinon le mode mémoire.
    pub fn open_with(path: impl AsRef<Path>, options: StoreOptions) -> Result<Self, Error> {
        let path = path.as_ref();
        let mode = options.storage.or_else(|| Self::storage_mode_of(path)).unwrap_or(StorageMode::Memory);
        let storage = match mode {
            StorageMode::Memory => {
                let persist = PersistOptions { sync: options.sync, checkpoint_wal_bytes: options.checkpoint_wal_bytes };
                rusted_storage::open_persistent(path, persist)?
            }
            StorageMode::Disk => {
                let disk = DiskOptions {
                    memory: options.storage_memory,
                    sync: options.sync,
                    checkpoint_wal_bytes: options.checkpoint_wal_bytes,
                    ..DiskOptions::default()
                };
                rusted_storage::open_on_disk(path, &disk)?
            }
        };
        Ok(Self::from_storage(storage, options))
    }

    /// Magasin posé sur un moteur de stockage déjà ouvert. Sert à régler le moteur plus
    /// finement que ne le permet [`StoreOptions`] (essais : voir
    /// `rusted_storage::DiskOptions`) ; les champs de `options` qui décrivent le
    /// stockage (`storage`, `storage_memory`, `sync`, `checkpoint_wal_bytes`) sont alors
    /// sans effet.
    pub fn from_storage(storage: Storage, options: StoreOptions) -> Self {
        let inference = Inference::new(options.entailment_memory, options.entailment_engine);
        Self::with_inference(storage, options, inference)
    }

    fn with_inference(storage: Storage, options: StoreOptions, inference: Arc<Inference>) -> Self {
        // Le dépôt des fermetures observe toutes les validations, d'où qu'elles viennent.
        storage.set_commit_observer(Some(Arc::clone(&inference) as Arc<dyn CommitObserver>));
        Self { storage: Arc::new(storage), options: Arc::new(options), inference }
    }

    /// Mode de stockage du magasin que contient le répertoire `path` ; `None` s'il
    /// n'en contient pas.
    pub fn storage_mode_of(path: impl AsRef<Path>) -> Option<StorageMode> {
        let path = path.as_ref();
        if path.join("MANIFEST").exists() {
            Some(StorageMode::Disk)
        } else if rusted_storage::is_memory_store(path) {
            Some(StorageMode::Memory)
        } else {
            None
        }
    }

    /// Mode de stockage de ce magasin (un magasin non durable est en mémoire).
    pub fn storage_mode(&self) -> StorageMode {
        if self.storage.disk_context().is_some() { StorageMode::Disk } else { StorageMode::Memory }
    }

    /// En mode disque : erreur si une lecture de fichier a échoué depuis l'ouverture
    /// (fichier altéré, erreur d'entrée-sortie). Les résultats produits depuis peuvent
    /// être incomplets, et le magasin doit être rouvert. Les requêtes, les exports et
    /// les écritures font ce contrôle d'eux-mêmes ; il sert après les accès qui ne
    /// rendent pas d'erreur ([`Store::contains`], [`Store::quads_matching`]…).
    pub fn health(&self) -> Result<(), Error> {
        Ok(self.storage.health()?)
    }

    /// Réglages du magasin.
    pub fn options(&self) -> &StoreOptions {
        &self.options
    }

    /// Moteur de stockage sous-jacent (API de bas niveau, par identifiants).
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    // ----- chargement ------------------------------------------------------------

    /// Charge un document RDF donné en mémoire. Le chargement est atomique : un
    /// document invalide ne modifie pas le magasin.
    pub fn load_str(&self, content: &str, format: RdfFormat, options: &LoadOptions) -> Result<LoadReport, Error> {
        self.load_read(content.as_bytes(), format, options)
    }

    /// Charge un document RDF lu en flux. N-Triples et N-Quads sont analysés ligne à
    /// ligne ; les autres formats sont lus en entier avant analyse.
    pub fn load_read(
        &self,
        reader: impl BufRead,
        format: RdfFormat,
        options: &LoadOptions,
    ) -> Result<LoadReport, Error> {
        let mut tx = self.storage.transaction();
        let before = tx.state().len() as u64;
        let read = loader::load(&mut tx, reader, format, options)?;
        let added = tx.state().len() as u64 - before;
        tx.commit()?;
        Ok(LoadReport { read, added })
    }

    /// Charge un fichier ; le format est déduit de son extension, et l'IRI de base, à
    /// défaut d'indication, de son chemin.
    pub fn load_path(&self, path: impl AsRef<Path>, options: &LoadOptions) -> Result<LoadReport, Error> {
        let path = path.as_ref();
        let format = RdfFormat::from_path(path).ok_or_else(|| {
            Error::UnsupportedFormat(format!("format inconnu pour le fichier {}", path.display()))
        })?;
        self.load_path_as(path, format, options)
    }

    /// Charge un fichier dans un format imposé.
    pub fn load_path_as(
        &self,
        path: impl AsRef<Path>,
        format: RdfFormat,
        options: &LoadOptions,
    ) -> Result<LoadReport, Error> {
        let path = path.as_ref();
        let file = std::fs::File::open(path)?;
        let mut options = options.clone();
        if options.base_iri.is_none() {
            options.base_iri = remote::file_iri(path);
        }
        self.load_read(io::BufReader::with_capacity(1 << 16, file), format, &options)
    }

    // ----- accès élémentaires ----------------------------------------------------

    /// Ajoute des quads en une transaction ; renvoie le nombre de quads nouveaux. Les
    /// nœuds anonymes de même identifiant désignent le même nœud au sein de l'appel.
    pub fn extend<'a>(&self, quads: impl IntoIterator<Item = &'a Quad>) -> Result<usize, Error> {
        let mut tx = self.storage.transaction();
        let before = tx.state().len();
        let mut blank_nodes = BlankNodeMap::default();
        for quad in quads {
            // Un terme construit par programme peut être arbitrairement imbriqué ; ceux
            // que les analyseurs ne sauraient pas relire sont refusés.
            let mut depth = 0;
            let mut term = &quad.object;
            while let Term::Triple(triple) = term {
                depth += 1;
                term = &triple.object;
            }
            if depth > rusted_model::MAX_TRIPLE_TERM_DEPTH {
                return Err(Error::Evaluation(EvalError::Unsupported(format!(
                    "terme-triplet imbriqué sur plus de {} niveaux",
                    rusted_model::MAX_TRIPLE_TERM_DEPTH
                ))));
            }
            let ids = loader::encode_quad(&mut tx.interner(), quad, &mut blank_nodes);
            tx.insert(ids);
        }
        let added = tx.state().len() - before;
        tx.commit()?;
        Ok(added)
    }

    /// Ajoute un quad ; renvoie `false` s'il était déjà présent. Un nœud anonyme est
    /// ajouté comme un nœud neuf.
    pub fn insert(&self, quad: &Quad) -> Result<bool, Error> {
        Ok(self.extend([quad])? == 1)
    }

    /// Supprime un quad sans nœud anonyme ; renvoie `false` s'il était absent.
    pub fn remove(&self, quad: &Quad) -> Result<bool, Error> {
        let mut tx = self.storage.transaction();
        let Some(ids) = lookup_quad(tx.dictionary(), quad) else { return Ok(false) };
        let before = tx.state().len();
        tx.remove(ids);
        let removed = tx.state().len() < before;
        tx.commit()?;
        Ok(removed)
    }

    /// Supprime tous les quads et tous les graphes nommés.
    pub fn clear(&self) -> Result<(), Error> {
        let mut tx = self.storage.transaction();
        tx.clear(GraphSelector::Default);
        tx.drop_named_graphs();
        tx.commit()?;
        Ok(())
    }

    /// Vrai si le quad (sans nœud anonyme) est présent.
    pub fn contains(&self, quad: &Quad) -> bool {
        let snapshot = self.storage.snapshot();
        lookup_quad(snapshot.dictionary(), quad).is_some_and(|ids| snapshot.state().contains(&ids))
    }

    /// Nombre total de quads.
    pub fn len(&self) -> usize {
        self.storage.snapshot().state().len()
    }

    /// Vrai si le magasin ne contient aucun quad.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Quads correspondant à un motif : chaque position est une constante ou, avec
    /// `None`, libre. Pour le graphe, `None` désigne tous les graphes, graphe par
    /// défaut compris.
    pub fn quads_matching(
        &self,
        subject: Option<&Subject>,
        predicate: Option<&NamedNode>,
        object: Option<&Term>,
        graph: Option<&GraphName>,
    ) -> Vec<Quad> {
        let snapshot = self.storage.snapshot();
        let dictionary = snapshot.dictionary();
        // Une constante inconnue du dictionnaire ne figure dans aucun quad.
        let lookup = |term: Option<Term>| match term {
            None => Some(rusted_storage::id::NONE),
            Some(term) => dictionary.lookup(&term),
        };
        let subject = lookup(subject.map(|s| Term::from(s.clone())));
        let predicate = lookup(predicate.map(|p| Term::NamedNode(p.clone())));
        let object = lookup(object.cloned());
        let (Some(s), Some(p), Some(o)) = (subject, predicate, object) else { return Vec::new() };
        let selectors: Vec<GraphSelector> = match graph {
            None => vec![GraphSelector::Default, GraphSelector::AnyNamed],
            Some(GraphName::DefaultGraph) => vec![GraphSelector::Default],
            Some(GraphName::NamedNode(name)) => match dictionary.lookup_iri(name.as_str()) {
                Some(id) => vec![GraphSelector::Named(id)],
                None => Vec::new(),
            },
            Some(GraphName::BlankNode(_)) => Vec::new(),
        };
        let mut quads = Vec::new();
        for selector in selectors {
            quads.extend(snapshot.state().scan(selector, s, p, o).filter_map(|ids| decode_quad(&snapshot, ids)));
        }
        quads
    }

    /// Noms des graphes nommés existants, vides compris.
    pub fn named_graphs(&self) -> Vec<GraphName> {
        let snapshot = self.storage.snapshot();
        snapshot.state().graph_names().filter_map(|graph| snapshot.dictionary().decode_graph(graph)).collect()
    }

    // ----- SPARQL ----------------------------------------------------------------

    /// Évalue une requête et rend ses résultats en mémoire.
    pub fn query(&self, query: &str) -> Result<QueryResults, Error> {
        self.query_with(query, &QueryOptions::default())
    }

    /// Analyse une requête sous le plafond de mémoire qui vaudra pour son évaluation
    /// (celui de l'appel, à défaut celui du magasin). À préférer à [`parse_query`] pour
    /// un texte d'origine non maîtrisée : sans plafond, quelques centaines de
    /// kilooctets de texte peuvent demander des gigaoctets à l'analyse (noms préfixés
    /// développés, blocs de données).
    pub fn prepare_query(&self, query: &str, options: &QueryOptions) -> Result<Query, Error> {
        let limit = options.memory_limit.or(self.options.memory_limit);
        parse_query_within(query, options.base_iri.as_deref(), limit).map_err(Error::from)
    }

    /// Analyse une mise à jour sous le plafond de mémoire qui vaudra pour son
    /// exécution (voir [`Store::prepare_query`]).
    pub fn prepare_update(&self, update: &str, options: &UpdateOptions) -> Result<Update, Error> {
        let limit = options.memory_limit.or(self.options.memory_limit);
        parse_update_within(update, options.base_iri.as_deref(), limit).map_err(Error::from)
    }

    /// Comme [`Store::query`], avec des paramètres.
    pub fn query_with(&self, query: &str, options: &QueryOptions) -> Result<QueryResults, Error> {
        let query = self.prepare_query(query, options)?;
        let mut sink = CollectSink::new();
        self.evaluate_query(&query, options, &mut sink)?;
        sink.into_results()
            .ok_or_else(|| Error::Evaluation(EvalError::Unsupported("la requête n'a produit aucun résultat".to_owned())))
    }

    /// Évalue une requête déjà analysée et pousse ses résultats dans `sink`, au fil de
    /// l'évaluation. La requête observe l'état du magasin à l'instant de l'appel.
    ///
    /// Une requête ordinaire est évaluée sur place ; une requête très longue ou très
    /// imbriquée l'est dans un fil d'exécution créé pour elle, avec une pile à sa
    /// mesure : aucune requête ne peut épuiser la pile de l'appelant.
    pub fn evaluate_query(
        &self,
        query: &Query,
        options: &QueryOptions,
        sink: &mut dyn ResultSink,
    ) -> Result<(), Error> {
        // Avant de réserver une pile : la requête elle-même tient-elle sous le plafond ?
        query.complexity.check_memory(options.memory_limit.or(self.options.memory_limit))?;
        rusted_sparql::with_stack(query.complexity.stack_bytes(), || -> Result<(), Error> {
            let snapshot = self.storage.snapshot();
            let service = remote::HttpService;
            let cache = SnapshotCache { inference: &self.inference, version: snapshot.version() };
            let regime = options.entailment.unwrap_or(self.options.entailment);
            let sparql_options = rusted_sparql::QueryOptions {
                timeout: options.timeout.or(self.options.timeout),
                memory_limit: options.memory_limit.or(self.options.memory_limit),
                service: self.options.allow_network.then_some(&service as &dyn rusted_sparql::ServiceHandler),
                dataset: options.dataset.as_ref(),
                entailment: (regime != Entailment::Simple).then_some(EntailmentOptions {
                    regime,
                    on_inconsistent: options.entailment_inconsistent.unwrap_or(self.options.entailment_inconsistent),
                    budget: Some(&self.inference.budget),
                    cache: Some(&cache),
                    engine: self.inference.engine,
                }),
            };
            rusted_sparql::evaluate_query(query, snapshot.dictionary(), snapshot.state(), &sparql_options, sink)?;
            // Mode disque : une lecture qui a échoué a pu tronquer les résultats.
            self.storage.health()?;
            Ok(())
        })?
    }

    /// Évalue un `SELECT` ou un `ASK` et écrit ses résultats, en flux, dans un format
    /// de résultats SPARQL. Renvoie le flux.
    pub fn query_to_results<W: Write + Send>(
        &self,
        query: &str,
        options: &QueryOptions,
        format: ResultsFormat,
        out: W,
    ) -> Result<W, Error> {
        let query = self.prepare_query(query, options)?;
        self.write_query_results(&query, options, format, out)
    }

    /// Comme [`Store::query_to_results`], pour une requête déjà analysée.
    pub fn write_query_results<W: Write + Send>(
        &self,
        query: &Query,
        options: &QueryOptions,
        format: ResultsFormat,
        out: W,
    ) -> Result<W, Error> {
        let mut writer = ResultsWriter::new(out, format);
        self.evaluate_query(query, options, &mut writer)?;
        Ok(writer.into_inner())
    }

    /// Évalue un `CONSTRUCT` ou un `DESCRIBE` et écrit le graphe obtenu, en flux, dans
    /// un format RDF.
    pub fn query_to_graph<W: Write + Send>(
        &self,
        query: &str,
        options: &QueryOptions,
        format: RdfFormat,
        out: W,
    ) -> Result<(), Error> {
        check_writable(format)?;
        let query = self.prepare_query(query, options)?;
        self.write_query_graph(&query, options, format, out)
    }

    /// Comme [`Store::query_to_graph`], pour une requête déjà analysée.
    pub fn write_query_graph<W: Write + Send>(
        &self,
        query: &Query,
        options: &QueryOptions,
        format: RdfFormat,
        out: W,
    ) -> Result<(), Error> {
        check_writable(format)?;
        let mut writer = GraphResultsWriter::new(out, format, &default_prefixes());
        self.evaluate_query(query, options, &mut writer)
    }

    /// Exécute une mise à jour SPARQL. Toutes ses opérations forment une transaction :
    /// en cas d'échec de l'une d'elles, aucune n'est appliquée.
    pub fn update(&self, update: &str) -> Result<(), Error> {
        self.update_with(update, &UpdateOptions::default())
    }

    /// Comme [`Store::update`], avec des paramètres.
    pub fn update_with(&self, update: &str, options: &UpdateOptions) -> Result<(), Error> {
        let update = self.prepare_update(update, options)?;
        self.evaluate_update(&update, options)
    }

    /// Exécute une mise à jour déjà analysée.
    pub fn evaluate_update(&self, update: &Update, options: &UpdateOptions) -> Result<(), Error> {
        update.complexity.check_memory(options.memory_limit.or(self.options.memory_limit))?;
        rusted_sparql::with_stack(update.complexity.stack_bytes(), || -> Result<(), Error> {
            let service = remote::HttpService;
            let regime = options.entailment.unwrap_or(self.options.entailment);
            let loader = remote::DocumentLoader {
                allow_files: self.options.allow_file_load,
                allow_network: self.options.allow_network,
            };
            let mut tx = self.storage.transaction();
            // Il n'y a qu'un écrivain : l'état courant est celui d'où part la transaction.
            let cache = SnapshotCache { inference: &self.inference, version: self.storage.snapshot().version() };
            if regime != Entailment::Simple && self.inference.engine == EntailmentEngine::Incremental {
                // Les clauses WHERE lisent l'état de travail de la transaction : les
                // fermetures du dépôt y sont mises à jour à partir de ce qu'elle a changé.
                tx.observe(self.inference.journal_quads);
            }
            let sparql_options = rusted_sparql::UpdateOptions {
                timeout: options.timeout.or(self.options.timeout),
                memory_limit: options.memory_limit.or(self.options.memory_limit),
                service: self.options.allow_network.then_some(&service as &dyn rusted_sparql::ServiceHandler),
                loader: Some(&loader),
                dataset: options.dataset.as_ref(),
                entailment: (regime != Entailment::Simple).then_some(EntailmentOptions {
                    regime,
                    on_inconsistent: options.entailment_inconsistent.unwrap_or(self.options.entailment_inconsistent),
                    budget: Some(&self.inference.budget),
                    cache: Some(&cache),
                    engine: self.inference.engine,
                }),
            };
            rusted_sparql::evaluate_update(update, &mut tx, &sparql_options)?;
            tx.commit()?;
            Ok(())
        })?
    }

    // ----- graphes ---------------------------------------------------------------

    /// Vrai si le graphe nommé existe (il peut être vide).
    pub fn contains_named_graph(&self, name: &NamedNode) -> bool {
        let snapshot = self.storage.snapshot();
        snapshot.dictionary().lookup_iri(name.as_str()).is_some_and(|graph| snapshot.state().contains_graph(graph))
    }

    /// Remplace le contenu d'un graphe (`None` : le graphe par défaut) par celui de
    /// documents, en une transaction. Renvoie `true` si le graphe nommé a été créé.
    /// Sans document, le graphe est vidé ; un graphe nommé existe ensuite, même vide.
    pub fn replace_graph(
        &self,
        graph: Option<&NamedNode>,
        documents: &mut [GraphDocument<'_>],
    ) -> Result<bool, Error> {
        self.write_graph(graph, true, documents)
    }

    /// Ajoute à un graphe (`None` : le graphe par défaut) le contenu de documents, en
    /// une transaction. Renvoie `true` si le graphe nommé a été créé.
    pub fn extend_graph(
        &self,
        graph: Option<&NamedNode>,
        documents: &mut [GraphDocument<'_>],
    ) -> Result<bool, Error> {
        self.write_graph(graph, false, documents)
    }

    fn write_graph(
        &self,
        graph: Option<&NamedNode>,
        replace: bool,
        documents: &mut [GraphDocument<'_>],
    ) -> Result<bool, Error> {
        if let Some(document) = documents.iter().find(|document| document.format.supports_named_graphs()) {
            return Err(Error::UnsupportedFormat(format!(
                "un document {} décrit un jeu de données : il ne peut pas être écrit dans un graphe désigné",
                document.format.name()
            )));
        }
        let mut tx = self.storage.transaction();
        let target = graph.map(|name| tx.interner().iri(name.as_str()));
        let existed = match target {
            Some(target) => tx.state().contains_graph(target),
            None => true,
        };
        if replace {
            tx.clear(target.map_or(GraphSelector::Default, GraphSelector::Named));
        }
        let name = graph.map(|name| GraphName::NamedNode(name.clone()));
        for document in documents {
            let options = LoadOptions { base_iri: document.base_iri.map(str::to_owned), graph: name.clone() };
            loader::load(&mut tx, &mut *document.reader, document.format, &options)?;
        }
        if let Some(target) = target {
            tx.create_graph(target);
        }
        tx.commit()?;
        Ok(!existed)
    }

    /// Supprime un graphe nommé et son contenu, ou vide le graphe par défaut (`None`).
    /// Renvoie `false` si le graphe nommé n'existait pas.
    pub fn drop_graph(&self, graph: Option<&NamedNode>) -> Result<bool, Error> {
        let mut tx = self.storage.transaction();
        let existed = match graph {
            None => {
                tx.clear(GraphSelector::Default);
                true
            }
            Some(name) => match tx.dictionary().lookup_iri(name.as_str()) {
                Some(target) => tx.drop_graph(target),
                None => false,
            },
        };
        tx.commit()?;
        Ok(existed)
    }

    // ----- export ----------------------------------------------------------------

    /// Écrit le contenu du magasin dans un format RDF.
    ///
    /// * `graph` vaut `None` : tout le jeu de données dans un format à graphes nommés
    ///   (N-Quads, TriG), le seul graphe par défaut sinon ;
    /// * `graph` désigne un graphe : ses triplets, sans nom de graphe.
    ///
    /// L'export observe l'état du magasin à l'instant de l'appel.
    pub fn dump(&self, out: impl Write, format: RdfFormat, graph: Option<&GraphName>) -> Result<(), Error> {
        check_writable(format)?;
        let snapshot = self.storage.snapshot();
        let state = snapshot.state();
        let mut writer = QuadWriter::new(out, format, &default_prefixes());
        let mut write = |ids: [Id; 4], keep_graph: bool| -> io::Result<()> {
            match decode_quad(&snapshot, ids) {
                Some(mut quad) => {
                    if !keep_graph {
                        quad.graph_name = GraphName::DefaultGraph;
                    }
                    writer.write_quad(&quad)
                }
                None => Ok(()),
            }
        };
        match graph {
            None => {
                for ids in state.scan(GraphSelector::Default, 0, 0, 0) {
                    write(ids, true)?;
                }
                if format.supports_named_graphs() {
                    // Parcours dans l'ordre GSPO : les quads d'un graphe se suivent.
                    for graph in state.graph_names() {
                        for ids in state.scan(GraphSelector::Named(graph), 0, 0, 0) {
                            write(ids, true)?;
                        }
                    }
                }
            }
            Some(GraphName::DefaultGraph) => {
                for ids in state.scan(GraphSelector::Default, 0, 0, 0) {
                    write(ids, false)?;
                }
            }
            Some(name) => {
                let id = match name {
                    GraphName::NamedNode(name) => snapshot.dictionary().lookup_iri(name.as_str()),
                    _ => None,
                };
                if let Some(id) = id {
                    for ids in state.scan(GraphSelector::Named(id), 0, 0, 0) {
                        write(ids, false)?;
                    }
                }
            }
        }
        // Mode disque : une lecture qui a échoué a tronqué l'export.
        self.storage.health()?;
        writer.finish()?.flush()?;
        Ok(())
    }

    /// Écrit le contenu du magasin tel que le voit une requête sous le régime
    /// `entailment` : triplets explicites **et** triplets déduits. Mêmes conventions
    /// que [`Store::dump`] pour `graph` ; sous [`Entailment::Simple`], c'est `dump`.
    ///
    /// Chaque graphe est complété séparément. Les triplets rendus sont ceux qu'une
    /// requête `SELECT * { ?s ?p ?o }` trouverait : bien formés, sur les termes du
    /// graphe et du vocabulaire du régime.
    pub fn dump_entailed(
        &self,
        out: impl Write + Send,
        format: RdfFormat,
        graph: Option<&GraphName>,
        entailment: Entailment,
    ) -> Result<(), Error> {
        if entailment == Entailment::Simple {
            return self.dump(out, format, graph);
        }
        check_writable(format)?;
        let mut sink = QuadSink { writer: QuadWriter::new(out, format, &default_prefixes()), failure: None };
        let mut run = |text: &str, dataset: Option<QueryDataset>| -> Result<(), Error> {
            let options = QueryOptions { entailment: Some(entailment), dataset, ..QueryOptions::default() };
            let query = self.prepare_query(text, &options)?;
            let outcome = self.evaluate_query(&query, &options, &mut sink);
            match sink.failure.take() {
                Some(error) => Err(Error::Io(error)),
                None => outcome,
            }
        };
        const TRIPLES: &str = "SELECT ?s ?p ?o WHERE { ?s ?p ?o }";
        match graph {
            None => {
                run(TRIPLES, None)?;
                if format.supports_named_graphs() {
                    run("SELECT ?s ?p ?o ?g WHERE { GRAPH ?g { ?s ?p ?o } }", None)?;
                }
            }
            Some(GraphName::DefaultGraph) => run(TRIPLES, None)?,
            Some(GraphName::NamedNode(name)) => {
                if self.contains_named_graph(name) {
                    run(TRIPLES, Some(QueryDataset { default: vec![name.clone()], named: Vec::new() }))?;
                }
            }
            Some(GraphName::BlankNode(_)) => {}
        }
        sink.writer.finish()?.flush()?;
        Ok(())
    }

    /// Vérifie la cohérence d'un graphe sous un régime d'inférence : `None` s'il est
    /// cohérent, sinon un message qui désigne la contradiction. Un graphe est toujours
    /// cohérent sous [`Entailment::Simple`] et [`Entailment::RhoDf`].
    pub fn check_consistency(&self, graph: &GraphName, entailment: Entailment) -> Result<Option<String>, Error> {
        let dataset = match graph {
            GraphName::DefaultGraph => None,
            GraphName::NamedNode(name) => Some(QueryDataset { default: vec![name.clone()], named: Vec::new() }),
            GraphName::BlankNode(_) => return Ok(None),
        };
        let options = QueryOptions {
            entailment: Some(entailment),
            entailment_inconsistent: Some(OnInconsistent::Refuse),
            dataset,
            ..QueryOptions::default()
        };
        // Toute recherche dans le graphe demande sa fermeture, et donc ce contrôle.
        match self.query_with("ASK { ?s ?p ?o }", &options) {
            Ok(_) => Ok(None),
            Err(Error::Evaluation(EvalError::Inconsistent(message))) => Ok(Some(message)),
            Err(error) => Err(error),
        }
    }

    /// Mémoire qu'occupent les triplets déduits gardés en mémoire, en octets, et son
    /// plafond ([`StoreOptions::entailment_memory`]).
    pub fn entailment_memory(&self) -> (u64, u64) {
        (self.inference.budget.used(), self.inference.budget.limit())
    }

    /// Ce que l'inférence a coûté de calculs depuis l'ouverture du magasin : fermetures
    /// calculées de zéro, fermetures mises à jour après une modification, mises à jour
    /// auxquelles il a fallu renoncer. Sous le moteur incrémental, un magasin que l'on
    /// modifie peu à la fois ne devrait presque jamais recalculer.
    pub fn entailment_activity(&self) -> EntailmentActivity {
        self.inference.budget.activity()
    }

    /// Mesures des fermetures gardées en mémoire : une par graphe (ou fusion de graphes)
    /// interrogé sous inférence. Sous le moteur de référence, il n'y en a que depuis la
    /// dernière modification du magasin.
    pub fn entailment_stats(&self) -> Vec<EntailmentStats> {
        let snapshot = self.storage.snapshot();
        let cache = self.inference.lock();
        let mut stats: Vec<EntailmentStats> = cache
            .closures
            .iter()
            .map(|(key, (version, closure))| {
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
                    current: *version == snapshot.version(),
                }
            })
            .collect();
        stats.sort_by(|a, b| (a.regime, &a.graphs).cmp(&(b.regime, &b.graphs)));
        stats
    }

    // ----- administration --------------------------------------------------------

    /// Mesures de l'état courant.
    pub fn stats(&self) -> Stats {
        let snapshot = self.storage.snapshot();
        let state = snapshot.state();
        Stats {
            default_graph_triples: state.default_graph_len(),
            named_graph_quads: state.named_graphs_len(),
            named_graphs: state.graph_names().count(),
            strings: snapshot.dictionary().string_count(),
            triple_terms: snapshot.dictionary().triple_count(),
            index_bytes: state.memory_bytes(),
            persistent: self.storage.is_persistent(),
            storage: self.storage_mode(),
            disk: self.storage.disk_stats(),
        }
    }

    /// Écrit un point de contrôle : le journal repart de zéro et la prochaine
    /// ouverture n'a plus à le rejouer. Renvoie `false` pour un magasin non durable.
    ///
    /// En mode disque, tout ce que seul le journal protégeait est écrit dans les
    /// fichiers d'index.
    pub fn checkpoint(&self) -> Result<bool, Error> {
        Ok(self.storage.checkpoint()?)
    }

    /// Fusionne les niveaux des index : les recherches qui suivent sont plus rapides,
    /// et la mémoire des quads supprimés encore masqués dans un niveau ancien est
    /// rendue. (Sans cet appel, elle l'est quand les suppressions en attente dépassent
    /// le quart des quads du magasin, ou quand leur niveau est fusionné.)
    ///
    /// En mode disque, chaque index est réécrit en un seul fichier : l'opération lit et
    /// écrit toutes les données, et demande, le temps de la réécriture, un espace
    /// disque libre égal à celui qu'elles occupent.
    pub fn optimize(&self) -> Result<(), Error> {
        let mut tx = self.storage.transaction();
        tx.compact();
        tx.commit()?;
        Ok(())
    }
}

/// Identifiants d'un quad dont tous les termes sont connus du dictionnaire.
fn lookup_quad(dictionary: &rusted_storage::Dictionary, quad: &Quad) -> Option<[Id; 4]> {
    let graph = match &quad.graph_name {
        GraphName::DefaultGraph => rusted_storage::id::NONE,
        GraphName::NamedNode(name) => dictionary.lookup_iri(name.as_str())?,
        GraphName::BlankNode(_) => return None,
    };
    Some([
        dictionary.lookup(&Term::from(quad.subject.clone()))?,
        dictionary.lookup_iri(quad.predicate.as_str())?,
        dictionary.lookup(&quad.object)?,
        graph,
    ])
}

/// Puits qui écrit chaque solution `(?s ?p ?o [?g])` comme un quad d'un document RDF.
struct QuadSink<W: Write> {
    writer: QuadWriter<W>,
    failure: Option<io::Error>,
}

impl<W: Write + Send> ResultSink for QuadSink<W> {
    fn start_solutions(&mut self, _variables: &[String]) -> Result<(), EvalError> {
        Ok(())
    }

    fn solution(&mut self, dict: &TermDict<'_>, values: &[Id]) -> Result<bool, EvalError> {
        let quad = (|| {
            let Term::NamedNode(predicate) = dict.decode(*values.get(1)?)? else { return None };
            let graph_name = match values.get(3) {
                Some(&graph) => dict.decode_graph(graph)?,
                None => GraphName::DefaultGraph,
            };
            Some(Quad {
                subject: dict.decode(*values.first()?)?.into_subject()?,
                predicate,
                object: dict.decode(*values.get(2)?)?,
                graph_name,
            })
        })();
        match quad.map(|quad| self.writer.write_quad(&quad)) {
            Some(Err(error)) => {
                self.failure = Some(error);
                Ok(false)
            }
            _ => Ok(true),
        }
    }

    fn boolean(&mut self, _value: bool) -> Result<(), EvalError> {
        Ok(())
    }

    fn start_graph(&mut self) -> Result<(), EvalError> {
        Ok(())
    }

    fn triple(&mut self, _dict: &TermDict<'_>, _triple: [Id; 3]) -> Result<bool, EvalError> {
        Ok(true)
    }

    fn finish(&mut self) -> Result<(), EvalError> {
        Ok(())
    }
}

fn decode_quad(snapshot: &Snapshot, [s, p, o, g]: [Id; 4]) -> Option<Quad> {
    let dictionary = snapshot.dictionary();
    let Term::NamedNode(predicate) = dictionary.decode(p)? else { return None };
    Some(Quad {
        subject: dictionary.decode(s)?.into_subject()?,
        predicate,
        object: dictionary.decode(o)?,
        graph_name: dictionary.decode_graph(g)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIXES: &str = "PREFIX ex: <http://example.org/>
PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
";

    /// Magasin en mémoire dont le journal des modifications retient au plus `quads`
    /// quads modifiés et `commits` transactions. rdf:type et rdfs:subClassOf sont au
    /// dictionnaire dès le départ.
    fn store(quads: usize, commits: usize) -> Store {
        let options = StoreOptions::default();
        let inference = Inference::with_journal(options.entailment_memory, options.entailment_engine, quads, commits);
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
        let late = SnapshotCache { inference: &store.inference, version: store.storage.snapshot().version() };
        let (key, closure) = {
            let mut cache = store.inference.lock();
            let key = cache.closures.keys().find(|key| **key != default_graph).cloned().expect("fermeture du graphe nommé");
            let (known, closure) = cache.closures.remove(&key).unwrap();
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
}
