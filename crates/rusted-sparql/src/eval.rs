//! Évaluation des plans de requête.
//!
//! L'évaluateur travaille par retour arrière sur une ligne de solution unique et
//! modifiable : chaque opérateur complète la ligne, appelle la suite du traitement
//! (`emit`), puis défait ses liaisons. `emit` renvoie `false` pour arrêter
//! l'énumération (`LIMIT` atteint, `ASK` ou `EXISTS` satisfait). Rien n'est matérialisé
//! hors des opérateurs qui l'exigent (tri, regroupement, sous-motifs isolés).
//!
//! Invariant : `eval(P, ligne)` énumère exactement la jointure de la ligne courante et
//! des solutions de `P` ; le planificateur isole les sous-motifs pour lesquels cette
//! évaluation « en contexte » différerait de la sémantique ascendante de la
//! spécification.

use crate::algebra::QueryDataset;
use crate::entailment::{Closure, ClosureKey, Entailment, EntailmentOptions, GraphView, OnInconsistent};
use crate::error::EvalError;
use crate::plan::{
    ExistsPlan, IsolatedPlan, MinusKind, Node, PTerm, SelectPlan, ServicePlan, Slot, Step,
};
use crate::regex::Regex;
use rusted_model::iri::IriBase;
use rusted_model::Term;
use rusted_storage::hash::{FastMap, FastSet, mix};
use rusted_storage::id::{self, Id};
use rusted_storage::{GraphSelector, State, TermDict};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Ligne de solution : un identifiant par emplacement, [`id::NONE`] si non lié.
pub type Row = Vec<Id>;

/// Suite du traitement d'une solution ; renvoie `false` pour arrêter l'énumération.
pub(crate) type Emit<'e> = &'e mut dyn FnMut(&mut Row) -> Result<bool, EvalError>;

/// Graphe actif.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActiveGraph {
    Default,
    Named(Id),
}

/// Jeu de données d'une requête.
#[derive(Debug, Clone, PartialEq)]
pub struct Dataset {
    /// Graphes dont la fusion forme le graphe par défaut ; [`id::NONE`] désigne le
    /// graphe par défaut du magasin.
    pub default: Vec<Id>,
    /// Graphes nommés ; `None` : tous ceux du magasin.
    pub named: Option<Vec<Id>>,
}

impl Dataset {
    /// Le jeu de données du magasin : son graphe par défaut et tous ses graphes nommés.
    pub fn store() -> Self {
        Dataset { default: vec![id::NONE], named: None }
    }

    /// Jeu de données décrit par des clauses `FROM` / `FROM NAMED` (ou `USING`).
    pub fn from_clauses(dict: &TermDict<'_>, clauses: &QueryDataset) -> Self {
        // Un ensemble écarte les répétitions : la construction reste linéaire, quel
        // que soit le nombre de clauses.
        let distinct = |graphs: &[rusted_model::NamedNode]| -> Vec<Id> {
            let mut seen: FastSet<Id> = FastSet::default();
            graphs.iter().map(|graph| dict.iri(graph.as_str())).filter(|&graph| seen.insert(graph)).collect()
        };
        Dataset { default: distinct(&clauses.default), named: Some(distinct(&clauses.named)) }
    }
}

/// Contexte d'évaluation transmis aux opérateurs.
#[derive(Clone, Copy)]
pub(crate) struct Cx<'f> {
    pub graph: ActiveGraph,
    /// Solution de contexte du `EXISTS` englobant (tout à zéro hors d'un `EXISTS`).
    pub frame: &'f [Id],
    /// Numéro de cette solution de contexte (0 hors d'un `EXISTS`).
    pub frame_id: u64,
    /// Vrai si la solution de contexte lie au moins une variable.
    pub frame_bound: bool,
}

/// Liaisons à défaire : couples (emplacement, valeur précédente).
pub(crate) struct Trail {
    len: usize,
    inline: [(Slot, Id); 6],
    spill: Vec<(Slot, Id)>,
}

impl Trail {
    #[inline]
    pub(crate) fn new() -> Self {
        Trail { len: 0, inline: [(0, 0); 6], spill: Vec::new() }
    }

    #[inline]
    pub(crate) fn push(&mut self, slot: Slot, old: Id) {
        if self.len < self.inline.len() {
            self.inline[self.len] = (slot, old);
            self.len += 1;
        } else {
            self.spill.push((slot, old));
        }
    }

    /// Affecte `value` à `slot` en mémorisant la valeur précédente.
    #[inline]
    pub(crate) fn set(&mut self, row: &mut Row, slot: Slot, value: Id) {
        self.push(slot, row[slot]);
        row[slot] = value;
    }

    #[inline]
    pub(crate) fn restore(&mut self, row: &mut Row) {
        while let Some((slot, old)) = self.spill.pop() {
            row[slot] = old;
        }
        while self.len > 0 {
            self.len -= 1;
            let (slot, old) = self.inline[self.len];
            row[slot] = old;
        }
    }
}

/// Table matérialisée d'un sous-motif.
pub(crate) struct Table {
    width: usize,
    len: usize,
    data: Vec<Id>,
    /// Index sur les colonnes de clé : empreinte de la clé → numéros de lignes.
    index: Option<FastMap<u64, Vec<u32>>>,
    /// Part du budget de mémoire tenue par la table.
    _memory: Reservation,
}

/// Budget de mémoire de travail d'une évaluation.
///
/// Sont comptés les résultats que l'évaluation conserve : tables des sous-motifs,
/// lignes en attente de tri, ensembles de `DISTINCT`, groupes et agrégats, nœuds
/// visités par les chemins ; les termes calculés (dictionnaire local) ; et ce que le
/// puits des résultats garde en mémoire. Les tailles sont des estimations : le plafond
/// borne l'ordre de grandeur, non l'octet.
pub(crate) struct MemoryBudget {
    limit: u64,
    /// Octets réservés par les structures de travail.
    used: Cell<u64>,
    /// Octets des termes calculés, tels que relevés au dernier contrôle (le compte
    /// exact est tenu par le dictionnaire local).
    terms: Cell<u64>,
    /// Octets que le puits des résultats conserve, tels qu'il les a déclarés après la
    /// dernière solution reçue.
    output: Cell<u64>,
}

impl MemoryBudget {
    #[inline]
    fn taken(&self) -> u64 {
        self.used.get().saturating_add(self.terms.get()).saturating_add(self.output.get())
    }

    #[inline]
    fn exceeded(&self) -> bool {
        self.taken() > self.limit
    }
}

/// Part du budget tenue par une structure ; rendue quand la structure disparaît.
pub(crate) struct Reservation {
    budget: Rc<MemoryBudget>,
    bytes: u64,
}

impl Reservation {
    /// Réserve `bytes` octets de plus ; échoue si le plafond est dépassé.
    #[inline]
    pub(crate) fn grow(&mut self, bytes: usize) -> Result<(), EvalError> {
        let bytes = bytes as u64;
        self.bytes += bytes;
        self.budget.used.set(self.budget.used.get().saturating_add(bytes));
        if self.budget.exceeded() { Err(EvalError::MemoryLimit) } else { Ok(()) }
    }

    /// Ramène la réservation à `bytes` octets (structure vidée ou réduite).
    pub(crate) fn shrink_to(&mut self, bytes: usize) {
        let bytes = bytes as u64;
        if bytes < self.bytes {
            self.budget.used.set(self.budget.used.get().saturating_sub(self.bytes - bytes));
            self.bytes = bytes;
        }
    }

