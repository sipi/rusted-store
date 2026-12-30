//! Chaînage arrière : établir à la demande les faits qui répondent à un motif, sans
//! calculer la fermeture.
//!
//! Le point fixe ([`crate::engine`], [`crate::maintain`]) part des faits et en tire tout
//! ce qui s'en déduit. Ce module part de la question : pour un **but** — un motif de
//! triplet, positions libres comprises —, il cherche les règles dont la tête peut y
//! répondre, puis les faits qui satisfont leurs prémisses ; une prémisse est à son tour
//! un but. Les règles sont les mêmes données ([`crate::rule`]), et les prémisses sont
//! appariées par le même code ([`crate::maintain`]) : seul change le sens du parcours.
//!
//! # Tables
//!
//! Les règles sont récursives (la transitivité des sous-classes, par exemple) : une
//! recherche naïve tournerait en rond. Chaque but rencontré reçoit donc une **table**,
//! qui tient ses réponses — les faits que les règles concluent et qui lui correspondent.
//! Une prémisse lit les faits acquis (triplets explicites, axiomes), puis la table de
//! son but ; un but déjà en cours d'examen n'est pas repris, sa table est lue telle
//! qu'elle est.
//!
//! Une table lue trop tôt est incomplète. Chaque table retient donc qui l'a lue, et
//! quand elle gagne une réponse, ses lectrices sont à **réévaluer**. La recherche
//! s'arrête quand plus aucune table n'est à réévaluer : chacune a alors été évaluée
//! après le dernier changement de celles qu'elle lit. C'est un point fixe, celui du
//! calcul avant restreint aux buts rencontrés :
//!
//! * **rien de trop** — une réponse n'entre dans une table qu'établie par une règle à
//!   partir de faits acquis et de réponses déjà entrées : elle a une preuve fondée ;
//! * **rien ne manque** — par récurrence sur la hauteur de la preuve d'un fait : la
//!   dernière évaluation de la table d'un but a parcouru chaque règle dont la tête lui
//!   correspond, prémisse après prémisse ; chaque prémisse y a lu la table de son but,
//!   qui contenait déjà, par hypothèse de récurrence, le fait de moindre hauteur qui
//!   la satisfait. L'évaluation a donc conclu le fait, qui s'y trouvait ou y est entré ;
//! * **cela finit** — les règles ne créent pas de termes : les buts sont en nombre
//!   fini, leurs réponses aussi, et une table ne fait que grandir.
//!
//! Une recherche menée à son terme rend ses tables **complètes** : elles servent telles
//! quelles aux buts suivants, tant que les faits ne changent pas. Une recherche
//! interrompue abandonne les siennes.
//!
//! # Ce qui évite de tout calculer
//!
//! * **Les faits d'abord.** Un but sans position libre qui est un fait acquis n'a pas
//!   de table. Une règle dont la tête est entièrement fixée par le but s'arrête à sa
//!   première preuve, et n'est pas examinée si sa conclusion est connue.
//! * **Prémisses bornées aux faits acquis.** Les règles « où … apparaît dans l'objet »
//!   commencent par une prémisse `x a y` que tout fait satisfait ; la poser comme but
//!   demanderait toute la fermeture. Or un littéral ou un terme-triplet n'entre dans un
//!   graphe RDF que par l'objet d'un triplet, et les règles ne créent pas de termes :
//!   celui qui apparaît dans l'objet d'un fait déduit apparaît déjà dans l'objet d'un
//!   fait acquis. Quand la règle ne retient de cette prémisse qu'un tel terme, elle est
//!   établie parmi les seuls faits acquis ([`Proofs::new`] le reconnaît à la forme de
//!   la règle, quelle que soit la table).
//! * **Du fait à la relation.** Prouver un à un mille faits `x rdf:type C` coûte plus
//!   que d'établir une fois la table de `? rdf:type C`. Quand le travail dépensé sur
//!   les buts d'une même forme atteint un seuil, le but général est tenté, avec pour
//!   budget le double de ce travail ; s'il n'aboutit pas, le seuil quadruple. Le total
//!   ne dépasse ainsi jamais un petit multiple du moins cher des deux chemins.
//!
//! # Quand il faut toute la fermeture
//!
//! Certains buts la demandent — le but sans position liée, bien sûr, mais aussi, sous
//! RDFS, « toutes les ressources » ou « toutes les propriétés », qui tiennent à tout
//! triplet. La recherche le constate au moment où elle devrait ouvrir la table du but
//! entièrement libre, et s'arrête ([`Stop::Whole`]) : à l'appelant de calculer la
//! fermeture, par le calcul avant, qui le fait bien mieux.

use crate::engine::Progress;
use crate::maintain::{Bindings, Facts, Narrowed, Search, TripleHasher, instantiate, unify};
use crate::rule::{Atom, MAX_VARIABLES, Pattern, Premise, Rule};
use crate::{Source, Term, Terms, Triple};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::ops::Range;
use std::rc::Rc;

/// Une façon de conclure : un motif de tête d'une règle, et le corps qui l'établit.
#[derive(Clone, Debug)]
struct Way {
    /// Nom de la règle dont elle vient.
    name: &'static str,
    head: Pattern,
    body: Vec<Premise>,
    /// Un bit par prémisse.
    all: u8,
    /// Prémisses établies parmi les seuls faits acquis.
    acquired: u8,
    /// Prémisses dont la recherche parmi les objets termes-triplets s'y borne.
    acquired_triple_terms: u8,
    /// Variables que des prémisses « type de données » lient à un type reconnu.
    datatypes: Vec<u8>,
    /// Vrai si la règle range un littéral dans les types que sa valeur lui donne : sa
    /// conclusion se lit sur le terme lui-même.
    intrinsic: bool,
}

/// Règles préparées pour la recherche de preuves.
#[derive(Clone, Debug, Default)]
pub struct Proofs {
    ways: Vec<Way>,
}

/// Vrai si la variable figure dans le motif.
fn in_pattern(pattern: &Pattern, variable: u8) -> bool {
    pattern.atoms().contains(&Atom::Var(variable))
}

impl Proofs {
    /// Prépare les règles. Elles doivent être valides ([`Rule::validate`]) et compter au
    /// plus huit prémisses.
    ///
    /// Les façons de conclure sont rangées de la plus courte à la plus longue : devant
    /// un but que plusieurs règles établissent, la moins chère est essayée d'abord.
    pub fn new(rules: &[Rule]) -> Self {
        let mut ways = Vec::new();
        for rule in rules {
            debug_assert!(rule.validate().is_ok(), "règle invalide : {}", rule.name);
            assert!(rule.body.len() <= 8, "règle {} : trop de prémisses", rule.name);
            for head in &rule.head {
                let (acquired, acquired_triple_terms) = Self::acquired(head, &rule.body);
                let datatypes = rule
                    .body
                    .iter()
                    .filter_map(|premise| match *premise {
                        Premise::Datatype { datatype, .. } => Some(datatype),
                        _ => None,
                    })
                    .collect();
                let intrinsic = rule.body.iter().any(|premise| {
                    matches!(*premise, Premise::Datatype { literal, datatype }
                        if head.s == Atom::Var(literal) && head.o == Atom::Var(datatype))
                });
                ways.push(Way {
                    name: rule.name,
                    head: *head,
                    body: rule.body.clone(),
                    all: ((1u16 << rule.body.len()) - 1) as u8,
                    acquired,
                    acquired_triple_terms,
                    datatypes,
                    intrinsic,
                });
            }
        }
        let triples = |way: &Way| way.body.iter().filter(|premise| matches!(premise, Premise::Triple(_))).count();
        ways.sort_by_key(|way| (triples(way), way.body.len()));
        Proofs { ways }
    }

