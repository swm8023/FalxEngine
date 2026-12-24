use crate::foundation::hash::FixedHasher;
use core::{hash::Hash, ops::Index};
use derive_more::{Deref, DerefMut, From, Into, IntoIterator};
use hashbrown::hash_map as hb;

pub use crate::foundation::hash::{DefaultHasher, RandomState};
pub use hb::{
    Drain, EntryRef, ExtractIf, IntoIter, IntoKeys, IntoValues, Iter, IterMut, Keys, OccupiedEntry,
    OccupiedError, RawEntryBuilder, RawEntryBuilderMut, RawEntryMut, RawOccupiedEntryMut,
    VacantEntry, Values, ValuesMut,
};

pub type Entry<'a, K, V, S = FixedHasher> = hb::Entry<'a, K, V, S>;

#[derive(Deref, DerefMut, From, Into, IntoIterator)]
#[into_iterator(owned, ref, ref_mut)]
#[repr(transparent)]
pub struct HashMap<K, V, S = FixedHasher>(hb::HashMap<K, V, S>);

impl_hash_collection!(HashMap<K, V>);

impl<K, V, S> HashMap<K, V, S> {
    pub fn into_keys(self) -> IntoKeys<K, V> {
        self.0.into_keys()
    }

    pub fn into_values(self) -> IntoValues<K, V> {
        self.0.into_values()
    }
}

impl<K: Eq + Hash, V, const N: usize> From<[(K, V); N]> for HashMap<K, V> {
    fn from(entries: [(K, V); N]) -> Self {
        entries.into_iter().collect()
    }
}

impl<K, V, S, Q> Index<Q> for HashMap<K, V, S>
where
    hb::HashMap<K, V, S>: Index<Q>,
{
    type Output = <hb::HashMap<K, V, S> as Index<Q>>::Output;

    fn index(&self, key: Q) -> &Self::Output {
        &self.0[key]
    }
}
