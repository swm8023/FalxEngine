//! Unit tests for Shader & Material 2.0 compiler frontend, pass synthesis,
//! automatic per-pass keyword scope inference, WPO/AlphaClip/PDO fallback gating,
//! nested keyword collapse + Blake3 IR dedup, active param/texture reflection, and WebGPU budgets.

use crate::{
    ShaderTarget,
    frontend::parse_surface_wesl,
    v2::{
        ProjectSources, ShaderCompileRequestV2, build_library_v2, compile_single_shader_v2,
        summarize_shader_audit,
    },
};
use falx_runtime::fileloader::{
    material_v2::MaterialBlendMode,
    shader::{BindingKind, Stage, VariantValue},
    shader_v2::{
        ShaderEntry, ShaderLibraryV2, ShadingModelId, TextureDim, TextureFallback, UiWidgetKind,
    },
    uid::AssetUid,
};
use std::collections::BTreeMap;

/// Minimal self-contained `falx::*` Surface 2.0 engine module stubs for isolated compiler tests.
fn stub_engine_modules() -> ProjectSources {
    let mut map = ProjectSources::new();
    map.insert(
        "engine/scene_common.wesl".into(),
        r#"
public struct View {
    view_projection: mat4x4<f32>,
    eye: vec4<f32>,
    planar_plane: vec4<f32>,
};
public struct ShadowView {
    light_view_projection: mat4x4<f32>,
    clip_plane: vec4<f32>,
};
public struct GeometryView {
    vp: mat4x4<f32>,
    previous_vp: mat4x4<f32>,
    jitter: vec4<f32>,
};
public struct PlanarDepthView {
    vp: mat4x4<f32>,
    clip_plane: vec4<f32>,
};
public struct UserGlobals {
    time: vec4<f32>,
    wind: vec4<f32>,
    custom: array<vec4<f32>, 8>,
};
public struct Object {
    model_rows: array<vec4<f32>, 3>,
    normal_meta: array<vec4<f32>, 3>,
    prev_model_rows: array<vec4<f32>, 3>,
    lightmap_uv: vec4<f32>,
    custom_data: array<vec4<f32>, 2>,
};
@group(0) @binding(12) public var<uniform> user_globals: UserGlobals;
@group(0) @binding(13) public var sampler_linear_repeat: sampler;
@group(0) @binding(14) public var sampler_linear_clamp: sampler;
@group(0) @binding(15) public var sampler_nearest_clamp: sampler;
@group(0) @binding(16) public var sampler_aniso_repeat: sampler;

public fn transform_world_position(obj: Object, p: vec3<f32>) -> vec4<f32> {
    let q = vec4<f32>(p, 1.0);
    return vec4<f32>(dot(obj.model_rows[0], q), dot(obj.model_rows[1], q), dot(obj.model_rows[2], q), 1.0);
}
public fn transform_prev_world_position(obj: Object, p: vec3<f32>) -> vec4<f32> {
    let q = vec4<f32>(p, 1.0);
    return vec4<f32>(dot(obj.prev_model_rows[0], q), dot(obj.prev_model_rows[1], q), dot(obj.prev_model_rows[2], q), 1.0);
}
public fn transform_world_normal(obj: Object, n: vec3<f32>) -> vec3<f32> {
    return obj.normal_meta[0].xyz * n.x + obj.normal_meta[1].xyz * n.y + obj.normal_meta[2].xyz * n.z;
}
public fn transform_world_tangent(obj: Object, t: vec4<f32>) -> vec4<f32> {
    let wt = vec3<f32>(dot(obj.model_rows[0].xyz, t.xyz), dot(obj.model_rows[1].xyz, t.xyz), dot(obj.model_rows[2].xyz, t.xyz));
    return vec4<f32>(wt, t.w);
}
public fn object_has_prev_transform(obj: Object) -> bool {
    return (bitcast<u32>(obj.normal_meta[1].w) & 1u) != 0u;
}
public fn outside_planar_clip(plane: vec4<f32>, world: vec3<f32>) -> bool {
    return dot(plane, vec4<f32>(world, 1.0)) < 0.0004;
}
"#
        .as_bytes()
        .to_vec(),
    );
    map.insert(
        "engine/surface.wesl".into(),
        r#"
public struct VertexIn {
    local_pos: vec3<f32>,
    world_pos: vec3<f32>,
    world_normal: vec3<f32>,
    world_tangent: vec4<f32>,
    uv0: vec2<f32>,
    uv1: vec2<f32>,
    color: vec4<f32>,
    extra: vec4<f32>,
    object_index: u32,
    material_index: u32,
    custom_data: array<vec4<f32>, 2>,
    time: f32,
    prev_time: f32,
};
public struct VertexOutput {
    world_offset: vec3<f32>,
    normal_override: vec3<f32>,
    use_normal_override: u32,
};
public struct FragmentIn {
    world_pos: vec3<f32>,
    world_normal: vec3<f32>,
    world_tangent: vec4<f32>,
    uv0: vec2<f32>,
    uv1: vec2<f32>,
    color: vec4<f32>,
    clip_pos: vec4<f32>,
    front_facing: bool,
    view_dir: vec3<f32>,
    object_index: u32,
    material_index: u32,
    custom_data: array<vec4<f32>, 2>,
    time: f32,
    prev_time: f32,
};
public struct SurfaceData {
    base_color: vec3<f32>,
    normal_ws: vec3<f32>,
    metallic: f32,
    roughness: f32,
    specular: f32,
    ao: f32,
    emissive: vec3<f32>,
    alpha: f32,
    alpha_cutoff: f32,
};
public struct LightingContext {
    view_dir: vec3<f32>,
    time: f32,
};
public fn default_vertex_output() -> VertexOutput {
    return VertexOutput(vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0), 0u);
}
public fn default_surface(in_f: FragmentIn) -> SurfaceData {
    return SurfaceData(vec3<f32>(1.0), normalize(in_f.world_normal), 0.0, 0.5, 0.5, 1.0, vec3<f32>(0.0), 1.0, 0.5);
}
public fn make_vertex_in(
    local_pos: vec3<f32>, world_pos: vec3<f32>, world_normal: vec3<f32>, world_tangent: vec4<f32>,
    uv0: vec2<f32>, uv1: vec2<f32>, color: vec4<f32>, extra: vec4<f32>,
    object_index: u32, material_index: u32, custom_data: array<vec4<f32>, 2>,
    time: f32, prev_time: f32,
) -> VertexIn {
    return VertexIn(local_pos, world_pos, world_normal, world_tangent, uv0, uv1, color, extra, object_index, material_index, custom_data, time, prev_time);
}
public fn make_fragment_in(
    world_pos: vec3<f32>, world_normal: vec3<f32>, world_tangent: vec4<f32>,
    uv0: vec2<f32>, uv1: vec2<f32>, color: vec4<f32>, clip_pos: vec4<f32>,
    front_facing: bool, eye: vec3<f32>, object_index: u32, material_index: u32,
    custom_data: array<vec4<f32>, 2>, time: f32, prev_time: f32,
) -> FragmentIn {
    return FragmentIn(world_pos, world_normal, world_tangent, uv0, uv1, color, clip_pos, front_facing, normalize(eye - world_pos), object_index, material_index, custom_data, time, prev_time);
}
"#
        .as_bytes()
        .to_vec(),
    );
    map.insert(
        "engine/gbuffer.wesl".into(),
        r#"
public struct GBufferOutputs {
    @location(0) scene_color: vec4<f32>,
    @location(1) gb_a: vec4<f32>,
    @location(2) gb_b: vec4<f32>,
    @location(3) gb_c: vec4<f32>,
    @location(4) gb_d: vec4<f32>,
};
public fn pack_gbuffer(c: vec4<f32>) -> GBufferOutputs {
    return GBufferOutputs(c, vec4<f32>(0.5), c, vec4<f32>(0.0), vec4<f32>(0.0));
}
"#
        .as_bytes()
        .to_vec(),
    );
    map.insert(
        "engine/passes.wesl".into(),
        r#"
import falx::scene_common::{View, Object, UserGlobals, user_globals, sampler_linear_clamp};
import falx::surface::{FragmentIn, SurfaceData, LightingContext};
import falx::gbuffer::{GBufferOutputs, pack_gbuffer};

@group(0) @binding(0) public var<uniform> view: View;
@group(0) @binding(1) public var shadow_map: texture_depth_2d;
@group(0) @binding(2) public var shadow_sampler: sampler_comparison;
@group(0) @binding(3) public var irradiance_map: texture_cube<f32>;
@group(0) @binding(4) public var prefilter_map: texture_cube<f32>;
@group(0) @binding(5) public var brdf_lut: texture_2d<f32>;
@group(0) @binding(6) public var ibl_sampler: sampler;
@group(0) @binding(7) public var screen_ao: texture_2d<f32>;
@group(0) @binding(8) public var screen_ssr: texture_2d<f32>;
@group(0) @binding(11) public var<storage, read> light_tiles: array<vec2<u32>>;
@group(2) @binding(0) public var<storage, read> objects: array<Object>;
@group(2) @binding(1) public var lightmap: texture_2d<f32>;
@group(2) @binding(2) public var planar_color: texture_2d<f32>;

public fn make_lighting_context(fin: FragmentIn) -> LightingContext {
    return LightingContext(fin.view_dir, user_globals.time.x);
}

public fn evaluate_unlit_surface(
    fin: FragmentIn,
    surface: SurfaceData,
) -> vec4<f32> {
    return vec4<f32>(surface.base_color + surface.emissive, surface.alpha);
}

public fn evaluate_forward_surface(
    fin: FragmentIn,
    surface: SurfaceData,
    shading_model: u32,
    obj: Object,
) -> vec4<f32> {
    // Reference canonical Forward Group 0 + Group 2 textures (8 textures total) so WebGPU 16-texture budget tests are realistic.
    let s0 = textureSampleCompareLevel(shadow_map, shadow_sampler, fin.uv0, 0.5);
    let s1 = textureSampleLevel(irradiance_map, ibl_sampler, surface.normal_ws, 0.0).rgb;
    let s2 = textureSampleLevel(prefilter_map, ibl_sampler, surface.normal_ws, 0.0).rgb;
    let s3 = textureSampleLevel(brdf_lut, ibl_sampler, fin.uv0, 0.0).rg;
    let s4 = textureSampleLevel(screen_ao, ibl_sampler, fin.uv0, 0.0).r;
    let s5 = textureLoad(screen_ssr, vec2<i32>(0, 0), 0).x;
    let s8 = textureSampleLevel(lightmap, sampler_linear_clamp, fin.uv1, 0.0).rgb;
    let s9 = textureSampleLevel(planar_color, sampler_linear_clamp, fin.uv0, 0.0).rgb;
    let t_cnt = f32(light_tiles[0].x) * 0.0;
    let ndl = max(dot(normalize(surface.normal_ws), vec3<f32>(0.0, 1.0, 0.0)), 0.1) * s0;
    let env = (s1 + s2 + s8 + s9) * (s3.x * 0.0 + s4 * 0.0 + s5 * 0.0 + t_cnt);
    return vec4<f32>(surface.base_color * ndl + env + surface.emissive, surface.alpha);
}

public fn pack_surface_gbuffer(
    fin: FragmentIn,
    surface: SurfaceData,
    shading_model: u32,
    obj: Object,
) -> GBufferOutputs {
    return pack_gbuffer(vec4<f32>(surface.base_color + surface.emissive, surface.alpha));
}
"#
        .as_bytes()
        .to_vec(),
    );
    map
}

