use super::native::is_dxil;
use super::*;
use crate::{ENGINE_SHADER_DIR, workspace_root};
use falx_runtime::fileloader::shader::ShaderArtifact;
use std::{
    env, fs, process,
    time::{SystemTime, UNIX_EPOCH},
};

fn sources(files: &[(&str, &str)]) -> Sources {
    files
        .iter()
        .map(|&(name, content)| (name.to_owned(), content.as_bytes().to_vec()))
        .collect()
}

#[test]
fn shader_descriptors_reject_wgsl_source_files() {
    let files = sources(&[
        (
            "compute.shader.toml",
            "name = \"Compute\"\nsource = \"main.wgsl\"\n[passes.main]\nrole = \"compute\"\ncompute = \"main\"\n",
        ),
        ("main.wgsl", "@compute @workgroup_size(1) fn main() {}"),
    ]);
    let error = build_assets(
        workspace_root(),
        &files,
        &[ShaderRequest::new("compute.shader.toml")],
        ShaderTarget::Vulkan,
    )
    .expect_err("a .wgsl file is no longer a valid shader source")
    .to_string();
    assert!(error.contains("main.wgsl"), "{error}");
    assert!(error.contains(".wesl"), "{error}");
}

#[test]
fn wesl_links_project_and_engine_modules_and_tracks_transitive_changes() {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let engine_root = env::temp_dir().join(format!(
        "falx-wesl-link-{}-{}",
        process::id(),
        stamp.as_nanos()
    ));
    fs::create_dir(&engine_root).unwrap();
    let shader_dir = engine_root.join(ENGINE_SHADER_DIR);
    fs::create_dir_all(&shader_dir).unwrap();
    fs::write(
        shader_dir.join("lighting.wesl"),
        "fn light_value() -> u32 { return 23u; }\npublic fn sample_lighting() -> u32 { return light_value(); }",
    )
    .unwrap();
    let mut files = sources(&[
        (
            "compute.shader.toml",
            "name = \"Compute\"\nsource = \"main.wesl\"\n[passes.main]\nrole = \"compute\"\ncompute = \"main\"\n",
        ),
        (
            "main.wesl",
            r#"
import falx::lighting::sample_lighting;
import package::lib::sample::sample_value;

@group(0) @binding(0) var<storage, read_write> output: array<u32>;

@compute @workgroup_size(1)
fn main() {
    output[0] = sample_value();
    output[1] = sample_lighting();
}
"#,
        ),
        (
            "lib/sample.wesl",
            "import package::lib::value::VALUE;\nfn sample_value() -> u32 { return VALUE; }",
        ),
        ("lib/value.wesl", "const VALUE = 17u;"),
    ]);
    let requests = [ShaderRequest::new("compute.shader.toml")];
    let before = build_assets(&engine_root, &files, &requests, ShaderTarget::Vulkan);
    files.insert("lib/value.wesl".into(), b"const VALUE = 91u;".to_vec());
    let after = build_assets(&engine_root, &files, &requests, ShaderTarget::Vulkan);
    fs::remove_dir_all(&engine_root).unwrap();
    let before = before.unwrap();
    let after = after.unwrap();
    let dependencies = &before.dependencies["compute.shader.toml"];
    assert!(
        dependencies
            .iter()
            .any(|dependency| dependency.path == "engine/lighting.wesl")
    );
    assert!(
        dependencies
            .iter()
            .any(|dependency| dependency.path == "lib/sample.wesl")
    );
    let transitive_dependency = |library: &ShaderLibrary| {
        library.dependencies["compute.shader.toml"]
            .iter()
            .find(|dependency| dependency.path == "lib/value.wesl")
            .unwrap()
            .content_version
            .clone()
    };
    assert_ne!(
        transitive_dependency(&before),
        transitive_dependency(&after)
    );
    let ShaderArtifact::Spirv(before) = &before.variants[0].stages[0].artifact else {
        panic!("expected Vulkan shader bytecode");
    };
    let ShaderArtifact::Spirv(after) = &after.variants[0].stages[0].artifact else {
        panic!("expected Vulkan shader bytecode");
    };
    assert_ne!(before, after);
}

#[test]
fn shader_property_must_match_a_reflected_binding() {
    let shader_dir = workspace_root().join(ENGINE_SHADER_DIR);
    let mut manifest = std::fs::read_to_string(shader_dir.join("lit.shader.toml")).unwrap();
    manifest.push_str(
        r#"
[properties.broken_roughness]
type = "float"
default = 0.5
binding = "material.missing_roughness"
"#,
    );
    let lit = fs::read_to_string(shader_dir.join("lit.wesl")).unwrap();
    let lighting = fs::read_to_string(shader_dir.join("pbr_lighting.wesl")).unwrap();
    let common = fs::read_to_string(shader_dir.join("scene_common.wesl")).unwrap();
    let gbuffer = fs::read_to_string(shader_dir.join("gbuffer.wesl")).unwrap();
    let files = sources(&[
        ("custom.shader.toml", &manifest),
        ("lit.wesl", &lit),
        ("pbr_lighting.wesl", &lighting),
        ("scene_common.wesl", &common),
        ("gbuffer.wesl", &gbuffer),
    ]);
    let error = build_assets(
        workspace_root(),
        &files,
        &[ShaderRequest::new("custom.shader.toml")],
        ShaderTarget::Web,
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("custom.shader.toml: properties.broken_roughness: reflected binding material.missing_roughness"),
        "{error}"
    );
}

