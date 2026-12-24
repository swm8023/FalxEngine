// Custom Shader 2.0 Showcase: Texture2DArray Terrain Blending + Custom `@material_sampler` (`TerrainArray`).
// Demonstrates:
//   - `texture_2d_array<f32>` reflection, RHI `Texture2DArray` view binding, and default fallback.
//   - Custom `@material_sampler` with `@sampler_desc(address(repeat), filtering(linear), aniso(8))`.
import falx::surface::{FragmentIn, SurfaceData, default_surface};

@shader(shading_model(default_lit), blend(opaque), cull(back), depth_write(true))
@material_params
struct MaterialParams {
    /// 底层岩石色调 | group: 地形层 | group_order: 10 | order: 10
    @default(vec4(0.32, 0.34, 0.38, 1.0))
    @color
    rock_tint: vec4<f32>,

    /// 上层草地色调 | group: 地形层 | order: 20
    @default(vec4(0.24, 0.44, 0.26, 1.0))
    @color
    grass_tint: vec4<f32>,

    /// 坡度混合参数 | group: 地形层 | order: 30 | tip: X=UV平铺, Y=坡度阈值, Z=过渡平滑度, W=粗糙度
    @default(vec4(6.0, 0.65, 0.15, 0.82))
    @mixvec(tiling(0.5, 32.0), slope_min(0.0, 1.0), blend_soft(0.01, 0.5), roughness(0.1, 1.0))
    layer_params: vec4<f32>,
};

@material_sampler
@sampler_desc(address(repeat), filtering(linear), aniso(8))
var terrain_sampler: sampler;

/// 地形多层图集 (Texture2DArray) | group: 贴图阵列 | group_order: 20 | order: 10 | channels: RGB=各层地表颜色
@material_texture
@srgb
@default_tex(white)
@sampler(terrain_sampler)
var layer_albedo_array: texture_2d_array<f32>;

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    let uv = in_f.uv0 * mat.layer_params.x;
    let layer0 = textureSample(layer_albedo_array, terrain_sampler, uv, 0).rgb * mat.rock_tint.rgb;
    let layer1 = textureSample(layer_albedo_array, terrain_sampler, uv, 1).rgb * mat.grass_tint.rgb;
    let checker = fract(floor(uv.x) * 0.5 + floor(uv.y) * 0.5) * 2.0;
    let up = clamp(dot(normalize(in_f.world_normal), vec3<f32>(0.0, 1.0, 0.0)), 0.0, 1.0);
    let mask = smoothstep(
        mat.layer_params.y - mat.layer_params.z,
        mat.layer_params.y + mat.layer_params.z,
        up,
    );
    let blended = mix(layer0, layer1, mask);
    s.base_color = blended * mix(0.86, 1.04, checker);
    s.roughness = mat.layer_params.w;
    s.metallic = 0.02;
    return s;
}
