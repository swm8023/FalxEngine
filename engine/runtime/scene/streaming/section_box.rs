//! File residency for Cell control entities in one ECS World.
use super::lod_cut::{GroupResidencyTable, LodCutNode};
use super::spatial::{Bounds, SpatialIndex};
use crate::ecs::{Component, Entity, Resource, query::QueryState};
use crate::fileloader::{
    uid::{AssetUid, ResourceKind},
    world_format::{
        CellAsset, DataLayerDef, SectionBoxDesc, SectionId, SpatialAxes, WorldManifest,
    },
};
use crate::foundation::TargetId;
use crate::foundation::math::{Mat4, Vec3};
use crate::platform::time::Instant;
use crate::residency::{AssetLease, AssetLifecycleManager};
use crate::scene::{AssetStore, Camera, LocalTransform, World, WorldTransform};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

/// Priority tiers for `AssetLifecycleManager` requests (lower value = higher priority).
pub const PRIORITY_CRITICAL: u8 = 0;
pub const PRIORITY_HIGH: u8 = 1;
pub const PRIORITY_NORMAL: u8 = 2;
pub const PRIORITY_LOW: u8 = 3;

/// Marks which streaming section owns an entity inside a persistent `World`.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CellMembership(pub SectionId);
pub use CellMembership as SectionMembership;
pub use CellRuntime as SectionBoxRuntime;
pub use CellStatus as SectionBoxStatus;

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
pub struct DataLayerMembership {
    pub layer_ids: Vec<u16>,
}

/// Lifecycle state of one streamable `Cell`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellStatus {
    Unloaded,
    #[serde(rename = "loading_cell", alias = "loading_section")]
    Loading,
    #[serde(rename = "mounted", alias = "stage2_loaded")]
    Mounted,
    Active,
    Pinned,
}

#[allow(non_upper_case_globals)]
impl CellStatus {
    pub const LoadingSection: Self = Self::Loading;
    pub const Stage2Loaded: Self = Self::Mounted;
}

/// A placement has its own ID, but all placements of the same file read the
/// one immutable description from the loaded manifest.
#[derive(Clone)]
pub struct CellDescription {
    pub section_id: SectionId,
    manifest: Arc<WorldManifest>,
    row: usize,
}

impl std::ops::Deref for CellDescription {
    type Target = SectionBoxDesc;
    fn deref(&self) -> &SectionBoxDesc {
        &self.manifest.sections[self.row]
    }
}

impl std::fmt::Debug for CellDescription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CellDescription")
            .field("id", &self.section_id)
            .field("row", &self.row)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct CellRuntime {
    pub control: Option<Entity>,
    pub placement: Option<Entity>,
    pub local_id: SectionId,
    pub axes: SpatialAxes,
    pub active: bool,
    pub desc: CellDescription,
    pub status: SectionBoxStatus,
    pub manual_pin_count: u16,
    pub force_unloaded: bool,
    pub last_distance: f32,
    pub section_lease: Option<AssetLease>,
    pub failure: Option<String>,
    // Legacy fixtures have no explicit activation band. v6 derives it once on arrival.
    activation_range: Option<f32>,
    pub(super) waiting_frames: u32,
    pub(super) validated: Weak<CellAsset>,
    remapped_layers: Option<Box<[u16]>>,
}

