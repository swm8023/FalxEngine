use crate::fileloader::{
    cooked::{
        AnimationClipAsset, BehaviorAsset, CookedAsset, FontAsset, IblAsset, MeshAsset, MeshVertex,
        ResolvedMaterialV2, SceneAsset, SubMesh, TextureAsset, UiLayoutAsset,
    },
    uid::{AssetUid, builtin_uids},
};
use std::{
    collections::HashMap,
    fmt,
    hash::{Hash, Hasher},
    marker::PhantomData,
    sync::{Arc, RwLock},
};

/// Lightweight indirect handle referencing a slot inside `AssetStore` / `GpuResourceCache`.
/// Updating the underlying asset content swaps the slot payload in place without dirtying entities.
pub struct AssetHandle<T> {
    pub slot: u32,
    pub uid: AssetUid,
    _marker: PhantomData<fn() -> T>,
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

struct SlotTable<T> {
    uid_to_slot: HashMap<AssetUid, u32>,
    slots: Vec<(AssetUid, u64, Option<Arc<T>>)>,
    generation: u64,
}

impl<T> Default for SlotTable<T> {
    fn default() -> Self {
        Self {
            uid_to_slot: HashMap::new(),
            slots: Vec::new(),
            generation: 0,
        }
    }
}

impl<T> SlotTable<T> {
    fn handle(&mut self, uid: AssetUid) -> AssetHandle<T> {
        let slot = *self.uid_to_slot.entry(uid).or_insert_with(|| {
            let idx = self.slots.len() as u32;
            self.slots.push((uid, 0, None));
            idx
        });
        AssetHandle {
            slot,
            uid,
            _marker: PhantomData,
        }
    }

    fn upsert(&mut self, uid: AssetUid, asset: Arc<T>) -> AssetHandle<T> {
        let h = self.handle(uid);
        let entry = &mut self.slots[h.slot as usize];
        entry.1 = entry.1.wrapping_add(1).max(1);
        entry.2 = Some(asset);
        self.generation = self.generation.wrapping_add(1).max(1);
        h
    }

    fn bump_version_without_payload(&mut self, uid: AssetUid) -> u64 {
        let h = self.handle(uid);
        let entry = &mut self.slots[h.slot as usize];
        entry.1 = entry.1.wrapping_add(1).max(1);
        entry.2 = None;
        entry.1
    }

    fn get(&self, handle: AssetHandle<T>) -> Option<(u64, Arc<T>)> {
        let (_, ver, data) = self.slots.get(handle.slot as usize)?;
        data.as_ref().map(|a| (*ver, Arc::clone(a)))
    }

    fn get_by_uid(&self, uid: AssetUid) -> Option<(u64, Arc<T>)> {
        let &slot = self.uid_to_slot.get(&uid)?;
        let (_, ver, data) = self.slots.get(slot as usize)?;
        data.as_ref().map(|a| (*ver, Arc::clone(a)))
    }
    fn version_by_uid(&self, uid: AssetUid) -> Option<u64> {
        let &slot = self.uid_to_slot.get(&uid)?;
        let (_, ver, _) = self.slots.get(slot as usize)?;
        (*ver > 0).then_some(*ver)
    }

    fn version(&self, handle: AssetHandle<T>) -> Option<u64> {
        let (_, ver, _) = self.slots.get(handle.slot as usize)?;
        (*ver > 0).then_some(*ver)
    }

