//! Layer 2 + Layer 3 ECS runtime streaming control plane:
//! - Three-stage numeric distance bucket streaming (`StreamingBucketSystem`)
//! - Flat treeless `LodCutNode` per-LOD leasing & early eviction (`LodResidencySystem`)
//! - Flat O(1) `GroupResidencyTable` hysteresis latches guaranteeing zero-hole,
//!   zero-double-draw, zero-flicker atomic Proxy <-> Detail swaps.

use crate::ecs::{Component, Entity, Resource};
use crate::fileloader::cooked::{
    GroupDesc, LodMetric, SectionId, StreamingBoxDesc, WorldManifest,
};
use crate::fileloader::uid::{AssetUid, ResourceKind};
use crate::foundation::TargetId;
use crate::foundation::math::Vec3;
use crate::scene::{
    AssetLease, AssetLifecycleManager, AssetLoadMode, AssetStore, Camera, LocalTransform,
    MeshRenderer, Visibility, World, WorldTransform,
};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};

/// Priority tiers for `AssetLifecycleManager` requests (lower value = higher priority).
pub const PRIORITY_CRITICAL: u8 = 0;
pub const PRIORITY_HIGH: u8 = 1;
pub const PRIORITY_NORMAL: u8 = 2;
pub const PRIORITY_LOW: u8 = 3;

/// Marks which streaming section owns an entity inside a persistent `World`.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SectionMembership(pub SectionId);

/// Preserves the authored/user visibility flag separately from the effective rendered
/// `Visibility(bool)` driven by `LodCutNode` / `GroupResidencyTable` cuts.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthoredVisibility(pub bool);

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

/// Active heavy asset leases held by a non-LOD `MeshRenderer` entity (driven by `AssetLoadMode` & `Visibility`).
#[derive(Component, Clone, Debug, Default)]
pub struct EntityAssetLeases {
    pub leases: Vec<AssetLease>,
}

/// Runtime descriptor for one LOD tier inside a flat `LodCutNode`.
#[derive(Clone, Debug, PartialEq)]
pub struct LodTierRef {
    pub mesh: AssetUid,
    pub materials: Vec<Option<AssetUid>>,
    /// Active enter threshold: upper distance bound (`Distance`) or lower screen size (`ScreenSize`).
    pub enter_threshold: f32,
    /// Hysteresis exit threshold: `>= enter_threshold` (`Distance`) or `<= enter_threshold` (`ScreenSize`).
    pub exit_threshold: f32,
    /// Preload margin beyond `enter_threshold`.
    pub preload_margin: f32,
}

/// Unified flat treeless ECS node shared identically by object multi-LOD entities and distant
/// `HlodProxy` / Level Proxy entities.
#[derive(Component, Clone, Debug)]
pub struct LodCutNode {
    pub metric: LodMetric,
    pub own_center: Vec3,
    pub own_radius: f32,
    pub own_split_threshold: f32,
    pub next_center: Option<Vec3>,
    pub next_radius: f32,
    pub next_split_threshold: f32,
    pub max_range: f32,
    /// Coarse proxy group ID owned by this node (when `is_proxy == true`).
    pub group_id: Option<u32>,
    /// Coarse proxy group ID that this fine node replaces (when `is_proxy == false`).
    pub parent_group_id: Option<u32>,
    pub is_proxy: bool,
    pub entry_lod: u8,
    pub tiers: Vec<LodTierRef>,
    /// Currently displayed LOD tier index (`None` when cut-off or not yet `GpuReady`).
    pub active_lod: Option<u8>,
    /// Per-tier active leases so close `LOD0` can be released and evicted early while `LOD2` stays resident.
    pub leased_lods: SmallVec<[(u8, Vec<AssetLease>); 2]>,
    pub reported_ready_as_child: bool,
    pub reported_ready_as_proxy: bool,
}

fn wants_enter_detail(metric: LodMetric, metric_value: f32, enter_threshold: f32) -> bool {
    match metric {
        LodMetric::Distance => metric_value <= enter_threshold,
        LodMetric::ScreenSize => metric_value >= enter_threshold,
    }
}

fn wants_exit_detail(metric: LodMetric, metric_value: f32, exit_threshold: f32) -> bool {
    match metric {
        LodMetric::Distance => metric_value > exit_threshold,
        LodMetric::ScreenSize => metric_value < exit_threshold,
    }
}

fn is_within_preload(metric: LodMetric, metric_value: f32, tier: &LodTierRef) -> bool {
    match metric {
        LodMetric::Distance => metric_value <= tier.enter_threshold + tier.preload_margin,
        LodMetric::ScreenSize => {
            metric_value >= (tier.enter_threshold - tier.preload_margin).max(0.0)
        }
    }
}

fn is_within_enter(metric: LodMetric, metric_value: f32, tier: &LodTierRef) -> bool {
    match metric {
        LodMetric::Distance => metric_value <= tier.enter_threshold,
        LodMetric::ScreenSize => metric_value >= tier.enter_threshold,
    }
}

fn is_within_exit(metric: LodMetric, metric_value: f32, tier: &LodTierRef) -> bool {
    match metric {
        LodMetric::Distance => metric_value <= tier.exit_threshold,
        LodMetric::ScreenSize => metric_value >= tier.exit_threshold,
    }
}

/// One flat O(1) entry in `GroupResidencyTable` coordinating atomic swaps between a coarse Proxy
/// and its fine replacement children.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupResidencyState {
    pub group_id: u32,
    pub center: Vec3,
    pub radius: f32,
    pub metric: LodMetric,
    pub enter_threshold: f32,
    pub exit_threshold: f32,
    pub total_children: u16,
    pub ready_children: u16,
    pub self_ready: bool,
    pub is_split: bool,
    pub manual_pin_count: u16,
    pub data_layer_ids: Vec<u16>,
    pub data_layer_active: bool,
    pub wants_proxy_reload: bool,
    pub proxy_section: Option<SectionId>,
}

impl GroupResidencyState {
    pub fn from_desc(desc: &GroupDesc, active_layers: &HashSet<u16>) -> Self {
        let data_layer_active = desc.data_layers.is_empty()
            || desc.data_layers.iter().any(|id| active_layers.contains(id));
        Self {
            group_id: desc.group_id,
            center: Vec3::from_array(desc.center),
            radius: desc.radius,
            metric: desc.metric,
            enter_threshold: desc.enter_threshold,
            exit_threshold: desc.exit_threshold,
            total_children: desc.total_children,
            ready_children: 0,
            self_ready: false,
            is_split: false,
            manual_pin_count: 0,
            data_layer_ids: desc.data_layers.clone(),
            data_layer_active,
            wants_proxy_reload: false,
            proxy_section: desc.proxy_section,
        }
    }

    /// Evaluates the single hysteresis latch bit `is_split` atomically for this frame.
    /// - Entering detail requires ALL fine replacement children's `entry_lod` to be `GpuReady`.
    /// - Exiting detail requires the coarse Proxy (`self_ready`) to be `GpuReady`; if the proxy
    ///   was previously evicted, holds `is_split = true` and flags `wants_proxy_reload = true`.
    /// Returns the resulting `is_split` bit.
    pub fn evaluate_split(&mut self, metric_value: f32) -> bool {
        if !self.is_split {
            self.wants_proxy_reload = false;
            let want_split = self.manual_pin_count > 0
                || (self.data_layer_active
                    && wants_enter_detail(self.metric, metric_value, self.enter_threshold));
            let children_ready =
                self.total_children > 0 && self.ready_children >= self.total_children;
            if want_split && children_ready {
                self.is_split = true;
            }
        } else {
            let want_unsplit = self.manual_pin_count == 0
                && (!self.data_layer_active
                    || wants_exit_detail(self.metric, metric_value, self.exit_threshold));
            if want_unsplit {
                if self.self_ready {
                    self.is_split = false;
                    self.wants_proxy_reload = false;
                } else {
                    // Proxy was evicted from GPU; keep fine detail visible and request reload.
                    self.wants_proxy_reload = true;
                }
            } else {
                self.wants_proxy_reload = false;
            }
        }
        self.is_split
    }
}

/// Flat array of replacement-group residency states indexed in O(1) by `group_id`.
#[derive(Resource, Clone, Debug, Default)]
pub struct GroupResidencyTable {
    pub states: Vec<GroupResidencyState>,
    id_to_index: HashMap<u32, usize>,
}

