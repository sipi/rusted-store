//! Contexte partagé par tous les fichiers d'un magasin en mode disque.

use super::cache::BlockCache;
use crate::storage::StorageError;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Budget mémoire du stockage accepté au minimum, en octets.
pub const MIN_MEMORY: u64 = 16 << 20;
/// Budget mémoire du stockage par défaut, en octets.
pub const DEFAULT_MEMORY: u64 = 256 << 20;
/// Taille visée d'un bloc de clés, en octets.
pub const DEFAULT_BLOCK_BYTES: usize = 16 * 1024;

/// Réglages d'un magasin en mode disque.
#[derive(Debug, Clone)]
pub struct DiskOptions {
    /// Budget mémoire du stockage, en octets (voir [`Tuning::from_budget`]).
    pub memory: u64,
    /// Synchronise le journal (`fsync`) à chaque validation. Sans cela, une transaction
    /// acquittée peut être perdue lors d'une panne du système (pas lors d'un simple
    /// arrêt du processus).
    pub sync: bool,
    /// Synchronise les fichiers de données avant que le manifeste ne les cite. À ne
    /// désactiver que pour des essais : sans cela, une panne du système peut laisser
    /// un magasin inutilisable.
    pub sync_files: bool,
    /// Taille du journal conservé au-delà de laquelle la validation suivante vide
    /// tous les niveaux volatils et repart d'un journal vide.
    pub checkpoint_wal_bytes: u64,
    /// Répartition du budget imposée (essais) ; à défaut, elle est dérivée de `memory`.
    pub tuning: Option<Tuning>,
    /// Taille visée d'un bloc de clés, en octets (essais : de petits blocs
    /// multiplient les blocs et les étages d'index sur de petits jeux).
    pub block_bytes: usize,
}

impl Default for DiskOptions {
    fn default() -> Self {
        Self {
            memory: DEFAULT_MEMORY,
            sync: true,
            sync_files: true,
            checkpoint_wal_bytes: 64 << 20,
            tuning: None,
            block_bytes: DEFAULT_BLOCK_BYTES,
        }
    }
}

impl DiskOptions {
    /// Réglages d'essai : niveaux d'index de deux entrées, blocs de quelques clés,
    /// transactions validées par le manifeste dès trois quads, cache de quelques blocs,
    /// aucune synchronisation. Quelques triplets suffisent alors à passer par tous les
    /// chemins du mode disque : fichiers de tranches à plusieurs niveaux, fusions,
    /// pages de texte, lectures par le cache.
    #[doc(hidden)]
    pub fn tiny() -> Self {
        Self {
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
            ..Self::default()
        }
    }
}

/// Répartition du budget mémoire du stockage (document D4, § D4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tuning {
    /// Capacité du cache de blocs, en octets.
    pub cache_bytes: usize,
    /// Nombre de niveaux d'index tenus en mémoire (niveaux volatils).
    pub memory_levels: usize,
    /// Nombre de quads en attente au-delà duquel une transaction les applique à son
    /// état de travail.
    pub pending_limit: usize,
    /// Taille des tampons de lecture et d'écriture des fusions, en octets.
    pub io_buffer: usize,
    /// Nombre de quads modifiés au-delà duquel une transaction n'est plus journalisée :
    /// elle est alors validée par le manifeste seul.
    pub log_limit: usize,
    /// Octets de texte créés au-delà desquels une transaction n'est plus journalisée.
    pub log_text_bytes: usize,
    /// Capacité du niveau 0 d'un index, en entrées.
    pub level_base: usize,
    /// Rapport de capacité entre deux niveaux successifs, en bits (4 : un facteur 16).
    pub level_fanout_bits: u32,
}

impl Tuning {
    /// Répartit un budget : un quart pour les écritures (entre 4 Mio et 256 Mio), le
    /// reste pour le cache.
    pub fn from_budget(budget: u64) -> Self {
        const MIB: u64 = 1 << 20;
        let budget = budget.max(MIN_MEMORY);
        let write = (budget / 4).clamp(4 * MIB, 256 * MIB);
        let memory_levels = if write >= 48 * MIB { 2 } else { 1 };
        // Mémoire des niveaux volatils quand ils sont pleins dans tous les index.
        let reserve = if memory_levels == 2 { 20 * MIB } else { 2 * MIB };
        // Coût transitoire d'un quad en attente pendant son application : la clé et ses
        // copies permutées et triées.
        let pending_limit = ((write - reserve) / 256).clamp(4096, 1 << 22) as usize;
        let io_buffer = (write / 64).clamp(32 * 1024, 512 * 1024) as usize;
        Self {
            cache_bytes: (budget - write) as usize,
            memory_levels,
            pending_limit,
            io_buffer,
            log_limit: pending_limit.min(1 << 20),
            log_text_bytes: (write / 4).min(16 * MIB) as usize,
            level_base: crate::lsm::BASE_CAPACITY,
            level_fanout_bits: crate::lsm::FANOUT_BITS,
        }
    }

