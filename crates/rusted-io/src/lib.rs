//! Analyseurs et sérialiseurs RDF 1.2 de rusted-store.
//!
//! Formats pris en charge : N-Triples, N-Quads, Turtle, TriG (lecture et écriture) et
//! RDF/XML (lecture). La crate fournit aussi les mini-analyseurs XML et JSON utilisés
//! par les formats de résultats SPARQL.

#![forbid(unsafe_code)]

pub mod chars;
mod error;
pub mod json;
pub mod ntriples;
pub mod rdfxml;
pub mod serializer;
pub mod turtle;
pub mod xml;

pub use error::SyntaxError;

use rusted_model::Quad;
use std::fmt;
use std::path::Path;

/// Erreur de lecture d'un document : syntaxe ou entrée-sortie.
#[derive(Debug)]
pub enum ParseError {
    Syntax(SyntaxError),
    Io(std::io::Error),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Syntax(e) => e.fmt(f),
            ParseError::Io(e) => write!(f, "erreur d'entrée-sortie : {e}"),
        }
    }
}

impl std::error::Error for ParseError {}

impl From<SyntaxError> for ParseError {
    fn from(e: SyntaxError) -> Self {
        ParseError::Syntax(e)
    }
}

impl From<std::io::Error> for ParseError {
    fn from(e: std::io::Error) -> Self {
        ParseError::Io(e)
    }
}

/// Syntaxes concrètes RDF prises en charge.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RdfFormat {
    NTriples,
    NQuads,
    Turtle,
    TriG,
    RdfXml,
}

impl RdfFormat {
    /// Déduit le format d'une extension de fichier (sans le point).
    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension.to_ascii_lowercase().as_str() {
            "nt" => Some(RdfFormat::NTriples),
            "nq" => Some(RdfFormat::NQuads),
            "ttl" => Some(RdfFormat::Turtle),
            "trig" => Some(RdfFormat::TriG),
            "rdf" | "xml" | "owl" => Some(RdfFormat::RdfXml),
            _ => None,
        }
    }

    /// Déduit le format du nom d'un fichier.
    pub fn from_path(path: &Path) -> Option<Self> {
        path.extension().and_then(|e| e.to_str()).and_then(Self::from_extension)
    }

    /// Déduit le format d'un type de média (les paramètres sont ignorés).
    pub fn from_media_type(media_type: &str) -> Option<Self> {
        let essence = media_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        match essence.as_str() {
            "application/n-triples" | "text/plain" => Some(RdfFormat::NTriples),
            "application/n-quads" | "text/x-nquads" => Some(RdfFormat::NQuads),
            "text/turtle" | "application/x-turtle" => Some(RdfFormat::Turtle),
            "application/trig" | "application/x-trig" => Some(RdfFormat::TriG),
            "application/rdf+xml" | "application/xml" | "text/xml" => Some(RdfFormat::RdfXml),
            _ => None,
        }
    }

    /// Type de média IANA du format.
    pub fn media_type(self) -> &'static str {
        match self {
            RdfFormat::NTriples => "application/n-triples",
            RdfFormat::NQuads => "application/n-quads",
            RdfFormat::Turtle => "text/turtle",
            RdfFormat::TriG => "application/trig",
            RdfFormat::RdfXml => "application/rdf+xml",
        }
    }

    /// Extension de fichier usuelle.
    pub fn file_extension(self) -> &'static str {
        match self {
            RdfFormat::NTriples => "nt",
            RdfFormat::NQuads => "nq",
            RdfFormat::Turtle => "ttl",
            RdfFormat::TriG => "trig",
            RdfFormat::RdfXml => "rdf",
        }
    }

    /// Vrai si le format peut être écrit : RDF/XML n'est pris en charge qu'en lecture.
    pub fn supports_writing(self) -> bool {
        !matches!(self, RdfFormat::RdfXml)
    }

    /// Vrai si le format peut contenir des graphes nommés.
    pub fn supports_named_graphs(self) -> bool {
        matches!(self, RdfFormat::NQuads | RdfFormat::TriG)
    }

    /// Nom lisible du format.
    pub fn name(self) -> &'static str {
        match self {
            RdfFormat::NTriples => "N-Triples",
            RdfFormat::NQuads => "N-Quads",
            RdfFormat::Turtle => "Turtle",
            RdfFormat::TriG => "TriG",
            RdfFormat::RdfXml => "RDF/XML",
        }
    }
}

/// Analyse un document entièrement chargé en mémoire et transmet chaque quad à `sink`.
///
/// `base_iri` sert à résoudre les IRI relatives (Turtle, TriG, RDF/XML).
pub fn parse_str(
    format: RdfFormat,
    input: &str,
    base_iri: Option<&str>,
    sink: &mut dyn FnMut(Quad),
) -> Result<(), SyntaxError> {
    match format {
        RdfFormat::NTriples => ntriples::parse_str(input, false, sink),
        RdfFormat::NQuads => ntriples::parse_str(input, true, sink),
        RdfFormat::Turtle => turtle::parse_str(input, false, base_iri, sink).map(|_| ()),
        RdfFormat::TriG => turtle::parse_str(input, true, base_iri, sink).map(|_| ()),
        RdfFormat::RdfXml => rdfxml::parse_str(input, base_iri, sink),
    }
}

/// Échec d'une analyse sous borne de mémoire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundedParseError {
    /// Le document n'est pas valide.
    Syntax(SyntaxError),
    /// Les structures que l'analyse retient dépassent la borne.
    TooLarge,
}

/// Comme [`parse_str`], sans que l'analyse retienne plus de `max_bytes` octets (estimés)
/// de structures intermédiaires.
///
/// RDF/XML est analysé par l'arbre XML du document, qui occupe des dizaines de fois la
/// taille du texte — et bien davantage si le document déclare de longs espaces de noms,
/// que chaque élément recopie. Turtle et TriG ne retiennent que la table des préfixes
/// déclarés ; N-Triples et N-Quads ne retiennent rien.
pub fn parse_str_within(
    format: RdfFormat,
    input: &str,
    base_iri: Option<&str>,
    max_bytes: usize,
    sink: &mut dyn FnMut(Quad),
) -> Result<(), BoundedParseError> {
    match format {
        RdfFormat::NTriples => ntriples::parse_str(input, false, sink).map_err(BoundedParseError::Syntax),
        RdfFormat::NQuads => ntriples::parse_str(input, true, sink).map_err(BoundedParseError::Syntax),
        RdfFormat::Turtle => turtle::parse_str_within(input, false, base_iri, max_bytes, sink).map(|_| ()),
        RdfFormat::TriG => turtle::parse_str_within(input, true, base_iri, max_bytes, sink).map(|_| ()),
        RdfFormat::RdfXml => rdfxml::parse_str_within(input, base_iri, max_bytes, sink),
    }
}

/// Analyse un document et renvoie la liste de ses quads.
pub fn parse_to_vec(
    format: RdfFormat,
    input: &str,
    base_iri: Option<&str>,
) -> Result<Vec<Quad>, SyntaxError> {
    let mut quads = Vec::new();
    parse_str(format, input, base_iri, &mut |q| quads.push(q))?;
    Ok(quads)
}
