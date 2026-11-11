//! Analyse lexicale de SPARQL 1.2.
//!
//! Les séquences d'échappement (`\n`, `\uXXXX`, `\~` dans un nom local…) sont traitées
//! ici : l'analyseur syntaxique ne voit que des valeurs décodées.

use rusted_io::SyntaxError;
use rusted_io::chars::{decode_hex_char, is_pn_chars, is_pn_chars_base, is_pn_chars_u, is_pn_local_esc};

/// Unité lexicale.
#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    /// `<…>` : contenu décodé, non résolu.
    Iri(String),
    /// `préfixe:local` (le nom local est décodé).
    PrefixedName(String, String),
    /// `_:étiquette`.
    BlankNodeLabel(String),
    /// `?nom` ou `$nom`.
    Var(String),
    /// `@langue` ou `@langue--direction`, sans l'arobase.
    LangDir(String),
    Integer(String),
    Decimal(String),
    Double(String),
    /// Chaîne, valeur décodée.
    String(String),
    /// Mot nu : mot-clé, `a`, `true`, `false`.
    Word(String),
    Punct(&'static str),
    Eof,
}

impl Token {
    /// Octets de texte que l'unité tient dans le tas.
    fn text_bytes(&self) -> usize {
        match self {
            Token::Iri(text)
            | Token::BlankNodeLabel(text)
            | Token::Var(text)
            | Token::LangDir(text)
            | Token::Integer(text)
            | Token::Decimal(text)
            | Token::Double(text)
            | Token::String(text)
            | Token::Word(text) => text.len(),
            Token::PrefixedName(prefix, local) => prefix.len() + local.len(),
            Token::Punct(_) | Token::Eof => 0,
        }
    }
}

/// Mémoire que prend l'analyse d'une requête, estimée en octets, et son plafond.
///
/// Le texte d'une requête ne borne pas la mémoire qu'il coûte : chaque unité lexicale
/// devient une unité en mémoire puis un nœud de l'arbre, bien plus gros qu'elle (un
/// chiffre d'un bloc `VALUES` occupe deux octets de texte et plus de deux cents en
/// mémoire), et chaque nom préfixé ou IRI relative est développé — un préfixe de
/// 100 Ko employé vingt mille fois fait deux gigaoctets. Sont donc comptés : le texte,
/// chaque unité lexicale ([`TOKEN_BYTES`], plus deux fois son texte : l'unité, puis le
/// terme de l'arbre) et chaque IRI développée.
#[derive(Debug)]
pub(crate) struct ParseMemory {
    used: u64,
    limit: u64,
    exceeded: bool,
}

/// Coût estimé d'une unité lexicale et de la part d'arbre qu'elle produit, hors texte.
/// Étalonné sur la mémoire résidente réelle de requêtes de plusieurs millions d'unités
/// (`docs/performances.md`).
pub(crate) const TOKEN_BYTES: usize = 256;

impl ParseMemory {
    pub(crate) fn new(limit: Option<u64>) -> Self {
        Self { used: 0, limit: limit.unwrap_or(u64::MAX), exceeded: false }
    }

    /// Compte `bytes` octets de plus ; faux si le plafond est dépassé.
    #[must_use]
    pub(crate) fn charge(&mut self, bytes: usize) -> bool {
        self.used = self.used.saturating_add(bytes as u64);
        if self.used > self.limit {
            self.exceeded = true;
        }
        !self.exceeded
    }

    /// Le plafond a-t-il été dépassé ?
    pub(crate) fn exceeded(&self) -> bool {
        self.exceeded
    }

    /// Octets comptés jusqu'ici.
    pub(crate) fn used(&self) -> u64 {
        self.used
    }
}

/// Message de l'erreur rendue quand l'analyse dépasse son plafond de mémoire.
pub(crate) const TOO_LARGE: &str = "la requête dépasse le plafond de mémoire";

