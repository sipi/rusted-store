//! Analyse syntaxique de SPARQL 1.2 (requêtes et mises à jour).
//!
//! Analyseur descendant récursif écrit d'après la grammaire de la spécification. Il
//! produit directement l'algèbre ([`crate::algebra`]) et vérifie les contraintes qui ne
//! relèvent pas de la grammaire : portée des variables (`BIND`, `AS`), variables non
//! groupées, étiquettes de nœuds anonymes partagées entre motifs de base, variables et
//! nœuds anonymes interdits dans les données.

use crate::algebra::*;
use crate::lexer::{ParseMemory, TOO_LARGE, Token, tokenize_within};
use rusted_io::SyntaxError;
use rusted_model::iri::{self, IriBase};
use rusted_model::vocab::{rdf, xsd};
use rusted_model::{Direction, Literal, NamedNode, Term};
use std::collections::{HashMap, HashSet};

type PResult<T> = Result<T, SyntaxError>;

/// Analyse une requête SPARQL. Les IRI relatives sont résolues par rapport à
/// `base_iri` (ou conservées telles quelles en l'absence de base).
///
/// Aucun texte ne peut épuiser la pile : l'imbrication des constructions est bornée
/// ([`MAX_NESTING`]) et un texte très imbriqué est analysé dans un fil d'exécution créé
/// pour lui. La mémoire, elle, n'est pas bornée : un texte d'origine non maîtrisée
/// s'analyse avec [`parse_query_within`].
pub fn parse_query(input: &str, base_iri: Option<&str>) -> Result<Query, SyntaxError> {
    parse_query_within(input, base_iri, None).map_err(QueryParseError::into_syntax_error)
}

/// Analyse une requête de mise à jour SPARQL (mémoire non bornée : voir
/// [`parse_update_within`]).
pub fn parse_update(input: &str, base_iri: Option<&str>) -> Result<Update, SyntaxError> {
    parse_update_within(input, base_iri, None).map_err(QueryParseError::into_syntax_error)
}

/// Comme [`parse_query`], sous un plafond de mémoire de `memory_limit` octets.
///
/// La mémoire que demande l'analyse n'est pas proportionnelle au texte : chaque unité
/// lexicale coûte bien plus que les quelques octets qui l'écrivent, et chaque nom
/// préfixé est développé — quelques centaines de kilooctets de texte peuvent demander
/// des gigaoctets. Sont comptés, par estimation, le texte, ses unités lexicales,
/// l'arbre produit et les IRI développées ; au-delà du plafond, l'analyse s'arrête
/// avec [`QueryParseError::MemoryLimit`].
pub fn parse_query_within(input: &str, base_iri: Option<&str>, memory_limit: Option<u64>) -> Result<Query, QueryParseError> {
    parse_within(input, base_iri, memory_limit, |parser| {
        let mut query = parser.query()?;
        parser.expect_eof()?;
        parser.measure(&mut query.complexity)?;
        Ok(query)
    })
}

/// Comme [`parse_update`], sous un plafond de mémoire (voir [`parse_query_within`]).
pub fn parse_update_within(
    input: &str,
    base_iri: Option<&str>,
    memory_limit: Option<u64>,
) -> Result<Update, QueryParseError> {
    parse_within(input, base_iri, memory_limit, |parser| {
        let mut update = parser.update()?;
        parser.expect_eof()?;
        parser.measure(&mut update.complexity)?;
        Ok(update)
    })
}

/// Échec d'une analyse sous plafond de mémoire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryParseError {
    /// Le texte n'est pas une requête valide.
    Syntax(SyntaxError),
    /// Le texte, ses unités lexicales et l'arbre qu'il décrit ne tiennent pas sous le
    /// plafond de mémoire.
    MemoryLimit,
}

impl QueryParseError {
    fn into_syntax_error(self) -> SyntaxError {
        match self {
            QueryParseError::Syntax(error) => error,
            QueryParseError::MemoryLimit => SyntaxError::new(1, 1, TOO_LARGE),
        }
    }
}

impl std::fmt::Display for QueryParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueryParseError::Syntax(error) => error.fmt(f),
            QueryParseError::MemoryLimit => f.write_str(TOO_LARGE),
        }
    }
}

impl std::error::Error for QueryParseError {}

fn parse_within<T: Send>(
    input: &str,
    base_iri: Option<&str>,
    memory_limit: Option<u64>,
    parse: impl FnOnce(&mut Parser<'_>) -> PResult<T> + Send,
) -> Result<T, QueryParseError> {
    let mut memory = ParseMemory::new(memory_limit);
    let tokens = match tokenize_within(input, &mut memory) {
        Ok(tokens) => tokens,
        Err(_) if memory.exceeded() => return Err(QueryParseError::MemoryLimit),
        Err(error) => return Err(QueryParseError::Syntax(error)),
    };
    let parser = Parser::new(input, tokens, memory, base_iri).map_err(QueryParseError::Syntax)?;
    match parser.run(parse) {
        // Le dépassement prime : l'erreur qu'il a provoquée n'est pas une faute de syntaxe.
        (_, true) => Err(QueryParseError::MemoryLimit),
        (Ok(value), false) => Ok(value),
        (Err(error), false) => Err(QueryParseError::Syntax(error)),
    }
}

// ----- mémoire des constructions qui ne sont pas écrites dans le texte ----------------
//
// Le compte par unité lexicale (voir `lexer::ParseMemory`) couvre ce que chaque unité
// produit une fois. Il ne couvre pas ce que la grammaire fait recopier ou engendrer :
// le sujet et le prédicat répétés pour chaque objet d'une liste (`<s> <p> 1, 2, 3`), le
// nom du graphe pour chaque quad, les deux triplets de chaque élément d'une collection,
// le triplet de chaque annotation, les variables projetées par chaque niveau de
// sous-requête, l'IRI de base retenue pour chaque opération. Sans compte, un sujet de
// 100 Ko suivi de vingt mille objets occuperait deux gigaoctets. Chacune de ces
// recopies est comptée pour sa taille réelle.

/// Coût estimé d'un triplet engendré sans unité lexicale propre (élément de
/// collection, triplet de réification), hors texte de ses termes.
const IMPLICIT_TRIPLE_BYTES: usize = 384;
/// Coût estimé d'un nœud de chemin recopié (un chemin est recopié pour chaque objet,
/// et chaque étape d'une séquence devient un triplet), hors texte de ses IRI.
const PATH_NODE_BYTES: usize = 384;
/// Coût estimé d'une variable dans une projection (nom retenu par l'arbre, emplacement
/// retenu par le plan), hors texte de son nom.
const PROJECTED_VARIABLE_BYTES: usize = 96;

/// Octets de texte d'un terme, composantes d'un terme-triplet comprises : ce que coûte
/// sa recopie, à sa partie fixe près.
fn term_bytes(term: &TermPattern) -> usize {
    match term {
        TermPattern::NamedNode(node) => node.as_str().len(),
        TermPattern::BlankNode(label) | TermPattern::Variable(label) => label.len(),
        TermPattern::Literal(literal) => {
            literal.value().len() + literal.language().map_or(0, str::len) + literal.datatype().len()
        }
        TermPattern::Triple(triple) => IMPLICIT_TRIPLE_BYTES + triple_bytes(triple),
    }
}

fn triple_bytes(triple: &TriplePattern) -> usize {
    term_bytes(&triple.subject) + term_bytes(&triple.predicate) + term_bytes(&triple.object)
}

/// Taille estimée d'un chemin de propriétés : ce que coûte sa recopie.
fn path_bytes(path: &PropertyPath) -> usize {
    PATH_NODE_BYTES
        + match path {
            PropertyPath::Link(predicate) => predicate.as_str().len(),
            PropertyPath::Inverse(inner)
            | PropertyPath::ZeroOrMore(inner)
            | PropertyPath::OneOrMore(inner)
            | PropertyPath::ZeroOrOne(inner) => path_bytes(inner),
            PropertyPath::Sequence(first, second) | PropertyPath::Alternative(first, second) => {
                path_bytes(first) + path_bytes(second)
            }
            PropertyPath::NegatedPropertySet { forward, backward } => {
                forward.iter().chain(backward).map(|iri| iri.as_str().len() + 32).sum()
            }
        }
}

/// Imbrication de crochets, parenthèses et accolades jusqu'à laquelle l'analyse se fait
/// sur la pile de l'appelant (elle en consomme environ 3 Kio par niveau).
const INLINE_NESTING: usize = 24;
/// Pile demandée pour l'analyse d'un texte plus imbriqué.
const DEEP_PARSER_STACK: usize = 1 << 20;
/// Poids, en motifs, d'une opération qui lit un document externe (`SERVICE`, `LOAD`) :
/// de quoi réserver la pile que demande l'analyse d'un document très imbriqué, et
/// faire exécuter l'opération dans un fil dédié.
const EXTERNAL_DOCUMENT_ELEMENTS: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// Motif : les nœuds anonymes sont des variables internes, les chemins sont admis.
    Pattern,
    /// Gabarit `CONSTRUCT` ou `INSERT`.
    Template,
    /// `INSERT DATA` : pas de variable.
    InsertData,
    /// `DELETE DATA` : ni variable ni nœud anonyme.
    DeleteData,
    /// Gabarit `DELETE` et `DELETE WHERE` : pas de nœud anonyme.
    DeleteTemplate,
}

enum Verb {
    Simple(TermPattern),
    Path(PropertyPath),
}

#[derive(Default)]
struct Modifiers {
    group: Option<Vec<(Var, Option<Expression>)>>,
    having: Vec<Expression>,
    order_by: Vec<OrderExpression>,
    offset: usize,
    limit: Option<usize>,
}

/// Groupe en cours d'analyse.
struct OpenGroup<'p> {
    /// Motif construit jusqu'ici.
    pattern: &'p mut GraphPattern,
    /// Hauteur de ce motif.
    height: usize,
    /// Variables en portée, relevées à partir du premier `BIND`.
    scope: Option<VarList>,
}

type DataBlock = (Vec<Var>, Vec<Vec<Option<Term>>>);
type SelectItems = Option<Vec<(Var, Option<Expression>)>>;

struct Parser<'a> {
    input: &'a str,
    tokens: Vec<(Token, usize)>,
    /// Mémoire prise par l'analyse (texte, unités lexicales, IRI développées).
    memory: ParseMemory,
    pos: usize,
    base: Option<IriBase>,
    prefixes: HashMap<String, String>,
    counter: usize,
    mode: Mode,
    /// Étiquettes de nœuds anonymes des motifs de base déjà terminés.
    closed_labels: HashSet<String>,
    /// Étiquettes des motifs de base en cours (un par groupe ouvert).
    open_labels: Vec<HashSet<String>>,
    /// Contextes d'agrégation : `Some` là où les agrégats sont admis.
    aggregates: Vec<Option<Vec<(Var, Aggregate)>>>,
    /// Étiquettes utilisées par les `INSERT DATA` des opérations précédentes, et par
    /// l'opération en cours.
    previous_data_labels: HashSet<String>,
    current_data_labels: HashSet<String>,
    /// Imbrication courante des constructions récursives.
    depth: usize,
    /// Plus grand niveau atteint par l'arbre construit (depuis la dernière mesure).
    peak: usize,
    /// Nombre de motifs rencontrés.
    elements: usize,
    /// Imbrication courante des termes-triplets.
    triple_depth: usize,
}

/// Combine des opérandes par une opération associative en un arbre équilibré, sans
/// changer leur ordre : la hauteur de l'arbre croît comme le logarithme de leur nombre
/// au lieu de croître comme ce nombre.
fn balanced<T>(mut items: Vec<T>, combine: impl Fn(T, T) -> T) -> Option<T> {
    while items.len() > 1 {
        let mut next = Vec::with_capacity(items.len().div_ceil(2));
        let mut pairs = items.into_iter();
        while let Some(left) = pairs.next() {
            next.push(match pairs.next() {
                Some(right) => combine(left, right),
                None => left,
            });
        }
        items = next;
    }
    items.pop()
}

/// Hauteur de l'arbre équilibré de `count` opérandes.
fn balanced_height(count: usize) -> usize {
    if count <= 1 { 0 } else { (usize::BITS - (count - 1).leading_zeros()) as usize }
}

fn and_all(expressions: Vec<Expression>) -> Option<Expression> {
    balanced(expressions, |a, b| Expression::And(Box::new(a), Box::new(b)))
}

fn join(left: GraphPattern, right: GraphPattern) -> GraphPattern {
    match (left, right) {
        (GraphPattern::Unit, right) => right,
        (left, GraphPattern::Unit) => left,
        (left, right) => GraphPattern::Join(Box::new(left), Box::new(right)),
    }
}

