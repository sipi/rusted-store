//! Algèbre SPARQL : la forme produite par l'analyseur syntaxique.
//!
//! L'analyseur applique directement les règles de traduction de la spécification
//! (SPARQL 1.2, § 18.2) : les groupes deviennent des jointures, `OPTIONAL` un
//! `LeftJoin`, les filtres remontent au niveau de leur groupe, les chemins simples sont
//! développés en motifs de triplets, les agrégats sont remplacés par des variables
//! internes. Les variables sont encore désignées par leur nom ; le planificateur leur
//! attribue des emplacements.

use rusted_model::{Literal, NamedNode, Term};
use std::collections::HashSet;

/// Nom de variable, sans `?`. Les variables internes ont un nom qu'aucune variable
/// SPARQL ne peut porter : `_:x` (nœud anonyme d'un motif), `#…` (variable engendrée).
pub type Var = String;

/// Vrai pour une variable interne, invisible de `SELECT *`.
pub fn is_hidden(variable: &str) -> bool {
    variable.starts_with('#') || variable.starts_with("_:")
}

/// Terme d'un motif ou d'un gabarit.
#[derive(Debug, Clone, PartialEq)]
pub enum TermPattern {
    Variable(Var),
    NamedNode(NamedNode),
    Literal(Literal),
    /// Nœud anonyme : uniquement dans les gabarits (`CONSTRUCT`, `INSERT`) et les
    /// données ; dans un motif, les nœuds anonymes sont des variables internes.
    BlankNode(String),
    /// Terme-triplet.
    Triple(Box<TriplePattern>),
}

impl TermPattern {
    pub fn is_variable(&self) -> bool {
        matches!(self, TermPattern::Variable(_))
    }

    /// Ajoute à `out` les variables du terme.
    pub fn collect_variables(&self, out: &mut VarList) {
        match self {
            TermPattern::Variable(v) => {
                out.push(v);
            }
            TermPattern::Triple(t) => t.collect_variables(out),
            _ => {}
        }
    }

    /// Vrai si le terme contient un nœud anonyme.
    pub fn has_blank_node(&self) -> bool {
        match self {
            TermPattern::BlankNode(_) => true,
            TermPattern::Triple(t) => {
                t.subject.has_blank_node() || t.predicate.has_blank_node() || t.object.has_blank_node()
            }
            _ => false,
        }
    }

    /// Terme constant correspondant, si le motif ne contient ni variable ni nœud
    /// anonyme.
    pub fn to_ground_term(&self) -> Option<Term> {
        match self {
            TermPattern::NamedNode(n) => Some(Term::NamedNode(n.clone())),
            TermPattern::Literal(l) => Some(Term::Literal(l.clone())),
            TermPattern::Triple(t) => {
                let subject = t.subject.to_ground_term()?.into_subject()?;
                let predicate = match &t.predicate {
                    TermPattern::NamedNode(n) => n.clone(),
                    _ => return None,
                };
                let object = t.object.to_ground_term()?;
                Some(Term::Triple(Box::new(rusted_model::Triple { subject, predicate, object })))
            }
            _ => None,
        }
    }
}

impl From<Term> for TermPattern {
    fn from(term: Term) -> Self {
        match term {
            Term::NamedNode(n) => TermPattern::NamedNode(n),
            Term::BlankNode(b) => TermPattern::BlankNode(b.as_str().to_owned()),
            Term::Literal(l) => TermPattern::Literal(l),
            Term::Triple(t) => TermPattern::Triple(Box::new(TriplePattern {
                subject: Term::from(t.subject).into(),
                predicate: TermPattern::NamedNode(t.predicate),
                object: t.object.into(),
            })),
        }
    }
}

/// Liste de variables sans doublon, dans l'ordre de première apparition.
///
/// Les petites listes — le cas courant — se parcourent ; au-delà, un index évite que
/// la collecte des variables d'un grand motif ne devienne quadratique.
#[derive(Debug, Clone, Default)]
pub struct VarList {
    order: Vec<Var>,
    index: Option<HashSet<Var>>,
}

impl VarList {
    /// Taille à partir de laquelle la liste est indexée.
    const INDEXED_FROM: usize = 16;

