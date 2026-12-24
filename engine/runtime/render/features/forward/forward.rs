//! PBR rendering features: PrePass, GBuffer, TiledLighting, Forward, OpaqueSnapshot, Transparent,
//! driven end-to-end by RenderGraph `RendererList` filtering, empty-pass culling, and
//! three-group frequency-split BindGroup submission (`@group(0)` Pass / `@group(1)` Material /
//! `@group(2)` Object with dynamic offset).
mod queue;
use super::tiles::{self, PrimaryTiles};
use crate::render::graph::{BufferTag, RgTextureDesc};
mod setup;
mod view_pass;
pub(crate) use queue::FrameQueue;
pub use setup::FrameRendererLists;
pub use view_pass::{ForwardIblResources, PlanarCaptureResources, ViewPassResources};

use crate::fileloader::{
    cooked::AlphaMode,
    uid::{AssetUid, builtin_uids},
};
use crate::foundation::Result;
use crate::foundation::math::{Mat4, Vec3};
use crate::render::cache::{GpuResourceCache, SharedGpuMesh};
use crate::render::draw_resources::DrawResources;
use crate::render::features::{
    PackedLights, PackedPunctual, PipelineExecEnv, PipelineKey, RenderFeature, SceneDepthRead,
    SceneTextures, SkyDraw, VIEW_UNIFORM_BYTES, ViewBuildContext, bind_v2_static_group0_tail,
    common, pack_view_uniform, planar, post, shadow, submit_renderer_list_with_group0,
};
use crate::render::DebugViewMode;
use crate::render::graph::{
    AttachmentAccess, FromBlackboard, PassContext, RenderGraph, RendererListCullPolicy,
    ResourceStateFlags, RgHandle, RgPassParams, RgRead, TextureTag,
};
use crate::render::pbr::{PbrPass, matrix_bytes};
use crate::render::scene_draw::{CullViewId, RendererListFilter};
use crate::rhi::{gfx, gpu};

/// Resolve geometry once for all cameras of one PBR pass. Custom vertex shaders
/// may displace even fully transparent meshes beyond their imported bounds.
pub(crate) struct PreparedMesh {
    pub mesh: SharedGpuMesh,
    pub static_vertices: bool,
    pub standard_vertices: bool,
    pub world_center: Vec3,
    pub world_extent: Vec3,
}

fn world_bounds(model: Mat4, min: [f32; 3], max: [f32; 3]) -> (Vec3, Vec3) {
    let lo = Vec3::from_array(min);
    let hi = Vec3::from_array(max);
    let center = model.transform_point3((lo + hi) * 0.5);
    let half = (hi - lo) * 0.5;
    let extent = model.x_axis.truncate().abs() * half.x
        + model.y_axis.truncate().abs() * half.y
        + model.z_axis.truncate().abs() * half.z;
    (center, extent)
}

impl PreparedMesh {
    pub(crate) fn new(
        mesh: SharedGpuMesh,
        model: Mat4,
        cached_bounds: Option<(Vec3, Vec3)>,
        static_vertices: bool,
        standard_vertices: bool,
    ) -> Self {
        let (world_center, world_extent) =
            cached_bounds.unwrap_or_else(|| world_bounds(model, mesh.aabb_min, mesh.aabb_max));
        Self {
            mesh,
            static_vertices,
            standard_vertices,
            world_center,
            world_extent,
        }
    }
}

