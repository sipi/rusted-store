//! N-Triples 1.2 et N-Quads 1.2 : analyseur strict ligne à ligne et sérialisation.
//!
//! L'analyseur suit les grammaires `ntriples.bnf` et `nquads.bnf` : une instruction par
//! ligne, IRI absolues, pas d'abréviation Turtle. Il est conçu pour le chargement
//! massif : aucune table de préfixes, chaînes empruntées à la ligne lorsqu'elles ne
//! contiennent pas d'échappement.

use crate::chars::{decode_hex_char, is_pn_chars, is_pn_chars_u};
use crate::{ParseError, SyntaxError};
use rusted_model::iri;
use rusted_model::vocab::{rdf, xsd};
use rusted_model::{
    BlankNode, Direction, GraphName, Literal, NamedNode, Quad, Subject, Term, Triple,
};
use std::borrow::Cow;
use std::io::BufRead;

/// Profondeur maximale d'imbrication des termes-triplets.
const MAX_DEPTH: usize = rusted_model::MAX_TRIPLE_TERM_DEPTH;

/// Erreur interne : décalage dans la ligne et message.
type LineResult<T> = Result<T, (usize, String)>;

struct Cursor<'a> {
    s: &'a str,
    i: usize,
}

fn fail<T>(at: usize, message: &str) -> LineResult<T> {
    Err((at, message.to_owned()))
}

fn unescape_iri(raw: &str, at: usize) -> LineResult<String> {
    let b = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        if b[i] != b'\\' {
            i += 1;
            continue;
        }
        out.push_str(&raw[start..i]);
        let len = match b.get(i + 1) {
            Some(b'u') => 4,
            Some(b'U') => 8,
            _ => return fail(at + i, "échappement invalide dans une IRI"),
        };
        let Some(hex) = b.get(i + 2..i + 2 + len) else {
            return fail(at + i, "échappement Unicode incomplet");
        };
        let Some(c) = decode_hex_char(hex) else {
            return fail(at + i, "échappement Unicode invalide");
        };
        if iri::is_forbidden_iri_char(c) {
            return fail(at + i, "caractère interdit dans une IRI");
        }
        out.push(c);
        i += 2 + len;
        start = i;
    }
    out.push_str(&raw[start..]);
    Ok(out)
}

/// Décode les échappements `ECHAR` et `UCHAR` d'un littéral.
pub(crate) fn unescape_string(raw: &str) -> Result<String, (usize, &'static str)> {
    let b = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        if b[i] != b'\\' {
            i += 1;
            continue;
        }
        out.push_str(&raw[start..i]);
        let c = match b.get(i + 1) {
            Some(b't') => '\t',
            Some(b'b') => '\u{8}',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b'f') => '\u{C}',
            Some(b'"') => '"',
            Some(b'\'') => '\'',
            Some(b'\\') => '\\',
            Some(&u @ (b'u' | b'U')) => {
                let len = if u == b'u' { 4 } else { 8 };
                let Some(hex) = b.get(i + 2..i + 2 + len) else {
                    return Err((i, "échappement Unicode incomplet"));
                };
                let Some(c) = decode_hex_char(hex) else {
                    return Err((i, "échappement Unicode invalide"));
                };
                i += len;
                c
            }
            _ => return Err((i, "séquence d'échappement invalide")),
        };
        out.push(c);
        i += 2;
        start = i;
    }
    out.push_str(&raw[start..]);
    Ok(out)
}

