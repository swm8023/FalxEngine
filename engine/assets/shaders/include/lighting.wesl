// Falx Shader 2.0 Shared Lighting, Shadow, IBL, SSR, Planar Reflection & Optics (`falx::lighting`).
//
// Zero `var<private>` globals and zero `@group(...)` declarations so Forward (`falx::passes`),
// Deferred (`deferred_lighting.wesl`), and `CustomForward` shaders share one exact lighting path.

import super::scene_common::{view, View, PunctualLight, Object, object_planar_receiver};
import super::irradiance_volume::{VolumeLighting, sample_irradiance_volume};
import super::reflection_probes::{LocalReflections, choose_reflections, local_radiance};
import super::shading::{
    ShadingParams, AoState, unit_vector, fresnel_schlick_roughness, coat_fresnel,
    fabric_brdf, evaluate_direct_brdf, scalar_specular_occlusion,
    screen_specular_occlusion, combine_specular_occlusion,
};

public struct PlanarHit {
    sample_color: vec4<f32>,
    near_visibility: vec4<f32>,
    far_visibility: vec4<f32>,
};

public fn empty_planar_hit() -> PlanarHit {
    return PlanarHit(vec4<f32>(0.0), vec4<f32>(1.0), vec4<f32>(1.0));
}

public fn plane_visibility(hit: PlanarHit, distance: f32) -> f32 {
    let level = clamp(log2(max(distance, 0.125)) + 3.0, 0.0, 7.0);
    let k = u32(level);
    let near = hit.near_visibility;
    let far = hit.far_visibility;
    let a = select(near[k & 3u], far[k & 3u], k >= 4u);
    let b = select(near[(k + 1u) & 3u], far[min(k + 1u, 7u) & 3u], k >= 3u);
    return mix(1.0, mix(a, b, fract(level)), hit.sample_color.w);
}

public fn sample_plane_tex(
    view: View,
    plane_tex: texture_2d<f32>,
    ibl_sampler: sampler,
    tr: vec4<f32>,
    plane: vec4<f32>,
    optics_transmission: f32,
    p: vec3<f32>,
    n: vec3<f32>,
    r: vec3<f32>,
    roughness: f32,
) -> PlanarHit {
    let miss = empty_planar_hit();
    let h = dot(vec4<f32>(p, 1.0), plane);
    if (view.planar_transform.x < 0.0 || optics_transmission > 0.0 || tr.x <= 0.0
        || abs(h) > 0.009 || dot(n, plane.xyz) < 0.95) {
        return miss;
    }
    let v0 = view.view_projection * vec4<f32>(p - h * plane.xyz, 1.0);
    let flat_uv = v0.xy * (0.5 / v0.w) + 0.5;
    let center_uv = flat_uv * tr.xy + tr.zw;
    let center = textureSampleLevel(plane_tex, ibl_sampler, center_uv, 0.0);
    let dir = view.view_projection * vec4<f32>(reflect(r, plane.xyz), 0.0);
    let travel = select(max(0.0, center.w - 2.0 - v0.w), 32.0, center.w < 1.999);
    let end = v0 + dir * (travel / max(0.2, dir.w));
    let q = end.xy * (0.5 / max(0.01, end.w)) + 0.5;
    let uv = q * tr.xy + tr.zw;
    let edge = min(uv, vec2<f32>(1.0) - uv);
    let coverage = smoothstep(0.0, 0.06, min(edge.x, edge.y))
        * (1.0 - smoothstep(0.003, 0.009, abs(h)))
        * smoothstep(0.95, 0.995, dot(n, plane.xyz))
        * (1.0 - smoothstep(0.52, 0.86, roughness));
    if (coverage <= 0.0) {
        return miss;
    }

    let rows = transpose(view.view_projection);
    let focal = vec2<f32>(length(rows[0].xyz), length(rows[1].xyz)) * 0.5;
    let cone = roughness * roughness * travel / max(0.01, v0.w + travel);
    let radius = min(vec2<f32>(0.117), focal * cone * 1.58) * tr.xy;
    let jitter = fract(dot(floor(uv * vec2<f32>(textureDimensions(plane_tex))), vec2<f32>(0.75487767, 0.5698403)));
    let angle = fract(jitter + view.eye.w) * 6.2831853;
    var offset = vec2<f32>(cos(angle), sin(angle));
    let step_m = mat2x2<f32>(vec2<f32>(-0.73736888, 0.67549029), vec2<f32>(-0.67549029, -0.73736888));
    var total = vec3<f32>(0.0);
    var near_vis = vec4<f32>(0.0);
    var far_vis = vec4<f32>(0.0);
    let first = vec4<f32>(0.125, 0.25, 0.5, 1.0);
    let last = first * 16.0;
    var weight = 0.0;
    for (var i = 0; i < 64; i++) {
        let k = (f32(i) + 0.5) / 64.0;
        let tap = textureSampleLevel(plane_tex, ibl_sampler, uv + radius * offset * sqrt(k), 0.0);
        let w = 1.0 / ((1.0 + 2.55 * k) * (1.0 + 2.55 * k));
        total += tap.rgb * w;
        let gap = select(max(0.0, tap.w - 2.0 - v0.w), 32.0, tap.w < 1.999);
        let d = vec4<f32>(gap / max(0.2, dir.w));
        near_vis += w * smoothstep(first * 0.71, first * 1.41, d);
        far_vis += w * smoothstep(last * 0.71, last * 1.41, d);
        weight += w;
        offset = step_m * offset;
    }
    return PlanarHit(vec4<f32>(total / weight, coverage), near_vis / weight, far_vis / weight);
}

fn sun_compare(shadow_map: texture_depth_2d, shadow_sampler: sampler_comparison, uv: vec2<f32>, depth: f32) -> f32 {
    let dims = vec2<f32>(textureDimensions(shadow_map));
    let p = clamp(uv * dims.x, vec2<f32>(0.5), vec2<f32>(dims.x - 0.5));
    return textureSampleCompareLevel(shadow_map, shadow_sampler, p / dims, depth);
}

