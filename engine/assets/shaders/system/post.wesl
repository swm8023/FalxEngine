import falx::shading::aces_filmic;

// One pipeline per entry point. Reflection keeps only that pass's resources.
// size and jitter refer to the full-resolution target, even for smaller passes.
@shader(domain(post_process), hidden)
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
    options: vec4<f32>,    // software sRGB encode, valid exposure history, filmic, TAA
    sun_vp: mat4x4<f32>,
    sun_dir: vec4<f32>,    // direction to source, cast shadow
    sun_power: vec4<f32>,  // radiance, in-scattering multiplier
    medium: vec4<f32>,     // ambient in-scattering, extinction per metre
    air: vec4<f32>,        // maximum ray length, anisotropy, dust radiance, elapsed seconds
    exterior: vec4<f32>,   // daylight, extinction per metre outside room
    room_min: vec4<f32>,   // w enables the local volume
    room_max: vec4<f32>,
    local_ev: vec4<f32>,   // highlight and shadow contrast, detail, radius (% of height)
    vp: mat4x4<f32>,       // camera with current subpixel jitter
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
@group(0) @binding(9) var sun_depth: texture_depth_2d;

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

// Keep an opaque HDR snapshot only when there is a transmitting surface.
// Store 1 - depth to retain precision at distance in the half float alpha.
@pass(role(opaque_snapshot), name(transmission), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn opaque_snapshot(input: Screen) -> @location(0) vec4<f32> {
    let p = vec2<i32>(input.position.xy);
    return vec4<f32>(textureLoad(src, p, 0).rgb, 1.0 - textureLoad(depth_tex, p, 0));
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
    // The inverse of an affine (orthographic) view-projection keeps w constant.
    if (post.inv_vp[2].w == 0.0) { return mix(post.size.z, post.size.w, d); }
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

fn oct_sign(v: vec2<f32>) -> vec2<f32> {
    return select(vec2<f32>(-1.0), vec2<f32>(1.0), v >= vec2<f32>(0.0));
}

fn oct_encode(n: vec3<f32>) -> vec2<f32> {
    let sum = abs(n.x) + abs(n.y) + abs(n.z);
    if (sum <= 1e-8) { return vec2<f32>(0.0); }
    var p = n.xy / sum;
    if (n.z < 0.0) {
        p = (1.0 - abs(p.yx)) * oct_sign(p);
    }
    return clamp(p, vec2<f32>(-1.0), vec2<f32>(1.0));
}

fn oct_decode(e: vec2<f32>) -> vec3<f32> {
    var n = vec3<f32>(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if (n.z < 0.0) {
        let folded = (1.0 - abs(n.yx)) * oct_sign(n.xy);
        n.x = folded.x;
        n.y = folded.y;
    }
    return safe_unit(n);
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
    let uv = (vec2<f32>(p) + 0.5) / post.size.xy;
    let center = post.inv_vp * vec4<f32>((uv - 0.5) * vec2<f32>(2.0, -2.0), d, 1.0);
    let center_w = max(center.w, 1e-8);
    let origin = center.xyz / center_w;
    let parallel = post.inv_vp[2].w == 0.0;
    let v = safe_unit(select(post.eye.xyz - origin, -post.inv_vp[2].xyz, parallel));
    let grad = vec2<f32>(slope(p, vec2<i32>(1, 0), d), slope(p, vec2<i32>(0, 1), d));
    let ux = vec2<f32>(1.0 / post.size.x, 0.0);
    let uy = vec2<f32>(0.0, 1.0 / post.size.y);
    let dx = unproject(uv + ux, clamp(d + grad.x, 0.0, 1.0)) - origin;
    let dy = unproject(uv + uy, clamp(d + grad.y, 0.0, 1.0)) - origin;
    let raw_n = safe_unit(cross(dy, dx));
    let n = select(raw_n, -raw_n, dot(raw_n, v) < 0.0);
    return DepthFrame(origin, v, n, grad, uv, center_w, parallel);
}

// Translate the inverse projection into a frame centred at the receiver.
// For a clip-space offset (du,dv,dd,0), the translated columns give
// (sample.xyz - origin * sample.w, sample.w - center.w).
fn ao_column(c: vec4<f32>, origin: vec3<f32>) -> vec4<f32> {
    return vec4<f32>(c.xyz - origin * c.w, c.w);
}

// The two horizons are cosines on the negative and positive sides of the slice.
// Return (visibility, bent_normal_xyz) from the exact 3D cosine-weighted slice
// integrals with spherical solid-angle weight |sin(phi)| over [-h1, +h2].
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

@pass(role(post_ao), name(ao), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_ao(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel(input.uv);
    let d = depth_at(p);
    let z = view_depth(d);
    if (d >= 1.0) { return vec4<f32>(1.0, min(z, 65504.0), 0.0, 0.0); }
    let frame = depth_frame(p, d);
    let origin = frame.origin;
    let v = frame.v;
    let n = frame.n;
    let uv = frame.uv;
    let uy = vec2<f32>(0.0, 1.0 / post.size.y);
    let scale = max(1e-6, length(unproject(uv + uy, d) - origin));
    let radius = clamp(post.ao.y / scale, 1.0, post.size.y * 0.25);
    let inv_radius2 = 1.0 / max(1e-7, post.ao.y * post.ao.y);
    let du = ao_column(post.inv_vp[0], origin) * (2.0 / post.size.x);
    let dv = ao_column(post.inv_vp[1], origin) * (-2.0 / post.size.y);
    let dd = ao_column(post.inv_vp[2], origin);
    let bounds = vec2<i32>(post.size.xy) - 1;
    let sample_px = floor(input.position.xy);
    let taa_phase = select(0.0, fract(post.time.y * 0.61803399), post.options.w > 0.5);
    let seed = fract(noise(sample_px) + taa_phase);
    let slices = select(3, 4, post.ao.z > 0.5);
    var visibility = 0.0;
    var bent_sum = vec3<f32>(0.0);
    for (var slice = 0; slice < slices; slice++) {
        let theta = PI * (f32(slice) + seed) / f32(slices);
        let axis = vec2<f32>(cos(theta), sin(theta));
        let ray = unproject(uv + axis / post.size.xy, d) - origin;
        let tangent = safe_unit(ray - dot(ray, v) * v);
        let proj = vec2<f32>(max(dot(n, v), 0.0001), dot(n, tangent));
        let baseline = vec2<f32>(proj.y, -proj.y) * inverseSqrt(dot(proj, proj));
        let phase = fract(noise(sample_px + vec2<f32>(17.0, 31.0)) + taa_phase * 0.75487767 + 0.37 * f32(slice));
        var horizon = baseline;
        for (var s = 0; s < 5; s++) {
            let t = (f32(s) + phase) / 5.0;
            let offset_px = round(axis * (1.0 + t*t*radius));
            let lo = p - vec2<i32>(offset_px);
            let hi = p + vec2<i32>(offset_px);
            let q0 = clamp(lo, vec2<i32>(0), bounds);
            let q1 = clamp(hi, vec2<i32>(0), bounds);
            let depths = vec2<f32>(textureLoad(depth_tex, q0, 0), textureLoad(depth_tex, q1, 0));
            // The opposite rays share a pixel offset, but retain separate
            // depths. A ray outside the image contributes no further samples.
            let shift = du * offset_px.x + dv * offset_px.y;
            let a = dd * (depths.x - d) - shift;
            let b = dd * (depths.y - d) + shift;
            let w = max(frame.center_w + vec2<f32>(a.w, b.w), vec2<f32>(1e-8));
            let w2 = w * w;
            let r2 = max(vec2<f32>(dot(a.xyz,a.xyz), dot(b.xyz,b.xyz)), 1e-12 * w2);
            let cos_h = vec2<f32>(dot(a.xyz, v), dot(b.xyz, v)) * inverseSqrt(r2) - 0.035;
            let weight = 1.0 - smoothstep(vec2<f32>(0.15), vec2<f32>(1.0), r2 * inv_radius2 / w2);
            let inside = vec2<bool>(all(lo == q0), all(hi == q1));
            horizon = max(horizon, select(baseline, mix(baseline, cos_h, weight), inside));
        }
        let slice_res = ao_slice(horizon, proj, v, tangent);
        visibility += slice_res.x;
        bent_sum += slice_res.yzw;
    }
    // Pack oct-encoded world-space bent normal in .zw while keeping .xy = (ao, view_depth).
    let bent = select(n, safe_unit(bent_sum), dot(bent_sum, bent_sum) > 1e-8);
    return vec4<f32>(clamp(visibility / f32(slices), 0.0, 1.0), min(z, 65504.0), oct_encode(bent));
}

@pass(role(post_denoise), name(denoise), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_denoise(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel(input.uv);
    let depth = depth_at(p);
    if (depth >= 1.0) { return vec4<f32>(1.0, 0.0, 0.0, 0.0); }
    let z = view_depth(depth);
    let frame = depth_frame(p, depth);
    // Compute local dz/dpixel from depth_tex to reject across edges without rejecting tilted surfaces.
    let dz = frame.grad * select(z * z * (1.0 / post.size.z - 1.0 / post.size.w),
                                 post.size.w - post.size.z, frame.parallel);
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
            if (post.ao.z <= 0.5) {
                q_center = vec2<f32>(pixel(q_center / vec2<f32>(dim))) + 0.5;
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
    let bent_filtered = select(frame.n, safe_unit(bent_sum),
                               weight_sum > 1e-5 && dot(bent_sum, bent_sum) > 1e-8);
    let strength = clamp(post.ao.x, 0.0, 1.0);
    let blended = mix(frame.n, bent_filtered, strength);
    let bent_final = select(frame.n, safe_unit(blended), dot(blended, blended) > 1e-8);
    return vec4<f32>(mix(1.0, ao, strength), bent_final);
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

struct Dust {
    @builtin(position) position: vec4<f32>,
    @location(0) offset: vec2<f32>,
    @location(1) light: vec3<f32>,
};

// Integer mixing keeps cell identities stable across camera cuts, including
// at negative world coordinates. Independent samples avoid regular rows.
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
    let cell = vec3<i32>(floor(post.eye.xyz / span)) + vec3<i32>(id) - vec3<i32>(8);
    let key = bitcast<vec3<u32>>(cell) + vec3<u32>((instance >> 12u) * 7411u);
    let point = cell_random(key);
    let seed = cell_random(key + vec3<u32>(15u, 37u, 41u));
    let phase = post.air.w * (0.25 + 0.25 * seed.y) + 6.2831853 * seed.z;
    let drift = vec3<f32>(sin(phase), cos(phase * 0.61), cos(phase + 3.1 * point.y));
    let world = (vec3<f32>(cell) + point) * span + drift * vec3<f32>(0.064, 0.126, 0.09);
    let ray = world - post.eye.xyz;
    let d = length(ray);
    let clip = post.vp * vec4<f32>(world, 1.0);
    let end = min(post.air.x, 5.6);
    let hidden = Dust(vec4<f32>(0.0, 0.0, -1.0, 1.0), vec2<f32>(0.0), vec3<f32>(0.0));
    if (d >= end || d < 0.18 || clip.w <= 0.0 || any(abs(clip.xy) > vec2<f32>(clip.w * 1.05))) {
        return hidden;
    }
    if (post.room_min.w > 0.5 && (any(world < post.room_min.xyz) || any(world > post.room_max.xyz))) {
        return hidden;
    }
    let sun = (post.sun_vp * vec4<f32>(world, 1.0)).xyz;
    let uv = sun.xy * vec2<f32>(0.5, -0.5) + 0.5;
    if (!in_screen(uv) || sun.z <= 0.0 || sun.z >= 1.0) {
        return hidden;
    }
    let sun_dim = vec2<i32>(i32(textureDimensions(sun_depth).x));
    let p = min(sun_dim-1,vec2<i32>(uv*vec2<f32>(sun_dim)));
    let behind = textureLoad(sun_depth, p, 0) - sun.z;
    if (behind <= 0.0) { return hidden; }
    let fade = smoothstep(0.18, 0.57, d) * (1.0 - smoothstep(0.68 * end, end, d));
    let toward_sun = max(0.0, dot(ray / d, post.sun_dir.xyz));
    let scatter = 0.12 + toward_sun * toward_sun;
    let size = seed.x * seed.x;
    let flicker = 0.72 + 0.28 * sin(phase * 1.85);
    let energy = scatter * flicker * fade * (0.024 + 0.18 * size) * smoothstep(0.0, 0.0007, behind);
    let radiance = post.sun_power.rgb * (post.air.z * post.sun_power.w * energy);
    let corners = array<vec2<f32>, 6>(vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0),
        vec2<f32>(-1.0, 1.0), vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0));
    let xy = corners[vertex];
    let radius = max(1.2, post.size.y * (0.00084 + size * 0.0027) / (0.78 + d * 0.38));
    let delta = xy * (2.0 * radius * clip.w) / post.size.xy;
    return Dust(vec4<f32>(clip.xy + delta, clip.zw), xy, radiance);
}

@pass(role(post_dust), name(dust), vertex(dust_vertex), cull(none), depth_write(false))
@fragment
fn post_dust(input: Dust) -> @location(0) vec4<f32> {
    let dz = view_depth(depth_at(vec2<i32>(input.position.xy))) - view_depth(input.position.z);
    let r2 = dot(input.offset, input.offset);
    let disk = exp(-3.8 * r2) * (1.0 - smoothstep(0.64, 1.0, r2));
    return vec4<f32>(input.light, disk * smoothstep(0.0, 0.025, dz));
}

// Length inside the local probe volume. Outside it, replace the
// interior medium with a separate daylight extinction coefficient.
fn inside_length(ray: vec3<f32>, distance: f32) -> f32 {
    if (post.room_min.w < 0.5 || post.exterior.w <= 0.0) { return distance; }
    if (any(post.eye.xyz < post.room_min.xyz) || any(post.eye.xyz > post.room_max.xyz)) {
        return 0.0;
    }
    let wall = select(post.room_min.xyz, post.room_max.xyz, ray > vec3<f32>(0.0));
    let t = abs(wall - post.eye.xyz) / max(abs(ray), vec3<f32>(1e-7));
    return min(distance, min(t.x, min(t.y, t.z)));
}

// This draw shares the sky pass, before both refraction and translucency.
// Keep the exterior medium behind interior glass, decals and flames.
@pass(role(post_exterior), name(exterior), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_exterior(input: Screen) -> @location(0) vec4<f32> {
    let world = unproject(input.uv, depth_at(pixel(input.uv)));
    let ray = world - post.eye.xyz;
    let distance = length(ray);
    let path = max(0.0, distance - inside_length(safe_unit(ray), distance));
    return vec4<f32>(post.exterior.rgb, 1.0 - exp(-post.exterior.w * path));
}

// Integrate sun visibility in light space. Each step is one unfiltered
// depth fetch. Jitter the segments only when there is temporal accumulation.
@pass(role(post_scatter), name(scatter), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_scatter(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel(input.uv);
    let vec = unproject(input.uv, depth_at(p)) - post.eye.xyz;
    let ray = safe_unit(vec);
    let distance = min(post.air.x, inside_length(ray, length(vec)));
    if (post.sun_dir.w < 0.5 || post.sun_power.w <= 0.0 || post.medium.w <= 0.0) {
        return vec4<f32>(1.0, distance, 0.0, 1.0);
    }
    let start = (post.sun_vp * vec4<f32>(post.eye.xyz, 1.0)).xyz;
    let span = (post.sun_vp * vec4<f32>(ray * distance, 0.0)).xyz;
    let dim = vec2<i32>(i32(textureDimensions(sun_depth).x));
    let frame = select(0.0, post.time.y, post.options.w > 0.5);
    let offset = fract(noise(input.position.xy) + frame * 0.61803399);
    let count = 24;
    let optical_depth = post.medium.w * distance;
    let decay = exp(-optical_depth / f32(count));
    var accumulated = vec2<f32>(0.0);
    var weight = 1.0;
    for (var i = 0; i < count; i++) {
        let pos = start + span * ((f32(i) + offset) / f32(count));
        let coord = vec2<i32>((pos.xy * vec2<f32>(0.5, -0.5) + 0.5) * vec2<f32>(dim));
        let sample_z = textureLoad(sun_depth, clamp(coord, vec2<i32>(0), dim-1), 0);
        let outside = any(coord < vec2<i32>(0)) || any(coord >= dim) || pos.z >= 1.0;
        accumulated += vec2<f32>(select(0.0, 1.0, outside || pos.z <= sample_z), 1.0) * weight;
        weight *= decay;
    }
    return vec4<f32>(accumulated.x / accumulated.y, distance, 0.0, 1.0);
}

@pass(role(post_fog), name(fog), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_fog(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel(input.uv);
    let vec = unproject(input.uv, depth_at(p)) - post.eye.xyz;
    let ray = safe_unit(vec);
    let distance = length(vec);
    let interior = inside_length(ray, distance);
    let path = min(interior, post.air.x);
    let dim = vec2<i32>(textureDimensions(aux));
    let frac_position = input.uv * vec2<f32>(dim) - 0.5;
    let start = vec2<i32>(floor(frac_position));
    let f = fract(frac_position);
    var sum = vec2<f32>(0.0);
    // Joint bilateral reconstruction limits shafts to the right side of edges.
    for (var i = 0; i < 4; i++) {
        let offset = vec2<i32>(i & 1, i >> 1);
        let v = textureLoad(aux, clamp(start + offset, vec2<i32>(0), dim-1), 0).xy;
        let delta = abs(vec2<f32>(offset) - f);
        let dz = (v.y - path) / max(0.05 * path, 0.025);
        let w = (1.0 - delta.x) * (1.0 - delta.y) / (1.0 + dz * dz);
        sum += vec2<f32>(v.x, 1.0) * w;
    }
    let visibility = sum.x / max(sum.y, 1e-5);
    let g = post.air.y;
    let ct = clamp(dot(ray, post.sun_dir.xyz), -1.0, 1.0);
    let q = max(0.001, 1.0 + g*g - 2.0*g*ct);
    let phase = (1.0 - g*g) / (4.0 * PI * q * sqrt(q));
    let scatter = post.medium.rgb + post.sun_power.rgb * (post.sun_power.w * phase * visibility);
    let tr = exp(-post.medium.w * path);
    let background = textureLoad(src, p, 0).rgb;
    return vec4<f32>(mix(scatter, background, tr), 1.0);
}

// Five bilinear samples approximate a separable Catmull-Rom reconstruction.
// Fold the two positive weights per axis together, omit the four tiny corner
// weights and normalise. The following YCoCg bounds suppress overshoot.
fn history_color(uv: vec2<f32>, speed: f32) -> vec3<f32> {
    if (speed < 0.01) { return textureSampleLevel(history, post_sampler, uv, 0.).rgb; }
    let size = post.size.xy;
    let p = uv * size;
    let base = floor(p - 0.5) + 0.5;
    let f = p - base;
    let a = vec2<f32>(1.) - f;
    let w0 = -0.5 * f * a * a;
    let w3 = -0.5 * f * f * a;
    let w12 = vec2<f32>(1.) - w0 - w3;
    let w2 = f * (vec2<f32>(0.5) + (vec2<f32>(2.) - 1.5*f)*f);
    let mid = (base + w2/w12)/size;
    let left = (base - 1.)/size;
    let right = (base + 2.)/size;
    let s = textureSampleLevel(history, post_sampler, mid, 0.).rgb * (w12.x*w12.y);
    let x0 = textureSampleLevel(history, post_sampler, vec2<f32>(left.x, mid.y), 0.).rgb;
    let x3 = textureSampleLevel(history, post_sampler, vec2<f32>(right.x, mid.y), 0.).rgb;
    let y0 = textureSampleLevel(history, post_sampler, vec2<f32>(mid.x, left.y), 0.).rgb;
    let y3 = textureSampleLevel(history, post_sampler, vec2<f32>(mid.x, right.y), 0.).rgb;
    let total = w12.x + w12.y - w12.x*w12.y;
    return (s + (x0*w0.x+x3*w3.x)*w12.y + (y0*w0.y+y3*w3.y)*w12.x) / total;
}

@pass(role(post_taa), name(taa), vertex(vertex_main), cull(none), depth_write(false))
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

    // Test depth at the closest texel so
    // interpolation between foreground and background cannot invent a hit.
    let previous_z = textureLoad(history, pixel(old_uv), 0).a;
    var z_error = abs(previous_z - mv.z) / max(mv.z, 0.02);
    let speed = length(mv.xy * post.size.xy);
    // Jitter makes a fixed silhouette alternate between two surfaces.
    // Keep subpixel coverage only if an adjacent sample witnesses the old
    // surface moving with us. A newly exposed background behind a dragged
    // object fails this velocity test and starts with a clean history.
    if (z_error > 0.006) {
        var closest = z_error;
        for (var k = 0; k < 4; k++) {
            let axis = select(vec2<i32>(1,0), vec2<i32>(0,1), k >= 2);
            let q = clamp(p + axis * select(-1,1,(k & 1) == 0),
                          vec2<i32>(0), vec2<i32>(post.size.xy) - 1);
            let alt = textureLoad(velocity, q, 0);
            let separation = length((alt.xy - mv.xy) * post.size.xy);
            if (alt.w > 0.5 && separation < 0.55) {
                closest = min(closest, abs(previous_z - alt.z) / max(alt.z, 0.02));
            }
            if (previous_z >= post.size.w * 0.999 && speed < 0.25 && depth_at(q) >= 1.0) {
                closest = 0.0;
            }
        }
        z_error = min(z_error, closest + 0.015 * smoothstep(0.5, 5.0, speed));
        if (z_error >= 0.035) { return now; }
    }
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
    let range = sigma * mix(1.75, 0.85, smoothstep(0.0, 16.0, speed));
    lo = max(lo, mean - range);
    hi = min(hi, mean + range);
    let old = to_working(max(history_color(old_uv, speed), vec3<f32>(0.0)));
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

@pass(role(post_histogram), name(histogram), vertex(vertex_main), cull(none), depth_write(false))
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

@pass(role(post_adapt), name(adapt), vertex(vertex_main), cull(none), depth_write(false))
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

// Downsample HDR radiance with its signed circle of confusion. Preserve
// thin foreground silhouettes instead of averaging a near and a far CoC.
@pass(role(post_lens), name(lens), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_lens(input: Screen) -> @location(0) vec4<f32> {
    let origin = vec2<i32>(input.position.xy) * 2;
    var sum = vec4<f32>(0.0);
    var nearest = 65504.0;
    var average = 0.0;
    for (var i = 0; i < 4; i++) {
        let q = min(origin + vec2<i32>(i & 1, i >> 1), vec2<i32>(post.size.xy)-1);
        let r = coc(view_depth(depth_at(q)));
        let c = textureLoad(src, q, 0).rgb;
        // Suppress isolated subpixel fireflies but retain an HDR light's disk.
        let weight = 1.0 / (1.0 + 0.018 * max(c.x, max(c.y, c.z)));
        sum += vec4<f32>(c * weight, weight);
        nearest = min(nearest, r);
        average += 0.25 * r;
    }
    return vec4<f32>(sum.rgb / max(sum.w, 1e-5), select(average, nearest, nearest < -1.25));
}

// Sample a disk in half resolution. Centre samples and bilinear taps avoid
// the bright pinholes produced by sparse point sampling at large apertures.
@pass(role(post_bokeh), name(bokeh), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_bokeh(input: Screen) -> @location(0) vec4<f32> {
    let p = vec2<i32>(input.position.xy);
    let centre = textureLoad(src, p, 0);
    let radius = centre.w;
    let dim = vec2<i32>(textureDimensions(src));
    var reach = abs(radius);
    var axis = vec2<f32>(1.0, 0.0);
    for (var i = 0; i < 8; i++) {
        let offset = axis * max(1.0, min(4.0, post.dof.w * 0.25));
        let q = clamp(p + vec2<i32>(round(offset)), vec2<i32>(0), dim-1);
        reach = max(reach, -textureLoad(src, q, 0).w);
        axis = vec2<f32>(axis.x-axis.y, axis.x+axis.y) * 0.70710678;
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

@pass(role(post_dof), name(dof), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_dof(input: Screen) -> @location(0) vec4<f32> {
    let p = pixel(input.uv);
    let focus = textureLoad(src, p, 0).rgb;
    let r = coc(view_depth(depth_at(p)));
    let half_pixel = 0.5 / vec2<f32>(textureDimensions(aux));
    // Reconstruct the blurred layer, keeping in-focus detail at native size.
    var disk = textureSampleLevel(aux, post_sampler, input.uv, 0.0) * 0.5;
    let diag = half_pixel * vec2<f32>(-1.0, 1.0);
    disk += textureSampleLevel(aux, post_sampler, input.uv + half_pixel, 0.0) * 0.125;
    disk += textureSampleLevel(aux, post_sampler, input.uv - half_pixel, 0.0) * 0.125;
    disk += textureSampleLevel(aux, post_sampler, input.uv + diag, 0.0) * 0.125;
    disk += textureSampleLevel(aux, post_sampler, input.uv - diag, 0.0) * 0.125;
    let weight = max(smoothstep(0.45, 2.8, abs(r)), smoothstep(0.12, 0.8, disk.w));
    return vec4<f32>(mix(focus, disk.rgb, weight), 1.0);
}

@pass(role(post_motion), name(motion), vertex(vertex_main), cull(none), depth_write(false))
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

@pass(role(post_bright), name(bright), vertex(vertex_main), cull(none), depth_write(false))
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

@pass(role(post_down), name(down), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_down(input: Screen) -> @location(0) vec4<f32> {
    return vec4<f32>(tent(input.uv, 1.0), 1.0);
}

@pass(role(post_up), name(up), vertex(vertex_main), cull(none), depth_write(false))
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

// Work in stops relative to middle gray. Filter the moments of log
// luminance, not raw radiance, so a candle doesn't expose the whole room.
fn log_luma(rgb: vec3<f32>) -> f32 {
    return clamp(log2(max(dot(rgb,LUMA), 0.000001) / 0.18), -16., 16.);
}

@pass(role(post_moments), name(moments), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_moments(input: Screen) -> @location(0) vec4<f32> {
    let gain = scene_gain();
    let start = vec2<i32>(input.position.xy) * 4;
    let limit = vec2<i32>(textureDimensions(src))-1;
    var sums = vec2<f32>(0.);
    for (var i=0; i<16; i++) {
        let q = min(start + vec2<i32>(i&3, i>>2), limit);
        let y = log_luma(textureLoad(src,q,0).rgb*gain);
        sums += vec2<f32>(y,y*y);
    }
    return vec4<f32>(sums/16.,0.,1.);
}

// Fit an affine response in each local neighborhood. Large variance keeps
// the original edges. Averaging the coefficients instead of pixel values
// allows the full-resolution signal to guide the reconstruction.
@pass(role(post_guided), name(guided), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn post_guided(input: Screen) -> @location(0) vec4<f32> {
    let stride = max(post.size.y*post.local_ev.w*0.0025, 3.) / post.size.xy;
    var accum = vec3<f32>(0.);
    for (var y=-4; y<=4; y++) {
        for (var x=-4; x<=4; x++) {
            let d = vec2<f32>(f32(x),f32(y));
            let w = exp2(-0.12*dot(d,d));
            let sample_moments = textureSampleLevel(src,post_sampler,input.uv+d*stride,0.).rg;
            accum += vec3<f32>(sample_moments,1.)*w;
        }
    }
    let mean = accum.xy / accum.z;
    let variance = max(0.,mean.y-mean.x*mean.x);
    let a = variance/(variance+1.75);
    return vec4<f32>(a,(1.-a)*mean.x,0.,1.);
}

fn local_gain(uv: vec2<f32>, rgb: vec3<f32>) -> f32 {
    if (post.local_ev.w <= 0.) { return 1.; }
    let y = log_luma(rgb);
    let d = max(post.size.y*post.local_ev.w*0.0016, 2.)/post.size.xy;
    var ab = textureSampleLevel(aux,post_sampler,uv,0.).rg*4.;
    ab += textureSampleLevel(aux,post_sampler,uv+d,0.).rg;
    ab += textureSampleLevel(aux,post_sampler,uv-d,0.).rg;
    ab += textureSampleLevel(aux,post_sampler,uv+vec2<f32>(d.x,-d.y),0.).rg;
    ab += textureSampleLevel(aux,post_sampler,uv+vec2<f32>(-d.x,d.y),0.).rg;
    let base = dot(ab,vec2<f32>(y,1.))*0.125;
    // A soft transition near middle gray leaves normal mid-tones intact.
    let zone = base*smoothstep(0.4,2.5,abs(base));
    let slope = select(post.local_ev.y,post.local_ev.x,base>0.);
    let change = zone*(slope-1.)+(y-base)*(post.local_ev.z-1.);
    return exp2(clamp(change,-12.,12.));
}

// Fit to a measured neutral step wedge and a wide-gamut color chart in
// the reference view. The toe and shoulder share their value and slope
// at the join, and both approach the limits with zero slope.
fn film_response(rgb: vec3<f32>) -> vec3<f32> {
    let inset = mat3x3<f32>(
        vec3<f32>(0.646061,0.110262,0.094917),
        vec3<f32>(0.251587,0.773777,0.173150),
        vec3<f32>(0.102352,0.115961,0.731933));
    let outset = mat3x3<f32>(
        vec3<f32>(1.535549,-0.165695,-0.152498),
        vec3<f32>(-0.375186,1.184614,-0.241727),
        vec3<f32>(-0.160363,-0.018919,1.394225));
    let stops = log2(max(inset*rgb,vec3<f32>(1.e-6))) + 2.65;
    let bright = stops > vec3<f32>(0.);
    let t = min(vec3<f32>(1.),abs(stops)/select(vec3<f32>(7.14),vec3<f32>(5.86),bright));
    let a = select(vec3<f32>(0.428524),vec3<f32>(0.571476),bright);
    let b = select(vec3<f32>(-0.453581),vec3<f32>(0.067282),bright);
    let c = select(vec3<f32>(0.212461),vec3<f32>(-0.491375),bright);
    let d = select(vec3<f32>(-0.176092),vec3<f32>(1.313607),bright);
    let ramp = (a+t*(b+t*(c+t*d)))*(1.-t)*(1.-t);
    let film = select(ramp,1.-ramp,bright);
    let linear = select(film/12.92, pow((film+0.055)/1.055,vec3<f32>(2.4)),film>vec3<f32>(0.04045));
    return clamp(outset*linear,vec3<f32>(0.),vec3<f32>(1.));
}

fn display_at(uv: vec2<f32>, exposure: f32, balance: vec3<f32>) -> vec3<f32> {
    var rgb = scene_sample(uv) * exposure + textureSampleLevel(glow, post_sampler, uv, 0.0).rgb;
    rgb *= local_gain(uv,rgb);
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
    if (post.options.z > 0.5) { return film_response(max(rgb, vec3<f32>(0.0))); }
    return aces_filmic(max(rgb, vec3<f32>(0.0)));
}

@pass(role(post_color), name(color), vertex(vertex_main), cull(none), depth_write(false))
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

@pass(role(post_final), name(final_out), vertex(vertex_main), cull(none), depth_write(false))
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
