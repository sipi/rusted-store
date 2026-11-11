//! Index ordonné en mémoire, structuré en niveaux (LSM).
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
//! **Invariant de normalisation** : un lot n'ajoute que des clés absentes de l'index et
//! ne supprime que des clés présentes (l'appelant normalise, voir [`LsmIndex::prober`]).
//! Il en découle que, pour une clé donnée, ajouts et suppressions alternent d'un niveau
//! à l'autre, que le nombre de clés visibles vaut `Σ ajouts − Σ suppressions`, y compris
//! sur tout intervalle, et que les fusions peuvent annuler les paires ajout/suppression.

use std::borrow::Cow;
use std::sync::Arc;

/// Clé d'index.
pub type Key<const N: usize> = [u64; N];

const BASE_CAPACITY: usize = 4096;
const FANOUT_BITS: u32 = 4;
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

/// Index ordonné de clés `[u64; N]`.
#[derive(Clone)]
pub struct LsmIndex<const N: usize> {
    /// Niveaux, du plus récent (index 0) au plus ancien.
    levels: Vec<Level<N>>,
    len: usize,
}

impl<const N: usize> Default for LsmIndex<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> LsmIndex<N> {
    pub fn new() -> Self {
        Self { levels: Vec::new(), len: 0 }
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
    }

    /// Octets occupés par les tableaux de l'index.
    pub fn memory_bytes(&self) -> usize {
        self.levels.iter().map(|l| (l.adds.capacity() + l.dels.capacity()) * N * 8).sum()
    }

    /// Applique un lot **normalisé** : `adds` et `dels` sont triés, sans doublon,
    /// disjoints ; aucune clé de `adds` n'est présente, toutes celles de `dels` le sont.
    pub fn apply(&mut self, mut adds: Vec<Key<N>>, mut dels: Vec<Key<N>>) {
        if adds.is_empty() && dels.is_empty() {
            return;
        }
        // Le lot devient un niveau tel quel : il ne garde pas la capacité que sa
        // constitution a pu laisser (croissance par doublement, doublons écartés).
        adds.shrink_to_fit();
        dels.shrink_to_fit();
        debug_assert!(adds.windows(2).all(|w| w[0] < w[1]), "ajouts non triés");
        debug_assert!(dels.windows(2).all(|w| w[0] < w[1]), "suppressions non triées");
        debug_assert!(self.len + adds.len() >= dels.len());
        self.len = self.len + adds.len() - dels.len();
        let batch = Level { adds: Arc::new(adds), dels: Arc::new(dels) };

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

    /// Construit un index à partir de clés triées et sans doublon.
    pub fn from_sorted(keys: Vec<Key<N>>) -> Self {
        let mut index = Self::new();
        index.apply(keys, Vec::new());
        index
    }

    /// Fusionne tous les niveaux en un seul : les recherches deviennent une unique
    /// dichotomie.
    pub fn compact(&mut self) {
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
    pub fn contains(&self, key: &Key<N>) -> bool {
        for level in &self.levels {
            if level.adds.binary_search(key).is_ok() {
                return true;
            }
            if !level.dels.is_empty() && level.dels.binary_search(key).is_ok() {
                return false;
            }
        }
        false
    }

    /// Sonde pour tester la présence d'une suite **croissante** de clés (normalisation
    /// d'un lot trié).
    pub fn prober(&self) -> Prober<'_, N> {
        Prober { levels: &self.levels, adds: [0; MAX_LEVELS], dels: [0; MAX_LEVELS] }
    }

    /// Parcourt, dans l'ordre, les clés de l'intervalle fermé `[low, high]`.
    pub fn range(&self, low: &Key<N>, high: &Key<N>) -> Scan<'_, N> {
        let mut scan = Scan { adds: [&[]; MAX_LEVELS], dels: [&[]; MAX_LEVELS], count: 0 };
        for level in &self.levels {
            let adds = slice_range(&level.adds, low, high);
            let dels = slice_range(&level.dels, low, high);
            if !adds.is_empty() || !dels.is_empty() {
                scan.adds[scan.count] = adds;
                scan.dels[scan.count] = dels;
                scan.count += 1;
            }
        }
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

/// Sonde de présence pour des clés présentées en ordre croissant.
pub struct Prober<'a, const N: usize> {
    levels: &'a [Level<N>],
    adds: [usize; MAX_LEVELS],
    dels: [usize; MAX_LEVELS],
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
        false
    }
}

