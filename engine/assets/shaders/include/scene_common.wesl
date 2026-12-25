// Shared Falx 2.0 scene shader structs, static shared samplers, and helpers (`falx::scene_common`).
// Standard frequency-split BindGroup ABI for all scene geometry shaders:
//   @group(0): Pass / View (bindings 0..11 view/lighting + 12 user_globals + 13..16 static samplers)
//   @group(1): Material (auto-generated per-shader @binding(0) materials SSBO + reflected textures/samplers)
//   @group(2): Object (@binding(0) objects SSBO + optional lightmap / planar_color)
//   @group(3): Reserved for future Batch / Meshlet / User Extension bindings.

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

// Layer 1 Global / Per-View shader parameters (`@group(0) @binding(12)`).
public struct UserGlobals {
    // x = elapsed seconds, y = previous frame elapsed seconds, z = delta time, w = frame index
    time: vec4<f32>,
    // xyz = wind vector (dir * speed), w = turbulence
    wind: vec4<f32>,
    // User-authored global / per-view custom vec4 parameters
    custom: array<vec4<f32>, 8>,
};

// Unified per-object storage entry (`@group(2) @binding(0)`).
// Byte size: 304 bytes (272 B base + 32 B Layer 4 per-entity custom_data).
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
    custom_data: array<vec4<f32>, 2>, // Layer 4 per-entity dynamic floats (8 floats = 32 B)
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

// Global / Per-View user parameters and 4 engine-shared static samplers (zero per-material sampler bloat).
@group(0) @binding(12) public var<uniform> user_globals: UserGlobals;
@group(0) @binding(13) public var sampler_linear_repeat: sampler;
@group(0) @binding(14) public var sampler_linear_clamp: sampler;
@group(0) @binding(15) public var sampler_nearest_clamp: sampler;
@group(0) @binding(16) public var sampler_aniso_repeat: sampler;

// Shared by clipped depth prepass and forward captures that cannot reuse depth.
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
