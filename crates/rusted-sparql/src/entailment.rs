//! Inférence : fermeture des graphes actifs et vue qu'en a l'évaluation.
//!
//! Sous un régime d'inférence, la recherche d'un motif de triplet rend les triplets
//! explicites du graphe actif — lus dans le magasin comme sans inférence — puis ses
//! triplets **déduits**, tenus en mémoire dans une [`Closure`]. Rien n'est écrit dans
//! le magasin : ni triplet, ni terme.
//!
//! Une fermeture vaut pour un graphe actif (un graphe, ou la fusion de plusieurs) et
//! pour un état du magasin. Elle emploie les identifiants du magasin, plus des
//! identifiants **privés** pour ce que le dictionnaire peut ne pas contenir : le
//! vocabulaire RDFS et les témoins. Une [`GraphView`] lie une fermeture à une requête
//! en traduisant ces termes privés dans le dictionnaire de la requête.
//!
//! La conception est décrite dans `docs/inference/04-architecture-et-specifications-techniques.md`.

use crate::error::EvalError;
use rusted_inference::consistency::{self, Contradiction};
use rusted_inference::datatype::{Datatype, Interpretation, Recognized, interpret, is_xsd_string};
use rusted_inference::engine::Saturation;
use rusted_inference::graph::Values;
use rusted_inference::index::TripleSet;
use rusted_inference::regime::{Interner, Regime, Theory};
use rusted_inference::view::{AbsentObject, View};
use rusted_inference::vocab::container_membership_index;
use rusted_inference::{Kind, Source, Terms};
use rusted_storage::hash::{FastMap, FastSet};
use rusted_storage::id::{self, Id};
use rusted_storage::{GraphSelector, State, TermDict};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

type Triple = [Id; 3];

/// Régime d'inférence d'une requête.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, PartialOrd, Ord)]
pub enum Entailment {
    /// Aucune inférence : appariement simple.
    #[default]
    Simple,
    /// Inférence RDF.
    Rdf,
    /// Inférence RDFS.
    Rdfs,
    /// Fragment ρdf de RDFS : sous-classes, sous-propriétés, domaines, co-domaines, types.
    RhoDf,
    /// Inférence RDFS avec les types de données de [`Recognized::sparql_d`].
    D,
}

impl Entailment {
    /// Tous les régimes.
    pub const ALL: [Entailment; 5] = [Entailment::Simple, Entailment::Rdf, Entailment::Rdfs, Entailment::RhoDf, Entailment::D];

    /// Nom du régime dans les options : `simple`, `rdf`, `rdfs`, `rhodf`, `d`.
    pub const fn name(self) -> &'static str {
        match self {
            Entailment::Simple => "simple",
            Entailment::Rdf => "rdf",
            Entailment::Rdfs => "rdfs",
            Entailment::RhoDf => "rhodf",
            Entailment::D => "d",
        }
    }

    /// Régime nommé par `name` (sans égard à la casse), ou par son IRI du W3C.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|regime| regime.name().eq_ignore_ascii_case(name) || regime.iri().is_some_and(|iri| iri == name))
    }

    /// IRI du régime dans l'espace `http://www.w3.org/ns/entailment/`, s'il y est défini.
    pub const fn iri(self) -> Option<&'static str> {
        match self {
            Entailment::Simple => Some("http://www.w3.org/ns/entailment/Simple"),
            Entailment::Rdf => Some("http://www.w3.org/ns/entailment/RDF"),
            Entailment::Rdfs => Some("http://www.w3.org/ns/entailment/RDFS"),
            Entailment::D => Some("http://www.w3.org/ns/entailment/D"),
            Entailment::RhoDf => None,
        }
    }

    /// Table de règles du régime.
    pub const fn regime(self) -> Regime {
        match self {
            Entailment::Simple => Regime::Simple,
            Entailment::Rdf => Regime::Rdf,
            Entailment::Rdfs | Entailment::D => Regime::Rdfs,
            Entailment::RhoDf => Regime::RhoDf,
        }
    }

    /// Types de données reconnus par le régime.
    pub fn recognized(self) -> Recognized {
        match self {
            Entailment::Simple | Entailment::RhoDf => Recognized::none(),
            Entailment::Rdf | Entailment::Rdfs => Recognized::base(),
            Entailment::D => Recognized::sparql_d(),
        }
    }
}

impl std::fmt::Display for Entailment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Conduite face à un graphe incohérent.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum OnInconsistent {
    /// Refuser la requête ([`EvalError::Inconsistent`]).
    #[default]
    Refuse,
    /// Répondre quand même, par les seules déductions des règles.
    Ignore,
}

/// Budget mémoire des triplets déduits, commun aux fermetures d'un magasin.
#[derive(Debug)]
pub struct Budget {
    limit: u64,
    used: AtomicU64,
}

impl Budget {
    /// Budget de `limit` octets.
    pub fn new(limit: u64) -> Self {
        Budget { limit, used: AtomicU64::new(0) }
    }

    /// Plafond, en octets.
    pub fn limit(&self) -> u64 {
        self.limit
    }

    /// Octets imputés.
    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }
}

/// Part du budget prise par une structure ; rendue à sa destruction.
#[derive(Debug, Default)]
struct Charge {
    budget: Option<Arc<Budget>>,
    bytes: u64,
}

impl Charge {
    fn new(budget: Option<&Arc<Budget>>) -> Self {
        Charge { budget: budget.cloned(), bytes: 0 }
    }

    /// Porte l'imputation à `bytes` ; faux si le budget est dépassé (l'imputation est
    /// faite malgré tout : elle sera rendue à la destruction).
    fn set(&mut self, bytes: u64) -> bool {
        let Some(budget) = &self.budget else { return true };
        if bytes >= self.bytes {
            let grown = budget.used.fetch_add(bytes - self.bytes, Ordering::Relaxed) + (bytes - self.bytes);
            self.bytes = bytes;
            grown <= budget.limit
        } else {
            budget.used.fetch_sub(self.bytes - bytes, Ordering::Relaxed);
            self.bytes = bytes;
            true
        }
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        if let Some(budget) = &self.budget {
            budget.used.fetch_sub(self.bytes, Ordering::Relaxed);
        }
    }
}

