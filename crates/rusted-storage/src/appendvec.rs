//! Vecteurs « ajout seul » lisibles sans verrou.
//!
//! Les lecteurs (requêtes) décodent les identifiants pendant que l'unique écrivain en
//! crée de nouveaux. Ces structures ne déplacent jamais un élément publié : elles sont
//! faites de compartiments de taille géométrique alloués à la demande, et leur longueur
//! n'est publiée qu'après l'écriture complète de l'élément. Tout le code est sûr : les
//! cases sont des `AtomicU64` ou des `OnceLock`.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const BASE_BITS: u32 = 10;
const BUCKETS: usize = 48;

/// Compartiment et position d'un index.
#[inline]
fn locate(index: usize) -> (usize, usize) {
    let shifted = index + (1 << BASE_BITS);
    let bucket = (usize::BITS - 1 - shifted.leading_zeros() - BASE_BITS) as usize;
    (bucket, shifted - (1 << (bucket as u32 + BASE_BITS)))
}

#[inline]
fn bucket_len(bucket: usize) -> usize {
    1 << (bucket as u32 + BASE_BITS)
}

/// Vecteur ajout-seul de `u64`.
///
/// Un seul fil d'exécution à la fois doit appeler [`AppendVec::push`] (l'écrivain du
/// dictionnaire, protégé par son verrou) ; les lectures sont libres.
pub struct AppendVec {
    buckets: [OnceLock<Box<[AtomicU64]>>; BUCKETS],
    len: AtomicUsize,
}

impl Default for AppendVec {
    fn default() -> Self {
        Self::new()
    }
}

impl AppendVec {
    pub fn new() -> Self {
        Self { buckets: [const { OnceLock::new() }; BUCKETS], len: AtomicUsize::new(0) }
    }

    /// Nombre d'éléments publiés.
    #[inline]
    pub fn len(&self) -> usize {
        self.len.load(Ordering::Acquire)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Élément d'index `index`, s'il est publié.
    #[inline]
    pub fn get(&self, index: usize) -> Option<u64> {
        if index >= self.len() {
            return None;
        }
        let (bucket, position) = locate(index);
        Some(self.buckets[bucket].get()?[position].load(Ordering::Relaxed))
    }

    fn slot(&self, index: usize) -> &AtomicU64 {
        let (bucket, position) = locate(index);
        let cells = self.buckets[bucket]
            .get_or_init(|| (0..bucket_len(bucket)).map(|_| AtomicU64::new(0)).collect());
        &cells[position]
    }

    /// Ajoute un élément et renvoie son index.
    pub fn push(&self, value: u64) -> usize {
        let index = self.len.load(Ordering::Relaxed);
        self.slot(index).store(value, Ordering::Relaxed);
        self.len.store(index + 1, Ordering::Release);
        index
    }

    /// Ajoute plusieurs éléments consécutifs, publiés ensemble ; renvoie l'index du premier.
    pub fn push_all(&self, values: &[u64]) -> usize {
        let index = self.len.load(Ordering::Relaxed);
        for (i, value) in values.iter().enumerate() {
            self.slot(index + i).store(*value, Ordering::Relaxed);
        }
        self.len.store(index + values.len(), Ordering::Release);
        index
    }
}

/// Vecteur ajout-seul de blocs de texte immuables.
pub struct ChunkVec {
    buckets: [OnceLock<Box<[OnceLock<Box<str>>]>>; BUCKETS],
    len: AtomicUsize,
}

impl Default for ChunkVec {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkVec {
    pub fn new() -> Self {
        Self { buckets: [const { OnceLock::new() }; BUCKETS], len: AtomicUsize::new(0) }
    }

    /// Nombre de blocs publiés.
    #[inline]
    pub fn len(&self) -> usize {
        self.len.load(Ordering::Acquire)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Bloc d'index `index`, s'il est publié.
    #[inline]
    pub fn get(&self, index: usize) -> Option<&str> {
        let (bucket, position) = locate(index);
        self.buckets[bucket].get()?[position].get().map(|chunk| &**chunk)
    }

    /// Publie un bloc et renvoie son index.
    pub fn push(&self, chunk: Box<str>) -> usize {
        let index = self.len.load(Ordering::Relaxed);
        let (bucket, position) = locate(index);
        let cells = self.buckets[bucket]
            .get_or_init(|| (0..bucket_len(bucket)).map(|_| OnceLock::new()).collect());
        let stored = cells[position].set(chunk).is_ok();
        debug_assert!(stored, "bloc publié deux fois");
        self.len.store(index + 1, Ordering::Release);
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn locate_is_a_bijection() {
        let mut expected = (0usize, 0usize);
        for index in 0..100_000 {
            assert_eq!(locate(index), expected, "index {index}");
            expected.1 += 1;
            if expected.1 == bucket_len(expected.0) {
                expected = (expected.0 + 1, 0);
            }
        }
    }

    #[test]
    fn push_and_get() {
        let v = AppendVec::new();
        assert!(v.is_empty() && v.get(0).is_none());
        for i in 0..5000u64 {
            assert_eq!(v.push(i * 3), i as usize);
        }
        assert_eq!(v.push_all(&[7, 8, 9]), 5000);
        assert_eq!(v.len(), 5003);
        assert_eq!(v.get(4999), Some(4999 * 3));
        assert_eq!(v.get(5002), Some(9));
        assert_eq!(v.get(5003), None);
    }

    #[test]
    fn chunks() {
        let v = ChunkVec::new();
        assert!(v.get(0).is_none());
        for i in 0..3000 {
            assert_eq!(v.push(format!("bloc {i}").into_boxed_str()), i);
        }
        assert_eq!(v.get(0), Some("bloc 0"));
        assert_eq!(v.get(2999), Some("bloc 2999"));
        assert_eq!(v.get(3000), None);
    }

    #[test]
    fn concurrent_readers_see_only_published_values() {
        let v = Arc::new(AppendVec::new());
        let reader = {
            let v = Arc::clone(&v);
            std::thread::spawn(move || {
                let mut checked = 0usize;
                while checked < 200_000 {
                    let len = v.len();
                    for i in checked..len {
                        assert_eq!(v.get(i), Some(i as u64 + 1));
                    }
                    checked = len;
                }
            })
        };
        for i in 0..200_000u64 {
            v.push(i + 1);
        }
        reader.join().unwrap();
    }
}