impl<'a> Cursor<'a> {
    fn bytes(&self) -> &'a [u8] {
        self.s.as_bytes()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes().get(self.i).copied()
    }

    fn rest(&self) -> &'a str {
        &self.s[self.i..]
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.i += 1;
        }
    }

    /// `IRIREF` ; précondition : le caractère courant est `<`.
    fn iriref(&mut self) -> LineResult<NamedNode> {
        let start = self.i + 1;
        let b = self.bytes();
        let mut j = start;
        let mut has_escape = false;
        loop {
            match b.get(j) {
                None => return fail(self.i, "IRI non terminée"),
                Some(b'>') => break,
                Some(b'\\') => {
                    has_escape = true;
                    j += 1;
                }
                Some(&c)
                    if c <= 0x20 || matches!(c, b'<' | b'"' | b'{' | b'}' | b'|' | b'^' | b'`') =>
                {
                    return fail(j, "caractère interdit dans une IRI");
                }
                Some(_) => j += 1,
            }
        }
        let raw = &self.s[start..j];
        let value: Cow<'a, str> =
            if has_escape { Cow::Owned(unescape_iri(raw, start)?) } else { Cow::Borrowed(raw) };
        if !iri::is_absolute(&value) {
            return fail(start, "IRI relative interdite en N-Triples et N-Quads");
        }
        self.i = j + 1;
        Ok(NamedNode::new_unchecked(value.into_owned()))
    }

    /// `BLANK_NODE_LABEL` ; précondition : le caractère courant est `_`.
    fn blank_node(&mut self) -> LineResult<BlankNode> {
        if !self.rest().starts_with("_:") {
            return fail(self.i, "« _: » attendu");
        }
        let start = self.i + 2;
        let mut chars = self.s[start..].char_indices();
        let mut end = match chars.next() {
            Some((_, c)) if is_pn_chars_u(c) || c.is_ascii_digit() => start + c.len_utf8(),
            _ => return fail(start, "étiquette de nœud anonyme invalide"),
        };
        for (off, c) in chars {
            if is_pn_chars(c) || c == '.' {
                end = start + off + c.len_utf8();
            } else {
                break;
            }
        }
        while self.bytes()[end - 1] == b'.' {
            end -= 1;
        }
        self.i = end;
        Ok(BlankNode::new_unchecked(&self.s[start..end]))
    }

    /// `STRING_LITERAL_QUOTE` ; précondition : le caractère courant est `"`.
    fn string(&mut self) -> LineResult<Cow<'a, str>> {
        let start = self.i + 1;
        let b = self.bytes();
        let mut j = start;
        let mut has_escape = false;
        loop {
            match b.get(j) {
                None => return fail(self.i, "chaîne non terminée"),
                Some(b'"') => break,
                Some(b'\\') => {
                    has_escape = true;
                    j += 2;
                }
                Some(_) => j += 1,
            }
        }
        let raw = &self.s[start..j];
        let value = if has_escape {
            Cow::Owned(unescape_string(raw).map_err(|(at, m)| (start + at, m.to_owned()))?)
        } else {
            Cow::Borrowed(raw)
        };
        self.i = j + 1;
        Ok(value)
    }

    /// `LANG_DIR` ; précondition : le caractère courant est `@`.
    fn lang_dir(&mut self) -> LineResult<(&'a str, Option<Direction>)> {
        let b = self.bytes();
        let start = self.i + 1;
        let mut j = start;
        while j < b.len() && b[j].is_ascii_alphabetic() {
            j += 1;
        }
        if j == start {
            return fail(start, "étiquette de langue attendue");
        }
        while j + 1 < b.len() && b[j] == b'-' && b[j + 1].is_ascii_alphanumeric() {
            j += 1;
            while j < b.len() && b[j].is_ascii_alphanumeric() {
                j += 1;
            }
        }
        let lang = &self.s[start..j];
        if !rusted_model::lang::is_well_formed(lang) {
            return fail(start, "étiquette de langue mal formée");
        }
        let mut direction = None;
        if self.s[j..].starts_with("--") {
            let dir_start = j + 2;
            let mut k = dir_start;
            while k < b.len() && b[k].is_ascii_alphabetic() {
                k += 1;
            }
            match Direction::parse(&self.s[dir_start..k]) {
                Some(d) => direction = Some(d),
                None => return fail(dir_start, "direction de base invalide (ltr ou rtl attendu)"),
            }
            j = k;
        }
        self.i = j;
        Ok((lang, direction))
    }

    fn literal(&mut self) -> LineResult<Literal> {
        let value = self.string()?;
        let after_string = self.i;
        self.skip_ws();
        match self.peek() {
            Some(b'@') => {
                let (lang, direction) = self.lang_dir()?;
                Ok(Literal::new_lang_dir_unchecked(
                    value.into_owned(),
                    lang.to_ascii_lowercase(),
                    direction,
                ))
            }
            Some(b'^') => {
                if !self.rest().starts_with("^^") {
                    return fail(self.i, "« ^^ » attendu");
                }
                self.i += 2;
                self.skip_ws();
                if self.peek() != Some(b'<') {
                    return fail(self.i, "IRI de type de données attendue");
                }
                let start = self.i;
                let datatype = self.iriref()?;
                if matches!(datatype.as_str(), rdf::LANG_STRING | rdf::DIR_LANG_STRING) {
                    return fail(start, "ce type de données exige une étiquette de langue");
                }
                Ok(Literal::new_typed(value.into_owned(), datatype))
            }
            _ => {
                self.i = after_string;
                Ok(Literal::new_simple(value.into_owned()))
            }
        }
    }

    fn subject(&mut self) -> LineResult<Subject> {
        match self.peek() {
            Some(b'<') => {
                if self.rest().starts_with("<<") {
                    return fail(self.i, "un terme-triplet ne peut pas être sujet");
                }
                Ok(Subject::NamedNode(self.iriref()?))
            }
            Some(b'_') => Ok(Subject::BlankNode(self.blank_node()?)),
            _ => fail(self.i, "sujet attendu (IRI ou nœud anonyme)"),
        }
    }

    fn predicate(&mut self) -> LineResult<NamedNode> {
        match self.peek() {
            Some(b'<') if !self.rest().starts_with("<<") => self.iriref(),
            _ => fail(self.i, "prédicat attendu (IRI)"),
        }
    }

    fn object(&mut self, depth: usize) -> LineResult<Term> {
        match self.peek() {
            Some(b'<') => {
                if self.rest().starts_with("<<(") {
                    Ok(Term::Triple(Box::new(self.triple_term(depth)?)))
                } else {
                    Ok(Term::NamedNode(self.iriref()?))
                }
            }
            Some(b'_') => Ok(Term::BlankNode(self.blank_node()?)),
            Some(b'"') => Ok(Term::Literal(self.literal()?)),
            _ => fail(self.i, "objet attendu"),
        }
    }

    /// `tripleTerm` ; précondition : la suite commence par `<<(`.
    fn triple_term(&mut self, depth: usize) -> LineResult<Triple> {
        if depth >= MAX_DEPTH {
            return fail(self.i, "termes-triplets trop profondément imbriqués");
        }
        self.i += 3;
        self.skip_ws();
        let subject = self.subject()?;
        self.skip_ws();
        let predicate = self.predicate()?;
        self.skip_ws();
        let object = self.object(depth + 1)?;
        self.skip_ws();
        if !self.rest().starts_with(")>>") {
            return fail(self.i, "« )>> » attendu");
        }
        self.i += 3;
        Ok(Triple { subject, predicate, object })
    }

    fn end_of_line(&mut self) -> LineResult<()> {
        self.skip_ws();
        match self.peek() {
            None | Some(b'#') => Ok(()),
            _ => fail(self.i, "fin de ligne attendue"),
        }
    }

    fn statement(&mut self, quads: bool) -> LineResult<Option<Quad>> {
        self.skip_ws();
        match self.peek() {
            None | Some(b'#') => return Ok(None),
            Some(b'V') if self.rest().starts_with("VERSION") => {
                self.i += 7;
                self.skip_ws();
                if self.peek() != Some(b'"') {
                    return fail(self.i, "chaîne de version attendue");
                }
                self.string()?;
                self.end_of_line()?;
                return Ok(None);
            }
            _ => {}
        }
        let subject = self.subject()?;
        self.skip_ws();
        let predicate = self.predicate()?;
        self.skip_ws();
        let object = self.object(0)?;
        self.skip_ws();
        let graph_name = match self.peek() {
            Some(b'<') if quads => GraphName::NamedNode(self.iriref()?),
            Some(b'_') if quads => GraphName::BlankNode(self.blank_node()?),
            _ => GraphName::DefaultGraph,
        };
        self.skip_ws();
        if self.peek() != Some(b'.') {
            return fail(self.i, "« . » attendu");
        }
        self.i += 1;
        self.end_of_line()?;
        Ok(Some(Quad { subject, predicate, object, graph_name }))
    }
}

