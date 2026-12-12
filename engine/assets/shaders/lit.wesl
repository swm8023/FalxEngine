import package::pbr_lighting::{direct_lighting, fresnel_schlick_roughness, unit_vector};

override USE_BASE_COLOR_TEXTURE: bool = false;
override USE_ALPHA_MASK: bool = false;

struct PunctualLight {
    // xyz = world position, w = kind (1.0 = point, 2.0 = spot)
    pos_kind: vec4<f32>,
    // xyz = world spot direction, w = range
    dir_range: vec4<f32>,
    // rgb = color * intensity, w = unused
    color_intensity: vec4<f32>,
    // x = cos(inner), y = cos(outer), zw = unused
    cone_params: vec4<f32>,
};

struct View {
    view_projection: mat4x4<f32>,
    shadow_view_projection: mat4x4<f32>,
    eye: vec4<f32>,
    light_direction: vec4<f32>,
    light_color: vec4<f32>,
    // x = punctual_count, y = shadow_enabled (0/1), z = shadow_bias, w = shadow_texel_size
    shadow_params: vec4<f32>,
    // xyz = ambient color * intensity, w = ibl_intensity
    ibl_ambient: vec4<f32>,
    // x = prefilter_max_mip, y = exposure, z = has_ibl (0/1), w = unused
    env_params: vec4<f32>,
    lights: array<PunctualLight, 8>,
};

struct Object {
    model: mat4x4<f32>,
    normal_to_world: mat4x4<f32>,
};

struct Material {
    base_color: vec4<f32>,
    emissive_factor: vec4<f32>,
    metallic: f32,
    roughness: f32,
    normal_scale: f32,
    occlusion_strength: f32,
    alpha_cutoff: f32,
    // bit 0 = base_color, bit 1 = normal, bit 2 = mr, bit 3 = occlusion, bit 4 = emissive
    texture_flags: u32,
    pad0: f32,
    pad1: f32,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) world_position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> object: Object;
@group(0) @binding(2) var<uniform> material: Material;
@group(0) @binding(3) var base_color_texture: texture_2d<f32>;
@group(0) @binding(4) var normal_texture: texture_2d<f32>;
@group(0) @binding(5) var mr_texture: texture_2d<f32>;
@group(0) @binding(6) var occlusion_texture: texture_2d<f32>;
@group(0) @binding(7) var emissive_texture: texture_2d<f32>;
@group(0) @binding(8) var base_color_sampler: sampler;
@group(0) @binding(9) var shadow_map: texture_depth_2d;
@group(0) @binding(10) var shadow_sampler: sampler_comparison;
@group(0) @binding(11) var irradiance_map: texture_cube<f32>;
@group(0) @binding(12) var prefilter_map: texture_cube<f32>;
@group(0) @binding(13) var brdf_lut: texture_2d<f32>;
@group(0) @binding(14) var ibl_sampler: sampler;
@group(0) @binding(15) var screen_ao: texture_2d<f32>;

@vertex
fn vertex_main(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
) -> VertexOutput {
    let world = object.model * vec4<f32>(position, 1.0);
    var output: VertexOutput;
    output.clip_position = view.view_projection * world;
    output.world_position = world.xyz;
    output.normal = (object.normal_to_world * vec4<f32>(normal, 0.0)).xyz;
    let world_t = (object.model * vec4<f32>(tangent.xyz, 0.0)).xyz;
    output.tangent = vec4<f32>(world_t, tangent.w);
    output.uv = uv;
    return output;
}

fn sample_shadow_pcf(world_pos: vec3<f32>, n_dot_l: f32) -> f32 {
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
    sum += textureSampleCompare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(-texel, -texel), depth);
    sum += textureSampleCompare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(0.0, -texel), depth);
    sum += textureSampleCompare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(texel, -texel), depth);
    sum += textureSampleCompare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(-texel, 0.0), depth);
    sum += textureSampleCompare(shadow_map, shadow_sampler, clamped_uv, depth);
    sum += textureSampleCompare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(texel, 0.0), depth);
    sum += textureSampleCompare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(-texel, texel), depth);
    sum += textureSampleCompare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(0.0, texel), depth);
    sum += textureSampleCompare(shadow_map, shadow_sampler, clamped_uv + vec2<f32>(texel, texel), depth);
    let factor = sum / 9.0;
    let enabled = view.shadow_params.y > 0.5;
    return select(1.0, factor, enabled && in_bounds);
}

