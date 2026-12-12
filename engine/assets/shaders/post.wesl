import package::pbr_lighting::aces_filmic;

// One pipeline per entry point. Reflection keeps only that pass's resources.
// size and jitter refer to the full-resolution target, even for smaller passes.
struct Post {
    inv_vp: mat4x4<f32>,
    prev_vp: mat4x4<f32>,
    eye: vec4<f32>,        // world position, camera gain
    size: vec4<f32>,       // width, height, near, far
    time: vec4<f32>,       // seconds, frame, valid history, history weight
    jitter: vec4<f32>,     // current and previous jitter in texture coordinates
    ao: vec4<f32>,         // strength, world radius, full resolution
    exposure: vec4<f32>,   // EV, low and high percentiles, auto
    adapt: vec4<f32>,      // minimum and maximum EV, up and down speeds
    dof: vec4<f32>,        // focal length in mm, focus distance in m, f-stop, pixel radius
    motion: vec4<f32>,     // shutter fraction, maximum trail as percentage of width
    bloom: vec4<f32>,      // intensity, threshold, knee, radius
    flare: vec4<f32>,      // threshold, intensity, size
    flare_tint: vec4<f32>,
    lens: vec4<f32>,       // vignette, chromatic intensity, start radius
    wb: vec4<f32>,         // temperature, tint
    saturation: vec4<f32>,
    contrast: vec4<f32>,
    gamma: vec4<f32>,
    gain: vec4<f32>,
    offset: vec4<f32>,
    finish: vec4<f32>,     // grain strength and size, sharpening strength and limit
    options: vec4<f32>,    // software sRGB encode, valid exposure history
};

@group(0) @binding(0) var<uniform> post: Post;
@group(0) @binding(1) var post_sampler: sampler;
@group(0) @binding(2) var src: texture_2d<f32>;
@group(0) @binding(3) var depth_tex: texture_depth_2d;
@group(0) @binding(4) var velocity: texture_2d<f32>;
@group(0) @binding(5) var history: texture_2d<f32>;
@group(0) @binding(6) var aux: texture_2d<f32>;
@group(0) @binding(7) var auto_tex: texture_2d<f32>;
@group(0) @binding(8) var glow: texture_2d<f32>;

const PI = 3.14159265359;
const LUMA = vec3<f32>(0.2126, 0.7152, 0.0722);

struct Screen {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    let uv = vec2<f32>(f32((vertex << 1u) & 2u), f32(vertex & 2u));
    return Screen(vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0), uv);
}

fn in_screen(uv: vec2<f32>) -> bool {
    return all(uv >= vec2<f32>(0.0)) && all(uv < vec2<f32>(1.0));
}

fn pixel(uv: vec2<f32>) -> vec2<i32> {
    return vec2<i32>(clamp(uv * post.size.xy, vec2<f32>(0.0), post.size.xy - 1.0));
}

fn depth_at(p: vec2<i32>) -> f32 {
    return textureLoad(depth_tex, clamp(p, vec2<i32>(0), vec2<i32>(post.size.xy) - 1), 0);
}

fn view_depth(d: f32) -> f32 {
    return post.size.z * post.size.w / mix(post.size.w, post.size.z, d);
}

fn unproject(uv: vec2<f32>, d: f32) -> vec3<f32> {
    let ndc = (uv - 0.5) * vec2<f32>(2.0, -2.0);
    let world = post.inv_vp * vec4<f32>(ndc, d, 1.0);
    return world.xyz / max(world.w, 1e-8);
}

fn safe_unit(x: vec3<f32>) -> vec3<f32> {
    return x * inverseSqrt(max(dot(x, x), 1e-18));
}