    /// Ajuste la réservation à la capacité d'un vecteur d'éléments de `unit` octets.
    #[inline]
    pub(crate) fn track_capacity(&mut self, charged: &mut usize, capacity: usize, unit: usize) -> Result<(), EvalError> {
        if capacity > *charged {
            let more = (capacity - *charged).saturating_mul(unit);
            *charged = capacity;
            self.grow(more)
        } else {
            Ok(())
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.used.set(self.budget.used.get().saturating_sub(self.bytes));
    }
}

/// Coûts unitaires, en octets, des structures que l'évaluation conserve.
///
/// Trois règles les fondent, pour que l'estimation majore la mémoire réellement prise
/// au moment le plus défavorable, et non en moyenne :
///
/// - un **vecteur** qui grandit est compté pour sa capacité réelle
///   ([`Reservation::track_capacity`]), non pour sa longueur ;
/// - une **table de hachage** est comptée par entrée, au pire moment de sa croissance
///   ([`table_entry`]) : pleine aux 7/8, elle double, et l'ancienne table vit jusqu'à
///   la fin de la recopie ;
/// - un **bloc alloué à part** (clés d'un groupe, valeurs d'une ligne) est compté avec
///   l'en-tête et l'arrondi de l'allocateur ([`heap_block`]).
///
/// Ces règles ont été confrontées à la mémoire réellement allouée, aux tailles où les
/// tables et les vecteurs viennent de grandir (`docs/performances.md`, § 4).
pub(crate) mod cost {
    /// Octets du bloc que l'allocateur accorde pour `size` octets demandés : en-tête
    /// de 8 octets, taille arrondie à 16, 32 octets au moins (glibc, 64 bits). Une
    /// demande vide n'alloue rien.
    pub(crate) const fn heap_block(size: usize) -> usize {
        if size == 0 {
            return 0;
        }
        let block = (size + 8 + 15) & !15;
        if block < 32 { 32 } else { block }
    }

    /// Octets d'une entrée de `size` octets dans une table de hachage, au pire moment :
    /// la table, pleine aux 7/8, vient de doubler et l'ancienne n'est pas encore
    /// rendue — trois fois 8/7 de case par entrée, chaque case portant un octet de
    /// contrôle.
    pub(crate) const fn table_entry(size: usize) -> usize {
        ((size + 1) * 24).div_ceil(7)
    }

    /// Entrée d'un ensemble d'identifiants.
    pub(crate) const ID_SET_ENTRY: usize = 32;
    /// Entrée d'un ensemble de paires d'identifiants.
    pub(crate) const PAIR_SET_ENTRY: usize = 64;
    /// Entrée d'un ensemble de triplets d'identifiants.
    pub(crate) const TRIPLE_SET_ENTRY: usize = 88;
    /// Clé distincte de l'index d'une table : case de la table de hachage (empreinte
    /// et vecteur de lignes) et premier bloc de ce vecteur, avec la marge de son
    /// premier agrandissement.
    pub(crate) const INDEX_KEY: usize = table_entry(32) + 48;
    /// Ligne supplémentaire sous une clé de l'index d'une table : 4 octets dans un
    /// vecteur qui double, l'ancien bloc pouvant vivre le temps de la recopie.
    pub(crate) const INDEX_ROW: usize = 12;
    /// Identifiant dans une liste en cours de construction, à côté de son entrée dans
    /// un ensemble (les pires moments du vecteur et de la table ne coïncident pas :
    /// la somme des deux coûts couvre l'un et l'autre).
    pub(crate) const NODE_LIST_ENTRY: usize = 12;
    /// Table de hachage qui vient de recevoir son premier élément.
    pub(crate) const SMALL_SET: usize = 96;

    /// Entrée d'un ensemble de lignes de `width` valeurs : la case de la table (un
    /// pointeur et une longueur) et le bloc des valeurs.
    pub(crate) const fn row_set_entry(width: usize) -> usize {
        table_entry(16) + heap_block(8 * width)
    }

    const _: () = {
        assert!(ID_SET_ENTRY >= table_entry(8));
        assert!(PAIR_SET_ENTRY >= table_entry(16));
        assert!(TRIPLE_SET_ENTRY >= table_entry(24));
        // Ensemble et liste construits ensemble : table au pire (8/7 de liste), ou
        // liste qui vient de doubler en se recopiant (table à moitié pleine).
        assert!(ID_SET_ENTRY + NODE_LIST_ENTRY >= table_entry(8) + 10);
        assert!(ID_SET_ENTRY + NODE_LIST_ENTRY >= 2 * 9 + 24);
    };
}

/// Liste de nœuds conservée par l'évaluation, avec la mémoire qu'elle réserve.
pub(crate) struct NodeList {
    pub(crate) nodes: Vec<Id>,
    pub(crate) _memory: Reservation,
}

impl Table {
    #[inline]
    fn row(&self, index: usize) -> &[Id] {
        &self.data[index * self.width..(index + 1) * self.width]
    }
}

struct CacheEntry {
    graph: u64,
    frame: u64,
    table: Rc<Table>,
}

/// Résultat d'un appel `SERVICE` : variables et lignes de valeurs.
pub type ServiceResults = (Vec<String>, Vec<Vec<Option<Term>>>);

/// Échec d'un appel `SERVICE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceError {
    /// Le service n'a pas répondu, ou n'a pas répondu par des solutions.
    Failed(String),
    /// La réponse du service ne tient pas dans la mémoire de travail dont la requête
    /// dispose encore.
    TooLarge,
}

/// Exécute les appels `SERVICE` : reçoit l'IRI du service et le texte de la requête.
pub trait ServiceHandler {
    fn call(&self, endpoint: &str, query: &str) -> Result<ServiceResults, String>;

    /// Comme [`ServiceHandler::call`], sachant que l'évaluation ne dispose plus que de
    /// `memory_left` octets de mémoire de travail ([`u64::MAX`] sans plafond) : le
    /// gestionnaire peut refuser une réponse trop volumineuse avant de l'avoir lue
    /// en entier ([`ServiceError::TooLarge`]).
    fn call_within(&self, endpoint: &str, query: &str, memory_left: u64) -> Result<ServiceResults, ServiceError> {
        let _ = memory_left;
        self.call(endpoint, query).map_err(ServiceError::Failed)
    }
}


/// Options d'évaluation.
#[derive(Default, Clone, Copy)]
pub struct EvalOptions<'a> {
    /// IRI de base pour la fonction `IRI()`.
    pub base_iri: Option<&'a str>,
    /// Durée maximale d'exécution.
    pub timeout: Option<Duration>,
    /// Échéance déjà fixée (elle prime sur `timeout`) : celle de la requête, quand
    /// la planification en a déjà consommé une part.
    pub deadline: Option<Instant>,
    /// Plafond, en octets, de la mémoire de travail (voir [`EvalError::MemoryLimit`]).
    pub memory_limit: Option<u64>,
    /// Mémoire déjà prise par la requête elle-même (voir
    /// [`crate::algebra::Complexity::bytes`]) : elle entame le plafond.
    pub query_bytes: u64,
    /// Gestionnaire des appels `SERVICE`.
    pub service: Option<&'a dyn ServiceHandler>,
    /// Régime d'inférence ; sans lui (ou sous le régime simple), appariement simple.
    pub entailment: Option<EntailmentOptions<'a>>,
}

/// Inférence d'une évaluation : options, et vues des graphes actifs déjà rencontrés.
struct EntailmentState<'a> {
    options: EntailmentOptions<'a>,
    /// Graphes dont la fusion forme le graphe par défaut, triés.
    default_graphs: Vec<Id>,
    /// Vues par graphe actif ([`id::NONE`] : le graphe par défaut du jeu de données).
    views: RefCell<FastMap<Id, Rc<GraphView>>>,
    /// Dernière vue employée : les motifs d'une même requête lisent le plus souvent
    /// le même graphe.
    last: RefCell<Option<(ActiveGraph, Rc<GraphView>)>>,
}

