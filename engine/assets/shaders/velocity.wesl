import package::scene_common::{
    GeometryView, Object, Material,
    transform_world_position, material_cutout_uv, material_alpha_below_cutoff_grad, outside_planar_clip,
};

// Match the Lit cutout silhouette. Motion is current minus previous UV,
// independent of the jitter applied to the raster position.
// Opaque entry points omit @group(1). Only planar captures need a plane discard.
// @group(0): Pass / View
@group(0) @binding(0) var<uniform> geometry: GeometryView;

// Disjoint entry points share binding 0. A captured view has no motion history.
struct PlanarDepthView {
    vp: mat4x4<f32>,
    clip_plane: vec4<f32>,
};
@group(0) @binding(0) var<uniform> planar_geometry: PlanarDepthView;

// @group(1): Material (only bound by *_mask passes; omitted by *_opaque passes)
@group(1) @binding(0) var<storage, read> materials: array<Material>;
@group(1) @binding(1) var albedo: texture_2d<f32>;
@group(1) @binding(2) var linear_sampler: sampler;

// @group(2): Object (persistent per-view storage buffer indexed via Vertex Slot 1 draw_ids.x)
@group(2) @binding(0) var<storage, read> objects: array<Object>;

struct PreDepthOpaqueOutput {
    @invariant @builtin(position) pos: vec4<f32>,
};

@vertex
fn vertex_pre_depth_opaque(
    @location(0) position: vec3<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> PreDepthOpaqueOutput {
    let now = geometry.vp * transform_world_position(objects[draw_ids.x], position);
    return PreDepthOpaqueOutput(now);
}

struct VelocityOpaqueOutput {
    @invariant @builtin(position) pos: vec4<f32>,
    @location(0) now: vec4<f32>,
    @location(1) old: vec4<f32>,
    @location(2) @interpolate(flat) object_index: u32,
};

@vertex
fn vertex_velocity_opaque(
    @location(0) position: vec3<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> VelocityOpaqueOutput {
    let p = vec4<f32>(position, 1.0);
    let obj = objects[draw_ids.x];
    let now = geometry.vp * transform_world_position(obj, position);
    let old = geometry.previous_vp * (obj.previous_model * p);
    return VelocityOpaqueOutput(now, now, old, draw_ids.x);
}

@fragment
fn motion_opaque(input: VelocityOpaqueOutput) -> @location(0) vec4<f32> {
    let flags = objects[input.object_index].flags;
    if (flags.x < 0.5 || flags.y < 0.5 || input.old.w <= 0.00001) {
        return vec4<f32>(0.0);
    }
    let s = vec2<f32>(0.5, -0.5);
    let current = input.now.xy / input.now.w * s - geometry.jitter.xy;
    let previous = input.old.xy / input.old.w * s - geometry.jitter.zw;
    return vec4<f32>(current - previous, min(input.old.w, 65504.0), 1.0);
}

struct MaskOutput {
    @invariant @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) now: vec4<f32>,
    @location(2) old: vec4<f32>,
    @location(3) alpha: f32,
    @location(4) @interpolate(flat) draw_ids: vec2<u32>,
};

@vertex
fn vertex_mask(
    @location(0) position: vec3<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> MaskOutput {
    let p = vec4<f32>(position, 1.0);
    let obj = objects[draw_ids.x];
    let now = geometry.vp * transform_world_position(obj, position);
    let old = geometry.previous_vp * (obj.previous_model * p);
    let m = draw_ids.y;
    let texcoord = material_cutout_uv(
        materials[m].map_uv[0],
        materials[m].map_uv[1],
        materials[m].uv_transform,
        uv,
        uv1,
        extra,
    );
    return MaskOutput(now, texcoord, now, old, color.a, draw_ids);
}

fn cutout_mask(m: u32, uv: vec2<f32>, alpha: f32, duv_dx: vec2<f32>, duv_dy: vec2<f32>) {
    if (material_alpha_below_cutoff_grad(
        materials[m].base_color.a, materials[m].alpha_cutoff, materials[m].map_uv[1].w,
        albedo, linear_sampler, uv, duv_dx, duv_dy, alpha,
    )) {
        discard;
    }
}

@fragment
fn coverage_mask(input: MaskOutput) {
    let duv_dx = dpdx(input.uv);
    let duv_dy = dpdy(input.uv);
    cutout_mask(input.draw_ids.y, input.uv, input.alpha, duv_dx, duv_dy);
}

@fragment
fn motion_mask(input: MaskOutput) -> @location(0) vec4<f32> {
    let duv_dx = dpdx(input.uv);
    let duv_dy = dpdy(input.uv);
    cutout_mask(input.draw_ids.y, input.uv, input.alpha, duv_dx, duv_dy);
    let flags = objects[input.draw_ids.x].flags;
    if (flags.x < 0.5 || flags.y < 0.5 || input.old.w <= 0.00001) {
        return vec4<f32>(0.0);
    }
    let s = vec2<f32>(0.5, -0.5);
    let current = input.now.xy / input.now.w * s - geometry.jitter.xy;
    let previous = input.old.xy / input.old.w * s - geometry.jitter.zw;
    return vec4<f32>(current - previous, min(input.old.w, 65504.0), 1.0);
}

struct PlanarOpaqueOutput {
    @invariant @builtin(position) pos: vec4<f32>,
    @location(0) world: vec3<f32>,
};

@vertex
fn vertex_planar_opaque(
    @location(0) position: vec3<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> PlanarOpaqueOutput {
    let world = transform_world_position(objects[draw_ids.x], position);
    return PlanarOpaqueOutput(planar_geometry.vp * world, world.xyz);
}

@fragment
fn coverage_planar_opaque(input: PlanarOpaqueOutput) {
    if (outside_planar_clip(planar_geometry.clip_plane, input.world)) {
        discard;
    }
}

struct PlanarMaskOutput {
    @invariant @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) world: vec3<f32>,
    @location(2) alpha: f32,
    @location(3) @interpolate(flat) material_index: u32,
};

@vertex
fn vertex_planar_mask(
    @location(0) position: vec3<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> PlanarMaskOutput {
    let world = transform_world_position(objects[draw_ids.x], position);
    let m = draw_ids.y;
    let texcoord = material_cutout_uv(
        materials[m].map_uv[0], materials[m].map_uv[1], materials[m].uv_transform,
        uv, uv1, extra,
    );
    return PlanarMaskOutput(planar_geometry.vp * world, texcoord, world.xyz, color.a, m);
}

@fragment
fn coverage_planar_mask(input: PlanarMaskOutput) {
    let duv_dx = dpdx(input.uv);
    let duv_dy = dpdy(input.uv);
    if (outside_planar_clip(planar_geometry.clip_plane, input.world)) {
        discard;
    }
    cutout_mask(input.material_index, input.uv, input.alpha, duv_dx, duv_dy);
}
