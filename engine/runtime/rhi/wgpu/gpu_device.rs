use super::{WgpuDevice, error, format, surface_format};
use crate::foundation::{Error, Result, ensure, log};
use crate::rhi::{gfx, gpu};
use gpu::{BufferUsage, Device as _, Queue as _, ShaderStages, TextureUsage};
use std::{
    borrow::Cow,
    cell::Cell,
    collections::HashMap,
    future::Future,
    ops::Range,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    task::{Poll, Waker},
};

#[derive(Default)]
pub(super) struct Timeline {
    last: Cell<u64>,
    signal: Arc<Completion>,
    #[cfg(not(target_arch = "wasm32"))]
    pending: std::cell::RefCell<std::collections::VecDeque<(u64, wgpu::SubmissionIndex)>>,
}

impl Timeline {
    pub(super) fn signal(&self) -> Arc<Completion> {
        Arc::clone(&self.signal)
    }
}

#[derive(Default)]
pub(super) struct Completion {
    completed: AtomicU64,
    waiters: Mutex<Vec<Waker>>,
}

impl Completion {
    pub(super) fn wake(&self) {
        let waiters = std::mem::take(&mut *self.waiters.lock().unwrap());
        for waiter in waiters {
            waiter.wake();
        }
    }
}

#[path = "pipeline_jobs.rs"]
mod pipeline_jobs;

#[derive(Default)]
pub(super) struct Cache {
    jobs: pipeline_jobs::PipelineJobs,
    layouts: HashMap<Vec<gpu::BindingLayoutEntry>, gpu::BindGroupLayout>,
    pipeline_layouts: HashMap<Vec<wgpu::BindGroupLayout>, wgpu::PipelineLayout>,
    legacy_shaders: HashMap<(gfx::Shader, &'static str), gpu::ShaderModule>,
    graphics: HashMap<GraphicsKey, gfx::GraphicsPipeline>,
    compute: HashMap<ComputeKey, gpu::ComputePipeline>,
}

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum ShaderKind {
    Wgsl,
    Dxil,
    Spirv,
}

struct WgpuShaderModule {
    raw: wgpu::ShaderModule,
    kind: ShaderKind,
}

struct GroupLayout {
    raw: wgpu::BindGroupLayout,
    entries: Vec<gpu::BindingLayoutEntry>,
}

struct GraphicsPipeline {
    raw: wgpu::RenderPipeline,
    layouts: Vec<gpu::BindGroupLayout>,
    #[cfg(feature = "profiler")]
    topology: gfx::Topology,
}

#[cfg(feature = "profiler")]
const MAX_GPU_QUERY_SLOTS: usize = 6;
#[cfg(feature = "profiler")]
// Each visible skin has its own compute pass. Leave room for 100 characters
// and the remaining passes, with two timestamps per pass.
const MAX_QUERIES_PER_FRAME: u32 = 512;

#[cfg(feature = "profiler")]
struct RecordedGpuPass {
    label: String,
    group: String,
    member_passes: Vec<String>,
    work_kind: crate::profiler::GpuWorkKind,
    begin_query: u32,
    end_query: u32,
}

#[cfg(feature = "profiler")]
struct InFlightGpuQuery {
    session_id: u64,
    frame_id: u64,
    submission_id: u64,
    cpu_submit_ns: u64,
    query_count: u32,
    total_passes: u32,
    passes: Vec<RecordedGpuPass>,
    mapped: Arc<Mutex<Option<std::result::Result<(), wgpu::BufferAsyncError>>>>,
}

#[cfg(feature = "profiler")]
struct GpuQuerySlot {
    query_set: wgpu::QuerySet,
    resolve_buf: wgpu::Buffer,
    staging_buf: wgpu::Buffer,
    in_flight: Option<InFlightGpuQuery>,
}

#[cfg(feature = "profiler")]
pub(super) struct GpuProfiler {
    timestamp_query: bool,
    timestamp_period_ns: f32,
    slots: Vec<GpuQuerySlot>,
    last_counts: crate::profiler::RenderingFrameCounts,
    last_has_gpu_query: bool,
}

#[cfg(feature = "profiler")]
impl GpuProfiler {
    pub(super) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        adapter_name: &str,
        timestamp_query: bool,
    ) -> Self {
        let period = if timestamp_query {
            let p = queue.get_timestamp_period();
            if p.is_finite() && p > 0.0 { p } else { 0.0 }
        } else {
            0.0
        };
        let enabled = timestamp_query && period > 0.0;
        crate::profiler::set_gpu_capabilities(enabled, false, Some(adapter_name));
        let mut slots = Vec::new();
        if enabled {
            let buf_bytes = u64::from(MAX_QUERIES_PER_FRAME) * 8;
            for i in 0..MAX_GPU_QUERY_SLOTS {
                let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
                    label: Some(&format!("FalxGpuProfQuerySet_{i}")),
                    ty: wgpu::QueryType::Timestamp,
                    count: MAX_QUERIES_PER_FRAME,
                });
                let resolve_buf = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("FalxGpuProfResolve_{i}")),
                    size: buf_bytes,
                    usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                let staging_buf = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("FalxGpuProfStaging_{i}")),
                    size: buf_bytes,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                slots.push(GpuQuerySlot {
                    query_set,
                    resolve_buf,
                    staging_buf,
                    in_flight: None,
                });
            }
        }
        Self {
            timestamp_query: enabled,
            timestamp_period_ns: period,
            slots,
            last_counts: Default::default(),
            last_has_gpu_query: false,
        }
    }

    fn acquire_idle_slot(&self) -> Option<usize> {
        self.slots.iter().position(|slot| slot.in_flight.is_none())
    }

    fn reset_on_device_loss(&mut self) {
        for slot in &mut self.slots {
            slot.in_flight = None;
        }
        self.last_has_gpu_query = false;
    }

    fn poll_completed(&mut self) {
        if !self.timestamp_query {
            return;
        }
        let period = f64::from(self.timestamp_period_ns);
        for slot in &mut self.slots {
            let ready = slot
                .in_flight
                .as_ref()
                .and_then(|inf| inf.mapped.lock().unwrap().take());
            let Some(map_res) = ready else {
                continue;
            };
            let Some(meta) = slot.in_flight.take() else {
                continue;
            };
            if map_res.is_err() || meta.query_count < 2 {
                crate::profiler::hud_record_gpu_frame(meta.frame_id, None, 0, meta.total_passes);
                continue;
            }
            let byte_len = u64::from(meta.query_count) * 8;
            let raw_ticks: Vec<u64> = {
                let slice = slot.staging_buf.slice(..byte_len);
                match slice.get_mapped_range() {
                    Ok(view) => view
                        .chunks_exact(8)
                        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
                        .collect(),
                    Err(_) => Vec::new(),
                }
            };
            slot.staging_buf.unmap();
            if raw_ticks.len() < meta.query_count as usize {
                crate::profiler::hud_record_gpu_frame(meta.frame_id, None, 0, meta.total_passes);
                continue;
            }

            let mut min_tick = u64::MAX;
            let mut max_tick = 0_u64;
            let mut covered_passes = 0_u32;
            for pass in &meta.passes {
                let b = raw_ticks[pass.begin_query as usize];
                let e = raw_ticks[pass.end_query as usize];
                if e >= b && (e > 0 || b > 0) {
                    min_tick = min_tick.min(b);
                    max_tick = max_tick.max(e);
                    covered_passes = covered_passes.saturating_add(1);
                }
            }
            if covered_passes == 0 || min_tick == u64::MAX || max_tick < min_tick {
                crate::profiler::hud_record_gpu_frame(meta.frame_id, None, 0, meta.total_passes);
                continue;
            }

            let total_gpu_ns = ((max_tick - min_tick) as f64 * period) as u64;
            let gpu_ms = (total_gpu_ns as f64 / 1_000_000.0) as f32;
            crate::profiler::hud_record_gpu_frame(
                meta.frame_id,
                Some(gpu_ms),
                covered_passes,
                meta.total_passes,
            );

            if meta.session_id != 0 {
                let mut scope_inputs = Vec::with_capacity(meta.passes.len());
                for pass in &meta.passes {
                    let b = raw_ticks[pass.begin_query as usize];
                    let e = raw_ticks[pass.end_query as usize];
                    let valid = e >= b && (e > 0 || b > 0);
                    let mut flags = crate::profiler::GPU_SCOPE_FLAG_APPROX_CLOCK;
                    if pass.member_passes.len() > 1 {
                        flags |= crate::profiler::GPU_SCOPE_FLAG_MERGED_GROUP;
                    }
                    let (start_ns, end_ns) = if valid {
                        let s_off = ((b.saturating_sub(min_tick)) as f64 * period) as u64;
                        let e_off = ((e.saturating_sub(min_tick)) as f64 * period) as u64;
                        (
                            meta.cpu_submit_ns.saturating_add(s_off),
                            meta.cpu_submit_ns.saturating_add(e_off),
                        )
                    } else {
                        flags |= crate::profiler::GPU_SCOPE_FLAG_TIMING_MISSING;
                        (meta.cpu_submit_ns, meta.cpu_submit_ns)
                    };
                    scope_inputs.push(crate::profiler::GpuScopeInput {
                        session_id: meta.session_id,
                        queue_id: 0,
                        frame_id: meta.frame_id,
                        submission_id: meta.submission_id,
                        work_kind: pass.work_kind,
                        flags,
                        name: &pass.label,
                        group: &pass.group,
                        start_ns,
                        end_ns,
                        member_passes: &pass.member_passes,
                    });
                }
                crate::profiler::record_gpu_scopes(
                    meta.session_id,
                    meta.frame_id,
                    meta.submission_id,
                    &scope_inputs,
                    Some((
                        meta.cpu_submit_ns,
                        meta.cpu_submit_ns.saturating_add(total_gpu_ns),
                    )),
                    true,
                );
            }
        }
    }
}

