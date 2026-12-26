import falx::post_common::{Screen, fullscreen_vertex, log_luma};

@shader(domain(post_process), hidden)
struct LocalExposureParams {
    size: vec4<f32>,     // width, height, 0, 0
    local_ev: vec4<f32>, // highlight_contrast, shadow_contrast, detail, radius
    exposure: vec4<f32>, // base_gain, use_auto_exposure, 0, 0
};

@group(0) @binding(0) var<uniform> params: LocalExposureParams;
@group(0) @binding(1) var post_sampler: sampler;
@group(0) @binding(2) var src: texture_2d<f32>;
@group(0) @binding(3) var auto_tex: texture_2d<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

@pass(role(post_moments), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_moments(input: Screen) -> @location(0) vec4<f32> {
    let adapted = textureLoad(auto_tex, vec2<i32>(0), 0).r;
    let gain = params.exposure.x * select(1.0, adapted, params.exposure.y > 0.5);
    let start = vec2<i32>(input.position.xy) * 4;
    let limit = vec2<i32>(textureDimensions(src)) - 1;
    var sums = vec2<f32>(0.0);
    for (var i = 0; i < 16; i++) {
        let q = min(start + vec2<i32>(i & 3, i >> 2), limit);
        let y = log_luma(textureLoad(src, q, 0).rgb * gain);
        sums += vec2<f32>(y, y * y);
    }
    return vec4<f32>(sums / 16.0, 0.0, 1.0);
}

@pass(role(post_guided), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_guided(input: Screen) -> @location(0) vec4<f32> {
    let stride = max(params.size.y * params.local_ev.w * 0.0025, 3.0) / params.size.xy;
    var accum = vec3<f32>(0.0);
    for (var y = -4; y <= 4; y++) {
        for (var x = -4; x <= 4; x++) {
            let d = vec2<f32>(f32(x), f32(y));
            let w = exp2(-0.12 * dot(d, d));
            let sample_moments = textureSampleLevel(src, post_sampler, input.uv + d * stride, 0.0).rg;
            accum += vec3<f32>(sample_moments, 1.0) * w;
        }
    }
    let mean = accum.xy / accum.z;
    let variance = max(0.0, mean.y - mean.x * mean.x);
    let a = variance / (variance + 1.75);
    return vec4<f32>(a, (1.0 - a) * mean.x, 0.0, 1.0);
}
