// Falx Shader 2.0 Independent Screen-Space Reflection Pass (`SsrFeature`).
//
// Uses 2A multi-group layout:
// - `@group(0)` shared camera `View` uniform (`falx::scene_common::view`)
// - `@group(1)` pass-private SSR params, GBuffer normals/roughness/metadata, depth, velocity,
//   previous HDR frame history, and linear clamp sampler.
//
// Two roles:
// - `post_ssr_trace`: traces glossy screen-space reflection rays (half-res by default, full-res
//   when `RenderQualitySettings::ssr_full_res == true`) into `SsrRaw` (`Rgba16Float`).
// - `post_ssr_denoise`: depth/normal-aware bilateral filter + upsample into full-res `ScreenSsr`
//   (`Rgba16Float`: `rgb = reflected radiance, a = confidence`).

import falx::scene_common::view;
import falx::gbuffer::{
    SHADING_MODEL_UNLIT, oct_unpack_unorm, unpack_gbuffer_c, reconstruct_geom_normal,
};
import falx::shading::unit_vector;
import falx::post_common::{Screen, fullscreen_vertex, pixel_coord, depth_at, view_depth};

@shader(domain(post_process), hidden)
struct SsrParams {
    inv_vp: mat4x4<f32>,
    size: vec4<f32>, // full_width, full_height, near, far
    ssr: vec4<f32>,  // full_res (0/1), strength, reach, frame_phase
};

@group(1) @binding(0) var<uniform> params: SsrParams;
@group(1) @binding(1) var gb_a: texture_2d<f32>;
@group(1) @binding(2) var gb_c: texture_2d<f32>;
@group(1) @binding(3) var depth_tex: texture_depth_2d;
@group(1) @binding(4) var velocity: texture_2d<f32>;
@group(1) @binding(5) var history: texture_2d<f32>;
@group(1) @binding(6) var post_sampler: sampler;
@group(1) @binding(7) var ssr_raw: texture_2d<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