#[derive(Clone)]
struct StageKey {
    module_key: usize,
    module: wgpu::ShaderModule,
    entry: String,
    constants: Vec<(String, u64)>,
}

impl PartialEq for StageKey {
    fn eq(&self, other: &Self) -> bool {
        self.module_key == other.module_key
            && self.entry == other.entry
            && self.constants == other.constants
    }
}

impl Eq for StageKey {}

impl std::hash::Hash for StageKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.module_key.hash(state);
        self.entry.hash(state);
        self.constants.hash(state);
    }
}

impl StageKey {
    fn options(&self) -> Vec<(&str, f64)> {
        self.constants
            .iter()
            .map(|(name, bits)| (name.as_str(), f64::from_bits(*bits)))
            .collect()
    }
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct GraphicsKey {
    vertex: StageKey,
    fragment: Option<StageKey>,
    layouts: Vec<wgpu::BindGroupLayout>,
    vertex_buffers: Vec<(u64, gpu::VertexStepMode, Vec<gpu::VertexAttribute>)>,
    colors: Vec<gpu::ColorTarget>,
    depth: Option<gfx::DepthState>,
    topology: gfx::Topology,
    cull: gfx::CullMode,
    samples: u32,
}

#[derive(Hash, PartialEq, Eq)]
struct ComputeKey {
    shader: StageKey,
    layouts: Vec<wgpu::BindGroupLayout>,
}

fn buffer_usage(usage: BufferUsage) -> wgpu::BufferUsages {
    let mut raw = wgpu::BufferUsages::empty();
    for (flag, native) in [
        (BufferUsage::VERTEX, wgpu::BufferUsages::VERTEX),
        (BufferUsage::INDEX, wgpu::BufferUsages::INDEX),
        (BufferUsage::UNIFORM, wgpu::BufferUsages::UNIFORM),
        (BufferUsage::STORAGE, wgpu::BufferUsages::STORAGE),
        (BufferUsage::COPY_SRC, wgpu::BufferUsages::COPY_SRC),
        (BufferUsage::COPY_DST, wgpu::BufferUsages::COPY_DST),
        (BufferUsage::MAP_READ, wgpu::BufferUsages::MAP_READ),
        (BufferUsage::INDIRECT, wgpu::BufferUsages::INDIRECT),
    ] {
        if usage.contains(flag) {
            raw |= native;
        }
    }
    raw
}

fn texture_usage(usage: TextureUsage) -> wgpu::TextureUsages {
    let mut raw = wgpu::TextureUsages::empty();
    for (flag, native) in [
        (
            TextureUsage::RENDER_ATTACHMENT,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        ),
        (TextureUsage::SAMPLED, wgpu::TextureUsages::TEXTURE_BINDING),
        (TextureUsage::COPY_SRC, wgpu::TextureUsages::COPY_SRC),
        (TextureUsage::COPY_DST, wgpu::TextureUsages::COPY_DST),
        (TextureUsage::STORAGE, wgpu::TextureUsages::STORAGE_BINDING),
        (
            TextureUsage::TRANSIENT,
            wgpu::TextureUsages::TRANSIENT_ATTACHMENT,
        ),
    ] {
        if usage.contains(flag) {
            raw |= native;
        }
    }
    raw
}

fn binding_layout(entry: gpu::BindingLayoutEntry) -> wgpu::BindGroupLayoutEntry {
    let mut visibility = wgpu::ShaderStages::empty();
    for (stage, native) in [
        (ShaderStages::VERTEX, wgpu::ShaderStages::VERTEX),
        (ShaderStages::FRAGMENT, wgpu::ShaderStages::FRAGMENT),
        (ShaderStages::COMPUTE, wgpu::ShaderStages::COMPUTE),
    ] {
        if entry.visibility.contains(stage) {
            visibility |= native;
        }
    }
    let ty = match entry.kind {
        gpu::BindingKind::Uniform => wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: entry.has_dynamic_offset,
            min_binding_size: None,
        },
        gpu::BindingKind::Storage { read_only } => wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: entry.has_dynamic_offset,
            min_binding_size: None,
        },
        gpu::BindingKind::Sampler => {
            wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)
        }
        gpu::BindingKind::ComparisonSampler => {
            wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison)
        }
        gpu::BindingKind::DepthTexture2D => wgpu::BindingType::Texture {
            view_dimension: wgpu::TextureViewDimension::D2,
            sample_type: wgpu::TextureSampleType::Depth,
            multisampled: false,
        },
        gpu::BindingKind::TextureCube => wgpu::BindingType::Texture {
            view_dimension: wgpu::TextureViewDimension::Cube,
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            multisampled: false,
        },
        gpu::BindingKind::Texture2DArray => wgpu::BindingType::Texture {
            view_dimension: wgpu::TextureViewDimension::D2Array,
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            multisampled: false,
        },
        kind => wgpu::BindingType::Texture {
            view_dimension: if kind == gpu::BindingKind::Texture2D {
                wgpu::TextureViewDimension::D2
            } else {
                wgpu::TextureViewDimension::D3
            },
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            multisampled: false,
        },
    };
    wgpu::BindGroupLayoutEntry {
        binding: entry.binding,
        visibility,
        ty,
        count: None,
    }
}

fn vertex_format(format: gpu::VertexFormat) -> wgpu::VertexFormat {
    match format {
        gpu::VertexFormat::Float32 => wgpu::VertexFormat::Float32,
        gpu::VertexFormat::Float32x2 => wgpu::VertexFormat::Float32x2,
        gpu::VertexFormat::Float32x3 => wgpu::VertexFormat::Float32x3,
        gpu::VertexFormat::Float32x4 => wgpu::VertexFormat::Float32x4,
        gpu::VertexFormat::Uint32 => wgpu::VertexFormat::Uint32,
        gpu::VertexFormat::Uint32x2 => wgpu::VertexFormat::Uint32x2,
    }
}

fn vertex_step_mode(step_mode: gpu::VertexStepMode) -> wgpu::VertexStepMode {
    match step_mode {
        gpu::VertexStepMode::Vertex => wgpu::VertexStepMode::Vertex,
        gpu::VertexStepMode::Instance => wgpu::VertexStepMode::Instance,
    }
}

fn extent([width, height, depth_or_array_layers]: [u32; 3]) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers,
    }
}

fn size_buffer_slice(buffer: &wgpu::Buffer, range: Range<u64>) -> Result<wgpu::BufferSlice<'_>> {
    ensure(
        range.start < range.end && range.end <= buffer.size(),
        "invalid graphics buffer range",
    )?;
    Ok(buffer.slice(range))
}

impl WgpuDevice {
    fn create_buffer_with_label(
        &self,
        label: Option<&str>,
        size: u64,
        usage: BufferUsage,
    ) -> Result<gfx::Buffer> {
        self.check()?;
        ensure(
            size > 0 && size <= self.limits.max_buffer_size && !usage.is_empty(),
            "invalid graphics buffer descriptor",
        )?;
        let raw = self.device.create_buffer(&wgpu::BufferDescriptor {
            label,
            size,
            usage: buffer_usage(usage),
            mapped_at_creation: false,
        });
        self.check()?;
        Ok(gfx::Buffer::new(self.id, raw))
    }

    fn create_texture_with_label(
        &self,
        label: Option<&str>,
        desc: gpu::TextureDesc,
    ) -> Result<gfx::Texture> {
        self.check()?;
        let limits = &self.limits;
        let (dimension, max_size, max_depth) = match desc.dimension {
            gfx::Dimension::D2 | gfx::Dimension::D2Array | gfx::Dimension::Cube => (
                wgpu::TextureDimension::D2,
                limits.max_texture_dimension_2d,
                limits.max_texture_array_layers,
            ),
            gfx::Dimension::D3 => (
                wgpu::TextureDimension::D3,
                limits.max_texture_dimension_3d,
                limits.max_texture_dimension_3d,
            ),
        };
        if desc.dimension == gfx::Dimension::Cube {
            ensure(
                desc.size[2] == 6 && desc.size[0] == desc.size[1],
                "cubemap texture must have 6 square layers",
            )?;
        }
        let [width, height, depth] = desc.size;
        ensure(
            width > 0
                && width <= max_size
                && height > 0
                && height <= max_size
                && depth > 0
                && depth <= max_depth,
            "invalid graphics texture dimensions",
        )?;
        ensure(
            desc.mip_levels > 0
                && desc.samples > 0
                && !desc.usage.is_empty()
                && self.supports_texture(desc.format, desc.usage),
            "unsupported graphics texture descriptor",
        )?;
        let raw = self.device.create_texture(&wgpu::TextureDescriptor {
            label,
            size: extent(desc.size),
            mip_level_count: desc.mip_levels,
            sample_count: desc.samples,
            dimension,
            format: format(desc.format),
            usage: texture_usage(desc.usage),
            view_formats: &[],
        });
        self.check()?;
        Ok(gfx::Texture::new(self.id, raw))
    }

