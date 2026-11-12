//! Manifeste : l'état durable de référence d'un magasin en mode disque.
//!
//! Le fichier `MANIFEST` dit quels fichiers composent le magasin et dans quel état :
//! les tranches de chaque index, la fin durable des textes du dictionnaire, les types
//! de données et les langues, les compteurs, et, pour chaque famille d'index, le
//! premier segment de journal qu'il faut rejouer.
//!
//! Il est remplacé d'un coup : écrit dans un fichier temporaire, synchronisé, renommé,
//! puis le répertoire est synchronisé. Un magasin est toujours dans l'état que décrit
//! son manifeste, complété par le rejeu du journal.

use super::io::sync_directory;
use crate::lsm::DiskLevelInfo;
use crate::persist::{Reader, corrupted, crc32, put_u64, put_varint};
use crate::storage::{Family, StorageError};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

/// Nom du manifeste dans le répertoire du magasin.
pub const FILE_NAME: &str = "MANIFEST";
/// Nom du fichier temporaire d'un manifeste en cours d'écriture.
pub const TEMPORARY_NAME: &str = "MANIFEST.tmp";

const MAGIC: &[u8; 8] = b"RSTDMANI";
const FORMAT_VERSION: u32 = 1;

/// Nombre de familles d'index.
pub const FAMILIES: usize = 4;
/// Nombre d'index décrits : les neuf index de quads, l'ensemble des graphes nommés et
/// l'index du dictionnaire.
pub const INDEXES: usize = 11;

/// Rang, dans le manifeste, des index d'un magasin.
pub mod slot {
    pub const SPO: usize = 0;
    pub const POS: usize = 1;
    pub const OSP: usize = 2;
    pub const GSPO: usize = 3;
    pub const GPOS: usize = 4;
    pub const GOSP: usize = 5;
    pub const SPOG: usize = 6;
    pub const POSG: usize = 7;
    pub const OSPG: usize = 8;
    pub const GRAPHS: usize = 9;
    pub const DICTIONARY: usize = 10;
}

/// Nombre de composants des clés de l'index de rang `slot`.
pub const fn index_width(slot: usize) -> usize {
    match slot {
        slot::SPO | slot::POS | slot::OSP => 3,
        slot::GRAPHS => 1,
        slot::DICTIONARY => 2,
        _ => 4,
    }
}

/// Famille de l'index de rang `slot`.
pub const fn index_family(slot: usize) -> Family {
    match slot {
        slot::SPO | slot::POS | slot::OSP => Family::Default,
        slot::GRAPHS => Family::Graphs,
        slot::DICTIONARY => Family::Dictionary,
        _ => Family::Named,
    }
}

/// Rang d'une famille dans la table des repères de rejeu.
pub const fn family_slot(family: Family) -> usize {
    match family {
        Family::Default => 0,
        Family::Named => 1,
        Family::Graphs => 2,
        Family::Dictionary => 3,
    }
}

/// État durable d'un index : son nombre de clés et ses niveaux sur disque.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IndexState {
    pub len: u64,
    pub levels: Vec<DiskLevelInfo>,
}

impl IndexState {
    /// Numéros des fichiers de l'index.
    pub fn files(&self) -> impl Iterator<Item = u64> + '_ {
        self.levels.iter().flat_map(|level| level.adds.iter().chain(level.dels.iter()).map(|&(id, _)| id))
    }
}

/// Contenu du manifeste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// Prochain numéro de fichier de tranche.
    pub next_file: u64,
    /// Numéro du segment de journal courant.
    pub segment: u64,
    /// Graine du hachage des textes du dictionnaire.
    pub seed: u64,
    /// Fin durable de `strings.dat` et somme de contrôle de sa dernière page.
    pub strings_end: u64,
    pub strings_tail_crc: u32,
    /// Nombre de chaînes du dictionnaire.
    pub string_count: u64,
    /// Nombre de termes-triplets écrits dans `triples.dat`.
    pub triple_count: u64,
    /// Prochain numéro de nœud anonyme.
    pub bnode_counter: u64,
    /// IRI des types de données, dans l'ordre de leurs index.
    pub datatypes: Vec<String>,
    /// Clés `langue` ou `langue--direction`, dans l'ordre de leurs index.
    pub langs: Vec<String>,
    /// État de chaque index, dans l'ordre de [`slot`].
    pub indexes: [IndexState; INDEXES],
    /// Pour chaque famille, numéro du premier segment de journal dont les
    /// enregistrements ne sont pas contenus dans ses fichiers.
    pub markers: [u64; FAMILIES],
}

fn put_text(out: &mut Vec<u8>, text: &str) {
    put_varint(out, text.len() as u64).expect("écriture en mémoire");
    out.extend_from_slice(text.as_bytes());
}

fn put_run(out: &mut Vec<u8>, run: Option<(u64, u64)>) {
    let (id, len) = run.unwrap_or((0, 0));
    put_varint(out, id).expect("écriture en mémoire");
    put_varint(out, len).expect("écriture en mémoire");
}

