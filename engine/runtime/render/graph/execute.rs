use super::{RenderGraph, RendererListNode};
use super::allocator::RgTransientAllocator;
use super::barrier::synthesize_barriers;
use super::compile::compile_graph;
use super::handle::{
    BufferTag, RgExported, RgHandle, RgRead, RgRendererListToken, RgWrite, SubresourceRange,
    TextureTag,
};
use super::history::RgPersistentTexture;
use super::params::{FrameBindGroupCache, NameBindCollector, RgParamBinder, RgPassParams};
use super::pass::{PassKind, ResourceRef};
use super::resource::{BufferNode, ExtractTarget, RgBufferSlice, TextureBacking, TextureNode};
use crate::fileloader::shader::Binding;
use crate::foundation::{Error, Result, ensure};
use crate::rhi::{gfx, gpu};
use std::collections::HashMap;

pub(crate) enum PassCommandTarget<'cmd> {
    Raster(gpu::RenderPass<'cmd>),
    Compute(gpu::ComputePass<'cmd>),
    Copy(&'cmd mut gpu::CommandEncoder),
}

/// Read-only view of physical RG resources available during the post-cull `prepare_lists` hook
/// (after `plan_allocations` has allocated transient textures, before `Execute` runs).
pub struct RgResolvedResources<'a> {
    textures: &'a [TextureNode],
    final_texture_redirects: &'a [u16],
    generation: u16,
}

impl<'a> RgResolvedResources<'a> {
    pub fn texture_view(&self, handle: RgHandle<TextureTag>) -> Option<&'a gfx::TextureView> {
        if handle.generation != self.generation {
            return None;
        }
        let mut idx = self
            .final_texture_redirects
            .get(usize::from(handle.index))
            .copied()
            .unwrap_or(handle.index);
        while let Some(node) = self.textures.get(usize::from(idx)) {
            if !node.is_culled {
                break;
            }
            let Some(src) = node.ping_pong_source else {
                break;
            };
            idx = src;
        }
        self.textures
            .get(usize::from(idx))
            .and_then(|node| node.physical_view.as_ref())
    }
}

/// Read-only view of resolved physical resources for the active pass.
/// Can be held alongside `&mut gpu::RenderPass` and `&mut Env` without borrow conflicts
/// or cloning `gfx::TextureView`s.
#[derive(Clone, Copy)]
pub struct RgPassResources<'ctx> {
    pub(crate) pass_id: u16,
    pub(crate) generation: u16,
    pub(crate) strict_validation: bool,
    pub(crate) textures: &'ctx [TextureNode],
    pub(crate) buffers: &'ctx [BufferNode],
    pub(crate) renderer_lists: &'ctx [RendererListNode],
    pub(crate) subresource_views: &'ctx HashMap<(u16, SubresourceRange), gfx::TextureView>,
    pub(crate) pass_texture_redirects: &'ctx HashMap<(u16, u16), u16>,
}

impl<'ctx> RgPassResources<'ctx> {
    pub fn pass_id(&self) -> u16 {
        self.pass_id
    }

    fn resolve_tex_index(&self, orig_index: u16) -> u16 {
        self.pass_texture_redirects
            .get(&(self.pass_id, orig_index))
            .copied()
            .unwrap_or(orig_index)
    }

    fn check_token(&self, generation: u16, pass_id: u16, kind: &str) -> Result<()> {
        ensure(
            generation == self.generation,
            &format!("stale {kind} handle from another RenderGraph frame"),
        )?;
        if self.strict_validation {
            ensure(
                pass_id == self.pass_id,
                &format!(
                    "{kind} token declared in pass {pass_id} cannot be used inside pass {}",
                    self.pass_id
                ),
            )?;
        }
        Ok(())
    }

