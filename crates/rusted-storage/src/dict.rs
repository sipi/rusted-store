//! Dictionnaire global de termes.
//!
//! Le dictionnaire associe à chaque terme RDF un identifiant de 64 bits (voir
//! [`crate::id`]). Il est « ajout seul » : un identifiant attribué n'est jamais
//! réutilisé ni déplacé, ce qui permet de le partager entre tous les instantanés.
//!
//! * **Décodage** (identifiant → texte) : sans verrou. Les textes vivent dans des blocs
//!   immuables ; un vecteur ajout-seul donne, pour chaque chaîne, son bloc et sa
//!   position.
//! * **Encodage** (texte → identifiant) : table de hachage à adressage ouvert protégée
//!   par un verrou lecteurs-écrivain. Les requêtes la consultent en lecture ; l'unique
//!   écrivain la complète, en prenant le verrou une fois par lot.
//!
//! L'écrivain accumule les nouvelles chaînes dans un bloc privé, publié au plus tard à
//! la validation de la transaction : un lecteur ne peut donc rencontrer que des
//! identifiants dont le texte est publié.
//!
//! # Mode disque
//!
//! En mode disque (voir [`crate::disk`]), les textes vivent dans le fichier
//! `strings.dat` et l'identifiant d'une chaîne est sa position dans ce fichier ; la
//! correspondance texte → identifiant est un index à niveaux de couples
//! `(hachage du texte, identifiant)`, dont les niveaux anciens sont sur disque. Rien de
//! ce qui grossit avec le nombre de chaînes ne reste en mémoire. Les types de données
//! et les langues, en nombre borné, sont tenus en mémoire avec leur texte ; les
//! termes-triplets aussi (première livraison).
//!
//! L'écrivain garde pour lui les couples qu'il vient de créer et sa version de travail
//! de l'index ; la publication remplace la version que consultent les lecteurs. Les
//! tables en mémoire ne sont verrouillées que le temps d'une consultation : un lecteur
//! n'attend jamais la fin d'une fusion.

use crate::appendvec::{AppendVec, ChunkVec};
use crate::disk::context::DiskContext;
use crate::disk::strings::{SharedStr, StringFile, StringWriter};
use crate::hash::{FastMap, hash_bytes};
use crate::id::{self, Id};
use crate::lsm::LsmIndex;
use crate::storage::StorageError;
use rusted_model::vocab::xsd;
use rusted_model::{
    BlankNode, Direction, GraphName, Literal, NamedNode, Subject, Term, Triple, xsd as xsd_values,
};
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Index des types de données enregistrés d'office, identiques dans tout dictionnaire.
pub mod dt {
    use rusted_model::vocab::{rdf, xsd};

    pub const STRING: u64 = 1;
    pub const INTEGER: u64 = 2;
    pub const DECIMAL: u64 = 3;
    pub const FLOAT: u64 = 4;
    pub const DOUBLE: u64 = 5;
    pub const BOOLEAN: u64 = 6;
    pub const DATE_TIME: u64 = 7;
    pub const DATE: u64 = 8;
    pub const TIME: u64 = 9;
    pub const DURATION: u64 = 10;
    pub const DAY_TIME_DURATION: u64 = 11;
    pub const YEAR_MONTH_DURATION: u64 = 12;
    pub const G_YEAR: u64 = 13;
    pub const G_YEAR_MONTH: u64 = 14;
    pub const G_MONTH: u64 = 15;
    pub const G_MONTH_DAY: u64 = 16;
    pub const G_DAY: u64 = 17;
    pub const LONG: u64 = 18;
    pub const INT: u64 = 19;
    pub const SHORT: u64 = 20;
    pub const BYTE: u64 = 21;
    pub const NON_NEGATIVE_INTEGER: u64 = 22;
    pub const POSITIVE_INTEGER: u64 = 23;
    pub const NON_POSITIVE_INTEGER: u64 = 24;
    pub const NEGATIVE_INTEGER: u64 = 25;
    pub const UNSIGNED_LONG: u64 = 26;
    pub const UNSIGNED_INT: u64 = 27;
    pub const UNSIGNED_SHORT: u64 = 28;
    pub const UNSIGNED_BYTE: u64 = 29;
    pub const LANG_STRING: u64 = 30;
    pub const DIR_LANG_STRING: u64 = 31;
    pub const ANY_URI: u64 = 32;
    pub const DATE_TIME_STAMP: u64 = 33;

    /// IRI des types enregistrés d'office, dans l'ordre de leurs index (l'index 0 est
    /// réservé).
    pub const WELL_KNOWN: [&str; 34] = [
        "",
        xsd::STRING,
        xsd::INTEGER,
        xsd::DECIMAL,
        xsd::FLOAT,
        xsd::DOUBLE,
        xsd::BOOLEAN,
        xsd::DATE_TIME,
        xsd::DATE,
        xsd::TIME,
        xsd::DURATION,
        xsd::DAY_TIME_DURATION,
        xsd::YEAR_MONTH_DURATION,
        xsd::G_YEAR,
        xsd::G_YEAR_MONTH,
        xsd::G_MONTH,
        xsd::G_MONTH_DAY,
        xsd::G_DAY,
        xsd::LONG,
        xsd::INT,
        xsd::SHORT,
        xsd::BYTE,
        xsd::NON_NEGATIVE_INTEGER,
        xsd::POSITIVE_INTEGER,
        xsd::NON_POSITIVE_INTEGER,
        xsd::NEGATIVE_INTEGER,
        xsd::UNSIGNED_LONG,
        xsd::UNSIGNED_INT,
        xsd::UNSIGNED_SHORT,
        xsd::UNSIGNED_BYTE,
        rdf::LANG_STRING,
        rdf::DIR_LANG_STRING,
        xsd::ANY_URI,
        xsd::DATE_TIME_STAMP,
    ];

    /// Vrai si l'index désigne `xsd:integer` ou l'un de ses types dérivés.
    #[inline]
    pub fn is_integer_family(index: u64) -> bool {
        index == INTEGER || (LONG..=UNSIGNED_BYTE).contains(&index)
    }

    /// Vrai si l'index désigne un type numérique de SPARQL.
    #[inline]
    pub fn is_numeric(index: u64) -> bool {
        (INTEGER..=DOUBLE).contains(&index) || (LONG..=UNSIGNED_BYTE).contains(&index)
    }
}

/// Taille à partir de laquelle le bloc privé de l'écrivain est publié.
const CHUNK_TARGET: usize = 1 << 20;
/// Nombre maximal de chaînes distinctes (les identifiants de chaîne tiennent sur 32 bits).
pub const MAX_STRINGS: u64 = u32::MAX as u64 - 1;

// ----- longueur préfixe, encodée en ASCII pour rester dans un `str` ---------------

fn push_length(buffer: &mut String, mut length: usize) {
    loop {
        let digit = (length & 0x3F) as u8;
        length >>= 6;
        if length == 0 {
            buffer.push(digit as char);
            return;
        }
        buffer.push((digit | 0x40) as char);
    }
}

/// Lit la chaîne préfixée par sa longueur qui commence à `offset`.
#[inline]
fn read_string(chunk: &str, offset: usize) -> &str {
    let bytes = chunk.as_bytes();
    let mut position = offset;
    let mut length = 0usize;
    let mut shift = 0u32;
    loop {
        let byte = bytes[position];
        position += 1;
        length |= usize::from(byte & 0x3F) << shift;
        if byte & 0x40 == 0 {
            break;
        }
        shift += 6;
    }
    &chunk[position..position + length]
}

// ----- table chaîne → identifiant ------------------------------------------------

/// Table de hachage à adressage ouvert. Une case vaut `0` (vide) ou
/// `(hachage sur 32 bits) << 32 | (identifiant + 1)`.
struct StringTable {
    slots: Vec<u64>,
    len: usize,
}

impl StringTable {
    fn new() -> Self {
        Self { slots: vec![0; 1024], len: 0 }
    }

    #[inline]
    fn find(&self, hash: u64, mut matches: impl FnMut(u64) -> bool) -> Option<u64> {
        let tag = hash & 0xFFFF_FFFF;
        let mask = self.slots.len() - 1;
        let mut position = tag as usize & mask;
        loop {
            let slot = self.slots[position];
            if slot == 0 {
                return None;
            }
            if slot >> 32 == tag {
                let string = (slot & 0xFFFF_FFFF) - 1;
                if matches(string) {
                    return Some(string);
                }
            }
            position = (position + 1) & mask;
        }
    }

    fn insert(&mut self, hash: u64, string: u64) {
        if (self.len + 1) * 4 > self.slots.len() * 3 {
            self.grow();
        }
        let tag = hash & 0xFFFF_FFFF;
        Self::place(&mut self.slots, (tag << 32) | (string + 1));
        self.len += 1;
    }

    fn place(slots: &mut [u64], slot: u64) {
        let mask = slots.len() - 1;
        let mut position = (slot >> 32) as usize & mask;
        while slots[position] != 0 {
            position = (position + 1) & mask;
        }
        slots[position] = slot;
    }

    fn grow(&mut self) {
        let mut slots = vec![0u64; self.slots.len() * 2];
        for &slot in &self.slots {
            if slot != 0 {
                Self::place(&mut slots, slot);
            }
        }
        self.slots = slots;
    }
}

struct Tables {
    strings: StringTable,
    /// Identifiant de chaîne de l'IRI → index du type de données.
    datatypes: FastMap<u64, u64>,
    /// Identifiant de chaîne de `langue` ou `langue--direction` → index.
    langs: FastMap<u64, u64>,
    triples: FastMap<[Id; 3], u64>,
    /// Mode disque : IRI du type de données → index.
    datatype_names: FastMap<Box<str>, u64>,
    /// Mode disque : `langue` ou `langue--direction` → index.
    lang_names: FastMap<Box<str>, u64>,
}

impl Tables {
    fn new() -> Self {
        Self {
            strings: StringTable::new(),
            datatypes: FastMap::default(),
            langs: FastMap::default(),
            triples: FastMap::default(),
            datatype_names: FastMap::default(),
            lang_names: FastMap::default(),
        }
    }
}

