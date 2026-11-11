//! Expressions régulières de `REGEX` et `REPLACE` (syntaxe XPath/XSD usuelle).
//!
//! Le motif est compilé en un programme d'automate non déterministe exécuté par une
//! machine de Pike : le temps d'exécution est proportionnel à
//! `taille du texte × taille du programme`, sans retour arrière exponentiel. Les
//! références arrière (`\1`) ne sont pas prises en charge et produisent une erreur.

/// Taille maximale du programme compilé.
const MAX_PROGRAM: usize = 50_000;
/// Imbrication maximale des groupes d'un motif.
const MAX_GROUP_DEPTH: usize = 64;
/// Nombre maximal de nœuds visités à la compilation : un motif comme
/// `(?:(?:(?:){1000}){1000}){1000}` ne produit aucune instruction, mais demanderait un
/// milliard de visites.
const MAX_COMPILE_WORK: usize = 4 * MAX_PROGRAM;
/// Nombre de pas de l'automate entre deux consultations de l'heure.
const CHECK_EVERY: u64 = 1 << 20;

/// La recherche a dépassé son échéance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimedOut;

/// Motif d'interruption d'un remplacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceStop {
    /// L'échéance est dépassée.
    TimedOut,
    /// Le texte produit dépasserait la taille permise par [`Budget::with_max_output`].
    TooLarge,
}

impl From<TimedOut> for ReplaceStop {
    fn from(_: TimedOut) -> Self {
        ReplaceStop::TimedOut
    }
}

/// Échéance d'une recherche. Le temps d'une recherche est proportionnel au produit de
/// la taille du texte par celle du motif : sur un long texte, elle doit pouvoir être
/// interrompue.
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    deadline: Option<std::time::Instant>,
    steps: u64,
    /// Taille maximale, en octets, du texte produit par un remplacement.
    max_output: usize,
}

impl Budget {
    pub fn new(deadline: Option<std::time::Instant>) -> Self {
        Self { deadline, steps: 0, max_output: usize::MAX }
    }

    /// Borne la taille du texte produit par [`Regex::replace_all_within`].
    pub fn with_max_output(mut self, bytes: usize) -> Self {
        self.max_output = bytes;
        self
    }

    /// Sans échéance.
    pub fn unlimited() -> Self {
        Self::new(None)
    }

    #[inline]
    fn spend(&mut self, steps: usize) -> Result<(), TimedOut> {
        self.steps += steps as u64;
        if self.steps < CHECK_EVERY {
            return Ok(());
        }
        self.steps = 0;
        match self.deadline {
            Some(deadline) if std::time::Instant::now() > deadline => Err(TimedOut),
            _ => Ok(()),
        }
    }
}
const UNSET: usize = usize::MAX;

#[derive(Debug, Clone, PartialEq)]
enum ClassItem {
    Range(char, char),
    Digit(bool),
    Space(bool),
    Word(bool),
    Initial(bool),
    NameChar(bool),
    /// Catégorie ou bloc Unicode (`\p{…}`), éventuellement nié.
    Property(Property, bool),
}

#[derive(Debug, Clone, PartialEq)]
enum Property {
    Category(Box<str>),
    Block(u32, u32),
}

#[derive(Debug, Clone, PartialEq)]
struct Class {
    negated: bool,
    items: Vec<ClassItem>,
    subtract: Option<Box<Class>>,
}

fn is_punctuation(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_punctuation() && !is_symbol(c);
    }
    matches!(u32::from(c),
        0xA1 | 0xA7 | 0xAB | 0xB6 | 0xB7 | 0xBB | 0xBF | 0x37E | 0x387
        | 0x2010..=0x2027 | 0x2030..=0x205E | 0x2308..=0x230B | 0x2768..=0x2775
        | 0x3001..=0x3003 | 0x3008..=0x3011 | 0x3014..=0x301F | 0xFE10..=0xFE19
        | 0xFE30..=0xFE52 | 0xFF01..=0xFF03 | 0xFF05..=0xFF0A | 0xFF0C..=0xFF0F
        | 0xFF1A | 0xFF1B | 0xFF1F | 0xFF20 | 0xFF3B..=0xFF3D | 0xFF3F | 0xFF5B | 0xFF5D)
}

fn is_symbol(c: char) -> bool {
    if c.is_ascii() {
        return matches!(c, '$' | '+' | '<' | '=' | '>' | '^' | '`' | '|' | '~');
    }
    matches!(u32::from(c),
        0xA2..=0xA6 | 0xA8 | 0xA9 | 0xAC | 0xAE..=0xB1 | 0xB4 | 0xB8 | 0xD7 | 0xF7
        | 0x2044 | 0x2052 | 0x207A..=0x207C | 0x208A..=0x208C | 0x20A0..=0x20C0
        | 0x2100..=0x214F | 0x2190..=0x2307 | 0x230C..=0x23FF | 0x2400..=0x2767
        | 0x2794..=0x27BF | 0x2900..=0x2BFF | 0x1F000..=0x1FAFF)
}

