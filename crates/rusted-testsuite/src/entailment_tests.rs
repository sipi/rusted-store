//! Exécution des tests d'inférence entre graphes : sémantique de RDF 1.1 (`rdf-mt`) et
//! de RDF 1.2 (`rdf-semantics`).
//!
//! Un test nomme un régime (`simple`, `RDF`, `RDFS`), des types de données reconnus,
//! un graphe de prémisses et soit un graphe conclu, soit `false` — « les prémisses
//! sont incohérentes ». Un test positif affirme l'entraînement (ou l'incohérence), un
//! test négatif le nie.

use crate::manifest::{MF, TestCase, TestFiles, iri_of};
use crate::report::Outcome;
use rusted_inference::entail::effective_recognized;
use rusted_inference::{Datatype, Recognized, Regime, Verdict, entails};
use rusted_model::{NamedNode, Subject, Term, Triple};

fn graph(files: &TestFiles, iri: &str) -> Result<Vec<Triple>, String> {
    Ok(files.read_rdf(iri)?.into_iter().map(rusted_model::Quad::into_triple).collect())
}

/// Types de données d'une liste du manifeste ; `Err` nomme le premier que l'inférence
/// ne connaît pas.
fn datatypes(test: &TestCase, subject: &Subject, property: &str) -> Result<Vec<Datatype>, String> {
    let Some(head) = test.graph.object(subject, &format!("{MF}{property}")) else { return Ok(Vec::new()) };
    test.graph
        .list(head)
        .iter()
        .map(|item| match item {
            Term::NamedNode(iri) => Datatype::from_iri(iri.as_str()).ok_or_else(|| iri.as_str().to_owned()),
            other => Err(other.to_string()),
        })
        .collect()
}

/// Exécute un test d'inférence.
pub fn run(files: &TestFiles, test: &TestCase) -> Result<Outcome, String> {
    let positive = test.kind_name() == "PositiveEntailmentTest";
    let subject = Subject::NamedNode(NamedNode::new_unchecked(test.id.clone()));
    let regime = match test.graph.object(&subject, &format!("{MF}entailmentRegime")) {
        Some(Term::Literal(literal)) => match literal.value() {
            "simple" => Regime::Simple,
            "RDF" => Regime::Rdf,
            "RDFS" => Regime::Rdfs,
            other => return Ok(Outcome::Skip(format!("régime d'inférence non pris en charge : {other}"))),
        },
        _ => return Err("régime d'inférence absent du manifeste".to_owned()),
    };
    let recognized = match datatypes(test, &subject, "recognizedDatatypes") {
        Ok(recognized) => Recognized::of(&recognized),
        Err(unknown) => return Ok(Outcome::Skip(format!("type de données non pris en charge : {unknown}"))),
    };
    // Les types que le test veut voir ignorés ne doivent pas être reconnus d'office.
    let effective = effective_recognized(regime, &recognized);
    if let Ok(unrecognized) = datatypes(test, &subject, "unrecognizedDatatypes") {
        if let Some(conflict) = unrecognized.iter().find(|datatype| effective.contains(**datatype)) {
            return Ok(Outcome::Skip(format!("le régime reconnaît toujours <{}>", conflict.iri())));
        }
    }
    let premises = graph(files, iri_of(test.action.as_ref())?)?;
    // Le résultat est un graphe, ou le littéral `false` : « prémisses incohérentes ».
    let conclusion = match &test.result {
        Some(Term::Literal(literal)) if literal.value() == "false" => None,
        Some(Term::NamedNode(iri)) => Some(graph(files, iri.as_str())?),
        other => return Err(format!("résultat inattendu dans le manifeste : {other:?}")),
    };
    let verdict = entails(&premises, conclusion.as_deref().unwrap_or(&[]), regime, &recognized);
    let outcome = match (positive, conclusion.is_some(), &verdict) {
        (true, true, Verdict::Entailed) => Outcome::Pass,
        (true, true, Verdict::NotEntailed) => Outcome::Fail("entraînement non établi".to_owned()),
        (true, true, Verdict::Inconsistent(message)) => {
            Outcome::Fail(format!("prémisses jugées incohérentes, à tort : {message}"))
        }
        (true, false, Verdict::Inconsistent(_)) => Outcome::Pass,
        (true, false, _) => Outcome::Fail("incohérence des prémisses non détectée".to_owned()),
        (false, true, Verdict::NotEntailed) => Outcome::Pass,
        (false, true, Verdict::Entailed) => Outcome::Fail("entraînement établi, à tort".to_owned()),
        (false, _, Verdict::Inconsistent(message)) => {
            Outcome::Fail(format!("prémisses jugées incohérentes, à tort : {message}"))
        }
        (false, false, _) => Outcome::Pass,
    };
    Ok(outcome)
}