fn local_shadow(
    view: View,
    shadow_map: texture_depth_2d,
    shadow_sampler: sampler_comparison,
    light: PunctualLight,
    page: vec4<f32>,
    to_light: vec3<f32>,
    normal: vec3<f32>,
    screen: vec2<f32>,
) -> f32 {
    let size = page.x;
    let near = page.y;
    // The CPU selects the projection once. A negative scale denotes one cone
    // page. Point lights and wide spots retain the +X,-X,+Y,-Y,+Z,-Z layout.
    let half_size = 0.5 * size * abs(page.z);
    var tile = u32(light.color_intensity.w) - 1u;
    var front = vec3<f32>(0.0);
    var up = vec3<f32>(0.0, 1.0, 0.0);
    var right = vec3<f32>(0.0);
    if (page.z < 0.0) {
        // Match look_at_rh, including its re-orthogonalized up vector.
        front = normalize(light.dir_range.xyz);
        let hint = select(up, vec3<f32>(0.0, 0.0, 1.0), abs(light.dir_range.y) > 0.98);
        right = normalize(cross(front, hint));
        up = cross(right, front);
    } else {
        let side = abs(to_light);
        let axis = select(select(2u, 1u, side.y >= side.z), 0u, side.x >= max(side.y, side.z));
        let sign_axis = select(1.0, -1.0, to_light[axis] > 0.0);
        front[axis] = sign_axis;
        up = select(up, vec3<f32>(0.0, 0.0, 1.0), axis == 1u);
        right = cross(front, up);
        tile += 2u * axis + select(0u, 1u, sign_axis < 0.0);
    }
    let axial = -dot(front, to_light);
    if (axial <= near) {
        return 1.0;
    }
    let dims = vec2<f32>(textureDimensions(shadow_map));
    let columns = u32(dims.x) / u32(size);
    let origin = vec2<f32>(f32(tile % columns), f32(tile / columns)) * size + vec2<f32>(0.0, dims.x);
    let lo = origin + 0.5;
    let hi = origin + size - 0.5;
    let n = select(-normal, normal, dot(to_light, normal) > 0.0);
    let nl = min(1.0, dot(n, to_light) * inverseSqrt(dot(to_light, to_light)));
    let texel = axial / half_size;
    let point = -to_light + n * texel * sqrt(max(0.0, 1.0 - nl * nl));
    let a = max(dot(point, front), near);
    let uv = origin + 0.5 * size + vec2<f32>(dot(right, point), -dot(up, point)) * (half_size / a);
    let k = 1.0 / (1.0 - near / max(0.001, light.dir_range.w));
    let nz = near * k;
    let bias = max(0.24 * texel, page.w * a) * (1.8 - nl);
    let z = k - nz / a - bias * nz / (a * a);
    let slope = vec2<f32>(dot(n, right), -dot(n, up)) * (nz / (half_size * max(-dot(n, point), a * 0.17)));
    let phase = fract(dot(screen, vec2<f32>(0.75487767, 0.5698403)) + view.eye.w);
    var dir = vec2<f32>(cos(6.2831853 * phase), sin(6.2831853 * phase));
    let turn = mat2x2<f32>(vec2<f32>(-0.73736888, 0.67549029), vec2<f32>(-0.67549029, -0.73736888));
    let emitter = light.cone_params.z * half_size / a;
    let border = max(0.5, 0.08 * size - 1.0);
    var width = 1.0;
    if (emitter > 0.25) {
        let search = min(border, max(2.0, 1.5 * emitter));
        var blocker = vec2<f32>(0.0);
        for (var i = 0; i < 12; i++) {
            let r = f32(i) / 12.0;
            // Spread the cone's samples along the whole radius so that a
            // moving penumbra keeps finding blockers away from the center.
            let radius = select(r * r, r, page.z < 0.0) * search;
            let p = vec2<i32>(clamp(uv + dir * radius, lo, hi));
            let delta = vec2<f32>(p) + 0.5 - uv;
            let d = textureLoad(shadow_map, p, 0);
            let penumbra = emitter * ((min(1.0, z + dot(slope, delta)) - d) * a / nz);
            let w = smoothstep(0.0, 0.55, penumbra)
                * (1.0 - smoothstep(penumbra + 0.5, penumbra + 1.8, length(delta)))
                / max(1.0, penumbra);
            blocker += vec2<f32>(penumbra, 1.0) * w;
            dir = turn * dir;
        }
        width = clamp(blocker.x / max(blocker.y, 1e-6), 1.0, max(1.0, border));
    }
    let taps = select(6, 20, width > 1.1);
    var visible = 0.0;
    for (var i = 0; i < taps; i++) {
        let delta = dir * width * sqrt((f32(i) + 0.5) / f32(taps));
        let q = clamp(uv + delta, lo, hi);
        let receiver = clamp(z + dot(slope, q - uv), 0.0, 1.0);
        visible += textureSampleCompareLevel(shadow_map, shadow_sampler, q / dims, receiver);
        dir = turn * dir;
    }
    return visible / f32(taps);
}

fn sample_shadow_pcf(
    view: View,
    shadow_map: texture_depth_2d,
    shadow_sampler: sampler_comparison,
    world_pos: vec3<f32>,
    n_dot_l: f32,
) -> f32 {
    let sc = view.shadow_view_projection * vec4<f32>(world_pos, 1.0);
    let inv_w = 1.0 / max(abs(sc.w), 0.0001);
    let ndc = sc.xyz * inv_w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let in_bounds = uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0 && ndc.z >= 0.0 && ndc.z <= 1.0;
    let clamped_uv = clamp(uv, vec2<f32>(0.001), vec2<f32>(0.999));
    let bias = view.shadow_params.z * max(1.0 - n_dot_l, 0.25);
    let depth = clamp(ndc.z - bias, 0.0, 1.0);
    let texel = view.shadow_params.w;

    var sum = 0.0;
    sum += sun_compare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(-texel, -texel), depth);
    sum += sun_compare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(0.0, -texel), depth);
    sum += sun_compare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(texel, -texel), depth);
    sum += sun_compare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(-texel, 0.0), depth);
    sum += sun_compare(shadow_map, shadow_sampler, clamped_uv, depth);
    sum += sun_compare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(texel, 0.0), depth);
    sum += sun_compare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(-texel, texel), depth);
    sum += sun_compare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(0.0, texel), depth);
    sum += sun_compare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(texel, texel), depth);
    let factor = sum / 9.0;
    let enabled = view.shadow_params.y > 0.5;
    return select(1.0, factor, enabled && in_bounds);
}

