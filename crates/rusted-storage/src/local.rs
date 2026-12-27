//! Dictionnaire de termes vu par une requête.
//!
//! Une requête peut fabriquer des termes absents du magasin (`CONCAT`, `STRDT`,
//! arithmétique, `BNODE()`, gabarits `CONSTRUCT`…). Ces termes reçoivent des
//! identifiants *locaux* (voir [`crate::id`]), valables le temps de la requête et
//! distingués par un bit des identifiants globaux.
//!
//! Règle d'unicité : pour encoder un texte, on consulte d'abord le dictionnaire local,
//! puis le dictionnaire global, et l'on ne crée un identifiant local qu'en dernier
//! recours. Un même terme garde ainsi le même identifiant pendant toute la requête,
//! même si un écrivain l'ajoute entre-temps au dictionnaire global.

use crate::dict::{Dictionary, Interner, Text, dt, inline_literal};
use crate::disk::strings::SharedStr;
use crate::hash::FastMap;
use crate::id::{self, Id};
use rusted_model::vocab::{rdf, xsd};
use rusted_model::{BlankNode, Direction, GraphName, Literal, NamedNode, Subject, Term, Triple};
use std::cell::{Cell, RefCell};
use std::fmt;
use std::ops::Deref;
use std::rc::Rc;

/// Texte d'un terme : emprunté au dictionnaire global, partagé avec le dictionnaire
/// local, petit texte calculé (forme lexicale d'un entier encodé directement), ou vue
/// sur une page de texte du dictionnaire global (mode disque).
#[derive(Clone)]
pub enum StrRef<'a> {
    Global(&'a str),
    Local(Rc<str>),
    Small { buffer: [u8; 24], len: u8 },
    Shared(SharedStr),
}

// La variante du mode disque ne doit pas grossir la valeur : les structures de travail
// des requêtes en contiennent beaucoup.
const _: () = assert!(std::mem::size_of::<StrRef<'static>>() == 32);

impl StrRef<'_> {
    fn small(text: &str) -> Self {
        let mut buffer = [0u8; 24];
        buffer[..text.len()].copy_from_slice(text.as_bytes());
        StrRef::Small { buffer, len: text.len() as u8 }
    }

    pub fn as_str(&self) -> &str {
        self
    }
}

impl Deref for StrRef<'_> {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        match self {
            StrRef::Global(s) => s,
            StrRef::Local(s) => s,
            StrRef::Small { buffer, len } => {
                std::str::from_utf8(&buffer[..usize::from(*len)]).unwrap_or("")
            }
            StrRef::Shared(s) => s,
        }
    }
}

impl fmt::Display for StrRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self)
    }
}

impl fmt::Debug for StrRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

impl PartialEq for StrRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl Eq for StrRef<'_> {}

#[derive(Default)]
struct LocalDict {
    strings: Vec<Rc<str>>,
    string_ids: FastMap<Rc<str>, u64>,
    datatypes: Vec<Rc<str>>,
    datatype_ids: FastMap<Rc<str>, u64>,
    langs: Vec<(Rc<str>, Option<Direction>)>,
    /// Clé `langue` ou `langue--direction`.
    lang_ids: FastMap<Rc<str>, u64>,
    triples: Vec<[Id; 3]>,
    triple_ids: FastMap<[Id; 3], u64>,
    next_bnode: u64,
}

/// Dictionnaire d'une requête : dictionnaire global en lecture seule et dictionnaire
/// local pour les termes créés par la requête.
pub struct TermDict<'a> {
    global: &'a Dictionary,
    local: RefCell<LocalDict>,
    /// Estimation de la mémoire occupée par les termes locaux.
    local_bytes: Cell<u64>,
}

/// Coût fixe estimé d'une chaîne locale, en plus de son texte. Comme pour les
/// structures de travail de l'évaluation, l'estimation vise le moment défavorable où
/// la table de hachage, pleine aux 7/8, double alors que l'ancienne vit encore : trois
/// fois 8/7 de case de 25 octets (86), 8/7 de case du vecteur (19), et le bloc du
/// texte — compteurs partagés, en-tête et arrondi de l'allocateur (39 au plus). Elle a
/// été confrontée à la mémoire réellement allouée pour un million de termes.
const LOCAL_STRING_OVERHEAD: u64 = 144;
/// Coût estimé d'un terme-triplet local : case de la table de hachage au même moment
/// défavorable (trois fois 8/7 de 33 octets) et 8/7 de case du vecteur (28).
const LOCAL_TRIPLE_BYTES: u64 = 144;

