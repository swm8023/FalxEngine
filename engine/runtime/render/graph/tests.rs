use super::*;
use crate::foundation::{Error, Result};
use crate::rhi::{gfx, gpu, gpu::Device as _};
use std::cell::RefCell;
use std::future::Future;
use std::ops::Range;
use std::pin::Pin;

fn record_history_frame(
    cache: &mut RenderGraphCache,
    device: &FakeDevice,
    slot: RgHistorySlot,
    desc: RgTextureDesc,
    final_state: ResourceStateFlags,
) -> gfx::TextureView {
    let mut graph = cache.begin_frame::<()>();
    let scratch = graph.create_texture("Scratch", desc);
    let next = graph.create_texture("HistoryWrite", desc);
    let mut p = graph.add_raster_pass("Clear");
    p.use_color_target(0, scratch, AttachmentAccess::WriteClear([0.; 4]));
    p.execute(|_| Ok(()));
    let mut p = graph.add_raster_pass("Resolve");
    p.read_texture(scratch, ResourceStateFlags::SHADER_READ_PS);
    p.use_color_target(0, next, AttachmentAccess::WriteOverwrite);
    p.execute(|_| Ok(()));
    graph.extract_history(next, slot, final_state).unwrap();
    let mut encoder = device.encoder();
    graph
        .compile_and_execute(device, &mut encoder, &mut ())
        .unwrap();
    let scratch = cache.textures[0].physical_view.as_ref().unwrap();
    let written = cache.textures[1].physical_view.as_ref().unwrap();
    assert!(!scratch.same_resource(written));
    if let Some(current) = cache.history().get(slot) {
        assert!(!current.view.same_resource(scratch));
        assert!(!current.view.same_resource(written));
    }
    written.clone()
}

#[test]
fn history_reuses_retired_texture_and_view_without_aliasing_transients() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let slot = cache.allocate_history_slot(HistoryReuseMode::ExactMatch);
    let desc = RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float);
    let read = ResourceStateFlags::SHADER_READ_PS;
    let mut pair: Vec<gfx::TextureView> = Vec::new();
    for i in 0..12 {
        let written = record_history_frame(&mut cache, &device, slot, desc, read);
        if i < 2 {
            pair.push(written.clone());
        } else {
            assert!(written.same_resource(&pair[i % 2]));
        }
        cache.commit_frame_submission(4);
        let current = cache.history().get(slot).unwrap();
        assert!(current.view.same_resource(&written));
        let slots = cache.allocator.debug_slot_records();
        assert_eq!(slots.len(), if i == 0 { 1 } else { 2 });
        if i > 0 {
            assert_ne!(slots[0].slot_id, slots[1].slot_id);
            assert!(slots.iter().all(|s| s.slot_id < 2));
        }
    }
    // One transient and exactly two history allocations, including all views.
    assert_eq!(device.created_textures.borrow().len(), 3);

    let pending = record_history_frame(&mut cache, &device, slot, desc, read);
    assert!(pending.same_resource(&pair[0]));
    cache
        .history_mut()
        .update_state_only(slot.slot_id(), ResourceStateFlags::COPY_SRC);
    cache.rollback_frame_submission();
    let current = cache.history().get(slot).unwrap();
    assert!(current.view.same_resource(&pair[1]));
    assert_eq!(current.last_state, read);
}

#[test]
fn history_reuse_respects_usage_size_and_device_reset() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let slot = cache.allocate_history_slot(HistoryReuseMode::ExactMatch);
    let desc = RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float);
    let read = ResourceStateFlags::SHADER_READ_PS;
    let a = record_history_frame(&mut cache, &device, slot, desc, read);
    cache.commit_frame_submission(4);
    let b = record_history_frame(&mut cache, &device, slot, desc, read);
    cache.commit_frame_submission(4);
    let copy = ResourceStateFlags::COPY_SRC;
    let c = record_history_frame(&mut cache, &device, slot, desc, copy);
    assert!(!c.same_resource(&a));
    cache.commit_frame_submission(4);
    let larger = RgTextureDesc::d2(128, 64, gfx::Format::Rgba16Float);
    let d = record_history_frame(&mut cache, &device, slot, larger, read);
    assert!(!d.same_resource(&a) && !d.same_resource(&b));
    cache.commit_frame_submission(4);
    cache.reset_device_resources();
    let reset = record_history_frame(&mut cache, &device, slot, desc, read);
    assert!(!reset.same_resource(&a) && !reset.same_resource(&b));
}

struct FakeQueue {
    device: gfx::DeviceId,
    submitted: RefCell<Vec<gpu::Command>>,
}

impl gpu::Queue for FakeQueue {
    fn submit(&self, batch: Vec<gpu::CommandBuffer>) -> Result<gpu::SubmissionId> {
        let mut recorded = self.submitted.borrow_mut();
        recorded.clear();
        for cb in batch {
            recorded.extend(cb.into_commands(self.device)?);
        }
        Ok(gpu::SubmissionId::new(self.device, 1))
    }

    fn is_complete(&self, _submission: gpu::SubmissionId) -> Result<bool> {
        Ok(true)
    }

    fn wait(
        &self,
        _submission: gpu::SubmissionId,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + '_>> {
        Box::pin(async { Ok(()) })
    }
}

struct FakeSurface(gfx::DeviceId);

impl gpu::Surface for FakeSurface {
    fn format(&self) -> Result<gfx::Format> {
        Ok(gfx::Format::Rgba8)
    }

    fn acquire(&mut self, w: u32, h: u32) -> Result<Option<gfx::FrameTarget>> {
        Ok(Some(gfx::FrameTarget {
            image: gfx::SurfaceImage::new(self.0, ()),
            color: gfx::TextureView::new(self.0, ()),
            format: self.format()?,
            size: [w, h],
        }))
    }

    fn present(&mut self, _image: gfx::SurfaceImage) -> Result<()> {
        Ok(())
    }
}

struct FakeGraphicsPipeline {
    label: String,
    #[allow(dead_code)]
    pipeline_layout_id: usize,
    layouts: Vec<Vec<gpu::BindingLayoutEntry>>,
    vertex_buffer_step_modes: Vec<gpu::VertexStepMode>,
    colors: Vec<gpu::ColorTarget>,
    depth: Option<gfx::DepthState>,
}

pub(crate) struct FakeDevice {
    pub(crate) no_sampled_format: Option<gfx::Format>,
    pub(crate) capture_uploads: Option<RefCell<Vec<Vec<u8>>>>,
    pub(crate) hold_next_pipeline: std::cell::Cell<bool>,
    pub(crate) hold_pipeline: std::cell::Cell<Option<&'static str>>,
    id: gfx::DeviceId,
    caps: gpu::Capabilities,
    queue: FakeQueue,
    surface: FakeSurface,
    created_textures: RefCell<Vec<(String, gpu::TextureDesc)>>,
    pub(crate) created_buffers: RefCell<Vec<(String, u64, gpu::BufferUsage)>>,
    pub(crate) created_bind_groups: RefCell<usize>,
    pub(crate) created_shader_modules: RefCell<usize>,
    bind_group_layouts: RefCell<std::collections::HashMap<Vec<gpu::BindingLayoutEntry>, gpu::BindGroupLayout>>,
    pipeline_layouts: RefCell<std::collections::HashMap<Vec<Vec<gpu::BindingLayoutEntry>>, usize>>,
    pub(crate) buffer_uploads: RefCell<Vec<(String, u64, usize)>>,
}

impl FakeDevice {
    pub(crate) fn new(caps: gpu::Capabilities) -> Self {
        let id = gfx::DeviceId::allocate();
        Self {
            id,
            caps,
            no_sampled_format: None,
            capture_uploads: None,
            queue: FakeQueue {
                device: id,
                submitted: RefCell::new(Vec::new()),
            },
            hold_next_pipeline: std::cell::Cell::new(false),
            hold_pipeline: std::cell::Cell::new(None),
            surface: FakeSurface(id),
            created_textures: RefCell::new(Vec::new()),
            created_buffers: RefCell::new(Vec::new()),
            created_bind_groups: RefCell::new(0),
            created_shader_modules: RefCell::new(0),
            bind_group_layouts: RefCell::new(std::collections::HashMap::new()),
            pipeline_layouts: RefCell::new(std::collections::HashMap::new()),
            buffer_uploads: RefCell::new(Vec::new()),
        }
    }

    pub(crate) fn pipeline_layout_count(&self) -> usize {
        self.pipeline_layouts.borrow().len()
    }

    pub(crate) fn created_shader_module_count(&self) -> usize {
        *self.created_shader_modules.borrow()
    }

    pub(crate) fn pipeline_targets_and_depth(
        &self,
        pipe: &gfx::GraphicsPipeline,
    ) -> Result<(Vec<gpu::ColorTarget>, Option<gfx::DepthState>)> {
        let fp = pipe.get::<FakeGraphicsPipeline>(self.id)?;
        Ok((fp.colors.clone(), fp.depth))
    }

