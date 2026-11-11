//! Résultats de requêtes : puits de résultats et formats d'échange SPARQL 1.2
//! (JSON, XML, CSV, TSV).
//!
//! L'évaluateur pousse ses résultats dans un [`ResultSink`] sous forme d'identifiants
//! de termes. Les écrivains JSON et XML sérialisent directement depuis le
//! dictionnaire, sans reconstruire de termes.

use crate::error::EvalError;
use crate::eval::cost::heap_block;
use rusted_io::json::{Json, JsonReader, write_json_string};
use rusted_io::xml;
use rusted_io::RdfFormat;
use rusted_io::serializer::QuadWriter;
use rusted_model::vocab::xsd;
use rusted_model::{
    BlankNode, Direction, GraphName, Literal, NamedNode, Quad, Subject, Term, Triple, write_escaped_iri,
    write_escaped_string,
};
use rusted_storage::TermDict;
use rusted_storage::id::{self, Id};
use std::fmt::Write as _;
use std::io::Write;

/// Destinataire des résultats d'une requête.
///
/// Un destinataire doit pouvoir changer de fil d'exécution (`Send`) : une requête
/// volumineuse est évaluée dans un fil créé pour elle (voir [`crate::with_stack`]).
pub trait ResultSink: Send {
    /// Début des résultats d'un `SELECT` : noms des variables projetées.
    fn start_solutions(&mut self, variables: &[String]) -> Result<(), EvalError>;
    /// Une solution : un identifiant par variable projetée, [`id::NONE`] si elle n'est
    /// pas liée. Renvoyer `false` arrête l'évaluation.
    fn solution(&mut self, dict: &TermDict<'_>, values: &[Id]) -> Result<bool, EvalError>;
    /// Résultat d'un `ASK`.
    fn boolean(&mut self, value: bool) -> Result<(), EvalError>;
    /// Début des résultats d'un `CONSTRUCT` ou d'un `DESCRIBE`.
    fn start_graph(&mut self) -> Result<(), EvalError>;
    /// Un triplet du graphe résultat. Renvoyer `false` arrête l'évaluation.
    fn triple(&mut self, dict: &TermDict<'_>, triple: [Id; 3]) -> Result<bool, EvalError>;
    /// Vrai si le puits accepte de recevoir plusieurs fois un même triplet.
    ///
    /// Un `CONSTRUCT` retient les triplets émis pour ne donner chacun qu'une fois.
    /// Quand le plafond de mémoire de la requête ne le permet plus, l'évaluation
    /// échoue — sauf si le puits accepte les répétitions : elle se poursuit alors
    /// sans dédoublonner. C'est le cas des puits qui écrivent un document RDF, où un
    /// triplet répété ne change pas le graphe décrit.
    fn accepts_repeated_triples(&self) -> bool {
        false
    }
    /// Mémoire, en octets estimés, que le puits conserve après ce qu'il a reçu.
    ///
    /// Elle compte dans la mémoire de travail de la requête, avec les structures de
    /// l'évaluation : au-delà du plafond, l'évaluation échoue
    /// ([`EvalError::MemoryLimit`]). Un puits qui écrit ses résultats au fil de l'eau
    /// ne conserve rien.
    fn retained_bytes(&self) -> u64 {
        0
    }
    /// Fin des résultats.
    fn finish(&mut self) -> Result<(), EvalError>;
}

/// Résultats d'une requête, en mémoire.
#[derive(Debug, Clone, PartialEq)]
pub enum QueryResults {
    Solutions { variables: Vec<String>, rows: Vec<Vec<Option<Term>>> },
    Boolean(bool),
    Graph(Vec<Triple>),
}

/// Puits qui conserve les résultats en mémoire.
///
/// Il déclare la mémoire qu'il occupe ([`ResultSink::retained_bytes`]) : sous un
/// plafond de mémoire, les résultats conservés comptent avec le reste de la requête.
#[derive(Default)]
pub struct CollectSink {
    results: Option<QueryResults>,
    /// Mémoire estimée des résultats conservés.
    bytes: u64,
    /// Capacité déjà comptée du vecteur des solutions ou des triplets.
    charged: usize,
}

/// Mémoire des blocs qu'un terme décodé alloue, hors le terme lui-même (compté avec
/// le vecteur ou la structure qui le porte).
fn term_heap_bytes(term: &Term) -> usize {
    match term {
        Term::NamedNode(node) => heap_block(node.as_str().len()),
        Term::BlankNode(node) => heap_block(node.as_str().len()),
        Term::Literal(literal) => {
            // Forme lexicale, puis étiquette de langue ou IRI du type ; un littéral
            // simple ne porte pas son type.
            let kind = match literal.language() {
                Some(language) => heap_block(language.len()),
                None if literal.is_simple() => 0,
                None => heap_block(literal.datatype().len()),
            };
            heap_block(literal.value().len()) + kind
        }
        Term::Triple(triple) => heap_block(std::mem::size_of::<Triple>()) + triple_heap_bytes(triple),
    }
}

/// Mémoire des blocs que les termes d'un triplet décodé allouent.
fn triple_heap_bytes(triple: &Triple) -> usize {
    let subject = match &triple.subject {
        Subject::NamedNode(node) => node.as_str().len(),
        Subject::BlankNode(node) => node.as_str().len(),
    };
    heap_block(subject) + heap_block(triple.predicate.as_str().len()) + term_heap_bytes(&triple.object)
}

/// Mémoire estimée d'un terme décodé.
pub(crate) fn term_bytes(term: &Term) -> usize {
    match term {
        Term::NamedNode(node) => 48 + node.as_str().len(),
        Term::BlankNode(node) => 48 + node.as_str().len(),
        Term::Literal(literal) => 96 + literal.value().len() + literal.datatype().len(),
        Term::Triple(triple) => 96 + triple_bytes(triple),
    }
}

fn triple_bytes(triple: &Triple) -> usize {
    let subject = match &triple.subject {
        Subject::NamedNode(node) => node.as_str().len(),
        Subject::BlankNode(node) => node.as_str().len(),
    };
    96 + subject + triple.predicate.as_str().len() + term_bytes(&triple.object)
}

impl CollectSink {
    pub fn new() -> Self {
        Self::default()
    }

    /// Compte `bytes` octets de blocs, et le vecteur des résultats pour sa capacité
    /// (`capacity` éléments de `unit` octets).
    fn grew(&mut self, bytes: usize, capacity: usize, unit: usize) {
        self.bytes = self.bytes.saturating_add(bytes as u64);
        if capacity > self.charged {
            self.bytes = self.bytes.saturating_add(((capacity - self.charged) as u64).saturating_mul(unit as u64));
            self.charged = capacity;
        }
    }

    /// Résultats reçus ; `None` si l'évaluation n'a rien annoncé.
    pub fn into_results(self) -> Option<QueryResults> {
        self.results
    }
}

/// Reconstruit un triplet du modèle, s'il est valide en RDF.
pub fn decode_triple(dict: &TermDict<'_>, [s, p, o]: [Id; 3]) -> Option<Triple> {
    let subject = dict.decode(s)?.into_subject()?;
    let Term::NamedNode(predicate) = dict.decode(p)? else { return None };
    let object = dict.decode(o)?;
    Some(Triple { subject, predicate, object })
}

impl ResultSink for CollectSink {
    fn start_solutions(&mut self, variables: &[String]) -> Result<(), EvalError> {
        self.results = Some(QueryResults::Solutions { variables: variables.to_vec(), rows: Vec::new() });
        Ok(())
    }

    fn solution(&mut self, dict: &TermDict<'_>, values: &[Id]) -> Result<bool, EvalError> {
        let row: Vec<Option<Term>> = values.iter().map(|&value| dict.decode(value)).collect();
        // Le bloc de la ligne et ceux de ses termes ; la liste des lignes, pour sa
        // capacité.
        let blocks = heap_block(row.len() * std::mem::size_of::<Option<Term>>())
            + row.iter().flatten().map(term_heap_bytes).sum::<usize>();
        if let Some(QueryResults::Solutions { rows, .. }) = &mut self.results {
            rows.push(row);
            let capacity = rows.capacity();
            self.grew(blocks, capacity, std::mem::size_of::<Vec<Option<Term>>>());
        }
        Ok(true)
    }

    fn boolean(&mut self, value: bool) -> Result<(), EvalError> {
        self.results = Some(QueryResults::Boolean(value));
        Ok(())
    }

    fn start_graph(&mut self) -> Result<(), EvalError> {
        self.results = Some(QueryResults::Graph(Vec::new()));
        Ok(())
    }

    fn triple(&mut self, dict: &TermDict<'_>, triple: [Id; 3]) -> Result<bool, EvalError> {
        if let Some(triple) = decode_triple(dict, triple) {
            // Les blocs des termes ; la liste des triplets, pour sa capacité.
            let blocks = triple_heap_bytes(&triple);
            if let Some(QueryResults::Graph(triples)) = &mut self.results {
                triples.push(triple);
                let capacity = triples.capacity();
                self.grew(blocks, capacity, std::mem::size_of::<Triple>());
            }
        }
        Ok(true)
    }

    fn retained_bytes(&self) -> u64 {
        self.bytes
    }

    fn finish(&mut self) -> Result<(), EvalError> {
        Ok(())
    }
}

/// Format des résultats de `SELECT` et `ASK`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultsFormat {
    Json,
    Xml,
    Csv,
    Tsv,
}

impl ResultsFormat {
    pub fn media_type(self) -> &'static str {
        match self {
            ResultsFormat::Json => "application/sparql-results+json",
            ResultsFormat::Xml => "application/sparql-results+xml",
            ResultsFormat::Csv => "text/csv; charset=utf-8",
            ResultsFormat::Tsv => "text/tab-separated-values; charset=utf-8",
        }
    }

