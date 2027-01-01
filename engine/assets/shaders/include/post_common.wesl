// Shared screen-space post-processing helpers (Falx Shader 2.0).

public const PI: f32 = 3.14159265359;
public const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

public struct Screen {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

public fn fullscreen_vertex(vertex: u32) -> Screen {
    let uv = vec2<f32>(f32((vertex << 1u) & 2u), f32(vertex & 2u));
    return Screen(vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0), uv);
}

public fn in_screen(uv: vec2<f32>) -> bool {
    return all(uv >= vec2<f32>(0.0)) && all(uv < vec2<f32>(1.0));
}

public fn pixel_coord(uv: vec2<f32>, size: vec2<f32>) -> vec2<i32> {
    return vec2<i32>(clamp(uv * size, vec2<f32>(0.0), size - 1.0));
}

public fn depth_at(depth_tex: texture_depth_2d, p: vec2<i32>, size: vec2<f32>) -> f32 {
    return textureLoad(depth_tex, clamp(p, vec2<i32>(0), vec2<i32>(size) - 1), 0);
}

public fn view_depth(d: f32, inv_vp: mat4x4<f32>, near_far: vec2<f32>) -> f32 {
    if (inv_vp[2].w == 0.0) {
        return mix(near_far.x, near_far.y, d);
    }
    return near_far.x * near_far.y / mix(near_far.y, near_far.x, d);
}

public fn unproject(uv: vec2<f32>, d: f32, inv_vp: mat4x4<f32>) -> vec3<f32> {
    let ndc = (uv - 0.5) * vec2<f32>(2.0, -2.0);
    let world = inv_vp * vec4<f32>(ndc, d, 1.0);
    return world.xyz / max(world.w, 1e-8);
}

public fn safe_unit(x: vec3<f32>) -> vec3<f32> {
    return x * inverseSqrt(max(dot(x, x), 1e-18));
}

public fn noise(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

fn oct_sign(v: vec2<f32>) -> vec2<f32> {
    return select(vec2<f32>(-1.0), vec2<f32>(1.0), v >= vec2<f32>(0.0));
}

public fn oct_encode(n: vec3<f32>) -> vec2<f32> {
    let sum = abs(n.x) + abs(n.y) + abs(n.z);
    if (sum <= 1e-8) {
        return vec2<f32>(0.0);
    }
    var p = n.xy / sum;
    if (n.z < 0.0) {
        p = (1.0 - abs(p.yx)) * oct_sign(p);
    }
    return clamp(p, vec2<f32>(-1.0), vec2<f32>(1.0));
}

public fn oct_decode(e: vec2<f32>) -> vec3<f32> {
    var n = vec3<f32>(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if (n.z < 0.0) {
        let folded = (1.0 - abs(n.yx)) * oct_sign(n.xy);
        n.x = folded.x;
        n.y = folded.y;
    }
    return safe_unit(n);
}

public fn linear_to_srgb(linear: vec3<f32>) -> vec3<f32> {
    return select(
        linear * 12.92,
        1.055 * pow(linear, vec3<f32>(1.0 / 2.4)) - 0.055,
        linear > vec3<f32>(0.0031308),
    );
}

public fn log_luma(rgb: vec3<f32>) -> f32 {
    return clamp(log2(max(dot(rgb, LUMA), 0.000001) / 0.18), -16.0, 16.0);
}

public fn extract_light(rgb: vec3<f32>, threshold: f32, knee: f32) -> vec3<f32> {
    if (threshold < 0.0) {
        return rgb;
    }
    let peak = max(max(rgb.r, rgb.g), rgb.b);
    let width = threshold * knee;
    let t = clamp(peak - threshold + width, 0.0, 2.0 * width);
    let soft = (t * t) / max(4.0 * width, 1e-6);
    return rgb * (max(peak - threshold, soft) / max(peak, 1e-6));
}

public fn motion_at(
    uv: vec2<f32>,
    d: f32,
    velocity: texture_2d<f32>,
    inv_vp: mat4x4<f32>,
    prev_vp: mat4x4<f32>,
    eye: vec3<f32>,
    size_nf: vec4<f32>,
    jitter: vec4<f32>,
) -> vec4<f32> {
    if (d < 1.0) {
        return textureLoad(velocity, pixel_coord(uv, size_nf.xy), 0);
    }
    let direction = unproject(uv, 0.5, inv_vp) - eye;
    let old_clip = prev_vp * vec4<f32>(direction, 0.0);
    let old_uv = old_clip.xy / max(old_clip.w, 1e-7) * vec2<f32>(0.5, -0.5) + 0.5;
    let delta = uv - old_uv + jitter.zw - jitter.xy;
    return vec4<f32>(delta, size_nf.w, select(0.0, 1.0, old_clip.w > 0.0));
}

public fn inside_length(
    ray: vec3<f32>,
    distance: f32,
    eye: vec3<f32>,
    room_min: vec4<f32>,
    room_max: vec4<f32>,
    exterior_density: f32,
) -> f32 {
    if (room_min.w < 0.5 || exterior_density <= 0.0) {
        return distance;
    }
    if (any(eye < room_min.xyz) || any(eye > room_max.xyz)) {
        return 0.0;
    }
    let wall = select(room_min.xyz, room_max.xyz, ray > vec3<f32>(0.0));
    let t = abs(wall - eye) / max(abs(ray), vec3<f32>(1e-7));
    return min(distance, min(t.x, min(t.y, t.z)));
}

// Per-dispatch uniform payload for programmable `domain(post_process)` (`eval_post`) shaders.
// Exact byte size: 112 bytes (std140 aligned; validated against `PostDispatchGpu`).
public struct PostDispatch {
    inv_vp: mat4x4<f32>,
    // xy = target size in pixels, zw = 1.0 / target size
    size_inv_size: vec4<f32>,
    // x = camera near, y = camera far, z = elapsed time, w = effective blend weight [0..1]
    near_far_time_weight: vec4<f32>,
    // x = material_qword_offset in MaterialHeap, y = has_depth, z = has_velocity, w = has_gbuffer
    material_flags: vec4<u32>,
};

// Fragment input contract handed to user `fn eval_post(in_p: PostIn, mat: MaterialParams) -> vec4<f32>`.
public struct PostIn {
    uv: vec2<f32>,
    pixel: vec2<u32>,
    size: vec2<f32>,
    inv_size: vec2<f32>,
    scene_color: vec4<f32>,
    depth: f32,
    linear_depth: f32,
    world_pos: vec3<f32>,
    velocity: vec2<f32>,
    time: f32,
    weight: f32,
};

public fn make_post_in(
    uv: vec2<f32>,
    pixel: vec2<u32>,
    size: vec2<f32>,
    inv_size: vec2<f32>,
    scene_color: vec4<f32>,
    depth: f32,
    linear_depth: f32,
    world_pos: vec3<f32>,
    velocity: vec2<f32>,
    time: f32,
    weight: f32,
) -> PostIn {
    return PostIn(
        uv,
        pixel,
        size,
        inv_size,
        scene_color,
        depth,
        linear_depth,
        world_pos,
        velocity,
        time,
        weight,
    );
}

