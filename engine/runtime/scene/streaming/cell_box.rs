//! File residency for Cell control entities in one ECS World.
use super::lod_cut::{GroupResidencyTable, HlodMember};
use super::spatial::{Bounds, SpatialIndex};
use crate::ecs::{Component, Entity, Resource, query::QueryState};
use crate::fileloader::{
    uid::{AssetUid, ResourceKind},
    world_format::{CellAsset, CellDesc, CellId, DataLayerDef, SpatialAxes, WorldManifest},
};
use crate::foundation::TargetId;
use crate::foundation::math::{Mat4, Vec3};
use crate::platform::time::Instant;
use crate::residency::{AssetLease, AssetLifecycleManager};
use crate::scene::{AssetStore, Camera, Pose, World, WorldTransform};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

/// Priority tiers for `AssetLifecycleManager` requests (lower value = higher priority).
pub const PRIORITY_CRITICAL: u8 = 0;
pub const PRIORITY_HIGH: u8 = 1;
pub const PRIORITY_NORMAL: u8 = 2;
pub const PRIORITY_LOW: u8 = 3;

/// Marks which streaming cell owns an entity inside a persistent `World`.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[component(summary_tick)]
pub struct CellMembership(pub CellId);

/// Runtime streaming source component (attached to cameras, player anchors, or editor viewport).
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct StreamingSource {
    pub radius_scale: f32,
    pub priority: u8,
    pub enabled: bool,
}

impl Default for StreamingSource {
    fn default() -> Self {
        Self {
            radius_scale: 1.0,
            priority: 1,
            enabled: true,
        }
    }
}

/// Resolved runtime data layer IDs attached to a mounted entity.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
#[component(summary_tick)]
#[require(super::StreamingActivity)]
pub struct DataLayerMembership {
    pub layer_ids: Vec<u16>,
}

/// Lifecycle state of one streamable `Cell`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellStatus {
    Unloaded,
    #[serde(rename = "loading_cell")]
    Loading,
    #[serde(rename = "mounted", alias = "stage2_loaded")]
    Mounted,
    Active,
    Pinned,
}

/// A placement has its own ID, but all placements of the same file read the
/// one immutable description from the loaded manifest.
#[derive(Clone)]
pub struct CellDescription {
    pub cell_id: CellId,
    manifest: Arc<WorldManifest>,
    row: usize,
}

impl std::ops::Deref for CellDescription {
    type Target = CellDesc;
    fn deref(&self) -> &CellDesc {
        &self.manifest.cells[self.row]
    }
}

impl std::fmt::Debug for CellDescription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CellDescription")
            .field("id", &self.cell_id)
            .field("row", &self.row)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct CellRuntime {
    pub control: Option<Entity>,
    pub placement: Option<Entity>,
    pub local_id: CellId,
    pub axes: SpatialAxes,
    pub active: bool,
    pub desc: CellDescription,
    pub status: CellStatus,
    pub manual_pin_count: u16,
    pub force_unloaded: bool,
    pub last_distance: f32,
    pub cell_lease: Option<AssetLease>,
    pub failure: Option<String>,
    // Column installation derives the activation band from the actual selectors.
    activation_range: Option<f32>,
    pub(super) waiting_frames: u32,
    pub(super) validated: Weak<CellAsset>,
    remapped_layers: Option<Box<[u16]>>,
}

impl CellRuntime {
    pub(super) fn new(
        manifest: &Arc<WorldManifest>,
        row: usize,
        cell_id: CellId,
        placement: Option<Entity>,
        remapped_layers: Option<Box<[u16]>>,
    ) -> Self {
        let desc = CellDescription {
            cell_id,
            row,
            manifest: Arc::clone(manifest),
        };
        Self {
            control: None,
            placement,
            local_id: manifest.cells[row].cell_id,
            axes: manifest.spatial_axes,
            active: true,
            desc,
            status: CellStatus::Unloaded,
            manual_pin_count: 0,
            force_unloaded: false,
            last_distance: f32::INFINITY,
            cell_lease: None,
            failure: None,
            activation_range: None,
            waiting_frames: 0,
            validated: Weak::new(),
            remapped_layers,
        }
    }

    pub(super) fn set_activation_range(&mut self, explicit: f32, bypass: bool) {
        // Never clip an explicit range with the auto bucket's preload band.
        let margin = self
            .desc
            .manifest
            .buckets
            .iter()
            .find(|bucket| bucket.max_range == self.desc.bucket_range)
            .map_or(0., |bucket| bucket.preload_margin);
        let inferred = if self.desc.is_manual {
            0.
        } else {
            self.desc.load_range - margin
        };
        let range = explicit.max(inferred);
        if range > 0. {
            self.activation_range = Some(range);
            self.active &= bypass || self.desc.always_loaded || self.last_distance <= range;
        }
    }

    pub(super) fn manifest(&self) -> &Arc<WorldManifest> {
        &self.desc.manifest
    }

    fn layers(&self) -> &[u16] {
        self.remapped_layers
            .as_deref()
            .unwrap_or(&self.desc.data_layers)
    }
}

/// Soft limits on ready Cell commits. Zero disables the corresponding limit.
/// A single file always commits atomically, even if it alone exceeds both limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellMountBudget {
    pub max_entities_per_frame: usize,
    pub max_mount_us: u64,
}

impl Default for CellMountBudget {
    fn default() -> Self {
        Self {
            max_entities_per_frame: 256,
            max_mount_us: 2_000,
        }
    }
}

/// Last streaming tick. Timings cover the synchronous commits, excluding IO.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellMountStats {
    pub candidate_cells: usize,
    pub distance_tests: usize,
    pub level_candidates: usize,
    pub level_distance_tests: usize,
    pub mounted_cells: usize,
    pub mounted_entities: usize,
    pub deferred_cells: usize,
    pub oversized_cells: usize,
    pub elapsed_us: u64,
    pub slowest_cell_us: u64,
    #[serde(default)]
    pub prepare_us: u64,
    #[serde(default)]
    pub structure_us: u64,
    #[serde(default)]
    pub columns: ColumnMountStats,
}

