//! Fermetures sauvegardées : les triplets déduits d'un graphe, écrits à côté du magasin.
//!
//! Chaque fermeture gardée sur disque l'est dans son fichier, `closure-<clé>.bin`, dans
//! le répertoire du magasin. Le fichier dit par quel code il a été écrit ([`SOURCES`]),
//! pour quel régime, quels graphes et quel état du magasin il vaut — l'état est désigné
//! par sa position dans le journal ([`JournalPosition`]) — puis porte l'image de la
//! fermeture ([`Closure::write`]).
//!
//! ```text
//! en-tête   « RSTDCLOS », format (u32)
//!           empreinte des sources du logiciel (u64)
//!           régime : longueur (u8), nom
//!           graphes : nombre (u32), identifiants (u64 ; 0 : le graphe par défaut)
//!           position dans le journal : fichier, longueur, condensé (u64 chacun)
//!           CRC-32 de l'en-tête
//! image     ce qu'écrit `Closure::write`
//! fin       CRC-32 de tout ce qui précède
//! ```
//!
//! Un fichier est remplacé d'un coup : écrit sous un nom temporaire, synchronisé si le
//! magasin synchronise son journal, puis renommé. Ce n'est jamais qu'une copie de ce qui
//! se recalcule : un fichier absent, altéré, périmé, étranger ou écrit par un autre code
//! est ignoré, et la fermeture est recalculée. Les règles qui décident d'écrire et de
//! relire sont dans
//! [`crate::closures::Inference`].

use crate::inference;
use rusted_sparql::{Closure, ClosureKey, Entailment};
use rusted_storage::persist::crc32_update;
use rusted_storage::{Id, JournalPosition, id};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"RSTDCLOS";
/// Format du fichier : 2 depuis que l'en-tête porte l'empreinte des sources.
const FORMAT: u32 = 2;
/// Empreinte des sources dont dépend ce qu'un fichier contient, calculée à la
/// construction (`build.rs`, `sources.rs`) : celles de cette *crate* et de toutes celles
/// du dépôt dont elle dépend. Un fichier n'est relu que par une construction du logiciel
/// qui a la même : ce qu'il porte ne vaut que pour le code qui l'a calculé.
pub(crate) const SOURCES: u64 = hexadecimal(env!("RUSTED_STORE_SOURCES"));
/// Octets du début de l'en-tête, de longueur fixe : marque, format, empreinte des
/// sources, longueur du nom du régime.
const FIXED: usize = 8 + 4 + 8 + 1;
const PREFIX: &str = "closure-";
const SUFFIX: &str = ".bin";
const TEMPORARY_SUFFIX: &str = ".tmp";
/// Octets des tampons d'écriture et de lecture.
const BUFFER: usize = 1 << 16;

/// Valeur d'une suite de chiffres hexadécimaux, à la compilation.
const fn hexadecimal(text: &str) -> u64 {
    let digits = text.as_bytes();
    assert!(!digits.is_empty() && digits.len() <= 16, "empreinte des sources mal formée");
    let mut value = 0u64;
    let mut at = 0;
    while at < digits.len() {
        let digit = match digits[at] {
            byte @ b'0'..=b'9' => byte - b'0',
            byte @ b'a'..=b'f' => byte - b'a' + 10,
            _ => panic!("empreinte des sources mal formée"),
        };
        value = value << 4 | digit as u64;
        at += 1;
    }
    value
}

/// Journal écrit depuis la sauvegarde d'une fermeture, en octets, à partir duquel elle
/// est réécrite : autant que pèse son fichier — ce qu'il en coûte de la tenir sur disque
/// reste ainsi de l'ordre de ce que coûte le journal —, sans descendre sous 64 Kio ni
/// dépasser 16 Mio.
///
/// Le plafond borne ce qu'une ouverture doit rattraper : un triplet modifié occupe au
/// moins 24 octets du journal, et 16 Mio en rapportent donc moins que le dépôt n'accepte
/// d'en relire.
pub(crate) fn rewrite_after(file_bytes: u64) -> u64 {
    file_bytes.clamp(1 << 16, 16 << 20)
}

/// Ce que le dépôt sait d'un fichier de fermeture : l'état pour lequel il vaut, et sa taille.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Saved {
    pub(crate) position: JournalPosition,
    pub(crate) bytes: u64,
}

/// Vrai si une fermeture de cette clé peut être gardée sur disque : pas sous le régime
/// D, et seulement pour des graphes que le dictionnaire du magasin connaît — un graphe
/// qu'une requête est seule à nommer porte un identifiant qui ne vaut que pour elle.
pub(crate) fn storable(key: &ClosureKey) -> bool {
    !matches!(key.regime, Entailment::Simple | Entailment::D) && key.graphs.iter().all(|&graph| !id::is_local(graph))
}

