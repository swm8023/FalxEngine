// Built-in Falx 2.0 Standard Physically-Based Surface Shader (`StandardLit`).
//
// Single-file annotation-driven 2.0 Surface Shader:
//   - Zero manual `@group(1)` bindings or padding; `MaterialParams` is auto-packed by alignment.
//   - Single-select `SHADING_MODEL` enum (1=DefaultLit..7=Subsurface) for symmetric Forward/Deferred
//     behavior and 3-bit Stencil single-RenderPass Deferred dispatch, plus orthogonal Forward
//     `USE_TRANSMISSION` glass/lens optics.
//   - Six base maps plus two linear maps per active glTF layer. Cook checks
//     the Forward Full limit of eight active material textures per variant.

import falx::surface::{
    FragmentIn, SurfaceData, default_surface, eval_normal_map, apply_detail_normal, apply_uv_transform,
};

@shader(shading_model(default_lit), blend(opaque), cull(back), depth_write(true))
@material_params
struct MaterialParams {
    /// 基础颜色 | group: 表面属性 | group_order: 10 | order: 10 | tip: 线性基础反照率与透明度 (RGBA)
    @default(vec4(1.0, 1.0, 1.0, 1.0))
    @color
    base_color: vec4<f32>,

    /// 金属度 | group: 表面属性 | order: 20 | tip: 0 为非金属，1 为纯金属
    @default(0.0)
    @range(0.0, 1.0)
    metallic: f32,

    /// 粗糙度 | group: 表面属性 | order: 30 | tip: 控制微表面高光扩散程度
    @default(0.5)
    @range(0.04, 1.0)
    roughness: f32,

    /// 非金属高光 | group: 表面属性 | order: 35 | tip: 0.5 对应标准 4% (F0=0.04) 反射率
    @default(0.5)
    @range(0.0, 1.0)
    specular: f32,

    /// 折射率 IOR | group: 表面属性 | order: 38 | tip: 标准电介质折射率 (默认 1.5)
    @default(1.5)
    @range(1.0, 2.5)
    ior: f32,

    /// 法线强度 | group: 表面属性 | order: 40 | tip: 切线空间法线贴图强度系数
    @default(1.0)
    @range(0.0, 2.0)
    @visible_if(USE_NORMAL_MAP)
    normal_scale: f32,

    /// 环境光遮蔽强度 | group: 表面属性 | order: 50 | tip: AO 贴图影响强度
    @default(1.0)
    @range(0.0, 1.0)
    @visible_if(AO_SOURCE != None)
    occlusion_strength: f32,

    /// 透明度裁剪阈值 | group: 表面属性 | order: 60 | tip: AlphaMask 模式下低于该值的像素将被丢弃
    @default(0.5)
    @range(0.0, 1.0)
    @visible_if(blend == mask)
    alpha_cutoff: f32,

    /// UV 平铺与偏移 | group: 表面属性 | order: 70 | tip: XY=平铺倍数, ZW=偏移
    @default(vec4(1.0, 1.0, 0.0, 0.0))
    @mixvec(scale_x(0.01, 64.0), scale_y(0.01, 64.0), offset_x(-10.0, 10.0), offset_y(-10.0, 10.0))
    uv_transform: vec4<f32>,

    /// 自发光颜色 | group: 自发光 | group_order: 20 | order: 10 | tip: HDR 自发光颜色
    @default(vec4(0.0, 0.0, 0.0, 1.0))
    @hdr
    emissive_factor: vec4<f32>,

    /// 自发光强度 | group: 自发光 | order: 20 | tip: HDR 自发光乘数
    @default(1.0)
    @range(0.0, 32.0)
    emissive_strength: f32,

    /// 序列帧参数 | group: 自发光 | order: 30 | tip: X=列数, Y=行数, Z=帧率 FPS
    @default(vec4(1.0, 1.0, 0.0, 0.0))
    @visible_if(USE_EMISSIVE_MAP)
    emissive_grid_fps: vec4<f32>,

    /// 细节平铺与调制 | group: 细节 | group_order: 30 | order: 10 | tip: X=平铺, Y=色度对比, Z=法线斜率, W=粗糙度扰动
    @default(vec4(0.0, 0.0, 0.0, 0.0))
    @visible_if(USE_DETAIL_MAP)
    detail_params: vec4<f32>,

    /// 清漆权重 | group: 清漆 (ClearCoat) | group_order: 40 | order: 10
    @default(0.0)
    @range(0.0, 1.0)
    @visible_if(SHADING_MODEL == ClearCoat)
    coat_weight: f32,

