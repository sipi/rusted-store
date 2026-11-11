//! Termes, triplets et quads RDF 1.2.

use crate::iri::{self, IriParseError};
use crate::lang::{self, LanguageTagError};
use crate::vocab::{rdf, xsd};
use std::fmt::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};

/// IRI absolue.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct NamedNode(Box<str>);

impl NamedNode {
    /// Construit un nœud nommé après validation (IRI absolue, caractères autorisés).
    pub fn new(iri: impl Into<String>) -> Result<Self, IriParseError> {
        let iri = iri.into();
        iri::validate_absolute(&iri)?;
        Ok(Self(iri.into_boxed_str()))
    }

    /// Construit un nœud nommé sans validation : l'appelant garantit que l'IRI est valide.
    pub fn new_unchecked(iri: impl Into<String>) -> Self {
        Self(iri.into().into_boxed_str())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0.into_string()
    }
}

impl fmt::Display for NamedNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_char('<')?;
        write_escaped_iri(f, &self.0)?;
        f.write_char('>')
    }
}

/// Nœud anonyme, identifié par une étiquette locale.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct BlankNode(Box<str>);

static FRESH_BLANK_NODE: AtomicU64 = AtomicU64::new(0);

/// Graine propre au processus : rend improbable toute collision entre une étiquette
/// engendrée et une étiquette écrite dans un document.
fn process_nonce() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::OnceLock;
    static NONCE: OnceLock<u32> = OnceLock::new();
    *NONCE.get_or_init(|| {
        std::collections::hash_map::RandomState::new().build_hasher().finish() as u32
    })
}

impl BlankNode {
    /// Construit un nœud anonyme à partir de son étiquette (sans le préfixe `_:`).
    pub fn new_unchecked(id: impl Into<String>) -> Self {
        Self(id.into().into_boxed_str())
    }

    /// Construit un nœud anonyme d'étiquette neuve (unique dans le processus).
    pub fn fresh() -> Self {
        let n = FRESH_BLANK_NODE.fetch_add(1, Ordering::Relaxed);
        Self(format!("r{:08x}n{n}", process_nonce()).into_boxed_str())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BlankNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "_:{}", self.0)
    }
}

/// Direction de base d'un littéral (`rdf:dirLangString`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum Direction {
    Ltr,
    Rtl,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Ltr => "ltr",
            Direction::Rtl => "rtl",
        }
    }

    /// Analyse `ltr` ou `rtl` (sensible à la casse, comme l'exige RDF 1.2).
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ltr" => Some(Direction::Ltr),
            "rtl" => Some(Direction::Rtl),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
enum LiteralKind {
    Simple,
    Lang(Box<str>, Option<Direction>),
    Typed(NamedNode),
}

/// Littéral RDF 1.2 : forme lexicale, type de données, et le cas échéant étiquette
/// de langue et direction de base.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Literal {
    value: Box<str>,
    kind: LiteralKind,
}

impl Literal {
    /// Littéral de type `xsd:string`.
    pub fn new_simple(value: impl Into<String>) -> Self {
        Self { value: value.into().into_boxed_str(), kind: LiteralKind::Simple }
    }

    /// Littéral à étiquette de langue (`rdf:langString`). L'étiquette est validée et
    /// normalisée en minuscules.
    pub fn new_lang(value: impl Into<String>, language: &str) -> Result<Self, LanguageTagError> {
        Self::new_lang_dir(value, language, None)
    }

    /// Littéral à étiquette de langue et direction de base facultative.
    pub fn new_lang_dir(
        value: impl Into<String>,
        language: &str,
        direction: Option<Direction>,
    ) -> Result<Self, LanguageTagError> {
        let language = lang::normalize(language)?;
        Ok(Self {
            value: value.into().into_boxed_str(),
            kind: LiteralKind::Lang(language.into_boxed_str(), direction),
        })
    }

    /// Variante sans validation : `language` doit être bien formée et en minuscules.
    pub fn new_lang_dir_unchecked(
        value: impl Into<String>,
        language: impl Into<String>,
        direction: Option<Direction>,
    ) -> Self {
        Self {
            value: value.into().into_boxed_str(),
            kind: LiteralKind::Lang(language.into().into_boxed_str(), direction),
        }
    }

