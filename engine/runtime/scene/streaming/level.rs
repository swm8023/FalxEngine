//! File instances live in the ECS World. A Level is one placement in a mounted
//! file. Its entry can be an ordinary scene or a manifest plus Cells. Asset
//! reads are shared by UID, but each placement gets its own hierarchy and holds.
#[path = "column_commit.rs"]
mod column_commit;
#[path = "column_delivery.rs"]
mod column_delivery;
pub use column_delivery::{ColumnRequest, DeliverColumns};
#[path = "detached.rs"]
mod detached;
use super::cell_box::{CellRuntime, collect_streaming_sources};
use super::cell_install::CellFile;
use super::{
    CellMembership, GroupResidencyState, LevelActivity, PRIORITY_CRITICAL, WorldStreamingState,
};
use crate::{
    ecs::{Component, DetectChanges, EcsWorldExt, Entity, Resource, Tick, With},
    fileloader::{
        cooked::{CellAsset, CellId, SceneAsset, WorldManifest},
        ecs_asset::PersistentId,
        uid::{AssetUid, ResourceKind},
        world_format::{DataLayerDef, SpatialAxes},
    },
    foundation::{
        Result, TargetId, ensure,
        math::{Affine3, Mat4, Vec3},
    },
    platform::time::Instant,
    residency::{AssetLease, AssetLifecycleManager, AssetLoadMode, AssetResidencyState},
    scene::{
        AssetStore, FilePlacement, Name, Parent, Pose, World, WorldTransform,
        components::{CellBox, DataLayersSpec, LevelSpec, LodSpec},
        hierarchy,
    },
};
pub use detached::ResidenceReceipt;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// Present on a control Entity independently of whether the Cell has been read.
/// `id` names an instance in this World. `local_id` belongs to the source file.
#[derive(Component, Clone, Copy, Debug)]
pub struct Cell {
    pub id: CellId,
    pub local_id: CellId,
    pub asset: AssetUid,
    pub placement: Option<Entity>,
}

/// Recreated on mount. Only active instances participate in gameplay binding.
pub struct ActiveCell {
    pub instance: u64,
    pub id: CellId,
    pub local_id: CellId,
    pub placement: Option<Entity>,
    pub source_id_to_entity: HashMap<u32, Entity>,
    pub active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamRequest {
    LoadLevel(Entity),
    PinLevel(Entity),
    PinCell(CellId),
    PinEntity(Entity),
}

#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub struct LevelStatus {
    pub requested: bool,
    pub mounted: bool,
    pub active: bool,
    pub loads: u32,
    pub pins: u32,
    pub failure: Option<String>,
}

#[derive(Default)]
struct Placement {
    scene: AssetUid,
    entry: Option<AssetLease>,
    persistent: Option<AssetLease>,
    root: Option<CellId>,
    cells: HashMap<CellId, CellId>,
    // Built once per placement, shared by all of its Cell commits.
    groups: Option<Arc<HashMap<u32, u32>>>,
    group_bounds: Vec<(u32, Vec3, f32)>,
    bounds_tick: Option<Tick>,
    active: bool,
    revision: u64,
    waiting_frames: u32,
}

impl Placement {
    fn bounds_current(&self, world: &World, anchor: Entity) -> bool {
        // Standalone callers may update a pose twice before the next ECS
        // tick. Only reuse projections from an earlier, unchanged tick.
        self.group_bounds.is_empty()
            || self.bounds_tick.is_some_and(|tick| {
                tick != world.ecs.read_change_tick()
                    && world
                        .ecs
                        .entity(anchor)
                        .get_ref::<WorldTransform>()
                        .is_some_and(|pose| pose.last_changed() == tick)
            })
    }

    fn update_group_bounds(&mut self, world: &mut World, anchor: Entity) {
        if self.group_bounds.is_empty() {
            return;
        }
        let pose = world.ecs.entity(anchor).get_ref::<WorldTransform>();
        let transform = pose
            .as_ref()
            .map_or(glam::Affine3::IDENTITY, |pose| pose.model);
        self.bounds_tick = pose.map(|pose| pose.last_changed());
        let scale = super::WorldBounds::sphere_scale(transform.matrix3);
        if let Some(mut table) = world.group_residency_mut() {
            for &(id, center, radius) in &self.group_bounds {
                let center = transform.transform_point3(center);
                let radius = radius * scale;
                if table
                    .get(id)
                    .is_some_and(|g| g.center != center || g.radius != radius)
                    && let Some(group) = table.get_mut(id)
                {
                    group.center = center;
                    group.radius = radius;
                }
            }
        }
    }

    fn failure(&self, lifecycle: &AssetLifecycleManager) -> Option<String> {
        [self.persistent, self.entry]
            .into_iter()
            .flatten()
            .find_map(
                |lease| match &lifecycle.entry(lease.uid, lease.kind)?.state {
                    AssetResidencyState::Failed { message, .. } => Some(message.clone()),
                    _ => None,
                },
            )
    }

    fn release(&mut self, lifecycle: &mut AssetLifecycleManager) {
        for lease in [self.entry.take(), self.persistent.take()]
            .into_iter()
            .flatten()
        {
            lifecycle.release_lease(lease);
        }
    }
}

/// Only live mounted files and current requests are tracked. Unloaded content
/// is represented by the Level or Cell component on its owner, never a shadow tree.
#[derive(Resource, Default)]
pub(crate) struct MountedFiles {
    edits: detached::Edits,
    root_leases: Option<[AssetLease; 2]>,
    root: AssetUid,
    editing: bool,
    last_instance: u64,
    mount_revision: u64,
    next_cell: u32,
    next_group: u32,
    mounted: BTreeMap<CellId, ActiveCell>,
    source_lookup: HashMap<(Option<Entity>, u32), Entity>,
    placements: HashMap<Entity, Placement>,
    holds: HashMap<(Option<Entity>, StreamRequest), u32>,
}

impl MountedFiles {
    pub(super) fn bump_mount_revision(&mut self) {
        self.mount_revision = self.mount_revision.wrapping_add(1);
    }

    pub(super) fn insert_mounted(&mut self, id: CellId, cell: ActiveCell) {
        if let Some(old) = self.mounted.insert(id, cell) {
            for (&sid, &e) in &old.source_id_to_entity {
                if self.source_lookup.get(&(old.placement, sid)) == Some(&e) {
                    self.source_lookup.remove(&(old.placement, sid));
                }
            }
        }
        let inserted = &self.mounted[&id];
        for (&sid, &e) in &inserted.source_id_to_entity {
            self.source_lookup.insert((inserted.placement, sid), e);
        }
        self.bump_mount_revision();
    }

    pub(super) fn remove_mounted(&mut self, id: CellId) -> Option<ActiveCell> {
        let cell = self.mounted.remove(&id)?;
        for (&sid, &e) in &cell.source_id_to_entity {
            if self.source_lookup.get(&(cell.placement, sid)) == Some(&e) {
                self.source_lookup.remove(&(cell.placement, sid));
            }
        }
        self.bump_mount_revision();
        Some(cell)
    }