/// Nom du fichier d'une fermeture : une empreinte de sa clé (FNV-1a, 64 bits). Deux
/// clés de même empreinte se disputeraient le fichier ; l'en-tête dit laquelle l'occupe.
pub(crate) fn file_name(key: &ClosureKey) -> String {
    format!("{PREFIX}{:016x}{SUFFIX}", fingerprint(key))
}

fn temporary_name(key: &ClosureKey) -> String {
    format!("{PREFIX}{:016x}{TEMPORARY_SUFFIX}", fingerprint(key))
}

fn fingerprint(key: &ClosureKey) -> u64 {
    let mut hash = 0xCBF2_9CE4_8422_2325u64;
    let mut mix = |bytes: &[u8]| {
        for &byte in bytes {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3);
        }
    };
    mix(key.regime.name().as_bytes());
    mix(&[0xFF]);
    for graph in key.graphs.iter() {
        mix(&graph.to_le_bytes());
    }
    hash
}

/// En-tête d'un fichier de fermeture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Header {
    pub(crate) regime: Entailment,
    pub(crate) graphs: Vec<Id>,
    pub(crate) position: JournalPosition,
    /// Octets de l'image qui suit l'en-tête.
    pub(crate) image: u64,
    /// Octets du fichier.
    pub(crate) bytes: u64,
}

impl Header {
    /// Clé de la fermeture que porte le fichier.
    pub(crate) fn key(&self) -> ClosureKey {
        ClosureKey { graphs: self.graphs.as_slice().into(), regime: self.regime }
    }

    fn encode(key: &ClosureKey, position: &JournalPosition, sources: u64) -> io::Result<Vec<u8>> {
        let too_long = || io::Error::other("clé de fermeture trop longue");
        let name = key.regime.name().as_bytes();
        let mut header = Vec::with_capacity(64 + 8 * key.graphs.len());
        header.extend_from_slice(MAGIC);
        header.extend_from_slice(&FORMAT.to_le_bytes());
        header.extend_from_slice(&sources.to_le_bytes());
        header.push(u8::try_from(name.len()).map_err(|_| too_long())?);
        header.extend_from_slice(name);
        header.extend_from_slice(&u32::try_from(key.graphs.len()).map_err(|_| too_long())?.to_le_bytes());
        for graph in key.graphs.iter() {
            header.extend_from_slice(&graph.to_le_bytes());
        }
        for word in [position.file, position.offset, position.digest] {
            header.extend_from_slice(&word.to_le_bytes());
        }
        let crc = !crc32_update(!0, &header);
        header.extend_from_slice(&crc.to_le_bytes());
        Ok(header)
    }
}

/// Lecture d'un fichier de fermeture : l'en-tête d'abord, puis l'image, que lit
/// [`Closure::read`], puis la somme de contrôle, que vérifie [`Reader::verified`].
pub(crate) struct Reader {
    input: BufReader<File>,
    /// CRC, en cours de calcul, de ce qui a été lu.
    crc: u32,
}

impl Read for Reader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.input.read(buffer)?;
        self.crc = crc32_update(self.crc, &buffer[..read]);
        Ok(read)
    }
}

impl Reader {
    /// Ouvre le fichier et lit son en-tête ; `None` s'il manque, si son en-tête n'est pas
    /// celui d'un fichier de fermeture de ce format, ou s'il a été écrit par un autre
    /// code que celui-ci ([`SOURCES`]).
    pub(crate) fn open(path: &Path) -> Option<(Reader, Header)> {
        let file = File::open(path).ok()?;
        let bytes = file.metadata().ok()?.len();
        let mut reader = Reader { input: BufReader::with_capacity(BUFFER, file), crc: !0 };
        let mut fixed = [0u8; FIXED];
        reader.read_exact(&mut fixed).ok()?;
        if fixed[..8] != MAGIC[..] || fixed[8..12] != FORMAT.to_le_bytes() {
            return None;
        }
        // Écrit par une autre construction du logiciel : ce que le fichier porte a été
        // calculé par un autre code, et ne vaut pas pour celui-ci.
        if fixed[12..20] != SOURCES.to_le_bytes() && !inference::mutation::is("save:sources-not-checked") {
            return None;
        }
        let mut name = vec![0u8; usize::from(fixed[20])];
        reader.read_exact(&mut name).ok()?;
        let regime = Entailment::ALL.into_iter().find(|regime| regime.name().as_bytes() == name)?;
        let count = u64::from(reader.u32()?);
        // Un décompte altéré ne fait pas réserver plus que le fichier ne contient.
        if count * 8 > bytes {
            return None;
        }
        let mut graphs = Vec::with_capacity(count as usize);
        for _ in 0..count {
            graphs.push(reader.u64()?);
        }
        let position = JournalPosition { file: reader.u64()?, offset: reader.u64()?, digest: reader.u64()? };
        let computed = !reader.crc;
        if reader.u32()? != computed {
            return None;
        }
        let header_bytes = FIXED as u64 + name.len() as u64 + 4 + 8 * count + 24 + 4;
        let image = bytes.checked_sub(header_bytes + 4)?;
        Some((reader, Header { regime, graphs, position, image, bytes }))
    }

