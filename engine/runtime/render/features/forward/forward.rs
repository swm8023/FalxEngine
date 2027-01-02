//! PBR rendering features: PrePass, GBuffer, TiledLighting, Forward, OpaqueSnapshot, Transparent,
//! driven end-to-end by RenderGraph `RendererList` filtering, empty-pass culling, and
//! three-group frequency-split BindGroup submission (`@group(0)` Pass / `@group(1)` Material /
//! `@group(2)` Object SSBO).
use super::tiles::{self, PrimaryTiles};
use crate::fileloader::shader::BindingKind;
use crate::foundation::Result;
use crate::foundation::math::Mat4;
use crate::render::{DebugViewMode, LightGridStatus, OpaqueLightingPath};
use crate::render::features::{
    PipelineExecEnv, PipelineKey, RenderFeature, SceneDepthRead, SceneTextures, ViewBuildContext,
    bind_v2_static_group0_tail, common, submit_renderer_list_with_group0,
};
use crate::render::graph::{
    AttachmentAccess, BufferTag, FromBlackboard, GpuUniform, PassContext, RenderGraph,
    RendererListCullPolicy, ResourceStateFlags, RgBufferOrExternal, RgHandle, RgPassParams,
    RgRead, RgTextureDesc, RgTextureOrExternal, SystemShaderContract, TextureTag,
};
use crate::render::scene_draw::{CullViewId, DrawPayload, RendererListFilter};
pub use crate::render::view::{
    ForwardIblResources, FrameRendererLists, PlanarCaptureResources, ViewPassResources,
};
use crate::rhi::gfx;

