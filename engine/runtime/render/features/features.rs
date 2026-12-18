#[path = "common/common.rs"]
pub mod common;
#[path = "forward/forward.rs"]
pub mod forward;
#[path = "planar/planar.rs"]
pub mod planar;
#[path = "post/post.rs"]
pub mod post;
#[path = "shadow/shadow.rs"]
pub mod shadow;
pub mod skybox;
pub mod tonemap;

use crate::fileloader::{
    cooked::{AlphaMode, LightKind},
    shader::{
        Binding, BindingKind, ShaderArtifact, ShaderLibrary, ShaderStage, ShaderVariant, Stage,
        VariantValue,
    },
};
use crate::foundation::math::{Mat4, Vec3};
use crate::foundation::{Error, Result};
use crate::render::cache::GpuResourceCache;
use crate::render::draw_resources::DrawResources;
use crate::render::graph::{
    Blackboard, PassContext, RenderGraph, RgDepthProvider, RgFromBlackboard, RgHandle,
    RgPassParams, TextureTag,
};
use crate::render::pbr::{PbrPass, matrix_bytes};
use crate::render::scene_draw::{
    CompiledRendererList, CullViewId, DrawSubmitter, IndexedDrawSubmitter, PassTag,
    RegisteredRendererList, RendererListFilter, ViewCull,
};
use crate::rhi::{gfx, gpu};
use std::collections::{BTreeMap, HashMap};

pub const SCENE_COLOR: gfx::Format = gfx::Format::Rgba16Float;
pub const DEPTH: gfx::Format = gfx::Format::Depth32Float;
pub const SHADOW_DEPTH: gfx::Format = gfx::Format::Depth32Float;
pub const OFFSCREEN: gfx::Format = gfx::Format::Rgba8;
pub const VERTEX_STRIDE: u64 = crate::fileloader::cooked::MeshVertex::STRIDE as u64;
pub const MAX_PUNCTUAL_LIGHTS: usize = 32;
pub const VIEW_UNIFORM_BYTES: usize = 320 + 80 * MAX_PUNCTUAL_LIGHTS;

/// Standard per-view virtual texture handles published into the scoped `Blackboard`.
/// Features communicate strictly through this struct and never hard-couple to sibling features.
#[derive(Clone)]
pub struct SceneTextures {
    pub size: [u32; 2],
    pub output_format: gfx::Format,
    pub scene_color: RgHandle<TextureTag>,
    pub depth: RgHandle<TextureTag>,
    /// Depth buffer written by `PrePassFeature`. Equals `depth` when `reuse_depth == true`,
    /// or a dedicated transient depth when a scene contains custom vertex shaders.
    pub prepass_depth: Option<RgHandle<TextureTag>>,
    pub output: RgHandle<TextureTag>,
    pub shadow_atlas: RgHandle<TextureTag>,
    pub velocity: Option<RgHandle<TextureTag>>,
    pub screen_ao: Option<RgHandle<TextureTag>>,
    pub opaque_snapshot: Option<RgHandle<TextureTag>>,
    pub ssr_history: Option<RgHandle<TextureTag>>,
    pub planar_colors: Vec<RgHandle<TextureTag>>,
    /// True when `PrePassFeature` wrote `depth` and `ForwardOpaque` should reuse it read-only.
    pub reuse_depth: bool,
}

impl RgDepthProvider for SceneTextures {
    fn depth_texture(&self) -> RgHandle<TextureTag> {
        self.depth
    }
}

/// Frame-level globals published into the root `Blackboard` across all views.
#[derive(Clone)]
pub struct FrameGlobals {
    pub clamp_sampler: gfx::Sampler,
    pub black_view: gfx::TextureView,
    pub white_view: gfx::TextureView,
    pub animation_seconds: f32,
}

/// Reusable `#[derive(RgPassParams)]` parameter block fetching the active view's depth texture
/// directly from the scoped `Blackboard` without manual handle plumbing.
#[derive(RgPassParams)]
pub struct SceneDepthRead {
    #[rg(read_ps, name = "depth_tex")]
    pub depth: RgHandle<TextureTag>,
}

impl RgFromBlackboard for SceneDepthRead {
    fn from_blackboard(bb: &Blackboard) -> Result<Self> {
        let scene = bb.require::<SceneTextures>()?;
        Ok(Self { depth: scene.depth })
    }
}

/// Reusable `#[derive(RgPassParams)]` parameter block fetching the active view's HDR scene color.
#[derive(RgPassParams)]
pub struct SceneColorRead {
    #[rg(read_ps, name = "scene_color")]
    pub scene_color: RgHandle<TextureTag>,
}