#[test]
fn material_dimensions_keep_actual_tuples_and_pipeline_modes() {
    let manifest: Manifest = toml::from_str(
        r#"
name = "test"
source = "test.wesl"
[variants.A]
source = "material"
values = [false, true]
default = false
[variants.B]
source = "material"
values = [false, true]
default = false
[variants.Q]
source = "render_pipeline"
values = [0, 1, 2]
default = 0
[passes.forward]
role = "forward_opaque"
vertex = "vs"
fragment = "fs"
variants = ["A", "B", "Q"]
pipeline_values = { Q = [0, 2] }
keep = [{ A = true, B = true, Q = 2 }]
"#,
    )
    .unwrap();
    let first = BTreeMap::from([("A".into(), VariantValue::Bool(true))]);
    let second = BTreeMap::from([("B".into(), VariantValue::Bool(true))]);
    let values = manifest.passes["forward"]
        .values("shader", &manifest.variants, &[&first, &second])
        .unwrap();
    assert_eq!(values.len(), 5);
    assert!(
        values
            .iter()
            .all(|value| value["Q"] != VariantValue::Int(1))
    );
    assert!(!values.contains(&BTreeMap::from([
        ("A".into(), VariantValue::Bool(true)),
        ("B".into(), VariantValue::Bool(true)),
        ("Q".into(), VariantValue::Int(0))
    ])));
}

fn spirv_has_discard(words: &[u32]) -> bool {
    const OP_DEMOTE_TO_HELPER_INVOCATION: u16 = 238;
    const OP_KILL: u16 = 252;
    let mut i = 5;
    while i < words.len() {
        let word_count = (words[i] >> 16) as usize;
        let opcode = (words[i] & 0xFFFF) as u16;
        if word_count == 0 {
            break;
        }
        if opcode == OP_KILL || opcode == OP_DEMOTE_TO_HELPER_INVOCATION {
            return true;
        }
        i += word_count;
    }
    false
}

#[test]
fn built_in_lit_reflects_layout_and_keeps_requested_variant() {
    let files = Sources::new();
    let mut material = material_defaults(workspace_root(), &files, "lit.shader.toml").unwrap();
    assert_eq!(material.roughness, 0.5);
    material.base_color_texture = Some("color.png".into());
    let request = material_request(workspace_root(), &files, &material).unwrap();
    assert!(
        !request.material.contains_key("USE_BASE_COLOR_TEXTURE"),
        "built-in lit must no longer declare USE_BASE_COLOR_TEXTURE"
    );
    let mut mask_request = ShaderRequest::new("lit.shader.toml");
    mask_request
        .material
        .insert("USE_ALPHA_MASK".into(), VariantValue::Bool(true));

    let library = build_assets(
        workspace_root(),
        &files,
        &[request.clone(), mask_request.clone(), ShaderRequest::new("tone-map.shader.toml")],
        ShaderTarget::Web,
    )
    .unwrap();
    assert_eq!(library.variants.len(), 9);
    assert_eq!(library.sources.len(), 2);
    let primary = |masked| {
        BTreeMap::from([
            ("USE_ALPHA_MASK".into(), VariantValue::Bool(masked)),
            ("USE_PLANAR_CLIP".into(), VariantValue::Bool(false)),
        ])
    };
    let variant = library
        .find("lit.shader.toml", "forward", &primary(false))
        .unwrap();
    assert_eq!(
        variant.stages[0]
            .inputs
            .iter()
            .map(|input| input.location)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3, 4, 5, 6, 7]
    );
    assert_eq!(variant.stages[0].inputs[7].ty, "vec2<u32>");
    let materials = variant
        .bindings
        .iter()
        .find(|b| b.name == "materials")
        .unwrap();
    assert_eq!(materials.group, 1);
    assert_eq!(materials.binding, 0);
    assert_eq!(materials.kind, BindingKind::Storage { read_only: true });
    assert_eq!(materials.minimum_size, Some(816));
    assert!(
        materials
            .fields
            .iter()
            .any(|f| f.name == "map_uv" && f.offset == 240)
    );
    assert!(variant.bindings.iter().any(|b| b.name == "layer_texels"
        && b.group == 1
        && b.binding == 8
        && b.kind == BindingKind::Storage { read_only: true }));
    let objects = variant
        .bindings
        .iter()
        .find(|b| b.name == "objects")
        .unwrap();
    assert_eq!(objects.group, 2);
    assert_eq!(objects.binding, 0);
    assert_eq!(objects.kind, BindingKind::Storage { read_only: true });
    assert_eq!(objects.minimum_size, Some(272));
    for field in [
        "previous_model",
        "flags",
        "planar_receiver_plane",
        "planar_receiver_transform",
    ] {
        assert!(
            objects.fields.iter().any(|f| f.name == field),
            "missing unified Object field {field}"
        );
    }
    for (name, expected_group) in [
        ("view", 0u32),
        ("shadow_map", 0),
        ("screen_ao", 0),
        ("detail_texture", 1),
        ("lightmap", 2),
        ("planar_color", 2),
    ] {
        assert!(
            variant
                .bindings
                .iter()
                .any(|b| b.name == name && b.group == expected_group),
            "expected {name} in @group({expected_group})"
        );
    }
    assert!(variant.stages[0].constants.is_empty());
    assert_eq!(variant.stages[1].constants.len(), 2);
    for name in ["USE_ALPHA_MASK", "USE_PLANAR_CLIP"] {
        assert!(variant.stages[1].constants.contains(&(name.into(), 0.0)));
    }
    assert!(
        variant
            .bindings
            .iter()
            .any(|b| b.kind == BindingKind::DepthTexture2D)
    );
    assert!(
        variant
            .bindings
            .iter()
            .any(|b| b.kind == BindingKind::ComparisonSampler)
    );
    assert!(
        variant
            .bindings
            .iter()
            .any(|b| b.kind == BindingKind::TextureCube)
    );
    assert_eq!(
        ShaderLibrary::decode(&library.encode().unwrap())
            .unwrap()
            .variants
            .len(),
        9
    );

    // Verify Early-Z guarantee in Vulkan SPIR-V: opaque has zero discard, mask has discard.
    let vk_lib = build_assets(
        workspace_root(),
        &files,
        &[request, mask_request],
        ShaderTarget::Vulkan,
    )
    .unwrap();
    let opaque_fs = &vk_lib
        .find("lit.shader.toml", "forward", &primary(false))
        .unwrap()
        .stages[1];
    let ShaderArtifact::Spirv(opaque_words) = &opaque_fs.artifact else {
        panic!("expected SPIR-V");
    };
    assert!(
        !spirv_has_discard(opaque_words),
        "primary opaque lit fragment shader must contain zero discard instructions for Early-Z"
    );
    let mask_fs = &vk_lib
        .find("lit.shader.toml", "forward", &primary(true))
        .unwrap()
        .stages[1];
    let ShaderArtifact::Spirv(mask_words) = &mask_fs.artifact else {
        panic!("expected SPIR-V");
    };
    assert!(
        spirv_has_discard(mask_words),
        "USE_ALPHA_MASK=true lit fragment shader must preserve cutout discard"
    );
}

