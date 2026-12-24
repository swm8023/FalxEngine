use crate::foundation::hash::FixedHasher;
use core::hash::{BuildHasher, Hash};

/// N words of 64 bits, K probes per item. A hit can be a false positive.
#[derive(Clone, Copy, Debug)]
pub struct BloomFilter<const N: usize, const K: usize = 2> {
    bits: [u64; N],
}

impl<const N: usize, const K: usize> Default for BloomFilter<N, K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize, const K: usize> BloomFilter<N, K> {
    pub const fn new() -> Self {
        assert!(N > 0, "size must be at least 1");
        assert!(K > 0, "BloomFilter needs at least one probe");
        Self { bits: [0; N] }
    }

    fn positions(item: &impl Hash) -> impl Iterator<Item = (usize, u64)> {
        let hash = FixedHasher.hash_one(item);
        let (start, step) = (hash as u32 as u64, hash >> 32);
        (0..K).map(move |i| {
            let bit = start.wrapping_add((i as u64).wrapping_mul(step)) % (N as u64 * 64);
            ((bit / 64) as usize, 1 << (bit % 64))
        })
    }

    pub fn contains(&self, item: &impl Hash) -> bool {
        Self::positions(item).all(|(word, mask)| self.bits[word] & mask != 0)
    }

    pub fn insert(&mut self, item: &impl Hash) {
        self.check_insert(item);
    }

    /// Returns whether all bits were set before inserting this item.
    pub fn check_insert(&mut self, item: &impl Hash) -> bool {
        let mut seen = true;
        for (word, mask) in Self::positions(item) {
            seen &= self.bits[word] & mask != 0;
            self.bits[word] |= mask;
        }
        seen
    }
}
