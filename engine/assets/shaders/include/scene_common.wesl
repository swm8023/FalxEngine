// Shared Falx 2.0 scene shader structs, static shared samplers, and helpers (`falx::scene_common`).
// Standard frequency-split BindGroup ABI for all scene geometry shaders:
//   @group(0): Pass / View (bindings 0..11 view/lighting + 12 user_globals + 13..16 static samplers)
//   @group(1): Material (auto-generated @binding(0) global material_heap SSBO + reflected textures/samplers)
//   @group(2): Object (@binding(0) 192 B objects SSBO + optional lightmap / planar_color)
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

public struct PlanarReceiver {
    plane: vec4<f32>,
    transform: vec4<f32>,
};

public struct BakedLightOccluder {
    // World to normalized local box. Each axis spans [-1, 1].
    local_x: vec4<f32>,
    local_y: vec4<f32>,
    local_z: vec4<f32>,
    feather_min: vec4<f32>, // xyz = inward width at negative faces, w = weighted lightmap strength
    feather_max: vec4<f32>, // xyz = inward width at positive faces, w = weighted volume strength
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
    probe_min: vec4<f32>, // w: local reflection atlas offset in vec4s (zero when absent)
    probe_max: vec4<f32>, // w: blend from primary to alternate baked lighting
    areas: array<vec4<f32>, 32>, // rect: half-axes, cube: tile size, near, scale, bias
    reflection: vec4<f32>, // near, far, ray length, valid SSR strength
    planar_plane: vec4<f32>, // capture pass clip plane (or zero in primary view)
    planar_transform: vec4<f32>, // x < 0: capture (view sign, lens power, is lens), 0: primary
    // Per-view planar mirror / refractive lens receiver side table (8 x 32 B).
    planar_receivers: array<PlanarReceiver, 8>,
    // Offset 3136: count, channel mask (bit 0 lightmaps, bit 1 volume), reserved, reserved.
    baked_occlusion: vec4<u32>,
    baked_occluders: array<BakedLightOccluder, 4>, // total View = 3472 B
};

@group(0) @binding(0) public var<uniform> view: View;

// A separate uniform keeps the original View and Atmosphere layouts. Mirrors
// and lenses use the primary eye/axis, not the reflected camera's depth.
public struct SunCascades {
    eye_count: vec4<f32>,
    direction: vec4<f32>,
    ends: vec4<f32>,
    fade_from: vec4<f32>,
    matrices: array<mat4x4<f32>, 4>,
    rects: array<vec4<f32>, 4>,  // xy origin in pixels, pitch, reciprocal pitch
    metric: array<vec4<f32>, 4>, // width, depth span, bias scale, normal offset scale
};

@group(0) @binding(23) public var<uniform> sun_cascades: SunCascades;

public struct SunChoice {
    level: u32,
    fade: f32,
};

// The sentinel level 4 is fully lit. Each following level covers the whole
// fade interval in the preceding one, including for orthographic views.
public fn sun_choice(world: vec3<f32>) -> SunChoice {
    if (sun_cascades.eye_count.w <= 1.0) { return SunChoice(0u, 0.0); }
    let d = dot(world - sun_cascades.eye_count.xyz, sun_cascades.direction.xyz);
    for (var i = 0u; i < u32(sun_cascades.eye_count.w); i++) {
        let end = sun_cascades.ends[i];
        if (d < end) {
            let start = sun_cascades.fade_from[i];
            if (d > start) { return SunChoice(i, smoothstep(start, end, d)); }
            return SunChoice(i, 0.0);
        }
    }
    return SunChoice(4u, 0.0);
}

public struct SunPage {
    vp: mat4x4<f32>,
    rect: vec4<f32>,
    metric: vec4<f32>,
};

public fn sun_page(v: View, pitch: f32, i: u32) -> SunPage {
    if (sun_cascades.eye_count.w <= 1.0) {
        return SunPage(v.shadow_view_projection, vec4<f32>(0.0, 0.0, pitch, v.shadow_params.w),
            vec4<f32>(24.0, 59.5, 1.0, 4.0));
    }
    return SunPage(sun_cascades.matrices[i], sun_cascades.rects[i], sun_cascades.metric[i]);
}

public fn sun_uv(uv: vec2<f32>, rect: vec4<f32>, dims: vec2<f32>) -> vec2<f32> {
    // Clamp the comparison sampler's entire bilinear footprint to this page.
    let p = clamp(uv * rect.z, vec2<f32>(0.5), vec2<f32>(rect.z - 0.5));
    return (rect.xy + p) / dims;
}

