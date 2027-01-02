//! Compact draw items, compiled renderer lists, and extensible `DrawSubmitter` seam.
//!
//! `DrawGeometry` and `DrawPayload` intentionally decouple upper-layer `RendererListFilter`,
//! RenderGraph culling, and `RenderFeature` submission from the concrete GPU draw call model,
//! leaving a direct migration path for future GPU-driven BRG / Indirect / Meshlet submission.

use crate::foundation::{Result, ensure};
use crate::rhi::{gfx, gpu};

/// Geometry range submitted by one `DrawItem`.
#[derive(Clone)]
pub enum DrawGeometry {
    IndexedMesh {
        offsets: [u64; 2],
        vertex_buffer: gfx::Buffer,
        vertex_bytes: u64,
        /// Optional Vertex Buffer Slot 2 bound for dual-buffer skinned `velocity_skinned_opaque`.
        prev_vertex_buffer: Option<gfx::Buffer>,
        index_buffer: gfx::Buffer,
        index_bytes: u64,
        first_index: u32,
        index_count: u32,
        base_vertex: i32,
    },
}

/// Per-draw object/material indexing protocol selected by the resolved PSO's ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawBindingMode {
    /// Persistent Storage ABI: Vertex Slot 1 `DrawInstanceBuffer` indexed via
    /// `first_instance..(first_instance + instance_count)` with zero dynamic offsets on `@group(2)`.
    Storage {
        first_instance: u32,
        instance_count: u32,
    },
}

/// Compact sorted draw item referencing deduplicated pipeline / BindGroup tables on its list.
#[derive(Clone)]
pub struct DrawItem {
    pub sort_key: u64,
    /// Index into the list's per-layout `@group(0)` table (0 for homogeneous lists, 0..N for mixed Full/Lite Forward lists).
    pub group0_idx: u32,
    pub pipeline_idx: u32,
    pub material_group_idx: Option<u32>,
    pub object_group_idx: u32,
    pub binding_mode: DrawBindingMode,
    /// Optional 3-bit Stencil reference value stamped by Deferred BasePass (`ShadingModelID` `0..=7`).
    pub stencil_ref: Option<u8>,
    pub geometry: DrawGeometry,
}

/// Extensible payload backing a `CompiledRendererList`.
#[derive(Clone)]
pub enum DrawPayload {
    Indexed(Vec<DrawItem>),
}

impl Default for DrawPayload {
    fn default() -> Self {
        Self::Indexed(Vec::new())
    }
}