    pub(super) fn insert_mounted_entity(&mut self, id: CellId, source: u32, entity: Entity) {
        if let Some(cell) = self.mounted.get_mut(&id) {
            cell.source_id_to_entity.insert(source, entity);
            self.source_lookup.insert((cell.placement, source), entity);
        }
        self.bump_mount_revision();
    }

    pub(super) fn remove_mounted_entity(&mut self, id: CellId, source: u32) {
        if let Some(cell) = self.mounted.get_mut(&id)
            && let Some(entity) = cell.source_id_to_entity.remove(&source)
            && self.source_lookup.get(&(cell.placement, source)) == Some(&entity)
        {
            self.source_lookup.remove(&(cell.placement, source));
        }
        self.bump_mount_revision();
    }

    pub(super) fn forget_entities(&mut self, removed: &HashSet<Entity>) {
        if removed.is_empty() {
            return;
        }
        for cell in self.mounted.values_mut() {
            let placement = cell.placement;
            cell.source_id_to_entity.retain(|&sid, &mut entity| {
                if removed.contains(&entity) {
                    if self.source_lookup.get(&(placement, sid)) == Some(&entity) {
                        self.source_lookup.remove(&(placement, sid));
                    }
                    return false;
                }
                true
            });
        }
        self.bump_mount_revision();
    }
}

#[derive(Default)]
pub(super) struct Holds {
    pub cells: HashSet<CellId>,
    placements: HashSet<Entity>,
    pub pinned_levels: HashSet<Entity>,
    counts: HashMap<Entity, (u32, u32)>,
}

impl World {
    pub fn set_root_scene_uid(&mut self, uid: AssetUid) {
        let mut files = self.ecs.resource_mut::<MountedFiles>();
        if files.root != uid {
            files.root = uid;
            files.bump_mount_revision();
        }
    }

    /// Editor worlds mount source files even when Play has registered temporary
    /// manifest addresses in the same store.
    pub fn set_source_editing(&mut self, editing: bool) {
        // Keep the mapping policy local to this World.
        self.ecs.resource_mut::<MountedFiles>().editing = editing;
    }

    pub(crate) fn source_editing(&self) -> bool {
        self.ecs.resource::<MountedFiles>().editing
    }

    /// Editing a column map uses its own preview clock while retaining normal
    /// streamed Level lookup. Source editing additionally changes that lookup.
    pub(crate) fn volume_editing(&self) -> bool {
        self.source_editing()
            || self.column_directory(self.root_scene_uid()).is_some_and(|dir| {
                dir.file.entry().purpose == crate::fileloader::world_format::cell_codec::Purpose::Edit
            })
    }

