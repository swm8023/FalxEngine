// Baked bounce + direct light. The Android path uses a single HDR pass and tone map.
import falx::scene_common::{View, Object, Material, transform_world_position, transform_world_normal, transform_world_tangent, lightmap_uv_coord};
import falx::pbr_lighting::{map_coord, direct_ggx, fresnel_schlick_roughness, schlick_weight, unit_vector};

override USE_ALPHA_MASK: bool = false;
@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var shadow_map: texture_depth_2d;
@group(0) @binding(2) var shadow_sampler: sampler_comparison;
@group(0) @binding(3) var irradiance_map: texture_cube<f32>;
@group(0) @binding(4) var prefilter_map: texture_cube<f32>;
@group(0) @binding(5) var brdf_lut: texture_2d<f32>;
@group(0) @binding(6) var ibl_sampler: sampler;
@group(1) @binding(0) var<storage, read> materials: array<Material>;
@group(1) @binding(1) var base_color_texture: texture_2d<f32>;
@group(1) @binding(2) var normal_texture: texture_2d<f32>;
@group(1) @binding(3) var mr_texture: texture_2d<f32>;
@group(1) @binding(4) var occlusion_texture: texture_2d<f32>;
@group(1) @binding(5) var emissive_texture: texture_2d<f32>;
@group(1) @binding(6) var detail_texture: texture_2d<f32>;
@group(1) @binding(7) var base_color_sampler: sampler;
@group(2) @binding(0) var<storage, read> objects: array<Object>;
@group(2) @binding(1) var lightmap: texture_2d<f32>;

struct Varying {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) bake: vec4<f32>,
    @location(2) tint: vec4<f32>,
    @location(3) normal: vec3<f32>,
    @location(4) to_eye: vec3<f32>,
    @location(5) @interpolate(flat) material_id: u32,
    @location(6) secondary: vec2<f32>,
    @location(7) extra: vec4<f32>,
    @location(8) tangent: vec4<f32>,
    @location(9) @interpolate(flat) lights: u32,
};

@vertex
fn vs(@location(0) position: vec3<f32>, @location(1) normal: vec3<f32>,
      @location(2) tangent: vec4<f32>,
      @location(3) uv: vec2<f32>, @location(4) uv1: vec2<f32>,
      @location(5) color: vec4<f32>, @location(6) extra: vec4<f32>,
      @location(7) ids: vec2<u32>) -> Varying {
    let obj = objects[ids.x];
    let world = transform_world_position(obj, position);
    var out: Varying;
    out.position = view.view_projection * world;
    out.normal = transform_world_normal(obj, normal);
    out.tangent = transform_world_tangent(obj, tangent);
    out.to_eye = view.eye.xyz - world.xyz;
    out.uv = uv;
    out.secondary = uv1;
    out.extra = extra;
    out.tint = color;
    out.bake = vec4<f32>(lightmap_uv_coord(obj, uv1), obj.lighting.xy);
    // Forward setup packs the culled lights into two exactly representable halves.
    let excluded = u32(obj.lighting.z) | (u32(obj.lighting.w) << 16u);
    let count = min(u32(view.shadow_params.x), 32u);
    let enabled = select((1u << (count & 31u)) - 1u, 0xffffffffu, count == 32u);
    out.lights = enabled & ~excluded;
    out.material_id = ids.y;
    return out;
}

// The candle and hearth use flipbooks. Clamp within each cell to avoid sampling its neighbours.
fn flame(uv: vec2<f32>, grid: vec2<f32>, frame: f32) -> vec3<f32> {
    let i = frame % (grid.x * grid.y);
    let cell = vec2<f32>(i % grid.x, floor(i / grid.x));
    let margin = grid * 0.5 / vec2<f32>(textureDimensions(emissive_texture));
    let st = (cell + clamp(uv, margin, 1.0 - margin)) / grid;
    return textureSampleLevel(emissive_texture, base_color_sampler, st, 0.).rgb;
}

fn slot(p: Varying, i: u32) -> vec2<f32> {
    let a = materials[p.material_id].map_uv[2u*i];
    let b = materials[p.material_id].map_uv[2u*i + 1u];
    let tr = materials[p.material_id].uv_transform;
    return map_coord(a, b, p.uv, p.secondary, p.extra) * tr.xy + tr.zw;
}

