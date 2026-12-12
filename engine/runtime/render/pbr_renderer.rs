use super::{PbrPass, matrix_bytes};
use crate::fileloader::{
    cooked::LightKind,
    shader::{
        Binding, BindingKind, ShaderArtifact, ShaderLibrary, ShaderStage, ShaderVariant, Stage,
        VariantValue,
    },
    uid::builtin_uids,
};
use crate::foundation::math::{Mat4, Vec3};
use crate::foundation::{Error, Result, TargetId};
use crate::render::{Frame, RenderTarget, TargetKind, cache::GpuResourceCache, graph::RenderGraph};
use crate::rhi::{gfx, gpu};
use std::collections::{BTreeMap, HashMap, HashSet};

#[path = "draw_resources.rs"]
mod draw_resources;
use draw_resources::DrawResources;

#[path = "post.rs"]
mod post;
const SCENE_COLOR: gfx::Format = gfx::Format::Rgba16Float;
const DEPTH: gfx::Format = gfx::Format::Depth24;
const SHADOW_DEPTH: gfx::Format = gfx::Format::Depth32Float;
const OFFSCREEN: gfx::Format = gfx::Format::Rgba8;
const VERTEX_STRIDE: u64 = 48;
const MAX_ACTIVE_FRAMES: usize = 2;

#[derive(Clone, Copy)]
pub struct PbrShaders<'a> {
    library: &'a ShaderLibrary,
    native_artifacts: bool,
}

impl<'a> PbrShaders<'a> {
    pub fn web(library: &'a ShaderLibrary) -> Self {
        Self {
            library,
            native_artifacts: false,
        }
    }

    /// # Safety
    /// The library must contain only native artifacts emitted by Falx's build for the running
    /// executable. The bytecode must match its reflected bindings, stages and entry points.
    pub unsafe fn embedded_native(library: &'a ShaderLibrary) -> Self {
        Self {
            library,
            native_artifacts: true,
        }
    }

