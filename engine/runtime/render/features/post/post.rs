//! Screen-space post-processing features built directly on RenderGraph v2 transient
//! resources and managed `HistoryRegistry` slots — zero manual `Step::slot()` aliasing
//! and zero manual `spare_taa`/`spare_adapt` ping-pong banks.
use crate::fileloader::uid::AssetUid;
use crate::foundation::math::{Mat4, Vec3};
use crate::foundation::{CameraPose, Error, Result};
use crate::render::draw_resources::DrawResources;
use crate::render::features::{
    PackedLights, PbrShaders, PipelineExecEnv, PipelineKey, RenderFeature, SCENE_COLOR,
    SceneTextures, ViewBuildContext,
};
use crate::render::graph::{
    AttachmentAccess, HistoryFallback, RenderGraph, ResourceStateFlags, RgHandle, RgHistorySlot,
    RgRead, RgTextureDesc, TextureTag,
};
use crate::render::pbr::{PbrDrawItem, PbrPass, matrix_bytes};
use crate::render::{ExposureMode, PostProcessSettings as Settings};
use crate::rhi::{gfx, gpu};
use std::collections::{HashMap, HashSet};

type Size = [u32; 2];
type Name = &'static str;
const DEPTH_NAME: Name = "depth_tex";
const VELOCITY: Name = "velocity";
// Two samples per world cell in the 16³ neighbourhood in dust_vertex.
pub const DUST_INSTANCES: u32 = 2 * 16 * 16 * 16;

#[derive(Clone, Debug)]
pub struct Step {
    pub role: Name,
    pub dst: Name,
    pub size: Size,
    pub inputs: Vec<(Name, Name)>,
}

#[derive(Default, Clone, Debug)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub geometry: Option<Name>,
    pub dust: bool,
    pub exterior: bool,
}

fn half(size: Size) -> Size {
    size.map(|x| x.div_ceil(2))
}

impl Plan {
    pub fn new(s: &Settings, size: Size) -> Self {
        let mut plan = Self::default();
        if !s.enabled() {
            return plan;
        }
        let velocity = s.taa || s.motion_blur || s.ssr;
        if velocity || s.ao || s.dof || s.fog {
            plan.geometry = Some(if velocity { "velocity" } else { "pre_depth" });
        }
        let mut add = |role, dst, size, inputs: &[(Name, Name)]| {
            plan.steps.push(Step {
                role,
                dst,
                size,
                inputs: inputs.to_vec(),
            });
        };
        let depth = (DEPTH_NAME, DEPTH_NAME);
        let speed = (VELOCITY, VELOCITY);
        if s.ao {
            add(
                "post_ao",
                "visibility",
                if s.ao_full_res { size } else { half(size) },
                &[depth],
            );
            add(
                "post_denoise",
                "screen_ao",
                size,
                &[("src", "visibility"), depth],
            );
        }
        let mut src = "scene";
        if s.fog {
            add(
                "post_scatter",
                "scatter",
                half(size),
                &[depth, ("sun_depth", "shadow")],
            );
            plan.exterior = s.exterior_density > 0.;
            plan.dust = s.dust_intensity > 0. && s.fog_sun > 0.;
            let mut inputs = vec![("src", src), ("aux", "scatter"), depth];
            if plan.dust {
                inputs.push(("sun_depth", "shadow"));
            }
            add("post_fog", "fog", size, &inputs);
            src = "fog";
        }
        if s.taa || s.ssr {
            add(
                "post_taa",
                "taa",
                size,
                &[("src", src), speed, depth, ("history", "old_taa")],
            );
            src = "taa";
        }
        if s.exposure_mode == ExposureMode::Auto {
            add("post_histogram", "bins", [64, 1], &[("src", src)]);
            add(
                "post_adapt",
                "adapt",
                [1, 1],
                &[("src", "bins"), ("aux", "old_adapt")],
            );
        }
        if s.dof {
            add("post_lens", "lens", half(size), &[("src", src), depth]);
            add("post_bokeh", "bokeh", half(size), &[("src", "lens")]);
            add(
                "post_dof",
                "focused",
                size,
                &[("src", src), ("aux", "bokeh"), depth],
            );
            src = "focused";
        }
        if s.motion_blur {
            add("post_motion", "motion", size, &[("src", src), speed, depth]);
            src = "motion";
        }
        let gain = ("auto_tex", "adapt");
        if s.bloom || s.flare {
            let h = half(size);
            let q = half(h);
            add("post_bright", "bright", h, &[("src", src), gain]);
            add("post_down", "quarter", q, &[("src", "bright")]);
            add("post_down", "eighth", half(q), &[("src", "quarter")]);
            add("post_up", "up", q, &[("src", "eighth"), ("aux", "quarter")]);
            add("post_up", "glow", h, &[("src", "up"), ("aux", "bright")]);
        }
        if s.local_exposure {
            let quarter = half(half(size));
            add("post_moments", "moments", quarter, &[("src", src), gain]);
            add(
                "post_guided",
                "guided",
                half(quarter),
                &[("src", "moments")],
            );
        }
        add(
            "post_color",
            "display",
            size,
            &[("src", src), gain, ("glow", "glow"), ("aux", "guided")],
        );
        add("post_final", "output", size, &[("src", "display")]);
        plan
    }