impl CellRuntime {
    pub(super) fn new(
        manifest: &Arc<WorldManifest>,
        row: usize,
        section_id: SectionId,
        placement: Option<Entity>,
        remapped_layers: Option<Box<[u16]>>,
    ) -> Self {
        let desc = CellDescription {
            section_id,
            row,
            manifest: Arc::clone(manifest),
        };
        Self {
            control: None,
            placement,
            local_id: manifest.sections[row].section_id,
            axes: manifest.spatial_axes,
            active: true,
            desc,
            status: CellStatus::Unloaded,
            manual_pin_count: 0,
            force_unloaded: false,
            last_distance: f32::INFINITY,
            section_lease: None,
            failure: None,
            activation_range: None,
            waiting_frames: 0,
            validated: Weak::new(),
            remapped_layers,
        }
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
    id: SectionId,
    cell: super::cell_install::CellFile,
    pinned: bool,
    proxy: bool,
    waiting_frames: u32,
    distance: f32,
}

/// Per-world ECS resource owning Stage 1 manifest state, DataLayer toggles, manual pins,
/// and per-`SectionBox` Stage 2 residency status.
#[derive(Resource, Clone, Debug)]
pub struct WorldStreamingState {
    pub manifest: Arc<WorldManifest>,
    pub(super) extra_layers: Vec<DataLayerDef>,
    pub camera_streaming_enabled: bool,
    pub load_all_override: bool,
    pub global_radius_scale: f32,
    pub active_data_layers: HashSet<u16>,
    pub data_layer_name_to_id: HashMap<String, u16>,
    pub boxes: Vec<SectionBoxRuntime>,
    pub section_to_box_index: HashMap<SectionId, usize>,
    pub mount_budget: CellMountBudget,
    pub mount_stats: CellMountStats,
    pub(super) oldest_cell_wait: u32,
    pub(super) manual_pins: HashSet<SectionId>,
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
        let mut boxes = Vec::with_capacity(manifest.sections.len());
        let mut section_to_box_index = HashMap::with_capacity(manifest.sections.len());
        for (idx, desc) in manifest.sections.iter().enumerate() {
            section_to_box_index.insert(desc.section_id, idx);
            boxes.push(CellRuntime::new(
                &manifest,
                idx,
                desc.section_id,
                None,
                None,
            ));
        }
        let mut state = Self {
            manifest,
            extra_layers: Vec::new(),
            camera_streaming_enabled: true,
            load_all_override: false,
            global_radius_scale: 1.0,
            active_data_layers,
            data_layer_name_to_id,
            boxes,
            section_to_box_index,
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
        &self.boxes
    }

    pub fn pin_cell(&mut self, id: SectionId) -> bool {
        self.pin_section(id)
    }
    pub fn unpin_cell(&mut self, id: SectionId) -> bool {
        self.unpin_section(id)
    }
    pub fn cell_status(&self, id: SectionId) -> Option<CellStatus> {
        self.box_status(id)
    }
    pub fn find_cell_by_label(&self, label: &str) -> Option<SectionId> {
        self.find_section_by_label(label)
    }

    pub fn pin_section(&mut self, section_id: SectionId) -> bool {
        let Some(&idx) = self.section_to_box_index.get(&section_id) else {
            return false;
        };
        let b = &mut self.boxes[idx];
        b.force_unloaded = false;
        b.manual_pin_count = b.manual_pin_count.saturating_add(1);
        self.manual_pins.insert(section_id);
        self.index.dirty = true;
        true
    }

    pub fn unpin_section(&mut self, section_id: SectionId) -> bool {
        let Some(&idx) = self.section_to_box_index.get(&section_id) else {
            return false;
        };
        let b = &mut self.boxes[idx];
        b.manual_pin_count = b.manual_pin_count.saturating_sub(1);
        if b.manual_pin_count == 0 {
            self.manual_pins.remove(&section_id);
        }
        self.index.dirty = true;
        true
    }

    pub fn force_unload_section(&mut self, section_id: SectionId) -> bool {
        let Some(&idx) = self.section_to_box_index.get(&section_id) else {
            return false;
        };
        let b = &mut self.boxes[idx];
        if b.manual_pin_count > 0 {
            return false;
        }
        b.force_unloaded = true;
        self.index.dirty = true;
        true
    }

    pub fn clear_force_unload(&mut self, section_id: SectionId) -> bool {
        let Some(&idx) = self.section_to_box_index.get(&section_id) else {
            return false;
        };
        self.boxes[idx].force_unloaded = false;
        self.index.dirty = true;
        true
    }

    pub fn is_box_pinned(&self, b: &SectionBoxRuntime) -> bool {
        b.manual_pin_count > 0
    }

    pub fn box_status(&self, section_id: SectionId) -> Option<SectionBoxStatus> {
        self.section_to_box_index
            .get(&section_id)
            .map(|&i| self.boxes[i].status)
    }

