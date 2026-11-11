//! Types valeur XML Schema utilisés par SPARQL : entiers, décimaux exacts, flottants,
//! booléens, dates et durées.
//!
//! Tout est écrit sur la bibliothèque standard. Les fonctions d'analyse acceptent
//! exactement l'espace lexical XSD (pas d'espaces de bourrage) et renvoient `None`
//! pour une forme lexicale invalide.

use std::cmp::Ordering;
use std::fmt;

// ---------------------------------------------------------------------------------
// Entiers et booléens
// ---------------------------------------------------------------------------------

/// Analyse un `xsd:integer` (`[+-]?[0-9]+`). `None` si la forme est invalide ou si la
/// valeur ne tient pas sur 64 bits.
pub fn parse_integer(s: &str) -> Option<i64> {
    if !is_integer_lexical(s) {
        return None;
    }
    s.parse().ok()
}

/// Vrai si `s` appartient à l'espace lexical de `xsd:integer`.
pub fn is_integer_lexical(s: &str) -> bool {
    let b = s.as_bytes();
    let digits = match b.first() {
        Some(b'+' | b'-') => &b[1..],
        _ => b,
    };
    !digits.is_empty() && digits.iter().all(u8::is_ascii_digit)
}

/// Vrai si `s` est la forme canonique d'un entier (`0` ou `-?[1-9][0-9]*`).
pub fn is_canonical_integer(s: &str) -> bool {
    let b = s.as_bytes();
    let digits = match b.first() {
        Some(b'-') => &b[1..],
        _ => b,
    };
    match digits {
        [] => false,
        [b'0'] => b.len() == 1,
        [first, rest @ ..] => {
            (b'1'..=b'9').contains(first) && rest.iter().all(u8::is_ascii_digit)
        }
    }
}

/// Analyse un `xsd:boolean` (`true`, `false`, `1`, `0`).
pub fn parse_boolean(s: &str) -> Option<bool> {
    match s {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------
// Flottants
// ---------------------------------------------------------------------------------

fn is_float_lexical(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'+' | b'-')) {
        i = 1;
    }
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let int_digits = i - int_start;
    let mut frac_digits = 0;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        frac_digits = i - frac_start;
    }
    if int_digits + frac_digits == 0 {
        return false;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    i == b.len()
}

/// Analyse un `xsd:double`.
pub fn parse_double(s: &str) -> Option<f64> {
    match s {
        "INF" | "+INF" => Some(f64::INFINITY),
        "-INF" => Some(f64::NEG_INFINITY),
        "NaN" => Some(f64::NAN),
        _ if is_float_lexical(s) => s.parse().ok(),
        _ => None,
    }
}

/// Analyse un `xsd:float`.
pub fn parse_float(s: &str) -> Option<f32> {
    match s {
        "INF" | "+INF" => Some(f32::INFINITY),
        "-INF" => Some(f32::NEG_INFINITY),
        "NaN" => Some(f32::NAN),
        _ if is_float_lexical(s) => s.parse().ok(),
        _ => None,
    }
}

fn fix_exponent_form(mut s: String) -> String {
    if let Some(e) = s.find('E') {
        if !s[..e].contains('.') {
            s.insert_str(e, ".0");
        }
    }
    s
}

/// Forme canonique XSD d'un `xsd:double` (`1.0E0`, `-2.5E-3`, `INF`, `NaN`).
pub fn format_double(v: f64) -> String {
    if v.is_nan() {
        "NaN".to_owned()
    } else if v.is_infinite() {
        if v > 0.0 { "INF".to_owned() } else { "-INF".to_owned() }
    } else {
        fix_exponent_form(format!("{v:E}"))
    }
}

/// Forme canonique XSD d'un `xsd:float`.
pub fn format_float(v: f32) -> String {
    if v.is_nan() {
        "NaN".to_owned()
    } else if v.is_infinite() {
        if v > 0.0 { "INF".to_owned() } else { "-INF".to_owned() }
    } else {
        fix_exponent_form(format!("{v:E}"))
    }
}

// ---------------------------------------------------------------------------------
// Décimaux
// ---------------------------------------------------------------------------------