// Each view (including mirrors and lenses) shades the same world-space geometry.
// Only reject lights which would fail *every* fragment's distance or facing test.
// Keep the mask zero for custom vertex deformation or uncertain bounds.
fn excluded_lights(center: Vec3, extent: Vec3, lights: &[PackedPunctual]) -> u32 {
    if !center.is_finite() || !extent.is_finite() || extent.min_element() < 0. {
        return 0;
    }
    let padding = 0.0001 + 16. * f32::EPSILON * (center.abs() + extent).max_element();
    let padded = extent + Vec3::splat(padding);
    let mut mask = 0;
    for (i, light) in lights.iter().enumerate() {
        let [x, y, z, kind] = light.pos_kind;
        let [dx, dy, dz, range] = light.dir_range;
        let delta = Vec3::new(x, y, z) - center;
        let closest = (delta.abs() - padded).max(Vec3::ZERO);
        let direction = Vec3::new(dx, dy, dz);
        let range = range.max(0.001);
        if closest.length_squared() > range * range
            || (kind > 2.5 && delta.dot(direction) > padded.dot(direction.abs()))
        {
            mask |= 1 << i;
        }
    }
    mask
}

/// Builds and caches `@group(0)` (Pass / View + Shadow + IBL + AO + SSR) once per forward RenderPass.
#[allow(clippy::too_many_arguments)]
pub fn bind_forward_group0(
    ctx: &mut PassContext<'_, PipelineExecEnv<'_>>,
    group0_pipe: PipelineKey,
    view_buf: &gfx::Buffer,
    ibl: &ForwardIblResources,
    shadow_tok: RgRead<TextureTag>,
    ao_tok: Option<RgRead<TextureTag>>,
    refl_depth_tok: Option<RgRead<TextureTag>>,
    refl_vel_tok: Option<RgRead<TextureTag>>,
    ssr_hist_tok: Option<RgRead<TextureTag>>,
) -> Result<gfx::Bindings> {
    bind_tiled_forward_group0(
        ctx,
        group0_pipe,
        view_buf,
        None,
        None,
        ibl,
        shadow_tok,
        ao_tok,
        refl_depth_tok,
        refl_vel_tok,
        ssr_hist_tok,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bind_tiled_forward_group0(
    ctx: &mut PassContext<'_, PipelineExecEnv<'_>>,
    group0_pipe: PipelineKey,
    view_buf: &gfx::Buffer,
    user_globals_buf: Option<&gfx::Buffer>,
    tile_tok: Option<RgRead<BufferTag>>,
    ibl: &ForwardIblResources,
    shadow_tok: RgRead<TextureTag>,
    ao_tok: Option<RgRead<TextureTag>>,
    refl_depth_tok: Option<RgRead<TextureTag>>,
    refl_vel_tok: Option<RgRead<TextureTag>>,
    ssr_hist_tok: Option<RgRead<TextureTag>>,
) -> Result<gfx::Bindings> {
    ctx.build_named_bind_group(
        |env| env.pipelines[&group0_pipe].group0(),
        |res, env, binder| {
            let shadow_view = res.texture_srv(shadow_tok)?;
            let ao_view = match ao_tok {
                Some(tok) => res.texture_srv(tok)?,
                None => &env.globals.white_view,
            };
            let refl_depth = match refl_depth_tok {
                Some(tok) => res.texture_srv(tok)?,
                None => shadow_view,
            };
            let refl_vel = match refl_vel_tok {
                Some(tok) => res.texture_srv(tok)?,
                None => &env.globals.black_view,
            };
            let refl_hist = match ssr_hist_tok {
                Some(tok) => res.texture_srv(tok)?,
                None => &env.globals.black_view,
            };
            binder.bind_external_buffer("view", view_buf);
            if let Some(t) = tile_tok {
                binder.bind_buffer_slice("light_tiles", res.buffer_read(t)?);
            } else {
                binder.bind_external_buffer("light_tiles", &env.globals.empty_tiles);
            }
            binder.bind_texture("shadow_map", shadow_view);
            binder.bind_sampler("shadow_sampler", &ibl.shadow_sampler);
            binder.bind_external_texture("irradiance_map", &ibl.irr_view);
            binder.bind_external_texture("prefilter_map", &ibl.pre_view);
            binder.bind_external_texture("brdf_lut", &ibl.brdf_view);
            binder.bind_sampler("ibl_sampler", &ibl.ibl_sampler);
            binder.bind_texture("screen_ao", ao_view);
            binder.bind_texture("reflection_depth", refl_depth);
            binder.bind_texture("reflection_velocity", refl_vel);
            binder.bind_texture("reflection_history", refl_hist);
            bind_v2_static_group0_tail(binder, user_globals_buf, env.globals);
            Ok(())
        },
    )
}

/// Depth and optional velocity for tiled lighting, deferred surfaces and post effects.
pub struct PrePassFeature;

impl RenderFeature for PrePassFeature {
    fn name(&self) -> &'static str {
        "PrePassFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some((role, geom_uniform, group0_pipe)) = view
            .prepared
            .post
            .as_ref()
            .and_then(|p| p.geometry.as_ref())
            .map(|g| {
                let pipe = g.pipeline(view.shader_index, false)?;
                Ok::<_, crate::foundation::Error>((g.role, g.uniform.clone(), pipe))
            })
            .transpose()?
        else {
            return Ok(());
        };
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let depth_target = scene.prepass_depth.unwrap_or(scene.depth);
        let is_velocity = role == "velocity";
        let pass_name = if is_velocity {
            "PrePassVelocity"
        } else {
            "PrePassDepth"
        };
        let mut scope = graph.scope("PrePass");
        let reg = view.create_renderer_list(
            &mut scope,
            pass_name,
            RendererListFilter::pre_depth(CullViewId::PRIMARY, is_velocity),
        );

        let user_globals_buf = view
            .prepared
            .view_pass_data
            .as_ref()
            .map(|p| p.user_globals_buf.clone());
        let mut pass = scope.add_raster_pass(pass_name);
        crate::render::skinning::read_vertices(&mut pass);
        if let Some(vel) = scene.velocity {
            pass.use_color_target(0, vel, AttachmentAccess::WriteClear([0.0; 4]));
        }
        pass.use_depth_stencil(depth_target, AttachmentAccess::WriteClear(1.0));
        let list_tok = pass.use_renderer_list(reg.handle, RendererListCullPolicy::KeepPassIfEmpty);

        pass.execute(move |ctx| {
            let Some(list_id) = ctx.renderer_list_id(list_tok)? else {
                return Ok(());
            };
            submit_renderer_list_with_group0(ctx, list_id, group0_pipe, |ctx, g0_pipe| {
                ctx.build_named_bind_group(
                    |env| env.pipelines[&g0_pipe].group0(),
                    |_res, env, binder| {
                        binder.bind_external_buffer("geometry", &geom_uniform);
                        bind_v2_static_group0_tail(binder, user_globals_buf.as_ref(), env.globals);
                        Ok(())
                    },
                )
            })?;
            Ok(())
        });
        Ok(())
    }
}

pub(super) fn bind_gbuffer(
    ctx: &mut PassContext<'_, PipelineExecEnv<'_>>,
    pipe: PipelineKey,
    view: &gfx::Buffer,
    user_globals_buf: Option<&gfx::Buffer>,
    ibl: &ForwardIblResources,
    ao_tok: Option<RgRead<TextureTag>>,
) -> Result<gfx::Bindings> {
    ctx.build_named_bind_group(
        |env| env.pipelines[&pipe].group0(),
        |res, env, binder| {
            let ao_view = match ao_tok {
                Some(tok) => res.texture_srv(tok)?,
                None => &env.globals.white_view,
            };
            binder.bind_external_buffer("view", view);
            binder.bind_external_texture("brdf_lut", &ibl.brdf_view);
            binder.bind_sampler("ibl_sampler", &ibl.ibl_sampler);
            binder.bind_texture("screen_ao", ao_view);
            bind_v2_static_group0_tail(binder, user_globals_buf, env.globals);
            Ok(())
        },
    )
}

/// Fixed 4x32-bit Scheme 2A GBuffer (16 B/px):
/// `GBufferA` (`Rgb10a2Unorm`), `GBufferB` (`Rgba8Srgb`), `GBufferC` (`Rgba8`), `GBufferD` (`Rgba8`).
/// BasePass writes `SceneColor` at `@location(0)` and `GBufferA..D` at `@location(1..=4)`.
#[derive(Clone, Copy)]
pub(super) struct GBuffer {
    targets: [RgHandle<TextureTag>; 4],
}

impl GBuffer {
    pub(super) fn create(
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        size: [u32; 2],
        capture: Option<usize>,
    ) -> Self {
        let labels = ["GBufferA", "GBufferB", "GBufferC", "GBufferD"];
        let targets = std::array::from_fn(|i| {
            let name = capture.map_or_else(
                || labels[i].to_owned(),
                |idx| format!("Planar{}_{idx}", labels[i]),
            );
            graph.create_texture(
                name,
                RgTextureDesc::d2(size[0], size[1], super::GBUFFER_FORMATS[i]),
            )
        });
        Self { targets }
    }

    pub(super) fn targets(self) -> [RgHandle<TextureTag>; 4] {
        self.targets
    }
}

/// Shared RenderGraph pass builder for `ForwardOpaqueFeature`, `ForwardExtraPass`, and `TransparentFeature`.
#[allow(clippy::too_many_arguments)]
fn schedule_forward_list_pass<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    name: impl Into<String>,
    scene: &SceneTextures,
    pass_data: &ViewPassResources,
    reg: crate::render::scene_draw::RegisteredRendererList,
    cull_policy: RendererListCullPolicy,
    color_access: AttachmentAccess<[f32; 4]>,
    depth_access: Option<AttachmentAccess<f32>>,
    allow_snapshot: bool,
    gbuffer: Option<GBuffer>,
) -> Result<()> {
    let needs_snapshot = allow_snapshot && reg.has_transmissive;
    let group0_pipe = pass_data.forward_group0_pipe;
    let view_buf = pass_data.primary_view_buf.clone();
    let user_globals_buf = pass_data.user_globals_buf.clone();
    let ibl = pass_data.ibl.clone();

    let grid = graph.blackboard().get::<PrimaryTiles>().and_then(|t| t.0);
    let mut pass = graph.add_raster_pass(name);
    crate::render::skinning::read_vertices(&mut pass);
    if let Some(mrt) = gbuffer {
        let ao_tok = scene
            .screen_ao
            .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS));
        let [gb_a, gb_b, gb_c, gb_d] = mrt.targets();
        pass.use_color_target(0, scene.scene_color, color_access);
        pass.use_color_target(1, gb_a, AttachmentAccess::WriteOverwrite);
        pass.use_color_target(2, gb_b, AttachmentAccess::WriteOverwrite);
        pass.use_color_target(3, gb_c, AttachmentAccess::WriteClear([0.; 4]));
        pass.use_color_target(4, gb_d, AttachmentAccess::WriteOverwrite);
        pass.use_depth_readonly_from_blackboard::<SceneTextures>()?;
        let list = pass.use_renderer_list(reg.handle, cull_policy);
        pass.execute(move |ctx| {
            if let Some(id) = ctx.renderer_list_id(list)? {
                submit_renderer_list_with_group0(ctx, id, group0_pipe, |ctx, pipe| {
                    bind_gbuffer(ctx, pipe, &view_buf, Some(&user_globals_buf), &ibl, ao_tok)
                })?;
            }
            Ok(())
        });
        return Ok(());
    }
    let tile_tok = grid.map(|h| pass.read_buffer(h, ResourceStateFlags::SHADER_READ_PS));
    let shadow_tok = pass.read_texture(scene.shadow_atlas, ResourceStateFlags::SHADER_READ_PS);
    let ao_tok = scene
        .screen_ao
        .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS));
    let (ssr_hist_tok, refl_depth_tok, refl_vel_tok) = if let Some(hist) = scene.ssr_history {
        (
            Some(pass.read_texture(hist, ResourceStateFlags::SHADER_READ_PS)),
            scene
                .prepass_depth
                .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS)),
            scene
                .velocity
                .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS)),
        )
    } else {
        (None, None, None)
    };
    if needs_snapshot && let Some(h) = scene.opaque_snapshot {
        let _ = pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS);
    }
    for &idx in &reg.planar_indices {
        if let Some(&h) = scene.planar_colors.get(idx as usize) {
            let _ = pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS);
        }
    }

    pass.use_color_target(0, scene.scene_color, color_access);
    match depth_access {
        None => {
            pass.use_depth_readonly_from_blackboard::<SceneTextures>()?;
        }
        Some(access) => {
            pass.use_depth_stencil_from_blackboard::<SceneTextures>(access)?;
        }
    }
    let list_tok = pass.use_renderer_list(reg.handle, cull_policy);

    pass.execute(move |ctx| {
        let Some(list_id) = ctx.renderer_list_id(list_tok)? else {
            return Ok(());
        };
        submit_renderer_list_with_group0(ctx, list_id, group0_pipe, |ctx, g0_pipe| {
            bind_tiled_forward_group0(
                ctx,
                g0_pipe,
                &view_buf,
                Some(&user_globals_buf),
                tile_tok,
                &ibl,
                shadow_tok,
                ao_tok,
                refl_depth_tok,
                refl_vel_tok,
                ssr_hist_tok,
            )
        })?;
        Ok(())
    });
    Ok(())
}