    pub fn find_section_by_label(&self, label: &str) -> Option<SectionId> {
        self.boxes
            .iter()
            .find(|b| b.desc.label == label)
            .map(|b| b.desc.section_id)
    }
}

/// Per-frame streaming actions returned by `step_section_boxes` / `step_world_streaming`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamingStepOutput {
    pub sections_to_request: Vec<(SectionId, AssetUid)>,
    pub sections_to_cancel: Vec<(SectionId, AssetUid)>,
    pub sections_mounted: Vec<SectionId>,
    pub sections_unmounted: Vec<SectionId>,
}

pub(crate) type SourceList = SmallVec<[([f32; 3], f32); 2]>;

#[derive(Resource)]
pub(crate) struct StreamingSources(pub(crate) SourceList);

type SourceInputs = (
    Entity,
    &'static StreamingSource,
    Option<&'static WorldTransform>,
    Option<&'static LocalTransform>,
    Option<&'static Camera>,
);

struct SourceQuery(QueryState<SourceInputs>);

/// Freeze the streaming inputs before evaluating domains, Levels, Cells and LOD.
/// Sources installed by a mount participate on the next tick.
pub fn begin_streaming_frame(world: &mut World) {
    world.commit_residence();
    if let Some(PendingDirectory(next)) = world.ecs.remove_resource::<PendingDirectory>() {
        world.commit_edit_directory(next);
    }
    if let Some(mut state) = world.streaming_state_mut() {
        state.mount_stats = CellMountStats::default();
    }
    let sources = query_streaming_sources(world);
    world.ecs.insert_resource(StreamingSources(sources));
}