/// Nombre de chiffres après la virgule conservés par [`Decimal`].
pub const DECIMAL_FRACTION_DIGITS: u32 = 18;
const SCALE: i128 = 1_000_000_000_000_000_000;
const SCALE_U: u128 = 1_000_000_000_000_000_000;

/// `xsd:decimal` exact en virgule fixe : entier 128 bits mis à l'échelle 10¹⁸.
///
/// Les opérations sont vérifiées : un dépassement de capacité renvoie `None`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct Decimal(i128);

fn mul_u128(a: u128, b: u128) -> (u128, u128) {
    const M: u128 = u64::MAX as u128;
    let (a1, a0) = (a >> 64, a & M);
    let (b1, b0) = (b >> 64, b & M);
    let p00 = a0 * b0;
    let p01 = a0 * b1;
    let p10 = a1 * b0;
    let p11 = a1 * b1;
    let mid = (p00 >> 64) + (p01 & M) + (p10 & M);
    let lo = (p00 & M) | (mid << 64);
    let hi = p11 + (p01 >> 64) + (p10 >> 64) + (mid >> 64);
    (hi, lo)
}

/// Division d'un entier de 256 bits `(hi, lo)` par `d`. `None` si le quotient ne tient
/// pas sur 128 bits. Renvoie (quotient, reste).
fn div_256(hi: u128, lo: u128, d: u128) -> Option<(u128, u128)> {
    if hi == 0 {
        return Some((lo / d, lo % d));
    }
    if hi >= d {
        return None;
    }
    // Division binaire : le reste courant est toujours < d ≤ 2¹²⁷, donc le décalage
    // ne déborde pas tant que d < 2¹²⁷ ; le cas général est couvert par le report.
    let mut rem = hi;
    let mut quotient: u128 = 0;
    for i in (0..128).rev() {
        let carry = rem >> 127;
        rem = (rem << 1) | ((lo >> i) & 1);
        quotient <<= 1;
        if carry == 1 || rem >= d {
            rem = rem.wrapping_sub(d);
            quotient |= 1;
        }
    }
    Some((quotient, rem))
}

impl Decimal {
    pub const ZERO: Decimal = Decimal(0);
    pub const ONE: Decimal = Decimal(SCALE);

    pub fn from_i64(v: i64) -> Self {
        Decimal(i128::from(v) * SCALE)
    }

    /// Construit un décimal à partir de sa représentation brute (valeur × 10¹⁸).
    pub fn from_raw(raw: i128) -> Self {
        Decimal(raw)
    }

    pub fn raw(self) -> i128 {
        self.0
    }