/// Shade the opaque queue in the GBuffer and lighting passes or in Forward.
/// Preserve clears for empty lists and publish the light grid for transparency.
pub struct ForwardOpaqueFeature;

impl RenderFeature for ForwardOpaqueFeature {
    fn name(&self) -> &'static str {
        "ForwardOpaqueFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let Some(uniform) = view
            .prepared
            .view_pass_data
            .as_ref()
            .map(|p| p.primary_view_buf.clone())
        else {
            return Ok(());
        };
        let grid = if scene.reuse_depth {
            tiles::schedule(
                graph,
                view,
                "LightTiles",
                scene.size,
                scene.depth,
                view.view_proj,
                uniform.clone(),
            )?
        } else {
            None
        };
        graph.blackboard_mut().insert(PrimaryTiles(grid));
        let use_deferred = view.prepared.lighting.deferred() && scene.reuse_depth;
        let name = if use_deferred {
            "GBuffer"
        } else {
            "ForwardOpaque"
        };
        let mrt = use_deferred.then(|| GBuffer::create(graph, scene.size, None));
        let (reg, forward_only) = view.frame_lists.register_opaque(
            view.view_idx,
            graph,
            name,
            RendererListFilter::forward_opaque(CullViewId::PRIMARY, scene.reuse_depth)
                .with_color_format(scene.scene_color_format),
            use_deferred,
        );
        let Some(pass_data) = view.prepared.view_pass_data.as_ref() else {
            return Ok(());
        };
        let mirror_slots = std::array::from_fn(|i| reg.planar_indices.contains(&(i as u16)));
        let debug_view_mode = graph
            .blackboard()
            .require::<crate::render::features::FrameGlobals>()?
            .debug_view_mode;
        schedule_forward_list_pass(
            graph,
            name,
            &scene,
            pass_data,
            reg,
            RendererListCullPolicy::KeepPassIfEmpty,
            AttachmentAccess::WriteClear(view.pass.clear),
            (!scene.reuse_depth).then_some(AttachmentAccess::WriteClear(1.0)),
            false,
            mrt,
        )?;
        if let Some(mrt) = mrt {
            let ibl = pass_data.ibl.clone();
            schedule_lighting(
                graph,
                view,
                &scene,
                mirror_slots,
                mrt,
                grid,
                uniform,
                ibl,
                view.view_proj,
                "TiledLighting",
                AttachmentAccess::ReadModifyWrite,
                debug_view_mode,
            )?;
            if let Some(reg) = forward_only
                && let Some(data) = view.prepared.view_pass_data.as_ref()
            {
                schedule_forward_list_pass(
                    graph,
                    "ForwardOpaqueExtras",
                    &scene,
                    data,
                    reg,
                    RendererListCullPolicy::CullPassIfEmpty,
                    AttachmentAccess::ReadModifyWrite,
                    None,
                    false,
                    None,
                )?;
            }
        }
        // Schedule Shader 2.0 `@extra_pass` multi-pass layers (e.g. Toon outline / rim overlay).
        for extra_idx in 0..view.max_extra_passes {
            if let Some(extra_reg) = view.frame_lists.register_extra_pass(
                view.view_idx,
                graph,
                extra_idx,
                scene.scene_color_format,
            ) && let Some(data) = view.prepared.view_pass_data.as_ref()
            {
                schedule_forward_list_pass(
                    graph,
                    format!("ForwardExtraPass_{extra_idx}"),
                    &scene,
                    data,
                    extra_reg,
                    RendererListCullPolicy::CullPassIfEmpty,
                    AttachmentAccess::ReadModifyWrite,
                    Some(AttachmentAccess::ReadModifyWrite),
                    false,
                    None,
                )?;
            }
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn schedule_lighting<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    view: &mut ViewBuildContext<'_>,
    scene: &SceneTextures,
    mirror_slots: [bool; tiles::MAX_MIRRORS],
    mrt: GBuffer,
    grid: Option<tiles::LightGrid>,
    uniform: gfx::Buffer,
    ibl: ForwardIblResources,
    vp: Mat4,
    name: &str,
    access: AttachmentAccess<[f32; 4]>,
    debug_view_mode: DebugViewMode,
) -> Result<()> {
    let mut deferred_bytes = [0u8; 80];
    deferred_bytes[0..64].copy_from_slice(&matrix_bytes(vp.inverse()));
    deferred_bytes[64..68].copy_from_slice(&(debug_view_mode as u32).to_le_bytes());
    let deferred_params = view.resources.uniform(view.device, &deferred_bytes)?;
    let receivers = view.frame_lists.planar_receivers(view.view_idx);
    let mut receiver_bytes = [0u8; tiles::MAX_MIRRORS * 32];
    for (i, &active) in mirror_slots.iter().enumerate() {
        if active
            && let Some(&(plane, transform)) = receivers.get(i)
        {
            let base = i * 32;
            for (j, f) in plane.into_iter().chain(transform).enumerate() {
                receiver_bytes[base + j * 4..base + (j + 1) * 4]
                    .copy_from_slice(&f.to_le_bytes());
            }
        }
    }
    let planar_receivers_buf = view.resources.uniform(view.device, &receiver_bytes)?;
    let key = view
        .shader_index
        .tiled_lighting_key(scene.scene_color_format, debug_view_mode)?;
    let mut pass = graph.add_raster_pass(name);
    let ps = ResourceStateFlags::SHADER_READ_PS;
    let shadow = pass.read_texture(scene.shadow_atlas, ps);
    let ao = scene.screen_ao.map(|t| pass.read_texture(t, ps));
    let history = scene.ssr_history.map(|t| pass.read_texture(t, ps));
    let velocity = scene
        .velocity
        .filter(|_| history.is_some() || debug_view_mode == DebugViewMode::Velocity)
        .map(|t| pass.read_texture(t, ps));
    let depth = pass.read_texture(scene.depth, ps);
    let planes = std::array::from_fn::<_, { tiles::MAX_MIRRORS }, _>(|i| {
        scene
            .planar_colors
            .get(i)
            .filter(|_| mirror_slots[i])
            .map(|&h| pass.read_texture(h, ps))
    });
    let targets = mrt.targets().map(|t| pass.read_texture(t, ps));
    let grid = grid.map(|grid| pass.read_buffer(grid, ps));
    pass.use_color_target(0, scene.scene_color, access);
    pass.execute(move |ctx| {
        let bindings = ctx.build_named_bind_group(
            |env| env.pipelines[&key].group0(),
            |res, env, binder| {
                binder.bind_external_buffer("view", &uniform);
                binder.bind_external_buffer("deferred_params", &deferred_params);
                binder.bind_external_buffer("planar_receivers", &planar_receivers_buf);
                if let Some(t) = grid {
                    binder.bind_buffer_slice("light_tiles", res.buffer_read(t)?);
                } else {
                    binder.bind_external_buffer("light_tiles", &env.globals.empty_tiles);
                }
                binder.bind_texture("reflection_depth", res.texture_srv(depth)?);
                binder.bind_texture("shadow_map", res.texture_srv(shadow)?);
                binder.bind_sampler("shadow_sampler", &ibl.shadow_sampler);
                binder.bind_external_texture("irradiance_map", &ibl.irr_view);
                binder.bind_external_texture("prefilter_map", &ibl.pre_view);
                binder.bind_external_texture("brdf_lut", &ibl.brdf_view);
                binder.bind_sampler("ibl_sampler", &ibl.ibl_sampler);
                binder.bind_texture(
                    "screen_ao",
                    match ao {
                        Some(t) => res.texture_srv(t)?,
                        None => &env.globals.white_view,
                    },
                );
                binder.bind_texture(
                    "reflection_velocity",
                    match velocity {
                        Some(t) => res.texture_srv(t)?,
                        None => &env.globals.black_view,
                    },
                );
                binder.bind_texture(
                    "reflection_history",
                    match history {
                        Some(t) => res.texture_srv(t)?,
                        None => &env.globals.black_view,
                    },
                );
                for (i, name) in ["plane0", "plane1", "plane2", "plane3"]
                    .into_iter()
                    .enumerate()
                {
                    binder.bind_texture(
                        name,
                        match planes[i] {
                            Some(h) => res.texture_srv(h)?,
                            None => &env.globals.black_view,
                        },
                    );
                }
                for (name, t) in ["gb_a", "gb_b", "gb_c", "gb_d"]
                    .into_iter()
                    .zip(targets)
                {
                    binder.bind_texture(name, res.texture_srv(t)?);
                }
                Ok(())
            },
        )?;
        let (rp, env) = ctx.split_raster_and_env()?;
        rp.set_pipeline(&env.pipelines[&key].raw);
        rp.set_bind_group(0, &bindings);
        rp.draw(0..3, 0..1);
        Ok(())
    });
    Ok(())
}

#[derive(RgPassParams)]
struct OpaqueSnapshotParams {
    #[rg(read_ps, name = "src")]
    src: RgHandle<TextureTag>,
    #[rg(from_blackboard)]
    depth: FromBlackboard<SceneDepthRead>,
}

/// Captures HDR opaque + sky radiance for transmissive glass refraction using
/// `common::add_fullscreen_pass` + `#[derive(RgPassParams)]` + `#[rg(from_blackboard)]`.
/// Automatically cascade-culled by RenderGraph whenever no visible transmissive draw reads it.
pub struct OpaqueSnapshotFeature;

impl RenderFeature for OpaqueSnapshotFeature {
    fn prepare(
        &self,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        view: &mut ViewBuildContext<'_>,
        scene: &mut SceneTextures,
    ) -> Result<()> {
        if view.has_transmitting {
            let handle = graph.create_texture(
                "OpaqueSnapshot",
                crate::render::graph::RgTextureDesc::d2(
                    view.size[0],
                    view.size[1],
                    super::SCENE_COLOR,
                ),
            );
            scene.opaque_snapshot = Some(handle);
            view.set_opaque_snapshot_handle(handle);
        }
        Ok(())
    }

