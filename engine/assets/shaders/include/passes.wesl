// Falx Shader 2.0 Canonical Pass Entry Helpers (`falx::passes`).
//
// Declares the canonical geometry-pass `@group(0)` (bindings 0..11) and `@group(2)` (bindings 0..2)
// once so synthesized Forward & GBuffer wrappers import them cleanly, and dispatches both
// Forward Shading and Deferred GBuffer Packing over the exact same `SurfaceData` contract.

public import super::scene_common::view;
import super::scene_common::{
    Object, user_globals, lightmap_uv_coord, baked_visibility,
    object_baked_scale, object_receive_shadow, object_excluded_lights,
    object_planar_index_plus_1, object_planar_receiver, object_flags_bits,
};
import super::surface::{FragmentIn, SurfaceData, LightingContext};
import super::gbuffer::{
    SHADING_MODEL_UNLIT, SHADING_MODEL_DEFAULT_LIT, SHADING_MODEL_CLEAR_COAT,
    SHADING_MODEL_CLOTH, SHADING_MODEL_ANISOTROPIC, SHADING_MODEL_FOLIAGE,
    SHADING_MODEL_SPECULAR_TINT, SHADING_MODEL_SUBSURFACE, SHADING_MODEL_AUTO,
    GBufferOutputs, SurfaceGBufferInput, pack_gbuffer, oct_pack_unorm, encode_tangent_angle,
    valid_geom_normal, pack_geom_normal_16, pack_geom_normal_12,
};
import super::shading::{
    unit_vector, coat_fresnel, surface_to_shading_params,
};
import super::lighting::{
    sample_plane_tex, evaluate_transmitted_glass, capture_fog_transmittance, shade_full_surface,
};

@group(0) @binding(1) public var shadow_map: texture_depth_2d;
@group(0) @binding(2) public var shadow_sampler: sampler_comparison;
@group(0) @binding(3) public var irradiance_map: texture_cube<f32>;
@group(0) @binding(4) public var prefilter_map: texture_cube<f32>;
@group(0) @binding(5) public var brdf_lut: texture_2d<f32>;
@group(0) @binding(6) public var ibl_sampler: sampler;
@group(0) @binding(7) public var screen_ao: texture_2d<f32>;
@group(0) @binding(8) public var screen_ssr: texture_2d<f32>;
@group(0) @binding(11) public var<storage, read> light_tiles: array<vec2<u32>>;

@group(2) @binding(0) public var<storage, read> objects: array<Object>;
@group(2) @binding(1) public var lightmap: texture_2d<f32>;
@group(2) @binding(2) public var planar_color: texture_2d<f32>;

// Decode to E / scale before blending. Both states share the same horizon AO.
// LOD 0 and half-texel insets keep filtering inside the selected page.
fn sample_lightmap(uv: vec2<f32>, flags: u32, world: vec3<f32>) -> vec4<f32> {
    var coord = uv;
    var t = 0.0;
    if ((flags & (1u << 6u)) != 0u) {
        t = view.probe_max.w;
        let inset = vec2<f32>(0.5) / vec2<f32>(textureDimensions(lightmap, 0));
        let page = vec2<f32>(0.5, 1.0);
        coord = clamp(uv * page, inset, page - inset);
        coord.x += select(0.0, 0.5, t >= 1.0);
    }
    let first = textureSampleLevel(lightmap, ibl_sampler, coord, 0.0);
    var irradiance = first.rgb * first.rgb;
    if (t > 0.0 && t < 1.0) {
        let second = textureSampleLevel(lightmap, ibl_sampler, coord + vec2<f32>(0.5, 0.0), 0.0);
        irradiance = mix(irradiance, second.rgb * second.rgb, t);
    }
    return vec4<f32>(irradiance * baked_visibility(world, 1u), first.a);
}

fn tile_mask_pass(position: vec2<f32>, transparent: bool) -> u32 {
    let size = light_tiles[0];
    let tile = vec2<u32>(position) / 16u;
    if (any(tile >= size)) {
        return 0xffffffffu;
    }
    let pair = light_tiles[1u + tile.y * size.x + tile.x];
    return select(pair.x, pair.y, transparent);
}

