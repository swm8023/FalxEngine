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
        vertex_buffer: gfx::Buffer,
        vertex_bytes: u64,
        index_buffer: gfx::Buffer,
        index_bytes: u64,
        first_index: u32,
        index_count: u32,
        base_vertex: i32,
    },
}

/// Compact sorted draw item referencing deduplicated pipeline / BindGroup tables on its list.
#[derive(Clone)]
pub struct DrawItem {
    pub sort_key: u64,
    pub pipeline_idx: u16,
    /// Index into the pass-level `@group(0)` BindGroup table supplied at submission time.
    /// Always `0` when every pipeline in the list shares one `@group(0)` layout.
    pub pass_group_idx: u16,
    pub material_group_idx: Option<u16>,
    pub object_group_idx: u16,
    pub object_offset: u32,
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
    pub payload: DrawPayload,
}

impl CompiledRendererList {
    pub fn draw_count(&self) -> usize {
        self.payload.len()
    }

    pub fn is_empty(&self) -> bool {
        self.payload.is_empty()
    }
}

/// Trait abstracting how a `CompiledRendererList` is recorded into an active `gpu::RenderPass`.
pub trait DrawSubmitter {
    /// Submits all draws in `list` into `pass` (assuming `@group(0)` Pass/View is already bound)
    /// and returns the number of submitted draw calls.
    fn submit(&self, pass: &mut gpu::RenderPass<'_>, list: &CompiledRendererList) -> Result<usize>;
}

/// Standard indexed draw submitter binding `@group(0)` (optional per-layout pass groups),
/// `@group(1)` (Material or shared empty group), and `@group(2)` (Object + dynamic offset),
/// relying on `gpu::RenderPass` per-slot state deduplication to skip redundant state transitions.
#[derive(Clone, Copy, Debug, Default)]
pub struct IndexedDrawSubmitter;

impl IndexedDrawSubmitter {
    /// Submits all draws in `list` into `pass` using `pass_groups` for `@group(0)`:
    /// - `pass_groups.is_empty()`: preserves caller's already-bound `@group(0)`.
    /// - `pass_groups.len() == 1`: binds `@group(0)` once before the draw loop (fast path).
    /// - `pass_groups.len() > 1`: binds `pass_groups[item.pass_group_idx]` per draw (deduplicated).
    pub fn submit_with_pass_groups(
        &self,
        pass: &mut gpu::RenderPass<'_>,
        list: &CompiledRendererList,
        pass_groups: &[gfx::Bindings],
    ) -> Result<usize> {
        let DrawPayload::Indexed(items) = &list.payload;
        if pass_groups.len() == 1 && !items.is_empty() {
            pass.set_bind_group(0, &pass_groups[0]);
        }
        let multi_pass_group = pass_groups.len() > 1;
        let mut submitted = 0usize;
        for item in items {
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
            if multi_pass_group {
                let pass_group = pass_groups
                    .get(item.pass_group_idx as usize)
                    .ok_or_else(|| {
                        crate::foundation::Error("DrawItem pass group index out of range".into())
                    })?;
                pass.set_bind_group(0, pass_group);
            }
            if let Some(mat_idx) = item.material_group_idx {
                let material_group = list.material_groups.get(mat_idx as usize).ok_or_else(|| {
                    crate::foundation::Error("DrawItem material group index out of range".into())
                })?;
                pass.set_bind_group(1, material_group);
            }
            pass.set_bind_group_with_offsets(2, object_group, &[item.object_offset]);

            match &item.geometry {
                DrawGeometry::IndexedMesh {
                    vertex_buffer,
                    vertex_bytes,
                    index_buffer,
                    index_bytes,
                    first_index,
                    index_count,
                    base_vertex,
                } => {
                    ensure(*index_count > 0, "DrawItem index_count must be positive")?;
                    pass.set_vertex_buffer(0, vertex_buffer, 0..*vertex_bytes);
                    pass.set_index_buffer(index_buffer, 0..*index_bytes, gpu::IndexFormat::U32);
                    pass.draw_indexed(
                        *first_index..(*first_index + *index_count),
                        *base_vertex,
                        0..1,
                    );
                }
            }
            submitted += 1;
        }
        Ok(submitted)
    }
}

impl DrawSubmitter for IndexedDrawSubmitter {
    fn submit(&self, pass: &mut gpu::RenderPass<'_>, list: &CompiledRendererList) -> Result<usize> {
        self.submit_with_pass_groups(pass, list, &[])
    }
}
