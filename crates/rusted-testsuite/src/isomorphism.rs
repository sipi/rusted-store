//! Isomorphisme de graphes et de jeux de données RDF 1.2.
//!
//! Deux ensembles de quads sont isomorphes s'il existe une bijection entre leurs nœuds
//! anonymes qui transforme l'un en l'autre. L'algorithme procède par raffinement de
//! couleurs (chaque nœud anonyme est caractérisé par les quads où il apparaît), puis
//! lève les ambiguïtés restantes par individualisation et retour arrière.

use rusted_model::{BlankNode, GraphName, Quad, Subject, Term, Triple};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};

type Colors = HashMap<String, u64>;

fn hash_of<T: Hash>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn has_blank(term: &Term) -> bool {
    match term {
        Term::BlankNode(_) => true,
        Term::Triple(t) => matches!(t.subject, Subject::BlankNode(_)) || has_blank(&t.object),
        _ => false,
    }
}

fn quad_has_blank(q: &Quad) -> bool {
    matches!(q.subject, Subject::BlankNode(_))
        || has_blank(&q.object)
        || matches!(q.graph_name, GraphName::BlankNode(_))
}

fn collect_term(term: &Term, out: &mut Vec<String>) {
    match term {
        Term::BlankNode(b) => out.push(b.as_str().to_owned()),
        Term::Triple(t) => {
            if let Subject::BlankNode(b) = &t.subject {
                out.push(b.as_str().to_owned());
            }
            collect_term(&t.object, out);
        }
        _ => {}
    }
}

fn quad_blanks(q: &Quad) -> Vec<String> {
    let mut out = Vec::new();
    if let Subject::BlankNode(b) = &q.subject {
        out.push(b.as_str().to_owned());
    }
    collect_term(&q.object, &mut out);
    if let GraphName::BlankNode(b) = &q.graph_name {
        out.push(b.as_str().to_owned());
    }
    out
}

/// Hache un terme en remplaçant chaque nœud anonyme par sa couleur ; le nœud `me` est
/// marqué à part pour distinguer sa position dans le quad.
fn hash_term(term: &Term, colors: &Colors, me: &str, hasher: &mut DefaultHasher) {
    match term {
        Term::NamedNode(n) => {
            0u8.hash(hasher);
            n.as_str().hash(hasher);
        }
        Term::Literal(l) => {
            1u8.hash(hasher);
            l.hash(hasher);
        }
        Term::BlankNode(b) => hash_blank(b.as_str(), colors, me, hasher),
        Term::Triple(t) => {
            3u8.hash(hasher);
            match &t.subject {
                Subject::NamedNode(n) => {
                    0u8.hash(hasher);
                    n.as_str().hash(hasher);
                }
                Subject::BlankNode(b) => hash_blank(b.as_str(), colors, me, hasher),
            }
            t.predicate.as_str().hash(hasher);
            hash_term(&t.object, colors, me, hasher);
        }
    }
}

fn hash_blank(label: &str, colors: &Colors, me: &str, hasher: &mut DefaultHasher) {
    if label == me {
        4u8.hash(hasher);
    } else {
        2u8.hash(hasher);
        colors.get(label).copied().unwrap_or(0).hash(hasher);
    }
}

fn hash_quad(q: &Quad, colors: &Colors, me: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    match &q.subject {
        Subject::NamedNode(n) => {
            0u8.hash(&mut hasher);
            n.as_str().hash(&mut hasher);
        }
        Subject::BlankNode(b) => hash_blank(b.as_str(), colors, me, &mut hasher),
    }
    q.predicate.as_str().hash(&mut hasher);
    hash_term(&q.object, colors, me, &mut hasher);
    match &q.graph_name {
        GraphName::DefaultGraph => 5u8.hash(&mut hasher),
        GraphName::NamedNode(n) => {
            0u8.hash(&mut hasher);
            n.as_str().hash(&mut hasher);
        }
        GraphName::BlankNode(b) => hash_blank(b.as_str(), colors, me, &mut hasher),
    }
    hasher.finish()
}

fn class_count(colors: &Colors) -> usize {
    colors.values().collect::<HashSet<_>>().len()
}

/// Raffine les couleurs jusqu'à stabilisation de la partition.
fn refine(quads: &[(Quad, Vec<String>)], mut colors: Colors) -> Colors {
    let mut classes = class_count(&colors);
    for _ in 0..=colors.len() {
        let mut contributions: HashMap<&str, Vec<u64>> = HashMap::new();
        for (quad, blanks) in quads {
            for b in blanks {
                contributions.entry(b.as_str()).or_default().push(hash_quad(quad, &colors, b));
            }
        }
        let mut next = Colors::with_capacity(colors.len());
        for (label, color) in &colors {
            let mut list = contributions.remove(label.as_str()).unwrap_or_default();
            list.sort_unstable();
            next.insert(label.clone(), hash_of(&(color, list)));
        }
        let next_classes = class_count(&next);
        colors = next;
        if next_classes <= classes {
            break;
        }
        classes = next_classes;
    }
    colors
}