fn compute_capture_opaque_alpha(world_pos: vec3<f32>, capture: bool) -> f32 {
    if (!capture) {
        return 1.0;
    }
    if (view.planar_transform.w > 0.5) {
        let u = dot(view.planar_plane, vec4<f32>(world_pos, 1.0));
        let d = 1.0 + u * view.planar_transform.z;
        return clamp(sign(d) * u / max(abs(d), 1e-6), -65504.0, 65504.0);
    }
    // Match sample_plane_tex's projected W, including vertex displacement.
    // Fragment position.w is not consistently reciprocal across native backends.
    let projected_w = (view.view_projection * vec4<f32>(world_pos, 1.0)).w;
    return 2.0 + clamp(projected_w, 0.0, 10000.0);
}

fn compute_view_dir(world_pos: vec3<f32>, capture: bool) -> vec3<f32> {
    let rows = transpose(view.view_projection);
    let ray_to_eye = select(view.eye.xyz - world_pos, -rows[2].xyz, all(rows[3].xyz == vec3<f32>(0.0)));
    return unit_vector(ray_to_eye) * select(1.0, view.planar_transform.y, capture);
}

// A capture cannot sample its own attachment. Approximate the transmitted beam
// by a scalar destination weight, retaining the same Fresnel and extinction
// terms as the primary glass shader. Premultiplied blending keeps highlights
// and emission visible even when almost all background light passes through.
fn glass_background_weight(s: SurfaceData, normal: vec3<f32>, v: vec3<f32>) -> f32 {
    let eta = max(1.0, s.ior);
    let ray = refract(-v, normal, 1.0 / eta);
    let path = max(s.thickness, 0.0) / max(-dot(ray, normal), 0.06);
    let absorption = pow(clamp(s.attenuation_color * s.base_color, vec3<f32>(1e-6), vec3<f32>(1.0)),
        vec3<f32>(path / max(s.attenuation_distance, 1e-4)));
    let f = (eta - 1.0) / (eta + 1.0);
    let escape = (1.0 - f * f) * (1.0 - pow(1.0 - clamp(dot(normal, v), 0.0, 1.0), 5.0));
    return escape * dot(absorption, vec3<f32>(0.2126, 0.7152, 0.0722));
}

public fn make_lighting_context(fin: FragmentIn) -> LightingContext {
    let capture = view.planar_transform.x < 0.0;
    let v = compute_view_dir(fin.world_pos, capture);
    return LightingContext(
        v,
        unit_vector(view.light_direction.xyz),
        view.light_color.rgb,
        view.ibl_ambient.rgb,
        view.env_params.y,
        user_globals.time.x,
    );
}

// Lightweight Forward Unlit evaluator referencing ONLY `view` + `user_globals` (0 engine textures),
// enabling `CANONICAL_V2_FORWARD_LITE_GROUP0` + `CANONICAL_MINIMAL_OBJECT_STORAGE_GROUP2` (16 material slots).
public fn evaluate_unlit_surface(
    fin: FragmentIn,
    surface: SurfaceData,
) -> vec4<f32> {
    let capture = view.planar_transform.x < 0.0;
    let opaque_alpha = compute_capture_opaque_alpha(fin.world_pos, capture);
    let out_a = select(surface.alpha, opaque_alpha, capture && surface.alpha >= 0.999);
    return vec4<f32>((surface.base_color + surface.emissive) * view.env_params.y, out_a);
}

