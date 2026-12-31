//! Maintenance d'une fermeture : la tenir à jour quand le graphe change, sans la
//! recalculer.
//!
//! Le moteur de [`crate::engine`] recalcule tout : il reste la référence. Celui-ci part
//! d'une fermeture exacte et des triplets que le graphe a gagnés et perdus, et rend la
//! fermeture exacte du graphe nouveau, en ne visitant que ce que le changement touche.
//!
//! **Ajouts.** Chaque fait nouveau est confronté à chaque prémisse de chaque règle ; les
//! autres prémisses sont cherchées parmi tous les faits. Les conclusions nouvelles sont
//! des faits nouveaux, traités de même au tour suivant (évaluation semi-naïve).
//!
//! **Retraits.** Un triplet retiré n'emporte ses conséquences que si elles n'ont plus
//! d'autre appui. Avant de retirer un fait, on lui cherche donc une preuve parmi les
//! faits qui restent, en remontant les règles de la conclusion vers les prémisses ; il
//! n'est retiré, et ses conséquences examinées à leur tour, que si aucune preuve n'est
//! trouvée. Une preuve doit être **fondée** : partir de faits acquis — triplets
//! explicites, axiomes — et ne jamais tourner en rond. `C sous-classe de D` et
//! `D sous-classe de C` font de `x type C` et de `x type D` l'appui l'un de l'autre ;
//! aucun des deux ne survit pour autant au retrait de ce qui les fondait. C'est
//! l'algorithme « arrière/avant » (*Backward/Forward*) de Motik, Nenov, Piro et
//! Horrocks, « Incremental Update of Datalog Materialisation: the Backward/Forward
//! Algorithm », AAAI 2015, p. 1560-1568 — dont ce code reprend les ensembles (faits
//! examinés, prouvés, différés, réfutés) et s'écarte sur quelques points, tous décrits,
//! avec la preuve de ce qui est écrit ici, dans
//! `docs/inference/06-maintenance-incrementale.md`.
//!
//! Les retraits sont traités d'abord, les ajouts ensuite.

use crate::engine::{Progress, Stats, appearing};
use crate::rule::{Atom, MAX_VARIABLES, Pattern, Premise, Rule};
use crate::{Kind, Source, Term, Terms, Triple};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

/// Liaisons des variables d'une règle ; `0` : non liée.
pub(crate) type Bindings = [Term; MAX_VARIABLES];

/// Nombre de triplets visités entre deux appels à la fonction de contrôle.
const CONTROL_PERIOD: u64 = 8192;

/// Hachage des triplets des tables de travail : un mélange par mot de 64 bits. Celui
/// de la bibliothèque standard, conçu pour résister à des clés hostiles, coûterait une
/// part sensible du temps des retraits ; les clés sont ici des identifiants internes.
#[derive(Default, Clone, Copy)]
pub(crate) struct TripleHasher {
    hash: u64,
}

impl Hasher for TripleHasher {
    #[inline]
    fn finish(&self) -> u64 {
        // Avalanche : tous les bits d'entrée influencent les bits de poids fort, que
        // les tables emploient.
        let mut hash = self.hash;
        hash ^= hash >> 32;
        hash = hash.wrapping_mul(0xD6E8_FEB8_6659_FD93);
        hash ^ (hash >> 32)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(word));
        }
    }

    #[inline]
    fn write_u64(&mut self, word: u64) {
        self.hash = (self.hash.rotate_left(27) ^ word).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }

    #[inline]
    fn write_usize(&mut self, word: usize) {
        self.write_u64(word as u64);
    }
}

/// Ensemble de faits d'une table de travail.
pub(crate) type Facts = HashSet<Triple, BuildHasherDefault<TripleHasher>>;

/// Octets qu'un fait occupe dans une table de travail, à peu de chose près.
pub(crate) const FACT_BYTES: usize = 32;

/// Ensemble de triplets déduits, modifiable.
pub trait Derived: Source {
    /// Ajoute des triplets ; ceux déjà présents et les répétitions sont ignorés.
    /// Renvoie le nombre de triplets réellement ajoutés.
    fn insert_all(&mut self, triples: Vec<Triple>) -> usize;

    /// Retire des triplets ; ceux qui sont absents et les répétitions sont ignorés.
    /// Renvoie le nombre de triplets réellement retirés.
    fn remove_all(&mut self, triples: &[Triple]) -> usize;

    /// Nombre de triplets.
    fn len(&self) -> usize;

    /// Vrai si l'ensemble est vide.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Mémoire occupée, en octets.
    fn bytes(&self) -> usize;
}

/// Une prémisse-triplet d'une règle, et ce qu'il reste à établir quand un fait lui
/// correspond.
#[derive(Clone, Debug)]
struct Trigger {
    pattern: Pattern,
    /// Les autres prémisses de la règle.
    rest: Vec<Premise>,
    head: Vec<Pattern>,
}

/// Un motif de tête d'une règle, et le corps qui l'établit.
#[derive(Clone, Debug)]
pub(crate) struct Conclusion {
    pub(crate) head: Pattern,
    pub(crate) body: Vec<Premise>,
}

/// Règles préparées pour la maintenance : lues de la prémisse vers la tête (un fait
/// nouveau, que permet-il de conclure ?) et de la tête vers les prémisses (ce fait, par
/// quoi est-il établi ?).
#[derive(Clone, Debug, Default)]
pub struct Program {
    triggers: Vec<Trigger>,
    pub(crate) conclusions: Vec<Conclusion>,
}

impl Program {
    /// Prépare les règles. Elles doivent être valides ([`Rule::validate`]) et compter au
    /// plus huit prémisses.
    pub fn new(rules: &[Rule]) -> Self {
        let mut program = Program::default();
        for rule in rules {
            debug_assert!(rule.validate().is_ok(), "règle invalide : {}", rule.name);
            assert!(rule.body.len() <= 8, "règle {} : trop de prémisses", rule.name);
            for (index, premise) in rule.body.iter().enumerate() {
                if let Premise::Triple(pattern) = premise {
                    let rest = rule.body.iter().enumerate().filter(|&(other, _)| other != index).map(|(_, premise)| *premise).collect();
                    program.triggers.push(Trigger { pattern: *pattern, rest, head: rule.head.clone() });
                }
            }
            for head in &rule.head {
                program.conclusions.push(Conclusion { head: *head, body: rule.body.clone() });
            }
        }
        program
    }
}

/// Lie la variable à la valeur, ou vérifie qu'elle la vaut déjà.
#[inline]
pub(crate) fn unify(bindings: &mut Bindings, variable: u8, value: Term) -> bool {
    let slot = &mut bindings[variable as usize];
    if *slot == 0 {
        *slot = value;
        true
    } else {
        *slot == value
    }
}

/// Fait correspondre le motif au fait.
#[inline]
fn unify_pattern(pattern: &Pattern, fact: &Triple, bindings: &mut Bindings) -> bool {
    pattern.atoms().into_iter().zip(*fact).all(|(atom, value)| match atom {
        Atom::Const(term) => term == value,
        Atom::Var(variable) => unify(bindings, variable, value),
    })
}

#[inline]
fn resolve(atom: Atom, bindings: &Bindings) -> Term {
    match atom {
        Atom::Const(term) => term,
        Atom::Var(variable) => bindings[variable as usize],
    }
}

#[inline]
pub(crate) fn instantiate(pattern: &Pattern, bindings: &Bindings) -> Triple {
    [resolve(pattern.s, bindings), resolve(pattern.p, bindings), resolve(pattern.o, bindings)]
}

/// Vrai si `term` apparaît dans `within` : il est `within`, ou l'un de ses composants à
/// toute profondeur.
fn appears_in(terms: &dyn Terms, within: Term, term: Term) -> bool {
    let mut pending = vec![within];
    while let Some(current) = pending.pop() {
        if current == term {
            return true;
        }
        if let Some(components) = terms.triple(current) {
            pending.extend(components);
        }
    }
    false
}

/// Nombre de réponses au-delà duquel une recherche n'est pas retenue par un [`Memo`].
const MEMO_ANSWERS: usize = 8;
/// Nombre de recherches qu'un [`Memo`] retient.
const MEMO_SLOTS: usize = 1 << 10;

#[derive(Clone, Copy)]
struct MemoSlot {
    pattern: Triple,
    /// Époque à laquelle la recherche a été faite ; `0` : case vide.
    epoch: u32,
    len: u8,
    answers: [Triple; MEMO_ANSWERS],
}

/// Recherches récentes et leurs réponses.
///
/// Confronter un fait aux règles, c'est presque toujours poser les mêmes questions au
/// schéma : le domaine de cette propriété, les classes au-dessus de cette classe. Un
/// graphe a peu de propriétés et de classes, et beaucoup de faits : les réponses sont
/// retenues. Seules le sont les recherches dont le prédicat est un mot écrit dans la
/// règle et dont les réponses sont peu nombreuses.
///
/// Les réponses ne valent que tant que les faits consultés ne changent pas :
/// [`Memo::clear`] les oublie toutes.
pub(crate) struct Memo {
    slots: RefCell<Vec<MemoSlot>>,
    epoch: Cell<u32>,
}

