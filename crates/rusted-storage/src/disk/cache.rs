//! Cache de blocs à capacité fixe.
//!
//! Le cache conserve les blocs de fichier lus récemment : blocs de clés décodés et
//! pages de texte validées. Sa capacité, en octets, est la part « cache » du budget
//! mémoire du stockage.
//!
//! * La clé est (numéro de fichier, numéro de bloc). Un numéro de fichier n'est jamais
//!   réutilisé : une entrée ne peut pas désigner un autre contenu.
//! * Le cache est découpé en fragments indépendants, chacun protégé par son verrou,
//!   tenu le temps d'une recherche ou d'un dépôt.
//! * Le remplacement est « à horloge » : chaque entrée porte un bit de référence, mis à
//!   chaque lecture ; l'aiguille libère la première entrée dont le bit est nul et
//!   efface ceux qu'elle croise. Une entrée neuve entre avec un bit nul, si bien qu'un
//!   long parcours séquentiel ne chasse pas les blocs souvent lus.
//!
//! Un bloc sorti du cache reste vivant tant qu'un lecteur en garde une référence.

use crate::hash::{FastMap, mix};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Contenu d'une entrée du cache.
#[derive(Clone)]
pub enum Block {
    /// Bloc de clés décodé : les composants des clés, à la suite.
    Keys(Arc<[u64]>),
    /// Page de texte du dictionnaire (UTF-8 validé).
    Text(Arc<str>),
}

impl Block {
    /// Octets occupés par le contenu.
    pub fn bytes(&self) -> usize {
        match self {
            Block::Keys(keys) => keys.len() * 8,
            Block::Text(text) => text.len(),
        }
    }
}

/// Mémoire d'une entrée en plus de son contenu : en-tête de l'allocation partagée,
/// case du fragment, entrée de la table de hachage.
const ENTRY_OVERHEAD: usize = 96;
const SHARDS: usize = 16;

struct Slot {
    key: (u64, u64),
    block: Option<Block>,
    bytes: usize,
    referenced: bool,
}

struct Shard {
    map: FastMap<(u64, u64), usize>,
    slots: Vec<Slot>,
    free: Vec<usize>,
    hand: usize,
    bytes: usize,
    capacity: usize,
}

impl Shard {
    fn new(capacity: usize) -> Self {
        Self { map: FastMap::default(), slots: Vec::new(), free: Vec::new(), hand: 0, bytes: 0, capacity }
    }

    fn release(&mut self, index: usize) {
        let slot = &mut self.slots[index];
        if slot.block.take().is_some() {
            self.bytes -= slot.bytes;
            self.map.remove(&slot.key);
            self.free.push(index);
        }
    }

    /// Libère des entrées jusqu'à revenir sous la capacité ; renvoie leur nombre.
    fn evict(&mut self) -> u64 {
        let mut evicted = 0;
        // Deux tours suffisent : le premier efface les bits, le second libère.
        let mut steps = self.slots.len() * 2 + 1;
        while self.bytes > self.capacity && steps > 0 && !self.slots.is_empty() {
            steps -= 1;
            let index = self.hand;
            self.hand = (self.hand + 1) % self.slots.len();
            let slot = &mut self.slots[index];
            if slot.block.is_none() {
                continue;
            }
            if slot.referenced {
                slot.referenced = false;
                continue;
            }
            self.release(index);
            evicted += 1;
        }
        evicted
    }
}

/// Mesures d'activité du cache.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub capacity: u64,
    pub bytes: u64,
    pub entries: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

/// Cache de blocs partagé par tous les fichiers d'un magasin.
pub struct BlockCache {
    shards: Box<[Mutex<Shard>]>,
    capacity: usize,
    hits: AtomicU64,
    misses: AtomicU64,
    evictions: AtomicU64,
}

impl BlockCache {
    /// Crée un cache d'au plus `capacity` octets. Une capacité nulle désactive le
    /// cache : tout bloc est relu à chaque accès.
    pub fn new(capacity: usize) -> Self {
        let per_shard = capacity / SHARDS;
        Self {
            shards: (0..SHARDS).map(|_| Mutex::new(Shard::new(per_shard))).collect(),
            capacity,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
        }
    }