// Forward shading pass evaluator invoked by synthesized `falx_forward_fs`.
public fn evaluate_forward_surface(
    fin: FragmentIn,
    surface: SurfaceData,
    default_shading_model: u32,
    obj: Object,
) -> vec4<f32> {
    // Keep specular AA in uniform flow. Some backends reuse one pair of
    // normal gradients for the whole pixel quad with default derivatives.
    let dx = dpdxFine(surface.normal_ws);
    let dy = dpdyFine(surface.normal_ws);
    let variance = min(0.015, 0.08 * (dot(dx, dx) + dot(dy, dy)));
    let a = surface.roughness * surface.roughness;
    let filtered_rough = min(1.0, sqrt(sqrt(a * a + variance)));

    let capture = view.planar_transform.x < 0.0;
    let opaque_alpha = compute_capture_opaque_alpha(fin.world_pos, capture);
    let sm = select(surface.shading_model, default_shading_model, surface.shading_model == SHADING_MODEL_AUTO);

    if (sm == SHADING_MODEL_UNLIT) {
        let out_a = select(surface.alpha, opaque_alpha, capture && surface.alpha >= 0.999);
        return vec4<f32>((surface.base_color + surface.emissive) * view.env_params.y, out_a);
    }

    let v = compute_view_dir(fin.world_pos, capture);
    let raw_n = unit_vector(fin.world_normal);
    let geom_n = select(raw_n, -raw_n, surface.double_sided && dot(raw_n, v) < 0.0);
    let trans_raw = clamp(surface.transmission, 0.0, 1.0);
    let transmission = trans_raw * (1.0 - clamp(surface.metallic, 0.0, 1.0));
    let flags = object_flags_bits(obj);
    let coverage = select(surface.alpha, 1.0, (flags & (1u << 3u)) != 0u);
    let blend_background = (flags & (1u << 4u)) != 0u;
    let layered_snapshot = (flags & (1u << 5u)) != 0u;
    let is_trans = coverage < 0.999 || transmission > 0.0 || blend_background || layered_snapshot;

    let sp = surface_to_shading_params(surface, geom_n, v, filtered_rough, transmission);

    let baked_scale = object_baked_scale(obj);
    let has_bake = baked_scale > 0.0 && !is_trans;
    var baked = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    if (has_bake) {
        let lm_uv = lightmap_uv_coord(obj, fin.uv1);
        baked = sample_lightmap(lm_uv, flags, fin.world_pos);
    }

    let glossy_coat = sp.coat_weight > 0.1 && sp.coat_roughness < sp.roughness;
    let ray_normal = select(sp.n, sp.coat_n, glossy_coat);
    let ray_roughness = select(sp.roughness, sp.coat_roughness, glossy_coat);
    let reflected = reflect(-v, ray_normal);
    let width = sqrt(mix(
        sp.roughness * sp.roughness,
        ray_roughness * ray_roughness,
        sp.coat_weight / (1.0 + sp.coat_weight),
    ));
    let pr = object_planar_receiver(view, obj);
    let mirror = sample_plane_tex(
        view, planar_color, ibl_sampler,
        pr.transform, pr.plane,
        transmission, fin.world_pos, geom_n, reflected, width,
    );
    let excluded = object_excluded_lights(obj);
    let t_mask = tile_mask_pass(fin.clip_pos.xy, is_trans);

    let lit = shade_full_surface(
        shadow_map, shadow_sampler,
        irradiance_map, prefilter_map, brdf_lut, ibl_sampler,
        screen_ao, screen_ssr,
        sp, fin.world_pos, fin.clip_pos.xy, v, surface.ao,
        surface.emissive, baked.rgb, baked_scale, baked.a,
        object_receive_shadow(obj), t_mask, excluded, has_bake, capture, false,
        mirror, reflected, ray_roughness,
    );

    var radiance = lit * view.env_params.y;
    if (transmission > 0.0 && !capture && !blend_background) {
        radiance += transmission * evaluate_transmitted_glass(
            view, obj, planar_color, ibl_sampler,
            fin.world_pos, fin.clip_pos, sp.n, v,
            surface.base_color, sp.roughness,
            surface.ior, surface.thickness, surface.attenuation_distance,
            surface.attenuation_color, surface.lens_radius, surface.dispersion,
        );
    }
    if (blend_background || layered_snapshot) {
        var keep = transmission * glass_background_weight(surface, sp.n, v);
        if (layered_snapshot) {
            // Refract the opaque scene once. Preserve earlier transparent layers
            // by adding keep * (destination - opaque) through fixed-function blending.
            let opaque = textureLoad(planar_color, vec2<i32>(fin.clip_pos.xy), 0).rgb;
            // Keep the source nonnegative on unsigned HDR targets at refraction edges.
            let limits = select(vec3<f32>(1.0), radiance / max(opaque, vec3<f32>(1e-5)),
                opaque > vec3<f32>(1e-5));
            keep = min(keep, min(limits.r, min(limits.g, limits.b)));
            radiance -= opaque * keep;
        }
        return vec4<f32>(radiance * coverage, coverage * (1.0 - keep));
    }
    return vec4<f32>(radiance, select(coverage, opaque_alpha, capture && !is_trans));
}