impl Memo {
    fn new() -> Self {
        Memo { slots: RefCell::new(Vec::new()), epoch: Cell::new(1) }
    }

    /// Oublie toutes les réponses : les faits ont changé.
    fn clear(&self) {
        if crate::mutation::is("maintain:stale-memo") {
            return;
        }
        let next = self.epoch.get().wrapping_add(1);
        if next == 0 {
            self.slots.borrow_mut().clear();
        }
        self.epoch.set(next.max(1));
    }

    fn index([s, p, o]: &Triple) -> usize {
        let hash = (s ^ p.rotate_left(21) ^ o.rotate_left(42)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (hash >> (64 - MEMO_SLOTS.trailing_zeros())) as usize
    }

    /// Réponses retenues pour cette recherche.
    fn get(&self, pattern: &Triple) -> Option<([Triple; MEMO_ANSWERS], usize)> {
        let slots = self.slots.borrow();
        let slot = slots.get(Self::index(pattern))?;
        (slot.epoch == self.epoch.get() && slot.pattern == *pattern).then(|| (slot.answers, slot.len as usize))
    }

    /// Retient les réponses d'une recherche.
    fn put(&self, pattern: Triple, answers: &[Triple]) {
        let mut slots = self.slots.borrow_mut();
        if slots.is_empty() {
            slots.resize(MEMO_SLOTS, MemoSlot { pattern: [0; 3], epoch: 0, len: 0, answers: [[0; 3]; MEMO_ANSWERS] });
        }
        let slot = &mut slots[Self::index(&pattern)];
        slot.pattern = pattern;
        slot.epoch = self.epoch.get();
        slot.len = answers.len() as u8;
        slot.answers[..answers.len()].copy_from_slice(answers);
    }
}

/// Recherche des façons de satisfaire des prémisses parmi des faits.
pub(crate) struct Search<'a> {
    pub(crate) terms: &'a dyn Terms,
    /// Les faits : des couches, dont l'union est consultée.
    pub(crate) layers: &'a [&'a dyn Source],
    /// Faits tenus pour absents.
    pub(crate) excluded: Option<&'a Facts>,
    /// Triplets visités.
    pub(crate) visited: &'a Cell<u64>,
    /// Recherches retenues, quand les faits ne changent pas d'une recherche à l'autre.
    pub(crate) memo: Option<&'a Memo>,
    /// Ce que certaines prémisses n'ont à chercher que parmi les premières couches.
    pub(crate) narrowed: Narrowed,
    /// Pour une estimation : la dernière prémisse-triplet à établir n'est pas parcourue,
    /// son motif est remis à cette fonction, qui compte ce qui y correspond.
    pub(crate) counted: Option<&'a dyn Fn(&Triple)>,
}

/// Prémisses d'une recherche qui n'ont pas à consulter toutes les couches de faits.
///
/// Le chaînage arrière ([`crate::backward`]) range en dernier la couche des faits
/// qu'il prouve à la demande, et sait de certaines prémisses qu'elle ne leur apprendrait
/// rien. Partout ailleurs toutes les couches sont consultées : [`Narrowed::NOTHING`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Narrowed {
    /// Nombre de couches, comptées depuis la première, que ces prémisses consultent.
    pub(crate) layers: usize,
    /// Prémisses établies parmi ces seules couches (un bit par rang dans la règle).
    pub(crate) premises: u8,
    /// Prémisses dont seule la recherche parmi les objets termes-triplets s'y borne.
    pub(crate) triple_terms: u8,
    /// Le but en cours, quand lire une prémisse pose un but : l'ordre d'évaluation des
    /// prémisses en tient compte ([`Search::score`]).
    pub(crate) goal: Option<Triple>,
}

impl Narrowed {
    /// Toutes les prémisses consultent toutes les couches.
    pub(crate) const NOTHING: Narrowed = Narrowed { layers: 0, premises: 0, triple_terms: 0, goal: None };
}

