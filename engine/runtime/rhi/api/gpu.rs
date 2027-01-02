use super::gfx::{
    Bindings, Blend, Buffer, CullMode, DepthState, DeviceId, Dimension, Format, FrameTarget,
    GraphicsPipeline, Readback, Resource, Sampler, SurfaceImage, Texture, TextureView, Topology,
    resource,
};
use crate::foundation::{Error, Result, ensure};
use std::{any::Any, future::Future, ops::Range, pin::Pin};

#[cfg(target_arch = "wasm32")]
use std::rc::Rc as Shared;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc as Shared;

// Browser queue completion travels back through the JS event loop. Allow a
// third frame while waiting for that callback, keeping native latency unchanged.
pub(crate) const MAX_ACTIVE_FRAMES: usize = if cfg!(target_arch = "wasm32") { 3 } else { 2 };

macro_rules! flags {
    ($name:ident: $($flag:ident = $value:expr),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        pub struct $name(u32);

        impl $name {
            pub const fn empty() -> Self {
                Self(0)
            }

            $(pub const $flag: Self = Self($value);)+

            pub fn contains(self, flags: Self) -> bool {
                self.0 & flags.0 == flags.0
            }

            pub fn is_empty(self) -> bool {
                self.0 == 0
            }

            pub const fn bits(self) -> u32 {
                self.0
            }
        }

        impl std::ops::BitOr for $name {
            type Output = Self;

            fn bitor(self, rhs: Self) -> Self {
                Self(self.0 | rhs.0)
            }
        }

        impl std::ops::BitOrAssign for $name {
            fn bitor_assign(&mut self, rhs: Self) {
                self.0 |= rhs.0;
            }
        }
    };
}

flags!(BufferUsage:
    VERTEX = 1, INDEX = 2, UNIFORM = 4, STORAGE = 8, COPY_SRC = 16, COPY_DST = 32,
    MAP_READ = 64, INDIRECT = 128,
);
flags!(TextureUsage:
    RENDER_ATTACHMENT = 1, SAMPLED = 2, COPY_SRC = 4, COPY_DST = 8, STORAGE = 16,
    TRANSIENT = 32,
);
flags!(ShaderStages: VERTEX = 1, FRAGMENT = 2, COMPUTE = 4);

