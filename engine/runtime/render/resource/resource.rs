//! Persistent GPU resource cache (`GpuResourceCache`): meshes, textures, IBLs, engine fallback
//! views/samplers, GPU skinning cache, and delegated `MaterialBindGroupCache` / `MaterialHeap`.

pub mod decode;

use crate::fileloader::{
    cooked::{
        CookedTextureDimension, FilterMode, IblAsset, Lightmap, MeshAsset, ResolvedMaterialV2,
        SamplerConfig, SubMesh, TextureAssetRef, WrapMode,
    },
    shader::{Binding, BindingKind},
    shader_v2::{MaterialLayout, TextureFallback},
    uid::{AssetUid, ResourceKind, builtin_uids},
};
use crate::foundation::{Error, Result};
use crate::render::material::{MaterialBindGroupCache, MaterialHeap};
use crate::render::scene_draw::shadow_blocks::ShadowBlocks;
use crate::render::skinning::SkinBounds;
use crate::residency::GpuResidencyEvent;
use crate::rhi::{gfx, gpu};
use crate::scene::{AssetHandle, AssetStore};
use std::collections::HashMap;
use std::sync::Arc;

// Match the ownership of the underlying RHI buffer handles.
#[cfg(target_arch = "wasm32")]
pub(crate) type SharedGpuMesh = std::rc::Rc<GpuMesh>;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type SharedGpuMesh = std::sync::Arc<GpuMesh>;

struct CachedMesh {
    gpu: SharedGpuMesh,
    shadow_blocks: Option<Arc<ShadowBlocks>>,
}

#[derive(Clone)]
pub(crate) struct GpuMorphData {
    pub offsets: gfx::Buffer,
    pub offsets_bytes: u64,
    pub deltas: gfx::Buffer,
    pub deltas_bytes: u64,
    pub target_count: u32,
    pub envelopes: Arc<[[f32; 3]]>,
}

#[derive(Clone)]
pub struct GpuMesh {
    pub(crate) allocation:Option<Arc<crate::render::driven::arena::Slice>>,
    pub hybrid: Option<Arc<crate::fileloader::hybrid::HybridGeometry>>,
    pub(crate) weights: Option<(gfx::Buffer, usize, u64)>,
    pub(crate) morph: Option<GpuMorphData>,
    pub(crate) skin_bounds: Option<Arc<SkinBounds>>,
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
    pub vram_bytes: u64,
}

pub struct GpuTexture {
    pub version: u64,
    pub dimension: CookedTextureDimension,
    /// Retained after CPU texture eviction, including compressed fallback uploads.
    pub supports_dual_state_lightmap: bool,
    pub texture: gfx::Texture,
    pub view: gfx::TextureView,
    pub sampler: gfx::Sampler,
    pub format: gfx::Format,
    pub vram_bytes: u64,
}

pub struct GpuIbl {
    pub version: u64,
    pub skybox_view: gfx::TextureView,
    pub irradiance_view: gfx::TextureView,
    pub prefilter_view: gfx::TextureView,
    pub prefilter_max_mip: f32,
    pub brdf_lut_view: gfx::TextureView,
    pub irradiance_volume: Option<gfx::Buffer>,
    pub local_reflections_offset: u32,
    pub sampler: gfx::Sampler,
    pub vram_bytes: u64,
    _textures: Vec<gfx::Texture>,
}

pub const GPU_RETIRE_IN_FLIGHT_FRAMES: u64 = 3;

#[allow(dead_code)]
enum RetiredGpuObject {
    Mesh(SharedGpuMesh),
    Texture(GpuTexture),
    Ibl(GpuIbl),
    BindGroup(gfx::Bindings),
}

struct RetiredEntry {
    retire_after_frame: u64,
    vram_bytes: u64,
    _object: RetiredGpuObject,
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
    pub(crate) rigid_templates: HashMap<u64, crate::render::view::queue::RigidTemplate>,
    geometry:crate::render::driven::arena::Arena,
    pub(crate) skinning: crate::render::skinning::SkinCache,
    device_id: Option<gfx::DeviceId>,
    meshes: HashMap<AssetUid, CachedMesh>,
    textures: HashMap<AssetUid, GpuTexture>,
    ibls: HashMap<AssetUid, GpuIbl>,
    materials: MaterialBindGroupCache,
    fallbacks: Option<FallbackGpuResources>,
    pub release_cpu_textures_after_upload: bool,
    retire_queue: Vec<RetiredEntry>,
    current_frame: u64,
    active_vram_bytes: u64,
    retired_vram_bytes: u64,
    residency_events: Vec<GpuResidencyEvent>,
}

