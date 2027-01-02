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
pub(crate) mod sky_atmosphere;
pub mod skybox;
pub mod tiles;
pub mod tonemap;
pub mod ui;

pub use crate::render::shader::{
    ComputePipelineEntry, ComputePipelineKey, ObjectGroupKind, PbrShaders, Pipeline,
    PipelineCache, PipelineKey, ShaderIndex, StencilMode, SystemPipelineState,
};

use crate::fileloader::cooked::LightKind;
use crate::foundation::Result;
use crate::foundation::math::{Mat4, Vec3};
use crate::render::{BakedLightOccluderGpu, BakedLightOcclusion, DebugViewMode, MAX_BAKED_OCCLUDERS};
use crate::render::draw_resources::DrawResources;
use crate::render::graph::{
    Blackboard, GpuUniform, PassContext, RenderGraph, RgDepthProvider, RgFromBlackboard, RgHandle,
    RgParamBinder, RgPassParams, SystemShaderContract, TextureTag,
};
use crate::render::pbr::{PbrLight, PbrPass};
use crate::render::resource::GpuResourceCache;
use crate::render::scene_draw::{
    CompiledRendererList, CullViewId, DrawSubmitter, IndexedDrawSubmitter, RegisteredRendererList,
    RendererListFilter, ViewCull,
};
use crate::render::view::{FrameRendererLists, ViewPassResources};
use crate::rhi::{gfx, gpu};
use crate::scene::GlobalRenderParams;

pub const SCENE_COLOR: gfx::Format = gfx::Format::Rgba16Float;
pub const GBUFFER_FORMATS: [gfx::Format; 4] = [
    gfx::Format::Rgb10a2Unorm,
    gfx::Format::Rgba8Srgb,
    gfx::Format::Rgba8,
    gfx::Format::Rgba8,
];
pub const DEPTH: gfx::Format = gfx::Format::Depth24PlusStencil8;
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
pub const MAX_PLANAR_RECEIVERS: usize = 8;
pub const VIEW_UNIFORM_BYTES: usize =
    320 + 80 * MAX_PUNCTUAL_LIGHTS + 32 * MAX_PLANAR_RECEIVERS + BakedLightOcclusion::UNIFORM_BYTES;
const _: () = assert!(VIEW_UNIFORM_BYTES == 3472);
/// Byte size of `falx::scene_common::UserGlobals` (`time: vec4 + wind: vec4 + custom: array<vec4, 8>`).
pub const USER_GLOBALS_BYTES: usize = 160;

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
    pub screen_ssr: Option<RgHandle<TextureTag>>,
    pub gb_a: Option<RgHandle<TextureTag>>,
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
    pub default_user_globals: gfx::Buffer,
    pub linear_sampler: gfx::Sampler,
    pub clamp_sampler: gfx::Sampler,
    pub nearest_clamp_sampler: gfx::Sampler,
    pub aniso_repeat_sampler: gfx::Sampler,
    pub black_view: gfx::TextureView,
    pub white_view: gfx::TextureView,
    pub animation_seconds: f32,
    pub prev_animation_seconds: f32,
    pub frame_number: u64,
    pub debug_view_mode: DebugViewMode,
}

/// Strongly typed GPU struct matching `falx::scene_common::PunctualLight` (`64` bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, GpuUniform)]
pub struct PunctualLightGpu {
    pub pos_kind: [f32; 4],
    pub dir_range: [f32; 4],
    pub color_intensity: [f32; 4],
    pub cone_params: [f32; 4],
}

/// Strongly typed GPU struct matching `falx::scene_common::PlanarReceiver` (`32` bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, GpuUniform)]
pub struct PlanarReceiverGpu {
    pub plane: [f32; 4],
    pub transform: [f32; 4],
}

/// Strongly typed GPU uniform matching `deferred_lighting.wesl::PlanarReceivers` (`128` bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, GpuUniform)]
pub struct PlanarReceiversGpu {
    pub receivers: [PlanarReceiverGpu; 4],
}

/// Strongly typed GPU uniform matching `falx::scene_common::View` (`3472` bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, GpuUniform)]
pub struct ViewGpu {
    pub view_projection: [[f32; 4]; 4],
    pub shadow_view_projection: [[f32; 4]; 4],
    pub eye: [f32; 4],
    pub light_direction: [f32; 4],
    pub light_color: [f32; 4],
    pub shadow_params: [f32; 4],
    pub ibl_ambient: [f32; 4],
    pub env_params: [f32; 4],
    pub lights: [PunctualLightGpu; MAX_PUNCTUAL_LIGHTS],
    pub probe_position: [f32; 4],
    pub probe_min: [f32; 4],
    pub probe_max: [f32; 4],
    pub areas: [[f32; 4]; MAX_PUNCTUAL_LIGHTS],
    pub reflection: [f32; 4],
    pub planar_plane: [f32; 4],
    pub planar_transform: [f32; 4],
    pub planar_receivers: [PlanarReceiverGpu; MAX_PLANAR_RECEIVERS],
    pub baked_occlusion: [u32; 4],
    pub baked_occluders: [BakedLightOccluderGpu; MAX_BAKED_OCCLUDERS],
}

