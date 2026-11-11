//! Magasins des tests : en mémoire (par défaut), ou en mode disque dans des
//! répertoires temporaires.
//!
//! En mode disque, le moteur de stockage est réglé pour que les quelques triplets d'un
//! test passent réellement par les fichiers : niveaux d'index de deux entrées, blocs de
//! quelques clés, transactions validées par le manifeste dès trois quads, cache de
//! quelques blocs. [`TestStorage::reopen`] ferme le magasin et le rouvre : ce qu'un test
//! lit ensuite vient des fichiers.

use rusted_storage::{DiskOptions, Storage, Tuning};
use rusted_store::{StorageMode, Store, StoreOptions};
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// Fabrique des magasins d'une campagne de tests.
#[derive(Default)]
pub struct Stores {
    /// Mode disque : répertoire sous lequel chaque magasin reçoit le sien.
    scratch: Option<PathBuf>,
    next: AtomicU64,
}

impl Stores {
    /// Magasins en mémoire.
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Magasins en mode disque, chacun dans un sous-répertoire d'un répertoire
    /// temporaire propre à cette fabrique, supprimé avec elle.
    pub fn on_disk() -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let scratch = std::env::temp_dir().join(format!(
            "rusted-testsuite-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).map_err(|e| format!("{} : {e}", scratch.display()))?;
        Ok(Self { scratch: Some(scratch), next: AtomicU64::new(0) })
    }

    /// Vrai si les magasins sont créés en mode disque.
    pub fn is_on_disk(&self) -> bool {
        self.scratch.is_some()
    }

    /// Nombre de magasins créés en mode disque jusqu'ici.
    pub fn created_on_disk(&self) -> u64 {
        self.next.load(Ordering::Relaxed)
    }

    fn directory(&self) -> Option<PathBuf> {
        let scratch = self.scratch.as_ref()?;
        Some(scratch.join(format!("m{}", self.next.fetch_add(1, Ordering::Relaxed))))
    }

    /// Magasin vide, vu par le moteur de stockage.
    pub fn storage(&self) -> Result<TestStorage, String> {
        match self.directory() {
            None => Ok(TestStorage { storage: Some(Storage::new()), directory: None }),
            Some(directory) => {
                let storage = open(&directory)?;
                Ok(TestStorage { storage: Some(storage), directory: Some(directory) })
            }
        }
    }

    /// Magasin vide, vu par la façade ; le second élément supprime son répertoire quand
    /// il est abandonné.
    pub fn store(&self) -> Result<(Store, Option<Scratch>), String> {
        match self.directory() {
            None => Ok((Store::new(), None)),
            Some(directory) => {
                let options = StoreOptions {
                    storage: Some(StorageMode::Disk),
                    storage_memory: rusted_store::MIN_STORAGE_MEMORY,
                    sync: false,
                    ..StoreOptions::default()
                };
                let store = Store::open_with(&directory, options).map_err(|e| e.to_string())?;
                Ok((store, Some(Scratch(directory))))
            }
        }
    }
}

impl Drop for Stores {
    fn drop(&mut self) {
        if let Some(scratch) = &self.scratch {
            let _ = std::fs::remove_dir_all(scratch);
        }
    }
}

/// Réglages qui font passer de très petits jeux de données par les fichiers.
fn options() -> DiskOptions {
    DiskOptions {
        sync: false,
        sync_files: false,
        tuning: Some(Tuning {
            cache_bytes: 16 * 1024,
            memory_levels: 1,
            pending_limit: 4,
            io_buffer: 4096,
            log_limit: 2,
            log_text_bytes: 256,
            level_base: 2,
            level_fanout_bits: 1,
        }),
        block_bytes: 128,
        ..DiskOptions::default()
    }
}

fn open(directory: &std::path::Path) -> Result<Storage, String> {
    rusted_storage::open_on_disk(directory, &options()).map_err(|e| format!("{} : {e}", directory.display()))
}

/// Répertoire supprimé quand la valeur est abandonnée.
pub struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Magasin d'un test ; en mode disque, son répertoire est supprimé avec lui.
pub struct TestStorage {
    storage: Option<Storage>,
    directory: Option<PathBuf>,
}

impl TestStorage {
    /// En mode disque : ferme le magasin et le rouvre, de sorte que la suite du test
    /// lise ses données dans les fichiers. Sans effet en mémoire.
    pub fn reopen(mut self) -> Result<Self, String> {
        if let Some(directory) = self.directory.clone() {
            // Une lecture défaillante aurait pu passer inaperçue jusqu'ici.
            self.health()?;
            self.storage = None;
            self.storage = Some(open(&directory)?);
        }
        Ok(self)
    }

