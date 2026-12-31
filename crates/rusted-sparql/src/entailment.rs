//! Inférence : fermeture des graphes actifs et vue qu'en a l'évaluation.
//!
//! Sous un régime d'inférence, la recherche d'un motif de triplet rend les triplets
//! explicites du graphe actif — lus dans le magasin comme sans inférence — puis ses
//! triplets **déduits**, tenus en mémoire dans une [`Closure`]. Rien n'est écrit dans
//! les index du magasin : ni triplet, ni terme.
//!
//! Une fermeture vaut pour un graphe actif (un graphe, ou la fusion de plusieurs) et
//! pour un état du magasin. Elle emploie les identifiants du magasin, plus des
//! identifiants **privés** pour ce que le dictionnaire peut ne pas contenir : le
//! vocabulaire RDFS et les témoins. Une [`GraphView`] lie une fermeture à une requête
//! en traduisant ces termes privés dans le dictionnaire de la requête.
//!
//! Quand le magasin change, une fermeture n'est pas recalculée : elle est **mise à
//! jour** à partir de ce que les transactions validées ont ajouté et retiré
//! ([`Closure::update`]), tant que c'est possible — sinon, et toujours sous le moteur de
//! référence ([`EntailmentEngine::Reference`]), elle est recalculée ([`Closure::build`]).
//!
//! Sous le moteur arrière ([`EntailmentEngine::Backward`]), il n'y a pas de fermeture
//! du tout : les triplets déduits qui répondent à un motif sont **prouvés à la
//! demande**, à partir des triplets explicites ([`rusted_inference::backward`]). Il ne
//! reste d'un graphe qu'un **relevé** ([`Closure::survey`]) — ses `rdf:_n`, les axiomes
//! qu'il énonce lui-même, son verdict de cohérence —, et la fermeture entière n'est
//! calculée, pour une requête, que si un motif la demande toute.
//!
//! Une fermeture peut aussi être **sauvegardée** : [`Closure::write`] en écrit une image,
//! que [`Closure::read`] relit et que [`Closure::resume`] porte à un état plus récent du
//! magasin, d'après ce que son journal rapporte. Ce module ne sait rien des fichiers :
//! où l'image est rangée, pour quel état elle vaut et quand elle est relue se décident
//! dans `rusted-store`.
//!
//! La conception est décrite dans `docs/inference/04-architecture-et-specifications-techniques.md`,
//! dans `docs/inference/06-maintenance-incrementale.md`, dans
//! `docs/inference/07-sauvegarde-des-triplets-deduits.md` et dans
//! `docs/inference/08-chainage-arriere.md`.

use crate::error::EvalError;
use rusted_inference::backward::{Answers, Limits, Proofs, Prover, Stop, Tables};
use rusted_inference::consistency::{self, Contradiction};
use rusted_inference::datatype::{Datatype, Interpretation, Recognized, interpret, is_xsd_string};
use rusted_inference::engine::{Progress, Saturation};
use rusted_inference::graph::Values;
use rusted_inference::index::{BYTES_PER_TRIPLE, LayeredSet, TripleSet};
use rusted_inference::maintain::{Delta, Maintenance, Program};
use rusted_inference::regime::{Interner, Regime, Theory};
use rusted_inference::view::{AbsentObject, View};
use rusted_inference::vocab::container_membership_index;
use rusted_inference::{Kind, Source, Terms};
use rusted_storage::hash::{FastMap, FastSet};
use rusted_storage::id::{self, Id};
use rusted_storage::{Change, Dictionary, GraphSelector, State, TermDict};
use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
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

/// Façon de calculer les fermetures et de les tenir à jour.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, PartialOrd, Ord)]
pub enum EntailmentEngine {
    /// Chaque fait n'est confronté aux règles qu'une fois (évaluation semi-naïve) ; après
    /// une écriture, la fermeture est mise à jour à partir de ce qui a changé, sans
    /// être recalculée.
    #[default]
    Incremental,
    /// Point fixe naïf, recalculé de zéro après chaque écriture. C'est la version de
    /// référence : celle à laquelle les autres sont comparées, triplet pour triplet.
    Reference,
    /// Chaînage arrière : aucune fermeture. Les triplets déduits qui répondent à un
    /// motif sont prouvés à la demande ; rien n'est gardé d'une requête à l'autre, rien
    /// n'est à tenir à jour ni à sauvegarder. La fermeture entière n'est calculée, pour
    /// la requête, que si un motif la demande toute.
    Backward,
}

impl EntailmentEngine {
    /// Tous les moteurs.
    pub const ALL: [EntailmentEngine; 3] = [EntailmentEngine::Incremental, EntailmentEngine::Reference, EntailmentEngine::Backward];

    /// Nom du moteur dans les options : `incremental`, `reference`, `backward`.
    pub const fn name(self) -> &'static str {
        match self {
            EntailmentEngine::Incremental => "incremental",
            EntailmentEngine::Reference => "reference",
            EntailmentEngine::Backward => "backward",
        }
    }

    /// Moteur nommé par `name` (sans égard à la casse).
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|engine| engine.name().eq_ignore_ascii_case(name))
    }
}

impl std::fmt::Display for EntailmentEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Budget mémoire des triplets déduits, commun aux fermetures d'un magasin. Il tient
/// aussi le compte de leurs calculs.
#[derive(Debug)]
pub struct Budget {
    limit: u64,
    used: AtomicU64,
    computed: AtomicU64,
    updated: AtomicU64,
    abandoned: AtomicU64,
    reloaded: AtomicU64,
    saved: AtomicU64,
    surveyed: AtomicU64,
    proved: AtomicU64,
    escalated: AtomicU64,
}

/// Ce que le moteur arrière a fait pour les requêtes imputées à un [`Budget`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProofActivity {
    /// Relevés de graphes : un par état interrogé d'un graphe.
    pub surveyed: u64,
    /// Motifs dont les triplets déduits ont été établis par recherche de preuves.
    pub proved: u64,
    /// Fermetures entières calculées pour une requête, parce qu'un motif la demandait
    /// toute, puis abandonnées avec elle.
    pub escalated: u64,
}

/// Ce que les fermetures imputées à un [`Budget`] ont coûté de calculs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// Fermetures calculées de zéro.
    pub computed: u64,
    /// Fermetures mises à jour à partir de ce qui avait changé.
    pub updated: u64,
    /// Mises à jour auxquelles il a fallu renoncer : la fermeture a été recalculée, et
    /// compte aussi parmi les fermetures calculées de zéro.
    pub abandoned: u64,
    /// Fermetures relues du disque au lieu d'être calculées. Celle que le journal du
    /// magasin a fait mettre à jour en chemin compte aussi parmi les fermetures mises à
    /// jour.
    pub reloaded: u64,
    /// Fermetures écrites sur le disque.
    pub saved: u64,
}

impl Budget {
    /// Budget de `limit` octets.
    pub fn new(limit: u64) -> Self {
        Budget {
            limit,
            used: AtomicU64::new(0),
            computed: AtomicU64::new(0),
            updated: AtomicU64::new(0),
            abandoned: AtomicU64::new(0),
            reloaded: AtomicU64::new(0),
            saved: AtomicU64::new(0),
            surveyed: AtomicU64::new(0),
            proved: AtomicU64::new(0),
            escalated: AtomicU64::new(0),
        }
    }

    /// Ce que le moteur arrière a fait depuis la création du budget.
    pub fn proofs(&self) -> ProofActivity {
        ProofActivity {
            surveyed: self.surveyed.load(Ordering::Relaxed),
            proved: self.proved.load(Ordering::Relaxed),
            escalated: self.escalated.load(Ordering::Relaxed),
        }
    }

    /// Calculs faits depuis la création du budget.
    pub fn activity(&self) -> Activity {
        Activity {
            computed: self.computed.load(Ordering::Relaxed),
            updated: self.updated.load(Ordering::Relaxed),
            abandoned: self.abandoned.load(Ordering::Relaxed),
            reloaded: self.reloaded.load(Ordering::Relaxed),
            saved: self.saved.load(Ordering::Relaxed),
        }
    }

    /// Note qu'une fermeture a été écrite sur le disque.
    pub fn note_saved(&self) {
        self.saved.fetch_add(1, Ordering::Relaxed);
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

    /// Dépose la base d'un régime à la place de `seen` — ce que [`ClosureCache::base`] a
    /// rendu à la requête avant qu'elle construise la sienne : rien, ou une base
    /// périmée. Rend la base que le dépôt tient ensuite : celle-ci, ou celle qu'une
    /// autre requête a déposée entre-temps, que le dépôt garde alors — deux requêtes qui
    /// construisent ensemble la même base n'en laissent qu'une.
    ///
    /// Par défaut, la base est toujours déposée.
    fn replace_base(&self, regime: Entailment, seen: Option<&Arc<Base>>, base: Arc<Base>) -> Arc<Base> {
        let _ = seen;
        self.insert_base(regime, Arc::clone(&base));
        base
    }

    /// Abandonne ce que le dépôt retient, pour rendre de la mémoire au budget.
    fn evict(&self);

    /// Fermeture déposée sous cette clé pour un état antérieur à celui que lit la
    /// requête, avec tout ce que les transactions validées ont changé de l'un à
    /// l'autre : de quoi la mettre à jour au lieu de la recalculer. `None` si le dépôt
    /// n'en a pas, ou ne sait pas ce qui a changé depuis.
    fn earlier(&self, _key: &ClosureKey) -> Option<Earlier> {
        None
    }

    /// Abandonne la fermeture antérieure de cette clé : elle ne peut pas être mise à
    /// jour, et sa mémoire doit être rendue avant que la fermeture soit recalculée.
    fn forget(&self, _key: &ClosureKey) {}
}

/// Fermeture d'un état antérieur, et ce qui a changé depuis.
pub struct Earlier {
    pub closure: Arc<Closure>,
    /// Modifications des transactions validées depuis l'état de la fermeture jusqu'à
    /// celui que lit la requête : une tranche par transaction, dans l'ordre.
    pub changes: Vec<Arc<[Change]>>,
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
    /// Façon de calculer les fermetures et de les tenir à jour.
    pub engine: EntailmentEngine,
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
    /// Les règles de la théorie, préparées pour le moteur de maintenance.
    program: Program,
    /// Les mêmes, préparées pour la recherche de preuves.
    proofs: Proofs,
    /// Termes des types de données reconnus.
    datatype_terms: Vec<Id>,
    /// Ce que le dictionnaire du magasin contient de `rdf:_n` et de chaînes mal formées.
    dictionary: Mutex<DictionaryScan>,
    names: TheoryNames,
    triples: TripleSet,
    /// Termes des types `xsd:string`, `rdf:langString`, `rdf:dirLangString` (0 si le
    /// régime ne les reconnaît pas).
    string_types: [Id; 3],
    /// Empreinte de la théorie et de la base : une fermeture écrite sur disque n'est
    /// relue que sous la théorie qui l'a produite ([`Closure::read`]).
    fingerprint: u64,
    _charge: Charge,
}

/// Ce qu'une lecture du dictionnaire du magasin a relevé, et jusqu'où elle est allée.
#[derive(Debug, Default)]
struct DictionaryScan {
    /// Marque où la lecture reprendra ([`rusted_storage::Dictionary::scan_strings`]).
    mark: u64,
    /// IRI dont le texte est celui d'un `rdf:_n`.
    membership: Vec<Id>,
    /// Littéraux simples dont le texte n'est pas une forme valide de `xsd:string`.
    ill_formed: Vec<Id>,
}

/// Empreinte d'une théorie et de la fermeture du graphe vide : ses règles, ses axiomes,
/// ses types, tels que les décrit leur écriture de mise au point, et les triplets de sa
/// base. Une table de règles modifiée, ou d'autres identifiants, donnent une autre
/// empreinte (FNV-1a, 64 bits).
fn theory_fingerprint(theory: &Theory, triples: &TripleSet) -> u64 {
    struct Fnv(u64);
    impl std::fmt::Write for Fnv {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            for &byte in text.as_bytes() {
                self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3);
            }
            Ok(())
        }
    }
    let mut hash = Fnv(0xCBF2_9CE4_8422_2325);
    // Écrire dans une empreinte n'échoue pas.
    let _ = std::fmt::Write::write_fmt(&mut hash, format_args!("{theory:?}{:?}", triples.as_slice()));
    hash.0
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
        let program = Program::new(&theory.rules);
        let proofs = Proofs::new(&theory.rules);
        let datatype_terms = theory.datatypes.iter().map(|&(_, term)| term).collect();
        let fingerprint = theory_fingerprint(&theory, &triples);
        Base {
            theory,
            program,
            proofs,
            datatype_terms,
            dictionary: Mutex::new(DictionaryScan::default()),
            names: setup.names,
            triples,
            string_types,
            fingerprint,
            _charge: charge,
        }
    }

    /// Vrai si la base a été construite avec les identifiants que le dictionnaire
    /// donnerait aujourd'hui : une IRI du vocabulaire entrée depuis au dictionnaire
    /// porte un identifiant du magasin, que les triplets explicites emploient.
    fn matches(&self, dict: &TermDict<'_>) -> bool {
        self.names.private.iter().all(|(_, text)| dict.global().lookup_iri(text).is_none())
    }

    /// Les `rdf:_n` et les chaînes mal formées que le dictionnaire du magasin contient :
    /// les seuls termes qu'un graphe puisse avoir à signaler à l'inspection.
    ///
    /// Le dictionnaire ne fait que croître : seules les chaînes entrées depuis le dernier
    /// appel sont lues. Une chaîne sert de texte à une IRI comme à un littéral ; c'est
    /// dans le graphe que se voit lequel y figure.
    fn candidates(&self, dict: &TermDict<'_>) -> (Vec<Id>, Vec<Id>) {
        let mut scan = self.dictionary.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !(rusted_inference::mutation::is("sparql:dictionary-read-once") && scan.mark > 0) {
            let DictionaryScan { mark, membership, ill_formed } = &mut *scan;
            *mark = dict.global().scan_strings(*mark, &mut |string, text| {
                if container_membership_index(text).is_some() {
                    membership.push(id::iri(string, false));
                }
                if !is_xsd_string(text) {
                    ill_formed.push(id::string(string, false));
                }
            });
        }
        (scan.membership.clone(), scan.ill_formed.clone())
    }

    /// Base du régime, prise au dépôt si elle y est encore valable.
    fn obtain(dict: &TermDict<'_>, options: &EntailmentOptions<'_>) -> Arc<Base> {
        // Sous le régime D, la fermeture emploie des littéraux propres à la requête :
        // rien n'est partagé.
        let cache = options.cache.filter(|_| options.regime != Entailment::D);
        let seen = cache.and_then(|cache| cache.base(options.regime));
        if let Some(base) = seen.as_ref().filter(|base| base.matches(dict)) {
            return Arc::clone(base);
        }
        let base = Arc::new(Base::build(dict, options));
        let Some(cache) = cache else { return base };
        // Une autre requête a pu déposer la sienne pendant la construction : le dépôt la
        // garde, et c'est elle que les fermetures partagent (CI-L6) — pourvu qu'elle
        // vaille pour le dictionnaire d'aujourd'hui. Sinon celle-ci sert à cette requête,
        // sans être déposée.
        let kept = cache.replace_base(options.regime, seen.as_ref(), Arc::clone(&base));
        if Arc::ptr_eq(&kept, &base) || kept.matches(dict) { kept } else { base }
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

    fn triple_terms(&self) -> Option<(Id, Id)> {
        Some(TRIPLE_TERMS)
    }
}