    pub fn new() -> Self {
        Self::default()
    }

    /// Ajoute la variable si elle est absente ; renvoie `true` si elle l'était.
    pub fn push(&mut self, variable: &str) -> bool {
        if self.contains(variable) {
            return false;
        }
        if self.index.is_none() && self.order.len() >= Self::INDEXED_FROM {
            self.index = Some(self.order.iter().cloned().collect());
        }
        if let Some(index) = &mut self.index {
            index.insert(variable.to_owned());
        }
        self.order.push(variable.to_owned());
        true
    }

    pub fn contains(&self, variable: &str) -> bool {
        match &self.index {
            Some(index) => index.contains(variable),
            None => self.order.iter().any(|v| v == variable),
        }
    }

    pub fn extend<'a>(&mut self, variables: impl IntoIterator<Item = &'a Var>) {
        for variable in variables {
            self.push(variable);
        }
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Var> {
        self.order.iter()
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn as_slice(&self) -> &[Var] {
        &self.order
    }

    pub fn into_vec(self) -> Vec<Var> {
        self.order
    }
}

/// Motif de triplet.
#[derive(Debug, Clone, PartialEq)]
pub struct TriplePattern {
    pub subject: TermPattern,
    pub predicate: TermPattern,
    pub object: TermPattern,
}

impl TriplePattern {
    pub fn collect_variables(&self, out: &mut VarList) {
        self.subject.collect_variables(out);
        self.predicate.collect_variables(out);
        self.object.collect_variables(out);
    }
}

/// Motif de quad d'un gabarit de mise à jour ; `graph` absent désigne le graphe par
/// défaut (ou celui de la clause `WITH`).
#[derive(Debug, Clone, PartialEq)]
pub struct QuadPattern {
    pub triple: TriplePattern,
    pub graph: Option<TermPattern>,
}

/// Chemin de propriétés (les séquences et inverses de premier niveau sont déjà
/// développés par l'analyseur).
#[derive(Debug, Clone, PartialEq)]
pub enum PropertyPath {
    Link(NamedNode),
    Inverse(Box<PropertyPath>),
    Sequence(Box<PropertyPath>, Box<PropertyPath>),
    Alternative(Box<PropertyPath>, Box<PropertyPath>),
    ZeroOrMore(Box<PropertyPath>),
    OneOrMore(Box<PropertyPath>),
    ZeroOrOne(Box<PropertyPath>),
    /// `!(p1 | … | ^q1 | …)`.
    NegatedPropertySet { forward: Vec<NamedNode>, backward: Vec<NamedNode> },
}

/// Élément d'un motif de base.
#[derive(Debug, Clone, PartialEq)]
pub enum PatternElement {
    Triple(TriplePattern),
    Path { subject: TermPattern, path: PropertyPath, object: TermPattern },
}

impl PatternElement {
    pub fn collect_variables(&self, out: &mut VarList) {
        match self {
            PatternElement::Triple(t) => t.collect_variables(out),
            PatternElement::Path { subject, object, .. } => {
                subject.collect_variables(out);
                object.collect_variables(out);
            }
        }
    }
}

/// Motif de graphe.
#[derive(Debug, Clone, PartialEq)]
pub enum GraphPattern {
    /// Groupe vide : la solution de contexte (une solution sans liaison hors `EXISTS`).
    Unit,
    Bgp(Vec<PatternElement>),
    Join(Box<GraphPattern>, Box<GraphPattern>),
    LeftJoin { left: Box<GraphPattern>, right: Box<GraphPattern>, expression: Option<Expression> },
    Filter { expression: Expression, inner: Box<GraphPattern> },
    Union(Box<GraphPattern>, Box<GraphPattern>),
    /// `GRAPH nom { … }` : `name` est une variable ou une IRI.
    Graph { name: TermPattern, inner: Box<GraphPattern> },
    Extend { inner: Box<GraphPattern>, variable: Var, expression: Expression },
    Minus(Box<GraphPattern>, Box<GraphPattern>),
    Values { variables: Vec<Var>, rows: Vec<Vec<Option<Term>>> },
    Service { name: TermPattern, inner: Box<GraphPattern>, silent: bool, query: String },
    SubSelect(Box<Select>),
}

impl GraphPattern {
    /// Variables « dans la portée » du motif (SPARQL § 18.2.1), internes comprises.
    pub fn collect_in_scope(&self, out: &mut VarList) {
        match self {
            GraphPattern::Unit => {}
            GraphPattern::Bgp(elements) => elements.iter().for_each(|e| e.collect_variables(out)),
            GraphPattern::Join(a, b) | GraphPattern::Union(a, b) => {
                a.collect_in_scope(out);
                b.collect_in_scope(out);
            }
            GraphPattern::LeftJoin { left, right, .. } => {
                left.collect_in_scope(out);
                right.collect_in_scope(out);
            }
            GraphPattern::Filter { inner, .. } => inner.collect_in_scope(out),
            GraphPattern::Graph { name, inner } => {
                name.collect_variables(out);
                inner.collect_in_scope(out);
            }
            GraphPattern::Extend { inner, variable, .. } => {
                inner.collect_in_scope(out);
                out.push(variable);
            }
            GraphPattern::Minus(a, _) => a.collect_in_scope(out),
            GraphPattern::Values { variables, .. } => out.extend(variables),
            GraphPattern::Service { name, inner, .. } => {
                name.collect_variables(out);
                inner.collect_in_scope(out);
            }
            GraphPattern::SubSelect(select) => out.extend(&select.projection),
        }
    }

    /// Variables visibles (non internes) dans la portée du motif, dans l'ordre de
    /// première apparition.
    pub fn visible_variables(&self) -> Vec<Var> {
        let mut all = VarList::new();
        self.collect_in_scope(&mut all);
        all.into_vec().into_iter().filter(|v| !is_hidden(v)).collect()
    }
}

/// Fonction d'agrégation.
#[derive(Debug, Clone, PartialEq)]
pub enum AggregateFunction {
    Count,
    Sum,
    Min,
    Max,
    Avg,
    Sample,
    GroupConcat { separator: String },
}

/// Agrégat : `expression` absente pour `COUNT(*)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Aggregate {
    pub function: AggregateFunction,
    pub expression: Option<Expression>,
    pub distinct: bool,
}