    fn name(&self) -> &'static str {
        "OpaqueSnapshotFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let Some(snapshot_tex) = scene.opaque_snapshot else {
            return Ok(());
        };
        let pipe_key = view.shader_index.opaque_snapshot()?;
        common::add_fullscreen_pass(
            graph,
            "OpaqueSnapshot",
            snapshot_tex,
            OpaqueSnapshotParams {
                src: scene.scene_color,
                depth: FromBlackboard::new(),
            },
            move |env: &PipelineExecEnv<'_>| {
                let pipe = &env.pipelines[&pipe_key];
                let (layout0, bindings0) = pipe.group0()?;
                Ok((&pipe.raw, layout0, bindings0))
            },
        )
    }
}

/// Translucent and refractive glass draws rendered back-to-front over opaque + sky.
/// Uses `CullPassIfEmpty` so an empty transparent list culls `Transparent` (and cascades
/// `OpaqueSnapshot`), and non-transmissive transparent lists skip `OpaqueSnapshot` so
/// `ForwardOpaque + Skybox + Transparent` merge into a single physical RenderPass.
pub struct TransparentFeature;

impl RenderFeature for TransparentFeature {
    fn name(&self) -> &'static str {
        "TransparentFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let reg = view.create_renderer_list(
            graph,
            "Transparent",
            RendererListFilter::transparent(CullViewId::PRIMARY)
                .with_color_format(scene.scene_color_format),
        );
        let Some(pass_data) = view.prepared.view_pass_data.as_ref() else {
            return Ok(());
        };
        schedule_forward_list_pass(
            graph,
            "Transparent",
            &scene,
            pass_data,
            reg,
            RendererListCullPolicy::CullPassIfEmpty,
            AttachmentAccess::ReadModifyWrite,
            None,
            true,
            None,
        )
    }
}