/// État privé de l'unique écrivain : le bloc de texte en cours de remplissage.
pub struct DictWriter {
    pending: String,
    pending_chunk: usize,
    /// Mémoire estimée de tout ce que l'écrivain a créé (voir [`Interner::created_bytes`]).
    created_bytes: u64,
    /// Mode disque : page de texte en cours, index de travail, couples récents.
    pub(crate) disk: Option<Box<DiskWriter>>,
}

impl DictWriter {
    /// Erreur d'écriture du dictionnaire sur disque, s'il y en a eu une depuis le
    /// dernier appel à [`DictWriter::clear_failure`] : des identifiants rendus depuis
    /// ne désignent rien, et la transaction en cours ne doit pas être validée.
    pub fn failure(&self) -> Option<StorageError> {
        let failure = self.disk.as_ref()?.failure.as_ref()?;
        Some(match failure {
            (true, message) => StorageError::Corrupted(message.clone()),
            (false, message) => StorageError::Io(std::io::Error::other(message.clone())),
        })
    }

    /// Oublie l'erreur d'écriture : une nouvelle transaction commence. L'écrivain est
    /// resté cohérent — ce qui n'a pas pu être écrit n'a pas été créé.
    pub fn clear_failure(&mut self) {
        if let Some(disk) = &mut self.disk {
            disk.failure = None;
        }
    }
}

/// Texte d'une chaîne du dictionnaire : emprunté au dictionnaire (mode mémoire) ou
/// vue sur une page partagée (mode disque).
#[derive(Clone)]
pub enum Text<'a> {
    Borrowed(&'a str),
    Shared(SharedStr),
}

impl Deref for Text<'_> {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        match self {
            Text::Borrowed(text) => text,
            Text::Shared(text) => text,
        }
    }
}

/// Longueur au-delà de laquelle un texte n'entre pas dans la table des derniers textes
/// rencontrés.
const RECENT_TEXT_BYTES: usize = 128;

/// Case de la table des derniers textes rencontrés par l'écrivain.
struct Recent {
    hash: u64,
    /// `u64::MAX` : case vide.
    id: u64,
    text: String,
}

/// Partie du dictionnaire propre au mode disque.
pub(crate) struct DiskDict {
    pub(crate) context: Arc<DiskContext>,
    pub(crate) strings: StringFile,
    /// Version publiée de l'index `(hachage du texte, identifiant)`.
    index: RwLock<Arc<LsmIndex<2>>>,
    /// Nombre de chaînes publiées.
    string_count: AtomicU64,
    /// IRI des types de données, par index.
    datatype_names: ChunkVec,
    /// Clés `langue` ou `langue--direction`, par index.
    lang_names: ChunkVec,
    /// Masque appliqué aux hachages : tous les bits, sauf dans les essais qui
    /// provoquent des collisions.
    hash_mask: u64,
}

impl DiskDict {
    /// Identifiant de la chaîne publiée de texte `s`.
    fn lookup(&self, hash: u64, s: &str) -> Option<u64> {
        let index = Arc::clone(&self.index.read().unwrap_or_else(|e| e.into_inner()));
        for [_, candidate] in index.prefix(&[hash & self.hash_mask]) {
            match self.strings.read(candidate) {
                Ok(text) if &*text == s => return Some(candidate),
                Ok(_) => {}
                Err(error) => {
                    self.context.fail(&error);
                    return None;
                }
            }
        }
        None
    }
}

/// État de l'écrivain du dictionnaire en mode disque.
pub(crate) struct DiskWriter {
    pub(crate) strings: StringWriter,
    /// Version de travail de l'index `(hachage, identifiant)`.
    pub(crate) index: LsmIndex<2>,
    /// Couples créés depuis leur dernière application à l'index : hachage → identifiant.
    fresh: FastMap<u64, u64>,
    /// Couples créés dont le hachage figure déjà dans `fresh` (collisions).
    collisions: Vec<[u64; 2]>,
    /// Nombre de couples créés au-delà duquel ils sont appliqués à l'index.
    fresh_limit: usize,
    /// Table à accès direct des derniers textes rencontrés : elle évite la recherche
    /// pour les termes répétés (prédicats, classes, sujet courant).
    recent: Vec<Recent>,
    /// Nombre de chaînes créées, publiées ou non.
    pub(crate) string_count: u64,
    /// Vrai si l'index de travail diffère de la version publiée.
    pub(crate) unpublished: bool,
    /// Première erreur d'écriture depuis le début de la transaction (données
    /// corrompues ou non, message).
    failure: Option<(bool, String)>,
}

impl DiskWriter {
    fn new(context: &DiskContext, strings: StringWriter, index: LsmIndex<2>, string_count: u64) -> Self {
        let pending = context.tuning().pending_limit;
        let slots = (pending / 4).next_power_of_two().clamp(1 << 10, 1 << 15);
        Self {
            strings,
            index,
            fresh: FastMap::default(),
            collisions: Vec::new(),
            fresh_limit: (pending / 2).clamp(1 << 10, 1 << 20),
            recent: (0..slots).map(|_| Recent { hash: 0, id: u64::MAX, text: String::new() }).collect(),
            string_count,
            unpublished: false,
            failure: None,
        }
    }

    pub(crate) fn fail(&mut self, error: StorageError) {
        if self.failure.is_none() {
            self.failure = Some((matches!(error, StorageError::Corrupted(_)), error.to_string()));
        }
    }

    pub(crate) fn has_failed(&self) -> bool {
        self.failure.is_some()
    }

    /// Identifiant de la chaîne `s`, créée si nécessaire.
    fn intern(&mut self, disk: &DiskDict, hash: u64, s: &str) -> Result<u64, StorageError> {
        let slot = hash as usize & (self.recent.len() - 1);
        let recent = &self.recent[slot];
        if recent.hash == hash && recent.id != u64::MAX && recent.text == s {
            return Ok(recent.id);
        }
        let id = match self.find(disk, hash, s)? {
            Some(id) => id,
            None => self.create(disk, hash, s)?,
        };
        if s.len() <= RECENT_TEXT_BYTES {
            let recent = &mut self.recent[slot];
            recent.hash = hash;
            recent.id = id;
            recent.text.clear();
            recent.text.push_str(s);
        }
        Ok(id)
    }

    /// Cherche `s` parmi les couples récents, puis dans l'index de travail.
    fn find(&self, disk: &DiskDict, hash: u64, s: &str) -> Result<Option<u64>, StorageError> {
        if let Some(&id) = self.fresh.get(&hash) {
            if disk.strings.equals(&self.strings, id, s)? {
                return Ok(Some(id));
            }
            for &[other, id] in &self.collisions {
                if other == hash && disk.strings.equals(&self.strings, id, s)? {
                    return Ok(Some(id));
                }
            }
        }
        for [_, id] in self.index.prefix(&[hash]) {
            if disk.strings.equals(&self.strings, id, s)? {
                return Ok(Some(id));
            }
        }
        // Un parcours interrompu par une erreur de lecture ne prouve pas l'absence.
        disk.context.health()?;
        Ok(None)
    }

    fn create(&mut self, disk: &DiskDict, hash: u64, s: &str) -> Result<u64, StorageError> {
        let id = disk.strings.append(&mut self.strings, s)?;
        if id > id::MAX_PAYLOAD {
            return Err(StorageError::Io(std::io::Error::other("dictionnaire plein : le fichier des textes atteint sa taille maximale")));
        }
        match self.fresh.entry(hash) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(id);
            }
            std::collections::hash_map::Entry::Occupied(_) => self.collisions.push([hash, id]),
        }
        self.string_count += 1;
        if self.fresh.len() + self.collisions.len() >= self.fresh_limit {
            self.apply_fresh()?;
        }
        Ok(id)
    }

    /// Applique à l'index de travail les couples créés depuis la dernière fois. En
    /// cas d'erreur d'écriture, ils restent en attente : rien n'est perdu.
    pub(crate) fn apply_fresh(&mut self) -> Result<(), StorageError> {
        if self.fresh.is_empty() {
            return Ok(());
        }
        let mut pairs: Vec<[u64; 2]> = self.fresh.iter().map(|(&hash, &id)| [hash, id]).collect();
        pairs.extend_from_slice(&self.collisions);
        pairs.sort_unstable();
        self.index.apply(pairs, Vec::new())?;
        self.unpublished = true;
        self.fresh.clear();
        self.collisions.clear();
        Ok(())
    }

    /// Rend lisible par tous ce que l'écrivain a créé : les textes d'abord, puis
    /// l'index, pour qu'un identifiant trouvé dans l'index soit toujours lisible.
    fn publish(&mut self, disk: &DiskDict) {
        if self.failure.is_some() {
            return;
        }
        disk.strings.publish(&mut self.strings);
        if let Err(error) = self.apply_fresh() {
            self.fail(error);
            return;
        }
        if self.unpublished {
            let index = Arc::new(self.index.clone());
            *disk.index.write().unwrap_or_else(|e| e.into_inner()) = index;
            disk.string_count.store(self.string_count, Ordering::Release);
            self.unpublished = false;
        }
    }
}

/// Mémoire d'une chaîne nouvelle, hors texte, au moment défavorable où la table de
/// hachage double (cases de 8 octets, remplies aux 3/4 : l'ancienne table et la
/// nouvelle, soit 32 octets par chaîne), plus sa position (8 octets, dans un vecteur
/// dont les blocs sont alloués d'avance : 11 octets à ce moment-là) et son préfixe de
/// longueur.
const STRING_ENTRY_BYTES: u64 = 48;
/// Mémoire d'un terme-triplet nouveau : ses trois composants (24 octets) et sa case de
/// 33 octets dans une table de hachage, au moment défavorable où celle-ci, pleine aux
/// 7/8, double alors que l'ancienne vit encore (trois fois 8/7 de case).
const TRIPLE_ENTRY_BYTES: u64 = 144;

