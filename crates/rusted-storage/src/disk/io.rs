//! Lectures et écritures positionnées.
//!
//! Le mode disque lit ses fichiers par blocs, depuis plusieurs fils d'exécution, sans
//! déplacer de curseur partagé. Sous Unix, la bibliothèque standard offre `pread` et
//! `pwrite` ; ailleurs, un verrou global encadre le déplacement du curseur (repli non
//! essayé, voir le document D3, § D3.9).

use std::fs::File;
use std::io;

/// Lit exactement `buffer.len()` octets à partir de `offset`.
#[cfg(unix)]
pub fn read_exact_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buffer, offset)
}

/// Écrit tout `buffer` à partir de `offset`.
#[cfg(unix)]
pub fn write_all_at(file: &File, buffer: &[u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, buffer, offset)
}

#[cfg(not(unix))]
static POSITION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Lit exactement `buffer.len()` octets à partir de `offset`.
#[cfg(not(unix))]
pub fn read_exact_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let _guard = POSITION_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut file = file;
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(buffer)
}

/// Écrit tout `buffer` à partir de `offset`.
#[cfg(not(unix))]
pub fn write_all_at(file: &File, buffer: &[u8], offset: u64) -> io::Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    let _guard = POSITION_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut file = file;
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(buffer)
}

/// Synchronise un répertoire : rend durable la création, le renommage ou la
/// suppression d'un de ses fichiers.
pub fn sync_directory(directory: &std::path::Path) -> io::Result<()> {
    File::open(directory)?.sync_all()
}