    /// En mode disque : erreur si une lecture de fichier a échoué.
    pub fn health(&self) -> Result<(), String> {
        self.deref().health().map_err(|e| e.to_string())
    }
}

impl Deref for TestStorage {
    type Target = Storage;

    fn deref(&self) -> &Storage {
        self.storage.as_ref().expect("magasin ouvert")
    }
}

impl Drop for TestStorage {
    fn drop(&mut self) {
        self.storage = None;
        if let Some(directory) = &self.directory {
            let _ = std::fs::remove_dir_all(directory);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusted_model::{GraphName, Literal, NamedNode, Quad, Subject, Term};

    fn quads(count: usize) -> Vec<Quad> {
        (0..count)
            .map(|i| Quad {
                subject: Subject::NamedNode(NamedNode::new_unchecked(format!("http://example.org/s{}", i % 5))),
                predicate: NamedNode::new_unchecked(format!("http://example.org/p{}", i % 3)),
                object: Term::Literal(Literal::new_simple(format!("valeur {i}"))),
                graph_name: if i % 4 == 0 {
                    GraphName::NamedNode(NamedNode::new_unchecked("http://example.org/g"))
                } else {
                    GraphName::DefaultGraph
                },
            })
            .collect()
    }

    /// Le mode disque du harnais n'est pas un vain mot : une vingtaine de quads
    /// suffisent à créer des fichiers d'index, et un magasin rouvert les relit.
    #[test]
    fn disk_stores_go_through_files() {
        let stores = Stores::on_disk().unwrap();
        assert!(stores.is_on_disk());
        let storage = stores.storage().unwrap();
        crate::sparql_eval::insert_quads(&storage, &quads(20), None).unwrap();
        let before = crate::sparql_eval::store_quads(&storage);
        assert_eq!(before.len(), 20);
        let stats = storage.disk_stats().expect("magasin en mode disque");
        // Trois index du graphe par défaut, six des graphes nommés, le dictionnaire.
        assert!(stats.run_files >= 10, "{stats:?}");
        assert!(stats.max_levels >= 2, "{stats:?}");
        let directory = storage.directory.clone().unwrap();
        assert!(directory.join("MANIFEST").exists());

        let storage = storage.reopen().unwrap();
        let fresh = storage.disk_stats().unwrap();
        assert_eq!(fresh.io.blocks_read, 0, "rien n'est lu avant la première requête : {fresh:?}");
        let mut after: Vec<String> = crate::sparql_eval::store_quads(&storage).iter().map(Quad::to_string).collect();
        let mut expected: Vec<String> = before.iter().map(Quad::to_string).collect();
        after.sort();
        expected.sort();
        assert_eq!(after, expected);
        let read = storage.disk_stats().unwrap();
        assert!(read.io.blocks_read > 0 && read.cache.misses > 0, "{read:?}");
        storage.health().unwrap();
        assert_eq!(stores.created_on_disk(), 1);
        // Le répertoire d'un magasin disparaît avec lui, celui de la fabrique avec elle.
        drop(storage);
        assert!(!directory.exists());
        let scratch = stores.scratch.clone().unwrap();
        drop(stores);
        assert!(!scratch.exists());

        // En mémoire, rien de tout cela.
        let stores = Stores::in_memory();
        let storage = stores.storage().unwrap();
        crate::sparql_eval::insert_quads(&storage, &quads(20), None).unwrap();
        assert!(storage.disk_stats().is_none());
        let storage = storage.reopen().unwrap();
        assert_eq!(crate::sparql_eval::store_quads(&storage).len(), 20);
        assert_eq!(stores.created_on_disk(), 0);
    }

    #[test]
    fn facade_stores_follow_the_mode() {
        let stores = Stores::on_disk().unwrap();
        let (store, scratch) = stores.store().unwrap();
        assert_eq!(store.storage_mode(), StorageMode::Disk);
        let directory = scratch.as_ref().unwrap().0.clone();
        assert!(directory.join("MANIFEST").exists());
        drop(store);
        drop(scratch);
        assert!(!directory.exists());
        let (store, scratch) = Stores::in_memory().store().unwrap();
        assert!(store.storage_mode() == StorageMode::Memory && scratch.is_none());
    }
}
