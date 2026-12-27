//! Planification : de l'algèbre produite par l'analyseur au plan exécuté par
//! l'évaluateur.
//!
//! Le planificateur attribue un emplacement à chaque variable, encode les constantes,
//! ordonne les motifs de base d'après les statistiques des index, descend les filtres
//! au plus près des motifs qui lient leurs variables, et décide des sous-motifs qui
//! doivent être évalués isolément.
//!
//! L'évaluateur transmet les liaisons de gauche à droite (une jointure évalue son
//! opérande droit pour chaque solution du gauche). Cette transmission n'est correcte
//! que si l'opérande ne peut pas observer la différence avec une évaluation
//! indépendante suivie d'une jointure : quand ce n'est pas garanti (variable du
//! contexte seulement « possible » dans un `OPTIONAL`, un `MINUS`, un filtre…), le
//! sous-motif est isolé : il est évalué sans le contexte, matérialisé, puis joint.

use crate::algebra::{
    AggregateFunction, Arithmetic, Comparison, Expression, Function, GraphPattern, PatternElement,
    PropertyPath, Select, TermPattern, TriplePattern, VarList,
};
use crate::entailment::{Entailment, Views};
use crate::error::EvalError;
use crate::eval::Dataset;
use crate::regex::Regex;
use rusted_model::vocab::xsd;
use rusted_inference::datatype::{Interpretation, Recognized, interpret};
use rusted_storage::hash::FastMap;
use rusted_storage::id::{self, Id};
use rusted_storage::{GraphSelector, State, TermDict};
use std::rc::Rc;
use std::time::Instant;

/// Emplacement d'une variable dans une ligne de solution.
pub type Slot = usize;

/// Ensemble d'emplacements.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct VarSet {
    bits: Vec<u64>,
}

impl VarSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, slot: Slot) {
        let word = slot / 64;
        if self.bits.len() <= word {
            self.bits.resize(word + 1, 0);
        }
        self.bits[word] |= 1 << (slot % 64);
    }

    pub fn contains(&self, slot: Slot) -> bool {
        self.bits.get(slot / 64).is_some_and(|w| w & (1 << (slot % 64)) != 0)
    }

    pub fn extend(&mut self, other: &VarSet) {
        if self.bits.len() < other.bits.len() {
            self.bits.resize(other.bits.len(), 0);
        }
        for (w, o) in self.bits.iter_mut().zip(&other.bits) {
            *w |= o;
        }
    }

    pub fn union(&self, other: &VarSet) -> VarSet {
        let mut out = self.clone();
        out.extend(other);
        out
    }

    pub fn intersection(&self, other: &VarSet) -> VarSet {
        VarSet { bits: self.bits.iter().zip(&other.bits).map(|(a, b)| a & b).collect() }
    }

    pub fn difference(&self, other: &VarSet) -> VarSet {
        VarSet {
            bits: self
                .bits
                .iter()
                .enumerate()
                .map(|(i, a)| a & !other.bits.get(i).copied().unwrap_or(0))
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.bits.iter().all(|w| *w == 0)
    }

    pub fn intersects(&self, other: &VarSet) -> bool {
        self.bits.iter().zip(&other.bits).any(|(a, b)| a & b != 0)
    }

    pub fn is_subset(&self, other: &VarSet) -> bool {
        self.bits.iter().enumerate().all(|(i, a)| a & !other.bits.get(i).copied().unwrap_or(0) == 0)
    }

    pub fn iter(&self) -> impl Iterator<Item = Slot> + '_ {
        self.bits.iter().enumerate().flat_map(|(i, w)| {
            let mut word = *w;
            std::iter::from_fn(move || {
                if word == 0 {
                    return None;
                }
                let bit = word.trailing_zeros() as usize;
                word &= word - 1;
                Some(i * 64 + bit)
            })
        })
    }

    pub fn to_vec(&self) -> Vec<Slot> {
        self.iter().collect()
    }

    /// Mémoire occupée par l'ensemble, en octets.
    fn bytes(&self) -> u64 {
        (self.bits.capacity() * std::mem::size_of::<u64>()) as u64
    }

    /// L'ensemble a-t-il un élément commun avec `with` qui ne soit pas dans `without` ?
    /// (Mot à mot : sans parcours des éléments.)
    fn intersects_outside(&self, with: &VarSet, without: &VarSet) -> bool {
        self.bits
            .iter()
            .zip(&with.bits)
            .enumerate()
            .any(|(i, (a, b))| a & b & !without.bits.get(i).copied().unwrap_or(0) != 0)
    }
}

/// Terme d'un motif planifié.
#[derive(Debug, Clone)]
pub enum PTerm {
    Const(Id),
    Var(Slot),
    /// Terme-triplet contenant au moins une variable.
    Triple(Box<[PTerm; 3]>),
}

impl PTerm {
    fn all_bound(&self, bound: &VarSet) -> bool {
        match self {
            PTerm::Const(_) => true,
            PTerm::Var(slot) => bound.contains(*slot),
            PTerm::Triple(parts) => parts.iter().all(|p| p.all_bound(bound)),
        }
    }

    /// Ajoute à `out` les emplacements du terme, sans doublon.
    fn slots(&self, out: &mut Vec<Slot>) {
        match self {
            PTerm::Const(_) => {}
            PTerm::Var(slot) => {
                if !out.contains(slot) {
                    out.push(*slot);
                }
            }
            PTerm::Triple(parts) => parts.iter().for_each(|p| p.slots(out)),
        }
    }
}

/// Chemin de propriétés planifié.
#[derive(Debug, Clone)]
pub enum PPath {
    Link(Id),
    Inverse(Box<PPath>),
    Sequence(Box<PPath>, Box<PPath>),
    Alternative(Box<PPath>, Box<PPath>),
    ZeroOrMore(Box<PPath>),
    OneOrMore(Box<PPath>),
    ZeroOrOne(Box<PPath>),
    Negated { forward: Vec<Id>, backward: Vec<Id> },
}

/// Étape d'un motif de base, dans l'ordre d'exécution.
#[derive(Debug, Clone)]
pub enum Step {
    Triple { s: PTerm, p: PTerm, o: PTerm },
    Path { s: PTerm, path: PPath, o: PTerm },
    Filter(Expr),
}

impl Step {
    /// Emplacements des variables de l'étape, sans doublon.
    fn slots(&self) -> Vec<Slot> {
        let mut out = Vec::new();
        match self {
            Step::Triple { s, p, o } => {
                s.slots(&mut out);
                p.slots(&mut out);
                o.slots(&mut out);
            }
            Step::Path { s, o, .. } => {
                s.slots(&mut out);
                o.slots(&mut out);
            }
            Step::Filter(_) => {}
        }
        out
    }
}

/// Étape candidate de l'ordonnancement d'un motif de base : la moins coûteuse sort la
/// première et, à coût égal, la première dans l'ordre du texte.
struct Candidate {
    cost: f64,
    index: usize,
    version: u32,
}

impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}

impl Eq for Candidate {}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Candidate {
    /// Ordre inversé : `BinaryHeap` rend le plus grand élément.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.cost.total_cmp(&self.cost).then(other.index.cmp(&self.index)).then(other.version.cmp(&self.version))
    }
}

/// Conversions `xsd:…(valeur)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cast {
    String,
    Boolean,
    Integer,
    Decimal,
    Float,
    Double,
    DateTime,
    Date,
    Time,
}

