//! Modular screen-space post-processing pipeline driven by `PostChainState` on the RenderGraph
//! `Blackboard`, per-effect `#[derive(GpuUniform)]` payloads, and `#[derive(RgPassParams)]`
//! bindings.
mod effects;
mod params;
mod setup;

use crate::fileloader::cooked::{LightKind, ReflectionProbe};
use crate::fileloader::uid::AssetUid;
use crate::foundation::math::{Mat4, Vec3};
use crate::foundation::{CameraPose, Result};
use crate::render::features::{
    FrameGlobals, PipelineExecEnv, PipelineKey, RenderFeature, SCENE_COLOR, SceneTextures,
    ShaderIndex, ViewBuildContext, common, sky_atmosphere,
};
use crate::render::graph::{
    AttachmentAccess, HistoryFallback, HistoryReuseMode, RenderGraph, ResourceStateFlags, RgHandle,
    RgHistorySlot, RgTextureDesc, RgTextureOrExternal, TextureTag,
};
use crate::render::pbr::{PbrDrawItem, PbrPass};
use crate::render::{ExposureMode, PostProcessSettings as Settings, TargetKind};
use crate::rhi::gfx;
pub use effects::*;
pub use params::*;
pub(crate) use setup::prepare_view;
use std::collections::{HashMap, HashSet};

pub type Size = [u32; 2];
const VELOCITY: &str = "velocity";
pub const TAA_HISTORY_KEY: &str = "post_taa";
pub const ADAPT_HISTORY_KEY: &str = "post_adapt";
// Two samples per world cell in the 16³ neighbourhood in dust_vertex.
pub const DUST_INSTANCES: u32 = 2 * 16 * 16 * 16;

pub(super) fn half(size: Size) -> Size {
    size.map(|x| x.div_ceil(2))
}

// Old shader libraries and views outside the interior fog volume retain the sun-only path.
fn local_fog_enabled(pass: &PbrPass, index: &ShaderIndex) -> bool {
    let s = &pass.post_process;
    s.fog
        && s.fog_local > 0.
        && s.fog_density > 0.
        && (s.exterior_density <= 0.
            || pass.orthographic_height.is_some()
            || pass.environment.probe.is_none_or(|probe| {
                let eye = Vec3::from_array(pass.camera.eye);
                eye.cmpge(Vec3::from_array(probe.min)).all()
                    && eye.cmple(Vec3::from_array(probe.max)).all()
            }))
        && index.has_builtin("post_local_scatter")
        && index.has_builtin("post_fog_local")
}

// Test the finite camera volume, not a sphere about the central eye in orthographic views.
// Pre-acquire surface sizes may change. Defer the side planes until the actual size is known.
fn fog_bounds(pass: &PbrPass, size: Option<Size>) -> impl Fn(Vec3, f32) -> bool {
    let eye = Vec3::from_array(pass.camera.eye);
    let forward = (Vec3::from_array(pass.camera.look_at) - eye).normalize_or_zero();
    let distance = pass.post_process.fog_distance;
    let depth = distance.min(pass.camera.far);
    let ortho = pass.orthographic_height.is_some();
    let sides = size.map(|[w, h]| {
        let m = pass
            .camera
            .viewport_projection(w as f32 / h as f32, pass.orthographic_height)
            .view_projection()
            .transpose();
        // Expand the unjittered side planes by half a pixel for temporal reconstruction.
        let x = m.w_axis * (1. + 1. / w as f32);
        let y = m.w_axis * (1. + 1. / h as f32);
        [x + m.x_axis, x - m.x_axis, y + m.y_axis, y - m.y_axis].map(|p| p / p.truncate().length())
    });
    move |position: Vec3, range: f32| {
        let delta = position - eye;
        let z = delta.dot(forward);
        range > 0.
            && z > -range
            && z < depth + range
            && (ortho || delta.length_squared() < (range + distance).powi(2))
            && sides.as_ref().is_none_or(|planes| {
                planes
                    .iter()
                    .all(|p| p.dot(position.extend(1.)) >= -range - 0.0001)
            })
    }
}