fn to_syntax_error(line: &str, line_no: usize, (offset, message): (usize, String)) -> SyntaxError {
    let offset = offset.min(line.len());
    let column = line.char_indices().take_while(|(i, _)| *i < offset).count() + 1;
    SyntaxError::new(line_no, column, message)
}

/// Analyse une ligne. Renvoie `None` pour une ligne vide, un commentaire ou une directive.
pub fn parse_line(line: &str, quads: bool, line_no: usize) -> Result<Option<Quad>, SyntaxError> {
    let mut cursor = Cursor { s: line, i: 0 };
    cursor.statement(quads).map_err(|e| to_syntax_error(line, line_no, e))
}

/// Analyse un document N-Triples (`quads == false`) ou N-Quads (`quads == true`).
pub fn parse_str(
    input: &str,
    quads: bool,
    sink: &mut dyn FnMut(Quad),
) -> Result<(), SyntaxError> {
    let mut line_no = 1;
    for raw in input.split('\n') {
        for line in raw.split('\r') {
            if let Some(quad) = parse_line(line, quads, line_no)? {
                sink(quad);
            }
        }
        line_no += 1;
    }
    Ok(())
}

/// Analyse un flux N-Triples ou N-Quads ligne à ligne, sans le charger en mémoire.
pub fn parse_read<R: BufRead>(
    mut reader: R,
    quads: bool,
    sink: &mut dyn FnMut(Quad),
) -> Result<(), ParseError> {
    let mut buffer = String::new();
    let mut line_no = 1;
    loop {
        buffer.clear();
        if reader.read_line(&mut buffer)? == 0 {
            return Ok(());
        }
        let raw = buffer.strip_suffix('\n').unwrap_or(&buffer);
        for line in raw.split('\r') {
            if let Some(quad) = parse_line(line, quads, line_no)? {
                sink(quad);
            }
        }
        line_no += 1;
    }
}