fn builtin(name: &str) -> Option<(Function, usize, usize)> {
    use Function::*;
    Some(match name {
        "STR" => (Str, 1, 1),
        "LANG" => (Lang, 1, 1),
        "LANGMATCHES" => (LangMatches, 2, 2),
        "LANGDIR" => (LangDir, 1, 1),
        "DATATYPE" => (Datatype, 1, 1),
        "IRI" | "URI" => (Iri, 1, 1),
        "BNODE" => (BNode, 0, 1),
        "RAND" => (Rand, 0, 0),
        "ABS" => (Abs, 1, 1),
        "CEIL" => (Ceil, 1, 1),
        "FLOOR" => (Floor, 1, 1),
        "ROUND" => (Round, 1, 1),
        "CONCAT" => (Concat, 0, usize::MAX),
        "SUBSTR" => (SubStr, 2, 3),
        "STRLEN" => (StrLen, 1, 1),
        "REPLACE" => (Replace, 3, 4),
        "UCASE" => (UCase, 1, 1),
        "LCASE" => (LCase, 1, 1),
        "ENCODE_FOR_URI" => (EncodeForUri, 1, 1),
        "CONTAINS" => (Contains, 2, 2),
        "STRSTARTS" => (StrStarts, 2, 2),
        "STRENDS" => (StrEnds, 2, 2),
        "STRBEFORE" => (StrBefore, 2, 2),
        "STRAFTER" => (StrAfter, 2, 2),
        "YEAR" => (Year, 1, 1),
        "MONTH" => (Month, 1, 1),
        "DAY" => (Day, 1, 1),
        "HOURS" => (Hours, 1, 1),
        "MINUTES" => (Minutes, 1, 1),
        "SECONDS" => (Seconds, 1, 1),
        "TIMEZONE" => (Timezone, 1, 1),
        "TZ" => (Tz, 1, 1),
        "NOW" => (Now, 0, 0),
        "UUID" => (Uuid, 0, 0),
        "STRUUID" => (StrUuid, 0, 0),
        "MD5" => (Md5, 1, 1),
        "SHA1" => (Sha1, 1, 1),
        "SHA256" => (Sha256, 1, 1),
        "SHA384" => (Sha384, 1, 1),
        "SHA512" => (Sha512, 1, 1),
        "STRLANG" => (StrLang, 2, 2),
        "STRLANGDIR" => (StrLangDir, 3, 3),
        "STRDT" => (StrDt, 2, 2),
        "SAMETERM" => (SameTerm, 2, 2),
        "ISIRI" | "ISURI" => (IsIri, 1, 1),
        "ISBLANK" => (IsBlank, 1, 1),
        "ISLITERAL" => (IsLiteral, 1, 1),
        "ISNUMERIC" => (IsNumeric, 1, 1),
        "HASLANG" => (HasLang, 1, 1),
        "HASLANGDIR" => (HasLangDir, 1, 1),
        "REGEX" => (Regex, 2, 3),
        "ISTRIPLE" => (IsTriple, 1, 1),
        "TRIPLE" => (Triple, 3, 3),
        "SUBJECT" => (Subject, 1, 1),
        "PREDICATE" => (Predicate, 1, 1),
        "OBJECT" => (Object, 1, 1),
        _ => return None,
    })
}

fn aggregate_function(name: &str) -> Option<AggregateFunction> {
    Some(match name {
        "COUNT" => AggregateFunction::Count,
        "SUM" => AggregateFunction::Sum,
        "MIN" => AggregateFunction::Min,
        "MAX" => AggregateFunction::Max,
        "AVG" => AggregateFunction::Avg,
        "SAMPLE" => AggregateFunction::Sample,
        "GROUP_CONCAT" => AggregateFunction::GroupConcat { separator: " ".to_owned() },
        _ => return None,
    })
}

impl<'a> Parser<'a> {
    fn new(
        input: &'a str,
        tokens: Vec<(Token, usize)>,
        memory: ParseMemory,
        base_iri: Option<&str>,
    ) -> PResult<Self> {
        let base = match base_iri {
            Some(base) => Some(
                IriBase::parse(base)
                    .map_err(|e| SyntaxError::new(1, 1, format!("IRI de base invalide : {e}")))?,
            ),
            None => None,
        };
        Ok(Self {
            input,
            tokens,
            memory,
            pos: 0,
            base,
            prefixes: HashMap::new(),
            counter: 0,
            mode: Mode::Pattern,
            closed_labels: HashSet::new(),
            open_labels: Vec::new(),
            aggregates: Vec::new(),
            previous_data_labels: HashSet::new(),
            current_data_labels: HashSet::new(),
            depth: 0,
            peak: 0,
            elements: 0,
            triple_depth: 0,
        })
    }

    /// Plus grande imbrication de crochets, parenthèses et accolades du texte : un
    /// majorant de la récursion de l'analyse, calculé sur les unités lexicales (les
    /// chaînes et les commentaires n'y comptent donc pas).
    fn bracket_depth(&self) -> usize {
        let (mut depth, mut deepest) = (0usize, 0usize);
        for (token, _) in &self.tokens {
            match token {
                Token::Punct("{" | "(" | "[" | "<<" | "<<(" | "{|") => {
                    depth += 1;
                    deepest = deepest.max(depth);
                }
                Token::Punct("}" | ")" | "]" | ">>" | ")>>" | "|}") => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        deepest
    }

    /// Exécute l'analyse : sur place pour un texte peu imbriqué, sinon dans un fil
    /// d'exécution doté d'une pile suffisante. Rend aussi l'indicateur de dépassement
    /// du plafond de mémoire.
    fn run<T: Send>(mut self, parse: impl FnOnce(&mut Self) -> PResult<T> + Send) -> (PResult<T>, bool) {
        if self.bracket_depth() <= INLINE_NESTING {
            let result = parse(&mut self);
            return (result, self.memory.exceeded());
        }
        match crate::exec::with_stack(DEEP_PARSER_STACK, || {
            let result = parse(&mut self);
            let exceeded = self.memory.exceeded();
            // L'analyseur est libéré ici, sur la grande pile.
            drop(self);
            (result, exceeded)
        }) {
            Ok(outcome) => outcome,
            Err(error) => (Err(SyntaxError::new(1, 1, error.to_string())), false),
        }
    }

    /// Compte `bytes` octets dans la mémoire de l'analyse.
    fn charge(&mut self, bytes: usize) -> PResult<()> {
        if self.memory.charge(bytes) { Ok(()) } else { self.error(TOO_LARGE) }
    }

    // ----- limites -------------------------------------------------------------------
    //
    // L'analyse, la planification et l'évaluation sont récursives. Pour qu'aucun texte
    // ne puisse épuiser la pile, l'analyseur borne l'imbrication des constructions
    // (`MAX_NESTING`), la hauteur de l'arbre produit, chaînes d'opérateurs comprises
    // (`MAX_HEIGHT`), et le nombre de motifs (`MAX_ELEMENTS`). `depth` suit
    // l'imbrication ; `peak` le niveau le plus profond de l'arbre construit.

    /// Analyse une construction imbriquée dans la construction courante.
    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> PResult<T>) -> PResult<T> {
        if self.depth >= MAX_NESTING {
            return self.error(format!("constructions imbriquées sur plus de {MAX_NESTING} niveaux"));
        }
        self.depth += 1;
        self.peak = self.peak.max(self.depth);
        let value = parse(self);
        self.depth -= 1;
        value
    }

    /// Analyse un opérande et rend la hauteur de l'arbre qu'il a produit.
    fn measured<T>(&mut self, parse: impl FnOnce(&mut Self) -> PResult<T>) -> PResult<(T, usize)> {
        let outer = std::mem::replace(&mut self.peak, self.depth);
        let value = parse(self);
        let height = self.peak - self.depth;
        self.peak = self.peak.max(outer);
        Ok((value?, height))
    }

    /// Déclare qu'un arbre de hauteur `height` vient d'être construit au niveau
    /// courant.
    fn grow(&mut self, height: usize) -> PResult<()> {
        let level = self.depth + height;
        if level > MAX_HEIGHT {
            return self.error(format!("requête trop profonde : plus de {MAX_HEIGHT} opérations enchaînées"));
        }
        self.peak = self.peak.max(level);
        Ok(())
    }

    /// Compte des motifs.
    fn count_elements(&mut self, count: usize) -> PResult<()> {
        self.elements += count;
        if self.elements > MAX_ELEMENTS {
            return self.error(format!("requête trop complexe : plus de {MAX_ELEMENTS} motifs"));
        }
        Ok(())
    }

    /// Taille de ce qui a été analysé depuis le dernier appel.
    fn take_complexity(&mut self) -> Complexity {
        let complexity = Complexity { height: self.peak as u32, elements: self.elements as u32, bytes: 0 };
        self.peak = 0;
        self.elements = 0;
        complexity
    }

    /// Arrête le compte de la mémoire que coûte la requête analysée. À ce que
    /// l'analyse a compté s'ajoute la pile du fil d'exécution dédié que son évaluation
    /// demandera, le cas échéant : une requête de cent mille motifs s'évalue par
    /// autant d'appels emboîtés, soit plus de cent mégaoctets de pile.
    fn measure(&mut self, complexity: &mut Complexity) -> PResult<()> {
        let stack = complexity.stack_bytes();
        if stack > crate::exec::INLINE_STACK {
            self.charge(stack)?;
        }
        complexity.bytes = self.memory.used();
        Ok(())
    }

    // ----- unités lexicales ------------------------------------------------------

    fn peek(&self) -> &Token {
        &self.tokens[self.pos].0
    }

    fn peek_at(&self, ahead: usize) -> &Token {
        &self.tokens[(self.pos + ahead).min(self.tokens.len() - 1)].0
    }

    fn offset(&self) -> usize {
        self.tokens[self.pos].1
    }

    fn advance(&mut self) -> Token {
        let token = self.tokens[self.pos].0.clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        token
    }

    fn error<T>(&self, message: impl Into<String>) -> PResult<T> {
        Err(SyntaxError::at(self.input, self.offset(), message))
    }

    fn unexpected<T>(&self, expected: &str) -> PResult<T> {
        let found = match self.peek() {
            Token::Eof => "la fin de la requête".to_owned(),
            Token::Punct(p) => format!("« {p} »"),
            Token::Word(w) => format!("« {w} »"),
            Token::Var(v) => format!("« ?{v} »"),
            Token::Iri(i) => format!("« <{i}> »"),
            Token::PrefixedName(p, l) => format!("« {p}:{l} »"),
            Token::BlankNodeLabel(l) => format!("« _:{l} »"),
            Token::LangDir(l) => format!("« @{l} »"),
            Token::Integer(n) | Token::Decimal(n) | Token::Double(n) => format!("« {n} »"),
            Token::String(_) => "une chaîne".to_owned(),
        };
        self.error(format!("{expected} attendu, {found} trouvé"))
    }

    fn is_punct(&self, punct: &str) -> bool {
        matches!(self.peek(), Token::Punct(p) if *p == punct)
    }

    fn eat_punct(&mut self, punct: &str) -> bool {
        let found = self.is_punct(punct);
        if found {
            self.advance();
        }
        found
    }

    fn expect_punct(&mut self, punct: &str) -> PResult<()> {
        if self.eat_punct(punct) { Ok(()) } else { self.unexpected(&format!("« {punct} »")) }
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(), Token::Word(w) if w.eq_ignore_ascii_case(word))
    }

    fn is_word_at(&self, ahead: usize, word: &str) -> bool {
        matches!(self.peek_at(ahead), Token::Word(w) if w.eq_ignore_ascii_case(word))
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.is_word(word);
        if found {
            self.advance();
        }
        found
    }

    fn expect_word(&mut self, word: &str) -> PResult<()> {
        if self.eat_word(word) { Ok(()) } else { self.unexpected(&format!("« {word} »")) }
    }

    fn expect_eof(&self) -> PResult<()> {
        if matches!(self.peek(), Token::Eof) { Ok(()) } else { self.unexpected("fin de la requête") }
    }

    fn fresh_variable(&mut self, kind: &str) -> Var {
        self.counter += 1;
        format!("#{kind}{}", self.counter)
    }

    // ----- prologue et IRI ---------------------------------------------------------

