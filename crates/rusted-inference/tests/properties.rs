//! Propriétés de l'inférence, vérifiées sur des graphes aléatoires.
//!
//! Les graines sont fixes : un échec se rejoue à l'identique. Le nombre de graphes par
//! propriété se règle par la variable d'environnement `RUSTED_INFERENCE_CASES`.

use rusted_inference::entail::GraphClosure;
use rusted_inference::semantics::violations;
use rusted_inference::testing::{Profile, Random, random_graph, random_probe};
use rusted_inference::vocab::{RDF_NS, RDFS_NS};
use rusted_inference::{Recognized, Regime, Verdict, entails};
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

/// CI-J3 : la fermeture ne dépend ni de l'ordre des triplets ni du nom des nœuds anonymes.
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