    /// Prémisses qu'il suffit d'établir parmi les faits acquis : en entier, ou pour leur
    /// seule recherche parmi les objets termes-triplets.
    ///
    /// Sont concernées les prémisses `x a y` dont la règle ne retient que ce qui
    /// **apparaît dans** `y` : `x`, `a` et `y` ne servent nulle part ailleurs. Tout
    /// terme-triplet de l'objet d'un fait déduit figure dans l'objet d'un fait acquis ;
    /// chercher ce qui apparaît dans un objet terme-triplet n'a donc rien à apprendre
    /// des faits déduits. Si de plus chaque terme retenu est tenu d'être un littéral ou
    /// un terme-triplet — une prémisse « type de données » ou « terme-triplet » porte
    /// sur lui —, c'est toute la prémisse qui n'a rien à en apprendre.
    fn acquired(head: &Pattern, body: &[Premise]) -> (u8, u8) {
        let (mut whole, mut triple_terms) = (0u8, 0u8);
        if crate::mutation::is("backward:nothing-acquired") {
            return (0, 0);
        }
        for (index, premise) in body.iter().enumerate() {
            let Premise::Triple(Pattern { s: Atom::Var(s), p: Atom::Var(p), o: Atom::Var(o) }) = *premise else { continue };
            if s == p || p == o || s == o {
                continue;
            }
            // Ce que la règle fait des trois variables, hors de cette prémisse.
            let mut elsewhere = [in_pattern(head, s), in_pattern(head, p), in_pattern(head, o)];
            let mut retained: Vec<u8> = Vec::new();
            for (other, premise) in body.iter().enumerate() {
                if other == index {
                    continue;
                }
                let mut uses = |variable: u8| {
                    for (slot, mine) in [s, p, o].into_iter().enumerate() {
                        elsewhere[slot] |= variable == mine;
                    }
                };
                match *premise {
                    Premise::Triple(pattern) => {
                        for atom in pattern.atoms() {
                            if let Atom::Var(variable) = atom {
                                uses(variable);
                            }
                        }
                    }
                    Premise::TripleTerm { term, s, p, o } => [term, s, p, o].into_iter().for_each(&mut uses),
                    Premise::Appears { within, term } if within == o => {
                        uses(term);
                        retained.push(term);
                    }
                    Premise::Appears { within, term } => [within, term].into_iter().for_each(&mut uses),
                    Premise::Datatype { literal, datatype } => [literal, datatype].into_iter().for_each(&mut uses),
                    Premise::Iri(variable) => uses(variable),
                }
            }
            if elsewhere.contains(&true) || retained.is_empty() {
                continue;
            }
            let confined = |term: u8| {
                body.iter().any(|premise| {
                    matches!(*premise, Premise::Datatype { literal, .. } if literal == term)
                        || matches!(*premise, Premise::TripleTerm { term: inspected, .. } if inspected == term)
                })
            };
            if retained.iter().all(|&term| confined(term)) || crate::mutation::is("backward:everything-acquired") {
                whole |= 1 << index;
            } else {
                triple_terms |= 1 << index;
            }
        }
        (whole, triple_terms)
    }

    /// Règles dont une prémisse n'est établie que parmi les faits acquis, par leur nom :
    /// celles où c'est la prémisse entière, puis celles où ce n'est que sa recherche
    /// parmi les objets termes-triplets.
    pub fn acquired_premises(&self) -> (Vec<&'static str>, Vec<&'static str>) {
        let named = |pick: fn(&Way) -> u8| -> Vec<&'static str> {
            let mut names: Vec<&'static str> = self.ways.iter().filter(|way| pick(way) != 0).map(|way| way.name).collect();
            names.sort_unstable();
            names.dedup();
            names
        };
        (named(|way| way.acquired), named(|way| way.acquired_triple_terms))
    }

    /// Nombre de façons de conclure.
    pub fn len(&self) -> usize {
        self.ways.len()
    }

    /// Vrai s'il n'y a aucune règle.
    pub fn is_empty(&self) -> bool {
        self.ways.is_empty()
    }
}

/// Ce dont une recherche a besoin : les règles, les termes, les faits acquis.
pub struct Prover<'a> {
    pub proofs: &'a Proofs,
    pub terms: &'a dyn Terms,
    /// Faits acquis sans preuve, en couches : triplets explicites, axiomes, amorce.
    /// Elles peuvent se recouvrir. Un littéral ou un terme-triplet n'y figure que dans
    /// l'objet d'un triplet, comme dans tout graphe RDF.
    pub facts: &'a [&'a dyn Source],
    /// Termes des types de données reconnus : les seuls qu'une prémisse « type de
    /// données » puisse donner ([`Terms::datatypes`]).
    pub datatypes: &'a [Term],
    /// Nombre de faits acquis qui correspondent à un motif (un composant nul est libre),
    /// à peu de chose près : sert aux estimations ([`Tables::estimate`]). Sans elle, elles
    /// ne comptent rien.
    pub count: Option<&'a dyn Fn(&Triple) -> usize>,
}

impl Prover<'_> {
    fn is_fact(&self, triple: &Triple) -> bool {
        self.facts.iter().any(|layer| layer.contains(triple))
    }
}

/// Bornes d'une recherche.
pub struct Limits<'c, E> {
    /// Appelée régulièrement ; une erreur interrompt la recherche et est rendue telle
    /// quelle ([`Stop::Failed`]). `bytes` y est la mémoire des tables.
    pub control: &'c mut dyn FnMut(&Progress) -> Result<(), E>,
    /// Travail permis, en triplets visités et en buts posés ; au-delà la recherche
    /// renonce ([`Stop::Effort`]). `u64::MAX` : sans borne.
    pub effort: u64,
}

/// Raison pour laquelle une recherche n'a pas abouti. Ses tables sont abandonnées ;
/// celles des recherches précédentes restent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stop<E> {
    /// Le but demande toute la fermeture : elle est à calculer par le calcul avant.
    Whole,
    /// Le travail permis est épuisé.
    Effort,
    /// Le contrôle a interrompu la recherche.
    Failed(E),
}

/// Quand passer de la preuve d'un fait à la table de toute une relation.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Generalise {
    /// Quand le travail dépensé sur les buts d'une même forme le justifie.
    #[default]
    Adaptive,
    /// Jamais : chaque but est prouvé pour lui-même.
    Never,
    /// Dès le premier but.
    Always,
}

/// Réponses d'un but : les faits que les règles concluent et qui lui correspondent,
/// hors des faits acquis, triés, chacun une fois.
#[derive(Clone, Debug)]
pub struct Answers {
    rows: Rc<Vec<Triple>>,
    range: Range<usize>,
}

impl Answers {
    pub fn as_slice(&self) -> &[Triple] {
        &self.rows[self.range.clone()]
    }

    pub fn len(&self) -> usize {
        self.range.len()
    }

    pub fn is_empty(&self) -> bool {
        self.range.is_empty()
    }
}

/// Mesures d'un ensemble de tables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TableStats {
    /// Buts résolus par une recherche.
    pub solved: u64,
    /// Buts servis par une table déjà complète — la leur, ou celle d'un but plus général.
    pub served: u64,
    /// Tables de relations entières établies à la place de preuves fait par fait.
    pub generalised: u64,
    /// Tentatives de ce genre abandonnées, leur budget épuisé.
    pub abandoned: u64,
    /// Tables ouvertes, abandonnées comprises.
    pub opened: u64,
    /// Évaluations de tables.
    pub evaluations: u64,
    /// Triplets visités par l'appariement des prémisses.
    pub visited: u64,
}

/// Table d'un but.
#[derive(Debug)]
struct Table {
    goal: Triple,
    /// Table ordinaire, table établie sans les règles qui lisent le type d'un littéral
    /// sur le littéral lui-même ([`Tables::answer_bare`]), ou estimation
    /// ([`Tables::estimate`]).
    kind: Kind,
    /// Estimation : ce que chaque façon de conclure compte.
    counts: Vec<usize>,
    /// Réponses : dans l'ordre de leur arrivée pendant la recherche, triées ensuite.
    answers: Rc<Vec<Triple>>,
    /// Les mêmes, pour écarter les répétitions, au-delà de quelques réponses.
    seen: Option<Facts>,
    /// Façons de conclure à réévaluer (un bit chacune) : une table que la règle a lue a
    /// changé depuis.
    dirty: u64,
    /// Sur la pile des tables à examiner.
    stacked: bool,
    /// Qui a lu cette table : une table, et celle de ses façons de conclure qui lisait.
    readers: Vec<(u32, u8)>,
    /// Vrai si la table, une fois complète, a servi à un autre but.
    reused: bool,
}

/// Nombre de réponses à partir duquel une table tient un ensemble pour les reconnaître.
const SMALL_TABLE: usize = 16;
/// Octets d'une table vide, à peu de chose près : la table, sa place dans l'index, le
/// bloc de ses réponses.
const TABLE_BYTES: usize = 256;
/// Octets d'une réponse : sa place dans la table, et dans l'ensemble qui la double.
const ANSWER_BYTES: usize = 24 + crate::maintain::FACT_BYTES;
/// Travail compté pour l'évaluation d'une table, en plus des triplets qu'elle visite.
const EVALUATION_WORK: u64 = 8;
/// Nombre de conclusions entre deux appels au contrôle.
const CONTROL_PERIOD: u64 = 2048;
/// Travail dépensé sur les buts d'une forme avant la première tentative de but général.
const FIRST_GENERALISATION: u64 = 4096;
/// Nombre de tables au-delà duquel, avant un nouveau but, celles qui n'ont servi qu'une
/// fois sont abandonnées.
const MAX_TABLES: usize = 1 << 11;
/// Nombre de réponses à partir duquel une table est gardée même sans avoir resservi :
/// elle a coûté à établir.
const KEPT_ANSWERS: usize = 64;

impl Table {
    fn new(goal: Triple, kind: Kind) -> Self {
        Table {
            goal,
            kind,
            counts: Vec::new(),
            answers: Rc::new(Vec::new()),
            seen: None,
            dirty: u64::MAX,
            stacked: true,
            readers: Vec::new(),
            reused: false,
        }
    }

    fn is_ground(&self) -> bool {
        self.goal.iter().all(|&term| term != 0)
    }

    fn has(&self, fact: &Triple) -> bool {
        match &self.seen {
            Some(seen) => seen.contains(fact),
            None => self.answers.contains(fact),
        }
    }