/// Analyse un terme isolé écrit en syntaxe N-Triples (IRI, nœud anonyme, littéral ou
/// terme-triplet).
pub fn parse_term(input: &str) -> Result<Term, SyntaxError> {
    let mut cursor = Cursor { s: input, i: 0 };
    cursor.skip_ws();
    let result = cursor.object(0).and_then(|term| {
        cursor.skip_ws();
        if cursor.i == input.len() { Ok(term) } else { fail(cursor.i, "fin du terme attendue") }
    });
    result.map_err(|e| to_syntax_error(input, 1, e))
}

// ---------------------------------------------------------------------------------
// Chemin rapide pour le chargement massif
// ---------------------------------------------------------------------------------

/// Terme emprunté à une ligne N-Triples, sans allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimpleTerm<'a> {
    Iri(&'a str),
    BlankNode(&'a str),
    /// Littéral sans échappement : forme lexicale, étiquette de langue en minuscules
    /// ou IRI du type de données.
    Literal { value: &'a str, language: Option<&'a str>, datatype: Option<&'a str> },
}

/// Quad dont tous les termes sont empruntés à la ligne source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimpleQuad<'a> {
    pub subject: SimpleTerm<'a>,
    pub predicate: &'a str,
    pub object: SimpleTerm<'a>,
    pub graph: Option<SimpleTerm<'a>>,
}

fn fast_iri<'a>(s: &'a str, i: &mut usize) -> Option<&'a str> {
    let b = s.as_bytes();
    let start = *i + 1;
    let mut j = start;
    loop {
        match *b.get(j)? {
            b'>' => break,
            c if c <= 0x20 || matches!(c, b'<' | b'"' | b'{' | b'}' | b'|' | b'^' | b'`' | b'\\') => {
                return None;
            }
            _ => j += 1,
        }
    }
    let value = &s[start..j];
    if !iri::is_absolute(value) {
        return None;
    }
    *i = j + 1;
    Some(value)
}

fn fast_blank<'a>(s: &'a str, i: &mut usize) -> Option<&'a str> {
    let b = s.as_bytes();
    if b.get(*i + 1) != Some(&b':') {
        return None;
    }
    let start = *i + 2;
    let mut j = start;
    // Sous-ensemble ASCII des étiquettes ; le reste est laissé à l'analyseur général.
    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'-') {
        j += 1;
    }
    if j == start || b[start] == b'-' {
        return None;
    }
    match b.get(j) {
        Some(b' ' | b'\t') => {}
        _ => return None,
    }
    *i = j;
    Some(&s[start..j])
}