    #[allow(dead_code)]
    pub(crate) fn last_submission_commands(&self) -> std::cell::Ref<'_, Vec<gpu::Command>> {
        self.queue.submitted.borrow()
    }

    #[allow(dead_code)]
    pub(crate) fn clear_buffer_uploads(&self) {
        self.buffer_uploads.borrow_mut().clear();
    }

    /// Strictly validates WebGPU / Chrome Dawn bind-group compatibility and vertex slot bindings
    /// across every draw call recorded in the last submission: every slot `0..pipeline.layouts.len()`
    /// must have a bound BindGroup whose layout entries exactly match the pipeline's expected layout
    /// (including requiring an explicit empty BindGroup for non-null empty BindGroupLayouts), and
    /// every declared vertex buffer slot must be bound.
    pub(crate) fn validate_last_submission_bind_groups(&self) -> Result<()> {
        let commands = self.queue.submitted.borrow();
        for cmd in commands.iter() {
            let gpu::Command::Render { label, commands, .. } = cmd else {
                continue;
            };
            let mut active_pipe: Option<(
                String,
                Vec<Vec<gpu::BindingLayoutEntry>>,
                Vec<gpu::VertexStepMode>,
            )> = None;
            let mut bound: [Option<(Vec<gpu::BindingLayoutEntry>, usize)>; 4] = Default::default();
            let mut bound_vbs: [bool; 4] = [false; 4];
            for rc in commands {
                match rc {
                    gpu::RenderCommand::Pipeline(p) => {
                        let fp = p.get::<FakeGraphicsPipeline>(self.id)?;
                        active_pipe = Some((
                            fp.label.clone(),
                            fp.layouts.clone(),
                            fp.vertex_buffer_step_modes.clone(),
                        ));
                    }
                    gpu::RenderCommand::Binding(idx, bg, offsets) => {
                        let entries = bg.get::<Vec<gpu::BindingLayoutEntry>>(self.id)?;
                        if let Some(slot) = bound.get_mut(*idx as usize) {
                            *slot = Some((entries.clone(), offsets.len()));
                        }
                    }
                    gpu::RenderCommand::VertexBuffer(slot, _, _) => {
                        if let Some(flag) = bound_vbs.get_mut(*slot as usize) {
                            *flag = true;
                        }
                    }
                    gpu::RenderCommand::Draw(_, _) | gpu::RenderCommand::DrawIndexed(_, _, _)
                    | gpu::RenderCommand::DrawIndexedIndirect(..) => {
                        let Some((plabel, expected, vb_modes)) = active_pipe.as_ref() else {
                            return Err(Error(format!("draw without pipeline in pass '{label}'")));
                        };
                        for (idx, exp_entries) in expected.iter().enumerate() {
                            let expected_dyn = exp_entries
                                .iter()
                                .filter(|e| e.has_dynamic_offset)
                                .count();
                            match bound.get(idx).and_then(Option::as_ref) {
                                None => {
                                    return Err(Error(format!(
                                        "pass '{label}' pipeline '{plabel}': missing bind group at index {idx} (expected {exp_entries:?})"
                                    )));
                                }
                                Some((got, _)) if got != exp_entries => {
                                    return Err(Error(format!(
                                        "pass '{label}' pipeline '{plabel}': bind group layout mismatch at index {idx}: expected {exp_entries:?}, got {got:?}"
                                    )));
                                }
                                Some((_, got_dyn)) if *got_dyn != expected_dyn => {
                                    return Err(Error(format!(
                                        "pass '{label}' pipeline '{plabel}': dynamic offset count mismatch at index {idx}: expected {expected_dyn}, got {got_dyn}"
                                    )));
                                }
                                Some(_) => {}
                            }
                        }
                        for (slot, mode) in vb_modes.iter().enumerate() {
                            if !bound_vbs.get(slot).copied().unwrap_or(false) {
                                return Err(Error(format!(
                                    "pass '{label}' pipeline '{plabel}': missing vertex buffer at slot {slot} (step_mode={mode:?})"
                                )));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    pub(crate) fn default_wgpu_like() -> Self {
        Self::new(gpu::Capabilities {
            max_buffer_size: 256 * 1024 * 1024,
            max_texture_size_2d: 8192,
            max_texture_size_3d: 2048,
            max_bind_groups: 4,
            max_color_attachments: 8,
            max_color_attachment_bytes_per_sample: 40,
            max_sampled_textures_per_shader_stage: 16,
            min_uniform_buffer_offset_alignment: 256,
            compressed_bc: true,
            compressed_astc: false,
            load_op_dont_care: true,
            transient_attachments: false,
            is_tile_based: false,
            native_subpasses: false,
            framebuffer_fetch: false,
            rg11b10ufloat_renderable: true,
        })
    }

    pub(crate) fn mobile_tbdr() -> Self {
        Self::new(gpu::Capabilities {
            max_buffer_size: 256 * 1024 * 1024,
            max_texture_size_2d: 8192,
            max_texture_size_3d: 2048,
            max_bind_groups: 4,
            max_color_attachments: 8,
            max_color_attachment_bytes_per_sample: 40,
            max_sampled_textures_per_shader_stage: 16,
            min_uniform_buffer_offset_alignment: 256,
            compressed_bc: false,
            compressed_astc: true,
            load_op_dont_care: true,
            transient_attachments: true,
            is_tile_based: true,
            native_subpasses: true,
            framebuffer_fetch: true,
            rg11b10ufloat_renderable: true,
        })
    }
}

impl gpu::Device for FakeDevice {
    fn id(&self) -> gfx::DeviceId {
        self.id
    }

    fn capabilities(&self) -> gpu::Capabilities {
        self.caps
    }

    fn supports_texture(&self, format: gfx::Format, usage: gpu::TextureUsage) -> bool {
        if self.no_sampled_format == Some(format) && usage.contains(gpu::TextureUsage::SAMPLED) {
            return false;
        }
        if usage.contains(gpu::TextureUsage::TRANSIENT) {
            return self.caps.transient_attachments
                && usage == (gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::TRANSIENT);
        }
        if format == gfx::Format::Rg11b10Ufloat
            && usage.contains(gpu::TextureUsage::RENDER_ATTACHMENT)
        {
            return self.caps.rg11b10ufloat_renderable;
        }
        true
    }

    fn buffer(&self, size: u64, usage: gpu::BufferUsage) -> Result<gfx::Buffer> {
        self.labeled_buffer("", size, usage)
    }

    fn labeled_buffer(
        &self,
        label: &str,
        size: u64,
        usage: gpu::BufferUsage,
    ) -> Result<gfx::Buffer> {
        self.created_buffers
            .borrow_mut()
            .push((label.to_owned(), size, usage));
        Ok(gfx::Buffer::new(self.id, (label.to_owned(), size)))
    }

    fn upload_buffer(&self, buffer: &gfx::Buffer, offset: u64, bytes: &[u8]) -> Result<()> {
        if let Some(uploads) = &self.capture_uploads {
            uploads.borrow_mut().push(bytes.to_vec());
        }
        let label = buffer
            .get::<(String, u64)>(self.id)
            .map(|(l, _)| l.clone())
            .unwrap_or_default();
        self.buffer_uploads
            .borrow_mut()
            .push((label, offset, bytes.len()));
        Ok(())
    }

    fn texture(&self, desc: gpu::TextureDesc) -> Result<gfx::Texture> {
        self.labeled_texture("", desc)
    }

    fn labeled_texture(&self, label: &str, desc: gpu::TextureDesc) -> Result<gfx::Texture> {
        self.created_textures
            .borrow_mut()
            .push((label.to_owned(), desc));
        Ok(gfx::Texture::new(self.id, (label.to_owned(), desc)))
    }

    fn view_as(&self, _texture: &gfx::Texture, desc: gpu::ViewDesc) -> Result<gfx::TextureView> {
        Ok(gfx::TextureView::new(self.id, desc))
    }

    fn upload_texture(&self, _texture: &gfx::Texture, _rgba: &[u8]) -> Result<()> {
        Ok(())
    }

    fn upload_texture_mip(
        &self,
        _texture: &gfx::Texture,
        _mip_level: u32,
        _array_layer: u32,
        _width: u32,
        _height: u32,
        _bytes: &[u8],
    ) -> Result<()> {
        Ok(())
    }

    fn sampler(&self) -> Result<gfx::Sampler> {
        Ok(gfx::Sampler::new(self.id, ()))
    }

    fn sampler_with(&self, _desc: gfx::SamplerDesc) -> Result<gfx::Sampler> {
        Ok(gfx::Sampler::new(self.id, ()))
    }

    fn create_shader_module(
        &self,
        desc: &gpu::ShaderModuleDesc<'_>,
    ) -> Result<gpu::ShaderModule> {
        *self.created_shader_modules.borrow_mut() += 1;
        Ok(gpu::ShaderModule::new(self.id, desc.label.to_owned()))
    }

    fn bind_group_layout(&self, entries: &[gpu::BindingLayoutEntry]) -> Result<gpu::BindGroupLayout> {
        let mut sorted = entries.to_vec();
        sorted.sort_unstable_by_key(|e| e.binding);
        if let Some(cached) = self.bind_group_layouts.borrow().get(&sorted) {
            return Ok(cached.clone());
        }
        let bgl = gpu::BindGroupLayout::new(self.id, sorted.clone());
        self.bind_group_layouts
            .borrow_mut()
            .insert(sorted, bgl.clone());
        Ok(bgl)
    }

    fn bind_group(
        &self,
        layout: &gpu::BindGroupLayout,
        _entries: &[gpu::BindingEntry<'_>],
    ) -> Result<gfx::Bindings> {
        *self.created_bind_groups.borrow_mut() += 1;
        let layout_entries = layout.get::<Vec<gpu::BindingLayoutEntry>>(self.id)?.clone();
        Ok(gfx::Bindings::new(self.id, layout_entries))
    }

    fn prepare_graphics_pipeline(
        &self, desc: &gpu::GraphicsPipelineDesc<'_>,
    ) -> Result<Option<gfx::GraphicsPipeline>> {
        if self.hold_next_pipeline.replace(false) || self.hold_pipeline.get() == Some(desc.label) {
            return Ok(None);
        }
        self.graphics_pipeline(desc).map(Some)
    }
    fn graphics_pipeline(&self, desc: &gpu::GraphicsPipelineDesc<'_>) -> Result<gfx::GraphicsPipeline> {
        desc.vertex.module.get::<String>(self.id)?;
        if let Some(frag) = desc.fragment {
            frag.module.get::<String>(self.id)?;
        }
        if desc.colors.len() as u32 > self.caps.max_color_attachments {
            return Err(Error(format!(
                "pipeline '{}' uses {} color attachments > limit {}",
                desc.label,
                desc.colors.len(),
                self.caps.max_color_attachments
            )));
        }
        // Mirror WebGPU's `target_pixel_byte_cost` validation rule.
        let mut color_bytes = 0u32;
        for c in desc.colors {
            let (cost, align) = match c.format {
                gfx::Format::Rgba8
                | gfx::Format::Rgba8Srgb
                | gfx::Format::Bgra8
                | gfx::Format::Bgra8Srgb => (8, 1),
                gfx::Format::Rgb10a2Unorm
                | gfx::Format::Rg11b10Ufloat
                | gfx::Format::Rgba16Float => (8, 4),
                _ => (8, 4),
            };
            color_bytes = color_bytes.div_ceil(align) * align + cost;
        }
        if color_bytes > self.caps.max_color_attachment_bytes_per_sample {
            return Err(Error(format!(
                "pipeline '{}' uses {} bytes/sample in color attachments > limit {}",
                desc.label, color_bytes, self.caps.max_color_attachment_bytes_per_sample
            )));
        }
        let layouts = desc
            .layout
            .iter()
            .map(|l| Ok(l.get::<Vec<gpu::BindingLayoutEntry>>(self.id)?.clone()))
            .collect::<Result<Vec<_>>>()?;
        let pipeline_layout_id = {
            let mut cache = self.pipeline_layouts.borrow_mut();
            let next_id = cache.len();
            *cache.entry(layouts.clone()).or_insert(next_id)
        };
        let vertex_buffer_step_modes = desc.vertex_buffers.iter().map(|vb| vb.step_mode).collect();
        Ok(gfx::GraphicsPipeline::new(
            self.id,
            FakeGraphicsPipeline {
                label: desc.label.to_owned(),
                pipeline_layout_id,
                layouts,
                vertex_buffer_step_modes,
                colors: desc.colors.to_vec(),
                depth: desc.depth,
            },
        ))
    }

    fn compute_pipeline(&self, _desc: &gpu::ComputePipelineDesc<'_>) -> Result<gpu::ComputePipeline> {
        Ok(gpu::ComputePipeline::new(self.id, ()))
    }

    fn queue(&self) -> &dyn gpu::Queue {
        &self.queue
    }

    fn surface(&mut self) -> &mut dyn gpu::Surface {
        &mut self.surface
    }

    fn read_rgba<'a>(&'a self, _texture: &'a gfx::Texture) -> gfx::Readback<'a> {
        Box::pin(async { Err(Error("unused in fake device".into())) })
    }

    fn read_buffer<'a>(
        &'a self,
        _buffer: &'a gfx::Buffer,
        _range: Range<u64>,
        _submission: gpu::SubmissionId,
    ) -> gfx::Readback<'a> {
        Box::pin(async { Err(Error("unused in fake device".into())) })
    }
}

#[test]
fn culls_unconsumed_passes_and_allocates_zero_physical_textures_for_them() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let mut executed = Vec::new();
    let mut encoder = device.encoder();

    {
        let mut graph = cache.begin_frame::<Vec<&'static str>>();
        let backbuffer_view = gfx::TextureView::new(device.id(), "backbuffer");
        let backbuffer = graph.import_texture(
            "Backbuffer",
            None,
            backbuffer_view,
            RgTextureDesc::d2(128, 128, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        let dead_rt = graph.create_texture("DeadRT", RgTextureDesc::d2(512, 512, gfx::Format::Rgba16Float));
        let alive_rt = graph.create_texture("AliveRT", RgTextureDesc::d2(128, 128, gfx::Format::Rgba16Float));

        // Dead branch: nobody reads DeadRT
        {
            let mut p = graph.add_raster_pass("DeadPass");
            p.use_color_target(0, dead_rt, AttachmentAccess::WriteClear([0.0; 4]));
            p.execute(|ctx| {
                ctx.env_mut().push("DeadPass");
                Ok(())
            });
        }
        // Alive producer
        {
            let mut p = graph.add_raster_pass("ScenePass");
            p.use_color_target(0, alive_rt, AttachmentAccess::WriteClear([0.0; 4]));
            p.execute(|ctx| {
                ctx.env_mut().push("ScenePass");
                Ok(())
            });
        }
        // Output consumer
        {
            let mut p = graph.add_raster_pass("PresentPass");
            let _r = p.read_texture(alive_rt, ResourceStateFlags::SHADER_READ_PS);
            p.use_color_target(0, backbuffer, AttachmentAccess::WriteOverwrite);
            p.execute(|ctx| {
                ctx.env_mut().push("PresentPass");
                Ok(())
            });
        }

        let outputs = graph
            .compile_and_execute(&device, &mut encoder, &mut executed)
            .unwrap();
        assert_eq!(outputs.executed_pass_count(), 2);
    }

    assert_eq!(executed, vec!["ScenePass", "PresentPass"]);
    // DeadRT (512x512) must never be allocated physically!
    let created = device.created_textures.borrow();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].1.size, [128, 128, 1]);
}

#[test]
fn merges_adjacent_same_rt_raster_passes_and_breaks_on_snapshot_read_or_clear() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let mut encoder = device.encoder();
    let mut env = ();

    {
        let mut graph = cache.begin_frame::<()>();
        let out_view = gfx::TextureView::new(device.id(), "out");
        let out = graph.import_texture(
            "Output",
            None,
            out_view,
            RgTextureDesc::d2(128, 128, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        let color = graph.create_texture("SceneColor", RgTextureDesc::d2(128, 128, gfx::Format::Rgba16Float));
        let depth = graph.create_texture("SceneDepth", RgTextureDesc::d2(128, 128, gfx::Format::Depth32Float));

        // 3 consecutive passes targeting the exact same (color, depth) with no Clear on 2nd/3rd
        {
            let mut p = graph.add_raster_pass("ForwardOpaque");
            p.use_color_target(0, color, AttachmentAccess::WriteClear([0.0; 4]));
            p.use_depth_stencil(depth, AttachmentAccess::WriteClear(1.0));
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_raster_pass("Skybox");
            p.use_color_target(0, color, AttachmentAccess::ReadModifyWrite);
            p.use_depth_readonly(depth);
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_raster_pass("Transparent");
            p.use_color_target(0, color, AttachmentAccess::ReadModifyWrite);
            p.use_depth_readonly(depth);
            p.execute(|_| Ok(()));
        }
        // ToneMap samples color -> breaks RP; depth is no longer used -> depth StoreOp::Discard!
        {
            let mut p = graph.add_raster_pass("ToneMap");
            let _c = p.read_texture(color, ResourceStateFlags::SHADER_READ_PS);
            p.use_color_target(0, out, AttachmentAccess::WriteOverwrite);
            p.execute(|_| Ok(()));
        }

        let outputs = graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
        assert_eq!(outputs.executed_pass_count(), 4);
        // ForwardOpaque + Skybox + Transparent merge into 1 RP + ToneMap = 2 native RenderPasses!
        assert_eq!(outputs.render_pass_group_count(), 2);
    }

    let commands = encoder.finish().into_commands(device.id()).unwrap();
    assert_eq!(commands.len(), 2);
    if let gpu::Command::Render { colors, depth, .. } = &commands[0] {
        assert_eq!(colors[0].load, gpu::LoadOp::Clear([0.0; 4]));
        assert_eq!(colors[0].store, gpu::StoreOp::Store);
        assert_eq!(
            depth.as_ref().unwrap().ops,
            Some((gpu::LoadOp::Clear(1.0), gpu::StoreOp::Discard))
        );
    } else {
        panic!("expected first command to be merged RenderPass");
    }
    if let gpu::Command::Render { colors, .. } = &commands[1] {
        assert_eq!(colors[0].load, gpu::LoadOp::DontCare);
        assert_eq!(colors[0].store, gpu::StoreOp::Store);
    } else {
        panic!("expected second command to be ToneMap RenderPass");
    }
}

#[test]
fn derives_memoryless_and_msaa_resolve_discard_on_mobile_tbdr() {
    let device = FakeDevice::mobile_tbdr();
    let mut cache = RenderGraphCache::default();
    let mut encoder = device.encoder();
    let mut env = ();

    {
        let mut graph = cache.begin_frame::<()>();
        let out_view = gfx::TextureView::new(device.id(), "out");
        let out = graph.import_texture(
            "Output",
            None,
            out_view,
            RgTextureDesc::d2(256, 256, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        let msaa_color = graph.create_texture(
            "MsaaColor",
            RgTextureDesc::d2(256, 256, gfx::Format::Rgba8).with_samples(4),
        );
        let depth = graph.create_texture(
            "PreviewDepth",
            RgTextureDesc::d2(256, 256, gfx::Format::Depth32Float).with_samples(4),
        );

        let mut p = graph.add_raster_pass("MsaaForward");
        p.use_color_target_resolve(0, msaa_color, out, AttachmentAccess::WriteClear([0.1; 4]));
        p.use_depth_stencil(depth, AttachmentAccess::WriteClear(1.0));
        p.execute(|_| Ok(()));

        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
    }

    // Both msaa_color and depth are enclosed in 1 RP, Clear + Discard, attachment-only -> Memoryless!
    let created = device.created_textures.borrow();
    assert_eq!(created.len(), 2);
    for (_, desc) in created.iter() {
        assert_eq!(
            desc.usage,
            gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::TRANSIENT
        );
    }
    let commands = encoder.finish().into_commands(device.id()).unwrap();
    if let gpu::Command::Render { colors, depth, .. } = &commands[0] {
        assert_eq!(colors[0].store, gpu::StoreOp::Discard);
        assert!(colors[0].resolve.is_some());
        assert_eq!(
            depth.as_ref().unwrap().ops,
            Some((gpu::LoadOp::Clear(1.0), gpu::StoreOp::Discard))
        );
    } else {
        panic!("expected RenderPass");
    }
}

#[test]
fn subpass_and_framebuffer_fetch_merge_on_native_and_auto_lower_on_wgpu() {
    // Case 1: Native TBDR (native_subpasses = true, framebuffer_fetch = true)
    {
        let device = FakeDevice::mobile_tbdr();
        let mut cache = RenderGraphCache::default();
        let mut encoder = device.encoder();
        let mut env = ();

        let mut graph = cache.begin_frame::<()>();
        let out = graph.import_texture(
            "Out",
            None,
            gfx::TextureView::new(device.id(), "out"),
            RgTextureDesc::d2(128, 128, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        let gbuffer = graph.create_texture("GBuffer", RgTextureDesc::d2(128, 128, gfx::Format::Rgba8));
        let hdr = graph.create_texture("Hdr", RgTextureDesc::d2(128, 128, gfx::Format::Rgba16Float));

        {
            let mut p = graph.add_raster_pass("GBufferPass");
            p.use_color_target(0, gbuffer, AttachmentAccess::WriteClear([0.0; 4]));
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_raster_pass("SubpassLighting");
            let _in_gb = p.read_input_attachment(gbuffer);
            p.use_color_target(0, hdr, AttachmentAccess::WriteOverwrite);
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_raster_pass("InPlaceFetchFog");
            let (_r, _w) = p.use_color_target_fetch(0, hdr, FetchKind::SingleLayer);
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_raster_pass("Present");
            let _r = p.read_texture(hdr, ResourceStateFlags::SHADER_READ_PS);
            p.use_color_target(0, out, AttachmentAccess::WriteOverwrite);
            p.execute(|_| Ok(()));
        }

        let outputs = graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
        // GBufferPass (subpass 0) + SubpassLighting (subpass 1) share 1 RP group!
        assert!(cache.textures[gbuffer.index() as usize].is_memoryless);
        assert!(cache.rp_groups[0].subpasses.len() >= 2);
        assert!(!cache.rp_groups[0].lowered_from_subpass);
        assert_eq!(outputs.executed_pass_count(), 4);
    }

    // Case 2: wgpu (native_subpasses = false, framebuffer_fetch = false) -> auto lowers SingleLayer + Subpass!
    {
        let device = FakeDevice::default_wgpu_like();
        let mut cache = RenderGraphCache::default();
        let mut encoder = device.encoder();
        let mut env = ();

        let mut graph = cache.begin_frame::<()>();
        let out = graph.import_texture(
            "Out",
            None,
            gfx::TextureView::new(device.id(), "out"),
            RgTextureDesc::d2(128, 128, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        let gbuffer = graph.create_texture("GBuffer", RgTextureDesc::d2(128, 128, gfx::Format::Rgba8));
        let hdr = graph.create_texture("Hdr", RgTextureDesc::d2(128, 128, gfx::Format::Rgba16Float));

        {
            let mut p = graph.add_raster_pass("GBufferPass");
            p.use_color_target(0, gbuffer, AttachmentAccess::WriteClear([0.0; 4]));
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_raster_pass("SubpassLighting");
            let in_gb = p.read_input_attachment(gbuffer);
            p.use_color_target(0, hdr, AttachmentAccess::WriteOverwrite);
            p.execute(move |ctx| {
                // Must resolve valid SRV view even after lowering!
                let _ = ctx.texture_srv(in_gb)?;
                Ok(())
            });
        }
        {
            let mut p = graph.add_raster_pass("InPlaceFetchFog");
            let (hdr_read, _w) = p.use_color_target_fetch(0, hdr, FetchKind::SingleLayer);
            p.execute(move |ctx| {
                // SingleLayer Fetch lowers to reading prior `hdr` while writing ping-pong `hdr_fetch_pp`!
                let _ = ctx.texture_srv(hdr_read)?;
                Ok(())
            });
        }
        {
            let mut p = graph.add_raster_pass("Present");
            let r = p.read_texture(hdr, ResourceStateFlags::SHADER_READ_PS);
            p.use_color_target(0, out, AttachmentAccess::WriteOverwrite);
            p.execute(move |ctx| {
                let _ = ctx.texture_srv(r)?;
                Ok(())
            });
        }

        let outputs = graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
        assert_eq!(outputs.executed_pass_count(), 4);
        // GBuffer was split across physical RPs -> cannot be memoryless, must have SAMPLED!
        assert!(!cache.textures[gbuffer.index() as usize].is_memoryless);
        assert!(
            cache.textures[gbuffer.index() as usize]
                .deduced_usage()
                .contains(gpu::TextureUsage::SAMPLED)
        );
        assert!(cache.rp_groups.iter().any(|g| g.lowered_from_subpass));
        // Ping-pong node created for SingleLayer fetch
        assert!(cache.textures.iter().any(|t| t.ping_pong_source.is_some()));
    }

    // Case 3: OrderedOverlap on wgpu (framebuffer_fetch = false) must explicitly error!
    {
        let device = FakeDevice::default_wgpu_like();
        let mut cache = RenderGraphCache::default();
        let mut encoder = device.encoder();
        let mut env = ();
        let mut graph = cache.begin_frame::<()>();
        let out = graph.import_texture(
            "Out",
            None,
            gfx::TextureView::new(device.id(), "out"),
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        let mut p = graph.add_raster_pass("OverlapBlend");
        p.use_color_target_fetch(0, out, FetchKind::OrderedOverlap);
        p.execute(|_| Ok(()));
        let err = graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .err()
            .expect("OrderedOverlap must fail without framebuffer_fetch");
        assert!(err.0.contains("OrderedOverlap"));
    }
}

#[test]
fn state_machine_handles_mip_chain_lookahead_read_merge_and_uav_overlap() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    cache.synthesize_barriers_always = true;
    let mut encoder = device.encoder();
    let mut env = ();

    {
        let mut graph = cache.begin_frame::<()>();
        let mips = graph.create_texture(
            "MipPyramid",
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float).with_mips(3),
        );
        let buf = graph.create_buffer("WorkBuf", RgBufferDesc::new(512));

        // Pass 0 writes mip 0 and UAV buffer
        {
            let mut p = graph.add_compute_pass("SeedMip0");
            p.never_cull();
            p.write_texture_subresource(
                mips,
                SubresourceRange::mip(0),
                ResourceStateFlags::STORAGE_WRITE_CS,
            );
            p.write_buffer(buf, ResourceStateFlags::STORAGE_WRITE_CS);
            p.execute(|_| Ok(()));
        }
        // Pass 1 reads mip 0 and writes mip 1 in the SAME pass (legal!) + writes UAV buffer (needs UAV barrier)
        {
            let mut p = graph.add_compute_pass("Downsample0To1");
            p.never_cull();
            let r0 = p.read_texture_subresource(
                mips,
                SubresourceRange::mip(0),
                ResourceStateFlags::SHADER_READ_CS,
            );
            let w1 = p.write_texture_subresource(
                mips,
                SubresourceRange::mip(1),
                ResourceStateFlags::STORAGE_WRITE_CS,
            );
            p.write_buffer(buf, ResourceStateFlags::STORAGE_WRITE_CS);
            p.execute(move |ctx| {
                let _ = ctx.texture_srv(r0)?;
                let _ = ctx.texture_uav(w1)?;
                Ok(())
            });
        }
        // Pass 2 writes UAV buffer WITH AllowUavOverlap (no UAV barrier!)
        {
            let mut p = graph.add_compute_pass("OverlapUavWrite");
            p.never_cull().allow_uav_overlap();
            p.write_buffer(buf, ResourceStateFlags::STORAGE_WRITE_CS);
            p.execute(|_| Ok(()));
        }
        // Pass 3 reads mip 1 in PS, Pass 4 reads mip 1 in CS -> Look-Ahead merges into 1 transition!
        {
            let mut p = graph.add_raster_pass("ReadMip1Ps");
            p.never_cull();
            p.read_texture_subresource(
                mips,
                SubresourceRange::mip(1),
                ResourceStateFlags::SHADER_READ_PS,
            );
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_compute_pass("ReadMip1Cs");
            p.never_cull();
            p.read_texture_subresource(
                mips,
                SubresourceRange::mip(1),
                ResourceStateFlags::SHADER_READ_CS,
            );
            p.execute(|_| Ok(()));
        }

        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
    }

    // Pass 1 must have a UAV barrier for `buf`, Pass 2 must NOT!
    let uav_pass1 = cache
        .barriers
        .iter()
        .any(|b| b.pass_id == 1 && b.kind == BarrierKind::Uav);
    let uav_pass2 = cache
        .barriers
        .iter()
        .any(|b| b.pass_id == 2 && b.kind == BarrierKind::Uav);
    assert!(uav_pass1, "expected UAV barrier on pass 1");
    assert!(!uav_pass2, "AllowUavOverlap should suppress UAV barrier on pass 2");

    // Look-Ahead read promotion: Pass 3 transitions mip 1 to SHADER_READ_PS | SHADER_READ_CS, Pass 4 needs 0 barriers!
    let pass3_mip1 = cache.barriers.iter().find(|b| {
        b.pass_id == 3 && matches!(b.resource, ResourceRef::Texture(_)) && b.subresource == SubresourceRange::mip(1)
    });
    assert!(
        pass3_mip1.is_some_and(|b| {
            b.new_state
                .contains(ResourceStateFlags::SHADER_READ_PS | ResourceStateFlags::SHADER_READ_CS)
        }),
        "expected Look-Ahead combined read state on pass 3"
    );
    let pass4_mip1 = cache.barriers.iter().find(|b| {
        b.pass_id == 4 && matches!(b.resource, ResourceRef::Texture(_))
    });
    assert!(pass4_mip1.is_none(), "pass 4 should need zero transition barriers");
}

#[test]
fn transient_pool_reuses_non_overlapping_textures_and_suballocates_buffer_slices() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let mut encoder = device.encoder();
    let mut slices: Vec<(u64, u64)> = Vec::new();

    {
        let mut graph = cache.begin_frame::<Vec<(u64, u64)>>();
        let out = graph.import_texture(
            "Out",
            None,
            gfx::TextureView::new(device.id(), "out"),
            RgTextureDesc::d2(128, 128, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        // Chain A -> B -> C -> Out: A is dead after Pass 1, so C can reuse A's physical texture!
        let a = graph.create_texture("A", RgTextureDesc::d2(128, 128, gfx::Format::Rgba16Float));
        let b = graph.create_texture("B", RgTextureDesc::d2(128, 128, gfx::Format::Rgba16Float));
        let c = graph.create_texture("C", RgTextureDesc::d2(128, 128, gfx::Format::Rgba16Float));

        // Two overlapping transient buffers should sub-allocate distinct offsets from one backing slab!
        let buf1 = graph.create_buffer("Buf1", RgBufferDesc::new(256));
        let buf2 = graph.create_buffer("Buf2", RgBufferDesc::new(512));

        {
            let mut p = graph.add_raster_pass("Pass0");
            p.use_color_target(0, a, AttachmentAccess::WriteOverwrite);
            let w1 = p.write_buffer(buf1, ResourceStateFlags::STORAGE_WRITE_CS);
            let w2 = p.write_buffer(buf2, ResourceStateFlags::STORAGE_WRITE_CS);
            p.execute(move |ctx| {
                let s1 = ctx.buffer_write(w1)?;
                let s2 = ctx.buffer_write(w2)?;
                assert!(s1.buffer.same_resource(&s2.buffer));
                assert_ne!(s1.offset, s2.offset);
                let (o1, l1) = (s1.offset, s1.size);
                let (o2, l2) = (s2.offset, s2.size);
                ctx.env_mut().push((o1, l1));
                ctx.env_mut().push((o2, l2));
                Ok(())
            });
        }
        {
            let mut p = graph.add_raster_pass("Pass1");
            let _ra = p.read_texture(a, ResourceStateFlags::SHADER_READ_PS);
            let _rb1 = p.read_buffer(buf1, ResourceStateFlags::SHADER_READ_CS);
            let _rb2 = p.read_buffer(buf2, ResourceStateFlags::SHADER_READ_CS);
            p.use_color_target(0, b, AttachmentAccess::WriteOverwrite);
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_raster_pass("Pass2");
            let _rb = p.read_texture(b, ResourceStateFlags::SHADER_READ_PS);
            p.use_color_target(0, c, AttachmentAccess::WriteOverwrite);
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_raster_pass("Pass3");
            let _rc = p.read_texture(c, ResourceStateFlags::SHADER_READ_PS);
            p.use_color_target(0, out, AttachmentAccess::WriteOverwrite);
            p.execute(|_| Ok(()));
        }

        graph
            .compile_and_execute(&device, &mut encoder, &mut slices)
            .unwrap();
    }

    assert_eq!(slices.len(), 2);
    // 3 logical Rgba16Float textures (A, B, C) must reuse down to only 2 physical textures!
    assert_eq!(device.created_textures.borrow().len(), 2);
    assert_eq!(
        cache.textures[1].pool_slot_id,
        cache.textures[3].pool_slot_id
    );
    assert!(cache.textures[1].pool_slot_id.is_some());
    // 2 transient buffers sub-allocated from 1 backing slab!
    assert_eq!(device.created_buffers.borrow().len(), 1);

    // Idle GC drops unused slots after max_idle_frames empty frames.
    for _ in 0..3 {
        let mut enc = device.encoder();
        let mut empty_env = Vec::new();
        let graph = cache.begin_frame::<Vec<(u64, u64)>>();
        graph
            .compile_and_execute(&device, &mut enc, &mut empty_env)
            .unwrap();
        cache.commit_frame_submission(2);
    }
    assert!(cache.allocator.debug_slot_records().is_empty());
}

#[test]
fn depth_stencil_dual_aspect_split_and_refold_produces_independent_barriers() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    cache.synthesize_barriers_always = true;
    let mut encoder = device.encoder();
    let mut env = ();

    {
        let mut graph = cache.begin_frame::<()>();
        let ds = graph.create_texture(
            "DepthStencil",
            RgTextureDesc::d2(64, 64, gfx::Format::Depth32Float),
        );
        // Pass 0 writes whole DepthStencil
        {
            let mut p = graph.add_raster_pass("PreDepth");
            p.never_cull();
            p.use_depth_stencil(ds, AttachmentAccess::WriteClear(1.0));
            p.execute(|_| Ok(()));
        }
        // Pass 1 reads Depth aspect while writing Stencil aspect independently (no conflict!)
        {
            let mut p = graph.add_raster_pass("DecalStencil");
            p.never_cull();
            p.read_texture_subresource(
                ds,
                SubresourceRange::depth_only(),
                ResourceStateFlags::DEPTH_STENCIL_READ | ResourceStateFlags::SHADER_READ_PS,
            );
            p.write_texture_subresource(
                ds,
                SubresourceRange::stencil_only(),
                ResourceStateFlags::DEPTH_STENCIL_WRITE,
            );
            p.execute(|_| Ok(()));
        }
        // Pass 2 reads whole resource -> re-folds back to Whole state
        {
            let mut p = graph.add_compute_pass("SampleWhole");
            p.never_cull();
            p.read_texture(ds, ResourceStateFlags::SHADER_READ_CS);
            p.execute(|_| Ok(()));
        }

        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
    }

    assert!(cache.barriers.iter().any(|b| {
        b.pass_id == 1 && b.subresource.aspect == RgTextureAspect::Depth
    }));
}

#[test]
fn snapshot_flxrg001_encodes_decodes_and_skips_when_capture_off() {
    let device = FakeDevice::mobile_tbdr();
    let mut cache = RenderGraphCache::default();

    // Off mode produces zero snapshot bytes.
    assert_eq!(cache.capture_mode(), RgCaptureMode::Off);
    {
        let mut encoder = device.encoder();
        let mut env = ();
        let mut graph = cache.begin_frame::<()>();
        let rt = graph.create_texture("Rt", RgTextureDesc::d2(64, 64, gfx::Format::Rgba8));
        let mut p = graph.add_raster_pass("Solo");
        p.never_cull();
        p.use_color_target(0, rt, AttachmentAccess::WriteClear([0.0; 4]));
        p.execute(|_| Ok(()));
        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
    }
    assert!(cache.last_snapshot_bytes().is_none());

    // CaptureNextFrame encodes FLXRG001 and resets mode back to Off.
    cache.set_capture_mode(RgCaptureMode::CaptureNextFrame);
    {
        let mut encoder = device.encoder();
        let mut env = ();
        let mut graph = cache.begin_frame::<()>();
        let out = graph.import_texture(
            "Backbuffer",
            None,
            gfx::TextureView::new(device.id(), "bb"),
            RgTextureDesc::d2(128, 128, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        let depth = graph.create_texture(
            "SceneDepth",
            RgTextureDesc::d2(128, 128, gfx::Format::Depth32Float),
        );
        let dead = graph.create_texture("Unused", RgTextureDesc::d2(32, 32, gfx::Format::Rgba8));
        graph.with_scope("MainCamera", |g| {
            let mut p0 = g.add_raster_pass("DeadPass");
            p0.use_color_target(0, dead, AttachmentAccess::WriteClear([0.0; 4]));
            p0.execute(|_| Ok(()));

            let mut p1 = g.add_raster_pass("BasePass");
            p1.use_color_target(0, out, AttachmentAccess::WriteClear([0.0; 4]));
            p1.use_depth_stencil(depth, AttachmentAccess::WriteClear(1.0));
            p1.execute(|_| Ok(()));
        });
        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
    }

    assert_eq!(cache.capture_mode(), RgCaptureMode::Off);
    let bytes = cache
        .last_snapshot_bytes()
        .expect("CaptureNextFrame must produce FLXRG001 bytes");
    assert_eq!(&bytes[0..8], b"FLXRG001");
    assert!(bytes.len() >= 56);

    let decoded = RgDebugSnapshot::decode_binary(bytes).unwrap();
    assert_eq!(decoded.version, 1);
    assert!(decoded.transient_attachments);
    assert_eq!(decoded.scopes.len(), 2);
    assert_eq!(decoded.passes.len(), 2);
    assert!(decoded.passes[0].is_culled);
    assert!(!decoded.passes[1].is_culled);
    assert_eq!(decoded.passes[1].name, "BasePass");
    let depth_res = decoded
        .resources
        .iter()
        .find(|r| r.name == "SceneDepth")
        .unwrap();
    assert!(depth_res.is_memoryless);
    assert!(depth_res.memoryless_eligible);

    // Negative cases: bad magic and truncated payload must return Err.
    let mut bad_magic = bytes.to_vec();
    bad_magic[0] = b'X';
    assert!(RgDebugSnapshot::decode_binary(&bad_magic).is_err());
    assert!(RgDebugSnapshot::decode_binary(&bytes[..20]).is_err());
}

#[cfg(feature = "profiler")]
#[test]
fn merged_render_pass_attaches_member_names_without_splitting_or_altering_flxrg001() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    cache.set_capture_mode(RgCaptureMode::CaptureNextFrame);

    let mut encoder = device.encoder();
    encoder.set_profile_frame(77);
    let mut env = ();
    {
        let mut graph = cache.begin_frame::<()>();
        let out = graph.import_texture(
            "Backbuffer",
            None,
            gfx::TextureView::new(device.id(), "bb"),
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        let dead = graph.create_texture("DeadTex", RgTextureDesc::d2(16, 16, gfx::Format::Rgba8));
        graph.with_scope("View_0", |g| {
            let mut p_dead = g.add_raster_pass("CulledPass");
            p_dead.use_color_target(0, dead, AttachmentAccess::WriteClear([0.0; 4]));
            p_dead.execute(|_| Ok(()));

            let mut p1 = g.add_raster_pass("ForwardOpaque");
            p1.use_color_target(0, out, AttachmentAccess::WriteClear([0.0; 4]));
            p1.execute(|_| Ok(()));

            let mut p2 = g.add_raster_pass("Skybox");
            p2.use_color_target(0, out, AttachmentAccess::ReadModifyWrite);
            p2.execute(|_| Ok(()));
        });
        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
    }

    let cb = encoder.finish();
    assert_eq!(cb.profile_frame_id(), Some(77));
    let cmds = cb.into_commands(device.id()).unwrap();
    assert_eq!(cmds.len(), 3);
    assert!(matches!(&cmds[0], gpu::Command::PushDebugGroup(name) if name == "View_0"));
    assert!(matches!(&cmds[2], gpu::Command::PopDebugGroup));
    let gpu::Command::Render {
        label,
        profile_meta,
        ..
    } = &cmds[1]
    else {
        panic!("expected merged Render command");
    };
    assert_eq!(label, "ForwardOpaque+1passes");
    let meta = profile_meta.as_ref().expect("merged pass must attach profile_meta");
    assert_eq!(meta.group, "View_0");
    assert_eq!(meta.member_passes, vec!["ForwardOpaque", "Skybox"]);

    // Verify FLXRG001 snapshot remains bit-compatible with gpu_time_ms == None.
    let snap = RgDebugSnapshot::decode_binary(cache.last_snapshot_bytes().unwrap()).unwrap();
    assert!(snap.passes.iter().all(|p| p.gpu_time_ms.is_none()));
    assert!(snap.passes.iter().any(|p| p.name == "CulledPass" && p.is_culled));
}

#[test]
fn strict_validation_rejects_cross_pass_token_and_same_pass_conflict_and_immediate_mode_matches() {
    let device = FakeDevice::default_wgpu_like();

    // 1. Cross-pass token misuse rejected
    {
        let mut cache = RenderGraphCache::default();
        cache.strict_validation = true;
        let mut encoder = device.encoder();
        let mut env = ();
        let mut graph = cache.begin_frame::<()>();
        let tex = graph.create_texture("T", RgTextureDesc::d2(32, 32, gfx::Format::Rgba8));
        let mut p0 = graph.add_raster_pass("P0");
        p0.never_cull();
        p0.use_color_target(0, tex, AttachmentAccess::WriteOverwrite);
        p0.execute(|_| Ok(()));

        let mut p1 = graph.add_compute_pass("P1");
        p1.never_cull();
        let p1_token = p1.read_texture(tex, ResourceStateFlags::SHADER_READ_CS);
        p1.execute(|_| Ok(()));

        let mut p2 = graph.add_compute_pass("P2");
        p2.never_cull();
        // Deliberately misuse p1_token inside P2!
        p2.execute(move |ctx| {
            let _ = ctx.texture_srv(p1_token)?;
            Ok(())
        });

        let err = graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .err()
            .expect("cross-pass token misuse must fail");
        assert!(err.0.contains("cannot be used inside pass"));
    }

    // 2. Same-pass overlapping read+write conflict rejected
    {
        let mut cache = RenderGraphCache::default();
        cache.strict_validation = true;
        let mut encoder = device.encoder();
        let mut env = ();
        let mut graph = cache.begin_frame::<()>();
        let tex = graph.create_texture("Conflict", RgTextureDesc::d2(32, 32, gfx::Format::Rgba8));
        let mut p0 = graph.add_raster_pass("Init");
        p0.use_color_target(0, tex, AttachmentAccess::WriteClear([0.0; 4]));
        p0.execute(|_| Ok(()));

        let mut p1 = graph.add_raster_pass("Bad");
        p1.never_cull();
        p1.read_texture(tex, ResourceStateFlags::SHADER_READ_PS);
        p1.use_color_target(0, tex, AttachmentAccess::ReadModifyWrite);
        p1.execute(|_| Ok(()));

        let err = graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .err()
            .expect("same-pass read+write conflict must fail");
        assert!(err.0.contains("conflict") || err.0.contains("COLOR_ATTACHMENT_WRITE"));
    }

    // 3. ImmediateMode executes passes directly without merging and matches execution order
    {
        let mut cache = RenderGraphCache::default();
        cache.immediate_mode = true;
        let mut encoder = device.encoder();
        let mut order = Vec::new();
        let mut graph = cache.begin_frame::<Vec<&'static str>>();
        let rt = graph.create_texture("ImmRt", RgTextureDesc::d2(64, 64, gfx::Format::Rgba8));
        let mut p0 = graph.add_raster_pass("Imm0");
        p0.never_cull();
        p0.use_color_target(0, rt, AttachmentAccess::WriteClear([0.0; 4]));
        p0.execute(|ctx| {
            ctx.env_mut().push("Imm0");
            Ok(())
        });
        let mut p1 = graph.add_raster_pass("Imm1");
        p1.never_cull();
        p1.use_color_target(0, rt, AttachmentAccess::ReadModifyWrite);
        p1.execute(|ctx| {
            ctx.env_mut().push("Imm1");
            Ok(())
        });
        let outputs = graph
            .compile_and_execute(&device, &mut encoder, &mut order)
            .unwrap();
        assert_eq!(order, vec!["Imm0", "Imm1"]);
        // Immediate mode keeps passes unmerged (2 individual RenderPasses)
        assert_eq!(outputs.render_pass_group_count(), 2);
    }
}

#[test]
fn aliasing_barrier_maps_to_original_pass_id_when_earlier_pass_is_culled() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    cache.set_capture_mode(RgCaptureMode::Live);
    let mut encoder = device.encoder();
    let mut env = ();

    {
        let mut graph = cache.begin_frame::<()>();
        let desc = RgTextureDesc::d2(128, 128, gfx::Format::Rgba16Float);
        let dead_tex = graph.create_texture("DeadTex", desc);
        let tex_a = graph.create_texture("TexA", desc);
        let tex_b = graph.create_texture("TexB", desc);
        let out_tex = graph.create_texture("OutTex", RgTextureDesc::d2(64, 64, gfx::Format::Rgba8));

        // Pass 0 (culled) -> shifts exec_order behind PassNode::id for all subsequent passes
        {
            let mut p = graph.add_raster_pass("DeadEarly");
            p.use_color_target(0, dead_tex, AttachmentAccess::WriteClear([0.0; 4]));
            p.execute(|_| Ok(()));
        }
        // Pass 1 (id=1, exec_order=0): writes TexA
        {
            let mut p = graph.add_raster_pass("WriteA");
            p.use_color_target(0, tex_a, AttachmentAccess::WriteClear([0.0; 4]));
            p.execute(|_| Ok(()));
        }
        // Pass 2 (id=2, exec_order=1): consumes TexA -> ends TexA lifetime at exec_order=1
        {
            let mut p = graph.add_raster_pass("ConsumeA");
            p.read_texture(tex_a, ResourceStateFlags::SHADER_READ_PS);
            p.use_color_target(0, out_tex, AttachmentAccess::WriteClear([0.0; 4]));
            p.execute(|_| Ok(()));
        }
        // Pass 3 (id=3, exec_order=2): writes TexB, reusing TexA's pool slot!
        {
            let mut p = graph.add_raster_pass("WriteB");
            p.use_color_target(0, tex_b, AttachmentAccess::WriteClear([0.0; 4]));
            p.execute(|_| Ok(()));
        }
        // Pass 4 (id=4, exec_order=3): consumes TexB & keeps chain alive
        {
            let mut p = graph.add_raster_pass("ConsumeB");
            p.never_cull();
            p.read_texture(tex_b, ResourceStateFlags::SHADER_READ_PS);
            p.use_color_target(0, out_tex, AttachmentAccess::ReadModifyWrite);
            p.execute(|_| Ok(()));
        }

        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
    }

    let bytes = cache.last_snapshot_bytes().expect("live snapshot expected");
    let snap = RgDebugSnapshot::decode_binary(bytes).unwrap();
    let alias_barriers: Vec<_> = snap.barriers.iter().filter(|b| b.kind == 2).collect();
    assert!(
        !alias_barriers.is_empty(),
        "expected an Aliasing barrier when TexB reuses TexA's slot"
    );
    assert_eq!(
        alias_barriers[0].pass_id,
        Some(3),
        "Aliasing barrier must attach to original PassNode::id (3 = WriteB), not exec_order (2 = ConsumeA)"
    );
    assert!(
        snap.passes[3].barrier_count > 0,
        "WriteB (id=3) must own the Aliasing barrier in decoded snapshot"
    );
}

#[test]
fn compile_respects_load_op_dont_care_capability() {
    let run = |load_op_dont_care: bool| {
        let mut caps = FakeDevice::default_wgpu_like().caps;
        caps.load_op_dont_care = load_op_dont_care;
        let device = FakeDevice::new(caps);
        let mut cache = RenderGraphCache::default();
        let mut encoder = device.encoder();
        let mut env = ();
        {
            let mut graph = cache.begin_frame::<()>();
            let color = graph.create_texture("Color", RgTextureDesc::d2(64, 64, gfx::Format::Rgba8));
            let depth =
                graph.create_texture("Depth", RgTextureDesc::d2(64, 64, gfx::Format::Depth32Float));
            let mut p = graph.add_raster_pass("Overwrite");
            p.never_cull();
            p.use_color_target(0, color, AttachmentAccess::WriteOverwrite);
            p.use_depth_stencil(depth, AttachmentAccess::WriteOverwrite);
            p.execute(|_| Ok(()));
            graph
                .compile_and_execute(&device, &mut encoder, &mut env)
                .unwrap();
        }
        let color_ct = cache.color_targets[0].clone();
        let depth_dt = cache.rp_groups[0].depth_target.clone().unwrap();
        (color_ct, depth_dt)
    };

    let (color_no, depth_no) = run(false);
    assert_eq!(color_no.resolved_load, gpu::LoadOp::Load);
    assert!(!color_no.load_opt_dont_care);
    assert_eq!(depth_no.resolved_ops.unwrap().0, gpu::LoadOp::Load);
    assert!(!depth_no.load_opt_dont_care);

    let (color_yes, depth_yes) = run(true);
    assert_eq!(color_yes.resolved_load, gpu::LoadOp::DontCare);
    assert!(color_yes.load_opt_dont_care);
    assert_eq!(depth_yes.resolved_ops.unwrap().0, gpu::LoadOp::DontCare);
    assert!(depth_yes.load_opt_dont_care);
}

#[test]
fn barriers_are_synthesized_only_when_capturing_or_explicitly_enabled() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let run_once = |cache: &mut RenderGraphCache| {
        let mut encoder = device.encoder();
        let mut env = ();
        let mut graph = cache.begin_frame::<()>();
        let tex = graph.create_texture("Tex", RgTextureDesc::d2(64, 64, gfx::Format::Rgba8));
        {
            let mut p = graph.add_raster_pass("Write");
            p.use_color_target(0, tex, AttachmentAccess::WriteClear([0.0; 4]));
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_compute_pass("Read");
            p.never_cull();
            p.read_texture(tex, ResourceStateFlags::SHADER_READ_CS);
            p.execute(|_| Ok(()));
        }
        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
    };

    assert_eq!(cache.capture_mode(), RgCaptureMode::Off);
    run_once(&mut cache);
    assert!(
        cache.barriers.is_empty(),
        "default Off capture mode on implicit-barrier backend should skip barrier synthesis"
    );

    cache.set_capture_mode(RgCaptureMode::Live);
    run_once(&mut cache);
    assert!(
        !cache.barriers.is_empty(),
        "Live capture mode must synthesize barriers for snapshot diagnostics"
    );
}

#[test]
fn pass_builder_rejects_stale_cross_frame_handle_at_declaration_even_as_attachment_only() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let (stale_tex, stale_buf) = {
        let mut graph = cache.begin_frame::<()>();
        let t = graph.create_texture("OldTex", RgTextureDesc::d2(32, 32, gfx::Format::Rgba8));
        let b = graph.create_buffer("OldBuf", RgBufferDesc::new(256));
        (t, b)
    };

    // Frame 2: stale texture used ONLY as color attachment (execute never touches any token)
    {
        let mut encoder = device.encoder();
        let mut env = ();
        let mut graph = cache.begin_frame::<()>();
        let mut p = graph.add_raster_pass("StaleAttachment");
        p.never_cull();
        p.use_color_target(0, stale_tex, AttachmentAccess::WriteClear([0.0; 4]));
        p.execute(|_| Ok(()));
        let err = graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .err()
            .expect("stale attachment handle must be rejected");
        assert!(
            err.0.contains("stale"),
            "unexpected error message: {}",
            err.0
        );
    }

    // Frame 3: stale buffer used in read_buffer (execute never touches token)
    {
        let mut encoder = device.encoder();
        let mut env = ();
        let mut graph = cache.begin_frame::<()>();
        let mut p = graph.add_compute_pass("StaleBufRead");
        p.never_cull();
        p.read_buffer(stale_buf, ResourceStateFlags::SHADER_READ_CS);
        p.execute(|_| Ok(()));
        let err = graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .err()
            .expect("stale buffer handle must be rejected");
        assert!(
            err.0.contains("stale"),
            "unexpected error message: {}",
            err.0
        );
    }
}

#[test]
fn bind_group_cache_reuses_across_frames_and_distinguishes_resources() {
    #[derive(RgPassParams)]
    struct SampleTex {
        #[rg(read_ps, name = "src")]
        src: RgHandle<TextureTag>,
    }

    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let layout = device
        .bind_group_layout(&[gpu::BindingLayoutEntry::new(
            0,
            gpu::ShaderStages::FRAGMENT,
            gpu::BindingKind::Texture2D,
        )])
        .unwrap();
    let layout_b = device
        .bind_group_layout(&[gpu::BindingLayoutEntry::new(
            0,
            gpu::ShaderStages::VERTEX | gpu::ShaderStages::FRAGMENT,
            gpu::BindingKind::Texture2D,
        )])
        .unwrap();
    let reflection = vec![crate::fileloader::shader::Binding {
        group: 0,
        binding: 0,
        name: "src".into(),
        kind: crate::fileloader::shader::BindingKind::Texture2D,
        stages: vec![crate::fileloader::shader::Stage::Fragment],
        minimum_size: None,
        fields: Vec::new(),
    }];
    let ext_tex = device
        .texture(gpu::TextureDesc {
            size: [32, 32, 1],
            dimension: gfx::Dimension::D2,
            format: gfx::Format::Rgba8,
            usage: gpu::TextureUsage::SAMPLED,
            mip_levels: 1,
            samples: 1,
        })
        .unwrap();
    let ext_view_a = device.view(&ext_tex).unwrap();
    let ext_view_b = device.view(&ext_tex).unwrap();

    let run_frame = |cache: &mut RenderGraphCache,
                     view: &gfx::TextureView,
                     lay: &gpu::BindGroupLayout| {
        let mut encoder = device.encoder();
        let mut env = ();
        let mut graph = cache.begin_frame::<()>();
        let h = graph.import_texture(
            "Src",
            Some(ext_tex.clone()),
            view.clone(),
            RgTextureDesc::d2(32, 32, gfx::Format::Rgba8),
            ResourceStateFlags::SHADER_READ_PS,
            ResourceStateFlags::SHADER_READ_PS,
        );
        let lay_c = lay.clone();
        let refl_c = reflection.clone();
        let mut p = graph.add_raster_pass("Sample");
        p.never_cull();
        let bound = p.bind_params(SampleTex { src: h }).unwrap();
        p.execute(move |ctx| {
            let _ = ctx.build_params_bind_group::<SampleTex>(&bound, &lay_c, &refl_c)?;
            Ok(())
        });
        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
        cache.commit_frame_submission(2);
    };

    // Frame 1 & Frame 2 with identical view & layout -> bind_group built ONLY once!
    run_frame(&mut cache, &ext_view_a, &layout);
    assert_eq!(*device.created_bind_groups.borrow(), 1);
    run_frame(&mut cache, &ext_view_a, &layout);
    assert_eq!(
        *device.created_bind_groups.borrow(),
        1,
        "bind group cache must reuse identical bindings across frames"
    );

    // Changing texture view or layout must rebuild (no false cache hit)
    run_frame(&mut cache, &ext_view_b, &layout);
    assert_eq!(*device.created_bind_groups.borrow(), 2);
    run_frame(&mut cache, &ext_view_b, &layout_b);
    assert_eq!(*device.created_bind_groups.borrow(), 3);
    assert_eq!(cache.bind_cache.entry_count(), 3);

    // Idle GC evicts entries unused for > max_idle_frames empty frames
    for _ in 0..3 {
        let mut encoder = device.encoder();
        let mut env = ();
        let graph = cache.begin_frame::<()>();
        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
        cache.commit_frame_submission(2);
    }
    assert_eq!(
        cache.bind_cache.entry_count(),
        0,
        "bind group cache must evict idle entries after max_idle_frames"
    );

    // build_named_bind_group + build_params_bind_group_with + split_raster_resources_and_env
    struct TestEnv {
        layout: gpu::BindGroupLayout,
        reflection: Vec<crate::fileloader::shader::Binding>,
        seen_views: usize,
    }
    let mut env = TestEnv {
        layout: layout.clone(),
        reflection: reflection.clone(),
        seen_views: 0,
    };
    let before_named = *device.created_bind_groups.borrow();
    for _ in 0..2 {
        let mut encoder = device.encoder();
        let mut graph = cache.begin_frame::<TestEnv>();
        let h = graph.import_texture(
            "Src",
            Some(ext_tex.clone()),
            ext_view_a.clone(),
            RgTextureDesc::d2(32, 32, gfx::Format::Rgba8),
            ResourceStateFlags::SHADER_READ_PS,
            ResourceStateFlags::SHADER_READ_PS,
        );
        let rt = graph.create_texture("Rt", RgTextureDesc::d2(32, 32, gfx::Format::Rgba8));
        let mut p = graph.add_raster_pass("NamedAndSplit");
        p.never_cull();
        let tok = p.read_texture(h, ResourceStateFlags::SHADER_READ_PS);
        p.use_color_target(0, rt, AttachmentAccess::WriteClear([0.0; 4]));
        let expected_view = ext_view_a.clone();
        p.execute(move |ctx| {
            let bindings = ctx.build_named_bind_group(
                |e| Ok((&e.layout, &e.reflection)),
                |res, _e, binder| {
                    binder.bind_texture("src", res.texture_srv(tok)?);
                    Ok(())
                },
            )?;
            let (rp, res, e) = ctx.split_raster_resources_and_env()?;
            let view = res.texture_srv(tok)?;
            assert!(view.same_resource(&expected_view));
            e.seen_views += 1;
            rp.set_bind_group(0, &bindings);
            Ok(())
        });
        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
        cache.commit_frame_submission(2);
    }
    assert_eq!(env.seen_views, 2);
    assert_eq!(
        *device.created_bind_groups.borrow(),
        before_named + 1,
        "build_named_bind_group must hit cross-frame cache on frame 2"
    );

    // Switching to another device clears cached entries immediately
    let device2 = FakeDevice::default_wgpu_like();
    let layout2 = device2.bind_group_layout(&[]).unwrap();
    let tex2 = device2
        .texture(gpu::TextureDesc {
            size: [32, 32, 1],
            dimension: gfx::Dimension::D2,
            format: gfx::Format::Rgba8,
            usage: gpu::TextureUsage::SAMPLED,
            mip_levels: 1,
            samples: 1,
        })
        .unwrap();
    let view2 = device2.view(&tex2).unwrap();
    let mut env2 = TestEnv {
        layout: layout2,
        reflection,
        seen_views: 0,
    };
    {
        let mut encoder = device2.encoder();
        let mut graph = cache.begin_frame::<TestEnv>();
        let h = graph.import_texture(
            "Src2",
            Some(tex2),
            view2,
            RgTextureDesc::d2(32, 32, gfx::Format::Rgba8),
            ResourceStateFlags::SHADER_READ_PS,
            ResourceStateFlags::SHADER_READ_PS,
        );
        let mut p = graph.add_raster_pass("SwitchDevice");
        p.never_cull();
        let bound = p.bind_params(SampleTex { src: h }).unwrap();
        p.execute(move |ctx| {
            let _ = ctx.build_params_bind_group_with::<SampleTex, _>(&bound, |e| {
                Ok((&e.layout, &e.reflection))
            })?;
            Ok(())
        });
        graph
            .compile_and_execute(&device2, &mut encoder, &mut env2)
            .unwrap();
    }
    assert_eq!(*device2.created_bind_groups.borrow(), 1);
    assert_eq!(cache.bind_cache.entry_count(), 1);
}

#[test]
fn keyed_history_slots_isolate_views_and_retire_departed_views_to_pool() {
    use std::collections::HashSet;

    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let desc = RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float);
    let read = ResourceStateFlags::SHADER_READ_PS;

    let write_view_history = |cache: &mut RenderGraphCache,
                              view_key: u64,
                              slot_name: &'static str|
     -> (RgHistorySlot, bool) {
        let mut encoder = device.encoder();
        let mut env = ();
        let mut graph = cache.begin_frame::<()>();
        let slot = graph.history_slot(view_key, slot_name, HistoryReuseMode::ExactMatch);
        let imp = graph
            .import_history(&device, "Prev", slot, desc, HistoryFallback::Black)
            .unwrap();
        let next = graph.create_texture("Next", desc);
        {
            let mut p = graph.add_raster_pass("Temporal");
            p.read_texture(imp.handle, read);
            p.use_color_target(0, next, AttachmentAccess::WriteOverwrite);
            p.execute(|_| Ok(()));
        }
        graph.extract_history(next, slot, read).unwrap();
        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
        (slot, imp.is_valid)
    };

    // Frame 1: view 10 & view 20 each allocate their own named slot (first frame invalid)
    let (s10_a, valid10_1) = write_view_history(&mut cache, 10, "ext_temporal");
    assert!(!valid10_1);
    cache.commit_frame_submission(4);
    let (s20_a, valid20_1) = write_view_history(&mut cache, 20, "ext_temporal");
    assert!(!valid20_1);
    assert_ne!(s10_a.slot_id(), s20_a.slot_id());
    cache.commit_frame_submission(4);
    assert_eq!(cache.history().keyed_slot_count(), 2);

    // Frame 2: same (view_key, slot_name) returns identical slot and imports valid previous history
    let (s10_b, valid10_2) = write_view_history(&mut cache, 10, "ext_temporal");
    assert_eq!(s10_a.slot_id(), s10_b.slot_id());
    assert!(valid10_2);
    // Rollback must preserve committed history for view 10
    cache.rollback_frame_submission();
    assert!(cache.history().get(s10_a).is_some());

    // Retire departed view 20 while keeping view 10 active -> retired storage returns to pool
    let active: HashSet<u64> = [10].into_iter().collect();
    cache.retire_missing_view_histories(&active);
    assert_eq!(cache.history().keyed_slot_count(), 1);
    assert!(cache.history().get(s10_a).is_some());
    assert!(cache.history().get(s20_a).is_none());

    // A brand-new view 30 reuses view 20's retired physical history texture (0 new allocations!)
    let created_before = device.created_textures.borrow().len();
    let (_s30, valid30) = write_view_history(&mut cache, 30, "ext_temporal");
    assert!(!valid30);
    assert_eq!(
        device.created_textures.borrow().len(),
        created_before,
        "new view should reuse retired history storage from departed view 20"
    );
}

#[test]
fn renderer_list_empty_pass_culls_and_cascades_upstream_raw_while_preserving_clear_pass() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let desc = RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float);
    let out_tex = device
        .texture(gpu::TextureDesc {
            size: [64, 64, 1],
            dimension: gfx::Dimension::D2,
            format: gfx::Format::Rgba8,
            usage: gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::SAMPLED,
            mip_levels: 1,
            samples: 1,
        })
        .unwrap();
    let out_view = device.view(&out_tex).unwrap();

    // Case 1: ForwardOpaque (empty, KeepPassIfEmpty) + Skybox + OpaqueSnapshot + Transparent (empty, CullPassIfEmpty) + ToneMap
    // -> Transparent is culled, OpaqueSnapshot is cascade-culled, ForwardOpaque keeps clear and merges with Skybox,
    //    and prepare_lists receives NO alive lists!
    {
        let mut graph = cache.begin_frame::<Vec<u16>>();
        let color = graph.create_texture("SceneColor", desc);
        let snap = graph.create_texture("OpaqueSnapshot", desc);
        let output = graph.import_texture(
            "Output",
            Some(out_tex.clone()),
            out_view.clone(),
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::SHADER_READ_PS,
        );
        let opaque_list = graph.register_renderer_list("OpaqueList", 0);
        let trans_list = graph.register_renderer_list("TransparentList", 0);

        let mut p_opaque = graph.add_raster_pass("ForwardOpaque");
        let opaque_tok =
            p_opaque.use_renderer_list(opaque_list, RendererListCullPolicy::KeepPassIfEmpty);
        p_opaque.use_color_target(0, color, AttachmentAccess::WriteClear([0.1, 0.2, 0.3, 1.0]));
        p_opaque.execute(move |ctx| {
            assert_eq!(ctx.renderer_list_id(opaque_tok)?, None);
            Ok(())
        });

        let mut p_sky = graph.add_raster_pass("Skybox");
        p_sky.use_color_target(0, color, AttachmentAccess::ReadModifyWrite);
        p_sky.execute(|_| Ok(()));

        let mut p_snap = graph.add_raster_pass("OpaqueSnapshot");
        p_snap.read_texture(color, ResourceStateFlags::SHADER_READ_PS);
        p_snap.use_color_target(0, snap, AttachmentAccess::WriteOverwrite);
        p_snap.execute(|_| Ok(()));

        let mut p_trans = graph.add_raster_pass("Transparent");
        let _trans_tok =
            p_trans.use_renderer_list(trans_list, RendererListCullPolicy::CullPassIfEmpty);
        p_trans.read_texture(snap, ResourceStateFlags::SHADER_READ_PS);
        p_trans.use_color_target(0, color, AttachmentAccess::ReadModifyWrite);
        p_trans.execute(|_| panic!("empty culled Transparent pass must not execute"));

        let mut p_tone = graph.add_raster_pass("ToneMap");
        p_tone.read_texture(color, ResourceStateFlags::SHADER_READ_PS);
        p_tone.use_color_target(0, output, AttachmentAccess::WriteOverwrite);
        p_tone.execute(|_| Ok(()));

        let mut encoder = device.encoder();
        let mut prepared = Vec::<u16>::new();
        let outputs = graph
            .compile_and_execute_with_lists(
                &device,
                &mut encoder,
                &mut prepared,
                |_, alive, _, env| {
                    env.extend_from_slice(alive);
                    Ok(())
                },
            )
            .unwrap();
        assert!(prepared.is_empty(), "empty lists must not be built");
        // ForwardOpaque + Skybox (merged RP group 0) + ToneMap (RP group 1) = 3 passes, 2 RP groups.
        assert_eq!(outputs.executed_pass_count(), 3);
        assert_eq!(outputs.render_pass_group_count(), 2);
    }

    // Case 2: Multi-list pass (1 empty tile + 1 non-empty tile) stays alive and builds only the non-empty list;
    // unconsumed pass's non-empty list is NOT built; stale RendererList handles fail declaration.
    let stale_handle = {
        let mut graph = cache.begin_frame::<Vec<u16>>();
        let output = graph.import_texture(
            "Output",
            Some(out_tex.clone()),
            out_view.clone(),
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::SHADER_READ_PS,
        );
        let dead_tex = graph.create_texture("UnusedColor", desc);
        let empty_tile = graph.register_renderer_list("Tile0", 0);
        let active_tile = graph.register_renderer_list("Tile1", 5);
        let dead_list = graph.register_renderer_list("DeadList", 12);

        let mut p_dead = graph.add_raster_pass("DeadGeom");
        p_dead.use_renderer_list(dead_list, RendererListCullPolicy::CullPassIfEmpty);
        p_dead.use_color_target(0, dead_tex, AttachmentAccess::WriteClear([0.0; 4]));
        p_dead.execute(|_| panic!("unconsumed pass must not execute"));

        let mut p_live = graph.add_raster_pass("MultiTileLive");
        let tok0 = p_live.use_renderer_list(empty_tile, RendererListCullPolicy::CullPassIfEmpty);
        let tok1 = p_live.use_renderer_list(active_tile, RendererListCullPolicy::CullPassIfEmpty);
        p_live.use_color_target(0, output, AttachmentAccess::WriteClear([0.0; 4]));
        p_live.execute(move |ctx| {
            assert_eq!(ctx.renderer_list_id(tok0)?, None);
            assert_eq!(ctx.renderer_list_id(tok1)?, Some(active_tile.index()));
            Ok(())
        });

        let mut encoder = device.encoder();
        let mut prepared = Vec::<u16>::new();
        let outputs = graph
            .compile_and_execute_with_lists(
                &device,
                &mut encoder,
                &mut prepared,
                |_, alive, _, env| {
                    env.extend_from_slice(alive);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(outputs.executed_pass_count(), 1);
        assert_eq!(prepared, vec![active_tile.index()]);
        active_tile
    };

    // Frame 3: stale handle from previous frame must fail at declaration/compile time.
    {
        let mut graph = cache.begin_frame::<()>();
        let output = graph.import_texture(
            "Output",
            Some(out_tex),
            out_view,
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::SHADER_READ_PS,
        );
        let mut p = graph.add_raster_pass("StaleListPass");
        p.use_renderer_list(stale_handle, RendererListCullPolicy::KeepPassIfEmpty);
        p.use_color_target(0, output, AttachmentAccess::WriteClear([0.0; 4]));
        p.execute(|_| Ok(()));
        let mut encoder = device.encoder();
        let err = graph
            .compile_and_execute(&device, &mut encoder, &mut ())
            .err()
            .expect("stale renderer list handle must error");
        assert!(err.0.contains("stale"), "{}", err.0);
    }
}

#[test]
fn rg_scope_nests_auto_pops_on_early_return_and_preserves_blackboard() {
    let mut cache = RenderGraphCache::default();
    let mut graph = cache.begin_frame::<()>();
    let root_scope = graph.current_scope_id();
    assert_eq!(root_scope, 0);

    {
        let mut outer = RgScope::new(&mut graph, "Outer");
        let outer_id = outer.current_scope_id();
        assert_ne!(outer_id, root_scope);
        outer.blackboard_mut().insert(123_u32);
        {
            let mut inner = outer.scope("Inner");
            let inner_id = inner.current_scope_id();
            assert_eq!(inner.cache.scopes[inner_id as usize].name, "Inner");
            assert_eq!(inner.cache.scopes[inner_id as usize].parent, Some(outer_id));
            inner.blackboard_mut().insert(456_u64);
        }
        assert_eq!(outer.current_scope_id(), outer_id);
    }
    assert_eq!(graph.current_scope_id(), root_scope);
    // Pure marker RgScope must NOT isolate Blackboard entries.
    assert_eq!(graph.blackboard().get::<u32>().copied(), Some(123));
    assert_eq!(graph.blackboard().get::<u64>().copied(), Some(456));

    // Early ? return inside RgScope must still pop the scope stack cleanly.
    fn fail_inside_scope(g: &mut RenderGraph<'_, ()>) -> crate::foundation::Result<()> {
        let mut s = g.scope("EarlyReturnScope");
        let _inner = s.scope("NestedEarly");
        Err(crate::foundation::Error("simulated failure".into()))
    }
    assert!(fail_inside_scope(&mut graph).is_err());
    assert_eq!(graph.current_scope_id(), root_scope);

    // Existing with_scope still isolates Blackboard as before.
    graph.with_scope("IsolatedView", |g| {
        g.blackboard_mut().insert("isolated_str");
        assert_eq!(g.blackboard().get::<&str>().copied(), Some("isolated_str"));
    });
    assert!(graph.blackboard().get::<&str>().is_none());
}

#[cfg(feature = "profiler")]
#[test]
fn rg_execute_emits_balanced_debug_groups_cpu_scopes_and_gpu_paths() {
    use crate::profiler;

    let _prof_lock = crate::profiler::tests::enabled_tests::TEST_LOCK
        .lock()
        .unwrap();
    let _sid = profiler::start_session(profiler::CAT_ALL);
    profiler::set_current_frame(88);

    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let mut encoder = device.encoder();
    encoder.set_profile_frame(88);
    let mut env = ();

    let out_tex = gfx::Texture::new(device.id(), "out_tex");
    let out_view = gfx::TextureView::new(device.id(), "out_view");
    let src_buf = gfx::Buffer::new(device.id(), "src_buf");
    let dst_buf = gfx::Buffer::new(device.id(), "dst_buf");

    {
        let mut graph = cache.begin_frame::<()>();
        let out = graph.import_texture(
            "Output",
            Some(out_tex),
            out_view,
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        let scene = graph.create_texture(
            "SceneColor",
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float),
        );
        let bright = graph.create_texture(
            "BloomBrightTex",
            RgTextureDesc::d2(32, 32, gfx::Format::Rgba16Float),
        );
        let dead = graph.create_texture("Dead", RgTextureDesc::d2(16, 16, gfx::Format::Rgba8));
        let skin_buf = graph.create_buffer("SkinOut", RgBufferDesc::new(64));
        let src_h = graph.import_buffer(
            "CopySrc",
            src_buf,
            64,
            ResourceStateFlags::COPY_SRC,
            ResourceStateFlags::COPY_SRC,
        );
        let dst_h = graph.import_buffer(
            "CopyDst",
            dst_buf,
            64,
            ResourceStateFlags::COPY_DST,
            ResourceStateFlags::COPY_DST,
        );

        graph.with_scope("MainView", |g| {
            {
                let mut skin = g.scope("Skinning");
                let mut cp = skin.add_compute_pass("Skinning_0");
                cp.write_buffer(skin_buf, ResourceStateFlags::STORAGE_WRITE_CS);
                cp.execute(|_| Ok(()));
            }
            {
                let mut culled = g.scope("CulledSection");
                let mut p_dead = culled.add_raster_pass("DeadPass");
                p_dead.use_color_target(0, dead, AttachmentAccess::WriteClear([0.0; 4]));
                p_dead.execute(|_| Ok(()));
            }
            // Cross-scope merged physical RenderPass: ForwardOpaque (in Forward) + Skybox (in Skybox)
            {
                let mut fwd = g.scope("Forward");
                let mut p1 = fwd.add_raster_pass("ForwardOpaque");
                p1.read_buffer(skin_buf, ResourceStateFlags::VERTEX_BUFFER);
                p1.use_color_target(0, scene, AttachmentAccess::WriteClear([0.0; 4]));
                p1.execute(|_| Ok(()));
            }
            {
                let mut sky = g.scope("SkyboxScope");
                let mut p2 = sky.add_raster_pass("Skybox");
                p2.use_color_target(0, scene, AttachmentAccess::ReadModifyWrite);
                p2.execute(|_| Ok(()));
            }
            {
                let mut post = g.scope("PostProcess");
                let mut bloom = post.scope("Bloom");
                let mut b0 = bloom.add_raster_pass("BloomBright");
                b0.read_texture(scene, ResourceStateFlags::SHADER_READ_PS);
                b0.use_color_target(0, bright, AttachmentAccess::WriteOverwrite);
                b0.execute(|_| Ok(()));

                let mut b1 = bloom.add_raster_pass("BloomFinal");
                b1.read_texture(bright, ResourceStateFlags::SHADER_READ_PS);
                b1.use_color_target(0, out, AttachmentAccess::WriteOverwrite);
                b1.execute(|_| Ok(()));
            }
            {
                let mut xfer = g.scope("Transfer");
                let mut copy = xfer.add_copy_pass("CopyBuf");
                let r = copy.read_buffer(src_h, ResourceStateFlags::COPY_SRC);
                let w = copy.write_buffer(dst_h, ResourceStateFlags::COPY_DST);
                copy.execute(move |ctx| {
                    let (enc, res, _) = ctx.split_copy_resources_and_env()?;
                    let sb = res.buffer_read(r)?;
                    let db = res.buffer_write(w)?;
                    enc.copy_buffer(&sb.buffer, sb.offset, &db.buffer, db.offset, 64);
                    Ok(())
                });
            }
        });

        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
    }

    profiler::stop_session(profiler::SessionEndReason::Stopped);
    let raw_bytes = profiler::drain_chunks_concat();

    // 1. Verify RHI debug group command stream & GPU profile_meta scope paths.
    let commands = encoder.finish().into_commands(device.id()).unwrap();
    let mut trace = Vec::new();
    let mut push_count = 0usize;
    let mut pop_count = 0usize;
    let mut gpu_groups = Vec::new();
    for cmd in &commands {
        match cmd {
            gpu::Command::PushDebugGroup(name) => {
                push_count += 1;
                trace.push(format!("PUSH:{name}"));
            }
            gpu::Command::PopDebugGroup => {
                pop_count += 1;
                trace.push("POP".into());
            }
            gpu::Command::Compute {
                label,
                profile_meta,
                ..
            } => {
                trace.push(format!("COMPUTE:{label}"));
                gpu_groups.push((
                    label.clone(),
                    profile_meta.as_ref().map(|m| m.group.clone()).unwrap_or_default(),
                ));
            }
            gpu::Command::Render {
                label,
                commands: rcmds,
                profile_meta,
                ..
            } => {
                let inner_groups: Vec<String> = rcmds
                    .iter()
                    .filter_map(|c| match c {
                        gpu::RenderCommand::BeginGroup(n) => Some(format!("+{n}")),
                        gpu::RenderCommand::EndGroup => Some("-".into()),
                        _ => None,
                    })
                    .collect();
                trace.push(format!("RENDER:{label}[{}]", inner_groups.join(",")));
                gpu_groups.push((
                    label.clone(),
                    profile_meta.as_ref().map(|m| m.group.clone()).unwrap_or_default(),
                ));
            }
            gpu::Command::CopyBuffer { .. } => trace.push("COPY".into()),
            _ => {}
        }
    }
    assert_eq!(push_count, pop_count, "encoder debug groups must be balanced");
    assert_eq!(
        trace,
        vec![
            "PUSH:MainView",
            "PUSH:Skinning",
            "COMPUTE:Skinning_0",
            "POP", // close Skinning (CulledSection skipped!)
            // Merged ForwardOpaque+Skybox has LCA = MainView, expands sub-scopes inside RP
            "RENDER:ForwardOpaque+1passes[+Forward,+ForwardOpaque,-,-,+SkyboxScope,+Skybox,-,-]",
            "PUSH:PostProcess",
            "PUSH:Bloom",
            // Single-pass physical RPs must NOT emit redundant inner BeginGroup
            "RENDER:BloomBright[]",
            "RENDER:BloomFinal[]",
            "POP", // close Bloom
            "POP", // close PostProcess
            "PUSH:Transfer",
            "PUSH:CopyBuf",
            "COPY",
            "POP", // close CopyBuf
            "POP", // close Transfer
            "POP", // close MainView
        ]
    );
    assert_eq!(
        gpu_groups,
        vec![
            ("Skinning_0".into(), "MainView/Skinning".into()),
            ("ForwardOpaque+1passes".into(), "MainView".into()),
            ("BloomBright".into(), "MainView/PostProcess/Bloom".into()),
            ("BloomFinal".into(), "MainView/PostProcess/Bloom".into()),
        ]
    );

    // 2. Verify CPU Profiler decoded scopes reflect nested Scope tree + per-pass recording.
    let mut strings = std::collections::HashMap::new();
    let mut cpu_scopes = Vec::new();
    let mut offset = 0usize;
    while offset < raw_bytes.len() {
        let (chunk, used) = profiler::decode_chunk(&raw_bytes[offset..]).unwrap();
        offset += used;
        match chunk.payload {
            profiler::ProfilerChunkPayload::SessionHeader(h) => {
                for s in h.metadata.strings {
                    strings.insert(s.id, s.text);
                }
            }
            profiler::ProfilerChunkPayload::MetadataDelta(d) => {
                for s in d.strings {
                    strings.insert(s.id, s.text);
                }
            }
            profiler::ProfilerChunkPayload::EventBatch(b) => {
                for s in b.cpu_scopes {
                    let name = strings.get(&s.name_str).cloned().unwrap_or_default();
                    cpu_scopes.push((name, s.depth));
                }
            }
            _ => {}
        }
    }
    let depth_of = |target: &str| {
        cpu_scopes
            .iter()
            .find(|(n, _)| n == target)
            .map(|(_, d)| *d)
    };
    let d_exec = depth_of("RenderGraph::Execute").expect("missing RenderGraph::Execute");
    let d_view = depth_of("MainView").expect("missing MainView");
    let d_post = depth_of("PostProcess").expect("missing PostProcess");
    let d_bloom = depth_of("Bloom").expect("missing Bloom");
    let d_bright = depth_of("BloomBright").expect("missing BloomBright");
    assert_eq!(d_view, d_exec + 1);
    assert_eq!(d_post, d_view + 1);
    assert_eq!(d_bloom, d_post + 1);
    assert_eq!(d_bright, d_bloom + 1);
    assert!(depth_of("CulledSection").is_none(), "culled scope must not appear in CPU profiler");
    assert!(depth_of("Frame").is_none(), "implicit root Frame must not appear in CPU profiler");
}

#[cfg(feature = "profiler")]
#[test]
fn rg_execute_closes_debug_groups_and_cpu_scopes_on_pass_error() {
    use crate::profiler;

    let _prof_lock = crate::profiler::tests::enabled_tests::TEST_LOCK
        .lock()
        .unwrap();
    let _sid = profiler::start_session(profiler::CAT_ALL);
    profiler::set_current_frame(89);

    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let mut encoder = device.encoder();
    let mut env = ();
    {
        let mut graph = cache.begin_frame::<()>();
        let out = graph.import_texture(
            "Output",
            None,
            gfx::TextureView::new(device.id(), "out"),
            RgTextureDesc::d2(32, 32, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        graph.with_scope("MainView", |g| {
            let mut fail_scope = g.scope("FailingStage");
            let mut p = fail_scope.add_raster_pass("FailPass");
            p.use_color_target(0, out, AttachmentAccess::WriteClear([0.0; 4]));
            p.execute(|_| Err(crate::foundation::Error("pass failed".into())));
        });
        assert!(
            graph
                .compile_and_execute(&device, &mut encoder, &mut env)
                .is_err()
        );
    }

    // Verify subsequent CPU scope starts back at depth 0 (no TLS.depth leak).
    {
        let _probe = profiler::enter_scope(profiler::MODULE_CPU, "PostErrorProbe", Some(89));
    }
    profiler::stop_session(profiler::SessionEndReason::Stopped);
    let raw_bytes = profiler::drain_chunks_concat();

    let commands = encoder.finish().into_commands(device.id()).unwrap();
    let pushes = commands
        .iter()
        .filter(|c| matches!(c, gpu::Command::PushDebugGroup(_)))
        .count();
    let pops = commands
        .iter()
        .filter(|c| matches!(c, gpu::Command::PopDebugGroup))
        .count();
    assert_eq!(pushes, pops, "encoder debug groups must stay balanced on error");
    assert!(pushes >= 2);

    let mut strings = std::collections::HashMap::new();
    let mut probe_depth = None;
    let mut offset = 0usize;
    while offset < raw_bytes.len() {
        let (chunk, used) = profiler::decode_chunk(&raw_bytes[offset..]).unwrap();
        offset += used;
        match chunk.payload {
            profiler::ProfilerChunkPayload::SessionHeader(h) => {
                for s in h.metadata.strings {
                    strings.insert(s.id, s.text);
                }
            }
            profiler::ProfilerChunkPayload::MetadataDelta(d) => {
                for s in d.strings {
                    strings.insert(s.id, s.text);
                }
            }
            profiler::ProfilerChunkPayload::EventBatch(b) => {
                for s in b.cpu_scopes {
                    if strings.get(&s.name_str).map(String::as_str) == Some("PostErrorProbe") {
                        probe_depth = Some(s.depth);
                    }
                }
            }
            _ => {}
        }
    }
    assert_eq!(probe_depth, Some(0), "CPU profiler depth must unwind to 0 on pass error");
}

#[test]
fn fake_device_deduplicates_bind_group_layouts_and_shares_pipeline_layouts() {
    let device = FakeDevice::default_wgpu_like();
    let e0 = gpu::BindingLayoutEntry::new(
        0,
        gpu::ShaderStages::VERTEX | gpu::ShaderStages::FRAGMENT,
        gpu::BindingKind::Uniform,
    );
    let e1 = gpu::BindingLayoutEntry::new(1, gpu::ShaderStages::FRAGMENT, gpu::BindingKind::Sampler);
    let bgl_a = device.bind_group_layout(&[e0, e1]).unwrap();
    let bgl_b = device.bind_group_layout(&[e1, e0]).unwrap();
    assert!(
        bgl_a.same_resource(&bgl_b),
        "identical sorted binding layout entries must reuse the same BindGroupLayout"
    );

    let bgl_c = device.bind_group_layout(&[e0]).unwrap();
    assert!(!bgl_a.same_resource(&bgl_c));

    let instance_attrs = [gpu::VertexAttribute {
        location: 7,
        offset: 0,
        format: gpu::VertexFormat::Uint32x2,
    }];
    let vb_layouts = [
        gpu::VertexBufferLayout {
            stride: 32,
            step_mode: gpu::VertexStepMode::Vertex,
            attributes: &[gpu::VertexAttribute {
                location: 0,
                offset: 0,
                format: gpu::VertexFormat::Float32x3,
            }],
        },
        gpu::VertexBufferLayout {
            stride: 8,
            step_mode: gpu::VertexStepMode::Instance,
            attributes: &instance_attrs,
        },
    ];
    let vs_mod = device
        .create_shader_module(&gpu::ShaderModuleDesc {
            label: "test_vs",
            source: gpu::ShaderSource::Wgsl(""),
            entry: "vs",
            workgroup_size: [0; 3],
        })
        .unwrap();
    let stage = gpu::ShaderStage {
        module: &vs_mod,
        entry: "vs",
        constants: &[],
    };
    let pso_a = device
        .graphics_pipeline(&gpu::GraphicsPipelineDesc {
            label: "pso_a",
            vertex: stage,
            fragment: None,
            layout: &[bgl_a.clone()],
            vertex_buffers: &vb_layouts,
            colors: &[],
            depth: None,
            topology: gfx::Topology::TriangleList,
            cull: gfx::CullMode::Back,
            samples: 1,
        })
        .unwrap();
    let _pso_b = device
        .graphics_pipeline(&gpu::GraphicsPipelineDesc {
            label: "pso_b",
            vertex: stage,
            fragment: None,
            layout: &[bgl_b.clone()],
            vertex_buffers: &vb_layouts,
            colors: &[],
            depth: None,
            topology: gfx::Topology::TriangleList,
            cull: gfx::CullMode::None,
            samples: 1,
        })
        .unwrap();
    assert_eq!(
        device.pipeline_layout_count(),
        1,
        "compatible pipelines must share one cached PipelineLayout"
    );

    let _pso_c = device
        .graphics_pipeline(&gpu::GraphicsPipelineDesc {
            label: "pso_c",
            vertex: stage,
            fragment: None,
            layout: &[bgl_c],
            vertex_buffers: &vb_layouts,
            colors: &[],
            depth: None,
            topology: gfx::Topology::TriangleList,
            cull: gfx::CullMode::Back,
            samples: 1,
        })
        .unwrap();
    assert_eq!(device.pipeline_layout_count(), 2);

    // Slot 1 validation: missing Slot 1 fails, binding Slot 1 passes.
    let bg = device.bind_group(&bgl_a, &[]).unwrap();
    let vb0 = device.buffer(64, gpu::BufferUsage::VERTEX).unwrap();
    let vb1 = device.buffer(32, gpu::BufferUsage::VERTEX).unwrap();
    let ib = device.buffer(16, gpu::BufferUsage::INDEX).unwrap();

    let mut enc_missing = device.encoder();
    {
        let mut pass = enc_missing.render_pass(gpu::RenderPassDesc {
            label: "missing_slot1",
            colors: &[],
            depth: None,
        });
        pass.set_pipeline(&pso_a);
        pass.set_bind_group(0, &bg);
        pass.set_vertex_buffer(0, &vb0, 0..64);
        pass.set_index_buffer(&ib, 0..16, gpu::IndexFormat::U16);
        pass.draw_indexed(0..3, 0, 0..1);
    }
    device.queue().submit(vec![enc_missing.finish()]).unwrap();
    assert!(
        device.validate_last_submission_bind_groups().is_err(),
        "draw with instance slot 1 layout but unbound slot 1 must fail validation"
    );

    let mut enc_ok = device.encoder();
    {
        let mut pass = enc_ok.render_pass(gpu::RenderPassDesc {
            label: "with_slot1",
            colors: &[],
            depth: None,
        });
        pass.set_pipeline(&pso_a);
        pass.set_bind_group(0, &bg);
        pass.set_vertex_buffer(0, &vb0, 0..64);
        pass.set_vertex_buffer(1, &vb1, 0..32);
        pass.set_index_buffer(&ib, 0..16, gpu::IndexFormat::U16);
        pass.draw_indexed(0..3, 0, 0..1);
    }
    device.queue().submit(vec![enc_ok.finish()]).unwrap();
    device.validate_last_submission_bind_groups().unwrap();
}

#[test]
fn mixed_keep_and_empty_cullable_renderer_lists_preserve_pass() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let mut executed = Vec::new();
    let mut encoder = device.encoder();

    {
        let mut graph = cache.begin_frame::<Vec<&'static str>>();
        let backbuffer = graph.import_texture(
            "Backbuffer",
            None,
            gfx::TextureView::new(device.id(), "backbuffer"),
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        let list_keep = graph.register_renderer_list("BaseKeep", 0);
        let list_empty_opt = graph.register_renderer_list("OptionalOverlay", 0);

        {
            let mut p = graph.add_raster_pass("MainClearPlusOptional");
            let keep_tok = p.use_renderer_list(list_keep, RendererListCullPolicy::KeepPassIfEmpty);
            let opt_tok =
                p.use_renderer_list(list_empty_opt, RendererListCullPolicy::CullPassIfEmpty);
            p.use_color_target(0, backbuffer, AttachmentAccess::WriteClear([0.0; 4]));
            p.execute(move |ctx| {
                assert_eq!(ctx.resources().renderer_list_id(keep_tok)?, None);
                assert_eq!(ctx.resources().renderer_list_id(opt_tok)?, None);
                ctx.env_mut().push("MainClearPlusOptional");
                Ok(())
            });
        }

        let outputs = graph
            .compile_and_execute(&device, &mut encoder, &mut executed)
            .unwrap();
        assert_eq!(outputs.executed_pass_count(), 1);
    }

    assert_eq!(executed, vec!["MainClearPlusOptional"]);
}

#[test]
fn resolved_resources_texture_view_follows_forward_fetch_ping_pong_redirect() {
    let device = FakeDevice::default_wgpu_like();
    assert!(!device.capabilities().framebuffer_fetch);
    let mut cache = RenderGraphCache::default();
    let mut encoder = device.encoder();

    struct Views {
        from_prepare: Option<gfx::TextureView>,
        from_consumer: Option<gfx::TextureView>,
    }
    let mut env = Views {
        from_prepare: None,
        from_consumer: None,
    };

    let scene_handle;
    {
        let mut graph = cache.begin_frame::<Views>();
        let backbuffer = graph.import_texture(
            "Backbuffer",
            None,
            gfx::TextureView::new(device.id(), "backbuffer"),
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        let scene = graph.create_texture(
            "SceneColor",
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float),
        );
        scene_handle = scene;
        let non_empty_list = graph.register_renderer_list("PostList", 1);

        {
            let mut p = graph.add_raster_pass("BaseScene");
            p.use_color_target(0, scene, AttachmentAccess::WriteClear([0.0; 4]));
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_raster_pass("FetchEffect");
            p.use_color_target(
                0,
                scene,
                AttachmentAccess::FetchReadWrite(FetchKind::SingleLayer),
            );
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_raster_pass("ConsumeAfterFetch");
            let read_scene = p.read_texture(scene, ResourceStateFlags::SHADER_READ_PS);
            let _list = p.use_renderer_list(non_empty_list, RendererListCullPolicy::CullPassIfEmpty);
            p.use_color_target(0, backbuffer, AttachmentAccess::WriteOverwrite);
            p.execute(move |ctx| {
                let view = ctx.resources().texture_srv(read_scene)?.clone();
                ctx.env_mut().from_consumer = Some(view);
                Ok(())
            });
        }

        graph
            .compile_and_execute_with_lists(
                &device,
                &mut encoder,
                &mut env,
                |_dev, _alive, resolved, env| {
                    env.from_prepare = resolved.texture_view(scene_handle).cloned();
                    Ok(())
                },
            )
            .unwrap();
    }

    let pre_fetch_view = cache.textures[scene_handle.index as usize]
        .physical_view
        .as_ref()
        .expect("pre-fetch physical view");
    let prepare_view = env
        .from_prepare
        .as_ref()
        .expect("resolved view in prepare_lists");
    let consumer_view = env
        .from_consumer
        .as_ref()
        .expect("consumer srv view after fetch lowering");

    assert!(
        !prepare_view.same_resource(pre_fetch_view),
        "RgResolvedResources::texture_view must redirect past pre-fetch source texture"
    );
    assert!(
        prepare_view.same_resource(consumer_view),
        "RgResolvedResources::texture_view must match the lowered post-fetch physical view"
    );
}

#[test]
fn depth24_stencil8_supports_depth_readonly_stencil_write_dual_readonly_and_depth_only_srv() {
    let device = FakeDevice::default_wgpu_like();
    let mut cache = RenderGraphCache::default();
    let mut encoder = device.encoder();

    struct Env {
        lighting_srv_aspect: Option<gpu::TextureAspect>,
    }
    let mut env = Env {
        lighting_srv_aspect: None,
    };

    {
        let mut graph = cache.begin_frame::<Env>();
        let backbuffer = graph.import_texture(
            "Backbuffer",
            None,
            gfx::TextureView::new(device.id(), "backbuffer"),
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        let depth = graph.create_texture(
            "SceneDepth",
            RgTextureDesc::d2(64, 64, gfx::Format::Depth24PlusStencil8),
        );
        assert_eq!(
            RgTextureDesc::d2(64, 64, gfx::Format::Depth24PlusStencil8).estimated_bytes(),
            64 * 64 * 4
        );
        assert!(RgTextureDesc::d2(64, 64, gfx::Format::Depth24PlusStencil8).is_depth_format());
        let color = graph.create_texture(
            "SceneColor",
            RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float),
        );

        // 1. PrePass clears both depth and stencil.
        {
            let mut p = graph.add_raster_pass("PrePass");
            p.use_depth_stencil(depth, AttachmentAccess::WriteClear(1.0));
            p.execute(|_| Ok(()));
        }
        // 2. GBuffer BasePass uses depth read-only + stencil write (stamps ShadingModelId).
        {
            let mut p = graph.add_raster_pass("GBuffer");
            p.use_color_target(0, color, AttachmentAccess::WriteClear([0.0; 4]));
            p.use_depth_readonly_stencil_write(depth);
            p.execute(|ctx| {
                let rp = ctx.render_pass()?;
                rp.set_stencil_reference(2);
                rp.set_stencil_reference(2); // deduplicated
                rp.set_stencil_reference(4);
                Ok(())
            });
        }
        // 3. TiledLighting uses dual read-only DepthStencil AND samples depth as DepthOnly SRV.
        {
            let mut p = graph.add_raster_pass("TiledLighting");
            let depth_srv = p.read_texture(depth, ResourceStateFlags::SHADER_READ_PS);
            p.use_color_target(0, color, AttachmentAccess::ReadModifyWrite);
            p.use_depth_readonly(depth);
            p.execute(move |ctx| {
                let view = ctx.texture_srv(depth_srv)?;
                let desc = *view.get::<gpu::ViewDesc>(ctx.device().id())?;
                ctx.env_mut().lighting_srv_aspect = Some(desc.aspect);
                let rp = ctx.render_pass()?;
                rp.set_stencil_reference(2);
                Ok(())
            });
        }
        // 4. Present pass consumes SceneColor.
        {
            let mut p = graph.add_raster_pass("Present");
            let _ = p.read_texture(color, ResourceStateFlags::SHADER_READ_PS);
            p.use_color_target(0, backbuffer, AttachmentAccess::WriteOverwrite);
            p.execute(|_| Ok(()));
        }

        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
    }

    assert_eq!(
        env.lighting_srv_aspect,
        Some(gpu::TextureAspect::Depth),
        "sampling Depth24PlusStencil8 must automatically acquire a TextureAspect::Depth SRV view"
    );

    let cmds = encoder.finish().into_commands(device.id()).unwrap();
    let render_passes: Vec<_> = cmds
        .iter()
        .filter_map(|c| match c {
            gpu::Command::Render {
                label,
                depth,
                commands,
                ..
            } => Some((label.as_str(), depth.as_ref(), commands)),
            _ => None,
        })
        .collect();

    let pre = render_passes.iter().find(|(l, _, _)| *l == "PrePass").unwrap();
    let pre_d = pre.1.expect("PrePass depth");
    assert_eq!(pre_d.ops, Some((gpu::LoadOp::Clear(1.0), gpu::StoreOp::Store)));
    assert_eq!(
        pre_d.stencil_ops,
        Some((gpu::LoadOp::Clear(0), gpu::StoreOp::Store))
    );

    let gb = render_passes.iter().find(|(l, _, _)| *l == "GBuffer").unwrap();
    let gb_d = gb.1.expect("GBuffer depth");
    assert_eq!(gb_d.ops, None, "GBuffer depth must be read-only");
    assert_eq!(
        gb_d.stencil_ops,
        Some((gpu::LoadOp::Load, gpu::StoreOp::Store)),
        "GBuffer stencil must load and store"
    );
    let gb_refs: Vec<u32> = gb
        .2
        .iter()
        .filter_map(|c| match c {
            gpu::RenderCommand::StencilRef(r) => Some(*r),
            _ => None,
        })
        .collect();
    assert_eq!(gb_refs, vec![2, 4], "duplicate stencil reference must be deduplicated");

    let light = render_passes
        .iter()
        .find(|(l, _, _)| *l == "TiledLighting")
        .unwrap();
    let light_d = light.1.expect("TiledLighting depth");
    assert_eq!(light_d.ops, None, "TiledLighting depth must be read-only");
    assert_eq!(
        light_d.stencil_ops, None,
        "TiledLighting stencil must be read-only"
    );
}

#[test]
fn gpu_uniform_and_pass_contract_validation_enforce_layout_and_subset_semantics() {
    use crate::fileloader::shader::{Binding, BindingKind, BufferField, Stage, VariantValue};
    use crate::fileloader::shader_v2::{CompiledVariant, ShaderDomain, ShaderEntry, ShaderLibraryV2};
    use crate::render::graph::params::{
        GpuUniform, SystemShaderContract, validate_pass_contract,
    };
    use std::collections::BTreeMap;

    #[repr(C)]
    #[derive(Clone, Copy, GpuUniform)]
    struct SampleBloomUbo {
        inv_size: [f32; 4],
        bloom: [f32; 4],
    }

    assert_eq!(SampleBloomUbo::LAYOUT.size, 32);
    assert_eq!(SampleBloomUbo::LAYOUT.fields.len(), 2);
    assert_eq!(SampleBloomUbo::LAYOUT.fields[0].name, "inv_size");
    assert_eq!(SampleBloomUbo::LAYOUT.fields[0].offset, 0);
    assert_eq!(SampleBloomUbo::LAYOUT.fields[1].name, "bloom");
    assert_eq!(SampleBloomUbo::LAYOUT.fields[1].offset, 16);

    let val = SampleBloomUbo {
        inv_size: [1.0, 2.0, 3.0, 4.0],
        bloom: [5.0, 6.0, 7.0, 8.0],
    };
    assert_eq!(val.as_bytes().len(), 32);

    #[derive(RgPassParams)]
    struct SampleBloomParams {
        #[rg(uniform_pod = SampleBloomUbo, name = "params")]
        params: gfx::Buffer,
        #[rg(sampler, name = "linear_clamp")]
        sampler: gfx::Sampler,
        #[rg(read_ps, name = "src")]
        src: RgHandle<TextureTag>,
        #[rg(read_ps, name = "flare_lut")]
        flare_lut: RgHandle<TextureTag>,
    }

    let ubo_binding = |size: u32, fields: Vec<BufferField>| Binding {
        group: 0,
        binding: 0,
        name: "params".into(),
        kind: BindingKind::Uniform,
        stages: vec![Stage::Fragment],
        minimum_size: Some(size),
        fields,
    };
    let good_fields = || {
        vec![
            BufferField { name: "inv_size".into(), offset: 0, ty: "vec4<f32>".into() },
            BufferField { name: "bloom".into(), offset: 16, ty: "vec4<f32>".into() },
        ]
    };
    let tex_binding = |slot: u32, name: &str| Binding {
        group: 0,
        binding: slot,
        name: name.into(),
        kind: BindingKind::Texture2D,
        stages: vec![Stage::Fragment],
        minimum_size: None,
        fields: Vec::new(),
    };
    let sampler_binding = Binding {
        group: 0,
        binding: 1,
        name: "linear_clamp".into(),
        kind: BindingKind::Sampler,
        stages: vec![Stage::Fragment],
        minimum_size: None,
        fields: Vec::new(),
    };

    let make_lib = |variants: Vec<CompiledVariant>| {
        let mut default_keywords = BTreeMap::new();
        default_keywords.insert("ENABLE_FLARE".into(), VariantValue::Bool(false));
        ShaderLibraryV2 {
            blobs: Vec::new(),
            shaders: vec![ShaderEntry {
                uid: crate::fileloader::uid::AssetUid::deterministic("falx.test", "/post_bloom"),
                path: "engine/system/post-bloom.shader.toml".into(),
                name: "PostBloom".into(),
                domain: ShaderDomain::PostProcess,
                hidden: true,
                default_keywords,
                variants,
                ..Default::default()
            }],
            ui_schemas: None,
        }
    };

    let contract = SystemShaderContract {
        role: "bloom_bright",
        collect_bindings: SampleBloomParams::collect_schema,
        keywords: &["ENABLE_FLARE"],
    };

    // 1. Positive case: ENABLE_FLARE=false prunes flare_lut, ENABLE_FLARE=true references it.
    let v_no_flare = CompiledVariant {
        pass: "bloom_bright".into(),
        role: "bloom_bright".into(),
        variant_key_hash: 1,
        values: BTreeMap::from([("ENABLE_FLARE".into(), VariantValue::Bool(false))]),
        bindings: vec![
            ubo_binding(32, good_fields()),
            sampler_binding.clone(),
            tex_binding(2, "src"),
        ],
        stages: Vec::new(),
        capabilities: Default::default(),
        default_render_state: Default::default(),
    };
    let v_with_flare = CompiledVariant {
        pass: "bloom_bright".into(),
        role: "bloom_bright".into(),
        variant_key_hash: 2,
        values: BTreeMap::from([("ENABLE_FLARE".into(), VariantValue::Bool(true))]),
        bindings: vec![
            ubo_binding(32, good_fields()),
            sampler_binding.clone(),
            tex_binding(2, "src"),
            tex_binding(3, "flare_lut"),
        ],
        stages: Vec::new(),
        capabilities: Default::default(),
        default_render_state: Default::default(),
    };
    let ok_lib = make_lib(vec![v_no_flare.clone(), v_with_flare.clone()]);
    validate_pass_contract(&contract, &ok_lib).expect("dead-code pruned variant must pass");

    // 2. Dead/typo binding in Rust: flare_lut never referenced by ANY compiled variant.
    let dead_lib = make_lib(vec![v_no_flare.clone()]);
    let err = validate_pass_contract(&contract, &dead_lib).unwrap_err();
    assert!(err.0.contains("flare_lut"), "expected dead binding error, got: {}", err.0);

    // 3. Missing binding in Rust: shader requires 'extra_tex' not declared in RgPassParams.
    let mut v_missing = v_with_flare.clone();
    v_missing.bindings.push(tex_binding(4, "extra_tex"));
    let err = validate_pass_contract(&contract, &make_lib(vec![v_missing])).unwrap_err();
    assert!(err.0.contains("extra_tex"), "expected missing binding error, got: {}", err.0);

    // 4. Kind mismatch: shader expects Storage for 'params', Rust declared Uniform.
    let mut v_kind = v_with_flare.clone();
    v_kind.bindings[0].kind = BindingKind::Storage { read_only: true };
    let err = validate_pass_contract(&contract, &make_lib(vec![v_kind])).unwrap_err();
    assert!(err.0.contains("kind mismatch"), "expected kind mismatch, got: {}", err.0);

    // 5. UBO size mismatch.
    let mut v_size = v_with_flare.clone();
    v_size.bindings[0].minimum_size = Some(48);
    let err = validate_pass_contract(&contract, &make_lib(vec![v_size])).unwrap_err();
    assert!(err.0.contains("size mismatch"), "expected size mismatch, got: {}", err.0);

    // 6. UBO field offset mismatch.
    let mut v_offset = v_with_flare.clone();
    v_offset.bindings[0].fields[1].offset = 20;
    let err = validate_pass_contract(&contract, &make_lib(vec![v_offset])).unwrap_err();
    assert!(err.0.contains("bloom") && err.0.contains("offset"), "expected field offset mismatch, got: {}", err.0);

    // 7. Unknown keyword in contract.
    let bad_kw = SystemShaderContract {
        role: "bloom_bright",
        collect_bindings: SampleBloomParams::collect_schema,
        keywords: &["ENABLE_FLARES"],
    };
    let err = validate_pass_contract(&bad_kw, &ok_lib).unwrap_err();
    assert!(err.0.contains("ENABLE_FLARES"), "expected unknown keyword error, got: {}", err.0);
}

#[test]
fn multi_group_rg_pass_params_binds_and_caches_group0_and_group1_independently() {
    use crate::fileloader::shader::{Binding, BindingKind, BufferField, Stage};
    use crate::fileloader::shader_v2::{CompiledVariant, ShaderDomain, ShaderEntry, ShaderLibraryV2};
    use crate::render::graph::params::{
        GpuUniform, RgBufferOrExternal, RgBufferSubSlice, SystemShaderContract,
        validate_pass_contract,
    };
    use std::collections::BTreeMap;

    #[repr(C)]
    #[derive(Clone, Copy, GpuUniform)]
    struct SharedViewUbo {
        vp: [[f32; 4]; 4],
    }

    #[repr(C)]
    #[derive(Clone, Copy, GpuUniform)]
    struct LocalPassUbo {
        a: f32,
        b: f32,
        pair: [f32; 2],
    }

    #[derive(RgPassParams)]
    struct TwoGroupParams {
        #[rg(group = 0, uniform_pod = SharedViewUbo, name = "view")]
        view: gfx::Buffer,
        #[rg(group = 1, uniform_slice_pod = LocalPassUbo, name = "pass_params")]
        pass_params: RgBufferSubSlice,
        #[rg(group = 1, storage_read_ps_or_external, name = "tiles")]
        tiles: RgBufferOrExternal,
        #[rg(group = 1, read_ps, name = "src")]
        src: RgHandle<TextureTag>,
    }

    // 1. Multi-group validate_pass_contract verifies both group 0 and group 1!
    let make_variant = |group1_tile_group: u32| CompiledVariant {
        pass: "post".into(),
        role: "two_group_test".into(),
        variant_key_hash: 0,
        values: BTreeMap::new(),
        bindings: vec![
            Binding {
                group: 0,
                binding: 0,
                name: "view".into(),
                kind: BindingKind::Uniform,
                stages: vec![Stage::Fragment],
                minimum_size: Some(64),
                fields: vec![BufferField {
                    name: "vp".into(),
                    offset: 0,
                    ty: "mat4x4<f32>".into(),
                }],
            },
            Binding {
                group: 1,
                binding: 0,
                name: "pass_params".into(),
                kind: BindingKind::Uniform,
                stages: vec![Stage::Fragment],
                minimum_size: Some(16),
                fields: vec![
                    BufferField { name: "a".into(), offset: 0, ty: "f32".into() },
                    BufferField { name: "b".into(), offset: 4, ty: "f32".into() },
                    BufferField { name: "pair".into(), offset: 8, ty: "vec2<f32>".into() },
                ],
            },
            Binding {
                group: group1_tile_group,
                binding: 1,
                name: "tiles".into(),
                kind: BindingKind::Storage { read_only: true },
                stages: vec![Stage::Fragment],
                minimum_size: None,
                fields: Vec::new(),
            },
            Binding {
                group: 1,
                binding: 2,
                name: "src".into(),
                kind: BindingKind::Texture2D,
                stages: vec![Stage::Fragment],
                minimum_size: None,
                fields: Vec::new(),
            },
        ],
        stages: Vec::new(),
        capabilities: Default::default(),
        default_render_state: Default::default(),
    };
    let make_lib = |v: CompiledVariant| ShaderLibraryV2 {
        blobs: Vec::new(),
        shaders: vec![ShaderEntry {
            uid: crate::fileloader::uid::AssetUid::deterministic("falx.test", "/two_group"),
            path: "engine/system/two-group.shader.toml".into(),
            name: "TwoGroup".into(),
            domain: ShaderDomain::PostProcess,
            variants: vec![v],
            ..Default::default()
        }],
        ui_schemas: None,
    };
    let contract = SystemShaderContract {
        role: "two_group_test",
        collect_bindings: TwoGroupParams::collect_schema,
        keywords: &[],
    };
    validate_pass_contract(&contract, &make_lib(make_variant(1))).unwrap();
    // Moving `tiles` to @group(0) when Rust declared @group(1) must fail!
    let err = validate_pass_contract(&contract, &make_lib(make_variant(0))).unwrap_err();
    assert!(err.0.contains("@group(0)") && err.0.contains("tiles"), "got: {}", err.0);

    // 2. Execute RenderGraph pass using `build_params_bind_groups_with` and verify both groups bind and cache.
    let device = FakeDevice::default_wgpu_like();
    let view_buf = device
        .buffer(64, gpu::BufferUsage::UNIFORM | gpu::BufferUsage::COPY_DST)
        .unwrap();
    let pass_buf = device
        .buffer(512, gpu::BufferUsage::UNIFORM | gpu::BufferUsage::COPY_DST)
        .unwrap();
    let tiles_buf = device
        .buffer(64, gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST)
        .unwrap();
    let layout0 = device
        .bind_group_layout(&[gpu::BindingLayoutEntry {
            binding: 0,
            visibility: gpu::ShaderStages::FRAGMENT,
            kind: gpu::BindingKind::Uniform,
            has_dynamic_offset: false,
        }])
        .unwrap();
    let layout1 = device
        .bind_group_layout(&[
            gpu::BindingLayoutEntry {
                binding: 0,
                visibility: gpu::ShaderStages::FRAGMENT,
                kind: gpu::BindingKind::Uniform,
                has_dynamic_offset: false,
            },
            gpu::BindingLayoutEntry {
                binding: 1,
                visibility: gpu::ShaderStages::FRAGMENT,
                kind: gpu::BindingKind::Storage { read_only: true },
                has_dynamic_offset: false,
            },
            gpu::BindingLayoutEntry {
                binding: 2,
                visibility: gpu::ShaderStages::FRAGMENT,
                kind: gpu::BindingKind::Texture2D,
                has_dynamic_offset: false,
            },
        ])
        .unwrap();
    let v = make_variant(1);
    let g0_ref: Vec<Binding> = v.bindings.iter().filter(|b| b.group == 0).cloned().collect();
    let g1_ref: Vec<Binding> = v.bindings.iter().filter(|b| b.group == 1).cloned().collect();
    struct TwoGroupEnv {
        layouts: Vec<gpu::BindGroupLayout>,
        group_refs: Vec<Vec<Binding>>,
        out: Vec<(u32, gfx::Bindings)>,
    }
    let mut env = TwoGroupEnv {
        layouts: vec![layout0, layout1],
        group_refs: vec![g0_ref, g1_ref],
        out: Vec::new(),
    };
    let mut cache = RenderGraphCache::default();
    let mut encoder = device.encoder();

    for frame in 0..2 {
        let mut graph = cache.begin_frame::<TwoGroupEnv>();
        let src_h = graph.create_texture("Src", RgTextureDesc::d2(4, 4, gfx::Format::Rgba8));
        let dst_h = graph.create_texture("Dst", RgTextureDesc::d2(4, 4, gfx::Format::Rgba8));
        let pass_buf_h = graph.import_buffer(
            "PassUbo",
            pass_buf.clone(),
            512,
            ResourceStateFlags::UNIFORM_BUFFER,
            ResourceStateFlags::UNIFORM_BUFFER,
        );
        let mut seed = graph.add_raster_pass("Seed");
        seed.use_color_target(0, src_h, AttachmentAccess::WriteClear([0.0; 4]));
        seed.execute(|_| Ok(()));

        let mut p = graph.add_raster_pass("TwoGroup");
        let bound = p
            .bind_params(TwoGroupParams {
                view: view_buf.clone(),
                pass_params: RgBufferSubSlice {
                    handle: pass_buf_h,
                    offset: 256,
                    size: 16,
                },
                tiles: RgBufferOrExternal::External(tiles_buf.clone()),
                src: src_h,
            })
            .unwrap();
        p.use_color_target(0, dst_h, AttachmentAccess::WriteOverwrite);
        p.never_cull();
        p.execute(move |ctx| {
            let built = ctx.build_params_bind_groups_with::<TwoGroupParams, _>(&bound, |env| {
                Ok((env.layouts.as_slice(), env.group_refs.as_slice()))
            })?;
            ctx.env_mut().out = built;
            Ok(())
        });

        env.out.clear();
        graph
            .compile_and_execute(&device, &mut encoder, &mut env)
            .unwrap();
        assert_eq!(env.out.len(), 2, "frame {frame} must bind both group 0 and group 1");
        assert_eq!(env.out[0].0, 0);
        assert_eq!(env.out[1].0, 1);
    }
    // Two distinct groups cached across frames without creating duplicates on frame 2.
    assert_eq!(cache.bind_cache.entry_count(), 2);
}
