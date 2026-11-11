//! Mini-analyseur JSON (RFC 8259), suffisant pour le format de résultats SPARQL JSON.

use crate::SyntaxError;
use std::fmt::Write;

/// Valeur JSON. Les objets conservent l'ordre de leurs membres.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

/// Imbrication maximale des valeurs (analyse récursive). La borne laisse passer les
/// résultats SPARQL dont les termes-triplets ont l'imbrication maximale (deux objets
/// par niveau).
const MAX_DEPTH: usize = 2 * rusted_model::MAX_TRIPLE_TERM_DEPTH + 16;

impl Json {
    /// Analyse un document JSON complet.
    pub fn parse(input: &str) -> Result<Json, SyntaxError> {
        let mut reader = JsonReader::new(input);
        let value = reader.value()?;
        reader.finish()?;
        Ok(value)
    }

    /// Membre d'un objet.
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&[(String, Json)]> {
        match self {
            Json::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

/// Lecture pas à pas d'un document JSON.
///
/// [`Json::parse`] construit l'arbre du document entier, qui occupe bien plus de
/// mémoire que le texte (seize fois plus pour un tableau de petits nombres). Ce
/// lecteur laisse l'appelant parcourir lui-même les objets et les tableaux qu'il
/// traite au fil de l'eau, lire en arbre les seules valeurs qu'il veut retenir — sous
/// une borne de taille — et sauter les autres sans rien construire.
///
/// Après [`JsonReader::next_member`] ou [`JsonReader::next_element`], l'appelant doit
/// consommer exactement une valeur : par [`JsonReader::value`], par
/// [`JsonReader::skip`], ou en y entrant ([`JsonReader::enter_object`],
/// [`JsonReader::enter_array`]) puis en la parcourant jusqu'au bout.
pub struct JsonReader<'a> {
    p: Parser<'a>,
    /// Conteneurs ouverts par l'appelant : « est un objet », « un élément a été lu ».
    open: Vec<(bool, bool)>,
}

impl<'a> JsonReader<'a> {
    pub fn new(input: &'a str) -> Self {
        let mut p = Parser { s: input, i: 0, depth: 0, retain: true, tree_bytes: 0, tree_limit: u64::MAX, too_large: false };
        p.skip_ws();
        JsonReader { p, open: Vec::new() }
    }

    /// Borne, en octets estimés, l'arbre que construit chaque appel à
    /// [`JsonReader::value`] ; au-delà, l'appel échoue et
    /// [`JsonReader::tree_limit_exceeded`] devient vrai.
    pub fn set_tree_limit(&mut self, bytes: u64) {
        self.p.tree_limit = bytes;
    }

    /// Vrai si une valeur a été refusée parce que son arbre dépassait la borne.
    pub fn tree_limit_exceeded(&self) -> bool {
        self.p.too_large
    }

    fn enter(&mut self, open: u8, object: bool) -> Result<bool, SyntaxError> {
        if self.p.peek() != Some(open) {
            return Ok(false);
        }
        self.p.depth += 1;
        if self.p.depth > MAX_DEPTH {
            return self.p.error("document JSON trop profondément imbriqué");
        }
        self.p.i += 1;
        self.open.push((object, false));
        Ok(true)
    }

    /// Si la valeur courante est un objet, y entre et rend vrai ; sinon ne consomme
    /// rien et rend faux.
    pub fn enter_object(&mut self) -> Result<bool, SyntaxError> {
        self.enter(b'{', true)
    }

    /// Si la valeur courante est un tableau, y entre et rend vrai ; sinon ne consomme
    /// rien et rend faux.
    pub fn enter_array(&mut self) -> Result<bool, SyntaxError> {
        self.enter(b'[', false)
    }

    /// Avance jusqu'à l'élément suivant du conteneur ouvert ; faux s'il se ferme.
    fn advance(&mut self, object: bool) -> Result<bool, SyntaxError> {
        let (close, expected) = if object { (b'}', "« , » ou « } » attendu") } else { (b']', "« , » ou « ] » attendu") };
        let started = match self.open.last_mut() {
            Some((is_object, started)) if *is_object == object => std::mem::replace(started, true),
            _ => return self.p.error("lecture JSON hors du conteneur ouvert"),
        };
        self.p.skip_ws();
        match self.p.peek() {
            Some(c) if c == close => {
                self.p.i += 1;
                self.p.depth -= 1;
                self.open.pop();
                Ok(false)
            }
            Some(b',') if started => {
                self.p.i += 1;
                self.p.skip_ws();
                Ok(true)
            }
            Some(_) if !started => Ok(true),
            _ => self.p.error(expected),
        }
    }

    /// Nom du membre suivant de l'objet ouvert, dont la valeur reste à consommer ;
    /// `None` à la fin de l'objet, qui est alors refermé.
    pub fn next_member(&mut self) -> Result<Option<String>, SyntaxError> {
        if !self.advance(true)? {
            return Ok(None);
        }
        if self.p.peek() != Some(b'"') {
            return self.p.error("nom de membre attendu");
        }
        let key = self.p.string()?;
        self.p.skip_ws();
        if self.p.peek() != Some(b':') {
            return self.p.error("« : » attendu");
        }
        self.p.i += 1;
        self.p.skip_ws();
        Ok(Some(key))
    }

    /// Vrai si le tableau ouvert a un élément suivant, qui reste à consommer ; faux à
    /// la fin du tableau, qui est alors refermé.
    pub fn next_element(&mut self) -> Result<bool, SyntaxError> {
        self.advance(false)
    }

    /// Lit la valeur courante en entier, sous forme d'arbre.
    pub fn value(&mut self) -> Result<Json, SyntaxError> {
        self.p.tree_bytes = 0;
        self.p.value()
    }

    /// Saute la valeur courante : elle est vérifiée, mais rien n'en est retenu.
    pub fn skip(&mut self) -> Result<(), SyntaxError> {
        self.p.retain = false;
        let result = self.p.value();
        self.p.retain = true;
        result.map(drop)
    }

    /// Vérifie que le document est terminé.
    pub fn finish(&mut self) -> Result<(), SyntaxError> {
        self.p.skip_ws();
        if !self.open.is_empty() || self.p.i != self.p.s.len() {
            return self.p.error("contenu inattendu après la valeur JSON");
        }
        Ok(())
    }
}

struct Parser<'a> {
    s: &'a str,
    i: usize,
    depth: usize,
    /// Faux : les valeurs sont vérifiées sans être retenues.
    retain: bool,
    /// Mémoire estimée de l'arbre en construction, et sa borne.
    tree_bytes: u64,
    tree_limit: u64,
    too_large: bool,
}

// Estimation de la mémoire d'un arbre, choisie pour majorer ce que l'allocateur
// accorde : un vecteur naît avec quatre cases puis croît par doublement, et une chaîne
// occupe au moins un bloc de 32 octets.

/// Membre d'objet, hors texte du nom : sa case (comptée double) et le bloc du nom.
const MEMBER_BYTES: usize = 2 * std::mem::size_of::<(String, Json)>() + 32;
/// Élément de tableau : sa case, comptée double.
const ITEM_BYTES: usize = 2 * std::mem::size_of::<Json>();
/// Chaîne, hors texte : bloc de l'allocateur.
const STRING_BYTES: usize = 32;

impl Parser<'_> {
    fn error<T>(&self, message: &str) -> Result<T, SyntaxError> {
        Err(SyntaxError::at(self.s, self.i, message))
    }