fn is_mark(c: char) -> bool {
    matches!(u32::from(c),
        0x300..=0x36F | 0x483..=0x489 | 0x591..=0x5BD | 0x610..=0x61A | 0x64B..=0x65F
        | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

fn in_category(name: &str, c: char) -> bool {
    match name {
        "L" => c.is_alphabetic(),
        "Lu" => c.is_uppercase(),
        "Ll" => c.is_lowercase(),
        "Lt" | "Lm" | "Lo" => c.is_alphabetic() && !c.is_uppercase() && !c.is_lowercase(),
        "M" | "Mn" | "Mc" | "Me" => is_mark(c),
        "N" | "Nd" => c.is_numeric(),
        "Nl" | "No" => c.is_numeric() && !c.is_ascii_digit(),
        "P" | "Pc" | "Pd" | "Ps" | "Pe" | "Pi" | "Pf" | "Po" => is_punctuation(c),
        "Z" | "Zs" | "Zl" | "Zp" => c.is_whitespace() && !c.is_control(),
        "S" | "Sm" | "Sc" | "Sk" | "So" => is_symbol(c),
        "C" | "Cc" | "Cf" | "Co" | "Cn" => c.is_control(),
        _ => false,
    }
}

const CATEGORIES: [&str; 35] = [
    "L", "Lu", "Ll", "Lt", "Lm", "Lo", "M", "Mn", "Mc", "Me", "N", "Nd", "Nl", "No", "P", "Pc",
    "Pd", "Ps", "Pe", "Pi", "Pf", "Po", "Z", "Zs", "Zl", "Zp", "S", "Sm", "Sc", "Sk", "So", "C",
    "Cc", "Cf", "Co",
];

const BLOCKS: [(&str, u32, u32); 24] = [
    ("BasicLatin", 0x0, 0x7F),
    ("Latin-1Supplement", 0x80, 0xFF),
    ("LatinExtended-A", 0x100, 0x17F),
    ("LatinExtended-B", 0x180, 0x24F),
    ("IPAExtensions", 0x250, 0x2AF),
    ("CombiningDiacriticalMarks", 0x300, 0x36F),
    ("Greek", 0x370, 0x3FF),
    ("GreekandCoptic", 0x370, 0x3FF),
    ("Cyrillic", 0x400, 0x4FF),
    ("Armenian", 0x530, 0x58F),
    ("Hebrew", 0x590, 0x5FF),
    ("Arabic", 0x600, 0x6FF),
    ("Devanagari", 0x900, 0x97F),
    ("Thai", 0xE00, 0xE7F),
    ("LatinExtendedAdditional", 0x1E00, 0x1EFF),
    ("GeneralPunctuation", 0x2000, 0x206F),
    ("CurrencySymbols", 0x20A0, 0x20CF),
    ("Arrows", 0x2190, 0x21FF),
    ("MathematicalOperators", 0x2200, 0x22FF),
    ("CJKSymbolsandPunctuation", 0x3000, 0x303F),
    ("Hiragana", 0x3040, 0x309F),
    ("Katakana", 0x30A0, 0x30FF),
    ("CJKUnifiedIdeographs", 0x4E00, 0x9FFF),
    ("HangulSyllables", 0xAC00, 0xD7AF),
];

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == ':'
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | ':' | '-' | '.' | '\u{B7}') || is_mark(c)
}

impl ClassItem {
    fn matches(&self, c: char) -> bool {
        match self {
            ClassItem::Range(low, high) => *low <= c && c <= *high,
            ClassItem::Digit(negated) => c.is_numeric() != *negated,
            ClassItem::Space(negated) => matches!(c, ' ' | '\t' | '\n' | '\r') != *negated,
            ClassItem::Word(negated) => (c.is_alphanumeric() || c == '_') != *negated,
            ClassItem::Initial(negated) => is_name_start(c) != *negated,
            ClassItem::NameChar(negated) => is_name_char(c) != *negated,
            ClassItem::Property(Property::Category(name), negated) => in_category(name, c) != *negated,
            ClassItem::Property(Property::Block(low, high), negated) => {
                (*low <= u32::from(c) && u32::from(c) <= *high) != *negated
            }
        }
    }
}

impl Class {
    fn single(item: ClassItem) -> Self {
        Class { negated: false, items: vec![item], subtract: None }
    }

    fn matches(&self, c: char) -> bool {
        let found = self.items.iter().any(|item| item.matches(c)) != self.negated;
        found && !self.subtract.as_ref().is_some_and(|s| s.matches(c))
    }

    fn matches_folded(&self, c: char) -> bool {
        self.matches(c) || self.matches(lower(c)) || self.matches(upper(c))
    }
}

