//! A native, read-only vertex/index/cluster page. Suballocations are reused
//! only after the mesh (including the retirement queue's reference) is gone.
use crate::{
    fileloader::hybrid::HybridGeometry,
    foundation::Result,
    rhi::{gfx, gpu},
};
use std::ops::Range;
use std::sync::{Arc, Mutex, Weak};

pub(crate) struct Page {
    pub buffer: gfx::Buffer,
    free: Mutex<Vec<Range<u32>>>,
    pub bytes: u32,
}

pub struct Slice {
    pub(crate) page: Arc<Page>,
    region: Range<u32>,
    pub vertex: u32,
    pub index: u32,
    pub nodes: u32,
    pub order: u32,
    pub sections: Vec<Range<u32>>,
}
impl Slice {
    pub fn bytes(&self) -> u64 {
        u64::from(self.region.end - self.region.start)
    }
}
impl Drop for Slice {
    fn drop(&mut self) {
        if let Ok(mut free) = self.page.free.lock() {
            let pos = free.partition_point(|r| r.start < self.region.start);
            free.insert(pos, self.region.clone());
            if pos + 1 < free.len() && free[pos].end == free[pos + 1].start {
                let end = free.remove(pos + 1).end;
                free[pos].end = end;
            }
            if pos > 0 && free[pos - 1].end == free[pos].start {
                let end = free.remove(pos).end;
                free[pos - 1].end = end;
            }
        }
    }
}
#[derive(Default)]
pub(crate) struct Arena(Vec<Weak<Page>>);

impl Arena {
    pub fn reserved_bytes(&self) -> u64 {
        self.0
            .iter()
            .filter_map(Weak::upgrade)
            .map(|p| u64::from(p.bytes))
            .sum()
    }

    pub fn upload(
        &mut self,
        device: &dyn gpu::Device,
        v: &[u8],
        i: &[u8],
        tree: &HybridGeometry,
    ) -> Result<Option<Arc<Slice>>> {
        use gpu::BufferUsage as U;
        let Some(l) = device
            .indirect_limits()
            .filter(|l| l.vertex_storage && l.storage_buffers_per_stage >= 8)
        else {
            return Ok(None);
        };
        let limit = l
            .storage_binding_bytes
            .min(device.capabilities().max_buffer_size)
            .min(u32::MAX as u64) as usize;
        let bytes = v.len() + i.len() + tree.nodes.len() * 40 + tree.original.len() * 4;
        if bytes > limit || tree.nodes.is_empty() {
            return Ok(None);
        }
        let size = bytes as u32;
        self.0.retain(|p| p.strong_count() > 0);
        let alloc = self.0.iter().filter_map(Weak::upgrade).find_map(|page| {
            let mut free = page.free.lock().ok()?;
            let pos = free.iter().position(|r| r.end - r.start >= size)?;
            let start = free[pos].start;
            free[pos].start += size;
            if free[pos].is_empty() {
                free.remove(pos);
            }
            drop(free);
            Some((page, start))
        });
        let (page, base) = if let Some(pair) = alloc {
            pair
        } else {
            // A bound geometry buffer is also a culling dispatch boundary.
            // Grow only after smaller pages fill. Keep the initial 8 MiB and
            // mobile granularity; a large desktop scene amortizes page setup.
            let page_mib = if cfg!(windows) {
                8u32 << self.0.len().min(2)
            } else {
                8
            };
            let cap = (page_mib * 1024 * 1024).min(limit as u32).max(size);
            let buffer = device.labeled_buffer(
                "Hybrid.Geometry",
                cap as u64,
                U::STORAGE | U::VERTEX | U::INDEX | U::COPY_DST,
            )?;
            let page = Arc::new(Page {
                buffer,
                free: Mutex::new(if cap > size {
                    vec![size..cap]
                } else {
                    Vec::new()
                }),
                bytes: cap,
            });
            self.0.push(Arc::downgrade(&page));
            (page, 0)
        };
        let index = base + v.len() as u32;
        let nodes = (index + i.len() as u32) / 4;
        let mut extra = Vec::with_capacity(bytes - v.len() - i.len());
        let mut sections = Vec::new();
        for (id, node) in tree.nodes.iter().enumerate() {
            let section = node.section as usize;
            if section >= sections.len() {
                sections.resize(section + 1, 0..0);
            }
            if sections[section].is_empty() {
                sections[section] = id as u32..node.escape;
            }
            for x in node.min.into_iter().chain(node.max) {
                extra.extend(x.to_le_bytes());
            }
            for x in [
                node.first_index,
                node.index_count,
                node.escape,
                node.section,
            ] {
                extra.extend(x.to_le_bytes());
            }
        }
        let order = if tree.original.is_empty() {
            u32::MAX
        } else {
            nodes + extra.len() as u32 / 4
        };
        if !tree.original.is_empty() {
            // One word per triangle, same cost as the cooked permutation.
            // Partial scatter can now retain the source order of depth ties.
            let mut leaf = vec![0u32; tree.original.len()];
            for (id, node) in tree
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| n.index_count != 0)
            {
                let first = node.first_index as usize / 3;
                let end = first + node.index_count as usize / 3;
                for &old in &tree.original[first..end] {
                    leaf[old as usize] = id as u32 - sections[node.section as usize].start;
                }
            }
            extra.extend(leaf.into_iter().flat_map(u32::to_le_bytes));
        }
        let slice = Arc::new(Slice {
            page,
            region: base..base + size,
            vertex: base,
            index,
            nodes,
            order,
            sections,
        });
        let dst = &slice.page.buffer;
        device.upload_buffer(dst, base as u64, v)?;
        device.upload_buffer(dst, index as u64, i)?;
        device.upload_buffer(dst, nodes as u64 * 4, &extra)?;
        Ok(Some(slice))
    }
}
