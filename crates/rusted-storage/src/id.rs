//! Identifiants de termes sur 64 bits.
//!
//! Tout terme RDF est représenté par un `u64` :
//!
//! ```text
//!  63    60 59         40 39                               0
//! ┌────────┬─────────────┬──────────────────────────────────┐
//! │ genre  │ auxiliaire  │ charge utile                     │
//! └────────┴─────────────┴──────────────────────────────────┘
//! ```
//!
//! * `genre` (4 bits) : nature du terme ;
//! * `auxiliaire` (20 bits) : identifiant du type de données ou du couple
//!   (langue, direction) d'un littéral ; son bit de poids fort signale un identifiant
//!   du dictionnaire local à une requête ;
//! * `charge utile` (40 bits) : identifiant de chaîne, numéro de nœud anonyme ou
//!   identifiant de terme-triplet ; son bit de poids fort signale lui aussi un
//!   identifiant local.
//!
//! Les entiers `xsd:integer` canoniques de valeur absolue inférieure à 2⁵⁹ et les
//! booléens canoniques sont encodés directement dans l'identifiant, sans passage par le
//! dictionnaire. L'identifiant `0` signifie « non lié » (ou « graphe par défaut » dans la
//! position de graphe d'un quad).

/// Identifiant d'un terme.
pub type Id = u64;

/// Absence de terme : variable non liée, ou graphe par défaut.
pub const NONE: Id = 0;

pub const KIND_SHIFT: u32 = 60;
pub const KIND_IRI: u64 = 1;
pub const KIND_BNODE: u64 = 2;
/// Littéral simple (`xsd:string`).
pub const KIND_STRING: u64 = 3;
/// Littéral avec étiquette de langue (et éventuellement direction).
pub const KIND_LANG: u64 = 4;
/// Littéral typé dont la forme lexicale est dans le dictionnaire.
pub const KIND_TYPED: u64 = 5;
/// Entier `xsd:integer` canonique encodé dans l'identifiant.
pub const KIND_INT: u64 = 6;
/// Booléen `xsd:boolean` canonique encodé dans l'identifiant.
pub const KIND_BOOL: u64 = 7;
pub const KIND_TRIPLE: u64 = 8;

const AUX_SHIFT: u32 = 40;
/// Bit signalant une charge utile locale à la requête.
pub const LOCAL_PAYLOAD: u64 = 1 << 39;
/// Bit signalant un auxiliaire local à la requête.
pub const LOCAL_AUX: u64 = 1 << 59;
/// Masque de la charge utile, bit local exclu.
pub const PAYLOAD_MASK: u64 = (1 << 39) - 1;
/// Masque de l'auxiliaire (après décalage), bit local exclu.
pub const AUX_MASK: u64 = (1 << 19) - 1;
/// Nombre maximal d'identifiants auxiliaires (types de données, langues).
pub const MAX_AUX: u64 = AUX_MASK;
/// Nombre maximal d'identifiants de charge utile.
pub const MAX_PAYLOAD: u64 = PAYLOAD_MASK;

const INT_BITS: u32 = 60;
/// Plus grand entier encodable directement.
pub const MAX_INLINE_INT: i64 = (1 << 59) - 1;
/// Plus petit entier encodable directement.
pub const MIN_INLINE_INT: i64 = -(1 << 59) + 1;

/// Genre d'un identifiant (`KIND_*`), `0` pour [`NONE`].
#[inline]
pub const fn kind(id: Id) -> u64 {
    id >> KIND_SHIFT
}

/// Charge utile, bit local exclu.
#[inline]
pub const fn payload(id: Id) -> u64 {
    id & PAYLOAD_MASK
}

/// Vrai si la charge utile désigne le dictionnaire local à la requête.
#[inline]
pub const fn has_local_payload(id: Id) -> bool {
    id & LOCAL_PAYLOAD != 0
}

/// Auxiliaire, bit local exclu.
#[inline]
pub const fn aux(id: Id) -> u64 {
    (id >> AUX_SHIFT) & AUX_MASK
}

/// Vrai si l'auxiliaire désigne le dictionnaire local à la requête.
#[inline]
pub const fn has_local_aux(id: Id) -> bool {
    id & LOCAL_AUX != 0
}

#[inline]
const fn with_payload(kind: u64, payload: u64, local: bool) -> Id {
    (kind << KIND_SHIFT) | (payload & PAYLOAD_MASK) | if local { LOCAL_PAYLOAD } else { 0 }
}

#[inline]
const fn with_aux(id: Id, aux: u64, local: bool) -> Id {
    id | ((aux & AUX_MASK) << AUX_SHIFT) | if local { LOCAL_AUX } else { 0 }
}

