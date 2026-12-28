//! Ensembles de triplets en mémoire, triés selon trois ordres.
//!
//! [`TripleSet`] est l'ensemble de base : trois tableaux triés. [`LayeredSet`] en fait un
//! ensemble qui se modifie à peu de frais et dont les états successifs partagent
//! l'essentiel de leur mémoire : c'est la forme des triplets déduits qu'une
//! maintenance tient à jour ([`crate::maintain`]).

use crate::maintain::Derived;
use crate::{Source, Term, Triple};
use std::sync::Arc;

/// Ensemble de triplets interrogeable par motif.
///
/// Trois tableaux triés tiennent les mêmes triplets dans les ordres SPO, POS et OSP :
/// tout motif correspond à un préfixe de l'un d'eux. Un triplet occupe donc 72 octets.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct TripleSet {
    spo: Vec<Triple>,
    /// Clés `[p, o, s]`.
    pos: Vec<Triple>,
    /// Clés `[o, s, p]`.
    osp: Vec<Triple>,
}

/// Octets occupés par un triplet d'un [`TripleSet`].
pub const BYTES_PER_TRIPLE: usize = 3 * std::mem::size_of::<Triple>();

/// Nombre de triplets à partir duquel [`TripleSet::from_sorted`] trie dans deux fils.
const PARALLEL_SORT: usize = 1 << 16;

fn merge_sorted(existing: &mut Vec<Triple>, mut added: Vec<Triple>) {
    if existing.is_empty() {
        *existing = added;
        return;
    }
    // Fusion par l'arrière, en place : `existing` est agrandi une fois, puis rempli du
    // plus grand au plus petit.
    let (mut i, mut j) = (existing.len(), added.len());
    existing.resize(i + j, [0; 3]);
    let mut k = existing.len();
    while j > 0 {
        k -= 1;
        if i > 0 && existing[i - 1] > added[j - 1] {
            existing[k] = existing[i - 1];
            i -= 1;
        } else {
            existing[k] = added[j - 1];
            j -= 1;
        }
    }
    added.clear();
}

/// Retire de `existing` les clés de `doomed` ; les deux sont triés, et `doomed` est
/// inclus dans `existing`.
fn remove_sorted(existing: &mut Vec<Triple>, doomed: &[Triple]) {
    let mut next = 0;
    existing.retain(|key| {
        if next < doomed.len() && *key == doomed[next] {
            next += 1;
            false
        } else {
            true
        }
    });
    debug_assert_eq!(next, doomed.len(), "clé à retirer absente");
}

/// Ordre des clés d'un des trois tableaux.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Order {
    Spo,
    Pos,
    Osp,
}

impl Order {
    /// Le triplet que désigne une clé de cet ordre.
    #[inline]
    fn triple(self, key: Triple) -> Triple {
        match self {
            Order::Spo => key,
            Order::Pos => [key[2], key[0], key[1]],
            Order::Osp => [key[1], key[2], key[0]],
        }
    }
}

/// Fusion de trois tranches triées : les clés de `main` qui ne sont pas dans `removed`,
/// et celles de `added`, dans l'ordre. `removed` est incluse dans `main`, dont `added`
/// est disjointe.
struct Merge<'a> {
    main: &'a [Triple],
    removed: &'a [Triple],
    added: &'a [Triple],
}

impl Iterator for Merge<'_> {
    type Item = Triple;

    #[inline]
    fn next(&mut self) -> Option<Triple> {
        // `removed` est une sous-suite de `main` : sa première clé n'est jamais en deçà
        // de celle de `main`.
        while let (Some(kept), Some(gone)) = (self.main.first(), self.removed.first()) {
            debug_assert!(kept <= gone, "clé retirée absente du socle");
            if kept != gone {
                break;
            }
            self.main = &self.main[1..];
            self.removed = &self.removed[1..];
        }
        match (self.main.first(), self.added.first()) {
            (Some(&kept), Some(&fresh)) if kept < fresh => {
                self.main = &self.main[1..];
                Some(kept)
            }
            (_, Some(&fresh)) => {
                self.added = &self.added[1..];
                Some(fresh)
            }
            (Some(&kept), None) => {
                self.main = &self.main[1..];
                Some(kept)
            }
            (None, None) => None,
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.main.len() - self.removed.len() + self.added.len();
        (len, Some(len))
    }
}