impl GpuResourceCache {
    pub fn ensure_device(&mut self, device: &dyn gpu::Device) -> Result<()> {
        if self.device_id != Some(device.id()) {
            self.meshes.clear();
            self.rigid_templates.clear();
            self.geometry=Default::default();
            self.skinning = Default::default();
            self.textures.clear();
            self.ibls.clear();
            self.materials.reset_device();
            self.retire_queue.clear();
            self.residency_events.clear();
            self.active_vram_bytes = 0;
            self.retired_vram_bytes = 0;
            self.fallbacks = Some(create_fallbacks(device)?);
            self.device_id = Some(device.id());
        }
        Ok(())
    }

    fn retire_object(&mut self, vram_bytes: u64, object: RetiredGpuObject) {
        self.retired_vram_bytes = self.retired_vram_bytes.saturating_add(vram_bytes);
        self.retire_queue.push(RetiredEntry {
            retire_after_frame: self
                .current_frame
                .saturating_add(GPU_RETIRE_IN_FLIGHT_FRAMES),
            vram_bytes,
            _object: object,
        });
    }

    /// Releases deferred GPU objects whose in-flight frame fence has elapsed.
    pub fn advance_frame(&mut self, frame_id: u64) -> usize {
        self.current_frame = frame_id;
        let before = self.retire_queue.len();
        let mut freed_bytes = 0_u64;
        self.retire_queue.retain(|entry| {
            if frame_id >= entry.retire_after_frame {
                freed_bytes = freed_bytes.saturating_add(entry.vram_bytes);
                false
            } else {
                true
            }
        });
        self.retired_vram_bytes = self.retired_vram_bytes.saturating_sub(freed_bytes);
        before.saturating_sub(self.retire_queue.len())
    }

    /// Evicts a single non-builtin GPU asset cleanly via the frame-safe retire queue and
    /// invalidates any dependent `@group(1)` material BindGroups.
    pub fn evict_uid(&mut self, kind: ResourceKind, uid: AssetUid) -> bool {
        self.rigid_templates.clear();
        if builtin_uids::is_builtin(uid) {
            return false;
        }
        match kind {
            ResourceKind::Mesh => {
                let Some(old) = self.meshes.remove(&uid) else {
                    return false;
                };
                let version = old.gpu.version;
                let bytes = old.gpu.vram_bytes;
                self.active_vram_bytes = self.active_vram_bytes.saturating_sub(bytes);
                self.retire_object(bytes, RetiredGpuObject::Mesh(old.gpu));
                self.residency_events
                    .push(GpuResidencyEvent::RemovedVersion { uid, kind, version });
                true
            }
            ResourceKind::Texture => {
                let Some(old) = self.textures.remove(&uid) else {
                    return false;
                };
                let version = old.version;
                let bytes = old.vram_bytes;
                self.active_vram_bytes = self.active_vram_bytes.saturating_sub(bytes);
                self.retire_object(bytes, RetiredGpuObject::Texture(old));
                for bindings in self.materials.invalidate_texture_groups(uid) {
                    self.retire_object(0, RetiredGpuObject::BindGroup(bindings));
                }
                self.residency_events
                    .push(GpuResidencyEvent::RemovedVersion { uid, kind, version });
                true
            }
            ResourceKind::Ibl => {
                let Some(old) = self.ibls.remove(&uid) else {
                    return false;
                };
                let version = old.version;
                let bytes = old.vram_bytes;
                self.active_vram_bytes = self.active_vram_bytes.saturating_sub(bytes);
                self.retire_object(bytes, RetiredGpuObject::Ibl(old));
                self.residency_events
                    .push(GpuResidencyEvent::RemovedVersion { uid, kind, version });
                true
            }
            ResourceKind::Material => {
                let evicted = self.materials.evict_material(uid);
                if evicted {
                    self.residency_events
                        .push(GpuResidencyEvent::Evicted { uid, kind });
                }
                evicted
            }
            _ => false,
        }
    }

    pub fn drain_residency_events(&mut self) -> Vec<GpuResidencyEvent> {
        std::mem::take(&mut self.residency_events)
    }

    pub(crate) fn finish_preupload(
        &mut self,
        uid: AssetUid,
        kind: ResourceKind,
        version: u64,
        result: Result<()>,
    ) {
        if let Err(error) = result {
            self.residency_events.push(GpuResidencyEvent::Failed {
                uid,
                kind,
                version,
                message: error.to_string(),
            });
            return;
        }
        // A fresh lifecycle manager can reuse an existing render cache. Cache hits
        // need the same acknowledgement as newly uploaded resources.
        let resident = match kind {
            ResourceKind::Mesh => self
                .meshes
                .get(&uid)
                .map(|m| (m.gpu.version, m.gpu.vram_bytes)),
            ResourceKind::Texture => self.textures.get(&uid).map(|g| (g.version, g.vram_bytes)),
            ResourceKind::Ibl => self.ibls.get(&uid).map(|g| (g.version, g.vram_bytes)),
            _ => None,
        };
        if let Some((version, vram_bytes)) = resident
            && !matches!(self.residency_events.last(), Some(GpuResidencyEvent::Ready { uid: u, kind: k, version: v, .. })
                if *u == uid && *k == kind && *v == version)
        {
            self.residency_events.push(GpuResidencyEvent::Ready {
                uid,
                kind,
                version,
                vram_bytes,
            });
        }
    }

