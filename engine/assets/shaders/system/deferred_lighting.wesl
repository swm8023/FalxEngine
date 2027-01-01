// Falx Shader 2.0 Specialized Fullscreen Deferred Lighting & GBuffer Debug Pass.
//
// Specializes per ShadingModel via `DEFERRED_SHADING_MODEL` (`0` = DebugView / generic,
// `1..=7` = single-model minimal variants dispatched via 3-bit hardware Stencil inside
// one single RenderPass). Each specialized variant only decodes its own GBufferD layout.

import falx::scene_common::{view, PlanarReceiver};
import falx::gbuffer::{
    SHADING_MODEL_UNLIT, SHADING_MODEL_DEFAULT_LIT, SHADING_MODEL_CLEAR_COAT,
    SHADING_MODEL_CLOTH, SHADING_MODEL_ANISOTROPIC, SHADING_MODEL_FOLIAGE,
    SHADING_MODEL_SPECULAR_TINT, SHADING_MODEL_SUBSURFACE,
    unpack_gbuffer_c, unpack_gbuffer_ab, unpack_gbuffer_d,
    oct_unpack_unorm, decode_tangent_angle, reconstruct_geom_normal,
    unpack_geom_normal_16, unpack_geom_normal_12,
};
import falx::shading::{unit_vector, default_shading_params};
import falx::lighting::{empty_planar_hit, sample_plane_tex, shade_full_surface};

@shader(domain(system), hidden)
@enum_keyword(Debug(0), DefaultLit(1), ClearCoat(2), Cloth(3), Anisotropic(4), Foliage(5), SpecularTint(6), Subsurface(7))
override DEFERRED_SHADING_MODEL: i32 = 0;

struct DeferredLightingParams {
    inverse_vp: mat4x4<f32>,
    // x = debug_view_mode:
    //   0 = Lit (normal additive lighting)
    //   1 = BaseColor, 2 = Normal, 3 = Roughness, 4 = Metallic,
    //   5 = AO, 6 = Emissive (pass-through), 7 = ShadingModel, 8 = Velocity
    debug_mode: vec4<u32>,
};

@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;
@group(0) @binding(3) var irradiance_map: texture_cube<f32>;
@group(0) @binding(4) var prefilter_map: texture_cube<f32>;
@group(0) @binding(5) var brdf_lut: texture_2d<f32>;
@group(0) @binding(6) var ibl_sampler: sampler;
@group(0) @binding(7) var screen_ao: texture_2d<f32>;
@group(0) @binding(8) var reflection_depth: texture_depth_2d;
@group(0) @binding(9) var reflection_velocity: texture_2d<f32>;
@group(0) @binding(10) var reflection_history: texture_2d<f32>;
@group(0) @binding(11) var<storage, read> light_tiles: array<vec2<u32>>;
@group(0) @binding(12) var<uniform> deferred_params: DeferredLightingParams;
@group(0) @binding(13) var gb_a: texture_2d<f32>;
@group(0) @binding(14) var gb_b: texture_2d<f32>;
@group(0) @binding(15) var gb_c: texture_2d<f32>;
@group(0) @binding(16) var gb_d: texture_2d<f32>;
struct PlanarReceivers {
    receivers: array<PlanarReceiver, 4>,
};

@group(0) @binding(17) var<uniform> planar_receivers: PlanarReceivers;
@group(0) @binding(18) var plane0: texture_2d<f32>;
@group(0) @binding(19) var plane1: texture_2d<f32>;
@group(0) @binding(20) var plane2: texture_2d<f32>;
@group(0) @binding(21) var plane3: texture_2d<f32>;

fn tile_mask_deferred(position: vec2<f32>) -> u32 {
    let size = light_tiles[0];
    let tile = vec2<u32>(position) / 16u;
    if (any(tile >= size)) {
        return 0xffffffffu;
    }
    return light_tiles[1u + tile.y * size.x + tile.x].x;
}