fn may_scatter(pass: &PbrPass) -> bool {
    let size = (pass.target.kind == TargetKind::Texture)
        .then_some([pass.target.width, pass.target.height]);
    let reaches = fog_bounds(pass, size);
    super::budgeted_lights(&pass.lights).any(|light| {
        let d = light.data;
        d.cast_shadow
            && matches!(d.kind, LightKind::Point | LightKind::Spot)
            && d.intensity > 0.
            && Vec3::from_array(d.color).max_element() > 0.
            && reaches(light.model.transform_point3(Vec3::ZERO), d.range)
    })
}

// Mask indices must match both the primary View UBO and LightTiles. Use the final radiance
// and the actual atlas layout after flicker, light budgeting and shadow preparation.
fn local_fog_mask(view: &ViewBuildContext<'_>) -> u32 {
    if !local_fog_enabled(view.pass, view.shader_index) {
        return 0;
    }
    let reaches = fog_bounds(view.pass, Some(view.size));
    let mut mask = 0;
    for (i, light) in view.lights.punctual.iter().enumerate() {
        if light.color_intensity[3] > 0.
            && light.area[0] > 0.
            && Vec3::from_slice(&light.color_intensity).max_element() > 0.
            && reaches(Vec3::from_slice(&light.pos_kind), light.dir_range[3])
        {
            mask |= 1u32 << i;
        }
    }
    mask
}

/// Active screen-space post-processing plan used both for PSO prewarming before surface acquire
/// and for per-feature pass scheduling. Inactive effects allocate zero textures and zero UBOs.
#[derive(Default, Clone, Debug)]
pub struct Plan {
    pub geometry: Option<&'static str>,
    pub enabled: bool,
    pub ao: bool,
    pub ao_full_res: bool,
    pub ssr: bool,
    pub ssr_full_res: bool,
    pub fog: bool,
    pub dust: bool,
    pub exterior: bool,
    pub temporal: bool,
    pub taa_reactive: bool,
    pub exposure: bool,
    pub dof: bool,
    pub motion_blur: bool,
    pub bloom: bool,
    pub flare: bool,
    pub local_exposure: bool,
    pub filmic: bool,
}

fn taa_reactivity(s: &Settings) -> f32 {
    if s.taa && s.history_weight > 0.0 {
        s.taa_reactivity
    } else {
        0.0
    }
}

impl Plan {
    pub fn new(s: &Settings, _size: Size) -> Self {
        if !s.enabled() {
            return Self::default();
        }
        let ao = s.ao;
        let ssr = s.ssr;
        let fog = s.fog;
        let dust = fog && s.dust_intensity > 0.0 && s.fog_sun > 0.0;
        let exterior = fog && s.exterior_density > 0.0;
        let temporal = s.taa || s.ssr;
        let exposure = s.exposure_mode == ExposureMode::Auto;
        let dof = s.dof;
        let motion_blur = s.motion_blur;
        let bloom = s.bloom || s.flare;
        let flare = s.flare;
        let local_exposure = s.local_exposure;

        let geometry = if temporal || motion_blur {
            Some(VELOCITY)
        } else if ao || fog || dof {
            Some("pre_depth")
        } else {
            None
        };

        Self {
            geometry,
            enabled: true,
            ao,
            ao_full_res: s.ao_full_res,
            ssr,
            ssr_full_res: s.ssr_full_res,
            fog,
            dust,
            exterior,
            temporal,
            taa_reactive: taa_reactivity(s) > 0.0,
            exposure,
            dof,
            motion_blur,
            bloom,
            flare,
            local_exposure,
            filmic: s.filmic,
        }
    }