#[test]
fn frontend_parses_single_file_annotations_and_chinese_doc_comments() {
    let src = r#"
import falx::surface::{FragmentIn, SurfaceData, default_surface};

@shader(shading_model(subsurface), blend(opaque), cull(back))
@lock_static_switches
@material_params
struct MaterialParams {
    /// 基础粗糙度 | group: 表面属性 | order: 20 | tip: 控制高光扩散程度
    @default(0.45)
    @range(0.04, 1.0)
    roughness: f32,

    /// 基础颜色 | group: 表面属性 | order: 10
    @default(vec4(0.9, 0.7, 0.6, 1.0))
    @color
    base_color: vec4<f32>,

    /// 粗糙度区间 | group: 细节
    @default(vec2(0.1, 0.9))
    @mixvec(min_rough(0.0, 1.0), max_rough(0.0, 1.0))
    rough_range: vec2<f32>,
};

/// 漫反射贴图 | group: 贴图 | channels: RGB=基础色, A=不透明度
@material_texture
@srgb
@default_tex(white)
@bind_keyword(USE_ALBEDO_MAP)
@sampler(linear_repeat)
var albedo_map: texture_2d<f32>;

/// 地形纹理数组 | group: 贴图
@material_texture
@default_tex(white)
@sampler(terrain_sampler)
var terrain_layers: texture_2d_array<f32>;

@material_sampler
@sampler_desc(address(repeat), filtering(linear), aniso(8))
var terrain_sampler: sampler;

/// 启用漫反射贴图 | group: 功能开关
@keyword
override USE_ALBEDO_MAP: bool = false;

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    s.base_color = mat.base_color.rgb;
    s.roughness = mat.roughness;
    return s;
}
"#;
    let uid = AssetUid::deterministic("test", "/assets/shaders/skin");
    let parsed = parse_surface_wesl(uid, "皮肤2.0", "assets/shaders/skin.wesl", src).unwrap();
    assert_eq!(parsed.shading_model, ShadingModelId::Subsurface);
    assert!(parsed.lock_static_switches);
    assert_eq!(parsed.default_render_state.blend, MaterialBlendMode::Opaque);
    // Packed alignment descending: base_color (offset 0), rough_range (offset 16), roughness (offset 24)
    assert_eq!(parsed.layout.params[0].name, "base_color");
    assert_eq!(parsed.layout.params[0].offset, 0);
    assert_eq!(parsed.layout.params[1].name, "rough_range");
    assert_eq!(parsed.layout.params[1].offset, 16);
    assert_eq!(parsed.layout.params[2].name, "roughness");
    assert_eq!(parsed.layout.params[2].offset, 24);
    assert_eq!(parsed.layout.stride_bytes, 32);

    assert_eq!(parsed.layout.textures.len(), 2);
    assert_eq!(parsed.layout.textures[0].binding, 1);
    assert!(parsed.layout.textures[0].expected_srgb);
    assert_eq!(parsed.layout.textures[0].default_fallback, TextureFallback::White);
    assert_eq!(parsed.layout.textures[1].binding, 2);
    assert_eq!(parsed.layout.textures[1].dim, TextureDim::D2Array);
    assert_eq!(parsed.layout.samplers.len(), 1);
    assert_eq!(parsed.layout.samplers[0].binding, 3);
    assert_eq!(parsed.layout.samplers[0].default_desc.anisotropy, 8);

    // Check UTF-8 Chinese UI schema extraction
    let ui_base = parsed.ui_schema.params.iter().find(|p| p.name == "base_color").unwrap();
    assert_eq!(ui_base.display_name, "基础颜色");
    assert_eq!(ui_base.group, "表面属性");
    assert_eq!(ui_base.widget, UiWidgetKind::Color { hdr: false });

    let ui_rough = parsed.ui_schema.params.iter().find(|p| p.name == "roughness").unwrap();
    assert_eq!(ui_rough.display_name, "基础粗糙度");
    assert_eq!(ui_rough.tooltip, "控制高光扩散程度");
    assert_eq!(ui_rough.widget, UiWidgetKind::Slider { min: 0.04, max: 1.0 });

    let ui_tex = parsed.ui_schema.textures.iter().find(|t| t.name == "albedo_map").unwrap();
    assert_eq!(ui_tex.display_name, "漫反射贴图");
    assert_eq!(ui_tex.channel_hints[0].as_deref(), Some("基础色"));
    assert_eq!(ui_tex.channel_hints[3].as_deref(), Some("不透明度"));
    assert_eq!(ui_tex.bind_keyword.as_deref(), Some("USE_ALBEDO_MAP"));
}

#[test]
fn auto_keyword_scope_wpo_fallback_gating_nested_dedup_and_active_reflection() {
    let mut files = stub_engine_modules();
    files.insert(
        "assets/shaders/foliage.shader.toml".into(),
        "name = \"WindFoliage\"\nsource = \"foliage.wesl\"\n"
            .as_bytes()
            .to_vec(),
    );
    files.insert(
        "assets/shaders/foliage.wesl".into(),
        r#"
import falx::surface::{VertexIn, VertexOutput, FragmentIn, SurfaceData, default_vertex_output, default_surface};

@shader(shading_model(foliage), blend(opaque), cull(none))
@material_params
struct MaterialParams {
    @default(vec4(0.3, 0.7, 0.2, 1.0))
    @color
    base_color: vec4<f32>,

    @default(0.15)
    @range(0.0, 1.0)
    wind_strength: f32,

    @default(0.5)
    @range(0.0, 1.0)
    detail_strength: f32,
};

@material_texture
@srgb
@default_tex(white)
var albedo_map: texture_2d<f32>;

@material_texture
@default_tex(flat_normal)
var detail_map: texture_2d<f32>;

@keyword
override USE_WIND: bool = false;

@keyword
override USE_DETAIL: bool = false;

@keyword
override USE_DETAIL_NORMAL: bool = false;

fn eval_vertex(in_v: VertexIn, mat: MaterialParams) -> VertexOutput {
    var out = default_vertex_output();
    if (USE_WIND) {
        out.world_offset = vec3<f32>(sin(in_v.time + in_v.world_pos.x) * mat.wind_strength, 0.0, 0.0);
    }
    return out;
}

fn eval_alpha_clip(in_f: FragmentIn, mat: MaterialParams) -> f32 {
    return textureSample(albedo_map, sampler_linear_repeat, in_f.uv0).a * mat.base_color.a;
}

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    let tex = textureSample(albedo_map, sampler_linear_repeat, in_f.uv0);
    s.base_color = mat.base_color.rgb * tex.rgb;
    s.alpha = tex.a * mat.base_color.a;
    if (USE_DETAIL) {
        s.roughness = clamp(0.5 - mat.detail_strength * 0.2, 0.04, 1.0);
        if (USE_DETAIL_NORMAL) {
            let dn = textureSample(detail_map, sampler_linear_repeat, in_f.uv0 * 4.0).xyz;
            s.normal_ws = normalize(in_f.world_normal + dn * 0.1);
        }
    }
    return s;
}
"#
        .as_bytes()
        .to_vec(),
    );

    let mk_set = |wind: bool, detail: bool, detail_n: bool, mask: bool| {
        BTreeMap::from([
            ("USE_WIND".into(), VariantValue::Bool(wind)),
            ("USE_DETAIL".into(), VariantValue::Bool(detail)),
            ("USE_DETAIL_NORMAL".into(), VariantValue::Bool(detail_n)),
            ("USE_ALPHA_MASK".into(), VariantValue::Bool(mask)),
        ])
    };
    let req = ShaderCompileRequestV2 {
        manifest_path: "assets/shaders/foliage.shader.toml".into(),
        variant_sets: vec![
            mk_set(false, false, false, false),
            mk_set(false, false, true, false), // nested dead USE_DETAIL_NORMAL -> must dedup with above!
            mk_set(true, true, true, false),   // WPO active -> MUST NOT fallback to default!
            mk_set(false, false, false, true), // AlphaClip active -> MUST NOT fallback to default!
        ],
        platform: None,
        quality: None,
    };

    let res = compile_single_shader_v2(crate::workspace_root(), &files, &req, ShaderTarget::Web)
        .unwrap();

    // 1. Auto keyword scope inference:
    // Shadow / PreDepth / Velocity / Planar MUST include USE_WIND and MUST EXCLUDE shading-only USE_DETAIL / USE_DETAIL_NORMAL!
    for geo_pass in ["shadow", "pre_depth", "velocity", "planar"] {
        let scope = &res.entry.inferred_pass_keywords[geo_pass];
        assert!(scope.contains(&"USE_WIND".to_owned()), "{geo_pass} missing USE_WIND: {scope:?}");
        assert!(
            !scope.contains(&"USE_DETAIL".to_owned()) && !scope.contains(&"USE_DETAIL_NORMAL".to_owned()),
            "{geo_pass} leaked shading-only keywords: {scope:?}"
        );
    }
    let fwd_scope = &res.entry.inferred_pass_keywords["forward"];
    assert!(fwd_scope.contains(&"USE_WIND".to_owned()));
    assert!(fwd_scope.contains(&"USE_DETAIL".to_owned()));
    assert!(fwd_scope.contains(&"USE_DETAIL_NORMAL".to_owned()));

    // 2. Strict WPO & AlphaClip Default-fallback gating on shadow pass!
    let shadow_vars: Vec<_> = res.entry.variants.iter().filter(|v| v.pass == "shadow").collect();
    let v_rigid = shadow_vars
        .iter()
        .find(|v| {
            v.values.get("USE_WIND") == Some(&VariantValue::Bool(false))
                && v.values.get("USE_ALPHA_MASK") == Some(&VariantValue::Bool(false))
        })
        .unwrap();
    assert!(!v_rigid.capabilities.has_wpo);
    assert!(!v_rigid.capabilities.has_alpha_clip);
    assert!(v_rigid.capabilities.can_fallback_default_shadow_depth);

    let v_wind = shadow_vars
        .iter()
        .find(|v| {
            v.values.get("USE_WIND") == Some(&VariantValue::Bool(true))
                && v.values.get("USE_ALPHA_MASK") == Some(&VariantValue::Bool(false))
        })
        .unwrap();
    assert!(v_wind.capabilities.has_wpo);
    assert!(!v_wind.capabilities.can_fallback_default_shadow_depth);

    let v_mask = shadow_vars
        .iter()
        .find(|v| {
            v.values.get("USE_WIND") == Some(&VariantValue::Bool(false))
                && v.values.get("USE_ALPHA_MASK") == Some(&VariantValue::Bool(true))
        })
        .unwrap();
    assert!(v_mask.capabilities.has_alpha_clip);
    assert!(!v_mask.capabilities.can_fallback_default_shadow_depth);
    assert_eq!(v_mask.role, "shadow_mask");

    // 3. Nested dead keyword Blake3 IR dedup + Active param/texture reflection on forward pass!
    let fwd_vars: Vec<_> = res.entry.variants.iter().filter(|v| v.pass == "forward").collect();
    let f_no_detail_a = fwd_vars
        .iter()
        .find(|v| {
            v.values.get("USE_DETAIL") == Some(&VariantValue::Bool(false))
                && v.values.get("USE_DETAIL_NORMAL") == Some(&VariantValue::Bool(false))
                && v.values.get("USE_ALPHA_MASK") == Some(&VariantValue::Bool(false))
        })
        .unwrap();
    let f_no_detail_b = fwd_vars
        .iter()
        .find(|v| {
            v.values.get("USE_DETAIL") == Some(&VariantValue::Bool(false))
                && v.values.get("USE_DETAIL_NORMAL") == Some(&VariantValue::Bool(true))
                && v.values.get("USE_ALPHA_MASK") == Some(&VariantValue::Bool(false))
        })
        .unwrap();
    // Exact same fragment blob_index because USE_DETAIL=false pruned USE_DETAIL_NORMAL completely!
    assert_eq!(f_no_detail_a.stages[1].blob_index, f_no_detail_b.stages[1].blob_index);

    // Active param/texture reflection: detail_strength & detail_map absent when USE_DETAIL=false, present when true!
    let detail_param_idx = res.entry.layout.param_index("detail_strength").unwrap() as u16;
    let detail_tex_idx = res
        .entry
        .layout
        .textures
        .iter()
        .position(|t| t.name == "detail_map")
        .unwrap() as u16;
    assert!(!f_no_detail_a.capabilities.active_params.contains(&detail_param_idx));
    assert!(!f_no_detail_a.capabilities.active_textures.contains(&detail_tex_idx));

    let f_full = fwd_vars
        .iter()
        .find(|v| v.values.get("USE_DETAIL") == Some(&VariantValue::Bool(true)))
        .unwrap();
    assert!(f_full.capabilities.active_params.contains(&detail_param_idx));
    assert!(f_full.capabilities.active_textures.contains(&detail_tex_idx));

    // 4. Audit & FLXSHD02 binary roundtrip
    let audit = summarize_shader_audit(&res);
    assert!(audit.dedup_ratio > 0.0, "expected Blake3 blob dedup > 0: {audit:?}");
    let lib = build_library_v2(crate::workspace_root(), &files, &[req], ShaderTarget::Web, true).unwrap();
    let bin = lib.encode().unwrap();
    let dec = ShaderLibraryV2::decode(&bin).unwrap();
    assert_eq!(dec, lib);
}

