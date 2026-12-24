//! Old crate-relative paths used by upstream code and exported macros.
//! Falx code imports the owning modules directly (ecs, foundation, platform).
#![allow(unused_imports)]
pub use crate::ecs::bevy_ecs::*;
pub(crate) use crate::foundation::collections::{BloomFilter, PreHashMap, TypeIdHashMap};
pub use crate::foundation::ptr::MovingPtr;
pub(crate) use crate::foundation::ptr::{
    ConstNonNull, OwningPtr, Ptr, PtrMut, ThinSlicePtr, Unaligned, UnsafeCellDeref,
};
pub(crate) use crate::foundation::tasks::{ComputeTaskPool, Scope, TaskPool, ThreadExecutor};
pub(crate) use crate::foundation::utils::{DebugName, OnDrop, Parallel};
pub use crate::foundation::utils::{OnceFlag, default};
pub(crate) use crate::foundation::{collections, hash};
pub(crate) use crate::platform::base::cfg;
pub(crate) use crate::platform::base::{cell, exports, future, sync, thread, time};
pub mod prelude {
    pub use crate::ecs::bevy_ecs::prelude::*;
    pub(crate) use crate::foundation::utils::prelude::{DebugName, ShortName};
    pub(crate) use crate::platform::base::prelude::{Box, String, Vec};
}
