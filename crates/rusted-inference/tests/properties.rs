//! Propriétés de l'inférence, vérifiées sur des graphes aléatoires.
//!
//! Les graines sont fixes : un échec se rejoue à l'identique. Le nombre de graphes par
//! propriété se règle par la variable d'environnement `RUSTED_INFERENCE_CASES`.

use rusted_inference::engine::Saturation;
use rusted_inference::entail::{GraphClosure, effective_recognized};
use rusted_inference::graph::{Entry, TermTable};
use rusted_inference::index::{LayeredSet, TripleSet};
use rusted_inference::maintain::{Delta, Derived, Maintenance, Program};
use rusted_inference::semantics::violations;
use rusted_inference::testing::{Profile, Random, random_graph, random_probe};
use rusted_inference::vocab::{RDF_NS, RDFS_NS, container_membership_index};
use rusted_inference::{Recognized, Regime, Source, Theory, Verdict, entails};
use rusted_model::{BlankNode, Subject, Term, Triple};
use std::collections::BTreeSet;

fn cases() -> u64 {
    std::env::var("RUSTED_INFERENCE_CASES").ok().and_then(|text| text.parse().ok()).unwrap_or(300)
}

fn graph(seed: u64, profile: Profile) -> Vec<Triple> {
    let mut random = Random::new(seed);
    let size = 3 + random.below(22);
    random_graph(&mut random, profile, size)
}

fn closure(graph: &[Triple], regime: Regime) -> GraphClosure {
    GraphClosure::new(graph, regime, &Recognized::none())
}

fn visible(graph: &[Triple], regime: Regime) -> BTreeSet<Triple> {
    closure(graph, regime).visible().into_iter().collect()
}

fn show(graph: &[Triple]) -> String {
    graph.iter().map(|triple| format!("{triple}\n")).collect()
}

/// CA-INF-03 : la fermeture, lue comme une interprétation, satisfait les conditions
/// sémantiques normatives. Elle est donc complète.
#[test]
fn closures_are_models() {
    let mut consistent = 0;
    for seed in 0..cases() {
        for profile in [Profile::Free, Profile::Rdf11, Profile::RhoDf] {
            let graph = graph(seed, profile);
            for regime in [Regime::Rdf, Regime::Rdfs] {
                let closure = closure(&graph, regime);
                if closure.contradiction.is_some() {
                    continue;
                }
                consistent += 1;
                let found = violations(&closure);
                assert!(found.is_empty(), "graine {seed}, {profile:?}, {regime:?} :\n{}\n{found:#?}", show(&graph));
            }
        }
    }
    // La plupart des graphes tirés sont cohérents : le contrôle a bien eu lieu.
    assert!(consistent as u64 > 4 * cases(), "{consistent} fermetures contrôlées seulement");
}

/// Les réponses par témoins (ce que fait le moteur de requêtes) sont celles de la
/// procédure de la norme, qui ferme le graphe vers chaque triplet demandé.
#[test]
fn witnesses_agree_with_the_closure_towards_the_conclusion() {
    let (mut entailed, mut absent_entailed) = (0u64, 0u64);
    for seed in 0..cases() {
        let graph = graph(seed, Profile::Free);
        let mut random = Random::new(seed ^ 0xABCD_EF01);
        for regime in [Regime::Rdf, Regime::Rdfs, Regime::RhoDf, Regime::Simple] {
            let closure = closure(&graph, regime);
            if closure.contradiction.is_some() {
                continue;
            }
            for _ in 0..40 {
                let probe = random_probe(&mut random);
                let expected = entails(&graph, std::slice::from_ref(&probe), regime, &Recognized::none()) == Verdict::Entailed;
                let actual = closure.holds(&probe);
                assert_eq!(actual, expected, "graine {seed}, {regime:?}, triplet {probe}\n{}", show(&graph));
                if expected {
                    entailed += 1;
                    if probe.subject.to_string().contains("jamais") || probe.subject.to_string().contains("_7") {
                        absent_entailed += 1;
                    }
                }
            }
        }
    }
    // Le test a bien exercé des triplets entraînés, dont certains sur des termes absents.
    assert!(entailed > cases() && absent_entailed > cases() / 10, "{entailed} entraînés, dont {absent_entailed} sur un terme absent");
}