    /// Analyse un `xsd:decimal` (`[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)`).
    ///
    /// Les chiffres fractionnaires au-delà du dix-huitième sont tronqués.
    pub fn parse(s: &str) -> Option<Self> {
        let b = s.as_bytes();
        let (neg, mut i) = match b.first() {
            Some(b'-') => (true, 1),
            Some(b'+') => (false, 1),
            _ => (false, 0),
        };
        let mut value: i128 = 0;
        let int_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            value = value.checked_mul(10)?.checked_add(i128::from(b[i] - b'0'))?;
            i += 1;
        }
        let int_digits = i - int_start;
        let mut frac: i128 = 0;
        let mut frac_digits = 0u32;
        let mut seen_frac = 0usize;
        if i < b.len() && b[i] == b'.' {
            i += 1;
            while i < b.len() && b[i].is_ascii_digit() {
                if frac_digits < DECIMAL_FRACTION_DIGITS {
                    frac = frac * 10 + i128::from(b[i] - b'0');
                    frac_digits += 1;
                }
                seen_frac += 1;
                i += 1;
            }
        }
        if i != b.len() || int_digits + seen_frac == 0 {
            return None;
        }
        frac *= 10i128.pow(DECIMAL_FRACTION_DIGITS - frac_digits);
        let raw = value.checked_mul(SCALE)?.checked_add(frac)?;
        Some(Decimal(if neg { -raw } else { raw }))
    }

    pub fn checked_add(self, rhs: Self) -> Option<Self> {
        self.0.checked_add(rhs.0).map(Decimal)
    }

    pub fn checked_sub(self, rhs: Self) -> Option<Self> {
        self.0.checked_sub(rhs.0).map(Decimal)
    }

    pub fn checked_neg(self) -> Option<Self> {
        self.0.checked_neg().map(Decimal)
    }

    pub fn checked_abs(self) -> Option<Self> {
        self.0.checked_abs().map(Decimal)
    }

    pub fn checked_mul(self, rhs: Self) -> Option<Self> {
        let neg = (self.0 < 0) != (rhs.0 < 0);
        let (hi, lo) = mul_u128(self.0.unsigned_abs(), rhs.0.unsigned_abs());
        let (mut q, r) = div_256(hi, lo, SCALE_U)?;
        if r * 2 >= SCALE_U {
            q = q.checked_add(1)?;
        }
        let q = i128::try_from(q).ok()?;
        Some(Decimal(if neg { -q } else { q }))
    }

    /// Division arrondie au plus proche sur le dix-huitième chiffre. `None` si le
    /// diviseur est nul ou en cas de dépassement.
    pub fn checked_div(self, rhs: Self) -> Option<Self> {
        if rhs.0 == 0 {
            return None;
        }
        let neg = (self.0 < 0) != (rhs.0 < 0);
        let d = rhs.0.unsigned_abs();
        let (hi, lo) = mul_u128(self.0.unsigned_abs(), SCALE_U);
        let (mut q, r) = div_256(hi, lo, d)?;
        if r >= d - r {
            q = q.checked_add(1)?;
        }
        let q = i128::try_from(q).ok()?;
        Some(Decimal(if neg { -q } else { q }))
    }

    pub fn is_zero(self) -> bool {
        self.0 == 0
    }

    pub fn is_negative(self) -> bool {
        self.0 < 0
    }

    /// Vrai si la valeur est entière.
    pub fn is_integer(self) -> bool {
        self.0 % SCALE == 0
    }

    /// Plus grand entier inférieur ou égal.
    pub fn floor(self) -> Self {
        Decimal(self.0.div_euclid(SCALE) * SCALE)
    }

    /// Plus petit entier supérieur ou égal.
    pub fn ceil(self) -> Option<Self> {
        let f = self.floor();
        if f == self { Some(f) } else { f.0.checked_add(SCALE).map(Decimal) }
    }

    /// Arrondi à l'entier le plus proche ; les demis sont arrondis vers +∞ (`fn:round`).
    pub fn round(self) -> Option<Self> {
        self.0.checked_add(SCALE / 2).map(|v| Decimal(v.div_euclid(SCALE) * SCALE))
    }

    /// Partie entière (troncature vers zéro), si elle tient sur 64 bits.
    pub fn to_i64(self) -> Option<i64> {
        i64::try_from(self.0 / SCALE).ok()
    }

    pub fn to_f64(self) -> f64 {
        self.to_string().parse().unwrap_or(f64::NAN)
    }

    pub fn to_f32(self) -> f32 {
        self.to_string().parse().unwrap_or(f32::NAN)
    }

    /// Conversion depuis un flottant fini ; la partie fractionnaire est tronquée à 18 chiffres.
    pub fn from_f64(v: f64) -> Option<Self> {
        if !v.is_finite() {
            return None;
        }
        Self::parse(&format!("{v}"))
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let abs = self.0.unsigned_abs();
        let int = abs / SCALE_U;
        let frac = abs % SCALE_U;
        if self.0 < 0 {
            f.write_str("-")?;
        }
        if frac == 0 {
            write!(f, "{int}")
        } else {
            let digits = format!("{frac:018}");
            write!(f, "{int}.{}", digits.trim_end_matches('0'))
        }
    }
}

// ---------------------------------------------------------------------------------
// Dates et heures
// ---------------------------------------------------------------------------------

const NANOS_PER_SECOND: i128 = 1_000_000_000;

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: u8) -> u8 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
    }
}

/// Nombre de jours écoulés depuis le 1970-01-01 (calendrier grégorien proleptique).
fn days_from_civil(y: i64, m: u8, d: u8) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (i64::from(m) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u8, u8) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

