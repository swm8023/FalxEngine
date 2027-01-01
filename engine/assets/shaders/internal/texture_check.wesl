@shader(domain(system), hidden)
@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var volume: texture_3d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vertex_main(@builtin(vertex_index) index: u32) -> VertexOut {
    let point = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0))[index];
    return VertexOut(vec4f(point, 0.0, 1.0), point * 0.5 + vec2f(0.5));
}

@pass(role(texture_check), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn fragment_main(input: VertexOut) -> @location(0) vec4f {
    if input.uv.x < 0.5 {
        return textureSampleLevel(image, linear_sampler, vec2f(0.5), 0.0);
    }
    return textureSampleLevel(volume, linear_sampler, vec3f(0.5, 0.5, 0.75), 0.0);
}
