import falx::post_common::{
    Screen, fullscreen_vertex, in_screen, pixel_coord, depth_at, view_depth, motion_at,
};

@shader(domain(post_process), hidden)
struct MotionBlurParams {
    inv_vp: mat4x4<f32>,
    prev_vp: mat4x4<f32>,
    eye: vec4<f32>,    // world position, 0
    size: vec4<f32>,   // width, height, near, far
    jitter: vec4<f32>, // current and previous jitter in UV space
    motion: vec4<f32>, // shutter, max_trail_percent, dt, 0
};

@group(0) @binding(0) var<uniform> params: MotionBlurParams;
@group(0) @binding(1) var post_sampler: sampler;
@group(0) @binding(2) var src: texture_2d<f32>;
@group(0) @binding(3) var depth_tex: texture_depth_2d;
@group(0) @binding(4) var velocity: texture_2d<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

fn sample_src(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(src, post_sampler, uv, 0.0).rgb;
}

@pass(role(post_motion), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_motion(input: Screen) -> @location(0) vec4<f32> {
    let uv = input.uv;
    let d = depth_at(depth_tex, pixel_coord(uv, params.size.xy), params.size.xy);
    let mv = motion_at(uv, d, velocity, params.inv_vp, params.prev_vp, params.eye.xyz, params.size, params.jitter);
    let z = view_depth(d, params.inv_vp, params.size.zw);
    let center = sample_src(uv);
    let dt = params.motion.z;
    let delta = mv.xy * params.size.xy * params.motion.x / max(60.0 * dt, 0.01);
    let span = min(length(delta), params.size.x * params.motion.y * 0.01);
    if (mv.w < 0.5 || span < 0.5 || dt <= 0.0) {
        return vec4<f32>(center, 1.0);
    }
    let direction = delta / max(length(delta), 1e-5) / params.size.xy;
    let steps = clamp(i32(ceil(span * 0.5)), 1, 10);
    var sum = vec4<f32>(center, 1.0);
    for (var i = 1; i <= steps; i++) {
        let r = f32(i) / f32(steps);
        for (var side = -1; side <= 1; side += 2) {
            let q = uv + direction * (0.5 * span * r * f32(side));
            if (in_screen(q)) {
                let qz = view_depth(depth_at(depth_tex, pixel_coord(q, params.size.xy), params.size.xy), params.inv_vp, params.size.zw);
                let distance = abs(qz - z) / max(0.05, z);
                let w = (1.0 - smoothstep(0.01, 0.12, distance)) * (1.0 - 0.5 * r);
                sum += vec4<f32>(sample_src(q), 1.0) * w;
            }
        }
    }
    return vec4<f32>(sum.rgb / sum.w, 1.0);
}