    /// Only sources requested by live Levels can trigger a Play cook.
    pub fn pending_level_sources(&self) -> impl Iterator<Item = AssetUid> + '_ {
        self.ecs
            .resource::<MountedFiles>()
            .placements
            .values()
            .filter(|p| p.root.is_none())
            .filter_map(|p| {
                p.entry
                    .filter(|l| l.kind == ResourceKind::Scene)
                    .map(|l| l.uid)
            })
    }

    pub fn root_scene_uid(&self) -> AssetUid {
        self.ecs.resource::<MountedFiles>().root
    }

    pub fn stream_request_count(&self, caller: Option<Entity>, request: StreamRequest) -> u32 {
        self.ecs
            .resource::<MountedFiles>()
            .holds
            .get(&(caller, request))
            .copied()
            .unwrap_or(0)
    }

    pub fn mounted_cells(&self) -> impl Iterator<Item = &ActiveCell> {
        self.ecs.resource::<MountedFiles>().mounted.values()
    }

    pub(crate) fn mount_revision(&self) -> u64 {
        self.ecs.resource::<MountedFiles>().mount_revision
    }

    pub(crate) fn mounted_entity_for_source(&self, id: CellId, source: u32) -> Option<Entity> {
        self.ecs
            .resource::<MountedFiles>()
            .mounted
            .get(&id)?
            .source_id_to_entity
            .get(&source)
            .copied()
    }

    pub(crate) fn forget_mounted_entities(&mut self, removed: &HashSet<Entity>) {
        self.ecs
            .resource_mut::<MountedFiles>()
            .forget_entities(removed);
    }

    /// Retry just the failed entry and required Cell 0 of the requested instance.
    pub fn retry_level(&self, placement: Entity, lifecycle: &mut AssetLifecycleManager) -> bool {
        let Some(instance) = self
            .ecs
            .resource::<MountedFiles>()
            .placements
            .get(&placement)
        else {
            return false;
        };
        let mut retried = false;
        for lease in [instance.entry, instance.persistent].into_iter().flatten() {
            if lifecycle
                .entry(lease.uid, lease.kind)
                .is_some_and(|entry| matches!(entry.state, AssetResidencyState::Failed { .. }))
            {
                lifecycle.retry_failed(lease.uid, lease.kind);
                retried = true;
            }
        }
        retried
    }

    pub fn retry_cell(&self, id: CellId, lifecycle: &mut AssetLifecycleManager) -> bool {
        let Some(state) = self.streaming_state() else {
            return false;
        };
        let Some(&index) = state.cell_index.get(&id) else {
            return false;
        };
        let Some(lease) = state.cells[index].cell_lease else {
            return false;
        };
        lifecycle.retry_failed(lease.uid, lease.kind);
        true
    }

    pub fn active_cells(&self) -> impl Iterator<Item = &ActiveCell> {
        self.mounted_cells().filter(|c| c.active)
    }

    pub fn resolve_file_entity(&self, owner: Entity, source_id: u32) -> Option<Entity> {
        if let Some(path) = self.detached_path(owner) {
            let mut path = path.to_vec();
            *path.last_mut()? = source_id;
            return self.resolve_instance_path(&path);
        }
        let id = self.ecs.get::<CellMembership>(owner)?.0;
        if let Some(entity) = self.entity_for_source_id(id, source_id) {
            return Some(entity);
        }
        let files = self.ecs.resource::<MountedFiles>();
        let placement = files.mounted.get(&id).and_then(|c| c.placement);
        if placement.is_none()
            && let Some(&entity) = self.source_id_to_entity.get(&source_id)
        {
            return Some(entity);
        }
        if self.has_detached() {
            let mut path = self.instance_path(owner)?;
            *path.last_mut()? = source_id;
            if let Some(e) = self.detached_at(&path) {
                return Some(e);
            }
        }
        files.source_lookup.get(&(placement, source_id)).copied()
    }

    /// Source IDs along the path from the root; runtime Entity handles need
    /// not survive a remount for the selection to resolve to the same item.
    pub fn instance_path(&self, mut entity: Entity) -> Option<Vec<u32>> {
        let files = self.ecs.resource::<MountedFiles>();
        let mut result = Vec::new();
        loop {
            if let Some(path) = self.detached_path(entity) {
                result.extend(path.iter().rev().copied());
                break;
            }
            result.push(self.ecs.get::<PersistentId>(entity)?.0);
            let id = self.ecs.get::<CellMembership>(entity)?.0;
            let Some(owner) = files.mounted.get(&id).and_then(|c| c.placement) else {
                break;
            };
            entity = owner;
        }
        result.reverse();
        Some(result)
    }

    pub fn resolve_instance_path(&self, path: &[u32]) -> Option<Entity> {
        let files = self.ecs.resource::<MountedFiles>();
        let has_detached = !files.edits.live.is_empty();
        if has_detached
            && let Some(e) = files
                .edits
                .live
                .get(path)
                .copied()
                .filter(|&e| self.ecs.contains_entity(e))
        {
            return Some(e);
        }
        let mut placement = None;
        for (i, &id) in path.iter().enumerate() {
            if has_detached
                && let Some(e) = files
                    .edits
                    .live
                    .get(&path[..=i])
                    .copied()
                    .filter(|&e| self.ecs.contains_entity(e))
            {
                placement = Some(e);
                continue;
            }
            let entity = if placement.is_none() {
                self.source_id_to_entity.get(&id).copied()
            } else {
                None
            };
            placement =
                Some(entity.or_else(|| files.source_lookup.get(&(placement, id)).copied())?);
        }
        placement
    }

    /// Each caller releases only its own load or pin. A behavior's remaining
    /// requests disappear automatically when its owner leaves the World.
    pub fn request_streaming(
        &mut self,
        caller: Option<Entity>,
        request: StreamRequest,
        hold: bool,
    ) -> bool {
        if hold {
            let valid = match request {
                StreamRequest::LoadLevel(e) | StreamRequest::PinLevel(e) => {
                    self.ecs.get::<LevelSpec>(e).is_some()
                }
                StreamRequest::PinCell(id) => {
                    id.is_persistent()
                        || self
                            .streaming_state()
                            .is_some_and(|s| s.cell_index.contains_key(&id))
                        || self
                            .ecs
                            .resource::<MountedFiles>()
                            .mounted
                            .contains_key(&id)
                }
                StreamRequest::PinEntity(e) => self.ecs.get::<CellMembership>(e).is_some(),
            };
            if !valid || caller.is_some_and(|e| !self.ecs.contains_entity(e)) {
                return false;
            }
        }
        let mut files = self.ecs.resource_mut::<MountedFiles>();
        let key = (caller, request);
        if hold {
            let n = files.holds.entry(key).or_default();
            *n = n.saturating_add(1);
        } else if let Some(n) = files.holds.get_mut(&key) {
            *n -= 1;
            if *n == 0 {
                files.holds.remove(&key);
            }
        } else {
            return false;
        }
        true
    }

    pub fn load_level(&mut self, placement: Entity) -> bool {
        self.request_streaming(None, StreamRequest::LoadLevel(placement), true)
    }
    pub fn unload_level(&mut self, placement: Entity) -> bool {
        self.request_streaming(None, StreamRequest::LoadLevel(placement), false)
    }
    pub fn pin_level(&mut self, placement: Entity) -> bool {
        self.request_streaming(None, StreamRequest::PinLevel(placement), true)
    }
    pub fn unpin_level(&mut self, placement: Entity) -> bool {
        self.request_streaming(None, StreamRequest::PinLevel(placement), false)
    }
    pub fn pin_entity(&mut self, entity: Entity) -> bool {
        self.request_streaming(None, StreamRequest::PinEntity(entity), true)
    }
    pub fn unpin_entity(&mut self, entity: Entity) -> bool {
        self.request_streaming(None, StreamRequest::PinEntity(entity), false)
    }
    pub fn pin_cell(&mut self, id: CellId) -> bool {
        self.request_streaming(None, StreamRequest::PinCell(id), true)
    }
    pub fn unpin_cell(&mut self, id: CellId) -> bool {
        self.request_streaming(None, StreamRequest::PinCell(id), false)
    }

    fn take_cell_id(&mut self) -> CellId {
        loop {
            let id = {
                let mut files = self.ecs.resource_mut::<MountedFiles>();
                let id = CellId(u32::MAX - files.next_cell);
                files.next_cell += 1;
                id
            };
            if !self
                .streaming_state()
                .is_some_and(|s| s.cell_index.contains_key(&id))
            {
                return id;
            }
        }
    }

    fn take_group_id(&mut self) -> u32 {
        loop {
            let id = {
                let mut files = self.ecs.resource_mut::<MountedFiles>();
                let id = u32::MAX - files.next_group;
                files.next_group += 1;
                id
            };
            if !self.group_residency().is_some_and(|g| g.get(id).is_some()) {
                return id;
            }
        }
    }

    // Root files are part of the live World, even while Play is paused.
    pub(crate) fn retain_root_files(
        &mut self,
        store: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
    ) {
        // Publish the initial baseline for the first Gameplay update. There
        // is no simulation delta or active binding set until the first frame.
        crate::volume::publish(self, store, lifecycle);
        crate::scene::hierarchy::propagate_resolved_poses_now(&mut self.ecs);
        let Some(state) = self.streaming_state() else {
            return;
        };
        if self.ecs.resource::<MountedFiles>().root_leases.is_some() {
            return;
        }
        let cell = state.manifest.persistent_cell;
        let entry = if let Some(dir) = self.column_directory(state.manifest.world_uid) {
            dir.ready(lifecycle);
            dir.file.uid
        } else if let Some(entry) = store.map_key(cell) {
            entry
        } else {
            return;
        };
        self.ecs.resource_mut::<MountedFiles>().root_leases = Some([
            lifecycle.acquire_cpu_lease(
                entry,
                ResourceKind::WorldManifest,
                PRIORITY_CRITICAL,
                false,
            ),
            lifecycle.acquire_cpu_lease(cell, ResourceKind::Cell, PRIORITY_CRITICAL, false),
        ]);
    }

    pub(crate) fn release_file_leases(&mut self, lifecycle: &mut AssetLifecycleManager) {
        if let Some(leases) = self.ecs.resource_mut::<MountedFiles>().root_leases.take() {
            for lease in leases {
                lifecycle.release_lease(lease);
            }
        }
        for placement in self
            .ecs
            .resource_mut::<MountedFiles>()
            .placements
            .values_mut()
        {
            placement.release(lifecycle);
        }
    }

    pub(crate) fn take_mounted_cell(&mut self, id: CellId) -> Option<ActiveCell> {
        self.ecs.resource_mut::<MountedFiles>().remove_mounted(id)
    }

    pub(crate) fn forget_placement(
        &mut self,
        entity: Entity,
        lifecycle: Option<&mut AssetLifecycleManager>,
    ) {
        let placement = self
            .ecs
            .resource_mut::<MountedFiles>()
            .placements
            .remove(&entity);
        if let Some(placement) = placement {
            self.close_placement(placement, lifecycle);
        }
    }

    fn close_placement(
        &mut self,
        mut placement: Placement,
        mut lifecycle: Option<&mut AssetLifecycleManager>,
    ) {
        // Remove descendant bindings and leases before removing the ECS parent.
        let mut cells: Vec<_> = placement.cells.values().copied().collect();
        cells.sort_unstable();
        let mut work = crate::scene::UnmountWork::default();
        for &id in &cells {
            if self
                .ecs
                .resource::<MountedFiles>()
                .mounted
                .contains_key(&id)
            {
                // Keep the per-file order and recheck after nested Level teardown.
                self.unmount_siblings(&[id], lifecycle.as_deref_mut(), &mut work);
            }
        }
        if !cells.is_empty()
            && let Some(mut state) = self.streaming_state_mut()
        {
            let mut controls = Vec::new();
            for id in cells {
                let Some(b) = state.remove_control(id) else {
                    continue;
                };
                if let Some(lease) = b.cell_lease
                    && let Some(mgr) = lifecycle.as_deref_mut()
                {
                    mgr.release_lease(lease);
                }
                if let Some(e) = b.control {
                    controls.push(e);
                }
            }
            for entity in controls {
                if self.ecs.contains_entity(entity) {
                    self.ecs.despawn(entity);
                }
            }
        }
        if let Some(groups) = &placement.groups
            && let Some(mut table) = self.group_residency_mut()
        {
            let group_ids: HashSet<_> = groups.values().copied().collect();
            table.states.retain(|g| !group_ids.contains(&g.group_id));
            table.reindex();
        }
        if let Some(lifecycle) = lifecycle {
            placement.release(lifecycle);
        }
    }

    pub(super) fn holds(&self) -> Holds {
        let mut holds = Holds::default();
        let files = self.ecs.resource::<MountedFiles>();
        let mut pending = Vec::new();
        for (&(caller, request), &count) in &files.holds {
            if caller.is_some_and(|e| !self.ecs.contains_entity(e)) {
                continue;
            }
            match request {
                StreamRequest::LoadLevel(e) | StreamRequest::PinLevel(e) => {
                    let n = holds.counts.entry(e).or_default();
                    if matches!(request, StreamRequest::PinLevel(_)) {
                        holds.pinned_levels.insert(e);
                        n.1 = n.1.saturating_add(count);
                    } else {
                        n.0 = n.0.saturating_add(count);
                    }
                    holds.placements.insert(e);
                    if let Some(c) = self.ecs.get::<CellMembership>(e) {
                        pending.push(c.0);
                    }
                }
                StreamRequest::PinCell(id) => pending.push(id),
                StreamRequest::PinEntity(e) => {
                    if let Some(c) = self.ecs.get::<CellMembership>(e) {
                        pending.push(c.0);
                    }
                }
            }
        }
        let state = self.streaming_state();
        if let Some(state) = state {
            pending.extend(state.manual_pins.iter().copied());
        }
        while let Some(id) = pending.pop() {
            if !holds.cells.insert(id) {
                continue;
            }
            let owner = files
                .mounted
                .get(&id)
                .and_then(|c| c.placement)
                .or_else(|| {
                    state.and_then(|s| s.cell_index.get(&id).and_then(|&i| s.cells[i].placement))
                });
            if let Some(e) = owner
                && holds.placements.insert(e)
                && let Some(c) = self.ecs.get::<CellMembership>(e)
            {
                pending.push(c.0);
            }
        }
        holds
    }

    pub(crate) fn init_source_streaming(&mut self, scene: &SceneAsset) {
        if scene.world_partition.is_none()
            && !scene.entities.iter().any(|e| {
                [
                    "falx.level",
                    "falx.cell_box",
                    "falx.data_layers",
                    "falx.lod",
                ]
                .iter()
                .any(|k| e.components.contains_key(*k))
            })
        {
            return;
        }
        let settings = scene.world_partition.clone().unwrap_or_default();
        // Source files have no generated Cells. They still own layer switches and sources.
        self.init_world_streaming(WorldManifest {
            world_uid: AssetUid::NIL,
            name: scene.name.clone(),
            lighting_path: scene.lighting_path,
            post_process: scene.post_process,
            spatial_axes: settings.spatial_axes,
            buckets: settings.buckets,
            data_layers: settings.data_layers,
            persistent_cell: AssetUid::NIL,
            cells: Vec::new(),
            groups: Vec::new(),
        });
        self.register_source_layers(scene);
        let groups = super::source::source_groups(self, &scene.entities, &scene.models);
        if !groups.is_empty() {
            let active = self
                .ecs
                .resource::<WorldStreamingState>()
                .active_data_layers
                .clone();
            let mut table = self.ecs.resource_mut::<super::GroupResidencyTable>();
            table.states = groups
                .iter()
                .map(|g| GroupResidencyState::from_desc(g, &active))
                .collect();
            table.reindex();
        }
    }

    fn register_source_layers(&mut self, scene: &SceneAsset) {
        let Some(mut state) = self.streaming_state_mut() else {
            return;
        };
        if let Some(wp) = &scene.world_partition {
            state.add_layers(&wp.data_layers);
        }
        for row in &scene.entities {
            let names = row
                .read::<DataLayersSpec>()
                .ok()
                .flatten()
                .into_iter()
                .flat_map(|dl| dl.layers)
                .chain(
                    row.read::<CellBox>()
                        .ok()
                        .flatten()
                        .into_iter()
                        .flat_map(|b| b.data_layers),
                )
                .chain(
                    row.read::<LevelSpec>()
                        .ok()
                        .flatten()
                        .into_iter()
                        .flat_map(|l| l.data_layers),
                );
            for name in names {
                state.register_layer(&name, true);
            }
        }
    }

    pub(crate) fn create_cell_controls(&mut self) {
        self.create_cell_controls_from(0);
    }

    fn create_cell_controls_from(&mut self, start: usize) {
        let Some(state) = self.streaming_state() else {
            return;
        };
        let controls: Vec<_> = state
            .cells
            .iter()
            .enumerate()
            .skip(start)
            .filter_map(|(i, b)| {
                if b.control.is_some() {
                    return None;
                }
                let desc = &b.desc;
                let center =
                    (Vec3::from_array(desc.aabb_min) + Vec3::from_array(desc.aabb_max)) * 0.5;
                Some((
                    i,
                    Name(desc.label.clone()),
                    Pose {
                        translation: center.to_array(),
                        ..Default::default()
                    },
                    Cell {
                        id: desc.cell_id,
                        local_id: b.local_id,
                        asset: desc.cell_uid,
                        placement: b.placement,
                    },
                ))
            })
            .collect();
        for (i, name, transform, cell) in controls {
            let entity = if let Some(owner) = cell.placement {
                self.ecs.spawn((name, transform, cell, Parent(owner))).id()
            } else {
                self.ecs.spawn((name, transform, cell)).id()
            };
            self.ecs.resource_mut::<WorldStreamingState>().cells[i].control = Some(entity);
        }
    }

    pub fn mount_cell(
        &mut self,
        cell: &CellAsset,
        store: &AssetStore,
        target: TargetId,
    ) -> Result<Vec<Entity>> {
        let rows = self.mount_cell_as(cell.cell_id, cell, store, target)?;
        super::StreamingActivitySystem(&mut self.ecs);
        Ok(rows)
    }

    /// Reuse validation only while the exact immutable decoded allocation is
    /// alive. Eviction never keeps its payload resident, and replacing the UID
    /// with a different revision always triggers fresh validation.
    pub(super) fn mount_ready_cell(
        &mut self,
        id: CellId,
        cell: &CellFile,
        store: &AssetStore,
        target: TargetId,
        bypass_range: bool,
    ) -> Result<()> {
        let cell = match cell {
            CellFile::Columns(file) => {
                return self.mount_column_cell(id, file, store, target, bypass_range);
            }
            CellFile::Source(cell) => cell,
        };
        self.mount_cell_as(id, cell, store, target)?;
        let mut state = self.ecs.resource_mut::<WorldStreamingState>();
        let index = state.cell_index[&id];
        state.cells[index].validated = Arc::downgrade(cell);
        Ok(())
    }

    fn mount_cell_as(
        &mut self,
        id: CellId,
        cell: &CellAsset,
        store: &AssetStore,
        target: TargetId,
    ) -> Result<Vec<Entity>> {
        let (owner, active) = if let Some(b) = self
            .streaming_state()
            .and_then(|s| s.cell_index.get(&id).map(|&i| &s.cells[i]))
        {
            ensure(
                cell.cell_id == b.local_id,
                "Cell file does not match its control Entity",
            )?;
            (b.placement, b.active)
        } else {
            (None, true)
        };
        let groups = owner
            .and_then(|e| self.ecs.resource::<MountedFiles>().placements.get(&e))
            .and_then(|p| p.groups.clone());
        self.mount_file(id, owner, active, cell, groups.as_deref(), store, target)
    }

    #[allow(clippy::too_many_arguments)]
    fn mount_file(
        &mut self,
        id: CellId,
        owner: Option<Entity>,
        active: bool,
        cell: &CellAsset,
        groups: Option<&HashMap<u32, u32>>,
        store: &AssetStore,
        target: TargetId,
    ) -> Result<Vec<Entity>> {
        if let Some(mounted) = self.ecs.resource::<MountedFiles>().mounted.get(&id) {
            return Ok(cell
                .entities
                .iter()
                .filter_map(|row| mounted.source_id_to_entity.get(&row.id).copied())
                .collect());
        }
        let validated = self.streaming_state().is_some_and(|s| {
            s.cell_index
                .get(&id)
                .is_some_and(|&i| std::ptr::eq(s.cells[i].validated.as_ptr(), cell))
        });
        // The placement predates this validated file-local tree. Attaching
        // each freshly spawned root to it cannot introduce a parent cycle.
        ensure(
            owner.is_none_or(|e| self.ecs.contains_entity(e)),
            "Level placement missing before Cell mount",
        )?;
        let start = Instant::now();
        if !validated {
            cell.validate()?;
        }
        if let Some(mut state) = self.streaming_state_mut() {
            state.mount_stats.prepare_us += start.elapsed().as_micros() as u64;
        }
        let start = Instant::now();
        let skip = self.skip_records(owner, self.file_uid(id, owner), &cell.entities);
        let include = |row: &&crate::fileloader::ecs_asset::Record| {
            skip.as_ref().is_none_or(|ids| !ids.contains(&row.id))
        };
        let (spawned, _, _) = self.spawn_source_records(
            FilePlacement {
                id,
                owner,
                local_offset: cell.local_offset,
                models: &cell.models,
                groups,
                skip: skip.as_ref(),
            },
            &cell.entities,
            store,
            target,
        )?;
        if !active {
            for &entity in &spawned {
                self.ecs.entity_mut(entity).insert(LevelActivity(false));
            }
        }
        let map = cell
            .entities
            .iter()
            .filter(include)
            .zip(&spawned)
            .map(|(r, &e)| (r.id, e))
            .collect();
        let mut files = self.ecs.resource_mut::<MountedFiles>();
        files.last_instance += 1;
        let instance = files.last_instance;
        files.insert_mounted(
            id,
            ActiveCell {
                instance,
                id,
                local_id: cell.cell_id,
                placement: owner,
                source_id_to_entity: map,
                active,
            },
        );
        if let Some(mut state) = self.streaming_state_mut() {
            state.mount_stats.structure_us += start.elapsed().as_micros() as u64;
        }
        Ok(spawned)
    }

    pub(super) fn activate_cell(&mut self, id: CellId, active: bool) {
        let entities = {
            let mut files = self.ecs.resource_mut::<MountedFiles>();
            let Some(cell) = files.mounted.get_mut(&id) else {
                return;
            };
            if cell.active == active {
                return;
            }
            cell.active = active;
            let entities = cell
                .source_id_to_entity
                .values()
                .copied()
                .collect::<Vec<_>>();
            files.bump_mount_revision();
            entities
        };
        for entity in entities {
            if let Some(mut status) = self.ecs.get_mut::<LevelActivity>(entity) {
                status.0 = active;
            } else if !active && self.ecs.contains_entity(entity) {
                self.ecs.entity_mut(entity).insert(LevelActivity(false));
            }
        }
    }

    fn open_manifest(
        &mut self,
        anchor: Entity,
        p: &mut Placement,
        manifest: &Arc<WorldManifest>,
    ) -> Result<()> {
        manifest.validate()?;
        ensure(
            manifest.world_uid == p.scene,
            "Level manifest belongs to a different scene",
        )?;
        self.install_manifest(anchor, p, manifest);
        Ok(())
    }

    fn install_manifest(
        &mut self,
        anchor: Entity,
        p: &mut Placement,
        manifest: &Arc<WorldManifest>,
    ) {
        for desc in &manifest.cells {
            p.cells
                .entry(desc.cell_id)
                .or_insert_with(|| self.take_cell_id());
        }
        let (layers, active, start) = {
            let mut state = self.ecs.resource_mut::<WorldStreamingState>();
            let layers = state.add_layers(&manifest.data_layers);
            let start = state.cells.len();
            state.cells.reserve(manifest.cells.len());
            state.cell_index.reserve(manifest.cells.len());
            for (row, source) in manifest.cells.iter().enumerate() {
                let id = p.cells[&source.cell_id];
                let remapped = (!source.data_layers.is_empty())
                    .then(|| remap_layers(&source.data_layers, &layers).into_boxed_slice());
                let cell = CellRuntime::new(manifest, row, id, Some(anchor), remapped);
                let i = state.cells.len();
                state.cell_index.insert(cell.desc.cell_id, i);
                state.cells.push(cell);
            }
            state.add_partition(Some(anchor), start);
            (layers, state.active_data_layers.clone(), start)
        };
        self.add_groups(anchor, p, &manifest.groups, &active, Some(&layers));
        self.create_cell_controls_from(start);
    }

    fn add_groups(
        &mut self,
        anchor: Entity,
        p: &mut Placement,
        groups: &[crate::fileloader::world_format::GroupDesc],
        active: &HashSet<u16>,
        layers: Option<&HashMap<u16, u16>>,
    ) {
        if groups.is_empty() {
            return;
        }
        let ids = Arc::make_mut(p.groups.get_or_insert_with(Default::default));
        ids.reserve(groups.len());
        for g in groups {
            ids.entry(g.group_id)
                .or_insert_with(|| self.take_group_id());
        }
        let mut table = self
            .group_residency_mut()
            .expect("manifest installs HLOD table");
        for desc in groups {
            let mut group = GroupResidencyState::from_desc(desc, active);
            group.group_id = ids[&desc.group_id];
            group.parent_group_id = desc.parent_group_id.and_then(|id| ids.get(&id).copied());
            group.proxy_cell = desc.proxy_cell.and_then(|id| p.cells.get(&id).copied());
            if let Some(layers) = layers {
                group.data_layer_ids = remap_layers(&desc.data_layers, layers);
            }
            p.group_bounds
                .push((group.group_id, group.center, group.radius));
            table.states.push(group);
        }
        table.reindex();
        p.update_group_bounds(self, anchor);
    }
}

