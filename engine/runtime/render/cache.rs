use crate::fileloader::{
    cooked::{
        CookedPixelFormat, CookedTextureDimension, FilterMode, IblAsset, MeshAsset,
        ResolvedMaterialV2, SamplerConfig, SubMesh, TextureAssetRef, WrapMode,
    },
    material_v2::MaterialSamplerDesc,
    shader::{Binding, BindingKind},
    shader_v2::{MaterialLayout, TextureFallback},
    uid::{AssetUid, builtin_uids},
};
use crate::foundation::{Error, Result, log};
use crate::rhi::{gfx, gpu};
use crate::scene::{AssetHandle, AssetStore};
use std::collections::HashMap;
use std::sync::Arc;

// Match the ownership of the underlying RHI buffer handles.
#[cfg(target_arch = "wasm32")]
pub(crate) type SharedGpuMesh = std::rc::Rc<GpuMesh>;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type SharedGpuMesh = std::sync::Arc<GpuMesh>;

#[derive(Clone)]
pub struct GpuMesh {
    pub(crate) weights: Option<(gfx::Buffer, usize, u64)>,
    pub version: u64,
    pub vertex_buffer: gfx::Buffer,
    /// Optional previous-frame skinned vertex buffer bound to Slot 2 in `velocity_skinned_opaque`.
    pub prev_vertex_buffer: Option<gfx::Buffer>,
    pub vertex_bytes: u64,
    pub index_buffer: gfx::Buffer,
    pub index_bytes: u64,
    pub submeshes: Vec<SubMesh>,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
}

pub struct GpuTexture {
    pub version: u64,
    pub dimension: CookedTextureDimension,
    pub texture: gfx::Texture,
    pub view: gfx::TextureView,
    pub sampler: gfx::Sampler,
    pub format: gfx::Format,
}

pub struct GpuIbl {
    pub version: u64,
    pub skybox_view: gfx::TextureView,
    pub irradiance_view: gfx::TextureView,
    pub prefilter_view: gfx::TextureView,
    pub prefilter_max_mip: f32,
    pub brdf_lut_view: gfx::TextureView,
    pub sampler: gfx::Sampler,
    _textures: Vec<gfx::Texture>,
}

const INITIAL_MATERIAL_POOL_SLOTS: usize = 32;

/// SRP Batcher 2.0 persistent per-`MaterialLayout` GPU storage buffer pool.
///
/// Each distinct reflected `MaterialLayout::layout_hash` owns one dynamic-stride SSBO (`stride_bytes`,
/// 16-byte aligned). Materials with unchanged bytes perform **zero** GPU uploads on steady frames;
/// modified slots coalesce contiguous dirty runs into minimal `device.upload_buffer` calls.
pub struct MaterialLayoutPool {
    pub layout_hash: u64,
    pub stride_bytes: usize,
    uid_to_slot: HashMap<AssetUid, u32>,
    slot_versions: Vec<u64>,
    slot_count: usize,
    cpu_bytes: Vec<u8>,
    slot_dirty: Vec<bool>,
    dirty_slots: Vec<u32>,
    gpu_buffer: Option<gfx::Buffer>,
    gpu_capacity_slots: usize,
    buffer_generation: u64,
    pub last_flush_upload_calls: usize,
    pub last_flush_uploaded_bytes: usize,
}

impl MaterialLayoutPool {
    pub fn new(layout_hash: u64, stride_bytes: usize) -> Self {
        let stride = stride_bytes.max(16);
        Self {
            layout_hash,
            stride_bytes: stride,
            uid_to_slot: HashMap::new(),
            slot_versions: Vec::new(),
            slot_count: 0,
            cpu_bytes: Vec::new(),
            slot_dirty: Vec::new(),
            dirty_slots: Vec::new(),
            gpu_buffer: None,
            gpu_capacity_slots: 0,
            buffer_generation: 0,
            last_flush_upload_calls: 0,
            last_flush_uploaded_bytes: 0,
        }
    }

    pub fn clear(&mut self) {
        self.uid_to_slot.clear();
        self.slot_versions.clear();
        self.slot_count = 0;
        self.cpu_bytes.clear();
        self.slot_dirty.clear();
        self.dirty_slots.clear();
        self.gpu_buffer = None;
        self.gpu_capacity_slots = 0;
        self.buffer_generation = self.buffer_generation.wrapping_add(1);
        self.last_flush_upload_calls = 0;
        self.last_flush_uploaded_bytes = 0;
    }

    /// Returns an existing slot immediately when `version` matches the resident version.
    #[inline]
    pub fn existing_slot_if_fresh(&self, uid: AssetUid, version: u64) -> Option<u32> {
        let &slot = self.uid_to_slot.get(&uid)?;
        (self.slot_versions.get(slot as usize).copied() == Some(version)).then_some(slot)
    }

    /// Inserts or updates `uid` with reflection-packed `bytes` (`bytes.len() == self.stride_bytes`).
    pub fn upsert(&mut self, uid: AssetUid, version: u64, bytes: &[u8]) -> u32 {
        debug_assert_eq!(bytes.len(), self.stride_bytes);
        let (slot, is_new) = if let Some(&existing) = self.uid_to_slot.get(&uid) {
            (existing, false)
        } else {
            let next = self.slot_count as u32;
            self.slot_count += 1;
            self.cpu_bytes.resize(self.cpu_bytes.len() + self.stride_bytes, 0);
            self.slot_dirty.push(false);
            self.slot_versions.push(0);
            self.uid_to_slot.insert(uid, next);
            (next, true)
        };
        let idx = slot as usize;
        self.slot_versions[idx] = version;
        let byte_start = idx * self.stride_bytes;
        let byte_end = byte_start + self.stride_bytes;
        if is_new || self.cpu_bytes[byte_start..byte_end] != bytes[..] {
            self.cpu_bytes[byte_start..byte_end].copy_from_slice(bytes);
            if !self.slot_dirty[idx] {
                self.slot_dirty[idx] = true;
                self.dirty_slots.push(slot);
            }
        }
        slot
    }

