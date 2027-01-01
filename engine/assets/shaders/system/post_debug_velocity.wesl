// Falx Shader 2.0 Standalone Velocity Debug Visualization Pass.
//
// Executed only when `DebugViewMode::Velocity` is active, removing the `reflection_velocity`
// texture dependency from `deferred_lighting.wesl` in normal rendering.

@shader(domain(system), hidden)
@group(0) @binding(0) var velocity: texture_2d<f32>;

@vertex
fn screen_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}

@pass(role(post_debug_velocity), vertex(screen_main), cull(none), depth_write(false))
@fragment
fn velocity_debug_main(@builtin(position) pixel: vec4<f32>) -> @location(0) vec4<f32> {
    let dims = max(vec2<i32>(textureDimensions(velocity)) - 1, vec2<i32>(0));
    let coord = clamp(vec2<i32>(pixel.xy), vec2<i32>(0), dims);
    let mv = textureLoad(velocity, coord, 0);
    let vis = vec3<f32>(abs(mv.x) * 24.0, abs(mv.y) * 24.0, select(0.0, 0.15, mv.w > 0.5));
    return vec4<f32>(vis, 1.0);
}