const _: () = assert!(std::mem::size_of::<ViewGpu>() == VIEW_UNIFORM_BYTES);

/// Strongly typed GPU uniform matching `falx::scene_common::UserGlobals` (`160` bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, GpuUniform)]
pub struct UserGlobalsGpu {
    pub time: [f32; 4],
    pub wind: [f32; 4],
    pub custom: [[f32; 4]; 8],
}

const _: () = assert!(std::mem::size_of::<UserGlobalsGpu>() == USER_GLOBALS_BYTES);

/// Strongly typed GPU uniform matching `falx::scene_common::ShadowView` (`80` bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, GpuUniform)]
pub struct ShadowViewGpu {
    pub light_view_projection: [[f32; 4]; 4],
    pub clip_plane: [f32; 4],
}

/// Strongly typed GPU uniform matching `falx::scene_common::PlanarDepthView` (`80` bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, GpuUniform)]
pub struct PlanarDepthViewGpu {
    pub vp: [[f32; 4]; 4],
    pub clip_plane: [f32; 4],
}

/// Builds Layer 1 `UserGlobalsGpu` (`@group(0) @binding(12)`, 160 bytes) matching `falx::scene_common::UserGlobals`.
pub(crate) fn build_user_globals(
    time: f32,
    prev_time: f32,
    dt: f32,
    frame_number: u64,
    globals: &GlobalRenderParams,
) -> UserGlobalsGpu {
    UserGlobalsGpu {
        time: [time, prev_time, dt, (frame_number & 0x00ff_ffff) as f32],
        wind: globals.wind,
        custom: globals.custom,
    }
}

/// Packs Layer 1 `UserGlobals` (`@group(0) @binding(12)`, 160 bytes) matching `falx::scene_common::UserGlobals`.
pub(crate) fn pack_user_globals(
    time: f32,
    prev_time: f32,
    dt: f32,
    frame_number: u64,
    globals: &GlobalRenderParams,
) -> [u8; USER_GLOBALS_BYTES] {
    let pod = build_user_globals(time, prev_time, dt, frame_number, globals);
    pod.as_bytes().try_into().expect("UserGlobalsGpu is 160 bytes")
}

/// Binds Shader 2.0 `@group(0)` tail slots (`user_globals` + 4 engine static shared samplers).
/// Extra names unused by a pass are safely ignored by `NameBindCollector`.
pub(crate) fn bind_v2_static_group0_tail(
    binder: &mut dyn RgParamBinder,
    user_globals: Option<&gfx::Buffer>,
    globals: &FrameGlobals,
) {
    binder.bind_external_buffer(
        "user_globals",
        user_globals.unwrap_or(&globals.default_user_globals),
    );
    binder.bind_sampler("sampler_linear_repeat", &globals.linear_sampler);
    binder.bind_sampler("sampler_linear_clamp", &globals.clamp_sampler);
    binder.bind_sampler("sampler_nearest_clamp", &globals.nearest_clamp_sampler);
    binder.bind_sampler("sampler_aniso_repeat", &globals.aniso_repeat_sampler);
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
    pub(crate) frame_lists: &'a mut FrameRendererLists,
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

    /// Returns all unique Canonical `@group(0)` pipeline keys required by `list_id`
    /// (1 for homogeneous lists; 2 when a Forward list mixes Lit and Forward-Lite Unlit/CustomForward draws).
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

    /// Submits a compiled `RendererList` into `rp` with a per-layout `@group(0)` table
    /// (for lists that may mix Full Forward and Forward-Lite pipelines).
    pub fn submit_renderer_list_with_group0_table(
        &self,
        rp: &mut gpu::RenderPass<'_>,
        list_id: u16,
        pass_groups: &[gfx::Bindings],
    ) -> Result<usize> {
        let Some(list) = self.frame_lists.system.compiled(list_id) else {
            return Ok(0);
        };
        IndexedDrawSubmitter.submit_with_group0_table(rp, list, pass_groups)
    }
}

