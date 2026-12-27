//! « Un graphe en entraîne un autre » : fermeture d'un graphe, recherche d'une instance.
//!
//! La procédure est celle de *RDF 1.2 Semantics*, annexe A : S entraîne E quand la
//! fermeture généralisée de S **vers E** contient une instance de E, ou quand S est
//! incohérent. « Vers E » : les `rdf:_n` et les IRI de E reçoivent leurs axiomes, les
//! littéraux de E leurs types, avant le point fixe.

use crate::consistency::{self, Contradiction};
use crate::datatype::Recognized;
use crate::engine::{Saturation, Stats, appearing};
use crate::graph::{Entry, TermTable};
use crate::index::TripleSet;
use crate::regime::{Regime, Theory};
use crate::view::{AbsentObject, View};
use crate::vocab::container_membership_index;
use crate::{Source, Term, Terms, Triple};
use rusted_model as model;
use std::collections::HashMap;

/// Réponse à « S entraîne-t-il E ? ».
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Verdict {
    /// S entraîne E, et S est cohérent.
    Entailed,
    /// S, cohérent, n'entraîne pas E.
    NotEntailed,
    /// S est incohérent : il entraîne tout. Le message désigne la contradiction.
    Inconsistent(String),
}

/// Types reconnus sous un régime : RDF et RDFS reconnaissent toujours les trois types
/// de chaînes ; ρdf n'en reconnaît aucun ; le régime simple reconnaît ceux qu'on lui donne.
pub fn effective_recognized(regime: Regime, recognized: &Recognized) -> Recognized {
    match regime {
        Regime::Simple => recognized.clone(),
        Regime::Rdf | Regime::Rdfs => {
            let base: Vec<_> = Recognized::base().iter().collect();
            recognized.clone().with(&base)
        }
        Regime::RhoDf => Recognized::none(),
    }
}

/// Fermeture d'un graphe sous un régime, hors du magasin.
#[derive(Clone, Debug)]
pub struct GraphClosure {
    pub table: TermTable,
    pub theory: Theory,
    /// Triplets du graphe.
    pub explicit: TripleSet,
    /// Triplets déduits (disjoints des précédents), amorce comprise.
    pub derived: TripleSet,
    /// Contradiction constatée, si le graphe est incohérent.
    pub contradiction: Option<Contradiction>,
    /// Bilan du point fixe.
    pub stats: Stats,
}

/// Position d'un triplet à instancier.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Slot {
    Term(Term),
    /// Nœud anonyme du graphe conclu : une inconnue.
    Unknown(usize),
    /// Terme-triplet contenant des inconnues.
    Triple(Box<[Slot; 3]>),
}

/// Graphe conclu, prêt à être instancié.
struct Goal {
    triples: Vec<[Slot; 3]>,
    unknowns: usize,
    /// Faux si le graphe contient un littéral mal formé : rien ne le satisfait.
    satisfiable: bool,
}

impl GraphClosure {
    /// Ferme `premises` sous le régime, en reconnaissant les types donnés (en plus de
    /// ceux que le régime impose).
    pub fn new(premises: &[model::Triple], regime: Regime, recognized: &Recognized) -> Self {
        Self::towards(premises, regime, recognized, &[]).0
    }

