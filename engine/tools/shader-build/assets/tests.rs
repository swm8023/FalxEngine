use super::native::is_dxil;
use super::*;
use crate::{
    ENGINE_SHADER_DIR,
    v2::{ProjectSources, ShaderCompileRequestV2, compile_single_shader_v2},
    workspace_root,
};
use falx_runtime::fileloader::{
    shader::ShaderArtifact,
    shader_v2::{StageBlobPayload, effective_layout_groups_v2},
};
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
fn standard_lit_v2_guarantees_early_z_and_192b_object_abi() {
    let req = ShaderCompileRequestV2 {
        manifest_path: "engine/surface/lit.shader.toml".into(),
        variant_sets: vec![
            BTreeMap::from([
                ("USE_ALPHA_MASK".into(), VariantValue::Bool(false)),
                ("USE_PLANAR_CLIP".into(), VariantValue::Bool(false)),
            ]),
            BTreeMap::from([
                ("USE_ALPHA_MASK".into(), VariantValue::Bool(true)),
                ("USE_PLANAR_CLIP".into(), VariantValue::Bool(false)),
            ]),
            BTreeMap::from([
                ("USE_ALPHA_MASK".into(), VariantValue::Bool(false)),
                ("USE_PLANAR_CLIP".into(), VariantValue::Bool(true)),
            ]),
        ],
        platform: None,
        quality: None,
    };
    let vk = compile_single_shader_v2(workspace_root(), &ProjectSources::new(), &req, ShaderTarget::Vulkan)
        .unwrap();

    // Verify 192-byte unified Object struct (3 x 64 B cache lines)
    let fwd_opaque = vk
        .entry
        .variants
        .iter()
        .find(|v| {
            v.pass == "forward"
                && v.values.get("USE_ALPHA_MASK") == Some(&VariantValue::Bool(false))
                && v.values.get("USE_PLANAR_CLIP") == Some(&VariantValue::Bool(false))
        })
        .unwrap();
    let objects = fwd_opaque.bindings.iter().find(|b| b.name == "objects").unwrap();
    assert_eq!(objects.group, 2);
    assert_eq!(objects.binding, 0);
    assert_eq!(objects.minimum_size, Some(192));

    // Verify Early-Z guarantee in SPIR-V: opaque has zero discard, mask & planar clip have discard.
    let StageBlobPayload::Spirv(opaque_words) = &vk.blobs[fwd_opaque.stages[1].blob_index as usize].payload else {
        panic!("expected SPIR-V");
    };
    assert!(
        !spirv_has_discard(opaque_words),
        "primary opaque StandardLit fragment shader must contain zero discard instructions for Early-Z"
    );
    assert!(!fwd_opaque.capabilities.has_alpha_clip);
    assert!(fwd_opaque.capabilities.can_fallback_default_shadow_depth);

    let fwd_mask = vk
        .entry
        .variants
        .iter()
        .find(|v| {
            v.pass == "forward"
                && v.values.get("USE_ALPHA_MASK") == Some(&VariantValue::Bool(true))
        })
        .unwrap();
    let StageBlobPayload::Spirv(mask_words) = &vk.blobs[fwd_mask.stages[1].blob_index as usize].payload else {
        panic!("expected SPIR-V");
    };
    assert!(spirv_has_discard(mask_words));
    assert!(fwd_mask.capabilities.has_alpha_clip);
    assert!(!fwd_mask.capabilities.can_fallback_default_shadow_depth);

    // Deferred BasePass uses V2 canonical Group 0 (9 bindings: 0,5,6,7,12..16) and Group 2 (objects + lightmap)
    let def_opaque = vk
        .entry
        .variants
        .iter()
        .find(|v| {
            v.pass == "gbuffer"
                && v.values.get("USE_ALPHA_MASK") == Some(&VariantValue::Bool(false))
        })
        .unwrap();
    let groups = effective_layout_groups_v2(&def_opaque.role, &def_opaque.bindings);
    assert_eq!(groups[0].len(), 9);
    assert_eq!(groups[2].len(), 2);
}

