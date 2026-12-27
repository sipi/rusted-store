//! Tables des régimes d'inférence : axiomes, règles, témoins.
//!
//! Chaque table est recopiée d'un texte :
//!
//! * `rdf`, `rdfs` : *RDF 1.2 Semantics* (W3C), § 8, § 9 et annexe A — qui reprennent
//!   RDF 1.1 Semantics et y ajoutent `rdf:reifies`, `rdfs:Proposition`,
//!   `rdf:dirLangString` et les termes-triplets ;
//! * `rhodf` : Muñoz, Pérez, Gutierrez, « Simple and Efficient Minimal RDFS », Journal
//!   of Web Semantics, 2009, table 1.
//!
//! Une [`Theory`] est une table instanciée pour une table de termes : c'est une donnée,
//! que le moteur ([`crate::engine`]) applique sans la comprendre.

use crate::datatype::{Datatype, Recognized};
use crate::rule::Atom::{Const, Var};
use crate::rule::{Atom, Pattern, Premise, Rule};
use crate::vocab::{V, Vocabulary};
use crate::{Term, Triple};

/// Régime d'inférence.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Regime {
    /// Aucune inférence : un graphe n'entraîne que ses instances.
    Simple,
    /// Inférence RDF.
    Rdf,
    /// Inférence RDFS.
    Rdfs,
    /// Fragment ρdf de RDFS.
    RhoDf,
}

impl Regime {
    /// Nom du régime dans les options et les messages.
    pub const fn name(self) -> &'static str {
        match self {
            Regime::Simple => "simple",
            Regime::Rdf => "rdf",
            Regime::Rdfs => "rdfs",
            Regime::RhoDf => "rhodf",
        }
    }

    /// Vrai si le régime interprète les types de données (axiomes, témoins, contradictions).
    pub const fn has_datatypes(self) -> bool {
        matches!(self, Regime::Rdf | Regime::Rdfs)
    }
}

/// Fournit les termes dont une théorie a besoin.
pub trait Interner {
    /// Terme de l'IRI.
    fn iri(&mut self, iri: &str) -> Term;

    /// Terme neuf, distinct de tout autre, de nature « nœud anonyme » : un témoin.
    fn witness(&mut self) -> Term;
}

/// Témoins : termes internes qui tiennent la place des ressources dont toute
/// interprétation affirme l'existence et que le graphe ne nomme pas. Ils ne sont
/// jamais rendus.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Witnesses {
    /// Par type reconnu : une valeur quelconque de ce type (règle rdfD1a).
    pub values: Vec<(Datatype, Term)>,
    /// Un `rdf:_n` que le graphe ne mentionne pas.
    pub membership: Option<Term>,
    /// Une IRI que le graphe ne mentionne pas.
    pub resource: Option<Term>,
    /// Un triplet que le graphe ne mentionne pas (règle rdfs14a).
    pub proposition: Option<Term>,
}

impl Witnesses {
    /// Tous les témoins.
    pub fn all(&self) -> impl Iterator<Item = Term> + '_ {
        self.values
            .iter()
            .map(|&(_, witness)| witness)
            .chain(self.membership)
            .chain(self.resource)
            .chain(self.proposition)
    }

    /// Vrai si le terme est un témoin.
    pub fn contains(&self, term: Term) -> bool {
        self.all().any(|witness| witness == term)
    }
}

/// Table d'un régime, instanciée pour une table de termes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theory {
    pub regime: Regime,
    pub vocabulary: Vocabulary,
    /// Types de données reconnus et terme de l'IRI qui nomme chacun.
    pub datatypes: Vec<(Datatype, Term)>,
    pub witnesses: Witnesses,
    pub rules: Vec<Rule>,
    /// Triplets acquis sans prémisse : axiomes (hors `rdf:_n`), amorces des témoins.
    pub seed: Vec<Triple>,
}

fn triple(s: Atom, p: Atom, o: Atom) -> Premise {
    Premise::Triple(Pattern::new(s, p, o))
}

fn rule(name: &'static str, body: Vec<Premise>, head: Vec<Pattern>) -> Rule {
    Rule { name, body, head }
}