/// Clé d'une fermeture : les graphes fusionnés (triés, sans répétition ; [`id::NONE`]
/// désigne le graphe par défaut du magasin) et le régime.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ClosureKey {
    pub graphs: Box<[Id]>,
    pub regime: Entailment,
}

/// Dépôt de fermetures partagé entre les requêtes qui lisent un même état du magasin.
///
/// Il appartient à qui le tient de ne servir une fermeture que pour l'état pour lequel
/// elle a été calculée.
pub trait ClosureCache: Sync {
    /// Fermeture déposée sous cette clé.
    fn get(&self, key: &ClosureKey) -> Option<Arc<Closure>>;

    /// Dépose une fermeture ; rend celle à employer — une fermeture déposée entre-temps
    /// sous la même clé par une autre requête, ou celle-ci.
    fn insert(&self, key: ClosureKey, closure: Arc<Closure>) -> Arc<Closure>;

    /// Base d'un régime : la fermeture du graphe vide.
    fn base(&self, regime: Entailment) -> Option<Arc<Base>>;

    /// Dépose la base d'un régime.
    fn insert_base(&self, regime: Entailment, base: Arc<Base>);

    /// Abandonne ce que le dépôt retient, pour rendre de la mémoire au budget.
    fn evict(&self);
}

/// Options d'inférence d'une évaluation.
#[derive(Clone, Copy, Default)]
pub struct EntailmentOptions<'a> {
    pub regime: Entailment,
    pub on_inconsistent: OnInconsistent,
    /// Budget mémoire des triplets déduits ; sans lui, pas de plafond.
    pub budget: Option<&'a Arc<Budget>>,
    /// Dépôt des fermetures ; sans lui, elles sont recalculées à chaque évaluation.
    pub cache: Option<&'a dyn ClosureCache>,
}

/// Rang à partir duquel sont numérotés les identifiants privés d'une fermeture.
const PRIVATE_BASE: u64 = 1 << 38;

/// Noms que la théorie d'une fermeture donne à ses termes. Les IRI que le dictionnaire
/// du magasin ignore sont privées : leurs identifiants sont pris parmi les identifiants
/// locaux, où aucun identifiant du magasin ne se trouve.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TheoryNames {
    /// IRI privées : identifiant et texte.
    private: Vec<(Id, Box<str>)>,
    /// IRI que le dictionnaire connaissait : identifiant du magasin et texte.
    stored: Vec<(Id, Box<str>)>,
    /// Nombre de témoins, nœuds anonymes privés.
    witnesses: u64,
}

/// Fournit à une théorie les termes du dictionnaire, ou des termes privés.
struct Setup<'d, 'a> {
    dict: &'d TermDict<'a>,
    names: TheoryNames,
    /// Identifiant déjà donné à chaque IRI.
    decided: FastMap<Box<str>, Id>,
}

impl<'d, 'a> Setup<'d, 'a> {
    fn new(dict: &'d TermDict<'a>) -> Self {
        Setup { dict, names: TheoryNames::default(), decided: FastMap::default() }
    }
}

impl Interner for Setup<'_, '_> {
    fn iri(&mut self, iri: &str) -> Id {
        // Une IRI garde l'identifiant qu'elle a reçu à sa première rencontre : un écrivain
        // peut la faire entrer au dictionnaire pendant que la théorie se construit, et
        // celle-ci ne doit pas la connaître sous deux noms.
        if let Some(&decided) = self.decided.get(iri) {
            if rusted_inference::mutation::is("sparql:theory-names-not-kept") {
                return self.dict.global().lookup_iri(iri).unwrap_or(decided);
            }
            return decided;
        }
        // C'est le dictionnaire du magasin qui est consulté, non celui de la requête :
        // la base et les fermetures servent à d'autres requêtes. Une requête qui a nommé
        // l'IRI avant son entrée au dictionnaire la retrouve à la liaison
        // ([`GraphView::bind`]).
        let term = match self.dict.global().lookup_iri(iri) {
            Some(stored) => {
                self.names.stored.push((stored, iri.into()));
                stored
            }
            None => {
                let private = id::iri(PRIVATE_BASE + self.names.private.len() as u64, true);
                self.names.private.push((private, iri.into()));
                private
            }
        };
        self.decided.insert(iri.into(), term);
        term
    }

    fn witness(&mut self) -> Id {
        self.names.witnesses += 1;
        id::bnode(PRIVATE_BASE + self.names.witnesses, true)
    }
}

/// Base d'un régime : sa théorie et la fermeture du graphe vide, que partagent toutes
/// les fermetures calculées avec les mêmes identifiants.
#[derive(Debug)]
pub struct Base {
    theory: Theory,
    names: TheoryNames,
    triples: TripleSet,
    /// Termes des types `xsd:string`, `rdf:langString`, `rdf:dirLangString` (0 si le
    /// régime ne les reconnaît pas).
    string_types: [Id; 3],
    _charge: Charge,
}

impl Base {
    fn build(dict: &TermDict<'_>, options: &EntailmentOptions<'_>) -> Base {
        let regime = options.regime;
        let mut setup = Setup::new(dict);
        let theory = Theory::new(regime.regime(), &regime.recognized(), &mut setup);
        let string_types =
            [Datatype::String, Datatype::LangString, Datatype::DirLangString].map(|d| theory.datatype_term(d).unwrap_or(0));
        let mut triples = TripleSet::from_triples(theory.seed.clone());
        let terms = StoreTerms { dict, string_types, literal_types: None, datatypes: &theory.datatypes };
        Saturation { rules: &theory.rules, terms: &terms, fixed: &[], ordinary: false }.run_to_completion(&mut triples);
        triples.shrink_to_fit();
        let mut charge = Charge::new(options.budget);
        // La base est petite (quelques centaines de triplets) : elle est imputée sans
        // pouvoir être refusée.
        charge.set(triples.bytes() as u64);
        Base { theory, names: setup.names, triples, string_types, _charge: charge }
    }