/// Nombre de vues qu'une évaluation retient ; au-delà elle les abandonne (le dépôt
/// partagé, s'il existe, les lui rendra).
const RETAINED_VIEWS: usize = 64;

fn key_hash(values: impl Iterator<Item = Id>) -> u64 {
    let mut hash = 0x9e37_79b9_7f4a_7c15u64;
    for value in values {
        hash = mix(hash ^ value);
    }
    hash
}

/// Évaluateur d'une requête sur un état du magasin.
pub struct Evaluator<'a> {
    pub(crate) dict: &'a TermDict<'a>,
    pub(crate) state: &'a State,
    pub(crate) dataset: &'a Dataset,
    caches: RefCell<Vec<Option<CacheEntry>>>,
    graph_names: OnceCell<Vec<Id>>,
    /// Graphes nommés du jeu de données de la requête, pour les tests d'appartenance.
    named_set: OnceCell<FastSet<Id>>,
    frame_counter: Cell<u64>,
    frame_pool: RefCell<Vec<Vec<Id>>>,
    no_frame: Vec<Id>,
    deadline: Option<Instant>,
    /// Unités de travail effectuées ; l'heure est consultée toutes les 4096 unités.
    ticks: Cell<u64>,
    /// Vrai une fois l'échéance constatée.
    expired: Cell<bool>,
    memory: Rc<MemoryBudget>,
    /// Vrai une fois le plafond de mémoire dépassé.
    exhausted: Cell<bool>,
    service: Option<&'a dyn ServiceHandler>,
    pub(crate) base_iri: Option<IriBase>,
    pub(crate) now: OnceCell<Id>,
    pub(crate) random: Cell<u64>,
    pub(crate) bnode_labels: RefCell<FastMap<Box<str>, Id>>,
    pub(crate) bnode_labels_used: Cell<bool>,
    pub(crate) regex_cache: RefCell<Option<(String, String, Rc<Regex>)>>,
    pub(crate) nodes_cache: RefCell<Option<(ActiveGraph, Rc<NodeList>)>>,
    entailment: Option<EntailmentState<'a>>,
}

impl<'a> Evaluator<'a> {
    pub fn new(
        dict: &'a TermDict<'a>,
        state: &'a State,
        dataset: &'a Dataset,
        slot_count: usize,
        cache_count: usize,
        options: &EvalOptions<'a>,
    ) -> Self {
        // Graine pseudo-aléatoire tirée de l'aléa que la bibliothèque standard réserve
        // à ses tables de hachage.
        let seed = {
            use std::hash::{BuildHasher, Hasher};
            std::collections::hash_map::RandomState::new().build_hasher().finish()
        };
        Self {
            dict,
            state,
            dataset,
            caches: RefCell::new((0..cache_count).map(|_| None).collect()),
            graph_names: OnceCell::new(),
            named_set: OnceCell::new(),
            frame_counter: Cell::new(0),
            frame_pool: RefCell::new(Vec::new()),
            no_frame: vec![id::NONE; slot_count],
            deadline: options.deadline.or_else(|| options.timeout.map(|t| Instant::now() + t)),
            ticks: Cell::new(0),
            expired: Cell::new(false),
            memory: Rc::new(MemoryBudget {
                limit: options.memory_limit.unwrap_or(u64::MAX),
                // La requête elle-même, puis la ligne de travail et son modèle vide
                // (une case par variable).
                used: Cell::new(
                    options.query_bytes.saturating_add((2 * slot_count * std::mem::size_of::<Id>()) as u64),
                ),
                terms: Cell::new(0),
                output: Cell::new(0),
            }),
            exhausted: Cell::new(false),
            service: options.service,
            base_iri: options.base_iri.and_then(|b| IriBase::parse(b).ok()),
            now: OnceCell::new(),
            random: Cell::new(seed | 1),
            bnode_labels: RefCell::new(FastMap::default()),
            bnode_labels_used: Cell::new(false),
            regex_cache: RefCell::new(None),
            nodes_cache: RefCell::new(None),
            entailment: options.entailment.filter(|entailment| entailment.regime != Entailment::Simple).map(|options| {
                let mut default_graphs = dataset.default.clone();
                default_graphs.sort_unstable();
                default_graphs.dedup();
                EntailmentState { options, default_graphs, views: RefCell::new(FastMap::default()), last: RefCell::new(None) }
            }),
        }
    }

    /// Ligne vide de la largeur du plan.
    pub fn new_row(&self) -> Row {
        vec![id::NONE; self.no_frame.len()]
    }

