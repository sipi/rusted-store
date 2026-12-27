//! Outils des tests : lecture de graphes écrits en Turtle, graphes aléatoires.

use rusted_model::{Quad, Triple};

/// Préfixes disponibles dans les graphes des tests.
pub const PREFIXES: &str = "@prefix ex: <http://example.org/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
";

/// Lit un graphe écrit en Turtle, avec les préfixes [`PREFIXES`].
///
/// # Panics
///
/// Si le texte n'est pas du Turtle valide.
pub fn turtle(text: &str) -> Vec<Triple> {
    let mut triples = Vec::new();
    let document = format!("{PREFIXES}{text}");
    rusted_io::turtle::parse_str(&document, false, None, &mut |quad: Quad| triples.push(quad.into_triple()))
        .unwrap_or_else(|error| panic!("Turtle invalide : {error}\n{text}"));
    triples
}

/// Générateur pseudo-aléatoire déterministe (xorshift64*) : une graine donne toujours
/// la même suite, sur toute machine.
#[derive(Clone, Debug)]
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        // Un état nul resterait nul.
        Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Entier uniforme dans `0..bound`.
    pub fn below(&mut self, bound: usize) -> usize {
        ((self.next() >> 33) as usize) % bound.max(1)
    }

    /// Vrai avec la probabilité `percent` %.
    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    /// Élément tiré uniformément.
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    /// Mélange en place (Fisher-Yates).
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for index in (1..items.len()).rev() {
            items.swap(index, self.below(index + 1));
        }
    }
}

/// Forme des graphes aléatoires.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    /// Tout terme à toute place permise par RDF 1.2 : vocabulaire RDFS en sujet et en
    /// objet, littéraux, nœuds anonymes, termes-triplets.
    Free,
    /// Comme [`Profile::Free`], sans terme-triplet : des graphes RDF 1.1.
    Rdf11,
    /// Les IRI réservées n'apparaissent que comme prédicats, et seulement les cinq mots
    /// de ρdf ; pas de terme-triplet. C'est l'hypothèse sous laquelle ρdf et RDFS
    /// s'accordent.
    RhoDf,
}

const FIVE: [&str; 5] = ["rdf:type", "rdfs:subClassOf", "rdfs:subPropertyOf", "rdfs:domain", "rdfs:range"];
const PLAIN: [&str; 12] =
    ["ex:c0", "ex:c1", "ex:c2", "ex:c3", "ex:p0", "ex:p1", "ex:p2", "ex:p3", "ex:i0", "ex:i1", "ex:i2", "ex:i3"];
const PROPERTIES: [&str; 4] = ["ex:p0", "ex:p1", "ex:p2", "ex:p3"];
const BLANKS: [&str; 3] = ["_:b0", "_:b1", "_:b2"];
const LITERALS: [&str; 11] = [
    "\"a\"", "\"b\"", "\"a\"@en", "\"a\"@fr", "\"1\"^^xsd:integer", "\"x\"^^ex:dt", "\"a\"@en--ltr",
    "\"01\"^^xsd:integer", "\"1.0\"^^xsd:decimal", "\"1\"^^xsd:double", "\"true\"^^xsd:boolean",
];
const RESERVED_PROPERTIES: [&str; 9] = [
    "rdfs:member", "rdf:_1", "rdf:_2", "rdfs:label", "rdfs:seeAlso", "rdfs:isDefinedBy", "rdf:reifies", "rdf:first",
    "rdf:value",
];
const RESERVED: [&str; 22] = [
    "rdf:type", "rdfs:subClassOf", "rdfs:subPropertyOf", "rdfs:domain", "rdfs:range", "rdfs:Resource", "rdfs:Class",
    "rdf:Property", "rdfs:Literal", "rdfs:Datatype", "rdfs:member", "rdfs:ContainerMembershipProperty", "rdf:_1",
    "rdf:_2", "rdfs:label", "rdfs:seeAlso", "rdf:reifies", "rdfs:Proposition", "xsd:string", "rdf:langString",
    "rdf:List", "rdfs:Container",
];

fn random_triple_text(random: &mut Random, profile: Profile, depth: usize) -> String {
    let reserved_allowed = profile != Profile::RhoDf;
    let predicate = if random.chance(55) {
        *random.pick(&FIVE)
    } else if reserved_allowed && random.chance(25) {
        *random.pick(&RESERVED_PROPERTIES)
    } else if random.chance(85) {
        *random.pick(&PROPERTIES)
    } else {
        *random.pick(&PLAIN)
    };
    let subject = if reserved_allowed && random.chance(12) {
        *random.pick(&RESERVED)
    } else if random.chance(15) {
        *random.pick(&BLANKS)
    } else {
        *random.pick(&PLAIN)
    };
    let roll = random.below(100);
    let object = if roll < 12 && reserved_allowed {
        (*random.pick(&RESERVED)).to_owned()
    } else if roll < 24 {
        (*random.pick(&LITERALS)).to_owned()
    } else if roll < 33 {
        (*random.pick(&BLANKS)).to_owned()
    } else if roll < 41 && profile == Profile::Free && depth < 2 {
        let inner = random_triple_text(random, profile, depth + 1);
        format!("<<( {inner} )>>")
    } else {
        (*random.pick(&PLAIN)).to_owned()
    };
    format!("{subject} {predicate} {object}")
}

/// Graphe aléatoire de `size` triplets au plus, sur un petit vocabulaire : les règles
/// s'y déclenchent souvent et se combinent.
pub fn random_graph(random: &mut Random, profile: Profile, size: usize) -> Vec<Triple> {
    let text: String = (0..size).map(|_| format!("{} .\n", random_triple_text(random, profile, 0))).collect();
    let mut graph = turtle(&text);
    graph.sort();
    graph.dedup();
    graph
}

/// Triplet aléatoire à confronter à un graphe : ses termes viennent du même petit
/// vocabulaire, augmenté d'IRI et de `rdf:_n` que les graphes n'emploient jamais.
pub fn random_probe(random: &mut Random) -> Triple {
    const UNSEEN: [&str; 6] = ["ex:jamais1", "ex:jamais2", "rdf:_7", "rdf:_8", "rdf:_1", "rdf:Bag"];
    let term = |random: &mut Random, literals: bool| -> String {
        let roll = random.below(100);
        if roll < 30 {
            (*random.pick(&PLAIN)).to_owned()
        } else if roll < 60 {
            (*random.pick(&RESERVED)).to_owned()
        } else if roll < 85 || !literals {
            (*random.pick(&UNSEEN)).to_owned()
        } else {
            (*random.pick(&LITERALS)).to_owned()
        }
    };
    let subject = term(random, false);
    let predicate = if random.chance(70) { (*random.pick(&FIVE)).to_owned() } else { term(random, false) };
    let object = if random.chance(25) { subject.clone() } else { term(random, true) };
    turtle(&format!("{subject} {predicate} {object} ."))
        .pop()
        .unwrap_or_else(|| unreachable!("un triplet a été écrit"))
}
