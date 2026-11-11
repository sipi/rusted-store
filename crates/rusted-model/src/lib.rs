//! Modèle de données RDF 1.2 de rusted-store.
//!
//! Cette crate ne dépend que de la bibliothèque standard. Elle fournit :
//!
//! * les termes RDF 1.2 ([`NamedNode`], [`BlankNode`], [`Literal`], [`Triple`] comme terme) ;
//! * les triplets et quads ([`Triple`], [`Quad`]) ;
//! * l'analyse et la résolution d'IRI ([`iri`]) ;
//! * les vocabulaires usuels ([`vocab`]) ;
//! * les types valeur XSD utilisés par SPARQL ([`xsd`]).

#![forbid(unsafe_code)]

pub mod iri;
pub mod lang;
mod term;
pub mod vocab;
pub mod xsd;

pub use term::{
    BlankNode, Direction, GraphName, Literal, NamedNode, Quad, Subject, Term, Triple,
    write_escaped_iri, write_escaped_string,
};

/// Imbrication maximale des termes-triplets (un terme-triplet dont l'objet est un
/// terme-triplet, et ainsi de suite). Les traitements des termes sont récursifs : la
/// borne garantit qu'aucun terme, lu ou calculé, n'épuise la pile, et que tout terme
/// enregistré peut être relu après un export.
pub const MAX_TRIPLE_TERM_DEPTH: usize = 64;
