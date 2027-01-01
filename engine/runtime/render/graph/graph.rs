pub mod allocator;
pub mod barrier;
pub mod blackboard;
pub mod compile;
pub mod execute;
pub mod handle;
pub mod history;
pub mod params;
pub mod pass;
pub mod resource;
pub mod snapshot;
#[cfg(test)]
pub(crate) mod tests;

pub use allocator::{PoolSlotRecord, PooledResourceAllocator, RgTransientAllocator};
pub use snapshot::{
    RgCaptureMode, RgDebugAccess, RgDebugBarrier, RgDebugEdge, RgDebugPass, RgDebugPoolSlot,
    RgDebugResource, RgDebugRpGroup, RgDebugScope, RgDebugSnapshot, RgDebugSubpass,
    SNAPSHOT_HEADER_BYTES, SNAPSHOT_MAGIC, SNAPSHOT_VERSION,
};

pub use blackboard::{Blackboard, FromBlackboard, RgBlackboardParam, RgDepthProvider, RgFromBlackboard};
pub use execute::{PassContext, RgOutputs, RgPassResources, RgResolvedResources};
pub use handle::{
    BufferTag, HistoryFallback, HistoryReuseMode, ImportedHistoryTexture, RendererListTag,
    RgExported, RgHandle, RgHistorySlot, RgRead, RgRendererListToken, RgTextureAspect, RgWrite,
    SubresourceRange, TextureTag,
};
pub use history::{HistoryRegistry, RgPersistentTexture};
pub use params::{
    FrameBindGroupCache, GpuUniform, NameBindCollector, ParamSlotKind, ParamSlotSchema,
    RgBoundBufferOrExternal, RgBoundBufferSubSlice, RgBoundTextureOrExternal, RgBufferOrExternal,
    RgBufferSubSlice, RgParamBinder, RgPassParams, RgTextureOrExternal, SystemShaderContract,
    UniformFieldLayout, UniformLayout, validate_pass_contract,
};
pub use pass::{
    BarrierKind, ColorTargetBinding, DependencyKind, DepthStencilBinding, GraphEdge,
    InputAttachmentBinding, PassBuilder, PassFlags, PassKind, PassNode, PassRendererListRef,
    QueueType, RenderPassGroup, RendererListCullPolicy, ResourceAccessRecord, ResourceRef,
    RgBarrier, RgComputePass, RgCopyPass, RgRasterPass, SubpassNode,
};
pub use resource::{
    AccessMode, AttachmentAccess, BufferBacking, BufferNode, ExtractTarget, FetchKind,
    ResourceStateFlags, RgBufferDesc, RgBufferSlice, RgTextureDesc, TextureBacking,
    TextureLayoutGroup, TextureNode,
};

use crate::foundation::{Error, Result};
use crate::rhi::{gfx, gpu};

#[derive(Clone, Debug)]
pub struct ScopeNode {
    pub name: String,
    pub parent: Option<u16>,
}

/// RAII scope marker guard for grouping RenderGraph passes across CPU Profiler,
/// GPU Profiler, and RenderDoc/RHI debug groups.
///
/// Unlike [`RenderGraph::with_scope`], `RgScope` does not isolate `Blackboard`
/// entries so stages that publish resources into the active view blackboard
/// (e.g. skinning) remain visible to downstream passes.
pub struct RgScope<'g, 'a, Env> {
    graph: &'g mut RenderGraph<'a, Env>,
    isolate_blackboard: bool,
}

impl<'g, 'a, Env> RgScope<'g, 'a, Env> {
    pub fn new(graph: &'g mut RenderGraph<'a, Env>, name: impl Into<String>) -> Self {
        Self::push(graph, name, false)
    }

    fn push(
        graph: &'g mut RenderGraph<'a, Env>,
        name: impl Into<String>,
        isolate_blackboard: bool,
    ) -> Self {
        let parent = graph.current_scope_id();
        let scope_id = graph.cache.scopes.len() as u16;
        graph.cache.scopes.push(ScopeNode {
            name: name.into(),
            parent: Some(parent),
        });
        graph.cache.scope_stack.push(scope_id);
        if isolate_blackboard {
            graph.cache.blackboard.push_scope();
        }
        Self {
            graph,
            isolate_blackboard,
        }
    }
}

impl<'a, Env> std::ops::Deref for RgScope<'_, 'a, Env> {
    type Target = RenderGraph<'a, Env>;

    fn deref(&self) -> &Self::Target {
        self.graph
    }
}

