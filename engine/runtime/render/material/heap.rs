//! Global single persistent GPU `MaterialHeap` (`@group(1) @binding(0) array<vec4<u32>>`)
//! and reflection-driven `@group(1)` BindGroup cache.

use crate::fileloader::{
    cooked::{CookedTextureDimension, ResolvedMaterialV2},
    material_v2::MaterialSamplerDesc,
    shader::{Binding, BindingKind},
    shader_v2::{MaterialLayout, TextureFallback},
    uid::{AssetUid, builtin_uids},
};
use crate::foundation::{Error, Result, log};
use crate::rhi::{gfx, gpu};
use crate::scene::AssetStore;
use std::collections::HashMap;
use std::sync::Arc;

/// Initial global `MaterialHeap` capacity in 16-byte qwords (16384 * 16 = 256 KiB).
pub const INITIAL_MATERIAL_HEAP_QWORDS: usize = 16384;
/// Allocation granularity of the global `MaterialHeap` (`vec4<u32>` = 16 bytes).
pub const MATERIAL_HEAP_BLOCK_BYTES: usize = 16;

#[derive(Clone, Copy, Debug)]
struct HeapAllocation {
    qword_offset: u32,
    qword_count: u32,
    version: u64,
    layout_hash: u64,
}

/// Global single persistent GPU `MaterialHeap` (`@group(1) @binding(0) array<vec4<u32>>`).
///
/// Every Surface Shader across the entire engine shares ONE persistent SSBO regardless of its
/// `MaterialLayout::stride_bytes` (16-byte block granularity). Supports O(1) segregated free-list
/// recycling, seamless reallocation on layout stride changes, contiguous dirty qword run coalescing,
/// and 0-upload steady frames.
#[derive(Default)]
pub struct MaterialHeap {
    allocs: HashMap<AssetUid, HeapAllocation>,
    free_lists: HashMap<u32, Vec<u32>>,
    used_qwords: usize,
    cpu_bytes: Vec<u8>,
    qword_dirty: Vec<bool>,
    dirty_qwords: Vec<u32>,
    gpu_buffer: Option<gfx::Buffer>,
    gpu_capacity_qwords: usize,
    buffer_generation: u64,
    pub last_flush_upload_calls: usize,
    pub last_flush_uploaded_bytes: usize,
}

