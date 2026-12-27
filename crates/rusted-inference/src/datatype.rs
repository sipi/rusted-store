//! Types de données que l'inférence sait reconnaître.
//!
//! Pour chaque type : l'espace lexical (une forme est-elle valide ?), la **valeur**
//! désignée par une forme valide, et l'appartenance d'une valeur à l'espace de valeurs
//! du type. Deux littéraux de types reconnus désignent la même chose exactement quand
//! ils ont la même [`Value`].
//!
//! Les familles — chaînes, chaînes avec langue, décimaux, flottants, doubles, booléens,
//! JSON, XML — ont des espaces de valeurs disjoints : XSD 1.1 distingue le 2 décimal du
//! 2 flottant. Au sein de la famille des décimaux, l'espace d'un type est une partie de
//! celui de `xsd:decimal`, définie par « entier » et un intervalle.

use rusted_io::json::{Json, write_json_string};
use rusted_model::vocab::{rdf, xsd};
use rusted_model::{Direction, Literal, NamedNode};
use std::cmp::Ordering;
use std::fmt::Write;

macro_rules! datatypes {
    ($( $name:ident = $iri:expr ),+ $(,)?) => {
        /// Type de données connu de l'inférence.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
        pub enum Datatype { $( $name ),+ }

        impl Datatype {
            /// Tous les types connus.
            pub const ALL: &'static [Datatype] = &[ $( Datatype::$name ),+ ];

            /// IRI du type.
            pub const fn iri(self) -> &'static str {
                match self { $( Datatype::$name => $iri ),+ }
            }
        }
    };
}

datatypes! {
    String = xsd::STRING,
    LangString = rdf::LANG_STRING,
    DirLangString = rdf::DIR_LANG_STRING,
    Decimal = xsd::DECIMAL,
    Integer = xsd::INTEGER,
    Long = xsd::LONG,
    Int = xsd::INT,
    Short = xsd::SHORT,
    Byte = xsd::BYTE,
    NonNegativeInteger = xsd::NON_NEGATIVE_INTEGER,
    PositiveInteger = xsd::POSITIVE_INTEGER,
    NonPositiveInteger = xsd::NON_POSITIVE_INTEGER,
    NegativeInteger = xsd::NEGATIVE_INTEGER,
    UnsignedLong = xsd::UNSIGNED_LONG,
    UnsignedInt = xsd::UNSIGNED_INT,
    UnsignedShort = xsd::UNSIGNED_SHORT,
    UnsignedByte = xsd::UNSIGNED_BYTE,
    Float = xsd::FLOAT,
    Double = xsd::DOUBLE,
    Boolean = xsd::BOOLEAN,
    Json = rdf::JSON,
    XmlLiteral = rdf::XML_LITERAL,
}

/// Famille de types : les espaces de valeurs de deux familles sont disjoints.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Family {
    String,
    LangString,
    DirLangString,
    Decimal,
    Float,
    Double,
    Boolean,
    Json,
    Xml,
}

/// Partie de l'espace des décimaux : entiers seulement ou non, bornes incluses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Range {
    integers_only: bool,
    min: Option<i128>,
    max: Option<i128>,
}