    pub fn file_extension(self) -> &'static str {
        match self {
            ResultsFormat::Json => "srj",
            ResultsFormat::Xml => "srx",
            ResultsFormat::Csv => "csv",
            ResultsFormat::Tsv => "tsv",
        }
    }

    /// Format désigné par un type de média (paramètres ignorés).
    pub fn from_media_type(media_type: &str) -> Option<Self> {
        let essence = media_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        match essence.as_str() {
            "application/sparql-results+json" | "application/json" => Some(ResultsFormat::Json),
            "application/sparql-results+xml" | "application/xml" | "text/xml" => Some(ResultsFormat::Xml),
            "text/csv" => Some(ResultsFormat::Csv),
            "text/tab-separated-values" | "text/tsv" => Some(ResultsFormat::Tsv),
            _ => None,
        }
    }

    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension.to_ascii_lowercase().as_str() {
            "srj" | "json" => Some(ResultsFormat::Json),
            "srx" | "xml" => Some(ResultsFormat::Xml),
            "csv" => Some(ResultsFormat::Csv),
            "tsv" => Some(ResultsFormat::Tsv),
            _ => None,
        }
    }
}

const RESULTS_NS: &str = "http://www.w3.org/2005/sparql-results#";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const ITS_NS: &str = "http://www.w3.org/2005/11/its";

#[derive(PartialEq)]
enum Phase {
    Start,
    Solutions,
    Done,
}

/// Écrit en flux les résultats d'un `SELECT` ou d'un `ASK` dans l'un des formats de
/// résultats SPARQL.
pub struct ResultsWriter<W: Write> {
    out: W,
    format: ResultsFormat,
    variables: Vec<String>,
    buffer: String,
    phase: Phase,
    count: u64,
}

const FLUSH_THRESHOLD: usize = 1 << 16;

impl<W: Write> ResultsWriter<W> {
    pub fn new(out: W, format: ResultsFormat) -> Self {
        Self { out, format, variables: Vec::new(), buffer: String::new(), phase: Phase::Start, count: 0 }
    }

    /// Nombre de solutions écrites.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// Rend le flux sous-jacent.
    pub fn into_inner(self) -> W {
        self.out
    }

    fn flush_buffer(&mut self) -> Result<(), EvalError> {
        self.out.write_all(self.buffer.as_bytes())?;
        self.buffer.clear();
        Ok(())
    }
}

// Les écritures dans un `String` ne peuvent pas échouer : leur résultat est ignoré.

fn json_term(dict: &TermDict<'_>, term: Id, out: &mut String) {
    match id::kind(term) {
        id::KIND_IRI => {
            out.push_str("{\"type\":\"uri\",\"value\":");
            let _ = write_json_string(out, &dict.payload_str(term));
            out.push('}');
        }
        id::KIND_BNODE => {
            out.push_str("{\"type\":\"bnode\",\"value\":");
            let _ = write_json_string(out, &dict.bnode_label(term));
            out.push('}');
        }
        id::KIND_TRIPLE => {
            out.push_str("{\"type\":\"triple\",\"value\":{");
            if let Some(parts) = dict.triple_components(term) {
                for (name, part) in ["subject", "predicate", "object"].iter().zip(parts) {
                    if *name != "subject" {
                        out.push(',');
                    }
                    let _ = write!(out, "\"{name}\":");
                    json_term(dict, part, out);
                }
            }
            out.push_str("}}");
        }
        _ => {
            out.push_str("{\"type\":\"literal\",\"value\":");
            if let Some(lexical) = dict.lexical(term) {
                let _ = write_json_string(out, &lexical);
            } else {
                out.push_str("\"\"");
            }
            match id::kind(term) {
                id::KIND_STRING => {}
                id::KIND_LANG => {
                    if let Some((language, direction)) = dict.language(term) {
                        out.push_str(",\"xml:lang\":");
                        let _ = write_json_string(out, &language);
                        if let Some(direction) = direction {
                            let _ = write!(out, ",\"its:dir\":\"{}\"", direction.as_str());
                        }
                    }
                }
                _ => {
                    if let Some(datatype) = dict.datatype_iri(term) {
                        out.push_str(",\"datatype\":");
                        let _ = write_json_string(out, &datatype);
                    }
                }
            }
            out.push('}');
        }
    }
}

