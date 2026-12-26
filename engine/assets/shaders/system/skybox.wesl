@shader(domain(skybox), hidden)
struct SkyView {
    inv_view_projection: mat4x4<f32>,
    eye: vec4<f32>,
    // x = skybox_intensity, y = exposure, z = has_ibl (0/1), w = local interior probe
    params: vec4<f32>,
    ambient_color: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@group(0) @binding(0) var<uniform> sky: SkyView;
@group(0) @binding(1) var skybox_map: texture_cube<f32>;
@group(0) @binding(2) var skybox_sampler: sampler;

@vertex
fn vertex_main(@builtin(vertex_index) vertex: u32) -> VertexOutput {
    let uv = vec2<f32>(f32((vertex << 1u) & 2u), f32(vertex & 2u));
    let ndc = uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
    var out: VertexOutput;
    out.clip_position = vec4<f32>(ndc, 1.0, 1.0);
    out.ndc = ndc;
    return out;
}

@pass(role(skybox), vertex(vertex_main), cull(none), depth_write(false))
@fragment
fn fragment_main(input: VertexOutput) -> @location(0) vec4<f32> {
    let world_far = sky.inv_view_projection * vec4<f32>(input.ndc, 1.0, 1.0);
    let dir = normalize(select(world_far.xyz / max(abs(world_far.w), 0.0001) - sky.eye.xyz,
                               sky.inv_view_projection[2].xyz, sky.inv_view_projection[2].w == 0.0));
    let sampled = textureSample(skybox_map, skybox_sampler, dir).rgb * sky.params.x;
    let horizon = clamp(dir.y * 0.5 + 0.5, 0.0, 1.0);
    let fallback = mix(sky.ambient_color.rgb * 0.5, sky.ambient_color.rgb * 2.0, horizon);
    // A finite, local reflection capture is never an infinite sky.
    let background = select(fallback, sampled, sky.params.z > 0.5);
    let daylight = sky.ambient_color.rgb * sky.params.x * mix(1.6, 0.85, horizon);
    let hdr = select(background, daylight, sky.params.w > 0.5);
    return vec4<f32>(hdr * sky.params.y, 1.0);
}
