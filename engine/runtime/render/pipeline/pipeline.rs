//! High-level render pipelines (`MainPbrPipeline`, `PreviewPipeline`) and `PbrRenderer`
//! driving a single-frame RenderGraph v2 across all views in a `Frame`.
pub mod main_pbr;
pub mod preview;

pub use main_pbr::MainPbrPipeline;
pub use preview::PreviewPipeline;

use crate::fileloader::{cooked::AlphaMode, uid::builtin_uids};
use crate::foundation::{Error, Result, TargetId};
use crate::render::cache::GpuResourceCache;
use crate::render::draw_resources::DrawResources;
use crate::render::features::{
    DEPTH, FrameGlobals, OFFSCREEN, PbrShaders, Pipeline, PipelineExecEnv, PipelineKey,
    SCENE_COLOR, SHADOW_DEPTH, SceneTextures, ViewBuildContext, build_pipeline, collect_lights,
    forward, planar, post, shadow,
};
use crate::render::graph::{
    HistoryReuseMode, RenderGraphCache, ResourceStateFlags, RgCaptureMode, RgHistorySlot,
    RgTextureDesc,
};
use crate::render::{Frame, RenderTarget, TargetKind};
use crate::rhi::{gfx, gpu};
use std::collections::{HashMap, HashSet};

const MAX_ACTIVE_FRAMES: usize = 2;

/// Selects which high-level render pipeline `PbrRenderer` composes per view.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum PipelineKind {
    #[default]
    MainPbr,
    Preview,
}

#[derive(Default)]
struct PassFeatures {
    transmitting: HashSet<TargetId>,
    custom_vertices: HashSet<TargetId>,
    lenses: HashMap<u64, Vec<planar::optics::Lens>>,
    casters: HashMap<u64, Vec<shadow::Caster>>,
}

#[derive(Default)]
struct FrameSlot {
    submission: Option<gpu::SubmissionId>,
    offscreen_outputs: HashMap<TargetId, ([u32; 2], gfx::Texture, gfx::TextureView)>,
    resources: DrawResources,
    shadow_resources: DrawResources,
}

#[derive(Default)]
pub struct PbrRenderer {
    device: Option<gfx::DeviceId>,
    pipelines: HashMap<PipelineKey, Pipeline>,
    cache: GpuResourceCache,
    rg_cache: RenderGraphCache,
    frames: Vec<FrameSlot>,
    last_prewarmed: bool,
    post_states: HashMap<u64, post::ViewPostState>,
    history_slots: HashMap<u64, (RgHistorySlot, RgHistorySlot)>,
    atlases: HashMap<u64, shadow::Atlas>,
    pass_count: usize,
    last_rp_group_count: usize,
    // Advance once per frame so multiple views see the same phase.
    animation_seconds: f64,
    warning: Option<&'static str>,
    pipeline_kind: PipelineKind,
}

