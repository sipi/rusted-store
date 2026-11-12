//! Index ordonné structuré en niveaux (LSM), en mémoire ou sur disque.
//!
//! Un index est un ensemble ordonné de clés `[u64; N]` (une permutation des composants
//! d'un triplet ou d'un quad). Il est fait de niveaux immuables, du plus récent au plus
//! ancien ; chaque niveau porte un tableau trié d'ajouts et un tableau trié de
//! suppressions. Le niveau `i` contient au plus `4096 × 16^i` entrées.
//!
//! * Les niveaux sont partagés par comptage de références : cloner un index coûte
//!   quelques incréments, ce qui rend les instantanés gratuits.
//! * Une modification fusionne le lot avec les niveaux trop pleins pour l'accueillir ;
//!   le coût amorti d'une insertion est logarithmique.
//!
//! **Mode disque.** Un index créé avec un contexte disque ([`LsmIndex::with_disk`]) ne
//! garde en mémoire que ses premiers niveaux, dits *volatils* ; les suivants sont des
//! tranches triées dans des fichiers ([`crate::disk::run`]), lues par blocs à travers
//! un cache. Les fusions vers un niveau sur disque se font en flux, sans charger les
//! niveaux. Un index créé sans contexte se comporte comme il l'a toujours fait : tous
//! ses niveaux sont en mémoire et aucune de ses opérations ne peut échouer.
//!
//! **Invariant de normalisation** : un lot n'ajoute que des clés absentes de l'index et
//! ne supprime que des clés présentes (l'appelant normalise, voir [`LsmIndex::prober`]).
//! Il en découle que, pour une clé donnée, ajouts et suppressions alternent d'un niveau
//! à l'autre, que le nombre de clés visibles vaut `Σ ajouts − Σ suppressions`, y compris
//! sur tout intervalle, et que les fusions peuvent annuler les paires ajout/suppression.

use crate::disk::context::DiskContext;
use crate::disk::merge::{LevelSource, Source, merge_to_runs};
use crate::disk::run::{RunCursor, RunFile};
use crate::storage::StorageError;
use std::borrow::Cow;
use std::sync::Arc;

/// Clé d'index.
pub type Key<const N: usize> = [u64; N];

pub(crate) const BASE_CAPACITY: usize = 4096;
pub(crate) const FANOUT_BITS: u32 = 4;
/// Nombre maximal de niveaux (le dernier n'a pas de limite de taille).
pub const MAX_LEVELS: usize = 8;

fn capacity(level: usize) -> usize {
    BASE_CAPACITY << (FANOUT_BITS * level as u32)
}

/// Part des clés visibles au-delà de laquelle les suppressions en attente déclenchent
/// la fusion de tous les niveaux : un quart. Une suppression en attente occupe une clé
/// et en masque une autre, plus ancienne ; les clés mortes restent ainsi sous la moitié
/// des clés visibles, pour un coût amorti constant par suppression (une fusion complète
/// n'a lieu qu'après un nombre de suppressions proportionnel à la taille de l'index).
const PENDING_DELETIONS_RATIO: usize = 4;

#[derive(Clone)]
struct Level<const N: usize> {
    adds: Arc<Vec<Key<N>>>,
    dels: Arc<Vec<Key<N>>>,
}

impl<const N: usize> Level<N> {
    fn empty() -> Self {
        Self { adds: Arc::new(Vec::new()), dels: Arc::new(Vec::new()) }
    }

    fn size(&self) -> usize {
        self.adds.len() + self.dels.len()
    }

    fn is_empty(&self) -> bool {
        self.adds.is_empty() && self.dels.is_empty()
    }
}

/// Position du premier élément `>= key` de `slice`, cherchée à partir de `from` par
/// pas exponentiels puis dichotomie.
#[inline]
fn gallop<const N: usize>(slice: &[Key<N>], from: usize, key: &Key<N>) -> usize {
    let len = slice.len();
    if from >= len || slice[from] >= *key {
        return from;
    }
    let mut low = from;
    let mut step = 1;
    while low + step < len && slice[low + step] < *key {
        low += step;
        step *= 2;
    }
    let high = (low + step).min(len);
    low + 1 + slice[low + 1..high].partition_point(|k| k < key)
}

/// `a \ b` pour deux tableaux triés ; emprunte `a` s'il n'y a rien à retirer.
fn difference<'a, const N: usize>(a: &'a [Key<N>], b: &[Key<N>]) -> Cow<'a, [Key<N>]> {
    if a.is_empty() || b.is_empty() {
        return Cow::Borrowed(a);
    }
    let mut out: Vec<Key<N>> = Vec::new();
    let mut copied = 0;
    let mut position = 0;
    for key in b {
        position = gallop(a, position, key);
        if position == a.len() {
            break;
        }
        if a[position] == *key {
            if out.capacity() == 0 {
                out.reserve(a.len() - 1);
            }
            out.extend_from_slice(&a[copied..position]);
            position += 1;
            copied = position;
        }
    }
    if copied == 0 {
        return Cow::Borrowed(a);
    }
    out.extend_from_slice(&a[copied..]);
    // Le résultat a été réservé pour le cas le plus long : la place des clés retirées
    // est rendue, sans quoi un niveau garderait la mémoire de ce qu'on y a supprimé.
    out.shrink_to_fit();
    Cow::Owned(out)
}

/// Union de deux tableaux triés (les éventuels doublons sont fusionnés).
fn union<const N: usize>(a: &[Key<N>], b: &[Key<N>]) -> Vec<Key<N>> {
    let (small, large) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let mut out = Vec::with_capacity(a.len() + b.len());
    if small.len() * 8 < large.len() {
        // Tailles très différentes : recopie par plages du grand tableau.
        let mut position = 0;
        for key in small {
            let next = gallop(large, position, key);
            out.extend_from_slice(&large[position..next]);
            position = next;
            if position < large.len() && large[position] == *key {
                position += 1;
            }
            out.push(*key);
        }
        out.extend_from_slice(&large[position..]);
        return out;
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let (x, y) = (a[i], b[j]);
        if x < y {
            out.push(x);
            i += 1;
        } else if y < x {
            out.push(y);
            j += 1;
        } else {
            out.push(x);
            i += 1;
            j += 1;
        }
    }
    out.extend_from_slice(&a[i..]);
    out.extend_from_slice(&b[j..]);
    out
}

/// Union qui réutilise un tableau existant lorsque l'autre opérande est vide.
fn union_shared<const N: usize>(
    a: Cow<'_, [Key<N>]>,
    a_whole: &Arc<Vec<Key<N>>>,
    b: Cow<'_, [Key<N>]>,
    b_whole: &Arc<Vec<Key<N>>>,
) -> Arc<Vec<Key<N>>> {
    if b.is_empty() {
        return match a {
            Cow::Borrowed(_) => Arc::clone(a_whole),
            Cow::Owned(v) => Arc::new(v),
        };
    }
    if a.is_empty() {
        return match b {
            Cow::Borrowed(_) => Arc::clone(b_whole),
            Cow::Owned(v) => Arc::new(v),
        };
    }
    Arc::new(union(&a, &b))
}

/// Fusionne un niveau récent dans un niveau plus ancien, en annulant les paires
/// ajout/suppression : `A = (A₁ \ D₂) ∪ (A₂ \ D₁)` et `D = (D₁ \ A₂) ∪ (D₂ \ A₁)`.
fn merge_levels<const N: usize>(newer: &Level<N>, older: &Level<N>) -> Level<N> {
    let adds_newer = difference(&newer.adds, &older.dels);
    let dels_older = difference(&older.dels, &newer.adds);
    let adds_older = difference(&older.adds, &newer.dels);
    let dels_newer = difference(&newer.dels, &older.adds);
    Level {
        adds: union_shared(adds_newer, &newer.adds, adds_older, &older.adds),
        dels: union_shared(dels_newer, &newer.dels, dels_older, &older.dels),
    }
}

/// Niveau sur disque : chaque tranche non vide est un fichier.
#[derive(Clone, Default)]
struct DiskLevel {
    adds: Option<Arc<RunFile>>,
    dels: Option<Arc<RunFile>>,
}

impl DiskLevel {
    fn adds_len(&self) -> usize {
        self.adds.as_ref().map_or(0, |run| run.len() as usize)
    }

