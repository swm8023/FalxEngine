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
    BUILTIN_INTERNAL_SHADERS, BUILTIN_SYSTEM_SHADERS, ProjectSources, ShaderCompileRequestV2,
    ShaderTarget, build_library_v2, compile_single_shader_v2,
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
fn surface_shadow_and_builtin_shadow_validate_in_the_same_library() {
    let requests = [
        "engine/surface/lit.shader.toml",
        "engine/system/shadow.shader.toml",
    ]
    .map(ShaderCompileRequestV2::default_only);
    for target in [ShaderTarget::Web, ShaderTarget::Vulkan] {
        let lib = build_library_v2(
            &repo_root(),
            &ProjectSources::new(),
            &requests,
            target,
            false,
        )
        .unwrap();
        assert!(
            lib.shaders
                .iter()
                .all(|s| s.variants.iter().any(|v| v.role == "shadow_depth"))
        );
        let contracts = builtin_system_shader_contracts();
        ShaderIndex::build(&lib)
            .validate_present_contracts(&lib, &contracts)
            .unwrap();
        let mut broken = lib.clone();
        let system = broken
            .shaders
            .iter_mut()
            .find(|s| s.path.contains("/system/"))
            .unwrap();
        let pass = system
            .variants
            .iter_mut()
            .find(|v| v.role == "shadow_depth")
            .unwrap();
        pass.bindings[0].name = "incorrect_binding".into();
        assert!(
            ShaderIndex::build(&broken)
                .validate_present_contracts(&broken, &contracts)
                .is_err()
        );
    }
}

