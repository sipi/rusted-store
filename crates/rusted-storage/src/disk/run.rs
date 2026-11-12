//! Tranches triées immuables (fichiers `run-<n>.dat`).
//!
//! Une tranche contient des clés `[u64; N]` strictement croissantes :
//!
//! ```text
//! en-tête (32 octets)   magique+version | N | K | n | réservé | CRC-32
//! blocs de données      ⌈n / K⌉ blocs de K clés (le dernier peut être incomplet) ; CRC-32 par bloc
//! blocs d'index         première clé de chaque bloc de données, par blocs de K clés ; CRC-32 par bloc
//! sommet                première clé de chaque bloc d'index ; CRC-32
//! ```
//!
//! Tous les blocs étant pleins sauf le dernier de chaque région, la position de tout
//! bloc se calcule à partir de `(n, K, N)`. Seul le sommet est tenu en mémoire ; les
//! blocs passent par le cache. Le rang d'une clé (nombre de clés plus petites) s'obtient
//! en deux accès au cache ; il donne la présence d'une clé, le décompte exact d'un
//! intervalle et le point de départ d'un parcours.

use super::cache::{Block, KeyBlock};
use super::context::DiskContext;
use super::io::{read_exact_at, write_all_at};
use crate::lsm::Key;
use crate::persist::crc32;
use crate::storage::StorageError;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

const MAGIC: &[u8; 8] = b"RSRUN\0\0\x01";
const HEADER_LEN: u64 = 32;

/// Fichier créé par une transaction en cours : supprimé si elle est abandonnée.
const UNCOMMITTED: u8 = 0;
/// Fichier cité par le manifeste en vigueur.
const LIVE: u8 = 1;
/// Fichier remplacé : supprimé quand son dernier lecteur disparaît.
const OBSOLETE: u8 = 2;

/// Disposition d'un fichier, déduite de `(n, K, N)`.
#[derive(Debug, Clone, Copy)]
struct Layout {
    width: usize,
    per_block: usize,
    len: u64,
    data_blocks: u64,
    index_blocks: u64,
}

impl Layout {
    fn new(width: usize, per_block: usize, len: u64) -> Self {
        let per = per_block as u64;
        let data_blocks = len.div_ceil(per);
        Self { width, per_block, len, data_blocks, index_blocks: data_blocks.div_ceil(per) }
    }

    fn key_bytes(&self) -> usize {
        self.width * 8
    }

    fn full_block_bytes(&self) -> u64 {
        (self.per_block * self.key_bytes() + 4) as u64
    }

    /// Nombre de clés du bloc `block` d'une région de `total` entrées.
    fn keys_in(&self, block: u64, total: u64) -> usize {
        (total - block * self.per_block as u64).min(self.per_block as u64) as usize
    }

    fn region_len(&self, blocks: u64, total: u64) -> u64 {
        if blocks == 0 {
            return 0;
        }
        (blocks - 1) * self.full_block_bytes() + (self.keys_in(blocks - 1, total) * self.key_bytes() + 4) as u64
    }

    fn index_start(&self) -> u64 {
        HEADER_LEN + self.region_len(self.data_blocks, self.len)
    }

    fn root_start(&self) -> u64 {
        self.index_start() + self.region_len(self.index_blocks, self.data_blocks)
    }

    fn file_len(&self) -> u64 {
        self.root_start() + self.index_blocks * self.key_bytes() as u64 + 4
    }

    /// Position et nombre de clés du bloc `number` : les blocs de données sont
    /// numérotés à partir de 0, les blocs d'index à leur suite.
    fn block(&self, number: u64) -> (u64, usize) {
        if number < self.data_blocks {
            (HEADER_LEN + number * self.full_block_bytes(), self.keys_in(number, self.len))
        } else {
            let index = number - self.data_blocks;
            (self.index_start() + index * self.full_block_bytes(), self.keys_in(index, self.data_blocks))
        }
    }
}

/// Mots de 64 bits écrits dans `bytes`, petit-boutistes.
fn decode_keys(bytes: &[u8]) -> impl Iterator<Item = u64> + '_ {
    bytes.chunks_exact(8).map(|chunk| u64::from_le_bytes(chunk.try_into().expect("mot de 8 octets")))
}

/// Nombre d'entrées de `block` (clés de `width` composants) qui vérifient `before`,
/// supposé vrai sur un préfixe.
#[inline]
fn partition(block: &[u64], width: usize, mut before: impl FnMut(&[u64]) -> bool) -> usize {
    let (mut low, mut high) = (0, block.len() / width);
    while low < high {
        let middle = (low + high) / 2;
        if before(&block[middle * width..(middle + 1) * width]) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

#[inline]
fn key_at<const N: usize>(block: &[u64], index: usize) -> Key<N> {
    block[index * N..(index + 1) * N].try_into().expect("clé de N composants")
}

/// Tranche triée ouverte en lecture.
pub struct RunFile {
    context: Arc<DiskContext>,
    id: u64,
    path: PathBuf,
    file: File,
    layout: Layout,
    /// Première clé de chaque bloc d'index.
    root: Box<[u64]>,
    state: AtomicU8,
}

impl std::fmt::Debug for RunFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RunFile({}, {} clés de {} composants)", self.id, self.layout.len, self.layout.width)
    }
}

