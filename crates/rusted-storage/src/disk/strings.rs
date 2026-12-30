//! Fichier des textes du dictionnaire (`strings.dat`).
//!
//! Le fichier est une suite de pages de 16 Kio. Une page contient des enregistrements
//! `longueur · texte` ; la longueur est écrite en chiffres de 5 bits dans des octets
//! ASCII (`0x40` à `0x7F`), si bien qu'une page est du texte UTF-8 valide et qu'un octet
//! nul ne peut être que du remplissage. Un texte ne chevauche jamais deux pages ; les
//! 8 derniers octets d'une page portent le CRC-32 du reste, en hexadécimal. Un texte
//! plus long qu'une page occupe seul un *bloc long* : une suite de pages entières,
//! close par la même somme de contrôle.
//!
//! **L'identifiant d'une chaîne est la position de son enregistrement dans le
//! fichier.** Le lire, c'est obtenir sa page (par le cache de blocs) et y lire
//! l'enregistrement : aucune table de positions n'est tenue en mémoire.
//!
//! La dernière page, incomplète, vit en mémoire. L'écrivain la complète en privé
//! ([`StringWriter`]) et la *publie* par remplacement d'une référence partagée ; une
//! page pleine est écrite dans le fichier avant que la suivante ne soit publiée.

use super::cache::{Block, TextPage};
use super::context::DiskContext;
use super::io::{read_exact_at, write_all_at};
use crate::persist::crc32;
use crate::storage::StorageError;
use std::fs::{File, OpenOptions};
use std::ops::Deref;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

/// Taille d'une page, en octets.
pub const PAGE: usize = 16 * 1024;
const TRAILER: usize = 8;
/// Octets d'une page disponibles pour les enregistrements.
const PAGE_CAPACITY: usize = PAGE - TRAILER;
/// Numéro du fichier des textes dans le cache de blocs (les tranches commencent à 1).
const CACHE_FILE: u64 = 0;
/// Plus long texte accepté.
pub const MAX_TEXT_BYTES: usize = 1 << 30;
/// Nom du fichier dans le répertoire du magasin.
pub const FILE_NAME: &str = "strings.dat";

/// Vue sur un texte du dictionnaire, partagée avec la page qui le contient.
#[derive(Clone)]
pub struct SharedStr {
    page: TextPage,
    start: u32,
    end: u32,
}

impl SharedStr {
    fn empty() -> Self {
        Self { page: TextPage::detached(String::new()), start: 0, end: 0 }
    }
}

impl Deref for SharedStr {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        &self.page[self.start as usize..self.end as usize]
    }
}

impl std::fmt::Debug for SharedStr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&**self, f)
    }
}

/// Écrit `length` en chiffres de 5 bits, poids faibles d'abord ; le bit `0x20` annonce
/// un chiffre de plus.
fn push_length(buffer: &mut Vec<u8>, mut length: usize) {
    loop {
        let digit = (length & 0x1F) as u8;
        length >>= 5;
        if length == 0 {
            buffer.push(0x40 | digit);
            return;
        }
        buffer.push(0x60 | digit);
    }
}

fn length_digits(mut length: usize) -> usize {
    let mut digits = 1;
    while length >= 32 {
        length >>= 5;
        digits += 1;
    }
    digits
}

/// Bornes du texte de l'enregistrement qui commence à `offset` ; `None` si les octets
/// ne forment pas un enregistrement contenu dans `bytes`.
#[inline]
fn record_bounds(bytes: &[u8], offset: usize) -> Option<(usize, usize)> {
    let mut position = offset;
    let mut length = 0usize;
    let mut shift = 0u32;
    loop {
        let byte = *bytes.get(position)?;
        position += 1;
        if byte & 0xC0 != 0x40 || shift > 35 {
            return None;
        }
        length |= usize::from(byte & 0x1F) << shift;
        if byte & 0x20 == 0 {
            break;
        }
        shift += 5;
    }
    let end = position.checked_add(length)?;
    (end <= bytes.len()).then_some((position, end))
}

fn hex_crc(bytes: &[u8]) -> [u8; TRAILER] {
    let mut trailer = [0u8; TRAILER];
    let crc = crc32(bytes);
    for (i, slot) in trailer.iter_mut().enumerate() {
        let digit = (crc >> (28 - 4 * i)) & 0xF;
        *slot = b"0123456789abcdef"[digit as usize];
    }
    trailer
}