    pub fn warm(
        &self,
        pass: &PbrPass,
        shader_index: &ShaderIndex,
        output_format: gfx::Format,
        scene_color_format: gfx::Format,
        keys: &mut HashSet<PipelineKey>,
    ) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        if pass.post_process.sky_atmosphere {
            sky_atmosphere::warm(shader_index, scene_color_format, &pass.post_process, keys)?;
        }
        if self.ao {
            keys.insert(shader_index.fullscreen_key("post_ao", SCENE_COLOR, &[])?);
            keys.insert(shader_index.fullscreen_key("post_denoise", SCENE_COLOR, &[])?);
        }
        if self.ssr && shader_index.has_role("post_ssr_trace") && shader_index.has_role("post_ssr_denoise") {
            keys.insert(shader_index.fullscreen_key("post_ssr_trace", SCENE_COLOR, &[])?);
            keys.insert(shader_index.fullscreen_key("post_ssr_denoise", SCENE_COLOR, &[])?);
        }
        if self.exterior {
            keys.insert(post_exterior_key(shader_index, scene_color_format)?);
        }
        if self.fog {
            keys.insert(shader_index.fullscreen_key("post_scatter", SCENE_COLOR, &[])?);
            keys.insert(shader_index.fullscreen_key("post_fog", SCENE_COLOR, &[])?);
            if local_fog_enabled(pass, shader_index) && may_scatter(pass) {
                keys.insert(shader_index.fullscreen_key("post_local_scatter", SCENE_COLOR, &[])?);
                keys.insert(shader_index.fullscreen_key("post_fog_local", SCENE_COLOR, &[])?);
            }
        }
        if self.dust {
            keys.insert(post_dust_key(shader_index, SCENE_COLOR)?);
        }
        if self.temporal {
            keys.insert(post_taa_key(shader_index, self.taa_reactive)?);
        }
        if self.exposure {
            keys.insert(shader_index.fullscreen_key("post_histogram", SCENE_COLOR, &[])?);
            keys.insert(shader_index.fullscreen_key("post_adapt", SCENE_COLOR, &[])?);
        }
        if self.dof {
            keys.insert(shader_index.fullscreen_key("post_lens", SCENE_COLOR, &[])?);
            keys.insert(shader_index.fullscreen_key("post_bokeh", SCENE_COLOR, &[])?);
            keys.insert(shader_index.fullscreen_key("post_dof", SCENE_COLOR, &[])?);
        }
        if self.motion_blur {
            keys.insert(shader_index.fullscreen_key("post_motion", SCENE_COLOR, &[])?);
        }
        if self.bloom {
            keys.insert(post_bright_key(shader_index, self.flare)?);
            keys.insert(shader_index.fullscreen_key("post_down", SCENE_COLOR, &[])?);
            keys.insert(shader_index.fullscreen_key("post_up", SCENE_COLOR, &[])?);
        }
        if self.local_exposure {
            keys.insert(shader_index.fullscreen_key("post_moments", SCENE_COLOR, &[])?);
            keys.insert(shader_index.fullscreen_key("post_guided", SCENE_COLOR, &[])?);
        }
        keys.insert(post_color_key(shader_index, self.filmic)?);
        keys.insert(post_final_key(shader_index, output_format)?);
        Ok(())
    }
}

/// Lightweight per-view temporal metadata; actual history textures are managed by
/// `RenderGraphCache::history` via `taa_slot` and `adapt_slot`.
#[derive(Clone)]
pub struct ViewPostState {
    pub taa_slot: RgHistorySlot,
    pub adapt_slot: RgHistorySlot,
    // The shared color slot can change between TAA, SSR and their combination.
    settings: Settings,
    pub(crate) sky_key: Option<sky_atmosphere::LutKey>,
    // Slots outlive individual effects. Only sample a slot written on the preceding view.
    wrote_taa: bool,
    wrote_adapt: bool,
    pub camera: CameraPose,
    pub size: Size,
    pub vp: Mat4,
    pub jitter: [f32; 2],
    pub number: u32,
    // The same identity can reference several candidate meshes before GPU
    // selection. Keep all of them, never just the last tier in CPU list order.
    pub(crate) model_source: Option<std::sync::Arc<[PbrDrawItem]>>,
    model_layout: std::sync::Arc<()>,
    pub(crate) models: std::sync::Arc<HashMap<ModelKey, usize>>,
}

impl ViewPostState {
    /// Rotate finite sample patterns along with TAA rather than elapsed wall
    /// time. A still view without temporal accumulation must remain stable.
    pub fn sample_phase(&self) -> f32 {
        if self.jitter == [0.; 2] {
            0.
        } else {
            ((self.number % 64) as f32 * 0.618_034).fract()
        }
    }
}