    pub fn texture_srv(&self, token: RgRead<TextureTag>) -> Result<&'ctx gfx::TextureView> {
        self.check_token(token.handle.generation, token.pass_id, "texture read")?;
        let idx = self.resolve_tex_index(token.handle.index);
        let node = self
            .textures
            .get(usize::from(idx))
            .ok_or_else(|| Error("invalid texture handle index".into()))?;
        let effective_sub = if token.subresource.is_whole() && node.desc().format.has_stencil() {
            SubresourceRange::depth_only()
        } else {
            token.subresource
        };
        if !effective_sub.is_whole()
            && let Some(view) = self.subresource_views.get(&(idx, effective_sub))
        {
            return Ok(view);
        }
        node.physical_view.as_ref().ok_or_else(|| {
            Error(format!(
                "texture '{}' has no physical view in pass {}",
                node.name, self.pass_id
            ))
        })
    }

    pub fn texture_uav(&self, token: RgWrite<TextureTag>) -> Result<&'ctx gfx::TextureView> {
        self.check_token(token.handle.generation, token.pass_id, "texture write")?;
        let idx = self.resolve_tex_index(token.handle.index);
        if !token.subresource.is_whole()
            && let Some(view) = self.subresource_views.get(&(idx, token.subresource))
        {
            return Ok(view);
        }
        let node = self
            .textures
            .get(usize::from(idx))
            .ok_or_else(|| Error("invalid texture handle index".into()))?;
        node.physical_view.as_ref().ok_or_else(|| {
            Error(format!(
                "texture '{}' has no physical view in pass {}",
                node.name, self.pass_id
            ))
        })
    }

    pub fn texture_raw_read(&self, token: RgRead<TextureTag>) -> Result<&'ctx gfx::Texture> {
        self.check_token(token.handle.generation, token.pass_id, "texture read")?;
        let idx = self.resolve_tex_index(token.handle.index);
        let node = self
            .textures
            .get(usize::from(idx))
            .ok_or_else(|| Error("invalid texture handle index".into()))?;
        node.physical_texture.as_ref().ok_or_else(|| {
            Error(format!(
                "texture '{}' has no physical texture object in pass {}",
                node.name, self.pass_id
            ))
        })
    }

    pub fn texture_raw_write(&self, token: RgWrite<TextureTag>) -> Result<&'ctx gfx::Texture> {
        self.check_token(token.handle.generation, token.pass_id, "texture write")?;
        let idx = self.resolve_tex_index(token.handle.index);
        let node = self
            .textures
            .get(usize::from(idx))
            .ok_or_else(|| Error("invalid texture handle index".into()))?;
        node.physical_texture.as_ref().ok_or_else(|| {
            Error(format!(
                "texture '{}' has no physical texture object in pass {}",
                node.name, self.pass_id
            ))
        })
    }

    pub fn buffer_read(&self, token: RgRead<BufferTag>) -> Result<&'ctx RgBufferSlice> {
        self.check_token(token.handle.generation, token.pass_id, "buffer read")?;
        let node = self
            .buffers
            .get(usize::from(token.handle.index))
            .ok_or_else(|| Error("invalid buffer handle index".into()))?;
        node.physical.as_ref().ok_or_else(|| {
            Error(format!(
                "buffer '{}' has no physical slice in pass {}",
                node.name, self.pass_id
            ))
        })
    }

    pub fn buffer_write(&self, token: RgWrite<BufferTag>) -> Result<&'ctx RgBufferSlice> {
        self.check_token(token.handle.generation, token.pass_id, "buffer write")?;
        let node = self
            .buffers
            .get(usize::from(token.handle.index))
            .ok_or_else(|| Error("invalid buffer handle index".into()))?;
        node.physical.as_ref().ok_or_else(|| {
            Error(format!(
                "buffer '{}' has no physical slice in pass {}",
                node.name, self.pass_id
            ))
        })
    }

    /// Resolves a pass-bound `RgRendererListToken` to its live list index, or `Ok(None)` when
    /// the list was empty/culled (e.g. on a `KeepPassIfEmpty` pass).
    pub fn renderer_list_id(&self, token: RgRendererListToken) -> Result<Option<u16>> {
        self.check_token(token.handle.generation, token.pass_id, "renderer list")?;
        let node = self
            .renderer_lists
            .get(usize::from(token.handle.index))
            .ok_or_else(|| Error("invalid renderer list handle index".into()))?;
        if node.is_culled || node.item_count == 0 {
            return Ok(None);
        }
        Ok(Some(node.id))
    }
}

/// Controlled execution context passed to every pass callback.
/// Enforces generation + pass_id token validation and split borrows of RHI pass, resources, and `Env`.
pub struct PassContext<'ctx, Env> {
    pub(crate) device: &'ctx dyn gpu::Device,
    pub(crate) resources: RgPassResources<'ctx>,
    pub(crate) bind_cache: &'ctx mut FrameBindGroupCache,
    pub(crate) collector: &'ctx mut NameBindCollector,
    pub(crate) command: PassCommandTarget<'ctx>,
    pub(crate) env: &'ctx mut Env,
}