/// Intervalle des clés de `sorted` commençant par `prefix`.
fn prefix_range(sorted: &[Triple], prefix: &[Term]) -> std::ops::Range<usize> {
    let start = sorted.partition_point(|key| key[..prefix.len()] < *prefix);
    let end = start + sorted[start..].partition_point(|key| key[..prefix.len()] == *prefix);
    start..end
}

impl TripleSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construit l'ensemble des triplets donnés (répétitions admises).
    pub fn from_triples(triples: Vec<Triple>) -> Self {
        let mut set = Self::new();
        set.insert_all(triples);
        set
    }

    /// Construit l'ensemble à partir de ses triplets déjà triés dans l'ordre sujet,
    /// prédicat, objet, sans répétition — ce que rend [`TripleSet::as_slice`] : c'est
    /// ainsi qu'un ensemble écrit sur disque est relu. `None` s'ils ne le sont pas.
    ///
    /// Les deux autres ordres sont refaits par tri ; quand l'ensemble est grand, l'un
    /// des deux l'est dans un second fil d'exécution.
    pub fn from_sorted(spo: Vec<Triple>) -> Option<Self> {
        if !spo.windows(2).all(|pair| pair[0] < pair[1]) {
            return None;
        }
        let sorted = |order: fn(&Triple) -> Triple| -> Vec<Triple> {
            let mut keys: Vec<Triple> = spo.iter().map(order).collect();
            keys.sort_unstable();
            keys
        };
        let pos_order: fn(&Triple) -> Triple = |&[s, p, o]| [p, o, s];
        let osp_order: fn(&Triple) -> Triple = |&[s, p, o]| [o, s, p];
        let (pos, osp) = std::thread::scope(|scope| {
            let helper = (spo.len() >= PARALLEL_SORT)
                .then(|| std::thread::Builder::new().spawn_scoped(scope, || sorted(pos_order)).ok())
                .flatten();
            let osp = sorted(osp_order);
            // Sans second fil (petit ensemble, ou création refusée), les deux tris se suivent.
            let pos = match helper.map(|helper| helper.join()) {
                Some(Ok(pos)) => pos,
                Some(Err(panic)) => std::panic::resume_unwind(panic),
                None => sorted(pos_order),
            };
            (pos, osp)
        });
        Some(TripleSet { spo, pos, osp })
    }

    pub fn len(&self) -> usize {
        self.spo.len()
    }

    pub fn is_empty(&self) -> bool {
        self.spo.is_empty()
    }

    /// Mémoire occupée par les triplets, en octets (capacité réservée comprise).
    pub fn bytes(&self) -> usize {
        (self.spo.capacity() + self.pos.capacity() + self.osp.capacity()) * std::mem::size_of::<Triple>()
    }

    /// Ajoute des triplets ; ceux déjà présents et les répétitions sont ignorés.
    /// Renvoie le nombre de triplets réellement ajoutés.
    pub fn insert_all(&mut self, mut triples: Vec<Triple>) -> usize {
        triples.sort_unstable();
        triples.dedup();
        triples.retain(|triple| !self.contains(triple));
        let added = triples.len();
        if added == 0 {
            return 0;
        }
        let mut pos: Vec<Triple> = triples.iter().map(|&[s, p, o]| [p, o, s]).collect();
        pos.sort_unstable();
        let mut osp: Vec<Triple> = triples.iter().map(|&[s, p, o]| [o, s, p]).collect();
        osp.sort_unstable();
        merge_sorted(&mut self.spo, triples);
        merge_sorted(&mut self.pos, pos);
        merge_sorted(&mut self.osp, osp);
        added
    }

    /// Retire des triplets ; ceux qui sont absents et les répétitions sont ignorés.
    /// Renvoie le nombre de triplets réellement retirés.
    pub fn remove_all(&mut self, triples: &[Triple]) -> usize {
        let mut doomed: Vec<Triple> = triples.iter().copied().filter(|triple| self.contains(triple)).collect();
        doomed.sort_unstable();
        doomed.dedup();
        if doomed.is_empty() {
            return 0;
        }
        let mut pos: Vec<Triple> = doomed.iter().map(|&[s, p, o]| [p, o, s]).collect();
        pos.sort_unstable();
        let mut osp: Vec<Triple> = doomed.iter().map(|&[s, p, o]| [o, s, p]).collect();
        osp.sort_unstable();
        remove_sorted(&mut self.spo, &doomed);
        remove_sorted(&mut self.pos, &pos);
        remove_sorted(&mut self.osp, &osp);
        doomed.len()
    }

    /// Tranche des clés correspondant au motif, et leur ordre : le tableau dont le
    /// motif est un préfixe.
    fn slice(&self, s: Term, p: Term, o: Term) -> (&[Triple], Order) {
        match (s != 0, p != 0, o != 0) {
            (true, true, true) => (&self.spo[prefix_range(&self.spo, &[s, p, o])], Order::Spo),
            (true, true, false) => (&self.spo[prefix_range(&self.spo, &[s, p])], Order::Spo),
            (true, false, false) => (&self.spo[prefix_range(&self.spo, &[s])], Order::Spo),
            (false, false, false) => (&self.spo, Order::Spo),
            (false, true, true) => (&self.pos[prefix_range(&self.pos, &[p, o])], Order::Pos),
            (false, true, false) => (&self.pos[prefix_range(&self.pos, &[p])], Order::Pos),
            (true, false, true) => (&self.osp[prefix_range(&self.osp, &[o, s])], Order::Osp),
            (false, false, true) => (&self.osp[prefix_range(&self.osp, &[o])], Order::Osp),
        }
    }

    /// Tranche des clés `[o, s, p]` dont l'objet est dans l'intervalle fermé `[low, high]`.
    fn object_range(&self, low: Term, high: Term) -> &[Triple] {
        let start = self.osp.partition_point(|key| key[0] < low);
        let end = start + self.osp[start..].partition_point(|key| key[0] <= high);
        &self.osp[start..end]
    }

    /// Nombre de triplets correspondant au motif (un composant nul est libre), en temps
    /// logarithmique.
    pub fn count(&self, s: Term, p: Term, o: Term) -> usize {
        match (s != 0, p != 0, o != 0) {
            (true, true, true) => usize::from(self.contains(&[s, p, o])),
            (true, true, false) => prefix_range(&self.spo, &[s, p]).len(),
            (true, false, false) => prefix_range(&self.spo, &[s]).len(),
            (false, false, false) => self.spo.len(),
            (false, true, true) => prefix_range(&self.pos, &[p, o]).len(),
            (false, true, false) => prefix_range(&self.pos, &[p]).len(),
            (true, false, true) => prefix_range(&self.osp, &[o, s]).len(),
            (false, false, true) => prefix_range(&self.osp, &[o]).len(),
        }
    }

    /// Rend la mémoire réservée au-delà des triplets présents.
    pub fn shrink_to_fit(&mut self) {
        self.spo.shrink_to_fit();
        self.pos.shrink_to_fit();
        self.osp.shrink_to_fit();
    }

    /// Les triplets, dans l'ordre sujet, prédicat, objet.
    pub fn iter(&self) -> impl Iterator<Item = Triple> + '_ {
        self.spo.iter().copied()
    }

    /// Les triplets, en tranche triée.
    pub fn as_slice(&self) -> &[Triple] {
        &self.spo
    }
}

