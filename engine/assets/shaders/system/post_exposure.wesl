import falx::post_common::{LUMA, Screen, fullscreen_vertex};

@shader(domain(post_process), hidden)
struct ExposureParams {
    exposure: vec4<f32>, // ev, low_percent, high_percent, is_auto
    adapt: vec4<f32>,    // min_ev, max_ev, speed_up, speed_down
    timing: vec4<f32>,   // dt, valid_adapt, 0, 0
};

@group(0) @binding(0) var<uniform> params: ExposureParams;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var aux: texture_2d<f32>;

const LOG_MIN: f32 = -15.0;
const BIN_EV: f32 = 0.5;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

@pass(role(post_histogram), vertex(vertex_main), cull(none), depth_write(false))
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

@pass(role(post_adapt), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_adapt(input: Screen) -> @location(0) vec4<f32> {
    var total = 0.0;
    for (var i = 0; i < 64; i++) {
        total += textureLoad(src, vec2<i32>(i, 0), 0).r;
    }
    let cut = total * params.exposure.yz * 0.01;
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
    let valid = params.timing.y > 0.5 && old_gain > 0.0;
    let previous = log2(max(old_gain, 1.0 / 65536.0));
    var ev = select(0.0, previous, valid);
    if (kept > 0.0) {
        let goal = clamp(log2(0.18) - log_sum / kept, params.adapt.x, params.adapt.y);
        let change = max(params.timing.x, 0.0) * params.adapt.zw;
        ev = select(goal, previous + clamp(goal - previous, -change.y, change.x), valid);
    }
    ev = clamp(ev, params.adapt.x, params.adapt.y);
    return vec4<f32>(min(65504.0, exp2(ev)), ev, 0.0, 1.0);
}
