//! Persistent per-view `PersistentObjectStorage` (`@group(2) @binding(0)` SSBO),
//! per-frame `DrawInstanceBuffer` (Vertex Buffer Slot 1), and Storage Group 2 cache.

use super::slab::{OBJECT_UNIFORM_BYTES, ObjectUniformData};
use crate::foundation::{Error, Result, ensure};
use crate::rhi::{gfx, gpu};
use std::collections::HashMap;

/// Stable key identifying one object (or planar-receiver submesh) inside a view's
/// `PersistentObjectStorage`.
pub type ObjectStorageKey = (u64, Option<u16>);

const INITIAL_OBJECT_STORAGE_SLOTS: usize = 64;
const INITIAL_DRAW_INSTANCE_CAPACITY: usize = 256;
const MAX_STORAGE_GROUP_CACHE_ENTRIES: usize = 512;

/// Default frame budget before unseen objects are retired back to the free-slot list.
pub const DEFAULT_OBJECT_RETIRE_IDLE_FRAMES: u64 = 120;

/// Exact byte size of one `DrawInstance` record in Vertex Buffer Slot 1.
pub const DRAW_INSTANCE_BYTES: usize = 8;

/// Per-draw instance indices uploaded once per frame into Vertex Buffer Slot 1
/// (`VertexStepMode::Instance`, `@location(7) draw_ids: vec2<u32>`).
///
/// Works identically across WebGPU, DX12 offline SM6 DXIL (`PASSTHROUGH_SHADERS`),
/// PC Vulkan SPIR-V, and Android Vulkan SPIR-V without relying on `SV_InstanceID`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrawInstance {
    pub object_index: u32,
    pub material_index: u32,
}

const _: () = assert!(std::mem::size_of::<DrawInstance>() == DRAW_INSTANCE_BYTES);

pub const DRAW_INSTANCE_VERTEX_ATTRS: [gpu::VertexAttribute; 1] = [gpu::VertexAttribute {
    location: 7,
    offset: 0,
    format: gpu::VertexFormat::Uint32x2,
}];

pub const DRAW_INSTANCE_VERTEX_LAYOUT: gpu::VertexBufferLayout<'static> =
    gpu::VertexBufferLayout {
        stride: DRAW_INSTANCE_BYTES as u64,
        step_mode: gpu::VertexStepMode::Instance,
        attributes: &DRAW_INSTANCE_VERTEX_ATTRS,
    };

/// Vertex Buffer Slot 2 attribute for dual-buffer skinned Velocity (`velocity_skinned_opaque`).
/// Reads the previous frame's skinned position from offset 0 of the ping-pong `MeshVertex` buffer.
pub const PREV_POSITION_VERTEX_ATTRS: [gpu::VertexAttribute; 1] = [gpu::VertexAttribute {
    location: 8,
    offset: 0,
    format: gpu::VertexFormat::Float32x3,
}];

pub const PREV_POSITION_VERTEX_LAYOUT: gpu::VertexBufferLayout<'static> =
    gpu::VertexBufferLayout {
        stride: crate::fileloader::cooked::MeshVertex::STRIDE as u64,
        step_mode: gpu::VertexStepMode::Vertex,
        attributes: &PREV_POSITION_VERTEX_ATTRS,
    };

/// Cross-frame persistent GPU storage buffer holding 272-byte `scene_common::Object` slots.
///
/// Static objects remain resident in GPU memory with 0 serialization uploads per frame.
/// Only slots whose serialized 272-byte snapshot actually changed are uploaded, with
/// adjacent dirty slots merged into contiguous `device.upload_buffer` ranges.
#[derive(Default)]
pub struct PersistentObjectStorage {
    key_to_slot: HashMap<ObjectStorageKey, u32>,
    slot_keys: Vec<Option<ObjectStorageKey>>,
    slot_last_seen_frame: Vec<u64>,
    slot_initialized: Vec<bool>,
    slot_dirty: Vec<bool>,
    free_slots: Vec<u32>,
    cpu_bytes: Vec<u8>,
    dirty_slots: Vec<u32>,
    gpu_buffer: Option<gfx::Buffer>,
    gpu_capacity_slots: usize,
    frame_index: u64,
    last_flush_upload_calls: usize,
    last_flush_uploaded_bytes: usize,
    last_flush_dirty_slots: usize,
}