    /// 清漆粗糙度 | group: 清漆 (ClearCoat) | order: 20
    @default(0.1)
    @range(0.04, 1.0)
    @visible_if(SHADING_MODEL == ClearCoat)
    coat_roughness: f32,

    /// 织物绒面强度 | group: 布料 (Cloth) | group_order: 50 | order: 10
    @default(0.0)
    @range(0.0, 1.0)
    @visible_if(SHADING_MODEL == Cloth)
    sheen: f32,

    /// 丝绸高光颜色 | group: 布料 (Cloth) | order: 20
    @default(vec4(0.0, 0.0, 0.0, 0.5))
    @color
    @visible_if(SHADING_MODEL == Cloth)
    sheen_color: vec4<f32>,

    /// 丝绸高光粗糙度 | group: 布料 (Cloth) | order: 30
    @default(0.5)
    @range(0.05, 1.0)
    @visible_if(SHADING_MODEL == Cloth)
    sheen_roughness: f32,

    /// 薄片透光率 | group: 植被与布料透光 | group_order: 55 | order: 10 | tip: 树叶或薄布料背光透射强度
    @default(0.0)
    @range(0.0, 1.0)
    @visible_if(SHADING_MODEL == Foliage || SHADING_MODEL == Cloth)
    translucency: f32,

    /// 各向异性强度 | group: 各向异性 (Anisotropic) | group_order: 60 | order: 10
    @default(0.0)
    @range(0.0, 1.0)
    @visible_if(SHADING_MODEL == Anisotropic)
    anisotropy: f32,

    /// 各向异性旋转弧度 | group: 各向异性 (Anisotropic) | order: 20
    @default(0.0)
    @range(0.0, 6.2831853)
    @visible_if(SHADING_MODEL == Anisotropic)
    anisotropy_rotation: f32,

    /// 高光染色 | group: 高光染色与干涉 (SpecularTint) | group_order: 65 | order: 10 | tip: 非金属高光颜色调制与 F90 (A)
    @default(vec4(1.0, 1.0, 1.0, 1.0))
    @color
    @visible_if(SHADING_MODEL == SpecularTint)
    specular_color: vec4<f32>,

    /// 薄膜干涉与逆反射 | group: 高光染色与干涉 (SpecularTint) | order: 20 | tip: X=干涉权重, Y=薄膜IOR, Z=厚度(nm), W=逆反射
    @default(vec4(0.0, 1.3, 350.0, 0.0))
    @visible_if(SHADING_MODEL == SpecularTint)
    iridescence_params: vec4<f32>,

    /// 次表面散射颜色 | group: 次表面散射 (Subsurface) | group_order: 70 | order: 10 | tip: 皮肤/蜡质次表面散射染色
    @default(vec4(0.85, 0.25, 0.15, 1.0))
    @color
    @visible_if(SHADING_MODEL == Subsurface)
    subsurface_color: vec4<f32>,

    /// 次表面散射权重 | group: 次表面散射 (Subsurface) | order: 20
    @default(0.0)
    @range(0.0, 1.0)
    @visible_if(SHADING_MODEL == Subsurface)
    subsurface_weight: f32,

    /// 次表面散射半径 | group: 次表面散射 (Subsurface) | order: 30
    @default(0.5)
    @range(0.0, 2.0)
    @visible_if(SHADING_MODEL == Subsurface)
    subsurface_radius: f32,

    /// 透射率 | group: 光学折射 | group_order: 80 | order: 10 | tip: 玻璃/液体折射透射强度 (Forward)
    @default(0.0)
    @range(0.0, 1.0)
    @visible_if(USE_TRANSMISSION)
    transmission: f32,

    /// 介质厚度与衰减 | group: 光学折射 | order: 20 | tip: X=厚度(m), Y=衰减距离(m), Z=透镜曲率半径(m), W=色散
    @default(vec4(0.01, 1.0, 0.0, 0.0))
    @visible_if(USE_TRANSMISSION)
    optics_params: vec4<f32>,

    /// 介质吸收颜色 | group: 光学折射 | order: 30
    @default(vec4(1.0, 1.0, 1.0, 1.0))
    @color
    @visible_if(USE_TRANSMISSION)
    attenuation_color: vec4<f32>,
};

