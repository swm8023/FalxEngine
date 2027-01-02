// Default Opaque Rigid + Dual-Buffer Skinned Geometry Prepass (Shader 2.0).
//
// ONLY used for opaque draws whose compiled variant proves `!has_wpo && !has_alpha_clip && !has_pdo && !is_transparent`.
// Skinned meshes without WPO use `velocity_skinned_opaque`, binding the previous frame's deformed
// vertex buffer (`SkinCache` ping-pong slot) at `@location(8)` for accurate per-vertex TAA velocity.
// Materials with active WPO, AlphaClip, or PDO run their own auto-synthesized `pre_depth`/`velocity`/`planar` passes.

import falx::scene_common::{
    GeometryView, PlanarDepthView, Object, transform_world_position,
    transform_prev_world_position, object_has_prev_transform, outside_planar_clip,
};

@shader(domain(system), hidden)
@group(0) @binding(0) var<uniform> geometry: GeometryView;
@group(0) @binding(0) var<uniform> planar_geometry: PlanarDepthView;
@group(2) @binding(0) var<storage, read> objects: array<Object>;

struct PreDepthOpaqueOutput {
    @invariant @builtin(position) pos: vec4<f32>,
};

@pass(role(pre_depth_opaque), cull(back), depth_write(true))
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
    // Only velocity draws may carry a reset in bit 31. Strip it before
    // addressing the page-local object, and pass invalid clip.w on a cut.
    let slot = draw_ids.x & 0x7fffffffu;
    let obj = objects[slot];
    let now = geometry.vp * transform_world_position(obj, position);
    let old = geometry.previous_vp * transform_prev_world_position(obj, position);
    return VelocityOpaqueOutput(now, now, select(old, vec4<f32>(0.0), slot != draw_ids.x), slot);
}

// Dual-buffer Skinned Velocity: Slot 0 = curr deformed buffer, Slot 2 (@location(8)) = prev deformed buffer.
@vertex
fn vertex_velocity_skinned_opaque(
    @location(0) position: vec3<f32>,
    @location(7) draw_ids: vec2<u32>,
    @location(8) prev_position: vec3<f32>,
) -> VelocityOpaqueOutput {
    let obj = objects[draw_ids.x];
    let now = geometry.vp * transform_world_position(obj, position);
    let old = geometry.previous_vp * transform_prev_world_position(obj, prev_position);
    return VelocityOpaqueOutput(now, now, old, draw_ids.x);
}

@pass(role(velocity_opaque), vertex(vertex_velocity_opaque), cull(back), depth_write(true))
@pass(role(velocity_skinned_opaque), vertex(vertex_velocity_skinned_opaque), cull(back), depth_write(true))
@fragment
fn motion_opaque(input: VelocityOpaqueOutput) -> @location(0) vec4<f32> {
    if (!object_has_prev_transform(objects[input.object_index]) || input.old.w <= 0.00001) {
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

@pass(role(pre_depth_planar_opaque), vertex(vertex_planar_opaque), cull(back), depth_write(true))
@fragment
fn coverage_planar_opaque(input: PlanarOpaqueOutput) {
    if (outside_planar_clip(planar_geometry.clip_plane, input.world)) {
        discard;
    }
}