fn soft_shadow(
    view: View,
    shadow_map: texture_depth_2d,
    shadow_sampler: sampler_comparison,
    pos: vec3<f32>,
    surface_normal: vec3<f32>,
    light: vec3<f32>,
    screen: vec2<f32>,
) -> f32 {
    let texel = view.shadow_params.w;
    let nl = clamp(dot(surface_normal, light), 0.0, 1.0);
    let offset = 4.0 * texel * sqrt(max(0.0, 1.0 - nl * nl));
    let receiver = pos + surface_normal * offset;
    let ndc = (view.shadow_view_projection * vec4<f32>(receiver, 1.0)).xyz;
    let uv = vec2<f32>(0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y);
    if (view.shadow_params.y < 0.5 || ndc.z <= 0.0 || ndc.z >= 1.0
        || any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0))) {
        return 1.0;
    }
    let z = ndc.z - view.shadow_params.z * max(1.0 - nl, 0.18);
    let radius = clamp(view.light_direction.w, 1e-5, 0.05);
    let dim = vec2<i32>(i32(textureDimensions(shadow_map).x));
    let ln = (view.shadow_view_projection * vec4<f32>(surface_normal, 0.0)).xyz;
    let slope = vec2<f32>(ln.x, -ln.y) * ((12.0 * 24.0 / 59.5) / max(nl, 0.16));
    let max_slope_dz = 0.0006 * smoothstep(0.0, 0.20, nl);
    let search = clamp(radius * 4.0 / 24.0, texel, texel * 32.0);
    let phase = fract(dot(screen, vec2<f32>(0.75487767, 0.5698403)) + view.eye.w);
    let angle = phase * 6.2831853;
    var offset_dir = vec2<f32>(cos(angle), sin(angle));
    let turn = mat2x2<f32>(vec2<f32>(-0.73736888, 0.67549029), vec2<f32>(-0.67549029, -0.73736888));
    var blocker = vec2<f32>(0.0);
    for (var i = 0; i < 24; i++) {
        let radial = f32(i) / 24.0;
        let p = vec2<i32>((uv + offset_dir * (search * radial)) * vec2<f32>(dim));
        let depth = textureLoad(shadow_map, clamp(p, vec2<i32>(0), dim - 1), 0);
        let delta = (vec2<f32>(p) + 0.5) * texel - uv;
        let dz = clamp(dot(slope, delta), -max_slope_dz, max_slope_dz);
        let gap = (z + dz - depth) * 59.5;
        let penumbra = radius * max(0.0, gap) / 24.0;
        let w = smoothstep(0.0, 0.024, gap)
            * (1.0 - smoothstep(penumbra + texel * 0.4, penumbra + texel * 1.4, length(delta)))
            / (0.12 + max(0.0, gap));
        blocker += vec2<f32>(gap, 1.0) * w;
        offset_dir = turn * offset_dir;
    }
    let separation = blocker.x / max(0.001, blocker.y);
    let size = clamp(radius * separation / 24.0, texel * 0.85, texel * 40.0);
    var visible = 0.0;
    for (var j = 0; j < 32; j++) {
        let delta = size * offset_dir * sqrt((f32(j) + 0.5) / 32.0);
        let dz = clamp(dot(slope, delta), -max_slope_dz, max_slope_dz);
        visible += sun_compare(shadow_map, shadow_sampler, uv + delta, z + dz);
        offset_dir = turn * offset_dir;
    }
    return visible / 32.0;
}

fn rect_hemisphere_visibility(
    delta: vec3<f32>,
    facing: f32,
    right: vec3<f32>,
    up: vec3<f32>,
    size: vec2<f32>,
    r: vec3<f32>,
    cosine: f32,
    geom_n: vec3<f32>,
) -> f32 {
    if (cosine <= 0.001) {
        return 0.0;
    }
    let hit = r * (facing / cosine) - delta;
    let loc = clamp(vec2<f32>(dot(hit, right), dot(hit, up)), -size, size);
    let to_rect = delta + right * loc.x + up * loc.y;
    return smoothstep(-0.02, 0.08, dot(geom_n, unit_vector(to_rect)));
}

fn rect_reflection(
    delta: vec3<f32>,
    facing: f32,
    right: vec3<f32>,
    up: vec3<f32>,
    size: vec2<f32>,
    r: vec3<f32>,
    cosine: f32,
    nv: f32,
    roughness: f32,
    f0: vec3<f32>,
    feather: f32,
) -> vec3<f32> {
    if (cosine <= 0.001) {
        return vec3<f32>(0.0);
    }
    let distance = facing / cosine;
    let hit = r * distance - delta;
    let location = vec2<f32>(dot(hit, right), dot(hit, up));
    let slant = vec2<f32>(dot(r, right), dot(r, up)) / cosine;
    let alpha = max(0.002, roughness * roughness);
    let width = max(1.8 * alpha * distance, 0.001);
    let variance = (width * width + feather * feather) * (1.0 + slant * slant);
    let lo = location - size;
    let hi = location + size;
    let coverage = 0.5 * (hi * inverseSqrt(hi * hi + variance) - lo * inverseSqrt(lo * lo + variance));
    let f = fresnel_schlick_roughness(nv, f0, roughness);
    let masking = nv / max(nv * (1.0 - alpha) + alpha, 1e-5);
    return f * max(coverage.x * coverage.y, 0.0) * masking;
}