    pub(crate) fn geometry_page_bytes(&self) -> u64 {
        self.geometry.reserved_bytes()
    }

    pub fn active_vram_bytes(&self) -> u64 {
        self.active_vram_bytes
    }

    pub fn retired_vram_bytes(&self) -> u64 {
        self.retired_vram_bytes
    }

    pub fn retired_object_count(&self) -> usize {
        self.retire_queue.len()
    }

    /// Clears all cached `@group(1)` material BindGroups. Must be called on `reset_shaders()`
    /// so old `BindGroupLayout` references are dropped cleanly.
    pub fn clear_material_bind_groups(&mut self) {
        self.materials.clear_bind_groups();
    }

    /// Clears the global `MaterialHeap` and cached `@group(1)` BindGroups.
    pub fn clear_material_heap(&mut self) {
        self.materials.clear_heap();
    }

    pub fn material_heap(&self) -> &MaterialHeap {
        self.materials.heap()
    }

    pub fn material_heap_mut(&mut self) -> &mut MaterialHeap {
        self.materials.heap_mut()
    }

    #[inline]
    pub fn material_group_cache_len(&self) -> usize {
        self.materials.group_cache_len()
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
        self.cache_mesh(device, handle.uid, ver, &asset).map(Some)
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
        self.cache_mesh(device, uid, ver, &asset)
    }

    fn cache_mesh(
        &mut self,
        device: &dyn gpu::Device,
        uid: AssetUid,
        ver: u64,
        asset: &MeshAsset,
    ) -> Result<&SharedGpuMesh> {
        let needs_upload = self.meshes.get(&uid).is_none_or(|m| m.gpu.version != ver);
        if needs_upload {
            let mesh = CachedMesh {
                gpu: SharedGpuMesh::new(upload_mesh(device, ver, asset,&mut self.geometry)?),
                shadow_blocks: ShadowBlocks::build(asset).map(Arc::new),
            };
            let vram_bytes = mesh.gpu.vram_bytes;
            if let Some(old) = self.meshes.insert(uid, mesh) {
                let old_bytes = old.gpu.vram_bytes;
                self.active_vram_bytes = self.active_vram_bytes.saturating_sub(old_bytes);
                self.retire_object(old_bytes, RetiredGpuObject::Mesh(old.gpu));
            }
            self.active_vram_bytes = self.active_vram_bytes.saturating_add(vram_bytes);
            self.residency_events.push(GpuResidencyEvent::Ready {
                uid,
                kind: ResourceKind::Mesh,
                version: ver,
                vram_bytes,
            });
        }
        Ok(&self.meshes[&uid].gpu)
    }

    pub(crate) fn shadow_blocks(
        &self,
        uid: AssetUid,
        mesh: &SharedGpuMesh,
    ) -> Option<Arc<ShadowBlocks>> {
        // A different view may have replaced this UID since the queue was collected.
        let cached = self.meshes.get(&uid)?;
        if !SharedGpuMesh::ptr_eq(&cached.gpu, mesh) {
            return None;
        }
        cached.shadow_blocks.clone()
    }