/// Regroupement : clés (variable liée, expression éventuelle) et agrégats calculés.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Group {
    pub keys: Vec<(Var, Option<Expression>)>,
    pub aggregates: Vec<(Var, Aggregate)>,
}

/// Critère de tri.
#[derive(Debug, Clone, PartialEq)]
pub struct OrderExpression {
    pub expression: Expression,
    pub descending: bool,
}

/// Requête `SELECT` traduite (requête principale ou sous-requête). Les étapes
/// s'appliquent dans l'ordre : motif, regroupement, `HAVING`, `VALUES` final,
/// expressions projetées, tri, projection, `DISTINCT`, tranche.
#[derive(Debug, Clone, PartialEq)]
pub struct Select {
    pub pattern: GraphPattern,
    pub group: Option<Group>,
    pub having: Option<Expression>,
    pub values: Option<(Vec<Var>, Vec<Vec<Option<Term>>>)>,
    pub extends: Vec<(Var, Expression)>,
    pub order_by: Vec<OrderExpression>,
    pub projection: Vec<Var>,
    pub distinct: bool,
    pub reduced: bool,
    pub offset: usize,
    pub limit: Option<usize>,
}

impl Select {
    pub fn new(pattern: GraphPattern) -> Self {
        Self {
            pattern,
            group: None,
            having: None,
            values: None,
            extends: Vec::new(),
            order_by: Vec::new(),
            projection: Vec::new(),
            distinct: false,
            reduced: false,
            offset: 0,
            limit: None,
        }
    }
}

/// Comparaison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

/// Opération arithmétique.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arithmetic {
    Add,
    Subtract,
    Multiply,
    Divide,
}

