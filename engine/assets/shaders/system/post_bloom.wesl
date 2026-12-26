import falx::post_common::{PI, Screen, fullscreen_vertex, in_screen, extract_light};

@shader(domain(post_process), hidden)
@keyword
override ENABLE_FLARE: bool = false;

struct BloomParams {
    size_gain: vec4<f32>,  // width, height, base_gain, use_auto_exposure
    bloom: vec4<f32>,      // intensity, threshold, knee, radius
    flare: vec4<f32>,      // threshold, intensity, size, 0
    flare_tint: vec4<f32>, // rgb, 1
};

@group(0) @binding(0) var<uniform> params: BloomParams;
@group(0) @binding(1) var post_sampler: sampler;
@group(0) @binding(2) var src: texture_2d<f32>;
@group(0) @binding(3) var aux: texture_2d<f32>;
@group(0) @binding(4) var auto_tex: texture_2d<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

fn sample_src(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(src, post_sampler, uv, 0.0).rgb;
}

fn tent(uv: vec2<f32>, radius: f32) -> vec3<f32> {
    let step_uv = vec2<f32>(radius) / vec2<f32>(textureDimensions(src));
    let x = vec2<f32>(step_uv.x, 0.0);
    let y = vec2<f32>(0.0, step_uv.y);
    let edges = sample_src(uv + x) + sample_src(uv - x) + sample_src(uv + y) + sample_src(uv - y);
    let corners = sample_src(uv + x + y) + sample_src(uv - x - y)
        + sample_src(uv + x - y) + sample_src(uv - x + y);
    return (4.0 * sample_src(uv) + 2.0 * edges + corners) / 16.0;
}

@pass(role(post_bright), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_bright(input: Screen) -> @location(0) vec4<f32> {
    let adapted = textureLoad(auto_tex, vec2<i32>(0), 0).r;
    let gain = params.size_gain.z * select(1.0, adapted, params.size_gain.w > 0.5);
    let uv = input.uv;
    var color = vec3<f32>(0.0);
    if (params.bloom.x > 0.0) {
        for (var i = 0; i < 4; i++) {
            let corner = vec2<f32>(f32(i & 1), f32(i >> 1u)) - 0.5;
            let rgb = max(sample_src(uv + corner / params.size_gain.xy) * gain, vec3<f32>(0.0));
            color += extract_light(rgb, params.bloom.y, params.bloom.z) * (0.25 * params.bloom.x);
        }
    }
    if (ENABLE_FLARE) {
        if (params.flare.y > 0.0) {
            let v = uv - 0.5;
            let disc = params.flare.z * 3.0 / params.size_gain.xy;
            var ghosts = vec3<f32>(0.0);
            for (var i = 0; i < 3; i++) {
                let center = vec2<f32>(0.5) - v * (0.72 + f32(i) * 0.63);
                let falloff = clamp(1.0 - 3.0 * dot(center - 0.5, center - 0.5), 0.0, 1.0);
                if (falloff > 0.0) {
                    for (var t = 0; t < 7; t++) {
                        let phase = PI * f32(t) / 3.0;
                        let q = center + vec2<f32>(cos(phase), sin(phase)) * disc * select(1.0, 0.0, t == 6);
                        if (in_screen(q)) {
                            let rgb = max(sample_src(q) * gain, vec3<f32>(0.0));
                            ghosts += extract_light(rgb, params.flare.x, 0.0) * (falloff / 21.0);
                        }
                    }
                }
            }
            color += ghosts * params.flare_tint.rgb * params.flare.y;
        }
    }
    return vec4<f32>(min(color, vec3<f32>(65504.0)), 1.0);
}

@pass(role(post_down), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_down(input: Screen) -> @location(0) vec4<f32> {
    return vec4<f32>(tent(input.uv, 1.0), 1.0);
}

@pass(role(post_up), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_up(input: Screen) -> @location(0) vec4<f32> {
    let fine = textureSampleLevel(aux, post_sampler, input.uv, 0.0).rgb;
    let radius = select(1.0, params.bloom.w, params.bloom.x > 0.0);
    let coarse = tent(input.uv, 0.5 + 0.4 * radius);
    let spread = 1.0 - exp2(-1.3 * radius);
    return vec4<f32>(mix(fine, coarse, spread), 1.0);
}