impl RunFile {
    /// Ouvre la tranche de numéro `id`, citée par le manifeste avec `len` clés de
    /// `width` composants.
    pub fn open(context: &Arc<DiskContext>, id: u64, width: usize, len: u64) -> Result<Arc<Self>, StorageError> {
        let path = context.run_path(id);
        let name = path.display().to_string();
        let corrupted = |message: &str| StorageError::Corrupted(format!("{name} : {message}"));
        let file = File::open(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => corrupted("fichier manquant"),
            _ => StorageError::Io(e),
        })?;
        let mut header = [0u8; HEADER_LEN as usize];
        read_exact_at(&file, &mut header, 0).map_err(|_| corrupted("en-tête illisible"))?;
        if header[..7] != MAGIC[..7] {
            return Err(corrupted("ce n'est pas une tranche triée"));
        }
        if header[7] != MAGIC[7] {
            return Err(corrupted(&format!("version de format {} inconnue", header[7])));
        }
        let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().expect("4 octets"));
        if word(28) != crc32(&header[..28]) {
            return Err(corrupted("en-tête altéré (somme de contrôle)"));
        }
        let (file_width, per_block) = (word(8) as usize, word(12) as usize);
        let file_len = u64::from_le_bytes(header[16..24].try_into().expect("8 octets"));
        if file_width != width || file_len != len || per_block < 2 || len == 0 {
            return Err(corrupted("en-tête incohérent avec le manifeste"));
        }
        let layout = Layout::new(width, per_block, len);
        if file.metadata()?.len() != layout.file_len() {
            return Err(corrupted("taille de fichier inattendue (fichier tronqué ?)"));
        }
        let mut root = vec![0u8; layout.index_blocks as usize * layout.key_bytes() + 4];
        read_exact_at(&file, &mut root, layout.root_start())?;
        let (keys, crc) = root.split_at(root.len() - 4);
        if crc32(keys).to_le_bytes() != crc {
            return Err(corrupted("sommet de l'index altéré (somme de contrôle)"));
        }
        context.reserve_files_below(id + 1);
        Ok(Arc::new(Self {
            context: Arc::clone(context),
            id,
            path,
            file,
            layout,
            root: decode_keys(keys).collect(),
            state: AtomicU8::new(LIVE),
        }))
    }

    /// Numéro du fichier.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Nombre de clés.
    pub fn len(&self) -> u64 {
        self.layout.len
    }

    pub fn is_empty(&self) -> bool {
        self.layout.len == 0
    }

    /// Nombre de composants par clé.
    pub fn width(&self) -> usize {
        self.layout.width
    }

    /// Taille du fichier, en octets.
    pub fn file_bytes(&self) -> u64 {
        self.layout.file_len()
    }

    /// Mémoire tenue pour ce fichier ouvert, hors cache.
    pub fn memory_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.root.len() * 8
    }

    pub fn context(&self) -> &Arc<DiskContext> {
        &self.context
    }

    /// Rend le contenu du fichier durable. Une tranche n'est synchronisée qu'au moment
    /// où un manifeste va la citer : celles qu'une transaction crée puis remplace ne le
    /// sont jamais.
    pub fn sync(&self) -> Result<(), StorageError> {
        if self.context.sync_files() {
            self.file.sync_all()?;
        }
        Ok(())
    }

    /// Le manifeste en vigueur cite ce fichier : il survit à la disparition de ses
    /// lecteurs.
    pub fn mark_live(&self) {
        self.state.store(LIVE, Ordering::Release);
    }

    /// Le manifeste ne cite plus ce fichier : il sera supprimé avec son dernier lecteur.
    pub fn mark_obsolete(&self) {
        self.state.store(OBSOLETE, Ordering::Release);
    }

    /// Vrai si le manifeste en vigueur cite ce fichier.
    pub fn is_live(&self) -> bool {
        self.state.load(Ordering::Acquire) == LIVE
    }

    fn corrupted(&self, message: &str) -> StorageError {
        StorageError::Corrupted(format!("{} : {message}", self.path.display()))
    }

    /// Lit le bloc `number` dans le fichier et le vérifie.
    fn read_block(&self, number: u64) -> Result<KeyBlock, StorageError> {
        let (offset, count) = self.layout.block(number);
        let length = count * self.layout.key_bytes();
        // Le tampon vient de la réserve du cache et y retournera (voir `cache`) ; le bloc
        // garde les octets du fichier tels quels.
        let buffers = self.context.cache().buffers();
        let mut buffer = buffers.take_keys();
        buffer.resize(length + 4, 0);
        read_exact_at(&self.file, &mut buffer, offset)?;
        self.context.count_read(1, buffer.len() as u64);
        let (keys, crc) = buffer.split_at(length);
        if crc32(keys).to_le_bytes() != crc {
            return Err(self.corrupted(&format!("bloc {number} altéré (somme de contrôle)")));
        }
        buffer.truncate(length);
        Ok(KeyBlock::pooled(buffer, buffers))
    }

    /// Bloc `number`, pris dans le cache ou lu puis déposé dans le cache.
    fn block(&self, number: u64) -> Result<KeyBlock, StorageError> {
        if let Some(Block::Keys(keys)) = self.context.cache().get(self.id, number) {
            return Ok(keys);
        }
        let keys = self.read_block(number)?;
        self.context.cache().insert(self.id, number, Block::Keys(keys.clone()));
        Ok(keys)
    }

    /// Bloc de données où se range `key` : celui dont la première clé est la plus
    /// grande clé de tête inférieure ou égale à `key` ; `None` si toutes les clés de
    /// la tranche sont plus grandes. `memo` retient le dernier bloc d'index consulté :
    /// des recherches voisines s'épargnent un accès au cache.
    fn locate<const N: usize>(
        &self,
        key: &Key<N>,
        memo: &mut Option<(u64, KeyBlock)>,
    ) -> Result<Option<(u64, KeyBlock)>, StorageError> {
        debug_assert_eq!(N, self.layout.width);
        let above = partition(&self.root, N, |k| k <= &key[..]);
        if above == 0 {
            return Ok(None);
        }
        let index_block = (above - 1) as u64;
        let index = match memo {
            Some((number, index)) if *number == index_block => index.clone(),
            _ => {
                let index = self.block(self.layout.data_blocks + index_block)?;
                *memo = Some((index_block, index.clone()));
                index
            }
        };
        // La première entrée du bloc d'index est sa clé du sommet : au moins une
        // entrée est inférieure ou égale à `key`.
        let within = index.partition::<N>(0, |k| k <= key).max(1);
        let block = index_block * self.layout.per_block as u64 + (within - 1) as u64;
        Ok(Some((block, self.block(block)?)))
    }

    /// Rang de `key` : nombre de clés strictement inférieures, ou inférieures ou
    /// égales si `inclusive`.
    pub fn rank<const N: usize>(&self, key: &Key<N>, inclusive: bool) -> Result<u64, StorageError> {
        let Some((block, keys)) = self.locate(key, &mut None)? else { return Ok(0) };
        let position = if inclusive { keys.partition::<N>(0, |k| k <= key) } else { keys.partition::<N>(0, |k| k < key) };
        Ok(block * self.layout.per_block as u64 + position as u64)
    }

    /// Vrai si la tranche contient `key`.
    pub fn contains<const N: usize>(&self, key: &Key<N>) -> Result<bool, StorageError> {
        let Some((_, keys)) = self.locate(key, &mut None)? else { return Ok(false) };
        let position = keys.partition::<N>(0, |k| k < key);
        Ok(position < keys.count::<N>() && keys.key::<N>(position) == *key)
    }

    /// Rangs de début et de fin (exclue) des clés de l'intervalle fermé `[low, high]`,
    /// avec le bloc de données du début quand il a été lu. Un intervalle contenu dans
    /// un bloc — le cas d'un motif sélectif — ne coûte que deux accès au cache.
    #[allow(clippy::type_complexity)]
    fn bounds<const N: usize>(
        &self,
        low: &Key<N>,
        high: &Key<N>,
    ) -> Result<(u64, u64, Option<(u64, KeyBlock)>), StorageError> {
        let per_block = self.layout.per_block as u64;
        let mut memo = None;
        let Some((block, keys)) = self.locate(low, &mut memo)? else {
            // Toutes les clés sont au-delà de `low`.
            let end = match self.locate(high, &mut memo)? {
                Some((block, keys)) => block * per_block + keys.partition::<N>(0, |k| k <= high) as u64,
                None => 0,
            };
            return Ok((0, end, None));
        };
        let start = block * per_block + keys.partition::<N>(0, |k| k < low) as u64;
        let count = keys.count::<N>();
        let end = if keys.key::<N>(count - 1) >= *high {
            block * per_block + keys.partition::<N>(0, |k| k <= high) as u64
        } else {
            match self.locate(high, &mut memo)? {
                Some((block, keys)) => block * per_block + keys.partition::<N>(0, |k| k <= high) as u64,
                None => 0,
            }
        };
        Ok((start, end.max(start), Some((block, keys))))
    }

    /// Nombre de clés de l'intervalle fermé `[low, high]`.
    pub fn count_range<const N: usize>(&self, low: &Key<N>, high: &Key<N>) -> Result<u64, StorageError> {
        let (start, end, _) = self.bounds(low, high)?;
        Ok(end - start)
    }

    /// Curseur sur les clés de rang `start` à `end` (exclu).
    pub fn cursor<const N: usize>(&self, start: u64, end: u64) -> RunCursor<'_, N> {
        debug_assert_eq!(N, self.layout.width);
        let end = end.min(self.layout.len);
        RunCursor { run: self, position: start.min(end), end, block: None, block_start: 0, index: None }
    }

    /// Curseur sur toutes les clés.
    pub fn iter<const N: usize>(&self) -> RunCursor<'_, N> {
        self.cursor(0, self.layout.len)
    }

    /// Curseur sur les clés de l'intervalle fermé `[low, high]`. Une lecture qui
    /// échoue arme le verrou de défaillance et rend un curseur vide.
    pub fn range<const N: usize>(&self, low: &Key<N>, high: &Key<N>) -> RunCursor<'_, N> {
        match self.bounds(low, high) {
            Ok((start, end, held)) => {
                let mut cursor = self.cursor(start, end);
                if let Some((block, keys)) = held {
                    cursor.block_start = block * self.layout.per_block as u64;
                    cursor.block = Some(keys);
                }
                cursor
            }
            Err(error) => {
                self.context.fail(&error);
                self.cursor(0, 0)
            }
        }
    }

    /// Lit toutes les clés (essais, petites tranches).
    pub fn read_all<const N: usize>(self: &Arc<Self>) -> Result<Vec<Key<N>>, StorageError> {
        let mut reader = RunReader::<N>::new(self)?;
        let mut keys = Vec::with_capacity(self.layout.len as usize);
        while let Some(key) = reader.peek() {
            keys.push(key);
            reader.advance()?;
        }
        Ok(keys)
    }
}