    /// Ajoute une réponse ; faux si elle y était.
    fn insert(&mut self, fact: Triple) -> bool {
        match &mut self.seen {
            Some(seen) => {
                if !seen.insert(fact) {
                    return false;
                }
            }
            None => {
                if self.answers.contains(&fact) {
                    return false;
                }
                if self.answers.len() >= SMALL_TABLE {
                    let mut seen: Facts = self.answers.iter().copied().collect();
                    seen.insert(fact);
                    self.seen = Some(seen);
                }
            }
        }
        Rc::make_mut(&mut self.answers).push(fact);
        true
    }
}

/// Ce qu'une table établit de son but.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    /// Ses réponses.
    Answers,
    /// Ses réponses, sans les règles intrinsèques.
    Bare,
    /// Leur nombre, à peu près.
    Count,
}

type Key = (Triple, Kind);

/// Forme de buts : travail dépensé à les prouver un à un, et seuil de la prochaine
/// tentative de but général.
#[derive(Clone, Copy, Debug)]
struct Shape {
    spent: u64,
    due: u64,
}

#[derive(Debug, Default)]
struct Inner {
    tables: Vec<Table>,
    index: HashMap<Key, u32, BuildHasherDefault<TripleHasher>>,
    /// Tables à examiner ; le sommet d'abord.
    stack: Vec<u32>,
    /// Rang de la première table de la recherche en cours : celles qui précèdent sont
    /// complètes.
    start: usize,
    /// Table en cours d'évaluation, et celle de ses façons de conclure qui l'est.
    current: u32,
    way: u8,
    /// La recherche doit s'arrêter : elle demande toute la fermeture.
    whole: bool,
    /// Table sans règles intrinsèques en cours d'évaluation, quand la règle examinée
    /// peut la lire à la place de la table ordinaire du même but ([`Tables::answer_bare`]).
    own: Option<u32>,
    /// Buts posés par des prémisses.
    requests: u64,
    /// Réponses tenues par toutes les tables.
    answers: usize,
    opened: u64,
    evaluations: u64,
    /// Dernier intervalle d'objets demandé aux faits acquis, et s'ils en ont.
    objects: Option<((Term, Term), bool)>,
}

impl Inner {
    fn open(&mut self, goal: Triple, kind: Kind) -> u32 {
        let id = self.tables.len() as u32;
        self.tables.push(Table::new(goal, kind));
        self.index.insert((goal, kind), id);
        self.stack.push(id);
        self.opened += 1;
        id
    }

    /// Abandonne les tables de rang `from` et au-delà : les dernières ouvertes.
    fn discard(&mut self, from: usize) {
        for table in self.tables.drain(from..) {
            self.index.remove(&(table.goal, table.kind));
            self.answers -= table.answers.len();
        }
        self.stack.retain(|&id| (id as usize) < from);
        for table in &mut self.tables[self.start.min(from)..] {
            table.readers.retain(|&(reader, _)| (reader as usize) < from);
        }
    }

    fn bytes(&self) -> usize {
        self.tables.len() * TABLE_BYTES + self.answers * ANSWER_BYTES
    }
}

/// Ce qu'une prémisse lit de la table de son but.
enum Lookup {
    /// Rien : le but est un fait acquis.
    Nothing,
    /// Toute la table, telle qu'elle est et telle qu'elle devient.
    Table(u32),
    /// Une tranche d'une table complète.
    Rows(u32, Range<usize>),
}

/// Nombre de façons de conclure suivies une à une ; au-delà, elles partagent un bit.
const WAY_BITS: usize = 64;

/// Bit d'une façon de conclure parmi celles qu'une table doit réévaluer.
fn way_bit(rank: usize) -> u64 {
    1 << rank.min(WAY_BITS - 1)
}

/// Lignes d'une table triée dont le sujet est `subject`.
fn subject_range(rows: &[Triple], subject: Term) -> Range<usize> {
    let low = rows.partition_point(|row| row[0] < subject);
    let high = low + rows[low..].partition_point(|row| row[0] == subject);
    low..high
}

/// La couche des faits prouvés à la demande, vue de l'appariement des prémisses : lire
/// un motif, c'est poser un but.
struct Proved<'a> {
    inner: &'a RefCell<Inner>,
    prover: &'a Prover<'a>,
}

impl Proved<'_> {
    /// Pose un but pour la table en cours d'évaluation. `None` : la recherche s'arrête.
    fn request(&self, goal: Triple) -> Option<Lookup> {
        let mut inner = self.inner.borrow_mut();
        if inner.whole {
            return None;
        }
        inner.requests += 1;
        if goal == [0; 3] {
            // Tous les faits : la fermeture entière.
            if crate::mutation::is("backward:whole-ignored") {
                return Some(Lookup::Nothing);
            }
            inner.whole = true;
            return None;
        }
        let ground = goal.iter().all(|&term| term != 0);
        if ground && self.prover.is_fact(&goal) {
            return Some(Lookup::Nothing);
        }
        let current = (inner.current, inner.way);
        let start = inner.start;
        if let Some(own) = inner.own.filter(|&own| inner.tables[own as usize].goal == goal) {
            let readers = &mut inner.tables[own as usize].readers;
            if !readers.contains(&current) {
                readers.push(current);
            }
            return Some(Lookup::Table(own));
        }
        if let Some(&id) = inner.index.get(&(goal, Kind::Answers)) {
            let table = &mut inner.tables[id as usize];
            if id as usize >= start {
                if !table.readers.contains(&current) {
                    table.readers.push(current);
                }
            } else {
                table.reused = true;
            }
            return Some(Lookup::Table(id));
        }
        // La table complète d'un but plus général — le même, sujet libre — répond aussi.
        if goal[0] != 0 {
            if let Some(&id) = inner.index.get(&([0, goal[1], goal[2]], Kind::Answers)).filter(|&&id| (id as usize) < start) {
                inner.tables[id as usize].reused = true;
                let rows = &inner.tables[id as usize].answers;
                let range = if crate::mutation::is("backward:general-not-filtered") { 0..rows.len() } else { subject_range(rows, goal[0]) };
                return Some(Lookup::Rows(id, range));
            }
        }
        let id = inner.open(goal, Kind::Answers);
        inner.tables[id as usize].readers.push(current);
        Some(Lookup::Table(id))
    }

    /// Vrai si une couche de faits acquis a un triplet dont l'objet est dans l'intervalle.
    fn facts_have_objects(&self, low: Term, high: Term) -> bool {
        if let Some((known, found)) = self.inner.borrow().objects {
            if known == (low, high) {
                return found;
            }
        }
        let found = self.prover.facts.iter().any(|layer| !layer.scan_objects(low, high, &mut |_| false));
        self.inner.borrow_mut().objects = Some(((low, high), found));
        found
    }
}

impl Source for Proved<'_> {
    fn scan(&self, s: Term, p: Term, o: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        let (id, mut next, end) = match self.request([s, p, o]) {
            None => return false,
            Some(Lookup::Nothing) => return true,
            Some(Lookup::Table(id)) => (id as usize, 0, usize::MAX),
            Some(Lookup::Rows(id, range)) => (id as usize, range.start, range.end),
        };
        // La table peut grandir pendant qu'elle est lue — par la table en cours, si elle
        // se lit elle-même — et d'autres s'ouvrir : rien n'est emprunté d'une réponse à
        // la suivante.
        loop {
            let row = {
                let inner = self.inner.borrow();
                let answers = &inner.tables[id].answers;
                if next >= end.min(answers.len()) {
                    return true;
                }
                answers[next]
            };
            next += 1;
            if !visit(row) {
                return false;
            }
        }
    }

    fn contains(&self, triple: &Triple) -> bool {
        !self.scan(triple[0], triple[1], triple[2], &mut |_| false)
    }

    fn scan_objects(&self, low: Term, high: Term, _visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        // Un terme de l'objet d'un fait déduit figure dans l'objet d'un fait acquis : si
        // aucun fait acquis n'a d'objet dans l'intervalle, aucun fait déduit non plus.
        if !self.facts_have_objects(low, high) {
            return true;
        }
        // Sinon ce sont tous les faits déduits qu'il faudrait passer en revue.
        self.inner.borrow_mut().whole = true;
        false
    }
}

/// Tables de buts, pour un état des faits acquis.
///
/// Elles valent tant que ces faits ne changent pas : à qui les tient de les abandonner
/// ([`Tables::clear`]) quand ils changent.
#[derive(Debug)]
pub struct Tables {
    inner: RefCell<Inner>,
    visited: Cell<u64>,
    shapes: HashMap<Triple, Shape, BuildHasherDefault<TripleHasher>>,
    generalise: Generalise,
    /// Travail dépensé sur les buts que seule la fermeture entière généraliserait.
    loose: u64,
    /// Travail à partir duquel ces buts font demander toute la fermeture.
    whole_after: u64,
    stats: TableStats,
}

impl Default for Tables {
    fn default() -> Self {
        Self::new()
    }
}

