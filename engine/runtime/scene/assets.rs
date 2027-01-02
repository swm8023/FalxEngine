use crate::fileloader::{
    cooked::{
        AnimationClipAsset, BehaviorAsset, CellAsset, CookedAsset, FontAsset, IblAsset, MeshAsset,
        MeshVertex, ResolvedMaterialV2, SceneAsset, SubMesh, TextureAsset, UiLayoutAsset,
        WorldManifest,
    },
    material_v2::{MaterialRenderState, MaterialSamplerDesc, ParamValue},
    shader_v2::{MaterialLayout, ShaderLibraryV2},
    uid::{AssetUid, ResourceKind, builtin_uids},
};
use crate::foundation::collections::HashMap;
use std::{
    collections::VecDeque,
    fmt,
    hash::{Hash, Hasher},
    marker::PhantomData,
    sync::{Arc, Mutex, RwLock, Weak},
};

/// Reflected shader metadata cached in `AssetStore` so `DynamicMaterial` validates parameter/slot
/// names, value types, and `DOUBLE_SIDED` keyword constraints in O(1) at runtime.
#[derive(Clone, Debug)]
pub struct ShaderMaterialSchema {
    pub layout: MaterialLayout,
    pub has_double_sided_keyword: bool,
}

/// Lightweight indirect handle referencing a slot inside `AssetStore` / `GpuResourceCache`.
/// Updating the underlying asset content swaps the slot payload in place without dirtying entities.
pub struct AssetHandle<T> {
    pub slot: u32,
    pub uid: AssetUid,
    _marker: PhantomData<fn() -> T>,
}

impl<T> AssetHandle<T> {
    /// Authoring and file decoding need only the UID. A live World resolves a
    /// slot against its own AssetStore when the component is instantiated.
    pub(crate) fn unresolved(uid: AssetUid) -> Self {
        Self {
            slot: u32::MAX,
            uid,
            _marker: PhantomData,
        }
    }
}

impl<T> Clone for AssetHandle<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for AssetHandle<T> {}
impl<T> PartialEq for AssetHandle<T> {
    fn eq(&self, other: &Self) -> bool {
        self.slot == other.slot && self.uid == other.uid
    }
}
impl<T> Eq for AssetHandle<T> {}
impl<T> Hash for AssetHandle<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.slot.hash(state);
        self.uid.hash(state);
    }
}
impl<T> fmt::Debug for AssetHandle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AssetHandle(slot={}, uid={})", self.slot, self.uid)
    }
}

struct SlotEntry<T> {
    version: u64,
    resident: bool,
    data: Option<Arc<T>>,
    cpu_bytes: u64,
}

const BINDING_HISTORY: usize = 2048;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BindingCursor {
    pub store: usize,
    pub meshes: u64,
    pub materials: u64,
    textures: u64,
}

struct SlotTable<T, const TRACK_BINDINGS: bool = false> {
    uid_to_slot: HashMap<AssetUid, u32>,
    slots: Vec<SlotEntry<T>>,
    generation: u64,
    changes: VecDeque<AssetUid>,
    total_cpu_bytes: u64,
}

impl<T, const TRACK_BINDINGS: bool> Default for SlotTable<T, TRACK_BINDINGS> {
    fn default() -> Self {
        Self {
            uid_to_slot: HashMap::new(),
            slots: Vec::new(),
            generation: 0,
            changes: VecDeque::new(),
            total_cpu_bytes: 0,
        }
    }
}

impl<T, const TRACK_BINDINGS: bool> SlotTable<T, TRACK_BINDINGS> {
    fn changed(&mut self, uid: AssetUid) {
        self.generation = self.generation.wrapping_add(1).max(1);
        if TRACK_BINDINGS {
            if self.changes.len() == BINDING_HISTORY {
                self.changes.pop_front();
            }
            self.changes.push_back(uid);
        }
    }

    fn changes_since(&self, previous: u64) -> Option<impl Iterator<Item = AssetUid> + '_> {
        let count = self.generation.checked_sub(previous)?;
        if count > self.changes.len() as u64 {
            return None;
        }
        Some(
            self.changes
                .iter()
                .skip(self.changes.len() - count as usize)
                .copied(),
        )
    }

    fn handle(&mut self, uid: AssetUid) -> AssetHandle<T> {
        let slot = *self.uid_to_slot.entry(uid).or_insert_with(|| {
            let idx = self.slots.len() as u32;
            self.slots.push(SlotEntry {
                version: 0,
                resident: false,
                data: None,
                cpu_bytes: 0,
            });
            idx
        });
        AssetHandle {
            slot,
            uid,
            _marker: PhantomData,
        }
    }

    fn upsert(&mut self, uid: AssetUid, asset: Arc<T>, cpu_bytes: u64) -> AssetHandle<T> {
        let h = self.handle(uid);
        let entry = &mut self.slots[h.slot as usize];
        self.total_cpu_bytes = self
            .total_cpu_bytes
            .saturating_sub(entry.cpu_bytes)
            .saturating_add(cpu_bytes);
        entry.version = entry.version.wrapping_add(1).max(1);
        entry.resident = true;
        entry.data = Some(asset);
        entry.cpu_bytes = cpu_bytes;
        self.changed(uid);
        h
    }

    fn next_version(&self, uid: AssetUid) -> u64 {
        self.uid_to_slot.get(&uid).map_or(1, |&index| {
            self.slots[index as usize].version.wrapping_add(1).max(1)
        })
    }

    fn bump_version_without_payload(&mut self, uid: AssetUid) -> u64 {
        let h = self.handle(uid);
        let entry = &mut self.slots[h.slot as usize];
        self.total_cpu_bytes = self.total_cpu_bytes.saturating_sub(entry.cpu_bytes);
        entry.version = entry.version.wrapping_add(1).max(1);
        entry.resident = true;
        entry.data = None;
        entry.cpu_bytes = 0;
        let version = entry.version;
        self.changed(uid);
        version
    }

    fn get(&self, handle: AssetHandle<T>) -> Option<(u64, Arc<T>)> {
        let entry = self.slots.get(handle.slot as usize)?;
        if !entry.resident {
            return None;
        }
        entry.data.as_ref().map(|a| (entry.version, Arc::clone(a)))
    }

    fn get_by_uid(&self, uid: AssetUid) -> Option<(u64, Arc<T>)> {
        let &slot = self.uid_to_slot.get(&uid)?;
        let entry = self.slots.get(slot as usize)?;
        if !entry.resident {
            return None;
        }
        entry.data.as_ref().map(|a| (entry.version, Arc::clone(a)))
    }

    fn version_by_uid(&self, uid: AssetUid) -> Option<u64> {
        let &slot = self.uid_to_slot.get(&uid)?;
        let entry = self.slots.get(slot as usize)?;
        (entry.resident && entry.version > 0).then_some(entry.version)
    }

    fn version(&self, handle: AssetHandle<T>) -> Option<u64> {
        let entry = self.slots.get(handle.slot as usize)?;
        (entry.resident && entry.version > 0).then_some(entry.version)
    }

    fn release_payload_if_version(&mut self, uid: AssetUid, expected_version: u64) {
        if let Some(&slot) = self.uid_to_slot.get(&uid)
            && let Some(entry) = self.slots.get_mut(slot as usize)
            && entry.resident
            && entry.version == expected_version
        {
            self.total_cpu_bytes = self.total_cpu_bytes.saturating_sub(entry.cpu_bytes);
            entry.data = None;
            entry.cpu_bytes = 0;
        }
    }

    /// Evicts a non-builtin asset slot cleanly while preserving monotonic version numbers
    /// (preventing ABA stale GPU cache hits on subsequent reload).
    fn evict(&mut self, uid: AssetUid) -> bool {
        if builtin_uids::is_builtin(uid) {
            return false;
        }
        let Some(&slot) = self.uid_to_slot.get(&uid) else {
            return false;
        };
        let Some(entry) = self.slots.get_mut(slot as usize) else {
            return false;
        };
        if !entry.resident && entry.data.is_none() {
            return false;
        }
        self.total_cpu_bytes = self.total_cpu_bytes.saturating_sub(entry.cpu_bytes);
        entry.resident = false;
        entry.data = None;
        entry.cpu_bytes = 0;
        entry.version = entry.version.wrapping_add(1).max(1);
        self.changed(uid);
        true
    }

    fn cpu_bytes_of(&self, uid: AssetUid) -> u64 {
        self.uid_to_slot
            .get(&uid)
            .and_then(|&slot| self.slots.get(slot as usize))
            .map_or(0, |e| e.cpu_bytes)
    }

    fn is_resident(&self, uid: AssetUid) -> bool {
        self.uid_to_slot
            .get(&uid)
            .and_then(|&slot| self.slots.get(slot as usize))
            .is_some_and(|e| e.resident)
    }
}

