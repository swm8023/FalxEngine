//! Compile the platform-specific shader subset without exporting a project or opening a device.
use falx_runtime::fileloader::{
    shader::{Binding, BindingKind, Stage, VariantValue},
    shader_v2::{CompiledVariant, ShaderLibraryV2, StageBlobPayload},
};
use falx_runtime::render::features::{ShaderIndex, builtin_system_shader_contracts};
use falx_shader_build::{ProjectSources, ShaderCompileRequestV2, ShaderTarget, build_library_v2};
use std::path::Path;

fn check_contracts(lib: &ShaderLibraryV2) -> falx_runtime::foundation::Result<()> {
    ShaderIndex::build(lib).validate_present_contracts(lib, &builtin_system_shader_contracts())
}

fn shadow_depth(lib: &mut ShaderLibraryV2, surface: bool) -> &mut CompiledVariant {
    lib.shaders
        .iter_mut()
        .filter(|s| s.domain.is_surface() == surface)
        .flat_map(|s| &mut s.variants)
        .find(|v| v.role == "shadow_depth")
        .unwrap()
}

// Keep the same library address and compiled stages throughout. Exercise the
// index gate before validation, including the renderer's clear-on-error retry.
fn rejected_depth_edit(lib: &mut ShaderLibraryV2, name: &str, edit: fn(&mut Binding)) -> String {
    let contracts = builtin_system_shader_contracts();
    let mut index = ShaderIndex::build(lib);
    index.validate_present_contracts(lib, &contracts).unwrap();
    assert!(!index.ensure_library(lib));
    let valid = index.signature();
    let bindings = &mut shadow_depth(lib, true).bindings;
    let slot = bindings.iter().position(|b| b.name == name).unwrap();
    let original = bindings[slot].clone();
    edit(&mut bindings[slot]);
    assert!(
        index.ensure_library(lib),
        "{name} edit missed by hot reload"
    );
    let error = index
        .validate_present_contracts(lib, &contracts)
        .unwrap_err();
    index.clear();
    assert!(index.ensure_library(lib));
    assert_eq!(
        index
            .validate_present_contracts(lib, &contracts)
            .unwrap_err()
            .0,
        error.0
    );

    shadow_depth(lib, true).bindings[slot] = original;
    assert!(index.ensure_library(lib));
    assert_eq!(index.signature(), valid);
    index.validate_present_contracts(lib, &contracts).unwrap();
    assert!(!index.ensure_library(lib));
    error.0
}

// Measure the unchanged per-frame path only. Archive I/O, decoding, index
// construction and contract validation are outside the timed batches.
fn report_index_hits(file: &Path, lib: &ShaderLibraryV2) {
    let mut index = ShaderIndex::build(lib);
    let mut ns = [0; 7];
    for sample in &mut ns {
        let start = std::time::Instant::now();
        for _ in 0..64 {
            assert!(!index.ensure_library(std::hint::black_box(lib)));
        }
        *sample = start.elapsed().as_nanos() / 64;
    }
    ns.sort_unstable();
    let variants: usize = lib.shaders.iter().map(|s| s.variants.len()).sum();
    eprintln!(
        "{} ({variants} variants) median index hit {} ns",
        file.display(),
        ns[3]
    );
}