    /// Allocates/grows the SSBO if needed and uploads strictly coalesced contiguous dirty slot runs.
    pub fn flush(&mut self, device: &dyn gpu::Device) -> Result<Option<(gfx::Buffer, u64)>> {
        self.last_flush_upload_calls = 0;
        self.last_flush_uploaded_bytes = 0;

        if self.slot_count == 0 {
            self.dirty_slots.clear();
            return Ok(self
                .gpu_buffer
                .as_ref()
                .map(|b| (b.clone(), self.buffer_generation)));
        }

        let stride = self.stride_bytes as u64;
        let max_bytes = device.capabilities().max_buffer_size;
        let needed_bytes = (self.slot_count as u64)
            .checked_mul(stride)
            .ok_or_else(|| Error("MaterialLayoutPool byte overflow".into()))?;
        if needed_bytes > max_bytes {
            return Err(Error(
                "MaterialLayoutPool exceeds device max_buffer_size".into(),
            ));
        }

        let need_alloc = self.gpu_buffer.is_none() || self.gpu_capacity_slots < self.slot_count;
        if need_alloc {
            let max_slots = (max_bytes / stride) as usize;
            let mut next_cap = self.gpu_capacity_slots.max(INITIAL_MATERIAL_POOL_SLOTS);
            while next_cap < self.slot_count {
                next_cap = next_cap.saturating_mul(2);
            }
            next_cap = next_cap.min(max_slots).max(self.slot_count);
            let alloc_bytes = (next_cap as u64) * stride;
            let buffer = device.labeled_buffer(
                "FalxMaterialPool",
                alloc_bytes,
                gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
            )?;
            let total_bytes = self.slot_count * self.stride_bytes;
            device.upload_buffer(&buffer, 0, &self.cpu_bytes[..total_bytes])?;
            self.gpu_buffer = Some(buffer);
            self.gpu_capacity_slots = next_cap;
            self.buffer_generation = self.buffer_generation.wrapping_add(1).max(1);
            for d in &mut self.slot_dirty {
                *d = false;
            }
            self.dirty_slots.clear();
            self.last_flush_upload_calls = 1;
            self.last_flush_uploaded_bytes = total_bytes;
            return Ok(Some((
                self.gpu_buffer.as_ref().unwrap().clone(),
                self.buffer_generation,
            )));
        }

        if self.dirty_slots.is_empty() {
            return Ok(Some((
                self.gpu_buffer.as_ref().unwrap().clone(),
                self.buffer_generation,
            )));
        }

        let buf = self.gpu_buffer.as_ref().expect("material pool allocated");
        self.dirty_slots.sort_unstable();

        let mut run_start: Option<usize> = None;
        let mut run_end: usize = 0;

        let mut upload_run = |start: usize, end: usize| -> Result<()> {
            let byte_start = start * self.stride_bytes;
            let byte_end = (end + 1) * self.stride_bytes;
            device.upload_buffer(buf, byte_start as u64, &self.cpu_bytes[byte_start..byte_end])?;
            self.last_flush_upload_calls += 1;
            self.last_flush_uploaded_bytes += byte_end - byte_start;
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
        Ok(Some((buf.clone(), self.buffer_generation)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum MaterialSlotKey {
    PoolBuffer(u64, u64),
    Texture(AssetUid, u64),
    FallbackTexture(u8, u8),
    Sampler(MaterialSamplerDesc),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct MaterialGroupV2Key {
    layout_key: usize,
    layout_hash: u64,
    slots: Vec<(u32, MaterialSlotKey)>,
}

struct CachedMaterialGroupV2 {
    bindings: gfx::Bindings,
    sort_id: u32,
    _layout: gpu::BindGroupLayout,
}

pub struct FallbackGpuResources {
    pub empty_tiles: gfx::Buffer,
    pub empty_layout: gpu::BindGroupLayout,
    pub empty_bind_group: gfx::Bindings,
    pub white_view: gfx::TextureView,
    pub flat_normal_view: gfx::TextureView,
    pub black_view: gfx::TextureView,
    pub orm_view: gfx::TextureView,
    pub error_magenta_view: gfx::TextureView,
    pub neutral_cube_view: gfx::TextureView,
    pub white_array_view: gfx::TextureView,
    pub white_3d_view: gfx::TextureView,
    /// Engine static sampler `@group(0) @binding(13)` (`sampler_linear_repeat`).
    pub linear_sampler: gfx::Sampler,
    /// Engine static sampler `@group(0) @binding(14)` (`sampler_linear_clamp`).
    pub clamp_sampler: gfx::Sampler,
    /// Engine static sampler `@group(0) @binding(15)` (`sampler_nearest_clamp`).
    pub nearest_clamp_sampler: gfx::Sampler,
    /// Engine static sampler `@group(0) @binding(16)` (`sampler_aniso_repeat`).
    pub aniso_repeat_sampler: gfx::Sampler,
    pub shadow_sampler: gfx::Sampler,
    _textures: Vec<gfx::Texture>,
}

/// Persistent GPU resource cache keyed by indirect handle `AssetUid` + monotonic asset version.
/// Hot-swapping an asset inside `AssetStore` automatically updates the cached GPU object on the
/// next draw without dirtying any scene entity or `RenderProxy`.
#[derive(Default)]
pub struct GpuResourceCache {
    pub(crate) skinning: super::skinning::SkinCache,
    device_id: Option<gfx::DeviceId>,
    meshes: HashMap<AssetUid, SharedGpuMesh>,
    textures: HashMap<AssetUid, GpuTexture>,
    ibls: HashMap<AssetUid, GpuIbl>,
    material_pools: HashMap<u64, MaterialLayoutPool>,
    material_pool_gens: HashMap<u64, u64>,
    material_groups_v2: HashMap<MaterialGroupV2Key, CachedMaterialGroupV2>,
    custom_samplers: HashMap<MaterialSamplerDesc, gfx::Sampler>,
    next_material_group_sort_id: u32,
    fallbacks: Option<FallbackGpuResources>,
    pub release_cpu_textures_after_upload: bool,
}

impl GpuResourceCache {
    pub fn ensure_device(&mut self, device: &dyn gpu::Device) -> Result<()> {
        if self.device_id != Some(device.id()) {
            self.meshes.clear();
            self.skinning = Default::default();
            self.textures.clear();
            self.ibls.clear();
            self.material_pools.clear();
            self.material_pool_gens.clear();
            self.material_groups_v2.clear();
            self.custom_samplers.clear();
            self.next_material_group_sort_id = 0;
            self.fallbacks = Some(create_fallbacks(device)?);
            self.device_id = Some(device.id());
        }
        Ok(())
    }

    /// Clears all cached `@group(1)` material BindGroups. Must be called on `reset_shaders()`
    /// so old `BindGroupLayout` references are dropped cleanly.
    pub fn clear_material_bind_groups(&mut self) {
        self.material_groups_v2.clear();
    }

    /// Clears material SSBO pools (e.g. when a shader's `MaterialLayout` changes on hot reload).
    pub fn clear_material_pools(&mut self) {
        self.material_pools.clear();
        self.material_pool_gens.clear();
        self.material_groups_v2.clear();
    }

    pub fn material_pool(&self, layout_hash: u64) -> Option<&MaterialLayoutPool> {
        self.material_pools.get(&layout_hash)
    }

    #[inline]
    pub fn material_group_cache_len(&self) -> usize {
        self.material_groups_v2.len()
    }

    pub fn fallbacks(&self) -> &FallbackGpuResources {
        self.fallbacks.as_ref().expect("ensure_device called")
    }

    pub fn mesh(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        handle: AssetHandle<MeshAsset>,
    ) -> Result<&GpuMesh> {
        self.shared_mesh(device, store, handle).map(AsRef::as_ref)
    }

    /// Returns the GPU mesh if its `MeshAsset` is resident in `AssetStore`, or `Ok(None)`
    /// while the mesh is still streaming in asynchronously (no fallback cube upload).
    pub(crate) fn try_shared_mesh(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        handle: AssetHandle<MeshAsset>,
    ) -> Result<Option<&SharedGpuMesh>> {
        let Some((ver, asset)) = store.get_mesh(handle) else {
            return Ok(None);
        };
        let uid = handle.uid;
        let needs_upload = self.meshes.get(&uid).is_none_or(|g| g.version != ver);
        if needs_upload {
            let gpu_mesh = upload_mesh(device, ver, &asset)?;
            self.meshes.insert(uid, SharedGpuMesh::new(gpu_mesh));
        }
        Ok(self.meshes.get(&uid))
    }

    pub(crate) fn shared_mesh(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        handle: AssetHandle<MeshAsset>,
    ) -> Result<&SharedGpuMesh> {
        let (uid, ver, asset) = match store.get_mesh(handle) {
            Some((v, a)) => (handle.uid, v, a),
            None => {
                let fb = store.mesh_handle(builtin_uids::cube_mesh());
                let (v, a) = store
                    .get_mesh(fb)
                    .ok_or_else(|| Error("missing fallback cube mesh".into()))?;
                (fb.uid, v, a)
            }
        };
        let needs_upload = self.meshes.get(&uid).is_none_or(|g| g.version != ver);
        if needs_upload {
            let gpu_mesh = upload_mesh(device, ver, &asset)?;
            self.meshes.insert(uid, SharedGpuMesh::new(gpu_mesh));
        }
        Ok(&self.meshes[&uid])
    }

    pub fn texture_by_uid(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        uid: AssetUid,
    ) -> Result<Option<&GpuTexture>> {
        let Some(ver) = store.texture_version(uid) else {
            return Ok(None);
        };
        let needs_upload = self.textures.get(&uid).is_none_or(|g| g.version != ver);
        if needs_upload {
            let Some((cur_ver, asset)) = store.get_texture_by_uid(uid) else {
                return Ok(self.textures.get(&uid));
            };
            let gpu_tex = upload_texture(device, cur_ver, &asset.as_borrowed())?;
            self.textures.insert(uid, gpu_tex);
            if self.release_cpu_textures_after_upload {
                store.release_texture_payload(uid, cur_ver);
            }
        }
        Ok(self.textures.get(&uid))
    }

    /// Uploads a borrowed decoded texture directly to the GPU without storing a CPU copy in `AssetStore`.
    pub fn upload_texture_ref(
        &mut self,
        device: &dyn gpu::Device,
        uid: AssetUid,
        version: u64,
        asset: &TextureAssetRef<'_>,
    ) -> Result<()> {
        self.ensure_device(device)?;
        let gpu_tex = upload_texture(device, version, asset)?;
        self.textures.insert(uid, gpu_tex);
        Ok(())
    }

    pub fn ibl(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        handle: AssetHandle<IblAsset>,
    ) -> Result<Option<&GpuIbl>> {
        let Some(ver) = store.ibl_version(handle) else {
            return Ok(None);
        };
        let uid = handle.uid;
        let needs_upload = self.ibls.get(&uid).is_none_or(|g| g.version != ver);
        if needs_upload {
            let Some((cur_ver, asset)) = store.get_ibl(handle) else {
                return Ok(self.ibls.get(&uid));
            };
            let gpu_ibl = upload_ibl(device, cur_ver, &asset)?;
            self.ibls.insert(uid, gpu_ibl);
            if self.release_cpu_textures_after_upload {
                store.release_ibl_payload(uid, cur_ver);
            }
        }
        Ok(self.ibls.get(&uid))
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

    /// Reflection-driven sync of one Material 2.0 instance into its `MaterialLayoutPool`.
    /// Steady frames with unchanged versions skip packing and mark zero slots dirty.
    pub fn sync_material_v2(
        &mut self,
        store: &AssetStore,
        uid: AssetUid,
        layout: &MaterialLayout,
    ) -> Result<(AssetUid, u64, Arc<ResolvedMaterialV2>, u32)> {
        let (resolved_uid, ver, asset) = Self::resolve_material_asset(store, uid)?;
        let pool = self
            .material_pools
            .entry(layout.layout_hash)
            .or_insert_with(|| {
                MaterialLayoutPool::new(layout.layout_hash, layout.stride_bytes as usize)
            });
        let slot = if let Some(existing) = pool.existing_slot_if_fresh(resolved_uid, ver) {
            existing
        } else {
            let packed = layout.pack_material_bytes(&asset.params);
            pool.upsert(resolved_uid, ver, &packed)
        };
        Ok((resolved_uid, ver, asset, slot))
    }

    /// Flushes dirty slots in `layout_hash`'s `MaterialLayoutPool`.
    pub fn flush_material_pool(
        &mut self,
        device: &dyn gpu::Device,
        layout_hash: u64,
    ) -> Result<Option<(gfx::Buffer, u64)>> {
        let Some(pool) = self.material_pools.get_mut(&layout_hash) else {
            return Ok(None);
        };
        let flushed = pool.flush(device)?;
        if let Some((_, pool_gen)) = &flushed {
            let prev = self.material_pool_gens.insert(layout_hash, *pool_gen);
            if prev.is_some_and(|old| old != *pool_gen) {
                self.material_groups_v2
                    .retain(|k, _| k.layout_hash != layout_hash);
            }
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

    fn fallback_view_for(&self, kind: BindingKind, fb_kind: TextureFallback) -> (gfx::TextureView, u8) {
        let fb = self.fallbacks();
        match kind {
            BindingKind::TextureCube => (fb.neutral_cube_view.clone(), 10),
            BindingKind::Texture2DArray => (fb.white_array_view.clone(), 11),
            BindingKind::Texture3D => (fb.white_3d_view.clone(), 12),
            _ => match fb_kind {
                TextureFallback::White => (fb.white_view.clone(), 0),
                TextureFallback::Black => (fb.black_view.clone(), 1),
                TextureFallback::FlatNormal => (fb.flat_normal_view.clone(), 2),
                TextureFallback::Orm => (fb.orm_view.clone(), 3),
                TextureFallback::ErrorMagenta => (fb.error_magenta_view.clone(), 4),
            },
        }
    }

    /// 100% reflection-driven `@group(1)` Material BindGroup builder & cache.
    ///
    /// - `@binding(0)` (`materials` SSBO) binds the per-`layout_hash` `MaterialLayoutPool`.
    /// - Reflected textures (`Texture2D`, `TextureCube`, `Texture2DArray`, `Texture3D`) bind the
    ///   material's assigned texture or the shader's declared `TextureFallback` (`white`/`black`/
    ///   `flat_normal`/`orm`/`error_magenta`) with dimension verification — ZERO silent `views[0]`
    ///   fallback!
    /// - Reflected custom samplers bind from `mat.samplers` or `ReflectedSampler::default_desc`.
    /// - Materials sharing identical `(pool_gen, texture_versions, custom_samplers)` share ONE
    ///   BindGroup and `sort_id`, indexing their uniforms via `DrawInstance.material_index`.
    #[allow(clippy::too_many_arguments)]
    pub fn material_v2_group(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        uid: AssetUid,
        material_layout: &MaterialLayout,
        group1_layout: &gpu::BindGroupLayout,
        group1_bindings: &[Binding],
    ) -> Result<(gfx::Bindings, u32, u32)> {
        if group1_bindings.is_empty() {
            return Ok((self.fallbacks().empty_bind_group.clone(), 0, 0));
        }
        let (_resolved_uid, _ver, asset, storage_slot) =
            self.sync_material_v2(store, uid, material_layout)?;
        let (pool_buf, pool_gen) = self
            .flush_material_pool(device, material_layout.layout_hash)?
            .ok_or_else(|| Error("MaterialLayoutPool not allocated".into()))?;

        // Resolve every reflected binding slot into a typed resource + deterministic cache key.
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
                    slot_keys.push((
                        b.binding,
                        MaterialSlotKey::PoolBuffer(material_layout.layout_hash, pool_gen),
                    ));
                    resolved_entries.push((b.binding, ResolvedResource::Buffer(pool_buf.clone())));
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
                        && let Some(gpu_tex) = self.texture_by_uid(device, store, tex_uid)?
                    {
                        if expected_dim.is_none_or(|d| gpu_tex.dimension == d) {
                            chosen = Some((
                                gpu_tex.view.clone(),
                                MaterialSlotKey::Texture(tex_uid, gpu_tex.version),
                            ));
                        } else {
                            log::warn!(
                                "Material texture slot '{}' expects {:?} but asset {} has {:?}; using diagnostic fallback",
                                b.name,
                                b.kind,
                                tex_uid,
                                gpu_tex.dimension
                            );
                            let (fb_view, tag) =
                                self.fallback_view_for(b.kind, TextureFallback::ErrorMagenta);
                            chosen = Some((fb_view, MaterialSlotKey::FallbackTexture(tag, 1)));
                        }
                    }
                    let (view, key) = chosen.unwrap_or_else(|| {
                        let (fb_view, tag) = self.fallback_view_for(b.kind, declared_fb);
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
            layout_hash: material_layout.layout_hash,
            slots: slot_keys,
        };
        if let Some(hit) = self.material_groups_v2.get(&cache_key) {
            return Ok((hit.bindings.clone(), storage_slot, hit.sort_id));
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
        let sort_id = self.next_material_group_sort_id;
        self.next_material_group_sort_id = self.next_material_group_sort_id.wrapping_add(1);
        self.material_groups_v2.insert(
            cache_key,
            CachedMaterialGroupV2 {
                bindings: bindings.clone(),
                sort_id,
                _layout: group1_layout.clone(),
            },
        );
        Ok((bindings, storage_slot, sort_id))
    }
}

fn create_fallbacks(device: &dyn gpu::Device) -> Result<FallbackGpuResources> {
    let make_2d = |rgba: [u8; 4], fmt: gfx::Format| -> Result<(gfx::Texture, gfx::TextureView)> {
        let tex = device.texture(gpu::TextureDesc {
            size: [1, 1, 1],
            dimension: gfx::Dimension::D2,
            format: fmt,
            usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
            mip_levels: 1,
            samples: 1,
        })?;
        device.upload_texture(&tex, &rgba)?;
        let view = device.view(&tex)?;
        Ok((tex, view))
    };
    let (white_t, white_view) = make_2d([255, 255, 255, 255], gfx::Format::Rgba8Srgb)?;
    let (norm_t, flat_normal_view) = make_2d([128, 128, 255, 255], gfx::Format::Rgba8)?;
    let (black_t, black_view) = make_2d([0, 0, 0, 255], gfx::Format::Rgba8)?;
    let (orm_t, orm_view) = make_2d([255, 128, 0, 255], gfx::Format::Rgba8)?;

    // 2x2 Magenta/Black checkerboard diagnostic texture for `TextureFallback::ErrorMagenta`.
    let err_tex = device.texture(gpu::TextureDesc {
        size: [2, 2, 1],
        dimension: gfx::Dimension::D2,
        format: gfx::Format::Rgba8Srgb,
        usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
        mip_levels: 1,
        samples: 1,
    })?;
    let checker: [u8; 16] = [
        255, 0, 255, 255, 16, 0, 16, 255, 16, 0, 16, 255, 255, 0, 255, 255,
    ];
    device.upload_texture(&err_tex, &checker)?;
    let error_magenta_view = device.view(&err_tex)?;

    let cube_tex = device.texture(gpu::TextureDesc {
        size: [1, 1, 6],
        dimension: gfx::Dimension::Cube,
        format: gfx::Format::Rgba16Float,
        usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
        mip_levels: 1,
        samples: 1,
    })?;
    let zero_f16 = [0_u8; 8];
    for layer in 0..6 {
        device.upload_texture_mip(&cube_tex, 0, layer, 1, 1, &zero_f16)?;
    }
    let neutral_cube_view = device.view_as(
        &cube_tex,
        gpu::ViewDesc {
            dimension: Some(gpu::ViewDimension::Cube),
            layer_count: Some(6),
            ..Default::default()
        },
    )?;

    let array_tex = device.texture(gpu::TextureDesc {
        size: [1, 1, 1],
        dimension: gfx::Dimension::D2Array,
        format: gfx::Format::Rgba8Srgb,
        usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
        mip_levels: 1,
        samples: 1,
    })?;
    device.upload_texture_mip(&array_tex, 0, 0, 1, 1, &[255, 255, 255, 255])?;
    let white_array_view = device.view_as(
        &array_tex,
        gpu::ViewDesc {
            dimension: Some(gpu::ViewDimension::D2Array),
            layer_count: Some(1),
            ..Default::default()
        },
    )?;

    let vol_tex = device.texture(gpu::TextureDesc {
        size: [1, 1, 1],
        dimension: gfx::Dimension::D3,
        format: gfx::Format::Rgba8,
        usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
        mip_levels: 1,
        samples: 1,
    })?;
    device.upload_texture(&vol_tex, &[255, 255, 255, 255])?;
    let white_3d_view = device.view_as(
        &vol_tex,
        gpu::ViewDesc {
            dimension: Some(gpu::ViewDimension::D3),
            ..Default::default()
        },
    )?;

    let linear_sampler = device.sampler_with(gfx::SamplerDesc::default())?;
    let clamp_sampler = device.sampler_with(gfx::SamplerDesc {
        address_u: gfx::AddressMode::ClampToEdge,
        address_v: gfx::AddressMode::ClampToEdge,
        address_w: gfx::AddressMode::ClampToEdge,
        mag_filter: gfx::FilterMode::Linear,
        min_filter: gfx::FilterMode::Linear,
        mipmap_filter: gfx::FilterMode::Linear,
        anisotropy: 1,
        compare: None,
    })?;
    let nearest_clamp_sampler = device.sampler_with(gfx::SamplerDesc {
        address_u: gfx::AddressMode::ClampToEdge,
        address_v: gfx::AddressMode::ClampToEdge,
        address_w: gfx::AddressMode::ClampToEdge,
        mag_filter: gfx::FilterMode::Nearest,
        min_filter: gfx::FilterMode::Nearest,
        mipmap_filter: gfx::FilterMode::Nearest,
        anisotropy: 1,
        compare: None,
    })?;
    let aniso_repeat_sampler = device.sampler_with(gfx::SamplerDesc {
        address_u: gfx::AddressMode::Repeat,
        address_v: gfx::AddressMode::Repeat,
        address_w: gfx::AddressMode::ClampToEdge,
        mag_filter: gfx::FilterMode::Linear,
        min_filter: gfx::FilterMode::Linear,
        mipmap_filter: gfx::FilterMode::Linear,
        anisotropy: if cfg!(target_os = "android") { 4 } else { 8 },
        compare: None,
    })?;
    let shadow_sampler = device.sampler_with(gfx::SamplerDesc {
        address_u: gfx::AddressMode::ClampToEdge,
        address_v: gfx::AddressMode::ClampToEdge,
        address_w: gfx::AddressMode::ClampToEdge,
        mag_filter: gfx::FilterMode::Linear,
        min_filter: gfx::FilterMode::Linear,
        mipmap_filter: gfx::FilterMode::Nearest,
        anisotropy: 1,
        compare: Some(gfx::DepthCompare::LessEqual),
    })?;

    let empty_layout = device.bind_group_layout(&[])?;
    let empty_bind_group = device.bind_group(&empty_layout, &[])?;

    Ok(FallbackGpuResources {
        empty_tiles: device.buffer(
            16,
            gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
        )?,
        empty_layout,
        empty_bind_group,
        white_view,
        flat_normal_view,
        black_view,
        orm_view,
        error_magenta_view,
        neutral_cube_view,
        white_array_view,
        white_3d_view,
        linear_sampler,
        clamp_sampler,
        nearest_clamp_sampler,
        aniso_repeat_sampler,
        shadow_sampler,
        _textures: vec![
            white_t, norm_t, black_t, orm_t, err_tex, cube_tex, array_tex, vol_tex,
        ],
    })
}

fn upload_mesh(device: &dyn gpu::Device, version: u64, asset: &MeshAsset) -> Result<GpuMesh> {
    let mut vbytes =
        Vec::with_capacity(asset.vertices.len() * crate::fileloader::cooked::MeshVertex::STRIDE);
    for v in &asset.vertices {
        v.write_bytes(&mut vbytes);
    }
    let ibytes: Vec<u8> = asset.indices.iter().flat_map(|i| i.to_le_bytes()).collect();
    let mut usage = gpu::BufferUsage::VERTEX | gpu::BufferUsage::COPY_DST;
    let mut weights = None;
    if let Some(binding) = asset.binding.as_deref().filter(|v| !v.weights.is_empty()) {
        usage |= gpu::BufferUsage::STORAGE;
        let mut bytes = Vec::with_capacity(binding.weights.len() * 32);
        let mut limit = 0;
        for w in &binding.weights {
            for j in w.joints {
                limit = limit.max(j as usize);
                bytes.extend(j.to_le_bytes());
            }
            for x in w.weights {
                bytes.extend(x.to_le_bytes());
            }
        }
        let buffer = device.buffer(
            bytes.len() as u64,
            gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
        )?;
        device.upload_buffer(&buffer, 0, &bytes)?;
        weights = Some((buffer, limit, bytes.len() as u64));
    }
    let vertex_buffer = device.buffer(vbytes.len() as u64, usage)?;
    device.upload_buffer(&vertex_buffer, 0, &vbytes)?;
    let index_buffer = device.buffer(
        ibytes.len() as u64,
        gpu::BufferUsage::INDEX | gpu::BufferUsage::COPY_DST,
    )?;
    device.upload_buffer(&index_buffer, 0, &ibytes)?;
    Ok(GpuMesh {
        weights,
        version,
        vertex_buffer,
        prev_vertex_buffer: None,
        vertex_bytes: vbytes.len() as u64,
        index_buffer,
        index_bytes: ibytes.len() as u64,
        submeshes: asset.submeshes.clone(),
        aabb_min: asset.aabb_min,
        aabb_max: asset.aabb_max,
    })
}

fn upload_texture(
    device: &dyn gpu::Device,
    version: u64,
    asset: &TextureAssetRef<'_>,
) -> Result<GpuTexture> {
    let caps = device.capabilities();
    let requested_fmt = gfx::Format::from_cooked(asset.format);
    let can_use_native = if asset.format.is_bc() {
        caps.compressed_bc
            && device.supports_texture(
                requested_fmt,
                gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
            )
    } else if asset.format.is_astc() {
        caps.compressed_astc
            && device.supports_texture(
                requested_fmt,
                gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
            )
    } else {
        true
    };

    let (actual_fmt, needs_decode) = if can_use_native {
        (requested_fmt, false)
    } else {
        let fb = if asset.format.is_srgb() {
            gfx::Format::Rgba8Srgb
        } else {
            gfx::Format::Rgba8
        };
        (fb, true)
    };

    let dim = match asset.dimension {
        CookedTextureDimension::D2 => gfx::Dimension::D2,
        CookedTextureDimension::D2Array => gfx::Dimension::D2Array,
        CookedTextureDimension::Cube => gfx::Dimension::Cube,
    };
    let (bw, bh) = actual_fmt.block_dimensions();
    // WebGPU requires compressed texture base dimensions to be multiples of block size.
    let valid_compressed_extents = !needs_decode
        && (bw == 1 || (asset.width.is_multiple_of(bw) && asset.height.is_multiple_of(bh)));
    let (upload_fmt, decode_fallback) = if !needs_decode && !valid_compressed_extents {
        let fb = if asset.format.is_srgb() {
            gfx::Format::Rgba8Srgb
        } else {
            gfx::Format::Rgba8
        };
        (fb, true)
    } else {
        (actual_fmt, needs_decode)
    };

    let texture = device.texture(gpu::TextureDesc {
        size: [asset.width, asset.height, asset.layers],
        dimension: dim,
        format: upload_fmt,
        usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
        mip_levels: asset.mips.len() as u32,
        samples: 1,
    })?;

    for (mip_idx, mip) in asset.mips.iter().enumerate() {
        let per_layer_src = asset.format.layer_byte_len(mip.width, mip.height)?;
        for layer in 0..asset.layers {
            let start = layer as usize * per_layer_src;
            let slice = &mip.data[start..start + per_layer_src];
            if decode_fallback {
                let decoded =
                    decode_compressed_fallback(slice, mip.width, mip.height, asset.format);
                device.upload_texture_mip(
                    &texture,
                    mip_idx as u32,
                    layer,
                    mip.width,
                    mip.height,
                    &decoded,
                )?;
            } else {
                device.upload_texture_mip(
                    &texture,
                    mip_idx as u32,
                    layer,
                    mip.width,
                    mip.height,
                    slice,
                )?;
            }
        }
    }

    let view = device.view_as(
        &texture,
        gpu::ViewDesc {
            dimension: Some(match asset.dimension {
                CookedTextureDimension::D2 => gpu::ViewDimension::D2,
                CookedTextureDimension::D2Array => gpu::ViewDimension::D2Array,
                CookedTextureDimension::Cube => gpu::ViewDimension::Cube,
            }),
            layer_count: Some(asset.layers),
            ..Default::default()
        },
    )?;
    let sampler = device.sampler_with(sampler_desc_from(asset.sampler))?;

    Ok(GpuTexture {
        version,
        dimension: asset.dimension,
        texture,
        view,
        sampler,
        format: upload_fmt,
    })
}

fn upload_ibl(device: &dyn gpu::Device, version: u64, asset: &IblAsset) -> Result<GpuIbl> {
    let sky = upload_texture(device, version, &asset.skybox.as_borrowed())?;
    let irr = upload_texture(device, version, &asset.irradiance.as_borrowed())?;
    let pre = upload_texture(device, version, &asset.prefilter.as_borrowed())?;
    let lut = upload_texture(device, version, &asset.brdf_lut.as_borrowed())?;
    let sampler = device.sampler_with(gfx::SamplerDesc {
        address_u: gfx::AddressMode::ClampToEdge,
        address_v: gfx::AddressMode::ClampToEdge,
        address_w: gfx::AddressMode::ClampToEdge,
        mag_filter: gfx::FilterMode::Linear,
        min_filter: gfx::FilterMode::Linear,
        mipmap_filter: gfx::FilterMode::Linear,
        anisotropy: 1,
        compare: None,
    })?;
    Ok(GpuIbl {
        version,
        skybox_view: sky.view,
        irradiance_view: irr.view,
        prefilter_view: pre.view,
        prefilter_max_mip: asset.prefilter.mips.len().saturating_sub(1) as f32,
        brdf_lut_view: lut.view,
        sampler,
        _textures: vec![sky.texture, irr.texture, pre.texture, lut.texture],
    })
}

fn sampler_desc_from(cfg: SamplerConfig) -> gfx::SamplerDesc {
    let wrap = |m: WrapMode| match m {
        WrapMode::Repeat => gfx::AddressMode::Repeat,
        WrapMode::ClampToEdge => gfx::AddressMode::ClampToEdge,
        WrapMode::MirrorRepeat => gfx::AddressMode::MirrorRepeat,
    };
    let filt = |f: FilterMode| match f {
        FilterMode::Nearest => gfx::FilterMode::Nearest,
        FilterMode::Linear => gfx::FilterMode::Linear,
    };
    gfx::SamplerDesc {
        address_u: wrap(cfg.wrap_u),
        address_v: wrap(cfg.wrap_v),
        address_w: gfx::AddressMode::ClampToEdge,
        mag_filter: filt(cfg.mag_filter),
        min_filter: filt(cfg.min_filter),
        mipmap_filter: filt(cfg.mip_filter),
        // Preserve surface detail at grazing angles without changing nearest
        // filtering, atlas point sampling, shadow samplers or screen passes.
        anisotropy: if [cfg.mag_filter, cfg.min_filter, cfg.mip_filter]
            .iter()
            .all(|f| *f == FilterMode::Linear)
        {
            if cfg!(target_os = "android") { 4 } else { 8 }
        } else {
            1
        },
        compare: None,
    }
}

/// Lightweight runtime software fallback decoder when a GPU adapter lacks BC or ASTC hardware support.
fn decode_compressed_fallback(
    data: &[u8],
    width: u32,
    height: u32,
    format: CookedPixelFormat,
) -> Vec<u8> {
    match format {
        CookedPixelFormat::Bc1RgbaUnorm | CookedPixelFormat::Bc1RgbaUnormSrgb => {
            decode_4x4(data, width, height, 8, decode_bc1)
        }
        CookedPixelFormat::Bc3RgbaUnorm | CookedPixelFormat::Bc3RgbaUnormSrgb => {
            decode_4x4(data, width, height, 16, |src| {
                let a = decode_bc4(&src[0..8]);
                let mut c = decode_bc1(&src[8..16]);
                for i in 0..16 {
                    c[i][3] = a[i];
                }
                c
            })
        }
        CookedPixelFormat::Bc4RUnorm => decode_4x4(data, width, height, 8, |src| {
            let r = decode_bc4(src);
            std::array::from_fn(|i| [r[i], r[i], r[i], 255])
        }),
        CookedPixelFormat::Bc5RgUnorm => decode_4x4(data, width, height, 16, |src| {
            let r = decode_bc4(&src[0..8]);
            let g = decode_bc4(&src[8..16]);
            std::array::from_fn(|i| {
                let nx = r[i] as f32 / 255.0 * 2.0 - 1.0;
                let ny = g[i] as f32 / 255.0 * 2.0 - 1.0;
                let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
                [r[i], g[i], ((nz * 0.5 + 0.5) * 255.0).round() as u8, 255]
            })
        }),
        CookedPixelFormat::Bc7RgbaUnorm | CookedPixelFormat::Bc7RgbaUnormSrgb => {
            decode_4x4(data, width, height, 16, decode_bc7_mode6)
        }
        CookedPixelFormat::Astc4x4Unorm | CookedPixelFormat::Astc4x4UnormSrgb => {
            decode_astc(data, width, height, 4, 4)
        }
        CookedPixelFormat::Astc6x6Unorm | CookedPixelFormat::Astc6x6UnormSrgb => {
            decode_astc(data, width, height, 6, 6)
        }
        _ => data.to_vec(),
    }
}

fn decode_4x4(
    data: &[u8],
    width: u32,
    height: u32,
    block_bytes: usize,
    mut f: impl FnMut(&[u8]) -> [[u8; 4]; 16],
) -> Vec<u8> {
    let bx = width.div_ceil(4) as usize;
    let by = height.div_ceil(4) as usize;
    let mut out = vec![0_u8; width as usize * height as usize * 4];
    for ty in 0..by {
        for tx in 0..bx {
            let off = (ty * bx + tx) * block_bytes;
            let blk = f(&data[off..off + block_bytes]);
            for py in 0..4 {
                let dy = ty * 4 + py;
                if dy >= height as usize {
                    continue;
                }
                for px in 0..4 {
                    let dx = tx * 4 + px;
                    if dx >= width as usize {
                        continue;
                    }
                    let dst = (dy * width as usize + dx) * 4;
                    out[dst..dst + 4].copy_from_slice(&blk[py * 4 + px]);
                }
            }
        }
    }
    out
}

fn unpack565(v: u16) -> [u8; 3] {
    let r5 = ((v >> 11) & 0x1f) as u8;
    let g6 = ((v >> 5) & 0x3f) as u8;
    let b5 = (v & 0x1f) as u8;
    [
        (r5 << 3) | (r5 >> 2),
        (g6 << 2) | (g6 >> 4),
        (b5 << 3) | (b5 >> 2),
    ]
}

fn decode_bc1(src: &[u8]) -> [[u8; 4]; 16] {
    let c0 = u16::from_le_bytes([src[0], src[1]]);
    let c1 = u16::from_le_bytes([src[2], src[3]]);
    let idx = u32::from_le_bytes([src[4], src[5], src[6], src[7]]);
    let e0 = unpack565(c0);
    let e1 = unpack565(c1);
    let pal = if c0 > c1 {
        [
            [e0[0], e0[1], e0[2], 255],
            [e1[0], e1[1], e1[2], 255],
            [
                ((2 * e0[0] as u16 + e1[0] as u16 + 1) / 3) as u8,
                ((2 * e0[1] as u16 + e1[1] as u16 + 1) / 3) as u8,
                ((2 * e0[2] as u16 + e1[2] as u16 + 1) / 3) as u8,
                255,
            ],
            [
                ((e0[0] as u16 + 2 * e1[0] as u16 + 1) / 3) as u8,
                ((e0[1] as u16 + 2 * e1[1] as u16 + 1) / 3) as u8,
                ((e0[2] as u16 + 2 * e1[2] as u16 + 1) / 3) as u8,
                255,
            ],
        ]
    } else {
        [
            [e0[0], e0[1], e0[2], 255],
            [e1[0], e1[1], e1[2], 255],
            [
                ((e0[0] as u16 + e1[0] as u16) / 2) as u8,
                ((e0[1] as u16 + e1[1] as u16) / 2) as u8,
                ((e0[2] as u16 + e1[2] as u16) / 2) as u8,
                255,
            ],
            [0, 0, 0, 0],
        ]
    };
    std::array::from_fn(|i| pal[((idx >> (i * 2)) & 3) as usize])
}

fn decode_bc4(src: &[u8]) -> [u8; 16] {
    let (a0, a1) = (src[0], src[1]);
    let mut pal = [0_u8; 8];
    pal[0] = a0;
    pal[1] = a1;
    if a0 > a1 {
        for k in 1..=6 {
            pal[1 + k] = (((7 - k) as u16 * a0 as u16 + k as u16 * a1 as u16 + 3) / 7) as u8;
        }
    } else {
        for k in 1..=4 {
            pal[1 + k] = (((5 - k) as u16 * a0 as u16 + k as u16 * a1 as u16 + 2) / 5) as u8;
        }
        pal[6] = 0;
        pal[7] = 255;
    }
    let mut b = [0_u8; 8];
    b[..6].copy_from_slice(&src[2..8]);
    let bits = u64::from_le_bytes(b);
    std::array::from_fn(|i| pal[((bits >> (i * 3)) & 7) as usize])
}

fn decode_bc7_mode6(src: &[u8]) -> [[u8; 4]; 16] {
    const W: [u16; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];
    let bits = u128::from_le_bytes(src.try_into().unwrap());
    let mut pos = 7_u32;
    let mut read = |n: u32| -> u32 {
        let v = ((bits >> pos) & ((1_u128 << n) - 1)) as u32;
        pos += n;
        v
    };
    let mut r0 = [0_u8; 4];
    let mut r1 = [0_u8; 4];
    for ch in 0..4 {
        r0[ch] = read(7) as u8;
        r1[ch] = read(7) as u8;
    }
    let p0 = read(1) as u8;
    let p1 = read(1) as u8;
    let c0: [u8; 4] = std::array::from_fn(|ch| (r0[ch] << 1) | p0);
    let c1: [u8; 4] = std::array::from_fn(|ch| (r1[ch] << 1) | p1);
    std::array::from_fn(|i| {
        let w = W[read(if i == 0 { 3 } else { 4 }) as usize];
        std::array::from_fn(|ch| (((64 - w) * c0[ch] as u16 + w * c1[ch] as u16 + 32) >> 6) as u8)
    })
}

fn decode_astc(data: &[u8], width: u32, height: u32, bw: u32, bh: u32) -> Vec<u8> {
    const W2: [u16; 4] = [0, 21, 43, 64];
    let bx = width.div_ceil(bw) as usize;
    let by = height.div_ceil(bh) as usize;
    let mut out = vec![0_u8; width as usize * height as usize * 4];
    for ty in 0..by {
        for tx in 0..bx {
            let off = (ty * bx + tx) * 16;
            let blk = &data[off..off + 16];
            if blk[0] == 0xFC && (blk[1] & 1) == 1 {
                let c = [blk[9], blk[11], blk[13], blk[15]];
                for py in 0..bh as usize {
                    let dy = ty * bh as usize + py;
                    if dy >= height as usize {
                        continue;
                    }
                    for px in 0..bw as usize {
                        let dx = tx * bw as usize + px;
                        if dx >= width as usize {
                            continue;
                        }
                        let dst = (dy * width as usize + dx) * 4;
                        out[dst..dst + 4].copy_from_slice(&c);
                    }
                }
                continue;
            }
            let bits = u128::from_le_bytes(blk.try_into().unwrap());
            let ep: [u8; 8] = std::array::from_fn(|i| ((bits >> (17 + i * 8)) & 0xff) as u8);
            let e0 = [ep[0], ep[2], ep[4], ep[6]];
            let e1 = [ep[1], ep[3], ep[5], ep[7]];
            let rw = ((bits >> 96) as u32).reverse_bits();
            for py in 0..bh as usize {
                let dy = ty * bh as usize + py;
                if dy >= height as usize {
                    continue;
                }
                let gy = (py * 4 / bh as usize).min(3);
                for px in 0..bw as usize {
                    let dx = tx * bw as usize + px;
                    if dx >= width as usize {
                        continue;
                    }
                    let gx = (px * 4 / bw as usize).min(3);
                    let w = W2[((rw >> ((gy * 4 + gx) * 2)) & 3) as usize];
                    let dst = (dy * width as usize + dx) * 4;
                    for ch in 0..4 {
                        out[dst + ch] =
                            (((64 - w) * e0[ch] as u16 + w * e1[ch] as u16 + 32) >> 6) as u8;
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::{
        cooked::{TextureAsset, TextureMip},
        material_v2::ParamValue,
        shader::Stage,
        shader_v2::{ParamDeclInput, ParamType, ReflectedTexture, SamplerRef, TextureDim},
    };
    use crate::render::graph::tests::FakeDevice;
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

    #[test]
    fn material_layout_pool_packs_dynamic_stride_coalesces_dirty_and_zero_uploads_steady() {
        let device = FakeDevice::default_wgpu_like();
        let store = AssetStore::default();
        let mut cache = GpuResourceCache::default();
        cache.ensure_device(&device).unwrap();

        let layout = sample_custom_layout();
        assert_eq!(layout.stride_bytes, 32);

        let uid_a = AssetUid::deterministic("test.pool2", "a");
        let uid_b = AssetUid::deterministic("test.pool2", "b");
        let mut mat_a = ResolvedMaterialV2::default_standard_lit();
        mat_a
            .params
            .insert("tint".into(), ParamValue::Vec4([1.0, 0.2, 0.2, 1.0]));
        let mut mat_b = ResolvedMaterialV2::default_standard_lit();
        mat_b
            .params
            .insert("roughness".into(), ParamValue::F32(0.8));
        store.upsert_material(uid_a, Arc::new(mat_a));
        store.upsert_material(uid_b, Arc::new(mat_b.clone()));

        device.clear_buffer_uploads();
        let (_, _, _, slot_a) = cache.sync_material_v2(&store, uid_a, &layout).unwrap();
        let (_, _, _, slot_b) = cache.sync_material_v2(&store, uid_b, &layout).unwrap();
        assert_ne!(slot_a, slot_b);

        let (buf1, gen1) = cache
            .flush_material_pool(&device, layout.layout_hash)
            .unwrap()
            .expect("pool allocated");
        let pool = cache.material_pool(layout.layout_hash).unwrap();
        assert_eq!(pool.last_flush_upload_calls, 1);
        assert_eq!(pool.last_flush_uploaded_bytes, 64);

        // Steady frame: zero uploads.
        device.clear_buffer_uploads();
        let _ = cache.sync_material_v2(&store, uid_a, &layout).unwrap();
        let _ = cache.sync_material_v2(&store, uid_b, &layout).unwrap();
        let (buf2, gen2) = cache
            .flush_material_pool(&device, layout.layout_hash)
            .unwrap()
            .expect("pool exists");
        assert!(buf1.same_resource(&buf2));
        assert_eq!(gen1, gen2);
        assert_eq!(
            cache
                .material_pool(layout.layout_hash)
                .unwrap()
                .last_flush_upload_calls,
            0
        );
        assert!(device.buffer_uploads.borrow().is_empty());

        // Edit only mat_b: uploads strictly 1 dirty slot (32 bytes at slot_b * 32).
        mat_b
            .params
            .insert("roughness".into(), ParamValue::F32(0.15));
        store.upsert_material(uid_b, Arc::new(mat_b));
        device.clear_buffer_uploads();
        let _ = cache.sync_material_v2(&store, uid_a, &layout).unwrap();
        let _ = cache.sync_material_v2(&store, uid_b, &layout).unwrap();
        cache
            .flush_material_pool(&device, layout.layout_hash)
            .unwrap();
        let pool = cache.material_pool(layout.layout_hash).unwrap();
        assert_eq!(pool.last_flush_upload_calls, 1);
        assert_eq!(pool.last_flush_uploaded_bytes, 32);
        assert_eq!(
            device.buffer_uploads.borrow()[0],
            ("FalxMaterialPool".into(), (slot_b as usize * 32) as u64, 32)
        );
    }

    #[test]
    fn dynamic_group1_shares_bind_groups_uses_diagnostic_fallbacks_and_invalidates_on_tex_swap() {
        let device = FakeDevice::default_wgpu_like();
        let store = AssetStore::default();
        let mut cache = GpuResourceCache::default();
        cache.ensure_device(&device).unwrap();

        let layout = sample_custom_layout();
        let group1_bindings = vec![
            Binding {
                name: "materials".into(),
                group: 1,
                binding: 0,
                kind: BindingKind::Storage { read_only: true },
                stages: vec![Stage::Vertex, Stage::Fragment],
                minimum_size: None,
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
        let mut mat_a = ResolvedMaterialV2::default_standard_lit();
        mat_a.textures.insert("albedo_map".into(), Some(tex_uid));
        let mut mat_b = ResolvedMaterialV2::default_standard_lit();
        mat_b.textures.insert("albedo_map".into(), Some(tex_uid));
        mat_b
            .params
            .insert("roughness".into(), ParamValue::F32(0.9));
        store.upsert_material(uid_a, Arc::new(mat_a));
        store.upsert_material(uid_b, Arc::new(mat_b));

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

        // Hot-swapping texture invalidates BindGroup via monotonic version.
        store.upsert_texture(tex_uid, make_tex([0, 255, 0, 255]));
        let (ga2, _, _) = cache
            .material_v2_group(&device, &store, uid_a, &layout, &g1_layout, &group1_bindings)
            .unwrap();
        assert!(!ga.same_resource(&ga2));
    }
}
