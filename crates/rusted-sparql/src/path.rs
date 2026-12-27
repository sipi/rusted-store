//! Évaluation des chemins de propriétés (SPARQL 1.2, § 18.5).
//!
//! Les séquences et les alternatives ont une sémantique de multi-ensemble (un couple
//! par cheminement) ; les chemins `?`, `*` et `+` une sémantique d'ensemble (chaque
//! couple une seule fois), obtenue par un parcours du graphe avec marquage des nœuds
//! atteints.
//!
//! Sous un régime d'inférence, seules les formes que la spécification ramène à des
//! motifs de triplets — une propriété, son inverse, une séquence — voient les triplets
//! déduits. Les autres opérateurs (`?`, `*`, `+`, alternative, ensemble nié), et tout
//! ce qu'ils contiennent, parcourent les triplets explicites, comme le prévoit
//! *SPARQL 1.1 Entailment Regimes* (§ 10).

use crate::error::EvalError;
use crate::eval::cost::{self, NODE_LIST_ENTRY};
use crate::eval::{ActiveGraph, Evaluator, NodeList};
use crate::plan::PPath;
use rusted_inference::mutation;
use rusted_storage::hash::FastSet;
use rusted_storage::id::{self, Id};
use std::rc::Rc;

/// Suite du traitement d'un couple (sujet, objet) ; `false` arrête l'énumération.
type EmitPair<'e> = &'e mut dyn FnMut(Id, Id) -> Result<bool, EvalError>;