#[test]
fn all_builtin_system_and_post_shader_contracts_match_naga_reflection() {
    let library = compile_all_builtin_system_shaders();
    let contracts = builtin_system_shader_contracts();
    assert_eq!(
        contracts.len(),
        18 + post::POST_CONTRACTS.len(),
        "expected 18 core + geometry system contracts plus all modular post contracts"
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
    index.compute_key("hiz", &[]).expect("resolve hiz compute_key");
    index.compute_key("hiz_test", &[]).expect("resolve hiz_test compute_key");
    index.compute_key("cluster_cull", &[]).expect("resolve cluster_cull compute_key");
    index.compute_key("select_lod", &[]).expect("resolve select_lod compute_key");
    let select = library.shaders.iter().flat_map(|s| &s.variants)
        .find(|v| v.role == "select_lod").unwrap();
    assert!(select.bindings.iter().any(|b| {
        b.group == 0 && b.binding == 3 && b.name == "direct_centers"
    }));
    index
        .compute_key("instance_cull", &[])
        .expect("resolve instance_cull compute_key");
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
    index
        .fullscreen_key("post_ssr_trace", SCENE_COLOR, &[])
        .expect("resolve post_ssr_trace");
    index
        .fullscreen_key("post_ssr_denoise", SCENE_COLOR, &[])
        .expect("resolve post_ssr_denoise");
    index
        .fullscreen_key("post_debug_velocity", SCENE_COLOR, &[])
        .expect("resolve post_debug_velocity");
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
    for reactive in [false, true] {
        index
            .fullscreen_key(
                "post_taa",
                SCENE_COLOR,
                &[("TAA_REACTIVE", VariantValue::Bool(reactive))],
            )
            .expect("resolve post_taa TAA_REACTIVE variant");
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
    let mut broken = library.clone();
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

    // Multi-group contract guard: mutating @group(2) `objects` layout on shadow_depth must fail!
    let mut broken_g2 = library;
    let shadow_shader = broken_g2
        .shaders
        .iter_mut()
        .find(|s| s.path == "engine/system/shadow.shader.toml")
        .expect("shadow shader present");
    let objects_binding = shadow_shader
        .variants
        .iter_mut()
        .flat_map(|v| v.bindings.iter_mut())
        .find(|b| b.group == 2 && b.name == "objects")
        .expect("shadow @group(2) objects binding");
    objects_binding.minimum_size = Some(objects_binding.minimum_size.unwrap_or(0) + 16);
    let broken_g2_index = ShaderIndex::build(&broken_g2);
    let err = broken_g2_index
        .validate_present_contracts(&broken_g2, &contracts)
        .expect_err("corrupted @group(2) objects minimum_size must fail multi-group validation");
    assert!(
        err.to_string().contains("@group(2)") && err.to_string().contains("size mismatch"),
        "unexpected error: {err}"
    );
}

#[test]
fn core_scene_gpu_uniform_layouts_match_compiled_wgsl_reflection() {
    use falx_runtime::render::features::{UserGlobalsGpu, ViewGpu};
    use falx_runtime::render::graph::GpuUniform;

    let root = repo_root();
    let reqs = [ShaderCompileRequestV2::default_only("engine/surface/lit.shader.toml")];
    let lib = build_library_v2(&root, &ProjectSources::new(), &reqs, ShaderTarget::Web, false)
        .expect("lit.shader.toml must compile");
    let fwd = lib.shaders[0]
        .variants
        .iter()
        .find(|v| v.role == "forward_opaque")
        .expect("forward_opaque variant");

    for (binding_name, layout) in [
        ("view", &ViewGpu::LAYOUT),
        ("user_globals", &UserGlobalsGpu::LAYOUT),
        ("sun_cascades", &falx_runtime::render::features::shadow::SunCascadesGpu::LAYOUT),
    ] {
        let b = fwd
            .bindings
            .iter()
            .find(|b| b.group == 0 && b.name == binding_name)
            .unwrap_or_else(|| panic!("missing @group(0) {binding_name} in forward_opaque"));
        assert_eq!(
            b.minimum_size,
            Some(layout.size as u32),
            "{binding_name} size mismatch"
        );
        assert_eq!(
            b.fields.len(),
            layout.fields.len(),
            "{binding_name} field count mismatch"
        );
        for rf in layout.fields {
            let wf = b
                .fields
                .iter()
                .find(|f| f.name == rf.name)
                .unwrap_or_else(|| panic!("{binding_name} missing field {}", rf.name));
            assert_eq!(
                wf.offset, rf.offset as u32,
                "{binding_name}.{} offset mismatch",
                rf.name
            );
        }
    }
}

#[test]
fn builtin_internal_shaders_compile_via_v2_on_web_and_vulkan() {
    let root = repo_root();
    assert!(
        BUILTIN_INTERNAL_SHADERS.contains(&"engine/internal/primitive.shader.toml")
            && BUILTIN_INTERNAL_SHADERS.contains(&"engine/internal/texture-check.shader.toml")
            && BUILTIN_INTERNAL_SHADERS.contains(&"engine/internal/compute-check.shader.toml"),
        "auto-discovered BUILTIN_INTERNAL_SHADERS missing expected entries: {BUILTIN_INTERNAL_SHADERS:?}"
    );
    let reqs: Vec<ShaderCompileRequestV2> = BUILTIN_INTERNAL_SHADERS
        .iter()
        .map(|&path| ShaderCompileRequestV2::default_only(path))
        .collect();
    for target in [ShaderTarget::Web, ShaderTarget::Vulkan] {
        let lib = build_library_v2(&root, &ProjectSources::new(), &reqs, target, false)
            .unwrap_or_else(|e| panic!("internal shaders failed on {target:?}: {e}"));
        assert_eq!(lib.shaders.len(), BUILTIN_INTERNAL_SHADERS.len());
        let roles: HashSet<&str> = lib
            .shaders
            .iter()
            .flat_map(|s| s.variants.iter().map(|v| v.role.as_str()))
            .collect();
        assert!(roles.contains("primitive"));
        assert!(roles.contains("texture_check"));
        assert!(roles.contains("compute_check"));
    }
}

#[test]
fn all_builtin_shader_manifests_match_builtin_uids_and_domains() {
    use falx_runtime::fileloader::uid::builtin_uids;

    let root = repo_root();
    let shader_root = root.join("engine/assets/shaders");
    let mut disk_manifests = Vec::new();
    for bucket in ["surface", "system", "internal"] {
        let dir = shader_root.join(bucket);
        for entry in std::fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".shader.toml") {
                disk_manifests.push(format!("engine/{bucket}/{name}"));
            }
        }
    }
    disk_manifests.sort();

    let registered = builtin_uids::all_shaders();
    assert_eq!(
        disk_manifests.len(),
        registered.len(),
        "disk built-in shader manifests ({}) must match builtin_uids::all_shaders() ({})",
        disk_manifests.len(),
        registered.len()
    );

    let reqs: Vec<ShaderCompileRequestV2> = disk_manifests
        .iter()
        .map(|p| ShaderCompileRequestV2::default_only(p.clone()))
        .collect();
    let lib = build_library_v2(&root, &ProjectSources::new(), &reqs, ShaderTarget::Web, false)
        .expect("all built-in manifests must compile");

    for shader in &lib.shaders {
        let info = builtin_uids::shader_info(shader.uid).unwrap_or_else(|| {
            panic!(
                "built-in shader '{}' ({}) is missing from builtin_uids::all_shaders()",
                shader.path, shader.uid
            )
        });
        assert!(builtin_uids::is_builtin(shader.uid));
        assert_eq!(
            info.domain, shader.domain,
            "domain mismatch for built-in shader '{}'",
            shader.path
        );
    }
}