#[test]
fn rejects_exceeding_webgpu_16_sampled_textures_per_stage() {
    let mut files = stub_engine_modules();
    files.insert(
        "assets/shaders/too_many.shader.toml".into(),
        "name = \"TooMany\"\nsource = \"too_many.wesl\"\n"
            .as_bytes()
            .to_vec(),
    );
    // Forward Group 0 now binds 6 sampled textures + Group 2 binds 2 = 8; adding 9 active material textures = 17 > 16!
    let mut wesl = String::from(
        "import falx::surface::{FragmentIn, SurfaceData, default_surface};\n\
         @shader(shading_model(default_lit))\n\
         @material_params struct MaterialParams { @default(1.0) s: f32 };\n",
    );
    for i in 0..9 {
        wesl.push_str(&format!(
            "@material_texture var t{i}: texture_2d<f32>;\n"
        ));
    }
    wesl.push_str("fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {\n    var s = default_surface(in_f);\n    var acc = vec3<f32>(0.0);\n");
    for i in 0..9 {
        wesl.push_str(&format!(
            "    acc += textureSample(t{i}, sampler_linear_repeat, in_f.uv0).rgb;\n"
        ));
    }
    wesl.push_str("    s.base_color = acc;\n    return s;\n}\n");
    files.insert("assets/shaders/too_many.wesl".into(), wesl.into_bytes());

    let err = compile_single_shader_v2(
        crate::workspace_root(),
        &files,
        &ShaderCompileRequestV2::default_only("assets/shaders/too_many.shader.toml"),
        ShaderTarget::Web,
    )
    .unwrap_err();
    assert!(
        err.message.contains("exceeding WebGPU baseline limit of 16"),
        "{err}"
    );
    assert_eq!(err.file, "assets/shaders/too_many.wesl");
}

#[test]
fn forward_8_textures_and_forward_lite_12_textures_fit_within_webgpu_16_limit() {
    use falx_runtime::fileloader::shader_v2::{
        CANONICAL_V2_FORWARD_GROUP0, CANONICAL_V2_FORWARD_LITE_GROUP0,
        effective_layout_groups_v2,
    };

    // 1. DefaultLit Forward with 8 material textures (+ 6 G0 + 2 G2 = 16 exact).
    let mut files = stub_engine_modules();
    files.insert(
        "assets/shaders/lit8.shader.toml".into(),
        "name = \"Lit8\"\nsource = \"lit8.wesl\"\n".as_bytes().to_vec(),
    );
    let mut lit8 = String::from(
        "import falx::surface::{FragmentIn, SurfaceData, default_surface};\n\
         @shader(shading_model(default_lit))\n\
         @material_params struct MaterialParams { @default(1.0) s: f32 };\n",
    );
    for i in 0..8 {
        lit8.push_str(&format!("@material_texture var t{i}: texture_2d<f32>;\n"));
    }
    lit8.push_str("fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {\n    var s = default_surface(in_f);\n    var acc = vec3<f32>(0.0);\n");
    for i in 0..8 {
        lit8.push_str(&format!("    acc += textureSample(t{i}, sampler_linear_repeat, in_f.uv0).rgb;\n"));
    }
    lit8.push_str("    s.base_color = acc;\n    return s;\n}\n");
    files.insert("assets/shaders/lit8.wesl".into(), lit8.into_bytes());

    let lit8_res = compile_single_shader_v2(
        crate::workspace_root(),
        &files,
        &ShaderCompileRequestV2::default_only("assets/shaders/lit8.shader.toml"),
        ShaderTarget::Web,
    )
    .expect("DefaultLit with 8 material textures must compile within 16-texture budget");
    let lit8_fwd = lit8_res
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "forward")
        .unwrap();
    let lit8_groups = effective_layout_groups_v2(&lit8_fwd.role, &lit8_fwd.bindings);
    assert_eq!(lit8_groups[0].len(), CANONICAL_V2_FORWARD_GROUP0.len());
    assert_eq!(lit8_groups[2].len(), 3);
    let lit8_total_tex: usize = lit8_groups
        .iter()
        .flat_map(|g| g.iter())
        .filter(|b| b.fragment && crate::v2::is_sampled_texture_kind(b.kind))
        .count();
    assert_eq!(lit8_total_tex, 16, "6 G0 + 8 G1 + 2 G2 = 16 textures");

    // 2. Unlit with 12 material textures -> auto-selects CANONICAL_V2_FORWARD_LITE_GROUP0 (0 engine textures).
    files.insert(
        "assets/shaders/unlit12.shader.toml".into(),
        "name = \"Unlit12\"\nsource = \"unlit12.wesl\"\n".as_bytes().to_vec(),
    );
    let mut unlit12 = String::from(
        "import falx::surface::{FragmentIn, SurfaceData, default_surface};\n\
         @shader(shading_model(unlit))\n\
         @material_params struct MaterialParams { @default(1.0) s: f32 };\n",
    );
    for i in 0..12 {
        unlit12.push_str(&format!("@material_texture var t{i}: texture_2d<f32>;\n"));
    }
    unlit12.push_str("fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {\n    var s = default_surface(in_f);\n    var acc = vec3<f32>(0.0);\n");
    for i in 0..12 {
        unlit12.push_str(&format!("    acc += textureSample(t{i}, sampler_linear_repeat, in_f.uv0).rgb;\n"));
    }
    unlit12.push_str("    s.base_color = acc;\n    return s;\n}\n");
    files.insert("assets/shaders/unlit12.wesl".into(), unlit12.into_bytes());

    let unlit12_res = compile_single_shader_v2(
        crate::workspace_root(),
        &files,
        &ShaderCompileRequestV2::default_only("assets/shaders/unlit12.shader.toml"),
        ShaderTarget::Web,
    )
    .expect("Unlit with 12 material textures must compile using Forward-Lite group0");
    let unlit12_fwd = unlit12_res
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "forward")
        .unwrap();
    let unlit12_groups = effective_layout_groups_v2(&unlit12_fwd.role, &unlit12_fwd.bindings);
    assert_eq!(unlit12_groups[0].len(), CANONICAL_V2_FORWARD_LITE_GROUP0.len());
    assert_eq!(unlit12_groups[2].len(), 1, "Unlit uses minimal Object-only Group 2");
    let unlit12_total_tex: usize = unlit12_groups
        .iter()
        .flat_map(|g| g.iter())
        .filter(|b| b.fragment && crate::v2::is_sampled_texture_kind(b.kind))
        .count();
    assert_eq!(unlit12_total_tex, 12, "0 G0 + 12 G1 + 0 G2 = 12 textures");

    // 3. CustomForward with 14 material textures -> also selects Forward-Lite group0 + minimal group2.
    files.insert(
        "assets/shaders/custom14.shader.toml".into(),
        "name = \"Custom14\"\nsource = \"custom14.wesl\"\n".as_bytes().to_vec(),
    );
    let mut custom14 = String::from(
        "import falx::surface::{FragmentIn, SurfaceData, LightingContext, default_surface};\n\
         @shader(shading_model(custom_forward))\n\
         @material_params struct MaterialParams { @default(1.0) s: f32 };\n",
    );
    for i in 0..14 {
        custom14.push_str(&format!("@material_texture var t{i}: texture_2d<f32>;\n"));
    }
    custom14.push_str("fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {\n    var s = default_surface(in_f);\n    var acc = vec3<f32>(0.0);\n");
    for i in 0..14 {
        custom14.push_str(&format!("    acc += textureSample(t{i}, sampler_linear_repeat, in_f.uv0).rgb;\n"));
    }
    custom14.push_str("    s.base_color = acc;\n    return s;\n}\nfn eval_custom_lighting(in_f: FragmentIn, s: SurfaceData, ctx: LightingContext) -> vec4<f32> {\n    return vec4<f32>(s.base_color * (0.5 + 0.5 * ctx.time), s.alpha);\n}\n");
    files.insert("assets/shaders/custom14.wesl".into(), custom14.into_bytes());

    let custom14_res = compile_single_shader_v2(
        crate::workspace_root(),
        &files,
        &ShaderCompileRequestV2::default_only("assets/shaders/custom14.shader.toml"),
        ShaderTarget::Web,
    )
    .expect("CustomForward with 14 material textures must compile using Forward-Lite group0");
    let custom14_fwd = custom14_res
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "forward")
        .unwrap();
    let custom14_groups = effective_layout_groups_v2(&custom14_fwd.role, &custom14_fwd.bindings);
    assert_eq!(custom14_groups[0].len(), CANONICAL_V2_FORWARD_LITE_GROUP0.len());
    assert_eq!(custom14_groups[2].len(), 1);
}