    fn stage(&self, stage: gpu::ShaderStage<'_>) -> Result<(StageKey, ShaderKind)> {
        ensure(!stage.entry.is_empty(), "missing shader entry point")?;
        let module = stage.module.get::<WgpuShaderModule>(self.id)?;
        ensure(
            stage.constants.is_empty() || module.kind == ShaderKind::Wgsl,
            "offline shader constants must be specialized when building the shader",
        )?;
        let mut constants: Vec<_> = stage
            .constants
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_bits()))
            .collect();
        constants.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        ensure(
            constants.windows(2).all(|pair| pair[0].0 != pair[1].0),
            "duplicate shader compilation constant",
        )?;
        ensure(
            stage
                .constants
                .iter()
                .all(|(name, value)| !name.is_empty() && value.is_finite()),
            "invalid shader compilation constant",
        )?;
        Ok((
            StageKey {
                module_key: stage.module.resource_key(),
                module: module.raw.clone(),
                entry: stage.entry.to_owned(),
                constants,
            },
            module.kind,
        ))
    }

    fn legacy_shader_module(
        &self,
        shader: gfx::Shader,
        label: &str,
        source: gpu::ShaderSource<'_>,
        entry: &'static str,
    ) -> Result<gpu::ShaderModule> {
        if let Some(cached) = self.cache.borrow().legacy_shaders.get(&(shader, entry)) {
            return Ok(cached.clone());
        }
        let module = self.create_shader_module(&gpu::ShaderModuleDesc {
            label,
            source,
            entry,
            workgroup_size: [0; 3],
        })?;
        self.cache
            .borrow_mut()
            .legacy_shaders
            .insert((shader, entry), module.clone());
        Ok(module)
    }

    fn layouts(&self, layouts: &[gpu::BindGroupLayout]) -> Result<Vec<wgpu::BindGroupLayout>> {
        layouts
            .iter()
            .map(|layout| Ok(layout.get::<GroupLayout>(self.id)?.raw.clone()))
            .collect()
    }

    fn pipeline_layout(
        &self,
        label: &str,
        layouts: &[wgpu::BindGroupLayout],
    ) -> wgpu::PipelineLayout {
        if let Some(cached) = self.cache.borrow().pipeline_layouts.get(layouts) {
            return cached.clone();
        }
        let bind_group_layouts: Vec<_> = layouts.iter().map(Some).collect();
        let raw = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &bind_group_layouts,
                immediate_size: 0,
            });
        self.cache
            .borrow_mut()
            .pipeline_layouts
            .insert(layouts.to_vec(), raw.clone());
        raw
    }
}

fn compile_graphics(
    device: &wgpu::Device,
    key: &GraphicsKey,
    layout: &wgpu::PipelineLayout,
    label: &str,
) -> wgpu::RenderPipeline {
    let attributes: Vec<Vec<_>> = key
        .vertex_buffers
        .iter()
        .map(|(_, _, attributes)| {
            attributes
                .iter()
                .map(|attr| wgpu::VertexAttribute {
                    format: vertex_format(attr.format),
                    offset: attr.offset,
                    shader_location: attr.location,
                })
                .collect()
        })
        .collect();
    let buffers: Vec<_> = key
        .vertex_buffers
        .iter()
        .zip(&attributes)
        .map(|((stride, step_mode, _), attributes)| {
            Some(wgpu::VertexBufferLayout {
                array_stride: *stride,
                step_mode: vertex_step_mode(*step_mode),
                attributes,
            })
        })
        .collect();
    let targets: Vec<_> = key
        .colors
        .iter()
        .map(|color| {
            Some(wgpu::ColorTargetState {
                format: format(color.format),
                blend: match color.blend {
                    gfx::Blend::Replace => None,
                    gfx::Blend::Alpha => Some(wgpu::BlendState::ALPHA_BLENDING),
                    gfx::Blend::Additive => Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::SrcAlpha,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent::OVER,
                    }),
                    gfx::Blend::AdditiveRgb => Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Zero,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    gfx::Blend::Premultiply => Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                },
                write_mask: match color.blend {
                    gfx::Blend::AdditiveRgb => wgpu::ColorWrites::COLOR,
                    _ => wgpu::ColorWrites::ALL,
                },
            })
        })
        .collect();
    let vertex_constants = key.vertex.options();
    let fragment_constants = key
        .fragment
        .as_ref()
        .map(StageKey::options)
        .unwrap_or_default();
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &key.vertex.module,
            entry_point: Some(&key.vertex.entry),
            buffers: &buffers,
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &vertex_constants,
                ..Default::default()
            },
        },
        fragment: key.fragment.as_ref().map(|stage| wgpu::FragmentState {
            module: &stage.module,
            entry_point: Some(&stage.entry),
            targets: &targets,
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &fragment_constants,
                ..Default::default()
            },
        }),
        primitive: wgpu::PrimitiveState {
            topology: match key.topology {
                gfx::Topology::TriangleList => wgpu::PrimitiveTopology::TriangleList,
                gfx::Topology::TriangleStrip => wgpu::PrimitiveTopology::TriangleStrip,
            },
            cull_mode: match key.cull {
                gfx::CullMode::None => None,
                gfx::CullMode::Back => Some(wgpu::Face::Back),
                gfx::CullMode::Front => Some(wgpu::Face::Front),
            },
            ..Default::default()
        },
        depth_stencil: key.depth.map(|depth| {
            let map_compare = |cmp: gfx::DepthCompare| match cmp {
                gfx::DepthCompare::Never => wgpu::CompareFunction::Never,
                gfx::DepthCompare::Less => wgpu::CompareFunction::Less,
                gfx::DepthCompare::LessEqual => wgpu::CompareFunction::LessEqual,
                gfx::DepthCompare::Equal => wgpu::CompareFunction::Equal,
                gfx::DepthCompare::GreaterEqual => wgpu::CompareFunction::GreaterEqual,
                gfx::DepthCompare::Greater => wgpu::CompareFunction::Greater,
                gfx::DepthCompare::Always => wgpu::CompareFunction::Always,
            };
            let map_stencil_op = |op: gfx::StencilOp| match op {
                gfx::StencilOp::Keep => wgpu::StencilOperation::Keep,
                gfx::StencilOp::Zero => wgpu::StencilOperation::Zero,
                gfx::StencilOp::Replace => wgpu::StencilOperation::Replace,
            };
            let map_face = |face: gfx::StencilFaceState| wgpu::StencilFaceState {
                compare: map_compare(face.compare),
                fail_op: map_stencil_op(face.fail_op),
                depth_fail_op: map_stencil_op(face.depth_fail_op),
                pass_op: map_stencil_op(face.pass_op),
            };
            wgpu::DepthStencilState {
                format: format(depth.format),
                depth_write_enabled: Some(depth.write),
                depth_compare: Some(map_compare(depth.compare)),
                stencil: depth.stencil.map_or_else(Default::default, |s| wgpu::StencilState {
                    front: map_face(s.front),
                    back: map_face(s.back),
                    read_mask: s.read_mask,
                    write_mask: s.write_mask,
                }),
                bias: wgpu::DepthBiasState {
                    constant: depth.bias.constant,
                    slope_scale: depth.bias.slope_scale,
                    clamp: depth.bias.clamp,
                },
            }
        }),
        multisample: wgpu::MultisampleState {
            count: key.samples,
            ..Default::default()
        },
        multiview_mask: None,
        cache: None,
    })
}

impl WgpuDevice {
    fn request_graphics_pipeline(
        &self,
        desc: &gpu::GraphicsPipelineDesc<'_>,
        background: bool,
    ) -> Result<Option<gfx::GraphicsPipeline>> {
        self.check()?;
        let (vertex, vertex_kind) = self.stage(desc.vertex)?;
        let fragment = desc
            .fragment
            .map(|stage| self.stage(stage).map(|(key, _)| key))
            .transpose()?;
        let key = GraphicsKey {
            vertex,
            fragment,
            layouts: self.layouts(desc.layout)?,
            vertex_buffers: desc
                .vertex_buffers
                .iter()
                .map(|layout| (layout.stride, layout.step_mode, layout.attributes.to_vec()))
                .collect(),
            colors: desc.colors.to_vec(),
            depth: desc.depth,
            topology: desc.topology,
            cull: desc.cull,
            samples: desc.samples,
        };
        if let Some(pipeline) = self.cache.borrow().graphics.get(&key) {
            return Ok(Some(pipeline.clone()));
        }
        let layout = self.pipeline_layout(desc.label, &key.layouts);
        let raw = if background {
            let Some(raw) =
                self.cache
                    .borrow_mut()
                    .jobs
                    .prepare(&self.device, &key, &layout, desc.label)?
            else {
                return Ok(None);
            };
            raw
        } else {
            compile_graphics(&self.device, &key, &layout, desc.label)
        };
        self.check()?;
        let pipeline = gfx::GraphicsPipeline::new(
            self.id,
            GraphicsPipeline {
                raw,
                layouts: desc.layout.to_vec(),
                #[cfg(feature = "profiler")]
                topology: desc.topology,
            },
        );
        self.cache
            .borrow_mut()
            .graphics
            .insert(key, pipeline.clone());
        match vertex_kind {
            ShaderKind::Dxil => {
                log::info!(target: "falx::rhi", "DX12 PSO created from offline SM6 DXIL: {}", desc.label);
            }
            ShaderKind::Spirv => {
                log::info!(target: "falx::rhi", "Vulkan PSO created from offline SPIR-V: {}", desc.label);
            }
            ShaderKind::Wgsl => {}
        }
        Ok(Some(pipeline))
    }
}

impl gpu::Device for WgpuDevice {
    fn id(&self) -> gfx::DeviceId {
        self.id
    }

