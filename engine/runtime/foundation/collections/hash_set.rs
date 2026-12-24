use super::HashMap;
use crate::foundation::hash::FixedHasher;
use core::{hash::Hash, ops};
use derive_more::{Deref, DerefMut, From, Into, IntoIterator};
use hashbrown::hash_set as hb;

pub use hb::{
    Difference, Drain, ExtractIf, Intersection, IntoIter, Iter, OccupiedEntry, SymmetricDifference,
    Union, VacantEntry,
};

pub type Entry<'a, T, S = FixedHasher> = hb::Entry<'a, T, S>;

#[derive(Deref, DerefMut, From, Into, IntoIterator)]
#[into_iterator(owned, ref)]
#[repr(transparent)]
pub struct HashSet<T, S = FixedHasher>(hb::HashSet<T, S>);

impl_hash_collection!(HashSet<T>);

impl<T: Eq + Hash, const N: usize> From<[T; N]> for HashSet<T> {
    fn from(values: [T; N]) -> Self {
        values.into_iter().collect()
    }
}

impl<T, S> From<HashMap<T, (), S>> for HashSet<T, S> {
    fn from(map: HashMap<T, (), S>) -> Self {
        Self(map.into_inner().into())
    }
}

macro_rules! set_op {
    ($op:ident, $method:ident, $assign:ident, $assign_method:ident) => {
        impl<T, S> ops::$op<&HashSet<T, S>> for &HashSet<T, S>
        where
            for<'a> &'a hb::HashSet<T, S>:
                ops::$op<&'a hb::HashSet<T, S>, Output = hb::HashSet<T, S>>,
        {
            type Output = HashSet<T, S>;

            fn $method(self, rhs: &HashSet<T, S>) -> Self::Output {
                HashSet(self.0.$method(&rhs.0))
            }
        }

        impl<T, S> ops::$assign<&HashSet<T, S>> for HashSet<T, S>
        where
            hb::HashSet<T, S>: for<'a> ops::$assign<&'a hb::HashSet<T, S>>,
        {
            fn $assign_method(&mut self, rhs: &HashSet<T, S>) {
                self.0.$assign_method(&rhs.0);
            }
        }
    };
}

set_op!(BitOr, bitor, BitOrAssign, bitor_assign);
set_op!(BitAnd, bitand, BitAndAssign, bitand_assign);
set_op!(BitXor, bitxor, BitXorAssign, bitxor_assign);
set_op!(Sub, sub, SubAssign, sub_assign);