    pub fn warm(
        &self,
        shaders: PbrShaders<'_>,
        format: gfx::Format,
        keys: &mut HashSet<PipelineKey>,
    ) -> Result<()> {
        if let Some(role) = self.geometry {
            for both in [false, true] {
                keys.insert(post_key(shaders, role, SCENE_COLOR, both)?);
            }
        }
        if self.exterior {
            keys.insert(post_key(shaders, "post_exterior", SCENE_COLOR, false)?);
        }
        if self.dust {
            keys.insert(post_key(shaders, "post_dust", SCENE_COLOR, false)?);
        }
        for step in &self.steps {
            keys.insert(post_key(
                shaders,
                step.role,
                if step.dst == "output" {
                    format
                } else {
                    SCENE_COLOR
                },
                false,
            )?);
        }
        Ok(())
    }
}

pub fn post_key(
    shaders: PbrShaders<'_>,
    role: Name,
    format: gfx::Format,
    both: bool,
) -> Result<PipelineKey> {
    let variant = shaders
        .library
        .variants
        .iter()
        .position(|v| v.role == role && v.shader.starts_with("engine/"))
        .ok_or_else(|| Error(format!("missing built-in pass {role}")))?;
    Ok(PipelineKey {
        variant,
        reuse_depth: false,
        color: (role != "pre_depth").then_some(format),
        cull_override: both.then_some(gfx::CullMode::None),
        blend: match role {
            "post_dust" => gfx::Blend::Additive,
            "post_exterior" => gfx::Blend::Alpha,
            _ => gfx::Blend::Replace,
        },
    })
}

/// Lightweight per-view temporal metadata; actual history textures are managed by
/// `RenderGraphCache::history` via `taa_slot` and `adapt_slot`.
#[derive(Clone)]
pub struct ViewPostState {
    pub taa_slot: RgHistorySlot,
    pub adapt_slot: RgHistorySlot,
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
    pub masks: Vec<gfx::Buffer>,
}

