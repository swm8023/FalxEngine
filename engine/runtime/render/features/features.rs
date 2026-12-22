#[path = "common/common.rs"]
pub mod common;
#[path = "forward/forward.rs"]
pub mod forward;
#[path = "planar/planar.rs"]
pub mod planar;
#[path = "post/post.rs"]
pub mod post;
pub mod pso;
#[path = "shadow/shadow.rs"]
pub mod shadow;
pub mod skybox;
pub mod tiles;
pub mod tonemap;
pub mod ui;

pub use pso::{Pipeline, PipelineCache, PipelineKey, ShaderIndex};

use crate::fileloader::{
    cooked::LightKind,
    shader::{ShaderArtifact, ShaderLibrary, ShaderStage, ShaderVariant, Stage},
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
    CompiledRendererList, CullViewId, DrawSubmitter, IndexedDrawSubmitter, RegisteredRendererList,
    RendererListFilter, ViewCull,
};
use crate::rhi::{gfx, gpu};

pub const SCENE_COLOR: gfx::Format = gfx::Format::Rgba16Float;
pub const GBUFFER_FORMATS: [gfx::Format; 4] = [
    gfx::Format::Rgb10a2Unorm,
    gfx::Format::Rgba8Srgb,
    gfx::Format::Rgba8,
    gfx::Format::Rgba8,
];
pub const DEPTH: gfx::Format = gfx::Format::Depth32Float;
pub const SHADOW_DEPTH: gfx::Format = gfx::Format::Depth32Float;

/// Primary view HDR scene color format: prefers 4 B/px `Rg11b10Ufloat` when renderable,
/// falling back transparently to `Rgba16Float` on adapters without `RG11B10UFLOAT_RENDERABLE`.
pub fn primary_scene_color_format(caps: &gpu::Capabilities) -> gfx::Format {
    if caps.rg11b10ufloat_renderable {
        gfx::Format::Rg11b10Ufloat
    } else {
        SCENE_COLOR
    }
}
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
    pub scene_color_format: gfx::Format,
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
    pub empty_tiles: gfx::Buffer,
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
    pub pipelines: &'a mut PipelineCache,
    pub(crate) frame_lists: &'a mut forward::FrameRendererLists,
    pub globals: &'a FrameGlobals,
}

impl PipelineExecEnv<'_> {
    pub fn compiled_renderer_list(&self, list_id: u16) -> Option<&CompiledRendererList> {
        self.frame_lists.system.compiled(list_id)
    }

    /// Returns the representative Canonical `@group(0)` pipeline key for `list_id`.
    pub fn renderer_list_group0_pipe(&self, list_id: u16) -> Option<PipelineKey> {
        self.frame_lists.group0_pipe(list_id)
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

    /// Submits a compiled `RendererList` into `rp`, binding Canonical `@group(0)` strictly once
    /// before the draw loop.
    pub fn submit_renderer_list_with_group0_binding(
        &self,
        rp: &mut gpu::RenderPass<'_>,
        list_id: u16,
        pass_group: &gfx::Bindings,
    ) -> Result<usize> {
        let Some(list) = self.frame_lists.system.compiled(list_id) else {
            return Ok(0);
        };
        IndexedDrawSubmitter.submit_with_group0(rp, list, Some(pass_group))
    }
}

/// Builds and caches a single Canonical `@group(0)` BindGroup for `list_id` and submits the
/// compiled `RendererList`, guaranteeing `@group(0)` is bound strictly once per pass.
pub fn submit_renderer_list_with_group0(
    ctx: &mut PassContext<'_, PipelineExecEnv<'_>>,
    list_id: u16,
    fallback_pipe: PipelineKey,
    mut bind_group0: impl FnMut(
        &mut PassContext<'_, PipelineExecEnv<'_>>,
        PipelineKey,
    ) -> Result<gfx::Bindings>,
) -> Result<usize> {
    let g0_pipe = ctx
        .env()
        .renderer_list_group0_pipe(list_id)
        .unwrap_or(fallback_pipe);
    if ctx.env().pipelines.pending_forward(&g0_pipe) {
        // No ready draw supplied a group-0 layout for this list yet.
        return Ok(0);
    }
    let pass_group = bind_group0(ctx, g0_pipe)?;
    let (rp, env) = ctx.split_raster_and_env()?;
    env.submit_renderer_list_with_group0_binding(rp, list_id, &pass_group)
}

