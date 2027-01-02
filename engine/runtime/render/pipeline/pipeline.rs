//! High-level render pipelines (`MainPbrPipeline`, `PreviewPipeline`) and `PbrRenderer`
//! driving a single-frame RenderGraph v2 across all views in a `Frame`.
mod composition;
pub use composition::{FeatureExtensions, FeaturePoint};
pub mod main_pbr;
pub mod preview;

pub use main_pbr::MainPbrPipeline;
pub use preview::PreviewPipeline;

use crate::environment::render_params::{ViewLimits, ViewPostProcess};
use crate::foundation::{Error, Result, TargetId};
use crate::render::DebugViewMode;
use crate::render::draw_resources::DrawResources;
use crate::render::driven::{FrameReport, SubmissionMode, diagnostics::Capture};
use crate::render::features::{
    DEPTH, FrameGlobals, OFFSCREEN, PipelineExecEnv, SHADOW_DEPTH, SceneTextures, ViewBuildContext,
    ViewPreparedData, build_user_globals, builtin_system_shader_contracts, collect_lights, post,
    primary_scene_color_format, shadow, tiles::LightingPath, ui,
};
#[cfg(test)]
use crate::render::features::{SCENE_COLOR, pack_user_globals};
use crate::render::graph::{RenderGraphCache, ResourceStateFlags, RgCaptureMode, RgTextureDesc};
use crate::render::resource::GpuResourceCache;
use crate::render::scene_draw::{
    DEFAULT_OBJECT_RETIRE_IDLE_FRAMES, ObjectStorageBindGroupCache, ParallelRunner,
    PersistentObjectStorage,
};
use crate::render::shader::{PbrShaders, PipelineCache, ShaderIndex};
use crate::render::view::{FrameQueue, FrameRendererLists};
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

type OffscreenOutputs = HashMap<TargetId, ([u32; 2], gfx::Texture, gfx::TextureView)>;

#[derive(Default)]
struct FrameSlot {
    retained: Option<crate::render::view::setup::retained::Retained>,
    submission: Option<gpu::SubmissionId>,
    offscreen_outputs: OffscreenOutputs,
    resources: DrawResources,
}

#[derive(Default)]
pub struct PbrRenderer {
    submission_mode: SubmissionMode,
    enable_hiz: bool,
    capture_depth: bool,
    depth_history: HashMap<u64, crate::render::driven::hiz::History>,
    clusters: crate::render::driven::clusters::ClusterOptions,
    selection: crate::render::driven::selection::Selection,
    capture: Capture,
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
    last_submitted_slot: Option<usize>,
    offscreen_scratch: OffscreenOutputs,
    last_prewarmed: bool,
    post_states: HashMap<u64, post::ViewPostState>,
    atlases: HashMap<u64, shadow::Atlas>,
    sun_cascades: shadow::CascadeSettings,
    pass_count: usize,
    last_rp_group_count: usize,
    last_compiled_renderer_list_count: usize,
    frame_counter: u64,
    // Advance once per frame so multiple views see the same phase.
    animation_seconds: f64,
    prev_animation_seconds: f64,
    warning: Option<&'static str>,
    pipeline_kind: PipelineKind,
    lighting_path: LightingPath,
    debug_view_mode: DebugViewMode,
    pub extensions: FeatureExtensions,
}

impl PbrRenderer {
    pub fn set_hiz(&mut self, on: bool) {
        if self.enable_hiz != on {
            self.enable_hiz = on;
            self.depth_history.clear();
        }
    }
    pub fn set_cluster_options(
        &mut self,
        options: crate::render::driven::clusters::ClusterOptions,
    ) {
        self.clusters = options;
        for atlas in self.atlases.values_mut() {
            atlas.needs_redraw = true;
        }
    }
    /// Returns false while a GPU-owned history needs an asynchronous handoff.
    pub fn set_submission_mode(&mut self, mode: SubmissionMode) -> bool {
        if mode == SubmissionMode::Cpu && self.selection.gpu.is_some() {
            return false;
        }
        if self.submission_mode != mode {
            self.depth_history.clear();
            self.submission_mode = mode;
            for atlas in self.atlases.values_mut() {
                atlas.needs_redraw = true;
            }
        }
        true
    }

    /// Holding &mut self excludes a newer submission while the copy is pending.
    pub async fn switch_submission_mode(
        &mut self,
        device: &dyn gpu::Device,
        mode: SubmissionMode,
    ) -> Result<()> {
        if !self.set_submission_mode(mode) {
            if self.device == Some(device.id()) {
                let history = self.selection.read(device).await?;
                self.selection.cpu = history;
                self.selection.gpu = None;
            } else {
                self.depth_history.clear();
                self.selection = Default::default();
            }
            self.set_submission_mode(mode);
        }
        Ok(())
    }