impl PersistentObjectStorage {
    pub fn new() -> Self {
        Self::default()
    }

    /// Advances the internal frame counter and clears per-flush diagnostics.
    pub fn begin_frame(&mut self) {
        self.frame_index = self.frame_index.saturating_add(1);
        self.last_flush_upload_calls = 0;
        self.last_flush_uploaded_bytes = 0;
        self.last_flush_dirty_slots = 0;
    }

    /// Inserts or updates `key` with `data`, returning its stable GPU storage slot index.
    /// Marks the slot dirty strictly when its serialized 272B snapshot differs from the
    /// last resident bytes (or on first allocation).
    pub fn upsert(&mut self, key: ObjectStorageKey, data: &ObjectUniformData) -> u32 {
        let slot = if let Some(&existing) = self.key_to_slot.get(&key) {
            existing
        } else if let Some(reused) = self.free_slots.pop() {
            let idx = reused as usize;
            self.slot_keys[idx] = Some(key);
            self.slot_initialized[idx] = false;
            self.key_to_slot.insert(key, reused);
            reused
        } else {
            let next = self.slot_keys.len() as u32;
            self.slot_keys.push(Some(key));
            self.slot_last_seen_frame.push(self.frame_index);
            self.slot_initialized.push(false);
            self.slot_dirty.push(false);
            self.cpu_bytes.resize(self.cpu_bytes.len() + OBJECT_UNIFORM_BYTES, 0);
            self.key_to_slot.insert(key, next);
            next
        };

        let idx = slot as usize;
        self.slot_last_seen_frame[idx] = self.frame_index;

        let mut scratch = [0u8; OBJECT_UNIFORM_BYTES];
        data.write_bytes(&mut scratch);
        let byte_start = idx * OBJECT_UNIFORM_BYTES;
        let byte_end = byte_start + OBJECT_UNIFORM_BYTES;
        if !self.slot_initialized[idx] || self.cpu_bytes[byte_start..byte_end] != scratch {
            self.cpu_bytes[byte_start..byte_end].copy_from_slice(&scratch);
            self.slot_initialized[idx] = true;
            if !self.slot_dirty[idx] {
                self.slot_dirty[idx] = true;
                self.dirty_slots.push(slot);
            }
        }
        slot
    }

    #[inline]
    pub fn slot_of(&self, key: ObjectStorageKey) -> Option<u32> {
        self.key_to_slot.get(&key).copied()
    }

    /// Reclaims slots that have not been touched for more than `max_idle_frames` frames.
    pub fn retire_stale(&mut self, max_idle_frames: u64) -> usize {
        let mut retired = 0usize;
        for idx in 0..self.slot_keys.len() {
            let Some(key) = self.slot_keys[idx] else {
                continue;
            };
            if self
                .frame_index
                .saturating_sub(self.slot_last_seen_frame[idx])
                > max_idle_frames
            {
                self.key_to_slot.remove(&key);
                self.slot_keys[idx] = None;
                self.slot_initialized[idx] = false;
                self.slot_dirty[idx] = false;
                self.free_slots.push(idx as u32);
                retired += 1;
            }
        }
        retired
    }

