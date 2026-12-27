//! Harnais d'exécution des suites de tests W3C pour rusted-store.
//!
//! Les manifestes sont lus avec l'analyseur Turtle du projet ; les graphes sont comparés
//! à isomorphisme près.

#![forbid(unsafe_code)]

pub mod entailment_tests;
pub mod isomorphism;
pub mod manifest;
pub mod protocol_tests;
pub mod rdf_tests;
pub mod report;
pub mod sparql_eval;
pub mod sparql_tests;
pub mod stores;

use std::path::PathBuf;

/// Emplacement par défaut du clone de `w3c/rdf-tests` (voir `scripts/fetch-w3c-tests.sh`).
pub fn default_test_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("RUSTED_TESTSUITE_DATA") {
        return PathBuf::from(dir);
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testsuite-data/rdf-tests")
}
