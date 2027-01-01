// Falx Shader 2.0 Programmable Post-Process `@group(0)` input bindings & on-demand sampling helpers.
//
// Imported strictly by `domain(post_process)` (`eval_post`) shaders and synthesized `custom_post`
// wrappers so WESL dead-code stripping eliminates unused `depth_tex`, `velocity_tex`, `gb_a`,
// `view`, and `user_globals` per compiled variant.

public import super::scene_common::{
    view, user_globals,
    sampler_linear_repeat, sampler_linear_clamp, sampler_nearest_clamp, sampler_aniso_repeat,
};
import super::post_common::{PostDispatch, depth_at, pixel_coord, view_depth, unproject};

@group(0) @binding(1) public var<uniform> post_dispatch: PostDispatch;
@group(0) @binding(2) public var scene_color: texture_2d<f32>;
@group(0) @binding(3) public var depth_tex: texture_depth_2d;
@group(0) @binding(4) public var velocity_tex: texture_2d<f32>;
@group(0) @binding(5) public var gb_a: texture_2d<f32>;

public fn post_sample_scene(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(scene_color, sampler_linear_clamp, uv, 0.0);
}

public fn post_sample_depth(uv: vec2<f32>) -> f32 {
    return depth_at(
        depth_tex,
        pixel_coord(uv, post_dispatch.size_inv_size.xy),
        post_dispatch.size_inv_size.xy,
    );
}

public fn post_sample_linear_depth(uv: vec2<f32>) -> f32 {
    let d = post_sample_depth(uv);
    return view_depth(d, post_dispatch.inv_vp, post_dispatch.near_far_time_weight.xy);
}

public fn post_sample_world_pos(uv: vec2<f32>) -> vec3<f32> {
    let d = post_sample_depth(uv);
    return unproject(uv, d, post_dispatch.inv_vp);
}

public fn post_sample_velocity(uv: vec2<f32>) -> vec2<f32> {
    return textureSampleLevel(velocity_tex, sampler_nearest_clamp, uv, 0.0).xy;
}

public fn post_sample_gbuffer_a(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(gb_a, sampler_nearest_clamp, uv, 0.0);
}
