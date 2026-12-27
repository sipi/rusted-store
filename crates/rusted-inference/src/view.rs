//! Vue d'un graphe sous un régime : ce qu'une requête y trouve.
//!
//! La vue superpose les triplets explicites et les triplets déduits d'une fermeture, et
//! applique les conditions de réponse de *SPARQL 1.1 Entailment Regimes* (§ 3 et § 4) :
//!
//! * seuls des triplets RDF **bien formés** sont rendus — sujet IRI ou nœud anonyme,
//!   prédicat IRI — alors que la fermeture contient des triplets généralisés ;
//! * aucun **témoin** n'est rendu : c'est la condition C2, une variable ne pouvant
//!   prendre qu'un terme du graphe ou du vocabulaire du régime ;
//! * une IRI **écrite dans le motif** et absente du graphe n'est pas soumise à C2 : ce
//!   que le régime dit d'elle est ce qu'il dit du témoin correspondant.

use crate::mutation;
use crate::regime::{Regime, Theory};
use crate::vocab::V;
use crate::{Kind, Source, Term, Terms, Triple};

/// Vue d'un graphe sous un régime.
pub struct View<'a> {
    pub theory: &'a Theory,
    pub terms: &'a dyn Terms,
    /// Triplets explicites du graphe : bien formés, sans témoin.
    pub explicit: &'a dyn Source,
    /// Triplets déduits, en couches disjointes entre elles et des triplets explicites.
    pub derived: &'a [&'a dyn Source],
}

/// Objet d'un motif dont le sujet est une IRI absente du graphe.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AbsentObject {
    /// Position libre.
    Free,
    /// La même IRI absente, écrite elle aussi dans le motif.
    Same,
    /// Un terme de la fermeture.
    Term(Term),
}

impl View<'_> {
    fn is_witness(&self, term: Term) -> bool {
        !mutation::is("view:witnesses") && self.theory.witnesses.contains(term)
    }

    /// Vrai si le triplet déduit peut être rendu : bien formé, et sans témoin aux
    /// positions libres du motif `(s, p, o)`.
    fn admissible(&self, [fs, fp, fo]: Triple, s: Term, p: Term, o: Term) -> bool {
        (mutation::is("view:generalized-triples")
            || (matches!(self.terms.kind(fs), Kind::Iri | Kind::Blank) && self.terms.kind(fp) == Kind::Iri))
            && (s != 0 || !self.is_witness(fs))
            && (p != 0 || !self.is_witness(fp))
            && (o != 0 || !self.is_witness(fo))
    }

    /// Triplets de la vue correspondant au motif (un composant nul est libre) : les
    /// explicites, puis les déduits admissibles. Chacun n'est rendu qu'une fois.
    ///
    /// Les composants liés sont comparés tels quels : un terme absent du graphe n'a
    /// aucun triplet. Pour une IRI écrite dans le motif, voir [`View::is_absent`].
    pub fn scan(&self, s: Term, p: Term, o: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        self.explicit.scan(s, p, o, visit) && self.scan_derived(s, p, o, visit)
    }

    /// Triplets déduits admissibles correspondant au motif.
    pub fn scan_derived(&self, s: Term, p: Term, o: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        self.derived
            .iter()
            .all(|layer| layer.scan(s, p, o, &mut |found| !self.admissible(found, s, p, o) || visit(found)))
    }

    fn contains(&self, triple: &Triple) -> bool {
        self.explicit.contains(triple) || self.derived.iter().any(|layer| layer.contains(triple))
    }

    /// Vrai si l'IRI `iri` est absente du graphe et que le régime en dit pourtant
    /// quelque chose, par un témoin. `membership` indique qu'elle est un `rdf:_n`.
    ///
    /// Sous RDFS, tout terme du graphe est rangé dans `rdfs:Resource` ; sous RDF, tout
    /// `rdf:_n` du graphe est rangé dans `rdf:Property` par son axiome. L'absence de ce
    /// triplet marque l'absence du terme.
    pub fn is_absent(&self, iri: Term, membership: bool) -> bool {
        if mutation::is("view:absent-never") {
            return false;
        }
        let vocabulary = &self.theory.vocabulary;
        match self.theory.regime {
            Regime::Rdfs => !self.contains(&[iri, vocabulary.get(V::Type), vocabulary.get(V::Resource)]),
            Regime::Rdf => membership && !self.contains(&[iri, vocabulary.get(V::Type), vocabulary.get(V::Property)]),
            Regime::Simple | Regime::RhoDf => false,
        }
    }

    /// Triplets dont le sujet est une IRI écrite dans le motif et absente du graphe.
    ///
    /// `visit` reçoit le prédicat et l'objet de chaque triplet ; l'objet vaut `None`
    /// quand il est l'IRI absente elle-même (cas [`AbsentObject::Same`]).
    ///
    /// Ce que le régime entraîne d'un terme absent, il l'entraîne du témoin de même
    /// nature, et réciproquement ; et un terme absent ne figure dans un triplet déduit
    /// qu'en sujet. Les seules solutions sont donc celles du témoin, privées de celles
    /// qui lieraient une position libre à un témoin.
    pub fn scan_absent_subject(
        &self,
        membership: bool,
        p: Term,
        object: AbsentObject,
        visit: &mut dyn FnMut(Term, Option<Term>) -> bool,
    ) -> bool {
        let witnesses = &self.theory.witnesses;
        let membership = membership && !mutation::is("view:absent-membership-as-resource");
        let Some(witness) = (if membership { witnesses.membership } else { witnesses.resource }) else { return true };
        let o = match object {
            AbsentObject::Free => 0,
            AbsentObject::Same => witness,
            AbsentObject::Term(term) => term,
        };
        self.derived.iter().all(|layer| {
            layer.scan(witness, p, o, &mut |[_, fp, fo]| {
                let free_object = o == 0 && !mutation::is("view:absent-binds-witness");
                let admissible = self.terms.kind(fp) == Kind::Iri && !self.is_witness(fp) && (!free_object || !self.is_witness(fo));
                !admissible || visit(fp, (object != AbsentObject::Same).then_some(fo))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datatype::Recognized;
    use crate::entail::GraphClosure;
    use crate::testing::turtle;

    #[test]
    fn the_view_hides_generalized_triples_and_witnesses() {
        let closure = GraphClosure::new(&turtle("ex:a ex:p \"x\" . ex:a rdf:type ex:C ."), Regime::Rdfs, &Recognized::none());
        let derived: [&dyn Source; 1] = [&closure.derived];
        let view = View { theory: &closure.theory, terms: &closure.table, explicit: &closure.explicit, derived: &derived };
        let mut all = Vec::new();
        view.scan(0, 0, 0, &mut |triple| {
            all.push(triple);
            true
        });
        // Exactement les triplets visibles de la fermeture, chacun une fois.
        let mut sorted = all.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), all.len());
        assert_eq!(all.len(), closure.visible().len());
        assert!(all.iter().all(|triple| !closure.mentions_witness(triple)));
        assert!(all.len() < closure.len());
    }
}