impl PbrRenderer {
    pub fn with_pipeline(kind: PipelineKind) -> Self {
        Self {
            pipeline_kind: kind,
            ..Default::default()
        }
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

    pub fn rg_cache(&self) -> &RenderGraphCache {
        &self.rg_cache
    }

    pub fn rg_cache_mut(&mut self) -> &mut RenderGraphCache {
        &mut self.rg_cache
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn reset_shaders(&mut self) {
        self.frames.clear();
        self.pipelines.clear();
        self.post_states.clear();
        self.atlases.clear();
        self.rg_cache.reset_device_resources();
        self.last_prewarmed = false;
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn stage_texture(
        &mut self,
        device: &dyn gpu::Device,
        uid: crate::fileloader::uid::AssetUid,
        texture: &crate::fileloader::cooked::TextureAsset,
    ) -> Result<()> {
        self.atlases.clear();
        self.cache.stage_texture(device, uid, texture)
    }

    pub fn last_pass_count(&self) -> usize {
        self.pass_count
    }

    pub fn last_render_pass_group_count(&self) -> usize {
        self.last_rp_group_count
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
            self.pipelines.clear();
            self.frames.clear();
            self.post_states.clear();
            self.atlases.clear();
            self.rg_cache.reset_device_resources();
            self.device = Some(device.id());
        }
        self.cache.ensure_device(device)?;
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

        let mut features = self.prewarm(device, shaders, frame, present_format)?;
        self.last_prewarmed = true;

        let acquired = if let Some(target) = present_target {
            match device.surface().acquire(target.width, target.height)? {
                Some(img) => Some(img),
                None => return Ok(false),
            }
        } else {
            None
        };

        // Ensure persistent RenderGraph history slots exist for every view before opening begin_frame().
        for pass in &frame.pbr_passes {
            self.history_slots.entry(pass.view_key).or_insert_with(|| {
                (
                    self.rg_cache
                        .allocate_history_slot(HistoryReuseMode::ExactMatch),
                    self.rg_cache
                        .allocate_history_slot(HistoryReuseMode::ExactMatch),
                )
            });
        }

        let mut resources = std::mem::take(&mut self.frames[slot_idx].resources);
        let mut shadow_resources = std::mem::take(&mut self.frames[slot_idx].shadow_resources);
        let mut offscreen_outputs = std::mem::take(&mut self.frames[slot_idx].offscreen_outputs);
        let mut atlases = HashMap::new();
        let mut pending_post_states = HashMap::new();

        let (black_view, white_view, clamp_sampler) = {
            let fb = self.cache.fallbacks();
            (
                fb.black_view.clone(),
                fb.white_view.clone(),
                fb.clamp_sampler.clone(),
            )
        };
        let animation_seconds = self.animation_seconds as f32;
        let pipeline_kind = self.pipeline_kind;

        // Single-frame, single-RenderGraph across all views!
        let mut graph = self.rg_cache.begin_frame::<PipelineExecEnv<'_>>();
        graph.blackboard_mut().insert(FrameGlobals {
            clamp_sampler: clamp_sampler.clone(),
            black_view: black_view.clone(),
            white_view: white_view.clone(),
            animation_seconds,
        });

        for (view_idx, pass) in frame.pbr_passes.iter().enumerate() {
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
                        &mut offscreen_outputs,
                        pass.target,
                        size,
                    )?;
                    (Some(entry.0.clone()), entry.1.clone())
                }
            };

            let mut lights = collect_lights(pass, animation_seconds);
            let (atlas, mut shadow_update) = shadow::Atlas::prepare(
                device,
                self.atlases.get(&pass.view_key),
                shadow_size,
                &mut lights,
                features.casters.remove(&pass.view_key).unwrap_or_default(),
                &mut shadow_resources,
            )?;
            let atlas_size = atlas.size();
            let shadow_tex = atlas.texture.clone();
            let shadow_view = atlas.view.clone();
            atlases.insert(pass.view_key, atlas);

            let (taa_slot, adapt_slot) = self.history_slots[&pass.view_key];
            let prev_post = self.post_states.get(&pass.view_key);
            let custom_vertices = features.custom_vertices.contains(&pass.target.id);
            let has_transmitting = pipeline_kind == PipelineKind::MainPbr
                && features.transmitting.contains(&pass.target.id);
            let lenses = features
                .lenses
                .get(&pass.view_key)
                .map_or(&[][..], Vec::as_slice)
                .to_vec();

            let scope_name = format!("View_{view_idx}_{}", pass.view_key);
            let view_result: Result<()> = graph.with_scope(scope_name, |g| {
                let shadow_atlas = g.import_texture(
                    "ShadowAtlas",
                    Some(shadow_tex),
                    shadow_view.clone(),
                    RgTextureDesc::d2(atlas_size[0], atlas_size[1], SHADOW_DEPTH),
                    ResourceStateFlags::SHADER_READ_PS,
                    ResourceStateFlags::SHADER_READ_PS,
                );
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
                let scene_color = g.create_texture(
                    "SceneColor",
                    RgTextureDesc::d2(size[0], size[1], SCENE_COLOR),
                );
                let depth =
                    g.create_texture("SceneDepth", RgTextureDesc::d2(size[0], size[1], DEPTH));

                let (post_prepared, prepass_depth, velocity, screen_ao, reuse_depth) =
                    if pipeline_kind == PipelineKind::MainPbr && pass.post_process.enabled() {
                        let plan = post::Plan::new(&pass.post_process, size);
                        let reuse_depth = plan.geometry.is_some() && !custom_vertices;
                        let prepass_depth = if plan.geometry.is_some() {
                            Some(if reuse_depth {
                                depth
                            } else {
                                g.create_texture(
                                    "PrePassDepth",
                                    RgTextureDesc::d2(size[0], size[1], DEPTH),
                                )
                            })
                        } else {
                            None
                        };
                        let velocity = if plan.geometry == Some("velocity") {
                            Some(g.create_texture(
                                "Velocity",
                                RgTextureDesc::d2(size[0], size[1], SCENE_COLOR),
                            ))
                        } else {
                            None
                        };
                        let screen_ao = if pass.post_process.ao {
                            Some(g.create_texture(
                                "ScreenAO",
                                RgTextureDesc::d2(size[0], size[1], SCENE_COLOR),
                            ))
                        } else {
                            None
                        };
                        let prepared = post::prepare_view_post(
                            device,
                            shaders,
                            g,
                            pass,
                            size,
                            output_format,
                            &lights,
                            animation_seconds,
                            taa_slot,
                            adapt_slot,
                            prev_post,
                            prepass_depth,
                            &mut resources,
                        )?;
                        pending_post_states.insert(pass.view_key, prepared.next.clone());
                        (
                            Some(prepared),
                            prepass_depth,
                            velocity,
                            screen_ao,
                            reuse_depth,
                        )
                    } else {
                        (None, None, None, None, false)
                    };

                let aspect = size[0] as f32 / size[1].max(1) as f32;
                let view_proj = post_prepared
                    .as_ref()
                    .map(post::ViewPostPlan::view_proj)
                    .unwrap_or_else(|| pass.camera.projection(aspect).view_projection());

                let (mut planar_captures, planar_colors) =
                    if pipeline_kind == PipelineKind::MainPbr {
                        let mut cap = planar::prepare_captures(pass, view_proj, size, &lenses);
                        let cols = planar::allocate_planar_handles(g, &mut cap);
                        (cap, cols)
                    } else {
                        (planar::Captures::default(), Vec::new())
                    };
                let opaque_snapshot = if has_transmitting {
                    Some(g.create_texture(
                        "OpaqueSnapshot",
                        RgTextureDesc::d2(size[0], size[1], SCENE_COLOR),
                    ))
                } else {
                    None
                };
                let ssr_history = post_prepared.as_ref().and_then(|p| p.ssr_history);

                g.blackboard_mut().insert(SceneTextures {
                    size,
                    output_format,
                    scene_color,
                    depth,
                    prepass_depth,
                    output: output_handle,
                    shadow_atlas,
                    velocity,
                    screen_ao,
                    opaque_snapshot,
                    ssr_history,
                    planar_colors,
                    reuse_depth,
                });

                let mut object_uniforms = Vec::with_capacity(pass.objects.len());
                let forward_prepared = forward::prepare_view_draws(
                    device,
                    shaders,
                    &self.pipelines,
                    &mut self.cache,
                    &mut resources,
                    pass,
                    size,
                    shadow_size,
                    &lights,
                    &shadow_view,
                    prev_post,
                    post_prepared.as_ref(),
                    reuse_depth,
                    view_proj,
                    planar::Camera::Primary(&planar_captures),
                    animation_seconds,
                    shadow_update.as_mut(),
                    &mut object_uniforms,
                )?;

                let mut planar_pass_batches = Vec::with_capacity(planar_captures.views.len());
                let clip_depth = !custom_vertices
                    && (pass.post_process.enabled() || !planar_captures.surfaces.is_empty())
                    && shaders.shadow(true, false).is_some();
                for pv in &planar_captures.views {
                    let mut prep = |pv: &planar::View| {
                        forward::prepare_view_draws(
                            device,
                            shaders,
                            &self.pipelines,
                            &mut self.cache,
                            &mut resources,
                            pass,
                            size,
                            shadow_size,
                            &lights,
                            &shadow_view,
                            None,
                            None,
                            clip_depth,
                            pv.view_proj,
                            planar::Camera::Capture(pv),
                            animation_seconds,
                            None,
                            &mut object_uniforms,
                        )
                    };
                    let mut prepared = prep(pv)?;
                    if let Some(diverging) = pv.diverging() {
                        let mut far = prep(&diverging)?;
                        prepared.visibility_draws.extend(far.visibility_draws);
                        prepared.opaque_draws.extend(far.opaque_draws);
                        far.background
                            .transparent
                            .extend(prepared.background.transparent);
                        prepared.background = far.background;
                    }
                    if let (Some(color), Some(depth_h)) = (pv.color_handle, pv.depth_handle) {
                        planar_pass_batches.push(planar::PlanarPassBatch {
                            color,
                            depth: depth_h,
                            clip_depth,
                            clear: pass.clear,
                            visibility: prepared.visibility_draws,
                            opaque: prepared.opaque_draws,
                            background: prepared.background,
                        });
                    }
                }

                // Clear local mutable borrow on planar_captures before moving into ViewBuildContext.
                let _ = &mut planar_captures;
                let mut view_ctx = ViewBuildContext {
                    device,
                    shaders,
                    pipelines: &self.pipelines,
                    cache: &mut self.cache,
                    resources: &mut resources,
                    pass,
                    size,
                    output_format,
                    shadow_size,
                    lights,
                    shadow_view,
                    shadow_update,
                    has_transmitting,
                    custom_vertices,
                    lenses,
                    animation_seconds,
                    view_proj,
                    prev_post_state: prev_post,
                    post_prepared,
                    planar_captures,
                    planar_pass_batches,
                    forward_prepared: Some(forward_prepared),
                };

                match pipeline_kind {
                    PipelineKind::MainPbr => MainPbrPipeline::build_view(g, &mut view_ctx),
                    PipelineKind::Preview => PreviewPipeline::build_view(g, &mut view_ctx),
                }
            });
            if let Err(err) = view_result {
                drop(graph);
                self.rg_cache.rollback_frame_submission();
                return Err(err);
            }
        }

