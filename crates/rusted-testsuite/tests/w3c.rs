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
    // La révision épinglée des suites compte 2830 tests ; seuls sont ignorés les tests
    // d'inférence qui demandent un régime OWL ou RIF.
    assert!(totals.passed >= 2800, "{} tests réussis seulement", totals.passed);
    assert!(totals.skipped <= 30, "{} tests ignorés", totals.skipped);
}

/// Les suites SPARQL, les magasins des tests étant en mode disque : même décompte qu'en
/// mémoire. (Les suites RDF n'emploient pas de magasin.)
#[test]
fn w3c_sparql_suites_on_disk() {
    let root = default_test_root();
    if !root.is_dir() {
        eprintln!(
            "suites W3C absentes de {} : test sans objet (exécuter scripts/fetch-w3c-tests.sh)",
            root.display()
        );
        return;
    }
    let in_memory = sparql_tests::run_all(&TestFiles::new(root.clone()), None).expect("suites SPARQL en mémoire");
    let files = TestFiles::on_disk(root).expect("répertoire temporaire");
    assert!(files.stores().is_on_disk());
    let on_disk = sparql_tests::run_all(&files, None).expect("suites SPARQL en mode disque");
    let failures: Vec<String> = on_disk
        .failures()
        .map(|result| match &result.outcome {
            Outcome::Fail(reason) => format!("{} : {}", result.id, reason.lines().next().unwrap_or_default()),
            _ => result.id.clone(),
        })
        .collect();
    assert!(failures.is_empty(), "{} échec(s) en mode disque :\n{}", failures.len(), failures.join("\n"));
    let (memory, disk) = (in_memory.totals(), on_disk.totals());
    assert_eq!((disk.passed, disk.failed, disk.skipped), (memory.passed, memory.failed, memory.skipped));
    assert!(disk.passed >= 1000, "{} tests réussis seulement", disk.passed);
}