#[test]
fn default_shadow_and_dual_buffer_skinned_velocity_compile_cleanly() {
    let empty = ProjectSources::new();
    let mut targets = vec![ShaderTarget::Web, ShaderTarget::Vulkan];
    if crate::compiler().is_file() || std::env::var_os("FALX_DXC").is_some() {
        targets.push(ShaderTarget::Dx12);
    }
    for target in targets {
        let shadow = compile_single_shader_v2(
            workspace_root(),
            &empty,
            &ShaderCompileRequestV2::default_only("engine/system/shadow.shader.toml"),
            target,
        )
        .unwrap();
        let passes = &shadow.entry.variants;
        assert_eq!(passes.len(), 2);
        let depth = passes.iter().find(|v| v.role == "shadow_depth").unwrap();
        assert!(!depth.bindings.iter().any(|b| b.group == 1));
        let clear = passes.iter().find(|v| v.role == "shadow_clear").unwrap();
        assert!(clear.bindings.is_empty());
        assert_eq!(clear.stages.len(), 1);
        assert_eq!(clear.stages[0].kind, Stage::Vertex);
        assert!(clear.stages[0].inputs.is_empty());
    }

    let vel = compile_single_shader_v2(
        workspace_root(),
        &empty,
        &ShaderCompileRequestV2::default_only("engine/system/velocity.shader.toml"),
        ShaderTarget::Vulkan,
    )
    .unwrap();
    let skinned = vel
        .entry
        .variants
        .iter()
        .find(|v| v.role == "velocity_skinned_opaque")
        .expect("missing velocity_skinned_opaque pass");
    let locs: Vec<u32> = skinned.stages[0].inputs.iter().map(|i| i.location).collect();
    assert_eq!(locs, [0, 7, 8], "skinned velocity must read position(0), draw_ids(7), prev_position(8)");
    assert!(!skinned.bindings.iter().any(|b| b.group == 1));
    let StageBlobPayload::Spirv(vel_fs) = &vel.blobs[skinned.stages[1].blob_index as usize].payload else {
        panic!("expected SPIR-V");
    };
    assert!(!spirv_has_discard(vel_fs));

    let deferred_lit = compile_single_shader_v2(
        workspace_root(),
        &empty,
        &ShaderCompileRequestV2::default_only("engine/system/deferred-lighting.shader.toml"),
        ShaderTarget::Vulkan,
    )
    .unwrap();
    let lighting = &deferred_lit.entry.variants[0];
    assert_eq!(lighting.role, "tiled_lighting");
    let tex_count = lighting
        .bindings
        .iter()
        .filter(|b| {
            matches!(
                b.kind,
                BindingKind::Texture2D | BindingKind::DepthTexture2D | BindingKind::TextureCube
            )
        })
        .count();
    assert_eq!(tex_count, 16);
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
    let built = compile_single_shader_v2(
        workspace_root(),
        &ProjectSources::new(),
        &ShaderCompileRequestV2::default_only("engine/system/skinning.shader.toml"),
        target,
    )
    .unwrap();
    let variant = built
        .entry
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
    match &built.blobs[stage.blob_index as usize].payload {
        StageBlobPayload::Wgsl(_) if target == ShaderTarget::Web => {}
        StageBlobPayload::Dxil(bytes) if target == ShaderTarget::Dx12 => assert!(is_dxil(bytes)),
        StageBlobPayload::Spirv(words) if target == ShaderTarget::Vulkan => {
            assert_eq!(words[0], 0x0723_0203)
        }
        other => panic!("unexpected skinning artifact for {target:?}: {other:?}"),
    }
}

fn post_processing_library(target: ShaderTarget) {
    let cases: &[(&str, &[&str])] = &[
        ("engine/system/post-snapshot.shader.toml", &["opaque_snapshot"]),
        ("engine/system/post-ao.shader.toml", &["post_ao", "post_denoise"]),
        (
            "engine/system/post-atmosphere.shader.toml",
            &[
                "post_exterior",
                "post_scatter",
                "post_fog",
                "post_dust",
                "post_local_scatter",
                "post_fog_local",
            ],
        ),
        ("engine/system/post-taa.shader.toml", &["post_taa"]),
        ("engine/system/post-exposure.shader.toml", &["post_histogram", "post_adapt"]),
        ("engine/system/post-dof.shader.toml", &["post_lens", "post_bokeh", "post_dof"]),
        ("engine/system/post-motion-blur.shader.toml", &["post_motion"]),
        ("engine/system/post-bloom.shader.toml", &["post_bright", "post_down", "post_up"]),
        (
            "engine/system/post-local-exposure.shader.toml",
            &["post_moments", "post_guided"],
        ),
        ("engine/system/post-color.shader.toml", &["post_color", "post_final"]),
    ];
    for &(manifest, roles) in cases {
        let built = compile_single_shader_v2(
            workspace_root(),
            &ProjectSources::new(),
            &ShaderCompileRequestV2::default_only(manifest),
            target,
        )
        .unwrap_or_else(|e| panic!("{manifest} ({target:?}) failed: {e}"));
        for &role in roles {
            let pass = built
                .entry
                .variants
                .iter()
                .find(|v| v.role == role)
                .unwrap_or_else(|| panic!("{manifest} missing role '{role}'"));
            assert_eq!(pass.stages.len(), 2, "{role} must have VS + FS");
            let expected: &[u32] = match role {
                "post_scatter" => &[0, 2, 4],
                "post_fog" => &[0, 1, 2, 3],
                "post_local_scatter" => &[0, 2, 4, 5, 6],
                "post_fog_local" => &[0, 1, 2, 3, 7],
                _ => continue,
            };
            let mut slots: Vec<_> = pass.bindings.iter().map(|b| b.binding).collect();
            slots.sort_unstable();
            assert_eq!(slots, expected, "{target:?} {role}");
            assert!(pass.bindings.iter().all(|b| b.group == 0));
        }
    }
}

#[test]
fn ui_2d_shader_compiles_for_web_and_vulkan() {
    for target in [ShaderTarget::Web, ShaderTarget::Vulkan] {
        let built = compile_single_shader_v2(
            workspace_root(),
            &ProjectSources::new(),
            &ShaderCompileRequestV2::default_only("engine/system/ui.shader.toml"),
            target,
        )
        .unwrap();
        assert_eq!(built.entry.variants.len(), 2, "expected OUTPUT_SRGB=false and true");
        for v in &built.entry.variants {
            assert_eq!(v.role, "ui_2d");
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
    let built = compile_single_shader_v2(
        workspace_root(),
        &ProjectSources::new(),
        &ShaderCompileRequestV2::default_only("engine/system/ui.shader.toml"),
        ShaderTarget::Dx12,
    )
    .unwrap();
    assert_eq!(built.entry.variants.len(), 2);
}
