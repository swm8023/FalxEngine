// Forward, baked diffuse lighting for the mobile edition of College Office.
import falx::scene_common::{View, Object, Material, transform_world_position, transform_world_normal, lightmap_uv_coord};
import falx::pbr_lighting::map_coord;

override USE_ALPHA_MASK: bool = false;
@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(4) var prefilter_map: texture_cube<f32>;
@group(0) @binding(6) var ibl_sampler: sampler;
@group(1) @binding(0) var<storage, read> materials: array<Material>;
@group(1) @binding(1) var base_color_texture: texture_2d<f32>;
@group(1) @binding(5) var emissive_texture: texture_2d<f32>;
@group(1) @binding(7) var base_color_sampler: sampler;
@group(2) @binding(0) var<storage, read> objects: array<Object>;
@group(2) @binding(1) var lightmap: texture_2d<f32>;

struct Varying {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) bake: vec3<f32>,
    @location(2) tint: vec4<f32>,
    @location(3) normal: vec3<f32>,
    @location(4) to_eye: vec3<f32>,
    @location(5) @interpolate(flat) material_id: u32,
    @location(6) secondary: vec2<f32>,
    @location(7) extra: vec4<f32>,
};

@vertex
fn vs(@location(0) position: vec3<f32>, @location(1) normal: vec3<f32>,
      @location(3) uv: vec2<f32>, @location(4) uv1: vec2<f32>,
      @location(5) color: vec4<f32>, @location(6) extra: vec4<f32>,
      @location(7) ids: vec2<u32>) -> Varying {
    let obj = objects[ids.x];
    let world = transform_world_position(obj, position);
    var out: Varying;
    out.position = view.view_projection * world;
    out.normal = transform_world_normal(obj, normal);
    out.to_eye = view.eye.xyz - world.xyz;
    out.uv = uv;
    out.secondary = uv1;
    out.extra = extra;
    out.tint = color;
    out.bake = vec3<f32>(lightmap_uv_coord(obj, uv1), obj.lighting.x);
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

@fragment
fn fs(p: Varying) -> @location(0) vec4<f32> {
    let id = p.material_id;
    let flags = materials[id].texture_flags;
    let tr = materials[id].uv_transform;
    let uv = map_coord(materials[id].map_uv[0], materials[id].map_uv[1], p.uv, p.secondary, p.extra) * tr.xy + tr.zw;
    let tex = textureSample(base_color_texture, base_color_sampler, uv);
    let base = materials[id].base_color * p.tint * select(vec4<f32>(1.), tex, (flags & 1u) != 0u);
    if (USE_ALPHA_MASK && base.a < materials[id].alpha_cutoff) { discard; }
    var emission = materials[id].emissive_factor.rgb;
    if ((flags & 16u) != 0u) {
        let st = map_coord(materials[id].map_uv[8], materials[id].map_uv[9], p.uv, p.secondary, p.extra) * tr.xy + tr.zw;
        let grid = materials[id].layers.yz;
        if (grid.x * grid.y > 1.0) {
            let frame = materials[id].layers.w * view.env_params.w;
            emission *= mix(flame(st, grid, floor(frame)), flame(st, grid, floor(frame) + 1.), fract(frame));
        } else {
            emission *= textureSampleLevel(emissive_texture, base_color_sampler, st, 0.).rgb;
        }
    }
    let baked = textureSampleLevel(lightmap, ibl_sampler, p.bake.xy, 0.).rgb;
    let diffuse = select(view.ibl_ambient.rgb + vec3<f32>(0.16), baked*baked*p.bake.z, p.bake.z > 0.);
    let n = normalize(p.normal);
    let v = normalize(p.to_eye);
    let gloss = textureSampleLevel(prefilter_map, ibl_sampler, reflect(-v,n), materials[id].roughness * view.env_params.x).rgb;
    let metal = materials[id].metallic;
    let fresnel = mix(mix(vec3<f32>(0.04),base.rgb,metal),vec3<f32>(1.0),pow(1.-clamp(abs(dot(n,v)),0.,1.),5.));
    let specular = gloss * fresnel * view.ibl_ambient.w * view.env_params.z;
    var lit = base.rgb * diffuse * (1.0 - 0.7 * metal) + specular + emission;
    if ((flags & 2048u) != 0u) { lit = base.rgb; }
    if ((flags & 64u) != 0u) { lit = emission; }
    return vec4<f32>(lit * view.env_params.y * 1.6, select(1.,base.a,(flags & 96u) != 0u));
}