impl<'a, Env> std::ops::DerefMut for RgScope<'_, 'a, Env> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.graph
    }
}

impl<Env> Drop for RgScope<'_, '_, Env> {
    fn drop(&mut self) {
        if self.isolate_blackboard {
            self.graph.cache.blackboard.pop_scope();
        }
        self.graph.cache.scope_stack.pop();
    }
}

/// First-class declarative renderer list metadata tracked by the pure RenderGraph kernel.
#[derive(Clone, Debug)]
pub struct RendererListNode {
    pub id: u16,
    pub name: String,
    pub item_count: u32,
    pub is_culled: bool,
}

/// Cross-frame persistent storage retaining flat `Vec` capacities, `HistoryRegistry`,
/// and per-frame caches across frames with zero unsafe allocation.
pub struct RenderGraphCache {
    pub(crate) textures: Vec<TextureNode>,
    pub(crate) buffers: Vec<BufferNode>,
    pub(crate) renderer_lists: Vec<RendererListNode>,
    pub(crate) pass_renderer_lists: Vec<PassRendererListRef>,
    pub(crate) accesses: Vec<ResourceAccessRecord>,
    pub(crate) color_targets: Vec<ColorTargetBinding>,
    pub(crate) input_attachments: Vec<InputAttachmentBinding>,
    pub(crate) rp_groups: Vec<RenderPassGroup>,
    pub(crate) subpasses: Vec<SubpassNode>,
    pub(crate) edges: Vec<GraphEdge>,
    pub(crate) barriers: Vec<RgBarrier>,
    pub(crate) epilogue_barriers: Vec<RgBarrier>,
    pub(crate) subresource_states: Vec<ResourceStateFlags>,
    pub(crate) scopes: Vec<ScopeNode>,
    pub(crate) scope_stack: Vec<u16>,
    pub(crate) blackboard: Blackboard,
    pub(crate) history: HistoryRegistry,
    pub(crate) allocator: PooledResourceAllocator,
    pub(crate) bind_cache: FrameBindGroupCache,
    pub(crate) collector: NameBindCollector,
    pub(crate) generation: u16,
    pub(crate) frame_index: u64,
    pub(crate) last_logical_memory_bytes: u64,
    pub(crate) last_physical_memory_bytes: u64,
    pub(crate) capture_mode: RgCaptureMode,
    pub(crate) last_snapshot_bytes: Option<Vec<u8>>,
    pub strict_validation: bool,
    pub immediate_mode: bool,
    pub synthesize_barriers_always: bool,
}

impl Default for RenderGraphCache {
    fn default() -> Self {
        Self {
            textures: Vec::new(),
            buffers: Vec::new(),
            renderer_lists: Vec::new(),
            pass_renderer_lists: Vec::new(),
            accesses: Vec::new(),
            color_targets: Vec::new(),
            input_attachments: Vec::new(),
            rp_groups: Vec::new(),
            subpasses: Vec::new(),
            edges: Vec::new(),
            barriers: Vec::new(),
            epilogue_barriers: Vec::new(),
            subresource_states: Vec::new(),
            scopes: Vec::new(),
            scope_stack: Vec::new(),
            blackboard: Blackboard::default(),
            history: HistoryRegistry::default(),
            allocator: PooledResourceAllocator::default(),
            bind_cache: FrameBindGroupCache::default(),
            collector: NameBindCollector::default(),
            generation: 0,
            frame_index: 0,
            last_logical_memory_bytes: 0,
            last_physical_memory_bytes: 0,
            capture_mode: RgCaptureMode::Off,
            last_snapshot_bytes: None,
            strict_validation: cfg!(debug_assertions),
            immediate_mode: false,
            synthesize_barriers_always: false,
        }
    }
}

impl RenderGraphCache {
    pub fn capture_mode(&self) -> RgCaptureMode {
        self.capture_mode
    }

    pub fn set_capture_mode(&mut self, mode: RgCaptureMode) {
        self.capture_mode = mode;
    }

    pub fn last_snapshot_bytes(&self) -> Option<&[u8]> {
        self.last_snapshot_bytes.as_deref()
    }

    pub fn clear_snapshot(&mut self) {
        self.last_snapshot_bytes = None;
    }
    pub fn history(&self) -> &HistoryRegistry {
        &self.history
    }

    pub fn history_mut(&mut self) -> &mut HistoryRegistry {
        &mut self.history
    }

