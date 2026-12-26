import falx::post_common::{
    PI, Screen, fullscreen_vertex, in_screen, pixel_coord, depth_at, view_depth,
    unproject, safe_unit, noise, inside_length,
};

@shader(domain(post_process), hidden)
struct AtmosphereParams {
    inv_vp: mat4x4<f32>,
    vp: mat4x4<f32>,
    sun_vp: mat4x4<f32>,
    eye: vec4<f32>,       // world position, 0
    size: vec4<f32>,      // width, height, near, far
    sun_dir: vec4<f32>,   // direction to source, cast shadow
    sun_power: vec4<f32>, // radiance, in-scattering multiplier
    medium: vec4<f32>,    // ambient in-scattering, extinction per metre
    air: vec4<f32>,       // maximum ray length, anisotropy, dust radiance, elapsed seconds
    exterior: vec4<f32>,  // daylight, extinction per metre outside room
    room_min: vec4<f32>,  // w enables the local volume
    room_max: vec4<f32>,
    temporal: vec4<f32>,  // frame, taa_enabled, 0, 0
};

@group(0) @binding(0) var<uniform> params: AtmosphereParams;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var depth_tex: texture_depth_2d;
@group(0) @binding(3) var aux: texture_2d<f32>;
@group(0) @binding(4) var sun_depth: texture_depth_2d;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

struct Dust {
    @builtin(position) position: vec4<f32>,
    @location(0) offset: vec2<f32>,
    @location(1) light: vec3<f32>,
};

fn cell_random(cell: vec3<u32>) -> vec3<f32> {
    var bits = cell * 1664525u + vec3<u32>(1013904223u);
    bits.x += bits.y * bits.z;
    bits.y += bits.z * bits.x;
    bits.z += bits.x * bits.y;
    bits ^= bits >> vec3<u32>(16u);
    bits.x += bits.y * bits.z;
    bits.y += bits.z * bits.x;
    bits.z += bits.x * bits.y;
    return vec3<f32>(bits >> vec3<u32>(8u)) * (1.0 / 16777216.0);
}

@vertex
fn dust_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> Dust {
    let span = 0.82;
    let id = vec3<u32>(instance, instance >> 4u, instance >> 8u) & vec3<u32>(15u);
    let cell = vec3<i32>(floor(params.eye.xyz / span)) + vec3<i32>(id) - vec3<i32>(8);
    let key = bitcast<vec3<u32>>(cell) + vec3<u32>((instance >> 12u) * 7411u);
    let point = cell_random(key);
    let seed = cell_random(key + vec3<u32>(15u, 37u, 41u));
    let phase = params.air.w * (0.25 + 0.25 * seed.y) + 6.2831853 * seed.z;
    let drift = vec3<f32>(sin(phase), cos(phase * 0.61), cos(phase + 3.1 * point.y));
    let world = (vec3<f32>(cell) + point) * span + drift * vec3<f32>(0.064, 0.126, 0.09);
    let ray = world - params.eye.xyz;
    let d = length(ray);
    let clip = params.vp * vec4<f32>(world, 1.0);
    let end = min(params.air.x, 5.6);
    let hidden = Dust(vec4<f32>(0.0, 0.0, -1.0, 1.0), vec2<f32>(0.0), vec3<f32>(0.0));
    if (d >= end || d < 0.18 || clip.w <= 0.0 || any(abs(clip.xy) > vec2<f32>(clip.w * 1.05))) {
        return hidden;
    }
    if (params.room_min.w > 0.5 && (any(world < params.room_min.xyz) || any(world > params.room_max.xyz))) {
        return hidden;
    }
    let sun = (params.sun_vp * vec4<f32>(world, 1.0)).xyz;
    let uv = sun.xy * vec2<f32>(0.5, -0.5) + 0.5;
    if (!in_screen(uv) || sun.z <= 0.0 || sun.z >= 1.0) {
        return hidden;
    }
    let sun_dim = vec2<i32>(i32(textureDimensions(sun_depth).x));
    let p = min(sun_dim - 1, vec2<i32>(uv * vec2<f32>(sun_dim)));
    let behind = textureLoad(sun_depth, p, 0) - sun.z;
    if (behind <= 0.0) { return hidden; }
    let fade = smoothstep(0.18, 0.57, d) * (1.0 - smoothstep(0.68 * end, end, d));
    let toward_sun = max(0.0, dot(ray / d, params.sun_dir.xyz));
    let scatter = 0.12 + toward_sun * toward_sun;
    let size = seed.x * seed.x;
    let flicker = 0.72 + 0.28 * sin(phase * 1.85);
    let energy = scatter * flicker * fade * (0.024 + 0.18 * size) * smoothstep(0.0, 0.0007, behind);
    let radiance = params.sun_power.rgb * (params.air.z * params.sun_power.w * energy);
    let corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
    );
    let xy = corners[vertex];
    let radius = max(1.2, params.size.y * (0.00084 + size * 0.0027) / (0.78 + d * 0.38));
    let delta = xy * (2.0 * radius * clip.w) / params.size.xy;
    return Dust(vec4<f32>(clip.xy + delta, clip.zw), xy, radiance);
}