fn map_term(term: &Term, mapping: &HashMap<String, String>) -> Term {
    match term {
        Term::BlankNode(b) => Term::BlankNode(map_blank(b, mapping)),
        Term::Triple(t) => Term::Triple(Box::new(Triple {
            subject: map_subject(&t.subject, mapping),
            predicate: t.predicate.clone(),
            object: map_term(&t.object, mapping),
        })),
        other => other.clone(),
    }
}

fn map_blank(b: &BlankNode, mapping: &HashMap<String, String>) -> BlankNode {
    BlankNode::new_unchecked(mapping.get(b.as_str()).cloned().unwrap_or_default())
}

fn map_subject(s: &Subject, mapping: &HashMap<String, String>) -> Subject {
    match s {
        Subject::BlankNode(b) => Subject::BlankNode(map_blank(b, mapping)),
        other => other.clone(),
    }
}

fn map_quad(q: &Quad, mapping: &HashMap<String, String>) -> Quad {
    Quad {
        subject: map_subject(&q.subject, mapping),
        predicate: q.predicate.clone(),
        object: map_term(&q.object, mapping),
        graph_name: match &q.graph_name {
            GraphName::BlankNode(b) => GraphName::BlankNode(map_blank(b, mapping)),
            other => other.clone(),
        },
    }
}

struct Matcher<'a> {
    a: &'a [(Quad, Vec<String>)],
    b: &'a [(Quad, Vec<String>)],
    b_set: HashSet<&'a Quad>,
    fresh: u64,
    budget: usize,
}

impl Matcher<'_> {
    fn search(&mut self, colors_a: Colors, colors_b: Colors) -> bool {
        let mut classes_a: BTreeMap<u64, Vec<&str>> = BTreeMap::new();
        for (label, color) in &colors_a {
            classes_a.entry(*color).or_default().push(label);
        }
        let mut classes_b: BTreeMap<u64, Vec<&str>> = BTreeMap::new();
        for (label, color) in &colors_b {
            classes_b.entry(*color).or_default().push(label);
        }
        if classes_a.len() != classes_b.len() {
            return false;
        }
        for (color, members) in &classes_a {
            match classes_b.get(color) {
                Some(other) if other.len() == members.len() => {}
                _ => return false,
            }
        }
        let ambiguous = classes_a
            .iter()
            .filter(|(_, members)| members.len() > 1)
            .min_by_key(|(_, members)| members.len());
        let Some((color, members)) = ambiguous else {
            let mapping: HashMap<String, String> = classes_a
                .iter()
                .map(|(color, members)| (members[0].to_owned(), classes_b[color][0].to_owned()))
                .collect();
            return self.a.iter().all(|(q, _)| self.b_set.contains(&map_quad(q, &mapping)));
        };
        let chosen = {
            let mut sorted = members.clone();
            sorted.sort_unstable();
            sorted[0].to_owned()
        };
        let candidates: Vec<String> = classes_b[color].iter().map(|s| (*s).to_owned()).collect();
        for candidate in candidates {
            if self.budget == 0 {
                return false;
            }
            self.budget -= 1;
            self.fresh += 1;
            let marker = hash_of(&("individualisation", self.fresh));
            let mut next_a = colors_a.clone();
            next_a.insert(chosen.clone(), marker);
            let mut next_b = colors_b.clone();
            next_b.insert(candidate, marker);
            let next_a = refine(self.a, next_a);
            let next_b = refine(self.b, next_b);
            if self.search(next_a, next_b) {
                return true;
            }
        }
        false
    }
}