    pub fn allocate_history_slot(&mut self, mode: HistoryReuseMode) -> RgHistorySlot {
        self.history.allocate_slot(mode)
    }

    /// Returns or allocates a per-view named history slot for any feature or extension.
    pub fn history_slot(
        &mut self,
        view_key: u64,
        slot_name: &'static str,
        mode: HistoryReuseMode,
    ) -> RgHistorySlot {
        self.history.get_or_allocate_keyed(view_key, slot_name, mode)
    }

    /// Retires all keyed history slots belonging to views not present in `active_views`,
    /// returning their physical storage to the history texture pool. Call only after submit succeeds.
    pub fn retire_missing_view_histories(&mut self, active_views: &std::collections::HashSet<u64>) {
        for (old, usage) in self.history.retire_missing_views(active_views) {
            self.allocator
                .return_retired_texture(old.desc, usage, old.texture, old.view);
        }
    }

    /// Drop the logical history of a single slot after successful submission.
    /// Only the storage can be reused by a subsequent history write.
    pub fn retire_history_slot(&mut self, slot: RgHistorySlot) {
        if let Some((old, usage)) = self.history.remove_slot_with_usage(slot) {
            self.allocator
                .return_retired_texture(old.desc, usage, old.texture, old.view);
        }
    }

    /// Commits staged history updates after GPU queue submission succeeds and runs idle pool & bind-group GC.
    pub fn commit_frame_submission(&mut self, max_idle_frames: u32) {
        let retired = self.history.commit_staged();
        for (old, usage) in retired {
            self.allocator
                .return_retired_texture(old.desc, usage, old.texture, old.view);
        }
        // Release per-frame imported/transient views (including swapchain outputs)
        // before surface present/reconfigure while preserving Vec capacities.
        self.textures.clear();
        self.buffers.clear();
        self.renderer_lists.clear();
        self.pass_renderer_lists.clear();
        self.blackboard.clear();
        self.allocator.end_frame_gc(max_idle_frames);
        self.bind_cache.advance_frame_and_gc(max_idle_frames);
    }

    /// Discards staged history updates when frame submission fails.
    pub fn rollback_frame_submission(&mut self) {
        self.history.discard_staged();
        self.textures.clear();
        self.buffers.clear();
        self.renderer_lists.clear();
        self.pass_renderer_lists.clear();
        self.blackboard.clear();
    }

    pub fn transient_pool_bytes(&self) -> u64 {
        self.allocator
            .debug_slot_records()
            .iter()
            .filter(|s| !s.is_memoryless)
            .map(|s| s.capacity_bytes)
            .sum()
    }

    pub fn reset_device_resources(&mut self) {
        self.history.clear_all_textures();
        self.allocator.clear_device();
        self.bind_cache.clear();
    }

    /// Starts a new frame graph reusing all internal flat `Vec` capacities.
    pub fn begin_frame<'a, Env>(&'a mut self) -> RenderGraph<'a, Env> {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.frame_index = self.frame_index.wrapping_add(1);
        self.textures.clear();
        self.buffers.clear();
        self.renderer_lists.clear();
        self.pass_renderer_lists.clear();
        self.accesses.clear();
        self.color_targets.clear();
        self.input_attachments.clear();
        self.rp_groups.clear();
        self.subpasses.clear();
        self.edges.clear();
        self.barriers.clear();
        self.epilogue_barriers.clear();
        self.subresource_states.clear();
        self.scopes.clear();
        self.scope_stack.clear();
        self.blackboard.clear();
        self.collector.clear();
        self.history.discard_staged();

        self.scopes.push(ScopeNode {
            name: "Frame".into(),
            parent: None,
        });
        self.scope_stack.push(0);

        RenderGraph {
            cache: self,
            passes: Vec::new(),
            texture_exports: Vec::new(),
            buffer_exports: Vec::new(),
            declaration_error: None,
        }
    }
}

/// Single-frame declarative RenderGraph builder borrowing `RenderGraphCache`.
pub struct RenderGraph<'a, Env> {
    pub(crate) cache: &'a mut RenderGraphCache,
    pub(crate) passes: Vec<PassNode<'a, Env>>,
    pub(crate) texture_exports: Vec<(u16, ResourceStateFlags)>,
    pub(crate) buffer_exports: Vec<(u16, ResourceStateFlags)>,
    pub(crate) declaration_error: Option<Error>,
}