fn xml_term(dict: &TermDict<'_>, term: Id, out: &mut String) {
    match id::kind(term) {
        id::KIND_IRI => {
            out.push_str("<uri>");
            let _ = xml::escape_text(out, &dict.payload_str(term));
            out.push_str("</uri>");
        }
        id::KIND_BNODE => {
            out.push_str("<bnode>");
            let _ = xml::escape_text(out, &dict.bnode_label(term));
            out.push_str("</bnode>");
        }
        id::KIND_TRIPLE => {
            out.push_str("<triple>");
            if let Some(parts) = dict.triple_components(term) {
                for (name, part) in ["subject", "predicate", "object"].iter().zip(parts) {
                    let _ = write!(out, "<{name}>");
                    xml_term(dict, part, out);
                    let _ = write!(out, "</{name}>");
                }
            }
            out.push_str("</triple>");
        }
        _ => {
            out.push_str("<literal");
            match id::kind(term) {
                id::KIND_STRING => {}
                id::KIND_LANG => {
                    if let Some((language, direction)) = dict.language(term) {
                        out.push_str(" xml:lang=\"");
                        let _ = xml::escape_attribute(out, &language);
                        out.push('"');
                        if let Some(direction) = direction {
                            let _ = write!(
                                out,
                                " xmlns:its=\"{ITS_NS}\" its:version=\"2.0\" its:dir=\"{}\"",
                                direction.as_str()
                            );
                        }
                    }
                }
                _ => {
                    if let Some(datatype) = dict.datatype_iri(term) {
                        out.push_str(" datatype=\"");
                        let _ = xml::escape_attribute(out, &datatype);
                        out.push('"');
                    }
                }
            }
            out.push('>');
            if let Some(lexical) = dict.lexical(term) {
                let _ = xml::escape_text(out, &lexical);
            }
            out.push_str("</literal>");
        }
    }
}

/// Écrit un terme en syntaxe N-Triples (également valide en Turtle).
pub fn write_term(dict: &TermDict<'_>, term: Id, out: &mut String) {
    match id::kind(term) {
        id::KIND_IRI => {
            out.push('<');
            let _ = write_escaped_iri(out, &dict.payload_str(term));
            out.push('>');
        }
        id::KIND_BNODE => {
            out.push_str("_:");
            out.push_str(&dict.bnode_label(term));
        }
        id::KIND_TRIPLE => {
            out.push_str("<<( ");
            if let Some(parts) = dict.triple_components(term) {
                for part in parts {
                    write_term(dict, part, out);
                    out.push(' ');
                }
            }
            out.push_str(")>>");
        }
        0 => {}
        _ => {
            out.push('"');
            if let Some(lexical) = dict.lexical(term) {
                let _ = write_escaped_string(out, &lexical);
            }
            out.push('"');
            match id::kind(term) {
                id::KIND_STRING => {}
                id::KIND_LANG => {
                    if let Some((language, direction)) = dict.language(term) {
                        out.push('@');
                        out.push_str(&language);
                        if let Some(direction) = direction {
                            out.push_str("--");
                            out.push_str(direction.as_str());
                        }
                    }
                }
                _ => {
                    if let Some(datatype) = dict.datatype_iri(term) {
                        out.push_str("^^<");
                        let _ = write_escaped_iri(out, &datatype);
                        out.push('>');
                    }
                }
            }
        }
    }
}

fn csv_field(field: &str, out: &mut String) {
    if field.contains(['"', ',', '\n', '\r']) {
        out.push('"');
        for c in field.chars() {
            if c == '"' {
                out.push('"');
            }
            out.push(c);
        }
        out.push('"');
    } else {
        out.push_str(field);
    }
}

fn csv_term(dict: &TermDict<'_>, term: Id, out: &mut String) {
    match id::kind(term) {
        0 => {}
        id::KIND_IRI => csv_field(&dict.payload_str(term), out),
        id::KIND_BNODE => {
            out.push_str("_:");
            out.push_str(&dict.bnode_label(term));
        }
        id::KIND_TRIPLE => {
            let mut text = String::new();
            write_term(dict, term, &mut text);
            csv_field(&text, out);
        }
        _ => {
            if let Some(lexical) = dict.lexical(term) {
                csv_field(&lexical, out);
            }
        }
    }
}

impl<W: Write + Send> ResultSink for ResultsWriter<W> {
    fn start_solutions(&mut self, variables: &[String]) -> Result<(), EvalError> {
        self.variables = variables.to_vec();
        self.phase = Phase::Solutions;
        let out = &mut self.buffer;
        match self.format {
            ResultsFormat::Json => {
                out.push_str("{\"head\":{\"vars\":[");
                for (i, variable) in variables.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    let _ = write_json_string(out, variable);
                }
                out.push_str("]},\"results\":{\"bindings\":[");
            }
            ResultsFormat::Xml => {
                let _ = write!(out, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<sparql xmlns=\"{RESULTS_NS}\">\n<head>");
                for variable in variables {
                    out.push_str("<variable name=\"");
                    let _ = xml::escape_attribute(out, variable);
                    out.push_str("\"/>");
                }
                out.push_str("</head>\n<results>\n");
            }
            ResultsFormat::Csv => {
                for (i, variable) in variables.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    csv_field(variable, out);
                }
                out.push_str("\r\n");
            }
            ResultsFormat::Tsv => {
                for (i, variable) in variables.iter().enumerate() {
                    if i > 0 {
                        out.push('\t');
                    }
                    out.push('?');
                    out.push_str(variable);
                }
                out.push('\n');
            }
        }
        Ok(())
    }

    fn solution(&mut self, dict: &TermDict<'_>, values: &[Id]) -> Result<bool, EvalError> {
        let out = &mut self.buffer;
        match self.format {
            ResultsFormat::Json => {
                out.push_str(if self.count == 0 { "\n{" } else { ",\n{" });
                let mut first = true;
                for (variable, &value) in self.variables.iter().zip(values) {
                    if value == id::NONE {
                        continue;
                    }
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    let _ = write_json_string(out, variable);
                    out.push(':');
                    json_term(dict, value, out);
                }
                out.push('}');
            }
            ResultsFormat::Xml => {
                out.push_str("<result>");
                for (variable, &value) in self.variables.iter().zip(values) {
                    if value == id::NONE {
                        continue;
                    }
                    out.push_str("<binding name=\"");
                    let _ = xml::escape_attribute(out, variable);
                    out.push_str("\">");
                    xml_term(dict, value, out);
                    out.push_str("</binding>");
                }
                out.push_str("</result>\n");
            }
            ResultsFormat::Csv => {
                for (i, &value) in values.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    csv_term(dict, value, out);
                }
                out.push_str("\r\n");
            }
            ResultsFormat::Tsv => {
                for (i, &value) in values.iter().enumerate() {
                    if i > 0 {
                        out.push('\t');
                    }
                    write_term(dict, value, out);
                }
                out.push('\n');
            }
        }
        self.count += 1;
        if self.buffer.len() >= FLUSH_THRESHOLD {
            self.flush_buffer()?;
        }
        Ok(true)
    }

    fn boolean(&mut self, value: bool) -> Result<(), EvalError> {
        self.phase = Phase::Done;
        let out = &mut self.buffer;
        match self.format {
            ResultsFormat::Json => {
                let _ = write!(out, "{{\"head\":{{}},\"boolean\":{value}}}\n");
            }
            ResultsFormat::Xml => {
                let _ = write!(
                    out,
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<sparql xmlns=\"{RESULTS_NS}\">\n<head/>\n<boolean>{value}</boolean>\n</sparql>\n"
                );
            }
            // Les formats tabulaires ne prévoient pas les résultats booléens : on écrit
            // la valeur seule, comme le font les principaux moteurs.
            ResultsFormat::Csv | ResultsFormat::Tsv => {
                let _ = write!(out, "{value}\n");
            }
        }
        self.flush_buffer()
    }

    fn start_graph(&mut self) -> Result<(), EvalError> {
        Err(EvalError::Unsupported(
            "un graphe résultat (CONSTRUCT, DESCRIBE) ne s'écrit pas dans un format de résultats de SELECT".to_owned(),
        ))
    }

    fn triple(&mut self, _: &TermDict<'_>, _: [Id; 3]) -> Result<bool, EvalError> {
        self.start_graph().map(|()| false)
    }

    fn finish(&mut self) -> Result<(), EvalError> {
        if self.phase == Phase::Solutions {
            match self.format {
                ResultsFormat::Json => self.buffer.push_str("\n]}}\n"),
                ResultsFormat::Xml => self.buffer.push_str("</results>\n</sparql>\n"),
                ResultsFormat::Csv | ResultsFormat::Tsv => {}
            }
        }
        self.phase = Phase::Done;
        self.flush_buffer()?;
        self.out.flush()?;
        Ok(())
    }
}

