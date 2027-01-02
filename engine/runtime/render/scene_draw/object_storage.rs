//! Per-view GPU object storage (`PersistentObjectStorage` 192 B SSBO,
//! `DrawInstanceBuffer` Vertex Slot 1, and `@group(2)` BindGroup caches).

use crate::foundation::math::Mat4;
use crate::foundation::{Error, Result, ensure};
use crate::render::graph::GpuUniform;
use crate::rhi::{gfx, gpu};
use std::collections::HashMap;

/// Exact WGSL byte size of `falx::scene_common::Object` (3 x 64 B cache lines):
/// `model_rows(48) + normal_meta(48) + prev_model_rows(48) + lightmap_uv(16) + custom_data(32) = 192`.
pub const OBJECT_UNIFORM_BYTES: usize = 192;
const _: () = assert!(OBJECT_UNIFORM_BYTES == 192);

/// Strongly typed GPU storage entry matching `falx::scene_common::Object` (`192` bytes).
/// `normal_meta` stores the 3 columns of `normal_to_world` as raw `f32::to_bits` alongside
/// `baked_scale.to_bits()`, `flags_bits`, and `excluded_lights` in `.w` without NaN canonicalization risk.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, GpuUniform)]
pub struct ObjectGpu {
    pub model_rows: [[f32; 4]; 3],
    pub normal_meta: [[u32; 4]; 3],
    pub prev_model_rows: [[f32; 4]; 3],
    pub lightmap_uv: [f32; 4],
    pub custom_data: [[f32; 4]; 2],
}

const _: () = assert!(std::mem::size_of::<ObjectGpu>() == OBJECT_UNIFORM_BYTES);

/// Bitfield flags packed into `Object.normal_meta[1].w` (`u32`).
pub const OBJECT_FLAG_PREV_TRANSFORM_VALID: u32 = 1 << 0;
pub const OBJECT_FLAG_STANDARD_VERTEX_PATH: u32 = 1 << 1;
pub const OBJECT_FLAG_RECEIVE_SHADOW: u32 = 1 << 2;
pub const OBJECT_FLAG_DUAL_STATE_LIGHTMAP: u32 = 1 << 6;

/// Packs object boolean flags and optional 0-based planar receiver index (`0..8`) into `u32`
/// (`bits 15:8` store `idx + 1`, where `0` means no planar receiver).
#[inline]
pub const fn pack_object_flags(
    prev_transform_valid: bool,
    standard_vertex_path: bool,
    receive_shadow: bool,
    planar_index: Option<u16>,
) -> u32 {
    let mut bits = 0u32;
    if prev_transform_valid {
        bits |= OBJECT_FLAG_PREV_TRANSFORM_VALID;
    }
    if standard_vertex_path {
        bits |= OBJECT_FLAG_STANDARD_VERTEX_PATH;
    }
    if receive_shadow {
        bits |= OBJECT_FLAG_RECEIVE_SHADOW;
    }
    if let Some(idx) = planar_index {
        let p = (idx as u32).saturating_add(1);
        if p <= 8 {
            bits |= p << 8;
        }
    }
    bits
}

/// Uniform payload for one visible object, shared across all geometry passes in the same frame.
#[derive(Clone, Copy, Debug)]
pub struct ObjectUniformData {
    pub model: Mat4,
    pub normal_to_world: Mat4,
    pub previous_model: Mat4,
    pub lightmap_uv: [f32; 4],
    pub baked_scale: f32,
    pub flags_bits: u32,
    pub excluded_lights: u32,
    pub custom_data: [[f32; 4]; 2],
}

impl Default for ObjectUniformData {
    fn default() -> Self {
        Self {
            model: Mat4::IDENTITY,
            normal_to_world: Mat4::IDENTITY,
            previous_model: Mat4::IDENTITY,
            lightmap_uv: [0.0; 4],
            baked_scale: 0.0,
            flags_bits: pack_object_flags(false, true, true, None),
            excluded_lights: 0,
            custom_data: [[0.0; 4]; 2],
        }
    }
}

impl ObjectUniformData {
    /// Converts `self` into the strongly typed 192-byte GPU layout matching `scene_common::Object`.
    #[inline]
    pub fn to_gpu(&self) -> ObjectGpu {
        let nx = self.normal_to_world.x_axis;
        let ny = self.normal_to_world.y_axis;
        let nz = self.normal_to_world.z_axis;
        ObjectGpu {
            model_rows: mat3x4_rows(self.model),
            normal_meta: [
                [
                    nx.x.to_bits(),
                    nx.y.to_bits(),
                    nx.z.to_bits(),
                    self.baked_scale.to_bits(),
                ],
                [
                    ny.x.to_bits(),
                    ny.y.to_bits(),
                    ny.z.to_bits(),
                    self.flags_bits,
                ],
                [
                    nz.x.to_bits(),
                    nz.y.to_bits(),
                    nz.z.to_bits(),
                    self.excluded_lights,
                ],
            ],
            prev_model_rows: mat3x4_rows(self.previous_model),
            lightmap_uv: self.lightmap_uv,
            custom_data: self.custom_data,
        }
    }

