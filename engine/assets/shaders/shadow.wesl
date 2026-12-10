struct ShadowView {
    light_view_projection: mat4x4<f32>,
};

struct Object {
    model: mat4x4<f32>,
    normal_to_world: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> shadow: ShadowView;
@group(0) @binding(1) var<uniform> object: Object;

@vertex
fn vertex_main(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {
    return shadow.light_view_projection * (object.model * vec4<f32>(position, 1.0));
}
