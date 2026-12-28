//! État d'un jeu de données : les neuf index d'un instantané.
//!
//! Le graphe par défaut est indexé selon trois permutations (SPO, POS, OSP) ; les
//! graphes nommés selon six (GSPO, GPOS, GOSP pour un graphe connu ; SPOG, POSG, OSPG
//! pour `GRAPH ?g`). Tout motif de triplet ou de quad est ainsi servi par un parcours de
//! préfixe. L'ensemble des graphes nommés existants est tenu à part : un graphe peut
//! exister en étant vide.
//!
//! Un `State` se clone en temps constant (les niveaux des index sont partagés) : c'est
//! ce qui sert d'instantané aux lecteurs et de copie de travail à l'écrivain.

use crate::disk::context::DiskContext;
use crate::id::{self, Id};
use crate::lsm::{Key, LsmIndex, Scan};
use crate::storage::{Family, StorageError};
use std::sync::Arc;

/// Quad encodé : `[sujet, prédicat, objet, graphe]`, le graphe par défaut valant
/// [`id::NONE`].
pub type QuadIds = [Id; 4];

/// Graphes visés par un motif.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphSelector {
    /// Le graphe par défaut du magasin.
    Default,
    /// Un graphe nommé précis.
    Named(Id),
    /// Tous les graphes nommés.
    AnyNamed,
}

/// Les neuf index d'un jeu de données, plus l'ensemble des graphes nommés.
#[derive(Clone, Default)]
pub struct State {
    pub(crate) spo: LsmIndex<3>,
    pub(crate) pos: LsmIndex<3>,
    pub(crate) osp: LsmIndex<3>,
    pub(crate) gspo: LsmIndex<4>,
    pub(crate) gpos: LsmIndex<4>,
    pub(crate) gosp: LsmIndex<4>,
    pub(crate) spog: LsmIndex<4>,
    pub(crate) posg: LsmIndex<4>,
    pub(crate) ospg: LsmIndex<4>,
    pub(crate) graphs: LsmIndex<1>,
}

/// Permutations des clés canoniques : `ordre[i]` est l'index, dans la clé canonique,
/// du composant placé en position `i`.
pub(crate) const POS_FROM_SPO: [usize; 3] = [1, 2, 0];
pub(crate) const OSP_FROM_SPO: [usize; 3] = [2, 0, 1];
pub(crate) const GPOS_FROM_GSPO: [usize; 4] = [0, 2, 3, 1];
pub(crate) const GOSP_FROM_GSPO: [usize; 4] = [0, 3, 1, 2];
pub(crate) const SPOG_FROM_GSPO: [usize; 4] = [1, 2, 3, 0];
pub(crate) const POSG_FROM_GSPO: [usize; 4] = [2, 3, 1, 0];
pub(crate) const OSPG_FROM_GSPO: [usize; 4] = [3, 1, 2, 0];