    fn capabilities(&self) -> gpu::Capabilities {
        let limits = &self.limits;
        let features = self.enabled_features;
        gpu::Capabilities {
            max_buffer_size: limits.max_buffer_size,
            max_texture_size_2d: limits.max_texture_dimension_2d,
            max_texture_size_3d: limits.max_texture_dimension_3d,
            max_bind_groups: limits.max_bind_groups,
            max_color_attachments: limits.max_color_attachments,
            max_color_attachment_bytes_per_sample: limits.max_color_attachment_bytes_per_sample,
            max_sampled_textures_per_shader_stage: limits.max_sampled_textures_per_shader_stage,
            min_uniform_buffer_offset_alignment: limits.min_uniform_buffer_offset_alignment.max(1),
            compressed_bc: features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC),
            compressed_astc: features.contains(wgpu::Features::TEXTURE_COMPRESSION_ASTC),
            load_op_dont_care: self.load_op_dont_care,
            transient_attachments: self.transient_attachments,
            is_tile_based: self.transient_attachments || cfg!(target_os = "android"),
            native_subpasses: false,
            framebuffer_fetch: false,
            rg11b10ufloat_renderable: features.contains(wgpu::Features::RG11B10UFLOAT_RENDERABLE),
        }
    }

    fn supports_texture(&self, value: gfx::Format, usage: TextureUsage) -> bool {
        if usage.contains(TextureUsage::TRANSIENT)
            && (!self.transient_attachments
                || usage != (TextureUsage::RENDER_ATTACHMENT | TextureUsage::TRANSIENT))
        {
            return false;
        }
        format(value)
            .guaranteed_format_features(self.enabled_features)
            .allowed_usages
            .contains(texture_usage(usage))
    }

    fn buffer(&self, size: u64, usage: BufferUsage) -> Result<gfx::Buffer> {
        self.create_buffer_with_label(None, size, usage)
    }

    fn labeled_buffer(&self, label: &str, size: u64, usage: BufferUsage) -> Result<gfx::Buffer> {
        self.create_buffer_with_label(Some(label), size, usage)
    }

    fn upload_buffer(&self, buffer: &gfx::Buffer, offset: u64, bytes: &[u8]) -> Result<()> {
        self.check()?;
        let buffer = buffer.get::<wgpu::Buffer>(self.id)?;
        ensure(
            buffer.usage().contains(wgpu::BufferUsages::COPY_DST)
                && offset.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
                && (bytes.len() as u64).is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
                && offset
                    .checked_add(bytes.len() as u64)
                    .is_some_and(|end| end <= buffer.size()),
            "invalid graphics buffer upload",
        )?;
        self.queue.write_buffer(buffer, offset, bytes);
        self.check()
    }

    fn texture(&self, desc: gpu::TextureDesc) -> Result<gfx::Texture> {
        self.create_texture_with_label(None, desc)
    }

    fn labeled_texture(&self, label: &str, desc: gpu::TextureDesc) -> Result<gfx::Texture> {
        self.create_texture_with_label(Some(label), desc)
    }

    fn view_as(&self, texture: &gfx::Texture, desc: gpu::ViewDesc) -> Result<gfx::TextureView> {
        self.check()?;
        let texture = texture.get::<wgpu::Texture>(self.id)?;
        let dimension = desc.dimension.map(|d| match d {
            gpu::ViewDimension::D2 => wgpu::TextureViewDimension::D2,
            gpu::ViewDimension::D2Array => wgpu::TextureViewDimension::D2Array,
            gpu::ViewDimension::D3 => wgpu::TextureViewDimension::D3,
            gpu::ViewDimension::Cube => wgpu::TextureViewDimension::Cube,
        });
        let raw = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension,
            base_mip_level: desc.base_mip,
            mip_level_count: desc.mip_count,
            base_array_layer: desc.base_layer,
            array_layer_count: desc.layer_count,
            aspect: match desc.aspect {
                gpu::TextureAspect::All => wgpu::TextureAspect::All,
                gpu::TextureAspect::Depth => wgpu::TextureAspect::DepthOnly,
            },
            ..Default::default()
        });
        self.check()?;
        Ok(gfx::TextureView::new(self.id, raw))
    }

    fn upload_texture(&self, texture: &gfx::Texture, rgba: &[u8]) -> Result<()> {
        self.check()?;
        let texture = texture.get::<wgpu::Texture>(self.id)?;
        let size = texture.size();
        let bytes = u64::from(size.width)
            * u64::from(size.height)
            * u64::from(size.depth_or_array_layers)
            * 4;
        ensure(
            matches!(
                texture.format(),
                wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb
            ) && texture.usage().contains(wgpu::TextureUsages::COPY_DST)
                && texture.sample_count() == 1
                && rgba.len() as u64 == bytes,
            "invalid RGBA texture upload",
        )?;
        self.queue.write_texture(
            texture.as_image_copy(),
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * 4),
                rows_per_image: Some(size.height),
            },
            size,
        );
        self.check()
    }

    fn upload_texture_mip(
        &self,
        texture: &gfx::Texture,
        mip_level: u32,
        array_layer: u32,
        width: u32,
        height: u32,
        bytes: &[u8],
    ) -> Result<()> {
        self.check()?;
        let texture = texture.get::<wgpu::Texture>(self.id)?;
        ensure(
            texture.usage().contains(wgpu::TextureUsages::COPY_DST)
                && texture.sample_count() == 1
                && mip_level < texture.mip_level_count()
                && array_layer < texture.depth_or_array_layers(),
            "invalid texture mip upload target",
        )?;
        let (bw, bh) = texture.format().block_dimensions();
        let bsize = texture
            .format()
            .block_copy_size(None)
            .ok_or_else(|| error("format cannot be uploaded directly"))?;
        let blocks_x = width.div_ceil(bw);
        let blocks_y = height.div_ceil(bh);
        let bytes_per_row = blocks_x * bsize;
        let expected = bytes_per_row as usize * blocks_y as usize;
        ensure(
            bytes.len() == expected,
            "texture mip upload byte length mismatch",
        )?;
        // Physical copy extent must be a multiple of block dimensions for compressed formats.
        let copy_w = blocks_x * bw;
        let copy_h = blocks_y * bh;
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: array_layer,
                },
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(blocks_y),
            },
            wgpu::Extent3d {
                width: copy_w,
                height: copy_h,
                depth_or_array_layers: 1,
            },
        );
        self.check()
    }

    fn sampler(&self) -> Result<gfx::Sampler> {
        self.sampler_with(gfx::SamplerDesc {
            address_u: gfx::AddressMode::ClampToEdge,
            address_v: gfx::AddressMode::ClampToEdge,
            address_w: gfx::AddressMode::ClampToEdge,
            mag_filter: gfx::FilterMode::Linear,
            min_filter: gfx::FilterMode::Linear,
            mipmap_filter: gfx::FilterMode::Nearest,
            compare: None,
            anisotropy: 1,
        })
    }

    fn sampler_with(&self, desc: gfx::SamplerDesc) -> Result<gfx::Sampler> {
        self.check()?;
        let addr = |m: gfx::AddressMode| match m {
            gfx::AddressMode::Repeat => wgpu::AddressMode::Repeat,
            gfx::AddressMode::ClampToEdge => wgpu::AddressMode::ClampToEdge,
            gfx::AddressMode::MirrorRepeat => wgpu::AddressMode::MirrorRepeat,
        };
        let filt = |f: gfx::FilterMode| match f {
            gfx::FilterMode::Nearest => wgpu::FilterMode::Nearest,
            gfx::FilterMode::Linear => wgpu::FilterMode::Linear,
        };
        let mip_filt = |f: gfx::FilterMode| match f {
            gfx::FilterMode::Nearest => wgpu::MipmapFilterMode::Nearest,
            gfx::FilterMode::Linear => wgpu::MipmapFilterMode::Linear,
        };
        let raw = self.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Falx sampler"),
            address_mode_u: addr(desc.address_u),
            address_mode_v: addr(desc.address_v),
            address_mode_w: addr(desc.address_w),
            mag_filter: filt(desc.mag_filter),
            min_filter: filt(desc.min_filter),
            mipmap_filter: mip_filt(desc.mipmap_filter),
            anisotropy_clamp: desc.anisotropy,
            compare: desc.compare.map(|c| match c {
                gfx::DepthCompare::Never => wgpu::CompareFunction::Never,
                gfx::DepthCompare::Less => wgpu::CompareFunction::Less,
                gfx::DepthCompare::LessEqual => wgpu::CompareFunction::LessEqual,
                gfx::DepthCompare::Equal => wgpu::CompareFunction::Equal,
                gfx::DepthCompare::GreaterEqual => wgpu::CompareFunction::GreaterEqual,
                gfx::DepthCompare::Greater => wgpu::CompareFunction::Greater,
                gfx::DepthCompare::Always => wgpu::CompareFunction::Always,
            }),
            ..Default::default()
        });
        self.check()?;
        Ok(gfx::Sampler::new(self.id, raw))
    }

    fn create_shader_module(
        &self,
        desc: &gpu::ShaderModuleDesc<'_>,
    ) -> Result<gpu::ShaderModule> {
        self.check()?;
        #[cfg(all(windows, feature = "pc-vulkan"))]
        ensure(
            matches!(
                (self.backend, desc.source),
                (wgpu::Backend::Dx12, gpu::ShaderSource::Dxil(_))
                    | (wgpu::Backend::Vulkan, gpu::ShaderSource::Spirv(_))
            ),
            "shader format does not match the selected graphics backend",
        )?;
        let [x, y, z] = desc.workgroup_size;
        #[cfg(not(target_arch = "wasm32"))]
        let passthrough = || wgpu::ShaderModuleDescriptorPassthrough {
            label: Some(desc.label),
            entry_points: Cow::Owned(vec![wgpu::PassthroughShaderEntryPoint {
                name: Cow::Borrowed(desc.entry),
                workgroup_size: (x, y, z),
            }]),
            ..Default::default()
        };
        #[cfg(target_arch = "wasm32")]
        let _ = (x, y, z);
        let (raw, kind) = match desc.source {
            #[cfg(target_arch = "wasm32")]
            gpu::ShaderSource::Wgsl(source) => (
                self.device
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some(desc.label),
                        source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(source)),
                    }),
                ShaderKind::Wgsl,
            ),
            #[cfg(windows)]
            gpu::ShaderSource::Dxil(code) => (
                // The offline builder verifies and specializes the shader against this layout.
                unsafe {
                    self.device.create_shader_module_passthrough(
                        wgpu::ShaderModuleDescriptorPassthrough {
                            dxil: Some(Cow::Borrowed(code.bytes())),
                            ..passthrough()
                        },
                    )
                },
                ShaderKind::Dxil,
            ),
            #[cfg(any(target_os = "android", all(windows, feature = "pc-vulkan")))]
            gpu::ShaderSource::Spirv(code) => (
                // The offline builder verifies and specializes the shader against this layout.
                unsafe {
                    self.device.create_shader_module_passthrough(
                        wgpu::ShaderModuleDescriptorPassthrough {
                            spirv: Some(Cow::Borrowed(code.words())),
                            ..passthrough()
                        },
                    )
                },
                ShaderKind::Spirv,
            ),
            _ => {
                return Err(error(
                    "shader format does not match the selected graphics backend",
                ));
            }
        };
        self.check()?;
        Ok(gpu::ShaderModule::new(
            self.id,
            WgpuShaderModule { raw, kind },
        ))
    }

    fn bind_group_layout(
        &self,
        entries: &[gpu::BindingLayoutEntry],
    ) -> Result<gpu::BindGroupLayout> {
        self.check()?;
        let mut entries = entries.to_vec();
        entries.sort_unstable_by_key(|entry| entry.binding);
        ensure(
            entries
                .windows(2)
                .all(|pair| pair[0].binding != pair[1].binding)
                && entries.iter().all(|entry| {
                    !entry.visibility.is_empty()
                        && (!entry.has_dynamic_offset
                            || matches!(
                                entry.kind,
                                gpu::BindingKind::Uniform | gpu::BindingKind::Storage { .. }
                            ))
                }),
            "invalid bind group layout",
        )?;
        if let Some(layout) = self.cache.borrow().layouts.get(&entries) {
            return Ok(layout.clone());
        }
        let bindings: Vec<_> = entries.iter().copied().map(binding_layout).collect();
        let raw = self
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries: &bindings,
            });
        self.check()?;
        let layout = gpu::BindGroupLayout::new(
            self.id,
            GroupLayout {
                raw,
                entries: entries.clone(),
            },
        );
        self.cache
            .borrow_mut()
            .layouts
            .insert(entries, layout.clone());
        Ok(layout)
    }

    fn bind_group(
        &self,
        layout: &gpu::BindGroupLayout,
        entries: &[gpu::BindingEntry<'_>],
    ) -> Result<gfx::Bindings> {
        self.check()?;
        let layout = layout.get::<GroupLayout>(self.id)?;
        ensure(
            entries.len() == layout.entries.len(),
            "wrong graphics binding count",
        )?;
        let mut entries: Vec<_> = entries
            .iter()
            .map(|entry| {
                let resource = match entry.resource {
                    gpu::Binding::Buffer(buffer) => {
                        buffer.get::<wgpu::Buffer>(self.id)?.as_entire_binding()
                    }
                    gpu::Binding::BufferSlice {
                        buffer,
                        offset,
                        size,
                    } => {
                        let raw = buffer.get::<wgpu::Buffer>(self.id)?;
                        let bound_size = match size {
                            Some(len) => {
                                ensure(
                                    len > 0
                                        && offset
                                            .checked_add(len)
                                            .is_some_and(|end| end <= raw.size()),
                                    "invalid graphics buffer binding slice",
                                )?;
                                std::num::NonZeroU64::new(len)
                            }
                            None => {
                                ensure(
                                    offset < raw.size(),
                                    "invalid graphics buffer binding offset",
                                )?;
                                None
                            }
                        };
                        wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: raw,
                            offset,
                            size: bound_size,
                        })
                    }
                    gpu::Binding::Texture(view) => {
                        wgpu::BindingResource::TextureView(view.get(self.id)?)
                    }
                    gpu::Binding::Sampler(sampler) => {
                        wgpu::BindingResource::Sampler(sampler.get(self.id)?)
                    }
                };
                Ok(wgpu::BindGroupEntry {
                    binding: entry.binding,
                    resource,
                })
            })
            .collect::<Result<_>>()?;
        entries.sort_unstable_by_key(|entry| entry.binding);
        ensure(
            entries
                .iter()
                .zip(&layout.entries)
                .all(|(entry, slot)| entry.binding == slot.binding),
            "bind group entries do not match the layout",
        )?;
        let raw = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout.raw,
            entries: &entries,
        });
        self.check()?;
        Ok(gfx::Bindings::new(self.id, raw))
    }

    fn graphics_pipeline(
        &self,
        desc: &gpu::GraphicsPipelineDesc<'_>,
    ) -> Result<gfx::GraphicsPipeline> {
        self.request_graphics_pipeline(desc, false)?
            .ok_or_else(|| Error("synchronous pipeline missing".into()))
    }

    fn prepare_graphics_pipeline(
        &self,
        desc: &gpu::GraphicsPipelineDesc<'_>,
    ) -> Result<Option<gfx::GraphicsPipeline>> {
        self.request_graphics_pipeline(desc, true)
    }

    fn compute_pipeline(
        &self,
        desc: &gpu::ComputePipelineDesc<'_>,
    ) -> Result<gpu::ComputePipeline> {
        self.check()?;
        ensure(
            desc.workgroup_size.into_iter().all(|size| size > 0),
            "invalid compute workgroup size",
        )?;
        let (shader, _) = self.stage(desc.shader)?;
        let key = ComputeKey {
            shader,
            layouts: self.layouts(desc.layout)?,
        };
        if let Some(pipeline) = self.cache.borrow().compute.get(&key) {
            return Ok(pipeline.clone());
        }
        let layout = self.pipeline_layout(desc.label, &key.layouts);
        let constants = key.shader.options();
        let raw = self
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(desc.label),
                layout: Some(&layout),
                module: &key.shader.module,
                entry_point: Some(&key.shader.entry),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &constants,
                    ..Default::default()
                },
                cache: None,
            });
        self.check()?;
        let pipeline = gpu::ComputePipeline::new(self.id, raw);
        self.cache
            .borrow_mut()
            .compute
            .insert(key, pipeline.clone());
        Ok(pipeline)
    }

    fn clear_pipeline_cache(&self) {
        let mut cache = self.cache.borrow_mut();
        cache.jobs.clear();
        cache.graphics.clear();
        cache.compute.clear();
    }

    fn queue(&self) -> &dyn gpu::Queue {
        self
    }

    fn surface(&mut self) -> &mut dyn gpu::Surface {
        self
    }

    fn read_rgba<'a>(&'a self, texture: &'a gfx::Texture) -> gfx::Readback<'a> {
        Box::pin(async move {
            let raw = texture.get::<wgpu::Texture>(self.id)?;
            let size = raw.size();
            ensure(
                raw.format() == wgpu::TextureFormat::Rgba8Unorm
                    && size.depth_or_array_layers == 1
                    && raw.usage().contains(wgpu::TextureUsages::COPY_SRC),
                "readback requires a copyable 2D RGBA8 texture",
            )?;
            let row = size.width * 4;
            let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
            let len = u64::from(padded) * u64::from(size.height);
            let buffer = self.buffer(len, BufferUsage::COPY_DST | BufferUsage::MAP_READ)?;
            let mut encoder = self.encoder();
            encoder.copy_texture_to_buffer(
                texture,
                &buffer,
                gpu::TextureCopy {
                    origin: [0; 3],
                    extent: [size.width, size.height, 1],
                    mip_level: 0,
                    offset: 0,
                    bytes_per_row: padded,
                    rows_per_image: size.height,
                },
            );
            let submission = self.submit(vec![encoder.finish()])?;
            let bytes = self.read_buffer(&buffer, 0..len, submission).await?;
            Ok(bytes
                .chunks_exact(padded as usize)
                .flat_map(|chunk| chunk[..row as usize].iter().copied())
                .collect())
        })
    }

    fn read_buffer<'a>(
        &'a self,
        buffer: &'a gfx::Buffer,
        range: Range<u64>,
        submission: gpu::SubmissionId,
    ) -> gfx::Readback<'a> {
        Box::pin(async move {
            self.check()?;
            let serial = self.submitted_serial(submission)?;
            let buffer = buffer.get::<wgpu::Buffer>(self.id)?;
            ensure(
                buffer.usage().contains(wgpu::BufferUsages::MAP_READ)
                    && range.start.is_multiple_of(wgpu::MAP_ALIGNMENT)
                    && range
                        .end
                        .saturating_sub(range.start)
                        .is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT),
                "invalid graphics buffer readback",
            )?;
            let slice = size_buffer_slice(buffer, range)?;
            let result = Arc::new(Mutex::new((None, None::<std::task::Waker>)));
            let signal = Arc::clone(&result);
            slice.map_async(wgpu::MapMode::Read, move |mapped| {
                let waker = {
                    let mut state = signal.lock().unwrap();
                    state.0 = Some(mapped);
                    state.1.take()
                };
                if let Some(waker) = waker {
                    waker.wake();
                }
            });
            #[cfg(not(target_arch = "wasm32"))]
            self.poll_submission(serial)?;
            #[cfg(target_arch = "wasm32")]
            let _ = serial;
            std::future::poll_fn(|cx| {
                let mut state = result.lock().unwrap();
                match state.0.take() {
                    Some(result) => Poll::Ready(result),
                    None => {
                        state.1 = Some(cx.waker().clone());
                        Poll::Pending
                    }
                }
            })
            .await
            .map_err(error)?;
            let bytes = slice.get_mapped_range().map_err(error)?.to_vec();
            buffer.unmap();
            self.check()?;
            Ok(bytes)
        })
    }

    #[cfg(feature = "profiler")]
    fn poll_profiler_gpu(&self) {
        if self.failure.lock().unwrap().is_some() {
            self.gpu_profiler.borrow_mut().reset_on_device_loss();
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = self.device.poll(wgpu::PollType::Poll);
        self.gpu_profiler.borrow_mut().poll_completed();
    }

    #[cfg(feature = "profiler")]
    fn last_submission_rendering_counts(&self) -> crate::profiler::RenderingFrameCounts {
        self.gpu_profiler.borrow().last_counts
    }

    #[cfg(feature = "profiler")]
    fn last_submission_has_gpu_query(&self) -> bool {
        self.gpu_profiler.borrow().last_has_gpu_query
    }

    #[cfg(feature = "profiler")]
    fn timestamp_query_supported(&self) -> bool {
        self.gpu_profiler.borrow().timestamp_query
    }

    #[cfg(feature = "profiler")]
    fn timestamp_period_ns(&self) -> f32 {
        self.gpu_profiler.borrow().timestamp_period_ns
    }
}

