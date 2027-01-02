//! Per-effect `#[derive(GpuUniform)]` payloads, `#[derive(RgPassParams)]` parameter blocks,
//! strict shader pipeline key helpers, and bidirectional `SystemShaderContract` exports
//! for all 10 modular screen-space post-processing shaders.
use crate::fileloader::shader::VariantValue;
use crate::foundation::Result;
use crate::render::features::{
    DEPTH, FrameGlobals, PipelineKey, SCENE_COLOR, ShaderIndex, StencilMode, SystemPipelineState,
    tiles::PrimaryTiles,
};
use crate::render::graph::{
    BufferTag, GpuUniform, ParamSlotKind, ParamSlotSchema, PassBuilder, PassContext,
    ResourceStateFlags, RgHandle, RgParamBinder, RgPassParams, RgRead, RgTextureOrExternal,
    SystemShaderContract, TextureTag,
};
use crate::rhi::gfx;

/// Matches `engine/assets/shaders/include/post_common.wesl::PostDispatch` (`112` bytes).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct PostDispatchGpu {
    pub inv_vp: [[f32; 4]; 4],
    pub size_inv_size: [f32; 4],
    pub near_far_time_weight: [f32; 4],
    pub material_flags: [u32; 4],
}

const _: () = assert!(std::mem::size_of::<PostDispatchGpu>() == 112);

/// `@group(0)` parameter block for programmable `domain(post_process)` (`eval_post`) passes.
/// Optional textures (`depth_tex`, `velocity_tex`, `gb_a`) are passed as `RgTextureOrExternal`
/// so unused textures neither force RenderGraph liveness nor trigger unused-binding errors.
#[derive(RgPassParams)]
pub struct CustomPostGroup0Params {
    #[rg(uniform_pod = crate::render::features::ViewGpu, name = "view")]
    pub view: gfx::Buffer,
    #[rg(uniform_pod = PostDispatchGpu, name = "post_dispatch")]
    pub post_dispatch: gfx::Buffer,
    #[rg(read_ps, name = "scene_color")]
    pub scene_color: RgHandle<TextureTag>,
    #[rg(read_ps_or_external, name = "depth_tex")]
    pub depth_tex: RgTextureOrExternal,
    #[rg(read_ps_or_external, name = "velocity_tex")]
    pub velocity_tex: RgTextureOrExternal,
    #[rg(read_ps_or_external, name = "gb_a")]
    pub gb_a: RgTextureOrExternal,
    #[rg(uniform_pod = crate::render::features::UserGlobalsGpu, name = "user_globals")]
    pub user_globals: gfx::Buffer,
    #[rg(sampler, name = "sampler_linear_repeat")]
    pub sampler_linear_repeat: gfx::Sampler,
    #[rg(sampler, name = "sampler_linear_clamp")]
    pub sampler_linear_clamp: gfx::Sampler,
    #[rg(sampler, name = "sampler_nearest_clamp")]
    pub sampler_nearest_clamp: gfx::Sampler,
    #[rg(sampler, name = "sampler_aniso_repeat")]
    pub sampler_aniso_repeat: gfx::Sampler,
}

/// Strongly typed pre-pass geometry uniform (`144` bytes) matching `falx::scene_common::GeometryView`.
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct GeometryViewGpu {
    pub vp: [[f32; 4]; 4],
    pub previous_vp: [[f32; 4]; 4],
    pub jitter: [f32; 4],
}

/// Matches `engine/assets/shaders/system/post_ao.wesl::AoParams` (`128` bytes).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct AoParamsGpu {
    pub inv_vp: [[f32; 4]; 4],
    pub eye: [f32; 4],
    pub size: [f32; 4],
    pub ao: [f32; 4],
    pub temporal: [f32; 4],
}

/// Matches `engine/assets/shaders/system/post_atmosphere.wesl::AtmosphereParams` (`352` bytes).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct AtmosphereParamsGpu {
    pub inv_vp: [[f32; 4]; 4],
    pub vp: [[f32; 4]; 4],
    pub sun_vp: [[f32; 4]; 4],
    pub eye: [f32; 4],
    pub size: [f32; 4],
    pub sun_dir: [f32; 4],
    pub sun_power: [f32; 4],
    pub medium: [f32; 4],
    pub air: [f32; 4],
    pub exterior: [f32; 4],
    pub room_min: [f32; 4],
    pub room_max: [f32; 4],
    pub temporal: [f32; 4],
}

/// Matches `engine/assets/shaders/system/post_taa.wesl::TaaParams` (`192` bytes).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct TaaParamsGpu {
    pub inv_vp: [[f32; 4]; 4],
    pub prev_vp: [[f32; 4]; 4],
    pub eye: [f32; 4],
    pub size: [f32; 4],
    pub time: [f32; 4],
    pub jitter: [f32; 4],
}

