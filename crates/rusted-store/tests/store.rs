//! Scénarios de bout en bout sur l'API publique, en mode mémoire.
//!
//! Les scénarios sont dans `scenarios/mod.rs` ; `store_on_disk.rs` les rejoue en mode
//! disque.

mod scenarios;

use rusted_store::{Error, StorageMode, Store, StoreOptions};
use scenarios::Fresh;
use std::path::Path;

/// Mode de stockage essayé.
const MODE: StorageMode = StorageMode::Memory;

/// Magasin neuf : en mémoire, sans répertoire.
fn fresh_with(options: StoreOptions) -> Fresh {
    Fresh::new(Store::with_options(options), None)
}

/// Magasin durable du répertoire `path`.
fn open(path: &Path) -> Result<Store, Error> {
    open_with(path, StoreOptions::default())
}

fn open_with(path: &Path, options: StoreOptions) -> Result<Store, Error> {
    Store::open_with(path, StoreOptions { sync: false, storage: Some(MODE), ..options })
}

/// Magasin durable du répertoire `path`, sous les réglages de stockage de l'exécutable :
/// en mode mémoire, ce sont ceux de tous les scénarios.
fn open_standard(path: &Path, options: StoreOptions) -> Result<Store, Error> {
    open_with(path, options)
}