    /// Compte `bytes` octets de plus dans l'arbre retenu.
    fn grow(&mut self, bytes: usize) -> Result<(), SyntaxError> {
        if !self.retain {
            return Ok(());
        }
        self.tree_bytes = self.tree_bytes.saturating_add(bytes as u64);
        if self.tree_bytes > self.tree_limit {
            self.too_large = true;
            return self.error("valeur JSON trop volumineuse pour la mémoire disponible");
        }
        Ok(())
    }

    fn peek(&self) -> Option<u8> {
        self.s.as_bytes().get(self.i).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, SyntaxError> {
        if self.s[self.i..].starts_with(word) {
            self.i += word.len();
            Ok(value)
        } else {
            self.error("valeur JSON invalide")
        }
    }

    fn value(&mut self) -> Result<Json, SyntaxError> {
        match self.peek() {
            Some(b'{') => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return self.error("document JSON trop profondément imbriqué");
                }
                self.i += 1;
                let mut members = Vec::new();
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.i += 1;
                } else {
                    loop {
                        self.skip_ws();
                        if self.peek() != Some(b'"') {
                            return self.error("nom de membre attendu");
                        }
                        let key = self.string()?;
                        self.skip_ws();
                        if self.peek() != Some(b':') {
                            return self.error("« : » attendu");
                        }
                        self.i += 1;
                        self.skip_ws();
                        let value = self.value()?;
                        if self.retain {
                            // Le premier membre fait naître un vecteur de quatre cases.
                            let first = if members.is_empty() { MEMBER_BYTES } else { 0 };
                            self.grow(first + MEMBER_BYTES + key.len())?;
                            members.push((key, value));
                        }
                        self.skip_ws();
                        match self.peek() {
                            Some(b',') => self.i += 1,
                            Some(b'}') => {
                                self.i += 1;
                                break;
                            }
                            _ => return self.error("« , » ou « } » attendu"),
                        }
                    }
                }
                self.depth -= 1;
                Ok(Json::Object(members))
            }
            Some(b'[') => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return self.error("document JSON trop profondément imbriqué");
                }
                self.i += 1;
                let mut items = Vec::new();
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.i += 1;
                } else {
                    loop {
                        self.skip_ws();
                        let value = self.value()?;
                        if self.retain {
                            let first = if items.is_empty() { ITEM_BYTES } else { 0 };
                            self.grow(first + ITEM_BYTES)?;
                            items.push(value);
                        }
                        self.skip_ws();
                        match self.peek() {
                            Some(b',') => self.i += 1,
                            Some(b']') => {
                                self.i += 1;
                                break;
                            }
                            _ => return self.error("« , » ou « ] » attendu"),
                        }
                    }
                }
                self.depth -= 1;
                Ok(Json::Array(items))
            }
            Some(b'"') => {
                let text = self.string()?;
                self.grow(STRING_BYTES + text.len())?;
                Ok(Json::String(text))
            }
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'n') => self.literal("null", Json::Null),
            Some(b'-' | b'0'..=b'9') => {
                let start = self.i;
                while matches!(self.peek(), Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')) {
                    self.i += 1;
                }
                match self.s[start..self.i].parse::<f64>() {
                    Ok(n) => Ok(Json::Number(n)),
                    Err(_) => {
                        self.i = start;
                        self.error("nombre JSON invalide")
                    }
                }
            }
            _ => self.error("valeur JSON attendue"),
        }
    }

    fn hex4(&mut self) -> Result<u32, SyntaxError> {
        let hex = self.s.as_bytes().get(self.i..self.i + 4);
        let value = hex
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u32::from_str_radix(h, 16).ok());
        match value {
            Some(v) => {
                self.i += 4;
                Ok(v)
            }
            None => self.error("échappement \\u invalide"),
        }
    }

    fn string(&mut self) -> Result<String, SyntaxError> {
        self.i += 1;
        let mut out = String::new();
        let b = self.s.as_bytes();
        let mut start = self.i;
        loop {
            match b.get(self.i) {
                None => return self.error("chaîne JSON non terminée"),
                Some(b'"') => {
                    out.push_str(&self.s[start..self.i]);
                    self.i += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    out.push_str(&self.s[start..self.i]);
                    self.i += 1;
                    let c = match b.get(self.i) {
                        Some(b'"') => '"',
                        Some(b'\\') => '\\',
                        Some(b'/') => '/',
                        Some(b'b') => '\u{8}',
                        Some(b'f') => '\u{C}',
                        Some(b'n') => '\n',
                        Some(b'r') => '\r',
                        Some(b't') => '\t',
                        Some(b'u') => {
                            self.i += 1;
                            let mut code = self.hex4()?;
                            if (0xD800..0xDC00).contains(&code) {
                                if b.get(self.i) == Some(&b'\\') && b.get(self.i + 1) == Some(&b'u')
                                {
                                    self.i += 2;
                                    let low = self.hex4()?;
                                    if !(0xDC00..0xE000).contains(&low) {
                                        return self.error("paire de substitution invalide");
                                    }
                                    code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                } else {
                                    return self.error("paire de substitution incomplète");
                                }
                            }
                            match char::from_u32(code) {
                                Some(c) => {
                                    out.push(c);
                                    start = self.i;
                                    continue;
                                }
                                None => return self.error("point de code invalide"),
                            }
                        }
                        _ => return self.error("échappement JSON invalide"),
                    };
                    out.push(c);
                    self.i += 1;
                    start = self.i;
                }
                Some(&c) if c < 0x20 => return self.error("caractère de contrôle dans une chaîne"),
                Some(_) => self.i += 1,
            }
        }
    }
}