/// Lie les variables de la tête aux positions liées du but ; faux si la tête ne peut
/// pas lui correspondre.
fn bind_head(head: &Pattern, goal: &Triple, bindings: &mut Bindings) -> bool {
    head.atoms().into_iter().zip(*goal).all(|(atom, value)| {
        value == 0
            || match atom {
                Atom::Const(term) => term == value,
                Atom::Var(variable) => unify(bindings, variable, value),
            }
    })
}

impl Tables {
    pub fn new() -> Self {
        Tables {
            inner: RefCell::new(Inner::default()),
            visited: Cell::new(0),
            shapes: HashMap::default(),
            generalise: Generalise::default(),
            loose: 0,
            whole_after: u64::MAX,
            stats: TableStats::default(),
        }
    }

    /// Fixe quand un but est généralisé en la table de toute une relation.
    pub fn generalising(mut self, generalise: Generalise) -> Self {
        self.generalise = generalise;
        self
    }

    /// Fixe le travail à partir duquel les buts que seule la fermeture entière
    /// généraliserait — ceux dont le prédicat est libre : tout ce qu'on sait d'un sujet,
    /// par exemple ; ceux dont la relation la demande : tous les types d'un sujet — la
    /// font demander ([`Stop::Whole`]) : au-delà de ce qu'elle coûterait, mieux vaut la
    /// calculer.
    pub fn whole_after(mut self, effort: u64) -> Self {
        self.whole_after = effort;
        self
    }

    /// Abandonne toutes les tables : les faits acquis ont changé, ou la mémoire manque.
    pub fn clear(&mut self) {
        let inner = self.inner.get_mut();
        inner.tables.clear();
        inner.index.clear();
        inner.stack.clear();
        inner.start = 0;
        inner.answers = 0;
        inner.objects = None;
        inner.whole = false;
        self.shapes.clear();
    }

    /// Abandonne les tables qui n'ont servi qu'au but pour lequel elles ont été ouvertes
    /// — les preuves fait par fait en laissent une poignée chacune — et garde celles qui
    /// ont resservi, ou qui ont coûté : le schéma, les relations entières.
    fn sweep(&mut self) {
        let inner = self.inner.get_mut();
        let tables = std::mem::take(&mut inner.tables);
        inner.index.clear();
        inner.answers = 0;
        for mut table in tables {
            if table.reused || table.answers.len() >= KEPT_ANSWERS {
                table.reused = false;
                inner.index.insert((table.goal, table.kind), inner.tables.len() as u32);
                inner.answers += table.answers.len();
                inner.tables.push(table);
            }
        }
        inner.start = inner.tables.len();
        // Si presque tout est resté, le tri n'a rien rendu : tout est abandonné.
        if inner.tables.len() > MAX_TABLES / 2 {
            self.clear();
        }
    }

    /// Mémoire occupée par les tables, en octets, à peu de chose près.
    pub fn bytes(&self) -> usize {
        self.inner.borrow().bytes()
    }

    /// Nombre de tables tenues.
    pub fn len(&self) -> usize {
        self.inner.borrow().tables.len()
    }

    /// Vrai si aucune table n'est tenue.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Mesures depuis la création.
    pub fn stats(&self) -> TableStats {
        let inner = self.inner.borrow();
        TableStats { opened: inner.opened, evaluations: inner.evaluations, visited: self.visited.get(), ..self.stats }
    }

    /// Travail fait : triplets visités, buts posés, et de quoi compter l'évaluation
    /// d'une table, qui coûte même quand elle ne visite rien.
    fn work(&self) -> u64 {
        let inner = self.inner.borrow();
        self.visited.get() + inner.requests + EVALUATION_WORK * inner.evaluations
    }

    /// Réponses de la table complète de rang `id`.
    fn rows(&self, id: u32) -> Answers {
        let rows = Rc::clone(&self.inner.borrow().tables[id as usize].answers);
        let range = 0..rows.len();
        Answers { rows, range }
    }

    /// Réponses du but : tous les faits qui lui correspondent et que les règles
    /// concluent, hors des faits acquis.
    ///
    /// Un composant nul est libre. Le but entièrement libre n'a pas de réponse ici :
    /// il demande toute la fermeture ([`Stop::Whole`]).
    pub fn answer<E>(&mut self, prover: &Prover<'_>, goal: Triple, limits: &mut Limits<'_, E>) -> Result<Answers, Stop<E>> {
        if goal == [0; 3] {
            return Err(Stop::Whole);
        }
        if goal.iter().all(|&term| term != 0) && prover.is_fact(&goal) {
            // Un fait acquis n'est conclu par aucune règle qui compte : rien à chercher.
            self.stats.served += 1;
            return Ok(Answers { rows: Rc::new(Vec::new()), range: 0..0 });
        }
        if self.len() > MAX_TABLES {
            self.sweep();
        }
        let complete = |tables: &Tables, key: Triple| {
            let mut inner = tables.inner.borrow_mut();
            let id = inner.index.get(&(key, Kind::Answers)).copied()?;
            inner.tables[id as usize].reused = true;
            Some(id)
        };
        if let Some(id) = complete(self, goal) {
            self.stats.served += 1;
            return Ok(self.rows(id));
        }
        // Le même but, sujet libre : la relation entière.
        let general = (goal[0] != 0 && (goal[1] != 0 || goal[2] != 0)).then_some([0, goal[1], goal[2]]);
        let of_subject = |tables: &Tables, id: u32| {
            let mut answers = tables.rows(id);
            if !crate::mutation::is("backward:general-not-filtered") {
                answers.range = subject_range(&answers.rows, goal[0]);
            }
            answers
        };
        if let Some(general) = general {
            if let Some(id) = complete(self, general) {
                self.stats.served += 1;
                return Ok(of_subject(self, id));
            }
            let shape = *self.shapes.entry(general).or_insert(Shape { spent: 0, due: FIRST_GENERALISATION });
            let attempt = match self.generalise {
                Generalise::Never => None,
                Generalise::Always => (shape.due != u64::MAX).then_some(u64::MAX),
                Generalise::Adaptive => (shape.spent >= shape.due).then_some(shape.spent.saturating_mul(2)),
            };
            if let Some(effort) = attempt {
                let mut bounded = Limits { control: &mut *limits.control, effort: effort.min(limits.effort) };
                match self.solve(prover, general, Kind::Answers, &mut bounded) {
                    Ok(id) => {
                        self.stats.generalised += 1;
                        return Ok(of_subject(self, id));
                    }
                    // Le budget de la tentative est épuisé : la prochaine attendra que le
                    // travail fait but par but ait quadruplé. Les tentatives manquées
                    // coûtent ainsi, à elles toutes, moins que la dernière.
                    Err(Stop::Effort) if effort < limits.effort => {
                        self.stats.abandoned += 1;
                        if let Some(shape) = self.shapes.get_mut(&general) {
                            shape.due = shape.spent.saturating_mul(4).max(FIRST_GENERALISATION);
                        }
                    }
                    // La relation entière demande toute la fermeture ; ce but-ci, peut-être pas.
                    Err(Stop::Whole) => {
                        if let Some(shape) = self.shapes.get_mut(&general) {
                            shape.due = u64::MAX;
                        }
                    }
                    Err(stop) => return Err(stop),
                }
            }
        }
        // Buts qu'aucune table plus générale ne servira jamais, sinon la fermeture entière :
        // ceux dont le prédicat est libre, et ceux dont la relation la demande.
        let loose = goal[1] == 0 || general.and_then(|general| self.shapes.get(&general)).is_some_and(|shape| shape.due == u64::MAX);
        if loose && self.loose >= self.whole_after {
            return Err(Stop::Whole);
        }
        let before = self.work();
        let solved = self.solve(prover, goal, Kind::Answers, limits);
        let spent = self.work() - before + 1;
        if let Some(shape) = general.and_then(|general| self.shapes.get_mut(&general)) {
            shape.spent += spent;
        }
        if loose {
            self.loose += spent;
        }
        Ok(self.rows(solved?))
    }

    /// Réponses d'un but dont seul le sujet est libre, **au moins** celles qu'aucune
    /// règle intrinsèque ne conclut — une règle qui range un littéral dans les types que
    /// sa valeur lui donne, ce qui se lit sur le littéral ([`Terms::datatypes`]).
    ///
    /// Sert au contrôle de cohérence, qui cherche les termes rangés dans un type reconnu
    /// sans en avoir la valeur : énumérer les autres demanderait de parcourir tous les
    /// littéraux du graphe.
    ///
    /// La table est évaluée sans les règles intrinsèques, et une prémisse qui pose ce
    /// même but la lit, elle, au lieu de la table ordinaire — quand la règle garde le
    /// sujet. *Rien ne manque de ce qui est promis* : soit un fait du but qu'aucune
    /// règle intrinsèque ne conclut, et la dernière règle de sa preuve. Ses prémisses
    /// lisent des tables ordinaires, complètes, sauf celle qui pose ce même but en
    /// gardant le sujet ; mais un fait du but est fixé par son sujet : cette prémisse
    /// est la conclusion elle-même, de moindre hauteur, déjà dans la table par récurrence.
    pub fn answer_bare<E>(&mut self, prover: &Prover<'_>, goal: Triple, limits: &mut Limits<'_, E>) -> Result<Answers, Stop<E>> {
        debug_assert!(goal[0] == 0 && goal[1] != 0 && goal[2] != 0, "but dont seul le sujet est libre");
        if goal == [0; 3] {
            return Err(Stop::Whole);
        }
        let known = self.inner.borrow().index.get(&(goal, Kind::Bare)).copied();
        let id = match known {
            Some(id) => id,
            None => self.solve(prover, goal, Kind::Bare, limits)?,
        };
        Ok(self.rows(id))
    }