/// Pre-recipe prepared pass metadata populated during `ViewPrepare` before `Recipe::build_view`.
#[derive(Default)]
pub struct ViewPreparedData {
    pub lighting: tiles::LightingPath,
    pub shadow_update: Option<shadow::Update>,
    pub shadow_had_draws: bool,
    pub post: Option<post::ViewPostPlan>,
    pub planar_captures: planar::Captures,
    pub view_pass_data: Option<forward::ViewPassResources>,
    pub ui: Option<ui::UiPreparedView>,
}

/// Per-view context handed sequentially to each `RenderFeature` inside a Pipeline.
pub struct ViewBuildContext<'a> {
    pub view_idx: usize,
    pub device: &'a dyn gpu::Device,
    pub shaders: PbrShaders<'a>,
    pub shader_index: &'a ShaderIndex,
    pub pipelines: &'a PipelineCache,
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
    pub sun_eye: Vec3,
    pub sun_color: Vec3,
    pub sun_radius: f32,
    pub sun_baked: f32,
    pub shadow_enabled: bool,
    pub shadow_bias: f32,
    pub shadow_vp: Mat4,
    pub punctual: Vec<PackedPunctual>,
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
        sun_eye: light_pos,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::AlphaMode;
    use crate::fileloader::shader::{Binding, BindingKind, MaterialAbi, ObjectAbi, VariantValue};
    use crate::fileloader::uid::{AssetUid, builtin_uids};
    use crate::render::scene_draw::PassTag;
    use std::collections::BTreeMap;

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

        let index = ShaderIndex::build(&lib);
        let k_lit = index
            .forward(lit_uid, false, AlphaMode::Opaque, false, false)
            .unwrap();
        let k_custom = index
            .forward(custom_uid, false, AlphaMode::Opaque, false, false)
            .unwrap();
        let k_custom_tex = index
            .forward(custom_uid, true, AlphaMode::Opaque, false, false)
            .unwrap();
        let k_fallback = index
            .forward(missing_uid, true, AlphaMode::Opaque, false, false)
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
            .push(make("engine/velocity.shader.toml", "pre_depth_opaque", "pre_depth_opaque"));
        lib.variants
            .push(make("engine/velocity.shader.toml", "pre_depth_mask", "pre_depth_mask"));
        lib.variants
            .push(make("engine/velocity.shader.toml", "velocity_opaque", "velocity_opaque"));
        lib.variants
            .push(make("engine/velocity.shader.toml", "velocity_mask", "velocity_mask"));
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

        let index = ShaderIndex::build(&lib);

        let s_fb = index
            .resolve_pass(
                custom_forward_only,
                PassTag::ShadowDepth,
                false,
                AlphaMode::Opaque,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(lib.variants[s_fb.variant].shader, "engine/shadow.shader.toml");
        assert_eq!(lib.variants[s_fb.variant].role, "shadow_depth");

        let s_mask_fb = index
            .resolve_pass(
                custom_forward_only,
                PassTag::ShadowDepth,
                false,
                AlphaMode::Mask,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(lib.variants[s_mask_fb.variant].role, "shadow_mask");

        let v_fb = index
            .resolve_pass(
                custom_forward_only,
                PassTag::Velocity,
                false,
                AlphaMode::Opaque,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(lib.variants[v_fb.variant].shader, "engine/velocity.shader.toml");
        assert_eq!(lib.variants[v_fb.variant].role, "velocity_opaque");

        let v_mask_fb = index
            .resolve_pass(
                custom_forward_only,
                PassTag::Velocity,
                false,
                AlphaMode::Mask,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(lib.variants[v_mask_fb.variant].role, "velocity_mask");

        let s_custom = index
            .resolve_pass(
                custom_with_shadow,
                PassTag::ShadowDepth,
                false,
                AlphaMode::Opaque,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            lib.variants[s_custom.variant].shader,
            "assets/shaders/foliage.shader.toml"
        );
        let v_custom = index
            .resolve_pass(
                custom_with_shadow,
                PassTag::Velocity,
                false,
                AlphaMode::Opaque,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            lib.variants[v_custom.variant].shader,
            "assets/shaders/foliage.shader.toml"
        );
        let p_fb = index
            .resolve_pass(
                custom_with_shadow,
                PassTag::PreDepth,
                false,
                AlphaMode::Opaque,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(lib.variants[p_fb.variant].shader, "engine/velocity.shader.toml");
        assert_eq!(lib.variants[p_fb.variant].role, "pre_depth_opaque");
    }

    #[test]
    fn pipeline_cache_pads_skipped_group1_detects_storage_and_legacy_and_rejects_mixed_group0() {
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

        // Variant 0: opaque Storage shadow_depth using @group(0) and @group(2) (skipping @group(1)).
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
                    name: "objects".into(),
                    group: 2,
                    binding: 0,
                    kind: BindingKind::Storage { read_only: true },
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
        let mut cache = PipelineCache::new();

        let shadow_pipe = cache
            .get_or_create(
                &device,
                shaders,
                PipelineKey {
                    variant: 0,
                    color: None,
                    depth: Some(SHADOW_DEPTH),
                    samples: 1,
                    cull_override: None,
                    blend: gfx::Blend::Replace,
                    reuse_depth: false,
                },
                &empty,
            )
            .unwrap();
        assert_eq!(shadow_pipe.layouts.len(), 3);
        assert!(shadow_pipe.layouts[1].same_resource(&empty));
        assert!(shadow_pipe.bindings(1).is_empty());
        assert_eq!(shadow_pipe.material_abi, MaterialAbi::None);
        assert_eq!(shadow_pipe.object_abi, ObjectAbi::StorageMinimal);
        assert!(shadow_pipe.uses_instance_slot1);

        let legacy_err = cache
            .get_or_create(
                &device,
                shaders,
                PipelineKey {
                    variant: 1,
                    color: Some(SCENE_COLOR),
                    depth: Some(DEPTH),
                    samples: 1,
                    cull_override: None,
                    blend: gfx::Blend::Replace,
                    reuse_depth: false,
                },
                &empty,
            )
            .err()
            .expect("legacy mixed @group(0) geometry shader must be rejected");
        assert!(
            legacy_err.0.contains("3-group ABI"),
            "unexpected error: {legacy_err}"
        );
    }

    #[test]
    fn deferred_mrt_targets_additive_blend_shadow_bias_and_scheme2a_encoding_roundtrip() {
        use crate::render::graph::tests::FakeDevice;
        use crate::rhi::gpu::Device as _;

        let device = FakeDevice::default_wgpu_like();
        let empty = device.bind_group_layout(&[]).unwrap();

        let mk_stage = |kind: Stage| ShaderStage {
            kind,
            entry: "main".into(),
            artifact: ShaderArtifact::Wgsl("dummy.wgsl".into()),
            constants: Vec::new(),
            inputs: Vec::new(),
            workgroup_size: [0, 0, 0],
        };
        let mk_b = |group: u32, binding: u32, name: &str, kind: BindingKind| Binding {
            group,
            binding,
            name: name.into(),
            kind,
            stages: vec![Stage::Vertex, Stage::Fragment],
            minimum_size: None,
            fields: Vec::new(),
        };
        let ro_storage = BindingKind::Storage { read_only: true };

        let mut lib = ShaderLibrary::default();
        lib.sources.insert("dummy.wgsl".into(), String::new());
        lib.variants.push(ShaderVariant {
            shader: "engine/lit.shader.toml".into(),
            pass: "deferred".into(),
            role: "deferred".into(),
            values: BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(false))]),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                mk_b(0, 0, "view", BindingKind::Uniform),
                mk_b(0, 5, "brdf_lut", BindingKind::Texture2D),
                mk_b(0, 6, "ibl_sampler", BindingKind::Sampler),
                mk_b(0, 7, "screen_ao", BindingKind::Texture2D),
                mk_b(1, 0, "materials", ro_storage),
                mk_b(2, 0, "objects", ro_storage),
                mk_b(2, 1, "lightmap", BindingKind::Texture2D),
            ],
            stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
            cull: "back".into(),
            depth_write: false,
            blend: "opaque".into(),
        });
        lib.variants.push(ShaderVariant {
            shader: "engine/lit.shader.toml".into(),
            pass: "tiled_lighting".into(),
            role: "tiled_lighting".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![mk_b(0, 0, "view", BindingKind::Uniform)],
            stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
            cull: "none".into(),
            depth_write: false,
            blend: "opaque".into(),
        });
        lib.variants.push(ShaderVariant {
            shader: "engine/shadow.shader.toml".into(),
            pass: "shadow_depth".into(),
            role: "shadow_depth".into(),
            values: BTreeMap::new(),
            property_bindings: BTreeMap::new(),
            bindings: vec![
                mk_b(0, 0, "shadow", BindingKind::Uniform),
                mk_b(2, 0, "objects", ro_storage),
            ],
            stages: vec![mk_stage(Stage::Vertex)],
            cull: "back".into(),
            depth_write: true,
            blend: "opaque".into(),
        });

        let index = ShaderIndex::build(&lib);
        let shaders = PbrShaders::web(&lib);
        let mut cache = PipelineCache::new();

        // 1. Primary Deferred PSO: 5 heterogeneous color targets (Rg11b10Ufloat + 4x32-bit GBuffer).
        let def_primary_key = index
            .resolve_pass(
                builtin_uids::lit_shader(),
                PassTag::Deferred,
                false,
                AlphaMode::Opaque,
                false,
                true,
                Some(gfx::Format::Rg11b10Ufloat),
                None,
                false,
            )
            .unwrap()
            .unwrap();
        let def_primary = cache
            .get_or_create(&device, shaders, def_primary_key, &empty)
            .unwrap();
        let (targets, depth) = device.pipeline_targets_and_depth(&def_primary.raw).unwrap();
        assert_eq!(
            targets.iter().map(|t| t.format).collect::<Vec<_>>(),
            vec![
                gfx::Format::Rg11b10Ufloat,
                gfx::Format::Rgb10a2Unorm,
                gfx::Format::Rgba8Srgb,
                gfx::Format::Rgba8,
                gfx::Format::Rgba8,
            ]
        );
        assert!(targets.iter().all(|t| t.blend == gfx::Blend::Replace));
        assert_eq!(depth.unwrap().compare, gfx::DepthCompare::Equal);
        assert!(!depth.unwrap().write);

        // 2. TiledLighting PSO uses Blend::AdditiveRgb on primary SceneColor format.
        let light_key = index
            .post_key("tiled_lighting", gfx::Format::Rg11b10Ufloat, false)
            .unwrap();
        assert_eq!(light_key.blend, gfx::Blend::AdditiveRgb);
        let light_pipe = cache
            .get_or_create(&device, shaders, light_key, &empty)
            .unwrap();
        let (light_targets, light_depth) = device.pipeline_targets_and_depth(&light_pipe.raw).unwrap();
        assert_eq!(light_targets.len(), 1);
        assert_eq!(light_targets[0].format, gfx::Format::Rg11b10Ufloat);
        assert_eq!(light_targets[0].blend, gfx::Blend::AdditiveRgb);
        assert!(light_depth.is_none());

        // 3. Shadow PSO enables calibrated DepthBias (constant=2, slope_scale=2.0).
        let shadow_key = index.shadow(false, false).unwrap();
        let shadow_pipe = cache
            .get_or_create(&device, shaders, shadow_key, &empty)
            .unwrap();
        let (_, shadow_depth) = device.pipeline_targets_and_depth(&shadow_pipe.raw).unwrap();
        assert_eq!(
            shadow_depth.unwrap().bias,
            gfx::DepthBias {
                constant: 2,
                slope_scale: 2.0,
                clamp: 0.0,
            }
        );

        // 4. Scheme 2A mathematical encoding round-trip checks (matching gbuffer.wesl):
        //    - 10-bit octahedral normal error < 0.25 degrees across hemisphere & lower octants
        //    - Duff 2017 orthonormal basis + 8-bit tangent angle error < 1.5 degrees
        //    - GBufferA A2 and GBufferC A8 bitfield exact round-trip across all values
        let oct_wrap = |p: [f32; 2]| -> [f32; 2] {
            [
                (1.0 - p[1].abs()) * if p[0] >= 0.0 { 1.0 } else { -1.0 },
                (1.0 - p[0].abs()) * if p[1] >= 0.0 { 1.0 } else { -1.0 },
            ]
        };
        let oct_pack_10 = |n: Vec3| -> [u32; 2] {
            let sum = (n.x.abs() + n.y.abs() + n.z.abs()).max(1e-8);
            let mut p = [n.x / sum, n.y / sum];
            if n.z < 0.0 {
                p = oct_wrap(p);
            }
            [
                ((p[0].clamp(-1.0, 1.0) * 0.5 + 0.5) * 1023.0).round() as u32,
                ((p[1].clamp(-1.0, 1.0) * 0.5 + 0.5) * 1023.0).round() as u32,
            ]
        };
        let oct_unpack_10 = |q: [u32; 2]| -> Vec3 {
            let mut p = [q[0] as f32 / 1023.0 * 2.0 - 1.0, q[1] as f32 / 1023.0 * 2.0 - 1.0];
            let z = 1.0 - p[0].abs() - p[1].abs();
            if z < 0.0 {
                p = oct_wrap(p);
            }
            Vec3::new(p[0], p[1], z).normalize()
        };
        let basis = |n: Vec3| -> (Vec3, Vec3) {
            let s = if n.z >= 0.0 { 1.0 } else { -1.0 };
            let a = -1.0 / (s + n.z);
            let b = n.x * n.y * a;
            let t = Vec3::new(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
            let bt = Vec3::new(b, s + n.y * n.y * a, -n.y);
            (t, bt)
        };
        let mut max_normal_deg = 0.0_f32;
        let mut max_tangent_deg = 0.0_f32;
        for iz in -4..=4 {
            for iy in -4..=4 {
                for ix in -4..=4 {
                    if ix == 0 && iy == 0 && iz == 0 {
                        continue;
                    }
                    let n = Vec3::new(ix as f32, iy as f32, iz as f32).normalize();
                    let decoded_n = oct_unpack_10(oct_pack_10(n));
                    let deg = n.dot(decoded_n).clamp(-1.0, 1.0).acos().to_degrees();
                    max_normal_deg = max_normal_deg.max(deg);

                    let (t_true, b_true) = basis(n);
                    let (t_q, b_q) = basis(decoded_n);
                    for k in 0..8 {
                        let ang = k as f32 * std::f32::consts::TAU / 8.0 + 0.13;
                        let tangent = (t_true * ang.cos() + b_true * ang.sin()).normalize();
                        // Encode relative to quantized normal's Duff basis (matching gbuffer.wesl).
                        let enc = (tangent.dot(b_q).atan2(tangent.dot(t_q))
                            / std::f32::consts::TAU)
                            .rem_euclid(1.0);
                        let q8 = (enc * 255.0).round() as u32;
                        let dec_ang = (q8 as f32 / 255.0) * std::f32::consts::TAU;
                        let dec_t = (t_q * dec_ang.cos() + b_q * dec_ang.sin()).normalize();
                        let t_deg = tangent.dot(dec_t).clamp(-1.0, 1.0).acos().to_degrees();
                        max_tangent_deg = max_tangent_deg.max(t_deg);
                    }
                }
            }
        }
        assert!(
            max_normal_deg < 0.25,
            "10-bit oct normal max error {max_normal_deg:.4} deg exceeds 0.25 deg budget"
        );
        assert!(
            max_tangent_deg < 1.5,
            "8-bit tangent angle max error {max_tangent_deg:.4} deg exceeds 1.5 deg budget"
        );

        for shading_model in 0..=6u32 {
            for mirror_or_field in 0..=4u32 {
                for selective in [false, true] {
                    let packed = (shading_model & 15)
                        | ((mirror_or_field & 7) << 4)
                        | if selective { 128 } else { 0 };
                    let unorm = packed as f32 / 255.0;
                    let unpacked = (unorm * 255.0).round() as u32;
                    assert_eq!(unpacked & 15, shading_model);
                    assert_eq!((unpacked >> 4) & 7, mirror_or_field);
                    assert_eq!((unpacked & 128) != 0, selective);
                }
            }
        }
        for receive_shadow in [false, true] {
            for has_bake in [false, true] {
                let packed = u32::from(receive_shadow) | (u32::from(has_bake) << 1);
                let unorm = packed as f32 / 3.0;
                let unpacked = (unorm * 3.0).round() as u32;
                assert_eq!((unpacked & 1) != 0, receive_shadow);
                assert_eq!((unpacked & 2) != 0, has_bake);
            }
        }
    }
}