fn store(operation: gpu::StoreOp) -> wgpu::StoreOp {
    match operation {
        gpu::StoreOp::Store => wgpu::StoreOp::Store,
        gpu::StoreOp::Discard => wgpu::StoreOp::Discard,
    }
}

fn copy_texture(texture: &wgpu::Texture, copy: gpu::TextureCopy) -> wgpu::TexelCopyTextureInfo<'_> {
    let [x, y, z] = copy.origin;
    wgpu::TexelCopyTextureInfo {
        texture,
        mip_level: copy.mip_level,
        origin: wgpu::Origin3d { x, y, z },
        aspect: wgpu::TextureAspect::All,
    }
}

fn copy_buffer(buffer: &wgpu::Buffer, copy: gpu::TextureCopy) -> wgpu::TexelCopyBufferInfo<'_> {
    wgpu::TexelCopyBufferInfo {
        buffer,
        layout: wgpu::TexelCopyBufferLayout {
            offset: copy.offset,
            bytes_per_row: Some(copy.bytes_per_row),
            rows_per_image: Some(copy.rows_per_image),
        },
    }
}

impl WgpuDevice {
    fn record_render_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        label: &str,
        colors: &[gpu::RecordedColor],
        depth: Option<&gpu::RecordedDepth>,
        commands: &[gpu::RenderCommand],
        #[cfg(feature = "profiler")] timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
        #[cfg(feature = "profiler")] counts: &mut crate::profiler::RenderingFrameCounts,
    ) -> Result<()> {
        let colors: Vec<_> = colors
            .iter()
            .map(|attachment| {
                let view = attachment.view.get(self.id)?;
                let resolve_target = attachment
                    .resolve
                    .as_ref()
                    .map(|resolve| resolve.get(self.id))
                    .transpose()?;
                let load = match attachment.load {
                    gpu::LoadOp::Load => wgpu::LoadOp::Load,
                    gpu::LoadOp::Clear(color) => {
                        let [r, g, b, a] = color.map(f64::from);
                        wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a })
                    }
                    gpu::LoadOp::DontCare => {
                        if self.load_op_dont_care {
                            // SAFETY: RenderGraph guarantees DontCare is only emitted for
                            // full-target overwrites or discarded transient attachments.
                            wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() })
                        } else {
                            wgpu::LoadOp::Load
                        }
                    }
                };
                Ok(Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target,
                    ops: wgpu::Operations {
                        load,
                        store: store(attachment.store),
                    },
                }))
            })
            .collect::<Result<_>>()?;
        let depth = depth
            .map(|attachment| {
                Ok::<_, Error>(wgpu::RenderPassDepthStencilAttachment {
                    view: attachment.view.get(self.id)?,
                    depth_ops: attachment.ops.map(|(load, op)| wgpu::Operations {
                        load: match load {
                            gpu::LoadOp::Load => wgpu::LoadOp::Load,
                            gpu::LoadOp::Clear(depth) => wgpu::LoadOp::Clear(depth),
                            gpu::LoadOp::DontCare => {
                                if self.load_op_dont_care {
                                    // SAFETY: RenderGraph guarantees DontCare is only emitted for
                                    // full-target overwrites or discarded transient attachments.
                                    wgpu::LoadOp::DontCare(unsafe {
                                        wgpu::LoadOpDontCare::enabled()
                                    })
                                } else {
                                    wgpu::LoadOp::Load
                                }
                            }
                        },
                        store: store(op),
                    }),
                    stencil_ops: attachment.stencil_ops.map(|(load, op)| wgpu::Operations {
                        load: match load {
                            gpu::LoadOp::Load => wgpu::LoadOp::Load,
                            gpu::LoadOp::Clear(value) => wgpu::LoadOp::Clear(value),
                            gpu::LoadOp::DontCare => {
                                if self.load_op_dont_care {
                                    // SAFETY: RenderGraph guarantees DontCare is only emitted for
                                    // full-target overwrites or discarded transient attachments.
                                    wgpu::LoadOp::DontCare(unsafe {
                                        wgpu::LoadOpDontCare::enabled()
                                    })
                                } else {
                                    wgpu::LoadOp::Load
                                }
                            }
                        },
                        store: store(op),
                    }),
                })
            })
            .transpose()?;
        #[cfg(feature = "profiler")]
        {
            counts.render_passes = counts.render_passes.saturating_add(1);
        }
        #[cfg(feature = "profiler")]
        let mut active_topology = gfx::Topology::TriangleList;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &colors,
            depth_stencil_attachment: depth,
            #[cfg(feature = "profiler")]
            timestamp_writes,
            ..Default::default()
        });
        for command in commands {
            match command {
                #[cfg(feature = "profiler")]
                gpu::RenderCommand::BeginGroup(name) => pass.push_debug_group(name),
                #[cfg(feature = "profiler")]
                gpu::RenderCommand::EndGroup => pass.pop_debug_group(),
                gpu::RenderCommand::Pipeline(pipeline) => {
                    let gp = pipeline.get::<GraphicsPipeline>(self.id)?;
                    #[cfg(feature = "profiler")]
                    {
                        active_topology = gp.topology;
                    }
                    pass.set_pipeline(&gp.raw)
                }
                gpu::RenderCommand::Binding(index, bindings, offsets) => {
                    let align = self.limits.min_uniform_buffer_offset_alignment.max(1);
                    let offsets = offsets.as_slice();
                    ensure(
                        offsets.iter().all(|offset| offset.is_multiple_of(align)),
                        "unaligned dynamic uniform buffer offset",
                    )?;
                    pass.set_bind_group(*index, bindings.get::<wgpu::BindGroup>(self.id)?, offsets)
                }
                gpu::RenderCommand::VertexBuffer(slot, buffer, range) => pass.set_vertex_buffer(
                    *slot,
                    size_buffer_slice(buffer.get(self.id)?, range.clone())?,
                ),
                gpu::RenderCommand::IndexBuffer(buffer, range, format) => pass.set_index_buffer(
                    size_buffer_slice(buffer.get(self.id)?, range.clone())?,
                    match format {
                        gpu::IndexFormat::U16 => wgpu::IndexFormat::Uint16,
                        gpu::IndexFormat::U32 => wgpu::IndexFormat::Uint32,
                    },
                ),
                gpu::RenderCommand::Viewport([x, y, width, height]) => {
                    pass.set_viewport(*x as f32, *y as f32, *width as f32, *height as f32, 0., 1.)
                }
                gpu::RenderCommand::Scissor([x, y, width, height]) => {
                    pass.set_scissor_rect(*x, *y, *width, *height)
                }
                gpu::RenderCommand::StencilRef(reference) => pass.set_stencil_reference(*reference),
                gpu::RenderCommand::Draw(vertices, instances) => {
                    #[cfg(feature = "profiler")]
                    {
                        let v_count = vertices.end.saturating_sub(vertices.start);
                        let i_count = instances.end.saturating_sub(instances.start);
                        counts.draw_calls = counts.draw_calls.saturating_add(1);
                        counts.triangles = counts.triangles.saturating_add(
                            gpu::submitted_triangles(active_topology, v_count, i_count),
                        );
                    }
                    pass.draw(vertices.clone(), instances.clone())
                }
                gpu::RenderCommand::DrawIndexed(indices, base_vertex, instances) => {
                    #[cfg(feature = "profiler")]
                    {
                        let idx_count = indices.end.saturating_sub(indices.start);
                        let i_count = instances.end.saturating_sub(instances.start);
                        counts.draw_calls = counts.draw_calls.saturating_add(1);
                        counts.triangles = counts.triangles.saturating_add(
                            gpu::submitted_triangles(active_topology, idx_count, i_count),
                        );
                    }
                    pass.draw_indexed(indices.clone(), *base_vertex, instances.clone())
                }
            }
        }
        Ok(())
    }

    fn encode(
        &self,
        command_buffer: gpu::CommandBuffer,
        #[cfg(feature = "profiler")] query_set: Option<&wgpu::QuerySet>,
        #[cfg(feature = "profiler")] next_query: &mut u32,
        #[cfg(feature = "profiler")] recorded_passes: &mut Vec<RecordedGpuPass>,
        #[cfg(feature = "profiler")] total_passes: &mut u32,
        #[cfg(feature = "profiler")] counts: &mut crate::profiler::RenderingFrameCounts,
    ) -> Result<wgpu::CommandBuffer> {
        let commands = command_buffer.into_commands(self.id)?;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Falx commands"),
            });
        for command in &commands {
            match command {
                #[cfg(feature = "profiler")]
                gpu::Command::PushDebugGroup(name) => encoder.push_debug_group(name),
                #[cfg(feature = "profiler")]
                gpu::Command::PopDebugGroup => encoder.pop_debug_group(),
                gpu::Command::Render {
                    label,
                    colors,
                    depth,
                    commands,
                    #[cfg(feature = "profiler")]
                    profile_meta,
                } => {
                    #[cfg(feature = "profiler")]
                    let ts = {
                        *total_passes = total_passes.saturating_add(1);
                        if let Some(qs) = query_set
                            && *next_query + 2 <= MAX_QUERIES_PER_FRAME
                        {
                            let b = *next_query;
                            let e = b + 1;
                            *next_query += 2;
                            let (group, members) = profile_meta
                                .as_ref()
                                .map(|m| (m.group.clone(), m.member_passes.clone()))
                                .unwrap_or_default();
                            recorded_passes.push(RecordedGpuPass {
                                label: label.clone(),
                                group,
                                member_passes: members,
                                work_kind: crate::profiler::GpuWorkKind::Graphics,
                                begin_query: b,
                                end_query: e,
                            });
                            Some(wgpu::RenderPassTimestampWrites {
                                query_set: qs,
                                beginning_of_pass_write_index: Some(b),
                                end_of_pass_write_index: Some(e),
                            })
                        } else {
                            None
                        }
                    };
                    self.record_render_pass(
                        &mut encoder,
                        label,
                        colors,
                        depth.as_ref(),
                        commands,
                        #[cfg(feature = "profiler")]
                        ts,
                        #[cfg(feature = "profiler")]
                        counts,
                    )?
                }
                gpu::Command::Compute {
                    label,
                    commands,
                    #[cfg(feature = "profiler")]
                    profile_meta,
                } => {
                    #[cfg(feature = "profiler")]
                    let ts = {
                        *total_passes = total_passes.saturating_add(1);
                        if let Some(qs) = query_set
                            && *next_query + 2 <= MAX_QUERIES_PER_FRAME
                        {
                            let b = *next_query;
                            let e = b + 1;
                            *next_query += 2;
                            let (group, members) = profile_meta
                                .as_ref()
                                .map(|m| (m.group.clone(), m.member_passes.clone()))
                                .unwrap_or_default();
                            recorded_passes.push(RecordedGpuPass {
                                label: label.clone(),
                                group,
                                member_passes: members,
                                work_kind: crate::profiler::GpuWorkKind::Compute,
                                begin_query: b,
                                end_query: e,
                            });
                            Some(wgpu::ComputePassTimestampWrites {
                                query_set: qs,
                                beginning_of_pass_write_index: Some(b),
                                end_of_pass_write_index: Some(e),
                            })
                        } else {
                            None
                        }
                    };
                    #[cfg(not(feature = "profiler"))]
                    let ts = None;
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some(label),
                        timestamp_writes: ts,
                    });
                    for command in commands {
                        match command {
                            #[cfg(feature = "profiler")]
                            gpu::ComputeCommand::BeginGroup(name) => pass.push_debug_group(name),
                            #[cfg(feature = "profiler")]
                            gpu::ComputeCommand::EndGroup => pass.pop_debug_group(),
                            gpu::ComputeCommand::Pipeline(pipeline) => {
                                pass.set_pipeline(pipeline.get(self.id)?)
                            }
                            gpu::ComputeCommand::Binding(index, group) => pass.set_bind_group(
                                *index,
                                group.get::<wgpu::BindGroup>(self.id)?,
                                &[],
                            ),
                            gpu::ComputeCommand::Dispatch([x, y, z]) => {
                                #[cfg(feature = "profiler")]
                                {
                                    counts.dispatches = counts.dispatches.saturating_add(1);
                                }
                                pass.dispatch_workgroups(*x, *y, *z)
                            }
                        }
                    }
                }
                gpu::Command::CopyBuffer {
                    source,
                    source_offset,
                    destination,
                    destination_offset,
                    size,
                } => {
                    let source = source.get::<wgpu::Buffer>(self.id)?;
                    let destination = destination.get::<wgpu::Buffer>(self.id)?;
                    ensure(
                        source != destination
                            && source_offset.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
                            && destination_offset.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
                            && size.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
                            && source_offset
                                .checked_add(*size)
                                .is_some_and(|end| end <= source.size())
                            && destination_offset
                                .checked_add(*size)
                                .is_some_and(|end| end <= destination.size()),
                        "invalid graphics buffer copy",
                    )?;
                    encoder.copy_buffer_to_buffer(
                        source,
                        *source_offset,
                        destination,
                        *destination_offset,
                        *size,
                    );
                }
                gpu::Command::CopyTextureToBuffer {
                    source,
                    destination,
                    copy,
                } => encoder.copy_texture_to_buffer(
                    copy_texture(source.get(self.id)?, *copy),
                    copy_buffer(destination.get(self.id)?, *copy),
                    extent(copy.extent),
                ),
                gpu::Command::CopyBufferToTexture {
                    source,
                    destination,
                    copy,
                } => encoder.copy_buffer_to_texture(
                    copy_buffer(source.get(self.id)?, *copy),
                    copy_texture(destination.get(self.id)?, *copy),
                    extent(copy.extent),
                ),
            }
        }
        let result = encoder.finish();
        self.check()?;
        Ok(result)
    }

    fn submitted_serial(&self, submission: gpu::SubmissionId) -> Result<u64> {
        let serial = submission.serial(self.id)?;
        ensure(
            serial > 0 && serial <= self.timeline.last.get(),
            "unknown graphics submission",
        )?;
        Ok(serial)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn poll_submission(&self, serial: u64) -> Result<()> {
        let index = self
            .timeline
            .pending
            .borrow()
            .iter()
            .find(|(id, _)| *id == serial)
            .map(|(_, index)| index.clone());
        let wait = match index {
            Some(index) => wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: None,
            },
            None => wgpu::PollType::Poll,
        };
        self.device.poll(wait).map_err(error)?;
        self.check()
    }
}