impl Datatype {
    /// Type nommé par l'IRI, s'il est connu.
    pub fn from_iri(iri: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|datatype| datatype.iri() == iri)
    }

    /// Famille du type.
    pub const fn family(self) -> Family {
        match self {
            Datatype::String => Family::String,
            Datatype::LangString => Family::LangString,
            Datatype::DirLangString => Family::DirLangString,
            Datatype::Float => Family::Float,
            Datatype::Double => Family::Double,
            Datatype::Boolean => Family::Boolean,
            Datatype::Json => Family::Json,
            Datatype::XmlLiteral => Family::Xml,
            _ => Family::Decimal,
        }
    }

    /// Pour un type de la famille des décimaux : la partie des décimaux qu'il couvre.
    const fn range(self) -> Option<Range> {
        const fn integers(min: Option<i128>, max: Option<i128>) -> Option<Range> {
            Some(Range { integers_only: true, min, max })
        }
        match self {
            Datatype::Decimal => Some(Range { integers_only: false, min: None, max: None }),
            Datatype::Integer => integers(None, None),
            Datatype::Long => integers(Some(i64::MIN as i128), Some(i64::MAX as i128)),
            Datatype::Int => integers(Some(i32::MIN as i128), Some(i32::MAX as i128)),
            Datatype::Short => integers(Some(i16::MIN as i128), Some(i16::MAX as i128)),
            Datatype::Byte => integers(Some(i8::MIN as i128), Some(i8::MAX as i128)),
            Datatype::NonNegativeInteger => integers(Some(0), None),
            Datatype::PositiveInteger => integers(Some(1), None),
            Datatype::NonPositiveInteger => integers(None, Some(0)),
            Datatype::NegativeInteger => integers(None, Some(-1)),
            Datatype::UnsignedLong => integers(Some(0), Some(u64::MAX as i128)),
            Datatype::UnsignedInt => integers(Some(0), Some(u32::MAX as i128)),
            Datatype::UnsignedShort => integers(Some(0), Some(u16::MAX as i128)),
            Datatype::UnsignedByte => integers(Some(0), Some(u8::MAX as i128)),
            _ => None,
        }
    }

    /// Vrai si la valeur appartient à l'espace de valeurs du type.
    pub fn contains(self, value: &Value) -> bool {
        if self.family() != value.family() {
            return false;
        }
        match (self.range(), value) {
            (Some(range), Value::Decimal(canonical)) => range.contains(canonical),
            _ => true,
        }
    }

    /// Vrai si l'espace de valeurs de `other` est inclus dans celui de `self`.
    pub fn includes(self, other: Datatype) -> bool {
        match (self.range(), other.range()) {
            (Some(outer), Some(inner)) => {
                (!outer.integers_only || inner.integers_only)
                    && match (outer.min, inner.min) {
                        (None, _) => true,
                        (Some(_), None) => false,
                        (Some(outer), Some(inner)) => outer <= inner,
                    }
                    && match (outer.max, inner.max) {
                        (None, _) => true,
                        (Some(_), None) => false,
                        (Some(outer), Some(inner)) => outer >= inner,
                    }
            }
            _ => self == other,
        }
    }

    /// Vrai si les espaces de valeurs des deux types n'ont aucune valeur commune.
    pub fn disjoint(self, other: Datatype) -> bool {
        match (self.range(), other.range()) {
            // Deux intervalles (d'entiers, ou l'un de décimaux) se coupent si le plus
            // grand minimum ne dépasse pas le plus petit maximum : les bornes sont
            // entières, donc communes aux deux espaces.
            (Some(a), Some(b)) => {
                let min = match (a.min, b.min) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (bound, None) | (None, bound) => bound,
                };
                let max = match (a.max, b.max) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (bound, None) | (None, bound) => bound,
                };
                matches!((min, max), (Some(min), Some(max)) if min > max)
            }
            _ => self.family() != other.family(),
        }
    }
}

/// Compare un entier en forme canonique (`0`, `-12`, `340…`) à une borne.
fn compare_integer(canonical: &str, bound: i128) -> Ordering {
    match canonical.parse::<i128>() {
        Ok(value) => value.cmp(&bound),
        // Au-delà de 128 bits : plus grand, ou plus petit, que toute borne.
        Err(_) if canonical.starts_with('-') => Ordering::Less,
        Err(_) => Ordering::Greater,
    }
}

impl Range {
    fn contains(&self, canonical: &str) -> bool {
        if canonical.contains('.') {
            // Un décimal non entier : seul un type sans contrainte d'entier l'admet, et
            // un tel type (`xsd:decimal`) n'a pas de bornes.
            return !self.integers_only;
        }
        self.min.is_none_or(|min| compare_integer(canonical, min) != Ordering::Less)
            && self.max.is_none_or(|max| compare_integer(canonical, max) != Ordering::Greater)
    }
}

