//! Split the development engine across DLLs to stay below the PE export limit.
#![cfg(windows)]
extern crate falx_gfx;
pub use {cosmic_text, glam, taffy};
