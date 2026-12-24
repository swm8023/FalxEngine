extern crate self as falx_runtime;
extern crate alloc;

// Keep the vendored modules' original paths without building extra runtime crates.
extern crate self as bevy_ecs;
extern crate self as bevy_platform;
extern crate self as bevy_utils;
extern crate self as bevy_tasks;
extern crate self as bevy_ptr;
mod bevy_imports;
#[doc(hidden)]
pub use bevy_imports::*;

#[path = "application/application.rs"]
pub mod application;
#[path = "ecs/ecs.rs"]
pub mod ecs;
#[path = "fileloader/fileloader.rs"]
pub mod fileloader;
#[path = "filesystem/filesystem.rs"]
pub mod filesystem;
#[path = "foundation/foundation.rs"]
pub mod foundation;
#[path = "gameplay/gameplay.rs"]
pub mod gameplay;
#[path = "input/input.rs"]
pub mod input;
#[path = "platform/platform.rs"]
pub mod platform;
#[path = "profiler/profiler.rs"]
pub mod profiler;
#[path = "render/render.rs"]
pub mod render;
#[path = "rhi/api/rhi.rs"]
pub mod rhi;
pub mod rig;
#[path = "scene/scene.rs"]
pub mod scene;
#[path = "ui/ui.rs"]
pub mod ui;
#[cfg(all(
    feature = "wgpu-backend",
    any(windows, target_os = "android", target_arch = "wasm32")
))]
#[path = "rhi/wgpu/wgpu_device.rs"]
pub mod wgpu_backend;