    /// Littéral typé. Le type `xsd:string` produit un littéral simple.
    pub fn new_typed(value: impl Into<String>, datatype: NamedNode) -> Self {
        let kind = if datatype.as_str() == xsd::STRING {
            LiteralKind::Simple
        } else {
            LiteralKind::Typed(datatype)
        };
        Self { value: value.into().into_boxed_str(), kind }
    }

    /// Forme lexicale.
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Étiquette de langue (en minuscules), si le littéral en porte une.
    pub fn language(&self) -> Option<&str> {
        match &self.kind {
            LiteralKind::Lang(l, _) => Some(l),
            _ => None,
        }
    }

    /// Direction de base, si le littéral en porte une.
    pub fn direction(&self) -> Option<Direction> {
        match &self.kind {
            LiteralKind::Lang(_, d) => *d,
            _ => None,
        }
    }

    /// IRI du type de données.
    pub fn datatype(&self) -> &str {
        match &self.kind {
            LiteralKind::Simple => xsd::STRING,
            LiteralKind::Lang(_, None) => rdf::LANG_STRING,
            LiteralKind::Lang(_, Some(_)) => rdf::DIR_LANG_STRING,
            LiteralKind::Typed(dt) => dt.as_str(),
        }
    }

    /// Vrai pour un littéral `xsd:string`.
    pub fn is_simple(&self) -> bool {
        matches!(self.kind, LiteralKind::Simple)
    }

    pub fn into_value(self) -> String {
        self.value.into_string()
    }
}

impl From<&str> for Literal {
    fn from(v: &str) -> Self {
        Literal::new_simple(v)
    }
}

impl From<String> for Literal {
    fn from(v: String) -> Self {
        Literal::new_simple(v)
    }
}

impl From<i64> for Literal {
    fn from(v: i64) -> Self {
        Literal::new_typed(v.to_string(), NamedNode::new_unchecked(xsd::INTEGER))
    }
}

impl From<bool> for Literal {
    fn from(v: bool) -> Self {
        Literal::new_typed(
            if v { "true" } else { "false" },
            NamedNode::new_unchecked(xsd::BOOLEAN),
        )
    }
}

impl From<f64> for Literal {
    fn from(v: f64) -> Self {
        Literal::new_typed(crate::xsd::format_double(v), NamedNode::new_unchecked(xsd::DOUBLE))
    }
}

impl fmt::Display for Literal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_char('"')?;
        write_escaped_string(f, &self.value)?;
        f.write_char('"')?;
        match &self.kind {
            LiteralKind::Simple => Ok(()),
            LiteralKind::Lang(l, None) => write!(f, "@{l}"),
            LiteralKind::Lang(l, Some(d)) => write!(f, "@{l}--{}", d.as_str()),
            LiteralKind::Typed(dt) => write!(f, "^^{dt}"),
        }
    }
}

/// Sujet d'un triplet : IRI ou nœud anonyme.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum Subject {
    NamedNode(NamedNode),
    BlankNode(BlankNode),
}

impl fmt::Display for Subject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Subject::NamedNode(n) => n.fmt(f),
            Subject::BlankNode(b) => b.fmt(f),
        }
    }
}

impl From<NamedNode> for Subject {
    fn from(n: NamedNode) -> Self {
        Subject::NamedNode(n)
    }
}

impl From<BlankNode> for Subject {
    fn from(b: BlankNode) -> Self {
        Subject::BlankNode(b)
    }
}

/// Terme RDF 1.2 : IRI, nœud anonyme, littéral ou terme-triplet.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum Term {
    NamedNode(NamedNode),
    BlankNode(BlankNode),
    Literal(Literal),
    Triple(Box<Triple>),
}

impl Term {
    pub fn is_named_node(&self) -> bool {
        matches!(self, Term::NamedNode(_))
    }

    pub fn is_blank_node(&self) -> bool {
        matches!(self, Term::BlankNode(_))
    }

    pub fn is_literal(&self) -> bool {
        matches!(self, Term::Literal(_))
    }