    fn u32(&mut self) -> Option<u32> {
        let mut bytes = [0u8; 4];
        self.read_exact(&mut bytes).ok()?;
        Some(u32::from_le_bytes(bytes))
    }

    fn u64(&mut self) -> Option<u64> {
        let mut bytes = [0u8; 8];
        self.read_exact(&mut bytes).ok()?;
        Some(u64::from_le_bytes(bytes))
    }

    /// Une fois l'image lue : vrai si la somme de contrôle qui la suit est celle de tout
    /// ce qui a été lu, et si rien ne la suit.
    pub(crate) fn verified(mut self) -> bool {
        let computed = !self.crc;
        self.u32() == Some(computed) && matches!(self.input.read(&mut [0u8; 1]), Ok(0))
    }
}

/// Écrivain qui calcule le CRC de ce qu'il transmet et en compte les octets.
struct Writer {
    file: File,
    crc: u32,
    bytes: u64,
}

impl Write for Writer {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.file.write(buffer)?;
        self.crc = crc32_update(self.crc, &buffer[..written]);
        self.bytes += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Écrit dans `directory` le fichier de la fermeture `closure`, qui vaut pour l'état de
/// position `position`, à la place de celui qui s'y trouvait. Rend la taille du fichier.
/// En cas d'échec, le fichier précédent reste en place.
pub(crate) fn write(
    directory: &Path,
    key: &ClosureKey,
    position: &JournalPosition,
    closure: &Closure,
    sync: bool,
) -> io::Result<u64> {
    write_as(SOURCES, directory, key, position, closure, sync)
}

/// Comme [`write`], sous l'empreinte des sources `sources` : un fichier tel que
/// l'écrirait une autre construction du logiciel (essais).
pub(crate) fn write_as(
    sources: u64,
    directory: &Path,
    key: &ClosureKey,
    position: &JournalPosition,
    closure: &Closure,
    sync: bool,
) -> io::Result<u64> {
    let temporary = directory.join(temporary_name(key));
    let written = (|| -> io::Result<u64> {
        let header = Header::encode(key, position, sources)?;
        let mut out = BufWriter::with_capacity(BUFFER, Writer { file: File::create(&temporary)?, crc: !0, bytes: 0 });
        out.write_all(&header)?;
        closure.write(&mut out)?;
        let mut writer = out.into_inner().map_err(|error| error.into_error())?;
        let crc = !writer.crc;
        writer.file.write_all(&crc.to_le_bytes())?;
        if sync {
            writer.file.sync_all()?;
        }
        drop(writer.file);
        fs::rename(&temporary, directory.join(file_name(key)))?;
        Ok(writer.bytes + 4)
    })();
    match written {
        Ok(bytes) => {
            if sync {
                sync_directory(directory);
            }
            Ok(bytes)
        }
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            Err(error)
        }
    }
}

/// Rend durable ce qui vient d'être renommé ; sans effet là où un répertoire ne s'ouvre pas.
fn sync_directory(directory: &Path) {
    if let Ok(handle) = File::open(directory) {
        let _ = handle.sync_all();
    }
}

/// Supprime le fichier de la fermeture de cette clé, s'il existe.
pub(crate) fn remove(directory: &Path, key: &ClosureKey) {
    let _ = fs::remove_file(directory.join(file_name(key)));
}

/// Fichiers de fermetures du répertoire, et restes d'écritures interrompues.
pub(crate) struct Listing {
    pub(crate) files: Vec<PathBuf>,
    pub(crate) temporaries: Vec<PathBuf>,
}

/// Recense les fichiers de fermetures de `directory`.
pub(crate) fn list(directory: &Path) -> Listing {
    let mut listing = Listing { files: Vec::new(), temporaries: Vec::new() };
    let Ok(entries) = fs::read_dir(directory) else { return listing };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rest) = name.strip_prefix(PREFIX) else { continue };
        let fingerprint = |rest: &str| rest.len() == 16 && rest.bytes().all(|byte| byte.is_ascii_hexdigit());
        if rest.strip_suffix(SUFFIX).is_some_and(fingerprint) {
            listing.files.push(entry.path());
        } else if rest.strip_suffix(TEMPORARY_SUFFIX).is_some_and(fingerprint) {
            listing.temporaries.push(entry.path());
        }
    }
    listing.files.sort();
    listing
}

