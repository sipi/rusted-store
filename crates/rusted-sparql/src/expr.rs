//! Évaluation des expressions : opérateurs, fonctions prédéfinies, conversions.
//!
//! Une expression s'évalue en un identifiant de terme ; [`id::NONE`] représente une
//! erreur d'expression (SPARQL 1.2, § 17.2), qui n'est jamais une erreur de requête.
//! Les valeurs ne sont décodées que lorsque l'opération l'exige : comparer deux
//! entiers encodés directement ou tester l'identité de deux termes ne consulte pas
//! le dictionnaire.

use crate::algebra::{Arithmetic, Comparison, Function};
use crate::error::EvalError;
use crate::eval::{Cx, Evaluator, Row};
use crate::hashes;
use crate::plan::{Cast, Expr};
use crate::regex::{Budget, Regex, ReplaceStop, TimedOut};
use rusted_model::xsd::{self, DateTime, Decimal, Duration};
use rusted_model::{Direction, iri, lang};
use rusted_storage::dict::dt;
use rusted_storage::id::{self, Id};
use rusted_storage::StrRef;
use std::cmp::Ordering;
use std::rc::Rc;

/// Valeur numérique.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Num {
    Int(i64),
    Dec(Decimal),
    Float(f32),
    Double(f64),
}

/// Deux opérandes numériques promus vers leur type commun.
enum Pair {
    Int(i64, i64),
    Dec(Decimal, Decimal),
    Float(f32, f32),
    Double(f64, f64),
}

impl Num {
    pub(crate) fn to_f64(self) -> f64 {
        match self {
            Num::Int(v) => v as f64,
            Num::Dec(v) => v.to_f64(),
            Num::Float(v) => f64::from(v),
            Num::Double(v) => v,
        }
    }

    fn to_f32(self) -> f32 {
        match self {
            Num::Int(v) => v as f32,
            Num::Dec(v) => v.to_f32(),
            Num::Float(v) => v,
            Num::Double(v) => v as f32,
        }
    }

    /// Valeur décimale exacte d'un entier ou d'un décimal.
    fn exact(self) -> Option<Decimal> {
        match self {
            Num::Int(v) => Some(Decimal::from_i64(v)),
            Num::Dec(v) => Some(v),
            _ => None,
        }
    }

    fn is_nan(self) -> bool {
        match self {
            Num::Float(v) => v.is_nan(),
            Num::Double(v) => v.is_nan(),
            _ => false,
        }
    }

    fn is_zero_or_nan(self) -> bool {
        match self {
            Num::Int(v) => v == 0,
            Num::Dec(v) => v.is_zero(),
            Num::Float(v) => v == 0.0 || v.is_nan(),
            Num::Double(v) => v == 0.0 || v.is_nan(),
        }
    }
}

fn promote(a: Num, b: Num) -> Pair {
    match (a, b) {
        (Num::Int(x), Num::Int(y)) => Pair::Int(x, y),
        (Num::Double(_), _) | (_, Num::Double(_)) => Pair::Double(a.to_f64(), b.to_f64()),
        (Num::Float(_), _) | (_, Num::Float(_)) => Pair::Float(a.to_f32(), b.to_f32()),
        _ => match (a.exact(), b.exact()) {
            (Some(x), Some(y)) => Pair::Dec(x, y),
            _ => Pair::Double(a.to_f64(), b.to_f64()),
        },
    }
}

/// Opération arithmétique ; `None` en cas de dépassement ou de division exacte par zéro.
pub(crate) fn arithmetic(op: Arithmetic, a: Num, b: Num) -> Option<Num> {
    Some(match promote(a, b) {
        Pair::Int(x, y) => match op {
            Arithmetic::Add => Num::Int(x.checked_add(y)?),
            Arithmetic::Subtract => Num::Int(x.checked_sub(y)?),
            Arithmetic::Multiply => Num::Int(x.checked_mul(y)?),
            // La division de deux entiers donne un décimal.
            Arithmetic::Divide => Num::Dec(Decimal::from_i64(x).checked_div(Decimal::from_i64(y))?),
        },
        Pair::Dec(x, y) => Num::Dec(match op {
            Arithmetic::Add => x.checked_add(y)?,
            Arithmetic::Subtract => x.checked_sub(y)?,
            Arithmetic::Multiply => x.checked_mul(y)?,
            Arithmetic::Divide => x.checked_div(y)?,
        }),
        Pair::Float(x, y) => Num::Float(match op {
            Arithmetic::Add => x + y,
            Arithmetic::Subtract => x - y,
            Arithmetic::Multiply => x * y,
            Arithmetic::Divide => x / y,
        }),
        Pair::Double(x, y) => Num::Double(match op {
            Arithmetic::Add => x + y,
            Arithmetic::Subtract => x - y,
            Arithmetic::Multiply => x * y,
            Arithmetic::Divide => x / y,
        }),
    })
}

/// Comparaison numérique ; `None` si l'un des opérandes est NaN.
pub(crate) fn num_cmp(a: Num, b: Num) -> Option<Ordering> {
    match promote(a, b) {
        Pair::Int(x, y) => Some(x.cmp(&y)),
        Pair::Dec(x, y) => Some(x.cmp(&y)),
        Pair::Float(x, y) => x.partial_cmp(&y),
        Pair::Double(x, y) => x.partial_cmp(&y),
    }
}

/// Résultat d'une comparaison d'ordre.
pub(crate) enum Cmp {
    Order(Ordering),
    /// Opérandes comparables mais non ordonnés (NaN) : toute comparaison est fausse.
    Unordered,
    Error,
}

/// Valeur d'un littéral, pour les comparaisons.
pub(crate) enum Value<'a> {
    Num(Num),
    Str(StrRef<'a>),
    /// Littéral avec langue : il n'est égal qu'à lui-même.
    Lang,
    Bool(bool),
    DateTime(DateTime),
    Date(DateTime),
    Time(DateTime),
    Duration(Duration),
    /// Type connu, forme lexicale invalide.
    IllTyped,
    /// Type que l'évaluateur n'interprète pas.
    Other,
}

const XSD_SPACES: [char; 4] = [' ', '\t', '\n', '\r'];

/// Conversion d'un nombre en chaîne selon XPath (« Casting to xs:string ») : un
/// décimal entier s'écrit comme un entier ; un flottant de valeur absolue comprise
/// entre 10⁻⁶ et 10⁶ s'écrit comme un décimal, les autres en notation scientifique.
pub(crate) fn xpath_number_string(n: Num) -> String {
    fn floating(value: f64, plain: String, scientific: String) -> String {
        if value.is_nan() {
            "NaN".to_owned()
        } else if value.is_infinite() {
            if value > 0.0 { "INF" } else { "-INF" }.to_owned()
        } else if value == 0.0 {
            if value.is_sign_negative() { "-0" } else { "0" }.to_owned()
        } else if (1e-6..1e6).contains(&value.abs()) {
            plain
        } else {
            scientific
        }
    }
    match n {
        Num::Int(i) => i.to_string(),
        Num::Dec(d) => {
            let text = d.to_string();
            match text.strip_suffix(".0") {
                Some(integral) => integral.to_owned(),
                None => text,
            }
        }
        Num::Float(f) => floating(f64::from(f), f.to_string(), xsd::format_float(f)),
        Num::Double(f) => floating(f, f.to_string(), xsd::format_double(f)),
    }
}

