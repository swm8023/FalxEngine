//! Split the development engine across DLLs to stay below the PE export limit.
#![cfg(windows)]
extern crate falx_gfx;
pub use {bevy_ecs, cosmic_text, glam, taffy};