/// Intervalle des identifiants des termes-triplets, du magasin comme des requêtes : le
/// genre d'un terme occupe les bits de poids fort de son identifiant.
const TRIPLE_TERMS: (Id, Id) = (id::KIND_TRIPLE << id::KIND_SHIFT, ((id::KIND_TRIPLE + 1) << id::KIND_SHIFT) - 1);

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

    fn scan_objects(&self, low: Id, high: Id, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        self.selectors.iter().all(|&selector| self.state.scan_objects(selector, low, high).all(|[s, p, o, _]| visit([s, p, o])))
    }
}

impl<'s> Explicit<'s> {
    fn new(state: &'s State, graphs: &[Id]) -> Self {
        Explicit { state, selectors: graphs.iter().map(|&graph| selector(graph)).collect() }
    }

    /// Nombre de triplets des graphes fusionnés qui correspondent au motif (un composant
    /// nul est libre), ceux que plusieurs graphes contiennent étant comptés autant de fois.
    fn count(&self, s: Id, p: Id, o: Id) -> usize {
        self.selectors.iter().map(|&selector| self.state.count(selector, s, p, o)).sum()
    }

    /// Nombre de triplets des graphes fusionnés, ceux que plusieurs contiennent étant
    /// comptés autant de fois.
    fn len(&self) -> usize {
        self.selectors.iter().map(|&selector| self.state.count(selector, id::NONE, id::NONE, id::NONE)).sum()
    }

    /// Vrai si le terme figure dans un triplet : en sujet, en prédicat, en objet, ou
    /// dans un objet qui est un terme-triplet.
    fn mentions(&self, dict: &TermDict<'_>, term: Id) -> bool {
        let found = |s: Id, p: Id, o: Id| !self.scan(s, p, o, &mut |_| false);
        found(term, id::NONE, id::NONE)
            || found(id::NONE, term, id::NONE)
            || found(id::NONE, id::NONE, term)
            || !self.scan_objects(TRIPLE_TERMS.0, TRIPLE_TERMS.1, &mut |[_, _, object]| !appears_in(dict, object, term))
    }
}

/// Parmi des termes donnés, ceux qui figurent dans un objet terme-triplet du graphe ;
/// cherchés au premier besoin, par un seul parcours de ces objets.
struct Nested {
    /// Les termes cherchés.
    wanted: FastSet<Id>,
    found: Option<FastSet<Id>>,
}

impl Explicit<'_> {
    /// Comme [`Explicit::mentions`], pour une suite de termes : les objets
    /// termes-triplets ne sont parcourus qu'une fois, pour tous.
    fn mentions_with(&self, dict: &TermDict<'_>, term: Id, nested: &mut Nested) -> bool {
        let found = |s: Id, p: Id, o: Id| !self.scan(s, p, o, &mut |_| false);
        found(term, id::NONE, id::NONE) || found(id::NONE, term, id::NONE) || found(id::NONE, id::NONE, term) || self.nested(dict, nested).contains(&term)
    }

    /// Ceux des termes cherchés qui figurent dans un objet terme-triplet du graphe.
    fn nested<'n>(&self, dict: &TermDict<'_>, nested: &'n mut Nested) -> &'n FastSet<Id> {
        let wanted = &nested.wanted;
        nested.found.get_or_insert_with(|| {
            let mut found = FastSet::default();
            let mut pending: Vec<Id> = Vec::new();
            self.scan_objects(TRIPLE_TERMS.0, TRIPLE_TERMS.1, &mut |[_, _, object]| {
                pending.push(object);
                while let Some(term) = pending.pop() {
                    match id::kind(term) {
                        id::KIND_TRIPLE => pending.extend(dict.triple_components(term).into_iter().flatten()),
                        _ if wanted.contains(&term) => {
                            found.insert(term);
                        }
                        _ => {}
                    }
                }
                true
            });
            found
        })
    }

    /// Place du premier triplet du graphe où le terme figure en objet — ou dans un objet
    /// terme-triplet —, dans l'ordre d'un parcours complet : graphe après graphe, puis
    /// sujet, prédicat, objet.
    fn first_occurrence(&self, dict: &TermDict<'_>, term: Id, nested: &mut Nested) -> Option<(usize, Triple)> {
        let within = self.nested(dict, nested).contains(&term);
        for (index, &selector) in self.selectors.iter().enumerate() {
            // Par objet, les triplets viennent dans l'ordre de leur sujet, puis de leur prédicat.
            let mut first: Option<Triple> = self.state.scan(selector, id::NONE, id::NONE, term).next().map(|[s, p, o, _]| [s, p, o]);
            if within {
                for [s, p, o, _] in self.state.scan_objects(selector, TRIPLE_TERMS.0, TRIPLE_TERMS.1) {
                    if appears_in(dict, o, term) && first.is_none_or(|known| [s, p, o] < known) {
                        first = Some([s, p, o]);
                    }
                }
            }
            if let Some(triple) = first {
                return Some((index, triple));
            }
        }
        None
    }
}

/// Les triplets de typage qu'un contrôle de cohérence lit, établis par recherche de
/// preuves ([`Closure::survey`]).
///
/// Le contrôle demande, pour chaque type reconnu, les termes qui y sont rangés, et, pour
/// certains, s'ils le sont aussi dans un autre. Les premiers sont rendus dans l'ordre de
/// leurs identifiants, comme les rend une fermeture — la contradiction désignée est donc
/// la même — et sans ceux que seule la valeur d'un littéral y range, que le contrôle
/// ignore ([`Tables::answer_bare`]).
struct Typed<'a, 'c> {
    prover: &'a Prover<'a>,
    tables: RefCell<Tables>,
    control: RefCell<&'c mut dyn FnMut() -> Result<(), EvalError>>,
    charge: RefCell<&'c mut Charge>,
    /// La recherche qui n'a pas abouti : ce que le contrôle a lu ne vaut alors rien.
    stop: RefCell<Option<Stop<EvalError>>>,
}

impl Typed<'_, '_> {
    fn ask<T>(&self, work: impl FnOnce(&mut Tables, &mut Limits<'_, EvalError>) -> Result<T, Stop<EvalError>>) -> Option<T> {
        if self.stop.borrow().is_some() {
            return None;
        }
        let (mut tables, mut control, mut charge) = (self.tables.borrow_mut(), self.control.borrow_mut(), self.charge.borrow_mut());
        let mut check = |progress: &Progress| {
            (*control)()?;
            if charge.set(progress.bytes as u64) { Ok(()) } else { Err(EvalError::EntailmentMemory) }
        };
        match work(&mut tables, &mut Limits { control: &mut check, effort: u64::MAX }) {
            Ok(answer) => Some(answer),
            Err(stop) => {
                *self.stop.borrow_mut() = Some(stop);
                None
            }
        }
    }
}

impl Source for Typed<'_, '_> {
    fn scan(&self, s: Id, p: Id, o: Id, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        let bare = s == 0 && p != 0 && o != 0;
        let answers: Option<Answers> = self.ask(|tables, limits| {
            if bare { tables.answer_bare(self.prover, [s, p, o], limits) } else { tables.answer(self.prover, [s, p, o], limits) }
        });
        // Rien n'est tenu des tables pendant la visite : elle pose d'autres questions.
        answers.is_some_and(|answers| answers.as_slice().iter().all(|&triple| visit(triple)))
    }

    fn contains(&self, triple: &Triple) -> bool {
        self.ask(|tables, limits| tables.proves(self.prover, *triple, limits)).unwrap_or(false)
    }
}

/// Vrai si `term` apparaît dans `within` : il est `within`, ou l'un de ses composants à
/// toute profondeur.
fn appears_in(dict: &TermDict<'_>, within: Id, term: Id) -> bool {
    within == term
        || (id::kind(within) == id::KIND_TRIPLE
            && dict.triple_components(within).is_some_and(|parts| parts.iter().any(|&part| appears_in(dict, part, term))))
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
    /// Tours du dernier calcul : le point fixe, ou la propagation des ajouts de la
    /// dernière mise à jour.
    pub rounds: usize,
    /// Durée du dernier calcul — calcul complet ou mise à jour —, en microsecondes.
    pub micros: u64,
    /// Mises à jour appliquées depuis le calcul complet de la fermeture.
    pub updates: usize,
    /// Vrai si la fermeture vient d'être relue du disque : `micros` est alors la durée
    /// de sa relecture, mise à jour d'après le journal du magasin comprise, et `rounds`
    /// les tours de cette mise à jour.
    pub reloaded: bool,
}

/// Fermeture d'un graphe actif sous un régime : ses triplets déduits.
#[derive(Debug)]
pub struct Closure {
    regime: Entailment,
    base: Arc<Base>,
    /// Triplets déduits propres au graphe : ni explicites, ni dans la base. Une
    /// fermeture mise à jour partage le socle de celle dont elle vient.
    derived: LayeredSet,
    /// Triplets de la base que le graphe contient explicitement (triés).
    hidden: Vec<Triple>,
    /// Régime D : les triplets explicites, littéraux ramenés à leur forme canonique.
    canonical: Option<TripleSet>,
    /// Message décrivant la contradiction, si le graphe est incohérent.
    contradiction: Option<String>,
    /// Les `rdf:_n` que le graphe mentionne (triés) : leurs axiomes sont l'amorce propre
    /// au graphe. Vide sous les régimes sans types de données.
    membership: Vec<Id>,
    /// Vrai pour un **relevé** ([`Closure::survey`]) : `derived` ne tient que l'amorce
    /// propre au graphe, et les autres triplets déduits sont prouvés à la demande.
    proved: bool,
    stats: ClosureStats,
    /// Travail du dernier calcul complet de la fermeture, en triplets visités : la
    /// mesure de ce qu'il en coûterait de la recalculer.
    effort: u64,
    /// Part du budget prise par le socle des triplets déduits ; les fermetures qui
    /// partagent ce socle la partagent, et elle est rendue avec la dernière.
    main_charge: Arc<Charge>,
    /// Part du budget prise par ce qui est propre à cette fermeture.
    own_charge: Charge,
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
        let explicit = Explicit::new(state, graphs);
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
        let Inspection { mut membership, ill_typed, seen } = inspection;
        drop(seen);
        membership.sort_unstable();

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
        let mut progress =
            |progress: &Progress| control().and_then(|()| reserve(&mut charge, canonical_bytes + progress.bytes as u64));
        let saturated = match options.engine {
            // La référence : toutes les règles sur tous les faits, tant qu'un tour ajoute.
            EntailmentEngine::Reference => {
                Saturation { rules: &theory.rules, terms: &terms, fixed: &fixed, ordinary: false }.run(&mut derived, &mut progress)?
            }
            // Le même ensemble, chaque fait n'étant confronté aux règles qu'une fois. Sous
            // le moteur arrière, seul le régime D passe ici : il recopie le graphe, et
            // ferme sa copie à chaque requête.
            EntailmentEngine::Incremental | EntailmentEngine::Backward => {
                let maintenance = Maintenance {
                    program: &base.program,
                    terms: &terms,
                    explicit: explicit_source,
                    axioms: &base.triples,
                    ordinary: false,
                    removal_effort: u64::MAX,
                };
                maintenance.build(&mut derived, &mut progress)?
            }
        };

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
        let own_bytes = canonical_bytes + own_bytes(&hidden, &membership);
        reserve(&mut charge, own_bytes + derived.bytes() as u64)?;
        // L'imputation se partage en deux : le socle des déduits, que les mises à jour de
        // cette fermeture partageront, et le reste.
        charge.set(derived.bytes() as u64);
        let mut own_charge = Charge::new(options.budget);
        own_charge.set(own_bytes);
        let stats = ClosureStats {
            derived: derived.len(),
            base: base.triples.len(),
            rounds: saturated.rounds,
            micros: started.elapsed().as_micros() as u64,
            updates: 0,
            reloaded: false,
        };
        Ok(Closure {
            regime,
            base,
            derived: LayeredSet::from_set(derived),
            hidden,
            canonical,
            contradiction,
            membership,
            proved: false,
            stats,
            effort: saturated.visited,
            main_charge: Arc::new(charge),
            own_charge,
        })
    }