#[test]
fn standard_lit_reflects_transmission_caps_from_wesl_ir() {
    use falx_runtime::fileloader::{
        material_v2::{ParamValue, ResolvedMaterialV2},
        shader_v2::OpticalFieldRef,
        uid::AssetUid,
    };
    use std::collections::BTreeMap;

    let root = repo_root();
    let req = ShaderCompileRequestV2 {
        manifest_path: "engine/surface/lit.shader.toml".into(),
        variant_sets: vec![
            BTreeMap::from([("USE_TRANSMISSION".into(), VariantValue::Bool(false))]),
            BTreeMap::from([("USE_TRANSMISSION".into(), VariantValue::Bool(true))]),
        ],
        platform: None,
        quality: None,
    };
    let built = compile_single_shader_v2(&root, &ProjectSources::new(), &req, ShaderTarget::Web)
        .expect("lit.shader.toml must compile with USE_TRANSMISSION=false/true");

    let solid = built
        .entry
        .variants
        .iter()
        .find(|v| {
            v.pass == "forward"
                && v.values.get("USE_TRANSMISSION") == Some(&VariantValue::Bool(false))
        })
        .expect("solid forward variant");
    assert!(!solid.capabilities.transmission.enabled);
    assert!(solid.capabilities.transmission.amount_param.is_none());

    let glass = built
        .entry
        .variants
        .iter()
        .find(|v| {
            v.pass == "forward"
                && v.values.get("USE_TRANSMISSION") == Some(&VariantValue::Bool(true))
        })
        .expect("transmissive forward variant");
    let tx = &glass.capabilities.transmission;
    assert!(tx.enabled);
    assert_eq!(tx.amount_param.as_deref(), Some("transmission"));
    assert_eq!(tx.metallic_param.as_deref(), Some("metallic"));
    assert_eq!(tx.metallic_texture.as_deref(), Some("metallic_roughness_map"));
    assert_eq!(tx.ior_param.as_deref(), Some("ior"));
    assert_eq!(
        tx.thickness_param,
        Some(OpticalFieldRef {
            param: "optics_params".into(),
            component: Some(0)
        })
    );
    assert_eq!(
        tx.attenuation_distance_param,
        Some(OpticalFieldRef {
            param: "optics_params".into(),
            component: Some(1)
        })
    );
    assert_eq!(
        tx.lens_radius_param,
        Some(OpticalFieldRef {
            param: "optics_params".into(),
            component: Some(2)
        })
    );
    assert_eq!(
        tx.dispersion_param,
        Some(OpticalFieldRef {
            param: "optics_params".into(),
            component: Some(3)
        })
    );

    // End-to-end check on ResolvedMaterialV2 driven purely by reflected TransmissionCaps.
    let mut mat = ResolvedMaterialV2::default_standard_lit();
    mat.params.insert("transmission".into(), ParamValue::F32(0.8));
    assert!(!mat.has_active_transmission(&solid.capabilities));
    assert!(mat.has_active_transmission(&glass.capabilities));
    mat.params.insert("metallic".into(), ParamValue::F32(1.0));
    assert!(!mat.has_active_transmission(&glass.capabilities));
    mat.textures.insert(
        "metallic_roughness_map".into(),
        Some(AssetUid::deterministic("test", "/tex/mr")),
    );
    assert!(mat.has_active_transmission(&glass.capabilities));
    mat.params
        .insert("optics_params".into(), ParamValue::Vec4([0.05, 2.0, 0.35, 0.02]));
    let lens = mat
        .optical_lens(&glass.capabilities)
        .expect("reflected optical lens");
    assert_eq!(lens.amount, 0.8);
    assert_eq!(lens.thickness, 0.05);
    assert_eq!(lens.attenuation_distance, 2.0);
    assert_eq!(lens.lens_radius, 0.35);
    assert_eq!(lens.dispersion, 0.02);
}

