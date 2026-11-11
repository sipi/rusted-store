//! Classes de caractères et utilitaires lexicaux communs aux grammaires RDF et SPARQL.

/// Production `PN_CHARS_BASE`.
#[inline]
pub fn is_pn_chars_base(c: char) -> bool {
    matches!(c,
        'A'..='Z' | 'a'..='z'
        | '\u{00C0}'..='\u{00D6}' | '\u{00D8}'..='\u{00F6}' | '\u{00F8}'..='\u{02FF}'
        | '\u{0370}'..='\u{037D}' | '\u{037F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}'
        | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
        | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
}

/// Production `PN_CHARS_U`.
#[inline]
pub fn is_pn_chars_u(c: char) -> bool {
    c == '_' || is_pn_chars_base(c)
}

/// Production `PN_CHARS`.
#[inline]
pub fn is_pn_chars(c: char) -> bool {
    is_pn_chars_u(c)
        || matches!(c, '-' | '0'..='9' | '\u{00B7}' | '\u{0300}'..='\u{036F}' | '\u{203F}'..='\u{2040}')
}

/// Caractères échappables par `PN_LOCAL_ESC`.
#[inline]
pub fn is_pn_local_esc(c: char) -> bool {
    matches!(
        c,
        '_' | '~' | '.' | '-' | '!' | '$' | '&' | '\'' | '(' | ')' | '*' | '+' | ',' | ';' | '='
            | '/' | '?' | '#' | '@' | '%'
    )
}

/// Vérifie qu'une étiquette est conforme à `BLANK_NODE_LABEL` (sans le préfixe `_:`).
pub fn is_valid_blank_node_label(label: &str) -> bool {
    let mut chars = label.chars();
    match chars.next() {
        Some(c) if is_pn_chars_u(c) || c.is_ascii_digit() => {}
        _ => return false,
    }
    let mut last = 'a';
    for c in chars {
        if !(is_pn_chars(c) || c == '.') {
            return false;
        }
        last = c;
    }
    last != '.'
}

/// Convertit un décalage en octets en position (ligne, colonne), toutes deux à partir de 1.
pub fn line_column(input: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(input.len());
    let before = &input.as_bytes()[..offset];
    let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
    let line_start = before.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let column = input[line_start..]
        .char_indices()
        .take_while(|(i, _)| line_start + i < offset)
        .count()
        + 1;
    (line, column)
}

/// Décode `n` chiffres hexadécimaux en point de code. `None` si ce n'est pas une
/// valeur scalaire Unicode (les demi-codets de substitution sont refusés).
pub fn decode_hex_char(hex: &[u8]) -> Option<char> {
    let mut v: u32 = 0;
    for &b in hex {
        v = v.checked_mul(16)? + (b as char).to_digit(16)?;
    }
    char::from_u32(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert!(is_valid_blank_node_label("b1"));
        assert!(is_valid_blank_node_label("1a.b"));
        assert!(is_valid_blank_node_label("_x"));
        assert!(!is_valid_blank_node_label("a."));
        assert!(!is_valid_blank_node_label(""));
        assert!(!is_valid_blank_node_label("-a"));
        assert!(!is_valid_blank_node_label("a b"));
    }

    #[test]
    fn positions() {
        let s = "ab\ncdé\nf";
        assert_eq!(line_column(s, 0), (1, 1));
        assert_eq!(line_column(s, 3), (2, 1));
        assert_eq!(line_column(s, 7), (2, 4));
        assert_eq!(line_column(s, 8), (3, 1));
        assert_eq!(line_column(s, 100), (3, 2));
    }

    #[test]
    fn hex() {
        assert_eq!(decode_hex_char(b"0041"), Some('A'));
        assert_eq!(decode_hex_char(b"0001F600"), Some('😀'));
        assert_eq!(decode_hex_char(b"D800"), None);
        assert_eq!(decode_hex_char(b"00ZZ"), None);
    }
}
