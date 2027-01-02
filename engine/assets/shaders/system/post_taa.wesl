import falx::post_common::{
    Screen, fullscreen_vertex, in_screen, pixel_coord, depth_at, view_depth, motion_at,
};

@shader(domain(post_process), hidden)
@keyword
override TAA_REACTIVE: bool = false;

struct TaaParams {
    inv_vp: mat4x4<f32>,
    prev_vp: mat4x4<f32>,
    eye: vec4<f32>,    // world position, highlight reactivity
    size: vec4<f32>,   // width, height, near, far
    time: vec4<f32>,   // dt, frame, valid_history, history_weight
    jitter: vec4<f32>, // current and previous jitter in UV space
};

@group(0) @binding(0) var<uniform> params: TaaParams;
@group(0) @binding(1) var post_sampler: sampler;
@group(0) @binding(2) var src: texture_2d<f32>;
@group(0) @binding(3) var depth_tex: texture_depth_2d;
@group(0) @binding(4) var velocity: texture_2d<f32>;
@group(0) @binding(5) var history: texture_2d<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

fn to_working(rgb: vec3<f32>) -> vec3<f32> {
    let co = rgb.r - rgb.b;
    let t = rgb.b + 0.5 * co;
    let cg = rgb.g - t;
    let y = t + 0.5 * cg;
    return vec3<f32>(y, co, cg) / (1.0 + y);
}

fn from_working(c: vec3<f32>) -> vec3<f32> {
    let t = c.x - 0.5 * c.z;
    let b = t - 0.5 * c.y;
    let rgb = vec3<f32>(b + c.y, t + c.z, b) / max(1.0 - c.x, 1e-6);
    return clamp(rgb, vec3<f32>(0.0), vec3<f32>(65504.0));
}

fn history_color(uv: vec2<f32>, speed: f32) -> vec3<f32> {
    if (speed < 0.01) { return textureSampleLevel(history, post_sampler, uv, 0.0).rgb; }
    let size = params.size.xy;
    let p = uv * size;
    let base = floor(p - 0.5) + 0.5;
    let f = p - base;
    let a = vec2<f32>(1.0) - f;
    let w0 = -0.5 * f * a * a;
    let w3 = -0.5 * f * f * a;
    let w12 = vec2<f32>(1.0) - w0 - w3;
    let w2 = f * (vec2<f32>(0.5) + (vec2<f32>(2.0) - 1.5 * f) * f);
    let mid = (base + w2 / w12) / size;
    let left = (base - 1.0) / size;
    let right = (base + 2.0) / size;
    let s = textureSampleLevel(history, post_sampler, mid, 0.0).rgb * (w12.x * w12.y);
    let x0 = textureSampleLevel(history, post_sampler, vec2<f32>(left.x, mid.y), 0.0).rgb;
    let x3 = textureSampleLevel(history, post_sampler, vec2<f32>(right.x, mid.y), 0.0).rgb;
    let y0 = textureSampleLevel(history, post_sampler, vec2<f32>(mid.x, left.y), 0.0).rgb;
    let y3 = textureSampleLevel(history, post_sampler, vec2<f32>(mid.x, right.y), 0.0).rgb;
    let total = w12.x + w12.y - w12.x * w12.y;
    return (s + (x0 * w0.x + x3 * w3.x) * w12.y + (y0 * w0.y + y3 * w3.y) * w12.x) / total;
}

// Lighting and reflections can fade without generating a motion vector.
// Compare four disjoint 2x2 footprints around the reprojected pixel. A
// single glint, silhouette or mismatched surface should retain normal TAA.
fn fade_response(
    uv: vec2<f32>, old_uv: vec2<f32>, old_z: f32, speed: f32, z_error: f32,
    old_y: f32, mean_y: f32, sigma_y: f32, peak_y: f32, variation: vec2<f32>,
) -> f32 {
    let edge = min(min(uv, vec2<f32>(1.0) - uv), min(old_uv, vec2<f32>(1.0) - old_uv));
    let contrast = sigma_y / (mean_y + 0.02);
    // A thin edge can flicker in four footprints when jitter moves
    // perpendicular to it. Guard sharp changes confined to one axis.
    let weak = min(variation.x, variation.y);
    let strong = max(variation.x, variation.y);
    let line = (1.0 - smoothstep(0.05, 0.25, weak / max(strong, 0.0001)))
             * smoothstep(0.08, 0.12, sigma_y / max(mean_y, 0.01));
    let confidence = (1.0 - smoothstep(0.13, 0.21, contrast)) * (1.0 - line)
                   * (1.0 - smoothstep(1.0, 6.0, speed))
                   * (1.0 - smoothstep(0.006, 0.025, z_error));
    let above_mean = smoothstep(0.03, 0.09, (old_y - mean_y) / (mean_y + 0.018));
    // A textured receiver can have a brighter neighbor even as the whole
    // footprint darkens. Cull only if the largest allowed correction fails.
    let peak_scale = mean_y + 0.025;
    let peak_delta = old_y - peak_y;
    if (any(edge < 2.0 / params.size.xy) || above_mean * confidence <= 0.0
        || peak_delta + sigma_y <= -0.056 * peak_scale) {
        return 0.0;
    }

    var total = 0.0;
    var energy = 0.0;
    var depth_spread = 0.0;
    var common_fade = 1.0;
    for (var k = 0; k < 4; k++) {
        let dir = vec2<f32>(select(-1.0, 1.0, (k & 1) != 0), select(-1.0, 1.0, k >= 2));
        let shift = 1.5 * dir / params.size.xy;
        let prev = textureSampleLevel(history, post_sampler, old_uv + shift, 0.0);
        let curr = textureSampleLevel(src, post_sampler, uv + shift, 0.0);
        let delta = to_working(max(prev.rgb, vec3<f32>(0.0))).x
                  - to_working(max(curr.rgb, vec3<f32>(0.0))).x;
        total += delta;
        energy += delta * delta;
        common_fade = min(common_fade, delta);
        depth_spread = max(depth_spread, abs(prev.a - old_z));
    }
    // Use a noise floor in shadows and raise the threshold near the
    // compressed HDR shoulder, where jitter can shift specular peaks.
    let diff = total * 0.25;
    let noise = sqrt(max(energy * 0.25 - diff * diff, 0.0));
    let scale = 0.03 + mean_y + 16.0 * mean_y * mean_y;
    let agreement = 1.0 - smoothstep(0.37, 0.70, noise / max(diff, 0.0001));
    let threshold = 0.4 * 0.072;
    let fade = smoothstep(threshold, 0.072, (diff - 0.5 * noise) / scale);
    // Discount up to one spatial standard deviation from the peak only
    // when all four samples darken. The weakest drop controls the discount.
    let slack = sigma_y * smoothstep(0.0, threshold, common_fade / scale);
    let near_peak = smoothstep(-0.056, 0.028, (peak_delta + slack) / peak_scale);
    let surface = 1.0 - smoothstep(0.018, 0.075, depth_spread / max(0.02, old_z));
    return fade * confidence * agreement * surface * above_mean * near_peak;
}