    /// Nombre approché de réponses du but, sans les établir : de quoi ordonner des
    /// jointures.
    ///
    /// Chaque règle qui peut répondre est suivie jusqu'à sa dernière prémisse-triplet :
    /// les premières sont établies pour de bon — ce sont, dans l'ordre où elles sont
    /// évaluées, les questions posées au schéma, et leurs tables resteront —, la
    /// dernière est **comptée** parmi les faits acquis ([`Prover::count`]) au lieu d'être
    /// parcourue. Le coût est celui du schéma, non celui des données.
    ///
    /// Le nombre rendu compte des preuves, non des faits : un fait conclu par deux
    /// règles, ou déjà acquis, y figure à chaque fois ; ce qui ne se déduit que de faits
    /// eux-mêmes déduits n'y figure pas. Si la table du but existe, c'est son nombre de
    /// réponses, exact.
    pub fn estimate<E>(&mut self, prover: &Prover<'_>, goal: Triple, limits: &mut Limits<'_, E>) -> Result<usize, Stop<E>> {
        if goal == [0; 3] {
            return Err(Stop::Whole);
        }
        let known = |tables: &Tables, kind: Kind| tables.inner.borrow().index.get(&(goal, kind)).copied();
        if let Some(id) = known(self, Kind::Answers) {
            return Ok(self.inner.borrow().tables[id as usize].answers.len());
        }
        let id = match known(self, Kind::Count) {
            Some(id) => id,
            None => self.solve(prover, goal, Kind::Count, limits)?,
        };
        Ok(self.inner.borrow().tables[id as usize].counts.iter().fold(0usize, |sum, &count| sum.saturating_add(count)))
    }

    /// Vrai si les règles concluent le triplet. Un fait acquis n'a pas à être conclu :
    /// à l'appelant de consulter d'abord les faits.
    pub fn proves<E>(&mut self, prover: &Prover<'_>, triple: Triple, limits: &mut Limits<'_, E>) -> Result<bool, Stop<E>> {
        debug_assert!(triple.iter().all(|&term| term != 0), "triplet incomplet");
        if prover.is_fact(&triple) {
            return Ok(false);
        }
        let answers = self.answer(prover, triple, limits)?;
        Ok(answers.as_slice().binary_search(&triple).is_ok())
    }

    /// Mène la recherche d'un but qui n'a pas de table. À son terme, les tables qu'elle
    /// a ouvertes sont complètes ; interrompue, elle les abandonne.
    fn solve<E>(&mut self, prover: &Prover<'_>, goal: Triple, kind: Kind, limits: &mut Limits<'_, E>) -> Result<u32, Stop<E>> {
        let start = {
            let inner = self.inner.get_mut();
            debug_assert!(inner.stack.is_empty() && inner.start == inner.tables.len());
            inner.whole = false;
            inner.tables.len()
        };
        let root = self.inner.get_mut().open(goal, kind);
        let outcome = self.run(prover, root, limits);
        let inner = self.inner.get_mut();
        inner.stack.clear();
        if let (Err(stop), false) = (&outcome, crate::mutation::is("backward:interrupted-kept")) {
            let _ = stop;
            inner.discard(start);
            return outcome.map(|()| root);
        }
        for table in &mut inner.tables[start..] {
            Rc::make_mut(&mut table.answers).sort_unstable();
            table.seen = None;
            table.readers = Vec::new();
            table.dirty = 0;
            table.stacked = false;
        }
        inner.start = inner.tables.len();
        self.stats.solved += 1;
        outcome.map(|()| root)
    }

    /// Examine les tables à réévaluer jusqu'à ce qu'il n'en reste aucune.
    fn run<E>(&self, prover: &Prover<'_>, root: u32, limits: &mut Limits<'_, E>) -> Result<(), Stop<E>> {
        let allowed = self.work().saturating_add(limits.effort);
        loop {
            let next = {
                let mut inner = self.inner.borrow_mut();
                loop {
                    let Some(&id) = inner.stack.last() else { break None };
                    let table = &mut inner.tables[id as usize];
                    if table.dirty != 0 {
                        break Some(id);
                    }
                    table.stacked = false;
                    inner.stack.pop();
                }
            };
            let Some(id) = next else { return Ok(()) };
            let mark = self.inner.borrow().tables.len();
            let changed = self.evaluate(prover, id, allowed, limits)?;
            let mut inner = self.inner.borrow_mut();
            let table = &inner.tables[id as usize];
            if table.is_ground() && !table.answers.is_empty() {
                // Le but est prouvé : sa table est complète, et les buts que cette
                // évaluation venait de poser, qu'elle seule connaît, ne servent à rien.
                inner.discard(mark);
                if id == root {
                    inner.discard(root as usize + 1);
                    return Ok(());
                }
            }
            if changed && !crate::mutation::is("backward:single-pass") {
                let readers = inner.tables[id as usize].readers.clone();
                for (reader, way) in readers {
                    let table = &mut inner.tables[reader as usize];
                    // Une table sans position libre qui a sa réponse n'en aura pas d'autre.
                    if table.is_ground() && !table.answers.is_empty() {
                        continue;
                    }
                    // Seule la règle qui lisait est à réévaluer.
                    table.dirty |= way_bit(way as usize);
                    if !table.stacked {
                        table.stacked = true;
                        inner.stack.push(reader);
                    }
                }
            }
            let progress = Progress { round: 0, derived: inner.answers, bytes: inner.bytes() };
            drop(inner);
            (limits.control)(&progress).map_err(Stop::Failed)?;
            if self.work() > allowed {
                return Err(Stop::Effort);
            }
        }
    }

    /// Évalue une estimation : chaque façon de conclure est suivie jusqu'à sa dernière
    /// prémisse-triplet, qui est comptée parmi les faits acquis au lieu d'être parcourue.
    fn count<E>(&self, prover: &Prover<'_>, id: u32, goal: Triple, dirty: u64) -> Result<bool, Stop<E>> {
        if dirty & way_bit(WAY_BITS - 1) != 0 {
            // La case partagée est recomptée en entier.
            if let Some(shared) = self.inner.borrow_mut().tables[id as usize].counts.get_mut(WAY_BITS - 1) {
                *shared = 0;
            }
        }
        let proved = Proved { inner: &self.inner, prover };
        let mut layers: Vec<&dyn Source> = prover.facts.to_vec();
        layers.push(&proved);
        for (rank, way) in prover.proofs.ways.iter().enumerate() {
            if dirty & way_bit(rank) == 0 {
                continue;
            }
            let mut bindings: Bindings = [0; MAX_VARIABLES];
            if !bind_head(&way.head, &goal, &mut bindings) {
                continue;
            }
            let datatype = |variable: &u8| bindings[*variable as usize];
            if way.datatypes.iter().any(|variable| datatype(variable) != 0 && !prover.datatypes.contains(&datatype(variable))) {
                continue;
            }
            let fixed = instantiate(&way.head, &bindings).iter().all(|&term| term != 0);
            {
                let mut inner = self.inner.borrow_mut();
                inner.way = rank.min(WAY_BITS - 1) as u8;
                inner.own = None;
            }
            let total = Cell::new(0usize);
            let counter = |pattern: &Triple| total.set(total.get().saturating_add(prover.count.map_or(0, |count| count(pattern))));
            let search = Search {
                terms: prover.terms,
                layers: &layers,
                excluded: None,
                visited: &self.visited,
                memo: None,
                narrowed: Narrowed { layers: prover.facts.len(), premises: way.acquired, triple_terms: way.acquired_triple_terms, goal: Some(goal) },
                counted: Some(&counter),
            };
            search.solve(&way.body, way.all, &mut bindings, &mut |_| {
                total.set(total.get().saturating_add(1));
                true
            });
            let mut inner = self.inner.borrow_mut();
            if inner.whole {
                return Err(Stop::Whole);
            }
            // Une règle dont le but fixe la tête ne conclut qu'un fait. Les règles au-delà
            // de celles qui sont suivies une à une partagent la dernière case.
            let slot = rank.min(WAY_BITS - 1);
            let counted = if fixed { total.get().min(1) } else { total.get() };
            let counts = &mut inner.tables[id as usize].counts;
            counts[slot] = if slot == WAY_BITS - 1 { counts[slot].saturating_add(counted) } else { counted };
        }
        Ok(false)
    }

