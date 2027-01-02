import falx::post_common::{
    PI, Screen, fullscreen_vertex, in_screen, pixel_coord, depth_at, view_depth,
    unproject, safe_unit, noise, inside_length,
};
import falx::scene_common::{View, PunctualLight, sun_cascades, sun_choice};

@shader(domain(post_process), hidden)
struct AtmosphereParams {
    inv_vp: mat4x4<f32>,
    vp: mat4x4<f32>,
    sun_vp: mat4x4<f32>,
    eye: vec4<f32>,       // world position, local scattering gain
    size: vec4<f32>,      // width, height, near, far
    sun_dir: vec4<f32>,   // direction to source, cast shadow
    sun_power: vec4<f32>, // radiance, in-scattering multiplier
    medium: vec4<f32>,    // ambient in-scattering, extinction per metre
    air: vec4<f32>,       // maximum ray length, anisotropy, dust radiance, elapsed seconds
    exterior: vec4<f32>,  // daylight, extinction per metre outside room
    room_min: vec4<f32>,  // w enables the local volume
    room_max: vec4<f32>,
    temporal: vec4<f32>,  // frame, taa_enabled, low and high 16 bits of the local light mask
};

@group(0) @binding(0) var<uniform> params: AtmosphereParams;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var depth_tex: texture_depth_2d;
@group(0) @binding(3) var aux: texture_2d<f32>;
@group(0) @binding(4) var sun_depth: texture_depth_2d;
// Referenced only by the opt-in passes. The depth atlas contains both sun and local pages.
@group(0) @binding(5) var<uniform> fog_view: View;
@group(0) @binding(6) var<storage, read> light_tiles: array<vec2<u32>>;
@group(0) @binding(7) var local_scatter: texture_2d<f32>;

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

// One depth fetch per sample outside the overlap. Dust's soft visibility
// threshold is in metres, independent of the page's fitted depth interval.
fn volume_sun_level(world: vec3<f32>, i: u32, dust: bool) -> f32 {
    let ndc = (sun_cascades.matrices[i] * vec4<f32>(world, 1.0)).xyz;
    let uv = ndc.xy * vec2<f32>(0.5, -0.5) + 0.5;
    if (!in_screen(uv) || ndc.z <= 0.0 || ndc.z >= 1.0) { return 1.0; }
    let page = sun_cascades.rects[i];
    let p = vec2<i32>(page.xy) + clamp(vec2<i32>(uv * page.z), vec2<i32>(0), vec2<i32>(i32(page.z) - 1));
    let gap = textureLoad(sun_depth, p, 0) - ndc.z;
    if (dust) { return smoothstep(0.0, 0.0007 * 59.5, gap * sun_cascades.metric[i].y); }
    return select(0.0, 1.0, gap >= 0.0);
}