fn check_csm_receivers(target: ShaderTarget, platform: &str, cache_root: &Path) {
    use falx_runtime::fileloader::shader_v2::{
        CANONICAL_V2_FORWARD_GROUP0, SUN_CASCADES_BYTES, StageBlobPayload,
        effective_layout_groups_v2,
    };
    use falx_shader_build::v2::{ShaderModules, compile_prepared_shader, prepare_shader};

    let root = repo_root();
    let sources = ProjectSources::new();
    let modules = ShaderModules::new(&root, &sources).unwrap();
    let mut seen = HashSet::new();
    for path in [
        "engine/surface/lit.shader.toml",
        "engine/surface/unlit.shader.toml",
        "engine/system/deferred-lighting.shader.toml",
        "engine/system/post-atmosphere.shader.toml",
    ] {
        let mut req = ShaderCompileRequestV2::default_only(path);
        req.platform = Some(platform.into());
        let input = prepare_shader(&root, &sources, &req).unwrap();
        let compiled = compile_prepared_shader(
            cache_root,
            &modules,
            input,
            &req,
            target,
            None,
            &Default::default(),
        )
        .unwrap_or_else(|e| panic!("{target:?}/{platform} {path}: {e}"));
        assert!(!compiled.blobs.is_empty());
        for blob in &compiled.blobs {
            match (&blob.payload, target) {
                (StageBlobPayload::Wgsl(src), ShaderTarget::Web) => assert!(!src.is_empty()),
                (StageBlobPayload::Spirv(words), ShaderTarget::Vulkan) => {
                    assert_eq!(words[0], 0x07230203)
                }
                (StageBlobPayload::Dxil(bytes), ShaderTarget::Dx12) => {
                    assert!(bytes.starts_with(b"DXBC") && bytes.windows(4).any(|s| s == b"DXIL"));
                }
                _ => panic!("unexpected artifact for {platform}/{path}"),
            }
        }
        for v in &compiled.entry.variants {
            let entry = v.bindings.iter().find(|b| b.name == "sun_cascades");
            let receives = (path == "engine/surface/lit.shader.toml" && v.pass == "forward")
                || matches!(
                    v.role.as_str(),
                    "tiled_lighting" | "post_scatter" | "post_dust"
                );
            assert_eq!(entry.is_some(), receives, "{path} / {}", v.role);
            let Some(b) = entry else { continue };
            seen.insert(v.role.clone());
            assert_eq!((b.group, b.binding, b.kind), (0, 23, BindingKind::Uniform));
            assert_eq!(b.minimum_size, Some(SUN_CASCADES_BYTES));
            assert_eq!(
                b.stages,
                if v.role == "post_dust" {
                    vec![Stage::Vertex]
                } else {
                    vec![Stage::Fragment]
                }
            );
            let groups = effective_layout_groups_v2(&v.role, &v.bindings);
            let sampled = groups
                .iter()
                .flatten()
                .filter(|e| {
                    e.fragment
                        && matches!(
                            e.kind,
                            BindingKind::Texture2D
                                | BindingKind::TextureCube
                                | BindingKind::Texture3D
                                | BindingKind::Texture2DArray
                                | BindingKind::DepthTexture2D
                        )
                })
                .count();
            assert!(sampled <= 16);
            if v.pass == "forward" {
                let mut old = v.bindings.clone();
                old.retain(|b| b.group != 0 || b.binding != 23);
                let prior = effective_layout_groups_v2(&v.role, &old);
                assert_eq!(prior[0].len(), CANONICAL_V2_FORWARD_GROUP0.len());
                assert_eq!(prior[0], groups[0][..groups[0].len() - 1]);
                assert_eq!(prior[1..], groups[1..]);
                assert_eq!(groups[0].last().unwrap().binding, 23);
                assert_eq!(effective_layout_groups_v2(&v.role, &[])[0], prior[0]);
            }
        }
    }
    for role in [
        "forward_opaque",
        "tiled_lighting",
        "post_scatter",
        "post_dust",
    ] {
        assert!(seen.contains(role), "missing {role}");
    }
    println!("CSM {target:?} platform={platform}: verified receiver artifacts and layouts");
}

#[test]
fn csm_reflection_uses_optional_uniform_and_preserves_legacy_slots() {
    for (target, platform) in [
        (ShaderTarget::Web, "web"),
        (ShaderTarget::Vulkan, "vulkan"),
        (ShaderTarget::Vulkan, "android"),
    ] {
        check_csm_receivers(target, platform, &repo_root());
    }
}

#[test]
#[ignore = "requires DXC from the Windows SDK or FALX_DXC"]
fn csm_dxil_receivers_compile() {
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    let parent = repo_root().join("build/verification");
    std::fs::create_dir_all(&parent).unwrap();
    let path = parent.join(format!("csm-dxc-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    let scratch = Scratch(path);
    check_csm_receivers(ShaderTarget::Dx12, "dx12", &scratch.0);
}