impl<'ctx, Env> PassContext<'ctx, Env> {
    pub fn device(&self) -> &'ctx dyn gpu::Device {
        self.device
    }

    pub fn pass_id(&self) -> u16 {
        self.resources.pass_id
    }

    pub fn resources(&self) -> RgPassResources<'ctx> {
        self.resources
    }

    pub fn env(&self) -> &Env {
        self.env
    }

    pub fn env_mut(&mut self) -> &mut Env {
        self.env
    }

    pub fn render_pass(&mut self) -> Result<&mut gpu::RenderPass<'ctx>> {
        match &mut self.command {
            PassCommandTarget::Raster(rp) => Ok(rp),
            _ => Err(Error("current pass is not a Raster pass".into())),
        }
    }

    pub fn compute_pass(&mut self) -> Result<&mut gpu::ComputePass<'ctx>> {
        match &mut self.command {
            PassCommandTarget::Compute(cp) => Ok(cp),
            _ => Err(Error("current pass is not a Compute pass".into())),
        }
    }

    pub fn copy_encoder(&mut self) -> Result<&mut gpu::CommandEncoder> {
        match &mut self.command {
            PassCommandTarget::Copy(enc) => Ok(*enc),
            _ => Err(Error("current pass is not a Copy pass".into())),
        }
    }

    pub fn split_raster_and_env(&mut self) -> Result<(&mut gpu::RenderPass<'ctx>, &mut Env)> {
        match &mut self.command {
            PassCommandTarget::Raster(rp) => Ok((rp, self.env)),
            _ => Err(Error("current pass is not a Raster pass".into())),
        }
    }

    pub fn split_raster_resources_and_env(
        &mut self,
    ) -> Result<(&mut gpu::RenderPass<'ctx>, RgPassResources<'ctx>, &mut Env)> {
        let resources = self.resources;
        match &mut self.command {
            PassCommandTarget::Raster(rp) => Ok((rp, resources, self.env)),
            _ => Err(Error("current pass is not a Raster pass".into())),
        }
    }

    pub fn split_compute_and_env(&mut self) -> Result<(&mut gpu::ComputePass<'ctx>, &mut Env)> {
        match &mut self.command {
            PassCommandTarget::Compute(cp) => Ok((cp, self.env)),
            _ => Err(Error("current pass is not a Compute pass".into())),
        }
    }

    pub fn split_compute_resources_and_env(
        &mut self,
    ) -> Result<(&mut gpu::ComputePass<'ctx>, RgPassResources<'ctx>, &mut Env)> {
        let resources = self.resources;
        match &mut self.command {
            PassCommandTarget::Compute(cp) => Ok((cp, resources, self.env)),
            _ => Err(Error("current pass is not a Compute pass".into())),
        }
    }

    pub fn split_copy_and_env(&mut self) -> Result<(&mut gpu::CommandEncoder, &mut Env)> {
        match &mut self.command {
            PassCommandTarget::Copy(enc) => Ok((*enc, self.env)),
            _ => Err(Error("current pass is not a Copy pass".into())),
        }
    }

    pub fn split_copy_resources_and_env(
        &mut self,
    ) -> Result<(&mut gpu::CommandEncoder, RgPassResources<'ctx>, &mut Env)> {
        let resources = self.resources;
        match &mut self.command {
            PassCommandTarget::Copy(enc) => Ok((*enc, resources, self.env)),
            _ => Err(Error("current pass is not a Copy pass".into())),
        }
    }

    pub fn texture_srv(&self, token: RgRead<TextureTag>) -> Result<&'ctx gfx::TextureView> {
        self.resources.texture_srv(token)
    }

    pub fn texture_uav(&self, token: RgWrite<TextureTag>) -> Result<&'ctx gfx::TextureView> {
        self.resources.texture_uav(token)
    }

    pub fn texture_raw_read(&self, token: RgRead<TextureTag>) -> Result<&'ctx gfx::Texture> {
        self.resources.texture_raw_read(token)
    }

    pub fn texture_raw_write(&self, token: RgWrite<TextureTag>) -> Result<&'ctx gfx::Texture> {
        self.resources.texture_raw_write(token)
    }

    pub fn buffer_read(&self, token: RgRead<BufferTag>) -> Result<&'ctx RgBufferSlice> {
        self.resources.buffer_read(token)
    }

    pub fn buffer_write(&self, token: RgWrite<BufferTag>) -> Result<&'ctx RgBufferSlice> {
        self.resources.buffer_write(token)
    }

    pub fn renderer_list_id(&self, token: RgRendererListToken) -> Result<Option<u16>> {
        self.resources.renderer_list_id(token)
    }

    /// Resolves a `#[derive(RgPassParams)]` parameter block into a cross-frame cached `gfx::Bindings`.
    pub fn build_params_bind_group<P: RgPassParams>(
        &mut self,
        bound: &P::Bound,
        layout: &gpu::BindGroupLayout,
        reflection: &[Binding],
    ) -> Result<gfx::Bindings> {
        let mut collector = std::mem::take(self.collector);
        collector.clear();
        let write_result = P::write_bindings(bound, self, &mut collector);
        let result = write_result.and_then(|()| {
            self.bind_cache
                .get_or_build(self.device, layout, reflection, &collector)
        });
        *self.collector = collector;
        result
    }

    /// Resolves a `#[derive(RgPassParams)]` parameter block while borrowing pipeline layout & reflection
    /// directly from `&Env`, avoiding per-frame metadata clones during pass setup.
    pub fn build_params_bind_group_with<P, F>(
        &mut self,
        bound: &P::Bound,
        lookup: F,
    ) -> Result<gfx::Bindings>
    where
        P: RgPassParams,
        F: FnOnce(&Env) -> Result<(&gpu::BindGroupLayout, &[Binding])>,
    {
        let mut collector = std::mem::take(self.collector);
        collector.clear();
        let write_result = P::write_bindings(bound, self, &mut collector);
        let result = write_result.and_then(|()| {
            let (layout, reflection) = lookup(self.env)?;
            self.bind_cache
                .get_or_build(self.device, layout, reflection, &collector)
        });
        *self.collector = collector;
        result
    }

    /// Resolves all declared BindGroups (`0..layouts.len()`) for a multi-group `#[derive(RgPassParams)]`
    /// parameter block while borrowing layouts & per-group reflections directly from `&Env`.
    pub fn build_params_bind_groups_with<P, F>(
        &mut self,
        bound: &P::Bound,
        lookup: F,
    ) -> Result<Vec<(u32, gfx::Bindings)>>
    where
        P: RgPassParams,
        F: FnOnce(&Env) -> Result<(&[gpu::BindGroupLayout], &[Vec<Binding>])>,
    {
        let mut collector = std::mem::take(self.collector);
        collector.clear();
        let write_result = P::write_bindings(bound, self, &mut collector);
        let result = write_result.and_then(|()| {
            let (layouts, group_bindings) = lookup(self.env)?;
            let mut groups = Vec::with_capacity(layouts.len());
            for (group_idx, layout) in layouts.iter().enumerate() {
                let reflection = group_bindings
                    .get(group_idx)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let bg = self.bind_cache.get_or_build_for(
                    self.device,
                    group_idx as u32,
                    layout,
                    reflection,
                    &collector,
                )?;
                groups.push((group_idx as u32, bg));
            }
            Ok(groups)
        });
        *self.collector = collector;
        result
    }

    /// Builds or reuses a cross-frame cached `gfx::Bindings` via dynamic named bindings while
    /// borrowing `RgPassResources` and `&Env` without cloning `TextureView`s or pipeline metadata.
    pub fn build_named_bind_group<F, W>(&mut self, lookup: F, write: W) -> Result<gfx::Bindings>
    where
        F: FnOnce(&Env) -> Result<(&gpu::BindGroupLayout, &[Binding])>,
        W: FnOnce(RgPassResources<'ctx>, &Env, &mut dyn RgParamBinder) -> Result<()>,
    {
        let resources = self.resources;
        self.collector.clear();
        write(resources, self.env, self.collector)?;
        let (layout, reflection) = lookup(self.env)?;
        self.bind_cache
            .get_or_build(self.device, layout, reflection, self.collector)
    }
}

