// Custom Shader 2.0 Showcase: Wind-Animated Foliage (`WindFoliage`).
// Demonstrates:
//   - Conditional WPO (`USE_WIND`): when false, Shadow/PreDepth/Velocity auto-fallback to engine Default;
//     when true, Shadow/PreDepth/Velocity compile custom WPO + curr/prev-frame motion vectors for TAA!
//   - Nested dead keyword (`USE_BREEZE_GUST` inside `if (USE_WIND)`): collapses via Blake3 IR dedup.
//   - Shading-only keyword (`USE_TIP_TINT`): automatically excluded from Shadow/PreDepth/Velocity scopes.
//   - Layer 1 `user_globals.wind` + Layer 4 per-entity `custom_data` without breaking material batching.
import falx::scene_common::user_globals;
import falx::surface::{
    VertexIn, VertexOutput, FragmentIn, SurfaceData,
    default_vertex_output, default_surface, apply_uv_transform,
};

@shader(shading_model(foliage), blend(opaque), cull(none), depth_write(true))
@material_params
struct MaterialParams {
    /// 叶片基础色 | group: 植被表面 | group_order: 10 | order: 10 | tip: 主叶片基础反照率
    @default(vec4(0.22, 0.56, 0.24, 1.0))
    @color
    base_color: vec4<f32>,

    /// 叶尖渐变色 | group: 植被表面 | order: 20 | tip: 仅在启用 USE_TIP_TINT 时参与着色
    @default(vec4(0.68, 0.84, 0.26, 1.0))
    @color
    @visible_if(USE_TIP_TINT)
    tip_color: vec4<f32>,

    /// 粗糙度 | group: 植被表面 | order: 30
    @default(0.48)
    @range(0.05, 1.0)
    roughness: f32,

    /// 背光透射强度 | group: 植被表面 | order: 40 | tip: 延迟 GBuffer Foliage 模型薄片透射
    @default(0.55)
    @range(0.0, 1.0)
    translucency: f32,

    /// 透明裁剪阈值 | group: 植被表面 | order: 50
    @default(0.5)
    @range(0.0, 1.0)
    alpha_cutoff: f32,

    /// 风场参数 | group: 风动变形 (WPO) | group_order: 20 | order: 10 | tip: X=振幅, Y=频率, Z=阵风强度, W=相位偏移
    @default(vec4(0.18, 2.2, 0.08, 0.0))
    @mixvec(amp(0.0, 1.0), freq(0.1, 10.0), gust(0.0, 0.5), phase(0.0, 6.283))
    @visible_if(USE_WIND)
    wind_params: vec4<f32>,

    /// UV 平铺与偏移 | group: 植被表面 | order: 60
    @default(vec4(1.0, 1.0, 0.0, 0.0))
    @mixvec(scale_x(0.01, 16.0), scale_y(0.01, 16.0), offset_x(-4.0, 4.0), offset_y(-4.0, 4.0))
    uv_transform: vec4<f32>,
};

/// 叶片颜色贴图 | group: 贴图输入 | group_order: 30 | order: 10 | channels: RGB=叶片反照率, A=裁剪蒙版
@material_texture
@srgb
@default_tex(white)
@bind_keyword(USE_ALBEDO_MAP)
@sampler(linear_repeat)
var albedo_map: texture_2d<f32>;

/// 启用风场顶点动画 (WPO) | group: 功能开关 | group_order: 40 | order: 10
@keyword
override USE_WIND: bool = false;

/// 启用高频阵风扰动 | group: 功能开关 | order: 20 | tip: 嵌套在 USE_WIND 内，关闭 USE_WIND 时自动折叠零变体开销
@keyword
override USE_BREEZE_GUST: bool = false;

/// 启用叶尖染色 | group: 功能开关 | order: 30 | tip: 纯着色关键字，自动从 Shadow/PreDepth/Velocity 剔除
@keyword
override USE_TIP_TINT: bool = false;

/// 启用叶片贴图 | group: 功能开关 | order: 40
@keyword
override USE_ALBEDO_MAP: bool = false;

fn eval_vertex(in_v: VertexIn, mat: MaterialParams) -> VertexOutput {
    var out = default_vertex_output();
    if (USE_WIND) {
        let height_mask = clamp(in_v.local_pos.y + 0.5, 0.0, 1.0);
        let entity_phase = in_v.custom_data[0].x;
        let wind_dir = user_globals.wind.xyz + vec3<f32>(0.6, 0.0, 0.35);
        let phase = in_v.time * mat.wind_params.y + in_v.world_pos.x * 0.7 + mat.wind_params.w + entity_phase;
        var sway = sin(phase) * mat.wind_params.x * height_mask;
        if (USE_BREEZE_GUST) {
            sway += sin(phase * 3.1 + in_v.world_pos.z * 1.9) * mat.wind_params.z * height_mask;
        }
        out.world_offset = wind_dir * sway;
    }
    return out;
}

fn eval_alpha_clip(in_f: FragmentIn, mat: MaterialParams) -> f32 {
    var a = mat.base_color.a * in_f.color.a;
    if (USE_ALBEDO_MAP) {
        let uv = apply_uv_transform(in_f.uv0, mat.uv_transform);
        a *= textureSample(albedo_map, sampler_linear_repeat, uv).a;
    }
    return a - mat.alpha_cutoff + 0.5;
}

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    let uv = apply_uv_transform(in_f.uv0, mat.uv_transform);
    var col = mat.base_color * in_f.color;
    if (USE_ALBEDO_MAP) {
        col *= textureSample(albedo_map, sampler_linear_repeat, uv);
    }
    var rgb = col.rgb;
    if (USE_TIP_TINT) {
        let tip = clamp(in_f.uv0.y, 0.0, 1.0);
        rgb = mix(rgb, mat.tip_color.rgb, tip * 0.65);
    }
    // Per-entity Layer 4 custom_data[1] additive tint shift (zero material batch break)
    let entity_tint = in_f.custom_data[1].rgb;
    s.base_color = clamp(rgb + entity_tint * 0.15, vec3<f32>(0.0), vec3<f32>(1.0));
    s.alpha = col.a;
    s.alpha_cutoff = mat.alpha_cutoff;
    s.roughness = mat.roughness;
    s.metallic = 0.0;
    s.translucency = mat.translucency;
    s.double_sided = true;
    return s;
}