/// Builds and caches `@group(0)` (Pass / View + Shadow + IBL + AO + ScreenSsr) per forward RenderPass.
/// Automatically handles both `CANONICAL_V2_FORWARD_GROUP0` (Full) and `CANONICAL_V2_FORWARD_LITE_GROUP0` (Lite)
/// because `NameBindCollector` binds only slots present in `group0_pipe`'s layout.
#[allow(clippy::too_many_arguments)]
pub fn bind_forward_group0(
    ctx: &mut PassContext<'_, PipelineExecEnv<'_>>,
    group0_pipe: PipelineKey,
    view_buf: &gfx::Buffer,
    ibl: &ForwardIblResources,
    shadow_tok: RgRead<TextureTag>,
    ao_tok: Option<RgRead<TextureTag>>,
    screen_ssr_tok: Option<RgRead<TextureTag>>,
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
        screen_ssr_tok,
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
    screen_ssr_tok: Option<RgRead<TextureTag>>,
) -> Result<gfx::Bindings> {
    ctx.build_named_bind_group(
        |env| env.pipelines[&group0_pipe].group0(),
        |res, env, binder| {
            let shadow_view = res.texture_srv(shadow_tok)?;
            let ao_view = match ao_tok {
                Some(tok) => res.texture_srv(tok)?,
                None => &env.globals.white_view,
            };
            let ssr_view = match screen_ssr_tok {
                Some(tok) => res.texture_srv(tok)?,
                None => &env.globals.black_view,
            };
            binder.bind_external_buffer("view", view_buf);
            if let Some(buf) = &ibl.sun_cascades {
                binder.bind_external_buffer("sun_cascades", buf);
            }
            if let Some(t) = tile_tok {
                binder.bind_buffer_slice("light_tiles", res.buffer_read(t)?);
            } else {
                binder.bind_external_buffer("light_tiles", &env.globals.empty_tiles);
            }
            binder.bind_texture("shadow_map", shadow_view);
            binder.bind_sampler("shadow_sampler", &ibl.shadow_sampler);
            binder.bind_external_texture("irradiance_map", &ibl.irr_view);
            binder.bind_external_buffer(
                "irradiance_volume",
                ibl.irradiance_volume.as_ref().unwrap_or(&env.globals.empty_tiles),
            );
            binder.bind_external_texture("prefilter_map", &ibl.pre_view);
            binder.bind_external_texture("brdf_lut", &ibl.brdf_view);
            binder.bind_sampler("ibl_sampler", &ibl.ibl_sampler);
            binder.bind_texture("screen_ao", ao_view);
            binder.bind_texture("screen_ssr", ssr_view);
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
        let Some(geometry) = view
            .prepared
            .post
            .as_ref()
            .and_then(|p| p.geometry.as_ref())
        else {
            return Ok(());
        };
        let role = geometry.role;
        let geom_uniform = geometry.uniform.clone();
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
            submit_renderer_list_with_group0(ctx, list_id, |ctx, g0_pipe| {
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

// Tag only the primary camera's two opaque lists. Record the submitter count
// after culling and asynchronous PSO preparation, even inside a merged pass.
#[derive(Clone, Copy)]
enum OpaquePass {
    Primary(usize, LightGridStatus),
    Extras(usize),
    Other,
}

impl OpaquePass {
    fn record(self, env: &mut PipelineExecEnv<'_>, path: OpaqueLightingPath, draws: usize) {
        match self {
            Self::Primary(index, grid) => {
                let view = &mut env.lighting[index];
                view.grid = Some(grid);
                view.actual = (draws > 0).then_some(path);
            }
            Self::Extras(index) => env.lighting[index].forward_opaque_extras = draws > 0,
            Self::Other => {}
        }
    }
}

/// Called only after successful submission with a real grid slice passed to
/// bind_tiled_forward_group0. Its named binder resolves that slice only for
/// effective group layouts containing light_tiles (including cache hits).
fn submitted_grid_binding(env: &PipelineExecEnv<'_>, list_id: u16) -> bool {
    let pipes = env.renderer_list_group0_pipes(list_id);
    let binds_grid = |pipe: &PipelineKey| {
        env.pipelines[pipe].bindings(0).iter().any(|slot| {
            slot.name == "light_tiles"
                && matches!(slot.kind, BindingKind::Storage { read_only: true })
        })
    };
    // IndexedDrawSubmitter binds a single group once for the whole list.
    if let [pipe] = pipes {
        return binds_grid(pipe);
    }
    // A pending prepass PSO can remove a surface after group table creation.
    // Only indices in the final, successfully submitted batch count.
    let Some(list) = env.compiled_renderer_list(list_id) else {
        return false;
    };
    let DrawPayload::Indexed(items) = &list.payload;
    pipes.iter().enumerate().any(|(index, pipe)| {
        binds_grid(pipe)
            && items
                .iter()
                .any(|item| usize::from(item.group0_idx) == index)
    })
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
    opaque: OpaquePass,
) -> Result<()> {
    let needs_snapshot = allow_snapshot && reg.has_transmissive;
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
        pass.use_depth_readonly_stencil_write_from_blackboard::<SceneTextures>()?;
        let list = pass.use_renderer_list(reg.handle, cull_policy);
        pass.execute(move |ctx| {
            let draws = if let Some(id) = ctx.renderer_list_id(list)? {
                submit_renderer_list_with_group0(ctx, id, |ctx, pipe| {
                    bind_gbuffer(ctx, pipe, &view_buf, Some(&user_globals_buf), &ibl, ao_tok)
                })?
            } else {
                0
            };
            opaque.record(ctx.env_mut(), OpaqueLightingPath::Deferred, draws);
            Ok(())
        });
        return Ok(());
    }
    let tile_tok = grid.map(|h| pass.read_buffer(h, ResourceStateFlags::SHADER_READ_PS));
    let shadow_tok = pass.read_texture(scene.shadow_atlas, ResourceStateFlags::SHADER_READ_PS);
    let ao_tok = scene
        .screen_ao
        .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS));
    let screen_ssr_tok = scene
        .screen_ssr
        .map(|h| pass.read_texture(h, ResourceStateFlags::SHADER_READ_PS));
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
            opaque.record(ctx.env_mut(), OpaqueLightingPath::Forward, 0);
            return Ok(());
        };
        let draws = submit_renderer_list_with_group0(ctx, list_id, |ctx, g0_pipe| {
            bind_tiled_forward_group0(
                ctx,
                g0_pipe,
                &view_buf,
                Some(&user_globals_buf),
                tile_tok,
                &ibl,
                shadow_tok,
                ao_tok,
                screen_ssr_tok,
            )
        })?;
        let path = if draws > 0
            && matches!(opaque, OpaquePass::Primary(_, LightGridStatus::Scheduled))
            && tile_tok.is_some()
            && submitted_grid_binding(ctx.env(), list_id)
        {
            OpaqueLightingPath::TiledForward
        } else {
            OpaqueLightingPath::Forward
        };
        opaque.record(ctx.env_mut(), path, draws);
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
        let mut scene = graph.blackboard().require::<SceneTextures>()?.clone();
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
        let grid_status = if grid.is_some() {
            LightGridStatus::Scheduled
        } else if !view.prepared.lighting.tiled() {
            LightGridStatus::Disabled
        } else if !scene.reuse_depth {
            LightGridStatus::DepthNotReused
        } else {
            // tiles::schedule skips a tiled, depth-reusing view only for this case.
            debug_assert!(view.lights.punctual.is_empty());
            LightGridStatus::NoLocalLights
        };
        let Some(pass_data) = view.prepared.view_pass_data.as_ref() else {
            return Ok(());
        };
        let mirror_slots = std::array::from_fn(|i| reg.planar_indices.contains(&(i as u16)));
        let debug_view_mode = graph
            .blackboard()
            .require::<crate::render::features::FrameGlobals>()?
            .debug_view_mode;
        let ibl = pass_data.ibl.clone();
        let gbuffer_list_id = reg.list_id;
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
            OpaquePass::Primary(view.view_idx, grid_status),
        )?;
        if let Some(mrt) = mrt {
            scene.gb_a = Some(mrt.targets()[0]);
            graph.blackboard_mut().insert(scene.clone());
            if let Some(chain) = graph
                .blackboard_mut()
                .get_mut::<crate::render::features::post::PostChainState>()
            {
                chain.gb_a = Some(mrt.targets()[0]);
            }
            if debug_view_mode == DebugViewMode::Velocity
                && view.shader_index.has_role("post_debug_velocity")
            {
                schedule_debug_velocity(graph, view, &scene)?;
            } else {
                if debug_view_mode == DebugViewMode::Lit
                    && view.pass.post_process.ssr
                    && let (Some(ssr_history), Some(velocity)) = (scene.ssr_history, scene.velocity)
                    && view.shader_index.has_role("post_ssr_trace")
                    && view.shader_index.has_role("post_ssr_denoise")
                {
                    let screen_ssr = schedule_ssr(
                        graph,
                        view,
                        &scene,
                        mrt,
                        uniform.clone(),
                        view.view_proj,
                        ssr_history,
                        velocity,
                    )?;
                    scene.screen_ssr = Some(screen_ssr);
                    graph.blackboard_mut().insert(scene.clone());
                }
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
                    gbuffer_list_id,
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
                        OpaquePass::Extras(view.view_idx),
                    )?;
                }
            }
        } else if debug_view_mode == DebugViewMode::Velocity
            && view.shader_index.has_role("post_debug_velocity")
        {
            schedule_debug_velocity(graph, view, &scene)?;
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
                    OpaquePass::Other,
                )?;
            }
        }
        Ok(())
    }
}