const PUNCTUATION: [&str; 31] = [
    "<<(", ")>>", "<<", ">>", "{|", "|}", "||", "&&", "!=", "<=", ">=", "^^", "{", "}", "(", ")", "[",
    "]", ".", ",", ";", "=", "<", ">", "+", "-", "*", "/", "!", "^", "|",
];

struct Lexer<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

/// Découpe `input` en unités lexicales, chacune accompagnée de son décalage en octets.
/// La dernière unité est toujours [`Token::Eof`].
pub fn tokenize(input: &str) -> Result<Vec<(Token, usize)>, SyntaxError> {
    tokenize_within(input, &mut ParseMemory::new(None))
}

/// Comme [`tokenize`], en comptant dans `memory` le texte et chaque unité ; échoue
/// dès que le plafond est dépassé (`memory.exceeded()` le signale).
pub(crate) fn tokenize_within(input: &str, memory: &mut ParseMemory) -> Result<Vec<(Token, usize)>, SyntaxError> {
    if !memory.charge(input.len()) {
        return Err(SyntaxError::new(1, 1, TOO_LARGE));
    }
    let mut lexer = Lexer { input, bytes: input.as_bytes(), pos: 0 };
    let mut tokens = Vec::new();
    loop {
        lexer.skip_blank();
        let start = lexer.pos;
        if start >= input.len() {
            tokens.push((Token::Eof, start));
            return Ok(tokens);
        }
        let token = lexer.token()?;
        if !memory.charge(TOKEN_BYTES + 2 * token.text_bytes()) {
            return Err(SyntaxError::at(input, start, TOO_LARGE));
        }
        tokens.push((token, start));
    }
}

fn is_varname_start(c: char) -> bool {
    is_pn_chars_u(c) || c.is_ascii_digit()
}

fn is_varname_char(c: char) -> bool {
    is_varname_start(c) || matches!(c, '\u{00B7}' | '\u{0300}'..='\u{036F}' | '\u{203F}'..='\u{2040}')
}

impl<'a> Lexer<'a> {
    fn error<T>(&self, offset: usize, message: impl Into<String>) -> Result<T, SyntaxError> {
        Err(SyntaxError::at(self.input, offset, message))
    }

    fn peek_byte(&self, ahead: usize) -> u8 {
        self.bytes.get(self.pos + ahead).copied().unwrap_or(0)
    }

    fn char_at(&self, offset: usize) -> Option<char> {
        self.input[offset..].chars().next()
    }