impl<'a, Env> RenderGraph<'a, Env> {
    pub(crate) fn record_declaration_error(&mut self, err: Error) {
        if self.declaration_error.is_none() {
            self.declaration_error = Some(err);
        }
    }

    pub(crate) fn validate_texture_handle(
        &mut self,
        handle: RgHandle<TextureTag>,
        role: &str,
    ) -> bool {
        if let Err(err) = pass::validate_generation(handle, self.cache.generation, role) {
            self.record_declaration_error(err);
            return false;
        }
        if usize::from(handle.index) >= self.cache.textures.len() {
            self.record_declaration_error(Error(format!(
                "invalid RenderGraph {role} handle index {} (texture count {})",
                handle.index,
                self.cache.textures.len()
            )));
            return false;
        }
        true
    }

    pub(crate) fn validate_buffer_handle(
        &mut self,
        handle: RgHandle<BufferTag>,
        role: &str,
    ) -> bool {
        if let Err(err) = pass::validate_generation(handle, self.cache.generation, role) {
            self.record_declaration_error(err);
            return false;
        }
        if usize::from(handle.index) >= self.cache.buffers.len() {
            self.record_declaration_error(Error(format!(
                "invalid RenderGraph {role} handle index {} (buffer count {})",
                handle.index,
                self.cache.buffers.len()
            )));
            return false;
        }
        true
    }

    pub(crate) fn validate_renderer_list_handle(
        &mut self,
        handle: RgHandle<RendererListTag>,
        role: &str,
    ) -> bool {
        if let Err(err) = pass::validate_generation(handle, self.cache.generation, role) {
            self.record_declaration_error(err);
            return false;
        }
        if usize::from(handle.index) >= self.cache.renderer_lists.len() {
            self.record_declaration_error(Error(format!(
                "invalid RenderGraph {role} handle index {} (renderer list count {})",
                handle.index,
                self.cache.renderer_lists.len()
            )));
            return false;
        }
        true
    }

    /// Registers a filtered renderer list in the current frame graph and returns its typed handle.
    pub fn register_renderer_list(
        &mut self,
        name: impl Into<String>,
        item_count: u32,
    ) -> RgHandle<RendererListTag> {
        let index = self.cache.renderer_lists.len() as u16;
        let generation = self.cache.generation;
        self.cache.renderer_lists.push(RendererListNode {
            id: index,
            name: name.into(),
            item_count,
            is_culled: true,
        });
        RgHandle::new(index, generation)
    }

    pub fn renderer_list_count(&self) -> usize {
        self.cache.renderer_lists.len()
    }
    pub fn generation(&self) -> u16 {
        self.cache.generation
    }

    pub fn current_scope_id(&self) -> u16 {
        self.cache.scope_stack.last().copied().unwrap_or(0)
    }

    pub fn blackboard(&self) -> &Blackboard {
        &self.cache.blackboard
    }

    pub fn blackboard_mut(&mut self) -> &mut Blackboard {
        &mut self.cache.blackboard
    }