#[test]
fn reflected_compute_layout_compiles_sparse_subgroup_bindings_to_spirv() {
    let files = sources(&[
        (
            "test.shader.toml",
            r#"
name = "Compute"
source = "test.wesl"
[passes.compute]
role = "compute"
compute = "main"
"#,
        ),
        (
            "test.wesl",
            "@group(1) @binding(5) var<storage, read_write> output: array<u32>; @compute @workgroup_size(1) fn main() { output[0] = 42u; }",
        ),
    ]);
    let library = build_assets(
        Path::new("."),
        &files,
        &[ShaderRequest::new("test.shader.toml")],
        ShaderTarget::Vulkan,
    )
    .unwrap();
    let variant = &library.variants[0];
    assert_eq!(variant.bindings[0].binding, 5);
    assert_eq!(
        variant.bindings[0].kind,
        BindingKind::Storage { read_only: false }
    );
    assert_eq!(variant.stages[0].workgroup_size, [1, 1, 1]);
    let ShaderArtifact::Spirv(words) = &variant.stages[0].artifact else {
        panic!("expected SPIR-V");
    };
    assert_eq!(words[0], 0x0723_0203);
    let decorations = words[5..]
        .windows(4)
        .filter_map(|inst| (inst[0] == (4 << 16 | 71)).then_some((inst[2], inst[3])))
        .collect::<Vec<_>>();
    assert!(
        decorations.contains(&(34, 1)) && decorations.contains(&(33, 0)),
        "{decorations:?}"
    );
}

#[test]
fn lit_and_tone_map_compile_for_android() {
    native_builtins(ShaderTarget::Vulkan);
}

#[test]
#[ignore = "requires DXC from the Windows SDK or FALX_DXC"]
fn lit_and_tone_map_compile_for_dx12() {
    native_builtins(ShaderTarget::Dx12);
}

fn native_builtins(target: ShaderTarget) {
    let sources = Sources::new();
    let mut textured = material_defaults(workspace_root(), &sources, "lit.shader.toml").unwrap();
    textured.base_color_texture = Some("color.png".into());
    let mut lit_mask = ShaderRequest::new("lit.shader.toml");
    lit_mask
        .material
        .insert("USE_ALPHA_MASK".into(), VariantValue::Bool(true));
    let requests = [
        ShaderRequest::new("lit.shader.toml"),
        material_request(workspace_root(), &sources, &textured).unwrap(),
        lit_mask,
        ShaderRequest::new("shadow.shader.toml"),
        ShaderRequest::new("velocity.shader.toml"),
        ShaderRequest::new("light_tiles.shader.toml"),
        ShaderRequest::new("skybox.shader.toml"),
        ShaderRequest::new("tone-map.shader.toml"),
    ];
    let library = build_assets(workspace_root(), &sources, &requests, target).unwrap();
    // 4 forward + 2 deferred + 1 lighting + tiles + 2 shadow + 6 depth/velocity + skybox + 2 tone-map.
    assert_eq!(library.variants.len(), 19);
    assert!(library.sources.is_empty());
    for stage in library.variants.iter().flat_map(|variant| &variant.stages) {
        assert!(stage.constants.is_empty());
        match &stage.artifact {
            ShaderArtifact::Dxil(bytes) if target == ShaderTarget::Dx12 => {
                assert!(is_dxil(bytes))
            }
            ShaderArtifact::Spirv(words) if target == ShaderTarget::Vulkan => {
                assert_eq!(words[0], 0x0723_0203)
            }
            _ => panic!("unexpected shader artifact for {target:?}"),
        }
    }
}

#[test]
fn post_processing_passes_compile_for_web_and_vulkan() {
    post_processing_library(ShaderTarget::Web);
    post_processing_library(ShaderTarget::Vulkan);
}

#[test]
#[ignore = "requires DXC from the Windows SDK or FALX_DXC"]
fn post_processing_passes_compile_for_dx12() {
    post_processing_library(ShaderTarget::Dx12);
}

#[test]
fn skinning_compute_shader_compiles_for_web_and_vulkan() {
    skinning_library(ShaderTarget::Web);
    skinning_library(ShaderTarget::Vulkan);
}

#[test]
#[ignore = "requires DXC from the Windows SDK or FALX_DXC"]
fn skinning_compute_shader_compiles_for_dx12() {
    skinning_library(ShaderTarget::Dx12);
}

fn skinning_library(target: ShaderTarget) {
    let library = build_assets(
        workspace_root(),
        &Sources::new(),
        &[ShaderRequest::new("engine/skinning.shader.toml")],
        target,
    )
    .unwrap();
    let variant = library
        .variants
        .iter()
        .find(|v| v.role == "skinning")
        .expect("missing skinning variant");
    assert_eq!(variant.bindings.len(), 4);
    assert_eq!(variant.stages.len(), 1);
    let stage = &variant.stages[0];
    assert_eq!(stage.kind, Stage::Compute);
    assert_eq!(stage.entry, "skin_main");
    assert_eq!(stage.workgroup_size, [64, 1, 1]);
    match &stage.artifact {
        ShaderArtifact::Wgsl(_) if target == ShaderTarget::Web => {}
        ShaderArtifact::Dxil(bytes) if target == ShaderTarget::Dx12 => assert!(is_dxil(bytes)),
        ShaderArtifact::Spirv(words) if target == ShaderTarget::Vulkan => {
            assert_eq!(words[0], 0x0723_0203)
        }
        other => panic!("unexpected skinning artifact for {target:?}: {other:?}"),
    }
}