/// Counts from successful typed reservations in this frame, including the
/// required constructors that the ECS supplied implicitly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnMountStats {
    pub batches: usize,
    pub reserved_rows: usize,
    pub layouts: usize,
    pub table_growth: usize,
    pub bulk_writes: usize,
    pub owned_writes: usize,
    pub required_writes: usize,
    pub sparse_writes: usize,
    pub markers: usize,
    pub references: usize,
    pub models: usize,
    pub overrides: usize,
    pub rules: usize,
    pub rule_users: usize,
    pub groups: usize,
}

impl CellMountBudget {
    /// The queue head always gets a turn in an empty frame. Compare against
    /// decoded records rather than the potentially stale manifest estimate.
    pub(super) fn admits(self, stats: CellMountStats, count: usize) -> bool {
        stats.mounted_cells == 0
            || ((self.max_entities_per_frame == 0
                || stats.mounted_entities.saturating_add(count) <= self.max_entities_per_frame)
                && (self.max_mount_us == 0 || stats.elapsed_us < self.max_mount_us))
    }

    pub(super) fn charge(self, stats: &mut CellMountStats, count: usize, elapsed_us: u64) {
        stats.mounted_cells += 1;
        stats.mounted_entities += count;
        stats.elapsed_us = stats.elapsed_us.saturating_add(elapsed_us);
        stats.slowest_cell_us = stats.slowest_cell_us.max(elapsed_us);
        if (self.max_entities_per_frame > 0 && count > self.max_entities_per_frame)
            || (self.max_mount_us > 0 && elapsed_us > self.max_mount_us)
        {
            stats.oversized_cells += 1;
        }
    }
}

struct ReadyCell {
    index: usize,
    id: CellId,
    cell: super::cell_install::CellFile,
    pinned: bool,
    proxy: bool,
    waiting_frames: u32,
    distance: f32,
}

/// Per-world ECS resource owning Stage 1 manifest state, DataLayer toggles, manual pins,
/// and the residency status of each Cell.
#[derive(Resource, Clone, Debug)]
pub struct WorldStreamingState {
    pub manifest: Arc<WorldManifest>,
    pub(super) extra_layers: Vec<DataLayerDef>,
    pub camera_streaming_enabled: bool,
    pub load_all_override: bool,
    pub global_radius_scale: f32,
    pub active_data_layers: HashSet<u16>,
    pub data_layer_name_to_id: HashMap<String, u16>,
    pub cells: Vec<CellRuntime>,
    pub cell_index: HashMap<CellId, usize>,
    pub mount_budget: CellMountBudget,
    pub mount_stats: CellMountStats,
    pub(super) oldest_cell_wait: u32,
    pub(super) manual_pins: HashSet<CellId>,
    index: CellIndex,
}

impl WorldStreamingState {
    pub fn from_manifest(manifest: impl Into<Arc<WorldManifest>>) -> Self {
        let manifest = manifest.into();
        let mut active_data_layers = HashSet::new();
        let mut data_layer_name_to_id = HashMap::new();
        for dl in &manifest.data_layers {
            data_layer_name_to_id.insert(dl.name.clone(), dl.id);
            if dl.default_active {
                active_data_layers.insert(dl.id);
            }
        }
        let mut cells = Vec::with_capacity(manifest.cells.len());
        let mut cell_index = HashMap::with_capacity(manifest.cells.len());
        for (idx, desc) in manifest.cells.iter().enumerate() {
            cell_index.insert(desc.cell_id, idx);
            cells.push(CellRuntime::new(&manifest, idx, desc.cell_id, None, None));
        }
        let mut state = Self {
            manifest,
            extra_layers: Vec::new(),
            camera_streaming_enabled: true,
            load_all_override: false,
            global_radius_scale: 1.0,
            active_data_layers,
            data_layer_name_to_id,
            cells,
            cell_index,
            mount_budget: CellMountBudget::default(),
            mount_stats: CellMountStats::default(),
            oldest_cell_wait: 0,
            manual_pins: HashSet::new(),
            index: CellIndex::default(),
        };
        state.add_partition(None, 0);
        state
    }

    pub fn data_layers(&self) -> impl Iterator<Item = &DataLayerDef> {
        self.manifest.data_layers.iter().chain(&self.extra_layers)
    }

    pub fn resolve_data_layer_ids(&self, names: &[String]) -> Vec<u16> {
        names
            .iter()
            .filter_map(|name| self.data_layer_name_to_id.get(name).copied())
            .collect()
    }

    pub fn is_data_layer_active(&self, name: &str) -> bool {
        self.data_layer_name_to_id
            .get(name)
            .is_some_and(|id| self.active_data_layers.contains(id))
    }

    pub fn layers_match_active(&self, layer_ids: &[u16]) -> bool {
        layer_ids.is_empty()
            || layer_ids
                .iter()
                .any(|id| self.active_data_layers.contains(id))
    }

    pub fn set_data_layer(&mut self, name: &str, active: bool) -> bool {
        let Some(&id) = self.data_layer_name_to_id.get(name) else {
            return false;
        };
        if active {
            self.active_data_layers.insert(id);
        } else {
            self.active_data_layers.remove(&id);
        }
        true
    }

    pub fn cells(&self) -> &[CellRuntime] {
        &self.cells
    }

    pub fn pin_cell(&mut self, cell_id: CellId) -> bool {
        let Some(&idx) = self.cell_index.get(&cell_id) else {
            return false;
        };
        let b = &mut self.cells[idx];
        b.force_unloaded = false;
        b.manual_pin_count = b.manual_pin_count.saturating_add(1);
        self.manual_pins.insert(cell_id);
        self.index.dirty = true;
        true
    }