    /// Nombre d'entrées que le niveau `level` d'un index peut contenir.
    pub fn level_capacity(&self, level: usize) -> usize {
        let shift = self.level_fanout_bits * level as u32;
        if shift >= usize::BITS || self.level_base.leading_zeros() < shift {
            usize::MAX
        } else {
            self.level_base << shift
        }
    }
}

/// Mesures d'activité des fichiers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IoStats {
    /// Blocs lus dans les fichiers (échecs du cache et lectures des fusions).
    pub blocks_read: u64,
    pub bytes_read: u64,
    pub bytes_written: u64,
}

/// Ce que partagent les fichiers d'un magasin : répertoire, cache, numérotation,
/// réglages, verrou de défaillance.
pub struct DiskContext {
    directory: PathBuf,
    cache: BlockCache,
    tuning: Tuning,
    memory: u64,
    sync: bool,
    sync_files: bool,
    checkpoint_wal_bytes: u64,
    block_bytes: usize,
    next_file: AtomicU64,
    failed: AtomicBool,
    failure: Mutex<Option<String>>,
    /// Essais : nombre d'écritures de fichier encore acceptées avant qu'elles
    /// n'échouent toutes, comme sur un disque plein (`u64::MAX` : jamais).
    writes_left: AtomicU64,
    blocks_read: AtomicU64,
    bytes_read: AtomicU64,
    bytes_written: AtomicU64,
}