#[derive(Clone)]
enum Inner<'a> {
    Spo(Scan<'a, 3>),
    Pos(Scan<'a, 3>),
    Osp(Scan<'a, 3>),
    Gspo(Scan<'a, 4>),
    Gpos(Scan<'a, 4>),
    Gosp(Scan<'a, 4>),
    Spog(Scan<'a, 4>),
    Posg(Scan<'a, 4>),
    Ospg(Scan<'a, 4>),
}

/// Parcours des quads correspondant à un motif ; chaque élément est
/// `[sujet, prédicat, objet, graphe]`.
#[derive(Clone)]
pub struct QuadScan<'a> {
    inner: Inner<'a>,
}

impl Iterator for QuadScan<'_> {
    type Item = QuadIds;

    #[inline]
    fn next(&mut self) -> Option<QuadIds> {
        Some(match &mut self.inner {
            Inner::Spo(scan) => {
                let [s, p, o] = scan.next()?;
                [s, p, o, id::NONE]
            }
            Inner::Pos(scan) => {
                let [p, o, s] = scan.next()?;
                [s, p, o, id::NONE]
            }
            Inner::Osp(scan) => {
                let [o, s, p] = scan.next()?;
                [s, p, o, id::NONE]
            }
            Inner::Gspo(scan) => {
                let [g, s, p, o] = scan.next()?;
                [s, p, o, g]
            }
            Inner::Gpos(scan) => {
                let [g, p, o, s] = scan.next()?;
                [s, p, o, g]
            }
            Inner::Gosp(scan) => {
                let [g, o, s, p] = scan.next()?;
                [s, p, o, g]
            }
            Inner::Spog(scan) => scan.next()?,
            Inner::Posg(scan) => {
                let [p, o, s, g] = scan.next()?;
                [s, p, o, g]
            }
            Inner::Ospg(scan) => {
                let [o, s, p, g] = scan.next()?;
                [s, p, o, g]
            }
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.inner {
            Inner::Spo(s) | Inner::Pos(s) | Inner::Osp(s) => s.size_hint(),
            Inner::Gspo(s)
            | Inner::Gpos(s)
            | Inner::Gosp(s)
            | Inner::Spog(s)
            | Inner::Posg(s)
            | Inner::Ospg(s) => s.size_hint(),
        }
    }
}

impl State {
    /// État vide, tout en mémoire.
    pub fn new() -> Self {
        Self::default()
    }

    /// État vide dont les index écrivent leurs niveaux anciens dans le répertoire de
    /// `context` (mode disque).
    pub fn with_disk(context: &Arc<DiskContext>) -> Self {
        Self {
            spo: LsmIndex::with_disk(context),
            pos: LsmIndex::with_disk(context),
            osp: LsmIndex::with_disk(context),
            gspo: LsmIndex::with_disk(context),
            gpos: LsmIndex::with_disk(context),
            gosp: LsmIndex::with_disk(context),
            spog: LsmIndex::with_disk(context),
            posg: LsmIndex::with_disk(context),
            ospg: LsmIndex::with_disk(context),
            graphs: LsmIndex::with_disk(context),
        }
    }

    /// Nombre de triplets du graphe par défaut.
    pub fn default_graph_len(&self) -> usize {
        self.spo.len()
    }

    /// Nombre de quads dans l'ensemble des graphes nommés.
    pub fn named_graphs_len(&self) -> usize {
        self.gspo.len()
    }

    /// Nombre total de quads.
    pub fn len(&self) -> usize {
        self.spo.len() + self.gspo.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Nombre de graphes nommés existants.
    pub fn graph_count(&self) -> usize {
        self.graphs.len()
    }

    /// Identifiants des graphes nommés existants, en ordre croissant.
    pub fn graph_names(&self) -> impl Iterator<Item = Id> + '_ {
        self.graphs.iter().map(|[g]| g)
    }

    pub fn contains_graph(&self, graph: Id) -> bool {
        self.graphs.contains(&[graph])
    }

    pub fn contains(&self, quad: &QuadIds) -> bool {
        let [s, p, o, g] = *quad;
        if g == id::NONE { self.spo.contains(&[s, p, o]) } else { self.gspo.contains(&[g, s, p, o]) }
    }

    /// Parcourt les quads correspondant au motif ; un composant valant [`id::NONE`]
    /// est libre.
    pub fn scan(&self, graph: GraphSelector, s: Id, p: Id, o: Id) -> QuadScan<'_> {
        let bound = (s != id::NONE, p != id::NONE, o != id::NONE);
        let inner = match graph {
            GraphSelector::Default => match bound {
                (true, true, true) => Inner::Spo(self.spo.prefix(&[s, p, o])),
                (true, true, false) => Inner::Spo(self.spo.prefix(&[s, p])),
                (true, false, true) => Inner::Osp(self.osp.prefix(&[o, s])),
                (true, false, false) => Inner::Spo(self.spo.prefix(&[s])),
                (false, true, true) => Inner::Pos(self.pos.prefix(&[p, o])),
                (false, true, false) => Inner::Pos(self.pos.prefix(&[p])),
                (false, false, true) => Inner::Osp(self.osp.prefix(&[o])),
                (false, false, false) => Inner::Spo(self.spo.iter()),
            },
            GraphSelector::Named(g) => match bound {
                (true, true, true) => Inner::Gspo(self.gspo.prefix(&[g, s, p, o])),
                (true, true, false) => Inner::Gspo(self.gspo.prefix(&[g, s, p])),
                (true, false, true) => Inner::Gosp(self.gosp.prefix(&[g, o, s])),
                (true, false, false) => Inner::Gspo(self.gspo.prefix(&[g, s])),
                (false, true, true) => Inner::Gpos(self.gpos.prefix(&[g, p, o])),
                (false, true, false) => Inner::Gpos(self.gpos.prefix(&[g, p])),
                (false, false, true) => Inner::Gosp(self.gosp.prefix(&[g, o])),
                (false, false, false) => Inner::Gspo(self.gspo.prefix(&[g])),
            },
            GraphSelector::AnyNamed => match bound {
                (true, true, true) => Inner::Spog(self.spog.prefix(&[s, p, o])),
                (true, true, false) => Inner::Spog(self.spog.prefix(&[s, p])),
                (true, false, true) => Inner::Ospg(self.ospg.prefix(&[o, s])),
                (true, false, false) => Inner::Spog(self.spog.prefix(&[s])),
                (false, true, true) => Inner::Posg(self.posg.prefix(&[p, o])),
                (false, true, false) => Inner::Posg(self.posg.prefix(&[p])),
                (false, false, true) => Inner::Ospg(self.ospg.prefix(&[o])),
                (false, false, false) => Inner::Gspo(self.gspo.iter()),
            },
        };
        QuadScan { inner }
    }

    /// Parcourt les quads dont l'objet est dans l'intervalle fermé `[low, high]`, sans
    /// visiter les autres. Les identifiants d'un même genre de terme sont contigus
    /// ([`crate::id`]) : c'est ainsi que se trouvent, par exemple, les triplets dont
    /// l'objet est un terme-triplet.
    pub fn scan_objects(&self, graph: GraphSelector, low: Id, high: Id) -> QuadScan<'_> {
        const MAX: Id = Id::MAX;
        let inner = match graph {
            GraphSelector::Default => Inner::Osp(self.osp.range(&[low, 0, 0], &[high, MAX, MAX])),
            GraphSelector::Named(g) => Inner::Gosp(self.gosp.range(&[g, low, 0, 0], &[g, high, MAX, MAX])),
            GraphSelector::AnyNamed => Inner::Ospg(self.ospg.range(&[low, 0, 0, 0], &[high, MAX, MAX, MAX])),
        };
        QuadScan { inner }
    }

    /// Nombre exact de quads correspondant au motif, en temps logarithmique : sert
    /// d'estimation de cardinalité à l'optimiseur.
    pub fn count(&self, graph: GraphSelector, s: Id, p: Id, o: Id) -> usize {
        let bound = (s != id::NONE, p != id::NONE, o != id::NONE);
        match graph {
            GraphSelector::Default => match bound {
                (true, true, true) => self.spo.count_prefix(&[s, p, o]),
                (true, true, false) => self.spo.count_prefix(&[s, p]),
                (true, false, true) => self.osp.count_prefix(&[o, s]),
                (true, false, false) => self.spo.count_prefix(&[s]),
                (false, true, true) => self.pos.count_prefix(&[p, o]),
                (false, true, false) => self.pos.count_prefix(&[p]),
                (false, false, true) => self.osp.count_prefix(&[o]),
                (false, false, false) => self.spo.len(),
            },
            GraphSelector::Named(g) => match bound {
                (true, true, true) => self.gspo.count_prefix(&[g, s, p, o]),
                (true, true, false) => self.gspo.count_prefix(&[g, s, p]),
                (true, false, true) => self.gosp.count_prefix(&[g, o, s]),
                (true, false, false) => self.gspo.count_prefix(&[g, s]),
                (false, true, true) => self.gpos.count_prefix(&[g, p, o]),
                (false, true, false) => self.gpos.count_prefix(&[g, p]),
                (false, false, true) => self.gosp.count_prefix(&[g, o]),
                (false, false, false) => self.gspo.count_prefix(&[g]),
            },
            GraphSelector::AnyNamed => match bound {
                (true, true, true) => self.spog.count_prefix(&[s, p, o]),
                (true, true, false) => self.spog.count_prefix(&[s, p]),
                (true, false, true) => self.ospg.count_prefix(&[o, s]),
                (true, false, false) => self.spog.count_prefix(&[s]),
                (false, true, true) => self.posg.count_prefix(&[p, o]),
                (false, true, false) => self.posg.count_prefix(&[p]),
                (false, false, true) => self.ospg.count_prefix(&[o]),
                (false, false, false) => self.gspo.len(),
            },
        }
    }

    /// Tous les quads : le graphe par défaut, puis les graphes nommés.
    pub fn quads(&self) -> impl Iterator<Item = QuadIds> + '_ {
        self.scan(GraphSelector::Default, id::NONE, id::NONE, id::NONE)
            .chain(self.scan(GraphSelector::AnyNamed, id::NONE, id::NONE, id::NONE))
    }

    /// Fusionne les niveaux de tous les index (lectures plus rapides).
    pub fn compact(&mut self) -> Result<(), StorageError> {
        self.spo.compact()?;
        self.pos.compact()?;
        self.osp.compact()?;
        self.gspo.compact()?;
        self.gpos.compact()?;
        self.gosp.compact()?;
        self.spog.compact()?;
        self.posg.compact()?;
        self.ospg.compact()?;
        self.graphs.compact()
    }

    /// Nombre de tranches triées (fichiers) des index (mode disque).
    pub fn run_count(&self) -> usize {
        self.spo.runs().count()
            + self.pos.runs().count()
            + self.osp.runs().count()
            + self.gspo.runs().count()
            + self.gpos.runs().count()
            + self.gosp.runs().count()
            + self.spog.runs().count()
            + self.posg.runs().count()
            + self.ospg.runs().count()
            + self.graphs.runs().count()
    }

    /// Nombre maximal de niveaux non vides parmi les index.
    pub fn max_level_count(&self) -> usize {
        [
            self.spo.level_count(),
            self.pos.level_count(),
            self.osp.level_count(),
            self.gspo.level_count(),
            self.gpos.level_count(),
            self.gosp.level_count(),
            self.spog.level_count(),
            self.posg.level_count(),
            self.ospg.level_count(),
        ]
        .into_iter()
        .max()
        .unwrap_or(0)
    }

    /// Octets occupés par les index.
    pub fn memory_bytes(&self) -> usize {
        self.spo.memory_bytes()
            + self.pos.memory_bytes()
            + self.osp.memory_bytes()
            + self.gspo.memory_bytes()
            + self.gpos.memory_bytes()
            + self.gosp.memory_bytes()
            + self.spog.memory_bytes()
            + self.posg.memory_bytes()
            + self.ospg.memory_bytes()
            + self.graphs.memory_bytes()
    }

    // ----- modification (lots normalisés) --------------------------------------

    /// Applique au graphe par défaut un lot normalisé, donné dans l'ordre SPO.
    ///
    /// En mode disque, une erreur d'écriture peut laisser les trois permutations en
    /// désaccord : l'état ne doit alors plus être publié (la transaction échoue).
    pub(crate) fn apply_triples(&mut self, adds: Vec<Key<3>>, dels: Vec<Key<3>>) -> Result<(), StorageError> {
        if adds.is_empty() && dels.is_empty() {
            return Ok(());
        }
        let State { spo, pos, osp, .. } = self;
        if adds.len() + dels.len() >= PARALLEL_THRESHOLD {
            let (first, second) = std::thread::scope(|scope| {
                let first = scope.spawn(|| apply_permuted(pos, &adds, &dels, POS_FROM_SPO));
                let second = apply_permuted(osp, &adds, &dels, OSP_FROM_SPO);
                (first.join().expect("fil d'application d'un lot"), second)
            });
            first?;
            second?;
        } else {
            apply_permuted(pos, &adds, &dels, POS_FROM_SPO)?;
            apply_permuted(osp, &adds, &dels, OSP_FROM_SPO)?;
        }
        spo.apply(adds, dels)
    }

    /// Applique aux graphes nommés un lot normalisé, donné dans l'ordre GSPO.
    pub(crate) fn apply_quads(&mut self, adds: Vec<Key<4>>, dels: Vec<Key<4>>) -> Result<(), StorageError> {
        if adds.is_empty() && dels.is_empty() {
            return Ok(());
        }
        let State { gspo, gpos, gosp, spog, posg, ospg, .. } = self;
        if adds.len() + dels.len() >= PARALLEL_THRESHOLD {
            let (first, second) = std::thread::scope(|scope| {
                let first = scope.spawn(|| {
                    apply_permuted(gpos, &adds, &dels, GPOS_FROM_GSPO)?;
                    apply_permuted(gosp, &adds, &dels, GOSP_FROM_GSPO)?;
                    apply_permuted(spog, &adds, &dels, SPOG_FROM_GSPO)
                });
                let second = apply_permuted(posg, &adds, &dels, POSG_FROM_GSPO)
                    .and_then(|()| apply_permuted(ospg, &adds, &dels, OSPG_FROM_GSPO));
                (first.join().expect("fil d'application d'un lot"), second)
            });
            first?;
            second?;
        } else {
            apply_permuted(gpos, &adds, &dels, GPOS_FROM_GSPO)?;
            apply_permuted(gosp, &adds, &dels, GOSP_FROM_GSPO)?;
            apply_permuted(spog, &adds, &dels, SPOG_FROM_GSPO)?;
            apply_permuted(posg, &adds, &dels, POSG_FROM_GSPO)?;
            apply_permuted(ospg, &adds, &dels, OSPG_FROM_GSPO)?;
        }
        gspo.apply(adds, dels)
    }

    /// Applique à l'ensemble des graphes nommés un lot normalisé.
    pub(crate) fn apply_graphs(&mut self, adds: Vec<Key<1>>, dels: Vec<Key<1>>) -> Result<(), StorageError> {
        self.graphs.apply(adds, dels)
    }

    /// Nombre d'entrées que les index d'une famille tiennent en mémoire seulement
    /// (mode disque : ce que le journal protège).
    pub(crate) fn volatile_len(&self, family: Family) -> usize {
        match family {
            Family::Default => self.spo.volatile_len() + self.pos.volatile_len() + self.osp.volatile_len(),
            Family::Named => {
                self.gspo.volatile_len()
                    + self.gpos.volatile_len()
                    + self.gosp.volatile_len()
                    + self.spog.volatile_len()
                    + self.posg.volatile_len()
                    + self.ospg.volatile_len()
            }
            Family::Graphs => self.graphs.volatile_len(),
            Family::Dictionary => 0,
        }
    }

    /// Écrit dans des fichiers les niveaux volatils des index d'une famille : après
    /// l'appel, la famille est tout entière dans ses fichiers. Sans effet en mode
    /// mémoire. Le contenu de l'état ne change pas.
    pub(crate) fn flush_family(&mut self, family: Family) -> Result<(), StorageError> {
        let parallel = self.volatile_len(family) >= PARALLEL_THRESHOLD;
        match family {
            Family::Default => {
                let State { spo, pos, osp, .. } = self;
                if parallel {
                    let (first, second) = std::thread::scope(|scope| {
                        let first = scope.spawn(|| pos.flush_volatile());
                        let second = osp.flush_volatile();
                        (first.join().expect("fil d'écriture d'un index"), second)
                    });
                    first?;
                    second?;
                } else {
                    pos.flush_volatile()?;
                    osp.flush_volatile()?;
                }
                spo.flush_volatile()
            }
            Family::Named => {
                let State { gspo, gpos, gosp, spog, posg, ospg, .. } = self;
                if parallel {
                    let (first, second) = std::thread::scope(|scope| {
                        let first = scope.spawn(|| {
                            gpos.flush_volatile()?;
                            gosp.flush_volatile()?;
                            spog.flush_volatile()
                        });
                        let second = posg.flush_volatile().and_then(|()| ospg.flush_volatile());
                        (first.join().expect("fil d'écriture d'un index"), second)
                    });
                    first?;
                    second?;
                } else {
                    gpos.flush_volatile()?;
                    gosp.flush_volatile()?;
                    spog.flush_volatile()?;
                    posg.flush_volatile()?;
                    ospg.flush_volatile()?;
                }
                gspo.flush_volatile()
            }
            Family::Graphs => self.graphs.flush_volatile(),
            Family::Dictionary => Ok(()),
        }
    }

    /// Vide le graphe par défaut.
    pub(crate) fn clear_default(&mut self) {
        self.spo.clear();
        self.pos.clear();
        self.osp.clear();
    }

    /// Vide tous les graphes nommés, qui continuent d'exister.
    pub(crate) fn clear_named(&mut self) {
        self.gspo.clear();
        self.gpos.clear();
        self.gosp.clear();
        self.spog.clear();
        self.posg.clear();
        self.ospg.clear();
    }
}

/// Taille de lot à partir de laquelle les permutations sont triées en parallèle.
const PARALLEL_THRESHOLD: usize = 50_000;

fn permuted<const N: usize>(keys: &[Key<N>], order: [usize; N]) -> Vec<Key<N>> {
    let mut out: Vec<Key<N>> = keys.iter().map(|key| order.map(|i| key[i])).collect();
    out.sort_unstable();
    out
}

fn apply_permuted<const N: usize>(
    index: &mut LsmIndex<N>,
    adds: &[Key<N>],
    dels: &[Key<N>],
    order: [usize; N],
) -> Result<(), StorageError> {
    index.apply(permuted(adds, order), permuted(dels, order))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> State {
        let mut state = State::new();
        // Triplets (s, p, o) pour s ∈ 1..=3, p ∈ 10..=11, o ∈ 100..=102.
        let mut triples = Vec::new();
        for s in 1..=3u64 {
            for p in 10..=11u64 {
                for o in 100..=102u64 {
                    triples.push([s, p, o]);
                }
            }
        }
        state.apply_triples(triples, vec![]).unwrap();
        let mut quads = Vec::new();
        for g in 50..=51u64 {
            for s in 1..=2u64 {
                for o in 100..=101u64 {
                    quads.push([g, s, 10, o]);
                }
            }
        }
        state.apply_quads(quads, vec![]).unwrap();
        state.apply_graphs(vec![[50], [51], [52]], vec![]).unwrap();
        state
    }

    fn matches(state: &State, graph: GraphSelector, s: Id, p: Id, o: Id) -> Vec<QuadIds> {
        let mut found: Vec<QuadIds> = state.scan(graph, s, p, o).collect();
        assert_eq!(found.len(), state.count(graph, s, p, o), "count {graph:?} {s} {p} {o}");
        found.sort_unstable();
        found
    }

    #[test]
    fn every_pattern_shape_is_served() {
        let state = sample();
        assert_eq!((state.default_graph_len(), state.named_graphs_len()), (18, 8));
        assert_eq!(state.len(), 26);
        for graph in [GraphSelector::Default, GraphSelector::Named(50), GraphSelector::AnyNamed] {
            let all = matches(&state, graph, 0, 0, 0);
            for s in [0u64, 1, 2, 9] {
                for p in [0u64, 10, 11, 9] {
                    for o in [0u64, 100, 102, 9] {
                        let expected: Vec<QuadIds> = all
                            .iter()
                            .filter(|q| {
                                (s == 0 || q[0] == s) && (p == 0 || q[1] == p) && (o == 0 || q[2] == o)
                            })
                            .copied()
                            .collect();
                        assert_eq!(matches(&state, graph, s, p, o), expected);
                    }
                }
            }
        }
        assert_eq!(matches(&state, GraphSelector::Default, 0, 0, 0).len(), 18);
        assert_eq!(matches(&state, GraphSelector::Named(50), 0, 0, 0).len(), 4);
        assert_eq!(matches(&state, GraphSelector::Named(52), 0, 0, 0).len(), 0);
        assert_eq!(matches(&state, GraphSelector::AnyNamed, 0, 0, 0).len(), 8);
        assert!(matches(&state, GraphSelector::AnyNamed, 1, 10, 100).iter().all(|q| q[3] >= 50));
    }

    #[test]
    fn membership_and_graphs() {
        let mut state = sample();
        assert!(state.contains(&[1, 10, 100, 0]));
        assert!(!state.contains(&[1, 10, 100, 52]));
        assert!(state.contains(&[1, 10, 100, 51]));
        assert_eq!(state.graph_names().collect::<Vec<_>>(), [50, 51, 52]);
        assert!(state.contains_graph(52) && !state.contains_graph(53));
        assert_eq!(state.quads().count(), 26);
        let snapshot = state.clone();
        state.apply_triples(vec![], vec![[1, 10, 100]]).unwrap();
        state.apply_quads(vec![[52, 7, 7, 7]], vec![[51, 1, 10, 100]]).unwrap();
        assert!(snapshot.contains(&[1, 10, 100, 0]) && !state.contains(&[1, 10, 100, 0]));
        assert!(state.contains(&[7, 7, 7, 52]) && !snapshot.contains(&[7, 7, 7, 52]));
        assert_eq!(state.scan(GraphSelector::AnyNamed, 0, 0, 7).collect::<Vec<_>>(), [[7, 7, 7, 52]]);
        assert_eq!(state.count(GraphSelector::Default, 0, 10, 100), 2);
        state.compact().unwrap();
        assert_eq!(state.len(), 25);
        assert!(state.max_level_count() <= 1);
    }
}
