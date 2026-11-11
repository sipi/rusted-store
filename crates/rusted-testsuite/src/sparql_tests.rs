//! Exécution des suites de tests SPARQL 1.0, 1.1 et 1.2 : syntaxe des requêtes et des
//! mises à jour, évaluation des requêtes et des mises à jour, formats de résultats.

use crate::manifest::{TestCase, TestFiles, iri_of};
use crate::protocol_tests;
use crate::report::{Outcome, Report, TestResult};
use crate::sparql_eval;

/// Manifestes racines des suites SPARQL.
pub const SPARQL_MANIFESTS: [&str; 4] = [
    "sparql/sparql10/manifest-syntax.ttl",
    "sparql/sparql10/manifest-evaluation.ttl",
    "sparql/sparql11/manifest-all.ttl",
    "sparql/sparql12/manifest.ttl",
];

fn syntax_test(files: &TestFiles, test: &TestCase, update: bool, positive: bool) -> Result<Outcome, String> {
    let action = iri_of(test.action.as_ref())?;
    let text = files.read(action)?;
    let result = if update {
        rusted_sparql::parse_update(&text, Some(action)).map(|_| ())
    } else {
        rusted_sparql::parse_query(&text, Some(action)).map(|_| ())
    };
    Ok(match (result, positive) {
        (Ok(()), true) | (Err(_), false) => Outcome::Pass,
        (Err(e), true) => Outcome::Fail(format!("requête valide rejetée : {e}")),
        (Ok(()), false) => Outcome::Fail("requête invalide acceptée".to_owned()),
    })
}

fn run(files: &TestFiles, test: &TestCase) -> Result<Outcome, String> {
    let kind = test.kind_name();
    if kind.starts_with("PositiveSyntaxTest") {
        syntax_test(files, test, false, true)
    } else if kind.starts_with("NegativeSyntaxTest") {
        syntax_test(files, test, false, false)
    } else if kind.starts_with("PositiveUpdateSyntaxTest") {
        syntax_test(files, test, true, true)
    } else if kind.starts_with("NegativeUpdateSyntaxTest") {
        syntax_test(files, test, true, false)
    } else if kind == "QueryEvaluationTest" {
        sparql_eval::query_evaluation_test(files, test)
    } else if kind == "UpdateEvaluationTest" {
        sparql_eval::update_evaluation_test(files, test)
    } else if kind == "CSVResultFormatTest" {
        sparql_eval::csv_format_test(files, test)
    } else if matches!(kind, "ProtocolTest" | "GraphStoreProtocolTest") {
        protocol_tests::http_test(files, test)
    } else if kind == "ServiceDescriptionTest" {
        protocol_tests::service_description_test(test)
    } else {
        Ok(Outcome::Skip(format!("type de test non pris en charge : {kind}")))
    }
}

/// Exécute un test SPARQL.
pub fn run_test(files: &TestFiles, test: &TestCase) -> TestResult {
    // Une panique du moteur est un échec du test, pas un arrêt du harnais.
    let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(files, test))) {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(e)) => Outcome::Fail(format!("erreur du harnais : {e}")),
        Err(panic) => {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_else(|| "panique".to_owned());
            Outcome::Fail(format!("panique : {message}"))
        }
    };
    // Les manifestes SPARQL 1.0 et 1.1 identifient leurs tests par des IRI historiques.
    let mut id = test.short_id().to_owned();
    for (prefix, replacement) in [
        ("http://www.w3.org/2009/sparql/docs/tests/data-sparql11/", "sparql/sparql11/"),
        ("http://www.w3.org/2001/sw/DataAccess/tests/data-r2/", "sparql/sparql10/"),
    ] {
        if let Some(rest) = id.strip_prefix(prefix) {
            id = format!("{replacement}{rest}");
        }
    }
    TestResult {
        id,
        name: test.name.clone(),
        kind: test.kind_name().to_owned(),
        approval: test.approval.as_deref().map(|status| status.rsplit(['#', '/']).next().unwrap_or(status).to_owned()),
        outcome,
    }
}

/// Exécute toutes les suites SPARQL ; `filter` restreint aux tests dont l'identifiant
/// contient la chaîne.
pub fn run_all(files: &TestFiles, filter: Option<&str>) -> Result<Report, String> {
    let mut report = Report::default();
    let mut seen = std::collections::HashSet::new();
    for manifest in SPARQL_MANIFESTS {
        let tests = files.load_manifest(&format!("{}{manifest}", crate::manifest::TEST_BASE))?;
        for test in &tests {
            if filter.is_some_and(|f| !test.id.contains(f)) || !seen.insert(test.id.clone()) {
                continue;
            }
            report.push(run_test(files, test));
        }
    }
    Ok(report)
}
