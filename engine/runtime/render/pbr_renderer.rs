use super::{PbrPass, matrix_bytes};
use crate::fileloader::{
    cooked::{AlphaMode, LightKind},
    shader::{
        Binding, BindingKind, ShaderArtifact, ShaderLibrary, ShaderStage, ShaderVariant, Stage,
        VariantValue,
    },
    uid::builtin_uids,
};
use crate::foundation::math::{Mat4, Vec3};
use crate::foundation::{Error, Result, TargetId};
use crate::render::{
    Frame, RenderTarget, TargetKind, cache::GpuResourceCache, graph::legacy::RenderGraph,
};
use crate::rhi::{gfx, gpu};
use std::collections::{BTreeMap, HashMap, HashSet};

#[path = "draw_resources.rs"]
mod draw_resources;
use draw_resources::DrawResources;

#[path = "optics.rs"]
mod optics;
#[path = "planar.rs"]
mod planar;
#[path = "post.rs"]
mod post;
#[path = "shadow_atlas.rs"]
mod shadow_atlas;
const SCENE_COLOR: gfx::Format = gfx::Format::Rgba16Float;
const DEPTH: gfx::Format = gfx::Format::Depth32Float;
const SHADOW_DEPTH: gfx::Format = gfx::Format::Depth32Float;
const OFFSCREEN: gfx::Format = gfx::Format::Rgba8;
const VERTEX_STRIDE: u64 = crate::fileloader::cooked::MeshVertex::STRIDE as u64;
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
        alpha: AlphaMode,
        double_sided: bool,
    ) -> Result<PipelineKey> {
        let b_tex = VariantValue::Bool(use_base_color_texture);
        let use_alpha_mask = alpha == AlphaMode::Mask;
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
            reuse_depth: false,
            variant,
            color: Some(SCENE_COLOR),
            cull_override: double_sided.then_some(gfx::CullMode::None),
            blend: match alpha {
                AlphaMode::Blend => gfx::Blend::Alpha,
                AlphaMode::Additive => gfx::Blend::Additive,
                _ => gfx::Blend::Replace,
            },
        })
    }

    fn shadow(self, mask: bool, both: bool) -> Option<PipelineKey> {
        let role = if mask { "shadow_mask" } else { "shadow_depth" };
        self.library
            .variants
            .iter()
            .enumerate()
            .find(|(_, v)| v.role == role)
            .map(|(variant, _)| PipelineKey {
                reuse_depth: false,
                variant,
                color: None,
                cull_override: both.then_some(gfx::CullMode::None),
                blend: gfx::Blend::Replace,
            })
    }

    fn skybox(self) -> Option<PipelineKey> {
        self.library
            .variants
            .iter()
            .enumerate()
            .find(|(_, v)| v.role == "skybox")
            .map(|(variant, _)| PipelineKey {
                reuse_depth: false,
                variant,
                color: Some(SCENE_COLOR),
                cull_override: None,
                blend: gfx::Blend::Replace,
            })
    }

    fn opaque_snapshot(self) -> Result<PipelineKey> {
        let variant = self
            .library
            .variants
            .iter()
            .position(|v| v.role == "opaque_snapshot")
            .ok_or_else(|| Error("missing opaque_snapshot shader for glass".into()))?;
        Ok(PipelineKey {
            reuse_depth: false,
            variant,
            color: Some(SCENE_COLOR),
            cull_override: None,
            blend: gfx::Blend::Replace,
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
            reuse_depth: false,
            variant,
            color: Some(color),
            cull_override: None,
            blend: gfx::Blend::Replace,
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
    reuse_depth: bool,
    variant: usize,
    color: Option<gfx::Format>,
    cull_override: Option<gfx::CullMode>,
    blend: gfx::Blend,
}

struct Pipeline {
    raw: gfx::GraphicsPipeline,
    layout: gpu::BindGroupLayout,
    bindings: Vec<Binding>,
}

#[derive(Default)]
struct PassFeatures {
    transmitting: HashSet<TargetId>,
    custom_vertices: HashSet<TargetId>,
    lenses: HashMap<u64, Vec<optics::Lens>>,
    casters: HashMap<u64, Vec<shadow_atlas::Caster>>,
}

struct TargetTextures {
    size: [u32; 2],
    _color: gfx::Texture,
    color_view: gfx::TextureView,
    fallback_depth: Option<(gfx::Texture, gfx::TextureView)>,
    planar: Vec<planar::Target>,
    snapshot: Option<(gfx::Texture, gfx::TextureView)>,
    output: Option<(gfx::Texture, gfx::TextureView)>,
}

#[derive(Default)]
struct FrameSlot {
    submission: Option<gpu::SubmissionId>,
    targets: HashMap<TargetId, TargetTextures>,
    resources: DrawResources,
    shadow_resources: DrawResources,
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

#[derive(Default)]
struct BackgroundDraws {
    sky: Option<ScreenDraw>,
    exterior: Option<ScreenDraw>,
    // Draw after opaque depth and sky, before HDR post processing.
    transparent: Vec<(f32, ForwardDraw)>,
}

type PreparedPassDraws = (
    Vec<ForwardDraw>,
    Vec<ForwardDraw>,
    Vec<ForwardDraw>,
    BackgroundDraws,
    Option<ScreenDraw>,
);

struct ScreenDraw {
    pipeline: gfx::GraphicsPipeline,
    bindings: gfx::Bindings,
}

enum PassWork {
    Shadow {
        depth_view: gfx::TextureView,
        tiles: Vec<shadow_atlas::Tile>,
    },
    Forward {
        reuse_depth: bool,
        label: &'static str,
        color_view: Option<gfx::TextureView>,
        depth_view: gfx::TextureView,
        clear: [f32; 4],
        draws: Vec<ForwardDraw>,
    },
    Skybox {
        color_view: gfx::TextureView,
        depth_view: gfx::TextureView,
        draw: BackgroundDraws,
    },
    ToneMap {
        label: &'static str,
        target_view: gfx::TextureView,
        draw: ScreenDraw,
        dust: Option<ScreenDraw>,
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
    atlases: HashMap<u64, shadow_atlas::Atlas>,
    pass_count: usize,
    // Advance once per frame so multiple views see the same phase.
    animation_seconds: f64,
    warning: Option<&'static str>,
    rg_capture_mode: crate::render::graph::RgCaptureMode,
    rg_last_snapshot: Option<Vec<u8>>,
}

impl PbrRenderer {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn reset_shaders(&mut self) {
        self.frames.clear();
        self.pipelines.clear();
        self.history.clear();
        self.atlases.clear();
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
    /// Bytes in live post-processing images, including both history banks.
    pub fn transient_bytes(&self) -> u64 {
        self.history.values().map(post::State::bytes).sum()
    }
    pub fn post_warning(&self) -> Option<&'static str> {
        self.warning
    }

    pub fn set_rg_capture_mode(&mut self, mode: crate::render::graph::RgCaptureMode) {
        self.rg_capture_mode = mode;
    }

    pub fn rg_capture_mode(&self) -> crate::render::graph::RgCaptureMode {
        self.rg_capture_mode
    }

    pub fn last_rg_snapshot(&self) -> Option<&[u8]> {
        self.rg_last_snapshot.as_deref()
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
            self.atlases.clear();
            self.device = Some(device.id());
        }
        self.cache.ensure_device(device)?;
        self.animation_seconds += f64::from(frame.pbr_passes[0].dt);

        // Keep the authored settings untouched when the device cannot sample depth.
        let fallback;
        let frame = if frame.pbr_passes.iter().any(|p| p.post_process.enabled())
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

        // acquire_slot guarantees the GPU is done reading these buffers.
        // Keep one cursor across all views and discard partial state on error.
        let mut resources = std::mem::take(&mut self.frames[slot_idx].resources);
        let mut shadow_resources = std::mem::take(&mut self.frames[slot_idx].shadow_resources);
        let mut atlases = HashMap::new();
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
                features.transmitting.contains(&pass.target.id),
            )?;

            let mut lights = collect_lights(pass, self.animation_seconds as f32);
            let (atlas, mut update) = shadow_atlas::Atlas::prepare(
                device,
                self.atlases.get(&pass.view_key),
                shadow_size,
                &mut lights,
                features.casters.remove(&pass.view_key).unwrap_or_default(),
                &mut shadow_resources,
            )?;
            let shadow_view = atlas.view.clone();
            atlases.insert(pass.view_key, atlas);
            let (color_view, snapshot, out_view) = {
                let t = &self.frames[slot_idx].targets[&pass.target.id];
                let ov = match pass.target.kind {
                    TargetKind::Present => acquired.as_ref().unwrap().color.clone(),
                    TargetKind::Texture => t.output.as_ref().unwrap().1.clone(),
                };
                (
                    t.color_view.clone(),
                    t.snapshot.as_ref().map(|s| s.1.clone()),
                    ov,
                )
            };

            let mut graph = RenderGraph::default();
            let shadow_res = if update.is_some() {
                graph.transient("shadow_map")
            } else {
                graph.import("shadow_map")
            };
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
                    (shadow_res, &shadow_view),
                    &lights,
                    (out_res, &out_view),
                    &mut resources,
                )?)
            } else {
                None
            };
            let aspect = size[0] as f32 / size[1].max(1) as f32;
            let view_proj = effects
                .as_ref()
                .map(post::Prepared::view_proj)
                .unwrap_or_else(|| pass.camera.projection(aspect).view_projection());
            // Reuse the exact jittered depth that drives velocity, AO and
            // reflections. A read-only attachment can also be sampled by SSR.
            let prefilled = effects
                .as_ref()
                .and_then(|fx| fx.geometry.as_ref())
                .filter(|_| !features.custom_vertices.contains(&pass.target.id));
            let reuse_depth = prefilled.is_some();
            let targets = self.frames[slot_idx]
                .targets
                .get_mut(&pass.target.id)
                .unwrap();
            let depth_view = if let Some(p) = prefilled {
                targets.fallback_depth = None;
                p.depth.clone()
            } else {
                targets.writable_depth(device)?
            };
            let captures = planar::prepare(
                device,
                pass,
                view_proj,
                size,
                features
                    .lenses
                    .get(&pass.view_key)
                    .map_or(&[], Vec::as_slice),
                &mut targets.planar,
            )?;
            let mut object_uniforms = Vec::with_capacity(pass.objects.len());
            let (_, pre_draws, forward_draws, mut sky_draw, tone_draw) = self.prepare_pass(
                device,
                shaders,
                pass,
                size,
                shadow_size,
                &lights,
                output_format,
                &color_view,
                &shadow_view,
                &mut resources,
                effects.as_ref(),
                reuse_depth,
                view_proj,
                planar::Camera::Primary(&captures),
                snapshot.as_ref(),
                update.as_mut(),
                &mut object_uniforms,
            )?;
            let mut forward_reads = vec![shadow_res];
            let clip_depth = !features.custom_vertices.contains(&pass.target.id)
                && (pass.post_process.enabled() || !captures.surfaces.is_empty())
                && shaders.shadow(true, false).is_some();
            for view in &captures.views {
                let mut prepare = |view: &planar::View| {
                    self.prepare_pass(
                        device,
                        shaders,
                        pass,
                        size,
                        shadow_size,
                        &lights,
                        output_format,
                        &view.color,
                        &shadow_view,
                        &mut resources,
                        None,
                        clip_depth,
                        view.view_proj,
                        planar::Camera::Capture(view),
                        None,
                        None,
                        &mut object_uniforms,
                    )
                };
                let (mut visibility, _, mut draws, mut background, _) = prepare(view)?;
                if let Some(diverging) = view.diverging() {
                    let (more, _, opaque, mut distant, _) = prepare(&diverging)?;
                    visibility.extend(more);
                    draws.extend(opaque);
                    // Composite translucent surfaces back to front across the focal point.
                    distant.transparent.extend(background.transparent);
                    background = distant;
                }
                let color = graph.transient("reflection_opaque");
                let depth = graph.transient("reflection_depth");
                let complete = graph.transient("planar_color");
                let mut reads = vec![shadow_res];
                let mut writes = vec![color];
                if clip_depth {
                    graph.add_pass(
                        "PlanarDepth",
                        &[],
                        &[depth],
                        PassWork::Forward {
                            reuse_depth: false,
                            label: "PlanarDepth",
                            color_view: None,
                            depth_view: view.depth.clone(),
                            clear: [0.; 4],
                            draws: visibility,
                        },
                    );
                    reads.push(depth);
                } else {
                    writes.push(depth);
                }
                graph.add_pass(
                    "PlanarOpaque",
                    &reads,
                    &writes,
                    PassWork::Forward {
                        reuse_depth: clip_depth,
                        label: "PlanarOpaque",
                        color_view: Some(view.color.clone()),
                        depth_view: view.depth.clone(),
                        clear: pass.clear,
                        draws,
                    },
                );
                graph.add_pass(
                    "PlanarBackground",
                    &[color, depth],
                    &[complete],
                    PassWork::Skybox {
                        color_view: view.color.clone(),
                        depth_view: view.depth.clone(),
                        draw: background,
                    },
                );
                forward_reads.push(complete);
            }
            let mut layers = vec![color_res, depth_res];
            if let Some(fx) = effects {
                if let Some((depth, haze)) = fx.exterior {
                    layers.push(depth);
                    sky_draw.exterior = Some(haze);
                }
                if let Some((id, _)) = &fx.reflection {
                    forward_reads.push(*id);
                }
                if let Some(pre) = fx.geometry {
                    if reuse_depth || fx.reflection.is_some() {
                        forward_reads.extend_from_slice(&pre.writes);
                    }
                    graph.add_pass(
                        pre.role,
                        &[],
                        &pre.writes,
                        PassWork::Forward {
                            reuse_depth: false,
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
            if let Some(update) = update {
                graph.add_pass(
                    "ShadowMap",
                    &[],
                    &[shadow_res],
                    PassWork::Shadow {
                        depth_view: shadow_view,
                        tiles: update.tiles,
                    },
                );
            }
            graph.add_pass(
                "ForwardOpaque",
                &forward_reads,
                &[color_res, depth_res],
                PassWork::Forward {
                    reuse_depth,
                    label: "ForwardOpaque",
                    color_view: Some(color_view.clone()),
                    depth_view: depth_view.clone(),
                    clear: pass.clear,
                    draws: forward_draws,
                },
            );
            // Keep the normal one-pass background path when there is no glass.
            // Only primary rays refract. Reflected views get the alpha fallback.
            if let Some(snapshot) = snapshot {
                let background = graph.transient("opaque_sky");
                let behind = graph.transient("behind_glass");
                graph.add_pass(
                    "Skybox",
                    &layers,
                    &[background],
                    PassWork::Skybox {
                        color_view: color_view.clone(),
                        depth_view: depth_view.clone(),
                        draw: BackgroundDraws {
                            sky: sky_draw.sky.take(),
                            exterior: sky_draw.exterior.take(),
                            ..Default::default()
                        },
                    },
                );
                let pipeline = &self.pipelines[&shaders.opaque_snapshot()?];
                let bindings = resources.bindings(
                    device,
                    pipeline,
                    &[],
                    &[("src", &color_view), ("depth_tex", &depth_view)],
                    &[],
                )?;
                graph.add_pass(
                    "OpaqueSnapshot",
                    &[background, depth_res],
                    &[behind],
                    PassWork::ToneMap {
                        label: "OpaqueSnapshot",
                        target_view: snapshot,
                        draw: ScreenDraw {
                            pipeline: pipeline.raw.clone(),
                            bindings,
                        },
                        dust: None,
                    },
                );
                layers.push(behind);
            }
            graph.add_pass(
                if features.transmitting.contains(&pass.target.id) {
                    "Transparent"
                } else {
                    "Skybox"
                },
                &layers,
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
                        dust: None,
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
        shadow_resources.finish();
        self.atlases = atlases;
        self.frames[slot_idx].shadow_resources = shadow_resources;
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
            if pass.post_process.enabled() {
                post::Plan::new(&pass.post_process, [pass.target.width, pass.target.height])
                    .warm(shaders, out_fmt, &mut keys)?;
            } else {
                keys.insert(shaders.tone_map(out_fmt)?);
            }
            let mirrors = pass
                .objects
                .iter()
                .any(|obj| obj.reflection_plane.is_some());
            // Warm default opaque variants + variants needed by live materials.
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
                        features.casters.entry(pass.view_key).or_default().push(
                            shadow_atlas::Caster {
                                model: obj.model,
                                mesh: obj.mesh.uid,
                                version: mesh_version,
                                submesh: i,
                                both: mat.double_sided,
                                mask,
                            },
                        );
                    }
                    if mat.transmissive {
                        if let Some((_, source)) = pass.assets.get_material_by_uid(mat_uid)
                            && let Some(glass) = source.transmission
                            && glass.lens_radius > 0.
                            && mat.shader_uid == builtin_uids::lit_shader()
                        {
                            features
                                .lenses
                                .entry(pass.view_key)
                                .or_default()
                                .push(optics::Lens {
                                    slot: (obj.object_key, i),
                                    model: obj.model,
                                    min,
                                    max,
                                    glass,
                                });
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
                    // A project shader can move vertices or discard pixels. Keep
                    // the independent forward depth buffer for those scenes.
                    if forward.blend == gfx::Blend::Replace {
                        if mat.shader_uid != builtin_uids::lit_shader() {
                            features.custom_vertices.insert(pass.target.id);
                        } else if pass.post_process.enabled() || mirrors {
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

    #[allow(clippy::too_many_arguments)]
    fn prepare_pass(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        pass: &PbrPass,
        size: [u32; 2],
        shadow_size: u32,
        lights: &PackedLights,
        output_format: gfx::Format,
        color_view: &gfx::TextureView,
        shadow_view: &gfx::TextureView,
        resources: &mut DrawResources,
        effects: Option<&post::Prepared>,
        reuse_depth: bool,
        view_proj: Mat4,
        camera: planar::Camera<'_>,
        snapshot: Option<&gfx::TextureView>,
        mut update: Option<&mut shadow_atlas::Update<'_>>,
        object_uniforms: &mut Vec<gfx::Buffer>,
    ) -> Result<PreparedPassDraws> {
        let mut eye = Vec3::from_array(pass.camera.eye);
        let mut forward = (Vec3::from_array(pass.camera.look_at) - eye).normalize_or_zero();
        let (primary, capture) = match camera {
            planar::Camera::Primary(p) => (Some(p), None),
            planar::Camera::Capture(view) => {
                eye = view.eye;
                forward = view.forward;
                (None, Some(view))
            }
        };
        let pre = effects.and_then(|p| p.geometry.as_ref());
        let exposure = if effects.is_some() || capture.is_some() {
            1.0
        } else {
            pass.exposure
        };
        let inv_view_proj = view_proj.inverse();

        let PackedLights {
            sun_dir,
            sun_color,
            shadow_enabled,
            shadow_bias,
            shadow_vp,
            ref punctual,
            sun_radius,
            ..
        } = *lights;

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

        // Append the probe volume after the legacy view prefix.
        let reflections = effects.and_then(|f| f.reflection.as_ref());
        let mut view_bytes = pack_view_uniform(
            view_proj,
            shadow_vp,
            eye.to_array(),
            sun_dir,
            sun_radius,
            lights.sun_baked,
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
            punctual,
            self.animation_seconds as f32,
            effects.map_or(0., |f| f.next.sample_phase()),
            pass.environment.probe,
            if capture.is_some() && pass.post_process.fog {
                // No history or SSR in a reflected camera. Carry the
                // exterior medium in its place with negative extinction.
                let [r, g, b] = pass.post_process.exterior_color;
                [r, g, b, -pass.post_process.exterior_density]
            } else {
                [
                    pass.camera.near,
                    pass.camera.far,
                    pass.post_process.ssr_distance,
                    if reflections.is_some() {
                        pass.post_process.ssr_strength
                    } else {
                        0.
                    },
                ]
            },
        );
        let mut upload_view = |plane: [f32; 4], transform: [f32; 4]| {
            view_bytes.truncate(VIEW_UNIFORM_BYTES - 32);
            for x in plane.into_iter().chain(transform) {
                view_bytes.extend_from_slice(&x.to_le_bytes());
            }
            debug_assert_eq!(view_bytes.len(), VIEW_UNIFORM_BYTES);
            resources.uniform(device, &view_bytes)
        };
        let view_buf = if let Some(view) = capture {
            upload_view(view.plane.to_array(), view.capture.to_array())?
        } else {
            upload_view([0.; 4], [0.; 4])?
        };
        let mut receiver_views = Vec::new();
        if let Some(primary) = primary {
            for view in &primary.views {
                let uniform = upload_view(view.receiver.to_array(), view.transform.to_array())?;
                receiver_views.push((uniform, &view.color));
            }
        }

        let clipped = capture.is_some() && reuse_depth;
        let depth_uniform = if let Some(v) = capture.filter(|_| clipped) {
            let (matrix, plane) = (v.view_proj, v.plane.to_array());
            let mut bytes = Vec::with_capacity(80);
            bytes.extend_from_slice(&matrix_bytes(matrix));
            for component in plane {
                bytes.extend_from_slice(&component.to_le_bytes());
            }
            Some(resources.uniform(device, &bytes)?)
        } else {
            None
        };

        let mut background = BackgroundDraws::default();
        let mut shadow_draws = Vec::new();
        let mut forward_draws = Vec::new();
        let mut pre_draws = Vec::new();

        let row = resources.begin_view(pass.objects.len());
        for (object_index, obj) in pass.objects.iter().enumerate() {
            if capture.is_some_and(|view| !view.visible(pass, obj)) {
                continue;
            }
            let receiver = primary
                .and_then(|p| p.surfaces.get(&obj.object_key))
                .map(|&index| &receiver_views[index]);
            // The authored transform is checked on every draw so undo restores
            // the bake and a moving object never carries its old lighting.
            let map = obj.lightmap.filter(|m| {
                m.baked_model
                    .is_none_or(|a| obj.model.abs_diff_eq(Mat4::from_cols_array(&a), 0.0001))
            });
            let mut lightmap = None;
            if let Some(m) = map
                && m.scale > 0.
                && let Some(texture) = self.cache.texture_by_uid(device, &pass.assets, m.texture)?
            {
                lightmap = Some(texture.view.clone());
            }
            let scale = map.filter(|_| lightmap.is_some()).map_or(0., |m| m.scale);
            // The primary pass owns the complete object record. All captures
            // use the same model, normal, lighting and lightmap address.
            let obj_buf = if capture.is_some() {
                object_uniforms[object_index].clone()
            } else {
                let mut obj_bytes = Vec::with_capacity(if pre.is_some() { 240 } else { 160 });
                obj_bytes.extend_from_slice(&matrix_bytes(obj.model));
                obj_bytes.extend_from_slice(&matrix_bytes(obj.normal_to_world));
                for value in map.map_or([0.; 4], |m| m.uv_transform).into_iter().chain([
                    scale,
                    u8::from(obj.receive_shadow) as f32,
                    0.,
                    0.,
                ]) {
                    obj_bytes.extend_from_slice(&value.to_le_bytes());
                }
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
                object_uniforms.push(obj_buf.clone());
                obj_buf
            };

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

            let slots = resources.object(row + object_index, submeshes.len());
            for (slot_idx, sub) in submeshes.iter().enumerate() {
                let slot = (obj.object_key, slot_idx);
                if capture.is_some_and(|v| v.excluded == Some(slot)) {
                    continue;
                }
                let lens = primary
                    .and_then(|p| p.lenses.get(&slot))
                    .map(|&i| &receiver_views[i]);
                let mat_uid = obj
                    .materials
                    .get(slot_idx)
                    .and_then(|o| *o)
                    .map(|h| h.uid)
                    .or(sub.default_material)
                    .unwrap_or_else(builtin_uids::default_material);

                let (mat_buf, shader_uid, use_bc, alpha, double_sided, transmissive, tex_uids) = {
                    let m = self.cache.material(device, &pass.assets, mat_uid)?;
                    (
                        m.uniform_buffer.clone(),
                        m.shader_uid,
                        m.use_base_color_texture,
                        m.alpha_mode,
                        m.double_sided,
                        m.transmissive,
                        [
                            m.base_color_tex,
                            m.normal_tex,
                            m.mr_tex,
                            m.occlusion_tex,
                            m.emissive_tex,
                            m.detail_tex,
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
                let (detail_view, _) = resolve_tex(&mut self.cache, tex_uids[5], 2)?;
                let fb = self.cache.fallbacks();
                let mat_sampler = bc_samp.unwrap_or_else(|| fb.linear_sampler.clone());
                let shadow_sampler = fb.shadow_sampler.clone();

                let use_mask = alpha == AlphaMode::Mask;
                let transparent = matches!(alpha, AlphaMode::Blend | AlphaMode::Additive);
                let draw = |pipe: &Pipeline, bindings| ForwardDraw {
                    pipeline: pipe.raw.clone(),
                    bindings,
                    vertex_buffer: vb.clone(),
                    vertex_bytes: vbytes,
                    index_buffer: ib.clone(),
                    index_bytes: ibytes,
                    first_index: sub.first_index,
                    index_count: sub.index_count,
                    base_vertex: sub.base_vertex,
                };
                if !transparent
                    && obj.cast_shadow
                    && let Some(batch) = update.as_deref_mut()
                    && let Some(key) = shaders.shadow(use_mask, double_sided)
                {
                    let pipe = &self.pipelines[&key];
                    for tile in &mut batch.tiles {
                        if !tile.visible(obj.model, sub.aabb_min, sub.aabb_max) {
                            continue;
                        }
                        let bindings = batch.resources.bindings(
                            device,
                            pipe,
                            &[
                                ("shadow", &tile.uniform),
                                ("object", &obj_buf),
                                ("surface", &mat_buf),
                            ],
                            &[("albedo", &bc_view)],
                            &[("linear_sampler", &mat_sampler)],
                        )?;
                        tile.draws.push(draw(pipe, bindings));
                    }
                }
                if !transparent
                    && let Some(shadow_view_buf) = depth_uniform.as_ref()
                    && let Some(key) = shaders.shadow(true, double_sided)
                {
                    let pipe = &self.pipelines[&key];
                    let bindings = slots[slot_idx * 2].get(
                        device,
                        pipe,
                        &[
                            ("shadow", shadow_view_buf),
                            ("object", &obj_buf),
                            ("surface", &mat_buf),
                        ],
                        &[("albedo", &bc_view)],
                        &[("linear_sampler", &mat_sampler)],
                    )?;
                    shadow_draws.push(draw(pipe, bindings));
                }
                if let Some(pre) = pre
                    && !transparent
                {
                    let pipe = &self.pipelines[&pre.pipeline(shaders, double_sided)?];
                    let flags = usize::from(use_mask)
                        + 2 * usize::from(shader_uid == builtin_uids::lit_shader());
                    let bindings = slots[slot_idx * 2].get(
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
                    pre_draws.push(draw(pipe, bindings));
                }
                let mut fkey = shaders.forward(shader_uid, use_bc, alpha, double_sided)?;
                fkey.reuse_depth = reuse_depth && !transparent;
                let fp = &self.pipelines[&fkey];
                let receiver = if transmissive { lens } else { receiver };
                let bg = slots[slot_idx * 2 + 1].get(
                    device,
                    fp,
                    &[
                        ("view", receiver.map_or(&view_buf, |r| &r.0)),
                        ("object", &obj_buf),
                        ("material", &mat_buf),
                    ],
                    &[
                        ("base_color_texture", &bc_view),
                        ("normal_texture", &norm_view),
                        ("mr_texture", &mr_view),
                        ("occlusion_texture", &occ_view),
                        ("emissive_texture", &emi_view),
                        ("detail_texture", &detail_view),
                        (
                            "reflection_depth",
                            reflections.and(pre).map_or(shadow_view, |g| &g.depth),
                        ),
                        (
                            "reflection_velocity",
                            reflections
                                .and(pre)
                                .and_then(|g| g.velocity.as_ref())
                                .unwrap_or(&fb.black_view),
                        ),
                        (
                            "reflection_history",
                            reflections.map_or(&fb.black_view, |h| &h.1),
                        ),
                        // Reuse the same binding for a mirror, lens image or thin
                        // glass snapshot; only one is sampled by a draw.
                        (
                            "planar_color",
                            if let Some((_, view)) = receiver {
                                *view
                            } else if transmissive {
                                snapshot.unwrap_or(&fb.black_view)
                            } else {
                                &fb.black_view
                            },
                        ),
                        ("lightmap", lightmap.as_ref().unwrap_or(&fb.white_view)),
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

                if transparent {
                    let center =
                        (Vec3::from_array(sub.aabb_min) + Vec3::from_array(sub.aabb_max)) * 0.5;
                    let z = (obj.model.transform_point3(center) - eye).dot(forward);
                    background.transparent.push((z, draw(fp, bg)));
                } else {
                    forward_draws.push(draw(fp, bg));
                }
            }
        }

        // Stable ordering also preserves authoring order for coplanar layers.
        background.transparent.sort_by(|a, b| b.0.total_cmp(&a.0));
        background.sky = if let Some(sk) = shaders.skybox()
            && let Some(sp) = self.pipelines.get(&sk)
        {
            let mut sky_bytes = Vec::with_capacity(112);
            sky_bytes.extend_from_slice(&matrix_bytes(inv_view_proj));
            for f in [
                eye.x,
                eye.y,
                eye.z,
                1.0,
                pass.environment.skybox_intensity,
                exposure,
                has_ibl,
                if pass.environment.probe.is_some() {
                    1.0
                } else {
                    0.0
                },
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
            Some(ScreenDraw {
                pipeline: sp.raw.clone(),
                bindings: bg,
            })
        } else {
            None
        };

        if effects.is_some() || capture.is_some() {
            return Ok((shadow_draws, pre_draws, forward_draws, background, None));
        }
        // ToneMap draw
        let tk = shaders.tone_map(output_format)?;
        let tp = &self.pipelines[&tk];
        let tbg = bind_by_name(device, tp, &[], &[("scene_color", color_view)], &[])?;
        let tone_draw = ScreenDraw {
            pipeline: tp.raw.clone(),
            bindings: tbg,
        };

        Ok((
            shadow_draws,
            pre_draws,
            forward_draws,
            background,
            Some(tone_draw),
        ))
    }
}

impl ForwardDraw {
    fn record(&self, pass: &mut gpu::RenderPass<'_>) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bindings);
        pass.set_vertex_buffer(0, &self.vertex_buffer, 0..self.vertex_bytes);
        pass.set_index_buffer(
            &self.index_buffer,
            0..self.index_bytes,
            gpu::IndexFormat::U32,
        );
        pass.draw_indexed(
            self.first_index..self.first_index + self.index_count,
            self.base_vertex,
            0..1,
        );
    }
}

fn record_work(encoder: &mut gpu::CommandEncoder, work: PassWork) {
    match work {
        PassWork::Shadow { depth_view, tiles } => {
            let mut pass = encoder.render_pass(gpu::RenderPassDesc {
                label: "ShadowMap",
                colors: &[],
                depth: Some(gpu::DepthAttachment {
                    view: &depth_view,
                    ops: Some((gpu::LoadOp::Clear(1.0), gpu::StoreOp::Store)),
                }),
            });
            for tile in &tiles {
                tile.record(&mut pass);
            }
        }
        PassWork::Forward {
            reuse_depth,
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
                    ops: (!reuse_depth).then_some((gpu::LoadOp::Clear(1.0), gpu::StoreOp::Store)),
                }),
            });
            for d in &draws {
                d.record(&mut pass);
            }
        }
        PassWork::Skybox {
            color_view,
            depth_view,
            draw,
        } => {
            if draw.sky.is_none() && draw.exterior.is_none() && draw.transparent.is_empty() {
                return;
            }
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
                    ops: None,
                }),
            });
            // Finish the distant view before glass and other translucent draws.
            for d in draw.sky.into_iter().chain(draw.exterior) {
                pass.set_pipeline(&d.pipeline);
                pass.set_bind_group(0, &d.bindings);
                pass.draw(0..3, 0..1);
            }
            for (_, d) in &draw.transparent {
                d.record(&mut pass);
            }
        }
        PassWork::ToneMap {
            label,
            target_view,
            draw,
            dust,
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
            if let Some(dust) = dust {
                // Share the fog attachment and its graph dependencies.
                pass.set_pipeline(&dust.pipeline);
                pass.set_bind_group(0, &dust.bindings);
                pass.draw(0..6, 0..post::DUST_INSTANCES);
            }
        }
    }
}

impl TargetTextures {
    // Only a pass without the built-in prepass (or with custom vertices)
    // needs a second, writable depth attachment.
    fn writable_depth(&mut self, device: &dyn gpu::Device) -> Result<gfx::TextureView> {
        if let Some((_, view)) = &self.fallback_depth {
            return Ok(view.clone());
        }
        let depth = device.texture(gpu::TextureDesc {
            size: [self.size[0], self.size[1], 1],
            dimension: gfx::Dimension::D2,
            format: DEPTH,
            usage: gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::SAMPLED,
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
        self.fallback_depth = Some((depth, depth_view.clone()));
        Ok(depth_view)
    }
}

fn ensure_target_textures(
    device: &dyn gpu::Device,
    map: &mut HashMap<TargetId, TargetTextures>,
    target: RenderTarget,
    size: [u32; 2],
    transmitting: bool,
) -> Result<()> {
    let needs = map
        .get(&target.id)
        .is_none_or(|t| t.size != size || t.snapshot.is_some() != transmitting);
    if !needs {
        return Ok(());
    }
    let color_desc = gpu::TextureDesc {
        size: [size[0], size[1], 1],
        dimension: gfx::Dimension::D2,
        format: SCENE_COLOR,
        usage: gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::SAMPLED,
        mip_levels: 1,
        samples: 1,
    };
    let snapshot = if transmitting {
        let texture = device.texture(color_desc)?;
        let view = device.view(&texture)?;
        Some((texture, view))
    } else {
        None
    };
    let color = device.texture(color_desc)?;
    let color_view = device.view(&color)?;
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
            _color: color,
            color_view,
            fallback_depth: None,
            planar: Vec::new(),
            snapshot,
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
        gpu::VertexAttribute {
            location: 4,
            offset: 48,
            format: gpu::VertexFormat::Float32x2,
        },
    ];
    let mesh_attrs_pos = [gpu::VertexAttribute {
        location: 0,
        offset: 0,
        format: gpu::VertexFormat::Float32x3,
    }];
    let vb_layout = match variant.role.as_str() {
        "forward_opaque" | "velocity" | "pre_depth" | "shadow_mask" => {
            vec![gpu::VertexBufferLayout {
                stride: VERTEX_STRIDE,
                attributes: &mesh_attrs_full,
            }]
        }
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
            blend: key.blend,
        })
        .collect();

    let depth = match variant.role.as_str() {
        "shadow_depth" | "shadow_mask" | "velocity" | "pre_depth" => Some(gfx::DepthState {
            format: SHADOW_DEPTH,
            write: true,
            compare: gfx::DepthCompare::LessEqual,
        }),
        "forward_opaque" => Some(gfx::DepthState {
            format: DEPTH,
            write: !key.reuse_depth && key.blend == gfx::Blend::Replace && variant.depth_write,
            compare: if key.reuse_depth {
                gfx::DepthCompare::LessEqual
            } else {
                gfx::DepthCompare::Less
            },
        }),
        "skybox" | "post_exterior" => Some(gfx::DepthState {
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

// Mirrors the two lamp arrays in lit.wesl. Keep the camera + first
// eight lamps at the original offsets for existing custom materials.
pub const MAX_PUNCTUAL_LIGHTS: usize = 32;
pub const VIEW_UNIFORM_BYTES: usize = 320 + 80 * MAX_PUNCTUAL_LIGHTS;

struct PackedPunctual {
    pos_kind: [f32; 4],
    dir_range: [f32; 4],
    color_intensity: [f32; 4],
    cone_params: [f32; 4],
    area: [f32; 4],
}

struct PackedLights {
    sun_dir: Vec3,
    sun_color: Vec3,
    sun_radius: f32,
    sun_baked: f32,
    shadow_enabled: bool,
    shadow_bias: f32,
    shadow_vp: Mat4,
    punctual: Vec<PackedPunctual>,
}

fn collect_lights(pass: &PbrPass, seconds: f32) -> PackedLights {
    let mut sun_radius = 0.;
    let mut sun_baked = 0.;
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
        let mut radiance = Vec3::from_array(l.data.color) * l.data.intensity;
        if l.data.flicker > 0. {
            let t = seconds + pos.x * 0.73 + pos.z * 0.38;
            radiance *= 1.
                + l.data.flicker
                    * (0.49 * (t * 8.3).cos() + 0.30 * (t * 17.55).cos() + 0.21 * (t * 28.2).sin());
        }
        match l.data.kind {
            LightKind::Directional => {
                if !has_dir {
                    // `light_direction` in shader points FROM surface TOWARD light.
                    sun_dir = (-forward).try_normalize().unwrap_or(Vec3::Y);
                    sun_color = radiance;
                    shadow_enabled = l.data.cast_shadow;
                    shadow_bias = l.data.shadow_bias;
                    sun_radius = l.data.source_radius;
                    sun_baked = l.data.baked_diffuse;
                    has_dir = true;
                }
            }
            LightKind::Point | LightKind::Spot | LightKind::Rect => {
                if punctual.len() < MAX_PUNCTUAL_LIGHTS {
                    let kind_f = l.data.kind as u8 as f32;
                    let axis = l.model.transform_vector3(Vec3::X);
                    let right = (axis - forward * axis.dot(forward))
                        .try_normalize()
                        .unwrap_or(Vec3::X);
                    let cube = l.data.cast_shadow && l.data.kind != LightKind::Rect;
                    punctual.push(PackedPunctual {
                        pos_kind: [pos.x, pos.y, pos.z, kind_f],
                        dir_range: [forward.x, forward.y, forward.z, l.data.range],
                        color_intensity: [radiance.x, radiance.y, radiance.z, f32::from(cube)],
                        cone_params: [
                            l.data.inner_cone.cos(),
                            l.data.outer_cone.cos(),
                            l.data.source_radius,
                            l.data.baked_diffuse,
                        ],
                        area: if cube {
                            [l.data.shadow_bias, 0., 0., 0.]
                        } else {
                            (right * (0.5 * l.data.rect_size[0]))
                                .extend(0.5 * l.data.rect_size[1])
                                .to_array()
                        },
                    });
                }
            }
        }
    }

    // A bounded interior that fits into the sun frustum can keep an
    // invariant projection during camera motion, including through cuts.
    let aim = Vec3::from_array(pass.camera.look_at);
    let center = pass
        .environment
        .probe
        .and_then(|probe| {
            let lo = Vec3::from_array(probe.min);
            let hi = Vec3::from_array(probe.max);
            let eye = Vec3::from_array(pass.camera.eye);
            ((hi - lo).length() < 23.5 && eye.cmpge(lo).all() && eye.cmple(hi).all())
                .then_some((lo + hi) * 0.5)
        })
        .unwrap_or(aim);
    let light_pos = center + sun_dir * 20.0;
    let up = if sun_dir.y.abs() > 0.98 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    let mut light_view = look_at_rh(light_pos, center, up);
    let extent = 12.0_f32;
    // Keep the shadow projection stable as the camera glides over fine trim.
    let step = 2. * extent / pass.shadow_map_size.clamp(256, 4096) as f32;
    light_view.w_axis.x = (light_view.w_axis.x / step).round() * step;
    light_view.w_axis.y = (light_view.w_axis.y / step).round() * step;
    let light_proj = orthographic_rh_zo(-extent, extent, -extent, extent, 0.5, 60.0);
    let shadow_vp = light_proj * light_view;

    PackedLights {
        sun_dir,
        sun_color,
        sun_radius,
        sun_baked,
        shadow_enabled,
        shadow_bias,
        shadow_vp,
        punctual,
    }
}

#[allow(clippy::too_many_arguments)]
fn pack_view_uniform(
    view_proj: Mat4,
    shadow_vp: Mat4,
    eye: [f32; 3],
    sun_dir: Vec3,
    sun_radius: f32,
    sun_baked: f32,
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
    seconds: f32,
    sample_phase: f32,
    probe: Option<crate::fileloader::cooked::ReflectionProbe>,
    reflection: [f32; 4],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(VIEW_UNIFORM_BYTES);
    out.extend_from_slice(&matrix_bytes(view_proj));
    out.extend_from_slice(&matrix_bytes(shadow_vp));
    let header = [
        eye[0],
        eye[1],
        eye[2],
        sample_phase,
        sun_dir.x,
        sun_dir.y,
        sun_dir.z,
        sun_radius,
        sun_color.x,
        sun_color.y,
        sun_color.z,
        sun_baked,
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
        seconds,
    ];
    for f in header {
        out.extend_from_slice(&f.to_le_bytes());
    }
    for i in 0..MAX_PUNCTUAL_LIGHTS {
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
    if let Some(p) = probe {
        for point in [p.position, p.min, p.max] {
            for f in point.into_iter().chain([1.0]) {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }
    } else {
        out.extend_from_slice(&[0; 48]);
    }
    for i in 0..MAX_PUNCTUAL_LIGHTS {
        for f in punctual.get(i).map_or([0.; 4], |p| p.area) {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }
    for f in reflection {
        out.extend_from_slice(&f.to_le_bytes());
    }
    debug_assert_eq!(out.len(), VIEW_UNIFORM_BYTES - 32);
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
        let k_lit = shaders
            .forward(lit_uid, false, AlphaMode::Opaque, false)
            .unwrap();
        let k_custom = shaders
            .forward(custom_uid, false, AlphaMode::Opaque, false)
            .unwrap();
        let k_custom_tex = shaders
            .forward(custom_uid, true, AlphaMode::Opaque, false)
            .unwrap();
        let k_fallback = shaders
            .forward(missing_uid, true, AlphaMode::Opaque, false)
            .unwrap();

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
