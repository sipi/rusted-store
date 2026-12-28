//! Détection des contradictions d'une fermeture.
//!
//! Un graphe est incohérent quand aucune interprétation ne le satisfait. Avec les types
//! de données, cela arrive de quatre façons (*RDF 1.2 Semantics*, § 7 à § 9) :
//!
//! * un littéral d'un type reconnu a une forme lexicale invalide — constaté à la
//!   lecture du graphe, voir [`Contradiction::IllTyped`] ;
//! * une valeur est rangée dans un type dont l'espace de valeurs ne la contient pas ;
//! * un terme est rangé dans deux types dont les espaces de valeurs sont disjoints ;
//! * un type reconnu est rangé dans un type reconnu : l'IRI d'un type reconnu désigne
//!   ce type de données lui-même, qui n'est ni une chaîne, ni un nombre, ni aucune
//!   autre valeur.
//!
//! Les trois dernières se lisent sur les triplets `x rdf:type d` de la fermeture.

use crate::datatype::Datatype;
use crate::graph::Values;
use crate::regime::Theory;
use crate::vocab::V;
use crate::{Source, Term, Triple};

/// Contradiction constatée.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Contradiction {
    /// Littéral mal formé d'un type reconnu.
    IllTyped { literal: Term },
    /// La valeur `term` est rangée dans `datatype`, dont l'espace ne la contient pas.
    ValueOutside { term: Term, datatype: Datatype },
    /// `term` est rangé dans deux types d'espaces de valeurs disjoints.
    DisjointTypes { term: Term, first: Datatype, second: Datatype },
    /// Le type reconnu `datatype` est rangé parmi les valeurs du type `within`.
    DatatypeAsValue { datatype: Datatype, within: Datatype },
}

impl Contradiction {
    /// Message décrivant la contradiction ; `describe` écrit un terme.
    pub fn message(&self, describe: &dyn Fn(Term) -> String) -> String {
        match *self {
            Contradiction::IllTyped { literal } => {
                format!("le littéral {} n'est pas une forme valide de son type de données", describe(literal))
            }
            Contradiction::ValueOutside { term, datatype } => format!(
                "{} se trouve rangé dans le type <{}>, dont l'espace de valeurs ne le contient pas",
                describe(term),
                datatype.iri()
            ),
            Contradiction::DisjointTypes { term, first, second } => format!(
                "{} se trouve à la fois dans le type <{}> et dans le type <{}>, qui n'ont aucune valeur commune",
                describe(term),
                first.iri(),
                second.iri()
            ),
            Contradiction::DatatypeAsValue { datatype, within } => format!(
                "le type de données <{}> est rangé parmi les valeurs du type <{}>",
                datatype.iri(),
                within.iri()
            ),
        }
    }
}

