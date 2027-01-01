//! Standard 7-Pass + `@extra_pass` virtual WESL wrapper synthesis for Surface 2.0 shaders.
//!
//! Each generated pass imports the cleaned user `.wesl` module and ONLY invokes the hooks
//! relevant to that pass so WESL stripping + Naga DCE naturally eliminate irrelevant keywords,
//! textures, and lighting logic from Shadow / PreDepth / Velocity / VelocitySkinned / Planar passes.

use crate::frontend::ParsedSurfaceShader;
use falx_runtime::fileloader::{
    material_v2::MaterialRenderState,
    shader_v2::ShadingModelId,
};

#[derive(Clone, Debug)]
pub struct SynthesizedPass {
    pub pass_name: String,
    pub role: String,
    pub vertex_entry: String,
    pub fragment_entry: Option<String>,
    pub wrapper_wesl: String,
    pub default_render_state: MaterialRenderState,
}

/// Synthesizes all applicable passes (`forward`, `gbuffer`, `shadow`, `pre_depth`, `velocity`,
/// `velocity_skinned`, `planar`, plus any `@extra_pass`) for a parsed 2.0 Surface Shader.
///
/// The `user_module_path` is the WESL import path of the cleaned user `.wesl` module
/// (e.g. `package::__falx_user_surface`).
pub fn synthesize_surface_passes(
    parsed: &ParsedSurfaceShader,
    user_module_path: &str,
) -> Vec<SynthesizedPass> {
    let mut passes = Vec::new();
    let is_transparent = parsed.default_render_state.blend.is_transparent();
    let has_wpo = parsed.hooks.eval_vertex;
    let has_alpha_clip = parsed.hooks.eval_alpha_clip;
    let is_custom_forward = parsed.shading_model == ShadingModelId::CustomForward;
    let is_unlit = parsed.shading_model == ShadingModelId::Unlit;

    let forward_role = if is_transparent {
        "forward_transparent"
    } else {
        "forward_opaque"
    };

    // Common vertex transform expression invoking user's optional `eval_vertex(vin, mat)`.
    let vertex_mat_load = if has_wpo {
        format!("    let mat = {user_module_path}::falx_load_material(draw_ids.y);\n")
    } else {
        String::new()
    };
    let vertex_hook_call = if has_wpo {
        format!(
            "    let vout = {user_module_path}::eval_vertex(vin, mat);\n\
             let world_pos = base_world + vout.world_offset;\n\
             let final_n = select(world_n, normalize(vout.normal_override), vout.use_normal_override != 0u);\n"
        )
    } else {
        "    let world_pos = base_world;\n    let final_n = world_n;\n".to_owned()
    };

    let prev_vertex_hook_call = if has_wpo {
        format!(
            "    var prev_vin = vin;\n\
             prev_vin.time = user_globals.time.y;\n\
             prev_vin.prev_time = user_globals.time.y;\n\
             let prev_vout = {user_module_path}::eval_vertex(prev_vin, mat);\n\
             let prev_world_pos = transform_prev_world_position(obj, position).xyz + prev_vout.world_offset;\n"
        )
    } else {
        "    let prev_world_pos = transform_prev_world_position(obj, position).xyz;\n".to_owned()
    };

    let prev_skinned_vertex_hook_call = if has_wpo {
        format!(
            "    let prev_base_world = transform_prev_world_position(obj, prev_position).xyz;\n\
             var prev_vin = vin;\n\
             prev_vin.local_pos = prev_position;\n\
             prev_vin.world_pos = prev_base_world;\n\
             prev_vin.time = user_globals.time.y;\n\
             prev_vin.prev_time = user_globals.time.y;\n\
             let prev_vout = {user_module_path}::eval_vertex(prev_vin, mat);\n\
             let prev_world_pos = prev_base_world + prev_vout.world_offset;\n"
        )
    } else {
        "    let prev_world_pos = transform_prev_world_position(obj, prev_position).xyz;\n"
            .to_owned()
    };

    let cutout_discard = if has_alpha_clip {
        format!(
            "let alpha_val = {user_module_path}::eval_alpha_clip(fin, mat);\n\
             if (alpha_val < 0.5) {{\n\
                 discard;\n\
             }}"
        )
    } else {
        format!(
            "let surface = {user_module_path}::eval_surface(fin, mat);\n\
             if (surface.alpha < surface.alpha_cutoff) {{\n\
                 discard;\n\
             }}"
        )
    };

    let sm_u32 = parsed.shading_model as u32;

    // 1. FORWARD PASS
    let (forward_passes_import, forward_lighting_body) = if is_custom_forward {
        (
            "view, objects, make_lighting_context",
            format!(
                "    let ctx = falx::passes::make_lighting_context(fin);\n\
                 return {user_module_path}::eval_custom_lighting(fin, surface, ctx);"
            ),
        )
    } else if is_unlit {
        (
            "view, objects, evaluate_unlit_surface",
            "    return falx::passes::evaluate_unlit_surface(fin, surface);".to_owned(),
        )
    } else {
        (
            "view, objects, evaluate_forward_surface",
            format!(
                "    return falx::passes::evaluate_forward_surface(fin, surface, {sm_u32}u, obj);"
            ),
        )
    };

    let forward_wesl = format!(
        r#"import falx::scene_common::{{View, Object, UserGlobals, user_globals, sampler_linear_repeat, sampler_linear_clamp, sampler_nearest_clamp, sampler_aniso_repeat, transform_world_position, transform_world_normal, transform_world_tangent, outside_planar_clip}};
import falx::surface::{{VertexIn, FragmentIn, SurfaceData, make_vertex_in, make_fragment_in}};
import falx::passes::{{{forward_passes_import}}};
import {user_module_path};

override USE_ALPHA_MASK: bool = false;
override USE_PLANAR_CLIP: bool = false;

struct FalxForwardVarying {{
    @invariant @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) world_tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) @interpolate(flat) draw_ids: vec2<u32>,
}};