    /// Serializes `self` into `out[..OBJECT_UNIFORM_BYTES]` matching 192 B `scene_common::Object`.
    pub fn write_bytes(&self, out: &mut [u8]) {
        debug_assert!(out.len() >= OBJECT_UNIFORM_BYTES);
        let gpu = self.to_gpu();
        out[..OBJECT_UNIFORM_BYTES].copy_from_slice(gpu.as_bytes());
    }
}

#[inline]
fn mat3x4_rows(m: Mat4) -> [[f32; 4]; 3] {
    [
        [m.x_axis.x, m.y_axis.x, m.z_axis.x, m.w_axis.x],
        [m.x_axis.y, m.y_axis.y, m.z_axis.y, m.w_axis.y],
        [m.x_axis.z, m.y_axis.z, m.z_axis.z, m.w_axis.z],
    ]
}

/// Stable key identifying one object (or planar-receiver submesh) inside a view's
/// `PersistentObjectStorage`.
pub type ObjectStorageKey = (u64, Option<u32>);

const INITIAL_OBJECT_STORAGE_SLOTS: usize = 64;
const INITIAL_DRAW_INSTANCE_CAPACITY: usize = 256;

/// Default frame budget before unseen objects are retired back to the free-slot list.
pub const DEFAULT_OBJECT_RETIRE_IDLE_FRAMES: u64 = 120;

/// Exact byte size of one `DrawInstance` record in Vertex Buffer Slot 1.
pub const DRAW_INSTANCE_BYTES: usize = 8;

/// Per-draw instance indices uploaded once per frame into Vertex Buffer Slot 1
/// (`VertexStepMode::Instance`, `@location(7) draw_ids: vec2<u32>`).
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

pub const DRAW_INSTANCE_VERTEX_LAYOUT: gpu::VertexBufferLayout<'static> = gpu::VertexBufferLayout {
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

pub const PREV_POSITION_VERTEX_LAYOUT: gpu::VertexBufferLayout<'static> = gpu::VertexBufferLayout {
    stride: crate::fileloader::cooked::MeshVertex::STRIDE as u64,
    step_mode: gpu::VertexStepMode::Vertex,
    attributes: &PREV_POSITION_VERTEX_ATTRS,
};