fn screen_reflection(
    p: vec3<f32>,
    n: vec3<f32>,
    r: vec3<f32>,
    roughness: f32,
    receiver: vec2<i32>,
) -> vec4<f32> {
    let miss = vec4<f32>(0.0);
    let fade = (1.0 - smoothstep(0.14, 0.46, roughness)) * view.reflection.w;
    if (fade <= 0.0 || dot(n, r) < 0.005) {
        return miss;
    }
    let dimensions = vec2<f32>(textureDimensions(depth_tex));
    let near = view.reflection.x;
    let far = view.reflection.y;
    let reach = view.reflection.z;
    let start = view.view_projection * vec4<f32>(p, 1.0);
    let bias = clamp(start.w * 0.0011, 0.0012, 0.014);
    let origin = start + view.view_projection * vec4<f32>(n * bias, 0.0);
    let direction = view.view_projection * vec4<f32>(r, 0.0);
    // Clip the last stride to the viewport instead of losing an in-bounds
    // crossing. Stay 1/128 pixel inside to guard against projection roundoff.
    let limit = vec2<f32>(1.0) - vec2<f32>(1.0 / 64.0) / dimensions;
    let side = sign(direction.xy * origin.w - origin.xy * direction.w);
    let travel = (origin.w * limit - side * origin.xy)
        / max(side * direction.xy - direction.w * limit, vec2<f32>(1e-7));
    let end_t = min(reach, min(travel.x, travel.y));
    if (end_t <= 0.0) {
        return miss;
    }
    var last_t = 0.0;
    var low = 0.0;
    var high = 0.0;
    var residual = 0.0;
    var found = false;
    var uv = vec2<f32>(0.0);
    let stride = max(0.006, min(0.036, 0.0035 * start.w));
    let depth_end = vec2<i32>(dimensions) - 1;
    for (var i = 0; i < 26; i += 2) {
        let t0 = min(end_t, last_t * 1.258 + stride);
        let t1 = min(end_t, t0 * 1.258 + stride);
        let c0 = origin + direction * t0;
        let c1 = origin + direction * t1;
        let uv0 = c0.xy / max(c0.w, near) * vec2<f32>(0.5, -0.5) + 0.5;
        let uv1 = c1.xy / max(c1.w, near) * vec2<f32>(0.5, -0.5) + 0.5;
        let p0 = clamp(vec2<i32>(uv0 * dimensions), vec2<i32>(0), depth_end);
        let p1 = clamp(vec2<i32>(uv1 * dimensions), vec2<i32>(0), depth_end);
        let d0 = textureLoad(depth_tex, p0, 0);
        let d1 = textureLoad(depth_tex, p1, 0);
        let s0 = c0.w - near * far / mix(far, near, d0);
        let s1 = c1.w - near * far / mix(far, near, d1);
        if (c0.w <= near || any(abs(uv0 - 0.5) >= vec2<f32>(0.5))) {
            return miss;
        }
        // Subpixel steps can still read the receiver's own depth.
        let first = s0 > bias && any(p0 != receiver);
        if (!first && (t0 >= end_t || c1.w <= near || any(abs(uv1 - 0.5) >= vec2<f32>(0.5)))) {
            return miss;
        }
        if (first || (s1 > bias && any(p1 != receiver))) {
            low = select(t0, last_t, first);
            high = select(t1, t0, first);
            // Coarse overshoot can exceed the thickness cap even on a flat
            // wall. Reject large discontinuities now, apply the cap after refinement.
            residual = select(s1, s0, first);
            if (residual >= max(1.75 * (high - low), 0.042)) {
                return miss;
            }
            uv = select(uv1, uv0, first);
            found = true;
            break;
        }
        if (t1 >= end_t || t1 * roughness * roughness >= 0.17) {
            return miss;
        }
        last_t = t1;
    }
    if (!found) {
        return miss;
    }
    let coarse_edge = min(uv, vec2<f32>(1.0) - uv);
    // A clipped endpoint describes the viewport, not the hit's overshoot.
    // Fade out that correction over the last stride to avoid a second edge ramp.
    let coarse_weight = smoothstep(0.0, high - low, end_t - high);
    for (var i = 0; i < 4; i++) {
        let mid = (low + high) * 0.5;
        let clip = origin + direction * mid;
        let q = clip.xy / clip.w * vec2<f32>(0.5, -0.5) + 0.5;
        let pixel = clamp(vec2<i32>(q * dimensions), vec2<i32>(0), depth_end);
        let depth = textureLoad(depth_tex, pixel, 0);
        let difference = clip.w - near * far / mix(far, near, depth);
        if (difference > bias && any(pixel != receiver)) {
            residual = difference;
            uv = q;
            high = mid;
        } else {
            low = mid;
        }
    }
    if (residual >= clamp(1.75 * (high - low), 0.042, 0.38)
        || high * roughness * roughness >= 0.17 || high <= bias * 1.8 || high >= reach) {
        return miss;
    }
    let mv = textureLoad(velocity, clamp(vec2<i32>(uv * dimensions), vec2<i32>(0), depth_end), 0);
    let old_uv = uv - mv.xy;
    let old_edge = min(old_uv, vec2<f32>(1.0) - old_uv);
    let hit_edge = min(uv, vec2<f32>(1.0) - uv);
    let both = min(old_edge, hit_edge);
    let outward = saturate((old_edge - hit_edge) * dimensions - vec2<f32>(1.0));
    let inside_band = vec2<f32>(1.0) - smoothstep(vec2<f32>(0.0), vec2<f32>(0.048), hit_edge);
    let gap = (both - min(both, coarse_edge)) * coarse_weight;
    let swept = min(gap, saturate(old_edge - hit_edge - gap));
    let band_t = saturate(hit_edge * (1.0 / 0.048));
    let midpoint = 2.0 * band_t * (vec2<f32>(1.0) - band_t);
    let edge = both - outward * (gap * inside_band + swept * (midpoint - inside_band));
    if (mv.w < 0.5 || mv.z <= 0.0 || min(edge.x, edge.y) <= 0.0) {
        return miss;
    }
    let previous = textureLoad(history, clamp(vec2<i32>(old_uv * dimensions), vec2<i32>(0), depth_end), 0);
    let error = abs(mv.z - previous.a) / max(0.02, mv.z);
    if (error > 0.05) {
        return miss;
    }
    let confidence = fade * smoothstep(0.0, 0.048, min(edge.x, edge.y))
        * (1.0 - smoothstep(0.008, 0.05, error))
        * (1.0 - smoothstep(reach * 0.35, reach, high))
        * (1.0 - smoothstep(0.02, 0.17, high * roughness * roughness))
        * smoothstep(bias * 1.8, bias * 8.0, high);
    let radius = clamp(high * roughness * roughness * 0.14 / max(0.1, mv.z), 0.0, 0.0075);
    let pixel_r = vec2<f32>(dimensions.y / dimensions.x, 1.0) * radius;
    var total = textureSampleLevel(history, post_sampler, old_uv, 0.0).rgb * 2.0;
    var weight = 2.0;
    for (var i = 0; i < 4; i++) {
        let delta = select(vec2<f32>(pixel_r.x, 0.0), vec2<f32>(0.0, pixel_r.y), i >= 2);
        let q = old_uv + delta * select(-1.0, 1.0, (i & 1) != 0);
        let tap = textureSampleLevel(history, post_sampler, q, 0.0);
        let w = 1.0 - smoothstep(0.02, 0.11, abs(mv.z - tap.a) / max(0.02, mv.z));
        total += tap.rgb * w;
        weight += w;
    }
    return vec4<f32>(min(max(total / weight, vec3<f32>(0.0)), vec3<f32>(18.0)), confidence);
}