    fn skip_blank(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                b'#' => {
                    while self.pos < self.bytes.len() && !matches!(self.bytes[self.pos], b'\n' | b'\r') {
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn token(&mut self) -> Result<Token, SyntaxError> {
        let start = self.pos;
        let b = self.bytes[start];
        match b {
            b'<' => {
                if let Some(token) = self.iri_ref()? {
                    return Ok(token);
                }
                self.punctuation()
            }
            b'"' | b'\'' => self.string(),
            b'?' | b'$' => {
                let mut end = start + 1;
                if self.char_at(end).is_some_and(is_varname_start) {
                    while let Some(c) = self.char_at(end) {
                        if !is_varname_char(c) {
                            break;
                        }
                        end += c.len_utf8();
                    }
                    self.pos = end;
                    return Ok(Token::Var(self.input[start + 1..end].to_owned()));
                }
                if b == b'?' {
                    self.pos += 1;
                    return Ok(Token::Punct("?"));
                }
                self.error(start, "nom de variable attendu après « $ »")
            }
            b'@' => {
                let mut end = start + 1;
                while self.bytes.get(end).is_some_and(u8::is_ascii_alphabetic) {
                    end += 1;
                }
                if end == start + 1 {
                    return self.error(start, "étiquette de langue attendue après « @ »");
                }
                while self.bytes.get(end) == Some(&b'-')
                    && self.bytes.get(end + 1).is_some_and(u8::is_ascii_alphanumeric)
                {
                    end += 1;
                    while self.bytes.get(end).is_some_and(u8::is_ascii_alphanumeric) {
                        end += 1;
                    }
                }
                if self.input[end..].starts_with("--")
                    && self.bytes.get(end + 2).is_some_and(u8::is_ascii_alphabetic)
                {
                    end += 2;
                    while self.bytes.get(end).is_some_and(u8::is_ascii_alphabetic) {
                        end += 1;
                    }
                }
                self.pos = end;
                Ok(Token::LangDir(self.input[start + 1..end].to_owned()))
            }
            b'0'..=b'9' => self.number(),
            b'.' if self.peek_byte(1).is_ascii_digit() => self.number(),
            b'_' if self.peek_byte(1) == b':' => {
                let mut end = start + 2;
                match self.char_at(end) {
                    Some(c) if is_pn_chars_u(c) || c.is_ascii_digit() => end += c.len_utf8(),
                    _ => return self.error(start, "étiquette de nœud anonyme invalide"),
                }
                let mut last_valid = end;
                while let Some(c) = self.char_at(end) {
                    if is_pn_chars(c) {
                        end += c.len_utf8();
                        last_valid = end;
                    } else if c == '.' {
                        end += 1;
                    } else {
                        break;
                    }
                }
                self.pos = last_valid;
                Ok(Token::BlankNodeLabel(self.input[start + 2..last_valid].to_owned()))
            }
            b':' => self.prefixed_name(start, start),
            _ => {
                let c = self.char_at(start).unwrap_or('\0');
                if is_pn_chars_base(c) {
                    // Préfixe candidat : PN_CHARS_BASE ((PN_CHARS | '.')* PN_CHARS)?
                    let mut end = start + c.len_utf8();
                    let mut last_valid = end;
                    while let Some(c) = self.char_at(end) {
                        if is_pn_chars(c) {
                            end += c.len_utf8();
                            last_valid = end;
                        } else if c == '.' {
                            end += 1;
                        } else {
                            break;
                        }
                    }
                    if self.bytes.get(last_valid) == Some(&b':') {
                        return self.prefixed_name(start, last_valid);
                    }
                    // Mot nu.
                    let mut end = start;
                    while self.bytes.get(end).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_') {
                        end += 1;
                    }
                    if end == start {
                        return self.error(start, format!("caractère inattendu « {c} »"));
                    }
                    self.pos = end;
                    return Ok(Token::Word(self.input[start..end].to_owned()));
                }
                self.punctuation()
            }
        }
    }

    fn punctuation(&mut self) -> Result<Token, SyntaxError> {
        let rest = &self.input[self.pos..];
        for p in PUNCTUATION {
            if rest.starts_with(p) {
                self.pos += p.len();
                return Ok(Token::Punct(p));
            }
        }
        if rest.starts_with('~') {
            self.pos += 1;
            return Ok(Token::Punct("~"));
        }
        let c = rest.chars().next().unwrap_or('\0');
        self.error(self.pos, format!("caractère inattendu « {c} »"))
    }

    /// Tente de lire un `IRIREF` ; `None` si le `<` courant n'en ouvre pas un.
    fn iri_ref(&mut self) -> Result<Option<Token>, SyntaxError> {
        let start = self.pos;
        let mut value = String::new();
        let mut i = start + 1;
        loop {
            let Some(c) = self.char_at(i) else { return Ok(None) };
            match c {
                '>' => {
                    self.pos = i + 1;
                    return Ok(Some(Token::Iri(value)));
                }
                '\\' => {
                    let digits = match self.bytes.get(i + 1) {
                        Some(b'u') => 4,
                        Some(b'U') => 8,
                        _ => return Ok(None),
                    };
                    let Some(hex) = self.bytes.get(i + 2..i + 2 + digits) else { return Ok(None) };
                    let Some(decoded) = decode_hex_char(hex) else {
                        return self.error(i, "échappement Unicode invalide dans une IRI");
                    };
                    if decoded <= ' ' || matches!(decoded, '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`' | '\\') {
                        return self.error(i, "caractère interdit dans une IRI");
                    }
                    value.push(decoded);
                    i += 2 + digits;
                }
                '<' | '"' | '{' | '}' | '|' | '^' | '`' => return Ok(None),
                c if c <= ' ' => return Ok(None),
                c => {
                    value.push(c);
                    i += c.len_utf8();
                }
            }
        }
    }

    fn string(&mut self) -> Result<Token, SyntaxError> {
        let start = self.pos;
        let quote = self.bytes[start];
        let long = self.peek_byte(1) == quote && self.peek_byte(2) == quote;
        let mut i = start + if long { 3 } else { 1 };
        let mut value = String::new();
        loop {
            let Some(c) = self.char_at(i) else {
                return self.error(start, "chaîne non terminée");
            };
            if c as u32 == u32::from(quote) {
                if !long {
                    self.pos = i + 1;
                    return Ok(Token::String(value));
                }
                if self.bytes.get(i + 1) == Some(&quote) && self.bytes.get(i + 2) == Some(&quote) {
                    self.pos = i + 3;
                    return Ok(Token::String(value));
                }
                value.push(c);
                i += 1;
                continue;
            }
            match c {
                '\\' => {
                    let escape = self.bytes.get(i + 1).copied().unwrap_or(0);
                    let decoded = match escape {
                        b't' => '\t',
                        b'b' => '\u{8}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b'f' => '\u{c}',
                        b'"' => '"',
                        b'\'' => '\'',
                        b'\\' => '\\',
                        b'u' | b'U' => {
                            let digits = if escape == b'u' { 4 } else { 8 };
                            let decoded = self.bytes.get(i + 2..i + 2 + digits).and_then(decode_hex_char);
                            let Some(decoded) = decoded else {
                                return self.error(i, "échappement Unicode invalide");
                            };
                            i += digits;
                            decoded
                        }
                        _ => return self.error(i, "séquence d'échappement invalide"),
                    };
                    value.push(decoded);
                    i += 2;
                }
                '\n' | '\r' if !long => return self.error(start, "saut de ligne dans une chaîne courte"),
                c => {
                    value.push(c);
                    i += c.len_utf8();
                }
            }
        }
    }

    fn number(&mut self) -> Result<Token, SyntaxError> {
        let start = self.pos;
        let mut i = start;
        let digits = |i: &mut usize| {
            let from = *i;
            while self.bytes.get(*i).is_some_and(u8::is_ascii_digit) {
                *i += 1;
            }
            *i > from
        };
        let exponent_length = |i: usize| -> usize {
            if !matches!(self.bytes.get(i), Some(b'e' | b'E')) {
                return 0;
            }
            let mut j = i + 1;
            if matches!(self.bytes.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            let from = j;
            while self.bytes.get(j).is_some_and(u8::is_ascii_digit) {
                j += 1;
            }
            if j > from { j - i } else { 0 }
        };
        digits(&mut i);
        let mut decimal = false;
        if self.bytes.get(i) == Some(&b'.') {
            if self.bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
                i += 1;
                digits(&mut i);
                decimal = true;
            } else if i > start && exponent_length(i + 1) > 0 {
                // `1.e5`
                i += 1;
            }
        }
        let exponent = exponent_length(i);
        i += exponent;
        self.pos = i;
        let text = self.input[start..i].to_owned();
        Ok(if exponent > 0 {
            Token::Double(text)
        } else if decimal {
            Token::Decimal(text)
        } else {
            Token::Integer(text)
        })
    }

    /// Lit un nom préfixé dont le préfixe occupe `start..colon`.
    fn prefixed_name(&mut self, start: usize, colon: usize) -> Result<Token, SyntaxError> {
        let prefix = self.input[start..colon].to_owned();
        let mut i = colon + 1;
        let mut local = String::new();
        // Longueurs (dans `local` et dans l'entrée) au dernier caractère autre que « . ».
        let mut valid = (0, i);
        let mut first = true;
        loop {
            let Some(c) = self.char_at(i) else { break };
            let accepted = if first {
                is_pn_chars_u(c) || c == ':' || c.is_ascii_digit()
            } else {
                is_pn_chars(c) || c == ':' || c == '.'
            };
            if accepted {
                local.push(c);
                i += c.len_utf8();
                if c != '.' {
                    valid = (local.len(), i);
                }
            } else if c == '%' {
                let hex = self.bytes.get(i + 1..i + 3);
                if !hex.is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit)) {
                    return self.error(i, "échappement « % » invalide dans un nom local");
                }
                local.push_str(&self.input[i..i + 3]);
                i += 3;
                valid = (local.len(), i);
            } else if c == '\\' {
                match self.char_at(i + 1) {
                    Some(escaped) if is_pn_local_esc(escaped) => {
                        local.push(escaped);
                        i += 1 + escaped.len_utf8();
                        valid = (local.len(), i);
                    }
                    _ => return self.error(i, "échappement invalide dans un nom local"),
                }
            } else {
                break;
            }
            first = false;
        }
        local.truncate(valid.0);
        self.pos = valid.1;
        Ok(Token::PrefixedName(prefix, local))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex(input: &str) -> Vec<Token> {
        tokenize(input).unwrap().into_iter().map(|(t, _)| t).collect()
    }

    fn p(s: &'static str) -> Token {
        Token::Punct(s)
    }

    #[test]
    fn basic_tokens() {
        assert_eq!(
            lex("SELECT * WHERE { ?s a <http://e/C> . } # fin"),
            [
                Token::Word("SELECT".into()),
                p("*"),
                Token::Word("WHERE".into()),
                p("{"),
                Token::Var("s".into()),
                Token::Word("a".into()),
                Token::Iri("http://e/C".into()),
                p("."),
                p("}"),
                Token::Eof
            ]
        );
    }

    #[test]
    fn names_numbers_and_strings() {
        assert_eq!(
            lex("ex:a.b. :x _:b1. p:%41\\~ 12 1.5 .5 1e3 1.e3 2.E-1 1."),
            [
                Token::PrefixedName("ex".into(), "a.b".into()),
                p("."),
                Token::PrefixedName("".into(), "x".into()),
                Token::BlankNodeLabel("b1".into()),
                p("."),
                Token::PrefixedName("p".into(), "%41~".into()),
                Token::Integer("12".into()),
                Token::Decimal("1.5".into()),
                Token::Decimal(".5".into()),
                Token::Double("1e3".into()),
                Token::Double("1.e3".into()),
                Token::Double("2.E-1".into()),
                Token::Integer("1".into()),
                p("."),
                Token::Eof
            ]
        );
        assert_eq!(
            lex(r#""a\n\u00e9" 'b"' """c"d""" @en-GB--ltr"#),
            [
                Token::String("a\né".into()),
                Token::String("b\"".into()),
                Token::String("c\"d".into()),
                Token::LangDir("en-GB--ltr".into()),
                Token::Eof
            ]
        );
    }

    #[test]
    fn angle_brackets() {
        assert_eq!(
            lex("?a < ?b <<( <s> <p> <o> )>> << ?x >> <= {| |} ?p?"),
            [
                Token::Var("a".into()),
                p("<"),
                Token::Var("b".into()),
                p("<<("),
                Token::Iri("s".into()),
                Token::Iri("p".into()),
                Token::Iri("o".into()),
                p(")>>"),
                p("<<"),
                Token::Var("x".into()),
                p(">>"),
                p("<="),
                p("{|"),
                p("|}"),
                Token::Var("p".into()),
                p("?"),
                Token::Eof
            ]
        );
        assert_eq!(lex(r"<http://e/\u00e9>"), [Token::Iri("http://e/é".into()), Token::Eof]);
    }

    #[test]
    fn errors() {
        assert!(tokenize("\"abc").is_err());
        assert!(tokenize("'a\nb'").is_err());
        assert!(tokenize(r#""\ud800""#).is_err());
        assert!(tokenize(r#""\q""#).is_err());
        assert!(tokenize("ex:a\\b").is_err());
    }
}
