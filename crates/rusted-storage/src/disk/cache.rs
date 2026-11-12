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
//!
//! # Tampons réemployés
//!
//! Le tampon d'un bloc abandonné par son dernier détenteur n'est pas rendu à
//! l'allocateur : il rejoint une réserve ([`Buffers`]) où la lecture suivante le
//! reprend, quel que soit le fil et quelle que soit la nature du bloc — blocs de clés et
//! pages de texte ont la même taille et se tiennent dans les mêmes tampons d'octets.
//! Sans cela, un bloc lu par un fil et chassé par un autre ferait passer sa mémoire d'une
//! réserve de l'allocateur du système à une autre (il en tient une par fil), et la
//! mémoire résidente du cache croîtrait avec le nombre de fils : mesuré, jusqu'à une
//! capacité de cache par fil. Le cache et sa réserve tiennent ensemble dans la capacité.

use crate::hash::{FastMap, mix};
use crate::lsm::Key;
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Tampons de la réserve gardés quoi qu'il arrive : de quoi servir les lectures
/// simultanées quand le cache est plein.
const SPARE_FLOOR: usize = 32;
/// En deçà de cette capacité (essais), la réserve n'est pas déduite de la capacité.
const RESERVE_FROM: usize = 8 << 20;

/// Réserve des tampons de blocs, et comptes du cache.
///
/// La réserve tient des tampons de deux gabarits : celui d'un bloc de clés et celui
/// d'une page de texte. Sous les réglages de l'exécutable, les deux sont de 16 Kio et
/// n'en font qu'un : un tampon libéré par un bloc de clés sert aussi bien à une page de
/// texte. (Sous les très petits blocs des essais, les deux gabarits restent distincts.)
pub struct Buffers {
    /// Capacités, en octets, du tampon d'un bloc de clés et de celui d'une page de texte.
    sizes: [usize; 2],
    /// Tampons que la réserve garde toujours, par gabarit.
    floors: [usize; 2],
    /// Capacité du cache, en octets.
    capacity: usize,
    /// Octets des blocs présents dans le cache.
    cached: AtomicUsize,
    /// Octets des tampons en réserve.
    spare: AtomicUsize,
    /// Tampons demandés à l'allocateur faute de tampon en réserve.
    allocations: AtomicU64,
    /// Tampons en réserve, par gabarit (le second reste vide quand les gabarits sont
    /// confondus).
    lists: [Mutex<Vec<Vec<u8>>>; 2],
}

/// Gabarit des blocs de clés.
const KEYS: usize = 0;
/// Gabarit des pages de texte.
const TEXT: usize = 1;

impl Buffers {
    fn new(capacity: usize, key_bytes: usize, text_bytes: usize) -> Self {
        // Des gabarits voisins n'en font qu'un, le plus grand.
        let (mut key_bytes, mut text_bytes) = (key_bytes.max(1), text_bytes.max(1));
        if key_bytes.abs_diff(text_bytes) <= key_bytes.min(text_bytes) / 8 {
            key_bytes = key_bytes.max(text_bytes);
            text_bytes = key_bytes;
        }
        // La capacité qu'un tampon neuf reçoit réellement : c'est elle qui fait
        // reconnaître, à son retour, un tampon du gabarit.
        let sizes = [Vec::<u8>::with_capacity(key_bytes).capacity(), Vec::<u8>::with_capacity(text_bytes).capacity()];
        let floor = |bytes: usize| (capacity / 16 / bytes).clamp(1, SPARE_FLOOR);
        Self {
            sizes,
            floors: [floor(sizes[KEYS]), if sizes[KEYS] == sizes[TEXT] { 0 } else { floor(sizes[TEXT]) }],
            capacity,
            cached: AtomicUsize::new(0),
            spare: AtomicUsize::new(0),
            allocations: AtomicU64::new(0),
            lists: [Mutex::new(Vec::new()), Mutex::new(Vec::new())],
        }
    }

    /// Liste où se rangent les tampons du gabarit `kind`.
    fn list(&self, kind: usize) -> usize {
        if self.sizes[KEYS] == self.sizes[TEXT] { KEYS } else { kind }
    }

    /// Octets que la réserve peut toujours garder en plus des blocs du cache.
    fn reserve(&self) -> usize {
        self.floors[KEYS] * self.sizes[KEYS] + self.floors[TEXT] * self.sizes[TEXT]
    }

    /// Octets des tampons en réserve.
    pub fn spare_bytes(&self) -> usize {
        self.spare.load(Ordering::Relaxed)
    }