impl Search<'_> {
    #[inline]
    fn admits(&self, triple: &Triple) -> bool {
        self.visited.set(self.visited.get() + 1);
        self.excluded.is_none_or(|excluded| !excluded.contains(triple))
    }

    fn scan(&self, layers: &[&dyn Source], s: Term, p: Term, o: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        layers.iter().all(|layer| layer.scan(s, p, o, &mut |triple| !self.admits(&triple) || visit(triple)))
    }

    /// Comme [`Search::scan`], pour une recherche que la suite répétera sans doute :
    /// ses réponses sont prises au mémo, ou y sont notées si elles sont peu nombreuses.
    fn scan_remembered(&self, layers: &[&dyn Source], s: Term, p: Term, o: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        // Le mémo ne retient que des recherches faites parmi toutes les couches.
        let (Some(memo), None, true) = (self.memo, self.excluded, layers.len() == self.layers.len()) else {
            return self.scan(layers, s, p, o, visit);
        };
        if let Some((answers, len)) = memo.get(&[s, p, o]) {
            self.visited.set(self.visited.get() + len as u64);
            return answers[..len].iter().all(|&triple| visit(triple));
        }
        let mut answers = [[0; 3]; MEMO_ANSWERS];
        let mut len = 0;
        let completed = self.scan(layers, s, p, o, &mut |triple| {
            if len < MEMO_ANSWERS {
                answers[len] = triple;
            }
            len += 1;
            visit(triple)
        });
        // Une recherche interrompue n'a pas toutes ses réponses.
        if completed && len <= MEMO_ANSWERS {
            memo.put([s, p, o], &answers[..len]);
        }
        completed
    }

    /// Triplets dont l'objet est un terme-triplet.
    fn scan_triple_term_objects(&self, layers: &[&dyn Source], visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        match self.terms.triple_terms() {
            Some((low, high)) => {
                layers.iter().all(|layer| layer.scan_objects(low, high, &mut |triple| !self.admits(&triple) || visit(triple)))
            }
            None => self.scan(layers, 0, 0, 0, &mut |triple| self.terms.kind(triple[2]) != Kind::Triple || visit(triple)),
        }
    }

    /// Intérêt d'évaluer maintenant une prémisse-triplet : plus ses positions sont
    /// liées, moins elle a de réponses. Un sujet lié est le plus sélectif, un prédicat
    /// lié le moins.
    fn score(&self, premises: &[Premise], remaining: u8, pattern: &Pattern, bindings: &Bindings) -> u32 {
        let bound = |atom: Atom| resolve(atom, bindings) != 0;
        let (s, p, o) = (u32::from(bound(pattern.s)), u32::from(bound(pattern.p)), u32::from(bound(pattern.o)));
        let mut score = if let Some(goal) = self.narrowed.goal {
            // Chaînage arrière : une prémisse pose un but. Celle qui repose le but en
            // cours ne coûte rien, sa table est ouverte : elle passe d'abord. Sinon un
            // but est d'autant plus étroit qu'il a de positions liées ; à nombre égal, le
            // prédicat d'abord — sans lui, toutes les règles répondent —, puis l'objet,
            // le plus souvent une question posée au schéma.
            let asked = instantiate(pattern, bindings);
            64 * u32::from(asked == goal) + 8 * (s + p + o) + 4 * p + 2 * o + s
        } else {
            4 * s + p + 2 * o
        };
        if !bound(pattern.o) && self.object_constraint(premises, remaining, pattern, bindings).is_some() {
            score += 2;
        }
        score
    }

    /// Si l'objet du motif est une variable libre qu'une prémisse « apparaît dans »
    /// encore à établir contraint, dit comment : le terme qui doit y apparaître est
    /// connu, ou il doit être un terme-triplet.
    fn object_constraint(
        &self,
        premises: &[Premise],
        remaining: u8,
        pattern: &Pattern,
        bindings: &Bindings,
    ) -> Option<ObjectConstraint> {
        let Atom::Var(object) = pattern.o else { return None };
        let pending = |index: usize| remaining & (1 << index) != 0;
        for (index, premise) in premises.iter().enumerate() {
            let Premise::Appears { within, term } = *premise else { continue };
            if !pending(index) || within != object {
                continue;
            }
            let wanted = bindings[term as usize];
            if wanted != 0 {
                return Some(ObjectConstraint::Contains { term: wanted, appears: index });
            }
            let must_be_triple_term = premises
                .iter()
                .enumerate()
                .any(|(other, premise)| pending(other) && matches!(*premise, Premise::TripleTerm { term: inspected, .. } if inspected == term));
            if must_be_triple_term {
                return Some(ObjectConstraint::TripleTerm);
            }
        }
        None
    }

    /// Appelle `found` pour chaque façon de satisfaire les prémisses désignées par
    /// `remaining` (un bit par prémisse), les liaisons acquises tenant lieu de données.
    /// Renvoie faux dès que `found` le fait.
    ///
    /// L'ordre d'évaluation est choisi à chaque pas : d'abord les inspections dont
    /// l'entrée est liée, qui ne coûtent rien ; puis la prémisse-triplet la mieux liée.
    pub(crate) fn solve(
        &self,
        premises: &[Premise],
        remaining: u8,
        bindings: &mut Bindings,
        found: &mut dyn FnMut(&Bindings) -> bool,
    ) -> bool {
        if remaining == 0 {
            return found(bindings);
        }
        let pending = |index: usize| remaining & (1 << index) != 0;
        for (index, premise) in premises.iter().enumerate() {
            if !pending(index) {
                continue;
            }
            let rest = remaining & !(1 << index);
            match *premise {
                Premise::Triple(_) => {}
                Premise::Iri(variable) => {
                    let term = bindings[variable as usize];
                    if term != 0 {
                        return self.terms.kind(term) != Kind::Iri || self.solve(premises, rest, bindings, found);
                    }
                }
                Premise::TripleTerm { term, s, p, o } => {
                    let value = bindings[term as usize];
                    if value != 0 {
                        let Some(components) = self.terms.triple(value) else { return true };
                        let saved = *bindings;
                        let matched =
                            [s, p, o].into_iter().zip(components).all(|(variable, value)| unify(bindings, variable, value));
                        let proceed = !matched || self.solve(premises, rest, bindings, found);
                        *bindings = saved;
                        return proceed;
                    }
                }
                Premise::Appears { within, term } => {
                    let value = bindings[within as usize];
                    if value != 0 {
                        if bindings[term as usize] != 0 {
                            return !appears_in(self.terms, value, bindings[term as usize])
                                || self.solve(premises, rest, bindings, found);
                        }
                        let mut inner = Vec::new();
                        appearing(self.terms, value, &mut |candidate| inner.push(candidate));
                        for candidate in inner {
                            bindings[term as usize] = candidate;
                            let proceed = self.solve(premises, rest, bindings, found);
                            bindings[term as usize] = 0;
                            if !proceed {
                                return false;
                            }
                        }
                        return true;
                    }
                }
                Premise::Datatype { literal, datatype } => {
                    let value = bindings[literal as usize];
                    if value != 0 {
                        let mut recognized = Vec::new();
                        self.terms.datatypes(value, &mut |candidate| recognized.push(candidate));
                        if bindings[datatype as usize] != 0 {
                            return !recognized.contains(&bindings[datatype as usize])
                                || self.solve(premises, rest, bindings, found);
                        }
                        for candidate in recognized {
                            bindings[datatype as usize] = candidate;
                            let proceed = self.solve(premises, rest, bindings, found);
                            bindings[datatype as usize] = 0;
                            if !proceed {
                                return false;
                            }
                        }
                        return true;
                    }
                }
            }
        }
        let mut best: Option<(usize, Pattern, u32)> = None;
        for (index, premise) in premises.iter().enumerate() {
            if let (true, Premise::Triple(pattern)) = (pending(index), premise) {
                let score = self.score(premises, remaining, pattern, bindings);
                if best.is_none_or(|(_, _, known)| score > known) {
                    best = Some((index, *pattern, score));
                }
            }
        }
        let Some((index, pattern, _)) = best else {
            // Une règle valide lie l'entrée de chaque inspection par une prémisse-triplet.
            debug_assert!(false, "inspection d'une variable que rien ne lie");
            return true;
        };
        if let Some(count) = self.counted {
            // Estimation : les premières prémisses sont établies — ce sont les questions
            // posées au schéma — ; la dernière est comptée, sans être parcourue.
            let left = premises.iter().enumerate().filter(|&(other, premise)| pending(other) && matches!(premise, Premise::Triple(_))).count();
            if left == 1 {
                count(&instantiate(&pattern, bindings));
                return true;
            }
        }
        self.solve_triple(premises, index, remaining & !(1 << index), &pattern, bindings, found)
    }

    /// Établit la prémisse-triplet de rang `index`, puis les prémisses `rest`.
    fn solve_triple(
        &self,
        premises: &[Premise],
        index: usize,
        rest: u8,
        pattern: &Pattern,
        bindings: &mut Bindings,
        found: &mut dyn FnMut(&Bindings) -> bool,
    ) -> bool {
        // Les couches que cette prémisse consulte : toutes, sauf si elle est de celles
        // qui n'ont rien à apprendre des dernières ([`Narrowed`]).
        let narrowed = &self.layers[..self.narrowed.layers.min(self.layers.len())];
        let bit = 1u8 << index;
        let (layers, triple_term_layers) = if self.narrowed.premises & bit != 0 {
            (narrowed, narrowed)
        } else if self.narrowed.triple_terms & bit != 0 {
            (self.layers, narrowed)
        } else {
            (self.layers, self.layers)
        };
        let [s, p, o] = instantiate(pattern, bindings);
        let saved = *bindings;
        let mut matched = |triple: Triple, rest: u8, bindings: &mut Bindings| -> bool {
            let proceed = !unify_pattern(pattern, &triple, bindings) || self.solve(premises, rest, bindings, found);
            *bindings = saved;
            proceed
        };
        if o == 0 {
            // Sans cela, une prémisse dont l'objet n'est connu que par ce qui doit y
            // apparaître ferait parcourir tous les faits.
            match self.object_constraint(premises, rest, pattern, bindings) {
                Some(ObjectConstraint::Contains { term, appears }) => {
                    let rest = rest & !(1 << appears);
                    // Le terme cherché est l'objet lui-même…
                    if !self.scan(layers, s, p, term, &mut |triple| matched(triple, rest, bindings)) {
                        return false;
                    }
                    // … ou figure dans un objet qui est un terme-triplet.
                    return self.scan_triple_term_objects(triple_term_layers, &mut |triple| {
                        let candidate = (s == 0 || triple[0] == s)
                            && (p == 0 || triple[1] == p)
                            && triple[2] != term
                            && appears_in(self.terms, triple[2], term);
                        !candidate || matched(triple, rest, bindings)
                    });
                }
                Some(ObjectConstraint::TripleTerm) => {
                    return self.scan_triple_term_objects(triple_term_layers, &mut |triple| {
                        let candidate = (s == 0 || triple[0] == s) && (p == 0 || triple[1] == p);
                        !candidate || matched(triple, rest, bindings)
                    });
                }
                None => {}
            }
        }
        // Un prédicat écrit dans la règle, un sujet ou un objet connu : une question posée
        // au schéma, la même pour tous les faits de même prédicat ou de même classe.
        if matches!(pattern.p, Atom::Const(_)) && (s != 0 || o != 0) {
            return self.scan_remembered(layers, s, p, o, &mut |triple| matched(triple, rest, bindings));
        }
        self.scan(layers, s, p, o, &mut |triple| matched(triple, rest, bindings))
    }

    /// Appelle `conclude` pour chaque tête que le fait permet d'établir avec les autres
    /// faits, par la prémisse `trigger`. Renvoie faux dès que `conclude` le fait.
    fn fire(&self, trigger: &Trigger, fact: &Triple, conclude: &mut dyn FnMut(Triple) -> bool) -> bool {
        let mut bindings = [0; MAX_VARIABLES];
        if !unify_pattern(&trigger.pattern, fact, &mut bindings) {
            return true;
        }
        let all = ((1u16 << trigger.rest.len()) - 1) as u8;
        self.solve(&trigger.rest, all, &mut bindings, &mut |bindings| {
            trigger.head.iter().all(|head| conclude(instantiate(head, bindings)))
        })
    }
}

/// Contrainte que porte, sur l'objet libre d'une prémisse-triplet, une prémisse
/// « apparaît dans » encore à établir.
#[derive(Clone, Copy, Debug)]
enum ObjectConstraint {
    /// Le terme doit apparaître dans l'objet ; `appears` est le rang de la prémisse
    /// qui le demande.
    Contains { term: Term, appears: usize },
    /// L'objet contient un terme-triplet : il en est donc un.
    TripleTerm,
}

/// Faits prouvés, interrogeables par motif.
#[derive(Default)]
struct Proved {
    spo: BTreeSet<Triple>,
    pos: BTreeSet<Triple>,
    osp: BTreeSet<Triple>,
}

impl Proved {
    fn insert(&mut self, [s, p, o]: Triple) -> bool {
        if !self.spo.insert([s, p, o]) {
            return false;
        }
        self.pos.insert([p, o, s]);
        self.osp.insert([o, s, p]);
        true
    }
}

/// Bornes des clés commençant par `prefix`.
fn prefix_bounds(prefix: &[Term]) -> std::ops::RangeInclusive<Triple> {
    let mut low = [0; 3];
    let mut high = [Term::MAX; 3];
    low[..prefix.len()].copy_from_slice(prefix);
    high[..prefix.len()].copy_from_slice(prefix);
    low..=high
}