struct Scanner<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Scanner<'a> {
    fn new(s: &'a str) -> Self {
        Self { b: s.as_bytes(), i: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn at_end(&self) -> bool {
        self.i == self.b.len()
    }

    /// Exactement `n` chiffres.
    fn fixed(&mut self, n: usize) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            let c = self.peek()?;
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + u32::from(c - b'0');
            self.i += 1;
        }
        Some(v)
    }

    /// Un ou plusieurs chiffres.
    fn number(&mut self) -> Option<i64> {
        let start = self.i;
        let mut v: i64 = 0;
        while let Some(c) = self.peek() {
            if !c.is_ascii_digit() {
                break;
            }
            v = v.checked_mul(10)?.checked_add(i64::from(c - b'0'))?;
            self.i += 1;
        }
        if self.i == start { None } else { Some(v) }
    }

    fn year(&mut self) -> Option<i64> {
        let neg = self.eat(b'-');
        let start = self.i;
        let v = self.number()?;
        let len = self.i - start;
        if len < 4 || (len > 4 && self.b[start] == b'0') {
            return None;
        }
        Some(if neg { -v } else { v })
    }

    /// Fraction de seconde facultative, en nanosecondes.
    fn fraction(&mut self) -> Option<u32> {
        if !self.eat(b'.') {
            return Some(0);
        }
        let start = self.i;
        let mut nanos = 0u32;
        let mut digits = 0;
        while let Some(c) = self.peek() {
            if !c.is_ascii_digit() {
                break;
            }
            if digits < 9 {
                nanos = nanos * 10 + u32::from(c - b'0');
                digits += 1;
            }
            self.i += 1;
        }
        if self.i == start {
            return None;
        }
        Some(nanos * 10u32.pow(9 - digits))
    }

    /// Fuseau facultatif en fin de chaîne, en minutes.
    fn timezone(&mut self) -> Option<Option<i16>> {
        if self.at_end() {
            return Some(None);
        }
        if self.eat(b'Z') {
            return self.at_end().then_some(Some(0));
        }
        let sign = match self.peek()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        self.i += 1;
        let h = self.fixed(2)?;
        if !self.eat(b':') {
            return None;
        }
        let m = self.fixed(2)?;
        if !self.at_end() || m > 59 || h > 14 || (h == 14 && m != 0) {
            return None;
        }
        Some(Some(sign * (h * 60 + m) as i16))
    }
}

/// Instant du calendrier grégorien : valeur commune à `xsd:dateTime`, `xsd:date`
/// (heure nulle) et `xsd:time` (date de référence 1972-12-31).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DateTime {
    pub year: i64,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub nanos: u32,
    /// Décalage du fuseau en minutes, s'il est indiqué.
    pub tz: Option<i16>,
}