/// Cherche une contradiction de typage dans la fermeture formée par `sources`.
///
/// La recherche est complète pour les types de base — `xsd:string`, `rdf:langString`,
/// `rdf:dirLangString` —, dont les espaces de valeurs sont infinis et deux à deux
/// disjoints. Elle est correcte, sans être complète, quand d'autres types sont reconnus.
pub fn check(theory: &Theory, sources: &[&dyn Source], values: &dyn Values) -> Option<Contradiction> {
    let rdf_type = theory.vocabulary.get(V::Type);
    let mut found = None;
    for &(within, iri) in &theory.datatypes {
        for &(datatype, member) in &theory.datatypes {
            if crate::mutation::is("consistency:datatype-as-value") {
                continue;
            }
            if sources.iter().any(|source| source.contains(&[member, rdf_type, iri])) {
                return Some(Contradiction::DatatypeAsValue { datatype, within });
            }
        }
    }
    for &(datatype, iri) in &theory.datatypes {
        let disjoint: Vec<(Datatype, Term)> =
            theory.datatypes.iter().copied().filter(|&(other, _)| datatype < other && datatype.disjoint(other)).collect();
        for source in sources {
            source.scan(0, rdf_type, iri, &mut |[term, _, _]| {
                found = match values.value_in(term, datatype) {
                    Some(false) if crate::mutation::is("consistency:value-outside") => None,
                    Some(false) => Some(Contradiction::ValueOutside { term, datatype }),
                    // Une valeur que ce type contient n'est dans aucun type disjoint ;
                    // si elle y était rangée, la boucle de ce type-là le signalerait.
                    Some(true) => None,
                    None if crate::mutation::is("consistency:disjoint-types") => None,
                    None => disjoint
                        .iter()
                        .find(|&&(_, other)| sources.iter().any(|source| source.contains(&[term, rdf_type, other])))
                        .map(|&(second, _)| Contradiction::DisjointTypes { term, first: datatype, second }),
                };
                found.is_none()
            });
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

/// Vrai si l'un des faits `new` entre dans une contradiction de typage de la fermeture
/// formée par `sources`, qui les contient.
///
/// Sert quand une fermeture cohérente vient de gagner des faits : si, privée d'eux, elle
/// n'avait aucune contradiction, [`check`] lui en trouve une si et seulement si cette
/// fonction répond vrai — toute contradiction tient à un ou deux triplets
/// `x rdf:type d`, dont l'un au moins est alors nouveau. Elle n'examine que les faits
/// donnés, au lieu de tous les triplets de typage de la fermeture ; elle ne dit pas
/// quelle est la contradiction, ce que `check` fait.
pub fn involves_contradiction(theory: &Theory, sources: &[&dyn Source], values: &dyn Values, new: &[Triple]) -> bool {
    let rdf_type = theory.vocabulary.get(V::Type);
    new.iter().any(|&[term, predicate, object]| {
        if predicate != rdf_type {
            return false;
        }
        let Some(datatype) = theory.datatype_of(object) else { return false };
        // Un type reconnu rangé parmi les valeurs d'un type reconnu.
        if theory.datatype_of(term).is_some() {
            return true;
        }
        match values.value_in(term, datatype) {
            Some(inside) => !inside,
            // Un terme dont on ne sait pas ce qu'il désigne : il ne peut pas être dans
            // deux types sans valeur commune. L'autre triplet peut être ancien.
            None => theory.datatypes.iter().any(|&(other, iri)| {
                other != datatype && datatype.disjoint(other) && sources.iter().any(|source| source.contains(&[term, rdf_type, iri]))
            }),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datatype::Recognized;
    use crate::graph::TermTable;
    use crate::index::TripleSet;
    use crate::regime::Regime;
    use rusted_model::{Literal, NamedNode};

    fn setup(recognized: Recognized) -> (TermTable, Theory) {
        let mut table = TermTable::new(recognized.clone());
        let theory = Theory::new(Regime::Rdfs, &recognized, &mut table);
        (table, theory)
    }

    #[test]
    fn typing_contradictions() {
        let (mut table, theory) = setup(Recognized::base().with(&[Datatype::Integer, Datatype::Boolean]));
        let ty = theory.vocabulary.get(V::Type);
        let datatype = |datatype: Datatype| theory.datatype_term(datatype).unwrap();
        let a = table.iri("http://example.org/a");
        let text = table.literal(&Literal::new_simple("texte"));
        let ten = table.literal(&Literal::new_typed("10", NamedNode::new_unchecked(Datatype::Integer.iri())));
        let check = |triples: Vec<[Term; 3]>| check(&theory, &[&TripleSet::from_triples(triples)], &table);

        assert_eq!(check(vec![]), None);
        assert_eq!(check(vec![[a, ty, datatype(Datatype::Integer)], [ten, ty, datatype(Datatype::Integer)]]), None);
        // Un terme quelconque dans deux types disjoints.
        assert_eq!(
            check(vec![[a, ty, datatype(Datatype::Integer)], [a, ty, datatype(Datatype::Boolean)]]),
            Some(Contradiction::DisjointTypes { term: a, first: Datatype::Integer, second: Datatype::Boolean })
        );
        // Une valeur dans un type qui ne la contient pas.
        assert_eq!(
            check(vec![[text, ty, datatype(Datatype::String)], [text, ty, datatype(Datatype::Integer)]]),
            Some(Contradiction::ValueOutside { term: text, datatype: Datatype::Integer })
        );
        assert_eq!(
            check(vec![[ten, ty, datatype(Datatype::String)]]),
            Some(Contradiction::ValueOutside { term: ten, datatype: Datatype::String })
        );
        // Un type de données n'est pas une valeur.
        assert_eq!(
            check(vec![[datatype(Datatype::Integer), ty, datatype(Datatype::String)]]),
            Some(Contradiction::DatatypeAsValue { datatype: Datatype::Integer, within: Datatype::String })
        );
        assert_eq!(
            check(vec![[datatype(Datatype::String), ty, datatype(Datatype::String)]]),
            Some(Contradiction::DatatypeAsValue { datatype: Datatype::String, within: Datatype::String })
        );
        // Le message nomme le terme et les types.
        let message = Contradiction::DisjointTypes { term: a, first: Datatype::Integer, second: Datatype::Boolean }
            .message(&|term| table.describe(term));
        assert!(message.contains("<http://example.org/a>") && message.contains("XMLSchema#boolean"), "{message}");
    }

    /// Sur une fermeture cohérente qui gagne des faits, l'examen des seuls faits
    /// nouveaux conclut comme l'examen de tout.
    #[test]
    fn new_facts_alone_tell_whether_a_closure_became_inconsistent() {
        let (mut table, theory) = setup(Recognized::base().with(&[Datatype::Integer, Datatype::Boolean]));
        let ty = theory.vocabulary.get(V::Type);
        let datatype = |datatype: Datatype| theory.datatype_term(datatype).unwrap();
        let terms = [
            table.iri("http://example.org/a"),
            table.iri("http://example.org/b"),
            table.literal(&Literal::new_simple("texte")),
            table.literal(&Literal::new_typed("10", NamedNode::new_unchecked(Datatype::Integer.iri()))),
            datatype(Datatype::Integer),
            datatype(Datatype::String),
        ];
        let objects = [
            datatype(Datatype::Integer),
            datatype(Datatype::Boolean),
            datatype(Datatype::String),
            datatype(Datatype::LangString),
            table.iri("http://example.org/C"),
        ];
        let predicates = [ty, table.iri("http://example.org/p")];
        let mut random = crate::testing::Random::new(2026);
        let (mut consistent, mut broken) = (0, 0);
        for _ in 0..4000 {
            let mut triple = || [*random.pick(&terms), *random.pick(&predicates), *random.pick(&objects)];
            let old: Vec<Triple> = (0..3).map(|_| triple()).collect();
            let new: Vec<Triple> = (0..2).map(|_| triple()).collect();
            let old = TripleSet::from_triples(old);
            if check(&theory, &[&old], &table).is_some() {
                continue;
            }
            let added = TripleSet::from_triples(new.clone());
            let sources: [&dyn Source; 2] = [&old, &added];
            let expected = check(&theory, &sources, &table).is_some();
            assert_eq!(involves_contradiction(&theory, &sources, &table, &new), expected, "{old:?} + {new:?}");
            // Les faits anciens, eux, n'entrent dans aucune contradiction entre eux.
            assert!(!involves_contradiction(&theory, &[&old], &table, &old.iter().collect::<Vec<_>>()));
            if expected {
                broken += 1;
            } else {
                consistent += 1;
            }
        }
        assert!(consistent > 500 && broken > 500, "{consistent} cohérentes, {broken} incohérentes");
    }

    #[test]
    fn the_contradiction_may_span_several_sources() {
        let (mut table, theory) = setup(Recognized::base());
        let ty = theory.vocabulary.get(V::Type);
        let a = table.iri("http://example.org/a");
        let string = theory.datatype_term(Datatype::String).unwrap();
        let lang = theory.datatype_term(Datatype::LangString).unwrap();
        let first = TripleSet::from_triples(vec![[a, ty, string]]);
        let second = TripleSet::from_triples(vec![[a, ty, lang]]);
        assert_eq!(check(&theory, &[&first], &table), None);
        assert_eq!(check(&theory, &[&second], &table), None);
        assert_eq!(
            check(&theory, &[&first, &second], &table),
            Some(Contradiction::DisjointTypes { term: a, first: Datatype::String, second: Datatype::LangString })
        );
    }
}