#[derive(Clone, Copy, Debug)]
pub struct Capabilities {
    pub max_buffer_size: u64,
    pub max_texture_size_2d: u32,
    pub max_texture_size_3d: u32,
    pub max_bind_groups: u32,
    pub max_color_attachments: u32,
    pub max_color_attachment_bytes_per_sample: u32,
    pub max_sampled_textures_per_shader_stage: u32,
    pub min_uniform_buffer_offset_alignment: u32,
    pub compressed_bc: bool,
    pub compressed_astc: bool,
    pub load_op_dont_care: bool,
    pub transient_attachments: bool,
    pub is_tile_based: bool,
    pub native_subpasses: bool,
    pub framebuffer_fetch: bool,
    pub rg11b10ufloat_renderable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureDesc {
    pub size: [u32; 3],
    pub dimension: Dimension,
    pub format: Format,
    pub usage: TextureUsage,
    pub mip_levels: u32,
    pub samples: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ViewDimension {
    D2,
    D2Array,
    D3,
    Cube,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ViewDesc {
    pub base_mip: u32,
    pub mip_count: Option<u32>,
    pub base_layer: u32,
    pub layer_count: Option<u32>,
    pub aspect: TextureAspect,
    pub dimension: Option<ViewDimension>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextureAspect {
    #[default]
    All,
    Depth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BindingKind {
    Uniform,
    Storage { read_only: bool },
    Texture2D,
    Texture2DArray,
    Texture3D,
    TextureCube,
    DepthTexture2D,
    Sampler,
    ComparisonSampler,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BindingLayoutEntry {
    pub binding: u32,
    pub visibility: ShaderStages,
    pub kind: BindingKind,
    pub has_dynamic_offset: bool,
}

impl BindingLayoutEntry {
    pub const fn new(binding: u32, visibility: ShaderStages, kind: BindingKind) -> Self {
        Self {
            binding,
            visibility,
            kind,
            has_dynamic_offset: false,
        }
    }

    pub const fn with_dynamic_offset(mut self) -> Self {
        self.has_dynamic_offset = true;
        self
    }
}

pub enum Binding<'a> {
    Buffer(&'a Buffer),
    BufferSlice {
        buffer: &'a Buffer,
        offset: u64,
        size: Option<u64>,
    },
    Texture(&'a TextureView),
    Sampler(&'a Sampler),
}

pub struct BindingEntry<'a> {
    pub binding: u32,
    pub resource: Binding<'a>,
}

resource!(BindGroupLayout);
resource!(ShaderModule);
resource!(ComputePipeline);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrustedDxil<'a>(&'a [u8]);

impl<'a> TrustedDxil<'a> {
    pub fn bytes(self) -> &'a [u8] {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrustedSpirv<'a>(&'a [u32]);

impl<'a> TrustedSpirv<'a> {
    pub fn words(self) -> &'a [u32] {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShaderSource<'a> {
    Wgsl(&'a str),
    Dxil(TrustedDxil<'a>),
    Spirv(TrustedSpirv<'a>),
}

impl<'a> ShaderSource<'a> {
    /// # Safety
    /// The DXIL must be valid and built for this backend's entry point and pipeline layout.
    pub unsafe fn dxil(bytes: &'a [u8]) -> Self {
        Self::Dxil(TrustedDxil(bytes))
    }

    /// # Safety
    /// The SPIR-V must be valid and built for this backend's entry point and pipeline layout.
    pub unsafe fn spirv(words: &'a [u32]) -> Self {
        Self::Spirv(TrustedSpirv(words))
    }
}

#[derive(Clone, Copy)]
pub struct ShaderModuleDesc<'a> {
    pub label: &'a str,
    pub source: ShaderSource<'a>,
    pub entry: &'a str,
    pub workgroup_size: [u32; 3],
}

#[derive(Clone, Copy)]
pub struct ShaderStage<'a> {
    pub module: &'a ShaderModule,
    pub entry: &'a str,
    pub constants: &'a [(&'a str, f64)],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VertexFormat {
    Float32,
    Float32x2,
    Float32x3,
    Float32x4,
    Uint32,
    Uint32x2,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VertexStepMode {
    #[default]
    Vertex,
    Instance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VertexAttribute {
    pub location: u32,
    pub offset: u64,
    pub format: VertexFormat,
}

pub struct VertexBufferLayout<'a> {
    pub stride: u64,
    pub step_mode: VertexStepMode,
    pub attributes: &'a [VertexAttribute],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ColorTarget {
    pub format: Format,
    pub blend: Blend,
}

pub struct GraphicsPipelineDesc<'a> {
    pub label: &'a str,
    pub vertex: ShaderStage<'a>,
    pub fragment: Option<ShaderStage<'a>>,
    pub layout: &'a [BindGroupLayout],
    pub vertex_buffers: &'a [VertexBufferLayout<'a>],
    pub colors: &'a [ColorTarget],
    pub depth: Option<DepthState>,
    pub topology: Topology,
    pub cull: CullMode,
    pub samples: u32,
}

pub struct ComputePipelineDesc<'a> {
    pub label: &'a str,
    pub shader: ShaderStage<'a>,
    pub layout: &'a [BindGroupLayout],
    pub workgroup_size: [u32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LoadOp<T> {
    Load,
    Clear(T),
    DontCare,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreOp {
    Store,
    Discard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexFormat {
    U16,
    U32,
}

pub struct ColorAttachment<'a> {
    pub view: &'a TextureView,
    pub resolve: Option<&'a TextureView>,
    pub load: LoadOp<[f32; 4]>,
    pub store: StoreOp,
}

pub struct DepthAttachment<'a> {
    pub view: &'a TextureView,
    /// None keeps the depth attachment read-only and permits sampling it in the same pass.
    pub ops: Option<(LoadOp<f32>, StoreOp)>,
    /// None keeps stencil read-only (or unused on non-stencil depth formats).
    pub stencil_ops: Option<(LoadOp<u32>, StoreOp)>,
}

pub struct RenderPassDesc<'a> {
    pub label: &'a str,
    pub colors: &'a [ColorAttachment<'a>],
    pub depth: Option<DepthAttachment<'a>>,
}

#[derive(Clone, Copy, Debug)]
pub struct TextureCopy {
    pub origin: [u32; 3],
    pub extent: [u32; 3],
    pub mip_level: u32,
    pub offset: u64,
    pub bytes_per_row: u32,
    pub rows_per_image: u32,
}

#[doc(hidden)]
pub struct RecordedColor {
    pub view: TextureView,
    pub resolve: Option<TextureView>,
    pub load: LoadOp<[f32; 4]>,
    pub store: StoreOp,
}

#[doc(hidden)]
pub struct RecordedDepth {
    pub view: TextureView,
    pub ops: Option<(LoadOp<f32>, StoreOp)>,
    pub stencil_ops: Option<(LoadOp<u32>, StoreOp)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct InlineDynamicOffsets {
    offsets: [u32; Self::MAX_LEN],
    len: u8,
}

impl InlineDynamicOffsets {
    pub const MAX_LEN: usize = 4;

    pub const fn empty() -> Self {
        Self {
            offsets: [0; Self::MAX_LEN],
            len: 0,
        }
    }

    pub fn from_slice(slice: &[u32]) -> Self {
        assert!(
            slice.len() <= Self::MAX_LEN,
            "at most {} dynamic offsets supported per bind group, got {}",
            Self::MAX_LEN,
            slice.len()
        );
        let mut offsets = [0u32; Self::MAX_LEN];
        offsets[..slice.len()].copy_from_slice(slice);
        Self {
            offsets,
            len: slice.len() as u8,
        }
    }

    pub fn as_slice(&self) -> &[u32] {
        &self.offsets[..self.len as usize]
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[doc(hidden)]
pub enum RenderCommand {
    #[cfg(feature = "profiler")]
    BeginGroup(String),
    #[cfg(feature = "profiler")]
    EndGroup,
    Pipeline(GraphicsPipeline),
    Binding(u32, Bindings, InlineDynamicOffsets),
    VertexBuffer(u32, Buffer, Range<u64>),
    IndexBuffer(Buffer, Range<u64>, IndexFormat),
    Viewport([u32; 4]),
    Scissor([u32; 4]),
    StencilRef(u32),
    Draw(Range<u32>, Range<u32>),
    DrawIndexed(Range<u32>, i32, Range<u32>),
    DrawIndexedIndirect(Buffer, u64),
}

#[doc(hidden)]
pub enum ComputeCommand {
    #[cfg(feature = "profiler")]
    BeginGroup(String),
    #[cfg(feature = "profiler")]
    EndGroup,
    Pipeline(ComputePipeline),
    Binding(u32, Bindings),
    Dispatch([u32; 3]),
}

#[cfg(feature = "profiler")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PassProfileMeta {
    pub group: String,
    pub member_passes: Vec<String>,
}

#[cfg(feature = "profiler")]
pub fn submitted_triangles(topology: Topology, vertex_or_index_count: u32, instances: u32) -> u64 {
    if instances == 0 {
        return 0;
    }
    let per_instance = match topology {
        Topology::TriangleList => u64::from(vertex_or_index_count / 3),
        Topology::TriangleStrip => u64::from(vertex_or_index_count.saturating_sub(2)),
    };
    per_instance.saturating_mul(u64::from(instances))
}

#[doc(hidden)]
pub enum Command {
    #[cfg(feature = "profiler")]
    PushDebugGroup(String),
    #[cfg(feature = "profiler")]
    PopDebugGroup,
    Render {
        label: String,
        colors: Vec<RecordedColor>,
        depth: Option<RecordedDepth>,
        commands: Vec<RenderCommand>,
        #[cfg(feature = "profiler")]
        profile_meta: Option<PassProfileMeta>,
    },
    Compute {
        label: String,
        commands: Vec<ComputeCommand>,
        #[cfg(feature = "profiler")]
        profile_meta: Option<PassProfileMeta>,
    },
    CopyBuffer {
        source: Buffer,
        source_offset: u64,
        destination: Buffer,
        destination_offset: u64,
        size: u64,
    },
    CopyTextureToBuffer {
        source: Texture,
        destination: Buffer,
        copy: TextureCopy,
    },
    CopyBufferToTexture {
        source: Buffer,
        destination: Texture,
        copy: TextureCopy,
    },
}

/// Independently records an ordered list without holding a device or window borrow.
pub struct CommandEncoder {
    device: DeviceId,
    commands: Vec<Command>,
    render_state: RenderState,
    #[cfg(feature = "profiler")]
    profile_frame_id: Option<u64>,
}

impl CommandEncoder {
    pub fn new(device: DeviceId) -> Self {
        Self {
            device,
            commands: Vec::new(),
            render_state: RenderState::default(),
            #[cfg(feature = "profiler")]
            profile_frame_id: None,
        }
    }

    #[cfg(feature = "profiler")]
    pub fn set_profile_frame(&mut self, frame_id: u64) {
        self.profile_frame_id = Some(frame_id);
    }

    #[cfg(feature = "profiler")]
    pub fn set_last_pass_profile(&mut self, group: String, member_passes: Vec<String>) {
        let meta = PassProfileMeta {
            group,
            member_passes,
        };
        match self.commands.last_mut() {
            Some(Command::Render { profile_meta, .. })
            | Some(Command::Compute { profile_meta, .. }) => {
                *profile_meta = Some(meta);
            }
            _ => {}
        }
    }

    #[cfg(feature = "profiler")]
    pub fn push_debug_group(&mut self, label: impl Into<String>) {
        self.commands.push(Command::PushDebugGroup(label.into()));
    }

    #[cfg(feature = "profiler")]
    pub fn pop_debug_group(&mut self) {
        self.commands.push(Command::PopDebugGroup);
    }

    pub fn render_pass(&mut self, desc: RenderPassDesc<'_>) -> RenderPass<'_> {
        self.commands.push(Command::Render {
            label: desc.label.to_owned(),
            colors: desc
                .colors
                .iter()
                .map(|attachment| RecordedColor {
                    view: attachment.view.clone(),
                    resolve: attachment.resolve.cloned(),
                    load: attachment.load,
                    store: attachment.store,
                })
                .collect(),
            depth: desc.depth.map(|attachment| RecordedDepth {
                view: attachment.view.clone(),
                ops: attachment.ops,
                stencil_ops: attachment.stencil_ops,
            }),
            commands: Vec::new(),
            #[cfg(feature = "profiler")]
            profile_meta: None,
        });
        let Some(Command::Render { commands, .. }) = self.commands.last_mut() else {
            unreachable!()
        };
        self.render_state = RenderState::default();
        RenderPass(commands, &mut self.render_state)
    }

    pub fn compute_pass(&mut self, label: &str) -> ComputePass<'_> {
        self.commands.push(Command::Compute {
            label: label.to_owned(),
            commands: Vec::new(),
            #[cfg(feature = "profiler")]
            profile_meta: None,
        });
        let Some(Command::Compute { commands, .. }) = self.commands.last_mut() else {
            unreachable!()
        };
        ComputePass(commands)
    }

    pub fn copy_buffer(
        &mut self,
        source: &Buffer,
        source_offset: u64,
        destination: &Buffer,
        destination_offset: u64,
        size: u64,
    ) {
        self.commands.push(Command::CopyBuffer {
            source: source.clone(),
            source_offset,
            destination: destination.clone(),
            destination_offset,
            size,
        });
    }

    pub fn copy_texture_to_buffer(
        &mut self,
        source: &Texture,
        destination: &Buffer,
        copy: TextureCopy,
    ) {
        self.commands.push(Command::CopyTextureToBuffer {
            source: source.clone(),
            destination: destination.clone(),
            copy,
        });
    }

    pub fn copy_buffer_to_texture(
        &mut self,
        source: &Buffer,
        destination: &Texture,
        copy: TextureCopy,
    ) {
        self.commands.push(Command::CopyBufferToTexture {
            source: source.clone(),
            destination: destination.clone(),
            copy,
        });
    }

    /// Splice pre-recorded, same-device commands between graph passes.
    pub(crate) fn append(&mut self,other:CommandBuffer)->Result<()>{
        self.commands.extend(other.into_commands(self.device)?);
        self.render_state=RenderState::default();
        Ok(())
    }
    pub fn finish(self) -> CommandBuffer {
        CommandBuffer {
            device: self.device,
            commands: self.commands,
            #[cfg(feature = "profiler")]
            profile_frame_id: self.profile_frame_id,
        }
    }
}

// Indices into this pass' command list avoid retaining extra backend handles.
// Reborrowed subpasses see the same state. A new render pass starts empty.
#[derive(Default)]
struct RenderState {
    pipeline: Option<usize>,
    bind_groups: [Option<usize>; 4],
    vertex_buffers: [Option<usize>; 3],
    index: Option<usize>,
    stencil_ref: Option<u32>,
}

pub struct RenderPass<'a>(&'a mut Vec<RenderCommand>, &'a mut RenderState);

impl RenderPass<'_> {
    #[cfg(feature = "profiler")]
    pub fn begin_group(&mut self, name: impl Into<String>) {
        self.0.push(RenderCommand::BeginGroup(name.into()));
    }
    #[cfg(feature = "profiler")]
    pub fn end_group(&mut self) {
        self.0.push(RenderCommand::EndGroup);
    }
    pub fn reborrow(&mut self) -> RenderPass<'_> {
        RenderPass(self.0, self.1)
    }

    pub fn set_pipeline(&mut self, pipeline: &GraphicsPipeline) {
        if let Some(i) = self.1.pipeline
            && let RenderCommand::Pipeline(old) = &self.0[i]
            && old.same_resource(pipeline)
        {
            return;
        }
        self.1.pipeline = Some(self.0.len());
        self.0.push(RenderCommand::Pipeline(pipeline.clone()));
    }

    pub fn set_bind_group(&mut self, index: u32, bindings: &Bindings) {
        self.set_bind_group_with_offsets(index, bindings, &[]);
    }

    pub fn set_bind_group_with_offsets(
        &mut self,
        index: u32,
        bindings: &Bindings,
        dynamic_offsets: &[u32],
    ) {
        if let Some(slot) = self.1.bind_groups.get_mut(index as usize) {
            if let Some(i) = *slot
                && let RenderCommand::Binding(_, old, old_offsets) = &self.0[i]
                && old.same_resource(bindings)
                && old_offsets.as_slice() == dynamic_offsets
            {
                return;
            }
            *slot = Some(self.0.len());
        }
        self.0.push(RenderCommand::Binding(
            index,
            bindings.clone(),
            InlineDynamicOffsets::from_slice(dynamic_offsets),
        ));
    }

    pub fn set_vertex_buffer(&mut self, slot: u32, buffer: &Buffer, bytes: Range<u64>) {
        if let Some(cached) = self.1.vertex_buffers.get_mut(slot as usize) {
            if let Some(i) = *cached
                && let RenderCommand::VertexBuffer(_, old, range) = &self.0[i]
                && *range == bytes
                && old.same_resource(buffer)
            {
                return;
            }
            *cached = Some(self.0.len());
        }
        self.0
            .push(RenderCommand::VertexBuffer(slot, buffer.clone(), bytes));
    }

    pub fn set_index_buffer(&mut self, buffer: &Buffer, bytes: Range<u64>, format: IndexFormat) {
        if let Some(i) = self.1.index
            && let RenderCommand::IndexBuffer(old, range, fmt) = &self.0[i]
            && *range == bytes
            && *fmt == format
            && old.same_resource(buffer)
        {
            return;
        }
        self.1.index = Some(self.0.len());
        self.0
            .push(RenderCommand::IndexBuffer(buffer.clone(), bytes, format));
    }

    /// Top-left origin in physical pixels. Clip depth remains [0,1].
    pub fn set_viewport(&mut self, rect: [u32; 4]) {
        self.0.push(RenderCommand::Viewport(rect));
    }

    pub fn set_scissor(&mut self, rect: [u32; 4]) {
        self.0.push(RenderCommand::Scissor(rect));
    }

    pub fn set_stencil_reference(&mut self, reference: u32) {
        if self.1.stencil_ref == Some(reference) {
            return;
        }
        self.1.stencil_ref = Some(reference);
        self.0.push(RenderCommand::StencilRef(reference));
    }

    pub fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) {
        self.0.push(RenderCommand::Draw(vertices, instances));
    }

    pub fn draw_indexed(&mut self, indices: Range<u32>, base_vertex: i32, instances: Range<u32>) {
        self.0
            .push(RenderCommand::DrawIndexed(indices, base_vertex, instances));
    }

    /// One indexed draw. The producer writes five 32-bit words in API order:
    /// index count, instance count, first index, signed base vertex, zero first instance.
    pub fn draw_indexed_indirect(&mut self, args: &Buffer, offset: u64) -> Result<()> {
        ensure(self.1.index.is_some(), "indirect draw requires an index buffer")?;
        ensure(
            offset.is_multiple_of(4) && offset.checked_add(INDEXED_ARGS_BYTES).is_some(),
            "invalid indexed indirect argument offset",
        )?;
        self.0.push(RenderCommand::DrawIndexedIndirect(args.clone(), offset));
        Ok(())
    }
}

pub struct ComputePass<'a>(&'a mut Vec<ComputeCommand>);

impl ComputePass<'_> {
    #[cfg(feature = "profiler")]
    pub fn begin_group(&mut self, name: impl Into<String>) {
        self.0.push(ComputeCommand::BeginGroup(name.into()));
    }
    #[cfg(feature = "profiler")]
    pub fn end_group(&mut self) {
        self.0.push(ComputeCommand::EndGroup);
    }
    pub fn reborrow(&mut self) -> ComputePass<'_> {
        ComputePass(self.0)
    }

    pub fn set_pipeline(&mut self, pipeline: &ComputePipeline) {
        self.0.push(ComputeCommand::Pipeline(pipeline.clone()));
    }

    pub fn set_bind_group(&mut self, index: u32, bindings: &Bindings) {
        self.0
            .push(ComputeCommand::Binding(index, bindings.clone()));
    }

    pub fn dispatch(&mut self, workgroups: [u32; 3]) {
        self.0.push(ComputeCommand::Dispatch(workgroups));
    }
}

/// Owns every recorded resource reference and can be submitted only once.
pub struct CommandBuffer {
    device: DeviceId,
    commands: Vec<Command>,
    #[cfg(feature = "profiler")]
    profile_frame_id: Option<u64>,
}

impl CommandBuffer {
    #[cfg(feature = "profiler")]
    pub fn profile_frame_id(&self) -> Option<u64> {
        self.profile_frame_id
    }

    #[doc(hidden)]
    pub fn into_commands(self, device: DeviceId) -> Result<Vec<Command>> {
        ensure(
            self.device == device,
            "command buffer belongs to another device",
        )?;
        Ok(self.commands)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SubmissionId {
    device: DeviceId,
    serial: u64,
}

impl SubmissionId {
    #[doc(hidden)]
    pub fn new(device: DeviceId, serial: u64) -> Self {
        Self { device, serial }
    }

    pub fn serial(self, device: DeviceId) -> Result<u64> {
        ensure(
            self.device == device,
            "submission belongs to another device",
        )?;
        Ok(self.serial)
    }
}

/// Nonblocking transfer on a submitted staging buffer. The caller keeps
/// the previous presentation until poll returns mapped bytes or an error.
pub struct PendingRead {
    pub(crate) submission: SubmissionId,
    pub(crate) bytes: std::sync::Arc<std::sync::OnceLock<Result<Vec<u8>>>>,
}

impl PendingRead {
    pub fn poll<'a>(&'a self, queue: &dyn Queue) -> Result<Option<&'a [u8]>> {
        if !queue.is_complete(self.submission)? {
            return Ok(None);
        }
        match self.bytes.get() {
            Some(Ok(data)) => Ok(Some(data)),
            Some(Err(e)) => Err(Error(e.to_string())),
            None => Ok(None),
        }
    }
}

pub trait Queue {
    /// Submits buffers in slice order. The returned ticket covers the complete batch.
    fn submit(&self, batch: Vec<CommandBuffer>) -> Result<SubmissionId>;
    fn is_complete(&self, submission: SubmissionId) -> Result<bool>;
    fn wait(&self, submission: SubmissionId) -> Pin<Box<dyn Future<Output = Result<()>> + '_>>;
}

pub use crate::window::PresentMode;

pub trait Surface {
    fn format(&self) -> Result<Format>;
    fn acquire(&mut self, width: u32, height: u32) -> Result<Option<FrameTarget>>;
    fn present(&mut self, image: SurfaceImage) -> Result<()>;
    fn supported_present_modes(&self) -> Vec<PresentMode> {
        vec![PresentMode::VSync]
    }
    fn present_mode(&self) -> PresentMode {
        PresentMode::VSync
    }
    fn set_present_mode(&mut self, mode: PresentMode) -> Result<PresentMode> {
        Ok(mode.resolve_supported(&self.supported_present_modes()))
    }
}

pub const INDEXED_ARGS_BYTES: u64 = 5 * 4;

/// Limits actually granted by the device. No multi-draw, first-instance or
/// indirect-count feature is required by the single-draw path.
#[derive(Clone, Copy, Debug)]
pub struct IndirectLimits {
    pub vertex_storage: bool,
    pub storage_buffers_per_stage: u32,
    pub storage_binding_bytes: u64,
    pub storage_offset_alignment: u32,
    pub workgroups_per_dimension: u32,
    pub workgroup_size_x: u32,
}

pub trait Device {
    fn id(&self) -> DeviceId;
    fn capabilities(&self) -> Capabilities;
    /// Physical test for an Equal pass that replays the completed, matching
    /// min-depth prepass. Never use this for arbitrary Equal draws.
    fn matched_prepass_compare(&self) -> super::gfx::DepthCompare {
        super::gfx::DepthCompare::Equal
    }
    fn indirect_limits(&self) -> Option<IndirectLimits> {
        None
    }
    fn supports_texture(&self, format: Format, usage: TextureUsage) -> bool;
    fn buffer(&self, size: u64, usage: BufferUsage) -> Result<Buffer>;
    fn labeled_buffer(&self, _label: &str, size: u64, usage: BufferUsage) -> Result<Buffer> {
        self.buffer(size, usage)
    }
    /// Schedules an upload before the next submission on this device's queue.
    fn upload_buffer(&self, buffer: &Buffer, offset: u64, bytes: &[u8]) -> Result<()>;
    fn texture(&self, desc: TextureDesc) -> Result<Texture>;
    fn labeled_texture(&self, _label: &str, desc: TextureDesc) -> Result<Texture> {
        self.texture(desc)
    }
    fn view_as(&self, texture: &Texture, desc: ViewDesc) -> Result<TextureView>;
    fn view(&self, texture: &Texture) -> Result<TextureView> {
        self.view_as(texture, ViewDesc::default())
    }
    fn upload_texture(&self, texture: &Texture, rgba: &[u8]) -> Result<()>;
    fn upload_texture_mip(
        &self,
        texture: &Texture,
        mip_level: u32,
        array_layer: u32,
        width: u32,
        height: u32,
        bytes: &[u8],
    ) -> Result<()>;
    fn sampler(&self) -> Result<Sampler>;
    fn sampler_with(&self, desc: super::gfx::SamplerDesc) -> Result<Sampler>;
    fn create_shader_module(&self, desc: &ShaderModuleDesc<'_>) -> Result<ShaderModule>;
    fn bind_group_layout(&self, entries: &[BindingLayoutEntry]) -> Result<BindGroupLayout>;
    fn bind_group(
        &self,
        layout: &BindGroupLayout,
        entries: &[BindingEntry<'_>],
    ) -> Result<Bindings>;
    fn graphics_pipeline(&self, desc: &GraphicsPipelineDesc<'_>) -> Result<GraphicsPipeline>;
    /// Submit or poll an on-screen PSO. None means keep the last presentation
    /// and continue pumping uploads. Offscreen one-shot draws use graphics_pipeline.
    fn prepare_graphics_pipeline(
        &self, desc: &GraphicsPipelineDesc<'_>,
    ) -> Result<Option<GraphicsPipeline>> {
        self.graphics_pipeline(desc).map(Some)
    }
    fn compute_pipeline(&self, desc: &ComputePipelineDesc<'_>) -> Result<ComputePipeline>;
    /// Evicts cached compiled pipelines so hot-reloaded shader modules do not accumulate
    /// unbounded GPU pipeline objects. Callers holding live pipeline handles keep them alive.
    fn clear_pipeline_cache(&self) {}
    fn encoder(&self) -> CommandEncoder {
        CommandEncoder::new(self.id())
    }
    fn queue(&self) -> &dyn Queue;
    fn surface(&mut self) -> &mut dyn Surface;
    fn read_rgba<'a>(&'a self, texture: &'a Texture) -> Readback<'a>;
    /// Start a map without waiting for the queue. Required on native GPU
    /// backends which transfer ownership of an in-flight selection.
    fn begin_read_buffer(
        &self,
        _buffer: &Buffer,
        _len: u64,
        _submission: SubmissionId,
    ) -> Result<PendingRead> {
        Err(Error("nonblocking buffer map unavailable".into()))
    }
    /// Reads a staging range owned by the caller until the operation completes.
    fn read_buffer<'a>(
        &'a self,
        buffer: &'a Buffer,
        range: Range<u64>,
        submission: SubmissionId,
    ) -> Readback<'a>;
    #[cfg(feature = "profiler")]
    fn poll_profiler_gpu(&self) {}
    #[cfg(feature = "profiler")]
    fn last_submission_rendering_counts(&self) -> crate::profiler::RenderingFrameCounts {
        Default::default()
    }
    #[cfg(feature = "profiler")]
    fn last_submission_has_gpu_query(&self) -> bool {
        false
    }
    #[cfg(feature = "profiler")]
    fn timestamp_query_supported(&self) -> bool {
        false
    }
    #[cfg(feature = "profiler")]
    fn timestamp_period_ns(&self) -> f32 {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_indirect_preserves_offsets_and_rejects_invalid_ranges() {
        let id = DeviceId::allocate();
        let mut encoder = CommandEncoder::new(id);
        let args = Buffer::new(id, [0u32; 10]);
        let mut pass = encoder.render_pass(RenderPassDesc {
            label: "indirect", colors: &[], depth: None,
        });
        assert!(pass.draw_indexed_indirect(&args, 0).is_err());
        pass.set_index_buffer(&Buffer::new(id, 1u32), 0..12, IndexFormat::U32);
        assert!(pass.draw_indexed_indirect(&args, 2).is_err());
        assert!(pass.draw_indexed_indirect(&args, u64::MAX - 3).is_err());
        pass.draw_indexed_indirect(&args, 0).unwrap();
        pass.reborrow().draw_indexed_indirect(&args, 20).unwrap();
        assert!(matches!(&pass.0[1..], [
            RenderCommand::DrawIndexedIndirect(a, 0),
            RenderCommand::DrawIndexedIndirect(b, 20)
        ] if a.same_resource(b) && a.same_resource(&args)));
    }

    #[test]
    fn pass_reuses_only_unchanged_draw_state_including_reborrows() {
        let id = DeviceId::allocate();
        let mut encoder = CommandEncoder::new(id);
        let pipe = GraphicsPipeline::new(id, 0u32);
        let other = GraphicsPipeline::new(id, 0u32);
        let mesh = Buffer::new(id, 0u32);
        for _ in 0..2 {
            let mut pass = encoder.render_pass(RenderPassDesc {
                label: "batch",
                colors: &[],
                depth: None,
            });
            for _ in 0..3 {
                let mut child = pass.reborrow();
                child.set_pipeline(&pipe);
                child.set_vertex_buffer(0, &mesh, 0..32);
                child.set_index_buffer(&mesh, 32..48, IndexFormat::U32);
                child.draw_indexed(0..3, 0, 0..1);
            }
            assert_eq!(pass.0.len(), 6);
            pass.set_pipeline(&other);
            pass.set_vertex_buffer(0, &mesh, 16..32);
            pass.set_index_buffer(&mesh, 32..48, IndexFormat::U16);
            pass.set_index_buffer(&mesh, 32..40, IndexFormat::U16);
            assert_eq!(pass.0.len(), 10);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_worker_can_record_and_transfer_its_own_buffer() {
        let device = DeviceId::allocate();
        let commands = std::thread::spawn(move || {
            let source = Buffer::new(device, "source");
            let destination = Buffer::new(device, "destination");
            let mut encoder = CommandEncoder::new(device);
            encoder.copy_buffer(&source, 0, &destination, 16, 8);
            encoder.finish()
        })
        .join()
        .unwrap()
        .into_commands(device)
        .unwrap();
        let [
            Command::CopyBuffer {
                source,
                destination,
                destination_offset,
                size,
                ..
            },
        ] = commands.as_slice()
        else {
            panic!("the worker did not record the copy");
        };
        assert_eq!(*source.get::<&str>(device).unwrap(), "source");
        assert_eq!(*destination.get::<&str>(device).unwrap(), "destination");
        assert_eq!((*destination_offset, *size), (16, 8));
    }

    #[test]
    fn another_device_rejects_command_buffers_and_submission_tickets() {
        let origin = DeviceId::allocate();
        let other = DeviceId::allocate();
        assert!(
            CommandEncoder::new(origin)
                .finish()
                .into_commands(other)
                .is_err()
        );
        assert_eq!(SubmissionId::new(origin, 7).serial(origin).unwrap(), 7);
        assert!(SubmissionId::new(origin, 7).serial(other).is_err());
    }

    #[test]
    fn mobile_and_buffer_slice_rhi_extensions_record_expected_descriptors() {
        let device = DeviceId::allocate();
        let buffer = Buffer::new(device, "slice_buf");
        let slice = Binding::BufferSlice {
            buffer: &buffer,
            offset: 256,
            size: Some(128),
        };
        match slice {
            Binding::BufferSlice { offset, size, .. } => {
                assert_eq!(offset, 256);
                assert_eq!(size, Some(128));
            }
            _ => panic!("expected BufferSlice binding"),
        }

        let transient = TextureUsage::RENDER_ATTACHMENT | TextureUsage::TRANSIENT;
        assert!(transient.contains(TextureUsage::TRANSIENT));
        assert!(BufferUsage::INDIRECT.contains(BufferUsage::INDIRECT));

        let view = TextureView::new(device, "rt");
        let mut encoder = CommandEncoder::new(device);
        {
            let _pass = encoder.render_pass(RenderPassDesc {
                label: "dont_care_pass",
                colors: &[ColorAttachment {
                    view: &view,
                    resolve: None,
                    load: LoadOp::DontCare,
                    store: StoreOp::Discard,
                }],
                depth: Some(DepthAttachment {
                    view: &view,
                    ops: Some((LoadOp::DontCare, StoreOp::Discard)),
                    stencil_ops: None,
                }),
            });
        }
        let commands = encoder.finish().into_commands(device).unwrap();
        let [Command::Render { colors, depth, .. }] = commands.as_slice() else {
            panic!("expected single render pass");
        };
        assert_eq!(colors[0].load, LoadOp::DontCare);
        assert_eq!(colors[0].store, StoreOp::Discard);
        assert_eq!(
            depth.as_ref().unwrap().ops,
            Some((LoadOp::DontCare, StoreOp::Discard))
        );

        let caps = Capabilities {
            max_buffer_size: 1024,
            max_texture_size_2d: 2048,
            max_texture_size_3d: 256,
            max_bind_groups: 4,
            max_color_attachments: 4,
            max_color_attachment_bytes_per_sample: 32,
            max_sampled_textures_per_shader_stage: 16,
            min_uniform_buffer_offset_alignment: 256,
            compressed_bc: false,
            compressed_astc: true,
            load_op_dont_care: true,
            transient_attachments: true,
            is_tile_based: true,
            native_subpasses: false,
            framebuffer_fetch: false,
            rg11b10ufloat_renderable: true,
        };
        assert!(caps.load_op_dont_care && caps.transient_attachments && caps.is_tile_based);
        assert_eq!(caps.min_uniform_buffer_offset_alignment, 256);
        assert!(!caps.native_subpasses && !caps.framebuffer_fetch);
        assert!(caps.rg11b10ufloat_renderable);
    }

    #[test]
    fn pass_records_dynamic_offsets_and_deduplicates_per_bind_group_slot() {
        let id = DeviceId::allocate();
        let mut encoder = CommandEncoder::new(id);
        let group_pass = Bindings::new(id, "pass");
        let group_mat_a = Bindings::new(id, "mat_a");
        let group_mat_b = Bindings::new(id, "mat_b");
        let group_obj = Bindings::new(id, "obj");

        {
            let mut pass = encoder.render_pass(RenderPassDesc {
                label: "dynamic_offsets",
                colors: &[],
                depth: None,
            });
            pass.set_bind_group(0, &group_pass);
            pass.set_bind_group(0, &group_pass); // duplicate skipped
            pass.set_bind_group(1, &group_mat_a);
            pass.set_bind_group_with_offsets(2, &group_obj, &[0]);
            pass.set_bind_group_with_offsets(2, &group_obj, &[0]); // identical offset skipped
            pass.set_bind_group_with_offsets(2, &group_obj, &[256]); // new offset emitted
            pass.set_bind_group(1, &group_mat_b); // new group emitted
            pass.set_bind_group_with_offsets(2, &group_obj, &[256]); // still identical slot 2 skipped
        }
        {
            // New render pass resets per-slot cache.
            let mut pass = encoder.render_pass(RenderPassDesc {
                label: "second_pass",
                colors: &[],
                depth: None,
            });
            pass.set_bind_group_with_offsets(2, &group_obj, &[256]);
        }

        let commands = encoder.finish().into_commands(id).unwrap();
        let [
            Command::Render {
                commands: first, ..
            },
            Command::Render {
                commands: second, ..
            },
        ] = commands.as_slice()
        else {
            panic!("expected two render passes");
        };
        assert_eq!(first.len(), 5);
        assert_eq!(second.len(), 1);
        match &first[3] {
            RenderCommand::Binding(2, _, offsets) => assert_eq!(offsets.as_slice(), &[256]),
            _ => panic!("expected dynamic offset binding at index 3"),
        }
        match &second[0] {
            RenderCommand::Binding(2, _, offsets) => assert_eq!(offsets.as_slice(), &[256]),
            _ => panic!("expected binding in second pass after state reset"),
        }
        let dyn_entry = BindingLayoutEntry::new(0, ShaderStages::VERTEX, BindingKind::Uniform)
            .with_dynamic_offset();
        assert!(dyn_entry.has_dynamic_offset);
    }

    #[test]
    fn vertex_slot_0_and_1_deduplicate_independently_and_support_instance_step_mode() {
        let id = DeviceId::allocate();
        let mut encoder = CommandEncoder::new(id);
        let mesh = Buffer::new(id, "mesh");
        let instances = Buffer::new(id, "instances");
        let instances_other = Buffer::new(id, "instances_other");

        let attrs = [
            VertexAttribute {
                location: 7,
                offset: 0,
                format: VertexFormat::Uint32x2,
            },
            VertexAttribute {
                location: 8,
                offset: 8,
                format: VertexFormat::Uint32,
            },
        ];
        let instance_layout = VertexBufferLayout {
            stride: 8,
            step_mode: VertexStepMode::Instance,
            attributes: &attrs,
        };
        assert_eq!(instance_layout.step_mode, VertexStepMode::Instance);

        {
            let mut pass = encoder.render_pass(RenderPassDesc {
                label: "dual_slot",
                colors: &[],
                depth: None,
            });
            pass.set_vertex_buffer(0, &mesh, 0..64);
            pass.set_vertex_buffer(1, &instances, 0..32);
            pass.set_vertex_buffer(0, &mesh, 0..64); // dup slot 0 skipped
            pass.set_vertex_buffer(1, &instances, 0..32); // dup slot 1 skipped
            pass.set_vertex_buffer(1, &instances, 0..64); // range changed -> emitted
            pass.set_vertex_buffer(0, &mesh, 0..64); // slot 0 still unchanged -> skipped
            pass.set_vertex_buffer(1, &instances_other, 0..64); // buffer changed -> emitted
        }
        {
            let mut pass = encoder.render_pass(RenderPassDesc {
                label: "reset_pass",
                colors: &[],
                depth: None,
            });
            pass.set_vertex_buffer(1, &instances_other, 0..64); // reset in new pass -> emitted
        }

        let commands = encoder.finish().into_commands(id).unwrap();
        let [
            Command::Render {
                commands: first, ..
            },
            Command::Render {
                commands: second, ..
            },
        ] = commands.as_slice()
        else {
            panic!("expected two render passes");
        };
        assert_eq!(first.len(), 4);
        assert_eq!(second.len(), 1);
    }

    #[test]
    fn inline_dynamic_offsets_stores_offsets_inline() {
        let empty = InlineDynamicOffsets::empty();
        assert!(empty.is_empty());
        assert_eq!(empty.len(), 0);
        assert_eq!(empty.as_slice(), &[] as &[u32]);

        let offs = InlineDynamicOffsets::from_slice(&[0, 256, 512]);
        assert!(!offs.is_empty());
        assert_eq!(offs.len(), 3);
        assert_eq!(offs.as_slice(), &[0, 256, 512]);
        assert!(std::mem::size_of::<InlineDynamicOffsets>() <= 24);
    }

    #[cfg(feature = "profiler")]
    #[test]
    fn submitted_triangles_covers_triangle_list_strip_and_instances() {
        assert_eq!(submitted_triangles(Topology::TriangleList, 9, 1), 3);
        assert_eq!(submitted_triangles(Topology::TriangleList, 9, 4), 12);
        assert_eq!(submitted_triangles(Topology::TriangleList, 2, 5), 0);
        assert_eq!(submitted_triangles(Topology::TriangleList, 9, 0), 0);

        assert_eq!(submitted_triangles(Topology::TriangleStrip, 4, 1), 2);
        assert_eq!(submitted_triangles(Topology::TriangleStrip, 5, 3), 9);
        assert_eq!(submitted_triangles(Topology::TriangleStrip, 2, 3), 0);
        assert_eq!(submitted_triangles(Topology::TriangleStrip, 10, 0), 0);
    }

    #[cfg(feature = "profiler")]
    #[test]
    fn encoder_render_and_compute_passes_record_debug_groups() {
        let id = DeviceId::allocate();
        let mut encoder = CommandEncoder::new(id);
        encoder.push_debug_group("PostProcess");
        encoder.push_debug_group("Bloom");
        {
            let mut rp = encoder.render_pass(RenderPassDesc {
                label: "BloomBright",
                colors: &[],
                depth: None,
            });
            rp.begin_group("SubPassA");
            rp.draw(0..3, 0..1);
            rp.end_group();
        }
        {
            let mut cp = encoder.compute_pass("Skinning");
            cp.begin_group("Dispatch0");
            cp.dispatch([1, 1, 1]);
            cp.end_group();
        }
        encoder.pop_debug_group();
        encoder.pop_debug_group();

        let commands = encoder.finish().into_commands(id).unwrap();
        assert_eq!(commands.len(), 6);
        assert!(matches!(&commands[0], Command::PushDebugGroup(name) if name == "PostProcess"));
        assert!(matches!(&commands[1], Command::PushDebugGroup(name) if name == "Bloom"));
        match &commands[2] {
            Command::Render { label, commands, .. } => {
                assert_eq!(label, "BloomBright");
                assert_eq!(commands.len(), 3);
                assert!(matches!(&commands[0], RenderCommand::BeginGroup(name) if name == "SubPassA"));
                assert!(matches!(&commands[2], RenderCommand::EndGroup));
            }
            _ => panic!("expected Command::Render"),
        }
        match &commands[3] {
            Command::Compute { label, commands, .. } => {
                assert_eq!(label, "Skinning");
                assert_eq!(commands.len(), 3);
                assert!(matches!(&commands[0], ComputeCommand::BeginGroup(name) if name == "Dispatch0"));
                assert!(matches!(&commands[2], ComputeCommand::EndGroup));
            }
            _ => panic!("expected Command::Compute"),
        }
        assert!(matches!(&commands[4], Command::PopDebugGroup));
        assert!(matches!(&commands[5], Command::PopDebugGroup));
    }

    #[test]
    fn shader_module_handle_reports_identity_and_device_isolation() {
        let dev_a = DeviceId::allocate();
        let dev_b = DeviceId::allocate();
        let mod_a = ShaderModule::new(dev_a, "vs_mod");
        let mod_a_clone = mod_a.clone();
        let mod_other = ShaderModule::new(dev_a, "vs_mod");

        assert!(mod_a.same_resource(&mod_a_clone));
        assert_eq!(mod_a.resource_key(), mod_a_clone.resource_key());
        assert!(!mod_a.same_resource(&mod_other));
        assert_ne!(mod_a.resource_key(), mod_other.resource_key());
        assert_eq!(*mod_a.get::<&str>(dev_a).unwrap(), "vs_mod");
        assert!(mod_a.get::<&str>(dev_b).is_err());
    }

    #[test]
    fn render_pass_deduplicates_vertex_buffer_slot2() {
        let dev = DeviceId::allocate();
        let buf_a = Buffer::new(dev, "slot2_a");
        let buf_b = Buffer::new(dev, "slot2_b");
        let mut encoder = CommandEncoder::new(dev);
        {
            let mut rp = encoder.render_pass(RenderPassDesc {
                label: "SkinnedVelocity",
                colors: &[],
                depth: None,
            });
            rp.set_vertex_buffer(2, &buf_a, 0..64);
            rp.set_vertex_buffer(2, &buf_a, 0..64); // duplicate -> deduplicated
            rp.set_vertex_buffer(2, &buf_a, 0..128); // range changed -> emitted
            rp.set_vertex_buffer(2, &buf_b, 0..128); // buffer changed -> emitted
            rp.set_vertex_buffer(2, &buf_b, 0..128); // duplicate -> deduplicated
        }
        let commands = encoder.finish().into_commands(dev).unwrap();
        let Command::Render { commands, .. } = &commands[0] else {
            panic!("expected Command::Render");
        };
        let slot2_cmds: Vec<_> = commands
            .iter()
            .filter(|c| matches!(c, RenderCommand::VertexBuffer(2, _, _)))
            .collect();
        assert_eq!(slot2_cmds.len(), 3);
    }
}