    /// Évalue une table : chaque façon de conclure dont la tête correspond à son but,
    /// les prémisses lisant les faits acquis et les tables. Rend vrai si la table a
    /// gagné une réponse.
    fn evaluate<E>(&self, prover: &Prover<'_>, id: u32, allowed: u64, limits: &mut Limits<'_, E>) -> Result<bool, Stop<E>> {
        let (goal, kind, dirty) = {
            let mut inner = self.inner.borrow_mut();
            inner.current = id;
            inner.own = None;
            inner.evaluations += 1;
            let table = &mut inner.tables[id as usize];
            if table.kind == Kind::Count && table.counts.is_empty() {
                table.counts = vec![0; prover.proofs.ways.len().min(WAY_BITS)];
            }
            (table.goal, table.kind, std::mem::take(&mut table.dirty))
        };
        let bare = kind == Kind::Bare;
        if kind == Kind::Count {
            return self.count(prover, id, goal, dirty);
        }
        let proved = Proved { inner: &self.inner, prover };
        let mut layers: Vec<&dyn Source> = prover.facts.to_vec();
        layers.push(&proved);
        let ground = goal.iter().all(|&term| term != 0);
        let (mut changed, mut concluded) = (false, 0u64);
        let mut failure: Option<Stop<E>> = None;
        // À la première évaluation, les règles dont le but fixe toute la tête — une
        // preuve leur suffit — sont d'abord essayées parmi les seuls faits acquis : celle
        // qui aboutit ainsi épargne les buts que les autres auraient posés pour rien.
        let first = dirty == u64::MAX;
        for acquired_only in [true, false] {
            if acquired_only && (!first || crate::mutation::is("backward:forward-order")) {
                continue;
            }
            for (rank, way) in prover.proofs.ways.iter().enumerate() {
                // Seules les règles dont une lecture a changé sont réévaluées ; la
                // première fois, toutes.
                if dirty & way_bit(rank) == 0 {
                    continue;
                }
                let mut bindings: Bindings = [0; MAX_VARIABLES];
                if !bind_head(&way.head, &goal, &mut bindings) || (bare && way.intrinsic) {
                    continue;
                }
                // Une prémisse « type de données » ne donne que des types reconnus.
                let datatype = |variable: &u8| bindings[*variable as usize];
                if way.datatypes.iter().any(|variable| datatype(variable) != 0 && !prover.datatypes.contains(&datatype(variable))) {
                    continue;
                }
                // Tête entièrement fixée par le but : une preuve suffit, et il n'en faut
                // aucune si la conclusion est connue. Un but sans position libre n'a de
                // table que s'il n'est pas un fait acquis.
                let head = instantiate(&way.head, &bindings);
                let fixed = head.iter().all(|&term| term != 0);
                if acquired_only && !fixed {
                    continue;
                }
                if fixed && (self.inner.borrow().tables[id as usize].has(&head) || (!ground && prover.is_fact(&head))) {
                    continue;
                }
                {
                    let mut inner = self.inner.borrow_mut();
                    inner.way = rank.min(WAY_BITS - 1) as u8;
                    inner.own = None;
                    if bare {
                        // Une prémisse qui pose le but même de cette table la lit, elle,
                        // pourvu que la règle garde le sujet : le fait lu est alors sa
                        // propre conclusion.
                        let may_match = |atom: Atom, value: Term| matches!(atom, Atom::Var(_)) || atom == Atom::Const(value);
                        let keeps_subject = way.body.iter().all(|premise| match premise {
                            Premise::Triple(pattern) => !(may_match(pattern.p, goal[1]) && may_match(pattern.o, goal[2])) || pattern.s == way.head.s,
                            _ => true,
                        });
                        inner.own = (keeps_subject && !crate::mutation::is("backward:bare-reads-ordinary")).then_some(id);
                    }
                }
                let search = Search {
                    terms: prover.terms,
                    layers: if acquired_only { &layers[..prover.facts.len()] } else { &layers },
                    excluded: None,
                    visited: &self.visited,
                    memo: None,
                    narrowed: Narrowed {
                        layers: prover.facts.len(),
                        premises: way.acquired,
                        triple_terms: way.acquired_triple_terms,
                        goal: (!crate::mutation::is("backward:forward-order")).then_some(goal),
                    },
                    counted: None,
                };
                search.solve(&way.body, way.all, &mut bindings, &mut |bindings| {
                    let fact = instantiate(&way.head, bindings);
                    // Une conclusion revient souvent — par plusieurs preuves, puis à
                    // chaque réévaluation : la table d'abord, les faits acquis ensuite.
                    let known = self.inner.borrow().tables[id as usize].has(&fact);
                    if !known && (crate::mutation::is("backward:facts-concluded") || fixed && ground || !prover.is_fact(&fact)) {
                        let mut inner = self.inner.borrow_mut();
                        if inner.tables[id as usize].insert(fact) {
                            inner.answers += 1;
                            changed = true;
                        }
                    }
                    concluded += 1;
                    if concluded % CONTROL_PERIOD == 0 {
                        let progress = {
                            let inner = self.inner.borrow();
                            Progress { round: 0, derived: inner.answers, bytes: inner.bytes() }
                        };
                        if let Err(error) = (limits.control)(&progress) {
                            failure = Some(Stop::Failed(error));
                        } else if self.work() > allowed {
                            failure = Some(Stop::Effort);
                        }
                    }
                    failure.is_none() && !fixed
                });
                if let Some(stop) = failure.take() {
                    return Err(stop);
                }
                if self.inner.borrow().whole {
                    return Err(Stop::Whole);
                }
                if ground && changed {
                    return Ok(true);
                }
            }
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datatype::Recognized;
    use crate::entail::GraphClosure;
    use crate::graph::Entry;
    use crate::index::TripleSet;
    use crate::regime::Regime;
    use crate::testing::turtle;
    use crate::vocab::container_membership_index;

    /// Une fermeture de référence, et de quoi chercher des preuves sur le même graphe.
    struct Case {
        closure: GraphClosure,
        acquired: TripleSet,
        proofs: Proofs,
        datatypes: Vec<Term>,
    }

    impl Case {
        fn new(graph: &str, regime: Regime) -> Self {
            let closure = GraphClosure::new(&turtle(graph), regime, &Recognized::none());
            let mut seed = closure.theory.seed.clone();
            for index in 0..closure.table.len() {
                let term = index as Term + 1;
                if let Entry::Iri(iri) = closure.table.entry(term) {
                    if container_membership_index(iri).is_some() {
                        seed.extend(closure.theory.membership_axioms(term));
                    }
                }
            }
            let proofs = Proofs::new(&closure.theory.rules);
            let datatypes = closure.theory.datatypes.iter().map(|&(_, term)| term).collect();
            Case { acquired: TripleSet::from_triples(seed), proofs, datatypes, closure }
        }

        fn term(&self, text: &str) -> Term {
            if text == "?" {
                return 0;
            }
            let triple = turtle(&format!("ex:sujet ex:predicat {text} ."));
            self.closure.table.find(&triple[0].object).unwrap_or_else(|| panic!("terme absent : {text}"))
        }

        fn goal(&self, s: &str, p: &str, o: &str) -> Triple {
            [self.term(s), self.term(p), self.term(o)]
        }

        /// Réponses de la recherche de preuves, ou `None` s'il faut toute la fermeture.
        fn answer(&self, tables: &mut Tables, goal: Triple) -> Option<Vec<Triple>> {
            let facts: [&dyn Source; 2] = [&self.closure.explicit, &self.acquired];
            let prover = Prover { proofs: &self.proofs, terms: &self.closure.table, facts: &facts, datatypes: &self.datatypes, count: None };
            let mut control = |_: &Progress| Ok::<(), ()>(());
            match tables.answer(&prover, goal, &mut Limits { control: &mut control, effort: u64::MAX }) {
                Ok(answers) => Some(answers.as_slice().to_vec()),
                Err(Stop::Whole) => None,
                Err(stop) => panic!("recherche interrompue : {stop:?}"),
            }
        }

        /// Ce que la fermeture de référence contient pour ce but, hors des faits acquis.
        fn expected(&self, [s, p, o]: Triple) -> Vec<Triple> {
            let mut found = Vec::new();
            self.closure.derived.scan(s, p, o, &mut |triple| {
                if !self.acquired.contains(&triple) {
                    found.push(triple);
                }
                true
            });
            found.sort_unstable();
            found
        }
    }

    const UNIVERSITY: &str = "ex:Etudiant rdfs:subClassOf ex:Personne . ex:Doctorant rdfs:subClassOf ex:Etudiant .
        ex:suit rdfs:domain ex:Etudiant ; rdfs:range ex:Cours . ex:encadre rdfs:subPropertyOf ex:connait .
        ex:ada a ex:Doctorant . ex:bob ex:suit ex:algebre . ex:eve ex:encadre ex:ada .";

    #[test]
    fn selective_goals_are_proved_without_the_closure() {
        let case = Case::new(UNIVERSITY, Regime::Rdfs);
        let mut tables = Tables::new();
        for (s, p, o) in [
            ("?", "rdf:type", "ex:Personne"),
            ("ex:ada", "rdf:type", "ex:Personne"),
            ("ex:bob", "rdf:type", "?"),
            ("?", "ex:connait", "?"),
            ("ex:eve", "?", "ex:ada"),
            ("ex:eve", "?", "?"),
            ("?", "rdfs:subClassOf", "ex:Personne"),
            ("ex:algebre", "rdf:type", "ex:Cours"),
        ] {
            let goal = case.goal(s, p, o);
            let answers = case.answer(&mut tables, goal);
            assert_eq!(answers, Some(case.expected(goal)), "{s} {p} {o}");
        }
        let people = case.answer(&mut tables, case.goal("?", "rdf:type", "ex:Personne")).expect("réponses");
        assert_eq!(people.len(), 2, "ada par sa classe, bob par le domaine de ce qu'il suit");
    }

    #[test]
    fn goals_that_span_everything_ask_for_the_closure() {
        let case = Case::new(UNIVERSITY, Regime::Rdfs);
        let mut tables = Tables::new();
        for (s, p, o) in [("?", "?", "?"), ("?", "rdf:type", "rdfs:Resource"), ("?", "rdf:type", "rdf:Property"), ("?", "rdf:type", "?")] {
            assert_eq!(case.answer(&mut tables, case.goal(s, p, o)), None, "{s} {p} {o}");
        }
        // Une recherche qui s'arrête ainsi ne laisse aucune table.
        assert!(tables.is_empty());
        // Sous ρdf, « tous les types » ne tient qu'aux triplets de typage et au schéma.
        let case = Case::new(UNIVERSITY, Regime::RhoDf);
        let goal = case.goal("?", "rdf:type", "?");
        assert_eq!(case.answer(&mut Tables::new(), goal), Some(case.expected(goal)));
    }

    #[test]
    fn recursive_rules_reach_their_fixpoint() {
        // Une chaîne de classes refermée sur elle-même, et une chaîne de propriétés.
        let mut graph = String::from("ex:x a ex:c0 . ex:x ex:p0 ex:y . ex:c11 rdfs:subClassOf ex:c0 . ");
        for rank in 0..11 {
            graph.push_str(&format!("ex:c{rank} rdfs:subClassOf ex:c{} . ex:p{rank} rdfs:subPropertyOf ex:p{} . ", rank + 1, rank + 1));
        }
        for regime in [Regime::Rdfs, Regime::RhoDf] {
            let case = Case::new(&graph, regime);
            for (s, p, o) in [
                ("ex:x", "rdf:type", "ex:c11"),
                ("?", "rdf:type", "ex:c7"),
                ("ex:c3", "rdfs:subClassOf", "?"),
                ("?", "rdfs:subClassOf", "ex:c3"),
                ("ex:c5", "rdfs:subClassOf", "ex:c4"),
                ("ex:x", "ex:p11", "?"),
                ("?", "ex:p9", "ex:y"),
                ("ex:p2", "rdfs:subPropertyOf", "?"),
            ] {
                let goal = case.goal(s, p, o);
                let expected = case.expected(goal);
                assert!(!expected.is_empty(), "{s} {p} {o}");
                assert_eq!(case.answer(&mut Tables::new(), goal), Some(expected), "{regime:?} : {s} {p} {o}");
            }
        }
    }

    #[test]
    fn an_interrupted_search_leaves_no_table() {
        let case = Case::new(UNIVERSITY, Regime::Rdfs);
        let facts: [&dyn Source; 2] = [&case.closure.explicit, &case.acquired];
        let prover = Prover { proofs: &case.proofs, terms: &case.closure.table, facts: &facts, datatypes: &case.datatypes, count: None };
        let goal = case.goal("?", "rdf:type", "ex:Personne");
        let mut tables = Tables::new();
        // Travail borné : la recherche renonce.
        let mut control = |_: &Progress| Ok::<(), ()>(());
        assert_eq!(tables.answer(&prover, goal, &mut Limits { control: &mut control, effort: 3 }).err(), Some(Stop::Effort));
        // Contrôle qui refuse : l'erreur est rendue telle quelle.
        let mut refusing = |_: &Progress| Err("assez");
        assert_eq!(tables.answer(&prover, goal, &mut Limits { control: &mut refusing, effort: u64::MAX }).err(), Some(Stop::Failed("assez")));
        // Rien n'est resté de ces recherches : la suivante part de zéro, et aboutit.
        assert_eq!(case.answer(&mut tables, goal), Some(case.expected(goal)));
        for (s, p, o) in [("ex:bob", "rdf:type", "?"), ("?", "rdfs:subClassOf", "ex:Personne"), ("ex:ada", "rdf:type", "ex:Etudiant")] {
            let goal = case.goal(s, p, o);
            assert_eq!(case.answer(&mut tables, goal), Some(case.expected(goal)), "{s} {p} {o}");
        }
    }

    #[test]
    fn many_goals_of_one_shape_become_one_table() {
        // Essai de coût, sur quelques centaines de triplets : sans objet sous une table
        // de règles altérée, dont la fermeture de référence peut être démesurée.
        if crate::mutation::alters_tables() {
            return;
        }
        let mut graph = String::from("ex:Etudiant rdfs:subClassOf ex:Personne . ex:suit rdfs:domain ex:Etudiant . ");
        for rank in 0..400 {
            graph.push_str(&format!("ex:e{rank} ex:suit ex:cours{} . ", rank % 7));
        }
        let case = Case::new(&graph, Regime::Rdfs);
        let goals: Vec<Triple> = (0..400).map(|rank| case.goal(&format!("ex:e{rank}"), "rdf:type", "ex:Personne")).collect();
        let run = |generalise: Generalise| -> TableStats {
            let mut tables = Tables::new().generalising(generalise);
            for goal in &goals {
                assert_eq!(case.answer(&mut tables, *goal), Some(vec![*goal]));
            }
            // Un sujet que la relation ne contient pas n'a pas de réponse.
            let absent = case.goal("ex:cours1", "rdf:type", "ex:Personne");
            assert_eq!(case.answer(&mut tables, absent), Some(Vec::new()));
            tables.stats()
        };
        // Jamais : une recherche par but.
        let never = run(Generalise::Never);
        assert_eq!((never.generalised, never.solved), (0, 401));
        // Toujours : la relation entière dès le premier but, qui sert tous les autres.
        let always = run(Generalise::Always);
        assert_eq!((always.generalised, always.solved, always.served), (1, 1, 400));
        // Par défaut : quelques buts prouvés un à un, puis la relation — au prix de
        // tentatives abandonnées, dont le budget double.
        let adaptive = run(Generalise::Adaptive);
        assert_eq!(adaptive.generalised, 1, "{adaptive:?}");
        assert!(adaptive.solved < 200 && adaptive.served > 200, "{adaptive:?}");
        assert!(adaptive.visited < never.visited, "{adaptive:?} contre {never:?}");
    }

    #[test]
    fn goals_no_table_can_generalise_end_up_asking_for_the_closure() {
        // Essai de coût, sur quelques centaines de triplets : sans objet sous une table
        // de règles altérée, dont la fermeture de référence peut être démesurée.
        if crate::mutation::alters_tables() {
            return;
        }
        let mut graph = String::from("ex:suit rdfs:domain ex:Etudiant . ");
        for rank in 0..200 {
            graph.push_str(&format!("ex:e{rank} ex:suit ex:cours{} . ", rank % 7));
        }
        let case = Case::new(&graph, Regime::Rdfs);
        let about = |rank: usize| case.goal(&format!("ex:e{rank}"), "?", "?");
        // Sans seuil, tout ce qu'on sait de chaque sujet est établi sujet par sujet.
        let mut patient = Tables::new();
        for rank in 0..200 {
            assert_eq!(case.answer(&mut patient, about(rank)), Some(case.expected(about(rank))));
        }
        // Avec un seuil, la fermeture est demandée dès que le travail dépensé l'atteint.
        let mut tables = Tables::new().whole_after(20_000);
        let answered = (0..200).take_while(|&rank| case.answer(&mut tables, about(rank)).is_some()).count();
        assert!(answered > 2 && answered < 100, "{answered} sujets avant de demander la fermeture");
        // « Tous les types d'un sujet » : la relation entière demande la fermeture ; ces
        // buts-là finissent par la demander aussi.
        let types = |rank: usize| case.goal(&format!("ex:e{rank}"), "rdf:type", "?");
        let mut tables = Tables::new().whole_after(20_000);
        let answered = (0..200).take_while(|&rank| case.answer(&mut tables, types(rank)).is_some()).count();
        assert!(answered > 5 && answered < 200, "{answered} sujets avant de demander la fermeture");
    }

    #[test]
    fn literal_types_are_read_from_the_graph_or_left_out() {
        let case = Case::new("ex:a ex:nom \"Ada\" , \"Ada\"@fr . ex:nom rdfs:range ex:Nom . ex:b ex:age 7 .", Regime::Rdfs);
        let facts: [&dyn Source; 2] = [&case.closure.explicit, &case.acquired];
        let prover = Prover { proofs: &case.proofs, terms: &case.closure.table, facts: &facts, datatypes: &case.datatypes, count: None };
        let mut control = |_: &Progress| Ok::<(), ()>(());
        let mut tables = Tables::new();
        // Les chaînes du graphe sont des chaînes : la règle n'a besoin que des faits acquis.
        let strings = case.goal("?", "rdf:type", "xsd:string");
        assert_eq!(case.answer(&mut tables, strings), Some(case.expected(strings)));
        assert_eq!(case.expected(strings).len(), 1);
        // Sans les règles qui lisent le type sur le littéral, il reste ce que le schéma
        // en dit : rien ici pour xsd:string, les deux noms pour ex:Nom.
        let mut bare = |goal: Triple| tables.answer_bare(&prover, goal, &mut Limits { control: &mut control, effort: u64::MAX }).map(|answers| answers.len());
        assert_eq!(bare(strings), Ok(0));
        assert_eq!(bare(case.goal("?", "rdf:type", "ex:Nom")), Ok(2));
    }

    #[test]
    fn estimates_count_the_last_premise_instead_of_reading_it() {
        // Essai de coût, sur quelques centaines de triplets : sans objet sous une table
        // de règles altérée, dont la fermeture de référence peut être démesurée.
        if crate::mutation::alters_tables() {
            return;
        }
        // Le même schéma, sur des données de deux tailles ; rend les triplets visités.
        let visited = |size: usize| -> u64 {
            let mut graph = String::from(
                "ex:Etudiant rdfs:subClassOf ex:Personne . ex:Doctorant rdfs:subClassOf ex:Etudiant . ex:suit rdfs:domain ex:Etudiant .
                 ex:encadre rdfs:subPropertyOf ex:connait . ",
            );
            for rank in 0..size {
                graph.push_str(&format!("ex:d{rank} a ex:Doctorant . ex:e{rank} ex:suit ex:cours{} . ex:d{rank} ex:encadre ex:e{rank} . ", rank % 7));
            }
            let case = Case::new(&graph, Regime::Rdfs);
            let facts: [&dyn Source; 2] = [&case.closure.explicit, &case.acquired];
            let count = |&[s, p, o]: &Triple| case.closure.explicit.count(s, p, o);
            let prover =
                Prover { proofs: &case.proofs, terms: &case.closure.table, facts: &facts, datatypes: &case.datatypes, count: Some(&count) };
            let mut control = |_: &Progress| Ok::<(), ()>(());
            let mut tables = Tables::new();
            let mut estimate = |tables: &mut Tables, s: &str, p: &str, o: &str| {
                tables.estimate(&prover, case.goal(s, p, o), &mut Limits { control: &mut control, effort: u64::MAX })
            };
            // Les doctorants sont des étudiants, donc des personnes : comptés par leur
            // classe. Ceux qui ne sont étudiants que par ce qu'ils suivent ne sont pas
            // comptés parmi les personnes — il y faudrait une preuve à deux étages — ;
            // parmi les étudiants, ils le sont.
            assert_eq!(estimate(&mut tables, "?", "rdf:type", "ex:Personne"), Ok(size));
            assert_eq!(estimate(&mut tables, "?", "rdf:type", "ex:Etudiant"), Ok(2 * size));
            let visited = tables.stats().visited;
            assert_eq!(estimate(&mut tables, "?", "ex:connait", "?"), Ok(size));
            assert_eq!(estimate(&mut tables, "ex:d7", "ex:connait", "?"), Ok(1));
            assert_eq!(estimate(&mut tables, "?", "ex:connait", "ex:d7"), Ok(0));
            // « Toutes les ressources » pose au schéma une question qui demande la
            // fermeture — toutes les classes — : pas d'estimation, non plus que pour le
            // but sans position liée.
            assert_eq!(estimate(&mut tables, "?", "rdf:type", "rdfs:Resource"), Err(Stop::Whole));
            assert_eq!(estimate(&mut tables, "?", "?", "?"), Err(Stop::Whole));
            // Quand la table d'un but existe, son estimation est le nombre de ses réponses.
            let people = case.goal("?", "rdf:type", "ex:Personne");
            assert_eq!(case.answer(&mut tables, people).map(|answers| answers.len()), Some(2 * size));
            assert_eq!(estimate(&mut tables, "?", "rdf:type", "ex:Personne"), Ok(2 * size));
            visited
        };
        // Quatre fois plus de données, pas un triplet visité de plus pour estimer les
        // membres des classes : une estimation ne coûte que les questions posées au schéma.
        let (small, large) = (visited(300), visited(1200));
        assert_eq!(small, large);
        assert!(small < 200, "{small}");
    }

    #[test]
    fn premises_that_need_no_goal_are_recognised() {
        let rdfs = Case::new("", Regime::Rdfs);
        // Les règles « où … apparaît dans l'objet » : la prémisse entière quand le terme
        // retenu est un littéral ou un terme-triplet ; pour rdfs4b, qui retient tout
        // terme, la seule recherche parmi les objets termes-triplets.
        assert_eq!(rdfs.proofs.acquired_premises(), (vec!["GrdfD1", "Grdfs14", "rdfD2-t"], vec!["rdfs4b"]));
        assert_eq!(rdfs.proofs.len(), 17);
        let rho = Case::new("", Regime::RhoDf);
        assert_eq!(rho.proofs.acquired_premises(), (vec![], vec![]));
        // Seize règles, dont deux à deux têtes.
        assert_eq!(rho.proofs.len(), 18);
    }

    /// Termes d'essai : 1 à 99 sont des IRI, 200 et plus des termes-triplets.
    struct Plain(Vec<(Term, Triple)>);

    impl Terms for Plain {
        fn kind(&self, term: Term) -> crate::Kind {
            if term < 200 { crate::Kind::Iri } else { crate::Kind::Triple }
        }

        fn triple(&self, term: Term) -> Option<Triple> {
            self.0.iter().find(|&&(known, _)| known == term).map(|&(_, components)| components)
        }

        fn datatypes(&self, _: Term, _: &mut dyn FnMut(Term)) {}
    }

    #[test]
    fn any_rule_table_is_proved_like_it_is_saturated() {
        use crate::engine::Saturation;
        use crate::rule::Atom::{Const, Var};
        let triple = |s, p, o| Premise::Triple(Pattern::new(s, p, o));
        let (link, back, seen, part) = (1, 2, 3, 4);
        let rules = vec![
            // Un lien se lit dans l'autre sens.
            Rule { name: "retour", body: vec![triple(Var(0), Const(link), Var(1))], head: vec![Pattern::new(Var(1), Const(back), Var(0))] },
            // Tout ce qui apparaît dans l'objet d'un fait est vu.
            Rule {
                name: "vu",
                body: vec![triple(Var(0), Var(1), Var(2)), Premise::Appears { within: 2, term: 3 }],
                head: vec![Pattern::new(Var(3), Const(seen), Var(3))],
            },
            // Les composants d'un terme-triplet qui apparaît dans un objet en font partie.
            Rule {
                name: "partie",
                body: vec![
                    triple(Var(0), Var(1), Var(2)),
                    Premise::Appears { within: 2, term: 3 },
                    Premise::TripleTerm { term: 3, s: 4, p: 5, o: 6 },
                ],
                head: vec![Pattern::new(Var(4), Const(part), Var(3)), Pattern::new(Var(6), Const(part), Var(3))],
            },
        ];
        let terms = Plain(vec![(200, [12, link, 13])]);
        let explicit = TripleSet::from_triples(vec![[10, link, 11], [11, link, 200]]);
        let mut closure = TripleSet::new();
        Saturation { rules: &rules, terms: &terms, fixed: &[&explicit], ordinary: false }.run_to_completion(&mut closure);
        let proofs = Proofs::new(&rules);
        assert_eq!(proofs.acquired_premises(), (vec!["partie"], vec!["vu"]));
        let facts: [&dyn Source; 1] = [&explicit];
        let prover = Prover { proofs: &proofs, terms: &terms, facts: &facts, datatypes: &[], count: None };
        let mut control = |_: &Progress| Ok::<(), ()>(());
        let mut tables = Tables::new();
        // 10 n'est l'objet que d'un fait déduit — le lien lu à l'envers : « vu » doit
        // le trouver là, donc poser un but ; 12 et 13 ne figurent que dans un terme-triplet.
        for goal in [[10, seen, 10], [0, back, 0], [12, part, 0], [0, part, 200], [13, seen, 13], [11, 0, 0], [200, seen, 0]] {
            let mut expected = Vec::new();
            closure.scan(goal[0], goal[1], goal[2], &mut |found| {
                expected.push(found);
                true
            });
            expected.sort_unstable();
            let found = tables.answer(&prover, goal, &mut Limits { control: &mut control, effort: u64::MAX });
            assert_eq!(found.map(|answers| answers.as_slice().to_vec()), Ok(expected.clone()), "{goal:?}");
            assert!(!expected.is_empty(), "{goal:?}");
        }
        // « Tout ce qui est vu » tient à tous les faits.
        assert_eq!(tables.answer(&prover, [0, seen, 0], &mut Limits { control: &mut control, effort: u64::MAX }).err(), Some(Stop::Whole));
    }
}