/// 基础色贴图 | group: 贴图 | group_order: 15 | order: 10 | channels: RGB=基础反照率, A=不透明度
@material_texture
@srgb
@default_tex(white)
@bind_keyword(USE_BASE_COLOR_MAP)
@sampler(linear_repeat)
var base_color_map: texture_2d<f32>;

/// 法线贴图 | group: 贴图 | order: 20 | channels: RG=切线法线XY, B=法线Z(BC5可省)
@material_texture
@linear
@default_tex(flat_normal)
@bind_keyword(USE_NORMAL_MAP)
@sampler(linear_repeat)
var normal_map: texture_2d<f32>;

/// 金属度/粗糙度贴图 | group: 贴图 | order: 30 | channels: R=AO(打包ORM时), G=粗糙度, B=金属度
@material_texture
@linear
@default_tex(white)
@bind_keyword(USE_MR_MAP)
@sampler(linear_repeat)
var metallic_roughness_map: texture_2d<f32>;

/// 环境光遮蔽贴图 | group: 贴图 | order: 40 | channels: R=静态环境遮蔽
@material_texture
@linear
@default_tex(white)
@visible_if(AO_SOURCE == SeparateMap)
@sampler(linear_repeat)
var occlusion_map: texture_2d<f32>;

/// 自发光贴图 | group: 贴图 | order: 50 | channels: RGB=自发光颜色
@material_texture
@srgb
@default_tex(white)
@bind_keyword(USE_EMISSIVE_MAP)
@sampler(linear_repeat)
var emissive_map: texture_2d<f32>;

/// 细节扰动贴图 | group: 贴图 | order: 60 | channels: RG=细节法线斜率, B=细节高度/粗糙扰动
@material_texture
@linear
@default_tex(flat_normal)
@bind_keyword(USE_DETAIL_MAP)
@sampler(linear_repeat)
var detail_map: texture_2d<f32>;

/// 清漆权重贴图 | group: 清漆 (ClearCoat) | order: 11 | channels: R=清漆权重乘数
@material_texture
@linear
@default_tex(white)
@visible_if(SHADING_MODEL == ClearCoat)
@bind_keyword(USE_EXTENSION_MAPS)
@sampler(linear_repeat)
var coat_map: texture_2d<f32>;

/// 清漆粗糙度贴图 | group: 清漆 (ClearCoat) | order: 21 | channels: G=清漆粗糙度乘数
@material_texture
@linear
@default_tex(white)
@visible_if(SHADING_MODEL == ClearCoat)
@bind_keyword(USE_EXTENSION_MAPS)
@sampler(linear_repeat)
var coat_roughness_map: texture_2d<f32>;

/// 透射贴图 | group: 光学折射 | order: 11 | channels: R=透射率乘数
@material_texture
@linear
@default_tex(white)
@visible_if(USE_TRANSMISSION)
@bind_keyword(USE_EXTENSION_MAPS)
@sampler(linear_repeat)
var transmission_map: texture_2d<f32>;

/// 厚度贴图 | group: 光学折射 | order: 21 | channels: G=介质厚度乘数
@material_texture
@linear
@default_tex(white)
@visible_if(USE_TRANSMISSION)
@bind_keyword(USE_EXTENSION_MAPS)
@sampler(linear_repeat)
var thickness_map: texture_2d<f32>;

/// 着色模型 | order: 10 | tip: 选择延迟/前向物理着色模型（单选互斥） | labels: DefaultLit=标准 PBR (DefaultLit), ClearCoat=清漆 (ClearCoat), Cloth=布料 (Cloth), Anisotropic=各向异性 (Anisotropic), Foliage=植被透光 (Foliage), SpecularTint=高光染色/干涉 (SpecularTint), Subsurface=次表面散射 (Subsurface)
@keyword
@surface_option
@enum_keyword(
    DefaultLit(1),
    ClearCoat(2),
    Cloth(3),
    Anisotropic(4),
    Foliage(5),
    SpecularTint(6),
    Subsurface(7),
)
override SHADING_MODEL: i32 = 1;

/// 光学折射/玻璃 | order: 20 | tip: 启用前向玻璃与透镜折射（路由至 Forward 通道）
@keyword
@surface_option
override USE_TRANSMISSION: bool = false;

/// AO 来源 | group: 贴图 | order: 5 | tip: 选择环境光遮蔽贴图通道来源 | labels: None=无, PackedORM=打包 ORM, SeparateMap=独立贴图
@keyword
@enum_keyword(None(0), PackedORM(1), SeparateMap(2))
override AO_SOURCE: i32 = 0;