fn estimate_mesh_bytes(m: &MeshAsset) -> u64 {
    let verts = (m.vertices.len() as u64) * (std::mem::size_of::<MeshVertex>() as u64);
    let idx = (m.indices.len() as u64) * 4;
    let weights = m.binding.as_ref().map_or(0, |b| {
        (b.weights.len() as u64) * 32 + (b.rig.nodes.len() as u64) * 128
    });
    verts + idx + weights + (m.submeshes.len() as u64) * 96
        + m.hybrid.as_ref().map_or(0, |h| h.bytes())
}

fn estimate_texture_bytes(t: &TextureAsset) -> u64 {
    t.mips.iter().map(|m| m.data.len() as u64).sum()
}

fn estimate_ibl_bytes(i: &IblAsset) -> u64 {
    estimate_texture_bytes(&i.skybox)
        + estimate_texture_bytes(&i.irradiance)
        + estimate_texture_bytes(&i.prefilter)
        + estimate_texture_bytes(&i.brdf_lut)
        + i.irradiance_volume
            .as_ref()
            .map_or(0, |v| v.gpu_bytes().len() as u64)
        + i.local_reflections
            .as_ref()
            .map_or(0, |v| v.gpu_bytes().len() as u64)
}

fn estimate_material_bytes(m: &ResolvedMaterialV2) -> u64 {
    256 + (m.params.len() as u64) * 64 + (m.textures.len() as u64) * 48
}

fn estimate_animation_bytes(a: &AnimationClipAsset) -> u64 {
    a.tracks
        .iter()
        .map(|t| {
            (t.times.len() as u64) * 4 + (t.values.len() as u64) * 16 + t.target_node.len() as u64
        })
        .sum::<u64>()
        + 64
}

fn estimate_scene_bytes(s: &SceneAsset) -> u64 {
    256 + (s.entities.len() as u64) * 256
}

fn estimate_ui_layout_bytes(u: &UiLayoutAsset) -> u64 {
    256 + (u.nodes.len() as u64) * 256
}

fn estimate_behavior_bytes(b: &BehaviorAsset) -> u64 {
    128 + b.name.len() as u64 + (b.properties.len() as u64) * 64
}

fn estimate_font_bytes(f: &FontAsset) -> u64 {
    f.bytes.len() as u64
}

fn estimate_world_manifest_bytes(w: &WorldManifest) -> u64 {
    256 + (w.cells.len() as u64) * 128 + (w.groups.len() as u64) * 96
}

fn estimate_cell_bytes(s: &CellAsset) -> u64 {
    cell_capacity(
        s,
        cfg!(all(feature = "multi_threaded", not(target_arch = "wasm32"))),
    )
}

fn cell_capacity(s: &CellAsset, parallel: bool) -> u64 {
    use crate::fileloader::ecs_asset::Record;
    use crate::foundation::tasks::{ComputeTaskPool, ParallelSlice};
    use serde_json::Value;

    // Files retain decoded Records during grace. The small component maps and
    // nested objects generally occupy one BTreeMap leaf each. Account for
    // key/value storage even when that leaf has only one live field. This is
    // a budget estimate, not allocator introspection or a wire-format limit.
    fn fields<'a>(entries: impl ExactSizeIterator<Item = (&'a String, &'a Value)>) -> usize {
        let len = entries.len();
        if len == 0 {
            return 0;
        }
        let slots = len.max(11);
        slots * size_of::<(String, Value)>()
            + 2 * size_of::<usize>()
            + entries
                .map(|(key, value)| key.capacity() + payload(value))
                .sum::<usize>()
    }
    fn payload(value: &Value) -> usize {
        match value {
            Value::String(text) => text.capacity(),
            Value::Object(object) => fields(object.iter()),
            Value::Array(items) => {
                items.capacity() * size_of::<Value>() + items.iter().map(payload).sum::<usize>()
            }
            _ => 0,
        }
    }
    fn buffer<T>(v: &Vec<T>) -> usize {
        v.capacity() * size_of::<T>()
    }
    // Walk each decoded allocation exactly once, before taking the Store lock.
    // Keep the small source preview path serial.
    let charge = |rows: &[Record]| {
        rows.iter()
            .map(|row| fields(row.components.iter()))
            .sum::<usize>()
    };
    let rows = &s.entities;
    let components = if parallel && rows.len() >= 192 && ComputeTaskPool::get().thread_num() > 1 {
        let pool = ComputeTaskPool::get();
        let size = rows.len().div_ceil(pool.thread_num()).max(64);
        rows.par_chunk_map(pool, size, |_, chunk| charge(chunk))
            .into_iter()
            .sum::<usize>()
    } else {
        charge(rows)
    };
    (size_of::<CellAsset>()
        + 2 * size_of::<usize>()
        + s.name.capacity()
        + buffer(&s.asset_summary)
        + buffer(rows)
        + components) as u64
}

use crate::fileloader::mount::{ColumnCell, ColumnMap, ColumnObject};
use crate::foundation::{Error, Result, ensure};

enum CellPayload {
    Source(Arc<CellAsset>),
    Columns(ColumnObject),
}

impl AssetStoreInner {
    fn remove_map(&mut self, uid: AssetUid) {
        if let Some((_, m)) = self.world_manifests.get_by_uid(uid)
            && self
                .maps
                .get(&m.persistent_cell)
                .is_some_and(|f| f.uid == uid)
        {
            self.maps.remove(&m.persistent_cell);
        }
    }
}

#[derive(Default)]
struct AssetStoreInner {
    volume_cache: std::sync::Weak<crate::fileloader::volume::VolumeCache>,
    meshes: SlotTable<MeshAsset, true>,
    textures: SlotTable<TextureAsset, true>,
    texture_dims: HashMap<AssetUid, [u32; 2]>,
    ibls: SlotTable<IblAsset>,
    materials: SlotTable<ResolvedMaterialV2, true>,
    shader_schemas: HashMap<AssetUid, Arc<ShaderMaterialSchema>>,
    shader_schemas_signature: Option<[u8; 32]>,
    dynamic_packed_bytes: HashMap<AssetUid, (u64, u64, Arc<[u8]>)>,
    retired_dynamic_materials: Arc<Mutex<Vec<AssetUid>>>,
    animations: SlotTable<AnimationClipAsset>,
    graphs: SlotTable<crate::animation::Program>,
    volume_types: SlotTable<crate::fileloader::volume::VolumeAsset>,
    volume_profiles: SlotTable<crate::fileloader::volume::VolumeAsset>,
    scenes: SlotTable<SceneAsset>,
    ui_layouts: SlotTable<UiLayoutAsset>,
    behaviors: SlotTable<BehaviorAsset>,
    fonts: SlotTable<FontAsset>,
    world_manifests: SlotTable<WorldManifest>,
    scene_manifests: HashMap<AssetUid, AssetUid>,
    cells: SlotTable<CellPayload>,
    maps: HashMap<AssetUid, ColumnMap>,
}

/// Thread-safe runtime store of cooked CPU assets shared across `World`, `RenderScene`, and `GpuResourceCache`.
#[derive(Clone, crate::ecs::Resource)]
pub struct AssetStore {
    inner: Arc<RwLock<AssetStoreInner>>,
}