impl Drop for RunFile {
    fn drop(&mut self) {
        if self.state.load(Ordering::Acquire) != LIVE {
            let _ = std::fs::remove_file(&self.path);
            self.context.cache().forget_file(self.id);
        }
    }
}

/// Curseur de lecture d'une tranche, à travers le cache : il retient le bloc courant.
///
/// Une lecture qui échoue arme le verrou de défaillance du contexte et met fin au
/// parcours (document D4, § D4.5).
pub struct RunCursor<'a, const N: usize> {
    run: &'a RunFile,
    position: u64,
    end: u64,
    block: Option<KeyBlock>,
    /// Rang de la première clé de `block`.
    block_start: u64,
    /// Dernier bloc d'index consulté par [`RunCursor::seek`].
    index: Option<(u64, KeyBlock)>,
}

impl<const N: usize> Clone for RunCursor<'_, N> {
    fn clone(&self) -> Self {
        Self {
            run: self.run,
            position: self.position,
            end: self.end,
            block: self.block.clone(),
            block_start: self.block_start,
            index: self.index.clone(),
        }
    }
}

impl<const N: usize> RunCursor<'_, N> {
    /// Nombre de clés restant à lire.
    #[inline]
    pub fn remaining(&self) -> u64 {
        self.end - self.position
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.position >= self.end
    }

    /// Vrai si le bloc retenu contient la position courante.
    #[inline]
    fn holds_position(&self) -> bool {
        match &self.block {
            Some(block) => {
                self.position >= self.block_start && self.position < self.block_start + block.count::<N>() as u64
            }
            None => false,
        }
    }

    /// Charge le bloc de la position courante ; faux en fin de parcours.
    #[inline]
    fn load(&mut self) -> bool {
        if self.position >= self.end {
            return false;
        }
        if self.holds_position() {
            return true;
        }
        self.load_block()
    }

    fn load_block(&mut self) -> bool {
        let per_block = self.run.layout.per_block as u64;
        let number = self.position / per_block;
        match self.run.block(number) {
            Ok(block) => {
                self.block = Some(block);
                self.block_start = number * per_block;
                true
            }
            Err(error) => {
                self.run.context.fail(&error);
                self.position = self.end;
                false
            }
        }
    }

    /// Clé courante, sans avancer.
    #[inline]
    pub fn peek(&mut self) -> Option<Key<N>> {
        if !self.load() {
            return None;
        }
        let block = self.block.as_ref().expect("bloc chargé");
        Some(block.key((self.position - self.block_start) as usize))
    }

    /// Passe à la clé suivante.
    #[inline]
    pub fn advance(&mut self) {
        self.position += 1;
    }

    /// Avance jusqu'à la première clé supérieure ou égale à `key` (sans jamais
    /// reculer).
    pub fn seek(&mut self, key: &Key<N>) {
        if self.position >= self.end {
            return;
        }
        if self.holds_position() {
            let block = self.block.as_ref().expect("bloc retenu");
            let count = block.count::<N>();
            // La clé cherchée est-elle dans le bloc retenu ?
            if block.key::<N>(count - 1) >= *key {
                let from = (self.position - self.block_start) as usize;
                let within = block.partition::<N>(from, |k| k < key);
                self.position = (self.position + within as u64).min(self.end);
                return;
            }
        }
        match self.run.locate(key, &mut self.index) {
            // Toutes les clés sont au-delà : la position ne change pas.
            Ok(None) => {}
            Ok(Some((number, block))) => {
                let start = number * self.run.layout.per_block as u64;
                let rank = start + block.partition::<N>(0, |k| k < key) as u64;
                if rank > self.position {
                    self.position = rank.min(self.end);
                    self.block_start = start;
                    self.block = Some(block);
                }
            }
            Err(error) => {
                self.run.context.fail(&error);
                self.position = self.end;
            }
        }
    }

    /// Vrai si `key` est la première clé supérieure ou égale à `key` : avance comme
    /// [`RunCursor::seek`], puis compare.
    #[inline]
    pub fn seek_exact(&mut self, key: &Key<N>) -> bool {
        self.seek(key);
        self.peek() == Some(*key)
    }
}

