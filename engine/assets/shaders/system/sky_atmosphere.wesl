// Spherical Earth atmosphere, in km. Based on the transport model and
// low-dimensional LUT approach in S. Hillaire, EGSR 2020, sections 4–5.
// Radiance in the tables is for unit solar illuminance. Cloud and terrain
// shadows are not baked into the tables.
import falx::post_common::{PI, Screen, fullscreen_vertex};

@shader(domain(post_process), hidden)
struct SkyGpu {
    up_height: vec4<f32>,  // local zenith, observer altitude in km
    sun_radius: vec4<f32>, // direction to sun, angular radius in radians
    light_air: vec4<f32>,  // solar RGB, aerial optical depth scale
    medium: vec4<f32>,     // Rayleigh, Mie, ozone scales, Mie anisotropy
    ground: vec4<f32>,     // albedo, multiple scattering gain, solar zenith cosine, ortho
    ray_center: vec4<f32>, // unit-depth ray, vertical pixel footprint
    ray_x: vec4<f32>,      // ray derivative wrt NDC x, near (m)
    ray_y: vec4<f32>,      // ray derivative wrt NDC y, far (m)
};

@group(0) @binding(0) var<uniform> atmosphere: SkyGpu;
@group(0) @binding(1) var sky_sampler: sampler;
@group(0) @binding(2) var transmittance_lut: texture_2d<f32>;
@group(0) @binding(3) var multiscatter_lut: texture_2d<f32>;
@group(0) @binding(4) var sky_view_lut: texture_2d<f32>;
@group(0) @binding(5) var scene_color: texture_2d<f32>;
@group(0) @binding(6) var depth_tex: texture_depth_2d;

const RADIUS: f32 = 6360.0;
const HEIGHT: f32 = 100.0;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

@vertex
fn vertex_far(@builtin(vertex_index) vertex: u32) -> Screen {
    var out = fullscreen_vertex(vertex);
    out.position.z = 1.0;
    return out;
}

struct Air {
    rayleigh: vec3<f32>,
    mie: f32,
    extinction: vec3<f32>,
};

fn air_at(h: f32) -> Air {
    let r = atmosphere.medium.x * exp(-h / 8.0) * vec3<f32>(0.005802, 0.013558, 0.033100);
    let aerosol = atmosphere.medium.y * exp(-h / 1.2);
    let ozone = atmosphere.medium.z * max(0.0, 1.0 - abs(h - 25.0) / 15.0);
    let absorption = ozone * vec3<f32>(0.000650, 0.001881, 0.000085);
    // Aerosols have a single-scattering albedo of 0.9.
    return Air(r, aerosol * 0.003996, r + aerosol * 0.004440 + absorption);
}

// Differences of squared radii are factored to retain precision at eye height.
fn horizon(h: f32) -> f32 {
    return -sqrt(h * (2.0 * RADIUS + h)) / (RADIUS + h);
}

fn height_along(h: f32, projected: f32, t: f32) -> f32 {
    let delta = h * (2.0 * RADIUS + h) + t * (2.0 * projected + t);
    return max(0.0, delta) / (sqrt(RADIUS * RADIUS + max(0.0, delta)) + RADIUS);
}

// Distances to entry and exit; z marks a hit on the planet. The upper
// atmosphere can be entered from above when the ground origin is shifted.
fn segment(h: f32, mu: f32) -> vec3<f32> {
    let b = (RADIUS + h) * mu;
    let disc = b * b + (HEIGHT - h) * (2.0 * RADIUS + HEIGHT + h);
    if (disc < 0.0) { return vec3<f32>(0.0); }
    let root = sqrt(disc);
    let start = max(0.0, -b - root);
    let end = max(0.0, -b + root);
    let delta = h * (2.0 * RADIUS + h);
    if (b < 0.0 && b * b >= delta) {
        let hit = delta / max(1e-8, -b + sqrt(max(0.0, b * b - delta)));
        return vec3<f32>(start, hit, 1.0);
    }
    return vec3<f32>(start, end, 0.0);
}