/// Écrit `s` comme chaîne JSON, guillemets compris.
pub fn write_json_string<W: Write>(out: &mut W, s: &str) -> std::fmt::Result {
    out.write_char('"')?;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        let escape: Option<&str> = match c {
            '"' => Some("\\\""),
            '\\' => Some("\\\\"),
            '\n' => Some("\\n"),
            '\r' => Some("\\r"),
            '\t' => Some("\\t"),
            '\u{8}' => Some("\\b"),
            '\u{C}' => Some("\\f"),
            c if (c as u32) < 0x20 => None,
            _ => continue,
        };
        out.write_str(&s[start..i])?;
        match escape {
            Some(e) => out.write_str(e)?,
            None => write!(out, "\\u{:04x}", c as u32)?,
        }
        start = i + c.len_utf8();
    }
    out.write_str(&s[start..])?;
    out.write_char('"')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_documents() {
        let doc = r#" { "a": [1, -2.5e1, true, false, null], "b": {"c": "x\n\u00e9\ud83d\ude00\"" } , "d": [] , "e": {} } "#;
        let json = Json::parse(doc).unwrap();
        assert_eq!(
            json.get("a").unwrap().as_array().unwrap(),
            [Json::Number(1.0), Json::Number(-25.0), Json::Bool(true), Json::Bool(false), Json::Null]
        );
        assert_eq!(json.get("b").unwrap().get("c").unwrap().as_str(), Some("x\né😀\""));
        assert_eq!(json.get("d").unwrap().as_array().unwrap().len(), 0);
        assert!(json.get("zz").is_none());
    }

    #[test]
    fn rejects_invalid_documents() {
        for doc in ["", "{", "[1,]", "{\"a\" 1}", "\"abc", "tru", "[1] 2", "\"\\x\"", "\"\\ud800\""] {
            assert!(Json::parse(doc).is_err(), "devrait être refusé : {doc}");
        }
    }

    #[test]
    fn reads_step_by_step() {
        let doc = r#" { "skipped": [1, {"x": [true, null]}, "y"], "rows": [ {"a": 1}, {"a": 2} , [3] ], "last": "z" } "#;
        let mut reader = JsonReader::new(doc);
        assert!(!reader.enter_array().unwrap());
        assert!(reader.enter_object().unwrap());
        assert_eq!(reader.next_member().unwrap().as_deref(), Some("skipped"));
        reader.skip().unwrap();
        assert_eq!(reader.next_member().unwrap().as_deref(), Some("rows"));
        assert!(reader.enter_array().unwrap());
        let mut rows = Vec::new();
        while reader.next_element().unwrap() {
            rows.push(reader.value().unwrap());
        }
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].get("a"), Some(&Json::Number(2.0)));
        assert_eq!(reader.next_member().unwrap().as_deref(), Some("last"));
        assert_eq!(reader.value().unwrap().as_str(), Some("z"));
        assert_eq!(reader.next_member().unwrap(), None);
        reader.finish().unwrap();

        // Conteneurs vides, et erreurs détectées au même endroit que par `Json::parse`.
        let mut reader = JsonReader::new("[]");
        assert!(reader.enter_array().unwrap());
        assert!(!reader.next_element().unwrap());
        reader.finish().unwrap();
        for doc in ["[1,]", "[,1]", "[1 2]", "[1", "{\"a\":1,}", "{\"a\" 1}", "{\"a\":1 \"b\":2}", "[1] 2"] {
            let mut reader = JsonReader::new(doc);
            let outcome = (|| {
                if reader.enter_array()? {
                    while reader.next_element()? {
                        reader.skip()?;
                    }
                } else if reader.enter_object()? {
                    while reader.next_member()?.is_some() {
                        reader.skip()?;
                    }
                }
                reader.finish()
            })();
            assert!(outcome.is_err(), "devrait être refusé : {doc}");
        }
    }

    #[test]
    fn bounds_the_tree_of_a_value() {
        // Dix mille petits nombres : 20 Ko de texte, plus de 300 Ko d'arbre.
        let doc = format!("[{}]", vec!["0"; 10_000].join(","));
        let mut reader = JsonReader::new(&doc);
        reader.set_tree_limit(64 << 10);
        assert!(reader.value().is_err());
        assert!(reader.tree_limit_exceeded());
        // La même valeur peut être sautée : rien n'en est retenu.
        let mut reader = JsonReader::new(&doc);
        reader.set_tree_limit(64 << 10);
        reader.skip().unwrap();
        reader.finish().unwrap();
        assert!(!reader.tree_limit_exceeded());
        // La borne vaut pour chaque valeur lue, non pour leur somme.
        let mut reader = JsonReader::new(&doc);
        reader.set_tree_limit(1 << 10);
        assert!(reader.enter_array().unwrap());
        let mut count = 0;
        while reader.next_element().unwrap() {
            assert_eq!(reader.value().unwrap(), Json::Number(0.0));
            count += 1;
        }
        assert_eq!(count, 10_000);
        reader.finish().unwrap();
    }

    #[test]
    fn writes_strings() {
        let mut out = String::new();
        write_json_string(&mut out, "a\"b\\c\n\u{1}é").unwrap();
        assert_eq!(out, "\"a\\\"b\\\\c\\n\\u0001é\"");
        assert_eq!(Json::parse(&out).unwrap().as_str(), Some("a\"b\\c\n\u{1}é"));
    }
}