public fn sun_depth_bias(bias: f32, page: SunPage) -> f32 {
    // Unbounded displacement can force a very long orthographic depth range.
    // Retain at least two D32 comparison ULPs if bias is enabled.
    let scaled = bias * page.metric.z;
    return select(scaled, max(scaled, 2.3841858e-7), sun_cascades.eye_count.w > 1.0 && bias > 0.0);
}

fn baked_face_weight(inside: vec3<f32>, width: vec3<f32>) -> vec3<f32> {
    // Zero-width faces include their boundary. Keep smoothstep edges distinct.
    let soft = smoothstep(vec3<f32>(0.0), max(width, vec3<f32>(1e-6)), inside);
    return select(vec3<f32>(1.0), soft, width > vec3<f32>(0.0));
}

public fn baked_visibility(world: vec3<f32>, channel: u32) -> f32 {
    if ((view.baked_occlusion.y & channel) == 0u) {
        return 1.0;
    }
    let p = vec4<f32>(world, 1.0);
    var remaining = 1.0;
    for (var i = 0u; i < min(view.baked_occlusion.x, 4u); i += 1u) {
        let region = view.baked_occluders[i];
        let local = vec3<f32>(dot(region.local_x, p), dot(region.local_y, p), dot(region.local_z, p));
        if (all(abs(local) <= vec3<f32>(1.0))) {
            let mask = baked_face_weight(1.0 + local, region.feather_min.xyz)
                     * baked_face_weight(1.0 - local, region.feather_max.xyz);
            let strength = select(region.feather_min.w, region.feather_max.w, channel == 2u);
            remaining *= 1.0 - strength * mask.x * mask.y * mask.z;
        }
    }
    return remaining;
}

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
// Exact byte size: 192 bytes (3 x 64 B cache lines):
//   0..48:    model_rows      (row-major 3x4 affine transform)
//   48..96:   normal_meta     ([0..2].xyz = 3 columns of normal_to_world;
//                              [0].w = baked_scale,
//                              [1].w = bitcast<f32>(flags_bits: u32),
//                              [2].w = bitcast<f32>(excluded_lights: u32))
//   96..144:  prev_model_rows (row-major 3x4 previous-frame affine transform)
//   144..160: lightmap_uv
//   160..192: custom_data     (Layer 4 per-entity dynamic floats, 32 B)
//
// `flags_bits` bitfield:
//   bit 0     = prev_transform_valid
//   bit 1     = standard_vertex_path
//   bit 2     = receive_shadow
//   bit 3     = fully covered transmission (OPAQUE or surviving MASK)
//   bit 4     = blend transmission over the attachment without a snapshot
//   bit 5     = retain earlier transparent draws over the opaque snapshot
//   bit 6     = two side-by-side lightmap states with a shared UV transform and scale
//   bits 15:8 = planar_receiver_index (0 = none, 1..=8 = view.planar_receivers[idx - 1])
public struct Object {
    model_rows: array<vec4<f32>, 3>,
    normal_meta: array<vec4<f32>, 3>,
    prev_model_rows: array<vec4<f32>, 3>,
    lightmap_uv: vec4<f32>,
    custom_data: array<vec4<f32>, 2>,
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
    let p = vec4<f32>(position, 1.0);
    return vec4<f32>(
        dot(obj.model_rows[0], p),
        dot(obj.model_rows[1], p),
        dot(obj.model_rows[2], p),
        1.0,
    );
}

public fn transform_prev_world_position(obj: Object, position: vec3<f32>) -> vec4<f32> {
    let p = vec4<f32>(position, 1.0);
    return vec4<f32>(
        dot(obj.prev_model_rows[0], p),
        dot(obj.prev_model_rows[1], p),
        dot(obj.prev_model_rows[2], p),
        1.0,
    );
}

public fn transform_world_normal(obj: Object, normal: vec3<f32>) -> vec3<f32> {
    return obj.normal_meta[0].xyz * normal.x
        + obj.normal_meta[1].xyz * normal.y
        + obj.normal_meta[2].xyz * normal.z;
}

