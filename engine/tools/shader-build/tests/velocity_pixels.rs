//! Runtime routing and fresh WebGPU input for the temporal velocity and response tests.
use falx_runtime::{
    fileloader::{
        cooked::AlphaMode, material_v2::MaterialBlendMode, shader::VariantValue::Bool,
        shader_v2::ShaderLibraryV2,
    },
    render::{
        scene_draw::{CullViewId, PassTag, RendererListFilter},
        shader::ShaderIndex,
    },
    rhi::gfx::Blend,
};
use falx_shader_build::{ProjectSources, ShaderCompileRequestV2, ShaderTarget, build_library_v2};
use std::{collections::BTreeMap, path::Path};

// Like the skinned foliage fixture in assets/tests.rs, but linear in each
// input so that the expected displacement is exact even inside a triangle.
const LEAF: &str = r#"
import falx::surface::{VertexIn, VertexOutput, FragmentIn, SurfaceData, default_vertex_output, default_surface};
@shader(shading_model(unlit), blend(opaque), cull(none))
@material_params
struct MaterialParams {
    @default(0.125) rate: f32,
    @default(0.5) alpha_cutoff: f32,
};
@keyword
override USE_WAVE: bool = false;

fn eval_vertex(v: VertexIn, mat: MaterialParams) -> VertexOutput {
    var out = default_vertex_output();
    if (USE_WAVE) {
        let shift = v.time * mat.rate;
        out.world_offset = vec3<f32>(0.25 * v.local_pos.y + shift, 0.5 * v.world_pos.x - shift, 0.0);
    }
    return out;
}
fn eval_alpha_clip(f: FragmentIn, mat: MaterialParams) -> f32 {
    return f.uv0.x - mat.alpha_cutoff + 0.5;
}
fn eval_surface(f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(f);
    s.alpha = f.uv0.x;
    s.alpha_cutoff = mat.alpha_cutoff;
    return s;
}
"#;

const GLASS: &str = r#"
import falx::surface::{FragmentIn, SurfaceData, default_surface};
@shader(shading_model(unlit), blend(transparent), cull(none), depth_write(false))
@material_params
struct MaterialParams {
    @default(vec4(0.5, 0.75, 1.0, 0.5)) tint: vec4<f32>,
};
fn eval_surface(f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(f);
    s.base_color = mat.tint.rgb;
    s.alpha = mat.tint.a;
    return s;
}
"#;

#[test]
fn velocity_routes() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut files = ProjectSources::new();
    let mut surface = |name: &str, code: &str| {
        let path = format!("assets/shaders/{name}.shader.toml");
        let manifest = format!("name = \"{name}\"\nsource = \"{name}.wesl\"\n");
        files.insert(path.clone(), manifest.into_bytes());
        files.insert(
            format!("assets/shaders/{name}.wesl"),
            code.as_bytes().to_vec(),
        );
        ShaderCompileRequestV2::default_only(path)
    };
    let mut leaf = surface("VelocityLeaf", LEAF);
    let glass = surface("VelocityGlass", GLASS);
    let cases = [(false, false), (false, true), (true, false), (true, true)];
    leaf.variant_sets = cases
        .map(|(wave, mask)| {
            BTreeMap::from([
                ("USE_WAVE".into(), Bool(wave)),
                ("USE_ALPHA_MASK".into(), Bool(mask)),
            ])
        })
        .into();
    let requests = [
        leaf,
        glass,
        ShaderCompileRequestV2::default_only("engine/system/velocity.shader.toml"),
        ShaderCompileRequestV2::default_only("engine/system/skinning.shader.toml"),
        // Non-surface keywords expand automatically, including both TAA_REACTIVE values.
        ShaderCompileRequestV2::default_only("engine/system/post-taa.shader.toml"),
    ];
    let bytes = build_library_v2(&root, &files, &requests, ShaderTarget::Web, false)
        .unwrap()
        .encode()
        .unwrap();
    let lib = ShaderLibraryV2::decode(&bytes).unwrap();
    let index = ShaderIndex::build(&lib);
    let shader = |name| lib.shaders.iter().find(|s| s.name == name).unwrap();
    let leaf = shader("VelocityLeaf");
    for ((wave, mask), skinned) in cases
        .into_iter()
        .flat_map(|case| [(case, false), (case, true)])
    {
        let mut state = leaf.default_render_state;
        if mask {
            state.blend = MaterialBlendMode::Mask;
        }
        let keywords = BTreeMap::from([("USE_WAVE".into(), Bool(wave))]);
        let key = index
            .resolve_pass_v2(
                leaf.uid,
                PassTag::Velocity,
                &keywords,
                state,
                skinned,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        let owner = &lib.shaders[key.shader_idx as usize];
        let variant = &owner.variants[key.variant_idx as usize];
        assert_eq!(
            owner.name,
            if wave || mask {
                "VelocityLeaf"
            } else {
                "GeometryPrepass"
            }
        );
        assert_eq!(
            variant.role,
            match (skinned, mask) {
                (false, false) => "velocity_opaque",
                (false, true) => "velocity_mask",
                (true, false) => "velocity_skinned_opaque",
                (true, true) => "velocity_skinned_mask",
            }
        );
        assert_eq!(variant.capabilities.has_wpo, wave);
        assert_eq!(variant.capabilities.has_alpha_clip, mask);
        assert!(key.depth_write);
    }

    let prepass = RendererListFilter::pre_depth(CullViewId::PRIMARY, true);
    assert!(prepass.queue.matches(AlphaMode::Mask));
    assert!(!prepass.queue.matches(AlphaMode::Blend));
    let glass = shader("VelocityGlass");
    let resolve = |tag| {
        index
            .resolve_pass_v2(
                glass.uid,
                tag,
                &glass.default_keywords,
                glass.default_render_state,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
    };
    assert!(resolve(PassTag::Velocity).is_none());
    let forward = resolve(PassTag::Forward).unwrap();
    assert_eq!(forward.blend, Blend::Alpha);
    assert!(!forward.depth_write);

    if let Some(dir) = std::env::var_os("FALX_TEMPORAL_PIXEL_FIXTURE") {
        let dir = dir.to_str().unwrap();
        assert!(
            dir.starts_with("temporal-pixels-")
                && dir.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        );
        let out = root.join("build/verification").join(dir);
        std::fs::write(out.join("temporal.fshader"), bytes).unwrap();
    }
}