/// Écrit le graphe résultat d'un `CONSTRUCT` ou d'un `DESCRIBE` dans un format RDF.
pub struct GraphResultsWriter<W: Write> {
    writer: Option<QuadWriter<W>>,
    count: u64,
}

impl<W: Write> GraphResultsWriter<W> {
    pub fn new(out: W, format: RdfFormat, prefixes: &[(String, String)]) -> Self {
        Self { writer: Some(QuadWriter::new(out, format, prefixes)), count: 0 }
    }

    /// Nombre de triplets écrits.
    pub fn count(&self) -> u64 {
        self.count
    }
}

impl<W: Write + Send> ResultSink for GraphResultsWriter<W> {
    fn accepts_repeated_triples(&self) -> bool {
        true
    }

    fn start_solutions(&mut self, _: &[String]) -> Result<(), EvalError> {
        Err(EvalError::Unsupported(
            "des solutions (SELECT) ne s'écrivent pas dans un format de graphe RDF".to_owned(),
        ))
    }

    fn solution(&mut self, _: &TermDict<'_>, _: &[Id]) -> Result<bool, EvalError> {
        self.start_solutions(&[]).map(|()| false)
    }

    fn boolean(&mut self, _: bool) -> Result<(), EvalError> {
        Err(EvalError::Unsupported(
            "un résultat booléen (ASK) ne s'écrit pas dans un format de graphe RDF".to_owned(),
        ))
    }

    fn start_graph(&mut self) -> Result<(), EvalError> {
        Ok(())
    }

    fn triple(&mut self, dict: &TermDict<'_>, triple: [Id; 3]) -> Result<bool, EvalError> {
        if let (Some(writer), Some(triple)) = (&mut self.writer, decode_triple(dict, triple)) {
            writer.write_quad(&Quad {
                subject: triple.subject,
                predicate: triple.predicate,
                object: triple.object,
                graph_name: GraphName::DefaultGraph,
            })?;
            self.count += 1;
        }
        Ok(true)
    }

    fn finish(&mut self) -> Result<(), EvalError> {
        if let Some(writer) = self.writer.take() {
            let mut out = writer.finish()?;
            out.flush()?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------
// Lecture
// ---------------------------------------------------------------------------------

fn literal(value: &str, language: Option<&str>, direction: Option<&str>, datatype: Option<&str>) -> Result<Term, String> {
    let literal = match (language, datatype) {
        (Some(language), _) if !language.is_empty() => {
            let direction = match direction {
                None | Some("") => None,
                Some(d) => Some(Direction::parse(d).ok_or_else(|| format!("direction de base invalide : {d}"))?),
            };
            Literal::new_lang_dir(value, language, direction).map_err(|e| e.to_string())?
        }
        (_, Some(datatype)) => {
            Literal::new_typed(value, NamedNode::new(datatype).map_err(|e| format!("type de données invalide : {e}"))?)
        }
        _ => Literal::new_simple(value),
    };
    Ok(Term::Literal(literal))
}

fn named_node(iri: &str) -> Result<NamedNode, String> {
    // Les fichiers de résultats peuvent contenir des IRI relatives : on les garde
    // telles quelles.
    Ok(NamedNode::new_unchecked(iri))
}

fn triple_term(subject: Term, predicate: Term, object: Term) -> Result<Term, String> {
    let subject: Subject = subject.into_subject().ok_or("sujet de terme-triplet invalide")?;
    let Term::NamedNode(predicate) = predicate else {
        return Err("prédicat de terme-triplet invalide".to_owned());
    };
    Ok(Term::Triple(Box::new(Triple { subject, predicate, object })))
}

fn json_term_value(value: &Json) -> Result<Term, String> {
    let kind = value.get("type").and_then(Json::as_str).ok_or("membre « type » manquant")?;
    let content = value.get("value").ok_or("membre « value » manquant")?;
    match kind {
        "uri" => Ok(Term::NamedNode(named_node(content.as_str().ok_or("IRI attendue")?)?)),
        "bnode" => Ok(Term::BlankNode(BlankNode::new_unchecked(content.as_str().ok_or("étiquette attendue")?))),
        "literal" | "typed-literal" => literal(
            content.as_str().ok_or("forme lexicale attendue")?,
            value.get("xml:lang").and_then(Json::as_str),
            value.get("its:dir").and_then(Json::as_str),
            value.get("datatype").and_then(Json::as_str),
        ),
        "triple" => {
            let part = |long: &str, short: &str| {
                content.get(long).or_else(|| content.get(short)).ok_or_else(|| format!("membre « {long} » manquant"))
            };
            triple_term(
                json_term_value(part("subject", "s")?)?,
                json_term_value(part("predicate", "p")?)?,
                json_term_value(part("object", "o")?)?,
            )
        }
        other => Err(format!("type de terme inconnu : {other}")),
    }
}

/// Échec de la lecture de résultats sous plafond de mémoire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultsReadError {
    /// Le document n'est pas un résultat SPARQL valide.
    Invalid(String),
    /// Les résultats décodés ne tiennent pas dans la mémoire accordée.
    TooLarge,
}

impl std::fmt::Display for ResultsReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResultsReadError::Invalid(message) => f.write_str(message),
            ResultsReadError::TooLarge => f.write_str("résultats trop volumineux pour la mémoire disponible"),
        }
    }
}

