//! Table de termes autonome : termes de `rusted-model` ↔ entiers du moteur.
//!
//! Elle sert hors du magasin — test d'entraînement entre deux graphes, vérifications —
//! et fixe **l'identité des termes** : deux littéraux de types reconnus qui désignent
//! la même valeur y sont un seul terme.

use crate::datatype::{Datatype, Interpretation, Recognized, Value, interpret};
use crate::regime::Interner;
use crate::{Kind, Term, Terms, Triple};
use rusted_model as model;
use std::collections::HashMap;

/// Ce qu'un terme de la table représente.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Entry {
    Iri(Box<str>),
    /// Nœud anonyme, désigné par son étiquette.
    Blank(Box<str>),
    /// Valeur d'un littéral d'un type reconnu.
    Value(Value),
    /// Littéral pris comme un nom : type non reconnu, ou forme lexicale invalide.
    Literal(model::Literal),
    /// Terme-triplet (généralisé).
    Triple(Triple),
    /// Témoin : terme interne à une théorie.
    Witness(u32),
}

/// Table de termes.
#[derive(Clone, Debug)]
pub struct TermTable {
    recognized: Recognized,
    entries: Vec<Entry>,
    index: HashMap<Entry, Term>,
    ill_typed: Vec<Term>,
    witnesses: u32,
}

impl TermTable {
    /// Table vide, pour les types de données reconnus donnés.
    pub fn new(recognized: Recognized) -> Self {
        TermTable { recognized, entries: Vec::new(), index: HashMap::new(), ill_typed: Vec::new(), witnesses: 0 }
    }

    /// Types de données reconnus.
    pub fn recognized(&self) -> &Recognized {
        &self.recognized
    }

    fn intern(&mut self, entry: Entry) -> Term {
        if let Some(&term) = self.index.get(&entry) {
            return term;
        }
        self.entries.push(entry.clone());
        let term = self.entries.len() as Term;
        self.index.insert(entry, term);
        term
    }

    /// Nombre de termes.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Ce que représente le terme.
    pub fn entry(&self, term: Term) -> &Entry {
        &self.entries[term as usize - 1]
    }

    /// Terme de l'IRI.
    pub fn iri(&mut self, iri: &str) -> Term {
        self.intern(Entry::Iri(iri.into()))
    }

    /// Terme de l'IRI, s'il existe déjà.
    pub fn find_iri(&self, iri: &str) -> Option<Term> {
        self.index.get(&Entry::Iri(iri.into())).copied()
    }

    /// Terme du nœud anonyme d'étiquette donnée.
    pub fn blank(&mut self, label: &str) -> Term {
        self.intern(Entry::Blank(label.into()))
    }

    /// Terme du littéral : sa valeur si son type est reconnu, lui-même sinon. Un
    /// littéral mal formé est gardé comme un nom et signalé par [`TermTable::ill_typed`].
    pub fn literal(&mut self, literal: &model::Literal) -> Term {
        match interpret(literal, &self.recognized) {
            Interpretation::Value(value) => self.intern(Entry::Value(value)),
            Interpretation::Opaque => self.intern(Entry::Literal(literal.clone())),
            Interpretation::IllTyped => {
                let term = self.intern(Entry::Literal(literal.clone()));
                if !self.ill_typed.contains(&term) {
                    self.ill_typed.push(term);
                }
                term
            }
        }
    }

    /// Terme du terme-triplet de composants donnés.
    pub fn triple_term(&mut self, components: Triple) -> Term {
        self.intern(Entry::Triple(components))
    }

    /// Terme-triplet de composants donnés, s'il existe déjà.
    pub fn find_triple_term(&self, components: Triple) -> Option<Term> {
        self.index.get(&Entry::Triple(components)).copied()
    }

    /// Terme d'un terme RDF ; les nœuds anonymes sont désignés par leur étiquette.
    pub fn intern_term(&mut self, term: &model::Term) -> Term {
        match term {
            model::Term::NamedNode(iri) => self.iri(iri.as_str()),
            model::Term::BlankNode(blank) => self.blank(blank.as_str()),
            model::Term::Literal(literal) => self.literal(literal),
            model::Term::Triple(triple) => {
                let components = self.intern_triple(triple);
                self.triple_term(components)
            }
        }
    }

    /// Terme d'un terme RDF, s'il figure déjà dans la table.
    pub fn find(&self, term: &model::Term) -> Option<Term> {
        let entry = match term {
            model::Term::NamedNode(iri) => Entry::Iri(iri.as_str().into()),
            model::Term::BlankNode(blank) => Entry::Blank(blank.as_str().into()),
            model::Term::Literal(literal) => match interpret(literal, &self.recognized) {
                Interpretation::Value(value) => Entry::Value(value),
                Interpretation::Opaque | Interpretation::IllTyped => Entry::Literal(literal.clone()),
            },
            model::Term::Triple(triple) => {
                let subject = match &triple.subject {
                    model::Subject::NamedNode(iri) => model::Term::NamedNode(iri.clone()),
                    model::Subject::BlankNode(blank) => model::Term::BlankNode(blank.clone()),
                };
                let predicate = self.find_iri(triple.predicate.as_str())?;
                Entry::Triple([self.find(&subject)?, predicate, self.find(&triple.object)?])
            }
        };
        self.index.get(&entry).copied()
    }