impl Source for Proved {
    fn scan(&self, s: Term, p: Term, o: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        match (s != 0, p != 0, o != 0) {
            (true, true, true) => !self.contains(&[s, p, o]) || visit([s, p, o]),
            (true, true, false) => self.spo.range(prefix_bounds(&[s, p])).all(|&triple| visit(triple)),
            (true, false, false) => self.spo.range(prefix_bounds(&[s])).all(|&triple| visit(triple)),
            (false, false, false) => self.spo.iter().all(|&triple| visit(triple)),
            (false, true, true) => self.pos.range(prefix_bounds(&[p, o])).all(|&[p, o, s]| visit([s, p, o])),
            (false, true, false) => self.pos.range(prefix_bounds(&[p])).all(|&[p, o, s]| visit([s, p, o])),
            (true, false, true) => self.osp.range(prefix_bounds(&[o, s])).all(|&[o, s, p]| visit([s, p, o])),
            (false, false, true) => self.osp.range(prefix_bounds(&[o])).all(|&[o, s, p]| visit([s, p, o])),
        }
    }

    fn contains(&self, triple: &Triple) -> bool {
        self.spo.contains(triple)
    }

    fn scan_objects(&self, low: Term, high: Term, visit: &mut dyn FnMut(Triple) -> bool) -> bool {
        self.osp.range([low, 0, 0]..=[high, Term::MAX, Term::MAX]).all(|&[o, s, p]| visit([s, p, o]))
    }
}

/// Ce que le graphe a gagné et perdu.
#[derive(Clone, Copy, Debug, Default)]
pub struct Delta<'a> {
    /// Triplets devenus explicites : ils le sont dans l'état nouveau, ne l'étaient pas
    /// dans l'ancien.
    pub added: &'a [Triple],
    /// Triplets qui ne sont plus explicites.
    pub removed: &'a [Triple],
    /// Axiomes propres au graphe qui se mettent à valoir.
    pub seed_added: &'a [Triple],
    /// Axiomes propres au graphe qui cessent de valoir.
    pub seed_removed: &'a [Triple],
}

/// Ce qu'une maintenance a changé dans l'ensemble déduit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Triplets entrés dans l'ensemble déduit, triés. Un triplet retiré puis rétabli
    /// figure dans les deux listes.
    pub inserted: Vec<Triple>,
    /// Triplets sortis de l'ensemble déduit, triés.
    pub deleted: Vec<Triple>,
    /// Tours de propagation des ajouts.
    pub rounds: usize,
    /// Faits dont une preuve a été cherchée.
    pub checked: usize,
    /// Triplets visités.
    pub visited: u64,
}

/// Conclusions nouvelles d'un tour.
struct Fresh {
    triples: Vec<Triple>,
    /// Taille à partir de laquelle les répétitions sont éliminées en cours de tour.
    compact_at: usize,
    /// Conclusions récentes, déjà connues ou déjà notées : elles n'ont pas à être
    /// cherchées de nouveau. Le prédicat d'un triplet, par exemple, est conclu
    /// propriété à chaque triplet qui le porte.
    recent: Vec<Triple>,
}

const RECENT: usize = 1 << 10;

impl Fresh {
    fn new() -> Self {
        Fresh { triples: Vec::new(), compact_at: 1 << 16, recent: vec![[0; 3]; RECENT] }
    }

    /// Vrai si la conclusion vient d'être examinée ; la note sinon.
    fn seen(&mut self, [s, p, o]: Triple) -> bool {
        let hash = (s ^ p.rotate_left(21) ^ o.rotate_left(42)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let slot = &mut self.recent[(hash >> 54) as usize];
        if *slot == [s, p, o] {
            return true;
        }
        *slot = [s, p, o];
        false
    }

    fn push(&mut self, triple: Triple) {
        self.triples.push(triple);
        if self.triples.len() >= self.compact_at {
            self.triples.sort_unstable();
            self.triples.dedup();
            if self.triples.len() > self.compact_at / 2 {
                self.compact_at *= 2;
            }
        }
    }

    fn take(&mut self) -> Vec<Triple> {
        let mut triples = std::mem::take(&mut self.triples);
        triples.sort_unstable();
        triples.dedup();
        triples
    }

    fn bytes(&self) -> usize {
        self.triples.capacity() * std::mem::size_of::<Triple>()
    }
}

/// Paramètres d'une maintenance.
pub struct Maintenance<'a> {
    pub program: &'a Program,
    pub terms: &'a dyn Terms,
    /// Triplets explicites du graphe, dans son état nouveau.
    pub explicit: &'a dyn Source,
    /// Triplets acquis quel que soit le graphe : la fermeture du graphe vide.
    pub axioms: &'a dyn Source,
    /// Vrai pour ne déduire que des triplets RDF ordinaires — sujet IRI ou nœud
    /// anonyme, prédicat IRI — au lieu de triplets généralisés.
    pub ordinary: bool,
    /// Travail que le traitement des retraits ne doit pas dépasser, en triplets
    /// visités ; au-delà, [`Maintenance::apply`] renonce. Chercher une preuve à chaque
    /// conséquence de ce qui est retiré peut coûter plus que de tout recalculer :
    /// l'appelant fixe la borne au prix d'un calcul complet. `u64::MAX` : sans borne.
    pub removal_effort: u64,
}

/// Suivi d'un calcul : triplets visités, appels au contrôle, recherches retenues.
struct Watch<'c, E> {
    visited: Cell<u64>,
    next_control: u64,
    round: usize,
    control: &'c mut dyn FnMut(&Progress) -> Result<(), E>,
    memo: Memo,
}

impl<'c, E> Watch<'c, E> {
    fn new(control: &'c mut dyn FnMut(&Progress) -> Result<(), E>) -> Self {
        Watch { visited: Cell::new(0), next_control: CONTROL_PERIOD, round: 1, control, memo: Memo::new() }
    }
}

impl<E> Watch<'_, E> {
    /// Appelle le contrôle si assez de triplets ont été visités depuis le dernier appel.
    fn tick(&mut self, derived: usize, bytes: usize) -> Result<(), E> {
        if self.visited.get() < self.next_control {
            return Ok(());
        }
        self.check(derived, bytes)
    }

    fn check(&mut self, derived: usize, bytes: usize) -> Result<(), E> {
        self.next_control = self.visited.get() + CONTROL_PERIOD;
        (self.control)(&Progress { round: self.round, derived, bytes })
    }
}