#[test]
fn condcomp_if_scope_extra_pass_stripper_spirv_and_line_diagnostics() {
    let mut files = stub_engine_modules();
    files.insert(
        "assets/shaders/toon.shader.toml".into(),
        r#"
name = "ToonOutline"
source = "toon.wesl"

[stripper]
exclude = [
    { USE_GLOW = true, USE_RIM = true }
]
skip_passes = ["planar"]
"#
        .as_bytes()
        .to_vec(),
    );
    files.insert(
        "assets/shaders/toon.wesl".into(),
        r#"
import falx::surface::{VertexIn, VertexOutput, FragmentIn, SurfaceData, LightingContext, default_vertex_output, default_surface};

@shader(shading_model(custom_forward), blend(opaque), cull(back))
@material_params
struct MaterialParams {
    @default(vec4(0.8, 0.2, 0.2, 1.0))
    @color
    base_color: vec4<f32>,

    @default(0.03)
    @range(0.0, 0.2)
    outline_width: f32,
};

@keyword
override USE_RIM: bool = false;

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    s.base_color = mat.base_color.rgb;
    @if(USE_GLOW) {
        s.emissive = vec3<f32>(0.5, 0.1, 0.0);
    }
    return s;
}

fn eval_custom_lighting(in_f: FragmentIn, s: SurfaceData, ctx: LightingContext) -> vec4<f32> {
    var col = s.base_color + s.emissive;
    if (USE_RIM) {
        let rim = pow(1.0 - max(dot(normalize(s.normal_ws), ctx.view_dir), 0.0), 3.0);
        col += vec3<f32>(rim);
    }
    return vec4<f32>(col, s.alpha);
}

@extra_pass(name(outline), stage(vertex), cull(front), blend(opaque))
fn outline_vs(in_v: VertexIn, mat: MaterialParams) -> VertexOutput {
    var out = default_vertex_output();
    out.world_offset = in_v.world_normal * mat.outline_width;
    return out;
}

@extra_pass(name(outline), stage(fragment), cull(front), blend(opaque))
fn outline_fs(in_f: FragmentIn, mat: MaterialParams) -> vec4<f32> {
    return vec4<f32>(0.05, 0.05, 0.05, 1.0);
}
"#
        .as_bytes()
        .to_vec(),
    );

    let req = ShaderCompileRequestV2 {
        manifest_path: "assets/shaders/toon.shader.toml".into(),
        variant_sets: vec![
            BTreeMap::from([
                ("USE_GLOW".into(), VariantValue::Bool(false)),
                ("USE_RIM".into(), VariantValue::Bool(false)),
            ]),
            BTreeMap::from([
                ("USE_GLOW".into(), VariantValue::Bool(true)),
                ("USE_RIM".into(), VariantValue::Bool(false)),
            ]),
            BTreeMap::from([
                ("USE_GLOW".into(), VariantValue::Bool(true)),
                ("USE_RIM".into(), VariantValue::Bool(true)), // stripped by [stripper] exclude!
            ]),
        ],
        platform: Some("mobile".into()),
        quality: None,
    };

    let res = compile_single_shader_v2(crate::workspace_root(), &files, &req, ShaderTarget::Vulkan)
        .unwrap();

    // CustomForward does not synthesize gbuffer; `[stripper] skip_passes` skips planar; `@extra_pass` synthesizes outline
    assert!(!res.entry.inferred_pass_keywords.contains_key("gbuffer"));
    assert!(!res.entry.inferred_pass_keywords.contains_key("planar"));
    assert!(res.entry.inferred_pass_keywords.contains_key("outline"));

    // `@if(USE_GLOW)` AND `override USE_RIM` are inferred on forward;
    // `eval_custom_lighting`'s `USE_RIM` never leaks into shadow, and neither leaks into `@extra_pass` outline.
    let fwd_scope = &res.entry.inferred_pass_keywords["forward"];
    assert!(fwd_scope.contains(&"USE_GLOW".to_owned()), "{fwd_scope:?}");
    assert!(fwd_scope.contains(&"USE_RIM".to_owned()), "{fwd_scope:?}");
    let shadow_scope = &res.entry.inferred_pass_keywords["shadow"];
    assert!(!shadow_scope.contains(&"USE_RIM".to_owned()), "{shadow_scope:?}");
    let outline_scope = &res.entry.inferred_pass_keywords["outline"];
    assert!(!outline_scope.contains(&"USE_GLOW".to_owned()), "{outline_scope:?}");
    assert!(!outline_scope.contains(&"USE_RIM".to_owned()), "{outline_scope:?}");

    // Even without `eval_alpha_clip`, opaque shadow variants (USE_ALPHA_MASK=false) collapse to the exact same SPIR-V blob!
    let shadow_vars: Vec<_> = res.entry.variants.iter().filter(|v| v.pass == "shadow").collect();
    assert!(shadow_vars.len() >= 2);
    assert_eq!(shadow_vars[0].stages[1].blob_index, shadow_vars[1].stages[1].blob_index);

    // [stripper] exclude removed the (USE_GLOW=true, USE_RIM=true) tuple, leaving 2 forward variants
    let fwd_vars: Vec<_> = res.entry.variants.iter().filter(|v| v.pass == "forward").collect();
    assert_eq!(fwd_vars.len(), 2);
    assert!(!fwd_vars[0].capabilities.supports_deferred);

    // Extra pass outline synthesized with `extra_outline` role
    let outline_vars: Vec<_> = res.entry.variants.iter().filter(|v| v.pass == "outline").collect();
    assert_eq!(outline_vars.len(), 1);
    assert_eq!(outline_vars[0].role, "extra_outline");

    // Vulkan SPIR-V blobs start with valid SPIR-V magic word 0x07230203
    assert!(!res.blobs.is_empty());
    for blob in &res.blobs {
        match &blob.payload {
            falx_runtime::fileloader::shader_v2::StageBlobPayload::Spirv(words) => {
                assert_eq!(words.first().copied(), Some(0x0723_0203));
            }
            other => panic!("expected Spirv artifact, got {other:?}"),
        }
    }

    // Broken `.wesl` reports structured file + line diagnostic back-mapped into user source
    files.insert(
        "assets/shaders/broken.shader.toml".into(),
        "name = \"Broken\"\nsource = \"broken.wesl\"\n".as_bytes().to_vec(),
    );
    files.insert(
        "assets/shaders/broken.wesl".into(),
        "import falx::surface::{FragmentIn, SurfaceData, default_surface};\n\
         @shader(shading_model(default_lit))\n\
         @material_params struct MaterialParams { @default(1.0) x: f32 };\n\
         fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {\n\
             var s = default_surface(in_f);\n\
             s.roughness = undefined_symbol_here;\n\
             return s;\n\
         }\n"
            .as_bytes()
            .to_vec(),
    );
    let err = compile_single_shader_v2(
        crate::workspace_root(),
        &files,
        &ShaderCompileRequestV2::default_only("assets/shaders/broken.shader.toml"),
        ShaderTarget::Web,
    )
    .unwrap_err();
    assert_eq!(err.file, "assets/shaders/broken.wesl");
    assert!(err.line >= 1, "expected valid line number, got {err}");
}

#[test]
fn frontend_parses_shader_domain_hidden_and_category() {
    use falx_runtime::fileloader::shader_v2::ShaderDomain;
    let uid = AssetUid::deterministic("test", "/assets/shaders/hidden_helper");
    let src = r#"
/// 内部模板 | category: Effects/Helpers
@shader(shading_model(unlit), domain(post_process), hidden)
@material_params
struct MaterialParams {
    @default(1.0)
    weight: f32,
};

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    return s;
}
"#;
    let parsed = parse_surface_wesl(uid, "Helper", "assets/shaders/helper.wesl", src).unwrap();
    assert_eq!(parsed.domain, ShaderDomain::PostProcess);
    assert!(parsed.hidden);
    assert_eq!(parsed.category.as_deref(), Some("Effects/Helpers"));
    assert_eq!(parsed.ui_schema.domain, ShaderDomain::PostProcess);
    assert!(parsed.ui_schema.hidden);
    assert_eq!(parsed.ui_schema.category.as_deref(), Some("Effects/Helpers"));
}

fn assert_deferred_lighting_variants(entry: &ShaderEntry) {
    assert_eq!(
        entry.variants.len(),
        8,
        "expected generic and seven specialized variants"
    );
    for sm in 0..=7i32 {
        let variant = entry
            .variants
            .iter()
            .find(|v| v.values.get("DEFERRED_SHADING_MODEL") == Some(&VariantValue::Int(sm)))
            .unwrap_or_else(|| panic!("missing DEFERRED_SHADING_MODEL = {sm} variant"));
        // DefaultLit and Foliage now read the interpolated geometry normal from D.
        let mut bindings = variant.bindings.iter().filter(|b| b.name == "gb_d");
        let d = bindings
            .next()
            .unwrap_or_else(|| panic!("model {sm} missing gb_d"));
        assert!(
            bindings.next().is_none(),
            "model {sm} has duplicate gb_d bindings"
        );
        assert_eq!(
            (d.group, d.binding, d.kind),
            (0, 16, BindingKind::Texture2D)
        );
        assert!(d.stages.contains(&Stage::Fragment));
        let textures = variant
            .bindings
            .iter()
            .filter(|b| {
                b.stages.contains(&Stage::Fragment) && crate::v2::is_sampled_texture_kind(b.kind)
            })
            .count();
        assert!(
            textures <= 15,
            "model {sm} requires {textures} sampled textures (expected <= 15 after SSR extraction)"
        );
    }
}