fn evaluate_rect_light(
    sp: ShadingParams,
    ao: AoState,
    light: PunctualLight,
    axis: vec4<f32>,
    delta: vec3<f32>,
    dist2: f32,
    v: vec3<f32>,
    falloff: f32,
    diffuse_weight: f32,
    mirror: PlanarHit,
) -> vec3<f32> {
    let forward = light.dir_range.xyz;
    let facing = -dot(delta, forward);
    if (facing <= 0.0) {
        return vec3<f32>(0.0);
    }
    let size = vec2<f32>(length(axis.xyz), axis.w);
    let area = 4.0 * size.x * size.y;
    let incident = light.color_intensity.rgb * falloff;
    var result = vec3<f32>(0.0);
    if (diffuse_weight > 0.0) {
        let l = unit_vector(delta);
        let diffuse = (sp.base_color * (1.0 - sp.metallic) * (0.30557749 * max(0.0, dot(sp.n, l)))
            + fabric_brdf(sp, v, l, ao.geom_n))
            * (diffuse_weight * facing / max(sqrt(dist2), 1e-5)) / (dist2 + area * 0.31830989);
        result = incident * diffuse;
    }
    let coat = sp.coat_weight;
    let ray = reflect(-v, sp.n);
    let top_ray = reflect(-v, sp.coat_n);
    let cosine = -dot(ray, forward);
    let top_cosine = -dot(top_ray, forward);
    if (cosine <= 0.001 && (coat <= 0.0 || top_cosine <= 0.001)) {
        return result;
    }
    let captured = mirror.sample_color;
    var plane_vis = 1.0;
    if (captured.w > 0.0) {
        plane_vis = plane_visibility(mirror, max(0.0, sqrt(dist2) - light.cone_params.z));
    }
    let static_ao = min(ao.material_ao, ao.horizon);
    let base_nv = clamp(dot(sp.n, v), 0.0, 1.0);
    let base_so = combine_specular_occlusion(ao, ray, base_nv, sp.roughness, static_ao);
    let base_vis = mix(min(ao.horizon, base_so), min(ao.horizon, plane_vis), captured.w);
    let radiance = incident / max(area, 1e-6);
    let base_unresolved = max(vec3<f32>(0.0), radiance * base_vis - captured.rgb * captured.w);
    var coat_unresolved = vec3<f32>(0.0);
    if (coat > 0.0) {
        let coat_nv = clamp(dot(sp.coat_n, v), 0.0, 1.0);
        let coat_so = combine_specular_occlusion(ao, top_ray, coat_nv, max(sp.coat_roughness, 0.045), static_ao);
        let coat_vis = mix(min(ao.horizon, coat_so), min(ao.horizon, plane_vis), captured.w);
        coat_unresolved = max(vec3<f32>(0.0), radiance * coat_vis - captured.rgb * captured.w);
    }
    if (all(base_unresolved == vec3<f32>(0.0)) && all(coat_unresolved == vec3<f32>(0.0))) {
        return result;
    }
    let right = unit_vector(axis.xyz);
    let up = cross(right, forward);
    let base_hemi = rect_hemisphere_visibility(delta, facing, right, up, size, ray, cosine, ao.geom_n);
    var light_spec = rect_reflection(delta, facing, right, up, size, ray, cosine, base_nv, sp.roughness, sp.f0, light.cone_params.z)
        * base_unresolved * base_hemi;
    if (coat > 0.0) {
        let nv = clamp(dot(sp.coat_n, v), 0.0, 1.0);
        let top_hemi = rect_hemisphere_visibility(delta, facing, right, up, size, top_ray, top_cosine, ao.geom_n);
        let top = rect_reflection(delta, facing, right, up, size, top_ray, top_cosine, nv, sp.coat_roughness, vec3<f32>(0.04), light.cone_params.z);
        light_spec = light_spec * (1.0 - coat * coat_fresnel(nv)) + top * coat * coat_unresolved * top_hemi;
    }
    return result + light_spec;
}

public fn probe_ray(view: View, origin: vec3<f32>, r: vec3<f32>) -> vec3<f32> {
    if (view.probe_position.w < 0.5) {
        return r;
    }
    let wall = select(view.probe_min.xyz, view.probe_max.xyz, r >= vec3<f32>(0.0));
    let t = abs(wall - origin) / max(abs(r), vec3<f32>(1e-6));
    let hit = origin + r * min(t.x, min(t.y, t.z));
    return unit_vector(hit - view.probe_position.xyz);
}

fn screen_reflection(
    view: View,
    reflection_depth: texture_depth_2d,
    reflection_velocity: texture_2d<f32>,
    reflection_history: texture_2d<f32>,
    ibl_sampler: sampler,
    p: vec3<f32>,
    n: vec3<f32>,
    r: vec3<f32>,
    roughness: f32,
) -> vec4<f32> {
    let miss = vec4<f32>(0.0);
    let fade = (1.0 - smoothstep(0.14, 0.46, roughness)) * view.reflection.w;
    if (fade <= 0.0 || dot(n, r) < 0.005) {
        return miss;
    }
    let dimensions = vec2<f32>(textureDimensions(reflection_depth));
    let near = view.reflection.x;
    let far = view.reflection.y;
    let reach = view.reflection.z;
    let start = view.view_projection * vec4<f32>(p, 1.0);
    let bias = clamp(start.w * 0.0011, 0.0012, 0.014);
    let origin = start + view.view_projection * vec4<f32>(n * bias, 0.0);
    let direction = view.view_projection * vec4<f32>(r, 0.0);
    var last_t = 0.0;
    var low = 0.0;
    var high = 0.0;
    var found = false;
    var uv = vec2<f32>(0.0);
    let stride = max(0.006, min(0.036, 0.0035 * start.w));
    let depth_end = vec2<i32>(dimensions) - 1;
    for (var i = 0; i < 26; i += 2) {
        let t0 = min(reach, last_t * 1.258 + stride);
        let t1 = min(reach, t0 * 1.258 + stride);
        let c0 = origin + direction * t0;
        let c1 = origin + direction * t1;
        let uv0 = c0.xy / max(c0.w, near) * vec2<f32>(0.5, -0.5) + 0.5;
        let uv1 = c1.xy / max(c1.w, near) * vec2<f32>(0.5, -0.5) + 0.5;
        let d0 = textureLoad(reflection_depth, clamp(vec2<i32>(uv0 * dimensions), vec2<i32>(0), depth_end), 0);
        let d1 = textureLoad(reflection_depth, clamp(vec2<i32>(uv1 * dimensions), vec2<i32>(0), depth_end), 0);
        let s0 = c0.w - near * far / mix(far, near, d0);
        let s1 = c1.w - near * far / mix(far, near, d1);
        if (c0.w <= near || any(abs(uv0 - 0.5) >= vec2<f32>(0.5))) {
            return miss;
        }
        let first = s0 > bias;
        if (!first && (t0 >= reach || c1.w <= near || any(abs(uv1 - 0.5) >= vec2<f32>(0.5)))) {
            return miss;
        }
        if (first || s1 > bias) {
            low = select(t0, last_t, first);
            high = select(t1, t0, first);
            if (select(s1, s0, first) >= clamp(1.75 * (high - low), 0.042, 0.38)) {
                return miss;
            }
            uv = select(uv1, uv0, first);
            found = true;
            break;
        }
        if (t1 >= reach || t1 * roughness * roughness >= 0.17) {
            return miss;
        }
        last_t = t1;
    }
    if (!found) {
        return miss;
    }
    let coarse_edge = min(uv, vec2<f32>(1.0) - uv);
    for (var i = 0; i < 4; i++) {
        let mid = (low + high) * 0.5;
        let clip = origin + direction * mid;
        let q = clip.xy / clip.w * vec2<f32>(0.5, -0.5) + 0.5;
        let depth = textureLoad(reflection_depth, vec2<i32>(q * dimensions), 0);
        if (clip.w - near * far / mix(far, near, depth) > bias) {
            uv = q;
            high = mid;
        } else {
            low = mid;
        }
    }
    if (high * roughness * roughness >= 0.17 || high <= bias * 1.8 || high >= reach) {
        return miss;
    }
    let mv = textureLoad(reflection_velocity, vec2<i32>(uv * dimensions), 0);
    let old_uv = uv - mv.xy;
    let old_edge = min(old_uv, vec2<f32>(1.0) - old_uv);
    let hit_edge = min(uv, vec2<f32>(1.0) - uv);
    let both = min(old_edge, hit_edge);
    // A coarse endpoint can exit before the refined intersection. Use its
    // margin only on an outward-moving axis inside the original fade band.
    let outward = saturate((old_edge - hit_edge) * dimensions - vec2<f32>(1.0));
    let inside_band = vec2<f32>(1.0) - smoothstep(vec2<f32>(0.0), vec2<f32>(0.048), hit_edge);
    // Only the part swept beyond the coarse endpoint can use the
    // midpoint of the projected segment. Weight it by the normalized
    // slope of smoothstep, so confidence stays smooth near both ends.
    let gap = both - min(both, coarse_edge);
    let swept = min(gap, saturate(old_edge - hit_edge - gap));
    let band_t = saturate(hit_edge * (1.0 / 0.048));
    let midpoint = 2.0 * band_t * (vec2<f32>(1.0) - band_t);
    let edge = both - outward * (gap * inside_band + swept * (midpoint - inside_band));
    if (mv.w < 0.5 || min(edge.x, edge.y) <= 0.0) {
        return miss;
    }
    let previous = textureLoad(reflection_history, vec2<i32>(old_uv * dimensions), 0);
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
    let pixel = vec2<f32>(dimensions.y / dimensions.x, 1.0) * radius;
    var total = textureSampleLevel(reflection_history, ibl_sampler, old_uv, 0.0).rgb * 2.0;
    var weight = 2.0;
    for (var i = 0; i < 4; i++) {
        let delta = select(vec2<f32>(pixel.x, 0.0), vec2<f32>(0.0, pixel.y), i >= 2);
        let q = old_uv + delta * select(-1.0, 1.0, (i & 1) != 0);
        let tap = textureSampleLevel(reflection_history, ibl_sampler, q, 0.0);
        let w = 1.0 - smoothstep(0.02, 0.11, abs(mv.z - tap.a) / max(0.02, mv.z));
        total += tap.rgb * w;
        weight += w;
    }
    return vec4<f32>(min(max(total / weight, vec3<f32>(0.0)), vec3<f32>(18.0)), confidence);
}

