import package::pbr_lighting::{map_coord, sample_map};
struct ShadowView {
    light_view_projection: mat4x4<f32>,
    clip_plane: vec4<f32>,
};

struct Object {
    model: mat4x4<f32>,
    normal_to_world: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> shadow: ShadowView;
@group(0) @binding(1) var<uniform> object: Object;

@vertex
fn vertex_main(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {
    return shadow.light_view_projection * (object.model * vec4<f32>(position, 1.0));
}

// Keep opaque casting fragment-free. Only cutouts sample the texture.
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
@group(0) @binding(2) var<uniform> surface: Surface;
@group(0) @binding(3) var albedo: texture_2d<f32>;
@group(0) @binding(4) var linear_sampler: sampler;

struct MaskedVertex {
    @invariant @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world_position: vec3<f32>,
    @location(2) alpha:f32,
};

@vertex
fn vertex_cutout(@location(0) position: vec3<f32>, @location(3) uv: vec2<f32>,
    @location(4) uv1: vec2<f32>, @location(5) color:vec4<f32>, @location(6) extra:vec4<f32>) -> MaskedVertex {
    let world = object.model * vec4<f32>(position, 1.0);
    return MaskedVertex(shadow.light_view_projection * world,
        map_coord(surface.base_rows[0],surface.base_rows[1],uv,uv1,extra)
        *surface.uv_transform.xy+surface.uv_transform.zw, world.xyz,color.a);
}

@fragment
fn cutout(input: MaskedVertex) {
    // A reflected camera prefills depth with the same plane test as Lit.
    if (dot(shadow.clip_plane, vec4<f32>(input.world_position,1.)) < 0.0004) { discard; }
    if ((surface.flags & 256u) != 0u) {
        if (sample_map(albedo, linear_sampler, input.uv, surface.base_rows[1].w).a * surface.base_color.a * input.alpha < surface.cutoff) {
            discard;
        }
    }
}