/// 各向异性纹理过滤 | group: 贴图 | order: 6 | tip: 提升斜视地面和墙面时的贴图清晰度，增加纹理采样开销。自发光序列帧仍使用线性过滤。
@keyword
override USE_ANISOTROPIC_FILTER: bool = false;

/// 启用基础色贴图 | group: 贴图 | order: 11
@keyword
@hidden
override USE_BASE_COLOR_MAP: bool = false;

/// 启用法线贴图 | group: 贴图 | order: 21
@keyword
@hidden
override USE_NORMAL_MAP: bool = false;

/// 启用金属粗糙贴图 | group: 贴图 | order: 31
@keyword
@hidden
override USE_MR_MAP: bool = false;

/// 启用自发光贴图 | group: 贴图 | order: 51
@keyword
@hidden
override USE_EMISSIVE_MAP: bool = false;

/// 启用细节贴图 | group: 贴图 | order: 61
@keyword
@hidden
override USE_DETAIL_MAP: bool = false;

// Derived once from the resolved StandardLit material. Keep one switch for
// both pairs to bound the full keyword product and leave mapless paths alone.
@keyword
@hidden
override USE_EXTENSION_MAPS: bool = false;

/// 双面法线翻转（随面剔除=双面自动同步） | group: 表面属性 | order: 99
@keyword
@hidden
override DOUBLE_SIDED: bool = false;

// Shader 2.0 specializes this branch before emission. Keep one sample per map.
fn sample_repeat_grad(tex: texture_2d<f32>, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    if (USE_ANISOTROPIC_FILTER) {
        return textureSampleGrad(tex, sampler_aniso_repeat, uv, dx, dy);
    } else {
        return textureSampleGrad(tex, sampler_linear_repeat, uv, dx, dy);
    }
}

fn sample_emissive_flipbook(uv: vec2<f32>, grid: vec2<f32>, frame: f32) -> vec3<f32> {
    let total = max(grid.x * grid.y, 1.0);
    let idx = frame % total;
    let cell = vec2<f32>(idx % grid.x, floor(idx / grid.x));
    let half_texel = 0.5 * grid / vec2<f32>(textureDimensions(emissive_map));
    let pos = cell + clamp(uv, half_texel, 1.0 - half_texel);
    // A wider footprint could bleed across the atlas cell's half-texel inset.
    return textureSampleLevel(emissive_map, sampler_linear_repeat, pos / grid, 0.0).rgb;
}

