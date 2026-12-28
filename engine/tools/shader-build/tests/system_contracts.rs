//! Zero-GPU bidirectional contract integration test compiling every built-in non-Surface
//! system, compute, skybox, UI, and modular post-processing shader from `engine/assets/shaders/`
//! and validating the Rust system shader contracts against compiled Naga
//! reflection and strict `ShaderIndex` lookup.
use falx_runtime::fileloader::shader::{BindingKind, Stage, VariantValue};
use falx_runtime::fileloader::shader_v2::ShaderLibraryV2;
use falx_runtime::render::DebugViewMode;
use falx_runtime::render::features::{
    SCENE_COLOR, ShaderIndex, builtin_system_shader_contracts, post,
};
use falx_runtime::render::graph::validate_pass_contract;
use falx_runtime::rhi::gfx;
use falx_shader_build::{
    BUILTIN_SYSTEM_SHADERS, ProjectSources, ShaderCompileRequestV2, ShaderTarget, build_library_v2,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("resolve workspace root")
}

fn compile_all_builtin_system_shaders() -> ShaderLibraryV2 {
    let root = repo_root();
    let reqs: Vec<ShaderCompileRequestV2> = BUILTIN_SYSTEM_SHADERS
        .iter()
        .map(|&path| ShaderCompileRequestV2::default_only(path))
        .collect();
    let sources = ProjectSources::new();
    build_library_v2(&root, &sources, &reqs, ShaderTarget::Web, false)
        .expect("all built-in system/compute/post shaders must compile cleanly for Web target")
}

#[test]
fn irradiance_volume_is_shared_by_lit_paths_without_an_extra_sampled_texture() {
    let root = repo_root();
    let requests = [
        ShaderCompileRequestV2::default_only("engine/surface/lit.shader.toml"),
        ShaderCompileRequestV2::default_only("engine/system/deferred-lighting.shader.toml"),
    ];
    for target in [ShaderTarget::Web, ShaderTarget::Vulkan] {
        let library = build_library_v2(&root, &ProjectSources::new(), &requests, target, false)
            .unwrap_or_else(|e| panic!("{target:?} lighting build failed: {e}"));
        let mut lit_roles = HashSet::new();
        for variant in library.shaders.iter().flat_map(|s| &s.variants) {
            if matches!(
                variant.role.as_str(),
                "forward_opaque" | "deferred" | "tiled_lighting"
            ) {
                let view = variant.bindings.iter().find(|b| b.name == "view").unwrap();
                assert_eq!(
                    (view.group, view.binding, view.kind),
                    (0, 0, BindingKind::Uniform)
                );
                assert_eq!(
                    view.minimum_size,
                    Some(falx_runtime::render::pbr::VIEW_UNIFORM_BYTES as u32)
                );
                for (name, offset) in [("baked_occlusion", 3136), ("baked_occluders", 3152)] {
                    let field = view.fields.iter().find(|f| f.name == name).unwrap();
                    assert_eq!(field.offset, offset, "{target:?} {name}");
                }
            }
            let volume = variant.bindings.iter().find(|b| b.name == "irradiance_volume");
            if variant.pass != "forward" && variant.role != "tiled_lighting" {
                assert!(volume.is_none(), "unexpected volume read by {}", variant.role);
                continue;
            }
            lit_roles.insert(variant.role.as_str());
            let binding = volume.unwrap_or_else(|| panic!("missing volume in {}", variant.role));
            assert_eq!((binding.group, binding.binding), (0, 22));
            assert_eq!(binding.kind, BindingKind::Storage { read_only: true });
            assert_eq!(binding.stages, vec![Stage::Fragment]);
            let fragment: Vec<_> = variant.bindings.iter()
                .filter(|b| b.stages.contains(&Stage::Fragment)).collect();
            assert!(fragment.iter().filter(|b| matches!(b.kind, BindingKind::Storage { .. })).count() <= 4);
            assert!(fragment.iter().filter(|b| matches!(b.kind,
                BindingKind::Texture2D | BindingKind::DepthTexture2D | BindingKind::Texture2DArray
                    | BindingKind::Texture3D | BindingKind::TextureCube)).count() <= 16);
        }
        assert!(lit_roles.contains("forward_opaque") && lit_roles.contains("tiled_lighting"));
    }
}