    /// Opt-in diagnostic copy after submission. Never part of the frame decision path.
    pub async fn submission_report(&self, device: &dyn gpu::Device) -> Result<FrameReport> {
        let mut report = self.capture.read(device).await?;
        report.lod_uploaded_bytes = self.selection.uploaded;
        report.animation_seconds = self.animation_seconds;
        let values = self.selection.read(device).await?;
        report.selections = self
            .selection
            .keys
            .iter()
            .copied()
            .zip(values.into_iter().map(|x| u8::try_from(x).ok()))
            .chain(
                self.selection
                    .compatibility
                    .iter()
                    .map(|(key, level)| (*key, *level)),
            )
            .collect();
        Ok(report)
    }

    /// Keep level zero for post-submit comparisons without enabling occlusion
    /// or affecting which geometry is submitted. A sampled prepass is required.
    pub fn set_depth_capture(&mut self, enabled: bool) {
        if self.capture_depth != enabled {
            self.depth_history.clear();
            self.capture_depth = enabled;
        }
    }

    /// Requires depth capture or Hi-Z on a sampled prepass. Returns level-zero
    /// and shadow atlas f32 bytes respectively.
    pub async fn submitted_depth_samples(
        &self,
        device: &dyn gpu::Device,
        view: u64,
    ) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        let Some(history) = self.depth_history.get(&view) else {
            return Ok(None);
        };
        crate::foundation::ensure(self.device == Some(device.id()), "renderer device mismatch")?;
        crate::render::driven::hiz::read_depth(
            device,
            history,
            self.atlases.get(&view),
            &self.shader_index,
            &self.pipeline_cache,
        )
        .await
        .map(Some)
    }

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

    /// Request 1 (legacy, default), 2 or 4 directional shadow levels. Distance
    /// is measured along the primary camera axis in metres. Overlap is a
    /// fraction of each interval, including the final fade to unshadowed.
    /// A legacy receiver or atlas limit may reduce the actual level count.
    pub fn set_sun_cascades(&mut self, count: u8, distance: f32, overlap: f32) -> Result<()> {
        if !matches!(count, 1 | 2 | 4)
            || !distance.is_finite()
            || distance <= 0.
            || !(0.0..=0.5).contains(&overlap)
        {
            return Err(Error("sun cascades require 1, 2 or 4 levels, positive finite distance and overlap in [0, 0.5]".into()));
        }
        let settings = shadow::CascadeSettings {
            count,
            distance,
            overlap,
            ..self.sun_cascades
        };
        if settings != self.sun_cascades {
            self.sun_cascades = settings;
            self.post_states.clear();
        }
        Ok(())
    }

    /// Directional shadow levels actually allocated by the last draw of this view.
    pub fn active_sun_cascades(&self, view_key: u64) -> u8 {
        self.atlases
            .get(&view_key)
            .map_or(0, shadow::Atlas::sun_levels)
    }

    pub fn set_debug_view_mode(&mut self, mode: DebugViewMode) {
        self.debug_view_mode = mode;
    }

    pub fn debug_view_mode(&self) -> DebugViewMode {
        self.debug_view_mode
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

    pub fn evict_gpu_asset(
        &mut self,
        kind: crate::fileloader::uid::ResourceKind,
        uid: crate::fileloader::uid::AssetUid,
    ) -> bool {
        self.cache.evict_uid(kind, uid)
    }

    pub fn advance_gpu_retire(&mut self, frame_id: u64) -> usize {
        self.frame_counter = self.frame_counter.max(frame_id);
        self.cache.advance_frame(frame_id)
    }

    pub fn drain_gpu_residency_events(&mut self) -> Vec<crate::residency::GpuResidencyEvent> {
        self.cache.drain_residency_events()
    }

    pub fn gpu_vram_bytes(&self) -> (u64, u64) {
        (
            self.cache.active_vram_bytes(),
            self.cache.retired_vram_bytes(),
        )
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

    pub fn preupload_mesh(
        &mut self,
        device: &dyn gpu::Device,
        assets: &crate::scene::AssetStore,
        uid: crate::fileloader::uid::AssetUid,
    ) -> Result<()> {
        self.cache.ensure_device(device)?;
        let handle = assets.mesh_handle(uid);
        let _ = self.cache.try_shared_mesh(device, assets, handle)?;
        Ok(())
    }

    /// Synchronizes GPU residency with `residency` layer decisions: enqueues retired evictions,
    /// advances the frame-safe retire queue, and pre-stages CPU-resident meshes/textures/IBLs to GPU.
    pub fn sync_gpu_residency(
        &mut self,
        device: &dyn gpu::Device,
        assets: Option<&crate::scene::AssetStore>,
        frame_id: u64,
        preuploads: &[(
            crate::fileloader::uid::AssetUid,
            crate::fileloader::uid::ResourceKind,
        )],
        evictions: &[(
            crate::fileloader::uid::AssetUid,
            crate::fileloader::uid::ResourceKind,
        )],
    ) -> Result<()> {
        self.cache.ensure_device(device)?;
        for &(uid, kind) in evictions {
            self.cache.evict_uid(kind, uid);
        }
        if let Some(store) = assets {
            for uid in store.drain_retired_dynamic_materials() {
                self.cache
                    .evict_uid(crate::fileloader::uid::ResourceKind::Material, uid);
            }
        }
        self.advance_gpu_retire(frame_id);
        if let Some(store) = assets {
            for &(uid, kind) in preuploads {
                use crate::fileloader::uid::ResourceKind;
                // The renderer may be consuming a queued frame after eviction.
                let Some(version) = store.resident_version(kind, uid) else {
                    continue;
                };
                let result = match kind {
                    ResourceKind::Mesh => self.preupload_mesh(device, store, uid),
                    ResourceKind::Texture => self.preupload_texture(device, store, uid),
                    ResourceKind::Ibl => self.preupload_ibl(device, store, uid),
                    _ => continue,
                };
                self.cache.finish_preupload(uid, kind, version, result);
            }
        }
        Ok(())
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

    fn ensure_shader_library(&mut self, shaders: PbrShaders<'_>) -> Result<()> {
        if !self.shader_index.ensure_library(shaders.library) {
            return Ok(());
        }
        self.last_prewarmed = false;
        if let Err(error) = self
            .shader_index
            .validate_present_contracts(shaders.library, &builtin_system_shader_contracts())
        {
            // ensure_library records the signature before validation. A retry
            // with the same library must still go through contract checks.
            self.shader_index.clear();
            return Err(error);
        }
        self.pipeline_cache.clear();
        self.cache.clear_material_bind_groups();
        // Caster keys do not include shader code (e.g. alpha clipping).
        self.atlases.clear();
        if self.sun_cascades.count > 1 {
            self.post_states.clear();
        }
        Ok(())
    }

    #[cfg(any(target_arch = "wasm32", feature = "native-editor"))]
    pub(crate) fn warm_skinning(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
    ) -> Result<()> {
        self.cache.ensure_device(device)?;
        self.ensure_shader_library(shaders)?;
        let key = self.shader_index.compute_key("skinning", &[])?;
        self.pipeline_cache
            .warm_compute_keys(device, shaders, [key])
    }

    #[cfg(any(target_arch = "wasm32", feature = "native-editor"))]
    pub(crate) fn reset_shaders(&mut self) {
        self.cache.skinning = Default::default();
        self.cache.clear_material_bind_groups();
        self.ui_cache.clear();
        self.shader_index.clear();
        self.pipeline_cache.clear();
        self.frames.clear();
        self.last_submitted_slot = None;
        self.post_states.clear();
        self.atlases.clear();
        self.rg_cache.reset_device_resources();
        self.last_prewarmed = false;
    }

    /// Atomically adopts a prewarmed `(ShaderIndex, PipelineCache)` produced by
    /// `prepare_replacement` instead of discarding it, and evicts stale pipeline entries from
    /// the device cache so repeated shader hot-reloads do not leak GPU shader/pipeline objects.
    #[cfg(any(target_arch = "wasm32", feature = "native-editor"))]
    pub(crate) fn install_prepared_replacement(
        &mut self,
        device: &dyn gpu::Device,
        index: ShaderIndex,
        pipelines: PipelineCache,
    ) {
        self.cache.skinning = Default::default();
        self.cache.clear_material_bind_groups();
        self.ui_cache.clear();
        self.shader_index = index;
        self.pipeline_cache = pipelines;
        self.frames.clear();
        self.last_submitted_slot = None;
        self.post_states.clear();
        self.atlases.clear();
        self.rg_cache.reset_device_resources();
        self.last_prewarmed = self.pipeline_cache.all_draws_ready();
        device.clear_pipeline_cache();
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

    /// Skin work and history resets for the latest successful queue submission.
    pub fn last_skinning_stats(&self) -> crate::render::skinning::SkinningStats {
        self.cache.skinning.stats
    }

    /// Physical bytes resident in RenderGraph v2's transient resource pool (excluding Memoryless).
    pub fn transient_bytes(&self) -> u64 {
        self.rg_cache.transient_pool_bytes()
    }

    /// Currently allocated geometry arena and per-flight culling pages, in bytes.
    /// Geometry overlaps live/retired asset accounting. Do not sum these counters.
    pub fn submission_page_bytes(&self) -> (u64, u64) {
        (
            self.cache.geometry_page_bytes(),
            self.frames
                .iter()
                .map(|f| f.resources.cull_pages.reserved_bytes())
                .sum(),
        )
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

    /// Offscreen output from the latest submitted frame on this device.
    /// Draws skipped or rejected before submission leave it unchanged.
    pub fn output(&self, id: TargetId) -> Option<&gfx::Texture> {
        self.frames
            .get(self.last_submitted_slot?)?
            .offscreen_outputs
            .get(&id)
            .map(|(_, texture, _)| texture)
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
            self.last_submitted_slot = None;
            self.post_states.clear();
            self.atlases.clear();
            self.rg_cache.reset_device_resources();
            self.depth_history.clear();
            self.selection = Default::default();
            self.device = Some(device.id());
        }
        self.cache.ensure_device(device)?;
        self.ensure_shader_library(shaders)?;
        let shader_sig = self.shader_index.signature();
        for pass in &frame.pbr_passes {
            if let Some(sig) = shader_sig {
                pass.assets
                    .register_shader_library_with_signature(shaders.library, sig);
            }
            for uid in pass.assets.drain_retired_dynamic_materials() {
                self.cache
                    .evict_uid(crate::fileloader::uid::ResourceKind::Material, uid);
            }
        }
        // A busy slot, pipeline prewarm or history transfer can retry the
        // same frame many times. Only a submitted frame advances shader time.
        let next_seconds = self.next_animation_seconds(frame);
        let animation_seconds = next_seconds as f32;
        let prev_animation_seconds = self.animation_seconds as f32;

        // Gate both scene and shadow depth before selecting and warming the plan.
        let depth_usage = gpu::TextureUsage::SAMPLED | gpu::TextureUsage::RENDER_ATTACHMENT;
        let fallback;
        let frame = if self.pipeline_kind == PipelineKind::MainPbr
            && frame.pbr_passes.iter().any(|p| p.post_process.enabled())
            && (!device.supports_texture(DEPTH, depth_usage)
                || !device.supports_texture(SHADOW_DEPTH, depth_usage))
        {
            if self.warning.is_none() {
                let reason =
                    "Sampled depth unavailable: disabling TAA, AO, SSR, fog, motion blur and DOF";
                self.warning = Some(reason);
                log::warn!("{reason}");
            }
            let mut compatible = frame.clone();
            // Platform, projection and user bypass were applied at extraction.
            let limits = ViewLimits {
                android: false,
                sampled_depth: false,
                ..Default::default()
            };
            for p in &mut compatible.pbr_passes {
                p.post_process = ViewPostProcess::limited(p.post_process, limits).settings;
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

        let mut visibility = device.encoder();
        #[cfg(feature = "profiler")]
        visibility.set_profile_frame(frame.number);
        let (mode, fallback) =
            self.submission_mode
                .resolve(device, &self.shader_index, self.clusters.enabled);
        let Some((selection, chosen)) = crate::render::driven::selection::Selection::prepare(
            &mut self.selection,
            device,
            mode,
            frame,
            &self.parallel_runner,
            &mut self.shader_index,
            &mut self.pipeline_cache,
            shaders,
            &mut visibility,
        )?
        else {
            return Ok(false);
        };
        selection.share_pose_edits(&self.selection, &mut self.cache);
        let frame = chosen.as_ref().unwrap_or(frame);
        // The GPU may cross a boundary even if no candidate set changed. Invalidate
        // both old and current coverage before Atlas::prepare decides to reuse.
        for view in self
            .selection
            .shadow_views
            .iter()
            .chain(&selection.shadow_views)
        {
            // The empty 1x1 fallback has no caster coverage. Transitions
            // into or out of it already invalidate the atlas by layout.
            if let Some(atlas) = self.atlases.get_mut(view)
                && atlas.size() != [1, 1]
            {
                atlas.needs_redraw = true;
            }
        }
        let features = {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "RHI::Prewarm", frame.number);
            self.prewarm(device, shaders, frame, present_format)?
        };
        self.last_prewarmed = false;
        let Some(features) = features else {
            // Required system passes must be ready before surface acquisition.
            return Ok(false);
        };
        let FrameQueue {
            views,
            mut skinning,
        } = features;

        let acquired = if let Some(target) = present_target {
            match device.surface().acquire(target.width, target.height)? {
                Some(img) => Some(img),
                None => return Ok(false),
            }
        } else {
            None
        };

        let frame_slot = &mut self.frames[slot_idx];
        frame_slot.resources.begin_frame();
        let default_ug = build_user_globals(
            animation_seconds,
            prev_animation_seconds,
            frame.pbr_passes[0].dt,
            frame.number,
            &frame.pbr_passes[0].global_params,
        );
        let default_user_globals = frame_slot.resources.uniform_pod(device, &default_ug)?;
        let frame_globals = {
            let fb = self.cache.fallbacks();
            FrameGlobals {
                empty_tiles: fb.empty_tiles.clone(),
                default_user_globals,
                linear_sampler: fb.linear_sampler.clone(),
                clamp_sampler: fb.clamp_sampler.clone(),
                nearest_clamp_sampler: fb.nearest_clamp_sampler.clone(),
                aniso_repeat_sampler: fb.aniso_repeat_sampler.clone(),
                black_view: fb.black_view.clone(),
                white_view: fb.white_view.clone(),
                animation_seconds,
                prev_animation_seconds,
                frame_number: frame.number,
                debug_view_mode: self.debug_view_mode,
            }
        };
        let recipe = match self.pipeline_kind {
            PipelineKind::MainPbr => &MainPbrPipeline::RECIPE,
            PipelineKind::Preview => &PreviewPipeline::RECIPE,
        };
        let enable_planar = recipe.has_feature("PlanarFeature");
        let mut frame_lists = FrameRendererLists::new();
        frame_lists.clusters = self.clusters;
        frame_lists.clusters.enabled &= fallback.is_none();
        frame_lists.capture.report.fallback = fallback;
        frame_lists.capture.report.compatibility_lods = selection.compatibility.len();
        frame_lists.hiz.enabled = self.enable_hiz;
        frame_lists.hiz.capture = self.capture_depth;
        frame_lists.hiz.number = frame.number;
        frame_lists.hiz.histories = self.depth_history.clone();
        frame_lists.selected = selection.gpu.clone();
        let retained = frame_slot.retained.take();
        if mode == SubmissionMode::Gpu
            && views.len() == 1
            && views[0].template_hit
            && views[0].forward_only.is_empty()
        {
            frame_lists.retain_input(
                retained,
                views[0].poses.clone(),
                selection.keys.len() as u64 * 4,
            );
        }
        frame_lists.capture.report.uploaded_bytes = selection.uploaded;
        frame_lists.capture.report.requested = self.submission_mode;
        frame_lists.capture.report.actual = mode;
        let mut atlases = HashMap::new();
        let mut pending_post_states = HashMap::new();
        let pending_outputs = &mut self.offscreen_scratch;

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

            struct PreparedView<'a> {
                view_idx: usize,
                pass: &'a crate::render::pbr::PbrPass,
                scope_name: String,
                atlas: shadow::Atlas,
                shadow_was_dirty: bool,
                size: [u32; 2],
                output_format: gfx::Format,
                shadow_size: u32,
                lights: crate::render::features::PackedLights,
                has_transmitting: bool,
                max_extra_passes: u16,
                view_proj: glam::Mat4,
                prepared: ViewPreparedData,
                scene: SceneTextures,
                visible_skin_slots: Vec<usize>,
            }

            // Phase 1: Prepare post/shadow/planar state and run early two-stage coarse culling
            // across every view BEFORE scheduling GPU skinning, marking every skinning slot
            // visible in any primary, dirty shadow, or planar capture frustum.
            let mut prepared_views = Vec::with_capacity(views.len());
            for (view_idx, (pass, queued)) in frame.pbr_passes.iter().zip(views).enumerate() {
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
                let (out_tex_opt, out_view) = match pass.target.kind {
                    TargetKind::Present => (None, acquired.as_ref().unwrap().color.clone()),
                    TargetKind::Texture => {
                        // The slot can still hold the published frame. Stage just the
                        // requested targets so a failed resize leaves it intact.
                        if let Some(cached) = frame_slot.offscreen_outputs.get(&pass.target.id) {
                            pending_outputs
                                .entry(pass.target.id)
                                .or_insert_with(|| cached.clone());
                        }
                        let entry =
                            ensure_offscreen_output(device, pending_outputs, pass.target, size)?;
                        (Some(entry.0.clone()), entry.1.clone())
                    }
                };

                let mut lights = collect_lights(pass, animation_seconds);
                let caps = device.capabilities();
                let mut cascades = self.sun_cascades;
                if cascades.count > 1
                    && !self.shader_index.can_use_sun_cascades(
                        queued.materials.values().map(|m| m.variants.as_ref()),
                        queued.lighting.deferred(),
                        queued.post.as_ref().is_some_and(|p| p.fog),
                        queued.post.as_ref().is_some_and(|p| p.dust),
                    )
                {
                    cascades.count = 1;
                }
                let layout = shadow::Layout::for_view(
                    pass,
                    size,
                    cascades,
                    caps.max_texture_size_2d,
                    &mut lights,
                    &queued.casters,
                );
                frame_lists.capture.report.template_hits += u32::from(queued.template_hit);
                let (atlas, mut shadow_update) = shadow::Atlas::prepare(
                    device,
                    self.atlases.get(&pass.view_key),
                    layout,
                    &mut lights,
                    queued.casters,
                    queued
                        .shadow_clear
                        .filter(|key| self.pipeline_cache.contains_key(key)),
                    &mut frame_slot.resources,
                )?;
                let shadow_size = match atlas.size()[0] {
                    1 => pass.shadow_map_size.clamp(256, 4096),
                    side => side,
                };
                let scope_name = match pass.target.kind {
                    TargetKind::Present if present_count == 1 => "MainView".to_owned(),
                    TargetKind::Present => format!("MainView_{view_idx}"),
                    TargetKind::Texture => format!("OffscreenView_{view_idx}"),
                };

                let shadow_atlas = atlas.import(&mut graph);
                let output_handle = graph.import_texture(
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
                let scene_color_format = primary_scene_color_format(&caps);
                let scene_color = graph.create_texture(
                    "SceneColor",
                    RgTextureDesc::d2(size[0], size[1], scene_color_format),
                );
                let depth =
                    graph.create_texture("SceneDepth", RgTextureDesc::d2(size[0], size[1], DEPTH));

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
                    screen_ssr: None,
                    gb_a: None,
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
                    max_extra_passes: queued.max_extra_passes,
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
                    post::prepare_view(
                        &mut graph,
                        &mut view_ctx,
                        &mut scene,
                        plan,
                        prev_post_state,
                        &queued.poses.token,
                    )?;
                }

                // 2. Early two-stage coarse culling (Stage 1: Primary + dirty Shadows; Stage 2: visible Planar)
                //    plus Pass-level Group 0 resources (View / Sky / Planar captures).
                let (captures, mut view_pass_data) = {
                    crate::profile_scope!(
                        crate::profiler::MODULE_CPU,
                        "ViewPrepare::CullAndPassData"
                    );
                    view_ctx.frame_lists.prepare_view(
                        view_idx,
                        &mut graph,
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
                        animation_seconds,
                        prev_animation_seconds,
                        frame.number,
                        &mut scene,
                    )?
                };
                let visible_skin_slots = if !queued.skinning.is_empty()
                    && let Some(cull) = view_ctx.frame_lists.view_cull(view_idx)
                {
                    skinning.mark_view_visible(pass.view_key, &pass.objects, cull)
                } else {
                    Vec::new()
                };
                if view_ctx.shader_index.binds_sun_cascades {
                    view_pass_data.ibl.sun_cascades = Some(
                        view_ctx
                            .resources
                            .uniform_pod(device, &atlas.sun_uniform(pass))?,
                    );
                }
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

                prepared_views.push(PreparedView {
                    view_idx,
                    pass,
                    scope_name,
                    atlas,
                    shadow_was_dirty,
                    size,
                    output_format,
                    shadow_size,
                    lights: view_ctx.lights,
                    has_transmitting: view_ctx.has_transmitting,
                    max_extra_passes: view_ctx.max_extra_passes,
                    view_proj: view_ctx.view_proj,
                    prepared: view_ctx.prepared,
                    scene,
                    visible_skin_slots,
                });
            }

            // Phase 2: Schedule one batched GPU skinning Compute Pass strictly for visible dirty
            // jobs across all views, using a single shared frame palette upload.
            let skin_outputs = crate::render::skinning::schedule(
                &mut graph,
                &self.shader_index,
                device,
                &mut skinning,
            )?;

            // Phase 3: Build per-view RenderGraph passes referencing only scheduled visible slots.
            for pv in prepared_views {
                let PreparedView {
                    view_idx,
                    pass,
                    scope_name,
                    mut atlas,
                    shadow_was_dirty,
                    size,
                    output_format,
                    shadow_size,
                    lights,
                    has_transmitting,
                    max_extra_passes,
                    view_proj,
                    prepared,
                    scene,
                    visible_skin_slots,
                } = pv;
                graph.with_scope(scope_name, |g| -> Result<()> {
                    skin_outputs.bind_view(g, &visible_skin_slots);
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
                        has_transmitting,
                        max_extra_passes,
                        view_proj,
                        prepared,
                    };
                    // 3. Setup phase: features register RendererListFilters & RenderGraph passes.
                    {
                        crate::profile_scope!(
                            crate::profiler::MODULE_CPU,
                            "ViewPrepare::BuildGraph"
                        );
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
                        &mut visibility,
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
            // The list preparation callback runs after graph liveness but before
            // raster recording. Both command buffers belong to one queue submission.
            let commands =
                if exec_env.frame_lists.capture.buffers.is_empty() && selection.gpu.is_none() {
                    vec![cmd]
                } else {
                    vec![visibility.finish(), cmd]
                };
            let submission = device.queue().submit(commands)?;
            Ok((
                submission,
                outputs.executed_pass_count(),
                outputs.render_pass_group_count(),
                compiled_lists,
            ))
        })();

        // The first available slot can have a lower index than the previous one.
        // Publish exactly this submission's targets and reuse the spare map.
        if run_result.is_ok() {
            std::mem::swap(&mut frame_slot.offscreen_outputs, pending_outputs);
            self.last_submitted_slot = Some(slot_idx);
        }
        pending_outputs.clear();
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
        self.object_storages.retain(|k, _| active_views.contains(k));
        self.object_storage_groups
            .retain(|k, _| active_views.contains(k));
        for storage in self.object_storages.values_mut() {
            storage.retire_stale(DEFAULT_OBJECT_RETIRE_IDLE_FRAMES);
        }
        for groups in self.object_storage_groups.values_mut() {
            groups.end_frame_gc();
        }
        self.cache.skinning.commit(skinning);
        self.rg_cache.commit_frame_submission(4);
        self.frame_counter = self.frame_counter.wrapping_add(1);
        self.cache.advance_frame(self.frame_counter);
        frame_slot.resources.finish();
        frame_slot.submission = Some(submission);
        // Retry missing casters next frame without reallocating the shadow texture.
        for key in &frame_lists.incomplete_shadows {
            if let Some(atlas) = atlases.get_mut(key) {
                atlas.needs_redraw = true;
            }
        }
        self.prev_animation_seconds = self.animation_seconds;
        self.animation_seconds = next_seconds;
        self.selection = selection;
        if self.pipeline_cache.all_draws_ready() {
            frame_slot.retained = frame_lists.retain_completed(&self.object_storages);
        }
        self.capture = frame_lists.capture;
        self.depth_history = frame_lists.hiz.publish();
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
        // Native submissions retire in queue order. If both in-flight
        // slots are allocated, repeatedly picking slot zero can starve
        // slot one past the retained pose log and force a full rebuild
        // on the next overlap. Prefer the older slot even when both are
        // idle. Keep single-slot operation and non-blocking retries.
        for (i, slot) in self.frames.iter().enumerate() {
            if !cfg!(target_arch = "wasm32")
                && self.submission_mode == SubmissionMode::Gpu
                && self.frames.len() == 2
                && self.last_submitted_slot == Some(i)
            {
                continue;
            }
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

    /// Check required system passes before swapping libraries. Material pipelines
    /// are requested from visible lists after the swap, as on first use.
    #[cfg(any(target_arch = "wasm32", feature = "native-editor"))]
    pub(crate) fn prepare_replacement(
        &mut self,
        device: &mut dyn gpu::Device,
        shaders: PbrShaders<'_>,
        frame: &Frame,
        index: &mut ShaderIndex,
        pipelines: &mut PipelineCache,
    ) -> Result<bool> {
        self.cache.ensure_device(device)?;
        index.validate_present_contracts(shaders.library, &builtin_system_shader_contracts())?;
        let format = device.surface().format()?;
        let mut keys = HashSet::new();
        FrameQueue::collect(
            device,
            shaders,
            index,
            &mut self.cache,
            frame,
            Some(format),
            self.pipeline_kind == PipelineKind::MainPbr,
            self.lighting_path,
            self.debug_view_mode,
            false,
            [
                self.animation_seconds as f32,
                self.prev_animation_seconds as f32,
            ],
            &mut keys,
        )?;
        let primary_scene_fmt = primary_scene_color_format(&device.capabilities());
        for pass in &frame.pbr_passes {
            let out_fmt = match pass.target.kind {
                TargetKind::Present => format,
                TargetKind::Texture => OFFSCREEN,
            };
            self.extensions.prewarm(
                self.pipeline_kind,
                pass,
                index,
                out_fmt,
                primary_scene_fmt,
                &mut keys,
            )?;
        }
        let empty = &self.cache.fallbacks().empty_layout;
        pipelines.warm_keys(device, shaders, keys, empty, true)
    }

    fn next_animation_seconds(&self, frame: &Frame) -> f64 {
        self.animation_seconds + f64::from(frame.pbr_passes[0].dt)
    }

    fn prewarm(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        frame: &Frame,
        present_format: Option<gfx::Format>,
    ) -> Result<Option<FrameQueue>> {
        let next_seconds = self.next_animation_seconds(frame) as f32;
        let mut keys = HashSet::new();
        let features = {
            crate::profile_scope!(
                crate::profiler::MODULE_CPU,
                "RHI::CollectDraws",
                frame.number
            );
            FrameQueue::collect(
                device,
                shaders,
                &mut self.shader_index,
                &mut self.cache,
                frame,
                present_format,
                self.pipeline_kind == PipelineKind::MainPbr,
                self.lighting_path,
                self.debug_view_mode,
                self.submission_mode != SubmissionMode::Legacy,
                [next_seconds, self.animation_seconds as f32],
                &mut keys,
            )?
        };
        let mut compute_keys = Vec::new();
        if features.views.iter().any(|v| v.lighting.tiled()) {
            compute_keys.push(self.shader_index.compute_key("build_light_tiles", &[])?);
        }
        if features.views.iter().any(|v| !v.skinning.is_empty()) {
            compute_keys.push(self.shader_index.compute_key("skinning", &[])?);
        }
        if !compute_keys.is_empty() {
            crate::profile_scope!(
                crate::profiler::MODULE_CPU,
                "RHI::WarmCompute",
                frame.number
            );
            self.pipeline_cache
                .warm_compute_keys(device, shaders, compute_keys)?;
        }
        for ui_pass in &frame.ui_passes {
            if ui_pass.draw_list.is_empty() {
                continue;
            }
            if let Some(pbr) = frame
                .pbr_passes
                .iter()
                .find(|p| p.target.id == ui_pass.target)
            {
                let fmt = match pbr.target.kind {
                    TargetKind::Present => present_format.unwrap_or(OFFSCREEN),
                    TargetKind::Texture => OFFSCREEN,
                };
                if let Some(ui_key) = self.shader_index.ui_2d(fmt) {
                    keys.insert(ui_key);
                }
            }
        }
        let primary_scene_fmt = primary_scene_color_format(&device.capabilities());
        for pass in &frame.pbr_passes {
            let out_fmt = match pass.target.kind {
                TargetKind::Present => present_format.unwrap_or(OFFSCREEN),
                TargetKind::Texture => OFFSCREEN,
            };
            self.extensions.prewarm(
                self.pipeline_kind,
                pass,
                &self.shader_index,
                out_fmt,
                primary_scene_fmt,
                &mut keys,
            )?;
        }
        let empty_layout = self.cache.fallbacks().empty_layout.clone();
        let ready = {
            crate::profile_scope!(
                crate::profiler::MODULE_CPU,
                "RHI::WarmGraphics",
                frame.number
            );
            // Poll the optional depth-only clear separately. While it compiles,
            // Atlas::prepare can still render the entire atlas with WriteClear.
            if let Some(clear) = features.views.iter().find_map(|v| v.shadow_clear)
                && !self.pipeline_cache.contains_key(&clear)
            {
                self.pipeline_cache.warm_keys(
                    device,
                    shaders,
                    [clear],
                    &empty_layout,
                    present_format.is_some(),
                )?;
            }
            self.pipeline_cache.warm_keys(
                device,
                shaders,
                keys,
                &empty_layout,
                present_format.is_some(),
            )?
        };
        Ok(ready.then_some(features))
    }
}

fn ensure_offscreen_output<'a>(
    device: &dyn gpu::Device,
    map: &'a mut OffscreenOutputs,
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
#[path = "tests/tests.rs"]
mod tests;
