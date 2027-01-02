//! Compile the actual StandardLit variants, including the two eight-slot limits.
use falx_runtime::fileloader::{
    material_v2::{ParamValue, ResolvedMaterialV2},
    shader::VariantValue::{self, Bool, Int},
    shader_v2::{
        CompiledVariant, ShaderEntry, ShaderLibraryV2, TextureFallback, effective_layout_groups_v2,
    },
    uid::AssetUid,
};
use falx_runtime::render::{scene_draw::PassTag, shader::ShaderIndex};
use falx_shader_build::{
    ShaderCompileRequestV2, ShaderTarget, build_library_v2, v2::is_sampled_texture_kind,
};
use std::{collections::BTreeMap, path::Path};

const EXT: &str = "USE_EXTENSION_MAPS";
const SLOTS: [&str; 4] = [
    "coat_map",
    "coat_roughness_map",
    "transmission_map",
    "thickness_map",
];

fn tuple(coat: bool, glass: bool, maps: bool, base: usize) -> BTreeMap<String, VariantValue> {
    let mut values = BTreeMap::from([
        ("SHADING_MODEL".into(), Int(if coat { 2 } else { 1 })),
        ("USE_TRANSMISSION".into(), Bool(glass)),
        (EXT.into(), Bool(maps)),
    ]);
    for flag in [
        "USE_BASE_COLOR_MAP",
        "USE_NORMAL_MAP",
        "USE_MR_MAP",
        "USE_EMISSIVE_MAP",
        "USE_DETAIL_MAP",
    ]
    .into_iter()
    .take(base)
    {
        values.insert(flag.into(), Bool(true));
    }
    if base == 6 {
        values.insert("AO_SOURCE".into(), Int(2));
    }
    values
}

// Exercise the sparse keywords that older FLXMAT02 files actually supply.
// In particular, an untextured layer has no USE_EXTENSION_MAPS key at all.
fn material(lit: &ShaderEntry, v: &CompiledVariant) -> ResolvedMaterialV2 {
    let mut mat = ResolvedMaterialV2::default_standard_lit();
    assert_eq!(mat.shader_uid, lit.uid);
    for (key, value) in &v.values {
        if lit.default_keywords.get(key) != Some(value)
            && !matches!(key.as_str(), "USE_ALPHA_MASK" | "USE_PLANAR_CLIP")
        {
            mat.keywords.insert(key.clone(), value.clone());
        }
    }
    for &i in &v.capabilities.active_textures {
        let name = &lit.layout.textures[usize::from(i)].name;
        mat.textures.insert(
            name.clone(),
            Some(AssetUid::deterministic("gltf-mask", name)),
        );
    }
    if mat.is_transmissive() {
        mat.params
            .insert("transmission".into(), ParamValue::F32(0.875));
        mat.params.insert("ior".into(), ParamValue::F32(1.375));
        mat.params.insert(
            "optics_params".into(),
            ParamValue::Vec4([0.125, 2., 0.25, 0.0625]),
        );
    }
    mat.recompute_compile_key();
    ResolvedMaterialV2::decode(&mat.encode().unwrap()).unwrap()
}