/// Receipt outputs returned after `compile_and_execute`.
#[derive(Default)]
pub struct RgOutputs {
    pub(crate) generation: u16,
    pub(crate) textures: Vec<Option<(gfx::Texture, gfx::TextureView)>>,
    pub(crate) buffers: Vec<Option<RgBufferSlice>>,
    pub(crate) executed_pass_count: usize,
    pub(crate) render_pass_group_count: usize,
    pub(crate) logical_memory_bytes: u64,
    pub(crate) physical_memory_bytes: u64,
}

impl RgOutputs {
    pub fn executed_pass_count(&self) -> usize {
        self.executed_pass_count
    }

    pub fn render_pass_group_count(&self) -> usize {
        self.render_pass_group_count
    }

    pub fn logical_memory_bytes(&self) -> u64 {
        self.logical_memory_bytes
    }

    pub fn physical_memory_bytes(&self) -> u64 {
        self.physical_memory_bytes
    }

    pub fn take_texture(
        &mut self,
        receipt: RgExported<TextureTag>,
    ) -> Result<(gfx::Texture, gfx::TextureView)> {
        ensure(
            receipt.generation == self.generation,
            "stale texture export receipt",
        )?;
        self.textures
            .get_mut(usize::from(receipt.export_index))
            .and_then(Option::take)
            .ok_or_else(|| Error("exported texture receipt already taken or missing".into()))
    }

    pub fn take_buffer(&mut self, receipt: RgExported<BufferTag>) -> Result<RgBufferSlice> {
        ensure(
            receipt.generation == self.generation,
            "stale buffer export receipt",
        )?;
        self.buffers
            .get_mut(usize::from(receipt.export_index))
            .and_then(Option::take)
            .ok_or_else(|| Error("exported buffer receipt already taken or missing".into()))
    }
}

impl<'a, Env> RenderGraph<'a, Env> {
    /// Compiles dependencies, culling, RenderPass/Subpass merging, mobile Load/Store & Memoryless
    /// optimizations, barriers, and physical pool allocations, then records all alive passes.
    pub fn compile_and_execute(
        self,
        device: &dyn gpu::Device,
        encoder: &mut gpu::CommandEncoder,
        env: &mut Env,
    ) -> Result<RgOutputs> {
        self.compile_and_execute_with_lists(device, encoder, env, |_, _, _, _| Ok(()))
    }

    /// Compiles the graph, invokes `prepare_lists` strictly for surviving non-empty renderer lists
    /// after pass culling and physical transient allocation, and then records all alive passes.
    pub fn compile_and_execute_with_lists<F>(
        mut self,
        device: &dyn gpu::Device,
        encoder: &mut gpu::CommandEncoder,
        env: &mut Env,
        prepare_lists: F,
    ) -> Result<RgOutputs>
    where
        F: FnOnce(&dyn gpu::Device, &[u16], &RgResolvedResources<'_>, &mut Env) -> Result<()>,
    {
        let caps = device.capabilities();
        let (compiled, logical_bytes, physical_bytes) = {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "RenderGraph::Compile");
            let compiled = compile_graph(&mut self, &caps)?;
            let emit_barriers = self.cache.synthesize_barriers_always
                || self.cache.capture_mode != super::snapshot::RgCaptureMode::Off;
            if emit_barriers {
                synthesize_barriers(&mut self, &compiled.alive_passes);
            }

            let disable_aliasing = self.cache.immediate_mode;
            let (logical_bytes, physical_bytes) = self.cache.allocator.plan_allocations(
                device,
                &compiled.alive_passes,
                &mut self.cache.textures,
                &mut self.cache.buffers,
                emit_barriers.then_some(&mut self.cache.barriers),
                disable_aliasing,
            )?;
            self.cache.last_logical_memory_bytes = logical_bytes;
            self.cache.last_physical_memory_bytes = physical_bytes;
            (compiled, logical_bytes, physical_bytes)
        };

        if !compiled.alive_renderer_lists.is_empty() {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "RenderGraph::PrepareRendererLists");
            let resolved = RgResolvedResources {
                textures: &self.cache.textures,
                final_texture_redirects: &compiled.final_texture_redirects,
                generation: self.cache.generation,
            };
            prepare_lists(device, &compiled.alive_renderer_lists, &resolved, env)?;
        }

        crate::profile_scope!(crate::profiler::MODULE_CPU, "RenderGraph::Execute");

        // Pre-acquire any partial subresource TextureViews needed by alive passes or attachments
        // (including automatic `DepthOnly` SRV views for shader reads of depth-stencil textures).
        let mut subresource_views: HashMap<(u16, SubresourceRange), gfx::TextureView> =
            HashMap::new();
        for &pid in &compiled.alive_passes {
            let range = self.passes[pid as usize].accesses.clone();
            for acc in &self.cache.accesses[range.start as usize..range.end as usize] {
                if let ResourceRef::Texture(t_idx) = acc.resource {
                    let effective_sub = if acc.subresource.is_whole()
                        && !acc.is_attachment
                        && acc.required_state.is_shader_read()
                        && self.cache.textures[t_idx as usize].desc().format.has_stencil()
                    {
                        SubresourceRange::depth_only()
                    } else {
                        acc.subresource
                    };
                    if !effective_sub.is_whole()
                        && !subresource_views.contains_key(&(t_idx, effective_sub))
                    {
                        let view = self.cache.allocator.acquire_subresource_view(
                            device,
                            t_idx,
                            &self.cache.textures[t_idx as usize],
                            effective_sub,
                        )?;
                        subresource_views.insert((t_idx, effective_sub), view);
                    }
                }
            }
        }