fn post_processing_library(target: ShaderTarget) {
    let library = build_assets(
        workspace_root(),
        &Sources::new(),
        &[ShaderRequest::new("post.shader.toml")],
        target,
    )
    .unwrap();
    for role in [
        "opaque_snapshot",
        "post_ao",
        "post_denoise",
        "post_exterior",
        "post_scatter",
        "post_fog",
        "post_dust",
        "post_taa",
        "post_histogram",
        "post_adapt",
        "post_lens",
        "post_bokeh",
        "post_dof",
        "post_motion",
        "post_bright",
        "post_down",
        "post_up",
        "post_moments",
        "post_guided",
        "post_color",
        "post_final",
    ] {
        let pass = library.variants.iter().find(|v| v.role == role).unwrap();
        assert_eq!(pass.stages.len(), 2);
        if let Some(params) = pass.bindings.iter().find(|b| b.name == "post") {
            assert_eq!(params.minimum_size, Some(720), "{role} uniform layout");
        }
    }
}

#[test]
fn deferred_lit_separates_velocity_and_shares_tiles_with_transparent_forward() {
    let lit = ShaderRequest::new("engine/lit.shader.toml");
    let mut mask = ShaderRequest::new("engine/lit.shader.toml");
    mask.material
        .insert("USE_ALPHA_MASK".into(), VariantValue::Bool(true));
    let lib = build_assets(
        workspace_root(),
        &Sources::new(),
        &[lit, mask],
        ShaderTarget::Web,
    )
    .unwrap();
    let variants: Vec<_> = lib
        .variants
        .iter()
        .filter(|v| v.role == "deferred")
        .collect();
    assert_eq!(
        variants.len(),
        2,
        "expected Opaque and Mask geometry passes"
    );
    for masked in [false, true] {
        let v = variants
            .iter()
            .find(|v| v.values.get("USE_ALPHA_MASK") == Some(&VariantValue::Bool(masked)))
            .unwrap();
        let names: Vec<_> = v.bindings.iter().map(|b| b.name.as_str()).collect();
        assert!(names.contains(&"materials") && names.contains(&"objects"));
        assert!(!names.contains(&"reflection_velocity") && !names.contains(&"shadow_map"));
        let groups =
            falx_runtime::fileloader::shader::effective_layout_groups(&v.role, &v.bindings);
        assert_eq!(groups[0].len(), 4);
        assert_eq!(groups[2].len(), 2);
        assert!(!names.contains(&"planar_color"));
        assert!(!v.depth_write);
    }
    assert_eq!(
        lib.variants
            .iter()
            .filter(|v| v.role == "deferred_layered" || v.role == "tiled_lighting_layered")
            .count(),
        0,
        "6-RT layered deferred variants must be removed"
    );
    let lighting = lib
        .variants
        .iter()
        .find(|v| v.role == "tiled_lighting")
        .unwrap();
    let textures = lighting
        .bindings
        .iter()
        .filter(|b| {
            matches!(
                b.kind,
                BindingKind::Texture2D | BindingKind::DepthTexture2D | BindingKind::TextureCube
            )
        })
        .count();
    assert_eq!(textures, 16);
    let lighting_names: Vec<_> = lighting.bindings.iter().map(|b| b.name.as_str()).collect();
    for expected in ["gb_a", "gb_b", "gb_c", "gb_d", "planar_receivers", "light_tiles"] {
        assert!(
            lighting_names.contains(&expected),
            "tiled_lighting missing {expected}"
        );
    }
    for removed in ["lit_objects", "lit_materials", "gb_spec_sheen", "gb_coat_fiber"] {
        assert!(
            !lighting_names.contains(&removed),
            "tiled_lighting must not bind removed {removed}"
        );
    }
    for role in ["forward_opaque", "tiled_lighting"] {
        let v = lib.variants.iter().find(|v| v.role == role).unwrap();
        assert!(v.bindings.iter().any(|b| b.name == "light_tiles"));
    }
    let tiles = build_assets(
        workspace_root(),
        &Sources::new(),
        &[ShaderRequest::new("engine/light_tiles.shader.toml")],
        ShaderTarget::Web,
    )
    .unwrap();
    let tile = tiles
        .variants
        .iter()
        .find(|v| v.role == "build_light_tiles")
        .unwrap();
    assert_eq!(tile.stages[0].kind, Stage::Compute);
    assert!(tile.bindings.iter().any(|b| b.name == "depth"));
}

