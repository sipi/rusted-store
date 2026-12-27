//! Moteur de règles : calcul naïf du plus petit point fixe.
//!
//! Le moteur applique toutes les règles à tout l'ensemble des triplets connus, ajoute
//! les conclusions nouvelles, et recommence tant qu'un tour en a ajouté. C'est la
//! définition même du plus petit ensemble clos par les règles : il n'y a ni ordre
//! d'application à justifier, ni état gardé d'un tour à l'autre. Le prix en est le
//! temps — chaque tour refait le travail des précédents.
//!
//! Pendant un tour, l'ensemble lu ne change pas : les conclusions sont mises de côté et
//! ne rejoignent l'ensemble qu'à la fin du tour.

use crate::index::{BYTES_PER_TRIPLE, TripleSet};
use crate::rule::{Atom, MAX_VARIABLES, Pattern, Premise, Rule};
use crate::{Kind, Source, Term, Terms, Triple};

/// Liaisons des variables d'une règle ; `0` : non liée.
type Bindings = [Term; MAX_VARIABLES];

/// Nombre de triplets visités entre deux appels à la fonction de contrôle.
const CONTROL_PERIOD: u64 = 8192;

/// Paramètres d'une saturation.
pub struct Saturation<'a> {
    pub rules: &'a [Rule],
    pub terms: &'a dyn Terms,
    /// Sources en lecture seule : triplets explicites, base du régime…
    pub fixed: &'a [&'a dyn Source],
    /// Vrai pour ne déduire que des triplets RDF ordinaires — sujet IRI ou nœud
    /// anonyme, prédicat IRI — au lieu de triplets généralisés.
    pub ordinary: bool,
}

/// Avancement, transmis à la fonction de contrôle.
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    /// Numéro du tour en cours (à partir de 1).
    pub round: usize,
    /// Triplets déduits acquis.
    pub derived: usize,
    /// Mémoire occupée par les triplets déduits et par les conclusions du tour, en octets.
    pub bytes: usize,
}

/// Bilan d'une saturation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Nombre de tours, le dernier — qui n'ajoute rien — compris.
    pub rounds: usize,
    /// Triplets ajoutés à l'ensemble déduit.
    pub added: usize,
    /// Triplets visités par l'appariement des prémisses.
    pub visited: u64,
    /// Par règle (dans l'ordre de la table) : nombre de conclusions nouvelles proposées,
    /// répétitions comprises.
    pub proposed: Vec<u64>,
}

struct Context<'a> {
    saturation: &'a Saturation<'a>,
    derived: &'a TripleSet,
}

struct Round<'c, E> {
    fresh: Vec<Triple>,
    /// Taille de `fresh` à partir de laquelle il est dédoublonné en cours de tour.
    compact_at: usize,
    visited: u64,
    next_control: u64,
    proposed: u64,
    round: usize,
    control: &'c mut dyn FnMut(&Progress) -> Result<(), E>,
    failure: Option<E>,
}

impl Context<'_> {
    fn contains(&self, triple: &Triple) -> bool {
        self.saturation.fixed.iter().any(|source| source.contains(triple)) || self.derived.contains(triple)
    }

    fn scan(&self, s: Term, p: Term, o: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        if crate::mutation::is("engine:skip-fixed-sources") {
            return self.derived.scan(s, p, o, visit);
        }
        for source in self.saturation.fixed {
            if !source.scan(s, p, o, visit) {
                return false;
            }
        }
        self.derived.scan(s, p, o, visit)
    }

    fn is_ordinary(&self, [s, p, _]: &Triple) -> bool {
        let terms = self.saturation.terms;
        matches!(terms.kind(*s), Kind::Iri | Kind::Blank) && terms.kind(*p) == Kind::Iri
    }
}

/// Lie la variable à la valeur, ou vérifie qu'elle la vaut déjà.
#[inline]
fn unify(bindings: &mut Bindings, variable: u8, value: Term) -> bool {
    let slot = &mut bindings[variable as usize];
    if *slot == 0 {
        *slot = value;
        true
    } else {
        *slot == value
    }
}