        // Execute alive passes, grouping merged Raster passes under one `encoder.render_pass(...)`.
        let generation = self.cache.generation;
        let strict_validation = self.cache.strict_validation;
        {
            #[cfg(feature = "profiler")]
            let mut marker_sync = ExecMarkerSync::new(encoder);
            let mut cursor = 0_usize;
            while cursor < compiled.alive_passes.len() {
                let pid = compiled.alive_passes[cursor];
                if let Some(gid) = self.passes[pid as usize].rp_group_id {
                    let group = self.cache.rp_groups[gid as usize].clone();
                    let group_end =
                        (cursor + group.pass_count as usize).min(compiled.alive_passes.len());
                    let group_pids = &compiled.alive_passes[cursor..group_end];

                    // Build RHI RenderPassDesc for this merged group.
                    let mut color_views: Vec<(
                        gfx::TextureView,
                        Option<gfx::TextureView>,
                        gpu::LoadOp<[f32; 4]>,
                        gpu::StoreOp,
                    )> = Vec::new();
                    for ct in &self.cache.color_targets
                        [group.color_targets.start as usize..group.color_targets.end as usize]
                    {
                        let view = resolve_attachment_view(
                            &self.cache.textures,
                            &subresource_views,
                            ct.texture,
                            ct.subresource,
                        )?;
                        let resolve = ct
                            .resolve_target
                            .map(|r_idx| {
                                resolve_attachment_view(
                                    &self.cache.textures,
                                    &subresource_views,
                                    r_idx,
                                    SubresourceRange::ALL,
                                )
                            })
                            .transpose()?;
                        color_views.push((view, resolve, ct.resolved_load, ct.resolved_store));
                    }
                    let depth_view = group
                        .depth_target
                        .as_ref()
                        .map(|dt| {
                            Ok::<_, Error>((
                                resolve_attachment_view(
                                    &self.cache.textures,
                                    &subresource_views,
                                    dt.texture,
                                    dt.subresource,
                                )?,
                                dt.resolved_ops,
                                dt.resolved_stencil_ops,
                            ))
                        })
                        .transpose()?;

                    let label = if group_pids.len() == 1 {
                        self.passes[group_pids[0] as usize].name.clone()
                    } else {
                        format!(
                            "{}+{}passes",
                            self.passes[group_pids[0] as usize].name,
                            group_pids.len() - 1
                        )
                    };

                    // Open single RHI RenderPass if attachments exist; otherwise run pass callbacks directly.
                    if !color_views.is_empty() || depth_view.is_some() {
                        #[cfg(feature = "profiler")]
                        let group_lca =
                            lca_scope_path(&self.cache.scopes, &self.passes, group_pids);
                        #[cfg(feature = "profiler")]
                        marker_sync.sync_to(&self.cache.scopes, &group_lca);

                        let color_attachments: Vec<gpu::ColorAttachment<'_>> = color_views
                            .iter()
                            .map(|(view, resolve, load, store)| gpu::ColorAttachment {
                                view,
                                resolve: resolve.as_ref(),
                                load: *load,
                                store: *store,
                            })
                            .collect();
                        let depth_attachment = depth_view.as_ref().map(
                            |(view, ops, stencil_ops)| gpu::DepthAttachment {
                                view,
                                ops: *ops,
                                stencil_ops: *stencil_ops,
                            },
                        );

                        #[cfg(feature = "profiler")]
                        let mut rp = marker_sync.encoder().render_pass(gpu::RenderPassDesc {
                            label: &label,
                            colors: &color_attachments,
                            depth: depth_attachment,
                        });
                        #[cfg(not(feature = "profiler"))]
                        let mut rp = encoder.render_pass(gpu::RenderPassDesc {
                            label: &label,
                            colors: &color_attachments,
                            depth: depth_attachment,
                        });

                        if group_pids.len() == 1 {
                            let member_pid = group_pids[0];
                            if let Some(exec_fn) = self.passes[member_pid as usize].execute_fn.take()
                            {
                                #[cfg(feature = "profiler")]
                                let _cpu_pass = crate::profiler::enter_scope(
                                    crate::profiler::MODULE_CPU,
                                    &self.passes[member_pid as usize].name,
                                    None,
                                );
                                let mut ctx = PassContext {
                                    device,
                                    resources: RgPassResources {
                                        pass_id: member_pid,
                                        generation,
                                        strict_validation,
                                        textures: &self.cache.textures,
                                        buffers: &self.cache.buffers,
                                        renderer_lists: &self.cache.renderer_lists,
                                        subresource_views: &subresource_views,
                                        pass_texture_redirects: &compiled.pass_texture_redirects,
                                    },
                                    bind_cache: &mut self.cache.bind_cache,
                                    collector: &mut self.cache.collector,
                                    command: PassCommandTarget::Raster(rp.reborrow()),
                                    env,
                                };
                                exec_fn(&mut ctx)?;
                            }
                        } else {
                            #[cfg(feature = "profiler")]
                            let mut rp_sync = PassMarkerSync::new(&mut rp);
                            for &member_pid in group_pids {
                                if let Some(exec_fn) =
                                    self.passes[member_pid as usize].execute_fn.take()
                                {
                                    #[cfg(feature = "profiler")]
                                    {
                                        let member_path = scope_ancestors(
                                            &self.cache.scopes,
                                            self.passes[member_pid as usize].scope_id,
                                        );
                                        let rel_path = if member_path.len() >= group_lca.len() {
                                            &member_path[group_lca.len()..]
                                        } else {
                                            &[]
                                        };
                                        rp_sync.sync_to(&self.cache.scopes, rel_path);
                                        let pass_name = &self.passes[member_pid as usize].name;
                                        let _cpu_pass = crate::profiler::enter_scope(
                                            crate::profiler::MODULE_CPU,
                                            pass_name,
                                            None,
                                        );
                                        rp_sync.rp.begin_group(pass_name.as_str());
                                        let mut ctx = PassContext {
                                            device,
                                            resources: RgPassResources {
                                                pass_id: member_pid,
                                                generation,
                                                strict_validation,
                                                textures: &self.cache.textures,
                                                buffers: &self.cache.buffers,
                                                renderer_lists: &self.cache.renderer_lists,
                                                subresource_views: &subresource_views,
                                                pass_texture_redirects: &compiled
                                                    .pass_texture_redirects,
                                            },
                                            bind_cache: &mut self.cache.bind_cache,
                                            collector: &mut self.cache.collector,
                                            command: PassCommandTarget::Raster(
                                                rp_sync.rp.reborrow(),
                                            ),
                                            env,
                                        };
                                        let res = exec_fn(&mut ctx);
                                        rp_sync.rp.end_group();
                                        res?;
                                    }
                                    #[cfg(not(feature = "profiler"))]
                                    {
                                        let mut ctx = PassContext {
                                            device,
                                            resources: RgPassResources {
                                                pass_id: member_pid,
                                                generation,
                                                strict_validation,
                                                textures: &self.cache.textures,
                                                buffers: &self.cache.buffers,
                                                renderer_lists: &self.cache.renderer_lists,
                                                subresource_views: &subresource_views,
                                                pass_texture_redirects: &compiled
                                                    .pass_texture_redirects,
                                            },
                                            bind_cache: &mut self.cache.bind_cache,
                                            collector: &mut self.cache.collector,
                                            command: PassCommandTarget::Raster(rp.reborrow()),
                                            env,
                                        };
                                        exec_fn(&mut ctx)?;
                                    }
                                }
                            }
                        }
                        drop(rp);
                        #[cfg(feature = "profiler")]
                        {
                            let scope_group = format_scope_path(&self.cache.scopes, &group_lca);
                            let members: Vec<String> = group_pids
                                .iter()
                                .map(|&p| self.passes[p as usize].name.clone())
                                .collect();
                            marker_sync
                                .encoder()
                                .set_last_pass_profile(scope_group, members);
                        }
                    } else {
                        for &member_pid in group_pids {
                            if let Some(exec_fn) =
                                self.passes[member_pid as usize].execute_fn.take()
                            {
                                #[cfg(feature = "profiler")]
                                {
                                    let path = scope_ancestors(
                                        &self.cache.scopes,
                                        self.passes[member_pid as usize].scope_id,
                                    );
                                    marker_sync.sync_to(&self.cache.scopes, &path);
                                    let pass_name = &self.passes[member_pid as usize].name;
                                    let _cpu_pass = crate::profiler::enter_scope(
                                        crate::profiler::MODULE_CPU,
                                        pass_name,
                                        None,
                                    );
                                    let enc = marker_sync.encoder();
                                    enc.push_debug_group(pass_name.as_str());
                                    let mut ctx = PassContext {
                                        device,
                                        resources: RgPassResources {
                                            pass_id: member_pid,
                                            generation,
                                            strict_validation,
                                            textures: &self.cache.textures,
                                            buffers: &self.cache.buffers,
                                            renderer_lists: &self.cache.renderer_lists,
                                            subresource_views: &subresource_views,
                                            pass_texture_redirects: &compiled
                                                .pass_texture_redirects,
                                        },
                                        bind_cache: &mut self.cache.bind_cache,
                                        collector: &mut self.cache.collector,
                                        command: PassCommandTarget::Copy(enc),
                                        env,
                                    };
                                    let res = exec_fn(&mut ctx);
                                    enc.pop_debug_group();
                                    res?;
                                }
                                #[cfg(not(feature = "profiler"))]
                                {
                                    let mut ctx = PassContext {
                                        device,
                                        resources: RgPassResources {
                                            pass_id: member_pid,
                                            generation,
                                            strict_validation,
                                            textures: &self.cache.textures,
                                            buffers: &self.cache.buffers,
                                            renderer_lists: &self.cache.renderer_lists,
                                            subresource_views: &subresource_views,
                                            pass_texture_redirects: &compiled
                                                .pass_texture_redirects,
                                        },
                                        bind_cache: &mut self.cache.bind_cache,
                                        collector: &mut self.cache.collector,
                                        command: PassCommandTarget::Copy(encoder),
                                        env,
                                    };
                                    exec_fn(&mut ctx)?;
                                }
                            }
                        }
                    }
                    cursor = group_end;
                } else {
                    match self.passes[pid as usize].kind {
                        PassKind::Compute => {
                            let label = self.passes[pid as usize].name.clone();
                            #[cfg(feature = "profiler")]
                            let path = scope_ancestors(
                                &self.cache.scopes,
                                self.passes[pid as usize].scope_id,
                            );
                            #[cfg(feature = "profiler")]
                            marker_sync.sync_to(&self.cache.scopes, &path);

                            #[cfg(feature = "profiler")]
                            let mut cp = marker_sync.encoder().compute_pass(&label);
                            #[cfg(not(feature = "profiler"))]
                            let mut cp = encoder.compute_pass(&label);

                            if let Some(exec_fn) = self.passes[pid as usize].execute_fn.take() {
                                #[cfg(feature = "profiler")]
                                let _cpu_pass = crate::profiler::enter_scope(
                                    crate::profiler::MODULE_CPU,
                                    &label,
                                    None,
                                );
                                let mut ctx = PassContext {
                                    device,
                                    resources: RgPassResources {
                                        pass_id: pid,
                                        generation,
                                        strict_validation,
                                        textures: &self.cache.textures,
                                        buffers: &self.cache.buffers,
                                        renderer_lists: &self.cache.renderer_lists,
                                        subresource_views: &subresource_views,
                                        pass_texture_redirects: &compiled.pass_texture_redirects,
                                    },
                                    bind_cache: &mut self.cache.bind_cache,
                                    collector: &mut self.cache.collector,
                                    command: PassCommandTarget::Compute(cp.reborrow()),
                                    env,
                                };
                                exec_fn(&mut ctx)?;
                            }
                            drop(cp);
                            #[cfg(feature = "profiler")]
                            {
                                let scope_group = format_scope_path(&self.cache.scopes, &path);
                                marker_sync
                                    .encoder()
                                    .set_last_pass_profile(scope_group, vec![label]);
                            }
                        }
                        PassKind::Copy | PassKind::Raster { .. } => {
                            if let Some(exec_fn) = self.passes[pid as usize].execute_fn.take() {
                                #[cfg(feature = "profiler")]
                                {
                                    let path = scope_ancestors(
                                        &self.cache.scopes,
                                        self.passes[pid as usize].scope_id,
                                    );
                                    marker_sync.sync_to(&self.cache.scopes, &path);
                                    let pass_name = &self.passes[pid as usize].name;
                                    let _cpu_pass = crate::profiler::enter_scope(
                                        crate::profiler::MODULE_CPU,
                                        pass_name,
                                        None,
                                    );
                                    let enc = marker_sync.encoder();
                                    enc.push_debug_group(pass_name.as_str());
                                    let mut ctx = PassContext {
                                        device,
                                        resources: RgPassResources {
                                            pass_id: pid,
                                            generation,
                                            strict_validation,
                                            textures: &self.cache.textures,
                                            buffers: &self.cache.buffers,
                                            renderer_lists: &self.cache.renderer_lists,
                                            subresource_views: &subresource_views,
                                            pass_texture_redirects: &compiled
                                                .pass_texture_redirects,
                                        },
                                        bind_cache: &mut self.cache.bind_cache,
                                        collector: &mut self.cache.collector,
                                        command: PassCommandTarget::Copy(enc),
                                        env,
                                    };
                                    let res = exec_fn(&mut ctx);
                                    enc.pop_debug_group();
                                    res?;
                                }
                                #[cfg(not(feature = "profiler"))]
                                {
                                    let mut ctx = PassContext {
                                        device,
                                        resources: RgPassResources {
                                            pass_id: pid,
                                            generation,
                                            strict_validation,
                                            textures: &self.cache.textures,
                                            buffers: &self.cache.buffers,
                                            renderer_lists: &self.cache.renderer_lists,
                                            subresource_views: &subresource_views,
                                            pass_texture_redirects: &compiled
                                                .pass_texture_redirects,
                                        },
                                        bind_cache: &mut self.cache.bind_cache,
                                        collector: &mut self.cache.collector,
                                        command: PassCommandTarget::Copy(encoder),
                                        env,
                                    };
                                    exec_fn(&mut ctx)?;
                                }
                            }
                        }
                    }
                    cursor += 1;
                }
            }
        }