    fn prologue(&mut self) -> PResult<()> {
        loop {
            if self.eat_word("BASE") {
                let Token::Iri(reference) = self.advance() else {
                    self.pos -= 1;
                    return self.unexpected("IRI");
                };
                let resolved = self.resolve(&reference)?;
                self.charge(resolved.len())?;
                match IriBase::parse(resolved) {
                    Ok(base) => self.base = Some(base),
                    Err(e) => return self.error(format!("IRI de base invalide : {e}")),
                }
            } else if self.eat_word("PREFIX") {
                let Token::PrefixedName(prefix, local) = self.advance() else {
                    self.pos -= 1;
                    return self.unexpected("préfixe");
                };
                if !local.is_empty() {
                    self.pos -= 1;
                    return self.error("déclaration de préfixe invalide");
                }
                let Token::Iri(reference) = self.advance() else {
                    self.pos -= 1;
                    return self.unexpected("IRI");
                };
                let resolved = self.resolve(&reference)?;
                self.charge(resolved.len())?;
                self.prefixes.insert(prefix, resolved);
            } else if self.eat_word("VERSION") {
                let source = &self.input[self.offset()..];
                if source.starts_with("\"\"\"") || source.starts_with("'''") {
                    return self.error("la version doit être une chaîne courte");
                }
                let Token::String(_) = self.advance() else {
                    self.pos -= 1;
                    return self.unexpected("chaîne de version");
                };
            } else {
                return Ok(());
            }
        }
    }

    fn resolve(&self, reference: &str) -> PResult<String> {
        match iri::resolve(self.base.as_ref(), reference) {
            Ok(resolved) => Ok(resolved),
            Err(_) if self.base.is_none() && !iri::is_absolute(reference) => Ok(reference.to_owned()),
            Err(e) => self.error(format!("IRI invalide <{reference}> : {e}")),
        }
    }

    fn is_iri(&self) -> bool {
        matches!(self.peek(), Token::Iri(_) | Token::PrefixedName(..))
    }

    fn iri(&mut self) -> PResult<NamedNode> {
        match self.peek().clone() {
            // Une IRI développée peut être bien plus longue que le texte qui l'écrit
            // (base ou préfixe longs) : sa taille réelle est comptée.
            Token::Iri(reference) => {
                let resolved = self.resolve(&reference)?;
                self.charge(resolved.len())?;
                self.advance();
                Ok(NamedNode::new_unchecked(resolved))
            }
            Token::PrefixedName(prefix, local) => {
                let Some(namespace) = self.prefixes.get(&prefix) else {
                    return self.error(format!("préfixe « {prefix}: » non déclaré"));
                };
                let length = namespace.len() + local.len();
                self.charge(length)?;
                let Some(namespace) = self.prefixes.get(&prefix) else { return self.unexpected("IRI") };
                let node = NamedNode::new_unchecked(format!("{namespace}{local}"));
                self.advance();
                Ok(node)
            }
            _ => self.unexpected("IRI"),
        }
    }

    fn variable(&mut self) -> PResult<Var> {
        match self.peek().clone() {
            Token::Var(name) => {
                if matches!(self.mode, Mode::InsertData | Mode::DeleteData) {
                    return self.error("variable interdite dans des données");
                }
                self.advance();
                Ok(name)
            }
            _ => self.unexpected("variable"),
        }
    }

    // ----- requêtes ------------------------------------------------------------------

    fn query(&mut self) -> PResult<Query> {
        self.prologue()?;
        let base_iri = self.base.as_ref().map(|b| b.as_str().to_owned());
        self.aggregates.push(Some(Vec::new()));
        let mut dataset = QueryDataset::default();
        let (form, select) = if self.is_word("SELECT") {
            let (distinct, reduced, items) = self.select_clause()?;
            self.dataset_clauses(&mut dataset)?;
            let pattern = self.where_clause()?;
            let modifiers = self.solution_modifiers()?;
            let values = self.values_clause()?;
            let mut select = self.build_select(items, pattern, modifiers, values, false)?;
            select.distinct = distinct;
            select.reduced = reduced;
            (QueryForm::Select, select)
        } else if self.eat_word("CONSTRUCT") {
            let (template, pattern) = if self.is_punct("{") {
                let template = self.construct_template()?;
                self.dataset_clauses(&mut dataset)?;
                (template, self.where_clause()?)
            } else {
                self.dataset_clauses(&mut dataset)?;
                self.expect_word("WHERE")?;
                let template = self.construct_template()?;
                self.count_elements(template.len())?;
                // Le gabarit est recopié pour servir de motif.
                self.charge(template.iter().map(|t| IMPLICIT_TRIPLE_BYTES + triple_bytes(t)).sum())?;
                let elements =
                    template.iter().map(|t| PatternElement::Triple(blank_nodes_to_variables(t))).collect();
                (template, GraphPattern::Bgp(elements))
            };
            let modifiers = self.solution_modifiers()?;
            let values = self.values_clause()?;
            (QueryForm::Construct(template), self.build_select(None, pattern, modifiers, values, true)?)
        } else if self.eat_word("DESCRIBE") {
            let mut resources = Vec::new();
            if !self.eat_punct("*") {
                loop {
                    if matches!(self.peek(), Token::Var(_)) {
                        resources.push(TermPattern::Variable(self.variable()?));
                    } else if self.is_iri() {
                        resources.push(TermPattern::NamedNode(self.iri()?));
                    } else if resources.is_empty() {
                        return self.unexpected("variable ou IRI");
                    } else {
                        break;
                    }
                }
            }
            self.dataset_clauses(&mut dataset)?;
            let pattern = if self.is_word("WHERE") || self.is_punct("{") {
                self.where_clause()?
            } else {
                GraphPattern::Unit
            };
            let modifiers = self.solution_modifiers()?;
            let values = self.values_clause()?;
            let select = self.build_select(None, pattern, modifiers, values, true)?;
            if resources.is_empty() {
                resources = select.projection.iter().cloned().map(TermPattern::Variable).collect();
            }
            (QueryForm::Describe(resources), select)
        } else if self.eat_word("ASK") {
            self.dataset_clauses(&mut dataset)?;
            let pattern = self.where_clause()?;
            let modifiers = self.solution_modifiers()?;
            let values = self.values_clause()?;
            (QueryForm::Ask, self.build_select(None, pattern, modifiers, values, true)?)
        } else {
            return self.unexpected("SELECT, CONSTRUCT, DESCRIBE ou ASK");
        };
        let dataset = (!dataset.default.is_empty() || !dataset.named.is_empty()).then_some(dataset);
        let complexity = self.take_complexity();
        Ok(Query { form, select, dataset, base_iri, complexity })
    }

    fn dataset_clauses(&mut self, dataset: &mut QueryDataset) -> PResult<()> {
        while self.eat_word("FROM") {
            if self.eat_word("NAMED") {
                dataset.named.push(self.iri()?);
            } else {
                dataset.default.push(self.iri()?);
            }
        }
        Ok(())
    }

    fn where_clause(&mut self) -> PResult<GraphPattern> {
        self.eat_word("WHERE");
        self.group_graph_pattern()
    }

    fn select_clause(&mut self) -> PResult<(bool, bool, SelectItems)> {
        self.expect_word("SELECT")?;
        let distinct = self.eat_word("DISTINCT");
        let reduced = !distinct && self.eat_word("REDUCED");
        if self.eat_punct("*") {
            return Ok((distinct, reduced, None));
        }
        let mut items = Vec::new();
        loop {
            if matches!(self.peek(), Token::Var(_)) {
                items.push((self.variable()?, None));
            } else if self.eat_punct("(") {
                let expression = self.expression()?;
                self.expect_word("AS")?;
                let variable = self.variable()?;
                self.expect_punct(")")?;
                items.push((variable, Some(expression)));
            } else if items.is_empty() {
                return self.unexpected("variable, expression ou « * »");
            } else {
                return Ok((distinct, reduced, Some(items)));
            }
        }
    }

    fn sub_select(&mut self) -> PResult<Select> {
        self.aggregates.push(Some(Vec::new()));
        let (distinct, reduced, items) = self.select_clause()?;
        let pattern = self.where_clause()?;
        let modifiers = self.solution_modifiers()?;
        let values = self.values_clause()?;
        let mut select = self.build_select(items, pattern, modifiers, values, false)?;
        select.distinct = distinct;
        select.reduced = reduced;
        Ok(select)
    }

    fn solution_modifiers(&mut self) -> PResult<Modifiers> {
        let mut modifiers = Modifiers::default();
        if self.is_word("GROUP") {
            self.advance();
            self.expect_word("BY")?;
            let mut keys = Vec::new();
            self.aggregates.push(None);
            loop {
                if matches!(self.peek(), Token::Var(_)) {
                    keys.push((self.variable()?, None));
                } else if self.eat_punct("(") {
                    let expression = self.expression()?;
                    let variable =
                        if self.eat_word("AS") { self.variable()? } else { self.fresh_variable("key") };
                    self.expect_punct(")")?;
                    keys.push((variable, Some(expression)));
                } else if self.is_iri() || self.is_call_start() {
                    let expression = self.primary_expression()?;
                    keys.push((self.fresh_variable("key"), Some(expression)));
                } else if keys.is_empty() {
                    return self.unexpected("critère de regroupement");
                } else {
                    break;
                }
            }
            self.aggregates.pop();
            modifiers.group = Some(keys);
        }
        if self.eat_word("HAVING") {
            loop {
                modifiers.having.push(self.constraint()?);
                if !(self.is_punct("(") || self.is_iri() || self.is_call_start()) {
                    break;
                }
            }
        }
        if self.is_word("ORDER") {
            self.advance();
            self.expect_word("BY")?;
            loop {
                if self.is_word("ASC") || self.is_word("DESC") {
                    let descending = self.is_word("DESC");
                    self.advance();
                    if !self.is_punct("(") {
                        return self.unexpected("« ( »");
                    }
                    let expression = self.primary_expression()?;
                    modifiers.order_by.push(OrderExpression { expression, descending });
                } else if matches!(self.peek(), Token::Var(_)) {
                    let expression = Expression::Variable(self.variable()?);
                    modifiers.order_by.push(OrderExpression { expression, descending: false });
                } else if self.is_punct("(") || self.is_iri() || self.is_call_start() {
                    let expression = self.constraint()?;
                    modifiers.order_by.push(OrderExpression { expression, descending: false });
                } else if modifiers.order_by.is_empty() {
                    return self.unexpected("critère de tri");
                } else {
                    break;
                }
            }
        }
        let mut seen_limit = false;
        let mut seen_offset = false;
        loop {
            if !seen_limit && self.eat_word("LIMIT") {
                modifiers.limit = Some(self.unsigned_integer()?);
                seen_limit = true;
            } else if !seen_offset && self.eat_word("OFFSET") {
                modifiers.offset = self.unsigned_integer()?;
                seen_offset = true;
            } else {
                break;
            }
        }
        Ok(modifiers)
    }

    fn unsigned_integer(&mut self) -> PResult<usize> {
        match self.peek().clone() {
            Token::Integer(text) => match text.parse() {
                Ok(value) => {
                    self.advance();
                    Ok(value)
                }
                Err(_) => self.error("entier trop grand"),
            },
            _ => self.unexpected("entier"),
        }
    }

    fn values_clause(&mut self) -> PResult<Option<DataBlock>> {
        if self.eat_word("VALUES") { Ok(Some(self.data_block()?)) } else { Ok(None) }
    }

    /// Assemble une requête `SELECT` et vérifie les règles de portée. Consomme le
    /// contexte d'agrégation ouvert par l'appelant.
    fn build_select(
        &mut self,
        items: SelectItems,
        pattern: GraphPattern,
        modifiers: Modifiers,
        values: Option<DataBlock>,
        project_all: bool,
    ) -> PResult<Select> {
        let aggregates = self.aggregates.pop().flatten().unwrap_or_default();
        let grouped = modifiers.group.is_some() || !aggregates.is_empty();
        let mut scope = VarList::new();
        let mut select = Select::new(GraphPattern::Unit);
        if grouped {
            let keys = modifiers.group.unwrap_or_default();
            for (variable, expression) in &keys {
                if expression.is_some() && scope.contains(variable) {
                    return self.error(format!("variable ?{variable} définie deux fois dans GROUP BY"));
                }
                scope.push(variable);
            }
            self.count_elements(keys.len() + aggregates.len())?;
            select.group = Some(Group { keys, aggregates });
        } else {
            pattern.collect_in_scope(&mut scope);
        }
        select.pattern = pattern;
        if let Some((variables, _)) = &values {
            scope.extend(variables);
        }
        select.values = values;
        self.grow(balanced_height(modifiers.having.len()) + 1)?;
        select.having = and_all(modifiers.having);
        select.order_by = modifiers.order_by;
        select.offset = modifiers.offset;
        select.limit = modifiers.limit;
        match items {
            None => {
                if grouped && !project_all {
                    return self.error("« SELECT * » est interdit avec un regroupement ou des agrégats");
                }
                select.projection = scope.into_vec().into_iter().filter(|v| !is_hidden(v)).collect();
            }
            Some(items) => {
                let mut projection = VarList::new();
                for (variable, expression) in items {
                    match expression {
                        None => {
                            if grouped && !scope.contains(&variable) {
                                return self.error(format!(
                                    "la variable ?{variable} n'est ni groupée ni agrégée"
                                ));
                            }
                        }
                        Some(expression) => {
                            if scope.contains(&variable) {
                                return self
                                    .error(format!("la variable ?{variable} est déjà définie (AS ?{variable})"));
                            }
                            if grouped {
                                let mut used = VarList::new();
                                expression.collect_variables(&mut used);
                                if let Some(v) = used.iter().find(|v| !is_hidden(v) && !scope.contains(v)) {
                                    return self.error(format!("la variable ?{v} n'est ni groupée ni agrégée"));
                                }
                            }
                            // Chaque expression projetée est une étape de l'évaluation.
                            self.count_elements(1)?;
                            select.extends.push((variable.clone(), expression));
                            scope.push(&variable);
                        }
                    }
                    projection.push(&variable);
                }
                select.projection = projection.into_vec();
            }
        }
        // Chaque niveau de sous-requête retient le nom de ses variables projetées.
        self.charge(select.projection.iter().map(|name| PROJECTED_VARIABLE_BYTES + name.len()).sum())?;
        Ok(select)
    }