impl GeometrySetup {
    pub fn pipeline(&self, shaders: PbrShaders<'_>, both: bool) -> Result<PipelineKey> {
        post_key(shaders, self.role, SCENE_COLOR, both)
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

/// Prepares per-view post-processing uniforms, jittered projection, and RenderGraph history imports.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_view_post<'g, 'e>(
    device: &dyn gpu::Device,
    shaders: PbrShaders<'_>,
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    pass: &PbrPass,
    size: Size,
    output_format: gfx::Format,
    lights: &PackedLights,
    animation_seconds: f32,
    taa_slot: RgHistorySlot,
    adapt_slot: RgHistorySlot,
    prev_state: Option<&ViewPostState>,
    prepass_depth: Option<RgHandle<TextureTag>>,
    resources: &mut DrawResources,
) -> Result<ViewPostPlan> {
    let s = &pass.post_process;
    let plan = Plan::new(s, size);
    let continuous_prev =
        prev_state.filter(|last| last.size == size && continuous(last.camera, pass.camera));
    let number = continuous_prev.map_or(0, |h| h.number.wrapping_add(1));
    let j = if s.taa { jitter(number, size) } else { [0.; 2] };
    let base = pass
        .camera
        .projection(size[0] as f32 / size[1].max(1) as f32)
        .view_projection();
    let vp = Mat4::from_translation(Vec3::new(j[0] * 2., -j[1] * 2., 0.)) * base;

    let mut next = ViewPostState {
        taa_slot,
        adapt_slot,
        camera: pass.camera,
        size,
        vp,
        jitter: j,
        number,
        models: HashMap::new(),
    };

    // Import cross-frame history textures through RenderGraph's managed HistoryRegistry.
    let (old_taa, valid_taa) = if continuous_prev.is_some() && (s.taa || s.ssr) {
        let imp = graph.import_history(
            device,
            "OldTaaHistory",
            taa_slot,
            RgTextureDesc::d2(size[0], size[1], SCENE_COLOR),
            HistoryFallback::Black,
        )?;
        if imp.is_valid {
            (Some(imp.handle), true)
        } else {
            (None, false)
        }
    } else {
        (None, false)
    };
    let (old_adapt, valid_adapt) =
        if continuous_prev.is_some() && s.exposure_mode == ExposureMode::Auto {
            let imp = graph.import_history(
                device,
                "OldAdaptHistory",
                adapt_slot,
                RgTextureDesc::d2(1, 1, SCENE_COLOR),
                HistoryFallback::White,
            )?;
            if imp.is_valid {
                (Some(imp.handle), true)
            } else {
                (None, false)
            }
        } else {
            (None, false)
        };

    let (post_bytes, geom_bytes) = build_uniforms(
        pass,
        &next,
        continuous_prev,
        valid_taa,
        valid_adapt,
        output_format,
        lights,
        animation_seconds,
    );
    let post_uniform = resources.uniform(device, &post_bytes)?;

    let geometry = if let Some(role) = plan.geometry {
        if role == VELOCITY {
            next.models = pass
                .objects
                .iter()
                .map(|o| (o.object_key, (o.mesh.uid, o.model)))
                .collect();
        }
        let uniform = resources.uniform(device, &geom_bytes)?;
        let mut masks = Vec::with_capacity(4);
        for flags in 0..4 {
            let mut bytes = Vec::with_capacity(16);
            vec4(
                &mut bytes,
                [(flags & 1) as f32, (flags >> 1) as f32, 0., 0.],
            );
            masks.push(resources.uniform(device, &bytes)?);
        }
        Some(GeometrySetup {
            role,
            uniform,
            masks,
        })
    } else {
        None
    };

    let exterior = if plan.exterior && pass.environment.probe.is_some() {
        let depth_handle = prepass_depth
            .ok_or_else(|| Error("post_exterior requires prepass depth texture".into()))?;
        Some(ExteriorSetup {
            pipeline_key: post_key(shaders, "post_exterior", SCENE_COLOR, false)?,
            post_uniform: post_uniform.clone(),
            depth_handle,
        })
    } else {
        None
    };

    let ssr_history = if s.ssr { old_taa } else { None };
    Ok(ViewPostPlan {
        plan,
        next,
        post_uniform,
        geometry,
        exterior,
        old_taa,
        old_adapt,
        ssr_history,
        has_shadow_sun: lights.shadow_enabled,
    })
}

pub fn append_previous(
    bytes: &mut Vec<u8>,
    previous: Option<&ViewPostState>,
    pass: &PbrPass,
    size: Size,
    obj: &PbrDrawItem,
) {
    let model = previous
        .filter(|h| h.size == size && continuous(h.camera, pass.camera))
        .and_then(|h| h.models.get(&obj.object_key))
        .filter(|m| m.0 == obj.mesh.uid)
        .map(|m| m.1);
    bytes.extend_from_slice(&matrix_bytes(model.unwrap_or(obj.model)));
    vec4(bytes, [model.is_some() as u8 as f32, 0., 0., 0.]);
}

enum StepInput {
    Graph(Name, RgRead<TextureTag>),
    FallbackBlack(Name),
    FallbackWhite(Name),
}

fn schedule_post_step<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    shaders: PbrShaders<'_>,
    step: &Step,
    handles: &mut HashMap<Name, RgHandle<TextureTag>>,
    dst_handle: RgHandle<TextureTag>,
    dst_format: gfx::Format,
    post_uniform: gfx::Buffer,
    dust_key: Option<PipelineKey>,
) -> Result<()> {
    let pipe_key = post_key(shaders, step.role, dst_format, false)?;
    let mut pass = graph.add_raster_pass(step.role);
    let mut resolved_inputs = Vec::with_capacity(step.inputs.len());
    for &(binding_name, logical_input) in &step.inputs {
        if let Some(&handle) = handles.get(logical_input) {
            let tok = pass.read_texture(handle, ResourceStateFlags::SHADER_READ_PS);
            resolved_inputs.push(StepInput::Graph(binding_name, tok));
        } else {
            match logical_input {
                "old_taa" | "glow" | "guided" => {
                    resolved_inputs.push(StepInput::FallbackBlack(binding_name));
                }
                "old_adapt" | "adapt" => {
                    resolved_inputs.push(StepInput::FallbackWhite(binding_name));
                }
                other => {
                    return Err(Error(format!(
                        "missing input '{other}' for post step '{}'",
                        step.role
                    )));
                }
            }
        }
    }
    pass.use_color_target(0, dst_handle, AttachmentAccess::WriteOverwrite);
    pass.execute(move |ctx| {
        let mut owned_views: Vec<(Name, Option<gfx::TextureView>, bool)> =
            Vec::with_capacity(resolved_inputs.len());
        for inp in resolved_inputs {
            match inp {
                StepInput::Graph(name, tok) => {
                    owned_views.push((name, Some(ctx.texture_srv(tok)?.clone()), false));
                }
                StepInput::FallbackBlack(name) => {
                    owned_views.push((name, None, false));
                }
                StepInput::FallbackWhite(name) => {
                    owned_views.push((name, None, true));
                }
            }
        }
        let device = ctx.device();
        let (rp, env) = ctx.split_raster_and_env()?;
        let tex_refs: Vec<(Name, &gfx::TextureView)> = owned_views
            .iter()
            .map(|(name, view_opt, use_white)| {
                let view = match view_opt {
                    Some(v) => v,
                    None if *use_white => &env.white_view,
                    None => &env.black_view,
                };
                (*name, view)
            })
            .collect();
        let pipe = &env.pipelines[&pipe_key];
        let bindings = env.resources.bindings(
            device,
            pipe,
            &[("post", &post_uniform)],
            &tex_refs,
            &[("post_sampler", &env.clamp_sampler)],
        )?;
        rp.set_pipeline(&pipe.raw);
        rp.set_bind_group(0, &bindings);
        rp.draw(0..3, 0..1);
        if let Some(dk) = dust_key {
            let dust_pipe = &env.pipelines[&dk];
            let dust_bindings = env.resources.bindings(
                device,
                dust_pipe,
                &[("post", &post_uniform)],
                &tex_refs,
                &[],
            )?;
            rp.set_pipeline(&dust_pipe.raw);
            rp.set_bind_group(0, &dust_bindings);
            rp.draw(0..6, 0..DUST_INSTANCES);
        }
        Ok(())
    });
    handles.insert(step.dst, dst_handle);
    Ok(())
}