        let mut exec_env = PipelineExecEnv {
            pipelines: &self.pipelines,
            resources: &mut resources,
            black_view,
            white_view,
            clamp_sampler,
        };
        let mut encoder = device.encoder();
        let outputs = match graph.compile_and_execute(device, &mut encoder, &mut exec_env) {
            Ok(out) => out,
            Err(err) => {
                self.rg_cache.rollback_frame_submission();
                return Err(err);
            }
        };

        let cmd = encoder.finish();
        let submission = match device.queue().submit(vec![cmd]) {
            Ok(id) => id,
            Err(err) => {
                self.rg_cache.rollback_frame_submission();
                return Err(err);
            }
        };

        self.rg_cache.commit_frame_submission(4);
        resources.finish();
        shadow_resources.finish();
        self.atlases = atlases;
        self.frames[slot_idx].shadow_resources = shadow_resources;
        self.frames[slot_idx].resources = resources;
        self.frames[slot_idx].offscreen_outputs = offscreen_outputs;
        self.frames[slot_idx].submission = Some(submission);
        self.post_states = pending_post_states;
        self.pass_count = outputs.executed_pass_count();
        self.last_rp_group_count = outputs.render_pass_group_count();

        if let Some(frame_target) = acquired {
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
        if self.frames.len() < MAX_ACTIVE_FRAMES {
            self.frames.push(FrameSlot::default());
            return Ok(Some(self.frames.len() - 1));
        }
        Ok(None)
    }