/// RenderGraph Blackboard state carrying the active color chain and optional auxiliary
/// screen-space targets between independent post-processing `RenderFeature`s.
#[derive(Clone)]
pub struct PostChainState {
    pub color: RgHandle<TextureTag>,
    pub depth: Option<RgHandle<TextureTag>>,
    pub velocity: Option<RgHandle<TextureTag>>,
    pub shadow_atlas: RgHandle<TextureTag>,
    pub screen_ao: Option<RgHandle<TextureTag>>,
    pub gb_a: Option<RgHandle<TextureTag>>,
    pub old_taa: Option<RgHandle<TextureTag>>,
    pub old_adapt: Option<RgHandle<TextureTag>>,
    pub auto_exposure: Option<RgHandle<TextureTag>>,
    pub bloom_glow: Option<RgHandle<TextureTag>>,
    pub local_guided: Option<RgHandle<TextureTag>>,
    pub output: RgHandle<TextureTag>,
    pub output_format: gfx::Format,
}

/// Publishes the initial `PostChainState` onto the active view's RenderGraph `Blackboard`.
pub(crate) fn seed_chain_state(
    graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
    scene: &SceneTextures,
    post: &ViewPostPlan,
) {
    graph.blackboard_mut().insert(PostChainState {
        color: scene.scene_color,
        depth: scene.prepass_depth,
        velocity: scene.velocity,
        shadow_atlas: scene.shadow_atlas,
        screen_ao: scene.screen_ao,
        gb_a: scene.gb_a,
        old_taa: post.old_taa,
        old_adapt: post.old_adapt,
        auto_exposure: None,
        bloom_glow: None,
        local_guided: None,
        output: scene.output,
        output_format: scene.output_format,
    });
}

pub struct GeometrySetup {
    pub role: &'static str,
    pub uniform: gfx::Buffer,
}

pub struct ExteriorSetup {
    pub pipeline_key: PipelineKey,
    pub params_buf: gfx::Buffer,
    pub depth_handle: RgHandle<TextureTag>,
}

/// Per-view CPU parameter snapshot used by individual active post features to build their
/// small `#[derive(GpuUniform)]` payloads on demand.
#[derive(Clone)]
pub struct PostFrameParams {
    pub size: Size,
    pub vp: Mat4,
    pub inv_vp: Mat4,
    pub prev_vp: Mat4,
    pub eye: [f32; 3],
    pub near: f32,
    pub far: f32,
    pub jitter: [f32; 4],
    pub dt: f32,
    pub frame_number: u32,
    pub valid_taa: bool,
    pub valid_adapt: bool,
    pub base_gain: f32,
    pub use_auto_exposure: f32,
    pub sun_vp: Mat4,
    pub sun_dir: Vec3,
    pub sun_color: Vec3,
    pub shadow_enabled: bool,
    pub probe: Option<ReflectionProbe>,
    pub animation_seconds: f32,
}

impl PostFrameParams {
    pub fn ao_uniform(&self, s: &Settings) -> AoParamsGpu {
        AoParamsGpu {
            inv_vp: self.inv_vp.to_cols_array_2d(),
            eye: [self.eye[0], self.eye[1], self.eye[2], 0.0],
            size: [self.size[0] as f32, self.size[1] as f32, self.near, self.far],
            ao: [
                s.ao_strength,
                s.ao_radius,
                f32::from(u8::from(s.ao_full_res)),
                0.0,
            ],
            temporal: [
                (self.frame_number % 65536) as f32,
                f32::from(u8::from(s.taa)),
                0.0,
                0.0,
            ],
        }
    }

    pub fn atmosphere_uniform(&self, s: &Settings, local_mask: u32) -> AtmosphereParamsGpu {
        let [r, g, b] = s.fog_color;
        let [x, y, z] = s.exterior_color;
        let [low, high] = self.probe.map_or([[0.0; 3]; 2], |p| [p.min, p.max]);
        AtmosphereParamsGpu {
            inv_vp: self.inv_vp.to_cols_array_2d(),
            vp: self.vp.to_cols_array_2d(),
            sun_vp: self.sun_vp.to_cols_array_2d(),
            eye: [
                self.eye[0],
                self.eye[1],
                self.eye[2],
                if local_mask != 0 { s.fog_local } else { 0. },
            ],
            size: [self.size[0] as f32, self.size[1] as f32, self.near, self.far],
            sun_dir: [
                self.sun_dir.x,
                self.sun_dir.y,
                self.sun_dir.z,
                f32::from(u8::from(self.shadow_enabled)),
            ],
            sun_power: [self.sun_color.x, self.sun_color.y, self.sun_color.z, s.fog_sun],
            medium: [r, g, b, s.fog_density],
            air: [
                s.fog_distance,
                s.fog_anisotropy,
                s.dust_intensity,
                self.animation_seconds,
            ],
            exterior: [x, y, z, s.exterior_density],
            room_min: [low[0], low[1], low[2], f32::from(u8::from(self.probe.is_some()))],
            room_max: [high[0], high[1], high[2], 0.0],
            temporal: [
                (self.frame_number % 65536) as f32,
                f32::from(u8::from(s.taa)),
                // Two exact integers avoid bitcasting subnormals or NaNs through a float UBO.
                (local_mask & 0xffff) as f32,
                (local_mask >> 16) as f32,
            ],
        }
    }