#[test]
fn planar_depth_and_forward_select_clip_independently_of_alpha_test() {
    use falx_runtime::{
        fileloader::{
            cooked::AlphaMode,
            shader::{
                CanonicalPassKind, MaterialAbi, ObjectAbi, detect_geometry_abi,
                effective_layout_groups,
            },
            uid::AssetUid,
        },
        render::{features::ShaderIndex, scene_draw::PassTag},
    };
    let mut mask = ShaderRequest::new("engine/lit.shader.toml");
    mask.material
        .insert("USE_ALPHA_MASK".into(), VariantValue::Bool(true));
    let requests = [
        ShaderRequest::new("engine/lit.shader.toml"),
        mask,
        ShaderRequest::new("engine/shadow.shader.toml"),
        ShaderRequest::new("engine/velocity.shader.toml"),
    ];
    let lib = build_assets(
        workspace_root(),
        &Sources::new(),
        &requests,
        ShaderTarget::Vulkan,
    )
    .unwrap();
    let index = ShaderIndex::build(&lib);
    let uid = AssetUid::deterministic("falx.test", "/missing/use_builtin");
    for (alpha, masked) in [(AlphaMode::Opaque, false), (AlphaMode::Mask, true)] {
        for (pass, family, clipped) in [
            (PassTag::PlanarDepth, CanonicalPassKind::PrePass, true),
            (PassTag::PreDepth, CanonicalPassKind::PrePass, false),
            (PassTag::Velocity, CanonicalPassKind::PrePass, false),
            (PassTag::ShadowDepth, CanonicalPassKind::Shadow, false),
        ] {
            let key = index
                .resolve_pass(uid, pass, true, alpha, false, false, None, None, false)
                .unwrap()
                .unwrap();
            let v = &lib.variants[key.variant];
            let material = if masked {
                MaterialAbi::StorageCutout
            } else {
                MaterialAbi::None
            };
            assert_eq!(
                detect_geometry_abi(&v.role, &v.bindings),
                (Some(family), material, ObjectAbi::StorageMinimal),
                "{pass:?} {alpha:?}"
            );
            let layout = effective_layout_groups(&v.role, &v.bindings);
            assert_eq!(layout[1].is_empty(), !masked);
            if !masked {
                assert_eq!(
                    v.stages[0]
                        .inputs
                        .iter()
                        .map(|i| i.location)
                        .collect::<Vec<_>>(),
                    [0, 7]
                );
            }
            if clipped {
                assert_eq!(v.shader, "engine/velocity.shader.toml");
                assert_eq!(layout[0][0].name, "geometry");
                assert_eq!(
                    v.bindings
                        .iter()
                        .find(|b| b.group == 0)
                        .unwrap()
                        .minimum_size,
                    Some(80)
                );
            }
            let discarded = v.stages.iter().filter(|s| s.kind == Stage::Fragment).any(
                |s| matches!(&s.artifact, ShaderArtifact::Spirv(words) if spirv_has_discard(words)),
            );
            assert_eq!(discarded, clipped || masked, "{pass:?} {alpha:?}");
        }
    }
    for alpha in [
        AlphaMode::Opaque,
        AlphaMode::Mask,
        AlphaMode::Blend,
        AlphaMode::Additive,
    ] {
        let masked = alpha == AlphaMode::Mask;
        for clip in [false, true] {
            let key = index.forward(uid, true, alpha, false, clip).unwrap();
            let v = &lib.variants[key.variant];
            assert_eq!(v.values["USE_ALPHA_MASK"], VariantValue::Bool(masked));
            assert_eq!(v.values["USE_PLANAR_CLIP"], VariantValue::Bool(clip));
            let ShaderArtifact::Spirv(words) = &v.stages[1].artifact else {
                panic!("expected SPIR-V")
            };
            assert_eq!(spirv_has_discard(words), masked || clip);
        }
    }
}

#[test]
fn shadow_and_velocity_use_three_group_layout_without_per_draw_mask_uniform() {
    let library = build_assets(
        workspace_root(),
        &Sources::new(),
        &[
            ShaderRequest::new("shadow.shader.toml"),
            ShaderRequest::new("velocity.shader.toml"),
        ],
        ShaderTarget::Vulkan,
    )
    .unwrap();
    let shadow_depth = library
        .variants
        .iter()
        .find(|v| v.role == "shadow_depth")
        .unwrap();
    assert!(
        shadow_depth
            .bindings
            .iter()
            .any(|b| b.name == "shadow" && b.group == 0)
    );
    assert!(shadow_depth.bindings.iter().any(|b| b.name == "objects"
        && b.group == 2
        && b.binding == 0
        && b.kind == BindingKind::Storage { read_only: true }));
    assert!(!shadow_depth.bindings.iter().any(|b| b.group == 1));
    assert!(shadow_depth.stages[0]
        .inputs
        .iter()
        .any(|i| i.location == 7 && i.ty == "vec2<u32>"));

    let shadow_mask = library
        .variants
        .iter()
        .find(|v| v.role == "shadow_mask")
        .unwrap();
    assert!(shadow_mask.bindings.iter().any(|b| b.name == "materials"
        && b.group == 1
        && b.binding == 0
        && b.kind == BindingKind::Storage { read_only: true }));
    assert!(shadow_mask.bindings.iter().any(|b| b.name == "objects"
        && b.group == 2
        && b.binding == 0
        && b.kind == BindingKind::Storage { read_only: true }));
    assert!(shadow_mask.stages[0]
        .inputs
        .iter()
        .any(|i| i.location == 7 && i.ty == "vec2<u32>"));

    // Pre-depth opaque: vertex-only, zero @group(1), zero discard.
    let pre_depth_opaque = library
        .variants
        .iter()
        .find(|v| v.role == "pre_depth_opaque")
        .unwrap();
    assert_eq!(pre_depth_opaque.stages.len(), 1);
    assert!(!pre_depth_opaque.bindings.iter().any(|b| b.group == 1));
    assert!(pre_depth_opaque.bindings.iter().any(|b| b.name == "geometry" && b.group == 0));
    assert!(pre_depth_opaque.bindings.iter().any(|b| b.name == "objects"
        && b.group == 2
        && b.binding == 0
        && b.kind == BindingKind::Storage { read_only: true }));

    // Pre-depth mask: binds @group(1) materials + albedo + linear_sampler and discards.
    let pre_depth_mask = library
        .variants
        .iter()
        .find(|v| v.role == "pre_depth_mask")
        .unwrap();
    assert_eq!(pre_depth_mask.stages.len(), 2);
    assert!(pre_depth_mask.bindings.iter().any(|b| b.name == "materials"
        && b.group == 1
        && b.kind == BindingKind::Storage { read_only: true }));
    let ShaderArtifact::Spirv(pre_mask_words) = &pre_depth_mask.stages[1].artifact else {
        panic!("expected SPIR-V");
    };
    assert!(spirv_has_discard(pre_mask_words));

    // Velocity opaque: zero @group(1), zero discard in fragment SPIR-V.
    let velocity_opaque = library
        .variants
        .iter()
        .find(|v| v.role == "velocity_opaque")
        .unwrap();
    assert_eq!(velocity_opaque.stages.len(), 2);
    assert!(!velocity_opaque.bindings.iter().any(|b| b.group == 1));
    assert!(velocity_opaque.bindings.iter().any(|b| b.name == "geometry" && b.group == 0));
    assert!(velocity_opaque.bindings.iter().any(|b| b.name == "objects"
        && b.group == 2
        && b.binding == 0
        && b.kind == BindingKind::Storage { read_only: true }));
    let ShaderArtifact::Spirv(vel_opaque_words) = &velocity_opaque.stages[1].artifact else {
        panic!("expected SPIR-V");
    };
    assert!(
        !spirv_has_discard(vel_opaque_words),
        "velocity_opaque must not emit discard instructions"
    );

    // Velocity mask: binds @group(1) materials and discards.
    let velocity_mask = library
        .variants
        .iter()
        .find(|v| v.role == "velocity_mask")
        .unwrap();
    assert!(velocity_mask.bindings.iter().any(|b| b.name == "materials"
        && b.group == 1
        && b.kind == BindingKind::Storage { read_only: true }));
    assert!(velocity_mask.bindings.iter().any(|b| b.name == "objects"
        && b.group == 2
        && b.binding == 0
        && b.kind == BindingKind::Storage { read_only: true }));
    let ShaderArtifact::Spirv(vel_mask_words) = &velocity_mask.stages[1].artifact else {
        panic!("expected SPIR-V");
    };
    assert!(spirv_has_discard(vel_mask_words));
    assert!(
        !velocity_mask.bindings.iter().any(|b| b.name == "mask"),
        "velocity must read flags from Object/Material instead of a per-draw mask uniform"
    );
}

