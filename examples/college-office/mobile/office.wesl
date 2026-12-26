// College Office mobile surface shader (Falx Shader 2.0 single-file Surface authoring).
// Reuses engine PBR + baked lightmap + directional/local lighting + auto-derived Shadow/PreDepth/Velocity passes.
import falx::surface::{
    FragmentIn, SurfaceData, default_surface, eval_normal_map, apply_detail_normal, apply_uv_transform,
};

@shader(shading_model(default_lit), blend(opaque), cull(back), depth_write(true))
@material_params
struct MaterialParams {
    /// 基础颜色 | group: 表面属性 | group_order: 10 | order: 10
    @default(vec4(1.0, 1.0, 1.0, 1.0))
    @color
    base_color: vec4<f32>,

    /// 金属度 | group: 表面属性 | order: 20
    @default(0.0)
    @range(0.0, 1.0)
    metallic: f32,

    /// 粗糙度 | group: 表面属性 | order: 30
    @default(0.5)
    @range(0.08, 1.0)
    roughness: f32,

    /// 法线强度 | group: 表面属性 | order: 40
    @default(1.0)
    @range(0.0, 2.0)
    @visible_if(USE_NORMAL_MAP)
    normal_scale: f32,

    /// 环境光遮蔽强度 | group: 表面属性 | order: 50
    @default(1.0)
    @range(0.0, 1.0)
    @visible_if(AO_SOURCE != None)
    occlusion_strength: f32,

    /// 透明度裁剪阈值 | group: 表面属性 | order: 60
    @default(0.5)
    @range(0.0, 1.0)
    @visible_if(blend == mask)
    alpha_cutoff: f32,

    /// 清漆融合权重 | group: 移动优化 | group_order: 20 | order: 10 | tip: 在移动端折叠为单层高光近似
    @default(0.0)
    @range(0.0, 1.0)
    coat_weight: f32,

    /// 清漆粗糙度 | group: 移动优化 | order: 20
    @default(0.18)
    @range(0.08, 1.0)
    coat_roughness: f32,

    /// UV 平铺与偏移 | group: 表面属性 | order: 70
    @default(vec4(1.0, 1.0, 0.0, 0.0))
    @mixvec(scale_x(0.01, 64.0), scale_y(0.01, 64.0), offset_x(-10.0, 10.0), offset_y(-10.0, 10.0))
    uv_transform: vec4<f32>,

    /// 自发光颜色 | group: 自发光 | group_order: 30 | order: 10
    @default(vec4(0.0, 0.0, 0.0, 1.0))
    @hdr
    emissive_factor: vec4<f32>,

    /// 自发光强度 | group: 自发光 | order: 20
    @default(1.0)
    @range(0.0, 32.0)
    emissive_strength: f32,

    /// 序列帧参数 | group: 自发光 | order: 30 | tip: X=列数, Y=行数, Z=帧率 FPS
    @default(vec4(1.0, 1.0, 0.0, 0.0))
    @visible_if(USE_EMISSIVE_MAP)
    emissive_grid_fps: vec4<f32>,

    /// 细节参数 | group: 细节 | group_order: 40 | order: 10 | tip: X=平铺, Y=色度, Z=法线, W=粗糙度
    @default(vec4(0.0, 0.0, 0.0, 0.0))
    @visible_if(USE_DETAIL_MAP)
    detail_params: vec4<f32>,
};

/// 基础色贴图 | group: 贴图 | group_order: 15 | order: 10 | channels: RGB=基础色, A=透明度
@material_texture
@srgb
@default_tex(white)
@bind_keyword(USE_BASE_COLOR_MAP)
@sampler(linear_repeat)
var base_color_map: texture_2d<f32>;

/// 法线贴图 | group: 贴图 | order: 20 | channels: RG=切线法线
@material_texture
@linear
@default_tex(flat_normal)
@bind_keyword(USE_NORMAL_MAP)
@sampler(linear_repeat)
var normal_map: texture_2d<f32>;

/// 金属度/粗糙度贴图 | group: 贴图 | order: 30 | channels: R=AO, G=粗糙度, B=金属度
@material_texture
@linear
@default_tex(white)
@bind_keyword(USE_MR_MAP)
@sampler(linear_repeat)
var metallic_roughness_map: texture_2d<f32>;

/// 环境光遮蔽贴图 | group: 贴图 | order: 40 | channels: R=AO
@material_texture
@linear
@default_tex(white)
@visible_if(AO_SOURCE == SeparateMap)
@sampler(linear_repeat)
var occlusion_map: texture_2d<f32>;

/// 自发光贴图 | group: 贴图 | order: 50 | channels: RGB=自发光
@material_texture
@srgb
@default_tex(white)
@bind_keyword(USE_EMISSIVE_MAP)
@sampler(linear_repeat)
var emissive_map: texture_2d<f32>;

/// 细节贴图 | group: 贴图 | order: 60 | channels: RG=细节法线, B=细节对比
@material_texture
@linear
@default_tex(flat_normal)
@bind_keyword(USE_DETAIL_MAP)
@sampler(linear_repeat)
var detail_map: texture_2d<f32>;

