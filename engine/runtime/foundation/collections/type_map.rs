use super::HashMap;
use crate::foundation::hash::{Hashed, NoOpHash, PassHash};
use core::any::TypeId;

pub use super::hash_map::Entry as TypeIdHashMapEntry;
pub use indexmap::map::Entry as TypeIdIndexMapEntry;

pub type TypeIdHashMap<V> = HashMap<TypeId, V, NoOpHash>;
pub type TypeIdIndexMap<V> = indexmap::IndexMap<TypeId, V, NoOpHash>;
pub type PreHashMap<K, V> = HashMap<Hashed<K>, V, PassHash>;