impl Maintenance<'_> {
    fn is_ordinary(&self, [s, p, _]: &Triple) -> bool {
        matches!(self.terms.kind(*s), Kind::Iri | Kind::Blank) && self.terms.kind(*p) == Kind::Iri
    }

    /// Calcule la fermeture d'un graphe entier : à la sortie, l'union des triplets
    /// explicites, des axiomes et de `derived` est close par les règles. `derived`
    /// contient à l'entrée l'amorce propre au graphe, et rien d'autre.
    ///
    /// Le résultat est celui de [`crate::engine::Saturation::run`] ; chaque fait n'est
    /// confronté aux règles qu'une fois, au lieu d'une fois par tour.
    ///
    /// `control` est appelée régulièrement ; une erreur interrompt le calcul et est
    /// rendue telle quelle. `derived` contient alors un résultat partiel.
    pub fn build<D: Derived, E>(
        &self,
        derived: &mut D,
        control: &mut dyn FnMut(&Progress) -> Result<(), E>,
    ) -> Result<Stats, E> {
        let mut watch = Watch::new(control);
        let mut fresh = Fresh::new();
        {
            // Premier tour : chaque triplet explicite, chaque triplet de l'amorce.
            let known: &D = derived;
            let mut failure = None;
            let mut first = |fact: Triple| -> bool {
                match self.propose(known, &fact, &mut fresh, &mut watch) {
                    Ok(()) => true,
                    Err(error) => {
                        failure = Some(error);
                        false
                    }
                }
            };
            let _ = self.explicit.scan(0, 0, 0, &mut first) && known.scan(0, 0, 0, &mut first);
            if let Some(error) = failure {
                return Err(error);
            }
        }
        let mut stats = Stats::default();
        self.propagate(derived, fresh, &mut watch, &mut |_| {}, &mut stats)?;
        stats.visited = watch.visited.get();
        Ok(stats)
    }

    /// Confronte un fait à toutes les règles et note, dans `fresh`, les conclusions qui
    /// ne sont pas déjà des faits.
    fn propose<D: Derived, E>(&self, derived: &D, fact: &Triple, fresh: &mut Fresh, watch: &mut Watch<'_, E>) -> Result<(), E> {
        let layers: [&dyn Source; 3] = [self.explicit, self.axioms, derived];
        let search = Search { terms: self.terms, layers: &layers, excluded: None, visited: &watch.visited, memo: Some(&watch.memo), narrowed: Narrowed::NOTHING, counted: None };
        for trigger in &self.program.triggers {
            search.fire(trigger, fact, &mut |head| {
                // Le fait lui-même (toute propriété est sous-propriété d'elle-même) est connu.
                if head == *fact || fresh.seen(head) || (self.ordinary && !self.is_ordinary(&head)) {
                    return true;
                }
                if !self.explicit.contains(&head) && !self.axioms.contains(&head) && !derived.contains(&head) {
                    fresh.push(head);
                }
                true
            });
        }
        watch.tick(derived.len(), derived.bytes() + fresh.bytes())
    }

    /// Ajoute à `derived` les conclusions notées, puis leurs conséquences, jusqu'au
    /// point fixe. `inserted` reçoit chaque lot ajouté.
    fn propagate<D: Derived, E>(
        &self,
        derived: &mut D,
        mut fresh: Fresh,
        watch: &mut Watch<'_, E>,
        inserted: &mut dyn FnMut(&[Triple]),
        stats: &mut Stats,
    ) -> Result<(), E> {
        loop {
            stats.rounds += 1;
            let mut batch = fresh.take();
            batch.retain(|triple| !derived.contains(triple));
            // Un contrôle par tour au moins : les petits calculs y sont soumis aussi.
            watch.check(derived.len(), derived.bytes() + batch.capacity() * std::mem::size_of::<Triple>())?;
            if batch.is_empty() {
                return Ok(());
            }
            stats.added += derived.insert_all(batch.clone());
            // Les faits ont changé : les recherches retenues ne valent plus.
            watch.memo.clear();
            inserted(&batch);
            if crate::mutation::is("maintain:single-round") {
                return Ok(());
            }
            watch.round += 1;
            for fact in &batch {
                self.propose(&*derived, fact, &mut fresh, watch)?;
            }
        }
    }

    /// Met `derived` à jour après un changement du graphe : à l'entrée, `derived` est la
    /// fermeture de l'état ancien ; à la sortie, celle de l'état nouveau.
    ///
    /// Précisément, en notant E les triplets explicites, B les axiomes et A l'amorce
    /// propre au graphe : `derived` vaut, à l'entrée, la fermeture de E ∪ B ∪ A privée
    /// de E et de B — pour les valeurs anciennes de E et de A — et, à la sortie, la même
    /// chose pour leurs valeurs nouvelles. `is_axiom` dit si un triplet est dans la
    /// valeur nouvelle de A.
    ///
    /// Rend `None` si le traitement des retraits a dépassé le travail permis
    /// ([`Maintenance::removal_effort`]) : la fermeture est à recalculer.
    ///
    /// `control` est appelée régulièrement ; une erreur interrompt le calcul et est
    /// rendue telle quelle. Dans les deux cas, `derived` est dans un état quelconque.
    pub fn apply<D: Derived, E>(
        &self,
        derived: &mut D,
        delta: &Delta<'_>,
        is_axiom: &dyn Fn(&Triple) -> bool,
        control: &mut dyn FnMut(&Progress) -> Result<(), E>,
    ) -> Result<Option<Outcome>, E> {
        let mut watch = Watch::new(control);
        let mut outcome = Outcome::default();

        // Un triplet qui n'est plus explicite mais reste un axiome du graphe reste un
        // fait : il passe du côté des déduits.
        let kept_axioms: Vec<Triple> =
            delta.removed.iter().copied().filter(|triple| !self.axioms.contains(triple) && is_axiom(triple)).collect();
        if !kept_axioms.is_empty() && !crate::mutation::is("maintain:stated-axiom-lost") {
            outcome.inserted.extend(&kept_axioms);
            derived.insert_all(kept_axioms);
        }

        // ----- retraits ------------------------------------------------------------
        // Faits qui ont perdu ce qui les rendait acquis : triplets qui ne sont plus
        // explicites, axiomes du graphe qui ne valent plus.
        let lost_explicit: Vec<Triple> =
            delta.removed.iter().copied().filter(|triple| !self.axioms.contains(triple) && !is_axiom(triple)).collect();
        let lost_axioms: Vec<Triple> = delta
            .seed_removed
            .iter()
            .copied()
            .filter(|triple| derived.contains(triple) && !self.explicit.contains(triple) && !is_axiom(triple))
            .filter(|_| !crate::mutation::is("maintain:axioms-not-withdrawn"))
            .collect();
        if !lost_explicit.is_empty() || !lost_axioms.is_empty() {
            let former = crate::index::TripleSet::from_triples(lost_explicit.clone());
            let mut deletion = Deletion {
                maintenance: self,
                is_axiom,
                derived: &*derived,
                former: &former,
                checked: Facts::default(),
                proved: Proved::default(),
                delayed: Facts::default(),
                disproved: Facts::default(),
                trail: Vec::new(),
            };
            // Faits à examiner : ceux qui ont perdu ce qui les rendait acquis, puis ce
            // que les faits réfutés servaient à établir.
            let mut queue: Vec<Triple> = lost_explicit.iter().chain(&lost_axioms).copied().collect();
            let mut queued: Facts = queue.iter().copied().collect();
            while let Some(fact) = queue.pop() {
                if watch.visited.get() > self.removal_effort {
                    return Ok(None);
                }
                deletion.check(fact, &mut watch)?;
                // La recherche a pu réfuter d'autres faits que celui-ci : leurs
                // conséquences sont à examiner aussi.
                for unproved in deletion.settle() {
                    if queued.insert(unproved) {
                        queue.push(unproved);
                    }
                }
                if deletion.proved.contains(&fact) {
                    continue;
                }
                deletion.disproved.insert(fact);
                if crate::mutation::is("maintain:deletion-not-propagated") {
                    continue;
                }
                // Ce que le fait servait à établir est à examiner à son tour.
                deletion.consequences(&fact, &watch.visited, &watch.memo, &mut |head| {
                    if queued.insert(head) {
                        queue.push(head);
                    }
                });
                let working = deletion.bytes() + (queue.capacity() + queued.capacity()) * FACT_BYTES;
                watch.tick(derived.len(), derived.bytes() + working)?;
            }
            outcome.checked = deletion.checked.len();
            let Deletion { proved, disproved, .. } = deletion;
            let mut deleted: Vec<Triple> = disproved.iter().copied().filter(|triple| derived.contains(triple)).collect();
            deleted.sort_unstable();
            derived.remove_all(&deleted);
            outcome.deleted.extend(&deleted);
            // Un triplet qui n'est plus explicite mais se déduit encore reste un fait.
            let still_derived: Vec<Triple> = lost_explicit
                .iter()
                .copied()
                .filter(|triple| proved.contains(triple) && !crate::mutation::is("maintain:removed-not-rederived"))
                .collect();
            outcome.inserted.extend(&still_derived);
            derived.insert_all(still_derived);
        }
        // Les ajouts consultent d'autres faits que les retraits.
        watch.memo.clear();

        // ----- ajouts --------------------------------------------------------------
        // Un triplet devenu explicite qui était déjà un fait ne change rien, sinon qu'il
        // n'est plus à tenir parmi les déduits.
        let mut fresh = Fresh::new();
        let mut frontier: Vec<Triple> = Vec::new();
        let mut now_explicit: Vec<Triple> = Vec::new();
        for triple in delta.added {
            if derived.contains(triple) {
                now_explicit.push(*triple);
            } else if !self.axioms.contains(triple) {
                frontier.push(*triple);
            }
        }
        if !crate::mutation::is("maintain:explicit-kept-derived") {
            now_explicit.sort_unstable();
            derived.remove_all(&now_explicit);
            outcome.deleted.extend(&now_explicit);
        }
        // Les axiomes nouveaux du graphe sont des faits nouveaux.
        let mut new_axioms: Vec<Triple> = delta
            .seed_added
            .iter()
            .copied()
            .filter(|triple| !self.explicit.contains(triple) && !self.axioms.contains(triple) && !derived.contains(triple))
            .filter(|_| !crate::mutation::is("maintain:axioms-not-added"))
            .collect();
        new_axioms.sort_unstable();
        new_axioms.dedup();
        if !new_axioms.is_empty() {
            derived.insert_all(new_axioms.clone());
            outcome.inserted.extend(&new_axioms);
            frontier.extend(&new_axioms);
        }
        for fact in &frontier {
            self.propose(&*derived, fact, &mut fresh, &mut watch)?;
        }
        let mut stats = Stats::default();
        let mut inserted = std::mem::take(&mut outcome.inserted);
        self.propagate(derived, fresh, &mut watch, &mut |batch| inserted.extend(batch), &mut stats)?;
        inserted.sort_unstable();
        inserted.dedup();
        outcome.inserted = inserted;
        outcome.deleted.sort_unstable();
        outcome.deleted.dedup();
        outcome.rounds = stats.rounds;
        outcome.visited = watch.visited.get();
        Ok(Some(outcome))
    }
}