/// Expression planifiée.
#[derive(Debug, Clone)]
pub enum Expr {
    /// Constante ; [`id::NONE`] représente une erreur (variable hors de portée).
    Const(Id),
    Var(Slot),
    /// Variable lue dans la solution de contexte d'un `EXISTS`.
    FrameVar(Slot),
    Bound(Slot),
    BoundFrame(Slot),
    Or(Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Compare(Comparison, Box<Expr>, Box<Expr>),
    In(Box<Expr>, Vec<Expr>),
    Arithmetic(Arithmetic, Box<Expr>, Box<Expr>),
    UnaryPlus(Box<Expr>),
    UnaryMinus(Box<Expr>),
    Exists(Box<ExistsPlan>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    Coalesce(Vec<Expr>),
    Call(Function, Vec<Expr>),
    Cast(Cast, Box<Expr>),
    /// `REGEX` dont le motif et les drapeaux sont constants.
    Regex(Box<Expr>, Rc<Regex>),
    /// `REPLACE` dont le motif et les drapeaux sont constants ; le booléen indique un
    /// remplacement littéral (drapeau `q`).
    Replace(Box<Expr>, Rc<Regex>, Box<Expr>, bool),
}

/// Motif d'un `EXISTS`.
#[derive(Debug, Clone)]
pub struct ExistsPlan {
    pub pattern: Node,
    /// Emplacements liés par le contexte d'évaluation mais absents de la solution
    /// testée : ils reprennent la valeur de la solution de contexte englobante.
    pub hide: Vec<Slot>,
    /// Emplacements de la solution de contexte englobante que la solution testée ne
    /// contient plus (après un regroupement) : ils sont effacés.
    pub clear: Vec<Slot>,
}

/// Agrégat planifié.
#[derive(Debug, Clone)]
pub struct AggPlan {
    pub function: AggregateFunction,
    pub expr: Option<Expr>,
    pub distinct: bool,
}

#[derive(Debug, Clone)]
pub struct GroupPlan {
    pub keys: Vec<(Slot, Option<Expr>)>,
    pub aggregates: Vec<(Slot, AggPlan)>,
    /// Variables du motif groupé, pour `COUNT(DISTINCT *)`.
    pub pattern_slots: Vec<Slot>,
}

#[derive(Debug, Clone)]
pub struct SelectPlan {
    pub pattern: Node,
    pub group: Option<GroupPlan>,
    pub having: Option<Expr>,
    pub values: Option<(Vec<Slot>, Vec<Vec<Id>>)>,
    pub extends: Vec<(Slot, Expr)>,
    pub order_by: Vec<(Expr, bool)>,
    pub projection: Vec<Slot>,
    pub distinct: bool,
    pub offset: usize,
    pub limit: Option<usize>,
    /// Variables internes d'une sous-requête, masquées à l'émission.
    pub hide_on_emit: Vec<Slot>,
}

/// Sous-motif évalué sans son contexte, matérialisé, puis joint.
#[derive(Debug, Clone)]
pub struct IsolatedPlan {
    pub inner: Node,
    /// Emplacements du contexte à masquer pendant l'évaluation.
    pub hide: Vec<Slot>,
    /// Colonnes de la table matérialisée.
    pub columns: Vec<Slot>,
    /// Positions, dans `columns`, des colonnes de la clé de jointure : toujours liées
    /// dans la table comme dans le contexte.
    pub key: Vec<usize>,
    /// Tous les emplacements mentionnés : la table dépend de la solution de contexte
    /// d'un `EXISTS` si l'un d'eux y est lié.
    pub mentioned: Vec<Slot>,
    /// Numéro du cache de la table.
    pub cache: usize,
}

#[derive(Debug, Clone)]
pub enum MinusKind {
    /// Les deux opérandes lient à coup sûr une variable commune : anti-jointure par
    /// évaluation de l'opérande droit pour chaque solution du gauche.
    Correlated,
    /// Cas général : opérande droit matérialisé, test de compatibilité et de domaine
    /// commun pour chaque paire.
    Table { hide: Vec<Slot>, columns: Vec<Slot>, mentioned: Vec<Slot>, cache: usize },
}

#[derive(Debug, Clone)]
pub struct ServicePlan {
    pub name: PTerm,
    pub silent: bool,
    pub query: String,
    /// Variables visibles du motif distant et leurs emplacements.
    pub variables: Vec<(String, Slot)>,
}

/// Nœud du plan.
#[derive(Debug, Clone)]
pub enum Node {
    Unit,
    Bgp(Vec<Step>),
    Join(Box<Node>, Box<Node>),
    LeftJoin { left: Box<Node>, right: Box<Node>, filter: Option<Expr> },
    Filter { expr: Expr, inner: Box<Node> },
    Union(Box<Node>, Box<Node>),
    Graph { name: PTerm, inner: Box<Node> },
    Extend { inner: Box<Node>, slot: Slot, expr: Expr },
    Minus { left: Box<Node>, right: Box<Node>, kind: MinusKind },
    Values { slots: Vec<Slot>, rows: Vec<Vec<Id>> },
    Service(Box<ServicePlan>),
    Select(Box<SelectPlan>),
    Isolated(Box<IsolatedPlan>),
}

/// Terme d'un gabarit (`CONSTRUCT`, `INSERT`, `DELETE`).
#[derive(Debug, Clone)]
pub enum TTerm {
    Const(Id),
    Var(Slot),
    /// Nœud anonyme du gabarit : un nœud neuf par solution.
    BNode(usize),
    Triple(Box<[TTerm; 3]>),
}

#[derive(Default)]
struct Info {
    possible: VarSet,
    certain: VarSet,
    mentioned: VarSet,
}

impl Info {
    /// Mémoire estimée de la fiche d'un nœud : ses trois ensembles, la fiche elle-même
    /// et son entrée dans la table du planificateur.
    fn bytes(&self) -> u64 {
        160 + self.possible.bytes() + self.certain.bytes() + self.mentioned.bytes()
    }
}

/// Étiquettes des nœuds anonymes d'un gabarit, dans l'ordre de première apparition.
#[derive(Default)]
pub struct TemplateLabels {
    index: FastMap<String, usize>,
}

impl TemplateLabels {
    pub fn new() -> Self {
        Self::default()
    }

    /// Nombre d'étiquettes distinctes.
    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// Rang de l'étiquette, attribué à sa première apparition.
    fn rank(&mut self, label: &str) -> usize {
        if let Some(&rank) = self.index.get(label) {
            return rank;
        }
        let rank = self.index.len();
        self.index.insert(label.to_owned(), rank);
        rank
    }
}

#[derive(Clone, Copy)]
enum GraphCtx {
    Default,
    Named(Id),
    AnyNamed,
}

#[derive(Clone, Copy)]
enum Pos {
    Const(Id),
    Bound,
    Free,
}

const SAMPLE_SPAN: usize = 128;
const SAMPLE_STRIDE: usize = 16;

fn conjuncts<'e>(expression: &'e Expression, out: &mut Vec<&'e Expression>) {
    if let Expression::And(a, b) = expression {
        conjuncts(a, out);
        conjuncts(b, out);
    } else {
        out.push(expression);
    }
}

fn has_exists(expression: &Expression) -> bool {
    if matches!(expression, Expression::Exists(_)) {
        return true;
    }
    let mut found = false;
    expression.for_each_child(&mut |child| found |= has_exists(child));
    found
}

/// Planificateur d'une requête.
pub struct Planner<'a> {
    dict: &'a TermDict<'a>,
    state: &'a State,
    dataset: &'a Dataset,
    slots: FastMap<String, Slot>,
    names: Vec<String>,
    pattern_infos: FastMap<usize, Rc<Info>>,
    select_infos: FastMap<usize, Rc<Info>>,
    caches: usize,
    /// Variables que la solution de contexte du `EXISTS` courant peut lier.
    frame_vars: VarSet,
    /// Parmi elles, celles qu'elle lie à coup sûr.
    frame_certain: VarSet,
    /// Variables de contexte perdues par un regroupement.
    dropped_frame_vars: VarSet,
    in_exists: bool,
    graph_ctx: GraphCtx,
    /// Mémoire estimée de ce que la planification retient par nœud : fiches des
    /// motifs et listes d'emplacements du plan. Ces structures portent sur toutes les
    /// variables d'un sous-arbre ; leur taille totale peut croître comme le produit
    /// du nombre de nœuds par le nombre de variables, donc comme le carré de la taille
    /// de la requête. Elles sont comptées dans le plafond de mémoire.
    retained: u64,
    /// Mémoire que la planification peut retenir (ce qui reste du plafond).
    memory_limit: u64,
    /// Échéance de la requête : la planification y est soumise elle aussi.
    deadline: Option<Instant>,
    /// Vrai une fois l'échéance constatée.
    expired: bool,
    /// Travail accompli, en opérations élémentaires estimées, et seuil de la prochaine
    /// consultation de l'heure.
    work: u64,
    next_clock: u64,
    /// Régime D : types de données reconnus. Les littéraux écrits dans les motifs sont
    /// alors ramenés à leur forme canonique, celle des réponses.
    canonical_literals: Option<Recognized>,
    /// Vues des graphes actifs sous inférence : les estimations de cardinalité y
    /// comptent les triplets déduits.
    views: Option<&'a Views<'a>>,
}