/// Valeur d'un littéral d'un type reconnu, sous une forme comparable : deux littéraux
/// désignent la même chose exactement quand leurs valeurs sont égales.
#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Value {
    String(Box<str>),
    /// Chaîne et étiquette de langue (en minuscules).
    LangString(Box<str>, Box<str>),
    /// Chaîne, étiquette de langue (en minuscules) et direction de base.
    DirLangString(Box<str>, Box<str>, Direction),
    /// Nombre décimal exact, en forme canonique XSD 1.1 : `10`, `-2.5`, `0.75`.
    Decimal(Box<str>),
    /// Bits de la valeur IEEE simple précision (un seul NaN ; +0 et −0 distincts).
    Float(u32),
    /// Bits de la valeur IEEE double précision (un seul NaN ; +0 et −0 distincts).
    Double(u64),
    Boolean(bool),
    /// Valeur JSON, sérialisée sous forme canonique.
    Json(Box<str>),
    /// Contenu XML, en forme canonique exclusive.
    Xml(Box<str>),
}

impl Value {
    /// Famille à laquelle la valeur appartient.
    pub const fn family(&self) -> Family {
        match self {
            Value::String(_) => Family::String,
            Value::LangString(..) => Family::LangString,
            Value::DirLangString(..) => Family::DirLangString,
            Value::Decimal(_) => Family::Decimal,
            Value::Float(_) => Family::Float,
            Value::Double(_) => Family::Double,
            Value::Boolean(_) => Family::Boolean,
            Value::Json(_) => Family::Json,
            Value::Xml(_) => Family::Xml,
        }
    }

    /// Littéral canonique de la valeur : forme canonique XSD 1.1, dans un type qui ne
    /// dépend que de la valeur (*SPARQL 1.1 Entailment Regimes*, § 5.1) — `xsd:integer`
    /// pour un décimal entier, `xsd:decimal` pour les autres, le type de la famille
    /// sinon.
    pub fn canonical_literal(&self) -> Literal {
        let typed = |text: &str, iri: &str| Literal::new_typed(text, NamedNode::new_unchecked(iri));
        match self {
            Value::String(text) => Literal::new_simple(&**text),
            Value::LangString(text, language) => Literal::new_lang_dir_unchecked(&**text, &**language, None),
            Value::DirLangString(text, language, direction) => {
                Literal::new_lang_dir_unchecked(&**text, &**language, Some(*direction))
            }
            Value::Decimal(canonical) if canonical.contains('.') => typed(canonical, xsd::DECIMAL),
            Value::Decimal(canonical) => typed(canonical, xsd::INTEGER),
            Value::Float(bits) => typed(&rusted_model::xsd::format_float(f32::from_bits(*bits)), xsd::FLOAT),
            Value::Double(bits) => typed(&rusted_model::xsd::format_double(f64::from_bits(*bits)), xsd::DOUBLE),
            Value::Boolean(value) => typed(if *value { "true" } else { "false" }, xsd::BOOLEAN),
            Value::Json(canonical) => typed(canonical, rdf::JSON),
            Value::Xml(canonical) => typed(canonical, rdf::XML_LITERAL),
        }
    }
}

/// Vrai si la chaîne appartient à l'espace lexical de `xsd:string` : tous ses points de
/// code correspondent à la production `Char` de XML 1.1, c'est-à-dire tous sauf U+0000,
/// U+FFFE et U+FFFF (*RDF 1.2 Semantics*, § 7.1).
pub fn is_xsd_string(text: &str) -> bool {
    !text.chars().any(|c| matches!(c, '\u{0}' | '\u{FFFE}' | '\u{FFFF}'))
}

/// Forme canonique d'un décimal (`[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)`), ou `None` si la
/// forme lexicale est invalide. Aucune limite de taille : le calcul est textuel.
pub fn canonical_decimal(lexical: &str) -> Option<String> {
    let (negative, digits) = match lexical.as_bytes().first() {
        Some(b'-') => (true, &lexical[1..]),
        Some(b'+') => (false, &lexical[1..]),
        _ => (false, lexical),
    };
    let (integer, fraction) = match digits.split_once('.') {
        Some((integer, fraction)) => (integer, fraction),
        None => (digits, ""),
    };
    let all_digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if integer.len() + fraction.len() == 0 || !all_digits(integer) || !all_digits(fraction) {
        return None;
    }
    let integer = integer.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    let mut canonical = String::with_capacity(integer.len() + fraction.len() + 3);
    if negative && (!integer.is_empty() || !fraction.is_empty()) {
        canonical.push('-');
    }
    canonical.push_str(if integer.is_empty() { "0" } else { integer });
    if !fraction.is_empty() {
        canonical.push('.');
        canonical.push_str(fraction);
    }
    Some(canonical)
}