#[cfg(test)]
mod bounds_tests {
    use super::*;
    use crate::foundation::math::Quat;

    #[test]
    fn light_mask_is_conservative_across_both_uniform_halves() {
        let mut lights: [PackedPunctual; 32] = std::array::from_fn(|_| PackedPunctual {
            pos_kind: [2., 0., 0., 1.],
            dir_range: [1., 0., 0., 1.],
            color_intensity: [1.; 4],
            cone_params: [0.; 4],
            area: [0.; 4],
        });
        // Tangent spheres stay eligible, even if the light points away.
        lights[0].pos_kind[0] = 2.005;
        lights[15].pos_kind = [1.5, 0., 0., 3.]; // Entire box behind the emitter
        lights[16].pos_kind = [-1.5, 0., 0., 3.];
        lights[17].pos_kind = [0.5, 0., 0., 3.]; // Plane crosses the box
        lights[31].pos_kind = [1.8, 1.8, 0., 2.];
        let mask = excluded_lights(Vec3::ZERO, Vec3::ONE, &lights);
        assert_eq!(mask, (1 << 31) | (1 << 15) | 1);
        assert_eq!(excluded_lights(Vec3::NAN, Vec3::ONE, &lights), 0);
        assert_eq!(excluded_lights(Vec3::ZERO, Vec3::ONE, &[]), 0);
    }

    #[test]
    fn shared_bounds_enclose_rotated_and_mirrored_instances() {
        let model = Mat4::from_scale_rotation_translation(
            Vec3::new(-0.7, 3., 0.1),
            Quat::from_rotation_y(0.2) * Quat::from_rotation_z(-0.9),
            Vec3::new(3., -2., 1.),
        );
        let (center, half) = world_bounds(model, [-2., -1., 0.], [3., 1., 2.]);
        for x in [-2., 3.] {
            for y in [-1., 1.] {
                for z in [0., 2.] {
                    let p = model.transform_point3(Vec3::new(x, y, z));
                    assert!((p - center).abs().cmple(half + Vec3::splat(1e-5)).all());
                }
            }
        }
    }
}