/// Travail entre deux consultations de l'heure (de l'ordre de la milliseconde).
const CLOCK_INTERVAL: u64 = 1 << 20;

impl<'a> Planner<'a> {
    pub fn new(dict: &'a TermDict<'a>, state: &'a State, dataset: &'a Dataset) -> Self {
        Self {
            dict,
            state,
            dataset,
            slots: FastMap::default(),
            names: Vec::new(),
            pattern_infos: FastMap::default(),
            select_infos: FastMap::default(),
            caches: 0,
            frame_vars: VarSet::new(),
            frame_certain: VarSet::new(),
            dropped_frame_vars: VarSet::new(),
            in_exists: false,
            graph_ctx: GraphCtx::Default,
            retained: 0,
            memory_limit: u64::MAX,
            deadline: None,
            expired: false,
            work: 0,
            next_clock: CLOCK_INTERVAL,
            canonical_literals: None,
            views: None,
        }
    }

    /// Fixe le régime d'inférence sous lequel le plan sera évalué, et les vues qui
    /// donneront à l'optimiseur le nombre des triplets déduits.
    pub fn set_entailment(&mut self, regime: Option<Entailment>, views: Option<&'a Views<'a>>) {
        let canonical = regime == Some(Entailment::D) && !rusted_inference::mutation::is("sparql:literals-not-canonical");
        self.canonical_literals = canonical.then(|| Entailment::D.recognized());
        self.views = views;
    }

    /// Soumet la planification à une échéance et à un plafond de mémoire (ce qui
    /// reste du plafond de la requête une fois comptée la requête elle-même).
    pub fn set_limits(&mut self, deadline: Option<Instant>, memory_limit: Option<u64>) {
        self.deadline = deadline;
        self.memory_limit = memory_limit.unwrap_or(u64::MAX);
    }

    /// Mémoire estimée de ce que la planification a retenu.
    pub fn memory_bytes(&self) -> u64 {
        self.retained
    }

    /// Échoue si la planification a dépassé son plafond de mémoire ou son échéance.
    pub fn check_limits(&self) -> Result<(), EvalError> {
        if self.retained > self.memory_limit {
            return Err(EvalError::MemoryLimit);
        }
        if self.expired || self.deadline.is_some_and(|deadline| Instant::now() > deadline) {
            return Err(EvalError::Timeout);
        }
        Ok(())
    }

    /// Contrôle fait à chaque nœud visité : vrai si la planification doit s'arrêter,
    /// son plafond de mémoire ou son échéance étant dépassés. L'heure n'est consultée
    /// que de loin en loin ; le travail d'un nœud est compté d'après le nombre de
    /// variables, car les ensembles manipulés en ont la taille.
    fn stopped(&mut self) -> bool {
        if self.expired || self.retained > self.memory_limit {
            return true;
        }
        self.work += 16 + self.names.len() as u64 / 4;
        if self.work >= self.next_clock {
            self.next_clock = self.work + CLOCK_INTERVAL;
            self.expired = self.deadline.is_some_and(|deadline| Instant::now() > deadline);
        }
        self.expired
    }

    /// Échoue si la planification doit s'arrêter (voir [`Planner::stopped`]).
    fn check(&mut self) -> Result<(), EvalError> {
        if !self.stopped() {
            return Ok(());
        }
        Err(if self.retained > self.memory_limit { EvalError::MemoryLimit } else { EvalError::Timeout })
    }

    /// Compte une liste d'emplacements retenue par le plan.
    fn keep(&mut self, slots: Vec<Slot>) -> Vec<Slot> {
        self.retained += (slots.capacity() * std::mem::size_of::<Slot>()) as u64 + 24;
        slots
    }

    /// Emplacement de la variable `name`, créé au besoin.
    pub fn slot(&mut self, name: &str) -> Slot {
        if let Some(&slot) = self.slots.get(name) {
            return slot;
        }
        let slot = self.names.len();
        self.names.push(name.to_owned());
        self.slots.insert(name.to_owned(), slot);
        slot
    }

    /// Nombre d'emplacements attribués.
    pub fn slot_count(&self) -> usize {
        self.names.len()
    }

    /// Nombre de caches de tables matérialisées.
    pub fn cache_count(&self) -> usize {
        self.caches
    }

    fn new_cache(&mut self) -> usize {
        self.caches += 1;
        self.caches - 1
    }

    // ----- analyse des variables -----------------------------------------------------

    fn expr_vars(&mut self, expression: &Expression, out: &mut VarSet) {
        match expression {
            Expression::Variable(v) | Expression::Bound(v) => out.insert(self.slot(v)),
            Expression::Exists(pattern) => {
                let info = self.info(pattern);
                out.extend(&info.mentioned);
            }
            other => other.for_each_child(&mut |child| self.expr_vars(child, out)),
        }
    }

    fn vars_of(&mut self, expression: &Expression) -> VarSet {
        let mut out = VarSet::new();
        self.expr_vars(expression, &mut out);
        out
    }

    fn info(&mut self, pattern: &GraphPattern) -> Rc<Info> {
        let key = pattern as *const GraphPattern as usize;
        if let Some(info) = self.pattern_infos.get(&key) {
            return Rc::clone(info);
        }
        if self.stopped() {
            // Plafond ou échéance dépassés : la planification échouera au prochain
            // nœud ; ne rien calculer ni retenir de plus.
            return Rc::new(Info::default());
        }
        let mut info = Info::default();
        match pattern {
            GraphPattern::Unit => {}
            GraphPattern::Bgp(elements) => {
                let mut names = VarList::new();
                elements.iter().for_each(|e| e.collect_variables(&mut names));
                for name in names.iter() {
                    let slot = self.slot(name);
                    info.possible.insert(slot);
                }
                info.certain = info.possible.clone();
                info.mentioned = info.possible.clone();
            }
            GraphPattern::Join(a, b) => {
                let (a, b) = (self.info(a), self.info(b));
                info.possible = a.possible.union(&b.possible);
                info.certain = a.certain.union(&b.certain);
                info.mentioned = a.mentioned.union(&b.mentioned);
            }
            GraphPattern::LeftJoin { left, right, expression } => {
                let (l, r) = (self.info(left), self.info(right));
                info.possible = l.possible.union(&r.possible);
                info.certain = l.certain.clone();
                info.mentioned = l.mentioned.union(&r.mentioned);
                if let Some(e) = expression {
                    self.expr_vars(e, &mut info.mentioned);
                }
            }
            GraphPattern::Filter { expression, inner } => {
                let i = self.info(inner);
                info.possible = i.possible.clone();
                info.certain = i.certain.clone();
                info.mentioned = i.mentioned.clone();
                self.expr_vars(expression, &mut info.mentioned);
            }
            GraphPattern::Union(a, b) => {
                let (a, b) = (self.info(a), self.info(b));
                info.possible = a.possible.union(&b.possible);
                info.certain = a.certain.intersection(&b.certain);
                info.mentioned = a.mentioned.union(&b.mentioned);
            }
            GraphPattern::Graph { name, inner } => {
                let i = self.info(inner);
                info.possible = i.possible.clone();
                info.certain = i.certain.clone();
                info.mentioned = i.mentioned.clone();
                if let TermPattern::Variable(v) = name {
                    let slot = self.slot(v);
                    info.possible.insert(slot);
                    info.certain.insert(slot);
                    info.mentioned.insert(slot);
                }
            }
            GraphPattern::Extend { inner, variable, expression } => {
                let i = self.info(inner);
                let slot = self.slot(variable);
                info.possible = i.possible.clone();
                info.possible.insert(slot);
                info.certain = i.certain.clone();
                info.mentioned = i.mentioned.clone();
                info.mentioned.insert(slot);
                self.expr_vars(expression, &mut info.mentioned);
            }
            GraphPattern::Minus(a, b) => {
                let (a, b) = (self.info(a), self.info(b));
                info.possible = a.possible.clone();
                info.certain = a.certain.clone();
                info.mentioned = a.mentioned.union(&b.mentioned);
            }
            GraphPattern::Values { variables, rows } => {
                for (i, variable) in variables.iter().enumerate() {
                    let slot = self.slot(variable);
                    info.mentioned.insert(slot);
                    if rows.iter().any(|row| row[i].is_some()) {
                        info.possible.insert(slot);
                    }
                    if rows.iter().all(|row| row[i].is_some()) {
                        info.certain.insert(slot);
                    }
                }
            }
            GraphPattern::Service { name, inner, .. } => {
                let i = self.info(inner);
                info.possible = i.possible.clone();
                info.mentioned = i.mentioned.clone();
                if let TermPattern::Variable(v) = name {
                    let slot = self.slot(v);
                    info.possible.insert(slot);
                    info.mentioned.insert(slot);
                }
            }
            GraphPattern::SubSelect(select) => {
                let i = self.select_info(select);
                info.possible = i.possible.clone();
                info.certain = i.certain.clone();
                info.mentioned = i.mentioned.clone();
            }
        }
        self.retained += info.bytes();
        let info = Rc::new(info);
        self.pattern_infos.insert(key, Rc::clone(&info));
        info
    }