/// CI-J4 : fermer une fermeture ne l'agrandit pas ; ajouter des triplets n'en retire pas.
#[test]
fn closure_is_idempotent_and_monotone() {
    for seed in 0..cases() {
        let graph = graph(seed, Profile::Free);
        for regime in [Regime::Rdf, Regime::Rdfs, Regime::RhoDf] {
            if closure(&graph, regime).contradiction.is_some() {
                continue;
            }
            let once = visible(&graph, regime);
            let again: Vec<Triple> = once.iter().cloned().collect();
            assert_eq!(visible(&again, regime), once, "idempotence, graine {seed}, {regime:?}\n{}", show(&graph));
            let part = &graph[..graph.len() / 2];
            let smaller = visible(part, regime);
            assert!(smaller.is_subset(&once), "monotonie, graine {seed}, {regime:?}\n{}", show(&graph));
            assert!(graph.iter().all(|triple| once.contains(triple)), "le graphe est dans sa fermeture");
        }
    }
}

/// CI-J3 : la fermeture ne dépend ni de l'ordre des triplets ni du nom des nœuds anonymes
/// (pour l'ordre des règles, voir `closure_ignores_rule_order`).
#[test]
fn closure_ignores_order_and_blank_node_names() {
    fn rename(term: &Term) -> Term {
        match term {
            Term::BlankNode(blank) => Term::BlankNode(BlankNode::new_unchecked(format!("renomme{}", blank.as_str()))),
            Term::Triple(triple) => Term::Triple(Box::new(rename_triple(triple))),
            other => other.clone(),
        }
    }
    fn rename_triple(triple: &Triple) -> Triple {
        let subject = match &triple.subject {
            Subject::BlankNode(blank) => Subject::BlankNode(BlankNode::new_unchecked(format!("renomme{}", blank.as_str()))),
            other => other.clone(),
        };
        Triple::new(subject, triple.predicate.clone(), rename(&triple.object))
    }
    for seed in 0..cases() {
        let graph = graph(seed, Profile::Free);
        let mut shuffled = graph.clone();
        Random::new(seed + 17).shuffle(&mut shuffled);
        shuffled.reverse();
        let renamed: Vec<Triple> = graph.iter().map(rename_triple).collect();
        for regime in [Regime::Rdf, Regime::Rdfs, Regime::RhoDf] {
            let reference = visible(&graph, regime);
            assert_eq!(visible(&shuffled, regime), reference, "ordre, graine {seed}, {regime:?}");
            let expected: BTreeSet<Triple> = reference.iter().map(rename_triple).collect();
            assert_eq!(visible(&renamed, regime), expected, "renommage, graine {seed}, {regime:?}");
        }
    }
}

/// Tout ce que RDF entraîne, RDFS l'entraîne.
#[test]
fn rdf_entailments_are_rdfs_entailments() {
    for seed in 0..cases() {
        let graph = graph(seed, Profile::Free);
        if closure(&graph, Regime::Rdfs).contradiction.is_some() {
            continue;
        }
        let rdf = visible(&graph, Regime::Rdf);
        let rdfs = visible(&graph, Regime::Rdfs);
        assert!(rdf.is_subset(&rdfs), "graine {seed}\n{}", show(&graph));
        assert!(rdf.len() < rdfs.len());
    }
}

fn is_reserved(iri: &str) -> bool {
    iri.starts_with(RDF_NS) || iri.starts_with(RDFS_NS) || iri == "http://www.w3.org/2001/XMLSchema#string"
}

/// Triplets « purs » : sujet et objet hors vocabulaire réservé.
fn pure(triples: BTreeSet<Triple>) -> BTreeSet<Triple> {
    triples
        .into_iter()
        .filter(|triple| {
            let subject_ok = !matches!(&triple.subject, Subject::NamedNode(iri) if is_reserved(iri.as_str()));
            let object_ok = !matches!(&triple.object, Term::NamedNode(iri) if is_reserved(iri.as_str()));
            subject_ok && object_ok
        })
        .collect()
}