impl From<String> for ResultsReadError {
    fn from(message: String) -> Self {
        ResultsReadError::Invalid(message)
    }
}

impl From<&str> for ResultsReadError {
    fn from(message: &str) -> Self {
        ResultsReadError::Invalid(message.to_owned())
    }
}

impl From<rusted_io::SyntaxError> for ResultsReadError {
    fn from(error: rusted_io::SyntaxError) -> Self {
        ResultsReadError::Invalid(error.to_string())
    }
}

/// Mémoire estimée d'une solution décodée, hors termes : son vecteur et sa case dans
/// la liste des solutions (qui croît par doublement).
const SOLUTION_BYTES: usize = 64;
/// Mémoire estimée d'un nom de variable, hors texte (le nom est retenu deux fois : dans
/// la liste des colonnes et dans leur index).
const VARIABLE_BYTES: usize = 96;

/// Mémoire estimée d'une solution décodée.
pub(crate) fn solution_bytes(row: &[Option<Term>]) -> usize {
    SOLUTION_BYTES
        + row.iter().map(|term| std::mem::size_of::<Option<Term>>() + term.as_ref().map_or(0, term_bytes)).sum::<usize>()
}

/// Solutions en cours de lecture : colonnes, lignes, et mémoire qu'elles occupent.
///
/// La mémoire est comptée avant d'être prise : ni un en-tête très large suivi de
/// nombreuses solutions vides, ni des termes très longs ne peuvent faire dépasser la
/// borne, quelle que soit la taille du document.
struct SolutionsReader {
    /// Colonnes : celles de l'en-tête s'il a été lu, sinon celles rencontrées.
    names: Vec<String>,
    index: std::collections::HashMap<String, usize>,
    /// Vrai une fois l'en-tête lu.
    declared: bool,
    rows: Vec<Vec<Option<Term>>>,
    used: u64,
    limit: u64,
}

impl SolutionsReader {
    fn new(limit: u64) -> Self {
        Self { names: Vec::new(), index: Default::default(), declared: false, rows: Vec::new(), used: 0, limit }
    }

    fn charge(&mut self, bytes: usize) -> Result<(), ResultsReadError> {
        self.used = self.used.saturating_add(bytes as u64);
        if self.used > self.limit { Err(ResultsReadError::TooLarge) } else { Ok(()) }
    }

    /// Déclare les variables de l'en-tête. Si des solutions ont déjà été lues (en-tête
    /// placé après elles), leurs colonnes sont remises dans l'ordre déclaré.
    fn declare(&mut self, variables: Vec<String>) -> Result<(), ResultsReadError> {
        self.charge(variables.iter().map(|name| VARIABLE_BYTES + 2 * name.len()).sum())?;
        let mut index = std::collections::HashMap::with_capacity(variables.len());
        for (position, name) in variables.iter().enumerate() {
            index.entry(name.clone()).or_insert(position);
        }
        let mut target = Vec::with_capacity(self.names.len());
        for name in &self.names {
            match index.get(name) {
                Some(&position) => target.push(position),
                None => return Err(format!("variable non déclarée : {name}").into()),
            }
        }
        let width = variables.len();
        let wider: usize = self.rows.iter().map(|row| width.saturating_sub(row.len())).sum();
        self.charge(wider * std::mem::size_of::<Option<Term>>())?;
        for row in &mut self.rows {
            let mut ordered = vec![None; width];
            for (from, term) in std::mem::take(row).into_iter().enumerate() {
                if term.is_some() {
                    ordered[target[from]] = term;
                }
            }
            *row = ordered;
        }
        self.names = variables;
        self.index = index;
        self.declared = true;
        Ok(())
    }

    /// Commence une solution.
    fn start(&mut self) -> Result<Vec<Option<Term>>, ResultsReadError> {
        self.charge(SOLUTION_BYTES + self.names.len() * std::mem::size_of::<Option<Term>>())?;
        Ok(vec![None; self.names.len()])
    }

    /// Lie une variable dans la solution `row`.
    fn bind(&mut self, row: &mut Vec<Option<Term>>, name: &str, term: Term) -> Result<(), ResultsReadError> {
        let position = match self.index.get(name) {
            Some(&position) => position,
            None if self.declared => return Err(format!("variable non déclarée : {name}").into()),
            None => {
                self.charge(VARIABLE_BYTES + 2 * name.len())?;
                self.names.push(name.to_owned());
                self.index.insert(name.to_owned(), self.names.len() - 1);
                self.names.len() - 1
            }
        };
        if row.len() <= position {
            self.charge((position + 1 - row.len()) * std::mem::size_of::<Option<Term>>())?;
            row.resize(position + 1, None);
        }
        self.charge(term_bytes(&term))?;
        row[position] = Some(term);
        Ok(())
    }

    fn finish(mut self) -> Result<QueryResults, ResultsReadError> {
        if !self.declared {
            // Sans en-tête, aucune variable n'est déclarée.
            if let Some(name) = self.names.first() {
                return Err(format!("variable non déclarée : {name}").into());
            }
        }
        let width = self.names.len();
        for row in &mut self.rows {
            row.resize(width, None);
        }
        Ok(QueryResults::Solutions { variables: self.names, rows: self.rows })
    }
}

/// Lit des résultats au format SPARQL Results JSON.
pub fn read_json_results(input: &str) -> Result<QueryResults, String> {
    read_json_results_within(input, u64::MAX).map_err(|error| error.to_string())
}

/// Lit des résultats au format SPARQL Results JSON sans demander plus de
/// `memory_limit` octets (estimés) en plus du texte.
///
/// Le document est parcouru pas à pas : chaque solution est décodée puis son arbre
/// JSON est abandonné, et les solutions décodées sont comptées avant d'être retenues.
/// La mémoire demandée ne dépend donc que des résultats produits, et non de la forme
/// du document.
pub fn read_json_results_within(input: &str, memory_limit: u64) -> Result<QueryResults, ResultsReadError> {
    let mut reader = JsonReader::new(input);
    // Un quart pour l'arbre de la solution en cours de décodage, le reste pour les
    // solutions décodées.
    reader.set_tree_limit(memory_limit / 4);
    match json_results(&mut reader, memory_limit - memory_limit / 4) {
        Err(ResultsReadError::Invalid(_)) if reader.tree_limit_exceeded() => Err(ResultsReadError::TooLarge),
        outcome => outcome,
    }
}

