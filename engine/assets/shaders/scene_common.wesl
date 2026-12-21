// Shared Falx scene shader structs and helper functions (`falx::scene_common`).
// Standard frequency-split BindGroup ABI for all scene geometry shaders:
//   @group(0): Pass / View (bound once per RenderPass or shadow tile)
//   @group(1): Material (cached cross-frame per material asset version)
//   @group(2): Object (@binding(0) dynamic-offset Object uniform + optional lightmap / planar_color)
//   @group(3): Reserved for future Batch / Meshlet / User Extension bindings.
import package::pbr_lighting::{map_coord, sample_map, sample_map_grad};

public struct PunctualLight {
    // xyz = world position, w = kind (1.0 = point, 2.0 = spot, 3.0 = rectangle)
    pos_kind: vec4<f32>,
    // xyz = world spot direction, w = range
    dir_range: vec4<f32>,
    // rgb = color * intensity, w = 1 + first shadow tile, zero when disabled
    color_intensity: vec4<f32>,
    // x = cos(inner), y = cos(outer), z = source radius in metres, w = baked diffuse fraction
    cone_params: vec4<f32>,
};

public struct View {
    view_projection: mat4x4<f32>,
    shadow_view_projection: mat4x4<f32>,
    eye: vec4<f32>, // xyz = position, w = sample phase, fixed when TAA is off
    light_direction: vec4<f32>,
    light_color: vec4<f32>,
    // x = punctual_count, y = shadow_enabled (0/1), z = shadow_bias, w = shadow_texel_size
    shadow_params: vec4<f32>,
    // xyz = ambient color * intensity, w = ibl_intensity
    ibl_ambient: vec4<f32>,
    // x = prefilter_max_mip, y = exposure, z = has_ibl (0/1), w = elapsed seconds
    env_params: vec4<f32>,
    lights: array<PunctualLight, 32>,
    probe_position: vec4<f32>,
    probe_min: vec4<f32>,
    probe_max: vec4<f32>,
    areas: array<vec4<f32>, 32>, // rect: half-axes, cube: tile size, near, scale, bias
    reflection: vec4<f32>, // near, far, ray length, valid SSR strength
    planar_plane: vec4<f32>, // capture pass clip plane (or zero in primary view)
    planar_transform: vec4<f32>, // x < 0: capture (view sign, lens power, is lens), 0: primary
};

// Unified per-object uniform packed into a contiguous per-frame ObjectUniformSlab
// and indexed via dynamic uniform buffer offset at @group(2) @binding(0).
// Byte size: 272 bytes (16-byte aligned; slab stride aligned to device minUniformBufferOffsetAlignment).
public struct Object {
    model: mat4x4<f32>,
    normal_to_world: mat4x4<f32>,
    lightmap_uv: vec4<f32>,
    lighting: vec4<f32>, // HDR scale, receive_shadow, excluded lights (low/high 16 bits)
    previous_model: mat4x4<f32>,
    // x = valid previous transform, y = standard vertex path, z = reserved, w = planar texture index
    flags: vec4<f32>,
    planar_receiver_plane: vec4<f32>, // mirror plane or lens (center.xyz, focal_length)
    planar_receiver_transform: vec4<f32>, // x > 0 when planar receiver active (scale.xy, shift.zw)
};

public struct Material {
    base_color: vec4<f32>,
    emissive_factor: vec4<f32>,
    metallic: f32,
    roughness: f32,
    normal_scale: f32,
    occlusion_strength: f32,
    alpha_cutoff: f32,
    // bit 0 = base_color, bit 1 = normal, bit 2 = mr, bit 3 = occlusion, bit 4 = emissive
    // bit 5 = blend, bit 6 = additive, bit 7 = double_sided, bit 8 = alpha_mask
    // bit 9 = occlusion shares the metallic-roughness image (packed ORM)
    texture_flags: u32,
    sheen: f32,
    translucency: f32,
    uv_transform: vec4<f32>,
    // coat roughness, emission grid columns and rows, frames per second
    layers: vec4<f32>,
    detail: vec4<f32>, // tiling, base contrast, slope, roughness modulation
    optics: vec4<f32>, // transmission, IOR, thickness (m), attenuation distance (m)
    lens: vec4<f32>, // symmetric curvature radius (m), blue-red IOR difference
    pbr_data: array<vec4<f32>, 6>,
    map_uv: array<vec4<f32>, 36>,
};

