use super::blackboard::{Blackboard, RgDepthProvider, RgFromBlackboard};
use super::execute::PassContext;
use super::RenderGraph;
use super::handle::{
    BufferTag, RendererListTag, RgHandle, RgRead, RgRendererListToken, RgWrite, SubresourceRange,
    TextureTag,
};
use super::params::RgPassParams;
use super::resource::{
    AccessMode, AttachmentAccess, FetchKind, ResourceStateFlags, RgBufferDesc, RgTextureDesc,
};
use crate::foundation::{Error, Result};
use crate::rhi::gpu;
use std::ops::{BitOr, BitOrAssign, Range};

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum QueueType {
    #[default]
    Graphics,
    Compute,
    Copy,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct PassFlags(u32);

impl PassFlags {
    pub const NONE: Self = Self(0);
    pub const NEVER_CULL: Self = Self(1 << 0);
    pub const ALLOW_UAV_OVERLAP: Self = Self(1 << 1);
    /// Reserved for future multi-queue async compute scheduling.
    pub const ASYNC_COMPUTE: Self = Self(1 << 2);

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

impl BitOr for PassFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for PassFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum ResourceRef {
    Texture(u16),
    Buffer(u16),
}

#[derive(Clone, Debug)]
pub struct ResourceAccessRecord {
    pub pass_id: u16,
    pub resource: ResourceRef,
    pub subresource: SubresourceRange,
    pub required_state: ResourceStateFlags,
    pub mode: AccessMode,
    pub is_attachment: bool,
    pub attachment_color_load: Option<gpu::LoadOp<[f32; 4]>>,
    pub attachment_depth_load: Option<gpu::LoadOp<f32>>,
    pub attachment_store: Option<gpu::StoreOp>,
    pub load_opt_dont_care: bool,
    pub store_opt_discard: bool,
}

#[derive(Clone, Debug)]
pub struct ColorTargetBinding {
    pub slot: u32,
    pub texture: u16,
    pub subresource: SubresourceRange,
    pub access: AttachmentAccess<[f32; 4]>,
    pub resolve_target: Option<u16>,
    pub resolved_load: gpu::LoadOp<[f32; 4]>,
    pub resolved_store: gpu::StoreOp,
    pub load_opt_dont_care: bool,
    pub store_opt_discard: bool,
    /// When `FetchReadWrite(SingleLayer)` is lowered to Ping-Pong, holds the prior read-only source texture index.
    pub fetch_source_texture: Option<u16>,
}

#[derive(Clone, Debug)]
pub struct DepthStencilBinding {
    pub texture: u16,
    pub subresource: SubresourceRange,
    /// `None` keeps the depth attachment read-only and permits shader sampling in the same pass.
    pub access: Option<AttachmentAccess<f32>>,
    pub resolved_ops: Option<(gpu::LoadOp<f32>, gpu::StoreOp)>,
    /// `None` keeps the stencil aspect read-only (or unused for non-stencil depth formats).
    pub stencil_access: Option<AttachmentAccess<u32>>,
    pub resolved_stencil_ops: Option<(gpu::LoadOp<u32>, gpu::StoreOp)>,
    pub load_opt_dont_care: bool,
    pub store_opt_discard: bool,
}

#[derive(Clone, Debug)]
pub struct InputAttachmentBinding {
    pub texture: u16,
    pub subresource: SubresourceRange,
    pub lowered_to_sampled: bool,
}

#[derive(Clone, Debug)]
pub enum PassKind {
    Raster {
        color_targets: Range<u32>,
        input_attachments: Range<u32>,
        depth_target: Option<DepthStencilBinding>,
    },
    Compute,
    Copy,
}

impl PassKind {
    pub fn kind_code(&self) -> u8 {
        match self {
            PassKind::Raster { .. } => 0,
            PassKind::Compute => 1,
            PassKind::Copy => 2,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SubpassNode {
    pub rp_group_id: u32,
    pub subpass_index: u16,
    pub first_pass: u32,
    pub pass_count: u32,
    pub input_attachment_count: u16,
}

#[derive(Clone, Debug)]
pub struct RenderPassGroup {
    pub first_pass: u32,
    pub pass_count: u32,
    pub subpasses: Range<u32>,
    pub color_targets: Range<u32>,
    pub depth_target: Option<DepthStencilBinding>,
    pub lowered_from_subpass: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum DependencyKind {
    Raw = 0,
    War = 1,
    Waw = 2,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct GraphEdge {
    pub from_pass: u16,
    pub to_pass: u16,
    pub resource: ResourceRef,
    pub kind: DependencyKind,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum BarrierKind {
    Transition = 0,
    Uav = 1,
    Aliasing = 2,
}

#[derive(Clone, Debug)]
pub struct RgBarrier {
    pub pass_id: u16,
    pub resource: ResourceRef,
    pub kind: BarrierKind,
    pub old_state: ResourceStateFlags,
    pub new_state: ResourceStateFlags,
    pub subresource: SubresourceRange,
    pub alias_prev_resource: Option<ResourceRef>,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum RendererListCullPolicy {
    /// Cull this pass (and avoid pulling upstream RAW dependencies) when all of its
    /// `CullPassIfEmpty` renderer lists are empty.
    #[default]
    CullPassIfEmpty,
    /// Keep this pass alive even when this list is empty (e.g. `WriteClear` base passes or
    /// mixed passes with non-list draws), while skipping list build and submission.
    KeepPassIfEmpty,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct PassRendererListRef {
    pub list_id: u16,
    pub policy: RendererListCullPolicy,
}

pub type ExecuteFn<'a, Env> = Box<dyn FnOnce(&mut PassContext<'_, Env>) -> Result<()> + 'a>;

pub struct PassNode<'a, Env> {
    pub id: u16,
    pub name: String,
    pub scope_id: u16,
    pub kind: PassKind,
    pub flags: PassFlags,
    pub queue: QueueType,
    pub accesses: Range<u32>,
    pub renderer_lists: Range<u32>,
    pub execute_fn: Option<ExecuteFn<'a, Env>>,

    // Filled during Compile
    pub is_culled: bool,
    pub exec_order: u32,
    pub rp_group_id: Option<u32>,
    pub subpass_index: u16,
    pub pre_barriers: Range<u32>,
    pub gpu_time_ms: Option<f32>,
}

/// Scoped pass declaration builder. Consumed by `.execute(...)` to seal the pass.
pub struct PassBuilder<'g, 'a, Env> {
    graph: &'g mut RenderGraph<'a, Env>,
    pass_id: u16,
    name: String,
    scope_id: u16,
    kind_tag: u8, // 0 = Raster, 1 = Compute, 2 = Copy
    flags: PassFlags,
    queue: QueueType,
    access_start: u32,
    renderer_list_start: u32,
    color_start: u32,
    input_start: u32,
    depth_target: Option<DepthStencilBinding>,
    committed: bool,
}

impl<'g, 'a, Env> PassBuilder<'g, 'a, Env> {
    pub(crate) fn new(
        graph: &'g mut RenderGraph<'a, Env>,
        name: impl Into<String>,
        kind_tag: u8,
    ) -> Self {
        let pass_id = graph.passes.len() as u16;
        let scope_id = graph.current_scope_id();
        let access_start = graph.cache.accesses.len() as u32;
        let renderer_list_start = graph.cache.pass_renderer_lists.len() as u32;
        let color_start = graph.cache.color_targets.len() as u32;
        let input_start = graph.cache.input_attachments.len() as u32;
        let queue = match kind_tag {
            1 => QueueType::Graphics,
            2 => QueueType::Graphics,
            _ => QueueType::Graphics,
        };
        Self {
            graph,
            pass_id,
            name: name.into(),
            scope_id,
            kind_tag,
            flags: PassFlags::NONE,
            queue,
            access_start,
            renderer_list_start,
            color_start,
            input_start,
            depth_target: None,
            committed: false,
        }
    }

    pub fn pass_id(&self) -> u16 {
        self.pass_id
    }

    pub fn blackboard(&self) -> &Blackboard {
        self.graph.blackboard()
    }

    pub fn create_texture(
        &mut self,
        name: impl Into<String>,
        desc: RgTextureDesc,
    ) -> RgHandle<TextureTag> {
        self.graph.create_texture(name, desc)
    }

    pub fn create_buffer(
        &mut self,
        name: impl Into<String>,
        desc: RgBufferDesc,
    ) -> RgHandle<BufferTag> {
        self.graph.create_buffer(name, desc)
    }

    pub fn set_flags(&mut self, flags: PassFlags) -> &mut Self {
        self.flags |= flags;
        self
    }

    pub fn never_cull(&mut self) -> &mut Self {
        self.flags |= PassFlags::NEVER_CULL;
        self
    }

    pub fn allow_uav_overlap(&mut self) -> &mut Self {
        self.flags |= PassFlags::ALLOW_UAV_OVERLAP;
        self
    }

    pub fn set_queue(&mut self, queue: QueueType) -> &mut Self {
        self.queue = queue;
        self
    }

    pub fn read_texture(
        &mut self,
        handle: RgHandle<TextureTag>,
        state: ResourceStateFlags,
    ) -> RgRead<TextureTag> {
        self.read_texture_subresource(handle, SubresourceRange::ALL, state)
    }

    pub fn read_texture_subresource(
        &mut self,
        handle: RgHandle<TextureTag>,
        subresource: SubresourceRange,
        state: ResourceStateFlags,
    ) -> RgRead<TextureTag> {
        if !self.graph.validate_texture_handle(handle, "texture read") {
            return RgRead::new(handle, self.pass_id, subresource);
        }
        self.graph.record_access(ResourceAccessRecord {
            pass_id: self.pass_id,
            resource: ResourceRef::Texture(handle.index),
            subresource,
            required_state: state,
            mode: AccessMode::Read,
            is_attachment: false,
            attachment_color_load: None,
            attachment_depth_load: None,
            attachment_store: None,
            load_opt_dont_care: false,
            store_opt_discard: false,
        });
        RgRead::new(handle, self.pass_id, subresource)
    }

    /// Declares a tile-local per-pixel `(x, y)` input attachment read.
    /// Compiles to a same-RenderPass subpass dependency when `native_subpasses == true`,
    /// and lowers automatically to a sequential RenderPass `SHADER_READ_PS` on `wgpu`.
    pub fn read_input_attachment(&mut self, handle: RgHandle<TextureTag>) -> RgRead<TextureTag> {
        self.read_input_attachment_subresource(handle, SubresourceRange::ALL)
    }

    pub fn read_input_attachment_subresource(
        &mut self,
        handle: RgHandle<TextureTag>,
        subresource: SubresourceRange,
    ) -> RgRead<TextureTag> {
        debug_assert_eq!(
            self.kind_tag, 0,
            "read_input_attachment is only valid on Raster passes"
        );
        if !self
            .graph
            .validate_texture_handle(handle, "input attachment")
        {
            return RgRead::new(handle, self.pass_id, subresource);
        }
        self.graph
            .cache
            .input_attachments
            .push(InputAttachmentBinding {
                texture: handle.index,
                subresource,
                lowered_to_sampled: false,
            });
        self.graph.record_access(ResourceAccessRecord {
            pass_id: self.pass_id,
            resource: ResourceRef::Texture(handle.index),
            subresource,
            required_state: ResourceStateFlags::INPUT_ATTACHMENT,
            mode: AccessMode::Read,
            is_attachment: true,
            attachment_color_load: None,
            attachment_depth_load: None,
            attachment_store: None,
            load_opt_dont_care: false,
            store_opt_discard: false,
        });
        RgRead::new(handle, self.pass_id, subresource)
    }

    pub fn write_texture(
        &mut self,
        handle: RgHandle<TextureTag>,
        state: ResourceStateFlags,
    ) -> RgWrite<TextureTag> {
        self.write_texture_subresource(handle, SubresourceRange::ALL, state)
    }

    pub fn write_texture_subresource(
        &mut self,
        handle: RgHandle<TextureTag>,
        subresource: SubresourceRange,
        state: ResourceStateFlags,
    ) -> RgWrite<TextureTag> {
        if !self.graph.validate_texture_handle(handle, "texture write") {
            return RgWrite::new(handle, self.pass_id, subresource);
        }
        let mode = if state.intersects(
            ResourceStateFlags::STORAGE_READ_WRITE_CS
                | ResourceStateFlags::STORAGE_READ_WRITE_PS
                | ResourceStateFlags::COLOR_ATTACHMENT_FETCH_RW,
        ) {
            AccessMode::ReadWrite
        } else {
            AccessMode::Write
        };
        self.graph.record_access(ResourceAccessRecord {
            pass_id: self.pass_id,
            resource: ResourceRef::Texture(handle.index),
            subresource,
            required_state: state,
            mode,
            is_attachment: false,
            attachment_color_load: None,
            attachment_depth_load: None,
            attachment_store: None,
            load_opt_dont_care: false,
            store_opt_discard: false,
        });
        RgWrite::new(handle, self.pass_id, subresource)
    }

    pub fn read_buffer(
        &mut self,
        handle: RgHandle<BufferTag>,
        state: ResourceStateFlags,
    ) -> RgRead<BufferTag> {
        if !self.graph.validate_buffer_handle(handle, "buffer read") {
            return RgRead::new(handle, self.pass_id, SubresourceRange::ALL);
        }
        self.graph.record_access(ResourceAccessRecord {
            pass_id: self.pass_id,
            resource: ResourceRef::Buffer(handle.index),
            subresource: SubresourceRange::ALL,
            required_state: state,
            mode: AccessMode::Read,
            is_attachment: false,
            attachment_color_load: None,
            attachment_depth_load: None,
            attachment_store: None,
            load_opt_dont_care: false,
            store_opt_discard: false,
        });
        RgRead::new(handle, self.pass_id, SubresourceRange::ALL)
    }

    pub fn write_buffer(
        &mut self,
        handle: RgHandle<BufferTag>,
        state: ResourceStateFlags,
    ) -> RgWrite<BufferTag> {
        if !self.graph.validate_buffer_handle(handle, "buffer write") {
            return RgWrite::new(handle, self.pass_id, SubresourceRange::ALL);
        }
        let mode = if state.intersects(
            ResourceStateFlags::STORAGE_READ_WRITE_CS | ResourceStateFlags::STORAGE_READ_WRITE_PS,
        ) {
            AccessMode::ReadWrite
        } else {
            AccessMode::Write
        };
        self.graph.record_access(ResourceAccessRecord {
            pass_id: self.pass_id,
            resource: ResourceRef::Buffer(handle.index),
            subresource: SubresourceRange::ALL,
            required_state: state,
            mode,
            is_attachment: false,
            attachment_color_load: None,
            attachment_depth_load: None,
            attachment_store: None,
            load_opt_dont_care: false,
            store_opt_discard: false,
        });
        RgWrite::new(handle, self.pass_id, SubresourceRange::ALL)
    }

    pub fn use_color_target(
        &mut self,
        slot: u32,
        handle: RgHandle<TextureTag>,
        access: AttachmentAccess<[f32; 4]>,
    ) -> RgWrite<TextureTag> {
        self.use_color_target_ex(slot, handle, SubresourceRange::ALL, access, None)
    }

    pub fn use_color_target_resolve(
        &mut self,
        slot: u32,
        msaa_handle: RgHandle<TextureTag>,
        resolve_target: RgHandle<TextureTag>,
        access: AttachmentAccess<[f32; 4]>,
    ) -> (RgWrite<TextureTag>, RgWrite<TextureTag>) {
        let msaa =
            self.use_color_target_ex(slot, msaa_handle, SubresourceRange::ALL, access, Some(resolve_target));
        let res = RgWrite::new(resolve_target, self.pass_id, SubresourceRange::ALL);
        (msaa, res)
    }

    /// Declares a tile-local Framebuffer Fetch color attachment (read + write on the same target).
    pub fn use_color_target_fetch(
        &mut self,
        slot: u32,
        handle: RgHandle<TextureTag>,
        kind: FetchKind,
    ) -> (RgRead<TextureTag>, RgWrite<TextureTag>) {
        let w = self.use_color_target_ex(
            slot,
            handle,
            SubresourceRange::ALL,
            AttachmentAccess::FetchReadWrite(kind),
            None,
        );
        let r = RgRead::new(handle, self.pass_id, SubresourceRange::ALL);
        (r, w)
    }

    pub fn use_color_target_ex(
        &mut self,
        slot: u32,
        handle: RgHandle<TextureTag>,
        subresource: SubresourceRange,
        access: AttachmentAccess<[f32; 4]>,
        resolve_target: Option<RgHandle<TextureTag>>,
    ) -> RgWrite<TextureTag> {
        debug_assert_eq!(
            self.kind_tag, 0,
            "use_color_target is only valid on Raster passes"
        );
        if !self.graph.validate_texture_handle(handle, "color target") {
            return RgWrite::new(handle, self.pass_id, subresource);
        }
        if let Some(resolve) = resolve_target
            && !self
                .graph
                .validate_texture_handle(resolve, "color resolve target")
        {
            return RgWrite::new(handle, self.pass_id, subresource);
        }
        let (required_state, mode) = match access {
            AttachmentAccess::FetchReadWrite(_) => (
                ResourceStateFlags::COLOR_ATTACHMENT_FETCH_RW,
                AccessMode::ReadWrite,
            ),
            AttachmentAccess::ReadModifyWrite => (
                ResourceStateFlags::COLOR_ATTACHMENT_WRITE,
                AccessMode::ReadWrite,
            ),
            AttachmentAccess::WriteClear(_) | AttachmentAccess::WriteOverwrite => (
                ResourceStateFlags::COLOR_ATTACHMENT_WRITE,
                AccessMode::Write,
            ),
        };
        let initial_load = match access {
            AttachmentAccess::WriteClear(c) => gpu::LoadOp::Clear(c),
            AttachmentAccess::WriteOverwrite => gpu::LoadOp::DontCare,
            AttachmentAccess::ReadModifyWrite | AttachmentAccess::FetchReadWrite(_) => {
                gpu::LoadOp::Load
            }
        };
        self.graph.cache.color_targets.push(ColorTargetBinding {
            slot,
            texture: handle.index,
            subresource,
            access,
            resolve_target: resolve_target.map(|r| r.index),
            resolved_load: initial_load,
            resolved_store: gpu::StoreOp::Store,
            load_opt_dont_care: false,
            store_opt_discard: false,
            fetch_source_texture: None,
        });
        self.graph.record_access(ResourceAccessRecord {
            pass_id: self.pass_id,
            resource: ResourceRef::Texture(handle.index),
            subresource,
            required_state,
            mode,
            is_attachment: true,
            attachment_color_load: Some(initial_load),
            attachment_depth_load: None,
            attachment_store: Some(gpu::StoreOp::Store),
            load_opt_dont_care: false,
            store_opt_discard: false,
        });
        if let Some(resolve) = resolve_target {
            self.graph.record_access(ResourceAccessRecord {
                pass_id: self.pass_id,
                resource: ResourceRef::Texture(resolve.index),
                subresource: SubresourceRange::ALL,
                required_state: ResourceStateFlags::COLOR_ATTACHMENT_WRITE,
                mode: AccessMode::Write,
                is_attachment: true,
                attachment_color_load: Some(gpu::LoadOp::DontCare),
                attachment_depth_load: None,
                attachment_store: Some(gpu::StoreOp::Store),
                load_opt_dont_care: true,
                store_opt_discard: false,
            });
        }
        RgWrite::new(handle, self.pass_id, subresource)
    }

    pub fn use_depth_stencil(
        &mut self,
        handle: RgHandle<TextureTag>,
        access: AttachmentAccess<f32>,
    ) -> RgWrite<TextureTag> {
        self.use_depth_stencil_subresource(handle, SubresourceRange::ALL, access)
    }

    pub fn use_depth_stencil_subresource(
        &mut self,
        handle: RgHandle<TextureTag>,
        subresource: SubresourceRange,
        access: AttachmentAccess<f32>,
    ) -> RgWrite<TextureTag> {
        debug_assert_eq!(
            self.kind_tag, 0,
            "use_depth_stencil is only valid on Raster passes"
        );
        if !self.graph.validate_texture_handle(handle, "depth stencil") {
            return RgWrite::new(handle, self.pass_id, subresource);
        }
        let initial_load = match access {
            AttachmentAccess::WriteClear(d) => gpu::LoadOp::Clear(d),
            AttachmentAccess::WriteOverwrite => gpu::LoadOp::DontCare,
            AttachmentAccess::ReadModifyWrite | AttachmentAccess::FetchReadWrite(_) => {
                gpu::LoadOp::Load
            }
        };
        let mode = match access {
            AttachmentAccess::ReadModifyWrite | AttachmentAccess::FetchReadWrite(_) => {
                AccessMode::ReadWrite
            }
            AttachmentAccess::WriteClear(_) | AttachmentAccess::WriteOverwrite => AccessMode::Write,
        };
        let has_stencil = self.graph.cache.textures[handle.index as usize]
            .desc()
            .format
            .has_stencil();
        let (stencil_access, resolved_stencil_ops) = if has_stencil {
            match access {
                AttachmentAccess::WriteClear(_) => (
                    Some(AttachmentAccess::WriteClear(0)),
                    Some((gpu::LoadOp::Clear(0), gpu::StoreOp::Store)),
                ),
                AttachmentAccess::WriteOverwrite => (
                    Some(AttachmentAccess::WriteOverwrite),
                    Some((gpu::LoadOp::DontCare, gpu::StoreOp::Store)),
                ),
                AttachmentAccess::ReadModifyWrite | AttachmentAccess::FetchReadWrite(_) => (
                    Some(AttachmentAccess::ReadModifyWrite),
                    Some((gpu::LoadOp::Load, gpu::StoreOp::Store)),
                ),
            }
        } else {
            (None, None)
        };
        self.depth_target = Some(DepthStencilBinding {
            texture: handle.index,
            subresource,
            access: Some(access),
            resolved_ops: Some((initial_load, gpu::StoreOp::Store)),
            stencil_access,
            resolved_stencil_ops,
            load_opt_dont_care: false,
            store_opt_discard: false,
        });
        self.graph.record_access(ResourceAccessRecord {
            pass_id: self.pass_id,
            resource: ResourceRef::Texture(handle.index),
            subresource,
            required_state: ResourceStateFlags::DEPTH_STENCIL_WRITE,
            mode,
            is_attachment: true,
            attachment_color_load: None,
            attachment_depth_load: Some(initial_load),
            attachment_store: Some(gpu::StoreOp::Store),
            load_opt_dont_care: false,
            store_opt_discard: false,
        });
        RgWrite::new(handle, self.pass_id, subresource)
    }

    pub fn use_depth_readonly(&mut self, handle: RgHandle<TextureTag>) -> RgRead<TextureTag> {
        self.use_depth_readonly_subresource(handle, SubresourceRange::ALL)
    }

    pub fn use_depth_readonly_subresource(
        &mut self,
        handle: RgHandle<TextureTag>,
        subresource: SubresourceRange,
    ) -> RgRead<TextureTag> {
        debug_assert_eq!(
            self.kind_tag, 0,
            "use_depth_readonly is only valid on Raster passes"
        );
        if !self
            .graph
            .validate_texture_handle(handle, "readonly depth")
        {
            return RgRead::new(handle, self.pass_id, subresource);
        }
        self.depth_target = Some(DepthStencilBinding {
            texture: handle.index,
            subresource,
            access: None,
            resolved_ops: None,
            stencil_access: None,
            resolved_stencil_ops: None,
            load_opt_dont_care: false,
            store_opt_discard: false,
        });
        self.graph.record_access(ResourceAccessRecord {
            pass_id: self.pass_id,
            resource: ResourceRef::Texture(handle.index),
            subresource,
            required_state: ResourceStateFlags::DEPTH_STENCIL_READ,
            mode: AccessMode::Read,
            is_attachment: true,
            attachment_color_load: None,
            attachment_depth_load: None,
            attachment_store: None,
            load_opt_dont_care: false,
            store_opt_discard: false,
        });
        RgRead::new(handle, self.pass_id, subresource)
    }

    /// Binds a depth-stencil attachment with read-only Depth (for Early-Z against PrePass)
    /// and writable Stencil (`Load`/`Store`) to stamp per-pixel ShadingModel IDs.
    pub fn use_depth_readonly_stencil_write(
        &mut self,
        handle: RgHandle<TextureTag>,
    ) -> RgWrite<TextureTag> {
        debug_assert_eq!(
            self.kind_tag, 0,
            "use_depth_readonly_stencil_write is only valid on Raster passes"
        );
        let subresource = SubresourceRange::ALL;
        if !self
            .graph
            .validate_texture_handle(handle, "readonly depth / stencil write")
        {
            return RgWrite::new(handle, self.pass_id, subresource);
        }
        let has_stencil = self.graph.cache.textures[handle.index as usize]
            .desc()
            .format
            .has_stencil();
        let (stencil_access, resolved_stencil_ops, required_state, mode) = if has_stencil {
            (
                Some(AttachmentAccess::ReadModifyWrite),
                Some((gpu::LoadOp::Load, gpu::StoreOp::Store)),
                ResourceStateFlags::DEPTH_STENCIL_WRITE,
                AccessMode::ReadWrite,
            )
        } else {
            (
                None,
                None,
                ResourceStateFlags::DEPTH_STENCIL_READ,
                AccessMode::Read,
            )
        };
        self.depth_target = Some(DepthStencilBinding {
            texture: handle.index,
            subresource,
            access: None,
            resolved_ops: None,
            stencil_access,
            resolved_stencil_ops,
            load_opt_dont_care: false,
            store_opt_discard: false,
        });
        self.graph.record_access(ResourceAccessRecord {
            pass_id: self.pass_id,
            resource: ResourceRef::Texture(handle.index),
            subresource,
            required_state,
            mode,
            is_attachment: true,
            attachment_color_load: None,
            attachment_depth_load: None,
            attachment_store: has_stencil.then_some(gpu::StoreOp::Store),
            load_opt_dont_care: false,
            store_opt_discard: false,
        });
        RgWrite::new(handle, self.pass_id, subresource)
    }

    pub fn use_depth_stencil_from_blackboard<T: RgDepthProvider>(
        &mut self,
        access: AttachmentAccess<f32>,
    ) -> Result<RgWrite<TextureTag>> {
        let depth = self.blackboard().require::<T>()?.depth_texture();
        Ok(self.use_depth_stencil(depth, access))
    }

    pub fn use_depth_readonly_from_blackboard<T: RgDepthProvider>(
        &mut self,
    ) -> Result<RgRead<TextureTag>> {
        let depth = self.blackboard().require::<T>()?.depth_texture();
        Ok(self.use_depth_readonly(depth))
    }

    pub fn use_depth_readonly_stencil_write_from_blackboard<T: RgDepthProvider>(
        &mut self,
    ) -> Result<RgWrite<TextureTag>> {
        let depth = self.blackboard().require::<T>()?.depth_texture();
        Ok(self.use_depth_readonly_stencil_write(depth))
    }

    pub fn use_renderer_list(
        &mut self,
        handle: RgHandle<RendererListTag>,
        policy: RendererListCullPolicy,
    ) -> RgRendererListToken {
        if !self
            .graph
            .validate_renderer_list_handle(handle, "renderer list")
        {
            return RgRendererListToken::new(handle, self.pass_id);
        }
        self.graph
            .cache
            .pass_renderer_lists
            .push(PassRendererListRef {
                list_id: handle.index,
                policy,
            });
        RgRendererListToken::new(handle, self.pass_id)
    }

    pub fn bind_params<P: RgPassParams>(&mut self, params: P) -> Result<P::Bound> {
        params.declare(self)
    }

    pub fn bind_from_blackboard<P: RgFromBlackboard + RgPassParams>(&mut self) -> Result<P::Bound> {
        let params = P::from_blackboard(self.blackboard())?;
        params.declare(self)
    }

    pub fn execute<F>(mut self, f: F) -> u16
    where
        F: FnOnce(&mut PassContext<'_, Env>) -> Result<()> + 'a,
    {
        self.commit_with(Some(Box::new(f)));
        self.pass_id
    }

    pub fn finish_noop(mut self) -> u16 {
        self.commit_with(None);
        self.pass_id
    }

    fn commit_with(&mut self, execute_fn: Option<ExecuteFn<'a, Env>>) {
        if self.committed {
            return;
        }
        self.committed = true;
        let access_end = self.graph.cache.accesses.len() as u32;
        let renderer_list_end = self.graph.cache.pass_renderer_lists.len() as u32;
        let color_end = self.graph.cache.color_targets.len() as u32;
        let input_end = self.graph.cache.input_attachments.len() as u32;
        let kind = match self.kind_tag {
            0 => PassKind::Raster {
                color_targets: self.color_start..color_end,
                input_attachments: self.input_start..input_end,
                depth_target: self.depth_target.take(),
            },
            1 => PassKind::Compute,
            _ => PassKind::Copy,
        };
        self.graph.passes.push(PassNode {
            id: self.pass_id,
            name: std::mem::take(&mut self.name),
            scope_id: self.scope_id,
            kind,
            flags: self.flags,
            queue: self.queue,
            accesses: self.access_start..access_end,
            renderer_lists: self.renderer_list_start..renderer_list_end,
            execute_fn,
            is_culled: true,
            exec_order: 0,
            rp_group_id: None,
            subpass_index: 0,
            pre_barriers: 0..0,
            gpu_time_ms: None,
        });
    }
}

impl<Env> Drop for PassBuilder<'_, '_, Env> {
    fn drop(&mut self) {
        if !self.committed {
            self.commit_with(None);
        }
    }
}

/// Thin trait wrapper for structured Raster passes (delegates to the single Builder kernel).
pub trait RgRasterPass<'a, Env>: Sized + 'a {
    type Data: 'a;
    type Output;

    fn name(&self) -> &str;
    fn setup(&mut self, pass: &mut PassBuilder<'_, 'a, Env>) -> Result<(Self::Data, Self::Output)>;
    fn execute(self, data: Self::Data, ctx: &mut PassContext<'_, Env>) -> Result<()>;
}

/// Thin trait wrapper for structured Compute passes.
pub trait RgComputePass<'a, Env>: Sized + 'a {
    type Data: 'a;
    type Output;

    fn name(&self) -> &str;
    fn setup(&mut self, pass: &mut PassBuilder<'_, 'a, Env>) -> Result<(Self::Data, Self::Output)>;
    fn execute(self, data: Self::Data, ctx: &mut PassContext<'_, Env>) -> Result<()>;
}

/// Thin trait wrapper for structured Copy passes.
pub trait RgCopyPass<'a, Env>: Sized + 'a {
    type Data: 'a;
    type Output;

    fn name(&self) -> &str;
    fn setup(&mut self, pass: &mut PassBuilder<'_, 'a, Env>) -> Result<(Self::Data, Self::Output)>;
    fn execute(self, data: Self::Data, ctx: &mut PassContext<'_, Env>) -> Result<()>;
}

pub(crate) fn validate_generation<T>(
    handle: super::handle::RgHandle<T>,
    expected: u16,
    label: &str,
) -> Result<()> {
    if handle.generation != expected {
        return Err(Error(format!(
            "stale RenderGraph {label} handle (generation {} != active {expected})",
            handle.generation
        )));
    }
    Ok(())
}
