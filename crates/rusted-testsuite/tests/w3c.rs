//! Les suites de tests W3C, exécutées par `cargo test` quand elles sont présentes
//! (voir `scripts/fetch-w3c-tests.sh`). Absentes, le test ne vérifie rien et le dit.

use rusted_testsuite::manifest::TestFiles;
use rusted_testsuite::report::Outcome;
use rusted_testsuite::{default_test_root, rdf_tests, sparql_tests};

#[test]
fn w3c_test_suites() {
    let root = default_test_root();
    if !root.is_dir() {
        eprintln!(
            "suites W3C absentes de {} : test sans objet (exécuter scripts/fetch-w3c-tests.sh)",
            root.display()
        );
        return;
    }
    let files = TestFiles::new(root);
    let mut report = rdf_tests::run_all(&files, None).expect("suites RDF");
    report.extend(sparql_tests::run_all(&files, None).expect("suites SPARQL"));
    let failures: Vec<String> = report
        .failures()
        .map(|result| match &result.outcome {
            Outcome::Fail(reason) => format!("{} : {}", result.id, reason.lines().next().unwrap_or_default()),
            _ => result.id.clone(),
        })
        .collect();
    assert!(failures.is_empty(), "{} échec(s) :\n{}", failures.len(), failures.join("\n"));
    let totals = report.totals();
    // La révision épinglée des suites compte 2830 tests ; seuls les tests d'inférence
    // (hors périmètre) sont ignorés.
    assert!(totals.passed >= 2683, "{} tests réussis seulement", totals.passed);
    assert!(totals.skipped <= 147, "{} tests ignorés", totals.skipped);
}