fn glossy_trace(
    view: View,
    reflection_depth: texture_depth_2d,
    reflection_velocity: texture_2d<f32>,
    reflection_history: texture_2d<f32>,
    ibl_sampler: sampler,
    p: vec3<f32>,
    n: vec3<f32>,
    r: vec3<f32>,
    roughness: f32,
    pixel: vec2<f32>,
) -> vec4<f32> {
    if (roughness < 0.09) {
        return screen_reflection(view, reflection_depth, reflection_velocity, reflection_history, ibl_sampler, p, n, r, roughness);
    }
    if (roughness >= 0.46) {
        return vec4<f32>(0.0);
    }
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(r.y) > 0.98);
    let u = unit_vector(cross(r, up));
    let v = cross(r, u);
    let seed = fract(52.982 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
    let phase = 6.283185 * fract(seed + view.eye.w);
    var offset = vec2<f32>(cos(phase), sin(phase));
    let turn = mat2x2<f32>(vec2<f32>(-0.5, 0.8660254), vec2<f32>(-0.8660254, -0.5));
    var sum = vec4<f32>(0.0);
    for (var i = 0; i < 3; i++) {
        let width = (0.34 + 0.59 * f32(i)) * roughness * roughness;
        let ray = unit_vector(r + (offset.x * u + offset.y * v) * width);
        let res = screen_reflection(view, reflection_depth, reflection_velocity, reflection_history, ibl_sampler, p, n, ray, roughness);
        sum += vec4<f32>(res.rgb, 1.0) * res.w;
        offset = turn * offset;
    }
    return vec4<f32>(sum.rgb / max(0.0001, sum.w), sum.w / 3.0);
}

public fn capture_fog_transmittance(view: View, world: vec3<f32>, v: vec3<f32>) -> f32 {
    let outside = max(world - view.probe_max.xyz, view.probe_min.xyz - world);
    let t = max(outside, vec3<f32>(0.0)) / max(abs(v), vec3<f32>(1e-5));
    let path = min(length(world - view.eye.xyz), max(t.x, max(t.y, t.z)));
    return exp(view.reflection.w * path);
}

// Forward-only refractive glass / lens evaluation against opaque HDR snapshot (`planar_color`).
fn optical_uv_for(view: View, obj: Object, point: vec3<f32>) -> vec2<f32> {
    let homogeneous = view.view_projection * vec4<f32>(point, 1.0);
    let projected = 0.5 + homogeneous.xy * (0.5 / max(1e-5, homogeneous.w));
    let tr = object_planar_receiver(view, obj).transform;
    let q = projected * tr.xy + tr.zw;
    return vec2<f32>(q.x, 1.0 - q.y);
}