impl<const N: usize> Iterator for RunCursor<'_, N> {
    type Item = Key<N>;

    #[inline]
    fn next(&mut self) -> Option<Key<N>> {
        let key = self.peek()?;
        self.position += 1;
        Some(key)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.remaining() as usize;
        (remaining, Some(remaining))
    }
}

/// Lecteur séquentiel d'une tranche entière, pour les fusions : il lit par grands
/// tampons et contourne le cache, pour ne pas en chasser les blocs utiles aux requêtes.
pub struct RunReader<const N: usize> {
    run: Arc<RunFile>,
    next_block: u64,
    buffer: Vec<u8>,
    keys: Vec<u64>,
    cursor: usize,
}

impl<const N: usize> RunReader<N> {
    pub fn new(run: &Arc<RunFile>) -> Result<Self, StorageError> {
        debug_assert_eq!(N, run.layout.width);
        let mut reader = Self { run: Arc::clone(run), next_block: 0, buffer: Vec::new(), keys: Vec::new(), cursor: 0 };
        reader.fill()?;
        Ok(reader)
    }

    /// Lit les blocs de données suivants, autant qu'en contient le tampon de fusion.
    fn fill(&mut self) -> Result<(), StorageError> {
        self.keys.clear();
        self.cursor = 0;
        let layout = self.run.layout;
        if self.next_block >= layout.data_blocks {
            return Ok(());
        }
        let full = layout.full_block_bytes();
        let wanted = (self.run.context.tuning().io_buffer as u64 / full).max(1);
        let last = (self.next_block + wanted).min(layout.data_blocks);
        let (start, _) = layout.block(self.next_block);
        let (last_start, last_count) = layout.block(last - 1);
        let length = (last_start - start) as usize + last_count * layout.key_bytes() + 4;
        self.buffer.resize(length, 0);
        read_exact_at(&self.run.file, &mut self.buffer, start)?;
        self.run.context.count_read(last - self.next_block, length as u64);
        self.keys.reserve((length / 8).saturating_sub(self.keys.capacity()));
        for number in self.next_block..last {
            let (offset, count) = layout.block(number);
            let bytes = &self.buffer[(offset - start) as usize..][..count * layout.key_bytes() + 4];
            let (keys, crc) = bytes.split_at(bytes.len() - 4);
            if crc32(keys).to_le_bytes() != crc {
                return Err(self.run.corrupted(&format!("bloc {number} altéré (somme de contrôle)")));
            }
            self.keys.extend(
                keys.chunks_exact(8).map(|chunk| u64::from_le_bytes(chunk.try_into().expect("mot de 8 octets"))),
            );
        }
        self.next_block = last;
        Ok(())
    }

