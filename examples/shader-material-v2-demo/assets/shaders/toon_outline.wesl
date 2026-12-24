// Custom Shader 2.0 Showcase: Cel-Shaded CustomForward + `@extra_pass` Backface Outline (`ToonOutline`).
// Demonstrates:
//   - `shading_model(custom_forward)` with custom `eval_custom_lighting` (stepped NPR ramp + rim glow).
//   - `@extra_pass(name(outline), ...)` sharing the exact same `@group(1)` MaterialParams SSBO.
import falx::surface::{
    VertexIn, VertexOutput, FragmentIn, SurfaceData, LightingContext,
    default_vertex_output, default_surface,
};

@shader(shading_model(custom_forward), blend(opaque), cull(back), depth_write(true))
@material_params
struct MaterialParams {
    /// 主体亮部颜色 | group: 卡通着色 | group_order: 10 | order: 10
    @default(vec4(0.95, 0.42, 0.28, 1.0))
    @color
    base_color: vec4<f32>,

    /// 暗部阴影颜色 | group: 卡通着色 | order: 20
    @default(vec4(0.28, 0.16, 0.34, 1.0))
    @color
    shadow_tint: vec4<f32>,

    /// 边缘光颜色 | group: 卡通着色 | order: 30
    @default(vec4(1.0, 0.85, 0.45, 1.0))
    @hdr
    rim_color: vec4<f32>,

    /// 色阶阈值 | group: 卡通着色 | order: 40
    @default(0.32)
    @range(-0.5, 0.8)
    ramp_threshold: f32,

    /// 描边颜色 | group: 外描边 (ExtraPass) | group_order: 20 | order: 10
    @default(vec4(0.06, 0.04, 0.08, 1.0))
    @color
    outline_color: vec4<f32>,

    /// 描边宽度 (m) | group: 外描边 (ExtraPass) | order: 20
    @default(0.025)
    @range(0.0, 0.15)
    outline_width: f32,
};

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    s.base_color = mat.base_color.rgb;
    s.emissive = mat.rim_color.rgb;
    s.roughness = clamp(mat.ramp_threshold + 0.5, 0.04, 1.0);
    s.subsurface_color = mat.shadow_tint.rgb;
    return s;
}

fn eval_custom_lighting(in_f: FragmentIn, s: SurfaceData, ctx: LightingContext) -> vec4<f32> {
    let n = normalize(s.normal_ws);
    let l = normalize(ctx.sun_dir);
    let v = normalize(ctx.view_dir);
    let ndotl = dot(n, l);
    let threshold = s.roughness - 0.5;
    let lit_band = smoothstep(threshold - 0.04, threshold + 0.04, ndotl);
    let cel_diffuse = mix(s.subsurface_color, s.base_color, lit_band);

    let h = normalize(l + v);
    let spec_band = step(0.92, max(dot(n, h), 0.0)) * lit_band;
    let rim = pow(1.0 - clamp(dot(n, v), 0.0, 1.0), 3.0) * max(ndotl, 0.15);

    let color = cel_diffuse * (ctx.sun_color * 0.65 + ctx.ambient_color + vec3<f32>(0.35))
        + vec3<f32>(0.55) * spec_band
        + s.emissive * (rim * 0.6);
    return vec4<f32>(color * ctx.exposure, 1.0);
}

@extra_pass(name(outline), stage(vertex), cull(front), depth_write(true))
fn outline_vs(in_v: VertexIn, mat: MaterialParams) -> VertexOutput {
    var out = default_vertex_output();
    out.world_offset = normalize(in_v.world_normal) * mat.outline_width;
    return out;
}

@extra_pass(name(outline), stage(fragment), cull(front), depth_write(true))
fn outline_fs(in_f: FragmentIn, mat: MaterialParams) -> vec4<f32> {
    return vec4<f32>(mat.outline_color.rgb, 1.0);
}