// Deferred GBuffer BasePass packer invoked by synthesized `falx_gbuffer_fs`.
public fn pack_surface_gbuffer(
    fin: FragmentIn,
    surface: SurfaceData,
    default_shading_model: u32,
    obj: Object,
) -> GBufferOutputs {
    // Match the per-row and per-column normal gradients used by Forward.
    let dx = dpdxFine(surface.normal_ws);
    let dy = dpdyFine(surface.normal_ws);
    let variance = min(0.015, 0.08 * (dot(dx, dx) + dot(dy, dy)));
    let a = surface.roughness * surface.roughness;
    let filtered_rough = min(1.0, sqrt(sqrt(a * a + variance)));

    let capture = view.planar_transform.x < 0.0;
    let opaque_alpha = compute_capture_opaque_alpha(fin.world_pos, capture);
    let requested_sm = select(surface.shading_model, default_shading_model, surface.shading_model == SHADING_MODEL_AUTO);

    var out: SurfaceGBufferInput;
    out.base_color = surface.base_color;
    out.normal = unit_vector(surface.normal_ws);
    out.metallic = clamp(surface.metallic, 0.0, 1.0);
    out.specular = clamp(surface.specular, 0.0, 1.0);
    out.roughness = filtered_rough;
    out.ao = clamp(surface.ao, 0.0, 1.0);
    out.ext_param = 1.0;
    let baked_scale = object_baked_scale(obj);
    out.shading_model = requested_sm;
    out.receive_shadow = object_receive_shadow(obj);
    out.has_bake = baked_scale > 0.0;
    out.mirror_or_field = 0u;
    out.selective_flag = false;
    out.custom_data = vec4<f32>(0.0);

    if (requested_sm == SHADING_MODEL_UNLIT) {
        out.shading_model = SHADING_MODEL_UNLIT;
        out.scene_color = vec4<f32>(max((surface.base_color + surface.emissive) * view.env_params.y, vec3<f32>(0.0)), opaque_alpha);
        return pack_gbuffer(out);
    }

    let v = compute_view_dir(fin.world_pos, capture);
    let raw_n = unit_vector(fin.world_normal);
    let geom_n = select(raw_n, -raw_n, surface.double_sided && dot(raw_n, v) < 0.0);
    let sp = surface_to_shading_params(surface, geom_n, v, filtered_rough, 0.0);

    var baked = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    if (out.has_bake) {
        let lm_uv = lightmap_uv_coord(obj, fin.uv1);
        baked = sample_lightmap(lm_uv, object_flags_bits(obj), fin.world_pos);
    }

    // Accumulate HDR Emissive + BakedDiffuse directly into MRT 0 SceneColor during BasePass.
    var base_radiance = surface.emissive;
    if (out.has_bake) {
        var ao_sc = 1.0;
        if (!capture && textureDimensions(screen_ao).x > 1u) {
            let ao_dims = vec2<i32>(textureDimensions(screen_ao)) - 1;
            ao_sc = clamp(textureLoad(screen_ao, clamp(vec2<i32>(fin.clip_pos.xy), vec2<i32>(0), ao_dims), 0).r, 0.0, 1.0);
        }
        let visibility = min(surface.ao, ao_sc);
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
        let response = sp.base_color * k_d + multiple;
        var baked_diff = baked.rgb * baked_scale * response * mix(1.0, visibility, 0.32);
        if (sp.coat_weight > 0.0) {
            let coat_nv = max(dot(sp.coat_n, v), 0.0);
            baked_diff *= (1.0 - sp.coat_weight * coat_fresnel(coat_nv));
        }
        base_radiance += baked_diff;
    }
    if (capture && view.reflection.w < 0.0 && view.probe_position.w > 0.0) {
        let tr = capture_fog_transmittance(view, fin.world_pos, v);
        base_radiance = mix(view.reflection.rgb, base_radiance, tr);
    }
    out.scene_color = vec4<f32>(max(base_radiance * view.env_params.y, vec3<f32>(0.0)), opaque_alpha);

    // Gate planar mirror receiver slot using true vertex geom_n during BasePass.
    if (capture) {
        out.mirror_or_field = select(0u, 1u, view.planar_transform.y < 0.0);
    } else {
        let p_idx = object_planar_index_plus_1(obj);
        if (p_idx > 0u && p_idx <= 4u) {
            let rec = view.planar_receivers[p_idx - 1u];
            if (rec.transform.x > 0.0) {
                let h = abs(dot(vec4<f32>(fin.world_pos, 1.0), rec.plane));
                if (h <= 0.009 && dot(geom_n, rec.plane.xyz) >= 0.95) {
                    out.mirror_or_field = p_idx;
                }
            }
        }
    }

    let horizon = baked.a;
    let static_ao = min(surface.ao, horizon);
    let ior_r = (surface.ior - 1.0) / max(surface.ior + 1.0, 1e-4);
    let base_dielectric = mix(0.08 * clamp(surface.specular, 0.0, 1.0), ior_r * ior_r, select(0.0, 1.0, abs(surface.ior - 1.5) > 0.001));
    let dielectric_f0 = min(vec3<f32>(1.0), surface.specular_color * base_dielectric);
    let scalar_f0 = dot(dielectric_f0, vec3<f32>(1.0 / 3.0));
    out.specular = clamp(scalar_f0 / 0.08, 0.0, 1.0);

    // Strictly respect static `requested_sm` so GBufferC.a[3:0] matches the BasePass 3-bit Stencil ID
    // with zero implicit per-pixel ShadingModel promotion and zero cross-model ClearCoat overlay.
    switch requested_sm {
        case SHADING_MODEL_CLEAR_COAT: {
            out.shading_model = SHADING_MODEL_CLEAR_COAT;
            out.ao = surface.ao;
            out.ext_param = sp.coat_weight;
            out.selective_flag = true;
            out.custom_data = vec4<f32>(sp.coat_roughness, horizon, oct_pack_unorm(sp.coat_n));
        }
        case SHADING_MODEL_CLOTH: {
            out.shading_model = SHADING_MODEL_CLOTH;
            out.ao = static_ao;
            out.ext_param = sp.cloth_translucency;
            if (any(sp.silk.rgb > vec3<f32>(0.0))) {
                out.selective_flag = false;
                out.custom_data = vec4<f32>(sqrt(clamp(sp.silk.rgb, vec3<f32>(0.0), vec3<f32>(1.0))), sp.silk.a);
            } else {
                out.selective_flag = true;
                out.custom_data = vec4<f32>(clamp(sp.cloth_sheen, 0.0, 1.0), 0.0, 0.0, 0.0);
            }
        }
        case SHADING_MODEL_ANISOTROPIC: {
            out.shading_model = SHADING_MODEL_ANISOTROPIC;
            out.ao = static_ao;
            out.ext_param = sp.anisotropy;
            out.selective_flag = false;
            out.custom_data = vec4<f32>(encode_tangent_angle(sp.n, sp.fiber_axis), 0.0, 0.0, sp.retro);
        }
        case SHADING_MODEL_FOLIAGE: {
            out.shading_model = SHADING_MODEL_FOLIAGE;
            out.ao = static_ao;
            out.ext_param = sp.cloth_translucency;
            out.custom_data = vec4<f32>(horizon, 0.0, 0.0, 0.0);
            out.selective_flag = valid_geom_normal(geom_n);
            if (out.selective_flag) {
                out.custom_data = vec4<f32>(horizon, pack_geom_normal_12(geom_n));
            }
        }
        case SHADING_MODEL_SPECULAR_TINT: {
            out.shading_model = SHADING_MODEL_SPECULAR_TINT;
            out.ao = static_ao;
            out.specular = sp.f90.x;
            out.ext_param = sp.retro;
            out.selective_flag = false;
            out.custom_data = vec4<f32>(sqrt(clamp(sp.f0, vec3<f32>(0.0), vec3<f32>(1.0))), 0.0);
        }
        case SHADING_MODEL_SUBSURFACE: {
            out.shading_model = SHADING_MODEL_SUBSURFACE;
            out.ao = static_ao;
            out.ext_param = clamp(sp.subsurface_weight, 0.0, 1.0);
            out.custom_data = vec4<f32>(
                sqrt(clamp(sp.subsurface_color, vec3<f32>(0.0), vec3<f32>(1.0))),
                clamp(sp.subsurface_radius * 0.5, 0.0, 1.0),
            );
        }
        default: {
            out.shading_model = SHADING_MODEL_DEFAULT_LIT;
            out.ao = surface.ao;
            out.ext_param = horizon;
            out.selective_flag = valid_geom_normal(geom_n);
            if (out.selective_flag) {
                out.custom_data = pack_geom_normal_16(geom_n);
            }
        }
    }

    return pack_gbuffer(out);
}