impl GroupResidencyTable {
    pub fn from_manifest(manifest: &WorldManifest, active_layers: &HashSet<u16>) -> Self {
        let mut states = Vec::with_capacity(manifest.groups.len());
        let mut id_to_index = HashMap::with_capacity(manifest.groups.len());
        for desc in &manifest.groups {
            let idx = states.len();
            id_to_index.insert(desc.group_id, idx);
            states.push(GroupResidencyState::from_desc(desc, active_layers));
        }
        Self {
            states,
            id_to_index,
        }
    }

    pub fn get(&self, group_id: u32) -> Option<&GroupResidencyState> {
        self.id_to_index.get(&group_id).map(|&i| &self.states[i])
    }

    pub fn get_mut(&mut self, group_id: u32) -> Option<&mut GroupResidencyState> {
        self.id_to_index
            .get(&group_id)
            .copied()
            .map(|i| &mut self.states[i])
    }

    pub fn sync_data_layers(&mut self, active_layers: &HashSet<u16>) {
        for state in &mut self.states {
            state.data_layer_active = state.data_layer_ids.is_empty()
                || state
                    .data_layer_ids
                    .iter()
                    .any(|id| active_layers.contains(id));
        }
    }
}

/// Lifecycle state of one streamable numeric-bucket or SubLevel box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamingBoxStatus {
    Unloaded,
    LoadingSection,
    Stage2Loaded,
    Active,
    Pinned,
}

#[derive(Clone, Debug)]
pub struct StreamingBoxRuntime {
    pub desc: StreamingBoxDesc,
    pub status: StreamingBoxStatus,
    pub manual_pin_count: u16,
    pub force_unloaded: bool,
    pub last_distance: f32,
    pub section_lease: Option<AssetLease>,
}

/// Per-world ECS resource owning Stage 1 manifest state, DataLayer toggles, manual pins,
/// and per-box Stage 2 residency status.
#[derive(Resource, Clone, Debug)]
pub struct WorldStreamingState {
    pub manifest: WorldManifest,
    pub camera_streaming_enabled: bool,
    pub load_all_override: bool,
    pub global_radius_scale: f32,
    pub active_data_layers: HashSet<u16>,
    pub data_layer_name_to_id: HashMap<String, u16>,
    pub boxes: Vec<StreamingBoxRuntime>,
    pub section_to_box_index: HashMap<SectionId, usize>,
    pub sub_level_pins: HashMap<AssetUid, u16>,
}

impl WorldStreamingState {
    pub fn from_manifest(manifest: WorldManifest) -> Self {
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
        for desc in &manifest.sections {
            let idx = boxes.len();
            section_to_box_index.insert(desc.section_id, idx);
            boxes.push(StreamingBoxRuntime {
                desc: desc.clone(),
                status: StreamingBoxStatus::Unloaded,
                manual_pin_count: 0,
                force_unloaded: false,
                last_distance: f32::INFINITY,
                section_lease: None,
            });
        }
        Self {
            manifest,
            camera_streaming_enabled: true,
            load_all_override: false,
            global_radius_scale: 1.0,
            active_data_layers,
            data_layer_name_to_id,
            boxes,
            section_to_box_index,
            sub_level_pins: HashMap::new(),
        }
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

    pub fn pin_section(&mut self, section_id: SectionId) -> bool {
        let Some(&idx) = self.section_to_box_index.get(&section_id) else {
            return false;
        };
        let b = &mut self.boxes[idx];
        b.force_unloaded = false;
        b.manual_pin_count = b.manual_pin_count.saturating_add(1);
        true
    }

    pub fn unpin_section(&mut self, section_id: SectionId) -> bool {
        let Some(&idx) = self.section_to_box_index.get(&section_id) else {
            return false;
        };
        let b = &mut self.boxes[idx];
        b.manual_pin_count = b.manual_pin_count.saturating_sub(1);
        true
    }

    pub fn force_unload_section(&mut self, section_id: SectionId) -> bool {
        let Some(&idx) = self.section_to_box_index.get(&section_id) else {
            return false;
        };
        let b = &mut self.boxes[idx];
        b.manual_pin_count = 0;
        b.force_unloaded = true;
        true
    }

    pub fn clear_force_unload(&mut self, section_id: SectionId) -> bool {
        let Some(&idx) = self.section_to_box_index.get(&section_id) else {
            return false;
        };
        self.boxes[idx].force_unloaded = false;
        true
    }

    pub fn pin_sub_level(&mut self, sub_level: AssetUid) {
        let entry = self.sub_level_pins.entry(sub_level).or_insert(0);
        *entry = entry.saturating_add(1);
        for b in &mut self.boxes {
            if b.desc.source_sub_level == Some(sub_level) {
                b.force_unloaded = false;
            }
        }
    }

    pub fn unpin_sub_level(&mut self, sub_level: AssetUid) {
        if let Some(count) = self.sub_level_pins.get_mut(&sub_level) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.sub_level_pins.remove(&sub_level);
            }
        }
    }

    pub fn is_box_pinned(&self, b: &StreamingBoxRuntime) -> bool {
        b.manual_pin_count > 0
            || b.desc
                .source_sub_level
                .is_some_and(|u| self.sub_level_pins.get(&u).copied().unwrap_or(0) > 0)
    }

    pub fn box_status(&self, section_id: SectionId) -> Option<StreamingBoxStatus> {
        self.section_to_box_index
            .get(&section_id)
            .map(|&i| self.boxes[i].status)
    }
}

/// Per-frame streaming actions returned by `step_streaming_buckets`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamingStepOutput {
    pub sections_to_request: Vec<(SectionId, AssetUid)>,
    pub sections_to_cancel: Vec<(SectionId, AssetUid)>,
    pub sections_mounted: Vec<SectionId>,
    pub sections_unmounted: Vec<SectionId>,
}

