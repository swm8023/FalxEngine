@shader(domain(system), hidden)
struct VertexOut {
    @builtin(position) position: vec4f,
    @location(0) color: vec4f,
}

@vertex
fn vertex_main(@location(0) position: vec4f, @location(1) color: vec4f) -> VertexOut {
    var result: VertexOut;
    result.position = position;
    result.color = color;
    return result;
}

@pass(role(primitive), vertex(vertex_main), cull(none), depth_write(true))
@fragment
fn fragment_main(input: VertexOut) -> @location(0) vec4f {
    return input.color;
}