    /// Vrai si la base a été construite avec les identifiants que le dictionnaire
    /// donnerait aujourd'hui : une IRI du vocabulaire entrée depuis au dictionnaire
    /// porte un identifiant du magasin, que les triplets explicites emploient.
    fn matches(&self, dict: &TermDict<'_>) -> bool {
        self.names.private.iter().all(|(_, text)| dict.global().lookup_iri(text).is_none())
    }

    /// Base du régime, prise au dépôt si elle y est encore valable.
    fn obtain(dict: &TermDict<'_>, options: &EntailmentOptions<'_>) -> Arc<Base> {
        // Sous le régime D, la fermeture emploie des littéraux propres à la requête :
        // rien n'est partagé.
        let cache = options.cache.filter(|_| options.regime != Entailment::D);
        if let Some(base) = cache.and_then(|cache| cache.base(options.regime)) {
            if base.matches(dict) {
                return base;
            }
        }
        let base = Arc::new(Base::build(dict, options));
        if let Some(cache) = cache {
            cache.insert_base(options.regime, Arc::clone(&base));
        }
        base
    }
}

/// Ce que le moteur de règles doit savoir des termes du magasin.
struct StoreTerms<'d, 'a> {
    dict: &'d TermDict<'a>,
    string_types: [Id; 3],
    /// Régime D : pour chaque littéral d'un type reconnu autre que les chaînes, les
    /// types reconnus qui contiennent sa valeur (un bit par rang dans `datatypes`).
    literal_types: Option<&'d FastMap<Id, u32>>,
    datatypes: &'d [(Datatype, Id)],
}

impl StoreTerms<'_, '_> {
    /// Rang, parmi les trois types de chaînes, de celui d'un littéral chaîne.
    fn string_type(&self, literal: Id) -> Option<usize> {
        match id::kind(literal) {
            id::KIND_STRING => Some(0),
            id::KIND_LANG => Some(if self.dict.language(literal)?.1.is_some() { 2 } else { 1 }),
            _ => None,
        }
    }
}

impl Terms for StoreTerms<'_, '_> {
    fn kind(&self, term: Id) -> Kind {
        // Les identifiants privés portent le genre de ce qu'ils représentent : IRI du
        // vocabulaire, nœud anonyme pour un témoin.
        match id::kind(term) {
            id::KIND_IRI => Kind::Iri,
            id::KIND_BNODE => Kind::Blank,
            id::KIND_TRIPLE => Kind::Triple,
            _ => Kind::Literal,
        }
    }

    fn triple(&self, term: Id) -> Option<Triple> {
        self.dict.triple_components(term)
    }

    fn datatypes(&self, literal: Id, visit: &mut dyn FnMut(Id)) {
        if let Some(rank) = self.string_type(literal) {
            if self.string_types[rank] != 0 {
                visit(self.string_types[rank]);
            }
        } else if let Some(&mask) = self.literal_types.and_then(|types| types.get(&literal)) {
            for (rank, &(_, iri)) in self.datatypes.iter().enumerate() {
                if mask & (1 << rank) != 0 {
                    visit(iri);
                }
            }
        }
    }
}

impl Values for StoreTerms<'_, '_> {
    fn value_in(&self, term: Id, datatype: Datatype) -> Option<bool> {
        if let Some(rank) = self.string_type(term) {
            // Un littéral chaîne mal formé rend le graphe incohérent avant ce contrôle.
            return Some(datatype == [Datatype::String, Datatype::LangString, Datatype::DirLangString][rank]);
        }
        let mask = *self.literal_types?.get(&term)?;
        let rank = self.datatypes.iter().position(|&(known, _)| known == datatype)?;
        Some(mask & (1 << rank) != 0)
    }
}

/// Triplets explicites d'un graphe actif, lus dans les index du magasin.
struct Explicit<'s> {
    state: &'s State,
    selectors: Vec<GraphSelector>,
}

fn selector(graph: Id) -> GraphSelector {
    if graph == id::NONE { GraphSelector::Default } else { GraphSelector::Named(graph) }
}

impl Source for Explicit<'_> {
    fn scan(&self, s: Id, p: Id, o: Id, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        // Un triplet présent dans plusieurs graphes fusionnés est rendu plusieurs fois :
        // sans conséquence pour le calcul d'un ensemble.
        self.selectors.iter().all(|&selector| self.state.scan(selector, s, p, o).all(|[s, p, o, _]| visit([s, p, o])))
    }

    fn contains(&self, &[s, p, o]: &Triple) -> bool {
        self.selectors.iter().any(|selector| {
            let graph = match selector {
                GraphSelector::Named(graph) => *graph,
                _ => id::NONE,
            };
            self.state.contains(&[s, p, o, graph])
        })
    }
}

/// Base privée des triplets que le graphe contient explicitement.
struct Unhidden<'c> {
    base: &'c TripleSet,
    hidden: &'c [Triple],
}

impl Source for Unhidden<'_> {
    fn scan(&self, s: Id, p: Id, o: Id, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        let hide = !rusted_inference::mutation::is("sparql:base-not-hidden");
        self.base.scan(s, p, o, &mut |triple| (hide && self.hidden.binary_search(&triple).is_ok()) || visit(triple))
    }

    fn contains(&self, triple: &Triple) -> bool {
        self.base.contains(triple) && self.hidden.binary_search(triple).is_err()
    }
}

/// Mesures d'une fermeture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClosureStats {
    /// Triplets déduits propres au graphe (hors base du régime).
    pub derived: usize,
    /// Triplets de la base du régime.
    pub base: usize,
    /// Tours du point fixe.
    pub rounds: usize,
    /// Durée du calcul, en microsecondes.
    pub micros: u64,
}