impl Default for AssetStore {
    fn default() -> Self {
        let store = Self {
            inner: Arc::new(RwLock::new(AssetStoreInner::default())),
        };
        store.install_builtins();
        store
    }
}

impl AssetStore {
    /// The cache owns an AssetStore clone. A weak link here avoids retaining the store.
    pub(crate) fn volume_cache(&self) -> Arc<crate::fileloader::volume::VolumeCache> {
        use crate::fileloader::volume::{VolumeCache, VolumeRegistry};
        let mut store = self.inner.write().unwrap();
        if let Some(cache) = store.volume_cache.upgrade() {
            return cache;
        }
        let cache = VolumeCache::new(self.clone(), VolumeRegistry::builtins());
        store.volume_cache = Arc::downgrade(&cache);
        cache
    }

    fn install_builtins(&self) {
        self.upsert_mesh(builtin_uids::cube_mesh(), Arc::new(fallback_cube_mesh()));
        self.upsert_mesh(builtin_uids::plane_mesh(), Arc::new(fallback_plane_mesh()));
        self.upsert_mesh(
            builtin_uids::sphere_mesh(),
            Arc::new(fallback_sphere_mesh()),
        );
        self.upsert_material(
            builtin_uids::default_material(),
            Arc::new(ResolvedMaterialV2::default_standard_lit()),
        );
        self.upsert_material(
            builtin_uids::default_unlit_material(),
            Arc::new(ResolvedMaterialV2::default_unlit()),
        );
    }

    /// Includes unresolved and evicted slots. A descriptor-only installation
    /// must not create any entries here.
    pub fn mesh_slot_count(&self) -> usize {
        self.inner.read().unwrap().meshes.slots.len()
    }

    pub fn mesh_handle(&self, uid: AssetUid) -> AssetHandle<MeshAsset> {
        self.inner.write().unwrap().meshes.handle(uid)
    }
    pub fn texture_handle(&self, uid: AssetUid) -> AssetHandle<TextureAsset> {
        self.inner.write().unwrap().textures.handle(uid)
    }
    pub fn ibl_handle(&self, uid: AssetUid) -> AssetHandle<IblAsset> {
        self.inner.write().unwrap().ibls.handle(uid)
    }
    pub fn material_handle(&self, uid: AssetUid) -> AssetHandle<ResolvedMaterialV2> {
        self.inner.write().unwrap().materials.handle(uid)
    }
    pub fn animation_handle(&self, uid: AssetUid) -> AssetHandle<AnimationClipAsset> {
        self.inner.write().unwrap().animations.handle(uid)
    }
    pub fn ui_layout_handle(&self, uid: AssetUid) -> AssetHandle<UiLayoutAsset> {
        self.inner.write().unwrap().ui_layouts.handle(uid)
    }
    pub fn behavior_handle(&self, uid: AssetUid) -> AssetHandle<BehaviorAsset> {
        self.inner.write().unwrap().behaviors.handle(uid)
    }
    pub fn font_handle(&self, uid: AssetUid) -> AssetHandle<FontAsset> {
        self.inner.write().unwrap().fonts.handle(uid)
    }

    pub fn upsert_mesh(&self, uid: AssetUid, asset: Arc<MeshAsset>) -> AssetHandle<MeshAsset> {
        let bytes = estimate_mesh_bytes(&asset);
        self.inner.write().unwrap().meshes.upsert(uid, asset, bytes)
    }
    pub fn upsert_texture(
        &self,
        uid: AssetUid,
        asset: Arc<TextureAsset>,
    ) -> AssetHandle<TextureAsset> {
        let bytes = estimate_texture_bytes(&asset);
        let mut guard = self.inner.write().unwrap();
        guard.texture_dims.insert(uid, [asset.width, asset.height]);
        guard.textures.upsert(uid, asset, bytes)
    }
    pub fn upsert_ibl(&self, uid: AssetUid, asset: Arc<IblAsset>) -> AssetHandle<IblAsset> {
        let bytes = estimate_ibl_bytes(&asset);
        self.inner.write().unwrap().ibls.upsert(uid, asset, bytes)
    }
    pub fn upsert_material(
        &self,
        uid: AssetUid,
        asset: Arc<ResolvedMaterialV2>,
    ) -> AssetHandle<ResolvedMaterialV2> {
        let bytes = estimate_material_bytes(&asset);
        let mut guard = self.inner.write().unwrap();
        guard.dynamic_packed_bytes.remove(&uid);
        guard.materials.upsert(uid, asset, bytes)
    }

    /// Registers reflected `MaterialLayout` and keyword metadata for all shaders in `lib` so
    /// `DynamicMaterial` validates parameter/texture/sampler names, types, and `DOUBLE_SIDED`.
    pub fn register_shader_library(&self, lib: &ShaderLibraryV2) {
        self.register_shader_library_with_signature(lib, lib.content_signature());
    }

    pub(crate) fn register_shader_library_with_signature(
        &self,
        lib: &ShaderLibraryV2,
        signature: [u8; 32],
    ) {
        if self.inner.read().unwrap().shader_schemas_signature == Some(signature) {
            return;
        }
        let mut guard = self.inner.write().unwrap();
        if guard.shader_schemas_signature == Some(signature) {
            return;
        }
        for shader in &lib.shaders {
            let has_double_sided = shader.default_keywords.contains_key("DOUBLE_SIDED")
                || shader
                    .variants
                    .iter()
                    .any(|v| v.values.contains_key("DOUBLE_SIDED"));
            guard.shader_schemas.insert(
                shader.uid,
                Arc::new(ShaderMaterialSchema {
                    layout: shader.layout.clone(),
                    has_double_sided_keyword: has_double_sided,
                }),
            );
        }
        guard.shader_schemas_signature = Some(signature);
    }

    /// Registers or replaces a single shader's reflected `MaterialLayout` metadata.
    pub fn register_shader_layout(
        &self,
        shader_uid: AssetUid,
        layout: MaterialLayout,
        has_double_sided_keyword: bool,
    ) {
        self.inner.write().unwrap().shader_schemas.insert(
            shader_uid,
            Arc::new(ShaderMaterialSchema {
                layout,
                has_double_sided_keyword,
            }),
        );
    }

    pub fn shader_material_schema(&self, shader_uid: AssetUid) -> Option<Arc<ShaderMaterialSchema>> {
        self.inner
            .read()
            .unwrap()
            .shader_schemas
            .get(&shader_uid)
            .cloned()
    }

    pub(crate) fn dynamic_material_retirement(&self) -> Weak<Mutex<Vec<AssetUid>>> {
        Arc::downgrade(&self.inner.read().unwrap().retired_dynamic_materials)
    }

    /// Drains all `DynamicMaterial` UIDs whose handles have been dropped, evicts their CPU
    /// `AssetStore` slots, and returns the evicted UIDs so the renderer can immediately reclaim
    /// their GPU `MaterialHeap` blocks.
    pub fn drain_retired_dynamic_materials(&self) -> Vec<AssetUid> {
        let queue = {
            let guard = self.inner.read().unwrap();
            Arc::clone(&guard.retired_dynamic_materials)
        };
        let pending = {
            let mut q = queue.lock().unwrap();
            if q.is_empty() {
                return Vec::new();
            }
            std::mem::take(&mut *q)
        };
        let mut guard = self.inner.write().unwrap();
        let mut evicted = Vec::with_capacity(pending.len());
        for uid in pending {
            guard.dynamic_packed_bytes.remove(&uid);
            if guard.materials.evict(uid) {
                evicted.push(uid);
            }
        }
        evicted
    }

