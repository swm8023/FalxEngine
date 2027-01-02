pub mod assets;
pub mod clip_codec;
#[cfg(not(target_arch = "wasm32"))]
pub mod cloud;
#[cfg(not(target_arch = "wasm32"))]
pub mod release;
pub mod cooked;
pub mod hybrid;
pub mod ecs_asset;
pub mod material_v2;
pub mod morph_codec;
pub mod mount;
#[cfg(not(target_arch = "wasm32"))]
pub mod native_stream;
pub mod rig_codec;
pub mod shader;
pub mod shader_v2;
pub mod streamer;
pub mod ui_asset;
pub mod uid;
pub mod volume;
pub mod world_format;

pub const PACKAGE_MAGIC: &[u8; 8] = b"FLXPACK1";
pub const WEB_PACKAGE_TARGET: u32 = 1;
pub const DX12_PACKAGE_TARGET: u32 = 2;
pub const ANDROID_PACKAGE_TARGET: u32 = 3;
pub const PC_VULKAN_PACKAGE_TARGET: u32 = 4;
pub const MAX_ENTRY: u64 = 64 * 1024 * 1024;
pub const MAX_OBJECTS: usize = 1024;