    pub fn is_triple(&self) -> bool {
        matches!(self, Term::Triple(_))
    }

    /// Convertit en sujet si le terme est une IRI ou un nœud anonyme.
    pub fn into_subject(self) -> Option<Subject> {
        match self {
            Term::NamedNode(n) => Some(Subject::NamedNode(n)),
            Term::BlankNode(b) => Some(Subject::BlankNode(b)),
            _ => None,
        }
    }
}

impl fmt::Display for Term {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Term::NamedNode(n) => n.fmt(f),
            Term::BlankNode(b) => b.fmt(f),
            Term::Literal(l) => l.fmt(f),
            Term::Triple(t) => write!(f, "<<( {} {} {} )>>", t.subject, t.predicate, t.object),
        }
    }
}

impl From<NamedNode> for Term {
    fn from(n: NamedNode) -> Self {
        Term::NamedNode(n)
    }
}

impl From<BlankNode> for Term {
    fn from(b: BlankNode) -> Self {
        Term::BlankNode(b)
    }
}

impl From<Literal> for Term {
    fn from(l: Literal) -> Self {
        Term::Literal(l)
    }
}

impl From<Triple> for Term {
    fn from(t: Triple) -> Self {
        Term::Triple(Box::new(t))
    }
}

impl From<Subject> for Term {
    fn from(s: Subject) -> Self {
        match s {
            Subject::NamedNode(n) => Term::NamedNode(n),
            Subject::BlankNode(b) => Term::BlankNode(b),
        }
    }
}

/// Triplet RDF 1.2. Utilisé à la fois comme triplet affirmé et comme terme-triplet.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Triple {
    pub subject: Subject,
    pub predicate: NamedNode,
    pub object: Term,
}

impl Triple {
    pub fn new(
        subject: impl Into<Subject>,
        predicate: impl Into<NamedNode>,
        object: impl Into<Term>,
    ) -> Self {
        Self { subject: subject.into(), predicate: predicate.into(), object: object.into() }
    }

    /// Place le triplet dans un graphe.
    pub fn in_graph(self, graph_name: impl Into<GraphName>) -> Quad {
        Quad {
            subject: self.subject,
            predicate: self.predicate,
            object: self.object,
            graph_name: graph_name.into(),
        }
    }
}

impl fmt::Display for Triple {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} {} .", self.subject, self.predicate, self.object)
    }
}

/// Nom de graphe d'un quad.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum GraphName {
    #[default]
    DefaultGraph,
    NamedNode(NamedNode),
    BlankNode(BlankNode),
}

impl GraphName {
    pub fn is_default_graph(&self) -> bool {
        matches!(self, GraphName::DefaultGraph)
    }
}

impl fmt::Display for GraphName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GraphName::DefaultGraph => f.write_str("DEFAULT"),
            GraphName::NamedNode(n) => n.fmt(f),
            GraphName::BlankNode(b) => b.fmt(f),
        }
    }
}

impl From<NamedNode> for GraphName {
    fn from(n: NamedNode) -> Self {
        GraphName::NamedNode(n)
    }
}

impl From<BlankNode> for GraphName {
    fn from(b: BlankNode) -> Self {
        GraphName::BlankNode(b)
    }
}

impl From<Subject> for GraphName {
    fn from(s: Subject) -> Self {
        match s {
            Subject::NamedNode(n) => GraphName::NamedNode(n),
            Subject::BlankNode(b) => GraphName::BlankNode(b),
        }
    }
}

/// Quad : triplet situé dans le graphe par défaut ou dans un graphe nommé.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Quad {
    pub subject: Subject,
    pub predicate: NamedNode,
    pub object: Term,
    pub graph_name: GraphName,
}

impl Quad {
    pub fn new(
        subject: impl Into<Subject>,
        predicate: impl Into<NamedNode>,
        object: impl Into<Term>,
        graph_name: impl Into<GraphName>,
    ) -> Self {
        Self {
            subject: subject.into(),
            predicate: predicate.into(),
            object: object.into(),
            graph_name: graph_name.into(),
        }
    }