impl gpu::Queue for WgpuDevice {
    fn submit(&self, batch: Vec<gpu::CommandBuffer>) -> Result<gpu::SubmissionId> {
        self.check()?;
        #[cfg(feature = "profiler")]
        let (
            counts,
            profile_frame_id,
            slot_idx,
            next_query,
            recorded_passes,
            total_passes,
            commands,
        ) = {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "RHI::Encode");
            let mut counts = crate::profiler::RenderingFrameCounts::default();
            let profile_frame_id = batch.iter().find_map(|cb| cb.profile_frame_id());
            let mut next_query = 0_u32;
            let mut recorded_passes = Vec::new();
            let mut total_passes = 0_u32;
            let gp = self.gpu_profiler.borrow();
            let slot_idx = if gp.timestamp_query && profile_frame_id.is_some() {
                gp.acquire_idle_slot()
            } else {
                None
            };
            let query_set = slot_idx.map(|i| &gp.slots[i].query_set);
            let mut commands: Vec<_> = batch
                .into_iter()
                .map(|cb| {
                    self.encode(
                        cb,
                        query_set,
                        &mut next_query,
                        &mut recorded_passes,
                        &mut total_passes,
                        &mut counts,
                    )
                })
                .collect::<Result<_>>()?;
            if let Some(idx) = slot_idx
                && next_query >= 2
            {
                let slot = &gp.slots[idx];
                let mut resolve_enc =
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("FalxGpuProfResolve"),
                        });
                resolve_enc.resolve_query_set(&slot.query_set, 0..next_query, &slot.resolve_buf, 0);
                resolve_enc.copy_buffer_to_buffer(
                    &slot.resolve_buf,
                    0,
                    &slot.staging_buf,
                    0,
                    u64::from(next_query) * 8,
                );
                commands.push(resolve_enc.finish());
            }
            (
                counts,
                profile_frame_id,
                slot_idx,
                next_query,
                recorded_passes,
                total_passes,
                commands,
            )
        };
        #[cfg(not(feature = "profiler"))]
        let commands: Vec<_> = batch
            .into_iter()
            .map(|commands| self.encode(commands))
            .collect::<Result<_>>()?;

        let serial = self
            .timeline
            .last
            .get()
            .checked_add(1)
            .ok_or_else(|| error("GPU submission timeline exhausted"))?;
        let index = {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "RHI::Submit");
            self.queue.submit(commands)
        };
        self.timeline.last.set(serial);
        #[cfg(feature = "profiler")]
        {
            let mut gp = self.gpu_profiler.borrow_mut();
            gp.last_counts = counts;
            let has_query = if let (Some(idx), Some(fid)) = (slot_idx, profile_frame_id)
                && next_query >= 2
            {
                let byte_len = u64::from(next_query) * 8;
                let mapped = Arc::new(Mutex::new(None));
                let mapped_cb = Arc::clone(&mapped);
                let slot = &mut gp.slots[idx];
                slot.staging_buf
                    .slice(..byte_len)
                    .map_async(wgpu::MapMode::Read, move |res| {
                        *mapped_cb.lock().unwrap() = Some(res);
                    });
                slot.in_flight = Some(InFlightGpuQuery {
                    session_id: crate::profiler::active_session_id(),
                    frame_id: fid,
                    submission_id: serial,
                    cpu_submit_ns: crate::profiler::now_ns(),
                    query_count: next_query,
                    total_passes,
                    passes: recorded_passes,
                    mapped,
                });
                true
            } else {
                false
            };
            gp.last_has_gpu_query = has_query;
            if let Some(fid) = profile_frame_id {
                crate::profiler::record_rendering_frame_counts(fid, counts);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let completed = self.timeline.signal.completed.load(Ordering::Acquire);
            let mut pending = self.timeline.pending.borrow_mut();
            while pending.front().is_some_and(|(id, _)| *id <= completed) {
                pending.pop_front();
            }
            pending.push_back((serial, index));
        }
        #[cfg(target_arch = "wasm32")]
        let _ = index;
        let signal = self.timeline.signal();
        self.queue.on_submitted_work_done(move || {
            signal.completed.fetch_max(serial, Ordering::Release);
            signal.wake();
        });
        Ok(gpu::SubmissionId::new(self.id, serial))
    }

    fn is_complete(&self, submission: gpu::SubmissionId) -> Result<bool> {
        let serial = self.submitted_serial(submission)?;
        #[cfg(not(target_arch = "wasm32"))]
        self.device.poll(wgpu::PollType::Poll).map_err(error)?;
        self.check()?;
        Ok(self.timeline.signal.completed.load(Ordering::Acquire) >= serial)
    }

    fn wait(
        &self,
        submission: gpu::SubmissionId,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + '_>> {
        Box::pin(async move {
            let serial = self.submitted_serial(submission)?;
            #[cfg(not(target_arch = "wasm32"))]
            self.poll_submission(serial)?;
            std::future::poll_fn(|cx| {
                let signal = &self.timeline.signal;
                let mut waiters = signal.waiters.lock().unwrap();
                if let Err(error) = self.check() {
                    return Poll::Ready(Err(error));
                }
                if signal.completed.load(Ordering::Acquire) >= serial {
                    return Poll::Ready(Ok(()));
                }
                if !waiters.iter().any(|waker| waker.will_wake(cx.waker())) {
                    waiters.push(cx.waker().clone());
                }
                Poll::Pending
            })
            .await
        })
    }
}

