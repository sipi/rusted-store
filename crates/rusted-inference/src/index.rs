//! Ensemble de triplets en mémoire, trié selon trois ordres.

use crate::{Source, Term, Triple};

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
}