    fn select_info(&mut self, select: &Select) -> Rc<Info> {
        let key = select as *const Select as usize;
        if let Some(info) = self.select_infos.get(&key) {
            return Rc::clone(info);
        }
        if self.stopped() {
            return Rc::new(Info::default());
        }
        let inner = self.info(&select.pattern);
        let mut info = Info { mentioned: inner.mentioned.clone(), ..Info::default() };
        match &select.group {
            Some(group) => {
                for (variable, expression) in &group.keys {
                    let slot = self.slot(variable);
                    info.possible.insert(slot);
                    info.mentioned.insert(slot);
                    match expression {
                        Some(e) => self.expr_vars(e, &mut info.mentioned),
                        None => {
                            if inner.certain.contains(slot) {
                                info.certain.insert(slot);
                            }
                        }
                    }
                }
                for (variable, aggregate) in &group.aggregates {
                    let slot = self.slot(variable);
                    info.possible.insert(slot);
                    info.mentioned.insert(slot);
                    if let Some(e) = &aggregate.expression {
                        self.expr_vars(e, &mut info.mentioned);
                    }
                }
            }
            None => {
                info.possible = inner.possible.clone();
                info.certain = inner.certain.clone();
            }
        }
        if let Some(e) = &select.having {
            self.expr_vars(e, &mut info.mentioned);
        }
        if let Some((variables, rows)) = &select.values {
            for (i, variable) in variables.iter().enumerate() {
                let slot = self.slot(variable);
                info.mentioned.insert(slot);
                if rows.iter().any(|row| row[i].is_some()) {
                    info.possible.insert(slot);
                }
                if rows.iter().all(|row| row[i].is_some()) {
                    info.certain.insert(slot);
                }
            }
        }
        for (variable, expression) in &select.extends {
            let slot = self.slot(variable);
            info.possible.insert(slot);
            info.mentioned.insert(slot);
            self.expr_vars(expression, &mut info.mentioned);
        }
        for order in &select.order_by {
            self.expr_vars(&order.expression, &mut info.mentioned);
        }
        let mut projection = VarSet::new();
        for variable in &select.projection {
            let slot = self.slot(variable);
            projection.insert(slot);
            info.mentioned.insert(slot);
        }
        info.possible = info.possible.intersection(&projection);
        info.certain = info.certain.intersection(&projection);
        self.retained += info.bytes();
        let info = Rc::new(info);
        self.select_infos.insert(key, Rc::clone(&info));
        info
    }

    // ----- statistiques --------------------------------------------------------------

    fn selectors(&self) -> Vec<GraphSelector> {
        match self.graph_ctx {
            GraphCtx::Default => self
                .dataset
                .default
                .iter()
                .map(|&g| if g == id::NONE { GraphSelector::Default } else { GraphSelector::Named(g) })
                .collect(),
            GraphCtx::Named(g) => vec![GraphSelector::Named(g)],
            GraphCtx::AnyNamed => vec![GraphSelector::AnyNamed],
        }
    }

    /// Estimation du nombre de correspondances d'un motif dont chaque position est une
    /// constante, une variable déjà liée ou une variable libre.
    fn estimate(&self, s: Pos, p: Pos, o: Pos) -> f64 {
        let constant = |pos: Pos| match pos {
            Pos::Const(id) => id,
            _ => id::NONE,
        };
        let (cs, cp, co) = (constant(s), constant(p), constant(o));
        let selectors = self.selectors();
        let explicit: usize = selectors.iter().map(|&sel| self.state.count(sel, cs, cp, co)).sum();
        // Sous inférence, les triplets déduits du graphe actif comptent aussi (quand le
        // graphe est une variable, on ne sait pas lequel : seuls les explicites comptent).
        let derived = match (self.views, self.graph_ctx) {
            (Some(views), GraphCtx::Default) => views.count_derived(id::NONE, [cs, cp, co]),
            (Some(views), GraphCtx::Named(graph)) => views.count_derived(graph, [cs, cp, co]),
            _ => 0,
        };
        let total = explicit + derived;
        let bound = |pos: Pos| matches!(pos, Pos::Bound);
        if total == 0 || !(bound(s) || bound(p) || bound(o)) {
            return total as f64;
        }
        if explicit == 0 {
            // Seuls des triplets déduits correspondent : pas d'échantillon dans les index
            // du magasin pour mesurer l'éventail d'une position liée.
            return (total as f64).sqrt().max(1.0);
        }
        // Éventail moyen mesuré sur un échantillon de correspondances.
        let Some(&selector) = selectors.iter().find(|&&sel| self.state.count(sel, cs, cp, co) > 0) else {
            return total as f64;
        };
        let (mut sum, mut samples) = (0usize, 0usize);
        for (i, quad) in self.state.scan(selector, cs, cp, co).take(SAMPLE_SPAN).enumerate() {
            if i % SAMPLE_STRIDE != 0 {
                continue;
            }
            let pick = |pos: Pos, value: Id, constant: Id| if bound(pos) { value } else { constant };
            sum += self.state.count(
                selector,
                pick(s, quad[0], cs),
                pick(p, quad[1], cp),
                pick(o, quad[2], co),
            );
            samples += 1;
        }
        if samples == 0 { total as f64 } else { sum as f64 / samples as f64 }
    }

    fn estimate_path(&self, path: &PPath, s: Pos, o: Pos) -> f64 {
        match path {
            PPath::Link(p) => self.estimate(s, Pos::Const(*p), o),
            PPath::Inverse(inner) => self.estimate_path(inner, o, s),
            PPath::Sequence(a, b) => {
                self.estimate_path(a, s, Pos::Free) * self.estimate_path(b, Pos::Bound, o).max(1.0)
            }
            PPath::Alternative(a, b) => self.estimate_path(a, s, o) + self.estimate_path(b, s, o),
            PPath::ZeroOrOne(inner) => 1.0 + self.estimate_path(inner, s, o),
            PPath::ZeroOrMore(inner) | PPath::OneOrMore(inner) => {
                if matches!((s, o), (Pos::Free, Pos::Free)) {
                    self.estimate_path(inner, s, o) * 20.0 + 1000.0
                } else {
                    self.estimate_path(inner, s, o) * 10.0 + 10.0
                }
            }
            PPath::Negated { .. } => self.estimate(s, Pos::Free, o),
        }
    }

    fn estimate_step(&self, step: &Step, bound: &VarSet) -> f64 {
        let pos = |term: &PTerm| match term {
            PTerm::Const(id) => Pos::Const(*id),
            other => {
                if other.all_bound(bound) {
                    Pos::Bound
                } else {
                    Pos::Free
                }
            }
        };
        match step {
            Step::Triple { s, p, o } => self.estimate(pos(s), pos(p), pos(o)),
            Step::Path { s, path, o } => self.estimate_path(path, pos(s), pos(o)),
            Step::Filter(_) => 0.0,
        }
    }

    // ----- termes --------------------------------------------------------------------

