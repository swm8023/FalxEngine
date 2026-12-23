//! Split the development engine across DLLs to stay below the PE export limit.
#![cfg(windows)]
pub use wgpu;