    /// Ferme `premises` vers `conclusion`.
    fn towards(
        premises: &[model::Triple],
        regime: Regime,
        recognized: &Recognized,
        conclusion: &[model::Triple],
    ) -> (Self, Goal) {
        let recognized = effective_recognized(regime, recognized);
        let mut table = TermTable::new(recognized.clone());
        let theory = Theory::new(regime, &recognized, &mut table);
        let explicit = TripleSet::from_triples(table.intern_graph(premises));
        let ill_typed = table.ill_typed().first().copied().filter(|_| !crate::mutation::is("consistency:ill-typed"));

        // Le graphe conclu : ses nœuds anonymes sont des inconnues.
        let mut goal = Goal { triples: Vec::new(), unknowns: 0, satisfiable: true };
        let mut unknowns: HashMap<String, usize> = HashMap::new();
        let mut named: Vec<Term> = Vec::new();
        let mut quoted: Vec<Term> = Vec::new();
        let known_ill_typed = table.ill_typed().len();
        for triple in conclusion {
            let subject = match &triple.subject {
                model::Subject::NamedNode(iri) => model::Term::NamedNode(iri.clone()),
                model::Subject::BlankNode(blank) => model::Term::BlankNode(blank.clone()),
            };
            let predicate = model::Term::NamedNode(triple.predicate.clone());
            let slots = [&subject, &predicate, &triple.object]
                .map(|term| slot(&mut table, term, &mut unknowns, &mut named, &mut quoted));
            goal.triples.push(slots);
        }
        goal.unknowns = unknowns.len();
        goal.satisfiable = table.ill_typed().len() == known_ill_typed;

        // Amorce : axiomes et témoins de la théorie ; axiomes de chaque rdf:_n des deux
        // graphes ; et, pour le graphe conclu, ce que le régime affirme de ses IRI et de
        // ses littéraux bien formés.
        let mut seed = theory.seed.clone();
        for index in 0..table.len() {
            let term = index as Term + 1;
            if let Entry::Iri(iri) = table.entry(term) {
                // Mutation : les rdf:_n de la conclusion seule ne reçoivent pas leurs axiomes.
                let skipped = crate::mutation::is("entail:conclusion-membership")
                    && named.contains(&term)
                    && !explicit.iter().any(|triple| triple.contains(&term));
                if container_membership_index(iri).is_some() && !skipped {
                    seed.extend(theory.membership_axioms(term));
                }
            }
        }
        if regime.has_datatypes() {
            let rdf_type = theory.vocabulary.get(crate::vocab::V::Type);
            for &term in &named {
                match table.entry(term) {
                    Entry::Iri(_) if crate::mutation::is("entail:conclusion-iris") => {}
                    Entry::Value(_) if crate::mutation::is("entail:conclusion-literals") => {}
                    Entry::Iri(_) => seed.extend(theory.iri_axioms(term)),
                    Entry::Value(_) => {
                        table.datatypes(term, &mut |datatype| seed.push([term, rdf_type, datatype]));
                    }
                    _ => {}
                }
            }
        }
        seed.retain(|triple| !explicit.contains(triple));
        let mut derived = TripleSet::from_triples(seed);
        let saturation = Saturation { rules: &theory.rules, terms: &table, fixed: &[&explicit], ordinary: false };
        let mut stats = saturation.run_to_completion(&mut derived);
        // Grdfs14 pour les termes-triplets que la conclusion nomme et que les prémisses
        // ignorent : un tel terme dénote — et c'est alors une proposition — dès que son
        // prédicat est une propriété et que son sujet et son objet sont des ressources.
        // (La norme range d'office dans rdfs:Resource tout terme de la conclusion ; pour
        // un terme-triplet dont le prédicat n'est pas connu comme propriété, ce serait
        // affirmer qu'il dénote, ce que rien n'établit.)
        if regime == Regime::Rdfs && !crate::mutation::is("entail:conclusion-triple-terms") {
            let word = |word: crate::vocab::V| theory.vocabulary.get(word);
            let (ty, proposition) = (word(crate::vocab::V::Type), word(crate::vocab::V::Proposition));
            loop {
                let present = |triple: Triple| explicit.contains(&triple) || derived.contains(&triple);
                let propositions: Vec<Triple> = quoted
                    .iter()
                    .filter_map(|&term| {
                        let [s, p, o] = table.triple(term)?;
                        let denotes = present([p, ty, word(crate::vocab::V::Property)])
                            && present([s, ty, word(crate::vocab::V::Resource)])
                            && present([o, ty, word(crate::vocab::V::Resource)]);
                        (denotes && !present([term, ty, proposition])).then_some([term, ty, proposition])
                    })
                    .collect();
                if derived.insert_all(propositions) == 0 {
                    break;
                }
                let more = saturation.run_to_completion(&mut derived);
                stats.rounds += more.rounds;
                stats.added += more.added;
            }
        }
        let contradiction = ill_typed
            .map(|literal| Contradiction::IllTyped { literal })
            .or_else(|| consistency::check(&theory, &[&explicit, &derived], &table));
        (GraphClosure { table, theory, explicit, derived, contradiction, stats }, goal)
    }

    /// Les deux sources de la fermeture : triplets explicites, triplets déduits.
    pub fn sources(&self) -> [&dyn Source; 2] {
        [&self.explicit, &self.derived]
    }

    /// Vrai si le triplet appartient à la fermeture.
    pub fn contains(&self, triple: &Triple) -> bool {
        self.explicit.contains(triple) || self.derived.contains(triple)
    }