    pub fn taa_uniform(&self, s: &Settings) -> TaaParamsGpu {
        TaaParamsGpu {
            inv_vp: self.inv_vp.to_cols_array_2d(),
            prev_vp: self.prev_vp.to_cols_array_2d(),
            eye: [self.eye[0], self.eye[1], self.eye[2], taa_reactivity(s)],
            size: [self.size[0] as f32, self.size[1] as f32, self.near, self.far],
            time: [
                self.dt.min(0.25),
                (self.frame_number % 65536) as f32,
                f32::from(u8::from(self.valid_taa)),
                if s.taa { s.history_weight } else { 0.0 },
            ],
            jitter: self.jitter,
        }
    }

    pub fn exposure_uniform(&self, s: &Settings) -> ExposureParamsGpu {
        ExposureParamsGpu {
            exposure: [
                if s.exposure_mode != ExposureMode::Camera {
                    s.exposure_ev
                } else {
                    0.0
                },
                s.low_percent,
                s.high_percent,
                self.use_auto_exposure,
            ],
            adapt: [s.min_ev, s.max_ev, s.speed_up, s.speed_down],
            timing: [self.dt.min(0.25), f32::from(u8::from(self.valid_adapt)), 0.0, 0.0],
        }
    }

    pub fn dof_uniform(&self, s: &Settings) -> DofParamsGpu {
        DofParamsGpu {
            inv_vp: self.inv_vp.to_cols_array_2d(),
            size: [self.size[0] as f32, self.size[1] as f32, self.near, self.far],
            dof: [s.focal_length, s.focus_distance, s.aperture, s.max_blur],
        }
    }

    pub fn motion_blur_uniform(&self, s: &Settings) -> MotionBlurParamsGpu {
        MotionBlurParamsGpu {
            inv_vp: self.inv_vp.to_cols_array_2d(),
            prev_vp: self.prev_vp.to_cols_array_2d(),
            eye: [self.eye[0], self.eye[1], self.eye[2], 0.0],
            size: [self.size[0] as f32, self.size[1] as f32, self.near, self.far],
            jitter: self.jitter,
            motion: [s.shutter, s.max_trail, self.dt.min(0.25), 0.0],
        }
    }

    pub fn bloom_uniform(&self, s: &Settings) -> BloomParamsGpu {
        BloomParamsGpu {
            size_gain: [
                self.size[0] as f32,
                self.size[1] as f32,
                self.base_gain,
                self.use_auto_exposure,
            ],
            bloom: [
                if s.bloom { s.bloom_intensity } else { 0.0 },
                s.bloom_threshold,
                s.bloom_knee,
                s.bloom_radius,
            ],
            flare: [
                s.flare_threshold,
                if s.flare { s.flare_intensity } else { 0.0 },
                s.flare_size,
                0.0,
            ],
            flare_tint: [s.flare_tint[0], s.flare_tint[1], s.flare_tint[2], 1.0],
        }
    }

    pub fn local_exposure_uniform(&self, s: &Settings) -> LocalExposureParamsGpu {
        LocalExposureParamsGpu {
            size: [self.size[0] as f32, self.size[1] as f32, 0.0, 0.0],
            local_ev: [
                s.highlight_contrast,
                s.shadow_contrast,
                s.local_detail,
                if s.local_exposure { s.local_radius } else { 0.0 },
            ],
            exposure: [self.base_gain, self.use_auto_exposure, 0.0, 0.0],
        }
    }

