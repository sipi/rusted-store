//! Outils des tests : lecture de graphes écrits en Turtle, graphes aléatoires.

use rusted_model::{Quad, Triple};

/// Préfixes disponibles dans les graphes des tests.
pub const PREFIXES: &str = "@prefix ex: <http://example.org/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
";

/// Lit un graphe écrit en Turtle, avec les préfixes [`PREFIXES`].
///
/// # Panics
///
/// Si le texte n'est pas du Turtle valide.
pub fn turtle(text: &str) -> Vec<Triple> {
    let mut triples = Vec::new();
    let document = format!("{PREFIXES}{text}");
    rusted_io::turtle::parse_str(&document, false, None, &mut |quad: Quad| triples.push(quad.into_triple()))
        .unwrap_or_else(|error| panic!("Turtle invalide : {error}\n{text}"));
    triples
}
