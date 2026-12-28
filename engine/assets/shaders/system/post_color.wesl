import falx::shading::aces_filmic;
import falx::post_common::{LUMA, Screen, fullscreen_vertex, linear_to_srgb, log_luma};

@shader(domain(post_process), hidden)
@keyword
override FILMIC: bool = false;

@keyword
override OUTPUT_SRGB: bool = false;

struct ColorParams {
    size: vec4<f32>,       // width, height, 0, 0
    exposure: vec4<f32>,   // base_gain, use_auto_exposure, 0, 0
    lens: vec4<f32>,       // vignette, chromatic_strength, chromatic_start, 0
    wb: vec4<f32>,         // temperature, tint, 0, 0
    saturation: vec4<f32>,
    contrast: vec4<f32>,
    gamma: vec4<f32>,
    gain: vec4<f32>,
    offset: vec4<f32>,
    local_ev: vec4<f32>,   // highlight_contrast, shadow_contrast, detail, radius
};

struct FinalParams {
    size: vec4<f32>,   // width, height, 0, 0
    finish: vec4<f32>, // grain_strength, grain_size, sharpen_strength, sharpen_limit
    timing: vec4<f32>, // frame, 0, 0, 0
};

@group(0) @binding(0) var<uniform> color_params: ColorParams;
@group(0) @binding(1) var<uniform> final_params: FinalParams;
@group(0) @binding(2) var post_sampler: sampler;
@group(0) @binding(3) var src: texture_2d<f32>;
@group(0) @binding(4) var auto_tex: texture_2d<f32>;
@group(0) @binding(5) var glow: texture_2d<f32>;
@group(0) @binding(6) var aux: texture_2d<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

fn sample_src(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(src, post_sampler, uv, 0.0).rgb;
}

fn illuminant(kelvin: f32, tint: f32) -> vec3<f32> {
    let inv = 1000.0 / clamp(kelvin, 1500.0, 15000.0);
    let x = select(
        0.244063 + inv * (0.09911 + inv * (2.9678 - 4.607 * inv)),
        0.23704 + inv * (0.24748 + inv * (1.9018 - 2.0064 * inv)),
        kelvin > 7000.0,
    );
    let hot_x = 0.179910 + inv * (0.8776956 + inv * (-0.2343589 - 0.2661239 * inv));
    let warm_y = -0.20219683 + hot_x * (2.18555832 + hot_x * (-1.37418593 - 0.9549476 * hot_x));
    let blend = smoothstep(3500.0, 4500.0, kelvin);
    let xx = mix(hot_x, x, blend);
    let yy = mix(warm_y, -3.0 * x * x + 2.87 * x - 0.275, blend) + 0.055 * tint;
    let xyz = vec3<f32>(xx, yy, 1.0 - xx - yy) / max(yy, 0.01);
    return max(vec3<f32>(0.035), vec3<f32>(
        dot(xyz, vec3<f32>(0.8951, 0.2664, -0.1614)),
        dot(xyz, vec3<f32>(-0.7502, 1.7135, 0.0367)),
        dot(xyz, vec3<f32>(0.0389, -0.0685, 1.0296)),
    ));
}

fn white_balance(rgb: vec3<f32>, scale: vec3<f32>) -> vec3<f32> {
    let lms = scale * vec3<f32>(
        dot(rgb, vec3<f32>(0.4227253, 0.4913453, 0.0273579)),
        dot(rgb, vec3<f32>(0.0556998, 0.9615341, 0.0231838)),
        dot(rgb, vec3<f32>(0.0213826, 0.0876419, 0.9805081)),
    );
    return vec3<f32>(
        dot(lms, vec3<f32>(2.5380440, -1.2932769, -0.0402366)),
        dot(lms, vec3<f32>(-0.1460037, 1.1166483, -0.0223291)),
        dot(lms, vec3<f32>(-0.0422986, -0.0716073, 1.0227527)),
    );
}

fn local_gain(uv: vec2<f32>, rgb: vec3<f32>) -> f32 {
    if (color_params.local_ev.w <= 0.0) { return 1.0; }
    let y = log_luma(rgb);
    let d = max(color_params.size.y * color_params.local_ev.w * 0.0016, 2.0) / color_params.size.xy;
    var ab = textureSampleLevel(aux, post_sampler, uv, 0.0).rg * 4.0;
    ab += textureSampleLevel(aux, post_sampler, uv + d, 0.0).rg;
    ab += textureSampleLevel(aux, post_sampler, uv - d, 0.0).rg;
    ab += textureSampleLevel(aux, post_sampler, uv + vec2<f32>(d.x, -d.y), 0.0).rg;
    ab += textureSampleLevel(aux, post_sampler, uv + vec2<f32>(-d.x, d.y), 0.0).rg;
    let base = dot(ab, vec2<f32>(y, 1.0)) * 0.125;
    let zone = base * smoothstep(0.4, 2.5, abs(base));
    let slope = select(color_params.local_ev.y, color_params.local_ev.x, base > 0.0);
    let change = zone * (slope - 1.0) + (y - base) * (color_params.local_ev.z - 1.0);
    return exp2(clamp(change, -12.0, 12.0));
}