/// Matches `engine/assets/shaders/system/post_exposure.wesl::ExposureParams` (`48` bytes).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct ExposureParamsGpu {
    pub exposure: [f32; 4],
    pub adapt: [f32; 4],
    pub timing: [f32; 4],
}

/// Matches `engine/assets/shaders/system/post_dof.wesl::DofParams` (`96` bytes).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct DofParamsGpu {
    pub inv_vp: [[f32; 4]; 4],
    pub size: [f32; 4],
    pub dof: [f32; 4],
}

/// Matches `engine/assets/shaders/system/post_motion_blur.wesl::MotionBlurParams` (`192` bytes).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct MotionBlurParamsGpu {
    pub inv_vp: [[f32; 4]; 4],
    pub prev_vp: [[f32; 4]; 4],
    pub eye: [f32; 4],
    pub size: [f32; 4],
    pub jitter: [f32; 4],
    pub motion: [f32; 4],
}

/// Matches `engine/assets/shaders/system/post_bloom.wesl::BloomParams` (`64` bytes).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct BloomParamsGpu {
    pub size_gain: [f32; 4],
    pub bloom: [f32; 4],
    pub flare: [f32; 4],
    pub flare_tint: [f32; 4],
}

/// Matches `engine/assets/shaders/system/post_local_exposure.wesl::LocalExposureParams` (`48` bytes).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct LocalExposureParamsGpu {
    pub size: [f32; 4],
    pub local_ev: [f32; 4],
    pub exposure: [f32; 4],
}

/// Matches `engine/assets/shaders/system/post_color.wesl::ColorParams` (`160` bytes).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct ColorParamsGpu {
    pub size: [f32; 4],
    pub exposure: [f32; 4],
    pub lens: [f32; 4],
    pub wb: [f32; 4],
    pub saturation: [f32; 4],
    pub contrast: [f32; 4],
    pub gamma: [f32; 4],
    pub gain: [f32; 4],
    pub offset: [f32; 4],
    pub local_ev: [f32; 4],
}

/// Matches `engine/assets/shaders/system/post_color.wesl::FinalParams` (`48` bytes).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct FinalParamsGpu {
    pub size: [f32; 4],
    pub finish: [f32; 4],
    pub timing: [f32; 4],
}

// ---------------------------------------------------------------------------
// Per-pass RgPassParams declarations (exact 1:1 with compiled Naga reflection)
// ---------------------------------------------------------------------------