fn shading_model_debug_color(id: u32) -> vec3<f32> {
    switch id {
        case SHADING_MODEL_UNLIT: { return vec3<f32>(0.15, 0.15, 0.15); }
        case SHADING_MODEL_DEFAULT_LIT: { return vec3<f32>(0.25, 0.65, 0.95); }
        case SHADING_MODEL_CLEAR_COAT: { return vec3<f32>(0.15, 0.90, 0.85); }
        case SHADING_MODEL_CLOTH: { return vec3<f32>(0.85, 0.35, 0.90); }
        case SHADING_MODEL_ANISOTROPIC: { return vec3<f32>(0.95, 0.80, 0.20); }
        case SHADING_MODEL_FOLIAGE: { return vec3<f32>(0.25, 0.85, 0.30); }
        case SHADING_MODEL_SPECULAR_TINT: { return vec3<f32>(0.95, 0.50, 0.20); }
        case SHADING_MODEL_SUBSURFACE: { return vec3<f32>(0.95, 0.25, 0.35); }
        default: { return vec3<f32>(1.0, 0.0, 1.0); }
    }
}

@vertex
fn screen_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}

@pass(role(tiled_lighting), vertex(screen_main), cull(none), depth_write(false))
@fragment
fn lighting_main(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let coord = vec2<i32>(pixel.xy);
    let depth = textureLoad(reflection_depth, coord, 0);
    if (depth >= 1.0) {
        discard;
    }

    let c = unpack_gbuffer_c(textureLoad(gb_c, coord, 0));
    if (DEFERRED_SHADING_MODEL == 0) {
        let debug_mode = deferred_params.debug_mode.x;
        if (debug_mode != 0u) {
            let ab_dbg = unpack_gbuffer_ab(textureLoad(gb_a, coord, 0), textureLoad(gb_b, coord, 0));
            switch debug_mode {
                case 1u: { return vec4<f32>(ab_dbg.base_color, 1.0); }
                case 2u: { return vec4<f32>(ab_dbg.normal * 0.5 + 0.5, 1.0); }
                case 3u: { return vec4<f32>(vec3<f32>(ab_dbg.roughness), 1.0); }
                case 4u: { return vec4<f32>(vec3<f32>(c.metallic), 1.0); }
                case 5u: { return vec4<f32>(vec3<f32>(ab_dbg.ao), 1.0); }
                case 6u: { discard; } // Emissive/SceneColor already present in MRT 0
                case 7u: { return vec4<f32>(shading_model_debug_color(c.shading_model), 1.0); }
                case 8u: {
                    let mv = textureLoad(reflection_velocity, coord, 0);
                    let vis = vec3<f32>(abs(mv.x) * 24.0, abs(mv.y) * 24.0, select(0.0, 0.15, mv.w > 0.5));
                    return vec4<f32>(vis, 1.0);
                }
                default: {}
            }
        }
        if (c.shading_model == SHADING_MODEL_UNLIT) {
            discard;
        }
    }

    let capture = view.planar_transform.x < 0.0;
    let lens = capture && view.planar_transform.w > 0.5;
    if (lens && view.planar_transform.z < 0.0 && ((c.mirror_or_field & 1u) != 0u) != (view.planar_transform.y < 0.0)) {
        discard;
    }

    let ab = unpack_gbuffer_ab(textureLoad(gb_a, coord, 0), textureLoad(gb_b, coord, 0));
    let dims = vec2<i32>(textureDimensions(gb_a));
    let ndc = pixel.xy / vec2<f32>(dims) * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
    let p = deferred_params.inverse_vp * vec4<f32>(ndc, depth, 1.0);
    let world = p.xyz / p.w;
    let rows = transpose(view.view_projection);
    let v = unit_vector(select(view.eye.xyz - world, -rows[2].xyz, all(rows[3].xyz == vec3<f32>(0.0))))
        * select(1.0, view.planar_transform.y, capture);

    let n = ab.normal;
    // Share the extended models' D load with Foliage. Legacy DefaultLit
    // writers leave bit 7 clear and do not need to supply data in D.
    var d = vec4<f32>(0.0);
    if (DEFERRED_SHADING_MODEL != 1 && (DEFERRED_SHADING_MODEL != 0 || c.shading_model != SHADING_MODEL_DEFAULT_LIT)) {
        d = unpack_gbuffer_d(textureLoad(gb_d, coord, 0));
    }
    var geom_n = n;
    if ((DEFERRED_SHADING_MODEL == 0 || DEFERRED_SHADING_MODEL == 1)
        && c.shading_model == SHADING_MODEL_DEFAULT_LIT && c.selective_flag) {
        geom_n = unpack_geom_normal_16(textureLoad(gb_d, coord, 0));
    } else if ((DEFERRED_SHADING_MODEL == 0 || DEFERRED_SHADING_MODEL == 5)
        && c.shading_model == SHADING_MODEL_FOLIAGE && c.selective_flag) {
        geom_n = unpack_geom_normal_12(d.gba);
    } else {
        geom_n = reconstruct_geom_normal(reflection_depth, coord, dims, deferred_params.inverse_vp, world, depth, v, n);
    }

    let dielectric_scalar = 0.08 * c.specular;
    let base_f0 = mix(vec3<f32>(dielectric_scalar), ab.base_color, c.metallic);
    var sp = default_shading_params(ab.base_color, c.metallic, ab.roughness, n, geom_n, base_f0);
    var horizon = ab.ao;

    if (DEFERRED_SHADING_MODEL == 1) {
        horizon = c.ext_param;
    } else if (DEFERRED_SHADING_MODEL == 2) {
        sp.coat_weight = c.ext_param;
        sp.coat_roughness = d.r;
        horizon = d.g;
        sp.coat_n = select(unit_vector(mix(geom_n, n, 0.67)), oct_unpack_unorm(d.ba), c.selective_flag);
    } else if (DEFERRED_SHADING_MODEL == 3) {
        sp.cloth_translucency = c.ext_param;
        if (c.selective_flag) {
            sp.cloth_sheen = d.r;
        } else {
            sp.silk = vec4<f32>(d.rgb * d.rgb, d.a);
        }
    } else if (DEFERRED_SHADING_MODEL == 4) {
        sp.anisotropy = c.ext_param;
        sp.fiber_axis = decode_tangent_angle(n, d.r);
        sp.retro = d.a;
    } else if (DEFERRED_SHADING_MODEL == 5) {
        sp.cloth_translucency = c.ext_param;
        horizon = d.r;
    } else if (DEFERRED_SHADING_MODEL == 6) {
        sp.f0 = d.rgb * d.rgb;
        sp.f90 = vec3<f32>(c.specular);
        sp.retro = c.ext_param;
    } else if (DEFERRED_SHADING_MODEL == 7) {
        sp.subsurface_weight = c.ext_param;
        sp.subsurface_color = d.rgb * d.rgb;
        sp.subsurface_radius = d.a * 2.0;
    } else {
        // Generic fallback (DEFERRED_SHADING_MODEL == 0)
        if (c.shading_model == SHADING_MODEL_DEFAULT_LIT) {
            horizon = c.ext_param;
        } else {
            switch c.shading_model {
                case SHADING_MODEL_CLEAR_COAT: {
                    sp.coat_weight = c.ext_param;
                    sp.coat_roughness = d.r;
                    horizon = d.g;
                    sp.coat_n = select(unit_vector(mix(geom_n, n, 0.67)), oct_unpack_unorm(d.ba), c.selective_flag);
                }
                case SHADING_MODEL_CLOTH: {
                    sp.cloth_translucency = c.ext_param;
                    if (c.selective_flag) {
                        sp.cloth_sheen = d.r;
                    } else {
                        sp.silk = vec4<f32>(d.rgb * d.rgb, d.a);
                    }
                }
                case SHADING_MODEL_ANISOTROPIC: {
                    sp.anisotropy = c.ext_param;
                    sp.fiber_axis = decode_tangent_angle(n, d.r);
                    sp.retro = d.a;
                }
                case SHADING_MODEL_FOLIAGE: {
                    sp.cloth_translucency = c.ext_param;
                    horizon = d.r;
                }
                case SHADING_MODEL_SPECULAR_TINT: {
                    sp.f0 = d.rgb * d.rgb;
                    sp.f90 = vec3<f32>(c.specular);
                    sp.retro = c.ext_param;
                }
                case SHADING_MODEL_SUBSURFACE: {
                    sp.subsurface_weight = c.ext_param;
                    sp.subsurface_color = d.rgb * d.rgb;
                    sp.subsurface_radius = d.a * 2.0;
                }
                default: {}
            }
        }
    }

    var reflected = reflect(-v, n);
    var ray_roughness = ab.roughness;
    if (DEFERRED_SHADING_MODEL == 2 || DEFERRED_SHADING_MODEL == 0) {
        let glossy = sp.coat_weight > 0.1 && sp.coat_roughness < ab.roughness;
        reflected = reflect(-v, select(n, sp.coat_n, glossy));
        ray_roughness = select(ab.roughness, sp.coat_roughness, glossy);
    }

    var mirror = empty_planar_hit();
    if (!capture && c.mirror_or_field > 0u && c.mirror_or_field <= 4u) {
        var width = ab.roughness;
        if (DEFERRED_SHADING_MODEL == 2 || DEFERRED_SHADING_MODEL == 0) {
            width = sqrt(mix(
                ab.roughness * ab.roughness,
                ray_roughness * ray_roughness,
                sp.coat_weight / (1.0 + sp.coat_weight),
            ));
        }
        switch (c.mirror_or_field - 1u) {
            case 0u: {
                let rec = planar_receivers.receivers[0];
                let pn = select(geom_n, rec.plane.xyz, dot(geom_n, rec.plane.xyz) < 0.95);
                mirror = sample_plane_tex(view, plane0, ibl_sampler, rec.transform, rec.plane, 0.0, world, pn, reflected, width);
            }
            case 1u: {
                let rec = planar_receivers.receivers[1];
                let pn = select(geom_n, rec.plane.xyz, dot(geom_n, rec.plane.xyz) < 0.95);
                mirror = sample_plane_tex(view, plane1, ibl_sampler, rec.transform, rec.plane, 0.0, world, pn, reflected, width);
            }
            case 2u: {
                let rec = planar_receivers.receivers[2];
                let pn = select(geom_n, rec.plane.xyz, dot(geom_n, rec.plane.xyz) < 0.95);
                mirror = sample_plane_tex(view, plane2, ibl_sampler, rec.transform, rec.plane, 0.0, world, pn, reflected, width);
            }
            default: {
                let rec = planar_receivers.receivers[3];
                let pn = select(geom_n, rec.plane.xyz, dot(geom_n, rec.plane.xyz) < 0.95);
                mirror = sample_plane_tex(view, plane3, ibl_sampler, rec.transform, rec.plane, 0.0, world, pn, reflected, width);
            }
        }
    }

    let t_mask = tile_mask_deferred(pixel.xy);
    let result = shade_full_surface(
        shadow_map, shadow_sampler,
        irradiance_map, prefilter_map, brdf_lut, ibl_sampler,
        screen_ao, reflection_depth, reflection_velocity, reflection_history,
        sp, world, pixel.xy, v, ab.ao,
        vec3<f32>(0.0), vec3<f32>(0.0), 0.0, horizon,
        ab.receive_shadow, t_mask, 0u, ab.has_bake, capture, true,
        mirror, reflected, ray_roughness,
    );
    return vec4<f32>(max(result * view.env_params.y, vec3<f32>(0.0)), 0.0);
}