#[inline]
fn resolve(atom: Atom, bindings: &Bindings) -> Term {
    match atom {
        Atom::Const(term) => term,
        Atom::Var(variable) => bindings[variable as usize],
    }
}

/// Termes apparaissant dans `term` : lui-même et, s'il est un terme-triplet, ceux qui
/// apparaissent dans ses composants.
pub fn appearing(terms: &dyn Terms, term: Term, visit: &mut dyn FnMut(Term)) {
    let mut pending = vec![term];
    while let Some(current) = pending.pop() {
        visit(current);
        if let Some(components) = terms.triple(current) {
            pending.extend(components);
        }
    }
}

impl<E> Round<'_, E> {
    /// Compte un triplet visité ; faux si le calcul doit s'arrêter.
    fn tick(&mut self, context: &Context<'_>) -> bool {
        self.visited += 1;
        if self.visited < self.next_control {
            return true;
        }
        self.next_control = self.visited + CONTROL_PERIOD;
        self.check(context)
    }

    fn check(&mut self, context: &Context<'_>) -> bool {
        let progress = Progress {
            round: self.round,
            derived: context.derived.len(),
            bytes: context.derived.bytes() + self.fresh.capacity() * std::mem::size_of::<Triple>(),
        };
        match (self.control)(&progress) {
            Ok(()) => true,
            Err(error) => {
                self.failure = Some(error);
                false
            }
        }
    }

    /// Enregistre une conclusion si elle est nouvelle.
    fn conclude(&mut self, context: &Context<'_>, triple: Triple) {
        if self.fresh.last() == Some(&triple) {
            return;
        }
        if context.saturation.ordinary && !context.is_ordinary(&triple) {
            return;
        }
        if context.contains(&triple) {
            return;
        }
        self.proposed += 1;
        self.fresh.push(triple);
        if self.fresh.len() >= self.compact_at {
            self.fresh.sort_unstable();
            self.fresh.dedup();
            if self.fresh.len() > self.compact_at / 2 {
                self.compact_at *= 2;
            }
        }
    }

    /// Apparie les prémisses restantes ; pour chaque appariement complet, déduit la
    /// tête. Renvoie faux si le calcul doit s'arrêter.
    fn solve(&mut self, context: &Context<'_>, body: &[Premise], head: &[Pattern], bindings: &mut Bindings) -> bool {
        let Some((premise, rest)) = body.split_first() else {
            for pattern in head {
                let triple =
                    [resolve(pattern.s, bindings), resolve(pattern.p, bindings), resolve(pattern.o, bindings)];
                self.conclude(context, triple);
            }
            return true;
        };
        let terms = context.saturation.terms;
        match *premise {
            Premise::Triple(pattern) => {
                let (s, p, o) =
                    (resolve(pattern.s, bindings), resolve(pattern.p, bindings), resolve(pattern.o, bindings));
                let saved = *bindings;
                context.scan(s, p, o, &mut |triple| {
                    if !self.tick(context) {
                        return false;
                    }
                    let matched = pattern.atoms().into_iter().zip(triple).all(|(atom, value)| match atom {
                        Atom::Const(_) => true,
                        Atom::Var(variable) => unify(bindings, variable, value),
                    });
                    let proceed = !matched || self.solve(context, rest, head, bindings);
                    *bindings = saved;
                    proceed
                })
            }
            Premise::TripleTerm { term, s, p, o } => {
                let Some(components) = terms.triple(bindings[term as usize]) else { return true };
                let saved = *bindings;
                let matched =
                    [s, p, o].into_iter().zip(components).all(|(variable, value)| unify(bindings, variable, value));
                let proceed = !matched || self.solve(context, rest, head, bindings);
                *bindings = saved;
                proceed
            }
            Premise::Appears { within, term } => {
                let mut found = Vec::new();
                appearing(terms, bindings[within as usize], &mut |inner| found.push(inner));
                let saved = *bindings;
                for inner in found {
                    let proceed = !unify(bindings, term, inner) || self.solve(context, rest, head, bindings);
                    *bindings = saved;
                    if !proceed {
                        return false;
                    }
                }
                true
            }
            Premise::Datatype { literal, datatype } => {
                let mut found = Vec::new();
                terms.datatypes(bindings[literal as usize], &mut |recognized| found.push(recognized));
                let saved = *bindings;
                for recognized in found {
                    let proceed = !unify(bindings, datatype, recognized) || self.solve(context, rest, head, bindings);
                    *bindings = saved;
                    if !proceed {
                        return false;
                    }
                }
                true
            }
            Premise::Iri(variable) => {
                terms.kind(bindings[variable as usize]) != Kind::Iri || self.solve(context, rest, head, bindings)
            }
        }
    }
}