impl Source for TripleSet {
    fn scan(&self, s: Term, p: Term, o: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        match (s != 0, p != 0, o != 0) {
            (true, true, true) => !self.contains(&[s, p, o]) || visit([s, p, o]),
            (true, true, false) => self.spo[prefix_range(&self.spo, &[s, p])].iter().all(|&triple| visit(triple)),
            (true, false, false) => self.spo[prefix_range(&self.spo, &[s])].iter().all(|&triple| visit(triple)),
            (false, false, false) => self.spo.iter().all(|&triple| visit(triple)),
            (false, true, true) => {
                self.pos[prefix_range(&self.pos, &[p, o])].iter().all(|&[p, o, s]| visit([s, p, o]))
            }
            (false, true, false) => self.pos[prefix_range(&self.pos, &[p])].iter().all(|&[p, o, s]| visit([s, p, o])),
            (true, false, true) => {
                self.osp[prefix_range(&self.osp, &[o, s])].iter().all(|&[o, s, p]| visit([s, p, o]))
            }
            (false, false, true) => self.osp[prefix_range(&self.osp, &[o])].iter().all(|&[o, s, p]| visit([s, p, o])),
        }
    }

    fn contains(&self, triple: &Triple) -> bool {
        self.spo.binary_search(triple).is_ok()
    }

