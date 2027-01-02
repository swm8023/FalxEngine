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

#[test]
#[ignore = "FALX_LEGACY_DEPTH_LIBS must list existing FLXSHD02 archives with rigid user_globals"]
fn legacy_surface_depth_archives() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let files = std::env::var_os("FALX_LEGACY_DEPTH_LIBS").unwrap();
    assert!(!files.is_empty());
    let mut failures = Vec::new();
    for file in std::env::split_paths(&files) {
        let bytes = std::fs::read(root.join(&file)).unwrap();
        let lib = ShaderLibraryV2::decode(&bytes).unwrap();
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
        // Exercise the validator independently of hot reload. Log whether
        // metadata-only edits would trigger that validation on a cached index.
        let mut changed = lib.clone();
        let globals = shadow_depth(&mut changed, true)
            .bindings
            .iter_mut()
            .find(|b| b.name == "user_globals")
            .unwrap();
        globals.fields[1].offset += 4;
        assert!(check_contracts(&changed).unwrap_err().0.contains("offset"));
        eprintln!(
            "{} validated, offset-only change invalidated index = {}",
            file.display(),
            ShaderIndex::build(&lib).ensure_library(&changed)
        );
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

    let reject = |name: &str, edit: fn(&mut Binding)| {
        let mut bad = lib.clone();
        let depth = shadow_depth(&mut bad, true);
        edit(depth.bindings.iter_mut().find(|b| b.name == name).unwrap());
        let err = check_contracts(&bad).unwrap_err();
        assert!(err.0.contains(name) && err.0.contains(manifest), "{err}");
    };
    reject("user_globals", |b| b.binding = 11);
    reject("user_globals", |b| b.minimum_size = Some(144));
    reject("user_globals", |b| b.fields[1].offset = 0);
    reject("user_globals", |b| b.kind = BindingKind::Sampler);
    reject("material_heap", |b| {
        b.kind = BindingKind::Storage { read_only: false }
    });
    reject("offset_map", |b| b.kind = BindingKind::TextureCube);
    reject("sampler_linear_repeat", |b| b.binding = 14);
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