/// Standalone system calls outside the scheduled tick read live inputs.
pub fn end_streaming_frame(world: &mut World) {
    world.ecs.remove_resource::<StreamingSources>();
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
        if !src.enabled || (!camera && cam.is_some()) || !super::demand::active(&world.ecs, entity)
        {
            continue;
        }
        let pos = if let Some(c) = cam {
            c.pose.eye
        } else if let Some(w) = wt {
            w.model.w_axis.truncate().to_array()
        } else if let Some(l) = lt {
            l.0.translation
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
        && super::demand::active(&world.ecs, view.main_camera)
        && let Some(cam) = world.ecs.get::<Camera>(view.main_camera)
    {
        sources.push((cam.pose.eye, 1.0));
    }
    sources
}

#[derive(Clone, Debug)]
struct Partition {
    tree: SpatialIndex<SectionId>,
    axes: SpatialAxes,
    always: Vec<SectionId>,
    inverse: Mat4,
    active: bool,
    local_sources: SourceList,
}

#[derive(Clone, Debug, Default)]
struct CellIndex {
    partitions: HashMap<Option<Entity>, Partition>,
    resident: HashSet<SectionId>,
    waiting: HashSet<SectionId>,
    dirty: bool,
}

impl WorldStreamingState {
    pub(super) fn add_partition(&mut self, owner: Option<Entity>, start: usize) {
        let cells = &self.boxes[start..];
        let Some(first) = cells.first() else { return };
        let mut entries = Vec::with_capacity(cells.len());
        let mut always = Vec::new();
        for cell in cells {
            let d = &cell.desc;
            if d.always_loaded {
                always.push(d.section_id);
            }
            entries.push(Bounds {
                id: d.section_id,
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

    pub(super) fn remove_control(&mut self, id: SectionId) -> Option<CellRuntime> {
        let index = self.section_to_box_index.remove(&id)?;
        let cell = self.boxes.swap_remove(index);
        if let Some(moved) = self.boxes.get(index) {
            self.section_to_box_index
                .insert(moved.desc.section_id, index);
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
struct PendingDirectory(Arc<WorldManifest>);

impl World {
    pub fn publish_edit_directory(
        &mut self,
        next: Arc<WorldManifest>,
    ) -> crate::foundation::Result<()> {
        use crate::foundation::{Error, ensure};
        let state = self
            .streaming_state()
            .ok_or_else(|| Error("not a partitioned World".into()))?;
        let old = &state.manifest;
        ensure(
            old.world_uid == next.world_uid
                && old.persistent_section == next.persistent_section
                && !self.ecs.contains_resource::<PendingDirectory>(),
            "wrong or pending edit directory",
        )?;
        ensure(
            old.data_layers == next.data_layers && old.groups == next.groups,
            "layer or HLOD topology changed, reopen the new map revision",
        )?;
        for row in &next.sections {
            if let Some(&i) = state.section_to_box_index.get(&row.section_id) {
                let b = &state.boxes[i];
                ensure(
                    b.placement.is_none() && b.desc.section_uid == row.section_uid,
                    "conflicting Cell identity",
                )?;
            }
        }
        if **old != *next {
            self.ecs.insert_resource(PendingDirectory(next));
        }
        Ok(())
    }

    fn commit_edit_directory(&mut self, next: Arc<WorldManifest>) {
        let Some(mut state) = self.ecs.remove_resource::<WorldStreamingState>() else {
            return;
        };
        let mut old = HashMap::new();
        let mut controls = Vec::new();
        let mut retained = Vec::new();
        for b in state.boxes.drain(..) {
            if b.placement.is_some() {
                retained.push(b);
            } else {
                old.insert(b.local_id, b);
            }
        }
        let start = retained.len();
        for (row, d) in next.sections.iter().enumerate() {
            let mut cell = CellRuntime::new(&next, row, d.section_id, None, None);
            if let Some(mut prev) = old.remove(&d.section_id) {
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
        state.boxes = retained;
        state.section_to_box_index = state
            .boxes
            .iter()
            .enumerate()
            .map(|(i, b)| (b.desc.section_id, i))
            .collect();
        state.index.partitions.remove(&None);
        state.index.dirty = true;
        state.manifest = next;
        state.add_partition(None, start);
        self.ecs.insert_resource(state);
        let mut life = self.ecs.remove_resource::<AssetLifecycleManager>();
        for (id, b) in old {
            if let Some(lease) = b.section_lease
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
    id: SectionId,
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
    pinned_cells: HashSet<SectionId>,
    transforms: HashMap<Entity, (Mat4, bool)>,
    proxies: HashSet<SectionId>,
    previous_proxies: HashSet<SectionId>,
    split_groups: crate::foundation::collections::HashSet<u32>,
    held_by_split: crate::foundation::collections::HashSet<SectionId>,
    previous_held: crate::foundation::collections::HashSet<SectionId>,
    members: Option<QueryState<(&'static SectionMembership, &'static LodCutNode)>>,
    candidates: Vec<SectionId>,
    decisions: Vec<CellDecision>,
    pinned_sections: HashSet<SectionId>,
    direct_groups: HashMap<u32, u16>,
    group_pins: HashMap<u32, u16>,
    guarded: HashSet<u32>,
    activate: Vec<(SectionId, bool)>,
    ready: Vec<ReadyCell>,
    loading: Vec<(usize, CellDecision, bool)>,
    unload: Vec<SectionId>,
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
                && let Some(id) = g.proxy_section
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
        for (sec, node) in members.iter(&world.ecs) {
            let Some(parent) = node.parent_group_id else {
                continue;
            };
            if previous == Some((sec.0, parent)) {
                continue;
            }
            previous = Some((sec.0, parent));
            if work.split_groups.contains(&parent) {
                work.held_by_split.insert(sec.0);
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
        work.pinned_sections.clear();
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
        let Some(&idx) = state.section_to_box_index.get(&id) else {
            continue;
        };
        let cell = &mut state.boxes[idx];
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
            work.pinned_sections.insert(id);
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
pub use step_cells as step_section_boxes;
pub fn step_cells(
    world: &mut World,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) -> StreamingStepOutput {
    evaluate_cells(world);
    commit_cells(world, store, lifecycle)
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
        let Some(&index) = state.section_to_box_index.get(&id) else {
            continue;
        };
        let cell = &mut state.boxes[index];
        if cell.active != intent.active {
            cell.active = intent.active;
            work.activate.push((id, intent.active));
        }
        let uid = cell.desc.section_uid;
        if intent.unload {
            if cell.status != CellStatus::Loading
                && !cell.force_unloaded
                && work.held_by_split.contains(&id)
            {
                continue;
            }
            if let Some(lease) = cell.section_lease.take() {
                lifecycle.release_lease(lease);
            }
            state.index.waiting.remove(&id);
            state.index.resident.remove(&id);
            if cell.status == CellStatus::Loading {
                output.sections_to_cancel.push((id, uid));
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
            cell.section_lease = Some(lifecycle.acquire_cpu_lease(
                uid,
                ResourceKind::Cell,
                PRIORITY_CRITICAL,
                false,
            ));
        }
        match cell.status {
            CellStatus::Loading => {
                cell.failure = cell
                    .section_lease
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

    for (index, intent, first) in work.loading.drain(..) {
        let cell = &world.streaming_state().unwrap().boxes[index];
        let uid = cell.desc.section_uid;
        let id = intent.id;
        if let Some(asset) = world.read_cell(&cell.desc.manifest, uid, store) {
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
            output.sections_to_request.push((id, uid));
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
        let count = ready.cell.entities.len();
        let mut state = world.ecs.resource_mut::<WorldStreamingState>();
        let b = &mut state.boxes[ready.index];
        if full || !budget.admits(stats, count) {
            full = true;
            b.waiting_frames = b.waiting_frames.saturating_add(1);
            oldest_wait = oldest_wait.max(b.waiting_frames);
            stats.deferred_cells += 1;
            continue;
        }
        b.waiting_frames = 0;
        let start = Instant::now();
        // Auto buckets are cooked at effective range + preload margin.
        // Manual boxes may author their own load distance. Never clip an
        // explicit effective instance range or gate explicit holds.
        if let super::cell_install::CellFile::Map(file) = &ready.cell {
            let margin = b
                .desc
                .manifest
                .buckets
                .iter()
                .find(|bucket| bucket.max_range == b.desc.bucket_range)
                .map_or(0., |bucket| bucket.preload_margin);
            let inferred = if b.desc.is_manual {
                0.
            } else {
                (b.desc.load_range - margin).max(0.)
            };
            let range = file
                .data
                .instances
                .iter()
                .filter_map(|row| row.range)
                .fold(inferred, f32::max);
            if range > 0. {
                b.activation_range = Some(range);
                b.active &= ready.pinned
                    || work.load_all
                    || b.desc.always_loaded
                    || b.last_distance <= range;
            }
        }
        let result = world.mount_ready_cell(ready.id, &ready.cell, store, target);
        let elapsed_us = start.elapsed().as_micros() as u64;
        let mut state = world.ecs.resource_mut::<WorldStreamingState>();
        let b = &mut state.boxes[ready.index];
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
        output.sections_mounted.push(ready.id);
    }
    {
        let mut state = world.ecs.resource_mut::<WorldStreamingState>();
        stats.prepare_us = state.mount_stats.prepare_us;
        stats.structure_us = state.mount_stats.structure_us;
        state.mount_stats = stats;
        state.oldest_cell_wait = oldest_wait;
    }

    let mut pending = work.unload.as_slice();
    while let Some(&first) = pending.first() {
        // Consecutive IDs come from the sorted candidate set. Recheck the
        // placement at every run because an earlier Level may have closed it.
        let state = world.ecs.resource::<WorldStreamingState>();
        let owner = |id: &SectionId| {
            state
                .section_to_box_index
                .get(id)
                .map(|&i| state.boxes[i].placement)
        };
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
        output.sections_unmounted.extend_from_slice(batch);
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
    // Propagate pin counts up ancestor HLOD groups so pinning a fine SectionBox causes
    // all covering HLOD levels (HLOD1 -> HLOD0) to yield atomically once children are ready.
    work.guarded.clear();
    world.protect_groups(&mut work.guarded);
    work.direct_groups.clear();
    work.group_pins.clear();
    if !work.pinned_sections.is_empty() {
        let members = work.members.get_or_insert_with(|| world.ecs.query());
        for (sec, node) in members.iter(&world.ecs) {
            if work.pinned_sections.contains(&sec.0)
                && let Some(gid) = node.parent_group_id
            {
                let entry = work.direct_groups.entry(gid).or_insert(0);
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
