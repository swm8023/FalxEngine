const PI: f32 = 3.14159265;

public fn unit_vector(v: vec3<f32>) -> vec3<f32> {
    return v * inverseSqrt(max(dot(v, v), 0.00000001));
}

public fn fresnel_schlick_roughness(cos_theta: f32, f0: vec3<f32>, roughness: f32) -> vec3<f32> {
    return f0 + (max(vec3<f32>(1.0 - roughness), f0) - f0) * pow(clamp(1.0 - cos_theta, 0.0, 1.0), 5.0);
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
    let no_l = max(dot(normal, light_dir), 0.0);
    let no_v = max(dot(normal, view_dir), 0.0001);
    let no_h = max(dot(normal, half_dir), 0.0);
    let vo_h = max(dot(view_dir, half_dir), 0.0);

    let alpha = max(roughness, 0.045) * max(roughness, 0.045);
    let alpha_squared = alpha * alpha;
    let d = no_h * no_h * (alpha_squared - 1.0) + 1.0;
    let distribution = alpha_squared / max(PI * d * d, 0.00000001);
    let visibility_v = no_l * sqrt(no_v * no_v * (1.0 - alpha_squared) + alpha_squared);
    let visibility_l = no_v * sqrt(no_l * no_l * (1.0 - alpha_squared) + alpha_squared);
    let visibility = 0.5 / max(visibility_v + visibility_l, 0.0001);

    let f0 = mix(vec3<f32>(reflectance), base, metallic);
    let fresnel = f0 + (1.0 - f0) * pow(1.0 - clamp(vo_h, 0.0, 1.0), 5.0);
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