@vertex
fn falx_forward_vs(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> FalxForwardVarying {{
    let obj = objects[draw_ids.x];
{vertex_mat_load}    let base_world = transform_world_position(obj, position).xyz;
    let world_n = normalize(transform_world_normal(obj, normal));
    let world_t = transform_world_tangent(obj, tangent);
    let vin = make_vertex_in(position, base_world, world_n, world_t, uv0, uv1, color, extra, draw_ids.x, draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
{vertex_hook_call}    let clip = view.view_projection * vec4<f32>(world_pos, 1.0);
    return FalxForwardVarying(clip, world_pos, final_n, world_t, uv0, uv1, color, draw_ids);
}}

@fragment
fn falx_forward_fs(v: FalxForwardVarying, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {{
    if (USE_PLANAR_CLIP) {{
        if (outside_planar_clip(view.planar_plane, v.world_pos)) {{
            discard;
        }}
    }}
    let obj = objects[v.draw_ids.x];
    let mat = {user_module_path}::falx_load_material(v.draw_ids.y);
    let fin = make_fragment_in(v.world_pos, v.world_normal, v.world_tangent, v.uv0, v.uv1, v.color, v.clip_pos, front_facing, view.eye.xyz, v.draw_ids.x, v.draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
    let surface = {user_module_path}::eval_surface(fin, mat);
    if (USE_ALPHA_MASK) {{
        if (surface.alpha < surface.alpha_cutoff) {{
            discard;
        }}
    }}
{forward_lighting_body}
}}
"#
    );

    passes.push(SynthesizedPass {
        pass_name: "forward".into(),
        role: forward_role.into(),
        vertex_entry: "falx_forward_vs".into(),
        fragment_entry: Some("falx_forward_fs".into()),
        wrapper_wesl: forward_wesl,
        default_render_state: parsed.default_render_state,
    });

    // 2. DEFERRED GBUFFER PASS (when ShadingModel supports Deferred & not transparent)
    if parsed.shading_model.supports_deferred() && !is_transparent {
        let mut gbuffer_state = parsed.default_render_state;
        gbuffer_state.depth_write = false;
        let gbuffer_wesl = format!(
            r#"import falx::scene_common::{{View, Object, UserGlobals, user_globals, sampler_linear_clamp, transform_world_position, transform_world_normal, transform_world_tangent}};
import falx::surface::{{VertexIn, FragmentIn, SurfaceData, make_vertex_in, make_fragment_in}};
import falx::gbuffer::{{GBufferOutputs}};
import falx::passes::{{view, objects, pack_surface_gbuffer}};
import {user_module_path};

override USE_ALPHA_MASK: bool = false;

struct FalxGBufferVarying {{
    @invariant @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) world_tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) @interpolate(flat) draw_ids: vec2<u32>,
}};

@vertex
fn falx_gbuffer_vs(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> FalxGBufferVarying {{
    let obj = objects[draw_ids.x];
{vertex_mat_load}    let base_world = transform_world_position(obj, position).xyz;
    let world_n = normalize(transform_world_normal(obj, normal));
    let world_t = transform_world_tangent(obj, tangent);
    let vin = make_vertex_in(position, base_world, world_n, world_t, uv0, uv1, color, extra, draw_ids.x, draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
{vertex_hook_call}    let clip = view.view_projection * vec4<f32>(world_pos, 1.0);
    return FalxGBufferVarying(clip, world_pos, final_n, world_t, uv0, uv1, color, draw_ids);
}}

@fragment
fn falx_gbuffer_fs(v: FalxGBufferVarying, @builtin(front_facing) front_facing: bool) -> GBufferOutputs {{
    let obj = objects[v.draw_ids.x];
    let mat = {user_module_path}::falx_load_material(v.draw_ids.y);
    let fin = make_fragment_in(v.world_pos, v.world_normal, v.world_tangent, v.uv0, v.uv1, v.color, v.clip_pos, front_facing, view.eye.xyz, v.draw_ids.x, v.draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
    let surface = {user_module_path}::eval_surface(fin, mat);
    if (USE_ALPHA_MASK) {{
        if (surface.alpha < surface.alpha_cutoff) {{
            discard;
        }}
    }}
    return pack_surface_gbuffer(fin, surface, {sm_u32}u, obj);
}}
"#
        );
        passes.push(SynthesizedPass {
            pass_name: "gbuffer".into(),
            role: "deferred".into(),
            vertex_entry: "falx_gbuffer_vs".into(),
            fragment_entry: Some("falx_gbuffer_fs".into()),
            wrapper_wesl: gbuffer_wesl,
            default_render_state: gbuffer_state,
        });
    }

    // 3. SHADOW PASS (auto-derived; only invokes eval_vertex and conditional cutout)
    if !is_transparent {
        let shadow_wesl = format!(
            r#"import falx::scene_common::{{ShadowView, Object, UserGlobals, user_globals, transform_world_position, transform_world_normal, transform_world_tangent}};
import falx::surface::{{VertexIn, FragmentIn, make_vertex_in, make_fragment_in}};
import {user_module_path};

override USE_ALPHA_MASK: bool = false;

@group(0) @binding(0) var<uniform> shadow: ShadowView;

@group(2) @binding(0) var<storage, read> objects: array<Object>;

struct FalxShadowVarying {{
    @invariant @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) world_tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) @interpolate(flat) draw_ids: vec2<u32>,
}};

@vertex
fn falx_shadow_vs(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> FalxShadowVarying {{
    let obj = objects[draw_ids.x];
{vertex_mat_load}    let base_world = transform_world_position(obj, position).xyz;
    let world_n = normalize(transform_world_normal(obj, normal));
    let world_t = transform_world_tangent(obj, tangent);
    let vin = make_vertex_in(position, base_world, world_n, world_t, uv0, uv1, color, extra, draw_ids.x, draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
{vertex_hook_call}    let clip = shadow.light_view_projection * vec4<f32>(world_pos, 1.0);
    return FalxShadowVarying(clip, world_pos, final_n, world_t, uv0, uv1, color, draw_ids);
}}

@fragment
fn falx_shadow_fs(v: FalxShadowVarying, @builtin(front_facing) front_facing: bool) {{
    if (USE_ALPHA_MASK) {{
        let obj = objects[v.draw_ids.x];
        let mat = {user_module_path}::falx_load_material(v.draw_ids.y);
        let fin = make_fragment_in(v.world_pos, v.world_normal, v.world_tangent, v.uv0, v.uv1, v.color, v.clip_pos, front_facing, vec3<f32>(0.0), v.draw_ids.x, v.draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
        {cutout_discard}
    }}
}}
"#
        );
        passes.push(SynthesizedPass {
            pass_name: "shadow".into(),
            role: "shadow_depth".into(),
            vertex_entry: "falx_shadow_vs".into(),
            fragment_entry: Some("falx_shadow_fs".into()),
            wrapper_wesl: shadow_wesl,
            default_render_state: parsed.default_render_state,
        });

        // 4. PRE-DEPTH PASS
        let pre_depth_wesl = format!(
            r#"import falx::scene_common::{{GeometryView, Object, UserGlobals, user_globals, transform_world_position, transform_world_normal, transform_world_tangent}};
import falx::surface::{{VertexIn, FragmentIn, make_vertex_in, make_fragment_in}};
import {user_module_path};

override USE_ALPHA_MASK: bool = false;

@group(0) @binding(0) var<uniform> geometry: GeometryView;

@group(2) @binding(0) var<storage, read> objects: array<Object>;

struct FalxDepthVarying {{
    @invariant @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) world_tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) @interpolate(flat) draw_ids: vec2<u32>,
}};

@vertex
fn falx_pre_depth_vs(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> FalxDepthVarying {{
    let obj = objects[draw_ids.x];
{vertex_mat_load}    let base_world = transform_world_position(obj, position).xyz;
    let world_n = normalize(transform_world_normal(obj, normal));
    let world_t = transform_world_tangent(obj, tangent);
    let vin = make_vertex_in(position, base_world, world_n, world_t, uv0, uv1, color, extra, draw_ids.x, draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
{vertex_hook_call}    let clip = geometry.vp * vec4<f32>(world_pos, 1.0);
    return FalxDepthVarying(clip, world_pos, final_n, world_t, uv0, uv1, color, draw_ids);
}}

@fragment
fn falx_pre_depth_fs(v: FalxDepthVarying, @builtin(front_facing) front_facing: bool) {{
    if (USE_ALPHA_MASK) {{
        let obj = objects[v.draw_ids.x];
        let mat = {user_module_path}::falx_load_material(v.draw_ids.y);
        let fin = make_fragment_in(v.world_pos, v.world_normal, v.world_tangent, v.uv0, v.uv1, v.color, v.clip_pos, front_facing, vec3<f32>(0.0), v.draw_ids.x, v.draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
        {cutout_discard}
    }}
}}
"#
        );
        passes.push(SynthesizedPass {
            pass_name: "pre_depth".into(),
            role: "pre_depth_opaque".into(),
            vertex_entry: "falx_pre_depth_vs".into(),
            fragment_entry: Some("falx_pre_depth_fs".into()),
            wrapper_wesl: pre_depth_wesl,
            default_render_state: parsed.default_render_state,
        });

        // 5. VELOCITY & SKINNED VELOCITY PASSES (curr + prev WPO/skinned motion vectors for TAA)
        let build_velocity_wesl = |vs_entry: &str, extra_vs_input: &str, prev_hook: &str| {
            format!(
                r#"import falx::scene_common::{{GeometryView, Object, UserGlobals, user_globals, transform_world_position, transform_prev_world_position, transform_world_normal, transform_world_tangent, object_has_prev_transform}};
import falx::surface::{{VertexIn, FragmentIn, make_vertex_in, make_fragment_in}};
import {user_module_path};

override USE_ALPHA_MASK: bool = false;

@group(0) @binding(0) var<uniform> geometry: GeometryView;

@group(2) @binding(0) var<storage, read> objects: array<Object>;

struct FalxVelocityVarying {{
    @invariant @builtin(position) clip_pos: vec4<f32>,
    @location(0) now_clip: vec4<f32>,
    @location(1) old_clip: vec4<f32>,
    @location(2) world_pos: vec3<f32>,
    @location(3) world_normal: vec3<f32>,
    @location(4) world_tangent: vec4<f32>,
    @location(5) uv0: vec2<f32>,
    @location(6) uv1: vec2<f32>,
    @location(7) color: vec4<f32>,
    @location(8) @interpolate(flat) draw_ids: vec2<u32>,
}};

@vertex
fn {vs_entry}(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
    @location(7) draw_ids: vec2<u32>,{extra_vs_input}
) -> FalxVelocityVarying {{
    let obj = objects[draw_ids.x];
{vertex_mat_load}    let base_world = transform_world_position(obj, position).xyz;
    let world_n = normalize(transform_world_normal(obj, normal));
    let world_t = transform_world_tangent(obj, tangent);
    let vin = make_vertex_in(position, base_world, world_n, world_t, uv0, uv1, color, extra, draw_ids.x, draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
{vertex_hook_call}{prev_hook}    let now_c = geometry.vp * vec4<f32>(world_pos, 1.0);
    let old_c = geometry.previous_vp * vec4<f32>(prev_world_pos, 1.0);
    return FalxVelocityVarying(now_c, now_c, old_c, world_pos, final_n, world_t, uv0, uv1, color, draw_ids);
}}

@fragment
fn falx_velocity_fs(v: FalxVelocityVarying, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {{
    let obj = objects[v.draw_ids.x];
    if (USE_ALPHA_MASK) {{
        let mat = {user_module_path}::falx_load_material(v.draw_ids.y);
        let fin = make_fragment_in(v.world_pos, v.world_normal, v.world_tangent, v.uv0, v.uv1, v.color, v.clip_pos, front_facing, vec3<f32>(0.0), v.draw_ids.x, v.draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
        {cutout_discard}
    }}
    if (!object_has_prev_transform(obj) || v.old_clip.w <= 0.00001) {{
        return vec4<f32>(0.0);
    }}
    let s = vec2<f32>(0.5, -0.5);
    let current = v.now_clip.xy / v.now_clip.w * s - geometry.jitter.xy;
    let previous = v.old_clip.xy / v.old_clip.w * s - geometry.jitter.zw;
    return vec4<f32>(current - previous, min(v.old_clip.w, 65504.0), 1.0);
}}
"#
            )
        };
        let velocity_wesl = build_velocity_wesl("falx_velocity_vs", "", &prev_vertex_hook_call);
        passes.push(SynthesizedPass {
            pass_name: "velocity".into(),
            role: "velocity_opaque".into(),
            vertex_entry: "falx_velocity_vs".into(),
            fragment_entry: Some("falx_velocity_fs".into()),
            wrapper_wesl: velocity_wesl,
            default_render_state: parsed.default_render_state,
        });

        // 5b. SKINNED VELOCITY PASS (Slot 2 `@location(8) prev_position` + WPO/AlphaClip)
        let velocity_skinned_wesl = build_velocity_wesl(
            "falx_velocity_skinned_vs",
            "\n    @location(8) prev_position: vec3<f32>,",
            &prev_skinned_vertex_hook_call,
        );
        passes.push(SynthesizedPass {
            pass_name: "velocity_skinned".into(),
            role: "velocity_skinned_opaque".into(),
            vertex_entry: "falx_velocity_skinned_vs".into(),
            fragment_entry: Some("falx_velocity_fs".into()),
            wrapper_wesl: velocity_skinned_wesl,
            default_render_state: parsed.default_render_state,
        });

        // 6. PLANAR DEPTH PASS
        let planar_wesl = format!(
            r#"import falx::scene_common::{{PlanarDepthView, Object, UserGlobals, user_globals, transform_world_position, transform_world_normal, transform_world_tangent, outside_planar_clip}};
import falx::surface::{{VertexIn, FragmentIn, make_vertex_in, make_fragment_in}};
import {user_module_path};

override USE_ALPHA_MASK: bool = false;

@group(0) @binding(0) var<uniform> planar_geometry: PlanarDepthView;

@group(2) @binding(0) var<storage, read> objects: array<Object>;

struct FalxPlanarVarying {{
    @invariant @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) world_tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) @interpolate(flat) draw_ids: vec2<u32>,
}};

@vertex
fn falx_planar_vs(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> FalxPlanarVarying {{
    let obj = objects[draw_ids.x];
{vertex_mat_load}    let base_world = transform_world_position(obj, position).xyz;
    let world_n = normalize(transform_world_normal(obj, normal));
    let world_t = transform_world_tangent(obj, tangent);
    let vin = make_vertex_in(position, base_world, world_n, world_t, uv0, uv1, color, extra, draw_ids.x, draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
{vertex_hook_call}    let clip = planar_geometry.vp * vec4<f32>(world_pos, 1.0);
    return FalxPlanarVarying(clip, world_pos, final_n, world_t, uv0, uv1, color, draw_ids);
}}

@fragment
fn falx_planar_fs(v: FalxPlanarVarying, @builtin(front_facing) front_facing: bool) {{
    if (outside_planar_clip(planar_geometry.clip_plane, v.world_pos)) {{
        discard;
    }}
    if (USE_ALPHA_MASK) {{
        let obj = objects[v.draw_ids.x];
        let mat = {user_module_path}::falx_load_material(v.draw_ids.y);
        let fin = make_fragment_in(v.world_pos, v.world_normal, v.world_tangent, v.uv0, v.uv1, v.color, v.clip_pos, front_facing, vec3<f32>(0.0), v.draw_ids.x, v.draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
        {cutout_discard}
    }}
}}
"#
        );
        passes.push(SynthesizedPass {
            pass_name: "planar".into(),
            role: "pre_depth_planar_opaque".into(),
            vertex_entry: "falx_planar_vs".into(),
            fragment_entry: Some("falx_planar_fs".into()),
            wrapper_wesl: planar_wesl,
            default_render_state: parsed.default_render_state,
        });
    }

    // 7. EXTRA PASSES (e.g. Toon Outline / Shield Overlay sharing `@group(1)` Material layout)
    for extra in &parsed.extra_passes {
        let Some(frag_fn) = &extra.fragment_fn else {
            continue;
        };
        let vs_call = if let Some(vfn) = &extra.vertex_fn {
            format!(
                "    let vout = {user_module_path}::{vfn}(vin, mat);\n\
                 let world_pos = base_world + vout.world_offset;\n\
                 let final_n = select(world_n, normalize(vout.normal_override), vout.use_normal_override != 0u);\n"
            )
        } else {
            vertex_hook_call.clone()
        };
        let extra_vs_mat_load = if extra.vertex_fn.is_some() || has_wpo {
            format!("    let mat = {user_module_path}::falx_load_material(draw_ids.y);\n")
        } else {
            String::new()
        };
        let extra_wesl = format!(
            r#"import falx::scene_common::{{View, Object, UserGlobals, user_globals, transform_world_position, transform_world_normal, transform_world_tangent}};
import falx::surface::{{VertexIn, FragmentIn, make_vertex_in, make_fragment_in}};
import falx::passes::{{view, objects}};
import {user_module_path};

struct FalxExtraVarying {{
    @invariant @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) world_tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) @interpolate(flat) draw_ids: vec2<u32>,
}};

@vertex
fn falx_extra_vs(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv0: vec2<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) extra: vec4<f32>,
    @location(7) draw_ids: vec2<u32>,
) -> FalxExtraVarying {{
    let obj = objects[draw_ids.x];
{extra_vs_mat_load}    let base_world = transform_world_position(obj, position).xyz;
    let world_n = normalize(transform_world_normal(obj, normal));
    let world_t = transform_world_tangent(obj, tangent);
    let vin = make_vertex_in(position, base_world, world_n, world_t, uv0, uv1, color, extra, draw_ids.x, draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
{vs_call}    let clip = view.view_projection * vec4<f32>(world_pos, 1.0);
    return FalxExtraVarying(clip, world_pos, final_n, world_t, uv0, uv1, color, draw_ids);
}}

@fragment
fn falx_extra_fs(v: FalxExtraVarying, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {{
    let obj = objects[v.draw_ids.x];
    let mat = {user_module_path}::falx_load_material(v.draw_ids.y);
    let fin = make_fragment_in(v.world_pos, v.world_normal, v.world_tangent, v.uv0, v.uv1, v.color, v.clip_pos, front_facing, view.eye.xyz, v.draw_ids.x, v.draw_ids.y, obj.custom_data, user_globals.time.x, user_globals.time.y);
    return {user_module_path}::{frag_fn}(fin, mat);
}}
"#
        );
        passes.push(SynthesizedPass {
            pass_name: extra.desc.name.clone(),
            role: extra.desc.role.clone(),
            vertex_entry: "falx_extra_vs".into(),
            fragment_entry: Some("falx_extra_fs".into()),
            wrapper_wesl: extra_wesl,
            default_render_state: extra.desc.render_state,
        });
    }

    passes
}

/// Synthesizes the single fullscreen `custom_post` pass wrapper for a programmable
/// `@shader(domain(post_process))` shader declaring `fn eval_post(in_p: PostIn, mat: MaterialParams) -> vec4<f32>`.
///
/// Only samples optional `PostIn` inputs (`depth`, `linear_depth`, `world_pos`, `velocity`) when
/// the user shader actually references them, so WESL/Naga DCE strips unused `@group(0)` textures.
pub fn synthesize_post_passes(
    parsed: &ParsedSurfaceShader,
    user_module_path: &str,
) -> Vec<SynthesizedPass> {
    let usage = parsed.post_inputs;
    let mut input_imports = vec!["post_dispatch", "post_sample_scene"];
    let mut common_imports = vec!["Screen", "fullscreen_vertex", "PostIn", "make_post_in"];
    if usage.reads_depth {
        input_imports.push("post_sample_depth");
    }
    if usage.reads_linear_depth {
        common_imports.push("view_depth");
    }
    if usage.reads_world_pos {
        common_imports.push("unproject");
    }
    if usage.reads_velocity {
        input_imports.push("post_sample_velocity");
    }

    let depth_stmt = if usage.reads_depth {
        "    let depth_val = post_sample_depth(v.uv);\n"
    } else {
        "    let depth_val = 1.0;\n"
    };
    let linear_depth_stmt = if usage.reads_linear_depth {
        "    let lin_depth_val = view_depth(depth_val, post_dispatch.inv_vp, post_dispatch.near_far_time_weight.xy);\n"
    } else {
        "    let lin_depth_val = post_dispatch.near_far_time_weight.y;\n"
    };
    let world_pos_stmt = if usage.reads_world_pos {
        "    let world_pos_val = unproject(v.uv, depth_val, post_dispatch.inv_vp);\n"
    } else {
        "    let world_pos_val = vec3<f32>(0.0);\n"
    };
    let velocity_stmt = if usage.reads_velocity {
        "    let velocity_val = post_sample_velocity(v.uv);\n"
    } else {
        "    let velocity_val = vec2<f32>(0.0);\n"
    };

    let post_wesl = format!(
        r#"import falx::post_common::{{{common}}};
import falx::post_inputs::{{{inputs}}};
import {user_module_path};

@vertex
fn falx_post_vs(@builtin(vertex_index) vertex_index: u32) -> Screen {{
    return fullscreen_vertex(vertex_index);
}}

@fragment
fn falx_post_fs(v: Screen) -> @location(0) vec4<f32> {{
    let base_color = post_sample_scene(v.uv);
    let mat = {user_module_path}::falx_load_material(post_dispatch.material_flags.x);
    let weight = clamp(post_dispatch.near_far_time_weight.w, 0.0, 1.0);
{depth_stmt}{linear_depth_stmt}{world_pos_stmt}{velocity_stmt}    let in_p = make_post_in(
        v.uv,
        vec2<u32>(v.position.xy),
        post_dispatch.size_inv_size.xy,
        post_dispatch.size_inv_size.zw,
        base_color,
        depth_val,
        lin_depth_val,
        world_pos_val,
        velocity_val,
        post_dispatch.near_far_time_weight.z,
        weight,
    );
    let raw_out = {user_module_path}::eval_post(in_p, mat);
    return vec4<f32>(mix(base_color.rgb, raw_out.rgb, weight), base_color.a);
}}
"#,
        common = common_imports.join(", "),
        inputs = input_imports.join(", "),
    );

    vec![SynthesizedPass {
        pass_name: "custom_post".into(),
        role: "custom_post".into(),
        vertex_entry: "falx_post_vs".into(),
        fragment_entry: Some("falx_post_fs".into()),
        wrapper_wesl: post_wesl,
        default_render_state: MaterialRenderState::default(),
    }]
}
