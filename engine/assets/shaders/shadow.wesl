import package::scene_common::{
    ShadowView, Object, SurfaceCutout,
    transform_world_position, surface_cutout_uv, surface_alpha_below_cutoff,
};

// @group(0): Pass / Shadow Tile
@group(0) @binding(0) var<uniform> shadow: ShadowView;

// @group(1): Material (only used by cutout shadow_mask pass; omitted by opaque shadow_depth)
@group(1) @binding(0) var<uniform> surface: SurfaceCutout;
@group(1) @binding(1) var albedo: texture_2d<f32>;
@group(1) @binding(2) var linear_sampler: sampler;

// @group(2): Object (dynamic-offset ObjectUniformSlab shared across the whole scene)
@group(2) @binding(0) var<uniform> object: Object;

@vertex
fn vertex_main(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {
    return shadow.light_view_projection * transform_world_position(object, position);
}

// Keep opaque casting fragment-free. Only cutouts sample the texture.
struct MaskedVertex {
    @invariant @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world_position: vec3<f32>,
    @location(2) alpha: f32,
};

@vertex
fn vertex_cutout(
    @location(0) position: vec3<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
) -> MaskedVertex {
    let world = transform_world_position(object, position);
    return MaskedVertex(
        shadow.light_view_projection * world,
        surface_cutout_uv(surface, uv, uv1, extra),
        world.xyz,
        color.a,
    );
}

@fragment
fn cutout(input: MaskedVertex) {
    // A reflected camera prefills depth with the same plane test as Lit.
    if (dot(shadow.clip_plane, vec4<f32>(input.world_position, 1.0)) < 0.0004) {
        discard;
    }
    if ((surface.flags & 256u) != 0u) {
        if (surface_alpha_below_cutoff(surface, albedo, linear_sampler, input.uv, input.alpha)) {
            discard;
        }
    }
}