impl MaterialHeap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.allocs.clear();
        self.free_lists.clear();
        self.used_qwords = 0;
        self.cpu_bytes.clear();
        self.qword_dirty.clear();
        self.dirty_qwords.clear();
        self.gpu_buffer = None;
        self.gpu_capacity_qwords = 0;
        self.buffer_generation = self.buffer_generation.wrapping_add(1);
        self.last_flush_upload_calls = 0;
        self.last_flush_uploaded_bytes = 0;
    }

    #[inline]
    pub fn used_qwords(&self) -> usize {
        self.used_qwords
    }

    #[inline]
    pub fn capacity_qwords(&self) -> usize {
        self.gpu_capacity_qwords
    }

    #[inline]
    pub fn allocation_count(&self) -> usize {
        self.allocs.len()
    }

    #[inline]
    pub fn free_block_count(&self, qword_count: u32) -> usize {
        self.free_lists.get(&qword_count).map_or(0, Vec::len)
    }

    #[inline]
    pub fn buffer_generation(&self) -> u64 {
        self.buffer_generation
    }

    #[inline]
    pub fn gpu_buffer(&self) -> Option<&gfx::Buffer> {
        self.gpu_buffer.as_ref()
    }

    /// Returns the existing `qword_offset` immediately when both `layout_hash` and `version` match.
    #[inline]
    pub fn existing_offset_if_fresh(
        &self,
        uid: AssetUid,
        layout_hash: u64,
        version: u64,
    ) -> Option<u32> {
        let alloc = self.allocs.get(&uid)?;
        (alloc.layout_hash == layout_hash && alloc.version == version)
            .then_some(alloc.qword_offset)
    }

    /// Releases a material's heap block back to its segregated free-list bucket for O(1) reuse.
    pub fn free(&mut self, uid: AssetUid) -> bool {
        let Some(old) = self.allocs.remove(&uid) else {
            return false;
        };
        self.free_lists
            .entry(old.qword_count)
            .or_default()
            .push(old.qword_offset);
        true
    }

    fn alloc_block(&mut self, qword_count: u32) -> u32 {
        if let Some(bucket) = self.free_lists.get_mut(&qword_count)
            && let Some(reused) = bucket.pop()
        {
            return reused;
        }
        let offset = self.used_qwords as u32;
        self.used_qwords += qword_count as usize;
        self.cpu_bytes
            .resize(self.used_qwords * MATERIAL_HEAP_BLOCK_BYTES, 0);
        self.qword_dirty.resize(self.used_qwords, false);
        offset
    }

    /// Inserts or updates `uid` with reflection-packed 16-byte-aligned `bytes`, returning its
    /// `qword_offset` (passed into `DrawInstance.material_index` for `falx_load_material`).
    ///
    /// If `uid` switches to a shader with a different `stride_bytes`, its previous block is
    /// immediately returned to the segregated free-list and a new block is allocated.
    pub fn upsert(
        &mut self,
        uid: AssetUid,
        layout_hash: u64,
        version: u64,
        bytes: &[u8],
    ) -> u32 {
        let aligned_len = bytes.len().max(MATERIAL_HEAP_BLOCK_BYTES);
        debug_assert!(aligned_len.is_multiple_of(MATERIAL_HEAP_BLOCK_BYTES));
        let qword_count = (aligned_len / MATERIAL_HEAP_BLOCK_BYTES) as u32;

        let (qword_offset, is_new_block) = match self.allocs.get(&uid).copied() {
            Some(existing) if existing.qword_count == qword_count => {
                (existing.qword_offset, false)
            }
            Some(existing) => {
                self.free_lists
                    .entry(existing.qword_count)
                    .or_default()
                    .push(existing.qword_offset);
                (self.alloc_block(qword_count), true)
            }
            None => (self.alloc_block(qword_count), true),
        };

        self.allocs.insert(
            uid,
            HeapAllocation {
                qword_offset,
                qword_count,
                version,
                layout_hash,
            },
        );

        let base_q = qword_offset as usize;
        for dq in 0..(qword_count as usize) {
            let src_start = dq * MATERIAL_HEAP_BLOCK_BYTES;
            let src_slice = if src_start + MATERIAL_HEAP_BLOCK_BYTES <= bytes.len() {
                &bytes[src_start..src_start + MATERIAL_HEAP_BLOCK_BYTES]
            } else {
                &[0u8; MATERIAL_HEAP_BLOCK_BYTES]
            };
            let dst_q = base_q + dq;
            let dst_start = dst_q * MATERIAL_HEAP_BLOCK_BYTES;
            let dst_end = dst_start + MATERIAL_HEAP_BLOCK_BYTES;
            if is_new_block || self.cpu_bytes[dst_start..dst_end] != *src_slice {
                self.cpu_bytes[dst_start..dst_end].copy_from_slice(src_slice);
                if !self.qword_dirty[dst_q] {
                    self.qword_dirty[dst_q] = true;
                    self.dirty_qwords.push(dst_q as u32);
                }
            }
        }
        qword_offset
    }

    /// Allocates/grows the single global SSBO if needed and uploads strictly coalesced contiguous
    /// dirty qword runs. Steady frames perform zero GPU uploads.
    pub fn flush(&mut self, device: &dyn gpu::Device) -> Result<Option<(gfx::Buffer, u64)>> {
        self.last_flush_upload_calls = 0;
        self.last_flush_uploaded_bytes = 0;

        if self.used_qwords == 0 {
            self.dirty_qwords.clear();
            return Ok(self
                .gpu_buffer
                .as_ref()
                .map(|b| (b.clone(), self.buffer_generation)));
        }

        let block = MATERIAL_HEAP_BLOCK_BYTES as u64;
        let max_bytes = device.capabilities().max_buffer_size;
        let needed_bytes = (self.used_qwords as u64)
            .checked_mul(block)
            .ok_or_else(|| Error("MaterialHeap byte overflow".into()))?;
        if needed_bytes > max_bytes {
            return Err(Error(
                "MaterialHeap exceeds device max_buffer_size".into(),
            ));
        }

        let need_alloc = self.gpu_buffer.is_none() || self.gpu_capacity_qwords < self.used_qwords;
        if need_alloc {
            let max_qwords = (max_bytes / block) as usize;
            let mut next_cap = self
                .gpu_capacity_qwords
                .max(INITIAL_MATERIAL_HEAP_QWORDS.min(max_qwords.max(1)));
            while next_cap < self.used_qwords {
                next_cap = next_cap.saturating_mul(2);
            }
            next_cap = next_cap.min(max_qwords).max(self.used_qwords);
            let alloc_bytes = (next_cap as u64) * block;
            let buffer = device.labeled_buffer(
                "FalxMaterialHeap",
                alloc_bytes,
                gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
            )?;
            let total_bytes = self.used_qwords * MATERIAL_HEAP_BLOCK_BYTES;
            device.upload_buffer(&buffer, 0, &self.cpu_bytes[..total_bytes])?;
            self.gpu_buffer = Some(buffer);
            self.gpu_capacity_qwords = next_cap;
            self.buffer_generation = self.buffer_generation.wrapping_add(1).max(1);
            for d in &mut self.qword_dirty {
                *d = false;
            }
            self.dirty_qwords.clear();
            self.last_flush_upload_calls = 1;
            self.last_flush_uploaded_bytes = total_bytes;
            return Ok(Some((
                self.gpu_buffer.as_ref().unwrap().clone(),
                self.buffer_generation,
            )));
        }

        if self.dirty_qwords.is_empty() {
            return Ok(Some((
                self.gpu_buffer.as_ref().unwrap().clone(),
                self.buffer_generation,
            )));
        }

        let buf = self.gpu_buffer.as_ref().expect("material heap allocated");
        self.dirty_qwords.sort_unstable();

        let mut run_start: Option<usize> = None;
        let mut run_end: usize = 0;

        let mut upload_run = |start: usize, end: usize| -> Result<()> {
            let byte_start = start * MATERIAL_HEAP_BLOCK_BYTES;
            let byte_end = (end + 1) * MATERIAL_HEAP_BLOCK_BYTES;
            device.upload_buffer(buf, byte_start as u64, &self.cpu_bytes[byte_start..byte_end])?;
            self.last_flush_upload_calls += 1;
            self.last_flush_uploaded_bytes += byte_end - byte_start;
            Ok(())
        };

        for &q_u32 in &self.dirty_qwords {
            let idx = q_u32 as usize;
            if !self.qword_dirty.get(idx).copied().unwrap_or(false) {
                continue;
            }
            self.qword_dirty[idx] = false;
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
        self.dirty_qwords.clear();
        Ok(Some((buf.clone(), self.buffer_generation)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum MaterialSlotKey {
    HeapBuffer(u64),
    Texture(AssetUid, u64),
    FallbackTexture(u8, u8),
    Sampler(MaterialSamplerDesc),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct MaterialGroupV2Key {
    layout_key: usize,
    slots: Vec<(u32, MaterialSlotKey)>,
}

struct CachedMaterialGroupV2 {
    bindings: gfx::Bindings,
    sort_id: u32,
    _layout: gpu::BindGroupLayout,
}

/// Owns the global `MaterialHeap`, reflection-driven `@group(1)` BindGroup cache, and custom
/// material samplers.
#[derive(Default)]
pub struct MaterialBindGroupCache {
    heap: MaterialHeap,
    heap_gen: u64,
    groups: HashMap<MaterialGroupV2Key, CachedMaterialGroupV2>,
    custom_samplers: HashMap<MaterialSamplerDesc, gfx::Sampler>,
    next_sort_id: u32,
}

impl MaterialBindGroupCache {
    pub fn reset_device(&mut self) {
        self.heap.clear();
        self.heap_gen = 0;
        self.groups.clear();
        self.custom_samplers.clear();
        self.next_sort_id = 0;
    }

    pub fn clear_bind_groups(&mut self) {
        self.groups.clear();
    }

    pub fn clear_heap(&mut self) {
        self.heap.clear();
        self.heap_gen = 0;
        self.groups.clear();
    }

    pub fn heap(&self) -> &MaterialHeap {
        &self.heap
    }

    pub fn heap_mut(&mut self) -> &mut MaterialHeap {
        &mut self.heap
    }

    #[inline]
    pub fn group_cache_len(&self) -> usize {
        self.groups.len()
    }

    /// Evicts `uid` from the global `MaterialHeap`, returning its qword block to the segregated
    /// free-list for O(1) reuse without rebuilding the SSBO.
    pub fn evict_material(&mut self, uid: AssetUid) -> bool {
        self.heap.free(uid)
    }

    /// Removes any cached `@group(1)` BindGroups referencing `tex_uid` and returns their RHI
    /// binding handles so the caller can retire them safely after in-flight frames complete.
    pub fn invalidate_texture_groups(&mut self, tex_uid: AssetUid) -> Vec<gfx::Bindings> {
        self.invalidate_texture_groups_matching(tex_uid, None)
    }

    /// Removes cached `@group(1)` BindGroups referencing an older version of `tex_uid` (keeping
    /// groups already referencing `keep_version`) and returns their RHI binding handles for retirement.
    pub fn invalidate_stale_texture_groups(
        &mut self,
        tex_uid: AssetUid,
        keep_version: u64,
    ) -> Vec<gfx::Bindings> {
        self.invalidate_texture_groups_matching(tex_uid, Some(keep_version))
    }

    fn invalidate_texture_groups_matching(
        &mut self,
        tex_uid: AssetUid,
        keep_version: Option<u64>,
    ) -> Vec<gfx::Bindings> {
        let doomed: Vec<MaterialGroupV2Key> = self
            .groups
            .keys()
            .filter(|k| {
                k.slots.iter().any(|(_, s)| match s {
                    MaterialSlotKey::Texture(t, ver) if *t == tex_uid => {
                        keep_version.is_none_or(|keep| *ver != keep)
                    }
                    _ => false,
                })
            })
            .cloned()
            .collect();
        let mut retired = Vec::with_capacity(doomed.len());
        for key in doomed {
            if let Some(group) = self.groups.remove(&key) {
                retired.push(group.bindings);
            }
        }
        retired
    }

    /// Fetches `uid` (or falls back to built-in `default_material()`) from `AssetStore`.
    pub fn resolve_material_asset(
        store: &AssetStore,
        uid: AssetUid,
    ) -> Result<(AssetUid, u64, Arc<ResolvedMaterialV2>)> {
        if let Some((ver, mat)) = store.get_material_by_uid(uid) {
            return Ok((uid, ver, mat));
        }
        let def = builtin_uids::default_material();
        let (ver, mat) = store
            .get_material_by_uid(def)
            .ok_or_else(|| Error("missing built-in default material".into()))?;
        Ok((def, ver, mat))
    }

    /// Reflection-driven sync of one Material 2.0 instance into the global `MaterialHeap`.
    /// Returns `(resolved_uid, version, asset, qword_offset)`.
    /// Steady frames with unchanged `(layout_hash, version)` skip packing and mark zero qwords dirty.
    pub fn sync_material_v2(
        &mut self,
        store: &AssetStore,
        uid: AssetUid,
        layout: &MaterialLayout,
    ) -> Result<(AssetUid, u64, Arc<ResolvedMaterialV2>, u32)> {
        let (resolved_uid, ver, asset) = Self::resolve_material_asset(store, uid)?;
        let qword_offset = if let Some(existing) = self
            .heap
            .existing_offset_if_fresh(resolved_uid, layout.layout_hash, ver)
        {
            existing
        } else if let Some(prepacked) =
            store.dynamic_packed_bytes(resolved_uid, layout.layout_hash, ver)
        {
            self.heap
                .upsert(resolved_uid, layout.layout_hash, ver, &prepacked)
        } else {
            let packed = layout.pack_material_bytes(&asset.params);
            self.heap
                .upsert(resolved_uid, layout.layout_hash, ver, &packed)
        };
        Ok((resolved_uid, ver, asset, qword_offset))
    }

    /// Allocates or updates a material's heap block directly from packed bytes (used for
    /// transient per-view Volume overrides on `eval_post` custom post-process materials).
    pub fn sync_material_bytes(
        &mut self,
        uid: AssetUid,
        version: u64,
        layout_hash: u64,
        bytes: &[u8],
    ) -> u32 {
        if let Some(existing) = self.heap.existing_offset_if_fresh(uid, layout_hash, version) {
            existing
        } else {
            self.heap.upsert(uid, layout_hash, version, bytes)
        }
    }

    /// Flushes all dirty qwords in the single global `MaterialHeap` in coalesced runs.
    /// Automatically invalidates cached `@group(1)` BindGroups if the backing GPU buffer grew.
    pub fn flush_material_heap(
        &mut self,
        device: &dyn gpu::Device,
    ) -> Result<Option<(gfx::Buffer, u64)>> {
        let flushed = self.heap.flush(device)?;
        if let Some((_, heap_gen)) = &flushed {
            if self.heap_gen != 0 && self.heap_gen != *heap_gen {
                self.groups.clear();
            }
            self.heap_gen = *heap_gen;
        }
        Ok(flushed)
    }

    fn get_or_create_sampler(
        &mut self,
        device: &dyn gpu::Device,
        desc: MaterialSamplerDesc,
    ) -> Result<gfx::Sampler> {
        if let Some(hit) = self.custom_samplers.get(&desc) {
            return Ok(hit.clone());
        }
        let sampler = device.sampler_with(desc.to_gfx_sampler_desc())?;
        self.custom_samplers.insert(desc, sampler.clone());
        Ok(sampler)
    }

    /// 100% reflection-driven `@group(1)` Material BindGroup builder & cache.
    #[allow(clippy::too_many_arguments)]
    pub fn build_group1(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        uid: AssetUid,
        material_layout: &MaterialLayout,
        group1_layout: &gpu::BindGroupLayout,
        group1_bindings: &[Binding],
        empty_bind_group: &gfx::Bindings,
        resolve_texture: impl FnMut(
            AssetUid,
        ) -> Result<Option<(gfx::TextureView, CookedTextureDimension, u64)>>,
        fallback_view_for: impl FnMut(BindingKind, TextureFallback) -> (gfx::TextureView, u8),
    ) -> Result<(gfx::Bindings, u32, u32)> {
        if group1_bindings.is_empty() {
            return Ok((empty_bind_group.clone(), 0, 0));
        }
        let needs_heap = group1_bindings
            .iter()
            .any(|b| matches!(b.kind, BindingKind::Storage { .. } | BindingKind::Uniform));
        let (asset, qword_offset, heap_binding) = if needs_heap {
            let (_resolved_uid, _ver, asset, qword_offset) =
                self.sync_material_v2(store, uid, material_layout)?;
            let (heap_buf, heap_gen) = self
                .flush_material_heap(device)?
                .ok_or_else(|| Error("MaterialHeap not allocated".into()))?;
            (asset, qword_offset, Some((heap_buf, heap_gen)))
        } else {
            let (_resolved_uid, _ver, asset) = Self::resolve_material_asset(store, uid)?;
            (asset, 0u32, None)
        };
        self.build_group1_presynced(
            device,
            &asset,
            qword_offset,
            heap_binding.as_ref(),
            material_layout,
            group1_layout,
            group1_bindings,
            empty_bind_group,
            resolve_texture,
            fallback_view_for,
        )
    }

    /// Reflection-driven `@group(1)` Material BindGroup builder & cache assuming the caller
    /// already synced `asset` into `MaterialHeap` and flushed the heap once for the frame.
    /// Avoids per-draw redundant `sync_material_v2` / `flush_material_heap` calls in Pass 2.
    #[allow(clippy::too_many_arguments)]
    pub fn build_group1_presynced(
        &mut self,
        device: &dyn gpu::Device,
        asset: &ResolvedMaterialV2,
        qword_offset: u32,
        heap_binding: Option<&(gfx::Buffer, u64)>,
        material_layout: &MaterialLayout,
        group1_layout: &gpu::BindGroupLayout,
        group1_bindings: &[Binding],
        empty_bind_group: &gfx::Bindings,
        mut resolve_texture: impl FnMut(
            AssetUid,
        ) -> Result<Option<(gfx::TextureView, CookedTextureDimension, u64)>>,
        mut fallback_view_for: impl FnMut(BindingKind, TextureFallback) -> (gfx::TextureView, u8),
    ) -> Result<(gfx::Bindings, u32, u32)> {
        if group1_bindings.is_empty() {
            return Ok((empty_bind_group.clone(), 0, 0));
        }

        enum ResolvedResource {
            Buffer(gfx::Buffer),
            Texture(gfx::TextureView),
            Sampler(gfx::Sampler),
        }

        let mut slot_keys: Vec<(u32, MaterialSlotKey)> = Vec::with_capacity(group1_bindings.len());
        let mut resolved_entries: Vec<(u32, ResolvedResource)> =
            Vec::with_capacity(group1_bindings.len());

        for b in group1_bindings {
            match b.kind {
                BindingKind::Storage { .. } | BindingKind::Uniform => {
                    let (heap_buf, heap_gen) = heap_binding
                        .ok_or_else(|| Error("MaterialHeap not allocated".into()))?;
                    slot_keys.push((b.binding, MaterialSlotKey::HeapBuffer(*heap_gen)));
                    resolved_entries.push((b.binding, ResolvedResource::Buffer(heap_buf.clone())));
                }
                BindingKind::Texture2D
                | BindingKind::TextureCube
                | BindingKind::Texture2DArray
                | BindingKind::Texture3D
                | BindingKind::DepthTexture2D => {
                    let declared_fb = material_layout
                        .textures
                        .iter()
                        .find(|t| t.name == b.name)
                        .map_or(TextureFallback::ErrorMagenta, |t| t.default_fallback);
                    let bound_uid = asset.textures.get(&b.name).copied().flatten();
                    let expected_dim = match b.kind {
                        BindingKind::TextureCube => Some(CookedTextureDimension::Cube),
                        BindingKind::Texture2DArray => Some(CookedTextureDimension::D2Array),
                        BindingKind::Texture2D => Some(CookedTextureDimension::D2),
                        _ => None,
                    };
                    let mut chosen: Option<(gfx::TextureView, MaterialSlotKey)> = None;
                    if let Some(tex_uid) = bound_uid
                        && let Some((view, dim, ver)) = resolve_texture(tex_uid)?
                    {
                        if expected_dim.is_none_or(|d| dim == d) {
                            chosen = Some((view, MaterialSlotKey::Texture(tex_uid, ver)));
                        } else {
                            log::warn!(
                                "Material texture slot '{}' expects {:?} but asset {} has {:?}; using diagnostic fallback",
                                b.name,
                                b.kind,
                                tex_uid,
                                dim
                            );
                            let (fb_view, tag) =
                                fallback_view_for(b.kind, TextureFallback::ErrorMagenta);
                            chosen = Some((fb_view, MaterialSlotKey::FallbackTexture(tag, 1)));
                        }
                    }
                    let (view, key) = chosen.unwrap_or_else(|| {
                        let (fb_view, tag) = fallback_view_for(b.kind, declared_fb);
                        (fb_view, MaterialSlotKey::FallbackTexture(tag, 0))
                    });
                    slot_keys.push((b.binding, key));
                    resolved_entries.push((b.binding, ResolvedResource::Texture(view)));
                }
                BindingKind::Sampler | BindingKind::ComparisonSampler => {
                    let desc = asset
                        .samplers
                        .get(&b.name)
                        .copied()
                        .or_else(|| {
                            material_layout
                                .samplers
                                .iter()
                                .find(|s| s.name == b.name)
                                .map(|s| s.default_desc)
                        })
                        .unwrap_or_default();
                    let sampler = self.get_or_create_sampler(device, desc)?;
                    slot_keys.push((b.binding, MaterialSlotKey::Sampler(desc)));
                    resolved_entries.push((b.binding, ResolvedResource::Sampler(sampler)));
                }
            }
        }

        let cache_key = MaterialGroupV2Key {
            layout_key: group1_layout.resource_key(),
            slots: slot_keys,
        };
        if let Some(hit) = self.groups.get(&cache_key) {
            return Ok((hit.bindings.clone(), qword_offset, hit.sort_id));
        }

        let gpu_entries: Vec<gpu::BindingEntry<'_>> = resolved_entries
            .iter()
            .map(|(binding, res)| gpu::BindingEntry {
                binding: *binding,
                resource: match res {
                    ResolvedResource::Buffer(buf) => gpu::Binding::Buffer(buf),
                    ResolvedResource::Texture(view) => gpu::Binding::Texture(view),
                    ResolvedResource::Sampler(s) => gpu::Binding::Sampler(s),
                },
            })
            .collect();
        let bindings = device.bind_group(group1_layout, &gpu_entries)?;
        let sort_id = self.next_sort_id;
        self.next_sort_id = self.next_sort_id.wrapping_add(1);
        self.groups.insert(
            cache_key,
            CachedMaterialGroupV2 {
                bindings: bindings.clone(),
                sort_id,
                _layout: group1_layout.clone(),
            },
        );
        Ok((bindings, qword_offset, sort_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::{
        cooked::{CookedPixelFormat, SamplerConfig, TextureAsset, TextureMip},
        material_v2::ParamValue,
        shader::Stage,
        shader_v2::{ParamDeclInput, ParamType, ReflectedTexture, SamplerRef, TextureDim},
    };
    use crate::render::graph::tests::FakeDevice;
    use crate::render::resource::GpuResourceCache;
    use crate::rhi::gpu::Device as _;

    fn sample_custom_layout() -> MaterialLayout {
        MaterialLayout::build(
            &[
                ParamDeclInput {
                    name: "tint".into(),
                    ty: ParamType::Vec4,
                    default_value: ParamValue::Vec4([1.0, 1.0, 1.0, 1.0]),
                },
                ParamDeclInput {
                    name: "roughness".into(),
                    ty: ParamType::F32,
                    default_value: ParamValue::F32(0.5),
                },
            ],
            vec![
                ReflectedTexture {
                    name: "albedo_map".into(),
                    binding: 1,
                    dim: TextureDim::D2,
                    default_fallback: TextureFallback::White,
                    expected_srgb: true,
                    sampler_ref: SamplerRef::default(),
                },
                ReflectedTexture {
                    name: "required_mask".into(),
                    binding: 2,
                    dim: TextureDim::D2,
                    default_fallback: TextureFallback::ErrorMagenta,
                    expected_srgb: false,
                    sampler_ref: SamplerRef::default(),
                },
                ReflectedTexture {
                    name: "terrain_layers".into(),
                    binding: 3,
                    dim: TextureDim::D2Array,
                    default_fallback: TextureFallback::White,
                    expected_srgb: true,
                    sampler_ref: SamplerRef::default(),
                },
            ],
            vec![],
        )
        .unwrap()
    }

    fn layout_with_stride(name_prefix: &str, vec4_count: usize) -> MaterialLayout {
        let decls: Vec<ParamDeclInput> = (0..vec4_count)
            .map(|i| ParamDeclInput {
                name: format!("{name_prefix}_v{i}"),
                ty: ParamType::Vec4,
                default_value: ParamValue::Vec4([i as f32, 0.0, 0.0, 1.0]),
            })
            .collect();
        MaterialLayout::build(&decls, vec![], vec![]).unwrap()
    }

    #[test]
    fn material_heap_packs_multi_layout_recycles_blocks_coalesces_dirty_and_zero_uploads_steady() {
        let device = FakeDevice::default_wgpu_like();
        let store = AssetStore::default();
        let mut cache = GpuResourceCache::default();
        cache.ensure_device(&device).unwrap();

        // Three distinct shader layouts: 48 B (3 qwords), 80 B (5 qwords), 256 B (16 qwords).
        let layout_48 = layout_with_stride("a", 3);
        let layout_80 = layout_with_stride("b", 5);
        let layout_256 = layout_with_stride("c", 16);
        assert_eq!(layout_48.stride_bytes, 48);
        assert_eq!(layout_80.stride_bytes, 80);
        assert_eq!(layout_256.stride_bytes, 256);

        let uid_a = AssetUid::deterministic("test.heap", "a_48");
        let uid_b = AssetUid::deterministic("test.heap", "b_80");
        let uid_c = AssetUid::deterministic("test.heap", "c_256");
        let mut mat_a = ResolvedMaterialV2::default_standard_lit();
        mat_a
            .params
            .insert("a_v0".into(), ParamValue::Vec4([1.0, 0.2, 0.2, 1.0]));
        let mut mat_b = ResolvedMaterialV2::default_standard_lit();
        mat_b
            .params
            .insert("b_v0".into(), ParamValue::Vec4([0.2, 0.8, 0.2, 1.0]));
        let mut mat_c = ResolvedMaterialV2::default_standard_lit();
        mat_c
            .params
            .insert("c_v0".into(), ParamValue::Vec4([0.2, 0.2, 0.9, 1.0]));
        store.upsert_material(uid_a, Arc::new(mat_a.clone()));
        store.upsert_material(uid_b, Arc::new(mat_b.clone()));
        store.upsert_material(uid_c, Arc::new(mat_c.clone()));

        device.clear_buffer_uploads();
        let (_, _, _, off_a) = cache.sync_material_v2(&store, uid_a, &layout_48).unwrap();
        let (_, _, _, off_b) = cache.sync_material_v2(&store, uid_b, &layout_80).unwrap();
        let (_, _, _, off_c) = cache.sync_material_v2(&store, uid_c, &layout_256).unwrap();
        assert_eq!((off_a, off_b, off_c), (0, 3, 8));

        let (buf1, gen1) = cache
            .flush_material_heap(&device)
            .unwrap()
            .expect("heap allocated");
        assert_eq!(cache.material_heap().last_flush_upload_calls, 1);
        assert_eq!(
            cache.material_heap().last_flush_uploaded_bytes,
            48 + 80 + 256
        );
        let heap_buf_count = device
            .created_buffers
            .borrow()
            .iter()
            .filter(|(label, _, _)| label == "FalxMaterialHeap")
            .count();
        assert_eq!(
            heap_buf_count, 1,
            "all layouts must share ONE single MaterialHeap GPU buffer"
        );

        // Steady frame: zero uploads, same buffer & generation.
        device.clear_buffer_uploads();
        assert_eq!(
            cache.sync_material_v2(&store, uid_a, &layout_48).unwrap().3,
            off_a
        );
        assert_eq!(
            cache.sync_material_v2(&store, uid_b, &layout_80).unwrap().3,
            off_b
        );
        assert_eq!(
            cache
                .sync_material_v2(&store, uid_c, &layout_256)
                .unwrap()
                .3,
            off_c
        );
        let (buf2, gen2) = cache
            .flush_material_heap(&device)
            .unwrap()
            .expect("heap exists");
        assert!(buf1.same_resource(&buf2));
        assert_eq!(gen1, gen2);
        assert_eq!(cache.material_heap().last_flush_upload_calls, 0);
        assert!(device.buffer_uploads.borrow().is_empty());

        // Edit contiguous materials A (0..3) and B (3..8): coalesces into 1 tight 32-byte upload!
        mat_a
            .params
            .insert("a_v2".into(), ParamValue::Vec4([9.0, 8.0, 7.0, 6.0]));
        mat_b
            .params
            .insert("b_v0".into(), ParamValue::Vec4([0.5, 0.5, 0.5, 1.0]));
        store.upsert_material(uid_a, Arc::new(mat_a.clone()));
        store.upsert_material(uid_b, Arc::new(mat_b.clone()));
        device.clear_buffer_uploads();
        let _ = cache.sync_material_v2(&store, uid_a, &layout_48).unwrap();
        let _ = cache.sync_material_v2(&store, uid_b, &layout_80).unwrap();
        let _ = cache.sync_material_v2(&store, uid_c, &layout_256).unwrap();
        cache.flush_material_heap(&device).unwrap();
        assert_eq!(cache.material_heap().last_flush_upload_calls, 1);
        assert_eq!(cache.material_heap().last_flush_uploaded_bytes, 32);
        assert_eq!(
            device.buffer_uploads.borrow()[0],
            ("FalxMaterialHeap".into(), 32, 32)
        );

        // Stride-change reallocation: uid_a switches from 48 B (3 qwords) to 80 B (5 qwords).
        let (_, _, _, off_a_switched) = cache.sync_material_v2(&store, uid_a, &layout_80).unwrap();
        assert_eq!(
            off_a_switched, 24,
            "switched stride allocates new 5-qword block"
        );
        assert_eq!(cache.material_heap().free_block_count(3), 1);

        let uid_d = AssetUid::deterministic("test.heap", "d_reused_48");
        store.upsert_material(uid_d, Arc::new(ResolvedMaterialV2::default_standard_lit()));
        let (_, _, _, off_d) = cache.sync_material_v2(&store, uid_d, &layout_48).unwrap();
        assert_eq!(
            off_d, 0,
            "segregated free-list must immediately recycle freed 3-qword block"
        );
        assert_eq!(cache.material_heap().free_block_count(3), 0);

        // Explicit free() + re-insert recycles exact offset without growing used_qwords.
        let used_before = cache.material_heap().used_qwords();
        assert!(cache.material_heap_mut().free(uid_c));
        let uid_e = AssetUid::deterministic("test.heap", "e_reused_256");
        store.upsert_material(uid_e, Arc::new(ResolvedMaterialV2::default_standard_lit()));
        let (_, _, _, off_e) = cache.sync_material_v2(&store, uid_e, &layout_256).unwrap();
        assert_eq!(off_e, off_c);
        assert_eq!(cache.material_heap().used_qwords(), used_before);
    }

    #[test]
    fn dynamic_group1_shares_bind_groups_across_layouts_and_invalidates_on_tex_swap() {
        let device = FakeDevice::default_wgpu_like();
        let store = AssetStore::default();
        let mut cache = GpuResourceCache::default();
        cache.ensure_device(&device).unwrap();

        let layout = sample_custom_layout();
        let layout_other = layout_with_stride("other", 5);
        let group1_bindings = vec![
            Binding {
                name: "material_heap".into(),
                group: 1,
                binding: 0,
                kind: BindingKind::Storage { read_only: true },
                stages: vec![Stage::Vertex, Stage::Fragment],
                minimum_size: Some(16),
                fields: vec![],
            },
            Binding {
                name: "albedo_map".into(),
                group: 1,
                binding: 1,
                kind: BindingKind::Texture2D,
                stages: vec![Stage::Fragment],
                minimum_size: None,
                fields: vec![],
            },
            Binding {
                name: "required_mask".into(),
                group: 1,
                binding: 2,
                kind: BindingKind::Texture2D,
                stages: vec![Stage::Fragment],
                minimum_size: None,
                fields: vec![],
            },
            Binding {
                name: "terrain_layers".into(),
                group: 1,
                binding: 3,
                kind: BindingKind::Texture2DArray,
                stages: vec![Stage::Fragment],
                minimum_size: None,
                fields: vec![],
            },
        ];
        let g1_layout = device
            .bind_group_layout(&[
                gpu::BindingLayoutEntry::new(
                    0,
                    gpu::ShaderStages::VERTEX | gpu::ShaderStages::FRAGMENT,
                    gpu::BindingKind::Storage { read_only: true },
                ),
                gpu::BindingLayoutEntry::new(
                    1,
                    gpu::ShaderStages::FRAGMENT,
                    gpu::BindingKind::Texture2D,
                ),
                gpu::BindingLayoutEntry::new(
                    2,
                    gpu::ShaderStages::FRAGMENT,
                    gpu::BindingKind::Texture2D,
                ),
                gpu::BindingLayoutEntry::new(
                    3,
                    gpu::ShaderStages::FRAGMENT,
                    gpu::BindingKind::Texture2DArray,
                ),
            ])
            .unwrap();
        let g1_heap_only_bindings = vec![group1_bindings[0].clone()];
        let g1_heap_only_layout = device
            .bind_group_layout(&[gpu::BindingLayoutEntry::new(
                0,
                gpu::ShaderStages::VERTEX | gpu::ShaderStages::FRAGMENT,
                gpu::BindingKind::Storage { read_only: true },
            )])
            .unwrap();

        let make_tex = |rgba: [u8; 4]| {
            Arc::new(TextureAsset {
                dimension: CookedTextureDimension::D2,
                format: CookedPixelFormat::Rgba8UnormSrgb,
                width: 1,
                height: 1,
                layers: 1,
                mips: vec![TextureMip {
                    width: 1,
                    height: 1,
                    data: rgba.to_vec(),
                }],
                sampler: SamplerConfig::default(),
            })
        };
        let tex_uid = AssetUid::deterministic("test.g1v2", "albedo");
        store.upsert_texture(tex_uid, make_tex([255, 0, 0, 255]));

        let uid_a = AssetUid::deterministic("test.g1v2", "mat_a");
        let uid_b = AssetUid::deterministic("test.g1v2", "mat_b");
        let uid_c = AssetUid::deterministic("test.g1v2", "mat_c");
        let mut mat_a = ResolvedMaterialV2::default_standard_lit();
        mat_a.textures.insert("albedo_map".into(), Some(tex_uid));
        let mut mat_b = ResolvedMaterialV2::default_standard_lit();
        mat_b.textures.insert("albedo_map".into(), Some(tex_uid));
        mat_b
            .params
            .insert("roughness".into(), ParamValue::F32(0.9));
        store.upsert_material(uid_a, Arc::new(mat_a));
        store.upsert_material(uid_b, Arc::new(mat_b));
        store.upsert_material(uid_c, Arc::new(ResolvedMaterialV2::default_standard_lit()));

        // Different params + identical textures share ONE @group(1) BindGroup & sort_id!
        let (ga, slot_a, sort_a) = cache
            .material_v2_group(&device, &store, uid_a, &layout, &g1_layout, &group1_bindings)
            .unwrap();
        let (gb, slot_b, sort_b) = cache
            .material_v2_group(&device, &store, uid_b, &layout, &g1_layout, &group1_bindings)
            .unwrap();
        assert!(ga.same_resource(&gb));
        assert_eq!(sort_a, sort_b);
        assert_ne!(slot_a, slot_b);

        // Two DIFFERENT shader layouts (32 B vs 80 B) sharing the same heap-only BindGroupLayout
        // share ONE @group(1) BindGroup backed by the single MaterialHeap!
        let (gh1, _, sort_h1) = cache
            .material_v2_group(
                &device,
                &store,
                uid_a,
                &layout,
                &g1_heap_only_layout,
                &g1_heap_only_bindings,
            )
            .unwrap();
        let (gh2, _, sort_h2) = cache
            .material_v2_group(
                &device,
                &store,
                uid_c,
                &layout_other,
                &g1_heap_only_layout,
                &g1_heap_only_bindings,
            )
            .unwrap();
        assert!(gh1.same_resource(&gh2));
        assert_eq!(sort_h1, sort_h2);

        // Hot-swapping texture invalidates BindGroup via monotonic version AND evicts stale groups.
        let cached_before_swap = cache.material_group_cache_len();
        store.upsert_texture(tex_uid, make_tex([0, 255, 0, 255]));
        let (ga2, _, _) = cache
            .material_v2_group(&device, &store, uid_a, &layout, &g1_layout, &group1_bindings)
            .unwrap();
        assert!(!ga.same_resource(&ga2));
        assert_eq!(
            cache.material_group_cache_len(),
            cached_before_swap,
            "hot-swapping texture must evict stale BindGroup entries instead of leaking them"
        );
    }
}
