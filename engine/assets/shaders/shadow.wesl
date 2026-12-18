import package::scene_common::{
    ShadowView, Object, Material,
    transform_world_position, material_cutout_uv, material_alpha_below_cutoff_grad,
};

// @group(0): Pass / Shadow Tile
@group(0) @binding(0) var<uniform> shadow: ShadowView;

// @group(1): Material (only used by cutout shadow_mask pass; omitted by opaque shadow_depth)
@group(1) @binding(0) var<storage, read> materials: array<Material>;
@group(1) @binding(1) var albedo: texture_2d<f32>;
@group(1) @binding(2) var linear_sampler: sampler;

// @group(2): Object (persistent per-view storage buffer indexed via Vertex Slot 1 draw_ids.x)
@group(2) @binding(0) var<storage, read> objects: array<Object>;

@vertex
fn vertex_main(
    @location(0) position: vec3<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> @builtin(position) vec4<f32> {
    return shadow.light_view_projection * transform_world_position(objects[draw_ids.x], position);
}

// Keep opaque casting fragment-free. Only cutouts sample the texture.
struct MaskedVertex {
    @invariant @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world_position: vec3<f32>,
    @location(2) alpha: f32,
    @location(3) @interpolate(flat) material_index: u32,
};

@vertex
fn vertex_cutout(
    @location(0) position: vec3<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> MaskedVertex {
    let world = transform_world_position(objects[draw_ids.x], position);
    let m = draw_ids.y;
    return MaskedVertex(
        shadow.light_view_projection * world,
        material_cutout_uv(
            materials[m].map_uv[0],
            materials[m].map_uv[1],
            materials[m].uv_transform,
            uv,
            uv1,
            extra,
        ),
        world.xyz,
        color.a,
        m,
    );
}

@fragment
fn cutout(input: MaskedVertex) {
    let duv_dx = dpdx(input.uv);
    let duv_dy = dpdy(input.uv);
    // A reflected camera prefills depth with the same plane test as Lit.
    if (dot(shadow.clip_plane, vec4<f32>(input.world_position, 1.0)) < 0.0004) {
        discard;
    }
    let m = input.material_index;
    if ((materials[m].texture_flags & 256u) != 0u) {
        if (material_alpha_below_cutoff_grad(
            materials[m].base_color.a,
            materials[m].alpha_cutoff,
            materials[m].map_uv[1].w,
            albedo,
            linear_sampler,
            input.uv,
            duv_dx,
            duv_dy,
            input.alpha,
        )) {
            discard;
        }
    }
}