    // ----- motifs de graphe ----------------------------------------------------------

    /// Termine le motif de base en cours et le joint au groupe.
    fn close_bgp(&mut self, group: &mut OpenGroup<'_>, bgp: &mut Vec<PatternElement>) -> PResult<()> {
        if !bgp.is_empty() {
            self.count_elements(bgp.len())?;
            if let Some(scope) = &mut group.scope {
                bgp.iter().for_each(|element| element.collect_variables(scope));
            }
            let right = GraphPattern::Bgp(std::mem::take(bgp));
            self.append(group, right, 0, true, join)?;
        }
        if let Some(open) = self.open_labels.last_mut() {
            self.closed_labels.extend(open.drain());
        }
        Ok(())
    }

    /// Ajoute au groupe un opérande de hauteur `height` : le motif du groupe devient
    /// `combine(motif, opérande)`. Une jointure (`joins`) avec un groupe encore vide
    /// se réduit à l'opérande.
    fn append(
        &mut self,
        group: &mut OpenGroup<'_>,
        right: GraphPattern,
        height: usize,
        joins: bool,
        combine: impl FnOnce(GraphPattern, GraphPattern) -> GraphPattern,
    ) -> PResult<()> {
        let left = std::mem::replace(group.pattern, GraphPattern::Unit);
        let alone = joins && matches!(left, GraphPattern::Unit);
        *group.pattern = combine(left, right);
        group.height = if alone { height } else { 1 + group.height.max(height) };
        self.grow(group.height)
    }

    fn group_graph_pattern(&mut self) -> PResult<GraphPattern> {
        let (group, filter) = self.group_parts()?;
        Ok(match filter {
            Some(expression) => GraphPattern::Filter { expression, inner: Box::new(group) },
            None => group,
        })
    }

    /// Analyse un groupe `{ … }` et rend séparément son motif et la conjonction de ses
    /// propres filtres. La distinction compte pour `OPTIONAL` : seuls les filtres du
    /// groupe lui-même deviennent la condition de la jointure externe, pas ceux d'un
    /// groupe imbriqué (`OPTIONAL { { … FILTER(…) } }`) — la simplification des
    /// groupes n'intervient qu'après la traduction (SPARQL 1.2, § 18.3.2).
    fn group_parts(&mut self) -> PResult<(GraphPattern, Option<Expression>)> {
        self.nested(Self::group_parts_here)
    }

    fn group_parts_here(&mut self) -> PResult<(GraphPattern, Option<Expression>)> {
        self.expect_punct("{")?;
        if self.is_word("SELECT") {
            let saved_mode = std::mem::replace(&mut self.mode, Mode::Pattern);
            let select = self.sub_select()?;
            self.mode = saved_mode;
            self.expect_punct("}")?;
            self.count_elements(1)?;
            return Ok((GraphPattern::SubSelect(Box::new(select)), None));
        }
        let saved_mode = std::mem::replace(&mut self.mode, Mode::Pattern);
        self.aggregates.push(None);
        self.open_labels.push(HashSet::new());
        let mut pattern = GraphPattern::Unit;
        let mut group = OpenGroup { pattern: &mut pattern, height: 0, scope: None };
        let mut bgp = Vec::new();
        let mut filters = Vec::new();
        let mut filters_height = 0;
        // Vrai si un bloc de triplets peut commencer ici (le précédent est terminé).
        let mut triples_allowed = true;
        loop {
            if self.eat_punct("}") {
                break;
            }
            let mut element = true;
            if self.eat_word("OPTIONAL") {
                self.close_bgp(&mut group, &mut bgp)?;
                let ((right, expression), height) = self.measured(Self::group_parts)?;
                if let Some(scope) = &mut group.scope {
                    right.collect_in_scope(scope);
                }
                self.append(&mut group, right, height, false, |left, right| GraphPattern::LeftJoin {
                    left: Box::new(left),
                    right: Box::new(right),
                    expression,
                })?;
            } else if self.eat_word("MINUS") {
                self.close_bgp(&mut group, &mut bgp)?;
                let (right, height) = self.measured(Self::group_graph_pattern)?;
                self.append(&mut group, right, height, false, |left, right| {
                    GraphPattern::Minus(Box::new(left), Box::new(right))
                })?;
            } else if self.eat_word("GRAPH") {
                self.close_bgp(&mut group, &mut bgp)?;
                let name = self.var_or_iri()?;
                let (inner, height) = self.measured(Self::group_graph_pattern)?;
                let right = GraphPattern::Graph { name, inner: Box::new(inner) };
                if let Some(scope) = &mut group.scope {
                    right.collect_in_scope(scope);
                }
                self.append(&mut group, right, height + 1, true, join)?;
            } else if self.eat_word("SERVICE") {
                self.close_bgp(&mut group, &mut bgp)?;
                let silent = self.eat_word("SILENT");
                let name = self.var_or_iri()?;
                let start = self.offset();
                let (inner, height) = self.measured(Self::group_graph_pattern)?;
                let end = self.tokens[self.pos - 1].1 + 1;
                let mut query = String::new();
                if let Some(base) = &self.base {
                    query.push_str(&format!("BASE <{}>\n", base.as_str()));
                }
                let mut prefixes: Vec<_> = self.prefixes.iter().collect();
                prefixes.sort();
                for (prefix, namespace) in prefixes {
                    query.push_str(&format!("PREFIX {prefix}: <{namespace}>\n"));
                }
                query.push_str("SELECT * WHERE ");
                query.push_str(&self.input[start..end]);
                // Chaque clause SERVICE retient son propre texte, prologue compris, et
                // le plan en garde une copie.
                self.charge(query.len().saturating_mul(2))?;
                let right = GraphPattern::Service { name, inner: Box::new(inner), silent, query };
                if let Some(scope) = &mut group.scope {
                    right.collect_in_scope(scope);
                }
                // La lecture de la réponse du service (analyse récursive) se fait
                // pendant l'évaluation : elle a besoin de pile.
                self.count_elements(EXTERNAL_DOCUMENT_ELEMENTS)?;
                self.append(&mut group, right, height + 1, true, join)?;
            } else if self.eat_word("FILTER") {
                let (filter, height) = self.measured(Self::constraint)?;
                filters_height = filters_height.max(height);
                filters.push(filter);
            } else if self.eat_word("BIND") {
                self.close_bgp(&mut group, &mut bgp)?;
                self.expect_punct("(")?;
                let (expression, height) = self.measured(Self::expression)?;
                self.expect_word("AS")?;
                let variable = self.variable()?;
                // Les variables en portée sont relevées au premier BIND, puis tenues à
                // jour : une suite de BIND ne reparcourt pas le groupe à chaque fois.
                let scope = group.scope.get_or_insert_with(|| {
                    let mut scope = VarList::new();
                    group.pattern.collect_in_scope(&mut scope);
                    scope
                });
                if !scope.push(&variable) {
                    self.pos -= 1;
                    return self.error(format!("la variable ?{variable} est déjà utilisée dans ce groupe"));
                }
                self.expect_punct(")")?;
                self.count_elements(1)?;
                // Le motif étendu peut être vide : `Extend` s'applique alors à l'unité.
                let inner = Box::new(std::mem::replace(group.pattern, GraphPattern::Unit));
                *group.pattern = GraphPattern::Extend { inner, variable, expression };
                group.height = 1 + group.height.max(height);
                self.grow(group.height)?;
            } else if self.eat_word("VALUES") {
                self.close_bgp(&mut group, &mut bgp)?;
                let (variables, rows) = self.data_block()?;
                if let Some(scope) = &mut group.scope {
                    scope.extend(&variables);
                }
                self.count_elements(1)?;
                self.append(&mut group, GraphPattern::Values { variables, rows }, 0, true, join)?;
            } else if self.is_punct("{") {
                self.close_bgp(&mut group, &mut bgp)?;
                let (first, mut height) = self.measured(Self::group_graph_pattern)?;
                let mut branches = vec![first];
                while self.eat_word("UNION") {
                    let (branch, branch_height) = self.measured(Self::group_graph_pattern)?;
                    height = height.max(branch_height);
                    branches.push(branch);
                }
                self.count_elements(branches.len())?;
                // L'union est associative : un arbre équilibré garde l'ordre des
                // branches et borne la profondeur des longues alternatives.
                height += balanced_height(branches.len());
                let union = balanced(branches, |a, b| GraphPattern::Union(Box::new(a), Box::new(b)))
                    .expect("au moins une branche");
                if let Some(scope) = &mut group.scope {
                    union.collect_in_scope(scope);
                }
                // Un groupe imbriqué reste un opérande à part entière : sa jointure
                // avec ce qui précède ne doit pas fusionner les motifs de base.
                self.append(&mut group, union, height, true, |left, right| match left {
                    GraphPattern::Unit => right,
                    left => GraphPattern::Join(Box::new(left), Box::new(right)),
                })?;
            } else {
                if !triples_allowed {
                    return self.unexpected("« . » ou « } »");
                }
                self.triples_same_subject(&mut bgp)?;
                triples_allowed = self.eat_punct(".");
                element = false;
            }
            if element {
                self.eat_punct(".");
                triples_allowed = true;
            }
        }
        self.close_bgp(&mut group, &mut bgp)?;
        let group_height = group.height;
        self.open_labels.pop();
        self.aggregates.pop();
        self.mode = saved_mode;
        if !filters.is_empty() {
            self.count_elements(filters.len())?;
            // Le filtre coiffe le motif ; ses conditions forment un arbre équilibré.
            self.grow(1 + group_height.max(balanced_height(filters.len()) + filters_height))?;
        }
        Ok((pattern, and_all(filters)))
    }

    fn var_or_iri(&mut self) -> PResult<TermPattern> {
        if matches!(self.peek(), Token::Var(_)) {
            Ok(TermPattern::Variable(self.variable()?))
        } else if self.is_iri() {
            Ok(TermPattern::NamedNode(self.iri()?))
        } else {
            self.unexpected("variable ou IRI")
        }
    }

    fn data_block(&mut self) -> PResult<DataBlock> {
        let mut variables = Vec::new();
        let mut rows = Vec::new();
        if matches!(self.peek(), Token::Var(_)) {
            variables.push(self.variable()?);
            self.expect_punct("{")?;
            while !self.eat_punct("}") {
                rows.push(vec![self.data_block_value()?]);
            }
        } else {
            self.expect_punct("(")?;
            // Liste indexée : la recherche des répétitions reste linéaire.
            let mut seen = VarList::new();
            while !self.eat_punct(")") {
                let variable = self.variable()?;
                if !seen.push(&variable) {
                    self.pos -= 1;
                    return self.error(format!("variable ?{variable} répétée dans VALUES"));
                }
                variables.push(variable);
            }
            self.expect_punct("{")?;
            while !self.eat_punct("}") {
                self.expect_punct("(")?;
                let mut row = Vec::new();
                while !self.eat_punct(")") {
                    row.push(self.data_block_value()?);
                }
                if row.len() != variables.len() {
                    self.pos -= 1;
                    return self.error(format!(
                        "ligne de VALUES de {} valeur(s) pour {} variable(s)",
                        row.len(),
                        variables.len()
                    ));
                }
                rows.push(row);
            }
        }
        Ok((variables, rows))
    }