/// Pre-Forward ambient occlusion (`post_ao` -> `post_denoise`), writing `SceneTextures::screen_ao`.
pub struct PostPreAoFeature;

impl RenderFeature for PostPreAoFeature {
    fn name(&self) -> &'static str {
        "PostPreAoFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post_view) = view.post_prepared.as_ref() else {
            return Ok(());
        };
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let Some(screen_ao) = scene.screen_ao else {
            return Ok(());
        };
        let prepass_depth = scene.prepass_depth.unwrap_or(scene.depth);
        let post_uniform = post_view.post_uniform.clone();
        let shaders = view.shaders;
        let ao_steps: Vec<Step> = post_view
            .plan
            .steps
            .iter()
            .filter(|s| matches!(s.role, "post_ao" | "post_denoise"))
            .cloned()
            .collect();
        if ao_steps.is_empty() {
            return Ok(());
        }

        graph.with_scope("PostAO", |g| -> Result<()> {
            let mut handles = HashMap::from([(DEPTH_NAME, prepass_depth)]);
            for step in &ao_steps {
                let dst = if step.dst == "screen_ao" {
                    screen_ao
                } else {
                    g.create_texture(
                        format!("Post_{}", step.dst),
                        RgTextureDesc::d2(step.size[0], step.size[1], SCENE_COLOR),
                    )
                };
                schedule_post_step(
                    g,
                    shaders,
                    step,
                    &mut handles,
                    dst,
                    SCENE_COLOR,
                    post_uniform.clone(),
                    None,
                )?;
            }
            Ok(())
        })
    }
}