    /// Clé courante ; `None` en fin de tranche.
    #[inline]
    pub fn peek(&self) -> Option<Key<N>> {
        if self.cursor * N < self.keys.len() { Some(key_at(&self.keys, self.cursor)) } else { None }
    }

    /// Passe à la clé suivante.
    #[inline]
    pub fn advance(&mut self) -> Result<(), StorageError> {
        self.cursor += 1;
        if self.cursor * N >= self.keys.len() {
            self.fill()?;
        }
        Ok(())
    }
}

/// Écrivain d'une tranche : reçoit les clés en ordre strictement croissant.
///
/// Le fichier n'est créé qu'à la première clé ; une tranche vide n'a pas de fichier.
/// Un écrivain abandonné avant [`RunWriter::finish`] supprime son fichier.
pub struct RunWriter<const N: usize> {
    context: Arc<DiskContext>,
    per_block: usize,
    open: Option<(u64, PathBuf, BufWriter<File>)>,
    block: Vec<u8>,
    in_block: usize,
    len: u64,
    /// Première clé de chaque bloc de données.
    firsts: Vec<Key<N>>,
    last: Option<Key<N>>,
    written: u64,
}

impl<const N: usize> RunWriter<N> {
    pub fn new(context: &Arc<DiskContext>) -> Self {
        let per_block = context.keys_per_block(N);
        Self {
            context: Arc::clone(context),
            per_block,
            open: None,
            block: Vec::with_capacity(per_block * N * 8 + 4),
            in_block: 0,
            len: 0,
            firsts: Vec::new(),
            last: None,
            written: 0,
        }
    }

    /// Nombre de clés reçues.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn out(&mut self) -> Result<&mut BufWriter<File>, StorageError> {
        if self.open.is_none() {
            let id = self.context.allocate_file();
            let path = self.context.run_path(id);
            let file = OpenOptions::new().read(true).write(true).create_new(true).open(&path)?;
            let mut out = BufWriter::with_capacity(self.context.tuning().io_buffer, file);
            // L'en-tête est écrit à la fin, quand le nombre de clés est connu.
            out.write_all(&[0u8; HEADER_LEN as usize])?;
            self.open = Some((id, path, out));
        }
        Ok(&mut self.open.as_mut().expect("fichier ouvert").2)
    }

    fn end_block(&mut self) -> Result<(), StorageError> {
        if self.in_block == 0 {
            return Ok(());
        }
        let crc = crc32(&self.block);
        self.block.extend_from_slice(&crc.to_le_bytes());
        let block = std::mem::take(&mut self.block);
        self.context.check_write()?;
        self.out()?.write_all(&block)?;
        self.written += block.len() as u64;
        self.block = block;
        self.block.clear();
        self.in_block = 0;
        Ok(())
    }

    /// Ajoute une clé, strictement supérieure à la précédente.
    #[inline]
    pub fn push(&mut self, key: Key<N>) -> Result<(), StorageError> {
        debug_assert!(self.last.is_none_or(|last| last < key), "clés non croissantes dans une tranche");
        self.last = Some(key);
        if self.in_block == 0 {
            self.firsts.push(key);
        }
        for component in key {
            self.block.extend_from_slice(&component.to_le_bytes());
        }
        self.in_block += 1;
        self.len += 1;
        if self.in_block == self.per_block {
            self.end_block()?;
        }
        Ok(())
    }

    /// Termine le fichier et l'ouvre en lecture ; `None` si aucune clé n'a été reçue.
    pub fn finish(mut self) -> Result<Option<Arc<RunFile>>, StorageError> {
        if self.len == 0 {
            return Ok(None);
        }
        self.end_block()?;
        let layout = Layout::new(N, self.per_block, self.len);
        debug_assert_eq!(self.firsts.len() as u64, layout.data_blocks);
        // Blocs d'index, puis sommet.
        let firsts = std::mem::take(&mut self.firsts);
        let mut root: Vec<u64> = Vec::with_capacity(layout.index_blocks as usize * N);
        let mut tail: Vec<u8> = Vec::new();
        for chunk in firsts.chunks(self.per_block) {
            root.extend_from_slice(&chunk[0]);
            let start = tail.len();
            for key in chunk {
                for component in key {
                    tail.extend_from_slice(&component.to_le_bytes());
                }
            }
            let crc = crc32(&tail[start..]);
            tail.extend_from_slice(&crc.to_le_bytes());
        }
        let start = tail.len();
        for component in &root {
            tail.extend_from_slice(&component.to_le_bytes());
        }
        let crc = crc32(&tail[start..]);
        tail.extend_from_slice(&crc.to_le_bytes());

        let mut header = [0u8; HEADER_LEN as usize];
        header[..8].copy_from_slice(MAGIC);
        header[8..12].copy_from_slice(&(N as u32).to_le_bytes());
        header[12..16].copy_from_slice(&(self.per_block as u32).to_le_bytes());
        header[16..24].copy_from_slice(&self.len.to_le_bytes());
        let crc = crc32(&header[..28]);
        header[28..].copy_from_slice(&crc.to_le_bytes());

        let (id, path, mut out) = self.open.take().expect("fichier ouvert dès la première clé");
        let finished = (|| -> Result<File, StorageError> {
            self.context.check_write()?;
            out.write_all(&tail)?;
            let file = out.into_inner().map_err(|e| StorageError::Io(e.into_error()))?;
            write_all_at(&file, &header, 0)?;
            Ok(file)
        })();
        let file = match finished {
            Ok(file) => file,
            Err(error) => {
                let _ = std::fs::remove_file(&path);
                return Err(error);
            }
        };
        self.context.count_written(layout.file_len());
        debug_assert_eq!(file.metadata().map(|m| m.len()).ok(), Some(layout.file_len()));
        Ok(Some(Arc::new(RunFile {
            context: Arc::clone(&self.context),
            id,
            path,
            file,
            layout,
            root: root.into(),
            state: AtomicU8::new(UNCOMMITTED),
        })))
    }
}