fn check_runtime(lib: &ShaderLibraryV2) {
    let index = ShaderIndex::build(lib);
    let lit = &lib.shaders[0];
    for (i, v) in lit
        .variants
        .iter()
        .enumerate()
        .filter(|(_, v)| v.pass == "forward")
    {
        let mut mat = material(lit, v);
        let key = index
            .resolve_pass_v2(
                mat.shader_uid,
                PassTag::Forward,
                &mat.keywords,
                mat.render_state,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(usize::from(key.variant_idx), i, "{:?}", mat.keywords);
        let caps = index.capabilities_for(mat.shader_uid, &mat.keywords, mat.render_state);
        assert_eq!(caps.transmission, v.capabilities.transmission);
        assert_eq!(caps.active_textures, v.capabilities.active_textures);
        let glass = mat.is_transmissive();
        assert_eq!(mat.has_active_transmission(&caps), glass);
        if !glass {
            assert!(mat.optical_lens(&caps).is_none());
            continue;
        }
        // A texture modulates the per-pixel value, while these reflected
        // scalar controls continue to govern draw routing and lens geometry.
        let lens = mat.optical_lens(&caps).unwrap();
        assert_eq!(
            [
                lens.amount,
                lens.ior,
                lens.thickness,
                lens.attenuation_distance,
                lens.lens_radius,
                lens.dispersion
            ],
            [0.875, 1.375, 0.125, 2., 0.25, 0.0625]
        );
        mat.params.insert("metallic".into(), ParamValue::F32(1.));
        assert_eq!(
            mat.has_active_transmission(&caps),
            mat.textures.contains_key("metallic_roughness_map")
        );
        mat.textures.remove("metallic_roughness_map");
        assert!(!mat.has_active_transmission(&caps));
        mat.params.insert("metallic".into(), ParamValue::F32(0.));
        mat.params
            .insert("transmission".into(), ParamValue::F32(0.));
        assert!(!mat.has_active_transmission(&caps));
        assert!(mat.optical_lens(&caps).is_none());
    }
}

fn compile(target: ShaderTarget, platform: &str) -> ShaderLibraryV2 {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut request = ShaderCompileRequestV2::default_only("engine/surface/lit.shader.toml");
    request.platform = Some(platform.into());
    let mut legacy = tuple(true, false, false, 0);
    legacy.remove(EXT);
    request.variant_sets.push(legacy);
    request.variant_sets.extend([
        tuple(true, false, false, 0),
        tuple(true, false, true, 0),
        tuple(false, true, false, 0),
        tuple(false, true, true, 0),
        tuple(true, true, true, 0),
        tuple(true, false, true, 6),
        tuple(false, true, true, 6),
        tuple(true, true, true, 4),
        tuple(true, true, false, 6),
    ]);
    let lib = build_library_v2(&root, &Default::default(), &[request], target, true)
        .unwrap_or_else(|e| panic!("{platform}: {e}"));
    let lit = &lib.shaders[0];
    let ui = lib.ui_schema_by_uid(lit.uid).unwrap();
    let upper: usize = lit
        .inferred_pass_keywords
        .values()
        .map(|scope| {
            scope
                .iter()
                .map(|k| match k.as_str() {
                    "USE_ALPHA_MASK" | "USE_PLANAR_CLIP" => 2,
                    _ => ui
                        .keywords
                        .iter()
                        .find(|kw| kw.name == *k)
                        .unwrap()
                        .allowed_values
                        .len(),
                })
                .product::<usize>()
        })
        .sum();
    println!(
        "{platform}: {} variants, {} blobs, upper bound {upper}",
        lit.variants.len(),
        lib.blobs.len()
    );
    assert!(upper <= usize::from(u16::MAX) + 1);
    assert_eq!(lit.default_keywords[EXT], Bool(false));
    assert_eq!(lit.layout.textures.len(), 10);
    for (tex, name) in lit.layout.textures[6..].iter().zip(SLOTS) {
        assert_eq!(tex.name, name);
        assert!(!tex.expected_srgb);
        assert_eq!(tex.default_fallback, TextureFallback::White);
        let slot = ui.textures.iter().find(|t| t.name == name).unwrap();
        assert_eq!(slot.bind_keyword.as_deref(), Some(EXT));
    }
    let mut forward = 0;
    let mut deferred = 0;
    for v in &lit.variants {
        let active: Vec<_> = v
            .capabilities
            .active_textures
            .iter()
            .map(|&i| lit.layout.textures[i as usize].name.as_str())
            .collect();
        let sampled = effective_layout_groups_v2(&v.role, &v.bindings);
        let total = sampled
            .iter()
            .flatten()
            .filter(|b| b.fragment && is_sampled_texture_kind(b.kind))
            .count();
        assert!(total <= 16 && active.len() <= 8, "{}: {active:?}", v.pass);
        if !matches!(v.pass.as_str(), "forward" | "gbuffer") {
            assert!(!v.values.contains_key(EXT));
            assert!(active.is_empty());
            continue;
        }
        let coat = v.values.get("SHADING_MODEL") == Some(&Int(2));
        let glass = v.values.get("USE_TRANSMISSION") == Some(&Bool(true));
        let maps = v.values.get(EXT) == Some(&Bool(true));
        if v.pass == "forward" {
            forward += 1;
            assert_eq!(total, 8 + active.len());
            let tx = &v.capabilities.transmission;
            assert_eq!(tx.enabled, glass);
            if glass {
                assert_eq!(tx.amount_param.as_deref(), Some("transmission"));
                let thickness = tx.thickness_param.as_ref().unwrap();
                assert_eq!(thickness.param, "optics_params");
                assert_eq!(thickness.component, Some(0));
            }
        } else {
            deferred += 1;
        }
        for (i, slot) in SLOTS.iter().enumerate() {
            assert_eq!(
                active.contains(slot),
                maps && if i < 2 { coat } else { glass },
                "{} {:?} {active:?}",
                v.pass,
                v.values
            );
        }
        if v.values.get("USE_BASE_COLOR_MAP") == Some(&Bool(true)) {
            assert_eq!(active.len(), if maps { 8 } else { 6 });
        }
    }
    assert_eq!(
        (forward, deferred),
        (10, 10),
        "omitted and explicit false must deduplicate"
    );
    check_runtime(&ShaderLibraryV2::decode(&lib.encode().unwrap()).unwrap());
    lib
}

#[test]
fn standard_lit_web() {
    let lib = compile(ShaderTarget::Web, "web");
    // Optional handoff to gltf-material-webgpu.test.mjs. No stale dist input.
    if let Some(name) = std::env::var_os("FALX_GLTF_PIXEL_FIXTURE") {
        let name = name.to_str().unwrap();
        assert!(
            name.starts_with("pixels-")
                && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../build/verification/render-gltf-material");
        std::fs::write(root.join(name).join("lit.fshader"), lib.encode().unwrap()).unwrap();
    }
}

#[test]
fn standard_lit_spirv() {
    for platform in ["vulkan", "android"] {
        compile(ShaderTarget::Vulkan, platform);
    }
}

#[test]
#[ignore = "requires DXC"]
fn standard_lit_dx12() {
    compile(ShaderTarget::Dx12, "dx12");
}

// Create the real native pipelines and material groups without compiling a project
// or touching the installed shader library. No window, swapchain or timed loop.
#[cfg(all(windows, feature = "city-gpu"))]
#[test]
#[ignore = "requires a Windows Vulkan adapter"]
fn native_material_bindings() {
    use falx_runtime::{
        fileloader::{
            cooked::{
                CookedAsset, CookedPixelFormat, CookedTextureDimension, TextureAsset, TextureMip,
            },
            shader::Stage,
            uid::ResourceKind,
        },
        foundation::tasks::block_on,
        render::{
            material::DynamicMaterial,
            resource::GpuResourceCache,
            shader::{PbrShaders, PipelineCache},
        },
        scene::AssetStore,
        wgpu_backend::WgpuDevice,
    };
    use std::sync::Arc;

    let lib = compile(ShaderTarget::Vulkan, "vulkan");
    // SAFETY: only native stages freshly compiled from the built-in source above.
    let shaders = unsafe { PbrShaders::embedded_native(&lib) };
    let index = ShaderIndex::build(&lib);
    let lit = &lib.shaders[0];
    let device = block_on(WgpuDevice::vulkan_headless()).unwrap();
    let mut pipelines = PipelineCache::default();
    let mut resources = GpuResourceCache::default();
    resources.ensure_device(&device).unwrap();
    let store = AssetStore::default();
    store.register_shader_library(&lib);
    for t in &lit.layout.textures {
        let uid = AssetUid::deterministic("gltf-mask", &t.name);
        store.upsert_texture(
            uid,
            Arc::new(TextureAsset {
                width: 2,
                height: 1,
                layers: 1,
                dimension: CookedTextureDimension::D2,
                format: if t.expected_srgb {
                    CookedPixelFormat::Rgba8UnormSrgb
                } else {
                    CookedPixelFormat::Rgba8Unorm
                },
                sampler: Default::default(),
                mips: vec![TextureMip {
                    width: 2,
                    height: 1,
                    data: vec![0, 255, 128, 255, 255, 0, 128, 255],
                }],
            }),
        );
    }
    let mut sizes = std::collections::BTreeSet::new();
    let mut changed = 0;
    let mut cases = Vec::new();
    for (i, v) in lit.variants.iter().enumerate() {
        let pass = match v.pass.as_str() {
            "forward" => PassTag::Forward,
            "gbuffer" if v.values.get("USE_TRANSMISSION") != Some(&Bool(true)) => PassTag::Deferred,
            _ => continue,
        };
        cases.push((i, pass, material(lit, v)));
    }
    // Optionally feed actual pre-change, mapless DefaultLit .fcook files through
    // the same pipeline lookup and material heap as the synthetic cases.
    if let Some(paths) = std::env::var_os("FALX_GLTF_MAPLESS_FCOOK") {
        let index = cases
            .iter()
            .find(|(_, pass, m)| {
                *pass == PassTag::Forward
                    && m.textures.is_empty()
                    && !m.is_transmissive()
                    && !m.keywords.contains_key("SHADING_MODEL")
            })
            .unwrap()
            .0;
        for path in std::env::split_paths(&paths) {
            let bytes = std::fs::read(&path).unwrap();
            let CookedAsset::Material(old) =
                CookedAsset::decode(ResourceKind::Material, &bytes).unwrap()
            else {
                panic!("expected a cooked material")
            };
            assert_eq!(old.shader_uid, lit.uid);
            assert!(old.textures.is_empty() && !old.keywords.contains_key(EXT));
            println!("mapless legacy material {}", path.display());
            cases.push((index, PassTag::Forward, old));
        }
    }
    for (case_id, (i, pass, mat)) in cases.into_iter().enumerate() {
        let key = index
            .resolve_pass_v2(
                mat.shader_uid,
                pass,
                &mat.keywords,
                mat.render_state,
                false,
                pass == PassTag::Deferred,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(usize::from(key.variant_idx), i);
        let pipe = pipelines
            .get_or_create(&device, shaders, key, &resources.fallbacks().empty_layout)
            .unwrap();
        let images = pipe
            .bindings(1)
            .iter()
            .filter(|b| is_sampled_texture_kind(b.kind))
            .count();
        let total = pipe
            .group_bindings
            .iter()
            .flatten()
            .filter(|b| b.stages.contains(&Stage::Fragment) && is_sampled_texture_kind(b.kind))
            .count();
        assert!(images <= 8 && total <= 16);
        assert_eq!(images, mat.textures.len());
        if pass == PassTag::Forward {
            assert_eq!(total, 8 + images);
            sizes.insert(images);
        }
        let uid = AssetUid::deterministic("gltf-instance", &case_id.to_string());
        store.upsert_material(uid, Arc::new(mat.clone()));
        let mut instance = DynamicMaterial::from_asset(&store, uid).unwrap();
        let mut bind = |id| {
            resources
                .material_v2_group(
                    &device,
                    &store,
                    id,
                    &lit.layout,
                    pipe.layout(1).unwrap(),
                    pipe.bindings(1),
                )
                .unwrap()
                .0
        };
        let original = bind(instance.uid());
        // Dynamic edits do not compile keywords. Even stale overrides for all
        // ten declarations must leave the current variant's group unchanged.
        for t in &lit.layout.textures {
            if !mat.textures.contains_key(&t.name) {
                let image = AssetUid::deterministic("gltf-mask", &t.name);
                instance.set_texture(&store, &t.name, Some(image)).unwrap();
            }
        }
        assert_eq!(instance.material().textures.len(), 10);
        assert_eq!(instance.material().keywords, mat.keywords);
        assert!(bind(instance.uid()).same_resource(&original));
        for slot in SLOTS {
            let Some(&Some(texture)) = mat.textures.get(slot) else {
                continue;
            };
            instance.set_texture(&store, slot, None).unwrap();
            assert_eq!(instance.material().keywords[EXT], Bool(true));
            assert_eq!(
                instance.material().effective_compile_key,
                mat.effective_compile_key
            );
            assert!(!bind(instance.uid()).same_resource(&original));
            instance.set_texture(&store, slot, Some(texture)).unwrap();
            assert!(bind(instance.uid()).same_resource(&original));
            changed += 1;
        }
    }
    assert_eq!(sizes, std::collections::BTreeSet::from([0, 2, 4, 6, 8]));
    assert!(changed >= 4);
    println!(
        "{}: {} native pipelines, forward texture counts {sizes:?}, {changed} unbind/restore checks",
        device.adapter_name(),
        pipelines.len()
    );
}