// The directional atlas occupies its top square. Filter four comparisons
// across the projected window frames and bias receivers along the normal.
fn sunlight(world: vec3<f32>, n: vec3<f32>, receives: bool) -> f32 {
    if (!receives || view.shadow_params.y < 0.5) { return 1.; }
    let facing = clamp(dot(n, view.light_direction.xyz), 0., 1.);
    let offset = 4. * view.shadow_params.w * sqrt(max(0., 1.-facing*facing));
    let sc = view.shadow_view_projection * vec4<f32>(world + n * offset, 1.);
    let uv = sc.xy * vec2<f32>(0.5, -0.5) + 0.5;
    if (sc.z < 0. || sc.z > 1. || any(abs(sc.xy) > vec2<f32>(1.))) { return 1.; }
    let dims = vec2<f32>(textureDimensions(shadow_map));
    let st = clamp(uv * dims.x, vec2<f32>(1.2), vec2<f32>(dims.x-1.2)) / dims;
    let bias = view.shadow_params.z * max(1.0-facing, 0.25);
    let ref_z = sc.z - bias;
    let d = 0.66 / dims;
    let a = textureSampleCompareLevel(shadow_map, shadow_sampler, st - d, ref_z);
    let b = textureSampleCompareLevel(shadow_map, shadow_sampler, st + d, ref_z);
    let c = textureSampleCompareLevel(shadow_map, shadow_sampler, st + vec2<f32>(d.x, -d.y), ref_z);
    let e = textureSampleCompareLevel(shadow_map, shadow_sampler, st + vec2<f32>(-d.x, d.y), ref_z);
    return 0.25 * (a + b + c + e);
}

fn probe_direction(world: vec3<f32>, ray: vec3<f32>) -> vec3<f32> {
    if (view.probe_position.w < 0.5) { return ray; }
    let wall = select(view.probe_min.xyz, view.probe_max.xyz, ray >= vec3<f32>(0.));
    let t = abs(wall - world) / max(abs(ray), vec3<f32>(1e-5));
    return world - view.probe_position.xyz + ray * min(t.x, min(t.y, t.z));
}

// Finite point lights and softboxes. The lightmap already includes the
// baked fraction of each diffuse lobe, but none of the view-dependent glints.
fn local_light(lights: u32, world: vec3<f32>, n: vec3<f32>, v: vec3<f32>, diffuse: vec3<f32>,
               f0: vec3<f32>, rough: f32, has_bake: bool, visibility: f32) -> vec3<f32> {
    let nv = max(dot(n, v), 0.001);
    let ray = reflect(-v, n);
    let fresnel = fresnel_schlick_roughness(nv, f0, rough);
    let alpha = rough*rough;
    var color = vec3<f32>(0.);
    for (var mask = lights; mask != 0u; mask &= mask - 1u) {
        let i = firstTrailingBit(mask);
        let light = view.lights[i];
        let delta = light.pos_kind.xyz - world;
        let d2 = max(dot(delta, delta), 0.0001);
        let r2 = light.dir_range.w * light.dir_range.w;
        if (d2 >= r2 || dot(n, delta) <= 0.) { continue; }
        let q = d2 / r2;
        let window = 1. - q*q;
        let incident = light.color_intensity.rgb * (window * window);
        let l = delta * inverseSqrt(d2);
        let nl = max(dot(n,l), 0.);
        let weight = select(1., 1. - light.cone_params.w, has_bake);
        if (light.pos_kind.w > 2.5) {
            let forward = light.dir_range.xyz;
            let facing = -dot(delta, forward);
            if (facing < 0.) { continue; }
            let axis = view.areas[i];
            let size = vec2<f32>(length(axis.xyz), axis.w);
            let area = max(4. * size.x * size.y, 0.001);
            color += incident * diffuse * (weight * nl * max(-dot(l,forward),0.) / (d2 + area * 0.31831));
            let cosine = -dot(ray, forward);
            if (cosine <= 0.001) { continue; }
            let t = facing / cosine;
            let hit = ray * t - delta;
            let right = unit_vector(axis.xyz);
            let up = cross(right, forward);
            let xy = vec2<f32>(dot(hit, right), dot(hit, up));
            let slant = vec2<f32>(dot(ray, right), dot(ray, up)) / cosine;
            let spread = max(1.8 * alpha * t, 0.01);
            let feather = light.cone_params.z;
            let variance = (spread*spread + feather*feather) * (1. + slant*slant);
            let lo = xy - size;
            let hi = xy + size;
            let coverage = 0.5 * (hi * inverseSqrt(hi*hi + variance) - lo * inverseSqrt(lo*lo + variance));
            let masking = nv / mix(nv, 1., alpha);
            color += incident * fresnel * (coverage.x * coverage.y * masking * visibility / area);
        } else {
            let radius2 = light.cone_params.z * light.cone_params.z;
            let h = unit_vector(l + v);
            let nh = max(dot(n, h), 0.);
            let variance = alpha*alpha + 0.25 * radius2 / (d2 + radius2);
            let denom = 1. + nh*nh*(variance-1.);
            let spec = variance / max(12.56637 * denom*denom * mix(nv, 1., alpha), 0.0001);
            color += incident * (diffuse * (weight * nl) + fresnel * (spec * visibility))
                   / (d2 + max(0.05, radius2));
        }
    }
    return color;
}

