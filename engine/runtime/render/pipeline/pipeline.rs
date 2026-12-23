//! High-level render pipelines (`MainPbrPipeline`, `PreviewPipeline`) and `PbrRenderer`
//! driving a single-frame RenderGraph v2 across all views in a `Frame`.
mod composition;
pub use composition::{FeatureExtensions, FeaturePoint};
pub mod main_pbr;
pub mod preview;

pub use main_pbr::MainPbrPipeline;
pub use preview::PreviewPipeline;

#[cfg(test)]
use crate::fileloader::cooked::AlphaMode;
#[cfg(test)]
use crate::render::features::SCENE_COLOR;
use crate::foundation::{Error, Result, TargetId};
use crate::render::cache::GpuResourceCache;
use crate::render::draw_resources::DrawResources;
use crate::render::features::{
    DEPTH, FrameGlobals, OFFSCREEN, PbrShaders, PipelineCache, PipelineExecEnv,
    SHADOW_DEPTH, SceneTextures, ShaderIndex, ViewBuildContext, ViewPreparedData, collect_lights,
    forward, post, primary_scene_color_format, shadow,
    tiles::{LightingPath, TileProgram},
    ui,
};
use crate::render::graph::{RenderGraphCache, ResourceStateFlags, RgCaptureMode, RgTextureDesc};
use crate::render::scene_draw::{
    DEFAULT_OBJECT_RETIRE_IDLE_FRAMES, ObjectStorageBindGroupCache, ParallelRunner,
    PersistentObjectStorage,
};
use crate::render::{Frame, RenderTarget, TargetKind};
use crate::rhi::{gfx, gpu};
use std::collections::{HashMap, HashSet};

/// Selects which high-level render pipeline `PbrRenderer` composes per view.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum PipelineKind {
    #[default]
    MainPbr,
    Preview,
}

#[derive(Default)]
struct FrameSlot {
    submission: Option<gpu::SubmissionId>,
    offscreen_outputs: HashMap<TargetId, ([u32; 2], gfx::Texture, gfx::TextureView)>,
    resources: DrawResources,
}

#[derive(Default)]
pub struct PbrRenderer {
    device: Option<gfx::DeviceId>,
    shader_index: ShaderIndex,
    pipeline_cache: PipelineCache,
    cache: GpuResourceCache,
    ui_cache: ui::UiRenderCache,
    rg_cache: RenderGraphCache,
    object_storages: HashMap<u64, PersistentObjectStorage>,
    object_storage_groups: HashMap<u64, ObjectStorageBindGroupCache>,
    parallel_runner: ParallelRunner,
    frames: Vec<FrameSlot>,
    last_prewarmed: bool,
    post_states: HashMap<u64, post::ViewPostState>,
    atlases: HashMap<u64, shadow::Atlas>,
    pass_count: usize,
    last_rp_group_count: usize,
    last_compiled_renderer_list_count: usize,
    // Advance once per frame so multiple views see the same phase.
    animation_seconds: f64,
    warning: Option<&'static str>,
    pipeline_kind: PipelineKind,
    lighting_path: LightingPath,
    pub extensions: FeatureExtensions,
}

impl PbrRenderer {
    pub fn with_pipeline(kind: PipelineKind) -> Self {
        Self {
            pipeline_kind: kind,
            ..Default::default()
        }
    }

    /// Changes the preferred path on the next frame. History from a different
    /// lighting path must not be blended into the first frame after switching.
    pub fn set_lighting_path(&mut self, path: LightingPath) {
        if self.lighting_path != path {
            self.lighting_path = path;
            self.post_states.clear();
        }
    }

    pub fn lighting_path(&self) -> LightingPath {
        self.lighting_path
    }

    pub fn pipeline_kind(&self) -> PipelineKind {
        self.pipeline_kind
    }

    pub fn set_pipeline_kind(&mut self, kind: PipelineKind) {
        self.pipeline_kind = kind;
    }

    pub fn set_immediate_mode(&mut self, enabled: bool) {
        self.rg_cache.immediate_mode = enabled;
    }

    pub fn set_release_cpu_textures_after_upload(&mut self, enabled: bool) {
        self.cache.release_cpu_textures_after_upload = enabled;
    }

    pub fn upload_texture_ref(
        &mut self,
        device: &dyn gpu::Device,
        uid: crate::fileloader::uid::AssetUid,
        version: u64,
        asset: &crate::fileloader::cooked::TextureAssetRef<'_>,
    ) -> Result<()> {
        self.cache.upload_texture_ref(device, uid, version, asset)
    }

    pub fn preupload_texture(
        &mut self,
        device: &dyn gpu::Device,
        assets: &crate::scene::AssetStore,
        uid: crate::fileloader::uid::AssetUid,
    ) -> Result<()> {
        self.cache.ensure_device(device)?;
        let _ = self.cache.texture_by_uid(device, assets, uid)?;
        Ok(())
    }

    pub fn preupload_ibl(
        &mut self,
        device: &dyn gpu::Device,
        assets: &crate::scene::AssetStore,
        uid: crate::fileloader::uid::AssetUid,
    ) -> Result<()> {
        self.cache.ensure_device(device)?;
        let handle = assets.ibl_handle(uid);
        let _ = self.cache.ibl(device, assets, handle)?;
        Ok(())
    }

    pub fn rg_cache(&self) -> &RenderGraphCache {
        &self.rg_cache
    }

    pub fn rg_cache_mut(&mut self) -> &mut RenderGraphCache {
        &mut self.rg_cache
    }

    #[cfg(any(target_arch = "wasm32", feature = "native-editor"))]
    pub(crate) fn warm_skinning(&mut self, device: &dyn gpu::Device, shaders: PbrShaders<'_>) -> Result<()> {
        self.cache.ensure_device(device)?;
        self.cache.skinning.warm(device, shaders)
    }

    #[cfg(any(target_arch = "wasm32", feature = "native-editor"))]
    pub(crate) fn reset_shaders(&mut self) {
        self.cache.skinning = Default::default();
        self.cache.clear_material_bind_groups();
        self.ui_cache.clear();
        self.shader_index.clear();
        self.pipeline_cache.clear();
        self.frames.clear();
        self.post_states.clear();
        self.atlases.clear();
        self.rg_cache.reset_device_resources();
        self.last_prewarmed = false;
    }

    pub fn last_pass_count(&self) -> usize {
        self.pass_count
    }

    pub fn last_render_pass_group_count(&self) -> usize {
        self.last_rp_group_count
    }

    /// Number of surviving non-empty `RendererList`s actually built and sorted after RG culling.
    pub fn last_compiled_renderer_list_count(&self) -> usize {
        self.last_compiled_renderer_list_count
    }

    /// Physical bytes resident in RenderGraph v2's transient resource pool (excluding Memoryless).
    pub fn transient_bytes(&self) -> u64 {
        self.rg_cache.transient_pool_bytes()
    }