    pub fn unpin_cell(&mut self, cell_id: CellId) -> bool {
        let Some(&idx) = self.cell_index.get(&cell_id) else {
            return false;
        };
        let b = &mut self.cells[idx];
        b.manual_pin_count = b.manual_pin_count.saturating_sub(1);
        if b.manual_pin_count == 0 {
            self.manual_pins.remove(&cell_id);
        }
        self.index.dirty = true;
        true
    }

    pub fn force_unload_cell(&mut self, cell_id: CellId) -> bool {
        let Some(&idx) = self.cell_index.get(&cell_id) else {
            return false;
        };
        let b = &mut self.cells[idx];
        if b.manual_pin_count > 0 {
            return false;
        }
        b.force_unloaded = true;
        self.index.dirty = true;
        true
    }

    pub fn clear_force_unload(&mut self, cell_id: CellId) -> bool {
        let Some(&idx) = self.cell_index.get(&cell_id) else {
            return false;
        };
        self.cells[idx].force_unloaded = false;
        self.index.dirty = true;
        true
    }

    pub fn is_cell_pinned(&self, b: &CellRuntime) -> bool {
        b.manual_pin_count > 0
    }

    pub fn cell_status(&self, cell_id: CellId) -> Option<CellStatus> {
        self.cell_index.get(&cell_id).map(|&i| self.cells[i].status)
    }

    pub fn find_cell_by_label(&self, label: &str) -> Option<CellId> {
        self.cells
            .iter()
            .find(|b| b.desc.label == label)
            .map(|b| b.desc.cell_id)
    }
}

/// Per-frame streaming actions returned by `step_cells` / `step_world_streaming`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamingStepOutput {
    pub cells_to_request: Vec<(CellId, AssetUid)>,
    pub cells_to_cancel: Vec<(CellId, AssetUid)>,
    pub cells_mounted: Vec<CellId>,
    pub cells_unmounted: Vec<CellId>,
}

pub(crate) type SourceList = SmallVec<[([f32; 3], f32); 2]>;

#[derive(Resource)]
pub(crate) struct StreamingSources(pub(crate) SourceList);

/// Draw references widen the demand interval for already mounted instances.
/// They never load Levels/Cells or change the existing HLOD source set.
#[derive(Resource)]
pub(crate) struct RenderOrigins(pub(crate) SourceList);

pub(crate) fn camera_distance_scale(world: &World, entity: Entity) -> f32 {
    let streaming = world.streaming_state();
    let global = streaming.map_or(1., |s| s.global_radius_scale.max(0.01));
    let camera = world
        .ecs
        .get::<StreamingSource>(entity)
        .filter(|src| {
            src.enabled
                && streaming.is_none_or(|s| s.camera_streaming_enabled)
                && super::active(&world.ecs, entity)
        })
        .map_or(1., |src| src.radius_scale.max(0.01));
    global * camera
}

type SourceInputs = (
    Entity,
    &'static StreamingSource,
    Option<&'static WorldTransform>,
    Option<&'static Pose>,
    Option<&'static Camera>,
);

struct SourceQuery(QueryState<SourceInputs>);

/// Freeze the streaming inputs before evaluating domains, Levels, Cells and LOD.
/// Sources installed by a mount participate on the next tick.
pub fn begin_streaming_frame(world: &mut World) {
    world.commit_residence();
    if let Some(PendingDirectory(next, files)) = world.ecs.remove_resource::<PendingDirectory>() {
        if let Some(files) = files {
            world.put_directory(files);
        }
        world.commit_edit_directory(next);
    }
    if let Some(mut state) = world.streaming_state_mut() {
        state.mount_stats = CellMountStats::default();
    }
    super::StreamingActivitySystem(&mut world.ecs);
    let sources = query_streaming_sources(world);
    if matches!(
        world
            .ecs
            .get_resource::<crate::render::driven::SubmissionMode>(),
        Some(
            crate::render::driven::SubmissionMode::Cpu | crate::render::driven::SubmissionMode::Gpu
        )
    ) {
        let mut origins = SourceList::new();
        for entity in world.views.iter().flat_map(|v| v.cameras.iter().copied()) {
            if let Some(c) = world.ecs.get::<Camera>(entity) {
                origins.push((c.pose.eye, camera_distance_scale(world, entity)));
            }
        }
        world.ecs.insert_resource(RenderOrigins(origins));
    }
    world.ecs.insert_resource(StreamingSources(sources));
}

/// Standalone system calls outside the scheduled tick read live inputs.
pub fn end_streaming_frame(world: &mut World) {
    world.ecs.remove_resource::<StreamingSources>();
    world.ecs.remove_resource::<RenderOrigins>();
}

pub(super) fn collect_streaming_sources(world: &mut World) -> SourceList {
    if let Some(sources) = world.ecs.get_resource::<StreamingSources>() {
        return sources.0.clone();
    }
    query_streaming_sources(world)
}

fn query_streaming_sources(world: &mut World) -> SourceList {
    let camera = world
        .streaming_state()
        .is_none_or(|s| s.camera_streaming_enabled);
    let mut sources = SourceList::new();
    let mut query = super::Scratch::<SourceQuery>::take(&mut world.ecs)
        .unwrap_or_else(|| Box::new(SourceQuery(world.ecs.query())));
    for (entity, src, wt, lt, cam) in query.0.iter(&world.ecs) {
        if !src.enabled || (!camera && cam.is_some()) || !super::active(&world.ecs, entity) {
            continue;
        }
        let pos = if let Some(c) = cam {
            c.pose.eye
        } else if let Some(w) = wt {
            w.model.translation.to_array()
        } else if let Some(l) = lt {
            l.translation
        } else {
            [0.0; 3]
        };
        sources.push((pos, src.radius_scale.max(0.01)));
    }
    super::Scratch::put(&mut world.ecs, query);
    if camera
        && sources.is_empty()
        && let Some(view) = world.views.first()
        && world
            .ecs
            .get::<StreamingSource>(view.main_camera)
            .is_none_or(|s| s.enabled)
        && super::active(&world.ecs, view.main_camera)
        && let Some(cam) = world.ecs.get::<Camera>(view.main_camera)
    {
        sources.push((cam.pose.eye, 1.0));
    }
    sources
}

