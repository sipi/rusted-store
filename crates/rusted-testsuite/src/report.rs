//! Résultats d'exécution des suites de tests et synthèse.

use std::collections::BTreeMap;
use std::fmt::Write;

/// Issue d'un test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Fail(String),
    /// Test hors périmètre ; la raison est documentée.
    Skip(String),
}

/// Résultat d'un test.
#[derive(Debug, Clone)]
pub struct TestResult {
    /// Identifiant relatif (`rdf/rdf11/rdf-turtle/manifest.ttl#IRI_subject`).
    pub id: String,
    pub name: String,
    pub kind: String,
    /// Statut d'approbation du test dans son manifeste (`Approved`, `Proposed`…), s'il
    /// est indiqué.
    pub approval: Option<String>,
    pub outcome: Outcome,
}

impl TestResult {
    /// Suite à laquelle appartient le test : les trois premiers segments de son chemin.
    pub fn suite(&self) -> String {
        let path = self.id.split('#').next().unwrap_or(&self.id);
        let mut segments: Vec<&str> = path.split('/').collect();
        if segments.last().is_some_and(|s| s.contains('.')) {
            segments.pop();
        }
        segments.truncate(3);
        segments.join("/")
    }
}

/// Compteurs d'une suite.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
}

impl Counts {
    /// Nombre de tests exécutés (hors tests ignorés).
    pub fn run(&self) -> usize {
        self.passed + self.failed
    }

    /// Taux de réussite, en pourcentage des tests exécutés.
    pub fn rate(&self) -> f64 {
        if self.run() == 0 { 100.0 } else { 100.0 * self.passed as f64 / self.run() as f64 }
    }
}

/// Ensemble des résultats d'une exécution.
#[derive(Debug, Default, Clone)]
pub struct Report {
    pub results: Vec<TestResult>,
}

impl Report {
    pub fn push(&mut self, result: TestResult) {
        self.results.push(result);
    }

    pub fn extend(&mut self, other: Report) {
        self.results.extend(other.results);
    }

    pub fn totals(&self) -> Counts {
        let mut counts = Counts::default();
        for r in &self.results {
            match r.outcome {
                Outcome::Pass => counts.passed += 1,
                Outcome::Fail(_) => counts.failed += 1,
                Outcome::Skip(_) => counts.skipped += 1,
            }
        }
        counts
    }

    pub fn by_suite(&self) -> BTreeMap<String, Counts> {
        let mut suites: BTreeMap<String, Counts> = BTreeMap::new();
        for r in &self.results {
            let counts = suites.entry(r.suite()).or_default();
            match r.outcome {
                Outcome::Pass => counts.passed += 1,
                Outcome::Fail(_) => counts.failed += 1,
                Outcome::Skip(_) => counts.skipped += 1,
            }
        }
        suites
    }

    /// Décompte par statut d'approbation des tests.
    pub fn by_approval(&self) -> BTreeMap<String, Counts> {
        let mut statuses: BTreeMap<String, Counts> = BTreeMap::new();
        for result in &self.results {
            let status = result.approval.clone().unwrap_or_else(|| "sans statut".to_owned());
            let counts = statuses.entry(status).or_default();
            match result.outcome {
                Outcome::Pass => counts.passed += 1,
                Outcome::Fail(_) => counts.failed += 1,
                Outcome::Skip(_) => counts.skipped += 1,
            }
        }
        statuses
    }

    pub fn failures(&self) -> impl Iterator<Item = &TestResult> {
        self.results.iter().filter(|r| matches!(r.outcome, Outcome::Fail(_)))
    }

    pub fn skipped(&self) -> impl Iterator<Item = &TestResult> {
        self.results.iter().filter(|r| matches!(r.outcome, Outcome::Skip(_)))
    }

    /// Synthèse textuelle : un tableau par suite, puis le total.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "{:<44} {:>7} {:>7} {:>7} {:>8}",
            "suite", "réussis", "échecs", "ignorés", "taux"
        );
        for (suite, c) in self.by_suite() {
            let _ = writeln!(
                out,
                "{:<44} {:>7} {:>7} {:>7} {:>7.1}%",
                suite,
                c.passed,
                c.failed,
                c.skipped,
                c.rate()
            );
        }
        let t = self.totals();
        let _ = writeln!(
            out,
            "{:<44} {:>7} {:>7} {:>7} {:>7.1}%",
            "TOTAL",
            t.passed,
            t.failed,
            t.skipped,
            t.rate()
        );
        out
    }

    /// Synthèse au format Markdown (tableau par suite, échecs et tests ignorés).
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("| Suite | Réussis | Échecs | Ignorés | Taux |\n|---|---:|---:|---:|---:|\n");
        for (suite, c) in self.by_suite() {
            let _ = writeln!(
                out,
                "| `{suite}` | {} | {} | {} | {:.1} % |",
                c.passed,
                c.failed,
                c.skipped,
                c.rate()
            );
        }
        let t = self.totals();
        let _ = writeln!(
            out,
            "| **Total** | **{}** | **{}** | **{}** | **{:.1} %** |",
            t.passed,
            t.failed,
            t.skipped,
            t.rate()
        );
        let failures: Vec<&TestResult> = self.failures().collect();
        if !failures.is_empty() {
            out.push_str("\n### Échecs\n\n| Test | Type | Cause |\n|---|---|---|\n");
            for r in failures {
                let Outcome::Fail(reason) = &r.outcome else { continue };
                let reason: String = reason.lines().next().unwrap_or("").chars().take(160).collect();
                let _ = writeln!(out, "| `{}` | {} | {} |", r.id, r.kind, reason.replace('|', "\\|"));
            }
        }
        let mut skipped: BTreeMap<&str, usize> = BTreeMap::new();
        for r in self.skipped() {
            if let Outcome::Skip(reason) = &r.outcome {
                *skipped.entry(reason.as_str()).or_default() += 1;
            }
        }
        if !skipped.is_empty() {
            out.push_str("\n### Tests ignorés\n\n| Raison | Nombre |\n|---|---:|\n");
            for (reason, n) in skipped {
                let _ = writeln!(out, "| {reason} | {n} |");
            }
        }
        out
    }
}
