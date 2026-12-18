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
    let files = sources(&[
        ("custom.shader.toml", &manifest),
        ("lit.wesl", &lit),
        ("pbr_lighting.wesl", &lighting),
        ("scene_common.wesl", &common),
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

#[test]
fn built_in_lit_reflects_layout_and_keeps_requested_variant() {
    let files = Sources::new();
    let mut material = material_defaults(workspace_root(), &files, "lit.shader.toml").unwrap();
    assert_eq!(material.roughness, 0.5);
    material.base_color_texture = Some("color.png".into());
    let request = material_request(workspace_root(), &files, &material).unwrap();
    let library = build_assets(
        workspace_root(),
        &files,
        &[request, ShaderRequest::new("tone-map.shader.toml")],
        ShaderTarget::Web,
    )
    .unwrap();
    assert_eq!(library.variants.len(), 3);
    assert_eq!(library.sources.len(), 2);
    let variant = library
        .find(
            "lit.shader.toml",
            "forward",
            &BTreeMap::from([
                ("USE_ALPHA_MASK".into(), VariantValue::Bool(false)),
                ("USE_BASE_COLOR_TEXTURE".into(), VariantValue::Bool(true)),
            ]),
        )
        .unwrap();
    assert_eq!(
        variant.stages[0]
            .inputs
            .iter()
            .map(|input| input.location)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3, 4, 5, 6]
    );
    let material = variant
        .bindings
        .iter()
        .find(|b| b.name == "material")
        .unwrap();
    assert_eq!(material.group, 1);
    assert_eq!(material.minimum_size, Some(816));
    assert!(
        material
            .fields
            .iter()
            .any(|f| f.name == "map_uv" && f.offset == 240)
    );
    assert!(variant.bindings.iter().any(|b| b.name == "layer_texels"
        && b.group == 1
        && b.binding == 8
        && b.kind == BindingKind::Storage { read_only: true }));
    let object = variant
        .bindings
        .iter()
        .find(|b| b.name == "object")
        .unwrap();
    assert_eq!(object.group, 2);
    assert_eq!(object.binding, 0);
    assert_eq!(object.minimum_size, Some(272));
    for field in [
        "previous_model",
        "flags",
        "planar_receiver_plane",
        "planar_receiver_transform",
    ] {
        assert!(
            object.fields.iter().any(|f| f.name == field),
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
    assert_eq!(
        variant.stages[1].constants,
        [
            ("USE_BASE_COLOR_TEXTURE".into(), 1.0),
            ("USE_ALPHA_MASK".into(), 0.0),
        ]
    );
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
        3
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
    let requests = [
        ShaderRequest::new("lit.shader.toml"),
        material_request(workspace_root(), &sources, &textured).unwrap(),
        ShaderRequest::new("shadow.shader.toml"),
        ShaderRequest::new("skybox.shader.toml"),
        ShaderRequest::new("tone-map.shader.toml"),
    ];
    let library = build_assets(workspace_root(), &sources, &requests, target).unwrap();
    // Both opaque and cutout shadow pipelines are required.
    assert_eq!(library.variants.len(), 7);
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
    assert!(
        shadow_depth
            .bindings
            .iter()
            .any(|b| b.name == "object" && b.group == 2 && b.binding == 0)
    );
    assert!(!shadow_depth.bindings.iter().any(|b| b.group == 1));

    let shadow_mask = library
        .variants
        .iter()
        .find(|v| v.role == "shadow_mask")
        .unwrap();
    assert!(
        shadow_mask
            .bindings
            .iter()
            .any(|b| b.name == "surface" && b.group == 1)
    );
    assert!(
        shadow_mask
            .bindings
            .iter()
            .any(|b| b.name == "object" && b.group == 2 && b.binding == 0)
    );

    let velocity = library
        .variants
        .iter()
        .find(|v| v.role == "velocity")
        .unwrap();
    assert!(
        velocity
            .bindings
            .iter()
            .any(|b| b.name == "geometry" && b.group == 0)
    );
    assert!(
        velocity
            .bindings
            .iter()
            .any(|b| b.name == "surface" && b.group == 1)
    );
    assert!(
        velocity
            .bindings
            .iter()
            .any(|b| b.name == "object" && b.group == 2 && b.binding == 0)
    );
    assert!(
        !velocity.bindings.iter().any(|b| b.name == "mask"),
        "velocity must read flags from Object/Surface instead of a per-draw mask uniform"
    );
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