impl Evaluator<'_> {
    /// Énumère les couples (sujet, objet) reliés par `path` dans le graphe actif.
    /// `s` et `o` valent [`id::NONE`] lorsqu'ils sont libres. `s_term` et `o_term`
    /// indiquent que l'extrémité est un terme écrit dans la requête : un chemin de
    /// longueur nulle part d'un tel terme même s'il est absent du graphe, alors qu'une
    /// variable, même déjà liée par le reste de la requête, ne parcourt que les nœuds
    /// du graphe (§ 18.5 : `ZeroOrOnePath`, `ZeroOrMorePath`).
    ///
    /// `inferred` : le chemin est, à cet endroit, un motif de triplets au sens de la
    /// spécification ; ses propriétés voient les triplets déduits. Il ne l'est plus
    /// sous un opérateur `?`, `*`, `+`, une alternative ou un ensemble nié.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_path(
        &self,
        path: &PPath,
        s: Id,
        o: Id,
        s_term: bool,
        o_term: bool,
        graph: ActiveGraph,
        inferred: bool,
        f: EmitPair<'_>,
    ) -> Result<bool, EvalError> {
        match path {
            PPath::Link(p) if inferred || mutation::is("sparql:paths-see-entailed") => {
                self.scan(graph, s, *p, o, s_term, o_term, &mut |[qs, _, qo]| f(qs, qo))
            }
            PPath::Link(p) => self.scan_explicit(graph, s, *p, o, &mut |[qs, _, qo]| f(qs, qo)),
            PPath::Inverse(inner) => {
                self.eval_path(inner, o, s, o_term, s_term, graph, inferred, &mut |x, y| f(y, x))
            }
            PPath::Sequence(first, second) => {
                let inferred = inferred && !mutation::is("sparql:sequence-explicit");
                // Le nœud intermédiaire est une variable.
                if s != id::NONE || o == id::NONE {
                    self.eval_path(first, s, id::NONE, s_term, false, graph, inferred, &mut |x, middle| {
                        self.eval_path(second, middle, o, false, o_term, graph, inferred, &mut |_, y| f(x, y))
                    })
                } else {
                    // Seul l'objet est connu : on remonte depuis la fin.
                    self.eval_path(second, id::NONE, o, false, o_term, graph, inferred, &mut |middle, y| {
                        self.eval_path(first, id::NONE, middle, s_term, false, graph, inferred, &mut |x, _| f(x, y))
                    })
                }
            }
            PPath::Alternative(left, right) => {
                Ok(self.eval_path(left, s, o, s_term, o_term, graph, false, &mut *f)?
                    && self.eval_path(right, s, o, s_term, o_term, graph, false, f)?)
            }
            PPath::Negated { forward, backward } => {
                if !forward.is_empty() || backward.is_empty() {
                    let proceed = self.scan_explicit(graph, s, id::NONE, o, &mut |[qs, qp, qo]| {
                        if forward.contains(&qp) { Ok(true) } else { f(qs, qo) }
                    })?;
                    if !proceed {
                        return Ok(false);
                    }
                }
                if !backward.is_empty() {
                    return self.scan_explicit(graph, o, id::NONE, s, &mut |[qs, qp, qo]| {
                        if backward.contains(&qp) { Ok(true) } else { f(qo, qs) }
                    });
                }
                Ok(true)
            }
            PPath::ZeroOrOne(inner) => match (s != id::NONE, o != id::NONE) {
                (true, true) => {
                    if s == o && (s_term || o_term || self.is_graph_node(graph, s)?) {
                        return f(s, o);
                    }
                    let mut found = false;
                    self.eval_path(inner, s, o, s_term, o_term, graph, false, &mut |_, _| {
                        found = true;
                        Ok(false)
                    })?;
                    if found { f(s, o) } else { Ok(true) }
                }
                (true, false) => {
                    let mut seen = FastSet::default();
                    let mut memory = self.reservation();
                    if s_term || self.is_graph_node(graph, s)? {
                        seen.insert(s);
                        if !f(s, s)? {
                            return Ok(false);
                        }
                    }
                    self.eval_path(inner, s, id::NONE, s_term, false, graph, false, &mut |_, y| {
                        if seen.insert(y) {
                            memory.grow(cost::ID_SET_ENTRY)?;
                            f(s, y)
                        } else {
                            Ok(true)
                        }
                    })
                }
                (false, true) => {
                    let mut seen = FastSet::default();
                    let mut memory = self.reservation();
                    if o_term || self.is_graph_node(graph, o)? {
                        seen.insert(o);
                        if !f(o, o)? {
                            return Ok(false);
                        }
                    }
                    self.eval_path(inner, id::NONE, o, false, o_term, graph, false, &mut |x, _| {
                        if seen.insert(x) {
                            memory.grow(cost::ID_SET_ENTRY)?;
                            f(x, o)
                        } else {
                            Ok(true)
                        }
                    })
                }
                (false, false) => {
                    for &node in self.graph_nodes(graph)?.nodes.iter() {
                        if !f(node, node)? {
                            return Ok(false);
                        }
                    }
                    let mut seen: FastSet<(Id, Id)> = FastSet::default();
                    let mut memory = self.reservation();
                    self.eval_path(inner, id::NONE, id::NONE, false, false, graph, false, &mut |x, y| {
                        if x != y && seen.insert((x, y)) {
                            memory.grow(cost::PAIR_SET_ENTRY)?;
                            f(x, y)
                        } else {
                            Ok(true)
                        }
                    })
                }
            },
            PPath::ZeroOrMore(inner) | PPath::OneOrMore(inner) => {
                let zero = matches!(path, PPath::ZeroOrMore(_));
                match (s != id::NONE, o != id::NONE) {
                    (true, _) => {
                        let zero = zero && (s_term || (o_term && o == s) || self.is_graph_node(graph, s)?);
                        self.closure(inner, s, o, zero, false, graph, &mut |y| f(s, y))
                    }
                    (false, true) => {
                        let zero = zero && (o_term || self.is_graph_node(graph, o)?);
                        self.closure(inner, o, id::NONE, zero, true, graph, &mut |x| f(x, o))
                    }
                    (false, false) => {
                        let starts: Rc<NodeList> = if zero {
                            self.graph_nodes(graph)?
                        } else {
                            // Un chemin d'au moins un pas part d'un nœud d'où part un pas.
                            let mut seen = FastSet::default();
                            let mut starts = Vec::new();
                            let mut memory = self.reservation();
                            self.eval_path(inner, id::NONE, id::NONE, false, false, graph, false, &mut |x, _| {
                                if seen.insert(x) {
                                    starts.push(x);
                                    memory.grow(cost::ID_SET_ENTRY + NODE_LIST_ENTRY)?;
                                }
                                Ok(true)
                            })?;
                            drop(seen);
                            // Reste la liste, comptée pour sa capacité.
                            memory.shrink_to(starts.capacity() * std::mem::size_of::<Id>());
                            Rc::new(NodeList { nodes: starts, _memory: memory })
                        };
                        for &start in starts.nodes.iter() {
                            if !self.closure(inner, start, id::NONE, zero, false, graph, &mut |y| f(start, y))? {
                                return Ok(false);
                            }
                        }
                        Ok(true)
                    }
                }
            }
        }
    }

    /// Vrai si `node` est le sujet ou l'objet d'un triplet du graphe actif.
    fn is_graph_node(&self, graph: ActiveGraph, node: Id) -> Result<bool, EvalError> {
        let mut found = false;
        self.scan_explicit(graph, node, id::NONE, id::NONE, &mut |_| {
            found = true;
            Ok(false)
        })?;
        if !found {
            self.scan_explicit(graph, id::NONE, id::NONE, node, &mut |_| {
                found = true;
                Ok(false)
            })?;
        }
        Ok(found)
    }

    /// Nœuds atteints depuis `start` en répétant `step` (en sens inverse si `reverse`),
    /// chacun une seule fois ; `zero` inclut `start` lui-même. Si `target` est fixé,
    /// seule son atteinte est signalée, et le parcours s'arrête aussitôt.
    #[allow(clippy::too_many_arguments)]
    fn closure(
        &self,
        step: &PPath,
        start: Id,
        target: Id,
        zero: bool,
        reverse: bool,
        graph: ActiveGraph,
        emit: &mut dyn FnMut(Id) -> Result<bool, EvalError>,
    ) -> Result<bool, EvalError> {
        let mut visited = FastSet::default();
        let mut memory = self.reservation();
        let mut next_charged = 0usize;
        if zero {
            visited.insert(start);
            if target == id::NONE {
                if !emit(start)? {
                    return Ok(false);
                }
            } else if target == start {
                return emit(start);
            }
        }
        let mut pending = vec![start];
        let mut next = Vec::new();
        while let Some(node) = pending.pop() {
            next.clear();
            let (from, to) = if reverse { (id::NONE, node) } else { (node, id::NONE) };
            // À chaque pas, le nœud de départ est un terme connu.
            self.eval_path(step, from, to, !reverse, reverse, graph, false, &mut |x, y| {
                next.push(if reverse { x } else { y });
                memory.track_capacity(&mut next_charged, next.capacity(), std::mem::size_of::<Id>())?;
                Ok(true)
            })?;
            for &reached in &next {
                if visited.insert(reached) {
                    // L'entrée de l'ensemble et sa place dans la file d'attente.
                    memory.grow(cost::ID_SET_ENTRY + NODE_LIST_ENTRY)?;
                    if target == id::NONE {
                        if !emit(reached)? {
                            return Ok(false);
                        }
                    } else if reached == target {
                        return emit(reached);
                    }
                    pending.push(reached);
                }
            }
        }
        Ok(true)
    }

    /// Sujets et objets du graphe actif, sans doublon.
    fn graph_nodes(&self, graph: ActiveGraph) -> Result<Rc<NodeList>, EvalError> {
        if let Some((cached, nodes)) = &*self.nodes_cache.borrow() {
            if *cached == graph {
                return Ok(Rc::clone(nodes));
            }
        }
        *self.nodes_cache.borrow_mut() = None;
        let mut seen = FastSet::default();
        let mut nodes = Vec::new();
        let mut memory = self.reservation();
        self.scan_explicit(graph, id::NONE, id::NONE, id::NONE, &mut |[s, _, o]| {
            for node in [s, o] {
                if seen.insert(node) {
                    nodes.push(node);
                    memory.grow(cost::ID_SET_ENTRY + NODE_LIST_ENTRY)?;
                }
            }
            Ok(true)
        })?;
        drop(seen);
        // Reste la liste, comptée pour sa capacité.
        memory.shrink_to(nodes.capacity() * std::mem::size_of::<Id>());
        let nodes = Rc::new(NodeList { nodes, _memory: memory });
        *self.nodes_cache.borrow_mut() = Some((graph, Rc::clone(&nodes)));
        Ok(nodes)
    }
}
