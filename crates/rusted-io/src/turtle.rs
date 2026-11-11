//! Turtle 1.2 et TriG 1.2 : analyseur à descente récursive.
//!
//! Un seul analyseur sert les deux syntaxes ; il suit production par production les
//! grammaires `turtle.bnf` et `trig.bnf`. Les triplets sont transmis au fil de l'eau,
//! y compris ceux qu'engendre le sucre syntaxique RDF 1.2 : `<< s p o ~ r >>` émet
//! `r rdf:reifies <<( s p o )>>`, et une annotation `{| … |}` émet le triplet réifiant
//! puis les triplets portés par le réificateur.

use crate::SyntaxError;
use crate::chars::{decode_hex_char, is_pn_chars, is_pn_chars_base, is_pn_chars_u, is_pn_local_esc};
use crate::ntriples::unescape_string;
use rusted_model::iri::{self, IriBase};
use rusted_model::vocab::{rdf, xsd};
use rusted_model::{
    BlankNode, Direction, GraphName, Literal, NamedNode, Quad, Subject, Term, Triple,
};
use std::collections::HashMap;

/// Profondeur maximale d'imbrication des collections, listes de propriétés et
/// annotations. L'analyse est récursive : la borne limite la pile consommée (environ
/// 1 Kio par niveau). L'imbrication des termes-triplets a sa propre borne,
/// [`rusted_model::MAX_TRIPLE_TERM_DEPTH`], commune à toutes les syntaxes.
const MAX_DEPTH: usize = 128;

type PResult<T> = Result<T, SyntaxError>;

struct Parser<'a, 'f> {
    s: &'a str,
    i: usize,
    trig: bool,
    base: Option<IriBase>,
    prefixes: HashMap<String, String>,
    prefix_order: Vec<String>,
    graph: GraphName,
    sink: &'f mut dyn FnMut(Quad),
    depth: usize,
    /// Imbrication courante des termes-triplets.
    triple_depth: usize,
    /// Mémoire estimée de la table des préfixes, et sa borne.
    prefix_bytes: usize,
    prefix_limit: usize,
    too_large: bool,
}

/// Mémoire estimée d'un préfixe déclaré, hors texte : son entrée dans la table (qui
/// croît par doublement), sa place dans la liste ordonnée et les en-têtes des chaînes.
const PREFIX_ENTRY_BYTES: usize = 192;

/// Analyse un document Turtle (`trig == false`) ou TriG (`trig == true`).
///
/// Renvoie les préfixes déclarés, dans l'ordre de leur première déclaration.
pub fn parse_str(
    input: &str,
    trig: bool,
    base_iri: Option<&str>,
    sink: &mut dyn FnMut(Quad),
) -> Result<Vec<(String, String)>, SyntaxError> {
    parse_str_within(input, trig, base_iri, usize::MAX, sink).map_err(|error| match error {
        crate::BoundedParseError::Syntax(error) => error,
        crate::BoundedParseError::TooLarge => SyntaxError::new(1, 1, TOO_MANY_PREFIXES),
    })
}

const TOO_MANY_PREFIXES: &str = "table des préfixes trop volumineuse pour la mémoire disponible";

/// Comme [`parse_str`], sans que la table des préfixes dépasse `max_prefix_bytes`
/// octets (estimés). C'est la seule structure que l'analyse retient : les quads sont
/// transmis au fil du texte.
pub fn parse_str_within(
    input: &str,
    trig: bool,
    base_iri: Option<&str>,
    max_prefix_bytes: usize,
    sink: &mut dyn FnMut(Quad),
) -> Result<Vec<(String, String)>, crate::BoundedParseError> {
    let mut too_large = false;
    parse_inner(input, trig, base_iri, max_prefix_bytes, sink, &mut too_large).map_err(|error| {
        if too_large { crate::BoundedParseError::TooLarge } else { crate::BoundedParseError::Syntax(error) }
    })
}

fn parse_inner(
    input: &str,
    trig: bool,
    base_iri: Option<&str>,
    max_prefix_bytes: usize,
    sink: &mut dyn FnMut(Quad),
    too_large: &mut bool,
) -> Result<Vec<(String, String)>, SyntaxError> {
    let base = match base_iri {
        Some(b) => Some(
            IriBase::parse(b)
                .map_err(|e| SyntaxError::new(1, 1, format!("IRI de base invalide : {e}")))?,
        ),
        None => None,
    };
    let mut parser = Parser {
        s: input,
        i: 0,
        trig,
        base,
        prefixes: HashMap::new(),
        prefix_order: Vec::new(),
        graph: GraphName::DefaultGraph,
        sink,
        depth: 0,
        triple_depth: 0,
        prefix_bytes: 0,
        prefix_limit: max_prefix_bytes,
        too_large: false,
    };
    let outcome = parser.document();
    *too_large = parser.too_large;
    outcome?;
    let Parser { mut prefixes, prefix_order, .. } = parser;
    Ok(prefix_order
        .into_iter()
        .filter_map(|p| prefixes.remove(&p).map(|iri| (p, iri)))
        .collect())
}

fn named(iri: &str) -> NamedNode {
    NamedNode::new_unchecked(iri)
}

