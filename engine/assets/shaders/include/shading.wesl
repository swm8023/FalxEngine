// Falx Shader 2.0 Unified PBR BRDF & Shading Models (`falx::shading`).
//
// Zero `var<private>` globals. Shared identically by Forward (`falx::passes`) and Deferred
// (`deferred_lighting.wesl`) across all 8 Shading Models (0=Unlit, 1=DefaultLit, 2=ClearCoat,
// 3=Cloth, 4=Anisotropic, 5=Foliage, 6=SpecularTint, 7=Subsurface) plus thin-film iridescence
// and retroreflection.

import super::surface::SurfaceData;

const PI: f32 = 3.14159265;

public fn unit_vector(v: vec3<f32>) -> vec3<f32> {
    return v * inverseSqrt(max(dot(v, v), 1e-8));
}

public fn schlick_weight(cosine: f32) -> f32 {
    let x = 1.0 - clamp(cosine, 0.0, 1.0);
    let x2 = x * x;
    return x2 * x2 * x;
}

public fn fresnel_schlick_roughness(cos_theta: f32, f0: vec3<f32>, roughness: f32) -> vec3<f32> {
    return f0 + (max(vec3<f32>(1.0 - roughness), f0) - f0) * schlick_weight(cos_theta);
}

public fn aces_filmic(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

// Pure value BSDF bundle evaluated by both Forward and Deferred paths.
public struct ShadingParams {
    base_color: vec3<f32>,
    metallic: f32,
    roughness: f32,
    n: vec3<f32>,
    geom_n: vec3<f32>,
    coat_n: vec3<f32>,
    f0: vec3<f32>,
    f90: vec3<f32>,
    coat_weight: f32,
    coat_roughness: f32,
    cloth_translucency: f32,
    cloth_sheen: f32,
    silk: vec4<f32>,           // rgb = sheen tint, a = sheen roughness
    fiber_axis: vec3<f32>,
    anisotropy: f32,
    retro: f32,
    subsurface_color: vec3<f32>,
    subsurface_radius: f32,
    subsurface_weight: f32,
};

public struct AoState {
    screen_ao: f32,
    bent_normal: vec3<f32>,
    has_bent: bool,
    geom_n: vec3<f32>,
    material_ao: f32,
    horizon: f32,
};

public fn default_shading_params(
    base_color: vec3<f32>,
    metallic: f32,
    roughness: f32,
    n: vec3<f32>,
    geom_n: vec3<f32>,
    f0: vec3<f32>,
) -> ShadingParams {
    return ShadingParams(
        base_color,
        metallic,
        roughness,
        n,
        geom_n,
        n,
        f0,
        vec3<f32>(1.0),
        0.0,
        0.08,
        0.0,
        0.0,
        vec4<f32>(0.0),
        vec3<f32>(1.0, 0.0, 0.0),
        0.0,
        0.0,
        vec3<f32>(0.0),
        0.0,
        0.0,
    );
}

// Thin-film two-interface iridescence modulation of F0.
public fn apply_thin_film(
    f0: vec3<f32>,
    film_weight: f32,
    film_ior: f32,
    thickness_nm: f32,
    n: vec3<f32>,
    v: vec3<f32>,
) -> vec3<f32> {
    if (film_weight <= 0.0) {
        return f0;
    }
    let nv = clamp(dot(n, v), 0.0, 1.0);
    let cos_t = sqrt(max(0.0, 1.0 - (1.0 - nv * nv) / max(film_ior * film_ior, 1.0)));
    let phase = 12.5663706 * film_ior * thickness_nm * cos_t / vec3<f32>(650.0, 510.0, 475.0);
    let r1 = (1.0 - film_ior) / (1.0 + film_ior);
    let root = sqrt(min(f0, vec3<f32>(0.9999)));
    let eta = (1.0 + root) / (1.0 - root);
    let r2 = (film_ior - eta) / (film_ior + eta);
    let interference = 2.0 * r1 * r2 * cos(phase);
    let intensity = (r1 * r1 + r2 * r2 + interference) / (1.0 + r1 * r1 * r2 * r2 + interference);
    return mix(f0, clamp(intensity, vec3<f32>(0.0), vec3<f32>(1.0)), film_weight);
}

// Converts authored `SurfaceData` into a resolved `ShadingParams` struct for Forward shading
// (and exact matching specular F0/F90 calculation for Deferred BasePass).
public fn surface_to_shading_params(
    s: SurfaceData,
    geom_n: vec3<f32>,
    v: vec3<f32>,
    filtered_roughness: f32,
    transmission: f32,
) -> ShadingParams {
    let ior_r = (s.ior - 1.0) / max(s.ior + 1.0, 1e-4);
    let base_dielectric = mix(0.08 * clamp(s.specular, 0.0, 1.0), ior_r * ior_r, select(0.0, 1.0, abs(s.ior - 1.5) > 0.001));
    let dielectric_f0 = min(vec3<f32>(1.0), s.specular_color * base_dielectric);
    var f0 = mix(dielectric_f0, s.base_color, s.metallic);
    f0 = apply_thin_film(f0, s.iridescence, s.iridescence_ior, s.iridescence_thickness, s.normal_ws, v);
    let f90 = vec3<f32>(mix(clamp(s.specular_f90, 0.0, 1.0), 1.0, s.metallic));
    let base = s.base_color * (1.0 - transmission);
    let coat_n = select(unit_vector(mix(geom_n, s.normal_ws, 0.67)), unit_vector(s.coat_normal_ws), s.use_coat_normal);
    let axis = unit_vector(s.anisotropy_dir - s.normal_ws * dot(s.anisotropy_dir, s.normal_ws));
    return ShadingParams(
        base,
        clamp(s.metallic, 0.0, 1.0),
        clamp(filtered_roughness, 0.04, 1.0),
        unit_vector(s.normal_ws),
        geom_n,
        coat_n,
        f0,
        f90,
        clamp(s.coat_weight, 0.0, 1.0),
        clamp(s.coat_roughness, 0.04, 1.0),
        max(s.translucency, 0.0),
        max(s.sheen, 0.0),
        vec4<f32>(max(s.sheen_color, vec3<f32>(0.0)), clamp(s.sheen_roughness, 0.05, 1.0)),
        axis,
        clamp(s.anisotropy, 0.0, 1.0),
        clamp(s.retroreflection, 0.0, 1.0),
        clamp(s.subsurface_color, vec3<f32>(0.0), vec3<f32>(1.0)),
        clamp(s.subsurface_radius, 0.0, 2.0),
        clamp(s.subsurface_weight, 0.0, 1.0),
    );
}

public fn area_alpha_squared(roughness: f32, variance: f32) -> f32 {
    let a = roughness * roughness;
    return clamp(a * a + variance, 0.045 * 0.045 * 0.045 * 0.045, 1.0);
}

public fn coat_fresnel(cosine: f32) -> f32 {
    return 0.04 + 0.96 * schlick_weight(cosine);
}

public fn direct_ggx(
    base: vec3<f32>,
    metallic: f32,
    alpha_squared: f32,
    normal: vec3<f32>,
    view_dir: vec3<f32>,
    light_dir: vec3<f32>,
    half_dir: vec3<f32>,
    light: vec3<f32>,
    diffuse_weight: f32,
    fresnel: vec3<f32>,
) -> vec3<f32> {
    let no_l = max(dot(normal, light_dir), 0.0);
    let no_v = max(dot(normal, view_dir), 0.0001);
    let no_h = max(dot(normal, half_dir), 0.0);

    let d = no_h * no_h * (alpha_squared - 1.0) + 1.0;
    let distribution = alpha_squared / max(PI * d * d, 1e-8);
    let visibility_v = no_l * sqrt(no_v * no_v * (1.0 - alpha_squared) + alpha_squared);
    let visibility_l = no_v * sqrt(no_l * no_l * (1.0 - alpha_squared) + alpha_squared);
    let visibility = 0.5 / max(visibility_v + visibility_l, 0.0001);

    let diffuse = (1.0 - fresnel) * (1.0 - metallic) * base / PI;
    let specular = distribution * visibility * fresnel;
    return (diffuse * diffuse_weight + specular) * light * no_l;
}

public fn fabric_brdf(
    sp: ShadingParams,
    v: vec3<f32>,
    l: vec3<f32>,
    geom_n: vec3<f32>,
) -> vec3<f32> {
    if (sp.cloth_translucency <= 0.0 && sp.cloth_sheen <= 0.0 && all(sp.silk.rgb == vec3<f32>(0.0))) {
        return vec3<f32>(0.0);
    }
    let nl = dot(sp.n, l);
    let nv = clamp(dot(sp.n, v), 0.0, 1.0);
    let scatter = sp.cloth_translucency * max(-nl, 0.0) * sp.base_color;
    let rim = (1.0 - nv) * (1.0 - nv) * (1.0 - nv);
    let fibers = sp.cloth_sheen * sqrt(max(sp.base_color, vec3<f32>(0.0))) * (0.045 + rim) * max(0.0, nl);
    let h = unit_vector(v + l);
    let nh = clamp(dot(sp.n, h), 0.0, 1.0);
    let inv = 1.0 / max(sp.silk.a * sp.silk.a, 0.0025);
    let d = (2.0 + inv) * 0.15915494 * pow(max(0.0, 1.0 - nh * nh), 0.5 * inv);
    let vis = 0.25 / max(0.0001, nv + max(nl, 0.0) - nv * max(nl, 0.0));
    let front_horizon = smoothstep(0.0, 0.15, dot(geom_n, l));
    return (scatter + fibers * front_horizon) * 0.31830989 + sp.silk.rgb * d * vis * max(0.0, nl) * front_horizon;
}

// Pre-integrated wrapped diffuse + backlit transmission for ShadingModel 7 (Subsurface / Skin / Wax).
public fn subsurface_brdf(
    sp: ShadingParams,
    v: vec3<f32>,
    l: vec3<f32>,
) -> vec3<f32> {
    if (sp.subsurface_weight <= 0.001) {
        return vec3<f32>(0.0);
    }
    let nl = dot(sp.n, l);
    let wrap = clamp(0.35 + 0.45 * sp.subsurface_radius, 0.2, 0.9);
    let wrapped_nl = max(0.0, (nl + wrap) / ((1.0 + wrap) * (1.0 + wrap)));
    // Terminator scatter band peaks right around N.L = 0
    let scatter_band = max(0.0, wrapped_nl - max(nl, 0.0));
    // View-dependent backlit subsurface transmission
    let back_dir = unit_vector(l + sp.n * 0.35);
    let back_dot = pow(clamp(dot(v, -back_dir), 0.0, 1.0), 3.0);
    let back_scatter = back_dot * (0.25 + 0.45 * sp.subsurface_radius);
    let tint = sp.subsurface_color * sp.base_color * (1.0 - sp.metallic);
    return tint * (scatter_band + back_scatter) * (sp.subsurface_weight / PI);
}

// Unified direct lighting BRDF evaluator (identical in Forward and Deferred!).
public fn evaluate_direct_brdf(
    sp: ShadingParams,
    v: vec3<f32>,
    l: vec3<f32>,
    energy: vec3<f32>,
    variance: f32,
    diffuse_weight: f32,
    geom_n: vec3<f32>,
) -> vec3<f32> {
    let half_dir = unit_vector(v + l);
    let angular = schlick_weight(dot(v, half_dir));
    let f = mix(sp.f0, sp.f90, angular);
    let a2 = area_alpha_squared(sp.roughness, variance);
    let front_horizon = smoothstep(0.0, 0.15, dot(geom_n, l));
    let front_energy = energy * front_horizon;

    var under = direct_ggx(sp.base_color, sp.metallic, a2, sp.n, v, l, half_dir, front_energy, diffuse_weight, f);
    if (sp.anisotropy > 0.0) {
        let ax = mix(sqrt(a2), 1.0, sp.anisotropy * sp.anisotropy);
        let ay = sqrt(a2);
        let h = vec3<f32>(
            dot(sp.fiber_axis, half_dir),
            dot(cross(sp.n, sp.fiber_axis), half_dir),
            max(dot(sp.n, half_dir), 0.0),
        );
        let q = vec3<f32>(h.x / ax, h.y / ay, h.z);
        let d = dot(q, q);
        let iso = 1.0 + (a2 - 1.0) * h.z * h.z;
        let ratio = iso * iso / max(1e-14, a2 * ax * ay * d * d);
        under += direct_ggx(vec3<f32>(0.0), sp.metallic, a2, sp.n, v, l, half_dir, front_energy, 0.0, f) * (ratio - 1.0);
    }
    if (sp.retro > 0.0) {
        let back = reflect(-v, sp.n);
        let h = unit_vector(back + l);
        let fresnel = mix(sp.f0, sp.f90, schlick_weight(dot(back, h)));
        under = mix(
            under,
            direct_ggx(sp.base_color, sp.metallic, a2, sp.n, back, l, h, front_energy, diffuse_weight, fresnel),
            sp.retro,
        );
    }
    under += fabric_brdf(sp, v, l, geom_n) * energy * diffuse_weight;
    under += subsurface_brdf(sp, v, l) * energy * diffuse_weight;

    if (sp.coat_weight <= 0.0) {
        return under;
    }
    let ac = area_alpha_squared(sp.coat_roughness, variance);
    let fresnel = 0.04 + 0.96 * angular;
    let reflected = direct_ggx(
        vec3<f32>(0.0),
        0.0,
        ac,
        sp.coat_n,
        v,
        l,
        half_dir,
        front_energy,
        1.0,
        vec3<f32>(fresnel),
    );
    return under * (1.0 - sp.coat_weight * fresnel) + sp.coat_weight * reflected;
}

// Scalar Lagarde specular occlusion.
public fn scalar_specular_occlusion(n_dot_v: f32, ao: f32, roughness: f32) -> f32 {
    let a = clamp(ao, 0.0, 1.0);
    let nv = clamp(n_dot_v, 0.0, 1.0);
    let r = clamp(roughness, 0.04, 1.0);
    return clamp(pow(max(nv + a, 1e-5), exp2(-16.0 * r - 1.0)) - 1.0 + a, 0.0, 1.0);
}

fn cone_cap_overlap(theta_s: f32, theta_v: f32, d: f32) -> f32 {
    let t_min = min(theta_s, theta_v);
    let t_max = max(theta_s, theta_v);
    let t = clamp((d - (t_max - t_min)) / max(2.0 * t_min, 1e-5), 0.0, 1.0);
    let s = 1.0 - t * t * (3.0 - 2.0 * t);
    return s * (1.0 - cos(t_min));
}

public fn directional_specular_occlusion(
    r_dir: vec3<f32>,
    roughness: f32,
    ao: f32,
    bent_world: vec3<f32>,
    geom_n: vec3<f32>,
) -> f32 {
    let a = clamp(ao, 0.0, 1.0);
    if (a >= 0.999) {
        return 1.0;
    }
    let r = clamp(roughness, 0.04, 1.0);
    let theta_v = acos(clamp(1.0 - a, 0.0, 1.0));
    let theta_s = clamp(acos(clamp(1.0 - r * r, 0.0, 1.0)), 0.22, 1.5707963);
    let d_occ = acos(clamp(dot(r_dir, bent_world), -1.0, 1.0));
    let d_open = acos(clamp(dot(r_dir, geom_n), -1.0, 1.0));
    let occ = cone_cap_overlap(theta_s, theta_v, d_occ);
    let unocc = cone_cap_overlap(theta_s, 1.5707963, d_open);
    if (unocc < 1e-4) {
        return a;
    }
    return clamp(occ / unocc, 0.0, 1.0);
}

public fn screen_specular_occlusion(ao: AoState, r_dir: vec3<f32>, n_dot_v: f32, roughness: f32) -> f32 {
    if (ao.has_bent) {
        return directional_specular_occlusion(r_dir, roughness, ao.screen_ao, ao.bent_normal, ao.geom_n);
    }
    return scalar_specular_occlusion(n_dot_v, ao.screen_ao, roughness);
}

public fn combine_specular_occlusion(
    ao: AoState,
    r_dir: vec3<f32>,
    n_dot_v: f32,
    roughness: f32,
    static_ao: f32,
) -> f32 {
    let static_so = scalar_specular_occlusion(n_dot_v, static_ao, roughness);
    return min(static_so, screen_specular_occlusion(ao, r_dir, n_dot_v, roughness));
}
