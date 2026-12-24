//! Per-frame contiguous `ObjectUniformSlab` (dynamic-offset uniform packing) and Group 2 cache.

use crate::fileloader::shader::{Binding, BindingKind};
use crate::foundation::math::Mat4;
use crate::foundation::{Error, Result, ensure};
use crate::rhi::{gfx, gpu};
use std::collections::HashMap;

/// Exact WGSL byte size of `falx::scene_common::Object`:
/// `model(64) + normal_to_world(64) + lightmap_uv(16) + lighting(16) + previous_model(64) +
///  flags(16) + planar_receiver_plane(16) + planar_receiver_transform(16) + custom_data(32) = 304`.
pub const OBJECT_UNIFORM_BYTES: usize = 304;

const INITIAL_SLAB_SLOTS: usize = 64;
const MAX_OBJECT_GROUP_CACHE_ENTRIES: usize = 512;

/// Uniform payload for one visible object, shared across all geometry passes in the same frame.
#[derive(Clone, Copy, Debug)]
pub struct ObjectUniformData {
    pub model: Mat4,
    pub normal_to_world: Mat4,
    pub lightmap_uv: [f32; 4],
    pub lighting: [f32; 4],
    pub previous_model: Mat4,
    /// `x`: valid previous transform (0/1), `y`: standard vertex path (0/1),
    /// `z`: alpha mask cutout (0/1), `w`: reserved.
    pub flags: [f32; 4],
    pub planar_receiver_plane: [f32; 4],
    pub planar_receiver_transform: [f32; 4],
    pub custom_data: [[f32; 4]; 2],
}

impl Default for ObjectUniformData {
    fn default() -> Self {
        Self {
            model: Mat4::IDENTITY,
            normal_to_world: Mat4::IDENTITY,
            lightmap_uv: [0.0; 4],
            lighting: [0.0, 1.0, 0.0, 0.0],
            previous_model: Mat4::IDENTITY,
            flags: [0.0, 1.0, 0.0, 0.0],
            planar_receiver_plane: [0.0; 4],
            planar_receiver_transform: [0.0; 4],
            custom_data: [[0.0; 4]; 2],
        }
    }
}

impl ObjectUniformData {
    /// Serializes `self` into `out[..OBJECT_UNIFORM_BYTES]` matching `scene_common::Object`.
    pub fn write_bytes(&self, out: &mut [u8]) {
        debug_assert!(out.len() >= OBJECT_UNIFORM_BYTES);
        write_mat4(self.model, &mut out[0..64]);
        write_mat4(self.normal_to_world, &mut out[64..128]);
        write_vec4(self.lightmap_uv, &mut out[128..144]);
        write_vec4(self.lighting, &mut out[144..160]);
        write_mat4(self.previous_model, &mut out[160..224]);
        write_vec4(self.flags, &mut out[224..240]);
        write_vec4(self.planar_receiver_plane, &mut out[240..256]);
        write_vec4(self.planar_receiver_transform, &mut out[256..272]);
        write_vec4(self.custom_data[0], &mut out[272..288]);
        write_vec4(self.custom_data[1], &mut out[288..304]);
    }
}

#[inline]
fn write_mat4(m: Mat4, dst: &mut [u8]) {
    for (i, f) in m.to_cols_array().into_iter().enumerate() {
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
            .ok_or_else(|| crate::foundation::Error("ObjectUniformSlab offset overflow".into()))?;
        let offset = u32::try_from(offset_u64).map_err(|_| {
            crate::foundation::Error("ObjectUniformSlab dynamic offset exceeds u32::MAX".into())
        })?;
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
            .ok_or_else(|| crate::foundation::Error("ObjectUniformSlab byte overflow".into()))?;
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
///
/// - For `Shadow` / `PrePass` / `Velocity` (no textures in `@group(2)`), the entire scene shares
///   **1** BindGroup per `(layout, slab_buffer)`.
/// - For `Forward` / `Planar` (optional `lightmap` + `planar_color`), objects sharing the same
///   `(lightmap, planar_color)` pair reuse the same BindGroup and switch solely via dynamic offset.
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

    /// Returns a cached Group 2 BindGroup matching the shader's reflected `@group(2)` bindings
    /// (`object`/`instance` dynamic-offset uniform, plus optional `lightmap` and `planar_color`).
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

    /// Keep bindings used on this submission of the slot. A capture that goes
    /// unused on the next submission can release its textures immediately.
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