    pub fn texture_by_uid(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        uid: AssetUid,
    ) -> Result<Option<&GpuTexture>> {
        let mut replaced = None;
        let _ = get_or_upload_texture(
            &mut self.textures,
            &mut self.active_vram_bytes,
            &mut self.retired_vram_bytes,
            &mut self.retire_queue,
            &mut self.residency_events,
            self.current_frame,
            self.release_cpu_textures_after_upload,
            device,
            store,
            uid,
            &mut replaced,
        )?;
        if let Some((tex_uid, new_ver)) = replaced {
            for bindings in self.materials.invalidate_stale_texture_groups(tex_uid, new_ver) {
                self.retire_object(0, RetiredGpuObject::BindGroup(bindings));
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
        let gpu_tex = self
            .ensure_device(device)
            .and_then(|_| upload_texture(device, version, asset))
            .inspect_err(|error| {
                self.residency_events.push(GpuResidencyEvent::Failed {
                    uid,
                    kind: ResourceKind::Texture,
                    version,
                    message: error.to_string(),
                })
            })?;
        let vram_bytes = gpu_tex.vram_bytes;
        if let Some(old) = self.textures.insert(uid, gpu_tex) {
            let old_bytes = old.vram_bytes;
            self.active_vram_bytes = self.active_vram_bytes.saturating_sub(old_bytes);
            self.retire_object(old_bytes, RetiredGpuObject::Texture(old));
            for bindings in self.materials.invalidate_stale_texture_groups(uid, version) {
                self.retire_object(0, RetiredGpuObject::BindGroup(bindings));
            }
        }
        self.active_vram_bytes = self.active_vram_bytes.saturating_add(vram_bytes);
        self.residency_events.push(GpuResidencyEvent::Ready {
            uid,
            kind: ResourceKind::Texture,
            version,
            vram_bytes,
        });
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
            let vram_bytes = gpu_ibl.vram_bytes;
            if let Some(old) = self.ibls.insert(uid, gpu_ibl) {
                let old_bytes = old.vram_bytes;
                self.active_vram_bytes = self.active_vram_bytes.saturating_sub(old_bytes);
                self.retire_object(old_bytes, RetiredGpuObject::Ibl(old));
            }
            self.active_vram_bytes = self.active_vram_bytes.saturating_add(vram_bytes);
            self.residency_events.push(GpuResidencyEvent::Ready {
                uid,
                kind: ResourceKind::Ibl,
                version: cur_ver,
                vram_bytes,
            });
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
        MaterialBindGroupCache::resolve_material_asset(store, uid)
    }

    /// Reflection-driven sync of one Material 2.0 instance into the global `MaterialHeap`.
    pub fn sync_material_v2(
        &mut self,
        store: &AssetStore,
        uid: AssetUid,
        layout: &MaterialLayout,
    ) -> Result<(AssetUid, u64, Arc<ResolvedMaterialV2>, u32)> {
        self.materials.sync_material_v2(store, uid, layout)
    }

    /// Flushes all dirty qwords in the single global `MaterialHeap` in coalesced runs.
    pub fn flush_material_heap(
        &mut self,
        device: &dyn gpu::Device,
    ) -> Result<Option<(gfx::Buffer, u64)>> {
        self.materials.flush_material_heap(device)
    }

    /// 100% reflection-driven `@group(1)` Material BindGroup builder & cache.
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
        let fb = self.fallbacks.as_ref().expect("ensure_device called");
        let empty_bind_group = fb.empty_bind_group.clone();
        let textures = &mut self.textures;
        let active_vram_bytes = &mut self.active_vram_bytes;
        let retired_vram_bytes = &mut self.retired_vram_bytes;
        let retire_queue = &mut self.retire_queue;
        let residency_events = &mut self.residency_events;
        let current_frame = self.current_frame;
        let release_cpu = self.release_cpu_textures_after_upload;
        let mut replaced_textures: Vec<(AssetUid, u64)> = Vec::new();
        let built = self.materials.build_group1(
            device,
            store,
            uid,
            material_layout,
            group1_layout,
            group1_bindings,
            &empty_bind_group,
            |tex_uid| {
                let mut replaced = None;
                let tex = get_or_upload_texture(
                    textures,
                    active_vram_bytes,
                    retired_vram_bytes,
                    retire_queue,
                    residency_events,
                    current_frame,
                    release_cpu,
                    device,
                    store,
                    tex_uid,
                    &mut replaced,
                )?;
                if let Some(pair) = replaced {
                    replaced_textures.push(pair);
                }
                Ok(tex.map(|t| (t.view.clone(), t.dimension, t.version)))
            },
            |kind, fb_kind| fallback_view_from(fb, kind, fb_kind),
        )?;
        for (tex_uid, new_ver) in replaced_textures {
            for bindings in self
                .materials
                .invalidate_stale_texture_groups(tex_uid, new_ver)
            {
                self.retire_object(0, RetiredGpuObject::BindGroup(bindings));
            }
        }
        Ok(built)
    }

    /// Builds a `@group(1)` Material BindGroup with transient parameter overrides (e.g. Volume
    /// `custom_post` blended `tint`/`intensity`), storing the overridden bytes in a stable
    /// `MaterialHeap` slot keyed by `override_uid` so shared material assets stay untouched.
    #[allow(clippy::too_many_arguments)]
    pub fn material_v2_group_with_overrides(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        override_uid: AssetUid,
        asset: &ResolvedMaterialV2,
        material_layout: &MaterialLayout,
        group1_layout: &gpu::BindGroupLayout,
        group1_bindings: &[Binding],
    ) -> Result<(gfx::Bindings, u32, u32)> {
        let needs_heap = group1_bindings
            .iter()
            .any(|b| matches!(b.kind, BindingKind::Storage { .. } | BindingKind::Uniform));
        let (qword_offset, heap_binding) = if needs_heap {
            let packed = material_layout.pack_material_bytes(&asset.params);
            let mut h = crate::foundation::binary::Blake3::new();
            h.update(&packed);
            let content_ver = u64::from_le_bytes(h.finalize()[..8].try_into().unwrap());
            let qword_offset = self.materials.sync_material_bytes(
                override_uid,
                content_ver,
                material_layout.layout_hash,
                &packed,
            );
            let (heap_buf, heap_gen) = self
                .flush_material_heap(device)?
                .ok_or_else(|| Error("MaterialHeap not allocated".into()))?;
            (qword_offset, Some((heap_buf, heap_gen)))
        } else {
            (0u32, None)
        };
        self.material_v2_group_presynced(
            device,
            store,
            asset,
            qword_offset,
            heap_binding.as_ref(),
            material_layout,
            group1_layout,
            group1_bindings,
        )
    }

    /// Reflection-driven `@group(1)` Material BindGroup builder & cache reusing an already-synced
    /// `ResolvedMaterialV2` and once-flushed `MaterialHeap` buffer (zero redundant heap sync/flush).
    #[allow(clippy::too_many_arguments)]
    pub fn material_v2_group_presynced(
        &mut self,
        device: &dyn gpu::Device,
        store: &AssetStore,
        asset: &ResolvedMaterialV2,
        qword_offset: u32,
        heap_binding: Option<&(gfx::Buffer, u64)>,
        material_layout: &MaterialLayout,
        group1_layout: &gpu::BindGroupLayout,
        group1_bindings: &[Binding],
    ) -> Result<(gfx::Bindings, u32, u32)> {
        let fb = self.fallbacks.as_ref().expect("ensure_device called");
        let empty_bind_group = fb.empty_bind_group.clone();
        let textures = &mut self.textures;
        let active_vram_bytes = &mut self.active_vram_bytes;
        let retired_vram_bytes = &mut self.retired_vram_bytes;
        let retire_queue = &mut self.retire_queue;
        let residency_events = &mut self.residency_events;
        let current_frame = self.current_frame;
        let release_cpu = self.release_cpu_textures_after_upload;
        let mut replaced_textures: Vec<(AssetUid, u64)> = Vec::new();
        let built = self.materials.build_group1_presynced(
            device,
            asset,
            qword_offset,
            heap_binding,
            material_layout,
            group1_layout,
            group1_bindings,
            &empty_bind_group,
            |tex_uid| {
                let mut replaced = None;
                let tex = get_or_upload_texture(
                    textures,
                    active_vram_bytes,
                    retired_vram_bytes,
                    retire_queue,
                    residency_events,
                    current_frame,
                    release_cpu,
                    device,
                    store,
                    tex_uid,
                    &mut replaced,
                )?;
                if let Some(pair) = replaced {
                    replaced_textures.push(pair);
                }
                Ok(tex.map(|t| (t.view.clone(), t.dimension, t.version)))
            },
            |kind, fb_kind| fallback_view_from(fb, kind, fb_kind),
        )?;
        for (tex_uid, new_ver) in replaced_textures {
            for bindings in self
                .materials
                .invalidate_stale_texture_groups(tex_uid, new_ver)
            {
                self.retire_object(0, RetiredGpuObject::BindGroup(bindings));
            }
        }
        Ok(built)
    }
}

#[allow(clippy::too_many_arguments)]
fn get_or_upload_texture<'a>(
    textures: &'a mut HashMap<AssetUid, GpuTexture>,
    active_vram_bytes: &mut u64,
    retired_vram_bytes: &mut u64,
    retire_queue: &mut Vec<RetiredEntry>,
    residency_events: &mut Vec<GpuResidencyEvent>,
    current_frame: u64,
    release_cpu_textures_after_upload: bool,
    device: &dyn gpu::Device,
    store: &AssetStore,
    uid: AssetUid,
    replaced_out: &mut Option<(AssetUid, u64)>,
) -> Result<Option<&'a GpuTexture>> {
    let Some(ver) = store.texture_version(uid) else {
        return Ok(None);
    };
    let needs_upload = textures.get(&uid).is_none_or(|g| g.version != ver);
    if needs_upload {
        let Some((cur_ver, asset)) = store.get_texture_by_uid(uid) else {
            return Ok(textures.get(&uid));
        };
        let gpu_tex = upload_texture(device, cur_ver, &asset.as_borrowed())?;
        let vram_bytes = gpu_tex.vram_bytes;
        if let Some(old) = textures.insert(uid, gpu_tex) {
            let old_bytes = old.vram_bytes;
            *active_vram_bytes = active_vram_bytes.saturating_sub(old_bytes);
            *retired_vram_bytes = retired_vram_bytes.saturating_add(old_bytes);
            retire_queue.push(RetiredEntry {
                retire_after_frame: current_frame.saturating_add(GPU_RETIRE_IN_FLIGHT_FRAMES),
                vram_bytes: old_bytes,
                _object: RetiredGpuObject::Texture(old),
            });
            *replaced_out = Some((uid, cur_ver));
        }
        *active_vram_bytes = active_vram_bytes.saturating_add(vram_bytes);
        residency_events.push(GpuResidencyEvent::Ready {
            uid,
            kind: ResourceKind::Texture,
            version: cur_ver,
            vram_bytes,
        });
        if release_cpu_textures_after_upload {
            store.release_texture_payload(uid, cur_ver);
        }
    }
    Ok(textures.get(&uid))
}