/// Builds and caches Canonical `@group(0)` BindGroup(s) for `list_id` (1 for homogeneous lists,
/// up to 2 for mixed Full/Lite Forward lists) and submits the compiled `RendererList`.
pub fn submit_renderer_list_with_group0(
    ctx: &mut PassContext<'_, PipelineExecEnv<'_>>,
    list_id: u16,
    mut bind_group0: impl FnMut(
        &mut PassContext<'_, PipelineExecEnv<'_>>,
        PipelineKey,
    ) -> Result<gfx::Bindings>,
) -> Result<usize> {
    // Empty lists (including those waiting for PSOs) have no layout to bind.
    let g0_pipes: smallvec::SmallVec<[PipelineKey; 2]> =
        ctx.env().renderer_list_group0_pipes(list_id).into();
    if g0_pipes.is_empty() {
        return Ok(0);
    }
    let mut pass_groups: smallvec::SmallVec<[gfx::Bindings; 2]> =
        smallvec::SmallVec::with_capacity(g0_pipes.len());
    for g0_pipe in g0_pipes {
        pass_groups.push(bind_group0(ctx, g0_pipe)?);
    }
    let (rp, env) = ctx.split_raster_and_env()?;
    env.submit_renderer_list_with_group0_table(rp, list_id, &pass_groups)
}

/// Pre-recipe prepared pass metadata populated during `ViewPrepare` before `Recipe::build_view`.
#[derive(Default)]
pub struct ViewPreparedData {
    pub lighting: tiles::LightingPath,
    pub shadow_update: Option<shadow::Update>,
    pub shadow_had_draws: bool,
    pub post: Option<post::ViewPostPlan>,
    pub planar_captures: planar::Captures,
    pub view_pass_data: Option<ViewPassResources>,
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
    pub(crate) frame_lists: &'a mut FrameRendererLists,
    pub pass: &'a PbrPass,
    pub size: [u32; 2],
    pub output_format: gfx::Format,
    pub shadow_size: u32,
    pub lights: PackedLights,
    pub has_transmitting: bool,
    pub max_extra_passes: u16,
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
    pub fn primary_forward_pass_data(&self) -> Option<&ViewPassResources> {
        self.prepared.view_pass_data.as_ref()
    }

    /// Allocates a pooled, frame-scoped uniform buffer populated from a strongly typed
    /// `#[derive(GpuUniform)]` struct for built-in features and `FeatureExtensions`.
    pub fn alloc_uniform_pod<T: GpuUniform>(&mut self, value: &T) -> Result<gfx::Buffer> {
        self.resources.uniform_pod(self.device, value)
    }
}

/// Uniform feature contract composed by `MainPbrPipeline` and `PreviewPipeline`.
pub trait RenderFeature {
    fn name(&self) -> &'static str;

