import package::pbr_lighting::{map_coord, sample_map};
// Match the Lit cutout silhouette. Motion is current minus previous UV,
// independent of the jitter applied to the raster position.
struct Geometry {
    vp: mat4x4<f32>,
    previous_vp: mat4x4<f32>,
    jitter: vec4<f32>,
};
struct Instance {
    model: mat4x4<f32>,
    normal_to_world: mat4x4<f32>,
    lightmap_uv: vec4<f32>,
    lighting: vec4<f32>,
    previous_model: mat4x4<f32>,
    // valid transform, valid standard vertex path, unused, unused
    flags: vec4<f32>,
};
struct Surface {
    base_color: vec4<f32>,
    emissive: vec4<f32>,
    pbr: vec4<f32>,
    cutoff: f32,
    flags: u32,
    pad: vec2<f32>,
    uv_transform: vec4<f32>,
    layers: array<vec4<f32>,4>,
    pbr_data: array<vec4<f32>,6>,
    base_rows: array<vec4<f32>,2>,
};
@group(0) @binding(0) var<uniform> geometry: Geometry;
@group(0) @binding(1) var<uniform> instance: Instance;
@group(0) @binding(2) var<uniform> surface: Surface;
@group(0) @binding(3) var albedo: texture_2d<f32>;
@group(0) @binding(4) var linear_sampler: sampler;
@group(0) @binding(5) var<uniform> mask: vec4<f32>;

struct Output {
    @invariant @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) now: vec4<f32>,
    @location(2) old: vec4<f32>,
    @location(3) alpha: f32,
};
@vertex
fn vertex_main(@location(0) position: vec3<f32>, @location(3) uv: vec2<f32>,
    @location(4) uv1: vec2<f32>, @location(5) color:vec4<f32>, @location(6) extra:vec4<f32>) -> Output {
    let p = vec4<f32>(position, 1.0);
    let now = geometry.vp * (instance.model * p);
    let old = geometry.previous_vp * (instance.previous_model * p);
    let texcoord = map_coord(surface.base_rows[0],surface.base_rows[1],uv,uv1,extra)
        *surface.uv_transform.xy+surface.uv_transform.zw;
    return Output(now, texcoord, now, old, color.a);
}
fn cutout(input: Output) {
    if (mask.x > 0.5) {
        let alpha = sample_map(albedo, linear_sampler, input.uv, surface.base_rows[1].w).a * surface.base_color.a * input.alpha;
        if (alpha < surface.cutoff) { discard; }
    }
}
@fragment
fn coverage(input: Output) {
    cutout(input);
}
@fragment
fn motion(input: Output) -> @location(0) vec4<f32> {
    cutout(input);
    if (instance.flags.x < 0.5 || mask.y < 0.5 || input.old.w <= 0.00001) {
        return vec4<f32>(0.0);
    }
    let s = vec2<f32>(0.5, -0.5);
    let current = input.now.xy / input.now.w * s - geometry.jitter.xy;
    let previous = input.old.xy / input.old.w * s - geometry.jitter.zw;
    return vec4<f32>(current - previous, min(input.old.w, 65504.0), 1.0);
}