// Integrate the visible sun along the section of the view ray inside the room.
// Fixed screen-space jitter avoids temporal flicker without a history buffer.
fn scatter(ray: vec3<f32>, distance: f32, pixel: vec2<f32>) -> vec3<f32> {
    if (view.shadow_params.y < 0.5) { return vec3<f32>(0.); }
    let start = (view.shadow_view_projection * vec4<f32>(view.eye.xyz, 1.)).xyz;
    let span = (view.shadow_view_projection * vec4<f32>(ray * distance, 0.)).xyz;
    let size = i32(textureDimensions(shadow_map).x);
    let jitter = fract(52.9829189 * fract(dot(pixel,vec2<f32>(0.06711056,0.00583715))));
    let steps = 8;
    var sun = 0.;
    for (var i = 0; i < steps; i++) {
        let pos = start + span * ((f32(i)+jitter) / f32(steps));
        let uv = pos.xy * vec2<f32>(0.5,-0.5) + 0.5;
        let xy = clamp(vec2<i32>(uv * f32(size)), vec2<i32>(0), vec2<i32>(size-1));
        sun += select(0.,1.,pos.z <= textureLoad(shadow_map,xy,0));
    }
    let g = 0.59;
    let q = 1. + g*g - 2.*g*clamp(dot(ray,view.light_direction.xyz),-1.,1.);
    let phase = (1.-g*g) / (12.56637 * q * sqrt(q));
    return view.light_color.rgb * (0.94 * phase * sun / f32(steps));
}

// Match the office fog settings using the probe boundary as the room exit.
fn atmosphere(lit: vec3<f32>, world: vec3<f32>, v: vec3<f32>, distance: f32, pixel: vec2<f32>) -> vec3<f32> {
    let outside = max(world - view.probe_max.xyz, view.probe_min.xyz - world);
    let t = max(outside, vec3<f32>(0.)) / max(abs(v), vec3<f32>(1e-5));
    let path = select(0., min(distance, max(t.x,max(t.y,t.z))), view.probe_position.w > 0.);
    let exterior = mix(vec3<f32>(1.72,2.06,2.56), lit, exp(-0.0079 * path));
    let inside = min(distance - path, 22.);
    let fog = vec3<f32>(0.099,0.103,0.115) + scatter(-v, inside, pixel);
    let indoor = mix(fog, exterior, exp(-0.0066 * inside));
    let luma = dot(indoor, vec3<f32>(0.2126,0.7152,0.0722));
    // Soften highlights before Android's ACES curve. The PC film response
    // has a gentler shoulder and less saturated highlights.
    let gain = 0.39 + 0.46 / (1. + 3.8 * luma);
    return mix(vec3<f32>(luma), indoor, 0.85) * gain;
}