    /// Optional prewarm hook invoked before surface acquisition so extension features can
    /// precompile their required graphics `PipelineKey`s alongside built-in passes.
    fn prewarm(
        &self,
        _pass: &PbrPass,
        _shader_index: &ShaderIndex,
        _output_format: gfx::Format,
        _scene_color_format: gfx::Format,
        _keys: &mut std::collections::HashSet<PipelineKey>,
    ) -> Result<()> {
        Ok(())
    }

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

/// Strongly typed GPU uniform matching `engine/assets/shaders/system/skybox.wesl::SkyView`.
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct SkyViewGpu {
    pub inv_view_projection: [[f32; 4]; 4],
    pub eye: [f32; 4],
    pub params: [f32; 4],
    pub ambient_color: [f32; 4],
}

#[derive(RgPassParams)]
pub struct SkyboxParams {
    #[rg(uniform_pod = SkyViewGpu, name = "sky")]
    pub sky: gfx::Buffer,
    #[rg(external_texture, name = "skybox_map")]
    pub skybox_map: gfx::TextureView,
    #[rg(sampler, name = "skybox_sampler")]
    pub skybox_sampler: gfx::Sampler,
}

pub const fn skybox_contract() -> SystemShaderContract {
    SystemShaderContract {
        role: "skybox",
        collect_bindings: SkyboxParams::collect_schema,
        keywords: &[],
    }
}

#[derive(RgPassParams)]
struct ShadowDepthPassParams {
    #[rg(uniform_pod = ShadowViewGpu, name = "shadow")]
    shadow: gfx::Buffer,
    #[rg(group = 2, external_storage_read_pod = crate::render::scene_draw::ObjectGpu, name = "objects")]
    objects: gfx::Buffer,
}

#[derive(RgPassParams)]
struct GeometryPrepassParams {
    #[rg(uniform_pod = post::GeometryViewGpu, name = "geometry")]
    geometry: gfx::Buffer,
    #[rg(group = 2, external_storage_read_pod = crate::render::scene_draw::ObjectGpu, name = "objects")]
    objects: gfx::Buffer,
}

#[derive(RgPassParams)]
struct PlanarDepthPassParams {
    #[rg(uniform_pod = PlanarDepthViewGpu, name = "planar_geometry")]
    planar_geometry: gfx::Buffer,
    #[rg(group = 2, external_storage_read_pod = crate::render::scene_draw::ObjectGpu, name = "objects")]
    objects: gfx::Buffer,
}

/// Complete bidirectional contract registry for every built-in System, Compute, Geometry,
/// Skybox, UI, and modular PostProcess shader role.
pub fn builtin_system_shader_contracts() -> Vec<SystemShaderContract> {
    let mut contracts = vec![
        forward::deferred_lighting_contract(),
        forward::opaque_snapshot_contract(),
        SystemShaderContract {
            role: "shadow_depth",
            collect_bindings: ShadowDepthPassParams::collect_schema,
            keywords: &[],
        },
        // The scissored depth clear uses only the built-in vertex index.
        SystemShaderContract {
            role: "shadow_clear",
            collect_bindings: |_| {},
            keywords: &[],
        },
        SystemShaderContract {
            role: "pre_depth_opaque",
            collect_bindings: GeometryPrepassParams::collect_schema,
            keywords: &[],
        },
        SystemShaderContract {
            role: "velocity_opaque",
            collect_bindings: GeometryPrepassParams::collect_schema,
            keywords: &[],
        },
        SystemShaderContract {
            role: "velocity_skinned_opaque",
            collect_bindings: GeometryPrepassParams::collect_schema,
            keywords: &[],
        },
        SystemShaderContract {
            role: "pre_depth_planar_opaque",
            collect_bindings: PlanarDepthPassParams::collect_schema,
            keywords: &[],
        },
        tiles::contract(),
        crate::render::driven::submit::contract(),
        crate::render::driven::selection::contract(),
        crate::render::driven::clusters::contract(),
        crate::render::driven::hiz::contract(),
        crate::render::driven::hiz::test_contract(),
        crate::render::skinning::contract(),
        skybox_contract(),
        tonemap::ToneMapFeature::contract(),
        ui::contract(),
    ];
    contracts.extend_from_slice(post::POST_CONTRACTS);
    contracts
}

/// Skybox draw data bound via RenderGraph's cross-frame `FrameBindGroupCache`.
#[derive(Clone)]
pub struct SkyDraw {
    pub pipeline_key: PipelineKey,
    pub sky_buf: gfx::Buffer,
    pub sky_view: gfx::TextureView,
    pub sampler: gfx::Sampler,
}

pub fn record_sky_draw_bound(
    ctx: &mut PassContext<'_, PipelineExecEnv<'_>>,
    pipe_key: PipelineKey,
    bound: &SkyboxParamsBound,
) -> Result<()> {
    let bindings = ctx.build_params_bind_group_with::<SkyboxParams, _>(bound, |env| {
        env.pipelines[&pipe_key].group0()
    })?;
    let (rp, env) = ctx.split_raster_and_env()?;
    rp.set_pipeline(&env.pipelines[&pipe_key].raw);
    rp.set_bind_group(0, &bindings);
    rp.draw(0..3, 0..1);
    Ok(())
}

pub fn record_sky_draw(
    ctx: &mut PassContext<'_, PipelineExecEnv<'_>>,
    sky: &SkyDraw,
) -> Result<()> {
    let bound = SkyboxParamsBound {
        sky: sky.sky_buf.clone(),
        skybox_map: sky.sky_view.clone(),
        skybox_sampler: sky.sampler.clone(),
    };
    record_sky_draw_bound(ctx, sky.pipeline_key, &bound)
}

pub struct PackedPunctual {
    pub pos_kind: [f32; 4],
    pub dir_range: [f32; 4],
    pub color_intensity: [f32; 4],
    pub cone_params: [f32; 4],
    /// Rectangle half-axes, or [pitch, near, signed projection scale, bias]
    /// after shadow layout. Negative scale selects a single spot page.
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

fn budgeted_lights(lights: &[PbrLight]) -> impl Iterator<Item = &PbrLight> {
    // RenderScene supplies HashMap values without entity IDs. Rank by the
    // authored peak channel before flicker, then break ties on all source
    // fields. Identical keys therefore have identical shader inputs.
    let rank = |l: &&PbrLight| {
        let d = l.data;
        let peak = Vec3::from_array(d.color).max_element() * d.intensity;
        (
            std::cmp::Reverse(if peak > 0. { peak.to_bits() } else { 0 }),
            !(d.cast_shadow && d.kind != LightKind::Rect),
            d.kind as u8,
            d.color.map(f32::to_bits),
            [
                d.intensity,
                d.range,
                d.inner_cone,
                d.outer_cone,
                d.source_radius,
                d.shadow_bias,
                d.rect_size[0],
                d.rect_size[1],
                d.baked_diffuse,
                d.flicker,
            ]
            .map(f32::to_bits),
            l.model.to_cols_array().map(f32::to_bits),
        )
    };
    let mut sun = None;
    let mut local = smallvec::SmallVec::<[&PbrLight; MAX_PUNCTUAL_LIGHTS]>::new();
    for light in lights {
        if light.data.kind != LightKind::Directional {
            local.push(light);
        } else if sun.is_none_or(|old| rank(&light) < rank(&old)) {
            sun = Some(light);
        }
    }
    // Preserve the normal path's page order and sort only the winning slice.
    if local.len() > MAX_PUNCTUAL_LIGHTS {
        local.select_nth_unstable_by_key(MAX_PUNCTUAL_LIGHTS, rank);
        local.truncate(MAX_PUNCTUAL_LIGHTS);
        local.sort_unstable_by_key(rank);
    }
    sun.into_iter().chain(local)
}

pub(crate) fn collect_lights(pass: &PbrPass, seconds: f32) -> PackedLights {
    let mut sun_radius = 0.;
    let mut sun_baked = 0.;
    let mut sun_dir = Vec3::new(0.45, 0.78, 0.42).normalize();
    let mut sun_color = Vec3::new(3.2, 3.05, 2.85);
    let mut shadow_enabled = false;
    let mut shadow_bias = 0.0025_f32;
    let mut punctual = Vec::with_capacity(pass.lights.len().min(MAX_PUNCTUAL_LIGHTS));

    for l in budgeted_lights(&pass.lights) {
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
                sun_dir = (-forward).try_normalize().unwrap_or(Vec3::Y);
                sun_color = radiance;
                shadow_enabled = l.data.cast_shadow;
                shadow_bias = l.data.shadow_bias;
                sun_radius = l.data.source_radius;
                sun_baked = l.data.baked_diffuse;
            }
            LightKind::Point | LightKind::Spot | LightKind::Rect => {
                let kind_f = l.data.kind as u8 as f32;
                let shadow = l.data.cast_shadow && l.data.kind != LightKind::Rect;
                let area = if shadow {
                    [0., 0., 0., l.data.shadow_bias]
                } else {
                    let axis = l.model.transform_vector3(Vec3::X);
                    let right = (axis - forward * axis.dot(forward))
                        .try_normalize()
                        .unwrap_or(Vec3::X);
                    (right * (0.5 * l.data.rect_size[0]))
                        .extend(0.5 * l.data.rect_size[1])
                        .to_array()
                };
                punctual.push(PackedPunctual {
                    pos_kind: [pos.x, pos.y, pos.z, kind_f],
                    dir_range: [forward.x, forward.y, forward.z, l.data.range],
                    color_intensity: [radiance.x, radiance.y, radiance.z, f32::from(shadow)],
                    cone_params: [
                        l.data.inner_cone.cos(),
                        l.data.outer_cone.cos(),
                        l.data.source_radius,
                        l.data.baked_diffuse,
                    ],
                    area,
                });
            }
        }
    }