        // Stage History extractions & update external history states.
        for tex in &self.cache.textures {
            if tex.is_culled {
                continue;
            }
            match &tex.backing {
                TextureBacking::Extracted {
                    desc,
                    final_state,
                    target: ExtractTarget::History(slot_id),
                    ..
                } => {
                    if let (Some(raw), Some(view)) = (&tex.physical_texture, &tex.physical_view) {
                        self.cache.history.stage_update(
                            *slot_id,
                            RgPersistentTexture::new(
                                raw.clone(),
                                view.clone(),
                                *desc,
                                *final_state,
                            ),
                            tex.allocation_usage(),
                        );
                    }
                }
                TextureBacking::External {
                    final_state,
                    history_slot: Some(slot_id),
                    ..
                } => {
                    self.cache.history.update_state_only(*slot_id, *final_state);
                }
                _ => {}
            }
        }

        // Collect one-shot Receipt exports.
        let mut exported_textures = vec![None; self.texture_exports.len()];
        for (export_idx, &actual_tex_idx) in compiled.texture_export_redirects.iter().enumerate() {
            let tex = &self.cache.textures[actual_tex_idx as usize];
            if let (Some(raw), Some(view)) = (&tex.physical_texture, &tex.physical_view) {
                exported_textures[export_idx] = Some((raw.clone(), view.clone()));
            }
        }
        let mut exported_buffers = vec![None; self.buffer_exports.len()];
        for (export_idx, &(buf_idx, _)) in self.buffer_exports.iter().enumerate() {
            let buf = &self.cache.buffers[buf_idx as usize];
            if let Some(slice) = &buf.physical {
                exported_buffers[export_idx] = Some(slice.clone());
            }
        }