    /// Dresse le **relevé** de la fusion des graphes `graphs` de `state` : ce que le
    /// moteur arrière retient d'un graphe au lieu de sa fermeture.
    ///
    /// Tout ce qu'une fermeture établit hors de ses triplets déduits y est, et s'obtient
    /// sans les calculer ni parcourir le graphe :
    ///
    /// * les `rdf:_n` que le graphe mentionne, et le premier littéral mal formé — parmi
    ///   les seuls candidats que le dictionnaire du magasin contient ([`Base::candidates`]),
    ///   chacun cherché dans les index ;
    /// * les axiomes que le graphe énonce lui-même ;
    /// * le verdict de cohérence, par recherche de preuves : le même contrôle
    ///   ([`consistency::check`]), lisant des preuves au lieu d'une fermeture.
    ///
    /// Si ce contrôle demande toute la fermeture — un schéma qui range toute ressource
    /// dans un type de données, par exemple —, elle est calculée, consultée, et
    /// abandonnée.
    pub(crate) fn survey(
        dict: &TermDict<'_>,
        state: &State,
        graphs: &[Id],
        options: &EntailmentOptions<'_>,
        control: &mut dyn FnMut() -> Result<(), EvalError>,
    ) -> Result<Closure, EvalError> {
        let started = Instant::now();
        let regime = options.regime;
        debug_assert!(regime != Entailment::D, "le régime D recopie le graphe");
        let base = Base::obtain(dict, options);
        let theory = &base.theory;
        let explicit = Explicit::new(state, graphs);
        let has_datatypes = regime.regime().has_datatypes();
        let mutated = rusted_inference::mutation::is;

        // Inspection : au lieu de parcourir le graphe à la recherche de ses `rdf:_n` et
        // de ses chaînes mal formées, chercher dans le graphe ceux du dictionnaire.
        let (mut membership, mut ill_typed): (Vec<Id>, Option<Id>) = (Vec::new(), None);
        if has_datatypes {
            let (members, ill_formed) = base.candidates(dict);
            let mut nested = Nested { wanted: members.iter().chain(&ill_formed).copied().collect(), found: None };
            for (count, member) in members.into_iter().enumerate() {
                if explicit.mentions_with(dict, member, &mut nested) && !mutated("sparql:survey-without-membership") {
                    membership.push(member);
                }
                if count % 256 == 255 {
                    control()?;
                }
            }
            membership.sort_unstable();
            // Le premier littéral mal formé, dans l'ordre où un parcours du graphe le
            // rencontrerait : graphe après graphe, triplet après triplet.
            let mut first: Option<((usize, Triple), Id)> = None;
            for (count, literal) in ill_formed.into_iter().enumerate() {
                if let Some(place) = explicit.first_occurrence(dict, literal, &mut nested) {
                    // Mutation : le dernier rencontré, au lieu du premier.
                    let earlier = |known: (usize, Triple)| if mutated("sparql:survey-any-ill-typed") { place > known } else { place < known };
                    if first.is_none_or(|(known, _)| earlier(known)) {
                        first = Some((place, literal));
                    }
                }
                if count % 256 == 255 {
                    control()?;
                }
            }
            ill_typed = first.map(|(_, literal)| literal);
        }

        // Amorce propre au graphe : les axiomes de ses rdf:_n.
        let mut seed: Vec<Triple> = membership.iter().flat_map(|&property| theory.membership_axioms(property)).collect();
        seed.retain(|triple| !explicit.contains(triple) && !base.triples.contains(triple));
        let mut derived = TripleSet::from_triples(seed);
        derived.shrink_to_fit();
        // Triplets de la base que le graphe énonce lui-même : ils ne sont rendus qu'une fois.
        let mut hidden: Vec<Triple> = base.triples.iter().filter(|triple| explicit.contains(triple)).collect();
        hidden.sort_unstable();

        let terms = StoreTerms { dict, string_types: base.string_types, literal_types: None, datatypes: &theory.datatypes };
        let mut charge = Charge::new(options.budget);
        let contradiction = if has_datatypes {
            let unhidden = Unhidden { base: &base.triples, hidden: &hidden };
            let found = match ill_typed.filter(|_| !mutated("consistency:ill-typed")) {
                Some(literal) => Some(Contradiction::IllTyped { literal }),
                None if mutated("sparql:survey-without-verdict") => None,
                None => {
                    let facts: [&dyn Source; 3] = [&explicit, &base.triples, &derived];
                    let prover = Prover { proofs: &base.proofs, terms: &terms, facts: &facts, datatypes: &base.datatype_terms, count: None };
                    let typed = Typed { prover: &prover, tables: RefCell::new(Tables::new()), control: RefCell::new(&mut *control), charge: RefCell::new(&mut charge), stop: RefCell::new(None) };
                    let found = consistency::check(theory, &[&explicit, &unhidden, &derived, &typed], &terms);
                    let stop = typed.stop.borrow_mut().take();
                    match stop {
                        None => found,
                        Some(Stop::Failed(error)) => return Err(error),
                        // Le contrôle demande toute la fermeture : elle est calculée pour
                        // lui, et abandonnée.
                        Some(Stop::Whole | Stop::Effort) => {
                            let mut whole = TripleSet::from_triples(derived.iter().collect());
                            let maintenance = Maintenance {
                                program: &base.program,
                                terms: &terms,
                                explicit: &explicit,
                                axioms: &base.triples,
                                ordinary: false,
                                removal_effort: u64::MAX,
                            };
                            maintenance.build(&mut whole, &mut |progress: &Progress| {
                                control()?;
                                if charge.set(progress.bytes as u64) { Ok(()) } else { Err(EvalError::EntailmentMemory) }
                            })?;
                            if let Some(budget) = options.budget {
                                budget.escalated.fetch_add(1, Ordering::Relaxed);
                            }
                            consistency::check(theory, &[&explicit, &unhidden, &whole], &terms)
                        }
                    }
                }
            };
            found.map(|contradiction| contradiction.message(&|term| describe(dict, &base.names, term)))
        } else {
            None
        };
        // Les tables de travail du contrôle ne sont pas gardées.
        charge.set(derived.bytes() as u64);
        let mut own_charge = Charge::new(options.budget);
        own_charge.set(own_bytes(&hidden, &membership));
        if let Some(budget) = options.budget {
            budget.surveyed.fetch_add(1, Ordering::Relaxed);
        }
        let stats = ClosureStats {
            derived: derived.len(),
            base: base.triples.len(),
            rounds: 0,
            micros: started.elapsed().as_micros() as u64,
            updates: 0,
            reloaded: false,
        };
        Ok(Closure {
            regime,
            base,
            derived: LayeredSet::from_set(derived),
            hidden,
            canonical: None,
            contradiction,
            membership,
            proved: true,
            stats,
            effort: 0,
            main_charge: Arc::new(charge),
            own_charge,
        })
    }

    /// Vrai pour un relevé ([`Closure::survey`]) : les triplets déduits n'y sont pas,
    /// ils sont prouvés à la demande.
    pub fn is_survey(&self) -> bool {
        self.proved
    }