#[derive(Clone, Debug)]
struct Partition {
    tree: SpatialIndex<CellId>,
    axes: SpatialAxes,
    always: Vec<CellId>,
    inverse: Mat4,
    active: bool,
    local_sources: SourceList,
}

#[derive(Clone, Debug, Default)]
struct CellIndex {
    partitions: HashMap<Option<Entity>, Partition>,
    resident: HashSet<CellId>,
    waiting: HashSet<CellId>,
    dirty: bool,
}

impl WorldStreamingState {
    pub(super) fn add_partition(&mut self, owner: Option<Entity>, start: usize) {
        let cells = &self.cells[start..];
        let Some(first) = cells.first() else { return };
        let mut entries = Vec::with_capacity(cells.len());
        let mut always = Vec::new();
        for cell in cells {
            let d = &cell.desc;
            if d.always_loaded {
                always.push(d.cell_id);
            }
            entries.push(Bounds {
                id: d.cell_id,
                min: Vec3::from_array(d.aabb_min),
                max: Vec3::from_array(d.aabb_max),
                range: d.load_range,
            });
        }
        let mut tree = SpatialIndex::default();
        tree.rebuild(&mut entries, first.axes);
        self.index.partitions.insert(
            owner,
            Partition {
                tree,
                axes: first.axes,
                always,
                inverse: Mat4::IDENTITY,
                active: true,
                local_sources: SourceList::new(),
            },
        );
        self.index.dirty = true;
    }

    pub(super) fn adopt_resident(
        &mut self,
        id: CellId,
        active: bool,
        pins: u16,
        lease: AssetLease,
    ) {
        let b = &mut self.cells[self.cell_index[&id]];
        b.cell_lease = Some(lease);
        b.active = active;
        b.manual_pin_count = pins;
        if pins != 0 {
            self.manual_pins.insert(id);
        }
        b.status = CellStatus::Mounted;
        self.index.resident.insert(id);
    }

    pub(super) fn remove_control(&mut self, id: CellId) -> Option<CellRuntime> {
        let index = self.cell_index.remove(&id)?;
        let cell = self.cells.swap_remove(index);
        if let Some(moved) = self.cells.get(index) {
            self.cell_index.insert(moved.desc.cell_id, index);
        }
        self.index.partitions.remove(&cell.placement);
        self.index.resident.remove(&id);
        self.index.waiting.remove(&id);
        self.manual_pins.remove(&id);
        self.index.dirty = true;
        Some(cell)
    }
}

/// The editor delivers a complete, verified revision. Apply its directory
/// after the detached rows have returned, before any new range decisions.
#[derive(Resource)]
struct PendingDirectory(Arc<WorldManifest>, Option<super::cell_install::Directory>);

impl World {
    /// The edit has already been applied to live entities. Publish the
    /// verified backing files and their controls together after residence
    /// returns, including saves which changed no spatial descriptor.
    pub fn publish_edit_map(
        &mut self,
        previous: &crate::fileloader::mount::ColumnMap,
        next: &crate::fileloader::mount::ColumnMap,
        root: Option<crate::fileloader::mount::ColumnCell>,
    ) -> crate::foundation::Result<()> {
        use crate::{
            fileloader::world_format::cell_codec::Purpose,
            foundation::{Error, ensure},
        };
        let old = self
            .column_directory(previous.manifest.world_uid)
            .ok_or_else(|| Error("missing edit directory".into()))?;
        ensure(
            Arc::ptr_eq(&old.file.entry, &previous.entry)
                && old.file.uid == next.uid
                && previous.purpose == Purpose::Edit
                && next.purpose == Purpose::Edit
                && previous.platform == next.platform,
            "stale edit directory",
        )?;
        let root = match root {
            Some(cell) => cell,
            None => old.cells[&old.manifest.persistent_cell].rebind(next)?,
        };
        ensure(
            root.id.is_persistent() && Arc::ptr_eq(&root.map.entry, &next.entry),
            "wrong edit root",
        )?;
        let directory = super::cell_install::Directory::columns(root, old.revision + 1);
        self.queue_edit_directory(directory.manifest.clone(), Some(directory))
    }

    #[cfg(test)]
    pub fn publish_edit_directory(
        &mut self,
        next: Arc<WorldManifest>,
    ) -> crate::foundation::Result<()> {
        self.queue_edit_directory(next, None)
    }

    fn queue_edit_directory(
        &mut self,
        next: Arc<WorldManifest>,
        files: Option<super::cell_install::Directory>,
    ) -> crate::foundation::Result<()> {
        use crate::foundation::{Error, ensure};
        let state = self
            .streaming_state()
            .ok_or_else(|| Error("not a partitioned World".into()))?;
        let old = &state.manifest;
        ensure(
            old.world_uid == next.world_uid
                && old.persistent_cell == next.persistent_cell
                && !self.ecs.contains_resource::<PendingDirectory>(),
            "wrong or pending edit directory",
        )?;
        next.validate()?;
        if old.groups != next.groups
            && let Some(table) = self.ecs.get_resource::<GroupResidencyTable>()
        {
            let root: HashSet<_> = old.groups.iter().map(|g| g.group_id).collect();
            ensure(
                next.groups
                    .iter()
                    .all(|g| root.contains(&g.group_id) || table.get(g.group_id).is_none()),
                "group ID collides with a placed Level",
            )?;
        }
        let mut names: HashSet<_> = next.data_layers.iter().map(|d| &d.name).collect();
        names.extend(state.extra_layers.iter().map(|d| &d.name));
        ensure(
            names.len() <= usize::from(u16::MAX) + 1,
            "too many data layers",
        )?;
        for row in &next.cells {
            if let Some(&i) = state.cell_index.get(&row.cell_id) {
                let b = &state.cells[i];
                ensure(
                    b.placement.is_none() && b.desc.cell_uid == row.cell_uid,
                    "conflicting Cell identity",
                )?;
            }
        }
        if files.is_some() || **old != *next {
            self.ecs.insert_resource(PendingDirectory(next, files));
        }
        Ok(())
    }