/// Fermeture d'un graphe actif sous un régime : ses triplets déduits.
#[derive(Debug)]
pub struct Closure {
    regime: Entailment,
    base: Arc<Base>,
    /// Triplets déduits propres au graphe : ni explicites, ni dans la base.
    derived: TripleSet,
    /// Triplets de la base que le graphe contient explicitement (triés).
    hidden: Vec<Triple>,
    /// Régime D : les triplets explicites, littéraux ramenés à leur forme canonique.
    canonical: Option<TripleSet>,
    /// Message décrivant la contradiction, si le graphe est incohérent.
    contradiction: Option<String>,
    stats: ClosureStats,
    _charge: Charge,
}

/// Ce que l'inspection des termes d'un graphe a relevé.
#[derive(Default)]
struct Inspection {
    seen: FastSet<Id>,
    /// Propriétés d'appartenance `rdf:_n` présentes.
    membership: Vec<Id>,
    /// Premier littéral mal formé rencontré.
    ill_typed: Option<Id>,
}

impl Inspection {
    fn term(&mut self, dict: &TermDict<'_>, term: Id) {
        if !self.seen.insert(term) {
            return;
        }
        match id::kind(term) {
            id::KIND_IRI => {
                if container_membership_index(&dict.payload_str(term)).is_some() {
                    self.membership.push(term);
                }
            }
            id::KIND_STRING => {
                if self.ill_typed.is_none() && !is_xsd_string(&dict.payload_str(term)) {
                    self.ill_typed = Some(term);
                }
            }
            id::KIND_TRIPLE => {
                if let Some(components) = dict.triple_components(term) {
                    for component in components {
                        self.term(dict, component);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Octets estimés d'une entrée d'un ensemble d'identifiants.
const SET_ENTRY_BYTES: u64 = 24;

/// Écrit un terme d'une fermeture, pour un message.
fn describe(dict: &TermDict<'_>, names: &TheoryNames, term: Id) -> String {
    if id::is_local(term) {
        if let Some((_, text)) = names.private.iter().find(|&&(known, _)| known == term) {
            return format!("<{text}>");
        }
        if id::is_bnode(term) {
            // Un témoin : il tient lieu des valeurs d'un type que le graphe ne nomme pas.
            return "toute valeur que le graphe ne nomme pas".to_owned();
        }
    }
    dict.decode(term).map(|term| term.to_string()).unwrap_or_else(|| "?".to_owned())
}

/// Ramène un terme à sa forme canonique sous les types reconnus (régime D) ; note
/// dans `types` les types reconnus de chaque littéral canonique, et dans `ill_typed`
/// le premier littéral mal formé.
fn canonicalize(
    dict: &TermDict<'_>,
    recognized: &Recognized,
    datatypes: &[(Datatype, Id)],
    term: Id,
    memo: &mut FastMap<Id, Id>,
    types: &mut FastMap<Id, u32>,
    ill_typed: &mut Option<Id>,
) -> Id {
    match id::kind(term) {
        id::KIND_TYPED | id::KIND_INT | id::KIND_BOOL => {}
        id::KIND_TRIPLE => {
            if let Some(&known) = memo.get(&term) {
                return known;
            }
            let Some(components) = dict.triple_components(term) else { return term };
            let [s, p, o] = components.map(|part| canonicalize(dict, recognized, datatypes, part, memo, types, ill_typed));
            let canonical = if [s, p, o] == components { term } else { dict.triple(s, p, o) };
            memo.insert(term, canonical);
            return canonical;
        }
        // IRI, nœuds anonymes, chaînes : déjà canoniques.
        _ => return term,
    }
    if let Some(&known) = memo.get(&term) {
        return known;
    }
    let canonical = match dict.decode(term) {
        Some(rusted_model::Term::Literal(literal)) => match interpret(&literal, recognized) {
            Interpretation::Value(value) => {
                let canonical = dict.literal(&value.canonical_literal());
                let mask = datatypes
                    .iter()
                    .enumerate()
                    .filter(|&(_, &(datatype, _))| datatype.contains(&value))
                    .fold(0u32, |mask, (rank, _)| mask | (1 << rank));
                types.insert(canonical, mask);
                canonical
            }
            Interpretation::IllTyped => {
                ill_typed.get_or_insert(term);
                term
            }
            Interpretation::Opaque => term,
        },
        _ => term,
    };
    memo.insert(term, canonical);
    canonical
}

impl Closure {
    /// Calcule la fermeture de la fusion des graphes `graphs` de `state`.
    ///
    /// `control` est appelée régulièrement pendant le calcul ; une erreur l'interrompt.
    pub(crate) fn build(
        dict: &TermDict<'_>,
        state: &State,
        graphs: &[Id],
        options: &EntailmentOptions<'_>,
        control: &mut dyn FnMut() -> Result<(), EvalError>,
    ) -> Result<Closure, EvalError> {
        let started = std::time::Instant::now();
        let regime = options.regime;
        let base = Base::obtain(dict, options);
        let theory = &base.theory;
        let explicit = Explicit { state, selectors: graphs.iter().map(|&graph| selector(graph)).collect() };
        let mut charge = Charge::new(options.budget);
        // Imputation au budget ; s'il est dépassé, le dépôt est vidé une fois avant d'échouer.
        let mut evicted = false;
        let mut reserve = |charge: &mut Charge, bytes: u64| -> Result<(), EvalError> {
            if charge.set(bytes) {
                return Ok(());
            }
            if !evicted {
                evicted = true;
                if let Some(cache) = options.cache {
                    cache.evict();
                }
                if charge.set(bytes) {
                    return Ok(());
                }
            }
            Err(EvalError::EntailmentMemory)
        };

        // Régime D : le graphe est recopié, littéraux ramenés à leur valeur.
        let mut canonical: Option<TripleSet> = None;
        let mut literal_types: FastMap<Id, u32> = FastMap::default();
        let mut inspection = Inspection::default();
        let has_datatypes = regime.regime().has_datatypes();
        if regime == Entailment::D {
            let recognized = regime.recognized();
            let mut memo: FastMap<Id, Id> = FastMap::default();
            let mut triples: Vec<Triple> = Vec::new();
            let mut failure = None;
            explicit.scan(0, 0, 0, &mut |triple| {
                let rewritten = triple.map(|term| {
                    canonicalize(dict, &recognized, &theory.datatypes, term, &mut memo, &mut literal_types, &mut inspection.ill_typed)
                });
                triples.push(rewritten);
                if triples.len() % 4096 == 0 {
                    let bytes = (triples.capacity() * 24) as u64 + (memo.len() + literal_types.len()) as u64 * SET_ENTRY_BYTES;
                    failure = control().and_then(|()| reserve(&mut charge, bytes)).err();
                }
                failure.is_none()
            });
            if let Some(error) = failure {
                return Err(error);
            }
            canonical = Some(TripleSet::from_triples(triples));
        }
        let explicit_source: &dyn Source = match &canonical {
            Some(copy) => copy,
            None => &explicit,
        };

        // Inspection des termes du graphe : propriétés rdf:_n, chaînes mal formées.
        if has_datatypes {
            let mut failure = None;
            let mut visited = 0u64;
            explicit_source.scan(0, 0, 0, &mut |triple| {
                for term in triple {
                    inspection.term(dict, term);
                }
                visited += 1;
                if visited % 4096 == 0 {
                    let bytes = charge.bytes.max(inspection.seen.len() as u64 * SET_ENTRY_BYTES);
                    failure = control().and_then(|()| reserve(&mut charge, bytes)).err();
                }
                failure.is_none()
            });
            if let Some(error) = failure {
                return Err(error);
            }
        }
        let Inspection { membership, ill_typed, seen } = inspection;
        drop(seen);

        // Amorce propre au graphe : les axiomes de ses rdf:_n.
        let mut seed: Vec<Triple> = membership.iter().flat_map(|&property| theory.membership_axioms(property)).collect();
        seed.retain(|triple| !explicit_source.contains(triple) && !base.triples.contains(triple));
        let mut derived = TripleSet::from_triples(seed);
        let terms = StoreTerms {
            dict,
            string_types: base.string_types,
            literal_types: (regime == Entailment::D).then_some(&literal_types),
            datatypes: &theory.datatypes,
        };
        let fixed: [&dyn Source; 2] = [explicit_source, &base.triples];
        let canonical_bytes = canonical.as_ref().map_or(0, TripleSet::bytes) as u64;
        let saturation = Saturation { rules: &theory.rules, terms: &terms, fixed: &fixed, ordinary: false };
        let saturated =
            saturation.run(&mut derived, &mut |progress| control().and_then(|()| reserve(&mut charge, canonical_bytes + progress.bytes as u64)))?;

        derived.shrink_to_fit();
        // Triplets de la base que le graphe énonce lui-même : ils ne sont rendus qu'une fois.
        let mut hidden: Vec<Triple> = base.triples.iter().filter(|triple| explicit_source.contains(triple)).collect();
        hidden.sort_unstable();

        let contradiction = if has_datatypes {
            let unhidden = Unhidden { base: &base.triples, hidden: &hidden };
            ill_typed
                .filter(|_| !rusted_inference::mutation::is("consistency:ill-typed"))
                .map(|literal| Contradiction::IllTyped { literal })
                .or_else(|| consistency::check(theory, &[explicit_source, &unhidden, &derived], &terms))
                .map(|contradiction| contradiction.message(&|term| describe(dict, &base.names, term)))
        } else {
            None
        };
        // Les tables de travail (types des littéraux, termes inspectés) ne sont pas gardées.
        reserve(&mut charge, canonical_bytes + derived.bytes() as u64 + hidden.len() as u64 * 24)?;
        let stats = ClosureStats {
            derived: derived.len(),
            base: base.triples.len(),
            rounds: saturated.rounds,
            micros: started.elapsed().as_micros() as u64,
        };
        Ok(Closure { regime, base, derived, hidden, canonical, contradiction, stats, _charge: charge })
    }

    /// Régime de la fermeture.
    pub fn regime(&self) -> Entailment {
        self.regime
    }

    /// Message décrivant la contradiction, si le graphe est incohérent sous ce régime.
    pub fn contradiction(&self) -> Option<&str> {
        self.contradiction.as_deref()
    }

    /// Mesures du calcul.
    pub fn stats(&self) -> ClosureStats {
        self.stats
    }

    /// Mémoire occupée, en octets (hors base, partagée).
    pub fn bytes(&self) -> u64 {
        self._charge.bytes.max(self.derived.bytes() as u64)
    }
}

/// Nombre de vues qu'une évaluation retient ; au-delà elle les abandonne (le dépôt
/// partagé, s'il existe, les lui rendra).
const RETAINED_VIEWS: usize = 64;

/// Échec du calcul d'une fermeture, retenu pour ne pas le tenter deux fois dans la même
/// évaluation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ViewFailure {
    /// Échéance de la requête dépassée.
    Timeout,
    /// Plafond de mémoire des triplets déduits dépassé.
    Memory,
}

/// Vues des graphes actifs d'une évaluation, sous son régime d'inférence. Elles servent
/// à la planification (pour compter les triplets déduits) puis à l'évaluation.
pub struct Views<'a> {
    options: EntailmentOptions<'a>,
    dict: &'a TermDict<'a>,
    state: &'a State,
    /// Graphes dont la fusion forme le graphe par défaut, triés.
    default_graphs: Vec<Id>,
    deadline: Option<Instant>,
    /// Vues par graphe actif ([`id::NONE`] : le graphe par défaut du jeu de données), ou
    /// la raison pour laquelle leur calcul a échoué.
    views: RefCell<FastMap<Id, Result<Rc<GraphView>, ViewFailure>>>,
    /// Dernière vue employée : les motifs d'une requête lisent le plus souvent le même graphe.
    last: RefCell<Option<(Id, Rc<GraphView>)>>,
}

impl<'a> Views<'a> {
    /// Vues d'une évaluation sur `state`, dont le graphe par défaut est la fusion des
    /// graphes `default` ; `None` sans régime d'inférence (ou sous le régime simple).
    /// Le calcul des fermetures est soumis à l'échéance `deadline`.
    pub fn new(
        options: Option<EntailmentOptions<'a>>,
        dict: &'a TermDict<'a>,
        state: &'a State,
        default: &[Id],
        deadline: Option<Instant>,
    ) -> Option<Self> {
        let options = options.filter(|options| options.regime != Entailment::Simple)?;
        let mut default_graphs = default.to_vec();
        default_graphs.sort_unstable();
        default_graphs.dedup();
        Some(Views { options, dict, state, default_graphs, deadline, views: RefCell::new(FastMap::default()), last: RefCell::new(None) })
    }

    /// Graphes dont la fusion forme le graphe actif `key` ([`id::NONE`] : le graphe par défaut).
    pub(crate) fn graphs<'k>(&'k self, key: &'k Id) -> &'k [Id] {
        if *key == id::NONE {
            // Mutation : seul le premier des graphes fusionnés est complété.
            if rusted_inference::mutation::is("sparql:merge-not-closed") {
                return &self.default_graphs[..self.default_graphs.len().min(1)];
            }
            &self.default_graphs
        } else {
            std::slice::from_ref(key)
        }
    }

    /// Vue du graphe actif `key` ; sa fermeture est prise au dépôt partagé ou calculée à
    /// la première demande. Échoue si le graphe est incohérent et que la requête doit
    /// alors être refusée, ou si le calcul a échoué — il n'est pas tenté deux fois.
    pub(crate) fn view(&self, key: Id) -> Result<Rc<GraphView>, EvalError> {
        if let Some((known, view)) = &*self.last.borrow() {
            if *known == key {
                return self.accept(key, Rc::clone(view));
            }
        }
        let known = self.views.borrow().get(&key).cloned();
        let outcome = match known {
            Some(outcome) => outcome,
            None => {
                let outcome = self.build(key);
                let mut views = self.views.borrow_mut();
                if views.len() >= RETAINED_VIEWS {
                    views.clear();
                }
                views.insert(key, outcome.clone());
                outcome
            }
        };
        match outcome {
            Ok(view) => {
                *self.last.borrow_mut() = Some((key, Rc::clone(&view)));
                self.accept(key, view)
            }
            Err(ViewFailure::Timeout) => Err(EvalError::Timeout),
            Err(ViewFailure::Memory) => Err(EvalError::EntailmentMemory),
        }
    }

    /// Calcule, ou prend au dépôt, la fermeture du graphe actif `key`, et la lie à la requête.
    fn build(&self, key: Id) -> Result<Rc<GraphView>, ViewFailure> {
        let options = &self.options;
        let graphs = self.graphs(&key);
        // Sous le régime D, la fermeture emploie des littéraux propres à la requête : elle
        // n'est pas partagée.
        let cache = options.cache.filter(|_| options.regime != Entailment::D);
        let key_regime =
            if rusted_inference::mutation::is("cache:regime-ignored") { Entailment::Rdfs } else { options.regime };
        let closure_key = ClosureKey { graphs: graphs.into(), regime: key_regime };
        let closure = match cache.and_then(|cache| cache.get(&closure_key)) {
            Some(closure) => closure,
            None => {
                let deadline = self.deadline;
                let mut control = || match deadline {
                    Some(deadline) if Instant::now() > deadline => Err(EvalError::Timeout),
                    _ => Ok(()),
                };
                let built = match Closure::build(self.dict, self.state, graphs, options, &mut control) {
                    Ok(built) => Arc::new(built),
                    Err(EvalError::Timeout) => return Err(ViewFailure::Timeout),
                    // Le calcul n'échoue autrement que par manque de mémoire.
                    Err(_) => return Err(ViewFailure::Memory),
                };
                match cache {
                    Some(cache) => cache.insert(closure_key, built),
                    None => built,
                }
            }
        };
        Ok(Rc::new(GraphView::bind(closure, self.dict)))
    }

    /// Rend la vue, sauf si son graphe est incohérent et que la requête doit alors être refusée.
    fn accept(&self, key: Id, view: Rc<GraphView>) -> Result<Rc<GraphView>, EvalError> {
        let refuse = !rusted_inference::mutation::is("sparql:inconsistent-accepted");
        match (view.closure.contradiction(), self.options.on_inconsistent, refuse) {
            (Some(contradiction), OnInconsistent::Refuse, true) => {
                let name = if key == id::NONE {
                    "le graphe par défaut".to_owned()
                } else {
                    format!("le graphe {}", self.dict.decode(key).map(|term| term.to_string()).unwrap_or_default())
                };
                Err(EvalError::Inconsistent(format!("dans {name}, sous le régime {}, {contradiction}", self.options.regime)))
            }
            _ => Ok(view),
        }
    }

    /// Triplets correspondant au motif dans le graphe actif `key`, sous inférence : voir
    /// [`GraphView::scan`].
    pub(crate) fn scan(
        &self,
        view: &GraphView,
        key: Id,
        pattern: Triple,
        s_written: bool,
        o_written: bool,
        visit: &mut dyn FnMut(Triple) -> Result<bool, EvalError>,
    ) -> Result<bool, EvalError> {
        view.scan(self.dict, self.state, self.graphs(&key), pattern, s_written, o_written, visit)
    }

    /// Nombre approché de triplets déduits correspondant au motif dans le graphe actif
    /// `key` : sert d'estimation de cardinalité à l'optimiseur, qui ne connaîtrait sinon
    /// que les triplets explicites. Zéro si la fermeture ne peut pas être obtenue —
    /// l'évaluation dira pourquoi.
    pub(crate) fn count_derived(&self, key: Id, pattern: Triple) -> usize {
        self.view(key).map_or(0, |view| view.count_derived(pattern))
    }
}

/// Liaison d'une fermeture à une requête : traduction des termes privés.
pub(crate) struct GraphView {
    pub(crate) closure: Arc<Closure>,
    /// Identifiant de la requête → identifiant de la fermeture.
    inbound: FastMap<Id, Id>,
    /// Identifiant de la fermeture → identifiant de la requête.
    outbound: FastMap<Id, Id>,
    /// Vrai si la traduction porte aussi sur des identifiants du magasin employés par la
    /// fermeture (voir [`GraphView::bind`]).
    renamed: bool,
}

/// Position d'un motif, vue de la fermeture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Position {
    Free,
    /// Terme désigné par un identifiant de la fermeture.
    Known(Id),
    /// Terme que la fermeture ne peut pas contenir.
    Unknown,
}

impl GraphView {
    /// Lie la fermeture au dictionnaire d'une requête.
    pub(crate) fn bind(closure: Arc<Closure>, dict: &TermDict<'_>) -> GraphView {
        let mut inbound = FastMap::default();
        let mut outbound = FastMap::default();
        for (private, text) in &closure.base.names.private {
            let query = dict.iri(text);
            inbound.insert(query, *private);
            outbound.insert(*private, query);
        }
        // Une requête garde jusqu'à sa fin le nom qu'elle a donné à un terme. Si elle a
        // nommé une IRI du vocabulaire avant qu'un écrivain ne la fasse entrer au
        // dictionnaire, une fermeture calculée depuis la porte sous son identifiant du
        // magasin, la requête sous un identifiant local : ils sont traduits l'un dans
        // l'autre. Aucun triplet explicite de l'état que lit la requête n'emploie cette
        // IRI : cet état est antérieur à son entrée au dictionnaire. Une IRI que la
        // requête n'a pas encore nommée prendra, elle, son identifiant du magasin : seul
        // le dictionnaire local de la requête est consulté.
        let mut renamed = false;
        if !rusted_inference::mutation::is("sparql:local-names-not-translated") {
            for (stored, text) in &closure.base.names.stored {
                if let Some(local) = dict.local_iri(text) {
                    inbound.insert(local, *stored);
                    outbound.insert(*stored, local);
                    renamed = true;
                }
            }
        }
        GraphView { closure, inbound, outbound, renamed }
    }

    fn position(&self, term: Id) -> Position {
        if term == id::NONE {
            return Position::Free;
        }
        // Un terme de la fermeture, sous le nom que lui donne la requête. Ce nom peut
        // être un identifiant du magasin : une IRI du vocabulaire entrée au dictionnaire
        // depuis le calcul de la fermeture — par une mise à jour refusée ou par une
        // transaction encore ouverte, qui nomment des termes sans changer l'état que lit
        // la requête — garde, dans la fermeture, son identifiant privé.
        let translated = id::is_local(term) || !rusted_inference::mutation::is("sparql:store-names-not-translated");
        if translated && !self.inbound.is_empty() {
            if let Some(&private) = self.inbound.get(&term) {
                return Position::Known(private);
            }
        }
        if !id::is_local(term) {
            return Position::Known(term);
        }
        match id::kind(term) {
            // Une IRI ou un nœud anonyme propre à la requête n'est pas dans la fermeture.
            id::KIND_IRI | id::KIND_BNODE => Position::Unknown,
            // Littéraux et termes-triplets locaux : sous le régime D, ce sont les formes
            // canoniques ; ailleurs, la fermeture n'en contient aucun.
            _ => Position::Known(term),
        }
    }

    #[inline]
    fn to_query(&self, term: Id) -> Id {
        if rusted_inference::mutation::is("sparql:private-not-translated") {
            return term;
        }
        if id::is_iri(term) && (id::is_local(term) || self.renamed) {
            self.outbound.get(&term).copied().unwrap_or(term)
        } else {
            term
        }
    }

    /// Nombre approché de triplets déduits correspondant au motif : témoins et triplets
    /// généralisés compris.
    fn count_derived(&self, pattern: Triple) -> usize {
        let positions = pattern.map(|term| self.position(term));
        if positions.contains(&Position::Unknown) {
            return 0;
        }
        let [s, p, o] = positions.map(|position| match position {
            Position::Known(term) => term,
            _ => 0,
        });
        self.closure.derived.count(s, p, o) + self.closure.base.triples.count(s, p, o)
    }

    /// Vrai si la vue lit ses triplets explicites dans la fermeture (régime D) et non
    /// dans le magasin.
    pub(crate) fn replaces_explicit(&self) -> bool {
        self.closure.canonical.is_some()
    }

    /// Triplets déduits — et, sous le régime D, explicites — correspondant au motif.
    ///
    /// `s_written` et `o_written` signalent un terme écrit dans le motif, par opposition
    /// à la valeur d'une variable déjà liée : seul un terme écrit échappe à la condition
    /// C2, et peut donc être une IRI absente du graphe. `explicit` donne accès aux
    /// triplets explicites du magasin, pour les tests de présence.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn scan(
        &self,
        dict: &TermDict<'_>,
        state: &State,
        graphs: &[Id],
        [s, p, o]: Triple,
        s_written: bool,
        o_written: bool,
        visit: &mut dyn FnMut(Triple) -> Result<bool, EvalError>,
    ) -> Result<bool, EvalError> {
        let closure = &*self.closure;
        let base = &*closure.base;
        let positions = [self.position(s), self.position(p), self.position(o)];
        let explicit = Explicit { state, selectors: graphs.iter().map(|&graph| selector(graph)).collect() };
        let explicit_source: &dyn Source = match &closure.canonical {
            Some(copy) => copy,
            None => &explicit,
        };
        let unhidden = Unhidden { base: &base.triples, hidden: &closure.hidden };
        let layers: [&dyn Source; 2] = [&unhidden, &closure.derived];
        let terms =
            StoreTerms { dict, string_types: base.string_types, literal_types: None, datatypes: &base.theory.datatypes };
        let view = View { theory: &base.theory, terms: &terms, explicit: explicit_source, derived: &layers };
        let mut failure: Option<EvalError> = None;
        let mut emit = |triple: Triple| -> bool {
            match visit(triple.map(|term| self.to_query(term))) {
                Ok(proceed) => proceed,
                Err(error) => {
                    failure = Some(error);
                    false
                }
            }
        };
        let raw = |position: Position| match position {
            Position::Known(term) => term,
            _ => 0,
        };
        let subject_iri = s != id::NONE && s_written && id::is_iri(s);
        let completed = 'scan: {
            // Un terme que la fermeture ne peut pas contenir : seule une IRI écrite en
            // sujet peut encore avoir des réponses, par son témoin.
            let unknown = |position: Position| position == Position::Unknown;
            if unknown(positions[1]) || (unknown(positions[0]) && !subject_iri) {
                break 'scan true;
            }
            let absent = if unknown(positions[0]) {
                true
            } else if subject_iri {
                let membership = || container_membership_index(&dict.payload_str(s)).is_some();
                match base.theory.regime {
                    Regime::Rdfs => view.is_absent(raw(positions[0]), false),
                    Regime::Rdf => membership() && view.is_absent(raw(positions[0]), true),
                    _ => false,
                }
            } else {
                false
            };
            if absent {
                let membership = container_membership_index(&dict.payload_str(s)).is_some();
                let object = match positions[2] {
                    Position::Free => AbsentObject::Free,
                    _ if o == s && o_written => AbsentObject::Same,
                    Position::Known(term) => AbsentObject::Term(term),
                    Position::Unknown => break 'scan true,
                };
                break 'scan view.scan_absent_subject(membership, raw(positions[1]), object, &mut |fp, fo| emit([s, fp, fo.unwrap_or(s)]));
            }
            if unknown(positions[2]) {
                break 'scan true;
            }
            let [cs, cp, co] = positions.map(raw);
            if closure.canonical.is_some() && !explicit_source.scan(cs, cp, co, &mut emit) {
                break 'scan false;
            }
            view.scan_derived(cs, cp, co, &mut emit)
        };
        match failure {
            Some(error) => Err(error),
            None => Ok(completed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regime_names_round_trip() {
        for regime in Entailment::ALL {
            assert_eq!(Entailment::parse(regime.name()), Some(regime));
            assert_eq!(Entailment::parse(&regime.name().to_uppercase()), Some(regime));
            if let Some(iri) = regime.iri() {
                assert_eq!(Entailment::parse(iri), Some(regime));
            }
        }
        assert_eq!(Entailment::parse("owl"), None);
        assert_eq!(Entailment::default(), Entailment::Simple);
        assert_eq!(Entailment::D.regime(), Regime::Rdfs);
        assert!(Entailment::D.recognized().contains(Datatype::Integer));
        assert!(!Entailment::Rdfs.recognized().contains(Datatype::Integer));
    }

    #[test]
    fn the_budget_is_charged_and_released() {
        let budget = Arc::new(Budget::new(100));
        let mut first = Charge::new(Some(&budget));
        assert!(first.set(60));
        let mut second = Charge::new(Some(&budget));
        assert!(!second.set(50), "110 octets dépassent le plafond de 100");
        assert_eq!(budget.used(), 110);
        assert!(second.set(40));
        assert_eq!(budget.used(), 100);
        drop(first);
        assert_eq!(budget.used(), 40);
        assert!(second.set(90));
        drop(second);
        assert_eq!(budget.used(), 0);
        // Sans budget : jamais de refus.
        assert!(Charge::new(None).set(u64::MAX));
    }

    /// Une théorie connaît chaque IRI sous un seul nom, celui de sa première rencontre,
    /// même si un écrivain fait entrer l'IRI au dictionnaire pendant sa construction.
    #[test]
    fn a_theory_names_each_iri_once() {
        const CLASS: &str = "http://www.w3.org/2000/01/rdf-schema#Class";
        const RESOURCE: &str = "http://www.w3.org/2000/01/rdf-schema#Resource";
        let storage = rusted_storage::Storage::new();
        let dict = TermDict::new(storage.dictionary());
        let mut setup = Setup::new(&dict);
        let class = setup.iri(CLASS);
        let resource = setup.iri(RESOURCE);
        assert!(id::is_local(class) && id::is_local(resource) && class != resource);
        assert_eq!(setup.iri(CLASS), class);
        // Un écrivain nomme l'IRI : elle entre au dictionnaire.
        let update = crate::parse_update(&format!("INSERT DATA {{ <http://example.org/s> <http://example.org/p> <{CLASS}> }}"), None)
            .expect("mise à jour valide");
        let mut tx = storage.transaction();
        crate::evaluate_update(&update, &mut tx, &crate::UpdateOptions::default()).expect("mise à jour exécutée");
        tx.commit().expect("validation");
        let stored = storage.dictionary().lookup_iri(CLASS).expect("IRI entrée au dictionnaire");
        // La théorie en cours de construction garde le nom qu'elle a donné.
        assert_eq!(setup.iri(CLASS), class);
        assert_eq!(setup.iri(RESOURCE), resource);
        assert_eq!(setup.names.private, [(class, CLASS.into()), (resource, RESOURCE.into())]);
        assert!(setup.names.stored.is_empty());
        // Une théorie construite ensuite la connaît sous son identifiant du magasin.
        let mut later = Setup::new(&dict);
        assert_eq!(later.iri(CLASS), stored);
        assert_eq!(later.iri(CLASS), stored);
        assert_eq!(later.names.stored, [(stored, CLASS.into())]);
        assert!(later.names.private.is_empty());
        // Les autres restent privées.
        assert!(id::is_local(later.iri(RESOURCE)));
        assert_eq!(later.names.private.len(), 1);
    }
}