    fn scan_objects(&self, low: Term, high: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        self.object_range(low, high).iter().all(|&[o, s, p]| visit([s, p, o]))
    }
}

impl Derived for TripleSet {
    fn insert_all(&mut self, triples: Vec<Triple>) -> usize {
        TripleSet::insert_all(self, triples)
    }

    fn remove_all(&mut self, triples: &[Triple]) -> usize {
        TripleSet::remove_all(self, triples)
    }

    fn len(&self) -> usize {
        TripleSet::len(self)
    }

    fn bytes(&self) -> usize {
        TripleSet::bytes(self)
    }
}

/// En deçà de ce nombre de triplets, les couches d'un [`LayeredSet`] ne sont pas fondues.
const COMPACT_MIN_LAYERS: usize = 4096;
/// Les couches sont fondues quand elles dépassent cette part du socle (un seizième).
const COMPACT_MAIN_SHARE: usize = 16;

/// Ensemble de triplets en couches : un socle immuable, partagé, et ce qui a changé
/// depuis — les triplets ajoutés, et ceux du socle qui ont été retirés.
///
/// Modifier l'ensemble ne touche que les deux couches ; le copier ne copie qu'elles.
/// Deux états successifs d'une fermeture partagent ainsi leur socle, et une requête qui
/// lit l'ancien n'est pas gênée par la construction du nouveau. Quand les couches
/// grossissent, [`LayeredSet::compact`] les fond dans un socle neuf.
///
/// Les parcours rendent les triplets dans l'ordre même où les rendrait un
/// [`TripleSet`] de même contenu : rien, pour qui lit, ne distingue les deux.
#[derive(Clone, Default, Debug)]
pub struct LayeredSet {
    main: Arc<TripleSet>,
    /// Triplets ajoutés depuis la dernière fusion : aucun n'est dans le socle.
    added: TripleSet,
    /// Triplets du socle retirés depuis la dernière fusion.
    removed: TripleSet,
}

impl LayeredSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ensemble dont le socle est `main`.
    pub fn from_set(main: TripleSet) -> Self {
        LayeredSet { main: Arc::new(main), added: TripleSet::new(), removed: TripleSet::new() }
    }

    pub fn len(&self) -> usize {
        self.main.len() - self.removed.len() + self.added.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Nombre de triplets du socle, retirés compris.
    pub fn main_len(&self) -> usize {
        self.main.len()
    }

    /// Nombre de triplets tenus dans les deux couches.
    pub fn layers_len(&self) -> usize {
        self.added.len() + self.removed.len()
    }

    /// Mémoire du socle, en octets ; les copies de l'ensemble la partagent.
    pub fn main_bytes(&self) -> usize {
        self.main.bytes()
    }

    /// Mémoire des deux couches, en octets ; elle est propre à chaque copie.
    pub fn layers_bytes(&self) -> usize {
        self.added.bytes() + self.removed.bytes()
    }

    /// Vrai si les deux ensembles partagent leur socle.
    pub fn shares_main_with(&self, other: &LayeredSet) -> bool {
        Arc::ptr_eq(&self.main, &other.main)
    }

    /// Vrai quand les couches ont assez grossi pour qu'il vaille la peine de les fondre
    /// dans le socle : elles ralentissent chaque lecture, et chaque copie les recopie.
    /// Le seuil est une part du socle, pour que le coût des fusions, rapporté aux
    /// triplets modifiés, reste borné.
    pub fn should_compact(&self) -> bool {
        let layers = self.layers_len();
        layers > COMPACT_MIN_LAYERS && layers > self.main.len() / COMPACT_MAIN_SHARE
    }

    /// Fond les couches dans un socle neuf. Le contenu ne change pas ; les copies
    /// antérieures gardent l'ancien socle.
    pub fn compact(&mut self) {
        if self.layers_len() == 0 {
            return;
        }
        let merge = |main: &[Triple], removed: &[Triple], added: &[Triple]| -> Vec<Triple> {
            let mut merged = Vec::with_capacity(main.len() - removed.len() + added.len());
            merged.extend(Merge { main, removed, added });
            merged
        };
        let main = TripleSet {
            spo: merge(&self.main.spo, &self.removed.spo, &self.added.spo),
            pos: merge(&self.main.pos, &self.removed.pos, &self.added.pos),
            osp: merge(&self.main.osp, &self.removed.osp, &self.added.osp),
        };
        *self = LayeredSet::from_set(main);
    }

    /// Rend la mémoire que les couches réservent au-delà de leurs triplets.
    pub fn shrink_to_fit(&mut self) {
        self.added.shrink_to_fit();
        self.removed.shrink_to_fit();
    }

    /// Nombre de triplets correspondant au motif (un composant nul est libre), en temps
    /// logarithmique.
    pub fn count(&self, s: Term, p: Term, o: Term) -> usize {
        self.main.count(s, p, o) - self.removed.count(s, p, o) + self.added.count(s, p, o)
    }

    /// Les triplets, dans l'ordre sujet, prédicat, objet.
    pub fn iter(&self) -> impl Iterator<Item = Triple> + '_ {
        Merge { main: &self.main.spo, removed: &self.removed.spo, added: &self.added.spo }
    }
}