fn noise(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

// Prefer the derivative that remains on the current surface at silhouettes.
// Depth gradients are also used by the joint bilateral upsampler.
fn slope(p: vec2<i32>, axis: vec2<i32>, d: f32) -> f32 {
    let a = d - depth_at(p - axis);
    let b = depth_at(p + axis) - d;
    return select(b, a, abs(a) < abs(b));
}

// Integrate the cosine-weighted visible arc on one side of a GTAO slice.
fn arc(h: f32, tilt: f32) -> f32 {
    return 0.25 * (cos(tilt) + 2.0 * h * sin(tilt) - cos(2.0 * h - tilt));
}

@fragment
fn post_ao(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel(input.uv);
    let d = depth_at(p);
    let z = view_depth(d);
    if (d >= 1.0) { return vec4<f32>(1.0, min(z, 65504.0), 0.0, 0.0); }
    let uv = (vec2<f32>(p) + 0.5) / post.size.xy;
    let origin = unproject(uv, d);
    let v = safe_unit(post.eye.xyz - origin);
    let grad = vec2<f32>(slope(p, vec2<i32>(1, 0), d), slope(p, vec2<i32>(0, 1), d));
    let ux = vec2<f32>(1.0 / post.size.x, 0.0);
    let uy = vec2<f32>(0.0, 1.0 / post.size.y);
    let dx = unproject(uv + ux, clamp(d + grad.x, 0.0, 1.0)) - origin;
    let dy = unproject(uv + uy, clamp(d + grad.y, 0.0, 1.0)) - origin;
    let n = safe_unit(cross(dy, dx));
    let scale = max(1e-6, length(unproject(uv + uy, d) - origin));
    let radius = clamp(post.ao.y / scale, 1.0, post.size.y * 0.25);
    let seed = noise(vec2<f32>(p));
    let slices = select(3, 4, post.ao.z > 0.5);
    var visibility = 0.0;
    for (var slice = 0; slice < slices; slice++) {
        let theta = PI * (f32(slice) + seed) / f32(slices);
        let axis = vec2<f32>(cos(theta), sin(theta));
        let ray = unproject(uv + axis / post.size.xy, d) - origin;
        let tangent = safe_unit(ray - dot(ray, v) * v);
        let proj = vec2<f32>(max(dot(n, v), 0.0001), dot(n, tangent));
        let tilt = atan2(proj.y, proj.x);
        var integral = 0.0;
        for (var side = -1; side <= 1; side += 2) {
            let sign_dir = f32(side);
            let horizon_limit = tilt + sign_dir * PI * 0.5;
            let baseline = cos(horizon_limit);
            var horizon = baseline;
            for (var s = 0; s < 5; s++) {
                let t = (f32(s) + fract(seed * 7.0 + 0.37 * f32(slice))) / 5.0;
                let offset_px = round(axis * sign_dir * (1.0 + t*t*radius));
                let sample_uv = uv + offset_px / post.size.xy;
                if (!in_screen(sample_uv)) { break; }
                let sample_d = depth_at(p + vec2<i32>(offset_px));
                let delta = unproject(sample_uv, sample_d) - origin;
                let dist2 = max(dot(delta, delta), 1e-12);
                let cos_h = dot(delta, v) * inverseSqrt(dist2) - 0.035;
                let weight = 1.0 - smoothstep(0.15, 1.0, dist2 / max(1e-7, post.ao.y * post.ao.y));
                horizon = max(horizon, mix(baseline, cos_h, weight));
            }
            integral += arc(sign_dir * acos(clamp(horizon, -1.0, 1.0)), tilt);
        }
        visibility += integral * length(proj);
    }
    // Store dz/dpixel to reject across edges without rejecting tilted surfaces.
    let dz = grad * z * z * (1.0 / post.size.z - 1.0 / post.size.w);
    return vec4<f32>(clamp(visibility / f32(slices), 0.0, 1.0), min(z, 65504.0),
                     clamp(dz, vec2<f32>(-65504.0), vec2<f32>(65504.0)));
}

@fragment
fn post_denoise(input: Screen) -> @location(0) vec4<f32> {
    let depth = depth_at(pixel(input.uv));
    if (depth >= 1.0) { return vec4<f32>(1.0); }
    let z = view_depth(depth);
    let dim = vec2<i32>(textureDimensions(src));
    let coord = input.uv * vec2<f32>(dim);
    let center = vec2<i32>(coord);
    var sum = vec2<f32>(0.0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(center + vec2<i32>(x, y), vec2<i32>(0), dim - 1);
            let a = textureLoad(src, q, 0);
            let delta = vec2<f32>(q) + 0.5 - coord;
            let q_center = vec2<f32>(pixel((vec2<f32>(q)+0.5) / vec2<f32>(dim))) + 0.5;
            let reproj = a.y + dot(a.zw, input.position.xy - q_center);
            let diff = abs(z - reproj) / max(0.007 * z, 0.003);
            let w = exp2(-dot(delta, delta) - diff * diff);
            sum += vec2<f32>(a.x, 1.0) * w;
        }
    }
    let ao = select(1.0, sum.x / max(sum.y, 1e-5), sum.y > 1e-5);
    return vec4<f32>(mix(1.0, ao, post.ao.x), 0.0, 0.0, 1.0);
}

