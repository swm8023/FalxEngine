import falx::post_common::{Screen, fullscreen_vertex};

@shader(domain(post_process), hidden)
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var depth_tex: texture_depth_2d;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

// Keep an opaque HDR snapshot only when there is a transmitting surface.
// Store 1 - depth to retain precision at distance in the half float alpha.
@pass(role(opaque_snapshot), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn opaque_snapshot(input: Screen) -> @location(0) vec4<f32> {
    let p = vec2<i32>(input.position.xy);
    return vec4<f32>(textureLoad(src, p, 0).rgb, 1.0 - textureLoad(depth_tex, p, 0));
}