    /// Tous les triplets de la fermeture, explicites puis déduits.
    pub fn triples(&self) -> impl Iterator<Item = Triple> + '_ {
        self.explicit.iter().chain(self.derived.iter())
    }

    /// Nombre de triplets de la fermeture.
    pub fn len(&self) -> usize {
        self.explicit.len() + self.derived.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Vrai si l'un des termes du triplet est un témoin, ou en contient un.
    pub fn mentions_witness(&self, triple: &Triple) -> bool {
        triple.iter().any(|&term| self.table.any_appearing(term, &|inner| self.theory.witnesses.contains(inner)))
    }

    /// Les triplets RDF bien formés de la fermeture qui ne mentionnent aucun témoin :
    /// ce qu'une requête peut voir. Triés.
    pub fn visible(&self) -> Vec<model::Triple> {
        let mut triples: Vec<model::Triple> = self
            .triples()
            .filter(|triple| !self.mentions_witness(triple))
            .filter_map(|[s, p, o]| {
                let subject = self.table.decode(s)?.into_subject()?;
                let model::Term::NamedNode(predicate) = self.table.decode(p)? else { return None };
                Some(model::Triple::new(subject, predicate, self.table.decode(o)?))
            })
            .collect();
        triples.sort();
        triples.dedup();
        triples
    }

    /// La vue de la fermeture : ce qu'une requête y trouve.
    pub fn with_view<R>(&self, work: impl FnOnce(&View<'_>) -> R) -> R {
        let derived: [&dyn Source; 1] = [&self.derived];
        work(&View { theory: &self.theory, terms: &self.table, explicit: &self.explicit, derived: &derived })
    }

    /// Vrai si la vue contient ce triplet, tous ses termes étant écrits dans le motif :
    /// c'est la réponse à `ASK { s p o }`. Une IRI absente du graphe y est admise.
    pub fn holds(&self, triple: &model::Triple) -> bool {
        let Some(predicate) = self.table.find_iri(triple.predicate.as_str()) else { return false };
        let subject = match &triple.subject {
            model::Subject::NamedNode(iri) => model::Term::NamedNode(iri.clone()),
            model::Subject::BlankNode(blank) => model::Term::BlankNode(blank.clone()),
        };
        self.with_view(|view| {
            let known = self.table.find(&subject);
            let absent = match &subject {
                model::Term::NamedNode(iri) => {
                    let membership = container_membership_index(iri.as_str()).is_some();
                    let absent = match known {
                        Some(term) => view.is_absent(term, membership),
                        None => true,
                    };
                    absent.then_some(membership)
                }
                _ => None,
            };
            let mut found = false;
            match absent {
                Some(membership) => {
                    let object = if triple.object == subject {
                        AbsentObject::Same
                    } else {
                        match self.table.find(&triple.object) {
                            Some(term) => AbsentObject::Term(term),
                            None => return false,
                        }
                    };
                    view.scan_absent_subject(membership, predicate, object, &mut |_, _| {
                        found = true;
                        false
                    });
                }
                None => {
                    let (Some(subject), Some(object)) = (known, self.table.find(&triple.object)) else { return false };
                    view.scan(subject, predicate, object, &mut |_| {
                        found = true;
                        false
                    });
                }
            }
            found
        })
    }

    /// Message décrivant la contradiction, si le graphe est incohérent.
    pub fn contradiction_message(&self) -> Option<String> {
        self.contradiction.map(|contradiction| contradiction.message(&|term| self.table.describe(term)))
    }
}

/// Convertit un terme du graphe conclu ; relève dans `named` ses IRI et ses littéraux,
/// dans `quoted` ses termes-triplets sans inconnue.
fn slot(
    table: &mut TermTable,
    term: &model::Term,
    unknowns: &mut HashMap<String, usize>,
    named: &mut Vec<Term>,
    quoted: &mut Vec<Term>,
) -> Slot {
    match term {
        model::Term::BlankNode(blank) => {
            let next = unknowns.len();
            // Mutation : chaque occurrence d'un nœud anonyme devient une inconnue distincte.
            let label = if crate::mutation::is("entail:shared-unknowns") { format!("{}#{next}", blank.as_str()) } else { blank.as_str().to_owned() };
            Slot::Unknown(*unknowns.entry(label).or_insert(next))
        }
        model::Term::NamedNode(iri) => {
            let term = table.iri(iri.as_str());
            named.push(term);
            Slot::Term(term)
        }
        model::Term::Literal(literal) => {
            let term = table.literal(literal);
            named.push(term);
            Slot::Term(term)
        }
        model::Term::Triple(triple) => {
            let subject = match &triple.subject {
                model::Subject::NamedNode(iri) => model::Term::NamedNode(iri.clone()),
                model::Subject::BlankNode(blank) => model::Term::BlankNode(blank.clone()),
            };
            let predicate = model::Term::NamedNode(triple.predicate.clone());
            let parts = [&subject, &predicate, &triple.object].map(|part| slot(table, part, unknowns, named, quoted));
            if let [Slot::Term(s), Slot::Term(p), Slot::Term(o)] = parts {
                // Les termes-triplets intérieurs ont été relevés avant celui-ci.
                let term = table.triple_term([s, p, o]);
                quoted.push(term);
                Slot::Term(term)
            } else {
                Slot::Triple(Box::new(parts))
            }
        }
    }
}

/// Recherche d'une instance du graphe conclu parmi les triplets de la fermeture.
struct Search<'a> {
    closure: &'a GraphClosure,
    goal: &'a [[Slot; 3]],
    assignment: Vec<Term>,
}

