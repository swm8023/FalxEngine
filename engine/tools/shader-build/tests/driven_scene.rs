//! Real renderer, same scene and configuration for all three submission paths.
#![cfg(all(windows, feature = "city-gpu"))]

#[path = "common/driven.rs"]
mod driven;
#[path = "common/timing.rs"]
mod timing;
use falx_runtime::{
    foundation::tasks::block_on, render::pbr::PbrShaders, wgpu_backend::WgpuDevice,
};
use falx_shader_build::{
    BUILTIN_SYSTEM_SHADERS, ShaderCompileRequestV2, ShaderTarget, build_library_v2,
};
#[path = "common/shader_workspace.rs"]
mod shader_workspace;

fn run(target: ShaderTarget) {
    let device = match target {
        ShaderTarget::Vulkan => block_on(WgpuDevice::vulkan_headless()).unwrap(),
        // SAFETY: no surface or borrowed native window.
        ShaderTarget::Dx12 => block_on(unsafe { WgpuDevice::dx12(None) }).unwrap(),
        _ => unreachable!(),
    };
    let scratch = shader_workspace::prepare(&format!("{target:?}"));
    let sources = falx_shader_build::ProjectSources::new();
    let requests = [
        "engine/surface/lit.shader.toml",
        "engine/surface/unlit.shader.toml",
    ]
    .into_iter()
    .chain(BUILTIN_SYSTEM_SHADERS.iter().copied())
    .map(|path| {
        let mut req = ShaderCompileRequestV2::default_only(path);
        if path == "engine/surface/lit.shader.toml" {
            use falx_runtime::fileloader::shader::VariantValue;
            req.variant_sets.push(std::collections::BTreeMap::from([
                ("USE_ALPHA_MASK".into(), VariantValue::Bool(true)),
                ("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(true)),
            ]));
            req.variant_sets.push(std::collections::BTreeMap::from([(
                "USE_TRANSMISSION".into(),
                VariantValue::Bool(true),
            )]));
        }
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