@pass(role(post_dust), vertex(dust_vertex), cull(none), depth_write(false))
@fragment
fn post_dust(input: Dust) -> @location(0) vec4<f32> {
    let dz = view_depth(depth_at(depth_tex, vec2<i32>(input.position.xy), params.size.xy), params.inv_vp, params.size.zw)
        - view_depth(input.position.z, params.inv_vp, params.size.zw);
    let r2 = dot(input.offset, input.offset);
    let disk = exp(-3.8 * r2) * (1.0 - smoothstep(0.64, 1.0, r2));
    return vec4<f32>(input.light, disk * smoothstep(0.0, 0.025, dz));
}

@pass(role(post_exterior), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_exterior(input: Screen) -> @location(0) vec4<f32> {
    let world = unproject(input.uv, depth_at(depth_tex, pixel_coord(input.uv, params.size.xy), params.size.xy), params.inv_vp);
    let ray = world - params.eye.xyz;
    let distance = length(ray);
    let path = max(
        0.0,
        distance - inside_length(safe_unit(ray), distance, params.eye.xyz, params.room_min, params.room_max, params.exterior.w),
    );
    return vec4<f32>(params.exterior.rgb, 1.0 - exp(-params.exterior.w * path));
}

@pass(role(post_scatter), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_scatter(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel_coord(input.uv, params.size.xy);
    let vec = unproject(input.uv, depth_at(depth_tex, p, params.size.xy), params.inv_vp) - params.eye.xyz;
    let ray = safe_unit(vec);
    let distance = min(
        params.air.x,
        inside_length(ray, length(vec), params.eye.xyz, params.room_min, params.room_max, params.exterior.w),
    );
    if (params.sun_dir.w < 0.5 || params.sun_power.w <= 0.0 || params.medium.w <= 0.0) {
        return vec4<f32>(1.0, distance, 0.0, 1.0);
    }
    let start = (params.sun_vp * vec4<f32>(params.eye.xyz, 1.0)).xyz;
    let span = (params.sun_vp * vec4<f32>(ray * distance, 0.0)).xyz;
    let dim = vec2<i32>(i32(textureDimensions(sun_depth).x));
    let frame = select(0.0, params.temporal.x, params.temporal.y > 0.5);
    let offset = fract(noise(input.position.xy) + frame * 0.61803399);
    let count = 24;
    let optical_depth = params.medium.w * distance;
    let decay = exp(-optical_depth / f32(count));
    var accumulated = vec2<f32>(0.0);
    var weight = 1.0;
    for (var i = 0; i < count; i++) {
        let pos = start + span * ((f32(i) + offset) / f32(count));
        let coord = vec2<i32>((pos.xy * vec2<f32>(0.5, -0.5) + 0.5) * vec2<f32>(dim));
        let sample_z = textureLoad(sun_depth, clamp(coord, vec2<i32>(0), dim - 1), 0);
        let outside = any(coord < vec2<i32>(0)) || any(coord >= dim) || pos.z >= 1.0;
        accumulated += vec2<f32>(select(0.0, 1.0, outside || pos.z <= sample_z), 1.0) * weight;
        weight *= decay;
    }
    return vec4<f32>(accumulated.x / accumulated.y, distance, 0.0, 1.0);
}

@pass(role(post_fog), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_fog(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel_coord(input.uv, params.size.xy);
    let vec = unproject(input.uv, depth_at(depth_tex, p, params.size.xy), params.inv_vp) - params.eye.xyz;
    let ray = safe_unit(vec);
    let distance = length(vec);
    let interior = inside_length(ray, distance, params.eye.xyz, params.room_min, params.room_max, params.exterior.w);
    let path = min(interior, params.air.x);
    let dim = vec2<i32>(textureDimensions(aux));
    let frac_position = input.uv * vec2<f32>(dim) - 0.5;
    let start = vec2<i32>(floor(frac_position));
    let f = fract(frac_position);
    var sum = vec2<f32>(0.0);
    for (var i = 0; i < 4; i++) {
        let offset = vec2<i32>(i & 1, i >> 1);
        let v = textureLoad(aux, clamp(start + offset, vec2<i32>(0), dim - 1), 0).xy;
        let delta = abs(vec2<f32>(offset) - f);
        let dz = (v.y - path) / max(0.05 * path, 0.025);
        let w = (1.0 - delta.x) * (1.0 - delta.y) / (1.0 + dz * dz);
        sum += vec2<f32>(v.x, 1.0) * w;
    }
    let visibility = sum.x / max(sum.y, 1e-5);
    let g = params.air.y;
    let ct = clamp(dot(ray, params.sun_dir.xyz), -1.0, 1.0);
    let q = max(0.001, 1.0 + g * g - 2.0 * g * ct);
    let phase = (1.0 - g * g) / (4.0 * PI * q * sqrt(q));
    let scatter = params.medium.rgb + params.sun_power.rgb * (params.sun_power.w * phase * visibility);
    let tr = exp(-params.medium.w * path);
    let background = textureLoad(src, p, 0).rgb;
    return vec4<f32>(mix(scatter, background, tr), 1.0);
}
