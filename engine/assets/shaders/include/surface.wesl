// Falx Shader 2.0 Public Surface Authoring Contract (`falx::surface`).
//
// Custom shaders ONLY author `eval_surface` (and optionally `eval_vertex`, `eval_alpha_clip`,
// `eval_custom_lighting`, `@extra_pass`) against these pure value structs. The engine's pass
// synthesizer and BRDF library handle Deferred GBuffer packing, Forward lighting, Shadows,
// PreDepth, Velocity/TAA, and Planar reflections automatically.

import super::gbuffer::SHADING_MODEL_AUTO;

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

// Complete physically-based surface description populated by `eval_surface`.
// Zero `var<private>` globals: every shading model parameter lives inside this value struct.
public struct SurfaceData {
    // Core PBR parameters
    base_color: vec3<f32>,
    normal_ws: vec3<f32>,
    metallic: f32,
    roughness: f32,
    specular: f32,             // scalar dielectric specular [0..1] (0.5 -> F0 = 0.04)
    specular_color: vec3<f32>, // dielectric specular tint (white by default)
    specular_f90: f32,         // grazing reflectance multiplier (1.0 by default)
    ior: f32,                  // dielectric index of refraction (1.5 -> F0 = 0.04)
    ao: f32,
    emissive: vec3<f32>,
    alpha: f32,
    alpha_cutoff: f32,

    // ClearCoat (ShadingModel 2)
    coat_weight: f32,
    coat_roughness: f32,
    coat_normal_ws: vec3<f32>,
    use_coat_normal: bool,

    // Cloth / Sheen / Silk (ShadingModel 3)
    sheen: f32,
    sheen_color: vec3<f32>,
    sheen_roughness: f32,

    // Anisotropic (ShadingModel 4)
    anisotropy: f32,
    anisotropy_dir: vec3<f32>, // world-space tangent fiber axis

    // Foliage / Thin Translucency (ShadingModel 5)
    translucency: f32,

    // Subsurface Scattering (ShadingModel 7)
    subsurface_color: vec3<f32>,
    subsurface_radius: f32,
    subsurface_weight: f32,

    // Forward Optics / Thin-Film Iridescence / Retroreflection
    transmission: f32,
    thickness: f32,
    attenuation_distance: f32,
    attenuation_color: vec3<f32>,
    lens_radius: f32,
    dispersion: f32,
    iridescence: f32,
    iridescence_ior: f32,
    iridescence_thickness: f32, // nanometres
    retroreflection: f32,

    // Optional per-pixel shading model override (`SHADING_MODEL_AUTO` uses `@shader(shading_model(...))`)
    shading_model: u32,
    double_sided: bool,
};

// Context passed to `eval_custom_lighting` for `shading_model(custom_forward)` shaders.
public struct LightingContext {
    view_dir: vec3<f32>,
    sun_dir: vec3<f32>,
    sun_color: vec3<f32>,
    ambient_color: vec3<f32>,
    exposure: f32,
    time: f32,
};

fn safe_unit3(v: vec3<f32>) -> vec3<f32> {
    let len2 = dot(v, v);
    return select(vec3<f32>(0.0, 1.0, 0.0), v * inverseSqrt(len2), len2 > 1e-16);
}

public fn default_vertex_output() -> VertexOutput {
    return VertexOutput(vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0), 0u);
}