/// Strongly typed GPU uniform matching `deferred_lighting.wesl::DeferredLightingParams`.
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct DeferredLightingParamsGpu {
    pub inverse_vp: [[f32; 4]; 4],
    pub debug_mode: [u32; 4],
}

#[derive(RgPassParams)]
struct DeferredLightingPassParams {
    #[rg(uniform_pod = super::shadow::SunCascadesGpu, optional)]
    sun_cascades: gfx::Buffer,
    #[rg(uniform_pod = super::ViewGpu, name = "view")]
    view: gfx::Buffer,
    #[rg(read_ps, name = "shadow_map")]
    shadow_map: RgHandle<TextureTag>,
    #[rg(sampler, name = "shadow_sampler")]
    shadow_sampler: gfx::Sampler,
    #[rg(external_texture, name = "irradiance_map")]
    irradiance_map: gfx::TextureView,
    #[rg(external_texture, name = "prefilter_map")]
    prefilter_map: gfx::TextureView,
    #[rg(external_texture, name = "brdf_lut")]
    brdf_lut: gfx::TextureView,
    #[rg(sampler, name = "ibl_sampler")]
    ibl_sampler: gfx::Sampler,
    #[rg(read_ps_or_external, name = "screen_ao")]
    screen_ao: RgTextureOrExternal,
    #[rg(read_ps, name = "reflection_depth")]
    reflection_depth: RgHandle<TextureTag>,
    #[rg(read_ps_or_external, name = "screen_ssr")]
    screen_ssr: RgTextureOrExternal,
    #[rg(storage_read_ps_or_external, name = "light_tiles")]
    light_tiles: RgBufferOrExternal,
    #[rg(uniform_pod = DeferredLightingParamsGpu, name = "deferred_params")]
    deferred_params: gfx::Buffer,
    #[rg(read_ps, name = "gb_a")]
    gb_a: RgHandle<TextureTag>,
    #[rg(read_ps, name = "gb_b")]
    gb_b: RgHandle<TextureTag>,
    #[rg(read_ps, name = "gb_c")]
    gb_c: RgHandle<TextureTag>,
    #[rg(read_ps, name = "gb_d")]
    gb_d: RgHandle<TextureTag>,
    #[rg(uniform_pod = super::PlanarReceiversGpu, name = "planar_receivers")]
    planar_receivers: gfx::Buffer,
    #[rg(read_ps_or_external, name = "plane0")]
    plane0: RgTextureOrExternal,
    #[rg(read_ps_or_external, name = "plane1")]
    plane1: RgTextureOrExternal,
    #[rg(read_ps_or_external, name = "plane2")]
    plane2: RgTextureOrExternal,
    #[rg(read_ps_or_external, name = "plane3")]
    plane3: RgTextureOrExternal,
    // Pre-volume FLXSHD02 libraries omit this read. New libraries always
    // bind a valid buffer, including for environments without a volume.
    #[rg(external_storage_read, optional, name = "irradiance_volume")]
    irradiance_volume: gfx::Buffer,
}