/// Dictionnaire global, partagé par tous les instantanés.
pub struct Dictionary {
    seed: u64,
    /// Identifiant de chaîne → `bloc << 32 | position`.
    locations: AppendVec,
    chunks: ChunkVec,
    /// Index de type de données → identifiant de chaîne de son IRI.
    datatypes: AppendVec,
    /// Index de langue → identifiant de chaîne de `langue` ou `langue--direction`.
    langs: AppendVec,
    /// Trois cases par terme-triplet : sujet, prédicat, objet.
    triples: AppendVec,
    tables: RwLock<Tables>,
    next_bnode: AtomicU64,
    /// Mode disque : fichier des textes et index publié ; `None` en mode mémoire.
    pub(crate) disk: Option<DiskDict>,
}

/// Ce que le manifeste conserve du dictionnaire d'un magasin en mode disque.
pub(crate) struct DiskDictState {
    pub seed: u64,
    /// Fin durable de `strings.dat` et somme de contrôle de sa dernière page.
    pub strings_end: u64,
    pub strings_tail_crc: u32,
    pub string_count: u64,
    pub index: LsmIndex<2>,
    /// IRI des types de données dans l'ordre de leurs index, types d'office compris.
    pub datatypes: Vec<String>,
    /// Clés `langue` ou `langue--direction` dans l'ordre de leurs index.
    pub langs: Vec<String>,
    pub triples: Vec<[Id; 3]>,
    pub bnode_counter: u64,
}

/// Table d'association étiquette → identifiant des nœuds anonymes d'un document.
pub type BlankNodeMap = FastMap<Box<str>, Id>;

fn lang_key(language: &str, direction: Option<Direction>) -> String {
    match direction {
        Some(d) => format!("{language}--{}", d.as_str()),
        None => language.to_owned(),
    }
}

fn split_lang_key(key: &str) -> (&str, Option<Direction>) {
    match key.split_once("--") {
        Some((language, direction)) => (language, Direction::parse(direction)),
        None => (key, None),
    }
}

/// Forme encodée directement d'un littéral typé, si elle existe.
#[inline]
pub(crate) fn inline_literal(value: &str, datatype: &str) -> Option<Id> {
    match datatype {
        xsd::INTEGER if xsd_values::is_canonical_integer(value) => {
            xsd_values::parse_integer(value).and_then(id::int)
        }
        xsd::BOOLEAN => match value {
            "true" => Some(id::boolean(true)),
            "false" => Some(id::boolean(false)),
            _ => None,
        },
        _ => None,
    }
}

impl Dictionary {
    /// Crée un dictionnaire où seuls les types de données usuels sont enregistrés.
    pub fn new() -> (Self, DictWriter) {
        let dictionary = Self::with_seed(Self::random_seed(), None);
        let mut writer = DictWriter { pending: String::new(), pending_chunk: 0, created_bytes: 0, disk: None };
        dictionary.register_well_known(&mut writer);
        (dictionary, writer)
    }

    fn random_seed() -> u64 {
        use std::hash::{BuildHasher, Hasher};
        std::collections::hash_map::RandomState::new().build_hasher().finish()
    }

    fn with_seed(seed: u64, disk: Option<DiskDict>) -> Self {
        Self {
            seed,
            locations: AppendVec::new(),
            chunks: ChunkVec::new(),
            datatypes: AppendVec::new(),
            langs: AppendVec::new(),
            triples: AppendVec::new(),
            tables: RwLock::new(Tables::new()),
            next_bnode: AtomicU64::new(1),
            disk,
        }
    }

    fn register_well_known(&self, writer: &mut DictWriter) {
        {
            let mut interner = self.interner(writer);
            for (index, iri) in dt::WELL_KNOWN.iter().enumerate() {
                let registered = interner.datatype(iri);
                debug_assert_eq!(registered, index as u64);
            }
        }
        self.publish(writer);
    }

    fn disk_parts(context: &Arc<DiskContext>, strings: StringFile, index: &LsmIndex<2>, string_count: u64) -> DiskDict {
        DiskDict {
            context: Arc::clone(context),
            strings,
            index: RwLock::new(Arc::new(index.clone())),
            string_count: AtomicU64::new(string_count),
            datatype_names: ChunkVec::new(),
            lang_names: ChunkVec::new(),
            hash_mask: u64::MAX,
        }
    }

    /// Crée un dictionnaire neuf en mode disque : ses textes iront dans le répertoire
    /// de `context`. (Un magasin neuf passe par un manifeste vide et
    /// [`Dictionary::open_on_disk`].)
    #[cfg(test)]
    pub(crate) fn create_on_disk(context: &Arc<DiskContext>) -> Result<(Self, DictWriter), StorageError> {
        let (strings, strings_writer) = StringFile::create(context)?;
        let index = LsmIndex::with_disk(context);
        let dictionary = Self::with_seed(Self::random_seed(), Some(Self::disk_parts(context, strings, &index, 0)));
        let mut writer = DictWriter {
            pending: String::new(),
            pending_chunk: 0,
            created_bytes: 0,
            disk: Some(Box::new(DiskWriter::new(context, strings_writer, index, 0))),
        };
        dictionary.register_well_known(&mut writer);
        Ok((dictionary, writer))
    }

    /// Rouvre le dictionnaire d'un magasin en mode disque dans l'état que décrit le
    /// manifeste.
    pub(crate) fn open_on_disk(context: &Arc<DiskContext>, state: DiskDictState) -> Result<(Self, DictWriter), StorageError> {
        let corrupted = |message: &str| StorageError::Corrupted(format!("manifeste : {message}"));
        let (strings, strings_writer) = StringFile::open(context, state.strings_end, state.strings_tail_crc)?;
        let disk = Self::disk_parts(context, strings, &state.index, state.string_count);
        let dictionary = Self::with_seed(state.seed, Some(disk));
        let mut writer = DictWriter {
            pending: String::new(),
            pending_chunk: 0,
            created_bytes: 0,
            disk: Some(Box::new(DiskWriter::new(context, strings_writer, state.index, state.string_count))),
        };
        if state.datatypes.len() < dt::WELL_KNOWN.len()
            || state.datatypes.iter().zip(dt::WELL_KNOWN).any(|(found, expected)| found != expected)
        {
            return Err(corrupted("types de données d'office absents"));
        }
        if state.datatypes.len() as u64 > id::MAX_AUX + 1 || state.langs.len() as u64 > id::MAX_AUX + 1 {
            return Err(corrupted("trop de types de données ou de langues"));
        }
        {
            let mut interner = dictionary.interner(&mut writer);
            for (index, iri) in state.datatypes.iter().enumerate() {
                if interner.datatype(iri) != index as u64 {
                    return Err(corrupted("type de données enregistré deux fois"));
                }
            }
            for (index, key) in state.langs.iter().enumerate() {
                if interner.restore_lang_key(key) != index as u64 {
                    return Err(corrupted("langue enregistrée deux fois"));
                }
            }
            for (index, &[s, p, o]) in state.triples.iter().enumerate() {
                if interner.triple(s, p, o) != id::triple(index as u64, false) {
                    return Err(corrupted("terme-triplet enregistré deux fois"));
                }
            }
        }
        dictionary.set_bnode_counter(state.bnode_counter);
        Ok((dictionary, writer))
    }

    /// Vrai si le dictionnaire tient ses textes sur disque.
    pub fn is_on_disk(&self) -> bool {
        self.disk.is_some()
    }

    /// Graine du hachage des textes (mode disque : conservée par le manifeste).
    pub(crate) fn seed(&self) -> u64 {
        self.seed
    }

    /// Mode disque : version publiée de l'index `(hachage, identifiant)`.
    pub(crate) fn disk_index(&self) -> Option<Arc<LsmIndex<2>>> {
        let disk = self.disk.as_ref()?;
        Some(Arc::clone(&disk.index.read().unwrap_or_else(|e| e.into_inner())))
    }

    /// Mode disque : hachage sous lequel le texte `s` figure dans l'index.
    pub(crate) fn disk_hash(&self, s: &str) -> u64 {
        self.hash(s) & self.disk.as_ref().map_or(u64::MAX, |disk| disk.hash_mask)
    }

    /// Essais : réduit les hachages à quelques bits pour provoquer des collisions.
    #[cfg(test)]
    pub(crate) fn set_hash_mask(&mut self, mask: u64) {
        self.disk.as_mut().expect("mode disque").hash_mask = mask;
    }

    fn read_tables(&self) -> RwLockReadGuard<'_, Tables> {
        self.tables.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write_tables(&self) -> RwLockWriteGuard<'_, Tables> {
        self.tables.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Ouvre une session d'encodage en écriture. En mode mémoire, le verrou des tables
    /// est tenu jusqu'à la destruction de la session ; en mode disque, il n'est pris
    /// que le temps de chaque consultation.
    pub fn interner<'a>(&'a self, writer: &'a mut DictWriter) -> Interner<'a> {
        let tables = match &self.disk {
            None => TablesGuard::Held(self.write_tables()),
            Some(_) => TablesGuard::OnDemand(&self.tables),
        };
        Interner { dictionary: self, tables, writer }
    }

    /// Publie le bloc de texte en cours : toutes les chaînes créées deviennent lisibles
    /// par les autres fils d'exécution.
    pub fn publish(&self, writer: &mut DictWriter) {
        if let Some(disk) = &self.disk {
            if let Some(disk_writer) = writer.disk.as_deref_mut() {
                disk_writer.publish(disk);
            }
            return;
        }
        if writer.pending.is_empty() {
            return;
        }
        let chunk = std::mem::take(&mut writer.pending).into_boxed_str();
        let index = self.chunks.push(chunk);
        debug_assert_eq!(index, writer.pending_chunk);
        writer.pending_chunk = index + 1;
    }

    // ----- décodage ------------------------------------------------------------

    /// Nombre de chaînes enregistrées.
    pub fn string_count(&self) -> u64 {
        match &self.disk {
            None => self.locations.len() as u64,
            Some(disk) => disk.string_count.load(Ordering::Acquire),
        }
    }

    /// Nombre de types de données enregistrés (index 0 réservé compris).
    pub fn datatype_count(&self) -> u64 {
        match &self.disk {
            None => self.datatypes.len() as u64,
            Some(disk) => disk.datatype_names.len() as u64,
        }
    }

