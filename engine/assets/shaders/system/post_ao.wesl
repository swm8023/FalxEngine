import falx::post_common::{
    PI, Screen, fullscreen_vertex, pixel_coord, depth_at, view_depth, unproject,
    safe_unit, noise, oct_encode, oct_decode,
};

@shader(domain(post_process), hidden)
struct AoParams {
    inv_vp: mat4x4<f32>,
    eye: vec4<f32>,      // world position, unused
    size: vec4<f32>,     // width, height, near, far
    ao: vec4<f32>,       // strength, world radius, full resolution, 0
    temporal: vec4<f32>, // frame, taa_enabled, 0, 0
};

@group(0) @binding(0) var<uniform> params: AoParams;
@group(0) @binding(1) var depth_tex: texture_depth_2d;
@group(0) @binding(2) var src: texture_2d<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

fn slope(p: vec2<i32>, axis: vec2<i32>, d: f32) -> f32 {
    let a = d - depth_at(depth_tex, p - axis, params.size.xy);
    let b = depth_at(depth_tex, p + axis, params.size.xy) - d;
    return select(b, a, abs(a) < abs(b));
}

struct DepthFrame {
    origin: vec3<f32>,
    v: vec3<f32>,
    n: vec3<f32>,
    grad: vec2<f32>,
    uv: vec2<f32>,
    center_w: f32,
    parallel: bool,
};

fn depth_frame(p: vec2<i32>, d: f32) -> DepthFrame {
    let uv = (vec2<f32>(p) + 0.5) / params.size.xy;
    let center = params.inv_vp * vec4<f32>((uv - 0.5) * vec2<f32>(2.0, -2.0), d, 1.0);
    let center_w = max(center.w, 1e-8);
    let origin = center.xyz / center_w;
    let parallel = params.inv_vp[2].w == 0.0;
    let v = safe_unit(select(params.eye.xyz - origin, -params.inv_vp[2].xyz, parallel));
    let grad = vec2<f32>(slope(p, vec2<i32>(1, 0), d), slope(p, vec2<i32>(0, 1), d));
    let ux = vec2<f32>(1.0 / params.size.x, 0.0);
    let uy = vec2<f32>(0.0, 1.0 / params.size.y);
    let dx = unproject(uv + ux, clamp(d + grad.x, 0.0, 1.0), params.inv_vp) - origin;
    let dy = unproject(uv + uy, clamp(d + grad.y, 0.0, 1.0), params.inv_vp) - origin;
    let raw_n = safe_unit(cross(dy, dx));
    let n = select(raw_n, -raw_n, dot(raw_n, v) < 0.0);
    return DepthFrame(origin, v, n, grad, uv, center_w, parallel);
}

fn ao_column(c: vec4<f32>, origin: vec3<f32>) -> vec4<f32> {
    return vec4<f32>(c.xyz - origin * c.w, c.w);
}

fn ao_slice(horizons: vec2<f32>, proj: vec2<f32>, v: vec3<f32>, tangent: vec3<f32>) -> vec4<f32> {
    let c = clamp(horizons, vec2<f32>(-1.0), vec2<f32>(1.0));
    let sin2 = max(vec2<f32>(0.0), 1.0 - c * c);
    let s = sqrt(sin2);
    let a = acos(c) - c * s;
    let vis = 0.5 * (proj.x * (sin2.x + sin2.y) + proj.y * (a.y - a.x));
    let c3 = c * c * c;
    let s3 = s * sin2;
    let bv = (proj.x * (2.0 - c3.x - c3.y) + proj.y * (s3.y - s3.x)) * (1.0 / 3.0);
    let bt = (proj.x * (s3.y - s3.x) + proj.y * (4.0 - 3.0 * (c.x + c.y) + c3.x + c3.y)) * (1.0 / 3.0);
    return vec4<f32>(vis, bv * v + bt * tangent);
}