        // Optional compact binary debug snapshot capture (zero cost when RgCaptureMode::Off).
        match self.cache.capture_mode {
            super::snapshot::RgCaptureMode::Off => {}
            super::snapshot::RgCaptureMode::CaptureNextFrame => {
                let snap = super::snapshot::RgDebugSnapshot::capture_from_graph(
                    &self,
                    &caps,
                    logical_bytes,
                    physical_bytes,
                );
                self.cache.last_snapshot_bytes = Some(snap.encode_binary());
                self.cache.capture_mode = super::snapshot::RgCaptureMode::Off;
            }
            super::snapshot::RgCaptureMode::Live => {
                let snap = super::snapshot::RgDebugSnapshot::capture_from_graph(
                    &self,
                    &caps,
                    logical_bytes,
                    physical_bytes,
                );
                self.cache.last_snapshot_bytes = Some(snap.encode_binary());
            }
        }

        Ok(RgOutputs {
            generation,
            textures: exported_textures,
            buffers: exported_buffers,
            executed_pass_count: compiled.alive_passes.len(),
            render_pass_group_count: self.cache.rp_groups.len(),
            logical_memory_bytes: logical_bytes,
            physical_memory_bytes: physical_bytes,
        })
    }
}

fn resolve_attachment_view(
    textures: &[TextureNode],
    subresource_views: &HashMap<(u16, SubresourceRange), gfx::TextureView>,
    tex_idx: u16,
    subresource: SubresourceRange,
) -> Result<gfx::TextureView> {
    if !subresource.is_whole()
        && let Some(view) = subresource_views.get(&(tex_idx, subresource))
    {
        return Ok(view.clone());
    }
    let node = &textures[tex_idx as usize];
    node.physical_view.clone().ok_or_else(|| {
        Error(format!(
            "attachment texture '{}' missing physical view",
            node.name
        ))
    })
}