/// Fonction prédéfinie ou d'extension.
#[derive(Debug, Clone, PartialEq)]
pub enum Function {
    Str,
    Lang,
    LangMatches,
    LangDir,
    Datatype,
    Iri,
    BNode,
    Rand,
    Abs,
    Ceil,
    Floor,
    Round,
    Concat,
    SubStr,
    StrLen,
    Replace,
    UCase,
    LCase,
    EncodeForUri,
    Contains,
    StrStarts,
    StrEnds,
    StrBefore,
    StrAfter,
    Year,
    Month,
    Day,
    Hours,
    Minutes,
    Seconds,
    Timezone,
    Tz,
    Now,
    Uuid,
    StrUuid,
    Md5,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
    StrLang,
    StrLangDir,
    StrDt,
    SameTerm,
    IsIri,
    IsBlank,
    IsLiteral,
    IsNumeric,
    HasLang,
    HasLangDir,
    Regex,
    IsTriple,
    Triple,
    Subject,
    Predicate,
    Object,
    /// Fonction désignée par une IRI : conversions `xsd:…` et extensions.
    Custom(NamedNode),
}

/// Expression.
#[derive(Debug, Clone, PartialEq)]
pub enum Expression {
    Variable(Var),
    Term(Term),
    Or(Box<Expression>, Box<Expression>),
    And(Box<Expression>, Box<Expression>),
    Not(Box<Expression>),
    Compare(Comparison, Box<Expression>, Box<Expression>),
    In(Box<Expression>, Vec<Expression>),
    Arithmetic(Arithmetic, Box<Expression>, Box<Expression>),
    UnaryPlus(Box<Expression>),
    UnaryMinus(Box<Expression>),
    Exists(Box<GraphPattern>),
    Bound(Var),
    If(Box<Expression>, Box<Expression>, Box<Expression>),
    Coalesce(Vec<Expression>),
    Call(Function, Vec<Expression>),
}

impl Expression {
    /// Applique `f` à chaque sous-expression directe.
    pub fn for_each_child<'a>(&'a self, f: &mut dyn FnMut(&'a Expression)) {
        match self {
            Expression::Variable(_) | Expression::Term(_) | Expression::Exists(_) | Expression::Bound(_) => {}
            Expression::Or(a, b)
            | Expression::And(a, b)
            | Expression::Compare(_, a, b)
            | Expression::Arithmetic(_, a, b) => {
                f(a);
                f(b);
            }
            Expression::Not(a) | Expression::UnaryPlus(a) | Expression::UnaryMinus(a) => f(a),
            Expression::In(a, list) => {
                f(a);
                list.iter().for_each(f);
            }
            Expression::If(a, b, c) => {
                f(a);
                f(b);
                f(c);
            }
            Expression::Coalesce(list) | Expression::Call(_, list) => list.iter().for_each(f),
        }
    }

    /// Ajoute à `out` les variables mentionnées directement par l'expression (hors
    /// motifs `EXISTS`).
    pub fn collect_variables(&self, out: &mut VarList) {
        match self {
            Expression::Variable(v) | Expression::Bound(v) => {
                out.push(v);
            }
            other => other.for_each_child(&mut |child| child.collect_variables(out)),
        }
    }
}

/// Forme de la requête.
#[derive(Debug, Clone, PartialEq)]
pub enum QueryForm {
    Select,
    Ask,
    /// Gabarit de triplets (nœuds anonymes admis).
    Construct(Vec<TriplePattern>),
    /// Ressources à décrire : variables ou IRI.
    Describe(Vec<TermPattern>),
}

/// Clauses `FROM` et `FROM NAMED`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct QueryDataset {
    pub default: Vec<NamedNode>,
    pub named: Vec<NamedNode>,
}

/// Taille d'une requête, mesurée par l'analyseur.
///
/// La planification et l'évaluation sont récursives : la pile qu'elles consomment
/// croît avec la hauteur de l'arbre de la requête et avec le nombre de ses motifs (un
/// motif de base de *n* triplets s'évalue par *n* appels emboîtés). L'analyseur borne
/// l'une et l'autre ([`MAX_HEIGHT`], [`MAX_ELEMENTS`]) ; cette mesure permet à
/// l'appelant de prévoir la pile nécessaire (voir [`crate::with_stack`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Complexity {
    /// Hauteur de l'arbre syntaxique : imbrications et chaînes d'opérateurs.
    pub height: u32,
    /// Nombre de motifs : triplets, chemins et éléments de groupe (`OPTIONAL`,
    /// `BIND`, sous-requêtes…). Les données (`INSERT DATA`, `VALUES`) et les gabarits
    /// n'en font pas partie.
    pub elements: u32,
    /// Mémoire que coûte la requête elle-même, estimée en octets : son texte, ses
    /// unités lexicales, son arbre, ses IRI développées et, si son évaluation demande
    /// un fil d'exécution dédié, la pile de ce fil. Elle est comptée dans le plafond
    /// de mémoire de l'évaluation.
    pub bytes: u64,
}