impl<'a> Parser<'a, '_> {
    // ----- utilitaires lexicaux --------------------------------------------------

    fn error<T>(&self, message: impl Into<String>) -> PResult<T> {
        Err(SyntaxError::at(self.s, self.i, message))
    }

    fn error_at<T>(&self, offset: usize, message: impl Into<String>) -> PResult<T> {
        Err(SyntaxError::at(self.s, offset, message))
    }

    fn bytes(&self) -> &'a [u8] {
        self.s.as_bytes()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes().get(self.i).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes().get(self.i + offset).copied()
    }

    fn peek_char(&self) -> Option<char> {
        self.s[self.i..].chars().next()
    }

    fn rest(&self) -> &'a str {
        &self.s[self.i..]
    }

    fn skip_ws(&mut self) {
        let b = self.bytes();
        while let Some(&c) = b.get(self.i) {
            match c {
                b' ' | b'\t' | b'\r' | b'\n' => self.i += 1,
                b'#' => {
                    while let Some(&c) = b.get(self.i) {
                        if c == b'\n' || c == b'\r' {
                            break;
                        }
                        self.i += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn eat_str(&mut self, s: &str) -> bool {
        if self.rest().starts_with(s) {
            self.i += s.len();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: u8) -> PResult<()> {
        self.skip_ws();
        if self.eat(c) {
            Ok(())
        } else {
            self.error(format!("« {} » attendu", c as char))
        }
    }

    /// Vrai si le caractère situé à `offset` ne peut pas prolonger un nom.
    fn is_word_end(&self, offset: usize) -> bool {
        match self.s[offset..].chars().next() {
            None => true,
            Some(c) => !(is_pn_chars(c) || c == ':'),
        }
    }

    /// Reconnaît un mot-clé insensible à la casse suivi d'une fin de mot.
    fn eat_keyword_ci(&mut self, keyword: &str) -> bool {
        let end = self.i + keyword.len();
        if end <= self.s.len()
            && self.s.is_char_boundary(end)
            && self.s[self.i..end].eq_ignore_ascii_case(keyword)
            && self.is_word_end(end)
        {
            self.i = end;
            true
        } else {
            false
        }
    }

    /// Reconnaît un mot-clé sensible à la casse suivi d'une fin de mot.
    fn eat_keyword(&mut self, keyword: &str) -> bool {
        let end = self.i + keyword.len();
        if self.rest().starts_with(keyword) && self.is_word_end(end) {
            // « a.b:c » est un nom préfixé, pas le mot-clé suivi d'un point.
            self.i = end;
            true
        } else {
            false
        }
    }

    /// Reconnaît une directive en « @ » (`@prefix`, `@base`, `@version`).
    fn eat_at_keyword(&mut self, keyword: &str) -> bool {
        if !self.rest().starts_with(keyword) {
            return false;
        }
        let end = self.i + keyword.len();
        match self.bytes().get(end) {
            Some(c) if c.is_ascii_alphanumeric() || *c == b'-' => false,
            _ => {
                self.i = end;
                true
            }
        }
    }

    fn enter(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.error("structures trop profondément imbriquées");
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    fn emit(&mut self, subject: Subject, predicate: NamedNode, object: Term) {
        (self.sink)(Quad { subject, predicate, object, graph_name: self.graph.clone() });
    }

    // ----- termes ----------------------------------------------------------------

    /// `IRIREF`, résolue par rapport à la base ; précondition : caractère courant `<`.
    fn iriref(&mut self) -> PResult<NamedNode> {
        let start = self.i + 1;
        let b = self.bytes();
        let mut j = start;
        let mut value = String::new();
        let mut chunk = start;
        loop {
            match b.get(j) {
                None => return self.error("IRI non terminée"),
                Some(b'>') => break,
                Some(b'\\') => {
                    value.push_str(&self.s[chunk..j]);
                    let len = match b.get(j + 1) {
                        Some(b'u') => 4,
                        Some(b'U') => 8,
                        _ => return self.error_at(j, "échappement invalide dans une IRI"),
                    };
                    let decoded = b.get(j + 2..j + 2 + len).and_then(decode_hex_char);
                    match decoded {
                        Some(c) if !iri::is_forbidden_iri_char(c) => value.push(c),
                        Some(_) => return self.error_at(j, "caractère interdit dans une IRI"),
                        None => return self.error_at(j, "échappement Unicode invalide"),
                    }
                    j += 2 + len;
                    chunk = j;
                }
                Some(&c)
                    if c <= 0x20 || matches!(c, b'<' | b'"' | b'{' | b'}' | b'|' | b'^' | b'`') =>
                {
                    return self.error_at(j, "caractère interdit dans une IRI");
                }
                Some(_) => j += 1,
            }
        }
        value.push_str(&self.s[chunk..j]);
        let resolved = match &self.base {
            Some(base) => base.resolve(&value),
            None => iri::resolve(None, &value),
        };
        match resolved {
            Ok(iri) => {
                self.i = j + 1;
                Ok(NamedNode::new_unchecked(iri))
            }
            Err(e) => self.error_at(start, e.to_string()),
        }
    }

    /// Fin d'un `PN_PREFIX` commençant à la position courante (éventuellement vide).
    fn pn_prefix_end(&self) -> usize {
        let mut chars = self.s[self.i..].char_indices();
        let mut end = self.i;
        match chars.next() {
            Some((_, c)) if is_pn_chars_base(c) => end += c.len_utf8(),
            _ => return end,
        }
        for (off, c) in chars {
            if is_pn_chars(c) || c == '.' {
                end = self.i + off + c.len_utf8();
            } else {
                break;
            }
        }
        while self.bytes()[end - 1] == b'.' {
            end -= 1;
        }
        end
    }

    /// Vrai si un nom préfixé (`PNAME_NS` ou `PNAME_LN`) commence à la position courante.
    fn at_prefixed_name(&self) -> bool {
        self.bytes().get(self.pn_prefix_end()) == Some(&b':')
    }

    /// `PrefixedName` ; précondition : [`Self::at_prefixed_name`].
    fn prefixed_name(&mut self) -> PResult<NamedNode> {
        let prefix_end = self.pn_prefix_end();
        let prefix = &self.s[self.i..prefix_end];
        let Some(namespace) = self.prefixes.get(prefix) else {
            return self.error(format!("préfixe non déclaré : « {prefix}: »"));
        };
        let mut iri = String::with_capacity(namespace.len() + 16);
        iri.push_str(namespace);
        // PN_LOCAL
        let b = self.bytes();
        let mut j = prefix_end + 1;
        // Longueur de `iri` et position source après le dernier élément qui n'est pas
        // un point non échappé (un nom local ne peut pas se terminer par un point).
        let mut solid_len = iri.len();
        let mut solid_pos = j;
        let mut first = true;
        loop {
            let Some(c) = self.s[j..].chars().next() else { break };
            if c == '%' {
                let ok = b.get(j + 1).is_some_and(u8::is_ascii_hexdigit)
                    && b.get(j + 2).is_some_and(u8::is_ascii_hexdigit);
                if !ok {
                    return self.error_at(j, "échappement « % » invalide dans un nom local");
                }
                iri.push_str(&self.s[j..j + 3]);
                j += 3;
            } else if c == '\\' {
                match self.s[j + 1..].chars().next() {
                    Some(e) if is_pn_local_esc(e) => {
                        iri.push(e);
                        j += 1 + e.len_utf8();
                    }
                    _ => return self.error_at(j, "échappement invalide dans un nom local"),
                }
            } else if c == '.' && !first {
                iri.push('.');
                j += 1;
                first = false;
                continue;
            } else if is_pn_chars_u(c)
                || c == ':'
                || c.is_ascii_digit()
                || (!first && is_pn_chars(c))
            {
                iri.push(c);
                j += c.len_utf8();
            } else {
                break;
            }
            first = false;
            solid_len = iri.len();
            solid_pos = j;
        }
        iri.truncate(solid_len);
        self.i = solid_pos;
        Ok(NamedNode::new_unchecked(iri))
    }

    /// `iri ::= IRIREF | PrefixedName`.
    fn iri(&mut self) -> PResult<NamedNode> {
        if self.peek() == Some(b'<') {
            if self.peek_at(1) == Some(b'<') {
                return self.error("IRI attendue");
            }
            self.iriref()
        } else if self.at_prefixed_name() {
            self.prefixed_name()
        } else {
            self.error("IRI attendue")
        }
    }

    /// `BLANK_NODE_LABEL` ; précondition : caractère courant `_`.
    fn blank_node_label(&mut self) -> PResult<BlankNode> {
        if !self.rest().starts_with("_:") {
            return self.error("« _: » attendu");
        }
        let start = self.i + 2;
        let mut chars = self.s[start..].char_indices();
        let mut end = match chars.next() {
            Some((_, c)) if is_pn_chars_u(c) || c.is_ascii_digit() => start + c.len_utf8(),
            _ => return self.error("étiquette de nœud anonyme invalide"),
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

    /// `ANON ::= '[' WS* ']'` : consommé seulement s'il est présent.
    fn try_anon(&mut self) -> Option<BlankNode> {
        if self.peek() != Some(b'[') {
            return None;
        }
        let saved = self.i;
        self.i += 1;
        self.skip_ws();
        if self.eat(b']') {
            Some(BlankNode::fresh())
        } else {
            self.i = saved;
            None
        }
    }

    /// `BlankNode ::= BLANK_NODE_LABEL | ANON`.
    fn blank_node(&mut self) -> PResult<BlankNode> {
        match self.peek() {
            Some(b'_') => self.blank_node_label(),
            Some(b'[') => match self.try_anon() {
                Some(b) => Ok(b),
                None => self.error("« [] » attendu : liste de propriétés interdite ici"),
            },
            _ => self.error("nœud anonyme attendu"),
        }
    }

    /// Chaîne courte ou longue ; renvoie sa valeur décodée.
    fn string(&mut self, allow_long: bool) -> PResult<String> {
        let b = self.bytes();
        let quote = b[self.i];
        let long = b.get(self.i + 1) == Some(&quote) && b.get(self.i + 2) == Some(&quote);
        if long && !allow_long {
            return self.error("chaîne longue interdite ici");
        }
        let start = self.i + if long { 3 } else { 1 };
        let mut j = start;
        let mut has_escape = false;
        loop {
            match b.get(j) {
                None => return self.error("chaîne non terminée"),
                Some(b'\\') => {
                    has_escape = true;
                    j += 2;
                }
                Some(&c) if c == quote => {
                    if !long {
                        break;
                    }
                    if b.get(j + 1) == Some(&quote) && b.get(j + 2) == Some(&quote) {
                        break;
                    }
                    j += 1;
                }
                Some(b'\n' | b'\r') if !long => {
                    return self.error_at(j, "saut de ligne dans une chaîne courte");
                }
                Some(_) => j += 1,
            }
        }
        if j > b.len() {
            return self.error("chaîne non terminée");
        }
        let raw = &self.s[start..j];
        let value = if has_escape {
            match unescape_string(raw) {
                Ok(v) => v,
                Err((at, message)) => return self.error_at(start + at, message),
            }
        } else {
            raw.to_owned()
        };
        self.i = j + if long { 3 } else { 1 };
        Ok(value)
    }

    /// `RDFLiteral ::= String ( LANG_DIR | '^^' iri )?`.
    fn rdf_literal(&mut self) -> PResult<Literal> {
        let value = self.string(true)?;
        let after_string = self.i;
        self.skip_ws();
        match self.peek() {
            Some(b'@') => {
                let b = self.bytes();
                let start = self.i + 1;
                let mut j = start;
                while j < b.len() && b[j].is_ascii_alphabetic() {
                    j += 1;
                }
                if j == start {
                    return self.error("étiquette de langue attendue");
                }
                while j + 1 < b.len() && b[j] == b'-' && b[j + 1].is_ascii_alphanumeric() {
                    j += 1;
                    while j < b.len() && b[j].is_ascii_alphanumeric() {
                        j += 1;
                    }
                }
                if !rusted_model::lang::is_well_formed(&self.s[start..j]) {
                    return self.error_at(start, "étiquette de langue mal formée");
                }
                let lang = self.s[start..j].to_ascii_lowercase();
                let mut direction = None;
                if self.s[j..].starts_with("--") {
                    let dir_start = j + 2;
                    let mut k = dir_start;
                    while k < b.len() && b[k].is_ascii_alphabetic() {
                        k += 1;
                    }
                    match Direction::parse(&self.s[dir_start..k]) {
                        Some(d) => direction = Some(d),
                        None => {
                            return self
                                .error_at(dir_start, "direction de base invalide (ltr ou rtl)");
                        }
                    }
                    j = k;
                }
                self.i = j;
                Ok(Literal::new_lang_dir_unchecked(value, lang, direction))
            }
            Some(b'^') if self.peek_at(1) == Some(b'^') => {
                self.i += 2;
                self.skip_ws();
                let start = self.i;
                let datatype = self.iri()?;
                if matches!(datatype.as_str(), rdf::LANG_STRING | rdf::DIR_LANG_STRING) {
                    return self.error_at(start, "ce type de données exige une étiquette de langue");
                }
                Ok(Literal::new_typed(value, datatype))
            }
            _ => {
                self.i = after_string;
                Ok(Literal::new_simple(value))
            }
        }
    }

    fn exponent_end(&self, at: usize) -> Option<usize> {
        let b = self.bytes();
        if !matches!(b.get(at), Some(b'e' | b'E')) {
            return None;
        }
        let mut k = at + 1;
        if matches!(b.get(k), Some(b'+' | b'-')) {
            k += 1;
        }
        let digits = k;
        while b.get(k).is_some_and(u8::is_ascii_digit) {
            k += 1;
        }
        (k > digits).then_some(k)
    }

    /// `NumericLiteral` : consommé seulement si un nombre commence ici.
    fn try_number(&mut self) -> Option<Literal> {
        let b = self.bytes();
        let mut j = self.i;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let int_start = j;
        while b.get(j).is_some_and(u8::is_ascii_digit) {
            j += 1;
        }
        let has_int = j > int_start;
        let (end, datatype) = if b.get(j) == Some(&b'.') {
            let mut k = j + 1;
            while b.get(k).is_some_and(u8::is_ascii_digit) {
                k += 1;
            }
            if k > j + 1 {
                match self.exponent_end(k) {
                    Some(e) => (e, xsd::DOUBLE),
                    None => (k, xsd::DECIMAL),
                }
            } else if has_int {
                match self.exponent_end(j + 1) {
                    Some(e) => (e, xsd::DOUBLE),
                    None => (j, xsd::INTEGER),
                }
            } else {
                return None;
            }
        } else if has_int {
            match self.exponent_end(j) {
                Some(e) => (e, xsd::DOUBLE),
                None => (j, xsd::INTEGER),
            }
        } else {
            return None;
        };
        let literal = Literal::new_typed(&self.s[self.i..end], named(datatype));
        self.i = end;
        Some(literal)
    }

    /// `literal ::= RDFLiteral | NumericLiteral | BooleanLiteral`.
    fn literal(&mut self) -> PResult<Literal> {
        match self.peek() {
            Some(b'"' | b'\'') => self.rdf_literal(),
            Some(b'+' | b'-' | b'.' | b'0'..=b'9') => match self.try_number() {
                Some(l) => Ok(l),
                None => self.error("littéral numérique invalide"),
            },
            _ => {
                if self.eat_keyword("true") {
                    Ok(Literal::new_typed("true", named(xsd::BOOLEAN)))
                } else if self.eat_keyword("false") {
                    Ok(Literal::new_typed("false", named(xsd::BOOLEAN)))
                } else {
                    self.error("littéral attendu")
                }
            }
        }
    }

    /// `verb ::= predicate | 'a'`.
    fn verb(&mut self) -> PResult<NamedNode> {
        self.skip_ws();
        if self.peek() == Some(b'a') && !self.at_prefixed_name() && self.eat_keyword("a") {
            return Ok(named(rdf::TYPE));
        }
        match self.iri() {
            Ok(iri) => Ok(iri),
            Err(_) => self.error("prédicat attendu"),
        }
    }

    /// Vrai si un verbe peut commencer à la position courante.
    fn at_verb(&self) -> bool {
        match self.peek_char() {
            Some('<') => self.peek_at(1) != Some(b'<'),
            Some(':') => true,
            Some(c) => is_pn_chars_base(c),
            None => false,
        }
    }

    // ----- constructions RDF 1.2 -------------------------------------------------

    /// Terme d'un réificateur après `~` : `(iri | BlankNode)?`, nœud neuf par défaut.
    fn reifier_term(&mut self) -> PResult<Subject> {
        self.skip_ws();
        match self.peek_char() {
            Some('<') if self.peek_at(1) != Some(b'<') => Ok(Subject::NamedNode(self.iriref()?)),
            Some('_') => Ok(Subject::BlankNode(self.blank_node_label()?)),
            Some('[') => Ok(Subject::BlankNode(self.blank_node()?)),
            Some(_) if self.at_prefixed_name() => Ok(Subject::NamedNode(self.prefixed_name()?)),
            _ => Ok(Subject::BlankNode(BlankNode::fresh())),
        }
    }

    /// `tripleTerm ::= '<<(' ttSubject verb ttObject ')>>'` ; précondition : `<<(`.
    fn triple_term(&mut self) -> PResult<Triple> {
        self.triple_depth += 1;
        if self.triple_depth > rusted_model::MAX_TRIPLE_TERM_DEPTH {
            return self.error("termes-triplets trop profondément imbriqués");
        }
        self.i += 3;
        self.skip_ws();
        let subject = match self.peek() {
            Some(b'_' | b'[') => Subject::BlankNode(self.blank_node()?),
            _ => Subject::NamedNode(self.iri()?),
        };
        let predicate = self.verb()?;
        self.skip_ws();
        let object = match self.peek() {
            Some(b'<') if self.rest().starts_with("<<(") => {
                Term::Triple(Box::new(self.triple_term()?))
            }
            Some(b'<') if self.peek_at(1) == Some(b'<') => {
                return self.error("triplet réifié interdit dans un terme-triplet");
            }
            Some(b'_' | b'[') => Term::BlankNode(self.blank_node()?),
            Some(b'"' | b'\'' | b'+' | b'-' | b'.' | b'0'..=b'9') => {
                Term::Literal(self.literal()?)
            }
            _ => {
                if self.at_prefixed_name() || self.peek() == Some(b'<') {
                    Term::NamedNode(self.iri()?)
                } else {
                    Term::Literal(self.literal()?)
                }
            }
        };
        self.skip_ws();
        if !self.eat_str(")>>") {
            return self.error("« )>> » attendu");
        }
        self.triple_depth -= 1;
        Ok(Triple { subject, predicate, object })
    }

    /// `reifiedTriple ::= '<<' rtSubject verb rtObject reifier? '>>'` ; précondition : `<<`.
    ///
    /// Émet le triplet réifiant et renvoie le réificateur.
    fn reified_triple(&mut self) -> PResult<Subject> {
        self.enter()?;
        self.i += 2;
        self.skip_ws();
        let subject = match self.peek() {
            Some(b'<') if self.rest().starts_with("<<(") => {
                return self.error("un terme-triplet ne peut pas être sujet");
            }
            Some(b'<') if self.peek_at(1) == Some(b'<') => self.reified_triple()?,
            Some(b'_' | b'[') => Subject::BlankNode(self.blank_node()?),
            _ => Subject::NamedNode(self.iri()?),
        };
        let predicate = self.verb()?;
        self.skip_ws();
        let object = match self.peek() {
            Some(b'<') if self.rest().starts_with("<<(") => {
                Term::Triple(Box::new(self.triple_term()?))
            }
            Some(b'<') if self.peek_at(1) == Some(b'<') => Term::from(self.reified_triple()?),
            Some(b'_' | b'[') => Term::BlankNode(self.blank_node()?),
            Some(b'"' | b'\'' | b'+' | b'-' | b'.' | b'0'..=b'9') => {
                Term::Literal(self.literal()?)
            }
            _ => {
                if self.at_prefixed_name() || self.peek() == Some(b'<') {
                    Term::NamedNode(self.iri()?)
                } else {
                    Term::Literal(self.literal()?)
                }
            }
        };
        self.skip_ws();
        let reifier = if self.eat(b'~') {
            self.reifier_term()?
        } else {
            Subject::BlankNode(BlankNode::fresh())
        };
        self.skip_ws();
        if !self.eat_str(">>") {
            return self.error("« >> » attendu");
        }
        self.leave();
        self.emit(
            reifier.clone(),
            named(rdf::REIFIES),
            Term::Triple(Box::new(Triple { subject, predicate, object })),
        );
        Ok(reifier)
    }

    /// `annotation ::= (reifier | annotationBlock)*` pour le triplet `subject predicate object`.
    fn annotation(
        &mut self,
        subject: &Subject,
        predicate: &NamedNode,
        object: &Term,
    ) -> PResult<()> {
        let mut reifier: Option<Subject> = None;
        loop {
            self.skip_ws();
            let is_reifier = self.peek() == Some(b'~');
            let is_block = self.rest().starts_with("{|");
            if !is_reifier && !is_block {
                return Ok(());
            }
            let triple_term = || {
                Term::Triple(Box::new(Triple {
                    subject: subject.clone(),
                    predicate: predicate.clone(),
                    object: object.clone(),
                }))
            };
            if is_reifier {
                self.i += 1;
                let r = self.reifier_term()?;
                self.emit(r.clone(), named(rdf::REIFIES), triple_term());
                reifier = Some(r);
            } else {
                self.i += 2;
                let r = match reifier.take() {
                    Some(r) => r,
                    None => {
                        let r = Subject::BlankNode(BlankNode::fresh());
                        self.emit(r.clone(), named(rdf::REIFIES), triple_term());
                        r
                    }
                };
                self.enter()?;
                self.predicate_object_list(&r)?;
                self.leave();
                self.skip_ws();
                if !self.eat_str("|}") {
                    return self.error("« |} » attendu");
                }
            }
        }
    }

    // ----- structures ------------------------------------------------------------

    /// `blankNodePropertyList ::= '[' predicateObjectList ']'` ; précondition : `[`.
    fn blank_node_property_list(&mut self) -> PResult<BlankNode> {
        self.enter()?;
        self.i += 1;
        let node = BlankNode::fresh();
        self.predicate_object_list(&Subject::BlankNode(node.clone()))?;
        self.expect(b']')?;
        self.leave();
        Ok(node)
    }

    /// `collection ::= '(' object* ')'` ; précondition : `(`.
    fn collection(&mut self) -> PResult<Term> {
        self.enter()?;
        self.i += 1;
        let mut head: Option<BlankNode> = None;
        let mut previous: Option<BlankNode> = None;
        loop {
            self.skip_ws();
            if self.eat(b')') {
                break;
            }
            if self.peek().is_none() {
                return self.error("collection non terminée");
            }
            let node = BlankNode::fresh();
            match &previous {
                None => head = Some(node.clone()),
                Some(p) => {
                    self.emit(p.clone().into(), named(rdf::REST), node.clone().into());
                }
            }
            let object = self.object()?;
            self.emit(node.clone().into(), named(rdf::FIRST), object);
            previous = Some(node);
        }
        if let Some(p) = previous {
            self.emit(p.into(), named(rdf::REST), Term::NamedNode(named(rdf::NIL)));
        }
        self.leave();
        Ok(match head {
            Some(h) => Term::BlankNode(h),
            None => Term::NamedNode(named(rdf::NIL)),
        })
    }

    /// `object` de Turtle.
    fn object(&mut self) -> PResult<Term> {
        self.skip_ws();
        match self.peek() {
            None => self.error("objet attendu"),
            Some(b'<') => {
                if self.rest().starts_with("<<(") {
                    Ok(Term::Triple(Box::new(self.triple_term()?)))
                } else if self.peek_at(1) == Some(b'<') {
                    Ok(Term::from(self.reified_triple()?))
                } else {
                    Ok(Term::NamedNode(self.iriref()?))
                }
            }
            Some(b'[') => match self.try_anon() {
                Some(b) => Ok(Term::BlankNode(b)),
                None => Ok(Term::BlankNode(self.blank_node_property_list()?)),
            },
            Some(b'(') => self.collection(),
            Some(b'_') => Ok(Term::BlankNode(self.blank_node_label()?)),
            Some(b'"' | b'\'' | b'+' | b'-' | b'.' | b'0'..=b'9') => {
                Ok(Term::Literal(self.literal()?))
            }
            Some(_) => {
                if self.at_prefixed_name() {
                    Ok(Term::NamedNode(self.prefixed_name()?))
                } else {
                    match self.literal() {
                        Ok(l) => Ok(Term::Literal(l)),
                        Err(_) => self.error("objet attendu"),
                    }
                }
            }
        }
    }

    /// `objectList ::= object annotation ( ',' object annotation )*`.
    fn object_list(&mut self, subject: &Subject, predicate: &NamedNode) -> PResult<()> {
        loop {
            let object = self.object()?;
            self.emit(subject.clone(), predicate.clone(), object.clone());
            self.annotation(subject, predicate, &object)?;
            self.skip_ws();
            if !self.eat(b',') {
                return Ok(());
            }
        }
    }

    /// `predicateObjectList ::= verb objectList (';' (verb objectList)? )*`.
    fn predicate_object_list(&mut self, subject: &Subject) -> PResult<()> {
        loop {
            let predicate = self.verb()?;
            self.object_list(subject, &predicate)?;
            loop {
                self.skip_ws();
                if !self.eat(b';') {
                    return Ok(());
                }
                self.skip_ws();
                if self.at_verb() {
                    break;
                }
            }
        }
    }

    /// `triples` de Turtle (sans le point final).
    fn triples(&mut self) -> PResult<()> {
        self.skip_ws();
        match self.peek() {
            Some(b'[') => match self.try_anon() {
                Some(b) => self.predicate_object_list(&Subject::BlankNode(b)),
                None => {
                    let node = Subject::BlankNode(self.blank_node_property_list()?);
                    self.skip_ws();
                    if self.at_verb() { self.predicate_object_list(&node) } else { Ok(()) }
                }
            },
            Some(b'(') => {
                let start = self.i;
                match self.collection()?.into_subject() {
                    Some(subject) => self.predicate_object_list(&subject),
                    None => self.error_at(start, "sujet invalide"),
                }
            }
            Some(b'<') if self.peek_at(1) == Some(b'<') => {
                if self.rest().starts_with("<<(") {
                    return self.error("un terme-triplet ne peut pas être sujet");
                }
                let reifier = self.reified_triple()?;
                self.skip_ws();
                if self.at_verb() { self.predicate_object_list(&reifier) } else { Ok(()) }
            }
            Some(b'_') => {
                let subject = Subject::BlankNode(self.blank_node_label()?);
                self.predicate_object_list(&subject)
            }
            Some(_) => {
                let subject = match self.iri() {
                    Ok(iri) => Subject::NamedNode(iri),
                    Err(e) => {
                        return if self.peek() == Some(b'<') || self.at_prefixed_name() {
                            Err(e)
                        } else {
                            self.error("sujet attendu")
                        };
                    }
                };
                self.predicate_object_list(&subject)
            }
            None => self.error("triplet attendu"),
        }
    }

    // ----- directives ------------------------------------------------------------

    fn declare_prefix(&mut self, with_dot: bool) -> PResult<()> {
        self.skip_ws();
        let prefix_end = self.pn_prefix_end();
        if self.bytes().get(prefix_end) != Some(&b':') {
            return self.error("préfixe attendu (« nom: »)");
        }
        let prefix = self.s[self.i..prefix_end].to_owned();
        self.i = prefix_end + 1;
        self.skip_ws();
        if self.peek() != Some(b'<') {
            return self.error("IRI attendue après le préfixe");
        }
        let iri = self.iriref()?;
        if with_dot {
            self.expect(b'.')?;
        }
        let iri = iri.into_string();
        // La table est comptée avant de grandir : une nouvelle entrée, ou la différence
        // de longueur avec l'IRI que remplace une nouvelle déclaration du même préfixe.
        let bytes = match self.prefixes.get(&prefix) {
            Some(previous) => self.prefix_bytes.saturating_sub(previous.len()),
            None => self.prefix_bytes.saturating_add(PREFIX_ENTRY_BYTES + 2 * prefix.len()),
        }
        .saturating_add(iri.len());
        if bytes > self.prefix_limit {
            self.too_large = true;
            return self.error(TOO_MANY_PREFIXES);
        }
        self.prefix_bytes = bytes;
        if !self.prefixes.contains_key(&prefix) {
            self.prefix_order.push(prefix.clone());
        }
        self.prefixes.insert(prefix, iri);
        Ok(())
    }

    fn declare_base(&mut self, with_dot: bool) -> PResult<()> {
        self.skip_ws();
        if self.peek() != Some(b'<') {
            return self.error("IRI de base attendue");
        }
        let start = self.i;
        let iri = self.iriref()?;
        match IriBase::parse(iri.into_string()) {
            Ok(base) => self.base = Some(base),
            Err(e) => return self.error_at(start, e.to_string()),
        }
        if with_dot {
            self.expect(b'.')?;
        }
        Ok(())
    }

    fn declare_version(&mut self, with_dot: bool) -> PResult<()> {
        self.skip_ws();
        if !matches!(self.peek(), Some(b'"' | b'\'')) {
            return self.error("chaîne de version attendue");
        }
        self.string(false)?;
        if with_dot {
            self.expect(b'.')?;
        }
        Ok(())
    }

    /// Reconnaît et traite une directive ; renvoie `false` s'il n'y en a pas ici.
    fn directive(&mut self) -> PResult<bool> {
        if self.peek() == Some(b'@') {
            if self.eat_at_keyword("@prefix") {
                self.declare_prefix(true)?;
            } else if self.eat_at_keyword("@base") {
                self.declare_base(true)?;
            } else if self.eat_at_keyword("@version") {
                self.declare_version(true)?;
            } else {
                return self.error("directive inconnue");
            }
            return Ok(true);
        }
        if self.at_prefixed_name() {
            return Ok(false);
        }
        if self.eat_keyword_ci("PREFIX") {
            self.declare_prefix(false)?;
        } else if self.eat_keyword_ci("BASE") {
            self.declare_base(false)?;
        } else if self.eat_keyword_ci("VERSION") {
            self.declare_version(false)?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    // ----- documents -------------------------------------------------------------

    /// `wrappedGraph ::= '{' triplesBlock? '}'` ; précondition : `{`.
    fn wrapped_graph(&mut self, name: GraphName) -> PResult<()> {
        self.i += 1;
        self.graph = name;
        loop {
            self.skip_ws();
            if self.eat(b'}') {
                break;
            }
            self.triples()?;
            self.skip_ws();
            if self.eat(b'.') {
                continue;
            }
            if self.eat(b'}') {
                break;
            }
            return self.error("« . » ou « } » attendu");
        }
        self.graph = GraphName::DefaultGraph;
        Ok(())
    }

    /// `block` de TriG.
    fn block(&mut self) -> PResult<()> {
        if self.directive()? {
            return Ok(());
        }
        if !self.at_prefixed_name() && self.eat_keyword_ci("GRAPH") {
            self.skip_ws();
            let name = match self.peek() {
                Some(b'_' | b'[') => GraphName::BlankNode(self.blank_node()?),
                _ => GraphName::NamedNode(self.iri()?),
            };
            self.skip_ws();
            if self.peek() != Some(b'{') {
                return self.error("« { » attendu après le nom du graphe");
            }
            return self.wrapped_graph(name);
        }
        match self.peek() {
            Some(b'{') => self.wrapped_graph(GraphName::DefaultGraph),
            Some(b'[') => match self.try_anon() {
                Some(node) => {
                    self.skip_ws();
                    if self.peek() == Some(b'{') {
                        self.wrapped_graph(GraphName::BlankNode(node))
                    } else {
                        self.predicate_object_list(&Subject::BlankNode(node))?;
                        self.expect(b'.')
                    }
                }
                None => {
                    self.triples()?;
                    self.expect(b'.')
                }
            },
            Some(b'(') => {
                self.triples()?;
                self.expect(b'.')
            }
            Some(b'<') if self.peek_at(1) == Some(b'<') => {
                self.triples()?;
                self.expect(b'.')
            }
            _ => {
                let subject = match self.peek() {
                    Some(b'_') => Subject::BlankNode(self.blank_node_label()?),
                    _ => match self.iri() {
                        Ok(iri) => Subject::NamedNode(iri),
                        Err(e) => {
                            return if self.peek() == Some(b'<') || self.at_prefixed_name() {
                                Err(e)
                            } else {
                                self.error("sujet, graphe ou directive attendu")
                            };
                        }
                    },
                };
                self.skip_ws();
                if self.peek() == Some(b'{') {
                    self.wrapped_graph(subject.into())
                } else {
                    self.predicate_object_list(&subject)?;
                    self.expect(b'.')
                }
            }
        }
    }

    fn document(&mut self) -> PResult<()> {
        loop {
            self.skip_ws();
            if self.i >= self.s.len() {
                return Ok(());
            }
            if self.trig {
                self.block()?;
            } else if !self.directive()? {
                self.triples()?;
                self.expect(b'.')?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: &str, trig: bool) -> Result<Vec<Quad>, SyntaxError> {
        let mut out = Vec::new();
        parse_str(input, trig, Some("http://base/dir/doc"), &mut |q| out.push(q))?;
        Ok(out)
    }

    fn nt(quads: &[Quad]) -> Vec<String> {
        quads.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn prefixes_and_abbreviations() {
        let doc = r#"
            @prefix ex: <http://e/> .
            PREFIX : <#>
            ex:s a ex:C ; ex:p 1, 2.5, 3e0, true, "x"@EN, 'y'^^ex:dt ;
                 ex:q <rel>, :loc, ex:a.b, ex:c\,d ; .
        "#;
        let quads = parse(doc, false).unwrap();
        assert_eq!(
            nt(&quads),
            [
                "<http://e/s> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://e/C> .",
                "<http://e/s> <http://e/p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
                "<http://e/s> <http://e/p> \"2.5\"^^<http://www.w3.org/2001/XMLSchema#decimal> .",
                "<http://e/s> <http://e/p> \"3e0\"^^<http://www.w3.org/2001/XMLSchema#double> .",
                "<http://e/s> <http://e/p> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> .",
                "<http://e/s> <http://e/p> \"x\"@en .",
                "<http://e/s> <http://e/p> \"y\"^^<http://e/dt> .",
                "<http://e/s> <http://e/q> <http://base/dir/rel> .",
                "<http://e/s> <http://e/q> <http://base/dir/doc#loc> .",
                "<http://e/s> <http://e/q> <http://e/a.b> .",
                "<http://e/s> <http://e/q> <http://e/c,d> .",
            ]
        );
    }

    #[test]
    fn collections_and_property_lists() {
        let doc = "@prefix : <http://e/> . :s :p ( 1 [ :q :o ] () ) . [ :a :b ] . [] :c :d .";
        let quads = parse(doc, false).unwrap();
        // 3 éléments × (first + rest) + :s :p tête + :q :o + :a :b + :c :d
        assert_eq!(quads.len(), 6 + 1 + 1 + 1 + 1);
        assert!(quads.iter().any(|q| q.predicate.as_str() == rdf::REST
            && q.object == Term::NamedNode(named(rdf::NIL))));
    }

    #[test]
    fn numbers_followed_by_dot() {
        let quads = parse("@prefix : <http://e/> . :s :p 1. :s :p 1.e2 . :s :p -.5 .", false)
            .unwrap();
        let lexical: Vec<_> = quads
            .iter()
            .map(|q| match &q.object {
                Term::Literal(l) => (l.value().to_owned(), l.datatype().to_owned()),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            lexical,
            [
                ("1".to_owned(), xsd::INTEGER.to_owned()),
                ("1.e2".to_owned(), xsd::DOUBLE.to_owned()),
                ("-.5".to_owned(), xsd::DECIMAL.to_owned()),
            ]
        );
    }

    #[test]
    fn long_strings() {
        let doc = "@prefix : <http://e/> . :s :p \"\"\"a \"b\" \n c\"\"\" , '''x''y''' .";
        let quads = parse(doc, false).unwrap();
        assert_eq!(quads[0].object, Term::Literal(Literal::new_simple("a \"b\" \n c")));
        assert_eq!(quads[1].object, Term::Literal(Literal::new_simple("x''y")));
        assert!(parse("@prefix : <http://e/> . :s :p \"a\nb\" .", false).is_err());
    }

    #[test]
    fn triple_terms_and_reification() {
        let doc = r#"
            @prefix : <http://e/> .
            VERSION "1.2"
            :s :p <<( :a :b "c"@en--ltr )>> .
            << :a :b :c ~ :r >> :saidBy :alice .
            :a :b :c ~ :r2 {| :since 2020 |} {| :until 2021 |} .
            << :a :b :c >> .
        "#;
        let quads = parse(doc, false).unwrap();
        let lines = nt(&quads);
        let tt = "<<( <http://e/a> <http://e/b> <http://e/c> )>>";
        let reifies = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies>";
        assert_eq!(
            lines[0],
            "<http://e/s> <http://e/p> <<( <http://e/a> <http://e/b> \"c\"@en--ltr )>> ."
        );
        assert_eq!(lines[1], format!("<http://e/r> {reifies} {tt} ."));
        assert_eq!(lines[2], "<http://e/r> <http://e/saidBy> <http://e/alice> .");
        assert_eq!(lines[3], "<http://e/a> <http://e/b> <http://e/c> .");
        assert_eq!(lines[4], format!("<http://e/r2> {reifies} {tt} ."));
        assert!(lines[5].starts_with("<http://e/r2> <http://e/since> \"2020\""));
        // Le second bloc d'annotation reçoit son propre réificateur anonyme.
        assert!(lines[6].starts_with("_:") && lines[6].ends_with(&format!("{reifies} {tt} .")));
        assert!(lines[7].starts_with("_:") && lines[7].contains("<http://e/until>"));
        assert_eq!(quads[6].subject, quads[7].subject);
        // Triplet réifié seul : uniquement le triplet réifiant.
        assert!(lines[8].starts_with("_:") && lines[8].ends_with(&format!("{reifies} {tt} .")));
        assert_eq!(quads.len(), 9);
    }

    #[test]
    fn trig_graphs() {
        let doc = r#"
            @prefix : <http://e/> .
            :s :p :o .
            { :s :p :default }
            :g1 { :s :p :o1 . :s :p :o2 }
            GRAPH :g2 { :s :p :o3 . }
            _:g3 { :s :p :o4 }
            [] { :s :p :o5 }
            [ :p :o6 ] .
        "#;
        let quads = parse(doc, true).unwrap();
        assert_eq!(quads.len(), 8);
        assert!(quads[0].graph_name.is_default_graph());
        assert!(quads[1].graph_name.is_default_graph());
        assert_eq!(quads[2].graph_name, GraphName::NamedNode(named("http://e/g1")));
        assert_eq!(quads[4].graph_name, GraphName::NamedNode(named("http://e/g2")));
        assert!(matches!(quads[5].graph_name, GraphName::BlankNode(_)));
        assert!(matches!(quads[6].graph_name, GraphName::BlankNode(_)));
        assert!(quads[7].graph_name.is_default_graph());
        assert!(parse(":g { :s :p :o }", false).is_err());
    }

    #[test]
    fn rejects_invalid_documents() {
        let bad = [
            "@prefix : <http://e/> . :s :p :o",
            "@prefix : <http://e/> . :s :p .",
            ":s :p :o .",
            "@prefix : <http://e/> . :s :p \"x\"@en--up .",
            "@prefix : <http://e/> . <<( :a :b :c )>> :p :o .",
            "@prefix : <http://e/> . :s :p << :a :b ( 1 ) >> .",
            "@prefix : <http://e/> . :s :p <<( :a :b [ :c :d ] )>> .",
            "@prefix : <http://e/> . \"lit\" :p :o .",
            "@prefix : <http://e/> . :s :p :o {| |} .",
            "@prefix : <http://e/> . :s a.",
            "@PREFIX : <http://e/> .",
            "@prefix : <http://e/> . :s :p '''x'''' .",
            "@prefix : <http://e/> . :s :p <http://e/a b> .",
        ];
        for doc in bad {
            assert!(parse(doc, false).is_err(), "devrait être refusé : {doc}");
        }
    }

    #[test]
    fn returns_prefixes() {
        let prefixes =
            parse_str("@prefix b: <http://b/> . PREFIX a: <http://a/>", false, None, &mut |_| {})
                .unwrap();
        assert_eq!(
            prefixes,
            [("b".to_owned(), "http://b/".to_owned()), ("a".to_owned(), "http://a/".to_owned())]
        );
    }
}