impl WorldStreamingState {
    fn register_layer(&mut self, name: &str, enabled: bool) -> Option<u16> {
        if let Some(&id) = self.data_layer_name_to_id.get(name) {
            return Some(id);
        }
        let id = self
            .data_layer_name_to_id
            .values()
            .copied()
            .max()
            .unwrap_or(0)
            .checked_add(1)?;
        self.data_layer_name_to_id.insert(name.to_owned(), id);
        self.extra_layers.push(DataLayerDef {
            id,
            name: name.to_owned(),
            default_active: enabled,
        });
        if enabled {
            self.active_data_layers.insert(id);
        }
        Some(id)
    }
    fn add_layers(&mut self, defs: &[DataLayerDef]) -> HashMap<u16, u16> {
        defs.iter()
            .filter_map(|dl| {
                self.register_layer(&dl.name, dl.default_active)
                    .map(|id| (dl.id, id))
            })
            .collect()
    }
}

fn remap_layers(source: &[u16], mapping: &HashMap<u16, u16>) -> Vec<u16> {
    source
        .iter()
        .filter_map(|id| mapping.get(id).copied())
        .collect()
}

fn world_matrix(world: &World, entity: Entity) -> Mat4 {
    world
        .ecs
        .get::<WorldTransform>(entity)
        .map(WorldTransform::matrix)
        .unwrap_or(Mat4::IDENTITY)
}

