//! Shared scheduling and shader bindings for screen-space features.
//! `effects` declares the ordered steps and `setup` imports per-view history.
mod effects;
mod setup;
use crate::fileloader::uid::AssetUid;
use crate::foundation::math::{Mat4, Vec3};
use crate::foundation::{CameraPose, Error, Result};
use crate::render::features::{
    FrameGlobals, PackedLights, PipelineExecEnv, PipelineKey, RenderFeature, SCENE_COLOR,
    SceneTextures, ShaderIndex, ViewBuildContext,
};
use crate::render::graph::{
    AttachmentAccess, HistoryFallback, HistoryReuseMode, RenderGraph, ResourceStateFlags, RgHandle,
    RgHistorySlot, RgRead, RgTextureDesc, TextureTag,
};
use crate::render::pbr::{PbrDrawItem, PbrPass, matrix_bytes};
use crate::render::{ExposureMode, PostProcessSettings as Settings};
use crate::rhi::gfx;
use effects::Target;
pub use effects::*;
pub(crate) use setup::prepare_view;
use std::collections::{HashMap, HashSet};

type Size = [u32; 2];
type Name = &'static str;
const DEPTH_NAME: Name = "depth_tex";
const VELOCITY: Name = "velocity";
pub const TAA_HISTORY_KEY: &str = "post_taa";
pub const ADAPT_HISTORY_KEY: &str = "post_adapt";
// Two samples per world cell in the 16³ neighbourhood in dust_vertex.
pub const DUST_INSTANCES: u32 = 2 * 16 * 16 * 16;

/// Strongly typed logical resource slots shared within the screen-space post-processing chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PostSlot {
    Scene,
    Shadow,
    Depth,
    Velocity,
    OldTaa,
    OldAdapt,
    Visibility,
    ScreenAo,
    Scatter,
    Fog,
    Taa,
    Bins,
    Adapt,
    Lens,
    Bokeh,
    Focused,
    Motion,
    Bright,
    Quarter,
    Eighth,
    Up,
    Glow,
    Moments,
    Guided,
    Display,
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostFallback {
    Black,
    White,
}