    // Called once at the structural boundary. Layer IDs are file-local; preserve
    // the user's switches by name, even when the new root reuses a nested ID.
    fn replace_directory_topology(
        &mut self,
        state: &mut WorldStreamingState,
        next: &WorldManifest,
    ) {
        let mut remap = HashMap::new();
        if state.manifest.data_layers != next.data_layers {
            let previous = std::mem::take(&mut state.data_layer_name_to_id);
            let active = std::mem::take(&mut state.active_data_layers);
            let mut occupied: HashSet<_> = next.data_layers.iter().map(|l| l.id).collect();
            let root_names: HashSet<_> = next.data_layers.iter().map(|l| &l.name).collect();
            state.extra_layers.retain(|l| !root_names.contains(&l.name));
            let mut free = 0..=u16::MAX;
            for layer in &mut state.extra_layers {
                if !occupied.insert(layer.id) {
                    layer.id = free
                        .find(|id| occupied.insert(*id))
                        .expect("validated layer count");
                }
            }
            for layer in next.data_layers.iter().chain(&state.extra_layers) {
                state
                    .data_layer_name_to_id
                    .insert(layer.name.clone(), layer.id);
                let enabled = if let Some(id) = previous.get(&layer.name) {
                    remap.insert(*id, layer.id);
                    active.contains(id)
                } else {
                    layer.default_active
                };
                if enabled {
                    state.active_data_layers.insert(layer.id);
                }
            }
            for cell in &mut state.cells {
                if let Some(ids) = &mut cell.remapped_layers {
                    *ids = ids.iter().filter_map(|id| remap.get(id).copied()).collect();
                }
            }
            let mut query = self.ecs.query::<&mut DataLayerMembership>();
            for mut item in query.iter_mut(&mut self.ecs) {
                item.layer_ids.retain_mut(|id| {
                    if let Some(next) = remap.get(id) {
                        *id = *next;
                        true
                    } else {
                        false
                    }
                });
            }
        }
        let mut groups = GroupResidencyTable::from_manifest(next, &state.active_data_layers);
        if let Some(previous) = self.ecs.remove_resource::<GroupResidencyTable>() {
            let root: HashSet<_> = state.manifest.groups.iter().map(|g| g.group_id).collect();
            for mut old in previous.states {
                if !root.contains(&old.group_id) {
                    if state.manifest.data_layers != next.data_layers {
                        old.data_layer_ids = old
                            .data_layer_ids
                            .iter()
                            .filter_map(|id| remap.get(id).copied())
                            .collect();
                    }
                    groups.states.push(old);
                } else if let Some(current) = groups.get_mut(old.group_id) {
                    // Preserve the latch until the replacement is actually ready.
                    current.is_split = old.is_split;
                    current.wants_proxy_reload = old.wants_proxy_reload;
                }
            }
            groups.reindex();
            groups.sync_data_layers(&state.active_data_layers);
        }
        self.ecs.insert_resource(groups);
    }

    fn commit_edit_directory(&mut self, next: Arc<WorldManifest>) {
        let Some(mut state) = self.ecs.remove_resource::<WorldStreamingState>() else {
            return;
        };
        if state.manifest.data_layers != next.data_layers || state.manifest.groups != next.groups {
            self.replace_directory_topology(&mut state, &next);
        }
        let mut old = HashMap::new();
        let mut controls = Vec::new();
        let mut retained = Vec::new();
        for b in state.cells.drain(..) {
            if b.placement.is_some() {
                retained.push(b);
            } else {
                old.insert(b.local_id, b);
            }
        }
        let start = retained.len();
        for (row, d) in next.cells.iter().enumerate() {
            let mut cell = CellRuntime::new(&next, row, d.cell_id, None, None);
            if let Some(mut prev) = old.remove(&d.cell_id) {
                if *prev.desc != *d {
                    controls.extend(prev.control.take());
                    prev.activation_range = None;
                }
                prev.desc = cell.desc;
                prev.axes = cell.axes;
                prev.validated = Weak::new();
                cell = prev;
            }
            retained.push(cell);
        }
        state.cells = retained;
        state.cell_index = state
            .cells
            .iter()
            .enumerate()
            .map(|(i, b)| (b.desc.cell_id, i))
            .collect();
        state.index.partitions.remove(&None);
        state.index.dirty = true;
        state.manifest = next;
        state.add_partition(None, start);
        self.ecs.insert_resource(state);
        let mut life = self.ecs.remove_resource::<AssetLifecycleManager>();
        for (id, b) in old {
            if let Some(lease) = b.cell_lease
                && let Some(mgr) = life.as_mut()
            {
                mgr.release_lease(lease);
            }
            self.unmount_cell(id, life.as_mut());
            controls.extend(b.control);
            let mut state = self.ecs.resource_mut::<WorldStreamingState>();
            state.manual_pins.remove(&id);
            state.index.resident.remove(&id);
            state.index.waiting.remove(&id);
        }
        if let Some(life) = life {
            self.ecs.insert_resource(life);
        }
        for e in controls {
            let _ = self.ecs.despawn(e);
        }
        self.create_cell_controls();
    }
}