    pub fn color_uniform(&self, s: &Settings) -> ColorParamsGpu {
        ColorParamsGpu {
            size: [self.size[0] as f32, self.size[1] as f32, 0.0, 0.0],
            exposure: [self.base_gain, self.use_auto_exposure, 0.0, 0.0],
            lens: [
                if s.vignette { s.vignette_strength } else { 0.0 },
                if s.chromatic { s.chromatic_strength } else { 0.0 },
                s.chromatic_start,
                0.0,
            ],
            wb: if s.white_balance {
                [s.temperature, s.tint, 0.0, 0.0]
            } else {
                [6500.0, 0.0, 0.0, 0.0]
            },
            saturation: if s.grading { s.saturation } else { [1.0; 4] },
            contrast: if s.grading { s.contrast } else { [1.0; 4] },
            gamma: if s.grading { s.gamma } else { [1.0; 4] },
            gain: if s.grading { s.gain } else { [1.0; 4] },
            offset: if s.grading { s.offset } else { [0.0; 4] },
            local_ev: [
                s.highlight_contrast,
                s.shadow_contrast,
                s.local_detail,
                if s.local_exposure { s.local_radius } else { 0.0 },
            ],
        }
    }

    pub fn final_uniform(&self, s: &Settings) -> FinalParamsGpu {
        FinalParamsGpu {
            size: [self.size[0] as f32, self.size[1] as f32, 0.0, 0.0],
            finish: [
                if s.grain { s.grain_strength } else { 0.0 },
                s.grain_size,
                if s.sharpen { s.sharpen_strength } else { 0.0 },
                s.sharpen_limit,
            ],
            timing: [(self.frame_number % 65536) as f32, 0.0, 0.0, 0.0],
        }
    }
}

pub struct ViewPostPlan {
    pub plan: Plan,
    pub(crate) sky: Option<sky_atmosphere::SkyPlan>,
    pub next: ViewPostState,
    pub frame: PostFrameParams,
    pub atmosphere_buf: Option<gfx::Buffer>,
    pub local_fog_mask: u32,
    pub geometry: Option<GeometrySetup>,
    pub exterior: Option<ExteriorSetup>,
    pub old_taa: Option<RgHandle<TextureTag>>,
    pub old_adapt: Option<RgHandle<TextureTag>>,
    pub ssr_history: Option<RgHandle<TextureTag>>,
    pub has_shadow_sun: bool,
}

impl ViewPostPlan {
    pub fn view_proj(&self) -> Mat4 {
        self.next.vp
    }
}

pub fn continuous(a: CameraPose, b: CameraPose) -> bool {
    let direction =
        |c: CameraPose| (Vec3::from_array(c.look_at) - Vec3::from_array(c.eye)).normalize_or_zero();
    direction(a).dot(direction(b)) > 0.8
        && (Vec3::from_array(a.eye) - Vec3::from_array(b.eye)).length() < 1.5
        && (a.fov_y - b.fov_y).abs() < 0.12
        && a.near == b.near
        && a.far == b.far
}

pub fn jitter(n: u32, size: Size) -> [f32; 2] {
    let halton = |mut i: u32, b: u32| {
        let (mut f, mut v) = (1.0, 0.0);
        while i > 0 {
            f /= b as f32;
            v += f * (i % b) as f32;
            i /= b;
        }
        v - 0.5
    };
    [
        halton(n % 16 + 1, 2) / size[0] as f32,
        halton(n % 16 + 1, 3) / size[1] as f32,
    ]
}

type ModelKey = (u64, AssetUid, Option<(u64, u64, u8)>);
fn model_key(o: &PbrDrawItem) -> ModelKey {
    (
        o.object_key,
        o.mesh.uid,
        o.source
            .payload
            .as_ref()
            .map(|p| (o.source.model, p.revision, o.source.committed)),
    )
}

/// Returns an object's previous-frame model matrix only when camera and mesh history are continuous.
pub fn previous_model(
    previous: Option<&ViewPostState>,
    pass: &PbrPass,
    size: Size,
    obj: &PbrDrawItem,
) -> Option<Mat4> {
    previous
        .filter(|h| h.size == size && continuous(h.camera, pass.camera))
        .and_then(|h| {
            let index = *h.models.get(&model_key(obj))?;
            Some(h.model_source.as_ref()?.get(index)?.model)
        })
}

#[cfg(test)]
mod tests;
