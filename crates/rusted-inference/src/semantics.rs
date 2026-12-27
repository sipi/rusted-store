//! Contrôle d'une fermeture par les conditions sémantiques normatives.
//!
//! Une fermeture C se lit comme une interprétation : l'univers est l'ensemble des
//! termes de C, l'extension d'une propriété `p` est l'ensemble des couples `(s, o)`
//! tels que `s p o` ∈ C. Ce module vérifie que cette structure satisfait chaque
//! condition des tableaux « RDF semantic conditions » et « RDFS semantic conditions »
//! de *RDF 1.2 Semantics* (§ 8 et § 9).
//!
//! Si toutes tiennent, C décrit un modèle du graphe qui ne rend vrai que ce que C
//! contient : tout ce que le graphe entraîne est donc dans C. **Ce contrôle est écrit
//! d'après les conditions, sans consulter les règles** ([`crate::regime`]) : une règle
//! oubliée ou mal écrite le fait échouer.

use crate::datatype::Datatype;
use crate::entail::{GraphClosure, terms_of};
use crate::graph::Entry;
use crate::regime::Regime;
use crate::vocab::{V, container_membership_index};
use crate::{Term, Triple};

/// Nombre de violations rapportées au plus par condition.
const REPORTED_PER_CONDITION: usize = 3;

struct Check<'a> {
    closure: &'a GraphClosure,
    violations: Vec<String>,
}

impl Check<'_> {
    fn word(&self, word: V) -> Term {
        self.closure.theory.vocabulary.get(word)
    }

    fn matching(&self, s: Term, p: Term, o: Term) -> Vec<Triple> {
        let mut found = Vec::new();
        for source in self.closure.sources() {
            source.scan(s, p, o, &mut |triple| {
                found.push(triple);
                true
            });
        }
        found
    }

    /// Exige la présence de chaque triplet ; rapporte les premiers absents.
    fn require(&mut self, condition: &str, required: impl IntoIterator<Item = Triple>) {
        let mut missing = 0;
        for triple in required {
            if !self.closure.contains(&triple) {
                missing += 1;
                if missing <= REPORTED_PER_CONDITION {
                    self.violations.push(format!("{condition} : il manque {}", self.closure.table.describe_triple(triple)));
                }
            }
        }
        if missing > REPORTED_PER_CONDITION {
            self.violations.push(format!("{condition} : … et {} autres", missing - REPORTED_PER_CONDITION));
        }
    }
}