fn read_text(reader: &mut Reader<'_>) -> Result<String, StorageError> {
    let length = reader.count(1)?;
    match std::str::from_utf8(reader.take(length)?) {
        Ok(text) => Ok(text.to_owned()),
        Err(_) => Err(corrupted("manifeste : texte invalide")),
    }
}

fn read_run(reader: &mut Reader<'_>) -> Result<Option<(u64, u64)>, StorageError> {
    let (id, len) = (reader.varint()?, reader.varint()?);
    match (id, len) {
        (0, 0) => Ok(None),
        (0, _) | (_, 0) => Err(corrupted("manifeste : tranche invalide")),
        _ => Ok(Some((id, len))),
    }
}

impl Manifest {
    /// Manifeste d'un magasin neuf.
    pub fn empty(seed: u64, datatypes: Vec<String>) -> Self {
        Self {
            next_file: 1,
            segment: 1,
            seed,
            strings_end: 0,
            strings_tail_crc: crc32(&[]),
            string_count: 0,
            triple_count: 0,
            bnode_counter: 1,
            datatypes,
            langs: Vec::new(),
            indexes: std::array::from_fn(|_| IndexState::default()),
            markers: [1; FAMILIES],
        }
    }

    /// Plus ancien segment de journal à conserver.
    pub fn oldest_segment(&self) -> u64 {
        self.markers.iter().copied().min().unwrap_or(self.segment)
    }