#[test]
fn canonical_register_mapping_aligns_subset_custom_forward_shader_with_lit() {
    use falx_runtime::fileloader::shader::{
        CanonicalPassKind, MaterialAbi, ObjectAbi, detect_geometry_abi, effective_layout_groups,
    };

    let manifest = r#"
name = "SubsetCustom"
source = "subset.wesl"
[properties.base_color]
type = "color"
default = [1.0, 1.0, 1.0, 1.0]
binding = "materials.base_color"
[properties.metallic]
type = "float"
default = 0.0
binding = "materials.metallic"
[properties.roughness]
type = "float"
default = 0.5
binding = "materials.roughness"
[passes.forward]
role = "forward_opaque"
vertex = "vs"
fragment = "fs"
cull = "back"
depth_write = true
"#;
    let wesl = r#"
import falx::scene_common::{View, Object, Material, transform_world_position};
@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(7) var screen_ao: texture_2d<f32>;
@group(1) @binding(0) var<storage, read> materials: array<Material>;
@group(2) @binding(0) var<storage, read> objects: array<Object>;
struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) draw_ids: vec2<u32>,
};
@vertex fn vs(@location(0) pos: vec3<f32>, @location(7) draw_ids: vec2<u32>) -> VsOut {
    return VsOut(view.view_projection * transform_world_position(objects[draw_ids.x], pos), draw_ids);
}
@fragment fn fs(in: VsOut) -> @location(0) vec4<f32> {
    let m = materials[in.draw_ids.y];
    let ao = textureLoad(screen_ao, vec2<i32>(0, 0), 0).r;
    return m.base_color * (m.metallic + m.roughness + ao);
}
"#;
    let files = sources(&[("subset.shader.toml", manifest), ("subset.wesl", wesl)]);
    let custom_lib = build_assets(
        workspace_root(),
        &files,
        &[ShaderRequest::new("subset.shader.toml")],
        ShaderTarget::Vulkan,
    )
    .unwrap();
    let custom_var = &custom_lib.variants[0];
    let (pass_kind, mat_abi, obj_abi) = detect_geometry_abi(&custom_var.role, &custom_var.bindings);
    assert_eq!(pass_kind, Some(CanonicalPassKind::Forward));
    assert_eq!(mat_abi, MaterialAbi::StorageForward);
    assert_eq!(obj_abi, ObjectAbi::StorageForward);

    let lit_lib = build_assets(
        workspace_root(),
        &Sources::new(),
        &[ShaderRequest::new("lit.shader.toml")],
        ShaderTarget::Web,
    )
    .unwrap();
    let lit_var = lit_lib
        .variants
        .iter()
        .find(|v| v.role == "forward_opaque")
        .unwrap();

    // Subset custom storage forward shader must produce identical effective layout groups as lit.
    assert_eq!(
        effective_layout_groups(&custom_var.role, &custom_var.bindings),
        effective_layout_groups(&lit_var.role, &lit_var.bindings),
    );

    // Forward reserves the additional light_tiles SRV even for custom shader subsets.
    let dx_custom = native::dx12_options(&custom_var.role, &custom_var.bindings);
    let dx_lit = native::dx12_options(&lit_var.role, &lit_var.bindings);
    let g1_b0 = crate::ResourceBinding {
        group: 1,
        binding: 0,
    };
    let g2_b0 = crate::ResourceBinding {
        group: 2,
        binding: 0,
    };
    assert_eq!(dx_custom.binding_map[&g1_b0].register, 10);
    assert_eq!(dx_custom.binding_map[&g1_b0], dx_lit.binding_map[&g1_b0]);
    assert_eq!(dx_custom.binding_map[&g2_b0].register, 19);
    assert_eq!(dx_custom.binding_map[&g2_b0], dx_lit.binding_map[&g2_b0]);

    // Vulkan SPIR-V mapping must preserve canonical binding 7 for screen_ao in set 0 (not dense index 1!).
    let spv_custom = native::spirv_options(&custom_var.role, &custom_var.bindings);
    let g0_b7 = crate::ResourceBinding { group: 0, binding: 7 };
    assert_eq!(spv_custom.binding_map[&g0_b7].descriptor_set, 0);
    assert_eq!(spv_custom.binding_map[&g0_b7].binding, 7);
}