/// IRI dont le texte a pour identifiant de chaîne `string`.
#[inline]
pub const fn iri(string: u64, local: bool) -> Id {
    with_payload(KIND_IRI, string, local)
}

/// Nœud anonyme numéro `number`.
#[inline]
pub const fn bnode(number: u64, local: bool) -> Id {
    with_payload(KIND_BNODE, number, local)
}

/// Littéral simple.
#[inline]
pub const fn string(string: u64, local: bool) -> Id {
    with_payload(KIND_STRING, string, local)
}

/// Littéral avec langue : `lang` identifie le couple (langue, direction).
#[inline]
pub const fn lang_string(string: u64, local: bool, lang: u64, local_lang: bool) -> Id {
    with_aux(with_payload(KIND_LANG, string, local), lang, local_lang)
}

/// Littéral typé : `datatype` identifie le type de données.
#[inline]
pub const fn typed(string: u64, local: bool, datatype: u64, local_datatype: bool) -> Id {
    with_aux(with_payload(KIND_TYPED, string, local), datatype, local_datatype)
}

/// Terme-triplet numéro `triple`.
#[inline]
pub const fn triple(triple: u64, local: bool) -> Id {
    with_payload(KIND_TRIPLE, triple, local)
}

/// Entier encodé directement, si sa valeur le permet.
#[inline]
pub const fn int(value: i64) -> Option<Id> {
    if value >= MIN_INLINE_INT && value <= MAX_INLINE_INT {
        Some((KIND_INT << KIND_SHIFT) | (value as u64 & ((1 << INT_BITS) - 1)))
    } else {
        None
    }
}

/// Valeur d'un entier encodé directement.
#[inline]
pub const fn int_value(id: Id) -> i64 {
    ((id << (64 - INT_BITS)) as i64) >> (64 - INT_BITS)
}

/// Booléen encodé directement.
#[inline]
pub const fn boolean(value: bool) -> Id {
    (KIND_BOOL << KIND_SHIFT) | value as u64
}

/// Valeur d'un booléen encodé directement.
#[inline]
pub const fn bool_value(id: Id) -> bool {
    id & 1 != 0
}

#[inline]
pub const fn is_iri(id: Id) -> bool {
    kind(id) == KIND_IRI
}

#[inline]
pub const fn is_bnode(id: Id) -> bool {
    kind(id) == KIND_BNODE
}

#[inline]
pub const fn is_literal(id: Id) -> bool {
    matches!(kind(id), KIND_STRING | KIND_LANG | KIND_TYPED | KIND_INT | KIND_BOOL)
}

#[inline]
pub const fn is_triple(id: Id) -> bool {
    kind(id) == KIND_TRIPLE
}

/// Vrai si l'identifiant dépend du dictionnaire local à une requête : un tel terme ne
/// peut pas figurer dans le magasin.
#[inline]
pub const fn is_local(id: Id) -> bool {
    match kind(id) {
        KIND_IRI | KIND_BNODE | KIND_STRING | KIND_TRIPLE => has_local_payload(id),
        KIND_LANG | KIND_TYPED => has_local_payload(id) || has_local_aux(id),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let id = iri(123_456_789, false);
        assert_eq!((kind(id), payload(id), has_local_payload(id)), (KIND_IRI, 123_456_789, false));
        let id = typed(7, true, 300_000, false);
        assert_eq!(kind(id), KIND_TYPED);
        assert_eq!((payload(id), aux(id)), (7, 300_000));
        assert!(has_local_payload(id) && !has_local_aux(id) && is_local(id));
        let id = lang_string(MAX_PAYLOAD, false, MAX_AUX, true);
        assert_eq!((payload(id), aux(id)), (MAX_PAYLOAD, MAX_AUX));
        assert!(!has_local_payload(id) && has_local_aux(id) && is_local(id));
        assert!(!is_local(bnode(5, false)) && is_local(bnode(5, true)));
        assert!(is_triple(triple(9, false)) && !is_literal(triple(9, false)));
    }

    #[test]
    fn inline_values() {
        for v in [0, 1, -1, 42, -42, MAX_INLINE_INT, MIN_INLINE_INT] {
            let id = int(v).unwrap();
            assert_eq!(kind(id), KIND_INT);
            assert_eq!(int_value(id), v);
            assert!(is_literal(id) && !is_local(id));
        }
        assert!(int(MAX_INLINE_INT + 1).is_none());
        assert!(int(MIN_INLINE_INT - 1).is_none());
        assert!(int(i64::MIN).is_none());
        assert!(bool_value(boolean(true)) && !bool_value(boolean(false)));
        assert_ne!(int(0).unwrap(), NONE);
        assert_ne!(boolean(false), NONE);
    }
}