@fragment
fn fragment_main(input: VertexOutput) -> @location(0) vec4<f32> {
    // Sample all textures in uniform control flow; neutral 1x1 fallbacks bound when slots are unused.
    var base_rgba = material.base_color;
    if (USE_BASE_COLOR_TEXTURE) {
        base_rgba *= textureSample(base_color_texture, base_color_sampler, input.uv);
    }
    if (USE_ALPHA_MASK && base_rgba.a < material.alpha_cutoff) {
        discard;
    }
    let normal_sample = textureSample(normal_texture, base_color_sampler, input.uv).xyz;
    let mr_sample = textureSample(mr_texture, base_color_sampler, input.uv);
    let occ_sample = textureSample(occlusion_texture, base_color_sampler, input.uv).r;
    let emi_sample = textureSample(emissive_texture, base_color_sampler, input.uv).rgb;

    let base = base_rgba.rgb;
    let use_mr = (material.texture_flags & 4u) != 0u;
    let metallic = clamp(material.metallic * select(1.0, mr_sample.b, use_mr), 0.0, 1.0);
    let roughness = clamp(material.roughness * select(1.0, mr_sample.g, use_mr), 0.04, 1.0);
    let use_occ = (material.texture_flags & 8u) != 0u;
    let occlusion = mix(1.0, select(1.0, occ_sample, use_occ), material.occlusion_strength);
    let use_emi = (material.texture_flags & 16u) != 0u;
    let emissive = material.emissive_factor.rgb * select(vec3<f32>(1.0), emi_sample, use_emi);

    let geom_n = unit_vector(input.normal);
    let t = unit_vector(input.tangent.xyz - geom_n * dot(geom_n, input.tangent.xyz));
    let b = cross(geom_n, t) * input.tangent.w;
    let mapped_n = normal_sample * 2.0 - vec3<f32>(1.0);
    let perturbed_n = unit_vector(
        t * (mapped_n.x * material.normal_scale)
            + b * (mapped_n.y * material.normal_scale)
            + geom_n * mapped_n.z
    );
    let use_normal = (material.texture_flags & 2u) != 0u;
    let n = select(geom_n, perturbed_n, use_normal);
    let v = unit_vector(view.eye.xyz - input.world_position);

    // Directional light + PCF soft shadow
    let sun_dir = unit_vector(view.light_direction.xyz);
    let sun_ndotl = max(dot(n, sun_dir), 0.0);
    let shadow = sample_shadow_pcf(input.world_position, sun_ndotl);
    var color = direct_lighting(
        base, metallic, roughness, n, v, sun_dir, view.light_color.rgb,
    ) * shadow;

    // Punctual (Point & Spot) lights
    let light_count = min(u32(view.shadow_params.x + 0.5), 8u);
    for (var i: u32 = 0u; i < light_count; i += 1u) {
        let light = view.lights[i];
        let to_light = light.pos_kind.xyz - input.world_position;
        let dist = length(to_light);
        let range = max(light.dir_range.w, 0.001);
        let l_dir = to_light / max(dist, 0.0001);
        let ratio = clamp(dist / range, 0.0, 1.0);
        let win = max(1.0 - ratio * ratio * ratio * ratio, 0.0);
        var atten = (win * win) / max(dist * dist + 0.05, 0.05);
        if (light.pos_kind.w > 1.5) {
            let spot_cos = dot(-l_dir, unit_vector(light.dir_range.xyz));
            let cone = clamp(
                (spot_cos - light.cone_params.y) / max(light.cone_params.x - light.cone_params.y, 0.0001),
                0.0,
                1.0,
            );
            atten *= cone * cone;
        }
        color += direct_lighting(
            base, metallic, roughness, n, v, l_dir, light.color_intensity.rgb * atten,
        );
    }

    // IBL (Diffuse Irradiance + GGX Prefiltered Specular + BRDF LUT) + ambient fallback
    let f0 = mix(vec3<f32>(0.04), base, metallic);
    let n_dot_v = max(dot(n, v), 0.0001);
    let k_s = fresnel_schlick_roughness(n_dot_v, f0, roughness);
    let k_d = (vec3<f32>(1.0) - k_s) * (1.0 - metallic);
    let r_dir = reflect(-v, n);
    let irradiance = textureSample(irradiance_map, ibl_sampler, n).rgb;
    let prefiltered = textureSampleLevel(
        prefilter_map,
        ibl_sampler,
        r_dir,
        roughness * view.env_params.x,
    ).rgb;
    let brdf = textureSample(brdf_lut, ibl_sampler, vec2<f32>(n_dot_v, roughness)).rg;
    let ibl_spec = prefiltered * (k_s * brdf.x + brdf.y);
    let ibl_diff = irradiance * base * k_d;
    let ibl = (ibl_diff + ibl_spec) * view.ibl_ambient.w * view.env_params.z;
    let ambient = view.ibl_ambient.rgb * base * (1.0 - metallic);

    // A one-texel white fallback keeps the legacy material ABI and needs no AO pass.
    var visibility = occlusion;
    if (textureDimensions(screen_ao).x > 1u) {
        let contact = textureLoad(screen_ao, vec2<i32>(input.clip_position.xy), 0).r;
        visibility = min(visibility, contact);
    }
    let lit = color + (ibl + ambient) * visibility + emissive;
    return vec4<f32>(lit * view.env_params.y, 1.0);
}