    /// Termes des composants d'un triplet RDF.
    pub fn intern_triple(&mut self, triple: &model::Triple) -> Triple {
        let subject = match &triple.subject {
            model::Subject::NamedNode(iri) => self.iri(iri.as_str()),
            model::Subject::BlankNode(blank) => self.blank(blank.as_str()),
        };
        [subject, self.iri(triple.predicate.as_str()), self.intern_term(&triple.object)]
    }

    /// Termes des triplets d'un graphe.
    pub fn intern_graph(&mut self, triples: &[model::Triple]) -> Vec<Triple> {
        triples.iter().map(|triple| self.intern_triple(triple)).collect()
    }

    /// Littéraux mal formés rencontrés : leur présence dans un graphe le rend incohérent.
    pub fn ill_typed(&self) -> &[Term] {
        &self.ill_typed
    }

    /// Valeur du terme, si c'est un littéral bien formé d'un type reconnu.
    pub fn value(&self, term: Term) -> Option<&Value> {
        match self.entry(term) {
            Entry::Value(value) => Some(value),
            _ => None,
        }
    }

    /// Vrai si le terme, ou l'un de ceux qui y apparaissent, vérifie le prédicat.
    pub fn any_appearing(&self, term: Term, test: &dyn Fn(Term) -> bool) -> bool {
        test(term)
            || match self.entry(term) {
                Entry::Triple(components) => components.iter().any(|&inner| self.any_appearing(inner, test)),
                _ => false,
            }
    }

    /// Terme RDF représenté, quand il en existe un : `None` pour un terme-triplet
    /// généralisé. Une valeur est rendue par son littéral canonique, un témoin par un
    /// nœud anonyme.
    pub fn decode(&self, term: Term) -> Option<model::Term> {
        Some(match self.entry(term) {
            Entry::Iri(iri) => model::Term::NamedNode(model::NamedNode::new_unchecked(&**iri)),
            Entry::Blank(label) => model::Term::BlankNode(model::BlankNode::new_unchecked(&**label)),
            Entry::Value(value) => model::Term::Literal(value.canonical_literal()),
            Entry::Literal(literal) => model::Term::Literal(literal.clone()),
            Entry::Witness(number) => {
                model::Term::BlankNode(model::BlankNode::new_unchecked(format!("temoin{number}")))
            }
            Entry::Triple([s, p, o]) => {
                let subject = self.decode(*s)?.into_subject()?;
                let model::Term::NamedNode(predicate) = self.decode(*p)? else { return None };
                model::Term::Triple(Box::new(model::Triple::new(subject, predicate, self.decode(*o)?)))
            }
        })
    }

    /// Écriture lisible du terme, pour les messages ; elle couvre les termes généralisés.
    pub fn describe(&self, term: Term) -> String {
        match self.entry(term) {
            Entry::Triple([s, p, o]) => {
                format!("<<( {} {} {} )>>", self.describe(*s), self.describe(*p), self.describe(*o))
            }
            // Un témoin : il tient lieu des valeurs d'un type que le graphe ne nomme pas.
            Entry::Witness(_) => "toute valeur que le graphe ne nomme pas".to_owned(),
            _ => self.decode(term).map(|term| term.to_string()).unwrap_or_default(),
        }
    }

    /// Écriture lisible d'un triplet.
    pub fn describe_triple(&self, [s, p, o]: Triple) -> String {
        format!("{} {} {} .", self.describe(s), self.describe(p), self.describe(o))
    }
}

impl Terms for TermTable {
    fn kind(&self, term: Term) -> Kind {
        match self.entry(term) {
            Entry::Iri(_) => Kind::Iri,
            Entry::Blank(_) | Entry::Witness(_) => Kind::Blank,
            Entry::Value(_) | Entry::Literal(_) => Kind::Literal,
            Entry::Triple(_) => Kind::Triple,
        }
    }

    fn triple(&self, term: Term) -> Option<Triple> {
        match self.entry(term) {
            Entry::Triple(components) => Some(*components),
            _ => None,
        }
    }

    fn datatypes(&self, literal: Term, visit: &mut dyn FnMut(Term)) {
        if let Entry::Value(value) = self.entry(literal) {
            for datatype in self.recognized.types_of(value) {
                if let Some(iri) = self.find_iri(datatype.iri()) {
                    visit(iri);
                }
            }
        }
    }
}

impl Interner for TermTable {
    fn iri(&mut self, iri: &str) -> Term {
        TermTable::iri(self, iri)
    }

    fn witness(&mut self) -> Term {
        self.witnesses += 1;
        self.intern(Entry::Witness(self.witnesses))
    }
}