/// Imbrication maximale des constructions d'une requête (groupes, parenthèses,
/// appels, termes-triplets…).
pub const MAX_NESTING: usize = 128;
/// Hauteur maximale de l'arbre d'une requête, chaînes d'opérateurs comprises
/// (`OPTIONAL` successifs, additions en série…).
pub const MAX_HEIGHT: usize = 1024;
/// Nombre maximal de motifs d'une requête ou d'une opération de mise à jour.
pub const MAX_ELEMENTS: usize = 100_000;

impl Complexity {
    /// Pile qu'une requête vide suffit à consommer.
    const BASE_STACK: usize = 48 << 10;
    /// Pile consommée par niveau de l'arbre (mesure : jusqu'à 3,2 Kio).
    const STACK_PER_LEVEL: usize = 4 << 10;
    /// Pile consommée par motif (mesure : 1,5 Kio par motif de triplet).
    const STACK_PER_ELEMENT: usize = 2 << 10;

    /// Majorant de la pile nécessaire à la planification et à l'évaluation, en octets.
    pub fn stack_bytes(&self) -> usize {
        Self::BASE_STACK
            + self.height as usize * Self::STACK_PER_LEVEL
            + self.elements as usize * Self::STACK_PER_ELEMENT
    }

    /// La plus grande des deux mesures, composante par composante.
    pub fn max(self, other: Complexity) -> Complexity {
        Complexity {
            height: self.height.max(other.height),
            elements: self.elements.max(other.elements),
            bytes: self.bytes.max(other.bytes),
        }
    }

    /// Vérifie que la requête elle-même tient sous le plafond de mémoire `limit`.
    pub fn check_memory(&self, limit: Option<u64>) -> Result<(), crate::error::EvalError> {
        match limit {
            Some(limit) if self.bytes > limit => Err(crate::error::EvalError::MemoryLimit),
            _ => Ok(()),
        }
    }
}

/// Requête analysée.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub form: QueryForm,
    pub select: Select,
    pub dataset: Option<QueryDataset>,
    pub base_iri: Option<String>,
    /// Taille de la requête (voir [`Complexity`]).
    pub complexity: Complexity,
}

/// Graphes visés par `CLEAR` et `DROP`.
#[derive(Debug, Clone, PartialEq)]
pub enum GraphTarget {
    Default,
    Named(NamedNode),
    AllNamed,
    All,
}

/// Opération de mise à jour.
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateOperation {
    /// Quads sans variable (nœuds anonymes admis).
    InsertData(Vec<QuadPattern>),
    /// Quads sans variable ni nœud anonyme.
    DeleteData(Vec<QuadPattern>),
    DeleteInsert {
        delete: Vec<QuadPattern>,
        insert: Vec<QuadPattern>,
        with: Option<NamedNode>,
        using: Option<QueryDataset>,
        pattern: GraphPattern,
    },
    Load { silent: bool, source: NamedNode, destination: Option<NamedNode> },
    Clear { silent: bool, target: GraphTarget },
    Drop { silent: bool, target: GraphTarget },
    Create { silent: bool, graph: NamedNode },
    /// `ADD`, `MOVE` ou `COPY` : graphes source et destination (`None` = graphe par
    /// défaut).
    Transfer { kind: TransferKind, silent: bool, source: Option<NamedNode>, destination: Option<NamedNode> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferKind {
    Add,
    Move,
    Copy,
}

/// Requête de mise à jour : opérations exécutées dans l'ordre, chacune avec l'IRI de
/// base en vigueur à l'endroit où elle est écrite.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Update {
    pub operations: Vec<(UpdateOperation, Option<String>)>,
    /// Taille de la plus grande opération (voir [`Complexity`]).
    pub complexity: Complexity,
}
