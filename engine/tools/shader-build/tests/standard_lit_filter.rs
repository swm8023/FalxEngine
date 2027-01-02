//! Exercise StandardLit through the actual specializer, backend and material lookup.
use falx_runtime::fileloader::{
    material_v2::{MaterialBlendMode, MaterialRenderState},
    shader::{Stage, VariantValue},
    shader_v2::{ShaderEntry, StageBlobPayload, effective_layout_groups_v2},
};
use falx_runtime::render::{features::ShaderIndex, scene_draw::PassTag};
use falx_shader_build::{ProjectSources, ShaderCompileRequestV2, ShaderTarget, build_library_v2};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const FILTER: &str = "USE_ANISOTROPIC_FILTER";
const LINEAR: u32 = 13;
const ANISO: u32 = 16;
const BASE_MAPS: [&str; 6] = [
    "base_color_map",
    "normal_map",
    "metallic_roughness_map",
    "occlusion_map",
    "emissive_map",
    "detail_map",
];

// Inspect the emitted WGSL's texture/sampler pairs, including calls through helper
// functions. The emissive atlas is the only extra pair when filtering is enabled.
fn check_samples(wgsl: &str, shader: &ShaderEntry, surface: bool, sampler: u32) {
    let module = naga::front::wgsl::parse_str(wgsl).unwrap();
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    let mut actual = BTreeSet::new();
    for pair in &info.get_entry_point(0).sampling_set {
        let tex = module.global_variables[pair.image].binding.unwrap();
        if tex.group == 1 {
            let filter = module.global_variables[pair.sampler].binding.unwrap();
            assert_eq!(filter.group, 0);
            actual.insert((tex.binding, filter.binding));
        }
    }
    let mut expected = BTreeSet::new();
    // Extra declarations must never expand a legacy material's sampled set.
    let names = if surface {
        &BASE_MAPS[..]
    } else {
        &BASE_MAPS[..1]
    };
    for &name in names {
        let tex = shader
            .layout
            .textures
            .iter()
            .find(|t| t.name == name)
            .unwrap();
        expected.insert((tex.binding, sampler));
        if name == "emissive_map" {
            expected.insert((tex.binding, LINEAR));
        }
    }
    assert_eq!(actual, expected, "{}", module.entry_points[0].name);

    // Specular AA must measure each row/column of the pixel quad, even on
    // backends where the default derivative is coarse. Ignore vec2 UV gradients.
    if surface {
        use naga::{DerivativeAxis as Axis, DerivativeControl::Fine, Expression, TypeInner};
        let mut normal_gradients = BTreeSet::new();
        for (handle, function) in module.functions.iter() {
            for (_, expression) in function.expressions.iter() {
                let Expression::Derivative { axis, ctrl, expr } = *expression else {
                    continue;
                };
                if let TypeInner::Vector {
                    size: naga::VectorSize::Tri,
                    ..
                } = info[handle][expr].ty.inner_with(&module.types)
                {
                    normal_gradients.insert((axis, ctrl));
                }
            }
        }
        assert_eq!(
            normal_gradients,
            BTreeSet::from([(Axis::X, Fine), (Axis::Y, Fine)]),
            "{} normal derivatives",
            module.entry_points[0].name
        );
    }
}