impl RgFromBlackboard for SceneColorRead {
    fn from_blackboard(bb: &Blackboard) -> Result<Self> {
        let scene = bb.require::<SceneTextures>()?;
        Ok(Self {
            scene_color: scene.scene_color,
        })
    }
}

/// Shared mutable execution environment passed into every RenderGraph pass callback.
pub struct PipelineExecEnv<'a> {
    pub pipelines: &'a HashMap<PipelineKey, Pipeline>,
    pub(crate) frame_lists: &'a mut forward::FrameRendererLists,
    pub globals: &'a FrameGlobals,
}

impl PipelineExecEnv<'_> {
    pub fn compiled_renderer_list(&self, list_id: u16) -> Option<&CompiledRendererList> {
        self.frame_lists.system.compiled(list_id)
    }

    /// Returns the deduplicated `@group(0)` pipeline keys referenced by compiled draws in `list_id`.
    /// Standard passes (e.g. `lit` or `shadow_depth` + `shadow_mask`) have length 1.
    pub fn renderer_list_group0_pipes(&self, list_id: u16) -> &[PipelineKey] {
        self.frame_lists.group0_pipes(list_id)
    }

    /// Submits a compiled `RendererList` into `rp` (assuming `@group(0)` is already bound).
    pub fn submit_renderer_list(
        &self,
        rp: &mut gpu::RenderPass<'_>,
        list_id: u16,
    ) -> Result<usize> {
        let Some(list) = self.frame_lists.system.compiled(list_id) else {
            return Ok(0);
        };
        IndexedDrawSubmitter.submit(rp, list)
    }

    /// Submits a compiled `RendererList` into `rp`, binding `@group(0)` from `pass_groups`
    /// (once before the loop when `pass_groups.len() == 1`, or per draw's `pass_group_idx`).
    pub fn submit_renderer_list_with_groups(
        &self,
        rp: &mut gpu::RenderPass<'_>,
        list_id: u16,
        pass_groups: &[gfx::Bindings],
    ) -> Result<usize> {
        let Some(list) = self.frame_lists.system.compiled(list_id) else {
            return Ok(0);
        };
        IndexedDrawSubmitter.submit_with_group0(rp, list, pass_groups.first())
    }
}

/// Builds cached `@group(0)` BindGroup(s) matching every distinct `@group(0)` layout present in
/// `list_id` and submits the compiled `RendererList`. Standard lists share one layout and bind
/// `@group(0)` once per pass; mixed custom shaders with subset `@group(0)` bindings automatically
/// receive their own matching BindGroup.
pub fn submit_renderer_list_with_group0(
    ctx: &mut PassContext<'_, PipelineExecEnv<'_>>,
    list_id: u16,
    fallback_pipe: PipelineKey,
    mut bind_group0: impl FnMut(
        &mut PassContext<'_, PipelineExecEnv<'_>>,
        PipelineKey,
    ) -> Result<gfx::Bindings>,
) -> Result<usize> {
    let group0_pipes: Vec<PipelineKey> = {
        let pipes = ctx.env().renderer_list_group0_pipes(list_id);
        if pipes.is_empty() {
            vec![fallback_pipe]
        } else {
            pipes.to_vec()
        }
    };
    let mut pass_groups = Vec::with_capacity(group0_pipes.len());
    for pipe_key in group0_pipes {
        pass_groups.push(bind_group0(ctx, pipe_key)?);
    }
    let (rp, env) = ctx.split_raster_and_env()?;
    env.submit_renderer_list_with_groups(rp, list_id, &pass_groups)
}

/// Pre-recipe prepared pass metadata populated during `ViewPrepare` before `Recipe::build_view`.
#[derive(Default)]
pub struct ViewPreparedData {
    pub shadow_update: Option<shadow::Update>,
    pub shadow_had_draws: bool,
    pub post: Option<post::ViewPostPlan>,
    pub planar_captures: planar::Captures,
    pub view_pass_data: Option<forward::ViewPassResources>,
}

/// Per-view context handed sequentially to each `RenderFeature` inside a Pipeline.
pub struct ViewBuildContext<'a> {
    pub view_idx: usize,
    pub device: &'a dyn gpu::Device,
    pub shaders: PbrShaders<'a>,
    pub pipelines: &'a HashMap<PipelineKey, Pipeline>,
    pub cache: &'a mut GpuResourceCache,
    pub(crate) resources: &'a mut DrawResources,
    pub(crate) frame_lists: &'a mut forward::FrameRendererLists,
    pub pass: &'a PbrPass,
    pub size: [u32; 2],
    pub output_format: gfx::Format,
    pub shadow_size: u32,
    pub lights: PackedLights,
    pub has_transmitting: bool,
    pub custom_vertices: bool,
    pub view_proj: Mat4,
    pub prepared: ViewPreparedData,
}