    /// Contexte initial : graphe par défaut, aucune solution de contexte.
    pub(crate) fn root_cx(&self) -> Cx<'_> {
        Cx { graph: ActiveGraph::Default, frame: &self.no_frame, frame_id: 0, frame_bound: false }
    }

    /// Évalue un motif depuis une ligne vide ; `emit` reçoit chaque solution.
    pub fn run(
        &self,
        node: &Node,
        emit: &mut dyn FnMut(&mut Row) -> Result<bool, EvalError>,
    ) -> Result<(), EvalError> {
        let mut row = self.new_row();
        self.eval(node, &mut row, self.root_cx(), &mut |row| {
            self.check_memory()?;
            emit(row)
        })?;
        self.check_expired()
    }

    /// Évalue une requête `SELECT` planifiée depuis une ligne vide.
    pub fn run_select(
        &self,
        plan: &SelectPlan,
        emit: &mut dyn FnMut(&mut Row) -> Result<bool, EvalError>,
    ) -> Result<(), EvalError> {
        let mut row = self.new_row();
        self.select(plan, &mut row, self.root_cx(), &mut |row| {
            self.check_memory()?;
            emit(row)
        })?;
        self.check_expired()
    }

    // ----- accès aux données ---------------------------------------------------------

    // ----- échéance ------------------------------------------------------------------
    //
    // Chaque quad parcouru, chaque ligne produite par une table ou un bloc de données
    // compte pour une unité de travail ; les opérations dont le coût dépend de la
    // taille de leurs opérandes (expressions régulières…) en comptent davantage.
    // L'heure n'est consultée que toutes les 4096 unités.

    /// Compte une unité de travail ; échoue une fois l'échéance passée.
    #[inline]
    pub(crate) fn tick(&self) -> Result<(), EvalError> {
        self.charge(1)
    }

    /// Compte `units` unités de travail ; échoue une fois l'échéance passée.
    #[inline]
    pub(crate) fn charge(&self, units: u64) -> Result<(), EvalError> {
        let before = self.ticks.get();
        let after = before.wrapping_add(units);
        self.ticks.set(after);
        if before >> 12 != after >> 12 { self.check_deadline() } else { Ok(()) }
    }

    #[cold]
    fn check_deadline(&self) -> Result<(), EvalError> {
        self.check_memory()?;
        if self.expired.get() {
            return Err(EvalError::Timeout);
        }
        match self.deadline {
            Some(deadline) if Instant::now() > deadline => {
                self.expire();
                Err(EvalError::Timeout)
            }
            _ => Ok(()),
        }
    }

    /// Échéance de l'évaluation, s'il y en a une.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// Note que l'échéance est passée. Sert aux fonctions qui ne peuvent rendre qu'une
    /// erreur d'expression : l'évaluation échoue à la prochaine unité de travail, au
    /// plus tard à son terme.
    pub(crate) fn expire(&self) {
        self.expired.set(true);
        // La prochaine unité franchit un seuil : l'échéance est aussitôt constatée.
        self.ticks.set(u64::MAX);
    }

    fn check_expired(&self) -> Result<(), EvalError> {
        self.check_memory()?;
        if self.expired.get() { Err(EvalError::Timeout) } else { Ok(()) }
    }

    // ----- mémoire -------------------------------------------------------------------
    //
    // Les structures qui conservent des résultats réservent leur taille auprès du
    // budget (`Reservation`) ; les termes calculés sont comptés par le dictionnaire
    // local. Le plafond est vérifié à chaque réservation, après chaque expression qui
    // a pu créer un terme, toutes les 4096 unités de travail, avant chaque solution
    // émise et au terme de l'évaluation.

    /// Réservation vide auprès du budget de mémoire de l'évaluation.
    pub(crate) fn reservation(&self) -> Reservation {
        Reservation { budget: Rc::clone(&self.memory), bytes: 0 }
    }

    /// Octets encore disponibles sous le plafond ([`u64::MAX`] sans plafond).
    #[inline]
    pub(crate) fn memory_left(&self) -> u64 {
        if self.memory.limit == u64::MAX {
            return u64::MAX;
        }
        self.memory.terms.set(self.dict.local_bytes());
        self.memory.limit.saturating_sub(self.memory.taken())
    }

    /// Note la mémoire que le puits des résultats conserve (voir
    /// [`crate::ResultSink::retained_bytes`]) : elle compte dans le même budget que les
    /// structures de l'évaluation. Échoue si le plafond est dépassé.
    #[inline]
    pub(crate) fn retain_output(&self, bytes: u64) -> Result<(), EvalError> {
        if bytes != self.memory.output.get() {
            self.memory.output.set(bytes);
            if self.memory.exceeded() {
                self.exhausted.set(true);
                return Err(EvalError::MemoryLimit);
            }
        }
        Ok(())
    }

    /// Échoue si le plafond de mémoire est dépassé.
    #[inline]
    pub(crate) fn check_memory(&self) -> Result<(), EvalError> {
        if self.memory.limit != u64::MAX {
            self.memory.terms.set(self.dict.local_bytes());
            if self.memory.exceeded() {
                self.exhausted.set(true);
            }
        }
        if self.exhausted.get() { Err(EvalError::MemoryLimit) } else { Ok(()) }
    }

    /// Note que le plafond de mémoire est atteint : l'évaluation échoue au prochain
    /// contrôle. Sert aux fonctions qui ne peuvent rendre qu'une erreur d'expression.
    pub(crate) fn exhaust(&self) {
        self.exhausted.set(true);
    }

    /// Vrai s'il reste de quoi construire un résultat de `bytes` octets ; sinon note
    /// le dépassement (voir [`Evaluator::exhaust`]).
    pub(crate) fn has_room(&self, bytes: usize) -> bool {
        if bytes as u64 <= self.memory_left() {
            true
        } else {
            self.exhaust();
            false
        }
    }

    /// Vue du graphe actif sous le régime d'inférence de l'évaluation ; sa fermeture
    /// est prise au dépôt partagé ou calculée à la première demande.
    fn view(&self, entailment: &EntailmentState<'a>, graph: ActiveGraph) -> Result<Rc<GraphView>, EvalError> {
        if let Some((known, view)) = &*entailment.last.borrow() {
            if *known == graph {
                return Ok(Rc::clone(view));
            }
        }
        let key = match graph {
            ActiveGraph::Default => id::NONE,
            ActiveGraph::Named(name) => name,
        };
        let known = entailment.views.borrow().get(&key).cloned();
        let view = match known {
            Some(view) => view,
            None => {
                let options = &entailment.options;
                let graphs: &[Id] = match &graph {
                    // Mutation : seul le premier des graphes fusionnés est complété.
                    ActiveGraph::Default if rusted_inference::mutation::is("sparql:merge-not-closed") => {
                        &entailment.default_graphs[..entailment.default_graphs.len().min(1)]
                    }
                    ActiveGraph::Default => &entailment.default_graphs,
                    ActiveGraph::Named(name) => std::slice::from_ref(name),
                };
                // Sous le régime D, la fermeture emploie des littéraux propres à la
                // requête : elle n'est pas partagée.
                let cache = options.cache.filter(|_| options.regime != Entailment::D);
                let key_regime =
                    if rusted_inference::mutation::is("cache:regime-ignored") { Entailment::Rdfs } else { options.regime };
                let closure_key = ClosureKey { graphs: graphs.into(), regime: key_regime };
                let closure = match cache.and_then(|cache| cache.get(&closure_key)) {
                    Some(closure) => closure,
                    None => {
                        let built = Closure::build(self.dict, self.state, graphs, options, &mut || self.check_deadline())?;
                        let built = Arc::new(built);
                        match cache {
                            Some(cache) => cache.insert(closure_key, built),
                            None => built,
                        }
                    }
                };
                let refuse = !rusted_inference::mutation::is("sparql:inconsistent-accepted");
                if let (Some(contradiction), OnInconsistent::Refuse, true) =
                    (closure.contradiction(), options.on_inconsistent, refuse)
                {
                    let name = match graph {
                        ActiveGraph::Default => "le graphe par défaut".to_owned(),
                        ActiveGraph::Named(name) => {
                            format!("le graphe {}", self.dict.decode(name).map(|term| term.to_string()).unwrap_or_default())
                        }
                    };
                    return Err(EvalError::Inconsistent(format!(
                        "dans {name}, sous le régime {}, {contradiction}",
                        options.regime
                    )));
                }
                let view = Rc::new(GraphView::bind(closure, self.dict));
                let mut views = entailment.views.borrow_mut();
                if views.len() >= RETAINED_VIEWS {
                    views.clear();
                }
                views.insert(key, Rc::clone(&view));
                view
            }
        };
        *entailment.last.borrow_mut() = Some((graph, Rc::clone(&view)));
        Ok(view)
    }

    /// Parcourt les triplets du graphe actif correspondant au motif (un composant nul
    /// est libre), sous le régime d'inférence de l'évaluation : les triplets explicites,
    /// puis les triplets déduits. Chaque triplet n'est donné qu'une fois.
    ///
    /// `s_written` et `o_written` signalent un terme écrit dans le motif, par opposition
    /// à la valeur d'une variable : voir [`GraphView::scan`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn scan(
        &self,
        graph: ActiveGraph,
        s: Id,
        p: Id,
        o: Id,
        s_written: bool,
        o_written: bool,
        f: &mut dyn FnMut([Id; 3]) -> Result<bool, EvalError>,
    ) -> Result<bool, EvalError> {
        let Some(entailment) = &self.entailment else {
            return self.scan_explicit(graph, s, p, o, f);
        };
        let view = self.view(entailment, graph)?;
        if !view.replaces_explicit() && !self.scan_explicit(graph, s, p, o, f)? {
            return Ok(false);
        }
        let bound_as_written = rusted_inference::mutation::is("sparql:bound-as-written");
        let (s_written, o_written) = (s_written || bound_as_written, o_written || bound_as_written);
        let graphs: &[Id] = match &graph {
            ActiveGraph::Default => &entailment.default_graphs,
            ActiveGraph::Named(name) => std::slice::from_ref(name),
        };
        view.scan(self.dict, self.state, graphs, [s, p, o], s_written, o_written, &mut |triple| {
            self.tick()?;
            f(triple)
        })
    }

    /// Triplets dont `resource` est le sujet, pour une description (`DESCRIBE`) : les
    /// triplets explicites, quel que soit le régime.
    pub(crate) fn scan_description(
        &self,
        graph: ActiveGraph,
        resource: Id,
        f: &mut dyn FnMut([Id; 3]) -> Result<bool, EvalError>,
    ) -> Result<bool, EvalError> {
        if rusted_inference::mutation::is("sparql:describe-entailed") {
            return self.scan(graph, resource, id::NONE, id::NONE, false, false, f);
        }
        self.scan_explicit(graph, resource, id::NONE, id::NONE, f)
    }

    /// Parcourt les triplets **explicites** du graphe actif correspondant au motif (un
    /// composant nul est libre). Le graphe par défaut d'un jeu de données à plusieurs
    /// graphes est leur fusion : un triplet présent dans plusieurs graphes n'est donné
    /// qu'une fois.
    pub(crate) fn scan_explicit(
        &self,
        graph: ActiveGraph,
        s: Id,
        p: Id,
        o: Id,
        f: &mut dyn FnMut([Id; 3]) -> Result<bool, EvalError>,
    ) -> Result<bool, EvalError> {
        let selector = |g: Id| if g == id::NONE { GraphSelector::Default } else { GraphSelector::Named(g) };
        match graph {
            ActiveGraph::Named(g) => {
                for quad in self.state.scan(GraphSelector::Named(g), s, p, o) {
                    self.tick()?;
                    if !f([quad[0], quad[1], quad[2]])? {
                        return Ok(false);
                    }
                }
            }
            ActiveGraph::Default => match self.dataset.default.as_slice() {
                [] => {}
                [g] => {
                    for quad in self.state.scan(selector(*g), s, p, o) {
                        self.tick()?;
                        if !f([quad[0], quad[1], quad[2]])? {
                            return Ok(false);
                        }
                    }
                }
                graphs => {
                    for (i, g) in graphs.iter().enumerate() {
                        for quad in self.state.scan(selector(*g), s, p, o) {
                            // Une recherche par graphe précédent : le travail compté
                            // suit le travail fait.
                            self.charge(1 + i as u64)?;
                            let duplicate = graphs[..i]
                                .iter()
                                .any(|&earlier| self.state.contains(&[quad[0], quad[1], quad[2], earlier]));
                            if !duplicate && !f([quad[0], quad[1], quad[2]])? {
                                return Ok(false);
                            }
                        }
                    }
                }
            },
        }
        Ok(true)
    }

    /// Noms des graphes nommés du jeu de données.
    ///
    /// Sans clause `FROM NAMED`, la liste est celle des graphes du magasin : elle a
    /// sa taille, et compte dans la mémoire de travail. Si elle ne tient pas sous le
    /// plafond, la liste rendue est vide et l'évaluation échoue au prochain contrôle.
    pub(crate) fn graph_names(&self) -> &[Id] {
        self.graph_names.get_or_init(|| match &self.dataset.named {
            // Déjà comptée : la liste a la taille des clauses de la requête.
            Some(named) => named.clone(),
            None => {
                let bytes = (self.state.graph_count() * std::mem::size_of::<Id>()) as u64;
                if bytes > self.memory_left() {
                    // La prochaine unité de travail constate l'échec.
                    self.exhausted.set(true);
                    self.ticks.set(u64::MAX);
                    return Vec::new();
                }
                self.memory.used.set(self.memory.used.get().saturating_add(bytes));
                self.state.graph_names().collect()
            }
        })
    }

    fn has_named_graph(&self, graph: Id) -> bool {
        /// En deçà, parcourir la liste coûte moins qu'un calcul de hachage.
        const SMALL: usize = 8;
        match &self.dataset.named {
            Some(named) if named.len() <= SMALL => named.contains(&graph),
            // Un ensemble, construit au premier appel : le test reste en temps constant
            // quel que soit le nombre de clauses `FROM NAMED` (sa mémoire est couverte
            // par celle, déjà comptée, des clauses de la requête).
            Some(named) => self.named_set.get_or_init(|| named.iter().copied().collect()).contains(&graph),
            None => self.state.contains_graph(graph),
        }
    }

    // ----- motifs --------------------------------------------------------------------

    /// Valeur d'un terme de motif dans la ligne : `Some(0)` s'il reste libre, `None`
    /// si aucune correspondance n'est possible.
    #[inline]
    pub(crate) fn resolve(&self, term: &PTerm, row: &Row) -> Option<Id> {
        match term {
            PTerm::Const(c) => Some(*c),
            PTerm::Var(slot) => Some(row[*slot]),
            PTerm::Triple(parts) => {
                let s = self.resolve(&parts[0], row)?;
                let p = self.resolve(&parts[1], row)?;
                let o = self.resolve(&parts[2], row)?;
                if s != id::NONE && p != id::NONE && o != id::NONE {
                    self.dict.find_triple(s, p, o)
                } else {
                    Some(id::NONE)
                }
            }
        }
    }

    /// Unifie un terme de motif avec une valeur, en liant ses variables libres.
    #[inline]
    pub(crate) fn bind(&self, term: &PTerm, value: Id, row: &mut Row, trail: &mut Trail) -> bool {
        match term {
            PTerm::Const(c) => *c == value,
            PTerm::Var(slot) => {
                let current = row[*slot];
                if current == id::NONE {
                    row[*slot] = value;
                    trail.push(*slot, id::NONE);
                    true
                } else {
                    current == value
                }
            }
            PTerm::Triple(parts) => match self.dict.triple_components(value) {
                Some([s, p, o]) => {
                    self.bind(&parts[0], s, row, trail)
                        && self.bind(&parts[1], p, row, trail)
                        && self.bind(&parts[2], o, row, trail)
                }
                None => false,
            },
        }
    }

    pub(crate) fn steps(
        &self,
        steps: &[Step],
        row: &mut Row,
        cx: Cx<'_>,
        emit: Emit<'_>,
    ) -> Result<bool, EvalError> {
        let Some((step, rest)) = steps.split_first() else { return emit(row) };
        match step {
            Step::Filter(expr) => {
                if self.test(expr, row, cx)? {
                    self.steps(rest, row, cx, emit)
                } else {
                    Ok(true)
                }
            }
            Step::Triple { s, p, o } => {
                let (Some(sv), Some(pv), Some(ov)) =
                    (self.resolve(s, row), self.resolve(p, row), self.resolve(o, row))
                else {
                    return Ok(true);
                };
                let (s_written, o_written) = (matches!(s, PTerm::Const(_)), matches!(o, PTerm::Const(_)));
                self.scan(cx.graph, sv, pv, ov, s_written, o_written, &mut |[qs, qp, qo]| {
                    let mut trail = Trail::new();
                    let matched = (sv != id::NONE || self.bind(s, qs, row, &mut trail))
                        && (pv != id::NONE || self.bind(p, qp, row, &mut trail))
                        && (ov != id::NONE || self.bind(o, qo, row, &mut trail));
                    let result = if matched { self.steps(rest, row, cx, &mut *emit) } else { Ok(true) };
                    trail.restore(row);
                    result
                })
            }
            Step::Path { s, path, o } => {
                let (Some(sv), Some(ov)) = (self.resolve(s, row), self.resolve(o, row)) else {
                    return Ok(true);
                };
                let (s_term, o_term) = (matches!(s, PTerm::Const(_)), matches!(o, PTerm::Const(_)));
                self.eval_path(path, sv, ov, s_term, o_term, cx.graph, true, &mut |ps, po| {
                    let mut trail = Trail::new();
                    let matched = (sv != id::NONE || self.bind(s, ps, row, &mut trail))
                        && (ov != id::NONE || self.bind(o, po, row, &mut trail));
                    let result = if matched { self.steps(rest, row, cx, &mut *emit) } else { Ok(true) };
                    trail.restore(row);
                    result
                })
            }
        }
    }

    /// Évalue `node` dans le contexte de `row` : appelle `emit` pour chaque solution
    /// compatible, la ligne étant complétée le temps de l'appel.
    pub(crate) fn eval(
        &self,
        node: &Node,
        row: &mut Row,
        cx: Cx<'_>,
        emit: Emit<'_>,
    ) -> Result<bool, EvalError> {
        self.tick()?;
        match node {
            Node::Unit => emit(row),
            Node::Bgp(steps) => self.steps(steps, row, cx, emit),
            Node::Join(left, right) => {
                self.eval(left, row, cx, &mut |row| self.eval(right, row, cx, &mut *emit))
            }
            Node::LeftJoin { left, right, filter } => self.eval(left, row, cx, &mut |row| {
                let mut found = false;
                let proceed = self.eval(right, row, cx, &mut |row| {
                    if let Some(filter) = filter {
                        if !self.test(filter, row, cx)? {
                            return Ok(true);
                        }
                    }
                    found = true;
                    emit(row)
                })?;
                if !proceed {
                    return Ok(false);
                }
                if found { Ok(true) } else { emit(row) }
            }),
            Node::Filter { expr, inner } => self.eval(inner, row, cx, &mut |row| {
                if self.test(expr, row, cx)? { emit(row) } else { Ok(true) }
            }),
            Node::Union(left, right) => {
                Ok(self.eval(left, row, cx, &mut *emit)? && self.eval(right, row, cx, emit)?)
            }
            Node::Graph { name, inner } => {
                let fixed = match name {
                    PTerm::Const(g) => *g,
                    PTerm::Var(slot) => row[*slot],
                    PTerm::Triple(_) => return Ok(true),
                };
                if fixed != id::NONE {
                    if !self.has_named_graph(fixed) {
                        return Ok(true);
                    }
                    return self.eval(inner, row, Cx { graph: ActiveGraph::Named(fixed), ..cx }, emit);
                }
                let PTerm::Var(slot) = name else { return Ok(true) };
                for &graph in self.graph_names() {
                    row[*slot] = graph;
                    let proceed =
                        self.eval(inner, row, Cx { graph: ActiveGraph::Named(graph), ..cx }, &mut *emit);
                    row[*slot] = id::NONE;
                    if !proceed? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Node::Extend { inner, slot, expr } => self.eval(inner, row, cx, &mut |row| {
                let value = self.expr(expr, row, cx)?;
                let old = row[*slot];
                if old != id::NONE {
                    // Variable déjà liée par le contexte : la solution étendue doit
                    // lui être compatible.
                    return if value == id::NONE || value == old { emit(row) } else { Ok(true) };
                }
                row[*slot] = value;
                let result = emit(row);
                row[*slot] = id::NONE;
                result
            }),
            Node::Minus { left, right, kind } => match kind {
                MinusKind::Correlated => self.eval(left, row, cx, &mut |row| {
                    let mut found = false;
                    self.eval(right, row, cx, &mut |_| {
                        found = true;
                        Ok(false)
                    })?;
                    if found { Ok(true) } else { emit(row) }
                }),
                MinusKind::Table { hide, columns, mentioned, cache } => {
                    let mut table: Option<Rc<Table>> = None;
                    self.eval(left, row, cx, &mut |row| {
                        let table = match &table {
                            Some(table) => Rc::clone(table),
                            None => {
                                let built =
                                    self.materialize(right, hide, columns, &[], mentioned, *cache, row, cx)?;
                                table = Some(Rc::clone(&built));
                                built
                            }
                        };
                        self.charge(table.len as u64)?;
                        let excluded = (0..table.len).any(|i| {
                            let mut shared = cx.frame_bound;
                            for (&slot, &value) in columns.iter().zip(table.row(i)) {
                                let current = row[slot];
                                if current != id::NONE && value != id::NONE {
                                    if current != value {
                                        return false;
                                    }
                                    shared = true;
                                }
                            }
                            shared
                        });
                        if excluded { Ok(true) } else { emit(row) }
                    })
                }
            },
            Node::Values { slots, rows } => self.values(slots, rows, row, emit),
            Node::Service(plan) => self.service(plan, row, emit),
            Node::Select(plan) => self.select(plan, row, cx, emit),
            Node::Isolated(plan) => self.isolated(plan, row, cx, emit),
        }
    }

    /// Jointure de la ligne avec des données en ligne (`VALUES`).
    pub(crate) fn values(
        &self,
        slots: &[Slot],
        rows: &[Vec<Id>],
        row: &mut Row,
        emit: Emit<'_>,
    ) -> Result<bool, EvalError> {
        'rows: for values in rows {
            self.tick()?;
            let mut trail = Trail::new();
            for (&slot, &value) in slots.iter().zip(values) {
                if value == id::NONE {
                    continue;
                }
                let current = row[slot];
                if current == id::NONE {
                    trail.set(row, slot, value);
                } else if current != value {
                    trail.restore(row);
                    continue 'rows;
                }
            }
            let result = emit(row);
            trail.restore(row);
            if !result? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn service(&self, plan: &ServicePlan, row: &mut Row, emit: Emit<'_>) -> Result<bool, EvalError> {
        let endpoint = match &plan.name {
            PTerm::Const(g) => *g,
            PTerm::Var(slot) => row[*slot],
            PTerm::Triple(_) => id::NONE,
        };
        let Some(handler) = self.service else {
            // La fédération n'est pas autorisée : ce n'est pas l'échec d'un service.
            return if plan.silent {
                emit(row)
            } else {
                Err(EvalError::Unsupported("les appels SERVICE ne sont pas autorisés".to_owned()))
            };
        };
        let result = (|| {
            let iri = self.dict.iri_str(endpoint).ok_or_else(|| {
                ServiceError::Failed("le nom du service n'est pas une IRI (variable non liée ?)".to_owned())
            })?;
            handler.call_within(&iri, &plan.query, self.memory_left())
        })();
        let (variables, rows) = match result {
            Ok(results) => results,
            // Ce n'est pas le service qui a échoué, c'est la requête qui manque de
            // mémoire : `SILENT` ne le masque pas.
            Err(ServiceError::TooLarge) => return Err(EvalError::MemoryLimit),
            Err(ServiceError::Failed(_)) if plan.silent => return emit(row),
            Err(ServiceError::Failed(message)) => return Err(EvalError::Service(message)),
        };
        // Les solutions reçues occupent la mémoire jusqu'à la fin de la jointure.
        let mut memory = self.reservation();
        for values in &rows {
            memory.grow(crate::results::solution_bytes(values))?;
        }
        let by_name: FastMap<&str, Slot> = plan.variables.iter().map(|(name, slot)| (name.as_str(), *slot)).collect();
        let slots: Vec<Option<Slot>> = variables.iter().map(|name| by_name.get(name.as_str()).copied()).collect();
        let mut blank_nodes = FastMap::default();
        'rows: for values in rows {
            self.tick()?;
            self.check_memory()?;
            let mut trail = Trail::new();
            for (slot, term) in slots.iter().zip(&values) {
                let (Some(slot), Some(term)) = (slot, term) else { continue };
                let value = self.dict.encode(term, &mut blank_nodes);
                let current = row[*slot];
                if current == id::NONE {
                    trail.set(row, *slot, value);
                } else if current != value {
                    trail.restore(row);
                    continue 'rows;
                }
            }
            let result = emit(row);
            trail.restore(row);
            if !result? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // ----- sous-motifs isolés --------------------------------------------------------

    /// Table des solutions de `inner`, évalué sans les liaisons du contexte.
    #[allow(clippy::too_many_arguments)]
    fn materialize(
        &self,
        inner: &Node,
        hide: &[Slot],
        columns: &[Slot],
        key: &[usize],
        mentioned: &[Slot],
        cache: usize,
        row: &mut Row,
        cx: Cx<'_>,
    ) -> Result<Rc<Table>, EvalError> {
        let graph_key = match cx.graph {
            ActiveGraph::Default => id::NONE,
            ActiveGraph::Named(g) => g,
        };
        // La table dépend de la solution de contexte si celle-ci lie une variable
        // mentionnée par le sous-motif.
        let frame_key = if mentioned.iter().any(|&slot| cx.frame[slot] != id::NONE) { cx.frame_id } else { 0 };
        if let Some(entry) = &self.caches.borrow()[cache] {
            if entry.graph == graph_key && entry.frame == frame_key {
                return Ok(Rc::clone(&entry.table));
            }
        }
        let mut trail = Trail::new();
        for &slot in hide {
            if row[slot] != id::NONE && cx.frame[slot] == id::NONE {
                trail.set(row, slot, id::NONE);
            }
        }
        // L'ancienne table de cet emplacement ne servira plus : sa mémoire est rendue
        // avant de construire la suivante.
        self.caches.borrow_mut()[cache] = None;
        let mut memory = self.reservation();
        let mut charged = 0usize;
        let mut data: Vec<Id> = Vec::new();
        let mut len = 0usize;
        let result = self.eval(inner, row, cx, &mut |row| {
            data.extend(columns.iter().map(|&slot| row[slot]));
            len += 1;
            memory.track_capacity(&mut charged, data.capacity(), std::mem::size_of::<Id>())?;
            Ok(true)
        });
        trail.restore(row);
        result?;
        let width = columns.len();
        let index = if key.is_empty() {
            None
        } else {
            let mut index: FastMap<u64, Vec<u32>> = FastMap::default();
            for i in 0..len {
                let values = &data[i * width..(i + 1) * width];
                let rows = index.entry(key_hash(key.iter().map(|&k| values[k]))).or_default();
                memory.grow(if rows.is_empty() { cost::INDEX_KEY } else { cost::INDEX_ROW })?;
                rows.push(i as u32);
            }
            Some(index)
        };
        let table = Rc::new(Table { width, len, data, index, _memory: memory });
        self.caches.borrow_mut()[cache] =
            Some(CacheEntry { graph: graph_key, frame: frame_key, table: Rc::clone(&table) });
        Ok(table)
    }

    fn isolated(
        &self,
        plan: &IsolatedPlan,
        row: &mut Row,
        cx: Cx<'_>,
        emit: Emit<'_>,
    ) -> Result<bool, EvalError> {
        let table =
            self.materialize(&plan.inner, &plan.hide, &plan.columns, &plan.key, &plan.mentioned, plan.cache, row, cx)?;
        let mut join = |index: usize, row: &mut Row| -> Result<bool, EvalError> {
            self.tick()?;
            let mut trail = Trail::new();
            for (&slot, &value) in plan.columns.iter().zip(table.row(index)) {
                if value == id::NONE {
                    continue;
                }
                let current = row[slot];
                if current == id::NONE {
                    trail.set(row, slot, value);
                } else if current != value {
                    trail.restore(row);
                    return Ok(true);
                }
            }
            let result = emit(row);
            trail.restore(row);
            result
        };
        let keyed = match &table.index {
            Some(index) if plan.key.iter().all(|&k| row[plan.columns[k]] != id::NONE) => {
                Some(index.get(&key_hash(plan.key.iter().map(|&k| row[plan.columns[k]]))))
            }
            _ => None,
        };
        match keyed {
            Some(None) => {}
            Some(Some(candidates)) => {
                for &index in candidates {
                    if !join(index as usize, row)? {
                        return Ok(false);
                    }
                }
            }
            None => {
                for index in 0..table.len {
                    if !join(index, row)? {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }

    // ----- EXISTS --------------------------------------------------------------------

    /// Évalue `EXISTS` sur la solution portée par `row` (SPARQL 1.2, § 17.4.1.4) : le
    /// motif est évalué avec cette solution pour solution de contexte.
    pub(crate) fn exists(&self, plan: &ExistsPlan, row: &mut Row, cx: Cx<'_>) -> Result<bool, EvalError> {
        // Les liaisons du contexte d'évaluation qui n'appartiennent pas à la solution
        // testée ne doivent pas être visibles du motif.
        let mut trail = Trail::new();
        for &slot in &plan.hide {
            let visible = cx.frame[slot];
            if row[slot] != visible {
                trail.set(row, slot, visible);
            }
        }
        for &slot in &plan.clear {
            if row[slot] != id::NONE {
                trail.set(row, slot, id::NONE);
            }
        }
        let recycled = self.frame_pool.borrow_mut().pop();
        let mut frame = match recycled {
            Some(frame) => frame,
            None => {
                // Une copie de la ligne par niveau de `EXISTS` imbriqué ; elle rejoint
                // la réserve : comptée une fois pour toutes.
                self.memory.used.set(self.memory.used.get().saturating_add(std::mem::size_of_val(&row[..]) as u64));
                self.check_memory()?;
                Vec::new()
            }
        };
        frame.clear();
        frame.extend_from_slice(row);
        let frame_id = self.frame_counter.get() + 1;
        self.frame_counter.set(frame_id);
        let inner = Cx {
            graph: cx.graph,
            frame: &frame,
            frame_id,
            frame_bound: frame.iter().any(|&v| v != id::NONE),
        };
        let mut found = false;
        let result = self.eval(&plan.pattern, row, inner, &mut |_| {
            found = true;
            Ok(false)
        });
        trail.restore(row);
        self.frame_pool.borrow_mut().push(frame);
        result?;
        Ok(found)
    }

    // ----- SELECT --------------------------------------------------------------------

    /// Évalue une requête ou sous-requête `SELECT` : regroupement, `HAVING`, `VALUES`
    /// final, expressions projetées, tri, `DISTINCT`, tranche.
    pub(crate) fn select(
        &self,
        plan: &SelectPlan,
        row: &mut Row,
        cx: Cx<'_>,
        emit: Emit<'_>,
    ) -> Result<bool, EvalError> {
        if plan.limit == Some(0) {
            return Ok(true);
        }
        let mut st = SelectState {
            seen: plan.distinct.then(FastSet::default),
            skipped: 0,
            emitted: 0,
            stopped: false,
            sorted: Vec::new(),
            sorted_charged: 0,
            sequence: 0,
            sort_memory: self.reservation(),
            seen_memory: self.reservation(),
            group_memory: self.reservation(),
        };
        match &plan.group {
            None => {
                self.eval(&plan.pattern, row, cx, &mut |row| self.select_row(plan, row, cx, &mut st, &mut *emit))?;
            }
            Some(group) => {
                self.grouped(plan, group, row, cx, &mut st, &mut *emit)?;
            }
        }
        if !plan.order_by.is_empty() && !st.stopped {
            let mut sorted = std::mem::take(&mut st.sorted);
            // Tri partiel quand seule une tranche initiale est demandée.
            if let Some(keep) = Self::sorted_prefix(plan) {
                self.keep_first(plan, &mut sorted, keep);
            }
            sorted.sort_unstable_by(|a, b| self.sorted_cmp(plan, a, b));
            for sorted_row in sorted {
                self.tick()?;
                let mut trail = Trail::new();
                for (&slot, &value) in plan.projection.iter().zip(&sorted_row.values) {
                    trail.set(row, slot, value);
                }
                let result = self.select_output(plan, row, cx, &mut st, &mut *emit);
                trail.restore(row);
                if !result? {
                    break;
                }
            }
        }
        Ok(!st.stopped)
    }

    /// Traite une solution du motif (ou d'un groupe) : `HAVING` puis `VALUES` final.
    pub(crate) fn select_row(
        &self,
        plan: &SelectPlan,
        row: &mut Row,
        cx: Cx<'_>,
        st: &mut SelectState,
        emit: Emit<'_>,
    ) -> Result<bool, EvalError> {
        if let Some(having) = &plan.having {
            if !self.test(having, row, cx)? {
                return Ok(true);
            }
        }
        match &plan.values {
            None => self.select_extend(plan, row, cx, st, emit),
            Some((slots, rows)) => {
                self.values(slots, rows, row, &mut |row| self.select_extend(plan, row, cx, st, &mut *emit))
            }
        }
    }

    /// Calcule les expressions projetées, puis trie ou émet.
    fn select_extend(
        &self,
        plan: &SelectPlan,
        row: &mut Row,
        cx: Cx<'_>,
        st: &mut SelectState,
        emit: Emit<'_>,
    ) -> Result<bool, EvalError> {
        self.reset_bnode_labels();
        let mut trail = Trail::new();
        let mut compatible = true;
        for (slot, expr) in &plan.extends {
            let value = self.expr(expr, row, cx)?;
            let old = row[*slot];
            if old == id::NONE {
                trail.set(row, *slot, value);
            } else if value != id::NONE && value != old {
                compatible = false;
                break;
            }
        }
        let result = if !compatible {
            Ok(true)
        } else if plan.order_by.is_empty() {
            self.select_output(plan, row, cx, st, emit)
        } else {
            let mut keys = Vec::with_capacity(plan.order_by.len());
            let mut failure = None;
            for (expr, _) in &plan.order_by {
                match self.expr(expr, row, cx) {
                    Ok(key) => keys.push(key),
                    Err(e) => {
                        failure = Some(e);
                        break;
                    }
                }
            }
            match failure {
                Some(e) => Err(e),
                None => {
                    let values = plan.projection.iter().map(|&slot| row[slot]).collect();
                    let sequence = st.sequence;
                    st.sequence += 1;
                    let numeric = keys.iter().map(|&key| self.numeric_sort_value(key)).collect();
                    st.sorted.push(SortedRow { keys, numeric, values, sequence });
                    // La ligne compte pour ses trois blocs, et le vecteur qui la porte
                    // pour sa capacité.
                    let row_blocks = SortedRow::blocks(plan.order_by.len(), plan.projection.len());
                    let row_size = std::mem::size_of::<SortedRow>();
                    // Seule une tranche initiale est demandée : les lignes qui n'en
                    // feront pas partie sont écartées au fil de l'eau, et la mémoire
                    // du tri reste proportionnelle à la tranche.
                    let truncated = match Self::sorted_prefix(plan) {
                        Some(keep) if st.sorted.len() >= keep.saturating_mul(2).max(1024) => {
                            self.keep_first(plan, &mut st.sorted, keep);
                            true
                        }
                        _ => false,
                    };
                    let charged = if truncated {
                        // Le vecteur garde sa capacité ; les lignes écartées rendent
                        // leurs blocs.
                        st.sort_memory.shrink_to(
                            st.sorted_charged.saturating_mul(row_size)
                                + st.sorted.len().saturating_mul(row_blocks),
                        );
                        Ok(())
                    } else {
                        st.sort_memory.grow(row_blocks)
                    };
                    charged
                        .and_then(|()| {
                            st.sort_memory.track_capacity(&mut st.sorted_charged, st.sorted.capacity(), row_size)
                        })
                        .map(|()| true)
                }
            }
        };
        trail.restore(row);
        result
    }

    /// Nombre de lignes triées à conserver quand la requête ne demande qu'une tranche
    /// initiale (`LIMIT` sans `DISTINCT`).
    fn sorted_prefix(plan: &SelectPlan) -> Option<usize> {
        match (plan.limit, plan.distinct) {
            (Some(limit), false) => Some(limit.saturating_add(plan.offset)),
            _ => None,
        }
    }

    /// Ordre du `ORDER BY` ; à clés égales, l'ordre d'arrivée.
    fn sorted_cmp(&self, plan: &SelectPlan, a: &SortedRow, b: &SortedRow) -> std::cmp::Ordering {
        for (index, (_, descending)) in plan.order_by.iter().enumerate() {
            let order = match (a.numeric[index], b.numeric[index]) {
                // Deux nombres d'approximations différentes : inutile de les décoder.
                (Some(x), Some(y)) if x != y => if x < y { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater },
                _ => self.order_cmp(a.keys[index], b.keys[index]),
            };
            if order != std::cmp::Ordering::Equal {
                return if *descending { order.reverse() } else { order };
            }
        }
        a.sequence.cmp(&b.sequence)
    }

    /// Ne conserve que les `keep` premières lignes dans l'ordre du tri (sans les trier).
    fn keep_first(&self, plan: &SelectPlan, sorted: &mut Vec<SortedRow>, keep: usize) {
        if keep == 0 {
            sorted.clear();
        } else if keep < sorted.len() {
            sorted.select_nth_unstable_by(keep, |a, b| self.sorted_cmp(plan, a, b));
            sorted.truncate(keep);
        }
    }

    /// Applique `DISTINCT`, `OFFSET` et `LIMIT` à une solution prête, puis l'émet.
    fn select_output(
        &self,
        plan: &SelectPlan,
        row: &mut Row,
        cx: Cx<'_>,
        st: &mut SelectState,
        emit: Emit<'_>,
    ) -> Result<bool, EvalError> {
        if let Some(seen) = &mut st.seen {
            let key: Box<[Id]> = plan.projection.iter().map(|&slot| row[slot]).collect();
            if !seen.insert(key) {
                return Ok(true);
            }
            st.seen_memory.grow(cost::row_set_entry(plan.projection.len()))?;
        }
        if st.skipped < plan.offset {
            st.skipped += 1;
            return Ok(true);
        }
        // Les variables internes d'une sous-requête ne sont pas visibles de la suite,
        // sauf celles que la solution de contexte lie déjà.
        let mut trail = Trail::new();
        for &slot in &plan.hide_on_emit {
            if row[slot] != id::NONE && cx.frame[slot] == id::NONE {
                trail.set(row, slot, id::NONE);
            }
        }
        let result = emit(row);
        trail.restore(row);
        if !result? {
            st.stopped = true;
            return Ok(false);
        }
        st.emitted += 1;
        Ok(!plan.limit.is_some_and(|limit| st.emitted >= limit))
    }
}

/// Ligne en attente de tri.
pub(crate) struct SortedRow {
    keys: Vec<Id>,
    /// Valeur numérique approchée de chaque clé qui est un nombre.
    numeric: Vec<Option<f64>>,
    values: Vec<Id>,
    sequence: usize,
}

impl SortedRow {
    /// Mémoire des trois blocs d'une ligne de `keys` clés et `values` valeurs (clés,
    /// approximations numériques, valeurs) ; la ligne elle-même est comptée avec la
    /// capacité du vecteur qui la porte.
    fn blocks(keys: usize, values: usize) -> usize {
        cost::heap_block(keys * std::mem::size_of::<Id>())
            + cost::heap_block(keys * std::mem::size_of::<Option<f64>>())
            + cost::heap_block(values * std::mem::size_of::<Id>())
    }
}

/// État d'exécution d'un `SELECT`.
pub(crate) struct SelectState {
    seen: Option<FastSet<Box<[Id]>>>,
    skipped: usize,
    emitted: usize,
    /// Vrai si la suite du traitement a demandé l'arrêt.
    stopped: bool,
    sorted: Vec<SortedRow>,
    /// Capacité de `sorted` déjà comptée dans `sort_memory`.
    sorted_charged: usize,
    /// Rang d'arrivée de la prochaine ligne à trier.
    sequence: usize,
    /// Mémoire réservée pour les lignes à trier, pour les lignes distinctes, pour les
    /// groupes.
    sort_memory: Reservation,
    seen_memory: Reservation,
    pub(crate) group_memory: Reservation,
}