    /// Triplet sans son graphe.
    pub fn into_triple(self) -> Triple {
        Triple { subject: self.subject, predicate: self.predicate, object: self.object }
    }
}

impl fmt::Display for Quad {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} {}", self.subject, self.predicate, self.object)?;
        match &self.graph_name {
            GraphName::DefaultGraph => f.write_str(" ."),
            g => write!(f, " {g} ."),
        }
    }
}

/// Écrit une chaîne avec les échappements de la forme canonique N-Triples 1.2
/// (contenu d'un `STRING_LITERAL_QUOTE`, sans les guillemets).
pub fn write_escaped_string<W: Write>(f: &mut W, s: &str) -> fmt::Result {
    let mut start = 0;
    for (i, c) in s.char_indices() {
        let escape: Option<&str> = match c {
            '\u{8}' => Some("\\b"),
            '\t' => Some("\\t"),
            '\n' => Some("\\n"),
            '\u{C}' => Some("\\f"),
            '\r' => Some("\\r"),
            '"' => Some("\\\""),
            '\\' => Some("\\\\"),
            '\u{0}'..='\u{7}' | '\u{B}' | '\u{E}'..='\u{1F}' | '\u{7F}' | '\u{FFFE}'
            | '\u{FFFF}' => None,
            _ => continue,
        };
        f.write_str(&s[start..i])?;
        match escape {
            Some(e) => f.write_str(e)?,
            None => write!(f, "\\u{:04X}", c as u32)?,
        }
        start = i + c.len_utf8();
    }
    f.write_str(&s[start..])
}

/// Écrit une IRI en échappant les caractères interdits dans `IRIREF`.
pub fn write_escaped_iri<W: Write>(f: &mut W, s: &str) -> fmt::Result {
    if !s.chars().any(iri::is_forbidden_iri_char) {
        return f.write_str(s);
    }
    for c in s.chars() {
        if iri::is_forbidden_iri_char(c) {
            write!(f, "\\u{:04X}", c as u32)?;
        } else {
            f.write_char(c)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nn(s: &str) -> NamedNode {
        NamedNode::new(s).unwrap()
    }

    #[test]
    fn literal_identity() {
        let a = Literal::new_lang("chat", "FR").unwrap();
        let b = Literal::new_lang("chat", "fr").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.language(), Some("fr"));
        assert_eq!(a.datatype(), rdf::LANG_STRING);
        let c = Literal::new_lang_dir("chat", "fr", Some(Direction::Ltr)).unwrap();
        assert_ne!(a, c);
        assert_eq!(c.datatype(), rdf::DIR_LANG_STRING);
        assert_eq!(Literal::new_typed("x", nn(xsd::STRING)), Literal::new_simple("x"));
        assert!(Literal::new_lang("x", "en us").is_err());
    }

    #[test]
    fn display_ntriples() {
        let t = Triple::new(nn("http://e/s"), nn("http://e/p"), Literal::new_simple("a\"b\n\\"));
        assert_eq!(t.to_string(), "<http://e/s> <http://e/p> \"a\\\"b\\n\\\\\" .");
        let tt = Triple::new(
            BlankNode::new_unchecked("b"),
            nn(rdf::REIFIES),
            Term::from(Triple::new(
                nn("http://e/s"),
                nn("http://e/p"),
                Literal::new_lang_dir("x", "ar", Some(Direction::Rtl)).unwrap(),
            )),
        );
        assert_eq!(
            tt.to_string(),
            "_:b <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> \
             <<( <http://e/s> <http://e/p> \"x\"@ar--rtl )>> ."
        );
        let q = tt.clone().in_graph(nn("http://e/g"));
        assert!(q.to_string().ends_with(")>> <http://e/g> ."));
        assert_eq!(Literal::from(42).to_string(), format!("\"42\"^^<{}>", xsd::INTEGER));
        assert_eq!(Literal::new_simple("\u{1}\u{7f}é").to_string(), "\"\\u0001\\u007Fé\"");
    }

    #[test]
    fn fresh_blank_nodes_differ() {
        assert_ne!(BlankNode::fresh(), BlankNode::fresh());
    }
}