fn crown_ray_eval(
    view: View,
    obj: Object,
    planar_color: texture_2d<f32>,
    ibl_sampler: sampler,
    world_pos: vec3<f32>,
    normal: vec3<f32>,
    eye: vec3<f32>,
    tint: vec3<f32>,
    rough: f32,
    eta: f32,
    thickness: f32,
    attenuation_distance: f32,
    lens_radius: f32,
    ray: vec3<f32>,
) -> vec3<f32> {
    let pr = object_planar_receiver(view, obj);
    let center = pr.plane.xyz;
    let focal = pr.plane.w;
    let local_z = unit_vector(obj.normal_meta[2].xyz);
    let axis = select(-local_z, local_z, dot(local_z, eye) >= 0.0);
    let offset = lens_radius * normal - axis * (2.0 * lens_radius - thickness);
    let b = dot(offset, ray);
    let discr = b * b - dot(offset, offset) + lens_radius * lens_radius;
    if (discr <= 0.0) {
        return vec3<f32>(0.0);
    }
    let path = max(0.0, sqrt(discr) - b);
    let inward = -unit_vector(offset + ray * path);
    let out_ray = refract(ray, inward, eta);
    if (dot(out_ray, out_ray) < 1e-5) {
        return vec3<f32>(0.0);
    }
    let f = (eta - 1.0) / (eta + 1.0);
    let escape = (1.0 - f * f) * (1.0 - f * f)
        * (1.0 - pow(1.0 - clamp(-dot(out_ray, inward), 0.0, 1.0), 5.0))
        * (1.0 - pow(1.0 - clamp(dot(normal, eye), 0.0, 1.0), 5.0));
    let absorption = pow(max(tint, vec3<f32>(1e-6)), vec3<f32>(path / max(attenuation_distance, 1e-4)));

    let incidence = -eye / max(0.02, dot(eye, axis));
    let point = world_pos + incidence * dot(world_pos - center, axis);
    let uv = optical_uv_for(view, obj, point);
    let paraxial = incidence - (point - center) / max(abs(focal), 1e-4) * select(1.0, -1.0, focal < 0.0);
    let exit_point = world_pos + ray * path;
    let real = out_ray / max(0.02, -dot(out_ray, axis));
    let displacement = exit_point - point - real * dot(point - exit_point, axis);
    let depth = textureSampleLevel(planar_color, ibl_sampler, uv, 0.0).a;
    let distance = max(0.001, dot(view.eye.xyz - center, axis));
    let reciprocal = 1.0 / distance - 1.0 / max(abs(focal), 1e-4) * select(1.0, -1.0, focal < 0.0);
    let aberration = displacement * (1.0 - reciprocal * depth) + (real - paraxial) * depth;
    let offset_uv = optical_uv_for(view, obj, point + aberration) - uv;
    let q = uv + offset_uv * (1.0 - smoothstep(0.022, 0.12, length(offset_uv)));
    let size = vec2<f32>(textureDimensions(planar_color));
    let cone = min(0.05 * size.y, rough * rough * abs(depth) * size.y / distance);
    let taps = select(1, 12, cone > 0.45);
    var sum = vec3<f32>(0.0);
    for (var i = 0; i < taps; i++) {
        let phase = 6.2831853 * view.eye.w + 2.3999632 * f32(i);
        let disk = vec2<f32>(sin(phase), cos(phase)) * sqrt(f32(i) / f32(taps));
        sum += textureSampleLevel(planar_color, ibl_sampler, q + disk * cone / size, 0.0).rgb;
    }
    return sum * (escape / f32(taps)) * absorption;
}

public fn evaluate_transmitted_glass(
    view: View,
    obj: Object,
    planar_color: texture_2d<f32>,
    ibl_sampler: sampler,
    world_pos: vec3<f32>,
    clip_pos: vec4<f32>,
    normal: vec3<f32>,
    eye: vec3<f32>,
    tint: vec3<f32>,
    rough: f32,
    base_ior: f32,
    thickness: f32,
    attenuation_distance: f32,
    attenuation_color: vec3<f32>,
    lens_radius: f32,
    dispersion: f32,
) -> vec3<f32> {
    let rays = select(1, 3, dispersion > 0.0);
    var light = vec3<f32>(0.0);
    for (var i = 0; i < rays; i++) {
        let eta = max(1.0, base_ior + dispersion * (0.5 * f32(i) - 0.5));
        let ray = refract(-eye, normal, 1.0 / eta);
        var sample_col: vec3<f32>;
        if (view.planar_transform.x >= 0.0 && lens_radius > 0.0 && object_planar_receiver(view, obj).transform.x > 0.0) {
            sample_col = crown_ray_eval(
                view, obj, planar_color, ibl_sampler, world_pos, normal, eye,
                tint, rough, eta, thickness, attenuation_distance, lens_radius, ray,
            );
        } else {
            let path = thickness / max(-dot(ray, normal), 0.06);
            let surface_z = 1.0 - clip_pos.z;
            let bias = max(0.00001, surface_z * 0.002);
            let clip = view.view_projection * vec4<f32>(world_pos + path * ray, 1.0);
            let projected = clip.xy / max(clip.w, 0.0001) * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
            let size = vec2<f32>(textureDimensions(planar_color));
            let here = clip_pos.xy / size;
            let edge = min(projected, 1.0 - projected) * size;
            let visible = smoothstep(0.0, 12.0, min(edge.x, edge.y)) * step(0.0001, clip.w);
            let uv = mix(here, projected, visible);
            let fallback = textureLoad(planar_color, vec2<i32>(clip_pos.xy), 0).rgb;
            let cone = rough * rough * path * size.y / max(clip.w, 0.01);
            let taps = select(1, 12, cone > 0.45);
            let theta = 6.2831853 * view.eye.w;
            var sum = vec4<f32>(0.0);
            for (var t = 0; t < taps; t++) {
                let phase = theta + 2.3999632 * f32(t);
                let r = sqrt(f32(t) / f32(taps)) * min(cone, 64.0);
                let q = uv + vec2<f32>(sin(phase), cos(phase)) * (r / size);
                if (any(q < 0.5 / size) || any(q > 1.0 - 0.5 / size)) {
                    continue;
                }
                let sc = textureSampleLevel(planar_color, ibl_sampler, q, 0.0);
                let w = 1.0 - smoothstep(bias, 2.0 * bias, sc.w - surface_z);
                sum += vec4<f32>(sc.rgb, 1.0) * w;
            }
            let incident = mix(fallback, sum.rgb / max(sum.w, 1e-5), smoothstep(0.0, 1.0, sum.w));
            let absorption = pow(max(attenuation_color * tint, vec3<f32>(1e-6)), vec3<f32>(path / max(attenuation_distance, 1e-4)));
            let fresnel = (eta - 1.0) / (eta + 1.0);
            let escape = (1.0 - fresnel * fresnel) * (1.0 - pow(1.0 - clamp(dot(normal, eye), 0.0, 1.0), 5.0));
            sample_col = incident * absorption * escape;
        }
        if (rays == 1) {
            return sample_col;
        }
        light[i] = sample_col[i];
    }
    return light;
}