    fn pterm(&mut self, term: &TermPattern) -> PTerm {
        match term {
            TermPattern::Variable(v) => PTerm::Var(self.slot(v)),
            TermPattern::NamedNode(n) => PTerm::Const(self.dict.iri(n.as_str())),
            TermPattern::Literal(l) => PTerm::Const(match &self.canonical_literals {
                // Sous le régime D, un littéral désigne sa valeur ; un littéral mal
                // formé ne désigne rien et reste tel quel.
                Some(recognized) => match interpret(l, recognized) {
                    Interpretation::Value(value) => self.dict.literal(&value.canonical_literal()),
                    Interpretation::IllTyped | Interpretation::Opaque => self.dict.literal(l),
                },
                None => self.dict.literal(l),
            }),
            TermPattern::BlankNode(label) => PTerm::Var(self.slot(&format!("_:{label}"))),
            TermPattern::Triple(t) => {
                let parts = [self.pterm(&t.subject), self.pterm(&t.predicate), self.pterm(&t.object)];
                if let [PTerm::Const(s), PTerm::Const(p), PTerm::Const(o)] = &parts {
                    PTerm::Const(self.dict.triple(*s, *p, *o))
                } else {
                    PTerm::Triple(Box::new(parts))
                }
            }
        }
    }

    fn ppath(&mut self, path: &PropertyPath) -> PPath {
        match path {
            PropertyPath::Link(n) => PPath::Link(self.dict.iri(n.as_str())),
            PropertyPath::Inverse(p) => PPath::Inverse(Box::new(self.ppath(p))),
            PropertyPath::Sequence(a, b) => PPath::Sequence(Box::new(self.ppath(a)), Box::new(self.ppath(b))),
            PropertyPath::Alternative(a, b) => {
                PPath::Alternative(Box::new(self.ppath(a)), Box::new(self.ppath(b)))
            }
            PropertyPath::ZeroOrMore(p) => PPath::ZeroOrMore(Box::new(self.ppath(p))),
            PropertyPath::OneOrMore(p) => PPath::OneOrMore(Box::new(self.ppath(p))),
            PropertyPath::ZeroOrOne(p) => PPath::ZeroOrOne(Box::new(self.ppath(p))),
            PropertyPath::NegatedPropertySet { forward, backward } => PPath::Negated {
                forward: forward.iter().map(|n| self.dict.iri(n.as_str())).collect(),
                backward: backward.iter().map(|n| self.dict.iri(n.as_str())).collect(),
            },
        }
    }

    /// Terme de gabarit ; `blank_nodes` reçoit les étiquettes des nœuds anonymes.
    pub fn template_term(&mut self, term: &TermPattern, blank_nodes: &mut TemplateLabels) -> TTerm {
        match term {
            TermPattern::Variable(v) => TTerm::Var(self.slot(v)),
            TermPattern::NamedNode(n) => TTerm::Const(self.dict.iri(n.as_str())),
            TermPattern::Literal(l) => TTerm::Const(self.dict.literal(l)),
            TermPattern::BlankNode(label) => TTerm::BNode(blank_nodes.rank(label)),
            TermPattern::Triple(t) => {
                let parts = self.template_triple(t, blank_nodes);
                if let [TTerm::Const(s), TTerm::Const(p), TTerm::Const(o)] = &parts {
                    TTerm::Const(self.dict.triple(*s, *p, *o))
                } else {
                    TTerm::Triple(Box::new(parts))
                }
            }
        }
    }

    pub fn template_triple(&mut self, triple: &TriplePattern, blank_nodes: &mut TemplateLabels) -> [TTerm; 3] {
        [
            self.template_term(&triple.subject, blank_nodes),
            self.template_term(&triple.predicate, blank_nodes),
            self.template_term(&triple.object, blank_nodes),
        ]
    }

    /// Terme constant ou variable (ressources de `DESCRIBE`, noms de graphes).
    pub fn plain_term(&mut self, term: &TermPattern) -> PTerm {
        self.pterm(term)
    }

    // ----- expressions ---------------------------------------------------------------

    fn constant_string(&self, expression: &Expression) -> Option<String> {
        match expression {
            Expression::Term(rusted_model::Term::Literal(l))
                if l.language().is_none() && l.datatype() == xsd::STRING =>
            {
                Some(l.value().to_owned())
            }
            _ => None,
        }
    }

    /// Compile `expression`, évaluée sur des solutions dont les variables possibles
    /// sont `scope` et les variables certaines `certain` ; `ctx` désigne les variables
    /// que le contexte d'évaluation peut avoir liées en plus.
    fn compile(
        &mut self,
        expression: &Expression,
        scope: &VarSet,
        certain: &VarSet,
        ctx: &VarSet,
    ) -> Result<Expr, EvalError> {
        let sub = |this: &mut Self, e: &Expression| this.compile(e, scope, certain, ctx);
        Ok(match expression {
            Expression::Variable(v) => {
                let slot = self.slot(v);
                if scope.contains(slot) {
                    Expr::Var(slot)
                } else if self.frame_vars.contains(slot) {
                    Expr::FrameVar(slot)
                } else {
                    Expr::Const(id::NONE)
                }
            }
            Expression::Bound(v) => {
                let slot = self.slot(v);
                if scope.contains(slot) {
                    Expr::Bound(slot)
                } else if self.frame_vars.contains(slot) {
                    Expr::BoundFrame(slot)
                } else {
                    Expr::Const(id::boolean(false))
                }
            }
            Expression::Term(term) => Expr::Const(self.dict.encode_ground(term)),
            Expression::Or(a, b) => Expr::Or(Box::new(sub(self, a)?), Box::new(sub(self, b)?)),
            Expression::And(a, b) => Expr::And(Box::new(sub(self, a)?), Box::new(sub(self, b)?)),
            Expression::Not(a) => Expr::Not(Box::new(sub(self, a)?)),
            Expression::Compare(op, a, b) => {
                Expr::Compare(*op, Box::new(sub(self, a)?), Box::new(sub(self, b)?))
            }
            Expression::In(a, list) => {
                let first = sub(self, a)?;
                let mut items = Vec::with_capacity(list.len());
                for item in list {
                    items.push(sub(self, item)?);
                }
                Expr::In(Box::new(first), items)
            }
            Expression::Arithmetic(op, a, b) => {
                Expr::Arithmetic(*op, Box::new(sub(self, a)?), Box::new(sub(self, b)?))
            }
            Expression::UnaryPlus(a) => Expr::UnaryPlus(Box::new(sub(self, a)?)),
            Expression::UnaryMinus(a) => Expr::UnaryMinus(Box::new(sub(self, a)?)),
            Expression::If(a, b, c) => {
                Expr::If(Box::new(sub(self, a)?), Box::new(sub(self, b)?), Box::new(sub(self, c)?))
            }
            Expression::Coalesce(list) => {
                let mut items = Vec::with_capacity(list.len());
                for item in list {
                    items.push(sub(self, item)?);
                }
                Expr::Coalesce(items)
            }
            Expression::Exists(pattern) => {
                let mentioned = self.info(pattern).mentioned.clone();
                let hide = self.keep(ctx.difference(scope).intersection(&mentioned).to_vec());
                let clear = self.dropped_frame_vars.difference(scope).intersection(&mentioned).to_vec();
                let clear = self.keep(clear);
                let inner_frame = scope.union(&self.frame_vars);
                let inner_certain = certain.union(&self.frame_certain);
                let saved_frame = std::mem::replace(&mut self.frame_vars, inner_frame);
                let saved_certain = std::mem::replace(&mut self.frame_certain, inner_certain.clone());
                let saved_dropped = std::mem::take(&mut self.dropped_frame_vars);
                let saved_in = std::mem::replace(&mut self.in_exists, true);
                let node = self.plan(pattern, &VarSet::new(), &inner_certain);
                self.frame_vars = saved_frame;
                self.frame_certain = saved_certain;
                self.dropped_frame_vars = saved_dropped;
                self.in_exists = saved_in;
                Expr::Exists(Box::new(ExistsPlan { pattern: node?, hide, clear }))
            }
            Expression::Call(function, arguments) => {
                let mut args = Vec::with_capacity(arguments.len());
                for argument in arguments {
                    args.push(sub(self, argument)?);
                }
                match function {
                    Function::Custom(name) => {
                        let cast = match name.as_str() {
                            xsd::STRING => Cast::String,
                            xsd::BOOLEAN => Cast::Boolean,
                            xsd::INTEGER => Cast::Integer,
                            xsd::DECIMAL => Cast::Decimal,
                            xsd::FLOAT => Cast::Float,
                            xsd::DOUBLE => Cast::Double,
                            xsd::DATE_TIME => Cast::DateTime,
                            xsd::DATE => Cast::Date,
                            xsd::TIME => Cast::Time,
                            other => {
                                return Err(EvalError::Unsupported(format!("fonction inconnue <{other}>")));
                            }
                        };
                        if args.len() != 1 {
                            return Err(EvalError::Unsupported(format!(
                                "la conversion <{}> attend un argument",
                                name.as_str()
                            )));
                        }
                        Expr::Cast(cast, Box::new(args.remove(0)))
                    }
                    Function::Regex | Function::Replace => {
                        let replace = matches!(function, Function::Replace);
                        let flags_index = if replace { 3 } else { 2 };
                        let pattern = arguments.get(1).and_then(|e| self.constant_string(e));
                        let flags = match arguments.get(flags_index) {
                            None => Some(String::new()),
                            Some(e) => self.constant_string(e),
                        };
                        match (pattern, flags) {
                            (Some(pattern), Some(flags)) => match Regex::new(&pattern, &flags) {
                                Ok(regex) => {
                                    let regex = Rc::new(regex);
                                    if replace {
                                        let replacement = args.remove(2);
                                        Expr::Replace(
                                            Box::new(args.remove(0)),
                                            regex,
                                            Box::new(replacement),
                                            flags.contains('q'),
                                        )
                                    } else {
                                        Expr::Regex(Box::new(args.remove(0)), regex)
                                    }
                                }
                                // Motif invalide : erreur d'expression à chaque évaluation.
                                Err(_) => Expr::Const(id::NONE),
                            },
                            _ => Expr::Call(function.clone(), args),
                        }
                    }
                    other => Expr::Call(other.clone(), args),
                }
            }
        })
    }