    /// Opens a nested RAII marker scope without isolating `Blackboard` entries.
    pub fn scope<'g>(&'g mut self, name: impl Into<String>) -> RgScope<'g, 'a, Env> {
        RgScope::new(self, name)
    }

    /// Runs `f` inside a nested Event Scope and scoped `Blackboard` frame.
    pub fn with_scope<R>(
        &mut self,
        name: impl Into<String>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let mut guard = RgScope::push(self, name, true);
        f(&mut guard)
    }

    pub fn create_texture(
        &mut self,
        name: impl Into<String>,
        desc: RgTextureDesc,
    ) -> RgHandle<TextureTag> {
        let index = self.cache.textures.len() as u16;
        let generation = self.cache.generation;
        self.cache.textures.push(TextureNode {
            name: name.into(),
            backing: TextureBacking::Transient {
                desc,
                deduced_usage: desc.extra_usage,
            },
            first_use_pass: u32::MAX,
            last_use_pass: 0,
            first_rp_group: u32::MAX,
            last_rp_group: 0,
            is_culled: true,
            has_written: false,
            memoryless_eligible: false,
            is_memoryless: false,
            pool_slot_id: None,
            physical_texture: None,
            physical_view: None,
            ping_pong_source: None,
        });
        RgHandle::new(index, generation)
    }

    pub fn import_texture(
        &mut self,
        name: impl Into<String>,
        texture: Option<gfx::Texture>,
        view: gfx::TextureView,
        desc: RgTextureDesc,
        initial_state: ResourceStateFlags,
        final_state: ResourceStateFlags,
    ) -> RgHandle<TextureTag> {
        let index = self.cache.textures.len() as u16;
        let generation = self.cache.generation;
        self.cache.textures.push(TextureNode {
            name: name.into(),
            backing: TextureBacking::External {
                texture: texture.clone(),
                view: view.clone(),
                desc,
                initial_state,
                final_state,
                history_slot: None,
            },
            first_use_pass: u32::MAX,
            last_use_pass: 0,
            first_rp_group: u32::MAX,
            last_rp_group: 0,
            is_culled: false,
            has_written: true,
            memoryless_eligible: false,
            is_memoryless: false,
            pool_slot_id: None,
            physical_texture: texture,
            physical_view: Some(view),
            ping_pong_source: None,
        });
        RgHandle::new(index, generation)
    }

    pub fn import_persistent_texture(
        &mut self,
        name: impl Into<String>,
        persistent: &RgPersistentTexture,
        final_state: ResourceStateFlags,
    ) -> RgHandle<TextureTag> {
        self.import_texture(
            name,
            Some(persistent.texture.clone()),
            persistent.view.clone(),
            persistent.desc,
            persistent.last_state,
            final_state,
        )
    }

    /// Returns or allocates a per-view named history slot directly during graph construction.
    pub fn history_slot(
        &mut self,
        view_key: u64,
        slot_name: &'static str,
        mode: HistoryReuseMode,
    ) -> RgHistorySlot {
        self.cache.history_slot(view_key, slot_name, mode)
    }

    /// Imports a managed cross-frame history texture; automatically falls back to a 1x1 texture
    /// on first frame or descriptor/size mismatch without failing graph construction.
    pub fn import_history(
        &mut self,
        device: &dyn gpu::Device,
        name: impl Into<String>,
        slot: RgHistorySlot,
        expected: RgTextureDesc,
        fallback: HistoryFallback,
    ) -> Result<ImportedHistoryTexture> {
        if let Some(existing) = self.cache.history.get(slot).cloned()
            && existing.matches_expected(expected, slot.mode)
        {
            let allocated_size = [existing.desc.size[0], existing.desc.size[1]];
            let index = self.cache.textures.len() as u16;
            let generation = self.cache.generation;
            self.cache.textures.push(TextureNode {
                name: name.into(),
                backing: TextureBacking::External {
                    texture: Some(existing.texture.clone()),
                    view: existing.view.clone(),
                    desc: existing.desc,
                    initial_state: existing.last_state,
                    final_state: existing.last_state,
                    history_slot: Some(slot.slot_id),
                },
                first_use_pass: u32::MAX,
                last_use_pass: 0,
                first_rp_group: u32::MAX,
                last_rp_group: 0,
                is_culled: false,
                has_written: true,
                memoryless_eligible: false,
                is_memoryless: false,
                pool_slot_id: None,
                physical_texture: Some(existing.texture),
                physical_view: Some(existing.view),
                ping_pong_source: None,
            });
            return Ok(ImportedHistoryTexture {
                handle: RgHandle::new(index, generation),
                is_valid: true,
                allocated_size,
            });
        }
        let (fb_tex, fb_view) = self.cache.history.fallback_texture(device, fallback)?;
        let fb_desc = RgTextureDesc::d2(1, 1, gfx::Format::Rgba8);
        let handle = self.import_texture(
            name,
            Some(fb_tex),
            fb_view,
            fb_desc,
            ResourceStateFlags::SHADER_READ_PS,
            ResourceStateFlags::SHADER_READ_PS,
        );
        Ok(ImportedHistoryTexture {
            handle,
            is_valid: false,
            allocated_size: [1, 1],
        })
    }

    /// Queues a transient texture to replace `slot` in `HistoryRegistry` upon successful execution.
    pub fn extract_history(
        &mut self,
        handle: RgHandle<TextureTag>,
        slot: RgHistorySlot,
        final_state: ResourceStateFlags,
    ) -> Result<()> {
        pass::validate_generation(handle, self.cache.generation, "texture")?;
        let node = self
            .cache
            .textures
            .get_mut(usize::from(handle.index))
            .ok_or_else(|| Error("invalid texture handle for extract_history".into()))?;
        match &node.backing {
            TextureBacking::Transient {
                desc,
                deduced_usage,
            } => {
                node.backing = TextureBacking::Extracted {
                    desc: *desc,
                    deduced_usage: *deduced_usage | final_state.to_texture_usage(),
                    final_state,
                    target: ExtractTarget::History(slot.slot_id),
                };
                node.is_culled = false;
                Ok(())
            }
            _ => Err(Error(format!(
                "only transient texture '{}' can be extracted to history",
                node.name
            ))),
        }
    }

    /// Marks a transient texture for one-shot receipt extraction after `compile_and_execute`.
    pub fn export_texture(
        &mut self,
        handle: RgHandle<TextureTag>,
        final_state: ResourceStateFlags,
    ) -> Result<RgExported<TextureTag>> {
        pass::validate_generation(handle, self.cache.generation, "texture")?;
        let export_index = self.texture_exports.len() as u16;
        let node = self
            .cache
            .textures
            .get_mut(usize::from(handle.index))
            .ok_or_else(|| Error("invalid texture handle for export_texture".into()))?;
        match &node.backing {
            TextureBacking::Transient {
                desc,
                deduced_usage,
            } => {
                node.backing = TextureBacking::Extracted {
                    desc: *desc,
                    deduced_usage: *deduced_usage,
                    final_state,
                    target: ExtractTarget::Receipt(export_index),
                };
                node.is_culled = false;
                self.texture_exports.push((handle.index, final_state));
                Ok(RgExported::new(export_index, self.cache.generation))
            }
            _ => Err(Error(format!(
                "only transient texture '{}' can be exported",
                node.name
            ))),
        }
    }

    pub fn create_buffer(
        &mut self,
        name: impl Into<String>,
        desc: RgBufferDesc,
    ) -> RgHandle<BufferTag> {
        let index = self.cache.buffers.len() as u16;
        let generation = self.cache.generation;
        self.cache.buffers.push(BufferNode {
            name: name.into(),
            backing: BufferBacking::Transient {
                desc,
                deduced_usage: desc.extra_usage,
            },
            first_use_pass: u32::MAX,
            last_use_pass: 0,
            is_culled: true,
            has_written: false,
            pool_slot_id: None,
            pool_offset: 0,
            physical: None,
        });
        RgHandle::new(index, generation)
    }

    pub fn import_buffer(
        &mut self,
        name: impl Into<String>,
        buffer: gfx::Buffer,
        size: u64,
        initial_state: ResourceStateFlags,
        final_state: ResourceStateFlags,
    ) -> RgHandle<BufferTag> {
        self.import_buffer_slice(name, buffer, 0, size, initial_state, final_state)
    }

    /// Imports an offset/size sub-range of a shared physical buffer as an independent logical node.
    pub fn import_buffer_slice(
        &mut self,
        name: impl Into<String>,
        buffer: gfx::Buffer,
        offset: u64,
        size: u64,
        initial_state: ResourceStateFlags,
        final_state: ResourceStateFlags,
    ) -> RgHandle<BufferTag> {
        let slice = RgBufferSlice {
            buffer,
            offset,
            size,
        };
        let index = self.cache.buffers.len() as u16;
        let generation = self.cache.generation;
        self.cache.buffers.push(BufferNode {
            name: name.into(),
            backing: BufferBacking::External {
                slice: slice.clone(),
                initial_state,
                final_state,
            },
            first_use_pass: u32::MAX,
            last_use_pass: 0,
            is_culled: false,
            has_written: true,
            pool_slot_id: None,
            pool_offset: offset,
            physical: Some(slice),
        });
        RgHandle::new(index, generation)
    }

    pub fn export_buffer(
        &mut self,
        handle: RgHandle<BufferTag>,
        final_state: ResourceStateFlags,
    ) -> Result<RgExported<BufferTag>> {
        pass::validate_generation(handle, self.cache.generation, "buffer")?;
        let export_index = self.buffer_exports.len() as u16;
        let node = self
            .cache
            .buffers
            .get_mut(usize::from(handle.index))
            .ok_or_else(|| Error("invalid buffer handle for export_buffer".into()))?;
        match &node.backing {
            BufferBacking::Transient {
                desc,
                deduced_usage,
            } => {
                node.backing = BufferBacking::Extracted {
                    desc: *desc,
                    deduced_usage: *deduced_usage,
                    final_state,
                    export_index,
                };
                node.is_culled = false;
                self.buffer_exports.push((handle.index, final_state));
                Ok(RgExported::new(export_index, self.cache.generation))
            }
            _ => Err(Error(format!(
                "only transient buffer '{}' can be exported",
                node.name
            ))),
        }
    }

    pub fn add_raster_pass(&mut self, name: impl Into<String>) -> PassBuilder<'_, 'a, Env> {
        PassBuilder::new(self, name, 0)
    }

    pub fn add_compute_pass(&mut self, name: impl Into<String>) -> PassBuilder<'_, 'a, Env> {
        PassBuilder::new(self, name, 1)
    }

    pub fn add_copy_pass(&mut self, name: impl Into<String>) -> PassBuilder<'_, 'a, Env> {
        PassBuilder::new(self, name, 2)
    }

    pub fn add_raster_node<P: RgRasterPass<'a, Env>>(&mut self, mut node: P) -> Result<P::Output> {
        let name = node.name().to_owned();
        let mut pass = self.add_raster_pass(name);
        let (data, output) = node.setup(&mut pass)?;
        pass.execute(move |ctx| node.execute(data, ctx));
        Ok(output)
    }

    pub fn add_compute_node<P: RgComputePass<'a, Env>>(&mut self, mut node: P) -> Result<P::Output> {
        let name = node.name().to_owned();
        let mut pass = self.add_compute_pass(name);
        let (data, output) = node.setup(&mut pass)?;
        pass.execute(move |ctx| node.execute(data, ctx));
        Ok(output)
    }

    pub fn add_copy_node<P: RgCopyPass<'a, Env>>(&mut self, mut node: P) -> Result<P::Output> {
        let name = node.name().to_owned();
        let mut pass = self.add_copy_pass(name);
        let (data, output) = node.setup(&mut pass)?;
        pass.execute(move |ctx| node.execute(data, ctx));
        Ok(output)
    }

    pub(crate) fn record_access(&mut self, record: ResourceAccessRecord) {
        self.cache.accesses.push(record);
    }

    pub fn pass_count(&self) -> usize {
        self.passes.len()
    }

    pub fn texture_count(&self) -> usize {
        self.cache.textures.len()
    }

    pub fn buffer_count(&self) -> usize {
        self.cache.buffers.len()
    }
}