// Prefix-compatible slice of Material bound at @group(1) @binding(0) in cutout depth/shadow/velocity passes.
public struct SurfaceCutout {
    base_color: vec4<f32>,
    emissive: vec4<f32>,
    pbr: vec4<f32>,
    cutoff: f32,
    flags: u32,
    pad: vec2<f32>,
    uv_transform: vec4<f32>,
    layers: array<vec4<f32>, 4>,
    pbr_data: array<vec4<f32>, 6>,
    base_rows: array<vec4<f32>, 2>,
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

// Shared by the clipped depth prepass and forward captures that cannot reuse depth.
public fn outside_planar_clip(plane: vec4<f32>, world: vec3<f32>) -> bool {
    return dot(plane, vec4<f32>(world, 1.0)) < 0.0004;
}

public fn transform_world_position(obj: Object, position: vec3<f32>) -> vec4<f32> {
    return obj.model * vec4<f32>(position, 1.0);
}

public fn transform_world_normal(obj: Object, normal: vec3<f32>) -> vec3<f32> {
    return (obj.normal_to_world * vec4<f32>(normal, 0.0)).xyz;
}

public fn transform_world_tangent(obj: Object, tangent: vec4<f32>) -> vec4<f32> {
    let world_t = (obj.model * vec4<f32>(tangent.xyz, 0.0)).xyz;
    let parity = dot(cross(obj.model[0].xyz, obj.model[1].xyz), obj.model[2].xyz);
    return vec4<f32>(world_t, select(-tangent.w, tangent.w, parity >= 0.0));
}

public fn lightmap_uv_coord(obj: Object, uv1: vec2<f32>) -> vec2<f32> {
    return clamp(uv1, vec2<f32>(0.0), vec2<f32>(1.0)) * obj.lightmap_uv.xy + obj.lightmap_uv.zw;
}

public fn surface_cutout_uv(
    surface: SurfaceCutout,
    uv: vec2<f32>,
    uv1: vec2<f32>,
    extra: vec4<f32>,
) -> vec2<f32> {
    return map_coord(surface.base_rows[0], surface.base_rows[1], uv, uv1, extra)
        * surface.uv_transform.xy + surface.uv_transform.zw;
}

public fn surface_alpha_below_cutoff(
    surface: SurfaceCutout,
    albedo: texture_2d<f32>,
    linear_sampler: sampler,
    uv: vec2<f32>,
    vertex_alpha: f32,
) -> bool {
    let alpha = sample_map(albedo, linear_sampler, uv, surface.base_rows[1].w).a
        * surface.base_color.a * vertex_alpha;
    return alpha < surface.cutoff;
}

public fn material_cutout_uv(
    row0: vec4<f32>,
    row1: vec4<f32>,
    uv_transform: vec4<f32>,
    uv: vec2<f32>,
    uv1: vec2<f32>,
    extra: vec4<f32>,
) -> vec2<f32> {
    return map_coord(row0, row1, uv, uv1, extra) * uv_transform.xy + uv_transform.zw;
}

public fn material_alpha_below_cutoff_grad(
    base_alpha: f32,
    alpha_cutoff: f32,
    map_code: f32,
    albedo: texture_2d<f32>,
    linear_sampler: sampler,
    uv: vec2<f32>,
    ddx: vec2<f32>,
    ddy: vec2<f32>,
    vertex_alpha: f32,
) -> bool {
    let alpha = sample_map_grad(albedo, linear_sampler, uv, ddx, ddy, map_code).a
        * base_alpha * vertex_alpha;
    return alpha < alpha_cutoff;
}

public fn sample_sun_shadow_pcf(
    view: View,
    shadow_map: texture_depth_2d,
    shadow_sampler: sampler_comparison,
    world_pos: vec3<f32>,
    n_dot_l: f32,
) -> f32 {
    if (view.shadow_params.y < 0.5) {
        return 1.0;
    }
    let sc = view.shadow_view_projection * vec4<f32>(world_pos, 1.0);
    let inv_w = 1.0 / max(abs(sc.w), 0.0001);
    let ndc = sc.xyz * inv_w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let depth = ndc.z;
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || depth <= 0.0 || depth >= 1.0) {
        return 1.0;
    }
    let bias = view.shadow_params.z * (1.0 + 1.5 * (1.0 - max(n_dot_l, 0.0)));
    let cmp_depth = max(depth - bias, 0.0);
    let dims = vec2<f32>(textureDimensions(shadow_map));
    let texel = view.shadow_params.w;
    var vis = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let sample_uv = uv + vec2<f32>(f32(x), f32(y)) * texel;
            let clamped = clamp(sample_uv * dims.x, vec2<f32>(0.5), vec2<f32>(dims.x - 0.5)) / dims;
            vis += textureSampleCompareLevel(shadow_map, shadow_sampler, clamped, cmp_depth);
        }
    }
    return vis / 9.0;
}