// Unified Forward + Deferred Full Surface Integrator (Direct Sun + Tiled Punctual/Area + Shadow + GTAO + SSR + Planar + IBL).
public fn shade_full_surface(
    shadow_map: texture_depth_2d,
    shadow_sampler: sampler_comparison,
    irradiance_map: texture_cube<f32>,
    prefilter_map: texture_cube<f32>,
    brdf_lut: texture_2d<f32>,
    ibl_sampler: sampler,
    screen_ao: texture_2d<f32>,
    reflection_depth: texture_depth_2d,
    reflection_velocity: texture_2d<f32>,
    reflection_history: texture_2d<f32>,
    sp: ShadingParams,
    world: vec3<f32>,
    pixel: vec2<f32>,
    v: vec3<f32>,
    occlusion: f32,
    emissive: vec3<f32>,
    baked_rgb: vec3<f32>,
    baked_scale: f32,
    horizon: f32,
    receive_shadow: bool,
    tile_light_mask: u32,
    excluded: u32,
    has_bake: bool,
    capture: bool,
    deferred_additive: bool,
    mirror: PlanarHit,
    reflected: vec3<f32>,
    ray_roughness: f32,
) -> vec3<f32> {
    var hit = mirror.sample_color;
    if (hit.w <= 0.0 && view.reflection.w > 0.0) {
        hit = glossy_trace(
            view, reflection_depth, reflection_velocity, reflection_history, ibl_sampler,
            world, sp.geom_n, reflected, ray_roughness, pixel,
        );
    }

    // Screen-space GTAO + bent normal
    var ao = AoState(1.0, sp.geom_n, false, sp.geom_n, occlusion, horizon);
    if (!capture && textureDimensions(screen_ao).x > 1u) {
        let ao_dims = vec2<i32>(textureDimensions(screen_ao)) - 1;
        let ao_sample = textureLoad(screen_ao, clamp(vec2<i32>(pixel), vec2<i32>(0), ao_dims), 0);
        ao.screen_ao = clamp(ao_sample.r, 0.0, 1.0);
        if (dot(ao_sample.gba, ao_sample.gba) > 1e-4) {
            ao.bent_normal = unit_vector(ao_sample.gba);
            ao.has_bent = true;
        }
    }
    let visibility = min(occlusion, ao.screen_ao);

    // Directional light + PCF/PCSS shadow
    let sun_dir = unit_vector(view.light_direction.xyz);
    let sun_ndotl = max(dot(sp.n, sun_dir), 0.0);
    let sun_radius = view.light_direction.w;
    var shadow = 1.0;
    let sun_facing = sun_ndotl > 0.0
        || sp.cloth_translucency > 0.0
        || sp.subsurface_weight > 0.001
        || (sp.coat_weight > 0.0 && dot(sp.coat_n, sun_dir) > 0.0);
    if (sun_facing && view.shadow_params.y > 0.5 && receive_shadow) {
        if (sun_radius > 0.0) {
            shadow = soft_shadow(view, shadow_map, shadow_sampler, world, sp.geom_n, sun_dir, pixel);
        } else {
            shadow = sample_shadow_pcf(view, shadow_map, shadow_sampler, world, sun_ndotl);
        }
    }
    let sun_energy = view.light_color.rgb * shadow;
    var color = evaluate_direct_brdf(
        sp, v, sun_dir, sun_energy, 0.25 * sun_radius * sun_radius,
        select(1.0, 1.0 - view.light_color.w, has_bake), ao.geom_n,
    );

    // Tiled Punctual (Point / Spot / Rect Area) lights
    // Index lights and areas directly in the uniform. With a by-value View, Naga's
    // SPIR-V backend spills each dynamically indexed array to a function temporary.
    let light_count = min(u32(view.shadow_params.x + 0.5), 32u);
    for (var mask = tile_light_mask & ~excluded; mask != 0u; mask &= mask - 1u) {
        let i = firstTrailingBit(mask);
        if (i >= light_count) {
            break;
        }
        let light = view.lights[i];
        let to_light = light.pos_kind.xyz - world;
        let range = max(light.dir_range.w, 0.001);
        let dist2 = dot(to_light, to_light);
        let range2 = range * range;
        if (dist2 >= range2) {
            continue;
        }
        if (light.pos_kind.w < 2.5 && dot(sp.n, to_light) <= 0.0
            && (sp.cloth_translucency <= 0.0 || (has_bake && light.cone_params.w == 1.0))
            && sp.subsurface_weight <= 0.001
            && (sp.coat_weight <= 0.0 || dot(sp.coat_n, to_light) <= 0.0)) {
            continue;
        }
        let ratio2 = dist2 / range2;
        let win = max(1.0 - ratio2 * ratio2, 0.0);
        let diffuse_weight = select(1.0, 1.0 - light.cone_params.w, has_bake);
        if (light.pos_kind.w > 2.5) {
            color += evaluate_rect_light(sp, ao, light, view.areas[i], to_light, dist2, v, win * win, diffuse_weight, mirror);
            continue;
        }
        let l_dir = unit_vector(to_light);
        let radius = light.cone_params.z;
        let radius2 = radius * radius;
        var atten = (win * win) / (dist2 + max(0.05, radius2));
        if (light.pos_kind.w > 1.5) {
            let spot_cos = dot(-l_dir, unit_vector(light.dir_range.xyz));
            let cone = clamp(
                (spot_cos - light.cone_params.y) / max(light.cone_params.x - light.cone_params.y, 0.0001),
                0.0,
                1.0,
            );
            atten *= cone * cone;
        }
        if (atten <= 0.0) {
            continue;
        }
        if (light.color_intensity.w > 0.0 && receive_shadow) {
            atten *= local_shadow(view, shadow_map, shadow_sampler, light, view.areas[i], to_light, sp.geom_n, pixel);
            if (atten <= 0.0) {
                continue;
            }
        }
        var spec_visibility = horizon;
        if (diffuse_weight < 1.0) {
            var local_vis = horizon;
            if (light.color_intensity.w == 0.0) {
                let p_so = combine_specular_occlusion(ao, l_dir, max(dot(sp.n, v), 0.0), sp.roughness, min(occlusion, horizon));
                local_vis = min(horizon, p_so);
            }
            if (mirror.sample_color.w > 0.0) {
                let plane_vis = min(horizon, plane_visibility(mirror, max(0.0, sqrt(dist2) - radius)));
                spec_visibility = mix(local_vis, plane_vis, mirror.sample_color.w);
            } else {
                spec_visibility = local_vis;
            }
        }
        let energy = light.color_intensity.rgb * atten * mix(1.0, spec_visibility, 1.0 - diffuse_weight);
        let variance = 0.25 * radius2 / max(dist2 + radius2, 1e-6);
        color += evaluate_direct_brdf(sp, v, l_dir, energy, variance, diffuse_weight, ao.geom_n);
    }

    // IBL (Diffuse Irradiance + Multi-scattering GGX Prefiltered Specular + BRDF LUT)
    let n_dot_v = max(dot(sp.n, v), 0.0001);
    let brdf = select(
        vec2<f32>(1.0, 0.0),
        textureSampleLevel(brdf_lut, ibl_sampler, vec2<f32>(n_dot_v, sp.roughness), 0.0).rg,
        view.env_params.z > 0.0,
    );
    let single = min(sp.f0 * brdf.x + sp.f90 * brdf.y, vec3<f32>(1.0));
    let missing = max(0.0, 1.0 - brdf.x - brdf.y);
    let mean_f = sp.f0 + (1.0 - sp.f0) * (1.0 / 21.0);
    let multiple = single * mean_f * missing / max(vec3<f32>(1e-5), 1.0 - mean_f * missing);
    let k_d = max(vec3<f32>(0.0), 1.0 - single - multiple) * (1.0 - sp.metallic);
    let bent = unit_vector(mix(
        sp.n,
        unit_vector(v - sp.fiber_axis * dot(sp.fiber_axis, v)),
        sp.anisotropy * (1.0 - sp.roughness) * 0.65,
    ));
    let r_refl = unit_vector(mix(reflect(-v, bent), v, sp.retro));
    let r_dir = probe_ray(view, world, r_refl);
    let distance_to_edge = min(world - view.probe_min.xyz, view.probe_max.xyz - world);
    let inside = select(
        1.0,
        smoothstep(-0.08, 0.05, min(distance_to_edge.x, min(distance_to_edge.y, distance_to_edge.z))),
        view.probe_position.w > 0.5,
    );
    let prefiltered = textureSampleLevel(prefilter_map, ibl_sampler, r_dir, sp.roughness * view.env_params.x).rgb;
    let probe_gain = view.ibl_ambient.w * view.env_params.z * inside;
    let under_hit = hit.w * (1.0 - 0.85 * smoothstep(0.04, 0.41, sp.roughness - ray_roughness) * (1.0 - mirror.sample_color.w));
    // Captures already contain the scene's World strength. They replace
    // only the specular fallback, leaving direct light and SSR/planar hits
    // untouched. Reuse the selected boxes for the base, coat and silk lobes.
    var local: LocalReflections;
    var spec_env = prefiltered * probe_gain;
    if (view.probe_min.w > 0.0 && under_hit < 1.0) {
        local = choose_reflections(u32(view.probe_min.w), world, view.probe_max.w);
        spec_env = local_radiance(local, world, r_refl, sp.roughness, spec_env);
    }
    let static_ao = min(occlusion, horizon);
    let base_screen_so = screen_specular_occlusion(ao, r_refl, n_dot_v, sp.roughness);
    let base_so = min(scalar_specular_occlusion(n_dot_v, static_ao, sp.roughness), base_screen_so);
    let base_hit_so = mix(min(occlusion, mix(visibility, base_screen_so, 0.5)), visibility, mirror.sample_color.w);
    let ibl_spec = mix(spec_env * min(horizon, base_so), hit.rgb * base_hit_so, under_hit) * single;
    let response = sp.base_color * k_d + multiple;

    var indirect: vec3<f32>;
    var volume: VolumeLighting;
    if (has_bake) {
        if (deferred_additive) {
            indirect = ibl_spec;
        } else {
            let diffuse = baked_rgb * baked_scale * response;
            indirect = diffuse * mix(1.0, visibility, 0.32) + ibl_spec;
        }
    } else {
        let irradiance = textureSampleLevel(irradiance_map, ibl_sampler, sp.n, 0.0).rgb;
        let ibl_diff = irradiance * response * inside;
        let ambient = view.ibl_ambient.rgb * sp.base_color * (1.0 - sp.metallic);
        volume = sample_irradiance_volume(world, sp.geom_n, sp.n, u32(view.probe_min.w), view.probe_max.w);
        let fallback = ibl_diff * view.ibl_ambient.w * view.env_params.z + ambient;
        indirect = mix(fallback, volume.front * response, volume.confidence) * visibility + ibl_spec;
    }

    if (sp.cloth_translucency > 0.0) {
        let opposite = textureSampleLevel(irradiance_map, ibl_sampler, -sp.n, 0.0).rgb;
        let through = sp.base_color * k_d * mix(opposite * probe_gain + view.ibl_ambient.rgb, volume.back, volume.confidence);
        indirect += through * sp.cloth_translucency * mix(0.45, 1.0, min(visibility, horizon));
    }
    if (sp.subsurface_weight > 0.001) {
        let opp_sss = textureSampleLevel(irradiance_map, ibl_sampler, -sp.n, 0.0).rgb;
        let sss_env = sp.base_color * sp.subsurface_color * k_d * mix(opp_sss * probe_gain + view.ibl_ambient.rgb, volume.back, volume.confidence);
        indirect += sss_env * (sp.subsurface_weight * 0.35 * sp.subsurface_radius) * mix(0.5, 1.0, visibility);
    }
    if (sp.coat_weight > 0.0) {
        let rc = max(sp.coat_roughness, 0.045);
        let coat_refl = reflect(-v, sp.coat_n);
        let direction = probe_ray(view, world, coat_refl);
        let top = textureSampleLevel(prefilter_map, ibl_sampler, direction, rc * view.env_params.x).rgb;
        let nv = max(dot(sp.coat_n, v), 0.0);
        let lut = textureSampleLevel(brdf_lut, ibl_sampler, vec2<f32>(nv, rc), 0.0).rg;
        let coat_screen_so = screen_specular_occlusion(ao, coat_refl, nv, rc);
        let coat_so = min(scalar_specular_occlusion(nv, static_ao, rc), coat_screen_so);
        let coat_hit_so = mix(min(occlusion, mix(visibility, coat_screen_so, 0.5)), visibility, mirror.sample_color.w);
        let coat_env = local_radiance(local, world, coat_refl, rc, top * probe_gain);
        let spec = mix(coat_env * min(horizon, coat_so), hit.rgb * coat_hit_so, hit.w) * (0.04 * lut.x + lut.y);
        indirect = indirect * (1.0 - sp.coat_weight * coat_fresnel(nv)) + sp.coat_weight * spec;
    }
    if (any(sp.silk.rgb > vec3<f32>(0.0))) {
        let silk_so = combine_specular_occlusion(ao, r_refl, n_dot_v, max(sp.silk.w, 0.25), static_ao);
        indirect += sp.silk.rgb * (view.ibl_ambient.rgb * visibility + spec_env * min(horizon, silk_so))
            * pow(1.0 - min(n_dot_v, 1.0), mix(5.0, 1.0, sp.silk.w));
    }

    var lit = color + indirect + select(emissive, vec3<f32>(0.0), deferred_additive);
    if (capture && view.reflection.w < 0.0 && view.probe_position.w > 0.0) {
        let tr = capture_fog_transmittance(view, world, v);
        if (deferred_additive) {
            lit = lit * tr;
        } else {
            lit = mix(view.reflection.rgb, lit, tr);
        }
    }
    return lit;
}