#[cfg(test)]
mod core_model_tests {
    use super::*;

    #[derive(Copy, Clone)]
    struct SceneTextures {
        depth: RgHandle<TextureTag>,
        albedo: RgHandle<TextureTag>,
    }

    impl RgDepthProvider for SceneTextures {
        fn depth_texture(&self) -> RgHandle<TextureTag> {
            self.depth
        }
    }

    #[derive(RgPassParams)]
    struct DepthOnlyBlock {
        #[rg(read_cs, name = "depth_tex")]
        depth: RgHandle<TextureTag>,
    }

    impl RgFromBlackboard for DepthOnlyBlock {
        fn from_blackboard(bb: &Blackboard) -> Result<Self> {
            let scene = bb.require::<SceneTextures>()?;
            Ok(Self { depth: scene.depth })
        }
    }

    #[derive(RgPassParams)]
    struct SampleSsaoParams {
        #[rg(from_blackboard)]
        scene_depth: FromBlackboard<DepthOnlyBlock>,
        #[rg(read_cs, name = "albedo_tex")]
        albedo: RgHandle<TextureTag>,
        #[rg(uav_cs)]
        output: RgHandle<TextureTag>,
    }

    struct StructuredComputeNode {
        input: RgHandle<TextureTag>,
    }

    impl<'a> RgComputePass<'a, ()> for StructuredComputeNode {
        type Data = (RgRead<TextureTag>, RgWrite<TextureTag>);
        type Output = RgHandle<TextureTag>;