@fragment
fn fs(p: Varying) -> @location(0) vec4<f32> {
    let id = p.material_id;
    let flags = materials[id].texture_flags;
    let tr = materials[id].uv_transform;
    let detail = materials[id].detail;
    let tex = textureSample(base_color_texture, base_color_sampler, slot(p,0u));
    let base = materials[id].base_color * p.tint * select(vec4<f32>(1.), tex, (flags & 1u) != 0u);
    let norm = textureSample(normal_texture, base_color_sampler, slot(p,1u)).xyz;
    let orm = textureSample(mr_texture, base_color_sampler, slot(p,2u)).rgb;
    let mr = select(vec3<f32>(1.), orm, (flags & 4u) != 0u);
    let ao_uv = slot(p,3u);
    let ao_dx = dpdx(ao_uv);
    let ao_dy = dpdy(ao_uv);
    let detail_uv = (p.uv * tr.xy + tr.zw) * detail.x;
    let dx = dpdx(detail_uv);
    let dy = dpdy(detail_uv);
    if (USE_ALPHA_MASK && base.a < materials[id].alpha_cutoff) { discard; }
    let exposure = view.env_params.y * 1.69;
    let blend = (flags & 32u) != 0u;
    if ((flags & 2048u) != 0u) { return vec4<f32>(base.rgb * exposure, select(1.,base.a,blend)); }
    var emission = materials[id].emissive_factor.rgb * materials[id].pbr_data[4].w;
    if ((flags & 16u) != 0u) {
        let st = slot(p,4u);
        let grid = materials[id].layers.yz;
        if (grid.x * grid.y > 1.0) {
            let frame = materials[id].layers.w * view.env_params.w;
            emission *= mix(flame(st, grid, floor(frame)), flame(st, grid, floor(frame) + 1.), fract(frame));
        } else {
            emission *= textureSampleLevel(emissive_texture, base_color_sampler, st, 0.).rgb;
        }
    }
    if ((flags & 64u) != 0u) { return vec4<f32>(emission * exposure, base.a); }

    var ao = 1.;
    if ((flags & 512u) != 0u) {
        ao = mr.r;
    } else if ((flags & 8u) != 0u) {
        ao = textureSampleGrad(occlusion_texture, base_color_sampler, ao_uv, ao_dx, ao_dy).r;
    }
    ao = mix(1., ao, materials[id].occlusion_strength);
    var grain = vec3<f32>(0.);
    if (detail.x > 0.) {
        grain = textureSampleGrad(detail_texture, base_color_sampler, detail_uv, dx, dy).rgb * 2. - 256./255.;
    }
    let albedo = clamp(base.rgb * (1. + grain.z * detail.y), vec3<f32>(0.), vec3<f32>(1.));
    let metallic = clamp(materials[id].metallic * mr.b, 0., 1.);
    // Fold the clearcoat into one specular lobe for the mobile path.
    let coat = materials[id].emissive_factor.w;
    let width = materials[id].roughness * mr.g + grain.z * detail.w;
    let rough = clamp(mix(width, materials[id].layers.x, coat / (1. + coat)), 0.1, 1.);
    let f0 = mix(vec3<f32>(0.04 + 0.025 * coat), albedo, metallic);
    let world = view.eye.xyz - p.to_eye;
    let v = unit_vector(p.to_eye);
    let raw = unit_vector(p.normal);
    let geom = select(raw, -raw, (flags & 128u) != 0u && dot(raw,v) < 0.);
    let t = unit_vector(p.tangent.xyz - geom * dot(geom, p.tangent.xyz));
    let b = cross(geom,t) * p.tangent.w;
    let tangent = select(vec3<f32>(0.,0.,1.), norm*2.-1., (flags & 2u) != 0u);
    let slope = tangent.xy * materials[id].normal_scale + grain.xy * detail.z;
    let n = unit_vector(t * slope.x + b * slope.y + geom * tangent.z);

    let has_bake = p.bake.z > 0. && !blend;
    let ibl = view.ibl_ambient.w * view.env_params.z;
    let lut = textureSampleLevel(brdf_lut,ibl_sampler,vec2<f32>(max(dot(n,v),0.),rough),0.).rg;
    let fresnel = min(f0 * lut.x + lut.y, vec3<f32>(1.));
    var indirect: vec3<f32>;
    var visibility = ao;
    if (has_bake) {
        let baked = textureSampleLevel(lightmap, ibl_sampler, p.bake.xy, 0.);
        indirect = baked.rgb * baked.rgb * p.bake.z * mix(1.,ao,0.32);
        visibility = min(ao, baked.a);
    } else {
        let sky = textureSampleLevel(irradiance_map, ibl_sampler, n, 0.).rgb;
        indirect = (sky * ibl + view.ibl_ambient.rgb) * ao;
    }
    // Fade probe and area highlights at the geometric horizon. At grazing
    // angles the mobile probe cannot resolve occluders on the tabletop.
    let reflected = reflect(-v,n);
    visibility *= smoothstep(-0.06,0.41,dot(geom,reflected));
    let ray = probe_direction(world, reflected);
    let gloss = textureSampleLevel(prefilter_map, ibl_sampler, ray, rough * view.env_params.x).rgb;
    let diffuse = albedo * (1. - metallic);
    var lit = indirect * diffuse * (1. - fresnel) + gloss * fresnel * ibl * visibility + emission;
    let sun = unit_vector(view.light_direction.xyz);
    if (dot(sun,n) > 0.) {
        let shadow = sunlight(world,geom,p.bake.w > 0.5);
        let h = unit_vector(v + sun);
        let f = f0 + (1. - f0) * schlick_weight(dot(v,h));
        let radius = view.light_direction.w;
        let variance = rough*rough*rough*rough + 0.25*radius*radius;
        lit += direct_ggx(albedo,metallic,variance,n,v,sun,h,view.light_color.rgb * shadow,
                          select(1.,1. - view.light_color.w,has_bake),f);
    }
    lit += local_light(p.lights,world,n,v,diffuse * 0.30557749,f0,rough,has_bake,visibility);
    let color = atmosphere(lit,world,v,length(p.to_eye),p.position.xy);
    return vec4<f32>(color * exposure, select(1.,base.a,blend));
}