@pass(role(post_ao), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_ao(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel_coord(input.uv, params.size.xy);
    let d = depth_at(depth_tex, p, params.size.xy);
    let z = view_depth(d, params.inv_vp, params.size.zw);
    if (d >= 1.0) { return vec4<f32>(1.0, min(z, 65504.0), 0.0, 0.0); }
    let frame = depth_frame(p, d);
    let origin = frame.origin;
    let v = frame.v;
    let n = frame.n;
    let uv = frame.uv;
    let uy = vec2<f32>(0.0, 1.0 / params.size.y);
    let scale = max(1e-6, length(unproject(uv + uy, d, params.inv_vp) - origin));
    let radius = clamp(params.ao.y / scale, 1.0, params.size.y * 0.25);
    let inv_radius2 = 1.0 / max(1e-7, params.ao.y * params.ao.y);
    let du = ao_column(params.inv_vp[0], origin) * (2.0 / params.size.x);
    let dv = ao_column(params.inv_vp[1], origin) * (-2.0 / params.size.y);
    let dd = ao_column(params.inv_vp[2], origin);
    let bounds = vec2<i32>(params.size.xy) - 1;
    let sample_px = floor(input.position.xy);
    let taa_phase = select(0.0, fract(params.temporal.x * 0.61803399), params.temporal.y > 0.5);
    let seed = fract(noise(sample_px) + taa_phase);
    let slices = select(3, 4, params.ao.z > 0.5);
    var visibility = 0.0;
    var bent_sum = vec3<f32>(0.0);
    for (var slice = 0; slice < slices; slice++) {
        let theta = PI * (f32(slice) + seed) / f32(slices);
        let axis = vec2<f32>(cos(theta), sin(theta));
        let ray = unproject(uv + axis / params.size.xy, d, params.inv_vp) - origin;
        let tangent = safe_unit(ray - dot(ray, v) * v);
        let proj = vec2<f32>(max(dot(n, v), 0.0001), dot(n, tangent));
        let baseline = vec2<f32>(proj.y, -proj.y) * inverseSqrt(dot(proj, proj));
        let phase = fract(noise(sample_px + vec2<f32>(17.0, 31.0)) + taa_phase * 0.75487767 + 0.37 * f32(slice));
        var horizon = baseline;
        for (var s = 0; s < 5; s++) {
            let t = (f32(s) + phase) / 5.0;
            let offset_px = round(axis * (1.0 + t * t * radius));
            let lo = p - vec2<i32>(offset_px);
            let hi = p + vec2<i32>(offset_px);
            let q0 = clamp(lo, vec2<i32>(0), bounds);
            let q1 = clamp(hi, vec2<i32>(0), bounds);
            let depths = vec2<f32>(textureLoad(depth_tex, q0, 0), textureLoad(depth_tex, q1, 0));
            let shift = du * offset_px.x + dv * offset_px.y;
            let a = dd * (depths.x - d) - shift;
            let b = dd * (depths.y - d) + shift;
            let w = max(frame.center_w + vec2<f32>(a.w, b.w), vec2<f32>(1e-8));
            let w2 = w * w;
            let r2 = max(vec2<f32>(dot(a.xyz, a.xyz), dot(b.xyz, b.xyz)), 1e-12 * w2);
            let cos_h = vec2<f32>(dot(a.xyz, v), dot(b.xyz, v)) * inverseSqrt(r2) - 0.035;
            let weight = 1.0 - smoothstep(vec2<f32>(0.15), vec2<f32>(1.0), r2 * inv_radius2 / w2);
            let inside = vec2<bool>(all(lo == q0), all(hi == q1));
            horizon = max(horizon, select(baseline, mix(baseline, cos_h, weight), inside));
        }
        let slice_res = ao_slice(horizon, proj, v, tangent);
        visibility += slice_res.x;
        bent_sum += slice_res.yzw;
    }
    let bent = select(n, safe_unit(bent_sum), dot(bent_sum, bent_sum) > 1e-8);
    return vec4<f32>(clamp(visibility / f32(slices), 0.0, 1.0), min(z, 65504.0), oct_encode(bent));
}

@pass(role(post_denoise), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_denoise(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel_coord(input.uv, params.size.xy);
    let depth = depth_at(depth_tex, p, params.size.xy);
    if (depth >= 1.0) { return vec4<f32>(1.0, 0.0, 0.0, 0.0); }
    let z = view_depth(depth, params.inv_vp, params.size.zw);
    let frame = depth_frame(p, depth);
    let dz = frame.grad * select(
        z * z * (1.0 / params.size.z - 1.0 / params.size.w),
        params.size.w - params.size.z,
        frame.parallel,
    );
    let dim = vec2<i32>(textureDimensions(src));
    let coord = input.uv * vec2<f32>(dim);
    let center = vec2<i32>(coord);
    var ao_sum = 0.0;
    var bent_sum = vec3<f32>(0.0);
    var weight_sum = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(center + vec2<i32>(x, y), vec2<i32>(0), dim - 1);
            let a = textureLoad(src, q, 0);
            let delta = vec2<f32>(q) + 0.5 - coord;
            var q_center = vec2<f32>(q) + 0.5;
            if (params.ao.z <= 0.5) {
                q_center = vec2<f32>(pixel_coord(q_center / vec2<f32>(dim), params.size.xy)) + 0.5;
            }
            let reproj = a.y + dot(dz, input.position.xy - q_center);
            let diff = abs(z - reproj) / max(0.007 * z, 0.003);
            let w = exp2(-dot(delta, delta) - diff * diff);
            ao_sum += a.x * w;
            bent_sum += oct_decode(a.zw) * w;
            weight_sum += w;
        }
    }
    let ao = select(1.0, ao_sum / max(weight_sum, 1e-5), weight_sum > 1e-5);
    let bent_filtered = select(
        frame.n,
        safe_unit(bent_sum),
        weight_sum > 1e-5 && dot(bent_sum, bent_sum) > 1e-8,
    );
    let strength = clamp(params.ao.x, 0.0, 1.0);
    let blended = mix(frame.n, bent_filtered, strength);
    let bent_final = select(frame.n, safe_unit(blended), dot(blended, blended) > 1e-8);
    return vec4<f32>(mix(1.0, ao, strength), bent_final);
}