    /// Ensures GPU buffer capacity (2x growth bounded by `capabilities.max_buffer_size`) and
    /// uploads strictly contiguous dirty slot ranges (or the full initialized table on first
    /// allocation / growth). Static unchanged frames perform 0 `upload_buffer` calls.
    pub fn flush(&mut self, device: &dyn gpu::Device) -> Result<Option<gfx::Buffer>> {
        self.last_flush_upload_calls = 0;
        self.last_flush_uploaded_bytes = 0;
        self.last_flush_dirty_slots = 0;

        let slot_count = self.slot_keys.len();
        if slot_count == 0 {
            self.dirty_slots.clear();
            return Ok(self.gpu_buffer.clone());
        }

        let stride = OBJECT_UNIFORM_BYTES as u64;
        let max_bytes = device.capabilities().max_buffer_size;
        let needed_bytes = (slot_count as u64)
            .checked_mul(stride)
            .ok_or_else(|| Error("PersistentObjectStorage byte overflow".into()))?;
        ensure(
            needed_bytes <= max_bytes,
            "PersistentObjectStorage exceeds device max_buffer_size",
        )?;

        let need_alloc = self.gpu_buffer.is_none() || self.gpu_capacity_slots < slot_count;
        if need_alloc {
            let max_slots = (max_bytes / stride) as usize;
            let mut next_cap = self.gpu_capacity_slots.max(INITIAL_OBJECT_STORAGE_SLOTS);
            while next_cap < slot_count {
                next_cap = next_cap.saturating_mul(2);
            }
            next_cap = next_cap.min(max_slots).max(slot_count);
            let alloc_bytes = (next_cap as u64) * stride;
            let buffer = device.labeled_buffer(
                "FalxSceneObjectStorage",
                alloc_bytes,
                gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
            )?;
            let total_bytes = slot_count * OBJECT_UNIFORM_BYTES;
            device.upload_buffer(&buffer, 0, &self.cpu_bytes[..total_bytes])?;
            self.gpu_buffer = Some(buffer);
            self.gpu_capacity_slots = next_cap;
            for d in &mut self.slot_dirty {
                *d = false;
            }
            self.dirty_slots.clear();
            self.last_flush_upload_calls = 1;
            self.last_flush_uploaded_bytes = total_bytes;
            self.last_flush_dirty_slots = slot_count;
            return Ok(self.gpu_buffer.clone());
        }

        if self.dirty_slots.is_empty() {
            return Ok(self.gpu_buffer.clone());
        }

        let buf = self.gpu_buffer.as_ref().expect("storage buffer allocated");
        self.dirty_slots.sort_unstable();

        let mut run_start: Option<usize> = None;
        let mut run_end: usize = 0;

        let mut upload_run = |start: usize, end: usize| -> Result<()> {
            let count = end - start + 1;
            let byte_start = start * OBJECT_UNIFORM_BYTES;
            let byte_end = (end + 1) * OBJECT_UNIFORM_BYTES;
            device.upload_buffer(buf, byte_start as u64, &self.cpu_bytes[byte_start..byte_end])?;
            self.last_flush_upload_calls += 1;
            self.last_flush_uploaded_bytes += byte_end - byte_start;
            self.last_flush_dirty_slots += count;
            Ok(())
        };

        for &slot_u32 in &self.dirty_slots {
            let idx = slot_u32 as usize;
            if !self.slot_dirty.get(idx).copied().unwrap_or(false) {
                continue;
            }
            self.slot_dirty[idx] = false;
            match run_start {
                None => {
                    run_start = Some(idx);
                    run_end = idx;
                }
                Some(_) if idx == run_end + 1 => {
                    run_end = idx;
                }
                Some(start) => {
                    upload_run(start, run_end)?;
                    run_start = Some(idx);
                    run_end = idx;
                }
            }
        }
        if let Some(start) = run_start {
            upload_run(start, run_end)?;
        }
        self.dirty_slots.clear();
        Ok(self.gpu_buffer.clone())
    }

    /// Drops the GPU buffer (e.g. on device reset) while marking occupied CPU slots dirty
    /// so the next `flush` cleanly re-creates and uploads them.
    pub fn reset_device_resources(&mut self) {
        self.gpu_buffer = None;
        self.gpu_capacity_slots = 0;
        self.dirty_slots.clear();
        for (idx, key) in self.slot_keys.iter().enumerate() {
            if key.is_some() && self.slot_initialized[idx] {
                self.slot_dirty[idx] = true;
                self.dirty_slots.push(idx as u32);
            } else {
                self.slot_dirty[idx] = false;
            }
        }
    }

    #[inline]
    pub fn buffer(&self) -> Option<&gfx::Buffer> {
        self.gpu_buffer.as_ref()
    }

    #[inline]
    pub fn capacity_slots(&self) -> usize {
        self.gpu_capacity_slots
    }

    #[inline]
    pub fn active_slot_count(&self) -> usize {
        self.key_to_slot.len()
    }

    #[inline]
    pub fn allocated_slot_count(&self) -> usize {
        self.slot_keys.len()
    }

    #[inline]
    pub fn last_flush_upload_calls(&self) -> usize {
        self.last_flush_upload_calls
    }

    #[inline]
    pub fn last_flush_uploaded_bytes(&self) -> usize {
        self.last_flush_uploaded_bytes
    }