        fn name(&self) -> &str {
            "StructuredCompute"
        }

        fn setup(
            &mut self,
            pass: &mut PassBuilder<'_, 'a, ()>,
        ) -> Result<(Self::Data, Self::Output)> {
            let out = pass.create_texture("StructOut", RgTextureDesc::d2(64, 64, gfx::Format::Rgba8));
            let r = pass.read_texture(self.input, ResourceStateFlags::SHADER_READ_CS);
            let w = pass.write_texture(out, ResourceStateFlags::STORAGE_WRITE_CS);
            Ok(((r, w), out))
        }

        fn execute(self, _data: Self::Data, _ctx: &mut PassContext<'_, ()>) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn scoped_blackboard_and_derive_pass_params_isolate_views() {
        let mut cache = RenderGraphCache::default();
        let mut graph = cache.begin_frame::<()>();
        graph.blackboard_mut().insert(42_u32);

        let refl_out = graph.with_scope("ReflectionView", |g| {
            assert_eq!(*g.blackboard().get::<u32>().unwrap(), 42);
            let depth = g.create_texture("ReflDepth", RgTextureDesc::d2(128, 128, gfx::Format::Depth32Float));
            let albedo = g.create_texture("ReflAlbedo", RgTextureDesc::d2(128, 128, gfx::Format::Rgba8));
            g.blackboard_mut().insert(SceneTextures { depth, albedo });

            let mut pass = g.add_raster_pass("ReflBase");
            pass.use_color_target(0, albedo, AttachmentAccess::WriteClear([0.0; 4]));
            pass.use_depth_stencil_from_blackboard::<SceneTextures>(AttachmentAccess::WriteClear(1.0))
                .unwrap();
            pass.execute(|_| Ok(()));
            albedo
        });

        // Reflection scope's SceneTextures must not leak to root or sibling views.
        assert!(graph.blackboard().get::<SceneTextures>().is_none());
        assert_eq!(graph.blackboard().get::<u32>().copied(), Some(42));
        let _ = core_model_tests::SceneTextures {
            depth: RgHandle::new(0, 1),
            albedo: RgHandle::new(0, 1),
        }
        .albedo;

        graph.with_scope("MainView", |g| {
            let depth = g.create_texture("MainDepth", RgTextureDesc::d2(256, 256, gfx::Format::Depth32Float));
            let albedo = g.create_texture("MainAlbedo", RgTextureDesc::d2(256, 256, gfx::Format::Rgba8));
            let ssao = g.create_texture("MainSsao", RgTextureDesc::d2(256, 256, gfx::Format::Rgba8));
            g.blackboard_mut().insert(SceneTextures { depth, albedo });

            let mut pass = g.add_compute_pass("SSAO");
            let bound = pass
                .bind_params(SampleSsaoParams {
                    scene_depth: FromBlackboard::new(),
                    albedo,
                    output: ssao,
                })
                .unwrap();
            assert_eq!(bound.scene_depth.depth.handle(), depth);
            assert_eq!(bound.albedo.handle(), albedo);
            assert_eq!(bound.output.handle(), ssao);
            pass.execute(move |_| Ok(()));

            let out = g
                .add_compute_node(StructuredComputeNode { input: refl_out })
                .unwrap();
            assert_ne!(out, refl_out);
        });

        assert_eq!(graph.pass_count(), 3);
        assert_eq!(graph.cache.scopes.len(), 3);
    }

