import falx::shading::aces_filmic;
import falx::post_common::{Screen, fullscreen_vertex, linear_to_srgb};

@shader(domain(post_process), hidden)
@keyword
override OUTPUT_SRGB: bool = false;

@group(0) @binding(0) var scene_color: texture_2d<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> Screen {
    return fullscreen_vertex(vertex);
}

@pass(role(tone_map), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn fragment_main(input: Screen) -> @location(0) vec4<f32> {
    let color = max(textureLoad(scene_color, vec2<i32>(input.position.xy), 0).rgb, vec3<f32>(0.0));
    var display = aces_filmic(color);
    if (OUTPUT_SRGB) {
        display = linear_to_srgb(display);
    }
    return vec4<f32>(display, 1.0);
}