impl<const N: usize> Drop for RunWriter<N> {
    fn drop(&mut self) {
        if let Some((_, path, _)) = self.open.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::disk::context::{DiskOptions, Tuning};
    use std::sync::atomic::AtomicUsize;

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// Répertoire temporaire supprimé avec la valeur.
    pub(crate) struct TempDir(pub PathBuf);

    impl TempDir {
        pub(crate) fn new(label: &str) -> Self {
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("rusted-disk-{label}-{}-{unique}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Contexte d'essai : petits blocs, petit cache.
    pub(crate) fn test_context(directory: &TempDir, block_bytes: usize, cache_bytes: usize) -> Arc<DiskContext> {
        test_context_with(directory, block_bytes, Tuning { cache_bytes, io_buffer: 4096, ..Tuning::from_budget(0) })
    }

    /// Contexte d'essai aux réglages imposés.
    pub(crate) fn test_context_with(directory: &TempDir, block_bytes: usize, tuning: Tuning) -> Arc<DiskContext> {
        let options = DiskOptions { sync: false, sync_files: false, block_bytes, tuning: Some(tuning), ..DiskOptions::default() };
        Arc::new(DiskContext::new(&directory.0, &options))
    }

    fn write<const N: usize>(context: &Arc<DiskContext>, keys: &[Key<N>]) -> Option<Arc<RunFile>> {
        let mut writer = RunWriter::new(context);
        for key in keys {
            writer.push(*key).unwrap();
        }
        writer.finish().unwrap()
    }

    fn sample(count: u64) -> Vec<Key<3>> {
        // Clés espacées : toute valeur intermédiaire est absente.
        (0..count).map(|i| [i / 7 * 3 + 1, i % 7 * 2, i * 10]).collect()
    }

    fn check(run: &RunFile, keys: &[Key<3>]) {
        assert_eq!(run.len(), keys.len() as u64);
        assert_eq!(run.cursor::<3>(0, u64::MAX).collect::<Vec<_>>(), keys);
        for (rank, key) in keys.iter().enumerate() {
            assert_eq!(run.rank(key, false).unwrap(), rank as u64, "rang de {key:?}");
            assert_eq!(run.rank(key, true).unwrap(), rank as u64 + 1);
            assert!(run.contains(key).unwrap());
            // Entre deux clés : absente, rang de la suivante.
            let between = [key[0], key[1], key[2] + 1];
            assert!(!run.contains(&between).unwrap());
            assert_eq!(run.rank(&between, false).unwrap(), rank as u64 + 1);
            assert_eq!(run.rank(&between, true).unwrap(), rank as u64 + 1);
        }
        assert_eq!(run.rank(&[0, 0, 0], false).unwrap(), 0);
        assert!(!run.contains(&[0, 0, 0]).unwrap());
        assert_eq!(run.rank(&[u64::MAX; 3], false).unwrap(), keys.len() as u64);
        // Intervalles.
        let count = keys.len();
        for (low, high) in [(0, count - 1), (3, 3), (1, count / 2), (count / 3, count.saturating_sub(2))] {
            if low > high || high >= count {
                continue;
            }
            let found: Vec<Key<3>> = run.range(&keys[low], &keys[high]).collect();
            assert_eq!(found, keys[low..=high]);
        }
    }

    #[test]
    fn layout_is_computed_from_counts() {
        let layout = Layout::new(3, 4, 10);
        // 3 blocs de données (4, 4, 2 clés), 1 bloc d'index (3 clés), sommet d'une clé.
        assert_eq!((layout.data_blocks, layout.index_blocks), (3, 1));
        assert_eq!(layout.block(0), (32, 4));
        assert_eq!(layout.block(2), (32 + 2 * 100, 2));
        assert_eq!(layout.index_start(), 32 + 2 * 100 + 52);
        assert_eq!(layout.block(3), (layout.index_start(), 3));
        assert_eq!(layout.file_len(), layout.index_start() + 76 + 24 + 4);
        let layout = Layout::new(1, 2, 9);
        assert_eq!((layout.data_blocks, layout.index_blocks), (5, 3));
    }

    #[test]
    fn runs_of_every_size_are_read_back() {
        let directory = TempDir::new("run");
        // Blocs de 2 clés : index à plusieurs blocs dès 5 clés.
        let context = test_context(&directory, 48, 1 << 16);
        assert_eq!(context.keys_per_block(3), 2);
        for count in [1, 2, 3, 4, 5, 8, 9, 31, 64, 257] {
            let keys = sample(count);
            let run = write(&context, &keys).unwrap();
            check(&run, &keys);
            assert!(run.memory_bytes() < 400 + keys.len() * 8);
        }
        assert!(write::<3>(&context, &[]).is_none());
        // Blocs de taille usuelle.
        let directory = TempDir::new("run-usuel");
        let context = test_context(&directory, crate::disk::context::DEFAULT_BLOCK_BYTES, 1 << 20);
        assert_eq!(context.keys_per_block(3), 682);
        let keys = sample(5000);
        let run = write(&context, &keys).unwrap();
        check(&run, &keys);
        assert_eq!(run.file_bytes(), std::fs::metadata(context.run_path(run.id())).unwrap().len());
    }

    #[test]
    fn other_widths() {
        let directory = TempDir::new("largeurs");
        let context = test_context(&directory, 64, 1 << 16);
        let ones: Vec<Key<1>> = (0..1000u64).map(|i| [i * 3]).collect();
        let run = write(&context, &ones).unwrap();
        assert_eq!(run.cursor::<1>(0, u64::MAX).collect::<Vec<_>>(), ones);
        assert_eq!(run.rank(&[300], false).unwrap(), 100);
        assert!(run.contains(&[2997]).unwrap() && !run.contains(&[2998]).unwrap());
        let fours: Vec<Key<4>> = (0..777u64).map(|i| [i / 100, i / 10, i, 5]).collect();
        let run = write(&context, &fours).unwrap();
        assert_eq!(run.cursor::<4>(0, u64::MAX).collect::<Vec<_>>(), fours);
        assert_eq!(run.range(&[3, 0, 0, 0], &[3, u64::MAX, u64::MAX, u64::MAX]).count(), 100);
        let twos: Vec<Key<2>> = (0..300u64).map(|i| [i * i, i]).collect();
        let run = write(&context, &twos).unwrap();
        assert_eq!(run.range(&[100, 0], &[100, u64::MAX]).collect::<Vec<_>>(), [[100, 10]]);
    }

    #[test]
    fn cursors_seek_forward() {
        let directory = TempDir::new("curseur");
        let context = test_context(&directory, 48, 1 << 16);
        let keys = sample(200);
        let run = write(&context, &keys).unwrap();
        let mut cursor = run.cursor::<3>(10, 150);
        assert_eq!(cursor.remaining(), 140);
        assert_eq!(cursor.peek(), Some(keys[10]));
        cursor.seek(&keys[10]);
        assert_eq!(cursor.peek(), Some(keys[10]));
        cursor.seek(&keys[11]);
        assert_eq!(cursor.peek(), Some(keys[11]));
        cursor.seek(&[keys[90][0], keys[90][1], keys[90][2] - 1]);
        assert_eq!(cursor.next(), Some(keys[90]));
        // Une recherche vers l'arrière ne recule pas.
        cursor.seek(&keys[20]);
        assert_eq!(cursor.peek(), Some(keys[91]));
        cursor.seek(&keys[190]);
        assert!(cursor.is_empty() && cursor.peek().is_none());
        let mut clone = run.cursor::<3>(0, 3);
        let copy = clone.clone();
        assert_eq!(clone.by_ref().count(), 3);
        assert_eq!(copy.count(), 3);
    }

    #[test]
    fn sequential_reader_bypasses_the_cache() {
        let directory = TempDir::new("lecteur");
        let context = test_context(&directory, 48, 1 << 16);
        let keys = sample(1234);
        let run = write(&context, &keys).unwrap();
        let before = context.cache().stats();
        let mut reader = RunReader::<3>::new(&run).unwrap();
        let mut read = Vec::new();
        while let Some(key) = reader.peek() {
            read.push(key);
            reader.advance().unwrap();
        }
        assert_eq!(read, keys);
        assert_eq!(context.cache().stats(), before);
        assert!(context.io_stats().blocks_read >= 617);
    }

    #[test]
    fn cache_serves_repeated_reads() {
        let directory = TempDir::new("cache");
        let context = test_context(&directory, 48, 1 << 20);
        let keys = sample(500);
        let run = write(&context, &keys).unwrap();
        for key in &keys {
            assert!(run.contains(key).unwrap());
        }
        let first = context.io_stats().blocks_read;
        for key in &keys {
            assert!(run.contains(key).unwrap());
        }
        assert_eq!(context.io_stats().blocks_read, first, "la seconde passe ne lit rien");
        // Sans cache, chaque recherche lit ses deux blocs.
        let directory = TempDir::new("sans-cache");
        let uncached = test_context(&directory, 48, 0);
        let run = write(&uncached, &keys).unwrap();
        run.contains(&keys[7]).unwrap();
        run.contains(&keys[7]).unwrap();
        assert_eq!(uncached.io_stats().blocks_read, 4);
    }

    /// Des fils qui lisent à travers un cache bien plus petit que le fichier se passent
    /// les mêmes tampons : le nombre de tampons alloués est celui des places du cache,
    /// non celui des blocs lus. (Sans cela, la mémoire d'un bloc lu par un fil et chassé
    /// par un autre s'accumule dans l'allocateur, fil par fil.)
    #[test]
    fn readers_share_a_fixed_set_of_buffers() {
        let directory = TempDir::new("tampons");
        // Blocs de 10 clés (240 octets) ; le cache en tient moins de 200.
        let context = test_context(&directory, 256, 64 * 1024);
        let keys = sample(40_000);
        let run = write(&context, &keys).unwrap();
        let threads = 8;
        std::thread::scope(|scope| {
            for thread in 0..threads {
                let (run, keys) = (&run, &keys);
                scope.spawn(move || {
                    let mut rng = crate::lsm::tests::Rng(0x9E37_79B9 + thread as u64);
                    for _ in 0..5_000 {
                        let index = rng.below(keys.len() as u64) as usize;
                        assert!(run.contains(&keys[index]).unwrap());
                        // De temps à autre, un parcours qui retient ses blocs un moment.
                        if rng.below(50) == 0 {
                            let found: Vec<Key<3>> = run.range(&keys[index], &keys[(index + 30).min(keys.len() - 1)]).collect();
                            assert_eq!(found[0], keys[index]);
                        }
                    }
                });
            }
        });
        let stats = context.cache().stats();
        assert!(stats.misses > 20_000 && stats.evictions > 20_000, "{stats:?}");
        // Places du cache, réserve, et un tampon par niveau d'index et par fil en cours
        // de lecture.
        let places = stats.entries + 16 + 4 * threads as u64;
        assert!(stats.allocations <= places, "{} tampons alloués pour {places} places : {stats:?}", stats.allocations);
        assert!(stats.allocations >= stats.entries, "chaque bloc du cache tient un tampon de la réserve : {stats:?}");
        assert!(stats.bytes + stats.spare <= 64 * 1024 + 16 * 256, "{stats:?}");
    }

    #[test]
    fn uncommitted_and_obsolete_files_are_removed() {
        let directory = TempDir::new("cycle");
        let context = test_context(&directory, 48, 1 << 16);
        let keys = sample(50);
        let run = write(&context, &keys).unwrap();
        let path = context.run_path(run.id());
        assert!(path.exists());
        drop(run);
        assert!(!path.exists(), "un fichier non validé disparaît avec sa dernière référence");

        let run = write(&context, &keys).unwrap();
        let (id, path) = (run.id(), context.run_path(run.id()));
        run.mark_live();
        drop(run);
        assert!(path.exists(), "un fichier vivant reste");
        let run = RunFile::open(&context, id, 3, 50).unwrap();
        check(&run, &keys);
        let reader = Arc::clone(&run);
        run.mark_obsolete();
        drop(run);
        assert!(path.exists(), "un fichier périmé reste tant qu'il a un lecteur");
        assert_eq!(reader.cursor::<3>(0, u64::MAX).count(), 50);
        drop(reader);
        assert!(!path.exists());

        // Un écrivain abandonné ne laisse rien.
        let mut writer = RunWriter::<3>::new(&context);
        writer.push([1, 2, 3]).unwrap();
        drop(writer);
        let left: Vec<_> = std::fs::read_dir(&directory.0).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn damaged_files_are_reported() {
        let directory = TempDir::new("alteration");
        let context = test_context(&directory, 48, 0);
        let keys = sample(100);
        let run = write(&context, &keys).unwrap();
        run.mark_live();
        let (id, path) = (run.id(), context.run_path(run.id()));
        let len = run.file_bytes() as usize;
        drop(run);
        let original = std::fs::read(&path).unwrap();
        assert_eq!(original.len(), len);
        let open = || RunFile::open(&context, id, 3, 100);
        let message = |result: Result<Arc<RunFile>, StorageError>| result.unwrap_err().to_string();

        // Manifeste incohérent avec le fichier.
        assert!(message(RunFile::open(&context, id, 3, 99)).contains("incohérent"));
        assert!(message(RunFile::open(&context, id, 4, 100)).contains("incohérent"));
        assert!(message(RunFile::open(&context, id + 1000, 3, 100)).contains("manquant"));

        // En-tête : magique, version, somme de contrôle.
        let mut bytes = original.clone();
        bytes[0] = b'X';
        std::fs::write(&path, &bytes).unwrap();
        assert!(message(open()).contains("pas une tranche"));
        let mut bytes = original.clone();
        bytes[7] = 9;
        std::fs::write(&path, &bytes).unwrap();
        assert!(message(open()).contains("version de format 9"));
        let mut bytes = original.clone();
        bytes[20] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        assert!(message(open()).contains("en-tête altéré"));

        // Fichier tronqué, sommet altéré.
        std::fs::write(&path, &original[..len - 5]).unwrap();
        assert!(message(open()).contains("tronqué"));
        let mut bytes = original.clone();
        bytes[len - 6] ^= 0x40;
        std::fs::write(&path, &bytes).unwrap();
        assert!(message(open()).contains("sommet"));

        // Bloc de données altéré : l'ouverture réussit, la lecture du bloc échoue.
        let mut bytes = original.clone();
        bytes[40] ^= 0x01;
        std::fs::write(&path, &bytes).unwrap();
        let run = open().unwrap();
        let error = run.contains(&keys[0]).unwrap_err().to_string();
        assert!(error.contains("bloc 0 altéré"), "{error}");
        assert!(RunReader::<3>::new(&run).is_err());
        // Un curseur arme le verrou de défaillance et s'arrête.
        assert!(context.health().is_ok());
        assert_eq!(run.cursor::<3>(0, u64::MAX).count(), 0);
        assert!(context.health().unwrap_err().to_string().contains("bloc 0 altéré"));
        // Les blocs intacts restent lisibles.
        assert!(run.contains(&keys[50]).unwrap());

        std::fs::write(&path, &original).unwrap();
        check(&open().unwrap(), &keys);
    }
}