/// Triplets axiomatiques RDF, hors `rdf:_n` (*RDF 1.2 Semantics*, § 8).
const RDF_AXIOMS: &[(V, V, V)] = &[
    (V::Type, V::Type, V::Property),
    (V::Subject, V::Type, V::Property),
    (V::Predicate, V::Type, V::Property),
    (V::Object, V::Type, V::Property),
    (V::Reifies, V::Type, V::Property),
    (V::First, V::Type, V::Property),
    (V::Rest, V::Type, V::Property),
    (V::Value, V::Type, V::Property),
    (V::Nil, V::Type, V::List),
];

/// Triplets axiomatiques RDFS, hors `rdf:_n` (*RDF 1.2 Semantics*, § 9).
const RDFS_AXIOMS: &[(V, V, V)] = &[
    (V::Type, V::Domain, V::Resource),
    (V::Reifies, V::Domain, V::Resource),
    (V::Domain, V::Domain, V::Property),
    (V::Range, V::Domain, V::Property),
    (V::SubPropertyOf, V::Domain, V::Property),
    (V::SubClassOf, V::Domain, V::Class),
    (V::Subject, V::Domain, V::Statement),
    (V::Predicate, V::Domain, V::Statement),
    (V::Object, V::Domain, V::Statement),
    (V::Member, V::Domain, V::Resource),
    (V::First, V::Domain, V::List),
    (V::Rest, V::Domain, V::List),
    (V::SeeAlso, V::Domain, V::Resource),
    (V::IsDefinedBy, V::Domain, V::Resource),
    (V::Comment, V::Domain, V::Resource),
    (V::Label, V::Domain, V::Resource),
    (V::Value, V::Domain, V::Resource),
    (V::Type, V::Range, V::Class),
    (V::Reifies, V::Range, V::Proposition),
    (V::Domain, V::Range, V::Class),
    (V::Range, V::Range, V::Class),
    (V::SubPropertyOf, V::Range, V::Property),
    (V::SubClassOf, V::Range, V::Class),
    (V::Subject, V::Range, V::Resource),
    (V::Predicate, V::Range, V::Resource),
    (V::Object, V::Range, V::Resource),
    (V::Member, V::Range, V::Resource),
    (V::First, V::Range, V::Resource),
    (V::Rest, V::Range, V::List),
    (V::SeeAlso, V::Range, V::Resource),
    (V::IsDefinedBy, V::Range, V::Resource),
    (V::Comment, V::Range, V::Literal),
    (V::Label, V::Range, V::Literal),
    (V::Value, V::Range, V::Resource),
    (V::Alt, V::SubClassOf, V::Container),
    (V::Bag, V::SubClassOf, V::Container),
    (V::Seq, V::SubClassOf, V::Container),
    (V::ContainerMembershipProperty, V::SubClassOf, V::Property),
    (V::Proposition, V::SubClassOf, V::Resource),
    (V::IsDefinedBy, V::SubPropertyOf, V::SeeAlso),
    (V::Datatype, V::SubClassOf, V::Class),
];

/// Pour un `rdf:_n` : objets de ses triplets axiomatiques RDF, par prédicat.
const RDF_MEMBERSHIP_AXIOMS: &[(V, V)] = &[(V::Type, V::Property)];

/// Pour un `rdf:_n` : objets de ses triplets axiomatiques RDFS, par prédicat.
const RDFS_MEMBERSHIP_AXIOMS: &[(V, V)] =
    &[(V::Type, V::ContainerMembershipProperty), (V::Domain, V::Resource), (V::Range, V::Resource)];

impl Theory {
    /// Instancie la table du régime pour les types reconnus donnés.
    ///
    /// Sous `simple` et `rhodf`, les types de données n'ont pas de sémantique :
    /// `recognized` ne sert qu'à l'identité des littéraux, qui relève de la table de
    /// termes.
    pub fn new(regime: Regime, recognized: &Recognized, interner: &mut dyn Interner) -> Theory {
        #[allow(unused_mut)]
        let mut theory = Self::unmutated(regime, recognized, interner);
        #[cfg(feature = "mutation")]
        crate::mutation::apply(&mut theory);
        theory
    }