public fn default_surface(in_f: FragmentIn) -> SurfaceData {
    let n = safe_unit3(in_f.world_normal);
    let t = safe_unit3(in_f.world_tangent.xyz - n * dot(n, in_f.world_tangent.xyz));
    return SurfaceData(
        vec3<f32>(1.0),          // base_color
        n,                       // normal_ws
        0.0,                     // metallic
        0.5,                     // roughness
        0.5,                     // specular
        vec3<f32>(1.0),          // specular_color
        1.0,                     // specular_f90
        1.5,                     // ior
        1.0,                     // ao
        vec3<f32>(0.0),          // emissive
        1.0,                     // alpha
        0.5,                     // alpha_cutoff
        0.0,                     // coat_weight
        0.1,                     // coat_roughness
        n,                       // coat_normal_ws
        false,                   // use_coat_normal
        0.0,                     // sheen
        vec3<f32>(0.0),          // sheen_color
        0.5,                     // sheen_roughness
        0.0,                     // anisotropy
        t,                       // anisotropy_dir
        0.0,                     // translucency
        vec3<f32>(0.8, 0.25, 0.15), // subsurface_color
        0.5,                     // subsurface_radius
        0.0,                     // subsurface_weight
        0.0,                     // transmission
        0.01,                    // thickness
        1.0,                     // attenuation_distance
        vec3<f32>(1.0),          // attenuation_color
        0.0,                     // lens_radius
        0.0,                     // dispersion
        0.0,                     // iridescence
        1.3,                     // iridescence_ior
        350.0,                   // iridescence_thickness
        0.0,                     // retroreflection
        SHADING_MODEL_AUTO,      // shading_model
        false,                   // double_sided
    );
}

public fn make_vertex_in(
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
) -> VertexIn {
    return VertexIn(
        local_pos, world_pos, world_normal, world_tangent,
        uv0, uv1, color, extra,
        object_index, material_index, custom_data, time, prev_time,
    );
}

public fn make_fragment_in(
    world_pos: vec3<f32>,
    world_normal: vec3<f32>,
    world_tangent: vec4<f32>,
    uv0: vec2<f32>,
    uv1: vec2<f32>,
    color: vec4<f32>,
    clip_pos: vec4<f32>,
    front_facing: bool,
    eye: vec3<f32>,
    object_index: u32,
    material_index: u32,
    custom_data: array<vec4<f32>, 2>,
    time: f32,
    prev_time: f32,
) -> FragmentIn {
    return FragmentIn(
        world_pos, world_normal, world_tangent,
        uv0, uv1, color, clip_pos, front_facing,
        safe_unit3(eye - world_pos),
        object_index, material_index, custom_data, time, prev_time,
    );
}

// Helper: unpack tangent-space normal map (supports both RGB and 2-channel BC5 normal maps).
public fn eval_normal_map(
    in_f: FragmentIn,
    normal_sample: vec3<f32>,
    normal_scale: f32,
    double_sided: bool,
) -> vec3<f32> {
    let raw_n = safe_unit3(in_f.world_normal);
    let geom_n = select(raw_n, -raw_n, double_sided && !in_f.front_facing);
    let t = safe_unit3(in_f.world_tangent.xyz - geom_n * dot(geom_n, in_f.world_tangent.xyz));
    let b = cross(geom_n, t) * in_f.world_tangent.w;
    let tangent_xy = normal_sample.xy * 2.0 - vec2<f32>(1.0);
    let tangent_z = select(
        normal_sample.z * 2.0 - 1.0,
        sqrt(max(0.0, 1.0 - dot(tangent_xy, tangent_xy))),
        normal_sample.z == 0.0,
    );
    return safe_unit3(
        t * (tangent_xy.x * normal_scale)
            + b * (tangent_xy.y * normal_scale)
            + geom_n * tangent_z,
    );
}

// Helper: surface-gradient detail normal blending onto a base normal.
public fn apply_detail_normal(
    in_f: FragmentIn,
    base_normal: vec3<f32>,
    grain: vec3<f32>,
    detail_slope: f32,
    double_sided: bool,
) -> vec3<f32> {
    let raw_n = safe_unit3(in_f.world_normal);
    let geom_n = select(raw_n, -raw_n, double_sided && !in_f.front_facing);
    let t = safe_unit3(in_f.world_tangent.xyz - geom_n * dot(geom_n, in_f.world_tangent.xyz));
    let b = cross(geom_n, t) * in_f.world_tangent.w;
    let slope = (t * grain.x + b * grain.y) * detail_slope;
    return safe_unit3(base_normal + slope - base_normal * dot(base_normal, slope));
}

public fn apply_uv_transform(uv: vec2<f32>, uv_transform: vec4<f32>) -> vec2<f32> {
    return uv * uv_transform.xy + uv_transform.zw;
}

public fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(c / 12.92, pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c > vec3<f32>(0.04045));
}