/// CA-INF-05 : sur les graphes où le vocabulaire réservé n'apparaît qu'en prédicat, et
/// seulement les cinq mots de ρdf, les deux régimes ont les mêmes triplets purs.
#[test]
fn rho_df_agrees_with_rdfs_on_rho_df_graphs() {
    let mut derived = 0usize;
    for seed in 0..cases() {
        let graph = graph(seed, Profile::RhoDf);
        assert!(closure(&graph, Regime::Rdfs).contradiction.is_none(), "un graphe ρdf est cohérent");
        let rho = pure(visible(&graph, Regime::RhoDf));
        let rdfs = pure(visible(&graph, Regime::Rdfs));
        let only_rho: Vec<&Triple> = rho.difference(&rdfs).collect();
        let only_rdfs: Vec<&Triple> = rdfs.difference(&rho).collect();
        assert!(
            only_rho.is_empty() && only_rdfs.is_empty(),
            "graine {seed}\n{}\nρdf seul : {only_rho:#?}\nRDFS seul : {only_rdfs:#?}",
            show(&graph)
        );
        derived += rho.len() - graph.len();
    }
    assert!(derived as u64 > 5 * cases(), "{derived} triplets déduits seulement : le test n'exerce pas les règles");
}

/// Hors de cette hypothèse, les deux régimes diffèrent : ρdf est strictement plus faible.
#[test]
fn rho_df_is_weaker_than_rdfs_in_general() {
    let mut strictly_weaker = 0;
    for seed in 0..cases() {
        let graph = graph(seed, Profile::Rdf11);
        if closure(&graph, Regime::Rdfs).contradiction.is_some() {
            continue;
        }
        let rho = pure(visible(&graph, Regime::RhoDf));
        let rdfs = pure(visible(&graph, Regime::Rdfs));
        assert!(rho.is_subset(&rdfs), "ρdf est correct pour RDFS, graine {seed}\n{}", show(&graph));
        if rho.len() < rdfs.len() {
            strictly_weaker += 1;
        }
    }
    assert!(strictly_weaker > 0, "aucun graphe ne sépare les deux régimes");
}

/// Triplet du moteur : trois termes d'une table.
type Ids = rusted_inference::Triple;

/// Fermeture d'un graphe qui change, tenue hors du magasin comme le magasin la tient :
/// une table de termes et une théorie fixées une fois, la fermeture du graphe vide à
/// part, et les triplets déduits propres au graphe, maintenus à chaque changement.
struct Maintained {
    table: TermTable,
    theory: Theory,
    program: Program,
    /// Fermeture du graphe vide.
    base: TripleSet,
    explicit: TripleSet,
    derived: LayeredSet,
}

impl Maintained {
    /// Fermeture du graphe vide, pour une table qui connaît déjà les termes de `pool`.
    fn new(regime: Regime, pool: &[Triple]) -> (Self, Vec<Ids>) {
        let recognized = effective_recognized(regime, &Recognized::none());
        let mut table = TermTable::new(recognized.clone());
        let theory = Theory::new(regime, &recognized, &mut table);
        let ids = table.intern_graph(pool);
        let mut base = TripleSet::from_triples(theory.seed.clone());
        Saturation { rules: &theory.rules, terms: &table, fixed: &[], ordinary: false }.run_to_completion(&mut base);
        let program = Program::new(&theory.rules);
        (Maintained { table, theory, program, base, explicit: TripleSet::new(), derived: LayeredSet::new() }, ids)
    }

    /// La même fermeture, sous les mêmes règles rangées autrement : la fermeture du
    /// graphe vide et le programme de maintenance sont refaits d'après la table
    /// réordonnée.
    fn with_rules_reordered(mut self, reorder: impl FnOnce(&mut [rusted_inference::rule::Rule])) -> Self {
        reorder(&mut self.theory.rules);
        let mut base = TripleSet::from_triples(self.theory.seed.clone());
        Saturation { rules: &self.theory.rules, terms: &self.table, fixed: &[], ordinary: false }.run_to_completion(&mut base);
        self.base = base;
        self.program = Program::new(&self.theory.rules);
        self
    }