    #[inline]
    pub fn last_flush_dirty_slots(&self) -> usize {
        self.last_flush_dirty_slots
    }
}

/// Per-frame-slot Vertex Buffer Slot 1 storage packing 8-byte `DrawInstance` records
/// for every sorted Storage-ABI draw across all alive `RendererList`s in one upload.
#[derive(Default)]
pub struct DrawInstanceBuffer {
    cpu_bytes: Vec<u8>,
    used_instances: usize,
    capacity_instances: usize,
    gpu_buffer: Option<gfx::Buffer>,
}

impl DrawInstanceBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin_frame(&mut self) {
        self.cpu_bytes.clear();
        self.used_instances = 0;
    }

    /// Appends one `DrawInstance` and returns its `instance_slot` (`first_instance`).
    pub fn push(&mut self, inst: DrawInstance) -> Result<u32> {
        let slot = u32::try_from(self.used_instances)
            .map_err(|_| Error("DrawInstanceBuffer slot index exceeds u32::MAX".into()))?;
        self.cpu_bytes.extend_from_slice(&inst.object_index.to_le_bytes());
        self.cpu_bytes.extend_from_slice(&inst.material_index.to_le_bytes());
        self.used_instances += 1;
        Ok(slot)
    }

    /// Ensures GPU buffer capacity (2x growth bounded by `capabilities.max_buffer_size`) and
    /// uploads all packed instances in a single `device.upload_buffer` call.
    pub fn flush(&mut self, device: &dyn gpu::Device) -> Result<Option<(gfx::Buffer, u64)>> {
        if self.used_instances == 0 {
            return Ok(None);
        }
        let needed_bytes = self.cpu_bytes.len() as u64;
        let max_bytes = device.capabilities().max_buffer_size;
        ensure(
            needed_bytes <= max_bytes,
            "DrawInstanceBuffer exceeds device max_buffer_size",
        )?;

        if self.gpu_buffer.is_none() || self.capacity_instances < self.used_instances {
            let max_inst = (max_bytes / DRAW_INSTANCE_BYTES as u64) as usize;
            let mut next_cap = self.capacity_instances.max(INITIAL_DRAW_INSTANCE_CAPACITY);
            while next_cap < self.used_instances {
                next_cap = next_cap.saturating_mul(2);
            }
            next_cap = next_cap.min(max_inst).max(self.used_instances);
            let alloc_bytes = (next_cap as u64) * (DRAW_INSTANCE_BYTES as u64);
            let buffer = device.labeled_buffer(
                "FalxDrawInstanceBuffer",
                alloc_bytes,
                gpu::BufferUsage::VERTEX | gpu::BufferUsage::COPY_DST,
            )?;
            self.gpu_buffer = Some(buffer);
            self.capacity_instances = next_cap;
        }

        let buf = self.gpu_buffer.as_ref().expect("draw instance buffer allocated");
        device.upload_buffer(buf, 0, &self.cpu_bytes)?;
        Ok(Some((buf.clone(), needed_bytes)))
    }

    #[inline]
    pub fn used_instances(&self) -> usize {
        self.used_instances
    }

    #[inline]
    pub fn capacity_instances(&self) -> usize {
        self.capacity_instances
    }

    #[inline]
    pub fn buffer(&self) -> Option<&gfx::Buffer> {
        self.gpu_buffer.as_ref()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ObjectStorageGroupKey {
    layout_key: usize,
    storage_key: usize,
    lightmap_key: usize,
    planar_key: usize,
}

struct CachedObjectStorageGroup {
    bindings: gfx::Bindings,
    sort_id: u32,
    used: bool,
    _layout: gpu::BindGroupLayout,
    _storage: gfx::Buffer,
    _lightmap: Option<gfx::TextureView>,
    _planar_color: Option<gfx::TextureView>,
}

/// Caches `@group(2)` Storage BindGroups keyed by `(layout, objects_ssbo, lightmap, planar_color)`.
/// Holds strong clones of every keyed resource so `resource_key()` can never alias freed addresses.
#[derive(Default)]
pub struct ObjectStorageBindGroupCache {
    entries: HashMap<ObjectStorageGroupKey, CachedObjectStorageGroup>,
    last_storage_key: usize,
    next_sort_id: u32,
}

impl ObjectStorageBindGroupCache {
    pub fn begin_frame(&mut self) {
        for entry in self.entries.values_mut() {
            entry.used = false;
        }
    }

    pub fn end_frame_gc(&mut self) {
        if self.entries.len() > MAX_STORAGE_GROUP_CACHE_ENTRIES {
            self.entries.retain(|_, entry| entry.used);
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.last_storage_key = 0;
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns a cached Group 2 BindGroup containing only `@binding(0) objects` (SSBO).
    pub fn get_or_create_minimal(
        &mut self,
        device: &dyn gpu::Device,
        layout: &gpu::BindGroupLayout,
        objects_buf: &gfx::Buffer,
    ) -> Result<(gfx::Bindings, u32)> {
        self.get_or_insert_with(layout, objects_buf, None, None, || {
            device.bind_group(
                layout,
                &[gpu::BindingEntry {
                    binding: 0,
                    resource: gpu::Binding::Buffer(objects_buf),
                }],
            )
        })
    }

    /// GBuffer geometry does not sample the mirror. Keep it out of both layout and cache key.
    pub(crate) fn get_or_create_deferred(
        &mut self,
        device: &dyn gpu::Device,
        layout: &gpu::BindGroupLayout,
        objects_buf: &gfx::Buffer,
        lightmap: &gfx::TextureView,
    ) -> Result<(gfx::Bindings, u32)> {
        self.get_or_insert_with(layout, objects_buf, Some(lightmap), None, || {
            device.bind_group(
                layout,
                &[
                    gpu::BindingEntry {
                        binding: 0,
                        resource: gpu::Binding::Buffer(objects_buf),
                    },
                    gpu::BindingEntry {
                        binding: 1,
                        resource: gpu::Binding::Texture(lightmap),
                    },
                ],
            )
        })
    }

    /// Returns a cached Group 2 BindGroup containing `@binding(0) objects` (SSBO),
    /// `@binding(1) lightmap`, and `@binding(2) planar_color`.
    pub fn get_or_create_forward(
        &mut self,
        device: &dyn gpu::Device,
        layout: &gpu::BindGroupLayout,
        objects_buf: &gfx::Buffer,
        lightmap: &gfx::TextureView,
        planar_color: &gfx::TextureView,
    ) -> Result<(gfx::Bindings, u32)> {
        self.get_or_insert_with(layout, objects_buf, Some(lightmap), Some(planar_color), || {
            device.bind_group(
                layout,
                &[
                    gpu::BindingEntry {
                        binding: 0,
                        resource: gpu::Binding::Buffer(objects_buf),
                    },
                    gpu::BindingEntry {
                        binding: 1,
                        resource: gpu::Binding::Texture(lightmap),
                    },
                    gpu::BindingEntry {
                        binding: 2,
                        resource: gpu::Binding::Texture(planar_color),
                    },
                ],
            )
        })
    }

    fn get_or_insert_with<F>(
        &mut self,
        layout: &gpu::BindGroupLayout,
        objects_buf: &gfx::Buffer,
        lightmap: Option<&gfx::TextureView>,
        planar_color: Option<&gfx::TextureView>,
        build: F,
    ) -> Result<(gfx::Bindings, u32)>
    where
        F: FnOnce() -> Result<gfx::Bindings>,
    {
        let storage_key = objects_buf.resource_key();
        if self.last_storage_key != 0 && self.last_storage_key != storage_key {
            self.entries.clear();
        }
        self.last_storage_key = storage_key;

        let key = ObjectStorageGroupKey {
            layout_key: layout.resource_key(),
            storage_key,
            lightmap_key: lightmap.map_or(0, gfx::TextureView::resource_key),
            planar_key: planar_color.map_or(0, gfx::TextureView::resource_key),
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.used = true;
            return Ok((entry.bindings.clone(), entry.sort_id));
        }

        let bindings = build()?;
        let sort_id = self.next_sort_id;
        self.next_sort_id = self.next_sort_id.wrapping_add(1);
        self.entries.insert(
            key,
            CachedObjectStorageGroup {
                bindings: bindings.clone(),
                sort_id,
                used: true,
                _layout: layout.clone(),
                _storage: objects_buf.clone(),
                _lightmap: lightmap.cloned(),
                _planar_color: planar_color.cloned(),
            },
        );
        Ok((bindings, sort_id))
    }
}