    fn take(&self, kind: usize) -> Vec<u8> {
        let spare = self.lists[self.list(kind)].lock().unwrap_or_else(|e| e.into_inner()).pop();
        match spare {
            Some(buffer) => {
                self.spare.fetch_sub(self.sizes[kind], Ordering::Relaxed);
                buffer
            }
            None => {
                self.allocations.fetch_add(1, Ordering::Relaxed);
                Vec::with_capacity(self.sizes[kind])
            }
        }
    }

    /// Tampon vide, de la capacité d'un bloc de clés suivi de sa somme de contrôle.
    pub fn take_keys(&self) -> Vec<u8> {
        self.take(KEYS)
    }

    /// Tampon vide, de la capacité d'une page de texte.
    pub fn take_text(&self) -> Vec<u8> {
        self.take(TEXT)
    }

    /// Reprend un tampon abandonné, s'il est d'un gabarit. La réserve le garde toujours
    /// jusqu'à son plancher, et au-delà tant que le cache et sa réserve tiennent dans la
    /// capacité (ce qui retient les tampons d'un fichier retiré du cache d'un seul coup).
    fn give(&self, mut buffer: Vec<u8>) {
        let kind = if buffer.capacity() == self.sizes[KEYS] {
            KEYS
        } else if buffer.capacity() == self.sizes[TEXT] {
            TEXT
        } else {
            return;
        };
        let bytes = self.sizes[kind];
        let mut list = self.lists[self.list(kind)].lock().unwrap_or_else(|e| e.into_inner());
        if list.len() < self.floors[self.list(kind)]
            || self.cached.load(Ordering::Relaxed) + self.spare.load(Ordering::Relaxed) + bytes <= self.capacity
        {
            buffer.clear();
            list.push(buffer);
            self.spare.fetch_add(bytes, Ordering::Relaxed);
        }
    }
}

struct KeysInner {
    /// Les composants des clés, à la suite, en mots de 64 bits petit-boutistes : les
    /// octets du fichier, tels quels.
    bytes: Vec<u8>,
    buffers: Option<Arc<Buffers>>,
}

impl Drop for KeysInner {
    fn drop(&mut self) {
        if let Some(buffers) = self.buffers.take() {
            buffers.give(std::mem::take(&mut self.bytes));
        }
    }
}

/// Bloc de clés, partagé.
#[derive(Clone)]
pub struct KeyBlock(Arc<KeysInner>);

impl KeyBlock {
    /// Bloc dont le tampon rejoindra la réserve à l'abandon de sa dernière référence.
    /// `bytes` porte les composants des clés en mots de 64 bits petit-boutistes.
    pub fn pooled(bytes: Vec<u8>, buffers: &Arc<Buffers>) -> Self {
        debug_assert_eq!(bytes.len() % 8, 0);
        Self(Arc::new(KeysInner { bytes, buffers: Some(Arc::clone(buffers)) }))
    }

    /// Bloc des mots `words`, dont le tampon sera rendu à l'allocateur.
    pub fn detached(words: &[u64]) -> Self {
        let bytes = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        Self(Arc::new(KeysInner { bytes, buffers: None }))
    }

    /// Nombre de clés de `N` composants.
    #[inline]
    pub fn count<const N: usize>(&self) -> usize {
        self.0.bytes.len() / (N * 8)
    }

    /// Clé de rang `index`.
    #[inline]
    pub fn key<const N: usize>(&self, index: usize) -> Key<N> {
        let bytes = &self.0.bytes[index * N * 8..(index + 1) * N * 8];
        let mut key = [0u64; N];
        for (word, chunk) in key.iter_mut().zip(bytes.chunks_exact(8)) {
            *word = u64::from_le_bytes(chunk.try_into().expect("mot de 8 octets"));
        }
        key
    }

    /// Nombre de clés, à partir du rang `from`, qui vérifient `before`, supposé vrai sur
    /// un préfixe.
    #[inline]
    pub fn partition<const N: usize>(&self, from: usize, mut before: impl FnMut(&Key<N>) -> bool) -> usize {
        let (mut low, mut high) = (from, self.count::<N>());
        while low < high {
            let middle = (low + high) / 2;
            if before(&self.key(middle)) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low - from
    }
}

struct TextInner {
    text: String,
    buffers: Option<Arc<Buffers>>,
}

impl Drop for TextInner {
    fn drop(&mut self) {
        if let Some(buffers) = self.buffers.take() {
            buffers.give(std::mem::take(&mut self.text).into_bytes());
        }
    }
}

/// Page de texte du dictionnaire (UTF-8 validé), partagée.
#[derive(Clone)]
pub struct TextPage(Arc<TextInner>);

impl TextPage {
    /// Page dont le tampon rejoindra la réserve à l'abandon de sa dernière référence.
    pub fn pooled(text: String, buffers: &Arc<Buffers>) -> Self {
        Self(Arc::new(TextInner { text, buffers: Some(Arc::clone(buffers)) }))
    }