pub const fn deferred_lighting_contract() -> SystemShaderContract {
    SystemShaderContract {
        role: "tiled_lighting",
        collect_bindings: DeferredLightingPassParams::collect_schema,
        keywords: &["DEFERRED_SHADING_MODEL"],
    }
}

pub const fn opaque_snapshot_contract() -> SystemShaderContract {
    SystemShaderContract {
        role: "opaque_snapshot",
        collect_bindings: OpaqueSnapshotParams::collect_schema,
        keywords: &[],
    }
}

/// Independent screen-space reflection pass (`post_ssr_trace` + `post_ssr_denoise`) using
/// 2A multi-group binding (`@group(0)` shared `View`, `@group(1)` pass-private GBuffer/history).
#[allow(clippy::too_many_arguments)]
fn schedule_ssr<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    view: &mut ViewBuildContext<'_>,
    scene: &SceneTextures,
    mrt: GBuffer,
    view_buf: gfx::Buffer,
    vp: Mat4,
    ssr_history: RgHandle<TextureTag>,
    velocity: RgHandle<TextureTag>,
) -> Result<RgHandle<TextureTag>> {
    let settings = &view.pass.post_process;
    let trace_size = if settings.ssr_full_res {
        scene.size
    } else {
        [
            scene.size[0].div_ceil(2).max(1),
            scene.size[1].div_ceil(2).max(1),
        ]
    };
    let frame_phase = view
        .prepared
        .post
        .as_ref()
        .map_or(0.0, |p| p.next.sample_phase());
    let ssr_ubo = super::post::SsrParamsGpu {
        inv_vp: vp.inverse().to_cols_array_2d(),
        size: [
            scene.size[0] as f32,
            scene.size[1] as f32,
            view.pass.camera.near,
            view.pass.camera.far,
        ],
        ssr: [
            f32::from(u8::from(settings.ssr_full_res)),
            settings.ssr_strength,
            settings.ssr_distance,
            frame_phase,
        ],
    };
    let params_buf = view.resources.uniform_pod(view.device, &ssr_ubo)?;
    let trace_key = view
        .shader_index
        .fullscreen_key("post_ssr_trace", super::SCENE_COLOR, &[])?;
    let denoise_key = view
        .shader_index
        .fullscreen_key("post_ssr_denoise", super::SCENE_COLOR, &[])?;
    let globals = graph.blackboard().require::<super::FrameGlobals>()?.clone();
    let [gb_a, _, gb_c, _] = mrt.targets();

    let mut scoped = graph.scope("PostSSR");
    let ssr_raw = scoped.create_texture(
        "SsrRaw",
        RgTextureDesc::d2(trace_size[0], trace_size[1], super::SCENE_COLOR),
    );
    let screen_ssr = scoped.create_texture(
        "ScreenSsr",
        RgTextureDesc::d2(scene.size[0], scene.size[1], super::SCENE_COLOR),
    );
    common::add_fullscreen_pass(
        &mut scoped,
        "PostSsrTrace",
        ssr_raw,
        super::post::PostSsrTraceParams {
            view: view_buf.clone(),
            params: params_buf.clone(),
            gb_a,
            gb_c,
            depth_tex: scene.depth,
            velocity,
            history: ssr_history,
            post_sampler: globals.clamp_sampler.clone(),
        },
        move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&trace_key),
    )?;
    common::add_fullscreen_pass(
        &mut scoped,
        "PostSsrDenoise",
        screen_ssr,
        super::post::PostSsrDenoiseParams {
            view: view_buf,
            params: params_buf,
            gb_a,
            depth_tex: scene.depth,
            ssr_raw,
        },
        move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&denoise_key),
    )?;
    Ok(screen_ssr)
}