// Velocity is current minus previous UV with projection jitter removed.
// The sky has no surface position. Transform a direction so that translation
// of the camera cannot move the sky or introduce a spurious blur.
fn motion_at(uv: vec2<f32>, d: f32) -> vec4<f32> {
    if (d < 1.0) { return textureLoad(velocity, pixel(uv), 0); }
    let direction = unproject(uv, 0.5) - post.eye.xyz;
    let old_clip = post.prev_vp * vec4<f32>(direction, 0.0);
    let old_uv = old_clip.xy / max(old_clip.w, 1e-7) * vec2<f32>(0.5, -0.5) + 0.5;
    let delta = uv - old_uv + post.jitter.zw - post.jitter.xy;
    return vec4<f32>(delta, post.size.w, select(0.0, 1.0, old_clip.w > 0.0));
}

// Reversible YCoCg in a compressed luminance domain. Clipping and blending
// here limit fireflies without desaturating large HDR highlights.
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

@fragment
fn post_taa(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel(input.uv);
    let d = depth_at(p);
    let z = min(view_depth(d), 65504.0);
    let current = max(textureLoad(src, p, 0).rgb, vec3<f32>(0.0));
    let now = vec4<f32>(current, z);
    if (post.time.z < 0.5 || post.time.w <= 0.0) { return now; }
    let mv = motion_at(input.uv, d);
    // The resolved image is on the stable output grid. Jitter is already
    // accounted for by motion_at. Resampling static history at a different
    // subpixel each frame would repeatedly blur the same fine detail.
    let old_uv = input.uv - mv.xy;
    if (mv.w < 0.5 || mv.z <= 0.0 || !in_screen(old_uv)) { return now; }

    // Sample color bilinearly, but test depth at the closest texel so
    // interpolation between foreground and background cannot invent a hit.
    let previous_z = textureLoad(history, pixel(old_uv), 0).a;
    let z_error = abs(previous_z - mv.z) / max(mv.z, 0.02);
    if (z_error >= 0.035) { return now; }
    var lo = vec3<f32>(1e6);
    var hi = vec3<f32>(-1e6);
    var sum = vec3<f32>(0.0);
    var squares = vec3<f32>(0.0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(p + vec2<i32>(x, y), vec2<i32>(0), vec2<i32>(post.size.xy) - 1);
            let c = to_working(max(textureLoad(src, q, 0).rgb, vec3<f32>(0.0)));
            lo = min(lo, c);
            hi = max(hi, c);
            sum += c;
            squares += c * c;
        }
    }
    let mean = sum / 9.0;
    let sigma = sqrt(max(squares / 9.0 - mean * mean, vec3<f32>(0.0)));
    let speed = length(mv.xy * post.size.xy);
    let range = sigma * mix(1.75, 0.85, smoothstep(0.0, 16.0, speed));
    lo = max(lo, mean - range);
    hi = min(hi, mean + range);
    let old = to_working(max(textureSampleLevel(history, post_sampler, old_uv, 0.0).rgb, vec3<f32>(0.0)));
    let center = (lo + hi) * 0.5;
    let extent = max((hi - lo) * 0.5, vec3<f32>(1e-5));
    let dist = abs((old - center) / extent);
    let clip_factor = 1.0 / max(1.0, max(max(dist.x, dist.y), dist.z));
    let clipped = mix(center, old, clip_factor);
    let confidence = (1.0 - smoothstep(0.006, 0.035, z_error)) / (1.0 + 0.045 * speed);
    let weight = post.time.w * confidence * (0.5 + 0.5 * clip_factor);
    return vec4<f32>(from_working(mix(to_working(current), clipped, weight)), z);
}

// Each of 64 fragments gathers one luminance bin on the same deterministic
// 64x36 grid. The small render target avoids storage or atomic requirements.
// Interpolate between adjacent bins to avoid visible exposure stepping.
const LOG_MIN = -15.0;
const BIN_EV = 0.5;

