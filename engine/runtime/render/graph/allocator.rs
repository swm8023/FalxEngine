use super::handle::SubresourceRange;
use super::pass::{BarrierKind, ResourceRef, RgBarrier};
use super::resource::{
    BufferBacking, BufferNode, ExtractTarget, ResourceStateFlags, RgBufferSlice, RgTextureDesc,
    TextureBacking, TextureNode,
};
use crate::foundation::Result;
use crate::rhi::{gfx, gpu};
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct PoolSlotRecord {
    pub slot_id: u32,
    pub is_buffer: bool,
    pub is_memoryless: bool,
    pub capacity_bytes: u64,
    pub desc_summary: String,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
struct TexturePoolKey {
    desc: RgTextureDesc,
    usage: gpu::TextureUsage,
    is_memoryless: bool,
    // Only committed and subsequently displaced history has this flag.
    // Transients must never take the next frame's history destination.
    history: bool,
}

struct PooledTextureSlot {
    slot_id: u32,
    key: TexturePoolKey,
    texture: gfx::Texture,
    default_view: gfx::TextureView,
    views: HashMap<gpu::ViewDesc, gfx::TextureView>,
    used_intervals: Vec<(u32, u32, u16)>, // (first_pass, last_pass, tex_node_idx)
    idle_frames: u32,
    bytes: u64,
}

struct PooledBufferSlab {
    slot_id: u32,
    usage: gpu::BufferUsage,
    buffer: gfx::Buffer,
    capacity: u64,
    allocations: Vec<(u64, u64, u32, u32, u16)>, // (offset, end, first_pass, last_pass, buf_node_idx)
    idle_frames: u32,
}

/// Pluggable transient physical resource allocation strategy.
/// Ships with `PooledResourceAllocator` for `wgpu 30.0.1` and preserves the extension seam
/// for future native Vulkan/DX12 Placed `AliasedHeapAllocator`.
pub trait RgTransientAllocator {
    fn plan_allocations(
        &mut self,
        device: &dyn gpu::Device,
        alive_passes: &[u16],
        textures: &mut [TextureNode],
        buffers: &mut [BufferNode],
        barriers: Option<&mut Vec<RgBarrier>>,
        disable_aliasing: bool,
    ) -> Result<(u64, u64)>;

    fn acquire_subresource_view(
        &mut self,
        device: &dyn gpu::Device,
        tex_idx: u16,
        node: &TextureNode,
        subresource: SubresourceRange,
    ) -> Result<gfx::TextureView>;

    fn return_retired_texture(
        &mut self,
        desc: RgTextureDesc,
        usage: gpu::TextureUsage,
        texture: gfx::Texture,
        view: gfx::TextureView,
    );

    fn end_frame_gc(&mut self, max_idle_frames: u32);
    fn debug_slot_records(&self) -> &[PoolSlotRecord];
    fn clear_device(&mut self);
}

#[derive(Default)]
pub struct PooledResourceAllocator {
    device_id: Option<gfx::DeviceId>,
    next_slot_id: u32,
    free_slot_ids: Vec<u32>,
    texture_slots: Vec<PooledTextureSlot>,
    buffer_slabs: Vec<PooledBufferSlab>,
    slot_records: Vec<PoolSlotRecord>,
}

impl PooledResourceAllocator {
    const BUFFER_SLAB_ALIGN: u64 = 256;
    const MIN_BUFFER_SLAB_BYTES: u64 = 64 * 1024;

    // Snapshot slot IDs are u16. A ping-pong history leaves the pool on
    // every frame, so allocating a fresh ID on every return would wrap in
    // minutes even when the set of physical allocations is constant.
    fn allocate_slot_id(&mut self) -> u32 {
        self.free_slot_ids.pop().unwrap_or_else(|| {
            let id = self.next_slot_id;
            self.next_slot_id += 1;
            id
        })
    }

    fn ensure_device(&mut self, device: &dyn gpu::Device) {
        if self.device_id != Some(device.id()) {
            self.clear_device();
            self.device_id = Some(device.id());
        }
    }

    fn rebuild_slot_records(&mut self) {
        self.slot_records.clear();
        for slot in &self.texture_slots {
            self.slot_records.push(PoolSlotRecord {
                slot_id: slot.slot_id,
                is_buffer: false,
                is_memoryless: slot.key.is_memoryless,
                capacity_bytes: slot.bytes,
                desc_summary: format!(
                    "{}x{} {:?}{}",
                    slot.key.desc.size[0],
                    slot.key.desc.size[1],
                    slot.key.desc.format,
                    if slot.key.is_memoryless {
                        " [Memoryless]"
                    } else {
                        ""
                    }
                ),
            });
        }
        for slab in &self.buffer_slabs {
            self.slot_records.push(PoolSlotRecord {
                slot_id: slab.slot_id,
                is_buffer: true,
                is_memoryless: false,
                capacity_bytes: slab.capacity,
                desc_summary: format!("BufferSlab {} B", slab.capacity),
            });
        }
    }
}

fn intervals_overlap(a0: u32, a1: u32, b0: u32, b1: u32) -> bool {
    a0 <= b1 && b0 <= a1
}

fn align_up(value: u64, align: u64) -> u64 {
    value.div_ceil(align) * align
}

impl RgTransientAllocator for PooledResourceAllocator {
    fn plan_allocations(
        &mut self,
        device: &dyn gpu::Device,
        alive_passes: &[u16],
        textures: &mut [TextureNode],
        buffers: &mut [BufferNode],
        mut barriers: Option<&mut Vec<RgBarrier>>,
        disable_aliasing: bool,
    ) -> Result<(u64, u64)> {
        self.ensure_device(device);

        for slot in &mut self.texture_slots {
            slot.used_intervals.clear();
        }
        for slab in &mut self.buffer_slabs {
            slab.allocations.clear();
        }

        let mut logical_bytes = 0_u64;
        let mut active_slot_ids: Vec<u32> = Vec::new();

        // --- 1. Allocate Transient & Extracted Textures (sorted by size DESC, lifetime DESC) ---
        let mut tex_order: Vec<usize> = textures
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                (!t.is_culled
                    && matches!(
                        t.backing,
                        TextureBacking::Transient { .. } | TextureBacking::Extracted { .. }
                    ))
                .then_some(i)
            })
            .collect();
        tex_order.sort_by(|&a, &b| {
            let sa = textures[a].desc().estimated_bytes();
            let sb = textures[b].desc().estimated_bytes();
            sb.cmp(&sa).then_with(|| {
                let la = textures[a].last_use_pass.saturating_sub(textures[a].first_use_pass);
                let lb = textures[b].last_use_pass.saturating_sub(textures[b].first_use_pass);
                lb.cmp(&la)
            })
        });

        for idx in tex_order {
            let desc = textures[idx].desc();
            let is_extracted = matches!(textures[idx].backing, TextureBacking::Extracted { .. });
            let usage = textures[idx].allocation_usage();
            let is_memoryless = textures[idx].is_memoryless && !is_extracted;
            let bytes = desc.estimated_bytes();
            logical_bytes += bytes;

            let key = TexturePoolKey {
                desc,
                usage,
                is_memoryless,
                history: matches!(
                    textures[idx].backing,
                    TextureBacking::Extracted {
                        target: ExtractTarget::History(_),
                        ..
                    }
                ),
            };
            if is_extracted {
                // Take ownership of a retired pair, never an interval alias.
                // Keep the original view so bind groups survive the ping-pong.
                let (raw, view) = if key.history
                    && let Some(i) = self.texture_slots.iter().position(|s| s.key == key)
                {
                    let retired = self.texture_slots.remove(i);
                    debug_assert!(retired.used_intervals.is_empty());
                    self.free_slot_ids.push(retired.slot_id);
                    (retired.texture, retired.default_view)
                } else {
                    let raw =
                        device.labeled_texture(&textures[idx].name, desc.to_gpu_desc(usage))?;
                    let view = device.view(&raw)?;
                    (raw, view)
                };
                textures[idx].physical_texture = Some(raw);
                textures[idx].physical_view = Some(view);
                continue;
            }
            let first = textures[idx].first_use_pass;
            let last = textures[idx].last_use_pass;

            let reuse_slot = if disable_aliasing {
                self.texture_slots
                    .iter()
                    .position(|s| s.key == key && s.used_intervals.is_empty())
            } else {
                self.texture_slots.iter().position(|s| {
                    s.key == key
                        && s.used_intervals
                            .iter()
                            .all(|&(a0, a1, _)| !intervals_overlap(a0, a1, first, last))
                })
            };

            let slot_idx = if let Some(si) = reuse_slot {
                let slot = &mut self.texture_slots[si];
                // Emit an Aliasing barrier record if this physical slot was already used earlier in the same frame!
                if let Some(barriers_out) = barriers.as_deref_mut()
                    && let Some(&(_, _, prev_tex_idx)) = slot
                        .used_intervals
                        .iter()
                        .filter(|&&(_, end, _)| end < first)
                        .max_by_key(|&&(_, end, _)| end)
                {
                    let orig_pass_id = alive_passes
                        .get(first as usize)
                        .copied()
                        .unwrap_or(first as u16);
                    barriers_out.push(RgBarrier {
                        pass_id: orig_pass_id,
                        resource: ResourceRef::Texture(idx as u16),
                        kind: BarrierKind::Aliasing,
                        old_state: ResourceStateFlags::UNDEFINED,
                        new_state: ResourceStateFlags::UNDEFINED,
                        subresource: SubresourceRange::ALL,
                        alias_prev_resource: Some(ResourceRef::Texture(prev_tex_idx)),
                    });
                }
                slot.used_intervals.push((first, last, idx as u16));
                slot.idle_frames = 0;
                si
            } else {
                let slot_id = self.allocate_slot_id();
                let gpu_desc = desc.to_gpu_desc(usage);
                let raw = device.labeled_texture(&textures[idx].name, gpu_desc)?;
                let default_view = device.view(&raw)?;
                self.texture_slots.push(PooledTextureSlot {
                    slot_id,
                    key,
                    texture: raw,
                    default_view,
                    views: HashMap::new(),
                    used_intervals: vec![(first, last, idx as u16)],
                    idle_frames: 0,
                    bytes,
                });
                self.texture_slots.len() - 1
            };

            let slot = &self.texture_slots[slot_idx];
            textures[idx].pool_slot_id = Some(slot.slot_id);
            textures[idx].physical_texture = Some(slot.texture.clone());
            textures[idx].physical_view = Some(slot.default_view.clone());
            if !active_slot_ids.contains(&slot.slot_id) {
                active_slot_ids.push(slot.slot_id);
            }
        }

        // --- 2. Allocate Transient & Extracted Buffers (Sub-allocated Backing Slabs) ---
        let mut buf_order: Vec<usize> = buffers
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                (!b.is_culled
                    && matches!(
                        b.backing,
                        BufferBacking::Transient { .. } | BufferBacking::Extracted { .. }
                    ))
                .then_some(i)
            })
            .collect();
        buf_order.sort_by(|&a, &b| buffers[b].size().cmp(&buffers[a].size()));

        for idx in buf_order {
            let size = buffers[idx].size().max(16);
            let aligned_size = align_up(size, Self::BUFFER_SLAB_ALIGN);
            let is_extracted = matches!(buffers[idx].backing, BufferBacking::Extracted { .. });
            let mut usage = buffers[idx].deduced_usage();
            if usage.is_empty() {
                usage = gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST;
            }
            logical_bytes += size;

            if is_extracted {
                let raw = device.labeled_buffer(&buffers[idx].name, aligned_size, usage)?;
                buffers[idx].physical = Some(RgBufferSlice {
                    buffer: raw,
                    offset: 0,
                    size,
                });
                continue;
            }

            let first = buffers[idx].first_use_pass;
            let last = buffers[idx].last_use_pass;

            let mut placed: Option<(usize, u64)> = None;
            for (slab_idx, slab) in self.buffer_slabs.iter().enumerate() {
                if slab.usage != usage || slab.capacity < aligned_size {
                    continue;
                }
                if disable_aliasing && !slab.allocations.is_empty() {
                    continue;
                }
                // Greedy first-fit offset search avoiding overlapping live allocations.
                let mut candidate = 0_u64;
                loop {
                    let end = candidate + aligned_size;
                    if end > slab.capacity {
                        break;
                    }
                    let conflict = slab.allocations.iter().find(|&&(o, e, a0, a1, _)| {
                        intervals_overlap(a0, a1, first, last) && candidate < e && o < end
                    });
                    if let Some(&(_, conflict_end, _, _, _)) = conflict {
                        candidate = align_up(conflict_end, Self::BUFFER_SLAB_ALIGN);
                    } else {
                        placed = Some((slab_idx, candidate));
                        break;
                    }
                }
                if placed.is_some() {
                    break;
                }
            }

            let (slab_idx, offset) = if let Some(hit) = placed {
                hit
            } else {
                let slot_id = self.allocate_slot_id();
                let capacity = aligned_size.max(Self::MIN_BUFFER_SLAB_BYTES);
                let raw = device.labeled_buffer("RG_TransientBufferSlab", capacity, usage)?;
                self.buffer_slabs.push(PooledBufferSlab {
                    slot_id,
                    usage,
                    buffer: raw,
                    capacity,
                    allocations: Vec::new(),
                    idle_frames: 0,
                });
                (self.buffer_slabs.len() - 1, 0)
            };

            let slab = &mut self.buffer_slabs[slab_idx];
            slab.allocations
                .push((offset, offset + aligned_size, first, last, idx as u16));
            slab.idle_frames = 0;
            buffers[idx].pool_slot_id = Some(slab.slot_id);
            buffers[idx].pool_offset = offset;
            buffers[idx].physical = Some(RgBufferSlice {
                buffer: slab.buffer.clone(),
                offset,
                size,
            });
            if !active_slot_ids.contains(&slab.slot_id) {
                active_slot_ids.push(slab.slot_id);
            }
        }

        // Physical memory bytes actually backed this frame (memoryless textures count as 0 physical VRAM).
        let mut physical_bytes = 0_u64;
        for slot in &self.texture_slots {
            if !slot.used_intervals.is_empty() && !slot.key.is_memoryless {
                physical_bytes += slot.bytes;
            }
        }
        for slab in &self.buffer_slabs {
            if !slab.allocations.is_empty() {
                physical_bytes += slab.capacity;
            }
        }
        for tex in textures.iter() {
            if !tex.is_culled && matches!(tex.backing, TextureBacking::Extracted { .. }) {
                physical_bytes += tex.desc().estimated_bytes();
            }
        }
        for buf in buffers.iter() {
            if !buf.is_culled && matches!(buf.backing, BufferBacking::Extracted { .. }) {
                physical_bytes += buf.size();
            }
        }

        self.rebuild_slot_records();
        Ok((logical_bytes, physical_bytes))
    }

    fn acquire_subresource_view(
        &mut self,
        device: &dyn gpu::Device,
        _tex_idx: u16,
        node: &TextureNode,
        subresource: SubresourceRange,
    ) -> Result<gfx::TextureView> {
        let view_desc = subresource.to_view_desc();
        if let Some(slot_id) = node.pool_slot_id
            && let Some(slot) = self.texture_slots.iter_mut().find(|s| s.slot_id == slot_id)
        {
            if let Some(cached) = slot.views.get(&view_desc) {
                return Ok(cached.clone());
            }
            let view = device.view_as(&slot.texture, view_desc)?;
            slot.views.insert(view_desc, view.clone());
            return Ok(view);
        }
        if let Some(raw) = &node.physical_texture {
            return device.view_as(raw, view_desc);
        }
        node.physical_view.clone().ok_or_else(|| {
            crate::foundation::Error(format!(
                "cannot create subresource view for texture '{}' without physical backing",
                node.name
            ))
        })
    }

    fn return_retired_texture(
        &mut self,
        desc: RgTextureDesc,
        usage: gpu::TextureUsage,
        texture: gfx::Texture,
        view: gfx::TextureView,
    ) {
        let slot_id = self.allocate_slot_id();
        let bytes = desc.estimated_bytes();
        self.texture_slots.push(PooledTextureSlot {
            slot_id,
            key: TexturePoolKey {
                desc,
                usage,
                is_memoryless: false,
                history: true,
            },
            texture,
            default_view: view,
            views: HashMap::new(),
            used_intervals: Vec::new(),
            idle_frames: 0,
            bytes,
        });
    }

    fn end_frame_gc(&mut self, max_idle_frames: u32) {
        for slot in &mut self.texture_slots {
            if slot.used_intervals.is_empty() {
                slot.idle_frames += 1;
            }
        }
        self.texture_slots.retain(|slot| {
            let keep = slot.idle_frames <= max_idle_frames;
            if !keep {
                self.free_slot_ids.push(slot.slot_id);
            }
            keep
        });

        for slab in &mut self.buffer_slabs {
            if slab.allocations.is_empty() {
                slab.idle_frames += 1;
            }
        }
        self.buffer_slabs.retain(|slab| {
            let keep = slab.idle_frames <= max_idle_frames;
            if !keep {
                self.free_slot_ids.push(slab.slot_id);
            }
            keep
        });
        self.rebuild_slot_records();
    }

    fn debug_slot_records(&self) -> &[PoolSlotRecord] {
        &self.slot_records
    }

    fn clear_device(&mut self) {
        self.device_id = None;
        self.free_slot_ids.clear();
        self.next_slot_id = 0;
        self.texture_slots.clear();
        self.buffer_slabs.clear();
        self.slot_records.clear();
    }
}