    /// Met à jour `old`, la fermeture des mêmes graphes dans un état antérieur du
    /// magasin, pour l'état `state` : `changes` est ce que les transactions ont changé de
    /// l'un à l'autre, une tranche par transaction, dans l'ordre. Le résultat est la
    /// fermeture que [`Closure::build`] calculerait pour `state`, triplet pour triplet.
    ///
    /// Rend `None` quand la mise à jour n'est pas possible, ou ne vaut pas mieux qu'un
    /// calcul complet — à l'appelant de le faire :
    ///
    /// * la base du régime ne vaut plus : une IRI du vocabulaire est entrée au
    ///   dictionnaire depuis, et les triplets explicites la désignent désormais par un
    ///   autre identifiant ;
    /// * un graphe a été vidé d'un bloc, sans que ses triplets soient énumérés ;
    /// * une trop grande part du graphe a été retirée ;
    /// * la fermeture était incohérente, ou le devient : c'est le calcul complet qui
    ///   désigne la contradiction ;
    /// * le budget mémoire est atteint : le calcul complet commence par en rendre.
    ///
    /// `old` n'est pas modifiée : les requêtes qui la lisent encore ne voient rien.
    /// `control` est appelée régulièrement ; une erreur interrompt la mise à jour.
    pub(crate) fn update(
        old: &Arc<Closure>,
        dict: &TermDict<'_>,
        state: &State,
        graphs: &[Id],
        changes: &[&[Change]],
        options: &EntailmentOptions<'_>,
        control: &mut dyn FnMut() -> Result<(), EvalError>,
    ) -> Result<Option<Arc<Closure>>, EvalError> {
        let started = Instant::now();
        let regime = options.regime;
        let base = &old.base;
        let theory = &base.theory;
        let mutated = rusted_inference::mutation::is;
        if regime == Entailment::D || old.regime != regime || old.canonical.is_some() || old.proved {
            return Ok(None);
        }
        if old.contradiction.is_some() && !mutated("sparql:update-from-inconsistent") {
            return Ok(None);
        }
        if !base.matches(dict) && !mutated("sparql:update-with-stale-base") {
            return Ok(None);
        }
        let explicit = Explicit::new(state, graphs);
        let Some((added, removed)) = net_changes(changes, graphs, &explicit) else { return Ok(None) };
        if added.is_empty() && removed.is_empty() {
            // Rien n'a changé dans ces graphes : la fermeture vaut pour le nouvel état.
            return Ok(Some(Arc::clone(old)));
        }
        if removed.len() > MAX_REMOVED && removed.len() * MAX_REMOVED_SHARE > explicit.len() + removed.len() {
            return Ok(None);
        }

        // Amorce propre au graphe : les `rdf:_n` qui y entrent et ceux qui en sortent.
        let mut membership = old.membership.clone();
        let (mut seed_added, mut seed_removed): (Vec<Triple>, Vec<Triple>) = (Vec::new(), Vec::new());
        if regime.regime().has_datatypes() {
            let mut inspection = Inspection::default();
            for (count, triple) in added.iter().enumerate() {
                for &term in triple {
                    inspection.term(dict, term);
                }
                if count % 4096 == 4095 {
                    control()?;
                }
            }
            // Un littéral mal formé rend le graphe incohérent.
            if inspection.ill_typed.is_some() && !mutated("sparql:update-ignores-ill-typed") {
                return Ok(None);
            }
            if !mutated("sparql:update-keeps-membership") {
                for member in inspection.membership {
                    if let Err(position) = membership.binary_search(&member) {
                        membership.insert(position, member);
                        seed_added.extend(theory.membership_axioms(member));
                    }
                }
                for member in membership_terms(dict, &removed) {
                    if let (Ok(position), false) = (membership.binary_search(&member), explicit.mentions(dict, member)) {
                        membership.remove(position);
                        seed_removed.extend(theory.membership_axioms(member));
                    }
                }
            }
        }
        // Un axiome d'un `rdf:_n` a pour sujet ce terme, et l'une de quelques formes.
        let shapes: Vec<[Id; 2]> = theory.membership_axioms(id::NONE).iter().map(|&[_, p, o]| [p, o]).collect();
        let is_axiom = |&[s, p, o]: &Triple| shapes.contains(&[p, o]) && membership.binary_search(&s).is_ok();

        let terms = StoreTerms { dict, string_types: base.string_types, literal_types: None, datatypes: &theory.datatypes };
        // La copie ne recopie que les couches : le socle est partagé avec `old`.
        let mut derived = old.derived.clone();
        let mut own_charge = Charge::new(options.budget);
        let maintenance = Maintenance {
            program: &base.program,
            terms: &terms,
            explicit: &explicit,
            axioms: &base.triples,
            ordinary: false,
            // Les retraits ne doivent pas coûter plus que le calcul complet de la fermeture.
            // Un triplet visité y coûte à peu près deux fois plus : chaque recherche est
            // isolée, quand le calcul complet parcourt les index à la suite.
            removal_effort: (old.effort / 2).max(MIN_REMOVAL_EFFORT),
        };
        let delta = Delta { added: &added, removed: &removed, seed_added: &seed_added, seed_removed: &seed_removed };
        let applied = maintenance.apply(&mut derived, &delta, &is_axiom, &mut |progress| {
            control()?;
            if own_charge.set(progress.bytes as u64) { Ok(()) } else { Err(EvalError::EntailmentMemory) }
        });
        let outcome = match applied {
            Ok(Some(outcome)) => outcome,
            // Retraits trop coûteux, ou budget atteint : la fermeture sera recalculée.
            Ok(None) | Err(EvalError::EntailmentMemory) => return Ok(None),
            Err(error) => return Err(error),
        };

        // Triplets de la base que le graphe énonce lui-même.
        let mut hidden = old.hidden.clone();
        if !mutated("sparql:update-keeps-hidden") {
            for triple in removed.iter().filter(|triple| base.triples.contains(triple)) {
                if let Ok(position) = hidden.binary_search(triple) {
                    hidden.remove(position);
                }
            }
            for triple in added.iter().filter(|triple| base.triples.contains(triple)) {
                if let Err(position) = hidden.binary_search(triple) {
                    hidden.insert(position, *triple);
                }
            }
        }

        // La fermeture était cohérente : seuls ses faits nouveaux peuvent la rendre
        // incohérente.
        if regime.regime().has_datatypes() && !mutated("sparql:update-ignores-contradictions") {
            let unhidden = Unhidden { base: &base.triples, hidden: &hidden };
            let sources: [&dyn Source; 3] = [&explicit, &unhidden, &derived];
            if consistency::involves_contradiction(theory, &sources, &terms, &outcome.inserted)
                || consistency::involves_contradiction(theory, &sources, &terms, &added)
            {
                return Ok(None);
            }
        }

        // Les couches fondues dans un socle neuf quand elles ont assez grossi ; sinon le
        // socle, et son imputation, restent ceux de `old`.
        let main_charge = if derived.should_compact() {
            let mut charge = Charge::new(options.budget);
            if !charge.set((derived.len() * BYTES_PER_TRIPLE) as u64) {
                return Ok(None);
            }
            derived.compact();
            charge.set(derived.main_bytes() as u64);
            Arc::new(charge)
        } else {
            derived.shrink_to_fit();
            Arc::clone(&old.main_charge)
        };
        if !own_charge.set(derived.layers_bytes() as u64 + own_bytes(&hidden, &membership)) {
            return Ok(None);
        }
        let stats = ClosureStats {
            derived: derived.len(),
            base: base.triples.len(),
            rounds: outcome.rounds,
            micros: started.elapsed().as_micros() as u64,
            updates: old.stats.updates + 1,
            reloaded: false,
        };
        Ok(Some(Arc::new(Closure {
            regime,
            base: Arc::clone(base),
            derived,
            hidden,
            canonical: None,
            contradiction: None,
            membership,
            proved: false,
            stats,
            effort: old.effort,
            main_charge,
            own_charge,
        })))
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

    /// Mémoire occupée, en octets (hors base, partagée). Le socle des triplets déduits
    /// y est compté en entier, même si une autre fermeture le partage.
    pub fn bytes(&self) -> u64 {
        (self.main_charge.bytes + self.own_charge.bytes).max((self.derived.main_bytes() + self.derived.layers_bytes()) as u64)
    }

    /// Vrai si la fermeture peut être écrite sur disque ([`Closure::write`]). Celles du
    /// régime D ne le peuvent pas : leurs littéraux sont propres à la requête qui les a
    /// calculées.
    pub fn is_storable(&self) -> bool {
        self.regime != Entailment::D && self.canonical.is_none() && !self.proved
    }

    /// Écrit l'**image** de la fermeture : de quoi la reconstituer telle quelle
    /// ([`Closure::read`]) dans un magasin qui se trouve dans l'état pour lequel elle
    /// vaut. C'est à l'appelant de noter quel est cet état, et de protéger l'image par
    /// une somme de contrôle.
    ///
    /// L'image porte les triplets déduits, dans l'ordre sujet, prédicat, objet, et ce
    /// que la fermeture tient en propre. La base du régime n'en fait pas partie — elle
    /// se recalcule en un instant — mais son empreinte, si : l'image ne vaut que sous la
    /// même table de règles, construite avec les mêmes identifiants.
    pub fn write(&self, out: &mut dyn Write) -> io::Result<()> {
        if !self.is_storable() {
            return Err(io::Error::other("fermeture propre à une requête"));
        }
        put_u64(out, IMAGE_FORMAT)?;
        put_text(out, SOFTWARE)?;
        put_u64(out, regime_code(self.regime))?;
        put_u64(out, self.base.fingerprint)?;
        put_u64(out, self.membership.len() as u64)?;
        for &property in &self.membership {
            put_u64(out, property)?;
        }
        put_u64(out, self.hidden.len() as u64)?;
        put_triples(out, self.hidden.iter().copied())?;
        match &self.contradiction {
            None => put_u64(out, 0)?,
            Some(message) => {
                put_u64(out, 1)?;
                put_text(out, message)?;
            }
        }
        put_u64(out, self.stats.updates as u64)?;
        put_u64(out, self.effort)?;
        put_u64(out, self.derived.len() as u64)?;
        put_triples(out, self.derived.iter())
    }

    /// Relit une image de `length` octets écrite par [`Closure::write`], pour le régime
    /// de `options`. La fermeture rendue vaut pour l'état du magasin où l'image a été
    /// écrite ; [`Closure::resume`] la porte à un état plus récent.
    ///
    /// `Ok(None)` si l'image ne sera jamais utilisable : elle est tronquée ou malformée,
    /// elle vient d'une autre version du logiciel ou d'un autre régime, ou la base du
    /// régime n'est plus celle sous laquelle elle a été écrite (une IRI du vocabulaire
    /// est entrée au dictionnaire depuis, ou la table de règles a changé). Une erreur si
    /// elle n'a pas pu être relue cette fois : [`EvalError::EntailmentMemory`] quand le
    /// budget mémoire ne l'admet pas, [`EvalError::Timeout`] quand l'échéance `deadline`
    /// passe pendant la lecture (elle est consultée entre deux paquets de triplets, pas
    /// pendant les tris qui suivent).
    ///
    /// Une image altérée peut donner une fermeture fausse : à l'appelant de vérifier sa
    /// somme de contrôle avant d'employer ce qui est rendu. De même une image écrite par
    /// un autre code que celui-ci, entre deux versions qui portent le même numéro : à
    /// l'appelant de ne présenter que ce que ce code a écrit (voir [`IMAGE_FORMAT`]).
    pub fn read(
        input: &mut dyn Read,
        length: u64,
        dictionary: &Dictionary,
        options: &EntailmentOptions<'_>,
        deadline: Option<Instant>,
    ) -> Result<Option<Closure>, EvalError> {
        let mut obstacle = None;
        let closure = Closure::read_image(input, length, dictionary, options, deadline, &mut obstacle);
        match obstacle {
            Some(obstacle) => Err(obstacle),
            None => Ok(closure),
        }
    }

    /// Comme [`Closure::read`] ; ce qui empêche de relire l'image cette fois est noté
    /// dans `obstacle`.
    fn read_image(
        input: &mut dyn Read,
        length: u64,
        dictionary: &Dictionary,
        options: &EntailmentOptions<'_>,
        deadline: Option<Instant>,
        obstacle: &mut Option<EvalError>,
    ) -> Option<Closure> {
        let mut image = Image { input, remaining: length, deadline, expired: false };
        let closure = Closure::parse_image(&mut image, dictionary, options, obstacle);
        if image.expired {
            *obstacle = Some(EvalError::Timeout);
        }
        closure
    }

    fn parse_image(
        image: &mut Image<'_>,
        dictionary: &Dictionary,
        options: &EntailmentOptions<'_>,
        obstacle: &mut Option<EvalError>,
    ) -> Option<Closure> {
        let regime = options.regime;
        if image.u64()? != IMAGE_FORMAT || &*image.text()? != SOFTWARE || image.u64()? != regime_code(regime) {
            return None;
        }
        let dict = TermDict::new(dictionary);
        let base = Base::obtain(&dict, options);
        if image.u64()? != base.fingerprint && !rusted_inference::mutation::is("save:theory-not-checked") {
            return None;
        }
        let count = image.count(8)?;
        let mut membership = Vec::with_capacity(count);
        for _ in 0..count {
            membership.push(image.u64()?);
        }
        let count = image.count(24)?;
        let hidden = image.triples(count)?;
        // Les deux sont consultés par dichotomie.
        if !membership.windows(2).all(|pair| pair[0] < pair[1]) || !hidden.windows(2).all(|pair| pair[0] < pair[1]) {
            return None;
        }
        let contradiction = match image.u64()? {
            0 => None,
            1 => Some(image.text()?.into_string()),
            _ => return None,
        };
        let updates = usize::try_from(image.u64()?).ok()?;
        let effort = image.u64()?;
        let count = image.count(24)?;
        // La mémoire des trois ordres est imputée avant d'être prise ; comme pour un
        // calcul, le dépôt est vidé une fois avant de renoncer.
        let mut charge = Charge::new(options.budget);
        let bytes = (count * BYTES_PER_TRIPLE) as u64;
        if !charge.set(bytes) {
            if let Some(cache) = options.cache {
                cache.evict();
            }
            if !charge.set(bytes) {
                *obstacle = Some(EvalError::EntailmentMemory);
                return None;
            }
        }
        let triples = image.triples(count)?;
        if image.remaining != 0 || triples.iter().any(|triple| triple.contains(&id::NONE)) {
            return None;
        }
        let derived = TripleSet::from_sorted(triples)?;
        charge.set(derived.bytes() as u64);
        let mut own_charge = Charge::new(options.budget);
        own_charge.set(own_bytes(&hidden, &membership));
        let stats = ClosureStats { derived: derived.len(), base: base.triples.len(), rounds: 0, micros: 0, updates, reloaded: true };
        Some(Closure {
            regime,
            base,
            derived: LayeredSet::from_set(derived),
            hidden,
            canonical: None,
            contradiction,
            membership,
            proved: false,
            stats,
            effort,
            main_charge: Arc::new(charge),
            own_charge,
        })
    }

    /// Reprend une fermeture relue ([`Closure::read`]) à l'instant `started` : la porte
    /// de l'état où son image a été écrite à l'état `state`, d'après ce que le journal
    /// du magasin rapporte de l'un à l'autre (`changes`, une tranche par transaction).
    ///
    /// `None` si elle ne peut pas être mise à jour ([`Closure::update`]) : elle est alors
    /// à recalculer. Sans rien à rattraper, elle est rendue telle quelle.
    #[allow(clippy::too_many_arguments)]
    pub fn resume(
        self,
        started: Instant,
        dictionary: &Dictionary,
        state: &State,
        graphs: &[Id],
        changes: &[&[Change]],
        options: &EntailmentOptions<'_>,
        deadline: Option<Instant>,
    ) -> Result<Option<Arc<Closure>>, EvalError> {
        let mut closure = Arc::new(self);
        if !changes.iter().all(|commit| commit.is_empty()) {
            // (Si le magasin n'a pas changé, la fermeture vaut telle quelle, même celle
            // d'un graphe incohérent, qu'aucune mise à jour ne sait reprendre.)
            match Closure::advance(&closure, dictionary, state, graphs, changes, options, deadline)? {
                Some(advanced) => closure = advanced,
                None => return Ok(None),
            }
        }
        // Elle n'est encore à personne d'autre : ses mesures deviennent celles de la relecture.
        if let Some(own) = Arc::get_mut(&mut closure) {
            own.stats.reloaded = true;
            own.stats.micros = started.elapsed().as_micros() as u64;
        }
        if let Some(budget) = options.budget {
            budget.reloaded.fetch_add(1, Ordering::Relaxed);
        }
        Ok(Some(closure))
    }

    /// Porte la fermeture `old`, celle des graphes `graphs` dans un état antérieur du
    /// magasin, à l'état `state` — voir [`Closure::update`], dont c'est la forme
    /// publique : elle sert à qui tient un dépôt de fermetures et veut en mettre une à
    /// jour sans qu'une requête la demande. Les mises à jour faites et celles auxquelles
    /// il a fallu renoncer sont comptées au budget.
    pub fn advance(
        old: &Arc<Closure>,
        dictionary: &Dictionary,
        state: &State,
        graphs: &[Id],
        changes: &[&[Change]],
        options: &EntailmentOptions<'_>,
        deadline: Option<Instant>,
    ) -> Result<Option<Arc<Closure>>, EvalError> {
        let dict = TermDict::new(dictionary);
        let mut control = || match deadline {
            Some(deadline) if Instant::now() > deadline => Err(EvalError::Timeout),
            _ => Ok(()),
        };
        let updated = Closure::update(old, &dict, state, graphs, changes, options, &mut control)?;
        if let Some(budget) = options.budget {
            match &updated {
                // Une fermeture reportée telle quelle n'a rien coûté.
                Some(same) if Arc::ptr_eq(same, old) => {}
                Some(_) => {
                    budget.updated.fetch_add(1, Ordering::Relaxed);
                }
                None => {
                    budget.abandoned.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        Ok(updated)
    }
}

/// Format de l'image d'une fermeture ([`Closure::write`]) : à augmenter quand ce que
/// l'image contient change de forme.
///
/// Ce numéro ne dit pas qu'une image vaut pour le code qui la relit. Une règle
/// corrigée, un calcul corrigé, et l'image d'avant porte des triplets que le code
/// d'après ne déduirait plus, sans que rien en elle le montre : l'empreinte de la
/// théorie ne voit que les tables de règles, et le numéro de version ([`SOFTWARE`]) ne
/// change pas d'un commit à l'autre. C'est à qui range l'image de s'en assurer :
/// `rusted-store` ne relit un fichier que s'il a été écrit par une construction du
/// logiciel faite des mêmes sources (`rusted-store/src/sources.rs`).
const IMAGE_FORMAT: u64 = 1;
/// Version du logiciel — celle du paquet : une image écrite par une autre version
/// n'est pas relue. Ce qu'elle contient dépend de la façon dont les fermetures sont
/// calculées, qu'une version peut corriger.
const SOFTWARE: &str = env!("CARGO_PKG_VERSION");
/// Octets des tampons d'écriture et de lecture des triplets d'une image.
const IMAGE_BUFFER: usize = 1 << 16;

/// Numéro d'un régime dans une image.
fn regime_code(regime: Entailment) -> u64 {
    match regime {
        Entailment::Simple => 0,
        Entailment::Rdf => 1,
        Entailment::Rdfs => 2,
        Entailment::RhoDf => 3,
        Entailment::D => 4,
    }
}

fn put_u64(out: &mut dyn Write, value: u64) -> io::Result<()> {
    out.write_all(&value.to_le_bytes())
}

fn put_text(out: &mut dyn Write, text: &str) -> io::Result<()> {
    put_u64(out, text.len() as u64)?;
    out.write_all(text.as_bytes())
}

/// Écrit des triplets, 24 octets chacun, par tampons.
fn put_triples(out: &mut dyn Write, triples: impl Iterator<Item = Triple>) -> io::Result<()> {
    let mut buffer = Vec::with_capacity(IMAGE_BUFFER);
    for triple in triples {
        for term in triple {
            buffer.extend_from_slice(&term.to_le_bytes());
        }
        if buffer.len() + 24 > IMAGE_BUFFER {
            out.write_all(&buffer)?;
            buffer.clear();
        }
    }
    out.write_all(&buffer)
}

/// Lecture d'une image, bornée par sa longueur : un décompte altéré ne fait jamais
/// réserver plus de mémoire que l'image n'a d'octets.
struct Image<'a> {
    input: &'a mut dyn Read,
    /// Octets de l'image qui restent à lire.
    remaining: u64,
    /// Échéance de la lecture.
    deadline: Option<Instant>,
    /// Vrai si la lecture s'est arrêtée parce que l'échéance est passée.
    expired: bool,
}

impl Image<'_> {
    fn bytes(&mut self, buffer: &mut [u8]) -> Option<()> {
        self.remaining = self.remaining.checked_sub(buffer.len() as u64)?;
        self.input.read_exact(buffer).ok()
    }

    fn u64(&mut self) -> Option<u64> {
        let mut bytes = [0u8; 8];
        self.bytes(&mut bytes)?;
        Some(u64::from_le_bytes(bytes))
    }

    /// Nombre d'éléments de `width` octets chacun : ils tiennent dans ce qui reste.
    fn count(&mut self, width: u64) -> Option<usize> {
        let count = self.u64()?;
        (count.checked_mul(width)? <= self.remaining).then_some(())?;
        usize::try_from(count).ok()
    }

    fn text(&mut self) -> Option<Box<str>> {
        let length = self.count(1)?;
        let mut bytes = vec![0u8; length];
        self.bytes(&mut bytes)?;
        String::from_utf8(bytes).ok().map(String::into_boxed_str)
    }

    fn triples(&mut self, count: usize) -> Option<Vec<Triple>> {
        let mut triples = Vec::with_capacity(count);
        let mut buffer = vec![0u8; IMAGE_BUFFER - IMAGE_BUFFER % 24];
        let mut left = count;
        while left > 0 {
            if self.deadline.is_some_and(|deadline| Instant::now() > deadline) {
                self.expired = true;
                return None;
            }
            let batch = left.min(buffer.len() / 24);
            self.bytes(&mut buffer[..batch * 24])?;
            triples.extend(buffer[..batch * 24].chunks_exact(24).map(|chunk| {
                let term = |at: usize| u64::from_le_bytes([
                    chunk[at], chunk[at + 1], chunk[at + 2], chunk[at + 3], chunk[at + 4], chunk[at + 5], chunk[at + 6], chunk[at + 7],
                ]);
                [term(0), term(8), term(16)]
            }));
            left -= batch;
        }
        Some(triples)
    }
}

/// Part du graphe au-delà de laquelle un retrait fait recalculer la fermeture : un
/// vingt-quatrième. Chercher, pour chaque conséquence de chaque triplet retiré, si elle
/// tient encore coûte par triplet de onze à dix-huit fois ce que coûte le calcul complet
/// (mesures : `docs/inference/mesures/maintenance.md`) : entre un onzième et un
/// dix-huitième du graphe, selon le régime, les deux se valent. Le seuil est pris en
/// deçà, pour qu'une mise à jour entreprise aboutisse avant d'avoir épuisé le travail
/// qui lui est permis.
const MAX_REMOVED_SHARE: usize = 24;
/// Travail toujours permis au traitement des retraits, en triplets visités : sur un
/// petit graphe, il est négligeable quoi qu'il arrive.
const MIN_REMOVAL_EFFORT: u64 = 1 << 18;
/// Nombre de triplets retirés en deçà duquel la fermeture est toujours mise à jour,
/// quelle que soit la taille du graphe : le travail est alors petit de toute façon.
const MAX_REMOVED: usize = 4096;

/// Octets de ce qu'une fermeture tient en propre hors de ses triplets déduits.
fn own_bytes(hidden: &[Triple], membership: &[Id]) -> u64 {
    std::mem::size_of_val(hidden) as u64 + std::mem::size_of_val(membership) as u64
}

/// Les `rdf:_n` que mentionnent des triplets, à toute profondeur.
fn membership_terms(dict: &TermDict<'_>, triples: &[Triple]) -> Vec<Id> {
    fn visit(dict: &TermDict<'_>, term: Id, seen: &mut FastSet<Id>, found: &mut Vec<Id>) {
        match id::kind(term) {
            id::KIND_IRI => {
                if seen.insert(term) && container_membership_index(&dict.payload_str(term)).is_some() {
                    found.push(term);
                }
            }
            id::KIND_TRIPLE => {
                if seen.insert(term) {
                    for component in dict.triple_components(term).into_iter().flatten() {
                        visit(dict, component, seen, found);
                    }
                }
            }
            _ => {}
        }
    }
    let (mut seen, mut found) = (FastSet::default(), Vec::new());
    for &term in triples.iter().flatten() {
        visit(dict, term, &mut seen, &mut found);
    }
    found
}

/// Ce que la fusion des graphes `graphs` a gagné et perdu au fil de `changes` : les
/// triplets qu'elle contient à l'arrivée et ne contenait pas au départ, et l'inverse —
/// triés. `None` si un des graphes a été vidé d'un bloc : ce qu'il contenait n'est pas
/// énuméré.
///
/// Les modifications d'une transaction sont normalisées : un ajout porte sur un quad
/// absent, un retrait sur un quad présent. La première modification d'un quad dit donc
/// s'il était là au départ ; l'état d'arrivée, lu dans le magasin, dit s'il y est
/// encore. Un quad ajouté puis retiré, ou l'inverse, n'a pas changé.
fn net_changes(changes: &[&[Change]], graphs: &[Id], explicit: &Explicit<'_>) -> Option<(Vec<Triple>, Vec<Triple>)> {
    let mutated = rusted_inference::mutation::is;
    let default = graphs.contains(&id::NONE);
    let named: Vec<Id> = graphs.iter().copied().filter(|&graph| graph != id::NONE).collect();
    // Pour chaque quad modifié : vrai si sa première modification est un ajout.
    let mut first: FastMap<[Id; 4], bool> = FastMap::default();
    for change in changes.iter().flat_map(|commit| commit.iter()) {
        match change {
            Change::Triples { adds, dels } if default => {
                for (keys, added) in [(adds, true), (dels, false)] {
                    for &[s, p, o] in keys {
                        first.entry([s, p, o, id::NONE]).or_insert(added);
                    }
                }
            }
            Change::Quads { adds, dels } => {
                for (keys, added) in [(adds, true), (dels, false)] {
                    if mutated("sparql:delta-of-any-graph") {
                        for &[_, s, p, o] in keys {
                            first.entry([s, p, o, graphs[0]]).or_insert(added);
                        }
                        continue;
                    }
                    // Les clés sont triées, le graphe en tête : celles d'un graphe se suivent.
                    debug_assert!(keys.is_sorted(), "modification non normalisée");
                    for &graph in &named {
                        let start = keys.partition_point(|key| key[0] < graph);
                        for &[g, s, p, o] in keys[start..].iter().take_while(|key| key[0] == graph) {
                            first.entry([s, p, o, g]).or_insert(added);
                        }
                    }
                }
            }
            Change::ClearDefault if default && !mutated("sparql:delta-ignores-clear") => return None,
            Change::ClearNamed if !named.is_empty() && !mutated("sparql:delta-ignores-clear") => return None,
            _ => {}
        }
    }
    let (mut added, mut removed): (Vec<Triple>, Vec<Triple>) = (Vec::new(), Vec::new());
    let mut triples: Vec<Triple> = first.keys().map(|&[s, p, o, _]| [s, p, o]).collect();
    triples.sort_unstable();
    triples.dedup();
    for triple in triples {
        let [s, p, o] = triple;
        // Mutation : seuls les graphes où le triplet a changé sont consultés.
        let changed_only = mutated("sparql:delta-of-one-graph");
        // Mutation : la dernière modification n'est pas consultée, la première fait foi.
        let now = if mutated("sparql:delta-not-netted") {
            graphs.iter().any(|&graph| first.get(&[s, p, o, graph]).copied().unwrap_or_else(|| explicit.state.contains(&[s, p, o, graph])))
        } else if changed_only {
            graphs.iter().any(|&graph| first.contains_key(&[s, p, o, graph]) && explicit.state.contains(&[s, p, o, graph]))
        } else {
            explicit.contains(&triple)
        };
        // Dans la fusion, un triplet est présent dès qu'un des graphes le contient : un
        // graphe où il n'a pas changé le contenait au départ s'il le contient à l'arrivée.
        let before = graphs.iter().any(|&graph| match first.get(&[s, p, o, graph]) {
            Some(&added_first) => !added_first,
            None => !changed_only && explicit.state.contains(&[s, p, o, graph]),
        });
        match (before, now) {
            (false, true) => added.push(triple),
            (true, false) => removed.push(triple),
            _ => {}
        }
    }
    Some((added, removed))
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

/// Ce qu'une transaction en cours a changé à l'état publié dont elle est partie — celui
/// pour lequel vaut le dépôt des fermetures.
#[derive(Clone, Copy, Default)]
pub(crate) enum Pending<'a> {
    /// Rien : l'état lu est un état publié.
    #[default]
    Nothing,
    /// Ces modifications, dans l'ordre où elles ont été appliquées.
    Changes(&'a [Change]),
    /// Des modifications qui n'ont pas été gardées.
    Unknown,
}

/// Vues des graphes actifs d'une évaluation, sous son régime d'inférence. Elles servent
/// à la planification (pour compter les triplets déduits) puis à l'évaluation.
pub struct Views<'a> {
    options: EntailmentOptions<'a>,
    /// Écart entre l'état lu et l'état publié que connaît le dépôt.
    pending: Pending<'a>,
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
        Some(Views {
            options,
            pending: Pending::Nothing,
            dict,
            state,
            default_graphs,
            deadline,
            views: RefCell::new(FastMap::default()),
            last: RefCell::new(None),
        })
    }

    /// Les mêmes vues, pour l'état de travail d'une transaction : l'état publié que
    /// connaît le dépôt, modifié par `pending`. Les fermetures du dépôt y sont mises à
    /// jour pour cette évaluation, sans y être déposées — la transaction peut encore
    /// être abandonnée.
    pub(crate) fn with_pending(mut self, pending: Pending<'a>) -> Self {
        // Une transaction qui n'a rien changé lit l'état publié.
        self.pending = match pending {
            Pending::Changes([]) => Pending::Nothing,
            // Mutation : ce que la transaction a écrit n'est pas pris en compte.
            Pending::Changes(_) if rusted_inference::mutation::is("sparql:pending-ignored") => Pending::Nothing,
            other => other,
        };
        self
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
        // Le dépôt vaut pour un état publié : une transaction qui a écrit ne lui prend
        // que de quoi calculer ses propres fermetures.
        let published = matches!(self.pending, Pending::Nothing);
        let deadline = self.deadline;
        let mut control = || match deadline {
            Some(deadline) if Instant::now() > deadline => Err(EvalError::Timeout),
            _ => Ok(()),
        };
        // Le calcul n'échoue que par dépassement de l'échéance ou manque de mémoire.
        let failure = |error: EvalError| match error {
            EvalError::Timeout => ViewFailure::Timeout,
            _ => ViewFailure::Memory,
        };
        if options.engine == EntailmentEngine::Backward && options.regime != Entailment::D {
            // Moteur arrière : pas de fermeture, un relevé du graphe dans cet état. Il ne
            // dépend que de l'état lu : rien n'est à reprendre d'un état antérieur, et
            // l'état de travail d'une transaction a le sien, qui n'est pas déposé.
            let held = cache.filter(|_| published).and_then(|cache| cache.get(&closure_key)).filter(|closure| closure.proved);
            let survey = match held {
                Some(survey) => survey,
                None => {
                    let survey = Arc::new(Closure::survey(self.dict, self.state, graphs, options, &mut control).map_err(failure)?);
                    match cache.filter(|_| published) {
                        Some(cache) => Some(cache.insert(closure_key, Arc::clone(&survey))).filter(|kept| kept.proved).unwrap_or(survey),
                        None => survey,
                    }
                }
            };
            let proving = Proving::new(options, deadline, Explicit::new(self.state, graphs).len());
            return Ok(Rc::new(GraphView::bind(survey, self.dict, Some(proving))));
        }
        // Un relevé déposé par le moteur arrière n'est pas une fermeture.
        let closure = match cache.filter(|_| published).and_then(|cache| cache.get(&closure_key)).filter(|closure| !closure.proved) {
            Some(closure) => closure,
            None => {
                // Une fermeture d'un état antérieur est mise à jour plutôt que recalculée.
                let mut updated = None;
                if let (Some(cache), EntailmentEngine::Incremental) = (cache, options.engine) {
                    let earlier = match self.pending {
                        Pending::Nothing => cache.earlier(&closure_key),
                        // La fermeture de l'état publié — ou, à défaut, d'un état antérieur —,
                        // à laquelle s'ajoute ce que la transaction a changé.
                        Pending::Changes(_) => cache
                            .get(&closure_key)
                            .map(|closure| Earlier { closure, changes: Vec::new() })
                            .or_else(|| cache.earlier(&closure_key)),
                        Pending::Unknown => None,
                    };
                    if let Some(Earlier { closure: old, changes }) = earlier {
                        let mut steps: Vec<&[Change]> = changes.iter().map(|commit| &**commit).collect();
                        if let Pending::Changes(own) = self.pending {
                            steps.push(own);
                        }
                        updated =
                            Closure::update(&old, self.dict, self.state, graphs, &steps, options, &mut control).map_err(failure)?;
                        if let Some(budget) = options.budget {
                            match &updated {
                                // Une fermeture reportée telle quelle n'a rien coûté.
                                Some(same) if Arc::ptr_eq(same, &old) => {}
                                Some(_) => {
                                    budget.updated.fetch_add(1, Ordering::Relaxed);
                                }
                                None => {
                                    budget.abandoned.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                        if updated.is_none() && published {
                            // Elle va être recalculée : l'ancienne rend sa mémoire d'abord.
                            cache.forget(&closure_key);
                        }
                    }
                }
                let closure = match updated {
                    Some(updated) => updated,
                    None => {
                        let built = Closure::build(self.dict, self.state, graphs, options, &mut control).map_err(failure)?;
                        if let Some(budget) = options.budget {
                            budget.computed.fetch_add(1, Ordering::Relaxed);
                        }
                        Arc::new(built)
                    }
                };
                // Mutation : la fermeture d'un état de travail est déposée comme celle d'un
                // état publié.
                match cache.filter(|_| published || rusted_inference::mutation::is("sparql:pending-shared")) {
                    Some(cache) => Some(cache.insert(closure_key, Arc::clone(&closure))).filter(|kept| !kept.proved).unwrap_or(closure),
                    None => closure,
                }
            }
        };
        Ok(Rc::new(GraphView::bind(closure, self.dict, None)))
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
        self.view(key).map_or(0, |view| match &view.proving {
            None => view.count_derived(pattern),
            Some(_) => view.estimate_derived(self.dict, self.state, self.graphs(&key), pattern),
        })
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
    /// Moteur arrière : de quoi prouver à la demande, pour cette évaluation, les triplets
    /// déduits que le relevé ne tient pas.
    proving: Option<RefCell<Proving>>,
}

/// Ce qu'une évaluation tient pour prouver à la demande les triplets déduits d'un graphe.
/// Rien n'en est gardé après elle.
struct Proving {
    /// Tables des buts déjà résolus : elles valent pour l'état que lit l'évaluation.
    tables: Tables,
    /// La fermeture entière — les triplets déduits du graphe, amorce comprise —, quand
    /// un motif l'a demandée toute : elle répond alors à tous les suivants.
    whole: Option<Rc<TripleSet>>,
    /// Part du budget prise par les tables, ou par la fermeture.
    charge: Charge,
    /// Une recherche a échoué : l'évaluation échoue, et n'en tente plus.
    failure: Option<ViewFailure>,
    deadline: Option<Instant>,
    budget: Option<Arc<Budget>>,
}

/// Travail, par triplet explicite, au-delà duquel les buts que seule la fermeture
/// généraliserait la font calculer : ce qu'elle coûte à peu près.
const WHOLE_EFFORT_PER_TRIPLE: u64 = 16;
/// Travail en deçà duquel ils ne la font jamais calculer.
const WHOLE_EFFORT_FLOOR: u64 = 1 << 16;
/// Travail accordé à l'estimation, pour le planificateur, du nombre de triplets déduits
/// d'un motif — elle ne coûte que des questions posées au schéma ; c'est aussi le nombre
/// annoncé quand il ne suffit pas.
const ESTIMATE_EFFORT: u64 = 4096;

impl Proving {
    fn new(options: &EntailmentOptions<'_>, deadline: Option<Instant>, explicit: usize) -> Self {
        let whole_after = (explicit as u64).saturating_mul(WHOLE_EFFORT_PER_TRIPLE).max(WHOLE_EFFORT_FLOOR);
        Proving {
            tables: Tables::new().whole_after(whole_after),
            whole: None,
            charge: Charge::new(options.budget),
            failure: None,
            deadline,
            budget: options.budget.cloned(),
        }
    }
}

/// Triplets déduits d'un motif, établis à la demande.
enum Proven {
    /// Par recherche de preuves : hors des triplets explicites, de la base et de l'amorce.
    Answers(Answers),
    /// Par la fermeture entière, amorce comprise : à lire par motif.
    Whole(Rc<TripleSet>),
}

/// La couche des triplets déduits qu'un relevé ne tient pas : chaque lecture d'un motif
/// les établit, par recherche de preuves ou, s'il le faut, par la fermeture entière.
struct Demand<'a> {
    proving: &'a RefCell<Proving>,
    base: &'a Base,
    terms: &'a StoreTerms<'a, 'a>,
    explicit: &'a dyn Source,
    /// Amorce propre au graphe : une couche à part de la vue.
    seed: &'a LayeredSet,
}

impl Demand<'_> {
    /// Triplets déduits du motif ; `None` si la recherche a échoué, et avec elle
    /// l'évaluation ([`Proving::failure`]).
    fn proven(&self, goal: Triple) -> Option<Proven> {
        let mut guard = self.proving.borrow_mut();
        let proving = &mut *guard;
        if proving.failure.is_some() {
            return None;
        }
        let deadline = proving.deadline;
        let overdue = move || deadline.is_some_and(|deadline| Instant::now() > deadline);
        if proving.whole.is_none() {
            let facts: [&dyn Source; 3] = [self.explicit, &self.base.triples, self.seed];
            let prover =
                Prover { proofs: &self.base.proofs, terms: self.terms, facts: &facts, datatypes: &self.base.datatype_terms, count: None };
            let mut emptied = false;
            loop {
                let Proving { tables, charge, .. } = &mut *proving;
                let mut control = |progress: &Progress| {
                    if overdue() {
                        Err(ViewFailure::Timeout)
                    } else if charge.set(progress.bytes as u64) {
                        Ok(())
                    } else {
                        Err(ViewFailure::Memory)
                    }
                };
                match tables.answer(&prover, goal, &mut Limits { control: &mut control, effort: u64::MAX }) {
                    Ok(answers) => {
                        if let Some(budget) = &proving.budget {
                            budget.proved.fetch_add(1, Ordering::Relaxed);
                        }
                        return Some(Proven::Answers(answers));
                    }
                    // Les tables ont rempli le budget : elles sont abandonnées, une fois.
                    Err(Stop::Failed(ViewFailure::Memory)) if !emptied => {
                        emptied = true;
                        tables.clear();
                        charge.set(0);
                    }
                    Err(Stop::Failed(failure)) => {
                        proving.failure = Some(failure);
                        return None;
                    }
                    // Le motif demande toute la fermeture (aucune borne de travail n'est
                    // posée ici : il n'y a pas d'autre arrêt).
                    Err(Stop::Whole | Stop::Effort) => break,
                }
            }
            // Elle est calculée pour l'évaluation, par le calcul avant, et les tables n'ont
            // plus d'emploi.
            proving.tables.clear();
            proving.charge.set(0);
            let mut derived = TripleSet::from_triples(self.seed.iter().collect());
            let maintenance = Maintenance {
                program: &self.base.program,
                terms: self.terms,
                explicit: self.explicit,
                axioms: &self.base.triples,
                ordinary: false,
                removal_effort: u64::MAX,
            };
            let charge = &mut proving.charge;
            let built = maintenance.build(&mut derived, &mut |progress: &Progress| {
                if overdue() {
                    Err(ViewFailure::Timeout)
                } else if charge.set(progress.bytes as u64) {
                    Ok(())
                } else {
                    Err(ViewFailure::Memory)
                }
            });
            if let Err(failure) = built {
                proving.charge.set(0);
                proving.failure = Some(failure);
                return None;
            }
            derived.shrink_to_fit();
            proving.charge.set(derived.bytes() as u64);
            proving.whole = Some(Rc::new(derived));
            if let Some(budget) = &proving.budget {
                budget.escalated.fetch_add(1, Ordering::Relaxed);
            }
        }
        proving.whole.as_ref().map(|whole| Proven::Whole(Rc::clone(whole)))
    }

    /// Nombre approché de triplets déduits du motif, sans les établir : les règles qui
    /// peuvent y répondre sont suivies jusqu'à leur dernière prémisse, que `count`
    /// compte parmi les triplets explicites ([`Tables::estimate`]). Une estimation ne
    /// fait jamais calculer la fermeture, et son échec n'est pas celui de l'évaluation.
    fn estimate(&self, [s, p, o]: Triple, count: &dyn Fn(&Triple) -> usize) -> Result<usize, Stop<()>> {
        let mut guard = self.proving.borrow_mut();
        let proving = &mut *guard;
        if proving.failure.is_some() {
            return Err(Stop::Failed(()));
        }
        if let Some(whole) = &proving.whole {
            return Ok(whole.count(s, p, o));
        }
        let facts: [&dyn Source; 3] = [self.explicit, &self.base.triples, self.seed];
        let prover =
            Prover { proofs: &self.base.proofs, terms: self.terms, facts: &facts, datatypes: &self.base.datatype_terms, count: Some(count) };
        let Proving { tables, charge, deadline, .. } = proving;
        let mut control = |progress: &Progress| {
            if deadline.is_some_and(|deadline| Instant::now() > deadline) || !charge.set(progress.bytes as u64) { Err(()) } else { Ok(()) }
        };
        tables.estimate(&prover, [s, p, o], &mut Limits { control: &mut control, effort: ESTIMATE_EFFORT })
    }
}

impl Source for Demand<'_> {
    fn scan(&self, s: Id, p: Id, o: Id, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        // Rien n'est tenu de `proving` pendant la visite : l'évaluation y lit d'autres motifs.
        match self.proven([s, p, o]) {
            Some(Proven::Answers(answers)) => answers.as_slice().iter().all(|&triple| visit(triple)),
            // L'amorce est une autre couche de la vue : un triplet n'est rendu qu'une fois.
            Some(Proven::Whole(whole)) => whole.scan(s, p, o, &mut |triple| {
                (self.seed.contains(&triple) && !rusted_inference::mutation::is("sparql:whole-with-seed")) || visit(triple)
            }),
            None => false,
        }
    }

    fn contains(&self, triple: &Triple) -> bool {
        match self.proven(*triple) {
            Some(Proven::Answers(answers)) => !answers.is_empty(),
            Some(Proven::Whole(whole)) => whole.contains(triple) && !self.seed.contains(triple),
            None => false,
        }
    }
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
    fn bind(closure: Arc<Closure>, dict: &TermDict<'_>, proving: Option<Proving>) -> GraphView {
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
        GraphView { closure, inbound, outbound, renamed, proving: proving.map(RefCell::new) }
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
        let explicit = Explicit::new(state, graphs);
        let explicit_source: &dyn Source = match &closure.canonical {
            Some(copy) => copy,
            None => &explicit,
        };
        let unhidden = Unhidden { base: &base.triples, hidden: &closure.hidden };
        let terms =
            StoreTerms { dict, string_types: base.string_types, literal_types: None, datatypes: &base.theory.datatypes };
        // Moteur arrière : une troisième couche, celle de ce qui est prouvé à la demande.
        let demand = self.proving.as_ref().map(|proving| Demand {
            proving,
            base,
            terms: &terms,
            explicit: explicit_source,
            seed: &closure.derived,
        });
        let all: [&dyn Source; 3] = [&unhidden, &closure.derived, demand.as_ref().map_or(&closure.derived as &dyn Source, |demand| demand)];
        let layers = &all[..if demand.is_some() { 3 } else { 2 }];
        let view = View { theory: &base.theory, terms: &terms, explicit: explicit_source, derived: layers };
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
            // Un triplet rendu a une IRI ou un nœud anonyme pour sujet, une IRI pour
            // prédicat : sous le moteur arrière, un motif qui l'exclut n'a rien à prouver.
            let improper = |position: Position, kinds: &[u64]| matches!(position, Position::Known(term) if !kinds.contains(&id::kind(term)));
            if demand.is_some()
                && (improper(positions[0], &[id::KIND_IRI, id::KIND_BNODE]) || improper(positions[1], &[id::KIND_IRI]))
                && !rusted_inference::mutation::is("view:generalized-triples")
            {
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
        if let Some(error) = failure {
            return Err(error);
        }
        // Une recherche de preuves qui a échoué a interrompu la lecture.
        match self.proving.as_ref().and_then(|proving| proving.borrow().failure) {
            Some(ViewFailure::Timeout) => Err(EvalError::Timeout),
            Some(ViewFailure::Memory) => Err(EvalError::EntailmentMemory),
            None => Ok(completed),
        }
    }

    /// Nombre approché de triplets déduits correspondant au motif, sous le moteur
    /// arrière : sans fermeture, il n'y a rien à compter.
    ///
    /// Les règles qui peuvent répondre au motif sont suivies jusqu'à leur dernière
    /// prémisse, comptée parmi les triplets explicites au lieu d'être parcourue : cela ne
    /// coûte que les questions posées au schéma, dont les tables serviront à
    /// l'évaluation. S'il y faudrait toute la fermeture, le motif est tenu pour aussi
    /// large que le graphe.
    fn estimate_derived(&self, dict: &TermDict<'_>, state: &State, graphs: &[Id], pattern: Triple) -> usize {
        let positions = pattern.map(|term| self.position(term));
        if positions.contains(&Position::Unknown) {
            return 0;
        }
        let [s, p, o] = positions.map(|position| match position {
            Position::Known(term) => term,
            _ => 0,
        });
        let closure = &*self.closure;
        let base = &*closure.base;
        let stored = closure.derived.count(s, p, o) + base.triples.count(s, p, o);
        let Some(proving) = &self.proving else { return stored };
        let explicit = Explicit::new(state, graphs);
        let terms =
            StoreTerms { dict, string_types: base.string_types, literal_types: None, datatypes: &base.theory.datatypes };
        let demand = Demand { proving, base, terms: &terms, explicit: &explicit, seed: &closure.derived };
        let count = |&[s, p, o]: &Triple| explicit.count(s, p, o);
        match demand.estimate([s, p, o], &count) {
            // Sous une fermeture calculée pour la requête, l'amorce y est comprise.
            Ok(counted) if proving.borrow().whole.is_some() => base.triples.count(s, p, o) + counted,
            Ok(counted) => stored + counted,
            Err(Stop::Whole) => stored + explicit.len(),
            Err(Stop::Effort) => stored + ESTIMATE_EFFORT as usize,
            Err(Stop::Failed(())) => stored,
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

    const PREFIXES: &str = "PREFIX : <http://example.org/>
PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
";

    /// Exécute une mise à jour et rend ce qu'elle a changé.
    fn write(storage: &rusted_storage::Storage, text: &str) -> Vec<Change> {
        let update = crate::parse_update(&format!("{PREFIXES}{text}"), None).expect("mise à jour valide");
        let mut tx = storage.transaction();
        tx.observe(usize::MAX);
        crate::evaluate_update(&update, &mut tx, &crate::UpdateOptions::default()).expect("mise à jour exécutée");
        let _ = tx.state();
        let changes = tx.observed_changes().expect("modifications gardées").to_vec();
        tx.commit().expect("validation");
        changes
    }

    /// Fermeture du graphe par défaut, calculée de zéro pour l'état courant.
    fn built(storage: &rusted_storage::Storage, options: &EntailmentOptions<'_>) -> Result<Closure, EvalError> {
        let snapshot = storage.snapshot();
        let dict = TermDict::new(snapshot.dictionary());
        Closure::build(&dict, snapshot.state(), &[id::NONE], options, &mut || Ok(()))
    }

    /// Fermeture du graphe par défaut pour l'état courant, par mise à jour de `old`.
    fn updated(
        old: &Arc<Closure>,
        storage: &rusted_storage::Storage,
        changes: &[Change],
        options: &EntailmentOptions<'_>,
    ) -> Option<Arc<Closure>> {
        let snapshot = storage.snapshot();
        let dict = TermDict::new(snapshot.dictionary());
        Closure::update(old, &dict, snapshot.state(), &[id::NONE], &[changes], options, &mut || Ok(())).expect("mise à jour")
    }

    fn derived(closure: &Closure) -> Vec<Triple> {
        closure.derived.iter().collect()
    }

    /// Une fermeture mise à jour partage le socle de celle dont elle vient, et la part
    /// du budget qu'il occupe : elle n'est imputée qu'une fois, et rendue avec la
    /// dernière fermeture qui s'en sert. Quand les couches ont assez grossi, elles sont
    /// fondues dans un socle neuf.
    #[test]
    fn updated_closures_share_their_base_and_its_charge() {
        let storage = rusted_storage::Storage::new();
        let data: String = (0..3000).map(|i| format!(":s{i} :p :o{i} . ")).collect();
        write(&storage, &format!("INSERT DATA {{ :p rdfs:domain :C . :C rdfs:subClassOf :D . {data} }}"));
        let budget = Arc::new(Budget::new(u64::MAX));
        let options = EntailmentOptions { regime: Entailment::RhoDf, budget: Some(&budget), ..EntailmentOptions::default() };
        let first = Arc::new(built(&storage, &options).unwrap());
        // Deux triplets déduits par triplet de donnée, et quelques-uns pour le schéma.
        assert!(first.derived.len() > 6000 && first.derived.layers_len() == 0);
        let whole = budget.used();
        assert!(whole >= (first.derived.len() * BYTES_PER_TRIPLE) as u64);
        // La base du régime, que les fermetures partagent, est imputée au même budget.
        let base = whole - first.bytes();
        assert_eq!(base, (first.base.triples.len() * BYTES_PER_TRIPLE) as u64);

        // Un petit ajout : seules les couches sont propres à la nouvelle fermeture.
        let changes = write(&storage, "INSERT DATA { :n :p :m }");
        let second = updated(&first, &storage, &changes, &options).expect("mise à jour possible");
        assert!(second.derived.shares_main_with(&first.derived));
        assert_eq!(second.derived.layers_len(), 2);
        assert_eq!(derived(&second), derived(&built(&storage, &options).unwrap()));
        assert_eq!(second.stats().updates, 1);
        let both = budget.used();
        assert!(both < whole + whole / 100, "{whole} octets, puis {both}");
        // L'ancienne fermeture disparaît : le socle reste imputé, la nouvelle s'en sert.
        drop(first);
        assert!(budget.used() >= (second.derived.main_len() * BYTES_PER_TRIPLE) as u64);
        assert_eq!(second.bytes() + base, budget.used());

        // Un gros ajout : les couches sont fondues, l'ancien socle n'est plus partagé.
        let more: String = (0..3000).map(|i| format!(":t{i} :p :u{i} . ")).collect();
        let changes = write(&storage, &format!("INSERT DATA {{ {more} }}"));
        let third = updated(&second, &storage, &changes, &options).expect("mise à jour possible");
        assert!(!third.derived.shares_main_with(&second.derived));
        assert_eq!(third.derived.layers_len(), 0);
        assert_eq!(derived(&third), derived(&built(&storage, &options).unwrap()));
        assert_eq!(third.stats().updates, 2);
        // Les deux socles coexistent tant que l'ancienne fermeture vit.
        let together = budget.used();
        drop(second);
        let alone = budget.used();
        assert!(together > alone + whole / 2, "{together} octets à deux, {alone} seule");
        assert_eq!(third.bytes() + base, alone);
        drop(third);
        assert_eq!(budget.used(), 0);
    }

    /// Sous un budget que la mise à jour dépasserait, elle renonce sans rien laisser
    /// d'imputé : le calcul complet, qui commence par rendre de la mémoire, décidera.
    #[test]
    fn an_update_over_budget_gives_up() {
        let storage = rusted_storage::Storage::new();
        let data: String = (0..3000).map(|i| format!(":s{i} :p :o{i} . ")).collect();
        write(&storage, &format!("INSERT DATA {{ :p rdfs:domain :C . {data} }}"));
        let roomy = Arc::new(Budget::new(u64::MAX));
        let options = EntailmentOptions { regime: Entailment::RhoDf, budget: Some(&roomy), ..EntailmentOptions::default() };
        let first = Arc::new(built(&storage, &options).unwrap());
        let used = roomy.used();
        // Le budget suffit à la fermeture, pas à un second socle.
        let tight = Arc::new(Budget::new(used + used / 2));
        let tight_options = EntailmentOptions { budget: Some(&tight), ..options };
        let first = {
            drop(first);
            Arc::new(built(&storage, &tight_options).unwrap())
        };
        let small = write(&storage, "INSERT DATA { :n :p :m }");
        let second = updated(&first, &storage, &small, &tight_options).expect("un petit ajout tient dans le budget");
        drop(first);
        let more: String = (0..3000).map(|i| format!(":t{i} :p :u{i} . ")).collect();
        let large = write(&storage, &format!("INSERT DATA {{ {more} }}"));
        let before = tight.used();
        assert!(updated(&second, &storage, &large, &tight_options).is_none());
        assert_eq!(tight.used(), before, "la mise à jour abandonnée laisse de la mémoire imputée");
        drop(second);
        assert_eq!(tight.used(), 0);
    }

    /// Un retrait dont il faudrait vérifier trop de conséquences fait renoncer la mise
    /// à jour ; un retrait de même portée sur un graphe plus petit aboutit.
    #[test]
    fn removals_that_cost_more_than_a_computation_give_up() {
        let options = EntailmentOptions { regime: Entailment::RhoDf, ..EntailmentOptions::default() };
        for (members, expected) in [(400, true), (40_000, false)] {
            let storage = rusted_storage::Storage::new();
            // Chaque membre est dans la classe :D de deux façons : retirer l'une fait
            // chercher, pour chacun, s'il y reste par l'autre.
            let data: String = (0..members).map(|i| format!(":s{i} rdf:type :C ; :p :o . ")).collect();
            write(&storage, &format!("INSERT DATA {{ :C rdfs:subClassOf :D . :p rdfs:domain :D . {data} }}"));
            let first = Arc::new(built(&storage, &options).unwrap());
            let changes = write(&storage, "DELETE DATA { :C rdfs:subClassOf :D }");
            let second = updated(&first, &storage, &changes, &options);
            assert_eq!(second.is_some(), expected, "{members} membres");
            if let Some(second) = second {
                // Chaque membre reste dans :D, par le domaine de :p : rien n'est perdu.
                assert_eq!(derived(&second), derived(&built(&storage, &options).unwrap()));
                assert_eq!(second.derived.len(), first.derived.len());
            }
            // Un retrait qui emporte une trop grande part du graphe n'est pas tenté.
            let changes = write(&storage, "DELETE { ?s :p :o } WHERE { ?s :p :o }");
            assert_eq!(updated(&first, &storage, &changes, &options).is_some(), members <= MAX_REMOVED, "{members} membres");
        }
    }

    // ----- images des fermetures ---------------------------------------------------------

    /// Image d'une fermeture, telle que [`Closure::write`] l'écrit.
    fn image(closure: &Closure) -> Vec<u8> {
        let mut out = Vec::new();
        closure.write(&mut out).expect("écriture en mémoire");
        out
    }

    /// Relit une image entière pour l'état courant du magasin.
    fn read(storage: &rusted_storage::Storage, image: &[u8], options: &EntailmentOptions<'_>) -> Result<Option<Closure>, EvalError> {
        Closure::read(&mut &image[..], image.len() as u64, storage.dictionary(), options, None)
    }

    /// Un graphe qui met en jeu tout ce qu'une fermeture tient en propre : des triplets
    /// déduits, un `rdf:_n` et ses axiomes, un triplet de la base énoncé explicitement.
    const SAMPLE: &str = "INSERT DATA { :C rdfs:subClassOf :D . :p rdfs:domain :C ; rdfs:range :E . :q rdfs:subPropertyOf :p .
        :a rdf:type :C . :b :q :c . :s rdf:_1 :o ; :r \"texte\" . rdf:type rdf:type rdf:Property }";

    /// L'image d'une fermeture connue, octet pour octet — hors la version du logiciel et
    /// l'empreinte de la théorie, que d'autres essais couvrent.
    ///
    /// Si cet essai échoue, ce que le moteur déduit du graphe d'essai, ou la façon dont
    /// l'image l'écrit, a changé. Si c'était voulu, reprendre les valeurs attendues — et
    /// augmenter `IMAGE_FORMAT` si c'est la forme de l'image qui change ; sinon, c'est
    /// une régression. Les fichiers écrits avant le changement ne sont pas en cause :
    /// `rusted-store` écarte ceux d'une autre construction du logiciel. (L'essai ne voit
    /// pas tout : un changement sans effet sur ce graphe lui échappe.)
    #[test]
    fn the_image_of_a_known_closure_is_pinned() {
        // Régime, nombre de triplets déduits, CRC-32 de l'image hors les deux champs écartés.
        let pinned: [(Entailment, usize, u32); 3] =
            [(Entailment::Rdf, 8, 4_197_607_184), (Entailment::Rdfs, 42, 3_148_226_374), (Entailment::RhoDf, 13, 2_281_707_859)];
        let mut found = Vec::new();
        for (regime, _, _) in pinned {
            let storage = rusted_storage::Storage::new();
            write(&storage, SAMPLE);
            let options = EntailmentOptions { regime, ..EntailmentOptions::default() };
            let closure = built(&storage, &options).unwrap();
            let bytes = image(&closure);
            // Format ; version du logiciel (longueur, texte) ; régime ; empreinte ; le reste.
            let version = 8..16 + SOFTWARE.len();
            assert_eq!(&bytes[16..version.end], SOFTWARE.as_bytes());
            let fingerprint = version.end + 8..version.end + 16;
            assert_eq!(bytes[fingerprint.clone()], closure.base.fingerprint.to_le_bytes());
            let kept = [&bytes[..version.start], &bytes[version.end..fingerprint.start], &bytes[fingerprint.end..]].concat();
            found.push((regime, closure.derived.len(), rusted_storage::persist::crc32(&kept)));
        }
        assert_eq!(IMAGE_FORMAT, 1, "format changé : les valeurs attendues ci-dessous sont à reprendre");
        assert_eq!(
            found, pinned,
            "l'image d'une fermeture connue a changé : si c'est voulu, reprendre ces valeurs, et augmenter IMAGE_FORMAT si sa forme change"
        );
    }

    /// Une fermeture relue de son image est celle qui a été écrite : mêmes triplets
    /// déduits, même état propre, mêmes mesures — et elle se met à jour comme elle.
    #[test]
    fn a_closure_is_read_back_as_it_was_written() {
        for regime in [Entailment::Rdf, Entailment::Rdfs, Entailment::RhoDf] {
            let storage = rusted_storage::Storage::new();
            write(&storage, SAMPLE);
            let budget = Arc::new(Budget::new(u64::MAX));
            let options = EntailmentOptions { regime, budget: Some(&budget), ..EntailmentOptions::default() };
            let first = Arc::new(built(&storage, &options).unwrap());
            // Une mise à jour d'abord : la fermeture écrite a des couches au-dessus de son socle.
            let changes = write(&storage, "INSERT DATA { :d rdf:type :C . :s rdf:_2 :o } ; DELETE DATA { :b :q :c }");
            let written = updated(&first, &storage, &changes, &options).expect("mise à jour possible");
            drop(first);
            assert!(written.is_storable());
            assert_eq!(derived(&written), derived(&built(&storage, &options).unwrap()), "{regime}");
            if regime == Entailment::Rdfs {
                assert!(written.derived.layers_len() > 0 && !written.hidden.is_empty() && written.membership.len() == 2);
            }
            let used = budget.used();

            let bytes = image(&written);
            let read_back = read(&storage, &bytes, &options).unwrap().expect("image relue");
            assert_eq!(derived(&read_back), derived(&written), "{regime}");
            assert_eq!((&read_back.hidden, &read_back.membership), (&written.hidden, &written.membership), "{regime}");
            assert_eq!((read_back.contradiction(), read_back.effort), (None, written.effort), "{regime}");
            let (stats, expected) = (read_back.stats(), written.stats());
            assert_eq!((stats.derived, stats.base, stats.updates), (expected.derived, expected.base, expected.updates), "{regime}");
            assert!(stats.reloaded && !expected.reloaded);
            // Relue, elle n'a plus de couches : elle occupe 72 octets par triplet déduit,
            // imputés au budget, et rendus avec elle.
            assert_eq!(read_back.derived.layers_len(), 0);
            let own = own_bytes(&read_back.hidden, &read_back.membership);
            assert_eq!(read_back.bytes(), (read_back.derived.len() * BYTES_PER_TRIPLE) as u64 + own, "{regime}");
            // (La base, sans dépôt pour la partager, est imputée une seconde fois.)
            let base = (read_back.base.triples.len() * BYTES_PER_TRIPLE) as u64;
            assert_eq!(budget.used(), used + read_back.bytes() + base, "{regime}");
            // Écrite à nouveau, elle donne la même image.
            assert_eq!(image(&read_back), bytes, "{regime}");

            // Les deux se mettent à jour de la même façon.
            let changes = write(&storage, "INSERT DATA { :e :q :f . :D rdfs:subClassOf :F } ; DELETE DATA { :a rdf:type :C . :s rdf:_1 :o }");
            let read_back = Arc::new(read_back);
            let (from_read, from_written) = (updated(&read_back, &storage, &changes, &options), updated(&written, &storage, &changes, &options));
            let (from_read, from_written) = (from_read.expect("mise à jour possible"), from_written.expect("mise à jour possible"));
            let expected = built(&storage, &options).unwrap();
            assert_eq!(derived(&from_read), derived(&expected), "{regime}");
            assert_eq!(derived(&from_written), derived(&expected), "{regime}");
            assert_eq!((&from_read.hidden, &from_read.membership), (&expected.hidden, &expected.membership), "{regime}");
            assert_eq!(from_read.stats().updates, from_written.stats().updates);
            assert!(!from_read.stats().reloaded);
            drop((read_back, from_read, from_written, written, expected));
            assert_eq!(budget.used(), 0, "{regime}");
        }
    }

    /// La fermeture d'un graphe incohérent garde, d'une image à l'autre, la contradiction
    /// qui la décrit ; celles du régime D, propres à une requête, ne s'écrivent pas.
    #[test]
    fn an_image_keeps_the_contradiction() {
        let storage = rusted_storage::Storage::new();
        write(&storage, "INSERT DATA { :r rdfs:range rdf:langString . :d :r \"texte\" }");
        let options = EntailmentOptions { regime: Entailment::Rdfs, ..EntailmentOptions::default() };
        let inconsistent = built(&storage, &options).unwrap();
        let message = inconsistent.contradiction().expect("graphe incohérent").to_owned();
        let read_back = read(&storage, &image(&inconsistent), &options).unwrap().expect("image relue");
        assert_eq!(read_back.contradiction(), Some(message.as_str()));
        assert_eq!(derived(&read_back), derived(&inconsistent));

        let d = EntailmentOptions { regime: Entailment::D, ..EntailmentOptions::default() };
        let closure = built(&storage, &d).unwrap();
        assert!(!closure.is_storable());
        assert!(closure.write(&mut Vec::new()).is_err());
    }

    /// Une image tronquée, altérée dans sa structure ou destinée à un autre régime n'est
    /// pas relue — et ne fait rien réserver au-delà de sa propre taille.
    #[test]
    fn a_damaged_image_is_not_read() {
        let storage = rusted_storage::Storage::new();
        write(&storage, SAMPLE);
        let options = EntailmentOptions { regime: Entailment::Rdfs, ..EntailmentOptions::default() };
        let closure = built(&storage, &options).unwrap();
        let bytes = image(&closure);
        assert!(read(&storage, &bytes, &options).unwrap().is_some());
        let unreadable = |bytes: &[u8], reason: &str| assert!(read(&storage, bytes, &options).unwrap().is_none(), "{reason}");
        // Tronquée, à n'importe quelle longueur.
        for length in 0..bytes.len() {
            unreadable(&bytes[..length], &format!("image tronquée à {length} octets"));
        }
        // Suivie d'octets en trop.
        unreadable(&[&bytes[..], &[0u8; 24]].concat(), "octets en trop");
        // Un autre régime.
        for regime in [Entailment::Rdf, Entailment::RhoDf, Entailment::D] {
            let other = EntailmentOptions { regime, ..EntailmentOptions::default() };
            assert!(read(&storage, &bytes, &other).unwrap().is_none(), "{regime}");
        }
        // Un autre format, une autre version du logiciel.
        let mut other = bytes.clone();
        other[0] ^= 2;
        unreadable(&other, "format inconnu");
        let mut other = bytes.clone();
        other[16] ^= 1;
        unreadable(&other, "autre version du logiciel");
        // Les triplets déduits sont les derniers de l'image, 24 octets chacun, triés :
        // deux triplets échangés, un triplet répété, un terme nul.
        let count = closure.derived.len();
        let at = |rank: usize| bytes.len() - 24 * (count - rank);
        let mut swapped = bytes.clone();
        swapped.copy_within(at(1)..at(2), at(0));
        swapped[at(1)..at(2)].copy_from_slice(&bytes[at(0)..at(1)]);
        unreadable(&swapped, "triplets dans le désordre");
        let mut repeated = bytes.clone();
        repeated.copy_within(at(0)..at(1), at(1));
        unreadable(&repeated, "triplet répété");
        let mut null = bytes.clone();
        null[at(count - 1) + 16..].fill(0);
        unreadable(&null, "terme nul");
        // Un décompte démesuré : rien n'est réservé pour lui.
        let mut huge = bytes.clone();
        let counter = at(0) - 8;
        assert_eq!(u64::from_le_bytes(huge[counter..counter + 8].try_into().unwrap()), count as u64);
        huge[counter..counter + 8].copy_from_slice(&(u64::MAX / 32).to_le_bytes());
        unreadable(&huge, "décompte démesuré");
        huge[counter..counter + 8].copy_from_slice(&(count as u64 + 1).to_le_bytes());
        unreadable(&huge, "décompte trop grand d'une unité");
    }

    /// Une image ne vaut que sous la théorie qui l'a produite : si une IRI du vocabulaire
    /// entre au dictionnaire, la base du régime change d'identifiants, et l'image n'est
    /// plus relue.
    #[test]
    fn an_image_is_bound_to_its_theory() {
        let storage = rusted_storage::Storage::new();
        write(&storage, "INSERT DATA { :p rdfs:domain :C . :a :p :b }");
        let options = EntailmentOptions { regime: Entailment::RhoDf, ..EntailmentOptions::default() };
        let bytes = image(&built(&storage, &options).unwrap());
        // Une écriture qui n'emploie aucun mot nouveau du vocabulaire : l'image vaut toujours.
        write(&storage, "INSERT DATA { :q rdfs:domain :D }");
        assert!(read(&storage, &bytes, &options).unwrap().is_some());
        // rdfs:subPropertyOf, que la théorie nommait elle-même, entre au dictionnaire — dans
        // un autre graphe, peu importe.
        write(&storage, "INSERT DATA { GRAPH :g { :q rdfs:subPropertyOf :p } }");
        assert!(read(&storage, &bytes, &options).unwrap().is_none());
        // Une image écrite depuis se relit.
        let bytes = image(&built(&storage, &options).unwrap());
        assert!(read(&storage, &bytes, &options).unwrap().is_some());
    }

    /// La relecture est imputée au budget avant de rien réserver, et se plie à l'échéance.
    #[test]
    fn reading_an_image_is_charged_and_bounded() {
        let storage = rusted_storage::Storage::new();
        let data: String = (0..3000).map(|i| format!(":s{i} :p :o{i} . ")).collect();
        write(&storage, &format!("INSERT DATA {{ :p rdfs:domain :C . {data} }}"));
        let roomy = Arc::new(Budget::new(u64::MAX));
        let options = EntailmentOptions { regime: Entailment::RhoDf, budget: Some(&roomy), ..EntailmentOptions::default() };
        let closure = built(&storage, &options).unwrap();
        let (bytes, needed) = (image(&closure), closure.bytes());
        assert_eq!(needed, (closure.derived.len() * BYTES_PER_TRIPLE) as u64);
        drop(closure);
        assert_eq!(roomy.used(), 0);
        // Il manque un octet au budget : rien n'est relu, rien ne reste imputé. (La base
        // du régime, quelques triplets, est imputée sans pouvoir être refusée.)
        let base = {
            let closure = read(&storage, &bytes, &options).unwrap().expect("image relue");
            roomy.used() - closure.bytes()
        };
        let tight = Arc::new(Budget::new(base + needed - 1));
        let tight_options = EntailmentOptions { budget: Some(&tight), ..options };
        assert!(matches!(read(&storage, &bytes, &tight_options), Err(EvalError::EntailmentMemory)));
        assert_eq!(tight.used(), 0);
        let enough = Arc::new(Budget::new(base + needed));
        let enough_options = EntailmentOptions { budget: Some(&enough), ..options };
        let closure = read(&storage, &bytes, &enough_options).unwrap().expect("image relue");
        assert_eq!(enough.used(), base + needed);
        drop(closure);
        assert_eq!(enough.used(), 0);
        // Une échéance passée.
        let late = Instant::now() - std::time::Duration::from_millis(1);
        let outcome = Closure::read(&mut &bytes[..], bytes.len() as u64, storage.dictionary(), &options, Some(late));
        assert!(matches!(outcome, Err(EvalError::Timeout)));
        assert_eq!(roomy.used(), 0);
    }

    /// Une fermeture relue est portée à l'état courant par ce que le magasin a changé
    /// depuis son écriture ; celle qui ne peut pas l'être est à recalculer.
    #[test]
    fn a_read_closure_resumes_from_the_changes_since() {
        let storage = rusted_storage::Storage::new();
        write(&storage, SAMPLE);
        let budget = Arc::new(Budget::new(u64::MAX));
        let options = EntailmentOptions { regime: Entailment::Rdfs, budget: Some(&budget), ..EntailmentOptions::default() };
        let bytes = image(&built(&storage, &options).unwrap());
        let resume = |changes: &[&[Change]]| {
            let snapshot = storage.snapshot();
            let closure = read(&storage, &bytes, &options).unwrap().expect("image relue");
            closure.resume(Instant::now(), snapshot.dictionary(), snapshot.state(), &[id::NONE], changes, &options, None).unwrap()
        };
        // Rien n'a changé : elle vaut telle quelle.
        let same = resume(&[]).expect("fermeture reprise");
        assert_eq!(derived(&same), derived(&built(&storage, &options).unwrap()));
        assert!(same.stats().reloaded && same.stats().updates == 0);
        assert_eq!(budget.activity().reloaded, 1);
        // Deux transactions depuis : elle les rattrape.
        let first = write(&storage, "INSERT DATA { :d rdf:type :C }");
        let second = write(&storage, "DELETE DATA { :a rdf:type :C } ; INSERT DATA { :D rdfs:subClassOf :F }");
        let caught_up = resume(&[&first, &second]).expect("fermeture reprise");
        assert_eq!(derived(&caught_up), derived(&built(&storage, &options).unwrap()));
        assert!(caught_up.stats().reloaded && caught_up.stats().updates == 1);
        let activity = budget.activity();
        assert_eq!((activity.reloaded, activity.updated, activity.abandoned, activity.computed), (2, 1, 0, 0));
        // Le graphe vidé d'un bloc : aucune mise à jour ne sait suivre.
        let cleared = write(&storage, "CLEAR DEFAULT");
        assert!(resume(&[&first, &second, &cleared]).is_none());
        let activity = budget.activity();
        assert_eq!((activity.reloaded, activity.updated, activity.abandoned), (2, 1, 1));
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