impl ViewBuildContext<'_> {
    /// Returns the coarse-culling view identifier for the active camera.
    pub fn primary_cull_view(&self) -> CullViewId {
        CullViewId::PRIMARY
    }

    /// Returns the early two-stage `ViewCull` results for this view.
    pub fn cull(&self) -> Option<&ViewCull> {
        self.frame_lists.view_cull(self.view_idx)
    }

    /// Filters visible geometry for `filter` within the precomputed coarse-culling result and
    /// registers a `RendererList` handle on `graph` ready for `PassBuilder::use_renderer_list`.
    pub fn create_renderer_list(
        &mut self,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        name: &str,
        filter: RendererListFilter,
    ) -> RegisteredRendererList {
        self.frame_lists
            .register_list(self.view_idx, graph, name, filter)
    }

    /// Records the view's `OpaqueSnapshot` virtual handle so post-cull Group 2 resolution can bind
    /// it for transmissive refractive draws.
    pub(crate) fn set_opaque_snapshot_handle(&mut self, handle: RgHandle<TextureTag>) {
        self.frame_lists
            .set_opaque_snapshot_handle(self.view_idx, handle);
    }

    /// Records the view's `PlanarColor_i` virtual handles for post-cull Group 2 resolution.
    pub(crate) fn set_planar_color_handles(&mut self, handles: Vec<RgHandle<TextureTag>>) {
        self.frame_lists
            .set_planar_color_handles(self.view_idx, handles);
    }

    /// Returns the primary forward pass's Group 0 `View` uniform and IBL bindings so extensions
    /// rendering standard forward passes can reuse `@group(0)` directly.
    pub fn primary_forward_pass_data(&self) -> Option<&forward::ViewPassResources> {
        self.prepared.view_pass_data.as_ref()
    }
}

/// Uniform feature contract composed by `MainPbrPipeline` and `PreviewPipeline`.
pub trait RenderFeature {
    fn name(&self) -> &'static str;

    /// Declare view resources and prepare draw data before any feature registers passes.
    /// The pipeline publishes the completed SceneTextures on the view blackboard.
    fn prepare(
        &self,
        _graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        _view: &mut ViewBuildContext<'_>,
        _scene: &mut SceneTextures,
    ) -> Result<()> {
        Ok(())
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()>;
}

#[derive(Clone, Copy)]
pub struct PbrShaders<'a> {
    pub(crate) library: &'a ShaderLibrary,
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