fn collect_streaming_sources(world: &mut World) -> Vec<([f32; 3], f32)> {
    let mut sources = Vec::new();
    for (src, wt, lt, cam) in world
        .ecs
        .query::<(
            &StreamingSource,
            Option<&WorldTransform>,
            Option<&LocalTransform>,
            Option<&Camera>,
        )>()
        .iter(&world.ecs)
    {
        if !src.enabled {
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
    if sources.is_empty()
        && let Some(view) = world.views.first()
        && let Some(cam) = world.ecs.get::<Camera>(view.main_camera)
    {
        sources.push((cam.pose.eye, 1.0));
    }
    sources
}

fn primary_camera_metric_basis(world: &World) -> (Vec3, f32) {
    if let Some(view) = world.views.first()
        && let Some(cam) = world.ecs.get::<Camera>(view.main_camera)
    {
        let tan_half = (cam.pose.fov_y * 0.5).tan().max(0.05);
        return (Vec3::from_array(cam.pose.eye), tan_half);
    }
    (Vec3::ZERO, (std::f32::consts::FRAC_PI_4 * 0.5).tan())
}

fn compute_metric_value(
    metric: LodMetric,
    cam_pos: Vec3,
    tan_half_fov: f32,
    center: Vec3,
    radius: f32,
) -> f32 {
    let dist = cam_pos.distance(center);
    match metric {
        LodMetric::Distance => dist,
        LodMetric::ScreenSize => {
            let r = radius.max(0.01);
            r / (dist.max(0.001) * tan_half_fov)
        }
    }
}

/// Stage 2 ECS system: evaluates active `StreamingSource`s against numeric distance buckets,
/// hysteresis ranges, `DataLayer`s, and manual pins to request/mount/unmount `SectionAsset`s.
pub fn step_streaming_buckets(
    world: &mut World,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) -> StreamingStepOutput {
    let mut output = StreamingStepOutput::default();
    if !world.ecs.contains_resource::<WorldStreamingState>() {
        return output;
    }

    let sources = collect_streaming_sources(world);
    let target = world
        .views
        .first()
        .map_or(TargetId(1), |v| v.viewport.target);

    // Inspect which proxy sections are currently urgently needed by a group awaiting reload,
    // and which mounted sections currently hold fine replacement children inside a split group.
    let mut proxy_reload_sections: HashSet<SectionId> = HashSet::new();
    let mut split_groups: HashSet<u32> = HashSet::new();
    if let Some(table) = world.ecs.get_resource::<GroupResidencyTable>() {
        for g in &table.states {
            if g.is_split {
                split_groups.insert(g.group_id);
            }
            if g.wants_proxy_reload
                && let Some(psec) = g.proxy_section
            {
                proxy_reload_sections.insert(psec);
            }
        }
    }
    let mut sections_held_by_split: HashSet<SectionId> = HashSet::new();
    if !split_groups.is_empty() {
        for (sec, node) in world
            .ecs
            .query::<(&SectionMembership, &LodCutNode)>()
            .iter(&world.ecs)
        {
            if let Some(pgid) = node.parent_group_id
                && split_groups.contains(&pgid)
            {
                sections_held_by_split.insert(sec.0);
            }
        }
    }

    // Collect actions while holding mutable access to WorldStreamingState, then apply mounts/unmounts.
    let mut to_mount: Vec<(usize, SectionId, AssetUid, bool)> = Vec::new();
    let mut to_unmount: Vec<(usize, SectionId)> = Vec::new();
    let mut pinned_sections: HashSet<SectionId> = HashSet::new();
    let active_layers_snapshot: HashSet<u16>;

    {
        let mut state = world.ecs.resource_mut::<WorldStreamingState>();
        let axes = state.manifest.spatial_axes;
        let global_scale = state.global_radius_scale.max(0.01);
        let cam_enabled = state.camera_streaming_enabled;
        let load_all = state.load_all_override;
        active_layers_snapshot = state.active_data_layers.clone();
        let sub_pins = state.sub_level_pins.clone();

        for (idx, b) in state.boxes.iter_mut().enumerate() {
            let is_pinned = b.manual_pin_count > 0
                || b.desc
                    .source_sub_level
                    .is_some_and(|u| sub_pins.get(&u).copied().unwrap_or(0) > 0);
            if is_pinned {
                pinned_sections.insert(b.desc.section_id);
            }
            let data_layer_ok = b.desc.data_layers.is_empty()
                || b.desc
                    .data_layers
                    .iter()
                    .any(|id| active_layers_snapshot.contains(id));

            let dist = sources
                .iter()
                .map(|&(pos, scale)| {
                    b.desc.distance_to_point(pos, axes) / (scale * global_scale).max(0.01)
                })
                .fold(f32::INFINITY, f32::min);
            b.last_distance = dist;

            let needed_for_proxy_reload = proxy_reload_sections.contains(&b.desc.section_id);
            let want_load = needed_for_proxy_reload
                || (!b.force_unloaded
                    && (is_pinned
                        || load_all
                        || (cam_enabled && data_layer_ok && dist <= b.desc.load_range)));
            let want_unload = !needed_for_proxy_reload
                && (b.force_unloaded
                    || (!is_pinned
                        && !load_all
                        && (!data_layer_ok || (cam_enabled && dist > b.desc.unload_range))));

            match b.status {
                StreamingBoxStatus::Unloaded => {
                    if want_load {
                        if b.section_lease.is_none() {
                            b.section_lease = Some(lifecycle.acquire_lease(
                                b.desc.section_uid,
                                ResourceKind::Section,
                                PRIORITY_CRITICAL,
                                false,
                            ));
                        }
                        if store.section_by_uid(b.desc.section_uid).is_some() {
                            to_mount.push((idx, b.desc.section_id, b.desc.section_uid, is_pinned));
                        } else {
                            b.status = StreamingBoxStatus::LoadingSection;
                            output
                                .sections_to_request
                                .push((b.desc.section_id, b.desc.section_uid));
                        }
                    }
                }
                StreamingBoxStatus::LoadingSection => {
                    if want_unload {
                        if let Some(lease) = b.section_lease.take() {
                            lifecycle.release_lease(lease);
                        }
                        b.status = StreamingBoxStatus::Unloaded;
                        output
                            .sections_to_cancel
                            .push((b.desc.section_id, b.desc.section_uid));
                    } else if store.section_by_uid(b.desc.section_uid).is_some() {
                        to_mount.push((idx, b.desc.section_id, b.desc.section_uid, is_pinned));
                    }
                }
                StreamingBoxStatus::Stage2Loaded
                | StreamingBoxStatus::Active
                | StreamingBoxStatus::Pinned => {
                    if want_unload {
                        let held_by_split = !b.force_unloaded
                            && sections_held_by_split.contains(&b.desc.section_id);
                        if !held_by_split {
                            if let Some(lease) = b.section_lease.take() {
                                lifecycle.release_lease(lease);
                            }
                            to_unmount.push((idx, b.desc.section_id));
                        }
                    } else if is_pinned {
                        b.status = StreamingBoxStatus::Pinned;
                    } else if b.status == StreamingBoxStatus::Pinned {
                        b.status = StreamingBoxStatus::Active;
                    }
                }
            }
        }
    }

    // Apply Stage 2 mounts (zero heavy Mesh/Texture fetches!).
    for (idx, section_id, section_uid, is_pinned) in to_mount {
        if let Some((_, section)) = store.section_by_uid(section_uid)
            && world.mount_section(&section, store, target).is_ok()
        {
            if let Some(mut state) = world.ecs.get_resource_mut::<WorldStreamingState>()
                && let Some(b) = state.boxes.get_mut(idx)
            {
                b.status = if is_pinned {
                    StreamingBoxStatus::Pinned
                } else {
                    StreamingBoxStatus::Stage2Loaded
                };
            }
            output.sections_mounted.push(section_id);
        }
    }

    // Apply safe unmounts.
    for (idx, section_id) in to_unmount {
        world.unmount_section(section_id, Some(lifecycle));
        if let Some(mut state) = world.ecs.get_resource_mut::<WorldStreamingState>()
            && let Some(b) = state.boxes.get_mut(idx)
        {
            b.status = StreamingBoxStatus::Unloaded;
        }
        output.sections_unmounted.push(section_id);
    }

    // Sync DataLayer activation & manual pin counts into GroupResidencyTable so manual pinning
    // of a SubLevel or Bucket causes its distant Proxy to yield atomically once children are ready.
    let mut group_pin_counts: HashMap<u32, u16> = HashMap::new();
    if !pinned_sections.is_empty() {
        for (sec, node) in world
            .ecs
            .query::<(&SectionMembership, &LodCutNode)>()
            .iter(&world.ecs)
        {
            if pinned_sections.contains(&sec.0)
                && let Some(gid) = node.parent_group_id
            {
                let entry = group_pin_counts.entry(gid).or_insert(0);
                *entry = entry.saturating_add(1);
            }
        }
    }
    if let Some(mut table) = world.ecs.get_resource_mut::<GroupResidencyTable>() {
        table.sync_data_layers(&active_layers_snapshot);
        for g in &mut table.states {
            g.manual_pin_count = group_pin_counts.get(&g.group_id).copied().unwrap_or(0);
        }
    }

    output
}

fn collect_tier_assets(tier: &LodTierRef, store: &AssetStore) -> Vec<(AssetUid, ResourceKind)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |uid: AssetUid, kind: ResourceKind| {
        if !uid.is_nil() && seen.insert((uid, kind)) {
            out.push((uid, kind));
        }
    };
    push(tier.mesh, ResourceKind::Mesh);
    for mat_uid in tier.materials.iter().flatten().copied() {
        push(mat_uid, ResourceKind::Material);
        if let Some((_, mat)) = store.get_material_by_uid(mat_uid) {
            for tex_uid in mat.dependencies() {
                push(tex_uid, ResourceKind::Texture);
            }
        }
    }
    if let Some((_, mesh)) = store.get_mesh_by_uid(tier.mesh) {
        for (slot, sub) in mesh.submeshes.iter().enumerate() {
            let overridden = tier.materials.get(slot).and_then(|m| *m).is_some();
            if !overridden
                && let Some(mat_uid) = sub.default_material
            {
                push(mat_uid, ResourceKind::Material);
                if let Some((_, mat)) = store.get_material_by_uid(mat_uid) {
                    for tex_uid in mat.dependencies() {
                        push(tex_uid, ResourceKind::Texture);
                    }
                }
            }
        }
    }
    out
}

fn is_tier_gpu_ready(
    tier: &LodTierRef,
    store: &AssetStore,
    lifecycle: &AssetLifecycleManager,
) -> bool {
    if !lifecycle.is_gpu_ready(tier.mesh, ResourceKind::Mesh) {
        return false;
    }
    for mat_uid in tier.materials.iter().flatten().copied() {
        if !lifecycle.is_cpu_or_gpu_ready(mat_uid, ResourceKind::Material) {
            return false;
        }
        if let Some((_, mat)) = store.get_material_by_uid(mat_uid) {
            for tex_uid in mat.dependencies() {
                if !lifecycle.is_gpu_ready(tex_uid, ResourceKind::Texture) {
                    return false;
                }
            }
        }
    }
    true
}

fn sync_tier_leases(
    node: &mut LodCutNode,
    desired_tiers: &[(u8, u8)], // (tier_idx, priority)
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) {
    // 1. Release tiers no longer in desired_tiers (enabling early LOD0/LOD1 eviction!).
    let mut kept = SmallVec::<[(u8, Vec<AssetLease>); 2]>::new();
    for (tier_idx, leases) in node.leased_lods.drain(..) {
        if desired_tiers.iter().any(|&(idx, _)| idx == tier_idx) {
            kept.push((tier_idx, leases));
        } else {
            for lease in leases {
                lifecycle.release_lease(lease);
            }
        }
    }
    node.leased_lods = kept;

    // 2. Acquire leases for newly desired tiers, and top up any newly discovered transitive
    //    material texture deps on already-leased tiers.
    for &(tier_idx, priority) in desired_tiers {
        let Some(tier) = node.tiers.get(tier_idx as usize) else {
            continue;
        };
        let assets = collect_tier_assets(tier, store);
        for &(uid, kind) in &assets {
            if store.is_resident(kind, uid)
                && lifecycle
                    .entry(uid, kind)
                    .is_none_or(|e| !e.state.is_cpu_ready())
            {
                lifecycle.on_cpu_ready(uid, kind, 1, store.cpu_bytes_of(kind, uid));
            }
        }
        if let Some((_, existing)) = node.leased_lods.iter_mut().find(|(i, _)| *i == tier_idx) {
            for (uid, kind) in assets {
                if !existing.iter().any(|l| l.uid == uid && l.kind == kind) {
                    existing.push(lifecycle.acquire_lease(uid, kind, priority, false));
                } else {
                    lifecycle.request_reload(uid, kind, priority);
                }
            }
        } else {
            let leases: Vec<AssetLease> = assets
                .into_iter()
                .map(|(uid, kind)| lifecycle.acquire_lease(uid, kind, priority, false))
                .collect();
            node.leased_lods.push((tier_idx, leases));
        }
    }
}

fn select_ideal_lod_tier(
    node: &LodCutNode,
    metric_val: f32,
    force_keep_entry: bool,
) -> Option<usize> {
    if node.tiers.is_empty() {
        return None;
    }
    let out_of_range = match node.metric {
        LodMetric::Distance => metric_val > node.max_range && !force_keep_entry,
        LodMetric::ScreenSize => false,
    };
    if out_of_range {
        if let Some(cur) = node.active_lod.map(|v| v as usize)
            && let Some(cur_tier) = node.tiers.get(cur)
            && is_within_exit(node.metric, metric_val, cur_tier)
        {
            return Some(cur);
        }
        return None;
    }

    // Check finest-to-coarsest active thresholds.
    let mut raw_best = None;
    for (idx, tier) in node.tiers.iter().enumerate() {
        if is_within_enter(node.metric, metric_val, tier) {
            raw_best = Some(idx);
            break;
        }
    }
    let raw_best = raw_best.unwrap_or_else(|| {
        if force_keep_entry {
            (node.entry_lod as usize).min(node.tiers.len() - 1)
        } else {
            node.tiers.len() - 1
        }
    });

    // Apply per-tier exit hysteresis when transitioning coarser to avoid LOD flicker.
    if let Some(cur) = node.active_lod.map(|v| v as usize)
        && raw_best > cur
        && let Some(cur_tier) = node.tiers.get(cur)
        && is_within_exit(node.metric, metric_val, cur_tier)
    {
        return Some(cur);
    }
    Some(raw_best)
}

/// Stage 3 ECS system: evaluates mounted `LodCutNode`s and `AssetLoadMode` entities,
/// acquires/releases per-LOD `AssetLease`s, updates `GroupResidencyTable` from `GpuReady` state,
/// and applies zero-flicker atomic `is_split` cuts to `MeshRenderer` & `Visibility`.
pub fn step_lod_residency_and_cut(
    world: &mut World,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) {
    let (cam_pos, tan_half_fov) = primary_camera_metric_basis(world);
    let active_layers: Option<HashSet<u16>> = world
        .ecs
        .get_resource::<WorldStreamingState>()
        .map(|s| s.active_data_layers.clone());

    let layer_is_active = |layers: Option<&DataLayerMembership>| -> bool {
        let Some(active) = active_layers.as_ref() else {
            return true;
        };
        let Some(dl) = layers else {
            return true;
        };
        dl.layer_ids.is_empty() || dl.layer_ids.iter().any(|id| active.contains(id))
    };

    // Snapshot initial group split/pin flags for fine-tier lease decisions.
    let mut pre_group_flags: HashMap<u32, (bool, bool)> = HashMap::new(); // gid -> (is_split, is_pinned)
    if let Some(table) = world.ecs.get_resource::<GroupResidencyTable>() {
        for g in &table.states {
            pre_group_flags.insert(g.group_id, (g.is_split, g.manual_pin_count > 0));
        }
    }

    // Pass 1: Gather all LodCutNode entities, update fine-entity per-LOD leases, and compute
    // O(1) readiness deltas for GroupResidencyTable before evaluating `is_split`.
    let lod_entities: Vec<Entity> = world
        .ecs
        .query::<(Entity, &LodCutNode)>()
        .iter(&world.ecs)
        .map(|(e, _)| e)
        .collect();

    let mut ready_child_deltas: Vec<(u32, i32)> = Vec::new();
    let mut proxy_ready_updates: Vec<(u32, bool)> = Vec::new();

    for &entity in &lod_entities {
        let authored_visible = world
            .ecs
            .get::<AuthoredVisibility>(entity)
            .map_or(true, |v| v.0);
        let load_mode = world
            .ecs
            .get::<AssetLoadMode>(entity)
            .copied()
            .unwrap_or(AssetLoadMode::Auto);
        let data_layer_ok = layer_is_active(world.ecs.get::<DataLayerMembership>(entity));
        let live_pos = world
            .ecs
            .get::<WorldTransform>(entity)
            .map(|wt| wt.model.w_axis.truncate());

        let Some(mut node) = world.ecs.get_mut::<LodCutNode>(entity) else {
            continue;
        };
        if !node.is_proxy
            && let Some(pos) = live_pos
        {
            node.own_center = pos;
        }
        let metric_val = compute_metric_value(
            node.metric,
            cam_pos,
            tan_half_fov,
            node.own_center,
            node.own_radius,
        );

        let wants_lease_any = data_layer_ok
            && match load_mode {
                AssetLoadMode::AlwaysResident => true,
                AssetLoadMode::Auto => authored_visible,
                AssetLoadMode::OnDemand => false,
            };

        if !node.is_proxy {
            let (grp_split, grp_pinned) = node
                .parent_group_id
                .and_then(|gid| pre_group_flags.get(&gid).copied())
                .unwrap_or((false, false));

            let mut desired_tiers = SmallVec::<[(u8, u8); 4]>::new();
            if wants_lease_any {
                for (idx, tier) in node.tiers.iter().enumerate() {
                    let idx_u8 = idx as u8;
                    let is_entry = idx_u8 == node.entry_lod;
                    let in_preload = is_within_preload(node.metric, metric_val, tier);
                    let keep_entry_safety = is_entry && (grp_pinned || grp_split);
                    let keep_active_hyst = node.active_lod == Some(idx_u8)
                        && is_within_exit(node.metric, metric_val, tier);
                    if in_preload || keep_entry_safety || keep_active_hyst {
                        let prio = if is_entry || load_mode == AssetLoadMode::AlwaysResident {
                            PRIORITY_HIGH
                        } else if idx == 0 {
                            PRIORITY_LOW
                        } else {
                            PRIORITY_NORMAL
                        };
                        desired_tiers.push((idx_u8, prio));
                    }
                }
            }
            sync_tier_leases(&mut node, &desired_tiers, store, lifecycle);

            if let Some(gid) = node.parent_group_id {
                let entry_ready = wants_lease_any
                    && node
                        .tiers
                        .get(node.entry_lod as usize)
                        .is_some_and(|t| is_tier_gpu_ready(t, store, lifecycle));
                if entry_ready != node.reported_ready_as_child {
                    node.reported_ready_as_child = entry_ready;
                    ready_child_deltas.push((gid, if entry_ready { 1 } else { -1 }));
                }
            }
        } else if let Some(gid) = node.group_id {
            let proxy_ready = authored_visible
                && data_layer_ok
                && node
                    .tiers
                    .first()
                    .is_some_and(|t| is_tier_gpu_ready(t, store, lifecycle));
            node.reported_ready_as_proxy = proxy_ready;
            proxy_ready_updates.push((gid, proxy_ready));
        }
    }

    // Pass 2: Apply O(1) residency events to GroupResidencyTable and atomically evaluate `is_split`.
    let mut post_group_states: HashMap<u32, (bool, bool, bool)> = HashMap::new(); // gid -> (is_split, wants_proxy_reload, is_pinned)
    if let Some(mut table) = world.ecs.get_resource_mut::<GroupResidencyTable>() {
        for (gid, delta) in ready_child_deltas {
            if let Some(g) = table.get_mut(gid) {
                if delta > 0 {
                    g.ready_children = g.ready_children.saturating_add(delta as u16);
                } else {
                    g.ready_children = g.ready_children.saturating_sub((-delta) as u16);
                }
            }
        }
        for (gid, ready) in proxy_ready_updates {
            if let Some(g) = table.get_mut(gid) {
                g.self_ready = ready;
            }
        }
        for g in &mut table.states {
            let metric_val =
                compute_metric_value(g.metric, cam_pos, tan_half_fov, g.center, g.radius);
            g.evaluate_split(metric_val);
            post_group_states.insert(
                g.group_id,
                (g.is_split, g.wants_proxy_reload, g.manual_pin_count > 0),
            );
        }
    }

    // Pass 3: Apply atomic visibility & MeshRenderer cuts for both Proxies (!is_split) and
    // Fine LOD nodes (is_split), plus proxy lease acquisition/release.
    let mut active_sections: HashSet<SectionId> = HashSet::new();
    for &entity in &lod_entities {
        let authored_visible = world
            .ecs
            .get::<AuthoredVisibility>(entity)
            .map_or(true, |v| v.0);
        let load_mode = world
            .ecs
            .get::<AssetLoadMode>(entity)
            .copied()
            .unwrap_or(AssetLoadMode::Auto);
        let data_layer_ok = layer_is_active(world.ecs.get::<DataLayerMembership>(entity));
        let section_id = world
            .ecs
            .get::<SectionMembership>(entity)
            .map(|s| s.0);

        let mut render_update: Option<(bool, Option<(AssetUid, Vec<Option<AssetUid>>)>)> = None;

        if let Some(mut node) = world.ecs.get_mut::<LodCutNode>(entity) {
            let metric_val = compute_metric_value(
                node.metric,
                cam_pos,
                tan_half_fov,
                node.own_center,
                node.own_radius,
            );
            if node.is_proxy {
                let (is_split, wants_reload, _) = node
                    .group_id
                    .and_then(|gid| post_group_states.get(&gid).copied())
                    .unwrap_or((false, false, false));
                let in_proxy_range = match node.metric {
                    LodMetric::Distance => metric_val <= node.max_range * 1.15,
                    LodMetric::ScreenSize => true,
                };
                let want_proxy_lease = data_layer_ok
                    && (load_mode == AssetLoadMode::AlwaysResident
                        || (load_mode == AssetLoadMode::Auto && authored_visible))
                    && (in_proxy_range || wants_reload);

                let desired: SmallVec<[(u8, u8); 1]> = if want_proxy_lease {
                    let prio = if wants_reload {
                        PRIORITY_CRITICAL
                    } else {
                        PRIORITY_HIGH
                    };
                    SmallVec::from_slice(&[(0, prio)])
                } else {
                    SmallVec::new()
                };
                sync_tier_leases(&mut node, &desired, store, lifecycle);

                let ready = node
                    .tiers
                    .first()
                    .is_some_and(|t| is_tier_gpu_ready(t, store, lifecycle));
                let show = authored_visible && data_layer_ok && !is_split && ready;
                node.active_lod = show.then_some(0);
                let mesh_pair = if show {
                    node.tiers
                        .first()
                        .map(|t| (t.mesh, t.materials.clone()))
                } else {
                    None
                };
                render_update = Some((show, mesh_pair));
                if show && let Some(sid) = section_id {
                    active_sections.insert(sid);
                }
            } else {
                let (group_allows, is_pinned) = match node.parent_group_id {
                    Some(gid) => {
                        let (is_split, _, pinned) = post_group_states
                            .get(&gid)
                            .copied()
                            .unwrap_or((false, false, false));
                        (is_split, pinned)
                    }
                    None => (true, false),
                };

                let can_show = authored_visible && data_layer_ok && group_allows;
                // While a replacement group is split, keep fine children rendered (falling back to
                // entry_lod) even beyond max_range until the coarse Proxy is GpuReady and un-splits.
                let keep_entry_alive = is_pinned || (node.parent_group_id.is_some() && group_allows);
                if !can_show {
                    node.active_lod = None;
                    render_update = Some((false, None));
                } else if let Some(ideal) =
                    select_ideal_lod_tier(&node, metric_val, keep_entry_alive)
                {
                    // Zero-hole fallback: pick ideal tier if GpuReady, else coarsest ready fallback,
                    // else finest ready fallback.
                    let chosen = (ideal..node.tiers.len())
                        .find(|&i| is_tier_gpu_ready(&node.tiers[i], store, lifecycle))
                        .or_else(|| {
                            (0..ideal)
                                .rev()
                                .find(|&i| is_tier_gpu_ready(&node.tiers[i], store, lifecycle))
                        });
                    if let Some(idx) = chosen {
                        node.active_lod = Some(idx as u8);
                        let t = &node.tiers[idx];
                        render_update = Some((true, Some((t.mesh, t.materials.clone()))));
                        if let Some(sid) = section_id {
                            active_sections.insert(sid);
                        }
                    } else {
                        node.active_lod = None;
                        render_update = Some((false, None));
                    }
                } else {
                    node.active_lod = None;
                    render_update = Some((false, None));
                }
            }
        }

        if let Some((visible, mesh_update)) = render_update {
            if let Some((mesh_uid, mat_uids)) = mesh_update {
                let mesh_handle = store.mesh_handle(mesh_uid);
                let mat_handles: Vec<_> = mat_uids
                    .iter()
                    .map(|opt| opt.map(|u| store.material_handle(u)))
                    .collect();
                if let Some(mut mr) = world.ecs.get_mut::<MeshRenderer>(entity) {
                    if mr.mesh != mesh_handle {
                        mr.mesh = mesh_handle;
                    }
                    if mr.materials != mat_handles {
                        mr.materials = mat_handles;
                    }
                } else {
                    world.ecs.entity_mut(entity).insert(MeshRenderer {
                        mesh: mesh_handle,
                        materials: mat_handles,
                        cast_shadow: true,
                        receive_shadow: true,
                        lightmap: None,
                        reflection_plane: None,
                        render_layer_mask: crate::fileloader::cooked::DEFAULT_RENDER_LAYER_MASK,
                    });
                }
            }
            if let Some(mut vis) = world.ecs.get_mut::<Visibility>(entity) {
                if vis.0 != visible {
                    vis.0 = visible;
                }
            } else {
                world.ecs.entity_mut(entity).insert(Visibility(visible));
            }
        }
    }

    // Pass 4: Non-LodCutNode entities with MeshRenderer + EntityAssetLeases (gating Auto && !Visible
    // and OnDemand heavy asset fetches, e.g. hidden codex models in starfall-front).
    let non_lod_entities: Vec<Entity> = world
        .ecs
        .query::<(Entity, &MeshRenderer, &EntityAssetLeases, Option<&LodCutNode>)>()
        .iter(&world.ecs)
        .filter(|(_, _, _, lod)| lod.is_none())
        .map(|(e, _, _, _)| e)
        .collect();

    for entity in non_lod_entities {
        let load_mode = world
            .ecs
            .get::<AssetLoadMode>(entity)
            .copied()
            .unwrap_or(AssetLoadMode::Auto);
        let visible = world
            .ecs
            .get::<Visibility>(entity)
            .map_or(true, |v| v.0);
        let data_layer_ok = layer_is_active(world.ecs.get::<DataLayerMembership>(entity));

        let should_lease = data_layer_ok
            && match load_mode {
                AssetLoadMode::AlwaysResident => true,
                AssetLoadMode::Auto => visible,
                AssetLoadMode::OnDemand => false,
            };

        let mut desired_assets = Vec::new();
        if should_lease && let Some(mr) = world.ecs.get::<MeshRenderer>(entity) {
            let mut seen = HashSet::new();
            let mut push = |uid: AssetUid, kind: ResourceKind| {
                if !uid.is_nil() && seen.insert((uid, kind)) {
                    desired_assets.push((uid, kind));
                }
            };
            push(mr.mesh.uid, ResourceKind::Mesh);
            for mat in mr.materials.iter().flatten() {
                push(mat.uid, ResourceKind::Material);
                if let Some((_, m)) = store.get_material_by_uid(mat.uid) {
                    for tex in m.dependencies() {
                        push(tex, ResourceKind::Texture);
                    }
                }
            }
            if let Some(lm) = mr.lightmap {
                push(lm.texture, ResourceKind::Texture);
            }
        }

        if let Some(mut holder) = world.ecs.get_mut::<EntityAssetLeases>(entity) {
            if !should_lease {
                for lease in holder.leases.drain(..) {
                    lifecycle.release_lease(lease);
                }
            } else {
                let prio = if load_mode == AssetLoadMode::AlwaysResident {
                    PRIORITY_HIGH
                } else {
                    PRIORITY_NORMAL
                };
                // Release obsolete leases if MeshRenderer mesh/material changed.
                let mut retained = Vec::with_capacity(holder.leases.len());
                for lease in holder.leases.drain(..) {
                    if desired_assets
                        .iter()
                        .any(|&(u, k)| u == lease.uid && k == lease.kind)
                    {
                        retained.push(lease);
                    } else {
                        lifecycle.release_lease(lease);
                    }
                }
                for (uid, kind) in desired_assets {
                    if store.is_resident(kind, uid)
                        && lifecycle
                            .entry(uid, kind)
                            .is_none_or(|e| !e.state.is_cpu_ready())
                    {
                        lifecycle.on_cpu_ready(uid, kind, 1, store.cpu_bytes_of(kind, uid));
                    }
                    if !retained.iter().any(|l| l.uid == uid && l.kind == kind) {
                        retained.push(lifecycle.acquire_lease(uid, kind, prio, false));
                    }
                }
                holder.leases = retained;
            }
        }
    }

    // Upgrade Stage2Loaded boxes that now have active visible nodes to Active.
    if !active_sections.is_empty()
        && let Some(mut state) = world.ecs.get_resource_mut::<WorldStreamingState>()
    {
        for sid in active_sections {
            if let Some(&idx) = state.section_to_box_index.get(&sid)
                && state.boxes[idx].status == StreamingBoxStatus::Stage2Loaded
            {
                state.boxes[idx].status = StreamingBoxStatus::Active;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::Application;
    use crate::ecs::document::Record;
    use crate::ecs::fields::{
        DataLayersSpec, DisplayName, Hierarchy, HlodProxySpec, LoadModeSpec, LodGroupSpec,
        LodLevelSpec, MeshRendererSpec, Pose, Visible,
    };
    use crate::fileloader::cooked::{
        DataLayerDef, GroupDesc, MeshRendererData, RenderBundle, SceneAsset, SectionAsset,
        SpatialAxes, StreamingBoxDesc, StreamingBucketConfig, WorldManifest,
    };
    use crate::foundation::{CameraPose, TargetId, Transform, ViewId, WorldId};
    use crate::render::{RenderScene, extract_world_delta};
    use crate::scene::{AssetBudgetConfig, Camera, GpuResidencyEvent, Visibility};
    use std::sync::Arc;

    fn make_world_fixture() -> (
        World,
        AssetStore,
        AssetLifecycleManager,
        SectionAsset,
        SectionAsset,
        SectionAsset,
        [AssetUid; 5],
    ) {
        let store = AssetStore::default();
        let lifecycle = AssetLifecycleManager::new(AssetBudgetConfig {
            soft_vram_bytes: 100 * 1024 * 1024,
            hard_vram_bytes: 200 * 1024 * 1024,
            soft_cpu_bytes: 100 * 1024 * 1024,
            hard_cpu_bytes: 200 * 1024 * 1024,
            grace_ttl_frames: 5,
            max_evictions_per_frame: 32,
        });

        let prop_mesh = AssetUid::deterministic("stream.t", "prop_64m");
        let lod0_mesh = AssetUid::deterministic("stream.t", "bldg_lod0");
        let lod1_mesh = AssetUid::deterministic("stream.t", "bldg_lod1");
        let lod2_mesh = AssetUid::deterministic("stream.t", "bldg_lod2");
        let proxy_mesh = AssetUid::deterministic("stream.t", "bldg_proxy");

        let sec0_uid = AssetUid::deterministic("stream.t", "sec0");
        let sec64_uid = AssetUid::deterministic("stream.t", "sec64");
        let sec256_uid = AssetUid::deterministic("stream.t", "sec256");
        let sec1024_uid = AssetUid::deterministic("stream.t", "sec1024");

        // Section 1: 64m prop bucket
        let prop_rec = RenderBundle {
            id: 1,
            parent: None,
            name: "Prop64".into(),
            transform: Transform::default(),
            visible: true,
            mesh_renderer: Some(MeshRendererData {
                mesh: prop_mesh,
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
        let sec64 = SectionAsset {
            section_id: SectionId(1),
            name: "bucket_64m".into(),
            local_offset: Transform::default(),
            entities: vec![prop_rec],
            asset_summary: vec![],
        };

        // Section 2: 200m 3-LOD building in 256m bucket (replaces group 10, entry_lod = 2)
        let mut bldg_rec = Record::new(1);
        bldg_rec.put(DisplayName {
            value: "Building200".into(),
        });
        bldg_rec.put(Hierarchy {
            parent: None,
            order: 0,
        });
        bldg_rec.put(Pose {
            translation: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        bldg_rec.put(Visible { value: true });
        bldg_rec.put(LodGroupSpec {
            metric: LodMetric::Distance,
            max_range: 200.0,
            hysteresis_ratio: 0.1,
            preload_margin_ratio: 0.15,
            levels: vec![
                LodLevelSpec {
                    mesh: lod0_mesh,
                    materials: vec![None],
                    threshold: 40.0,
                },
                LodLevelSpec {
                    mesh: lod1_mesh,
                    materials: vec![None],
                    threshold: 100.0,
                },
                LodLevelSpec {
                    mesh: lod2_mesh,
                    materials: vec![None],
                    threshold: 200.0,
                },
            ],
            replaces_group: Some(10),
            entry_lod: 2,
        });
        bldg_rec.put(DataLayersSpec {
            layers: vec!["city".into()],
        });
        let sec256 = SectionAsset {
            section_id: SectionId(2),
            name: "bucket_256m".into(),
            local_offset: Transform::default(),
            entities: vec![bldg_rec],
            asset_summary: vec![],
        };

        // Section 3: 800m distant Proxy in 1024m bucket (group 10)
        let mut proxy_rec = Record::new(1);
        proxy_rec.put(DisplayName {
            value: "Proxy800".into(),
        });
        proxy_rec.put(Hierarchy {
            parent: None,
            order: 0,
        });
        proxy_rec.put(Pose {
            translation: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        proxy_rec.put(Visible { value: true });
        proxy_rec.put(MeshRendererSpec {
            mesh: proxy_mesh,
            materials: vec![None],
            cast_shadow: false,
            receive_shadow: false,
            lightmap: None,
            reflection_plane: None,
            render_layer_mask: 1,
        });
        proxy_rec.put(HlodProxySpec {
            group_id: 10,
            own_bounds: ([0.0; 3], 10.0),
            split_threshold: 200.0,
            max_range: 800.0,
            next_group_id: None,
            next_bounds: None,
            next_threshold: None,
        });
        let sec1024 = SectionAsset {
            section_id: SectionId(3),
            name: "bucket_1024m".into(),
            local_offset: Transform::default(),
            entities: vec![proxy_rec],
            asset_summary: vec![],
        };

        let manifest = WorldManifest {
            world_uid: AssetUid::deterministic("stream.t", "world"),
            name: "StreamWorld".into(),
            lighting_path: Default::default(),
            post_process: Default::default(),
            spatial_axes: SpatialAxes::Xz,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![DataLayerDef {
                id: 1,
                name: "city".into(),
                default_active: true,
            }],
            persistent_section: sec0_uid,
            sections: vec![
                StreamingBoxDesc {
                    section_id: SectionId(1),
                    label: "b64".into(),
                    source_sub_level: None,
                    bucket_range: 64.0,
                    cell_coord: [0, 0, 0],
                    aabb_min: [-2.0; 3],
                    aabb_max: [2.0; 3],
                    load_range: 80.0,
                    unload_range: 96.0,
                    data_layers: vec![],
                    section_uid: sec64_uid,
                    entity_count: 1,
                    estimated_gpu_bytes: 16_000,
                },
                StreamingBoxDesc {
                    section_id: SectionId(2),
                    label: "b256".into(),
                    source_sub_level: None,
                    bucket_range: 256.0,
                    cell_coord: [0, 0, 0],
                    aabb_min: [-5.0; 3],
                    aabb_max: [5.0; 3],
                    load_range: 232.0,
                    unload_range: 264.0,
                    data_layers: vec![1],
                    section_uid: sec256_uid,
                    entity_count: 1,
                    estimated_gpu_bytes: 512_000,
                },
                StreamingBoxDesc {
                    section_id: SectionId(3),
                    label: "b1024".into(),
                    source_sub_level: None,
                    bucket_range: 1024.0,
                    cell_coord: [0, 0, 0],
                    aabb_min: [-5.0; 3],
                    aabb_max: [5.0; 3],
                    load_range: 896.0,
                    unload_range: 992.0,
                    data_layers: vec![],
                    section_uid: sec1024_uid,
                    entity_count: 1,
                    estimated_gpu_bytes: 32_000,
                },
            ],
            groups: vec![GroupDesc {
                group_id: 10,
                center: [0.0; 3],
                radius: 10.0,
                metric: LodMetric::Distance,
                enter_threshold: 200.0,
                exit_threshold: 220.0,
                total_children: 1,
                proxy_section: Some(SectionId(3)),
                data_layers: vec![1],
                parent_group_id: None,
            }],
        };

        let mut world = World::from_scene_asset(
            WorldId(1),
            &SceneAsset::default(),
            &store,
            1280,
            720,
            TargetId(1),
            ViewId(1),
        )
        .unwrap();
        world.init_world_streaming(manifest);

        (
            world,
            store,
            lifecycle,
            sec64,
            sec256,
            sec1024,
            [prop_mesh, lod0_mesh, lod1_mesh, lod2_mesh, proxy_mesh],
        )
    }

    fn set_cam_distance(world: &mut World, dist: f32) {
        let cam = world.views[0].main_camera;
        if let Some(mut c) = world.ecs.get_mut::<Camera>(cam) {
            c.pose = CameraPose {
                eye: [0.0, 0.0, dist],
                look_at: [0.0, 0.0, 0.0],
                fov_y: 0.8,
                near: 0.1,
                far: 2000.0,
            };
        }
    }

    #[test]
    fn timeline_64m_vs_200m_3lod_vs_800m_proxy_walk_in_and_out() {
        let (mut world, store, mut lifecycle, sec64, sec256, sec1024, meshes) = make_world_fixture();
        let [_prop_mesh, lod0_mesh, lod1_mesh, lod2_mesh, proxy_mesh] = meshes;
        let sec64_uid = AssetUid::deterministic("stream.t", "sec64");
        let sec256_uid = AssetUid::deterministic("stream.t", "sec256");
        let sec1024_uid = AssetUid::deterministic("stream.t", "sec1024");

        // 800m: ONLY 1024m proxy box is requested/mounted; 256m & 64m stay Unloaded.
        set_cam_distance(&mut world, 800.0);
        let out = step_streaming_buckets(&mut world, &store, &mut lifecycle);
        assert_eq!(out.sections_to_request, vec![(SectionId(3), sec1024_uid)]);
        store.upsert_section(sec1024_uid, Arc::new(sec1024));
        let out = step_streaming_buckets(&mut world, &store, &mut lifecycle);
        assert_eq!(out.sections_mounted, vec![SectionId(3)]);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: proxy_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 32_000,
        });
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);

        let proxy_e = world.entity_for_source_id(SectionId(3), 1).unwrap();
        assert_eq!(world.ecs.get::<Visibility>(proxy_e), Some(&Visibility(true)));
        assert_eq!(
            world
                .ecs
                .resource::<WorldStreamingState>()
                .box_status(SectionId(2)),
            Some(StreamingBoxStatus::Unloaded)
        );
        assert_eq!(
            world
                .ecs
                .resource::<WorldStreamingState>()
                .box_status(SectionId(1)),
            Some(StreamingBoxStatus::Unloaded)
        );

        // 230m: 256m box mounts (Stage 2), ONLY LOD2 is leased (64m box & LOD0/LOD1 = 0 requests).
        set_cam_distance(&mut world, 230.0);
        let out = step_streaming_buckets(&mut world, &store, &mut lifecycle);
        assert_eq!(out.sections_to_request, vec![(SectionId(2), sec256_uid)]);
        store.upsert_section(sec256_uid, Arc::new(sec256));
        step_streaming_buckets(&mut world, &store, &mut lifecycle);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert!(lifecycle.entry(lod2_mesh, ResourceKind::Mesh).is_some());
        assert!(lifecycle.entry(lod1_mesh, ResourceKind::Mesh).is_none());
        assert!(lifecycle.entry(lod0_mesh, ResourceKind::Mesh).is_none());
        assert_eq!(
            world
                .ecs
                .resource::<WorldStreamingState>()
                .box_status(SectionId(1)),
            Some(StreamingBoxStatus::Unloaded)
        );

        // 200m with LOD2 GpuReady: atomic flip Proxy(false) -> Building LOD2(true).
        set_cam_distance(&mut world, 200.0);
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: lod2_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 128_000,
        });
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        let bldg_e = world.entity_for_source_id(SectionId(2), 1).unwrap();
        assert_eq!(
            world.ecs.get::<Visibility>(proxy_e),
            Some(&Visibility(false))
        );
        assert_eq!(world.ecs.get::<Visibility>(bldg_e), Some(&Visibility(true)));
        assert_eq!(
            world.ecs.get::<LodCutNode>(bldg_e).unwrap().active_lod,
            Some(2)
        );

        // 50m -> 35m: 64m box mounts; LOD0 preloads and becomes active once GpuReady.
        set_cam_distance(&mut world, 50.0);
        store.upsert_section(sec64_uid, Arc::new(sec64));
        step_streaming_buckets(&mut world, &store, &mut lifecycle);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert!(lifecycle.entry(lod0_mesh, ResourceKind::Mesh).is_some());
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: lod1_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 256_000,
        });
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: lod0_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 512_000,
        });
        set_cam_distance(&mut world, 35.0);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(
            world.ecs.get::<LodCutNode>(bldg_e).unwrap().active_lod,
            Some(0)
        );

        // 120m retreat: Building stays on LOD2, while LOD0 & LOD1 leases release and evict after TTL!
        set_cam_distance(&mut world, 120.0);
        lifecycle.set_frame(10);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(
            world.ecs.get::<LodCutNode>(bldg_e).unwrap().active_lod,
            Some(2)
        );
        assert_eq!(
            lifecycle
                .entry(lod0_mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count,
            0
        );
        assert_eq!(
            lifecycle
                .entry(lod1_mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count,
            0
        );
        assert!(
            lifecycle
                .entry(lod2_mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count
                > 0
        );
        let evicted = lifecycle.pump_evictions(20);
        assert!(evicted.contains(&(lod0_mesh, ResourceKind::Mesh)));
        assert!(evicted.contains(&(lod1_mesh, ResourceKind::Mesh)));
        assert!(!evicted.contains(&(lod2_mesh, ResourceKind::Mesh)));

        // 320m retreat: Proxy returns atomically, 256m box unmounts cleanly with zero RenderScene residue!
        let mut rscene = RenderScene::new(WorldId(1));
        rscene
            .apply_delta(extract_world_delta(&mut world, &store))
            .unwrap();
        assert!(rscene.transforms.contains_key(&bldg_e));

        set_cam_distance(&mut world, 320.0);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        let out = step_streaming_buckets(&mut world, &store, &mut lifecycle);
        assert!(out.sections_unmounted.contains(&SectionId(2)));
        assert_eq!(world.ecs.get::<Visibility>(proxy_e), Some(&Visibility(true)));
        rscene
            .apply_delta(extract_world_delta(&mut world, &store))
            .unwrap();
        assert!(!rscene.transforms.contains_key(&bldg_e));
    }

    #[test]
    fn delayed_async_load_boundary_jitter_and_proxy_eviction_have_zero_hole_or_flicker() {
        let (mut world, store, mut lifecycle, _sec64, sec256, sec1024, meshes) =
            make_world_fixture();
        let [_prop_mesh, _lod0, _lod1, lod2_mesh, proxy_mesh] = meshes;
        let sec256_uid = AssetUid::deterministic("stream.t", "sec256");
        let sec1024_uid = AssetUid::deterministic("stream.t", "sec1024");

        store.upsert_section(sec1024_uid, Arc::new(sec1024));
        store.upsert_section(sec256_uid, Arc::new(sec256));

        // Mount proxy and mark GpuReady.
        set_cam_distance(&mut world, 500.0);
        step_streaming_buckets(&mut world, &store, &mut lifecycle);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: proxy_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 32_000,
        });
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);

        // Move inside enter_threshold (190m) while LOD2 has 30 frames (~500ms) async delay.
        set_cam_distance(&mut world, 190.0);
        step_streaming_buckets(&mut world, &store, &mut lifecycle);
        let proxy_e = world.entity_for_source_id(SectionId(3), 1).unwrap();
        let bldg_e = world.entity_for_source_id(SectionId(2), 1).unwrap();

        for frame in 1..=30u64 {
            lifecycle.set_frame(frame);
            step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
            let p_vis = world.ecs.get::<Visibility>(proxy_e).unwrap().0;
            let b_vis = world.ecs.get::<Visibility>(bldg_e).unwrap().0;
            assert!(
                p_vis && !b_vis,
                "frame {frame}: proxy must hold until LOD2 GpuReady"
            );
        }

        // Frame 31: LOD2 hits GpuReady -> same-frame atomic swap (no hole, no double draw).
        lifecycle.set_frame(31);
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: lod2_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 128_000,
        });
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert!(!world.ecs.get::<Visibility>(proxy_e).unwrap().0);
        assert!(world.ecs.get::<Visibility>(bldg_e).unwrap().0);

        // Boundary jitter between 198m and 219m (within [200, 220] hysteresis band): ZERO flicker!
        for (i, dist) in [202.0, 199.0, 215.0, 205.0, 219.0, 198.0]
            .into_iter()
            .enumerate()
        {
            lifecycle.set_frame(32 + i as u64);
            set_cam_distance(&mut world, dist);
            step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
            let p_vis = world.ecs.get::<Visibility>(proxy_e).unwrap().0;
            let b_vis = world.ecs.get::<Visibility>(bldg_e).unwrap().0;
            assert!(
                !p_vis && b_vis,
                "jitter at {dist}m must not flicker back to proxy"
            );
        }

        // Simulate coarse Proxy being evicted from GPU cache under VRAM pressure while split:
        // GpuResourceCache reports Evicted, clearing GpuReady status on proxy_mesh!
        lifecycle.on_gpu_event(GpuResidencyEvent::Evicted {
            uid: proxy_mesh,
            kind: ResourceKind::Mesh,
        });

        // Now retreat to 300m (> exit_threshold 220m and > unload_range 264m):
        // Because Proxy is not GpuReady, building MUST stay visible and 256m box MUST NOT unmount!
        set_cam_distance(&mut world, 300.0);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        let out = step_streaming_buckets(&mut world, &store, &mut lifecycle);
        assert!(
            out.sections_unmounted.is_empty(),
            "must hold detail box while proxy reloads"
        );
        assert!(world.ecs.get::<Visibility>(bldg_e).unwrap().0);
        assert!(!world.ecs.get::<Visibility>(proxy_e).unwrap().0);
        assert!(
            world
                .ecs
                .resource::<GroupResidencyTable>()
                .get(10)
                .unwrap()
                .wants_proxy_reload
        );

        // Proxy finishes reload -> atomic swap back to Proxy, then 256m box safely unmounts!
        let actions = lifecycle.drain_actions();
        assert!(actions.iter().any(|a| matches!(
            a,
            crate::scene::LifecycleAction::RequestLoad { uid, kind: ResourceKind::Mesh, .. }
                if *uid == proxy_mesh
        )));
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: proxy_mesh,
            kind: ResourceKind::Mesh,
            version: 2,
            vram_bytes: 32_000,
        });
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        let out = step_streaming_buckets(&mut world, &store, &mut lifecycle);
        assert!(world.ecs.get::<Visibility>(proxy_e).unwrap().0);
        assert!(out.sections_unmounted.contains(&SectionId(2)));
    }

    #[test]
    fn hidden_auto_entity_skips_heavy_leases_until_visible_and_load_scene_reclaims_old_assets() {
        let mut app = Application::default();
        let hidden_mesh = AssetUid::deterministic("stream.vis", "hidden_codex");
        let always_mesh = AssetUid::deterministic("stream.vis", "always_hero");
        let scene_a_mesh = AssetUid::deterministic("stream.vis", "scene_a_prop");
        let shared_mesh = AssetUid::deterministic("stream.vis", "shared_cross_map");

        let fallback = Arc::new(crate::scene::assets::fallback_cube_mesh());
        for u in [hidden_mesh, always_mesh, scene_a_mesh, shared_mesh] {
            app.assets.upsert_mesh(u, Arc::clone(&fallback));
        }

        let mut hidden_rec = RenderBundle {
            id: 1,
            parent: None,
            name: "HiddenCodex".into(),
            transform: Transform::default(),
            visible: false,
            mesh_renderer: Some(MeshRendererData {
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
            name: "AlwaysHero".into(),
            transform: Transform::default(),
            visible: false,
            mesh_renderer: Some(MeshRendererData {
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
            name: "SceneAProp".into(),
            transform: Transform::default(),
            visible: true,
            mesh_renderer: Some(MeshRendererData {
                mesh: scene_a_mesh,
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

        let scene_a = SceneAsset {
            name: "SceneA".into(),
            entities: vec![hidden_rec, always_rec, visible_rec],
            ..Default::default()
        };

        // Preload a cross-map AssetGroup that MUST survive scene transition.
        app.lifecycle.preload_group(
            "cross_map",
            &[(shared_mesh, ResourceKind::Mesh)],
            PRIORITY_HIGH,
            true,
        );
        app.load_scene_asset(&scene_a, 640, 480).unwrap();
        app.frame(0.016).unwrap();

        // Hidden Auto entity acquired ZERO leases; AlwaysResident & Visible acquired leases!
        assert!(app.lifecycle.entry(hidden_mesh, ResourceKind::Mesh).is_none());
        assert_eq!(
            app.lifecycle
                .entry(always_mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count,
            1
        );
        assert_eq!(
            app.lifecycle
                .entry(scene_a_mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count,
            1
        );

        // Toggle HiddenCodex visible -> acquires lease on next frame!
        let hidden_e = app.worlds[&WorldId(1)].source_id_to_entity[&1];
        app.worlds
            .get_mut(&WorldId(1))
            .unwrap()
            .ecs
            .get_mut::<Visibility>(hidden_e)
            .unwrap()
            .0 = true;
        app.frame(0.016).unwrap();
        assert_eq!(
            app.lifecycle
                .entry(hidden_mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count,
            1
        );

        // Switch to empty SceneB -> immediate zero-ref reclamation evicts SceneA assets from CPU
        // and queues GPU eviction, while preserving cross_map group!
        app.load_scene_asset(&SceneAsset::default(), 640, 480)
            .unwrap();
        assert!(!app.assets.is_resident(ResourceKind::Mesh, scene_a_mesh));
        assert!(!app.assets.is_resident(ResourceKind::Mesh, hidden_mesh));
        assert!(!app.assets.is_resident(ResourceKind::Mesh, always_mesh));
        assert!(app.assets.is_resident(ResourceKind::Mesh, shared_mesh));
        let gpu_evictions = app.drain_gpu_evictions();
        assert!(gpu_evictions.contains(&(scene_a_mesh, ResourceKind::Mesh)));
    }
}