#[test]
fn builtin_shaders_compile_v2_surface_and_system_across_backends() {
    let root = crate::workspace_root();
    let empty = ProjectSources::new();

    // 1. Built-in StandardLit (`lit.shader.toml`) across default, mask, clearcoat, cloth,
    //    anisotropic, foliage, subsurface, transmission, and all 6 textures enabled simultaneously.
    let all_tex_on = BTreeMap::from([
        ("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(true)),
        ("USE_NORMAL_MAP".into(), VariantValue::Bool(true)),
        ("USE_MR_MAP".into(), VariantValue::Bool(true)),
        ("AO_SOURCE".into(), VariantValue::Int(2)),
        ("USE_EMISSIVE_MAP".into(), VariantValue::Bool(true)),
        ("USE_DETAIL_MAP".into(), VariantValue::Bool(true)),
        ("USE_ALPHA_MASK".into(), VariantValue::Bool(true)),
    ]);
    let sss_on = BTreeMap::from([
        ("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(true)),
        ("SHADING_MODEL".into(), VariantValue::Int(7)),
    ]);
    let glass_on = BTreeMap::from([
        ("USE_TRANSMISSION".into(), VariantValue::Bool(true)),
        ("SHADING_MODEL".into(), VariantValue::Int(2)),
    ]);
    let lit_req = ShaderCompileRequestV2 {
        manifest_path: "engine/surface/lit.shader.toml".into(),
        variant_sets: vec![BTreeMap::new(), all_tex_on, sss_on, glass_on],
        platform: None,
        quality: None,
    };
    let lit_web = compile_single_shader_v2(root, &empty, &lit_req, ShaderTarget::Web)
        .expect("StandardLit WebGPU WGSL build failed");
    assert_eq!(lit_web.entry.name, "StandardLit");
    assert_eq!(
        lit_web.entry.uid,
        falx_runtime::fileloader::uid::builtin_uids::lit_shader()
    );
    assert_eq!(
        lit_web.entry.domain,
        falx_runtime::fileloader::shader_v2::ShaderDomain::Surface
    );
    assert!(!lit_web.entry.hidden);
    assert!(lit_web.entry.inferred_pass_keywords.contains_key("forward"));
    assert!(lit_web.entry.inferred_pass_keywords.contains_key("gbuffer"));
    assert!(lit_web.entry.inferred_pass_keywords.contains_key("shadow"));
    assert!(lit_web.entry.inferred_pass_keywords.contains_key("pre_depth"));
    assert!(lit_web.entry.inferred_pass_keywords.contains_key("velocity"));
    assert!(lit_web.entry.inferred_pass_keywords.contains_key("planar"));
    assert!(lit_web.ui_schema.params.iter().any(|p| p.name == "base_color"));
    assert!(lit_web.ui_schema.params.iter().any(|p| p.name == "subsurface_color"));
    let sm_ui = lit_web
        .ui_schema
        .keywords
        .iter()
        .find(|k| k.name == "SHADING_MODEL")
        .expect("StandardLit must expose SHADING_MODEL enum keyword");
    assert!(sm_ui.surface_option);
    assert_eq!(sm_ui.options.len(), 7);
    assert!(!lit_web.ui_schema.keywords.iter().any(|k| k.name == "USE_CLEARCOAT"));
    let gb_sss = lit_web
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "gbuffer" && v.values.get("SHADING_MODEL") == Some(&VariantValue::Int(7)))
        .expect("missing StandardLit gbuffer Subsurface variant");
    assert_eq!(gb_sss.capabilities.shading_model, ShadingModelId::Subsurface);

    let lit_vk = compile_single_shader_v2(root, &empty, &lit_req, ShaderTarget::Vulkan)
        .expect("StandardLit Vulkan SPIR-V build failed");
    assert!(!lit_vk.blobs.is_empty());

    // 2. Built-in Unlit (`engine/surface/unlit.shader.toml`)
    let unlit_req = ShaderCompileRequestV2 {
        manifest_path: "engine/surface/unlit.shader.toml".into(),
        variant_sets: vec![
            BTreeMap::new(),
            BTreeMap::from([
                ("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(true)),
                ("USE_ALPHA_MASK".into(), VariantValue::Bool(true)),
            ]),
        ],
        platform: None,
        quality: None,
    };
    let unlit_web = compile_single_shader_v2(root, &empty, &unlit_req, ShaderTarget::Web)
        .expect("Unlit WebGPU WGSL build failed");
    assert_eq!(unlit_web.entry.shading_model, ShadingModelId::Unlit);
    assert_eq!(
        unlit_web.entry.uid,
        falx_runtime::fileloader::uid::builtin_uids::unlit_shader()
    );
    assert_eq!(
        unlit_web.entry.domain,
        falx_runtime::fileloader::shader_v2::ShaderDomain::Surface
    );
    let _unlit_vk = compile_single_shader_v2(root, &empty, &unlit_req, ShaderTarget::Vulkan)
        .expect("Unlit Vulkan SPIR-V build failed");

    // 3. Real engine `falx::*` Surface 2.0 custom WPO + CustomForward shader
    let mut custom_files = ProjectSources::new();
    custom_files.insert(
        "assets/shaders/custom_wpo.shader.toml".into(),
        "name = \"CustomWpo\"\nsource = \"custom_wpo.wesl\"\n"
            .as_bytes()
            .to_vec(),
    );
    custom_files.insert(
        "assets/shaders/custom_wpo.wesl".into(),
        r#"
import falx::surface::{VertexIn, VertexOutput, FragmentIn, SurfaceData, LightingContext, default_vertex_output, default_surface};

@shader(shading_model(custom_forward), blend(opaque), cull(back))
@material_params
struct MaterialParams {
    @default(vec4(0.2, 0.8, 0.9, 1.0))
    @color
    tint: vec4<f32>,

    @default(0.1)
    @range(0.0, 1.0)
    wave_amp: f32,
};

@keyword
override USE_WAVE: bool = false;

fn eval_vertex(in_v: VertexIn, mat: MaterialParams) -> VertexOutput {
    var out = default_vertex_output();
    if (USE_WAVE) {
        out.world_offset = vec3<f32>(0.0, sin(in_v.time * 2.0 + in_v.world_pos.x) * mat.wave_amp, 0.0);
    }
    return out;
}

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    s.base_color = mat.tint.rgb;
    return s;
}

fn eval_custom_lighting(in_f: FragmentIn, s: SurfaceData, ctx: LightingContext) -> vec4<f32> {
    let ndl = max(dot(normalize(s.normal_ws), ctx.sun_dir), 0.15);
    return vec4<f32>(s.base_color * ndl * ctx.exposure, s.alpha);
}
"#
        .as_bytes()
        .to_vec(),
    );
    let custom_req = ShaderCompileRequestV2 {
        manifest_path: "assets/shaders/custom_wpo.shader.toml".into(),
        variant_sets: vec![
            BTreeMap::from([("USE_WAVE".into(), VariantValue::Bool(false))]),
            BTreeMap::from([("USE_WAVE".into(), VariantValue::Bool(true))]),
        ],
        platform: None,
        quality: None,
    };
    let custom_vk = compile_single_shader_v2(root, &custom_files, &custom_req, ShaderTarget::Vulkan)
        .expect("CustomWpo Vulkan build against real engine modules failed");
    let custom_web = compile_single_shader_v2(root, &custom_files, &custom_req, ShaderTarget::Web)
        .expect("CustomWpo Web build against real engine modules failed");
    for v in &custom_web.entry.variants {
        for stage in &v.stages {
            assert!(
                stage.constants.is_empty(),
                "post-specialized WebGPU WGSL stage '{}' must not carry stale override constants: {:?}",
                stage.entry,
                stage.constants
            );
        }
    }
    let custom_shadow_wave = custom_vk
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "shadow" && v.values.get("USE_WAVE") == Some(&VariantValue::Bool(true)))
        .unwrap();
    assert!(custom_shadow_wave.capabilities.has_wpo);
    assert!(!custom_shadow_wave.capabilities.can_fallback_default_shadow_depth);

    // 4. Engine system shaders (all 18 single-file non-Surface shaders)
    use falx_runtime::fileloader::shader_v2::ShaderDomain;
    for (sys, expected_domain) in [
        ("engine/system/deferred-lighting.shader.toml", ShaderDomain::System),
        ("engine/system/light_tiles.shader.toml", ShaderDomain::Compute),
        ("engine/system/shadow.shader.toml", ShaderDomain::System),
        ("engine/system/velocity.shader.toml", ShaderDomain::System),
        ("engine/system/skinning.shader.toml", ShaderDomain::Compute),
        ("engine/system/post-snapshot.shader.toml", ShaderDomain::PostProcess),
        ("engine/system/post-ao.shader.toml", ShaderDomain::PostProcess),
        ("engine/system/post-atmosphere.shader.toml", ShaderDomain::PostProcess),
        ("engine/system/post-taa.shader.toml", ShaderDomain::PostProcess),
        ("engine/system/post-exposure.shader.toml", ShaderDomain::PostProcess),
        ("engine/system/post-dof.shader.toml", ShaderDomain::PostProcess),
        ("engine/system/post-motion-blur.shader.toml", ShaderDomain::PostProcess),
        ("engine/system/post-bloom.shader.toml", ShaderDomain::PostProcess),
        ("engine/system/post-local-exposure.shader.toml", ShaderDomain::PostProcess),
        ("engine/system/post-color.shader.toml", ShaderDomain::PostProcess),
        ("engine/system/tone-map.shader.toml", ShaderDomain::PostProcess),
        ("engine/system/skybox.shader.toml", ShaderDomain::Skybox),
        ("engine/system/ui.shader.toml", ShaderDomain::Ui),
    ] {
        let req = ShaderCompileRequestV2::default_only(sys);
        let web_out = compile_single_shader_v2(root, &empty, &req, ShaderTarget::Web)
            .unwrap_or_else(|e| panic!("system shader {sys} Web failed: {e}"));
        assert_eq!(
            web_out.entry.domain, expected_domain,
            "{sys} expected domain {expected_domain:?}"
        );
        assert!(web_out.entry.hidden, "system shader {sys} must be hidden from material picker");
        if sys.ends_with("light_tiles.shader.toml") {
            let names: Vec<&str> = web_out.entry.variants[0]
                .bindings
                .iter()
                .map(|b| b.name.as_str())
                .collect();
            assert!(
                names.contains(&"inverse_vp"),
                "root-module underscore binding 'inverse_vp' must not be corrupted by WESL unmangler: {names:?}"
            );
        }
        let vk_out = compile_single_shader_v2(root, &empty, &req, ShaderTarget::Vulkan)
            .unwrap_or_else(|e| panic!("system shader {sys} Vulkan failed: {e}"));
        if sys.ends_with("deferred-lighting.shader.toml") {
            assert_deferred_lighting_variants(&web_out.entry);
            assert_deferred_lighting_variants(&vk_out.entry);
            let names: Vec<&str> = web_out.entry.variants[0]
                .bindings
                .iter()
                .map(|b| b.name.as_str())
                .collect();
            assert!(
                names.contains(&"deferred_params") && names.contains(&"planar_receivers"),
                "deferred-lighting root bindings must preserve full underscore names: {names:?}"
            );
        }
    }

    // 5. DX12 SM6 DXIL compilation when DXC is present in Windows SDK or FALX_DXC
    if crate::compiler().is_file() || std::env::var_os("FALX_DXC").is_some() {
        compile_single_shader_v2(root, &empty, &lit_req, ShaderTarget::Dx12)
            .expect("StandardLit DX12 DXIL build failed");
        compile_single_shader_v2(root, &empty, &unlit_req, ShaderTarget::Dx12)
            .expect("Unlit DX12 DXIL build failed");
        let dx_out = compile_single_shader_v2(
            root,
            &empty,
            &ShaderCompileRequestV2::default_only("engine/system/deferred-lighting.shader.toml"),
            ShaderTarget::Dx12,
        )
        .expect("DeferredLighting DX12 DXIL build failed");
        assert_deferred_lighting_variants(&dx_out.entry);
        compile_single_shader_v2(root, &empty, &ShaderCompileRequestV2::default_only("engine/system/velocity.shader.toml"), ShaderTarget::Dx12)
            .expect("Velocity DX12 DXIL build failed");
    }
}

#[test]
fn material_heap_codegen_covers_all_param_types_and_empty_params() {
    use falx_runtime::fileloader::shader_v2::StageBlobPayload;

    let mut files = stub_engine_modules();
    let all_types_wesl = r#"
import falx::surface::{FragmentIn, SurfaceData, default_surface};

@shader(shading_model(default_lit))
@material_params
struct MaterialParams {
    @default(mat4x4<f32>(1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0))
    uv_mat: mat4x4<f32>,
    @default(vec4<f32>(1.0, 0.5, 0.25, 1.0))
    tint: vec4<f32>,
    @default(vec3<f32>(0.2, 0.4, 0.6))
    emission: vec3<f32>,
    @default(vec2<f32>(2.0, 3.0))
    uv_scale: vec2<f32>,
    @default(0.5)
    roughness: f32,
    @default(-7)
    layer_id: i32,
    @default(42u)
    mask_bits: u32,
    @default(true)
    invert_flag: bool,
};

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    let uv = (mat.uv_mat * vec4<f32>(in_f.uv0 * mat.uv_scale, 0.0, 1.0)).xy;
    let sign_mul = select(1.0, -1.0, mat.invert_flag != 0u);
    let bias = f32(mat.layer_id) * 0.001 + f32(mat.mask_bits) * 0.0001;
    s.base_color = clamp(mat.tint.rgb + vec3<f32>(uv.x, uv.y, bias) * sign_mul, vec3<f32>(0.0), vec3<f32>(1.0));
    s.emissive = mat.emission;
    s.roughness = mat.roughness;
    return s;
}
"#;
    files.insert("assets/shaders/all_types.wesl".into(), all_types_wesl.as_bytes().to_vec());
    files.insert(
        "assets/shaders/all_types.shader.toml".into(),
        b"name = \"AllTypes\"\nsource = \"all_types.wesl\"\n".to_vec(),
    );

    let empty_params_wesl = r#"
import falx::surface::{FragmentIn, SurfaceData, default_surface};