/// Standalone velocity debug visualization pass executed only when `DebugViewMode::Velocity` is active.
fn schedule_debug_velocity<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    view: &mut ViewBuildContext<'_>,
    scene: &SceneTextures,
) -> Result<()> {
    let pipe_key = view
        .shader_index
        .fullscreen_key("post_debug_velocity", scene.scene_color_format, &[])?;
    let globals = graph.blackboard().require::<super::FrameGlobals>()?.clone();
    common::add_fullscreen_pass(
        graph,
        "PostDebugVelocity",
        scene.scene_color,
        super::post::PostDebugVelocityParams {
            velocity: RgTextureOrExternal::from_option(scene.velocity, &globals.black_view),
        },
        move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&pipe_key),
    )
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
    gbuffer_list_id: u16,
) -> Result<()> {
    let deferred_params = view.resources.uniform_pod(
        view.device,
        &DeferredLightingParamsGpu {
            inverse_vp: vp.inverse().to_cols_array_2d(),
            debug_mode: [debug_view_mode as u32, 0, 0, 0],
        },
    )?;
    let receivers = view.frame_lists.planar_receivers(view.view_idx);
    let mut planar_gpu = super::PlanarReceiversGpu::default();
    for (i, &active) in mirror_slots.iter().enumerate() {
        if active
            && let Some(&(plane, transform)) = receivers.get(i)
        {
            planar_gpu.receivers[i] = super::PlanarReceiverGpu { plane, transform };
        }
    }
    let planar_receivers_buf = view.resources.uniform_pod(view.device, &planar_gpu)?;
    let is_debug = debug_view_mode != DebugViewMode::Lit;
    let debug_key = is_debug
        .then(|| {
            view.shader_index
                .tiled_lighting_key(scene.scene_color_format, 0, debug_view_mode)
        })
        .transpose()?;
    let mut model_keys: [Option<PipelineKey>; 8] = [None; 8];
    if !is_debug {
        for sm_id in 1u8..=7u8 {
            model_keys[sm_id as usize] = Some(view.shader_index.tiled_lighting_key(
                scene.scene_color_format,
                sm_id,
                DebugViewMode::Lit,
            )?);
        }
    }
    let globals = graph.blackboard().require::<super::FrameGlobals>()?.clone();
    let [gb_a, gb_b, gb_c, gb_d] = mrt.targets();
    let plane_src = |i: usize| {
        RgTextureOrExternal::from_option(
            scene.planar_colors.get(i).filter(|_| mirror_slots[i]).copied(),
            &globals.black_view,
        )
    };
    let mut pass = graph.add_raster_pass(name);
    let bound = pass.bind_params(DeferredLightingPassParams {
        // The binder ignores optional names absent from a legacy pipeline.
        sun_cascades: ibl.sun_cascades.unwrap_or_else(|| uniform.clone()),
        view: uniform,
        shadow_map: scene.shadow_atlas,
        shadow_sampler: ibl.shadow_sampler,
        irradiance_map: ibl.irr_view,
        prefilter_map: ibl.pre_view,
        brdf_lut: ibl.brdf_view,
        ibl_sampler: ibl.ibl_sampler,
        screen_ao: RgTextureOrExternal::from_option(scene.screen_ao, &globals.white_view),
        reflection_depth: scene.depth,
        screen_ssr: RgTextureOrExternal::from_option(scene.screen_ssr, &globals.black_view),
        light_tiles: RgBufferOrExternal::from_option(grid, &globals.empty_tiles),
        deferred_params,
        gb_a,
        gb_b,
        gb_c,
        gb_d,
        planar_receivers: planar_receivers_buf,
        plane0: plane_src(0),
        plane1: plane_src(1),
        plane2: plane_src(2),
        plane3: plane_src(3),
        irradiance_volume: ibl
            .irradiance_volume
            .unwrap_or_else(|| globals.empty_tiles.clone()),
    })?;
    pass.use_color_target(0, scene.scene_color, access);
    if !is_debug {
        // Dual read-only DepthStencil attachment for 3-bit Stencil test inside one single RenderPass,
        // while `reflection_depth` simultaneously samples the automatic `DepthOnly` SRV view.
        pass.use_depth_readonly(scene.depth);
    }
    pass.execute(move |ctx| {
        let draw_with_key =
            |ctx: &mut PassContext<'_, PipelineExecEnv<'_>>,
             key: PipelineKey,
             stencil_ref: Option<u32>|
             -> Result<()> {
                if !ctx.env().pipelines.contains_key(&key) {
                    return Ok(());
                }
                let bindings = ctx.build_params_bind_group_with::<DeferredLightingPassParams, _>(
                    &bound,
                    |env| env.pipelines[&key].group0(),
                )?;
                let (rp, env) = ctx.split_raster_and_env()?;
                rp.set_pipeline(&env.pipelines[&key].raw);
                rp.set_bind_group(0, &bindings);
                if let Some(r) = stencil_ref {
                    rp.set_stencil_reference(r);
                }
                rp.draw(0..3, 0..1);
                Ok(())
            };

        if let Some(key) = debug_key {
            draw_with_key(ctx, key, None)?;
        } else {
            let active_models = ctx
                .env()
                .compiled_renderer_list(gbuffer_list_id)
                .map_or(0u8, |l| l.active_shading_models);
            for sm_id in 1u8..=7u8 {
                if (active_models & (1u8 << sm_id)) == 0 {
                    continue;
                }
                if let Some(key) = model_keys[sm_id as usize] {
                    draw_with_key(ctx, key, Some(u32::from(sm_id)))?;
                }
            }
        }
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
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&pipe_key),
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
            OpaquePass::Other,
        )
    }
}