    pub fn post_warning(&self) -> Option<&'static str> {
        self.warning
    }

    pub fn set_rg_capture_mode(&mut self, mode: RgCaptureMode) {
        self.rg_cache.set_capture_mode(mode);
    }

    pub fn rg_capture_mode(&self) -> RgCaptureMode {
        self.rg_cache.capture_mode()
    }

    pub fn last_rg_snapshot(&self) -> Option<&[u8]> {
        self.rg_cache.last_snapshot_bytes()
    }

    pub fn last_frame_prewarmed(&self) -> bool {
        self.last_prewarmed
    }

    pub fn output(&self, id: TargetId) -> Option<&gfx::Texture> {
        self.frames
            .iter()
            .rev()
            .find_map(|slot| slot.offscreen_outputs.get(&id).map(|(_, t, _)| t))
    }

    pub fn draw(
        &mut self,
        device: &mut dyn gpu::Device,
        shaders: PbrShaders<'_>,
        frame: &Frame,
    ) -> Result<bool> {
        frame.validate()?;
        if frame.pbr_passes.is_empty() {
            return Ok(false);
        }
        if self.device != Some(device.id()) {
            self.pipeline_cache.clear();
            self.ui_cache.clear();
            self.object_storages.clear();
            self.object_storage_groups.clear();
            self.frames.clear();
            self.post_states.clear();
            self.atlases.clear();
            self.rg_cache.reset_device_resources();
            self.device = Some(device.id());
        }
        self.cache.ensure_device(device)?;
        if self.shader_index.ensure_library(shaders.library) {
            self.pipeline_cache.clear();
            self.cache.clear_material_bind_groups();
        }
        self.animation_seconds += f64::from(frame.pbr_passes[0].dt);

        // Keep authored settings untouched when the device cannot sample depth.
        let fallback;
        let frame = if self.pipeline_kind == PipelineKind::MainPbr
            && frame.pbr_passes.iter().any(|p| p.post_process.enabled())
            && !device.supports_texture(
                SHADOW_DEPTH,
                gpu::TextureUsage::SAMPLED | gpu::TextureUsage::RENDER_ATTACHMENT,
            ) {
            if self.warning.is_none() {
                let reason =
                    "Sampled depth unavailable: disabling TAA, AO, SSR, fog, motion blur and DOF";
                self.warning = Some(reason);
                log::warn!("{reason}");
            }
            let mut compatible = frame.clone();
            for p in &mut compatible.pbr_passes {
                let s = &mut p.post_process;
                s.taa = false;
                s.ao = false;
                s.ssr = false;
                s.fog = false;
                s.motion_blur = false;
                s.dof = false;
            }
            fallback = compatible;
            &fallback
        } else {
            self.warning = None;
            frame
        };

        #[cfg(feature = "profiler")]
        device.poll_profiler_gpu();
        crate::profile_set_frame!(frame.number);
        crate::profile_scope!(crate::profiler::MODULE_CPU, "RHI::PbrDraw", frame.number);
        let Some(slot_idx) = self.acquire_slot(device)? else {
            return Ok(false);
        };

        let present_target = frame
            .pbr_passes
            .iter()
            .find(|p| p.target.kind == TargetKind::Present)
            .map(|p| p.target);
        let present_format = if present_target.is_some() {
            Some(device.surface().format()?)
        } else {
            None
        };

        let features = {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "RHI::Prewarm", frame.number);
            self.prewarm(device, shaders, frame, present_format)?
        };
        self.last_prewarmed = features.is_some() && self.pipeline_cache.all_draws_ready();
        let Some(features) = features else {
            // Never acquire a surface image or wait on a worker while PSOs are pending.
            return Ok(false);
        };

        let acquired = if let Some(target) = present_target {
            match device.surface().acquire(target.width, target.height)? {
                Some(img) => Some(img),
                None => return Ok(false),
            }
        } else {
            None
        };

        let frame_globals = {
            let fb = self.cache.fallbacks();
            FrameGlobals {
                clamp_sampler: fb.clamp_sampler.clone(),
                black_view: fb.black_view.clone(),
                empty_tiles: fb.empty_maps.clone(),
                white_view: fb.white_view.clone(),
                animation_seconds: self.animation_seconds as f32,
            }
        };
        let animation_seconds = frame_globals.animation_seconds;
        let recipe = match self.pipeline_kind {
            PipelineKind::MainPbr => &MainPbrPipeline::RECIPE,
            PipelineKind::Preview => &PreviewPipeline::RECIPE,
        };
        let enable_planar = recipe.has_feature("PlanarFeature");

        let min_ubo_align = device.capabilities().min_uniform_buffer_offset_alignment;
        let frame_slot = &mut self.frames[slot_idx];
        frame_slot.resources.begin_frame(min_ubo_align);
        let mut frame_lists = forward::FrameRendererLists::new();
        let mut atlases = HashMap::new();
        let mut pending_post_states = HashMap::new();

        // Record, compile, execute, and submit while borrowing `frame_slot` in place so any
        // error preserves cached offscreen outputs and uniform/binding pools cleanly.
        let run_result: Result<(gpu::SubmissionId, usize, usize, usize)> = (|| {
            let mut graph = self.rg_cache.begin_frame::<PipelineExecEnv<'_>>();
            graph.blackboard_mut().insert(frame_globals.clone());
            let present_count = frame
                .pbr_passes
                .iter()
                .filter(|p| p.target.kind == TargetKind::Present)
                .count();

            for (view_idx, (pass, queued)) in
                frame.pbr_passes.iter().zip(features.views).enumerate()
            {
                let output_format = match pass.target.kind {
                    TargetKind::Present => acquired
                        .as_ref()
                        .map(|a| a.format)
                        .ok_or_else(|| Error("missing acquired surface".into()))?,
                    TargetKind::Texture => OFFSCREEN,
                };
                let size = match pass.target.kind {
                    TargetKind::Present => acquired.as_ref().unwrap().size,
                    TargetKind::Texture => [pass.target.width, pass.target.height],
                };
                let shadow_size = pass.shadow_map_size.clamp(256, 4096);

                let (out_tex_opt, out_view) = match pass.target.kind {
                    TargetKind::Present => (None, acquired.as_ref().unwrap().color.clone()),
                    TargetKind::Texture => {
                        let entry = ensure_offscreen_output(
                            device,
                            &mut frame_slot.offscreen_outputs,
                            pass.target,
                            size,
                        )?;
                        (Some(entry.0.clone()), entry.1.clone())
                    }
                };

                let mut lights = collect_lights(pass, animation_seconds);
                let (mut atlas, mut shadow_update) = shadow::Atlas::prepare(
                    device,
                    self.atlases.get(&pass.view_key),
                    shadow_size,
                    &mut lights,
                    queued.casters,
                    &mut frame_slot.resources,
                )?;
                let scope_name = match pass.target.kind {
                    TargetKind::Present if present_count == 1 => "MainView".to_owned(),
                    TargetKind::Present => format!("MainView_{view_idx}"),
                    TargetKind::Texture => format!("OffscreenView_{view_idx}"),
                };
                graph.with_scope(scope_name, |g| -> Result<()> {
                    crate::render::skinning::schedule(g, queued.skinning);
                    let shadow_atlas = atlas.import(g);
                    let output_handle = g.import_texture(
                        "Output",
                        out_tex_opt,
                        out_view,
                        RgTextureDesc::d2(size[0], size[1], output_format),
                        ResourceStateFlags::UNDEFINED,
                        if pass.target.kind == TargetKind::Present {
                            ResourceStateFlags::PRESENT
                        } else {
                            ResourceStateFlags::SHADER_READ_PS
                        },
                    );
                    let scene_color_format = primary_scene_color_format(&device.capabilities());
                    let scene_color = g.create_texture(
                        "SceneColor",
                        RgTextureDesc::d2(size[0], size[1], scene_color_format),
                    );
                    let depth =
                        g.create_texture("SceneDepth", RgTextureDesc::d2(size[0], size[1], DEPTH));

                    let mut scene = SceneTextures {
                        size,
                        output_format,
                        scene_color_format,
                        scene_color,
                        depth,
                        output: output_handle,
                        shadow_atlas,
                        prepass_depth: None,
                        velocity: None,
                        screen_ao: None,
                        opaque_snapshot: None,
                        ssr_history: None,
                        planar_colors: Vec::new(),
                        reuse_depth: false,
                    };
                    let aspect = size[0] as f32 / size[1].max(1) as f32;
                    // Acquired surfaces can differ from the requested dimensions. Only attachment
                    // sizes change, so all shader keys warmed before acquire remain valid.
                    let post_plan = queued.post.map(|plan| {
                        if size == [pass.target.width, pass.target.height] {
                            plan
                        } else {
                            let mut resized = post::Plan::new(&pass.post_process, size);
                            resized.geometry = plan.geometry;
                            resized
                        }
                    });
                    let prev_post_state = self.post_states.get(&pass.view_key);
                    let shadow_was_dirty = shadow_update.is_some();
                    let mut view_ctx = ViewBuildContext {
                        view_idx,
                        device,
                        shaders,
                        shader_index: &self.shader_index,
                        pipelines: &self.pipeline_cache,
                        cache: &mut self.cache,
                        resources: &mut frame_slot.resources,
                        frame_lists: &mut frame_lists,
                        pass,
                        size,
                        output_format,
                        shadow_size,
                        lights,
                        has_transmitting: queued.transmitting,
                        custom_vertices: queued.custom_vertices,
                        view_proj: pass
                            .camera
                            .viewport_projection(aspect, pass.orthographic_height)
                            .view_projection(),
                        prepared: ViewPreparedData {
                            lighting: queued.lighting,
                            shadow_update: None,
                            shadow_had_draws: atlas.had_draws,
                            ..Default::default()
                        },
                    };

                    // 1. Post plan, TAA jitter, and keyed cross-frame history import (finalizes view_proj).
                    if let Some(plan) = post_plan {
                        crate::profile_scope!(crate::profiler::MODULE_CPU, "ViewPrepare::Post");
                        post::prepare_view(g, &mut view_ctx, &mut scene, plan, prev_post_state)?;
                    }

                    // 2. Early two-stage coarse culling (Stage 1: Primary + dirty Shadows; Stage 2: visible Planar)
                    //    plus Pass-level Group 0 resources (View / Sky / Planar captures).
                    let (captures, view_pass_data) = {
                        crate::profile_scope!(crate::profiler::MODULE_CPU, "ViewPrepare::CullAndPassData");
                        view_ctx.frame_lists.prepare_view(
                            view_idx,
                            g,
                            view_ctx.device,
                            &self.parallel_runner,
                            view_ctx.shader_index,
                            view_ctx.pipelines,
                            view_ctx.cache,
                            view_ctx.resources,
                            view_ctx.pass,
                            &queued.meshes,
                            queued.materials,
                            queued.forward_only,
                            &queued.lenses,
                            view_ctx.size,
                            view_ctx.shadow_size,
                            &view_ctx.lights,
                            view_ctx.view_proj,
                            prev_post_state,
                            view_ctx.prepared.post.as_ref(),
                            shadow_update.as_mut(),
                            enable_planar,
                            view_ctx.custom_vertices,
                            animation_seconds,
                            &mut scene,
                        )?
                    };
                    view_ctx.prepared.shadow_update = shadow_update;
                    view_ctx.prepared.planar_captures = captures;
                    view_ctx.prepared.view_pass_data = Some(view_pass_data);
                    view_ctx.set_planar_color_handles(scene.planar_colors.clone());
                    if let Some(ui_pass) = frame.ui_pass_for(pass.target.id) {
                        view_ctx.prepared.ui = ui::prepare_view_ui(
                            view_ctx.device,
                            view_ctx.shader_index,
                            view_ctx.pipelines,
                            view_ctx.cache,
                            &mut self.ui_cache,
                            view_ctx.resources,
                            ui_pass,
                            size,
                            output_format,
                        )?;
                    }

                    // 3. Setup phase: features register RendererListFilters & RenderGraph passes.
                    {
                        crate::profile_scope!(crate::profiler::MODULE_CPU, "ViewPrepare::BuildGraph");
                        recipe.build_view(g, &mut view_ctx, scene, &self.extensions)?;
                    }
                    if shadow_was_dirty {
                        atlas.had_draws = view_ctx.prepared.shadow_had_draws;
                    }
                    if let Some(post) = view_ctx.prepared.post {
                        pending_post_states.insert(pass.view_key, post.next);
                    }
                    atlases.insert(pass.view_key, atlas);
                    Ok(())
                })?;
            }

            let mut exec_env = PipelineExecEnv {
                pipelines: &mut self.pipeline_cache,
                frame_lists: &mut frame_lists,
                globals: &frame_globals,
            };
            let mut encoder = device.encoder();
            #[cfg(feature = "profiler")]
            encoder.set_profile_frame(frame.number);
            let shader_index_ref = &self.shader_index;
            let cache_ref = &mut self.cache;
            let resources_ref = &mut frame_slot.resources;
            let object_storages_ref = &mut self.object_storages;
            let object_storage_groups_ref = &mut self.object_storage_groups;
            let runner_ref = &self.parallel_runner;
            let outputs = graph.compile_and_execute_with_lists(
                device,
                &mut encoder,
                &mut exec_env,
                |dev, alive_list_ids, resolved, env| {
                    env.frame_lists.prepare_alive_lists(
                        dev,
                        shaders,
                        shader_index_ref,
                        env.pipelines,
                        cache_ref,
                        resources_ref,
                        object_storages_ref,
                        object_storage_groups_ref,
                        runner_ref,
                        alive_list_ids,
                        resolved,
                    )
                },
            )?;
            let compiled_lists = exec_env.frame_lists.system.compiled_count();
            let cmd = encoder.finish();
            let submission = device.queue().submit(vec![cmd])?;
            Ok((
                submission,
                outputs.executed_pass_count(),
                outputs.render_pass_group_count(),
                compiled_lists,
            ))
        })();

        let (submission, pass_count, rp_group_count, compiled_lists) = match run_result {
            Ok(done) => done,
            Err(err) => {
                self.rg_cache.rollback_frame_submission();
                frame_slot.resources.finish();
                return Err(err);
            }
        };

        // A cut changes the view key. Retire missing views only after submit
        // succeeds, preserving every active camera (built-in and extension histories alike).
        let active_views: HashSet<u64> = atlases.keys().copied().collect();
        self.rg_cache.retire_missing_view_histories(&active_views);
        self.object_storages
            .retain(|k, _| active_views.contains(k));
        self.object_storage_groups
            .retain(|k, _| active_views.contains(k));
        for storage in self.object_storages.values_mut() {
            storage.retire_stale(DEFAULT_OBJECT_RETIRE_IDLE_FRAMES);
        }
        for groups in self.object_storage_groups.values_mut() {
            groups.end_frame_gc();
        }
        self.rg_cache.commit_frame_submission(4);
        frame_slot.resources.finish();
        frame_slot.submission = Some(submission);
        self.atlases = atlases;
        self.post_states = pending_post_states;
        self.last_prewarmed = self.pipeline_cache.all_draws_ready();
        self.pass_count = pass_count;
        self.last_rp_group_count = rp_group_count;
        self.last_compiled_renderer_list_count = compiled_lists;

        if let Some(frame_target) = acquired {
            drop(frame_target.color);
            device.surface().present(frame_target.image)?;
        }
        Ok(true)
    }

    fn acquire_slot(&mut self, device: &dyn gpu::Device) -> Result<Option<usize>> {
        for (i, slot) in self.frames.iter().enumerate() {
            let done = match slot.submission {
                Some(id) => device.queue().is_complete(id)?,
                None => true,
            };
            if done {
                return Ok(Some(i));
            }
        }
        if self.frames.len() < gpu::MAX_ACTIVE_FRAMES {
            self.frames.push(FrameSlot::default());
            return Ok(Some(self.frames.len() - 1));
        }
        Ok(None)
    }

    /// Test a replacement against the same visible passes without retiring the
    /// active pipelines, GPU textures or temporal history. The RHI caches the
    /// completed driver objects independently of this candidate.
    #[cfg(any(target_arch = "wasm32", feature = "native-editor"))]
    pub(crate) fn prepare_replacement(
        &mut self,
        device: &mut dyn gpu::Device,
        shaders: PbrShaders<'_>,
        frame: &Frame,
        index: &ShaderIndex,
        pipelines: &mut PipelineCache,
    ) -> Result<bool> {
        self.cache.ensure_device(device)?;
        let format = device.surface().format()?;
        let mut keys = HashSet::new();
        forward::FrameQueue::collect(
            device, shaders, index, &mut self.cache, frame, Some(format),
            self.pipeline_kind == PipelineKind::MainPbr, self.lighting_path, &mut keys,
        )?;
        let empty = &self.cache.fallbacks().empty_layout;
        let passes_ready = pipelines.warm_keys(device, shaders, keys, empty, true)?;
        Ok(passes_ready && pipelines.all_draws_ready())
    }

    fn prewarm(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        frame: &Frame,
        present_format: Option<gfx::Format>,
    ) -> Result<Option<forward::FrameQueue>> {
        let mut keys = HashSet::new();
        let features = forward::FrameQueue::collect(
            device,
            shaders,
            &self.shader_index,
            &mut self.cache,
            frame,
            present_format,
            self.pipeline_kind == PipelineKind::MainPbr,
            self.lighting_path,
            &mut keys,
        )?;
        if self.pipeline_cache.tiles.is_none() && features.views.iter().any(|v| v.lighting.tiled())
        {
            self.pipeline_cache.tiles = Some(TileProgram::new(device, shaders)?);
        }
        for ui_pass in &frame.ui_passes {
            if ui_pass.draw_list.is_empty() {
                continue;
            }
            if let Some(pbr) = frame.pbr_passes.iter().find(|p| p.target.id == ui_pass.target) {
                let fmt = match pbr.target.kind {
                    TargetKind::Present => present_format.unwrap_or(OFFSCREEN),
                    TargetKind::Texture => OFFSCREEN,
                };
                if let Some(ui_key) = self.shader_index.ui_2d(fmt) {
                    keys.insert(ui_key);
                }
            }
        }
        let empty_layout = self.cache.fallbacks().empty_layout.clone();
        let ready = self.pipeline_cache
            .warm_keys(device, shaders, keys, &empty_layout, present_format.is_some())?;
        Ok(ready.then_some(features))
    }
}