/// Recherche d'une preuve d'un fait : état d'avancement.
struct Frame {
    fact: Triple,
    /// Prémisses des façons d'établir le fait relevées jusqu'ici, mises bout à bout.
    premises: Vec<Triple>,
    /// Rang, dans `premises`, de la prochaine à examiner.
    cursor: usize,
    /// Nombre de façons déjà relevées.
    enumerated: usize,
    /// Nombre de façons à relever au prochain appel.
    chunk: usize,
    /// Vrai quand toutes les façons ont été relevées.
    exhausted: bool,
}

/// Traitement des retraits.
///
/// Les faits de l'état ancien sont : les triplets explicites de l'état nouveau, les
/// axiomes, les triplets qui ne sont plus explicites (`former`) et les déduits. Chaque
/// fait examiné finit prouvé — il reste — ou réfuté — il part.
struct Deletion<'a, D: Derived> {
    maintenance: &'a Maintenance<'a>,
    is_axiom: &'a dyn Fn(&Triple) -> bool,
    derived: &'a D,
    /// Triplets qui ne sont plus explicites ni acquis autrement.
    former: &'a crate::index::TripleSet,
    /// Faits dont une preuve a été cherchée, ou l'est en ce moment.
    checked: Facts,
    /// Faits dont une preuve fondée est connue.
    proved: Proved,
    /// Faits établis par des faits prouvés, mais dont personne n'a encore demandé la
    /// preuve : ils seront prouvés dès qu'on la demandera.
    delayed: Facts,
    /// Faits sans preuve : ils ne servent plus à en établir d'autres.
    disproved: Facts,
    /// Faits dont la recherche en cours a entrepris l'examen.
    trail: Vec<Triple>,
}

