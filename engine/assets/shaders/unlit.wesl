// Built-in Falx 2.0 Unlit Surface Shader (`Unlit`).
// Writes unlit HDR color directly to MRT 0 SceneColor in Deferred (ShadingModel 0) or Forward.

import falx::surface::{FragmentIn, SurfaceData, default_surface, apply_uv_transform};

@shader(shading_model(unlit), blend(opaque), cull(back), depth_write(true))
@material_params
struct MaterialParams {
    /// 基础颜色 | group: 基础属性 | group_order: 10 | order: 10
    @default(vec4(1.0, 1.0, 1.0, 1.0))
    @color
    base_color: vec4<f32>,

    /// 亮度增益 | group: 基础属性 | order: 20 | tip: HDR 发光倍增
    @default(1.0)
    @range(0.0, 32.0)
    intensity: f32,

    /// 透明度裁剪阈值 | group: 基础属性 | order: 30
    @default(0.5)
    @range(0.0, 1.0)
    alpha_cutoff: f32,

    /// UV 平铺与偏移 | group: 基础属性 | order: 40
    @default(vec4(1.0, 1.0, 0.0, 0.0))
    @mixvec(scale_x(0.01, 64.0), scale_y(0.01, 64.0), offset_x(-10.0, 10.0), offset_y(-10.0, 10.0))
    uv_transform: vec4<f32>,
};

/// 颜色贴图 | group: 贴图 | group_order: 20 | order: 10 | channels: RGB=颜色, A=透明度
@material_texture
@srgb
@default_tex(white)
@bind_keyword(USE_BASE_COLOR_MAP)
@sampler(linear_repeat)
var base_color_map: texture_2d<f32>;

/// 启用颜色贴图 | group: 功能开关 | group_order: 30 | order: 10
@keyword
override USE_BASE_COLOR_MAP: bool = false;

fn eval_alpha_clip(in_f: FragmentIn, mat: MaterialParams) -> f32 {
    var a = mat.base_color.a * in_f.color.a;
    if (USE_BASE_COLOR_MAP) {
        let uv = apply_uv_transform(in_f.uv0, mat.uv_transform);
        a *= textureSample(base_color_map, sampler_linear_repeat, uv).a;
    }
    return a - mat.alpha_cutoff + 0.5;
}

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    var col = mat.base_color * in_f.color;
    if (USE_BASE_COLOR_MAP) {
        let uv = apply_uv_transform(in_f.uv0, mat.uv_transform);
        col *= textureSample(base_color_map, sampler_linear_repeat, uv);
    }
    s.base_color = col.rgb * mat.intensity;
    s.alpha = col.a;
    s.alpha_cutoff = mat.alpha_cutoff;
    return s;
}
