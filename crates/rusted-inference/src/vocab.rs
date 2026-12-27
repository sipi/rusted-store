//! Vocabulaires RDF et RDFS, tels que les listent *RDF 1.2 Semantics* § 8 et § 9.
//!
//! Les règles et les axiomes désignent ces IRI par un nom ([`V`]) ; un
//! [`Vocabulary`] associe à chaque nom le terme qui le représente dans une table de
//! termes donnée.

use crate::Term;

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";

macro_rules! vocabulary {
    ($( $name:ident = $ns:ident $local:literal ),+ $(,)?) => {
        /// Mot des vocabulaires RDF et RDFS.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
        #[repr(u8)]
        pub enum V { $( $name ),+ }

        impl V {
            /// Tous les mots, dans l'ordre de leur déclaration.
            pub const ALL: &'static [V] = &[ $( V::$name ),+ ];

            /// Nom local du mot.
            pub const fn local(self) -> &'static str {
                match self { $( V::$name => $local ),+ }
            }

            /// Espace de noms du mot.
            pub const fn namespace(self) -> &'static str {
                match self { $( V::$name => $ns ),+ }
            }
        }
    };
}

vocabulary! {
    // Vocabulaire RDF (§ 8), sans les rdf:_n.
    Type = RDF "type",
    Reifies = RDF "reifies",
    Subject = RDF "subject",
    Predicate = RDF "predicate",
    Object = RDF "object",
    First = RDF "first",
    Rest = RDF "rest",
    Value = RDF "value",
    Nil = RDF "nil",
    List = RDF "List",
    LangString = RDF "langString",
    DirLangString = RDF "dirLangString",
    Property = RDF "Property",
    Statement = RDF "Statement",
    Alt = RDF "Alt",
    Bag = RDF "Bag",
    Seq = RDF "Seq",
    // Vocabulaire RDFS (§ 9).
    Domain = RDFS "domain",
    Range = RDFS "range",
    Resource = RDFS "Resource",
    Literal = RDFS "Literal",
    Datatype = RDFS "Datatype",
    Class = RDFS "Class",
    SubClassOf = RDFS "subClassOf",
    SubPropertyOf = RDFS "subPropertyOf",
    Proposition = RDFS "Proposition",
    Member = RDFS "member",
    Container = RDFS "Container",
    ContainerMembershipProperty = RDFS "ContainerMembershipProperty",
    Comment = RDFS "comment",
    SeeAlso = RDFS "seeAlso",
    IsDefinedBy = RDFS "isDefinedBy",
    Label = RDFS "label",
}

impl V {
    /// IRI complète du mot.
    pub fn iri(self) -> String {
        format!("{}{}", self.namespace(), self.local())
    }

    /// Vrai si le mot appartient au vocabulaire RDF (les autres sont du vocabulaire RDFS).
    pub fn is_rdf(self) -> bool {
        self.namespace() == RDF
    }

    /// Les cinq mots de ρdf.
    pub const RHO_DF: [V; 5] = [V::SubPropertyOf, V::SubClassOf, V::Type, V::Domain, V::Range];
}

/// Espace de noms `rdf:`.
pub const RDF_NS: &str = RDF;
/// Espace de noms `rdfs:`.
pub const RDFS_NS: &str = RDFS;

/// Rang `n` d'une propriété d'appartenance `rdf:_n` (n ≥ 1, sans zéro en tête), ou `None`.
///
/// Seules ces IRI sont des « container membership properties » : `rdf:_0`, `rdf:_01`
/// ou `rdf:_x` sont des IRI quelconques.
pub fn container_membership_index(iri: &str) -> Option<&str> {
    let digits = iri.strip_prefix(RDF)?.strip_prefix('_')?;
    let bytes = digits.as_bytes();
    let valid = !bytes.is_empty() && bytes[0] != b'0' && bytes.iter().all(u8::is_ascii_digit);
    valid.then_some(digits)
}

/// Termes représentant les mots du vocabulaire dans une table de termes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vocabulary {
    terms: Vec<Term>,
}

impl Vocabulary {
    /// Construit le vocabulaire en demandant à `intern` le terme de chaque IRI.
    pub fn new(mut intern: impl FnMut(&str) -> Term) -> Self {
        Vocabulary { terms: V::ALL.iter().map(|word| intern(&word.iri())).collect() }
    }

    /// Terme du mot `word`.
    #[inline]
    pub fn get(&self, word: V) -> Term {
        self.terms[word as usize]
    }

    /// Mot représenté par `term`, s'il y en a un.
    pub fn word(&self, term: Term) -> Option<V> {
        self.terms.iter().position(|&t| t == term).map(|index| V::ALL[index])
    }

    /// Tous les termes du vocabulaire.
    pub fn terms(&self) -> &[Term] {
        &self.terms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_membership_properties() {
        let rdf = |local: &str| format!("{RDF}{local}");
        assert_eq!(container_membership_index(&rdf("_1")), Some("1"));
        assert_eq!(container_membership_index(&rdf("_10")), Some("10"));
        assert_eq!(container_membership_index(&rdf("_123456789012345678901234567890")), Some("123456789012345678901234567890"));
        for other in ["_0", "_01", "_", "_1a", "_-1", "li", "type", "_1 "] {
            assert_eq!(container_membership_index(&rdf(other)), None, "{other}");
        }
        assert_eq!(container_membership_index("http://example.org/_1"), None);
    }

    #[test]
    fn vocabulary_lists_match_the_specification() {
        // RDF 1.2 Semantics § 8 : dix-sept mots hors rdf:_n ; § 9 : seize mots.
        assert_eq!(V::ALL.iter().filter(|word| word.is_rdf()).count(), 17);
        assert_eq!(V::ALL.iter().filter(|word| !word.is_rdf()).count(), 16);
        assert_eq!(V::Type.iri(), "http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
        assert_eq!(V::SubClassOf.iri(), "http://www.w3.org/2000/01/rdf-schema#subClassOf");
        let mut next = 0;
        let vocabulary = Vocabulary::new(|_| {
            next += 1;
            next
        });
        assert_eq!(vocabulary.get(V::Type), 1);
        assert_eq!(vocabulary.word(vocabulary.get(V::Label)), Some(V::Label));
        assert_eq!(vocabulary.word(999), None);
    }
}