fn fallback_view_from(
    fb: &FallbackGpuResources,
    kind: BindingKind,
    fb_kind: TextureFallback,
) -> (gfx::TextureView, u8) {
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

    // One zero vec4 doubles as a disabled irradiance volume (gain = 0).
    let empty_tiles = device.buffer(16, gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST)?;
    device.upload_buffer(&empty_tiles, 0, &[0; 16])?;
    Ok(FallbackGpuResources {
        empty_tiles,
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

fn upload_mesh(device: &dyn gpu::Device, version: u64, asset: &MeshAsset, arena:&mut crate::render::driven::arena::Arena) -> Result<GpuMesh> {
    let mut vbytes =
        Vec::with_capacity(asset.vertices.len() * crate::fileloader::cooked::MeshVertex::STRIDE);
    for v in &asset.vertices {
        v.write_bytes(&mut vbytes);
    }
    let ibytes: Vec<u8> = asset.ordered_indices().iter().flat_map(|i| i.to_le_bytes()).collect();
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
    let mut morph = None;
    let mut morph_vram = 0u64;
    if let Some(morphs) = asset.morph_targets.as_ref().filter(|m| !m.is_empty()) {
        usage |= gpu::BufferUsage::STORAGE;
        let csr = morphs.pack_vertex_csr_gpu(asset.vertices.len())?;
        let offset_bytes: Vec<u8> = csr
            .vertex_offsets
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let offsets = device.buffer(
            offset_bytes.len() as u64,
            gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
        )?;
        device.upload_buffer(&offsets, 0, &offset_bytes)?;
        let delta_bytes: Vec<u8> = if csr.deltas_packed.is_empty() {
            vec![0u8; 16]
        } else {
            csr.deltas_packed
                .iter()
                .flat_map(|v| v.iter().flat_map(|f| f.to_le_bytes()))
                .collect()
        };
        let deltas = device.buffer(
            delta_bytes.len() as u64,
            gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
        )?;
        device.upload_buffer(&deltas, 0, &delta_bytes)?;
        let offsets_bytes = offset_bytes.len() as u64;
        let deltas_bytes = delta_bytes.len() as u64;
        morph_vram = offsets_bytes.saturating_add(deltas_bytes);
        let envelopes: Arc<[[f32; 3]]> = Arc::from(morphs.per_target_max_abs_delta());
        morph = Some(GpuMorphData {
            offsets,
            offsets_bytes,
            deltas,
            deltas_bytes,
            target_count: morphs.target_count() as u32,
            envelopes,
        });
    }
    let allocation=if weights.is_none()&&morph.is_none()&&let Some(tree)=asset.hybrid.as_ref(){
        arena.upload(device,&vbytes,&ibytes,tree)?
    }else{None};
    let (vertex_buffer,index_buffer)=if let Some(slice)=&allocation{
        (slice.page.buffer.clone(),slice.page.buffer.clone())
    }else{
    let vertex_buffer = device.buffer(vbytes.len() as u64, usage)?;
    device.upload_buffer(&vertex_buffer, 0, &vbytes)?;
    let index_buffer = device.buffer(
        ibytes.len() as u64,
        gpu::BufferUsage::INDEX | gpu::BufferUsage::COPY_DST,
    )?;
    device.upload_buffer(&index_buffer, 0, &ibytes)?;

        (vertex_buffer,index_buffer)
    };
    let weight_bytes = weights.as_ref().map_or(0, |(_, _, b)| *b);
    let vram_bytes = allocation.as_ref().map_or((vbytes.len()+ibytes.len()) as u64,|a|a.bytes())
        .saturating_add(weight_bytes)
        .saturating_add(morph_vram);
    let skin_bounds = SkinBounds::build(asset)
        .map(|b| {
            if let Some(m) = &morph {
                b.with_morph_envelopes(&m.envelopes)
            } else {
                b
            }
        })
        .map(Arc::new);
    Ok(GpuMesh {
        allocation,
        hybrid: asset.hybrid.clone(),
        weights,
        morph,
        skin_bounds,
        version,
        vertex_buffer,
        prev_vertex_buffer: None,
        vertex_bytes: vbytes.len() as u64,
        index_buffer,
        index_bytes: ibytes.len() as u64,
        submeshes: asset.submeshes.clone(),
        aabb_min: asset.aabb_min,
        aabb_max: asset.aabb_max,
        vram_bytes,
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

    let mut vram_bytes = 0_u64;
    for (mip_idx, mip) in asset.mips.iter().enumerate() {
        let per_layer_src = asset.format.layer_byte_len(mip.width, mip.height)?;
        for layer in 0..asset.layers {
            let start = layer as usize * per_layer_src;
            let slice = &mip.data[start..start + per_layer_src];
            if decode_fallback {
                let decoded =
                    decode::decode_compressed_fallback(slice, mip.width, mip.height, asset.format);
                vram_bytes = vram_bytes.saturating_add(decoded.len() as u64);
                device.upload_texture_mip(
                    &texture,
                    mip_idx as u32,
                    layer,
                    mip.width,
                    mip.height,
                    &decoded,
                )?;
            } else {
                vram_bytes = vram_bytes.saturating_add(slice.len() as u64);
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
        supports_dual_state_lightmap: Lightmap::supports_dual_state(
            asset.dimension,
            asset.format,
            asset.width,
        ),
        texture,
        view,
        sampler,
        format: upload_fmt,
        vram_bytes,
    })
}

fn upload_ibl(device: &dyn gpu::Device, version: u64, asset: &IblAsset) -> Result<GpuIbl> {
    let sky = upload_texture(device, version, &asset.skybox.as_borrowed())?;
    let irr = upload_texture(device, version, &asset.irradiance.as_borrowed())?;
    let pre = upload_texture(device, version, &asset.prefilter.as_borrowed())?;
    let lut = upload_texture(device, version, &asset.brdf_lut.as_borrowed())?;
    // A single storage binding covers both optional datasets. A reflection-only
    // IBL starts with a zero diffuse gain, just like the empty fallback buffer.
    let mut local_reflections_offset = 0;
    let (irradiance_volume, volume_bytes) = if asset.irradiance_volume.is_some()
        || asset.local_reflections.is_some()
    {
        let grid = asset
            .irradiance_volume
            .as_ref()
            .map_or(&[0u8; 16][..], |v| v.gpu_bytes());
        let atlas = asset
            .local_reflections
            .as_ref()
            .map_or(&[][..], |v| v.gpu_bytes());
        let size = (grid.len() + atlas.len()) as u64;
        let buffer = device.buffer(size, gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST)?;
        device.upload_buffer(&buffer, 0, grid)?;
        if !atlas.is_empty() {
            local_reflections_offset = (grid.len() / 16) as u32;
            device.upload_buffer(&buffer, grid.len() as u64, atlas)?;
        }
        (Some(buffer), size)
    } else {
        (None, 0)
    };
    let vram_bytes = sky
        .vram_bytes
        .saturating_add(irr.vram_bytes)
        .saturating_add(pre.vram_bytes)
        .saturating_add(lut.vram_bytes)
        .saturating_add(volume_bytes);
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
        irradiance_volume,
        local_reflections_offset,
        sampler,
        vram_bytes,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::{
        CookedPixelFormat, CookedTextureDimension, TextureAsset, TextureMip,
    };
    use crate::render::graph::tests::FakeDevice;

    #[test]
    fn shadow_blocks_follow_the_uploaded_mesh_across_replacement_and_eviction() {
        let device = FakeDevice::default_wgpu_like();
        let mut cache = GpuResourceCache::default();
        cache.ensure_device(&device).unwrap();
        let uid = AssetUid::deterministic("test", "shadow_blocks");
        let store = AssetStore::default();
        let mut mesh = crate::scene::assets::fallback_cube_mesh();
        mesh.indices = [0, 1, 2].repeat(16_384);
        mesh.submeshes[0].index_count = mesh.indices.len() as u32;
        let handle = store.upsert_mesh(uid, Arc::new(mesh.clone()));
        let gpu = cache.shared_mesh(&device, &store, handle).unwrap().clone();
        let blocks = cache.shadow_blocks(uid, &gpu).unwrap();
        let same = cache
            .try_shared_mesh(&device, &store, handle)
            .unwrap()
            .unwrap()
            .clone();
        assert!(Arc::ptr_eq(
            &blocks,
            &cache.shadow_blocks(uid, &same).unwrap()
        ));

        mesh.vertices[0].position[0] *= -1.;
        let handle = store.upsert_mesh(uid, Arc::new(mesh));
        let replaced = cache.shared_mesh(&device, &store, handle).unwrap().clone();
        assert!(cache.shadow_blocks(uid, &gpu).is_none());
        assert!(!Arc::ptr_eq(
            &blocks,
            &cache.shadow_blocks(uid, &replaced).unwrap()
        ));
        assert!(cache.evict_uid(ResourceKind::Mesh, uid));
        assert!(cache.shadow_blocks(uid, &replaced).is_none());
    }

    #[test]
    fn material_heap_recycles_evicted_blocks_and_gpu_retire_queue_defers_vram_release() {
        let device = FakeDevice::default_wgpu_like();
        let mut cache = GpuResourceCache::default();
        cache.ensure_device(&device).unwrap();

        // 1. MaterialHeap free-list reuse via evict_uid(ResourceKind::Material, uid).
        let uid_a = AssetUid::deterministic("test", "mat_a");
        let uid_b = AssetUid::deterministic("test", "mat_b");
        let uid_c = AssetUid::deterministic("test", "mat_c");
        let payload = vec![0xAA_u8; 64];
        let off_a = cache.material_heap_mut().upsert(uid_a, 1, 1, &payload);
        let _off_b = cache.material_heap_mut().upsert(uid_b, 1, 1, &payload);
        assert!(cache.evict_uid(ResourceKind::Material, uid_a));
        let off_c = cache.material_heap_mut().upsert(uid_c, 1, 1, &payload);
        assert_eq!(off_c, off_a, "evicted MaterialHeap block must be reused");
        let mat_events = cache.drain_residency_events();
        assert!(mat_events.iter().any(|e| matches!(
            e,
            GpuResidencyEvent::Evicted { uid, kind } if *uid == uid_a && *kind == ResourceKind::Material
        )));

        // 2. Mesh + Texture upload -> GpuResidencyEvent::Ready -> deferred retire -> advance_frame release.
        let store = AssetStore::default();
        let mesh_uid = AssetUid::deterministic("test", "stream_mesh");
        let tex_uid = AssetUid::deterministic("test", "stream_tex");
        let m_handle = store.upsert_mesh(
            mesh_uid,
            Arc::new(crate::scene::assets::fallback_cube_mesh()),
        );
        let tex = TextureAsset {
            width: 4,
            height: 4,
            layers: 1,
            dimension: CookedTextureDimension::D2,
            format: CookedPixelFormat::Rgba8Unorm,
            sampler: SamplerConfig::default(),
            mips: vec![TextureMip {
                width: 4,
                height: 4,
                data: vec![255; 4 * 4 * 4],
            }],
        };
        store.upsert_texture(tex_uid, Arc::new(tex));

        assert!(
            cache
                .try_shared_mesh(&device, &store, m_handle)
                .unwrap()
                .is_some()
        );
        assert!(
            cache
                .texture_by_uid(&device, &store, tex_uid)
                .unwrap()
                .is_some()
        );
        let active_before = cache.active_vram_bytes();
        assert!(active_before > 0);
        let ready_events = cache.drain_residency_events();
        assert!(ready_events.iter().any(|e| matches!(
            e,
            GpuResidencyEvent::Ready { uid, kind: ResourceKind::Mesh, vram_bytes, .. }
                if *uid == mesh_uid && *vram_bytes > 0
        )));
        assert!(ready_events.iter().any(|e| matches!(
            e,
            GpuResidencyEvent::Ready { uid, kind: ResourceKind::Texture, vram_bytes: 64, .. }
                if *uid == tex_uid
        )));

        cache.advance_frame(10);
        assert!(cache.evict_uid(ResourceKind::Mesh, mesh_uid));
        assert!(cache.evict_uid(ResourceKind::Texture, tex_uid));
        assert_eq!(cache.active_vram_bytes(), 0);
        assert_eq!(cache.retired_vram_bytes(), active_before);
        assert_eq!(cache.retired_object_count(), 2);
        assert_eq!(
            cache.drain_residency_events(),
            [
                GpuResidencyEvent::RemovedVersion {
                    uid: mesh_uid,
                    kind: ResourceKind::Mesh,
                    version: 1
                },
                GpuResidencyEvent::RemovedVersion {
                    uid: tex_uid,
                    kind: ResourceKind::Texture,
                    version: 1
                },
            ]
        );

        // Objects must stay retired until frame 10 + GPU_RETIRE_IN_FLIGHT_FRAMES (13).
        assert_eq!(cache.advance_frame(12), 0);
        assert_eq!(cache.retired_vram_bytes(), active_before);
        assert_eq!(cache.advance_frame(13), 2);
        assert_eq!(cache.retired_vram_bytes(), 0);
        assert_eq!(cache.retired_object_count(), 0);

        // Builtin eviction is ignored.
        assert!(!cache.evict_uid(ResourceKind::Mesh, builtin_uids::cube_mesh()));
    }
}
