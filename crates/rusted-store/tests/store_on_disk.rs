//! Les scénarios de bout en bout de `store.rs`, rejoués en mode disque.
//!
//! Chaque magasin est créé dans un répertoire temporaire, sous des réglages d'essai
//! (`DiskOptions::tiny`) qui font passer quelques triplets par tous les chemins du mode
//! disque : fichiers d'index à plusieurs niveaux, fusions, pages de texte, lectures par
//! le cache. Le scénario du grand chargement emploie, lui, les réglages de l'exécutable
//! sous le plus petit budget.

mod scenarios;

use rusted_storage::DiskOptions;
use rusted_store::{Error, LoadOptions, RdfFormat, StorageMode, Store, StoreOptions};
use scenarios::{Fresh, TempDir};
use std::path::Path;

/// Mode de stockage essayé.
const MODE: StorageMode = StorageMode::Disk;

/// Magasin neuf : en mode disque, dans un répertoire temporaire.
fn fresh_with(options: StoreOptions) -> Fresh {
    let directory = TempDir::new("disque");
    let store = open_with(&directory.0, options).expect("création d'un magasin en mode disque");
    Fresh::new(store, Some(directory))
}

/// Magasin durable du répertoire `path`.
fn open(path: &Path) -> Result<Store, Error> {
    open_with(path, StoreOptions::default())
}

fn open_with(path: &Path, options: StoreOptions) -> Result<Store, Error> {
    Ok(Store::from_storage(rusted_storage::open_on_disk(path, &DiskOptions::tiny())?, options))
}

/// Magasin durable du répertoire `path`, sous les réglages de stockage de l'exécutable
/// et le plus petit budget : les transactions y sont journalisées, et les fichiers
/// d'index ne changent qu'après des milliers d'écritures — sous les réglages d'essai,
/// ils changent presque à chacune.
fn open_standard(path: &Path, options: StoreOptions) -> Result<Store, Error> {
    Store::open_with(
        path,
        StoreOptions { sync: false, storage: Some(MODE), storage_memory: rusted_store::MIN_STORAGE_MEMORY, ..options },
    )
}

/// Les réglages d'essai ne sont pas un vain mot : douze triplets suffisent à créer des
/// fichiers d'index sur plusieurs niveaux, et les lectures passent par le cache.
#[test]
fn scenarios_go_through_files() {
    let store = fresh_with(StoreOptions::default());
    assert_eq!(store.storage_mode(), MODE);
    let document: String = (0..12).map(|i| format!("<http://example.org/s{}> <http://example.org/p> \"{i}\" .\n", i % 3)).collect();
    store.load_str(&document, RdfFormat::NTriples, &LoadOptions::default()).unwrap();
    let stats = store.stats();
    let disk = stats.disk.expect("mesures du mode disque");
    // Trois index du graphe par défaut et celui du dictionnaire.
    assert!(disk.run_files >= 4, "{disk:?}");
    assert!(disk.max_levels >= 2, "{disk:?}");
    assert!(disk.file_bytes > 0);
    let before = disk.io.blocks_read;
    let mut out = Vec::new();
    store.dump(&mut out, RdfFormat::NTriples, None).unwrap();
    assert_eq!(out.iter().filter(|&&byte| byte == b'\n').count(), 12);
    let after = store.stats().disk.unwrap();
    assert!(after.cache.hits + after.cache.misses > 0, "{after:?}");
    assert!(after.io.blocks_read >= before);
}