@pass(role(post_taa), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_taa(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel_coord(input.uv, params.size.xy);
    let d = depth_at(depth_tex, p, params.size.xy);
    let z = min(view_depth(d, params.inv_vp, params.size.zw), 65504.0);
    let current = max(textureLoad(src, p, 0).rgb, vec3<f32>(0.0));
    let now = vec4<f32>(current, z);
    if (params.time.z < 0.5 || params.time.w <= 0.0) { return now; }
    let mv = motion_at(input.uv, d, velocity, params.inv_vp, params.prev_vp, params.eye.xyz, params.size, params.jitter);
    let old_uv = input.uv - mv.xy;
    if (mv.w < 0.5 || mv.z <= 0.0 || !in_screen(old_uv)) { return now; }

    let previous_z = textureLoad(history, pixel_coord(old_uv, params.size.xy), 0).a;
    var z_error = abs(previous_z - mv.z) / max(mv.z, 0.02);
    let speed = length(mv.xy * params.size.xy);
    if (z_error > 0.006) {
        var closest = z_error;
        for (var k = 0; k < 4; k++) {
            let axis = select(vec2<i32>(1, 0), vec2<i32>(0, 1), k >= 2);
            let q = clamp(p + axis * select(-1, 1, (k & 1) == 0), vec2<i32>(0), vec2<i32>(params.size.xy) - 1);
            let alt = textureLoad(velocity, q, 0);
            let separation = length((alt.xy - mv.xy) * params.size.xy);
            if (alt.w > 0.5 && separation < 0.55) {
                closest = min(closest, abs(previous_z - alt.z) / max(alt.z, 0.02));
            }
            if (previous_z >= params.size.w * 0.999 && speed < 0.25 && depth_at(depth_tex, q, params.size.xy) >= 1.0) {
                closest = 0.0;
            }
        }
        z_error = min(z_error, closest + 0.015 * smoothstep(0.5, 5.0, speed));
        if (z_error >= 0.035) { return now; }
    }
    let current_working = to_working(current);
    var variation = vec2<f32>(0.0);
    var lo = vec3<f32>(1e6);
    var hi = vec3<f32>(-1e6);
    var sum = vec3<f32>(0.0);
    var squares = vec3<f32>(0.0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(p + vec2<i32>(x, y), vec2<i32>(0), vec2<i32>(params.size.xy) - 1);
            let c = to_working(max(textureLoad(src, q, 0).rgb, vec3<f32>(0.0)));
            if (TAA_REACTIVE) {
                let axes = vec2<f32>(select(0.0, 1.0, y == 0), select(0.0, 1.0, x == 0));
                variation += axes * abs(c.x - current_working.x);
            }
            lo = min(lo, c);
            hi = max(hi, c);
            sum += c;
            squares += c * c;
        }
    }
    let peak_y = hi.x;
    let mean = sum / 9.0;
    let sigma = sqrt(max(squares / 9.0 - mean * mean, vec3<f32>(0.0)));
    let range = sigma * mix(1.75, 0.85, smoothstep(0.0, 16.0, speed));
    lo = max(lo, mean - range);
    hi = min(hi, mean + range);
    let old = to_working(max(history_color(old_uv, speed), vec3<f32>(0.0)));
    let center = (lo + hi) * 0.5;
    let extent = max((hi - lo) * 0.5, vec3<f32>(1e-5));
    let dist = abs((old - center) / extent);
    let clip_factor = 1.0 / max(1.0, max(max(dist.x, dist.y), dist.z));
    var clipped = mix(center, old, clip_factor);
    if (TAA_REACTIVE) {
        // Correct the clipped sample without increasing the weight of
        // individual jittered pixels or altering the stored history depth.
        let fade = fade_response(input.uv, old_uv, mv.z, speed, z_error, old.x, mean.x, sigma.x, peak_y, variation);
        clipped = mix(clipped, mean, params.eye.w * fade);
    }
    let confidence = (1.0 - smoothstep(0.006, 0.035, z_error)) / (1.0 + 0.045 * speed);
    let weight = params.time.w * confidence * (0.5 + 0.5 * clip_factor);
    return vec4<f32>(from_working(mix(current_working, clipped, weight)), z);
}