@fragment
fn post_histogram(input: Screen) -> @location(0) vec4<f32> {
    let bin = floor(input.position.x);
    let dimensions = vec2<f32>(textureDimensions(src));
    var count = 0.0;
    for (var y = 0; y < 36; y++) {
        for (var x = 0; x < 64; x++) {
            let uv = (vec2<f32>(f32(x), f32(y)) + 0.5) / vec2<f32>(64.0, 36.0);
            let lum = dot(textureLoad(src, vec2<i32>(uv * dimensions), 0).rgb, LUMA);
            if (lum > 0.0) {
                let level = clamp((log2(max(lum, 1e-8)) - LOG_MIN) / BIN_EV, 0.0, 63.0);
                count += max(1.0 - abs(level - bin), 0.0);
            }
        }
    }
    return vec4<f32>(count, 0.0, 0.0, 1.0);
}

@fragment
fn post_adapt(input: Screen) -> @location(0) vec4<f32> {
    var total = 0.0;
    for (var i = 0; i < 64; i++) {
        total += textureLoad(src, vec2<i32>(i, 0), 0).r;
    }
    let cut = total * post.exposure.yz * 0.01;
    var cumulative = 0.0;
    var log_sum = 0.0;
    var kept = 0.0;
    for (var i = 0; i < 64; i++) {
        let next = cumulative + textureLoad(src, vec2<i32>(i, 0), 0).r;
        let weight = max(0.0, min(next, cut.y) - max(cumulative, cut.x));
        log_sum += weight * (LOG_MIN + f32(i) * BIN_EV);
        kept += weight;
        cumulative = next;
    }
    let old_gain = textureLoad(aux, vec2<i32>(0), 0).r;
    let valid = post.options.y > 0.5 && old_gain > 0.0;
    let previous = log2(max(old_gain, 1.0 / 65536.0));
    var ev = select(0.0, previous, valid);
    if (kept > 0.0) {
        let goal = clamp(log2(0.18) - log_sum / kept, post.adapt.x, post.adapt.y);
        let change = max(post.time.x, 0.0) * post.adapt.zw;
        ev = select(goal, previous + clamp(goal - previous, -change.y, change.x), valid);
    }
    ev = clamp(ev, post.adapt.x, post.adapt.y);
    return vec4<f32>(min(65504.0, exp2(ev)), ev, 0.0, 1.0);
}

// Signed circle-of-confusion radius, using a 36 mm horizontal film gate.
// Negative is foreground. The camera's projection stays unchanged.
fn coc(z: f32) -> f32 {
    let f = post.dof.x * 0.001;
    let focus = post.dof.y;
    let aperture = max(post.dof.z, 0.001);
    let radius = f * f * (1.0 - focus / max(z, 1e-5)) / (aperture * max(focus - f, 1e-5));
    return clamp(radius * post.size.x / 0.072, -post.dof.w, post.dof.w);
}

fn scene_sample(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(src, post_sampler, uv, 0.0).rgb;
}

@fragment
fn post_dof(input: Screen) -> @location(0) vec4<f32> {
    let uv = input.uv;
    let z = view_depth(depth_at(pixel(uv)));
    let radius = coc(z);
    let center = scene_sample(uv);
    if (post.dof.w < 0.5) { return vec4<f32>(center, 1.0); }

    // Find nearby out-of-focus silhouettes before gathering. A sharp focal
    // plane can receive foreground coverage but never samples through it.
    var reach = abs(radius);
    for (var i = 0; i < 8; i++) {
        let theta = f32(i) * PI * 0.25;
        let offset = vec2<f32>(cos(theta), sin(theta)) * post.dof.w * 0.5;
        let qz = view_depth(depth_at(pixel(uv + offset / post.size.xy)));
        reach = max(reach, -coc(qz));
    }
    if (reach < 0.5) { return vec4<f32>(center, 1.0); }
    var far_sum = vec4<f32>(center, 1.0);
    var near_sum = vec4<f32>(0.0);
    let taps = clamp(i32(ceil(reach * 2.0)), 12, 32);
    for (var i = 0; i < taps; i++) {
        let theta = f32(i) * 2.39996323;
        let r = reach * sqrt((f32(i) + 0.5) / f32(taps));
        let at_uv = uv + vec2<f32>(cos(theta), sin(theta)) * r / post.size.xy;
        let q = pixel(at_uv);
        let tap_z = view_depth(depth_at(q));
        let blur = coc(tap_z);
        let color = vec4<f32>(textureLoad(src, q, 0).rgb, 1.0);
        // Keep near and far accumulators separate for occlusion at edges.
        if (tap_z <= z * 1.02 && blur < -0.5) {
            near_sum += color * smoothstep(r - 0.75, r + 0.75, -blur);
        }
        if (blur > 0.0 && radius > 0.0) {
            far_sum += color * smoothstep(r - 0.75, r + 0.75, min(radius, blur));
        }
    }
    let near_color = near_sum.rgb / max(near_sum.w, 1e-5);
    let coverage = max(smoothstep(0.5, 1.5, -radius), near_sum.w / f32(taps));
    let weight = coverage * smoothstep(0.0, 1.0, near_sum.w);
    return vec4<f32>(mix(far_sum.rgb / far_sum.w, near_color, weight), 1.0);
}