/// Sérialisation canonique d'une valeur JSON : membres d'objet triés par clé (le
/// dernier l'emporte en cas de répétition), tableaux dans l'ordre, nombres désignés par
/// les bits de leur valeur double précision.
fn canonical_json(value: &Json, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
        Json::Number(number) => {
            let _ = write!(out, "#{:016x}", number.to_bits());
        }
        Json::String(text) => {
            let _ = write_json_string(out, text);
        }
        Json::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical_json(item, out);
            }
            out.push(']');
        }
        Json::Object(members) => {
            let mut last: Vec<&(String, Json)> = Vec::with_capacity(members.len());
            for member in members {
                last.retain(|kept| kept.0 != member.0);
                last.push(member);
            }
            last.sort_by(|a, b| a.0.cmp(&b.0));
            out.push('{');
            for (index, (key, item)) in last.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                let _ = write_json_string(out, key);
                out.push(':');
                canonical_json(item, out);
            }
            out.push('}');
        }
    }
}

/// Bits d'un flottant, tous les NaN ramenés à un seul.
fn float_bits(value: f32) -> u32 {
    if value.is_nan() { f32::NAN.to_bits() } else { value.to_bits() }
}

fn double_bits(value: f64) -> u64 {
    if value.is_nan() { f64::NAN.to_bits() } else { value.to_bits() }
}

impl Datatype {
    /// Valeur désignée par la forme lexicale dans ce type ; `None` si la forme n'est
    /// pas dans son espace lexical (littéral mal formé).
    ///
    /// Les types `rdf:langString` et `rdf:dirLangString` n'ont pas d'espace lexical :
    /// leur valeur dépend de l'étiquette de langue, voir [`interpret`].
    pub fn value(self, lexical: &str) -> Option<Value> {
        match self {
            Datatype::String => is_xsd_string(lexical).then(|| Value::String(lexical.into())),
            Datatype::LangString | Datatype::DirLangString => None,
            Datatype::Float => rusted_model::xsd::parse_float(lexical).map(|value| Value::Float(float_bits(value))),
            Datatype::Double => {
                rusted_model::xsd::parse_double(lexical).map(|value| Value::Double(double_bits(value)))
            }
            Datatype::Boolean => rusted_model::xsd::parse_boolean(lexical).map(Value::Boolean),
            Datatype::Json => {
                let parsed = Json::parse(lexical).ok()?;
                let mut canonical = String::new();
                canonical_json(&parsed, &mut canonical);
                Some(Value::Json(canonical.into()))
            }
            Datatype::XmlLiteral => {
                // Contenu XML équilibré et autonome : placé entre deux balises, il
                // forme un document bien formé.
                let document = format!("<x>{lexical}</x>");
                let root = rusted_io::xml::parse(&document).ok()?;
                Some(Value::Xml(rusted_io::xml::canonicalize(&root.children).into()))
            }
            _ => {
                let range = self.range()?;
                if range.integers_only && lexical.contains('.') {
                    return None;
                }
                let canonical = canonical_decimal(lexical)?;
                range.contains(&canonical).then(|| Value::Decimal(canonical.into()))
            }
        }
    }
}

/// Ensemble des types de données reconnus (le « D » des normes).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Recognized {
    datatypes: Vec<Datatype>,
}

impl Recognized {
    /// Aucun type reconnu : tous les littéraux sont des noms opaques (régime simple).
    pub fn none() -> Self {
        Self::default()
    }

    /// Les types que RDF et RDFS reconnaissent toujours : `xsd:string`,
    /// `rdf:langString`, `rdf:dirLangString`.
    pub fn base() -> Self {
        Self::of(&[Datatype::String, Datatype::LangString, Datatype::DirLangString])
    }

    /// La table de types du régime D de SPARQL : chaînes, décimaux et entiers dérivés,
    /// flottants, doubles, booléens.
    pub fn sparql_d() -> Self {
        let all: Vec<Datatype> = Datatype::ALL
            .iter()
            .copied()
            .filter(|datatype| !matches!(datatype, Datatype::Json | Datatype::XmlLiteral))
            .collect();
        Self::of(&all)
    }