    fn dels_len(&self) -> usize {
        self.dels.as_ref().map_or(0, |run| run.len() as usize)
    }

    fn size(&self) -> usize {
        self.adds_len() + self.dels_len()
    }

    fn is_empty(&self) -> bool {
        self.adds.is_none() && self.dels.is_none()
    }

    fn runs(&self) -> impl Iterator<Item = &Arc<RunFile>> {
        self.adds.iter().chain(self.dels.iter())
    }
}

/// Partie sur disque d'un index.
///
/// `levels[i]` est le contenu sur disque du niveau `i` de l'index. Un niveau n'a jamais
/// à la fois un contenu en mémoire et un contenu sur disque, et tout niveau en mémoire
/// est plus récent que tout niveau sur disque : les lectures consultent donc les
/// niveaux en mémoire, puis les niveaux sur disque.
#[derive(Clone)]
struct OnDisk {
    context: Arc<DiskContext>,
    levels: Vec<DiskLevel>,
}

/// Description d'un niveau sur disque, telle que le manifeste la conserve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskLevelInfo {
    /// Indice du niveau dans l'index.
    pub level: u32,
    /// Numéro de fichier et nombre de clés de la tranche d'ajouts.
    pub adds: Option<(u64, u64)>,
    /// Numéro de fichier et nombre de clés de la tranche de suppressions.
    pub dels: Option<(u64, u64)>,
}

/// Index ordonné de clés `[u64; N]`.
#[derive(Clone)]
pub struct LsmIndex<const N: usize> {
    /// Niveaux en mémoire, du plus récent (index 0) au plus ancien.
    levels: Vec<Level<N>>,
    /// Niveaux sur disque ; `None` pour un index tout en mémoire.
    disk: Option<OnDisk>,
    len: usize,
}

impl<const N: usize> Default for LsmIndex<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> LsmIndex<N> {
    /// Index vide, tout en mémoire.
    pub fn new() -> Self {
        Self { levels: Vec::new(), disk: None, len: 0 }
    }

    /// Index vide dont les niveaux anciens seront écrits dans le répertoire de
    /// `context`.
    pub fn with_disk(context: &Arc<DiskContext>) -> Self {
        Self { levels: Vec::new(), disk: Some(OnDisk { context: Arc::clone(context), levels: Vec::new() }), len: 0 }
    }

    /// Rouvre un index décrit par le manifeste : `len` clés visibles, réparties dans
    /// les niveaux sur disque `levels`. Ses niveaux volatils sont vides.
    pub fn from_disk(context: &Arc<DiskContext>, len: usize, levels: &[DiskLevelInfo]) -> Result<Self, StorageError> {
        let mut disk = OnDisk { context: Arc::clone(context), levels: Vec::new() };
        let corrupted = |message: &str| StorageError::Corrupted(format!("manifeste : {message}"));
        let (mut adds, mut dels) = (0u64, 0u64);
        for info in levels {
            let level = info.level as usize;
            if level >= MAX_LEVELS || (info.adds.is_none() && info.dels.is_none()) {
                return Err(corrupted("niveau d'index invalide"));
            }
            while disk.levels.len() <= level {
                disk.levels.push(DiskLevel::default());
            }
            if !disk.levels[level].is_empty() {
                return Err(corrupted("niveau d'index décrit deux fois"));
            }
            let open = |run: Option<(u64, u64)>| -> Result<Option<Arc<RunFile>>, StorageError> {
                run.map(|(id, len)| RunFile::open(context, id, N, len)).transpose()
            };
            adds += info.adds.map_or(0, |(_, len)| len);
            dels += info.dels.map_or(0, |(_, len)| len);
            disk.levels[level] = DiskLevel { adds: open(info.adds)?, dels: open(info.dels)? };
        }
        if adds.checked_sub(dels) != Some(len as u64) {
            return Err(corrupted("nombre de clés d'un index incohérent avec ses tranches"));
        }
        Ok(Self { levels: Vec::new(), disk: Some(disk), len })
    }

    /// Vrai si les niveaux anciens de l'index sont sur disque.
    pub fn is_on_disk(&self) -> bool {
        self.disk.is_some()
    }

    /// Niveaux sur disque, du plus récent au plus ancien, pour le manifeste.
    pub fn disk_levels(&self) -> Vec<DiskLevelInfo> {
        let Some(disk) = &self.disk else { return Vec::new() };
        let describe = |run: &Option<Arc<RunFile>>| run.as_ref().map(|run| (run.id(), run.len()));
        disk.levels
            .iter()
            .enumerate()
            .filter(|(_, level)| !level.is_empty())
            .map(|(i, level)| DiskLevelInfo { level: i as u32, adds: describe(&level.adds), dels: describe(&level.dels) })
            .collect()
    }

    /// Fichiers de l'index.
    pub fn runs(&self) -> impl Iterator<Item = &Arc<RunFile>> {
        self.disk.iter().flat_map(|disk| disk.levels.iter().flat_map(DiskLevel::runs))
    }

    /// Octets occupés par les fichiers de l'index.
    pub fn disk_bytes(&self) -> u64 {
        self.runs().map(|run| run.file_bytes()).sum()
    }

    /// Nombre d'entrées (ajouts et suppressions) des niveaux en mémoire : en mode
    /// disque, ce que seul le journal protège.
    pub fn volatile_len(&self) -> usize {
        self.levels.iter().map(Level::size).sum()
    }

    /// Vide l'index, qui garde son mode de stockage.
    pub fn clear(&mut self) {
        self.levels.clear();
        if let Some(disk) = &mut self.disk {
            disk.levels.clear();
        }
        self.len = 0;
    }

    /// Nombre de clés visibles.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Nombre de niveaux non vides (indicateur de fragmentation).
    pub fn level_count(&self) -> usize {
        self.levels.iter().filter(|l| !l.is_empty()).count()
            + self.disk.as_ref().map_or(0, |disk| disk.levels.iter().filter(|l| !l.is_empty()).count())
    }

    /// Octets de mémoire occupés par l'index : tableaux des niveaux en mémoire et, en
    /// mode disque, sommets d'index des fichiers ouverts (le cache de blocs est compté
    /// à part).
    pub fn memory_bytes(&self) -> usize {
        self.levels.iter().map(|l| (l.adds.capacity() + l.dels.capacity()) * N * 8).sum::<usize>()
            + self.runs().map(|run| run.memory_bytes()).sum::<usize>()
    }

    /// Applique un lot **normalisé** : `adds` et `dels` sont triés, sans doublon,
    /// disjoints ; aucune clé de `adds` n'est présente, toutes celles de `dels` le sont.
    ///
    /// Un index en mémoire n'échoue jamais. En mode disque, une erreur d'écriture
    /// laisse l'index dans l'état précédent.
    pub fn apply(&mut self, mut adds: Vec<Key<N>>, mut dels: Vec<Key<N>>) -> Result<(), StorageError> {
        if adds.is_empty() && dels.is_empty() {
            return Ok(());
        }
        // Le lot devient un niveau tel quel : il ne garde pas la capacité que sa
        // constitution a pu laisser (croissance par doublement, doublons écartés).
        adds.shrink_to_fit();
        dels.shrink_to_fit();
        debug_assert!(adds.windows(2).all(|w| w[0] < w[1]), "ajouts non triés");
        debug_assert!(dels.windows(2).all(|w| w[0] < w[1]), "suppressions non triées");
        debug_assert!(self.len + adds.len() >= dels.len());
        let batch = Level { adds: Arc::new(adds), dels: Arc::new(dels) };
        if self.disk.is_none() {
            self.apply_in_memory(batch);
            return Ok(());
        }
        let len = self.len + batch.adds.len() - batch.dels.len();
        let mut target = self.choose_target(batch.size(), 0);
        // Trop de suppressions en attente : tout est fusionné jusqu'au dernier niveau, où
        // elles disparaissent avec les clés qu'elles masquent.
        let pending = batch.dels.len() + self.pending_deletions();
        if pending > len / PENDING_DELETIONS_RATIO {
            if let Some(last) = self.last_level() {
                target = self.choose_target(batch.size(), target.max(last));
            }
        }
        self.merge_down(Some(batch), target)?;
        self.len = len;
        Ok(())
    }