impl DateTime {
    fn scan_date(s: &mut Scanner<'_>) -> Option<(i64, u8, u8)> {
        let year = s.year()?;
        if !s.eat(b'-') {
            return None;
        }
        let month = s.fixed(2)? as u8;
        if !s.eat(b'-') {
            return None;
        }
        let day = s.fixed(2)? as u8;
        if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
            return None;
        }
        Some((year, month, day))
    }

    /// Renvoie (heure, minute, seconde, nanosecondes, « 24:00:00 »).
    fn scan_time(s: &mut Scanner<'_>) -> Option<(u8, u8, u8, u32, bool)> {
        let hour = s.fixed(2)? as u8;
        if !s.eat(b':') {
            return None;
        }
        let minute = s.fixed(2)? as u8;
        if !s.eat(b':') {
            return None;
        }
        let second = s.fixed(2)? as u8;
        let nanos = s.fraction()?;
        if hour == 24 && minute == 0 && second == 0 && nanos == 0 {
            return Some((0, 0, 0, 0, true));
        }
        if hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        Some((hour, minute, second, nanos, false))
    }

    /// Analyse un `xsd:dateTime`.
    pub fn parse(s: &str) -> Option<Self> {
        let mut sc = Scanner::new(s);
        let (year, month, day) = Self::scan_date(&mut sc)?;
        if !sc.eat(b'T') {
            return None;
        }
        let (hour, minute, second, nanos, next_day) = Self::scan_time(&mut sc)?;
        let tz = sc.timezone()?;
        let mut dt = DateTime { year, month, day, hour, minute, second, nanos, tz };
        if next_day {
            let (y, m, d) = civil_from_days(days_from_civil(year, month, day) + 1);
            dt.year = y;
            dt.month = m;
            dt.day = d;
        }
        Some(dt)
    }

    /// Analyse un `xsd:date` ; l'heure est fixée à minuit.
    pub fn parse_date(s: &str) -> Option<Self> {
        let mut sc = Scanner::new(s);
        let (year, month, day) = Self::scan_date(&mut sc)?;
        let tz = sc.timezone()?;
        Some(DateTime { year, month, day, hour: 0, minute: 0, second: 0, nanos: 0, tz })
    }

    /// Analyse un `xsd:time` ; la date est fixée à la date de référence XSD.
    pub fn parse_time(s: &str) -> Option<Self> {
        let mut sc = Scanner::new(s);
        let (hour, minute, second, nanos, _) = Self::scan_time(&mut sc)?;
        let tz = sc.timezone()?;
        Some(DateTime { year: 1972, month: 12, day: 31, hour, minute, second, nanos, tz })
    }

    /// Instant UTC correspondant à un nombre de secondes depuis l'époque Unix.
    pub fn from_unix(secs: i64, nanos: u32) -> Self {
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        DateTime {
            year,
            month,
            day,
            hour: (rem / 3600) as u8,
            minute: (rem % 3600 / 60) as u8,
            second: (rem % 60) as u8,
            nanos,
            tz: Some(0),
        }
    }

    /// Position sur la ligne du temps en nanosecondes, en supposant le fuseau
    /// `default_tz` (minutes) quand aucun n'est indiqué.
    pub fn timeline(&self, default_tz: i16) -> i128 {
        let days = i128::from(days_from_civil(self.year, self.month, self.day));
        let secs = days * 86_400
            + i128::from(self.hour) * 3600
            + i128::from(self.minute) * 60
            + i128::from(self.second)
            - i128::from(self.tz.unwrap_or(default_tz)) * 60;
        secs * NANOS_PER_SECOND + i128::from(self.nanos)
    }

    /// Ordre partiel XSD : indéterminé (`None`) quand un seul des deux instants porte
    /// un fuseau et que l'écart est inférieur à quatorze heures.
    pub fn partial_cmp_xsd(&self, other: &Self) -> Option<Ordering> {
        const WINDOW: i16 = 14 * 60;
        match (self.tz, other.tz) {
            (Some(_), Some(_)) | (None, None) => Some(self.timeline(0).cmp(&other.timeline(0))),
            (Some(_), None) => {
                let a = self.timeline(0);
                if a < other.timeline(WINDOW) {
                    Some(Ordering::Less)
                } else if a > other.timeline(-WINDOW) {
                    Some(Ordering::Greater)
                } else {
                    None
                }
            }
            (None, Some(_)) => other.partial_cmp_xsd(self).map(Ordering::reverse),
        }
    }

    /// Secondes, fraction comprise.
    pub fn seconds(&self) -> Decimal {
        Decimal(i128::from(self.second) * SCALE + i128::from(self.nanos) * (SCALE / NANOS_PER_SECOND))
    }

    fn write_date(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.year < 0 {
            write!(f, "-{:04}-{:02}-{:02}", -self.year, self.month, self.day)
        } else {
            write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
        }
    }

    fn write_time(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}:{:02}", self.hour, self.minute, self.second)?;
        if self.nanos != 0 {
            let digits = format!("{:09}", self.nanos);
            write!(f, ".{}", digits.trim_end_matches('0'))?;
        }
        Ok(())
    }

    fn write_tz(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.tz {
            None => Ok(()),
            Some(0) => f.write_str("Z"),
            Some(tz) => {
                let sign = if tz < 0 { '-' } else { '+' };
                let abs = tz.unsigned_abs();
                write!(f, "{sign}{:02}:{:02}", abs / 60, abs % 60)
            }
        }
    }

    /// Forme lexicale du fuseau telle que la renvoie la fonction SPARQL `TZ`.
    pub fn tz_string(&self) -> String {
        struct Tz<'a>(&'a DateTime);
        impl fmt::Display for Tz<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.write_tz(f)
            }
        }
        Tz(self).to_string()
    }

    /// Forme lexicale `xsd:date`.
    pub fn format_date(&self) -> String {
        struct D<'a>(&'a DateTime);
        impl fmt::Display for D<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.write_date(f)?;
                self.0.write_tz(f)
            }
        }
        D(self).to_string()
    }

    /// Forme lexicale `xsd:time`.
    pub fn format_time(&self) -> String {
        struct T<'a>(&'a DateTime);
        impl fmt::Display for T<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.write_time(f)?;
                self.0.write_tz(f)
            }
        }
        T(self).to_string()
    }
}