    let (sun_eye, shadow_vp) =
        single_sun_projection(pass, sun_dir, pass.shadow_map_size.clamp(256, 4096));
    PackedLights {
        sun_dir,
        sun_eye,
        sun_color,
        sun_radius,
        sun_baked,
        shadow_enabled,
        shadow_bias,
        shadow_vp,
        punctual,
    }
}

fn single_sun_projection(pass: &PbrPass, sun_dir: Vec3, resolution: u32) -> (Vec3, Mat4) {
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
    let step = 2. * extent / resolution as f32;
    light_view.w_axis.x = (light_view.w_axis.x / step).round() * step;
    light_view.w_axis.y = (light_view.w_axis.y / step).round() * step;
    let light_proj = orthographic_rh_zo(-extent, extent, -extent, extent, 0.5, 60.0);
    (light_pos, light_proj * light_view)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_view_uniform(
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
    local_reflections_offset: u32,
    baked_lighting_blend: f32,
    reflection: [f32; 4],
    planar_plane: [f32; 4],
    planar_transform: [f32; 4],
    receivers: &[([f32; 4], [f32; 4])],
    baked_occlusion: [u32; 4],
    baked_occluders: [BakedLightOccluderGpu; MAX_BAKED_OCCLUDERS],
) -> ViewGpu {
    let mut lights = [PunctualLightGpu::default(); MAX_PUNCTUAL_LIGHTS];
    let mut areas = [[0.0f32; 4]; MAX_PUNCTUAL_LIGHTS];
    for (i, p) in punctual.iter().take(MAX_PUNCTUAL_LIGHTS).enumerate() {
        lights[i] = PunctualLightGpu {
            pos_kind: p.pos_kind,
            dir_range: p.dir_range,
            color_intensity: p.color_intensity,
            cone_params: p.cone_params,
        };
        areas[i] = p.area;
    }

    let active = if probe.is_some() { 1.0 } else { 0.0 };
    let [p_pos, p_min, p_max] = probe.map_or([[0.; 3]; 3], |p| [p.position, p.min, p.max]);
    // Preserve the active flag. Reuse the two box padding words for the atlas
    // offset and the world-local lighting blend, without growing the view ABI.
    let blend = GlobalRenderParams::bounded_lighting_blend(baked_lighting_blend);

    let mut planar_receivers = [PlanarReceiverGpu::default(); MAX_PLANAR_RECEIVERS];
    for (i, &(plane, transform)) in receivers.iter().take(MAX_PLANAR_RECEIVERS).enumerate() {
        planar_receivers[i] = PlanarReceiverGpu { plane, transform };
    }

    ViewGpu {
        view_projection: view_proj.to_cols_array_2d(),
        shadow_view_projection: shadow_vp.to_cols_array_2d(),
        eye: [eye[0], eye[1], eye[2], sample_phase],
        light_direction: [sun_dir.x, sun_dir.y, sun_dir.z, sun_radius],
        light_color: [sun_color.x, sun_color.y, sun_color.z, sun_baked],
        shadow_params: [
            punctual_count as f32,
            if shadow_enabled { 1.0 } else { 0.0 },
            shadow_bias,
            shadow_texel,
        ],
        ibl_ambient: [
            ambient_color[0] * ambient_intensity,
            ambient_color[1] * ambient_intensity,
            ambient_color[2] * ambient_intensity,
            ibl_intensity,
        ],
        env_params: [prefilter_max_mip, exposure, has_ibl, seconds],
        lights,
        probe_position: [p_pos[0], p_pos[1], p_pos[2], active],
        probe_min: [p_min[0], p_min[1], p_min[2], local_reflections_offset as f32],
        probe_max: [p_max[0], p_max[1], p_max[2], blend],
        areas,
        reflection,
        planar_plane,
        planar_transform,
        planar_receivers,
        baked_occlusion,
        baked_occluders,
    }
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
    use crate::fileloader::material_v2::MaterialRenderState;
    use crate::fileloader::shader::{Binding, BindingKind, Stage, VariantValue};
    use crate::fileloader::shader_v2::{
        CompiledStageRef, CompiledVariant, MaterialLayout, ShaderCapabilities, ShaderEntry,
        ShaderLibraryV2, ShadingModelId, StageBlob, compute_variant_key_hash,
    };
    use crate::fileloader::uid::{AssetUid, builtin_uids};
    use crate::render::scene_draw::PassTag;
    use std::collections::BTreeMap;

    #[test]
    fn pipeline_cache_v2_validates_3group_abi_and_pads_skipped_group1() {
        use crate::render::graph::tests::FakeDevice;
        use crate::rhi::gpu::Device as _;

        let device = FakeDevice::default_wgpu_like();
        let empty = device.bind_group_layout(&[]).unwrap();

        let mut lib = ShaderLibraryV2::default();
        lib.intern_blob(StageBlob::from_wgsl(String::new()));
        let vs_stage = CompiledStageRef {
            kind: Stage::Vertex,
            entry: "vertex_main".into(),
            blob_index: 0,
            constants: Vec::new(),
            inputs: Vec::new(),
            workgroup_size: [1, 1, 1],
        };

        // Shader 0: opaque Storage shadow_depth using @group(0) and @group(2) (skipping @group(1)).
        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.engine", "/shaders/shadow"),
            path: "engine/shadow.shader.toml".into(),
            name: "Shadow".into(),
            variants: vec![CompiledVariant {
                pass: "shadow".into(),
                role: "shadow_depth".into(),
                variant_key_hash: compute_variant_key_hash("shadow", &BTreeMap::new(), None),
                values: BTreeMap::new(),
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
                        minimum_size: Some(304),
                        fields: Vec::new(),
                    },
                ],
                stages: vec![vs_stage.clone()],
                capabilities: ShaderCapabilities::default(),
                default_render_state: MaterialRenderState::default(),
            }],
            ..Default::default()
        });

        // Shader 1: invalid mixed @group(0) forward shader -> must be rejected.
        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.test", "/shaders/invalid_mixed"),
            path: "assets/shaders/invalid_mixed.shader.toml".into(),
            name: "InvalidMixed".into(),
            variants: vec![CompiledVariant {
                pass: "forward".into(),
                role: "forward_opaque".into(),
                variant_key_hash: compute_variant_key_hash("forward", &BTreeMap::new(), None),
                values: BTreeMap::new(),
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
                        minimum_size: Some(304),
                        fields: Vec::new(),
                    },
                ],
                stages: vec![vs_stage],
                capabilities: ShaderCapabilities::default(),
                default_render_state: MaterialRenderState::default(),
            }],
            ..Default::default()
        });

        let shaders = PbrShaders::web(&lib);
        let mut cache = PipelineCache::new();

        let shadow_pipe = cache
            .get_or_create(
                &device,
                shaders,
                PipelineKey {
                    shader_idx: 0,
                    variant_idx: 0,
                    color: None,
                    depth: Some(SHADOW_DEPTH),
                    samples: 1,
                    cull: gfx::CullMode::Back,
                    blend: gfx::Blend::Replace,
                    depth_write: true,
                    depth_compare: gfx::DepthCompare::LessEqual,
                    reuse_depth: false,
                    stencil: StencilMode::None,
                },
                &empty,
            )
            .unwrap();
        assert_eq!(shadow_pipe.layouts.len(), 3);
        assert!(shadow_pipe.layouts[1].same_resource(&empty));
        assert!(!shadow_pipe.has_material_group);
        assert_eq!(shadow_pipe.object_group_kind, ObjectGroupKind::Minimal);
        assert!(shadow_pipe.uses_instance_slot1);

        let err = cache
            .get_or_create(
                &device,
                shaders,
                PipelineKey {
                    shader_idx: 1,
                    variant_idx: 0,
                    color: Some(SCENE_COLOR),
                    depth: Some(DEPTH),
                    samples: 1,
                    cull: gfx::CullMode::Back,
                    blend: gfx::Blend::Replace,
                    depth_write: true,
                    depth_compare: gfx::DepthCompare::Less,
                    reuse_depth: false,
                    stencil: StencilMode::None,
                },
                &empty,
            )
            .err()
            .expect("legacy mixed @group(0) geometry shader must be rejected");
        assert!(err.0.contains("3-group ABI"), "unexpected error: {err}");
    }

    #[test]
    fn deferred_mrt_targets_debug_view_blend_shadow_bias_and_scheme2a_encoding() {
        use crate::render::graph::tests::FakeDevice;
        use crate::rhi::gpu::Device as _;

        let device = FakeDevice::default_wgpu_like();
        let empty = device.bind_group_layout(&[]).unwrap();

        let mk_stage = |kind: Stage| CompiledStageRef {
            kind,
            entry: "main".into(),
            blob_index: 0,
            constants: Vec::new(),
            inputs: Vec::new(),
            workgroup_size: [1, 1, 1],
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

        let mut lib = ShaderLibraryV2::default();
        lib.intern_blob(StageBlob::from_wgsl(String::new()));
        let mut lit_caps = ShaderCapabilities {
            shading_model: ShadingModelId::DefaultLit,
            ..Default::default()
        };
        lit_caps.recompute_fallback_gates(false);

        lib.shaders.push(ShaderEntry {
            uid: builtin_uids::lit_shader(),
            path: "engine/lit.shader.toml".into(),
            name: "StandardLit".into(),
            shading_model: ShadingModelId::DefaultLit,
            layout: MaterialLayout::build(&[], vec![], vec![]).unwrap(),
            inferred_pass_keywords: BTreeMap::from([
                ("forward".into(), vec!["USE_ALPHA_MASK".into()]),
                ("gbuffer".into(), vec!["USE_ALPHA_MASK".into()]),
            ]),
            default_keywords: BTreeMap::from([(
                "USE_ALPHA_MASK".into(),
                VariantValue::Bool(false),
            )]),
            variants: vec![
                CompiledVariant {
                    pass: "forward".into(),
                    role: "forward_opaque".into(),
                    variant_key_hash: compute_variant_key_hash(
                        "forward",
                        &BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(false))]),
                        Some(&["USE_ALPHA_MASK".into()]),
                    ),
                    values: BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(false))]),
                    bindings: vec![
                        mk_b(0, 0, "view", BindingKind::Uniform),
                        mk_b(1, 0, "materials", ro_storage),
                        mk_b(2, 0, "objects", ro_storage),
                    ],
                    stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
                    capabilities: lit_caps.clone(),
                    default_render_state: MaterialRenderState::default(),
                },
                CompiledVariant {
                    pass: "gbuffer".into(),
                    role: "deferred".into(),
                    variant_key_hash: compute_variant_key_hash(
                        "gbuffer",
                        &BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(false))]),
                        Some(&["USE_ALPHA_MASK".into()]),
                    ),
                    values: BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(false))]),
                    bindings: vec![
                        mk_b(0, 0, "view", BindingKind::Uniform),
                        mk_b(1, 0, "materials", ro_storage),
                        mk_b(2, 0, "objects", ro_storage),
                        mk_b(2, 1, "lightmap", BindingKind::Texture2D),
                    ],
                    stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
                    capabilities: lit_caps,
                    default_render_state: MaterialRenderState::default(),
                },
            ],
            ..Default::default()
        });
        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.engine", "/shaders/deferred_lighting"),
            path: "engine/deferred_lighting.shader.toml".into(),
            name: "DeferredLighting".into(),
            variants: vec![CompiledVariant {
                pass: "tiled_lighting".into(),
                role: "tiled_lighting".into(),
                variant_key_hash: compute_variant_key_hash("tiled_lighting", &BTreeMap::new(), None),
                values: BTreeMap::new(),
                bindings: vec![mk_b(0, 0, "view", BindingKind::Uniform)],
                stages: vec![mk_stage(Stage::Vertex), mk_stage(Stage::Fragment)],
                capabilities: ShaderCapabilities::default(),
                default_render_state: MaterialRenderState::default(),
            }],
            ..Default::default()
        });
        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.engine", "/shaders/shadow"),
            path: "engine/shadow.shader.toml".into(),
            name: "Shadow".into(),
            variants: vec![CompiledVariant {
                pass: "shadow".into(),
                role: "shadow_depth".into(),
                variant_key_hash: compute_variant_key_hash("shadow", &BTreeMap::new(), None),
                values: BTreeMap::new(),
                bindings: vec![
                    mk_b(0, 0, "shadow", BindingKind::Uniform),
                    mk_b(2, 0, "objects", ro_storage),
                ],
                stages: vec![mk_stage(Stage::Vertex)],
                capabilities: ShaderCapabilities::default(),
                default_render_state: MaterialRenderState::default(),
            }],
            ..Default::default()
        });

        let index = ShaderIndex::build(&lib);
        let shaders = PbrShaders::web(&lib);
        let mut cache = PipelineCache::new();

        // 1. Primary Deferred PSO: 5 heterogeneous color targets (Rg11b10Ufloat + 4x32-bit GBuffer).
        let def_primary_key = index
            .resolve_pass_v2(
                builtin_uids::lit_shader(),
                PassTag::Deferred,
                &BTreeMap::new(),
                MaterialRenderState::default(),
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
        assert_eq!(depth.unwrap().format, gfx::Format::Depth24PlusStencil8);
        assert_eq!(depth.unwrap().compare, gfx::DepthCompare::Equal);
        assert!(!depth.unwrap().write);
        let gb_stencil = depth
            .unwrap()
            .stencil
            .expect("Deferred BasePass must enable 3-bit Stencil write");
        assert_eq!(gb_stencil.read_mask, 0x07);
        assert_eq!(gb_stencil.write_mask, 0x07);
        assert_eq!(gb_stencil.front.compare, gfx::DepthCompare::Always);
        assert_eq!(gb_stencil.front.pass_op, gfx::StencilOp::Replace);

        // 2. TiledLighting uses Blend::AdditiveRgb + 3-bit Stencil Equal test in Lit mode,
        //    and Blend::Replace without Stencil test in DebugViewMode.
        let light_key = index
            .tiled_lighting_key(gfx::Format::Rg11b10Ufloat, 1, DebugViewMode::Lit)
            .unwrap();
        assert_eq!(light_key.blend, gfx::Blend::AdditiveRgb);
        assert_eq!(light_key.depth, Some(DEPTH));
        assert_eq!(light_key.stencil, StencilMode::LightingTest3Bit);
        let light_pipe = cache
            .get_or_create(&device, shaders, light_key, &empty)
            .unwrap();
        let (_, light_depth) = device.pipeline_targets_and_depth(&light_pipe.raw).unwrap();
        let light_stencil = light_depth
            .unwrap()
            .stencil
            .expect("TiledLighting Lit PSO must enable 3-bit Stencil test");
        assert_eq!(light_stencil.read_mask, 0x07);
        assert_eq!(light_stencil.write_mask, 0x00);
        assert_eq!(light_stencil.front.compare, gfx::DepthCompare::Equal);
        assert_eq!(light_stencil.front.pass_op, gfx::StencilOp::Keep);

        let dbg_key = index
            .tiled_lighting_key(gfx::Format::Rg11b10Ufloat, 0, DebugViewMode::ShadingModel)
            .unwrap();
        assert_eq!(dbg_key.blend, gfx::Blend::Replace);
        assert_eq!(dbg_key.depth, None);
        assert_eq!(dbg_key.stencil, StencilMode::None);

        // 3. Shadow PSO enables calibrated DepthBias (constant=2, slope_scale=2.0).
        let shadow_key = index.shadow_default_key(false).unwrap();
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

        // 4. Scheme 2A GBufferC bitfield exact round-trip across ALL 8 ShadingModels (0..=7 incl. Subsurface).
        for shading_model in 0..=7u32 {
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
    }
}