    /// Page dont le tampon sera rendu à l'allocateur.
    pub fn detached(text: String) -> Self {
        Self(Arc::new(TextInner { text, buffers: None }))
    }
}

impl Deref for TextPage {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        &self.0.text
    }
}

/// Contenu d'une entrée du cache.
#[derive(Clone)]
pub enum Block {
    /// Bloc de clés.
    Keys(KeyBlock),
    /// Page de texte du dictionnaire.
    Text(TextPage),
}

impl Block {
    /// Octets de mémoire occupés par le contenu : la capacité de son tampon.
    pub fn bytes(&self) -> usize {
        match self {
            Block::Keys(keys) => keys.0.bytes.capacity(),
            Block::Text(text) => text.0.text.capacity(),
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
    buffers: Arc<Buffers>,
}

impl Shard {
    fn new(capacity: usize, buffers: &Arc<Buffers>) -> Self {
        Self {
            map: FastMap::default(),
            slots: Vec::new(),
            free: Vec::new(),
            hand: 0,
            bytes: 0,
            capacity,
            buffers: Arc::clone(buffers),
        }
    }

    fn release(&mut self, index: usize) {
        let slot = &mut self.slots[index];
        if let Some(block) = slot.block.take() {
            self.bytes -= slot.bytes;
            // Le compte du cache baisse avant que le tampon ne se présente à la réserve.
            self.buffers.cached.fetch_sub(slot.bytes, Ordering::Relaxed);
            self.map.remove(&slot.key);
            self.free.push(index);
            drop(block);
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
    /// Octets des blocs présents dans le cache.
    pub bytes: u64,
    /// Octets des tampons vides tenus en réserve pour les prochaines lectures.
    pub spare: u64,
    /// Tampons demandés à l'allocateur depuis l'ouverture ; les autres lectures ont
    /// réemployé un tampon.
    pub allocations: u64,
    pub entries: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

/// Cache de blocs partagé par tous les fichiers d'un magasin.
pub struct BlockCache {
    shards: Box<[Mutex<Shard>]>,
    capacity: usize,
    buffers: Arc<Buffers>,
    hits: AtomicU64,
    misses: AtomicU64,
    evictions: AtomicU64,
}

impl BlockCache {
    /// Crée un cache d'au plus `capacity` octets, pour des blocs de la taille par
    /// défaut. Une capacité nulle désactive le cache : tout bloc est relu à chaque
    /// accès.
    pub fn new(capacity: usize) -> Self {
        Self::with_buffers(capacity, super::context::DEFAULT_BLOCK_BYTES + 4, super::strings::PAGE)
    }

    /// Crée un cache d'au plus `capacity` octets, dont la réserve tient des tampons de
    /// `key_bytes` octets (un bloc de clés et sa somme de contrôle) et de `text_bytes`
    /// octets (une page de texte).
    pub fn with_buffers(capacity: usize, key_bytes: usize, text_bytes: usize) -> Self {
        let buffers = Arc::new(Buffers::new(capacity, key_bytes, text_bytes));
        // Le plancher de la réserve est pris sur la capacité.
        let reserve = if capacity >= RESERVE_FROM { buffers.reserve() } else { 0 };
        let per_shard = (capacity - reserve) / SHARDS;
        Self {
            shards: (0..SHARDS).map(|_| Mutex::new(Shard::new(per_shard, &buffers))).collect(),
            capacity,
            buffers,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
        }
    }

    /// Réserve des tampons de blocs.
    pub fn buffers(&self) -> &Arc<Buffers> {
        &self.buffers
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
        self.buffers.cached.fetch_add(bytes, Ordering::Relaxed);
        if let Some(&index) = shard.map.get(&key) {
            let old = std::mem::replace(&mut shard.slots[index].bytes, bytes);
            self.buffers.cached.fetch_sub(old, Ordering::Relaxed);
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
            spare: self.buffers.spare_bytes() as u64,
            allocations: self.buffers.allocations.load(Ordering::Relaxed),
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
        Block::Keys(KeyBlock::detached(&vec![value; n]))
    }

    fn value(block: Option<Block>) -> Option<u64> {
        match block? {
            Block::Keys(keys) if keys.count::<1>() > 0 => Some(keys.key::<1>(0)[0]),
            _ => None,
        }
    }

    #[test]
    fn stores_and_returns_blocks() {
        let cache = BlockCache::new(1 << 20);
        assert!(cache.get(1, 0).is_none());
        cache.insert(1, 0, keys(100, 7));
        cache.insert(2, 0, keys(100, 8));
        cache.insert(1, 1, Block::Text(TextPage::detached("texte".into())));
        assert_eq!(value(cache.get(1, 0)), Some(7));
        assert_eq!(value(cache.get(2, 0)), Some(8));
        assert!(matches!(cache.get(1, 1), Some(Block::Text(text)) if &*text == "texte"));
        // Un second dépôt remplace le premier.
        cache.insert(1, 0, keys(50, 9));
        assert_eq!(value(cache.get(1, 0)), Some(9));
        let stats = cache.stats();
        assert_eq!((stats.entries, stats.hits, stats.misses), (3, 4, 1));
        assert_eq!(stats.bytes as usize, 50 * 8 + 100 * 8 + 5 + 3 * ENTRY_OVERHEAD);
        assert_eq!((stats.spare, stats.allocations), (0, 0), "des blocs sans réserve");
        cache.forget_file(1);
        assert!(cache.get(1, 0).is_none() && cache.get(1, 1).is_none());
        assert_eq!(value(cache.get(2, 0)), Some(8));
        assert_eq!(cache.stats().entries, 1);
    }

    /// Bloc de `words` mots valant `value`, dans un tampon de la réserve.
    fn pooled(cache: &BlockCache, words: usize, value: u64) -> KeyBlock {
        let mut buffer = cache.buffers().take_keys();
        for _ in 0..words {
            buffer.extend_from_slice(&value.to_le_bytes());
        }
        KeyBlock::pooled(buffer, cache.buffers())
    }

    #[test]
    fn key_blocks_decode_their_keys() {
        let block = KeyBlock::detached(&[1, 10, 100, 1, 20, 200, 2, 5, 50, 7, 0, u64::MAX]);
        assert_eq!(block.count::<3>(), 4);
        assert_eq!(block.count::<1>(), 12);
        assert_eq!(block.key::<3>(0), [1, 10, 100]);
        assert_eq!(block.key::<3>(3), [7, 0, u64::MAX]);
        assert_eq!(block.key::<2>(5), [0, u64::MAX]);
        // Nombre de clés inférieures à une borne, depuis le début ou depuis un rang.
        assert_eq!(block.partition::<3>(0, |key| key < &[1, 20, 200]), 1);
        assert_eq!(block.partition::<3>(0, |key| key <= &[1, 20, 200]), 2);
        assert_eq!(block.partition::<3>(1, |key| key <= &[2, 5, 50]), 2);
        assert_eq!(block.partition::<3>(0, |_| true), 4);
        assert_eq!(block.partition::<3>(4, |_| true), 0);
        assert_eq!(block.partition::<3>(0, |_| false), 0);
    }

    #[test]
    fn buffers_are_reused_instead_of_freed() {
        // Blocs de 1 Kio, pages de 4 Kio : deux gabarits. Le cache tient une soixantaine
        // de blocs.
        let capacity = 64 * 1024;
        let cache = BlockCache::with_buffers(capacity, 1024, 4096);
        let held = cache.buffers().floors[KEYS];
        assert_eq!(held, 4, "plancher : capacité / 16 / taille d'un tampon");
        for number in 0..5000u64 {
            let block = pooled(&cache, 128, number);
            cache.insert(1, number, Block::Keys(block));
            let stats = cache.stats();
            assert!(stats.bytes as usize <= capacity);
            assert!(stats.bytes + stats.spare <= (capacity + held * 1024) as u64, "bloc {number} : {stats:?}");
        }
        let stats = cache.stats();
        assert!(stats.evictions > 4000, "{stats:?}");
        // Une allocation par place du cache, puis plus aucune : chaque bloc chassé a
        // rendu son tampon à la réserve, où la lecture suivante l'a repris.
        assert!(stats.allocations <= stats.entries + held as u64 + 1, "{stats:?}");
        assert!(stats.allocations < 100, "{stats:?}");

        // Un bloc encore lu ailleurs quand il est chassé rend son tampon plus tard.
        let reader = pooled(&cache, 128, 7);
        cache.insert(2, 0, Block::Keys(reader.clone()));
        cache.forget_file(2);
        let before = cache.stats();
        assert_eq!(reader.key::<1>(0), [7]);
        drop(reader);
        assert_eq!(cache.stats().spare, before.spare + 1024);

        // Un fichier retiré d'un seul coup laisse ses tampons à la réserve, tant que
        // le cache et sa réserve tiennent dans la capacité.
        cache.forget_file(1);
        let stats = cache.stats();
        assert_eq!((stats.entries, stats.bytes), (0, 0));
        assert!(stats.spare as usize >= capacity * 3 / 4 && stats.spare as usize <= capacity, "{stats:?}");
        let allocations = stats.allocations;
        for number in 0..40u64 {
            cache.insert(3, number, Block::Keys(pooled(&cache, 128, number)));
        }
        assert_eq!(cache.stats().allocations, allocations, "les tampons du fichier retiré resservent");
        assert_eq!(value(cache.get(3, 39)), Some(39));
    }

    #[test]
    fn only_standard_buffers_join_the_reserve() {
        let cache = BlockCache::with_buffers(64 * 1024, 1024, 4096);
        // Hors gabarit (bloc long, fichier écrit sous d'autres réglages) : rendu à l'allocateur.
        drop(KeyBlock::pooled(vec![0; 2400], cache.buffers()));
        drop(TextPage::pooled("x".repeat(10_000), cache.buffers()));
        // Sans réserve : de même.
        drop(KeyBlock::detached(&[1; 128]));
        assert_eq!(cache.stats().spare, 0);
        // Au gabarit : gardés, puis repris tels quels.
        let mut text = cache.buffers().take_text();
        assert_eq!((text.len(), text.capacity()), (0, 4096));
        text.extend_from_slice("un texte".as_bytes());
        let address = text.as_ptr();
        let page = TextPage::pooled(String::from_utf8(text).unwrap(), cache.buffers());
        assert_eq!(&*page, "un texte");
        drop(page);
        assert_eq!(cache.stats().spare, 4096);
        let again = cache.buffers().take_text();
        assert!(again.is_empty() && again.as_ptr() == address, "le même tampon, vidé");
        assert_eq!(cache.stats().spare, 0);
        drop(pooled(&cache, 128, 9));
        assert_eq!(cache.stats().spare, 1024);
        // Deux gabarits distincts : un tampon de clés ne sert pas à une page de texte.
        assert_eq!(cache.buffers().take_text().capacity(), 4096);
        assert_eq!(cache.stats().spare, 1024);
        assert!(cache.buffers().take_keys().is_empty());
        // La mémoire d'un bloc est celle de son tampon, non celle de son contenu.
        assert_eq!(Block::Keys(pooled(&cache, 100, 1)).bytes(), 1024);
        assert_eq!(cache.stats().allocations, 4);
    }

    /// Sous les réglages de l'exécutable, blocs de clés et pages de texte se passent
    /// les mêmes tampons : un cache dont le contenu bascule d'une nature à l'autre
    /// n'alloue rien.
    #[test]
    fn keys_and_text_share_their_buffers() {
        let capacity = 12 << 20;
        let cache = BlockCache::new(capacity);
        let buffers = cache.buffers();
        assert_eq!(buffers.sizes, [16 * 1024 + 4; 2], "un seul gabarit");
        assert_eq!(buffers.floors, [SPARE_FLOOR, 0]);
        assert_eq!(buffers.reserve(), SPARE_FLOOR * (16 * 1024 + 4));
        // Le plancher de la réserve est pris sur la capacité.
        assert_eq!(cache.shards[0].lock().unwrap().capacity, (capacity - buffers.reserve()) / SHARDS);
        let text = |cache: &BlockCache| {
            let mut bytes = cache.buffers().take_text();
            bytes.resize(16 * 1024, b'a');
            TextPage::pooled(String::from_utf8(bytes).unwrap(), cache.buffers())
        };
        // Le cache se remplit de blocs de clés…
        for number in 0..2000u64 {
            cache.insert(1, number, Block::Keys(pooled(&cache, 2048, number)));
        }
        let filled = cache.stats();
        assert!(filled.evictions > 1000 && filled.bytes + filled.spare <= capacity as u64, "{filled:?}");
        // … puis de pages de texte, puis de nouveau de clés : aucun tampon n'est demandé
        // à l'allocateur.
        for number in 0..2000u64 {
            cache.insert(0, number, Block::Text(text(&cache)));
        }
        for number in 2000..4000u64 {
            cache.insert(1, number, Block::Keys(pooled(&cache, 2048, number)));
        }
        let stats = cache.stats();
        assert_eq!(stats.allocations, filled.allocations, "{stats:?}");
        assert!(stats.bytes + stats.spare <= capacity as u64, "{stats:?}");
        // Cache d'essai : rien n'est déduit de la capacité.
        let cache = BlockCache::with_buffers(64 * 1024, 1024, 4096);
        assert_eq!(cache.shards[0].lock().unwrap().capacity, 64 * 1024 / SHARDS);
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