    /// La table telle qu'elle est écrite ; [`Theory::new`] y applique, dans les essais
    /// de mutation seulement, la mutation active.
    #[doc(hidden)]
    pub fn unmutated(regime: Regime, recognized: &Recognized, interner: &mut dyn Interner) -> Theory {
        let vocabulary = Vocabulary::new(|iri| interner.iri(iri));
        let word = |word: V| Const(vocabulary.get(word));
        let (ty, sp, sc, domain, range) =
            (word(V::Type), word(V::SubPropertyOf), word(V::SubClassOf), word(V::Domain), word(V::Range));
        let pattern = Pattern::new;
        let mut rules = Vec::new();
        let mut seed: Vec<Triple> = Vec::new();
        let mut datatypes = Vec::new();
        let mut witnesses = Witnesses::default();
        let axioms = |table: &[(V, V, V)]| -> Vec<Triple> {
            table.iter().map(|&(s, p, o)| [vocabulary.get(s), vocabulary.get(p), vocabulary.get(o)]).collect()
        };

        if regime.has_datatypes() {
            datatypes = recognized.iter().map(|datatype| (datatype, interner.iri(datatype.iri()))).collect();
            seed.extend(axioms(RDF_AXIOMS));
            // GrdfD1 : un littéral d'un type reconnu, où qu'il apparaisse, est de ce type.
            rules.push(rule(
                "GrdfD1",
                vec![
                    triple(Var(0), Var(1), Var(2)),
                    Premise::Appears { within: 2, term: 3 },
                    Premise::Datatype { literal: 3, datatype: 4 },
                ],
                vec![pattern(Var(3), ty, Var(4))],
            ));
            // rdfD2 : le prédicat d'un triplet est une propriété.
            rules.push(rule("rdfD2", vec![triple(Var(0), Var(1), Var(2))], vec![pattern(Var(1), ty, word(V::Property))]));
            // rdfD2, pour un triplet qui apparaît comme terme : IT n'est définie que sur
            // IR × IP × IR, donc le prédicat d'un terme-triplet qui dénote est une propriété.
            rules.push(rule(
                "rdfD2-t",
                vec![
                    triple(Var(0), Var(1), Var(2)),
                    Premise::Appears { within: 2, term: 3 },
                    Premise::TripleTerm { term: 3, s: 4, p: 5, o: 6 },
                ],
                vec![pattern(Var(5), ty, word(V::Property))],
            ));
            // rdfD1a : chaque type reconnu a une valeur.
            for &(datatype, iri) in &datatypes {
                let witness = interner.witness();
                witnesses.values.push((datatype, witness));
                seed.push([witness, vocabulary.get(V::Type), iri]);
            }
            // Une valeur d'un type appartient à tout type reconnu dont l'espace de
            // valeurs contient le sien (condition « ICEXT(I(d)) est l'espace de valeurs
            // de d »). Sans objet pour les trois types de base, deux à deux disjoints.
            for &(narrow, narrow_iri) in &datatypes {
                for &(wide, wide_iri) in &datatypes {
                    if narrow != wide && wide.includes(narrow) {
                        rules.push(rule(
                            "inclusion",
                            vec![triple(Var(0), ty, Const(narrow_iri))],
                            vec![pattern(Var(0), ty, Const(wide_iri))],
                        ));
                    }
                }
            }
            // Un `rdf:_n` que le graphe ne nomme pas.
            let membership = interner.witness();
            witnesses.membership = Some(membership);
            seed.extend(RDF_MEMBERSHIP_AXIOMS.iter().map(|&(p, o)| [membership, vocabulary.get(p), vocabulary.get(o)]));
            if regime == Regime::Rdfs {
                seed.extend(
                    RDFS_MEMBERSHIP_AXIOMS.iter().map(|&(p, o)| [membership, vocabulary.get(p), vocabulary.get(o)]),
                );
            }
        }

        if regime == Regime::Rdfs {
            seed.extend(axioms(RDFS_AXIOMS));
            // rdfs1 : tout type reconnu est un type de données.
            seed.extend(datatypes.iter().map(|&(_, iri)| [iri, vocabulary.get(V::Type), vocabulary.get(V::Datatype)]));
            let resource = word(V::Resource);
            rules.extend([
                rule("rdfs2", vec![triple(Var(0), domain, Var(1)), triple(Var(2), Var(0), Var(3))], vec![pattern(Var(2), ty, Var(1))]),
                rule("rdfs3", vec![triple(Var(0), range, Var(1)), triple(Var(2), Var(0), Var(3))], vec![pattern(Var(3), ty, Var(1))]),
                // rdfs4 : tout terme qui apparaît dans un triplet est une ressource — le
                // sujet, l'objet, et ce qui apparaît dans un objet terme-triplet.
                rule("rdfs4a", vec![triple(Var(0), Var(1), Var(2))], vec![pattern(Var(0), ty, resource)]),
                rule(
                    "rdfs4b",
                    vec![triple(Var(0), Var(1), Var(2)), Premise::Appears { within: 2, term: 3 }],
                    vec![pattern(Var(3), ty, resource)],
                ),
                rule("rdfs5", vec![triple(Var(0), sp, Var(1)), triple(Var(1), sp, Var(2))], vec![pattern(Var(0), sp, Var(2))]),
                rule("rdfs6", vec![triple(Var(0), ty, word(V::Property))], vec![pattern(Var(0), sp, Var(0))]),
                rule("rdfs7", vec![triple(Var(0), sp, Var(1)), triple(Var(2), Var(0), Var(3))], vec![pattern(Var(2), Var(1), Var(3))]),
                rule("rdfs8", vec![triple(Var(0), ty, word(V::Class))], vec![pattern(Var(0), sc, resource)]),
                rule("rdfs9", vec![triple(Var(0), sc, Var(1)), triple(Var(2), ty, Var(0))], vec![pattern(Var(2), ty, Var(1))]),
                rule("rdfs10", vec![triple(Var(0), ty, word(V::Class))], vec![pattern(Var(0), sc, Var(0))]),
                rule("rdfs11", vec![triple(Var(0), sc, Var(1)), triple(Var(1), sc, Var(2))], vec![pattern(Var(0), sc, Var(2))]),
                rule(
                    "rdfs12",
                    vec![triple(Var(0), ty, word(V::ContainerMembershipProperty))],
                    vec![pattern(Var(0), sp, word(V::Member))],
                ),
                rule("rdfs13", vec![triple(Var(0), ty, word(V::Datatype))], vec![pattern(Var(0), sc, word(V::Literal))]),
                // Grdfs14, pour les termes-triplets présents : leurs prémisses (prédicat
                // propriété, sujet et objet ressources) sont acquises par rdfD2-t et rdfs4b.
                rule(
                    "Grdfs14",
                    vec![
                        triple(Var(0), Var(1), Var(2)),
                        Premise::Appears { within: 2, term: 3 },
                        Premise::TripleTerm { term: 3, s: 4, p: 5, o: 6 },
                    ],
                    vec![pattern(Var(3), ty, word(V::Proposition))],
                ),
            ]);
            // Une IRI que le graphe ne nomme pas : une ressource, sans plus.
            let generic = interner.witness();
            witnesses.resource = Some(generic);
            seed.push([generic, vocabulary.get(V::Type), vocabulary.get(V::Resource)]);
            // rdfs14a : il existe une proposition.
            let proposition = interner.witness();
            witnesses.proposition = Some(proposition);
            seed.push([proposition, vocabulary.get(V::Type), vocabulary.get(V::Proposition)]);
        }

        if regime == Regime::RhoDf {
            // Table 1. Un triplet y a une IRI pour prédicat : la seule conclusion dont
            // le prédicat est variable, celle de 2b, porte la garde correspondante.
            rules.extend([
                rule("2a", vec![triple(Var(0), sp, Var(1)), triple(Var(1), sp, Var(2))], vec![pattern(Var(0), sp, Var(2))]),
                rule(
                    "2b",
                    vec![triple(Var(0), sp, Var(1)), Premise::Iri(1), triple(Var(2), Var(0), Var(3))],
                    vec![pattern(Var(2), Var(1), Var(3))],
                ),
                rule("3a", vec![triple(Var(0), sc, Var(1)), triple(Var(1), sc, Var(2))], vec![pattern(Var(0), sc, Var(2))]),
                rule("3b", vec![triple(Var(0), sc, Var(1)), triple(Var(2), ty, Var(0))], vec![pattern(Var(2), ty, Var(1))]),
                rule("4a", vec![triple(Var(0), domain, Var(1)), triple(Var(2), Var(0), Var(3))], vec![pattern(Var(2), ty, Var(1))]),
                rule("4b", vec![triple(Var(0), range, Var(1)), triple(Var(2), Var(0), Var(3))], vec![pattern(Var(3), ty, Var(1))]),
                rule(
                    "5a",
                    vec![triple(Var(0), domain, Var(1)), triple(Var(2), sp, Var(0)), triple(Var(3), Var(2), Var(4))],
                    vec![pattern(Var(3), ty, Var(1))],
                ),
                rule(
                    "5b",
                    vec![triple(Var(0), range, Var(1)), triple(Var(2), sp, Var(0)), triple(Var(3), Var(2), Var(4))],
                    vec![pattern(Var(4), ty, Var(1))],
                ),
                rule("6a", vec![triple(Var(0), Var(1), Var(2))], vec![pattern(Var(1), sp, Var(1))]),
                rule("6b", vec![triple(Var(0), sp, Var(1))], vec![pattern(Var(0), sp, Var(0)), pattern(Var(1), sp, Var(1))]),
                rule("6d-dom", vec![triple(Var(0), domain, Var(1))], vec![pattern(Var(0), sp, Var(0))]),
                rule("6d-range", vec![triple(Var(0), range, Var(1))], vec![pattern(Var(0), sp, Var(0))]),
                rule("7a", vec![triple(Var(0), sc, Var(1))], vec![pattern(Var(0), sc, Var(0)), pattern(Var(1), sc, Var(1))]),
                rule("7b-dom", vec![triple(Var(0), domain, Var(1))], vec![pattern(Var(1), sc, Var(1))]),
                rule("7b-range", vec![triple(Var(0), range, Var(1))], vec![pattern(Var(1), sc, Var(1))]),
                rule("7b-type", vec![triple(Var(0), ty, Var(1))], vec![pattern(Var(1), sc, Var(1))]),
            ]);
            // 6c : chacun des cinq mots est sous-propriété de lui-même.
            let sub_property = vocabulary.get(V::SubPropertyOf);
            seed.extend(V::RHO_DF.iter().map(|&word| [vocabulary.get(word), sub_property, vocabulary.get(word)]));
        }

        debug_assert!(rules.iter().all(|rule| rule.validate().is_ok()));
        Theory { regime, vocabulary, datatypes, witnesses, rules, seed }
    }