struct CellDecision {
    id: CellId,
    active: bool,
    load: bool,
    unload: bool,
    pinned: bool,
    proxy: bool,
    queue_distance: f32,
}

#[derive(Default)]
struct CellWork {
    sources: SourceList,
    scale: f32,
    load_all: bool,
    layers: HashSet<u16>,
    pinned_levels: HashSet<Entity>,
    pinned_cells: HashSet<CellId>,
    transforms: HashMap<Entity, (Mat4, bool)>,
    proxies: HashSet<CellId>,
    previous_proxies: HashSet<CellId>,
    split_groups: crate::foundation::collections::HashSet<u32>,
    held_by_split: crate::foundation::collections::HashSet<CellId>,
    previous_held: crate::foundation::collections::HashSet<CellId>,
    members: Option<QueryState<(&'static CellMembership, &'static HlodMember)>>,
    candidates: Vec<CellId>,
    decisions: Vec<CellDecision>,
    effective_pins: HashSet<CellId>,
    direct_groups: HashMap<u32, u16>,
    group_pins: HashMap<u32, u16>,
    guarded: HashSet<u32>,
    activate: Vec<(CellId, bool)>,
    ready: Vec<ReadyCell>,
    loading: Vec<(usize, CellDecision, bool)>,
    unload: Vec<CellId>,
    unmount: crate::scene::UnmountWork,
}

/// Compute file intent only. The commit system owns leases, activation, mounts
/// and despawns. An IO completion can advance a waiter without a camera change.
pub(crate) fn evaluate_cells(world: &mut World) {
    if !world.ecs.contains_resource::<WorldStreamingState>() {
        return;
    }
    let mut work = super::Scratch::<CellWork>::take(&mut world.ecs).unwrap_or_default();
    let sources = collect_streaming_sources(world);
    let holds = world.holds();
    super::level::level_transforms(world, &mut work.transforms);
    std::mem::swap(&mut work.proxies, &mut work.previous_proxies);
    std::mem::swap(&mut work.held_by_split, &mut work.previous_held);
    work.proxies.clear();
    work.split_groups.clear();
    work.held_by_split.clear();
    if let Some(table) = world.ecs.get_resource::<GroupResidencyTable>() {
        for g in &table.states {
            if g.is_split {
                work.split_groups.insert(g.group_id);
            }
            if g.wants_proxy_reload
                && let Some(id) = g.proxy_cell
            {
                work.proxies.insert(id);
            }
        }
    }
    if !work.split_groups.is_empty() {
        let members = work.members.get_or_insert_with(|| world.ecs.query());
        // Rows of the same Cell usually refer to the same parent. A repeated
        // pair cannot add a new hold, even when groups span multiple Cells.
        let mut previous = None;
        for (cell, node) in members.iter(&world.ecs) {
            let parent = node.0;
            if previous == Some((cell.0, parent)) {
                continue;
            }
            previous = Some((cell.0, parent));
            if work.split_groups.contains(&parent) {
                work.held_by_split.insert(cell.0);
            }
        }
    }

    let standalone = !world.ecs.contains_resource::<StreamingSources>();
    let mut state = world.ecs.resource_mut::<WorldStreamingState>();
    if standalone {
        state.mount_stats = CellMountStats::default();
    }
    let state = &mut *state;
    let scale = state.global_radius_scale.max(0.01);
    let mut dirty = std::mem::take(&mut state.index.dirty)
        || work.sources != sources
        || work.scale != scale
        || work.load_all != state.load_all_override
        || work.layers != state.active_data_layers
        || work.pinned_cells != holds.cells
        || work.pinned_levels != holds.pinned_levels
        || work.proxies != work.previous_proxies
        || work.held_by_split != work.previous_held;
    for (owner, part) in &mut state.index.partitions {
        let (inverse, active) = owner
            .and_then(|e| work.transforms.get(&e).copied())
            .unwrap_or((Mat4::IDENTITY, true));
        dirty |= inverse != part.inverse || active != part.active;
        part.inverse = inverse;
        part.active = active;
    }
    work.candidates.clear();
    // A delayed file will need time for geometry and GPU residency after
    // commit. Break equal-age ties two ticks ahead for a single moving source.
    // Never use this prediction to request, cancel or evict a file.
    let prediction = match (work.sources.as_slice(), sources.as_slice()) {
        ([(old, a)], [(new, b)]) if old != new && a == b && work.scale == scale => {
            let now = Vec3::from_array(*new);
            let ahead = (now - Vec3::from_array(*old)) * 2.;
            Some((now + ahead, ahead.length(), (b * scale).max(0.01)))
        }
        _ => None,
    };
    if dirty {
        work.scale = scale;
        work.load_all = state.load_all_override;
        work.sources = sources;
        work.layers.clone_from(&state.active_data_layers);
        work.pinned_cells = holds.cells;
        work.pinned_levels = holds.pinned_levels;
        work.effective_pins.clear();
        for (&owner, part) in &mut state.index.partitions {
            let pinned = owner.is_some_and(|e| work.pinned_levels.contains(&e));
            part.local_sources.clear();
            for &(eye, factor) in &work.sources {
                let point = part.inverse.transform_point3(Vec3::from_array(eye));
                let radius = (factor * scale).max(0.01);
                part.local_sources.push((point.to_array(), radius));
                if !work.load_all && !pinned {
                    part.tree
                        .query(point, radius, part.axes, &mut work.candidates);
                }
            }
            if work.load_all || pinned {
                work.candidates.extend_from_slice(part.tree.all());
            } else {
                work.candidates.extend_from_slice(&part.always);
            }
        }
        work.candidates.extend(state.index.resident.iter().copied());
        work.candidates.extend(work.pinned_cells.iter().copied());
        work.candidates.extend(work.proxies.iter().copied());
    }
    work.candidates.extend(state.index.waiting.iter().copied());
    work.candidates.sort_unstable();
    work.candidates.dedup();
    work.decisions.clear();
    for &id in &work.candidates {
        let Some(&idx) = state.cell_index.get(&id) else {
            continue;
        };
        let cell = &mut state.cells[idx];
        let Some(part) = state.index.partitions.get(&cell.placement) else {
            continue;
        };
        state.mount_stats.candidate_cells += 1;
        if dirty {
            state.mount_stats.distance_tests += part.local_sources.len();
            cell.last_distance = part
                .local_sources
                .iter()
                .map(|&(pos, k)| cell.desc.distance_to_point(pos, cell.axes) / k)
                .fold(f32::INFINITY, f32::min);
        }
        let dist = cell.last_distance;
        let pinned = work.pinned_cells.contains(&id)
            || cell
                .placement
                .is_some_and(|e| work.pinned_levels.contains(&e));
        if pinned {
            work.effective_pins.insert(id);
        }
        let layer =
            cell.layers().is_empty() || cell.layers().iter().any(|i| work.layers.contains(i));
        let active = layer
            && part.active
            && (pinned
                || work.load_all
                || cell.desc.always_loaded
                || cell.active
                || cell.activation_range.is_none_or(|range| dist <= range));
        let proxy = work.proxies.contains(&id);
        let load = pinned
            || proxy
            || (!cell.force_unloaded
                && (work.load_all
                    || (layer && (cell.desc.always_loaded || dist <= cell.desc.load_range))));
        let unload = !proxy
            && !pinned
            && (cell.force_unloaded
                || (!work.load_all
                    && (!layer || (!cell.desc.always_loaded && dist > cell.desc.unload_range))));
        if cell.status != CellStatus::Unloaded || load {
            let mut queue_distance = dist;
            if !pinned
                && !proxy
                && !unload
                && cell.waiting_frames > 0
                && let Some((point, lead, radius)) = prediction
                && lead < cell.desc.load_range * radius
            {
                let projected = part.inverse.transform_point3(point);
                queue_distance =
                    cell.desc.distance_to_point(projected.to_array(), cell.axes) / radius;
                state.mount_stats.distance_tests += 1;
            }
            work.decisions.push(CellDecision {
                id,
                active,
                load,
                unload,
                pinned,
                proxy,
                queue_distance,
            });
        }
    }
    super::Scratch::put(&mut world.ecs, work);
}