impl fmt::Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_date(f)?;
        f.write_str("T")?;
        self.write_time(f)?;
        self.write_tz(f)
    }
}

// ---------------------------------------------------------------------------------
// Durées
// ---------------------------------------------------------------------------------

/// `xsd:duration` : un nombre de mois et un nombre de nanosecondes, de même signe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Duration {
    pub months: i64,
    pub nanos: i128,
}

impl Duration {
    /// Durée jour-temps d'un nombre de minutes (résultat de `TIMEZONE`).
    pub fn from_minutes(minutes: i64) -> Self {
        Duration { months: 0, nanos: i128::from(minutes) * 60 * NANOS_PER_SECOND }
    }

    /// Analyse un `xsd:duration`.
    pub fn parse(s: &str) -> Option<Self> {
        let mut sc = Scanner::new(s);
        let neg = sc.eat(b'-');
        if !sc.eat(b'P') {
            return None;
        }
        let mut months: i64 = 0;
        let mut nanos: i128 = 0;
        let mut components = 0;
        let mut in_time = false;
        // Ordre imposé des composantes : Y, M, D puis T, H, M, S.
        let mut stage = 0;
        loop {
            if sc.at_end() {
                break;
            }
            if sc.eat(b'T') {
                if in_time {
                    return None;
                }
                in_time = true;
                stage = 3;
                if sc.at_end() {
                    return None;
                }
                continue;
            }
            let n = sc.number()?;
            let frac = if sc.peek() == Some(b'.') { Some(sc.fraction()?) } else { None };
            let unit = sc.peek()?;
            sc.i += 1;
            let (unit_stage, is_seconds) = match (in_time, unit) {
                (false, b'Y') => (0, false),
                (false, b'M') => (1, false),
                (false, b'D') => (2, false),
                (true, b'H') => (3, false),
                (true, b'M') => (4, false),
                (true, b'S') => (5, true),
                _ => return None,
            };
            if unit_stage < stage || (frac.is_some() && !is_seconds) {
                return None;
            }
            stage = unit_stage + 1;
            components += 1;
            match unit_stage {
                0 => months = months.checked_add(n.checked_mul(12)?)?,
                1 => months = months.checked_add(n)?,
                2 => nanos += i128::from(n) * 86_400 * NANOS_PER_SECOND,
                3 => nanos += i128::from(n) * 3600 * NANOS_PER_SECOND,
                4 => nanos += i128::from(n) * 60 * NANOS_PER_SECOND,
                _ => nanos += i128::from(n) * NANOS_PER_SECOND + i128::from(frac.unwrap_or(0)),
            }
        }
        if components == 0 {
            return None;
        }
        Some(if neg { Duration { months: -months, nanos: -nanos } } else { Duration { months, nanos } })
    }

    /// Vrai si la durée n'a pas de composante année-mois.
    pub fn is_day_time(&self) -> bool {
        self.months == 0
    }

    /// Vrai si la durée n'a pas de composante jour-temps.
    pub fn is_year_month(&self) -> bool {
        self.nanos == 0
    }
}