    /// Triplets axiomatiques d'une propriété d'appartenance `rdf:_n`.
    pub fn membership_axioms(&self, property: Term) -> Vec<Triple> {
        let instantiate = |table: &[(V, V)]| -> Vec<Triple> {
            table.iter().map(|&(p, o)| [property, self.vocabulary.get(p), self.vocabulary.get(o)]).collect()
        };
        match self.regime {
            Regime::Rdf => instantiate(RDF_MEMBERSHIP_AXIOMS),
            Regime::Rdfs => {
                let mut axioms = instantiate(RDF_MEMBERSHIP_AXIOMS);
                axioms.extend(instantiate(RDFS_MEMBERSHIP_AXIOMS));
                axioms
            }
            Regime::Simple | Regime::RhoDf => Vec::new(),
        }
    }

    /// Ce que le régime affirme de toute IRI, même absente du graphe : sous RDFS, c'est
    /// une ressource (règle rdfs4 appliquée au graphe conclu).
    pub fn iri_axioms(&self, iri: Term) -> Vec<Triple> {
        match self.regime {
            Regime::Rdfs => vec![[iri, self.vocabulary.get(V::Type), self.vocabulary.get(V::Resource)]],
            _ => Vec::new(),
        }
    }

    /// Terme de l'IRI qui nomme un type reconnu.
    pub fn datatype_term(&self, datatype: Datatype) -> Option<Term> {
        self.datatypes.iter().find(|&&(known, _)| known == datatype).map(|&(_, term)| term)
    }