fn lang_key(language: &str, direction: Option<Direction>) -> Option<String> {
    direction.map(|d| format!("{language}--{}", d.as_str()))
}

impl<'a> TermDict<'a> {
    pub fn new(global: &'a Dictionary) -> Self {
        Self { global, local: RefCell::new(LocalDict::default()), local_bytes: Cell::new(0) }
    }

    /// Estimation, en octets, de la mémoire occupée par les termes créés par la
    /// requête (absents du dictionnaire global). Elle ne fait que croître : ces
    /// termes vivent autant que le dictionnaire local.
    pub fn local_bytes(&self) -> u64 {
        self.local_bytes.get()
    }

    fn grew(&self, bytes: u64) {
        self.local_bytes.set(self.local_bytes.get().saturating_add(bytes));
    }

    pub fn global(&self) -> &'a Dictionary {
        self.global
    }

    // ----- chaînes -------------------------------------------------------------

    /// Identifiant de chaîne et indicateur « local » du texte `s`.
    fn string(&self, s: &str) -> (u64, bool) {
        {
            let local = self.local.borrow();
            if !local.strings.is_empty() {
                if let Some(&existing) = local.string_ids.get(s) {
                    return (existing, true);
                }
            }
        }
        if let Some(existing) = self.global.lookup_string(s) {
            return (existing, false);
        }
        self.grew(s.len() as u64 + LOCAL_STRING_OVERHEAD);
        let mut local = self.local.borrow_mut();
        let index = local.strings.len() as u64;
        let text: Rc<str> = Rc::from(s);
        local.strings.push(Rc::clone(&text));
        local.string_ids.insert(text, index);
        (index, true)
    }

    #[inline]
    fn text(&self, string: u64, local: bool) -> StrRef<'a> {
        if local {
            StrRef::Local(Rc::clone(&self.local.borrow().strings[string as usize]))
        } else {
            match self.global.text(string) {
                Text::Borrowed(text) => StrRef::Global(text),
                Text::Shared(text) => StrRef::Shared(text),
            }
        }
    }

    fn datatype(&self, iri: &str) -> (u64, bool) {
        {
            let local = self.local.borrow();
            if !local.datatypes.is_empty() {
                if let Some(&existing) = local.datatype_ids.get(iri) {
                    return (existing, true);
                }
            }
        }
        if let Some(existing) = self.global.lookup_datatype(iri) {
            return (existing, false);
        }
        self.grew(iri.len() as u64 + LOCAL_STRING_OVERHEAD);
        let mut local = self.local.borrow_mut();
        let index = local.datatypes.len() as u64;
        let text: Rc<str> = Rc::from(iri);
        local.datatypes.push(Rc::clone(&text));
        local.datatype_ids.insert(text, index);
        (index, true)
    }

    fn lang(&self, language: &str, direction: Option<Direction>) -> (u64, bool) {
        let key = lang_key(language, direction);
        let key = key.as_deref().unwrap_or(language);
        {
            let local = self.local.borrow();
            if !local.langs.is_empty() {
                if let Some(&existing) = local.lang_ids.get(key) {
                    return (existing, true);
                }
            }
        }
        if let Some(existing) = self.global.lookup_lang(language, direction) {
            return (existing, false);
        }
        self.grew(2 * (language.len() as u64 + LOCAL_STRING_OVERHEAD));
        let mut local = self.local.borrow_mut();
        let index = local.langs.len() as u64;
        local.langs.push((Rc::from(language), direction));
        local.lang_ids.insert(Rc::from(key), index);
        (index, true)
    }

    // ----- construction de termes ----------------------------------------------

    pub fn iri(&self, iri: &str) -> Id {
        let (string, local) = self.string(iri);
        id::iri(string, local)
    }

    /// Identifiant local de l'IRI `iri`, si la requête a nommé ce texte quand le
    /// dictionnaire global l'ignorait : c'est alors, jusqu'à la fin de la requête, le
    /// nom que [`TermDict::iri`] lui donne, même si le texte est entré depuis au
    /// dictionnaire global. Ne consulte que le dictionnaire local et ne crée rien.
    pub fn local_iri(&self, iri: &str) -> Option<Id> {
        let local = self.local.borrow();
        if local.strings.is_empty() {
            return None;
        }
        local.string_ids.get(iri).map(|&string| id::iri(string, true))
    }

    pub fn simple_literal(&self, value: &str) -> Id {
        let (string, local) = self.string(value);
        id::string(string, local)
    }

    /// Littéral avec langue ; `language` doit être en minuscules.
    pub fn lang_literal(&self, value: &str, language: &str, direction: Option<Direction>) -> Id {
        let (lang, local_lang) = self.lang(language, direction);
        let (string, local) = self.string(value);
        id::lang_string(string, local, lang, local_lang)
    }

    /// Littéral de texte `value` de même nature que `like` : même langue et même
    /// direction si `like` est un littéral avec langue, littéral simple sinon.
    pub fn string_like(&self, value: &str, like: Id) -> Id {
        let (string, local) = self.string(value);
        if id::kind(like) == id::KIND_LANG {
            id::lang_string(string, local, id::aux(like), id::has_local_aux(like))
        } else {
            id::string(string, local)
        }
    }

    /// Littéral typé ; les formes canoniques usuelles sont encodées directement.
    pub fn typed_literal(&self, value: &str, datatype: &str) -> Id {
        if datatype == xsd::STRING {
            return self.simple_literal(value);
        }
        if let Some(inline) = inline_literal(value, datatype) {
            return inline;
        }
        let (datatype, local_datatype) = self.datatype(datatype);
        let (string, local) = self.string(value);
        id::typed(string, local, datatype, local_datatype)
    }

    /// Littéral d'un type enregistré d'office (voir [`dt`]), sans recherche du type.
    /// La forme lexicale ne doit pas être celle d'une valeur encodable directement.
    pub fn typed_literal_known(&self, value: &str, datatype: u64) -> Id {
        debug_assert!(datatype != dt::STRING && (datatype as usize) < dt::WELL_KNOWN.len());
        let (string, local) = self.string(value);
        id::typed(string, local, datatype, false)
    }

    /// Entier `xsd:integer`.
    pub fn integer(&self, value: i64) -> Id {
        match id::int(value) {
            Some(inline) => inline,
            None => self.typed_literal_known(&value.to_string(), dt::INTEGER),
        }
    }

    pub fn literal(&self, literal: &Literal) -> Id {
        match literal.language() {
            Some(language) => self.lang_literal(literal.value(), language, literal.direction()),
            None => self.typed_literal(literal.value(), literal.datatype()),
        }
    }

    /// Terme-triplet de composants déjà encodés.
    pub fn triple(&self, s: Id, p: Id, o: Id) -> Id {
        {
            let local = self.local.borrow();
            if !local.triples.is_empty() {
                if let Some(&existing) = local.triple_ids.get(&[s, p, o]) {
                    return id::triple(existing, true);
                }
            }
        }
        if !id::is_local(s) && !id::is_local(p) && !id::is_local(o) {
            if let Some(existing) = self.global.lookup_triple(s, p, o) {
                return existing;
            }
        }
        self.grew(LOCAL_TRIPLE_BYTES);
        let mut local = self.local.borrow_mut();
        let index = local.triples.len() as u64;
        local.triples.push([s, p, o]);
        local.triple_ids.insert([s, p, o], index);
        id::triple(index, true)
    }

    /// Terme-triplet calculé pendant une évaluation (fonction `TRIPLE`, gabarit) ;
    /// `None` si son imbrication dépasserait
    /// [`rusted_model::MAX_TRIPLE_TERM_DEPTH`].
    pub fn triple_checked(&self, s: Id, p: Id, o: Id) -> Option<Id> {
        // Seul l'objet d'un terme-triplet peut en être un : la profondeur est la
        // longueur de la chaîne des objets.
        let mut depth = 1;
        let mut current = o;
        while let Some([_, _, object]) = self.triple_components(current) {
            depth += 1;
            if depth > rusted_model::MAX_TRIPLE_TERM_DEPTH {
                return None;
            }
            current = object;
        }
        Some(self.triple(s, p, o))
    }

    /// Identifiant d'un terme-triplet existant, sans en créer.
    pub fn find_triple(&self, s: Id, p: Id, o: Id) -> Option<Id> {
        if let Some(&existing) = self.local.borrow().triple_ids.get(&[s, p, o]) {
            return Some(id::triple(existing, true));
        }
        if id::is_local(s) || id::is_local(p) || id::is_local(o) {
            return None;
        }
        self.global.lookup_triple(s, p, o)
    }

    /// Nœud anonyme neuf, local à la requête.
    pub fn fresh_bnode(&self) -> Id {
        let mut local = self.local.borrow_mut();
        local.next_bnode += 1;
        id::bnode(local.next_bnode, true)
    }

    /// Encode un terme quelconque. Les nœuds anonymes sont associés, par étiquette, à
    /// des nœuds locaux mémorisés dans `blank_nodes`.
    pub fn encode(&self, term: &Term, blank_nodes: &mut FastMap<Box<str>, Id>) -> Id {
        match term {
            Term::NamedNode(n) => self.iri(n.as_str()),
            Term::BlankNode(b) => self.encode_bnode(b.as_str(), blank_nodes),
            Term::Literal(l) => self.literal(l),
            Term::Triple(t) => {
                let s = match &t.subject {
                    Subject::NamedNode(n) => self.iri(n.as_str()),
                    Subject::BlankNode(b) => self.encode_bnode(b.as_str(), blank_nodes),
                };
                let p = self.iri(t.predicate.as_str());
                let o = self.encode(&t.object, blank_nodes);
                // Un terme trop imbriqué (réponse d'un service distant) vaut absence
                // de valeur.
                if o == id::NONE { id::NONE } else { self.triple_checked(s, p, o).unwrap_or(id::NONE) }
            }
        }
    }

    fn encode_bnode(&self, label: &str, blank_nodes: &mut FastMap<Box<str>, Id>) -> Id {
        if let Some(&existing) = blank_nodes.get(label) {
            return existing;
        }
        let fresh = self.fresh_bnode();
        blank_nodes.insert(label.into(), fresh);
        fresh
    }

    /// Encode un terme sans nœud anonyme (constante de requête).
    pub fn encode_ground(&self, term: &Term) -> Id {
        self.encode(term, &mut FastMap::default())
    }

    // ----- décodage ------------------------------------------------------------

    /// Texte de la charge utile d'une IRI ou d'un littéral dont la forme lexicale est
    /// dans un dictionnaire.
    #[inline]
    pub fn payload_str(&self, term: Id) -> StrRef<'a> {
        self.text(id::payload(term), id::has_local_payload(term))
    }

    /// Texte d'une IRI.
    pub fn iri_str(&self, term: Id) -> Option<StrRef<'a>> {
        id::is_iri(term).then(|| self.payload_str(term))
    }

    /// Forme lexicale d'un littéral.
    pub fn lexical(&self, term: Id) -> Option<StrRef<'a>> {
        match id::kind(term) {
            id::KIND_STRING | id::KIND_LANG | id::KIND_TYPED => Some(self.payload_str(term)),
            id::KIND_INT => Some(StrRef::small(&id::int_value(term).to_string())),
            id::KIND_BOOL => {
                Some(StrRef::Global(if id::bool_value(term) { "true" } else { "false" }))
            }
            _ => None,
        }
    }

    /// Étiquette de langue (en minuscules) et direction d'un littéral avec langue.
    pub fn language(&self, term: Id) -> Option<(StrRef<'a>, Option<Direction>)> {
        if id::kind(term) != id::KIND_LANG {
            return None;
        }
        let index = id::aux(term);
        if id::has_local_aux(term) {
            let local = self.local.borrow();
            let (language, direction) = &local.langs[index as usize];
            Some((StrRef::Local(Rc::clone(language)), *direction))
        } else {
            let (language, direction) = self.global.lang(index);
            Some((StrRef::Global(language), direction))
        }
    }

    /// Index global du type de données d'un littéral, s'il est enregistré dans le
    /// dictionnaire global (c'est le cas de tous les types usuels, voir [`dt`]).
    /// Les littéraux avec langue donnent `rdf:langString` ou `rdf:dirLangString`.
    pub fn datatype_index(&self, term: Id) -> Option<u64> {
        match id::kind(term) {
            id::KIND_STRING => Some(dt::STRING),
            id::KIND_INT => Some(dt::INTEGER),
            id::KIND_BOOL => Some(dt::BOOLEAN),
            id::KIND_TYPED if !id::has_local_aux(term) => Some(id::aux(term)),
            id::KIND_LANG => Some(match self.language(term)?.1 {
                Some(_) => dt::DIR_LANG_STRING,
                None => dt::LANG_STRING,
            }),
            _ => None,
        }
    }

    /// IRI du type de données d'un littéral.
    pub fn datatype_iri(&self, term: Id) -> Option<StrRef<'a>> {
        match id::kind(term) {
            id::KIND_STRING => Some(StrRef::Global(xsd::STRING)),
            id::KIND_INT => Some(StrRef::Global(xsd::INTEGER)),
            id::KIND_BOOL => Some(StrRef::Global(xsd::BOOLEAN)),
            id::KIND_LANG => Some(StrRef::Global(match self.language(term)?.1 {
                Some(_) => rdf::DIR_LANG_STRING,
                None => rdf::LANG_STRING,
            })),
            id::KIND_TYPED => {
                let index = id::aux(term);
                Some(if id::has_local_aux(term) {
                    StrRef::Local(Rc::clone(&self.local.borrow().datatypes[index as usize]))
                } else {
                    StrRef::Global(self.global.datatype_iri(index))
                })
            }
            _ => None,
        }
    }

    /// Composants d'un terme-triplet.
    #[inline]
    pub fn triple_components(&self, term: Id) -> Option<[Id; 3]> {
        if !id::is_triple(term) {
            return None;
        }
        let index = id::payload(term);
        Some(if id::has_local_payload(term) {
            self.local.borrow().triples[index as usize]
        } else {
            self.global.triple(index)
        })
    }

    /// Étiquette de sortie d'un nœud anonyme.
    pub fn bnode_label(&self, term: Id) -> String {
        let number = id::payload(term);
        if id::has_local_payload(term) {
            format!("q{number}")
        } else {
            Dictionary::bnode_label(number)
        }
    }

    /// Reconstruit le terme d'un identifiant ; `None` pour [`id::NONE`].
    pub fn decode(&self, term: Id) -> Option<Term> {
        Some(match id::kind(term) {
            id::KIND_IRI => Term::NamedNode(NamedNode::new_unchecked(&*self.payload_str(term))),
            id::KIND_BNODE => Term::BlankNode(BlankNode::new_unchecked(self.bnode_label(term))),
            id::KIND_STRING => Term::Literal(Literal::new_simple(&*self.payload_str(term))),
            id::KIND_LANG => {
                let (language, direction) = self.language(term)?;
                Term::Literal(Literal::new_lang_dir_unchecked(
                    &*self.payload_str(term),
                    &*language,
                    direction,
                ))
            }
            id::KIND_TYPED | id::KIND_INT | id::KIND_BOOL => Term::Literal(Literal::new_typed(
                &*self.lexical(term)?,
                NamedNode::new_unchecked(&*self.datatype_iri(term)?),
            )),
            id::KIND_TRIPLE => {
                let [s, p, o] = self.triple_components(term)?;
                let subject = self.decode(s)?.into_subject()?;
                let Term::NamedNode(predicate) = self.decode(p)? else { return None };
                Term::Triple(Box::new(Triple { subject, predicate, object: self.decode(o)? }))
            }
            _ => return None,
        })
    }

    /// Reconstruit un nom de graphe ; [`id::NONE`] désigne le graphe par défaut.
    pub fn decode_graph(&self, graph: Id) -> Option<GraphName> {
        if graph == id::NONE {
            return Some(GraphName::DefaultGraph);
        }
        match self.decode(graph)? {
            Term::NamedNode(n) => Some(GraphName::NamedNode(n)),
            Term::BlankNode(b) => Some(GraphName::BlankNode(b)),
            _ => None,
        }
    }

    // ----- passage au dictionnaire global --------------------------------------

    /// Convertit un identifiant éventuellement local en identifiant global, en créant
    /// dans le dictionnaire global ce qui manque. Les nœuds anonymes locaux deviennent
    /// des nœuds neufs du magasin, mémorisés dans `blank_nodes` pour garder leur
    /// identité au sein d'une même opération.
    pub fn globalize(
        &self,
        term: Id,
        interner: &mut Interner<'_>,
        blank_nodes: &mut FastMap<Id, Id>,
    ) -> Id {
        if !id::is_local(term) {
            return term;
        }
        match id::kind(term) {
            id::KIND_IRI => interner.iri(&self.payload_str(term)),
            id::KIND_BNODE => *blank_nodes
                .entry(term)
                .or_insert_with(|| self.global.fresh_bnode()),
            id::KIND_STRING => interner.simple_literal(&self.payload_str(term)),
            id::KIND_LANG => match self.language(term) {
                Some((language, direction)) => {
                    interner.lang_literal(&self.payload_str(term), &language, direction)
                }
                None => id::NONE,
            },
            id::KIND_TYPED => match self.datatype_iri(term) {
                Some(datatype) => interner.typed_literal(&self.payload_str(term), &datatype),
                None => id::NONE,
            },
            id::KIND_TRIPLE => match self.triple_components(term) {
                Some([s, p, o]) => {
                    let s = self.globalize(s, interner, blank_nodes);
                    let p = self.globalize(p, interner, blank_nodes);
                    let o = self.globalize(o, interner, blank_nodes);
                    interner.triple(s, p, o)
                }
                None => id::NONE,
            },
            _ => term,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dict::BlankNodeMap;

    fn typed(value: &str, datatype: &str) -> Term {
        Term::Literal(Literal::new_typed(value, NamedNode::new_unchecked(datatype)))
    }

    #[test]
    fn local_terms_round_trip() {
        let (dictionary, mut writer) = Dictionary::new();
        let known = {
            let mut interner = dictionary.interner(&mut writer);
            let known = interner.iri("http://e/known");
            interner.lang("fr", None);
            interner.publish();
            known
        };
        let dict = TermDict::new(&dictionary);
        let terms = vec![
            Term::NamedNode(NamedNode::new_unchecked("http://e/known")),
            Term::NamedNode(NamedNode::new_unchecked("http://e/unknown")),
            Term::Literal(Literal::new_simple("nouveau")),
            Term::Literal(Literal::new_lang("chat", "fr").unwrap()),
            Term::Literal(Literal::new_lang_dir_unchecked("x", "he", Some(Direction::Rtl))),
            typed("7", xsd::INTEGER),
            typed("1.5E0", xsd::DOUBLE),
            typed("v", "http://e/dt"),
            typed("false", xsd::BOOLEAN),
            Term::Triple(Box::new(Triple::new(
                NamedNode::new_unchecked("http://e/known"),
                NamedNode::new_unchecked("http://e/p"),
                Literal::new_simple("o"),
            ))),
        ];
        let ids: Vec<Id> = terms.iter().map(|t| dict.encode_ground(t)).collect();
        assert_eq!(ids[0], known);
        assert!(!id::is_local(ids[0]) && id::is_local(ids[1]) && id::is_local(ids[2]));
        // Langue globale, chaîne locale.
        assert!(id::has_local_payload(ids[3]) && !id::has_local_aux(ids[3]));
        assert!(id::has_local_aux(ids[4]));
        assert!(!id::is_local(ids[5]) && !id::is_local(ids[8]));
        assert!(id::has_local_payload(ids[6]) && !id::has_local_aux(ids[6]));
        assert_eq!(id::aux(ids[6]), dt::DOUBLE);
        assert!(id::has_local_aux(ids[7]));
        assert!(id::is_local(ids[9]));
        for (term, &id) in terms.iter().zip(&ids) {
            assert_eq!(dict.decode(id).as_ref(), Some(term), "décodage de {term}");
            assert_eq!(dict.encode_ground(term), id, "stabilité de {term}");
        }
        assert_eq!(dict.datatype_index(ids[4]), Some(dt::DIR_LANG_STRING));
        assert_eq!(dict.datatype_index(ids[3]), Some(dt::LANG_STRING));
        assert_eq!(dict.datatype_index(ids[7]), None);
        assert_eq!(&*dict.datatype_iri(ids[7]).unwrap(), "http://e/dt");
        assert_eq!(&*dict.lexical(ids[5]).unwrap(), "7");
        assert_eq!(dict.integer(-12), id::int(-12).unwrap());
        assert_eq!(&*dict.lexical(dict.integer(i64::MAX)).unwrap(), i64::MAX.to_string());
    }

    #[test]
    fn local_identifiers_stay_stable_when_the_global_dictionary_grows() {
        let (dictionary, mut writer) = Dictionary::new();
        let dict = TermDict::new(&dictionary);
        let before = dict.simple_literal("valeur");
        assert!(id::is_local(before));
        {
            let mut interner = dictionary.interner(&mut writer);
            interner.simple_literal("valeur");
            interner.publish();
        }
        assert_eq!(dict.simple_literal("valeur"), before);
        // Une nouvelle requête voit, elle, l'identifiant global.
        assert!(!id::is_local(TermDict::new(&dictionary).simple_literal("valeur")));
    }

    #[test]
    fn local_iri_tells_the_names_a_query_keeps() {
        let (dictionary, mut writer) = Dictionary::new();
        let dict = TermDict::new(&dictionary);
        // Rien de local tant que la requête n'a rien nommé.
        assert_eq!(dict.local_iri("http://example.org/a"), None);
        let a = dict.iri("http://example.org/a");
        assert!(id::is_local(a));
        assert_eq!(dict.local_iri("http://example.org/a"), Some(a));
        assert_eq!(dict.local_iri("http://example.org/b"), None);
        {
            let mut interner = dictionary.interner(&mut writer);
            interner.iri("http://example.org/a");
            interner.iri("http://example.org/b");
            interner.publish();
        }
        // Le nom donné avant l'entrée au dictionnaire global est gardé ; une IRI nommée
        // après y prend son identifiant, et n'a pas de nom local.
        assert_eq!(dict.iri("http://example.org/a"), a);
        assert_eq!(dict.local_iri("http://example.org/a"), Some(a));
        let b = dict.iri("http://example.org/b");
        assert!(!id::is_local(b));
        assert_eq!(dict.local_iri("http://example.org/b"), None);
        // La recherche ne crée rien.
        assert_eq!(dict.local_iri("http://example.org/c"), None);
        assert_eq!(dict.local_iri("http://example.org/c"), None);
        assert!(id::is_local(dict.iri("http://example.org/c")));
    }

    #[test]
    fn blank_nodes() {
        let (dictionary, _writer) = Dictionary::new();
        let dict = TermDict::new(&dictionary);
        let mut labels = FastMap::default();
        let a = dict.encode(&Term::BlankNode(BlankNode::new_unchecked("a")), &mut labels);
        let a2 = dict.encode(&Term::BlankNode(BlankNode::new_unchecked("a")), &mut labels);
        let b = dict.encode(&Term::BlankNode(BlankNode::new_unchecked("b")), &mut labels);
        assert_eq!(a, a2);
        assert_ne!(a, b);
        assert!(id::is_local(a) && id::is_bnode(a));
        assert_ne!(dict.fresh_bnode(), dict.fresh_bnode());
        assert!(dict.bnode_label(a).starts_with('q'));
    }

    #[test]
    fn globalize_creates_global_terms() {
        let (dictionary, mut writer) = Dictionary::new();
        let dict = TermDict::new(&dictionary);
        let mut labels = FastMap::default();
        let term = Term::Triple(Box::new(Triple::new(
            BlankNode::new_unchecked("x"),
            NamedNode::new_unchecked("http://e/p"),
            Literal::new_lang_dir_unchecked("v", "ar", Some(Direction::Rtl)),
        )));
        let local = dict.encode(&term, &mut labels);
        let bnode = dict.encode(&Term::BlankNode(BlankNode::new_unchecked("x")), &mut labels);
        let mut map = FastMap::default();
        let (global, global_bnode) = {
            let mut interner = dictionary.interner(&mut writer);
            let global = dict.globalize(local, &mut interner, &mut map);
            let global_bnode = dict.globalize(bnode, &mut interner, &mut map);
            interner.publish();
            (global, global_bnode)
        };
        assert!(!id::is_local(global) && !id::is_local(global_bnode));
        let [s, _, o] = dictionary.triple(id::payload(global));
        assert_eq!(s, global_bnode);
        let Some(Term::Literal(literal)) = dictionary.decode(o) else { panic!() };
        assert_eq!(literal.to_string(), "\"v\"@ar--rtl");
        let mut unused = BlankNodeMap::default();
        let again = dictionary.interner(&mut writer).term(
            &Term::Literal(Literal::new_lang_dir_unchecked("v", "ar", Some(Direction::Rtl))),
            &mut unused,
        );
        assert_eq!(again, o);
    }
}