    fn data_block_value(&mut self) -> PResult<Option<Term>> {
        if self.eat_word("UNDEF") {
            return Ok(None);
        }
        if self.is_iri() {
            return Ok(Some(Term::NamedNode(self.iri()?)));
        }
        if self.is_punct("<<(") {
            let saved_mode = std::mem::replace(&mut self.mode, Mode::DeleteData);
            let term = self.triple_term();
            self.mode = saved_mode;
            let term = term?;
            return match term.to_ground_term() {
                Some(term) => Ok(Some(term)),
                None => self.error("terme-triplet invalide dans VALUES"),
            };
        }
        match self.literal()? {
            Some(literal) => Ok(Some(Term::Literal(literal))),
            None => self.unexpected("valeur"),
        }
    }

    // ----- triplets ------------------------------------------------------------------

    fn fresh_node(&mut self) -> PResult<TermPattern> {
        self.counter += 1;
        match self.mode {
            Mode::Pattern => Ok(TermPattern::Variable(format!("_:#{}", self.counter))),
            Mode::Template | Mode::InsertData => Ok(TermPattern::BlankNode(format!("#{}", self.counter))),
            Mode::DeleteData | Mode::DeleteTemplate => self.error("nœud anonyme interdit dans DELETE"),
        }
    }

    fn blank_node(&mut self, label: String) -> PResult<TermPattern> {
        match self.mode {
            Mode::Pattern => {
                let reused = self.closed_labels.contains(&label)
                    || self.open_labels.iter().rev().skip(1).any(|labels| labels.contains(&label));
                if reused {
                    return self.error(format!(
                        "l'étiquette _:{label} est utilisée dans deux motifs de base différents"
                    ));
                }
                if let Some(open) = self.open_labels.last_mut() {
                    open.insert(label.clone());
                }
                Ok(TermPattern::Variable(format!("_:{label}")))
            }
            Mode::InsertData => {
                if self.previous_data_labels.contains(&label) {
                    return self.error(format!(
                        "l'étiquette _:{label} est déjà utilisée par une opération INSERT DATA précédente"
                    ));
                }
                self.current_data_labels.insert(label.clone());
                Ok(TermPattern::BlankNode(label))
            }
            Mode::Template => Ok(TermPattern::BlankNode(label)),
            Mode::DeleteData | Mode::DeleteTemplate => self.error("nœud anonyme interdit dans DELETE"),
        }
    }

    fn triples_same_subject(&mut self, out: &mut Vec<PatternElement>) -> PResult<()> {
        let triples_node = (self.is_punct("[") && !matches!(self.peek_at(1), Token::Punct("]")))
            || (self.is_punct("(") && !matches!(self.peek_at(1), Token::Punct(")")));
        if triples_node || self.is_punct("<<") {
            let subject = self.graph_node(out)?;
            self.property_list(&subject, out, false)
        } else {
            let subject = self.var_or_term()?;
            self.property_list(&subject, out, true)
        }
    }

    fn at_verb(&self) -> bool {
        match self.peek() {
            Token::Var(_) | Token::Iri(_) | Token::PrefixedName(..) => true,
            Token::Word(w) => w == "a",
            Token::Punct(p) => self.mode == Mode::Pattern && matches!(*p, "^" | "!" | "("),
            _ => false,
        }
    }

    fn property_list(
        &mut self,
        subject: &TermPattern,
        out: &mut Vec<PatternElement>,
        required: bool,
    ) -> PResult<()> {
        if !self.at_verb() {
            return if required { self.unexpected("prédicat") } else { Ok(()) };
        }
        loop {
            let verb = self.verb()?;
            loop {
                let object = self.graph_node(out)?;
                self.emit(subject.clone(), &verb, object.clone(), out)?;
                self.annotation(subject, &verb, &object, out)?;
                if !self.eat_punct(",") {
                    break;
                }
            }
            let mut more = false;
            while self.eat_punct(";") {
                if self.at_verb() {
                    more = true;
                    break;
                }
            }
            if !more {
                return Ok(());
            }
        }
    }

    fn verb(&mut self) -> PResult<Verb> {
        if matches!(self.peek(), Token::Var(_)) {
            return Ok(Verb::Simple(TermPattern::Variable(self.variable()?)));
        }
        if self.mode == Mode::Pattern {
            return Ok(match self.path()? {
                PropertyPath::Link(predicate) => Verb::Simple(TermPattern::NamedNode(predicate)),
                path => Verb::Path(path),
            });
        }
        Ok(Verb::Simple(TermPattern::NamedNode(self.iri_or_a()?)))
    }

    fn iri_or_a(&mut self) -> PResult<NamedNode> {
        if matches!(self.peek(), Token::Word(w) if w == "a") {
            self.advance();
            return Ok(NamedNode::new_unchecked(rdf::TYPE));
        }
        self.iri()
    }

    fn simple_verb(&mut self) -> PResult<TermPattern> {
        if matches!(self.peek(), Token::Var(_)) {
            Ok(TermPattern::Variable(self.variable()?))
        } else {
            Ok(TermPattern::NamedNode(self.iri_or_a()?))
        }
    }

    fn emit(
        &mut self,
        subject: TermPattern,
        verb: &Verb,
        object: TermPattern,
        out: &mut Vec<PatternElement>,
    ) -> PResult<()> {
        // Sujet et verbe sont recopiés pour chaque objet : leur taille compte autant de
        // fois (celle de l'objet aussi, qui peut être repris par une annotation).
        match verb {
            Verb::Simple(predicate) => {
                self.charge(term_bytes(&subject) + term_bytes(predicate) + term_bytes(&object))?;
                out.push(PatternElement::Triple(TriplePattern { subject, predicate: predicate.clone(), object }));
            }
            Verb::Path(path) => {
                self.charge(term_bytes(&subject) + path_bytes(path) + term_bytes(&object))?;
                self.emit_path(subject, path.clone(), object, out);
            }
        }
        Ok(())
    }

    fn emit_path(
        &mut self,
        subject: TermPattern,
        path: PropertyPath,
        object: TermPattern,
        out: &mut Vec<PatternElement>,
    ) {
        match path {
            PropertyPath::Link(predicate) => out.push(PatternElement::Triple(TriplePattern {
                subject,
                predicate: TermPattern::NamedNode(predicate),
                object,
            })),
            PropertyPath::Inverse(inner) => self.emit_path(object, *inner, subject, out),
            PropertyPath::Sequence(first, second) => {
                let middle = TermPattern::Variable(self.fresh_variable("path"));
                self.emit_path(subject, *first, middle.clone(), out);
                self.emit_path(middle, *second, object, out);
            }
            path => out.push(PatternElement::Path { subject, path, object }),
        }
    }

    fn emit_reifies(
        &mut self,
        reifier: &TermPattern,
        subject: &TermPattern,
        verb: &Verb,
        object: &TermPattern,
        out: &mut Vec<PatternElement>,
    ) -> PResult<()> {
        let Verb::Simple(predicate) = verb else {
            return self.error("une annotation ne peut pas porter sur un chemin de propriétés");
        };
        // Le triplet annoté est recopié dans chaque triplet de réification.
        self.charge(
            2 * IMPLICIT_TRIPLE_BYTES
                + term_bytes(reifier)
                + term_bytes(subject)
                + term_bytes(predicate)
                + term_bytes(object),
        )?;
        out.push(PatternElement::Triple(TriplePattern {
            subject: reifier.clone(),
            predicate: TermPattern::NamedNode(NamedNode::new_unchecked(rdf::REIFIES)),
            object: TermPattern::Triple(Box::new(TriplePattern {
                subject: subject.clone(),
                predicate: predicate.clone(),
                object: object.clone(),
            })),
        }));
        Ok(())
    }

    /// `~ identifiant?` : l'identifiant du réificateur, neuf s'il est omis.
    fn reifier_id(&mut self) -> PResult<TermPattern> {
        match self.peek().clone() {
            Token::Var(_) => Ok(TermPattern::Variable(self.variable()?)),
            Token::Iri(_) | Token::PrefixedName(..) => Ok(TermPattern::NamedNode(self.iri()?)),
            Token::BlankNodeLabel(label) => {
                self.advance();
                self.blank_node(label)
            }
            Token::Punct("[") if matches!(self.peek_at(1), Token::Punct("]")) => {
                self.advance();
                self.advance();
                self.fresh_node()
            }
            _ => self.fresh_node(),
        }
    }

    fn annotation(
        &mut self,
        subject: &TermPattern,
        verb: &Verb,
        object: &TermPattern,
        out: &mut Vec<PatternElement>,
    ) -> PResult<()> {
        if !(self.is_punct("~") || self.is_punct("{|")) {
            return Ok(());
        }
        self.nested(|parser| parser.annotation_here(subject, verb, object, out))
    }

    fn annotation_here(
        &mut self,
        subject: &TermPattern,
        verb: &Verb,
        object: &TermPattern,
        out: &mut Vec<PatternElement>,
    ) -> PResult<()> {
        let mut reifier: Option<TermPattern> = None;
        loop {
            if self.eat_punct("~") {
                let id = self.reifier_id()?;
                self.emit_reifies(&id, subject, verb, object, out)?;
                reifier = Some(id);
            } else if self.eat_punct("{|") {
                let id = match reifier.take() {
                    Some(id) => id,
                    None => {
                        let id = self.fresh_node()?;
                        self.emit_reifies(&id, subject, verb, object, out)?;
                        id
                    }
                };
                self.property_list(&id, out, true)?;
                self.expect_punct("|}")?;
            } else {
                return Ok(());
            }
        }
    }

    /// `GraphNode` : terme, liste de propriétés entre crochets, collection ou triplet
    /// réifié.
    fn graph_node(&mut self, out: &mut Vec<PatternElement>) -> PResult<TermPattern> {
        if !(self.is_punct("[") || self.is_punct("(") || self.is_punct("<<")) {
            return self.var_or_term();
        }
        self.nested(|parser| parser.graph_node_here(out))
    }

    fn graph_node_here(&mut self, out: &mut Vec<PatternElement>) -> PResult<TermPattern> {
        if self.is_punct("[") {
            self.advance();
            let node = self.fresh_node()?;
            if self.eat_punct("]") {
                return Ok(node);
            }
            self.property_list(&node, out, true)?;
            self.expect_punct("]")?;
            return Ok(node);
        }
        if self.is_punct("(") {
            self.advance();
            let mut items = Vec::new();
            while !self.eat_punct(")") {
                items.push(self.graph_node(out)?);
            }
            let named = |iri: &str| TermPattern::NamedNode(NamedNode::new_unchecked(iri));
            let mut head = named(rdf::NIL);
            // Deux triplets par élément, que n'écrit aucune unité lexicale.
            self.charge(items.len().saturating_mul(2 * IMPLICIT_TRIPLE_BYTES))?;
            for item in items.into_iter().rev() {
                let node = self.fresh_node()?;
                out.push(PatternElement::Triple(TriplePattern {
                    subject: node.clone(),
                    predicate: named(rdf::FIRST),
                    object: item,
                }));
                out.push(PatternElement::Triple(TriplePattern {
                    subject: node.clone(),
                    predicate: named(rdf::REST),
                    object: head,
                }));
                head = node;
            }
            return Ok(head);
        }
        if self.is_punct("<<") {
            return self.reified_triple(out);
        }
        self.var_or_term()
    }

    fn reified_triple(&mut self, out: &mut Vec<PatternElement>) -> PResult<TermPattern> {
        self.expect_punct("<<")?;
        let subject = self.reified_component(out)?;
        let predicate = self.simple_verb()?;
        let object = self.reified_component(out)?;
        let reifier = if self.eat_punct("~") { self.reifier_id()? } else { self.fresh_node()? };
        self.expect_punct(">>")?;
        self.emit_reifies(&reifier, &subject, &Verb::Simple(predicate), &object, out)?;
        Ok(reifier)
    }

    fn reified_component(&mut self, out: &mut Vec<PatternElement>) -> PResult<TermPattern> {
        if self.is_punct("<<") {
            return self.nested(|parser| parser.reified_triple(out));
        }
        if self.is_punct("(") {
            return self.unexpected("terme");
        }
        self.var_or_term()
    }

    /// L'imbrication des termes-triplets a sa propre borne, commune à toutes les
    /// syntaxes : tout terme écrit dans une requête peut être relu après un export.
    fn triple_term(&mut self) -> PResult<TermPattern> {
        if self.triple_depth >= rusted_model::MAX_TRIPLE_TERM_DEPTH {
            return self.error(format!(
                "termes-triplets imbriqués sur plus de {} niveaux",
                rusted_model::MAX_TRIPLE_TERM_DEPTH
            ));
        }
        self.triple_depth += 1;
        let term = self.nested(Self::triple_term_here);
        self.triple_depth -= 1;
        term
    }