    /// Type reconnu nommé par un terme.
    pub fn datatype_of(&self, term: Term) -> Option<Datatype> {
        self.datatypes.iter().find(|&&(_, known)| known == term).map(|&(datatype, _)| datatype)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Names {
        ids: HashMap<String, Term>,
        next: Term,
    }

    impl Interner for Names {
        fn iri(&mut self, iri: &str) -> Term {
            if let Some(&id) = self.ids.get(iri) {
                return id;
            }
            self.next += 1;
            self.ids.insert(iri.to_owned(), self.next);
            self.next
        }

        fn witness(&mut self) -> Term {
            self.next += 1;
            self.next
        }
    }

    fn theory(regime: Regime, recognized: &Recognized) -> Theory {
        Theory::new(regime, recognized, &mut Names::default())
    }

    #[test]
    fn table_sizes_match_the_specifications() {
        let simple = theory(Regime::Simple, &Recognized::base());
        assert!(simple.rules.is_empty() && simple.seed.is_empty() && simple.datatypes.is_empty());
        assert_eq!(simple.witnesses.all().count(), 0);

        let rdf = theory(Regime::Rdf, &Recognized::base());
        // Neuf axiomes ; trois témoins de types ; l'axiome du témoin des rdf:_n.
        assert_eq!(rdf.seed.len(), 9 + 3 + 1);
        assert_eq!(rdf.rules.iter().map(|rule| rule.name).collect::<Vec<_>>(), ["GrdfD1", "rdfD2", "rdfD2-t"]);
        assert_eq!(rdf.witnesses.all().count(), 4);

        let rdfs = theory(Regime::Rdfs, &Recognized::base());
        // 9 axiomes RDF + 41 axiomes RDFS + 3 types (rdfs1) + 3 témoins de types
        // + 4 axiomes du témoin des rdf:_n + témoin des ressources + témoin des propositions.
        assert_eq!(rdfs.seed.len(), 9 + 41 + 3 + 3 + 4 + 1 + 1);
        let names: Vec<&str> = rdfs.rules.iter().map(|rule| rule.name).collect();
        assert_eq!(
            names,
            [
                "GrdfD1", "rdfD2", "rdfD2-t", "rdfs2", "rdfs3", "rdfs4a", "rdfs4b", "rdfs5", "rdfs6", "rdfs7", "rdfs8",
                "rdfs9", "rdfs10", "rdfs11", "rdfs12", "rdfs13", "Grdfs14"
            ]
        );
        assert_eq!(rdfs.witnesses.all().count(), 6);
        assert_eq!(rdfs.membership_axioms(999).len(), 4);
        assert_eq!(rdf.membership_axioms(999).len(), 1);
        assert_eq!(rdfs.iri_axioms(999).len(), 1);
        assert!(rdf.iri_axioms(999).is_empty());

        let rho = theory(Regime::RhoDf, &Recognized::base());
        assert_eq!(rho.seed.len(), 5);
        assert_eq!(rho.rules.len(), 16);
        assert_eq!(rho.witnesses.all().count(), 0);
        assert!(rho.membership_axioms(999).is_empty());

        for theory in [&rdf, &rdfs, &rho] {
            for rule in &theory.rules {
                assert_eq!(rule.validate(), Ok(()), "{}", rule.name);
            }
            // Aucune répétition dans l'amorce.
            let mut seed = theory.seed.clone();
            seed.sort_unstable();
            seed.dedup();
            assert_eq!(seed.len(), theory.seed.len());
        }
    }

    #[test]
    fn inclusion_rules_follow_the_recognized_datatypes() {
        let base = theory(Regime::Rdfs, &Recognized::base());
        assert!(base.rules.iter().all(|rule| rule.name != "inclusion"));
        let numeric = theory(Regime::Rdfs, &Recognized::base().with(&[Datatype::Decimal, Datatype::Integer, Datatype::Int]));
        // int ⊂ integer ⊂ decimal : trois inclusions strictes.
        assert_eq!(numeric.rules.iter().filter(|rule| rule.name == "inclusion").count(), 3);
        assert_eq!(numeric.witnesses.values.len(), 6);
        assert_eq!(numeric.datatype_of(numeric.datatype_term(Datatype::Int).unwrap()), Some(Datatype::Int));
        assert_eq!(numeric.datatype_term(Datatype::Double), None);
    }
}