/// Parcourt les enregistrements d'une zone du fichier : `bytes` est le contenu du
/// fichier à partir de la position `position`, qui est une frontière d'enregistrement.
/// Chaque enregistrement est présenté avec son identifiant (sa position) et son texte.
///
/// C'est ainsi que le rejeu du journal retrouve les chaînes créées par une
/// transaction : le journal ne conserve que les octets ajoutés au fichier.
pub fn for_each_record(position: u64, bytes: &[u8], mut visit: impl FnMut(u64, &str)) -> Result<(), StorageError> {
    let invalid = || StringFile::corrupted("journal : textes illisibles");
    let mut offset = 0usize;
    while offset < bytes.len() {
        let id = position + offset as u64;
        let in_page = (id % PAGE as u64) as usize;
        if in_page >= PAGE_CAPACITY || bytes[offset] == 0 {
            // Remplissage et somme de contrôle : la suite est à la page suivante.
            offset += PAGE - in_page;
            continue;
        }
        let (start, end) = record_bounds(bytes, offset).ok_or_else(invalid)?;
        let text = std::str::from_utf8(&bytes[start..end]).map_err(|_| invalid())?;
        visit(id, text);
        if end - offset > PAGE_CAPACITY {
            // Bloc long : des pages entières, closes par leur somme de contrôle.
            if in_page != 0 {
                return Err(invalid());
            }
            offset += (end - offset + TRAILER).div_ceil(PAGE) * PAGE;
        } else if in_page + (end - offset) > PAGE_CAPACITY {
            return Err(invalid());
        } else {
            offset = end;
        }
    }
    Ok(())
}

/// Page de fin publiée : son numéro et son contenu, du début de la page à la fin
/// publiée.
struct Tail {
    page: u64,
    text: TextPage,
}

/// Fichier des textes ouvert.
pub struct StringFile {
    context: Arc<DiskContext>,
    file: File,
    /// Numéro de la page de fin publiée, lisible sans verrou : en deçà, une page est
    /// complète et se lit dans le fichier.
    tail_page: AtomicU64,
    tail: RwLock<Tail>,
}

/// État privé de l'unique écrivain : la page en cours de remplissage.
pub struct StringWriter {
    page: u64,
    buffer: Vec<u8>,
    /// Vrai si la page en cours a changé depuis sa dernière publication.
    unpublished: bool,
}

impl StringWriter {
    /// Position de la fin du fichier logique : identifiant de la prochaine chaîne.
    pub fn end(&self) -> u64 {
        self.page * PAGE as u64 + self.buffer.len() as u64
    }
}

impl StringFile {
    fn corrupted(message: impl std::fmt::Display) -> StorageError {
        StorageError::Corrupted(format!("{FILE_NAME} : {message}"))
    }