    fn triple_term_here(&mut self) -> PResult<TermPattern> {
        self.expect_punct("<<(")?;
        let subject = self.triple_term_component()?;
        let predicate = self.simple_verb()?;
        let object = self.triple_term_component()?;
        self.expect_punct(")>>")?;
        Ok(TermPattern::Triple(Box::new(TriplePattern { subject, predicate, object })))
    }

    fn triple_term_component(&mut self) -> PResult<TermPattern> {
        if self.is_punct("(") {
            return self.unexpected("terme");
        }
        self.var_or_term()
    }

    fn var_or_term(&mut self) -> PResult<TermPattern> {
        match self.peek().clone() {
            Token::Var(_) => Ok(TermPattern::Variable(self.variable()?)),
            Token::Iri(_) | Token::PrefixedName(..) => Ok(TermPattern::NamedNode(self.iri()?)),
            Token::BlankNodeLabel(label) => {
                self.advance();
                self.blank_node(label)
            }
            Token::Punct("[") if matches!(self.peek_at(1), Token::Punct("]")) => {
                self.advance();
                self.advance();
                self.fresh_node()
            }
            Token::Punct("(") if matches!(self.peek_at(1), Token::Punct(")")) => {
                self.advance();
                self.advance();
                Ok(TermPattern::NamedNode(NamedNode::new_unchecked(rdf::NIL)))
            }
            Token::Punct("<<(") => self.triple_term(),
            _ => match self.literal()? {
                Some(literal) => Ok(TermPattern::Literal(literal)),
                None => self.unexpected("terme"),
            },
        }
    }

    /// Littéral RDF, numérique ou booléen, s'il y en a un ici.
    fn literal(&mut self) -> PResult<Option<Literal>> {
        let typed = |text: &str, datatype: &str| Literal::new_typed(text, NamedNode::new_unchecked(datatype));
        match self.peek().clone() {
            Token::String(value) => {
                self.advance();
                if let Token::LangDir(tag) = self.peek().clone() {
                    let (language, direction) = match tag.split_once("--") {
                        Some((language, direction)) => match Direction::parse(direction) {
                            Some(direction) => (language, Some(direction)),
                            None => return self.error(format!("direction de base invalide « {direction} »")),
                        },
                        None => (tag.as_str(), None),
                    };
                    match Literal::new_lang_dir(value, language, direction) {
                        Ok(literal) => {
                            self.advance();
                            Ok(Some(literal))
                        }
                        Err(e) => self.error(e.to_string()),
                    }
                } else if self.eat_punct("^^") {
                    let datatype = self.iri()?;
                    Ok(Some(Literal::new_typed(value, datatype)))
                } else {
                    Ok(Some(Literal::new_simple(value)))
                }
            }
            Token::Integer(text) => {
                self.advance();
                Ok(Some(typed(&text, xsd::INTEGER)))
            }
            Token::Decimal(text) => {
                self.advance();
                Ok(Some(typed(&text, xsd::DECIMAL)))
            }
            Token::Double(text) => {
                self.advance();
                Ok(Some(typed(&text, xsd::DOUBLE)))
            }
            Token::Punct(sign @ ("+" | "-")) => {
                // Signe immédiatement suivi d'un nombre : littéral signé.
                let adjacent = self.tokens[self.pos].1 + 1 == self.tokens[(self.pos + 1).min(self.tokens.len() - 1)].1;
                let (text, datatype) = match self.peek_at(1) {
                    Token::Integer(text) if adjacent => (text, xsd::INTEGER),
                    Token::Decimal(text) if adjacent => (text, xsd::DECIMAL),
                    Token::Double(text) if adjacent => (text, xsd::DOUBLE),
                    _ => return Ok(None),
                };
                let literal = typed(&format!("{sign}{text}"), datatype);
                self.advance();
                self.advance();
                Ok(Some(literal))
            }
            Token::Word(word) if word.eq_ignore_ascii_case("true") || word.eq_ignore_ascii_case("false") => {
                self.advance();
                Ok(Some(typed(&word.to_ascii_lowercase(), xsd::BOOLEAN)))
            }
            _ => Ok(None),
        }
    }

    // ----- chemins de propriétés -------------------------------------------------------

    fn path(&mut self) -> PResult<PropertyPath> {
        let (first, mut height) = self.measured(Self::path_sequence)?;
        if !self.is_punct("|") {
            return Ok(first);
        }
        let mut branches = vec![first];
        while self.eat_punct("|") {
            let (branch, branch_height) = self.measured(Self::path_sequence)?;
            height = height.max(branch_height);
            branches.push(branch);
        }
        // L'alternative est associative : arbre équilibré, branches dans l'ordre.
        self.grow(balanced_height(branches.len()) + height)?;
        Ok(balanced(branches, |a, b| PropertyPath::Alternative(Box::new(a), Box::new(b)))
            .expect("au moins une branche"))
    }

    fn path_sequence(&mut self) -> PResult<PropertyPath> {
        let (first, mut height) = self.measured(Self::path_element_or_inverse)?;
        if !self.is_punct("/") {
            return Ok(first);
        }
        let mut steps = vec![first];
        while self.eat_punct("/") {
            let (step, step_height) = self.measured(Self::path_element_or_inverse)?;
            height = height.max(step_height);
            steps.push(step);
        }
        // La composition est associative : arbre équilibré, étapes dans l'ordre.
        self.grow(balanced_height(steps.len()) + height)?;
        Ok(balanced(steps, |a, b| PropertyPath::Sequence(Box::new(a), Box::new(b))).expect("au moins une étape"))
    }

    fn path_element_or_inverse(&mut self) -> PResult<PropertyPath> {
        if self.eat_punct("^") {
            let (path, height) = self.measured(Self::path_element)?;
            self.grow(height + 1)?;
            Ok(PropertyPath::Inverse(Box::new(path)))
        } else {
            self.path_element()
        }
    }

    fn path_element(&mut self) -> PResult<PropertyPath> {
        self.nested(Self::path_element_here)
    }

    fn path_element_here(&mut self) -> PResult<PropertyPath> {
        let primary = if self.eat_punct("(") {
            let path = self.path()?;
            self.expect_punct(")")?;
            path
        } else if self.eat_punct("!") {
            let mut forward = Vec::new();
            let mut backward = Vec::new();
            if self.eat_punct("(") {
                if !self.eat_punct(")") {
                    loop {
                        self.negated_property(&mut forward, &mut backward)?;
                        if !self.eat_punct("|") {
                            break;
                        }
                    }
                    self.expect_punct(")")?;
                }
            } else {
                self.negated_property(&mut forward, &mut backward)?;
            }
            PropertyPath::NegatedPropertySet { forward, backward }
        } else {
            PropertyPath::Link(self.iri_or_a()?)
        };
        // Le modificateur coiffe le chemin : un niveau de plus (l'entrée dans
        // l'élément en a déjà compté un).
        Ok(if self.eat_punct("?") {
            PropertyPath::ZeroOrOne(Box::new(primary))
        } else if self.eat_punct("*") {
            PropertyPath::ZeroOrMore(Box::new(primary))
        } else if self.eat_punct("+") {
            PropertyPath::OneOrMore(Box::new(primary))
        } else {
            primary
        })
    }

    fn negated_property(&mut self, forward: &mut Vec<NamedNode>, backward: &mut Vec<NamedNode>) -> PResult<()> {
        if self.eat_punct("^") {
            backward.push(self.iri_or_a()?);
        } else {
            forward.push(self.iri_or_a()?);
        }
        Ok(())
    }

    // ----- expressions ---------------------------------------------------------------

    fn is_call_start(&self) -> bool {
        let Token::Word(word) = self.peek() else { return false };
        let name = word.to_ascii_uppercase();
        match name.as_str() {
            "EXISTS" => matches!(self.peek_at(1), Token::Punct("{")),
            "NOT" => self.is_word_at(1, "EXISTS"),
            "BOUND" | "COALESCE" | "IF" => matches!(self.peek_at(1), Token::Punct("(")),
            name => {
                (builtin(name).is_some() || aggregate_function(name).is_some())
                    && matches!(self.peek_at(1), Token::Punct("("))
            }
        }
    }

    /// `Constraint` : expression entre parenthèses, appel prédéfini ou appel de fonction.
    fn constraint(&mut self) -> PResult<Expression> {
        if self.is_punct("(") || self.is_call_start() {
            return self.primary_expression();
        }
        if self.is_iri() {
            let function = self.iri()?;
            if !self.is_punct("(") {
                return self.unexpected("« ( »");
            }
            let arguments = self.argument_list(true)?;
            return Ok(Expression::Call(Function::Custom(function), arguments));
        }
        self.unexpected("contrainte")
    }

    fn expression(&mut self) -> PResult<Expression> {
        let (first, mut height) = self.measured(Self::and_expression)?;
        if !self.is_punct("||") {
            return Ok(first);
        }
        let mut operands = vec![first];
        while self.eat_punct("||") {
            let (operand, operand_height) = self.measured(Self::and_expression)?;
            height = height.max(operand_height);
            operands.push(operand);
        }
        // La disjonction est associative (erreurs comprises) : arbre équilibré,
        // opérandes dans l'ordre, donc évalués dans l'ordre.
        self.grow(balanced_height(operands.len()) + height)?;
        Ok(balanced(operands, |a, b| Expression::Or(Box::new(a), Box::new(b))).expect("au moins un opérande"))
    }

    fn and_expression(&mut self) -> PResult<Expression> {
        let (first, mut height) = self.measured(Self::relational_expression)?;
        if !self.is_punct("&&") {
            return Ok(first);
        }
        let mut operands = vec![first];
        while self.eat_punct("&&") {
            let (operand, operand_height) = self.measured(Self::relational_expression)?;
            height = height.max(operand_height);
            operands.push(operand);
        }
        // Le planificateur sépare les termes d'une conjonction de filtres : chacun
        // devient une étape de l'évaluation.
        self.count_elements(operands.len())?;
        self.grow(balanced_height(operands.len()) + height)?;
        Ok(balanced(operands, |a, b| Expression::And(Box::new(a), Box::new(b))).expect("au moins un opérande"))
    }

    fn relational_expression(&mut self) -> PResult<Expression> {
        let (left, height) = self.measured(Self::additive_expression)?;
        let comparison = match self.peek() {
            Token::Punct("=") => Some(Comparison::Equal),
            Token::Punct("!=") => Some(Comparison::NotEqual),
            Token::Punct("<") => Some(Comparison::Less),
            Token::Punct(">") => Some(Comparison::Greater),
            Token::Punct("<=") => Some(Comparison::LessOrEqual),
            Token::Punct(">=") => Some(Comparison::GreaterOrEqual),
            _ => None,
        };
        if let Some(comparison) = comparison {
            self.advance();
            let (right, right_height) = self.measured(Self::additive_expression)?;
            self.grow(1 + height.max(right_height))?;
            return Ok(Expression::Compare(comparison, Box::new(left), Box::new(right)));
        }
        if self.eat_word("IN") {
            let (list, list_height) = self.measured(|parser| parser.argument_list(false))?;
            self.grow(1 + height.max(list_height))?;
            return Ok(Expression::In(Box::new(left), list));
        }
        if self.is_word("NOT") && self.is_word_at(1, "IN") {
            self.advance();
            self.advance();
            let (list, list_height) = self.measured(|parser| parser.argument_list(false))?;
            self.grow(2 + height.max(list_height))?;
            return Ok(Expression::Not(Box::new(Expression::In(Box::new(left), list))));
        }
        Ok(left)
    }

    fn additive_expression(&mut self) -> PResult<Expression> {
        let (mut left, mut height) = self.measured(Self::multiplicative_expression)?;
        loop {
            let operation = if self.eat_punct("+") {
                Arithmetic::Add
            } else if self.eat_punct("-") {
                Arithmetic::Subtract
            } else {
                return Ok(left);
            };
            let (right, right_height) = self.measured(Self::multiplicative_expression)?;
            height = 1 + height.max(right_height);
            self.grow(height)?;
            left = Expression::Arithmetic(operation, Box::new(left), Box::new(right));
        }
    }

    fn multiplicative_expression(&mut self) -> PResult<Expression> {
        let (mut left, mut height) = self.measured(Self::unary_expression)?;
        loop {
            let operation = if self.eat_punct("*") {
                Arithmetic::Multiply
            } else if self.eat_punct("/") {
                Arithmetic::Divide
            } else {
                return Ok(left);
            };
            let (right, right_height) = self.measured(Self::unary_expression)?;
            height = 1 + height.max(right_height);
            self.grow(height)?;
            left = Expression::Arithmetic(operation, Box::new(left), Box::new(right));
        }
    }