/// Vrai si les deux ensembles de quads sont isomorphes (égaux à renommage près des
/// nœuds anonymes). Les doublons sont ignorés.
pub fn are_isomorphic(a: &[Quad], b: &[Quad]) -> bool {
    let a: HashSet<&Quad> = a.iter().collect();
    let b: HashSet<&Quad> = b.iter().collect();
    if a.len() != b.len() {
        return false;
    }
    let (a_blank, a_ground): (Vec<&Quad>, Vec<&Quad>) = a.iter().partition(|q| quad_has_blank(q));
    let (b_blank, b_ground): (Vec<&Quad>, Vec<&Quad>) = b.iter().partition(|q| quad_has_blank(q));
    if a_ground.len() != b_ground.len() || a_ground.iter().any(|q| !b.contains(*q)) {
        return false;
    }
    let annotate = |quads: Vec<&Quad>| -> Vec<(Quad, Vec<String>)> {
        quads.into_iter().map(|q| (q.clone(), quad_blanks(q))).collect()
    };
    let a_quads = annotate(a_blank);
    let b_quads = annotate(b_blank);
    let initial = |quads: &[(Quad, Vec<String>)]| -> Colors {
        quads.iter().flat_map(|(_, blanks)| blanks.iter().cloned()).map(|b| (b, 0)).collect()
    };
    let colors_a = initial(&a_quads);
    let colors_b = initial(&b_quads);
    if colors_a.len() != colors_b.len() {
        return false;
    }
    let colors_a = refine(&a_quads, colors_a);
    let colors_b = refine(&b_quads, colors_b);
    let mut matcher = Matcher {
        a: &a_quads,
        b: &b_quads,
        b_set: b_quads.iter().map(|(q, _)| q).collect(),
        fresh: 0,
        budget: 100_000,
    };
    matcher.search(colors_a, colors_b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusted_io::{RdfFormat, parse_to_vec};

    fn quads(doc: &str) -> Vec<Quad> {
        parse_to_vec(RdfFormat::NQuads, doc, None).unwrap()
    }

    #[test]
    fn ground_graphs() {
        let a = quads("<http://e/s> <http://e/p> <http://e/o> .\n<http://e/s> <http://e/p> \"x\" .");
        let b = quads("<http://e/s> <http://e/p> \"x\" .\n<http://e/s> <http://e/p> <http://e/o> .");
        assert!(are_isomorphic(&a, &b));
        let c = quads("<http://e/s> <http://e/p> \"y\" .\n<http://e/s> <http://e/p> <http://e/o> .");
        assert!(!are_isomorphic(&a, &c));
    }

    #[test]
    fn blank_node_renaming() {
        let a = quads(
            "_:a <http://e/p> _:b .\n_:b <http://e/p> _:c .\n_:c <http://e/q> \"end\" .\n\
             _:a <http://e/p> <http://e/o> _:g .",
        );
        let b = quads(
            "_:x <http://e/p> _:y .\n_:y <http://e/p> _:z .\n_:z <http://e/q> \"end\" .\n\
             _:x <http://e/p> <http://e/o> _:h .",
        );
        assert!(are_isomorphic(&a, &b));
        let c = quads(
            "_:x <http://e/p> _:y .\n_:y <http://e/p> _:z .\n_:y <http://e/q> \"end\" .\n\
             _:x <http://e/p> <http://e/o> _:h .",
        );
        assert!(!are_isomorphic(&a, &c));
    }

    #[test]
    fn symmetric_structures_need_backtracking() {
        // Deux cycles de longueur 3 contre un cycle de longueur 6 : mêmes couleurs
        // après raffinement, mais non isomorphes.
        let two_triangles = quads(
            "_:a <http://e/p> _:b .\n_:b <http://e/p> _:c .\n_:c <http://e/p> _:a .\n\
             _:d <http://e/p> _:e .\n_:e <http://e/p> _:f .\n_:f <http://e/p> _:d .",
        );
        let hexagon = quads(
            "_:a <http://e/p> _:b .\n_:b <http://e/p> _:c .\n_:c <http://e/p> _:d .\n\
             _:d <http://e/p> _:e .\n_:e <http://e/p> _:f .\n_:f <http://e/p> _:a .",
        );
        assert!(!are_isomorphic(&two_triangles, &hexagon));
        let renamed = quads(
            "_:u <http://e/p> _:v .\n_:v <http://e/p> _:w .\n_:w <http://e/p> _:u .\n\
             _:x <http://e/p> _:y .\n_:y <http://e/p> _:z .\n_:z <http://e/p> _:x .",
        );
        assert!(are_isomorphic(&two_triangles, &renamed));
    }

    #[test]
    fn blank_nodes_inside_triple_terms() {
        let a = quads(
            "_:r <http://e/reifies> <<( _:s <http://e/p> _:o )>> .\n_:s <http://e/q> \"1\" .",
        );
        let b = quads(
            "_:x <http://e/reifies> <<( _:y <http://e/p> _:z )>> .\n_:y <http://e/q> \"1\" .",
        );
        assert!(are_isomorphic(&a, &b));
        let c = quads(
            "_:x <http://e/reifies> <<( _:y <http://e/p> _:z )>> .\n_:z <http://e/q> \"1\" .",
        );
        assert!(!are_isomorphic(&a, &c));
    }
}