/// AO 来源 | group: 贴图 | order: 35 | tip: 选择环境光遮蔽通道来源 | labels: None=无 AO, PackedORM=打包 ORM (R通道), SeparateMap=独立 AO 贴图
@enum_keyword(None(0), PackedORM(1), SeparateMap(2))
override AO_SOURCE: i32 = 0;

/// 启用基础色贴图 | group: 贴图 | order: 100
@hidden
@keyword
override USE_BASE_COLOR_MAP: bool = false;

/// 启用法线贴图 | group: 贴图 | order: 101
@hidden
@keyword
override USE_NORMAL_MAP: bool = false;

/// 启用金粗贴图 | group: 贴图 | order: 102
@hidden
@keyword
override USE_MR_MAP: bool = false;

/// 启用自发光贴图 | group: 贴图 | order: 103
@hidden
@keyword
override USE_EMISSIVE_MAP: bool = false;

/// 启用细节贴图 | group: 贴图 | order: 104
@hidden
@keyword
override USE_DETAIL_MAP: bool = false;

/// 双面法线翻转（随渲染状态 cull == none 自动派生） | group: 表面属性 | order: 110
@hidden
@keyword
override DOUBLE_SIDED: bool = false;

fn sample_flame(uv: vec2<f32>, grid: vec2<f32>, frame: f32) -> vec3<f32> {
    let total = max(grid.x * grid.y, 1.0);
    let idx = frame % total;
    let cell = vec2<f32>(idx % grid.x, floor(idx / grid.x));
    let margin = 0.5 * grid / vec2<f32>(textureDimensions(emissive_map));
    let st = (cell + clamp(uv, margin, vec2<f32>(1.0) - margin)) / grid;
    return textureSampleLevel(emissive_map, sampler_linear_repeat, st, 0.0).rgb;
}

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
    let uv = apply_uv_transform(in_f.uv0, mat.uv_transform);
    let duv_dx = dpdx(uv);
    let duv_dy = dpdy(uv);
    s.double_sided = DOUBLE_SIDED;
    s.alpha_cutoff = mat.alpha_cutoff;

    var base = mat.base_color * in_f.color;
    if (USE_BASE_COLOR_MAP) {
        base *= textureSampleGrad(base_color_map, sampler_linear_repeat, uv, duv_dx, duv_dy);
    }

    var n_ws = normalize(in_f.world_normal);
    if (DOUBLE_SIDED && !in_f.front_facing) {
        n_ws = -n_ws;
    }
    if (USE_NORMAL_MAP) {
        let ns = textureSampleGrad(normal_map, sampler_linear_repeat, uv, duv_dx, duv_dy).xyz;
        n_ws = eval_normal_map(in_f, ns, mat.normal_scale, DOUBLE_SIDED);
    }

    var grain = vec3<f32>(0.0);
    if (USE_DETAIL_MAP) {
        let tiling = max(mat.detail_params.x, 1.0);
        let d_uv = uv * tiling;
        grain = textureSampleGrad(detail_map, sampler_linear_repeat, d_uv, duv_dx * tiling, duv_dy * tiling).rgb * 2.0
            - vec3<f32>(256.0 / 255.0);
        base = vec4<f32>(clamp(base.rgb * (1.0 + grain.z * mat.detail_params.y), vec3<f32>(0.0), vec3<f32>(1.0)), base.a);
        n_ws = apply_detail_normal(in_f, n_ws, grain, mat.detail_params.z, DOUBLE_SIDED);
    }

    var mr = vec3<f32>(1.0);
    if (USE_MR_MAP) {
        mr = textureSampleGrad(metallic_roughness_map, sampler_linear_repeat, uv, duv_dx, duv_dy).rgb;
    }

    // Fold clearcoat into a single mobile specular lobe for lower ALU cost.
    let coat = mat.coat_weight;
    let base_rough = mat.roughness * mr.g + grain.z * mat.detail_params.w;
    s.base_color = base.rgb;
    s.alpha = base.a;
    s.normal_ws = n_ws;
    s.metallic = clamp(mat.metallic * mr.b, 0.0, 1.0);
    s.roughness = clamp(mix(base_rough, mat.coat_roughness, coat / (1.0 + coat)), 0.1, 1.0);
    s.specular = clamp(0.5 + 0.3125 * coat, 0.0, 1.0);

    var occ = 1.0;
    if (AO_SOURCE == 1) {
        occ = mr.r;
    } else if (AO_SOURCE == 2) {
        occ = textureSampleGrad(occlusion_map, sampler_linear_repeat, uv, duv_dx, duv_dy).r;
    }
    s.ao = mix(1.0, occ, mat.occlusion_strength);

    var em = mat.emissive_factor.rgb * mat.emissive_strength;
    if (USE_EMISSIVE_MAP) {
        let grid = mat.emissive_grid_fps.xy;
        if (grid.x * grid.y > 1.5) {
            let frame = mat.emissive_grid_fps.z * in_f.time;
            em *= mix(sample_flame(uv, grid, floor(frame)), sample_flame(uv, grid, floor(frame) + 1.0), fract(frame));
        } else {
            em *= textureSampleGrad(emissive_map, sampler_linear_repeat, uv, duv_dx, duv_dy).rgb;
        }
    }
    s.emissive = em;
    return s;
}