// Square-root spacing near the grazing direction and low altitudes.
@pass(role(sky_transmittance), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn sky_transmittance(input: Screen) -> @location(0) vec4<f32> {
    let h = HEIGHT * input.uv.y * input.uv.y;
    let mu = mix(horizon(h), 1.0, input.uv.x * input.uv.x);
    let b = (RADIUS + h) * mu;
    let length_km = sqrt(b * b + (HEIGHT - h) * (2.0 * RADIUS + HEIGHT + h)) - b;
    var tau = vec3<f32>(0.0);
    var t = 0.0;
    for (var i = 1; i <= 40; i++) {
        let v = f32(i) / 40.0;
        let next = length_km * v * v;
        let a = air_at(height_along(h, b, 0.5 * (t + next)));
        tau += a.extinction * (next - t);
        t = next;
    }
    return vec4<f32>(exp(-tau), 1.0);
}

fn sunlight(h: f32, mu: f32) -> vec3<f32> {
    let edge = horizon(h);
    if (mu < edge) { return vec3<f32>(0.0); }
    let uv = sqrt(clamp(vec2<f32>((mu - edge) / (1.0 - edge), h / HEIGHT), vec2<f32>(0.0), vec2<f32>(1.0)));
    return textureSampleLevel(transmittance_lut, sky_sampler, uv, 0.0).rgb;
}

// Analytic integral for constant source and extinction within one segment.
// The small-tau limit also handles an artist setting all densities to zero.
fn path_weight(tau: vec3<f32>, transmission: vec3<f32>, dt: f32) -> vec3<f32> {
    let regular = (1.0 - transmission) / max(tau, vec3<f32>(1e-6));
    return dt * select(regular, 1.0 - 0.5 * tau, tau < vec3<f32>(0.001));
}

// Integrate incoming radiance and the returned energy fraction over an
// equal-area spiral. Subsequent orders are approximated as isotropic.
@pass(role(sky_multiscatter), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn sky_multiscatter(input: Screen) -> @location(0) vec4<f32> {
    let h = HEIGHT * input.uv.y * input.uv.y;
    let x = 2.0 * input.uv.x - 1.0;
    let sun = x * abs(x);
    let across = sqrt(max(0.0, 1.0 - sun * sun));
    var second = vec3<f32>(0.0);
    var returned = vec3<f32>(0.0);
    for (var i = 0; i < 32; i++) {
        let mu = (f32(i) + 0.5) / 16.0 - 1.0;
        let nu = mu * sun + sqrt(1.0 - mu * mu) * across * cos(2.39996323 * f32(i));
        let path = segment(h, mu);
        let b = (RADIUS + h) * mu;
        var throughput = vec3<f32>(1.0);
        var t = 0.0;
        for (var j = 1; j <= 12; j++) {
            let u = f32(j) / 12.0;
            let next = path.y * select(u * u, u * (2.0 - u), path.z > 0.5);
            let mid = (next + t) * 0.5;
            let altitude = height_along(h, b, mid);
            let solar_mu = ((RADIUS + h) * sun + mid * nu) / (RADIUS + altitude);
            let a = air_at(altitude);
            let tau = a.extinction * (next - t);
            let tr = exp(-tau);
            let weight = throughput * path_weight(tau, tr, next - t) * (a.rayleigh + a.mie);
            second += weight * sunlight(altitude, solar_mu) / (4.0 * PI);
            returned += weight;
            throughput *= tr;
            t = next;
        }
        if (path.z > 0.5) {
            let cos_i = ((RADIUS + h) * sun + path.y * nu) / RADIUS;
            second += throughput * sunlight(0.0, cos_i) * (max(0.0, cos_i) * atmosphere.ground.x / PI);
        }
    }
    return vec4<f32>(second / max(vec3<f32>(0.32), 32.0 - returned), 1.0);
}

fn isotropic(h: f32, mu: f32) -> vec3<f32> {
    let uv = vec2<f32>(0.5 + 0.5 * sign(mu) * sqrt(abs(mu)), sqrt(h / HEIGHT));
    return atmosphere.ground.y * textureSampleLevel(multiscatter_lut, sky_sampler, uv, 0.0).rgb;
}

struct Transport {
    radiance: vec3<f32>,
    transmission: vec3<f32>,
};

// Integrate an atmosphere segment along a view ray. The same source and
// extinction functions serve the infinite sky and finite opaque geometry.
fn integrate(path: vec2<f32>, mu: f32, nu: f32, steps: i32, scale: f32) -> Transport {
    let h = atmosphere.up_height.w;
    let b = (RADIUS + h) * mu;
    let solar = (RADIUS + h) * atmosphere.ground.z;
    let g = atmosphere.medium.w;
    let q = max(0.0001, 1.0 + g * g - 2.0 * g * nu);
    let phase_r = 3.0 * (1.0 + nu * nu) / (16.0 * PI);
    let phase_m = phase_r * 2.0 * (1.0 - g * g) / ((2.0 + g * g) * q * sqrt(q));
    var total = vec3<f32>(0.0);
    var throughput = vec3<f32>(1.0);
    var t = path.x;
    for (var i = 1; i <= steps; i++) {
        let u = f32(i) / f32(steps);
        // Resolve dense air near the lower endpoint on a slanted ray.
        let f = select(u * u, u * (2.0 - u), -b > (path.x + path.y) * 0.5);
        let next = mix(path.x, path.y, f);
        let mid = 0.5 * (next + t);
        let dt = (next - t) * scale;
        let altitude = height_along(h, b, mid);
        let solar_mu = (solar + mid * nu) / (RADIUS + altitude);
        let a = air_at(altitude);
        let tau = a.extinction * dt;
        let tr = exp(-tau);
        let direct = sunlight(altitude, solar_mu) * (a.rayleigh * phase_r + a.mie * phase_m);
        let diffuse = isotropic(altitude, solar_mu) * (a.rayleigh + a.mie);
        total += throughput * path_weight(tau, tr, dt) * (direct + diffuse);
        throughput *= tr;
        t = next;
    }
    return Transport(total, throughput);
}

// The lower and upper hemispheres meet at the actual curved horizon.
// Reflect azimuth about the solar meridian and allocate more samples near it.
@pass(role(sky_view), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn sky_view(input: Screen) -> @location(0) vec4<f32> {
    let h = atmosphere.up_height.w;
    let edge = asin(horizon(h));
    let v = 1.0 - 2.0 * input.uv.y;
    let span = 0.5 * PI - sign(v) * edge;
    let elevation = edge + v * abs(v) * span;
    let mu = sin(elevation);
    let sun = atmosphere.ground.z;
    let azimuth = PI * input.uv.x * input.uv.x;
    let nu = clamp(mu * sun + cos(elevation) * cos(azimuth) * sqrt(max(0.0, 1.0 - sun * sun)), -1.0, 1.0);
    let path = segment(h, mu);
    if (path.y <= path.x) { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }
    let air = integrate(path.xy, mu, nu, 32, 1.0);
    var result = air.radiance;
    if (path.z > 0.5) {
        let cos_i = ((RADIUS + h) * sun + path.y * nu) / RADIUS;
        let surface = sunlight(0.0, cos_i) * (max(0.0, cos_i) / PI) + isotropic(0.0, cos_i);
        result += air.transmission * surface * atmosphere.ground.x;
    }
    return vec4<f32>(result, 1.0);
}

fn ray_at(uv: vec2<f32>) -> vec3<f32> {
    let ndc = (uv - 0.5) * vec2<f32>(2.0, -2.0);
    return atmosphere.ray_center.xyz + atmosphere.ray_x.xyz * ndc.x + atmosphere.ray_y.xyz * ndc.y;
}

fn hdr_color(rgb: vec3<f32>) -> vec4<f32> {
    // Rg11b10Ufloat and RGBA16F have different finite maxima.
    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(64512.0)), 1.0);
}

fn solar_transmission(h: f32, mu: f32) -> vec3<f32> {
    if (h <= HEIGHT) { return sunlight(h, mu); }
    let path = segment(h, mu);
    if (path.y <= path.x) { return vec3<f32>(1.0); }
    let entry_mu = ((RADIUS + h) * mu + path.x) / (RADIUS + HEIGHT);
    return sunlight(HEIGHT, entry_mu);
}

// Resolve only boundary pixels. In a plane normal to the sun, the disc is
// circular and the pixel footprint is locally a parallelogram. Integrate its
// intersection with the visible disc in strips parallel to the horizon.
fn solar_disc(ray: vec3<f32>, dir: vec3<f32>, mu: f32, edge: f32) -> vec3<f32> {
    let sun = atmosphere.sun_radius.xyz;
    let radius = atmosphere.sun_radius.w;
    let chord = 2.0 * sin(0.5 * radius);
    let pixel = atmosphere.ray_center.w;
    let margin = pixel / length(ray);
    let separation = length(dir - sun);
    if (separation > chord + margin || mu + margin < edge) { return vec3<f32>(0.0); }
    let h = atmosphere.up_height.w;
    let sin_r = sin(radius);
    let radiance = 1.0 / (PI * sin_r * sin_r);
    if (pixel == 0.0 || (separation + margin <= chord && mu >= edge + margin)) {
        return solar_transmission(h, mu) * radiance;
    }

    let up = atmosphere.up_height.xyz;
    let sun_y = atmosphere.ground.z;
    let across = cross(up, sun);
    let horizontal = length(across);
    let top = sun_y * cos(radius) + horizontal * sin_r;
    if (sun_y < edge && top <= edge) { return vec3<f32>(0.0); }

    let right = normalize(atmosphere.ray_x.xyz);
    let vertical = normalize(atmosphere.ray_y.xyz);
    let east = normalize(select(cross(right, sun), across, horizontal > 1e-6));
    let north = cross(sun, east);
    // Coordinates in pixel-step units. Differentiate the perspective divide
    // to preserve the footprint at oblique angles and with a rolled camera.
    let z = dot(ray, sun) / pixel;
    if (z <= 0.0) { return vec3<f32>(0.0); }
    let r = z * tan(radius);
    let c = vec2<f32>(dot(ray, east), dot(ray, north)) / pixel;
    let dx = vec2<f32>(dot(right, east), dot(right, north)) - c * (dot(right, sun) / z);
    let dy = vec2<f32>(dot(vertical, east), dot(vertical, north)) - c * (dot(vertical, sun) / z);
    let area = abs(dx.x * dy.y - dx.y * dy.x);
    let extent = 0.5 * (abs(dx.y) + abs(dy.y));
    var low = max(-r, c.y - extent);
    let high = min(r, c.y + extent);
    if (mu < edge + margin && horizontal > 1e-6) {
        // Intersect up·p = edge * |p| in the sun plane. Linearise at
        // a point on the disc even if the centre ray misses it entirely.
        let p = c * min(1.0, r / max(length(c), 1e-8));
        let d = sqrt(z * z + dot(p, p));
        let slope_y = horizontal - edge * p.y / d;
        let gap = edge * d - (sun_y * z + horizontal * p.y);
        low = max(low, p.y + gap / max(slope_y, 1e-6));
    }
    if (high <= low || area <= 0.0) { return vec3<f32>(0.0); }

    // At fixed y each pair of opposite pixel edges bounds an x interval.
    // A horizontal pair already contributed its bound to [low, high].
    let ey = vec2<f32>(dx.y, dy.y);
    let inv = 1.0 / select(vec2<f32>(1e-6), ey, abs(ey) > vec2<f32>(1e-6));
    let slope = vec2<f32>(dx.x, dy.x) * inv;
    let half_span = abs(inv) * (0.5 * area);
    // Two-point Gauss integration in eight strips resolves the curved tips
    // even when the entire disc fits inside one pixel.
    let step_y = (high - low) / 8.0;
    var flux = vec3<f32>(0.0);
    for (var i = 0; i < 16; i++) {
        let node = select(0.211324865, 0.788675135, (i & 1) != 0);
        let y = low + (f32(i / 2) + node) * step_y;
        let width = sqrt(max(0.0, (r - y) * (r + y)));
        let mid = vec2<f32>(c.x) + slope * (y - c.y);
        let lower = mid - half_span;
        let upper = mid + half_span;
        let a = max(-width, max(lower.x, lower.y));
        let b = min(width, min(upper.x, upper.y));
        if (b > a) {
            let x = (a + b) * 0.5;
            let sample_mu = (sun_y * z + horizontal * y) * inverseSqrt(z * z + x * x + y * y);
            flux += (b - a) * solar_transmission(h, max(edge, sample_mu));
        }
    }
    return min(vec3<f32>(1.0), flux * (0.5 * step_y / area)) * radiance;
}

fn background(ray: vec3<f32>) -> vec4<f32> {
    let dir = normalize(ray);
    let up = atmosphere.up_height.xyz;
    let h = atmosphere.up_height.w;
    let sun = atmosphere.sun_radius.xyz;
    let mu = clamp(dot(up, dir), -1.0, 1.0);
    let tangent = dir - mu * up;
    let solar = sun - atmosphere.ground.z * up;
    let denom = sqrt(max(1e-16, dot(tangent, tangent) * dot(solar, solar)));
    let azimuth = acos(clamp(dot(tangent, solar) / denom, -1.0, 1.0));
    let edge = asin(horizon(h));
    let delta = asin(mu) - edge;
    let span = 0.5 * PI - sign(delta) * edge;
    // Do not interpolate through the planet silhouette.
    let min_v = 1.0 / f32(textureDimensions(sky_view_lut).y);
    let v = select(-1.0, 1.0, delta >= 0.0) * max(min_v, sqrt(abs(delta) / span));
    let uv = vec2<f32>(sqrt(azimuth / PI), 0.5 - 0.5 * v);
    let rgb = textureSampleLevel(sky_view_lut, sky_sampler, uv, 0.0).rgb;
    return hdr_color((rgb + solar_disc(ray, dir, mu, horizon(h))) * atmosphere.light_air.rgb);
}

@pass(role(sky_background), vertex(vertex_far), cull(none), depth_write(false))
@fragment
fn sky_background(input: Screen) -> @location(0) vec4<f32> {
    return background(ray_at(input.uv));
}

// No second sky draw or in-place color read. Existing local fog and exterior
// haze remain authored layers on top. Distances in the depth buffer are metres.
@pass(role(sky_aerial), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn sky_aerial(input: Screen) -> @location(0) vec4<f32> {
    let p = vec2<i32>(input.position.xy);
    let d = textureLoad(depth_tex, p, 0);
    let ray = ray_at(input.uv);
    if (d >= 1.0) { return background(ray); }

    let src = textureLoad(scene_color, p, 0);
    let near = atmosphere.ray_x.w;
    let far = atmosphere.ray_y.w;
    let z = select(near * far / mix(far, near, d), mix(near, far, d), atmosphere.ground.w > 0.5);
    let distance_km = z * length(ray) * 0.001;
    let dir = normalize(ray);
    let mu = clamp(dot(dir, atmosphere.up_height.xyz), -1.0, 1.0);
    let path = segment(atmosphere.up_height.w, mu);
    let end = min(distance_km, path.y);
    if (end <= path.x) { return src; }

    let nu = clamp(dot(dir, atmosphere.sun_radius.xyz), -1.0, 1.0);
    let count = clamp(i32(ceil((end - path.x) * 0.5)), 1, 12);
    let air = integrate(vec2<f32>(path.x, end), mu, nu, count, atmosphere.light_air.w);
    let rgb = src.rgb * air.transmission + air.radiance * atmosphere.light_air.rgb;
    return vec4<f32>(hdr_color(rgb).rgb, src.a);
}