fn json_results(reader: &mut JsonReader<'_>, memory_limit: u64) -> Result<QueryResults, ResultsReadError> {
    const NO_BINDINGS: &str = "membre « results.bindings » manquant";
    if !reader.enter_object()? {
        reader.skip()?;
        reader.finish()?;
        return Err(NO_BINDINGS.into());
    }
    let mut solutions = SolutionsReader::new(memory_limit);
    let mut boolean = None;
    let (mut head_seen, mut results_seen, mut bindings_seen) = (false, false, false);
    while let Some(key) = reader.next_member()? {
        match key.as_str() {
            "boolean" if boolean.is_none() => {
                boolean = Some(reader.value()?.as_bool().ok_or("booléen attendu")?);
            }
            "head" if !head_seen => {
                head_seen = true;
                let mut variables = Vec::new();
                let mut vars_seen = false;
                if reader.enter_object()? {
                    while let Some(key) = reader.next_member()? {
                        if key == "vars" && !vars_seen && reader.enter_array()? {
                            vars_seen = true;
                            while reader.next_element()? {
                                if let Json::String(name) = reader.value()? {
                                    // Comptée ici, la liste ne peut pas grossir sans borne.
                                    solutions.charge(VARIABLE_BYTES + name.len())?;
                                    variables.push(name);
                                }
                            }
                        } else {
                            reader.skip()?;
                        }
                    }
                } else {
                    reader.skip()?;
                }
                solutions.declare(variables)?;
            }
            "results" if !results_seen => {
                results_seen = true;
                if !reader.enter_object()? {
                    reader.skip()?;
                    continue;
                }
                while let Some(key) = reader.next_member()? {
                    if key == "bindings" && !bindings_seen && reader.enter_array()? {
                        bindings_seen = true;
                        while reader.next_element()? {
                            let binding = reader.value()?;
                            let members = binding.as_object().ok_or("solution : objet attendu")?;
                            let mut row = solutions.start()?;
                            for (name, value) in members {
                                let term = json_term_value(value)?;
                                solutions.bind(&mut row, name, term)?;
                            }
                            solutions.rows.push(row);
                        }
                    } else {
                        reader.skip()?;
                    }
                }
            }
            _ => reader.skip()?,
        }
    }
    reader.finish()?;
    if let Some(value) = boolean {
        return Ok(QueryResults::Boolean(value));
    }
    if !bindings_seen {
        return Err(NO_BINDINGS.into());
    }
    solutions.finish()
}

fn xml_term_value(element: &xml::Element) -> Result<Term, String> {
    match element.local.as_str() {
        "uri" => Ok(Term::NamedNode(named_node(element.text().trim())?)),
        "bnode" => Ok(Term::BlankNode(BlankNode::new_unchecked(element.text().trim()))),
        "literal" => {
            let text = element.text();
            literal(&text, element.attr(XML_NS, "lang"), element.attr(ITS_NS, "dir"), element.attr("", "datatype"))
        }
        "triple" => {
            let part = |name: &str| -> Result<Term, String> {
                let wrapper = element
                    .child_elements()
                    .find(|e| e.local == name)
                    .ok_or_else(|| format!("élément <{name}> manquant"))?;
                let inner = wrapper.child_elements().next().ok_or_else(|| format!("élément <{name}> vide"))?;
                xml_term_value(inner)
            };
            triple_term(part("subject")?, part("predicate")?, part("object")?)
        }
        other => Err(format!("élément de terme inconnu : <{other}>")),
    }
}

/// Lit des résultats au format SPARQL Results XML.
pub fn read_xml_results(input: &str) -> Result<QueryResults, String> {
    read_xml_results_within(input, u64::MAX).map_err(|error| error.to_string())
}

/// Décode une solution `<result>` et l'ajoute aux solutions lues.
fn xml_solution(solutions: &mut SolutionsReader, result: &xml::Element) -> Result<(), ResultsReadError> {
    let mut row = solutions.start()?;
    for binding in result.child_elements().filter(|e| e.local == "binding") {
        let name = binding.attr("", "name").ok_or("attribut « name » manquant")?;
        let inner = binding.child_elements().next().ok_or("liaison vide")?;
        let term = xml_term_value(inner)?;
        solutions.bind(&mut row, name, term)?;
    }
    solutions.rows.push(row);
    Ok(())
}

/// Lit des résultats au format SPARQL Results XML sans demander plus de `memory_limit`
/// octets (estimés) en plus du texte.
///
/// Les solutions sont décodées au fil de l'analyse : l'arbre XML d'une solution est
/// abandonné dès qu'elle est décodée, et celui du reste du document est borné. La
/// mémoire demandée ne dépend donc que des résultats produits (voir
/// [`read_json_results_within`]).
pub fn read_xml_results_within(input: &str, memory_limit: u64) -> Result<QueryResults, ResultsReadError> {
    // Un quart pour l'arbre XML (la solution en cours et ce qui n'est pas une
    // solution), le reste pour les solutions décodées.
    let tree_limit = usize::try_from(memory_limit / 4).unwrap_or(usize::MAX);
    let mut solutions = SolutionsReader::new(memory_limit - memory_limit / 4);
    let mut boolean = None;
    let mut head_seen = false;
    let mut too_large = false;
    let mut filter = |ancestors: &[&str], element: xml::Element| -> Result<Option<xml::Element>, String> {
        let outcome: Result<(), ResultsReadError> = match (ancestors, element.local.as_str()) {
            (["sparql"], "head") if !head_seen => {
                head_seen = true;
                let mut variables = Vec::new();
                let mut names = element.child_elements().filter(|e| e.local == "variable").map(|e| e.attr("", "name"));
                names.try_for_each(|name| {
                    variables.push(name.ok_or("attribut « name » manquant")?.to_owned());
                    Ok::<(), ResultsReadError>(())
                })
                .and_then(|()| solutions.declare(variables))
            }
            (["sparql"], "boolean") if boolean.is_none() => match element.text().trim() {
                "true" => {
                    boolean = Some(true);
                    Ok(())
                }
                "false" => {
                    boolean = Some(false);
                    Ok(())
                }
                other => Err(format!("booléen invalide : {other}").into()),
            },
            (["sparql", "results"], "result") => xml_solution(&mut solutions, &element),
            _ => return Ok(Some(element)),
        };
        match outcome {
            Ok(()) => Ok(None),
            Err(error) => {
                too_large = error == ResultsReadError::TooLarge;
                Err(error.to_string())
            }
        }
    };
    let root = match xml::parse_bounded(input, tree_limit, Some(&mut filter)) {
        Ok(root) => root,
        Err(xml::BoundedError::TooLarge) => return Err(ResultsReadError::TooLarge),
        Err(xml::BoundedError::Syntax(_)) if too_large => return Err(ResultsReadError::TooLarge),
        Err(xml::BoundedError::Syntax(error)) => return Err(error.into()),
    };
    if root.local != "sparql" {
        return Err("élément racine <sparql> attendu".into());
    }
    if let Some(value) = boolean {
        return Ok(QueryResults::Boolean(value));
    }
    if !root.child_elements().any(|e| e.local == "results") {
        return Err("élément <results> manquant".into());
    }
    solutions.finish()
}