    #[test]
    fn history_registry_stages_commits_and_rolls_back_atomically() {
        let dev = gfx::DeviceId::allocate();
        let mut cache = RenderGraphCache::default();
        let slot = cache.allocate_history_slot(HistoryReuseMode::ExactMatch);
        assert!(cache.history().get(slot).is_none());

        let desc = RgTextureDesc::d2(64, 64, gfx::Format::Rgba16Float);
        let first = RgPersistentTexture::new(
            gfx::Texture::new(dev, "tex1"),
            gfx::TextureView::new(dev, "view1"),
            desc,
            ResourceStateFlags::SHADER_READ_PS,
        );
        let usage = gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::SAMPLED;
        cache
            .history_mut()
            .stage_update(slot.slot_id(), first, usage);
        // Rollback before commit leaves slot untouched.
        cache.history_mut().discard_staged();
        assert!(cache.history().get(slot).is_none());

        let second = RgPersistentTexture::new(
            gfx::Texture::new(dev, "tex2"),
            gfx::TextureView::new(dev, "view2"),
            desc,
            ResourceStateFlags::SHADER_READ_CS,
        );
        cache
            .history_mut()
            .stage_update(slot.slot_id(), second, usage);
        let retired = cache.history_mut().commit_staged();
        assert!(retired.is_empty());
        assert_eq!(
            cache.history().get(slot).unwrap().last_state,
            ResourceStateFlags::SHADER_READ_CS
        );

        // Replacing retires the previous texture for pool reuse.
        let third = RgPersistentTexture::new(
            gfx::Texture::new(dev, "tex3"),
            gfx::TextureView::new(dev, "view3"),
            desc,
            ResourceStateFlags::SHADER_READ_PS,
        );
        cache
            .history_mut()
            .stage_update(slot.slot_id(), third, usage);
        let retired = cache.history_mut().commit_staged();
        assert_eq!(retired.len(), 1);
        assert_eq!(
            cache.history().get(slot).unwrap().last_state,
            ResourceStateFlags::SHADER_READ_PS
        );
    }
}
