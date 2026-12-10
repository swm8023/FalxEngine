use super::{Material, PbrObject, PbrPass, TextureData, float_bytes, matrix_bytes, primitive_mesh};
use crate::fileloader::shader::{
    Binding, BindingKind, ShaderArtifact, ShaderLibrary, ShaderStage, ShaderVariant, Stage,
    VariantValue,
};
use crate::foundation::math::{Vec3, normalize};
use crate::foundation::{Error, Result, TargetId, ensure};
use crate::render::{Frame, RenderTarget, TargetKind, graph::RenderGraph};
use crate::rhi::{gfx, gpu};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

const SCENE_COLOR: gfx::Format = gfx::Format::Rgba16Float;
const DEPTH: gfx::Format = gfx::Format::Depth24;
const OFFSCREEN: gfx::Format = gfx::Format::Rgba8;
const VERTEX_STRIDE: u64 = 32;
const MAX_ACTIVE_FRAMES: usize = 2;

/// Shader program reader. Only the native executable can opt into unchecked backend artifacts.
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
            ShaderArtifact::Dxil(bytes) if self.native_artifacts => {
                // The executable only enables native shader loading for its embedded library.
                unsafe { gpu::ShaderSource::dxil(bytes) }
            }
            ShaderArtifact::Spirv(words) if self.native_artifacts => {
                // The executable only enables native shader loading for its embedded library.
                unsafe { gpu::ShaderSource::spirv(words) }
            }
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

    fn forward(self, material: &Material) -> Result<PipelineKey> {
        let use_texture = VariantValue::Bool(material.texture.is_some());
        let mut matches = self
            .library
            .variants
            .iter()
            .enumerate()
            .filter(|(_, variant)| {
                variant.shader == material.shader
                    && variant.role == "forward_opaque"
                    && ((variant.values.is_empty() && material.texture.is_none())
                        || (variant.values.len() == 1
                            && variant.values.get("USE_BASE_COLOR_TEXTURE") == Some(&use_texture)))
            });
        let (variant, _) = matches.next().ok_or_else(|| {
            Error(format!(
                "shader {} has no forward_opaque pass for USE_BASE_COLOR_TEXTURE={}",
                material.shader,
                material.texture.is_some()
            ))
        })?;
        ensure(
            matches.next().is_none(),
            "ambiguous forward_opaque shader pass",
        )?;
        Ok(PipelineKey {
            variant,
            color: SCENE_COLOR,
        })
    }

    fn tone_map(self, color: gfx::Format) -> Result<PipelineKey> {
        let constants = BTreeMap::from([(
            "OUTPUT_SRGB".to_owned(),
            VariantValue::Bool(matches!(color, gfx::Format::Rgba8 | gfx::Format::Bgra8)),
        )]);
        let variant = self
            .library
            .find("engine/tone-map.shader.toml", "tone-map", &constants)?;
        let index = self
            .library
            .variants
            .iter()
            .position(|entry| std::ptr::eq(entry, variant))
            .expect("variant belongs to shader library");
        Ok(PipelineKey {
            variant: index,
            color,
        })
    }
}

struct StageProgram<'a> {
    source: gpu::ShaderSource<'a>,
    stage: &'a ShaderStage,
    constants: Vec<(&'a str, f64)>,
}