/// Cross-frame persistent GPU storage buffer holding 192-byte `scene_common::Object` slots.
///
/// Static objects remain resident in GPU memory with 0 serialization uploads per frame.
/// Only slots whose serialized 192-byte snapshot actually changed are uploaded, with
/// adjacent dirty slots merged into contiguous `device.upload_buffer` ranges.
#[derive(Default)]
pub struct PersistentObjectStorage {
    stamp: std::sync::Arc<()>,
    pose_owner: Option<(std::sync::Arc<()>, bool)>,
    topology_changed: bool,
    last_retire: u64,
    key_to_slot: HashMap<ObjectStorageKey, u32>,
    slot_keys: Vec<Option<ObjectStorageKey>>,
    slot_last_seen_frame: Vec<u64>,
    slot_initialized: Vec<bool>,
    slot_dirty: Vec<bool>,
    free_slots: Vec<u32>,
    cpu_bytes: Vec<u8>,
    dirty_slots: Vec<u32>,
    // The global slot is stable. Only page-local indices reach the shader.
    pages: Vec<(gfx::Buffer, usize)>,
    page_slots: usize,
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
    /// Marks the slot dirty strictly when its serialized 192B snapshot differs from the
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
            self.cpu_bytes
                .resize(self.cpu_bytes.len() + OBJECT_UNIFORM_BYTES, 0);
            self.key_to_slot.insert(key, next);
            next
        };

        let idx = slot as usize;
        self.topology_changed |= !self.slot_initialized[idx];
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
        if self.last_retire == self.frame_index {
            return 0;
        }
        self.last_retire = self.frame_index;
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
        if retired > 0 {
            self.stamp = Default::default();
        }
        retired
    }

    pub(crate) fn stamp(&self) -> &std::sync::Arc<()> {
        &self.stamp
    }

    /// Single-page convenience for callers which never bind multiple groups.
    pub fn flush(&mut self, device: &dyn gpu::Device) -> Result<Option<gfx::Buffer>> {
        self.flush_pages(device)?;
        ensure(
            self.pages.len() <= 1,
            "multiple object pages require page-local indexing",
        )?;
        Ok(self.buffer().cloned())
    }

    pub(crate) fn resolve(&self, slot: u32) -> (&gfx::Buffer, u32) {
        let slot = slot as usize;
        (
            &self.pages[slot / self.page_slots].0,
            (slot % self.page_slots) as u32,
        )
    }

    /// Never bind a storage range larger than the granted limit. A page holds
    /// at most 65,536 records (12 MiB), including unused growth capacity.
    pub(crate) fn flush_pages(&mut self, device: &dyn gpu::Device) -> Result<()> {
        self.flush_template(device, None).map(|_| ())
    }

    /// Storage is shared by frame slots. A different slot can upload motion
    /// between two uses of this slot. Preserve its bindings only when the
    /// owning template, history validity and every physical slot are intact.
    pub(crate) fn flush_template(
        &mut self,
        device: &dyn gpu::Device,
        owner: Option<(&std::sync::Arc<()>, bool)>,
    ) -> Result<u64> {
        let compatible = owner.is_some_and(|(token, previous)| {
            self.pose_owner.as_ref().is_some_and(|(prior, valid)| {
                std::sync::Arc::ptr_eq(token, prior) && previous == *valid
            })
        });
        let bytes = device.capabilities().max_buffer_size;
        let bound = device
            .indirect_limits()
            .map_or(bytes, |l| bytes.min(l.storage_binding_bytes));
        let page_slots = (bound / OBJECT_UNIFORM_BYTES as u64).min(65_536) as usize;
        ensure(page_slots > 0, "one object exceeds device storage limit")?;
        if self.page_slots != page_slots {
            self.pages.clear();
            self.page_slots = page_slots;
        }
        self.last_flush_upload_calls = 0;
        self.last_flush_uploaded_bytes = 0;
        self.last_flush_dirty_slots = 0;
        self.dirty_slots.sort_unstable();
        let mut dirty = &self.dirty_slots[..];
        let slots = self.slot_keys.len();
        for (page, start) in (0..slots).step_by(page_slots).enumerate() {
            let count = (slots - start).min(page_slots);
            let (changed, rest) =
                dirty.split_at(dirty.partition_point(|&s| (s as usize) < start + count));
            dirty = rest;
            let grow = self.pages.get(page).is_none_or(|(_, cap)| *cap < count);
            if grow {
                self.topology_changed = true;
                let cap = count
                    .max(INITIAL_OBJECT_STORAGE_SLOTS)
                    .next_power_of_two()
                    .min(page_slots);
                let buffer = device.labeled_buffer(
                    "FalxSceneObjectStorage",
                    (cap * OBJECT_UNIFORM_BYTES) as u64,
                    gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
                )?;
                if page == self.pages.len() {
                    self.pages.push((buffer, cap));
                } else {
                    self.pages[page] = (buffer, cap);
                }
            }
            let buf = &self.pages[page].0;
            let mut upload = |first: usize, end: usize| -> Result<()> {
                let data =
                    &self.cpu_bytes[first * OBJECT_UNIFORM_BYTES..end * OBJECT_UNIFORM_BYTES];
                device.upload_buffer(buf, ((first - start) * OBJECT_UNIFORM_BYTES) as u64, data)?;
                self.last_flush_upload_calls += 1;
                self.last_flush_uploaded_bytes += data.len();
                self.last_flush_dirty_slots += end - first;
                Ok(())
            };
            if grow {
                upload(start, start + count)?;
            } else {
                let mut iter = changed
                    .iter()
                    .map(|&x| x as usize)
                    .filter(|&i| self.slot_dirty[i])
                    .peekable();
                while let Some(first) = iter.next() {
                    let mut end = first + 1;
                    while iter.next_if_eq(&end).is_some() {
                        end += 1;
                    }
                    upload(first, end)?;
                }
            }
        }
        if self.topology_changed || !compatible && self.last_flush_upload_calls > 0 {
            self.stamp = Default::default();
        }
        self.topology_changed = false;
        self.pose_owner = owner.map(|(token, valid)| (token.clone(), valid));
        for index in self.dirty_slots.drain(..) {
            self.slot_dirty[index as usize] = false;
        }
        Ok(self.last_flush_uploaded_bytes as u64)
    }

    /// Drops the GPU buffer (e.g. on device reset) while marking occupied CPU slots dirty
    /// so the next `flush` cleanly re-creates and uploads them.
    pub fn reset_device_resources(&mut self) {
        self.stamp = Default::default();
        self.pages.clear();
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
        self.pages.first().map(|(b, _)| b)
    }

    #[inline]
    pub fn capacity_slots(&self) -> usize {
        self.pages.iter().map(|(_, cap)| *cap).sum()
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
        self.cpu_bytes
            .extend_from_slice(&inst.object_index.to_le_bytes());
        self.cpu_bytes
            .extend_from_slice(&inst.material_index.to_le_bytes());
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

        let buf = self
            .gpu_buffer
            .as_ref()
            .expect("draw instance buffer allocated");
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
    next_sort_id: u32,
}

impl ObjectStorageBindGroupCache {
    pub fn begin_frame(&mut self) {
        for entry in self.entries.values_mut() {
            entry.used = false;
        }
    }

    pub fn end_frame_gc(&mut self) {
        // Retire superseded buffers without invalidating a sibling page.
        self.entries.retain(|_, entry| entry.used);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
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
        self.get_or_insert_with(
            layout,
            objects_buf,
            Some(lightmap),
            Some(planar_color),
            || {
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
            },
        )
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