/// Vrai si `path` porte le nom que la clé `key` donne à son fichier.
pub(crate) fn is_file_of(path: &Path, key: &ClosureKey) -> bool {
    path.file_name().and_then(|name| name.to_str()) == Some(file_name(key).as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(regime: Entailment, graphs: &[Id]) -> ClosureKey {
        ClosureKey { graphs: graphs.into(), regime }
    }

    /// Le nom d'un fichier ne dépend que de la clé, et ne change pas d'une version à
    /// l'autre : c'est par lui qu'une fermeture est retrouvée après un redémarrage.
    #[test]
    fn file_names_are_stable() {
        let default_graph = key(Entailment::Rdfs, &[id::NONE]);
        assert_eq!(file_name(&default_graph), "closure-99b48319f7c73c61.bin");
        assert_eq!(temporary_name(&default_graph), "closure-99b48319f7c73c61.tmp");
        let named = id::iri(7, false);
        let keys = [
            default_graph.clone(),
            key(Entailment::RhoDf, &[id::NONE]),
            key(Entailment::Rdf, &[id::NONE]),
            key(Entailment::Rdfs, &[named]),
            key(Entailment::Rdfs, &[id::NONE, named]),
            key(Entailment::Rdfs, &[]),
        ];
        let mut names: Vec<String> = keys.iter().map(file_name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), keys.len());
        assert!(is_file_of(Path::new("/ailleurs/closure-99b48319f7c73c61.bin"), &default_graph));
        assert!(!is_file_of(Path::new("/ailleurs/closure-99b48319f7c73c61.bin"), &keys[1]));
    }

    /// L'empreinte des sources est lue, à la compilation, dans ce que le script de
    /// construction a remis : seize chiffres hexadécimaux.
    #[test]
    fn the_fingerprint_of_the_sources_is_read_at_compile_time() {
        assert_eq!(hexadecimal("0"), 0);
        assert_eq!(hexadecimal("00ff"), 255);
        assert_eq!(hexadecimal("0123456789abcdef"), 0x0123_4567_89AB_CDEF);
        assert_eq!(hexadecimal("ffffffffffffffff"), u64::MAX);
        assert_eq!(format!("{SOURCES:016x}"), env!("RUSTED_STORE_SOURCES"));
    }

    #[test]
    fn only_shared_graphs_under_kept_regimes_are_storable() {
        let named = id::iri(7, false);
        let local = id::iri(7, true);
        assert!(id::is_local(local) && !id::is_local(named));
        for regime in [Entailment::Rdf, Entailment::Rdfs, Entailment::RhoDf] {
            assert!(storable(&key(regime, &[id::NONE])));
            assert!(storable(&key(regime, &[id::NONE, named])));
            assert!(!storable(&key(regime, &[named, local])));
        }
        assert!(!storable(&key(Entailment::D, &[id::NONE])));
        assert!(!storable(&key(Entailment::Simple, &[id::NONE])));
    }

    #[test]
    fn a_file_is_rewritten_after_its_own_weight_of_journal() {
        assert_eq!(rewrite_after(0), 64 << 10);
        assert_eq!(rewrite_after(500), 64 << 10);
        assert_eq!(rewrite_after(1 << 20), 1 << 20);
        assert_eq!(rewrite_after(1 << 30), 16 << 20);
    }

    /// Le recensement d'un répertoire ne retient que ce qui porte un nom de fichier de
    /// fermeture ou de reste d'écriture.
    #[test]
    fn a_directory_is_listed_by_names() {
        let directory = std::env::temp_dir().join(format!("rusted-store-recensement-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        let names = [
            "closure-00000000000000aa.bin",
            "closure-99b48319f7c73c61.bin",
            "closure-99b48319f7c73c61.tmp",
            "closure-99b48319f7c73c6.bin",
            "closure-99b48319f7c73c61x.bin",
            "closure-zzzzzzzzzzzzzzzz.bin",
            "closure-99b48319f7c73c61.bak",
            "Closure-99b48319f7c73c61.bin",
            "wal-000001.log",
        ];
        for name in names {
            fs::write(directory.join(name), b"x").unwrap();
        }
        let listing = list(&directory);
        let name = |path: &PathBuf| path.file_name().unwrap().to_str().unwrap().to_owned();
        assert_eq!(listing.files.iter().map(name).collect::<Vec<_>>(), names[..2]);
        assert_eq!(listing.temporaries.iter().map(name).collect::<Vec<_>>(), names[2..3]);
        // Un fichier qui n'a pas d'en-tête de fermeture n'en est pas un.
        assert!(Reader::open(&directory.join(names[0])).is_none());
        assert!(Reader::open(&directory.join("absent")).is_none());
        fs::remove_dir_all(&directory).unwrap();
        assert!(list(&directory).files.is_empty());
    }
}