    /// Les `rdf:_n` qui apparaissent dans un ensemble de triplets, à toute profondeur.
    fn membership(&self, triples: &TripleSet) -> BTreeSet<rusted_inference::Term> {
        let mut found = BTreeSet::new();
        for triple in triples.iter() {
            for term in triple {
                rusted_inference::engine::appearing(&self.table, term, &mut |inner| {
                    if matches!(self.table.entry(inner), Entry::Iri(iri) if container_membership_index(iri).is_some()) {
                        found.insert(inner);
                    }
                });
            }
        }
        found
    }

    /// Axiomes propres au graphe : ceux des `rdf:_n` qu'il mentionne.
    fn axioms(&self, members: &BTreeSet<rusted_inference::Term>) -> BTreeSet<Ids> {
        members.iter().flat_map(|&member| self.theory.membership_axioms(member)).collect()
    }

    /// Les triplets déduits que le moteur de référence calcule pour le graphe courant.
    fn recomputed(&self) -> Vec<Ids> {
        let seed: Vec<Ids> = self
            .axioms(&self.membership(&self.explicit))
            .into_iter()
            .filter(|triple| !self.explicit.contains(triple) && !self.base.contains(triple))
            .collect();
        let mut derived = TripleSet::from_triples(seed);
        Saturation { rules: &self.theory.rules, terms: &self.table, fixed: &[&self.explicit, &self.base], ordinary: false }
            .run_to_completion(&mut derived);
        derived.iter().collect()
    }

    /// Les mêmes, calculés d'un coup par le moteur de maintenance.
    fn built(&self) -> Vec<Ids> {
        let seed: Vec<Ids> = self
            .axioms(&self.membership(&self.explicit))
            .into_iter()
            .filter(|triple| !self.explicit.contains(triple) && !self.base.contains(triple))
            .collect();
        let mut derived = TripleSet::from_triples(seed);
        let maintenance =
            Maintenance { program: &self.program, terms: &self.table, explicit: &self.explicit, axioms: &self.base, ordinary: false, removal_effort: u64::MAX };
        let built: Result<_, std::convert::Infallible> = maintenance.build(&mut derived, &mut |_| Ok(()));
        let stats = built.unwrap_or_else(|never| match never {});
        assert!(stats.rounds >= 1);
        derived.iter().collect()
    }

    /// Applique un changement au graphe et maintient la fermeture. Renvoie le nombre de
    /// triplets entrés dans l'ensemble déduit et sortis de lui.
    fn change(&mut self, added: &[Ids], removed: &[Ids]) -> (usize, usize) {
        let added: Vec<Ids> = added.iter().copied().filter(|triple| !self.explicit.contains(triple)).collect();
        let removed: Vec<Ids> =
            removed.iter().copied().filter(|triple| self.explicit.contains(triple) && !added.contains(triple)).collect();
        let before_members = self.membership(&self.explicit);
        self.explicit.remove_all(&removed);
        self.explicit.insert_all(added.clone());
        let after_members = self.membership(&self.explicit);
        let after_axioms = self.axioms(&after_members);
        let seed_added: Vec<Ids> = self.axioms(&after_members.difference(&before_members).copied().collect()).into_iter().collect();
        let seed_removed: Vec<Ids> = self.axioms(&before_members.difference(&after_members).copied().collect()).into_iter().collect();
        let before: BTreeSet<Ids> = self.derived.iter().collect();
        let maintenance =
            Maintenance { program: &self.program, terms: &self.table, explicit: &self.explicit, axioms: &self.base, ordinary: false, removal_effort: u64::MAX };
        let delta = Delta { added: &added, removed: &removed, seed_added: &seed_added, seed_removed: &seed_removed };
        let applied: Result<_, std::convert::Infallible> =
            maintenance.apply(&mut self.derived, &delta, &|triple| after_axioms.contains(triple), &mut |_| Ok(()));
        let outcome = applied.unwrap_or_else(|never| match never {}).expect("sans borne, la maintenance aboutit");
        // Le bilan dit ce qui est entré et ce qui est sorti.
        let after: BTreeSet<Ids> = self.derived.iter().collect();
        assert!(after.difference(&before).all(|triple| outcome.inserted.binary_search(triple).is_ok()), "entrées non signalées");
        assert!(before.difference(&after).all(|triple| outcome.deleted.binary_search(triple).is_ok()), "sorties non signalées");
        assert_eq!(Derived::len(&self.derived), after.len());
        (after.difference(&before).count(), before.difference(&after).count())
    }