fn trim(text: &str) -> &str {
    text.trim_matches(XSD_SPACES)
}

fn integer_in_range(datatype: u64, v: i64) -> bool {
    match datatype {
        dt::INT => i32::try_from(v).is_ok(),
        dt::SHORT => i16::try_from(v).is_ok(),
        dt::BYTE => i8::try_from(v).is_ok(),
        dt::NON_NEGATIVE_INTEGER | dt::UNSIGNED_LONG => v >= 0,
        dt::POSITIVE_INTEGER => v > 0,
        dt::NON_POSITIVE_INTEGER => v <= 0,
        dt::NEGATIVE_INTEGER => v < 0,
        dt::UNSIGNED_INT => u32::try_from(v).is_ok(),
        dt::UNSIGNED_SHORT => u16::try_from(v).is_ok(),
        dt::UNSIGNED_BYTE => u8::try_from(v).is_ok(),
        _ => true,
    }
}

fn parse_numeric(datatype: u64, text: &str) -> Option<Num> {
    let text = trim(text);
    match datatype {
        dt::DECIMAL => Decimal::parse(text).map(Num::Dec),
        dt::FLOAT => xsd::parse_float(text).map(Num::Float),
        dt::DOUBLE => xsd::parse_double(text).map(Num::Double),
        _ => match xsd::parse_integer(text) {
            Some(value) => integer_in_range(datatype, value).then_some(Num::Int(value)),
            // Entier hors de l'intervalle des entiers machine : calcul en décimal.
            None if xsd::is_integer_lexical(text) => Decimal::parse(text).map(Num::Dec),
            None => None,
        },
    }
}

/// Arrondi de `fn:round` : au plus proche, les demis vers +∞.
fn xpath_round(v: f64) -> f64 {
    if v.is_nan() || v.is_infinite() {
        return v;
    }
    let floor = v.floor();
    if v - floor >= 0.5 { floor + 1.0 } else { floor }
}

/// `fn:substring` : positions à partir de 1, bornes arrondies.
fn substring(text: &str, start: f64, length: Option<f64>) -> &str {
    let first = xpath_round(start);
    let end = match length {
        Some(length) => first + xpath_round(length),
        None => f64::INFINITY,
    };
    if first.is_nan() || end.is_nan() {
        return "";
    }
    let mut from = None;
    let mut to = text.len();
    for (index, (offset, _)) in text.char_indices().enumerate() {
        let position = (index + 1) as f64;
        if position >= end {
            to = offset;
            break;
        }
        if from.is_none() && position >= first {
            from = Some(offset);
        }
    }
    match from {
        Some(from) => &text[from..to],
        None => "",
    }
}

fn encode_for_uri(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for &byte in text.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    out
}

/// Clé de tri d'un littéral : classe, puis valeur dans la classe.
enum SortKey<'a> {
    /// Valeur approchée, puis position exacte parmi les valeurs de même approximation.
    Num(f64, Decimal),
    /// Chaînes, avec ou sans langue : forme lexicale, langue, direction.
    Text(StrRef<'a>, Option<(StrRef<'a>, Option<Direction>)>),
    Bool(bool),
    DateTime(i128),
    Date(i128),
    Time(i128),
    /// Autres littéraux : IRI du type, forme lexicale.
    Other(StrRef<'a>, StrRef<'a>),
}

impl SortKey<'_> {
    fn class(&self) -> u8 {
        match self {
            SortKey::Num(..) => 0,
            SortKey::Text(..) => 1,
            SortKey::Bool(_) => 2,
            SortKey::DateTime(_) => 3,
            SortKey::Date(_) => 4,
            SortKey::Time(_) => 5,
            SortKey::Other(..) => 6,
        }
    }
}

fn direction_rank(direction: Option<Direction>) -> u8 {
    match direction {
        None => 0,
        Some(d) => {
            if d.as_str() == "ltr" { 1 } else { 2 }
        }
    }
}

/// Ordre total sur les flottants : `-0 = 0`, NaN après tout le reste.
fn total_f64(a: f64, b: f64) -> Ordering {
    match a.partial_cmp(&b) {
        Some(order) => order,
        None => a.is_nan().cmp(&b.is_nan()),
    }
}

impl<'a> Evaluator<'a> {
    // ----- valeurs -------------------------------------------------------------------

    /// Valeur numérique d'un terme, s'il s'agit d'un littéral numérique bien formé.
    #[inline]
    pub(crate) fn numeric(&self, v: Id) -> Option<Num> {
        match id::kind(v) {
            id::KIND_INT => Some(Num::Int(id::int_value(v))),
            id::KIND_TYPED if !id::has_local_aux(v) && dt::is_numeric(id::aux(v)) => {
                parse_numeric(id::aux(v), &self.dict.payload_str(v))
            }
            _ => None,
        }
    }

    /// Littéral d'une valeur numérique.
    pub(crate) fn num_id(&self, n: Num) -> Id {
        match n {
            Num::Int(v) => self.dict.integer(v),
            Num::Dec(v) => self.dict.typed_literal_known(&v.to_string(), dt::DECIMAL),
            Num::Float(v) => self.dict.typed_literal_known(&xsd::format_float(v), dt::FLOAT),
            Num::Double(v) => self.dict.typed_literal_known(&xsd::format_double(v), dt::DOUBLE),
        }
    }