impl<D: Derived> Deletion<'_, D> {
    /// Vrai si le fait est acquis sans preuve : explicite, axiome.
    fn asserted(&self, triple: &Triple) -> bool {
        self.maintenance.explicit.contains(triple) || self.maintenance.axioms.contains(triple) || (self.is_axiom)(triple)
    }

    /// Faits que `fact` servait à établir et qui pourraient ne plus tenir : les déduits
    /// qui ne sont pas acquis par ailleurs.
    fn consequences(&self, fact: &Triple, visited: &Cell<u64>, memo: &Memo, visit: &mut dyn FnMut(Triple)) {
        let maintenance = self.maintenance;
        let layers: [&dyn Source; 4] = [maintenance.explicit, maintenance.axioms, self.former, self.derived];
        // Les faits déjà réfutés comptent : celui qui s'appuyait sur deux faits réfutés
        // doit être examiné quel que soit l'ordre dans lequel ils le sont. Ces faits-là
        // ne changent pas de tout le traitement des retraits.
        let search = Search { terms: maintenance.terms, layers: &layers, excluded: None, visited, memo: Some(memo), narrowed: Narrowed::NOTHING, counted: None };
        for trigger in &maintenance.program.triggers {
            search.fire(trigger, fact, &mut |head| {
                if self.derived.contains(&head) && !self.asserted(&head) {
                    visit(head);
                }
                true
            });
        }
    }

    /// Note le fait comme prouvé, puis tout fait examiné que des faits prouvés
    /// établissent désormais.
    fn prove(&mut self, fact: Triple, visited: &Cell<u64>) {
        let mut pending = vec![fact];
        while let Some(fact) = pending.pop() {
            if !self.proved.insert(fact) {
                continue;
            }
            let Deletion { maintenance, proved, checked, delayed, .. } = self;
            let layers: [&dyn Source; 1] = [&*proved];
            let search = Search { terms: maintenance.terms, layers: &layers, excluded: None, visited, memo: None, narrowed: Narrowed::NOTHING, counted: None };
            for trigger in &maintenance.program.triggers {
                search.fire(trigger, &fact, &mut |head| {
                    if !checked.contains(&head) {
                        delayed.insert(head);
                    } else if !proved.contains(&head) {
                        pending.push(head);
                    }
                    true
                });
            }
        }
    }

    /// Relève les prochaines façons d'établir le fait de `frame` parmi les faits non
    /// réfutés, et met leurs prémisses à examiner.
    fn load(&self, frame: &mut Frame, visited: &Cell<u64>) {
        let maintenance = self.maintenance;
        let layers: [&dyn Source; 4] = [maintenance.explicit, maintenance.axioms, self.former, self.derived];
        let search = Search { terms: maintenance.terms, layers: &layers, excluded: Some(&self.disproved), visited, memo: None, narrowed: Narrowed::NOTHING, counted: None };
        let fact = frame.fact;
        let (mut skipped, mut taken) = (0, 0);
        let mut premises = std::mem::take(&mut frame.premises);
        premises.clear();
        for conclusion in &maintenance.program.conclusions {
            let mut bindings = [0; MAX_VARIABLES];
            if !unify_pattern(&conclusion.head, &fact, &mut bindings) {
                continue;
            }
            let all = ((1u16 << conclusion.body.len()) - 1) as u8;
            let completed = search.solve(&conclusion.body, all, &mut bindings, &mut |bindings| {
                if skipped < frame.enumerated {
                    skipped += 1;
                    return true;
                }
                taken += 1;
                let start = premises.len();
                for premise in &conclusion.body {
                    if let Premise::Triple(pattern) = premise {
                        let premise = instantiate(pattern, bindings);
                        if premise == fact {
                            // Le fait ne saurait s'établir lui-même.
                            premises.truncate(start);
                            break;
                        }
                        premises.push(premise);
                    }
                }
                taken < frame.chunk
            });
            if !completed {
                break;
            }
        }
        frame.exhausted = taken < frame.chunk;
        frame.enumerated += taken;
        frame.chunk = frame.chunk.saturating_mul(8);
        frame.cursor = 0;
        frame.premises = premises;
    }

    /// Cherche une preuve fondée de `root` parmi les faits non réfutés. Au retour, tout
    /// fait examiné qui a une telle preuve est noté prouvé ; [`Deletion::settle`] dit
    /// alors lesquels n'en ont pas.
    ///
    /// La recherche remonte des conclusions aux prémisses sans récursion : sa
    /// profondeur est celle des chaînes de déduction du graphe, qui n'est pas bornée.
    fn check<E>(&mut self, root: Triple, watch: &mut Watch<'_, E>) -> Result<(), E> {
        if !self.checked.insert(root) {
            return Ok(());
        }
        if self.asserted(&root) || self.delayed.contains(&root) {
            self.prove(root, &watch.visited);
            return Ok(());
        }
        if crate::mutation::is("maintain:no-proof-search") {
            return Ok(());
        }
        let frame = |fact: Triple| Frame { fact, premises: Vec::new(), cursor: 0, enumerated: 0, chunk: 4, exhausted: false };
        self.trail.push(root);
        let mut stack = vec![frame(root)];
        while let Some(current) = stack.last_mut() {
            if self.proved.contains(&current.fact) {
                stack.pop();
                continue;
            }
            if current.cursor < current.premises.len() {
                let premise = current.premises[current.cursor];
                current.cursor += 1;
                // Un fait déjà examiné est prouvé, sans preuve, ou en cours d'examen plus
                // bas dans la pile : dans les trois cas il n'y a rien à faire ici. C'est
                // ce qui écarte les preuves qui tournent en rond.
                let fresh = self.checked.insert(premise) || crate::mutation::is("maintain:circular-proofs");
                if fresh {
                    if self.asserted(&premise) || self.delayed.contains(&premise) {
                        self.prove(premise, &watch.visited);
                    } else if crate::mutation::is("maintain:circular-proofs") {
                        // Mutation : un fait en cours d'examen est tenu pour prouvé.
                        self.prove(premise, &watch.visited);
                    } else {
                        self.trail.push(premise);
                        stack.push(frame(premise));
                    }
                }
                continue;
            }
            if current.exhausted {
                stack.pop();
                continue;
            }
            self.load(current, &watch.visited);
            // Les prémisses acquises d'abord : une façon qui ne repose que sur elles
            // prouve le fait sans qu'il faille chercher la preuve d'aucun autre.
            for index in 0..current.premises.len() {
                let premise = current.premises[index];
                if !self.checked.contains(&premise) && (self.asserted(&premise) || self.delayed.contains(&premise)) {
                    self.checked.insert(premise);
                    self.prove(premise, &watch.visited);
                }
            }
            watch.tick(self.derived.len(), self.derived.bytes() + self.bytes())?;
        }
        Ok(())
    }

    /// Mémoire des tables de travail, en octets, à peu de chose près : elle compte, le
    /// temps du calcul, dans celle que le contrôle surveille.
    fn bytes(&self) -> usize {
        (self.checked.capacity() + self.delayed.capacity() + self.disproved.capacity() + self.trail.capacity()) * FACT_BYTES
            + self.proved.spo.len() * 3 * FACT_BYTES
    }

    /// Clôt une recherche : tout fait qu'elle a examiné sans le prouver est sans preuve,
    /// et noté réfuté. Renvoie ces faits.
    ///
    /// Un fait examiné l'a été jusqu'au bout — toutes les façons de l'établir ont été
    /// relevées, toutes leurs prémisses examinées — ou bien il est prouvé. S'il avait
    /// une preuve fondée, toutes les prémisses de cette preuve seraient donc examinées,
    /// et prouvées de proche en proche à partir des faits acquis : lui aussi.
    fn settle(&mut self) -> Vec<Triple> {
        let mut unproved = std::mem::take(&mut self.trail);
        unproved.retain(|fact| !self.proved.contains(fact));
        self.disproved.extend(&unproved);
        unproved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Saturation;
    use crate::index::{LayeredSet, TripleSet};
    use crate::rule::Atom::{Const, Var};

    /// Termes d'essai : 1 à 99 sont des IRI, 100 à 199 des littéraux, 200 et plus des
    /// termes-triplets décrits par la table.
    struct TestTerms {
        triples: Vec<(Term, Triple)>,
    }

    impl Terms for TestTerms {
        fn kind(&self, term: Term) -> Kind {
            match term {
                0..100 => Kind::Iri,
                100..200 => Kind::Literal,
                _ => Kind::Triple,
            }
        }

        fn triple(&self, term: Term) -> Option<Triple> {
            self.triples.iter().find(|(id, _)| *id == term).map(|(_, components)| *components)
        }

        fn datatypes(&self, literal: Term, visit: &mut dyn FnMut(Term)) {
            if self.kind(literal) == Kind::Literal {
                visit(90);
            }
        }

        fn triple_terms(&self) -> Option<(Term, Term)> {
            Some((200, Term::MAX))
        }
    }

    const NO_TRIPLE_TERMS: TestTerms = TestTerms { triples: Vec::new() };

    fn triple(s: Atom, p: Atom, o: Atom) -> Premise {
        Premise::Triple(Pattern::new(s, p, o))
    }

    /// Transitivité de la propriété 5.
    fn transitivity() -> Rule {
        Rule {
            name: "transitivité",
            body: vec![triple(Var(0), Const(5), Var(1)), triple(Var(1), Const(5), Var(2))],
            head: vec![Pattern::new(Var(0), Const(5), Var(2))],
        }
    }

    /// (x 6 y) ⟹ (x 5 y) et (y 5 x) : la propriété 6 rend la propriété 5 symétrique.
    fn both_ways() -> Rule {
        Rule {
            name: "aller-retour",
            body: vec![triple(Var(0), Const(6), Var(1))],
            head: vec![Pattern::new(Var(0), Const(5), Var(1)), Pattern::new(Var(1), Const(5), Var(0))],
        }
    }

    /// Fermeture recalculée par le moteur de référence.
    fn recomputed(rules: &[Rule], terms: &TestTerms, explicit: &[Triple]) -> Vec<Triple> {
        let explicit = TripleSet::from_triples(explicit.to_vec());
        let none = TripleSet::new();
        let mut derived = TripleSet::new();
        Saturation { rules, terms, fixed: &[&explicit, &none], ordinary: false }.run_to_completion(&mut derived);
        derived.iter().collect()
    }

    /// Applique à un graphe une suite de changements (ajouts, retraits) ; après chacun,
    /// la fermeture maintenue doit être celle que le moteur de référence recalcule.
    fn follow(rules: &[Rule], terms: &TestTerms, start: &[Triple], steps: &[(&[Triple], &[Triple])]) {
        let program = Program::new(rules);
        let none = TripleSet::new();
        let mut explicit = TripleSet::from_triples(start.to_vec());
        let mut derived = LayeredSet::new();
        {
            let maintenance = Maintenance { program: &program, terms, explicit: &explicit, axioms: &none, ordinary: false, removal_effort: u64::MAX };
            maintenance.build::<_, ()>(&mut derived, &mut |_| Ok(())).unwrap();
        }
        assert_eq!(derived.iter().collect::<Vec<_>>(), recomputed(rules, terms, start), "construction");
        for (step, (added, removed)) in steps.iter().enumerate() {
            let added: Vec<Triple> = added.iter().copied().filter(|t| !explicit.contains(t)).collect();
            let removed: Vec<Triple> = removed.iter().copied().filter(|t| explicit.contains(t) && !added.contains(t)).collect();
            explicit.remove_all(&removed);
            explicit.insert_all(added.clone());
            let maintenance = Maintenance { program: &program, terms, explicit: &explicit, axioms: &none, ordinary: false, removal_effort: u64::MAX };
            let delta = Delta { added: &added, removed: &removed, ..Delta::default() };
            let before: Vec<Triple> = derived.iter().collect();
            let outcome = maintenance.apply::<_, ()>(&mut derived, &delta, &|_| false, &mut |_| Ok(())).unwrap().expect("sans borne");
            let expected = recomputed(rules, terms, explicit.as_slice());
            let after: Vec<Triple> = derived.iter().collect();
            assert_eq!(after, expected, "étape {step}");
            // Le bilan dit ce qui est entré et sorti.
            assert!(after.iter().all(|t| before.contains(t) || outcome.inserted.contains(t)), "étape {step} : entrées");
            assert!(before.iter().all(|t| after.contains(t) || outcome.deleted.contains(t)), "étape {step} : sorties");
        }
    }

    #[test]
    fn a_chain_grows_and_shrinks() {
        let chain: Vec<Triple> = (1..8).map(|i| [i, 5, i + 1]).collect();
        follow(
            &[transitivity()],
            &NO_TRIPLE_TERMS,
            &chain,
            &[
                // Un maillon de plus, au bout ; puis un pont entre deux chaînes.
                (&[[8, 5, 9]], &[]),
                (&[[20, 5, 21], [21, 5, 22]], &[]),
                (&[[9, 5, 20]], &[]),
                // Le pont saute : les deux chaînes se séparent.
                (&[], &[[9, 5, 20]]),
                // Un maillon du milieu saute.
                (&[], &[[4, 5, 5]]),
                // Il revient pendant qu'un autre part.
                (&[[4, 5, 5]], &[[2, 5, 3]]),
                (&[], &[[1, 5, 2], [3, 5, 4], [5, 5, 6]]),
            ],
        );
    }

    #[test]
    fn a_deduced_triple_survives_while_another_proof_remains() {
        // Deux chemins de 1 à 4 : par 2 et par 3.
        let start = [[1, 5, 2], [2, 5, 4], [1, 5, 3], [3, 5, 4]];
        follow(
            &[transitivity()],
            &NO_TRIPLE_TERMS,
            &start,
            &[
                // Un chemin tombe : (1 5 4) tient par l'autre.
                (&[], &[[1, 5, 2]]),
                // L'autre tombe : (1 5 4) part.
                (&[], &[[3, 5, 4]]),
            ],
        );
    }

    #[test]
    fn facts_that_only_support_each_other_do_not_survive() {
        // Un cycle : chaque triplet déduit s'établit aussi par d'autres triplets déduits.
        // Quand un maillon explicite part, les déduits qui en dépendaient ne se
        // soutiennent pas mutuellement.
        let cycle = [[1, 5, 2], [2, 5, 3], [3, 5, 1]];
        follow(
            &[transitivity()],
            &NO_TRIPLE_TERMS,
            &cycle,
            &[
                (&[], &[[3, 5, 1]]),
                (&[[3, 5, 1]], &[]),
                (&[], &[[1, 5, 2], [2, 5, 3]]),
            ],
        );
        // La même chose quand le cycle ne tient que par des triplets déduits.
        follow(
            &[transitivity(), both_ways()],
            &NO_TRIPLE_TERMS,
            &[[1, 6, 2], [2, 6, 3]],
            &[(&[], &[[1, 6, 2]]), (&[[1, 6, 2]], &[[2, 6, 3]]), (&[], &[[1, 6, 2]])],
        );
    }

    #[test]
    fn explicit_and_deduced_triples_change_places() {
        let start = [[1, 5, 2], [2, 5, 3]];
        follow(
            &[transitivity()],
            &NO_TRIPLE_TERMS,
            &start,
            &[
                // (1 5 3), déduit, est énoncé : il n'est plus compté parmi les déduits.
                (&[[1, 5, 3]], &[]),
                // Il n'est plus énoncé, mais se déduit toujours.
                (&[], &[[1, 5, 3]]),
                // Énoncé de nouveau, puis privé de sa déduction : il reste, explicite.
                (&[[1, 5, 3]], &[]),
                (&[], &[[2, 5, 3]]),
                // Enfin retiré : plus rien.
                (&[], &[[1, 5, 3]]),
            ],
        );
    }

    #[test]
    fn inspections_are_maintained() {
        let terms = TestTerms { triples: vec![(200, [1, 2, 201]), (201, [3, 4, 100])] };
        // Tout terme apparaissant dans l'objet d'un triplet est marqué (prédicat 7).
        let appears = Rule {
            name: "apparaît",
            body: vec![triple(Var(0), Var(1), Var(2)), Premise::Appears { within: 2, term: 3 }],
            head: vec![Pattern::new(Var(3), Const(7), Const(8))],
        };
        // Le prédicat d'un terme-triplet qui apparaît dans un objet est marqué (prédicat 9).
        let component = Rule {
            name: "composant",
            body: vec![
                triple(Var(0), Var(1), Var(2)),
                Premise::Appears { within: 2, term: 3 },
                Premise::TripleTerm { term: 3, s: 4, p: 5, o: 6 },
            ],
            head: vec![Pattern::new(Var(5), Const(9), Const(8))],
        };
        // Un littéral qui apparaît dans un objet reçoit ses types.
        let datatype = Rule {
            name: "type",
            body: vec![
                triple(Var(0), Var(1), Var(2)),
                Premise::Appears { within: 2, term: 3 },
                Premise::Datatype { literal: 3, datatype: 4 },
            ],
            head: vec![Pattern::new(Var(3), Const(10), Var(4))],
        };
        // Garde : seule une IRI marquée est recopiée (prédicat 11).
        let guard = Rule {
            name: "garde",
            body: vec![triple(Var(0), Const(7), Const(8)), Premise::Iri(0)],
            head: vec![Pattern::new(Var(0), Const(11), Const(8))],
        };
        let rules = [appears, component, datatype, guard];
        follow(
            &rules,
            &terms,
            &[[20, 21, 200], [22, 21, 100]],
            &[
                // Le littéral 100 reste dans le terme-triplet 201, lui-même dans 200.
                (&[], &[[22, 21, 100]]),
                // Le terme-triplet part ; le littéral revient, seul.
                (&[[22, 21, 100]], &[[20, 21, 200]]),
                // Le terme-triplet intérieur est énoncé directement.
                (&[[23, 21, 201]], &[[22, 21, 100]]),
                (&[[20, 21, 200]], &[[23, 21, 201]]),
                (&[], &[[20, 21, 200]]),
            ],
        );
    }

    #[test]
    fn axioms_of_the_graph_come_and_go() {
        let program = Program::new(&[transitivity()]);
        let none = TripleSet::new();
        // L'axiome (2 5 3) vaut tant que le terme 2 figure dans le graphe.
        let axiom = [2, 5, 3];
        let mut explicit = TripleSet::from_triples(vec![[1, 5, 2]]);
        let mut derived = LayeredSet::from_set(TripleSet::from_triples(vec![axiom]));
        let build = |explicit: &TripleSet, derived: &mut LayeredSet| {
            let maintenance = Maintenance { program: &program, terms: &NO_TRIPLE_TERMS, explicit, axioms: &none, ordinary: false, removal_effort: u64::MAX };
            maintenance.build::<_, ()>(derived, &mut |_| Ok(())).unwrap();
        };
        build(&explicit, &mut derived);
        assert_eq!(derived.iter().collect::<Vec<_>>(), vec![[1, 5, 3], [2, 5, 3]]);
        let apply = |explicit: &TripleSet, derived: &mut LayeredSet, delta: Delta<'_>, holds: bool| {
            let maintenance = Maintenance { program: &program, terms: &NO_TRIPLE_TERMS, explicit, axioms: &none, ordinary: false, removal_effort: u64::MAX };
            maintenance.apply::<_, ()>(derived, &delta, &|triple| holds && *triple == axiom, &mut |_| Ok(())).unwrap().expect("sans borne")
        };
        // L'axiome est énoncé : il n'est plus tenu parmi les déduits.
        explicit.insert_all(vec![axiom]);
        apply(&explicit, &mut derived, Delta { added: &[axiom], ..Delta::default() }, true);
        assert_eq!(derived.iter().collect::<Vec<_>>(), vec![[1, 5, 3]]);
        // Il n'est plus énoncé, mais vaut toujours : il y revient.
        explicit.remove_all(&[axiom]);
        apply(&explicit, &mut derived, Delta { removed: &[axiom], ..Delta::default() }, true);
        assert_eq!(derived.iter().collect::<Vec<_>>(), vec![[1, 5, 3], [2, 5, 3]]);
        // Le terme 2 quitte le graphe : l'axiome ne vaut plus, sa conséquence non plus.
        explicit.remove_all(&[[1, 5, 2]]);
        let outcome = apply(&explicit, &mut derived, Delta { removed: &[[1, 5, 2]], seed_removed: &[axiom], ..Delta::default() }, false);
        assert!(derived.is_empty());
        assert_eq!(outcome.deleted, vec![[1, 5, 3], [2, 5, 3]]);
        // Il revient avec le terme.
        explicit.insert_all(vec![[1, 5, 2]]);
        apply(&explicit, &mut derived, Delta { added: &[[1, 5, 2]], seed_added: &[axiom], ..Delta::default() }, true);
        assert_eq!(derived.iter().collect::<Vec<_>>(), vec![[1, 5, 3], [2, 5, 3]]);
    }

    #[test]
    fn removals_give_up_beyond_the_effort_allowed() {
        // Une chaîne et sa fermeture transitive : retirer le premier maillon fait chercher
        // une preuve à tout ce qui en partait.
        let chain: Vec<Triple> = (1..40).map(|i| [i, 5, i + 1]).collect();
        let program = Program::new(&[transitivity()]);
        let none = TripleSet::new();
        let mut explicit = TripleSet::from_triples(chain.clone());
        let mut derived = LayeredSet::new();
        let build = Maintenance { program: &program, terms: &NO_TRIPLE_TERMS, explicit: &explicit, axioms: &none, ordinary: false, removal_effort: 0 };
        build.build::<_, ()>(&mut derived, &mut |_| Ok(())).unwrap();
        explicit.remove_all(&[[1, 5, 2]]);
        let delta = Delta { removed: &[[1, 5, 2]], ..Delta::default() };
        let apply = |effort: u64, derived: &mut LayeredSet| {
            let maintenance =
                Maintenance { program: &program, terms: &NO_TRIPLE_TERMS, explicit: &explicit, axioms: &none, ordinary: false, removal_effort: effort };
            maintenance.apply::<_, ()>(derived, &delta, &|_| false, &mut |_| Ok(())).unwrap()
        };
        let unbounded = apply(u64::MAX, &mut derived.clone()).expect("sans borne, la maintenance aboutit");
        assert_eq!(unbounded.deleted.len(), 38);
        assert!(unbounded.visited > 100, "{}", unbounded.visited);
        // Sous une borne plus basse que le travail nécessaire, elle renonce…
        assert!(apply(unbounded.visited / 2, &mut derived.clone()).is_none());
        assert!(apply(0, &mut derived.clone()).is_none());
        // … et aboutit dès que la borne le couvre.
        assert_eq!(apply(unbounded.visited, &mut derived.clone()), Some(unbounded));
        // Les ajouts ne sont pas bornés.
        explicit.insert_all(vec![[1, 5, 2], [40, 5, 41]]);
        let delta = Delta { added: &[[40, 5, 41]], ..Delta::default() };
        let maintenance = Maintenance { program: &program, terms: &NO_TRIPLE_TERMS, explicit: &explicit, axioms: &none, ordinary: false, removal_effort: 0 };
        let grown = maintenance.apply::<_, ()>(&mut derived, &delta, &|_| false, &mut |_| Ok(())).unwrap().expect("ajout seul");
        assert_eq!(grown.inserted.len(), 39);
    }

    #[test]
    fn building_agrees_with_the_reference_engine() {
        let chain: Vec<Triple> = (1..40).map(|i| [i, 5, i + 1]).collect();
        let program = Program::new(&[transitivity()]);
        let explicit = TripleSet::from_triples(chain.clone());
        let none = TripleSet::new();
        let maintenance = Maintenance { program: &program, terms: &NO_TRIPLE_TERMS, explicit: &explicit, axioms: &none, ordinary: false, removal_effort: u64::MAX };
        let mut derived = TripleSet::new();
        let stats = maintenance.build::<_, ()>(&mut derived, &mut |_| Ok(())).unwrap();
        assert_eq!(derived.iter().collect::<Vec<_>>(), recomputed(&[transitivity()], &NO_TRIPLE_TERMS, &chain));
        assert_eq!(stats.added, derived.len());
        // Le contrôle interrompt le calcul.
        let mut partial = TripleSet::new();
        let outcome = maintenance.build(&mut partial, &mut |progress| if progress.round >= 3 { Err("assez") } else { Ok(()) });
        assert_eq!(outcome, Err("assez"));
        assert!(partial.len() < derived.len());
        assert!(partial.iter().all(|triple| derived.contains(&triple)));
    }
}
