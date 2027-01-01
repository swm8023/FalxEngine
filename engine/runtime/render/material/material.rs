//! Runtime material subsystem: single global `MaterialHeap` (`@group(1) @binding(0)`),
//! reflection-driven `@group(1)` BindGroup cache, and zero-compile `DynamicMaterial`.

pub mod dynamic;
pub mod heap;

pub use dynamic::{DynamicMaterial, DynamicMaterialEdit, MaterialInstanceHandle, ParamHandle};
pub use heap::{
    INITIAL_MATERIAL_HEAP_QWORDS, MATERIAL_HEAP_BLOCK_BYTES, MaterialBindGroupCache, MaterialHeap,
};
