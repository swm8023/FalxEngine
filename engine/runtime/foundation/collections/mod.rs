//! Hash tables use a fixed seed for trusted engine data.

macro_rules! impl_hash_collection {
    ($name:ident<$($param:ident),+>) => {
        impl<$($param),+> $name<$($param),+> {
            pub const fn new() -> Self {
                Self::with_hasher($crate::foundation::hash::FixedHasher)
            }

            pub fn with_capacity(capacity: usize) -> Self {
                Self::with_capacity_and_hasher(capacity, $crate::foundation::hash::FixedHasher)
            }
        }

        impl<$($param,)+ S> $name<$($param,)+ S> {
            pub const fn with_hasher(hasher: S) -> Self {
                Self(hashbrown::$name::with_hasher(hasher))
            }

            pub fn with_capacity_and_hasher(capacity: usize, hasher: S) -> Self {
                Self(hashbrown::$name::with_capacity_and_hasher(capacity, hasher))
            }

            pub fn into_inner(self) -> hashbrown::$name<$($param,)+ S> {
                self.0
            }
        }

        impl<$($param,)+ S: Default> Default for $name<$($param,)+ S> {
            fn default() -> Self {
                Self::with_hasher(S::default())
            }
        }

        impl<$($param: Clone,)+ S: Clone> Clone for $name<$($param,)+ S> {
            fn clone(&self) -> Self {
                Self(self.0.clone())
            }

            fn clone_from(&mut self, source: &Self) {
                self.0.clone_from(&source.0);
            }
        }

        impl<$($param: core::fmt::Debug,)+ S> core::fmt::Debug for $name<$($param,)+ S> {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                self.0.fmt(f)
            }
        }

        impl<$($param,)+ S> PartialEq for $name<$($param,)+ S>
        where
            hashbrown::$name<$($param,)+ S>: PartialEq,
        {
            fn eq(&self, other: &Self) -> bool {
                self.0 == other.0
            }
        }

        impl<$($param,)+ S> Eq for $name<$($param,)+ S> where hashbrown::$name<$($param,)+ S>: Eq {}

        impl<$($param,)+ S, X> FromIterator<X> for $name<$($param,)+ S>
        where
            hashbrown::$name<$($param,)+ S>: FromIterator<X>,
        {
            fn from_iter<I: IntoIterator<Item = X>>(iter: I) -> Self {
                Self(iter.into_iter().collect())
            }
        }

        impl<$($param,)+ S, X> Extend<X> for $name<$($param,)+ S>
        where
            hashbrown::$name<$($param,)+ S>: Extend<X>,
        {
            fn extend<I: IntoIterator<Item = X>>(&mut self, iter: I) {
                self.0.extend(iter);
            }
        }
    };
}

pub mod aligned_vec;
mod bloom_filter;
pub mod hash_map;
pub mod hash_set;
mod type_map;

pub use aligned_vec::AlignedVec;
pub use bloom_filter::BloomFilter;
pub use hash_map::HashMap;
pub use hash_set::HashSet;
pub use hashbrown::{Equivalent, HashTable, hash_table};
pub use type_map::*;
