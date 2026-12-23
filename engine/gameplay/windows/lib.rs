//! Split the development engine across DLLs to stay below the PE export limit.
#![cfg(windows)]
extern crate falx_common;
pub use falx_runtime;
