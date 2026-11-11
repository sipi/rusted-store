//! Analyse et résolution d'IRI (RFC 3986 / RFC 3987).
//!
//! Le niveau de validation retenu est celui qu'exigent les grammaires RDF et SPARQL :
//! jeu de caractères de la production `IRIREF`, présence d'un schéma pour les IRI
//! absolues, et algorithme de résolution de référence de la RFC 3986 (§ 5.2).

use std::fmt;

/// Erreur d'analyse d'une IRI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IriParseError {
    pub iri: String,
    pub reason: &'static str,
}

impl fmt::Display for IriParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IRI invalide <{}> : {}", self.iri, self.reason)
    }
}

impl std::error::Error for IriParseError {}

fn err(iri: &str, reason: &'static str) -> IriParseError {
    IriParseError { iri: iri.to_owned(), reason }
}

/// Composantes d'une référence d'IRI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IriParts<'a> {
    pub scheme: Option<&'a str>,
    pub authority: Option<&'a str>,
    pub path: &'a str,
    pub query: Option<&'a str>,
    pub fragment: Option<&'a str>,
}

/// Vrai si `c` est interdit dans la production `IRIREF` de N-Triples, Turtle et SPARQL.
#[inline]
pub fn is_forbidden_iri_char(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{20}' | '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`' | '\\')
}

fn scheme_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    for (i, &b) in bytes.iter().enumerate().skip(1) {
        match b {
            b':' => return Some(i),
            b if b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.') => {}
            _ => return None,
        }
    }
    None
}

/// Découpe une référence d'IRI en composantes (RFC 3986, annexe B), sans la valider.
pub fn split(iri: &str) -> IriParts<'_> {
    let mut rest = iri;
    let mut parts =
        IriParts { scheme: None, authority: None, path: "", query: None, fragment: None };
    if let Some(i) = scheme_end(rest) {
        parts.scheme = Some(&rest[..i]);
        rest = &rest[i + 1..];
    }
    if let Some(i) = rest.find('#') {
        parts.fragment = Some(&rest[i + 1..]);
        rest = &rest[..i];
    }
    if let Some(i) = rest.find('?') {
        parts.query = Some(&rest[i + 1..]);
        rest = &rest[..i];
    }
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find('/').unwrap_or(after.len());
        parts.authority = Some(&after[..end]);
        rest = &after[end..];
    }
    parts.path = rest;
    parts
}

/// Vérifie les caractères d'une référence d'IRI (absolue ou relative).
pub fn validate_reference(iri: &str) -> Result<(), IriParseError> {
    if iri.chars().any(is_forbidden_iri_char) {
        return Err(err(iri, "caractère interdit dans une IRI"));
    }
    Ok(())
}

/// Vrai si la chaîne commence par un schéma (`scheme ":"`).
pub fn is_absolute(iri: &str) -> bool {
    scheme_end(iri).is_some()
}

/// Vérifie qu'une IRI est absolue et ne contient que des caractères autorisés.
pub fn validate_absolute(iri: &str) -> Result<(), IriParseError> {
    if iri.chars().any(is_forbidden_iri_char) {
        return Err(err(iri, "caractère interdit dans une IRI"));
    }
    if !is_absolute(iri) {
        return Err(err(iri, "IRI relative (schéma absent)"));
    }
    Ok(())
}

fn pop_last_segment(output: &mut String) {
    match output.rfind('/') {
        Some(i) => output.truncate(i),
        None => output.clear(),
    }
}

/// Suppression des segments `.` et `..` (RFC 3986, § 5.2.4).
pub fn remove_dot_segments(path: &str) -> String {
    let mut input = path;
    let mut output = String::with_capacity(path.len());
    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix("../") {
            input = rest;
        } else if let Some(rest) = input.strip_prefix("./") {
            input = rest;
        } else if input.starts_with("/./") {
            input = &input[2..];
        } else if input == "/." {
            input = "/";
        } else if input.starts_with("/../") {
            input = &input[3..];
            pop_last_segment(&mut output);
        } else if input == "/.." {
            input = "/";
            pop_last_segment(&mut output);
        } else if input == "." || input == ".." {
            input = "";
        } else {
            let start = usize::from(input.starts_with('/'));
            let end = input[start..].find('/').map_or(input.len(), |i| i + start);
            output.push_str(&input[..end]);
            input = &input[end..];
        }
    }
    output
}

/// IRI de base analysée une fois, servant à résoudre des références relatives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IriBase {
    iri: String,
}

impl IriBase {
    /// Construit une base à partir d'une IRI absolue.
    pub fn parse(iri: impl Into<String>) -> Result<Self, IriParseError> {
        let iri = iri.into();
        validate_absolute(&iri)?;
        Ok(Self { iri })
    }

    pub fn as_str(&self) -> &str {
        &self.iri
    }

    /// Résout `reference` par rapport à cette base (RFC 3986, § 5.2.2).
    pub fn resolve(&self, reference: &str) -> Result<String, IriParseError> {
        if reference.chars().any(is_forbidden_iri_char) {
            return Err(err(reference, "caractère interdit dans une IRI"));
        }
        let b = split(&self.iri);
        let r = split(reference);
        let mut out = String::with_capacity(self.iri.len() + reference.len());
        let (scheme, authority, path, query);
        if r.scheme.is_some() {
            scheme = r.scheme;
            authority = r.authority;
            path = remove_dot_segments(r.path);
            query = r.query;
        } else {
            scheme = b.scheme;
            if r.authority.is_some() {
                authority = r.authority;
                path = remove_dot_segments(r.path);
                query = r.query;
            } else {
                authority = b.authority;
                if r.path.is_empty() {
                    path = b.path.to_owned();
                    query = r.query.or(b.query);
                } else {
                    if r.path.starts_with('/') {
                        path = remove_dot_segments(r.path);
                    } else {
                        let mut merged = String::with_capacity(b.path.len() + r.path.len());
                        if b.authority.is_some() && b.path.is_empty() {
                            merged.push('/');
                        } else if let Some(i) = b.path.rfind('/') {
                            merged.push_str(&b.path[..=i]);
                        }
                        merged.push_str(r.path);
                        path = remove_dot_segments(&merged);
                    }
                    query = r.query;
                }
            }
        }
        if let Some(s) = scheme {
            out.push_str(s);
            out.push(':');
        }
        if let Some(a) = authority {
            out.push_str("//");
            out.push_str(a);
        }
        out.push_str(&path);
        if let Some(q) = query {
            out.push('?');
            out.push_str(q);
        }
        if let Some(f) = r.fragment {
            out.push('#');
            out.push_str(f);
        }
        Ok(out)
    }
}

/// Résout `reference` par rapport à une base facultative.
///
/// Sans base, la référence doit être une IRI absolue.
pub fn resolve(base: Option<&IriBase>, reference: &str) -> Result<String, IriParseError> {
    match base {
        Some(base) => base.resolve(reference),
        None => {
            validate_absolute(reference)?;
            Ok(reference.to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3986_examples() {
        let base = IriBase::parse("http://a/b/c/d;p?q").unwrap();
        let cases = [
            ("g:h", "g:h"),
            ("g", "http://a/b/c/g"),
            ("./g", "http://a/b/c/g"),
            ("g/", "http://a/b/c/g/"),
            ("/g", "http://a/g"),
            ("//g", "http://g"),
            ("?y", "http://a/b/c/d;p?y"),
            ("g?y", "http://a/b/c/g?y"),
            ("#s", "http://a/b/c/d;p?q#s"),
            ("g#s", "http://a/b/c/g#s"),
            ("g?y#s", "http://a/b/c/g?y#s"),
            (";x", "http://a/b/c/;x"),
            ("g;x", "http://a/b/c/g;x"),
            ("g;x?y#s", "http://a/b/c/g;x?y#s"),
            ("", "http://a/b/c/d;p?q"),
            (".", "http://a/b/c/"),
            ("./", "http://a/b/c/"),
            ("..", "http://a/b/"),
            ("../", "http://a/b/"),
            ("../g", "http://a/b/g"),
            ("../..", "http://a/"),
            ("../../", "http://a/"),
            ("../../g", "http://a/g"),
            ("../../../g", "http://a/g"),
            ("../../../../g", "http://a/g"),
            ("/./g", "http://a/g"),
            ("/../g", "http://a/g"),
            ("g.", "http://a/b/c/g."),
            (".g", "http://a/b/c/.g"),
            ("g..", "http://a/b/c/g.."),
            ("..g", "http://a/b/c/..g"),
            ("./../g", "http://a/b/g"),
            ("./g/.", "http://a/b/c/g/"),
            ("g/./h", "http://a/b/c/g/h"),
            ("g/../h", "http://a/b/c/h"),
            ("g;x=1/./y", "http://a/b/c/g;x=1/y"),
            ("g;x=1/../y", "http://a/b/c/y"),
            ("g?y/./x", "http://a/b/c/g?y/./x"),
            ("g?y/../x", "http://a/b/c/g?y/../x"),
            ("g#s/./x", "http://a/b/c/g#s/./x"),
            ("g#s/../x", "http://a/b/c/g#s/../x"),
        ];
        for (reference, expected) in cases {
            assert_eq!(base.resolve(reference).unwrap(), expected, "référence {reference:?}");
        }
    }

    #[test]
    fn base_without_path() {
        let base = IriBase::parse("http://example.org").unwrap();
        assert_eq!(base.resolve("a").unwrap(), "http://example.org/a");
        assert_eq!(base.resolve("#f").unwrap(), "http://example.org#f");
    }

    #[test]
    fn validation() {
        assert!(validate_absolute("http://example.org/a").is_ok());
        assert!(validate_absolute("urn:x:y").is_ok());
        assert!(validate_absolute("a/b").is_err());
        assert!(validate_absolute("http://example.org/a b").is_err());
        assert!(validate_absolute("http://example.org/<a>").is_err());
        assert!(!is_absolute("//example.org/a"));
        assert!(!is_absolute("1a:b"));
    }

    #[test]
    fn splitting() {
        let p = split("http://u@h:80/p/a?q=1#frag");
        assert_eq!(p.scheme, Some("http"));
        assert_eq!(p.authority, Some("u@h:80"));
        assert_eq!(p.path, "/p/a");
        assert_eq!(p.query, Some("q=1"));
        assert_eq!(p.fragment, Some("frag"));
        let p = split("mailto:a@b");
        assert_eq!(p.scheme, Some("mailto"));
        assert_eq!(p.authority, None);
        assert_eq!(p.path, "a@b");
    }
}