    /// Les types donnés.
    pub fn of(datatypes: &[Datatype]) -> Self {
        let mut datatypes = datatypes.to_vec();
        datatypes.sort_unstable();
        datatypes.dedup();
        Recognized { datatypes }
    }

    /// Ajoute les types donnés.
    pub fn with(mut self, datatypes: &[Datatype]) -> Self {
        self.datatypes.extend_from_slice(datatypes);
        self.datatypes.sort_unstable();
        self.datatypes.dedup();
        self
    }

    pub fn contains(&self, datatype: Datatype) -> bool {
        self.datatypes.binary_search(&datatype).is_ok()
    }

    pub fn iter(&self) -> impl Iterator<Item = Datatype> + '_ {
        self.datatypes.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.datatypes.is_empty()
    }

    /// Types reconnus dont l'espace de valeurs contient la valeur.
    pub fn types_of<'a>(&'a self, value: &'a Value) -> impl Iterator<Item = Datatype> + 'a {
        self.iter().filter(move |datatype| datatype.contains(value))
    }
}

/// Ce qu'un littéral désigne, pour un ensemble de types reconnus.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Interpretation {
    /// Littéral d'un type reconnu, bien formé : sa valeur.
    Value(Value),
    /// Littéral d'un type reconnu dont la forme lexicale est invalide : il ne désigne
    /// rien, et rend incohérent tout graphe qui le contient.
    IllTyped,
    /// Littéral d'un type non reconnu : un nom opaque.
    Opaque,
}

