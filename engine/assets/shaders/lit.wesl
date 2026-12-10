import package::pbr_lighting::{direct_lighting, unit_vector};

override USE_BASE_COLOR_TEXTURE: bool = false;

struct View {
    view_projection: mat4x4<f32>,
    eye: vec4<f32>,
    light_direction: vec4<f32>,
    light_color: vec4<f32>,
};

struct Object {
    model: mat4x4<f32>,
    normal_to_world: mat4x4<f32>,
};

struct Material {
    base_color: vec4<f32>,
    metallic: f32,
    roughness: f32,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) world_position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> object: Object;
@group(0) @binding(2) var<uniform> material: Material;
@group(0) @binding(3) var base_color_texture: texture_2d<f32>;
@group(0) @binding(4) var base_color_sampler: sampler;

@vertex
fn vertex_main(
    @location(0) position: vec3<f32>, @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
) -> VertexOutput {
    let world = object.model * vec4<f32>(position, 1.0);
    var output: VertexOutput;
    output.clip_position = view.view_projection * world;
    output.world_position = world.xyz;
    output.normal = (object.normal_to_world * vec4<f32>(normal, 0.0)).xyz;
    output.uv = uv;
    return output;
}

@fragment
fn fragment_main(input: VertexOutput) -> @location(0) vec4<f32> {
    var base = material.base_color.rgb;
    if (USE_BASE_COLOR_TEXTURE) {
        base *= textureSample(base_color_texture, base_color_sampler, input.uv).rgb;
    }
    let direct = direct_lighting(
        base, material.metallic, material.roughness,
        unit_vector(input.normal), unit_vector(view.eye.xyz - input.world_position),
        view.light_direction.xyz, view.light_color.rgb,
    );
    let fill = base * (1.0 - material.metallic) * 0.04;
    return vec4<f32>(direct + fill, 1.0);

}
