// Default Opaque Rigid Shadow Depth Pass (Shader 2.0).
//
// ONLY used for draws whose compiled variant proves `!has_wpo && !has_alpha_clip && !has_pdo && !is_transparent`.
// Any material with active WPO, AlphaClip, or PDO automatically runs its own synthesized `shadow` pass!

import falx::scene_common::{ShadowView, Object, transform_world_position};

@shader(domain(system), hidden)
@group(0) @binding(0) var<uniform> shadow: ShadowView;
@group(2) @binding(0) var<storage, read> objects: array<Object>;

@pass(role(shadow_depth), name(shadow), cull(back), depth_write(true))
@vertex
fn vertex_main(
    @location(0) position: vec3<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> @builtin(position) vec4<f32> {
    return shadow.light_view_projection * transform_world_position(objects[draw_ids.x], position);
}

// Load the existing atlas, then reset only the dirty viewport to far depth.
// The scissor also protects the texels on the shared edge of adjacent pages.
@pass(role(shadow_clear), name(shadow_clear), cull(none), depth_write(true))
@vertex
fn clear_shadow_page(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 1.0, 1.0);
}