/// Appartenance d'un terme à l'espace de valeurs d'un type.
pub trait Values {
    /// `Some(vrai ou faux)` si le terme est un littéral bien formé d'un type reconnu,
    /// selon que sa valeur appartient ou non à l'espace de valeurs de `datatype` ;
    /// `None` pour tout autre terme, dont on ne sait pas ce qu'il désigne.
    fn value_in(&self, term: Term, datatype: Datatype) -> Option<bool>;
}

impl Values for TermTable {
    fn value_in(&self, term: Term, datatype: Datatype) -> Option<bool> {
        self.value(term).map(|value| datatype.contains(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{BlankNode, Literal, NamedNode};

    fn iri(text: &str) -> NamedNode {
        NamedNode::new_unchecked(format!("http://example.org/{text}"))
    }

    fn typed(lexical: &str, datatype: Datatype) -> Literal {
        Literal::new_typed(lexical, NamedNode::new_unchecked(datatype.iri()))
    }

    #[test]
    fn literals_are_identified_by_value_when_recognized() {
        let mut opaque = TermTable::new(Recognized::base());
        assert_ne!(opaque.literal(&typed("010", Datatype::Integer)), opaque.literal(&typed("10", Datatype::Integer)));
        assert_eq!(opaque.literal(&typed("10", Datatype::Integer)), opaque.literal(&typed("10", Datatype::Integer)));
        assert!(opaque.ill_typed().is_empty());

        let mut table = TermTable::new(Recognized::base().with(&[Datatype::Integer, Datatype::Decimal]));
        let ten = table.literal(&typed("10", Datatype::Integer));
        assert_eq!(table.literal(&typed("010", Datatype::Integer)), ten);
        assert_eq!(table.literal(&typed("10.0", Datatype::Decimal)), ten);
        assert_ne!(table.literal(&typed("10", Datatype::Double)), ten, "xsd:double n'est pas reconnu ici");
        assert_eq!(table.kind(ten), Kind::Literal);
        assert_eq!(table.value_in(ten, Datatype::Integer), Some(true));
        assert_eq!(table.value_in(ten, Datatype::String), Some(false));
        // Les types d'une valeur sont ceux dont l'IRI est connue de la table.
        let integer = table.iri(Datatype::Integer.iri());
        let mut found = Vec::new();
        table.datatypes(ten, &mut |datatype| found.push(datatype));
        assert_eq!(found, vec![integer]);
        // Un littéral mal formé est gardé comme un nom, et signalé.
        let bad = table.literal(&typed("dix", Datatype::Integer));
        assert_eq!(table.ill_typed(), &[bad]);
        assert_eq!(table.literal(&typed("dix", Datatype::Integer)), bad);
        assert_eq!(table.ill_typed().len(), 1);
        assert_eq!(table.value_in(bad, Datatype::Integer), None);
        // Une chaîne simple et la même chaîne typée explicitement sont un même terme.
        let plain = table.literal(&Literal::new_simple("a"));
        assert_eq!(table.literal(&typed("a", Datatype::String)), plain);
        assert_eq!(table.describe(ten), "\"10\"^^<http://www.w3.org/2001/XMLSchema#integer>");
    }

    #[test]
    fn triple_terms_and_witnesses() {
        let mut table = TermTable::new(Recognized::base());
        let quoted = model::Triple::new(iri("s"), iri("p"), Literal::new_simple("o"));
        let outer = model::Triple::new(BlankNode::new_unchecked("b"), iri("q"), model::Term::Triple(Box::new(quoted.clone())));
        let [subject, predicate, object] = table.intern_triple(&outer);
        assert_eq!(table.kind(subject), Kind::Blank);
        assert_eq!(table.kind(predicate), Kind::Iri);
        assert_eq!(table.kind(object), Kind::Triple);
        let components = Terms::triple(&table, object).unwrap();
        assert_eq!(table.intern_triple(&quoted), components);
        assert_eq!(table.find_triple_term(components), Some(object));
        assert_eq!(table.decode(object), Some(model::Term::Triple(Box::new(quoted))));
        // Un même terme, un même entier.
        assert_eq!(table.intern_triple(&outer), [subject, predicate, object]);
        let before = table.len();
        let witness = Interner::witness(&mut table);
        let other = Interner::witness(&mut table);
        assert_ne!(witness, other);
        assert_eq!(table.len(), before + 2);
        assert_eq!(table.kind(witness), Kind::Blank);
        // Un terme-triplet généralisé n'a pas d'écriture RDF, mais se décrit.
        let literal = table.literal(&Literal::new_simple("o"));
        let generalized = table.triple_term([literal, predicate, subject]);
        assert_eq!(table.decode(generalized), None);
        assert_eq!(table.describe(generalized), "<<( \"o\" <http://example.org/q> _:b )>>");
        assert!(table.any_appearing(generalized, &|term| term == literal));
        assert!(!table.any_appearing(generalized, &|term| term == witness));
    }
}