    pub(crate) fn stage(self, variant: &'a ShaderVariant, kind: Stage) -> Result<StageProgram<'a>> {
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

    pub(crate) fn forward(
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

    pub(crate) fn shadow(self, mask: bool, both: bool) -> Option<PipelineKey> {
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

    /// Returns true if `shader_uid` explicitly declares a custom pass matching `role`.
    pub(crate) fn has_custom_pass(
        self,
        shader_uid: crate::fileloader::uid::AssetUid,
        role: &str,
    ) -> bool {
        let Some(name) = self
            .library
            .shader_uids
            .get(&shader_uid.to_canonical())
            .map(String::as_str)
        else {
            return false;
        };
        self.library
            .variants
            .iter()
            .any(|v| v.shader == name && v.role == role)
    }

    /// Unity-style PassTag routing: resolves `pass_tag` on `shader_uid` first, falling back to
    /// the engine's built-in default pass (`engine/lit.shader.toml`, `engine/shadow.shader.toml`,
    /// `engine/velocity.shader.toml`) whenever the custom shader omits that pass.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resolve_pass(
        self,
        shader_uid: crate::fileloader::uid::AssetUid,
        pass_tag: PassTag,
        use_base_color_texture: bool,
        alpha: AlphaMode,
        double_sided: bool,
        reuse_depth: bool,
        color_format: Option<gfx::Format>,
    ) -> Result<Option<PipelineKey>> {
        let requested_name = self
            .library
            .shader_uids
            .get(&shader_uid.to_canonical())
            .map(String::as_str);

        match pass_tag {
            PassTag::Forward => {
                let mut key =
                    self.forward(shader_uid, use_base_color_texture, alpha, double_sided)?;
                key.reuse_depth = reuse_depth && key.blend == gfx::Blend::Replace;
                if let Some(fmt) = color_format {
                    key.color = Some(fmt);
                }
                Ok(Some(key))
            }
            PassTag::ShadowDepth | PassTag::ShadowMask | PassTag::PlanarDepth => {
                let role = match pass_tag {
                    PassTag::ShadowMask | PassTag::PlanarDepth => "shadow_mask",
                    PassTag::ShadowDepth if alpha == AlphaMode::Mask => "shadow_mask",
                    PassTag::ShadowDepth => "shadow_depth",
                    _ => unreachable!(),
                };
                let find = |shader_name: Option<&str>| {
                    self.library.variants.iter().position(|v| {
                        v.role == role && shader_name.is_none_or(|name| v.shader == name)
                    })
                };
                let variant = requested_name
                    .and_then(|name| find(Some(name)))
                    .or_else(|| find(Some("engine/shadow.shader.toml")))
                    .or_else(|| find(None));
                Ok(variant.map(|variant| PipelineKey {
                    reuse_depth: false,
                    variant,
                    color: None,
                    cull_override: double_sided.then_some(gfx::CullMode::None),
                    blend: gfx::Blend::Replace,
                }))
            }
            PassTag::PreDepth | PassTag::Velocity => {
                let role = if pass_tag == PassTag::Velocity {
                    "velocity"
                } else {
                    "pre_depth"
                };
                let find = |shader_name: Option<&str>| {
                    self.library.variants.iter().position(|v| {
                        v.role == role && shader_name.is_none_or(|name| v.shader == name)
                    })
                };
                let variant = requested_name
                    .and_then(|name| find(Some(name)))
                    .or_else(|| find(Some("engine/velocity.shader.toml")))
                    .or_else(|| find(None));
                let color = if pass_tag == PassTag::Velocity {
                    Some(color_format.unwrap_or(gfx::Format::Rgba16Float))
                } else {
                    None
                };
                Ok(variant.map(|variant| PipelineKey {
                    reuse_depth: false,
                    variant,
                    color,
                    cull_override: double_sided.then_some(gfx::CullMode::None),
                    blend: gfx::Blend::Replace,
                }))
            }
            PassTag::Custom(role) => {
                let find = |shader_name: Option<&str>| {
                    self.library.variants.iter().position(|v| {
                        (v.role == role || v.pass == role)
                            && shader_name.is_none_or(|name| v.shader == name)
                    })
                };
                let variant = requested_name
                    .and_then(|name| find(Some(name)))
                    .or_else(|| find(None));
                Ok(variant.map(|variant| PipelineKey {
                    reuse_depth,
                    variant,
                    color: color_format,
                    cull_override: double_sided.then_some(gfx::CullMode::None),
                    blend: match alpha {
                        AlphaMode::Blend => gfx::Blend::Alpha,
                        AlphaMode::Additive => gfx::Blend::Additive,
                        _ => gfx::Blend::Replace,
                    },
                }))
            }
        }
    }

    pub(crate) fn skybox(self) -> Option<PipelineKey> {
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

    pub(crate) fn opaque_snapshot(self) -> Result<PipelineKey> {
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

    pub(crate) fn tone_map(self, color: gfx::Format) -> Result<PipelineKey> {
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

pub(crate) struct StageProgram<'a> {
    source: gpu::ShaderSource<'a>,
    stage: &'a ShaderStage,
    constants: Vec<(&'a str, f64)>,
}

impl<'a> StageProgram<'a> {
    pub(crate) fn as_gpu(&self) -> gpu::ShaderStage<'_> {
        gpu::ShaderStage {
            source: self.source,
            entry: &self.stage.entry,
            constants: &self.constants,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PipelineKey {
    pub reuse_depth: bool,
    pub variant: usize,
    pub color: Option<gfx::Format>,
    pub cull_override: Option<gfx::CullMode>,
    pub blend: gfx::Blend,
}

pub struct Pipeline {
    pub raw: gfx::GraphicsPipeline,
    /// Positional BindGroup layouts (`layouts[g]` matches `@group(g)`). Skipped intermediate
    /// groups (e.g. `@group(1)` in opaque `shadow_depth`) hold an empty layout placeholder.
    pub layouts: Vec<gpu::BindGroupLayout>,
    /// Reflected shader bindings partitioned by `@group(g)` index.
    pub group_bindings: Vec<Vec<Binding>>,
}

impl Pipeline {
    pub fn layout(&self, group: usize) -> Option<&gpu::BindGroupLayout> {
        self.layouts.get(group)
    }

    pub fn bindings(&self, group: usize) -> &[Binding] {
        self.group_bindings
            .get(group)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn group0(&self) -> Result<(&gpu::BindGroupLayout, &[Binding])> {
        let layout = self
            .layouts
            .first()
            .ok_or_else(|| Error("pipeline missing @group(0) layout".into()))?;
        Ok((layout, self.bindings(0)))
    }
}

/// Skybox draw data bound via RenderGraph's cross-frame `FrameBindGroupCache`.
#[derive(Clone)]
pub struct SkyDraw {
    pub pipeline_key: PipelineKey,
    pub sky_buf: gfx::Buffer,
    pub sky_view: gfx::TextureView,
    pub sampler: gfx::Sampler,
}

pub fn record_sky_draw(
    ctx: &mut PassContext<'_, PipelineExecEnv<'_>>,
    sky: &SkyDraw,
) -> Result<()> {
    let pipe_key = sky.pipeline_key;
    let bindings = ctx.build_named_bind_group(
        |env| {
            let pipe = &env.pipelines[&pipe_key];
            pipe.group0()
        },
        |_res, _env, binder| {
            binder.bind_external_buffer("sky", &sky.sky_buf);
            binder.bind_external_texture("skybox_map", &sky.sky_view);
            binder.bind_sampler("skybox_sampler", &sky.sampler);
            Ok(())
        },
    )?;
    let (rp, env) = ctx.split_raster_and_env()?;
    rp.set_pipeline(&env.pipelines[&pipe_key].raw);
    rp.set_bind_group(0, &bindings);
    rp.draw(0..3, 0..1);
    Ok(())
}

pub struct PackedPunctual {
    pub pos_kind: [f32; 4],
    pub dir_range: [f32; 4],
    pub color_intensity: [f32; 4],
    pub cone_params: [f32; 4],
    pub area: [f32; 4],
}

pub struct PackedLights {
    pub sun_dir: Vec3,
    pub sun_color: Vec3,
    pub sun_radius: f32,
    pub sun_baked: f32,
    pub shadow_enabled: bool,
    pub shadow_bias: f32,
    pub shadow_vp: Mat4,
    pub punctual: Vec<PackedPunctual>,
}

pub(crate) fn is_geometry_role(role: &str) -> bool {
    matches!(
        role,
        "forward_opaque" | "shadow_depth" | "shadow_mask" | "pre_depth" | "velocity"
    )
}

fn validate_geometry_binding_groups(variant: &ShaderVariant) -> Result<()> {
    if !is_geometry_role(&variant.role) || variant.bindings.is_empty() {
        return Ok(());
    }
    const FORBIDDEN_GROUP0: &[&str] = &[
        "object",
        "instance",
        "material",
        "surface",
        "mask",
        "base_color_texture",
        "normal_texture",
        "mr_texture",
        "occlusion_texture",
        "emissive_texture",
        "detail_texture",
        "base_color_sampler",
        "layer_texels",
        "lightmap",
        "planar_color",
        "albedo",
    ];
    for b in &variant.bindings {
        if b.group == 0 && FORBIDDEN_GROUP0.contains(&b.name.as_str()) {
            return Err(Error(format!(
                "legacy single-group geometry shader '{}' pass '{}' places '{}' in @group(0); \
                 upgrade shader to the 3-group ABI (@group(0) Pass, @group(1) Material, @group(2) Object)",
                variant.shader, variant.pass, b.name
            )));
        }
    }
    let has_group2_object = variant.bindings.iter().any(|b| {
        b.group == 2 && b.binding == 0 && matches!(b.kind, BindingKind::Uniform)
    });
    if !has_group2_object {
        return Err(Error(format!(
            "geometry shader '{}' pass '{}' (role '{}') is missing dynamic-offset @group(2) @binding(0) Object uniform",
            variant.shader, variant.pass, variant.role
        )));
    }
    Ok(())
}

pub(crate) fn build_pipeline_with_empty(
    device: &dyn gpu::Device,
    shaders: PbrShaders<'_>,
    key: PipelineKey,
    cached_empty_layout: Option<&gpu::BindGroupLayout>,
) -> Result<Pipeline> {
    let variant = &shaders.library.variants[key.variant];
    validate_geometry_binding_groups(variant)?;

    let group_count = variant
        .bindings
        .iter()
        .map(|b| b.group as usize + 1)
        .max()
        .unwrap_or(1);
    let mut group_bindings: Vec<Vec<Binding>> = vec![Vec::new(); group_count];
    for b in &variant.bindings {
        group_bindings[b.group as usize].push(b.clone());
    }
    let mut layouts = Vec::with_capacity(group_count);
    let mut fallback_empty: Option<gpu::BindGroupLayout> = None;
    for bindings in &group_bindings {
        if bindings.is_empty() {
            if let Some(shared) = cached_empty_layout {
                layouts.push(shared.clone());
            } else {
                let empty = match &fallback_empty {
                    Some(e) => e.clone(),
                    None => {
                        let e = device.bind_group_layout(&[])?;
                        fallback_empty = Some(e.clone());
                        e
                    }
                };
                layouts.push(empty);
            }
        } else {
            let entries: Vec<_> = bindings
                .iter()
                .map(|b| layout_entry(&variant.role, b))
                .collect::<Result<_>>()?;
            layouts.push(device.bind_group_layout(&entries)?);
        }
    }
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
        gpu::VertexAttribute {
            location: 5,
            offset: 56,
            format: gpu::VertexFormat::Float32x4,
        },
        gpu::VertexAttribute {
            location: 6,
            offset: 72,
            format: gpu::VertexFormat::Float32x4,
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
                step_mode: gpu::VertexStepMode::Vertex,
                attributes: &mesh_attrs_full,
            }]
        }
        "shadow_depth" => vec![gpu::VertexBufferLayout {
            stride: VERTEX_STRIDE,
            step_mode: gpu::VertexStepMode::Vertex,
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
                // The invariant prepass already clipped the reflection plane
                // and alpha masks. Reject nearer clipped fragments before PBR.
                gfx::DepthCompare::Equal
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
        layout: &layouts,
        vertex_buffers: &vb_layout,
        colors: &colors,
        depth,
        topology: gfx::Topology::TriangleList,
        cull,
        samples: 1,
    })?;

    Ok(Pipeline {
        raw,
        layouts,
        group_bindings,
    })
}

fn layout_entry(role: &str, binding: &Binding) -> Result<gpu::BindingLayoutEntry> {
    let mut visibility = binding
        .stages
        .iter()
        .map(|s| match s {
            Stage::Vertex => gpu::ShaderStages::VERTEX,
            Stage::Fragment => gpu::ShaderStages::FRAGMENT,
            Stage::Compute => gpu::ShaderStages::COMPUTE,
        })
        .reduce(|a, b| a | b)
        .unwrap_or(gpu::ShaderStages::FRAGMENT);
    // Pass-level @group(0) @binding(0) uniforms (ShadowView, GeometryView, View) are shared
    // across opaque/cutout and custom geometry variants in the same RenderPass, so normalize
    // their visibility to VERTEX | FRAGMENT for exact BindGroupLayout compatibility.
    if is_geometry_role(role)
        && binding.group == 0
        && binding.binding == 0
        && matches!(binding.kind, BindingKind::Uniform)
    {
        visibility = gpu::ShaderStages::VERTEX | gpu::ShaderStages::FRAGMENT;
    }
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
    let has_dynamic_offset = is_geometry_role(role)
        && binding.group == 2
        && binding.binding == 0
        && matches!(binding.kind, BindingKind::Uniform);
    Ok(gpu::BindingLayoutEntry {
        binding: binding.binding,
        visibility,
        kind,
        has_dynamic_offset,
    })
}

pub(crate) fn upload_uniform(device: &dyn gpu::Device, bytes: &[u8]) -> Result<gfx::Buffer> {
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

pub(crate) fn collect_lights(pass: &PbrPass, seconds: f32) -> PackedLights {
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
pub(crate) fn pack_view_uniform(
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

pub(crate) fn look_at_rh(eye: Vec3, center: Vec3, up: Vec3) -> Mat4 {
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

pub(crate) fn orthographic_rh_zo(
    left: f32,
    right: f32,
    bottom: f32,
    top: f32,
    near: f32,
    far: f32,
) -> Mat4 {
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
    use crate::fileloader::uid::{AssetUid, builtin_uids};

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

    #[test]
    fn resolve_pass_uses_custom_override_and_falls_back_to_builtin_defaults() {
        let custom_forward_only =
            AssetUid::deterministic("falx.test", "/assets/shaders/stylized");
        let custom_with_shadow =
            AssetUid::deterministic("falx.test", "/assets/shaders/foliage");

        let make = |shader: &str, pass: &str, role: &str| ShaderVariant {
            shader: shader.into(),
            pass: pass.into(),
            role: role.into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: Vec::new(),
            stages: Vec::new(),
            cull: "back".into(),
            depth_write: true,
            blend: "opaque".into(),
        };

        let mut lib = ShaderLibrary::default();
        lib.variants
            .push(dummy_variant("engine/lit.shader.toml", false));
        lib.variants
            .push(make("engine/shadow.shader.toml", "shadow_depth", "shadow_depth"));
        lib.variants
            .push(make("engine/shadow.shader.toml", "shadow_mask", "shadow_mask"));
        lib.variants
            .push(make("engine/velocity.shader.toml", "pre_depth", "pre_depth"));
        lib.variants
            .push(make("engine/velocity.shader.toml", "velocity", "velocity"));
        lib.variants
            .push(dummy_variant("assets/shaders/stylized.shader.toml", false));
        lib.variants
            .push(dummy_variant("assets/shaders/foliage.shader.toml", false));
        lib.variants.push(make(
            "assets/shaders/foliage.shader.toml",
            "shadow_depth",
            "shadow_depth",
        ));
        lib.variants.push(make(
            "assets/shaders/foliage.shader.toml",
            "velocity",
            "velocity",
        ));

        lib.shader_uids.insert(
            builtin_uids::lit_shader().to_canonical(),
            "engine/lit.shader.toml".into(),
        );
        lib.shader_uids.insert(
            custom_forward_only.to_canonical(),
            "assets/shaders/stylized.shader.toml".into(),
        );
        lib.shader_uids.insert(
            custom_with_shadow.to_canonical(),
            "assets/shaders/foliage.shader.toml".into(),
        );

        let shaders = PbrShaders::web(&lib);

        // Custom shader omitting shadow & velocity automatically falls back to built-in defaults.
        let s_fb = shaders
            .resolve_pass(
                custom_forward_only,
                PassTag::ShadowDepth,
                false,
                AlphaMode::Opaque,
                false,
                false,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(lib.variants[s_fb.variant].shader, "engine/shadow.shader.toml");
        assert_eq!(lib.variants[s_fb.variant].role, "shadow_depth");

        let s_mask_fb = shaders
            .resolve_pass(
                custom_forward_only,
                PassTag::ShadowDepth,
                false,
                AlphaMode::Mask,
                false,
                false,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(lib.variants[s_mask_fb.variant].role, "shadow_mask");

        let v_fb = shaders
            .resolve_pass(
                custom_forward_only,
                PassTag::Velocity,
                false,
                AlphaMode::Opaque,
                false,
                false,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(lib.variants[v_fb.variant].shader, "engine/velocity.shader.toml");

        // Custom shader declaring shadow_depth & velocity routes to its own overrides.
        let s_custom = shaders
            .resolve_pass(
                custom_with_shadow,
                PassTag::ShadowDepth,
                false,
                AlphaMode::Opaque,
                false,
                false,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            lib.variants[s_custom.variant].shader,
            "assets/shaders/foliage.shader.toml"
        );
        let v_custom = shaders
            .resolve_pass(
                custom_with_shadow,
                PassTag::Velocity,
                false,
                AlphaMode::Opaque,
                false,
                false,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            lib.variants[v_custom.variant].shader,
            "assets/shaders/foliage.shader.toml"
        );
        // Still falls back on PreDepth which foliage did not override.
        let p_fb = shaders
            .resolve_pass(
                custom_with_shadow,
                PassTag::PreDepth,
                false,
                AlphaMode::Opaque,
                false,
                false,
                None,
            )
            .unwrap()
            .unwrap();
        assert_eq!(lib.variants[p_fb.variant].shader, "engine/velocity.shader.toml");
    }

    #[test]
    fn build_pipeline_pads_skipped_group1_with_empty_layout_and_rejects_legacy_mixed_group0() {
        use crate::render::graph::tests::FakeDevice;
        use crate::rhi::gpu::Device as _;

        let device = FakeDevice::default_wgpu_like();
        let empty = device.bind_group_layout(&[]).unwrap();

        let mut lib = ShaderLibrary::default();
        lib.sources.insert("dummy.wgsl".into(), String::new());
        let vs_stage = ShaderStage {
            kind: Stage::Vertex,
            entry: "vertex_main".into(),
            artifact: ShaderArtifact::Wgsl("dummy.wgsl".into()),
            constants: Vec::new(),
            inputs: Vec::new(),
            workgroup_size: [0; 3],
        };

        // Variant 0: opaque shadow_depth using @group(0) and @group(2) (skipping @group(1)).
        lib.variants.push(ShaderVariant {
            shader: "engine/shadow.shader.toml".into(),
            pass: "shadow_depth".into(),
            role: "shadow_depth".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                Binding {
                    name: "shadow".into(),
                    group: 0,
                    binding: 0,
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex],
                    minimum_size: Some(80),
                    fields: Vec::new(),
                },
                Binding {
                    name: "object".into(),
                    group: 2,
                    binding: 0,
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex],
                    minimum_size: Some(272),
                    fields: Vec::new(),
                },
            ],
            stages: vec![vs_stage.clone()],
            cull: "back".into(),
            depth_write: true,
            blend: "opaque".into(),
        });

        // Variant 1: legacy single-@group(0) mixed forward shader -> must be rejected.
        lib.variants.push(ShaderVariant {
            shader: "assets/shaders/legacy.shader.toml".into(),
            pass: "forward".into(),
            role: "forward_opaque".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                Binding {
                    name: "view".into(),
                    group: 0,
                    binding: 0,
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex, Stage::Fragment],
                    minimum_size: Some(2880),
                    fields: Vec::new(),
                },
                Binding {
                    name: "object".into(),
                    group: 0,
                    binding: 1,
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex],
                    minimum_size: Some(272),
                    fields: Vec::new(),
                },
            ],
            stages: vec![vs_stage],
            cull: "back".into(),
            depth_write: true,
            blend: "opaque".into(),
        });

        let shaders = PbrShaders::web(&lib);

        let shadow_pipe = build_pipeline_with_empty(
            &device,
            shaders,
            PipelineKey {
                reuse_depth: false,
                variant: 0,
                color: None,
                cull_override: None,
                blend: gfx::Blend::Replace,
            },
            Some(&empty),
        )
        .unwrap();
        assert_eq!(shadow_pipe.layouts.len(), 3);
        assert!(shadow_pipe.layouts[1].same_resource(&empty));
        assert!(shadow_pipe.bindings(1).is_empty());
        assert_eq!(shadow_pipe.bindings(2).len(), 1);
        assert_eq!(shadow_pipe.bindings(2)[0].name, "object");

        // Dynamic offset flag is set strictly on @group(2) @binding(0) for geometry roles.
        let entry2 = layout_entry("shadow_depth", &shadow_pipe.bindings(2)[0]).unwrap();
        assert!(entry2.has_dynamic_offset);
        let entry0 = layout_entry("shadow_depth", &shadow_pipe.bindings(0)[0]).unwrap();
        assert!(!entry0.has_dynamic_offset);

        let legacy_err = build_pipeline_with_empty(
            &device,
            shaders,
            PipelineKey {
                reuse_depth: false,
                variant: 1,
                color: Some(SCENE_COLOR),
                cull_override: None,
                blend: gfx::Blend::Replace,
            },
            Some(&empty),
        )
        .err()
        .expect("legacy mixed @group(0) geometry shader must be rejected");
        assert!(legacy_err.0.contains("3-group ABI"), "unexpected error: {legacy_err}");
    }

    #[test]
    fn geometry_group0_uniform_normalizes_visibility_for_shadow_and_prepass() {
        let shadow_vs = Binding {
            name: "shadow".into(),
            group: 0,
            binding: 0,
            kind: BindingKind::Uniform,
            stages: vec![Stage::Vertex],
            minimum_size: Some(80),
            fields: Vec::new(),
        };
        let shadow_vs_fs = Binding {
            stages: vec![Stage::Vertex, Stage::Fragment],
            ..shadow_vs.clone()
        };
        let depth_entry = layout_entry("shadow_depth", &shadow_vs).unwrap();
        let mask_entry = layout_entry("shadow_mask", &shadow_vs_fs).unwrap();
        assert_eq!(depth_entry, mask_entry);
        assert_eq!(
            depth_entry.visibility,
            gpu::ShaderStages::VERTEX | gpu::ShaderStages::FRAGMENT
        );

        let geom_vs = Binding {
            name: "geometry".into(),
            group: 0,
            binding: 0,
            kind: BindingKind::Uniform,
            stages: vec![Stage::Vertex],
            minimum_size: Some(144),
            fields: Vec::new(),
        };
        let geom_vs_fs = Binding {
            stages: vec![Stage::Vertex, Stage::Fragment],
            ..geom_vs.clone()
        };
        assert_eq!(
            layout_entry("pre_depth", &geom_vs).unwrap(),
            layout_entry("velocity", &geom_vs_fs).unwrap()
        );
    }
}