fn fast_term<'a>(s: &'a str, i: &mut usize, allow_literal: bool) -> Option<SimpleTerm<'a>> {
    let b = s.as_bytes();
    match *b.get(*i)? {
        b'<' => fast_iri(s, i).map(SimpleTerm::Iri),
        b'_' => fast_blank(s, i).map(SimpleTerm::BlankNode),
        b'"' if allow_literal => {
            let start = *i + 1;
            let mut j = start;
            loop {
                match *b.get(j)? {
                    b'"' => break,
                    b'\\' => return None,
                    _ => j += 1,
                }
            }
            let value = &s[start..j];
            j += 1;
            match b.get(j) {
                Some(b'^') => {
                    if b.get(j + 1) != Some(&b'^') || b.get(j + 2) != Some(&b'<') {
                        return None;
                    }
                    let mut k = j + 2;
                    let datatype = fast_iri(s, &mut k)?;
                    *i = k;
                    if matches!(datatype, rdf::LANG_STRING | rdf::DIR_LANG_STRING) {
                        return None;
                    }
                    let datatype = if datatype == xsd::STRING { None } else { Some(datatype) };
                    Some(SimpleTerm::Literal { value, language: None, datatype })
                }
                Some(b'@') => {
                    let lang_start = j + 1;
                    let mut k = lang_start;
                    // Étiquette déjà en minuscules et sans direction : sinon chemin général.
                    while k < b.len()
                        && (b[k].is_ascii_lowercase() || b[k].is_ascii_digit() || b[k] == b'-')
                    {
                        k += 1;
                    }
                    let lang = &s[lang_start..k];
                    if !matches!(b.get(k), Some(b' ' | b'\t'))
                        || lang.contains("--")
                        || !rusted_model::lang::is_well_formed(lang)
                    {
                        return None;
                    }
                    *i = k;
                    Some(SimpleTerm::Literal { value, language: Some(lang), datatype: None })
                }
                _ => {
                    *i = j;
                    Some(SimpleTerm::Literal { value, language: None, datatype: None })
                }
            }
        }
        _ => None,
    }
}

fn skip_blanks(b: &[u8], i: &mut usize) {
    while matches!(b.get(*i), Some(b' ' | b'\t')) {
        *i += 1;
    }
}

/// Tente d'analyser une ligne « simple » sans aucune allocation.
///
/// Renvoie `None` dès que la ligne sort du cas courant (échappement, terme-triplet,
/// directive, commentaire, erreur…) : l'appelant doit alors utiliser [`parse_line`],
/// qui fait autorité.
pub fn parse_line_fast(line: &str, quads: bool) -> Option<SimpleQuad<'_>> {
    let b = line.as_bytes();
    let mut i = 0;
    skip_blanks(b, &mut i);
    let subject = fast_term(line, &mut i, false)?;
    skip_blanks(b, &mut i);
    if b.get(i) != Some(&b'<') {
        return None;
    }
    let predicate = fast_iri(line, &mut i)?;
    skip_blanks(b, &mut i);
    let object = fast_term(line, &mut i, true)?;
    skip_blanks(b, &mut i);
    let mut graph = None;
    if quads && matches!(b.get(i), Some(b'<' | b'_')) {
        graph = Some(fast_term(line, &mut i, false)?);
        skip_blanks(b, &mut i);
    }
    if b.get(i) != Some(&b'.') {
        return None;
    }
    i += 1;
    skip_blanks(b, &mut i);
    if i != b.len() {
        return None;
    }
    Some(SimpleQuad { subject, predicate, object, graph })
}