pub(super) fn level_transforms(world: &World, output: &mut HashMap<Entity, (Mat4, bool)>) {
    output.clear();
    output.extend(
        world
            .ecs
            .resource::<MountedFiles>()
            .placements
            .iter()
            .filter(|(_, p)| p.cells.len() > 1)
            .map(|(&e, p)| (e, (world_matrix(world, e).inverse(), p.active))),
    );
}

fn cyclic(world: &World, mut entity: Entity, scene: AssetUid) -> bool {
    let files = world.ecs.resource::<MountedFiles>();
    if files.root == scene {
        return true;
    }
    while let Some(id) = world.ecs.get::<CellMembership>(entity)
        && let Some(host) = files.mounted.get(&id.0).and_then(|c| c.placement)
    {
        if world
            .ecs
            .get::<LevelSpec>(host)
            .is_some_and(|l| l.scene == scene)
        {
            return true;
        }
        entity = host;
    }
    false
}

fn layer_gate(world: &World, anchor: Entity, level: &LevelSpec) -> bool {
    let Some(state) = world.streaming_state() else {
        return true;
    };
    let mut current = Some(anchor);
    let mut any = false;
    while let Some(e) = current {
        // A parent placement has its own activation gate. Its active layer
        // must not accidentally turn on a disabled layer in the child file.
        if e != anchor && world.ecs.get::<LevelSpec>(e).is_some() {
            break;
        }
        let layers = world
            .ecs
            .get::<DataLayersSpec>(e)
            .into_iter()
            .flat_map(|d| &d.layers)
            .chain(
                world
                    .ecs
                    .get::<CellBox>(e)
                    .into_iter()
                    .flat_map(|b| &b.data_layers),
            )
            .chain(
                (e == anchor)
                    .then_some(&level.data_layers)
                    .into_iter()
                    .flatten(),
            );
        for name in layers {
            any = true;
            if state.is_data_layer_active(name) {
                return true;
            }
        }
        current = world.ecs.get::<Parent>(e).map(|p| p.parent());
    }
    !any
}