fn tsv_term(cell: &str) -> Result<Option<Term>, String> {
    let cell = cell.trim_matches(' ');
    if cell.is_empty() {
        return Ok(None);
    }
    let typed = |datatype: &str| Term::Literal(Literal::new_typed(cell, NamedNode::new_unchecked(datatype)));
    Ok(Some(match cell.as_bytes()[0] {
        b'<' | b'_' | b'"' => rusted_io::ntriples::parse_term(cell).map_err(|e| e.to_string())?,
        _ if cell == "true" || cell == "false" => typed(xsd::BOOLEAN),
        _ if rusted_model::xsd::is_integer_lexical(cell) => typed(xsd::INTEGER),
        _ if rusted_model::xsd::Decimal::parse(cell).is_some() => typed(xsd::DECIMAL),
        _ if rusted_model::xsd::parse_double(cell).is_some() => typed(xsd::DOUBLE),
        _ => return Err(format!("terme TSV invalide : {cell}")),
    }))
}

/// Lit des résultats au format SPARQL Results TSV.
pub fn read_tsv_results(input: &str) -> Result<QueryResults, String> {
    let mut lines = input.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line));
    let header = lines.next().ok_or("en-tête manquant")?;
    let variables: Vec<String> = if header.is_empty() {
        Vec::new()
    } else {
        header.split('\t').map(|v| v.trim().trim_start_matches(['?', '$']).to_owned()).collect()
    };
    let mut rows = Vec::new();
    let lines: Vec<&str> = lines.collect();
    for (index, line) in lines.iter().enumerate() {
        if line.is_empty() && (index + 1 == lines.len() || !variables.is_empty() && variables.len() > 1) {
            // Ligne vide finale, ou ligne vide d'un résultat à plusieurs colonnes.
            if index + 1 == lines.len() {
                continue;
            }
        }
        let mut row = Vec::with_capacity(variables.len());
        for cell in line.split('\t') {
            row.push(tsv_term(cell)?);
        }
        row.resize(variables.len(), None);
        rows.push(row);
    }
    Ok(QueryResults::Solutions { variables, rows })
}