impl gpu::Surface for WgpuDevice {
    fn format(&self) -> Result<gfx::Format> {
        let surface = self
            .surface
            .as_ref()
            .ok_or_else(|| error("missing presentation surface"))?;
        surface_format(surface.config.format)
    }

    fn acquire(&mut self, width: u32, height: u32) -> Result<Option<gfx::FrameTarget>> {
        self.check()?;
        #[cfg(not(target_arch = "wasm32"))]
        self.device.poll(wgpu::PollType::Poll).map_err(error)?;
        let pending =
            self.timeline.last.get() - self.timeline.signal.completed.load(Ordering::Acquire);
        if width == 0 || height == 0 || pending >= gpu::MAX_ACTIVE_FRAMES as u64 {
            return Ok(None);
        }
        let limit = self.limits.max_texture_dimension_2d;
        let size = [width.min(limit), height.min(limit)];
        let surface = self
            .surface
            .as_mut()
            .ok_or_else(|| error("missing presentation surface"))?;
        if surface.size != Some(size) {
            #[cfg(not(target_arch = "wasm32"))]
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .map_err(error)?;
            surface.config.width = size[0];
            surface.config.height = size[1];
            surface.raw.configure(&self.device, &surface.config);
            surface.size = Some(size);
        }
        use wgpu::CurrentSurfaceTexture::*;
        let texture = match surface.raw.get_current_texture() {
            Success(texture) => texture,
            Suboptimal(texture) => {
                surface.size = None;
                texture
            }
            Timeout | Occluded => return Ok(None),
            Outdated => {
                surface.size = None;
                return Ok(None);
            }
            Lost => return Err(error("graphics surface lost")),
            Validation => return Err(error("graphics surface validation failed")),
        };
        let view = texture.texture.create_view(&Default::default());
        Ok(Some(gfx::FrameTarget {
            image: gfx::SurfaceImage::new(self.id, texture),
            color: gfx::TextureView::new(self.id, view),
            format: surface_format(surface.config.format)?,
            size,
        }))
    }