    /// Nombre de couples (langue, direction) enregistrés.
    pub fn lang_count(&self) -> u64 {
        match &self.disk {
            None => self.langs.len() as u64,
            Some(disk) => disk.lang_names.len() as u64,
        }
    }

    /// Nombre de termes-triplets enregistrés.
    pub fn triple_count(&self) -> u64 {
        (self.triples.len() / 3) as u64
    }

    /// Parcourt les chaînes publiées depuis la marque `from`, dans l'ordre de leur
    /// création : chacune est présentée avec son identifiant et son texte. Rend la marque
    /// où un parcours ultérieur reprendra ; `from` vaut zéro, ou une marque déjà rendue.
    ///
    /// Le dictionnaire ne fait que croître : relire depuis la dernière marque, c'est
    /// lire ce qui y est entré depuis. Une chaîne qu'un écrivain a nommée sans l'avoir
    /// publiée n'est pas présentée ; aucun état publié ne l'emploie.
    ///
    /// En mode disque, une lecture qui échoue arme le verrou de défaillance du stockage
    /// (voir [`DiskContext::health`]) ; le parcours s'arrête et rend `from`.
    pub fn scan_strings(&self, from: u64, visit: &mut dyn FnMut(u64, &str)) -> u64 {
        match &self.disk {
            None => {
                let mut next = from;
                while let Some(text) = self.try_str(next) {
                    visit(next, text);
                    next += 1;
                }
                next
            }
            Some(disk) => disk.strings.scan_from(from, visit).unwrap_or_else(|error| {
                disk.context.fail(&error);
                from
            }),
        }
    }

