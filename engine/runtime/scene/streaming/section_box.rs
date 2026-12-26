//! Stage 2 Section Box runtime state & mount/unmount scheduler (`WorldStreamingState`).
//!
//! Runtime streaming operates uniformly on `Persistent Section` (`SectionId(0)`) and generic
//! `SectionBoxDesc` entries (supporting `always_loaded`, manual pins, DataLayers, and hysteresis
//! distance loading) with zero `SubLevel` runtime coupling.

use super::lod_cut::{GroupResidencyTable, LodCutNode};
use crate::ecs::{Component, Resource};
use crate::fileloader::{
    uid::{AssetUid, ResourceKind},
    world_format::{SectionBoxDesc, SectionId, WorldManifest},
};
use crate::foundation::TargetId;
use crate::residency::{AssetLease, AssetLifecycleManager};
use crate::scene::{AssetStore, Camera, LocalTransform, World, WorldTransform};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Priority tiers for `AssetLifecycleManager` requests (lower value = higher priority).
pub const PRIORITY_CRITICAL: u8 = 0;
pub const PRIORITY_HIGH: u8 = 1;
pub const PRIORITY_NORMAL: u8 = 2;
pub const PRIORITY_LOW: u8 = 3;

/// Marks which streaming section owns an entity inside a persistent `World`.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SectionMembership(pub SectionId);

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

/// Lifecycle state of one streamable `Section Box`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionBoxStatus {
    Unloaded,
    LoadingSection,
    Stage2Loaded,
    Active,
    Pinned,
}

#[derive(Clone, Debug)]
pub struct SectionBoxRuntime {
    pub desc: SectionBoxDesc,
    pub status: SectionBoxStatus,
    pub manual_pin_count: u16,
    pub force_unloaded: bool,
    pub last_distance: f32,
    pub section_lease: Option<AssetLease>,
}

/// Per-world ECS resource owning Stage 1 manifest state, DataLayer toggles, manual pins,
/// and per-`SectionBox` Stage 2 residency status.
#[derive(Resource, Clone, Debug)]
pub struct WorldStreamingState {
    pub manifest: WorldManifest,
    pub camera_streaming_enabled: bool,
    pub load_all_override: bool,
    pub global_radius_scale: f32,
    pub active_data_layers: HashSet<u16>,
    pub data_layer_name_to_id: HashMap<String, u16>,
    pub boxes: Vec<SectionBoxRuntime>,
    pub section_to_box_index: HashMap<SectionId, usize>,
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
            boxes.push(SectionBoxRuntime {
                desc: desc.clone(),
                status: SectionBoxStatus::Unloaded,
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

/// Stage 2 ECS system: evaluates active `StreamingSource`s against `SectionBoxDesc`s
/// (`always_loaded`, manual pins, `load_all_override`, `DataLayer`s, and hysteresis ranges)
/// to request/mount/unmount `SectionAsset`s.
pub fn step_section_boxes(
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

    // Inspect which proxy sections are urgently needed for collapse reload, and which mounted
    // sections hold fine replacement children inside a split group.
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

        for (idx, b) in state.boxes.iter_mut().enumerate() {
            let is_pinned = b.manual_pin_count > 0;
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
                        || (data_layer_ok
                            && (b.desc.always_loaded
                                || (cam_enabled && dist <= b.desc.load_range)))));
            let want_unload = !needed_for_proxy_reload
                && (b.force_unloaded
                    || (!is_pinned
                        && !load_all
                        && (!data_layer_ok
                            || (!b.desc.always_loaded
                                && cam_enabled
                                && dist > b.desc.unload_range))));

            match b.status {
                SectionBoxStatus::Unloaded => {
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
                            b.status = SectionBoxStatus::LoadingSection;
                            output
                                .sections_to_request
                                .push((b.desc.section_id, b.desc.section_uid));
                        }
                    }
                }
                SectionBoxStatus::LoadingSection => {
                    if want_unload {
                        if let Some(lease) = b.section_lease.take() {
                            lifecycle.release_lease(lease);
                        }
                        b.status = SectionBoxStatus::Unloaded;
                        output
                            .sections_to_cancel
                            .push((b.desc.section_id, b.desc.section_uid));
                    } else if store.section_by_uid(b.desc.section_uid).is_some() {
                        to_mount.push((idx, b.desc.section_id, b.desc.section_uid, is_pinned));
                    }
                }
                SectionBoxStatus::Stage2Loaded
                | SectionBoxStatus::Active
                | SectionBoxStatus::Pinned => {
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
                        b.status = SectionBoxStatus::Pinned;
                    } else if b.status == SectionBoxStatus::Pinned {
                        b.status = SectionBoxStatus::Active;
                    }
                }
            }
        }
    }

    // Apply Stage 2 mounts (zero eager heavy Mesh/Texture fetches).
    for (idx, section_id, section_uid, is_pinned) in to_mount {
        if let Some((_, section)) = store.section_by_uid(section_uid)
            && world.mount_section(&section, store, target).is_ok()
        {
            if let Some(mut state) = world.ecs.get_resource_mut::<WorldStreamingState>()
                && let Some(b) = state.boxes.get_mut(idx)
            {
                b.status = if is_pinned {
                    SectionBoxStatus::Pinned
                } else {
                    SectionBoxStatus::Stage2Loaded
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
            b.status = SectionBoxStatus::Unloaded;
        }
        output.sections_unmounted.push(section_id);
    }

    // Sync DataLayer activation & manual pin counts into GroupResidencyTable.
    // Propagate pin counts up ancestor HLOD groups so pinning a fine SectionBox causes
    // all covering HLOD levels (HLOD1 -> HLOD0) to yield atomically once children are ready.
    let mut direct_group_pins: HashMap<u32, u16> = HashMap::new();
    if !pinned_sections.is_empty() {
        for (sec, node) in world
            .ecs
            .query::<(&SectionMembership, &LodCutNode)>()
            .iter(&world.ecs)
        {
            if pinned_sections.contains(&sec.0)
                && let Some(gid) = node.parent_group_id
            {
                let entry = direct_group_pins.entry(gid).or_insert(0);
                *entry = entry.saturating_add(1);
            }
        }
    }
    if let Some(mut table) = world.ecs.get_resource_mut::<GroupResidencyTable>() {
        table.sync_data_layers(&active_layers_snapshot);
        let parent_links: HashMap<u32, Option<u32>> = table
            .states
            .iter()
            .map(|g| (g.group_id, g.parent_group_id))
            .collect();
        let mut propagated_pins: HashMap<u32, u16> = HashMap::new();
        for (&gid, &count) in &direct_group_pins {
            let mut cursor = Some(gid);
            let mut visited = HashSet::new();
            while let Some(cur) = cursor {
                if !visited.insert(cur) {
                    break;
                }
                let entry = propagated_pins.entry(cur).or_insert(0);
                *entry = entry.saturating_add(count);
                cursor = parent_links.get(&cur).copied().flatten();
            }
        }
        for g in &mut table.states {
            g.manual_pin_count = propagated_pins.get(&g.group_id).copied().unwrap_or(0);
        }
    }

    output
}
