//! Per-view GPU object storage (`PersistentObjectStorage` 192 B SSBO, `ObjectUniformSlab`,
//! `DrawInstanceBuffer` Vertex Slot 1, and `@group(2)` BindGroup caches).

use crate::fileloader::shader::{Binding, BindingKind};
use crate::foundation::math::Mat4;
use crate::foundation::{Error, Result, ensure};
use crate::rhi::{gfx, gpu};
use std::collections::HashMap;

/// Exact WGSL byte size of `falx::scene_common::Object` (3 x 64 B cache lines):
/// `model_rows(48) + normal_meta(48) + prev_model_rows(48) + lightmap_uv(16) + custom_data(32) = 192`.
pub const OBJECT_UNIFORM_BYTES: usize = 192;
const _: () = assert!(OBJECT_UNIFORM_BYTES == 192);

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

const INITIAL_SLAB_SLOTS: usize = 64;
const MAX_OBJECT_GROUP_CACHE_ENTRIES: usize = 512;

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
    /// Serializes `self` into `out[..OBJECT_UNIFORM_BYTES]` matching 192 B `scene_common::Object`.
    pub fn write_bytes(&self, out: &mut [u8]) {
        debug_assert!(out.len() >= OBJECT_UNIFORM_BYTES);
        write_mat3x4_rows(self.model, &mut out[0..48]);
        // normal_meta: 3 columns of normal_to_world in .xyz, with baked_scale / flags_bits / excluded_lights in .w.
        write_vec3(
            self.normal_to_world.x_axis.truncate().to_array(),
            &mut out[48..60],
        );
        out[60..64].copy_from_slice(&self.baked_scale.to_le_bytes());
        write_vec3(
            self.normal_to_world.y_axis.truncate().to_array(),
            &mut out[64..76],
        );
        out[76..80].copy_from_slice(&self.flags_bits.to_le_bytes());
        write_vec3(
            self.normal_to_world.z_axis.truncate().to_array(),
            &mut out[80..92],
        );
        out[92..96].copy_from_slice(&self.excluded_lights.to_le_bytes());
        write_mat3x4_rows(self.previous_model, &mut out[96..144]);
        write_vec4(self.lightmap_uv, &mut out[144..160]);
        write_vec4(self.custom_data[0], &mut out[160..176]);
        write_vec4(self.custom_data[1], &mut out[176..192]);
    }
}

#[inline]
fn write_mat3x4_rows(m: Mat4, dst: &mut [u8]) {
    let row0 = [m.x_axis.x, m.y_axis.x, m.z_axis.x, m.w_axis.x];
    let row1 = [m.x_axis.y, m.y_axis.y, m.z_axis.y, m.w_axis.y];
    let row2 = [m.x_axis.z, m.y_axis.z, m.z_axis.z, m.w_axis.z];
    write_vec4(row0, &mut dst[0..16]);
    write_vec4(row1, &mut dst[16..32]);
    write_vec4(row2, &mut dst[32..48]);
}

#[inline]
fn write_vec3(v: [f32; 3], dst: &mut [u8]) {
    for (i, f) in v.into_iter().enumerate() {
        dst[i * 4..i * 4 + 4].copy_from_slice(&f.to_le_bytes());
    }
}

#[inline]
fn write_vec4(v: [f32; 4], dst: &mut [u8]) {
    for (i, f) in v.into_iter().enumerate() {
        dst[i * 4..i * 4 + 4].copy_from_slice(&f.to_le_bytes());
    }
}

/// Computes the device-aligned byte stride for one `Object` uniform slot.
#[inline]
pub fn align_object_stride(min_uniform_buffer_offset_alignment: u32) -> u32 {
    let align = min_uniform_buffer_offset_alignment.max(16) as usize;
    let aligned = OBJECT_UNIFORM_BYTES.div_ceil(align) * align;
    aligned as u32
}

/// Contiguous per-frame-slot uniform slab backing dynamic offsets for `@group(2) @binding(0)`.
/// Packs each surviving visible object once per frame and uploads the used slice in a single
/// `device.upload_buffer` call.
pub struct ObjectUniformSlab {
    stride: u32,
    capacity_slots: usize,
    used_slots: usize,
    cpu_bytes: Vec<u8>,
    gpu_buffer: Option<gfx::Buffer>,
}

impl Default for ObjectUniformSlab {
    fn default() -> Self {
        Self::new(256)
    }
}

impl ObjectUniformSlab {
    pub fn new(min_uniform_buffer_offset_alignment: u32) -> Self {
        Self {
            stride: align_object_stride(min_uniform_buffer_offset_alignment),
            capacity_slots: 0,
            used_slots: 0,
            cpu_bytes: Vec::new(),
            gpu_buffer: None,
        }
    }