/// Full post-processing stack (Fog, Dust, TAA, AutoExposure, DOF, MotionBlur, Bloom,
/// LocalExposure, ColorGrading, Final output) executed after `TransparentFeature`.
pub struct PostProcessFeature;

impl RenderFeature for PostProcessFeature {
    fn name(&self) -> &'static str {
        "PostProcessFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(post_view) = view.post_prepared.as_ref() else {
            return Ok(());
        };
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let post_uniform = post_view.post_uniform.clone();
        let shaders = view.shaders;
        let taa_slot = post_view.next.taa_slot;
        let adapt_slot = post_view.next.adapt_slot;
        let plan_dust = post_view.plan.dust && post_view.has_shadow_sun;
        let steps: Vec<Step> = post_view
            .plan
            .steps
            .iter()
            .filter(|s| !matches!(s.role, "post_ao" | "post_denoise"))
            .cloned()
            .collect();
        if steps.is_empty() {
            return Ok(());
        }

        let mut handles: HashMap<Name, RgHandle<TextureTag>> = HashMap::from([
            ("scene", scene.scene_color),
            ("shadow", scene.shadow_atlas),
        ]);
        if let Some(d) = scene.prepass_depth {
            handles.insert(DEPTH_NAME, d);
        }
        if let Some(v) = scene.velocity {
            handles.insert(VELOCITY, v);
        }
        if let Some(h) = post_view.old_taa {
            handles.insert("old_taa", h);
        }
        if let Some(h) = post_view.old_adapt {
            handles.insert("old_adapt", h);
        }

        graph.with_scope("PostProcess", |g| -> Result<()> {
            for step in &steps {
                let (dst, fmt) = if step.dst == "output" {
                    (scene.output, scene.output_format)
                } else {
                    (
                        g.create_texture(
                            format!("Post_{}", step.dst),
                            RgTextureDesc::d2(step.size[0], step.size[1], SCENE_COLOR),
                        ),
                        SCENE_COLOR,
                    )
                };
                if step.dst == "taa" {
                    g.extract_history(dst, taa_slot, ResourceStateFlags::SHADER_READ_PS)?;
                } else if step.dst == "adapt" {
                    g.extract_history(dst, adapt_slot, ResourceStateFlags::SHADER_READ_PS)?;
                }
                let dust_key = if step.role == "post_fog" && plan_dust {
                    Some(post_key(shaders, "post_dust", fmt, false)?)
                } else {
                    None
                };
                schedule_post_step(
                    g,
                    shaders,
                    step,
                    &mut handles,
                    dst,
                    fmt,
                    post_uniform.clone(),
                    dust_key,
                )?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::graph::{HistoryReuseMode, RenderGraphCache};

    #[test]
    fn post_dependencies_and_odd_viewports() {
        let size = [17, 9];
        let mut s = Settings::default();
        let baseline = Plan::new(&s, size);
        assert!(baseline.geometry.is_none() && baseline.steps.is_empty());
        s.bloom = true;
        let bloom = Plan::new(&s, size);
        assert!(bloom.geometry.is_none());
        assert_eq!(bloom.steps[0].size, [9, 5]);
        assert_eq!(bloom.steps[2].size, [3, 2]);
        assert!(
            !bloom
                .steps
                .iter()
                .any(|v| v.role == "post_histogram" || v.role == "post_ao")
        );
        s.bloom = false;
        s.ao = true;
        assert_eq!(Plan::new(&s, size).geometry, Some("pre_depth"));
        s.motion_blur = true;
        let blur = Plan::new(&s, size);
        assert_eq!(blur.geometry, Some("velocity"));
        assert!(!blur.steps.iter().any(|v| v.role == "post_taa"));
        s.taa = true;
        s.flare = true;
        s.dof = true;
        s.fog = true;
        s.exposure_mode = ExposureMode::Auto;
        s.local_exposure = true;
        let plan = Plan::new(&s, [1, 1]);
        let mut available = HashSet::from([
            "scene",
            "shadow",
            "old_taa",
            "old_adapt",
            VELOCITY,
            DEPTH_NAME,
        ]);
        for op in plan.steps {
            for (_, src) in op.inputs {
                assert!(available.contains(src), "{}", src);
            }
            assert!(op.size.iter().all(|v| *v > 0));
            assert!(available.insert(op.dst));
        }
        assert!(
            available.contains("output")
                && available.contains("glow")
                && available.contains("adapt")
                && available.contains("bokeh")
                && available.contains("fog")
                && available.contains("guided")
        );
    }

    #[test]
    fn render_graph_pool_aliases_post_targets_safely_across_feature_combinations() {
        use crate::rhi::gpu::Device as _;
        // Exercises RenderGraph v2's automatic transient pooling + HistoryRegistry extraction
        // across combinations of post-processing toggles without manual Step::slot().
        let dev = crate::render::graph::tests::FakeDevice::default_wgpu_like();
        let size = [256, 128];
        let mut cache = RenderGraphCache::default();
        let taa_slot = cache.allocate_history_slot(HistoryReuseMode::ExactMatch);
        let adapt_slot = cache.allocate_history_slot(HistoryReuseMode::ExactMatch);

        for mask in [0_u16, 1, 7, 15, 63, 127, 255] {
            let s = Settings {
                ao: mask & 1 != 0,
                ao_full_res: mask & 2 != 0,
                fog: mask & 4 != 0,
                taa: mask & 8 != 0,
                ssr: mask & 16 != 0,
                dof: mask & 32 != 0,
                bloom: mask & 64 != 0,
                motion_blur: mask & 128 != 0,
                local_exposure: true,
                exposure_mode: ExposureMode::Auto,
                ..Settings::default()
            };
            let plan = Plan::new(&s, size);
            let mut graph = cache.begin_frame::<()>();
            let scene_tex = graph.create_texture("Scene", RgTextureDesc::d2(size[0], size[1], SCENE_COLOR));
            let depth_tex = graph.create_texture(
                "Depth",
                RgTextureDesc::d2(size[0], size[1], gfx::Format::Depth32Float),
            );
            let vel_tex = graph.create_texture("Vel", RgTextureDesc::d2(size[0], size[1], SCENE_COLOR));
            let shadow_tex = graph.create_texture(
                "Shadow",
                RgTextureDesc::d2(256, 256, gfx::Format::Depth32Float),
            );
            let out_raw = dev
                .texture(gpu::TextureDesc {
                    size: [size[0], size[1], 1],
                    dimension: gfx::Dimension::D2,
                    format: gfx::Format::Rgba8,
                    usage: gpu::TextureUsage::RENDER_ATTACHMENT,
                    mip_levels: 1,
                    samples: 1,
                })
                .unwrap();
            let out_view = dev.view(&out_raw).unwrap();
            let out_tex = graph.import_texture(
                "Output",
                Some(out_raw),
                out_view,
                RgTextureDesc::d2(size[0], size[1], gfx::Format::Rgba8),
                ResourceStateFlags::UNDEFINED,
                ResourceStateFlags::PRESENT,
            );

            // Producer passes
            {
                let mut p = graph.add_raster_pass("Seed");
                p.use_color_target(0, scene_tex, AttachmentAccess::WriteClear([0.; 4]));
                p.use_color_target(1, vel_tex, AttachmentAccess::WriteClear([0.; 4]));
                p.use_depth_stencil(depth_tex, AttachmentAccess::WriteClear(1.0));
                p.execute(|_| Ok(()));
            }
            {
                let mut p = graph.add_raster_pass("SeedShadow");
                p.use_depth_stencil(shadow_tex, AttachmentAccess::WriteClear(1.0));
                p.execute(|_| Ok(()));
            }

            let old_taa = graph
                .import_history(
                    &dev,
                    "OldTaa",
                    taa_slot,
                    RgTextureDesc::d2(size[0], size[1], SCENE_COLOR),
                    HistoryFallback::Black,
                )
                .unwrap()
                .handle;
            let old_adapt = graph
                .import_history(
                    &dev,
                    "OldAdapt",
                    adapt_slot,
                    RgTextureDesc::d2(1, 1, SCENE_COLOR),
                    HistoryFallback::White,
                )
                .unwrap()
                .handle;

            let mut map = HashMap::from([
                ("scene", scene_tex),
                ("shadow", shadow_tex),
                (DEPTH_NAME, depth_tex),
                (VELOCITY, vel_tex),
                ("old_taa", old_taa),
                ("old_adapt", old_adapt),
            ]);
            for step in &plan.steps {
                let dst = if step.dst == "output" {
                    out_tex
                } else {
                    graph.create_texture(
                        step.dst,
                        RgTextureDesc::d2(step.size[0], step.size[1], SCENE_COLOR),
                    )
                };
                if step.dst == "taa" {
                    graph
                        .extract_history(dst, taa_slot, ResourceStateFlags::SHADER_READ_PS)
                        .unwrap();
                } else if step.dst == "adapt" {
                    graph
                        .extract_history(dst, adapt_slot, ResourceStateFlags::SHADER_READ_PS)
                        .unwrap();
                }
                let mut p = graph.add_raster_pass(step.role);
                for &(_, input) in &step.inputs {
                    if let Some(&h) = map.get(input) {
                        let _ = p.read_texture(h, ResourceStateFlags::SHADER_READ_PS);
                    }
                }
                p.use_color_target(0, dst, AttachmentAccess::WriteOverwrite);
                p.execute(|_| Ok(()));
                map.insert(step.dst, dst);
            }

            let mut enc = dev.encoder();
            let outputs = graph.compile_and_execute(&dev, &mut enc, &mut ()).unwrap();
            cache.commit_frame_submission(4);
            if mask == 255 {
                // With every post pass active, automatic RenderGraph pooling must significantly
                // reduce physical memory relative to logical transient sum.
                assert!(
                    outputs.physical_memory_bytes() < outputs.logical_memory_bytes(),
                    "expected pool aliasing savings: physical={} logical={}",
                    outputs.physical_memory_bytes(),
                    outputs.logical_memory_bytes()
                );
            }
        }
    }

    #[test]
    fn dust_uses_fog_target_and_skips_disabled_shadow_reads() {
        let mut s = Settings {
            dust_intensity: 0.8,
            ..Settings::default()
        };
        s.exterior_density = 0.03;
        let disabled = Plan::new(&s, [1080, 540]);
        assert!(!disabled.dust && !disabled.exterior);
        s.fog = true;
        let with = Plan::new(&s, [1080, 540]);
        assert!(with.dust && with.exterior);
        let fog = with
            .steps
            .iter()
            .find(|step| step.role == "post_fog")
            .unwrap();
        assert!(fog.inputs.contains(&("sun_depth", "shadow")));
        assert!(fog.inputs.contains(&(DEPTH_NAME, DEPTH_NAME)));
        s.dust_intensity = 0.;
        let without = Plan::new(&s, [1080, 540]);
        assert!(!without.dust);
        assert_eq!(with.steps.len(), without.steps.len());
        assert!(
            !without
                .steps
                .iter()
                .find(|step| step.role == "post_fog")
                .unwrap()
                .inputs
                .contains(&("sun_depth", "shadow"))
        );
    }

    #[test]
    fn camera_cut_and_subpixel_sampling() {
        let a = CameraPose::default();
        assert!(continuous(a, a));
        let mut b = a;
        b.eye[0] += 10.;
        assert!(!continuous(a, b));
        for i in 0..16 {
            let j = jitter(i, [1280, 720]);
            assert!(j[0].abs() <= 0.5 / 1280. && j[1].abs() <= 0.5 / 720.);
            assert_eq!(j, jitter(i + 16, [1280, 720]));
        }
    }
}
