//! Real renderer, same scene and configuration for all three submission paths.
#![cfg(all(windows, feature = "city-gpu"))]

#[path = "common/driven.rs"]
mod driven;
use falx_runtime::{
    foundation::tasks::block_on, render::pbr::PbrShaders, wgpu_backend::WgpuDevice,
};
use falx_shader_build::{
    BUILTIN_SYSTEM_SHADERS, ShaderCompileRequestV2, ShaderTarget, build_library_v2,
};
use std::path::Path;

fn run(target: ShaderTarget) {
    let device = match target {
        ShaderTarget::Vulkan => block_on(WgpuDevice::vulkan_headless()).unwrap(),
        // SAFETY: no surface or borrowed native window.
        ShaderTarget::Dx12 => block_on(unsafe { WgpuDevice::dx12(None) }).unwrap(),
        _ => unreachable!(),
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let scratch = root
        .join("build/verification/gpu-driven-render-v1")
        .join(format!("{target:?}"));
    let sources = falx_shader_build::ProjectSources::new();
    for sub in ["system", "surface", "include", "internal"] {
        for file in std::fs::read_dir(root.join("engine/assets/shaders").join(sub)).unwrap() {
            let path = file.unwrap().path();
            if path.is_file() {
                let name = path.file_name().unwrap().to_str().unwrap();
                let dest = scratch.join("engine/assets/shaders").join(sub);
                std::fs::create_dir_all(&dest).unwrap();
                std::fs::copy(&path, dest.join(name)).unwrap();
            }
        }
    }
    let requests = [
        "engine/surface/lit.shader.toml",
        "engine/surface/unlit.shader.toml",
    ]
    .into_iter()
    .chain(BUILTIN_SYSTEM_SHADERS.iter().copied())
    .map(|path| {
        let mut req = ShaderCompileRequestV2::default_only(path);
        req.platform = Some(
            if target == ShaderTarget::Vulkan {
                "vulkan"
            } else {
                "dx12"
            }
            .into(),
        );
        req
    })
    .collect::<Vec<_>>();
    let library = build_library_v2(&scratch, &sources, &requests, target, false).unwrap();
    // SAFETY: the library was compiled directly above from Falx built-ins for this device.
    let shaders = unsafe { PbrShaders::embedded_native(&library) };
    if target == ShaderTarget::Vulkan {
        std::fs::write(scratch.join("driven.library"), library.encode().unwrap()).unwrap();
    }
    driven::verify(&format!("{target:?}"), device, shaders);
}

#[test]
#[ignore = "requires Vulkan"]
fn vulkan_submission_modes() {
    run(ShaderTarget::Vulkan);
}

#[test]
#[ignore = "requires DX12 and DXC"]
fn dx12_submission_modes() {
    run(ShaderTarget::Dx12);
}