public fn transform_world_tangent(obj: Object, tangent: vec4<f32>) -> vec4<f32> {
    let world_t = vec3<f32>(
        dot(obj.model_rows[0].xyz, tangent.xyz),
        dot(obj.model_rows[1].xyz, tangent.xyz),
        dot(obj.model_rows[2].xyz, tangent.xyz),
    );
    let parity = dot(cross(obj.model_rows[0].xyz, obj.model_rows[1].xyz), obj.model_rows[2].xyz);
    return vec4<f32>(world_t, select(-tangent.w, tangent.w, parity >= 0.0));
}

public fn object_baked_scale(obj: Object) -> f32 {
    return obj.normal_meta[0].w;
}

public fn object_flags_bits(obj: Object) -> u32 {
    return bitcast<u32>(obj.normal_meta[1].w);
}

public fn object_excluded_lights(obj: Object) -> u32 {
    return bitcast<u32>(obj.normal_meta[2].w);
}

public fn object_has_prev_transform(obj: Object) -> bool {
    return (object_flags_bits(obj) & 1u) != 0u;
}

public fn object_receive_shadow(obj: Object) -> bool {
    return (object_flags_bits(obj) & 4u) != 0u;
}

public fn object_planar_index_plus_1(obj: Object) -> u32 {
    return (object_flags_bits(obj) >> 8u) & 0xffu;
}

public fn object_planar_receiver(view: View, obj: Object) -> PlanarReceiver {
    let idx = object_planar_index_plus_1(obj);
    if (idx == 0u || idx > 8u) {
        return PlanarReceiver(vec4<f32>(0.0), vec4<f32>(0.0));
    }
    return view.planar_receivers[idx - 1u];
}

public fn lightmap_uv_coord(obj: Object, uv1: vec2<f32>) -> vec2<f32> {
    return clamp(uv1, vec2<f32>(0.0), vec2<f32>(1.0)) * obj.lightmap_uv.xy + obj.lightmap_uv.zw;
}

fn sun_pcf_level(
    shadow_map: texture_depth_2d,
    shadow_sampler: sampler_comparison,
    world: vec3<f32>,
    bias: f32,
    page: SunPage,
    standard: bool,
) -> f32 {
    let sc = page.vp * vec4<f32>(world, 1.0);
    let ndc = sc.xyz * (1.0 / max(abs(sc.w), 0.0001));
    var uv = ndc.xy * vec2<f32>(0.5, -0.5) + 0.5;
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))
        || ndc.z < 0.0 || ndc.z > 1.0 || (!standard && (ndc.z <= 0.0 || ndc.z >= 1.0))) {
        return 1.0;
    }
    if (standard && sun_cascades.eye_count.w <= 1.0) {
        uv = clamp(uv, vec2<f32>(0.001), vec2<f32>(0.999));
    }
    let z = max(ndc.z - sun_depth_bias(bias, page), 0.0);
    let dims = vec2<f32>(textureDimensions(shadow_map));
    var vis = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = uv + vec2<f32>(f32(x), f32(y)) * page.rect.w;
            vis += textureSampleCompareLevel(shadow_map, shadow_sampler, sun_uv(q, page.rect, dims), z);
        }
    }
    return vis / 9.0;
}

public fn sun_pcf(
    v: View,
    shadow_map: texture_depth_2d,
    shadow_sampler: sampler_comparison,
    world: vec3<f32>,
    bias: f32,
    standard: bool,
) -> f32 {
    let pick = sun_choice(world);
    if (pick.level == 4u) { return 1.0; }
    let pitch = f32(textureDimensions(shadow_map).x);
    let a = sun_pcf_level(shadow_map, shadow_sampler, world, bias, sun_page(v, pitch, pick.level), standard);
    if (pick.fade <= 0.0) { return a; }
    var b = 1.0;
    let next = pick.level + 1u;
    if (next < u32(sun_cascades.eye_count.w)) {
        b = sun_pcf_level(shadow_map, shadow_sampler, world, bias, sun_page(v, pitch, next), standard);
    }
    return mix(a, b, pick.fade);
}

public fn sample_sun_shadow_pcf(
    view: View,
    shadow_map: texture_depth_2d,
    shadow_sampler: sampler_comparison,
    world_pos: vec3<f32>,
    n_dot_l: f32,
) -> f32 {
    if (view.shadow_params.y < 0.5) { return 1.0; }
    let bias = view.shadow_params.z * (1.0 + 1.5 * (1.0 - max(n_dot_l, 0.0)));
    return sun_pcf(view, shadow_map, shadow_sampler, world_pos, bias, false);
}
