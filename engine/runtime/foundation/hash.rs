//! Fixed-seed and precomputed hashing for engine data.

use core::{
    fmt::Debug,
    hash::{BuildHasher, BuildHasherDefault, Hash, Hasher},
    marker::PhantomData,
};
use derive_more::Deref;

pub use foldhash::fast::{FixedState, FoldHasher as DefaultHasher, RandomState};

/// Fixed seed for trusted engine data.
#[derive(Copy, Clone, Default, Debug)]
pub struct FixedHasher;

impl BuildHasher for FixedHasher {
    type Hasher = DefaultHasher<'static>;

    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        const STATE: FixedState = FixedState::with_seed(0x95ee_04c4_0326_b278);
        STATE.build_hasher()
    }
}

pub fn fixed_hash_one(x: impl Hash) -> u64 {
    FixedHasher.hash_one(x)
}

/// A cached key. Each default instance of H must use the same seed.
#[derive(Deref)]
pub struct Hashed<V, H = FixedHasher> {
    hash: u64,
    #[deref]
    value: V,
    marker: PhantomData<H>,
}

impl<V: Hash, H: BuildHasher + Default> Hashed<V, H> {
    pub fn new(value: V) -> Self {
        Self {
            hash: H::default().hash_one(&value),
            value,
            marker: PhantomData,
        }
    }

    /// Mutates the current value and re-computes the hash.
    pub fn mutate(&mut self, func: impl FnOnce(&mut V)) {
        func(&mut self.value);
        self.hash = H::default().hash_one(&self.value);
    }

    #[inline]
    pub fn hash(&self) -> u64 {
        self.hash
    }
}

impl<V, H> Hash for Hashed<V, H> {
    #[inline]
    fn hash<R: Hasher>(&self, state: &mut R) {
        state.write_u64(self.hash);
    }
}

impl<V: Hash, H: BuildHasher + Default> From<V> for Hashed<V, H> {
    fn from(value: V) -> Self {
        Self::new(value)
    }
}

// PreHashMap::entry_ref only needs to own the key on a miss.
impl<V: Clone, H> From<&Hashed<V, H>> for Hashed<V, H> {
    fn from(key: &Self) -> Self {
        key.clone()
    }
}

impl<V: PartialEq, H> PartialEq for Hashed<V, H> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash && self.value.eq(&other.value)
    }
}

impl<V: Debug, H> Debug for Hashed<V, H> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Hashed")
            .field("hash", &self.hash)
            .field("value", &self.value)
            .finish()
    }
}

impl<V: Clone, H> Clone for Hashed<V, H> {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            ..*self
        }
    }
}

impl<V: Copy, H> Copy for Hashed<V, H> {}

impl<V: Eq, H> Eq for Hashed<V, H> {}

/// Accepts only the cached u64 written by [`Hashed`].
pub type PassHash = BuildHasherDefault<PassHasher>;
pub type PassHasher = U64Hasher<false>;

/// Type IDs can also arrive as bytes.
pub type NoOpHash = BuildHasherDefault<NoOpHasher>;
#[doc(hidden)]
pub type NoOpHasher = U64Hasher<true>;

// Keep both builders usable as values, e.g. HashMap::with_hasher(PassHash).
#[allow(non_upper_case_globals)]
pub const PassHash: PassHash = PassHash::new();
#[allow(non_upper_case_globals)]
pub const NoOpHash: NoOpHash = NoOpHash::new();

#[doc(hidden)]
#[derive(Default, Debug)]
pub struct U64Hasher<const ALLOW_BYTES: bool>(u64);

impl<const ALLOW_BYTES: bool> Hasher for U64Hasher<ALLOW_BYTES> {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        assert!(ALLOW_BYTES, "can only hash u64 using PassHasher");
        self.0 = bytes.iter().fold(self.0, |hash, b| {
            hash.rotate_left(8).wrapping_add(*b as u64)
        });
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = i;
    }
}