    /// Application d'un lot à un index tout en mémoire.
    fn apply_in_memory(&mut self, batch: Level<N>) {
        self.len = self.len + batch.adds.len() - batch.dels.len();

        // Premier niveau capable d'accueillir le lot et tout ce qui est plus récent.
        let mut size = batch.size();
        let mut target = 0;
        loop {
            if let Some(level) = self.levels.get(target) {
                size += level.size();
            }
            if size <= capacity(target) || target + 1 == MAX_LEVELS {
                break;
            }
            target += 1;
        }
        // Trop de suppressions en attente : tout est fusionné jusqu'au dernier niveau, où
        // elles disparaissent avec les clés qu'elles masquent.
        let pending = batch.dels.len() + self.levels.iter().map(|level| level.dels.len()).sum::<usize>();
        if pending > self.len / PENDING_DELETIONS_RATIO {
            if let Some(last) = self.levels.iter().rposition(|level| !level.is_empty()) {
                target = target.max(last);
            }
        }
        while self.levels.len() <= target {
            self.levels.push(Level::empty());
        }
        let mut parts: Vec<Level<N>> = vec![batch];
        for level in &mut self.levels[..=target] {
            if !level.is_empty() {
                parts.push(std::mem::replace(level, Level::empty()));
            }
        }
        // Fusions deux à deux, en commençant par les voisins les plus petits : un gros
        // lot n'est ainsi recopié qu'une fois.
        while parts.len() > 1 {
            let i = (0..parts.len() - 1)
                .min_by_key(|&i| parts[i].size() + parts[i + 1].size())
                .expect("au moins deux niveaux");
            parts[i] = merge_levels(&parts[i], &parts[i + 1]);
            parts.remove(i + 1);
        }
        let mut merged = parts.pop().expect("un niveau");
        if self.levels[target + 1..].iter().all(Level::is_empty) && !merged.dels.is_empty() {
            // Plus rien d'ancien à masquer : par l'invariant, ce cas ne se produit pas.
            debug_assert!(false, "suppressions orphelines au dernier niveau");
            merged.dels = Arc::new(Vec::new());
        }
        self.levels[target] = merged;
    }

    // ----- mode disque : choix du niveau cible et fusions --------------------------------

    /// Capacité du niveau `level`, en entrées.
    fn level_capacity(&self, level: usize) -> usize {
        match &self.disk {
            Some(disk) => disk.context.tuning().level_capacity(level),
            None => capacity(level),
        }
    }

    /// Nombre d'entrées du niveau `level`, en mémoire ou sur disque.
    fn level_size(&self, level: usize) -> usize {
        self.levels.get(level).map_or(0, Level::size)
            + self.disk.as_ref().and_then(|disk| disk.levels.get(level)).map_or(0, DiskLevel::size)
    }

    /// Indice du niveau non vide le plus ancien.
    fn last_level(&self) -> Option<usize> {
        let on_disk = self.disk.as_ref().and_then(|disk| disk.levels.iter().rposition(|level| !level.is_empty()));
        on_disk.or_else(|| self.levels.iter().rposition(|level| !level.is_empty()))
    }

    /// Nombre de suppressions en attente dans les niveaux.
    fn pending_deletions(&self) -> usize {
        self.levels.iter().map(|level| level.dels.len()).sum::<usize>()
            + self.disk.as_ref().map_or(0, |disk| disk.levels.iter().map(DiskLevel::dels_len).sum())
    }

    /// Nombre de niveaux tenus en mémoire : celui que fixe le budget, à moins qu'un
    /// niveau plus récent soit déjà sur disque (magasin rouvert avec un budget plus
    /// grand que celui sous lequel il a été écrit).
    fn memory_levels(&self) -> usize {
        let Some(disk) = &self.disk else { return MAX_LEVELS };
        let first_on_disk = disk.levels.iter().position(|level| !level.is_empty()).unwrap_or(MAX_LEVELS);
        disk.context.tuning().memory_levels.clamp(1, MAX_LEVELS).min(first_on_disk)
    }

    /// Premier niveau d'indice au moins `lowest` capable d'accueillir `extra` entrées
    /// et tout ce qui est plus récent que lui. Un niveau ne peut être la cible d'une
    /// fusion que s'il est en mémoire ou au-delà des niveaux volatils.
    fn choose_target(&self, extra: usize, lowest: usize) -> usize {
        let in_memory = self.memory_levels();
        let volatile = self.disk.as_ref().map_or(MAX_LEVELS, |disk| disk.context.tuning().memory_levels.clamp(1, MAX_LEVELS));
        let mut size = extra;
        let mut target = 0;
        loop {
            size = size.saturating_add(self.level_size(target));
            let allowed = target >= lowest && (target < in_memory || target >= volatile);
            if (allowed && size <= self.level_capacity(target)) || target + 1 == MAX_LEVELS {
                return target;
            }
            target += 1;
        }
    }

    /// Fusionne `batch` et les niveaux 0 à `target` dans le niveau `target`. En cas
    /// d'erreur, l'index n'est pas modifié.
    fn merge_down(&mut self, batch: Option<Level<N>>, target: usize) -> Result<(), StorageError> {
        let in_memory = self.memory_levels();
        // Parties en mémoire, de la plus récente à la plus ancienne. Les fusions deux à
        // deux commencent par les voisins les plus petits : un gros lot n'est ainsi
        // recopié qu'une fois.
        let mut parts: Vec<Level<N>> = batch.into_iter().collect();
        parts.extend(self.levels.iter().take(target + 1).filter(|level| !level.is_empty()).cloned());
        while parts.len() > 1 {
            let i = (0..parts.len() - 1)
                .min_by_key(|&i| parts[i].size() + parts[i + 1].size())
                .expect("au moins deux niveaux");
            parts[i] = merge_levels(&parts[i], &parts[i + 1]);
            parts.remove(i + 1);
        }
        let mut merged = parts.pop().unwrap_or_else(Level::empty);
        let disk = self.disk.as_ref().expect("fusion d'un index en mode disque");
        let older_on_disk = disk.levels.iter().skip(target + 1).any(|level| !level.is_empty());

        if target < in_memory {
            // Cible en mémoire : aucun niveau sur disque n'est touché.
            let older = older_on_disk
                || disk.levels.iter().any(|level| !level.is_empty())
                || self.levels.iter().skip(target + 1).any(|level| !level.is_empty());
            if !older && !merged.dels.is_empty() {
                debug_assert!(false, "suppressions orphelines au dernier niveau");
                merged.dels = Arc::new(Vec::new());
            }
            while self.levels.len() <= target {
                self.levels.push(Level::empty());
            }
            for level in &mut self.levels[..target] {
                *level = Level::empty();
            }
            self.levels[target] = merged;
            return Ok(());
        }

        // Cible sur disque : fusion en flux de la partie en mémoire et des niveaux sur
        // disque jusqu'à la cible, dans deux tranches neuves.
        debug_assert!(self.levels.len() <= target + 1, "niveau en mémoire plus ancien qu'un niveau sur disque");
        let mut sources: Vec<LevelSource<'_, N>> = Vec::with_capacity(target + 2);
        if !merged.is_empty() {
            sources.push(LevelSource {
                adds: Some(Source::Slice(&merged.adds[..])),
                dels: Some(Source::Slice(&merged.dels[..])),
            });
        }
        let mut on_disk = 0;
        for level in disk.levels.iter().take(target + 1).filter(|level| !level.is_empty()) {
            sources.push(LevelSource {
                adds: level.adds.as_ref().map(Source::Run),
                dels: level.dels.as_ref().map(Source::Run),
            });
            on_disk += 1;
        }
        let (adds, dels) = if merged.is_empty() && on_disk <= 1 {
            // Rien à fusionner : au plus un niveau sur disque, qui change de rang tel quel.
            match disk.levels.iter().take(target + 1).find(|level| !level.is_empty()) {
                Some(level) => (level.adds.clone(), level.dels.clone()),
                None => (None, None),
            }
        } else {
            merge_to_runs(&disk.context, sources, older_on_disk)?
        };
        let disk = self.disk.as_mut().expect("fusion d'un index en mode disque");
        while disk.levels.len() <= target {
            disk.levels.push(DiskLevel::default());
        }
        for level in &mut disk.levels[..target] {
            *level = DiskLevel::default();
        }
        disk.levels[target] = DiskLevel { adds, dels };
        self.levels.clear();
        Ok(())
    }