impl Saturation<'_> {
    /// Complète `derived` jusqu'au point fixe : à la sortie, l'union des sources fixes
    /// et de `derived` est close par les règles. `derived` peut contenir une amorce.
    ///
    /// `control` est appelée régulièrement ; une erreur interrompt le calcul et est
    /// rendue telle quelle. `derived` contient alors un résultat partiel.
    pub fn run<E>(
        &self,
        derived: &mut TripleSet,
        control: &mut dyn FnMut(&Progress) -> Result<(), E>,
    ) -> Result<Stats, E> {
        debug_assert!(self.rules.iter().all(|rule| rule.validate().is_ok()), "règle invalide");
        let mut stats = Stats { proposed: vec![0; self.rules.len()], ..Stats::default() };
        loop {
            stats.rounds += 1;
            let context = Context { saturation: self, derived };
            let mut round = Round {
                fresh: Vec::new(),
                compact_at: 1 << 16,
                visited: 0,
                next_control: CONTROL_PERIOD,
                proposed: 0,
                round: stats.rounds,
                control,
                failure: None,
            };
            for (index, rule) in self.rules.iter().enumerate() {
                round.proposed = 0;
                let completed = round.solve(&context, &rule.body, &rule.head, &mut [0; MAX_VARIABLES]);
                stats.proposed[index] += round.proposed;
                if !completed {
                    break;
                }
            }
            // Un contrôle par tour au moins : les petits calculs y sont soumis aussi.
            if round.failure.is_none() {
                round.check(&context);
            }
            stats.visited += round.visited;
            if let Some(error) = round.failure {
                return Err(error);
            }
            let fresh = round.fresh;
            let added = derived.insert_all(fresh);
            stats.added += added;
            if added == 0 || crate::mutation::is("engine:single-round") {
                return Ok(stats);
            }
        }
    }

    /// Variante de [`Saturation::run`] sans contrôle : le calcul va à son terme.
    pub fn run_to_completion(&self, derived: &mut TripleSet) -> Stats {
        let outcome: Result<Stats, std::convert::Infallible> = self.run(derived, &mut |_| Ok(()));
        match outcome {
            Ok(stats) => stats,
            Err(never) => match never {},
        }
    }
}

