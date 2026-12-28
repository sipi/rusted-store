//! Moteur de stockage de rusted-store.
//!
//! * [`id`] : encodage des termes RDF sur 64 bits ;
//! * [`dict`] : dictionnaire global (termes du magasin), lectures sans verrou ;
//! * [`local`] : dictionnaire d'une requête (termes calculés, jamais stockés) ;
//! * [`lsm`] : index ordonné en niveaux immuables et partagés ;
//! * [`state`] : les neuf index d'un instantané et le choix de l'index d'un motif ;
//! * [`storage`] : instantanés, transactions à écrivain unique ;
//! * [`persist`] : journal des transactions et points de contrôle sur disque (mode mémoire) ;
//! * [`journal`] : positions dans le journal d'un magasin durable, et sa relecture ;
//! * [`disk`] : stockage sur disque à mémoire bornée (mode disque).
//!
//! Tout le code est sûr (`unsafe` interdit) et ne dépend que de la bibliothèque
//! standard.

#![forbid(unsafe_code)]

pub mod appendvec;
pub mod dict;
pub mod disk;
pub mod hash;
pub mod id;
pub mod journal;
pub mod local;
pub mod lsm;
pub mod persist;
pub mod state;
pub mod storage;

pub use dict::{BlankNodeMap, Dictionary, Interner};
pub use id::Id;
pub use journal::{JournalChanges, JournalPosition, JournalState};
pub use local::{StrRef, TermDict};
pub use disk::store::open as open_on_disk;
pub use disk::{DiskOptions, Tuning};
pub use persist::{PersistOptions, is_memory_store, open as open_persistent};
pub use state::{GraphSelector, QuadIds, QuadScan, State};
pub use disk::cache::CacheStats;
pub use disk::context::{DEFAULT_MEMORY, IoStats, MIN_MEMORY};
pub use storage::{Change, CommitHook, CommitObserver, DiskStats, Snapshot, Storage, StorageError, Transaction};
