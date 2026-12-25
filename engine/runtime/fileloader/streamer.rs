use super::cooked::CookedAsset;
use super::uid::{AssetUid, ResourceKind, builtin_uids};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LoadPriority {
    Critical = 0,
    High = 1,
    Normal = 2,
    Low = 3,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetLoadState {
    Missing,
    Queued(LoadPriority),
    Loading,
    Loaded,
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamProgress {
    pub queued: usize,
    pub loading: usize,
    pub loaded: usize,
    pub failed: usize,
    pub generation: u64,
}

impl StreamProgress {
    pub fn pending(&self) -> usize {
        self.queued + self.loading
    }

    pub fn is_settled(&self) -> bool {
        self.pending() == 0
    }
}

/// Extension point for future loading control (frustum visibility, distance LOD, VRAM budgets).
pub trait LoadPolicy {
    fn classify(&self, uid: AssetUid, hint: Option<ResourceKind>) -> Option<LoadPriority>;
    fn max_in_flight(&self) -> usize;
}

/// Default policy for the all-async phase: streams all reachable dependencies with bounded
/// concurrency ordered `Scene > Material > Ibl/Mesh/Animation > Texture`.
#[derive(Clone, Copy, Debug)]
pub struct LoadAllAsyncPolicy {
    pub max_in_flight: usize,
}

impl Default for LoadAllAsyncPolicy {
    fn default() -> Self {
        Self { max_in_flight: 6 }
    }
}

impl LoadPolicy for LoadAllAsyncPolicy {
    fn classify(&self, uid: AssetUid, hint: Option<ResourceKind>) -> Option<LoadPriority> {
        if uid.is_nil() {
            return None;
        }
        match hint {
            Some(
                ResourceKind::Scene
                | ResourceKind::WorldManifest
                | ResourceKind::Section
                | ResourceKind::Behavior
                | ResourceKind::UiLayout,
            ) => Some(LoadPriority::Critical),
            Some(ResourceKind::Material | ResourceKind::Font) => Some(LoadPriority::High),
            Some(ResourceKind::Ibl | ResourceKind::Mesh | ResourceKind::AnimationClip) => {
                Some(LoadPriority::Normal)
            }
            Some(ResourceKind::Texture) => Some(LoadPriority::Low),
            Some(ResourceKind::ShaderLibrary) => None,
            None => Some(LoadPriority::Normal),
        }
    }

    fn max_in_flight(&self) -> usize {
        self.max_in_flight.max(1)
    }
}

/// Platform-agnostic asynchronous asset streaming scheduler shared across Web Editor,
/// Web Release, and Native/Android launchers.
pub struct AsyncAssetStreamer<P: LoadPolicy = LoadAllAsyncPolicy> {
    generation: u64,
    next_seq: u64,
    policy: P,
    states: HashMap<AssetUid, AssetLoadState>,
    queue: Vec<(LoadPriority, u64, AssetUid)>,
    in_flight: HashSet<AssetUid>,
}

impl Default for AsyncAssetStreamer<LoadAllAsyncPolicy> {
    fn default() -> Self {
        Self::new(LoadAllAsyncPolicy::default())
    }
}

impl<P: LoadPolicy> AsyncAssetStreamer<P> {
    pub fn new(policy: P) -> Self {
        let mut s = Self {
            generation: 1,
            next_seq: 0,
            policy,
            states: HashMap::new(),
            queue: Vec::new(),
            in_flight: HashSet::new(),
        };
        s.seed_builtins();
        s
    }

    fn seed_builtins(&mut self) {
        for uid in [
            builtin_uids::cube_mesh(),
            builtin_uids::plane_mesh(),
            builtin_uids::sphere_mesh(),
            builtin_uids::default_material(),
            builtin_uids::default_unlit_material(),
            builtin_uids::lit_shader(),
            builtin_uids::shadow_shader(),
            builtin_uids::skybox_shader(),
            builtin_uids::tone_map_shader(),
        ] {
            self.states.insert(uid, AssetLoadState::Loaded);
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn reset(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.next_seq = 0;
        self.states.clear();
        self.queue.clear();
        self.in_flight.clear();
        self.seed_builtins();
        self.generation
    }

    pub fn state(&self, uid: AssetUid) -> &AssetLoadState {
        self.states.get(&uid).unwrap_or(&AssetLoadState::Missing)
    }

    pub fn mark_loaded(&mut self, uid: AssetUid) {
        self.in_flight.remove(&uid);
        self.queue.retain(|(_, _, u)| *u != uid);
        self.states.insert(uid, AssetLoadState::Loaded);
    }

    pub fn enqueue(&mut self, uid: AssetUid, hint: Option<ResourceKind>) -> bool {
        if matches!(
            self.states.get(&uid),
            Some(AssetLoadState::Queued(_) | AssetLoadState::Loading | AssetLoadState::Loaded)
        ) {
            return false;
        }
        let Some(priority) = self.policy.classify(uid, hint) else {
            return false;
        };
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.states.insert(uid, AssetLoadState::Queued(priority));
        self.queue.push((priority, seq, uid));
        true
    }

    /// Cancel a queued item without making a lazily inspected preview resident.
    pub fn forget(&mut self, uid: AssetUid) {
        self.in_flight.remove(&uid);
        self.queue.retain(|(_, _, u)| *u != uid);
        self.states.remove(&uid);
    }

    /// A foreground request joins an in-flight read or promotes an existing queued item.
    pub fn promote(&mut self, uid: AssetUid) {
        if let Some(item) = self.queue.iter_mut().find(|(_, _, u)| *u == uid) {
            item.0 = LoadPriority::Critical;
            self.states.insert(uid, AssetLoadState::Queued(LoadPriority::Critical));
        }
    }

    /// Invalidates a previously loaded/failed UID and re-queues it for streaming (e.g. after `.meta` edit).
    pub fn invalidate(&mut self, uid: AssetUid, hint: Option<ResourceKind>) -> bool {
        self.forget(uid);
        self.enqueue(uid, hint)
    }

    /// Enqueues typed transitive dependencies referenced by `asset`.
    pub fn enqueue_dependencies(&mut self, asset: &CookedAsset) -> Vec<AssetUid> {
        crate::profile_scope!(crate::profiler::MODULE_CPU, "AssetStream::EnqueueDeps");
        let mut added = Vec::new();
        let mut push = |uid: AssetUid, kind: ResourceKind| {
            if self.enqueue(uid, Some(kind)) {
                added.push(uid);
            }
        };
        match asset {
            CookedAsset::Scene(scene) => {
                for rec in &scene.entities {
                    if let Ok(Some(behaviors)) = rec.read::<crate::ecs::fields::Behaviors>() {
                        for b in behaviors.bindings {
                            push(b.behavior, ResourceKind::Behavior);
                        }
                    }
                    if let Ok(Some(ui)) = rec.read::<crate::ecs::fields::UiDocument>() {
                        push(ui.asset, ResourceKind::UiLayout);
                    }
                    let Ok(entity) = super::cooked::RenderBundle::project(rec) else {
                        continue;
                    };
                    if let Some(mr) = &entity.mesh_renderer {
                        push(mr.mesh, ResourceKind::Mesh);
                        for mat in mr.materials.iter().flatten() {
                            push(*mat, ResourceKind::Material);
                        }
                        if let Some(lm) = &mr.lightmap {
                            push(lm.texture, ResourceKind::Texture);
                        }
                    }
                    if let Some(env) = &entity.environment
                        && let Some(ibl) = env.ibl
                    {
                        push(ibl, ResourceKind::Ibl);
                    }
                    if let Some(anim) = &entity.animator {
                        push(anim.clip, ResourceKind::AnimationClip);
                    }
                }
            }
            CookedAsset::Mesh(mesh) => {
                for sub in &mesh.submeshes {
                    if let Some(mat) = sub.default_material {
                        push(mat, ResourceKind::Material);
                    }
                }
            }
            CookedAsset::Material(mat) => {
                for tex in mat.dependencies() {
                    push(tex, ResourceKind::Texture);
                }
            }
            CookedAsset::UiLayout(ui) => {
                for font in ui.font_dependencies() {
                    push(font, ResourceKind::Font);
                }
                for tex in ui.texture_dependencies() {
                    push(tex, ResourceKind::Texture);
                }
            }
            CookedAsset::Texture(_)
            | CookedAsset::Ibl(_)
            | CookedAsset::ShaderLibrary(_)
            | CookedAsset::AnimationClip(_)
            | CookedAsset::Behavior(_)
            | CookedAsset::Font(_) => {}
        }
        added
    }

    /// Pops up to available concurrency slots in priority order and marks them `Loading`.
    pub fn next_batch(&mut self) -> Vec<(u64, AssetUid)> {
        let limit = self.policy.max_in_flight();
        let slots = limit.saturating_sub(self.in_flight.len());
        if slots == 0 || self.queue.is_empty() {
            return Vec::new();
        }
        // Reverse sort so the highest-priority (lowest enum/seq) item is at the end for O(1) pop.
        self.queue
            .sort_by_key(|item| std::cmp::Reverse((item.0, item.1)));
        let mut batch = Vec::with_capacity(slots.min(self.queue.len()));
        while batch.len() < slots {
            let Some((_, _, uid)) = self.queue.pop() else {
                break;
            };
            if self.in_flight.insert(uid) {
                self.states.insert(uid, AssetLoadState::Loading);
                batch.push((self.generation, uid));
            }
        }
        batch
    }

    /// Completes an in-flight load, ignoring stale generations, and discovers transitive dependencies.
    pub fn complete(&mut self, generation: u64, uid: AssetUid, asset: &CookedAsset) -> bool {
        if generation != self.generation {
            return false;
        }
        self.in_flight.remove(&uid);
        self.states.insert(uid, AssetLoadState::Loaded);
        self.enqueue_dependencies(asset);
        true
    }

    /// Marks an in-flight load as failed without blocking remaining items.
    pub fn fail(&mut self, generation: u64, uid: AssetUid, error: String) -> bool {
        if generation != self.generation {
            return false;
        }
        self.in_flight.remove(&uid);
        self.states.insert(uid, AssetLoadState::Failed(error));
        true
    }

    pub fn progress(&self) -> StreamProgress {
        let mut p = StreamProgress {
            generation: self.generation,
            ..Default::default()
        };
        for (&uid, state) in &self.states {
            if is_builtin_uid(uid) {
                continue;
            }
            match state {
                AssetLoadState::Queued(_) => p.queued += 1,
                AssetLoadState::Loading => p.loading += 1,
                AssetLoadState::Loaded => p.loaded += 1,
                AssetLoadState::Failed(_) => p.failed += 1,
                AssetLoadState::Missing => {}
            }
        }
        p
    }
}

fn is_builtin_uid(uid: AssetUid) -> bool {
    uid == builtin_uids::cube_mesh()
        || uid == builtin_uids::plane_mesh()
        || uid == builtin_uids::sphere_mesh()
        || uid == builtin_uids::default_material()
        || uid == builtin_uids::lit_shader()
        || uid == builtin_uids::shadow_shader()
        || uid == builtin_uids::skybox_shader()
        || uid == builtin_uids::tone_map_shader()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::{
        MeshRendererData, RenderBundle, ResolvedMaterialV2, SceneAsset,
    };

    #[test]
    fn preview_promotes_existing_work_and_invalidation_releases_its_slot() {
        let mut stream = AsyncAssetStreamer::new(LoadAllAsyncPolicy { max_in_flight: 1 });
        let a = AssetUid::deterministic("test", "mesh");
        let b = AssetUid::deterministic("test", "preview");
        stream.enqueue(a, Some(ResourceKind::Mesh));
        stream.enqueue(b, Some(ResourceKind::Texture));
        stream.promote(b);
        assert_eq!(stream.next_batch(), vec![(1, b)]);
        assert!(!stream.enqueue(b, Some(ResourceKind::Texture)));
        stream.forget(b);
        assert_eq!(stream.next_batch(), vec![(1, a)]);
        assert!(stream.enqueue(b, Some(ResourceKind::Texture)));
        stream.forget(b);
        stream.mark_loaded(a);
        assert!(stream.progress().is_settled());
    }

    #[test]
    fn streamer_prioritizes_discovers_dependencies_and_drops_stale_generations() {
        let mesh_uid = AssetUid::deterministic("test", "/assets/mesh/chair");
        let mat_uid = AssetUid::deterministic("test", "/assets/mat/wood");
        let tex_uid = AssetUid::deterministic("test", "/assets/tex/wood_albedo");

        let mut scene = SceneAsset::default();
        scene.entities.push(
            RenderBundle {
                id: 1,
                parent: None,
                name: "Chair".into(),
                transform: Default::default(),
                visible: true,
                mesh_renderer: Some(MeshRendererData {
                    mesh: mesh_uid,
                    materials: vec![Some(mat_uid)],
                    cast_shadow: true,
                    receive_shadow: true,
                    lightmap: None,
                    reflection_plane: None,
                    render_layer_mask: crate::fileloader::cooked::DEFAULT_RENDER_LAYER_MASK,
                }),
                light: None,
                camera: None,
                environment: None,
                animator: None,
            }
            .record(0),
        );

        let mut streamer = AsyncAssetStreamer::new(LoadAllAsyncPolicy { max_in_flight: 1 });
        streamer.enqueue_dependencies(&CookedAsset::Scene(scene));
        assert_eq!(streamer.progress().pending(), 2);

        // Material (High) must be scheduled before Mesh (Normal).
        let batch1 = streamer.next_batch();
        assert_eq!(batch1, vec![(1, mat_uid)]);
        assert!(streamer.next_batch().is_empty(), "respects max_in_flight=1");

        let mut resolved_mat = ResolvedMaterialV2::default_standard_lit();
        resolved_mat.textures.insert("albedo_map".into(), Some(tex_uid));
        let mat = CookedAsset::Material(resolved_mat);
        assert!(streamer.complete(1, mat_uid, &mat));
        assert_eq!(streamer.state(tex_uid), &AssetLoadState::Queued(LoadPriority::Low));

        // Mesh (Normal) must precede Texture (Low).
        let batch2 = streamer.next_batch();
        assert_eq!(batch2, vec![(1, mesh_uid)]);

        // Failure on one asset must not block subsequent textures.
        assert!(streamer.fail(1, mesh_uid, "io error".into()));
        let batch3 = streamer.next_batch();
        assert_eq!(batch3, vec![(1, tex_uid)]);

        // Reset bumps generation and rejects late completions from generation 1.
        let gen2 = streamer.reset();
        assert_eq!(gen2, 2);
        assert!(!streamer.complete(1, tex_uid, &mat));
        assert!(streamer.progress().is_settled());
    }
}