    // ----- motifs --------------------------------------------------------------------

    /// Planifie un motif évalué sans contexte (motif `WHERE` d'une mise à jour).
    pub fn plan_pattern(&mut self, pattern: &GraphPattern) -> Result<Node, EvalError> {
        self.plan(pattern, &VarSet::new(), &VarSet::new())
    }

    /// Variables visibles d'un motif et leurs emplacements.
    pub fn visible_slots(&mut self, pattern: &GraphPattern) -> Vec<(String, Slot)> {
        pattern.visible_variables().into_iter().map(|v| {
            let slot = self.slot(&v);
            (v, slot)
        }).collect()
    }

    /// Planifie `pattern` ; `ctx` : variables que le contexte peut avoir liées à
    /// l'entrée ; `bound` : celles qui le sont à coup sûr.
    fn plan(&mut self, pattern: &GraphPattern, ctx: &VarSet, bound: &VarSet) -> Result<Node, EvalError> {
        self.check()?;
        match pattern {
            GraphPattern::Unit => Ok(Node::Unit),
            GraphPattern::Bgp(elements) => self.plan_bgp(elements, &[], ctx, bound),
            GraphPattern::Join(a, b) => {
                let info = self.info(a);
                let left = self.plan(a, ctx, bound)?;
                let right = self.plan(b, &ctx.union(&info.possible), &bound.union(&info.certain))?;
                Ok(Node::Join(Box::new(left), Box::new(right)))
            }
            GraphPattern::LeftJoin { left, right, expression } => {
                if self.left_join_needs_isolation(left, right, expression.as_ref(), ctx) {
                    return self.isolate(pattern, ctx, bound);
                }
                let (l, r) = (self.info(left), self.info(right));
                let left_node = self.plan(left, ctx, bound)?;
                let inner_ctx = ctx.union(&l.possible);
                let right_node = self.plan(right, &inner_ctx, &bound.union(&l.certain))?;
                let filter = match expression {
                    Some(e) => Some(self.compile(
                        e,
                        &l.possible.union(&r.possible),
                        &l.certain.union(&r.certain),
                        &inner_ctx,
                    )?),
                    None => None,
                };
                Ok(Node::LeftJoin { left: Box::new(left_node), right: Box::new(right_node), filter })
            }
            GraphPattern::Filter { expression, inner } => {
                let info = self.info(inner);
                let vars = self.vars_of(expression);
                if vars.iter().any(|v| ctx.contains(v) && info.possible.contains(v) && !info.certain.contains(v)) {
                    return self.isolate(pattern, ctx, bound);
                }
                let mut filters = Vec::new();
                conjuncts(expression, &mut filters);
                self.plan_filtered(inner, filters, ctx, bound)
            }
            GraphPattern::Union(a, b) => {
                let left = self.plan(a, ctx, bound)?;
                let right = self.plan(b, ctx, bound)?;
                Ok(Node::Union(Box::new(left), Box::new(right)))
            }
            GraphPattern::Graph { name, inner } => {
                let name = self.pterm(name);
                let saved = self.graph_ctx;
                let (inner_ctx, inner_bound) = match &name {
                    PTerm::Const(g) => {
                        self.graph_ctx = GraphCtx::Named(*g);
                        (ctx.clone(), bound.clone())
                    }
                    PTerm::Var(slot) => {
                        self.graph_ctx = GraphCtx::AnyNamed;
                        let (mut c, mut b) = (ctx.clone(), bound.clone());
                        c.insert(*slot);
                        b.insert(*slot);
                        (c, b)
                    }
                    PTerm::Triple(_) => (ctx.clone(), bound.clone()),
                };
                let node = self.plan(inner, &inner_ctx, &inner_bound);
                self.graph_ctx = saved;
                Ok(Node::Graph { name, inner: Box::new(node?) })
            }
            GraphPattern::Extend { inner, variable, expression } => {
                let info = self.info(inner);
                let vars = self.vars_of(expression);
                if vars.iter().any(|v| ctx.contains(v) && info.possible.contains(v) && !info.certain.contains(v)) {
                    return self.isolate(pattern, ctx, bound);
                }
                let node = self.plan(inner, ctx, bound)?;
                let expr = self.compile(expression, &info.possible, &info.certain, ctx)?;
                let slot = self.slot(variable);
                Ok(Node::Extend { inner: Box::new(node), slot, expr })
            }
            GraphPattern::Minus(a, b) => {
                let (la, lb) = (self.info(a), self.info(b));
                if ctx.intersects_outside(&lb.possible, &la.certain) {
                    return self.isolate(pattern, ctx, bound);
                }
                if !la.possible.intersects(&lb.possible) && !self.in_exists {
                    // Domaines disjoints : MINUS n'élimine rien.
                    return self.plan(a, ctx, bound);
                }
                let left = self.plan(a, ctx, bound)?;
                if la.certain.intersects(&lb.certain) {
                    let right = self.plan(b, &ctx.union(&la.possible), &bound.union(&la.certain))?;
                    return Ok(Node::Minus { left: Box::new(left), right: Box::new(right), kind: MinusKind::Correlated });
                }
                let frame_certain = self.frame_certain.clone();
                let right = self.plan(b, &VarSet::new(), &frame_certain)?;
                let kind = MinusKind::Table {
                    hide: self.keep(ctx.union(&la.possible).intersection(&lb.mentioned).to_vec()),
                    columns: self.keep(lb.possible.to_vec()),
                    mentioned: self.keep(lb.mentioned.to_vec()),
                    cache: self.new_cache(),
                };
                Ok(Node::Minus { left: Box::new(left), right: Box::new(right), kind })
            }
            GraphPattern::Values { variables, rows } => {
                let slots = variables.iter().map(|v| self.slot(v)).collect();
                let rows = rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|term| term.as_ref().map_or(id::NONE, |t| self.dict.encode_ground(t)))
                            .collect()
                    })
                    .collect();
                Ok(Node::Values { slots, rows })
            }
            GraphPattern::Service { name, inner, silent, query } => {
                let info = self.info(pattern);
                let plan = ServicePlan {
                    name: self.pterm(name),
                    silent: *silent,
                    query: query.clone(),
                    variables: self.visible_slots(inner),
                };
                // Service désigné par une variable que le contexte lie : un appel par
                // valeur de la variable, donc pas de table matérialisée une fois pour
                // toutes.
                if let PTerm::Var(slot) = &plan.name {
                    if ctx.contains(*slot) {
                        return Ok(Node::Service(Box::new(plan)));
                    }
                }
                Ok(Node::Isolated(Box::new(IsolatedPlan {
                    inner: Node::Service(Box::new(plan)),
                    hide: self.keep(ctx.intersection(&info.mentioned).to_vec()),
                    columns: self.keep(info.possible.to_vec()),
                    key: Vec::new(),
                    mentioned: self.keep(info.mentioned.to_vec()),
                    cache: self.new_cache(),
                })))
            }
            GraphPattern::SubSelect(select) => {
                let info = self.select_info(select);
                if ctx.intersects(&info.mentioned) {
                    return self.isolate(pattern, ctx, bound);
                }
                Ok(Node::Select(Box::new(self.plan_select(select, false)?)))
            }
        }
    }

    /// Vrai si le contexte peut lier une variable que l'opérande gauche d'un `OPTIONAL`
    /// ne lie pas à coup sûr alors que l'opérande droit ou la condition l'utilisent :
    /// transmettre le contexte changerait alors le résultat.
    fn left_join_needs_isolation(
        &mut self,
        left: &GraphPattern,
        right: &GraphPattern,
        expression: Option<&Expression>,
        ctx: &VarSet,
    ) -> bool {
        let (l, r) = (self.info(left), self.info(right));
        let expression_vars = match expression {
            Some(e) => self.vars_of(e),
            None => VarSet::new(),
        };
        ctx.intersects_outside(&r.possible, &l.certain)
            || ctx.intersection(&expression_vars).intersects_outside(&l.possible, &l.certain)
    }

    /// Évaluation isolée de `pattern`.
    fn isolate(&mut self, pattern: &GraphPattern, ctx: &VarSet, bound: &VarSet) -> Result<Node, EvalError> {
        let info = self.info(pattern);
        let frame_certain = self.frame_certain.clone();
        let inner = self.plan(pattern, &VarSet::new(), &frame_certain)?;
        let columns = self.keep(info.possible.to_vec());
        let key = columns
            .iter()
            .enumerate()
            .filter(|(_, slot)| info.certain.contains(**slot) && bound.contains(**slot))
            .map(|(i, _)| i)
            .collect();
        let key = self.keep(key);
        Ok(Node::Isolated(Box::new(IsolatedPlan {
            inner,
            hide: self.keep(ctx.intersection(&info.mentioned).to_vec()),
            columns,
            key,
            mentioned: self.keep(info.mentioned.to_vec()),
            cache: self.new_cache(),
        })))
    }

    /// Planifie `Filter(filters, inner)` en descendant chaque filtre aussi bas que la
    /// sémantique le permet.
    fn plan_filtered(
        &mut self,
        inner: &GraphPattern,
        filters: Vec<&Expression>,
        ctx: &VarSet,
        bound: &VarSet,
    ) -> Result<Node, EvalError> {
        if filters.is_empty() {
            return self.plan(inner, ctx, bound);
        }
        let info = self.info(inner);
        // Variables de chaque filtre qui peuvent être liées par le motif.
        let relevant: Vec<VarSet> =
            filters.iter().map(|f| self.vars_of(f).intersection(&info.possible)).collect();
        let mut kept: Vec<&Expression> = Vec::new();
        let node = match inner {
            GraphPattern::Bgp(elements) => return self.plan_bgp(elements, &filters, ctx, bound),
            GraphPattern::Join(a, b) => {
                let (ia, ib) = (self.info(a), self.info(b));
                let (mut to_left, mut to_right) = (Vec::new(), Vec::new());
                for (filter, vars) in filters.iter().zip(&relevant) {
                    if vars.is_subset(&ia.certain) {
                        to_left.push(*filter);
                    } else if vars.is_subset(&ib.certain) {
                        to_right.push(*filter);
                    } else {
                        kept.push(*filter);
                    }
                }
                let left = self.plan_filtered(a, to_left, ctx, bound)?;
                let right =
                    self.plan_filtered(b, to_right, &ctx.union(&ia.possible), &bound.union(&ia.certain))?;
                Node::Join(Box::new(left), Box::new(right))
            }
            GraphPattern::LeftJoin { left, right, expression }
                if !self.left_join_needs_isolation(left, right, expression.as_ref(), ctx) =>
            {
                let (l, r) = (self.info(left), self.info(right));
                let mut to_left = Vec::new();
                for (filter, vars) in filters.iter().zip(&relevant) {
                    if vars.is_subset(&l.certain) {
                        to_left.push(*filter);
                    } else {
                        kept.push(*filter);
                    }
                }
                let left_node = self.plan_filtered(left, to_left, ctx, bound)?;
                let inner_ctx = ctx.union(&l.possible);
                let right_node = self.plan(right, &inner_ctx, &bound.union(&l.certain))?;
                let filter = match expression {
                    Some(e) => Some(self.compile(
                        e,
                        &l.possible.union(&r.possible),
                        &l.certain.union(&r.certain),
                        &inner_ctx,
                    )?),
                    None => None,
                };
                Node::LeftJoin { left: Box::new(left_node), right: Box::new(right_node), filter }
            }
            GraphPattern::Graph { name, inner: graph_inner } => {
                let gi = self.info(graph_inner);
                let mut pushed = Vec::new();
                for (filter, vars) in filters.iter().zip(&relevant) {
                    if !has_exists(filter) && vars.is_subset(&gi.certain) {
                        pushed.push(*filter);
                    } else {
                        kept.push(*filter);
                    }
                }
                if pushed.is_empty() {
                    self.plan(inner, ctx, bound)?
                } else {
                    let name = self.pterm(name);
                    let saved = self.graph_ctx;
                    let (mut inner_ctx, mut inner_bound) = (ctx.clone(), bound.clone());
                    match &name {
                        PTerm::Const(g) => self.graph_ctx = GraphCtx::Named(*g),
                        PTerm::Var(slot) => {
                            self.graph_ctx = GraphCtx::AnyNamed;
                            inner_ctx.insert(*slot);
                            inner_bound.insert(*slot);
                        }
                        PTerm::Triple(_) => {}
                    }
                    let node = self.plan_filtered(graph_inner, pushed, &inner_ctx, &inner_bound);
                    self.graph_ctx = saved;
                    Node::Graph { name, inner: Box::new(node?) }
                }
            }
            _ => {
                kept = filters.clone();
                self.plan(inner, ctx, bound)?
            }
        };
        let mut node = node;
        for filter in kept {
            let expr = self.compile(filter, &info.possible, &info.certain, ctx)?;
            node = Node::Filter { expr, inner: Box::new(node) };
        }
        Ok(node)
    }

    /// Ordonne les éléments d'un motif de base et y insère les filtres.
    fn plan_bgp(
        &mut self,
        elements: &[PatternElement],
        filters: &[&Expression],
        ctx: &VarSet,
        bound: &VarSet,
    ) -> Result<Node, EvalError> {
        let mut pending: Vec<Step> = Vec::with_capacity(elements.len());
        for element in elements {
            pending.push(match element {
                PatternElement::Triple(t) => Step::Triple {
                    s: self.pterm(&t.subject),
                    p: self.pterm(&t.predicate),
                    o: self.pterm(&t.object),
                },
                PatternElement::Path { subject, path, object } => {
                    let (s, o) = (self.pterm(subject), self.pterm(object));
                    match self.ppath(path) {
                        PPath::Link(p) => Step::Triple { s, p: PTerm::Const(p), o },
                        path => Step::Path { s, path, o },
                    }
                }
            });
        }
        // Variables de chaque étape, et portée du motif.
        let step_slots: Vec<Vec<Slot>> = pending.iter().map(Step::slots).collect();
        let mut scope = VarSet::new();
        for slots in &step_slots {
            slots.iter().for_each(|&slot| scope.insert(slot));
        }
        let mut bound_now = bound.clone();
        let mut steps = Vec::with_capacity(pending.len() + filters.len());

        // Filtres : chacun est placé dès que les variables du motif qu'il mentionne
        // sont liées. `missing` compte celles qui ne le sont pas encore.
        let mut waiting: Vec<Option<Expr>> = Vec::with_capacity(filters.len());
        let mut missing: Vec<usize> = Vec::with_capacity(filters.len());
        let mut filters_by_slot: FastMap<Slot, Vec<usize>> = FastMap::default();
        for (index, filter) in filters.iter().enumerate() {
            let needed: Vec<Slot> = self.vars_of(filter).iter().filter(|&slot| scope.contains(slot)).collect();
            let expr = self.compile(filter, &scope, &scope, ctx)?;
            let unbound: Vec<Slot> = needed.into_iter().filter(|&slot| !bound_now.contains(slot)).collect();
            if unbound.is_empty() {
                steps.push(Step::Filter(expr));
                waiting.push(None);
            } else {
                waiting.push(Some(expr));
            }
            missing.push(unbound.len());
            for slot in unbound {
                filters_by_slot.entry(slot).or_default().push(index);
            }
        }

        // Ordonnancement glouton : à chaque rang, l'étape la moins coûteuse compte tenu
        // des variables déjà liées. Le coût d'une étape ne dépend que de l'état de ses
        // propres variables : il n'est réévalué que lorsqu'une d'elles vient d'être
        // liée, soit un nombre d'estimations proportionnel à la taille du motif.
        let count = pending.len();
        let mut pending: Vec<Option<Step>> = pending.into_iter().map(Some).collect();
        let mut remaining = count;
        let mut heap = std::collections::BinaryHeap::new();
        let mut versions = vec![0u32; count];
        let mut steps_by_slot: FastMap<Slot, Vec<usize>> = FastMap::default();
        if count > 1 {
            for (index, slots) in step_slots.iter().enumerate() {
                for &slot in slots {
                    if !bound_now.contains(slot) {
                        steps_by_slot.entry(slot).or_default().push(index);
                    }
                }
                let step = pending[index].as_ref().expect("étape en attente");
                heap.push(Candidate { cost: self.estimate_step(step, &bound_now), index, version: 0 });
            }
        } else if count == 1 {
            // Une seule étape : rien à comparer, donc rien à estimer.
            heap.push(Candidate { cost: 0.0, index: 0, version: 0 });
        }
        let mut touched: Vec<usize> = Vec::new();
        let mut ready: Vec<usize> = Vec::new();
        while let Some(candidate) = heap.pop() {
            if versions[candidate.index] != candidate.version {
                continue;
            }
            let Some(step) = pending[candidate.index].take() else { continue };
            remaining -= 1;
            steps.push(step);
            touched.clear();
            ready.clear();
            for &slot in &step_slots[candidate.index] {
                if bound_now.contains(slot) {
                    continue;
                }
                bound_now.insert(slot);
                if let Some(indexes) = steps_by_slot.get(&slot) {
                    touched.extend(indexes.iter().copied().filter(|&index| pending[index].is_some()));
                }
                if let Some(indexes) = filters_by_slot.get(&slot) {
                    for &index in indexes {
                        missing[index] -= 1;
                        if missing[index] == 0 {
                            ready.push(index);
                        }
                    }
                }
            }
            // Les filtres devenus applicables, dans l'ordre du texte.
            ready.sort_unstable();
            for &index in &ready {
                if let Some(expr) = waiting[index].take() {
                    steps.push(Step::Filter(expr));
                }
            }
            // Dernière étape restante : inutile de réestimer son coût.
            if remaining > 1 {
                touched.sort_unstable();
                touched.dedup();
                for &index in &touched {
                    versions[index] += 1;
                    let step = pending[index].as_ref().expect("étape en attente");
                    heap.push(Candidate {
                        cost: self.estimate_step(step, &bound_now),
                        index,
                        version: versions[index],
                    });
                }
            }
        }
        // Par construction il ne reste aucun filtre ; par sûreté, on les place en fin.
        for expr in waiting.into_iter().flatten() {
            steps.push(Step::Filter(expr));
        }
        Ok(Node::Bgp(steps))
    }

    /// Planifie une requête `SELECT` (principale si `root`, sinon sous-requête).
    pub fn plan_select(&mut self, select: &Select, root: bool) -> Result<SelectPlan, EvalError> {
        let empty = VarSet::new();
        let frame_certain = self.frame_certain.clone();
        let pattern = self.plan(&select.pattern, &empty, &frame_certain)?;
        let pattern_info = self.info(&select.pattern);
        let mut scope = pattern_info.possible.clone();
        let mut certain = pattern_info.certain.clone();
        let mut saved_frames = None;
        let group = match &select.group {
            Some(group) => {
                let mut keys = Vec::with_capacity(group.keys.len());
                let mut group_scope = VarSet::new();
                let mut group_certain = VarSet::new();
                for (variable, expression) in &group.keys {
                    let slot = self.slot(variable);
                    let expr = match expression {
                        Some(e) => Some(self.compile(e, &scope, &certain, &empty)?),
                        None => {
                            if certain.contains(slot) {
                                group_certain.insert(slot);
                            }
                            None
                        }
                    };
                    group_scope.insert(slot);
                    keys.push((slot, expr));
                }
                let mut aggregates = Vec::with_capacity(group.aggregates.len());
                for (variable, aggregate) in &group.aggregates {
                    let slot = self.slot(variable);
                    let expr = match &aggregate.expression {
                        Some(e) => Some(self.compile(e, &scope, &certain, &empty)?),
                        None => None,
                    };
                    group_scope.insert(slot);
                    aggregates.push((
                        slot,
                        AggPlan { function: aggregate.function.clone(), expr, distinct: aggregate.distinct },
                    ));
                }
                let plan = GroupPlan { keys, aggregates, pattern_slots: self.keep(scope.to_vec()) };
                scope = group_scope;
                certain = group_certain;
                // Après regroupement, la solution de contexte n'est plus visible.
                let frame_vars = std::mem::take(&mut self.frame_vars);
                let now_dropped = self.dropped_frame_vars.union(&frame_vars);
                let dropped = std::mem::replace(&mut self.dropped_frame_vars, now_dropped);
                saved_frames = Some((frame_vars, dropped));
                Some(plan)
            }
            None => None,
        };
        let result = (|| {
            let having = match &select.having {
                Some(e) => Some(self.compile(e, &scope, &certain, &empty)?),
                None => None,
            };
            let values = select.values.as_ref().map(|(variables, rows)| {
                let slots: Vec<Slot> = variables.iter().map(|v| self.slot(v)).collect();
                for (i, &slot) in slots.iter().enumerate() {
                    if rows.iter().any(|row| row[i].is_some()) {
                        scope.insert(slot);
                    }
                    if rows.iter().all(|row| row[i].is_some()) {
                        certain.insert(slot);
                    }
                }
                let rows = rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|term| term.as_ref().map_or(id::NONE, |t| self.dict.encode_ground(t)))
                            .collect()
                    })
                    .collect();
                (slots, rows)
            });
            let mut extends = Vec::with_capacity(select.extends.len());
            for (variable, expression) in &select.extends {
                let expr = self.compile(expression, &scope, &certain, &empty)?;
                let slot = self.slot(variable);
                scope.insert(slot);
                extends.push((slot, expr));
            }
            let mut order_by = Vec::with_capacity(select.order_by.len());
            for order in &select.order_by {
                order_by.push((self.compile(&order.expression, &scope, &certain, &empty)?, order.descending));
            }
            Ok::<_, EvalError>((having, values, extends, order_by))
        })();
        if let Some((frame_vars, dropped)) = saved_frames {
            self.frame_vars = frame_vars;
            self.dropped_frame_vars = dropped;
        }
        let (having, values, extends, order_by) = result?;
        let projection: Vec<Slot> = select.projection.iter().map(|v| self.slot(v)).collect();
        let hide_on_emit = if root {
            Vec::new()
        } else {
            let mut projected = VarSet::new();
            projection.iter().for_each(|&s| projected.insert(s));
            let hidden = self.select_info(select).mentioned.difference(&projected).to_vec();
            self.keep(hidden)
        };
        Ok(SelectPlan {
            pattern,
            group,
            having,
            values,
            extends,
            order_by,
            projection,
            distinct: select.distinct || select.reduced,
            offset: select.offset,
            limit: select.limit,
            hide_on_emit,
        })
    }
}
