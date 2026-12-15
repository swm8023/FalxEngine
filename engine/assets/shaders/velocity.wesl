import package::scene_common::{
    GeometryView, Object, SurfaceCutout,
    transform_world_position, surface_cutout_uv, surface_alpha_below_cutoff,
};

// Match the Lit cutout silhouette. Motion is current minus previous UV,
// independent of the jitter applied to the raster position.
// @group(0): Pass / View
@group(0) @binding(0) var<uniform> geometry: GeometryView;

// @group(1): Material (shared cutout BindGroup layout with shadow_mask)
@group(1) @binding(0) var<uniform> surface: SurfaceCutout;
@group(1) @binding(1) var albedo: texture_2d<f32>;
@group(1) @binding(2) var linear_sampler: sampler;

// @group(2): Object (dynamic-offset ObjectUniformSlab shared across the whole scene)
@group(2) @binding(0) var<uniform> object: Object;

struct Output {
    @invariant @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) now: vec4<f32>,
    @location(2) old: vec4<f32>,
    @location(3) alpha: f32,
};

@vertex
fn vertex_main(
    @location(0) position: vec3<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
) -> Output {
    let p = vec4<f32>(position, 1.0);
    let now = geometry.vp * transform_world_position(object, position);
    let old = geometry.previous_vp * (object.previous_model * p);
    let texcoord = surface_cutout_uv(surface, uv, uv1, extra);
    return Output(now, texcoord, now, old, color.a);
}

fn cutout(input: Output) {
    if ((surface.flags & 256u) != 0u || object.flags.z > 0.5) {
        if (surface_alpha_below_cutoff(surface, albedo, linear_sampler, input.uv, input.alpha)) {
            discard;
        }
    }
}

@fragment
fn coverage(input: Output) {
    cutout(input);
}

@fragment
fn motion(input: Output) -> @location(0) vec4<f32> {
    cutout(input);
    if (object.flags.x < 0.5 || object.flags.y < 0.5 || input.old.w <= 0.00001) {
        return vec4<f32>(0.0);
    }
    let s = vec2<f32>(0.5, -0.5);
    let current = input.now.xy / input.now.w * s - geometry.jitter.xy;
    let previous = input.old.xy / input.old.w * s - geometry.jitter.zw;
    return vec4<f32>(current - previous, min(input.old.w, 65504.0), 1.0);
}