@shader(shading_model(unlit))
fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    s.base_color = vec3<f32>(0.8, 0.2, 0.1);
    return s;
}
"#;
    files.insert("assets/shaders/empty_params.wesl".into(), empty_params_wesl.as_bytes().to_vec());
    files.insert(
        "assets/shaders/empty_params.shader.toml".into(),
        b"name = \"EmptyParams\"\nsource = \"empty_params.wesl\"\n".to_vec(),
    );

    let root = std::path::Path::new(".");
    let req_all = ShaderCompileRequestV2::default_only("assets/shaders/all_types.shader.toml");
    let web_all = compile_single_shader_v2(root, &files, &req_all, ShaderTarget::Web)
        .expect("AllTypes Web build failed");
    let _vk_all = compile_single_shader_v2(root, &files, &req_all, ShaderTarget::Vulkan)
        .expect("AllTypes Vulkan SPIR-V build failed");

    let fwd = web_all
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "forward")
        .expect("missing forward pass");
    let heap_binding = fwd
        .bindings
        .iter()
        .find(|b| b.group == 1 && b.binding == 0)
        .expect("missing @group(1) @binding(0) material_heap");
    assert_eq!(heap_binding.name, "material_heap");
    assert_eq!(heap_binding.minimum_size, Some(16), "array<vec4<u32>> element stride must be 16 B");
    assert_eq!(
        fwd.capabilities.active_params.len(),
        8,
        "all 8 ParamTypes must be reflected as active: {:?}",
        fwd.capabilities.active_params
    );
    let StageBlobPayload::Wgsl(fs_wgsl) = &web_all.blobs[fwd.stages[1].blob_index as usize].payload else {
        panic!("expected WGSL");
    };
    assert!(fs_wgsl.contains("material_heap"), "FS WGSL must reference material_heap");
    assert!(fs_wgsl.contains("falx_load_material"), "FS WGSL must emit falx_load_material");

    // Empty MaterialParams shader must NOT bind material_heap at all!
    let req_empty = ShaderCompileRequestV2::default_only("assets/shaders/empty_params.shader.toml");
    let web_empty = compile_single_shader_v2(root, &files, &req_empty, ShaderTarget::Web)
        .expect("EmptyParams Web build failed");
    let _vk_empty = compile_single_shader_v2(root, &files, &req_empty, ShaderTarget::Vulkan)
        .expect("EmptyParams Vulkan SPIR-V build failed");
    let fwd_empty = web_empty
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "forward")
        .expect("missing empty forward pass");
    assert!(
        !fwd_empty.bindings.iter().any(|b| b.group == 1 && b.binding == 0),
        "empty MaterialParams shader must strip unused material_heap binding: {:?}",
        fwd_empty.bindings
    );
}

#[test]
fn frontend_parses_enum_keyword_surface_option_hidden_visible_if_and_reflects_variant_shading_model() {
    let uid = AssetUid::deterministic("test", "/assets/shaders/enum_surface");
    let src = r#"
import falx::surface::{FragmentIn, SurfaceData, default_surface};

@shader(shading_model(default_lit))
@material_params
struct MaterialParams {
    @default(0.5)
    @visible_if(SHADING_MODEL == ClearCoat)
    coat_weight: f32,
};

/// 着色模型 | order: 10 | labels: DefaultLit=标准 PBR, ClearCoat=清漆, Subsurface=次表面
@keyword
@surface_option
@enum_keyword(DefaultLit(1), ClearCoat(2), Subsurface(7))
override SHADING_MODEL: i32 = 1;

/// AO 来源 | group: 贴图 | order: 5
@keyword
@enum_keyword(None, PackedORM, SeparateMap)
@visible_if(SHADING_MODEL != Subsurface)
override AO_SOURCE: i32 = 0;

/// 内部隐藏开关
@keyword
@hidden
override DOUBLE_SIDED: bool = false;

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    if (SHADING_MODEL == 2) {
        s.roughness = mat.coat_weight;
    } else if (SHADING_MODEL == 7) {
        s.metallic = 0.0;
    }
    if (AO_SOURCE == 1) {
        s.ao = 0.8;
    }
    return s;
}
"#;

    let parsed = parse_surface_wesl(uid, "EnumSurface", "assets/shaders/enum_surface.wesl", src)
        .expect("enum_keyword parse failed");
    let sm_kw = parsed
        .ui_schema
        .keywords
        .iter()
        .find(|k| k.name == "SHADING_MODEL")
        .expect("missing SHADING_MODEL");
    assert!(sm_kw.surface_option);
    assert!(!sm_kw.hidden);
    assert_eq!(
        sm_kw.allowed_values,
        vec![VariantValue::Int(1), VariantValue::Int(2), VariantValue::Int(7)]
    );
    assert_eq!(sm_kw.options.len(), 3);
    assert_eq!(sm_kw.options[0].name, "DefaultLit");
    assert_eq!(sm_kw.options[0].label, "标准 PBR");
    assert_eq!(sm_kw.options[1].name, "ClearCoat");
    assert_eq!(sm_kw.options[1].label, "清漆");
    assert_eq!(sm_kw.options[2].value, VariantValue::Int(7));

    let ao_kw = parsed
        .ui_schema
        .keywords
        .iter()
        .find(|k| k.name == "AO_SOURCE")
        .expect("missing AO_SOURCE");
    assert!(!ao_kw.surface_option);
    assert_eq!(ao_kw.visible_if.as_deref(), Some("SHADING_MODEL != Subsurface"));
    assert_eq!(
        ao_kw.allowed_values,
        vec![VariantValue::Int(0), VariantValue::Int(1), VariantValue::Int(2)]
    );
    assert_eq!(ao_kw.options[1].name, "PackedORM");
    assert_eq!(ao_kw.options[1].label, "PackedORM");

    let ds_kw = parsed
        .ui_schema
        .keywords
        .iter()
        .find(|k| k.name == "DOUBLE_SIDED")
        .expect("missing DOUBLE_SIDED");
    assert!(ds_kw.hidden);

    // Invalid default not in @enum_keyword must fail with accurate line diagnostic.
    let bad_default_src = r#"
@keyword
@enum_keyword(DefaultLit(1), ClearCoat(2))
override SHADING_MODEL: i32 = 9;
@shader(shading_model(default_lit))
fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData { return default_surface(in_f); }
"#;
    let err = parse_surface_wesl(uid, "BadEnum", "assets/shaders/bad_enum.wesl", bad_default_src)
        .unwrap_err();
    assert!(
        err.message.contains("not listed in its options") && err.line >= 2,
        "expected invalid default diagnostic, got {err}"
    );

    // Variant compilation must reflect static per-variant ShadingModelId from SHADING_MODEL.
    let mut files = stub_engine_modules();
    files.insert("assets/shaders/enum_surface.wesl".into(), src.as_bytes().to_vec());
    files.insert(
        "assets/shaders/enum_surface.shader.toml".into(),
        b"name = \"EnumSurface\"\nsource = \"enum_surface.wesl\"\n".to_vec(),
    );
    let req = ShaderCompileRequestV2 {
        manifest_path: "assets/shaders/enum_surface.shader.toml".into(),
        variant_sets: vec![
            BTreeMap::from([("SHADING_MODEL".into(), VariantValue::Int(1))]),
            BTreeMap::from([("SHADING_MODEL".into(), VariantValue::Int(2))]),
            BTreeMap::from([("SHADING_MODEL".into(), VariantValue::Int(7))]),
        ],
        platform: None,
        quality: None,
    };
    let built = compile_single_shader_v2(std::path::Path::new("."), &files, &req, ShaderTarget::Web)
        .expect("EnumSurface build failed");
    let gb_default = built
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "gbuffer" && v.values.get("SHADING_MODEL") == Some(&VariantValue::Int(1)))
        .expect("missing gbuffer default variant");
    let gb_coat = built
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "gbuffer" && v.values.get("SHADING_MODEL") == Some(&VariantValue::Int(2)))
        .expect("missing gbuffer coat variant");
    let gb_sss = built
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "gbuffer" && v.values.get("SHADING_MODEL") == Some(&VariantValue::Int(7)))
        .expect("missing gbuffer sss variant");
    assert_eq!(gb_default.capabilities.shading_model, ShadingModelId::DefaultLit);
    assert_eq!(gb_coat.capabilities.shading_model, ShadingModelId::ClearCoat);
    assert_eq!(gb_sss.capabilities.shading_model, ShadingModelId::Subsurface);
}

#[test]
fn single_file_non_surface_passes_and_legacy_manifest_rejection() {
    use falx_runtime::fileloader::shader_v2::ShaderDomain;

    let mut files = ProjectSources::new();
    // 1. Multi-pass PostProcess shader with Scoped Keyword pruning:
    //    bright uses ENABLE_FLARE (2 variants), down does NOT (1 variant).
    let post_src = r#"
@shader(domain(post_process), hidden)
@keyword
override ENABLE_FLARE: bool = false;

struct BloomParams {
    bloom: vec4<f32>,
    flare: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: BloomParams;
@group(0) @binding(1) var src: texture_2d<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) v: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((v << 1u) & 2u), f32(v & 2u));
    return vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