/// Only needed on Level overrides with a non-identity Cell transform. A
/// translation folded into the anchor Pose must still apply to the file sphere.
#[derive(Component)]
pub(crate) struct LevelOffset(pub Affine3);

#[derive(Clone, Copy, PartialEq)]
struct LevelBounds {
    center: Vec3,
    radius: f32,
    activate: f32,
    preload: f32,
    unload: f32,
}

fn level_bounds(world: &World, anchor: Entity) -> Option<LevelBounds> {
    let lod = world.ecs.get::<LodSpec>(anchor)?;
    let sphere = match lod.bounds_override {
        Some((center, radius)) => {
            let placement = world.ecs.get::<CellMembership>(anchor).and_then(|m| {
                world
                    .ecs
                    .resource::<MountedFiles>()
                    .mounted
                    .get(&m.0)
                    .and_then(|file| file.placement)
            });
            let owner = placement
                .and_then(|e| world.ecs.get::<WorldTransform>(e))
                .map_or(Affine3::IDENTITY, |wt| wt.model);
            let transform = world
                .ecs
                .get::<LevelOffset>(anchor)
                .map_or(owner, |offset| owner * offset.0);
            super::WorldBounds::placed(transform, center, radius)
        }
        None => super::WorldBounds {
            center: world_matrix(world, anchor).w_axis.truncate(),
            radius: 0.,
        },
    };

    let preload = lod.effective_range(None) * (1. + lod.preload_margin_ratio);
    Some(LevelBounds {
        center: sphere.center,
        radius: sphere.radius,
        activate: lod.effective_range(None),
        preload,
        unload: preload + lod.effective_range(None) * lod.hysteresis_ratio,
    })
}

struct LevelDecision {
    anchor: Entity,
    scene: AssetUid,
    requested: bool,
    active: bool,
    loads: u32,
    pins: u32,
}

#[derive(Default)]
struct LevelWork {
    query: Option<crate::ecs::query::QueryState<Entity, With<LevelSpec>>>,
    anchors: Vec<Entity>,
    inputs: super::cell_box::SourceList,
    scale: f32,
    bounds: HashMap<Entity, LevelBounds>,
    tree: super::spatial::SpatialIndex<Entity>,
    candidates: Vec<Entity>,
    distances: HashMap<Entity, f32>,
    removed: Vec<Entity>,
    decisions: Vec<LevelDecision>,
}