#[test]
fn standard_lit_filter_is_opt_in_and_matches_masked_geometry() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut req = ShaderCompileRequestV2::default_only("engine/surface/lit.shader.toml");
    req.variant_sets
        .push(BTreeMap::from([(FILTER.into(), VariantValue::Bool(true))]));
    let legacy = BTreeMap::from([
        ("USE_ALPHA_MASK".into(), VariantValue::Bool(true)),
        ("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(true)),
        ("USE_NORMAL_MAP".into(), VariantValue::Bool(true)),
        ("USE_MR_MAP".into(), VariantValue::Bool(true)),
        ("USE_DETAIL_MAP".into(), VariantValue::Bool(true)),
        ("AO_SOURCE".into(), VariantValue::Int(2)),
        ("USE_EMISSIVE_MAP".into(), VariantValue::Bool(true)),
    ]);
    let mut off = legacy.clone();
    off.insert(FILTER.into(), VariantValue::Bool(false));
    let mut on = legacy.clone();
    on.insert(FILTER.into(), VariantValue::Bool(true));
    req.variant_sets
        .extend([legacy.clone(), off.clone(), on.clone()]);
    let mask = MaterialRenderState {
        blend: MaterialBlendMode::Mask,
        ..Default::default()
    };

    for target in [ShaderTarget::Web, ShaderTarget::Vulkan] {
        let lib = build_library_v2(
            &root,
            &ProjectSources::new(),
            std::slice::from_ref(&req),
            target,
            true,
        )
        .unwrap_or_else(|e| panic!("{target:?} StandardLit: {e}"));
        let shader = &lib.shaders[0];
        let ui = lib.ui_schema_by_uid(shader.uid).unwrap();
        let filter = ui.keywords.iter().find(|k| k.name == FILTER).unwrap();
        assert!(!filter.hidden && !filter.locked_for_children);
        assert_eq!(filter.default_value, VariantValue::Bool(false));
        assert_eq!(shader.default_keywords[FILTER], filter.default_value);
        assert_eq!(shader.layout.textures.len(), 10);
        assert!(
            shader.layout.textures[..6]
                .iter()
                .map(|t| t.name.as_str())
                .eq(BASE_MAPS)
        );
        assert!(shader.layout.samplers.is_empty());

        // ShaderIndex uses a u16 variant index across all passes. Bound the full
        // product without compiling it. The two engine-only switches are bools.
        let upper_bound: usize = shader
            .inferred_pass_keywords
            .values()
            .map(|scope| {
                scope
                    .iter()
                    .map(|name| match name.as_str() {
                        "USE_ALPHA_MASK" | "USE_PLANAR_CLIP" => 2,
                        _ => ui
                            .keywords
                            .iter()
                            .find(|k| k.name == *name)
                            .unwrap()
                            .allowed_values
                            .len(),
                    })
                    .product::<usize>()
            })
            .sum();
        assert!(upper_bound <= usize::from(u16::MAX) + 1);
        let index = ShaderIndex::build(&lib);
        for (pass, tag) in [
            ("forward", PassTag::Forward),
            ("gbuffer", PassTag::Deferred),
            ("shadow", PassTag::ShadowMask),
            ("pre_depth", PassTag::PreDepth),
            ("velocity", PassTag::Velocity),
            ("planar", PassTag::PlanarDepth),
        ] {
            let variants: Vec<_> = shader.variants.iter().filter(|v| v.pass == pass).collect();
            // Omitted and explicit false collapse. Mapless variants share both stages.
            assert_eq!(variants.len(), 4, "{target:?} {pass}");
            let bare: Vec<_> = variants
                .iter()
                .filter(|v| v.capabilities.active_textures.is_empty())
                .collect();
            assert_eq!(bare.len(), 2, "{pass}");
            assert_eq!(bare[0].stages, bare[1].stages, "{pass}");
            let resolve = |keywords| {
                let key = index
                    .resolve_pass_v2(
                        shader.uid, tag, keywords, mask, false, true, None, None, false,
                    )
                    .unwrap()
                    .unwrap();
                &shader.variants[usize::from(key.variant_idx)]
            };
            let linear = resolve(&legacy);
            let aniso = resolve(&on);
            assert_eq!(linear.variant_key_hash, resolve(&off).variant_key_hash);
            assert_ne!(linear.variant_key_hash, aniso.variant_key_hash);
            assert_eq!(
                effective_layout_groups_v2(&linear.role, &linear.bindings),
                effective_layout_groups_v2(&aniso.role, &aniso.bindings)
            );
            let surface = matches!(tag, PassTag::Forward | PassTag::Deferred);
            for (variant, sampler) in [(linear, LINEAR), (aniso, ANISO)] {
                assert_eq!(variant.pass, pass);
                assert!(variant.capabilities.has_alpha_clip);
                assert_eq!(
                    variant.capabilities.active_textures.len(),
                    if surface { 6 } else { 1 }
                );
                let active: BTreeSet<_> = variant
                    .capabilities
                    .active_textures
                    .iter()
                    .map(|&i| shader.layout.textures[i as usize].name.as_str())
                    .collect();
                assert_eq!(
                    active,
                    if surface {
                        BTreeSet::from(BASE_MAPS)
                    } else {
                        BTreeSet::from(["base_color_map"])
                    }
                );
                let has = |slot| {
                    variant
                        .bindings
                        .iter()
                        .any(|b| b.group == 0 && b.binding == slot)
                };
                assert_eq!(has(ANISO), sampler == ANISO);
                assert_eq!(has(LINEAR), surface || sampler == LINEAR);
                let fs = variant
                    .stages
                    .iter()
                    .find(|s| s.kind == Stage::Fragment)
                    .unwrap();
                assert!(fs.constants.is_empty());
                match (&lib.blobs[fs.blob_index as usize].payload, target) {
                    (StageBlobPayload::Wgsl(code), ShaderTarget::Web) => {
                        check_samples(code, shader, surface, sampler)
                    }
                    (StageBlobPayload::Spirv(words), ShaderTarget::Vulkan) => {
                        assert_eq!(words[0], 0x0723_0203)
                    }
                    _ => panic!("unexpected {target:?} payload for {pass}"),
                }
            }
        }
        println!(
            "{target:?}: {} requested variants, {} unique blobs, {upper_bound} theoretical variants",
            shader.variants.len(),
            lib.blobs.len()
        );
    }
}
