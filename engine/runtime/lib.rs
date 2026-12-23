extern crate self as falx_runtime;
#[path = "application/application.rs"]
pub mod application;
#[path = "ecs/ecs.rs"]
pub mod ecs;
#[allow(dead_code)]
#[path = "ecs_deprecated/ecs.rs"]
pub mod ecs_deprecated;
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
