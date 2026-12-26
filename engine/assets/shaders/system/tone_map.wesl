import falx::shading::aces_filmic;

@shader(domain(post_process), hidden)
@keyword
override OUTPUT_SRGB: bool = false;

@group(0) @binding(0) var scene_color: texture_2d<f32>;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((vertex << 1u) & 2u), f32(vertex & 2u));
    return vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
}

fn linear_to_srgb(linear: vec3<f32>) -> vec3<f32> {
    return select(
        linear * 12.92,
        1.055 * pow(linear, vec3<f32>(1.0 / 2.4)) - 0.055,
        linear > vec3<f32>(0.0031308),
    );
}

@pass(role(tone_map), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn fragment_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let color = max(textureLoad(scene_color, vec2<i32>(position.xy), 0).rgb, vec3<f32>(0.0));
    var display = aces_filmic(color);
    if (OUTPUT_SRGB) {
        display = linear_to_srgb(display);
    }
    return vec4<f32>(display, 1.0);
}