#[cfg(feature = "profiler")]
fn scope_ancestors(scopes: &[super::ScopeNode], scope_id: u16) -> Vec<u16> {
    let mut chain = Vec::new();
    let mut cur = Some(scope_id);
    while let Some(id) = cur {
        if id == 0 {
            break;
        }
        let Some(node) = scopes.get(id as usize) else {
            break;
        };
        if !node.name.trim().is_empty() {
            chain.push(id);
        }
        cur = node.parent;
    }
    chain.reverse();
    chain
}

#[cfg(feature = "profiler")]
fn lca_scope_path<Env>(
    scopes: &[super::ScopeNode],
    passes: &[super::PassNode<'_, Env>],
    pass_ids: &[u16],
) -> Vec<u16> {
    let Some((&first, rest)) = pass_ids.split_first() else {
        return Vec::new();
    };
    let mut prefix = scope_ancestors(scopes, passes[first as usize].scope_id);
    for &pid in rest {
        let other = scope_ancestors(scopes, passes[pid as usize].scope_id);
        let common = prefix
            .iter()
            .zip(other.iter())
            .take_while(|(a, b)| a == b)
            .count();
        prefix.truncate(common);
        if prefix.is_empty() {
            break;
        }
    }
    prefix
}

#[cfg(feature = "profiler")]
fn format_scope_path(scopes: &[super::ScopeNode], path: &[u16]) -> String {
    let mut out = String::new();
    for &id in path {
        let Some(node) = scopes.get(id as usize) else {
            continue;
        };
        let seg = node.name.trim();
        if seg.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('/');
        }
        for ch in seg.chars() {
            out.push(if ch == '/' { '_' } else { ch });
        }
    }
    out
}

#[cfg(feature = "profiler")]
struct ExecMarkerSync<'enc> {
    encoder: &'enc mut gpu::CommandEncoder,
    active_ids: Vec<u16>,
    cpu_guards: Vec<crate::profiler::ScopeGuard>,
}

#[cfg(feature = "profiler")]
impl<'enc> ExecMarkerSync<'enc> {
    fn new(encoder: &'enc mut gpu::CommandEncoder) -> Self {
        Self {
            encoder,
            active_ids: Vec::new(),
            cpu_guards: Vec::new(),
        }
    }

    fn sync_to(&mut self, scopes: &[super::ScopeNode], target: &[u16]) {
        let lcp = self
            .active_ids
            .iter()
            .zip(target.iter())
            .take_while(|(a, b)| a == b)
            .count();
        while self.active_ids.len() > lcp {
            self.active_ids.pop();
            self.cpu_guards.pop();
            self.encoder.pop_debug_group();
        }
        for &id in &target[lcp..] {
            let name = scopes
                .get(id as usize)
                .map(|s| s.name.trim())
                .unwrap_or("");
            if name.is_empty() {
                continue;
            }
            self.encoder.push_debug_group(name);
            let guard = crate::profiler::enter_scope(crate::profiler::MODULE_CPU, name, None);
            self.cpu_guards.push(guard);
            self.active_ids.push(id);
        }
    }

    fn encoder(&mut self) -> &mut gpu::CommandEncoder {
        self.encoder
    }
}

#[cfg(feature = "profiler")]
impl Drop for ExecMarkerSync<'_> {
    fn drop(&mut self) {
        while self.active_ids.pop().is_some() {
            self.cpu_guards.pop();
            self.encoder.pop_debug_group();
        }
    }
}

#[cfg(feature = "profiler")]
struct PassMarkerSync<'rp, 'cmd> {
    rp: &'rp mut gpu::RenderPass<'cmd>,
    active_ids: Vec<u16>,
    cpu_guards: Vec<crate::profiler::ScopeGuard>,
}

#[cfg(feature = "profiler")]
impl<'rp, 'cmd> PassMarkerSync<'rp, 'cmd> {
    fn new(rp: &'rp mut gpu::RenderPass<'cmd>) -> Self {
        Self {
            rp,
            active_ids: Vec::new(),
            cpu_guards: Vec::new(),
        }
    }

    fn sync_to(&mut self, scopes: &[super::ScopeNode], target: &[u16]) {
        let lcp = self
            .active_ids
            .iter()
            .zip(target.iter())
            .take_while(|(a, b)| a == b)
            .count();
        while self.active_ids.len() > lcp {
            self.active_ids.pop();
            self.cpu_guards.pop();
            self.rp.end_group();
        }
        for &id in &target[lcp..] {
            let name = scopes
                .get(id as usize)
                .map(|s| s.name.trim())
                .unwrap_or("");
            if name.is_empty() {
                continue;
            }
            self.rp.begin_group(name);
            let guard = crate::profiler::enter_scope(crate::profiler::MODULE_CPU, name, None);
            self.cpu_guards.push(guard);
            self.active_ids.push(id);
        }
    }
}

#[cfg(feature = "profiler")]
impl Drop for PassMarkerSync<'_, '_> {
    fn drop(&mut self) {
        while self.active_ids.pop().is_some() {
            self.cpu_guards.pop();
            self.rp.end_group();
        }
    }
}