impl Search<'_> {
    /// Terme que désigne la position sous l'affectation courante : `Some(0)` s'il reste
    /// des inconnues, `None` si aucun terme de la table ne lui correspond.
    fn resolve(&self, slot: &Slot) -> Option<Term> {
        match slot {
            Slot::Term(term) => Some(*term),
            Slot::Unknown(index) => Some(self.assignment[*index]),
            Slot::Triple(parts) => {
                let [s, p, o] = [self.resolve(&parts[0])?, self.resolve(&parts[1])?, self.resolve(&parts[2])?];
                if s == 0 || p == 0 || o == 0 { Some(0) } else { self.closure.table.find_triple_term([s, p, o]) }
            }
        }
    }

    /// Affecte les inconnues de la position pour qu'elle désigne `value` ; note dans
    /// `trail` les inconnues affectées.
    fn unify(&mut self, slot: &Slot, value: Term, trail: &mut Vec<usize>) -> bool {
        match slot {
            Slot::Term(term) => *term == value,
            Slot::Unknown(index) => {
                if self.assignment[*index] == 0 {
                    self.assignment[*index] = value;
                    trail.push(*index);
                    true
                } else {
                    self.assignment[*index] == value
                }
            }
            Slot::Triple(parts) => match self.closure.table.triple(value) {
                Some(components) => parts.iter().zip(components).all(|(part, inner)| self.unify(part, inner, trail)),
                None => false,
            },
        }
    }

    /// Nombre de positions déjà déterminées d'un triplet.
    fn determined(&self, triple: &[Slot; 3]) -> usize {
        triple.iter().filter(|slot| !matches!(self.resolve(slot), Some(0))).count()
    }

    /// Instancie les triplets restants (désignés par leur rang), le plus contraint d'abord.
    fn solve(&mut self, remaining: &mut Vec<usize>) -> bool {
        let Some(position) = (0..remaining.len()).max_by_key(|&i| self.determined(&self.goal[remaining[i]])) else {
            return true;
        };
        let chosen = remaining.swap_remove(position);
        let triple = &self.goal[chosen];
        let found = 'search: {
            let (Some(s), Some(p), Some(o)) = (self.resolve(&triple[0]), self.resolve(&triple[1]), self.resolve(&triple[2]))
            else {
                break 'search false;
            };
            let mut candidates: Vec<Triple> = Vec::new();
            for source in self.closure.sources() {
                source.scan(s, p, o, &mut |candidate| {
                    candidates.push(candidate);
                    true
                });
            }
            for candidate in candidates {
                let mut trail = Vec::new();
                let matched = triple.iter().zip(candidate).all(|(slot, value)| self.unify(slot, value, &mut trail));
                if matched && self.solve(remaining) {
                    break 'search true;
                }
                for index in trail {
                    self.assignment[index] = 0;
                }
            }
            false
        };
        remaining.push(chosen);
        let last = remaining.len() - 1;
        remaining.swap(position, last);
        found
    }
}

/// Décide si `premises` entraîne `conclusion` sous le régime, en reconnaissant les types
/// de données donnés en plus de ceux que le régime impose. Les nœuds anonymes de
/// `conclusion` sont existentiels ; ceux de `premises` sont propres à `premises`.
pub fn entails(
    premises: &[model::Triple],
    conclusion: &[model::Triple],
    regime: Regime,
    recognized: &Recognized,
) -> Verdict {
    let (closure, goal) = GraphClosure::towards(premises, regime, recognized, conclusion);
    if let Some(message) = closure.contradiction_message() {
        return Verdict::Inconsistent(message);
    }
    if !goal.satisfiable {
        return Verdict::NotEntailed;
    }
    let mut search = Search { closure: &closure, goal: &goal.triples, assignment: vec![0; goal.unknowns] };
    let mut remaining: Vec<usize> = (0..goal.triples.len()).collect();
    if search.solve(&mut remaining) { Verdict::Entailed } else { Verdict::NotEntailed }
}

/// Termes apparaissant dans les triplets d'une source, sans répétition.
pub fn terms_of(terms: &dyn Terms, sources: &[&dyn Source]) -> Vec<Term> {
    let mut found = Vec::new();
    for source in sources {
        source.scan(0, 0, 0, &mut |triple| {
            for term in triple {
                appearing(terms, term, &mut |inner| found.push(inner));
            }
            true
        });
    }
    found.sort_unstable();
    found.dedup();
    found
}

#[cfg(test)]
mod tests;