    /// Numéros de toutes les tranches citées.
    pub fn files(&self) -> impl Iterator<Item = u64> + '_ {
        self.indexes.iter().flat_map(IndexState::files)
    }

    /// Forme binaire, close par sa somme de contrôle.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        for value in [self.next_file, self.segment, self.seed, self.strings_end] {
            put_u64(&mut out, value).expect("écriture en mémoire");
        }
        out.extend_from_slice(&self.strings_tail_crc.to_le_bytes());
        for value in [self.string_count, self.triple_count, self.bnode_counter] {
            put_u64(&mut out, value).expect("écriture en mémoire");
        }
        for texts in [&self.datatypes, &self.langs] {
            put_varint(&mut out, texts.len() as u64).expect("écriture en mémoire");
            for text in texts {
                put_text(&mut out, text);
            }
        }
        for index in &self.indexes {
            put_varint(&mut out, index.len).expect("écriture en mémoire");
            put_varint(&mut out, index.levels.len() as u64).expect("écriture en mémoire");
            for level in &index.levels {
                put_varint(&mut out, u64::from(level.level)).expect("écriture en mémoire");
                put_run(&mut out, level.adds);
                put_run(&mut out, level.dels);
            }
        }
        for marker in self.markers {
            put_u64(&mut out, marker).expect("écriture en mémoire");
        }
        let crc = crc32(&out);
        out.extend_from_slice(&crc.to_le_bytes());
        out
    }

    /// Relit la forme binaire.
    pub fn decode(bytes: &[u8]) -> Result<Self, StorageError> {
        if bytes.len() < MAGIC.len() + 8 || bytes[..MAGIC.len()] != MAGIC[..] {
            return Err(corrupted("manifeste : ce n'est pas un manifeste de rusted-store"));
        }
        let (body, crc) = bytes.split_at(bytes.len() - 4);
        if crc32(body).to_le_bytes() != crc {
            return Err(corrupted("manifeste altéré (somme de contrôle)"));
        }
        let mut reader = Reader::new(&body[MAGIC.len()..]);
        let version = reader.u32()?;
        if version != FORMAT_VERSION {
            return Err(corrupted(&format!("manifeste : version de format {version} inconnue")));
        }
        let (next_file, segment, seed, strings_end) = (reader.u64()?, reader.u64()?, reader.u64()?, reader.u64()?);
        let strings_tail_crc = reader.u32()?;
        let (string_count, triple_count, bnode_counter) = (reader.u64()?, reader.u64()?, reader.u64()?);
        let mut lists = [Vec::new(), Vec::new()];
        for list in &mut lists {
            for _ in 0..reader.count(1)? {
                list.push(read_text(&mut reader)?);
            }
        }
        let [datatypes, langs] = lists;
        let mut indexes: [IndexState; INDEXES] = std::array::from_fn(|_| IndexState::default());
        for index in &mut indexes {
            index.len = reader.varint()?;
            for _ in 0..reader.count(3)? {
                let level = reader.varint()?;
                let (adds, dels) = (read_run(&mut reader)?, read_run(&mut reader)?);
                let Ok(level) = u32::try_from(level) else {
                    return Err(corrupted("manifeste : niveau d'index invalide"));
                };
                index.levels.push(DiskLevelInfo { level, adds, dels });
            }
        }
        let mut markers = [0u64; FAMILIES];
        for marker in &mut markers {
            *marker = reader.u64()?;
        }
        if !reader.is_at_end() {
            return Err(corrupted("manifeste trop long"));
        }
        let manifest = Self {
            next_file,
            segment,
            seed,
            strings_end,
            strings_tail_crc,
            string_count,
            triple_count,
            bnode_counter,
            datatypes,
            langs,
            indexes,
            markers,
        };
        if manifest.markers.iter().any(|&marker| marker == 0 || marker > segment)
            || manifest.files().any(|id| id >= next_file)
        {
            return Err(corrupted("manifeste incohérent"));
        }
        Ok(manifest)
    }

    /// Lit le manifeste de `directory` ; `None` si le répertoire n'en a pas.
    pub fn read(directory: &Path) -> Result<Option<Self>, StorageError> {
        match fs::read(directory.join(FILE_NAME)) {
            Ok(bytes) => Self::decode(&bytes).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Remplace le manifeste de `directory`. Avec `sync`, le remplacement est durable
    /// au retour ; sinon il n'est garanti que face à l'arrêt du processus.
    pub fn write(&self, directory: &Path, sync: bool) -> Result<(), StorageError> {
        let temporary = directory.join(TEMPORARY_NAME);
        let mut file = File::create(&temporary)?;
        file.write_all(&self.encode())?;
        if sync {
            file.sync_all()?;
        }
        drop(file);
        fs::rename(&temporary, directory.join(FILE_NAME))?;
        if sync {
            sync_directory(directory)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::run::tests::TempDir;

    fn sample() -> Manifest {
        let mut manifest = Manifest::empty(0xDEAD_BEEF, vec![String::new(), "http://www.w3.org/2001/XMLSchema#string".into()]);
        manifest.next_file = 40;
        manifest.segment = 7;
        manifest.strings_end = 123_456;
        manifest.strings_tail_crc = 0xABCD_EF01;
        manifest.string_count = 999;
        manifest.triple_count = 3;
        manifest.bnode_counter = 12;
        manifest.langs = vec!["fr".into(), "ar--rtl".into()];
        manifest.indexes[slot::SPO] = IndexState {
            len: 1500,
            levels: vec![
                DiskLevelInfo { level: 1, adds: Some((31, 600)), dels: Some((32, 100)) },
                DiskLevelInfo { level: 3, adds: Some((12, 1000)), dels: None },
            ],
        };
        manifest.indexes[slot::DICTIONARY] =
            IndexState { len: 999, levels: vec![DiskLevelInfo { level: 2, adds: Some((39, 999)), dels: None }] };
        manifest.markers = [7, 5, 5, 6];
        manifest
    }

    #[test]
    fn manifest_round_trips() {
        let manifest = sample();
        assert_eq!(Manifest::decode(&manifest.encode()).unwrap(), manifest);
        assert_eq!(manifest.oldest_segment(), 5);
        assert_eq!(manifest.files().collect::<Vec<_>>(), vec![31, 32, 12, 39]);
        let empty = Manifest::empty(1, Vec::new());
        assert_eq!(Manifest::decode(&empty.encode()).unwrap(), empty);
        assert_eq!(empty.oldest_segment(), 1);
    }

    #[test]
    fn manifest_is_replaced_atomically() {
        let directory = TempDir::new("manifeste");
        assert_eq!(Manifest::read(&directory.0).unwrap(), None);
        let mut manifest = sample();
        manifest.write(&directory.0, true).unwrap();
        assert_eq!(Manifest::read(&directory.0).unwrap().as_ref(), Some(&manifest));
        manifest.segment = 8;
        manifest.write(&directory.0, false).unwrap();
        assert_eq!(Manifest::read(&directory.0).unwrap().unwrap().segment, 8);
        assert!(!directory.0.join(TEMPORARY_NAME).exists());
    }

    #[test]
    fn damaged_manifests_are_refused() {
        let bytes = sample().encode();
        // Chaque octet altéré est détecté ; un fichier tronqué aussi.
        for position in (0..bytes.len()).step_by(3) {
            let mut damaged = bytes.clone();
            damaged[position] ^= 0x10;
            assert!(Manifest::decode(&damaged).is_err(), "octet {position}");
        }
        for length in [0, 7, 12, bytes.len() / 2, bytes.len() - 1] {
            assert!(Manifest::decode(&bytes[..length]).is_err(), "longueur {length}");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(Manifest::decode(&longer).is_err());
        // Incohérences que la somme de contrôle ne voit pas.
        let mut manifest = sample();
        manifest.markers[2] = 8;
        assert!(Manifest::decode(&manifest.encode()).is_err(), "repère au-delà du segment courant");
        let mut manifest = sample();
        manifest.next_file = 39;
        assert!(Manifest::decode(&manifest.encode()).is_err(), "fichier au-delà de la numérotation");
    }

    #[test]
    fn index_slots_cover_the_families() {
        let widths: Vec<usize> = (0..INDEXES).map(index_width).collect();
        assert_eq!(widths, [3, 3, 3, 4, 4, 4, 4, 4, 4, 1, 2]);
        let families: Vec<usize> = (0..INDEXES).map(|slot| family_slot(index_family(slot))).collect();
        assert_eq!(families, [0, 0, 0, 1, 1, 1, 1, 1, 1, 2, 3]);
    }
}
