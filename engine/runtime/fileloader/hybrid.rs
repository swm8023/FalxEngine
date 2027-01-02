//! Cooked, section-local, stackless cluster trees. No runtime partitioning.
use super::cooked::MeshAsset;
use crate::foundation::{
    Result,
    binary::{Reader, Writer},
    ensure,
};

pub const MAX_CLUSTER_TRIANGLES: u32 = 128;
pub const HYBRID_VERSION: u32 = 1;

/// Preorder. A rejected node jumps to escape. The children of an internal
/// node at i are i + 1 and nodes[i + 1].escape. Each section has one root.
#[derive(Clone, Debug, PartialEq)]
pub struct ClusterNode {
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub section: u32,
    pub first_index: u32,
    /// Only leaves own indices.
    pub index_count: u32,
    pub escape: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HybridGeometry {
    pub nodes: Vec<ClusterNode>,
    /// Cluster triangle -> original triangle, empty for identity. One
    /// shared source IB can therefore also support ordered material overrides.
    pub original: Vec<u32>,
}

impl HybridGeometry {
    pub fn bytes(&self) -> u64 {
        (std::mem::size_of_val(self.nodes.as_slice())
            + std::mem::size_of_val(self.original.as_slice())) as u64
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(HYBRID_VERSION);
        w.u32(self.nodes.len() as u32);
        for n in &self.nodes {
            for f in n.min.into_iter().chain(n.max) {
                w.f32(f);
            }
            w.u32(n.section);
            w.u32(n.first_index);
            w.u32(n.index_count);
            w.u32(n.escape);
        }
        w.u32(self.original.len() as u32);
        for &i in &self.original {
            w.u32(i);
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>, indices: usize) -> Result<Self> {
        ensure(
            r.u32()? == HYBRID_VERSION,
            "unsupported cluster version, re-cook geometry",
        )?;
        let count = r.u32()? as usize;
        ensure(
            count > 0 && count <= indices / 3 * 2 && count <= r.remaining() / 40,
            "invalid cluster node count",
        )?;
        let mut nodes = Vec::with_capacity(count);
        for _ in 0..count {
            nodes.push(ClusterNode {
                min: [r.f32()?, r.f32()?, r.f32()?],
                max: [r.f32()?, r.f32()?, r.f32()?],
                section: r.u32()?,
                first_index: r.u32()?,
                index_count: r.u32()?,
                escape: r.u32()?,
            });
        }
        let count = r.u32()? as usize;
        ensure(
            (count == 0 || count == indices / 3) && count <= r.remaining() / 4,
            "invalid triangle permutation length",
        )?;
        let original = (0..count).map(|_| r.u32()).collect::<Result<_>>()?;
        Ok(Self { nodes, original })
    }

    pub(crate) fn validate(&self, mesh: &MeshAsset) -> Result<()> {
        ensure(
            mesh.binding.as_ref().is_none_or(|b| b.weights.is_empty())
                && mesh.morph_targets.is_none(),
            "cluster mesh cannot have vertex deformation",
        )?;
        let mut cursor = 0usize;
        let mut index = 0usize;
        let mut seen = vec![false; self.original.len()];
        ensure(
            self.original.is_empty() || self.original.len() == mesh.indices.len() / 3,
            "invalid cluster permutation",
        )?;
        for (section, sub) in mesh.submeshes.iter().enumerate() {
            ensure(
                sub.base_vertex == 0
                    && sub.first_index as usize == index
                    && sub.index_count.is_multiple_of(3),
                "invalid cluster section",
            )?;
            let end = index + sub.index_count as usize;
            let Some(root) = self.nodes.get(cursor) else {
                return ensure(false, "missing section root");
            };
            let stop = root.escape as usize;
            ensure(
                stop > cursor && stop <= self.nodes.len(),
                "invalid section subtree",
            )?;
            while cursor < stop {
                let n = &self.nodes[cursor];
                let next = n.escape as usize;
                ensure(
                    n.section as usize == section
                        && n.first_index as usize == index
                        && next > cursor
                        && next <= stop,
                    "invalid cluster jump or range",
                )?;
                if n.index_count == 0 {
                    ensure(cursor + 2 < next, "incomplete cluster branch")?;
                    let left = &self.nodes[cursor + 1];
                    let right_index = left.escape as usize;
                    ensure(
                        right_index > cursor + 1 && right_index < next,
                        "invalid cluster siblings",
                    )?;
                    let right = &self.nodes[right_index];
                    ensure(
                        right.escape == n.escape
                            && [left, right].iter().all(|c| {
                                (0..3).all(|k| n.min[k] <= c.min[k] && c.max[k] <= n.max[k])
                            }),
                        "non-conservative cluster parent",
                    )?;
                } else {
                    ensure(
                        next == cursor + 1
                            && n.index_count.is_multiple_of(3)
                            && n.index_count <= MAX_CLUSTER_TRIANGLES * 3,
                        "invalid cluster leaf",
                    )?;
                    let leaf_end = index + n.index_count as usize;
                    ensure(leaf_end <= end, "cluster outside section")?;
                    for &v in &mesh.indices[index..leaf_end] {
                        ensure(
                            mesh.vertices.get(v as usize).is_some_and(|v| {
                                (0..3)
                                    .all(|k| n.min[k] <= v.position[k] && v.position[k] <= n.max[k])
                            }),
                            "invalid cluster vertex or bounds",
                        )?;
                    }
                    index = leaf_end;
                }
                cursor += 1;
            }
            ensure(index == end, "incomplete cluster coverage")?;
            if !seen.is_empty() {
                let range = sub.first_index as usize / 3..end / 3;
                for &t in &self.original[range.clone()] {
                    let t = t as usize;
                    ensure(range.contains(&t) && !seen[t], "invalid original triangle")?;
                    seen[t] = true;
                }
            }
        }
        ensure(
            index == mesh.indices.len() && cursor == self.nodes.len(),
            "orphan cluster data",
        )
    }
}

impl MeshAsset {
    /// One resident GPU index buffer, also used by ordered and legacy passes.
    /// Cluster consumers map triangle offsets through the compact permutation.
    pub fn ordered_indices(&self) -> std::borrow::Cow<'_, [u32]> {
        let Some(data) = self.hybrid.as_ref().filter(|h| !h.original.is_empty()) else {
            return std::borrow::Cow::Borrowed(&self.indices);
        };
        let mut result = vec![0; self.indices.len()];
        for (triangle, &old) in self.indices.chunks_exact(3).zip(&data.original) {
            let first = old as usize * 3;
            result[first..first + 3].copy_from_slice(triangle);
        }
        std::borrow::Cow::Owned(result)
    }
}