    /// Fast-path batch update for `DynamicMaterial` scalar/texture/sampler/render-state edits.
    /// Acquires a single write lock, mutates the stored `Arc<ResolvedMaterialV2>` in place when
    /// uniquely owned (avoiding 4-`BTreeMap` cloning on steady scalar frames), bumps version once,
    /// and caches optional pre-packed `MaterialHeap` bytes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_dynamic_material_batch(
        &self,
        uid: AssetUid,
        fallback_base: &Arc<ResolvedMaterialV2>,
        params: &[(String, ParamValue)],
        textures: &[(String, Option<AssetUid>)],
        samplers: &[(String, MaterialSamplerDesc)],
        render_state: Option<MaterialRenderState>,
        packed: Option<(u64, Arc<[u8]>)>,
    ) {
        let mut guard = self.inner.write().unwrap();
        let h = guard.materials.handle(uid);
        let entry = &mut guard.materials.slots[h.slot as usize];
        let old_bytes = entry.cpu_bytes;
        let data = entry
            .data
            .get_or_insert_with(|| Arc::clone(fallback_base));
        let mat = Arc::make_mut(data);
        for (k, v) in params {
            mat.params.insert(k.clone(), v.clone());
        }
        for (k, v) in textures {
            mat.textures.insert(k.clone(), *v);
        }
        for (k, v) in samplers {
            mat.samplers.insert(k.clone(), *v);
        }
        if let Some(rs) = render_state {
            mat.render_state = rs;
        }
        let new_bytes = estimate_material_bytes(mat);
        entry.cpu_bytes = new_bytes;
        entry.resident = true;
        entry.version = entry.version.wrapping_add(1).max(1);
        let version = entry.version;
        guard.materials.total_cpu_bytes = guard
            .materials
            .total_cpu_bytes
            .saturating_sub(old_bytes)
            .saturating_add(new_bytes);
        guard.materials.changed(uid);
        if let Some((layout_hash, bytes)) = packed {
            guard
                .dynamic_packed_bytes
                .insert(uid, (layout_hash, version, bytes));
        } else {
            guard.dynamic_packed_bytes.remove(&uid);
        }
    }

    pub(crate) fn upsert_material_with_packed(
        &self,
        uid: AssetUid,
        asset: Arc<ResolvedMaterialV2>,
        packed: Option<(u64, Arc<[u8]>)>,
    ) -> AssetHandle<ResolvedMaterialV2> {
        let bytes = estimate_material_bytes(&asset);
        let mut guard = self.inner.write().unwrap();
        let handle = guard.materials.upsert(uid, asset, bytes);
        let version = guard.materials.slots[handle.slot as usize].version;
        if let Some((layout_hash, buf)) = packed {
            guard
                .dynamic_packed_bytes
                .insert(uid, (layout_hash, version, buf));
        } else {
            guard.dynamic_packed_bytes.remove(&uid);
        }
        handle
    }

    pub(crate) fn dynamic_packed_bytes(
        &self,
        uid: AssetUid,
        layout_hash: u64,
        version: u64,
    ) -> Option<Arc<[u8]>> {
        let guard = self.inner.read().unwrap();
        let (h, v, bytes) = guard.dynamic_packed_bytes.get(&uid)?;
        (*h == layout_hash && *v == version).then(|| Arc::clone(bytes))
    }
    pub fn upsert_animation(
        &self,
        uid: AssetUid,
        asset: Arc<AnimationClipAsset>,
    ) -> AssetHandle<AnimationClipAsset> {
        let bytes = estimate_animation_bytes(&asset);
        self.inner
            .write()
            .unwrap()
            .animations
            .upsert(uid, asset, bytes)
    }
    pub fn upsert_scene(&self, uid: AssetUid, asset: Arc<SceneAsset>) -> AssetHandle<SceneAsset> {
        let bytes = estimate_scene_bytes(&asset);
        self.inner.write().unwrap().scenes.upsert(uid, asset, bytes)
    }
    pub fn upsert_ui_layout(
        &self,
        uid: AssetUid,
        asset: Arc<UiLayoutAsset>,
    ) -> AssetHandle<UiLayoutAsset> {
        let bytes = estimate_ui_layout_bytes(&asset);
        self.inner
            .write()
            .unwrap()
            .ui_layouts
            .upsert(uid, asset, bytes)
    }
    pub fn upsert_behavior(
        &self,
        uid: AssetUid,
        asset: Arc<BehaviorAsset>,
    ) -> AssetHandle<BehaviorAsset> {
        let bytes = estimate_behavior_bytes(&asset);
        self.inner
            .write()
            .unwrap()
            .behaviors
            .upsert(uid, asset, bytes)
    }
    pub fn upsert_font(&self, uid: AssetUid, asset: Arc<FontAsset>) -> AssetHandle<FontAsset> {
        let bytes = estimate_font_bytes(&asset);
        self.inner.write().unwrap().fonts.upsert(uid, asset, bytes)
    }
    /// Register the published or Play entry point without opening any of its Cells.
    pub fn register_world_manifest(&self, scene_uid: AssetUid, manifest_uid: AssetUid) {
        self.inner
            .write()
            .unwrap()
            .scene_manifests
            .insert(scene_uid, manifest_uid);
    }

    pub fn unregister_world_manifest(&self, scene_uid: AssetUid) {
        self.inner
            .write()
            .unwrap()
            .scene_manifests
            .remove(&scene_uid);
    }

    pub fn manifest_for_scene(&self, scene_uid: AssetUid) -> Option<AssetUid> {
        self.inner
            .read()
            .unwrap()
            .scene_manifests
            .get(&scene_uid)
            .copied()
    }

    /// Check a placement's address and revision under one read lock. Only
    /// mounting needs an owning reference to the scene or manifest payload.
    pub(super) fn level_entry(
        &self,
        scene: AssetUid,
        editing: bool,
    ) -> (AssetUid, ResourceKind, Option<u64>) {
        let assets = self.inner.read().unwrap();
        if !editing && let Some(&id) = assets.scene_manifests.get(&scene) {
            return (
                id,
                ResourceKind::WorldManifest,
                assets.world_manifests.version_by_uid(id),
            );
        }
        (
            scene,
            ResourceKind::Scene,
            assets.scenes.version_by_uid(scene),
        )
    }

    pub fn upsert_world_manifest(
        &self,
        uid: AssetUid,
        asset: Arc<WorldManifest>,
    ) -> AssetHandle<WorldManifest> {
        let bytes = estimate_world_manifest_bytes(&asset);
        let mut a = self.inner.write().unwrap();
        a.remove_map(uid);
        a.world_manifests.upsert(uid, asset, bytes)
    }
    pub fn upsert_cell(&self, uid: AssetUid, asset: Arc<CellAsset>) -> AssetHandle<CellAsset> {
        let bytes = estimate_cell_bytes(&asset);
        let mut a = self.inner.write().unwrap();
        let handle = a
            .cells
            .upsert(uid, Arc::new(CellPayload::Source(asset)), bytes);
        AssetHandle {
            slot: handle.slot,
            uid,
            _marker: PhantomData,
        }
    }
    pub fn world_manifest_by_uid(&self, uid: AssetUid) -> Option<(u64, Arc<WorldManifest>)> {
        self.inner.read().unwrap().world_manifests.get_by_uid(uid)
    }
    pub(crate) fn map_key(&self, root: AssetUid) -> Option<AssetUid> {
        self.inner.read().unwrap().maps.get(&root).map(|m| m.uid)
    }

    pub(crate) fn map_cell(&self, m: &WorldManifest, uid: AssetUid) -> Result<Option<ColumnCell>> {
        let a = self.inner.read().unwrap();
        let Some(map) = a.maps.get(&m.persistent_cell) else {
            return Ok(None);
        };
        ensure(
            map.entry().manifest.world_uid == m.world_uid,
            "wrong cached Map",
        )?;
        let (_, data) = a
            .cells
            .get_by_uid(uid)
            .ok_or_else(|| Error(format!("missing versioned Cell {uid}")))?;
        let CellPayload::Columns(object) = data.as_ref() else {
            return Err(Error("expected column data".into()));
        };
        map.bind(uid, object).map(Some)
    }

    pub fn cell_by_uid(&self, uid: AssetUid) -> Option<(u64, Arc<CellAsset>)> {
        let (version, data) = self.inner.read().unwrap().cells.get_by_uid(uid)?;
        match data.as_ref() {
            CellPayload::Source(cell) => Some((version, cell.clone())),
            CellPayload::Columns(_) => None,
        }
    }

    /// Evicts a single non-builtin asset's CPU payload and residency flag while keeping its
    /// slot index stable and monotonic version strictly advancing.
    pub fn evict_uid(&self, kind: ResourceKind, uid: AssetUid) -> bool {
        if builtin_uids::is_builtin(uid) {
            return false;
        }
        let mut guard = self.inner.write().unwrap();
        match kind {
            ResourceKind::Mesh => guard.meshes.evict(uid),
            ResourceKind::Texture => guard.textures.evict(uid),
            ResourceKind::Ibl => guard.ibls.evict(uid),
            ResourceKind::Material => {
                guard.dynamic_packed_bytes.remove(&uid);
                guard.materials.evict(uid)
            }
            ResourceKind::AnimationClip => guard.animations.evict(uid),
            ResourceKind::AnimationGraph => guard.graphs.evict(uid),
            ResourceKind::VolumeType => guard.volume_types.evict(uid),
            ResourceKind::VolumeProfile => guard.volume_profiles.evict(uid),
            ResourceKind::Scene => guard.scenes.evict(uid),
            ResourceKind::UiLayout => guard.ui_layouts.evict(uid),
            ResourceKind::Behavior => guard.behaviors.evict(uid),
            ResourceKind::Font => guard.fonts.evict(uid),
            ResourceKind::WorldManifest => {
                guard.remove_map(uid);
                guard.world_manifests.evict(uid)
            }
            ResourceKind::Cell => guard.cells.evict(uid),
            ResourceKind::ShaderLibrary => false,
        }
    }

    /// A version can outlive the decoded pixels after a successful upload.
    pub(crate) fn has_upload_payload(&self, kind: ResourceKind, uid: AssetUid) -> bool {
        let guard = self.inner.read().unwrap();
        match kind {
            ResourceKind::Mesh => guard.meshes.get_by_uid(uid).is_some(),
            ResourceKind::Texture => guard.textures.get_by_uid(uid).is_some(),
            ResourceKind::Ibl => guard.ibls.get_by_uid(uid).is_some(),
            _ => false,
        }
    }

    pub fn is_resident(&self, kind: ResourceKind, uid: AssetUid) -> bool {
        let guard = self.inner.read().unwrap();
        match kind {
            ResourceKind::Mesh => guard.meshes.is_resident(uid),
            ResourceKind::Texture => guard.textures.is_resident(uid),
            ResourceKind::Ibl => guard.ibls.is_resident(uid),
            ResourceKind::Material => guard.materials.is_resident(uid),
            ResourceKind::AnimationClip => guard.animations.is_resident(uid),
            ResourceKind::AnimationGraph => guard.graphs.is_resident(uid),
            ResourceKind::VolumeType => guard.volume_types.is_resident(uid),
            ResourceKind::VolumeProfile => guard.volume_profiles.is_resident(uid),
            ResourceKind::Scene => guard.scenes.is_resident(uid),
            ResourceKind::UiLayout => guard.ui_layouts.is_resident(uid),
            ResourceKind::Behavior => guard.behaviors.is_resident(uid),
            ResourceKind::Font => guard.fonts.is_resident(uid),
            ResourceKind::WorldManifest => guard.world_manifests.is_resident(uid),
            ResourceKind::Cell => guard.cells.is_resident(uid),
            ResourceKind::ShaderLibrary => false,
        }
    }

    pub fn resident_version(&self, kind: ResourceKind, uid: AssetUid) -> Option<u64> {
        let guard = self.inner.read().unwrap();
        match kind {
            ResourceKind::Mesh => guard.meshes.version_by_uid(uid),
            ResourceKind::Texture => guard.textures.version_by_uid(uid),
            ResourceKind::Ibl => guard.ibls.version_by_uid(uid),
            ResourceKind::Material => guard.materials.version_by_uid(uid),
            ResourceKind::AnimationClip => guard.animations.version_by_uid(uid),
            ResourceKind::AnimationGraph => guard.graphs.version_by_uid(uid),
            ResourceKind::VolumeType => guard.volume_types.version_by_uid(uid),
            ResourceKind::VolumeProfile => guard.volume_profiles.version_by_uid(uid),
            ResourceKind::Scene => guard.scenes.version_by_uid(uid),
            ResourceKind::UiLayout => guard.ui_layouts.version_by_uid(uid),
            ResourceKind::Behavior => guard.behaviors.version_by_uid(uid),
            ResourceKind::Font => guard.fonts.version_by_uid(uid),
            ResourceKind::WorldManifest => guard.world_manifests.version_by_uid(uid),
            ResourceKind::Cell => guard.cells.version_by_uid(uid),
            ResourceKind::ShaderLibrary => None,
        }
    }

    pub fn cpu_bytes_of(&self, kind: ResourceKind, uid: AssetUid) -> u64 {
        let guard = self.inner.read().unwrap();
        match kind {
            ResourceKind::Mesh => guard.meshes.cpu_bytes_of(uid),
            ResourceKind::Texture => guard.textures.cpu_bytes_of(uid),
            ResourceKind::Ibl => guard.ibls.cpu_bytes_of(uid),
            ResourceKind::Material => guard.materials.cpu_bytes_of(uid),
            ResourceKind::AnimationClip => guard.animations.cpu_bytes_of(uid),
            ResourceKind::AnimationGraph => guard.graphs.cpu_bytes_of(uid),
            ResourceKind::VolumeType => guard.volume_types.cpu_bytes_of(uid),
            ResourceKind::VolumeProfile => guard.volume_profiles.cpu_bytes_of(uid),
            ResourceKind::Scene => guard.scenes.cpu_bytes_of(uid),
            ResourceKind::UiLayout => guard.ui_layouts.cpu_bytes_of(uid),
            ResourceKind::Behavior => guard.behaviors.cpu_bytes_of(uid),
            ResourceKind::Font => guard.fonts.cpu_bytes_of(uid),
            ResourceKind::WorldManifest => guard.world_manifests.cpu_bytes_of(uid),
            ResourceKind::Cell => guard.cells.cpu_bytes_of(uid),
            ResourceKind::ShaderLibrary => 0,
        }
    }

    pub fn total_cpu_bytes(&self) -> u64 {
        let guard = self.inner.read().unwrap();
        guard.meshes.total_cpu_bytes
            + guard.textures.total_cpu_bytes
            + guard.ibls.total_cpu_bytes
            + guard.materials.total_cpu_bytes
            + guard.animations.total_cpu_bytes
            + guard.graphs.total_cpu_bytes
            + guard.volume_types.total_cpu_bytes
            + guard.volume_profiles.total_cpu_bytes
            + guard.scenes.total_cpu_bytes
            + guard.ui_layouts.total_cpu_bytes
            + guard.behaviors.total_cpu_bytes
            + guard.fonts.total_cpu_bytes
            + guard.world_manifests.total_cpu_bytes
            + guard.cells.total_cpu_bytes
    }

    /// Inserts or hot-swaps a cooked asset in place without dirtying any scene entities.
    pub fn upsert_cooked(&self, uid: AssetUid, cooked: &CookedAsset) {
        self.upsert_cooked_owned(uid, cooked.clone());
    }

    /// Moves a cooked asset into `AssetStore` without cloning its pixel or mesh buffers.
    pub fn upsert_cooked_owned(&self, uid: AssetUid, cooked: CookedAsset) {
        match cooked {
            CookedAsset::Mesh(m) => {
                self.upsert_mesh(uid, Arc::new(m));
            }
            CookedAsset::Texture(t) => {
                self.upsert_texture(uid, Arc::new(t));
            }
            CookedAsset::Ibl(i) => {
                self.upsert_ibl(uid, Arc::new(i));
            }
            CookedAsset::Material(m) => {
                self.upsert_material(uid, Arc::new(m));
            }
            CookedAsset::Volume(asset) => {
                if asset.source.uid().ok() != Some(uid) {
                    return;
                }
                let bytes = serde_json::to_vec(&asset).map_or(0, |v| v.len() as u64);
                let mut guard = self.inner.write().unwrap();
                let slots = if asset.source.kind() == ResourceKind::VolumeType {
                    &mut guard.volume_types
                } else {
                    &mut guard.volume_profiles
                };
                slots.upsert(uid, Arc::new(asset), bytes);
            }
            CookedAsset::AnimationGraph(p) => {
                let bytes = serde_json::to_vec(&p).map_or(0, |v| v.len() as u64);
                self.inner
                    .write()
                    .unwrap()
                    .graphs
                    .upsert(uid, Arc::new(p), bytes);
            }
            CookedAsset::AnimationClip(a) => {
                self.upsert_animation(uid, Arc::new(a));
            }
            CookedAsset::Scene(s) => {
                self.upsert_scene(uid, Arc::new(s));
            }
            CookedAsset::UiLayout(u) => {
                self.upsert_ui_layout(uid, Arc::new(u));
            }
            CookedAsset::Behavior(s) => {
                self.upsert_behavior(uid, Arc::new(s));
            }
            CookedAsset::Font(f) => {
                self.upsert_font(uid, Arc::new(f));
            }
            CookedAsset::WorldManifest(w) => {
                self.upsert_world_manifest(uid, Arc::new(w));
            }
            CookedAsset::Map(entry) => {
                let mut a = self.inner.write().unwrap();
                a.remove_map(uid);
                let size = estimate_world_manifest_bytes(&entry.manifest) * 2
                    + 128 * entry.hashes.len() as u64;
                a.world_manifests
                    .upsert(uid, Arc::new(entry.manifest.clone()), size);
                let root = entry.manifest.persistent_cell;
                let map = ColumnMap {
                    uid,
                    entry,
                    wire_bytes: size,
                };
                a.maps.insert(root, map);
            }
            CookedAsset::MapCell(object) => {
                let bytes = (object.raw().len() + std::mem::size_of_val(object.resources())) as u64;
                self.inner.write().unwrap().cells.upsert(
                    uid,
                    Arc::new(CellPayload::Columns(object)),
                    bytes,
                );
            }
            CookedAsset::Cell(s) => {
                self.upsert_cell(uid, Arc::new(s));
            }
            CookedAsset::ShaderLibrary(_) => {}
        }
    }

    pub fn load_cooked_batch(&self, items: &[(AssetUid, Arc<CookedAsset>)]) {
        for (uid, asset) in items {
            self.upsert_cooked(*uid, asset);
        }
    }

    pub fn get_mesh(&self, handle: AssetHandle<MeshAsset>) -> Option<(u64, Arc<MeshAsset>)> {
        self.inner.read().unwrap().meshes.get(handle)
    }
    pub fn get_mesh_by_uid(&self, uid: AssetUid) -> Option<(u64, Arc<MeshAsset>)> {
        self.inner.read().unwrap().meshes.get_by_uid(uid)
    }
    pub fn identity(&self) -> usize {
        Arc::as_ptr(&self.inner) as usize
    }
    pub fn mesh_generation(&self) -> u64 {
        self.inner.read().unwrap().meshes.generation
    }
    /// World-local cursors must not consume each other's changes. A new store
    /// or a consumer older than the bounded journal requires a complete check.
    pub(crate) fn binding_changes(
        &self,
        cursor: &mut BindingCursor,
        mut changed: impl FnMut(AssetUid, ResourceKind),
    ) -> bool {
        let guard = self.inner.read().unwrap();
        let previous = *cursor;
        *cursor = BindingCursor {
            store: self.identity(),
            meshes: guard.meshes.generation,
            materials: guard.materials.generation,
            textures: guard.textures.generation,
        };
        if previous.store != cursor.store {
            return false;
        }
        if previous == *cursor {
            return true;
        }
        let (Some(meshes), Some(materials), Some(textures)) = (
            guard.meshes.changes_since(previous.meshes),
            guard.materials.changes_since(previous.materials),
            guard.textures.changes_since(previous.textures),
        ) else {
            return false;
        };
        for uid in meshes {
            changed(uid, ResourceKind::Mesh);
        }
        for uid in materials {
            changed(uid, ResourceKind::Material);
        }
        for uid in textures {
            changed(uid, ResourceKind::Texture);
        }
        true
    }
    pub fn mesh_bounds(&self, handle: AssetHandle<MeshAsset>) -> Option<(u64, [f32; 3], [f32; 3])> {
        let guard = self.inner.read().unwrap();
        let entry = guard.meshes.slots.get(handle.slot as usize)?;
        if !entry.resident {
            return None;
        }
        entry
            .data
            .as_ref()
            .map(|m| (entry.version, m.aabb_min, m.aabb_max))
    }
    pub fn get_texture(
        &self,
        handle: AssetHandle<TextureAsset>,
    ) -> Option<(u64, Arc<TextureAsset>)> {
        self.inner.read().unwrap().textures.get(handle)
    }
    pub fn get_texture_by_uid(&self, uid: AssetUid) -> Option<(u64, Arc<TextureAsset>)> {
        self.inner.read().unwrap().textures.get_by_uid(uid)
    }
    pub fn texture_version(&self, uid: AssetUid) -> Option<u64> {
        self.inner.read().unwrap().textures.version_by_uid(uid)
    }
    pub fn record_texture_dimensions(&self, uid: AssetUid, width: u32, height: u32) {
        self.inner
            .write()
            .unwrap()
            .texture_dims
            .insert(uid, [width, height]);
    }
    pub fn texture_dimensions(&self, uid: AssetUid) -> Option<(u32, u32)> {
        let guard = self.inner.read().unwrap();
        if let Some(&[w, h]) = guard.texture_dims.get(&uid) {
            return Some((w, h));
        }
        guard
            .textures
            .get_by_uid(uid)
            .map(|(_, tex)| (tex.width, tex.height))
    }
    /// Stage an upload from borrowed bytes, then publish the version and dimensions
    /// together. A failed upload must not leave a resident slot without any pixels.
    pub fn install_borrowed_texture(
        &self,
        uid: AssetUid,
        width: u32,
        height: u32,
        upload: impl FnOnce(u64) -> crate::foundation::Result<()>,
    ) -> crate::foundation::Result<u64> {
        let version = self.next_texture_version(uid);
        upload(version)?;
        self.publish_texture_upload(uid, width, height, version)
    }

    /// The GPU owner can stage borrowed pixels without mutating a slot.
    pub(crate) fn next_texture_version(&self, uid: AssetUid) -> u64 {
        self.inner.read().unwrap().textures.next_version(uid)
    }

    /// Publish only the exact version staged by the GPU owner. A concurrent
    /// hot swap or eviction must win over a late upload result.
    pub(crate) fn publish_texture_upload(
        &self,
        uid: AssetUid,
        width: u32,
        height: u32,
        version: u64,
    ) -> crate::foundation::Result<u64> {
        let mut guard = self.inner.write().unwrap();
        crate::foundation::ensure(
            guard.textures.next_version(uid) == version,
            "texture changed during upload",
        )?;
        guard.texture_dims.insert(uid, [width, height]);
        Ok(guard.textures.bump_version_without_payload(uid))
    }
    pub fn release_texture_payload(&self, uid: AssetUid, expected_version: u64) {
        self.inner
            .write()
            .unwrap()
            .textures
            .release_payload_if_version(uid, expected_version);
    }
    pub fn get_ibl(&self, handle: AssetHandle<IblAsset>) -> Option<(u64, Arc<IblAsset>)> {
        self.inner.read().unwrap().ibls.get(handle)
    }
    pub fn ibl_version(&self, handle: AssetHandle<IblAsset>) -> Option<u64> {
        self.inner.read().unwrap().ibls.version(handle)
    }
    pub fn release_ibl_payload(&self, uid: AssetUid, expected_version: u64) {
        self.inner
            .write()
            .unwrap()
            .ibls
            .release_payload_if_version(uid, expected_version);
    }
    pub fn get_material(
        &self,
        handle: AssetHandle<ResolvedMaterialV2>,
    ) -> Option<(u64, Arc<ResolvedMaterialV2>)> {
        self.inner.read().unwrap().materials.get(handle)
    }
    pub fn get_material_by_uid(&self, uid: AssetUid) -> Option<(u64, Arc<ResolvedMaterialV2>)> {
        self.inner.read().unwrap().materials.get_by_uid(uid)
    }
    pub fn volume_by_uid(
        &self,
        uid: AssetUid,
        kind: ResourceKind,
    ) -> Option<(u64, Arc<crate::fileloader::volume::VolumeAsset>)> {
        let guard = self.inner.read().unwrap();
        match kind {
            ResourceKind::VolumeType => guard.volume_types.get_by_uid(uid),
            ResourceKind::VolumeProfile => guard.volume_profiles.get_by_uid(uid),
            _ => None,
        }
    }

    pub fn get_animation_graph_by_uid(
        &self,
        uid: AssetUid,
    ) -> Option<(u64, Arc<crate::animation::Program>)> {
        self.inner.read().unwrap().graphs.get_by_uid(uid)
    }
    pub fn get_animation_by_uid(&self, uid: AssetUid) -> Option<(u64, Arc<AnimationClipAsset>)> {
        self.inner.read().unwrap().animations.get_by_uid(uid)
    }
    pub fn get_animation(
        &self,
        handle: AssetHandle<AnimationClipAsset>,
    ) -> Option<(u64, Arc<AnimationClipAsset>)> {
        self.inner.read().unwrap().animations.get(handle)
    }
    pub fn get_scene_by_uid(&self, uid: AssetUid) -> Option<(u64, Arc<SceneAsset>)> {
        self.inner.read().unwrap().scenes.get_by_uid(uid)
    }
    pub fn get_ui_layout(
        &self,
        handle: AssetHandle<UiLayoutAsset>,
    ) -> Option<(u64, Arc<UiLayoutAsset>)> {
        self.inner.read().unwrap().ui_layouts.get(handle)
    }
    pub fn get_ui_layout_by_uid(&self, uid: AssetUid) -> Option<(u64, Arc<UiLayoutAsset>)> {
        self.inner.read().unwrap().ui_layouts.get_by_uid(uid)
    }
    pub fn get_behavior(
        &self,
        handle: AssetHandle<BehaviorAsset>,
    ) -> Option<(u64, Arc<BehaviorAsset>)> {
        self.inner.read().unwrap().behaviors.get(handle)
    }
    pub fn get_behavior_by_uid(&self, uid: AssetUid) -> Option<(u64, Arc<BehaviorAsset>)> {
        self.inner.read().unwrap().behaviors.get_by_uid(uid)
    }
    pub fn get_font(&self, handle: AssetHandle<FontAsset>) -> Option<(u64, Arc<FontAsset>)> {
        self.inner.read().unwrap().fonts.get(handle)
    }
    pub fn get_font_by_uid(&self, uid: AssetUid) -> Option<(u64, Arc<FontAsset>)> {
        self.inner.read().unwrap().fonts.get_by_uid(uid)
    }
}

