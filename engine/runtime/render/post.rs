//! Screen passes are described once for both PSO warmup and render-graph recording.
//! All inputs refer to logical resources. History comes from the last submission,
//! never from the last use of one of the rotating frame slots.
use super::*;
use crate::fileloader::uid::AssetUid;
use crate::foundation::CameraPose;
use crate::render::{ExposureMode, PostProcessSettings as Settings, graph::ResourceId};

type Size = [u32; 2];
type Name = &'static str;
const DEPTH_NAME: Name = "depth_tex";
const VELOCITY: Name = "velocity";

struct Step {
    role: Name,
    dst: Name,
    size: Size,
    inputs: Vec<(Name, Name)>,
}

#[derive(Default)]
pub(super) struct Plan {
    steps: Vec<Step>,
    geometry: Option<Name>,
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
        let velocity = s.taa || s.motion_blur;
        if velocity || s.ao || s.dof {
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
        if s.taa {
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
            add("post_dof", "focused", size, &[("src", src), depth]);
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
        add(
            "post_color",
            "display",
            size,
            &[("src", src), gain, ("glow", "glow")],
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
                keys.insert(key(shaders, role, SCENE_COLOR, both)?);
            }
        }
        for step in &self.steps {
            keys.insert(key(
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

fn key(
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
        color: (role != "pre_depth").then_some(format),
        cull_override: both.then_some(gfx::CullMode::None),
    })
}

#[derive(Clone)]
struct Image {
    _texture: gfx::Texture,
    view: gfx::TextureView,
    size: Size,
}

pub(super) struct State {
    camera: CameraPose,
    size: Size,
    vp: Mat4,
    jitter: [f32; 2],
    number: u32,
    models: HashMap<u64, (AssetUid, Mat4)>,
    images: HashMap<Name, Image>,
}

impl State {
    pub(super) fn bytes(&self) -> u64 {
        self.images
            .iter()
            .map(|(k, i)| {
                i.size[0] as u64 * i.size[1] as u64 * if *k == DEPTH_NAME { 4 } else { 8 }
            })
            .sum()
    }
    fn image(
        &mut self,
        device: &dyn gpu::Device,
        old: Option<&Self>,
        name: Name,
        size: Size,
    ) -> Result<gfx::TextureView> {
        // Ping-pong the two persistent images. Other images have no cross-frame readers.
        let bank = match name {
            "taa" => "spare_taa",
            "adapt" => "spare_adapt",
            _ => name,
        };
        if bank != name
            && let Some(last) = old.and_then(|s| s.images.get(name))
        {
            self.images.insert(bank, last.clone());
        }
        let img = if let Some(existing) = old
            .and_then(|s| s.images.get(bank))
            .filter(|t| t.size == size)
        {
            existing.clone()
        } else {
            let depth = name == DEPTH_NAME;
            let texture = device.texture(gpu::TextureDesc {
                size: [size[0], size[1], 1],
                dimension: gfx::Dimension::D2,
                format: if depth { SHADOW_DEPTH } else { SCENE_COLOR },
                usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::RENDER_ATTACHMENT,
                mip_levels: 1,
                samples: 1,
            })?;
            let view = if depth {
                device.view_as(
                    &texture,
                    gpu::ViewDesc {
                        aspect: gpu::TextureAspect::Depth,
                        ..Default::default()
                    },
                )?
            } else {
                device.view(&texture)?
            };
            Image {
                _texture: texture,
                view,
                size,
            }
        };
        let view = img.view.clone();
        self.images.insert(name, img);
        Ok(view)
    }
}

fn continuous(a: CameraPose, b: CameraPose) -> bool {
    let direction =
        |c: CameraPose| (Vec3::from_array(c.look_at) - Vec3::from_array(c.eye)).normalize_or_zero();
    direction(a).dot(direction(b)) > 0.8
        && (Vec3::from_array(a.eye) - Vec3::from_array(b.eye)).length() < 1.5
        && (a.fov_y - b.fov_y).abs() < 0.12
        && a.near == b.near
        && a.far == b.far
}

fn jitter(n: u32, size: Size) -> [f32; 2] {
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

fn uniforms(
    pass: &PbrPass,
    state: &State,
    old: Option<&State>,
    format: gfx::Format,
) -> (Vec<u8>, Vec<u8>) {
    let s = &pass.post_process;
    let valid = |name| old.is_some_and(|s| s.images.contains_key(name)) as u8 as f32;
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
    let mut buf = Vec::with_capacity(464);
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
            valid("taa"),
            s.history_weight,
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
        [srgb as u8 as f32, valid("adapt"), 0.0, 0.0],
    ] {
        vec4(&mut buf, row);
    }
    debug_assert_eq!(buf.len(), 464);
    (buf, geometry)
}

pub(super) struct Geometry {
    pub role: Name,
    pub uniform: gfx::Buffer,
    pub masks: Vec<gfx::Buffer>,
    pub depth: gfx::TextureView,
    pub velocity: Option<gfx::TextureView>,
    pub writes: Vec<ResourceId>,
}

pub(super) struct Prepared {
    pub next: State,
    pub geometry: Option<Geometry>,
    pub ao: Option<(ResourceId, gfx::TextureView)>,
}

impl Prepared {
    pub fn view_proj(&self) -> Mat4 {
        self.next.vp
    }
}

impl Geometry {
    pub fn pipeline(&self, shaders: PbrShaders<'_>, both: bool) -> Result<PipelineKey> {
        key(shaders, self.role, SCENE_COLOR, both)
    }
}

// Produce the intermediate descriptors before preparing the Lit draws so
// screen_ao is known at bind time. Graph edges enforce GPU execution order.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    device: &dyn gpu::Device,
    shaders: PbrShaders<'_>,
    renderer: &PbrRenderer,
    pass: &PbrPass,
    size: Size,
    format: gfx::Format,
    graph: &mut RenderGraph<PassWork>,
    scene: (ResourceId, &gfx::TextureView),
    output: (ResourceId, &gfx::TextureView),
    buffers: &mut Vec<gfx::Buffer>,
) -> Result<Prepared> {
    let s = &pass.post_process;
    let plan = Plan::new(s, size);
    let old = renderer
        .history
        .get(&pass.view_key)
        .filter(|last| last.size == size && continuous(last.camera, pass.camera));
    let number = old.map_or(0, |h| h.number.wrapping_add(1));
    let j = if s.taa { jitter(number, size) } else { [0.; 2] };
    let base = pass
        .camera
        .projection(size[0] as f32 / size[1] as f32)
        .view_projection();
    let vp = Mat4::from_translation(Vec3::new(j[0] * 2., -j[1] * 2., 0.)) * base;
    let mut next = State {
        camera: pass.camera,
        size,
        vp,
        jitter: j,
        number,
        models: HashMap::new(),
        images: HashMap::new(),
    };
    let (post, geom) = uniforms(pass, &next, old, format);
    let buf = upload_uniform(device, &post)?;
    buffers.push(buf.clone());
    let mut images = HashMap::from([("scene", (scene.0, scene.1.clone()))]);
    let mut geometry = None;
    if let Some(role) = plan.geometry {
        let depth = next.image(device, old, DEPTH_NAME, size)?;
        let depth_id = graph.transient(DEPTH_NAME);
        images.insert(DEPTH_NAME, (depth_id, depth.clone()));
        let mut writes = vec![depth_id];
        let velocity = if role == VELOCITY {
            let target = next.image(device, old, VELOCITY, size)?;
            let id = graph.transient(VELOCITY);
            writes.push(id);
            images.insert(VELOCITY, (id, target.clone()));
            next.models = pass
                .objects
                .iter()
                .map(|o| (o.object_key, (o.mesh.uid, o.model)))
                .collect();
            Some(target)
        } else {
            None
        };
        let uniform = upload_uniform(device, &geom)?;
        buffers.push(uniform.clone());
        let mut masks = Vec::new();
        for flags in 0..4 {
            let mut bytes = Vec::new();
            vec4(
                &mut bytes,
                [(flags & 1) as f32, (flags >> 1) as f32, 0., 0.],
            );
            let mask = upload_uniform(device, &bytes)?;
            buffers.push(mask.clone());
            masks.push(mask);
        }
        geometry = Some(Geometry {
            role,
            uniform,
            masks,
            depth,
            velocity,
            writes,
        });
    }
    let fb = renderer.cache.fallbacks();
    for step in plan.steps {
        let target = if step.dst == "output" {
            (output.0, output.1.clone())
        } else {
            (
                graph.transient(step.dst),
                next.image(device, old, step.dst, step.size)?,
            )
        };
        let mut reads = Vec::new();
        let mut textures = Vec::new();
        for (name, input) in step.inputs {
            let (id, view) = if let Some((id, view)) = images.get(input) {
                (*id, view)
            } else {
                let view = match input {
                    "old_taa" => old
                        .and_then(|h| h.images.get("taa"))
                        .map_or(&fb.black_view, |t| &t.view),
                    "old_adapt" => old
                        .and_then(|h| h.images.get("adapt"))
                        .map_or(&fb.white_view, |t| &t.view),
                    "glow" => &fb.black_view,
                    "adapt" => &fb.white_view,
                    _ => return Err(Error(format!("missing input {input} for {}", step.role))),
                };
                (graph.import(input), view)
            };
            reads.push(id);
            textures.push((name, view));
        }
        let fmt = if step.dst == "output" {
            format
        } else {
            SCENE_COLOR
        };
        let pipe = &renderer.pipelines[&key(shaders, step.role, fmt, false)?];
        let bindings = bind_by_name(
            device,
            pipe,
            &[("post", &buf)],
            &textures,
            &[("post_sampler", &fb.clamp_sampler)],
        )?;
        graph.add_pass(
            step.role,
            &reads,
            &[target.0],
            PassWork::ToneMap {
                label: step.role,
                target_view: target.1.clone(),
                draw: ToneDraw {
                    pipeline: pipe.raw.clone(),
                    bindings,
                },
            },
        );
        images.insert(step.dst, target);
    }
    Ok(Prepared {
        next,
        geometry,
        ao: images.remove("screen_ao"),
    })
}

pub(super) fn append_previous(
    bytes: &mut Vec<u8>,
    previous: Option<&State>,
    pass: &PbrPass,
    size: Size,
    obj: &super::super::PbrDrawItem,
) {
    let model = previous
        .filter(|h| h.size == size && continuous(h.camera, pass.camera))
        .and_then(|h| h.models.get(&obj.object_key))
        .filter(|m| m.0 == obj.mesh.uid)
        .map(|m| m.1);
    bytes.extend_from_slice(&matrix_bytes(model.unwrap_or(obj.model)));
    vec4(bytes, [model.is_some() as u8 as f32, 0., 0., 0.]);
}

#[cfg(test)]
mod tests {
    use super::*;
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
        s.exposure_mode = ExposureMode::Auto;
        let plan = Plan::new(&s, [1, 1]);
        let mut available = HashSet::from(["scene", "old_taa", "old_adapt", VELOCITY, DEPTH_NAME]);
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