@pass(role(test_bright), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn bright_main(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    var c = textureLoad(src, vec2<i32>(p.xy), 0).rgb * params.bloom.x;
    if (ENABLE_FLARE) {
        c += params.flare.rgb;
    }
    return vec4<f32>(c, 1.0);
}

@pass(role(test_down), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn down_main(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    return textureLoad(src, vec2<i32>(p.xy), 0);
}
"#;
    files.insert("assets/post_test.wesl".into(), post_src.as_bytes().to_vec());
    files.insert(
        "assets/post_test.shader.toml".into(),
        b"name = \"PostTest\"\nsource = \"post_test.wesl\"\n".to_vec(),
    );
    let built = compile_single_shader_v2(
        std::path::Path::new("."),
        &files,
        &ShaderCompileRequestV2::default_only("assets/post_test.shader.toml"),
        ShaderTarget::Web,
    )
    .expect("single-file non-surface post shader should compile");
    assert_eq!(built.entry.domain, ShaderDomain::PostProcess);
    assert!(built.entry.hidden);
    let bright_variants: Vec<_> = built
        .entry
        .variants
        .iter()
        .filter(|v| v.role == "test_bright")
        .collect();
    let down_variants: Vec<_> = built
        .entry
        .variants
        .iter()
        .filter(|v| v.role == "test_down")
        .collect();
    assert_eq!(bright_variants.len(), 2, "bright uses ENABLE_FLARE -> 2 variants");
    assert_eq!(down_variants.len(), 1, "down does not use ENABLE_FLARE -> 1 variant");
    assert_eq!(
        built.entry.inferred_pass_keywords.get("test_bright").map(Vec::as_slice),
        Some(&["ENABLE_FLARE".to_owned()][..])
    );
    assert_eq!(
        built.entry.inferred_pass_keywords.get("test_down").map(Vec::as_slice),
        Some(&[][..])
    );
    // Verify UBO reflection fields are preserved on non-surface passes
    let ubo = bright_variants[0]
        .bindings
        .iter()
        .find(|b| b.name == "params")
        .expect("missing params UBO");
    assert_eq!(ubo.minimum_size, Some(32));
    assert_eq!(ubo.fields.len(), 2);

    // 2. Single-file Compute shader
    let comp_src = r#"
@shader(domain(compute), hidden)
@group(0) @binding(0) var<storage, read_write> out_buf: array<u32, 1>;

@pass(role(my_compute))
@compute @workgroup_size(1)
fn main_cs() {
    out_buf[0] = 7u;
}
"#;
    files.insert("assets/comp_test.wesl".into(), comp_src.as_bytes().to_vec());
    files.insert(
        "assets/comp_test.shader.toml".into(),
        b"name = \"CompTest\"\nsource = \"comp_test.wesl\"\n".to_vec(),
    );
    let comp = compile_single_shader_v2(
        std::path::Path::new("."),
        &files,
        &ShaderCompileRequestV2::default_only("assets/comp_test.shader.toml"),
        ShaderTarget::Web,
    )
    .expect("single-file compute shader should compile");
    assert_eq!(comp.entry.domain, ShaderDomain::Compute);
    assert_eq!(comp.entry.variants.len(), 1);
    assert_eq!(comp.entry.variants[0].role, "my_compute");

    // 3. Legacy [passes.*] manifest is rejected with clear migration diagnostic
    files.insert(
        "assets/legacy.shader.toml".into(),
        b"name = \"Legacy\"\nsource = \"comp_test.wesl\"\n[passes.main]\nrole = \"my_compute\"\ncompute = \"main_cs\"\n".to_vec(),
    );
    let err = compile_single_shader_v2(
        std::path::Path::new("."),
        &files,
        &ShaderCompileRequestV2::default_only("assets/legacy.shader.toml"),
        ShaderTarget::Web,
    )
    .expect_err("legacy [passes.*] manifest must be rejected");
    assert!(
        err.message.contains("@pass") && err.message.contains("[passes.*]"),
        "expected migration diagnostic, got: {}",
        err.message
    );
}

#[test]
fn synthesize_cutout_uses_alpha_cutoff_velocity_skinned_sets_mask_and_extra_pass_merges_state() {
    use falx_runtime::fileloader::material_v2::MaterialCullMode;

    let mut files = stub_engine_modules();
    files.insert(
        "assets/shaders/cutout_outline.shader.toml".into(),
        b"name = \"CutoutOutline\"\nsource = \"cutout_outline.wesl\"\n".to_vec(),
    );
    files.insert(
        "assets/shaders/cutout_outline.wesl".into(),
        r#"
import falx::passes::{view};
import falx::surface::{VertexIn, VertexOutput, FragmentIn, SurfaceData, default_surface, default_vertex_output};

@shader(shading_model(default_lit), blend(opaque), cull(back))
@material_params
struct MaterialParams {
    @default(vec4(1.0, 1.0, 1.0, 1.0))
    base_color: vec4<f32>,
    @default(0.35)
    alpha_cutoff: f32,
};

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    s.base_color = mat.base_color.rgb;
    s.alpha = mat.base_color.a * in_f.uv0.x;
    s.alpha_cutoff = mat.alpha_cutoff;
    return s;
}

@extra_pass(name(outline), stage(vertex), cull(front))
fn outline_vs(in_v: VertexIn, mat: MaterialParams) -> VertexOutput {
    var o = default_vertex_output();
    o.world_offset = in_v.world_normal * 0.02;
    return o;
}

@extra_pass(name(outline), stage(fragment))
fn outline_fs(in_f: FragmentIn, mat: MaterialParams) -> vec4<f32> {
    let dist = length(view.eye.xyz - in_f.world_pos);
    return vec4<f32>(mat.base_color.rgb * clamp(dist * 0.01, 0.1, 1.0), 1.0);
}
"#
        .as_bytes()
        .to_vec(),
    );

    let req = ShaderCompileRequestV2 {
        manifest_path: "assets/shaders/cutout_outline.shader.toml".into(),
        variant_sets: vec![
            BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(false))]),
            BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(true))]),
        ],
        platform: Some("web".into()),
        quality: None,
    };

    let compiled = compile_single_shader_v2(
        crate::workspace_root(),
        &files,
        &req,
        ShaderTarget::Web,
    )
    .expect("shader omitting eval_alpha_clip and using view in @extra_pass must compile");

    // 1. Omitting eval_alpha_clip must still honor mat.alpha_cutoff in shadow/pre_depth/velocity/planar
    //    (so `alpha_cutoff` stays active in masked shadow fragment stage!).
    let shadow_mask = compiled
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "shadow" && v.role == "shadow_mask")
        .expect("missing shadow_mask variant");
    let cutoff_idx = compiled
        .entry
        .layout
        .params
        .iter()
        .position(|p| p.name == "alpha_cutoff")
        .unwrap() as u16;
    assert!(
        shadow_mask.capabilities.active_params.contains(&cutoff_idx),
        "omitted eval_alpha_clip must evaluate surface.alpha < surface.alpha_cutoff, active_params={:?}",
        shadow_mask.capabilities.active_params
    );

    // 2. velocity_skinned must set is_skinned=true (needs_prev_frame=true) and refine to velocity_skinned_mask when alpha-clipped.
    let vel_skin_opaque = compiled
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "velocity_skinned" && v.role == "velocity_skinned_opaque")
        .expect("missing velocity_skinned_opaque variant");
    assert!(vel_skin_opaque.capabilities.needs_prev_frame);
    let vel_skin_mask = compiled
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "velocity_skinned" && v.role == "velocity_skinned_mask")
        .expect("missing velocity_skinned_mask variant");
    assert!(vel_skin_mask.capabilities.needs_prev_frame);
    assert!(vel_skin_mask.capabilities.has_alpha_clip);

    // 3. @extra_pass vertex cull(front) must survive fragment @extra_pass without cull(...), and importing `view` must not conflict.
    let outline_desc = compiled
        .entry
        .extra_passes
        .iter()
        .find(|p| p.name == "outline")
        .expect("missing outline extra_pass");
    assert_eq!(outline_desc.render_state.cull, MaterialCullMode::Front);
    let outline_var = compiled
        .entry
        .variants
        .iter()
        .find(|v| v.pass == "outline" && v.role == "extra_outline")
        .expect("missing compiled outline variant");
    assert_eq!(outline_var.default_render_state.cull, MaterialCullMode::Front);
}

#[test]
fn eval_post_synthesizes_2a_groups_prunes_unused_inputs_and_supports_globals() {
    use falx_runtime::fileloader::shader_v2::{PostStage, ShaderDomain};
    let mut files = ProjectSources::new();
    files.insert(
        "settings/shader_globals.toml".into(),
        r#"
[[fields]]
name = "rain_wetness"
type = "f32"
slot = 0
components = "x"
default = 0.25
min = 0.0
max = 1.0
display_name = "雨湿强度"

[[fields]]
name = "snow_tint"
type = "color"
slot = 0
components = "yzw"
default = [0.8, 0.9, 1.0]
"#
        .as_bytes()
        .to_vec(),
    );
    files.insert(
        "assets/shaders/vignette.shader.toml".into(),
        "name = \"VignettePost\"\nsource = \"vignette.wesl\"\n"
            .as_bytes()
            .to_vec(),
    );
    files.insert(
        "assets/shaders/vignette.wesl".into(),
        r#"
@shader(domain(post_process), post_stage(after_tonemap), post_order(200))
@material_params
struct MaterialParams {
    @color @default(vec4(0.0, 0.0, 0.0, 1.0))
    tint: vec4<f32>,
    @range(0.0, 1.0) @default(0.5)
    strength: f32,
};

fn eval_post(in_p: PostIn, mat: MaterialParams) -> vec4<f32> {
    let d = length(in_p.uv - vec2<f32>(0.5));
    let mask = smoothstep(0.25, 0.8, d) * mat.strength;
    return vec4<f32>(mix(in_p.scene_color.rgb, mat.tint.rgb, mask), in_p.scene_color.a);
}
"#
        .as_bytes()
        .to_vec(),
    );
    files.insert(
        "assets/shaders/underwater.shader.toml".into(),
        "name = \"UnderwaterPost\"\nsource = \"underwater.wesl\"\n"
            .as_bytes()
            .to_vec(),
    );
    files.insert(
        "assets/shaders/underwater.wesl".into(),
        r#"
import falx::globals::globals;

@shader(domain(post_process), post_stage(before_tonemap), post_order(50))
@material_params
struct MaterialParams {
    @default(0.15)
    density: f32,
};

fn eval_post(in_p: PostIn, mat: MaterialParams) -> vec4<f32> {
    let g = globals();
    let gb = post_sample_gbuffer_a(in_p.uv);
    let fog = clamp(in_p.linear_depth * mat.density * 0.05 + g.rain_wetness, 0.0, 1.0);
    let vel_boost = length(in_p.velocity) * 0.1 + abs(in_p.world_pos.y) * 0.001 + gb.x * 0.01;
    return vec4<f32>(mix(in_p.scene_color.rgb, g.snow_tint, clamp(fog + vel_boost, 0.0, 1.0)), 1.0);
}
"#
        .as_bytes()
        .to_vec(),
    );

    let vig_req = ShaderCompileRequestV2::default_only("assets/shaders/vignette.shader.toml");
    for target in [ShaderTarget::Web, ShaderTarget::Vulkan] {
        let vig = compile_single_shader_v2(crate::workspace_root(), &files, &vig_req, target)
            .expect("vignette eval_post must compile");
        assert_eq!(vig.entry.domain, ShaderDomain::PostProcess);
        assert!(!vig.entry.hidden);
        assert_eq!(vig.entry.post_stage, Some(PostStage::AfterTonemap));
        assert_eq!(vig.entry.post_order, 200);
        assert_eq!(vig.ui_schema.post_stage, Some(PostStage::AfterTonemap));
        assert_eq!(vig.ui_schema.post_order, 200);
        assert_eq!(vig.entry.variants.len(), 1);
        let var = &vig.entry.variants[0];
        assert_eq!(var.pass, "custom_post");
        assert_eq!(var.role, "custom_post");
        let g0_names: Vec<&str> = var
            .bindings
            .iter()
            .filter(|b| b.group == 0)
            .map(|b| b.name.as_str())
            .collect();
        let g1_names: Vec<&str> = var
            .bindings
            .iter()
            .filter(|b| b.group == 1)
            .map(|b| b.name.as_str())
            .collect();
        assert!(g0_names.contains(&"post_dispatch"), "g0={g0_names:?}");
        assert!(g0_names.contains(&"scene_color"), "g0={g0_names:?}");
        assert!(!g0_names.contains(&"depth_tex"), "unused depth_tex must be pruned: {g0_names:?}");
        assert!(!g0_names.contains(&"velocity_tex"), "unused velocity_tex must be pruned: {g0_names:?}");
        assert!(!g0_names.contains(&"gb_a"), "unused gb_a must be pruned: {g0_names:?}");
        assert!(g1_names.contains(&"material_heap"), "g1={g1_names:?}");
    }

    let uw_req = ShaderCompileRequestV2::default_only("assets/shaders/underwater.shader.toml");
    for target in [ShaderTarget::Web, ShaderTarget::Vulkan] {
        let uw = compile_single_shader_v2(crate::workspace_root(), &files, &uw_req, target)
            .expect("underwater eval_post with depth+velocity+gb_a+falx::globals must compile");
        assert_eq!(uw.entry.post_stage, Some(PostStage::BeforeTonemap));
        assert_eq!(uw.entry.post_order, 50);
        let var = &uw.entry.variants[0];
        let g0_names: Vec<&str> = var
            .bindings
            .iter()
            .filter(|b| b.group == 0)
            .map(|b| b.name.as_str())
            .collect();
        assert!(g0_names.contains(&"depth_tex"), "g0={g0_names:?}");
        assert!(g0_names.contains(&"velocity_tex"), "g0={g0_names:?}");
        assert!(g0_names.contains(&"gb_a"), "g0={g0_names:?}");
        assert!(g0_names.contains(&"user_globals"), "g0={g0_names:?}");
    }
}