impl LevelWork {
    fn update_ranges(&mut self, world: &mut World) -> usize {
        let mut changed = false;
        let mut bounded = 0;
        for &e in &self.anchors {
            if let Some(bounds) = level_bounds(world, e) {
                bounded += 1;
                changed |= self.bounds.insert(e, bounds) != Some(bounds);
            } else {
                changed |= self.bounds.remove(&e).is_some();
            }
        }
        if self.bounds.len() != bounded {
            self.bounds
                .retain(|&id, _| world.ecs.get::<LevelSpec>(id).is_some());
            changed = true;
        }
        if changed {
            let mut entries: Vec<_> = self
                .bounds
                .iter()
                .map(|(&id, b)| super::spatial::Bounds {
                    id,
                    min: b.center - Vec3::splat(b.radius),
                    max: b.center + Vec3::splat(b.radius),
                    range: b.unload,
                })
                .collect();
            self.tree.rebuild(&mut entries, SpatialAxes::Xyz);
        }
        let sources = collect_streaming_sources(world);
        let scale = world
            .streaming_state()
            .map_or(1., |s| s.global_radius_scale.max(0.01));
        if !changed && scale == self.scale && self.inputs == sources {
            return 0;
        }
        self.scale = scale;
        self.inputs = sources;
        self.candidates.clear();
        self.distances.clear();
        for &(eye, k) in &self.inputs {
            self.tree.query(
                Vec3::from_array(eye),
                k * scale,
                SpatialAxes::Xyz,
                &mut self.candidates,
            );
        }
        self.candidates.sort_unstable();
        self.candidates.dedup();
        for &e in &self.candidates {
            let b = self.bounds[&e];
            let distance = self
                .inputs
                .iter()
                .map(|&(eye, k)| {
                    ((Vec3::from_array(eye) - b.center).length() - b.radius).max(0.) / (k * scale)
                })
                .fold(f32::INFINITY, f32::min);
            self.distances.insert(e, distance);
        }
        self.candidates.len() * self.inputs.len()
    }
}

fn mount_placement(
    world: &mut World,
    anchor: Entity,
    placement: &mut Placement,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) -> Result<()> {
    let Some(entry) = placement.entry else {
        return Ok(());
    };
    let target = world
        .views
        .first()
        .map_or(TargetId(1), |v| v.viewport.target);
    let (revision, cell, manifest) = if entry.kind == ResourceKind::WorldManifest {
        let Some((rev, manifest)) = world
            .map_directory(placement.scene)
            .map(|(_, v, m)| (v, m.clone()))
            .or_else(|| store.world_manifest_by_uid(entry.uid))
        else {
            return Ok(());
        };
        ensure(
            manifest.world_uid == placement.scene,
            "Level target UID mismatch",
        )?;
        if placement
            .persistent
            .is_some_and(|lease| lease.uid != manifest.persistent_cell)
            && let Some(lease) = placement.persistent.take()
        {
            lifecycle.release_lease(lease);
            placement.waiting_frames = 0;
        }
        let lease = placement.persistent.get_or_insert_with(|| {
            lifecycle.acquire_cpu_lease(
                manifest.persistent_cell,
                ResourceKind::Cell,
                PRIORITY_CRITICAL,
                false,
            )
        });
        let Some(cell) = world.read_cell(&manifest, lease.uid, store) else {
            return Ok(());
        };
        ensure(
            cell.id().is_persistent(),
            "Level entry must reference Cell 0",
        )?;
        (rev, cell, Some(manifest))
    } else {
        let Some((rev, source)) = store.get_scene_by_uid(entry.uid) else {
            return Ok(());
        };
        // The editor can already have an open copy of this source. Play waits
        // for the snapshot partitioner to publish its entry before mounting.
        if world.id == crate::gameplay::WORLD_PLAY
            && !world.ecs.resource::<MountedFiles>().editing
            && source.needs_play_partition()
        {
            return Ok(());
        }
        world.register_source_layers(&source);
        (
            rev,
            CellFile::Source(Arc::new(CellAsset {
                cell_id: CellId::PERSISTENT,
                name: source.name.clone(),
                entities: source.entities.clone(),
                models: source.models.clone(),
                ..Default::default()
            })),
            None,
        )
    };
    // A streamed Level's persistent Cell and its child Cells share the same
    // frame budget. A source file opened for editing has no partition budget.
    let commit = if manifest.is_some() {
        let mut state = world.ecs.resource_mut::<WorldStreamingState>();
        let budget = state.mount_budget;
        if placement.waiting_frames < state.oldest_cell_wait
            || !budget.admits(state.mount_stats, cell.count())
        {
            placement.waiting_frames = placement.waiting_frames.saturating_add(1);
            state.mount_stats.deferred_cells += 1;
            return Ok(());
        }
        placement.waiting_frames = 0;
        Some((budget, Instant::now()))
    } else {
        None
    };
    if let CellFile::Columns(file) = &cell {
        let manifest = manifest.unwrap();
        let install = world.column_directory(manifest.world_uid).is_none();
        world.mount_cached_columns(anchor, placement, file, revision, manifest.clone(), store)?;
        if install {
            let mut dir = super::cell_install::Directory::columns(file.clone(), revision);
            dir.manifest = manifest;
            dir.store_version = Some(revision);
            world.put_directory(dir);
        }
        return Ok(());
    }
    let CellFile::Source(cell) = &cell else {
        unreachable!()
    };
    let root = world.take_cell_id();
    placement.cells.insert(CellId::PERSISTENT, root);
    if let Some(manifest) = manifest {
        world.open_manifest(anchor, placement, &manifest)?;
    } else {
        let groups = super::source::source_groups(world, &cell.entities, &cell.models);
        let active = world
            .ecs
            .resource::<WorldStreamingState>()
            .active_data_layers
            .clone();
        world.add_groups(anchor, placement, &groups, &active, None);
    }
    world.mount_file(
        root,
        Some(anchor),
        placement.active,
        cell,
        placement.groups.as_deref(),
        store,
        target,
    )?;
    placement.root = Some(root);
    placement.revision = revision;
    if let Some((budget, start)) = commit {
        budget.charge(
            &mut world.ecs.resource_mut::<WorldStreamingState>().mount_stats,
            cell.entities.len(),
            start.elapsed().as_micros() as u64,
        );
    }
    Ok(())
}