fn glossy_trace(
    p: vec3<f32>,
    n: vec3<f32>,
    r: vec3<f32>,
    roughness: f32,
    pixel: vec2<f32>,
    receiver: vec2<i32>,
) -> vec4<f32> {
    if (roughness < 0.09) {
        return screen_reflection(p, n, r, roughness, receiver);
    }
    if (roughness >= 0.46) {
        return vec4<f32>(0.0);
    }
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(r.y) > 0.98);
    let u = unit_vector(cross(r, up));
    let v = cross(r, u);
    let seed = fract(52.982 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
    let phase = 6.283185 * fract(seed + view.eye.w + params.ssr.w);
    var offset = vec2<f32>(cos(phase), sin(phase));
    let turn = mat2x2<f32>(vec2<f32>(-0.5, 0.8660254), vec2<f32>(-0.8660254, -0.5));
    var sum = vec4<f32>(0.0);
    for (var i = 0; i < 3; i++) {
        let width = (0.34 + 0.59 * f32(i)) * roughness * roughness;
        let ray = unit_vector(r + (offset.x * u + offset.y * v) * width);
        let res = screen_reflection(p, n, ray, roughness, receiver);
        sum += vec4<f32>(res.rgb, 1.0) * res.w;
        offset = turn * offset;
    }
    return vec4<f32>(sum.rgb / max(0.0001, sum.w), sum.w / 3.0);
}

@pass(role(post_ssr_trace), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_ssr_trace(input: Screen) -> @location(0) vec4<f32> {
    if (view.reflection.w <= 0.0) {
        return vec4<f32>(0.0);
    }
    let full_size = params.size.xy;
    let coord = pixel_coord(input.uv, full_size);
    let depth = textureLoad(depth_tex, coord, 0);
    if (depth >= 1.0) {
        return vec4<f32>(0.0);
    }
    let c = unpack_gbuffer_c(textureLoad(gb_c, coord, 0));
    if (c.shading_model == SHADING_MODEL_UNLIT) {
        return vec4<f32>(0.0);
    }
    let ga = textureLoad(gb_a, coord, 0);
    let roughness = ga.b;
    if (roughness >= 0.46) {
        return vec4<f32>(0.0);
    }
    let n = oct_unpack_unorm(ga.rg);
    let full_dims = vec2<i32>(full_size);
    let uv = (vec2<f32>(coord) + 0.5) / full_size;
    let ndc = uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
    let p = params.inv_vp * vec4<f32>(ndc, depth, 1.0);
    let world = p.xyz / p.w;
    let rows = transpose(view.view_projection);
    let v = unit_vector(select(view.eye.xyz - world, -rows[2].xyz, all(rows[3].xyz == vec3<f32>(0.0))));
    let geom_n = reconstruct_geom_normal(depth_tex, coord, full_dims, params.inv_vp, world, depth, v, n);
    let reflected = reflect(-v, n);
    return glossy_trace(world, geom_n, reflected, roughness, floor(input.position.xy), coord);
}

@pass(role(post_ssr_denoise), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_ssr_denoise(input: Screen) -> @location(0) vec4<f32> {
    if (view.reflection.w <= 0.0) {
        return vec4<f32>(0.0);
    }
    let full_size = params.size.xy;
    let p = pixel_coord(input.uv, full_size);
    let depth = depth_at(depth_tex, p, full_size);
    if (depth >= 1.0) {
        return vec4<f32>(0.0);
    }
    let ga = textureLoad(gb_a, p, 0);
    let roughness = ga.b;
    if (roughness >= 0.46) {
        return vec4<f32>(0.0);
    }
    let n = oct_unpack_unorm(ga.rg);
    let z = view_depth(depth, params.inv_vp, view.reflection.xy);
    let dim = vec2<i32>(textureDimensions(ssr_raw));
    let coord = input.uv * vec2<f32>(dim);
    let center = vec2<i32>(coord);
    let full_res = params.ssr.x > 0.5;
    let spatial_scale = mix(0.55, 1.35, saturate(roughness / 0.46));
    let inv_spatial2 = 1.0 / (spatial_scale * spatial_scale);

    var color_sum = vec3<f32>(0.0);
    var conf_sum = 0.0;
    var weight_sum = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = clamp(center + vec2<i32>(x, y), vec2<i32>(0), dim - 1);
            let tap = textureLoad(ssr_raw, q, 0);
            let qp = select(
                pixel_coord((vec2<f32>(q) + 0.5) / vec2<f32>(dim), full_size),
                q,
                full_res,
            );
            let qd = depth_at(depth_tex, qp, full_size);
            if (qd >= 1.0) {
                continue;
            }
            let qz = view_depth(qd, params.inv_vp, view.reflection.xy);
            let qn = oct_unpack_unorm(textureLoad(gb_a, qp, 0).rg);
            let delta = vec2<f32>(q) + 0.5 - coord;
            let dz = abs(z - qz) / max(0.015 * z, 0.005);
            let w_n = pow(max(dot(n, qn), 0.0), 8.0);
            let w = exp2(-dot(delta, delta) * inv_spatial2 - dz * dz) * w_n;
            color_sum += tap.rgb * (tap.a * w);
            conf_sum += tap.a * w;
            weight_sum += w;
        }
    }
    if (weight_sum <= 1e-5 || conf_sum <= 1e-5) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(color_sum / conf_sum, clamp(conf_sum / weight_sum, 0.0, 1.0));
}