    /// Écrit sur disque le contenu des niveaux volatils : après l'appel, tout l'index
    /// est dans ses fichiers. Sans effet sur un index en mémoire.
    pub fn flush_volatile(&mut self) -> Result<(), StorageError> {
        let Some(disk) = &self.disk else { return Ok(()) };
        if self.levels.iter().all(Level::is_empty) {
            return Ok(());
        }
        let volatile = disk.context.tuning().memory_levels.clamp(1, MAX_LEVELS);
        let target = self.choose_target(0, volatile.min(MAX_LEVELS - 1));
        self.merge_down(None, target)
    }

    /// Construit un index en mémoire à partir de clés triées et sans doublon.
    pub fn from_sorted(mut keys: Vec<Key<N>>) -> Self {
        let mut index = Self::new();
        if !keys.is_empty() {
            keys.shrink_to_fit();
            debug_assert!(keys.windows(2).all(|w| w[0] < w[1]), "clés non triées");
            index.apply_in_memory(Level { adds: Arc::new(keys), dels: Arc::new(Vec::new()) });
        }
        index
    }

    /// Fusionne tous les niveaux en un seul : les recherches deviennent une unique
    /// dichotomie (en mode disque : une seule tranche à consulter).
    pub fn compact(&mut self) -> Result<(), StorageError> {
        if self.disk.is_some() {
            return self.compact_on_disk();
        }
        self.compact_in_memory();
        Ok(())
    }

    fn compact_on_disk(&mut self) -> Result<(), StorageError> {
        let disk = self.disk.as_ref().expect("index en mode disque");
        let on_disk: Vec<&DiskLevel> = disk.levels.iter().filter(|level| !level.is_empty()).collect();
        let volatile = self.levels.iter().any(|level| !level.is_empty());
        if !volatile && on_disk.len() <= 1 && on_disk.iter().all(|level| level.dels.is_none()) {
            return Ok(());
        }
        // Le niveau cible est celui qui convient à la taille du résultat, sans être
        // plus récent que le niveau non vide le plus ancien.
        let floor = disk.context.tuning().memory_levels.clamp(1, MAX_LEVELS).min(MAX_LEVELS - 1);
        let mut target = floor;
        while self.len > self.level_capacity(target) && target + 1 < MAX_LEVELS {
            target += 1;
        }
        let target = target.max(self.last_level().unwrap_or(0));
        self.merge_down(None, target)
    }

    fn compact_in_memory(&mut self) {
        let mut parts: Vec<Level<N>> =
            self.levels.iter().filter(|l| !l.is_empty()).cloned().collect();
        if parts.len() <= 1 && parts.iter().all(|l| l.dels.is_empty()) {
            return;
        }
        while parts.len() > 1 {
            let last = parts.len() - 1;
            parts[last - 1] = merge_levels(&parts[last - 1], &parts[last]);
            parts.pop();
        }
        let merged = parts.pop().expect("un niveau");
        let mut target = 0;
        while merged.size() > capacity(target) && target + 1 < MAX_LEVELS {
            target += 1;
        }
        self.levels = (0..target).map(|_| Level::empty()).collect();
        self.levels.push(merged);
    }

    /// Vrai si la clé est présente.
    ///
    /// En mode disque, une lecture qui échoue arme le verrou de défaillance du contexte
    /// (voir [`DiskContext::health`]) et la clé est réputée absente.
    pub fn contains(&self, key: &Key<N>) -> bool {
        for level in &self.levels {
            if level.adds.binary_search(key).is_ok() {
                return true;
            }
            if !level.dels.is_empty() && level.dels.binary_search(key).is_ok() {
                return false;
            }
        }
        match &self.disk {
            Some(disk) => disk.contains(key),
            None => false,
        }
    }

    /// Sonde pour tester la présence d'une suite **croissante** de clés (normalisation
    /// d'un lot trié).
    pub fn prober(&self) -> Prober<'_, N> {
        let disk = match &self.disk {
            Some(disk) => disk
                .levels
                .iter()
                .filter(|level| !level.is_empty())
                .map(|level| DiskCursors {
                    adds: level.adds.as_ref().map(|run| run.iter()),
                    dels: level.dels.as_ref().map(|run| run.iter()),
                })
                .collect(),
            None => Vec::new(),
        };
        Prober { levels: &self.levels, adds: [0; MAX_LEVELS], dels: [0; MAX_LEVELS], disk }
    }

    /// Parcourt, dans l'ordre, les clés de l'intervalle fermé `[low, high]`.
    pub fn range(&self, low: &Key<N>, high: &Key<N>) -> Scan<'_, N> {
        let mut scan = Scan::empty();
        for level in &self.levels {
            let adds = slice_range(&level.adds, low, high);
            let dels = slice_range(&level.dels, low, high);
            if !adds.is_empty() || !dels.is_empty() {
                scan.adds[scan.count] = adds;
                scan.dels[scan.count] = dels;
                scan.count += 1;
            }
        }
        if let Some(disk) = &self.disk {
            for level in &disk.levels {
                let adds = level.adds.as_ref().map(|run| run.range(low, high)).filter(|cursor| !cursor.is_empty());
                let dels = level.dels.as_ref().map(|run| run.range(low, high)).filter(|cursor| !cursor.is_empty());
                if adds.is_some() || dels.is_some() {
                    scan.disk.push(DiskCursors { adds, dels });
                }
            }
        }
        scan.mode = match (scan.count, scan.disk.len()) {
            (0 | 1, 0) => MODE_SINGLE,
            (_, 0) => MODE_MERGED,
            (0, 1) if scan.disk[0].dels.is_none() => MODE_RUN,
            _ => MODE_MIXED,
        };
        scan
    }

    /// Parcourt les clés commençant par `prefix`.
    pub fn prefix(&self, prefix: &[u64]) -> Scan<'_, N> {
        let (low, high) = prefix_bounds(prefix);
        self.range(&low, &high)
    }

    /// Parcourt toutes les clés.
    pub fn iter(&self) -> Scan<'_, N> {
        self.range(&[0; N], &[u64::MAX; N])
    }

    /// Nombre exact de clés de l'intervalle fermé `[low, high]`, en temps logarithmique.
    pub fn count_range(&self, low: &Key<N>, high: &Key<N>) -> usize {
        let mut adds = 0;
        let mut dels = 0;
        for level in &self.levels {
            adds += slice_range(&level.adds, low, high).len();
            dels += slice_range(&level.dels, low, high).len();
        }
        if let Some(disk) = &self.disk {
            let count = |run: &Option<Arc<RunFile>>| match run {
                Some(run) => run.count_range(low, high).unwrap_or_else(|error| {
                    disk.context.fail(&error);
                    0
                }) as usize,
                None => 0,
            };
            for level in &disk.levels {
                adds += count(&level.adds);
                dels += count(&level.dels);
            }
        }
        adds.saturating_sub(dels)
    }

    /// Nombre exact de clés commençant par `prefix`.
    pub fn count_prefix(&self, prefix: &[u64]) -> usize {
        if prefix.is_empty() {
            return self.len;
        }
        let (low, high) = prefix_bounds(prefix);
        self.count_range(&low, &high)
    }
}

/// Bornes fermées des clés commençant par `prefix`.
#[inline]
pub fn prefix_bounds<const N: usize>(prefix: &[u64]) -> (Key<N>, Key<N>) {
    let mut low = [0u64; N];
    let mut high = [u64::MAX; N];
    low[..prefix.len()].copy_from_slice(prefix);
    high[..prefix.len()].copy_from_slice(prefix);
    (low, high)
}

#[inline]
fn slice_range<'a, const N: usize>(
    slice: &'a [Key<N>],
    low: &Key<N>,
    high: &Key<N>,
) -> &'a [Key<N>] {
    if slice.is_empty() {
        return slice;
    }
    let start = slice.partition_point(|k| k < low);
    let end = start + slice[start..].partition_point(|k| k <= high);
    &slice[start..end]
}

impl OnDisk {
    fn contains<const N: usize>(&self, key: &Key<N>) -> bool {
        let found = |run: &Option<Arc<RunFile>>| match run {
            Some(run) => run.contains(key).unwrap_or_else(|error| {
                self.context.fail(&error);
                false
            }),
            None => false,
        };
        for level in &self.levels {
            if found(&level.adds) {
                return true;
            }
            if found(&level.dels) {
                return false;
            }
        }
        false
    }
}