    fn present(&mut self, image: gfx::SurfaceImage) -> Result<()> {
        self.check()?;
        let image = image.into_raw::<wgpu::SurfaceTexture>(self.id)?;
        self.queue.present(image);
        self.check()
    }

    fn supported_present_modes(&self) -> Vec<gpu::PresentMode> {
        self.surface
            .as_ref()
            .map_or_else(|| vec![gpu::PresentMode::VSync], |s| s.supported_present_modes.clone())
    }

    fn present_mode(&self) -> gpu::PresentMode {
        self.surface
            .as_ref()
            .map_or(gpu::PresentMode::VSync, |s| s.present_mode)
    }

    fn set_present_mode(&mut self, mode: gpu::PresentMode) -> Result<gpu::PresentMode> {
        self.check()?;
        let surface = self
            .surface
            .as_mut()
            .ok_or_else(|| error("missing presentation surface"))?;
        let resolved = mode.resolve_supported(&surface.supported_present_modes);
        if surface.present_mode != resolved {
            surface.present_mode = resolved;
            surface.config.present_mode = super::to_wgpu_present_mode(resolved);
            // Force safe wait_indefinitely() + reconfigure on next acquire().
            surface.size = None;
        }
        Ok(resolved)
    }
}

impl gfx::Device for WgpuDevice {
    fn create_buffer(&self, size: u64) -> Result<gfx::Buffer> {
        ensure(size.is_multiple_of(4), "invalid vertex buffer size")?;
        self.buffer(size, BufferUsage::VERTEX | BufferUsage::COPY_DST)
    }

    fn write_buffer(&self, buffer: &gfx::Buffer, bytes: &[u8]) -> Result<()> {
        self.upload_buffer(buffer, 0, bytes)
    }

    fn create_texture(&self, desc: gfx::TextureDescription) -> Result<gfx::Texture> {
        desc.validate()?;
        let usage = match desc.usage {
            gfx::TextureUsage::ColorTarget => {
                TextureUsage::RENDER_ATTACHMENT | TextureUsage::SAMPLED | TextureUsage::COPY_SRC
            }
            gfx::TextureUsage::DepthTarget => TextureUsage::RENDER_ATTACHMENT,
            gfx::TextureUsage::Sampled => TextureUsage::SAMPLED | TextureUsage::COPY_DST,
        };
        self.texture(gpu::TextureDesc {
            size: desc.extent(),
            dimension: desc.dimension,
            format: desc.format,
            usage,
            mip_levels: 1,
            samples: 1,
        })
    }

    fn create_view(&self, texture: &gfx::Texture) -> Result<gfx::TextureView> {
        self.view(texture)
    }

    fn write_texture(&self, texture: &gfx::Texture, rgba: &[u8]) -> Result<()> {
        self.upload_texture(texture, rgba)
    }

    fn create_sampler(&self) -> Result<gfx::Sampler> {
        self.sampler()
    }

    fn create_pipeline(
        &self,
        desc: gfx::PipelineDescription,
        shader: gfx::ShaderCode<'_>,
    ) -> Result<gfx::GraphicsPipeline> {
        let (compiled, vertex, fragment) = match shader {
            gfx::ShaderCode::Wgsl(source) => (
                None,
                gpu::ShaderSource::Wgsl(source),
                gpu::ShaderSource::Wgsl(source),
            ),
            gfx::ShaderCode::Dxil(shader) => {
                let (vertex, fragment) = shader.stages();
                (
                    Some(shader.shader()),
                    unsafe { gpu::ShaderSource::dxil(vertex) },
                    unsafe { gpu::ShaderSource::dxil(fragment) },
                )
            }
            gfx::ShaderCode::Spirv(shader) => {
                let (vertex, fragment) = shader.stages();
                (
                    Some(shader.shader()),
                    unsafe { gpu::ShaderSource::spirv(vertex) },
                    unsafe { gpu::ShaderSource::spirv(fragment) },
                )
            }
        };
        if let Some(shader) = compiled {
            let compiled = gfx::PipelineDescription::builtin(shader, desc.color);
            ensure(
                desc.shader == compiled.shader
                    && desc.bindings == compiled.bindings
                    && desc.vertex_layout == compiled.vertex_layout,
                "offline shader does not match the PSO's shader interface",
            )?;
        }
        let layout = if desc.bindings.is_empty() {
            Vec::new()
        } else {
            let entries: Vec<_> = desc
                .bindings
                .iter()
                .map(|binding| gpu::BindingLayoutEntry {
                    binding: binding.binding,
                    visibility: ShaderStages::FRAGMENT,
                    kind: match binding.kind {
                        gfx::BindingKind::Texture2D => gpu::BindingKind::Texture2D,
                        gfx::BindingKind::Texture3D => gpu::BindingKind::Texture3D,
                        gfx::BindingKind::Sampler => gpu::BindingKind::Sampler,
                    },
                    has_dynamic_offset: false,
                })
                .collect();
            vec![self.bind_group_layout(&entries)?]
        };
        let vertex_buffers = [gpu::VertexBufferLayout {
            stride: 32,
            step_mode: gpu::VertexStepMode::Vertex,
            attributes: &[
                gpu::VertexAttribute {
                    location: 0,
                    offset: 0,
                    format: gpu::VertexFormat::Float32x4,
                },
                gpu::VertexAttribute {
                    location: 1,
                    offset: 16,
                    format: gpu::VertexFormat::Float32x4,
                },
            ],
        }];
        let label = desc.shader.file_stem();
        let vs_module = self.legacy_shader_module(desc.shader, label, vertex, gfx::Shader::VERTEX)?;
        let fs_module =
            self.legacy_shader_module(desc.shader, label, fragment, gfx::Shader::FRAGMENT)?;
        self.graphics_pipeline(&gpu::GraphicsPipelineDesc {
            label,
            vertex: gpu::ShaderStage {
                module: &vs_module,
                entry: gfx::Shader::VERTEX,
                constants: &[],
            },
            fragment: Some(gpu::ShaderStage {
                module: &fs_module,
                entry: gfx::Shader::FRAGMENT,
                constants: &[],
            }),
            layout: &layout,
            vertex_buffers: match desc.vertex_layout {
                gfx::VertexLayout::ClipColor => &vertex_buffers,
                gfx::VertexLayout::Generated => &[],
            },
            colors: &[gpu::ColorTarget {
                format: desc.color,
                blend: desc.blend,
            }],
            depth: desc.depth,
            topology: desc.topology,
            cull: desc.cull,
            samples: desc.samples,
        })
    }

    fn create_bindings(
        &self,
        pipeline: &gfx::GraphicsPipeline,
        bindings: &[gfx::Binding<'_>],
    ) -> Result<gfx::Bindings> {
        let pipeline = pipeline.get::<GraphicsPipeline>(self.id)?;
        let layout = pipeline
            .layouts
            .first()
            .ok_or_else(|| error("pipeline has no bindings"))?;
        let entries = &layout.get::<GroupLayout>(self.id)?.entries;
        ensure(
            bindings.len() == entries.len(),
            "wrong graphics binding count",
        )?;
        let entries: Vec<_> = bindings
            .iter()
            .zip(entries)
            .map(|(binding, slot)| gpu::BindingEntry {
                binding: slot.binding,
                resource: match binding {
                    gfx::Binding::Texture(view) => gpu::Binding::Texture(view),
                    gfx::Binding::Sampler(sampler) => gpu::Binding::Sampler(sampler),
                },
            })
            .collect();
        self.bind_group(layout, &entries)
    }
}