    /// Ce qu'une requête voit de la fermeture : ses triplets RDF bien formés, sans témoin.
    fn visible(&self) -> BTreeSet<Triple> {
        let witness = |term| self.table.any_appearing(term, &|inner| self.theory.witnesses.contains(inner));
        self.explicit
            .iter()
            .chain(self.base.iter())
            .chain(self.derived.iter())
            .filter(|triple| !triple.iter().any(|&term| witness(term)))
            .filter_map(|[s, p, o]| {
                let subject = self.table.decode(s)?.into_subject()?;
                let Term::NamedNode(predicate) = self.table.decode(p)? else { return None };
                Some(Triple::new(subject, predicate, self.table.decode(o)?))
            })
            .collect()
    }

    fn describe(&self, triples: &[Ids]) -> String {
        triples.iter().map(|&triple| format!("{}\n", self.table.describe_triple(triple))).collect()
    }
}

/// CI-J3 : la fermeture ne dépend pas de l'ordre des règles dans la table du régime — ni
/// celle du graphe vide, ni celle que le moteur de référence calcule, ni celle que le
/// moteur incrémental construit d'un coup ou tient à jour au fil des changements.
#[test]
fn closure_ignores_rule_order() {
    // Chaque graine vaut cent huit comparaisons — trois formes de graphe, trois régimes,
    // trois ordres, quatre états du graphe.
    let cases = cases().div_ceil(9);
    let (mut compared, mut states, mut derived) = (0u64, 0u64, 0u64);
    for seed in 0..cases {
        for (rank, profile) in [Profile::Free, Profile::Rdf11, Profile::RhoDf].into_iter().enumerate() {
            let mut random = Random::new(seed * 13 + rank as u64 + 0x0D0E_0000);
            let size = 12 + random.below(40);
            let pool = random_graph(&mut random, profile, size);
            for regime in [Regime::Rdf, Regime::Rdfs, Regime::RhoDf] {
                let (mut reference, ids) = Maintained::new(regime, &pool);
                // Trois autres ordres : renversé, et deux tirages.
                let mut reordered = Vec::new();
                for order in 0..3 {
                    let (closure, same_ids) = Maintained::new(regime, &pool);
                    assert_eq!(same_ids, ids, "les deux tables de termes se répondent");
                    let closure = closure.with_rules_reordered(|rules| match order {
                        0 => rules.reverse(),
                        _ => random.shuffle(rules),
                    });
                    if reference.theory.rules.len() > 1 && order == 0 {
                        assert_ne!(closure.theory.rules, reference.theory.rules, "l'ordre des règles a bien changé");
                    }
                    let (mut names, mut expected): (Vec<_>, Vec<_>) =
                        (closure.theory.rules.iter().map(|rule| rule.name).collect(), reference.theory.rules.iter().map(|rule| rule.name).collect());
                    names.sort_unstable();
                    expected.sort_unstable();
                    assert_eq!(names, expected, "ce sont les mêmes règles");
                    reordered.push(closure);
                }
                let context = |step: usize, order: usize, what: &str| format!("graine {seed}, {profile:?}, {regime:?}, étape {step}, ordre {order} : {what}");
                for step in 0..4 {
                    let present: Vec<Ids> = reference.explicit.iter().collect();
                    let (added, removed): (Vec<Ids>, Vec<Ids>) = match step {
                        0 => (ids.iter().copied().filter(|_| random.chance(60)).collect(), Vec::new()),
                        _ => (
                            ids.iter().copied().filter(|_| random.chance(20)).collect(),
                            present.iter().copied().filter(|_| random.chance(25)).collect(),
                        ),
                    };
                    reference.change(&added, &removed);
                    let base: Vec<Ids> = reference.base.iter().collect();
                    let maintained: Vec<Ids> = reference.derived.iter().collect();
                    let (recomputed, built) = (reference.recomputed(), reference.built());
                    for (order, closure) in reordered.iter_mut().enumerate() {
                        closure.change(&added, &removed);
                        assert_eq!(closure.base.iter().collect::<Vec<Ids>>(), base, "{}", context(step, order, "fermeture du graphe vide"));
                        assert_eq!(closure.recomputed(), recomputed, "{}", context(step, order, "moteur de référence"));
                        assert_eq!(closure.built(), built, "{}", context(step, order, "construction"));
                        assert_eq!(closure.derived.iter().collect::<Vec<Ids>>(), maintained, "{}", context(step, order, "maintenance"));
                        compared += 1;
                    }
                    states += 1;
                    derived += maintained.len() as u64;
                }
            }
        }
    }
    // L'essai n'est pas vide : des fermetures ont été comparées, et elles déduisaient —
    // dix triplets par état du graphe au moins, en moyenne.
    assert_eq!(compared, 108 * cases);
    assert!(derived >= 10 * states, "{derived} triplets déduits pour {states} états");
}