/// Vérifie les conditions sémantiques du régime sur la fermeture ; renvoie la liste des
/// violations, vide si la fermeture décrit bien une interprétation du régime.
///
/// Sans objet pour les régimes `simple` et `rhodf` (aucune condition) et pour une
/// fermeture incohérente (aucune interprétation n'existe) : la liste est alors vide.
pub fn violations(closure: &GraphClosure) -> Vec<String> {
    let regime = closure.theory.regime;
    if !regime.has_datatypes() || closure.contradiction.is_some() {
        return Vec::new();
    }
    let mut check = Check { closure, violations: Vec::new() };
    let table = &closure.table;
    let all = check.matching(0, 0, 0);
    let universe = terms_of(table, &closure.sources());
    let (ty, property) = (check.word(V::Type), check.word(V::Property));

    // ----- Conditions RDF (§ 8) --------------------------------------------------------
    // « x is in IP if and only if <x, I(rdf:Property)> is in IEXT(I(rdf:type)) » : un
    // triplet n'est vrai que si son prédicat est dans IP.
    check.require("prédicat d'un triplet dans IP", all.iter().map(|&[_, p, _]| [p, ty, property]));
    // IT est définie sur IR × IP × IR : le prédicat d'un terme-triplet qui dénote est dans IP.
    let triple_terms: Vec<(Term, Triple)> =
        universe.iter().filter_map(|&term| crate::Terms::triple(table, term).map(|parts| (term, parts))).collect();
    check.require("prédicat d'un terme-triplet dans IP", triple_terms.iter().map(|&(_, [_, p, _])| [p, ty, property]));
    // « For every IRI aaa in D, <x, I(aaa)> is in IEXT(I(rdf:type)) if and only if x is
    // in the value space of I(aaa) ».
    let datatypes = closure.theory.datatypes.clone();
    for &term in &universe {
        let typed: Vec<Datatype> =
            datatypes.iter().filter(|&&(_, iri)| closure.contains(&[term, ty, iri])).map(|&(datatype, _)| datatype).collect();
        match table.value(term) {
            Some(value) => {
                let expected: Vec<Datatype> = datatypes.iter().map(|&(datatype, _)| datatype).filter(|d| d.contains(value)).collect();
                if typed != expected {
                    check.violations.push(format!(
                        "types d'une valeur : {} est rangé dans {typed:?}, son espace de valeurs est celui de {expected:?}",
                        table.describe(term)
                    ));
                }
            }
            None => {
                // Un terme libre rangé dans des types doit pouvoir désigner une valeur
                // commune à tous ; l'IRI d'un type reconnu désigne ce type, pas une valeur.
                if let Some((a, b)) = typed.iter().flat_map(|&a| typed.iter().map(move |&b| (a, b))).find(|&(a, b)| a.disjoint(b)) {
                    check.violations.push(format!("types disjoints {a:?} et {b:?} pour {}", table.describe(term)));
                }
                if !typed.is_empty() && datatypes.iter().any(|&(_, iri)| iri == term) {
                    check.violations.push(format!("le type de données {} est rangé parmi des valeurs", table.describe(term)));
                }
            }
        }
    }
    // Chaque type reconnu a une valeur (rdfD1a) : son témoin.
    check.require(
        "valeur de chaque type reconnu",
        closure.theory.witnesses.values.iter().filter_map(|&(datatype, witness)| {
            closure.theory.datatype_term(datatype).map(|iri| [witness, ty, iri])
        }),
    );
    // Triplets axiomatiques RDF des rdf:_n : ceux du graphe, et le témoin des autres.
    let membership: Vec<Term> = universe
        .iter()
        .copied()
        .filter(|&term| matches!(table.entry(term), Entry::Iri(iri) if container_membership_index(iri).is_some()))
        .chain(closure.theory.witnesses.membership)
        .collect();
    check.require("axiome RDF des rdf:_n", membership.iter().map(|&term| [term, ty, property]));

    if regime == Regime::Rdfs {
        let (resource, class) = (check.word(V::Resource), check.word(V::Class));
        let (sp, sc) = (check.word(V::SubPropertyOf), check.word(V::SubClassOf));
        // ----- Conditions RDFS (§ 9) ---------------------------------------------------
        // « ICEXT(I(rdfs:Resource)) = IR ».
        check.require("ICEXT(rdfs:Resource) = IR", universe.iter().map(|&term| [term, ty, resource]));
        // « for every IRI aaa in D, I(aaa) is in ICEXT(I(rdfs:Datatype)) ».
        let datatype_class = check.word(V::Datatype);
        check.require("types reconnus dans rdfs:Datatype", datatypes.iter().map(|&(_, iri)| [iri, ty, datatype_class]));
        // « If <x,y> is in IEXT(I(rdfs:domain)) and <u,v> is in IEXT(x) then u is in ICEXT(y) ».
        let domains = check.matching(0, check.word(V::Domain), 0);
        let required: Vec<Triple> =
            domains.iter().flat_map(|&[x, _, y]| check.matching(0, x, 0).into_iter().map(move |[u, _, _]| [u, ty, y])).collect();
        check.require("rdfs:domain", required);
        // « If <x,y> is in IEXT(I(rdfs:range)) and <u,v> is in IEXT(x) then v is in ICEXT(y) ».
        let ranges = check.matching(0, check.word(V::Range), 0);
        let required: Vec<Triple> =
            ranges.iter().flat_map(|&[x, _, y]| check.matching(0, x, 0).into_iter().map(move |[_, _, v]| [v, ty, y])).collect();
        check.require("rdfs:range", required);
        // « IEXT(I(rdfs:subPropertyOf)) is transitive and reflexive on IP ».
        let sub_properties = check.matching(0, sp, 0);
        let required: Vec<Triple> = sub_properties
            .iter()
            .flat_map(|&[x, _, y]| check.matching(y, sp, 0).into_iter().map(move |[_, _, z]| [x, sp, z]))
            .collect();
        check.require("rdfs:subPropertyOf transitive", required);
        let properties = check.matching(0, ty, property);
        check.require("rdfs:subPropertyOf réflexive sur IP", properties.iter().map(|&[x, _, _]| [x, sp, x]));
        // « If <x,y> is in IEXT(I(rdfs:subPropertyOf)) then x and y are in IP and IEXT(x)
        // is a subset of IEXT(y) ».
        check.require(
            "rdfs:subPropertyOf entre propriétés",
            sub_properties.iter().flat_map(|&[x, _, y]| [[x, ty, property], [y, ty, property]]),
        );
        let required: Vec<Triple> = sub_properties
            .iter()
            .flat_map(|&[x, _, y]| check.matching(0, x, 0).into_iter().map(move |[u, _, v]| [u, y, v]))
            .collect();
        check.require("rdfs:subPropertyOf : inclusion des extensions", required);
        // « If x is in IC then <x, I(rdfs:Resource)> is in IEXT(I(rdfs:subClassOf)) ».
        let classes = check.matching(0, ty, class);
        check.require("toute classe sous rdfs:Resource", classes.iter().map(|&[x, _, _]| [x, sc, resource]));
        // « IEXT(I(rdfs:subClassOf)) is transitive and reflexive on IC ».
        let sub_classes = check.matching(0, sc, 0);
        let required: Vec<Triple> =
            sub_classes.iter().flat_map(|&[x, _, y]| check.matching(y, sc, 0).into_iter().map(move |[_, _, z]| [x, sc, z])).collect();
        check.require("rdfs:subClassOf transitive", required);
        check.require("rdfs:subClassOf réflexive sur IC", classes.iter().map(|&[x, _, _]| [x, sc, x]));
        // « If <x,y> is in IEXT(I(rdfs:subClassOf)) then x and y are in IC and ICEXT(x) is
        // a subset of ICEXT(y) ».
        check.require("rdfs:subClassOf entre classes", sub_classes.iter().flat_map(|&[x, _, y]| [[x, ty, class], [y, ty, class]]));
        let required: Vec<Triple> =
            sub_classes.iter().flat_map(|&[x, _, y]| check.matching(0, ty, x).into_iter().map(move |[u, _, _]| [u, ty, y])).collect();
        check.require("rdfs:subClassOf : inclusion des extensions", required);
        // « If x is in ICEXT(I(rdfs:ContainerMembershipProperty)) then: <x, I(rdfs:member)>
        // is in IEXT(I(rdfs:subPropertyOf)) ».
        let member = check.word(V::Member);
        let container_properties = check.matching(0, ty, check.word(V::ContainerMembershipProperty));
        check.require("propriétés d'appartenance sous rdfs:member", container_properties.iter().map(|&[x, _, _]| [x, sp, member]));
        // « If x is in ICEXT(I(rdfs:Datatype)) then <x, I(rdfs:Literal)> is in
        // IEXT(I(rdfs:subClassOf)) ».
        let literal = check.word(V::Literal);
        let datatype_members = check.matching(0, ty, datatype_class);
        check.require("types de données sous rdfs:Literal", datatype_members.iter().map(|&[x, _, _]| [x, sc, literal]));
        // « If exist x,y,z such that IT(x,z,y)=r then <r, I(rdfs:Proposition)> is in
        // IEXT(I(rdf:type)) » ; et il existe une proposition (rdfs14a).
        let proposition = check.word(V::Proposition);
        check.require(
            "termes-triplets dans rdfs:Proposition",
            triple_terms.iter().map(|&(term, _)| term).chain(closure.theory.witnesses.proposition).map(|term| [term, ty, proposition]),
        );
        // Triplets axiomatiques RDFS des rdf:_n.
        let container_class = check.word(V::ContainerMembershipProperty);
        let (domain, range) = (check.word(V::Domain), check.word(V::Range));
        check.require(
            "axiomes RDFS des rdf:_n",
            membership.iter().flat_map(|&term| [[term, ty, container_class], [term, domain, resource], [term, range, resource]]),
        );
    }
    check.violations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;
    use crate::datatype::Recognized;
    use crate::engine::Saturation;
    use crate::index::TripleSet;
    use crate::testing::turtle;

    fn closure(regime: Regime, recognized: &[Datatype], graph: &str) -> GraphClosure {
        GraphClosure::new(&turtle(graph), regime, &Recognized::of(recognized))
    }

    const SAMPLE: &str = "ex:A rdfs:subClassOf ex:B . ex:B rdfs:subClassOf ex:C . ex:p rdfs:subPropertyOf ex:q .
        ex:q rdfs:subPropertyOf ex:q2 . ex:q rdfs:domain ex:A .
        ex:q rdfs:range ex:D . ex:x ex:p ex:y . ex:x ex:r \"texte\" , \"chat\"@fr , \"1\"^^xsd:integer .
        ex:s rdf:_3 ex:x . ex:x ex:says <<( ex:x ex:t <<( ex:y ex:u \"deux\" )>> )>> . ex:x rdf:reifies ex:z .
        ex:seul ex:simple ex:chose .";

    #[test]
    fn closures_satisfy_the_semantic_conditions() {
        for regime in [Regime::Rdf, Regime::Rdfs] {
            for graph in ["", "ex:a ex:p ex:b .", SAMPLE] {
                let closure = closure(regime, &[], graph);
                assert_eq!(closure.contradiction, None);
                assert_eq!(violations(&closure), Vec::<String>::new(), "{regime:?} : {graph}");
            }
            let numeric = closure(regime, &[Datatype::Integer, Datatype::Decimal, Datatype::Int, Datatype::Double], SAMPLE);
            assert_eq!(violations(&numeric), Vec::<String>::new(), "{regime:?}, types numériques");
        }
        // Sans objet pour ρdf et le régime simple.
        assert!(violations(&closure(Regime::RhoDf, &[], SAMPLE)).is_empty());
        assert!(violations(&closure(Regime::Simple, &[], SAMPLE)).is_empty());
    }

    /// Le contrôle voit ce qui manque : on retire une règle, il le dit.
    #[test]
    fn a_missing_rule_is_reported() {
        let complete = closure(Regime::Rdfs, &[], SAMPLE);
        let mut reported = Vec::new();
        for removed in 0..complete.theory.rules.len() {
            let mut theory = complete.theory.clone();
            let name = theory.rules.remove(removed).name;
            let mut seed = theory.seed.clone();
            for term in terms_of(&complete.table, &[&complete.explicit]) {
                if matches!(complete.table.entry(term), Entry::Iri(iri) if container_membership_index(iri).is_some()) {
                    seed.extend(theory.membership_axioms(term));
                }
            }
            seed.retain(|triple| !complete.explicit.contains(triple));
            let mut derived = TripleSet::from_triples(seed);
            Saturation { rules: &theory.rules, terms: &complete.table, fixed: &[&complete.explicit], ordinary: false }
                .run_to_completion(&mut derived);
            let mutated = GraphClosure { derived, theory, ..complete.clone() };
            if !violations(&mutated).is_empty() {
                reported.push(name);
            }
        }
        let all: Vec<&str> = complete.theory.rules.iter().map(|rule| rule.name).collect();
        assert_eq!(reported, all, "chaque règle retirée doit être signalée");
    }
}