/// Interprète un littéral.
pub fn interpret(literal: &Literal, recognized: &Recognized) -> Interpretation {
    if let Some(language) = literal.language() {
        let (datatype, value) = match literal.direction() {
            None => (Datatype::LangString, Value::LangString(literal.value().into(), language.to_ascii_lowercase().into())),
            Some(direction) => (
                Datatype::DirLangString,
                Value::DirLangString(literal.value().into(), language.to_ascii_lowercase().into(), direction),
            ),
        };
        return if recognized.contains(datatype) { Interpretation::Value(value) } else { Interpretation::Opaque };
    }
    match Datatype::from_iri(literal.datatype()) {
        Some(datatype) if recognized.contains(datatype) => match datatype.value(literal.value()) {
            Some(value) => Interpretation::Value(value),
            None => Interpretation::IllTyped,
        },
        _ => Interpretation::Opaque,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(lexical: &str, datatype: Datatype) -> Literal {
        Literal::new_typed(lexical, NamedNode::new_unchecked(datatype.iri()))
    }

    fn value(lexical: &str, datatype: Datatype) -> Option<Value> {
        datatype.value(lexical)
    }

    #[test]
    fn decimals_are_exact_and_canonical() {
        let cases = [
            ("10", "10"),
            ("+10", "10"),
            ("010", "10"),
            ("10.0", "10"),
            ("10.", "10"),
            ("-0", "0"),
            ("-0.0", "0"),
            (".5", "0.5"),
            ("-.50", "-0.5"),
            ("100.5000", "100.5"),
            ("0.000", "0"),
            ("123456789012345678901234567890123456789012345678901234567890.10", "123456789012345678901234567890123456789012345678901234567890.1"),
        ];
        for (lexical, canonical) in cases {
            assert_eq!(canonical_decimal(lexical).as_deref(), Some(canonical), "{lexical}");
        }
        for invalid in ["", "+", "-", ".", "1e3", " 1", "1 ", "1.2.3", "--1", "1,5", "٣"] {
            assert_eq!(canonical_decimal(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn integers_and_their_ranges() {
        assert_eq!(value("010", Datatype::Integer), value("10", Datatype::Integer));
        assert_eq!(value("10", Datatype::Integer), value("10.0", Datatype::Decimal));
        assert_eq!(value("10", Datatype::Int), value("+10", Datatype::Byte));
        // Les formes à point ne sont pas des formes d'entier, même de valeur entière.
        assert_eq!(value("10.0", Datatype::Integer), None);
        assert_eq!(value("10.", Datatype::Int), None);
        // Pas d'élagage des blancs : ` 3 ` est mal formé.
        assert_eq!(value(" 3 ", Datatype::Int), None);
        assert_eq!(value("flargh", Datatype::Integer), None);
        // Bornes.
        assert!(value("2147483647", Datatype::Int).is_some());
        assert_eq!(value("2147483648", Datatype::Int), None);
        assert!(value("-2147483648", Datatype::Int).is_some());
        assert_eq!(value("-2147483649", Datatype::Int), None);
        assert!(value("127", Datatype::Byte).is_some() && value("128", Datatype::Byte).is_none());
        assert!(value("-128", Datatype::Byte).is_some() && value("-129", Datatype::Byte).is_none());
        assert!(value("18446744073709551615", Datatype::UnsignedLong).is_some());
        assert_eq!(value("18446744073709551616", Datatype::UnsignedLong), None);
        assert_eq!(value("-1", Datatype::UnsignedByte), None);
        assert!(value("-0", Datatype::NonNegativeInteger).is_some());
        assert!(value("0", Datatype::PositiveInteger).is_none() && value("1", Datatype::PositiveInteger).is_some());
        assert!(value("0", Datatype::NonPositiveInteger).is_some() && value("1", Datatype::NonPositiveInteger).is_none());
        assert!(value("0", Datatype::NegativeInteger).is_none() && value("-1", Datatype::NegativeInteger).is_some());
        // Au-delà de 128 bits.
        let huge = "9".repeat(60);
        assert!(value(&huge, Datatype::Integer).is_some());
        assert!(value(&huge, Datatype::NonNegativeInteger).is_some());
        assert_eq!(value(&huge, Datatype::Long), None);
        assert_eq!(value(&huge, Datatype::NonPositiveInteger), None);
        let tiny = format!("-{huge}");
        assert!(value(&tiny, Datatype::NegativeInteger).is_some());
        assert_eq!(value(&tiny, Datatype::UnsignedLong), None);
        assert_eq!(value(&tiny, Datatype::Long), None);
    }

    #[test]
    fn value_spaces() {
        let ten = value("10", Datatype::Integer).unwrap();
        let half = value("0.5", Datatype::Decimal).unwrap();
        let minus = value("-3", Datatype::Integer).unwrap();
        assert!(Datatype::Decimal.contains(&ten) && Datatype::Integer.contains(&ten) && Datatype::Byte.contains(&ten));
        assert!(Datatype::Decimal.contains(&half) && !Datatype::Integer.contains(&half));
        assert!(!Datatype::NonNegativeInteger.contains(&minus) && Datatype::NegativeInteger.contains(&minus));
        assert!(!Datatype::Float.contains(&ten) && !Datatype::Double.contains(&ten) && !Datatype::String.contains(&ten));
        // Inclusions.
        assert!(Datatype::Decimal.includes(Datatype::Integer));
        assert!(!Datatype::Integer.includes(Datatype::Decimal));
        assert!(Datatype::Integer.includes(Datatype::Long) && Datatype::Long.includes(Datatype::Int));
        assert!(Datatype::Long.includes(Datatype::UnsignedInt) && !Datatype::Long.includes(Datatype::UnsignedLong));
        assert!(Datatype::NonNegativeInteger.includes(Datatype::PositiveInteger));
        assert!(Datatype::NonNegativeInteger.includes(Datatype::UnsignedLong));
        assert!(!Datatype::Float.includes(Datatype::Double) && !Datatype::Double.includes(Datatype::Float));
        assert!(Datatype::String.includes(Datatype::String));
        // Disjonctions.
        assert!(Datatype::PositiveInteger.disjoint(Datatype::NonPositiveInteger));
        assert!(Datatype::NegativeInteger.disjoint(Datatype::UnsignedByte));
        assert!(!Datatype::NonNegativeInteger.disjoint(Datatype::NonPositiveInteger), "zéro est commun");
        assert!(!Datatype::Integer.disjoint(Datatype::Decimal));
        assert!(Datatype::Float.disjoint(Datatype::Double) && Datatype::Decimal.disjoint(Datatype::Double));
        assert!(Datatype::String.disjoint(Datatype::LangString) && Datatype::LangString.disjoint(Datatype::DirLangString));
        assert!(Datatype::Boolean.disjoint(Datatype::Integer));
        // Cohérence : inclus ⟹ non disjoint ; disjoint est symétrique ; l'appartenance
        // d'une valeur suit l'inclusion.
        let samples: Vec<Value> = ["0", "1", "-1", "127", "128", "-129", "70000", "5000000000", "-5000000000", "0.5", "99999999999999999999999"]
            .iter()
            .map(|lexical| value(lexical, Datatype::Decimal).unwrap())
            .collect();
        for &a in Datatype::ALL {
            for &b in Datatype::ALL {
                assert_eq!(a.disjoint(b), b.disjoint(a), "{a:?} {b:?}");
                if a.includes(b) {
                    assert!(!a.disjoint(b), "{a:?} ⊇ {b:?}");
                    for sample in &samples {
                        assert!(!b.contains(sample) || a.contains(sample), "{a:?} ⊇ {b:?} : {sample:?}");
                    }
                }
                if a.disjoint(b) {
                    for sample in &samples {
                        assert!(!(a.contains(sample) && b.contains(sample)), "{a:?} ∩ {b:?} : {sample:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn floats_and_doubles() {
        assert_eq!(value("1.0", Datatype::Double), value("1", Datatype::Double));
        assert_eq!(value("1E0", Datatype::Double), value("10e-1", Datatype::Double));
        assert_ne!(value("0", Datatype::Double), value("-0", Datatype::Double));
        assert_ne!(value("0", Datatype::Float), value("-0", Datatype::Float));
        assert_eq!(value("1E400", Datatype::Double), value("1E401", Datatype::Double));
        assert_eq!(value("1E400", Datatype::Double), value("INF", Datatype::Double));
        assert_eq!(value("+INF", Datatype::Float), value("INF", Datatype::Float));
        assert_eq!(value("NaN", Datatype::Double), value("NaN", Datatype::Double));
        // Un flottant arrondit à la simple précision : deux formes distinctes en double
        // peuvent désigner le même flottant.
        assert_eq!(value("16777216", Datatype::Float), value("16777217", Datatype::Float));
        assert_ne!(value("16777216", Datatype::Double), value("16777217", Datatype::Double));
        // Familles distinctes : 1 flottant, 1 double et 1 décimal sont trois valeurs.
        assert_ne!(value("1", Datatype::Float), value("1", Datatype::Double));
        assert_ne!(value("1", Datatype::Decimal), value("1", Datatype::Double));
        for invalid in ["", "inf", "nan", "+NaN", " 1", "1e", "0x10", "Infinity"] {
            assert_eq!(value(invalid, Datatype::Double), None, "{invalid:?}");
            assert_eq!(value(invalid, Datatype::Float), None, "{invalid:?}");
        }
    }

    #[test]
    fn strings_and_booleans() {
        assert!(value("", Datatype::String).is_some());
        assert!(value("tab\tet retour\nautorisés \u{1}", Datatype::String).is_some());
        for forbidden in ['\u{0}', '\u{FFFE}', '\u{FFFF}'] {
            assert_eq!(value(&format!("a{forbidden}b"), Datatype::String), None);
        }
        assert_eq!(value("true", Datatype::Boolean), value("1", Datatype::Boolean));
        assert_eq!(value("false", Datatype::Boolean), value("0", Datatype::Boolean));
        assert_ne!(value("true", Datatype::Boolean), value("false", Datatype::Boolean));
        for invalid in ["TRUE", "True", "yes", "", " true"] {
            assert_eq!(value(invalid, Datatype::Boolean), None);
        }
    }

    #[test]
    fn json_values() {
        let same = |a: &str, b: &str| assert_eq!(value(a, Datatype::Json), value(b, Datatype::Json), "{a} = {b}");
        let different = |a: &str, b: &str| {
            assert!(value(a, Datatype::Json).is_some() && value(b, Datatype::Json).is_some());
            assert_ne!(value(a, Datatype::Json), value(b, Datatype::Json), "{a} ≠ {b}");
        };
        same(r#"{"a": 1, "b": 2}"#, r#"{ "b":2,"a":1 }"#);
        different("[1, 2]", "[2, 1]");
        same("1", "1.0");
        same("1e2", "100");
        different("0", "-0");
        same(r#""\u0041""#, r#""A""#);
        different("1", r#""1""#);
        different("null", "false");
        same(r#"{"a": 1, "a": 2}"#, r#"{"a": 2}"#);
        for invalid in ["", "{", "[1,]", "tru", "'a'"] {
            assert_eq!(value(invalid, Datatype::Json), None, "{invalid:?}");
        }
    }

    #[test]
    fn xml_literals() {
        assert!(value("", Datatype::XmlLiteral).is_some());
        assert!(value("texte <b>gras</b>", Datatype::XmlLiteral).is_some());
        assert_eq!(value("<a/>", Datatype::XmlLiteral), value("<a></a>", Datatype::XmlLiteral));
        for invalid in ["<", "<a>", "</a>", "<a></b>", "a & b"] {
            assert_eq!(value(invalid, Datatype::XmlLiteral), None, "{invalid:?}");
        }
    }

    #[test]
    fn interpretation_depends_on_the_recognized_set() {
        let literal = typed("010", Datatype::Integer);
        assert_eq!(interpret(&literal, &Recognized::base()), Interpretation::Opaque);
        let recognized = Recognized::base().with(&[Datatype::Integer]);
        assert_eq!(interpret(&literal, &recognized), Interpretation::Value(Value::Decimal("10".into())));
        assert_eq!(interpret(&typed("x", Datatype::Integer), &recognized), Interpretation::IllTyped);
        assert_eq!(interpret(&typed("x", Datatype::Integer), &Recognized::none()), Interpretation::Opaque);
        let unknown = Literal::new_typed("x", NamedNode::new_unchecked("http://example.org/dt"));
        assert_eq!(interpret(&unknown, &Recognized::sparql_d()), Interpretation::Opaque);
        // Chaînes avec langue : toujours bien formées ; la langue est comparée en minuscules.
        let english = Literal::new_lang_dir_unchecked("a", "en", None);
        assert_eq!(interpret(&english, &Recognized::base()), Interpretation::Value(Value::LangString("a".into(), "en".into())));
        assert_eq!(interpret(&english, &Recognized::none()), Interpretation::Opaque);
        let directed = Literal::new_lang_dir_unchecked("a", "en", Some(Direction::Ltr));
        assert!(matches!(interpret(&directed, &Recognized::base()), Interpretation::Value(Value::DirLangString(..))));
        // Chaînes simples.
        assert_eq!(interpret(&Literal::new_simple("a"), &Recognized::base()), Interpretation::Value(Value::String("a".into())));
        assert_eq!(interpret(&Literal::new_simple("a\u{0}"), &Recognized::base()), Interpretation::IllTyped);
        // La table du régime D ne reconnaît ni JSON ni XML.
        assert!(!Recognized::sparql_d().contains(Datatype::Json) && Recognized::sparql_d().contains(Datatype::UnsignedByte));
        let ten = Value::Decimal("10".into());
        let types: Vec<Datatype> = Recognized::sparql_d().types_of(&ten).collect();
        assert!(types.contains(&Datatype::Decimal) && types.contains(&Datatype::Byte) && !types.contains(&Datatype::NegativeInteger));
    }

    #[test]
    fn canonical_literals() {
        let canonical = |lexical: &str, datatype: Datatype| {
            let literal = value(lexical, datatype).unwrap().canonical_literal();
            (literal.value().to_owned(), literal.datatype().to_owned())
        };
        assert_eq!(canonical("+02", Datatype::Short), ("2".to_owned(), xsd::INTEGER.to_owned()));
        assert_eq!(canonical("2.0", Datatype::Decimal), ("2".to_owned(), xsd::INTEGER.to_owned()));
        assert_eq!(canonical("100.50", Datatype::Decimal), ("100.5".to_owned(), xsd::DECIMAL.to_owned()));
        assert_eq!(canonical("1", Datatype::Boolean), ("true".to_owned(), xsd::BOOLEAN.to_owned()));
        assert_eq!(canonical("1", Datatype::Double), ("1.0E0".to_owned(), xsd::DOUBLE.to_owned()));
        assert_eq!(canonical("a", Datatype::String), ("a".to_owned(), xsd::STRING.to_owned()));
        for &datatype in Datatype::ALL {
            assert_eq!(Datatype::from_iri(datatype.iri()), Some(datatype));
        }
        assert_eq!(Datatype::from_iri("http://example.org/dt"), None);
    }
}
