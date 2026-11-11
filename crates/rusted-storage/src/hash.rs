//! Fonctions de hachage rapides, non cryptographiques.
//!
//! Les tables du moteur sont indexées par des identifiants de 64 bits ou par des
//! chaînes ; le `SipHash` de la bibliothèque standard y coûterait une part sensible du
//! temps de chargement et de jointure.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

const K: u64 = 0x9E37_79B9_7F4A_7C15;

/// Mélange final (avalanche) : tous les bits d'entrée influencent tous les bits de sortie.
#[inline]
pub fn mix(mut h: u64) -> u64 {
    h ^= h >> 32;
    h = h.wrapping_mul(0xD6E8_FEB8_6659_FD93);
    h ^= h >> 32;
    h = h.wrapping_mul(0xD6E8_FEB8_6659_FD93);
    h ^ (h >> 32)
}

/// Hache une suite d'octets par mots de 64 bits.
#[inline]
pub fn hash_bytes(bytes: &[u8], seed: u64) -> u64 {
    let mut h = seed ^ (bytes.len() as u64).wrapping_mul(K);
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let word = u64::from_le_bytes(chunk.try_into().expect("bloc de 8 octets"));
        h = (h.rotate_left(27) ^ word).wrapping_mul(K);
    }
    let rest = chunks.remainder();
    if !rest.is_empty() {
        let mut buffer = [0u8; 8];
        buffer[..rest.len()].copy_from_slice(rest);
        h = (h.rotate_left(27) ^ u64::from_le_bytes(buffer)).wrapping_mul(K);
    }
    mix(h)
}

/// `Hasher` rapide pour les clés entières et les petits tableaux d'identifiants.
#[derive(Default, Clone, Copy)]
pub struct FastHasher {
    hash: u64,
}

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        mix(self.hash)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            self.write_u64(u64::from_le_bytes(chunk.try_into().expect("bloc de 8 octets")));
        }
        let rest = chunks.remainder();
        if !rest.is_empty() {
            let mut buffer = [0u8; 8];
            buffer[..rest.len()].copy_from_slice(rest);
            self.write_u64(u64::from_le_bytes(buffer) ^ ((rest.len() as u64) << 56));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.write_u64(u64::from(i));
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.write_u64(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.hash = (self.hash.rotate_left(27) ^ i).wrapping_mul(K);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64);
    }
}

/// Fabrique de [`FastHasher`].
pub type FastBuildHasher = BuildHasherDefault<FastHasher>;
/// `HashMap` utilisant [`FastHasher`].
pub type FastMap<K, V> = HashMap<K, V, FastBuildHasher>;
/// `HashSet` utilisant [`FastHasher`].
pub type FastSet<K> = HashSet<K, FastBuildHasher>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::Hash;

    #[test]
    fn distinguishes_close_inputs() {
        let mut seen = FastSet::default();
        for i in 1..10_000u64 {
            assert!(seen.insert(mix(i)));
            assert!(seen.insert(mix(i << 40)));
        }
        assert_ne!(hash_bytes(b"abc", 0), hash_bytes(b"abd", 0));
        assert_ne!(hash_bytes(b"abc", 0), hash_bytes(b"abc\0", 0));
        assert_ne!(hash_bytes(b"12345678", 1), hash_bytes(b"12345678", 2));
        assert_eq!(hash_bytes(b"123456789", 7), hash_bytes(b"123456789", 7));
    }

    #[test]
    fn high_bits_spread_to_low_bits() {
        // Des identifiants ne différant que par leurs bits de poids fort doivent se
        // répartir dans des compartiments différents.
        let mut low_bits = FastSet::default();
        for kind in 0..16u64 {
            let mut hasher = FastHasher::default();
            ((kind << 60) | 42).hash(&mut hasher);
            low_bits.insert(hasher.finish() & 0xFFF);
        }
        assert!(low_bits.len() >= 15);
    }
}