#[derive(RgPassParams)]
pub struct PostAoParams {
    #[rg(uniform_pod = AoParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(read_ps, name = "depth_tex")]
    pub depth_tex: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostDenoiseParams {
    #[rg(uniform_pod = AoParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(read_ps, name = "depth_tex")]
    pub depth_tex: RgHandle<TextureTag>,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostExteriorParams {
    #[rg(uniform_pod = AtmosphereParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(read_ps, name = "depth_tex")]
    pub depth_tex: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostScatterParams {
    #[rg(uniform_pod = crate::render::features::shadow::SunCascadesGpu, optional)]
    pub sun_cascades: gfx::Buffer,
    #[rg(uniform_pod = AtmosphereParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(read_ps, name = "depth_tex")]
    pub depth_tex: RgHandle<TextureTag>,
    #[rg(read_ps, name = "sun_depth")]
    pub sun_depth: RgHandle<TextureTag>,
}

/// A fragment-stage grid read, or the same zero-sized grid header as Forward when untiled.
/// The storage_read derive registers a compute-stage access, which is incorrect for this pass.
pub(super) struct FogTiles;

pub(super) enum FogTilesBound {
    Grid(RgRead<BufferTag>),
    Empty(gfx::Buffer),
}

impl RgPassParams for FogTiles {
    type Bound = FogTilesBound;

    fn declare<'g, 'a, Env>(self, pass: &mut PassBuilder<'g, 'a, Env>) -> Result<Self::Bound> {
        Ok(
            match pass.blackboard().get::<PrimaryTiles>().and_then(|t| t.0) {
                Some(grid) => {
                    FogTilesBound::Grid(pass.read_buffer(grid, ResourceStateFlags::SHADER_READ_PS))
                }
                None => FogTilesBound::Empty(
                    pass.blackboard()
                        .require::<FrameGlobals>()?
                        .empty_tiles
                        .clone(),
                ),
            },
        )
    }

    fn write_bindings<Env>(
        bound: &Self::Bound,
        ctx: &PassContext<'_, Env>,
        binder: &mut dyn RgParamBinder,
    ) -> Result<()> {
        match bound {
            FogTilesBound::Grid(grid) => {
                binder.bind_buffer_slice("light_tiles", ctx.buffer_read(*grid)?)
            }
            FogTilesBound::Empty(buf) => binder.bind_external_buffer("light_tiles", buf),
        }
        Ok(())
    }

    fn collect_schema(out: &mut Vec<ParamSlotSchema>) {
        out.push(ParamSlotSchema {
            group: 0,
            name: "light_tiles",
            kind: ParamSlotKind::StorageRead,
            optional: false,
            uniform_layout: None,
        });
    }
}

#[derive(RgPassParams)]
pub(super) struct PostLocalScatterParams {
    #[rg(nested)]
    pub atmosphere: PostScatterParams,
    #[rg(uniform_pod = crate::render::features::ViewGpu)]
    pub fog_view: gfx::Buffer,
    #[rg(nested)]
    pub tiles: FogTiles,
}

#[derive(RgPassParams)]
pub(super) struct PostFogLocalParams {
    #[rg(nested)]
    pub fog: PostFogParams,
    #[rg(read_ps)]
    pub local_scatter: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostFogParams {
    #[rg(uniform_pod = AtmosphereParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
    #[rg(read_ps, name = "depth_tex")]
    pub depth_tex: RgHandle<TextureTag>,
    #[rg(read_ps, name = "aux")]
    pub aux: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostDustParams {
    #[rg(uniform_pod = crate::render::features::shadow::SunCascadesGpu, optional)]
    pub sun_cascades: gfx::Buffer,
    #[rg(uniform_pod = AtmosphereParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(read_ps, name = "depth_tex")]
    pub depth_tex: RgHandle<TextureTag>,
    #[rg(read_vs, name = "sun_depth")]
    pub sun_depth: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostTaaParams {
    #[rg(uniform_pod = TaaParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(sampler, name = "post_sampler")]
    pub post_sampler: gfx::Sampler,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
    #[rg(read_ps, name = "depth_tex")]
    pub depth_tex: RgHandle<TextureTag>,
    #[rg(read_ps, name = "velocity")]
    pub velocity: RgHandle<TextureTag>,
    #[rg(read_ps_or_external, name = "history")]
    pub history: RgTextureOrExternal,
}

#[derive(RgPassParams)]
pub struct PostHistogramParams {
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostAdaptParams {
    #[rg(uniform_pod = ExposureParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
    #[rg(read_ps_or_external, name = "aux")]
    pub aux: RgTextureOrExternal,
}

#[derive(RgPassParams)]
pub struct PostLensParams {
    #[rg(uniform_pod = DofParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
    #[rg(read_ps, name = "depth_tex")]
    pub depth_tex: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostBokehParams {
    #[rg(uniform_pod = DofParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(sampler, name = "post_sampler")]
    pub post_sampler: gfx::Sampler,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostDofParams {
    #[rg(uniform_pod = DofParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(sampler, name = "post_sampler")]
    pub post_sampler: gfx::Sampler,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
    #[rg(read_ps, name = "depth_tex")]
    pub depth_tex: RgHandle<TextureTag>,
    #[rg(read_ps, name = "aux")]
    pub aux: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostMotionParams {
    #[rg(uniform_pod = MotionBlurParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(sampler, name = "post_sampler")]
    pub post_sampler: gfx::Sampler,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
    #[rg(read_ps, name = "depth_tex")]
    pub depth_tex: RgHandle<TextureTag>,
    #[rg(read_ps, name = "velocity")]
    pub velocity: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostBrightParams {
    #[rg(uniform_pod = BloomParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(sampler, name = "post_sampler")]
    pub post_sampler: gfx::Sampler,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
    #[rg(read_ps_or_external, name = "auto_tex")]
    pub auto_tex: RgTextureOrExternal,
}

#[derive(RgPassParams)]
pub struct PostDownParams {
    #[rg(sampler, name = "post_sampler")]
    pub post_sampler: gfx::Sampler,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostUpParams {
    #[rg(uniform_pod = BloomParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(sampler, name = "post_sampler")]
    pub post_sampler: gfx::Sampler,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
    #[rg(read_ps, name = "aux")]
    pub aux: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostMomentsParams {
    #[rg(uniform_pod = LocalExposureParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
    #[rg(read_ps_or_external, name = "auto_tex")]
    pub auto_tex: RgTextureOrExternal,
}

#[derive(RgPassParams)]
pub struct PostGuidedParams {
    #[rg(uniform_pod = LocalExposureParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(sampler, name = "post_sampler")]
    pub post_sampler: gfx::Sampler,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
}

#[derive(RgPassParams)]
pub struct PostColorParams {
    #[rg(uniform_pod = ColorParamsGpu, name = "color_params")]
    pub color_params: gfx::Buffer,
    #[rg(sampler, name = "post_sampler")]
    pub post_sampler: gfx::Sampler,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
    #[rg(read_ps_or_external, name = "auto_tex")]
    pub auto_tex: RgTextureOrExternal,
    #[rg(read_ps_or_external, name = "glow")]
    pub glow: RgTextureOrExternal,
    #[rg(read_ps_or_external, name = "aux")]
    pub aux: RgTextureOrExternal,
}

#[derive(RgPassParams)]
pub struct PostFinalParams {
    #[rg(uniform_pod = FinalParamsGpu, name = "final_params")]
    pub final_params: gfx::Buffer,
    #[rg(sampler, name = "post_sampler")]
    pub post_sampler: gfx::Sampler,
    #[rg(read_ps, name = "src")]
    pub src: RgHandle<TextureTag>,
}

// ---------------------------------------------------------------------------
// Strict pipeline key helpers for specialized / custom-state post roles
// ---------------------------------------------------------------------------

pub fn post_exterior_key(
    shader_index: &ShaderIndex,
    scene_color_format: gfx::Format,
) -> Result<PipelineKey> {
    shader_index.system_key(
        "post_exterior",
        SystemPipelineState {
            color: Some(scene_color_format),
            depth: Some(DEPTH),
            cull: gfx::CullMode::None,
            blend: gfx::Blend::Alpha,
            depth_write: false,
            depth_compare: gfx::DepthCompare::LessEqual,
            stencil: StencilMode::None,
        },
        &[],
    )
}

pub fn post_dust_key(shader_index: &ShaderIndex, color: gfx::Format) -> Result<PipelineKey> {
    shader_index.system_key(
        "post_dust",
        SystemPipelineState {
            color: Some(color),
            depth: None,
            cull: gfx::CullMode::None,
            blend: gfx::Blend::Additive,
            depth_write: false,
            depth_compare: gfx::DepthCompare::Always,
            stencil: StencilMode::None,
        },
        &[],
    )
}

pub fn post_taa_key(shader_index: &ShaderIndex, reactive: bool) -> Result<PipelineKey> {
    // Older libraries lack the keyword. A stripped package may also declare
    // it but contain only the default variant. Keep normal TAA in both cases.
    if reactive
        && shader_index.has_role_keyword("post_taa", "TAA_REACTIVE")
        && let Ok(key) = shader_index.fullscreen_key(
            "post_taa",
            SCENE_COLOR,
            &[("TAA_REACTIVE", VariantValue::Bool(true))],
        )
    {
        return Ok(key);
    }
    shader_index.fullscreen_key("post_taa", SCENE_COLOR, &[])
}

pub fn post_bright_key(shader_index: &ShaderIndex, enable_flare: bool) -> Result<PipelineKey> {
    if shader_index.has_role_keyword("post_bright", "ENABLE_FLARE") {
        shader_index.fullscreen_key(
            "post_bright",
            SCENE_COLOR,
            &[("ENABLE_FLARE", VariantValue::Bool(enable_flare))],
        )
    } else {
        shader_index.fullscreen_key("post_bright", SCENE_COLOR, &[])
    }
}

pub fn post_color_key(shader_index: &ShaderIndex, filmic: bool) -> Result<PipelineKey> {
    if shader_index.has_role_keyword("post_color", "FILMIC") {
        shader_index.fullscreen_key(
            "post_color",
            SCENE_COLOR,
            &[("FILMIC", VariantValue::Bool(filmic))],
        )
    } else {
        shader_index.fullscreen_key("post_color", SCENE_COLOR, &[])
    }
}

pub fn post_final_key(shader_index: &ShaderIndex, output_format: gfx::Format) -> Result<PipelineKey> {
    let is_srgb = matches!(output_format, gfx::Format::Rgba8 | gfx::Format::Bgra8);
    if shader_index.has_role_keyword("post_final", "OUTPUT_SRGB") {
        shader_index.fullscreen_key(
            "post_final",
            output_format,
            &[("OUTPUT_SRGB", VariantValue::Bool(is_srgb))],
        )
    } else {
        shader_index.fullscreen_key("post_final", output_format, &[])
    }
}

/// Strongly typed GPU uniform matching `post_ssr.wesl::SsrParams` (96 bytes).
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct SsrParamsGpu {
    pub inv_vp: [[f32; 4]; 4],
    pub size: [f32; 4],
    pub ssr: [f32; 4],
}

/// Multi-group 2A RenderGraph params for `post_ssr_trace`:
/// `@group(0)` shared camera `View`, `@group(1)` pass-private SSR inputs.
#[derive(RgPassParams)]
pub struct PostSsrTraceParams {
    #[rg(group = 0, uniform_pod = super::super::ViewGpu, name = "view")]
    pub view: gfx::Buffer,
    #[rg(group = 1, uniform_pod = SsrParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(group = 1, read_ps, name = "gb_a")]
    pub gb_a: RgHandle<TextureTag>,
    #[rg(group = 1, read_ps, name = "gb_c")]
    pub gb_c: RgHandle<TextureTag>,
    #[rg(group = 1, read_ps, name = "depth_tex")]
    pub depth_tex: RgHandle<TextureTag>,
    #[rg(group = 1, read_ps, name = "velocity")]
    pub velocity: RgHandle<TextureTag>,
    #[rg(group = 1, read_ps, name = "history")]
    pub history: RgHandle<TextureTag>,
    #[rg(group = 1, sampler, name = "post_sampler")]
    pub post_sampler: gfx::Sampler,
}

/// Multi-group 2A RenderGraph params for `post_ssr_denoise`:
/// `@group(0)` shared camera `View`, `@group(1)` pass-private bilateral upsample inputs.
#[derive(RgPassParams)]
pub struct PostSsrDenoiseParams {
    #[rg(group = 0, uniform_pod = super::super::ViewGpu, name = "view")]
    pub view: gfx::Buffer,
    #[rg(group = 1, uniform_pod = SsrParamsGpu, name = "params")]
    pub params: gfx::Buffer,
    #[rg(group = 1, read_ps, name = "gb_a")]
    pub gb_a: RgHandle<TextureTag>,
    #[rg(group = 1, read_ps, name = "depth_tex")]
    pub depth_tex: RgHandle<TextureTag>,
    #[rg(group = 1, read_ps, name = "ssr_raw")]
    pub ssr_raw: RgHandle<TextureTag>,
}

/// Standalone velocity debug visualization pass (`DebugViewMode::Velocity`).
#[derive(RgPassParams)]
pub struct PostDebugVelocityParams {
    #[rg(read_ps_or_external, name = "velocity")]
    pub velocity: crate::render::graph::RgTextureOrExternal,
}

/// Complete list of built-in modular post-processing pass contracts.
pub const POST_CONTRACTS: &[SystemShaderContract] = &[
    super::sky_atmosphere::TRANSMITTANCE,
    super::sky_atmosphere::MULTISCATTER,
    super::sky_atmosphere::SKY_VIEW,
    super::sky_atmosphere::BACKGROUND,
    super::sky_atmosphere::AERIAL,
    SystemShaderContract {
        role: "post_ao",
        collect_bindings: PostAoParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_denoise",
        collect_bindings: PostDenoiseParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_ssr_trace",
        collect_bindings: PostSsrTraceParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_ssr_denoise",
        collect_bindings: PostSsrDenoiseParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_debug_velocity",
        collect_bindings: PostDebugVelocityParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_exterior",
        collect_bindings: PostExteriorParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_scatter",
        collect_bindings: PostScatterParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_fog",
        collect_bindings: PostFogParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_local_scatter",
        collect_bindings: PostLocalScatterParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_fog_local",
        collect_bindings: PostFogLocalParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_dust",
        collect_bindings: PostDustParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_taa",
        collect_bindings: PostTaaParams::collect_schema,
        keywords: &["TAA_REACTIVE"],
    },
    SystemShaderContract {
        role: "post_histogram",
        collect_bindings: PostHistogramParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_adapt",
        collect_bindings: PostAdaptParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_lens",
        collect_bindings: PostLensParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_bokeh",
        collect_bindings: PostBokehParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_dof",
        collect_bindings: PostDofParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_motion",
        collect_bindings: PostMotionParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_bright",
        collect_bindings: PostBrightParams::collect_schema,
        keywords: &["ENABLE_FLARE"],
    },
    SystemShaderContract {
        role: "post_down",
        collect_bindings: PostDownParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_up",
        collect_bindings: PostUpParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_moments",
        collect_bindings: PostMomentsParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_guided",
        collect_bindings: PostGuidedParams::collect_schema,
        keywords: &[],
    },
    SystemShaderContract {
        role: "post_color",
        collect_bindings: PostColorParams::collect_schema,
        keywords: &["FILMIC"],
    },
    SystemShaderContract {
        role: "post_final",
        collect_bindings: PostFinalParams::collect_schema,
        keywords: &["OUTPUT_SRGB"],
    },
];