/// Mémoire qu'occupent `count` triplets déduits, en octets.
pub const fn derived_bytes(count: usize) -> usize {
    count * BYTES_PER_TRIPLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule::Atom::{Const, Var};

    /// Termes d'essai : 1 à 99 sont des IRI, 100 à 199 des littéraux, 200 et plus des
    /// termes-triplets décrits par la table.
    struct TestTerms {
        triples: Vec<(Term, Triple)>,
    }

    impl Terms for TestTerms {
        fn kind(&self, term: Term) -> Kind {
            match term {
                0..100 => Kind::Iri,
                100..200 => Kind::Literal,
                _ => Kind::Triple,
            }
        }

        fn triple(&self, term: Term) -> Option<Triple> {
            self.triples.iter().find(|(id, _)| *id == term).map(|(_, components)| *components)
        }

        fn datatypes(&self, literal: Term, visit: &mut dyn FnMut(Term)) {
            if self.kind(literal) == Kind::Literal {
                visit(90);
                if literal % 2 == 0 {
                    visit(91);
                }
            }
        }
    }

    const NO_TRIPLE_TERMS: TestTerms = TestTerms { triples: Vec::new() };

    fn triple(s: Atom, p: Atom, o: Atom) -> Premise {
        Premise::Triple(Pattern::new(s, p, o))
    }

    fn saturate(rules: &[Rule], terms: &TestTerms, explicit: &[Triple], ordinary: bool) -> (Vec<Triple>, Stats) {
        let explicit = TripleSet::from_triples(explicit.to_vec());
        let saturation = Saturation { rules, terms, fixed: &[&explicit], ordinary };
        let mut derived = TripleSet::new();
        let stats = saturation.run_to_completion(&mut derived);
        // Les triplets déduits sont disjoints des explicites.
        assert!(derived.iter().all(|t| !explicit.contains(&t)));
        (derived.iter().collect(), stats)
    }

    /// Transitivité de la propriété 5.
    fn transitivity() -> Rule {
        Rule {
            name: "transitivité",
            body: vec![triple(Var(0), Const(5), Var(1)), triple(Var(1), Const(5), Var(2))],
            head: vec![Pattern::new(Var(0), Const(5), Var(2))],
        }
    }

    #[test]
    fn transitive_closure_of_a_chain() {
        let chain: Vec<Triple> = (1..10).map(|i| [i, 5, i + 1]).collect();
        let (derived, stats) = saturate(&[transitivity()], &NO_TRIPLE_TERMS, &chain, false);
        let mut expected = Vec::new();
        for i in 1..=10u64 {
            for j in i + 2..=10 {
                expected.push([i, 5, j]);
            }
        }
        assert_eq!(derived, expected);
        assert_eq!(stats.added, expected.len());
        // Les chemins doublent de longueur à chaque tour : 2, 4, 8, puis 9 ; un dernier
        // tour constate le point fixe.
        assert_eq!(stats.rounds, 5);
    }

    #[test]
    fn a_cycle_terminates() {
        let cycle = [[1, 5, 2], [2, 5, 3], [3, 5, 1]];
        let (derived, _) = saturate(&[transitivity()], &NO_TRIPLE_TERMS, &cycle, false);
        // Tous les couples, moins les trois explicites.
        assert_eq!(derived.len(), 9 - 3);
    }

    #[test]
    fn repeated_variables_and_constants() {
        // (x 5 x) ⟹ (x 6 x) : seules les boucles comptent.
        let rule = Rule {
            name: "boucle",
            body: vec![triple(Var(0), Const(5), Var(0))],
            head: vec![Pattern::new(Var(0), Const(6), Var(0))],
        };
        let (derived, _) = saturate(&[rule], &NO_TRIPLE_TERMS, &[[1, 5, 1], [1, 5, 2], [2, 5, 1], [3, 5, 3]], false);
        assert_eq!(derived, vec![[1, 6, 1], [3, 6, 3]]);
    }

    #[test]
    fn the_seed_takes_part() {
        // L'ensemble déduit peut être amorcé : l'amorce sert de prémisse.
        let explicit = TripleSet::from_triples(vec![[1, 5, 2]]);
        let rules = [transitivity()];
        let saturation = Saturation { rules: &rules, terms: &NO_TRIPLE_TERMS, fixed: &[&explicit], ordinary: false };
        let mut derived = TripleSet::from_triples(vec![[2, 5, 3]]);
        saturation.run_to_completion(&mut derived);
        assert_eq!(derived.iter().collect::<Vec<_>>(), vec![[1, 5, 3], [2, 5, 3]]);
    }

    #[test]
    fn inspections() {
        let terms = TestTerms { triples: vec![(200, [1, 2, 201]), (201, [3, 4, 100])] };
        // Tout terme apparaissant dans l'objet d'un triplet est marqué (prédicat 7).
        let appears = Rule {
            name: "apparaît",
            body: vec![triple(Var(0), Var(1), Var(2)), Premise::Appears { within: 2, term: 3 }],
            head: vec![Pattern::new(Var(3), Const(7), Const(8))],
        };
        // Le prédicat d'un terme-triplet marqué est marqué (prédicat 9).
        let component = Rule {
            name: "composant",
            body: vec![triple(Var(0), Const(7), Const(8)), Premise::TripleTerm { term: 0, s: 1, p: 2, o: 3 }],
            head: vec![Pattern::new(Var(2), Const(9), Const(8))],
        };
        // Un littéral marqué reçoit ses types.
        let datatype = Rule {
            name: "type",
            body: vec![triple(Var(0), Const(7), Const(8)), Premise::Datatype { literal: 0, datatype: 1 }],
            head: vec![Pattern::new(Var(0), Const(10), Var(1))],
        };
        // Garde : seules les IRI marquées sont recopiées (prédicat 11).
        let guard = Rule {
            name: "garde",
            body: vec![triple(Var(0), Const(7), Const(8)), Premise::Iri(0)],
            head: vec![Pattern::new(Var(0), Const(11), Const(8))],
        };
        let (derived, _) = saturate(&[appears, component, datatype, guard], &terms, &[[20, 21, 200]], false);
        let has = |t: Triple| derived.contains(&t);
        // 200 = <<( 1 2 201 )>>, 201 = <<( 3 4 100 )>> : tous leurs composants apparaissent.
        for term in [200, 1, 2, 201, 3, 4, 100, 8] {
            assert!(has([term, 7, 8]), "{term} apparaît");
        }
        assert!(!has([20, 7, 8]) && !has([21, 7, 8]), "ni le sujet ni le prédicat du triplet explicite");
        assert!(has([2, 9, 8]) && has([4, 9, 8]) && !has([1, 9, 8]));
        assert!(has([100, 10, 90]) && has([100, 10, 91]) && !has([1, 10, 90]));
        assert!(has([1, 11, 8]) && !has([100, 11, 8]) && !has([200, 11, 8]));
    }

    #[test]
    fn ordinary_mode_drops_generalized_triples() {
        // (x 5 y) ⟹ (y 5 x) : l'inverse d'un triplet à objet littéral est généralisé.
        let rule = Rule {
            name: "inverse",
            body: vec![triple(Var(0), Const(5), Var(1))],
            head: vec![Pattern::new(Var(1), Const(5), Var(0))],
        };
        let explicit = [[1, 5, 2], [1, 5, 100]];
        let (generalized, _) = saturate(std::slice::from_ref(&rule), &NO_TRIPLE_TERMS, &explicit, false);
        assert_eq!(generalized, vec![[2, 5, 1], [100, 5, 1]]);
        let (ordinary, _) = saturate(&[rule], &NO_TRIPLE_TERMS, &explicit, true);
        assert_eq!(ordinary, vec![[2, 5, 1]]);
    }

    #[test]
    fn control_interrupts_the_computation() {
        let chain: Vec<Triple> = (1..60).map(|i| [i, 5, i + 1]).collect();
        let explicit = TripleSet::from_triples(chain);
        let rules = [transitivity()];
        let saturation = Saturation { rules: &rules, terms: &NO_TRIPLE_TERMS, fixed: &[&explicit], ordinary: false };
        let mut derived = TripleSet::new();
        let mut calls = 0;
        let outcome = saturation.run(&mut derived, &mut |progress| {
            calls += 1;
            if progress.round >= 3 { Err("assez") } else { Ok(()) }
        });
        assert_eq!(outcome, Err("assez"));
        assert!(calls >= 3);
        // Le résultat partiel ne contient que des conséquences.
        let mut complete = TripleSet::new();
        saturation.run_to_completion(&mut complete);
        assert!(derived.len() < complete.len());
        assert!(derived.iter().all(|t| complete.contains(&t)));
    }

    #[test]
    fn the_result_does_not_depend_on_rule_order() {
        let copy = Rule {
            name: "copie",
            body: vec![triple(Var(0), Const(5), Var(1))],
            head: vec![Pattern::new(Var(0), Const(6), Var(1))],
        };
        let back = Rule {
            name: "retour",
            body: vec![triple(Var(0), Const(6), Var(1)), triple(Var(1), Const(6), Var(2))],
            head: vec![Pattern::new(Var(2), Const(5), Var(0))],
        };
        let explicit = [[1, 5, 2], [2, 5, 3], [3, 5, 4]];
        let forward = saturate(&[transitivity(), copy.clone(), back.clone()], &NO_TRIPLE_TERMS, &explicit, false).0;
        let reversed = saturate(&[back, copy, transitivity()], &NO_TRIPLE_TERMS, &explicit, false).0;
        assert_eq!(forward, reversed);
        assert!(!forward.is_empty());
    }
}