    /// Texte d'une chaîne publiée, dans les deux modes de stockage.
    ///
    /// En mode disque, une lecture qui échoue arme le verrou de défaillance du
    /// stockage (voir [`DiskContext::health`]) et le texte rendu est vide.
    ///
    /// # Panics
    /// En mode mémoire, si l'identifiant n'a pas été publié.
    #[inline]
    pub fn text(&self, string: u64) -> Text<'_> {
        match &self.disk {
            None => Text::Borrowed(self.str(string)),
            Some(disk) => Text::Shared(disk.strings.read_or_fail(string)),
        }
    }

    /// Texte d'une chaîne publiée (mode mémoire ; `None` en mode disque, où les textes
    /// se lisent par [`Dictionary::text`]).
    #[inline]
    pub fn try_str(&self, string: u64) -> Option<&str> {
        let location = self.locations.get(string as usize)?;
        let chunk = self.chunks.get((location >> 32) as usize)?;
        Some(read_string(chunk, (location & 0xFFFF_FFFF) as usize))
    }

    /// Texte d'une chaîne publiée (mode mémoire).
    ///
    /// # Panics
    /// Si l'identifiant n'a pas été publié : c'est une violation d'invariant, un
    /// instantané ne référençant que des chaînes publiées. En mode disque, toujours :
    /// les textes s'y lisent par [`Dictionary::text`].
    #[inline]
    pub fn str(&self, string: u64) -> &str {
        self.try_str(string).expect("identifiant de chaîne non publié")
    }

    /// Identifiant de chaîne de l'IRI d'un type de données.
    #[inline]
    pub fn datatype_string(&self, datatype: u64) -> u64 {
        self.datatypes.get(datatype as usize).expect("type de données inconnu")
    }

    /// IRI d'un type de données.
    #[inline]
    pub fn datatype_iri(&self, datatype: u64) -> &str {
        match &self.disk {
            None => self.str(self.datatype_string(datatype)),
            Some(disk) => disk.datatype_names.get(datatype as usize).expect("type de données inconnu"),
        }
    }

    /// Identifiant de la chaîne `langue` ou `langue--direction` d'un index de langue.
    #[inline]
    pub fn lang_string(&self, lang: u64) -> u64 {
        self.langs.get(lang as usize).expect("langue inconnue")
    }

    /// Étiquette de langue et direction d'un index de langue.
    #[inline]
    pub fn lang(&self, lang: u64) -> (&str, Option<Direction>) {
        split_lang_key(self.lang_key(lang))
    }

    /// Clé `langue` ou `langue--direction` d'un index de langue.
    pub(crate) fn lang_key(&self, lang: u64) -> &str {
        match &self.disk {
            None => self.str(self.langs.get(lang as usize).expect("langue inconnue")),
            Some(disk) => disk.lang_names.get(lang as usize).expect("langue inconnue"),
        }
    }

    /// Composants d'un terme-triplet.
    #[inline]
    pub fn triple(&self, triple: u64) -> [Id; 3] {
        let base = triple as usize * 3;
        let component = |i: usize| self.triples.get(base + i).expect("terme-triplet inconnu");
        [component(0), component(1), component(2)]
    }

    /// Étiquette donnée en sortie à un nœud anonyme du magasin.
    pub fn bnode_label(number: u64) -> String {
        format!("b{number}")
    }

    /// Reconstruit le terme d'un identifiant global. `None` pour [`id::NONE`] et pour
    /// les identifiants locaux à une requête.
    pub fn decode(&self, term: Id) -> Option<Term> {
        if id::is_local(term) {
            return None;
        }
        let payload = id::payload(term);
        Some(match id::kind(term) {
            id::KIND_IRI => Term::NamedNode(NamedNode::new_unchecked(&*self.text(payload))),
            id::KIND_BNODE => {
                Term::BlankNode(BlankNode::new_unchecked(Self::bnode_label(payload)))
            }
            id::KIND_STRING => Term::Literal(Literal::new_simple(&*self.text(payload))),
            id::KIND_LANG => {
                let (language, direction) = self.lang(id::aux(term));
                Term::Literal(Literal::new_lang_dir_unchecked(
                    &*self.text(payload),
                    language,
                    direction,
                ))
            }
            id::KIND_TYPED => Term::Literal(Literal::new_typed(
                &*self.text(payload),
                NamedNode::new_unchecked(self.datatype_iri(id::aux(term))),
            )),
            id::KIND_INT => Term::Literal(Literal::new_typed(
                id::int_value(term).to_string(),
                NamedNode::new_unchecked(xsd::INTEGER),
            )),
            id::KIND_BOOL => Term::Literal(Literal::new_typed(
                if id::bool_value(term) { "true" } else { "false" },
                NamedNode::new_unchecked(xsd::BOOLEAN),
            )),
            id::KIND_TRIPLE => {
                let [s, p, o] = self.triple(payload);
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

    // ----- encodage en lecture seule -------------------------------------------

    #[inline]
    fn hash(&self, s: &str) -> u64 {
        hash_bytes(s.as_bytes(), self.seed)
    }

    fn lookup_string_in(&self, tables: &Tables, s: &str) -> Option<u64> {
        tables.strings.find(self.hash(s), |candidate| self.try_str(candidate) == Some(s))
    }

    /// Identifiant d'une chaîne déjà enregistrée et publiée.
    pub fn lookup_string(&self, s: &str) -> Option<u64> {
        if let Some(disk) = &self.disk {
            return disk.lookup(self.hash(s), s);
        }
        self.lookup_string_in(&self.read_tables(), s)
    }

    /// Index d'un type de données déjà enregistré.
    pub fn lookup_datatype(&self, iri: &str) -> Option<u64> {
        let tables = self.read_tables();
        if self.disk.is_some() {
            return tables.datatype_names.get(iri).copied();
        }
        let string = self.lookup_string_in(&tables, iri)?;
        tables.datatypes.get(&string).copied()
    }

    /// Index d'un couple (langue, direction) déjà enregistré ; la langue doit être en
    /// minuscules.
    pub fn lookup_lang(&self, language: &str, direction: Option<Direction>) -> Option<u64> {
        let tables = self.read_tables();
        if self.disk.is_some() {
            return match direction {
                None => tables.lang_names.get(language).copied(),
                Some(_) => tables.lang_names.get(lang_key(language, direction).as_str()).copied(),
            };
        }
        let string = match direction {
            None => self.lookup_string_in(&tables, language)?,
            Some(_) => self.lookup_string_in(&tables, &lang_key(language, direction))?,
        };
        tables.langs.get(&string).copied()
    }

    /// Identifiant d'un terme-triplet déjà enregistré.
    pub fn lookup_triple(&self, s: Id, p: Id, o: Id) -> Option<Id> {
        self.read_tables().triples.get(&[s, p, o]).map(|&t| id::triple(t, false))
    }

    /// Identifiant d'une IRI déjà enregistrée.
    pub fn lookup_iri(&self, iri: &str) -> Option<Id> {
        self.lookup_string(iri).map(|s| id::iri(s, false))
    }

    fn lookup_literal_in(&self, tables: &Tables, literal: &Literal) -> Option<Id> {
        let value = literal.value();
        if let Some(language) = literal.language() {
            let key = lang_key(language, literal.direction());
            let lang = *tables.langs.get(&self.lookup_string_in(tables, &key)?)?;
            let string = self.lookup_string_in(tables, value)?;
            return Some(id::lang_string(string, false, lang, false));
        }
        let datatype = literal.datatype();
        if datatype == xsd::STRING {
            return self.lookup_string_in(tables, value).map(|s| id::string(s, false));
        }
        if let Some(inline) = inline_literal(value, datatype) {
            return Some(inline);
        }
        let datatype = *tables.datatypes.get(&self.lookup_string_in(tables, datatype)?)?;
        let string = self.lookup_string_in(tables, value)?;
        Some(id::typed(string, false, datatype, false))
    }

    fn lookup_term_in(&self, tables: &Tables, term: &Term) -> Option<Id> {
        match term {
            Term::NamedNode(n) => {
                self.lookup_string_in(tables, n.as_str()).map(|s| id::iri(s, false))
            }
            // Les nœuds anonymes d'un document n'ont pas d'identité hors de celui-ci.
            Term::BlankNode(_) => None,
            Term::Literal(l) => self.lookup_literal_in(tables, l),
            Term::Triple(t) => {
                let s = match &t.subject {
                    Subject::NamedNode(n) => {
                        self.lookup_string_in(tables, n.as_str()).map(|s| id::iri(s, false))?
                    }
                    Subject::BlankNode(_) => return None,
                };
                let p = id::iri(self.lookup_string_in(tables, t.predicate.as_str())?, false);
                let o = self.lookup_term_in(tables, &t.object)?;
                tables.triples.get(&[s, p, o]).map(|&t| id::triple(t, false))
            }
        }
    }

    /// Identifiant d'un terme déjà enregistré. Un terme absent du dictionnaire est
    /// absent de tout instantané.
    pub fn lookup(&self, term: &Term) -> Option<Id> {
        if let Some(disk) = &self.disk {
            return self.lookup_term_on_disk(disk, term);
        }
        self.lookup_term_in(&self.read_tables(), term)
    }

    // Mode disque : les textes se cherchent dans l'index, sans verrou ; les tables en
    // mémoire ne sont verrouillées que le temps d'une consultation.

    fn lookup_literal_on_disk(&self, disk: &DiskDict, literal: &Literal) -> Option<Id> {
        let value = literal.value();
        if let Some(language) = literal.language() {
            let lang = self.lookup_lang(language, literal.direction())?;
            let string = disk.lookup(self.hash(value), value)?;
            return Some(id::lang_string(string, false, lang, false));
        }
        let datatype = literal.datatype();
        if datatype == xsd::STRING {
            return disk.lookup(self.hash(value), value).map(|s| id::string(s, false));
        }
        if let Some(inline) = inline_literal(value, datatype) {
            return Some(inline);
        }
        let datatype = self.lookup_datatype(datatype)?;
        let string = disk.lookup(self.hash(value), value)?;
        Some(id::typed(string, false, datatype, false))
    }

    fn lookup_term_on_disk(&self, disk: &DiskDict, term: &Term) -> Option<Id> {
        let iri = |iri: &str| disk.lookup(self.hash(iri), iri).map(|s| id::iri(s, false));
        match term {
            Term::NamedNode(n) => iri(n.as_str()),
            Term::BlankNode(_) => None,
            Term::Literal(l) => self.lookup_literal_on_disk(disk, l),
            Term::Triple(t) => {
                let s = match &t.subject {
                    Subject::NamedNode(n) => iri(n.as_str())?,
                    Subject::BlankNode(_) => return None,
                };
                let p = iri(t.predicate.as_str())?;
                let o = self.lookup_term_on_disk(disk, &t.object)?;
                self.lookup_triple(s, p, o)
            }
        }
    }

    // ----- nœuds anonymes ------------------------------------------------------

    /// Crée un nœud anonyme neuf du magasin.
    pub fn fresh_bnode(&self) -> Id {
        id::bnode(self.next_bnode.fetch_add(1, Ordering::Relaxed), false)
    }

    /// Prochain numéro de nœud anonyme (pour la persistance).
    pub fn bnode_counter(&self) -> u64 {
        self.next_bnode.load(Ordering::Relaxed)
    }

    /// Avance le compteur de nœuds anonymes (restauration d'un état persistant).
    pub fn set_bnode_counter(&self, next: u64) {
        self.next_bnode.fetch_max(next, Ordering::Relaxed);
    }
}

/// Accès de l'écrivain aux tables en mémoire.
enum TablesGuard<'a> {
    /// Mode mémoire : le verrou d'écriture est tenu toute la session.
    Held(RwLockWriteGuard<'a, Tables>),
    /// Mode disque : le verrou n'est pris que le temps d'une consultation.
    OnDemand(&'a RwLock<Tables>),
}

impl TablesGuard<'_> {
    #[inline]
    fn read<R>(&self, consult: impl FnOnce(&Tables) -> R) -> R {
        match self {
            TablesGuard::Held(tables) => consult(tables),
            TablesGuard::OnDemand(lock) => consult(&lock.read().unwrap_or_else(|e| e.into_inner())),
        }
    }

    #[inline]
    fn write<R>(&mut self, change: impl FnOnce(&mut Tables) -> R) -> R {
        match self {
            TablesGuard::Held(tables) => change(tables),
            TablesGuard::OnDemand(lock) => change(&mut lock.write().unwrap_or_else(|e| e.into_inner())),
        }
    }
}

/// Session d'encodage de l'écrivain : crée les identifiants manquants.
pub struct Interner<'a> {
    dictionary: &'a Dictionary,
    tables: TablesGuard<'a>,
    writer: &'a mut DictWriter,
}

/// Texte d'une chaîne du mode mémoire, vue par l'écrivain : le bloc en cours de
/// remplissage compris.
#[inline]
fn text_of<'t>(dictionary: &'t Dictionary, writer: &'t DictWriter, string: u64) -> &'t str {
    let location = dictionary.locations.get(string as usize).expect("identifiant de chaîne inconnu");
    let chunk = (location >> 32) as usize;
    let text = if chunk == writer.pending_chunk {
        writer.pending.as_str()
    } else {
        dictionary.chunks.get(chunk).expect("bloc non publié")
    };
    read_string(text, (location & 0xFFFF_FFFF) as usize)
}

impl Interner<'_> {
    /// Identifiant de la chaîne `s`, créée si nécessaire.
    ///
    /// En mode disque, une erreur d'entrée-sortie met l'écrivain en échec (voir
    /// [`DictWriter::failure`]) : l'identifiant rendu ne désigne alors rien, et la
    /// transaction ne pourra pas être validée.
    pub fn string(&mut self, s: &str) -> u64 {
        let TablesGuard::Held(tables) = &mut self.tables else {
            return self.string_on_disk(s);
        };
        let dictionary = self.dictionary;
        let writer = &mut *self.writer;
        let hash = dictionary.hash(s);
        if let Some(found) = tables.strings.find(hash, |candidate| text_of(dictionary, writer, candidate) == s) {
            return found;
        }
        if writer.pending.len() >= CHUNK_TARGET {
            dictionary.publish(writer);
        }
        let offset = writer.pending.len();
        assert!(
            offset + s.len() < u32::MAX as usize,
            "chaîne trop longue pour le dictionnaire"
        );
        push_length(&mut writer.pending, s.len());
        writer.pending.push_str(s);
        let location = ((writer.pending_chunk as u64) << 32) | offset as u64;
        let string = dictionary.locations.push(location) as u64;
        assert!(string < MAX_STRINGS, "dictionnaire plein");
        tables.strings.insert(hash, string);
        writer.created_bytes += s.len() as u64 + STRING_ENTRY_BYTES;
        string
    }

    fn string_on_disk(&mut self, s: &str) -> u64 {
        let disk = self.dictionary.disk.as_ref().expect("dictionnaire en mode disque");
        let writer = self.writer.disk.as_deref_mut().expect("écrivain en mode disque");
        if writer.has_failed() {
            return 0;
        }
        let hash = self.dictionary.hash(s) & disk.hash_mask;
        match writer.intern(disk, hash, s) {
            Ok(string) => string,
            Err(error) => {
                writer.fail(error);
                0
            }
        }
    }

    /// Vrai si l'écrivain du dictionnaire est en échec (mode disque) : les identifiants
    /// rendus depuis ne désignent rien.
    pub fn has_failed(&self) -> bool {
        self.writer.disk.as_ref().is_some_and(|writer| writer.has_failed())
    }

    /// Mémoire estimée de tout ce que l'écrivain a créé dans le dictionnaire depuis son
    /// ouverture : texte et entrée de chaque chaîne nouvelle, entrée de chaque
    /// terme-triplet nouveau. Le compteur ne décroît jamais ; la différence entre deux
    /// lectures mesure ce qu'une suite d'encodages a ajouté — un terme déjà connu n'ajoute
    /// rien.
    pub fn created_bytes(&self) -> u64 {
        self.writer.created_bytes
    }

    /// Index du type de données d'IRI `iri`, créé si nécessaire.
    pub fn datatype(&mut self, iri: &str) -> u64 {
        if let Some(disk) = &self.dictionary.disk {
            if let Some(index) = self.tables.read(|tables| tables.datatype_names.get(iri).copied()) {
                return index;
            }
            let index = disk.datatype_names.push(iri.into()) as u64;
            assert!(index <= id::MAX_AUX, "trop de types de données distincts");
            self.tables.write(|tables| tables.datatype_names.insert(iri.into(), index));
            return index;
        }
        let string = self.string(iri);
        if let Some(index) = self.tables.read(|tables| tables.datatypes.get(&string).copied()) {
            return index;
        }
        let index = self.dictionary.datatypes.push(string) as u64;
        assert!(index <= id::MAX_AUX, "trop de types de données distincts");
        self.tables.write(|tables| tables.datatypes.insert(string, index));
        index
    }

    /// Index du couple (langue, direction), créé si nécessaire ; la langue doit être en
    /// minuscules.
    pub fn lang(&mut self, language: &str, direction: Option<Direction>) -> u64 {
        if self.dictionary.disk.is_some() {
            return match direction {
                None => self.restore_lang_key(language),
                Some(_) => self.restore_lang_key(&lang_key(language, direction)),
            };
        }
        let string = match direction {
            None => self.string(language),
            Some(_) => self.string(&lang_key(language, direction)),
        };
        if let Some(index) = self.tables.read(|tables| tables.langs.get(&string).copied()) {
            return index;
        }
        let index = self.dictionary.langs.push(string) as u64;
        assert!(index <= id::MAX_AUX, "trop d'étiquettes de langue distinctes");
        self.tables.write(|tables| tables.langs.insert(string, index));
        index
    }

    /// Mode disque : index de la langue de clé `langue` ou `langue--direction`, créé
    /// si nécessaire.
    pub(crate) fn restore_lang_key(&mut self, key: &str) -> u64 {
        let disk = self.dictionary.disk.as_ref().expect("dictionnaire en mode disque");
        if let Some(index) = self.tables.read(|tables| tables.lang_names.get(key).copied()) {
            return index;
        }
        let index = disk.lang_names.push(key.into()) as u64;
        assert!(index <= id::MAX_AUX, "trop d'étiquettes de langue distinctes");
        self.tables.write(|tables| tables.lang_names.insert(key.into(), index));
        index
    }

    /// Restauration : enregistre le type de données dont l'IRI est la chaîne `string`.
    pub(crate) fn restore_datatype(&mut self, string: u64) -> u64 {
        if let Some(index) = self.tables.read(|tables| tables.datatypes.get(&string).copied()) {
            return index;
        }
        let index = self.dictionary.datatypes.push(string) as u64;
        self.tables.write(|tables| tables.datatypes.insert(string, index));
        index
    }

    /// Restauration : enregistre la langue dont la clé est la chaîne `string`.
    pub(crate) fn restore_lang(&mut self, string: u64) -> u64 {
        if let Some(index) = self.tables.read(|tables| tables.langs.get(&string).copied()) {
            return index;
        }
        let index = self.dictionary.langs.push(string) as u64;
        self.tables.write(|tables| tables.langs.insert(string, index));
        index
    }

    #[inline]
    pub fn iri(&mut self, iri: &str) -> Id {
        id::iri(self.string(iri), false)
    }

    #[inline]
    pub fn simple_literal(&mut self, value: &str) -> Id {
        id::string(self.string(value), false)
    }

    pub fn lang_literal(
        &mut self,
        value: &str,
        language: &str,
        direction: Option<Direction>,
    ) -> Id {
        let lang = self.lang(language, direction);
        id::lang_string(self.string(value), false, lang, false)
    }

    /// Littéral typé ; les formes canoniques usuelles sont encodées directement.
    pub fn typed_literal(&mut self, value: &str, datatype: &str) -> Id {
        if datatype == xsd::STRING {
            return self.simple_literal(value);
        }
        if let Some(inline) = inline_literal(value, datatype) {
            return inline;
        }
        let datatype = self.datatype(datatype);
        id::typed(self.string(value), false, datatype, false)
    }

    pub fn literal(&mut self, literal: &Literal) -> Id {
        match literal.language() {
            Some(language) => self.lang_literal(literal.value(), language, literal.direction()),
            None => self.typed_literal(literal.value(), literal.datatype()),
        }
    }

    /// Terme-triplet de composants déjà encodés.
    pub fn triple(&mut self, s: Id, p: Id, o: Id) -> Id {
        if let Some(index) = self.tables.read(|tables| tables.triples.get(&[s, p, o]).copied()) {
            return id::triple(index, false);
        }
        let index = (self.dictionary.triples.push_all(&[s, p, o]) / 3) as u64;
        assert!(index <= id::MAX_PAYLOAD, "trop de termes-triplets distincts");
        self.tables.write(|tables| tables.triples.insert([s, p, o], index));
        self.writer.created_bytes += TRIPLE_ENTRY_BYTES;
        id::triple(index, false)
    }

    /// Nœud anonyme d'un document : la même étiquette donne le même nœud tant que la
    /// même table `blank_nodes` est utilisée.
    pub fn blank_node(&mut self, label: &str, blank_nodes: &mut BlankNodeMap) -> Id {
        if let Some(&existing) = blank_nodes.get(label) {
            return existing;
        }
        let fresh = self.dictionary.fresh_bnode();
        blank_nodes.insert(label.into(), fresh);
        fresh
    }

    pub fn subject(&mut self, subject: &Subject, blank_nodes: &mut BlankNodeMap) -> Id {
        match subject {
            Subject::NamedNode(n) => self.iri(n.as_str()),
            Subject::BlankNode(b) => self.blank_node(b.as_str(), blank_nodes),
        }
    }

    pub fn term(&mut self, term: &Term, blank_nodes: &mut BlankNodeMap) -> Id {
        match term {
            Term::NamedNode(n) => self.iri(n.as_str()),
            Term::BlankNode(b) => self.blank_node(b.as_str(), blank_nodes),
            Term::Literal(l) => self.literal(l),
            Term::Triple(t) => {
                let s = self.subject(&t.subject, blank_nodes);
                let p = self.iri(t.predicate.as_str());
                let o = self.term(&t.object, blank_nodes);
                self.triple(s, p, o)
            }
        }
    }

    /// Nom de graphe ; le graphe par défaut vaut [`id::NONE`].
    pub fn graph_name(&mut self, graph: &GraphName, blank_nodes: &mut BlankNodeMap) -> Id {
        match graph {
            GraphName::DefaultGraph => id::NONE,
            GraphName::NamedNode(n) => self.iri(n.as_str()),
            GraphName::BlankNode(b) => self.blank_node(b.as_str(), blank_nodes),
        }
    }

    /// Rend lisibles par tous les chaînes créées jusqu'ici.
    pub fn publish(&mut self) {
        self.dictionary.publish(self.writer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn literal(value: &str, datatype: &str) -> Term {
        Term::Literal(Literal::new_typed(value, NamedNode::new_unchecked(datatype)))
    }

    #[test]
    fn length_prefix() {
        let mut buffer = String::new();
        let lengths = [0usize, 1, 63, 64, 4095, 4096, 300_000];
        let mut offsets = Vec::new();
        for &length in &lengths {
            offsets.push(buffer.len());
            push_length(&mut buffer, length);
            buffer.push_str(&"é".repeat(length / 2));
            buffer.push_str(&"x".repeat(length % 2));
        }
        for (&length, &offset) in lengths.iter().zip(&offsets) {
            assert_eq!(read_string(&buffer, offset).len(), length);
        }
    }

    #[test]
    fn well_known_datatypes() {
        let (dictionary, _writer) = Dictionary::new();
        assert_eq!(dictionary.datatype_iri(dt::INTEGER), xsd::INTEGER);
        assert_eq!(dictionary.datatype_iri(dt::DATE_TIME_STAMP), xsd::DATE_TIME_STAMP);
        assert_eq!(dictionary.lookup_datatype(xsd::DOUBLE), Some(dt::DOUBLE));
        assert_eq!(dictionary.lookup_datatype("http://e/unknown"), None);
        assert!(dt::is_numeric(dt::UNSIGNED_BYTE) && !dt::is_numeric(dt::BOOLEAN));
        assert!(dt::is_integer_family(dt::LONG) && !dt::is_integer_family(dt::DECIMAL));
    }

    #[test]
    fn interning_round_trips() {
        let (dictionary, mut writer) = Dictionary::new();
        let mut blank_nodes = BlankNodeMap::default();
        let terms = vec![
            Term::NamedNode(NamedNode::new_unchecked("http://e/s")),
            Term::Literal(Literal::new_simple("chaîne")),
            Term::Literal(Literal::new_simple("")),
            Term::Literal(Literal::new_lang("chat", "fr").unwrap()),
            Term::Literal(Literal::new_lang_dir_unchecked("x", "ar", Some(Direction::Rtl))),
            literal("42", xsd::INTEGER),
            literal("042", xsd::INTEGER),
            literal("-7", xsd::INTEGER),
            literal("99999999999999999999999", xsd::INTEGER),
            literal("true", xsd::BOOLEAN),
            literal("1", xsd::BOOLEAN),
            literal("1.5", xsd::DECIMAL),
            literal("x", "http://e/custom"),
            Term::Triple(Box::new(Triple::new(
                NamedNode::new_unchecked("http://e/s"),
                NamedNode::new_unchecked("http://e/p"),
                Term::Triple(Box::new(Triple::new(
                    NamedNode::new_unchecked("http://e/a"),
                    NamedNode::new_unchecked("http://e/b"),
                    Literal::new_simple("c"),
                ))),
            ))),
        ];
        let ids: Vec<Id> = {
            let mut interner = dictionary.interner(&mut writer);
            terms.iter().map(|t| interner.term(t, &mut blank_nodes)).collect()
        };
        // Avant publication, les lecteurs ne voient pas les nouvelles chaînes.
        assert_eq!(dictionary.lookup(&terms[0]), None);
        dictionary.publish(&mut writer);
        for (term, &id) in terms.iter().zip(&ids) {
            assert_eq!(dictionary.decode(id).as_ref(), Some(term), "décodage de {term}");
            assert_eq!(dictionary.lookup(term), Some(id), "recherche de {term}");
        }
        assert_eq!(id::kind(ids[5]), id::KIND_INT);
        assert_eq!(id::kind(ids[6]), id::KIND_TYPED);
        assert_eq!(id::aux(ids[6]), dt::INTEGER);
        assert_eq!(id::kind(ids[8]), id::KIND_TYPED);
        assert_eq!(id::kind(ids[9]), id::KIND_BOOL);
        assert_eq!(id::kind(ids[10]), id::KIND_TYPED);
        // Un second encodage rend les mêmes identifiants.
        let again: Vec<Id> = {
            let mut interner = dictionary.interner(&mut writer);
            terms.iter().map(|t| interner.term(t, &mut blank_nodes)).collect()
        };
        assert_eq!(ids, again);
        assert_eq!(dictionary.lookup(&literal("43", xsd::INTEGER)), id::int(43));
        assert_eq!(dictionary.lookup(&Term::Literal(Literal::new_simple("absent"))), None);
    }

    #[test]
    fn blank_nodes_are_scoped_by_map() {
        let (dictionary, mut writer) = Dictionary::new();
        let mut first = BlankNodeMap::default();
        let mut second = BlankNodeMap::default();
        let mut interner = dictionary.interner(&mut writer);
        let a1 = interner.blank_node("a", &mut first);
        let a1_again = interner.blank_node("a", &mut first);
        let b1 = interner.blank_node("b", &mut first);
        let a2 = interner.blank_node("a", &mut second);
        assert_eq!(a1, a1_again);
        assert_ne!(a1, b1);
        assert_ne!(a1, a2);
        drop(interner);
        let Some(Term::BlankNode(node)) = dictionary.decode(a1) else { panic!() };
        assert_eq!(node.as_str(), Dictionary::bnode_label(id::payload(a1)));
    }

    #[test]
    fn many_strings_and_chunks() {
        let (dictionary, mut writer) = Dictionary::new();
        let count = 60_000u64;
        let ids: Vec<u64> = {
            let mut interner = dictionary.interner(&mut writer);
            (0..count).map(|i| interner.string(&format!("http://example.org/ressource/{i}"))).collect()
        };
        dictionary.publish(&mut writer);
        assert!(dictionary.chunks.len() >= 2, "plusieurs blocs attendus");
        for (i, &id) in ids.iter().enumerate().step_by(997) {
            let text = format!("http://example.org/ressource/{i}");
            assert_eq!(dictionary.str(id), text);
            assert_eq!(dictionary.lookup_string(&text), Some(id));
        }
        assert_eq!(dictionary.string_count(), count + dt::WELL_KNOWN.len() as u64);
    }

    #[test]
    fn concurrent_lookups_during_interning() {
        let (dictionary, mut writer) = Dictionary::new();
        let dictionary = Arc::new(dictionary);
        let reader = {
            let dictionary = Arc::clone(&dictionary);
            std::thread::spawn(move || {
                let mut found = 0u64;
                for round in 0..200 {
                    for i in (0..2_000u64).step_by(7) {
                        let text = format!("valeur-{i}");
                        if let Some(id) = dictionary.lookup_string(&text) {
                            assert_eq!(dictionary.str(id), text);
                            found += 1;
                        }
                    }
                    if round % 50 == 0 {
                        std::thread::yield_now();
                    }
                }
                found
            })
        };
        for batch in 0..20u64 {
            {
                let mut interner = dictionary.interner(&mut writer);
                for i in batch * 100..(batch + 1) * 100 {
                    interner.string(&format!("valeur-{i}"));
                }
            }
            dictionary.publish(&mut writer);
        }
        reader.join().unwrap();
        assert_eq!(dictionary.lookup_string("valeur-1999").map(|id| dictionary.str(id)), Some("valeur-1999"));
    }

    // ----- mode disque -----------------------------------------------------------

    use crate::disk::context::Tuning;
    use crate::disk::run::tests::{TempDir, test_context_with};
    use crate::disk::strings::FILE_NAME;

    /// Réglages réduits : niveaux d'index minuscules, pour multiplier les fusions.
    fn tiny(pending_limit: usize, cache_bytes: usize) -> Tuning {
        Tuning {
            cache_bytes,
            memory_levels: 1,
            pending_limit,
            io_buffer: 4096,
            log_limit: pending_limit,
            log_text_bytes: 1 << 20,
            level_base: 64,
            level_fanout_bits: 2,
        }
    }

    fn sample_terms() -> Vec<Term> {
        vec![
            Term::NamedNode(NamedNode::new_unchecked("http://e/s")),
            Term::Literal(Literal::new_simple("chaîne")),
            Term::Literal(Literal::new_simple("")),
            Term::Literal(Literal::new_lang("chat", "fr").unwrap()),
            Term::Literal(Literal::new_lang_dir_unchecked("x", "ar", Some(Direction::Rtl))),
            literal("42", xsd::INTEGER),
            literal("042", xsd::INTEGER),
            literal("true", xsd::BOOLEAN),
            literal("1.5", xsd::DECIMAL),
            literal("x", "http://e/custom"),
            Term::Triple(Box::new(Triple::new(
                NamedNode::new_unchecked("http://e/s"),
                NamedNode::new_unchecked("http://e/p"),
                Term::Triple(Box::new(Triple::new(
                    NamedNode::new_unchecked("http://e/a"),
                    NamedNode::new_unchecked("http://e/b"),
                    Literal::new_simple("c"),
                ))),
            ))),
        ]
    }

    #[test]
    fn disk_interning_round_trips() {
        let directory = TempDir::new("dico-termes");
        let context = test_context_with(&directory, 1024, tiny(4096, 1 << 20));
        let (dictionary, mut writer) = Dictionary::create_on_disk(&context).unwrap();
        assert!(dictionary.is_on_disk());
        assert_eq!(dictionary.datatype_iri(dt::INTEGER), xsd::INTEGER);
        assert_eq!(dictionary.datatype_iri(dt::DATE_TIME_STAMP), xsd::DATE_TIME_STAMP);
        assert_eq!(dictionary.lookup_datatype(xsd::DOUBLE), Some(dt::DOUBLE));
        assert_eq!(dictionary.lookup_datatype("http://e/unknown"), None);
        assert_eq!(dictionary.datatype_count(), dt::WELL_KNOWN.len() as u64);
        // Les types d'office ne sont pas des chaînes du fichier.
        assert_eq!(dictionary.string_count(), 0);

        let mut blank_nodes = BlankNodeMap::default();
        let terms = sample_terms();
        let ids: Vec<Id> = {
            let mut interner = dictionary.interner(&mut writer);
            terms.iter().map(|t| interner.term(t, &mut blank_nodes)).collect()
        };
        // Avant publication, les lecteurs ne trouvent pas les nouvelles chaînes.
        assert_eq!(dictionary.lookup(&terms[0]), None);
        assert_eq!(dictionary.string_count(), 0);
        dictionary.publish(&mut writer);
        for (term, &id) in terms.iter().zip(&ids) {
            assert_eq!(dictionary.decode(id).as_ref(), Some(term), "décodage de {term}");
            assert_eq!(dictionary.lookup(term), Some(id), "recherche de {term}");
        }
        assert_eq!(id::kind(ids[5]), id::KIND_INT);
        assert_eq!((id::kind(ids[6]), id::aux(ids[6])), (id::KIND_TYPED, dt::INTEGER));
        assert_eq!(dictionary.lang(id::aux(ids[3])), ("fr", None));
        assert_eq!(dictionary.lang(id::aux(ids[4])), ("ar", Some(Direction::Rtl)));
        assert_eq!(dictionary.lookup_lang("fr", None), Some(id::aux(ids[3])));
        assert_eq!(dictionary.lookup_lang("ar", Some(Direction::Rtl)), Some(id::aux(ids[4])));
        assert_eq!(dictionary.lookup_lang("ar", None), None);
        assert_eq!(dictionary.datatype_iri(id::aux(ids[9])), "http://e/custom");
        assert_eq!(dictionary.triple_count(), 2);
        // Chaînes distinctes : s, chaîne, « », chat, x, 042, 1.5, p, a, b, c.
        assert_eq!(dictionary.string_count(), 11);
        assert_eq!(&*dictionary.text(id::payload(ids[1])), "chaîne");
        assert_eq!(&*dictionary.text(id::payload(ids[2])), "");
        // Un second encodage rend les mêmes identifiants, et ne crée rien.
        let again: Vec<Id> = {
            let mut interner = dictionary.interner(&mut writer);
            terms.iter().map(|t| interner.term(t, &mut blank_nodes)).collect()
        };
        assert_eq!(ids, again);
        dictionary.publish(&mut writer);
        assert_eq!(dictionary.string_count(), 11);
        assert_eq!(dictionary.lookup(&literal("43", xsd::INTEGER)), id::int(43));
        assert_eq!(dictionary.lookup(&Term::Literal(Literal::new_simple("absent"))), None);
        assert_eq!(dictionary.lookup(&literal("x", "http://e/absent")), None);
        assert!(writer.failure().is_none() && context.health().is_ok());
    }

    /// Enregistre `count` chaînes par lots ; renvoie leurs identifiants.
    fn intern_many(dictionary: &Dictionary, writer: &mut DictWriter, count: u64, batch: u64) -> Vec<u64> {
        let mut ids = Vec::new();
        for start in (0..count).step_by(batch as usize) {
            {
                let mut interner = dictionary.interner(writer);
                for i in start..(start + batch).min(count) {
                    ids.push(interner.string(&format!("http://example.org/ressource/{i}")));
                }
            }
            dictionary.publish(writer);
        }
        ids
    }

    #[test]
    fn disk_many_strings_spill_to_files() {
        let directory = TempDir::new("dico-volume");
        // Petit cache : la plupart des recherches relisent des blocs.
        let context = test_context_with(&directory, 1024, tiny(2048, 64 * 1024));
        let (dictionary, mut writer) = Dictionary::create_on_disk(&context).unwrap();
        let count = 20_000u64;
        let ids = intern_many(&dictionary, &mut writer, count, 3000);
        assert!(writer.failure().is_none());
        assert_eq!(dictionary.string_count(), count);
        let disk = writer.disk.as_ref().unwrap();
        assert_eq!(disk.index.len() as u64, count);
        assert!(disk.index.disk_levels().len() >= 2, "plusieurs niveaux sur disque attendus");
        // Les identifiants sont des positions croissantes, tous distincts.
        assert!(ids.windows(2).all(|w| w[0] < w[1]));
        for (i, &id) in ids.iter().enumerate().step_by(37) {
            let text = format!("http://example.org/ressource/{i}");
            assert_eq!(&*dictionary.text(id), text);
            assert_eq!(dictionary.lookup_string(&text), Some(id));
            assert_eq!(dictionary.lookup_iri(&text), Some(id::iri(id, false)));
        }
        assert_eq!(dictionary.lookup_string("http://example.org/ressource/20000"), None);
        // Réencodage : par la table des derniers textes, les couples récents ou l'index.
        let again = intern_many(&dictionary, &mut writer, count, 7000);
        assert_eq!(ids, again);
        assert_eq!(dictionary.string_count(), count);
        // `try_str` et les tables du mode mémoire ne servent pas.
        assert_eq!(dictionary.try_str(ids[0]), None);
        assert!(context.health().is_ok());
    }

    #[test]
    fn disk_hash_collisions_are_resolved_by_text() {
        let directory = TempDir::new("dico-collisions");
        let context = test_context_with(&directory, 1024, tiny(2048, 1 << 20));
        let (mut dictionary, mut writer) = Dictionary::create_on_disk(&context).unwrap();
        // Seize hachages distincts : chaque recherche compare de nombreux candidats.
        dictionary.set_hash_mask(0xF);
        let count = 3000u64;
        let ids = intern_many(&dictionary, &mut writer, count, 700);
        let distinct: std::collections::BTreeSet<u64> = ids.iter().copied().collect();
        assert_eq!(distinct.len() as u64, count);
        assert_eq!(dictionary.string_count(), count);
        for (i, &id) in ids.iter().enumerate().step_by(11) {
            let text = format!("http://example.org/ressource/{i}");
            assert_eq!(dictionary.lookup_string(&text), Some(id));
        }
        assert_eq!(dictionary.lookup_string("absent"), None);
        assert_eq!(intern_many(&dictionary, &mut writer, count, 1100), ids);
        assert_eq!(dictionary.string_count(), count);
        assert!(writer.failure().is_none() && context.health().is_ok());
    }

    #[test]
    fn disk_dictionary_reopens_from_its_durable_state() {
        let directory = TempDir::new("dico-reprise");
        let tuning = tiny(1024, 1 << 20);
        let context = test_context_with(&directory, 1024, tuning);
        let (dictionary, mut writer) = Dictionary::create_on_disk(&context).unwrap();
        let mut blank_nodes = BlankNodeMap::default();
        let terms = sample_terms();
        let term_ids: Vec<Id> = {
            let mut interner = dictionary.interner(&mut writer);
            terms.iter().map(|t| interner.term(t, &mut blank_nodes)).collect()
        };
        let ids = intern_many(&dictionary, &mut writer, 5000, 900);
        let fresh_node = dictionary.fresh_bnode();

        // Ce que le manifeste retiendrait : textes synchronisés, index tout en fichiers.
        let disk_writer = writer.disk.as_deref_mut().unwrap();
        disk_writer.index.flush_volatile().unwrap();
        let (strings_end, strings_tail_crc) = dictionary.disk.as_ref().unwrap().strings.sync(&disk_writer.strings).unwrap();
        for run in disk_writer.index.runs() {
            run.mark_live();
        }
        let (len, levels) = (disk_writer.index.len(), disk_writer.index.disk_levels());
        let (seed, string_count, bnode_counter) = (dictionary.seed(), dictionary.string_count(), dictionary.bnode_counter());
        let datatypes: Vec<String> = (0..dictionary.datatype_count()).map(|i| dictionary.datatype_iri(i).to_owned()).collect();
        let langs: Vec<String> = (0..dictionary.lang_count()).map(|i| dictionary.lang_key(i).to_owned()).collect();
        let triples: Vec<[Id; 3]> = (0..dictionary.triple_count()).map(|i| dictionary.triple(i)).collect();
        let state = |context: &Arc<DiskContext>| DiskDictState {
            seed,
            strings_end,
            strings_tail_crc,
            string_count,
            index: LsmIndex::from_disk(context, len, &levels).unwrap(),
            datatypes: datatypes.clone(),
            langs: langs.clone(),
            triples: triples.clone(),
            bnode_counter,
        };
        // Des textes jamais validés suivent la fin durable.
        {
            let mut interner = dictionary.interner(&mut writer);
            interner.string("jamais validé");
        }
        dictionary.publish(&mut writer);
        let next_file = context.next_file();
        let reopened_context = test_context_with(&directory, 1024, tuning);
        reopened_context.reserve_files_below(next_file);
        let reopened_state = state(&reopened_context);
        drop((writer, dictionary));

        let (dictionary, mut writer) = Dictionary::open_on_disk(&reopened_context, reopened_state).unwrap();
        for (term, &id) in terms.iter().zip(&term_ids) {
            assert_eq!(dictionary.decode(id).as_ref(), Some(term), "décodage de {term}");
            assert_eq!(dictionary.lookup(term), Some(id), "recherche de {term}");
        }
        for (i, &id) in ids.iter().enumerate().step_by(13) {
            let text = format!("http://example.org/ressource/{i}");
            assert_eq!(dictionary.lookup_string(&text), Some(id));
            assert_eq!(&*dictionary.text(id), text);
        }
        assert_eq!(dictionary.lookup_string("jamais validé"), None);
        assert_eq!(dictionary.string_count(), 5011);
        assert!(id::payload(dictionary.fresh_bnode()) > id::payload(fresh_node));
        // L'écriture reprend : mêmes identifiants pour les termes connus, nouveaux
        // identifiants à la suite de la fin durable.
        let again: Vec<Id> = {
            let mut interner = dictionary.interner(&mut writer);
            terms.iter().map(|t| interner.term(t, &mut blank_nodes)).collect()
        };
        assert_eq!(again, term_ids);
        let next = dictionary.interner(&mut writer).string("suite");
        assert_eq!(next, strings_end);
        dictionary.publish(&mut writer);
        assert_eq!(dictionary.lookup_string("suite"), Some(next));
        assert!(writer.failure().is_none() && reopened_context.health().is_ok());

        // Un manifeste incohérent est refusé.
        let mut bad = state(&reopened_context);
        bad.datatypes[3] = "http://e/autre".to_owned();
        assert!(Dictionary::open_on_disk(&reopened_context, bad).is_err());
        let mut bad = state(&reopened_context);
        bad.strings_tail_crc ^= 1;
        assert!(Dictionary::open_on_disk(&reopened_context, bad).is_err());
    }

    #[test]
    fn disk_errors_fail_the_transaction_and_spare_the_writer() {
        let directory = TempDir::new("dico-echec");
        let context = test_context_with(&directory, 1024, tiny(1024, 0));
        let (dictionary, mut writer) = Dictionary::create_on_disk(&context).unwrap();
        let ids = intern_many(&dictionary, &mut writer, 3000, 3000);
        assert!(writer.failure().is_none());
        let fresh = |writer: &mut DictWriter, text: &str| dictionary.interner(writer).string(text);

        // Écritures refusées, comme sur un disque plein : la création de chaînes
        // échoue dès qu'une page doit être écrite.
        context.refuse_writes_after(Some(0));
        let mut failed_at = None;
        for i in 0..2000 {
            fresh(&mut writer, &format!("pendant la panne {i}"));
            if writer.failure().is_some() {
                failed_at = Some(i);
                break;
            }
        }
        let failed_at = failed_at.expect("une page devait être écrite");
        let error = writer.failure().unwrap().to_string();
        assert!(error.contains("panne simulée"), "{error}");
        assert!(dictionary.interner(&mut writer).has_failed());
        // La transaction en échec ne crée plus rien, et rien d'elle n'est publié.
        assert_eq!(fresh(&mut writer, "encore"), 0);
        dictionary.publish(&mut writer);
        assert_eq!(dictionary.lookup_string("pendant la panne 0"), None);
        assert_eq!(dictionary.lookup_string("encore"), None);

        // Le disque retrouve de la place : la transaction suivante réussit, et les
        // chaînes déjà créées gardent leurs identifiants.
        context.refuse_writes_after(None);
        writer.clear_failure();
        let first = fresh(&mut writer, "pendant la panne 0");
        let retried = fresh(&mut writer, &format!("pendant la panne {failed_at}"));
        let more = intern_many(&dictionary, &mut writer, 6000, 2500);
        assert!(writer.failure().is_none());
        assert_eq!(more[..3000], ids[..]);
        assert_eq!(dictionary.lookup_string("pendant la panne 0"), Some(first));
        assert_eq!(dictionary.lookup_string(&format!("pendant la panne {failed_at}")), Some(retried));
        assert_eq!(&*dictionary.text(retried), format!("pendant la panne {failed_at}"));
        for (i, &id) in more.iter().enumerate().step_by(41) {
            assert_eq!(&*dictionary.text(id), format!("http://example.org/ressource/{i}"));
        }
        // Chaque chaîne n'existe qu'une fois.
        assert_eq!(dictionary.string_count(), 6000 + failed_at as u64 + 1);

        // Une page de texte altérée : la comparaison d'un candidat échoue, et avec
        // elle la transaction ; les autres pages restent utilisables.
        dictionary.publish(&mut writer);
        let path = directory.0.join(FILE_NAME);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[200] ^= 0x01;
        std::fs::write(&path, &bytes).unwrap();
        let mut failed = false;
        for i in 0..200 {
            fresh(&mut writer, &format!("http://example.org/ressource/{i}"));
            failed |= writer.failure().is_some();
        }
        assert!(failed, "la page altérée devait être relue");
        let error = writer.failure().unwrap().to_string();
        assert!(error.contains("altérée"), "{error}");
        writer.clear_failure();
        let other = fresh(&mut writer, "sans rapport avec la page altérée");
        assert!(other > 0 && writer.failure().is_none());
        assert_eq!(&*dictionary.text(*ids.last().unwrap()), "http://example.org/ressource/2999");
    }

    #[test]
    fn disk_concurrent_lookups_during_interning() {
        let directory = TempDir::new("dico-concurrence");
        let context = test_context_with(&directory, 1024, tiny(512, 256 * 1024));
        let (dictionary, mut writer) = Dictionary::create_on_disk(&context).unwrap();
        let dictionary = Arc::new(dictionary);
        let published = Arc::new(AtomicU64::new(0));
        let readers: Vec<_> = (0..3u64)
            .map(|reader| {
                let (dictionary, published) = (Arc::clone(&dictionary), Arc::clone(&published));
                std::thread::spawn(move || {
                    let mut found = 0u64;
                    while published.load(Ordering::Acquire) < 6000 {
                        let known = published.load(Ordering::Acquire);
                        for i in (reader..6000).step_by(53) {
                            let text = format!("valeur-{i}");
                            match dictionary.lookup_string(&text) {
                                Some(id) => {
                                    assert_eq!(&*dictionary.text(id), text);
                                    found += 1;
                                }
                                // Tout ce qui était publié avant la recherche se trouve.
                                None => assert!(i >= known, "valeur-{i} introuvable alors que {known} sont publiées"),
                            }
                        }
                        let _ = dictionary.lookup_datatype("http://e/type");
                    }
                    found
                })
            })
            .collect();
        for batch in 0..60u64 {
            {
                let mut interner = dictionary.interner(&mut writer);
                for i in batch * 100..(batch + 1) * 100 {
                    interner.string(&format!("valeur-{i}"));
                }
                interner.typed_literal("v", "http://e/type");
            }
            dictionary.publish(&mut writer);
            published.store((batch + 1) * 100, Ordering::Release);
        }
        for reader in readers {
            reader.join().unwrap();
        }
        assert!(writer.failure().is_none() && context.health().is_ok());
        assert_eq!(dictionary.string_count(), 6001);
    }
}