    fn release_payload_if_version(&mut self, uid: AssetUid, expected_version: u64) {
        if let Some(&slot) = self.uid_to_slot.get(&uid)
            && let Some(entry) = self.slots.get_mut(slot as usize)
            && entry.1 == expected_version
        {
            entry.2 = None;
        }
    }
}

#[derive(Default)]
struct AssetStoreInner {
    meshes: SlotTable<MeshAsset>,
    textures: SlotTable<TextureAsset>,
    texture_dims: HashMap<AssetUid, [u32; 2]>,
    ibls: SlotTable<IblAsset>,
    materials: SlotTable<ResolvedMaterialV2>,
    animations: SlotTable<AnimationClipAsset>,
    scenes: SlotTable<SceneAsset>,
    ui_layouts: SlotTable<UiLayoutAsset>,
    behaviors: SlotTable<BehaviorAsset>,
    fonts: SlotTable<FontAsset>,
}

/// Thread-safe runtime store of cooked CPU assets shared across `World`, `RenderScene`, and `GpuResourceCache`.
#[derive(Clone)]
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
        self.inner.write().unwrap().meshes.upsert(uid, asset)
    }
    pub fn upsert_texture(
        &self,
        uid: AssetUid,
        asset: Arc<TextureAsset>,
    ) -> AssetHandle<TextureAsset> {
        let mut guard = self.inner.write().unwrap();
        guard.texture_dims.insert(uid, [asset.width, asset.height]);
        guard.textures.upsert(uid, asset)
    }
    pub fn upsert_ibl(&self, uid: AssetUid, asset: Arc<IblAsset>) -> AssetHandle<IblAsset> {
        self.inner.write().unwrap().ibls.upsert(uid, asset)
    }
    pub fn upsert_material(
        &self,
        uid: AssetUid,
        asset: Arc<ResolvedMaterialV2>,
    ) -> AssetHandle<ResolvedMaterialV2> {
        self.inner.write().unwrap().materials.upsert(uid, asset)
    }
    pub fn upsert_animation(
        &self,
        uid: AssetUid,
        asset: Arc<AnimationClipAsset>,
    ) -> AssetHandle<AnimationClipAsset> {
        self.inner.write().unwrap().animations.upsert(uid, asset)
    }
    pub fn upsert_scene(&self, uid: AssetUid, asset: Arc<SceneAsset>) -> AssetHandle<SceneAsset> {
        self.inner.write().unwrap().scenes.upsert(uid, asset)
    }
    pub fn upsert_ui_layout(
        &self,
        uid: AssetUid,
        asset: Arc<UiLayoutAsset>,
    ) -> AssetHandle<UiLayoutAsset> {
        self.inner.write().unwrap().ui_layouts.upsert(uid, asset)
    }
    pub fn upsert_behavior(
        &self,
        uid: AssetUid,
        asset: Arc<BehaviorAsset>,
    ) -> AssetHandle<BehaviorAsset> {
        self.inner.write().unwrap().behaviors.upsert(uid, asset)
    }
    pub fn upsert_font(&self, uid: AssetUid, asset: Arc<FontAsset>) -> AssetHandle<FontAsset> {
        self.inner.write().unwrap().fonts.upsert(uid, asset)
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
    pub fn identity(&self) -> usize {
        Arc::as_ptr(&self.inner) as usize
    }
    pub fn mesh_generation(&self) -> u64 {
        self.inner.read().unwrap().meshes.generation
    }
    pub fn mesh_bounds(&self, handle: AssetHandle<MeshAsset>) -> Option<(u64, [f32; 3], [f32; 3])> {
        let guard = self.inner.read().unwrap();
        let (_, ver, data) = guard.meshes.slots.get(handle.slot as usize)?;
        data.as_ref().map(|m| (*ver, m.aabb_min, m.aabb_max))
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
    pub fn bump_texture_version_only(&self, uid: AssetUid) -> u64 {
        self.inner
            .write()
            .unwrap()
            .textures
            .bump_version_without_payload(uid)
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
    pub fn get_behavior(&self, handle: AssetHandle<BehaviorAsset>) -> Option<(u64, Arc<BehaviorAsset>)> {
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
        binding: None,
        vertices,
        indices: indices.clone(),
        submeshes: vec![SubMesh {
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
        binding: None,
        vertices,
        indices: indices.clone(),
        submeshes: vec![SubMesh {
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
        let (v2, tex2) = store.get_texture_by_uid(uid).expect("hot-swapped texture present");
        assert!(v2 > v1);
        assert_eq!(store.texture_version(uid), Some(v2));
        assert_eq!(tex2.mips[0].data[0], 0xBB);
    }
}