#[test]
fn shader_globals_toml_works_in_surface_and_rejects_overlapping_lanes() {
    let mut files = ProjectSources::new();
    files.insert(
        "settings/shader_globals.toml".into(),
        r#"
[[fields]]
name = "wetness"
type = "f32"
slot = 2
components = "x"
default = 0.0
"#
        .as_bytes()
        .to_vec(),
    );
    files.insert(
        "assets/shaders/wet_surface.shader.toml".into(),
        "name = \"WetSurface\"\nsource = \"wet_surface.wesl\"\n"
            .as_bytes()
            .to_vec(),
    );
    files.insert(
        "assets/shaders/wet_surface.wesl".into(),
        r#"
import falx::globals::globals;
import falx::surface::{FragmentIn, SurfaceData, default_surface};

@shader(shading_model(default_lit))
@material_params
struct MaterialParams {
    @default(0.6)
    roughness: f32,
};

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    let g = globals();
    s.roughness = mix(mat.roughness, 0.08, clamp(g.wetness, 0.0, 1.0));
    return s;
}
"#
        .as_bytes()
        .to_vec(),
    );
    let req = ShaderCompileRequestV2::default_only("assets/shaders/wet_surface.shader.toml");
    let compiled =
        compile_single_shader_v2(crate::workspace_root(), &files, &req, ShaderTarget::Web)
            .expect("surface shader importing falx::globals must compile");
    assert!(!compiled.entry.variants.is_empty());

    // Overlapping slot+lane must fail with a crisp diagnostic pointing to settings/shader_globals.toml
    files.insert(
        "settings/shader_globals.toml".into(),
        r#"
[[fields]]
name = "a"
type = "vec2"
slot = 0
components = "xy"

[[fields]]
name = "b"
type = "f32"
slot = 0
components = "y"
"#
        .as_bytes()
        .to_vec(),
    );
    let err = compile_single_shader_v2(crate::workspace_root(), &files, &req, ShaderTarget::Web)
        .unwrap_err();
    assert_eq!(err.file, "settings/shader_globals.toml");
    assert!(err.message.contains("overlaps"), "err={err}");
}

#[test]
fn non_surface_stripper_and_incremental_previous_cache_reuse() {
    use crate::v2::{ShaderModules, compile_prepared_shader, prepare_shader};
    use falx_runtime::fileloader::shader_v2::ShaderLibraryV2;

    let mut files = ProjectSources::new();
    files.insert(
        "assets/shaders/sys_strip.shader.toml".into(),
        r#"
name = "SysStrip"
source = "sys_strip.wesl"

[stripper]
skip_passes = ["debug_pass"]

[stripper.platform_exclude]
android = [{ ENABLE_HQ = true }]
"#
        .as_bytes()
        .to_vec(),
    );
    files.insert(
        "assets/shaders/sys_strip.wesl".into(),
        r#"
import falx::post_common::{Screen, fullscreen_vertex};

@shader(domain(system), hidden)
@keyword
override ENABLE_HQ: bool = false;

@vertex
fn vertex_main(@builtin(vertex_index) vi: u32) -> Screen {
    return fullscreen_vertex(vi);
}

@pass(role(sys_main), name(main_pass))
@fragment
fn fs_main(v: Screen) -> @location(0) vec4<f32> {
    if (ENABLE_HQ) {
        return vec4<f32>(v.uv, 1.0, 1.0);
    }
    return vec4<f32>(v.uv, 0.0, 1.0);
}

@pass(role(sys_debug), name(debug_pass))
@fragment
fn fs_debug(v: Screen) -> @location(0) vec4<f32> {
    return vec4<f32>(1.0, v.uv.x, 0.0, 1.0);
}
"#
        .as_bytes()
        .to_vec(),
    );

    let modules = ShaderModules::new(crate::workspace_root(), &files).unwrap();
    let req_web = ShaderCompileRequestV2 {
        manifest_path: "assets/shaders/sys_strip.shader.toml".into(),
        variant_sets: vec![BTreeMap::new()],
        platform: Some("web".into()),
        quality: None,
    };
    let input_web = prepare_shader(crate::workspace_root(), &files, &req_web).unwrap();
    let full = compile_prepared_shader(
        crate::workspace_root(),
        &modules,
        input_web,
        &req_web,
        ShaderTarget::Web,
        None,
        &Default::default(),
    )
    .expect("web compile must keep all variants");
    assert_eq!(full.entry.variants.len(), 2); // main_pass x2; debug_pass stripped via skip_passes

    // Reuse `previous` library when building android subset -> strips debug_pass & ENABLE_HQ=true
    let mut prev_lib = ShaderLibraryV2::default();
    prev_lib
        .upsert_shader(full.entry.clone(), &full.blobs, Some(full.ui_schema.clone()))
        .unwrap();

    let req_android = ShaderCompileRequestV2 {
        manifest_path: "assets/shaders/sys_strip.shader.toml".into(),
        variant_sets: vec![BTreeMap::new()],
        platform: Some("android".into()),
        quality: None,
    };
    let input_android = prepare_shader(crate::workspace_root(), &files, &req_android).unwrap();
    let stripped = compile_prepared_shader(
        crate::workspace_root(),
        &modules,
        input_android,
        &req_android,
        ShaderTarget::Web,
        Some(&prev_lib),
        &Default::default(),
    )
    .expect("android stripped compile reusing previous cache must succeed");
    assert_eq!(stripped.entry.variants.len(), 1);
    assert_eq!(stripped.entry.variants[0].pass, "main_pass");
    assert_eq!(
        stripped.entry.variants[0].values.get("ENABLE_HQ"),
        Some(&VariantValue::Bool(false))
    );
    // Reused stage blobs match exact Blake3 hashes from previous build
    for stage in &stripped.entry.variants[0].stages {
        let reused_hash = stripped.blobs[stage.blob_index as usize].hash;
        assert!(prev_lib.blobs.iter().any(|b| b.hash == reused_hash));
    }
}

#[test]
fn custom_data_ui_meta_and_multi_error_diagnostics_with_source_snippet() {
    use falx_runtime::fileloader::shader_v2::{ShaderLibraryV2, UiWidgetKind};

    let mut files = ProjectSources::new();
    files.insert(
        "assets/shaders/tree_tint.shader.toml".into(),
        "name = \"TreeTint\"\nsource = \"tree_tint.wesl\"\n"
            .as_bytes()
            .to_vec(),
    );
    files.insert(
        "assets/shaders/tree_tint.wesl".into(),
        r#"
import falx::surface::{FragmentIn, SurfaceData, default_surface};

@shader(shading_model(default_lit))
@material_params
struct MaterialParams {
    /// 叶片厚度 | unit: mm | tip: 次表面散射厚度
    @default(0.4) @range(0.0, 2.0) @ui_meta(step(0.05), speed(0.02), log)
    thickness: f32,
};

@custom_data
struct CustomData {
    /// 树叶随机色偏 | tip: 逐实例 RGBA 颜色偏移
    @slot(0) @color @default(vec4(1.0, 1.0, 1.0, 1.0))
    tint: vec4<f32>,
    /// 受击闪白
    @slot(1, x) @range(0.0, 1.0) @default(0.0)
    hit_flash: f32,
    /// 风场相位
    @slot(1, y) @range(0.0, 6.28) @default(0.0)
    wind_phase: f32,
};

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    let tint = in_f.custom_data[0].rgb;
    let flash = in_f.custom_data[1].x;
    s.base_color = mix(s.base_color * tint, vec3<f32>(1.0), clamp(flash, 0.0, 1.0));
    s.roughness = clamp(mat.thickness * 0.25, 0.05, 1.0);
    return s;
}
"#
        .as_bytes()
        .to_vec(),
    );
    let req = ShaderCompileRequestV2::default_only("assets/shaders/tree_tint.shader.toml");
    let compiled = compile_single_shader_v2(crate::workspace_root(), &files, &req, ShaderTarget::Web)
        .expect("shader with @custom_data and @ui_meta must compile cleanly");

    // 1. @ui_meta & doc-comment metadata flowed into ShaderUiSchema.params
    let thickness = compiled
        .ui_schema
        .params
        .iter()
        .find(|p| p.name == "thickness")
        .expect("missing thickness ui param");
    let meta = thickness.ui_meta.as_ref().expect("missing ui_meta");
    assert_eq!(meta.unit.as_deref(), Some("mm"));
    assert_eq!(meta.step, Some(0.05));
    assert_eq!(meta.speed, Some(0.02));
    assert!(meta.logarithmic);

    // 2. @custom_data semantic fields reflected in editor ui_schema & stripped from release builds
    assert_eq!(compiled.ui_schema.custom_data.len(), 3);
    assert_eq!(compiled.ui_schema.custom_data[0].name, "tint");
    assert_eq!(compiled.ui_schema.custom_data[0].display_name, "树叶随机色偏");
    assert_eq!(compiled.ui_schema.custom_data[0].slot, 0);
    assert_eq!(compiled.ui_schema.custom_data[0].components, "xyzw");
    assert!(matches!(
        compiled.ui_schema.custom_data[0].widget,
        UiWidgetKind::Color { hdr: false }
    ));
    assert_eq!(compiled.ui_schema.custom_data[1].slot, 1);
    assert_eq!(compiled.ui_schema.custom_data[1].components, "x");
    assert_eq!(compiled.ui_schema.custom_data[2].slot, 1);
    assert_eq!(compiled.ui_schema.custom_data[2].components, "y");

    // Release library strips ui_schemas completely (0 bytes of @custom_data metadata in release)
    let mut lib = ShaderLibraryV2 {
        ui_schemas: Some(Vec::new()),
        ..Default::default()
    };
    lib.upsert_shader(compiled.entry, &compiled.blobs, Some(compiled.ui_schema))
        .unwrap();
    let editor_rt = ShaderLibraryV2::decode(&lib.encode().unwrap()).unwrap();
    assert_eq!(editor_rt.ui_schemas.as_ref().unwrap()[0].custom_data.len(), 3);
    lib.strip_ui_schemas();
    let release_rt = ShaderLibraryV2::decode(&lib.encode().unwrap()).unwrap();
    assert!(release_rt.ui_schemas.is_none());

    // 3. Multi-error accumulation & source snippet on overlapping @custom_data + bad @ui_meta
    files.insert(
        "assets/shaders/tree_tint.wesl".into(),
        r#"
import falx::surface::{FragmentIn, SurfaceData, default_surface};

@shader(shading_model(default_lit))
@material_params
struct MaterialParams {
    @bogus_attr
    thickness: f32,
};

@custom_data
struct CustomData {
    @slot(0, xy)
    a: vec2<f32>,
    @slot(0, yz)
    b: vec2<f32>,
    @slot(2, x)
    c: f32,
};

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    return default_surface(in_f);
}
"#
        .as_bytes()
        .to_vec(),
    );
    let diag =
        compile_single_shader_v2(crate::workspace_root(), &files, &req, ShaderTarget::Web)
            .unwrap_err();
    assert!(
        diag.errors.len() >= 3,
        "expected >=3 accumulated diagnostics, got {:?}",
        diag.errors
    );
    assert!(
        diag.snippet.as_deref().is_some_and(|s| s.contains('^')),
        "diagnostic must include caret source snippet, got {:?}",
        diag.snippet
    );
    assert!(diag.errors.iter().any(|e| e.message.contains("bogus_attr")));
    assert!(diag.errors.iter().any(|e| e.message.contains("overlaps")));
    assert!(diag.errors.iter().any(|e| e.message.contains("0 or 1")));
}