impl StageProgram<'_> {
    fn descriptor(&self) -> gpu::ShaderStage<'_> {
        gpu::ShaderStage {
            source: self.source,
            entry: &self.stage.entry,
            constants: &self.constants,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PipelineKey {
    variant: usize,
    color: gfx::Format,
}

struct Pipeline {
    handle: gfx::GraphicsPipeline,
    layout: gpu::BindGroupLayout,
}

#[derive(Clone)]
struct Mesh {
    vertices: gfx::Buffer,
    indices: gfx::Buffer,
    vertex_bytes: u64,
    index_count: u32,
}

struct TargetTextures {
    id: TargetId,
    size: [u32; 2],
    kind: TargetKind,
    color: gfx::TextureView,
    depth: gfx::TextureView,
    output: Option<(gfx::Texture, gfx::TextureView)>,
}

impl TargetTextures {
    fn new(device: &dyn gpu::Device, target: RenderTarget, size: [u32; 2]) -> Result<Self> {
        let attachment = gpu::TextureUsage::RENDER_ATTACHMENT;
        let color = device.view(&texture(
            device,
            size,
            SCENE_COLOR,
            attachment | gpu::TextureUsage::SAMPLED,
        )?)?;
        let depth = device.view(&texture(device, size, DEPTH, attachment)?)?;
        let output = if target.kind == TargetKind::Texture {
            let texture = texture(
                device,
                size,
                OFFSCREEN,
                attachment | gpu::TextureUsage::COPY_SRC,
            )?;
            let view = device.view(&texture)?;
            Some((texture, view))
        } else {
            None
        };
        Ok(Self {
            id: target.id,
            size,
            kind: target.kind,
            color,
            depth,
            output,
        })
    }

    fn matches(&self, target: RenderTarget, size: [u32; 2]) -> bool {
        self.id == target.id && self.kind == target.kind && self.size == size
    }
}

#[derive(Default)]
struct FrameSlot {
    submission: Option<gpu::SubmissionId>,
    views: Vec<TargetTextures>,
}

/// Records the common ForwardOpaque and ToneMap path for the current device.
#[derive(Default)]
pub struct PbrRenderer {
    device: Option<gfx::DeviceId>,
    pipelines: HashMap<PipelineKey, Pipeline>,
    meshes: HashMap<(u8, bool), Mesh>,
    textures: HashMap<usize, (Arc<TextureData>, gfx::TextureView)>,
    sampler: Option<gfx::Sampler>,
    white: Option<gfx::TextureView>,
    frames: Vec<FrameSlot>,
    last_frame: Option<usize>,
    last_prewarmed: bool,
}

impl PbrRenderer {
    pub fn last_frame_prewarmed(&self) -> bool {
        self.last_prewarmed
    }

    pub fn output(&self, id: TargetId) -> Option<&gfx::Texture> {
        self.last_frame.and_then(|index| {
            self.frames[index]
                .views
                .iter()
                .rev()
                .find(|view| view.id == id)
                .and_then(|view| view.output.as_ref().map(|(texture, _)| texture))
        })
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
            *self = Self {
                device: Some(device.id()),
                ..Self::default()
            };
        }
        let Some(slot) = self.reusable_frame(device)? else {
            return Ok(false);
        };
        let surface_target = frame
            .pbr_passes
            .iter()
            .find(|pass| pass.target.kind == TargetKind::Present)
            .map(|pass| pass.target);
        let surface_format = surface_target
            .map(|_| device.surface().format())
            .transpose()?;
        self.prewarm(device, shaders, frame, surface_format)?;
        let image = if let Some(target) = surface_target {
            let Some(image) = device.surface().acquire(target.width, target.height)? else {
                return Ok(false);
            };
            ensure(
                Some(image.format) == surface_format,
                "surface format changed during PBR prepare",
            )?;
            Some(image)
        } else {
            None
        };

        let live: HashSet<_> = frame
            .pbr_passes
            .iter()
            .flat_map(|pass| &pass.objects)
            .filter_map(|object| object.material.texture.as_ref())
            .map(|texture| Arc::as_ptr(texture) as usize)
            .collect();
        self.textures.retain(|id, _| live.contains(id));
        self.last_prewarmed = false;
        let mut encoder = device.encoder();
        for (index, view) in frame.pbr_passes.iter().enumerate() {
            let present = image
                .as_ref()
                .filter(|_| view.target.kind == TargetKind::Present);
            let size = present.map_or([view.target.width, view.target.height], |image| image.size);
            let output_format = present.map_or(OFFSCREEN, |image| image.format);
            self.prepare_targets(device, slot, index, view.target, size)?;
            let draws = self.prepare_draws(device, shaders, view, size)?;
            let targets = &self.frames[slot].views[index];
            let output = present
                .map(|image| &image.color)
                .or_else(|| targets.output.as_ref().map(|(_, view)| view))
                .ok_or_else(|| Error("missing PBR output".into()))?;
            let output_key = shaders.tone_map(output_format)?;
            let tone_map = self
                .pipelines
                .get(&output_key)
                .ok_or_else(|| Error("tone map PSO missed prewarm".into()))?;
            let bindings = &shaders.library.variants[output_key.variant].bindings;
            ensure(
                bindings.len() == 1 && bindings[0].kind == BindingKind::Texture2D,
                "tone map requires its scene color texture",
            )?;
            let tone_group = device.bind_group(
                &tone_map.layout,
                &[gpu::BindingEntry {
                    binding: bindings[0].binding,
                    resource: gpu::Binding::Texture(&targets.color),
                }],
            )?;
            record_view(
                &mut encoder,
                view,
                targets,
                output,
                &draws,
                tone_map,
                &tone_group,
            )?;
        }
        self.frames[slot].views.truncate(frame.pbr_passes.len());
        let submission = device.queue().submit(vec![encoder.finish()])?;
        self.frames[slot].submission = Some(submission);
        self.last_frame = Some(slot);
        self.last_prewarmed = true;
        if let Some(image) = image {
            device.surface().present(image.image)?;
        }
        Ok(true)
    }

    fn reusable_frame(&mut self, device: &dyn gpu::Device) -> Result<Option<usize>> {
        for (index, slot) in self.frames.iter_mut().enumerate() {
            if match slot.submission {
                Some(id) => device.queue().is_complete(id)?,
                None => true,
            } {
                slot.submission = None;
                return Ok(Some(index));
            }
        }
        if self.frames.len() < MAX_ACTIVE_FRAMES {
            self.frames.push(FrameSlot::default());
            return Ok(Some(self.frames.len() - 1));
        }
        Ok(None)
    }

    fn prepare_targets(
        &mut self,
        device: &dyn gpu::Device,
        slot: usize,
        index: usize,
        target: RenderTarget,
        size: [u32; 2],
    ) -> Result<()> {
        let targets = &mut self.frames[slot].views;
        if let Some(current) = targets.get_mut(index) {
            if !current.matches(target, size) {
                *current = TargetTextures::new(device, target, size)?;
            }
        } else {
            targets.push(TargetTextures::new(device, target, size)?);
        }
        Ok(())
    }

    fn prewarm(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        frame: &Frame,
        surface_format: Option<gfx::Format>,
    ) -> Result<()> {
        for pass in &frame.pbr_passes {
            let output_format = if pass.target.kind == TargetKind::Present {
                surface_format.ok_or_else(|| Error("missing PBR presentation format".into()))?
            } else {
                OFFSCREEN
            };
            let key = shaders.tone_map(output_format)?;
            self.warm_pipeline(device, shaders, key, false)?;
            for object in &pass.objects {
                let key = shaders.forward(&object.material)?;
                self.warm_pipeline(device, shaders, key, true)?;
            }
        }
        Ok(())
    }

    fn warm_pipeline(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        key: PipelineKey,
        depth: bool,
    ) -> Result<()> {
        if let std::collections::hash_map::Entry::Vacant(entry) = self.pipelines.entry(key) {
            let variant = &shaders.library.variants[key.variant];
            let entries = variant
                .bindings
                .iter()
                .map(layout_entry)
                .collect::<Result<Vec<_>>>()?;
            let layout = device.bind_group_layout(&entries)?;
            let vertex = shaders.stage(variant, Stage::Vertex)?;
            let fragment = shaders.stage(variant, Stage::Fragment)?;
            let attributes = [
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
                    format: gpu::VertexFormat::Float32x2,
                },
            ];
            let buffers = [gpu::VertexBufferLayout {
                stride: VERTEX_STRIDE,
                attributes: &attributes,
            }];
            let cull = match variant.cull.as_str() {
                "none" => gfx::CullMode::None,
                "back" => gfx::CullMode::Back,
                cull => return Err(Error(format!("unsupported PBR cull mode {cull}"))),
            };
            let blend = match variant.blend.as_str() {
                "replace" => gfx::Blend::Replace,
                value => return Err(Error(format!("unsupported opaque PBR blend mode {value}"))),
            };
            let label = format!("{}/{}", variant.shader, variant.pass);
            let handle = device.graphics_pipeline(&gpu::GraphicsPipelineDesc {
                label: &label,
                vertex: vertex.descriptor(),
                fragment: Some(fragment.descriptor()),
                layout: std::slice::from_ref(&layout),
                vertex_buffers: if depth { &buffers } else { &[] },
                colors: &[gpu::ColorTarget {
                    format: key.color,
                    blend,
                }],
                depth: depth.then_some(gfx::DepthState {
                    format: DEPTH,
                    write: variant.depth_write,
                    compare: gfx::DepthCompare::Less,
                }),
                topology: gfx::Topology::TriangleList,
                cull,
                samples: 1,
            })?;
            entry.insert(Pipeline { handle, layout });
        }
        Ok(())
    }

    fn prepare_draws(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        view: &PbrPass,
        size: [u32; 2],
    ) -> Result<Vec<Draw>> {
        if view.objects.is_empty() {
            return Ok(Vec::new());
        }
        let aspect = size[0] as f32 / size[1] as f32;
        let view_projection = view.camera.projection(aspect).view_projection();
        let eye = Vec3::from_array(view.camera.eye).extend(0.);
        let direction = normalize(Vec3::new(-0.55, -0.285, 0.78)).extend(0.);
        let view_fields = [
            (
                "view_projection",
                "mat4x4<f32>",
                matrix_bytes(view_projection),
            ),
            ("eye", "vec4<f32>", float_bytes(eye.to_array())),
            (
                "light_direction",
                "vec4<f32>",
                float_bytes(direction.to_array()),
            ),
            (
                "light_color",
                "vec4<f32>",
                float_bytes([3.80, 3.65, 3.40, 0.]),
            ),
        ];
        let mut view_buffers = HashMap::new();
        let mut draws = Vec::with_capacity(view.objects.len());
        for object in &view.objects {
            let key = shaders.forward(&object.material)?;
            let mesh = self.mesh(device, object)?;
            let image = self.base_color_texture(device, object.material.texture.as_ref())?;
            if self.sampler.is_none() {
                self.sampler = Some(device.sampler()?);
            }
            let sampler = self.sampler.as_ref().expect("created PBR sampler");
            let pipeline = self
                .pipelines
                .get(&key)
                .ok_or_else(|| Error("forward PSO missed prewarm".into()))?;
            let (model, normal_to_world) = object.transform.matrices();
            let object_fields = [
                ("model", "mat4x4<f32>", matrix_bytes(model)),
                (
                    "normal_to_world",
                    "mat4x4<f32>",
                    matrix_bytes(normal_to_world),
                ),
            ];
            let material = &object.material;
            let material_fields = [
                ("base_color", "vec4<f32>", float_bytes(material.base_color)),
                ("metallic", "f32", float_bytes([material.metallic])),
                ("roughness", "f32", float_bytes([material.roughness])),
            ];
            let variant = &shaders.library.variants[key.variant];
            let reflected = &variant.bindings;
            let mut uniform_buffers = Vec::new();
            for entry in reflected
                .iter()
                .filter(|entry| entry.kind == BindingKind::Uniform)
            {
                let buffer = match entry.name.as_str() {
                    "view" => {
                        if let std::collections::hash_map::Entry::Vacant(slot) =
                            view_buffers.entry(key)
                        {
                            slot.insert(uniform(device, entry, &view_fields)?);
                        }
                        view_buffers[&key].clone()
                    }
                    "object" => uniform(device, entry, &object_fields)?,
                    name => {
                        let values: Vec<_> = material_fields
                            .iter()
                            .filter_map(|(property, ty, bytes)| {
                                if let Some(path) = variant.property_bindings.get(*property) {
                                    let (buffer, field) = path.split_once('.')?;
                                    (buffer == name).then_some((field, *ty, bytes.clone()))
                                } else {
                                    (name == "material").then_some((*property, *ty, bytes.clone()))
                                }
                            })
                            .collect();
                        ensure(
                            !values.is_empty(),
                            &format!("unsupported ForwardPbr uniform {name}"),
                        )?;
                        uniform(device, entry, &values)?
                    }
                };
                uniform_buffers.push(buffer);
            }
            let mut uniforms = uniform_buffers.iter();
            let texture_binding = variant
                .property_bindings
                .get("base_color_texture")
                .map_or("base_color_texture", String::as_str);
            let bindings = reflected
                .iter()
                .map(|entry| {
                    let resource = match (entry.name.as_str(), entry.kind) {
                        (_, BindingKind::Uniform) => gpu::Binding::Buffer(
                            uniforms.next().expect("prepared reflected uniform"),
                        ),
                        (name, BindingKind::Texture2D) if name == texture_binding => {
                            gpu::Binding::Texture(&image)
                        }
                        (_, BindingKind::Sampler) => gpu::Binding::Sampler(sampler),
                        _ => {
                            return Err(Error(format!(
                                "unsupported forward binding {}",
                                entry.name
                            )));
                        }
                    };
                    Ok(gpu::BindingEntry {
                        binding: entry.binding,
                        resource,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let bindings = device.bind_group(&pipeline.layout, &bindings)?;
            draws.push(Draw {
                pipeline: pipeline.handle.clone(),
                bindings,
                mesh,
            });
        }
        Ok(draws)
    }

    fn mesh(&mut self, device: &dyn gpu::Device, object: &PbrObject) -> Result<Mesh> {
        let mirrored = object.transform.scale.into_iter().product::<f32>() < 0.0;
        let key = (object.primitive, mirrored);
        if let Some(mesh) = self.meshes.get(&key) {
            return Ok(mesh.clone());
        }
        let (vertices, mut indices) = primitive_mesh(object.primitive);
        if mirrored {
            for triangle in indices.as_chunks_mut::<3>().0 {
                triangle.swap(1, 2);
            }
        }
        let index_bytes: Vec<_> = indices.iter().copied().flat_map(u16::to_le_bytes).collect();
        let mesh = Mesh {
            vertices: upload(device, gpu::BufferUsage::VERTEX, &vertices)?,
            indices: upload(device, gpu::BufferUsage::INDEX, &index_bytes)?,
            vertex_bytes: vertices.len() as u64,
            index_count: indices.len() as u32,
        };
        self.meshes.insert(key, mesh.clone());
        Ok(mesh)
    }

    fn base_color_texture(
        &mut self,
        device: &dyn gpu::Device,
        texture: Option<&Arc<TextureData>>,
    ) -> Result<gfx::TextureView> {
        if let Some(texture) = texture {
            let id = Arc::as_ptr(texture) as usize;
            if let Some((_, view)) = self.textures.get(&id) {
                return Ok(view.clone());
            }
            ensure(
                texture.rgba.len() == TextureData::byte_len(texture.width, texture.height)?,
                "invalid PBR texture bytes",
            )?;
            let view = upload_color(device, [texture.width, texture.height], &texture.rgba)?;
            self.textures
                .insert(id, (Arc::clone(texture), view.clone()));
            return Ok(view);
        }
        if let Some(white) = &self.white {
            return Ok(white.clone());
        }
        let view = upload_color(device, [1, 1], &[255; 4])?;
        self.white = Some(view.clone());
        Ok(view)
    }
}

fn layout_entry(binding: &Binding) -> Result<gpu::BindingLayoutEntry> {
    ensure(
        binding.group == 0,
        "ForwardPbr requires its bindings in group 0",
    )?;
    let visibility = binding
        .stages
        .iter()
        .fold(gpu::ShaderStages::default(), |flags, stage| {
            flags
                | match stage {
                    Stage::Vertex => gpu::ShaderStages::VERTEX,
                    Stage::Fragment => gpu::ShaderStages::FRAGMENT,
                    Stage::Compute => gpu::ShaderStages::COMPUTE,
                }
        });
    let kind = match binding.kind {
        BindingKind::Uniform => gpu::BindingKind::Uniform,
        BindingKind::Texture2D => gpu::BindingKind::Texture2D,
        BindingKind::Sampler => gpu::BindingKind::Sampler,
        kind => return Err(Error(format!("unsupported ForwardPbr binding {kind:?}"))),
    };
    Ok(gpu::BindingLayoutEntry {
        binding: binding.binding,
        visibility,
        kind,
    })
}

fn texture(
    device: &dyn gpu::Device,
    size: [u32; 2],
    format: gfx::Format,
    usage: gpu::TextureUsage,
) -> Result<gfx::Texture> {
    ensure(
        device.supports_texture(format, usage),
        &format!("device does not support texture format {format:?} for {usage:?}"),
    )?;
    device.texture(gpu::TextureDesc {
        size: [size[0], size[1], 1],
        dimension: gfx::Dimension::D2,
        format,
        usage,
        mip_levels: 1,
        samples: 1,
    })
}

fn upload_color(device: &dyn gpu::Device, size: [u32; 2], rgba: &[u8]) -> Result<gfx::TextureView> {
    let texture = texture(
        device,
        size,
        gfx::Format::Rgba8Srgb,
        gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
    )?;
    device.upload_texture(&texture, rgba)?;
    device.view(&texture)
}

fn upload(device: &dyn gpu::Device, usage: gpu::BufferUsage, bytes: &[u8]) -> Result<gfx::Buffer> {
    let buffer = device.buffer(bytes.len() as u64, usage | gpu::BufferUsage::COPY_DST)?;
    device.upload_buffer(&buffer, 0, bytes)?;
    Ok(buffer)
}

fn uniform(
    device: &dyn gpu::Device,
    binding: &Binding,
    fields: &[(&str, &str, Vec<u8>)],
) -> Result<gfx::Buffer> {
    let size = binding.minimum_size.unwrap_or_default() as usize;
    ensure(
        (1..=256).contains(&size),
        &format!("unsupported uniform size for {}", binding.name),
    )?;
    let mut bytes = vec![0; size.next_multiple_of(16)];
    for field in &binding.fields {
        let data = fields
            .iter()
            .find(|(name, ty, _)| *name == field.name && *ty == field.ty)
            .map(|(_, _, data)| data)
            .ok_or_else(|| {
                Error(format!(
                    "unsupported uniform field {}.{} of type {}",
                    binding.name, field.name, field.ty
                ))
            })?;
        let start = field.offset as usize;
        let slice = bytes
            .get_mut(start..start.saturating_add(data.len()))
            .ok_or_else(|| {
                Error(format!(
                    "invalid uniform field offset {}.{}",
                    binding.name, field.name
                ))
            })?;
        slice.copy_from_slice(data);
    }
    upload(device, gpu::BufferUsage::UNIFORM, &bytes)
}

struct Draw {
    pipeline: gfx::GraphicsPipeline,
    bindings: gfx::Bindings,
    mesh: Mesh,
}

enum Work {
    ForwardOpaque,
    ToneMap,
}

fn record_view(
    encoder: &mut gpu::CommandEncoder,
    view: &PbrPass,
    targets: &TargetTextures,
    output: &gfx::TextureView,
    draws: &[Draw],
    tone_map: &Pipeline,
    tone_bindings: &gfx::Bindings,
) -> Result<()> {
    let mut graph = RenderGraph::default();
    let scene = graph.transient("scene color");
    let depth = graph.transient("scene depth");
    let display = graph.import("output");
    graph.add_pass("ForwardOpaque", &[], &[scene, depth], Work::ForwardOpaque);
    graph.add_pass("ToneMap", &[scene], &[display], Work::ToneMap);
    for work in graph.compile()? {
        match work {
            Work::ForwardOpaque => {
                let mut pass = encoder.render_pass(gpu::RenderPassDesc {
                    label: "ForwardOpaque",
                    colors: &[gpu::ColorAttachment {
                        view: &targets.color,
                        resolve: None,
                        load: gpu::LoadOp::Clear(view.clear),
                        store: gpu::StoreOp::Store,
                    }],
                    depth: Some(gpu::DepthAttachment {
                        view: &targets.depth,
                        load: gpu::LoadOp::Clear(1.),
                        store: gpu::StoreOp::Discard,
                    }),
                });
                for draw in draws {
                    pass.set_pipeline(&draw.pipeline);
                    pass.set_bind_group(0, &draw.bindings);
                    pass.set_vertex_buffer(0, &draw.mesh.vertices, 0..draw.mesh.vertex_bytes);
                    pass.set_index_buffer(
                        &draw.mesh.indices,
                        0..u64::from(draw.mesh.index_count) * 2,
                        gpu::IndexFormat::U16,
                    );
                    pass.draw_indexed(0..draw.mesh.index_count, 0, 0..1);
                }
            }
            Work::ToneMap => {
                let mut pass = encoder.render_pass(gpu::RenderPassDesc {
                    label: "ToneMap",
                    colors: &[gpu::ColorAttachment {
                        view: output,
                        resolve: None,
                        load: gpu::LoadOp::Clear([0., 0., 0., 1.]),
                        store: gpu::StoreOp::Store,
                    }],
                    depth: None,
                });
                pass.set_pipeline(&tone_map.handle);
                pass.set_bind_group(0, tone_bindings);
                pass.draw(0..3, 0..1);
            }
        }
    }
    Ok(())
}