/// Curseurs sur les deux tranches d'un niveau sur disque.
#[derive(Clone)]
struct DiskCursors<'a, const N: usize> {
    adds: Option<RunCursor<'a, N>>,
    dels: Option<RunCursor<'a, N>>,
}

/// Sonde de présence pour des clés présentées en ordre croissant.
pub struct Prober<'a, const N: usize> {
    levels: &'a [Level<N>],
    adds: [usize; MAX_LEVELS],
    dels: [usize; MAX_LEVELS],
    /// Niveaux sur disque, du plus récent au plus ancien : leurs curseurs n'avancent
    /// que vers l'avant, un bloc n'est lu qu'une fois.
    disk: Vec<DiskCursors<'a, N>>,
}

impl<const N: usize> Prober<'_, N> {
    /// Vrai si la clé est présente. Les appels successifs doivent porter sur des clés
    /// croissantes.
    pub fn contains(&mut self, key: &Key<N>) -> bool {
        for (i, level) in self.levels.iter().enumerate() {
            let position = gallop(&level.adds, self.adds[i], key);
            self.adds[i] = position;
            if level.adds.get(position) == Some(key) {
                return true;
            }
            if !level.dels.is_empty() {
                let position = gallop(&level.dels, self.dels[i], key);
                self.dels[i] = position;
                if level.dels.get(position) == Some(key) {
                    return false;
                }
            }
        }
        for level in &mut self.disk {
            if level.adds.as_mut().is_some_and(|cursor| cursor.seek_exact(key)) {
                return true;
            }
            if level.dels.as_mut().is_some_and(|cursor| cursor.seek_exact(key)) {
                return false;
            }
        }
        false
    }
}

/// Un seul niveau, en mémoire : l'itérateur lit un tableau.
const MODE_SINGLE: u8 = 0;
/// Plusieurs niveaux, tous en mémoire.
const MODE_MERGED: u8 = 1;
/// Une seule tranche sur disque, sans suppression : l'itérateur lit un curseur.
const MODE_RUN: u8 = 2;
/// Niveaux en mémoire et sur disque mêlés.
const MODE_MIXED: u8 = 3;

/// Parcours ordonné d'un intervalle d'un index.
#[derive(Clone)]
pub struct Scan<'a, const N: usize> {
    adds: [&'a [Key<N>]; MAX_LEVELS],
    dels: [&'a [Key<N>]; MAX_LEVELS],
    count: usize,
    mode: u8,
    /// Niveaux sur disque concernés, du plus récent au plus ancien ; tous sont plus
    /// anciens que les niveaux en mémoire.
    disk: Vec<DiskCursors<'a, N>>,
}

impl<'a, const N: usize> Scan<'a, N> {
    /// Parcours vide.
    pub fn empty() -> Self {
        Self { adds: [&[]; MAX_LEVELS], dels: [&[]; MAX_LEVELS], count: 0, mode: MODE_SINGLE, disk: Vec::new() }
    }

    /// Si le parcours ne porte que sur un niveau en mémoire, la tranche des clés
    /// restantes : le cas courant après un chargement en masse, que l'appelant peut
    /// parcourir sans passer par l'itérateur.
    #[inline]
    pub fn as_single_slice(&self) -> Option<&'a [Key<N>]> {
        if !self.disk.is_empty() {
            return None;
        }
        match self.count {
            0 => Some(&[]),
            1 => Some(self.adds[0]),
            _ => None,
        }
    }

    /// Tout parcours qui ne se réduit pas à un niveau en mémoire. [`Iterator::next`] ne
    /// contient ainsi qu'un appel hors ligne, tenu pour improbable, comme avant l'ajout
    /// du mode disque : le chemin d'un niveau unique, que les boucles des appelants
    /// intègrent, garde sa forme (mesuré : sans cela, les parcours du mode mémoire
    /// perdent jusqu'à un quart de leur débit). Cette fonction n'est qu'un aiguillage :
    /// le travail du mode disque est dans `next_on_disk`, qui n'est pas marquée froide.
    #[cold]
    fn next_slow(&mut self) -> Option<Key<N>> {
        if self.mode == MODE_MERGED { self.next_merged() } else { self.next_on_disk() }
    }

    /// Parcours dont au moins un niveau est sur disque.
    #[inline(never)]
    fn next_on_disk(&mut self) -> Option<Key<N>> {
        if self.mode == MODE_RUN {
            return self.disk[0].adds.as_mut().expect("tranche d'ajouts").next();
        }
        let memory = self.count;
        loop {
            // Plus petite clé en tête des ajouts ; à égalité, le niveau le plus récent.
            let mut best = usize::MAX;
            let mut best_key = [0u64; N];
            for i in 0..memory {
                if let Some(key) = self.adds[i].first() {
                    if best == usize::MAX || *key < best_key {
                        best = i;
                        best_key = *key;
                    }
                }
            }
            for (j, level) in self.disk.iter_mut().enumerate() {
                if let Some(key) = level.adds.as_mut().and_then(|cursor| cursor.peek()) {
                    if best == usize::MAX || key < best_key {
                        best = memory + j;
                        best_key = key;
                    }
                }
            }
            if best == usize::MAX {
                return None;
            }
            if best < memory {
                self.adds[best] = &self.adds[best][1..];
            } else {
                self.disk[best - memory].adds.as_mut().expect("tranche d'ajouts").advance();
            }
            // La clé est visible si aucun niveau plus récent ne la supprime.
            let mut deleted = false;
            for j in 0..best.min(memory) {
                let dels = self.dels[j];
                if dels.is_empty() {
                    continue;
                }
                let position = gallop(dels, 0, &best_key);
                self.dels[j] = &dels[position..];
                if self.dels[j].first() == Some(&best_key) {
                    deleted = true;
                    break;
                }
            }
            if !deleted && best > memory {
                for level in &mut self.disk[..best - memory] {
                    if level.dels.as_mut().is_some_and(|cursor| cursor.seek_exact(&best_key)) {
                        deleted = true;
                        break;
                    }
                }
            }
            if !deleted {
                return Some(best_key);
            }
        }
    }

    #[inline(never)]
    fn next_merged(&mut self) -> Option<Key<N>> {
        loop {
            let mut best = usize::MAX;
            let mut best_key = [0u64; N];
            for i in 0..self.count {
                if let Some(key) = self.adds[i].first() {
                    if best == usize::MAX || *key < best_key {
                        best = i;
                        best_key = *key;
                    }
                }
            }
            if best == usize::MAX {
                return None;
            }
            self.adds[best] = &self.adds[best][1..];
            // La clé est visible si aucun niveau plus récent ne la supprime.
            let mut deleted = false;
            for j in 0..best {
                let dels = self.dels[j];
                if dels.is_empty() {
                    continue;
                }
                let position = gallop(dels, 0, &best_key);
                self.dels[j] = &dels[position..];
                if self.dels[j].first() == Some(&best_key) {
                    deleted = true;
                    break;
                }
            }
            if !deleted {
                return Some(best_key);
            }
        }
    }
}