impl fmt::Display for Duration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.months < 0 || self.nanos < 0 {
            f.write_str("-")?;
        }
        f.write_str("P")?;
        let months = self.months.unsigned_abs();
        let nanos = self.nanos.unsigned_abs();
        if months == 0 && nanos == 0 {
            return f.write_str("T0S");
        }
        if months / 12 != 0 {
            write!(f, "{}Y", months / 12)?;
        }
        if months % 12 != 0 {
            write!(f, "{}M", months % 12)?;
        }
        let total_secs = nanos / 1_000_000_000;
        let sub = nanos % 1_000_000_000;
        let days = total_secs / 86_400;
        let hours = total_secs % 86_400 / 3600;
        let minutes = total_secs % 3600 / 60;
        let seconds = total_secs % 60;
        if days != 0 {
            write!(f, "{days}D")?;
        }
        if hours != 0 || minutes != 0 || seconds != 0 || sub != 0 {
            f.write_str("T")?;
            if hours != 0 {
                write!(f, "{hours}H")?;
            }
            if minutes != 0 {
                write!(f, "{minutes}M")?;
            }
            if seconds != 0 || sub != 0 {
                if sub != 0 {
                    let digits = format!("{sub:09}");
                    write!(f, "{seconds}.{}S", digits.trim_end_matches('0'))?;
                } else {
                    write!(f, "{seconds}S")?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(s: &str) -> Decimal {
        Decimal::parse(s).unwrap()
    }

    #[test]
    fn integers() {
        assert_eq!(parse_integer("+042"), Some(42));
        assert_eq!(parse_integer("-7"), Some(-7));
        assert_eq!(parse_integer(""), None);
        assert_eq!(parse_integer("1.0"), None);
        assert_eq!(parse_integer(" 1"), None);
        assert_eq!(parse_integer("99999999999999999999"), None);
        assert!(is_integer_lexical("99999999999999999999"));
        assert!(is_canonical_integer("0"));
        assert!(is_canonical_integer("-12"));
        assert!(!is_canonical_integer("-0"));
        assert!(!is_canonical_integer("+1"));
        assert!(!is_canonical_integer("01"));
        assert!(!is_canonical_integer(""));
        assert!(!is_canonical_integer("-"));
    }

    #[test]
    fn decimals() {
        assert_eq!(dec("1.5").to_string(), "1.5");
        assert_eq!(dec("-0.50").to_string(), "-0.5");
        assert_eq!(dec("+3.").to_string(), "3");
        assert_eq!(dec(".25").to_string(), "0.25");
        assert_eq!(dec("2.0").to_string(), "2");
        assert!(Decimal::parse(".").is_none());
        assert!(Decimal::parse("1e3").is_none());
        assert!(Decimal::parse("").is_none());
        assert_eq!(dec("1.5").checked_add(dec("2.25")).unwrap(), dec("3.75"));
        assert_eq!(dec("1.5").checked_sub(dec("2.25")).unwrap(), dec("-0.75"));
        assert_eq!(dec("1.5").checked_mul(dec("-2")).unwrap(), dec("-3"));
        assert_eq!(dec("0.1").checked_mul(dec("0.1")).unwrap(), dec("0.01"));
        assert_eq!(dec("1").checked_div(dec("3")).unwrap().to_string(), "0.333333333333333333");
        assert_eq!(dec("2").checked_div(dec("3")).unwrap().to_string(), "0.666666666666666667");
        assert_eq!(dec("-7").checked_div(dec("2")).unwrap(), dec("-3.5"));
        assert!(dec("1").checked_div(Decimal::ZERO).is_none());
        assert_eq!(
            dec("123456789012").checked_mul(dec("1000000")).unwrap().to_string(),
            "123456789012000000"
        );
        assert_eq!(
            dec("100000000000000000000").checked_div(dec("100000000000000000000")).unwrap(),
            Decimal::ONE
        );
        assert!(dec("100000000000000000000").checked_mul(dec("100000000000000000000")).is_none());
        assert_eq!(dec("2.5").round().unwrap(), dec("3"));
        assert_eq!(dec("-2.5").round().unwrap(), dec("-2"));
        assert_eq!(dec("-2.6").round().unwrap(), dec("-3"));
        assert_eq!(dec("2.1").ceil().unwrap(), dec("3"));
        assert_eq!(dec("-2.1").ceil().unwrap(), dec("-2"));
        assert_eq!(dec("-2.1").floor(), dec("-3"));
        assert_eq!(dec("-2.9").to_i64(), Some(-2));
        assert_eq!(dec("0.1").to_f64(), 0.1);
        assert_eq!(Decimal::from_f64(1.25).unwrap(), dec("1.25"));
        assert!(dec("1.5") < dec("1.51"));
        assert!(dec("-1.5") < dec("0"));
    }

    #[test]
    fn doubles() {
        assert_eq!(parse_double("1e3"), Some(1000.0));
        assert_eq!(parse_double("-.5E-1"), Some(-0.05));
        assert_eq!(parse_double("INF"), Some(f64::INFINITY));
        assert!(parse_double("NaN").unwrap().is_nan());
        assert_eq!(parse_double("inf"), None);
        assert_eq!(parse_double("1e"), None);
        assert_eq!(parse_double("."), None);
        assert_eq!(parse_double("0x10"), None);
        assert_eq!(format_double(1.0), "1.0E0");
        assert_eq!(format_double(-2.5e-3), "-2.5E-3");
        assert_eq!(format_double(1.5e10), "1.5E10");
        assert_eq!(format_double(0.0), "0.0E0");
        assert_eq!(format_double(f64::NEG_INFINITY), "-INF");
        assert_eq!(format_float(0.1), "1.0E-1");
    }

    #[test]
    fn date_times() {
        let a = DateTime::parse("2011-01-10T14:45:13.815-05:00").unwrap();
        assert_eq!((a.year, a.month, a.day, a.hour, a.minute, a.second), (2011, 1, 10, 14, 45, 13));
        assert_eq!(a.seconds().to_string(), "13.815");
        assert_eq!(a.tz, Some(-300));
        assert_eq!(a.to_string(), "2011-01-10T14:45:13.815-05:00");
        assert_eq!(a.tz_string(), "-05:00");
        let b = DateTime::parse("2011-01-10T19:45:13.815Z").unwrap();
        assert_eq!(a.partial_cmp_xsd(&b), Some(Ordering::Equal));
        let c = DateTime::parse("2011-01-10T19:45:13").unwrap();
        assert_eq!(c.partial_cmp_xsd(&b), None);
        let d = DateTime::parse("2011-01-12T19:45:13").unwrap();
        assert_eq!(d.partial_cmp_xsd(&b), Some(Ordering::Greater));
        assert_eq!(b.partial_cmp_xsd(&d), Some(Ordering::Less));
        assert!(DateTime::parse("2011-02-30T00:00:00").is_none());
        assert!(DateTime::parse("2011-01-10T25:00:00").is_none());
        assert!(DateTime::parse("2011-01-10").is_none());
        assert!(DateTime::parse("011-01-10T00:00:00").is_none());
        let e = DateTime::parse("2011-12-31T24:00:00Z").unwrap();
        assert_eq!(e.to_string(), "2012-01-01T00:00:00Z");
        assert_eq!(DateTime::parse("2012-02-29T00:00:00").unwrap().day, 29);
        assert_eq!(DateTime::parse("-0044-03-15T12:00:00Z").unwrap().year, -44);
        assert_eq!(DateTime::from_unix(0, 0).to_string(), "1970-01-01T00:00:00Z");
        assert_eq!(DateTime::from_unix(951_782_400, 0).to_string(), "2000-02-29T00:00:00Z");
        assert_eq!(DateTime::from_unix(-1, 0).to_string(), "1969-12-31T23:59:59Z");
        let date = DateTime::parse_date("2020-05-17+02:00").unwrap();
        assert_eq!(date.format_date(), "2020-05-17+02:00");
        let time = DateTime::parse_time("23:59:59.5Z").unwrap();
        assert_eq!(time.format_time(), "23:59:59.5Z");
        assert!(DateTime::parse_date("2020-05-17T00:00:00").is_none());
    }

    #[test]
    fn durations() {
        let d = Duration::parse("P1Y2M3DT4H5M6.5S").unwrap();
        assert_eq!(d.months, 14);
        assert_eq!(d.to_string(), "P1Y2M3DT4H5M6.5S");
        assert_eq!(Duration::parse("-PT5H").unwrap().to_string(), "-PT5H");
        assert_eq!(Duration::from_minutes(-300).to_string(), "-PT5H");
        assert_eq!(Duration::from_minutes(0).to_string(), "PT0S");
        assert_eq!(Duration::from_minutes(330).to_string(), "PT5H30M");
        assert!(Duration::parse("P").is_none());
        assert!(Duration::parse("PT").is_none());
        assert!(Duration::parse("P1M1Y").is_none());
        assert!(Duration::parse("P1.5D").is_none());
        assert!(Duration::parse("1Y").is_none());
        assert!(Duration::parse("P1DT").is_none());
    }
}