/// CA-INF-10 : la fermeture maintenue au fil des ajouts et des retraits est, après
/// chaque changement, celle que le moteur de référence recalcule pour le graphe obtenu —
/// triplet pour triplet, témoins et triplets généralisés compris.
#[test]
fn maintained_closures_are_recomputed_closures() {
    // Chaque graine vaut quatre-vingt-une étapes — trois formes de graphe, trois régimes,
    // neuf changements : il en faut moins que pour les autres propriétés.
    let cases = cases().div_ceil(3);
    let (mut steps, mut inserted, mut deleted, mut kept) = (0u64, 0usize, 0usize, 0usize);
    for seed in 0..cases {
        for (rank, profile) in [Profile::Free, Profile::Rdf11, Profile::RhoDf].into_iter().enumerate() {
            let mut random = Random::new(seed * 7 + rank as u64 + 0x5EED_0000);
            let size = 12 + random.below(40);
            let pool = random_graph(&mut random, profile, size);
            for regime in [Regime::Rdf, Regime::Rdfs, Regime::RhoDf] {
                let (mut closure, ids) = Maintained::new(regime, &pool);
                let context = |closure: &Maintained, step: usize| {
                    format!(
                        "graine {seed}, {profile:?}, {regime:?}, étape {step}\ngraphe :\n{}",
                        closure.describe(&closure.explicit.iter().collect::<Vec<_>>())
                    )
                };
                // Le graphe vide n'a aucun triplet déduit qui lui soit propre.
                assert!(closure.recomputed().is_empty());
                for step in 0..9 {
                    // Tantôt un petit changement, tantôt un grand ; tantôt tout part.
                    let (mut added, mut removed): (Vec<Ids>, Vec<Ids>) = (Vec::new(), Vec::new());
                    let present: Vec<Ids> = closure.explicit.iter().collect();
                    match step {
                        0 => added = ids.iter().copied().filter(|_| random.chance(60)).collect(),
                        6 => removed = present.clone(),
                        7 => added = ids.clone(),
                        _ => {
                            let (add_share, remove_share) = *random.pick(&[(4, 4), (25, 0), (0, 25), (15, 15), (50, 50), (2, 0), (0, 2)]);
                            added = ids.iter().copied().filter(|_| random.chance(add_share)).collect();
                            removed = present.iter().copied().filter(|_| random.chance(remove_share)).collect();
                        }
                    }
                    let before_explicit = closure.explicit.len();
                    let (entered, left) = closure.change(&added, &removed);
                    let expected = closure.recomputed();
                    let actual: Vec<Ids> = closure.derived.iter().collect();
                    if actual != expected {
                        let missing: Vec<Ids> = expected.iter().copied().filter(|triple| !actual.contains(triple)).collect();
                        let extra: Vec<Ids> = actual.iter().copied().filter(|triple| !expected.contains(triple)).collect();
                        panic!(
                            "{}\nmanquent :\n{}en trop :\n{}",
                            context(&closure, step),
                            closure.describe(&missing),
                            closure.describe(&extra)
                        );
                    }
                    // Construire d'un coup donne la même chose.
                    assert_eq!(closure.built(), expected, "construction : {}", context(&closure, step));
                    steps += 1;
                    inserted += entered;
                    deleted += left;
                    if closure.explicit.len() < before_explicit {
                        kept += actual.len();
                    }
                    // Les couches sont fondues de temps à autre : rien ne doit en dépendre.
                    if random.chance(30) {
                        closure.derived.compact();
                    }
                }
                // Vue de l'extérieur, c'est la fermeture que calcule le chemin habituel,
                // avec sa propre table de termes.
                let graph: Vec<Triple> = pool.clone();
                let reference: BTreeSet<Triple> = GraphClosure::new(&graph, regime, &Recognized::none()).visible().into_iter().collect();
                closure.change(&ids, &[]);
                assert_eq!(closure.visible(), reference, "vue : graine {seed}, {profile:?}, {regime:?}");
            }
        }
    }
    // Le test a bien exercé les deux sens, et des retraits qui laissent des déductions.
    assert!(steps >= 81 * cases, "{steps} étapes");
    assert!(inserted as u64 > 50 * cases && deleted as u64 > 50 * cases, "{inserted} entrées, {deleted} sorties");
    assert!(kept as u64 > 50 * cases, "{kept} triplets déduits gardés après un retrait");
}

