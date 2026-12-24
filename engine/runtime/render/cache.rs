use crate::fileloader::{
    cooked::{
        AlphaMode, CookedPixelFormat, CookedTextureDimension, FilterMode, IblAsset, MaterialAsset,
        MeshAsset, SamplerConfig, SubMesh, TextureAssetRef, WrapMode,
    },
    shader::{Binding, BindingKind},
    uid::{AssetUid, builtin_uids},
};
use crate::foundation::{Error, Result};
use crate::rhi::{gfx, gpu};
use crate::scene::{AssetHandle, AssetStore};
use std::collections::HashMap;
#[path = "material_maps.rs"]
mod material_maps;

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
    pub vertex_bytes: u64,
    pub index_buffer: gfx::Buffer,
    pub index_bytes: u64,
    pub submeshes: Vec<SubMesh>,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
}

pub struct GpuTexture {
    map_mip: Option<(CookedPixelFormat, crate::fileloader::cooked::TextureMip)>,
    pub version: u64,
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

/// Exact WGSL byte size of `falx::scene_common::Material` (16-byte aligned).
pub const MATERIAL_STORAGE_BYTES: usize = 816;
const INITIAL_MATERIAL_STORAGE_SLOTS: usize = 64;

/// Persistent cross-frame GPU storage buffer holding all resident 816-byte `Material` structs.
/// Only slots whose material version / serialized bytes changed are uploaded (with contiguous
/// dirty runs merged into minimal `device.upload_buffer` calls).
#[derive(Default)]
struct MaterialStorageBuffer {
    uid_to_slot: HashMap<AssetUid, u32>,
    slot_count: usize,
    cpu_bytes: Vec<u8>,
    slot_dirty: Vec<bool>,
    dirty_slots: Vec<u32>,
    gpu_buffer: Option<gfx::Buffer>,
    gpu_capacity_slots: usize,
    buffer_generation: u64,
    last_flush_upload_calls: usize,
    last_flush_uploaded_bytes: usize,
}

impl MaterialStorageBuffer {
    fn clear(&mut self) {
        self.uid_to_slot.clear();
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

    fn upsert(&mut self, uid: AssetUid, bytes: &[u8; MATERIAL_STORAGE_BYTES]) -> u32 {
        let (slot, is_new) = if let Some(&existing) = self.uid_to_slot.get(&uid) {
            (existing, false)
        } else {
            let next = self.slot_count as u32;
            self.slot_count += 1;
            self.cpu_bytes
                .resize(self.cpu_bytes.len() + MATERIAL_STORAGE_BYTES, 0);
            self.slot_dirty.push(false);
            self.uid_to_slot.insert(uid, next);
            (next, true)
        };
        let idx = slot as usize;
        let byte_start = idx * MATERIAL_STORAGE_BYTES;
        let byte_end = byte_start + MATERIAL_STORAGE_BYTES;
        if is_new || self.cpu_bytes[byte_start..byte_end] != bytes[..] {
            self.cpu_bytes[byte_start..byte_end].copy_from_slice(bytes);
            if !self.slot_dirty[idx] {
                self.slot_dirty[idx] = true;
                self.dirty_slots.push(slot);
            }
        }
        slot
    }

    fn flush(&mut self, device: &dyn gpu::Device) -> Result<Option<(gfx::Buffer, u64)>> {
        self.last_flush_upload_calls = 0;
        self.last_flush_uploaded_bytes = 0;

        if self.slot_count == 0 {
            self.dirty_slots.clear();
            return Ok(self
                .gpu_buffer
                .as_ref()
                .map(|b| (b.clone(), self.buffer_generation)));
        }

        let stride = MATERIAL_STORAGE_BYTES as u64;
        let max_bytes = device.capabilities().max_buffer_size;
        let needed_bytes = (self.slot_count as u64)
            .checked_mul(stride)
            .ok_or_else(|| Error("MaterialStorageBuffer byte overflow".into()))?;
        if needed_bytes > max_bytes {
            return Err(Error(
                "MaterialStorageBuffer exceeds device max_buffer_size".into(),
            ));
        }

        let need_alloc = self.gpu_buffer.is_none() || self.gpu_capacity_slots < self.slot_count;
        if need_alloc {
            let max_slots = (max_bytes / stride) as usize;
            let mut next_cap = self.gpu_capacity_slots.max(INITIAL_MATERIAL_STORAGE_SLOTS);
            while next_cap < self.slot_count {
                next_cap = next_cap.saturating_mul(2);
            }
            next_cap = next_cap.min(max_slots).max(self.slot_count);
            let alloc_bytes = (next_cap as u64) * stride;
            let buffer = device.labeled_buffer(
                "FalxMaterialStorage",
                alloc_bytes,
                gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
            )?;
            let total_bytes = self.slot_count * MATERIAL_STORAGE_BYTES;
            device.upload_buffer(&buffer, 0, &self.cpu_bytes[..total_bytes])?;
            self.gpu_buffer = Some(buffer);
            self.gpu_capacity_slots = next_cap;
            self.buffer_generation = self.buffer_generation.wrapping_add(1);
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

        let buf = self.gpu_buffer.as_ref().expect("material storage allocated");
        self.dirty_slots.sort_unstable();

        let mut run_start: Option<usize> = None;
        let mut run_end: usize = 0;

        let mut upload_run = |start: usize, end: usize| -> Result<()> {
            let byte_start = start * MATERIAL_STORAGE_BYTES;
            let byte_end = (end + 1) * MATERIAL_STORAGE_BYTES;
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

type TextureVersionKey = Option<(AssetUid, u64)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ForwardStorageGroupKey {
    layout_key: usize,
    storage_gen: u64,
    textures: [TextureVersionKey; 6],
    sampler: TextureVersionKey,
    map_buffer_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CutoutStorageGroupKey {
    layout_key: usize,
    storage_gen: u64,
    albedo: TextureVersionKey,
}

struct CachedStorageGroup {
    bindings: gfx::Bindings,
    sort_id: u32,
    _layout: gpu::BindGroupLayout,
}

struct CachedLegacyMaterialGroup {
    layout_key: usize,
    textures: [TextureVersionKey; 6],
    sampler: TextureVersionKey,
    map_buffer_id: u64,
    bindings: gfx::Bindings,
    _layout: gpu::BindGroupLayout,
}

pub struct GpuMaterial {
    map_versions: material_maps::Versions,
    map_buffer_id: u64,
    pub map_buffer: gfx::Buffer,
    pub version: u64,
    pub storage_slot: u32,
    cpu_bytes: [u8; MATERIAL_STORAGE_BYTES],
    legacy_uniform_buffer: Option<gfx::Buffer>,
    pub shader_uid: AssetUid,
    pub use_base_color_texture: bool,
    pub alpha_mode: AlphaMode,
    pub double_sided: bool,
    pub base_color_tex: Option<AssetUid>,
    pub normal_tex: Option<AssetUid>,
    pub mr_tex: Option<AssetUid>,
    pub occlusion_tex: Option<AssetUid>,
    pub emissive_tex: Option<AssetUid>,
    pub detail_tex: Option<AssetUid>,
    pub transmissive: bool,
    pub(crate) deferred_compatible: bool,
    forward_groups: Vec<CachedLegacyMaterialGroup>,
    cutout_groups: Vec<CachedLegacyMaterialGroup>,
}

pub struct FallbackGpuResources {
    pub(crate) empty_maps: gfx::Buffer,
    pub empty_layout: gpu::BindGroupLayout,
    pub empty_bind_group: gfx::Bindings,
    pub white_view: gfx::TextureView,
    pub flat_normal_view: gfx::TextureView,
    pub black_view: gfx::TextureView,
    pub neutral_cube_view: gfx::TextureView,
    pub linear_sampler: gfx::Sampler,
    pub clamp_sampler: gfx::Sampler,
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
    materials: HashMap<AssetUid, GpuMaterial>,
    material_storage: MaterialStorageBuffer,
    storage_forward_groups: HashMap<ForwardStorageGroupKey, CachedStorageGroup>,
    storage_cutout_groups: HashMap<CutoutStorageGroupKey, CachedStorageGroup>,
    last_storage_group_gen: u64,
    next_storage_group_sort_id: u32,
    next_map_buffer_id: u64,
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
            self.materials.clear();
            self.material_storage.clear();
            self.storage_forward_groups.clear();
            self.storage_cutout_groups.clear();
            self.last_storage_group_gen = 0;
            self.next_storage_group_sort_id = 0;
            self.next_map_buffer_id = 0;
            self.fallbacks = Some(create_fallbacks(device)?);
            self.device_id = Some(device.id());
        }
        Ok(())
    }

    /// Clears all cached `@group(1)` material BindGroups (both shared storage groups and
    /// legacy per-material uniform groups). Must be called on `reset_shaders()` so old
    /// `BindGroupLayout` references are dropped cleanly.
    pub fn clear_material_bind_groups(&mut self) {
        self.storage_forward_groups.clear();
        self.storage_cutout_groups.clear();
        for mat in self.materials.values_mut() {
            mat.forward_groups.clear();
            mat.cutout_groups.clear();
        }
    }

    /// Flushes any dirty material slots in the persistent `MaterialStorageBuffer`.
    /// Static frames with unchanged materials execute zero `upload_buffer` calls.
    pub fn flush_material_storage(
        &mut self,
        device: &dyn gpu::Device,
    ) -> Result<Option<(gfx::Buffer, u64)>> {
        let flushed = self.material_storage.flush(device)?;
        if let Some((_, buf_gen)) = &flushed
            && self.last_storage_group_gen != *buf_gen
        {
            self.storage_forward_groups.clear();
            self.storage_cutout_groups.clear();
            self.last_storage_group_gen = *buf_gen;
        }
        Ok(flushed)
    }

    #[inline]
    pub fn material_storage_last_flush_uploads(&self) -> usize {
        self.material_storage.last_flush_upload_calls
    }

    #[inline]
    pub fn material_storage_last_flush_bytes(&self) -> usize {
        self.material_storage.last_flush_uploaded_bytes
    }

    #[inline]
    pub fn material_storage_group_cache_len(&self) -> usize {
        self.storage_forward_groups.len() + self.storage_cutout_groups.len()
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
            let mut gpu_tex = upload_texture(device, cur_ver, &asset.as_borrowed())?;
            if self.release_cpu_textures_after_upload {
                gpu_tex.map_mip = material_maps::mip(&asset.as_borrowed());
            }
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
        let mut gpu_tex = upload_texture(device, version, asset)?;
        gpu_tex.map_mip = material_maps::mip(asset);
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

    pub fn material(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        uid: AssetUid,
    ) -> Result<&GpuMaterial> {
        let (resolved_uid, ver, asset) = match store.get_material_by_uid(uid) {
            Some((v, a)) => (uid, v, a),
            None => {
                let def = builtin_uids::default_material();
                let (v, a) = store
                    .get_material_by_uid(def)
                    .ok_or_else(|| Error("missing default material".into()))?;
                (def, v, a)
            }
        };
        let versions = material_maps::versions(store, &asset);
        let needs_upload = self
            .materials
            .get(&resolved_uid)
            .is_none_or(|g| g.version != ver || g.map_versions != versions);
        if needs_upload {
            let (map_buffer, map_buffer_id) = if let Some(existing) = self
                .materials
                .get(&resolved_uid)
                .filter(|m| m.map_versions == versions)
            {
                (existing.map_buffer.clone(), existing.map_buffer_id)
            } else {
                let pixels = material_maps::pack(self, store, &versions);
                if pixels.is_empty() {
                    (self.fallbacks().empty_maps.clone(), 0)
                } else {
                    let b = device.buffer(
                        pixels.len() as u64,
                        gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
                    )?;
                    device.upload_buffer(&b, 0, &pixels)?;
                    self.next_map_buffer_id = self.next_map_buffer_id.wrapping_add(1).max(1);
                    (b, self.next_map_buffer_id)
                }
            };
            let cpu_bytes = serialize_material_bytes(&asset);
            let storage_slot = self.material_storage.upsert(resolved_uid, &cpu_bytes);
            let gpu_mat = build_gpu_material(
                ver,
                storage_slot,
                cpu_bytes,
                &asset,
                versions,
                map_buffer,
                map_buffer_id,
            );
            self.materials.insert(resolved_uid, gpu_mat);
        }
        Ok(&self.materials[&resolved_uid])
    }

    fn resolve_forward_textures(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        uids: [Option<AssetUid>; 6],
    ) -> Result<(
        [gfx::TextureView; 6],
        gfx::Sampler,
        [TextureVersionKey; 6],
        TextureVersionKey,
    )> {
        let white = self.fallbacks().white_view.clone();
        let flat_norm = self.fallbacks().flat_normal_view.clone();
        let black = self.fallbacks().black_view.clone();
        let linear = self.fallbacks().linear_sampler.clone();

        let mut resolve_one =
            |uid: Option<AssetUid>, fallback: &gfx::TextureView| -> Result<(gfx::TextureView, Option<gfx::Sampler>, TextureVersionKey)> {
                match uid {
                    Some(id) => match self.texture_by_uid(device, store, id)? {
                        Some(t) => Ok((t.view.clone(), Some(t.sampler.clone()), Some((id, t.version)))),
                        None => Ok((fallback.clone(), None, None)),
                    },
                    None => Ok((fallback.clone(), None, None)),
                }
            };

        let (bc_view, bc_sampler, bc_ver) = resolve_one(uids[0], &white)?;
        let (norm_view, _, norm_ver) = resolve_one(uids[1], &flat_norm)?;
        let (mr_view, _, mr_ver) = resolve_one(uids[2], &white)?;
        let (occ_view, _, occ_ver) = resolve_one(uids[3], &white)?;
        let (emi_view, _, emi_ver) = resolve_one(uids[4], &black)?;
        let (detail_view, _, detail_ver) = resolve_one(uids[5], &white)?;

        let sampler_ver = bc_sampler.as_ref().and(bc_ver);
        let sampler = bc_sampler.unwrap_or(linear);
        Ok((
            [bc_view, norm_view, mr_view, occ_view, emi_view, detail_view],
            sampler,
            [bc_ver, norm_ver, mr_ver, occ_ver, emi_ver, detail_ver],
            sampler_ver,
        ))
    }

    /// Resolves and caches the shared cross-frame `@group(1)` Storage Forward PBR BindGroup.
    /// Materials sharing identical texture versions + sampler + `layer_texels` share **one**
    /// BindGroup handle and `group_sort_id`, indexing their parameters via `storage_slot`.
    pub fn material_storage_forward_group(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        uid: AssetUid,
        layout: &gpu::BindGroupLayout,
    ) -> Result<(gfx::Bindings, u32, u32)> {
        let (uids, storage_slot, map_buf, map_buffer_id) = {
            let mat = self.material(device, store, uid)?;
            (
                [
                    mat.base_color_tex,
                    mat.normal_tex,
                    mat.mr_tex,
                    mat.occlusion_tex,
                    mat.emissive_tex,
                    mat.detail_tex,
                ],
                mat.storage_slot,
                mat.map_buffer.clone(),
                mat.map_buffer_id,
            )
        };
        let (storage_buf, storage_gen) = self
            .flush_material_storage(device)?
            .ok_or_else(|| Error("MaterialStorageBuffer not allocated".into()))?;
        let (views, sampler, tex_versions, sampler_ver) =
            self.resolve_forward_textures(device, store, uids)?;

        let key = ForwardStorageGroupKey {
            layout_key: layout.resource_key(),
            storage_gen,
            textures: tex_versions,
            sampler: sampler_ver,
            map_buffer_id,
        };
        if let Some(hit) = self.storage_forward_groups.get(&key) {
            return Ok((hit.bindings.clone(), storage_slot, hit.sort_id));
        }

        let bindings = device.bind_group(
            layout,
            &[
                gpu::BindingEntry {
                    binding: 0,
                    resource: gpu::Binding::Buffer(&storage_buf),
                },
                gpu::BindingEntry {
                    binding: 1,
                    resource: gpu::Binding::Texture(&views[0]),
                },
                gpu::BindingEntry {
                    binding: 2,
                    resource: gpu::Binding::Texture(&views[1]),
                },
                gpu::BindingEntry {
                    binding: 3,
                    resource: gpu::Binding::Texture(&views[2]),
                },
                gpu::BindingEntry {
                    binding: 4,
                    resource: gpu::Binding::Texture(&views[3]),
                },
                gpu::BindingEntry {
                    binding: 5,
                    resource: gpu::Binding::Texture(&views[4]),
                },
                gpu::BindingEntry {
                    binding: 6,
                    resource: gpu::Binding::Texture(&views[5]),
                },
                gpu::BindingEntry {
                    binding: 7,
                    resource: gpu::Binding::Sampler(&sampler),
                },
                gpu::BindingEntry {
                    binding: 8,
                    resource: gpu::Binding::Buffer(&map_buf),
                },
            ],
        )?;
        let sort_id = self.next_storage_group_sort_id;
        self.next_storage_group_sort_id = self.next_storage_group_sort_id.wrapping_add(1);
        self.storage_forward_groups.insert(
            key,
            CachedStorageGroup {
                bindings: bindings.clone(),
                sort_id,
                _layout: layout.clone(),
            },
        );
        Ok((bindings, storage_slot, sort_id))
    }

    /// Resolves and caches the shared cross-frame `@group(1)` Storage Cutout BindGroup
    /// for masked shadow, regular and planar depth, and velocity draws.
    pub fn material_storage_cutout_group(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        uid: AssetUid,
        layout: &gpu::BindGroupLayout,
    ) -> Result<(gfx::Bindings, u32, u32)> {
        let (bc_uid, storage_slot) = {
            let mat = self.material(device, store, uid)?;
            (mat.base_color_tex, mat.storage_slot)
        };
        let (storage_buf, storage_gen) = self
            .flush_material_storage(device)?
            .ok_or_else(|| Error("MaterialStorageBuffer not allocated".into()))?;
        let (albedo_view, sampler, albedo_ver) = match bc_uid {
            Some(id) => match self.texture_by_uid(device, store, id)? {
                Some(t) => (t.view.clone(), t.sampler.clone(), Some((id, t.version))),
                None => (
                    self.fallbacks().white_view.clone(),
                    self.fallbacks().linear_sampler.clone(),
                    None,
                ),
            },
            None => (
                self.fallbacks().white_view.clone(),
                self.fallbacks().linear_sampler.clone(),
                None,
            ),
        };

        let key = CutoutStorageGroupKey {
            layout_key: layout.resource_key(),
            storage_gen,
            albedo: albedo_ver,
        };
        if let Some(hit) = self.storage_cutout_groups.get(&key) {
            return Ok((hit.bindings.clone(), storage_slot, hit.sort_id));
        }

        let bindings = device.bind_group(
            layout,
            &[
                gpu::BindingEntry {
                    binding: 0,
                    resource: gpu::Binding::Buffer(&storage_buf),
                },
                gpu::BindingEntry {
                    binding: 1,
                    resource: gpu::Binding::Texture(&albedo_view),
                },
                gpu::BindingEntry {
                    binding: 2,
                    resource: gpu::Binding::Sampler(&sampler),
                },
            ],
        )?;
        let sort_id = self.next_storage_group_sort_id;
        self.next_storage_group_sort_id = self.next_storage_group_sort_id.wrapping_add(1);
        self.storage_cutout_groups.insert(
            key,
            CachedStorageGroup {
                bindings: bindings.clone(),
                sort_id,
                _layout: layout.clone(),
            },
        );
        Ok((bindings, storage_slot, sort_id))
    }

    fn ensure_legacy_uniform_buffer(
        &mut self,
        device: &dyn gpu::Device,
        resolved_uid: AssetUid,
    ) -> Result<gfx::Buffer> {
        let mat = self
            .materials
            .get_mut(&resolved_uid)
            .expect("material cached");
        if let Some(buf) = mat.legacy_uniform_buffer.as_ref() {
            return Ok(buf.clone());
        }
        let buf = device.labeled_buffer(
            "FalxLegacyMaterialUniform",
            MATERIAL_STORAGE_BYTES as u64,
            gpu::BufferUsage::UNIFORM | gpu::BufferUsage::COPY_DST,
        )?;
        device.upload_buffer(&buf, 0, &mat.cpu_bytes)?;
        mat.legacy_uniform_buffer = Some(buf.clone());
        Ok(buf)
    }

    /// Resolves and caches the cross-frame `@group(1)` legacy per-material Uniform BindGroup
    /// for external custom `.wesl` shaders using `@group(1) var<uniform> material`.
    /// Invalidates strictly by monotonic asset versions (immune to raw-pointer ABA).
    pub fn material_forward_group(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        uid: AssetUid,
        layout: &gpu::BindGroupLayout,
        group_bindings: &[Binding],
    ) -> Result<gfx::Bindings> {
        let resolved_uid = if store.get_material_by_uid(uid).is_some() {
            uid
        } else {
            builtin_uids::default_material()
        };
        let (uids, map_buf, map_buffer_id) = {
            let mat = self.material(device, store, uid)?;
            (
                [
                    mat.base_color_tex,
                    mat.normal_tex,
                    mat.mr_tex,
                    mat.occlusion_tex,
                    mat.emissive_tex,
                    mat.detail_tex,
                ],
                mat.map_buffer.clone(),
                mat.map_buffer_id,
            )
        };
        let mat_buf = self.ensure_legacy_uniform_buffer(device, resolved_uid)?;
        let (views, sampler, tex_versions, sampler_ver) =
            self.resolve_forward_textures(device, store, uids)?;

        let layout_key = layout.resource_key();
        if let Some(hit) = self.materials[&resolved_uid]
            .forward_groups
            .iter()
            .find(|c| {
                c.layout_key == layout_key
                    && c.textures == tex_versions
                    && c.sampler == sampler_ver
                    && c.map_buffer_id == map_buffer_id
            })
        {
            return Ok(hit.bindings.clone());
        }

        let mut entries = Vec::with_capacity(group_bindings.len());
        for b in group_bindings {
            let resource = match b.kind {
                BindingKind::Uniform | BindingKind::Storage { .. } => match b.name.as_str() {
                    "layer_texels" => gpu::Binding::Buffer(&map_buf),
                    _ => gpu::Binding::Buffer(&mat_buf),
                },
                BindingKind::Texture2D
                | BindingKind::Texture2DArray
                | BindingKind::Texture3D
                | BindingKind::TextureCube
                | BindingKind::DepthTexture2D => match b.name.as_str() {
                    "base_color_texture" | "albedo" => gpu::Binding::Texture(&views[0]),
                    "normal_texture" => gpu::Binding::Texture(&views[1]),
                    "mr_texture" => gpu::Binding::Texture(&views[2]),
                    "occlusion_texture" => gpu::Binding::Texture(&views[3]),
                    "emissive_texture" => gpu::Binding::Texture(&views[4]),
                    "detail_texture" => gpu::Binding::Texture(&views[5]),
                    _ => gpu::Binding::Texture(&views[0]),
                },
                BindingKind::Sampler | BindingKind::ComparisonSampler => {
                    gpu::Binding::Sampler(&sampler)
                }
            };
            entries.push(gpu::BindingEntry {
                binding: b.binding,
                resource,
            });
        }
        let bindings = device.bind_group(layout, &entries)?;
        let mat = self.materials.get_mut(&resolved_uid).expect("material cached");
        if let Some(slot) = mat
            .forward_groups
            .iter_mut()
            .find(|c| c.layout_key == layout_key)
        {
            slot.textures = tex_versions;
            slot.sampler = sampler_ver;
            slot.map_buffer_id = map_buffer_id;
            slot.bindings = bindings.clone();
            slot._layout = layout.clone();
        } else {
            mat.forward_groups.push(CachedLegacyMaterialGroup {
                layout_key,
                textures: tex_versions,
                sampler: sampler_ver,
                map_buffer_id,
                bindings: bindings.clone(),
                _layout: layout.clone(),
            });
        }
        Ok(bindings)
    }

    /// Resolves and caches the cross-frame `@group(1)` legacy cutout Material BindGroup for
    /// external custom `.wesl` shaders using `@group(1) var<uniform> surface/material`.
    pub fn material_cutout_group(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        uid: AssetUid,
        layout: &gpu::BindGroupLayout,
        group_bindings: &[Binding],
    ) -> Result<gfx::Bindings> {
        let resolved_uid = if store.get_material_by_uid(uid).is_some() {
            uid
        } else {
            builtin_uids::default_material()
        };
        let bc_uid = self.material(device, store, uid)?.base_color_tex;
        let mat_buf = self.ensure_legacy_uniform_buffer(device, resolved_uid)?;
        let (albedo_view, sampler, albedo_ver) = match bc_uid {
            Some(id) => match self.texture_by_uid(device, store, id)? {
                Some(t) => (t.view.clone(), t.sampler.clone(), Some((id, t.version))),
                None => (
                    self.fallbacks().white_view.clone(),
                    self.fallbacks().linear_sampler.clone(),
                    None,
                ),
            },
            None => (
                self.fallbacks().white_view.clone(),
                self.fallbacks().linear_sampler.clone(),
                None,
            ),
        };
        let layout_key = layout.resource_key();
        let textures = [albedo_ver, None, None, None, None, None];

        if let Some(hit) = self.materials[&resolved_uid]
            .cutout_groups
            .iter()
            .find(|c| {
                c.layout_key == layout_key && c.textures == textures && c.sampler == albedo_ver
            })
        {
            return Ok(hit.bindings.clone());
        }

        let mut entries = Vec::with_capacity(group_bindings.len());
        for b in group_bindings {
            let resource = match b.kind {
                BindingKind::Uniform | BindingKind::Storage { .. } => {
                    gpu::Binding::Buffer(&mat_buf)
                }
                BindingKind::Texture2D
                | BindingKind::Texture2DArray
                | BindingKind::Texture3D
                | BindingKind::TextureCube
                | BindingKind::DepthTexture2D => gpu::Binding::Texture(&albedo_view),
                BindingKind::Sampler | BindingKind::ComparisonSampler => {
                    gpu::Binding::Sampler(&sampler)
                }
            };
            entries.push(gpu::BindingEntry {
                binding: b.binding,
                resource,
            });
        }
        let bindings = device.bind_group(layout, &entries)?;
        let mat = self.materials.get_mut(&resolved_uid).expect("material cached");
        if let Some(slot) = mat
            .cutout_groups
            .iter_mut()
            .find(|c| c.layout_key == layout_key)
        {
            slot.textures = textures;
            slot.sampler = albedo_ver;
            slot.bindings = bindings.clone();
            slot._layout = layout.clone();
        } else {
            mat.cutout_groups.push(CachedLegacyMaterialGroup {
                layout_key,
                textures,
                sampler: albedo_ver,
                map_buffer_id: 0,
                bindings: bindings.clone(),
                _layout: layout.clone(),
            });
        }
        Ok(bindings)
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
        empty_maps: device.buffer(
            material_maps::HEADER_BYTES as u64,
            gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
        )?,
        empty_layout,
        empty_bind_group,
        white_view,
        flat_normal_view,
        black_view,
        neutral_cube_view,
        linear_sampler,
        clamp_sampler,
        shadow_sampler,
        _textures: vec![white_t, norm_t, black_t, cube_tex],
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
        map_mip: None,
        version,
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

/// Returns `true` when `asset` fits cleanly into one of Scheme 2A's fixed 4-RT ShadingModels
/// (`Unlit`, `DefaultLit`, `ClearCoat`, `Cloth`, `Anisotropic`, `Foliage`, `SpecularTint`).
/// Mutually exclusive multi-lobe combinations fall back per-draw to `ForwardOpaqueExtras`.
fn is_deferred_compatible(asset: &MaterialAsset) -> bool {
    use crate::fileloader::pbr::MapSlot;

    if asset.pbr.as_deref().is_some_and(|p| p.unlit) {
        return true;
    }

    let pbr = asset.pbr.as_deref();
    let has_map = |slot: MapSlot| {
        pbr.and_then(|p| p.maps.get(&slot))
            .is_some_and(|m| m.texture.is_some())
    };

    let has_aniso = pbr.is_some_and(|p| p.anisotropy > 0.001);
    let has_silk = pbr.is_some_and(|p| p.sheen_color.iter().any(|&c| c > 0.001));
    let has_cloth = has_silk || asset.sheen > 0.001;
    let has_coat = asset.clearcoat > 0.001;
    let has_coat_normal_map = has_coat && has_map(MapSlot::CoatNormal);
    let has_foliage = asset.translucency > 0.001;
    let has_retro = pbr.is_some_and(|p| p.retroreflection > 0.001 || has_map(MapSlot::Retroreflection));

    let has_tinted_or_film_spec = pbr.is_some_and(|p| {
        let sc = p.specular_color;
        let max_c = sc[0].max(sc[1]).max(sc[2]);
        let min_c = sc[0].min(sc[1]).min(sc[2]);
        let ior_f0 = if p.ior == 0.0 {
            1.0
        } else {
            let r = (p.ior - 1.0) / (p.ior + 1.0);
            r * r
        };
        let f0_max = (ior_f0 * max_c * p.specular).min(1.0);
        p.iridescence > 0.001
            || (max_c - min_c) > 0.004
            || f0_max > 0.082
            || has_map(MapSlot::SpecularColor)
            || has_map(MapSlot::Iridescence)
    });
    let has_colored_spec = has_tinted_or_film_spec
        || has_retro
        || pbr.is_some_and(|p| p.specular < 0.995 && has_map(MapSlot::Specular));

    if has_aniso {
        return !has_cloth
            && !has_foliage
            && !has_coat_normal_map
            && !has_tinted_or_film_spec;
    }
    if has_cloth {
        return !has_coat && !has_colored_spec;
    }
    if has_colored_spec {
        let custom_coat_rough = has_coat
            && ((asset.coat_roughness - 0.08).abs() > 0.02 || has_map(MapSlot::CoatRoughness));
        return !has_foliage && !has_coat_normal_map && !custom_coat_rough;
    }
    if has_coat {
        return !has_foliage;
    }
    true
}

fn material_flags(asset: &MaterialAsset) -> u32 {
    let mut flags = 0_u32;
    if asset.base_color_texture.is_some() {
        flags |= 1 << 0;
    }
    if asset.normal_texture.is_some() {
        flags |= 1 << 1;
    }
    if asset.metallic_roughness_texture.is_some() {
        flags |= 1 << 2;
    }
    if asset.occlusion_texture.is_some() {
        flags |= 1 << 3;
    }
    if asset.emissive_texture.is_some() {
        flags |= 1 << 4;
    }
    // Keep the original 64-byte prefix for project shaders. New surface
    // controls occupy the old padding and one trailing UV transform.
    if asset.alpha_mode == AlphaMode::Blend {
        flags |= 1 << 5;
    }
    if asset.alpha_mode == AlphaMode::Additive {
        flags |= 1 << 6;
    }
    if asset.double_sided {
        flags |= 1 << 7;
    }
    // Preserve the mask bit for legacy and custom shaders. Built-ins select a static variant.
    if asset.alpha_mode == AlphaMode::Mask {
        flags |= 1 << 8;
    }
    // Both slots use the same UV transform and sampler. A packed ORM needs
    // just one fetch, while independent AO and MR maps keep separate reads.
    if asset.occlusion_texture.is_some()
        && asset.occlusion_texture == asset.metallic_roughness_texture
        && asset.pbr.as_ref().is_none_or(|p| {
            use crate::fileloader::pbr::MapSlot;
            p.maps.get(&MapSlot::Occlusion) == p.maps.get(&MapSlot::MetalRough)
        })
    {
        flags |= 1 << 9;
    }
    if let Some(p) = &asset.pbr {
        flags |= 1 << 10;
        if p.unlit {
            flags |= 1 << 11;
        }
        for (slot, m) in &p.maps {
            if m.texture.is_some() {
                flags |= 1 << (*slot as u32 + 7);
            }
        }
    }
    flags
}

fn serialize_material_bytes(asset: &MaterialAsset) -> [u8; MATERIAL_STORAGE_BYTES] {
    let flags = material_flags(asset);
    let mut bytes = Vec::with_capacity(MATERIAL_STORAGE_BYTES);
    let transmission = asset
        .pbr
        .as_deref()
        .filter(|p| !p.unlit && p.transmission > 0.);
    for f in asset.base_color {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    for f in [
        asset.emissive_factor[0],
        asset.emissive_factor[1],
        asset.emissive_factor[2],
        asset.clearcoat,
    ] {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    for f in [
        asset.metallic,
        asset.roughness,
        asset.normal_scale,
        asset.occlusion_strength,
        asset.alpha_cutoff,
    ] {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    bytes.extend_from_slice(&flags.to_le_bytes());
    for f in [asset.sheen, asset.translucency]
        .into_iter()
        .chain(asset.uv_transform)
    {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    let atlas = asset.emissive_animation;
    for f in [
        asset.coat_roughness,
        atlas.map_or(1., |a| a.columns as f32),
        atlas.map_or(1., |a| a.rows as f32),
        atlas.map_or(0., |a| a.fps),
    ] {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    for f in asset.detail.map_or([0.; 4], |layer| layer.parameters()) {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    let mut optics = asset
        .transmission
        .map_or([0.; 4], |layer| layer.parameters());
    let mut lens = asset
        .transmission
        .map_or([0.; 4], |t| [t.lens_radius, t.dispersion, 0., 0.]);
    if let Some(p) = transmission {
        let eta = if p.ior == 0. { 10000. } else { p.ior };
        optics = [
            p.transmission,
            eta,
            p.thickness,
            p.attenuation_distance.unwrap_or(1e20),
        ];
        lens = [0., (eta - 1.) * p.dispersion * 0.05, 0., 0.];
    }
    for f in optics.into_iter().chain(lens) {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    debug_assert_eq!(bytes.len(), 144);
    material_maps::uniform(&mut bytes, asset);
    debug_assert_eq!(bytes.len(), MATERIAL_STORAGE_BYTES);
    let mut out = [0u8; MATERIAL_STORAGE_BYTES];
    out.copy_from_slice(&bytes);
    out
}

fn build_gpu_material(
    version: u64,
    storage_slot: u32,
    cpu_bytes: [u8; MATERIAL_STORAGE_BYTES],
    asset: &MaterialAsset,
    map_versions: material_maps::Versions,
    map_buffer: gfx::Buffer,
    map_buffer_id: u64,
) -> GpuMaterial {
    let transmission = asset
        .pbr
        .as_deref()
        .filter(|p| !p.unlit && p.transmission > 0.);
    let transmissive =
        transmission.is_some() || asset.transmission.is_some_and(|layer| layer.amount > 0.);
    GpuMaterial {
        map_versions,
        map_buffer_id,
        map_buffer,
        version,
        storage_slot,
        cpu_bytes,
        legacy_uniform_buffer: None,
        shader_uid: asset.shader,
        use_base_color_texture: asset.base_color_texture.is_some(),
        alpha_mode: if transmissive {
            AlphaMode::Blend
        } else {
            asset.alpha_mode
        },
        double_sided: asset.double_sided,
        base_color_tex: asset.base_color_texture,
        normal_tex: asset.normal_texture,
        mr_tex: asset.metallic_roughness_texture,
        occlusion_tex: asset.occlusion_texture,
        emissive_tex: asset.emissive_texture,
        detail_tex: asset.detail.map(|layer| layer.texture),
        transmissive,
        deferred_compatible: is_deferred_compatible(asset),
        forward_groups: Vec::new(),
        cutout_groups: Vec::new(),
    }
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

    #[test]
    fn packed_orm_requires_both_slots_to_reference_the_same_image() {
        let a = Some(AssetUid([1; 16]));
        let b = Some(AssetUid([2; 16]));
        for (mr, ao, expected) in [
            (None, None, 0),
            (a, None, 4),
            (None, a, 8),
            (a, b, 4 | 8),
            (a, a, 4 | 8 | 512),
        ] {
            let material = MaterialAsset {
                metallic_roughness_texture: mr,
                occlusion_texture: ao,
                ..MaterialAsset::default_pbr()
            };
            assert_eq!(material_flags(&material), expected);
        }
    }

    #[test]
    fn additive_keeps_base_alpha_and_emissive_map_flags() {
        let material = MaterialAsset {
            alpha_mode: AlphaMode::Additive,
            base_color_texture: Some(AssetUid([1; 16])),
            emissive_texture: Some(AssetUid([2; 16])),
            ..MaterialAsset::default_pbr()
        };
        assert_eq!(material_flags(&material), 1 | 16 | 64);
    }

    #[test]
    fn material_group1_caches_across_frames_and_invalidates_on_material_or_texture_update() {
        use crate::fileloader::cooked::{TextureAsset, TextureMip};
        use crate::fileloader::shader::Stage;
        use crate::render::graph::tests::FakeDevice;
        use crate::rhi::gpu::Device as _;
        use std::sync::Arc;

        let device = FakeDevice::default_wgpu_like();
        let store = AssetStore::default();
        let mut cache = GpuResourceCache::default();
        cache.ensure_device(&device).unwrap();

        let tex_uid = AssetUid::deterministic("test.cache", "albedo");
        let mat_uid = AssetUid::deterministic("test.cache", "mat");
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
        store.upsert_texture(tex_uid, make_tex([255, 0, 0, 255]));
        let mut mat = MaterialAsset::default_pbr();
        mat.base_color_texture = Some(tex_uid);
        store.upsert_material(mat_uid, Arc::new(mat.clone()));

        let group1_bindings = vec![
            Binding {
                name: "material".into(),
                group: 1,
                binding: 0,
                kind: BindingKind::Uniform,
                stages: vec![Stage::Vertex, Stage::Fragment],
                minimum_size: Some(816),
                fields: Vec::new(),
            },
            Binding {
                name: "base_color_texture".into(),
                group: 1,
                binding: 1,
                kind: BindingKind::Texture2D,
                stages: vec![Stage::Fragment],
                minimum_size: None,
                fields: Vec::new(),
            },
            Binding {
                name: "base_color_sampler".into(),
                group: 1,
                binding: 7,
                kind: BindingKind::Sampler,
                stages: vec![Stage::Fragment],
                minimum_size: None,
                fields: Vec::new(),
            },
        ];
        let layout = device
            .bind_group_layout(&[
                gpu::BindingLayoutEntry::new(
                    0,
                    gpu::ShaderStages::VERTEX | gpu::ShaderStages::FRAGMENT,
                    gpu::BindingKind::Uniform,
                ),
                gpu::BindingLayoutEntry::new(1, gpu::ShaderStages::FRAGMENT, gpu::BindingKind::Texture2D),
                gpu::BindingLayoutEntry::new(7, gpu::ShaderStages::FRAGMENT, gpu::BindingKind::Sampler),
            ])
            .unwrap();

        // Repeated lookups reuse the exact same BindGroup resource handle.
        let g1 = cache
            .material_forward_group(&device, &store, mat_uid, &layout, &group1_bindings)
            .unwrap();
        let g2 = cache
            .material_forward_group(&device, &store, mat_uid, &layout, &group1_bindings)
            .unwrap();
        assert!(g1.same_resource(&g2));

        // Hot-swapping the texture invalidates and rebuilds Group 1.
        store.upsert_texture(tex_uid, make_tex([0, 255, 0, 255]));
        let g3 = cache
            .material_forward_group(&device, &store, mat_uid, &layout, &group1_bindings)
            .unwrap();
        assert!(!g2.same_resource(&g3));

        // Hot-swapping the material invalidates and rebuilds Group 1.
        mat.roughness = 0.25;
        store.upsert_material(mat_uid, Arc::new(mat));
        let g4 = cache
            .material_forward_group(&device, &store, mat_uid, &layout, &group1_bindings)
            .unwrap();
        assert!(!g3.same_resource(&g4));
    }

    #[test]
    fn material_storage_buffer_uploads_only_dirty_slots_and_zero_on_steady_frames() {
        use crate::render::graph::tests::FakeDevice;
        use std::sync::Arc;

        let device = FakeDevice::default_wgpu_like();
        let store = AssetStore::default();
        let mut cache = GpuResourceCache::default();
        cache.ensure_device(&device).unwrap();

        let uid_a = AssetUid::deterministic("test.mat_ssbo", "a");
        let uid_b = AssetUid::deterministic("test.mat_ssbo", "b");
        let mat_a = MaterialAsset {
            base_color: [1.0, 0.2, 0.2, 1.0],
            ..MaterialAsset::default_pbr()
        };
        let mut mat_b = MaterialAsset {
            base_color: [0.2, 0.2, 1.0, 1.0],
            ..MaterialAsset::default_pbr()
        };
        store.upsert_material(uid_a, Arc::new(mat_a));
        store.upsert_material(uid_b, Arc::new(mat_b.clone()));

        device.clear_buffer_uploads();
        let slot_a = cache.material(&device, &store, uid_a).unwrap().storage_slot;
        let slot_b = cache.material(&device, &store, uid_b).unwrap().storage_slot;
        assert_ne!(slot_a, slot_b);
        assert!(
            !device
                .created_buffers
                .borrow()
                .iter()
                .any(|(_, _, u)| u.contains(gpu::BufferUsage::UNIFORM)),
            "Storage material path must not eagerly allocate legacy per-material UBOs"
        );

        let (buf1, gen1) = cache
            .flush_material_storage(&device)
            .unwrap()
            .expect("material storage buffer");
        assert_eq!(cache.material_storage_last_flush_uploads(), 1);
        assert_eq!(
            cache.material_storage_last_flush_bytes(),
            2 * MATERIAL_STORAGE_BYTES
        );

        // Steady frame: re-query unchanged materials -> ZERO uploads.
        device.clear_buffer_uploads();
        let _ = cache.material(&device, &store, uid_a).unwrap();
        let _ = cache.material(&device, &store, uid_b).unwrap();
        let (buf2, gen2) = cache
            .flush_material_storage(&device)
            .unwrap()
            .expect("material storage buffer");
        assert!(buf1.same_resource(&buf2));
        assert_eq!(gen1, gen2);
        assert_eq!(cache.material_storage_last_flush_uploads(), 0);
        assert_eq!(cache.material_storage_last_flush_bytes(), 0);
        assert!(device.buffer_uploads.borrow().is_empty());

        // Edit only mat_b -> uploads strictly 1 dirty slot (816 bytes at slot_b * 816).
        mat_b.roughness = 0.15;
        store.upsert_material(uid_b, Arc::new(mat_b));
        device.clear_buffer_uploads();
        let _ = cache.material(&device, &store, uid_a).unwrap();
        let _ = cache.material(&device, &store, uid_b).unwrap();
        cache.flush_material_storage(&device).unwrap();
        assert_eq!(cache.material_storage_last_flush_uploads(), 1);
        assert_eq!(
            cache.material_storage_last_flush_bytes(),
            MATERIAL_STORAGE_BYTES
        );
        assert_eq!(
            device.buffer_uploads.borrow()[0],
            (
                "FalxMaterialStorage".into(),
                (slot_b as usize * MATERIAL_STORAGE_BYTES) as u64,
                MATERIAL_STORAGE_BYTES
            )
        );
    }

    #[test]
    fn material_storage_groups_share_bind_group_for_identical_textures_and_invalidate_by_version_without_aba() {
        use crate::fileloader::cooked::{TextureAsset, TextureMip};
        use crate::fileloader::shader::CANONICAL_FORWARD_MATERIAL_STORAGE_GROUP1;
        use crate::render::graph::tests::FakeDevice;
        use crate::rhi::gpu::Device as _;
        use std::sync::Arc;

        let device = FakeDevice::default_wgpu_like();
        let store = AssetStore::default();
        let mut cache = GpuResourceCache::default();
        cache.ensure_device(&device).unwrap();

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

        let tex_uid = AssetUid::deterministic("test.mat_share", "albedo");
        store.upsert_texture(tex_uid, make_tex([255, 0, 0, 255]));

        let uid_untex_a = AssetUid::deterministic("test.mat_share", "untex_a");
        let uid_untex_b = AssetUid::deterministic("test.mat_share", "untex_b");
        let uid_tex_c = AssetUid::deterministic("test.mat_share", "tex_c");
        let uid_tex_d = AssetUid::deterministic("test.mat_share", "tex_d");

        store.upsert_material(
            uid_untex_a,
            Arc::new(MaterialAsset {
                base_color: [1.0, 0.0, 0.0, 1.0],
                roughness: 0.2,
                ..MaterialAsset::default_pbr()
            }),
        );
        store.upsert_material(
            uid_untex_b,
            Arc::new(MaterialAsset {
                base_color: [0.0, 1.0, 0.0, 1.0],
                roughness: 0.8,
                ..MaterialAsset::default_pbr()
            }),
        );
        store.upsert_material(
            uid_tex_c,
            Arc::new(MaterialAsset {
                base_color: [1.0, 1.0, 1.0, 1.0],
                base_color_texture: Some(tex_uid),
                ..MaterialAsset::default_pbr()
            }),
        );
        store.upsert_material(
            uid_tex_d,
            Arc::new(MaterialAsset {
                base_color: [0.5, 0.5, 0.5, 1.0],
                metallic: 0.9,
                base_color_texture: Some(tex_uid),
                ..MaterialAsset::default_pbr()
            }),
        );

        let entries: Vec<gpu::BindingLayoutEntry> = CANONICAL_FORWARD_MATERIAL_STORAGE_GROUP1
            .iter()
            .map(|spec| {
                let mut vis = gpu::ShaderStages::empty();
                if spec.vertex {
                    vis |= gpu::ShaderStages::VERTEX;
                }
                if spec.fragment {
                    vis |= gpu::ShaderStages::FRAGMENT;
                }
                let kind = match spec.kind {
                    BindingKind::Uniform => gpu::BindingKind::Uniform,
                    BindingKind::Storage { read_only } => gpu::BindingKind::Storage { read_only },
                    BindingKind::Texture2D => gpu::BindingKind::Texture2D,
                    BindingKind::Texture2DArray => gpu::BindingKind::Texture2DArray,
                    BindingKind::Texture3D => gpu::BindingKind::Texture3D,
                    BindingKind::TextureCube => gpu::BindingKind::TextureCube,
                    BindingKind::DepthTexture2D => gpu::BindingKind::DepthTexture2D,
                    BindingKind::Sampler => gpu::BindingKind::Sampler,
                    BindingKind::ComparisonSampler => gpu::BindingKind::ComparisonSampler,
                };
                gpu::BindingLayoutEntry::new(spec.binding, vis, kind)
            })
            .collect();
        let layout = device.bind_group_layout(&entries).unwrap();

        // Two distinct untextured materials share the exact same @group(1) BindGroup & sort ID!
        let (ga, slot_a, sort_a) = cache
            .material_storage_forward_group(&device, &store, uid_untex_a, &layout)
            .unwrap();
        let (gb, slot_b, sort_b) = cache
            .material_storage_forward_group(&device, &store, uid_untex_b, &layout)
            .unwrap();
        assert!(
            ga.same_resource(&gb),
            "untextured materials must share one @group(1) BindGroup"
        );
        assert_eq!(sort_a, sort_b);
        assert_ne!(slot_a, slot_b);

        // Two distinct materials sharing the same texture also share one @group(1) BindGroup.
        let (gc, slot_c, sort_c) = cache
            .material_storage_forward_group(&device, &store, uid_tex_c, &layout)
            .unwrap();
        let (gd, slot_d, sort_d) = cache
            .material_storage_forward_group(&device, &store, uid_tex_d, &layout)
            .unwrap();
        assert!(
            gc.same_resource(&gd),
            "materials with identical textures must share one @group(1) BindGroup"
        );
        assert_eq!(sort_c, sort_d);
        assert_ne!(slot_c, slot_d);
        assert!(!ga.same_resource(&gc));
        assert_ne!(sort_a, sort_c);

        // Hot-swapping tex_uid bumps monotonic version -> rebuilds shared textured group.
        store.upsert_texture(tex_uid, make_tex([0, 0, 255, 255]));
        let (gc_new, _, _) = cache
            .material_storage_forward_group(&device, &store, uid_tex_c, &layout)
            .unwrap();
        assert!(
            !gc.same_resource(&gc_new),
            "texture hot-swap must invalidate shared @group(1) via monotonic version"
        );

        // clear_material_bind_groups() drops cached groups cleanly.
        assert!(cache.material_storage_group_cache_len() > 0);
        cache.clear_material_bind_groups();
        assert_eq!(cache.material_storage_group_cache_len(), 0);
        let (ga_rebuilt, _, _) = cache
            .material_storage_forward_group(&device, &store, uid_untex_a, &layout)
            .unwrap();
        assert!(!ga.same_resource(&ga_rebuilt));
    }

    #[test]
    fn deferred_compatible_classifies_single_model_vs_mutually_exclusive_combos() {
        use crate::fileloader::pbr::{MapInfo, MapSlot, PbrFeatures};

        let tex = Some(AssetUid::deterministic("test.cache", "/tex/slot"));
        let map = |slot: MapSlot| {
            let mut m = std::collections::BTreeMap::new();
            m.insert(
                slot,
                MapInfo {
                    texture: tex,
                    ..Default::default()
                },
            );
            m
        };

        // Single-model PBR materials all fit cleanly in Scheme 2A's fixed 4-RT GBuffer.
        assert!(is_deferred_compatible(&MaterialAsset::default_pbr()));

        let mut unlit_combo = MaterialAsset::default_pbr();
        unlit_combo.clearcoat = 1.0;
        unlit_combo.pbr = Some(Box::new(PbrFeatures {
            unlit: true,
            sheen_color: [1.0; 3],
            ..Default::default()
        }));
        assert!(is_deferred_compatible(&unlit_combo));

        let mut coat_mapped = MaterialAsset::default_pbr();
        coat_mapped.clearcoat = 0.8;
        coat_mapped.coat_roughness = 0.2;
        coat_mapped.pbr = Some(Box::new(PbrFeatures {
            maps: map(MapSlot::CoatNormal),
            ..Default::default()
        }));
        assert!(is_deferred_compatible(&coat_mapped));

        let mut cloth_foliage = MaterialAsset::default_pbr();
        cloth_foliage.translucency = 0.4;
        cloth_foliage.pbr = Some(Box::new(PbrFeatures {
            sheen_color: [0.8, 0.4, 0.3],
            sheen_roughness: 0.5,
            ..Default::default()
        }));
        assert!(is_deferred_compatible(&cloth_foliage));

        let mut aniso_coat = MaterialAsset::default_pbr();
        aniso_coat.clearcoat = 0.6;
        aniso_coat.pbr = Some(Box::new(PbrFeatures {
            anisotropy: 0.7,
            retroreflection: 0.3,
            ..Default::default()
        }));
        assert!(is_deferred_compatible(&aniso_coat));

        let mut iridescence = MaterialAsset::default_pbr();
        iridescence.pbr = Some(Box::new(PbrFeatures {
            iridescence: 0.9,
            ..Default::default()
        }));
        assert!(is_deferred_compatible(&iridescence));

        // Mutually exclusive multi-lobe combinations route per-draw to ForwardOpaqueExtras.
        let mut coat_plus_cloth = MaterialAsset::default_pbr();
        coat_plus_cloth.clearcoat = 0.8;
        coat_plus_cloth.pbr = Some(Box::new(PbrFeatures {
            sheen_color: [0.9, 0.5, 0.3],
            ..Default::default()
        }));
        assert!(!is_deferred_compatible(&coat_plus_cloth));

        let mut aniso_plus_cloth = MaterialAsset::default_pbr();
        aniso_plus_cloth.pbr = Some(Box::new(PbrFeatures {
            anisotropy: 0.6,
            sheen_color: [0.5, 0.5, 0.5],
            ..Default::default()
        }));
        assert!(!is_deferred_compatible(&aniso_plus_cloth));

        let mut aniso_plus_coat_normal = MaterialAsset::default_pbr();
        aniso_plus_coat_normal.clearcoat = 0.8;
        aniso_plus_coat_normal.pbr = Some(Box::new(PbrFeatures {
            anisotropy: 0.5,
            maps: map(MapSlot::CoatNormal),
            ..Default::default()
        }));
        assert!(!is_deferred_compatible(&aniso_plus_coat_normal));

        let mut coat_normal_plus_irid = MaterialAsset::default_pbr();
        coat_normal_plus_irid.clearcoat = 0.8;
        coat_normal_plus_irid.pbr = Some(Box::new(PbrFeatures {
            iridescence: 0.7,
            maps: map(MapSlot::CoatNormal),
            ..Default::default()
        }));
        assert!(!is_deferred_compatible(&coat_normal_plus_irid));

        let mut coat_plus_foliage = MaterialAsset::default_pbr();
        coat_plus_foliage.clearcoat = 0.8;
        coat_plus_foliage.translucency = 0.5;
        assert!(!is_deferred_compatible(&coat_plus_foliage));
    }
}
