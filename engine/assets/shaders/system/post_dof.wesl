import falx::post_common::{Screen, fullscreen_vertex, pixel_coord, depth_at, view_depth};

@shader(domain(post_process), hidden)
struct DofParams {
    inv_vp: mat4x4<f32>,
    size: vec4<f32>, // width, height, near, far
    dof: vec4<f32>,  // focal_length_mm, focus_distance_m, aperture_fstop, max_blur_px
};

@group(0) @binding(0) var<uniform> params: DofParams;
@group(0) @binding(1) var post_sampler: sampler;
@group(0) @binding(2) var src: texture_2d<f32>;
@group(0) @binding(3) var depth_tex: texture_depth_2d;
@group(0) @binding(4) var aux: texture_2d<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

fn coc(z: f32) -> f32 {
    let f = params.dof.x * 0.001;
    let focus = params.dof.y;
    let aperture = max(params.dof.z, 0.001);
    let radius = f * f * (1.0 - focus / max(z, 1e-5)) / (aperture * max(focus - f, 1e-5));
    return clamp(radius * params.size.x / 0.072, -params.dof.w, params.dof.w);
}

@pass(role(post_lens), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_lens(input: Screen) -> @location(0) vec4<f32> {
    let origin = vec2<i32>(input.position.xy) * 2;
    var sum = vec4<f32>(0.0);
    var nearest = 65504.0;
    var average = 0.0;
    for (var i = 0; i < 4; i++) {
        let q = min(origin + vec2<i32>(i & 1, i >> 1), vec2<i32>(params.size.xy) - 1);
        let r = coc(view_depth(depth_at(depth_tex, q, params.size.xy), params.inv_vp, params.size.zw));
        let c = textureLoad(src, q, 0).rgb;
        let weight = 1.0 / (1.0 + 0.018 * max(c.x, max(c.y, c.z)));
        sum += vec4<f32>(c * weight, weight);
        nearest = min(nearest, r);
        average += 0.25 * r;
    }
    return vec4<f32>(sum.rgb / max(sum.w, 1e-5), select(average, nearest, nearest < -1.25));
}

@pass(role(post_bokeh), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_bokeh(input: Screen) -> @location(0) vec4<f32> {
    let p = vec2<i32>(input.position.xy);
    let centre = textureLoad(src, p, 0);
    let radius = centre.w;
    let dim = vec2<i32>(textureDimensions(src));
    var reach = abs(radius);
    var axis = vec2<f32>(1.0, 0.0);
    for (var i = 0; i < 8; i++) {
        let offset = axis * max(1.0, min(4.0, params.dof.w * 0.25));
        let q = clamp(p + vec2<i32>(round(offset)), vec2<i32>(0), dim - 1);
        reach = max(reach, -textureLoad(src, q, 0).w);
        axis = vec2<f32>(axis.x - axis.y, axis.x + axis.y) * 0.70710678;
    }
    if (reach < 0.6) { return vec4<f32>(centre.rgb, 0.0); }
    let taps = clamp(i32(ceil(reach * 4.0)), 16, 72);
    let texel = 0.5 / vec2<f32>(dim);
    var dir = vec2<f32>(1.0, 0.0);
    var far_sum = vec4<f32>(centre.rgb, 1.0);
    var near_sum = vec4<f32>(0.0);
    for (var i = 0; i < taps; i++) {
        let r = reach * sqrt((f32(i) + 0.5) / f32(taps));
        let sample_uv = input.uv + dir * r * texel;
        let tap = textureSampleLevel(src, post_sampler, sample_uv, 0.0);
        let light = vec4<f32>(tap.rgb, 1.0);
        let far = smoothstep(r - 1.0, r + 1.0, min(tap.w, radius));
        let front = smoothstep(r - 1.0, r + 1.0, -tap.w);
        far_sum += light * far * smoothstep(0.0, 1.0, tap.w);
        near_sum += light * front * smoothstep(0.0, 1.0, -tap.w);
        dir = dir * -0.73736888 + vec2<f32>(-dir.y, dir.x) * 0.67549029;
    }
    let far_color = far_sum.rgb / far_sum.w;
    let near_color = near_sum.rgb / max(1e-5, near_sum.w);
    let coverage = min(1.0, 1.4 * near_sum.w / f32(taps));
    return vec4<f32>(mix(far_color, near_color, coverage), coverage);
}

@pass(role(post_dof), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_dof(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel_coord(input.uv, params.size.xy);
    let focus = textureLoad(src, p, 0).rgb;
    let r = coc(view_depth(depth_at(depth_tex, p, params.size.xy), params.inv_vp, params.size.zw));
    let half_pixel = 0.5 / vec2<f32>(textureDimensions(aux));
    var disk = textureSampleLevel(aux, post_sampler, input.uv, 0.0) * 0.5;
    let diag = half_pixel * vec2<f32>(-1.0, 1.0);
    disk += textureSampleLevel(aux, post_sampler, input.uv + half_pixel, 0.0) * 0.125;
    disk += textureSampleLevel(aux, post_sampler, input.uv - half_pixel, 0.0) * 0.125;
    disk += textureSampleLevel(aux, post_sampler, input.uv + diag, 0.0) * 0.125;
    disk += textureSampleLevel(aux, post_sampler, input.uv - diag, 0.0) * 0.125;
    let weight = max(smoothstep(0.45, 2.8, abs(r)), smoothstep(0.12, 0.8, disk.w));
    return vec4<f32>(mix(focus, disk.rgb, weight), 1.0);
}
