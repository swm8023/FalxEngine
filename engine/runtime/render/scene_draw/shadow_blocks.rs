//! CPU bounds for skipping fully clipped runs of large indexed shadow draws.
//! Primitive boundaries, base vertex and instance stay unchanged.

use super::{CullFrustum, ObjectClip};
use crate::fileloader::cooked::{MeshAsset, SubMesh};
use crate::foundation::math::{Mat4, Vec3, Vec4};
use std::ops::Range;

const MIN_INDICES: u32 = 16_384 * 3;
const BLOCK_INDICES: u32 = 1_024 * 3;
const MIN_GAP_BLOCKS: usize = (32_768 * 3 / BLOCK_INDICES) as usize;

/// Original index-buffer offsets and lengths for one or two complete triangle runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IndexRanges {
    pub first: (u32, u32),
    pub second: Option<(u32, u32)>,
}

impl IndexRanges {
    pub(crate) fn single(first_index: u32, index_count: u32) -> Self {
        Self {
            first: (first_index, index_count),
            second: None,
        }
    }
}

// Only a longer gap can improve the answer. Probe that far ahead. A visible
// block rules out every earlier start. Otherwise measure its entire empty run.
fn largest_gap(first: usize, last: usize, visible: impl Fn(usize) -> bool) -> Option<Range<usize>> {
    let mut best = None;
    let mut width = MIN_GAP_BLOCKS;
    let mut next = first + 1;
    while next + width < last {
        let probe = next + width;
        if visible(probe) {
            next = probe + 1;
            continue;
        }
        let mut start = probe;
        let mut end = probe + 1;
        while start > next && !visible(start - 1) {
            start -= 1;
        }
        while end < last && !visible(end) {
            end += 1;
        }
        if end - start > width {
            width = end - start;
            best = Some(start..end);
        }
        next = end + 1;
    }
    best
}

struct Bounds {
    min: [f32; 3],
    max: [f32; 3],
}

pub(crate) struct ShadowBlocks {
    submeshes: Vec<Box<[Bounds]>>,
    abs_max: Vec3,
}

impl ShadowBlocks {
    /// Built only on upload. Empty rig metadata is common even on rigid glTF meshes.
    pub(crate) fn build(mesh: &MeshAsset) -> Option<Self> {
        if mesh.binding.as_ref().is_some_and(|b| !b.weights.is_empty())
            || !mesh.submeshes.iter().any(|s| s.index_count >= MIN_INDICES)
        {
            return None;
        }
        let mut submeshes = Vec::with_capacity(mesh.submeshes.len());
        let mut abs_max = Vec3::ZERO;
        // Bound the work even for assets with many overlapping ranges.
        let ordered = mesh.ordered_indices();
        let mut remaining = ordered.len();
        for sub in &mesh.submeshes {
            if sub.index_count < MIN_INDICES {
                submeshes.push(Box::default());
                continue;
            }
            if !sub.index_count.is_multiple_of(3) {
                return None;
            }
            remaining = remaining.checked_sub(sub.index_count as usize)?;
            let end = sub.first_index.checked_add(sub.index_count)?;
            let indices = ordered.get(sub.first_index as usize..end as usize)?;
            let mut blocks = Vec::with_capacity(sub.index_count.div_ceil(BLOCK_INDICES) as usize);
            for chunk in indices.chunks(BLOCK_INDICES as usize) {
                let mut min = Vec3::splat(f32::INFINITY);
                let mut max = Vec3::splat(f32::NEG_INFINITY);
                for &index in chunk {
                    let vertex = index.checked_add_signed(sub.base_vertex)?;
                    let p = Vec3::from_array(mesh.vertices.get(vertex as usize)?.position);
                    if !p.is_finite() {
                        return None;
                    }
                    min = min.min(p);
                    max = max.max(p);
                }
                abs_max = abs_max.max(min.abs()).max(max.abs());
                blocks.push(Bounds {
                    min: min.to_array(),
                    max: max.to_array(),
                });
            }
            submeshes.push(blocks.into_boxed_slice());
        }
        Some(Self { submeshes, abs_max })
    }

    /// Retain at most two runs, or None when every block is outside.
    pub(crate) fn visible_indices(
        &self,
        submesh_index: usize,
        sub: &SubMesh,
        frustum: &CullFrustum,
        model: Mat4,
    ) -> Option<IndexRanges> {
        let blocks = &self.submeshes[submesh_index];
        if blocks.is_empty()
            || !model.is_finite()
            || model.row(3) != Vec4::W
            || !frustum.view_proj.is_finite()
        {
            return Some(IndexRanges::single(sub.first_index, sub.index_count));
        }
        // The shader rounds to world space before projection. Bound both dot
        // products before cancellation, including large opposing translations.
        let magnitude = frustum.view_proj.abs() * (model.abs() * self.abs_max.extend(1.));
        if !magnitude.is_finite() {
            return Some(IndexRanges::single(sub.first_index, sub.index_count));
        }
        let tolerance = (32. * f32::EPSILON * magnitude.max_element()).max(0.0001);
        let clip = ObjectClip::new(frustum.view_proj, model, frustum.clip_plane);
        let visible = |b: &Bounds| clip.visible_with_tolerance(b.min, b.max, tolerance);
        let first = blocks.iter().position(visible)?;
        let last = blocks.iter().rposition(visible)?;
        let start = first as u32 * BLOCK_INDICES;
        let end = (last as u32 + 1)
            .saturating_mul(BLOCK_INDICES)
            .min(sub.index_count);
        if let Some(gap) = largest_gap(first, last, |i| visible(&blocks[i])) {
            let left = gap.start as u32 * BLOCK_INDICES;
            let right = gap.end as u32 * BLOCK_INDICES;
            Some(IndexRanges {
                first: (sub.first_index + start, left - start),
                second: Some((sub.first_index + right, end - right)),
            })
        } else {
            Some(IndexRanges::single(sub.first_index + start, end - start))
        }
    }
}

#[cfg(test)]
#[path = "shadow_blocks_tests.rs"]
mod tests;