impl DrawPayload {
    pub fn len(&self) -> usize {
        match self {
            Self::Indexed(items) => items.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Final post-cull compiled draw list ready for Execute-stage submission.
#[derive(Clone, Default)]
pub struct CompiledRendererList {
    pub pipelines: Vec<gfx::GraphicsPipeline>,
    pub material_groups: Vec<gfx::Bindings>,
    pub object_groups: Vec<gfx::Bindings>,
    /// Shared per-frame Vertex Buffer Slot 1 (`DrawInstanceBuffer`) when any draw uses
    /// `DrawBindingMode::Storage`. Restored when switching back from indirect draws.
    pub draw_instances: Option<(gfx::Buffer, u64)>,
    pub indirect: Vec<crate::render::driven::submit::IndirectList>,
    /// Bitmask of active Deferred ShadingModel IDs (`1u8 << id` for `id in 1..=7`) stamped by this list.
    pub active_shading_models: u8,
    pub payload: DrawPayload,
}

impl CompiledRendererList {
    pub fn draw_count(&self) -> usize {
        self.payload.len()
            + self
                .indirect
                .iter()
                .map(|p| {
                    if p.cluster.as_ref().is_some_and(|c| c.fallback.is_none()) {
                        1
                    } else {
                        p.draws.len() + usize::from(p.cluster.is_some())
                    }
                })
                .sum::<usize>()
    }

    pub fn is_empty(&self) -> bool {
        self.payload.is_empty() && self.indirect.is_empty()
    }
}

/// Trait abstracting how a `CompiledRendererList` is recorded into an active `gpu::RenderPass`.
pub trait DrawSubmitter {
    /// Submits all draws in `list` into `pass` (assuming `@group(0)` Pass/View is already bound)
    /// and returns the number of submitted draw calls.
    fn submit(&self, pass: &mut gpu::RenderPass<'_>, list: &CompiledRendererList) -> Result<usize>;
}

/// Standard indexed draw submitter binding Canonical `@group(0)` once, optional Vertex Slot 1
/// `DrawInstanceBuffer` once, `@group(1)` (Material or shared empty group), and `@group(2)`
/// (Storage SSBO without offsets or legacy dynamic-offset UBO), relying on `gpu::RenderPass`
/// per-slot state deduplication to skip redundant state transitions.
#[derive(Clone, Copy, Debug, Default)]
pub struct IndexedDrawSubmitter;

impl IndexedDrawSubmitter {
    /// Submits all draws in `list` into `pass`, optionally binding Canonical `@group(0)` once
    /// before the draw loop.
    pub fn submit_with_group0(
        &self,
        pass: &mut gpu::RenderPass<'_>,
        list: &CompiledRendererList,
        pass_group: Option<&gfx::Bindings>,
    ) -> Result<usize> {
        let single;
        let table: &[gfx::Bindings] = match pass_group {
            Some(g0) => {
                single = [g0.clone()];
                &single
            }
            None => &[],
        };
        self.submit_with_group0_table(pass, list, table)
    }

    /// Submits all draws in `list` into `pass`, selecting each item's `@group(0)` from `pass_groups`
    /// by `item.group0_idx` (relying on `gpu::RenderPass::set_bind_group` deduplication so
    /// homogeneous lists bind `@group(0)` once and mixed Full/Lite Forward lists switch at most once).
    pub fn submit_with_group0_table(
        &self,
        pass: &mut gpu::RenderPass<'_>,
        list: &CompiledRendererList,
        pass_groups: &[gfx::Bindings],
    ) -> Result<usize> {
        let DrawPayload::Indexed(items) = &list.payload;
        if list.is_empty() {
            return Ok(0);
        }
        if pass_groups.len() == 1 {
            pass.set_bind_group(0, &pass_groups[0]);
        }
        let mut pages = list.indirect.iter().peekable();
        let mut submitted = 0usize;
        let mut direct = items.iter();
        let ordered_count =
            items.len() + list.indirect.iter().map(|p| p.draws.len()).sum::<usize>();
        for batch in 0..ordered_count {
            while pages.next_if(|page| page.batches.end <= batch).is_some() {}
            let page = pages.peek().copied().filter(|p| p.batches.contains(&batch));
            if page.is_some_and(|p| {
                batch != p.batches.start && p.cluster.as_ref().is_some_and(|c| c.fallback.is_none())
            }) {
                continue;
            }
            let item = if let Some(p) = page {
                &p.draws[batch - p.batches.start]
            } else {
                direct
                    .next()
                    .ok_or_else(|| crate::foundation::Error("missing direct draw".into()))?
            };
            if pass_groups.len() > 1 {
                let g0 = pass_groups.get(item.group0_idx as usize).ok_or_else(|| {
                    crate::foundation::Error("DrawItem group0 index out of range".into())
                })?;
                pass.set_bind_group(0, g0);
            }
            let pipeline = list
                .pipelines
                .get(item.pipeline_idx as usize)
                .ok_or_else(|| {
                    crate::foundation::Error("DrawItem pipeline index out of range".into())
                })?;
            let object_group = list
                .object_groups
                .get(item.object_group_idx as usize)
                .ok_or_else(|| {
                    crate::foundation::Error("DrawItem object group index out of range".into())
                })?;

            pass.set_pipeline(pipeline);
            if let Some(stencil_ref) = item.stencil_ref {
                pass.set_stencil_reference(u32::from(stencil_ref));
            }
            if let Some(mat_idx) = item.material_group_idx {
                let material_group =
                    list.material_groups.get(mat_idx as usize).ok_or_else(|| {
                        crate::foundation::Error(
                            "DrawItem material group index out of range".into(),
                        )
                    })?;
                pass.set_bind_group(1, material_group);
            }

            let instances = match item.binding_mode {
                DrawBindingMode::Storage {
                    first_instance,
                    instance_count,
                } => {
                    ensure(
                        instance_count > 0,
                        "DrawItem instance_count must be positive",
                    )?;
                    pass.set_bind_group(2, object_group);
                    first_instance..(first_instance + instance_count)
                }
            };

            if let Some(p) = page.filter(|p| p.batches.start == batch)
                && let Some(draw) = &p.cluster
            {
                pass.set_pipeline(&draw.pipeline);
                pass.set_bind_group(3, &draw.bindings);
                pass.set_index_buffer(&draw.indices, 0..draw.bytes, gpu::IndexFormat::U32);
                pass.draw_indexed_indirect(
                    &p.commands,
                    u64::from(draw.command) * gpu::INDEXED_ARGS_BYTES,
                )?;
                submitted += 1;
                if draw.fallback.is_none() {
                    continue;
                }
                pass.set_pipeline(pipeline);
            }
            match &item.geometry {
                DrawGeometry::IndexedMesh {
                    offsets,
                    vertex_buffer,
                    vertex_bytes,
                    prev_vertex_buffer,
                    index_buffer,
                    index_bytes,
                    first_index,
                    index_count,
                    base_vertex,
                } => {
                    ensure(*index_count > 0, "DrawItem index_count must be positive")?;
                    pass.set_vertex_buffer(
                        0,
                        vertex_buffer,
                        offsets[0]..offsets[0] + *vertex_bytes,
                    );
                    if let Some(prev_vb) = prev_vertex_buffer {
                        pass.set_vertex_buffer(2, prev_vb, 0..*vertex_bytes);
                    }
                    pass.set_index_buffer(
                        index_buffer,
                        offsets[1]..offsets[1] + *index_bytes,
                        gpu::IndexFormat::U32,
                    );
                    if let Some(indirect) = page {
                        // Shift slot 1, never firstInstance, for portable native indirect draws.
                        let bytes = u64::from(instances.start) * 8..u64::from(instances.end) * 8;
                        pass.set_vertex_buffer(1, &indirect.visible, bytes);
                        pass.draw_indexed_indirect(
                            &indirect.commands,
                            ((batch - indirect.batches.start) as u64
                                + u64::from(
                                    indirect
                                        .cluster
                                        .as_ref()
                                        .and_then(|c| c.fallback)
                                        .unwrap_or(indirect.first_command),
                                ))
                                * gpu::INDEXED_ARGS_BYTES,
                        )?;
                    } else {
                        if let Some((buffer, size)) = &list.draw_instances {
                            pass.set_vertex_buffer(1, buffer, 0..*size);
                        }
                        pass.draw_indexed(
                            *first_index..(*first_index + *index_count),
                            *base_vertex,
                            instances,
                        );
                    }
                }
            }
            submitted += 1;
        }
        Ok(submitted)
    }
}

impl DrawSubmitter for IndexedDrawSubmitter {
    fn submit(&self, pass: &mut gpu::RenderPass<'_>, list: &CompiledRendererList) -> Result<usize> {
        self.submit_with_group0(pass, list, None)
    }
}