#[test]
fn all_builtin_system_and_post_shader_contracts_match_naga_reflection() {
    let library = compile_all_builtin_system_shaders();
    let contracts = builtin_system_shader_contracts();
    assert_eq!(
        contracts.len(),
        8 + post::POST_CONTRACTS.len(),
        "expected 8 core system contracts plus all modular post contracts"
    );

    let mut seen_roles = HashSet::new();
    for contract in &contracts {
        assert!(
            seen_roles.insert(contract.role),
            "duplicate contract role '{}'",
            contract.role
        );
        validate_pass_contract(contract, &library).unwrap_or_else(|err| {
            panic!(
                "bidirectional contract validation failed for role '{}': {err}",
                contract.role
            )
        });
    }

    // Strict O(1) ShaderIndex resolution must succeed for every built-in system/compute/post role
    // and reject unknown roles or undeclared keywords without silent fallback.
    let index = ShaderIndex::build(&library);
    index
        .validate_present_contracts(&library, &contracts)
        .expect("runtime ShaderIndex::validate_present_contracts must pass for compiled library");

    // Compute pipelines
    index
        .compute_key("skinning", &[])
        .expect("resolve skinning compute_key");
    index
        .compute_key("build_light_tiles", &[])
        .expect("resolve build_light_tiles compute_key");

    // Core system raster passes & variants
    assert!(index.skybox(SCENE_COLOR).is_some(), "resolve skybox");
    index
        .opaque_snapshot()
        .expect("resolve opaque_snapshot");
    index
        .tone_map(gfx::Format::Rgba8)
        .expect("resolve tone_map srgb");
    index
        .tone_map(SCENE_COLOR)
        .expect("resolve tone_map linear");
    assert!(index.ui_2d(gfx::Format::Rgba8).is_some(), "resolve ui_2d srgb");
    assert!(index.ui_2d(SCENE_COLOR).is_some(), "resolve ui_2d linear");
    index
        .tiled_lighting_key(SCENE_COLOR, 0, DebugViewMode::BaseColor)
        .expect("resolve tiled_lighting debug slot 0");
    for sm in 1u8..=7u8 {
        index
            .tiled_lighting_key(SCENE_COLOR, sm, DebugViewMode::Lit)
            .unwrap_or_else(|e| panic!("resolve tiled_lighting shading_model={sm}: {e}"));
    }

    // Prepass geometry roles
    index
        .prepass_group0_key(false)
        .expect("resolve pre_depth_opaque");
    index
        .prepass_group0_key(true)
        .expect("resolve velocity_opaque");
    assert!(
        index.planar_depth_key().is_some(),
        "resolve pre_depth_planar_opaque"
    );

    // Modular post-processing roles & specialization keywords
    post::post_exterior_key(&index, SCENE_COLOR).expect("resolve post_exterior");
    post::post_dust_key(&index, SCENE_COLOR).expect("resolve post_dust");
    for role in ["post_local_scatter", "post_fog_local"] {
        index.fullscreen_key(role, SCENE_COLOR, &[]).unwrap();
    }
    for flare in [false, true] {
        index
            .fullscreen_key(
                "post_bright",
                SCENE_COLOR,
                &[("ENABLE_FLARE", VariantValue::Bool(flare))],
            )
            .expect("resolve post_bright ENABLE_FLARE variant");
    }
    for filmic in [false, true] {
        index
            .fullscreen_key(
                "post_color",
                SCENE_COLOR,
                &[("FILMIC", VariantValue::Bool(filmic))],
            )
            .expect("resolve post_color FILMIC variant");
    }
    for srgb in [false, true] {
        index
            .fullscreen_key(
                "post_final",
                if srgb { gfx::Format::Rgba8 } else { SCENE_COLOR },
                &[("OUTPUT_SRGB", VariantValue::Bool(srgb))],
            )
            .expect("resolve post_final OUTPUT_SRGB variant");
    }

    // Negative checks: strict lookup never silently falls back on unknown role/keyword/type.
    assert!(index.fullscreen_key("nonexistent_role", SCENE_COLOR, &[]).is_err());
    assert!(
        index
            .fullscreen_key(
                "post_bright",
                SCENE_COLOR,
                &[("BOGUS_KEYWORD", VariantValue::Bool(true))]
            )
            .is_err()
    );
    assert!(
        index
            .fullscreen_key(
                "post_bright",
                SCENE_COLOR,
                &[("ENABLE_FLARE", VariantValue::Int(1))]
            )
            .is_err()
    );

    // Mutating a real compiled shader's UBO size must fail runtime contract validation.
    let mut broken = library;
    let bloom_shader = broken
        .shaders
        .iter_mut()
        .find(|s| s.path == "engine/system/post-bloom.shader.toml")
        .expect("post-bloom shader present");
    let params_binding = bloom_shader
        .variants
        .iter_mut()
        .flat_map(|v| v.bindings.iter_mut())
        .find(|b| b.name == "params")
        .expect("post_bloom params binding");
    params_binding.minimum_size = Some(params_binding.minimum_size.unwrap_or(0) + 16);
    let broken_index = ShaderIndex::build(&broken);
    let err = broken_index
        .validate_present_contracts(&broken, &contracts)
        .expect_err("corrupted UBO minimum_size must fail runtime contract validation");
    assert!(
        err.to_string().contains("size mismatch"),
        "unexpected error: {err}"
    );
}