fn ensure_offscreen_output<'a>(
    device: &dyn gpu::Device,
    map: &'a mut HashMap<TargetId, ([u32; 2], gfx::Texture, gfx::TextureView)>,
    target: RenderTarget,
    size: [u32; 2],
) -> Result<(&'a gfx::Texture, &'a gfx::TextureView)> {
    let needs = map.get(&target.id).is_none_or(|(s, _, _)| *s != size);
    if needs {
        let tex = device.labeled_texture(
            "OffscreenOutput",
            gpu::TextureDesc {
                size: [size[0], size[1], 1],
                dimension: gfx::Dimension::D2,
                format: OFFSCREEN,
                usage: gpu::TextureUsage::RENDER_ATTACHMENT
                    | gpu::TextureUsage::COPY_SRC
                    | gpu::TextureUsage::SAMPLED,
                mip_levels: 1,
                samples: 1,
            },
        )?;
        let view = device.view(&tex)?;
        map.insert(target.id, (size, tex, view));
    }
    let (_, tex, view) = &map[&target.id];
    Ok((tex, view))
}

#[cfg(test)]
mod tests {
    mod extensions;
    mod post_stack;
    use super::*;
    use crate::fileloader::cooked::{MaterialAsset, Transmission};
    use crate::fileloader::shader::{
        Binding, BindingKind, ShaderArtifact, ShaderLibrary, ShaderStage, ShaderVariant, Stage,
        VariantValue,
    };
    use crate::fileloader::uid::{AssetUid, builtin_uids};
    use crate::foundation::math::Mat4;
    use crate::foundation::{CameraPose, TargetId};
    use crate::render::graph::RgDebugSnapshot;
    use crate::render::graph::tests::FakeDevice;
    use crate::render::pbr::{PbrDrawItem, PbrPass};
    use crate::render::{PostProcessSettings, RenderTarget, TargetKind};
    use crate::scene::AssetStore;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn test_shader_library() -> ShaderLibrary {
        let mut lib = ShaderLibrary::default();
        lib.sources.insert("dummy.wgsl".into(), "".into());
        let mk_stage = |kind: Stage| ShaderStage {
            kind,
            entry: "main".into(),
            artifact: ShaderArtifact::Wgsl("dummy.wgsl".into()),
            constants: Vec::new(),
            inputs: Vec::new(),
            workgroup_size: [0, 0, 0],
        };
        let mk_binding = |group: u32, binding: u32, name: &str, kind: BindingKind| Binding {
            group,
            binding,
            name: name.into(),
            kind,
            stages: vec![Stage::Vertex, Stage::Fragment],
            fields: Vec::new(),
            minimum_size: None,
        };

        let mut forward_vals = BTreeMap::new();
        forward_vals.insert("USE_BASE_COLOR_TEXTURE".into(), VariantValue::Bool(false));
        forward_vals.insert("USE_ALPHA_MASK".into(), VariantValue::Bool(false));
        lib.variants.push(ShaderVariant {
            shader: "engine/lit.shader.toml".into(),
            pass: "forward".into(),
            role: "forward_opaque".into(),
            values: forward_vals,
            property_bindings: BTreeMap::new(),
            bindings: vec![
                mk_binding(0, 0, "view", BindingKind::Uniform),
                mk_binding(0, 1, "shadow_map", BindingKind::DepthTexture2D),
                mk_binding(0, 2, "shadow_sampler", BindingKind::ComparisonSampler),
                mk_binding(1, 0, "material", BindingKind::Uniform),
                mk_binding(2, 0, "object", BindingKind::Uniform),
                mk_binding(2, 1, "lightmap", BindingKind::Texture2D),
                mk_binding(2, 2, "planar_color", BindingKind::Texture2D),
            ],
            stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
            cull: "back".into(),
            depth_write: true,
            blend: "opaque".into(),
        });
        lib.variants.push(ShaderVariant {
            shader: "engine/skybox.shader.toml".into(),
            pass: "skybox".into(),
            role: "skybox".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                mk_binding(0, 0, "sky", BindingKind::Uniform),
                mk_binding(0, 1, "skybox_map", BindingKind::TextureCube),
                mk_binding(0, 2, "skybox_sampler", BindingKind::Sampler),
            ],
            stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
            cull: "none".into(),
            depth_write: false,
            blend: "opaque".into(),
        });
        lib.variants.push(ShaderVariant {
            shader: "engine/opaque_snapshot.shader.toml".into(),
            pass: "opaque_snapshot".into(),
            role: "opaque_snapshot".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                mk_binding(0, 0, "src", BindingKind::Texture2D),
                mk_binding(0, 1, "depth_tex", BindingKind::DepthTexture2D),
            ],
            stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
            cull: "none".into(),
            depth_write: false,
            blend: "opaque".into(),
        });
        for srgb in [false, true] {
            let mut vals = BTreeMap::new();
            vals.insert("OUTPUT_SRGB".into(), VariantValue::Bool(srgb));
            lib.variants.push(ShaderVariant {
                shader: "engine/tone_map.shader.toml".into(),
                pass: "tone_map".into(),
                role: "tone_map".into(),
                values: vals,
                property_bindings: BTreeMap::new(),
                bindings: vec![mk_binding(0, 0, "scene_color", BindingKind::Texture2D)],
                stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
                cull: "none".into(),
                depth_write: false,
                blend: "opaque".into(),
            });
        }
        lib.variants.push(ShaderVariant {
            shader: "engine/shadow.shader.toml".into(),
            pass: "shadow_depth".into(),
            role: "shadow_depth".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                mk_binding(0, 0, "shadow", BindingKind::Uniform),
                mk_binding(2, 0, "object", BindingKind::Uniform),
            ],
            stages: vec![mk_stage(Stage::Vertex)],
            cull: "back".into(),
            depth_write: true,
            blend: "opaque".into(),
        });
        lib.variants.push(ShaderVariant {
            shader: "engine/shadow.shader.toml".into(),
            pass: "shadow_mask".into(),
            role: "shadow_mask".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                mk_binding(0, 0, "shadow", BindingKind::Uniform),
                mk_binding(1, 0, "surface", BindingKind::Uniform),
                mk_binding(1, 1, "albedo", BindingKind::Texture2D),
                mk_binding(1, 2, "linear_sampler", BindingKind::Sampler),
                mk_binding(2, 0, "object", BindingKind::Uniform),
            ],
            stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
            cull: "back".into(),
            depth_write: true,
            blend: "opaque".into(),
        });
        lib.shader_uids.insert(
            builtin_uids::lit_shader().to_canonical(),
            "engine/lit.shader.toml".into(),
        );
        lib
    }

    fn make_test_pass(
        target_id: u32,
        view_key: u64,
        with_transparent: bool,
        with_transmissive: bool,
    ) -> PbrPass {
        let assets = AssetStore::default();
        let mesh_h = assets.mesh_handle(builtin_uids::cube_mesh());
        let opaque_mat_h = assets.material_handle(builtin_uids::default_material());

        let mut objects = vec![PbrDrawItem {
            skin: None,
            object_key: 1,
            model: Mat4::IDENTITY,
            normal_to_world: Mat4::IDENTITY,
            mesh: mesh_h,
            materials: vec![Some(opaque_mat_h)],
            cast_shadow: false,
            receive_shadow: true,
            lightmap: None,
            reflection_plane: None,
            render_layer_mask: 1,
            world_center: [0.0; 3],
            world_extent: [0.5; 3],
            bounds_valid: true,
        }];

        if with_transparent || with_transmissive {
            let trans_mat_uid = AssetUid::deterministic(
                "falx.test",
                if with_transmissive {
                    "/mat/glass"
                } else {
                    "/mat/trans"
                },
            );
            let mut mat = MaterialAsset::default_pbr();
            mat.alpha_mode = AlphaMode::Blend;
            if with_transmissive {
                mat.transmission = Some(Transmission {
                    amount: 0.9,
                    ior: 1.5,
                    thickness: 0.1,
                    attenuation_distance: 10.0,
                    lens_radius: 0.0,
                    dispersion: 0.0,
                });
            }
            let trans_mat_h = assets.upsert_material(trans_mat_uid, Arc::new(mat));
            objects.push(PbrDrawItem {
                skin: None,
                object_key: 2,
                model: Mat4::from_translation([0., 0., 1.].into()),
                normal_to_world: Mat4::IDENTITY,
                mesh: mesh_h,
                materials: vec![Some(trans_mat_h)],
                cast_shadow: false,
                receive_shadow: true,
                lightmap: None,
                reflection_plane: None,
                render_layer_mask: 1,
                world_center: [0.0, 0.0, 1.0],
                world_extent: [0.5; 3],
                bounds_valid: true,
            });
        }

        PbrPass {
            post_process: PostProcessSettings::default(),
            view_key,
            dt: 1.0 / 60.0,
            target: RenderTarget {
                id: TargetId(target_id),
                kind: TargetKind::Texture,
                width: 128,
                height: 128,
            },
            clear: [0.1, 0.1, 0.1, 1.0],
            camera: CameraPose::default(),
            orthographic_height: None,
            exposure: 1.0,
            shadow_map_size: 256,
            environment: Default::default(),
            lights: Vec::new(),
            objects: Arc::from(objects),
            assets,
        }
    }

    fn mutate_objects(pass: &mut PbrPass, f: impl FnOnce(&mut Vec<PbrDrawItem>)) {
        let mut objs = pass.objects.to_vec();
        f(&mut objs);
        pass.objects = Arc::from(objs);
    }

    #[test]
    fn mirror_capture_tracks_camera_but_not_taa_jitter() {
        use crate::render::features::planar::{optics::Lens, prepare_captures};

        let mut pass = make_test_pass(1, 1, false, true);
        pass.camera.eye = [0., 0., 3.];
        pass.camera.look_at = [0.; 3];
        pass.post_process.taa = true;
        mutate_objects(&mut pass, |objs| {
            objs[0].reflection_plane = Some([0., 0., 1., -0.5]);
        });
        let lens = Lens {
            object_index: 1,
            slot: (pass.objects[1].object_key, 0),
            model: pass.objects[1].model,
            min: [-0.07, -0.07, -0.008],
            max: [0.07, 0.07, 0.008],
            glass: Transmission {
                amount: 1.,
                ior: 1.5,
                thickness: 0.016,
                attenuation_distance: 1.,
                lens_radius: 0.648,
                dispersion: 0.,
            },
        };
        let capture = |pass: &PbrPass, frame| {
            let size = [512, 512];
            let vp = pass
                .camera
                .viewport_projection(1., pass.orthographic_height)
                .view_projection();
            let [x, y] = post::jitter(frame, size);
            let raster = Mat4::from_translation([2. * x, -2. * y, 0.].into()) * vp;
            prepare_captures(pass, raster, size, std::slice::from_ref(&lens), None)
        };
        // The orthographic footprint plus guard lands on a 64-pixel crop boundary.
        for height in [None, Some(1. / 0.22)] {
            pass.orthographic_height = height;
            let a = capture(&pass, 1);
            let b = capture(&pass, 2);
            let mirror = a.surfaces[&pass.objects[0].object_key];
            let glass = a.lenses[&lens.slot];
            assert_eq!(a.views[mirror].transform, b.views[mirror].transform);
            assert_eq!(a.views[mirror].resolution, b.views[mirror].resolution);
            assert_eq!(a.views[mirror].view_proj, b.views[mirror].view_proj);
            assert_ne!(a.views[glass].view_proj, b.views[glass].view_proj);
            pass.camera.eye[0] = 0.25;
            assert_ne!(
                a.views[mirror].view_proj,
                capture(&pass, 1).views[mirror].view_proj
            );
            pass.camera.eye[0] = 0.;
        }
    }

    #[test]
    fn main_pbr_merges_forward_skybox_transparent_and_splits_on_glass_snapshot() {
        let lib = test_shader_library();
        let mut dev = FakeDevice::mobile_tbdr();
        let mut renderer = PbrRenderer::default();
        renderer.set_rg_capture_mode(RgCaptureMode::Live);

        // Case 1: Opaque + Skybox + Transparent (no glass transmission):
        // ForwardOpaque + Skybox + Transparent MUST merge into 1 physical RenderPassGroup!
        let frame_no_glass = Frame {
            number: 1,
            pbr_passes: vec![make_test_pass(1, 100, true, false)],
         ui_passes: Vec::new() };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame_no_glass)
                .unwrap()
        );
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let fwd = snap
            .passes
            .iter()
            .find(|p| p.name == "ForwardOpaque")
            .unwrap();
        let sky = snap.passes.iter().find(|p| p.name == "Skybox").unwrap();
        let trn = snap
            .passes
            .iter()
            .find(|p| p.name == "Transparent")
            .unwrap();
        assert_eq!(fwd.rp_group_id, sky.rp_group_id);
        assert_eq!(fwd.rp_group_id, trn.rp_group_id);

        // SceneDepth has no downstream reader -> auto StoreOp::Discard + Memoryless!
        let depth_res = snap
            .resources
            .iter()
            .find(|r| r.name == "SceneDepth")
            .unwrap();
        assert!(depth_res.memoryless_eligible);
        assert!(depth_res.is_memoryless);

        // Case 2: With transmissive glass: OpaqueSnapshot splits ForwardOpaque+Skybox from Transparent!
        let frame_glass = Frame {
            number: 2,
            pbr_passes: vec![make_test_pass(1, 100, true, true)],
         ui_passes: Vec::new() };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame_glass)
                .unwrap()
        );
        let snap2 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let fwd2 = snap2
            .passes
            .iter()
            .find(|p| p.name == "ForwardOpaque")
            .unwrap();
        let sky2 = snap2.passes.iter().find(|p| p.name == "Skybox").unwrap();
        let os2 = snap2
            .passes
            .iter()
            .find(|p| p.name == "OpaqueSnapshot")
            .unwrap();
        let trn2 = snap2
            .passes
            .iter()
            .find(|p| p.name == "Transparent")
            .unwrap();
        assert_eq!(fwd2.rp_group_id, sky2.rp_group_id);
        assert_ne!(fwd2.rp_group_id, os2.rp_group_id);
        assert_ne!(os2.rp_group_id, trn2.rp_group_id);
        // Depth is sampled by OpaqueSnapshot -> NOT memoryless!
        let depth2 = snap2
            .resources
            .iter()
            .find(|r| r.name == "SceneDepth")
            .unwrap();
        assert!(!depth2.is_memoryless);
    }

    #[test]
    fn preview_pipeline_skips_post_and_keeps_scene_depth_memoryless() {
        let lib = test_shader_library();
        let mut dev = FakeDevice::mobile_tbdr();
        let mut renderer = PbrRenderer::with_pipeline(PipelineKind::Preview);
        renderer.set_rg_capture_mode(RgCaptureMode::CaptureNextFrame);

        let mut pass = make_test_pass(1, 200, true, true);
        // Even if the caller's camera has post_process flags enabled, PreviewPipeline ignores them!
        pass.post_process.bloom = true;
        pass.post_process.ao = true;
        let frame = Frame {
            number: 1,
            pbr_passes: vec![pass],
         ui_passes: Vec::new() };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        assert!(!snap.passes.iter().any(|p| p.name == "OpaqueSnapshot"));
        assert!(!snap.passes.iter().any(|p| p.name.starts_with("post_")));
        let depth = snap
            .resources
            .iter()
            .find(|r| r.name == "SceneDepth")
            .unwrap();
        assert!(depth.is_memoryless);
        assert_eq!(renderer.rg_capture_mode(), RgCaptureMode::Off);
    }

    #[test]
    fn history_camera_cuts_retire_only_the_departing_view() {
        let mut lib = test_shader_library();
        for role in [
            "velocity",
            "post_taa",
            "post_histogram",
            "post_adapt",
            "post_color",
            "post_final",
        ] {
            let mut variant = lib.variants[0].clone();
            variant.role = role.into();
            variant.pass = role.into();
            if role == "velocity" {
                variant.shader = "engine/velocity.shader.toml".into();
                variant.bindings = vec![
                    Binding {
                        group: 0,
                        binding: 0,
                        name: "geometry".into(),
                        kind: BindingKind::Uniform,
                        stages: vec![Stage::Vertex, Stage::Fragment],
                        fields: Vec::new(),
                        minimum_size: None,
                    },
                    Binding {
                        group: 1,
                        binding: 0,
                        name: "surface".into(),
                        kind: BindingKind::Uniform,
                        stages: vec![Stage::Vertex, Stage::Fragment],
                        fields: Vec::new(),
                        minimum_size: None,
                    },
                    Binding {
                        group: 2,
                        binding: 0,
                        name: "object".into(),
                        kind: BindingKind::Uniform,
                        stages: vec![Stage::Vertex, Stage::Fragment],
                        fields: Vec::new(),
                        minimum_size: None,
                    },
                ];
            } else {
                variant.bindings.clear();
            }
            lib.variants.push(variant);
        }
        let mut device = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        let mut frame = Frame {
            number: 0,
            pbr_passes: vec![
                make_test_pass(1, 10, false, false),
                make_test_pass(2, 100, false, false),
            ],
         ui_passes: Vec::new() };
        for pass in &mut frame.pbr_passes {
            pass.post_process.taa = true;
            pass.post_process.exposure_mode = crate::render::ExposureMode::Auto;
        }
        let mut allocations: Vec<gfx::TextureView> = Vec::new();
        for i in 0..12 {
            let old = renderer
                .post_states
                .get(&frame.pbr_passes[1].view_key)
                .map(|st| (st.taa_slot, st.adapt_slot));
            frame.number = i;
            frame.pbr_passes[1].view_key = 100 + i;
            assert!(
                renderer
                    .draw(&mut device, PbrShaders::web(&lib), &frame)
                    .unwrap()
            );
            let history = renderer.rg_cache.history();
            // 2 active views × 2 keyed post history slots (post_taa + post_adapt)
            assert_eq!(history.keyed_slot_count(), 4);
            assert_eq!(renderer.post_states[&10].number, i as u32);
            assert_eq!(renderer.post_states[&(100 + i)].number, 0);
            if let Some((taa, adapt)) = old {
                assert!(history.get(taa).is_none() && history.get(adapt).is_none());
            }
            for st in renderer.post_states.values() {
                for slot in [st.taa_slot, st.adapt_slot] {
                    let view = &history.get(slot).unwrap().view;
                    if !allocations.iter().any(|v| v.same_resource(view)) {
                        allocations.push(view.clone());
                    }
                }
            }
        }
        // Two cameras × TAA and exposure × two alternating allocations.
        assert_eq!(allocations.len(), 8);
    }

    #[test]
    fn multi_view_single_frame_graph_isolates_scopes_and_supports_immediate_mode() {
        let lib = test_shader_library();
        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        renderer.set_rg_capture_mode(RgCaptureMode::Live);

        let frame = Frame {
            number: 1,
            pbr_passes: vec![
                make_test_pass(1, 10, false, false),
                make_test_pass(2, 20, false, false),
            ],
         ui_passes: Vec::new() };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        // Steady-state frame (shadow atlas cached): 2 views x (merged ForwardOpaque+Skybox + ToneMap) = 4 RPs.
        let frame_steady = Frame {
            number: 2,
            pbr_passes: vec![
                make_test_pass(1, 10, false, false),
                make_test_pass(2, 20, false, false),
            ],
         ui_passes: Vec::new() };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame_steady)
                .unwrap()
        );
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        assert!(snap.scopes.iter().any(|s| s.name == "OffscreenView_0"));
        assert!(snap.scopes.iter().any(|s| s.name == "OffscreenView_1"));
        let normal_rp_count = renderer.last_render_pass_group_count();
        assert_eq!(normal_rp_count, 4);
        assert!(renderer.output(TargetId(1)).is_some());
        assert!(renderer.output(TargetId(2)).is_some());

        // ImmediateMode disables RP merging and transient aliasing, producing strictly more RP groups (6 > 4).
        renderer.set_immediate_mode(true);
        let frame_imm = Frame {
            number: 3,
            pbr_passes: vec![
                make_test_pass(1, 10, false, false),
                make_test_pass(2, 20, false, false),
            ],
         ui_passes: Vec::new() };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame_imm)
                .unwrap()
        );
        assert_eq!(renderer.last_render_pass_group_count(), 6);
        assert!(renderer.last_render_pass_group_count() > normal_rp_count);
    }

    #[test]
    fn unavailable_skinning_leaves_static_renderer_usable() {
        let lib = test_shader_library();
        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        let shaders = PbrShaders::web(&lib);
        assert!(renderer.cache.skinning.warm(&dev, shaders).is_err());
        let frame = Frame { number: 1, pbr_passes: vec![make_test_pass(1, 300, false, false)] , ui_passes: Vec::new() };
        assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    }

    #[test]
    fn skinning_compute_precedes_forward_draw() {
        let mut lib = test_shader_library();
        let mut compute = lib.variants[0].clone();
        compute.role = "skinning".into();
        compute.stages.truncate(1);
        compute.stages[0].kind = Stage::Compute;
        lib.variants.push(compute);
        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        renderer.set_rg_capture_mode(RgCaptureMode::Live);
        let mut pass = make_test_pass(1, 300, false, false);
        let mut mesh = crate::scene::assets::fallback_cube_mesh();
        mesh.binding = Some(Box::new(crate::rig::Binding {
            weights: vec![crate::rig::Weights {
                joints: [0; 4],
                weights: [1., 0., 0., 0.],
            }; mesh.vertices.len()],
            ..Default::default()
        }));
        let uid = AssetUid::deterministic("test", "/skin");
        let skin_mesh = pass.assets.upsert_mesh(uid, Arc::new(mesh));
        mutate_objects(&mut pass, |objs| {
            objs[0].mesh = skin_mesh;
            objs[0].skin = Some(crate::render::skinning::SkinPose(Arc::from([Mat4::IDENTITY])));
        });
        let frame = Frame { number: 1, pbr_passes: vec![pass] , ui_passes: Vec::new() };
        assert!(renderer.draw(&mut dev, PbrShaders::web(&lib), &frame).unwrap());
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let id = |name: &str| snap.passes.iter().find(|p| p.name.contains(name)).unwrap().id;
        assert!(snap.edges.iter().any(|e| e.from_pass == id("Skinning") && e.to_pass == id("ForwardOpaque")));
    }

    #[test]
    fn unloaded_mesh_is_skipped_until_upserted() {
        let lib = test_shader_library();
        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        let pending_mesh_uid = AssetUid::deterministic("test", "/assets/meshes/pending_chair");

        let mut pass = make_test_pass(1, 300, false, false);
        let pending_h = pass.assets.mesh_handle(pending_mesh_uid);
        mutate_objects(&mut pass, |objs| objs[0].mesh = pending_h);
        let frame_missing = Frame {
            number: 1,
            pbr_passes: vec![pass.clone()],
         ui_passes: Vec::new() };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame_missing)
                .unwrap()
        );
        // Must not upload fallback cube for an unloaded custom mesh handle.
        assert!(
            renderer
                .cache
                .try_shared_mesh(&dev, &pass.assets, pass.objects[0].mesh)
                .unwrap()
                .is_none()
        );

        // Once the mesh arrives asynchronously, the next frame resolves and renders it.
        pass.assets
            .upsert_mesh(pending_mesh_uid, Arc::new(crate::scene::assets::fallback_cube_mesh()));
        let frame_ready = Frame {
            number: 2,
            pbr_passes: vec![pass.clone()],
         ui_passes: Vec::new() };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame_ready)
                .unwrap()
        );
        assert!(
            renderer
                .cache
                .try_shared_mesh(&dev, &pass.assets, pass.objects[0].mesh)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn empty_transparent_culls_transparent_and_cascades_opaque_snapshot() {
        let lib = test_shader_library();
        let mut dev = FakeDevice::mobile_tbdr();
        let mut renderer = PbrRenderer::default();
        renderer.set_rg_capture_mode(RgCaptureMode::Live);

        // Place transmissive glass object far behind the camera so Stage 1 coarse cull rejects it.
        let mut pass = make_test_pass(1, 400, true, true);
        mutate_objects(&mut pass, |objs| {
            objs[1].model = Mat4::from_translation([0.0, 0.0, 60.0].into());
            objs[1].world_center = [0.0, 0.0, 60.0];
        });
        let frame = Frame {
            number: 1,
            pbr_passes: vec![pass],
         ui_passes: Vec::new() };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let trn = snap
            .passes
            .iter()
            .find(|p| p.name == "Transparent")
            .unwrap();
        let os = snap
            .passes
            .iter()
            .find(|p| p.name == "OpaqueSnapshot")
            .unwrap();
        let fwd = snap
            .passes
            .iter()
            .find(|p| p.name == "ForwardOpaque")
            .unwrap();
        let sky = snap.passes.iter().find(|p| p.name == "Skybox").unwrap();
        assert!(trn.is_culled, "empty Transparent must be culled by RG");
        assert!(
            os.is_culled,
            "OpaqueSnapshot must cascade-cull when Transparent is culled"
        );
        assert!(!fwd.is_culled);
        assert_eq!(fwd.rp_group_id, sky.rp_group_id);
        // Only ForwardOpaque survived (Transparent + OpaqueSnapshot were culled).
        assert_eq!(renderer.last_compiled_renderer_list_count(), 1);
    }

    #[test]
    fn empty_forward_opaque_keeps_clear_with_zero_draw_list_builds() {
        let lib = test_shader_library();
        let mut dev = FakeDevice::mobile_tbdr();
        let mut renderer = PbrRenderer::default();
        renderer.set_rg_capture_mode(RgCaptureMode::Live);

        let mut pass = make_test_pass(1, 401, false, false);
        mutate_objects(&mut pass, Vec::clear);
        let frame = Frame {
            number: 1,
            pbr_passes: vec![pass],
         ui_passes: Vec::new() };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let fwd = snap
            .passes
            .iter()
            .find(|p| p.name == "ForwardOpaque")
            .unwrap();
        let trn = snap
            .passes
            .iter()
            .find(|p| p.name == "Transparent")
            .unwrap();
        assert!(
            !fwd.is_culled,
            "ForwardOpaque (KeepPassIfEmpty) must stay alive to preserve WriteClear"
        );
        assert!(trn.is_culled);
        assert_eq!(
            renderer.last_compiled_renderer_list_count(),
            0,
            "empty scene must compile zero RendererLists"
        );
    }

    #[test]
    fn shadow_atlas_skips_when_static_clears_when_emptied_and_culls_when_already_clean() {
        use crate::fileloader::cooked::{LightData, LightKind};
        use crate::render::pbr::PbrLight;

        let lib = test_shader_library();
        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        renderer.set_rg_capture_mode(RgCaptureMode::Live);

        let make_sun = |yaw: f32| PbrLight {
            model: Mat4::from_rotation_y(yaw) * Mat4::from_rotation_x(-0.8),
            data: LightData {
                kind: LightKind::Directional,
                color: [1.0, 1.0, 1.0],
                intensity: 3.0,
                range: 50.0,
                inner_cone: 0.4,
                outer_cone: 0.6,
                cast_shadow: true,
                shadow_bias: 0.002,
                source_radius: 0.0,
                rect_size: [1.0, 1.0],
                baked_diffuse: 0.0,
                flicker: 0.0,
            },
        };

        // Frame 1: shadow caster present -> ShadowMap executes and builds ShadowTile_0.
        let mut pass = make_test_pass(1, 402, false, false);
        mutate_objects(&mut pass, |objs| objs[0].cast_shadow = true);
        pass.lights.push(make_sun(0.2));
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass.clone()],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        let snap1 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let sm1 = snap1.passes.iter().find(|p| p.name == "ShadowMap").unwrap();
        assert!(!sm1.is_culled);
        assert_eq!(renderer.last_compiled_renderer_list_count(), 2); // ShadowTile_0 + ForwardOpaque

        // Frame 2: static unchanged scene -> ShadowMap skipped entirely (no shadow coarse cull).
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 2,
                    pbr_passes: vec![pass.clone()],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        let snap2 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        assert!(!snap2.passes.iter().any(|p| p.name == "ShadowMap"));
        assert_eq!(renderer.last_compiled_renderer_list_count(), 1); // ForwardOpaque only

        // Frame 3: casters removed -> ShadowMap clears stale shadows (KeepPassIfEmpty) with 0 shadow builds.
        mutate_objects(&mut pass, |objs| objs[0].cast_shadow = false);
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 3,
                    pbr_passes: vec![pass.clone()],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        let snap3 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let sm3 = snap3.passes.iter().find(|p| p.name == "ShadowMap").unwrap();
        assert!(!sm3.is_culled);
        assert_eq!(renderer.last_compiled_renderer_list_count(), 1); // ForwardOpaque only (ShadowTile_0 empty)

        // Frame 4: sun rotates while atlas is already clean and 0 casters -> RG culls ShadowMap!
        pass.lights[0] = make_sun(0.9);
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 4,
                    pbr_passes: vec![pass],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        let snap4 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let sm4 = snap4.passes.iter().find(|p| p.name == "ShadowMap").unwrap();
        assert!(sm4.is_culled, "clean atlas with 0 shadow casters must cull ShadowMap");
    }

    #[test]
    fn shadow_map_with_opaque_and_mask_across_multiple_tiles_passes_strict_webgpu_validation() {
        use crate::fileloader::cooked::{LightData, LightKind};
        use crate::render::pbr::PbrLight;

        let mut lib = test_shader_library();
        // Match real shadow.wesl reflection: shadow_depth uses VERTEX only, shadow_mask uses VERTEX | FRAGMENT.
        let sd = lib.variants.iter_mut().find(|v| v.role == "shadow_depth").unwrap();
        sd.bindings[0].stages = vec![Stage::Vertex];
        sd.bindings[1].stages = vec![Stage::Vertex];

        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        let mut pass = make_test_pass(1, 601, false, false);
        mutate_objects(&mut pass, |objs| objs[0].cast_shadow = true);

        let mask_uid = AssetUid::deterministic("falx.test", "/mat/leaf_mask");
        let mut mask_mat = MaterialAsset::default_pbr();
        mask_mat.alpha_mode = AlphaMode::Mask;
        let mask_h = pass.assets.upsert_material(mask_uid, Arc::new(mask_mat));
        let mut mask_obj = pass.objects[0].clone();
        mask_obj.object_key = 2;
        mask_obj.model = Mat4::from_translation([0.3, 0.0, 0.2].into());
        mask_obj.world_center = [0.3, 0.0, 0.2];
        mask_obj.materials = vec![Some(mask_h)];
        mutate_objects(&mut pass, |objs| objs.push(mask_obj));

        // Directional sun + shadow-casting point light -> multi-tile ShadowMap (Tile 0 + 6 cube tiles).
        pass.lights.push(PbrLight {
            model: Mat4::from_rotation_x(-0.8),
            data: LightData {
                kind: LightKind::Directional,
                color: [1.0, 1.0, 1.0],
                intensity: 3.0,
                range: 50.0,
                inner_cone: 0.4,
                outer_cone: 0.6,
                cast_shadow: true,
                shadow_bias: 0.002,
                source_radius: 0.0,
                rect_size: [1.0, 1.0],
                baked_diffuse: 0.0,
                flicker: 0.0,
            },
        });
        pass.lights.push(PbrLight {
            model: Mat4::from_translation([0.0, 2.5, 0.0].into()),
            data: LightData {
                kind: LightKind::Point,
                color: [1.0, 0.8, 0.6],
                intensity: 5.0,
                range: 12.0,
                inner_cone: 0.4,
                outer_cone: 0.6,
                cast_shadow: true,
                shadow_bias: 0.002,
                source_radius: 0.0,
                rect_size: [1.0, 1.0],
                baked_diffuse: 0.0,
                flicker: 0.0,
            },
        });

        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        dev.validate_last_submission_bind_groups()
            .expect("multi-tile ShadowMap with opaque + mask casters must satisfy strict WebGPU bind-group rules");
    }

    #[test]
    fn forward_pass_handles_mixed_lit_and_custom_subset_group0_shader() {
        let mut lib = test_shader_library();
        let custom_shader_uid = AssetUid::deterministic("falx.shader", "/assets/shaders/subset");
        lib.shader_uids.insert(
            custom_shader_uid.to_canonical(),
            "assets/shaders/subset.shader.toml".into(),
        );
        let mk_stage = |kind: Stage| ShaderStage {
            kind,
            entry: "main".into(),
            artifact: ShaderArtifact::Wgsl("dummy.wgsl".into()),
            constants: Vec::new(),
            inputs: Vec::new(),
            workgroup_size: [0, 0, 0],
        };
        // Custom forward shader using only a subset of @group(0) (`view` only, no shadow_map/IBL).
        lib.variants.push(ShaderVariant {
            shader: "assets/shaders/subset.shader.toml".into(),
            pass: "forward".into(),
            role: "forward_opaque".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                Binding {
                    group: 0,
                    binding: 0,
                    name: "view".into(),
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex],
                    fields: Vec::new(),
                    minimum_size: Some(2880),
                },
                Binding {
                    group: 1,
                    binding: 0,
                    name: "material".into(),
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Fragment],
                    fields: Vec::new(),
                    minimum_size: Some(816),
                },
                Binding {
                    group: 2,
                    binding: 0,
                    name: "object".into(),
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex],
                    fields: Vec::new(),
                    minimum_size: Some(272),
                },
            ],
            stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
            cull: "back".into(),
            depth_write: true,
            blend: "opaque".into(),
        });

        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        let mut pass = make_test_pass(1, 602, false, false);
        let custom_mat_uid = AssetUid::deterministic("falx.test", "/mat/subset_custom");
        let mut custom_mat = MaterialAsset::default_pbr();
        custom_mat.shader = custom_shader_uid;
        let custom_mat_h = pass
            .assets
            .upsert_material(custom_mat_uid, Arc::new(custom_mat));
        let mut custom_obj = pass.objects[0].clone();
        custom_obj.object_key = 2;
        custom_obj.model = Mat4::from_translation([1.0, 0.0, 0.0].into());
        custom_obj.world_center = [1.0, 0.0, 0.0];
        custom_obj.materials = vec![Some(custom_mat_h)];
        mutate_objects(&mut pass, |objs| objs.push(custom_obj));

        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        dev.validate_last_submission_bind_groups()
            .expect("mixed lit + custom subset @group(0) forward shader must match each pipeline's Group 0 layout");
    }

    #[test]
    fn planar_depth_warms_double_sided_opaque_even_when_lens_appears_later() {
        let mut lib = storage_shader_library();
        // Minimal post passes needed when post_process.bloom = true.
        for role in ["post_bright", "post_down", "post_up"] {
            let mut v = lib
                .variants
                .iter()
                .find(|v| v.role == "post_color")
                .unwrap()
                .clone();
            v.role = role.into();
            v.pass = role.into();
            v.bindings.clear();
            lib.variants.push(v);
        }
        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        let mut pass = make_test_pass(1, 603, false, false);
        pass.post_process.bloom = true;

        // Object 0: double-sided opaque (appears BEFORE the lens, with NO mirrors in scene).
        let ds_uid = AssetUid::deterministic("falx.test", "/mat/double_sided_wall");
        let mut ds_mat = MaterialAsset::default_pbr();
        ds_mat.double_sided = true;
        let ds_h = pass.assets.upsert_material(ds_uid, Arc::new(ds_mat));
        mutate_objects(&mut pass, |objs| objs[0].materials = vec![Some(ds_h)]);

        // Object 1: refractive lens appearing AFTER object 0.
        let lens_uid = AssetUid::deterministic("falx.test", "/mat/lens");
        let mut lens_mat = MaterialAsset::default_pbr();
        lens_mat.alpha_mode = AlphaMode::Blend;
        lens_mat.transmission = Some(Transmission {
            amount: 0.9,
            ior: 1.5,
            thickness: 0.1,
            attenuation_distance: 10.0,
            lens_radius: 0.5,
            dispersion: 0.01,
        });
        let lens_h = pass.assets.upsert_material(lens_uid, Arc::new(lens_mat));
        let mut lens_obj = pass.objects[0].clone();
        lens_obj.object_key = 2;
        lens_obj.model = Mat4::from_translation([0.0, 0.0, 1.0].into());
        lens_obj.world_center = [0.0, 0.0, 1.0];
        lens_obj.materials = vec![Some(lens_h)];
        mutate_objects(&mut pass, |objs| objs.push(lens_obj));

        let shaders = PbrShaders::web(&lib);
        renderer
            .draw(
                &mut dev,
                shaders,
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass],
                 ui_passes: Vec::new() },
            )
            .unwrap();

        let ds_planar_depth_key = ShaderIndex::build(&lib)
            .resolve_pass(
                builtin_uids::lit_shader(),
                crate::render::scene_draw::PassTag::PlanarDepth,
                false,
                AlphaMode::Opaque,
                true,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            lib.variants[ds_planar_depth_key.variant].role,
            "pre_depth_planar_opaque"
        );
        assert!(
            renderer.pipeline_cache.contains_key(&ds_planar_depth_key),
            "double-sided PlanarDepth PSO must be prewarmed even when the refractive lens appears later in pass.objects"
        );
    }

    fn storage_shader_library() -> ShaderLibrary {
        let mut lib = ShaderLibrary::default();
        lib.sources.insert("dummy.wgsl".into(), "".into());
        let mk_stage = |kind: Stage| ShaderStage {
            kind,
            entry: "main".into(),
            artifact: ShaderArtifact::Wgsl("dummy.wgsl".into()),
            constants: Vec::new(),
            inputs: Vec::new(),
            workgroup_size: [0, 0, 0],
        };
        let mk_binding = |group: u32, binding: u32, name: &str, kind: BindingKind| Binding {
            group,
            binding,
            name: name.into(),
            kind,
            stages: vec![Stage::Vertex, Stage::Fragment],
            fields: Vec::new(),
            minimum_size: None,
        };
        let ro_storage = BindingKind::Storage { read_only: true };

        for use_mask in [false, true] {
            let mut vals = BTreeMap::new();
            vals.insert("USE_ALPHA_MASK".into(), VariantValue::Bool(use_mask));
            lib.variants.push(ShaderVariant {
                shader: "engine/lit.shader.toml".into(),
                pass: "forward".into(),
                role: "forward_opaque".into(),
                values: vals,
                property_bindings: BTreeMap::new(),
                bindings: vec![
                    mk_binding(0, 0, "view", BindingKind::Uniform),
                    mk_binding(0, 1, "shadow_map", BindingKind::DepthTexture2D),
                    mk_binding(0, 2, "shadow_sampler", BindingKind::ComparisonSampler),
                    mk_binding(0, 3, "irradiance_map", BindingKind::TextureCube),
                    mk_binding(0, 4, "prefilter_map", BindingKind::TextureCube),
                    mk_binding(0, 5, "brdf_lut", BindingKind::Texture2D),
                    mk_binding(0, 6, "ibl_sampler", BindingKind::Sampler),
                    mk_binding(0, 7, "screen_ao", BindingKind::Texture2D),
                    mk_binding(0, 8, "reflection_depth", BindingKind::DepthTexture2D),
                    mk_binding(0, 9, "reflection_velocity", BindingKind::Texture2D),
                    mk_binding(0, 10, "reflection_history", BindingKind::Texture2D),
                    mk_binding(1, 0, "materials", ro_storage),
                    mk_binding(1, 1, "base_color_texture", BindingKind::Texture2D),
                    mk_binding(1, 2, "normal_texture", BindingKind::Texture2D),
                    mk_binding(1, 3, "mr_texture", BindingKind::Texture2D),
                    mk_binding(1, 4, "occlusion_texture", BindingKind::Texture2D),
                    mk_binding(1, 5, "emissive_texture", BindingKind::Texture2D),
                    mk_binding(1, 6, "detail_texture", BindingKind::Texture2D),
                    mk_binding(1, 7, "base_color_sampler", BindingKind::Sampler),
                    mk_binding(1, 8, "layer_texels", ro_storage),
                    mk_binding(2, 0, "objects", ro_storage),
                    mk_binding(2, 1, "lightmap", BindingKind::Texture2D),
                    mk_binding(2, 2, "planar_color", BindingKind::Texture2D),
                ],
                stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
                cull: "back".into(),
                depth_write: true,
                blend: "opaque".into(),
            });
        }
        lib.variants.push(ShaderVariant {
            shader: "engine/skybox.shader.toml".into(),
            pass: "skybox".into(),
            role: "skybox".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                mk_binding(0, 0, "sky", BindingKind::Uniform),
                mk_binding(0, 1, "skybox_map", BindingKind::TextureCube),
                mk_binding(0, 2, "skybox_sampler", BindingKind::Sampler),
            ],
            stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
            cull: "none".into(),
            depth_write: false,
            blend: "opaque".into(),
        });
        lib.variants.push(ShaderVariant {
            shader: "engine/opaque_snapshot.shader.toml".into(),
            pass: "opaque_snapshot".into(),
            role: "opaque_snapshot".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                mk_binding(0, 0, "src", BindingKind::Texture2D),
                mk_binding(0, 1, "depth_tex", BindingKind::DepthTexture2D),
            ],
            stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
            cull: "none".into(),
            depth_write: false,
            blend: "opaque".into(),
        });
        for srgb in [false, true] {
            let mut vals = BTreeMap::new();
            vals.insert("OUTPUT_SRGB".into(), VariantValue::Bool(srgb));
            lib.variants.push(ShaderVariant {
                shader: "engine/tone_map.shader.toml".into(),
                pass: "tone_map".into(),
                role: "tone_map".into(),
                values: vals,
                property_bindings: BTreeMap::new(),
                bindings: vec![mk_binding(0, 0, "scene_color", BindingKind::Texture2D)],
                stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
                cull: "none".into(),
                depth_write: false,
                blend: "opaque".into(),
            });
        }
        lib.variants.push(ShaderVariant {
            shader: "engine/shadow.shader.toml".into(),
            pass: "shadow_depth".into(),
            role: "shadow_depth".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                mk_binding(0, 0, "shadow", BindingKind::Uniform),
                mk_binding(2, 0, "objects", ro_storage),
            ],
            stages: vec![mk_stage(Stage::Vertex)],
            cull: "back".into(),
            depth_write: true,
            blend: "opaque".into(),
        });
        lib.variants.push(ShaderVariant {
            shader: "engine/shadow.shader.toml".into(),
            pass: "shadow_mask".into(),
            role: "shadow_mask".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                mk_binding(0, 0, "shadow", BindingKind::Uniform),
                mk_binding(1, 0, "materials", ro_storage),
                mk_binding(1, 1, "albedo", BindingKind::Texture2D),
                mk_binding(1, 2, "linear_sampler", BindingKind::Sampler),
                mk_binding(2, 0, "objects", ro_storage),
            ],
            stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
            cull: "back".into(),
            depth_write: true,
            blend: "opaque".into(),
        });
        for (role, has_frag, has_mat) in [
            ("pre_depth_opaque", false, false),
            ("pre_depth_mask", true, true),
            ("pre_depth_planar_opaque", true, false),
            ("pre_depth_planar_mask", true, true),
            ("velocity_opaque", true, false),
            ("velocity_mask", true, true),
        ] {
            let mut bindings = vec![mk_binding(0, 0, "geometry", BindingKind::Uniform)];
            if has_mat {
                bindings.push(mk_binding(1, 0, "materials", ro_storage));
                bindings.push(mk_binding(1, 1, "albedo", BindingKind::Texture2D));
                bindings.push(mk_binding(1, 2, "linear_sampler", BindingKind::Sampler));
            }
            bindings.push(mk_binding(2, 0, "objects", ro_storage));
            let stages = if has_frag {
                vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)]
            } else {
                vec![mk_stage(Stage::Vertex)]
            };
            lib.variants.push(ShaderVariant {
                shader: "engine/velocity.shader.toml".into(),
                pass: role.into(),
                role: role.into(),
                values: BTreeMap::new(),
                property_bindings: BTreeMap::new(),
                bindings,
                stages,
                cull: "back".into(),
                depth_write: true,
                blend: "opaque".into(),
            });
        }
        for role in [
            "post_ao",
            "post_denoise",
            "post_taa",
            "post_color",
            "post_final",
        ] {
            lib.variants.push(ShaderVariant {
                shader: "engine/post.shader.toml".into(),
                pass: role.into(),
                role: role.into(),
                values: BTreeMap::new(),
                property_bindings: BTreeMap::new(),
                bindings: Vec::new(),
                stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
                cull: "none".into(),
                depth_write: false,
                blend: "opaque".into(),
            });
        }
        lib.shader_uids.insert(
            builtin_uids::lit_shader().to_canonical(),
            "engine/lit.shader.toml".into(),
        );
        lib
    }

    fn find_pass_commands<'a>(
        commands: &'a [gpu::Command],
        needle: &str,
    ) -> Vec<&'a gpu::RenderCommand> {
        let mut out = Vec::new();
        for cmd in commands {
            if let gpu::Command::Render { label, commands, .. } = cmd
                && label.contains(needle)
            {
                out.extend(commands.iter());
            }
        }
        out
    }

    #[test]
    fn srp_batcher_shares_pipeline_layout_and_binds_group0_once_across_variants_and_subset_shader() {
        let mut lib = storage_shader_library();
        let subset_uid = AssetUid::deterministic("falx.shader", "/assets/shaders/subset_storage");
        lib.shader_uids.insert(
            subset_uid.to_canonical(),
            "assets/shaders/subset_storage.shader.toml".into(),
        );
        let mk_stage = |kind: Stage| ShaderStage {
            kind,
            entry: "main".into(),
            artifact: ShaderArtifact::Wgsl("dummy.wgsl".into()),
            constants: Vec::new(),
            inputs: Vec::new(),
            workgroup_size: [0, 0, 0],
        };
        let ro_storage = BindingKind::Storage { read_only: true };
        lib.variants.push(ShaderVariant {
            shader: "assets/shaders/subset_storage.shader.toml".into(),
            pass: "forward".into(),
            role: "forward_opaque".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                Binding {
                    group: 0,
                    binding: 0,
                    name: "view".into(),
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex],
                    fields: Vec::new(),
                    minimum_size: Some(2880),
                },
                Binding {
                    group: 1,
                    binding: 0,
                    name: "materials".into(),
                    kind: ro_storage,
                    stages: vec![Stage::Fragment],
                    fields: Vec::new(),
                    minimum_size: None,
                },
                Binding {
                    group: 2,
                    binding: 0,
                    name: "objects".into(),
                    kind: ro_storage,
                    stages: vec![Stage::Vertex],
                    fields: Vec::new(),
                    minimum_size: None,
                },
            ],
            stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
            cull: "back".into(),
            depth_write: true,
            blend: "opaque".into(),
        });

        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        renderer.set_immediate_mode(true);
        let mut pass = make_test_pass(1, 701, false, false);
        let base_obj = pass.objects[0].clone();

        // Frame 1: single-sided opaque only -> record baseline pipeline_layout_count.
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass.clone()],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        let base_pl_count = dev.pipeline_layout_count();

        // Frame 2: add double-sided opaque, alpha-mask, alpha-blend, and custom subset @group(0) shader.
        let mk_mat = |name: &str, alpha: AlphaMode, ds: bool, shader: AssetUid| {
            let uid = AssetUid::deterministic("falx.test", name);
            let mut m = MaterialAsset::default_pbr();
            m.alpha_mode = alpha;
            m.double_sided = ds;
            m.shader = shader;
            pass.assets.upsert_material(uid, Arc::new(m))
        };
        let ds_h = mk_mat("/mat/ds", AlphaMode::Opaque, true, builtin_uids::lit_shader());
        let mask_h = mk_mat("/mat/mask", AlphaMode::Mask, false, builtin_uids::lit_shader());
        let blend_h = mk_mat("/mat/blend", AlphaMode::Blend, false, builtin_uids::lit_shader());
        let subset_h = mk_mat("/mat/subset", AlphaMode::Opaque, false, subset_uid);

        for (idx, (mat_h, x)) in [(ds_h, 0.5_f32), (mask_h, -0.5), (blend_h, 0.0), (subset_h, 1.0)]
            .into_iter()
            .enumerate()
        {
            let mut o = base_obj.clone();
            o.object_key = 10 + idx as u64;
            o.model = Mat4::from_translation([x, 0.0, 0.0].into());
            o.world_center = [x, 0.0, 0.0];
            o.materials = vec![Some(mat_h)];
            mutate_objects(&mut pass, |objs| objs.push(o));
        }

        let pass_for_ao = pass.clone();
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 2,
                    pbr_passes: vec![pass],
                 ui_passes: Vec::new() },
            )
            .unwrap();

        dev.validate_last_submission_bind_groups()
            .expect("all lit variants + custom subset @group(0) shader must validate cleanly");
        assert_eq!(
            dev.pipeline_layout_count(),
            base_pl_count,
            "double-sided, alpha-mask, alpha-blend, and subset Storage forward PSOs must reuse the exact same Canonical PipelineLayout"
        );

        let cmds = dev.last_submission_commands();
        let fwd_cmds = find_pass_commands(&cmds, "ForwardOpaque");
        let g0_binds = fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(0, _, _)))
            .count();
        let fwd_draws = fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::DrawIndexed(_, _, _)))
            .count();
        assert_eq!(fwd_draws, 4, "ForwardOpaque must draw all 4 opaque/mask/ds/subset objects");
        assert_eq!(
            g0_binds, 1,
            "ForwardOpaque must bind Canonical @group(0) strictly once even with mixed custom subset shader"
        );
        let trn_cmds = find_pass_commands(&cmds, "Transparent");
        let trn_g0_binds = trn_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(0, _, _)))
            .count();
        assert_eq!(trn_g0_binds, 1, "Transparent must bind Canonical @group(0) strictly once");
        drop(cmds);

        // Frame 3: enable AO so ForwardOpaque compiles `reuse_depth = true` PSOs -> must share
        // the exact same `pipeline_layout_id` as `reuse_depth = false`, double-sided, blend, mask,
        // and custom subset forward PSOs!
        let mut pass_ao = pass_for_ao;
        pass_ao.post_process.ao = true;
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 3,
                    pbr_passes: vec![pass_ao],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        dev.validate_last_submission_bind_groups().unwrap();

        use crate::rhi::gpu::Device as _;
        let primary_fmt = primary_scene_color_format(&dev.capabilities());
        let idx = ShaderIndex::build(&lib);
        let with_primary = |mut k: crate::render::features::PipelineKey| {
            k.color = Some(primary_fmt);
            k
        };
        let k_opaque = with_primary(
            idx.forward(builtin_uids::lit_shader(), false, AlphaMode::Opaque, false, false)
                .unwrap(),
        );
        let k_reuse = crate::render::features::PipelineKey {
            reuse_depth: true,
            ..k_opaque
        };
        let k_ds = with_primary(
            idx.forward(builtin_uids::lit_shader(), false, AlphaMode::Opaque, true, false)
                .unwrap(),
        );
        let k_mask = with_primary(
            idx.forward(builtin_uids::lit_shader(), false, AlphaMode::Mask, false, false)
                .unwrap(),
        );
        let k_blend = with_primary(
            idx.forward(builtin_uids::lit_shader(), false, AlphaMode::Blend, false, false)
                .unwrap(),
        );
        let k_subset = with_primary(
            idx.forward(subset_uid, false, AlphaMode::Opaque, false, false)
                .unwrap(),
        );
        let shared_layout_id = renderer.pipeline_cache[&k_opaque].pipeline_layout_id;
        for (name, key) in [
            ("reuse_depth", k_reuse),
            ("double_sided", k_ds),
            ("alpha_mask", k_mask),
            ("alpha_blend", k_blend),
            ("custom_subset_group0", k_subset),
        ] {
            assert_eq!(
                renderer.pipeline_cache[&key].pipeline_layout_id, shared_layout_id,
                "{name} PSO must share the exact same Canonical PipelineLayout ID"
            );
        }
    }

    #[test]
    fn static_scene_uploads_zero_object_and_material_storage_and_dirty_object_uploads_one_slot() {
        let lib = storage_shader_library();
        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        let mut pass = make_test_pass(1, 702, false, false);
        for i in 1..3u64 {
            let mut o = pass.objects[0].clone();
            o.object_key = i + 1;
            o.model = Mat4::from_translation([i as f32 * 0.4, 0.0, 0.0].into());
            o.world_center = [i as f32 * 0.4, 0.0, 0.0];
            mutate_objects(&mut pass, |objs| objs.push(o));
        }

        // Frame 1: initial upload of 3 objects + material storage.
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass.clone()],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        dev.validate_last_submission_bind_groups().unwrap();

        // Frame 2: completely static scene -> 0 PersistentObjectStorage & 0 MaterialStorageBuffer uploads.
        dev.clear_buffer_uploads();
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 2,
                    pbr_passes: vec![pass.clone()],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        let uploads_f2 = dev.buffer_uploads.borrow();
        let obj_uploads_f2: Vec<_> = uploads_f2
            .iter()
            .filter(|(label, _, _)| label == "FalxSceneObjectStorage")
            .collect();
        let mat_uploads_f2: Vec<_> = uploads_f2
            .iter()
            .filter(|(label, _, _)| label == "FalxMaterialStorage")
            .collect();
        assert_eq!(obj_uploads_f2.len(), 0, "static frame 2 must perform 0 object storage uploads");
        assert_eq!(mat_uploads_f2.len(), 0, "static frame 2 must perform 0 material storage uploads");
        drop(uploads_f2);

        // Frame 3: move strictly 1 object -> 1 upload of 272 bytes on FalxSceneObjectStorage.
        dev.clear_buffer_uploads();
        mutate_objects(&mut pass, |objs| {
            objs[1].model = Mat4::from_translation([0.9, 0.2, 0.0].into());
            objs[1].world_center = [0.9, 0.2, 0.0];
        });
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 3,
                    pbr_passes: vec![pass],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        let uploads_f3 = dev.buffer_uploads.borrow();
        let obj_uploads_f3: Vec<_> = uploads_f3
            .iter()
            .filter(|(label, _, _)| label == "FalxSceneObjectStorage")
            .collect();
        assert_eq!(
            obj_uploads_f3.len(),
            1,
            "moving 1 object must trigger strictly 1 dirty-range upload"
        );
        assert_eq!(
            obj_uploads_f3[0].2,
            crate::render::scene_draw::OBJECT_UNIFORM_BYTES,
            "moving 1 object must upload strictly 1 slot (272 bytes)"
        );
    }

    #[test]
    fn three_distinct_untextured_pbr_materials_batch_into_single_pso_and_single_bind_groups() {
        let lib = storage_shader_library();
        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        renderer.set_immediate_mode(true);
        let mut pass = make_test_pass(1, 703, false, false);
        let template = pass.objects[0].clone();
        let mut objs = Vec::new();
        for i in 0..3u32 {
            let uid = AssetUid::deterministic("falx.test", &format!("/mat/untextured_{i}"));
            let mut m = MaterialAsset::default_pbr();
            m.base_color = [0.2 * (i + 1) as f32, 0.4, 0.8, 1.0];
            m.roughness = 0.25 * (i + 1) as f32;
            let h = pass.assets.upsert_material(uid, Arc::new(m));
            let mut o = template.clone();
            o.object_key = 100 + i as u64;
            o.model = Mat4::from_translation([i as f32 * 0.2, 0.0, 0.0].into());
            o.world_center = [i as f32 * 0.2, 0.0, 0.0];
            o.materials = vec![Some(h)];
            objs.push(o);
        }
        pass.objects = Arc::from(objs);

        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        dev.validate_last_submission_bind_groups().unwrap();

        let cmds = dev.last_submission_commands();
        let fwd_cmds = find_pass_commands(&cmds, "ForwardOpaque");
        let pipes = fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Pipeline(_)))
            .count();
        let g0_binds = fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(0, _, _)))
            .count();
        let g1_binds = fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(1, _, _)))
            .count();
        let g2_binds = fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(2, _, offsets) if offsets.is_empty()))
            .count();
        let vb1_binds = fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::VertexBuffer(1, _, _)))
            .count();
        let draw_instances: Vec<_> = fwd_cmds
            .iter()
            .filter_map(|c| match c {
                gpu::RenderCommand::DrawIndexed(_, _, inst) => Some(inst.clone()),
                _ => None,
            })
            .collect();

        assert_eq!(pipes, 1, "3 untextured PBR materials must share 1 PSO");
        assert_eq!(g0_binds, 1, "ForwardOpaque must bind Canonical @group(0) strictly once");
        assert_eq!(g1_binds, 1, "3 untextured PBR materials must share 1 @group(1) BindGroup");
        assert_eq!(g2_binds, 1, "3 objects must share 1 @group(2) Storage BindGroup with 0 dynamic offsets");
        assert_eq!(vb1_binds, 1, "Slot 1 DrawInstanceBuffer must bind strictly once");
        assert_eq!(draw_instances, vec![0..1, 1..2, 2..3]);
    }

    #[test]
    fn mixed_storage_and_legacy_uniform_custom_shader_pass_validation_and_pure_storage_skips_slab() {
        let mut lib = storage_shader_library();
        let mut dev_pure = FakeDevice::default_wgpu_like();
        let mut renderer_pure = PbrRenderer::default();
        let pure_pass = make_test_pass(1, 704, false, false);
        renderer_pure
            .draw(
                &mut dev_pure,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pure_pass],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        dev_pure.validate_last_submission_bind_groups().unwrap();
        assert!(
            !dev_pure
                .created_buffers
                .borrow()
                .iter()
                .any(|(label, _, _)| label == "FalxObjectUniformSlab"),
            "pure Storage scene must allocate 0 FalxObjectUniformSlab buffers"
        );

        // Now mix built-in Storage lit with an external legacy 3-group Uniform custom shader.
        let legacy_uid = AssetUid::deterministic("falx.shader", "/assets/shaders/legacy_custom");
        lib.shader_uids.insert(
            legacy_uid.to_canonical(),
            "assets/shaders/legacy_custom.shader.toml".into(),
        );
        let mk_stage = |kind: Stage| ShaderStage {
            kind,
            entry: "main".into(),
            artifact: ShaderArtifact::Wgsl("dummy.wgsl".into()),
            constants: Vec::new(),
            inputs: Vec::new(),
            workgroup_size: [0, 0, 0],
        };
        for use_tex in [false, true] {
            let mut vals = BTreeMap::new();
            vals.insert("USE_BASE_COLOR_TEXTURE".into(), VariantValue::Bool(use_tex));
            lib.variants.push(ShaderVariant {
                shader: "assets/shaders/legacy_custom.shader.toml".into(),
                pass: "forward".into(),
                role: "forward_opaque".into(),
                values: vals,
                property_bindings: BTreeMap::new(),
                bindings: vec![
                    Binding {
                        group: 0,
                        binding: 0,
                        name: "view".into(),
                        kind: BindingKind::Uniform,
                        stages: vec![Stage::Vertex, Stage::Fragment],
                        fields: Vec::new(),
                        minimum_size: Some(2880),
                    },
                    Binding {
                        group: 1,
                        binding: 0,
                        name: "material".into(),
                        kind: BindingKind::Uniform,
                        stages: vec![Stage::Fragment],
                        fields: Vec::new(),
                        minimum_size: Some(816),
                    },
                    Binding {
                        group: 2,
                        binding: 0,
                        name: "object".into(),
                        kind: BindingKind::Uniform,
                        stages: vec![Stage::Vertex],
                        fields: Vec::new(),
                        minimum_size: Some(272),
                    },
                ],
                stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
                cull: "back".into(),
                depth_write: true,
                blend: "opaque".into(),
            });
        }

        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();
        let mut pass = make_test_pass(1, 705, false, false);
        let legacy_mat_uid = AssetUid::deterministic("falx.test", "/mat/legacy_uniform");
        let mut legacy_mat = MaterialAsset::default_pbr();
        legacy_mat.shader = legacy_uid;
        let legacy_mat_h = pass
            .assets
            .upsert_material(legacy_mat_uid, Arc::new(legacy_mat));
        let mut legacy_obj = pass.objects[0].clone();
        legacy_obj.object_key = 202;
        legacy_obj.model = Mat4::from_translation([0.8, 0.0, 0.0].into());
        legacy_obj.world_center = [0.8, 0.0, 0.0];
        legacy_obj.materials = vec![Some(legacy_mat_h)];
        mutate_objects(&mut pass, |objs| objs.push(legacy_obj));

        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        dev.validate_last_submission_bind_groups()
            .expect("mixed Storage lit + legacy 3-group Uniform custom shader must validate cleanly");
        let cmds = dev.last_submission_commands();
        let fwd_cmds = find_pass_commands(&cmds, "ForwardOpaque");
        let draw_count = fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::DrawIndexed(_, _, _)))
            .count();
        assert_eq!(draw_count, 2, "both Storage and LegacyUniform draws must submit");
    }

    #[test]
    fn cold_pipeline_sort_ids_are_independent_of_warmup_iteration_order() {
        let lib = storage_shader_library();
        let device = FakeDevice::default_wgpu_like();
        let empty = gpu::Device::bind_group_layout(&device, &[]).unwrap();
        let index = ShaderIndex::build(&lib);
        let forward = |alpha, both| {
            index
                .forward(builtin_uids::lit_shader(), true, alpha, both, false)
                .unwrap()
        };
        let keys = [
            forward(AlphaMode::Opaque, false),
            forward(AlphaMode::Opaque, true),
            forward(AlphaMode::Mask, false),
            index.planar_depth_key().unwrap(),
        ];
        let warm = |order| {
            let mut cache = PipelineCache::new();
            cache
                .warm_keys(&device, PbrShaders::web(&lib), order, &empty, false)
                .unwrap();
            keys.map(|k| cache[&k].pso_sort_id)
        };
        let mut reversed = keys;
        reversed.reverse();
        assert_eq!(warm(keys), warm(reversed));
        // Defer the first key only. Later keys should start immediately without
        // changing any of the eventual sort IDs.
        let mut pending = PipelineCache::new();
        device.hold_next_pipeline.set(true);
        let passes_ready = pending.warm_keys(&device, PbrShaders::web(&lib), reversed, &empty, true).unwrap();
        assert!(!passes_ready || !pending.all_draws_ready());
        assert_eq!(pending.len(), keys.len() - 1);
        assert!(pending.warm_keys(&device, PbrShaders::web(&lib), keys, &empty, true).unwrap());
        assert_eq!(keys.map(|k| pending[&k].pso_sort_id), warm(keys));

        let mut partial = PipelineCache::new();
        device.hold_next_pipeline.set(true);
        let shaders = PbrShaders::web(&lib);
        assert!(partial.warm_keys(&device, shaders, [keys[0]], &empty, true).unwrap());
        assert!(partial.prepare_draw(&device, shaders, keys[0], &empty).unwrap().is_none());
        assert!(!partial.all_draws_ready());
        assert!(partial.warm_keys(&device, shaders, [keys[0]], &empty, true).unwrap());
        assert!(partial.all_draws_ready());
    }

    #[test]
    fn planar_prepass_clips_without_shadow_shaders_and_falls_back_for_old_libraries() {
        let mut pass = make_test_pass(1, 707, false, false);
        pass.camera.eye = [0., 0., 3.];
        pass.camera.look_at = [0.; 3];
        let mut foliage = MaterialAsset::default_pbr();
        foliage.alpha_mode = AlphaMode::Mask;
        let uid = AssetUid::deterministic("falx.test", "/mat/planar_foliage");
        let handle = pass.assets.upsert_material(uid, Arc::new(foliage));
        mutate_objects(&mut pass, |objs| {
            let mut masked = objs[0].clone();
            masked.object_key = 304;
            masked.model = Mat4::from_translation([0., 0., 1.].into());
            masked.world_center = [0., 0., 1.];
            masked.materials = vec![Some(handle)];
            objs[0].reflection_plane = Some([0., 0., 1., -0.5]);
            objs.push(masked);
        });
        let frame = Frame {
            number: 1,
            pbr_passes: vec![pass],
         ui_passes: Vec::new() };
        for clipped in [true, false] {
            let mut lib = storage_shader_library();
            let missing = if clipped {
                "shadow_"
            } else {
                "pre_depth_planar_"
            };
            lib.variants.retain(|v| !v.role.starts_with(missing));
            let index = ShaderIndex::build(&lib);
            assert_eq!(index.planar_depth_key().is_some(), clipped);
            let mut dev = FakeDevice::default_wgpu_like();
            let mut renderer = PbrRenderer::default();
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap();
            dev.validate_last_submission_bind_groups().unwrap();
            let commands = dev.last_submission_commands();
            let depth = find_pass_commands(&commands, "PlanarDepth_0");
            let color = find_pass_commands(&commands, "PlanarOpaque_0");
            assert!(!color.is_empty());
            if clipped {
                let count = |slot| {
                    depth
                        .iter()
                        .filter(|c| {
                            matches!(
                                c, gpu::RenderCommand::Binding(g, _, _) if *g == slot
                            )
                        })
                        .count()
                };
                assert_eq!((count(0), count(1), count(2)), (1, 2, 1));
                assert_eq!(
                    depth
                        .iter()
                        .filter(|c| matches!(c, gpu::RenderCommand::DrawIndexed(_, _, _)))
                        .count(),
                    2
                );
            } else {
                assert!(depth.is_empty());
                let legacy = index
                    .forward(
                        builtin_uids::lit_shader(),
                        false,
                        AlphaMode::Opaque,
                        false,
                        true,
                    )
                    .unwrap();
                assert_eq!(
                    lib.variants[legacy.variant].values["USE_ALPHA_MASK"],
                    VariantValue::Bool(true)
                );
            }
        }
    }

    #[test]
    fn prepass_and_velocity_bind_empty_group1_for_opaque_and_cutout_for_mask() {
        let lib = storage_shader_library();
        let mut dev = FakeDevice::default_wgpu_like();
        let mut renderer = PbrRenderer::default();

        let mut pass = make_test_pass(1, 706, false, false);
        pass.post_process.taa = true; // triggers PrePassVelocity
        let mask_uid = AssetUid::deterministic("falx.test", "/mat/foliage_prepass");
        let mut mask_mat = MaterialAsset::default_pbr();
        mask_mat.alpha_mode = AlphaMode::Mask;
        let mask_h = pass.assets.upsert_material(mask_uid, Arc::new(mask_mat));
        let mut mask_obj = pass.objects[0].clone();
        mask_obj.object_key = 303;
        mask_obj.model = Mat4::from_translation([0.4, 0.0, 0.0].into());
        mask_obj.world_center = [0.4, 0.0, 0.0];
        mask_obj.materials = vec![Some(mask_h)];
        mutate_objects(&mut pass, |objs| objs.push(mask_obj));

        let pass_ao_clone = pass.clone();
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        dev.validate_last_submission_bind_groups()
            .expect("PrePassVelocity with opaque + mask must satisfy strict WebGPU bind-group rules");

        let cmds = dev.last_submission_commands();
        let vel_cmds = find_pass_commands(&cmds, "PrePassVelocity");
        let g0_binds = vel_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(0, _, _)))
            .count();
        let g1_binds = vel_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(1, _, _)))
            .count();
        let g2_binds = vel_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(2, _, _)))
            .count();
        let draws = vel_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::DrawIndexed(_, _, _)))
            .count();
        assert_eq!(draws, 2, "PrePassVelocity must draw both opaque and mask objects");
        assert_eq!(g0_binds, 1, "PrePassVelocity must bind @group(0) once");
        assert_eq!(
            g1_binds, 2,
            "PrePassVelocity must bind empty @group(1) for opaque then cutout @group(1) for mask"
        );
        assert_eq!(g2_binds, 1, "PrePassVelocity opaque + mask must share 1 @group(2) Storage BindGroup");
        drop(cmds);

        // Also verify depth-only PrePassDepth (AO enabled, TAA disabled) uses empty @group(1)
        // for opaque (`pre_depth_opaque`) and cutout @group(1) for mask (`pre_depth_mask`).
        let mut pass_ao = pass_ao_clone;
        pass_ao.post_process.taa = false;
        pass_ao.post_process.ao = true;
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 2,
                    pbr_passes: vec![pass_ao],
                 ui_passes: Vec::new() },
            )
            .unwrap();
        dev.validate_last_submission_bind_groups()
            .expect("PrePassDepth with opaque + mask must satisfy strict WebGPU bind-group rules");
        let cmds2 = dev.last_submission_commands();
        let depth_cmds = find_pass_commands(&cmds2, "PrePassDepth");
        let depth_draws = depth_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::DrawIndexed(_, _, _)))
            .count();
        let depth_g1_binds = depth_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(1, _, _)))
            .count();
        let depth_g2_binds = depth_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(2, _, _)))
            .count();
        assert_eq!(depth_draws, 2);
        assert_eq!(depth_g1_binds, 2);
        assert_eq!(depth_g2_binds, 1);
    }

    #[test]
    fn ui_overlay_runs_after_tonemap_when_present_and_adds_zero_passes_when_empty() {
        use crate::ui::{UiDrawList, UiPass, UiQuadCmd};
        let mut dev = FakeDevice::default_wgpu_like();
        let mut lib = test_shader_library();
        let mk_stage = |kind: Stage| ShaderStage {
            kind,
            entry: "main".into(),
            artifact: ShaderArtifact::Wgsl("dummy.wgsl".into()),
            constants: Vec::new(),
            inputs: Vec::new(),
            workgroup_size: [0, 0, 0],
        };
        let mk_binding = |group: u32, binding: u32, name: &str, kind: BindingKind| Binding {
            group,
            binding,
            name: name.into(),
            kind,
            stages: vec![Stage::Vertex, Stage::Fragment],
            fields: Vec::new(),
            minimum_size: None,
        };
        for srgb in [false, true] {
            let mut vals = BTreeMap::new();
            vals.insert("OUTPUT_SRGB".into(), VariantValue::Bool(srgb));
            lib.variants.push(ShaderVariant {
                shader: "engine/ui.shader.toml".into(),
                pass: "ui".into(),
                role: "ui_2d".into(),
                values: vals,
                property_bindings: BTreeMap::new(),
                bindings: vec![
                    mk_binding(0, 0, "ui_batch", BindingKind::Uniform),
                    mk_binding(0, 1, "quads", BindingKind::Storage { read_only: true }),
                    mk_binding(0, 2, "ui_tex", BindingKind::Texture2D),
                    mk_binding(0, 3, "ui_sampler", BindingKind::Sampler),
                ],
                stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
                cull: "none".into(),
                depth_write: false,
                blend: "alpha".into(),
            });
        }

        let mut renderer = PbrRenderer::with_pipeline(PipelineKind::MainPbr);
        renderer.set_rg_capture_mode(RgCaptureMode::Live);
        let pass = make_test_pass(1, 500, false, false);
        let assets = pass.assets.clone();
        // Warm up frame 1 (shadow atlas) then measure steady-state frame 2 without UI.
        for n in 1..=2 {
            renderer
                .draw(
                    &mut dev,
                    PbrShaders::web(&lib),
                    &Frame {
                        number: n,
                        pbr_passes: vec![pass.clone()],
                        ui_passes: Vec::new(),
                    },
                )
                .unwrap();
        }
        let base_passes = renderer.last_pass_count();
        let snap_empty =
            RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        assert!(
            !snap_empty.passes.iter().any(|p| p.name.contains("UiOverlay")),
            "empty ui_passes must add zero UiOverlay passes"
        );

        let draw_list = Arc::new(UiDrawList {
            viewport_size: [640.0, 480.0],
            dpi_scale: 1.0,
            quads: vec![
                UiQuadCmd::solid([10.0, 10.0, 100.0, 40.0], [0.2, 0.4, 0.8, 1.0], None),
                UiQuadCmd::solid(
                    [20.0, 60.0, 80.0, 20.0],
                    [0.9, 0.2, 0.2, 1.0],
                    Some([0.0, 0.0, 200.0, 100.0]),
                ),
            ],
            atlas_id: 1,
            atlas_generation: 1,
            atlas_uploads: Vec::new(),
            atlas_full_pages: Vec::new(),
        });
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 3,
                    pbr_passes: vec![pass],
                    ui_passes: vec![UiPass {
                        target: TargetId(1),
                        draw_list,
                        assets,
                    }],
                },
            )
            .unwrap();
        dev.validate_last_submission_bind_groups()
            .expect("UiOverlay bind groups must satisfy strict WebGPU validation");
        assert_eq!(renderer.last_pass_count(), base_passes + 1);
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let mut executed: Vec<(u16, &str)> = snap
            .passes
            .iter()
            .filter_map(|p| p.exec_order.map(|ord| (ord, p.name.as_str())))
            .collect();
        executed.sort_by_key(|(ord, _)| *ord);
        let pass_names: Vec<&str> = executed.into_iter().map(|(_, n)| n).collect();
        let tone_idx = pass_names
            .iter()
            .position(|n| n.contains("ToneMap"))
            .expect("ToneMap pass present");
        let ui_idx = pass_names
            .iter()
            .position(|n| n.contains("UiOverlay"))
            .expect("UiOverlay pass present");
        assert!(
            ui_idx > tone_idx,
            "UiOverlay ({ui_idx}) must execute after ToneMap ({tone_idx}): {pass_names:?}"
        );
        // Verify GPU draw commands include both 2D UI scissor batches after ToneMap's fullscreen triangle.
        let cmds = dev.last_submission_commands();
        let ui_draws: usize = cmds
            .iter()
            .filter_map(|c| match c {
                gpu::Command::Render { commands, .. } => Some(
                    commands
                        .iter()
                        .filter(|rc| matches!(rc, gpu::RenderCommand::Draw(v, _) if *v == (0..6)))
                        .count(),
                ),
                _ => None,
            })
            .sum();
        assert_eq!(ui_draws, 2, "expected 2 scissor-separated UI quad batch draws");
    }
}