    fn shard(&self, file: u64, number: u64) -> std::sync::MutexGuard<'_, Shard> {
        let index = mix(file.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ number) as usize % SHARDS;
        self.shards[index].lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Bloc `number` du fichier `file`, s'il est dans le cache.
    pub fn get(&self, file: u64, number: u64) -> Option<Block> {
        if self.capacity == 0 {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let mut shard = self.shard(file, number);
        let found = shard.map.get(&(file, number)).copied();
        match found {
            Some(index) => {
                let slot = &mut shard.slots[index];
                slot.referenced = true;
                let block = slot.block.clone();
                drop(shard);
                self.hits.fetch_add(1, Ordering::Relaxed);
                block
            }
            None => {
                drop(shard);
                self.misses.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    /// Dépose un bloc ; le plus ancien contenu non relu cède la place au besoin.
    pub fn insert(&self, file: u64, number: u64, block: Block) {
        if self.capacity == 0 {
            return;
        }
        let bytes = block.bytes() + ENTRY_OVERHEAD;
        let mut shard = self.shard(file, number);
        if bytes > shard.capacity {
            // Trop gros pour un fragment : le bloc n'est pas conservé.
            return;
        }
        let key = (file, number);
        if let Some(&index) = shard.map.get(&key) {
            let old = std::mem::replace(&mut shard.slots[index].bytes, bytes);
            shard.slots[index].block = Some(block);
            shard.bytes = shard.bytes - old + bytes;
        } else {
            let slot = Slot { key, block: Some(block), bytes, referenced: false };
            let index = match shard.free.pop() {
                Some(index) => {
                    shard.slots[index] = slot;
                    index
                }
                None => {
                    shard.slots.push(slot);
                    shard.slots.len() - 1
                }
            };
            shard.map.insert(key, index);
            shard.bytes += bytes;
        }
        let evicted = shard.evict();
        drop(shard);
        if evicted > 0 {
            self.evictions.fetch_add(evicted, Ordering::Relaxed);
        }
    }

    /// Retire les blocs d'un fichier (fichier supprimé).
    pub fn forget_file(&self, file: u64) {
        for shard in self.shards.iter() {
            let mut shard = shard.lock().unwrap_or_else(|e| e.into_inner());
            let indexes: Vec<usize> =
                shard.map.iter().filter(|(key, _)| key.0 == file).map(|(_, &index)| index).collect();
            for index in indexes {
                shard.release(index);
            }
        }
    }

    /// Capacité, en octets.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn stats(&self) -> CacheStats {
        let (mut bytes, mut entries) = (0u64, 0u64);
        for shard in self.shards.iter() {
            let shard = shard.lock().unwrap_or_else(|e| e.into_inner());
            bytes += shard.bytes as u64;
            entries += shard.map.len() as u64;
        }
        CacheStats {
            capacity: self.capacity as u64,
            bytes,
            entries,
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(n: usize, value: u64) -> Block {
        Block::Keys(vec![value; n].into())
    }

    fn value(block: Option<Block>) -> Option<u64> {
        match block? {
            Block::Keys(keys) => keys.first().copied(),
            Block::Text(_) => None,
        }
    }

    #[test]
    fn stores_and_returns_blocks() {
        let cache = BlockCache::new(1 << 20);
        assert!(cache.get(1, 0).is_none());
        cache.insert(1, 0, keys(100, 7));
        cache.insert(2, 0, keys(100, 8));
        cache.insert(1, 1, Block::Text("texte".into()));
        assert_eq!(value(cache.get(1, 0)), Some(7));
        assert_eq!(value(cache.get(2, 0)), Some(8));
        assert!(matches!(cache.get(1, 1), Some(Block::Text(text)) if &*text == "texte"));
        // Un second dépôt remplace le premier.
        cache.insert(1, 0, keys(50, 9));
        assert_eq!(value(cache.get(1, 0)), Some(9));
        let stats = cache.stats();
        assert_eq!((stats.entries, stats.hits, stats.misses), (3, 4, 1));
        assert_eq!(stats.bytes as usize, 50 * 8 + 100 * 8 + 5 + 3 * ENTRY_OVERHEAD);
        cache.forget_file(1);
        assert!(cache.get(1, 0).is_none() && cache.get(1, 1).is_none());
        assert_eq!(value(cache.get(2, 0)), Some(8));
        assert_eq!(cache.stats().entries, 1);
    }

    #[test]
    fn stays_under_its_capacity() {
        let capacity = 64 * 1024;
        let cache = BlockCache::new(capacity);
        for number in 0..2000u64 {
            cache.insert(3, number, keys(128, number));
            assert!(cache.stats().bytes as usize <= capacity, "capacité dépassée au bloc {number}");
        }
        let stats = cache.stats();
        assert!(stats.evictions > 1000 && stats.entries < 100, "{stats:?}");
        // Les derniers blocs déposés sont encore là pour l'essentiel.
        let recent = (1990..2000).filter(|&n| cache.get(3, n).is_some()).count();
        assert!(recent >= 5, "{recent} blocs récents conservés");
    }

    #[test]
    fn blocks_read_again_survive_a_scan() {
        let cache = BlockCache::new(64 * 1024);
        // Dix blocs chauds, relus sans cesse, pendant qu'un parcours dépose 5 000 blocs.
        for hot in 0..10u64 {
            cache.insert(1, hot, keys(64, hot));
        }
        for number in 0..5000u64 {
            for hot in 0..10u64 {
                if cache.get(1, hot).is_none() {
                    cache.insert(1, hot, keys(64, hot));
                }
            }
            cache.insert(2, number, keys(64, number));
        }
        let kept = (0..10).filter(|&hot| cache.get(1, hot).is_some()).count();
        assert_eq!(kept, 10, "les blocs relus doivent rester");
    }

    #[test]
    fn zero_capacity_keeps_nothing() {
        let cache = BlockCache::new(0);
        cache.insert(1, 0, keys(10, 1));
        assert!(cache.get(1, 0).is_none());
        assert_eq!(cache.stats().entries, 0);
    }

    #[test]
    fn oversized_blocks_are_not_kept() {
        let cache = BlockCache::new(16 * 1024);
        cache.insert(1, 0, keys(4096, 1));
        assert!(cache.get(1, 0).is_none());
        cache.insert(1, 1, keys(8, 2));
        assert_eq!(value(cache.get(1, 1)), Some(2));
    }

    #[test]
    fn concurrent_readers_and_writers() {
        let cache = Arc::new(BlockCache::new(256 * 1024));
        std::thread::scope(|scope| {
            for thread in 0..4u64 {
                let cache = Arc::clone(&cache);
                scope.spawn(move || {
                    for i in 0..20_000u64 {
                        let number = (i * 7 + thread) % 500;
                        match cache.get(9, number) {
                            Some(block) => assert_eq!(value(Some(block)), Some(number)),
                            None => cache.insert(9, number, keys(32, number)),
                        }
                    }
                });
            }
        });
        let stats = cache.stats();
        assert!(stats.bytes <= stats.capacity && stats.hits > 0, "{stats:?}");
    }
}