#[test]
fn legacy_three_group_uniform_custom_shader_with_use_base_color_texture_still_compiles() {
    use falx_runtime::fileloader::shader::{
        CanonicalPassKind, MaterialAbi, ObjectAbi, detect_geometry_abi,
    };

    let manifest = r#"
name = "LegacyCustom"
source = "legacy_custom.wesl"
[properties.base_color]
type = "color"
default = [1.0, 1.0, 1.0, 1.0]
binding = "material.base_color"
[properties.metallic]
type = "float"
default = 0.0
binding = "material.metallic"
[properties.roughness]
type = "float"
default = 0.5
binding = "material.roughness"
[properties.base_color_texture]
type = "texture2d"
binding = "base_color_texture"
[variants.USE_BASE_COLOR_TEXTURE]
source = "material"
values = [false, true]
default = false
[passes.forward]
role = "forward_opaque"
vertex = "vs"
fragment = "fs"
variants = ["USE_BASE_COLOR_TEXTURE"]
cull = "back"
depth_write = true
"#;
    let wesl = r#"
import falx::scene_common::{View, Object, Material, transform_world_position};
override USE_BASE_COLOR_TEXTURE: bool = false;
@group(0) @binding(0) var<uniform> view: View;
@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var base_color_texture: texture_2d<f32>;
@group(1) @binding(2) var base_color_sampler: sampler;
@group(2) @binding(0) var<uniform> object: Object;
struct VsOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, };
@vertex fn vs(@location(0) pos: vec3<f32>, @location(3) uv: vec2<f32>) -> VsOut {
    return VsOut(view.view_projection * transform_world_position(object, pos), uv);
}
@fragment fn fs(in: VsOut) -> @location(0) vec4<f32> {
    var col = material.base_color;
    if (USE_BASE_COLOR_TEXTURE) {
        col *= textureSample(base_color_texture, base_color_sampler, in.uv);
    }
    return col * (material.metallic + material.roughness);
}
"#;
    let files = sources(&[
        ("legacy_custom.shader.toml", manifest),
        ("legacy_custom.wesl", wesl),
    ]);
    let mut mat = material_defaults(workspace_root(), &files, "legacy_custom.shader.toml").unwrap();
    let req_untex = material_request(workspace_root(), &files, &mat).unwrap();
    assert_eq!(
        req_untex.material.get("USE_BASE_COLOR_TEXTURE"),
        Some(&VariantValue::Bool(false))
    );
    mat.base_color_texture = Some("albedo.png".into());
    let req_tex = material_request(workspace_root(), &files, &mat).unwrap();
    assert_eq!(
        req_tex.material.get("USE_BASE_COLOR_TEXTURE"),
        Some(&VariantValue::Bool(true))
    );

    let lib = build_assets(
        workspace_root(),
        &files,
        &[req_untex, req_tex],
        ShaderTarget::Vulkan,
    )
    .unwrap();
    assert_eq!(lib.variants.len(), 2);
    for v in &lib.variants {
        let (pass_kind, mat_abi, obj_abi) = detect_geometry_abi(&v.role, &v.bindings);
        assert_eq!(pass_kind, Some(CanonicalPassKind::Forward));
        assert_eq!(mat_abi, MaterialAbi::LegacyUniform);
        assert_eq!(obj_abi, ObjectAbi::LegacyUniform);
        // DX12 mapping still offsets group 1 textures past Canonical Group 0's 10 SRVs!
        let dx = native::dx12_options(&v.role, &v.bindings);
        let g1_b0 = crate::ResourceBinding {
            group: 1,
            binding: 0,
        };
        assert_eq!(dx.binding_map[&g1_b0].register, 1); // b1 (after canonical view b0)
        if v.values.get("USE_BASE_COLOR_TEXTURE") == Some(&VariantValue::Bool(true)) {
            let g1_b1 = crate::ResourceBinding {
                group: 1,
                binding: 1,
            };
            assert_eq!(dx.binding_map[&g1_b1].register, 10); // t10 (after canonical group 0 SRVs t0..t9)
        }
    }
}

#[test]
fn legacy_single_group_forward_shader_is_rejected_and_falx_scene_common_custom_shader_compiles() {
    let manifest = r#"
name = "Custom"
source = "custom.wesl"
[properties.base_color]
type = "color"
default = [1.0, 1.0, 1.0, 1.0]
binding = "material.base_color"
[properties.metallic]
type = "float"
default = 0.0
binding = "material.metallic"
[properties.roughness]
type = "float"
default = 0.5
binding = "material.roughness"
[passes.forward]
role = "forward_opaque"
vertex = "vs"
fragment = "fs"
cull = "back"
depth_write = true
"#;
    let legacy_wesl = r#"
struct View { view_projection: mat4x4<f32>, };
struct Object { model: mat4x4<f32>, normal_to_world: mat4x4<f32>, };
struct Material { base_color: vec4<f32>, metallic: f32, roughness: f32, };
@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> object: Object;
@group(0) @binding(2) var<uniform> material: Material;
@vertex fn vs(@location(0) pos: vec3<f32>) -> @builtin(position) vec4<f32> {
    return view.view_projection * (object.model * vec4<f32>(pos, 1.0));
}
@fragment fn fs() -> @location(0) vec4<f32> {
    return material.base_color * (material.metallic + material.roughness);
}
"#;
    let legacy_files = sources(&[("custom.shader.toml", manifest), ("custom.wesl", legacy_wesl)]);
    let err = build_assets(
        workspace_root(),
        &legacy_files,
        &[ShaderRequest::new("custom.shader.toml")],
        ShaderTarget::Web,
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("@group(1)") || err.contains("@group(2)") || err.contains("group"),
        "expected clear group upgrade diagnostic, got: {err}"
    );

    let custom_manifest = format!(
        "{manifest}\n[passes.shadow]\nrole = \"shadow_depth\"\nvertex = \"shadow_vs\"\ncull = \"back\"\ndepth_write = true\n"
    );
    let modern_wesl = r#"
import falx::scene_common::{View, Object, Material, ShadowView, transform_world_position};
@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(0) var<uniform> shadow: ShadowView;
@group(1) @binding(0) var<uniform> material: Material;
@group(2) @binding(0) var<uniform> object: Object;
@vertex fn vs(@location(0) pos: vec3<f32>) -> @builtin(position) vec4<f32> {
    return view.view_projection * transform_world_position(object, pos);
}
@fragment fn fs() -> @location(0) vec4<f32> {
    return material.base_color * (material.metallic + material.roughness);
}
@vertex fn shadow_vs(@location(0) pos: vec3<f32>) -> @builtin(position) vec4<f32> {
    return shadow.light_view_projection * transform_world_position(object, pos);
}
"#;
    let modern_files = sources(&[
        ("custom.shader.toml", &custom_manifest),
        ("custom.wesl", modern_wesl),
    ]);
    let lib = build_assets(
        workspace_root(),
        &modern_files,
        &[ShaderRequest::new("custom.shader.toml")],
        ShaderTarget::Vulkan,
    )
    .unwrap();
    assert!(lib.variants.iter().any(|v| v.role == "forward_opaque"));
    assert!(lib.variants.iter().any(|v| v.role == "shadow_depth"));
}