    fn unary_expression(&mut self) -> PResult<Expression> {
        if self.eat_punct("!") {
            return Ok(Expression::Not(Box::new(self.nested(Self::unary_expression)?)));
        }
        if self.is_punct("+") || self.is_punct("-") {
            if let Some(literal) = self.literal()? {
                return Ok(Expression::Term(Term::Literal(literal)));
            }
            let negative = self.is_punct("-");
            self.advance();
            let operand = Box::new(self.nested(Self::primary_expression)?);
            return Ok(if negative { Expression::UnaryMinus(operand) } else { Expression::UnaryPlus(operand) });
        }
        self.primary_expression()
    }

    fn argument_list(&mut self, allow_distinct: bool) -> PResult<Vec<Expression>> {
        self.expect_punct("(")?;
        let mut arguments = Vec::new();
        if self.eat_punct(")") {
            return Ok(arguments);
        }
        if allow_distinct {
            self.eat_word("DISTINCT");
        }
        loop {
            arguments.push(self.expression()?);
            if !self.eat_punct(",") {
                break;
            }
        }
        self.expect_punct(")")?;
        Ok(arguments)
    }

    fn primary_expression(&mut self) -> PResult<Expression> {
        self.nested(Self::primary_expression_here)
    }

    fn primary_expression_here(&mut self) -> PResult<Expression> {
        match self.peek().clone() {
            Token::Punct("(") => {
                self.advance();
                let expression = self.expression()?;
                self.expect_punct(")")?;
                Ok(expression)
            }
            Token::Punct("<<(") => {
                self.advance();
                let subject = self.expression_triple_component(true)?;
                let predicate = match self.simple_verb()? {
                    TermPattern::Variable(v) => Expression::Variable(v),
                    TermPattern::NamedNode(n) => Expression::Term(Term::NamedNode(n)),
                    _ => return self.error("prédicat invalide"),
                };
                let object = self.expression_triple_component(false)?;
                self.expect_punct(")>>")?;
                Ok(Expression::Call(Function::Triple, vec![subject, predicate, object]))
            }
            Token::Var(_) => Ok(Expression::Variable(self.variable()?)),
            Token::Iri(_) | Token::PrefixedName(..) => {
                let node = self.iri()?;
                if self.is_punct("(") {
                    let arguments = self.argument_list(true)?;
                    Ok(Expression::Call(Function::Custom(node), arguments))
                } else {
                    Ok(Expression::Term(Term::NamedNode(node)))
                }
            }
            Token::Word(word) => {
                if let Some(literal) = self.literal()? {
                    return Ok(Expression::Term(Term::Literal(literal)));
                }
                self.built_in_call(&word.to_ascii_uppercase())
            }
            _ => match self.literal()? {
                Some(literal) => Ok(Expression::Term(Term::Literal(literal))),
                None => self.unexpected("expression"),
            },
        }
    }

    fn expression_triple_component(&mut self, subject: bool) -> PResult<Expression> {
        match self.peek().clone() {
            Token::Var(_) => Ok(Expression::Variable(self.variable()?)),
            Token::Iri(_) | Token::PrefixedName(..) => Ok(Expression::Term(Term::NamedNode(self.iri()?))),
            Token::Punct("<<(") if !subject => self.primary_expression(),
            _ if !subject => match self.literal()? {
                Some(literal) => Ok(Expression::Term(Term::Literal(literal))),
                None => self.unexpected("terme"),
            },
            _ => self.unexpected("variable ou IRI"),
        }
    }

    fn built_in_call(&mut self, name: &str) -> PResult<Expression> {
        if name == "NOT" {
            self.advance();
            self.expect_word("EXISTS")?;
            let pattern = self.group_graph_pattern()?;
            return Ok(Expression::Not(Box::new(Expression::Exists(Box::new(pattern)))));
        }
        if name == "EXISTS" {
            self.advance();
            let pattern = self.group_graph_pattern()?;
            return Ok(Expression::Exists(Box::new(pattern)));
        }
        if !matches!(self.peek_at(1), Token::Punct("(")) {
            return self.unexpected("expression");
        }
        if let Some(function) = aggregate_function(name) {
            return self.aggregate(function);
        }
        match name {
            "BOUND" => {
                self.advance();
                self.expect_punct("(")?;
                let variable = self.variable()?;
                self.expect_punct(")")?;
                Ok(Expression::Bound(variable))
            }
            "COALESCE" => {
                self.advance();
                Ok(Expression::Coalesce(self.argument_list(false)?))
            }
            "IF" => {
                self.advance();
                let mut arguments = self.argument_list(false)?;
                if arguments.len() != 3 {
                    return self.error("IF attend trois arguments");
                }
                let otherwise = Box::new(arguments.pop().expect("trois arguments"));
                let then = Box::new(arguments.pop().expect("trois arguments"));
                let condition = Box::new(arguments.pop().expect("trois arguments"));
                Ok(Expression::If(condition, then, otherwise))
            }
            _ => {
                let Some((function, min, max)) = builtin(name) else {
                    return self.error(format!("fonction inconnue « {name} »"));
                };
                self.advance();
                let arguments = self.argument_list(false)?;
                if arguments.len() < min || arguments.len() > max {
                    self.pos -= 1;
                    return self.error(format!("nombre d'arguments incorrect pour {name}"));
                }
                Ok(Expression::Call(function, arguments))
            }
        }
    }

    fn aggregate(&mut self, mut function: AggregateFunction) -> PResult<Expression> {
        if !matches!(self.aggregates.last(), Some(Some(_))) {
            return self.error("agrégat interdit à cet endroit");
        }
        self.advance();
        self.expect_punct("(")?;
        let distinct = self.eat_word("DISTINCT");
        self.aggregates.push(None);
        let expression = if function == AggregateFunction::Count && self.eat_punct("*") {
            None
        } else {
            Some(self.expression()?)
        };
        self.aggregates.pop();
        if let AggregateFunction::GroupConcat { separator } = &mut function {
            if self.eat_punct(";") {
                self.expect_word("SEPARATOR")?;
                self.expect_punct("=")?;
                match self.advance() {
                    Token::String(value) => *separator = value,
                    _ => {
                        self.pos -= 1;
                        return self.unexpected("chaîne");
                    }
                }
            }
        }
        self.expect_punct(")")?;
        let variable = self.fresh_variable("agg");
        if let Some(Some(list)) = self.aggregates.last_mut() {
            list.push((variable.clone(), Aggregate { function, expression, distinct }));
        }
        Ok(Expression::Variable(variable))
    }

    // ----- gabarits ------------------------------------------------------------------

    fn construct_template(&mut self) -> PResult<Vec<TriplePattern>> {
        let saved_mode = std::mem::replace(&mut self.mode, Mode::Template);
        self.expect_punct("{")?;
        let mut elements = Vec::new();
        while !self.eat_punct("}") {
            self.triples_same_subject(&mut elements)?;
            if !self.eat_punct(".") && !self.is_punct("}") {
                return self.unexpected("« . » ou « } »");
            }
        }
        self.mode = saved_mode;
        Ok(elements.into_iter().filter_map(into_triple).collect())
    }

    fn quads(&mut self, mode: Mode) -> PResult<Vec<QuadPattern>> {
        let saved_mode = std::mem::replace(&mut self.mode, mode);
        self.expect_punct("{")?;
        let mut quads = Vec::new();
        let mut triples_allowed = true;
        while !self.eat_punct("}") {
            if self.eat_word("GRAPH") {
                let graph = self.var_or_iri()?;
                self.expect_punct("{")?;
                let mut elements = Vec::new();
                while !self.eat_punct("}") {
                    self.triples_same_subject(&mut elements)?;
                    if !self.eat_punct(".") && !self.is_punct("}") {
                        return self.unexpected("« . » ou « } »");
                    }
                }
                // Le nom du graphe est recopié dans chaque quad.
                self.charge(elements.len().saturating_mul(term_bytes(&graph) + 32))?;
                quads.extend(
                    elements
                        .into_iter()
                        .filter_map(into_triple)
                        .map(|triple| QuadPattern { triple, graph: Some(graph.clone()) }),
                );
                self.eat_punct(".");
                triples_allowed = true;
            } else {
                if !triples_allowed {
                    return self.unexpected("« . » ou « } »");
                }
                let mut elements = Vec::new();
                self.triples_same_subject(&mut elements)?;
                quads.extend(
                    elements.into_iter().filter_map(into_triple).map(|triple| QuadPattern { triple, graph: None }),
                );
                triples_allowed = self.eat_punct(".");
            }
        }
        self.mode = saved_mode;
        Ok(quads)
    }

    // ----- mises à jour ----------------------------------------------------------------

    fn update(&mut self) -> PResult<Update> {
        let mut update = Update::default();
        loop {
            self.prologue()?;
            if matches!(self.peek(), Token::Eof) {
                break;
            }
            self.closed_labels.clear();
            self.take_complexity();
            let operation = self.update_operation()?;
            update.complexity = update.complexity.max(self.take_complexity());
            let labels = std::mem::take(&mut self.current_data_labels);
            self.previous_data_labels.extend(labels);
            // Chaque opération retient l'IRI de base en vigueur.
            let base_iri = self.base.as_ref().map(|b| b.as_str().to_owned());
            self.charge(base_iri.as_ref().map_or(0, String::len) + 64)?;
            update.operations.push((operation, base_iri));
            if !self.eat_punct(";") {
                break;
            }
        }
        Ok(update)
    }

    fn graph_ref(&mut self) -> PResult<NamedNode> {
        self.expect_word("GRAPH")?;
        self.iri()
    }

    fn graph_target(&mut self) -> PResult<GraphTarget> {
        if self.eat_word("DEFAULT") {
            Ok(GraphTarget::Default)
        } else if self.eat_word("NAMED") {
            Ok(GraphTarget::AllNamed)
        } else if self.eat_word("ALL") {
            Ok(GraphTarget::All)
        } else {
            Ok(GraphTarget::Named(self.graph_ref()?))
        }
    }

    fn graph_or_default(&mut self) -> PResult<Option<NamedNode>> {
        if self.eat_word("DEFAULT") {
            return Ok(None);
        }
        self.eat_word("GRAPH");
        Ok(Some(self.iri()?))
    }

    fn update_operation(&mut self) -> PResult<UpdateOperation> {
        if self.eat_word("LOAD") {
            let silent = self.eat_word("SILENT");
            let source = self.iri()?;
            let destination = if self.eat_word("INTO") { Some(self.graph_ref()?) } else { None };
            // L'analyse du document chargé a besoin de pile.
            self.count_elements(EXTERNAL_DOCUMENT_ELEMENTS)?;
            return Ok(UpdateOperation::Load { silent, source, destination });
        }
        if self.eat_word("CLEAR") {
            let silent = self.eat_word("SILENT");
            return Ok(UpdateOperation::Clear { silent, target: self.graph_target()? });
        }
        if self.eat_word("DROP") {
            let silent = self.eat_word("SILENT");
            return Ok(UpdateOperation::Drop { silent, target: self.graph_target()? });
        }
        if self.eat_word("CREATE") {
            let silent = self.eat_word("SILENT");
            return Ok(UpdateOperation::Create { silent, graph: self.graph_ref()? });
        }
        for (word, kind) in [("ADD", TransferKind::Add), ("MOVE", TransferKind::Move), ("COPY", TransferKind::Copy)] {
            if self.eat_word(word) {
                let silent = self.eat_word("SILENT");
                let source = self.graph_or_default()?;
                self.expect_word("TO")?;
                let destination = self.graph_or_default()?;
                return Ok(UpdateOperation::Transfer { kind, silent, source, destination });
            }
        }
        if self.is_word("INSERT") && self.is_word_at(1, "DATA") {
            self.advance();
            self.advance();
            return Ok(UpdateOperation::InsertData(self.quads(Mode::InsertData)?));
        }
        if self.is_word("DELETE") && self.is_word_at(1, "DATA") {
            self.advance();
            self.advance();
            return Ok(UpdateOperation::DeleteData(self.quads(Mode::DeleteData)?));
        }
        if self.is_word("DELETE") && self.is_word_at(1, "WHERE") {
            self.advance();
            self.advance();
            let delete = self.quads(Mode::DeleteTemplate)?;
            self.count_elements(delete.len())?;
            // Les quads sont recopiés pour servir de motif.
            self.charge(delete.iter().map(|q| IMPLICIT_TRIPLE_BYTES + triple_bytes(&q.triple)).sum())?;
            let mut pattern = GraphPattern::Unit;
            let default: Vec<_> = delete
                .iter()
                .filter(|q| q.graph.is_none())
                .map(|q| PatternElement::Triple(q.triple.clone()))
                .collect();
            if !default.is_empty() {
                pattern = GraphPattern::Bgp(default);
            }
            let mut graphs: Vec<&TermPattern> = Vec::new();
            for quad in &delete {
                if let Some(graph) = &quad.graph {
                    if !graphs.contains(&graph) {
                        graphs.push(graph);
                        // Un niveau de jointure par graphe visé ; la borne de hauteur
                        // borne aussi cette recherche.
                        self.grow(graphs.len() + 1)?;
                    }
                }
            }
            self.grow(graphs.len() + 1)?;
            for graph in graphs {
                let elements = delete
                    .iter()
                    .filter(|q| q.graph.as_ref() == Some(graph))
                    .map(|q| PatternElement::Triple(q.triple.clone()))
                    .collect();
                let inner = Box::new(GraphPattern::Bgp(elements));
                pattern = match pattern {
                    GraphPattern::Unit => GraphPattern::Graph { name: graph.clone(), inner },
                    pattern => GraphPattern::Join(
                        Box::new(pattern),
                        Box::new(GraphPattern::Graph { name: graph.clone(), inner }),
                    ),
                };
            }
            return Ok(UpdateOperation::DeleteInsert { delete, insert: Vec::new(), with: None, using: None, pattern });
        }
        let with = if self.eat_word("WITH") { Some(self.iri()?) } else { None };
        let mut delete = Vec::new();
        let mut insert = Vec::new();
        let mut any = false;
        if self.eat_word("DELETE") {
            delete = self.quads(Mode::DeleteTemplate)?;
            any = true;
        }
        if self.eat_word("INSERT") {
            insert = self.quads(Mode::Template)?;
            any = true;
        }
        if !any {
            return self.unexpected("opération de mise à jour");
        }
        let mut using = QueryDataset::default();
        let mut has_using = false;
        while self.eat_word("USING") {
            has_using = true;
            if self.eat_word("NAMED") {
                using.named.push(self.iri()?);
            } else {
                using.default.push(self.iri()?);
            }
        }
        self.expect_word("WHERE")?;
        let pattern = self.group_graph_pattern()?;
        Ok(UpdateOperation::DeleteInsert { delete, insert, with, using: has_using.then_some(using), pattern })
    }
}