impl PostSlot {
    pub fn debug_name(self) -> &'static str {
        match self {
            Self::Scene => "scene",
            Self::Shadow => "shadow",
            Self::Depth => DEPTH_NAME,
            Self::Velocity => VELOCITY,
            Self::OldTaa => "old_taa",
            Self::OldAdapt => "old_adapt",
            Self::Visibility => "visibility",
            Self::ScreenAo => "screen_ao",
            Self::Scatter => "scatter",
            Self::Fog => "fog",
            Self::Taa => "taa",
            Self::Bins => "bins",
            Self::Adapt => "adapt",
            Self::Lens => "lens",
            Self::Bokeh => "bokeh",
            Self::Focused => "focused",
            Self::Motion => "motion",
            Self::Bright => "bright",
            Self::Quarter => "quarter",
            Self::Eighth => "eighth",
            Self::Up => "up",
            Self::Glow => "glow",
            Self::Moments => "moments",
            Self::Guided => "guided",
            Self::Display => "display",
            Self::Output => "output",
        }
    }

    pub fn fallback(self) -> Option<PostFallback> {
        match self {
            Self::OldTaa | Self::Glow | Self::Guided => Some(PostFallback::Black),
            Self::OldAdapt | Self::Adapt => Some(PostFallback::White),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Step {
    pub pass_name: Name,
    pub role: Name,
    pub dst: PostSlot,
    pub size: Size,
    pub inputs: Vec<(Name, PostSlot)>,
    target: Target,
    draw_dust: bool,
}

impl Step {
    fn format(&self, output: gfx::Format) -> gfx::Format {
        if self.target == Target::Output {
            output
        } else {
            SCENE_COLOR
        }
    }
}

#[derive(Default, Clone, Debug)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub geometry: Option<Name>,
    pub dust: bool,
    pub exterior: bool,
    ranges: effects::Ranges,
}

impl Plan {
    pub fn new(s: &Settings, size: Size) -> Self {
        effects::build(s, size)
    }

    pub fn warm(
        &self,
        shader_index: &ShaderIndex,
        format: gfx::Format,
        scene_color_format: gfx::Format,
        keys: &mut HashSet<PipelineKey>,
    ) -> Result<()> {
        if let Some(role) = self.geometry {
            let pass_tag = if role == VELOCITY {
                crate::render::scene_draw::PassTag::Velocity
            } else {
                crate::render::scene_draw::PassTag::PreDepth
            };
            let mut warmed_any = false;
            let empty_kw = std::collections::BTreeMap::new();
            for blend in [
                crate::fileloader::material_v2::MaterialBlendMode::Opaque,
                crate::fileloader::material_v2::MaterialBlendMode::Mask,
            ] {
                for cull in [
                    crate::fileloader::material_v2::MaterialCullMode::Back,
                    crate::fileloader::material_v2::MaterialCullMode::None,
                ] {
                    let rs = crate::fileloader::material_v2::MaterialRenderState {
                        blend,
                        cull,
                        ..Default::default()
                    };
                    if let Some(k) = shader_index.resolve_pass_v2(
                        crate::fileloader::uid::builtin_uids::lit_shader(),
                        pass_tag,
                        &empty_kw,
                        rs,
                        false,
                        false,
                        None,
                        None,
                        false,
                    )? {
                        keys.insert(k);
                        warmed_any = true;
                    }
                }
            }
            if !warmed_any {
                return Err(Error(format!("missing built-in pass {role}")));
            }
        }
        if self.exterior {
            keys.insert(post_key(
                shader_index,
                "post_exterior",
                scene_color_format,
                false,
            )?);
        }
        if self.dust {
            keys.insert(post_key(shader_index, "post_dust", SCENE_COLOR, false)?);
        }
        for step in &self.steps {
            keys.insert(post_key(
                shader_index,
                step.role,
                step.format(format),
                false,
            )?);
        }
        Ok(())
    }
}

pub fn post_key(
    shader_index: &ShaderIndex,
    role: Name,
    format: gfx::Format,
    both: bool,
) -> Result<PipelineKey> {
    shader_index.post_key(role, format, both)
}

/// Lightweight per-view temporal metadata; actual history textures are managed by
/// `RenderGraphCache::history` via `taa_slot` and `adapt_slot`.
#[derive(Clone)]
pub struct ViewPostState {
    pub taa_slot: RgHistorySlot,
    pub adapt_slot: RgHistorySlot,
    // Slots outlive individual effects. Only sample a slot written on the preceding view.
    wrote_taa: bool,
    wrote_adapt: bool,
    pub camera: CameraPose,
    pub size: Size,
    pub vp: Mat4,
    pub jitter: [f32; 2],
    pub number: u32,
    pub models: HashMap<u64, (AssetUid, Mat4)>,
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

pub struct GeometrySetup {
    pub role: Name,
    pub uniform: gfx::Buffer,
}

impl GeometrySetup {
    pub fn pipeline(&self, shader_index: &ShaderIndex, both: bool) -> Result<PipelineKey> {
        shader_index.post_key(self.role, SCENE_COLOR, both)
    }
}

pub struct ExteriorSetup {
    pub pipeline_key: PipelineKey,
    pub post_uniform: gfx::Buffer,
    pub depth_handle: RgHandle<TextureTag>,
}

pub struct ViewPostPlan {
    pub plan: Plan,
    pub next: ViewPostState,
    pub post_uniform: gfx::Buffer,
    pub geometry: Option<GeometrySetup>,
    pub exterior: Option<ExteriorSetup>,
    pub old_taa: Option<RgHandle<TextureTag>>,
    pub old_adapt: Option<RgHandle<TextureTag>>,
    pub ssr_history: Option<RgHandle<TextureTag>>,
    pub has_shadow_sun: bool,
    handles: Option<HashMap<PostSlot, RgHandle<TextureTag>>>,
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

fn vec4(buf: &mut Vec<u8>, v: [f32; 4]) {
    for x in v {
        buf.extend_from_slice(&x.to_le_bytes());
    }
}

#[allow(clippy::too_many_arguments)]
fn build_uniforms(
    pass: &PbrPass,
    state: &ViewPostState,
    old: Option<&ViewPostState>,
    valid_taa: bool,
    valid_adapt: bool,
    format: gfx::Format,
    lights: &PackedLights,
    seconds: f32,
) -> (Vec<u8>, Vec<u8>) {
    let s = &pass.post_process;
    let prev = old.unwrap_or(state);
    let j = [
        state.jitter[0],
        state.jitter[1],
        prev.jitter[0],
        prev.jitter[1],
    ];
    let mut geometry = Vec::with_capacity(144);
    geometry.extend_from_slice(&matrix_bytes(state.vp));
    geometry.extend_from_slice(&matrix_bytes(prev.vp));
    vec4(&mut geometry, j);
    let mut buf = Vec::with_capacity(720);
    buf.extend_from_slice(&matrix_bytes(state.vp.inverse()));
    buf.extend_from_slice(&matrix_bytes(prev.vp));
    let c = state.camera;
    let t = s.flare_tint;
    let srgb = matches!(format, gfx::Format::Rgba8 | gfx::Format::Bgra8);
    let gain = |enabled, v| if enabled { v } else { 0.0 };
    for row in [
        [c.eye[0], c.eye[1], c.eye[2], pass.exposure],
        [state.size[0] as f32, state.size[1] as f32, c.near, c.far],
        [
            pass.dt.min(0.25),
            (state.number % 65536) as f32,
            f32::from(u8::from(valid_taa)),
            gain(s.taa, s.history_weight),
        ],
        j,
        [s.ao_strength, s.ao_radius, s.ao_full_res as u8 as f32, 0.0],
        [
            gain(s.exposure_mode != ExposureMode::Camera, s.exposure_ev),
            s.low_percent,
            s.high_percent,
            (s.exposure_mode == ExposureMode::Auto) as u8 as f32,
        ],
        [s.min_ev, s.max_ev, s.speed_up, s.speed_down],
        [s.focal_length, s.focus_distance, s.aperture, s.max_blur],
        [s.shutter, s.max_trail, 0.0, 0.0],
        [
            gain(s.bloom, s.bloom_intensity),
            s.bloom_threshold,
            s.bloom_knee,
            s.bloom_radius,
        ],
        [
            s.flare_threshold,
            gain(s.flare, s.flare_intensity),
            s.flare_size,
            0.0,
        ],
        [t[0], t[1], t[2], 1.0],
        [
            gain(s.vignette, s.vignette_strength),
            gain(s.chromatic, s.chromatic_strength),
            s.chromatic_start,
            0.0,
        ],
        if s.white_balance {
            [s.temperature, s.tint, 0.0, 0.0]
        } else {
            [6500.0, 0.0, 0.0, 0.0]
        },
        if s.grading { s.saturation } else { [1.; 4] },
        if s.grading { s.contrast } else { [1.; 4] },
        if s.grading { s.gamma } else { [1.; 4] },
        if s.grading { s.gain } else { [1.; 4] },
        if s.grading { s.offset } else { [0.; 4] },
        [
            gain(s.grain, s.grain_strength),
            s.grain_size,
            gain(s.sharpen, s.sharpen_strength),
            s.sharpen_limit,
        ],
        [
            srgb as u8 as f32,
            f32::from(u8::from(valid_adapt)),
            s.filmic as u8 as f32,
            s.taa as u8 as f32,
        ],
    ] {
        vec4(&mut buf, row);
    }
    buf.extend_from_slice(&matrix_bytes(lights.shadow_vp));
    let [r, g, b] = s.fog_color;
    let [x, y, z] = s.exterior_color;
    let probe = pass.environment.probe;
    let [low, high] = probe.map_or([[0.; 3]; 2], |p| [p.min, p.max]);
    for row in [
        lights
            .sun_dir
            .extend(lights.shadow_enabled as u8 as f32)
            .to_array(),
        lights.sun_color.extend(s.fog_sun).to_array(),
        [r, g, b, s.fog_density],
        [s.fog_distance, s.fog_anisotropy, s.dust_intensity, seconds],
        [x, y, z, s.exterior_density],
        [low[0], low[1], low[2], probe.is_some() as u8 as f32],
        [high[0], high[1], high[2], 0.],
        [
            s.highlight_contrast,
            s.shadow_contrast,
            s.local_detail,
            gain(s.local_exposure, s.local_radius),
        ],
    ] {
        vec4(&mut buf, row);
    }
    buf.extend_from_slice(&matrix_bytes(state.vp));
    debug_assert_eq!(buf.len(), 720);
    (buf, geometry)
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
        .and_then(|h| h.models.get(&obj.object_key))
        .filter(|m| m.0 == obj.mesh.uid)
        .map(|m| m.1)
}

enum StepInput {
    Graph(Name, RgRead<TextureTag>),
    Fallback(Name, PostFallback),
}

impl StepInput {
    fn binding_name(&self) -> Name {
        match self {
            Self::Graph(name, _) | Self::Fallback(name, _) => *name,
        }
    }
}

fn schedule_post_step<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    shader_index: &ShaderIndex,
    step: &Step,
    handles: &mut HashMap<PostSlot, RgHandle<TextureTag>>,
    dst_handle: RgHandle<TextureTag>,
    dst_format: gfx::Format,
    post_uniform: gfx::Buffer,
    dust_key: Option<PipelineKey>,
) -> Result<()> {
    let pipe_key = post_key(shader_index, step.role, dst_format, false)?;
    let mut pass = graph.add_raster_pass(step.pass_name);
    let mut resolved_inputs = Vec::with_capacity(step.inputs.len());
    for &(binding_name, logical_input) in &step.inputs {
        if let Some(&handle) = handles.get(&logical_input) {
            let tok = pass.read_texture(handle, ResourceStateFlags::SHADER_READ_PS);
            resolved_inputs.push(StepInput::Graph(binding_name, tok));
        } else if let Some(fb) = logical_input.fallback() {
            resolved_inputs.push(StepInput::Fallback(binding_name, fb));
        } else {
            return Err(Error(format!(
                "missing input '{}' for post step '{}'",
                logical_input.debug_name(),
                step.role
            )));
        }
    }
    pass.use_color_target(0, dst_handle, AttachmentAccess::WriteOverwrite);
    pass.execute(move |ctx| {
        let bindings = ctx.build_named_bind_group(
            |env| {
                let pipe = &env.pipelines[&pipe_key];
                pipe.group0()
            },
            |res, env, binder| {
                binder.bind_external_buffer("post", &post_uniform);
                binder.bind_sampler("post_sampler", &env.globals.clamp_sampler);
                for inp in &resolved_inputs {
                    let view = match inp {
                        StepInput::Graph(_, tok) => res.texture_srv(*tok)?,
                        StepInput::Fallback(_, PostFallback::Black) => &env.globals.black_view,
                        StepInput::Fallback(_, PostFallback::White) => &env.globals.white_view,
                    };
                    binder.bind_texture(inp.binding_name(), view);
                }
                Ok(())
            },
        )?;
        let dust_bindings = if let Some(dk) = dust_key {
            Some((
                dk,
                ctx.build_named_bind_group(
                    |env| {
                        let pipe = &env.pipelines[&dk];
                        pipe.group0()
                    },
                    |res, env, binder| {
                        binder.bind_external_buffer("post", &post_uniform);
                        for inp in &resolved_inputs {
                            let view = match inp {
                                StepInput::Graph(_, tok) => res.texture_srv(*tok)?,
                                StepInput::Fallback(_, PostFallback::Black) => {
                                    &env.globals.black_view
                                }
                                StepInput::Fallback(_, PostFallback::White) => {
                                    &env.globals.white_view
                                }
                            };
                            binder.bind_texture(inp.binding_name(), view);
                        }
                        Ok(())
                    },
                )?,
            ))
        } else {
            None
        };
        let (rp, env) = ctx.split_raster_and_env()?;
        rp.set_pipeline(&env.pipelines[&pipe_key].raw);
        rp.set_bind_group(0, &bindings);
        rp.draw(0..3, 0..1);
        if let Some((dk, dust_bg)) = dust_bindings {
            rp.set_pipeline(&env.pipelines[&dk].raw);
            rp.set_bind_group(0, &dust_bg);
            rp.draw(0..6, 0..DUST_INSTANCES);
        }
        Ok(())
    });
    handles.insert(step.dst, dst_handle);
    Ok(())
}

/// Per-view virtual textures shared across the sibling feature scopes.
/// Seed from the scene blackboard only once, after all features have prepared their targets.
fn post_handles(
    scene: &SceneTextures,
    old_taa: Option<RgHandle<TextureTag>>,
    old_adapt: Option<RgHandle<TextureTag>>,
) -> HashMap<PostSlot, RgHandle<TextureTag>> {
    let mut handles = HashMap::with_capacity(24);
    handles.insert(PostSlot::Scene, scene.scene_color);
    handles.insert(PostSlot::Shadow, scene.shadow_atlas);
    for (slot, handle) in [
        (PostSlot::Depth, scene.prepass_depth),
        (PostSlot::Velocity, scene.velocity),
        (PostSlot::OldTaa, old_taa),
        (PostSlot::OldAdapt, old_adapt),
    ] {
        if let Some(h) = handle {
            handles.insert(slot, h);
        }
    }
    handles
}

fn schedule_feature<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    shader_index: &ShaderIndex,
    post: &mut ViewPostPlan,
    range: std::ops::Range<usize>,
) -> Result<()> {
    let scene = graph.blackboard().require::<SceneTextures>()?;
    let handles = post
        .handles
        .get_or_insert_with(|| post_handles(scene, post.old_taa, post.old_adapt));
    let (screen_ao, output, output_format) = (scene.screen_ao, scene.output, scene.output_format);
    for step in &post.plan.steps[range] {
        let dst = match step.target {
            Target::Output => output,
            Target::ScreenAo => {
                screen_ao.ok_or_else(|| Error("AO requires a prepared ScreenAO target".into()))?
            }
            _ => graph.create_texture(
                format!("Post_{}", step.dst.debug_name()),
                RgTextureDesc::d2(step.size[0], step.size[1], SCENE_COLOR),
            ),
        };
        let history = match step.target {
            Target::TaaHistory => Some(post.next.taa_slot),
            Target::ExposureHistory => Some(post.next.adapt_slot),
            _ => None,
        };
        if let Some(slot) = history {
            graph.extract_history(dst, slot, ResourceStateFlags::SHADER_READ_PS)?;
        }
        let fmt = step.format(output_format);
        let dust_key = if step.draw_dust && post.has_shadow_sun {
            Some(post_key(shader_index, "post_dust", fmt, false)?)
        } else {
            None
        };
        schedule_post_step(
            graph,
            shader_index,
            step,
            handles,
            dst,
            fmt,
            post.post_uniform.clone(),
            dust_key,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