type QuadFace = ([f32; 3], [[f32; 3]; 4], [f32; 4]);

fn fallback_quad_mesh(
    name: &str,
    faces: &[QuadFace],
    aabb_min: [f32; 3],
    aabb_max: [f32; 3],
) -> MeshAsset {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let uv = [[0., 1.], [1., 1.], [1., 0.], [0., 0.]];
    for (fi, (n, corners, tan)) in faces.iter().enumerate() {
        for (p, t) in corners.iter().zip(uv) {
            vertices.push(MeshVertex {
                color: [1.; 4],
                extra_uv: [0.; 4],
                position: *p,
                normal: *n,
                tangent: *tan,
                uv: t,
                lightmap_uv: [0.; 2],
            });
        }
        let base = fi as u32 * 4;
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    MeshAsset {
        hybrid: None,
        binding: None,
        morph_targets: None,
        vertices,
        indices: indices.clone(),
        submeshes: vec![SubMesh {
            slot_id: "main".into(),
            name: name.into(),
            first_index: 0,
            index_count: indices.len() as u32,
            base_vertex: 0,
            default_material: Some(builtin_uids::default_material()),
            aabb_min,
            aabb_max,
        }],
        aabb_min,
        aabb_max,
    }
}

pub fn fallback_cube_mesh() -> MeshAsset {
    let faces = [
        (
            [0., 0., 1.],
            [
                [-0.5, -0.5, 0.5],
                [0.5, -0.5, 0.5],
                [0.5, 0.5, 0.5],
                [-0.5, 0.5, 0.5],
            ],
            [1., 0., 0., 1.],
        ),
        (
            [0., 0., -1.],
            [
                [0.5, -0.5, -0.5],
                [-0.5, -0.5, -0.5],
                [-0.5, 0.5, -0.5],
                [0.5, 0.5, -0.5],
            ],
            [-1., 0., 0., 1.],
        ),
        (
            [1., 0., 0.],
            [
                [0.5, -0.5, 0.5],
                [0.5, -0.5, -0.5],
                [0.5, 0.5, -0.5],
                [0.5, 0.5, 0.5],
            ],
            [0., 0., -1., 1.],
        ),
        (
            [-1., 0., 0.],
            [
                [-0.5, -0.5, -0.5],
                [-0.5, -0.5, 0.5],
                [-0.5, 0.5, 0.5],
                [-0.5, 0.5, -0.5],
            ],
            [0., 0., 1., 1.],
        ),
        (
            [0., 1., 0.],
            [
                [-0.5, 0.5, 0.5],
                [0.5, 0.5, 0.5],
                [0.5, 0.5, -0.5],
                [-0.5, 0.5, -0.5],
            ],
            [1., 0., 0., 1.],
        ),
        (
            [0., -1., 0.],
            [
                [-0.5, -0.5, -0.5],
                [0.5, -0.5, -0.5],
                [0.5, -0.5, 0.5],
                [-0.5, -0.5, 0.5],
            ],
            [1., 0., 0., 1.],
        ),
    ];
    fallback_quad_mesh("cube", &faces, [-0.5; 3], [0.5; 3])
}

pub fn fallback_plane_mesh() -> MeshAsset {
    let faces = [(
        [0., 1., 0.],
        [
            [-0.5, 0., -0.5],
            [-0.5, 0., 0.5],
            [0.5, 0., 0.5],
            [0.5, 0., -0.5],
        ],
        [1., 0., 0., 1.],
    )];
    fallback_quad_mesh("plane", &faces, [-0.5, 0.0, -0.5], [0.5, 0.0, 0.5])
}

pub fn fallback_sphere_mesh() -> MeshAsset {
    let rings = 20_u32;
    let sectors = 28_u32;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for r in 0..=rings {
        let v = r as f32 / rings as f32;
        let theta = v * std::f32::consts::PI;
        let (st, ct) = theta.sin_cos();
        for s in 0..=sectors {
            let u = s as f32 / sectors as f32;
            let phi = u * std::f32::consts::TAU;
            let (sp, cp) = phi.sin_cos();
            let n = [st * cp, ct, st * sp];
            vertices.push(MeshVertex {
                color: [1.; 4],
                extra_uv: [0.; 4],
                position: [n[0] * 0.5, n[1] * 0.5, n[2] * 0.5],
                normal: n,
                tangent: [-sp, 0.0, cp, 1.0],
                uv: [u, v],
                lightmap_uv: [0.; 2],
            });
        }
    }
    let stride = sectors + 1;
    for r in 0..rings {
        for s in 0..sectors {
            let a = r * stride + s;
            let b = (r + 1) * stride + s;
            let c = b + 1;
            let d = a + 1;
            indices.extend_from_slice(&[a, d, b, d, c, b]);
        }
    }
    MeshAsset {
        hybrid: None,
        binding: None,
        morph_targets: None,
        vertices,
        indices: indices.clone(),
        submeshes: vec![SubMesh {
            slot_id: "main".into(),
            name: "sphere".into(),
            first_index: 0,
            index_count: indices.len() as u32,
            base_vertex: 0,
            default_material: Some(builtin_uids::default_material()),
            aabb_min: [-0.5; 3],
            aabb_max: [0.5; 3],
        }],
        aabb_min: [-0.5; 3],
        aabb_max: [0.5; 3],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::{
        CookedPixelFormat, CookedTextureDimension, SamplerConfig, TextureMip,
    };

    fn make_texture(fill: u8) -> TextureAsset {
        TextureAsset {
            width: 4,
            height: 4,
            layers: 1,
            dimension: CookedTextureDimension::D2,
            format: CookedPixelFormat::Rgba8Unorm,
            sampler: SamplerConfig::default(),
            mips: vec![TextureMip {
                width: 4,
                height: 4,
                data: vec![fill; 4 * 4 * 4],
            }],
        }
    }

    #[test]
    fn cell_capacity_counts_every_nested_allocation_including_the_tail() {
        use crate::fileloader::ecs_asset::Record;
        let mut cell = CellAsset::default();
        for n in [0, 191, 192, 384, 391] {
            while cell.entities.len() < n {
                let i = cell.entities.len() as u32;
                let mut row = Record::new(i + 1);
                row.components.insert(
                    format!("key-{i}"),
                    serde_json::json!({
                        "list": [{"label": "x".repeat((i % 97) as usize)}, i, 1.5],
                    }),
                );
                cell.entities.push(row);
            }
            assert_eq!(cell_capacity(&cell, true), cell_capacity(&cell, false));
        }
        let bytes = estimate_cell_bytes(&cell);
        cell.entities.last_mut().unwrap().components.clear();
        assert!(estimate_cell_bytes(&cell) < bytes);
    }

    #[test]
    fn binding_changes_are_per_consumer_and_fall_back_after_overflow() {
        let store = AssetStore::default();
        let mut first = Default::default();
        assert!(!store.binding_changes(&mut first, |_, _| panic!("fresh store")));
        let mut second = first;
        let mesh = AssetUid::deterministic("mesh", "shop");
        let wall = AssetUid::deterministic("material", "wall");
        let cube = Arc::new(fallback_cube_mesh());
        store.upsert_mesh(mesh, cube.clone());
        store.upsert_material(wall, Arc::new(ResolvedMaterialV2::default_standard_lit()));
        let mut seen = Vec::new();
        assert!(store.binding_changes(&mut first, |uid, kind| seen.push((uid, kind))));
        assert_eq!(
            seen,
            [(mesh, ResourceKind::Mesh), (wall, ResourceKind::Material)]
        );
        assert!(store.binding_changes(&mut first, |_, _| panic!("no new assets")));
        assert!(store.evict_uid(ResourceKind::Mesh, mesh));
        seen.clear();
        assert!(store.binding_changes(&mut first, |uid, kind| seen.push((uid, kind))));
        assert_eq!(seen, [(mesh, ResourceKind::Mesh)]);
        seen.clear();
        assert!(store.binding_changes(&mut second, |uid, kind| seen.push((uid, kind))));
        assert_eq!(seen.len(), 3);
        let texture = AssetUid::deterministic("texture", "wall");
        store.upsert_texture(texture, Arc::new(make_texture(99)));
        seen.clear();
        assert!(store.binding_changes(&mut first, |uid, kind| seen.push((uid, kind))));
        assert_eq!(seen, [(texture, ResourceKind::Texture)]);
        for _ in 0..=BINDING_HISTORY {
            store.upsert_mesh(mesh, cube.clone());
        }
        assert!(!store.binding_changes(&mut first, |_, _| panic!("stale cursor")));
        assert!(store.binding_changes(&mut first, |_, _| panic!("cursor not advanced")));
    }

    #[test]
    fn release_texture_payload_preserves_version_until_hot_swap() {
        let store = AssetStore::default();
        let uid = AssetUid::deterministic("test", "tex");
        store.upsert_cooked_owned(uid, CookedAsset::Texture(make_texture(0xAA)));
        let (v1, tex1) = store.get_texture_by_uid(uid).expect("texture present");
        assert_eq!(store.texture_version(uid), Some(v1));
        assert_eq!(tex1.mips[0].data[0], 0xAA);
        drop(tex1);

        // Stale version release is a no-op.
        store.release_texture_payload(uid, v1 + 99);
        assert!(store.get_texture_by_uid(uid).is_some());

        // Matching version releases CPU payload while preserving version for GPU cache hits.
        store.release_texture_payload(uid, v1);
        assert_eq!(store.texture_version(uid), Some(v1));
        assert!(store.get_texture_by_uid(uid).is_none());

        // Hot-swap bumps version and restores CPU payload for re-upload.
        store.upsert_cooked_owned(uid, CookedAsset::Texture(make_texture(0xBB)));
        let (v2, tex2) = store
            .get_texture_by_uid(uid)
            .expect("hot-swapped texture present");
        assert!(v2 > v1);
        assert_eq!(store.texture_version(uid), Some(v2));
        assert_eq!(tex2.mips[0].data[0], 0xBB);
    }

    #[test]
    fn failed_zero_copy_upload_does_not_publish_a_missing_texture() {
        let store = AssetStore::default();
        let uid = AssetUid::deterministic("test", "failed_upload");
        let fail = |_version: u64| Err(crate::foundation::Error("device lost".into()));
        assert!(store.install_borrowed_texture(uid, 64, 32, fail).is_err());
        assert!(!store.is_resident(ResourceKind::Texture, uid));
        assert_eq!(store.texture_dimensions(uid), None);
        let version = store
            .install_borrowed_texture(uid, 64, 32, |_| Ok(()))
            .unwrap();
        assert!(store.install_borrowed_texture(uid, 512, 256, fail).is_err());
        assert_eq!(store.texture_version(uid), Some(version));
        assert_eq!(store.texture_dimensions(uid), Some((64, 32)));
        store.evict_uid(ResourceKind::Texture, uid);
        let next = store
            .install_borrowed_texture(uid, 128, 64, |_| Ok(()))
            .unwrap();
        assert!(next > version);
        let stale = store.next_texture_version(uid);
        store
            .install_borrowed_texture(uid, 256, 256, |_| Ok(()))
            .unwrap();
        assert!(store.publish_texture_upload(uid, 512, 512, stale).is_err());
        assert_eq!(store.texture_version(uid), Some(stale));
        assert_eq!(store.texture_dimensions(uid), Some((256, 256)));
    }

    #[test]
    fn evict_uid_clears_residency_advances_version_monotonically_and_protects_builtins() {
        let store = AssetStore::default();
        let base_bytes = store.total_cpu_bytes();
        let uid = AssetUid::deterministic("test", "evict_mesh");
        let h = store.upsert_mesh(uid, Arc::new(fallback_cube_mesh()));
        let (v1, _) = store.get_mesh(h).expect("mesh resident");
        assert!(store.is_resident(ResourceKind::Mesh, uid));
        assert!(store.cpu_bytes_of(ResourceKind::Mesh, uid) > 0);
        assert!(store.total_cpu_bytes() > base_bytes);

        // Builtins cannot be evicted.
        assert!(!store.evict_uid(ResourceKind::Mesh, builtin_uids::cube_mesh()));
        assert!(store.is_resident(ResourceKind::Mesh, builtin_uids::cube_mesh()));

        // Evicting user mesh drops CPU bytes and clears residency while keeping slot stable.
        assert!(store.evict_uid(ResourceKind::Mesh, uid));
        assert!(!store.is_resident(ResourceKind::Mesh, uid));
        assert!(store.get_mesh(h).is_none());
        assert_eq!(store.cpu_bytes_of(ResourceKind::Mesh, uid), 0);
        assert_eq!(store.total_cpu_bytes(), base_bytes);

        // Reloading into the same handle yields a strictly newer version (ABA immune).
        let h2 = store.upsert_mesh(uid, Arc::new(fallback_sphere_mesh()));
        assert_eq!(h2, h);
        let (v2, _) = store.get_mesh(h2).expect("reloaded mesh resident");
        assert!(v2 > v1 + 1);
    }
}