/// Sérialise des quads en N-Quads (ou N-Triples si aucun graphe nommé) canonique.
pub fn write_quads<'a, W: std::io::Write>(
    out: &mut W,
    quads: impl IntoIterator<Item = &'a Quad>,
) -> std::io::Result<()> {
    for quad in quads {
        writeln!(out, "{quad}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: &str, quads: bool) -> Result<Vec<Quad>, SyntaxError> {
        let mut out = Vec::new();
        parse_str(input, quads, &mut |q| out.push(q))?;
        Ok(out)
    }

    #[test]
    fn basic_triples() {
        let doc = "<http://e/s> <http://e/p> <http://e/o> . # commentaire\n\
                   \n# seul\n\
                   _:b1 <http://e/p> \"a\\tb\\u00e9\"@EN-gb .\r\n\
                   <http://e/s><http://e/p>\"1\"^^<http://www.w3.org/2001/XMLSchema#integer>.\n\
                   <http://e/s> <http://e/p> \"x\"@ar--rtl .";
        let quads = parse(doc, false).unwrap();
        assert_eq!(quads.len(), 4);
        assert_eq!(quads[1].to_string(), "_:b1 <http://e/p> \"a\\tbé\"@en-gb .");
        assert_eq!(
            quads[2].object,
            Term::Literal(Literal::new_typed("1", NamedNode::new_unchecked(xsd::INTEGER)))
        );
        assert_eq!(quads[3].object.to_string(), "\"x\"@ar--rtl");
    }

    #[test]
    fn triple_terms_and_version() {
        let doc = "VERSION \"1.2\"\n\
                   _:r <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> \
                   <<( <http://e/s> <http://e/p> <<( _:a <http://e/q> \"v\" )>> )>> .";
        let quads = parse(doc, false).unwrap();
        assert_eq!(quads.len(), 1);
        assert!(quads[0].object.is_triple());
        assert_eq!(parse(&quads[0].to_string(), false).unwrap(), quads);
    }

    #[test]
    fn quads_and_graphs() {
        let doc = "<http://e/s> <http://e/p> <http://e/o> <http://e/g> .\n\
                   <http://e/s> <http://e/p> <http://e/o> _:g .\n\
                   <http://e/s> <http://e/p> <http://e/o> .";
        let quads = parse(doc, true).unwrap();
        assert_eq!(quads.len(), 3);
        assert!(matches!(quads[0].graph_name, GraphName::NamedNode(_)));
        assert!(matches!(quads[1].graph_name, GraphName::BlankNode(_)));
        assert!(quads[2].graph_name.is_default_graph());
        assert!(parse(doc, false).is_err());
    }

    #[test]
    fn rejects_invalid_documents() {
        let bad = [
            "<http://e/s> <http://e/p> <http://e/o>",
            "<s> <http://e/p> <http://e/o> .",
            "<http://e/s> <http://e/p> \"a\" \"b\" .",
            "\"lit\" <http://e/p> <http://e/o> .",
            "<http://e/s> _:p <http://e/o> .",
            "<http://e/s> <http://e/p> \"x\"@en--up .",
            "<http://e/s> <http://e/p> \"\\q\" .",
            "<http://e/s> <http://e/p> \"\\uD800\" .",
            "<http://e/s> <http://e/p> <http://e/ o> .",
            "<<( <http://e/s> <http://e/p> <http://e/o> )>> <http://e/p> <http://e/o> .",
            "<http://e/s> <http://e/p> <http://e/o> . <http://e/s> <http://e/p> <http://e/o> .",
            "@prefix e: <http://e/> .",
            "<http://e/s> <http://e/p> 1 .",
        ];
        for doc in bad {
            assert!(parse(doc, false).is_err(), "devrait être refusé : {doc}");
        }
        let error = parse("\n<http://e/s> <http://e/p> é .", false).unwrap_err();
        assert_eq!((error.line, error.column), (2, 27));
    }

    #[test]
    fn fast_path_agrees_with_general_parser() {
        let lines = [
            "<http://e/s> <http://e/p> <http://e/o> .",
            "_:b-1 <http://e/p> \"chat\"@fr-ca .",
            "<http://e/s> <http://e/p> \"12\"^^<http://www.w3.org/2001/XMLSchema#integer> .  ",
            "<http://e/s> <http://e/p> \"x\"^^<http://www.w3.org/2001/XMLSchema#string> <http://e/g> .",
            "<http://e/s> <http://e/p> _:o _:g .",
        ];
        for line in lines {
            let fast = parse_line_fast(line, true).unwrap_or_else(|| panic!("lent : {line}"));
            let general = parse_line(line, true, 1).unwrap().unwrap();
            let convert = |t: SimpleTerm<'_>| -> Term {
                match t {
                    SimpleTerm::Iri(i) => Term::NamedNode(NamedNode::new_unchecked(i)),
                    SimpleTerm::BlankNode(b) => Term::BlankNode(BlankNode::new_unchecked(b)),
                    SimpleTerm::Literal { value, language: Some(l), .. } => {
                        Term::Literal(Literal::new_lang(value, l).unwrap())
                    }
                    SimpleTerm::Literal { value, datatype: Some(d), .. } => {
                        Term::Literal(Literal::new_typed(value, NamedNode::new_unchecked(d)))
                    }
                    SimpleTerm::Literal { value, .. } => Term::Literal(Literal::new_simple(value)),
                }
            };
            assert_eq!(convert(fast.subject), Term::from(general.subject.clone()));
            assert_eq!(fast.predicate, general.predicate.as_str());
            assert_eq!(convert(fast.object), general.object);
        }
        for line in [
            "<http://e/s> <http://e/p> \"a\\nb\" .",
            "<http://e/s> <http://e/p> \"a\"@EN .",
            "<http://e/s> <http://e/p> <http://e/o> . # c",
            "# c",
            "",
            "<http://e/s> <http://e/p> <<( <http://e/s> <http://e/p> <http://e/o> )>> .",
        ] {
            assert!(parse_line_fast(line, true).is_none(), "devrait être lent : {line}");
        }
    }

    #[test]
    fn single_terms() {
        assert_eq!(
            parse_term(" <http://e/a> ").unwrap(),
            Term::NamedNode(NamedNode::new_unchecked("http://e/a"))
        );
        assert!(parse_term("\"a\"@en").unwrap().is_literal());
        assert!(parse_term("<http://e/a> x").is_err());
    }
}