/// Standalone entry for callers that need to run both phases synchronously.
pub fn step_cells(
    world: &mut World,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) -> StreamingStepOutput {
    super::StreamingActivitySystem(&mut world.ecs);
    evaluate_cells(world);
    let result = commit_cells(world, store, lifecycle);
    super::StreamingActivitySystem(&mut world.ecs);
    result
}

pub(crate) fn commit_cells(
    world: &mut World,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) -> StreamingStepOutput {
    let mut output = StreamingStepOutput::default();
    let Some(mut work) = super::Scratch::<CellWork>::take(&mut world.ecs) else {
        return output;
    };
    let Some(mut state) = world.streaming_state_mut() else {
        return output;
    };
    let budget = state.mount_budget;
    let mut stats = state.mount_stats;
    let state = &mut *state;
    for intent in work.decisions.drain(..) {
        let id = intent.id;
        let Some(&index) = state.cell_index.get(&id) else {
            continue;
        };
        let cell = &mut state.cells[index];
        if cell.active != intent.active {
            cell.active = intent.active;
            work.activate.push((id, intent.active));
        }
        let uid = cell.desc.cell_uid;
        if intent.unload {
            if cell.status != CellStatus::Loading
                && !cell.force_unloaded
                && work.held_by_split.contains(&id)
            {
                continue;
            }
            if let Some(lease) = cell.cell_lease.take() {
                lifecycle.release_lease(lease);
            }
            state.index.waiting.remove(&id);
            state.index.resident.remove(&id);
            if cell.status == CellStatus::Loading {
                output.cells_to_cancel.push((id, uid));
            } else {
                work.unload.push(id);
            }
            cell.activation_range = None;
            cell.status = CellStatus::Unloaded;
            cell.waiting_frames = 0;
            cell.failure = None;
            continue;
        }
        let first = cell.status == CellStatus::Unloaded;
        if first && intent.load {
            cell.status = CellStatus::Loading;
            state.index.waiting.insert(id);
            cell.cell_lease = Some(lifecycle.acquire_cpu_lease(
                uid,
                ResourceKind::Cell,
                PRIORITY_CRITICAL,
                false,
            ));
        }
        match cell.status {
            CellStatus::Loading => {
                cell.failure = cell
                    .cell_lease
                    .and_then(|lease| lifecycle.entry(lease.uid, lease.kind))
                    .and_then(|entry| match &entry.state {
                        crate::residency::AssetResidencyState::Failed { message, .. } => {
                            Some(message.clone())
                        }
                        _ => None,
                    });
                work.loading.push((index, intent, first));
            }
            CellStatus::Unloaded => {}
            _ if intent.pinned => cell.status = CellStatus::Pinned,
            CellStatus::Pinned => cell.status = CellStatus::Active,
            _ => {}
        }
    }

    world.discard_stale_columns();
    for (index, intent, first) in work.loading.drain(..) {
        let cell = &world.streaming_state().unwrap().cells[index];
        let uid = cell.desc.cell_uid;
        let id = intent.id;
        if let Some(asset) = world
            .read_cell(&cell.desc.manifest, uid, store)
            .or_else(|| world.pending_column_cell(id))
        {
            work.ready.push(ReadyCell {
                index,
                id,
                cell: asset,
                pinned: intent.pinned,
                proxy: intent.proxy,
                waiting_frames: cell.waiting_frames,
                distance: intent.queue_distance,
            });
        } else if first {
            output.cells_to_request.push((id, uid));
        }
    }
    for (id, active) in work.activate.drain(..) {
        world.activate_cell(id, active);
    }
    let target = world
        .views
        .first()
        .map_or(TargetId(1), |v| v.viewport.target);
    // An old waiter outranks even newly arrived nearby files. Stop at the first
    // file that does not fit, so it can take the next frame by itself.
    work.ready.sort_unstable_by(|a, b| {
        b.waiting_frames
            .cmp(&a.waiting_frames)
            .then_with(|| b.proxy.cmp(&a.proxy))
            .then_with(|| b.pinned.cmp(&a.pinned))
            .then_with(|| a.distance.total_cmp(&b.distance))
            .then_with(|| a.index.cmp(&b.index))
    });
    let mut full = false;
    let mut oldest_wait = 0;
    for ready in work.ready.drain(..) {
        let count = ready.cell.count();
        let mut state = world.ecs.resource_mut::<WorldStreamingState>();
        let b = &mut state.cells[ready.index];
        if full || !budget.admits(stats, count) {
            full = true;
            b.waiting_frames = b.waiting_frames.saturating_add(1);
            oldest_wait = oldest_wait.max(b.waiting_frames);
            stats.deferred_cells += 1;
            continue;
        }
        b.waiting_frames = 0;
        let start = Instant::now();
        let bypass_range = ready.pinned || work.load_all;
        let result = world.mount_ready_cell(ready.id, &ready.cell, store, target, bypass_range);
        if result.is_ok()
            && let super::cell_install::CellFile::Columns(file) = &ready.cell
        {
            world.accept_column_cell(ready.id, file, lifecycle);
        }
        let elapsed_us = start.elapsed().as_micros() as u64;
        let mut state = world.ecs.resource_mut::<WorldStreamingState>();
        let b = &mut state.cells[ready.index];
        if let Err(error) = result {
            b.failure = Some(error.to_string());
            continue;
        }
        budget.charge(&mut stats, count, elapsed_us);
        b.status = if ready.pinned {
            CellStatus::Pinned
        } else {
            CellStatus::Mounted
        };
        state.index.waiting.remove(&ready.id);
        state.index.resident.insert(ready.id);
        output.cells_mounted.push(ready.id);
    }
    {
        let mut state = world.ecs.resource_mut::<WorldStreamingState>();
        stats.prepare_us = state.mount_stats.prepare_us;
        stats.structure_us = state.mount_stats.structure_us;
        stats.columns = state.mount_stats.columns;
        state.mount_stats = stats;
        state.oldest_cell_wait = oldest_wait;
    }

    let mut pending = work.unload.as_slice();
    while let Some(&first) = pending.first() {
        // Consecutive IDs come from the sorted candidate set. Recheck the
        // placement at every run because an earlier Level may have closed it.
        let state = world.ecs.resource::<WorldStreamingState>();
        let owner = |id: &CellId| state.cell_index.get(id).map(|&i| state.cells[i].placement);
        let Some(placement) = owner(&first) else {
            pending = &pending[1..];
            continue;
        };
        let count = pending
            .iter()
            .take_while(|id| owner(id) == Some(placement))
            .count();
        let (batch, rest) = pending.split_at(count);
        world.unmount_siblings(batch, Some(lifecycle), &mut work.unmount);
        output.cells_unmounted.extend_from_slice(batch);
        pending = rest;
    }
    work.unload.clear();
    work.unmount.entities.clear();
    if world
        .group_residency()
        .is_some_and(|g| !g.states.is_empty())
    {
        sync_groups(world, &mut work);
    }
    super::Scratch::put(&mut world.ecs, work);
    output
}