    /// Crée un fichier vide dans le répertoire du contexte.
    pub fn create(context: &Arc<DiskContext>) -> Result<(Self, StringWriter), StorageError> {
        let path = context.directory().join(FILE_NAME);
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path)?;
        Ok(Self::assemble(context, file, 0, Vec::new()))
    }

    /// Ouvre le fichier et le ramène à sa fin durable `end`, dont le manifeste connaît
    /// la somme de contrôle de la dernière page (`tail_crc`). Un fichier absent est
    /// créé si aucun texte n'est durable.
    pub fn open(context: &Arc<DiskContext>, end: u64, tail_crc: u32) -> Result<(Self, StringWriter), StorageError> {
        let path: &Path = &context.directory().join(FILE_NAME);
        let file = OpenOptions::new().read(true).write(true).create(end == 0).truncate(false).open(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Self::corrupted("fichier manquant"),
            _ => StorageError::Io(e),
        })?;
        if file.metadata()?.len() < end {
            return Err(Self::corrupted("fichier plus court que sa fin durable (tronqué ?)"));
        }
        // Ce qui suit la fin durable n'a pas été validé, ou le sera par le rejeu du journal.
        file.set_len(end)?;
        let page = end / PAGE as u64;
        let mut buffer = vec![0u8; (end % PAGE as u64) as usize];
        read_exact_at(&file, &mut buffer, page * PAGE as u64)?;
        if crc32(&buffer) != tail_crc {
            return Err(Self::corrupted("dernière page altérée (somme de contrôle)"));
        }
        if std::str::from_utf8(&buffer).is_err() {
            return Err(Self::corrupted("dernière page invalide"));
        }
        Ok(Self::assemble(context, file, page, buffer))
    }

    fn assemble(context: &Arc<DiskContext>, file: File, page: u64, buffer: Vec<u8>) -> (Self, StringWriter) {
        let text = Self::tail_text(context, &buffer).expect("page de fin vérifiée");
        let strings = Self {
            context: Arc::clone(context),
            file,
            tail_page: AtomicU64::new(page),
            tail: RwLock::new(Tail { page, text }),
        };
        (strings, StringWriter { page, buffer, unpublished: false })
    }

    // ----- écriture --------------------------------------------------------------------

    /// Complète la page en cours (remplissage, somme de contrôle), l'écrit dans le
    /// fichier et ouvre la suivante.
    fn finish_page(&self, writer: &mut StringWriter) -> Result<(), StorageError> {
        debug_assert!(writer.buffer.len() <= PAGE_CAPACITY);
        let filled = writer.buffer.len();
        writer.buffer.resize(PAGE_CAPACITY, 0);
        let trailer = hex_crc(&writer.buffer);
        writer.buffer.extend_from_slice(&trailer);
        let written =
            self.context.check_write().and_then(|()| write_all_at(&self.file, &writer.buffer, writer.page * PAGE as u64));
        if let Err(error) = written {
            // La page reste en cours, telle qu'elle était : l'écriture pourra être
            // retentée.
            writer.buffer.truncate(filled);
            return Err(error.into());
        }
        self.context.count_written(PAGE as u64);
        writer.buffer.clear();
        self.start_page(writer, writer.page + 1);
        Ok(())
    }

    /// Fait de `page` la page en cours, vide, et la publie : les pages précédentes sont
    /// désormais lues dans le fichier.
    fn start_page(&self, writer: &mut StringWriter, page: u64) {
        writer.page = page;
        writer.unpublished = false;
        let mut tail = self.tail.write().unwrap_or_else(|e| e.into_inner());
        *tail = Tail { page, text: TextPage::detached(String::new()) };
        self.tail_page.store(page, Ordering::Release);
    }

    /// Ajoute un texte et renvoie son identifiant : la position de son enregistrement.
    pub fn append(&self, writer: &mut StringWriter, text: &str) -> Result<u64, StorageError> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(Self::corrupted(format!("texte de {} octets trop long pour le dictionnaire", text.len())));
        }
        let record = length_digits(text.len()) + text.len();
        if record > PAGE_CAPACITY {
            return self.append_long(writer, text, record);
        }
        if writer.buffer.len() + record > PAGE_CAPACITY {
            self.finish_page(writer)?;
        }
        let id = writer.end();
        push_length(&mut writer.buffer, text.len());
        writer.buffer.extend_from_slice(text.as_bytes());
        writer.unpublished = true;
        Ok(id)
    }

    /// Écrit un texte plus long qu'une page dans un bloc de pages entières.
    fn append_long(&self, writer: &mut StringWriter, text: &str, record: usize) -> Result<u64, StorageError> {
        if !writer.buffer.is_empty() {
            self.finish_page(writer)?;
        }
        let pages = (record + TRAILER).div_ceil(PAGE);
        let mut block = Vec::with_capacity(pages * PAGE);
        push_length(&mut block, text.len());
        block.extend_from_slice(text.as_bytes());
        block.resize(pages * PAGE - TRAILER, 0);
        let trailer = hex_crc(&block);
        block.extend_from_slice(&trailer);
        let id = writer.page * PAGE as u64;
        self.context.check_write()?;
        write_all_at(&self.file, &block, id)?;
        self.context.count_written(block.len() as u64);
        self.start_page(writer, writer.page + pages as u64);
        Ok(id)
    }

    /// Rend lisibles par tous les textes ajoutés jusqu'ici.
    pub fn publish(&self, writer: &mut StringWriter) {
        if !writer.unpublished {
            return;
        }
        let text = Self::tail_text(&self.context, &writer.buffer).expect("la page en cours est du texte");
        let mut tail = self.tail.write().unwrap_or_else(|e| e.into_inner());
        debug_assert_eq!(tail.page, writer.page);
        tail.text = text;
        writer.unpublished = false;
    }

    /// Écrit la page en cours dans le fichier et le synchronise : tout ce qui précède
    /// `end` est durable. Renvoie la fin du fichier et la somme de contrôle de sa
    /// dernière page, à consigner dans le manifeste.
    pub fn sync(&self, writer: &StringWriter) -> Result<(u64, u32), StorageError> {
        let start = writer.page * PAGE as u64;
        self.context.check_write()?;
        write_all_at(&self.file, &writer.buffer, start)?;
        // Un bloc long laisse le fichier à une frontière de page ; rien ne doit suivre.
        self.file.set_len(writer.end())?;
        if self.context.sync_files() {
            self.file.sync_all()?;
        }
        Ok((writer.end(), crc32(&writer.buffer)))
    }

    /// Octets du fichier logique de `from` à la fin, pages pleines et page en cours
    /// (pour le journal).
    pub fn read_tail(&self, writer: &StringWriter, from: u64) -> Result<Vec<u8>, StorageError> {
        let end = writer.end();
        debug_assert!(from <= end);
        let mut bytes = vec![0u8; (end - from) as usize];
        let start = writer.page * PAGE as u64;
        if from < start {
            let on_file = (start - from) as usize;
            read_exact_at(&self.file, &mut bytes[..on_file], from)?;
            bytes[on_file..].copy_from_slice(&writer.buffer);
        } else {
            bytes.copy_from_slice(&writer.buffer[(from - start) as usize..]);
        }
        Ok(bytes)
    }

    /// Rejeu du journal : rétablit les octets `bytes` à la position `position`. Ce qui
    /// précède la fin actuelle est déjà en place ; le reste prolonge le fichier.
    pub fn restore(&self, writer: &mut StringWriter, position: u64, bytes: &[u8]) -> Result<(), StorageError> {
        let end = writer.end();
        if position > end {
            return Err(Self::corrupted("journal : textes non contigus"));
        }
        let skip = (end - position) as usize;
        if skip >= bytes.len() {
            return Ok(());
        }
        let mut rest = &bytes[skip..];
        while !rest.is_empty() {
            let take = rest.len().min(PAGE - writer.buffer.len());
            writer.buffer.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if writer.buffer.len() == PAGE {
                write_all_at(&self.file, &writer.buffer, writer.page * PAGE as u64)?;
                writer.buffer.clear();
                writer.page += 1;
            }
        }
        let Some(text) = Self::tail_text(&self.context, &writer.buffer) else {
            return Err(Self::corrupted("journal : page de fin invalide"));
        };
        let mut tail = self.tail.write().unwrap_or_else(|e| e.into_inner());
        *tail = Tail { page: writer.page, text };
        self.tail_page.store(writer.page, Ordering::Release);
        writer.unpublished = false;
        Ok(())
    }

    // ----- lecture ---------------------------------------------------------------------

    /// Lit dans le fichier la page — ou le bloc long — qui commence à la page `page`.
    fn load(&self, page: u64) -> Result<TextPage, StorageError> {
        let start = page * PAGE as u64;
        // Le tampon vient de la réserve du cache et y retournera (voir `cache`) ; celui
        // d'un bloc long, agrandi, n'y retourne pas.
        let buffers = self.context.cache().buffers();
        let mut bytes = buffers.take_text();
        bytes.resize(PAGE, 0);
        read_exact_at(&self.file, &mut bytes, start).map_err(|e| match e.kind() {
            std::io::ErrorKind::UnexpectedEof => Self::corrupted(format!("page {page} absente")),
            _ => StorageError::Io(e),
        })?;
        // Un enregistrement qui déborde de la page ouvre un bloc long.
        let mut digits = 0;
        let mut length = 0usize;
        while digits < 8 {
            let byte = bytes[digits];
            if byte & 0xC0 != 0x40 {
                break;
            }
            length |= usize::from(byte & 0x1F) << (5 * digits);
            digits += 1;
            if byte & 0x20 == 0 {
                break;
            }
        }
        if digits + length > PAGE_CAPACITY {
            if length > MAX_TEXT_BYTES {
                return Err(Self::corrupted(format!("page {page} altérée (longueur)")));
            }
            let pages = (digits + length + TRAILER).div_ceil(PAGE);
            bytes.resize(pages * PAGE, 0);
            read_exact_at(&self.file, &mut bytes[PAGE..], start + PAGE as u64).map_err(|e| match e.kind() {
                std::io::ErrorKind::UnexpectedEof => Self::corrupted(format!("bloc long de la page {page} tronqué")),
                _ => StorageError::Io(e),
            })?;
        }
        self.context.count_read((bytes.len() / PAGE) as u64, bytes.len() as u64);
        let (body, trailer) = bytes.split_at(bytes.len() - TRAILER);
        if hex_crc(body) != trailer {
            return Err(Self::corrupted(format!("page {page} altérée (somme de contrôle)")));
        }
        match String::from_utf8(bytes) {
            Ok(text) => Ok(TextPage::pooled(text, buffers)),
            Err(_) => Err(Self::corrupted(format!("page {page} invalide"))),
        }
    }

    /// Copie publiable du contenu de la page de fin ; `None` si ce n'est pas du texte.
    fn tail_text(context: &DiskContext, content: &[u8]) -> Option<TextPage> {
        let buffers = context.cache().buffers();
        let mut bytes = buffers.take_text();
        bytes.extend_from_slice(content);
        String::from_utf8(bytes).ok().map(|text| TextPage::pooled(text, buffers))
    }

    /// Page complète `page`, prise dans le cache ou lue puis déposée dans le cache.
    fn page(&self, page: u64) -> Result<TextPage, StorageError> {
        if let Some(Block::Text(text)) = self.context.cache().get(CACHE_FILE, page) {
            return Ok(text);
        }
        let text = self.load(page)?;
        self.context.cache().insert(CACHE_FILE, page, Block::Text(text.clone()));
        Ok(text)
    }

    fn record(text: TextPage, offset: usize, id: u64) -> Result<SharedStr, StorageError> {
        match record_bounds(text.as_bytes(), offset) {
            Some((start, end)) if text.is_char_boundary(start) && text.is_char_boundary(end) => {
                Ok(SharedStr { page: text, start: start as u32, end: end as u32 })
            }
            _ => Err(Self::corrupted(format!("aucun texte à la position {id}"))),
        }
    }

    /// Texte de la chaîne publiée d'identifiant `id`.
    pub fn read(&self, id: u64) -> Result<SharedStr, StorageError> {
        let page = id / PAGE as u64;
        let offset = (id % PAGE as u64) as usize;
        if page >= self.tail_page.load(Ordering::Acquire) {
            let tail = self.tail.read().unwrap_or_else(|e| e.into_inner());
            if page == tail.page {
                return Self::record(tail.text.clone(), offset, id);
            }
            if page > tail.page {
                return Err(Self::corrupted(format!("identifiant de chaîne {id} non publié")));
            }
            // La page a été complétée entre-temps : elle est dans le fichier.
        }
        Self::record(self.page(page)?, offset, id)
    }

    /// Parcourt les chaînes publiées à partir de la position `from`, dans l'ordre du
    /// fichier — celui de leur création — : chacune est présentée avec son identifiant
    /// et son texte. Rend la position où un parcours ultérieur reprendra : la fin de ce
    /// qui est publié.
    ///
    /// `from` vaut zéro, ou ce qu'un parcours précédent a rendu. Les pages lues ne
    /// passent pas par le cache de blocs : un parcours de tout le fichier n'en chasse rien.
    pub fn scan_from(&self, from: u64, visit: &mut dyn FnMut(u64, &str)) -> Result<u64, StorageError> {
        let (tail_page, tail_text) = {
            let tail = self.tail.read().unwrap_or_else(|e| e.into_inner());
            (tail.page, tail.text.clone())
        };
        let end = tail_page * PAGE as u64 + tail_text.as_bytes().len() as u64;
        if from >= end {
            return Ok(end);
        }
        let mut page = from / PAGE as u64;
        let mut offset = (from % PAGE as u64) as usize;
        while page < tail_page {
            let text = match self.context.cache().get(CACHE_FILE, page) {
                Some(Block::Text(text)) => text,
                _ => self.load(page)?,
            };
            let bytes = text.as_bytes();
            if offset < bytes.len() {
                for_each_record(page * PAGE as u64 + offset as u64, &bytes[offset..], &mut *visit)?;
            }
            // Un bloc long occupe plusieurs pages entières.
            page += bytes.len().div_ceil(PAGE).max(1) as u64;
            offset = 0;
        }
        let bytes = tail_text.as_bytes();
        if page == tail_page && offset < bytes.len() {
            for_each_record(page * PAGE as u64 + offset as u64, &bytes[offset..], &mut *visit)?;
        }
        Ok(end)
    }

    /// Comme [`StringFile::read`], mais une lecture qui échoue arme le verrou de
    /// défaillance et rend un texte vide.
    pub fn read_or_fail(&self, id: u64) -> SharedStr {
        self.read(id).unwrap_or_else(|error| {
            self.context.fail(&error);
            SharedStr::empty()
        })
    }

    /// Vrai si la chaîne `id` a pour texte `text`. L'écrivain voit aussi ce qu'il n'a
    /// pas encore publié.
    pub fn equals(&self, writer: &StringWriter, id: u64, text: &str) -> Result<bool, StorageError> {
        let page = id / PAGE as u64;
        let offset = (id % PAGE as u64) as usize;
        if page == writer.page {
            return match record_bounds(&writer.buffer, offset) {
                Some((start, end)) => Ok(&writer.buffer[start..end] == text.as_bytes()),
                None => Err(Self::corrupted(format!("aucun texte à la position {id}"))),
            };
        }
        if page > writer.page {
            return Err(Self::corrupted(format!("identifiant de chaîne {id} inconnu")));
        }
        Ok(&*Self::record(self.page(page)?, offset, id)? == text)
    }

    /// Taille du fichier, en octets.
    pub fn file_bytes(&self) -> u64 {
        self.file.metadata().map(|m| m.len()).unwrap_or(0)
    }

    pub fn context(&self) -> &Arc<DiskContext> {
        &self.context
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::run::tests::{TempDir, test_context};

    #[test]
    fn lengths_round_trip() {
        for length in [0usize, 1, 31, 32, 33, 1023, 1024, 16_375, 16_376, 1 << 20, MAX_TEXT_BYTES] {
            let mut buffer = Vec::new();
            push_length(&mut buffer, length);
            assert_eq!(buffer.len(), length_digits(length));
            assert!(buffer.iter().all(|b| (0x40..=0x7F).contains(b)));
            // Les bornes ne sont rendues que si le texte tient dans la zone.
            buffer.resize(buffer.len() + length.min(100), b'x');
            let bounds = record_bounds(&buffer, 0);
            if length <= 100 {
                assert_eq!(bounds, Some((length_digits(length), length_digits(length) + length)));
            } else {
                assert_eq!(bounds, None);
            }
        }
        assert_eq!(record_bounds(&[0, 0, 0], 0), None, "le remplissage n'est pas un enregistrement");
        assert_eq!(record_bounds(b"\x42ab", 3), None);
    }

    #[test]
    fn strings_are_read_back_by_position() {
        let directory = TempDir::new("textes");
        let context = test_context(&directory, 1024, 1 << 20);
        let (strings, mut writer) = StringFile::create(&context).unwrap();
        let texts: Vec<String> = (0..3000).map(|i| format!("http://example.org/ressource/{i}/été-{}", "x".repeat(i % 40))).collect();
        let mut ids = Vec::new();
        for text in &texts {
            ids.push(strings.append(&mut writer, text).unwrap());
        }
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "identifiants croissants");
        assert!(writer.page > 5, "plusieurs pages");
        // L'écrivain voit tout ; les lecteurs, ce qui est publié.
        for (id, text) in ids.iter().zip(&texts) {
            assert!(strings.equals(&writer, *id, text).unwrap());
            assert!(!strings.equals(&writer, *id, "autre").unwrap());
        }
        let last = *ids.last().unwrap();
        assert!(strings.read(last).is_err(), "la page en cours n'est pas publiée");
        assert_eq!(&*strings.read(ids[0]).unwrap(), texts[0], "les pages pleines sont lisibles");
        strings.publish(&mut writer);
        for (id, text) in ids.iter().zip(&texts) {
            assert_eq!(&*strings.read(*id).unwrap(), text.as_str());
        }
        // Le texte vide et les textes d'un octet.
        let empty = strings.append(&mut writer, "").unwrap();
        let one = strings.append(&mut writer, "é").unwrap();
        strings.publish(&mut writer);
        assert_eq!((&*strings.read(empty).unwrap(), &*strings.read(one).unwrap()), ("", "é"));
        assert!(context.health().is_ok());
        assert_eq!(&*strings.read_or_fail(one), "é");
        assert_eq!(&*strings.read_or_fail(writer.end() + 5), "");
        assert!(context.health().is_err());
    }

    #[test]
    fn pages_never_split_a_text() {
        let directory = TempDir::new("textes-pages");
        let context = test_context(&directory, 1024, 0);
        let (strings, mut writer) = StringFile::create(&context).unwrap();
        // Des textes de 5 000 octets : trois par page, le quatrième ouvre la suivante.
        let texts: Vec<String> = (0..10u8).map(|i| char::from(b'a' + i).to_string().repeat(5000)).collect();
        let ids: Vec<u64> = texts.iter().map(|t| strings.append(&mut writer, t).unwrap()).collect();
        assert_eq!(ids[3], PAGE as u64);
        assert_eq!(ids[6], 2 * PAGE as u64);
        strings.publish(&mut writer);
        for (id, text) in ids.iter().zip(&texts) {
            assert_eq!(&*strings.read(*id).unwrap(), text.as_str());
        }
        // Le fichier contient les pages pleines, valides en UTF-8, closes par leur somme.
        let bytes = std::fs::read(directory.0.join(FILE_NAME)).unwrap();
        assert_eq!(bytes.len(), 3 * PAGE);
        let page = std::str::from_utf8(&bytes[..PAGE]).unwrap();
        assert_eq!(&page[PAGE - 8..], std::str::from_utf8(&hex_crc(&bytes[..PAGE - 8])).unwrap());
        assert!(page[3 * 5003..PAGE - 8].bytes().all(|b| b == 0), "remplissage nul");
    }

    #[test]
    fn published_strings_are_scanned_in_order_from_a_mark() {
        let directory = TempDir::new("textes-parcourus");
        let context = test_context(&directory, 1024, 1 << 20);
        let (strings, mut writer) = StringFile::create(&context).unwrap();
        let scan = |from: u64| -> (Vec<(u64, String)>, u64) {
            let mut seen = Vec::new();
            let mark = strings.scan_from(from, &mut |id, text| seen.push((id, text.to_owned()))).unwrap();
            (seen, mark)
        };
        assert_eq!(scan(0), (Vec::new(), 0), "fichier vide");
        // Des textes courts sur plusieurs pages, des blocs longs, le texte vide.
        let mut written: Vec<(u64, String)> = Vec::new();
        let append = |writer: &mut StringWriter, written: &mut Vec<(u64, String)>, text: String| {
            let id = strings.append(writer, &text).unwrap();
            written.push((id, text));
        };
        for i in 0..2500 {
            append(&mut writer, &mut written, format!("http://example.org/r/{i}/é{}", "x".repeat(i % 37)));
            if i % 900 == 450 {
                append(&mut writer, &mut written, "é€".repeat(9_000 + i));
                append(&mut writer, &mut written, String::new());
            }
        }
        // Ce qui n'est pas publié n'est pas présenté : seules les pages pleines le sont.
        let (before, _) = scan(0);
        assert!(!before.is_empty() && before.len() < written.len());
        assert_eq!(before[..], written[..before.len()]);
        strings.publish(&mut writer);
        let (all, mark) = scan(0);
        assert_eq!(all, written);
        assert_eq!(mark, writer.end());
        // Depuis la marque : rien, puis ce qui est entré depuis — la page de fin d'alors
        // complétée, les suivantes, un bloc long.
        assert_eq!(scan(mark), (Vec::new(), mark));
        let known = written.len();
        for i in 0..1200 {
            append(&mut writer, &mut written, format!("suite-{i}"));
        }
        append(&mut writer, &mut written, "z".repeat(3 * PAGE));
        append(&mut writer, &mut written, "fin".to_owned());
        strings.publish(&mut writer);
        let (fresh, next) = scan(mark);
        assert_eq!(fresh[..], written[known..]);
        assert_eq!(next, writer.end());
        // Chaque identifiant présenté se relit.
        for (id, text) in fresh.iter().step_by(97) {
            assert_eq!(&*strings.read(*id).unwrap(), text.as_str());
        }
        assert!(context.health().is_ok());
    }

    #[test]
    fn long_texts_take_whole_pages() {
        let directory = TempDir::new("textes-longs");
        let context = test_context(&directory, 1024, 1 << 20);
        let (strings, mut writer) = StringFile::create(&context).unwrap();
        let small = strings.append(&mut writer, "petit").unwrap();
        // Juste sous la limite d'une page, juste au-dessus, et très long, avec des
        // caractères de plusieurs octets à cheval sur les frontières de page.
        let fits = "f".repeat(PAGE_CAPACITY - 3);
        let over = "o".repeat(PAGE_CAPACITY - 2);
        let huge = "é€".repeat(40_000);
        let fits_id = strings.append(&mut writer, &fits).unwrap();
        let over_id = strings.append(&mut writer, &over).unwrap();
        let huge_id = strings.append(&mut writer, &huge).unwrap();
        let after = strings.append(&mut writer, "après").unwrap();
        assert_eq!((small, fits_id, over_id), (0, PAGE as u64, 2 * PAGE as u64));
        assert_eq!(huge_id, 4 * PAGE as u64, "le bloc long de deux pages est suivi d'une page neuve");
        assert_eq!(after % PAGE as u64, 0);
        strings.publish(&mut writer);
        assert_eq!(&*strings.read(small).unwrap(), "petit");
        assert_eq!(&*strings.read(fits_id).unwrap(), fits.as_str());
        assert_eq!(&*strings.read(over_id).unwrap(), over.as_str());
        assert_eq!(&*strings.read(huge_id).unwrap(), huge.as_str());
        assert_eq!(&*strings.read(after).unwrap(), "après");
        assert!(strings.equals(&writer, huge_id, &huge).unwrap());
        assert!(strings.append(&mut writer, &"x".repeat(MAX_TEXT_BYTES + 1)).is_err());
    }

    #[test]
    fn durable_end_and_journal_replay() {
        let directory = TempDir::new("textes-reprise");
        let context = test_context(&directory, 1024, 1 << 20);
        let texts: Vec<String> = (0..1500).map(|i| format!("texte numéro {i} {}", "y".repeat(i % 70))).collect();
        let (strings, mut writer) = StringFile::create(&context).unwrap();
        let mut ids: Vec<u64> = texts[..500].iter().map(|t| strings.append(&mut writer, t).unwrap()).collect();
        // Validation par le manifeste : fin durable et somme de la dernière page.
        let (end, crc) = strings.sync(&writer).unwrap();
        assert_eq!(end, writer.end());
        // Deux transactions journalisées, dont une avec un texte long, puis une
        // écriture jamais validée.
        ids.extend(texts[500..900].iter().map(|t| strings.append(&mut writer, t).unwrap()));
        let first = strings.read_tail(&writer, end).unwrap();
        let middle = writer.end();
        let long = "L".repeat(50_000);
        let long_id = strings.append(&mut writer, &long).unwrap();
        ids.extend(texts[900..].iter().map(|t| strings.append(&mut writer, t).unwrap()));
        let second = strings.read_tail(&writer, middle).unwrap();
        let committed_end = writer.end();
        strings.append(&mut writer, "jamais validé").unwrap();
        strings.sync(&writer).unwrap();
        drop((strings, writer));

        // Les octets journalisés redonnent les chaînes créées, avec leurs identifiants.
        let mut seen: Vec<(u64, String)> = Vec::new();
        for_each_record(end, &first, |id, text| seen.push((id, text.to_owned()))).unwrap();
        for_each_record(middle, &second, |id, text| seen.push((id, text.to_owned()))).unwrap();
        let mut expected: Vec<(u64, String)> = ids[500..].iter().copied().zip(texts[500..].iter().cloned()).collect();
        expected.push((long_id, long.clone()));
        expected.sort();
        assert_eq!(seen, expected);
        assert!(for_each_record(end, &first[..first.len() - 3], |_, _| ()).is_err(), "zone tronquée");

        // Réouverture : retour à la fin durable, puis rejeu.
        let context = test_context(&directory, 1024, 1 << 20);
        let (strings, mut writer) = StringFile::open(&context, end, crc).unwrap();
        assert_eq!(writer.end(), end);
        for (id, text) in ids[..500].iter().zip(&texts) {
            assert_eq!(&*strings.read(*id).unwrap(), text.as_str());
        }
        assert!(strings.read(ids[500]).is_err());
        strings.restore(&mut writer, end, &first).unwrap();
        // Rejouer deux fois le même enregistrement est sans effet.
        strings.restore(&mut writer, end, &first).unwrap();
        strings.restore(&mut writer, middle, &second).unwrap();
        assert_eq!(writer.end(), committed_end);
        for (id, text) in ids.iter().zip(&texts) {
            assert_eq!(&*strings.read(*id).unwrap(), text.as_str());
        }
        assert_eq!(&*strings.read(long_id).unwrap(), long.as_str());
        assert!(strings.restore(&mut writer, committed_end + 1, b"x").is_err(), "textes non contigus");
        // La suite s'écrit normalement, au même endroit que la première fois.
        let next = strings.append(&mut writer, "suite").unwrap();
        assert_eq!(next, committed_end);
        strings.publish(&mut writer);
        assert_eq!(&*strings.read(next).unwrap(), "suite");

        // Somme de contrôle de la dernière page fausse, fichier trop court.
        drop((strings, writer));
        assert!(StringFile::open(&context, end, crc ^ 1).is_err());
        assert!(StringFile::open(&context, end + (1 << 30), crc).is_err());
    }

    #[test]
    fn damaged_pages_are_reported() {
        let directory = TempDir::new("textes-alteres");
        let context = test_context(&directory, 1024, 0);
        let (strings, mut writer) = StringFile::create(&context).unwrap();
        let texts: Vec<String> = (0..2000).map(|i| format!("valeur {i}")).collect();
        let ids: Vec<u64> = texts.iter().map(|t| strings.append(&mut writer, t).unwrap()).collect();
        strings.publish(&mut writer);
        let path = directory.0.join(FILE_NAME);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[100] ^= 0x01;
        std::fs::write(&path, &bytes).unwrap();
        let error = strings.read(ids[0]).unwrap_err().to_string();
        assert!(error.contains("page 0 altérée"), "{error}");
        // Les autres pages restent lisibles.
        let later = ids.iter().position(|id| *id >= PAGE as u64).unwrap();
        assert_eq!(&*strings.read(ids[later]).unwrap(), texts[later].as_str());
        // Un identifiant qui ne désigne pas un enregistrement.
        assert!(strings.read(ids[later] + 3).is_err() || !strings.read(ids[later] + 3).unwrap().is_empty());
    }

    #[test]
    fn readers_follow_a_concurrent_writer() {
        let directory = TempDir::new("textes-concurrents");
        let context = test_context(&directory, 1024, 1 << 18);
        let (strings, mut writer) = StringFile::create(&context).unwrap();
        let strings = Arc::new(strings);
        let published = Arc::new(std::sync::Mutex::new(Vec::<(u64, String)>::new()));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        std::thread::scope(|scope| {
            for _ in 0..3 {
                let (strings, published, done) = (Arc::clone(&strings), Arc::clone(&published), Arc::clone(&done));
                scope.spawn(move || {
                    let mut checked = 0;
                    while !done.load(Ordering::Acquire) || checked < published.lock().unwrap().len() {
                        let batch: Vec<(u64, String)> = published.lock().unwrap()[checked..].to_vec();
                        for (id, text) in &batch {
                            assert_eq!(&*strings.read(*id).unwrap(), text.as_str());
                        }
                        checked += batch.len();
                    }
                });
            }
            for round in 0..300 {
                let mut created = Vec::new();
                for i in 0..40 {
                    let text = format!("tour {round} texte {i} {}", "z".repeat((round * 7 + i) % 200));
                    created.push((strings.append(&mut writer, &text).unwrap(), text));
                }
                strings.publish(&mut writer);
                published.lock().unwrap().extend(created);
            }
            done.store(true, Ordering::Release);
        });
        assert!(context.health().is_ok());
    }
}