impl Source for LayeredSet {
    fn scan(&self, s: Term, p: Term, o: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        let (main, order) = self.main.slice(s, p, o);
        if self.layers_len() == 0 {
            return main.iter().all(|&key| visit(order.triple(key)));
        }
        let (removed, _) = self.removed.slice(s, p, o);
        let (added, _) = self.added.slice(s, p, o);
        Merge { main, removed, added }.all(|key| visit(order.triple(key)))
    }

    fn contains(&self, triple: &Triple) -> bool {
        if self.main.contains(triple) { !self.removed.contains(triple) } else { self.added.contains(triple) }
    }

    fn scan_objects(&self, low: Term, high: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        let main = self.main.object_range(low, high);
        let removed = self.removed.object_range(low, high);
        let added = self.added.object_range(low, high);
        Merge { main, removed, added }.all(|key| visit(Order::Osp.triple(key)))
    }
}

impl Derived for LayeredSet {
    fn insert_all(&mut self, mut triples: Vec<Triple>) -> usize {
        triples.sort_unstable();
        triples.dedup();
        triples.retain(|triple| !self.contains(triple));
        // Un triplet du socle qui en avait été retiré y revient ; les autres sont neufs.
        let (restored, fresh): (Vec<Triple>, Vec<Triple>) = triples.iter().partition(|triple| self.main.contains(triple));
        self.removed.remove_all(&restored);
        self.added.insert_all(fresh);
        triples.len()
    }

    fn remove_all(&mut self, triples: &[Triple]) -> usize {
        let mut doomed: Vec<Triple> = triples.iter().copied().filter(|triple| self.contains(triple)).collect();
        doomed.sort_unstable();
        doomed.dedup();
        let (old, recent): (Vec<Triple>, Vec<Triple>) = doomed.iter().partition(|triple| self.main.contains(triple));
        self.added.remove_all(&recent);
        self.removed.insert_all(old);
        doomed.len()
    }

    fn len(&self) -> usize {
        LayeredSet::len(self)
    }