    fn stage(self, variant: &'a ShaderVariant, kind: Stage) -> Result<StageProgram<'a>> {
        let stage = variant
            .stages
            .iter()
            .find(|stage| stage.kind == kind)
            .ok_or_else(|| {
                Error(format!(
                    "shader {} pass {} has no {kind:?} stage",
                    variant.shader, variant.pass
                ))
            })?;
        let source = match &stage.artifact {
            ShaderArtifact::Wgsl(path) => gpu::ShaderSource::Wgsl(
                self.library
                    .sources
                    .get(path)
                    .ok_or_else(|| Error(format!("missing WGSL module {path}")))?,
            ),
            ShaderArtifact::Dxil(bytes) if self.native_artifacts => unsafe {
                gpu::ShaderSource::dxil(bytes)
            },
            ShaderArtifact::Spirv(words) if self.native_artifacts => unsafe {
                gpu::ShaderSource::spirv(words)
            },
            _ => {
                return Err(Error(
                    "native shader artifact outside embedded shader library".into(),
                ));
            }
        };
        Ok(StageProgram {
            source,
            stage,
            constants: stage
                .constants
                .iter()
                .map(|(name, value)| (name.as_str(), *value))
                .collect(),
        })
    }

    fn forward(
        self,
        shader_uid: crate::fileloader::uid::AssetUid,
        use_base_color_texture: bool,
        use_alpha_mask: bool,
        double_sided: bool,
    ) -> Result<PipelineKey> {
        let b_tex = VariantValue::Bool(use_base_color_texture);
        let b_mask = VariantValue::Bool(use_alpha_mask);
        let find_for = |shader_name: Option<&str>| -> Option<usize> {
            let match_shader = |v: &ShaderVariant| match shader_name {
                Some(name) => v.shader == name,
                None => true,
            };
            self.library
                .variants
                .iter()
                .enumerate()
                .find(|(_, v)| {
                    v.role == "forward_opaque"
                        && match_shader(v)
                        && v.values.get("USE_BASE_COLOR_TEXTURE") == Some(&b_tex)
                        && (v.values.get("USE_ALPHA_MASK") == Some(&b_mask)
                            || (!use_alpha_mask && !v.values.contains_key("USE_ALPHA_MASK")))
                })
                .or_else(|| {
                    self.library.variants.iter().enumerate().find(|(_, v)| {
                        v.role == "forward_opaque"
                            && match_shader(v)
                            && v.values.get("USE_BASE_COLOR_TEXTURE") == Some(&b_tex)
                    })
                })
                .or_else(|| {
                    self.library
                        .variants
                        .iter()
                        .enumerate()
                        .find(|(_, v)| v.role == "forward_opaque" && match_shader(v))
                })
                .map(|(i, _)| i)
        };

        let requested_name = self
            .library
            .shader_uids
            .get(&shader_uid.to_canonical())
            .map(String::as_str);
        let variant = requested_name
            .and_then(|name| find_for(Some(name)))
            .or_else(|| find_for(Some("engine/lit.shader.toml")))
            .or_else(|| find_for(None))
            .ok_or_else(|| Error("shader library missing forward_opaque variant".into()))?;
        Ok(PipelineKey {
            variant,
            color: Some(SCENE_COLOR),
            cull_override: double_sided.then_some(gfx::CullMode::None),
        })
    }

    fn shadow(self) -> Option<PipelineKey> {
        self.library
            .variants
            .iter()
            .enumerate()
            .find(|(_, v)| v.role == "shadow_depth")
            .map(|(variant, _)| PipelineKey {
                variant,
                color: None,
                cull_override: None,
            })
    }

    fn skybox(self) -> Option<PipelineKey> {
        self.library
            .variants
            .iter()
            .enumerate()
            .find(|(_, v)| v.role == "skybox")
            .map(|(variant, _)| PipelineKey {
                variant,
                color: Some(SCENE_COLOR),
                cull_override: None,
            })
    }

    fn tone_map(self, color: gfx::Format) -> Result<PipelineKey> {
        let output_srgb =
            VariantValue::Bool(matches!(color, gfx::Format::Rgba8 | gfx::Format::Bgra8));
        let (variant, _) = self
            .library
            .variants
            .iter()
            .enumerate()
            .find(|(_, v)| {
                v.role == "tone_map" && v.values.get("OUTPUT_SRGB") == Some(&output_srgb)
            })
            .ok_or_else(|| Error("missing tone_map shader variant".into()))?;
        Ok(PipelineKey {
            variant,
            color: Some(color),
            cull_override: None,
        })
    }
}

struct StageProgram<'a> {
    source: gpu::ShaderSource<'a>,
    stage: &'a ShaderStage,
    constants: Vec<(&'a str, f64)>,
}

impl<'a> StageProgram<'a> {
    fn as_gpu(&self) -> gpu::ShaderStage<'_> {
        gpu::ShaderStage {
            source: self.source,
            entry: &self.stage.entry,
            constants: &self.constants,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct PipelineKey {
    variant: usize,
    color: Option<gfx::Format>,
    cull_override: Option<gfx::CullMode>,
}

struct Pipeline {
    raw: gfx::GraphicsPipeline,
    layout: gpu::BindGroupLayout,
    bindings: Vec<Binding>,
}

struct TargetTextures {
    size: [u32; 2],
    shadow_size: u32,
    _color: gfx::Texture,
    color_view: gfx::TextureView,
    _depth: gfx::Texture,
    depth_view: gfx::TextureView,
    _shadow: gfx::Texture,
    shadow_view: gfx::TextureView,
    output: Option<(gfx::Texture, gfx::TextureView)>,
}

#[derive(Default)]
struct FrameSlot {
    submission: Option<gpu::SubmissionId>,
    targets: HashMap<TargetId, TargetTextures>,
    resources: DrawResources,
}

struct ShadowDraw {
    pipeline: gfx::GraphicsPipeline,
    bindings: gfx::Bindings,
    vertex_buffer: gfx::Buffer,
    vertex_bytes: u64,
    index_buffer: gfx::Buffer,
    index_bytes: u64,
    first_index: u32,
    index_count: u32,
    base_vertex: i32,
}

struct ForwardDraw {
    pipeline: gfx::GraphicsPipeline,
    bindings: gfx::Bindings,
    vertex_buffer: gfx::Buffer,
    vertex_bytes: u64,
    index_buffer: gfx::Buffer,
    index_bytes: u64,
    first_index: u32,
    index_count: u32,
    base_vertex: i32,
}

struct SkyDraw {
    pipeline: gfx::GraphicsPipeline,
    bindings: gfx::Bindings,
}

type PreparedPassDraws = (
    Vec<ShadowDraw>,
    Vec<ForwardDraw>,
    Vec<ForwardDraw>,
    Option<SkyDraw>,
    Option<ToneDraw>,
);

struct ToneDraw {
    pipeline: gfx::GraphicsPipeline,
    bindings: gfx::Bindings,
}

enum PassWork {
    Shadow {
        depth_view: gfx::TextureView,
        draws: Vec<ShadowDraw>,
    },
    Forward {
        label: &'static str,
        color_view: Option<gfx::TextureView>,
        depth_view: gfx::TextureView,
        clear: [f32; 4],
        draws: Vec<ForwardDraw>,
    },
    Skybox {
        color_view: gfx::TextureView,
        depth_view: gfx::TextureView,
        draw: Option<SkyDraw>,
    },
    ToneMap {
        label: &'static str,
        target_view: gfx::TextureView,
        draw: ToneDraw,
    },
}

#[derive(Default)]
pub struct PbrRenderer {
    device: Option<gfx::DeviceId>,
    pipelines: HashMap<PipelineKey, Pipeline>,
    cache: GpuResourceCache,
    frames: Vec<FrameSlot>,
    last_prewarmed: bool,
    history: HashMap<u64, post::State>,
    pass_count: usize,
    warning: Option<&'static str>,
}

impl PbrRenderer {
    pub fn last_pass_count(&self) -> usize {
        self.pass_count
    }
    /// Bytes in live post-processing images, including both history banks.
    pub fn transient_bytes(&self) -> u64 {
        self.history.values().map(post::State::bytes).sum()
    }
    pub fn post_warning(&self) -> Option<&'static str> {
        self.warning
    }

    pub fn last_frame_prewarmed(&self) -> bool {
        self.last_prewarmed
    }

    pub fn output(&self, id: TargetId) -> Option<&gfx::Texture> {
        self.frames
            .iter()
            .rev()
            .find_map(|slot| slot.targets.get(&id)?.output.as_ref().map(|(t, _)| t))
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
            self.history.clear();
            self.device = Some(device.id());
        }
        self.cache.ensure_device(device)?;

        // Keep the authored settings untouched when the device cannot sample depth.
        let fallback;
        let frame = if frame.pbr_passes.iter().any(|p| p.post_process.enabled())
            && !device.supports_texture(
                SHADOW_DEPTH,
                gpu::TextureUsage::SAMPLED | gpu::TextureUsage::RENDER_ATTACHMENT,
            ) {
            if self.warning.is_none() {
                let reason = "Sampled depth unavailable: disabling TAA, AO, motion blur and DOF";
                self.warning = Some(reason);
                log::warn!("{reason}");
            }
            let mut compatible = frame.clone();
            for p in &mut compatible.pbr_passes {
                let s = &mut p.post_process;
                s.taa = false;
                s.ao = false;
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

        self.prewarm(device, shaders, frame, present_format)?;
        self.last_prewarmed = true;

        let acquired = if let Some(target) = present_target {
            match device.surface().acquire(target.width, target.height)? {
                Some(img) => Some(img),
                None => return Ok(false),
            }
        } else {
            None
        };

        // acquire_slot guarantees the GPU is done reading these buffers.
        // Keep one cursor across all views and discard partial state on error.
        let mut resources = std::mem::take(&mut self.frames[slot_idx].resources);
        let mut pending = HashMap::new();
        let mut count = 0;
        let mut encoder = device.encoder();
        for pass in &frame.pbr_passes {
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
            ensure_target_textures(
                device,
                &mut self.frames[slot_idx].targets,
                pass.target,
                size,
                shadow_size,
            )?;

            let (color_view, depth_view, shadow_view, out_view) = {
                let t = &self.frames[slot_idx].targets[&pass.target.id];
                let ov = match pass.target.kind {
                    TargetKind::Present => acquired.as_ref().unwrap().color.clone(),
                    TargetKind::Texture => t.output.as_ref().unwrap().1.clone(),
                };
                (
                    t.color_view.clone(),
                    t.depth_view.clone(),
                    t.shadow_view.clone(),
                    ov,
                )
            };

            let mut graph = RenderGraph::default();
            let shadow_res = graph.transient("shadow_map");
            let color_res = graph.transient("scene_color");
            let depth_res = graph.transient("scene_depth");
            let sky_color_res = graph.transient("scene_color_sky");
            let out_res = graph.import("output");
            let effects = if pass.post_process.enabled() {
                Some(post::prepare(
                    device,
                    shaders,
                    self,
                    pass,
                    size,
                    output_format,
                    &mut graph,
                    (sky_color_res, &color_view),
                    (out_res, &out_view),
                    &mut resources,
                )?)
            } else {
                None
            };
            let (shadow_draws, pre_draws, forward_draws, sky_draw, tone_draw) = self.prepare_pass(
                device,
                shaders,
                pass,
                size,
                shadow_size,
                output_format,
                &color_view,
                &shadow_view,
                &mut resources,
                effects.as_ref(),
            )?;
            let mut forward_reads = vec![shadow_res];
            if let Some(fx) = effects {
                if let Some(pre) = fx.geometry {
                    graph.add_pass(
                        pre.role,
                        &[],
                        &pre.writes,
                        PassWork::Forward {
                            label: pre.role,
                            color_view: pre.velocity,
                            depth_view: pre.depth,
                            clear: [0.; 4],
                            draws: pre_draws,
                        },
                    );
                }
                if let Some((id, _)) = fx.ao {
                    forward_reads.push(id);
                }
                pending.insert(pass.view_key, fx.next);
            }
            graph.add_pass(
                "ShadowMap",
                &[],
                &[shadow_res],
                PassWork::Shadow {
                    depth_view: shadow_view,
                    draws: shadow_draws,
                },
            );
            graph.add_pass(
                "ForwardOpaque",
                &forward_reads,
                &[color_res, depth_res],
                PassWork::Forward {
                    label: "ForwardOpaque",
                    color_view: Some(color_view.clone()),
                    depth_view: depth_view.clone(),
                    clear: pass.clear,
                    draws: forward_draws,
                },
            );
            graph.add_pass(
                "Skybox",
                &[color_res, depth_res],
                &[sky_color_res],
                PassWork::Skybox {
                    color_view,
                    depth_view,
                    draw: sky_draw,
                },
            );
            if let Some(tone_draw) = tone_draw {
                graph.add_pass(
                    "ToneMap",
                    &[sky_color_res],
                    &[out_res],
                    PassWork::ToneMap {
                        label: "ToneMap",
                        target_view: out_view,
                        draw: tone_draw,
                    },
                );
            }
            let ordered = graph.compile()?;
            count += ordered.len();
            for work in ordered {
                record_work(&mut encoder, work);
            }
        }

        let cmd = encoder.finish();
        let submission = device.queue().submit(vec![cmd])?;
        resources.finish();
        self.frames[slot_idx].resources = resources;
        self.frames[slot_idx].submission = Some(submission);
        self.history = pending;
        self.pass_count = count;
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
    ) -> Result<()> {
        let mut keys = HashSet::new();
        if let Some(k) = shaders.shadow() {
            keys.insert(k);
        }
        if let Some(k) = shaders.skybox() {
            keys.insert(k);
        }
        for pass in &frame.pbr_passes {
            let out_fmt = match pass.target.kind {
                TargetKind::Present => present_format.unwrap_or(OFFSCREEN),
                TargetKind::Texture => OFFSCREEN,
            };
            if pass.post_process.enabled() {
                post::Plan::new(&pass.post_process, [pass.target.width, pass.target.height])
                    .warm(shaders, out_fmt, &mut keys)?;
            } else {
                keys.insert(shaders.tone_map(out_fmt)?);
            }
            // Warm default opaque variants + variants needed by live materials.
            keys.insert(shaders.forward(builtin_uids::lit_shader(), false, false, false)?);
            for obj in &pass.objects {
                let mesh = self.cache.mesh(device, &pass.assets, obj.mesh)?;
                let sub_mats: Vec<_> = mesh
                    .submeshes
                    .iter()
                    .enumerate()
                    .map(|(i, sub)| {
                        obj.materials
                            .get(i)
                            .and_then(|o| *o)
                            .map(|h| h.uid)
                            .or(sub.default_material)
                            .unwrap_or_else(builtin_uids::default_material)
                    })
                    .collect();
                for mat_uid in sub_mats {
                    let mat = self.cache.material(device, &pass.assets, mat_uid)?;
                    keys.insert(shaders.forward(
                        mat.shader_uid,
                        mat.use_base_color_texture,
                        mat.use_alpha_mask,
                        mat.double_sided,
                    )?);
                }
            }
        }
        for key in keys {
            if let std::collections::hash_map::Entry::Vacant(e) = self.pipelines.entry(key) {
                e.insert(build_pipeline(device, shaders, key)?);
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_pass(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        pass: &PbrPass,
        size: [u32; 2],
        shadow_size: u32,
        output_format: gfx::Format,
        color_view: &gfx::TextureView,
        shadow_view: &gfx::TextureView,
        resources: &mut DrawResources,
        effects: Option<&post::Prepared>,
    ) -> Result<PreparedPassDraws> {
        let aspect = size[0] as f32 / size[1].max(1) as f32;
        let view_proj = effects
            .map(post::Prepared::view_proj)
            .unwrap_or_else(|| pass.camera.projection(aspect).view_projection());
        let pre = effects.and_then(|p| p.geometry.as_ref());
        let exposure = if effects.is_some() {
            1.0
        } else {
            pass.exposure
        };
        let inv_view_proj = view_proj.inverse();

        // Compute directional light + shadow light-space matrix + up to 8 punctual lights.
        let (sun_dir, sun_color, shadow_enabled, shadow_bias, shadow_vp, punctual) =
            collect_lights(pass);

        // Resolve IBL (or neutral fallbacks)
        let (sky_view, irr_view, pre_view, pre_max_mip, brdf_view, ibl_sampler, has_ibl) =
            if let Some(ibl_h) = pass.environment.ibl
                && let Some(gpu_ibl) = self.cache.ibl(device, &pass.assets, ibl_h)?
            {
                (
                    gpu_ibl.skybox_view.clone(),
                    gpu_ibl.irradiance_view.clone(),
                    gpu_ibl.prefilter_view.clone(),
                    gpu_ibl.prefilter_max_mip,
                    gpu_ibl.brdf_lut_view.clone(),
                    gpu_ibl.sampler.clone(),
                    1.0_f32,
                )
            } else {
                let fb = self.cache.fallbacks();
                (
                    fb.neutral_cube_view.clone(),
                    fb.neutral_cube_view.clone(),
                    fb.neutral_cube_view.clone(),
                    0.0_f32,
                    fb.white_view.clone(),
                    fb.clamp_sampler.clone(),
                    0.0_f32,
                )
            };

        // Upload shared view uniform (736 bytes).
        let view_bytes = pack_view_uniform(
            view_proj,
            shadow_vp,
            pass.camera.eye,
            sun_dir,
            sun_color,
            punctual.len() as u32,
            shadow_enabled,
            shadow_bias,
            1.0 / shadow_size as f32,
            pass.environment.ambient_color,
            pass.environment.ambient_intensity,
            pass.environment.ibl_intensity,
            pre_max_mip,
            exposure,
            has_ibl,
            &punctual,
        );
        let view_buf = resources.uniform(device, &view_bytes)?;

        let shadow_view_buf = resources.uniform(device, &matrix_bytes(shadow_vp))?;

        let shadow_key = shaders.shadow();
        let mut shadow_draws = Vec::new();
        let mut forward_draws = Vec::new();
        let mut pre_draws = Vec::new();

        for obj in &pass.objects {
            let mut obj_bytes = Vec::with_capacity(128);
            obj_bytes.extend_from_slice(&matrix_bytes(obj.model));
            obj_bytes.extend_from_slice(&matrix_bytes(obj.normal_to_world));
            if pre.is_some() {
                post::append_previous(
                    &mut obj_bytes,
                    self.history.get(&pass.view_key),
                    pass,
                    size,
                    obj,
                );
            }
            let obj_buf = resources.uniform(device, &obj_bytes)?;

            let (vb, vbytes, ib, ibytes, submeshes) = {
                let m = self.cache.mesh(device, &pass.assets, obj.mesh)?;
                (
                    m.vertex_buffer.clone(),
                    m.vertex_bytes,
                    m.index_buffer.clone(),
                    m.index_bytes,
                    m.submeshes.clone(),
                )
            };

            if shadow_enabled
                && obj.cast_shadow
                && let Some(sk) = shadow_key
                && let Some(sp) = self.pipelines.get(&sk)
            {
                let bg = resources.bindings(
                    device,
                    sp,
                    &[("shadow", &shadow_view_buf), ("object", &obj_buf)],
                    &[],
                    &[],
                )?;
                for sub in &submeshes {
                    shadow_draws.push(ShadowDraw {
                        pipeline: sp.raw.clone(),
                        bindings: bg.clone(),
                        vertex_buffer: vb.clone(),
                        vertex_bytes: vbytes,
                        index_buffer: ib.clone(),
                        index_bytes: ibytes,
                        first_index: sub.first_index,
                        index_count: sub.index_count,
                        base_vertex: sub.base_vertex,
                    });
                }
            }

            for (slot_idx, sub) in submeshes.iter().enumerate() {
                let mat_uid = obj
                    .materials
                    .get(slot_idx)
                    .and_then(|o| *o)
                    .map(|h| h.uid)
                    .or(sub.default_material)
                    .unwrap_or_else(builtin_uids::default_material);

                let (mat_buf, shader_uid, use_bc, use_mask, double_sided, tex_uids) = {
                    let m = self.cache.material(device, &pass.assets, mat_uid)?;
                    (
                        m.uniform_buffer.clone(),
                        m.shader_uid,
                        m.use_base_color_texture,
                        m.use_alpha_mask,
                        m.double_sided,
                        [
                            m.base_color_tex,
                            m.normal_tex,
                            m.mr_tex,
                            m.occlusion_tex,
                            m.emissive_tex,
                        ],
                    )
                };

                let resolve_tex =
                    |cache: &mut GpuResourceCache,
                     uid: Option<crate::fileloader::uid::AssetUid>,
                     fallback_kind: u8|
                     -> Result<(gfx::TextureView, Option<gfx::Sampler>)> {
                        if let Some(u) = uid
                            && let Some(gt) = cache.texture_by_uid(device, &pass.assets, u)?
                        {
                            return Ok((gt.view.clone(), Some(gt.sampler.clone())));
                        }
                        let fb = cache.fallbacks();
                        let v = match fallback_kind {
                            1 => fb.flat_normal_view.clone(),
                            2 => fb.black_view.clone(),
                            _ => fb.white_view.clone(),
                        };
                        Ok((v, None))
                    };

                let (bc_view, bc_samp) = resolve_tex(&mut self.cache, tex_uids[0], 0)?;
                let (norm_view, _) = resolve_tex(&mut self.cache, tex_uids[1], 1)?;
                let (mr_view, _) = resolve_tex(&mut self.cache, tex_uids[2], 0)?;
                let (occ_view, _) = resolve_tex(&mut self.cache, tex_uids[3], 0)?;
                let (emi_view, _) = resolve_tex(&mut self.cache, tex_uids[4], 2)?;
                let fb = self.cache.fallbacks();
                let mat_sampler = bc_samp.unwrap_or_else(|| fb.linear_sampler.clone());
                let shadow_sampler = fb.shadow_sampler.clone();

                if let Some(pre) = pre {
                    let pipe = &self.pipelines[&pre.pipeline(shaders, double_sided)?];
                    let flags = usize::from(use_mask)
                        + 2 * usize::from(shader_uid == builtin_uids::lit_shader());
                    let bindings = resources.bindings(
                        device,
                        pipe,
                        &[
                            ("geometry", &pre.uniform),
                            ("instance", &obj_buf),
                            ("surface", &mat_buf),
                            ("mask", &pre.masks[flags]),
                        ],
                        &[("albedo", &bc_view)],
                        &[("linear_sampler", &mat_sampler)],
                    )?;
                    pre_draws.push(ForwardDraw {
                        pipeline: pipe.raw.clone(),
                        bindings,
                        vertex_buffer: vb.clone(),
                        vertex_bytes: vbytes,
                        index_buffer: ib.clone(),
                        index_bytes: ibytes,
                        first_index: sub.first_index,
                        index_count: sub.index_count,
                        base_vertex: sub.base_vertex,
                    });
                }
                let fkey = shaders.forward(shader_uid, use_bc, use_mask, double_sided)?;
                let fp = &self.pipelines[&fkey];
                let bg = resources.bindings(
                    device,
                    fp,
                    &[
                        ("view", &view_buf),
                        ("object", &obj_buf),
                        ("material", &mat_buf),
                    ],
                    &[
                        ("base_color_texture", &bc_view),
                        ("normal_texture", &norm_view),
                        ("mr_texture", &mr_view),
                        ("occlusion_texture", &occ_view),
                        ("emissive_texture", &emi_view),
                        ("shadow_map", shadow_view),
                        ("irradiance_map", &irr_view),
                        ("prefilter_map", &pre_view),
                        ("brdf_lut", &brdf_view),
                        (
                            "screen_ao",
                            effects
                                .and_then(|p| p.ao.as_ref())
                                .map_or(&fb.white_view, |a| &a.1),
                        ),
                    ],
                    &[
                        ("base_color_sampler", &mat_sampler),
                        ("shadow_sampler", &shadow_sampler),
                        ("ibl_sampler", &ibl_sampler),
                    ],
                )?;

                forward_draws.push(ForwardDraw {
                    pipeline: fp.raw.clone(),
                    bindings: bg,
                    vertex_buffer: vb.clone(),
                    vertex_bytes: vbytes,
                    index_buffer: ib.clone(),
                    index_bytes: ibytes,
                    first_index: sub.first_index,
                    index_count: sub.index_count,
                    base_vertex: sub.base_vertex,
                });
            }
        }

        // Skybox draw
        let sky_draw = if let Some(sk) = shaders.skybox()
            && let Some(sp) = self.pipelines.get(&sk)
        {
            let mut sky_bytes = Vec::with_capacity(112);
            sky_bytes.extend_from_slice(&matrix_bytes(inv_view_proj));
            for f in [
                pass.camera.eye[0],
                pass.camera.eye[1],
                pass.camera.eye[2],
                1.0,
                pass.environment.skybox_intensity,
                exposure,
                has_ibl,
                0.0,
                pass.environment.ambient_color[0] * pass.environment.ambient_intensity,
                pass.environment.ambient_color[1] * pass.environment.ambient_intensity,
                pass.environment.ambient_color[2] * pass.environment.ambient_intensity,
                1.0,
            ] {
                sky_bytes.extend_from_slice(&f.to_le_bytes());
            }
            let sky_buf = resources.uniform(device, &sky_bytes)?;
            let bg = resources.bindings(
                device,
                sp,
                &[("sky", &sky_buf)],
                &[("skybox_map", &sky_view)],
                &[("skybox_sampler", &ibl_sampler)],
            )?;
            Some(SkyDraw {
                pipeline: sp.raw.clone(),
                bindings: bg,
            })
        } else {
            None
        };

        if effects.is_some() {
            return Ok((shadow_draws, pre_draws, forward_draws, sky_draw, None));
        }
        // ToneMap draw
        let tk = shaders.tone_map(output_format)?;
        let tp = &self.pipelines[&tk];
        let tbg = bind_by_name(device, tp, &[], &[("scene_color", color_view)], &[])?;
        let tone_draw = ToneDraw {
            pipeline: tp.raw.clone(),
            bindings: tbg,
        };

        Ok((
            shadow_draws,
            pre_draws,
            forward_draws,
            sky_draw,
            Some(tone_draw),
        ))
    }
}

fn record_work(encoder: &mut gpu::CommandEncoder, work: PassWork) {
    match work {
        PassWork::Shadow { depth_view, draws } => {
            let mut pass = encoder.render_pass(gpu::RenderPassDesc {
                label: "ShadowMap",
                colors: &[],
                depth: Some(gpu::DepthAttachment {
                    view: &depth_view,
                    load: gpu::LoadOp::Clear(1.0),
                    store: gpu::StoreOp::Store,
                }),
            });
            for d in &draws {
                pass.set_pipeline(&d.pipeline);
                pass.set_bind_group(0, &d.bindings);
                pass.set_vertex_buffer(0, &d.vertex_buffer, 0..d.vertex_bytes);
                pass.set_index_buffer(&d.index_buffer, 0..d.index_bytes, gpu::IndexFormat::U32);
                pass.draw_indexed(
                    d.first_index..d.first_index + d.index_count,
                    d.base_vertex,
                    0..1,
                );
            }
        }
        PassWork::Forward {
            label,
            color_view,
            depth_view,
            clear,
            draws,
        } => {
            let attachment = color_view.as_ref().map(|view| gpu::ColorAttachment {
                view,
                resolve: None,
                load: gpu::LoadOp::Clear(clear),
                store: gpu::StoreOp::Store,
            });
            let mut pass = encoder.render_pass(gpu::RenderPassDesc {
                label,
                colors: attachment.as_slice(),
                depth: Some(gpu::DepthAttachment {
                    view: &depth_view,
                    load: gpu::LoadOp::Clear(1.0),
                    store: gpu::StoreOp::Store,
                }),
            });
            for d in &draws {
                pass.set_pipeline(&d.pipeline);
                pass.set_bind_group(0, &d.bindings);
                pass.set_vertex_buffer(0, &d.vertex_buffer, 0..d.vertex_bytes);
                pass.set_index_buffer(&d.index_buffer, 0..d.index_bytes, gpu::IndexFormat::U32);
                pass.draw_indexed(
                    d.first_index..d.first_index + d.index_count,
                    d.base_vertex,
                    0..1,
                );
            }
        }
        PassWork::Skybox {
            color_view,
            depth_view,
            draw,
        } => {
            let Some(d) = draw else {
                return;
            };
            let mut pass = encoder.render_pass(gpu::RenderPassDesc {
                label: "Skybox",
                colors: &[gpu::ColorAttachment {
                    view: &color_view,
                    resolve: None,
                    load: gpu::LoadOp::Load,
                    store: gpu::StoreOp::Store,
                }],
                depth: Some(gpu::DepthAttachment {
                    view: &depth_view,
                    load: gpu::LoadOp::Load,
                    store: gpu::StoreOp::Discard,
                }),
            });
            pass.set_pipeline(&d.pipeline);
            pass.set_bind_group(0, &d.bindings);
            pass.draw(0..3, 0..1);
        }
        PassWork::ToneMap {
            label,
            target_view,
            draw,
        } => {
            let mut pass = encoder.render_pass(gpu::RenderPassDesc {
                label,
                colors: &[gpu::ColorAttachment {
                    view: &target_view,
                    resolve: None,
                    load: gpu::LoadOp::Clear([0.0, 0.0, 0.0, 1.0]),
                    store: gpu::StoreOp::Store,
                }],
                depth: None,
            });
            pass.set_pipeline(&draw.pipeline);
            pass.set_bind_group(0, &draw.bindings);
            pass.draw(0..3, 0..1);
        }
    }
}

fn ensure_target_textures(
    device: &dyn gpu::Device,
    map: &mut HashMap<TargetId, TargetTextures>,
    target: RenderTarget,
    size: [u32; 2],
    shadow_size: u32,
) -> Result<()> {
    let needs = map
        .get(&target.id)
        .is_none_or(|t| t.size != size || t.shadow_size != shadow_size);
    if !needs {
        return Ok(());
    }
    let color = device.texture(gpu::TextureDesc {
        size: [size[0], size[1], 1],
        dimension: gfx::Dimension::D2,
        format: SCENE_COLOR,
        usage: gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::SAMPLED,
        mip_levels: 1,
        samples: 1,
    })?;
    let color_view = device.view(&color)?;
    let depth = device.texture(gpu::TextureDesc {
        size: [size[0], size[1], 1],
        dimension: gfx::Dimension::D2,
        format: DEPTH,
        usage: gpu::TextureUsage::RENDER_ATTACHMENT,
        mip_levels: 1,
        samples: 1,
    })?;
    let depth_view = device.view_as(
        &depth,
        gpu::ViewDesc {
            aspect: gpu::TextureAspect::Depth,
            ..Default::default()
        },
    )?;
    let shadow = device.texture(gpu::TextureDesc {
        size: [shadow_size, shadow_size, 1],
        dimension: gfx::Dimension::D2,
        format: SHADOW_DEPTH,
        usage: gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::SAMPLED,
        mip_levels: 1,
        samples: 1,
    })?;
    let shadow_view = device.view_as(
        &shadow,
        gpu::ViewDesc {
            aspect: gpu::TextureAspect::Depth,
            ..Default::default()
        },
    )?;
    let output = if target.kind == TargetKind::Texture {
        let tex = device.texture(gpu::TextureDesc {
            size: [size[0], size[1], 1],
            dimension: gfx::Dimension::D2,
            format: OFFSCREEN,
            usage: gpu::TextureUsage::RENDER_ATTACHMENT
                | gpu::TextureUsage::COPY_SRC
                | gpu::TextureUsage::SAMPLED,
            mip_levels: 1,
            samples: 1,
        })?;
        let view = device.view(&tex)?;
        Some((tex, view))
    } else {
        None
    };
    map.insert(
        target.id,
        TargetTextures {
            size,
            shadow_size,
            _color: color,
            color_view,
            _depth: depth,
            depth_view,
            _shadow: shadow,
            shadow_view,
            output,
        },
    );
    Ok(())
}

fn build_pipeline(
    device: &dyn gpu::Device,
    shaders: PbrShaders<'_>,
    key: PipelineKey,
) -> Result<Pipeline> {
    let variant = &shaders.library.variants[key.variant];
    let entries: Vec<_> = variant
        .bindings
        .iter()
        .map(layout_entry)
        .collect::<Result<_>>()?;
    let layout = device.bind_group_layout(&entries)?;
    let vertex = shaders.stage(variant, Stage::Vertex)?;
    let fragment = if variant.stages.iter().any(|s| s.kind == Stage::Fragment) {
        Some(shaders.stage(variant, Stage::Fragment)?)
    } else {
        None
    };

    let mesh_attrs_full = [
        gpu::VertexAttribute {
            location: 0,
            offset: 0,
            format: gpu::VertexFormat::Float32x3,
        },
        gpu::VertexAttribute {
            location: 1,
            offset: 12,
            format: gpu::VertexFormat::Float32x3,
        },
        gpu::VertexAttribute {
            location: 2,
            offset: 24,
            format: gpu::VertexFormat::Float32x4,
        },
        gpu::VertexAttribute {
            location: 3,
            offset: 40,
            format: gpu::VertexFormat::Float32x2,
        },
    ];
    let mesh_attrs_pos = [gpu::VertexAttribute {
        location: 0,
        offset: 0,
        format: gpu::VertexFormat::Float32x3,
    }];
    let vb_layout = match variant.role.as_str() {
        "forward_opaque" | "velocity" | "pre_depth" => vec![gpu::VertexBufferLayout {
            stride: VERTEX_STRIDE,
            attributes: &mesh_attrs_full,
        }],
        "shadow_depth" => vec![gpu::VertexBufferLayout {
            stride: VERTEX_STRIDE,
            attributes: &mesh_attrs_pos,
        }],
        _ => Vec::new(),
    };

    let colors: Vec<_> = key
        .color
        .into_iter()
        .map(|format| gpu::ColorTarget {
            format,
            blend: gfx::Blend::Replace,
        })
        .collect();

    let depth = match variant.role.as_str() {
        "shadow_depth" | "velocity" | "pre_depth" => Some(gfx::DepthState {
            format: SHADOW_DEPTH,
            write: true,
            compare: gfx::DepthCompare::LessEqual,
        }),
        "forward_opaque" => Some(gfx::DepthState {
            format: DEPTH,
            write: variant.depth_write,
            compare: gfx::DepthCompare::Less,
        }),
        "skybox" => Some(gfx::DepthState {
            format: DEPTH,
            write: false,
            compare: gfx::DepthCompare::LessEqual,
        }),
        _ => None,
    };

    let cull = key.cull_override.unwrap_or(match variant.cull.as_str() {
        "back" => gfx::CullMode::Back,
        "front" => gfx::CullMode::Front,
        _ => gfx::CullMode::None,
    });

    let raw = device.graphics_pipeline(&gpu::GraphicsPipelineDesc {
        label: &variant.pass,
        vertex: vertex.as_gpu(),
        fragment: fragment.as_ref().map(StageProgram::as_gpu),
        layout: std::slice::from_ref(&layout),
        vertex_buffers: &vb_layout,
        colors: &colors,
        depth,
        topology: gfx::Topology::TriangleList,
        cull,
        samples: 1,
    })?;

    Ok(Pipeline {
        raw,
        layout,
        bindings: variant.bindings.clone(),
    })
}

fn layout_entry(binding: &Binding) -> Result<gpu::BindingLayoutEntry> {
    let visibility = binding
        .stages
        .iter()
        .map(|s| match s {
            Stage::Vertex => gpu::ShaderStages::VERTEX,
            Stage::Fragment => gpu::ShaderStages::FRAGMENT,
            Stage::Compute => gpu::ShaderStages::COMPUTE,
        })
        .reduce(|a, b| a | b)
        .unwrap_or(gpu::ShaderStages::FRAGMENT);
    let kind = match binding.kind {
        BindingKind::Uniform => gpu::BindingKind::Uniform,
        BindingKind::Storage { read_only } => gpu::BindingKind::Storage { read_only },
        BindingKind::Texture2D => gpu::BindingKind::Texture2D,
        BindingKind::Texture3D => gpu::BindingKind::Texture3D,
        BindingKind::TextureCube => gpu::BindingKind::TextureCube,
        BindingKind::DepthTexture2D => gpu::BindingKind::DepthTexture2D,
        BindingKind::Sampler => gpu::BindingKind::Sampler,
        BindingKind::ComparisonSampler => gpu::BindingKind::ComparisonSampler,
    };
    Ok(gpu::BindingLayoutEntry {
        binding: binding.binding,
        visibility,
        kind,
    })
}

fn bind_by_name(
    device: &dyn gpu::Device,
    pipeline: &Pipeline,
    buffers: &[(&str, &gfx::Buffer)],
    textures: &[(&str, &gfx::TextureView)],
    samplers: &[(&str, &gfx::Sampler)],
) -> Result<gfx::Bindings> {
    let mut entries = Vec::with_capacity(pipeline.bindings.len());
    for b in &pipeline.bindings {
        let resource = match b.kind {
            BindingKind::Uniform | BindingKind::Storage { .. } => {
                let (_, buf) = buffers
                    .iter()
                    .find(|(n, _)| *n == b.name)
                    .ok_or_else(|| Error(format!("missing uniform binding {}", b.name)))?;
                gpu::Binding::Buffer(buf)
            }
            BindingKind::Texture2D
            | BindingKind::Texture3D
            | BindingKind::TextureCube
            | BindingKind::DepthTexture2D => {
                let (_, view) = textures
                    .iter()
                    .find(|(n, _)| *n == b.name)
                    .ok_or_else(|| Error(format!("missing texture binding {}", b.name)))?;
                gpu::Binding::Texture(view)
            }
            BindingKind::Sampler | BindingKind::ComparisonSampler => {
                let (_, samp) = samplers
                    .iter()
                    .find(|(n, _)| *n == b.name)
                    .or_else(|| samplers.first())
                    .ok_or_else(|| Error(format!("missing sampler binding {}", b.name)))?;
                gpu::Binding::Sampler(samp)
            }
        };
        entries.push(gpu::BindingEntry {
            binding: b.binding,
            resource,
        });
    }
    device.bind_group(&pipeline.layout, &entries)
}

fn upload_uniform(device: &dyn gpu::Device, bytes: &[u8]) -> Result<gfx::Buffer> {
    let aligned = bytes.len().div_ceil(16) * 16;
    let mut padded = bytes.to_vec();
    padded.resize(aligned.max(16), 0);
    let buf = device.buffer(
        padded.len() as u64,
        gpu::BufferUsage::UNIFORM | gpu::BufferUsage::COPY_DST,
    )?;
    device.upload_buffer(&buf, 0, &padded)?;
    Ok(buf)
}

struct PackedPunctual {
    pos_kind: [f32; 4],
    dir_range: [f32; 4],
    color_intensity: [f32; 4],
    cone_params: [f32; 4],
}

#[allow(clippy::type_complexity)]
fn collect_lights(pass: &PbrPass) -> (Vec3, Vec3, bool, f32, Mat4, Vec<PackedPunctual>) {
    let mut sun_dir = Vec3::new(0.45, 0.78, 0.42).normalize();
    let mut sun_color = Vec3::new(3.2, 3.05, 2.85);
    let mut shadow_enabled = false;
    let mut shadow_bias = 0.0025_f32;
    let mut has_dir = false;
    let mut punctual = Vec::new();

    for l in &pass.lights {
        let pos = l.model.transform_point3(Vec3::ZERO);
        // Forward direction in local space is -Z.
        let forward = l
            .model
            .transform_vector3(-Vec3::Z)
            .try_normalize()
            .unwrap_or(Vec3::new(-0.45, -0.78, -0.42).normalize());
        let radiance = Vec3::from_array(l.data.color) * l.data.intensity;
        match l.data.kind {
            LightKind::Directional => {
                if !has_dir {
                    // `light_direction` in shader points FROM surface TOWARD light.
                    sun_dir = (-forward).try_normalize().unwrap_or(Vec3::Y);
                    sun_color = radiance;
                    shadow_enabled = l.data.cast_shadow;
                    shadow_bias = l.data.shadow_bias;
                    has_dir = true;
                }
            }
            LightKind::Point | LightKind::Spot => {
                if punctual.len() < 8 {
                    let kind_f = if l.data.kind == LightKind::Point {
                        1.0
                    } else {
                        2.0
                    };
                    punctual.push(PackedPunctual {
                        pos_kind: [pos.x, pos.y, pos.z, kind_f],
                        dir_range: [forward.x, forward.y, forward.z, l.data.range],
                        color_intensity: [radiance.x, radiance.y, radiance.z, 0.0],
                        cone_params: [l.data.inner_cone.cos(), l.data.outer_cone.cos(), 0.0, 0.0],
                    });
                }
            }
        }
    }

    // Build tight orthographic shadow view-projection centered on camera look_at.
    let center = Vec3::from_array(pass.camera.look_at);
    let light_pos = center + sun_dir * 20.0;
    let up = if sun_dir.y.abs() > 0.98 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    let light_view = look_at_rh(light_pos, center, up);
    let extent = 12.0_f32;
    let light_proj = orthographic_rh_zo(-extent, extent, -extent, extent, 0.5, 60.0);
    let shadow_vp = light_proj * light_view;

    (
        sun_dir,
        sun_color,
        shadow_enabled,
        shadow_bias,
        shadow_vp,
        punctual,
    )
}

#[allow(clippy::too_many_arguments)]
fn pack_view_uniform(
    view_proj: Mat4,
    shadow_vp: Mat4,
    eye: [f32; 3],
    sun_dir: Vec3,
    sun_color: Vec3,
    punctual_count: u32,
    shadow_enabled: bool,
    shadow_bias: f32,
    shadow_texel: f32,
    ambient_color: [f32; 3],
    ambient_intensity: f32,
    ibl_intensity: f32,
    prefilter_max_mip: f32,
    exposure: f32,
    has_ibl: f32,
    punctual: &[PackedPunctual],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(736);
    out.extend_from_slice(&matrix_bytes(view_proj));
    out.extend_from_slice(&matrix_bytes(shadow_vp));
    let header = [
        eye[0],
        eye[1],
        eye[2],
        1.0,
        sun_dir.x,
        sun_dir.y,
        sun_dir.z,
        0.0,
        sun_color.x,
        sun_color.y,
        sun_color.z,
        0.0,
        punctual_count as f32,
        if shadow_enabled { 1.0 } else { 0.0 },
        shadow_bias,
        shadow_texel,
        ambient_color[0] * ambient_intensity,
        ambient_color[1] * ambient_intensity,
        ambient_color[2] * ambient_intensity,
        ibl_intensity,
        prefilter_max_mip,
        exposure,
        has_ibl,
        0.0,
    ];
    for f in header {
        out.extend_from_slice(&f.to_le_bytes());
    }
    for i in 0..8 {
        if let Some(p) = punctual.get(i) {
            for f in p
                .pos_kind
                .into_iter()
                .chain(p.dir_range)
                .chain(p.color_intensity)
                .chain(p.cone_params)
            {
                out.extend_from_slice(&f.to_le_bytes());
            }
        } else {
            out.extend_from_slice(&[0_u8; 64]);
        }
    }
    debug_assert_eq!(out.len(), 736);
    out
}

fn look_at_rh(eye: Vec3, center: Vec3, up: Vec3) -> Mat4 {
    let f = (center - eye).normalize();
    let s = f.cross(up).normalize();
    let u = s.cross(f);
    Mat4::from_cols(
        glam::Vec4::new(s.x, u.x, -f.x, 0.0),
        glam::Vec4::new(s.y, u.y, -f.y, 0.0),
        glam::Vec4::new(s.z, u.z, -f.z, 0.0),
        glam::Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
}

fn orthographic_rh_zo(left: f32, right: f32, bottom: f32, top: f32, near: f32, far: f32) -> Mat4 {
    let rml = right - left;
    let tmb = top - bottom;
    let fmn = far - near;
    Mat4::from_cols(
        glam::Vec4::new(2.0 / rml, 0.0, 0.0, 0.0),
        glam::Vec4::new(0.0, 2.0 / tmb, 0.0, 0.0),
        glam::Vec4::new(0.0, 0.0, -1.0 / fmn, 0.0),
        glam::Vec4::new(
            -(right + left) / rml,
            -(top + bottom) / tmb,
            -near / fmn,
            1.0,
        ),
    )
}

#[allow(dead_code)]
fn _keep_btreemap_used(_: BTreeMap<String, VariantValue>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::uid::AssetUid;

    fn dummy_variant(shader: &str, use_tex: bool) -> ShaderVariant {
        let mut values = BTreeMap::new();
        values.insert("USE_BASE_COLOR_TEXTURE".into(), VariantValue::Bool(use_tex));
        values.insert("USE_ALPHA_MASK".into(), VariantValue::Bool(false));
        ShaderVariant {
            shader: shader.into(),
            pass: "forward".into(),
            role: "forward_opaque".into(),
            values,
            property_bindings: BTreeMap::new(),
            bindings: Vec::new(),
            stages: Vec::new(),
            cull: "back".into(),
            depth_write: true,
            blend: "opaque".into(),
        }
    }

    #[test]
    fn forward_shader_routes_by_material_uid_and_falls_back_to_builtin_lit() {
        let lit_uid = builtin_uids::lit_shader();
        let custom_uid = AssetUid::deterministic("falx.test", "/assets/shaders/custom_fx");
        let missing_uid = AssetUid::deterministic("falx.test", "/assets/shaders/missing_fx");

        let mut lib = ShaderLibrary::default();
        lib.variants
            .push(dummy_variant("engine/lit.shader.toml", false));
        lib.variants
            .push(dummy_variant("engine/lit.shader.toml", true));
        lib.variants
            .push(dummy_variant("assets/shaders/custom_fx.shader.toml", false));
        lib.variants
            .push(dummy_variant("assets/shaders/custom_fx.shader.toml", true));
        lib.shader_uids
            .insert(lit_uid.to_canonical(), "engine/lit.shader.toml".into());
        lib.shader_uids.insert(
            custom_uid.to_canonical(),
            "assets/shaders/custom_fx.shader.toml".into(),
        );

        let shaders = PbrShaders::web(&lib);
        let k_lit = shaders.forward(lit_uid, false, false, false).unwrap();
        let k_custom = shaders.forward(custom_uid, false, false, false).unwrap();
        let k_custom_tex = shaders.forward(custom_uid, true, false, false).unwrap();
        let k_fallback = shaders.forward(missing_uid, true, false, false).unwrap();

        assert_eq!(lib.variants[k_lit.variant].shader, "engine/lit.shader.toml");
        assert_eq!(
            lib.variants[k_custom.variant].shader,
            "assets/shaders/custom_fx.shader.toml"
        );
        assert_ne!(k_lit.variant, k_custom.variant);
        assert_eq!(
            lib.variants[k_custom_tex.variant].shader,
            "assets/shaders/custom_fx.shader.toml"
        );
        assert_eq!(
            lib.variants[k_fallback.variant].shader,
            "engine/lit.shader.toml"
        );
        assert_eq!(
            lib.variants[k_fallback.variant]
                .values
                .get("USE_BASE_COLOR_TEXTURE"),
            Some(&VariantValue::Bool(true))
        );
    }
}