fn lower(c: char) -> char {
    let mut it = c.to_lowercase();
    match (it.next(), it.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

fn upper(c: char) -> char {
    let mut it = c.to_uppercase();
    match (it.next(), it.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

fn eq_folded(a: char, b: char) -> bool {
    a == b || lower(a) == lower(b) || upper(a) == upper(b)
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Empty,
    Char(char),
    Any,
    Class(Class),
    Start,
    End,
    Group(Box<Node>, Option<usize>),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat { node: Box<Node>, min: u32, max: Option<u32>, greedy: bool },
}

#[derive(Debug, Clone, Copy, Default)]
struct Flags {
    case_insensitive: bool,
    dot_all: bool,
    multi_line: bool,
    extended: bool,
    literal: bool,
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    flags: Flags,
    groups: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn alternation(&mut self) -> Result<Node, String> {
        let mut branches = vec![self.concatenation()?];
        while self.eat('|') {
            branches.push(self.concatenation()?);
        }
        Ok(if branches.len() == 1 { branches.pop().unwrap_or(Node::Empty) } else { Node::Alt(branches) })
    }

    fn concatenation(&mut self) -> Result<Node, String> {
        let mut items = Vec::new();
        loop {
            if self.flags.extended {
                while self.peek().is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r')) {
                    self.pos += 1;
                }
            }
            match self.peek() {
                None | Some('|') | Some(')') => break,
                Some(_) => items.push(self.piece()?),
            }
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.pop().unwrap_or(Node::Empty),
            _ => Node::Concat(items),
        })
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.pos;
        let mut value: u32 = 0;
        while let Some(d) = self.peek().and_then(|c| c.to_digit(10)) {
            value = value.checked_mul(10)?.checked_add(d)?;
            self.pos += 1;
        }
        (self.pos > start).then_some(value)
    }

    /// Atome suivi d'au plus un quantificateur (grammaire XML Schema), lui-même
    /// éventuellement suivi de `?` (quantificateur paresseux de XPath).
    fn piece(&mut self) -> Result<Node, String> {
        let mut atom = self.atom()?;
        let mut quantified = false;
        loop {
            let (min, max) = match self.peek() {
                Some('*') => (0, None),
                Some('+') => (1, None),
                Some('?') => (0, Some(1)),
                Some('{') => {
                    self.pos += 1;
                    let min = self.number().ok_or("quantificateur invalide")?;
                    let max = if self.eat(',') {
                        if self.peek() == Some('}') { None } else { Some(self.number().ok_or("quantificateur invalide")?) }
                    } else {
                        Some(min)
                    };
                    if self.peek() != Some('}') || max.is_some_and(|m| m < min) || min > 1000 || max.is_some_and(|m| m > 1000) {
                        return Err("quantificateur invalide".to_owned());
                    }
                    (min, max)
                }
                _ => break,
            };
            if quantified {
                return Err("quantificateurs successifs".to_owned());
            }
            quantified = true;
            self.pos += 1;
            let greedy = !self.eat('?');
            if matches!(atom, Node::Start | Node::End) {
                return Err("quantificateur appliqué à une ancre".to_owned());
            }
            atom = Node::Repeat { node: Box::new(atom), min, max, greedy };
        }
        Ok(atom)
    }

    fn atom(&mut self) -> Result<Node, String> {
        let Some(c) = self.next() else { return Ok(Node::Empty) };
        match c {
            '(' => {
                let capture = if self.peek() == Some('?') {
                    if self.chars.get(self.pos + 1) != Some(&':') {
                        return Err("groupe « (? » non pris en charge".to_owned());
                    }
                    self.pos += 2;
                    None
                } else {
                    self.groups += 1;
                    Some(self.groups)
                };
                self.depth += 1;
                if self.depth > MAX_GROUP_DEPTH {
                    return Err(format!("groupes imbriqués sur plus de {MAX_GROUP_DEPTH} niveaux"));
                }
                let inner = self.alternation()?;
                self.depth -= 1;
                if !self.eat(')') {
                    return Err("parenthèse non fermée".to_owned());
                }
                Ok(Node::Group(Box::new(inner), capture))
            }
            '[' => Ok(Node::Class(self.class()?)),
            '.' => Ok(Node::Any),
            '^' => Ok(Node::Start),
            '$' => Ok(Node::End),
            '\\' => match self.escape()? {
                Escaped::Char(c) => Ok(Node::Char(c)),
                Escaped::Item(item) => Ok(Node::Class(Class::single(item))),
            },
            '*' | '+' | '?' | '{' => Err(format!("quantificateur « {c} » sans opérande")),
            ')' => Err("parenthèse fermante inattendue".to_owned()),
            other => Ok(Node::Char(other)),
        }
    }

    fn escape(&mut self) -> Result<Escaped, String> {
        let Some(c) = self.next() else { return Err("séquence d'échappement incomplète".to_owned()) };
        Ok(match c {
            'n' => Escaped::Char('\n'),
            'r' => Escaped::Char('\r'),
            't' => Escaped::Char('\t'),
            'd' => Escaped::Item(ClassItem::Digit(false)),
            'D' => Escaped::Item(ClassItem::Digit(true)),
            's' => Escaped::Item(ClassItem::Space(false)),
            'S' => Escaped::Item(ClassItem::Space(true)),
            'w' => Escaped::Item(ClassItem::Word(false)),
            'W' => Escaped::Item(ClassItem::Word(true)),
            'i' => Escaped::Item(ClassItem::Initial(false)),
            'I' => Escaped::Item(ClassItem::Initial(true)),
            'c' => Escaped::Item(ClassItem::NameChar(false)),
            'C' => Escaped::Item(ClassItem::NameChar(true)),
            'p' | 'P' => {
                if !self.eat('{') {
                    return Err("« \\p » doit être suivi de « { »".to_owned());
                }
                let mut name = String::new();
                loop {
                    match self.next() {
                        Some('}') => break,
                        Some(ch) => name.push(ch),
                        None => return Err("« \\p{ » non fermé".to_owned()),
                    }
                }
                let property = if let Some(block) = name.strip_prefix("Is") {
                    let Some(&(_, low, high)) = BLOCKS.iter().find(|(n, _, _)| *n == block) else {
                        return Err(format!("bloc Unicode inconnu : {block}"));
                    };
                    Property::Block(low, high)
                } else if CATEGORIES.contains(&name.as_str()) {
                    Property::Category(name.into())
                } else {
                    return Err(format!("catégorie Unicode inconnue : {name}"));
                };
                Escaped::Item(ClassItem::Property(property, c == 'P'))
            }
            '0'..='9' => return Err("les références arrière ne sont pas prises en charge".to_owned()),
            other if other.is_alphanumeric() => return Err(format!("séquence d'échappement inconnue : \\{other}")),
            other => Escaped::Char(other),
        })
    }

    fn class(&mut self) -> Result<Class, String> {
        let negated = self.eat('^');
        let mut items = Vec::new();
        let mut subtract = None;
        let mut first = true;
        loop {
            let Some(c) = self.next() else { return Err("classe de caractères non fermée".to_owned()) };
            let low = match c {
                ']' if !first => break,
                '-' if self.peek() == Some('[') => {
                    self.pos += 1;
                    subtract = Some(Box::new(self.class()?));
                    if !self.eat(']') {
                        return Err("classe de caractères non fermée".to_owned());
                    }
                    break;
                }
                '\\' => match self.escape()? {
                    Escaped::Char(c) => c,
                    Escaped::Item(item) => {
                        items.push(item);
                        first = false;
                        continue;
                    }
                },
                other => other,
            };
            first = false;
            if self.peek() == Some('-')
                && self.chars.get(self.pos + 1).is_some_and(|&n| n != ']' && n != '[')
            {
                self.pos += 1;
                let high = match self.next() {
                    Some('\\') => match self.escape()? {
                        Escaped::Char(c) => c,
                        Escaped::Item(_) => return Err("intervalle de caractères invalide".to_owned()),
                    },
                    Some(c) => c,
                    None => return Err("classe de caractères non fermée".to_owned()),
                };
                if high < low {
                    return Err("intervalle de caractères inversé".to_owned());
                }
                items.push(ClassItem::Range(low, high));
            } else {
                items.push(ClassItem::Range(low, low));
            }
        }
        Ok(Class { negated, items, subtract })
    }
}

enum Escaped {
    Char(char),
    Item(ClassItem),
}

#[derive(Debug, Clone)]
enum Inst {
    Char(char),
    CharFolded(char),
    Any,
    AnyButNewline,
    Class(Class),
    ClassFolded(Class),
    Split(usize, usize),
    Jump(usize),
    Save(usize),
    Start,
    End,
    LineStart,
    LineEnd,
    Match,
}

impl Inst {
    #[inline]
    fn matches(&self, c: char) -> bool {
        match self {
            Inst::Char(x) => *x == c,
            Inst::CharFolded(x) => eq_folded(*x, c),
            Inst::Any => true,
            Inst::AnyButNewline => c != '\n' && c != '\r',
            Inst::Class(class) => class.matches(c),
            Inst::ClassFolded(class) => class.matches_folded(c),
            _ => false,
        }
    }
}

struct Compiler {
    program: Vec<Inst>,
    flags: Flags,
    work: usize,
}

impl Compiler {
    fn push(&mut self, inst: Inst) -> Result<usize, String> {
        if self.program.len() >= MAX_PROGRAM {
            return Err("expression régulière trop volumineuse".to_owned());
        }
        self.program.push(inst);
        Ok(self.program.len() - 1)
    }

    fn emit(&mut self, node: &Node) -> Result<(), String> {
        self.work += 1;
        if self.work > MAX_COMPILE_WORK {
            return Err("expression régulière trop volumineuse".to_owned());
        }
        match node {
            Node::Empty => {}
            Node::Char(c) => {
                let inst = if self.flags.case_insensitive { Inst::CharFolded(*c) } else { Inst::Char(*c) };
                self.push(inst)?;
            }
            Node::Any => {
                self.push(if self.flags.dot_all { Inst::Any } else { Inst::AnyButNewline })?;
            }
            Node::Class(class) => {
                let inst = if self.flags.case_insensitive {
                    Inst::ClassFolded(class.clone())
                } else {
                    Inst::Class(class.clone())
                };
                self.push(inst)?;
            }
            Node::Start => {
                self.push(if self.flags.multi_line { Inst::LineStart } else { Inst::Start })?;
            }
            Node::End => {
                self.push(if self.flags.multi_line { Inst::LineEnd } else { Inst::End })?;
            }
            Node::Group(inner, Some(index)) => {
                self.push(Inst::Save(2 * index))?;
                self.emit(inner)?;
                self.push(Inst::Save(2 * index + 1))?;
            }
            Node::Group(inner, None) => self.emit(inner)?,
            Node::Concat(items) => {
                for item in items {
                    self.emit(item)?;
                }
            }
            Node::Alt(branches) => {
                let mut jumps = Vec::new();
                for (i, branch) in branches.iter().enumerate() {
                    if i + 1 < branches.len() {
                        let split = self.push(Inst::Split(0, 0))?;
                        self.emit(branch)?;
                        jumps.push(self.push(Inst::Jump(0))?);
                        let next = self.program.len();
                        self.program[split] = Inst::Split(split + 1, next);
                    } else {
                        self.emit(branch)?;
                    }
                }
                let end = self.program.len();
                for jump in jumps {
                    self.program[jump] = Inst::Jump(end);
                }
            }
            Node::Repeat { node, min, max, greedy } => {
                for _ in 0..*min {
                    self.emit(node)?;
                }
                match max {
                    None => {
                        let split = self.push(Inst::Split(0, 0))?;
                        self.emit(node)?;
                        self.push(Inst::Jump(split))?;
                        let end = self.program.len();
                        self.program[split] =
                            if *greedy { Inst::Split(split + 1, end) } else { Inst::Split(end, split + 1) };
                    }
                    Some(max) => {
                        let mut splits = Vec::new();
                        for _ in *min..*max {
                            splits.push(self.push(Inst::Split(0, 0))?);
                            self.emit(node)?;
                        }
                        let end = self.program.len();
                        for split in splits {
                            self.program[split] =
                                if *greedy { Inst::Split(split + 1, end) } else { Inst::Split(end, split + 1) };
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// Ensemble creux d'adresses d'instructions.
struct Marks {
    dense: Vec<usize>,
    sparse: Vec<usize>,
}

impl Marks {
    fn new(size: usize) -> Self {
        Marks { dense: Vec::with_capacity(size), sparse: vec![0; size] }
    }

    fn clear(&mut self) {
        self.dense.clear();
    }

    #[inline]
    fn contains(&self, pc: usize) -> bool {
        let index = self.sparse[pc];
        index < self.dense.len() && self.dense[index] == pc
    }

    /// Insère `pc` ; renvoie faux s'il était déjà présent.
    #[inline]
    fn insert(&mut self, pc: usize) -> bool {
        if self.contains(pc) {
            return false;
        }
        self.sparse[pc] = self.dense.len();
        self.dense.push(pc);
        true
    }
}

struct Thread {
    pc: usize,
    captures: Vec<usize>,
}

struct Threads {
    marks: Marks,
    list: Vec<Thread>,
}

enum Job {
    Explore(usize),
    Restore(usize, usize),
}

/// Forme simplifiée d'un motif sans opérateur.
#[derive(Debug, Clone)]
struct Literal {
    text: String,
    at_start: bool,
    at_end: bool,
}

/// Expression régulière compilée.
#[derive(Debug, Clone)]
pub struct Regex {
    program: Vec<Inst>,
    slots: usize,
    literal: Option<Literal>,
    anchored: bool,
}

impl Regex {
    /// Compile `pattern` avec les drapeaux XPath `flags` (`i`, `s`, `m`, `x`, `q`).
    pub fn new(pattern: &str, flags: &str) -> Result<Regex, String> {
        let mut f = Flags::default();
        for c in flags.chars() {
            match c {
                'i' => f.case_insensitive = true,
                's' => f.dot_all = true,
                'm' => f.multi_line = true,
                'x' => f.extended = true,
                'q' => f.literal = true,
                other => return Err(format!("drapeau d'expression régulière inconnu : {other}")),
            }
        }
        let (node, groups) = if f.literal {
            (Node::Concat(pattern.chars().map(Node::Char).collect()), 0)
        } else {
            let mut parser = Parser { chars: pattern.chars().collect(), pos: 0, flags: f, groups: 0, depth: 0 };
            let node = parser.alternation()?;
            if parser.pos < parser.chars.len() {
                return Err("parenthèse fermante inattendue".to_owned());
            }
            (node, parser.groups)
        };
        let literal = if f.case_insensitive || f.multi_line { None } else { literal_of(&node) };
        let mut compiler = Compiler { program: Vec::new(), flags: f, work: 0 };
        compiler.push(Inst::Save(0))?;
        compiler.emit(&node)?;
        compiler.push(Inst::Save(1))?;
        compiler.push(Inst::Match)?;
        let anchored = matches!(compiler.program.get(1), Some(Inst::Start));
        Ok(Regex { program: compiler.program, slots: 2 * (groups + 1), literal, anchored })
    }

    /// Nombre de groupes capturants.
    pub fn group_count(&self) -> usize {
        self.slots / 2 - 1
    }

    #[inline]
    fn assertion(inst: &Inst, previous: Option<char>, current: Option<char>) -> bool {
        match inst {
            Inst::Start => previous.is_none(),
            Inst::End => current.is_none(),
            Inst::LineStart => previous.is_none() || previous == Some('\n'),
            Inst::LineEnd => current.is_none() || current == Some('\n'),
            _ => false,
        }
    }

    /// Ajoute à `marks` la fermeture de `pc` ; renvoie vrai si `Match` est atteint.
    fn close(
        &self,
        marks: &mut Marks,
        stack: &mut Vec<usize>,
        pc: usize,
        previous: Option<char>,
        current: Option<char>,
    ) -> bool {
        stack.push(pc);
        while let Some(pc) = stack.pop() {
            if !marks.insert(pc) {
                continue;
            }
            match &self.program[pc] {
                Inst::Jump(target) => stack.push(*target),
                Inst::Split(first, second) => {
                    stack.push(*second);
                    stack.push(*first);
                }
                Inst::Save(_) => stack.push(pc + 1),
                Inst::Match => {
                    stack.clear();
                    return true;
                }
                inst @ (Inst::Start | Inst::End | Inst::LineStart | Inst::LineEnd) => {
                    if Self::assertion(inst, previous, current) {
                        stack.push(pc + 1);
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// Vrai si le motif reconnaît une partie de `text`.
    pub fn is_match(&self, text: &str) -> bool {
        self.is_match_within(text, &mut Budget::unlimited()).unwrap_or(false)
    }

    /// Comme [`Regex::is_match`], en respectant une échéance.
    pub fn is_match_within(&self, text: &str, budget: &mut Budget) -> Result<bool, TimedOut> {
        if let Some(literal) = &self.literal {
            return Ok(match (literal.at_start, literal.at_end) {
                (false, false) => text.contains(literal.text.as_str()),
                (true, false) => text.starts_with(literal.text.as_str()),
                (false, true) => text.ends_with(literal.text.as_str()),
                (true, true) => text == literal.text,
            });
        }
        let size = self.program.len();
        let mut current_list = Marks::new(size);
        let mut next_list = Marks::new(size);
        let mut stack = Vec::new();
        let mut previous: Option<char> = None;
        let mut chars = text.chars();
        let mut current = chars.next();
        let mut at_start = true;
        loop {
            if (at_start || !self.anchored)
                && self.close(&mut current_list, &mut stack, 0, previous, current)
            {
                return Ok(true);
            }
            at_start = false;
            let Some(c) = current else { return Ok(false) };
            if current_list.dense.is_empty() && self.anchored {
                return Ok(false);
            }
            budget.spend(current_list.dense.len() + 1)?;
            let next = chars.next();
            next_list.clear();
            for i in 0..current_list.dense.len() {
                let pc = current_list.dense[i];
                if self.program[pc].matches(c)
                    && self.close(&mut next_list, &mut stack, pc + 1, Some(c), next)
                {
                    return Ok(true);
                }
            }
            std::mem::swap(&mut current_list, &mut next_list);
            previous = Some(c);
            current = next;
        }
    }

    fn add_thread(
        &self,
        threads: &mut Threads,
        jobs: &mut Vec<Job>,
        pc: usize,
        captures: &mut Vec<usize>,
        position: usize,
        previous: Option<char>,
        current: Option<char>,
    ) {
        jobs.push(Job::Explore(pc));
        while let Some(job) = jobs.pop() {
            let pc = match job {
                Job::Restore(slot, old) => {
                    captures[slot] = old;
                    continue;
                }
                Job::Explore(pc) => pc,
            };
            if !threads.marks.insert(pc) {
                continue;
            }
            match &self.program[pc] {
                Inst::Jump(target) => jobs.push(Job::Explore(*target)),
                Inst::Split(first, second) => {
                    jobs.push(Job::Explore(*second));
                    jobs.push(Job::Explore(*first));
                }
                Inst::Save(slot) => {
                    jobs.push(Job::Restore(*slot, captures[*slot]));
                    captures[*slot] = position;
                    jobs.push(Job::Explore(pc + 1));
                }
                inst @ (Inst::Start | Inst::End | Inst::LineStart | Inst::LineEnd) => {
                    if Self::assertion(inst, previous, current) {
                        jobs.push(Job::Explore(pc + 1));
                    }
                }
                _ => threads.list.push(Thread { pc, captures: captures.clone() }),
            }
        }
    }

    /// Première correspondance à partir de l'octet `start` : positions (en octets) du
    /// début et de la fin de chaque groupe, [`usize::MAX`] pour un groupe absent.
    fn find_at(&self, text: &str, start: usize, budget: &mut Budget) -> Result<Option<Vec<usize>>, TimedOut> {
        let size = self.program.len();
        let mut current_list = Threads { marks: Marks::new(size), list: Vec::new() };
        let mut next_list = Threads { marks: Marks::new(size), list: Vec::new() };
        let mut jobs = Vec::new();
        let mut matched: Option<Vec<usize>> = None;
        let mut position = start;
        let mut previous = text[..start].chars().next_back();
        loop {
            let current = text[position..].chars().next();
            if matched.is_none() && (position == 0 || !self.anchored) {
                let mut captures = vec![UNSET; self.slots];
                self.add_thread(&mut current_list, &mut jobs, 0, &mut captures, position, previous, current);
            }
            if current_list.list.is_empty() {
                if matched.is_some() || current.is_none() || self.anchored {
                    break;
                }
            }
            budget.spend(current_list.list.len() + 1)?;
            let next_position = position + current.map_or(0, char::len_utf8);
            let next = text[next_position..].chars().next();
            next_list.marks.clear();
            next_list.list.clear();
            for i in 0..current_list.list.len() {
                let pc = current_list.list[i].pc;
                if matches!(self.program[pc], Inst::Match) {
                    matched = Some(std::mem::take(&mut current_list.list[i].captures));
                    break;
                }
                if let Some(c) = current {
                    if self.program[pc].matches(c) {
                        let mut captures = std::mem::take(&mut current_list.list[i].captures);
                        self.add_thread(&mut next_list, &mut jobs, pc + 1, &mut captures, next_position, Some(c), next);
                    }
                }
            }
            std::mem::swap(&mut current_list, &mut next_list);
            let Some(c) = current else { break };
            previous = Some(c);
            position = next_position;
        }
        Ok(matched)
    }

    /// Remplace toutes les correspondances par `replacement` (`$N` désigne un groupe,
    /// `\$` et `\\` les caractères eux-mêmes). Un motif qui reconnaît la chaîne vide
    /// est une erreur, comme pour `fn:replace`.
    pub fn replace_all(&self, text: &str, replacement: &str, literal_replacement: bool) -> Result<String, String> {
        self.replace_all_within(text, replacement, literal_replacement, &mut Budget::unlimited())
            .unwrap_or_else(|_| Err("échéance dépassée".to_owned()))
    }

    /// Comme [`Regex::replace_all`], en respectant une échéance.
    pub fn replace_all_within(
        &self,
        text: &str,
        replacement: &str,
        literal_replacement: bool,
        budget: &mut Budget,
    ) -> Result<Result<String, String>, ReplaceStop> {
        if self.is_match("") {
            return Ok(Err("le motif reconnaît la chaîne vide".to_owned()));
        }
        let parts = if literal_replacement {
            vec![Part::Text(replacement.to_owned())]
        } else {
            match parse_replacement(replacement, self.group_count()) {
                Ok(parts) => parts,
                Err(message) => return Ok(Err(message)),
            }
        };
        // Le texte produit peut être bien plus long que le texte lu (chaque occurrence
        // devient le texte de remplacement) : sa taille est bornée par le budget.
        let max_output = budget.max_output;
        if text.len() > max_output {
            return Err(ReplaceStop::TooLarge);
        }
        let mut out = String::with_capacity(text.len());
        let push = |out: &mut String, piece: &str| -> Result<(), ReplaceStop> {
            if piece.len() > max_output - out.len().min(max_output) {
                return Err(ReplaceStop::TooLarge);
            }
            out.push_str(piece);
            Ok(())
        };
        let mut position = 0;
        while position <= text.len() {
            let Some(captures) = self.find_at(text, position, budget)? else { break };
            let (start, end) = (captures[0], captures[1]);
            if start == UNSET || end == UNSET || end <= start {
                break;
            }
            push(&mut out, &text[position..start])?;
            for part in &parts {
                match part {
                    Part::Text(t) => push(&mut out, t)?,
                    Part::Group(group) => {
                        let (s, e) = (captures[2 * group], captures[2 * group + 1]);
                        if s != UNSET && e != UNSET && s <= e {
                            push(&mut out, &text[s..e])?;
                        }
                    }
                }
            }
            position = end;
        }
        push(&mut out, &text[position.min(text.len())..])?;
        Ok(Ok(out))
    }
}

enum Part {
    Text(String),
    Group(usize),
}

fn parse_replacement(replacement: &str, groups: usize) -> Result<Vec<Part>, String> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut chars = replacement.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(e @ ('\\' | '$')) => text.push(e),
                _ => return Err("chaîne de remplacement invalide : « \\ » isolé".to_owned()),
            },
            '$' => {
                let Some(first) = chars.peek().and_then(|d| d.to_digit(10)) else {
                    return Err("chaîne de remplacement invalide : « $ » isolé".to_owned());
                };
                chars.next();
                let mut group = first as usize;
                // Les chiffres suivants prolongent le numéro tant qu'il désigne un groupe.
                while let Some(d) = chars.peek().and_then(|d| d.to_digit(10)) {
                    let extended = group * 10 + d as usize;
                    if extended > groups {
                        break;
                    }
                    group = extended;
                    chars.next();
                }
                if !text.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut text)));
                }
                if group <= groups {
                    parts.push(Part::Group(group));
                }
            }
            other => text.push(other),
        }
    }
    if !text.is_empty() {
        parts.push(Part::Text(text));
    }
    Ok(parts)
}

/// Reconnaît les motifs réduits à un texte, éventuellement ancré.
fn literal_of(node: &Node) -> Option<Literal> {
    let items: &[Node] = match node {
        Node::Concat(items) => items,
        Node::Empty => &[],
        single => std::slice::from_ref(single),
    };
    let mut literal = Literal { text: String::new(), at_start: false, at_end: false };
    for (i, item) in items.iter().enumerate() {
        match item {
            Node::Char(c) => literal.text.push(*c),
            Node::Start if i == 0 => literal.at_start = true,
            Node::End if i + 1 == items.len() => literal.at_end = true,
            _ => return None,
        }
    }
    Some(literal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(pattern: &str, flags: &str, text: &str) -> bool {
        Regex::new(pattern, flags).unwrap_or_else(|e| panic!("{pattern}: {e}")).is_match(text)
    }

    #[test]
    fn literals_and_anchors() {
        assert!(matches("abc", "", "xxabcxx"));
        assert!(!matches("^abc", "", "xxabc"));
        assert!(matches("^abc$", "", "abc"));
        assert!(matches("abc$", "", "xxabc"));
        assert!(matches("", "", "anything"));
        assert!(matches("ABC", "i", "xabcx"));
        assert!(matches("a.c", "", "abc"));
        assert!(!matches("a.c", "", "a\nc"));
        assert!(matches("a.c", "s", "a\nc"));
        assert!(matches("^b", "m", "a\nb"));
        assert!(!matches("^b", "", "a\nb"));
        assert!(matches("a+b", "q", "xa+bx"));
    }

    #[test]
    fn operators() {
        assert!(matches("^(a|b)*c$", "", "ababc"));
        assert!(!matches("^(a|b)*c$", "", "abadc"));
        assert!(matches("^a{2,3}$", "", "aaa"));
        assert!(!matches("^a{2,3}$", "", "aaaa"));
        assert!(matches("^a{2,}$", "", "aaaaaa"));
        assert!(matches("^[a-c]+[^a-c]$", "", "abcx"));
        assert!(matches("^\\d+\\s\\w+$", "", "42 abc"));
        assert!(matches("^[a-z-[aeiou]]+$", "", "bcd"));
        assert!(!matches("^[a-z-[aeiou]]+$", "", "bad"));
        assert!(matches("^\\p{Lu}\\p{Ll}+$", "", "Élan"));
        assert!(matches("^(a*)*$", "", "aaaa"));
        assert!(matches("^(?:ab)+$", "", "abab"));
        assert!(matches("a\\.b", "", "a.b"));
        assert!(!matches("a\\.b", "", "axb"));
        assert!(matches("^[\\-a]+$", "", "a-a"));
        assert!(matches("^[a-]+$", "", "a-a"));
        assert!(matches(" a  b ", "x", "ab"));
    }

    #[test]
    fn linear_time() {
        let text = "a".repeat(2000);
        assert!(!matches("^(a+)+$", "", &format!("{text}b")));
        assert!(matches("(x+x+)+y|a", "", &text));
    }

    #[test]
    fn invalid_patterns() {
        for pattern in ["(", ")", "a{2,1}", "[a", "*a", "\\1", "\\p{Foo}", "(?=a)"] {
            assert!(Regex::new(pattern, "").is_err(), "{pattern}");
        }
        assert!(Regex::new("a", "z").is_err());
    }

    #[test]
    fn replace() {
        let replace = |pattern: &str, text: &str, replacement: &str| {
            Regex::new(pattern, "").unwrap().replace_all(text, replacement, false)
        };
        assert_eq!(replace("b", "abcb", "Z").unwrap(), "aZcZ");
        assert_eq!(replace("a(.)", "abracadabra", "<$1>").unwrap(), "<b>r<c><d><b>ra");
        assert_eq!(replace("(a)|(b)", "abc", "[$1$2]").unwrap(), "[a][b]c");
        assert_eq!(replace("a+", "caaat", "\\$\\\\").unwrap(), "c$\\t");
        assert_eq!(replace("a*?b", "aab ab", "x").unwrap(), "x x");
        assert_eq!(replace("(ab)|(a)", "abab", "$2.").unwrap(), "..");
        assert!(replace("a*", "abc", "x").is_err());
        assert!(replace("a", "abc", "$").is_err());
        assert!(replace("a", "abc", "\\n").is_err());
        assert_eq!(replace("é", "été", "e").unwrap(), "ete");
        assert_eq!(replace("^a", "aaa", "b").unwrap(), "baa");
    }
}