fn volume_sun(world: vec3<f32>, dust: bool) -> f32 {
    let pick = sun_choice(world);
    if (pick.level == 4u) { return 1.0; }
    let a = volume_sun_level(world, pick.level, dust);
    if (pick.fade <= 0.0) { return a; }
    var b = 1.0;
    let next = pick.level + 1u;
    if (next < u32(sun_cascades.eye_count.w)) {
        b = volume_sun_level(world, next, dust);
    }
    return mix(a, b, pick.fade);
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
    var visibility: f32;
    if (sun_cascades.eye_count.w > 1.0) {
        visibility = volume_sun(world, true);
        if (visibility <= 0.0) { return hidden; }
    } else {
        let sun = (params.sun_vp * vec4<f32>(world, 1.0)).xyz;
        let uv = sun.xy * vec2<f32>(0.5, -0.5) + 0.5;
        if (!in_screen(uv) || sun.z <= 0.0 || sun.z >= 1.0) {
            return hidden;
        }
        let sun_dim = vec2<i32>(i32(textureDimensions(sun_depth).x));
        let p = min(sun_dim - 1, vec2<i32>(uv * vec2<f32>(sun_dim)));
        let behind = textureLoad(sun_depth, p, 0) - sun.z;
        if (behind <= 0.0) { return hidden; }
        visibility = smoothstep(0.0, 0.0007, behind);
    }
    let fade = smoothstep(0.18, 0.57, d) * (1.0 - smoothstep(0.68 * end, end, d));
    let toward_sun = max(0.0, dot(ray / d, params.sun_dir.xyz));
    let scatter = 0.12 + toward_sun * toward_sun;
    let size = seed.x * seed.x;
    let flicker = 0.72 + 0.28 * sin(phase * 1.85);
    let energy = scatter * flicker * fade * (0.024 + 0.18 * size) * visibility;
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

struct FogRay {
    origin: vec3<f32>,
    direction: vec3<f32>,
    path: f32,
    exterior_path: f32,
};

// Use the same camera plane, depth and volume boundary at every fog resolution.
fn fog_ray(uv: vec2<f32>, p: vec2<i32>) -> FogRay {
    let depth = depth_at(depth_tex, p, params.size.xy);
    var origin = params.eye.xyz;
    var ray: vec3<f32>;
    var distance: f32;
    if (params.inv_vp[2].w == 0.0) {
        // Back up from the near plane along the parallel axis. Unprojection includes TAA jitter.
        ray = normalize(params.inv_vp[2].xyz);
        origin = unproject(uv, 0.0, params.inv_vp) - ray * params.size.z;
        distance = view_depth(depth, params.inv_vp, params.size.zw);
    } else {
        let v = unproject(uv, depth, params.inv_vp) - origin;
        ray = safe_unit(v);
        distance = length(v);
    }
    let interior = inside_length(ray, distance, origin, params.room_min, params.room_max, params.exterior.w);
    // The indoor integration budget must never turn the rest of the room into outdoor haze.
    return FogRay(origin, ray, min(params.air.x, interior), max(0.0, distance - interior));
}

@pass(role(post_exterior), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_exterior(input: Screen) -> @location(0) vec4<f32> {
    let segment = fog_ray(input.uv, pixel_coord(input.uv, params.size.xy));
    return vec4<f32>(params.exterior.rgb, 1.0 - exp(-params.exterior.w * segment.exterior_path));
}

@pass(role(post_scatter), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_scatter(input: Screen) -> @location(0) vec4<f32> {
    let segment = fog_ray(input.uv, pixel_coord(input.uv, params.size.xy));
    let distance = segment.path;
    if (params.sun_dir.w < 0.5 || params.sun_power.w <= 0.0 || params.medium.w <= 0.0) {
        return vec4<f32>(1.0, distance, 0.0, 1.0);
    }
    let start = (params.sun_vp * vec4<f32>(segment.origin, 1.0)).xyz;
    let span = (params.sun_vp * vec4<f32>(segment.direction * distance, 0.0)).xyz;
    let dim = vec2<i32>(i32(textureDimensions(sun_depth).x));
    let frame = select(0.0, params.temporal.x, params.temporal.y > 0.5);
    let offset = fract(noise(input.position.xy) + frame * 0.61803399);
    let count = 24;
    let optical_depth = params.medium.w * distance;
    let decay = exp(-optical_depth / f32(count));
    var accumulated = vec2<f32>(0.0);
    var weight = 1.0;
    for (var i = 0; i < count; i++) {
        let t = (f32(i) + offset) / f32(count);
        var visibility: f32;
        if (sun_cascades.eye_count.w > 1.0) {
            let world = segment.origin + segment.direction * (distance * t);
            visibility = volume_sun(world, false);
        } else {
            let pos = start + span * t;
            let coord = vec2<i32>((pos.xy * vec2<f32>(0.5, -0.5) + 0.5) * vec2<f32>(dim));
            let sample_z = textureLoad(sun_depth, clamp(coord, vec2<i32>(0), dim - 1), 0);
            let outside = any(coord < vec2<i32>(0)) || any(coord >= dim) || pos.z >= 1.0;
            visibility = select(0.0, 1.0, outside || pos.z <= sample_z);
        }
        accumulated += vec2<f32>(visibility, 1.0) * weight;
        weight *= decay;
    }
    return vec4<f32>(accumulated.x / accumulated.y, distance, 0.0, 1.0);
}

// Same atlas projection as lighting::local_shadow. A volume sample has neither a receiver
// normal nor a surface penumbra. One depth comparison per step suffices along the segment.
fn fog_visibility(light: PunctualLight, page: vec4<f32>, from_light: vec3<f32>) -> f32 {
    var tile = u32(light.color_intensity.w) - 1u;
    var front = vec3<f32>(0.0);
    var up = vec3<f32>(0.0, 1.0, 0.0);
    var right = vec3<f32>(0.0);
    if (page.z < 0.0) {
        front = normalize(light.dir_range.xyz);
        let hint = select(up, vec3<f32>(0.0, 0.0, 1.0), abs(light.dir_range.y) > 0.98);
        right = normalize(cross(front, hint));
        up = cross(right, front);
    } else {
        let side = abs(from_light);
        let axis = select(select(2u, 1u, side.y >= side.z), 0u, side.x >= max(side.y, side.z));
        let negative = from_light[axis] < 0.0;
        front[axis] = select(1.0, -1.0, negative);
        up = select(up, vec3<f32>(0.0, 0.0, 1.0), axis == 1u);
        right = cross(front, up);
        tile += 2u * axis + select(0u, 1u, negative);
    }
    let axial = dot(front, from_light);
    let near = page.y;
    if (axial <= near) { return 1.0; }
    let width = textureDimensions(sun_depth).x;
    let columns = width / u32(page.x);
    let origin = vec2<u32>(tile % columns, tile / columns) * u32(page.x) + vec2<u32>(0u, width);
    let xy = vec2<f32>(dot(right, from_light), -dot(up, from_light));
    let uv = (0.5 * page.x) * (1.0 + xy * (abs(page.z) / axial));
    let pixel = vec2<i32>(origin) + vec2<i32>(clamp(uv, vec2<f32>(0.5), vec2<f32>(page.x - 0.5)));
    let z = (1.0 - (1.0 + page.w) * near / axial) / (1.0 - near / max(light.dir_range.w, 0.001));
    return select(0.0, 1.0, z <= textureLoad(sun_depth, pixel, 0));
}

// Integrate only where the visible camera segment crosses the light's finite sphere and
// (for a spot) its forward cone. x is signed distance from the closest point on the ray.
fn fog_integral(light: PunctualLight, page: vec4<f32>, segment: FogRay, offset: f32) -> f32 {
    let delta = light.pos_kind.xyz - segment.origin;
    let ray = segment.direction;
    let t = dot(delta, ray);
    let side = delta - ray * t;
    let d2 = dot(side, side);
    let radius = max(light.dir_range.w, 0.001);
    let range2 = radius * radius;
    let half_chord = sqrt(max(0.0, range2 - d2));
    var lo = max(-t, -half_chord);
    var hi = min(segment.path - t, half_chord);
    if (hi <= lo) { return 0.0; }
    let spot = light.pos_kind.w > 1.5;
    let outer = light.cone_params.y;
    if (spot && outer >= 0.0) {
        // Project the cone axis into the ray/light plane. The two rim directions in
        // that plane bound x, including rays parallel to a rim and rays inside the cone.
        let d = sqrt(max(d2, 1e-16));
        let a = dot(ray, light.dir_range.xyz);
        let b = -dot(side, light.dir_range.xyz) / d;
        let disc = a * a + b * b - outer * outer;
        if (disc <= 0.0 || (b <= 0.0 && abs(a) <= outer)) { return 0.0; }
        let r = sqrt(disc);
        if (a > -outer) {
            lo = max(lo, d * (a * outer - b * r) / max(1e-9, b * outer + a * r));
        }
        if (a < outer) {
            hi = min(hi, d * (a * outer + b * r) / max(1e-9, b * outer - a * r));
        }
        if (hi <= lo) { return 0.0; }
    }

    // Equiangular sampling integrates the softened inverse square exactly:
    // x = D tan(theta), dx / (x*x + D*D) = dtheta / D.
    let count = 8;
    let source = light.cone_params.z;
    let D = sqrt(d2 + max(0.05, source * source));
    let start = atan(lo / D);
    let step = (atan(hi / D) - start) / f32(count);
    let angle = start + offset * step;
    var cs = vec2<f32>(cos(angle), sin(angle));
    let turn = mat2x2<f32>(vec2<f32>(cos(step), sin(step)), vec2<f32>(-sin(step), cos(step)));
    let g = params.air.y;
    let sigma = params.medium.w;
    var sum = 0.0;
    for (var j = 0; j < count; j++) {
        let x = clamp(D * cs.y / max(cs.x, 1e-7), lo, hi);
        cs = turn * cs;
        let from_light = ray * x - side;
        let dist2 = d2 + x * x;
        let inv = inverseSqrt(max(dist2, 1e-16));
        let ratio = dist2 / range2;
        var win = max(0.0, 1.0 - ratio * ratio);
        if (spot) {
            let ct = dot(from_light, light.dir_range.xyz) * inv;
            win *= clamp((ct - outer) / max(light.cone_params.x - outer, 0.0001), 0.0, 1.0);
        }
        let q = max(0.001, 1.0 + g * g + 2.0 * g * clamp(x * inv, -1.0, 1.0));
        let tr = exp(-sigma * (t + x + sqrt(dist2)));
        sum += fog_visibility(light, page, from_light) * win * win * tr / (q * sqrt(q));
    }
    return sum * (step / D) * sigma * (1.0 - g * g) / (4.0 * PI);
}

@pass(role(post_local_scatter), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_local_scatter(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel_coord(input.uv, params.size.xy);
    let segment = fog_ray(input.uv, p);
    if (segment.path <= 0.0) { return vec4<f32>(0.0); }
    var mask = u32(params.temporal.z) | (u32(params.temporal.w) << 16u);
    let tile = vec2<u32>(p) / 16u;
    let grid = light_tiles[0];
    if (all(tile < grid)) {
        // The opaque mask excludes empty air in front of surfaces. Use the full tile frustum.
        mask &= light_tiles[1u + tile.y * grid.x + tile.x].y;
    }
    let offset = select(0.5, fract(noise(input.position.xy) + params.temporal.x * 0.61803399), params.temporal.y > 0.5);
    var scatter = vec3<f32>(0.0);
    for (; mask != 0u; mask &= mask - 1u) {
        let i = firstTrailingBit(mask);
        let light = fog_view.lights[i];
        scatter += light.color_intensity.rgb * fog_integral(light, fog_view.areas[i], segment, offset);
    }
    return vec4<f32>(min(scatter * params.eye.w, vec3<f32>(65504.0)), segment.path);
}

fn fog_base(input: Screen) -> vec4<f32> {
    let p = pixel_coord(input.uv, params.size.xy);
    let segment = fog_ray(input.uv, p);
    let path = segment.path;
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
    let ct = clamp(dot(segment.direction, params.sun_dir.xyz), -1.0, 1.0);
    let q = max(0.001, 1.0 + g * g - 2.0 * g * ct);
    let phase = (1.0 - g * g) / (4.0 * PI * q * sqrt(q));
    let scatter = params.medium.rgb + params.sun_power.rgb * (params.sun_power.w * phase * visibility);
    let tr = exp(-params.medium.w * path);
    let background = textureLoad(src, p, 0).rgb;
    return vec4<f32>(mix(scatter, background, tr), path);
}

@pass(role(post_fog), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_fog(input: Screen) -> @location(0) vec4<f32> {
    return vec4<f32>(fog_base(input).rgb, 1.0);
}

@pass(role(post_fog_local), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_fog_local(input: Screen) -> @location(0) vec4<f32> {
    let base = fog_base(input);
    let dim = vec2<i32>(textureDimensions(local_scatter));
    let pos = input.uv * vec2<f32>(dim) - 0.5;
    let start = vec2<i32>(floor(pos));
    let f = fract(pos);
    var sum = vec4<f32>(0.0);
    for (var i = 0; i < 4; i++) {
        let d = vec2<i32>(i & 1, i >> 1);
        let v = textureLoad(local_scatter, clamp(start + d, vec2<i32>(0), dim - 1), 0);
        let delta = abs(vec2<f32>(d) - f);
        // Finite support: a thin foreground silhouette can have no matching coarse samples.
        let dz = (v.w - base.w) / max(0.05 * base.w, 0.025);
        let weight = (1.0 - delta.x) * (1.0 - delta.y) * max(0.0, 1.0 - dz * dz);
        sum += vec4<f32>(v.rgb, 1.0) * weight;
    }
    return vec4<f32>(base.rgb + sum.rgb / max(sum.w, 0.125), 1.0);
}
