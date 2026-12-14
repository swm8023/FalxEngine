const PI: f32 = 3.14159265;

public fn unit_vector(v: vec3<f32>) -> vec3<f32> {
    return v * inverseSqrt(max(dot(v, v), 0.00000001));
}

public fn schlick_weight(cosine: f32) -> f32 {
    let x = 1.0 - clamp(cosine, 0.0, 1.0);
    let x2 = x * x;
    return x2 * x2 * x;
}

public fn fresnel_schlick_roughness(cos_theta: f32, f0: vec3<f32>, roughness: f32) -> vec3<f32> {
    return f0 + (max(vec3<f32>(1.0 - roughness), f0) - f0) * schlick_weight(cos_theta);
}

public fn direct_lighting(
    base: vec3<f32>, metallic: f32, roughness: f32,
    normal: vec3<f32>, view_dir: vec3<f32>, light_dir: vec3<f32>,
    light: vec3<f32>,
) -> vec3<f32> {
    return direct_weighted(base, metallic, roughness, normal, view_dir, light_dir, light, 1.0);
}

public fn direct_weighted(
    base: vec3<f32>, metallic: f32, roughness: f32,
    normal: vec3<f32>, view_dir: vec3<f32>, light_dir: vec3<f32>,
    light: vec3<f32>, diffuse_weight: f32,
) -> vec3<f32> {
    return direct_dielectric(base, metallic, roughness, normal, view_dir, light_dir, light, diffuse_weight, 0.04);
}

public fn direct_dielectric(
    base: vec3<f32>, metallic: f32, roughness: f32,
    normal: vec3<f32>, view_dir: vec3<f32>, light_dir: vec3<f32>,
    light: vec3<f32>, diffuse_weight: f32, reflectance: f32,
) -> vec3<f32> {
    let half_dir = unit_vector(view_dir + light_dir);
    let f0 = mix(vec3<f32>(reflectance), base, metallic);
    let fresnel = f0 + (1.0 - f0) * schlick_weight(dot(view_dir, half_dir));
    let alpha = max(roughness, 0.045) * max(roughness, 0.045);
    return direct_ggx(base, metallic, alpha * alpha, normal, view_dir, light_dir, half_dir,
                      light, diffuse_weight, fresnel);
}

// Finite emitters broaden alpha^2 directly. Coated surfaces also share
// the half vector and the angular term of Schlick across both layers.
public fn direct_ggx(
    base: vec3<f32>, metallic: f32, alpha_squared: f32, normal: vec3<f32>,
    view_dir: vec3<f32>, light_dir: vec3<f32>, half_dir: vec3<f32>,
    light: vec3<f32>, diffuse_weight: f32, fresnel: vec3<f32>,
) -> vec3<f32> {
    let no_l = max(dot(normal, light_dir), 0.0);
    let no_v = max(dot(normal, view_dir), 0.0001);
    let no_h = max(dot(normal, half_dir), 0.0);

    let d = no_h * no_h * (alpha_squared - 1.0) + 1.0;
    let distribution = alpha_squared / max(PI * d * d, 0.00000001);
    let visibility_v = no_l * sqrt(no_v * no_v * (1.0 - alpha_squared) + alpha_squared);
    let visibility_l = no_v * sqrt(no_l * no_l * (1.0 - alpha_squared) + alpha_squared);
    let visibility = 0.5 / max(visibility_v + visibility_l, 0.0001);

    let diffuse = (1.0 - fresnel) * (1.0 - metallic) * base / PI;
    let specular = distribution * visibility * fresnel;
    return (diffuse * diffuse_weight + specular) * light * no_l;
}

public fn aces_filmic(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}