impl<const N: usize> Iterator for Scan<'_, N> {
    type Item = Key<N>;

    #[inline]
    fn next(&mut self) -> Option<Key<N>> {
        if self.mode == MODE_SINGLE {
            let (first, rest) = self.adds[0].split_first()?;
            self.adds[0] = rest;
            return Some(*first);
        }
        self.next_slow()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let mut adds: usize = self.adds[..self.count].iter().map(|s| s.len()).sum();
        for level in &self.disk {
            adds += level.adds.as_ref().map_or(0, |cursor| cursor.remaining() as usize);
        }
        match self.mode {
            MODE_SINGLE | MODE_RUN => (adds, Some(adds)),
            _ => (0, Some(adds)),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Générateur pseudo-aléatoire déterministe (xorshift64*).
    pub(crate) struct Rng(pub u64);

    impl Rng {
        pub(crate) fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        pub(crate) fn below(&mut self, bound: u64) -> u64 {
            self.next() % bound
        }
    }

    fn normalized(
        index: &LsmIndex<3>,
        model: &BTreeSet<Key<3>>,
        ops: &[(Key<3>, bool)],
    ) -> (Vec<Key<3>>, Vec<Key<3>>) {
        // Dernière opération par clé, puis normalisation contre l'index.
        let mut last: std::collections::BTreeMap<Key<3>, bool> = Default::default();
        for (key, add) in ops {
            last.insert(*key, *add);
        }
        let mut prober = index.prober();
        let (mut adds, mut dels) = (Vec::new(), Vec::new());
        for (key, add) in last {
            let present = prober.contains(&key);
            assert_eq!(present, model.contains(&key), "sonde incohérente pour {key:?}");
            assert_eq!(present, index.contains(&key));
            if add && !present {
                adds.push(key);
            } else if !add && present {
                dels.push(key);
            }
        }
        (adds, dels)
    }

    fn check(index: &LsmIndex<3>, model: &BTreeSet<Key<3>>, rng: &mut Rng) {
        assert_eq!(index.len(), model.len());
        assert!(index.iter().eq(model.iter().copied()), "parcours complet");
        for _ in 0..20 {
            let s = rng.below(12);
            let p = rng.below(5);
            let expected: Vec<Key<3>> =
                model.range([s, 0, 0]..=[s, u64::MAX, u64::MAX]).copied().collect();
            assert_eq!(index.prefix(&[s]).collect::<Vec<_>>(), expected);
            assert_eq!(index.count_prefix(&[s]), expected.len());
            let expected: Vec<Key<3>> =
                model.range([s, p, 0]..=[s, p, u64::MAX]).copied().collect();
            assert_eq!(index.prefix(&[s, p]).collect::<Vec<_>>(), expected);
            assert_eq!(index.count_prefix(&[s, p]), expected.len());
        }
    }

    #[test]
    fn set_helpers() {
        let a: Vec<Key<1>> = (0..100).map(|i| [i * 2]).collect();
        let b: Vec<Key<1>> = vec![[4], [5], [198], [500]];
        let d = difference(&a, &b);
        assert_eq!(d.len(), 98);
        assert!(!d.contains(&[4]) && !d.contains(&[198]) && d.contains(&[6]));
        assert!(matches!(difference(&a, &[[1], [3]]), Cow::Borrowed(_)));
        assert!(matches!(difference(&a, &[]), Cow::Borrowed(_)));
        let u = union(&a, &b);
        assert_eq!(u.len(), 102);
        assert!(u.windows(2).all(|w| w[0] < w[1]));
        let c: Vec<Key<1>> = (0..100).map(|i| [i * 2 + 1]).collect();
        let u = union(&a, &c);
        assert_eq!(u, (0..200).map(|i| [i]).collect::<Vec<Key<1>>>());
        assert_eq!(gallop(&a, 0, &[51]), 26);
        assert_eq!(gallop(&a, 26, &[52]), 26);
        assert_eq!(gallop(&a, 0, &[1000]), 100);
        assert_eq!(gallop(&a, 100, &[1000]), 100);
    }

    #[test]
    fn random_operations_match_a_btreeset() {
        let mut rng = Rng(0x1234_5678_9ABC_DEF1);
        let mut index = LsmIndex::<3>::new();
        let mut model = BTreeSet::new();
        for round in 0..400 {
            let batch_size = match round % 7 {
                0 => 1,
                1 => 3,
                2 => 50,
                3 => 700,
                4 => 5000,
                5 => 20,
                _ => 1500,
            };
            let delete_bias = if round % 5 == 4 { 70 } else { 25 };
            let ops: Vec<(Key<3>, bool)> = (0..batch_size)
                .map(|_| {
                    let key = [rng.below(12), rng.below(5), rng.below(300)];
                    (key, rng.below(100) >= delete_bias)
                })
                .collect();
            let (adds, dels) = normalized(&index, &model, &ops);
            for key in &adds {
                model.insert(*key);
            }
            for key in &dels {
                model.remove(key);
            }
            index.apply(adds, dels).unwrap();
            if round % 10 == 0 {
                check(&index, &model, &mut rng);
            }
            if round == 250 {
                let before = index.clone();
                index.compact().unwrap();
                assert!(index.level_count() <= 1);
                assert!(index.iter().eq(before.iter()));
            }
        }
        check(&index, &model, &mut rng);
        assert!(index.level_count() >= 1);
    }

    #[test]
    fn snapshots_are_isolated() {
        let mut index = LsmIndex::<2>::new();
        index.apply(vec![[1, 1], [2, 2]], vec![]).unwrap();
        let snapshot = index.clone();
        index.apply(vec![[3, 3]], vec![[1, 1]]).unwrap();
        assert_eq!(snapshot.iter().collect::<Vec<_>>(), [[1, 1], [2, 2]]);
        assert_eq!(index.iter().collect::<Vec<_>>(), [[2, 2], [3, 3]]);
        assert_eq!((snapshot.len(), index.len()), (2, 2));
    }

    #[test]
    fn bulk_then_trickle() {
        let keys: Vec<Key<3>> = (0..200_000u64).map(|i| [i / 100, i % 100, i]).collect();
        let mut index = LsmIndex::from_sorted(keys.clone());
        assert_eq!(index.len(), 200_000);
        assert_eq!(index.level_count(), 1);
        assert!(index.iter().as_single_slice().is_some());
        // De petites écritures ne recopient pas le gros niveau.
        let big_before = index.levels.iter().find(|l| !l.is_empty()).unwrap().adds.clone();
        for i in 0..100u64 {
            index.apply(vec![[5000 + i, 0, 0]], vec![[i, 1, i * 100 + 1]]).unwrap();
        }
        let big_after = index.levels.iter().rev().find(|l| !l.is_empty()).unwrap().adds.clone();
        assert!(Arc::ptr_eq(&big_before, &big_after));
        assert_eq!(index.len(), 200_000);
        assert!(!index.contains(&[7, 1, 701]));
        assert!(index.contains(&[7, 2, 702]));
        assert!(index.contains(&[5007, 0, 0]));
        assert_eq!(index.count_prefix(&[7]), 99);
        assert_eq!(index.prefix(&[7]).count(), 99);
        assert_eq!(index.prefix(&[7, 1]).count(), 0);
        // Réinsertion d'une clé supprimée : les deux marques s'annulent à la fusion.
        index.apply(vec![[7, 1, 701]], vec![]).unwrap();
        assert!(index.contains(&[7, 1, 701]));
        assert_eq!(index.prefix(&[7]).count(), 100);
        index.compact().unwrap();
        assert_eq!(index.level_count(), 1);
        assert_eq!(index.len(), 200_001);
        assert_eq!(index.iter().count(), 200_001);
    }

    /// Les suppressions en attente ne dépassent pas le quart des clés visibles : au-delà,
    /// elles sont fusionnées avec les clés qu'elles masquent, et leur mémoire est rendue.
    #[test]
    fn pending_deletions_are_bounded() {
        let key_bytes = 3 * 8;
        let keys: Vec<Key<3>> = (0..200_000u64).map(|i| [i / 100, i % 100, i]).collect();
        let mut index = LsmIndex::from_sorted(keys.clone());
        assert_eq!(index.memory_bytes(), 200_000 * key_bytes);
        // 40 000 suppressions (un cinquième de ce qui reste) : en attente dans un niveau
        // récent, le gros niveau n'est pas recopié.
        let big = index.levels.iter().find(|l| !l.is_empty()).unwrap().adds.clone();
        index.apply(vec![], keys[..40_000].to_vec()).unwrap();
        assert_eq!(index.len(), 160_000);
        assert!(index.levels.iter().any(|l| Arc::ptr_eq(&l.adds, &big)));
        assert_eq!(index.memory_bytes(), 240_000 * key_bytes);
        // 1 000 de plus : le quart des 159 000 clés visibles est dépassé, tout fusionne.
        index.apply(vec![], keys[40_000..41_000].to_vec()).unwrap();
        assert_eq!(index.len(), 159_000);
        assert_eq!(index.level_count(), 1);
        assert_eq!(index.memory_bytes(), 159_000 * key_bytes);
        assert!(index.iter().eq(keys[41_000..].iter().copied()));
        // De petites suppressions s'accumulent sans fusion complète jusqu'au même seuil.
        let big = index.levels.iter().find(|l| !l.is_empty()).unwrap().adds.clone();
        for i in 0..30_000 {
            index.apply(vec![], vec![keys[41_000 + i]]).unwrap();
        }
        assert_eq!(index.len(), 129_000);
        assert!(index.levels.iter().any(|l| Arc::ptr_eq(&l.adds, &big)));
        for i in 30_000..33_000 {
            index.apply(vec![], vec![keys[41_000 + i]]).unwrap();
        }
        assert_eq!(index.len(), 126_000);
        assert!(!index.levels.iter().any(|l| Arc::ptr_eq(&l.adds, &big)));
        let dead: usize = index.levels.iter().map(|l| l.dels.len()).sum();
        assert!(dead <= index.len() / 4, "{dead} suppressions en attente");
        assert!(index.iter().eq(keys[74_000..].iter().copied()));
        // Tout supprimer ne laisse rien.
        index.apply(vec![], keys[74_000..].to_vec()).unwrap();
        assert!(index.is_empty());
        assert_eq!(index.memory_bytes(), 0);
        // Un lot plus grand que les niveaux existants descend aussi loin que sa taille
        // l'exige, même quand ses suppressions déclenchent la fusion complète.
        let mut index = LsmIndex::from_sorted(keys[..3_500].to_vec());
        index.apply(keys[10_000..15_000].to_vec(), keys[..3_000].to_vec()).unwrap();
        assert_eq!(index.len(), 5_500);
        assert_eq!(index.memory_bytes(), 5_500 * key_bytes);
        assert!(index.levels.iter().enumerate().all(|(level, content)| content.size() <= capacity(level)));
    }

    // ----- mode disque --------------------------------------------------------------------

    use crate::disk::context::Tuning;
    use crate::disk::run::tests::{TempDir, test_context_with};

    /// Réglages réduits : des niveaux de quelques entrées et des blocs de quelques clés
    /// multiplient fusions, niveaux et blocs sur de petits jeux.
    fn small_tuning(memory_levels: usize, level_base: usize, level_fanout_bits: u32, cache_bytes: usize) -> Tuning {
        Tuning { cache_bytes, memory_levels, level_base, level_fanout_bits, io_buffer: 256, ..Tuning::from_budget(0) }
    }

    fn files(directory: &TempDir) -> Vec<u64> {
        let mut ids: Vec<u64> = std::fs::read_dir(&directory.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .map(|name| crate::disk::context::parse_run_name(&name).unwrap_or_else(|| panic!("fichier inattendu : {name}")))
            .collect();
        ids.sort_unstable();
        ids
    }

    fn run_ids(index: &LsmIndex<3>) -> Vec<u64> {
        let mut ids: Vec<u64> = index.runs().map(|run| run.id()).collect();
        ids.sort_unstable();
        ids
    }

    /// Vérifie les invariants de placement d'un index en mode disque.
    fn check_placement(index: &LsmIndex<3>) {
        let disk = index.disk.as_ref().unwrap();
        let first_on_disk = disk.levels.iter().position(|level| !level.is_empty()).unwrap_or(MAX_LEVELS);
        for (i, level) in index.levels.iter().enumerate() {
            assert!(level.is_empty() || i < first_on_disk, "niveau {i} en mémoire derrière un niveau sur disque");
            assert!(level.is_empty() || i < disk.context.tuning().memory_levels, "niveau {i} en mémoire");
        }
        // Le niveau non vide le plus ancien ne porte aucune suppression.
        if let Some(last) = index.last_level() {
            let dels = index.levels.get(last).map_or(0, |level| level.dels.len())
                + disk.levels.get(last).map_or(0, DiskLevel::dels_len);
            assert_eq!(dels, 0, "suppressions au dernier niveau");
        }
        let visible: usize = index.levels.iter().map(|l| l.adds.len()).sum::<usize>()
            + disk.levels.iter().map(DiskLevel::adds_len).sum::<usize>()
            - index.pending_deletions();
        assert_eq!(visible, index.len());
    }

    fn disk_scenario(seed: u64, tuning: Tuning, block_bytes: usize, rounds: usize) {
        let directory = TempDir::new("lsm");
        let context = test_context_with(&directory, block_bytes, tuning);
        let mut rng = Rng(seed);
        let mut index = LsmIndex::<3>::with_disk(&context);
        let mut model = BTreeSet::new();
        assert!(index.is_on_disk() && index.is_empty());
        for round in 0..rounds {
            let batch_size = match round % 7 {
                0 => 1,
                1 => 3,
                2 => 50,
                3 => 300,
                4 => 1200,
                5 => 20,
                _ => 600,
            };
            let delete_bias = if round % 5 == 4 { 70 } else { 25 };
            let ops: Vec<(Key<3>, bool)> = (0..batch_size)
                .map(|_| {
                    let key = [rng.below(12), rng.below(5), rng.below(300)];
                    (key, rng.below(100) >= delete_bias)
                })
                .collect();
            let (adds, dels) = normalized(&index, &model, &ops);
            let snapshot = (round % 13 == 5).then(|| (index.clone(), model.clone()));
            for key in &adds {
                model.insert(*key);
            }
            for key in &dels {
                model.remove(key);
            }
            index.apply(adds, dels).unwrap();
            check_placement(&index);
            if round % 6 == 0 {
                check(&index, &model, &mut rng);
            }
            if let Some((old_index, old_model)) = snapshot {
                // L'instantané pris avant le lot lit toujours ses fichiers.
                assert!(old_index.iter().eq(old_model.iter().copied()), "instantané modifié au tour {round}");
            }
            match round % 29 {
                11 => {
                    index.flush_volatile().unwrap();
                    assert_eq!(index.volatile_len(), 0);
                    check_placement(&index);
                    check(&index, &model, &mut rng);
                }
                23 => {
                    index.compact().unwrap();
                    assert!(index.level_count() <= 1, "{} niveaux après compactage", index.level_count());
                    assert_eq!(index.volatile_len(), 0);
                    check_placement(&index);
                    check(&index, &model, &mut rng);
                }
                17 => {
                    // Réouverture : les niveaux sur disque décrits au manifeste suffisent
                    // à retrouver l'index une fois les niveaux volatils écrits.
                    index.flush_volatile().unwrap();
                    let described = index.disk_levels();
                    let reopened = LsmIndex::<3>::from_disk(&context, index.len(), &described).unwrap();
                    assert_eq!(reopened.disk_levels(), described);
                    check(&reopened, &model, &mut rng);
                    assert!(LsmIndex::<3>::from_disk(&context, index.len() + 1, &described).is_err());
                }
                _ => {}
            }
            // Aucun fichier en trop : ceux de l'index, pas un de plus.
            assert_eq!(files(&directory), run_ids(&index), "fichiers au tour {round}");
        }
        check(&index, &model, &mut rng);
        assert!(context.health().is_ok());
        assert!(index.disk_bytes() > 0 && index.level_count() >= 1);
        drop(index);
        assert!(files(&directory).is_empty(), "des fichiers survivent à l'index");
    }

    #[test]
    fn disk_random_operations_match_a_btreeset() {
        // Un niveau volatil de 16 entrées, rapport 4 entre niveaux, blocs de 2 clés, cache
        // minuscule : toutes les lectures passent par le fichier.
        disk_scenario(0x1234_5678_9ABC_DEF1, small_tuning(1, 16, 2, 4096), 48, 200);
        // Deux niveaux volatils, rapport 2, blocs de 4 clés, sans cache.
        disk_scenario(0x0BAD_CAFE_F00D_0001, small_tuning(2, 8, 1, 0), 96, 200);
        // Capacités usuelles du premier niveau, blocs de 16 clés.
        disk_scenario(0x5EED_5EED_5EED_5EED, small_tuning(1, 256, 4, 1 << 20), 384, 150);
        // Tout sur disque dès la première clé ou presque.
        disk_scenario(0x7777_1111_3333_9999, small_tuning(1, 1, 3, 1 << 16), 48, 120);
    }

    #[test]
    fn disk_levels_are_placed_by_the_budget() {
        let directory = TempDir::new("lsm-placement");
        let keys: Vec<Key<3>> = (0..5000u64).map(|i| [i / 100, i % 100, i]).collect();
        // Un niveau volatil de 16 entrées : 10 clés restent en mémoire, la suite va sur disque.
        let context = test_context_with(&directory, 96, small_tuning(1, 16, 4, 1 << 16));
        let mut index = LsmIndex::<3>::with_disk(&context);
        index.apply(keys[..10].to_vec(), vec![]).unwrap();
        assert_eq!((index.volatile_len(), index.disk_levels().len(), index.disk_bytes()), (10, 0, 0));
        index.apply(keys[10..40].to_vec(), vec![]).unwrap();
        assert_eq!(index.volatile_len(), 0);
        assert_eq!(index.disk_levels(), [DiskLevelInfo { level: 1, adds: Some((1, 40)), dels: None }]);
        // Un gros lot descend directement au niveau que sa taille exige.
        index.apply(keys[40..3000].to_vec(), vec![]).unwrap();
        let levels = index.disk_levels();
        assert_eq!(levels.len(), 1);
        assert_eq!((levels[0].level, levels[0].adds.map(|(_, len)| len)), (2, Some(3000)));
        // De petites écritures ne réécrivent pas le gros fichier.
        let big = levels[0].adds.unwrap().0;
        index.apply(vec![keys[3000]], vec![keys[5]]).unwrap();
        index.apply(vec![keys[3001]], vec![keys[6]]).unwrap();
        assert_eq!(index.volatile_len(), 4);
        assert!(index.runs().any(|run| run.id() == big));
        assert_eq!(index.len(), 3000);
        assert!(!index.contains(&keys[5]) && index.contains(&keys[7]) && index.contains(&keys[3001]));
        assert_eq!(index.count_prefix(&[0]), 98);
        assert_eq!(index.prefix(&[0]).count(), 98);
        // Vidage : les niveaux volatils rejoignent le premier niveau sur disque.
        index.flush_volatile().unwrap();
        assert_eq!(index.volatile_len(), 0);
        let levels = index.disk_levels();
        assert_eq!(levels.iter().map(|l| l.level).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(levels[0].dels.map(|(_, len)| len), Some(2));
        assert_eq!(index.iter().count(), 3000);
        // Un index sans niveau volatil ne se vide pas deux fois.
        let before = run_ids(&index);
        index.flush_volatile().unwrap();
        assert_eq!(run_ids(&index), before);
        // Compactage : une seule tranche, sans suppression ; un second est sans effet.
        index.compact().unwrap();
        let levels = index.disk_levels();
        assert_eq!(levels.len(), 1);
        assert_eq!((levels[0].adds.map(|(_, len)| len), levels[0].dels), (Some(3000), None));
        let before = run_ids(&index);
        index.compact().unwrap();
        assert_eq!(run_ids(&index), before);
        // Un parcours sur une tranche unique lit le curseur directement.
        assert_eq!(index.iter().mode, MODE_RUN);
        assert_eq!(index.iter().size_hint(), (3000, Some(3000)));
        assert!(index.iter().as_single_slice().is_none());
        // Vider l'index lâche ses fichiers ; il reste en mode disque.
        index.clear();
        assert!(index.is_empty() && index.is_on_disk() && index.iter().next().is_none());
        assert!(files(&directory).is_empty());
        index.apply(keys[..20].to_vec(), vec![]).unwrap();
        assert_eq!(index.disk_levels().len(), 1);
    }

    #[test]
    fn disk_index_reopens_under_another_budget() {
        let directory = TempDir::new("lsm-budget");
        let keys: Vec<Key<3>> = (0..4000u64).map(|i| [i / 50, i % 50, i]).collect();
        let mut model: BTreeSet<Key<3>> = BTreeSet::new();
        let mut rng = Rng(42);
        // Écrit avec un seul niveau volatil : le niveau 1 est sur disque.
        let narrow = test_context_with(&directory, 96, small_tuning(1, 16, 2, 1 << 16));
        let mut index = LsmIndex::<3>::with_disk(&narrow);
        for chunk in keys[..300].chunks(20) {
            index.apply(chunk.to_vec(), vec![]).unwrap();
            model.extend(chunk);
        }
        index.flush_volatile().unwrap();
        let described = index.disk_levels();
        assert!(described.iter().any(|level| level.level == 1), "{described:?}");
        index.runs().for_each(|run| run.mark_live());
        let len = index.len();
        drop(index);
        // Rouvert avec trois niveaux volatils : le niveau 1, déjà sur disque, y reste
        // jusqu'à sa prochaine fusion ; rien n'est en mémoire derrière lui.
        let wide = test_context_with(&directory, 96, small_tuning(3, 16, 2, 1 << 16));
        let mut index = LsmIndex::<3>::from_disk(&wide, len, &described).unwrap();
        check(&index, &model, &mut rng);
        for chunk in keys[300..2000].chunks(7) {
            index.apply(chunk.to_vec(), vec![]).unwrap();
            model.extend(chunk);
            check_placement(&index);
        }
        check(&index, &model, &mut rng);
        assert!(index.disk_levels().iter().all(|level| level.level >= 3), "{:?}", index.disk_levels());
        // Et dans l'autre sens : écrit large, rouvert étroit.
        index.flush_volatile().unwrap();
        let described = index.disk_levels();
        index.runs().for_each(|run| run.mark_live());
        let len = index.len();
        drop(index);
        let narrow = test_context_with(&directory, 96, small_tuning(1, 16, 2, 1 << 16));
        let mut index = LsmIndex::<3>::from_disk(&narrow, len, &described).unwrap();
        for chunk in keys[2000..].chunks(11) {
            index.apply(chunk.to_vec(), vec![]).unwrap();
            model.extend(chunk);
            check_placement(&index);
        }
        let removed: Vec<Key<3>> = keys.iter().copied().step_by(3).collect();
        for key in &removed {
            model.remove(key);
        }
        index.apply(vec![], removed).unwrap();
        check_placement(&index);
        check(&index, &model, &mut rng);
    }

    #[test]
    fn disk_read_errors_stop_scans_and_fail_writes() {
        let directory = TempDir::new("lsm-erreur");
        let context = test_context_with(&directory, 96, small_tuning(1, 16, 2, 0));
        let keys: Vec<Key<3>> = (0..400u64).map(|i| [i / 20, i % 20, i]).collect();
        let mut index = LsmIndex::<3>::with_disk(&context);
        index.apply(keys.clone(), vec![]).unwrap();
        assert_eq!(index.iter().count(), 400);
        // Altère un bloc de données au milieu de la tranche.
        let run = index.runs().next().unwrap();
        let path = context.run_path(run.id());
        let mut bytes = std::fs::read(&path).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0x55;
        std::fs::write(&path, &bytes).unwrap();
        assert!(context.health().is_ok());
        // Le parcours s'arrête au bloc altéré et arme le verrou de défaillance.
        let read = index.iter().count();
        assert!(read > 0 && read < 400, "{read} clés lues");
        let message = context.health().unwrap_err().to_string();
        assert!(message.contains("altéré") && message.contains("rouvert"), "{message}");
        // Un lot qui tient dans un niveau plus récent ne lit pas le niveau altéré.
        let small: Vec<Key<3>> = (0..40u64).map(|i| [800, i, i]).collect();
        index.apply(small, vec![]).unwrap();
        // Une écriture qui doit fusionner ce niveau échoue et laisse l'index intact.
        let before = (index.len(), index.disk_levels(), index.volatile_len());
        let more: Vec<Key<3>> = (0..700u64).map(|i| [900, i, i]).collect();
        let error = index.apply(more, vec![]).unwrap_err().to_string();
        assert!(error.contains("altéré"), "{error}");
        assert_eq!((index.len(), index.disk_levels(), index.volatile_len()), before);
        assert_eq!(files(&directory), run_ids(&index));
        // Les petites écritures, qui restent en mémoire, passent encore.
        index.apply(vec![[900, 0, 0]], vec![]).unwrap();
        assert!(index.contains(&[900, 0, 0]));
    }

    #[test]
    fn memory_index_ignores_disk_operations() {
        let mut index = LsmIndex::<2>::from_sorted(vec![[1, 1], [2, 2]]);
        assert!(!index.is_on_disk());
        index.flush_volatile().unwrap();
        assert_eq!((index.volatile_len(), index.disk_bytes(), index.disk_levels().len()), (2, 0, 0));
        assert_eq!(index.runs().count(), 0);
        index.clear();
        assert!(index.is_empty() && !index.is_on_disk());
        assert!(LsmIndex::<2>::from_sorted(Vec::new()).is_empty());
    }

    #[test]
    fn empty_index() {
        let index = LsmIndex::<3>::new();
        assert!(index.is_empty());
        assert_eq!(index.iter().next(), None);
        assert_eq!(index.count_prefix(&[1]), 0);
        assert!(!index.contains(&[1, 2, 3]));
        assert_eq!(Scan::<3>::empty().next(), None);
    }
}