    /// Valeur d'un littéral.
    pub(crate) fn literal_value(&self, v: Id) -> Value<'a> {
        match id::kind(v) {
            id::KIND_INT => Value::Num(Num::Int(id::int_value(v))),
            id::KIND_BOOL => Value::Bool(id::bool_value(v)),
            id::KIND_STRING => Value::Str(self.dict.payload_str(v)),
            id::KIND_LANG => Value::Lang,
            id::KIND_TYPED if !id::has_local_aux(v) => {
                let datatype = id::aux(v);
                let text = self.dict.payload_str(v);
                let parsed = if dt::is_numeric(datatype) {
                    parse_numeric(datatype, &text).map(Value::Num)
                } else {
                    let text = trim(&text);
                    match datatype {
                        dt::BOOLEAN => xsd::parse_boolean(text).map(Value::Bool),
                        dt::DATE_TIME | dt::DATE_TIME_STAMP => DateTime::parse(text).map(Value::DateTime),
                        dt::DATE => DateTime::parse_date(text).map(Value::Date),
                        dt::TIME => DateTime::parse_time(text).map(Value::Time),
                        dt::DURATION | dt::DAY_TIME_DURATION | dt::YEAR_MONTH_DURATION => {
                            Duration::parse(text).map(Value::Duration)
                        }
                        // Un littéral typé ne peut pas porter un type de chaîne avec langue.
                        dt::LANG_STRING | dt::DIR_LANG_STRING => None,
                        _ => return Value::Other,
                    }
                };
                parsed.unwrap_or(Value::IllTyped)
            }
            _ => Value::Other,
        }
    }

    /// Valeur booléenne effective (§ 17.2.2) ; `None` : erreur.
    pub(crate) fn ebv(&self, v: Id) -> Option<bool> {
        match id::kind(v) {
            id::KIND_BOOL => Some(id::bool_value(v)),
            id::KIND_INT => Some(id::int_value(v) != 0),
            id::KIND_STRING => Some(!self.dict.payload_str(v).is_empty()),
            id::KIND_TYPED if !id::has_local_aux(v) => {
                let datatype = id::aux(v);
                if datatype == dt::BOOLEAN {
                    xsd::parse_boolean(trim(&self.dict.payload_str(v)))
                } else if dt::is_numeric(datatype) {
                    self.numeric(v).map(|n| !n.is_zero_or_nan())
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    // ----- égalité et ordre ----------------------------------------------------------

    /// Opérateur `=` (§ 17.3) ; `None` : erreur.
    pub(crate) fn equals(&self, a: Id, b: Id) -> Option<bool> {
        let (ka, kb) = (id::kind(a), id::kind(b));
        if a == b {
            // Un même terme est égal à lui-même, sauf NaN.
            if ka == id::KIND_TYPED && !id::has_local_aux(a) && matches!(id::aux(a), dt::FLOAT | dt::DOUBLE) {
                return Some(!self.numeric(a).is_some_and(Num::is_nan));
            }
            return Some(ka != 0);
        }
        if ka == id::KIND_INT && kb == id::KIND_INT {
            return Some(false);
        }
        if ka == 0 || kb == 0 {
            return None;
        }
        if matches!(ka, id::KIND_IRI | id::KIND_BNODE) || matches!(kb, id::KIND_IRI | id::KIND_BNODE) {
            return Some(false);
        }
        if ka == id::KIND_TRIPLE || kb == id::KIND_TRIPLE {
            if ka != kb {
                return Some(false);
            }
            let (x, y) = (self.dict.triple_components(a)?, self.dict.triple_components(b)?);
            let mut result = Some(true);
            for (&p, &q) in x.iter().zip(&y) {
                match self.equals(p, q) {
                    Some(true) => {}
                    Some(false) => return Some(false),
                    None => result = None,
                }
            }
            return result;
        }
        // Deux littéraux distincts.
        match (self.literal_value(a), self.literal_value(b)) {
            (Value::Num(x), Value::Num(y)) => Some(num_cmp(x, y) == Some(Ordering::Equal)),
            (Value::Bool(x), Value::Bool(y)) => Some(x == y),
            (Value::DateTime(x), Value::DateTime(y))
            | (Value::Date(x), Value::Date(y))
            | (Value::Time(x), Value::Time(y)) => x.partial_cmp_xsd(&y).map(|order| order == Ordering::Equal),
            (Value::Duration(x), Value::Duration(y)) => Some(x == y),
            // Un littéral avec langue ne partage sa valeur avec aucun autre terme.
            (Value::Lang, _) | (_, Value::Lang) => Some(false),
            // Valeur inconnue : on ne peut pas conclure.
            (Value::IllTyped | Value::Other, _) | (_, Value::IllTyped | Value::Other) => None,
            // Chaînes distinctes, ou espaces de valeurs disjoints.
            _ => Some(false),
        }
    }

    /// Opérateurs d'ordre `<`, `>`… (§ 17.3).
    pub(crate) fn compare(&self, a: Id, b: Id) -> Cmp {
        let (ka, kb) = (id::kind(a), id::kind(b));
        if ka == id::KIND_INT && kb == id::KIND_INT {
            return Cmp::Order(id::int_value(a).cmp(&id::int_value(b)));
        }
        if !id::is_literal(a) || !id::is_literal(b) {
            return Cmp::Error;
        }
        match (self.literal_value(a), self.literal_value(b)) {
            (Value::Num(x), Value::Num(y)) => match num_cmp(x, y) {
                Some(order) => Cmp::Order(order),
                None => Cmp::Unordered,
            },
            (Value::Str(x), Value::Str(y)) => Cmp::Order(x.as_str().cmp(y.as_str())),
            (Value::Bool(x), Value::Bool(y)) => Cmp::Order(x.cmp(&y)),
            (Value::DateTime(x), Value::DateTime(y))
            | (Value::Date(x), Value::Date(y))
            | (Value::Time(x), Value::Time(y)) => match x.partial_cmp_xsd(&y) {
                Some(order) => Cmp::Order(order),
                None => Cmp::Error,
            },
            _ => Cmp::Error,
        }
    }

    fn compare_values(&self, op: Comparison, a: Id, b: Id) -> Option<bool> {
        if a == id::NONE || b == id::NONE {
            return None;
        }
        match op {
            Comparison::Equal => self.equals(a, b),
            Comparison::NotEqual => self.equals(a, b).map(|equal| !equal),
            _ => match self.compare(a, b) {
                Cmp::Order(order) => Some(match op {
                    Comparison::Less => order == Ordering::Less,
                    Comparison::LessOrEqual => order != Ordering::Greater,
                    Comparison::Greater => order == Ordering::Greater,
                    _ => order != Ordering::Less,
                }),
                Cmp::Unordered => Some(false),
                Cmp::Error => None,
            },
        }
    }

    fn sort_key(&self, v: Id) -> SortKey<'a> {
        let other = |this: &Self| match (this.dict.datatype_iri(v), this.dict.lexical(v)) {
            (Some(datatype), Some(lexical)) => SortKey::Other(datatype, lexical),
            _ => SortKey::Other(StrRef::Global(""), StrRef::Global("")),
        };
        match id::kind(v) {
            id::KIND_STRING => SortKey::Text(self.dict.payload_str(v), None),
            id::KIND_LANG => SortKey::Text(self.dict.payload_str(v), self.dict.language(v)),
            _ => match self.literal_value(v) {
                Value::Num(n) => {
                    let approximate = n.to_f64();
                    let position = match n.exact() {
                        Some(exact) => exact,
                        None if approximate.is_nan() => Decimal::from_i64(0),
                        None => Decimal::from_f64(approximate).unwrap_or_else(|| {
                            Decimal::from_raw(if approximate < 0.0 { i128::MIN } else { i128::MAX })
                        }),
                    };
                    SortKey::Num(approximate, position)
                }
                Value::Bool(b) => SortKey::Bool(b),
                Value::DateTime(d) => SortKey::DateTime(d.timeline(0)),
                Value::Date(d) => SortKey::Date(d.timeline(0)),
                Value::Time(d) => SortKey::Time(d.timeline(0)),
                _ => other(self),
            },
        }
    }

    /// Valeur numérique approchée d'une clé de tri, si c'est un nombre. Deux nombres
    /// dont les approximations diffèrent s'ordonnent comme elles : le tri peut les
    /// comparer sans décoder de nouveau les littéraux.
    pub(crate) fn numeric_sort_value(&self, v: Id) -> Option<f64> {
        match id::kind(v) {
            id::KIND_INT => Some(id::int_value(v) as f64),
            id::KIND_TYPED => match self.literal_value(v) {
                Value::Num(n) => Some(n.to_f64()).filter(|approximate| !approximate.is_nan()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Ordre total de `ORDER BY` (§ 15.1) : non lié, nœuds anonymes, IRI, littéraux,
    /// termes-triplets. Entre littéraux, l'ordre prolonge celui de l'opérateur `<`.
    pub(crate) fn order_cmp(&self, a: Id, b: Id) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let (ka, kb) = (id::kind(a), id::kind(b));
        if ka == id::KIND_INT && kb == id::KIND_INT {
            return id::int_value(a).cmp(&id::int_value(b));
        }
        let rank = |kind: u64| match kind {
            0 => 0u8,
            id::KIND_BNODE => 1,
            id::KIND_IRI => 2,
            id::KIND_TRIPLE => 4,
            _ => 3,
        };
        let (ra, rb) = (rank(ka), rank(kb));
        if ra != rb {
            return ra.cmp(&rb);
        }
        match ra {
            1 => a.cmp(&b),
            2 => self.dict.payload_str(a).as_str().cmp(self.dict.payload_str(b).as_str()),
            4 => match (self.dict.triple_components(a), self.dict.triple_components(b)) {
                (Some(x), Some(y)) => {
                    for (&p, &q) in x.iter().zip(&y) {
                        let order = self.order_cmp(p, q);
                        if order != Ordering::Equal {
                            return order;
                        }
                    }
                    Ordering::Equal
                }
                _ => a.cmp(&b),
            },
            _ => {
                let (x, y) = (self.sort_key(a), self.sort_key(b));
                match (&x, &y) {
                    (SortKey::Num(f, p), SortKey::Num(g, q)) => total_f64(*f, *g).then_with(|| p.cmp(q)),
                    (SortKey::Text(s, l), SortKey::Text(t, m)) => s.as_str().cmp(t.as_str()).then_with(|| {
                        match (l, m) {
                            (None, None) => Ordering::Equal,
                            (None, Some(_)) => Ordering::Less,
                            (Some(_), None) => Ordering::Greater,
                            (Some((l, d)), Some((m, e))) => {
                                l.as_str().cmp(m.as_str()).then(direction_rank(*d).cmp(&direction_rank(*e)))
                            }
                        }
                    }),
                    (SortKey::Bool(p), SortKey::Bool(q)) => p.cmp(q),
                    (SortKey::DateTime(p), SortKey::DateTime(q))
                    | (SortKey::Date(p), SortKey::Date(q))
                    | (SortKey::Time(p), SortKey::Time(q)) => p.cmp(q),
                    (SortKey::Other(d, s), SortKey::Other(e, t)) => {
                        d.as_str().cmp(e.as_str()).then_with(|| s.as_str().cmp(t.as_str()))
                    }
                    _ => x.class().cmp(&y.class()),
                }
            }
        }
    }

    // ----- expressions ---------------------------------------------------------------

    /// Vrai si la valeur booléenne effective de l'expression est vraie ; une erreur
    /// vaut faux (sémantique de `FILTER`).
    #[inline]
    pub(crate) fn test(&self, e: &Expr, row: &mut Row, cx: Cx<'_>) -> Result<bool, EvalError> {
        Ok(self.truth(e, row, cx)? == Some(true))
    }

    /// Valeur booléenne effective de l'expression ; `None` : erreur.
    fn truth(&self, e: &Expr, row: &mut Row, cx: Cx<'_>) -> Result<Option<bool>, EvalError> {
        Ok(match e {
            Expr::Or(a, b) => {
                let x = self.truth(a, row, cx)?;
                if x == Some(true) {
                    return Ok(Some(true));
                }
                match (x, self.truth(b, row, cx)?) {
                    (_, Some(true)) => Some(true),
                    (Some(false), Some(false)) => Some(false),
                    _ => None,
                }
            }
            Expr::And(a, b) => {
                let x = self.truth(a, row, cx)?;
                if x == Some(false) {
                    return Ok(Some(false));
                }
                match (x, self.truth(b, row, cx)?) {
                    (_, Some(false)) => Some(false),
                    (Some(true), Some(true)) => Some(true),
                    _ => None,
                }
            }
            Expr::Not(a) => self.truth(a, row, cx)?.map(|v| !v),
            Expr::Compare(op, a, b) => {
                let x = self.expr(a, row, cx)?;
                if x == id::NONE {
                    return Ok(None);
                }
                let y = self.expr(b, row, cx)?;
                self.compare_values(*op, x, y)
            }
            Expr::Bound(slot) => Some(row[*slot] != id::NONE),
            Expr::BoundFrame(slot) => Some(cx.frame[*slot] != id::NONE),
            Expr::Exists(plan) => Some(self.exists(plan, row, cx)?),
            Expr::In(a, list) => {
                let x = self.expr(a, row, cx)?;
                if x == id::NONE {
                    return Ok(None);
                }
                let mut result = Some(false);
                for item in list {
                    let y = self.expr(item, row, cx)?;
                    match self.compare_values(Comparison::Equal, x, y) {
                        Some(true) => return Ok(Some(true)),
                        Some(false) => {}
                        None => result = None,
                    }
                }
                result
            }
            Expr::Regex(text, regex) => {
                let text = self.expr(text, row, cx)?;
                self.string_arg(text).and_then(|text| self.regex_match(regex, &text))
            }
            other => {
                let value = self.expr(other, row, cx)?;
                if value == id::NONE { None } else { self.ebv(value) }
            }
        })
    }

    /// Évalue une expression ; [`id::NONE`] en cas d'erreur d'expression.
    pub(crate) fn expr(&self, e: &Expr, row: &mut Row, cx: Cx<'_>) -> Result<Id, EvalError> {
        Ok(match e {
            Expr::Const(c) => *c,
            Expr::Var(slot) => row[*slot],
            Expr::FrameVar(slot) => cx.frame[*slot],
            Expr::Or(..)
            | Expr::And(..)
            | Expr::Not(_)
            | Expr::Compare(..)
            | Expr::Bound(_)
            | Expr::BoundFrame(_)
            | Expr::Exists(_)
            | Expr::In(..)
            | Expr::Regex(..) => match self.truth(e, row, cx)? {
                Some(value) => id::boolean(value),
                None => id::NONE,
            },
            Expr::Arithmetic(op, a, b) => {
                let x = self.expr(a, row, cx)?;
                if x == id::NONE {
                    return Ok(id::NONE);
                }
                let y = self.expr(b, row, cx)?;
                // Cas courant : deux entiers encodés directement.
                if id::kind(x) == id::KIND_INT && id::kind(y) == id::KIND_INT && *op != Arithmetic::Divide {
                    let (p, q) = (id::int_value(x), id::int_value(y));
                    let result = match op {
                        Arithmetic::Add => p.checked_add(q),
                        Arithmetic::Subtract => p.checked_sub(q),
                        _ => p.checked_mul(q),
                    };
                    return Ok(result.map_or(id::NONE, |v| self.dict.integer(v)));
                }
                match (self.numeric(x), self.numeric(y)) {
                    (Some(p), Some(q)) => arithmetic(*op, p, q).map_or(id::NONE, |n| self.num_id(n)),
                    _ => id::NONE,
                }
            }
            Expr::UnaryPlus(a) => {
                let x = self.expr(a, row, cx)?;
                if self.numeric(x).is_some() { x } else { id::NONE }
            }
            Expr::UnaryMinus(a) => {
                let x = self.expr(a, row, cx)?;
                match self.numeric(x) {
                    Some(Num::Int(v)) => v.checked_neg().map_or(id::NONE, |v| self.dict.integer(v)),
                    Some(Num::Dec(v)) => v.checked_neg().map_or(id::NONE, |v| self.num_id(Num::Dec(v))),
                    Some(Num::Float(v)) => self.num_id(Num::Float(-v)),
                    Some(Num::Double(v)) => self.num_id(Num::Double(-v)),
                    None => id::NONE,
                }
            }
            Expr::If(condition, then, otherwise) => match self.truth(condition, row, cx)? {
                Some(true) => self.expr(then, row, cx)?,
                Some(false) => self.expr(otherwise, row, cx)?,
                None => id::NONE,
            },
            Expr::Coalesce(list) => {
                for item in list {
                    let value = self.expr(item, row, cx)?;
                    if value != id::NONE {
                        return Ok(value);
                    }
                }
                id::NONE
            }
            Expr::Cast(cast, a) => {
                let x = self.expr(a, row, cx)?;
                if x == id::NONE { id::NONE } else { self.cast(*cast, x) }
            }
            Expr::Replace(text, regex, replacement, literal) => {
                let text = self.expr(text, row, cx)?;
                if text == id::NONE {
                    return Ok(id::NONE);
                }
                let replacement = self.expr(replacement, row, cx)?;
                let value = self.replace(text, regex, replacement, *literal);
                self.check_memory()?;
                value
            }
            Expr::Call(function, arguments) => {
                let mut inline = [id::NONE; 4];
                let mut spilled = Vec::new();
                let args: &[Id] = if arguments.len() <= inline.len() {
                    for (slot, argument) in inline.iter_mut().zip(arguments) {
                        *slot = self.expr(argument, row, cx)?;
                        if *slot == id::NONE {
                            return Ok(id::NONE);
                        }
                    }
                    &inline[..arguments.len()]
                } else {
                    for argument in arguments {
                        let value = self.expr(argument, row, cx)?;
                        if value == id::NONE {
                            return Ok(id::NONE);
                        }
                        spilled.push(value);
                    }
                    &spilled
                };
                // Une fonction peut créer un terme de la taille de ses arguments, ou
                // constater qu'elle n'a pas la place de construire son résultat : le
                // plafond de mémoire est vérifié aussitôt, avant qu'une autre fonction
                // n'amplifie ce résultat.
                let value = self.call(function, args).unwrap_or(id::NONE);
                self.check_memory()?;
                value
            }
        })
    }

    // ----- fonctions -----------------------------------------------------------------

    /// Texte d'un littéral de chaîne (`xsd:string` ou littéral avec langue).
    #[inline]
    fn string_arg(&self, v: Id) -> Option<StrRef<'a>> {
        matches!(id::kind(v), id::KIND_STRING | id::KIND_LANG).then(|| self.dict.payload_str(v))
    }

    /// Texte d'un littéral `xsd:string`.
    #[inline]
    fn simple_arg(&self, v: Id) -> Option<StrRef<'a>> {
        (id::kind(v) == id::KIND_STRING).then(|| self.dict.payload_str(v))
    }

    /// Textes de deux arguments compatibles (§ 17.4.3.1.2) : même nature, ou second
    /// argument `xsd:string`.
    fn compatible_args(&self, a: Id, b: Id) -> Option<(StrRef<'a>, StrRef<'a>)> {
        let compatible = match (id::kind(a), id::kind(b)) {
            (id::KIND_STRING | id::KIND_LANG, id::KIND_STRING) => true,
            (id::KIND_LANG, id::KIND_LANG) => {
                id::aux(a) == id::aux(b) && id::has_local_aux(a) == id::has_local_aux(b)
            }
            _ => false,
        };
        compatible.then(|| (self.dict.payload_str(a), self.dict.payload_str(b)))
    }

    fn date_time_arg(&self, v: Id) -> Option<DateTime> {
        match self.literal_value(v) {
            Value::DateTime(d) => Some(d),
            _ => None,
        }
    }

    fn next_random(&self) -> u64 {
        // xorshift64*
        let mut x = self.random.get();
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.random.set(x);
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn uuid(&self) -> String {
        let (high, low) = (self.next_random(), self.next_random());
        // Version 4 (aléatoire), variante RFC 4122.
        let high = (high & 0xffff_ffff_ffff_0fff) | 0x4000;
        let low = (low & 0x3fff_ffff_ffff_ffff) | 0x8000_0000_0000_0000;
        format!(
            "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
            high >> 32,
            (high >> 16) & 0xffff,
            high & 0xffff,
            low >> 48,
            low & 0xffff_ffff_ffff
        )
    }

    /// Oublie les étiquettes de `BNODE(texte)` : elles valent pour une solution.
    #[inline]
    pub(crate) fn reset_bnode_labels(&self) {
        if self.bnode_labels_used.get() {
            self.bnode_labels.borrow_mut().clear();
            self.bnode_labels_used.set(false);
        }
    }

    fn dynamic_regex(&self, pattern: &str, flags: &str) -> Option<Rc<Regex>> {
        if let Some((cached_pattern, cached_flags, regex)) = &*self.regex_cache.borrow() {
            if cached_pattern == pattern && cached_flags == flags {
                return Some(Rc::clone(regex));
            }
        }
        let regex = Rc::new(Regex::new(pattern, flags).ok()?);
        *self.regex_cache.borrow_mut() = Some((pattern.to_owned(), flags.to_owned(), Rc::clone(&regex)));
        Some(regex)
    }

    /// Recherche du motif dans `text` ; `None` si l'échéance de l'évaluation est
    /// dépassée (l'évaluation échouera alors, voir [`Evaluator::expire`]).
    fn regex_match(&self, regex: &Regex, text: &str) -> Option<bool> {
        match regex.is_match_within(text, &mut Budget::new(self.deadline())) {
            Ok(matched) => Some(matched),
            Err(TimedOut) => {
                self.expire();
                None
            }
        }
    }

    fn replace(&self, text: Id, regex: &Regex, replacement: Id, literal: bool) -> Id {
        let (Some(input), Some(replacement)) = (self.string_arg(text), self.simple_arg(replacement)) else {
            return id::NONE;
        };
        // Le texte produit, puis sa copie dans le dictionnaire local.
        let room = usize::try_from(self.memory_left() / 2).unwrap_or(usize::MAX);
        let mut budget = Budget::new(self.deadline()).with_max_output(room);
        match regex.replace_all_within(&input, &replacement, literal, &mut budget) {
            Ok(Ok(result)) => self.dict.string_like(&result, text),
            Ok(Err(_)) => id::NONE,
            Err(ReplaceStop::TimedOut) => {
                self.expire();
                id::NONE
            }
            Err(ReplaceStop::TooLarge) => {
                self.exhaust();
                id::NONE
            }
        }
    }

    fn boolean(value: bool) -> Option<Id> {
        Some(id::boolean(value))
    }

    /// Appel d'une fonction prédéfinie sur des arguments tous définis.
    fn call(&self, function: &Function, args: &[Id]) -> Option<Id> {
        let dict = self.dict;
        let arg = |index: usize| args.get(index).copied();
        match function {
            Function::Str => {
                let v = arg(0)?;
                match id::kind(v) {
                    id::KIND_STRING => Some(v),
                    id::KIND_IRI => Some(dict.simple_literal(&dict.payload_str(v))),
                    _ => dict.lexical(v).map(|text| dict.simple_literal(&text)),
                }
            }
            Function::Lang => {
                let v = arg(0)?;
                if !id::is_literal(v) {
                    return None;
                }
                Some(match dict.language(v) {
                    Some((language, _)) => dict.simple_literal(&language),
                    None => dict.simple_literal(""),
                })
            }
            Function::LangDir => {
                let v = arg(0)?;
                if !id::is_literal(v) {
                    return None;
                }
                Some(match dict.language(v) {
                    Some((_, Some(direction))) => dict.simple_literal(direction.as_str()),
                    _ => dict.simple_literal(""),
                })
            }
            Function::LangMatches => {
                let tag = self.simple_arg(arg(0)?)?;
                let range = self.simple_arg(arg(1)?)?;
                Self::boolean(!tag.is_empty() && lang::lang_matches(&tag, &range))
            }
            Function::Datatype => {
                let v = arg(0)?;
                dict.datatype_iri(v).map(|datatype| dict.iri(&datatype))
            }
            Function::Iri => {
                let v = arg(0)?;
                match id::kind(v) {
                    id::KIND_IRI => Some(v),
                    id::KIND_STRING => {
                        let text = dict.payload_str(v);
                        let resolved = iri::resolve(self.base_iri.as_ref(), &text).ok()?;
                        Some(dict.iri(&resolved))
                    }
                    _ => None,
                }
            }
            Function::BNode => match arg(0) {
                None => Some(dict.fresh_bnode()),
                Some(v) => {
                    let label = self.simple_arg(v)?;
                    self.bnode_labels_used.set(true);
                    let mut labels = self.bnode_labels.borrow_mut();
                    if let Some(&existing) = labels.get(label.as_str()) {
                        return Some(existing);
                    }
                    let fresh = dict.fresh_bnode();
                    labels.insert(label.as_str().into(), fresh);
                    Some(fresh)
                }
            },
            Function::Rand => {
                let value = (self.next_random() >> 11) as f64 / (1u64 << 53) as f64;
                Some(self.num_id(Num::Double(value)))
            }
            Function::Abs => {
                let v = arg(0)?;
                Some(match self.numeric(v)? {
                    Num::Int(n) if n >= 0 => v,
                    Num::Int(n) => dict.integer(n.checked_neg()?),
                    Num::Dec(n) => self.num_id(Num::Dec(n.checked_abs()?)),
                    Num::Float(n) => self.num_id(Num::Float(n.abs())),
                    Num::Double(n) => self.num_id(Num::Double(n.abs())),
                })
            }
            Function::Ceil | Function::Floor | Function::Round => {
                let v = arg(0)?;
                Some(match self.numeric(v)? {
                    Num::Int(n) => dict.integer(n),
                    Num::Dec(n) => self.num_id(Num::Dec(match function {
                        Function::Ceil => n.ceil()?,
                        Function::Floor => n.floor(),
                        _ => n.round()?,
                    })),
                    Num::Float(n) => self.num_id(Num::Float(match function {
                        Function::Ceil => n.ceil(),
                        Function::Floor => n.floor(),
                        _ => xpath_round(f64::from(n)) as f32,
                    })),
                    Num::Double(n) => self.num_id(Num::Double(match function {
                        Function::Ceil => n.ceil(),
                        Function::Floor => n.floor(),
                        _ => xpath_round(n),
                    })),
                })
            }
            Function::Concat => {
                // La taille du résultat est connue d'avance : elle est vérifiée avant
                // de le construire (le texte, puis sa copie dans le dictionnaire).
                let mut total = 0usize;
                for &v in args {
                    total = total.saturating_add(self.string_arg(v)?.len());
                }
                if !self.has_room(total.saturating_mul(2)) {
                    return None;
                }
                let mut out = String::with_capacity(total);
                // Nature commune des arguments : même langue et même direction.
                let mut common: Option<Id> = None;
                for (index, &v) in args.iter().enumerate() {
                    out.push_str(&self.string_arg(v)?);
                    let same = |a: Id, b: Id| {
                        id::kind(a) == id::kind(b)
                            && id::aux(a) == id::aux(b)
                            && id::has_local_aux(a) == id::has_local_aux(b)
                    };
                    if index == 0 {
                        common = Some(v);
                    } else if common.is_some_and(|c| !same(c, v)) {
                        common = None;
                    }
                }
                Some(match common {
                    Some(like) => dict.string_like(&out, like),
                    None => dict.simple_literal(&out),
                })
            }
            Function::SubStr => {
                let source = arg(0)?;
                let text = self.string_arg(source)?;
                let start = self.numeric(arg(1)?)?.to_f64();
                let length = match arg(2) {
                    Some(v) => Some(self.numeric(v)?.to_f64()),
                    None => None,
                };
                Some(dict.string_like(substring(&text, start, length), source))
            }
            Function::StrLen => {
                let text = self.string_arg(arg(0)?)?;
                Some(dict.integer(text.chars().count() as i64))
            }
            // Ces trois fonctions peuvent tripler la taille du texte ; s'y ajoute la
            // copie du résultat dans le dictionnaire.
            Function::UCase => {
                let source = arg(0)?;
                let text = self.string_arg(source)?;
                if !self.has_room(text.len().saturating_mul(6)) {
                    return None;
                }
                Some(dict.string_like(&text.to_uppercase(), source))
            }
            Function::LCase => {
                let source = arg(0)?;
                let text = self.string_arg(source)?;
                if !self.has_room(text.len().saturating_mul(6)) {
                    return None;
                }
                Some(dict.string_like(&text.to_lowercase(), source))
            }
            Function::EncodeForUri => {
                let text = self.string_arg(arg(0)?)?;
                if !self.has_room(text.len().saturating_mul(6)) {
                    return None;
                }
                Some(dict.simple_literal(&encode_for_uri(&text)))
            }
            Function::Contains => {
                let (a, b) = self.compatible_args(arg(0)?, arg(1)?)?;
                Self::boolean(a.contains(b.as_str()))
            }
            Function::StrStarts => {
                let (a, b) = self.compatible_args(arg(0)?, arg(1)?)?;
                Self::boolean(a.starts_with(b.as_str()))
            }
            Function::StrEnds => {
                let (a, b) = self.compatible_args(arg(0)?, arg(1)?)?;
                Self::boolean(a.ends_with(b.as_str()))
            }
            Function::StrBefore | Function::StrAfter => {
                let source = arg(0)?;
                let (a, b) = self.compatible_args(source, arg(1)?)?;
                Some(match a.find(b.as_str()) {
                    Some(position) => {
                        let part = if matches!(function, Function::StrBefore) {
                            &a[..position]
                        } else {
                            &a[position + b.len()..]
                        };
                        dict.string_like(part, source)
                    }
                    None => dict.simple_literal(""),
                })
            }
            Function::Year | Function::Month | Function::Day => {
                let d = match self.literal_value(arg(0)?) {
                    Value::DateTime(d) | Value::Date(d) => d,
                    _ => return None,
                };
                Some(dict.integer(match function {
                    Function::Year => i64::from(d.year),
                    Function::Month => i64::from(d.month),
                    _ => i64::from(d.day),
                }))
            }
            Function::Hours | Function::Minutes | Function::Seconds => {
                let d = match self.literal_value(arg(0)?) {
                    Value::DateTime(d) | Value::Time(d) => d,
                    _ => return None,
                };
                Some(match function {
                    Function::Hours => dict.integer(i64::from(d.hour)),
                    Function::Minutes => dict.integer(i64::from(d.minute)),
                    _ => self.num_id(Num::Dec(d.seconds())),
                })
            }
            Function::Timezone => {
                let d = self.date_time_arg(arg(0)?)?;
                let duration = Duration::from_minutes(i64::from(d.tz?));
                Some(dict.typed_literal_known(&duration.to_string(), dt::DAY_TIME_DURATION))
            }
            Function::Tz => {
                let d = self.date_time_arg(arg(0)?)?;
                Some(dict.simple_literal(&d.tz_string()))
            }
            Function::Now => Some(*self.now.get_or_init(|| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                // Précision à la milliseconde.
                let nanos = now.subsec_millis() * 1_000_000;
                let text = DateTime::from_unix(now.as_secs() as i64, nanos).to_string();
                dict.typed_literal_known(&text, dt::DATE_TIME)
            })),
            Function::Uuid => Some(dict.iri(&format!("urn:uuid:{}", self.uuid()))),
            Function::StrUuid => Some(dict.simple_literal(&self.uuid())),
            Function::Md5 | Function::Sha1 | Function::Sha256 | Function::Sha384 | Function::Sha512 => {
                let text = self.simple_arg(arg(0)?)?;
                let digest = match function {
                    Function::Md5 => hashes::md5(text.as_bytes()),
                    Function::Sha1 => hashes::sha1(text.as_bytes()),
                    Function::Sha256 => hashes::sha256(text.as_bytes()),
                    Function::Sha384 => hashes::sha384(text.as_bytes()),
                    _ => hashes::sha512(text.as_bytes()),
                };
                Some(dict.simple_literal(&digest))
            }
            Function::StrLang => {
                let text = self.simple_arg(arg(0)?)?;
                let tag = self.simple_arg(arg(1)?)?;
                let tag = lang::normalize(&tag).ok()?;
                Some(dict.lang_literal(&text, &tag, None))
            }
            Function::StrLangDir => {
                let text = self.simple_arg(arg(0)?)?;
                let tag = self.simple_arg(arg(1)?)?;
                let direction = match self.simple_arg(arg(2)?)?.as_str() {
                    "ltr" => Direction::Ltr,
                    "rtl" => Direction::Rtl,
                    _ => return None,
                };
                let tag = lang::normalize(&tag).ok()?;
                Some(dict.lang_literal(&text, &tag, Some(direction)))
            }
            Function::StrDt => {
                let text = self.simple_arg(arg(0)?)?;
                let datatype = dict.iri_str(arg(1)?)?;
                if matches!(
                    datatype.as_str(),
                    rusted_model::vocab::rdf::LANG_STRING | rusted_model::vocab::rdf::DIR_LANG_STRING
                ) {
                    return None;
                }
                Some(dict.typed_literal(&text, &datatype))
            }
            Function::SameTerm => Self::boolean(arg(0)? == arg(1)?),
            Function::IsIri => Self::boolean(id::is_iri(arg(0)?)),
            Function::IsBlank => Self::boolean(id::is_bnode(arg(0)?)),
            Function::IsLiteral => Self::boolean(id::is_literal(arg(0)?)),
            Function::IsNumeric => Self::boolean(self.numeric(arg(0)?).is_some()),
            Function::IsTriple => Self::boolean(id::is_triple(arg(0)?)),
            Function::HasLang => Self::boolean(id::kind(arg(0)?) == id::KIND_LANG),
            Function::HasLangDir => {
                Self::boolean(matches!(dict.language(arg(0)?), Some((_, Some(_)))))
            }
            Function::Regex => {
                let text = self.string_arg(arg(0)?)?;
                let pattern = self.simple_arg(arg(1)?)?;
                let flags = match arg(2) {
                    Some(v) => self.simple_arg(v)?,
                    None => StrRef::Global(""),
                };
                let regex = self.dynamic_regex(&pattern, &flags)?;
                Self::boolean(self.regex_match(&regex, &text)?)
            }
            Function::Replace => {
                let pattern = self.simple_arg(arg(1)?)?;
                let flags = match arg(3) {
                    Some(v) => self.simple_arg(v)?,
                    None => StrRef::Global(""),
                };
                let regex = self.dynamic_regex(&pattern, &flags)?;
                let result = self.replace(arg(0)?, &regex, arg(2)?, flags.contains('q'));
                (result != id::NONE).then_some(result)
            }
            Function::Triple => {
                let (s, p, o) = (arg(0)?, arg(1)?, arg(2)?);
                let valid = matches!(id::kind(s), id::KIND_IRI | id::KIND_BNODE) && id::is_iri(p);
                if valid { dict.triple_checked(s, p, o) } else { None }
            }
            Function::Subject => dict.triple_components(arg(0)?).map(|t| t[0]),
            Function::Predicate => dict.triple_components(arg(0)?).map(|t| t[1]),
            Function::Object => dict.triple_components(arg(0)?).map(|t| t[2]),
            // Les conversions sont compilées en `Expr::Cast` ; les autres fonctions
            // d'extension sont refusées à la planification.
            Function::Custom(_) => None,
        }
    }

    // ----- conversions ---------------------------------------------------------------

    /// Conversion `xsd:…(valeur)` (§ 17.5) ; [`id::NONE`] si elle est impossible.
    fn cast(&self, cast: Cast, v: Id) -> Id {
        self.try_cast(cast, v).unwrap_or(id::NONE)
    }

    fn try_cast(&self, cast: Cast, v: Id) -> Option<Id> {
        let dict = self.dict;
        if cast == Cast::String {
            return match id::kind(v) {
                id::KIND_STRING => Some(v),
                id::KIND_IRI => Some(dict.simple_literal(&dict.payload_str(v))),
                _ if id::is_literal(v) => {
                    // Règles de conversion de XPath : un nombre ou un booléen est converti
                    // depuis sa valeur, pas depuis sa forme lexicale (`STR` rend, elle,
                    // la forme lexicale).
                    let converted = match self.literal_value(v) {
                        Value::Bool(b) => Some(if b { "true" } else { "false" }.to_owned()),
                        Value::Num(n) => Some(xpath_number_string(n)),
                        _ => None,
                    };
                    match converted {
                        Some(text) => Some(dict.simple_literal(&text)),
                        None => dict.lexical(v).map(|text| dict.simple_literal(&text)),
                    }
                }
                _ => None,
            };
        }
        if !id::is_literal(v) {
            return None;
        }
        let value = self.literal_value(v);
        match cast {
            Cast::String => None,
            Cast::Boolean => match value {
                // La valeur, sous forme canonique (`"1"^^xsd:boolean` devient `true`).
                Value::Bool(b) => Some(id::boolean(b)),
                Value::Num(n) => Some(id::boolean(!n.is_zero_or_nan())),
                Value::Str(text) => xsd::parse_boolean(trim(&text)).map(id::boolean),
                _ => None,
            },
            Cast::Integer => match value {
                Value::Num(Num::Int(n)) => Some(dict.integer(n)),
                Value::Num(Num::Dec(n)) => match n.to_i64() {
                    Some(n) => Some(dict.integer(n)),
                    // Entier trop grand pour un entier machine : forme lexicale conservée.
                    None => {
                        let text = n.to_string();
                        let integral = text.split('.').next().unwrap_or(&text);
                        Some(dict.typed_literal_known(integral, dt::INTEGER))
                    }
                },
                Value::Num(n @ (Num::Float(_) | Num::Double(_))) => {
                    let truncated = n.to_f64().trunc();
                    (truncated.is_finite() && truncated.abs() < 9.2e18).then(|| dict.integer(truncated as i64))
                }
                Value::Bool(b) => Some(dict.integer(i64::from(b))),
                Value::Str(text) => {
                    let text = trim(&text);
                    match xsd::parse_integer(text) {
                        Some(n) => Some(dict.integer(n)),
                        None if xsd::is_integer_lexical(text) => {
                            Some(dict.typed_literal(text, rusted_model::vocab::xsd::INTEGER))
                        }
                        None => None,
                    }
                }
                _ => None,
            },
            Cast::Decimal => {
                let decimal = match value {
                    Value::Num(Num::Int(n)) => Decimal::from_i64(n),
                    Value::Num(Num::Dec(n)) => n,
                    Value::Num(n) => Decimal::from_f64(n.to_f64())?,
                    Value::Bool(b) => Decimal::from_i64(i64::from(b)),
                    Value::Str(text) => Decimal::parse(trim(&text))?,
                    _ => return None,
                };
                Some(self.num_id(Num::Dec(decimal)))
            }
            Cast::Float => {
                let float = match value {
                    Value::Num(n) => n.to_f32(),
                    Value::Bool(b) => f32::from(u8::from(b)),
                    Value::Str(text) => xsd::parse_float(trim(&text))?,
                    _ => return None,
                };
                Some(self.num_id(Num::Float(float)))
            }
            Cast::Double => {
                let double = match value {
                    Value::Num(n) => n.to_f64(),
                    Value::Bool(b) => f64::from(u8::from(b)),
                    Value::Str(text) => xsd::parse_double(trim(&text))?,
                    _ => return None,
                };
                Some(self.num_id(Num::Double(double)))
            }
            Cast::DateTime => match value {
                Value::DateTime(_) => Some(v),
                Value::Date(d) => Some(dict.typed_literal_known(&d.to_string(), dt::DATE_TIME)),
                Value::Str(text) => {
                    let text = trim(&text);
                    DateTime::parse(text).map(|_| dict.typed_literal_known(text, dt::DATE_TIME))
                }
                _ => None,
            },
            Cast::Date => match value {
                Value::Date(_) => Some(v),
                Value::DateTime(d) => Some(dict.typed_literal_known(&d.format_date(), dt::DATE)),
                Value::Str(text) => {
                    let text = trim(&text);
                    DateTime::parse_date(text).map(|_| dict.typed_literal_known(text, dt::DATE))
                }
                _ => None,
            },
            Cast::Time => match value {
                Value::Time(_) => Some(v),
                Value::DateTime(d) => Some(dict.typed_literal_known(&d.format_time(), dt::TIME)),
                Value::Str(text) => {
                    let text = trim(&text);
                    DateTime::parse_time(text).map(|_| dict.typed_literal_known(text, dt::TIME))
                }
                _ => None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substring_follows_xpath() {
        assert_eq!(substring("motor car", 6.0, None), " car");
        assert_eq!(substring("metadata", 4.0, Some(3.0)), "ada");
        assert_eq!(substring("12345", 1.5, Some(2.6)), "234");
        assert_eq!(substring("12345", 0.0, Some(3.0)), "12");
        assert_eq!(substring("12345", 5.0, Some(-3.0)), "");
        assert_eq!(substring("12345", -3.0, Some(5.0)), "1");
        assert_eq!(substring("12345", f64::NAN, Some(3.0)), "");
        assert_eq!(substring("12345", 1.0, Some(f64::NAN)), "");
        assert_eq!(substring("12345", -42.0, Some(f64::INFINITY)), "12345");
        assert_eq!(substring("éàü", 2.0, Some(1.0)), "à");
        assert_eq!(substring("foobar", 4.0, None), "bar");
    }

    #[test]
    fn numbers_to_strings() {
        assert_eq!(xpath_number_string(Num::Int(-7)), "-7");
        assert_eq!(xpath_number_string(Num::Dec(Decimal::parse("1.0").unwrap())), "1");
        assert_eq!(xpath_number_string(Num::Dec(Decimal::parse("-1.50").unwrap())), "-1.5");
        assert_eq!(xpath_number_string(Num::Double(1.0)), "1");
        assert_eq!(xpath_number_string(Num::Double(0.0)), "0");
        assert_eq!(xpath_number_string(Num::Double(-0.0)), "-0");
        assert_eq!(xpath_number_string(Num::Double(0.25)), "0.25");
        assert_eq!(xpath_number_string(Num::Double(123456.5)), "123456.5");
        assert_eq!(xpath_number_string(Num::Double(1e6)), "1.0E6");
        assert_eq!(xpath_number_string(Num::Double(1e-7)), "1.0E-7");
        assert_eq!(xpath_number_string(Num::Float(0.1)), "0.1");
        assert_eq!(xpath_number_string(Num::Double(f64::NAN)), "NaN");
        assert_eq!(xpath_number_string(Num::Double(f64::NEG_INFINITY)), "-INF");
    }

    #[test]
    fn rounding_and_encoding() {
        assert_eq!(xpath_round(2.5), 3.0);
        assert_eq!(xpath_round(-2.5), -2.0);
        assert_eq!(xpath_round(2.4999), 2.0);
        assert_eq!(encode_for_uri("Los Angeles"), "Los%20Angeles");
        assert_eq!(encode_for_uri("~bébé/100%"), "~b%C3%A9b%C3%A9%2F100%25");
    }

    #[test]
    fn arithmetic_promotion() {
        let int = |v| Num::Int(v);
        assert!(matches!(arithmetic(Arithmetic::Add, int(2), int(3)), Some(Num::Int(5))));
        assert!(matches!(arithmetic(Arithmetic::Divide, int(1), int(2)), Some(Num::Dec(d)) if d.to_string() == "0.5"));
        assert!(arithmetic(Arithmetic::Divide, int(1), int(0)).is_none());
        assert!(arithmetic(Arithmetic::Add, int(i64::MAX), int(1)).is_none());
        assert!(matches!(
            arithmetic(Arithmetic::Divide, Num::Double(1.0), int(0)),
            Some(Num::Double(d)) if d.is_infinite()
        ));
        assert!(matches!(
            arithmetic(Arithmetic::Multiply, Num::Float(1.5), Num::Dec(Decimal::from_i64(2))),
            Some(Num::Float(f)) if f == 3.0
        ));
        assert_eq!(num_cmp(int(1), Num::Double(1.0)), Some(Ordering::Equal));
        assert_eq!(num_cmp(Num::Double(f64::NAN), int(1)), None);
    }
}