/// Amorce d'une fermeture : les axiomes de sa théorie et ceux de ses `rdf:_n`.
fn seed_of(closure: &GraphClosure) -> TripleSet {
    let mut seed = closure.theory.seed.clone();
    for index in 0..closure.table.len() {
        let term = index as u64 + 1;
        if let Entry::Iri(iri) = closure.table.entry(term) {
            if container_membership_index(iri).is_some() {
                seed.extend(closure.theory.membership_axioms(term));
            }
        }
    }
    TripleSet::from_triples(seed)
}

/// Les faits de la fermeture qui correspondent au but et ne sont pas acquis, triés.
fn concluded(closure: &GraphClosure, seed: &TripleSet, [s, p, o]: Ids) -> Vec<Ids> {
    let mut found: Vec<Ids> = Vec::new();
    closure.derived.scan(s, p, o, &mut |triple| {
        if !seed.contains(&triple) {
            found.push(triple);
        }
        true
    });
    found.sort_unstable();
    found
}

/// CA-INF-24 : la recherche de preuves rend, pour tout but, ce que la fermeture de
/// référence contient — triplet pour triplet, témoins et triplets généralisés compris —,
/// ou dit qu'il faut toute la fermeture. Sous chaque régime, chaque forme de graphe et
/// chaque façon de généraliser les buts ; les tables servant d'un but au suivant.
#[test]
fn proved_answers_are_the_closure() {
    use rusted_inference::backward::{Generalise, Limits, Proofs, Prover, Stop, Tables};
    let cases = cases().div_ceil(2);
    let (mut compared, mut whole, mut answers, mut by_shape) = (0u64, 0u64, 0u64, [[0u64; 2]; 8]);
    let mut by_regime = [[[0u64; 2]; 8]; 3];
    for seed in 0..cases {
        for (rank, profile) in [Profile::Free, Profile::Rdf11, Profile::RhoDf].into_iter().enumerate() {
            let mut random = Random::new(seed * 11 + rank as u64 + 0xA22_1E2E);
            let size = 10 + random.below(36);
            let graph = random_graph(&mut random, profile, size);
            for regime in [Regime::Rdf, Regime::Rdfs, Regime::RhoDf] {
                let closure = closure(&graph, regime);
                let acquired = seed_of(&closure);
                let proofs = Proofs::new(&closure.theory.rules);
                let datatypes: Vec<u64> = closure.theory.datatypes.iter().map(|&(_, term)| term).collect();
                let facts: [&dyn Source; 2] = [&closure.explicit, &acquired];
                let prover = Prover { proofs: &proofs, terms: &closure.table, facts: &facts, datatypes: &datatypes, count: None };
                let terms = rusted_inference::entail::terms_of(&closure.table, &closure.sources());
                let generalise = [Generalise::Adaptive, Generalise::Never, Generalise::Always][((seed + rank as u64) % 3) as usize];
                let mut tables = Tables::new().generalising(generalise);
                for _ in 0..40 {
                    let mut goal = [0u64; 3];
                    let shape = random.below(8);
                    for (position, term) in goal.iter_mut().enumerate() {
                        if shape & (1 << position) != 0 {
                            *term = *random.pick(&terms);
                        }
                    }
                    // Une fois sur trois, un but dont on sait qu'il a des réponses.
                    if random.chance(33) && !closure.derived.is_empty() {
                        let known = closure.derived.iter().nth(random.below(closure.derived.len())).unwrap_or([0; 3]);
                        for (position, term) in goal.iter_mut().enumerate() {
                            if *term != 0 {
                                *term = known[position];
                            }
                        }
                    }
                    let mut control = |_: &rusted_inference::engine::Progress| Ok::<(), ()>(());
                    let outcome = tables.answer(&prover, goal, &mut Limits { control: &mut control, effort: u64::MAX });
                    match outcome {
                        Ok(found) => {
                            let expected = concluded(&closure, &acquired, goal);
                            if found.as_slice() != expected.as_slice() {
                                let describe = |triples: &[Ids]| -> String {
                                    triples.iter().map(|&triple| format!("  {}\n", closure.table.describe_triple(triple))).collect()
                                };
                                let missing: Vec<Ids> = expected.iter().copied().filter(|triple| !found.as_slice().contains(triple)).collect();
                                let extra: Vec<Ids> = found.as_slice().iter().copied().filter(|triple| !expected.contains(triple)).collect();
                                panic!(
                                    "graine {seed}, {profile:?}, {regime:?}, {generalise:?}, but {goal:?}\ngraphe :\n{}manquent :\n{}en trop :\n{}",
                                    show(&graph),
                                    describe(&missing),
                                    describe(&extra)
                                );
                            }
                            compared += 1;
                            answers += found.len() as u64;
                            by_shape[shape][0] += 1;
                            by_regime[regime as usize - 1][shape][0] += 1;
                        }
                        Err(Stop::Whole) => {
                            whole += 1;
                            by_shape[shape][1] += 1;
                            by_regime[regime as usize - 1][shape][1] += 1;
                        }
                        Err(stop) => panic!("recherche interrompue : {stop:?}"),
                    }
                }
            }
        }
    }
    // Le but entièrement libre demande toujours la fermeture ; les autres, rarement.
    assert_eq!(by_shape[0][0], 0);
    assert!(compared > 150 * cases && answers > 100 * cases, "{compared} buts comparés, {answers} réponses");
    assert!(whole * 3 < compared, "{whole} buts ont demandé toute la fermeture, sur {}", compared + whole);
    // Un but dont le sujet est lié la demande rarement, sous tous les régimes — et ces
    // graphes-ci font tout pour : le vocabulaire RDFS y est sujet et objet.
    for regime in by_regime {
        let [solved, asked] = [1, 3, 5, 7].map(|shape| regime[shape]).iter().fold([0, 0], |sum, shape| [sum[0] + shape[0], sum[1] + shape[1]]);
        assert!(asked * 10 < solved, "sujet lié : {asked} fermetures demandées pour {solved} buts résolus");
    }
    println!("{compared} buts comparés, {answers} réponses, {whole} fermetures demandées ; par forme (résolus, fermeture) : {by_shape:?}");
}