/// Parcours ordonné d'un intervalle d'un index.
#[derive(Clone)]
pub struct Scan<'a, const N: usize> {
    adds: [&'a [Key<N>]; MAX_LEVELS],
    dels: [&'a [Key<N>]; MAX_LEVELS],
    count: usize,
}

impl<'a, const N: usize> Scan<'a, N> {
    /// Parcours vide.
    pub fn empty() -> Self {
        Self { adds: [&[]; MAX_LEVELS], dels: [&[]; MAX_LEVELS], count: 0 }
    }

    /// Si le parcours ne porte que sur un niveau, la tranche des clés restantes : le
    /// cas courant après un chargement en masse, que l'appelant peut parcourir sans
    /// passer par l'itérateur.
    #[inline]
    pub fn as_single_slice(&self) -> Option<&'a [Key<N>]> {
        match self.count {
            0 => Some(&[]),
            1 => Some(self.adds[0]),
            _ => None,
        }
    }

    #[cold]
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
        if self.count <= 1 {
            let (first, rest) = self.adds[0].split_first()?;
            self.adds[0] = rest;
            return Some(*first);
        }
        self.next_merged()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let adds: usize = self.adds[..self.count].iter().map(|s| s.len()).sum();
        if self.count <= 1 { (adds, Some(adds)) } else { (0, Some(adds)) }
    }
}

#[cfg(test)]
mod tests {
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
            index.apply(adds, dels);
            if round % 10 == 0 {
                check(&index, &model, &mut rng);
            }
            if round == 250 {
                let before = index.clone();
                index.compact();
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
        index.apply(vec![[1, 1], [2, 2]], vec![]);
        let snapshot = index.clone();
        index.apply(vec![[3, 3]], vec![[1, 1]]);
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
            index.apply(vec![[5000 + i, 0, 0]], vec![[i, 1, i * 100 + 1]]);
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
        index.apply(vec![[7, 1, 701]], vec![]);
        assert!(index.contains(&[7, 1, 701]));
        assert_eq!(index.prefix(&[7]).count(), 100);
        index.compact();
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
        index.apply(vec![], keys[..40_000].to_vec());
        assert_eq!(index.len(), 160_000);
        assert!(index.levels.iter().any(|l| Arc::ptr_eq(&l.adds, &big)));
        assert_eq!(index.memory_bytes(), 240_000 * key_bytes);
        // 1 000 de plus : le quart des 159 000 clés visibles est dépassé, tout fusionne.
        index.apply(vec![], keys[40_000..41_000].to_vec());
        assert_eq!(index.len(), 159_000);
        assert_eq!(index.level_count(), 1);
        assert_eq!(index.memory_bytes(), 159_000 * key_bytes);
        assert!(index.iter().eq(keys[41_000..].iter().copied()));
        // De petites suppressions s'accumulent sans fusion complète jusqu'au même seuil.
        let big = index.levels.iter().find(|l| !l.is_empty()).unwrap().adds.clone();
        for i in 0..30_000 {
            index.apply(vec![], vec![keys[41_000 + i]]);
        }
        assert_eq!(index.len(), 129_000);
        assert!(index.levels.iter().any(|l| Arc::ptr_eq(&l.adds, &big)));
        for i in 30_000..33_000 {
            index.apply(vec![], vec![keys[41_000 + i]]);
        }
        assert_eq!(index.len(), 126_000);
        assert!(!index.levels.iter().any(|l| Arc::ptr_eq(&l.adds, &big)));
        let dead: usize = index.levels.iter().map(|l| l.dels.len()).sum();
        assert!(dead <= index.len() / 4, "{dead} suppressions en attente");
        assert!(index.iter().eq(keys[74_000..].iter().copied()));
        // Tout supprimer ne laisse rien.
        index.apply(vec![], keys[74_000..].to_vec());
        assert!(index.is_empty());
        assert_eq!(index.memory_bytes(), 0);
        // Un lot plus grand que les niveaux existants descend aussi loin que sa taille
        // l'exige, même quand ses suppressions déclenchent la fusion complète.
        let mut index = LsmIndex::from_sorted(keys[..3_500].to_vec());
        index.apply(keys[10_000..15_000].to_vec(), keys[..3_000].to_vec());
        assert_eq!(index.len(), 5_500);
        assert_eq!(index.memory_bytes(), 5_500 * key_bytes);
        assert!(index.levels.iter().enumerate().all(|(level, content)| content.size() <= capacity(level)));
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