    /// Les deux couches : le socle, partagé, est compté par qui le tient.
    fn bytes(&self) -> usize {
        self.layers_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(set: &TripleSet, s: Term, p: Term, o: Term) -> Vec<Triple> {
        let mut found = Vec::new();
        set.scan(s, p, o, &mut |triple| {
            found.push(triple);
            true
        });
        found.sort_unstable();
        found
    }

    /// Générateur pseudo-aléatoire déterministe (xorshift).
    fn next(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    #[test]
    fn scans_agree_with_a_linear_filter() {
        let mut state = 0x1234_5678_9abc_def1u64;
        let mut all: Vec<Triple> = Vec::new();
        let mut set = TripleSet::new();
        // Plusieurs lots : la fusion est exercée, avec des répétitions entre lots.
        for _ in 0..7 {
            let batch: Vec<Triple> =
                (0..150).map(|_| [1 + next(&mut state) % 9, 1 + next(&mut state) % 5, 1 + next(&mut state) % 9]).collect();
            all.extend(&batch);
            let before = set.len();
            let added = set.insert_all(batch);
            assert_eq!(set.len(), before + added);
        }
        all.sort_unstable();
        all.dedup();
        assert_eq!(set.len(), all.len());
        assert_eq!(set.iter().collect::<Vec<_>>(), all);
        for s in 0..=10 {
            for p in 0..=6 {
                for o in 0..=10 {
                    let expected: Vec<Triple> = all
                        .iter()
                        .copied()
                        .filter(|t| (s == 0 || t[0] == s) && (p == 0 || t[1] == p) && (o == 0 || t[2] == o))
                        .collect();
                    assert_eq!(collect(&set, s, p, o), expected, "motif {s} {p} {o}");
                    assert_eq!(set.count(s, p, o), expected.len(), "décompte du motif {s} {p} {o}");
                }
            }
        }
        for triple in &all {
            assert!(set.contains(triple));
        }
        assert!(!set.contains(&[10, 1, 1]));
    }

    #[test]
    fn a_set_is_rebuilt_from_its_sorted_triples() {
        let mut state = 0x0bad_cafe_1234_5678u64;
        // De part et d'autre du seuil où le tri se fait dans deux fils.
        for size in [0usize, 1, 2, 300, PARALLEL_SORT - 1, PARALLEL_SORT, PARALLEL_SORT + 4321] {
            let span = 3 + (size as u64) / 40;
            let triples: Vec<Triple> =
                (0..size).map(|_| [1 + next(&mut state) % span, 1 + next(&mut state) % 7, 1 + next(&mut state) % span]).collect();
            let set = TripleSet::from_triples(triples);
            let rebuilt = TripleSet::from_sorted(set.as_slice().to_vec()).expect("triplets triés");
            // Les trois ordres sont les mêmes : toute recherche répond de même.
            assert_eq!(rebuilt, set, "{size} triplets tirés");
        }
        // Ni désordre, ni répétition.
        assert_eq!(TripleSet::from_sorted(vec![[1, 2, 3], [1, 2, 2]]), None);
        assert_eq!(TripleSet::from_sorted(vec![[1, 2, 3], [1, 2, 3]]), None);
        assert_eq!(TripleSet::from_sorted(vec![[1, 2, 3], [2, 1, 1], [1, 9, 9]]), None);
        assert_eq!(TripleSet::from_sorted(Vec::new()), Some(TripleSet::new()));
    }

    #[test]
    fn a_scan_stops_when_asked() {
        let mut set = TripleSet::from_triples(vec![[1, 2, 3], [1, 2, 4], [1, 2, 5]]);
        let mut seen = 0;
        let completed = set.scan(1, 2, 0, &mut |_| {
            seen += 1;
            seen < 2
        });
        assert!(!completed);
        assert_eq!(seen, 2);
        assert_eq!(set.insert_all(vec![[1, 2, 3], [1, 2, 3]]), 0);
        assert_eq!(TripleSet::new().bytes(), 0);
    }

    /// Un ensemble en couches se lit comme l'ensemble simple de même contenu : mêmes
    /// triplets, dans le même ordre, quels que soient les ajouts, les retraits et les
    /// fusions qui y ont mené.
    #[test]
    fn layered_sets_behave_like_plain_sets() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut plain = TripleSet::new();
        let mut layered = LayeredSet::new();
        for round in 0..60 {
            let batch: Vec<Triple> = (0..40).map(|_| [1 + next() % 7, 1 + next() % 4, 1 + next() % 7]).collect();
            if round % 3 == 2 {
                assert_eq!(Derived::remove_all(&mut layered, &batch), plain.remove_all(&batch));
            } else {
                assert_eq!(Derived::insert_all(&mut layered, batch.clone()), plain.insert_all(batch));
            }
            if round % 11 == 10 {
                let before = layered.clone();
                layered.compact();
                assert_eq!(layered.layers_len(), 0);
                assert!(!layered.shares_main_with(&before) || before.layers_len() == 0);
                assert_eq!(before.iter().collect::<Vec<_>>(), layered.iter().collect::<Vec<_>>());
            }
            assert_eq!(layered.len(), plain.len());
            assert_eq!(layered.iter().collect::<Vec<_>>(), plain.iter().collect::<Vec<_>>());
            for s in 0..=7 {
                for p in 0..=4 {
                    for o in 0..=7 {
                        let collect = |source: &dyn Source| {
                            let mut found = Vec::new();
                            source.scan(s, p, o, &mut |triple| {
                                found.push(triple);
                                true
                            });
                            found.sort_unstable();
                            found
                        };
                        assert_eq!(collect(&layered), collect(&plain), "motif {s} {p} {o}");
                        assert_eq!(layered.count(s, p, o), plain.count(s, p, o), "décompte {s} {p} {o}");
                    }
                }
            }
            let objects = |source: &dyn Source| {
                let mut found = Vec::new();
                source.scan_objects(3, 5, &mut |triple| {
                    found.push(triple);
                    true
                });
                found.sort_unstable();
                found
            };
            assert_eq!(objects(&layered), objects(&plain));
            assert!(objects(&plain).iter().all(|triple| (3..=5).contains(&triple[2])));
        }
        // Une copie ne partage que le socle : la modifier laisse l'original intact.
        let copy = layered.clone();
        Derived::insert_all(&mut layered, vec![[99, 99, 99]]);
        assert!(layered.contains(&[99, 99, 99]) && !copy.contains(&[99, 99, 99]));
        assert!(layered.shares_main_with(&copy));
    }

    #[test]
    fn layers_are_merged_once_they_have_grown() {
        let main: Vec<Triple> = (1..=100_000).map(|i| [i, 1, i]).collect();
        let mut set = LayeredSet::from_set(TripleSet::from_triples(main));
        assert_eq!((set.main_len(), set.layers_len()), (100_000, 0));
        assert!(!set.should_compact());
        let main_bytes = set.main_bytes();
        assert_eq!(main_bytes, 100_000 * BYTES_PER_TRIPLE);
        // Quatre mille triplets ajoutés ou retirés : trop peu pour qu'une fusion vaille son prix.
        Derived::insert_all(&mut set, (1..=2000).map(|i| [i, 2, i]).collect());
        Derived::remove_all(&mut set, &(1..=2000).map(|i| [i, 1, i]).collect::<Vec<_>>());
        assert_eq!((set.len(), set.layers_len()), (100_000, 4000));
        assert!(!set.should_compact());
        // Au-delà d'un seizième du socle, elles sont à fondre.
        Derived::insert_all(&mut set, (2001..=4300).map(|i| [i, 2, i]).collect());
        assert_eq!(set.layers_len(), 6300);
        assert!(set.should_compact());
        // Les couches, non le socle, sont la mémoire propre à l'ensemble.
        assert!(Derived::bytes(&set) >= 6300 * BYTES_PER_TRIPLE && Derived::bytes(&set) == set.layers_bytes());
        set.shrink_to_fit();
        assert_eq!(set.layers_bytes(), 6300 * BYTES_PER_TRIPLE);
        assert_eq!(set.main_bytes(), main_bytes);
        let before = set.clone();
        set.compact();
        assert_eq!((set.main_len(), set.layers_len(), set.layers_bytes()), (102_300, 0, 0));
        assert!(!set.should_compact() && !set.shares_main_with(&before) && before.layers_len() == 6300);
        assert!(set.iter().eq(before.iter()));
        // Un triplet retiré du socle puis remis n'occupe plus aucune couche.
        Derived::remove_all(&mut set, &[[5000, 1, 5000]]);
        assert_eq!((set.len(), set.layers_len()), (102_299, 1));
        assert_eq!(Derived::insert_all(&mut set, vec![[5000, 1, 5000], [5000, 1, 5000]]), 1);
        assert_eq!((set.len(), set.layers_len()), (102_300, 0));
        // Un petit ensemble n'est jamais fondu : en deçà de quelques milliers de triplets,
        // les couches ne coûtent rien.
        let mut small = LayeredSet::new();
        Derived::insert_all(&mut small, (1..=4000).map(|i| [i, 1, i]).collect());
        assert!(!small.should_compact() && small.len() == 4000 && !small.is_empty());
        assert!(LayeredSet::new().is_empty());
    }
}