@fragment
fn post_motion(input: Screen) -> @location(0) vec4<f32> {
    let uv = input.uv;
    let d = depth_at(pixel(uv));
    let mv = motion_at(uv, d);
    let z = view_depth(d);
    let center = scene_sample(uv);
    // Match a fixed shutter time at the 60 Hz reference rate. Frame velocity
    // includes elapsed time already. Projection jitter has been removed.
    let delta = mv.xy * post.size.xy * post.motion.x / max(60.0 * post.time.x, 0.01);
    let span = min(length(delta), post.size.x * post.motion.y * 0.01);
    if (mv.w < 0.5 || span < 0.5 || post.time.x <= 0.0) {
        return vec4<f32>(center, 1.0);
    }
    let direction = delta / max(length(delta), 1e-5) / post.size.xy;
    let steps = clamp(i32(ceil(span * 0.5)), 1, 10);
    var sum = vec4<f32>(center, 1.0);
    for (var i = 1; i <= steps; i++) {
        let r = f32(i) / f32(steps);
        for (var side = -1; side <= 1; side += 2) {
            let q = uv + direction * (0.5 * span * r * f32(side));
            if (in_screen(q)) {
                let qz = view_depth(depth_at(pixel(q)));
                let distance = abs(qz - z) / max(0.05, z);
                let w = (1.0 - smoothstep(0.01, 0.12, distance)) * (1.0 - 0.5 * r);
                sum += vec4<f32>(scene_sample(q), 1.0) * w;
            }
        }
    }
    return vec4<f32>(sum.rgb / sum.w, 1.0);
}

fn scene_gain() -> f32 {
    let adapted = textureLoad(auto_tex, vec2<i32>(0), 0).r;
    return post.eye.w * exp2(post.exposure.x) * select(1.0, adapted, post.exposure.w > 0.5);
}

fn extract_light(rgb: vec3<f32>, threshold: f32, knee: f32) -> vec3<f32> {
    if (threshold < 0.0) { return rgb; }
    let peak = max(max(rgb.r, rgb.g), rgb.b);
    let width = threshold * knee;
    let t = clamp(peak - threshold + width, 0.0, 2.0 * width);
    let soft = (t * t) / max(4.0 * width, 1e-6);
    return rgb * (max(peak - threshold, soft) / max(peak, 1e-6));
}

@fragment
fn post_bright(input: Screen) -> @location(0) vec4<f32> {
    let gain = scene_gain();
    let uv = input.uv;
    var color = vec3<f32>(0.0);
    if (post.bloom.x > 0.0) {
        // Apply the threshold per source texel to preserve small bright lamps.
        for (var i = 0; i < 4; i++) {
            let corner = vec2<f32>(f32(i & 1), f32(i >> 1u)) - 0.5;
            let rgb = max(scene_sample(uv + corner / post.size.xy) * gain, vec3<f32>(0.0));
            color += extract_light(rgb, post.bloom.y, post.bloom.z) * (0.25 * post.bloom.x);
        }
    }
    if (post.flare.y > 0.0) {
        // Ghosts move with the reflected source about the lens principal point.
        let v = uv - 0.5;
        let disc = post.flare.z * 3.0 / post.size.xy;
        var ghosts = vec3<f32>(0.0);
        for (var i = 0; i < 3; i++) {
            let center = vec2<f32>(0.5) - v * (0.72 + f32(i) * 0.63);
            let falloff = clamp(1.0 - 3.0 * dot(center - 0.5, center - 0.5), 0.0, 1.0);
            if (falloff > 0.0) {
                for (var t = 0; t < 7; t++) {
                    let phase = PI * f32(t) / 3.0;
                    let q = center + vec2<f32>(cos(phase), sin(phase)) * disc * select(1.0, 0.0, t == 6);
                    if (in_screen(q)) {
                        let rgb = max(scene_sample(q) * gain, vec3<f32>(0.0));
                        ghosts += extract_light(rgb, post.flare.x, 0.0) * (falloff / 21.0);
                    }
                }
            }
        }
        color += ghosts * post.flare_tint.rgb * post.flare.y;
    }
    return vec4<f32>(min(color, vec3<f32>(65504.0)), 1.0);
}