#[test]
#[ignore = "FALX_LEGACY_DEPTH_LIBS must list existing FLXSHD02 archives with rigid user_globals"]
fn legacy_surface_depth_archives() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let files = std::env::var_os("FALX_LEGACY_DEPTH_LIBS").unwrap();
    assert!(!files.is_empty());
    let mut failures = Vec::new();
    for file in std::env::split_paths(&files) {
        let bytes = std::fs::read(root.join(&file)).unwrap();
        let mut lib = ShaderLibraryV2::decode(&bytes).unwrap();
        assert!(lib.shaders.iter().any(|s| s.domain.is_surface()
            && s.variants.iter().any(|v| {
                v.role == "shadow_depth"
                    && !v.capabilities.has_wpo
                    && v.bindings.iter().any(|b| b.name == "user_globals")
            })));
        if let Err(e) = check_contracts(&lib) {
            failures.push(format!("{}: {e}", file.display()));
            continue;
        }
        report_index_hits(&file, &lib);
        let error = rejected_depth_edit(&mut lib, "user_globals", |b| b.fields[1].offset += 4);
        assert!(error.contains("offset"), "{}: {error}", file.display());
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn surface_vertex_offset_and_system_depth_share_roles() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let manifest = "assets/shaders/offset.shader.toml";
    let mut sources = ProjectSources::new();
    sources.insert(
        manifest.into(),
        b"name = \"Offset\"\nsource = \"offset.wesl\"\n".to_vec(),
    );
    sources.insert("assets/shaders/offset.wesl".into(), br#"
import falx::surface::{VertexIn, VertexOutput, FragmentIn, SurfaceData, default_vertex_output, default_surface};
@shader(shading_model(default_lit), blend(opaque), cull(back))
@material_params
struct MaterialParams {
    @default(0.2) amplitude: f32,
};
@material_texture
@default_tex(white)
@sampler(linear_repeat)
var offset_map: texture_2d<f32>;

fn eval_vertex(v: VertexIn, mat: MaterialParams) -> VertexOutput {
    var out = default_vertex_output();
    let factor = textureSampleLevel(offset_map, sampler_linear_repeat, v.uv0, 0.0).r;
    out.world_offset = vec3<f32>(sin(v.time) * mat.amplitude * factor, 0.0, 0.0);
    return out;
}
fn eval_surface(f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    return default_surface(f);
}
"#.to_vec());
    let requests = [
        manifest,
        "engine/system/shadow.shader.toml",
        "engine/system/velocity.shader.toml",
    ]
    .map(ShaderCompileRequestV2::default_only);
    let mut lib = build_library_v2(&root, &sources, &requests, ShaderTarget::Web, false).unwrap();
    let shadow = shadow_depth(&mut lib, true);
    assert!(shadow.capabilities.has_wpo);
    let globals = shadow
        .bindings
        .iter()
        .find(|b| b.name == "user_globals")
        .unwrap()
        .clone();
    check_contracts(&lib).unwrap();
    lib.shaders.reverse();
    check_contracts(&lib).unwrap();

    let mut reject = |name: &str, edit: fn(&mut Binding)| {
        let err = rejected_depth_edit(&mut lib, name, edit);
        assert!(err.contains(name) && err.contains(manifest), "{err}");
    };
    reject("user_globals", |b| b.binding = 11);
    reject("user_globals", |b| b.minimum_size = Some(144));
    reject("user_globals", |b| b.fields[1].offset = 0);
    reject("user_globals", |b| b.fields[1].name = "gust".into());
    reject("user_globals", |b| b.stages[0] = Stage::Compute);
    reject("user_globals", |b| b.kind = BindingKind::Sampler);
    reject("material_heap", |b| {
        b.kind = BindingKind::Storage { read_only: false }
    });
    reject("offset_map", |b| b.kind = BindingKind::TextureCube);
    reject("sampler_linear_repeat", |b| b.binding = 14);
    let mut index = ShaderIndex::build(&lib);
    let surface = lib
        .shaders
        .iter()
        .position(|s| s.domain.is_surface())
        .unwrap();
    let original = lib.shaders[surface].layout.textures[0].binding;
    lib.shaders[surface].layout.textures[0].binding += 1;
    assert!(index.ensure_library(&lib));
    assert!(
        index
            .validate_present_contracts(&lib, &builtin_system_shader_contracts())
            .unwrap_err()
            .0
            .contains("offset_map")
    );
    lib.shaders[surface].layout.textures[0].binding = original;
    assert!(index.ensure_library(&lib));
    index
        .validate_present_contracts(&lib, &builtin_system_shader_contracts())
        .unwrap();
    for surface in [true, false] {
        let mut bad = lib.clone();
        shadow_depth(&mut bad, surface)
            .bindings
            .retain(|b| b.name != "objects");
        assert!(check_contracts(&bad).unwrap_err().0.contains("objects"));
    }
    // The System shader must not inherit the Surface extension.
    shadow_depth(&mut lib, false).bindings.push(globals);
    let err = check_contracts(&lib).unwrap_err();
    assert!(
        err.0.contains("engine/system/shadow.shader.toml") && err.0.contains("user_globals"),
        "{err}"
    );
}

#[test]
fn web_and_android_keep_masked_lightmaps_and_color_output() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    for (platform, target) in [
        ("web", ShaderTarget::Web),
        ("android", ShaderTarget::Vulkan),
    ] {
        let mut lit = ShaderCompileRequestV2::default_only("engine/surface/lit.shader.toml");
        lit.platform = Some(platform.into());
        lit.variant_sets
            .push([("USE_ALPHA_MASK".into(), VariantValue::Bool(true))].into());
        let mut color =
            ShaderCompileRequestV2::default_only("engine/system/post-color.shader.toml");
        color.platform = Some(platform.into());
        let lib = build_library_v2(&root, &Default::default(), &[lit, color], target, false)
            .unwrap_or_else(|e| panic!("{platform}: {e}"));
        // Surface synthesis also generates rigid depth programs. Check them
        // together with the post passes, as the renderer does before drawing.
        check_contracts(&lib).unwrap_or_else(|e| panic!("{platform}: {e}"));
        // Recreate the older reflection using a real same-library globals layout.
        // Changing just this binding list must evict a cached rigid program.
        let mut index = ShaderIndex::build(&lib);
        let mut old = lib.clone();
        let mut globals = lib
            .shaders
            .iter()
            .flat_map(|s| &s.variants)
            .flat_map(|v| &v.bindings)
            .find(|b| b.name == "user_globals")
            .unwrap()
            .clone();
        globals.stages = vec![Stage::Vertex];
        let rigid = shadow_depth(&mut old, true);
        assert!(!rigid.bindings.iter().any(|b| b.name == "user_globals"));
        rigid.bindings.push(globals);
        assert!(index.ensure_library(&old));
        index
            .validate_present_contracts(&old, &builtin_system_shader_contracts())
            .unwrap();
        assert!(!index.ensure_library(&old));
        let error = rejected_depth_edit(&mut old, "user_globals", |b| b.fields[1].offset += 4);
        assert!(error.contains("offset"), "{platform}: {error}");
        assert!(index.ensure_library(&lib));
        for (role, keyword) in [
            ("forward_opaque", "USE_ALPHA_MASK"),
            ("deferred", "USE_ALPHA_MASK"),
            ("post_color", "FILMIC"),
            ("post_final", "OUTPUT_SRGB"),
        ] {
            for enabled in [false, true] {
                let variant = lib
                    .shaders
                    .iter()
                    .flat_map(|s| &s.variants)
                    .find(|v| {
                        v.role == role
                            && v.values.get(keyword) == Some(&VariantValue::Bool(enabled))
                    })
                    .unwrap_or_else(|| panic!("{platform}: missing {role} {keyword}={enabled}"));
                if keyword == "USE_ALPHA_MASK" {
                    assert_eq!(variant.capabilities.has_alpha_clip, enabled);
                    assert!(
                        variant
                            .bindings
                            .iter()
                            .any(|b| b.name == "lightmap" && b.group == 2 && b.binding == 1)
                    );
                }
                let fs = variant
                    .stages
                    .iter()
                    .find(|s| s.kind == Stage::Fragment)
                    .unwrap();
                match (&lib.blobs[fs.blob_index as usize].payload, target) {
                    (StageBlobPayload::Wgsl(code), ShaderTarget::Web) => assert!(!code.is_empty()),
                    (StageBlobPayload::Spirv(words), ShaderTarget::Vulkan) => {
                        assert_eq!(words[0], 0x0723_0203)
                    }
                    _ => panic!("{platform}: unexpected {role} shader payload"),
                }
            }
        }
    }
}
