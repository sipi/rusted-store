//! Exécution des suites de tests RDF, versions 1.1 et 1.2 : syntaxe (N-Triples,
//! N-Quads, Turtle, TriG, RDF/XML) et, par [`crate::entailment_tests`], sémantique.

use crate::isomorphism::are_isomorphic;
use crate::manifest::{TestCase, TestFiles, iri_of};
use crate::report::{Outcome, Report, TestResult};
use rusted_io::RdfFormat;
use rusted_model::Quad;

/// Manifestes racines des suites RDF.
pub const RDF_MANIFESTS: [&str; 2] = ["rdf/rdf11/manifest.ttl", "rdf/rdf12/manifest.ttl"];

fn format_of_kind(kind: &str) -> Option<RdfFormat> {
    if kind.starts_with("TestTurtle") {
        Some(RdfFormat::Turtle)
    } else if kind.starts_with("TestTrig") {
        Some(RdfFormat::TriG)
    } else if kind.starts_with("TestNTriples") {
        Some(RdfFormat::NTriples)
    } else if kind.starts_with("TestNQuads") {
        Some(RdfFormat::NQuads)
    } else if kind.starts_with("TestXML") {
        Some(RdfFormat::RdfXml)
    } else {
        None
    }
}

fn parse_action(
    files: &TestFiles,
    test: &TestCase,
    format: RdfFormat,
) -> Result<Result<Vec<Quad>, String>, String> {
    let action = iri_of(test.action.as_ref())?;
    let text = match files.read(action) {
        Ok(text) => text,
        // Un fichier qui n'est pas de l'UTF-8 valide est une erreur de syntaxe.
        Err(e) if e.ends_with("UTF-8 invalide") => return Ok(Err(e)),
        Err(e) => return Err(e),
    };
    Ok(rusted_io::parse_to_vec(format, &text, Some(action)).map_err(|e| e.to_string()))
}

fn canonical(quads: &[Quad], quads_format: bool) -> String {
    let mut out = String::new();
    for q in quads {
        if quads_format {
            out.push_str(&q.to_string());
        } else {
            out.push_str(&format!("{} {} {} .", q.subject, q.predicate, q.object));
        }
        out.push('\n');
    }
    out
}

fn first_difference(expected: &[Quad], actual: &[Quad]) -> String {
    let missing: Vec<String> =
        expected.iter().filter(|q| !actual.contains(q)).take(3).map(ToString::to_string).collect();
    let extra: Vec<String> =
        actual.iter().filter(|q| !expected.contains(q)).take(3).map(ToString::to_string).collect();
    format!(
        "graphes non isomorphes ({} attendus, {} obtenus) ; attendus absents : {missing:?} ; \
         obtenus en trop : {extra:?}",
        expected.len(),
        actual.len()
    )
}

fn run(files: &TestFiles, test: &TestCase) -> Result<Outcome, String> {
    let kind = test.kind_name();
    if matches!(kind, "PositiveEntailmentTest" | "NegativeEntailmentTest") {
        return crate::entailment_tests::run(files, test);
    }
    let Some(format) = format_of_kind(kind) else {
        return Ok(Outcome::Skip(format!("type de test non pris en charge : {kind}")));
    };
    let parsed = parse_action(files, test, format)?;
    if kind.ends_with("PositiveSyntax") {
        return Ok(match parsed {
            Ok(_) => Outcome::Pass,
            Err(e) => Outcome::Fail(format!("document valide refusé : {e}")),
        });
    }
    if kind.ends_with("NegativeSyntax") || kind.ends_with("NegativeEval") {
        return Ok(match parsed {
            Ok(quads) => {
                Outcome::Fail(format!("document invalide accepté ({} quads)", quads.len()))
            }
            Err(_) => Outcome::Pass,
        });
    }
    if kind.ends_with("Eval") {
        let actual = match parsed {
            Ok(quads) => quads,
            Err(e) => return Ok(Outcome::Fail(format!("document valide refusé : {e}"))),
        };
        let expected = files.read_rdf(iri_of(test.result.as_ref())?)?;
        return Ok(if are_isomorphic(&expected, &actual) {
            Outcome::Pass
        } else {
            Outcome::Fail(first_difference(&expected, &actual))
        });
    }
    if kind.ends_with("PositiveC14N") {
        let actual = match parsed {
            Ok(quads) => quads,
            Err(e) => return Ok(Outcome::Fail(format!("document valide refusé : {e}"))),
        };
        let expected = files.read(iri_of(test.result.as_ref())?)?;
        let produced = canonical(&actual, format == RdfFormat::NQuads);
        return Ok(if produced == expected {
            Outcome::Pass
        } else {
            Outcome::Fail(format!("forme canonique : attendu {expected:?}, obtenu {produced:?}"))
        });
    }
    Ok(Outcome::Skip(format!("type de test non pris en charge : {kind}")))
}

/// Exécute un test de syntaxe RDF.
pub fn run_test(files: &TestFiles, test: &TestCase) -> TestResult {
    let outcome = match run(files, test) {
        Ok(outcome) => outcome,
        Err(e) => Outcome::Fail(format!("erreur du harnais : {e}")),
    };
    TestResult {
        id: test.short_id().to_owned(),
        name: test.name.clone(),
        kind: test.kind_name().to_owned(),
        approval: test.approval.as_deref().map(|status| status.rsplit(['#', '/']).next().unwrap_or(status).to_owned()),
        outcome,
    }
}

/// Exécute toutes les suites RDF 1.1 et 1.2 ; `filter` restreint aux tests dont
/// l'identifiant contient la chaîne.
pub fn run_all(files: &TestFiles, filter: Option<&str>) -> Result<Report, String> {
    let mut report = Report::default();
    for manifest in RDF_MANIFESTS {
        let tests = files.load_manifest(&format!("{}{manifest}", crate::manifest::TEST_BASE))?;
        for test in &tests {
            if filter.is_some_and(|f| !test.id.contains(f)) {
                continue;
            }
            report.push(run_test(files, test));
        }
    }
    Ok(report)
}