fn sync_groups(world: &mut World, work: &mut CellWork) {
    // Sync DataLayer activation & manual pin counts into GroupResidencyTable.
    // Propagate pin counts up ancestor HLOD groups so pinning a fine Cell causes
    // all covering HLOD levels (HLOD1 -> HLOD0) to yield atomically once children are ready.
    work.guarded.clear();
    world.protect_groups(&mut work.guarded);
    work.direct_groups.clear();
    work.group_pins.clear();
    if !work.effective_pins.is_empty() {
        let members = work.members.get_or_insert_with(|| world.ecs.query());
        for (cell, node) in members.iter(&world.ecs) {
            if work.effective_pins.contains(&cell.0) {
                let entry = work.direct_groups.entry(node.0).or_insert(0);
                *entry = entry.saturating_add(1);
            }
        }
    }
    if let Some(mut table) = world.ecs.get_resource_mut::<GroupResidencyTable>() {
        for (&gid, &count) in &work.direct_groups {
            let mut cursor = Some(gid);
            // Group trees are validated on import. Keep the traversal bounded
            // for an in-progress editor graph.
            for _ in 0..table.states.len() {
                let Some(cur) = cursor else { break };
                let entry = work.group_pins.entry(cur).or_insert(0);
                *entry = entry.saturating_add(count);
                cursor = table.get(cur).and_then(|g| g.parent_group_id);
            }
        }
        for i in 0..table.states.len() {
            let g = &table.states[i];
            let guarded = work.guarded.contains(&g.group_id);
            let pins = work
                .group_pins
                .get(&g.group_id)
                .copied()
                .unwrap_or(0)
                .saturating_add(u16::from(guarded));
            let active = g.data_layer_ids.is_empty()
                || g.data_layer_ids.iter().any(|id| work.layers.contains(id));
            if g.manual_pin_count != pins
                || g.data_layer_active != active
                || (guarded && !g.is_split)
            {
                let g = &mut table.states[i];
                // An old proxy contains the edited geometry, so it can never be
                // used as fallback for this placement while the guard is held.
                if guarded {
                    g.is_split = true;
                    g.wants_proxy_reload = false;
                }
                g.manual_pin_count = pins;
                g.data_layer_active = active;
            }
        }
    }
}