    /// Resets write cursor for a new frame on this frame slot, updating alignment if needed.
    pub fn begin_frame(&mut self, min_uniform_buffer_offset_alignment: u32) {
        let new_stride = align_object_stride(min_uniform_buffer_offset_alignment);
        if new_stride != self.stride {
            self.stride = new_stride;
            self.capacity_slots = 0;
            self.gpu_buffer = None;
        }
        self.used_slots = 0;
        self.cpu_bytes.clear();
    }

    #[inline]
    pub fn stride(&self) -> u32 {
        self.stride
    }

    #[inline]
    pub fn used_slots(&self) -> usize {
        self.used_slots
    }

    #[inline]
    pub fn capacity_slots(&self) -> usize {
        self.capacity_slots
    }

    #[inline]
    pub fn buffer(&self) -> Option<&gfx::Buffer> {
        self.gpu_buffer.as_ref()
    }

    /// Appends one object uniform into the CPU staging buffer and returns its aligned dynamic offset.
    pub fn push(&mut self, data: &ObjectUniformData) -> Result<u32> {
        let offset_u64 = (self.used_slots as u64)
            .checked_mul(u64::from(self.stride))
            .ok_or_else(|| Error("ObjectUniformSlab offset overflow".into()))?;
        let offset = u32::try_from(offset_u64)
            .map_err(|_| Error("ObjectUniformSlab dynamic offset exceeds u32::MAX".into()))?;
        let start = self.cpu_bytes.len();
        let stride = self.stride as usize;
        self.cpu_bytes.resize(start + stride, 0);
        data.write_bytes(&mut self.cpu_bytes[start..start + OBJECT_UNIFORM_BYTES]);
        self.used_slots += 1;
        Ok(offset)
    }