fn film_response(rgb: vec3<f32>) -> vec3<f32> {
    let inset = mat3x3<f32>(
        vec3<f32>(0.646061, 0.110262, 0.094917),
        vec3<f32>(0.251587, 0.773777, 0.173150),
        vec3<f32>(0.102352, 0.115961, 0.731933),
    );
    let outset = mat3x3<f32>(
        vec3<f32>(1.535549, -0.165695, -0.152498),
        vec3<f32>(-0.375186, 1.184614, -0.241727),
        vec3<f32>(-0.160363, -0.018919, 1.394225),
    );
    let stops = log2(max(inset * rgb, vec3<f32>(1e-6))) + 2.65;
    let bright = stops > vec3<f32>(0.0);
    let t = min(vec3<f32>(1.0), abs(stops) / select(vec3<f32>(7.14), vec3<f32>(5.86), bright));
    let a = select(vec3<f32>(0.428524), vec3<f32>(0.571476), bright);
    let b = select(vec3<f32>(-0.453581), vec3<f32>(0.067282), bright);
    let c = select(vec3<f32>(0.212461), vec3<f32>(-0.491375), bright);
    let d = select(vec3<f32>(-0.176092), vec3<f32>(1.313607), bright);
    let ramp = (a + t * (b + t * (c + t * d))) * (1.0 - t) * (1.0 - t);
    let film = select(ramp, 1.0 - ramp, bright);
    let linear = select(film / 12.92, pow((film + 0.055) / 1.055, vec3<f32>(2.4)), film > vec3<f32>(0.04045));
    return clamp(outset * linear, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn display_at(uv: vec2<f32>, exposure: f32, balance: vec3<f32>) -> vec3<f32> {
    var rgb = sample_src(uv) * exposure + textureSampleLevel(glow, post_sampler, uv, 0.0).rgb;
    rgb *= local_gain(uv, rgb);
    if (any(balance != vec3<f32>(1.0))) {
        rgb = white_balance(rgb, balance);
    }
    let neutral = vec3<f32>(dot(rgb, LUMA));
    rgb = mix(neutral, rgb, color_params.saturation.rgb * color_params.saturation.w);
    let contrast = color_params.contrast.rgb * color_params.contrast.w;
    let gamma = max(color_params.gamma.rgb * color_params.gamma.w, vec3<f32>(0.0001));
    let log_values = log2(max(rgb / 0.18, vec3<f32>(1e-12))) * contrast;
    let graded = exp2(clamp((log_values + log2(0.18)) / gamma, vec3<f32>(-80.0), vec3<f32>(16.0)));
    rgb = select(graded, vec3<f32>(0.0), (rgb <= vec3<f32>(0.0)) & (contrast > vec3<f32>(0.0)));
    rgb = rgb * color_params.gain.rgb * color_params.gain.w + color_params.offset.rgb + color_params.offset.w;
    if (FILMIC) {
        return film_response(max(rgb, vec3<f32>(0.0)));
    } else {
        return aces_filmic(max(rgb, vec3<f32>(0.0)));
    }
}

@pass(role(post_color), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_color(input: Screen) -> @location(0) vec4<f32> {
    var balance = vec3<f32>(1.0);
    if (color_params.wb.x != 6500.0 || color_params.wb.y != 0.0) {
        balance = illuminant(6500.0, 0.0) / illuminant(color_params.wb.x, color_params.wb.y);
    }
    let uv = input.uv;
    let adapted = textureLoad(auto_tex, vec2<i32>(0), 0).r;
    let exposure = color_params.exposure.x * select(1.0, adapted, color_params.exposure.y > 0.5);
    var display = display_at(uv, exposure, balance);
    let from_center = (uv - 0.5) * color_params.size.xy;
    let radius = 2.0 * length(from_center) / length(color_params.size.xy);
    if (color_params.lens.y > 0.0 && radius > color_params.lens.z) {
        let falloff = smoothstep(color_params.lens.z, max(color_params.lens.z + 0.0001, 1.0), radius);
        let offset = (uv - 0.5) * (color_params.lens.y * 0.005 * falloff);
        display.r = display_at(uv + offset, exposure, balance).r;
        display.b = display_at(uv - offset, exposure, balance).b;
    }
    display *= 1.0 - color_params.lens.x * smoothstep(0.18, 1.0, radius);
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

@pass(role(post_final), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_final(input: Screen) -> @location(0) vec4<f32> {
    let uv = input.uv;
    var color = sample_src(uv);
    if (final_params.finish.z > 0.0) {
        let x = vec2<f32>(1.0 / final_params.size.x, 0.0);
        let y = vec2<f32>(0.0, 1.0 / final_params.size.y);
        let neighbors = (sample_src(uv + x) + sample_src(uv - x) + sample_src(uv + y) + sample_src(uv - y)) * 0.25;
        let residual = final_params.finish.z * (color - neighbors);
        let limit = vec3<f32>(final_params.finish.w);
        color += clamp(residual, -limit, limit);
    }
    if (final_params.finish.x > 0.0) {
        let amount = grain((input.position.xy - 0.5) / max(final_params.finish.y, 0.1), final_params.timing.x);
        let lum = clamp(dot(color, LUMA), 0.0, 1.0);
        color += amount * final_params.finish.x * 0.35 * sqrt(lum * (1.0 - lum));
    }
    color = clamp(color, vec3<f32>(0.0), vec3<f32>(1.0));
    if (OUTPUT_SRGB) {
        color = linear_to_srgb(color);
    }
    return vec4<f32>(color, 1.0);
}