#[test]
fn custom_deferred_shader_imports_falx_gbuffer_and_shares_canonical_group0() {
    let manifest = r#"
name = "CustomDeferred"
source = "custom_deferred.wesl"
[properties.base_color]
type = "color"
default = [1.0, 1.0, 1.0, 1.0]
binding = "material.base_color"
[properties.metallic]
type = "float"
default = 0.0
binding = "material.metallic"
[properties.roughness]
type = "float"
default = 0.5
binding = "material.roughness"
[passes.forward]
role = "forward_opaque"
vertex = "vs"
fragment = "fs_forward"
cull = "back"
depth_write = true
[passes.deferred]
role = "deferred"
vertex = "vs"
fragment = "fs_deferred"
cull = "back"
depth_write = false
"#;
    let wesl = r#"
import falx::scene_common::{View, Object, Material, transform_world_position, transform_world_normal};
import falx::gbuffer::{GBufferOutputs, SurfaceGBufferInput, SHADING_MODEL_DEFAULT_LIT, pack_gbuffer};

struct VsOut {
    @invariant @builtin(position) pos: vec4<f32>,
    @location(0) world_normal: vec3<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(1) @binding(0) var<uniform> material: Material;
@group(2) @binding(0) var<uniform> object: Object;

@vertex fn vs(@location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>) -> VsOut {
    let world = transform_world_position(object, pos);
    return VsOut(view.view_projection * world, transform_world_normal(object, normal));
}

@fragment fn fs_forward(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.world_normal);
    return vec4<f32>(material.base_color.rgb * (0.5 + 0.5 * n.y), 1.0);
}

@fragment fn fs_deferred(in: VsOut) -> GBufferOutputs {
    var surf: SurfaceGBufferInput;
    surf.scene_color = vec4<f32>(material.emissive_factor.rgb * view.env_params.y, 1.0);
    surf.base_color = material.base_color.rgb;
    surf.normal = normalize(in.world_normal);
    surf.metallic = material.metallic;
    surf.specular = 0.5;
    surf.roughness = material.roughness;
    surf.ao = 1.0;
    surf.ext_param = 1.0;
    surf.shading_model = SHADING_MODEL_DEFAULT_LIT;
    surf.receive_shadow = true;
    surf.has_bake = false;
    surf.mirror_or_field = 0u;
    surf.selective_flag = false;
    surf.custom_data = vec4<f32>(0.0);
    return pack_gbuffer(surf);
}
"#;
    let files = sources(&[
        ("custom_deferred.shader.toml", manifest),
        ("custom_deferred.wesl", wesl),
    ]);
    for target in [ShaderTarget::Web, ShaderTarget::Vulkan] {
        let lib = build_assets(
            workspace_root(),
            &files,
            &[ShaderRequest::new("custom_deferred.shader.toml")],
            target,
        )
        .unwrap();
        let def = lib.variants.iter().find(|v| v.role == "deferred").unwrap();
        let groups =
            falx_runtime::fileloader::shader::effective_layout_groups(&def.role, &def.bindings);
        assert_eq!(groups[0].len(), 4);
        assert_eq!(groups[0][0].name, "view");
        assert_eq!(groups[0][1].name, "brdf_lut");
        assert_eq!(groups[0][2].name, "ibl_sampler");
        assert_eq!(groups[0][3].name, "screen_ao");
    }
}

#[test]
fn ui_2d_shader_compiles_for_web_and_vulkan() {
    for target in [ShaderTarget::Web, ShaderTarget::Vulkan] {
        let lib = build_assets(
            workspace_root(),
            &Sources::new(),
            &[ShaderRequest::new("engine/ui.shader.toml")],
            target,
        )
        .unwrap();
        assert_eq!(lib.variants.len(), 2, "expected OUTPUT_SRGB=false and true");
        for v in &lib.variants {
            assert_eq!(v.role, "ui_2d");
            assert_eq!(v.blend, "alpha");
            assert_eq!(v.bindings.len(), 4);
            assert_eq!(v.bindings[0].name, "ui_batch");
            assert_eq!(v.bindings[1].name, "quads");
            assert_eq!(v.bindings[2].name, "ui_tex");
            assert_eq!(v.bindings[3].name, "ui_sampler");
            assert_eq!(v.stages.len(), 2);
        }
    }
}

#[test]
#[ignore = "requires DXC from the Windows SDK or FALX_DXC"]
fn ui_2d_shader_compiles_for_dx12() {
    let lib = build_assets(
        workspace_root(),
        &Sources::new(),
        &[ShaderRequest::new("engine/ui.shader.toml")],
        ShaderTarget::Dx12,
    )
    .unwrap();
    assert_eq!(lib.variants.len(), 2);
}