    fn prewarm(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        frame: &Frame,
        present_format: Option<gfx::Format>,
    ) -> Result<PassFeatures> {
        let mut features = PassFeatures::default();
        let mut keys = HashSet::new();

        if let Some(k) = shaders.skybox() {
            keys.insert(k);
        }
        for pass in &frame.pbr_passes {
            let out_fmt = match pass.target.kind {
                TargetKind::Present => present_format.unwrap_or(OFFSCREEN),
                TargetKind::Texture => OFFSCREEN,
            };
            if self.pipeline_kind == PipelineKind::MainPbr && pass.post_process.enabled() {
                post::Plan::new(&pass.post_process, [pass.target.width, pass.target.height])
                    .warm(shaders, out_fmt, &mut keys)?;
            } else {
                keys.insert(shaders.tone_map(out_fmt)?);
            }
            let mirrors = self.pipeline_kind == PipelineKind::MainPbr
                && pass
                    .objects
                    .iter()
                    .any(|obj| obj.reflection_plane.is_some());
            keys.insert(shaders.forward(
                builtin_uids::lit_shader(),
                false,
                AlphaMode::Opaque,
                false,
            )?);
            for obj in &pass.objects {
                let mesh = self.cache.mesh(device, &pass.assets, obj.mesh)?;
                let mesh_version = mesh.version;
                let sub_mats: Vec<_> = mesh
                    .submeshes
                    .iter()
                    .enumerate()
                    .map(|(i, sub)| {
                        let uid = obj
                            .materials
                            .get(i)
                            .and_then(|o| *o)
                            .map(|h| h.uid)
                            .or(sub.default_material)
                            .unwrap_or_else(builtin_uids::default_material);
                        (uid, sub.aabb_min, sub.aabb_max)
                    })
                    .collect();
                for (i, (mat_uid, min, max)) in sub_mats.into_iter().enumerate() {
                    let mat = self.cache.material(device, &pass.assets, mat_uid)?;
                    if obj.cast_shadow
                        && !matches!(mat.alpha_mode, AlphaMode::Blend | AlphaMode::Additive)
                    {
                        let mask = (mat.alpha_mode == AlphaMode::Mask).then(|| {
                            (
                                mat_uid,
                                mat.version,
                                mat.base_color_tex
                                    .and_then(|id| pass.assets.get_texture_by_uid(id))
                                    .map(|a| a.0),
                            )
                        });
                        features
                            .casters
                            .entry(pass.view_key)
                            .or_default()
                            .push(shadow::Caster {
                                model: obj.model,
                                mesh: obj.mesh.uid,
                                version: mesh_version,
                                submesh: i,
                                both: mat.double_sided,
                                mask,
                            });
                    }
                    if self.pipeline_kind == PipelineKind::MainPbr && mat.transmissive {
                        if let Some((_, source)) = pass.assets.get_material_by_uid(mat_uid)
                            && let Some(glass) = source.transmission
                            && glass.lens_radius > 0.
                            && mat.shader_uid == builtin_uids::lit_shader()
                        {
                            features.lenses.entry(pass.view_key).or_default().push(
                                planar::optics::Lens {
                                    slot: (obj.object_key, i),
                                    model: obj.model,
                                    min,
                                    max,
                                    glass,
                                },
                            );
                        }
                        features.transmitting.insert(pass.target.id);
                        keys.insert(shaders.opaque_snapshot()?);
                    }
                    let forward = shaders.forward(
                        mat.shader_uid,
                        mat.use_base_color_texture,
                        mat.alpha_mode,
                        mat.double_sided,
                    )?;
                    keys.insert(forward);
                    if forward.blend == gfx::Blend::Replace {
                        if mat.shader_uid != builtin_uids::lit_shader() {
                            features.custom_vertices.insert(pass.target.id);
                        } else if self.pipeline_kind == PipelineKind::MainPbr
                            && (pass.post_process.enabled() || mirrors)
                        {
                            keys.insert(PipelineKey {
                                reuse_depth: true,
                                ..forward
                            });
                            if let Some(clip) = shaders.shadow(true, mat.double_sided) {
                                keys.insert(clip);
                            }
                        }
                    }
                    if obj.cast_shadow
                        && let Some(k) =
                            shaders.shadow(mat.alpha_mode == AlphaMode::Mask, mat.double_sided)
                    {
                        keys.insert(k);
                    }
                }
            }
        }
        for key in keys {
            if let std::collections::hash_map::Entry::Vacant(e) = self.pipelines.entry(key) {
                e.insert(build_pipeline(device, shaders, key)?);
            }
        }
        Ok(features)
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
        let mk_binding = |binding: u32, name: &str, kind: BindingKind| Binding {
            group: 0,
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
                mk_binding(0, "view", BindingKind::Uniform),
                mk_binding(1, "object", BindingKind::Uniform),
                mk_binding(2, "material", BindingKind::Uniform),
                mk_binding(3, "shadow_map", BindingKind::DepthTexture2D),
                mk_binding(4, "planar_color", BindingKind::Texture2D),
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
                mk_binding(0, "sky", BindingKind::Uniform),
                mk_binding(1, "skybox_map", BindingKind::TextureCube),
                mk_binding(2, "skybox_sampler", BindingKind::Sampler),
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
                mk_binding(0, "src", BindingKind::Texture2D),
                mk_binding(1, "depth_tex", BindingKind::DepthTexture2D),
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
                bindings: vec![mk_binding(0, "scene_color", BindingKind::Texture2D)],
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
                mk_binding(0, "shadow", BindingKind::Uniform),
                mk_binding(1, "object", BindingKind::Uniform),
            ],
            stages: vec![mk_stage(Stage::Vertex)],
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
            object_key: 1,
            model: Mat4::IDENTITY,
            normal_to_world: Mat4::IDENTITY,
            mesh: mesh_h,
            materials: vec![Some(opaque_mat_h)],
            cast_shadow: false,
            receive_shadow: true,
            lightmap: None,
            reflection_plane: None,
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
                object_key: 2,
                model: Mat4::from_translation([0., 0., 1.].into()),
                normal_to_world: Mat4::IDENTITY,
                mesh: mesh_h,
                materials: vec![Some(trans_mat_h)],
                cast_shadow: false,
                receive_shadow: true,
                lightmap: None,
                reflection_plane: None,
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
            exposure: 1.0,
            shadow_map_size: 256,
            environment: Default::default(),
            lights: Vec::new(),
            objects,
            assets,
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
        };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame_no_glass)
                .unwrap()
        );
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let fwd = snap.passes.iter().find(|p| p.name == "ForwardOpaque").unwrap();
        let sky = snap.passes.iter().find(|p| p.name == "Skybox").unwrap();
        let trn = snap.passes.iter().find(|p| p.name == "Transparent").unwrap();
        assert_eq!(fwd.rp_group_id, sky.rp_group_id);
        assert_eq!(fwd.rp_group_id, trn.rp_group_id);

        // SceneDepth has no downstream reader -> auto StoreOp::Discard + Memoryless!
        let depth_res = snap.resources.iter().find(|r| r.name == "SceneDepth").unwrap();
        assert!(depth_res.memoryless_eligible);
        assert!(depth_res.is_memoryless);

        // Case 2: With transmissive glass: OpaqueSnapshot splits ForwardOpaque+Skybox from Transparent!
        let frame_glass = Frame {
            number: 2,
            pbr_passes: vec![make_test_pass(1, 100, true, true)],
        };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame_glass)
                .unwrap()
        );
        let snap2 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let fwd2 = snap2.passes.iter().find(|p| p.name == "ForwardOpaque").unwrap();
        let sky2 = snap2.passes.iter().find(|p| p.name == "Skybox").unwrap();
        let os2 = snap2.passes.iter().find(|p| p.name == "OpaqueSnapshot").unwrap();
        let trn2 = snap2.passes.iter().find(|p| p.name == "Transparent").unwrap();
        assert_eq!(fwd2.rp_group_id, sky2.rp_group_id);
        assert_ne!(fwd2.rp_group_id, os2.rp_group_id);
        assert_ne!(os2.rp_group_id, trn2.rp_group_id);
        // Depth is sampled by OpaqueSnapshot -> NOT memoryless!
        let depth2 = snap2.resources.iter().find(|r| r.name == "SceneDepth").unwrap();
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
        };
        assert!(renderer.draw(&mut dev, PbrShaders::web(&lib), &frame).unwrap());
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        assert!(!snap.passes.iter().any(|p| p.name == "OpaqueSnapshot"));
        assert!(!snap.passes.iter().any(|p| p.name.starts_with("post_")));
        let depth = snap.resources.iter().find(|r| r.name == "SceneDepth").unwrap();
        assert!(depth.is_memoryless);
        assert_eq!(renderer.rg_capture_mode(), RgCaptureMode::Off);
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
        };
        assert!(renderer.draw(&mut dev, PbrShaders::web(&lib), &frame).unwrap());
        // Steady-state frame (shadow atlas cached): 2 views x (merged ForwardOpaque+Skybox + ToneMap) = 4 RPs.
        let frame_steady = Frame {
            number: 2,
            pbr_passes: vec![
                make_test_pass(1, 10, false, false),
                make_test_pass(2, 20, false, false),
            ],
        };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame_steady)
                .unwrap()
        );
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        assert!(snap.scopes.iter().any(|s| s.name == "View_0_10"));
        assert!(snap.scopes.iter().any(|s| s.name == "View_1_20"));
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
        };
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame_imm)
                .unwrap()
        );
        assert_eq!(renderer.last_render_pass_group_count(), 6);
        assert!(renderer.last_render_pass_group_count() > normal_rp_count);
    }
}