fn eval_alpha_clip(in_f: FragmentIn, mat: MaterialParams) -> f32 {
    var a = mat.base_color.a * in_f.color.a;
    if (USE_BASE_COLOR_MAP) {
        let uv = apply_uv_transform(in_f.uv0, mat.uv_transform);
        if (USE_ANISOTROPIC_FILTER) {
            a *= textureSample(base_color_map, sampler_aniso_repeat, uv).a;
        } else {
            a *= textureSample(base_color_map, sampler_linear_repeat, uv).a;
        }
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

    // 1. Base Color + Alpha
    var base_rgba = mat.base_color * in_f.color;
    if (USE_BASE_COLOR_MAP) {
        base_rgba *= sample_repeat_grad(base_color_map, uv, duv_dx, duv_dy);
    }
    s.base_color = base_rgba.rgb;
    s.alpha = base_rgba.a;

    // 2. Normal + optional Detail relief
    var n_ws = normalize(in_f.world_normal);
    if (DOUBLE_SIDED && !in_f.front_facing) {
        n_ws = -n_ws;
    }
    if (USE_NORMAL_MAP) {
        let ns = sample_repeat_grad(normal_map, uv, duv_dx, duv_dy).xyz;
        n_ws = eval_normal_map(in_f, ns, mat.normal_scale, DOUBLE_SIDED);
    }

    var grain = vec3<f32>(0.0);
    if (USE_DETAIL_MAP) {
        let tiling = max(mat.detail_params.x, 1.0);
        let d_uv = uv * tiling;
        grain = sample_repeat_grad(detail_map, d_uv, duv_dx * tiling, duv_dy * tiling).rgb * 2.0
            - vec3<f32>(256.0 / 255.0);
        s.base_color = clamp(s.base_color * (1.0 + mat.detail_params.y * grain.z), vec3<f32>(0.0), vec3<f32>(1.0));
        n_ws = apply_detail_normal(in_f, n_ws, grain, mat.detail_params.z, DOUBLE_SIDED);
    }
    s.normal_ws = n_ws;

    // 3. Metallic, Roughness, AO
    var mr = vec3<f32>(1.0);
    if (USE_MR_MAP) {
        mr = sample_repeat_grad(metallic_roughness_map, uv, duv_dx, duv_dy).rgb;
    }
    s.metallic = clamp(mat.metallic * mr.b, 0.0, 1.0);
    s.roughness = clamp(mat.roughness * mr.g + grain.z * mat.detail_params.w, 0.04, 1.0);
    s.specular = mat.specular;
    s.ior = mat.ior;

    var occ = 1.0;
    if (AO_SOURCE == 1) {
        occ = mr.r;
    } else if (AO_SOURCE == 2) {
        occ = sample_repeat_grad(occlusion_map, uv, duv_dx, duv_dy).r;
    }
    s.ao = mix(1.0, occ, mat.occlusion_strength);

    // 4. Emissive (+ optional flipbook grid)
    var em = mat.emissive_factor.rgb * mat.emissive_strength;
    if (USE_EMISSIVE_MAP) {
        let grid = mat.emissive_grid_fps.xy;
        if (grid.x * grid.y > 1.5) {
            let frame = mat.emissive_grid_fps.z * in_f.time;
            let c0 = sample_emissive_flipbook(uv, grid, floor(frame));
            let c1 = sample_emissive_flipbook(uv, grid, floor(frame) + 1.0);
            em *= mix(c0, c1, fract(frame));
        } else {
            em *= sample_repeat_grad(emissive_map, uv, duv_dx, duv_dy).rgb;
        }
    }
    s.emissive = em;

    // 5. Single-select Shading Model (compile-time folded per variant; exact Forward/Deferred parity)
    s.shading_model = u32(SHADING_MODEL);
    if (SHADING_MODEL == 2) {
        var coat = vec2<f32>(1.0);
        if (USE_EXTENSION_MAPS) {
            coat.x = sample_repeat_grad(coat_map, uv, duv_dx, duv_dy).r;
            coat.y = sample_repeat_grad(coat_roughness_map, uv, duv_dx, duv_dy).g;
        }
        s.coat_weight = mat.coat_weight * coat.x;
        s.coat_roughness = mat.coat_roughness * coat.y;
    } else if (SHADING_MODEL == 3) {
        s.sheen = mat.sheen;
        s.sheen_color = mat.sheen_color.rgb;
        s.sheen_roughness = mat.sheen_roughness;
        s.translucency = mat.translucency;
    } else if (SHADING_MODEL == 4) {
        s.anisotropy = mat.anisotropy;
        let t = normalize(in_f.world_tangent.xyz - n_ws * dot(n_ws, in_f.world_tangent.xyz));
        let b = cross(n_ws, t) * in_f.world_tangent.w;
        let ca = cos(mat.anisotropy_rotation);
        let sa = sin(mat.anisotropy_rotation);
        s.anisotropy_dir = normalize(t * ca + b * sa);
    } else if (SHADING_MODEL == 5) {
        s.translucency = mat.translucency;
    } else if (SHADING_MODEL == 6) {
        s.specular_color = mat.specular_color.rgb;
        s.specular_f90 = mat.specular_color.a;
        s.iridescence = mat.iridescence_params.x;
        s.iridescence_ior = max(mat.iridescence_params.y, 1.0);
        s.iridescence_thickness = mat.iridescence_params.z;
        s.retroreflection = mat.iridescence_params.w;
    } else if (SHADING_MODEL == 7) {
        s.subsurface_color = mat.subsurface_color.rgb;
        s.subsurface_weight = mat.subsurface_weight;
        s.subsurface_radius = mat.subsurface_radius;
    }

    if (USE_TRANSMISSION) {
        var optics = vec2<f32>(1.0);
        if (USE_EXTENSION_MAPS) {
            optics.x = sample_repeat_grad(transmission_map, uv, duv_dx, duv_dy).r;
            optics.y = sample_repeat_grad(thickness_map, uv, duv_dx, duv_dy).g;
        }
        s.transmission = mat.transmission * optics.x;
        s.thickness = mat.optics_params.x * optics.y;
        s.attenuation_distance = max(mat.optics_params.y, 1e-4);
        s.lens_radius = mat.optics_params.z;
        s.dispersion = mat.optics_params.w;
        s.attenuation_color = mat.attenuation_color.rgb;
    }

    return s;
}
