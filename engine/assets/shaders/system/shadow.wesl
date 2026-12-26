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