/// Découpe un document CSV (RFC 4180) en lignes de champs.
pub fn read_csv_rows(input: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut chars = input.chars().peekable();
    let mut quoted = false;
    let mut any = false;
    while let Some(c) = chars.next() {
        any = true;
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            ',' => row.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                any = false;
            }
            _ => field.push(c),
        }
    }
    if any {
        row.push(field);
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusted_storage::Dictionary;

    fn sample(format: ResultsFormat) -> String {
        let (dictionary, _writer) = Dictionary::new();
        let dict = TermDict::new(&dictionary);
        let mut writer = ResultsWriter::new(Vec::new(), format);
        writer.start_solutions(&["x".to_owned(), "y".to_owned()]).unwrap();
        let s = dict.iri("http://example.org/s");
        let p = dict.iri("http://example.org/p");
        let rows = [
            [s, dict.lang_literal("ch\"at,\n", "fr", None)],
            [dict.fresh_bnode(), dict.integer(42)],
            [id::NONE, dict.lang_literal("abc", "ar", Some(Direction::Rtl))],
            [dict.triple(s, p, dict.simple_literal("o\t<&>")), dict.typed_literal("1.5", xsd::DECIMAL)],
        ];
        for row in rows {
            assert!(writer.solution(&dict, &row).unwrap());
        }
        writer.finish().unwrap();
        String::from_utf8(writer.into_inner()).unwrap()
    }

    fn expected() -> Vec<Vec<Option<Term>>> {
        let s = NamedNode::new_unchecked("http://example.org/s");
        let p = NamedNode::new_unchecked("http://example.org/p");
        vec![
            vec![Some(s.clone().into()), Some(Literal::new_lang("ch\"at,\n", "fr").unwrap().into())],
            vec![
                Some(BlankNode::new_unchecked("q1").into()),
                Some(Literal::new_typed("42", NamedNode::new_unchecked(xsd::INTEGER)).into()),
            ],
            vec![None, Some(Literal::new_lang_dir("abc", "ar", Some(Direction::Rtl)).unwrap().into())],
            vec![
                Some(Term::Triple(Box::new(Triple {
                    subject: s.into(),
                    predicate: p,
                    object: Literal::new_simple("o\t<&>").into(),
                }))),
                Some(Literal::new_typed("1.5", NamedNode::new_unchecked(xsd::DECIMAL)).into()),
            ],
        ]
    }

    #[test]
    fn json_round_trip() {
        let text = sample(ResultsFormat::Json);
        let QueryResults::Solutions { variables, rows } = read_json_results(&text).unwrap() else { panic!() };
        assert_eq!(variables, ["x", "y"]);
        assert_eq!(rows, expected());
    }

    #[test]
    fn xml_round_trip() {
        let text = sample(ResultsFormat::Xml);
        let QueryResults::Solutions { variables, rows } = read_xml_results(&text).unwrap() else { panic!() };
        assert_eq!(variables, ["x", "y"]);
        assert_eq!(rows, expected());
    }

    #[test]
    fn tsv_round_trip() {
        let text = sample(ResultsFormat::Tsv);
        assert!(text.starts_with("?x\t?y\n"));
        let QueryResults::Solutions { variables, rows } = read_tsv_results(&text).unwrap() else { panic!() };
        assert_eq!(variables, ["x", "y"]);
        assert_eq!(rows, expected());
    }

    #[test]
    fn csv_output() {
        let text = sample(ResultsFormat::Csv);
        let rows = read_csv_rows(&text);
        assert_eq!(rows[0], ["x", "y"]);
        assert_eq!(rows[1], ["http://example.org/s", "ch\"at,\n"]);
        assert_eq!(rows[2], ["_:q1", "42"]);
        assert_eq!(rows[3], ["", "abc"]);
        assert_eq!(rows[4][1], "1.5");
        assert!(rows[4][0].starts_with("<<( <http://example.org/s>"));
        assert_eq!(rows.len(), 5);
    }

    #[test]
    fn booleans() {
        for (format, needle) in [(ResultsFormat::Json, "\"boolean\":true"), (ResultsFormat::Xml, "<boolean>true</boolean>")] {
            let mut writer = ResultsWriter::new(Vec::new(), format);
            writer.boolean(true).unwrap();
            writer.finish().unwrap();
            let text = String::from_utf8(writer.into_inner()).unwrap();
            assert!(text.contains(needle), "{text}");
            let parsed = match format {
                ResultsFormat::Json => read_json_results(&text),
                _ => read_xml_results(&text),
            };
            assert_eq!(parsed.unwrap(), QueryResults::Boolean(true));
        }
    }

    /// Lit `text` dans le format indiqué, sous une borne de mémoire.
    fn read_within(format: ResultsFormat, text: &str, limit: u64) -> Result<QueryResults, ResultsReadError> {
        match format {
            ResultsFormat::Json => read_json_results_within(text, limit),
            _ => read_xml_results_within(text, limit),
        }
    }

    #[test]
    fn bounded_readers_agree_with_unbounded_ones() {
        for format in [ResultsFormat::Json, ResultsFormat::Xml] {
            let text = sample(format);
            let QueryResults::Solutions { rows, .. } = read_within(format, &text, 64 << 10).unwrap() else { panic!() };
            assert_eq!(rows, expected(), "{format:?}");
            // Sous une borne trop basse pour ces quatre solutions, la lecture s'arrête.
            assert_eq!(read_within(format, &text, 256), Err(ResultsReadError::TooLarge), "{format:?}");
            // Un document invalide reste invalide, quelle que soit la borne.
            let broken = &text[..text.len() / 2];
            assert!(matches!(read_within(format, broken, 64 << 10), Err(ResultsReadError::Invalid(_))), "{format:?}");
        }
    }

    #[test]
    fn header_and_results_come_in_any_order() {
        let x = r#""x":{"type":"uri","value":"http://e/x"}"#;
        let y = r#""y":{"type":"literal","value":"y"}"#;
        let bindings = format!(r#""results":{{"bindings":[{{{y}}},{{{x},{y}}},{{}}]}}"#);
        let usual = format!(r#"{{"head":{{"vars":["x","y"]}},{bindings}}}"#);
        let late = format!(r#"{{{bindings},"ignored":[1,{{"a":null}}],"head":{{"link":[],"vars":["x","y"]}}}}"#);
        let QueryResults::Solutions { variables, rows } = read_json_results(&usual).unwrap() else { panic!() };
        assert_eq!(variables, ["x", "y"]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], [None, Some(Literal::new_simple("y").into())]);
        assert_eq!(rows[1][0], Some(NamedNode::new_unchecked("http://e/x").into()));
        assert_eq!(rows[2], [None, None]);
        assert_eq!(read_json_results(&late).unwrap(), QueryResults::Solutions { variables, rows });
        // Une variable liée doit être déclarée, que l'en-tête vienne avant ou après.
        for document in [
            format!(r#"{{"head":{{"vars":["x"]}},{bindings}}}"#),
            format!(r#"{{{bindings},"head":{{"vars":["x"]}}}}"#),
            format!(r#"{{{bindings}}}"#),
        ] {
            assert!(read_json_results(&document).unwrap_err().contains("variable non déclarée : y"), "{document}");
        }
        // Sans solutions ni en-tête : aucune variable, aucune ligne.
        assert_eq!(
            read_json_results(r#"{"results":{"bindings":[]}}"#).unwrap(),
            QueryResults::Solutions { variables: Vec::new(), rows: Vec::new() }
        );
        assert!(read_json_results(r#"{"head":{"vars":[]},"results":{}}"#).unwrap_err().contains("results.bindings"));
        assert!(read_json_results("[]").unwrap_err().contains("results.bindings"));
    }

    /// Des réponses de quelques centaines de kilooctets dont le décodage naïf demanderait
    /// des gigaoctets : la lecture bornée s'arrête à sa borne, et vite.
    #[test]
    fn bounded_readers_stop_amplifying_documents() {
        const LIMIT: u64 = 8 << 20;
        let started = std::time::Instant::now();
        // En-tête de 10 000 variables et 50 000 solutions vides : chaque solution est un
        // vecteur de 10 000 cases.
        let names: Vec<String> = (0..10_000).map(|i| format!("v{i}")).collect();
        let wide_json = format!(
            r#"{{"head":{{"vars":[{}]}},"results":{{"bindings":[{}]}}}}"#,
            names.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(","),
            vec!["{}"; 50_000].join(",")
        );
        assert_eq!(read_json_results_within(&wide_json, LIMIT), Err(ResultsReadError::TooLarge));
        let wide_xml = format!(
            "<sparql xmlns='http://www.w3.org/2005/sparql-results#'><head>{}</head><results>{}</results></sparql>",
            names.iter().map(|name| format!("<variable name='{name}'/>")).collect::<String>(),
            "<result/>".repeat(50_000)
        );
        assert_eq!(read_xml_results_within(&wide_xml, LIMIT), Err(ResultsReadError::TooLarge));
        // Un terme alourdi d'un membre inutile : son arbre JSON est borné…
        let junk = vec!["0"; 400_000].join(",");
        let heavy_term = format!(
            r#"{{"head":{{"vars":["x"]}},"results":{{"bindings":[{{"x":{{"type":"uri","value":"http://e/x","junk":[{junk}]}}}}]}}}}"#
        );
        assert_eq!(read_json_results_within(&heavy_term, LIMIT), Err(ResultsReadError::TooLarge));
        // … alors qu'un membre inconnu hors des solutions est sauté sans rien retenir.
        let ignored = format!(r#"{{"junk":[{junk}],"head":{{"vars":["x"]}},"results":{{"bindings":[{{}}]}}}}"#);
        let QueryResults::Solutions { rows, .. } = read_json_results_within(&ignored, 4 << 10).unwrap() else { panic!() };
        assert_eq!(rows, [[None]]);
        // XML : une solution alourdie de 100 000 éléments de quatre octets, qui en
        // occupent près de deux cents chacun dans l'arbre.
        let heavy_xml = format!(
            "<sparql xmlns='http://www.w3.org/2005/sparql-results#'><head><variable name='x'/></head>\
             <results><result><binding name='x'><uri>http://e/x</uri><j>{}</j></binding></result></results></sparql>",
            "<k/>".repeat(100_000)
        );
        assert_eq!(read_xml_results_within(&heavy_xml, LIMIT), Err(ResultsReadError::TooLarge));
        // Des solutions ordinaires, nombreuses, s'arrêtent à la borne elles aussi.
        let many = format!(
            r#"{{"head":{{"vars":["x"]}},"results":{{"bindings":[{}]}}}}"#,
            vec![r#"{"x":{"type":"literal","value":"une valeur"}}"#; 100_000].join(",")
        );
        assert_eq!(read_json_results_within(&many, LIMIT), Err(ResultsReadError::TooLarge));
        let QueryResults::Solutions { rows, .. } = read_json_results_within(&many, 64 << 20).unwrap() else { panic!() };
        assert_eq!(rows.len(), 100_000);
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
    }

    #[test]
    fn tsv_short_forms() {
        let text = "?a\t?b\t?c\n1\t2.5\t1.0E3\ntrue\t\t\"x\"@en\n";
        let QueryResults::Solutions { rows, .. } = read_tsv_results(text).unwrap() else { panic!() };
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0], Some(Literal::new_typed("1", NamedNode::new_unchecked(xsd::INTEGER)).into()));
        assert_eq!(rows[0][1], Some(Literal::new_typed("2.5", NamedNode::new_unchecked(xsd::DECIMAL)).into()));
        assert_eq!(rows[0][2], Some(Literal::new_typed("1.0E3", NamedNode::new_unchecked(xsd::DOUBLE)).into()));
        assert_eq!(rows[1][1], None);
        assert_eq!(rows[1][2], Some(Literal::new_lang("x", "en").unwrap().into()));
    }
}