    /// Ensures GPU buffer capacity (2x growth bounded by `capabilities.max_buffer_size`) and
    /// performs a single `upload_buffer` for all packed slots.
    pub fn flush(&mut self, device: &dyn gpu::Device) -> Result<Option<gfx::Buffer>> {
        if self.used_slots == 0 {
            return Ok(self.gpu_buffer.clone());
        }
        let stride = u64::from(self.stride);
        let max_bytes = device.capabilities().max_buffer_size;
        let needed_bytes = (self.used_slots as u64)
            .checked_mul(stride)
            .ok_or_else(|| Error("ObjectUniformSlab byte overflow".into()))?;
        ensure(
            needed_bytes <= max_bytes,
            "ObjectUniformSlab exceeds device max_buffer_size",
        )?;

        if self.gpu_buffer.is_none() || self.capacity_slots < self.used_slots {
            let max_slots = (max_bytes / stride) as usize;
            let mut next_cap = self.capacity_slots.max(INITIAL_SLAB_SLOTS);
            while next_cap < self.used_slots {
                next_cap = next_cap.saturating_mul(2);
            }
            next_cap = next_cap.min(max_slots).max(self.used_slots);
            let alloc_bytes = (next_cap as u64) * stride;
            let buffer = device.labeled_buffer(
                "FalxObjectUniformSlab",
                alloc_bytes,
                gpu::BufferUsage::UNIFORM | gpu::BufferUsage::COPY_DST,
            )?;
            self.gpu_buffer = Some(buffer);
            self.capacity_slots = next_cap;
        }

        let buf = self.gpu_buffer.as_ref().expect("slab buffer allocated");
        device.upload_buffer(buf, 0, &self.cpu_bytes[..needed_bytes as usize])?;
        Ok(Some(buf.clone()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ObjectGroupKey {
    layout_key: usize,
    slab_key: usize,
    lightmap_key: usize,
    planar_key: usize,
}

// resource_key() is an address. Keep each keyed wrapper alive for exactly as
// long as its cached binding, even after RenderGraph retires a pooled view.
struct CachedObjectGroup {
    bindings: gfx::Bindings,
    used: bool,
    _layout: gpu::BindGroupLayout,
    _slab: gfx::Buffer,
    _lightmap: Option<gfx::TextureView>,
    _planar_color: Option<gfx::TextureView>,
}

/// Caches `@group(2)` BindGroups keyed by `(layout, slab_buffer, lightmap_view, planar_view)`.
#[derive(Default)]
pub struct ObjectBindGroupCache {
    entries: HashMap<ObjectGroupKey, CachedObjectGroup>,
    last_slab_key: usize,
}

impl ObjectBindGroupCache {
    /// Returns a cached Group 2 BindGroup containing only `@binding(0) object` (dynamic offset).
    pub fn get_or_create_object_only(
        &mut self,
        device: &dyn gpu::Device,
        layout: &gpu::BindGroupLayout,
        slab: &gfx::Buffer,
        stride: u32,
    ) -> Result<gfx::Bindings> {
        self.get_or_insert_with(layout, slab, None, None, || {
            device.bind_group(
                layout,
                &[gpu::BindingEntry {
                    binding: 0,
                    resource: gpu::Binding::BufferSlice {
                        buffer: slab,
                        offset: 0,
                        size: Some(u64::from(stride)),
                    },
                }],
            )
        })
    }

    /// Returns a cached Group 2 BindGroup containing `@binding(0) object` (dynamic offset),
    /// `@binding(1) lightmap`, and `@binding(2) planar_color`.
    pub fn get_or_create_forward(
        &mut self,
        device: &dyn gpu::Device,
        layout: &gpu::BindGroupLayout,
        slab: &gfx::Buffer,
        stride: u32,
        lightmap: &gfx::TextureView,
        planar_color: &gfx::TextureView,
    ) -> Result<gfx::Bindings> {
        self.get_or_insert_with(layout, slab, Some(lightmap), Some(planar_color), || {
            device.bind_group(
                layout,
                &[
                    gpu::BindingEntry {
                        binding: 0,
                        resource: gpu::Binding::BufferSlice {
                            buffer: slab,
                            offset: 0,
                            size: Some(u64::from(stride)),
                        },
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

    /// Returns a cached Group 2 BindGroup matching the shader's reflected `@group(2)` bindings.
    #[allow(clippy::too_many_arguments)]
    pub fn get_or_create_for_bindings(
        &mut self,
        device: &dyn gpu::Device,
        layout: &gpu::BindGroupLayout,
        group2_bindings: &[Binding],
        slab: &gfx::Buffer,
        stride: u32,
        lightmap: &gfx::TextureView,
        planar_color: &gfx::TextureView,
    ) -> Result<gfx::Bindings> {
        let uses_lightmap = group2_bindings.iter().any(|b| b.name == "lightmap");
        let uses_planar = group2_bindings.iter().any(|b| b.name == "planar_color");
        self.get_or_insert_with(
            layout,
            slab,
            uses_lightmap.then_some(lightmap),
            uses_planar.then_some(planar_color),
            || {
                let mut entries = Vec::with_capacity(group2_bindings.len());
                for b in group2_bindings {
                    let resource = match b.kind {
                        BindingKind::Uniform | BindingKind::Storage { .. } => {
                            gpu::Binding::BufferSlice {
                                buffer: slab,
                                offset: 0,
                                size: Some(u64::from(stride)),
                            }
                        }
                        BindingKind::Texture2D
                        | BindingKind::Texture2DArray
                        | BindingKind::Texture3D
                        | BindingKind::TextureCube
                        | BindingKind::DepthTexture2D => match b.name.as_str() {
                            "lightmap" => gpu::Binding::Texture(lightmap),
                            "planar_color" => gpu::Binding::Texture(planar_color),
                            other => {
                                return Err(Error(format!(
                                    "unknown @group(2) texture binding '{other}' in object group"
                                )));
                            }
                        },
                        BindingKind::Sampler | BindingKind::ComparisonSampler => {
                            return Err(Error(format!(
                                "unexpected sampler binding '{}' in @group(2) object group",
                                b.name
                            )));
                        }
                    };
                    entries.push(gpu::BindingEntry {
                        binding: b.binding,
                        resource,
                    });
                }
                device.bind_group(layout, &entries)
            },
        )
    }

    fn get_or_insert_with(
        &mut self,
        layout: &gpu::BindGroupLayout,
        slab: &gfx::Buffer,
        lightmap: Option<&gfx::TextureView>,
        planar_color: Option<&gfx::TextureView>,
        create: impl FnOnce() -> Result<gfx::Bindings>,
    ) -> Result<gfx::Bindings> {
        let key = ObjectGroupKey {
            layout_key: layout.resource_key(),
            slab_key: slab.resource_key(),
            lightmap_key: lightmap.map_or(0, gfx::TextureView::resource_key),
            planar_key: planar_color.map_or(0, gfx::TextureView::resource_key),
        };
        self.prepare_for_slab(key.slab_key);
        if let Some(hit) = self.entries.get_mut(&key) {
            hit.used = true;
            return Ok(hit.bindings.clone());
        }
        let bindings = create()?;
        if self.entries.len() >= MAX_OBJECT_GROUP_CACHE_ENTRIES {
            self.entries.clear();
        }
        self.entries.insert(
            key,
            CachedObjectGroup {
                bindings: bindings.clone(),
                used: true,
                _layout: layout.clone(),
                _slab: slab.clone(),
                _lightmap: lightmap.cloned(),
                _planar_color: planar_color.cloned(),
            },
        );
        Ok(bindings)
    }

    pub(crate) fn finish(&mut self) {
        self.entries
            .retain(|_, entry| std::mem::take(&mut entry.used));
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.last_slab_key = 0;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn prepare_for_slab(&mut self, slab_key: usize) {
        if self.last_slab_key != 0 && self.last_slab_key != slab_key {
            self.entries.retain(|k, _| k.slab_key == slab_key);
        }
        self.last_slab_key = slab_key;
    }
}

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

/// Cross-frame persistent GPU storage buffer holding 192-byte `scene_common::Object` slots.
///
/// Static objects remain resident in GPU memory with 0 serialization uploads per frame.
/// Only slots whose serialized 192-byte snapshot actually changed are uploaded, with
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
