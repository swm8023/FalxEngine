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
    Decoded,
    Loaded,
    GpuReady,
    Evicting,
    Failed(String),
}

impl AssetLoadState {
    pub fn is_cpu_ready(&self) -> bool {
        matches!(self, Self::Loaded | Self::GpuReady)
    }

    pub fn is_gpu_ready(&self) -> bool {
        matches!(self, Self::GpuReady)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamProgress {
    pub queued: usize,
    pub loading: usize,
    pub loaded: usize,
    pub gpu_ready: usize,
    pub failed: usize,
    pub required_failed: usize,
    pub generation: u64,
}

impl StreamProgress {
    pub fn pending(&self) -> usize {
        self.queued + self.loading
    }

    pub fn is_settled(&self) -> bool {
        self.pending() == 0 && self.required_failed == 0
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
    next_ticket: u64,
    policy: P,
    states: HashMap<AssetUid, AssetLoadState>,
    queue: Vec<(LoadPriority, u64, AssetUid)>,
    in_flight: HashSet<AssetUid>,
    tickets: HashMap<AssetUid, u64>,
    required: HashSet<AssetUid>,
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
            next_ticket: 0,
            policy,
            states: HashMap::new(),
            queue: Vec::new(),
            in_flight: HashSet::new(),
            tickets: HashMap::new(),
            required: HashSet::new(),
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
            builtin_uids::unlit_shader(),
            builtin_uids::shadow_shader(),
            builtin_uids::skybox_shader(),
            builtin_uids::tone_map_shader(),
            builtin_uids::ui_shader(),
        ] {
            self.states.insert(uid, AssetLoadState::GpuReady);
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
        self.tickets.clear();
        self.required.clear();
        self.seed_builtins();
        self.generation
    }

    pub fn state(&self, uid: AssetUid) -> &AssetLoadState {
        self.states.get(&uid).unwrap_or(&AssetLoadState::Missing)
    }

    pub fn active_ticket(&self, uid: AssetUid) -> Option<u64> {
        self.tickets.get(&uid).copied()
    }

    pub fn mark_required(&mut self, uid: AssetUid) {
        if !uid.is_nil() {
            self.required.insert(uid);
        }
    }

    pub fn is_required(&self, uid: AssetUid) -> bool {
        self.required.contains(&uid)
    }

    pub fn mark_decoded(&mut self, uid: AssetUid) {
        if self.in_flight.contains(&uid) {
            self.states.insert(uid, AssetLoadState::Decoded);
        }
    }

    pub fn mark_loaded(&mut self, uid: AssetUid) {
        self.in_flight.remove(&uid);
        self.tickets.remove(&uid);
        self.queue.retain(|(_, _, u)| *u != uid);
        self.states.insert(uid, AssetLoadState::Loaded);
    }

    pub fn mark_gpu_ready(&mut self, uid: AssetUid) {
        self.in_flight.remove(&uid);
        self.tickets.remove(&uid);
        self.queue.retain(|(_, _, u)| *u != uid);
        self.states.insert(uid, AssetLoadState::GpuReady);
    }

    pub fn mark_evicting(&mut self, uid: AssetUid) {
        if builtin_uids::is_builtin(uid) {
            return;
        }
        self.in_flight.remove(&uid);
        self.tickets.remove(&uid);
        self.queue.retain(|(_, _, u)| *u != uid);
        self.states.insert(uid, AssetLoadState::Evicting);
    }

    pub fn mark_evicted(&mut self, uid: AssetUid) {
        if builtin_uids::is_builtin(uid) {
            return;
        }
        self.in_flight.remove(&uid);
        self.tickets.remove(&uid);
        self.queue.retain(|(_, _, u)| *u != uid);
        self.required.remove(&uid);
        self.states.remove(&uid);
    }

    pub fn enqueue(&mut self, uid: AssetUid, hint: Option<ResourceKind>) -> bool {
        if matches!(
            self.states.get(&uid),
            Some(
                AssetLoadState::Queued(_)
                    | AssetLoadState::Loading
                    | AssetLoadState::Decoded
                    | AssetLoadState::Loaded
                    | AssetLoadState::GpuReady
            )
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

    /// Apply an ECS demand without starting another read for a promoted ticket.
    pub fn enqueue_demand(
        &mut self,
        uid: AssetUid,
        kind: ResourceKind,
        priority: u8,
        required: bool,
    ) -> bool {
        if required {
            self.mark_required(uid);
        }
        let added = self.enqueue(uid, Some(kind));
        let requested = match priority {
            0 => LoadPriority::Critical,
            1 => LoadPriority::High,
            2 => LoadPriority::Normal,
            _ => LoadPriority::Low,
        };
        if let Some(AssetLoadState::Queued(queued)) = self.states.get_mut(&uid)
            && requested < *queued
        {
            *queued = requested;
            if let Some(row) = self.queue.iter_mut().find(|row| row.2 == uid) {
                row.0 = requested;
            }
        }
        added
    }

    pub fn enqueue_required(&mut self, uid: AssetUid, hint: Option<ResourceKind>) -> bool {
        self.mark_required(uid);
        self.enqueue(uid, hint)
    }

    /// Cancels a queued or in-flight asset request and returns the invalidated in-flight ticket
    /// (if any) so platform transports can abort the underlying I/O or drop late arrivals.
    pub fn cancel(&mut self, uid: AssetUid) -> Option<u64> {
        let ticket = self.tickets.remove(&uid);
        self.in_flight.remove(&uid);
        self.queue.retain(|(_, _, u)| *u != uid);
        self.required.remove(&uid);
        if matches!(
            self.states.get(&uid),
            Some(AssetLoadState::Queued(_) | AssetLoadState::Loading | AssetLoadState::Decoded)
        ) {
            self.states.remove(&uid);
        }
        ticket
    }

    /// Cancel a queued item without making a lazily inspected preview resident.
    pub fn forget(&mut self, uid: AssetUid) {
        self.in_flight.remove(&uid);
        self.tickets.remove(&uid);
        self.queue.retain(|(_, _, u)| *u != uid);
        self.required.remove(&uid);
        self.states.remove(&uid);
    }

    /// A foreground request joins an in-flight read or promotes an existing queued item.
    pub fn promote(&mut self, uid: AssetUid) {
        if let Some(item) = self.queue.iter_mut().find(|(_, _, u)| *u == uid) {
            item.0 = LoadPriority::Critical;
            self.states
                .insert(uid, AssetLoadState::Queued(LoadPriority::Critical));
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
                    for (uid, kind) in rec.initial_stream_dependencies() {
                        push(uid, kind);
                    }
                }
            }
            CookedAsset::Map(entry) => {
                push(entry.manifest.persistent_section, ResourceKind::Section)
            }
            // Demand systems decide which geometry and materials to read.
            CookedAsset::MapCell(..) => {}
            CookedAsset::WorldManifest(manifest) => {
                // Stage 1 -> Stage 2: ONLY enqueue persistent Section 0; streaming sections are
                // pulled strictly on demand by StreamingBucketSystem.
                push(manifest.persistent_section, ResourceKind::Section);
            }
            CookedAsset::Section(section) => {
                // Stage 2 streaming sections mount lightweight ECS metadata with ZERO eager heavy
                // mesh/texture loading; only persistent Section 0 streams initial startup assets.
                if section.section_id.is_persistent() {
                    for rec in &section.entities {
                        for (uid, kind) in rec.initial_stream_dependencies() {
                            push(uid, kind);
                        }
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

    /// Pops up to available concurrency slots in priority order, assigning monotonic request tickets.
    pub fn next_batch_with_tickets(&mut self) -> Vec<(u64, u64, AssetUid)> {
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
                self.next_ticket = self.next_ticket.wrapping_add(1).max(1);
                let ticket = self.next_ticket;
                self.tickets.insert(uid, ticket);
                self.states.insert(uid, AssetLoadState::Loading);
                batch.push((self.generation, ticket, uid));
            }
        }
        batch
    }

    /// Pops up to available concurrency slots in priority order and marks them `Loading`.
    pub fn next_batch(&mut self) -> Vec<(u64, AssetUid)> {
        self.next_batch_with_tickets()
            .into_iter()
            .map(|(generation, _, uid)| (generation, uid))
            .collect()
    }

    /// Live worlds resolve dependencies after component/slot selection. Only
    /// explicit dependency-walk callers use complete_ticket below.
    pub fn finish_read(&mut self, generation: u64, ticket: u64, uid: AssetUid) -> bool {
        if generation != self.generation || self.active_ticket(uid) != Some(ticket) {
            return false;
        }
        self.mark_loaded(uid);
        true
    }

    /// Completes an in-flight load identified by `(generation, ticket)`, discarding stale or cancelled arrivals.
    pub fn complete_ticket(
        &mut self,
        generation: u64,
        ticket: u64,
        uid: AssetUid,
        asset: &CookedAsset,
    ) -> bool {
        if !self.finish_read(generation, ticket, uid) {
            return false;
        }
        self.enqueue_dependencies(asset);
        true
    }

    /// Completes an in-flight load, ignoring stale generations, and discovers transitive dependencies.
    pub fn complete(&mut self, generation: u64, uid: AssetUid, asset: &CookedAsset) -> bool {
        if generation != self.generation {
            return false;
        }
        if !self.in_flight.remove(&uid)
            && !matches!(self.states.get(&uid), Some(AssetLoadState::Decoded))
            && !self.states.contains_key(&uid)
        {
            return false;
        }
        self.tickets.remove(&uid);
        self.states.insert(uid, AssetLoadState::Loaded);
        self.enqueue_dependencies(asset);
        true
    }

    /// Marks an in-flight ticketed load as failed, discarding stale or cancelled tickets.
    pub fn fail_ticket(
        &mut self,
        generation: u64,
        ticket: u64,
        uid: AssetUid,
        error: String,
    ) -> bool {
        if generation != self.generation || self.tickets.get(&uid).copied() != Some(ticket) {
            return false;
        }
        self.tickets.remove(&uid);
        self.in_flight.remove(&uid);
        self.states.insert(uid, AssetLoadState::Failed(error));
        true
    }

    /// Marks an in-flight load as failed without blocking remaining items.
    pub fn fail(&mut self, generation: u64, uid: AssetUid, error: String) -> bool {
        if generation != self.generation {
            return false;
        }
        self.tickets.remove(&uid);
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
            if builtin_uids::is_builtin(uid) {
                continue;
            }
            match state {
                AssetLoadState::Queued(_) => p.queued += 1,
                AssetLoadState::Loading | AssetLoadState::Decoded => p.loading += 1,
                AssetLoadState::Loaded => p.loaded += 1,
                AssetLoadState::GpuReady => {
                    p.loaded += 1;
                    p.gpu_ready += 1;
                }
                AssetLoadState::Failed(_) => {
                    p.failed += 1;
                    if self.required.contains(&uid) {
                        p.required_failed += 1;
                    }
                }
                AssetLoadState::Missing | AssetLoadState::Evicting => {}
            }
        }
        p
    }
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
    fn demand_promotes_once_and_completion_is_not_a_package_walk() {
        let mut q = AsyncAssetStreamer::default();
        let a = AssetUid::deterministic("test", "background");
        let b = AssetUid::deterministic("test", "foreground");
        q.enqueue(a, Some(ResourceKind::Mesh));
        q.enqueue_demand(b, ResourceKind::Texture, 3, false);
        assert!(!q.enqueue_demand(b, ResourceKind::Texture, 0, true));
        let batch = q.next_batch_with_tickets();
        assert_eq!(batch.len(), 2);
        let (gen_id, ticket, uid) = batch[0];
        assert_eq!(uid, b);
        assert!(q.finish_read(gen_id, ticket, uid));
        assert!(!q.finish_read(gen_id, ticket, uid));
        assert_eq!(q.progress().loaded, 1);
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
                    lod_meshes: vec![],
                    material_overrides: vec![],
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
        resolved_mat
            .textures
            .insert("albedo_map".into(), Some(tex_uid));
        let mat = CookedAsset::Material(resolved_mat);
        assert!(streamer.complete(1, mat_uid, &mat));
        assert_eq!(
            streamer.state(tex_uid),
            &AssetLoadState::Queued(LoadPriority::Low)
        );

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

    #[test]
    fn multistage_cancellation_discards_stale_ticket_and_required_failure_blocks_settled() {
        let mut streamer = AsyncAssetStreamer::new(LoadAllAsyncPolicy { max_in_flight: 2 });
        let a = AssetUid::deterministic("test.cancel", "a");
        let b = AssetUid::deterministic("test.cancel", "b");

        assert!(streamer.enqueue_required(a, Some(ResourceKind::Scene)));
        assert!(streamer.enqueue(b, Some(ResourceKind::Texture)));
        let batch = streamer.next_batch_with_tickets();
        assert_eq!(batch.len(), 2);
        let (gen_a, ticket_a, uid_a) = batch[0];
        let (gen_b, ticket_b, uid_b) = batch[1];
        assert_eq!(uid_a, a);
        assert_eq!(uid_b, b);

        // Cancel b while in-flight; late completion with cancelled ticket must be ignored.
        assert_eq!(streamer.cancel(b), Some(ticket_b));
        assert_eq!(streamer.state(b), &AssetLoadState::Missing);
        let dummy = CookedAsset::Material(ResolvedMaterialV2::default_standard_lit());
        assert!(!streamer.complete_ticket(gen_b, ticket_b, b, &dummy));
        assert_eq!(streamer.state(b), &AssetLoadState::Missing);

        // Multi-stage progression on re-enqueued b: Loading -> Decoded -> Loaded -> GpuReady -> Evicting -> Missing.
        assert!(streamer.enqueue(b, Some(ResourceKind::Texture)));
        let batch2 = streamer.next_batch_with_tickets();
        let (gen_b2, ticket_b2, _) = batch2[0];
        assert_ne!(ticket_b2, ticket_b);
        streamer.mark_decoded(b);
        assert_eq!(streamer.state(b), &AssetLoadState::Decoded);
        assert!(streamer.complete_ticket(gen_b2, ticket_b2, b, &dummy));
        assert!(streamer.state(b).is_cpu_ready());
        assert!(!streamer.state(b).is_gpu_ready());
        streamer.mark_gpu_ready(b);
        assert!(streamer.state(b).is_gpu_ready());
        assert_eq!(streamer.progress().gpu_ready, 1);
        streamer.mark_evicting(b);
        assert_eq!(streamer.state(b), &AssetLoadState::Evicting);
        streamer.mark_evicted(b);
        assert_eq!(streamer.state(b), &AssetLoadState::Missing);

        // Required failure must NEVER report settled even with 0 pending work.
        assert!(streamer.fail_ticket(gen_a, ticket_a, a, "missing scene".into()));
        let p = streamer.progress();
        assert_eq!(p.pending(), 0);
        assert_eq!(p.required_failed, 1);
        assert!(!p.is_settled());
    }

    #[test]
    fn three_stage_and_hidden_auto_gating_in_streamer() {
        use crate::fileloader::world_format::{
            SectionAsset, SectionBoxDesc, SectionId, SpatialAxes, StreamingBucketConfig,
            WorldManifest,
        };
        use crate::foundation::Transform;
        use crate::residency::AssetLoadMode;
        use crate::scene::components::LoadModeSpec;

        let mut streamer = AsyncAssetStreamer::default();
        let persistent_uid = AssetUid::deterministic("test.s", "sec0");
        let stream_sec_uid = AssetUid::deterministic("test.s", "sec1");
        let hidden_mesh = AssetUid::deterministic("test.s", "hidden_mesh");
        let visible_mesh = AssetUid::deterministic("test.s", "visible_mesh");
        let always_mesh = AssetUid::deterministic("test.s", "always_mesh");

        // Stage 1: WorldManifest ONLY enqueues persistent Section 0, never streaming boxes.
        let wm = WorldManifest {
            world_uid: AssetUid::deterministic("test.s", "world"),
            name: "W".into(),
            lighting_path: Default::default(),
            post_process: Default::default(),
            spatial_axes: SpatialAxes::Xz,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![],
            persistent_section: persistent_uid,
            sections: vec![SectionBoxDesc {
                section_id: SectionId(1),
                label: "b256".into(),
                bucket_range: 256.0,
                cell_coord: [0, 0, 0],
                aabb_min: [0.0; 3],
                aabb_max: [10.0; 3],
                load_range: 200.0,
                unload_range: 232.0,
                always_loaded: false,
                is_manual: false,
                data_layers: vec![],
                section_uid: stream_sec_uid,
                entity_count: 1,
                estimated_gpu_bytes: 0,
            }],
            groups: vec![],
        };
        let added_wm = streamer.enqueue_dependencies(&CookedAsset::WorldManifest(wm));
        assert_eq!(added_wm, vec![persistent_uid]);
        assert_eq!(streamer.state(stream_sec_uid), &AssetLoadState::Missing);

        // Stage 2: Non-persistent SectionAsset mounts metadata with ZERO heavy mesh fetches.
        let streamed_section = SectionAsset {
            section_id: SectionId(1),
            name: "b256".into(),
            local_offset: Transform::default(),
            entities: vec![
                RenderBundle {
                    id: 1,
                    parent: None,
                    name: "Bldg".into(),
                    transform: Transform::default(),
                    visible: true,
                    mesh_renderer: Some(MeshRendererData {
                        lod_meshes: vec![],
                        material_overrides: vec![],
                        mesh: visible_mesh,
                        materials: vec![None],
                        cast_shadow: true,
                        receive_shadow: true,
                        lightmap: None,
                        reflection_plane: None,
                        render_layer_mask: 1,
                    }),
                    light: None,
                    camera: None,
                    environment: None,
                    animator: None,
                }
                .record(0),
            ],
            asset_summary: vec![],
        };
        assert!(
            streamer
                .enqueue_dependencies(&CookedAsset::Section(streamed_section))
                .is_empty()
        );
        assert_eq!(streamer.state(visible_mesh), &AssetLoadState::Missing);

        // Unpartitioned Scene: skips hidden Auto mesh, enqueues visible Auto + hidden AlwaysResident.
        let mut hidden_rec = RenderBundle {
            id: 1,
            parent: None,
            name: "HiddenCodex".into(),
            transform: Transform::default(),
            visible: false,
            mesh_renderer: Some(MeshRendererData {
                lod_meshes: vec![],
                material_overrides: vec![],
                mesh: hidden_mesh,
                materials: vec![None],
                cast_shadow: true,
                receive_shadow: true,
                lightmap: None,
                reflection_plane: None,
                render_layer_mask: 1,
            }),
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .record(0);
        hidden_rec.put(LoadModeSpec {
            mode: AssetLoadMode::Auto,
        });

        let mut always_rec = RenderBundle {
            id: 2,
            parent: None,
            name: "Prewarmed".into(),
            transform: Transform::default(),
            visible: false,
            mesh_renderer: Some(MeshRendererData {
                lod_meshes: vec![],
                material_overrides: vec![],
                mesh: always_mesh,
                materials: vec![None],
                cast_shadow: true,
                receive_shadow: true,
                lightmap: None,
                reflection_plane: None,
                render_layer_mask: 1,
            }),
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .record(1);
        always_rec.put(LoadModeSpec {
            mode: AssetLoadMode::AlwaysResident,
        });

        let visible_rec = RenderBundle {
            id: 3,
            parent: None,
            name: "VisibleProp".into(),
            transform: Transform::default(),
            visible: true,
            mesh_renderer: Some(MeshRendererData {
                lod_meshes: vec![],
                material_overrides: vec![],
                mesh: visible_mesh,
                materials: vec![None],
                cast_shadow: true,
                receive_shadow: true,
                lightmap: None,
                reflection_plane: None,
                render_layer_mask: 1,
            }),
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .record(2);

        let scene = SceneAsset {
            name: "Test".into(),
            entities: vec![hidden_rec, always_rec, visible_rec],
            ..Default::default()
        };
        let added_scene = streamer.enqueue_dependencies(&CookedAsset::Scene(scene));
        assert!(added_scene.contains(&visible_mesh));
        assert!(added_scene.contains(&always_mesh));
        assert!(!added_scene.contains(&hidden_mesh));
    }
}