// Nine-tap tent shared between successive pyramid levels. The center bilinear
// sample already integrates a 2x2 neighborhood on an exact 2:1 downsample.
fn tent(uv: vec2<f32>, radius: f32) -> vec3<f32> {
    let step_uv = vec2<f32>(radius) / vec2<f32>(textureDimensions(src));
    let x = vec2<f32>(step_uv.x, 0.0);
    let y = vec2<f32>(0.0, step_uv.y);
    let edges = scene_sample(uv+x) + scene_sample(uv-x) + scene_sample(uv+y) + scene_sample(uv-y);
    let corners = scene_sample(uv+x+y) + scene_sample(uv-x-y)
                + scene_sample(uv+x-y) + scene_sample(uv-x+y);
    return (4.0 * scene_sample(uv) + 2.0 * edges + corners) / 16.0;
}

@fragment
fn post_down(input: Screen) -> @location(0) vec4<f32> {
    return vec4<f32>(tent(input.uv, 1.0), 1.0);
}

@fragment
fn post_up(input: Screen) -> @location(0) vec4<f32> {
    let fine = textureSampleLevel(aux, post_sampler, input.uv, 0.0).rgb;
    let radius = select(1.0, post.bloom.w, post.bloom.x > 0.0);
    let coarse = tent(input.uv, 0.5 + 0.4 * radius);
    let spread = 1.0 - exp2(-1.3 * radius);
    return vec4<f32>(mix(fine, coarse, spread), 1.0);
}

// Chromatic adaptation in Bradford cone space. The destination is the
// reference illuminant at 6500 K; a higher camera setting warms the image.
fn illuminant(kelvin: f32, tint: f32) -> vec3<f32> {
    let inv = 1000.0 / clamp(kelvin, 1500.0, 15000.0);
    let x = select(
        0.244063 + inv * (0.09911 + inv * (2.9678 - 4.607 * inv)),
        0.23704 + inv * (0.24748 + inv * (1.9018 - 2.0064 * inv)),
        kelvin > 7000.0,
    );
    // Planckian approximation for warmer lamps outside the daylight locus.
    let hot_x = 0.179910 + inv * (0.8776956 + inv * (-0.2343589 - 0.2661239 * inv));
    let warm_y = -0.20219683 + hot_x * (2.18555832 + hot_x * (-1.37418593 - 0.9549476 * hot_x));
    let blend = smoothstep(3500.0, 4500.0, kelvin);
    let xx = mix(hot_x, x, blend);
    let yy = mix(warm_y, -3.0*x*x + 2.87*x - 0.275, blend) + 0.055 * tint;
    let xyz = vec3<f32>(xx, yy, 1.0-xx-yy) / max(yy, 0.01);
    return max(vec3<f32>(0.035), vec3<f32>(
        dot(xyz, vec3<f32>(0.8951, 0.2664, -0.1614)),
        dot(xyz, vec3<f32>(-0.7502, 1.7135, 0.0367)),
        dot(xyz, vec3<f32>(0.0389, -0.0685, 1.0296))
    ));
}

fn white_balance(rgb: vec3<f32>, scale: vec3<f32>) -> vec3<f32> {
    let lms = scale * vec3<f32>(
        dot(rgb, vec3<f32>(0.4227253, 0.4913453, 0.0273579)),
        dot(rgb, vec3<f32>(0.0556998, 0.9615341, 0.0231838)),
        dot(rgb, vec3<f32>(0.0213826, 0.0876419, 0.9805081))
    );
    return vec3<f32>(
        dot(lms, vec3<f32>(2.5380440, -1.2932769, -0.0402366)),
        dot(lms, vec3<f32>(-0.1460037, 1.1166483, -0.0223291)),
        dot(lms, vec3<f32>(-0.0422986, -0.0716073, 1.0227527))
    );
}

