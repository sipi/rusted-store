//! Inférence pour rusted-store.
//!
//! Cette *crate* ne connaît ni le stockage ni SPARQL. Elle fournit :
//!
//! * un moteur de règles à point fixe ([`engine`]), dont les règles sont des données
//!   ([`rule`]) ;
//! * les tables des régimes RDF, RDFS et ρdf ([`regime`]), recopiées des normes ;
//! * les types de données reconnus ([`datatype`]) et la détection des contradictions
//!   ([`consistency`]) ;
//! * le test « un graphe en entraîne un autre » ([`entail`]) ;
//! * le contrôle d'une fermeture par les conditions sémantiques normatives
//!   ([`semantics`]).
//!
//! La conception est décrite dans `docs/inference/`.

#![forbid(unsafe_code)]

pub mod consistency;
pub mod datatype;
pub mod engine;
pub mod entail;
pub mod graph;
pub mod index;
pub mod mutation;
pub mod regime;
pub mod rule;
pub mod semantics;
pub mod testing;
pub mod view;
pub mod vocab;

pub use consistency::Contradiction;
pub use datatype::{Datatype, Recognized};
pub use entail::{GraphClosure, Verdict, entails};
pub use regime::{Regime, Theory};

/// Terme, vu du moteur : un entier opaque non nul. `0` signifie « libre » dans une
/// recherche et « non liée » pour une variable.
pub type Term = u64;

/// Triplet (généralisé) : sujet, prédicat, objet.
pub type Triple = [Term; 3];

/// Nature d'un terme.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Iri,
    Blank,
    Literal,
    Triple,
}

/// Ce que le moteur a besoin de savoir d'un terme.
pub trait Terms {
    /// Nature du terme.
    fn kind(&self, term: Term) -> Kind;

    /// Composants d'un terme-triplet ; `None` pour tout autre terme.
    fn triple(&self, term: Term) -> Option<Triple>;

    /// Appelle `visit` avec chaque type de données reconnu (l'IRI qui le nomme) dont
    /// l'espace de valeurs contient la valeur du littéral. Rien pour un littéral d'un
    /// type non reconnu ou mal formé, ni pour un terme qui n'est pas un littéral.
    fn datatypes(&self, literal: Term, visit: &mut dyn FnMut(Term));
}

/// Ensemble de triplets interrogeable par motif.
pub trait Source {
    /// Appelle `visit` pour chaque triplet correspondant au motif ; un composant nul
    /// est libre. S'arrête dès que `visit` renvoie faux, et renvoie alors faux.
    fn scan(&self, s: Term, p: Term, o: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool;

    /// Vrai si le triplet appartient à l'ensemble.
    fn contains(&self, triple: &Triple) -> bool;
}

impl<S: Source + ?Sized> Source for &S {
    fn scan(&self, s: Term, p: Term, o: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        (**self).scan(s, p, o, visit)
    }

    fn contains(&self, triple: &Triple) -> bool {
        (**self).contains(triple)
    }
}
