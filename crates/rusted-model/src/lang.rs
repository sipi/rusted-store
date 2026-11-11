//! Étiquettes de langue (BCP 47, validation syntaxique au sens des grammaires RDF 1.2).

use std::fmt;

/// Erreur de syntaxe d'une étiquette de langue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageTagError(pub String);

impl fmt::Display for LanguageTagError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "étiquette de langue invalide : {:?}", self.0)
    }
}

impl std::error::Error for LanguageTagError {}

/// Vérifie la forme `[a-zA-Z]+ ('-' [a-zA-Z0-9]+)*` commune aux grammaires
/// N-Triples, Turtle et SPARQL, ainsi que la contrainte de bonne formation de BCP 47 :
/// chaque sous-étiquette compte de 1 à 8 caractères.
pub fn is_well_formed(tag: &str) -> bool {
    let mut parts = tag.split('-');
    match parts.next() {
        Some(first)
            if (1..=8).contains(&first.len()) && first.bytes().all(|b| b.is_ascii_alphabetic()) => {
        }
        _ => return false,
    }
    parts.all(|p| (1..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Valide une étiquette et la normalise en minuscules.
///
/// RDF 1.2 compare les étiquettes de langue sans tenir compte de la casse ; les
/// normaliser dès l'entrée rend l'égalité structurelle des termes exacte.
pub fn normalize(tag: &str) -> Result<String, LanguageTagError> {
    if is_well_formed(tag) {
        Ok(tag.to_ascii_lowercase())
    } else {
        Err(LanguageTagError(tag.to_owned()))
    }
}

/// `langMatches` de SPARQL : filtrage de base de la RFC 4647 (§ 3.3.1).
pub fn lang_matches(tag: &str, range: &str) -> bool {
    if range == "*" {
        return !tag.is_empty();
    }
    if tag.len() < range.len() {
        return false;
    }
    let (head, tail) = tag.split_at(range.len());
    head.eq_ignore_ascii_case(range) && (tail.is_empty() || tail.starts_with('-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn well_formed() {
        assert!(is_well_formed("en"));
        assert!(is_well_formed("en-GB"));
        assert!(is_well_formed("zh-Hant-TW"));
        assert!(is_well_formed("x-private1"));
        assert!(!is_well_formed(""));
        assert!(!is_well_formed("1en"));
        assert!(!is_well_formed("en-"));
        assert!(!is_well_formed("en--ltr"));
        assert!(!is_well_formed("en_GB"));
    }

    #[test]
    fn normalization() {
        assert_eq!(normalize("en-GB").unwrap(), "en-gb");
        assert!(normalize("é").is_err());
    }

    #[test]
    fn matches() {
        assert!(lang_matches("en-gb", "EN"));
        assert!(lang_matches("en", "en"));
        assert!(!lang_matches("eng", "en"));
        assert!(lang_matches("fr", "*"));
        assert!(!lang_matches("", "*"));
        assert!(!lang_matches("en", "en-gb"));
    }
}
