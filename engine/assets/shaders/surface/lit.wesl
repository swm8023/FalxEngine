// Built-in Falx 2.0 Standard Physically-Based Surface Shader (`StandardLit`).
//
// Single-file annotation-driven 2.0 Surface Shader:
//   - Zero manual `@group(1)` bindings or padding; `MaterialParams` is auto-packed by alignment.
//   - Supports all 8 Deferred Shading Models (DefaultLit, ClearCoat, Cloth, Anisotropic, Foliage,
//     SpecularTint, Subsurface, Unlit) + Forward Transmission/Glass/Lens + Iridescence + Retroreflection.
//   - Strictly <= 6 material textures so Forward (10 engine + <=6 material <= 16) always fits WebGPU baseline.

import falx::surface::{
    FragmentIn, SurfaceData, default_surface, eval_normal_map, apply_detail_normal, apply_uv_transform,
};
import falx::gbuffer::{
    SHADING_MODEL_AUTO, SHADING_MODEL_SUBSURFACE, SHADING_MODEL_CLEAR_COAT,
    SHADING_MODEL_CLOTH, SHADING_MODEL_ANISOTROPIC, SHADING_MODEL_FOLIAGE,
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

    /// 高光染色 | group: 表面属性 | order: 36 | tip: 非金属高光颜色调制
    @default(vec4(1.0, 1.0, 1.0, 1.0))
    @color
    specular_color: vec4<f32>,

    /// 折射率 IOR | group: 表面属性 | order: 38 | tip: 标准电介质折射率 (默认 1.5)
    @default(1.5)
    @range(1.0, 2.5)
    ior: f32,

    /// 法线强度 | group: 表面属性 | order: 40 | tip: 切线空间法线贴图强度系数
    @default(1.0)
    @range(0.0, 2.0)
    normal_scale: f32,

    /// 环境光遮蔽强度 | group: 表面属性 | order: 50 | tip: AO 贴图影响强度
    @default(1.0)
    @range(0.0, 1.0)
    occlusion_strength: f32,

    /// 透明度裁剪阈值 | group: 表面属性 | order: 60 | tip: AlphaMask 模式下低于该值的像素将被丢弃
    @default(0.5)
    @range(0.0, 1.0)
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
    @visible_if(USE_CLEARCOAT)
    coat_weight: f32,

    /// 清漆粗糙度 | group: 清漆 (ClearCoat) | order: 20
    @default(0.1)
    @range(0.04, 1.0)
    @visible_if(USE_CLEARCOAT)
    coat_roughness: f32,

    /// 织物绒面强度 | group: 布料 (Cloth) | group_order: 50 | order: 10
    @default(0.0)
    @range(0.0, 1.0)
    @visible_if(USE_CLOTH)
    sheen: f32,

    /// 丝绸高光颜色 | group: 布料 (Cloth) | order: 20
    @default(vec4(0.0, 0.0, 0.0, 0.5))
    @color
    @visible_if(USE_CLOTH)
    sheen_color: vec4<f32>,

    /// 丝绸高光粗糙度 | group: 布料 (Cloth) | order: 30
    @default(0.5)
    @range(0.05, 1.0)
    @visible_if(USE_CLOTH)
    sheen_roughness: f32,

    /// 各向异性强度 | group: 各向异性 | group_order: 60 | order: 10
    @default(0.0)
    @range(0.0, 1.0)
    @visible_if(USE_ANISOTROPY)
    anisotropy: f32,

    /// 各向异性旋转弧度 | group: 各向异性 | order: 20
    @default(0.0)
    @range(0.0, 6.2831853)
    @visible_if(USE_ANISOTROPY)
    anisotropy_rotation: f32,

    /// 薄片透光率 | group: 植被与次表面 | group_order: 70 | order: 10 | tip: 树叶/薄布料背光透射强度
    @default(0.0)
    @range(0.0, 1.0)
    @visible_if(USE_FOLIAGE)
    translucency: f32,

    /// 次表面散射颜色 | group: 植被与次表面 | order: 20 | tip: 皮肤/蜡质次表面散射染色
    @default(vec4(0.85, 0.25, 0.15, 1.0))
    @color
    @visible_if(USE_SUBSURFACE)
    subsurface_color: vec4<f32>,

    /// 次表面散射权重 | group: 植被与次表面 | order: 30
    @default(0.0)
    @range(0.0, 1.0)
    @visible_if(USE_SUBSURFACE)
    subsurface_weight: f32,

    /// 次表面散射半径 | group: 植被与次表面 | order: 40
    @default(0.5)
    @range(0.0, 2.0)
    @visible_if(USE_SUBSURFACE)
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

    /// 薄膜干涉参数 | group: 高级光学 | group_order: 90 | order: 10 | tip: X=权重, Y=薄膜IOR, Z=厚度(nm), W=逆反射
    @default(vec4(0.0, 1.3, 350.0, 0.0))
    @visible_if(USE_IRIDESCENCE)
    iridescence_params: vec4<f32>,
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
@bind_keyword(USE_OCCLUSION_MAP)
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

/// 启用基础色贴图 | group: 功能开关 | group_order: 100 | order: 10
@keyword
override USE_BASE_COLOR_MAP: bool = false;

/// 启用法线贴图 | group: 功能开关 | order: 20
@keyword
override USE_NORMAL_MAP: bool = false;

/// 启用金属粗糙贴图 | group: 功能开关 | order: 30
@keyword
override USE_MR_MAP: bool = false;

/// 使用打包 ORM 贴图 (R=AO) | group: 功能开关 | order: 35
@keyword
override USE_PACKED_ORM: bool = false;

/// 启用独立 AO 贴图 | group: 功能开关 | order: 40
@keyword
override USE_OCCLUSION_MAP: bool = false;

/// 启用自发光贴图 | group: 功能开关 | order: 50
@keyword
override USE_EMISSIVE_MAP: bool = false;

/// 启用细节贴图 | group: 功能开关 | order: 60
@keyword
override USE_DETAIL_MAP: bool = false;

/// 启用清漆层 (ClearCoat) | group: 功能开关 | order: 70
@keyword
override USE_CLEARCOAT: bool = false;

/// 启用布料/丝绸 (Cloth) | group: 功能开关 | order: 75
@keyword
override USE_CLOTH: bool = false;

/// 启用各向异性 (Anisotropic) | group: 功能开关 | order: 80
@keyword
override USE_ANISOTROPY: bool = false;

/// 启用植被透光 (Foliage) | group: 功能开关 | order: 85
@keyword
override USE_FOLIAGE: bool = false;

/// 启用次表面散射 (Subsurface) | group: 功能开关 | order: 90
@keyword
override USE_SUBSURFACE: bool = false;

/// 启用光学折射/玻璃 (Forward) | group: 功能开关 | order: 95
@keyword
override USE_TRANSMISSION: bool = false;

/// 启用薄膜干涉/逆反射 | group: 功能开关 | order: 98
@keyword
override USE_IRIDESCENCE: bool = false;

/// 双面法线翻转 | group: 功能开关 | order: 99
@keyword
override DOUBLE_SIDED: bool = false;

fn sample_emissive_flipbook(uv: vec2<f32>, grid: vec2<f32>, frame: f32) -> vec3<f32> {
    let total = max(grid.x * grid.y, 1.0);
    let idx = frame % total;
    let cell = vec2<f32>(idx % grid.x, floor(idx / grid.x));
    let half_texel = 0.5 * grid / vec2<f32>(textureDimensions(emissive_map));
    let pos = cell + clamp(uv, half_texel, 1.0 - half_texel);
    return textureSampleLevel(emissive_map, sampler_linear_repeat, pos / grid, 0.0).rgb;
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

    // 1. Base Color + Alpha
    var base_rgba = mat.base_color * in_f.color;
    if (USE_BASE_COLOR_MAP) {
        base_rgba *= textureSampleGrad(base_color_map, sampler_linear_repeat, uv, duv_dx, duv_dy);
    }
    s.base_color = base_rgba.rgb;
    s.alpha = base_rgba.a;

    // 2. Normal + optional Detail relief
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
        s.base_color = clamp(s.base_color * (1.0 + mat.detail_params.y * grain.z), vec3<f32>(0.0), vec3<f32>(1.0));
        n_ws = apply_detail_normal(in_f, n_ws, grain, mat.detail_params.z, DOUBLE_SIDED);
    }
    s.normal_ws = n_ws;

    // 3. Metallic, Roughness, AO
    var mr = vec3<f32>(1.0);
    if (USE_MR_MAP) {
        mr = textureSampleGrad(metallic_roughness_map, sampler_linear_repeat, uv, duv_dx, duv_dy).rgb;
    }
    s.metallic = clamp(mat.metallic * mr.b, 0.0, 1.0);
    s.roughness = clamp(mat.roughness * mr.g + grain.z * mat.detail_params.w, 0.04, 1.0);
    s.specular = mat.specular;
    s.specular_color = mat.specular_color.rgb;
    s.specular_f90 = mat.specular_color.a;
    s.ior = mat.ior;

    var occ = 1.0;
    if (USE_PACKED_ORM) {
        occ = mr.r;
    } else if (USE_OCCLUSION_MAP) {
        occ = textureSampleGrad(occlusion_map, sampler_linear_repeat, uv, duv_dx, duv_dy).r;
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
            em *= textureSampleGrad(emissive_map, sampler_linear_repeat, uv, duv_dx, duv_dy).rgb;
        }
    }
    s.emissive = em;

    // 5. Optional Shading Model extensions (compiled out completely when keywords are false)
    s.shading_model = SHADING_MODEL_AUTO;
    if (USE_CLEARCOAT) {
        s.coat_weight = mat.coat_weight;
        s.coat_roughness = mat.coat_roughness;
        if (mat.coat_weight > 0.001) {
            s.shading_model = SHADING_MODEL_CLEAR_COAT;
        }
    }
    if (USE_CLOTH) {
        s.sheen = mat.sheen;
        s.sheen_color = mat.sheen_color.rgb;
        s.sheen_roughness = mat.sheen_roughness;
        if (mat.sheen > 0.001 || any(mat.sheen_color.rgb > vec3<f32>(0.0))) {
            s.shading_model = SHADING_MODEL_CLOTH;
        }
    }
    if (USE_ANISOTROPY) {
        s.anisotropy = mat.anisotropy;
        let t = normalize(in_f.world_tangent.xyz - n_ws * dot(n_ws, in_f.world_tangent.xyz));
        let b = cross(n_ws, t) * in_f.world_tangent.w;
        let ca = cos(mat.anisotropy_rotation);
        let sa = sin(mat.anisotropy_rotation);
        s.anisotropy_dir = normalize(t * ca + b * sa);
        if (mat.anisotropy > 0.001) {
            s.shading_model = SHADING_MODEL_ANISOTROPIC;
        }
    }
    if (USE_FOLIAGE) {
        s.translucency = mat.translucency;
        if (mat.translucency > 0.001) {
            s.shading_model = SHADING_MODEL_FOLIAGE;
        }
    }
    if (USE_SUBSURFACE) {
        s.subsurface_color = mat.subsurface_color.rgb;
        s.subsurface_weight = mat.subsurface_weight;
        s.subsurface_radius = mat.subsurface_radius;
        if (mat.subsurface_weight > 0.001) {
            s.shading_model = SHADING_MODEL_SUBSURFACE;
        }
    }
    if (USE_TRANSMISSION) {
        s.transmission = mat.transmission;
        s.thickness = mat.optics_params.x;
        s.attenuation_distance = max(mat.optics_params.y, 1e-4);
        s.lens_radius = mat.optics_params.z;
        s.dispersion = mat.optics_params.w;
        s.attenuation_color = mat.attenuation_color.rgb;
    }
    if (USE_IRIDESCENCE) {
        s.iridescence = mat.iridescence_params.x;
        s.iridescence_ior = max(mat.iridescence_params.y, 1.0);
        s.iridescence_thickness = mat.iridescence_params.z;
        s.retroreflection = mat.iridescence_params.w;
    }

    return s;
}