fn into_triple(element: PatternElement) -> Option<TriplePattern> {
    match element {
        PatternElement::Triple(triple) => Some(triple),
        PatternElement::Path { .. } => None,
    }
}

/// Copie d'un triplet de gabarit où les nœuds anonymes deviennent des variables
/// internes (forme abrégée `CONSTRUCT WHERE`).
fn blank_nodes_to_variables(triple: &TriplePattern) -> TriplePattern {
    fn convert(term: &TermPattern) -> TermPattern {
        match term {
            TermPattern::BlankNode(label) => TermPattern::Variable(format!("_:{label}")),
            TermPattern::Triple(inner) => TermPattern::Triple(Box::new(blank_nodes_to_variables(inner))),
            other => other.clone(),
        }
    }
    TriplePattern {
        subject: convert(&triple.subject),
        predicate: convert(&triple.predicate),
        object: convert(&triple.object),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(text: &str) -> Query {
        match parse_query(text, Some("http://example.org/base/")) {
            Ok(query) => query,
            Err(e) => panic!("{text}\n{e}"),
        }
    }

    fn bad(text: &str) {
        assert!(parse_query(text, Some("http://example.org/base/")).is_err(), "devrait être rejetée : {text}");
    }

    fn named(iri: &str) -> TermPattern {
        TermPattern::NamedNode(NamedNode::new_unchecked(iri))
    }

    fn var(name: &str) -> TermPattern {
        TermPattern::Variable(name.to_owned())
    }

    #[test]
    fn select_with_prefixes_and_filter() {
        let query = q("PREFIX ex: <http://e/> SELECT ?s WHERE { ?s ex:p ?o ; a ex:C . FILTER(?o > 5) }");
        assert_eq!(query.select.projection, ["s"]);
        let GraphPattern::Filter { inner, expression } = &query.select.pattern else { panic!("filtre attendu") };
        assert!(matches!(expression, Expression::Compare(Comparison::Greater, _, _)));
        let GraphPattern::Bgp(elements) = &**inner else { panic!("motif de base attendu") };
        assert_eq!(
            elements[1],
            PatternElement::Triple(TriplePattern {
                subject: var("s"),
                predicate: named(rdf::TYPE),
                object: named("http://e/C")
            })
        );
        assert_eq!(elements.len(), 2);
    }

    #[test]
    fn relative_iris_and_star() {
        let query = q("SELECT * { <a> <#b> ?x OPTIONAL { ?x <c> ?y } }");
        assert_eq!(query.select.projection, ["x", "y"]);
        let GraphPattern::LeftJoin { left, .. } = &query.select.pattern else { panic!("LeftJoin attendu") };
        let GraphPattern::Bgp(elements) = &**left else { panic!() };
        let PatternElement::Triple(triple) = &elements[0] else { panic!() };
        assert_eq!(triple.subject, named("http://example.org/base/a"));
        assert_eq!(triple.predicate, named("http://example.org/base/#b"));
    }

    #[test]
    fn paths_are_expanded() {
        let query = q("SELECT * { ?s <p>/^<q> ?o . ?s <r>* ?z . ?s !(<a>|^<b>) ?w }");
        let GraphPattern::Bgp(elements) = &query.select.pattern else { panic!() };
        assert_eq!(elements.len(), 4);
        assert!(matches!(&elements[0], PatternElement::Triple(t) if t.subject == var("s")));
        assert!(matches!(&elements[1], PatternElement::Triple(t) if t.subject == var("o")));
        assert!(matches!(&elements[2], PatternElement::Path { path: PropertyPath::ZeroOrMore(_), .. }));
        assert!(matches!(
            &elements[3],
            PatternElement::Path { path: PropertyPath::NegatedPropertySet { forward, backward }, .. }
                if forward.len() == 1 && backward.len() == 1
        ));
        assert_eq!(query.select.projection, ["s", "o", "z", "w"]);
    }

    #[test]
    fn rdf12_syntax() {
        let query = q("SELECT * { << ?s <p> ?o ~ ?r >> <q> 1 . ?a <b> <<( ?x <y> 'z'@en--ltr )>> {| <c> ?d |} }");
        let GraphPattern::Bgp(elements) = &query.select.pattern else { panic!() };
        assert_eq!(elements.len(), 5);
        let PatternElement::Triple(first) = &elements[0] else { panic!() };
        assert_eq!(first.subject, var("r"));
        assert_eq!(first.predicate, named(rdf::REIFIES));
        assert!(matches!(first.object, TermPattern::Triple(_)));
        assert_eq!(query.select.projection, ["r", "s", "o", "a", "x", "d"]);
        q("VERSION \"1.2\" SELECT * { ?s ?p ?o ~ <r> ~ _:b {| <a> <b> |} {| <c> <d> |} }");
        q("SELECT (<<( ?s <p> 1 )>> AS ?t) (!!true AS ?b) { ?s ?p ?o }");
        bad("SELECT * { ?s <p>* ?o {| <a> <b> |} }");
    }

    #[test]
    fn aggregates_and_scope() {
        let query = q("SELECT ?g (COUNT(DISTINCT ?x) AS ?c) (SUM(?x)/?c AS ?m) { ?g <p> ?x } GROUP BY ?g HAVING (COUNT(*) > 1) ORDER BY DESC(?c) LIMIT 3 OFFSET 1");
        let group = query.select.group.as_ref().unwrap();
        assert_eq!(group.keys.len(), 1);
        assert_eq!(group.aggregates.len(), 3);
        assert_eq!(query.select.extends.len(), 2);
        assert_eq!((query.select.limit, query.select.offset), (Some(3), 1));
        assert!(query.select.order_by[0].descending);
        bad("SELECT ?x (COUNT(*) AS ?c) { ?x <p> ?y } GROUP BY ?y");
        bad("SELECT * { ?x <p> ?y } GROUP BY ?y");
        bad("SELECT (?x + 1 AS ?x) { ?x <p> ?y }");
        bad("SELECT * { ?x <p> ?y BIND(1 AS ?y) }");
        bad("SELECT * { ?x <p> ?y FILTER(COUNT(?x) > 1) }");
        bad("SELECT (COUNT(SUM(?x)) AS ?c) { ?x <p> ?y }");
        q("SELECT * { ?x <p> ?y { BIND(1 AS ?z) } BIND(2 AS ?w) }");
    }

    #[test]
    fn blank_node_scoping() {
        q("SELECT * { _:a <p> ?x . FILTER(?x > 1) _:a <q> ?y }");
        bad("SELECT * { _:a <p> ?x OPTIONAL { ?x <q> ?z } _:a <q> ?y }");
        bad("SELECT * { _:a <p> ?x { _:a <q> ?y } }");
        q("CONSTRUCT { _:a <p> ?x . _:a <q> [ <r> ?x ] } WHERE { ?x <p> ?y }");
        let query = q("SELECT * { [] <p> [ <q> ?x ] ; <r> ( 1 ?y ) }");
        assert_eq!(query.select.projection, ["x", "y"]);
    }

    #[test]
    fn syntax_errors() {
        for text in [
            "SELECT",
            "SELECT * { ?s ?p }",
            "SELECT * { ?s ?p ?o ?a ?b ?c }",
            "SELECT * { ?s ?p ?o . . }",
            "SELECT * { ?s ex:p ?o }",
            "SELECT * { ?s ?p ?o } LIMIT -1",
            "SELECT * { VALUES (?a ?a) { (1 2) } }",
            "SELECT * { VALUES (?a ?b) { (1) } }",
            "SELECT * { ?s ?p ?o } garbage",
            "SELECT * { FILTER ?x }",
            "ASK { ?s ?p \"a\"@12 }",
        ] {
            bad(text);
        }
    }

    #[test]
    fn other_forms() {
        let query = q("CONSTRUCT WHERE { ?s <p> ?o }");
        assert!(matches!(&query.form, QueryForm::Construct(t) if t.len() == 1));
        let query = q("DESCRIBE <x> ?y FROM <g> FROM NAMED <h> { ?y <p> 1 }");
        assert!(matches!(&query.form, QueryForm::Describe(r) if r.len() == 2));
        let dataset = query.dataset.unwrap();
        assert_eq!(dataset.default[0].as_str(), "http://example.org/base/g");
        assert_eq!(dataset.named.len(), 1);
        assert!(matches!(q("ASK { }").form, QueryForm::Ask));
        let query = q("SELECT ?x { { SELECT ?x (MAX(?v) AS ?m) { ?x <p> ?v } GROUP BY ?x } } VALUES ?x { <a> UNDEF }");
        assert!(matches!(query.select.pattern, GraphPattern::SubSelect(_)));
        assert_eq!(query.select.values.unwrap().1.len(), 2);
    }

    #[test]
    fn updates() {
        let update = parse_update(
            "PREFIX : <http://e/> INSERT DATA { :s :p 1 . GRAPH :g { _:b :q -2.5 } } ;\n\
             DELETE { ?s :p ?o } INSERT { GRAPH ?g { ?s :p2 ?o } } USING :g1 WHERE { ?s :p ?o } ;\n\
             WITH :g DELETE { ?s ?p ?o } WHERE { ?s ?p ?o } ; DELETE WHERE { GRAPH ?g { ?s :p ?o } } ;\n\
             LOAD SILENT <http://e/doc> INTO GRAPH :g ; CLEAR ALL ; DROP SILENT GRAPH :g ; CREATE GRAPH :g ;\n\
             COPY DEFAULT TO :g ; MOVE GRAPH :a TO DEFAULT ; ADD :a TO :b ; DELETE DATA { :s :p :o }",
            None,
        )
        .unwrap();
        assert_eq!(update.operations.len(), 12);
        assert!(matches!(&update.operations[0].0, UpdateOperation::InsertData(quads) if quads.len() == 2));
        assert!(matches!(
            &update.operations[3].0,
            UpdateOperation::DeleteInsert { pattern: GraphPattern::Graph { .. }, .. }
        ));
        for text in [
            "INSERT DATA { ?s <p> <o> }",
            "DELETE DATA { _:b <p> <o> }",
            "DELETE { _:b <p> ?o } WHERE { ?s <p> ?o }",
            "DELETE WHERE { _:b <p> ?o }",
            "INSERT DATA { <s> <p> <o> } garbage",
            "CREATE <g>",
        ] {
            assert!(parse_update(text, None).is_err(), "devrait être rejetée : {text}");
        }
        assert!(parse_update("", None).unwrap().operations.is_empty());
    }
}