fn display_at(uv: vec2<f32>, exposure: f32, balance: vec3<f32>) -> vec3<f32> {
    var rgb = scene_sample(uv) * exposure + textureSampleLevel(glow, post_sampler, uv, 0.0).rgb;
    if (any(balance != vec3<f32>(1.0))) {
        rgb = white_balance(rgb, balance);
    }
    let neutral = vec3<f32>(dot(rgb, LUMA));
    rgb = mix(neutral, rgb, post.saturation.rgb * post.saturation.w);
    let contrast = post.contrast.rgb * post.contrast.w;
    let gamma = max(post.gamma.rgb * post.gamma.w, vec3<f32>(0.0001));
    // Clamp before exponentiation to keep extreme controls finite.
    let log_values = log2(max(rgb / 0.18, vec3<f32>(1e-12))) * contrast;
    let graded = exp2(clamp((log_values + log2(0.18)) / gamma, vec3<f32>(-80.0), vec3<f32>(16.0)));
    rgb = select(graded, vec3<f32>(0.0), (rgb <= vec3<f32>(0.0)) & (contrast > vec3<f32>(0.0)));
    rgb = rgb * post.gain.rgb * post.gain.w + post.offset.rgb + post.offset.w;
    return aces_filmic(max(rgb, vec3<f32>(0.0)));
}

@fragment
fn post_color(input: Screen) -> @location(0) vec4<f32> {
    var balance = vec3<f32>(1.0);
    if (post.wb.x != 6500.0 || post.wb.y != 0.0) {
        balance = illuminant(6500.0, 0.0) / illuminant(post.wb.x, post.wb.y);
    }
    let uv = input.uv;
    let exposure = scene_gain();
    var display = display_at(uv, exposure, balance);
    let from_center = (uv - 0.5) * post.size.xy;
    let radius = 2.0 * length(from_center) / length(post.size.xy);
    if (post.lens.y > 0.0 && radius > post.lens.z) {
        let falloff = smoothstep(post.lens.z, max(post.lens.z + 0.0001, 1.0), radius);
        let offset = (uv - 0.5) * (post.lens.y * 0.005 * falloff);
        display.r = display_at(uv + offset, exposure, balance).r;
        display.b = display_at(uv - offset, exposure, balance).b;
    }
    display *= 1.0 - post.lens.x * smoothstep(0.18, 1.0, radius);
    return vec4<f32>(display, 1.0);
}

fn grain_noise(p: vec2<f32>, frame: f32) -> f32 {
    var v = fract(vec3<f32>(p, frame) * vec3<f32>(0.1031, 0.1030, 0.0973));
    v = v + dot(v, v.yzx + 33.33);
    return fract((v.x + v.y) * v.z);
}

fn grain(p: vec2<f32>, frame: f32) -> f32 {
    let base = floor(p);
    let f = fract(p);
    let a = grain_noise(base, frame);
    let b = grain_noise(base + vec2<f32>(1.0, 0.0), frame);
    let c = grain_noise(base + vec2<f32>(0.0, 1.0), frame);
    let d = grain_noise(base + 1.0, frame);
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y) - 0.5;
}

@fragment
fn post_final(input: Screen) -> @location(0) vec4<f32> {
    let uv = input.uv;
    var color = scene_sample(uv);
    if (post.finish.z > 0.0) {
        let x = vec2<f32>(1.0 / post.size.x, 0.0);
        let y = vec2<f32>(0.0, 1.0 / post.size.y);
        let neighbors = (scene_sample(uv+x) + scene_sample(uv-x) + scene_sample(uv+y) + scene_sample(uv-y)) * 0.25;
        let residual = post.finish.z * (color - neighbors);
        let limit = vec3<f32>(post.finish.w);
        color += clamp(residual, -limit, limit);
    }
    if (post.finish.x > 0.0) {
        let amount = grain((input.position.xy - 0.5) / max(post.finish.y, 0.1), post.time.y);
        let lum = clamp(dot(color, LUMA), 0.0, 1.0);
        color += amount * post.finish.x * 0.35 * sqrt(lum * (1.0 - lum));
    }
    color = clamp(color, vec3<f32>(0.0), vec3<f32>(1.0));
    if (post.options.x > 0.5) {
        color = select(color * 12.92, 1.055 * pow(color, vec3<f32>(1.0/2.4)) - 0.055,
                       color > vec3<f32>(0.0031308));
    }
    return vec4<f32>(color, 1.0);
}
