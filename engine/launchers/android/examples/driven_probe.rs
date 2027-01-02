//! Standalone Vulkan validation. Build with the exact library exported by
//! driven_scene so that no untrusted native shader bytecode is accepted.
#[cfg(target_os = "android")]
#[path = "../../../tools/shader-build/tests/common/driven.rs"]
mod driven;
#[cfg(all(target_os = "android", feature = "profiler"))]
#[path = "../../../tools/shader-build/tests/common/timing.rs"]
mod timing;

#[cfg(target_os = "android")]
fn main() {
    use falx_runtime::{
        fileloader::shader_v2::ShaderLibraryV2, foundation::tasks::block_on,
        render::pbr::PbrShaders, wgpu_backend::WgpuDevice,
    };
    let library = ShaderLibraryV2::decode(include_bytes!(
        "../../../../build/verification/gpu-driven-render-v1/Vulkan/driven.library"
    ))
    .unwrap();
    let device = block_on(WgpuDevice::vulkan_headless()).unwrap();
    // SAFETY: trusted engine-owned bytecode, embedded by the verification build.
    driven::verify("Android Vulkan", device, unsafe {
        PbrShaders::embedded_native(&library)
    });
    println!("Android Vulkan driven verification passed");
}

#[cfg(not(target_os = "android"))]
fn main() {
    panic!("driven_probe requires the Android Vulkan target");
}