/// One pass examines only currently present placements. Levels introduced by
/// this pass are eligible on the next pass and never recursively opened here.
pub(crate) fn evaluate_levels(world: &mut World) {
    // Requests owned by unloaded behaviors cannot retain other files.
    let stale: Vec<_> = world
        .ecs
        .resource::<MountedFiles>()
        .holds
        .keys()
        .copied()
        .filter(|(caller, target)| {
            caller.is_some_and(|e| !world.ecs.contains_entity(e))
                || match *target {
                    StreamRequest::LoadLevel(e) | StreamRequest::PinLevel(e) => {
                        world.ecs.get::<LevelSpec>(e).is_none()
                    }
                    StreamRequest::PinEntity(e) => !world.ecs.contains_entity(e),
                    StreamRequest::PinCell(id) => {
                        !id.is_persistent()
                            && world
                                .streaming_state()
                                .is_none_or(|s| !s.cell_index.contains_key(&id))
                            && !world
                                .ecs
                                .resource::<MountedFiles>()
                                .mounted
                                .contains_key(&id)
                    }
                }
        })
        .collect();
    if !stale.is_empty() {
        let mut files = world.ecs.resource_mut::<MountedFiles>();
        for key in stale {
            files.holds.remove(&key);
        }
    }

    let mut work = super::Scratch::<LevelWork>::take(&mut world.ecs).unwrap_or_default();
    work.anchors.clear();
    work.decisions.clear();
    work.removed.clear();
    work.removed
        .extend(world.ecs.removed::<LevelSpec>().filter(|&e| {
            world.ecs.get::<LevelStatus>(e).is_some() && world.ecs.get::<LevelSpec>(e).is_none()
        }));
    let query = work
        .query
        .get_or_insert_with(|| world.ecs.query_filtered::<Entity, With<LevelSpec>>());
    work.anchors.extend(query.iter(&world.ecs));
    let placements = &world.ecs.resource::<MountedFiles>().placements;
    if work.anchors.is_empty() && placements.is_empty() {
        if !work.bounds.is_empty() {
            work.update_ranges(world);
        }
        super::Scratch::put(&mut world.ecs, work);
        return;
    }
    if placements.values().any(|p| p.waiting_frames > 0) {
        work.anchors
            .sort_by_key(|e| std::cmp::Reverse(placements.get(e).map_or(0, |p| p.waiting_frames)));
    }
    work.removed.extend(
        placements
            .keys()
            .copied()
            .filter(|&e| world.ecs.get::<LevelSpec>(e).is_none()),
    );
    work.removed.sort_unstable();
    work.removed.dedup();
    if world.streaming_state().is_none() {
        world.init_source_streaming(&SceneAsset {
            world_partition: Some(Default::default()),
            ..Default::default()
        });
    }
    let tests = work.update_ranges(world);
    let holds = world.holds();
    let placements = &world.ecs.resource::<MountedFiles>().placements;
    for &anchor in &work.anchors {
        let placement = placements.get(&anchor);
        let (loads, pins) = holds.counts.get(&anchor).copied().unwrap_or_default();
        let mode = world
            .ecs
            .get::<AssetLoadMode>(anchor)
            .copied()
            .unwrap_or_default();
        let manual = holds.placements.contains(&anchor);
        let always = mode == AssetLoadMode::AlwaysResident;
        let (near, visible) = if let Some(bounds) = work.bounds.get(&anchor) {
            let d = work
                .distances
                .get(&anchor)
                .copied()
                .unwrap_or(f32::INFINITY);
            (
                d <= if placement.is_some_and(|p| p.entry.is_some()) {
                    bounds.unload
                } else {
                    bounds.preload
                },
                d <= if placement.is_some_and(|p| p.active) {
                    bounds.unload
                } else {
                    bounds.activate
                },
            )
        } else {
            (true, true)
        };
        if !manual
            && !always
            && (!near || mode != AssetLoadMode::Auto)
            && placement.is_none()
            && world
                .ecs
                .get::<LevelStatus>(anchor)
                .is_some_and(|s| !s.requested)
        {
            continue;
        }
        let Some(level) = world.ecs.get::<LevelSpec>(anchor) else {
            continue;
        };
        let host = world.ecs.get::<LevelActivity>(anchor).is_none_or(|v| v.0)
            && layer_gate(world, anchor, level);
        let domain = world
            .ecs
            .get::<super::SourceActivity>(anchor)
            .is_none_or(|s| s.0);
        let requested =
            manual || (host && (always || mode == AssetLoadMode::Auto && domain && near));
        let active = host && (manual || always || domain && visible);
        work.decisions.push(LevelDecision {
            anchor,
            scene: level.scene,
            requested,
            active,
            loads,
            pins,
        });
    }
    if let Some(mut state) = world.streaming_state_mut() {
        state.mount_stats.level_distance_tests = tests;
        state.mount_stats.level_candidates = work.decisions.len();
    }
    super::Scratch::put(&mut world.ecs, work);
}

pub(crate) fn commit_levels(
    world: &mut World,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) {
    let Some(mut work) = super::Scratch::<LevelWork>::take(&mut world.ecs) else {
        return;
    };
    for e in work.removed.drain(..) {
        world.forget_placement(e, Some(lifecycle));
        world.ecs.try_remove_component::<LevelStatus>(e);
    }
    let replacements = world.commit_column_levels(&work.decisions, store, lifecycle);
    let editing = world.ecs.resource::<MountedFiles>().editing;
    for LevelDecision {
        anchor,
        scene,
        requested,
        active,
        loads,
        pins,
    } in work.decisions.drain(..)
    {
        if world
            .ecs
            .get::<LevelSpec>(anchor)
            .is_none_or(|l| l.scene != scene)
        {
            continue;
        }
        let mut status = LevelStatus {
            requested,
            loads,
            pins,
            ..Default::default()
        };
        let (uid, kind, revision) = world
            .map_directory(scene)
            .map(|(uid, v, _)| (uid, ResourceKind::WorldManifest, Some(v)))
            .unwrap_or_else(|| store.level_entry(scene, editing));
        let files = world.ecs.resource::<MountedFiles>();
        let existing = files.placements.get(&anchor);
        if let Some(failure) = replacements.get(&anchor) {
            status.failure.clone_from(failure);
            status.mounted = existing.is_some_and(|p| p.root.is_some());
            status.active = existing.is_some_and(|p| p.root.is_some() && p.active);
            if world.ecs.get::<LevelStatus>(anchor) != Some(&status) {
                world.ecs.entity_mut(anchor).insert(status);
            }
            continue;
        }
        let changed = existing.is_some_and(|p| {
            p.scene != scene
                || p.entry.is_some_and(|e| (e.uid, e.kind) != (uid, kind))
                || (p.root.is_some() && revision.is_some_and(|v| v != p.revision))
        });
        if requested && cyclic(world, anchor, scene) {
            status.failure = Some(format!("cyclic Level placement {scene}"));
        }
        // Stable placements need no structural write. Holds and failed
        // receipts can change independently of the placement's transform.
        if requested
            && !changed
            && status.failure.is_none()
            && let Some(p) = existing
            && let Some(root) = p.root
            && p.active == active
            && files.mounted.get(&root).is_some_and(|c| c.active == active)
            && p.bounds_current(world, anchor)
        {
            status.mounted = true;
            status.active = active;
            status.failure = p.failure(lifecycle);
            if world.ecs.get::<LevelStatus>(anchor) != Some(&status) {
                world.ecs.entity_mut(anchor).insert(status);
            }
            continue;
        }
        let mut placement = world
            .ecs
            .resource_mut::<MountedFiles>()
            .placements
            .remove(&anchor)
            .unwrap_or_default();
        if changed || !requested || status.failure.is_some() {
            world.close_placement(std::mem::take(&mut placement), Some(lifecycle));
        }
        if requested && status.failure.is_none() {
            placement.scene = scene;
            placement.active = active;
            placement.entry.get_or_insert_with(|| {
                lifecycle.acquire_cpu_lease(uid, kind, PRIORITY_CRITICAL, false)
            });
            if let Some(id) = placement.root {
                world.activate_cell(id, active);
                placement.update_group_bounds(world, anchor);
            } else if let Err(error) =
                mount_placement(world, anchor, &mut placement, store, lifecycle)
            {
                status.failure = Some(error.to_string());
                world.close_placement(std::mem::take(&mut placement), Some(lifecycle));
            }
            if let Some(failure) = placement.failure(lifecycle) {
                status.failure = Some(failure);
            }
            status.mounted = placement.root.is_some();
            status.active = status.mounted && active;
            world
                .ecs
                .resource_mut::<MountedFiles>()
                .placements
                .insert(anchor, placement);
        }
        if world.ecs.get::<LevelStatus>(anchor) != Some(&status) {
            world.ecs.entity_mut(anchor).insert(status);
        }
    }

    super::Scratch::put(&mut world.ecs, work);
}