impl DiskContext {
    pub fn new(directory: &Path, options: &DiskOptions) -> Self {
        let tuning = options.tuning.unwrap_or_else(|| Tuning::from_budget(options.memory));
        let block_bytes = options.block_bytes.max(64);
        Self {
            directory: directory.to_owned(),
            // Un bloc de clés tient au plus `block_bytes` octets, quelle que soit la
            // largeur des clés, suivis de sa somme de contrôle.
            cache: BlockCache::with_buffers(tuning.cache_bytes, block_bytes + 4, super::strings::PAGE),
            tuning,
            memory: options.memory.max(MIN_MEMORY),
            sync: options.sync,
            sync_files: options.sync_files,
            checkpoint_wal_bytes: options.checkpoint_wal_bytes,
            block_bytes,
            next_file: AtomicU64::new(1),
            failed: AtomicBool::new(false),
            failure: Mutex::new(None),
            writes_left: AtomicU64::new(u64::MAX),
            blocks_read: AtomicU64::new(0),
            bytes_read: AtomicU64::new(0),
            bytes_written: AtomicU64::new(0),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn cache(&self) -> &BlockCache {
        &self.cache
    }

    pub fn tuning(&self) -> &Tuning {
        &self.tuning
    }

    /// Essais : fait échouer toutes les écritures de fichier après `accepted` écritures
    /// encore réussies, comme sur un disque qui se remplit ; `None` rétablit les
    /// écritures.
    #[doc(hidden)]
    pub fn refuse_writes_after(&self, accepted: Option<u64>) {
        self.writes_left.store(accepted.unwrap_or(u64::MAX), Ordering::Release);
    }

    /// Erreur si les écritures sont refusées ; consultée avant chaque écriture de
    /// fichier.
    #[inline]
    pub(crate) fn check_write(&self) -> std::io::Result<()> {
        let left = self.writes_left.load(Ordering::Relaxed);
        if left == u64::MAX {
            return Ok(());
        }
        if left == 0 {
            return Err(std::io::Error::other("écriture refusée (panne simulée)"));
        }
        self.writes_left.store(left - 1, Ordering::Relaxed);
        Ok(())
    }

    /// Budget mémoire du stockage, en octets.
    pub fn memory_budget(&self) -> u64 {
        self.memory
    }

    /// Vrai si le journal est synchronisé à chaque validation.
    pub fn sync(&self) -> bool {
        self.sync
    }

    /// Vrai si les fichiers de données sont synchronisés avant d'être cités par le
    /// manifeste.
    pub fn sync_files(&self) -> bool {
        self.sync_files
    }

    /// Taille du journal conservé au-delà de laquelle une validation vide tous les
    /// niveaux volatils.
    pub fn checkpoint_wal_bytes(&self) -> u64 {
        self.checkpoint_wal_bytes
    }

    /// Nombre de clés de `width` composants par bloc.
    pub fn keys_per_block(&self, width: usize) -> usize {
        (self.block_bytes / (8 * width)).max(2)
    }

    /// Réserve un numéro de fichier ; aucun numéro n'est attribué deux fois.
    pub fn allocate_file(&self) -> u64 {
        self.next_file.fetch_add(1, Ordering::Relaxed)
    }

    /// Prochain numéro de fichier (pour le manifeste).
    pub fn next_file(&self) -> u64 {
        self.next_file.load(Ordering::Relaxed)
    }

    /// Reprend la numérotation au-delà de `next` (ouverture d'un magasin existant).
    pub fn reserve_files_below(&self, next: u64) {
        self.next_file.fetch_max(next, Ordering::Relaxed);
    }

    /// Chemin de la tranche triée de numéro `id`.
    pub fn run_path(&self, id: u64) -> PathBuf {
        self.directory.join(run_name(id))
    }

    /// Arme le verrou de défaillance : une lecture a échoué pendant un parcours, dont
    /// le résultat est donc incomplet. Seule la première erreur est conservée.
    pub fn fail(&self, error: &StorageError) {
        let mut failure = self.failure.lock().unwrap_or_else(|e| e.into_inner());
        if failure.is_none() {
            *failure = Some(error.to_string());
        }
        self.failed.store(true, Ordering::Release);
    }

    /// Erreur si une lecture a échoué depuis l'ouverture du magasin.
    pub fn health(&self) -> Result<(), StorageError> {
        if !self.failed.load(Ordering::Acquire) {
            return Ok(());
        }
        let failure = self.failure.lock().unwrap_or_else(|e| e.into_inner());
        Err(StorageError::Corrupted(format!(
            "lecture impossible dans le répertoire de données ({}) ; le magasin doit être rouvert",
            failure.as_deref().unwrap_or("cause inconnue")
        )))
    }

    pub(crate) fn count_read(&self, blocks: u64, bytes: u64) {
        self.blocks_read.fetch_add(blocks, Ordering::Relaxed);
        self.bytes_read.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(crate) fn count_written(&self, bytes: u64) {
        self.bytes_written.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn io_stats(&self) -> IoStats {
        IoStats {
            blocks_read: self.blocks_read.load(Ordering::Relaxed),
            bytes_read: self.bytes_read.load(Ordering::Relaxed),
            bytes_written: self.bytes_written.load(Ordering::Relaxed),
        }
    }
}

/// Nom du fichier de la tranche triée de numéro `id`.
pub fn run_name(id: u64) -> String {
    format!("run-{id:08}.dat")
}

/// Numéro de la tranche triée dont `name` est le nom de fichier.
pub fn parse_run_name(name: &str) -> Option<u64> {
    name.strip_prefix("run-")?.strip_suffix(".dat")?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_is_split_between_cache_and_writes() {
        const MIB: usize = 1 << 20;
        let t = Tuning::from_budget(16 << 20);
        assert_eq!((t.cache_bytes, t.memory_levels, t.pending_limit), (12 * MIB, 1, 8192));
        let t = Tuning::from_budget(64 << 20);
        assert_eq!((t.cache_bytes, t.memory_levels, t.pending_limit), (48 * MIB, 1, 57_344));
        let t = Tuning::from_budget(256 << 20);
        assert_eq!((t.cache_bytes, t.memory_levels, t.pending_limit), (192 * MIB, 2, 180_224));
        let t = Tuning::from_budget(4 << 30);
        assert_eq!((t.cache_bytes, t.memory_levels, t.io_buffer), (4096 * MIB - 256 * MIB, 2, 512 * 1024));
        // En deçà du minimum, le minimum s'applique.
        assert_eq!(Tuning::from_budget(1), Tuning::from_budget(MIN_MEMORY));
        // Limites de journalisation : celles du mode mémoire au plus.
        let t = Tuning::from_budget(16 << 20);
        assert_eq!((t.log_limit, t.log_text_bytes), (8192, MIB));
        let t = Tuning::from_budget(8 << 30);
        assert_eq!((t.pending_limit, t.log_limit, t.log_text_bytes), (966_656, 966_656, 16 * MIB));
        // Capacités des niveaux : celles du mode mémoire.
        assert_eq!((t.level_capacity(0), t.level_capacity(1), t.level_capacity(3)), (4096, 65_536, 16_777_216));
        assert_eq!(t.level_capacity(40), usize::MAX);
    }

    #[test]
    fn run_names_round_trip() {
        assert_eq!(run_name(42), "run-00000042.dat");
        assert_eq!(parse_run_name("run-00000042.dat"), Some(42));
        assert_eq!(parse_run_name(&run_name(123_456_789_012)), Some(123_456_789_012));
        assert_eq!(parse_run_name("run-x.dat"), None);
        assert_eq!(parse_run_name("wal-1.log"), None);
    }

    #[test]
    fn failure_latch_keeps_the_first_error() {
        let context = DiskContext::new(Path::new("/nulle-part"), &DiskOptions::default());
        assert!(context.health().is_ok());
        context.fail(&StorageError::Corrupted("bloc 3".into()));
        context.fail(&StorageError::Corrupted("bloc 9".into()));
        let message = context.health().unwrap_err().to_string();
        assert!(message.contains("bloc 3") && !message.contains("bloc 9"), "{message}");
    }
}
