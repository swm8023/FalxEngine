//! Stage 3 unified flat LOD / multi-level HLOD residency & atomic zero-flicker cut system.
//!
//! Every `falx.lod` entity (single-LOD, multi-tier LOD, HLOD0, HLOD1, ...) shares one uniform
//! `LodCutNode` representation and a flat O(1) parent-gated `GroupResidencyTable`.

use super::section_box::{
    PRIORITY_CRITICAL, PRIORITY_HIGH, PRIORITY_LOW, PRIORITY_NORMAL, SectionBoxStatus,
    SectionMembership, WorldStreamingState,
};
use super::{
    DataLayerMembership, LevelActivity, SourceActivity,
    section_box::{SourceList, StreamingSources},
};
use crate::ecs::{
    Commands, Component, DetectChanges, Entity, IntoScheduleConfigs, Mut, Query, Ref,
    RemovedComponents, Res, ResMut, Resource, Schedule, With, Without,
};
use crate::fileloader::{
    cooked::{DEFAULT_RENDER_LAYER_MASK, Lightmap, MaterialOverride},
    uid::{AssetUid, ResourceKind},
    world_format::{GroupDesc, LodMetric, SectionId, WorldManifest},
};
use crate::foundation::collections::HashMap;
use crate::foundation::hash::{DefaultHasher, FixedHasher};
use crate::foundation::math::Vec3;
use crate::render::skinning::SkinPose;
use crate::residency::{AssetLease, AssetLifecycleManager, AssetLoadMode};
use crate::scene::{
    AssetStore, AuthoredMaterialOverrides, Camera, FrameView, MeshRenderer, Visibility, World,
    WorldTransform, assets::BindingCursor, components::MeshRendererSpec,
};
use smallvec::SmallVec;
use std::collections::HashSet;
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::{Arc, Weak};

mod binding;
mod commit;
mod filter;
mod removal;
pub mod rules;
mod selection;
use filter::{LodWindow, MeshChanges, MeshKeys};

pub(crate) use binding::material_demand;
pub(crate) use commit::commit_bindings;
pub(crate) use removal::release_pending;
pub(crate) use selection::{mesh_demand, select_lod};

/// A world's requested render layers. The preparation system uses their union,
/// while each culling pass consumes only its own mask. Zero disables a view.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderViewLayers {
    pub primary: u32,
    pub shadow: u32,
    pub reflection: u32,
}

impl Default for RenderViewLayers {
    fn default() -> Self {
        Self {
            primary: u32::MAX,
            shadow: u32::MAX,
            reflection: u32::MAX,
        }
    }
}

impl RenderViewLayers {
    pub fn for_world(world: &World) -> Self {
        world
            .ecs
            .get_resource::<Self>()
            .copied()
            .unwrap_or_default()
    }

    fn color(self, layers: u32) -> bool {
        layers & (self.primary | self.reflection) != 0
    }

    fn draws(self, layers: u32, casts_shadow: bool) -> bool {
        self.color(layers) || (casts_shadow && layers & self.shadow != 0)
    }
}

/// Active heavy asset leases held by a non-LOD `MeshRenderer` entity (driven by `AssetLoadMode` & `Visibility`).
#[derive(Component, Clone, Debug, Default)]
#[component(on_remove = removal::fixed_removed)]
pub struct EntityAssetLeases {
    pub leases: Vec<AssetLease>,
}

/// Rendering defaults for procedural proxy tiers without an authored mesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshRenderFlags {
    pub cast_shadow: bool,
    pub receive_shadow: bool,
    pub lightmap: Option<Lightmap>,
    pub reflection_plane: Option<[f32; 4]>,
    pub render_layer_mask: u32,
}

impl Default for MeshRenderFlags {
    fn default() -> Self {
        Self {
            cast_shadow: true,
            receive_shadow: true,
            lightmap: None,
            reflection_plane: None,
            render_layer_mask: DEFAULT_RENDER_LAYER_MASK,
        }
    }
}

impl MeshRenderFlags {
    pub fn from_spec(mr: Option<&MeshRendererSpec>) -> Self {
        match mr {
            Some(mr) => Self {
                cast_shadow: mr.cast_shadow,
                receive_shadow: mr.receive_shadow,
                lightmap: mr.lightmap,
                reflection_plane: mr.reflection_plane,
                render_layer_mask: mr.render_layer_mask,
            },
            None => Self::default(),
        }
    }
}

/// Runtime descriptor for one LOD tier inside a unified `LodCutNode`.
#[derive(Clone, Debug, PartialEq)]
pub struct LodTierRef {
    pub mesh: AssetUid,
    pub materials: Box<[Option<AssetUid>]>,
    /// Resolve inherited slots against the current renderer, including gameplay edits.
    pub use_renderer_mesh: bool,
    pub use_renderer_materials: bool,
    /// Active enter threshold: upper distance bound (`Distance`) or lower screen size (`ScreenSize`).
    pub enter_threshold: f32,
    /// Hysteresis exit threshold: `>= enter_threshold` (`Distance`) or `<= enter_threshold` (`ScreenSize`).
    pub exit_threshold: f32,
    /// Preload margin beyond `enter_threshold`.
    pub preload_margin: f32,
}

/// Unified flat ECS node shared identically by single-mesh `falx.lod`, multi-LOD entities,
/// intermediate HLOD0 clusters, and coarse HLOD1+ clusters.
///
/// An intermediate HLOD0 entity may carry BOTH `represents_group = Some(G0)` AND
/// `parent_group_id = Some(G1)` simultaneously.
#[derive(Component, Clone, Debug)]
#[component(on_remove = removal::lod_removed)]
#[require(LodWindow, rules::EffectiveLod)]
// Keep the fields read on every camera move together, ahead of the tier
// descriptors and inline lease storage. No second copy of the bounds is needed.
#[repr(C)]
pub struct LodCutNode {
    pub own_center: Vec3,
    pub own_radius: f32,
    /// Optional parent HLOD group ID that this entity replaces when split (`falx.lod.parent_group`).
    pub parent_group_id: Option<u32>,
    /// Optional coarse HLOD group ID that this entity represents (`falx.lod.represents_group`).
    pub represents_group: Option<u32>,
    pub metric: LodMetric,
    pub use_live_transform: bool,
    pub entry_lod: u8,
    /// The selected display tier. Adjacent prefetch and an outgoing binding are separate.
    pub target_lod: Option<u8>,
    /// Currently displayed LOD tier index (`None` when hidden/cut-off or not yet `GpuReady`).
    pub active_lod: Option<u8>,
    pub reported_ready_as_child: bool,
    pub reported_ready_as_proxy: bool,
    pub max_range: f32,
    pub tiers: Arc<[LodTierRef]>,
    /// Per-tier active leases so close `LOD0` can be released and evicted early while coarser tiers remain resident.
    pub leased_lods: SmallVec<[(u8, Vec<AssetLease>); 2]>,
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

/// One flat O(1) entry in `GroupResidencyTable` coordinating atomic swaps between a coarse HLOD
/// representative and its replacement children (which may themselves be finer HLOD representatives).
#[derive(Clone, Debug, PartialEq)]
pub struct GroupResidencyState {
    pub group_id: u32,
    pub parent_group_id: Option<u32>,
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
            parent_group_id: desc.parent_group_id,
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
    /// - Exiting detail requires this group's HLOD representative (`self_ready`) to be `GpuReady`;
    ///   if evicted, holds `is_split = true` and flags `wants_proxy_reload = true`.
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
                    self.wants_proxy_reload = true;
                }
            } else {
                self.wants_proxy_reload = false;
            }
        }
        self.is_split
    }
}

/// Flat array of replacement-group residency states indexed in O(1) by `group_id`,
/// with precomputed top-down `eval_order` (parents before children) for multi-level HLOD chains.
#[derive(Resource, Clone, Debug, Default)]
pub struct GroupResidencyTable {
    pub states: Vec<GroupResidencyState>,
    id_to_index: HashMap<u32, usize>,
    eval_order: Vec<usize>,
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
        let eval_order = compute_top_down_order(&states, &id_to_index);
        Self {
            states,
            id_to_index,
            eval_order,
        }
    }

    /// Rebuild the topology after a Level has joined or left this world.
    pub(super) fn reindex(&mut self) {
        self.id_to_index = self
            .states
            .iter()
            .enumerate()
            .map(|(i, g)| (g.group_id, i))
            .collect();
        self.eval_order = compute_top_down_order(&self.states, &self.id_to_index);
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

    pub fn eval_order(&self) -> &[usize] {
        &self.eval_order
    }
}

fn compute_top_down_order(
    states: &[GroupResidencyState],
    id_to_index: &HashMap<u32, usize>,
) -> Vec<usize> {
    let mut visited = vec![false; states.len()];
    let mut order = Vec::with_capacity(states.len());

    fn visit(
        idx: usize,
        states: &[GroupResidencyState],
        id_to_index: &HashMap<u32, usize>,
        visited: &mut [bool],
        visiting: &mut HashSet<usize>,
        order: &mut Vec<usize>,
    ) {
        if visited[idx] || !visiting.insert(idx) {
            return;
        }
        if let Some(pgid) = states[idx].parent_group_id
            && let Some(&pidx) = id_to_index.get(&pgid)
        {
            visit(pidx, states, id_to_index, visited, visiting, order);
        }
        visiting.remove(&idx);
        visited[idx] = true;
        order.push(idx);
    }

    for idx in 0..states.len() {
        let mut visiting = HashSet::new();
        visit(
            idx,
            states,
            id_to_index,
            &mut visited,
            &mut visiting,
            &mut order,
        );
    }
    order
}

#[inline]
fn compute_metric_value(
    metric: LodMetric,
    sources: &[([f32; 3], f32)],
    tan_half_fov: f32,
    center: Vec3,
    radius: f32,
) -> f32 {
    let dist = match sources {
        [(p, 1.0)] => Vec3::from_array(*p).distance(center).min(f32::INFINITY),
        _ => sources
            .iter()
            .map(|&(p, scale)| Vec3::from_array(p).distance(center) / scale)
            .fold(f32::INFINITY, f32::min),
    };
    match metric {
        LodMetric::Distance => dist,
        LodMetric::ScreenSize => {
            let r = radius.max(0.01);
            r / (dist.max(0.001) * tan_half_fov)
        }
    }
}

/// Per-instance gameplay choices. No asset leases are acquired by writing this component.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct InstanceMaterialOverrides(pub Vec<MaterialOverride>);

type AssetKey = (AssetUid, ResourceKind);

/// One immutable result drives demand, readiness, and extraction. A missing
/// binding represents the first load, during which the renderer stays hidden.
#[derive(Component, Clone, Default, Debug, PartialEq)]
pub struct MeshBinding(
    Option<Arc<PreparedMesh>>,
    pub(crate) Option<crate::render::skinning::SkinPose>,
);

impl MeshBinding {
    /// Mesh actually committed for display, including a retained fallback.
    pub fn mesh_uid(&self) -> Option<AssetUid> {
        self.0.as_ref().map(|b| b.mesh)
    }

    pub fn is_visible(&self) -> bool {
        self.0.is_some()
    }

    pub fn apply(&self, renderer: &mut MeshRenderer, store: &AssetStore) -> bool {
        let Some(binding) = &self.0 else {
            return false;
        };
        renderer.mesh = store.mesh_handle(binding.mesh);
        renderer.materials.clear();
        renderer.materials.extend(
            binding
                .materials
                .iter()
                .map(|m| m.map(|id| store.material_handle(id))),
        );
        renderer.lightmap = binding.lightmap.as_deref().copied();
        true
    }
}

#[derive(Debug)]
struct PreparedMesh {
    mesh: AssetUid,
    positional: Box<[Option<AssetUid>]>,
    authored: Option<Arc<[MaterialOverride]>>,
    gameplay: Box<[MaterialOverride]>,
    lod: u8,
    materials: Vec<Option<AssetUid>>,
    lightmap: Option<Box<Lightmap>>,
    assets: Vec<AssetKey>,
    // One version per mesh/material dependency in declaration order. Version
    // zero denotes an absent payload, including an outstanding first load.
    versions: SmallVec<[u64; 2]>,
}

// Positional overrides and asset versions invalidate dependency resolution.
// Only the effective binding should invalidate render extraction, so a
// parameter-only hot swap can continue using its existing handles.
impl PartialEq for PreparedMesh {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
            || (self.mesh == other.mesh
                && self.materials == other.materials
                && self.lightmap == other.lightmap
                && self.assets == other.assets)
    }
}

type PreparedTiers = SmallVec<[(u8, Arc<PreparedMesh>); 2]>;

/// Scope the cache to the entity. While its replacement is pending, MeshBinding
/// independently keeps the outgoing mesh, materials and skeleton together.
/// Install the empty binding in the same archetype transition as its cache.
#[derive(Component)]
#[require(MeshBinding)]
pub(crate) struct CachedBindings {
    tiers: PreparedTiers,
    meshes: MeshKeys,
}

/// Counts actual work, including scans that find no change. Cleared at selection.
#[derive(Resource, Copy, Clone, Debug, Default)]
pub struct BindingStats {
    pub full_refresh: bool,
    /// Eligible nodes, including those inspected through tick columns only.
    pub lod_scanned: usize,
    /// Rows visited by the selection loop after stationary filtering.
    pub lod_visited: usize,
    pub lod_selected: usize,
    pub lod_reused: usize,
    /// Both the previous and next targets exist and refer to different tiers.
    pub lod_switches: usize,
    pub mesh_scanned: usize,
    pub mesh_changed: usize,
    pub materials_rebuilt: usize,
    pub bindings_committed: usize,
    pub leases_acquired: usize,
    pub leases_released: usize,
}

#[derive(Clone, Copy)]
enum TierReuse {
    None,
    All,
    UnchangedMeshes,
}

struct Job {
    entity: Entity,
    retargeted: bool,
    visible: bool,
    manual: bool,
    reuse_tiers: TierReuse,
    forced_entry: bool,
    metric: f32,
    desired: SmallVec<[(u8, u8); 4]>,
    meshes: SmallVec<[AssetUid; 2]>,
    tiers: PreparedTiers,
    checked: Option<(u64, bool)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Invalidation {
    Ready,
    Payload,
}

/// Reused frame worklist. Weak interning lets the last user retire its graph,
/// including when a whole cell is despawned before the next selection.
#[derive(Resource, Default)]
pub(crate) struct BindingWork {
    pub(super) targets: super::demand::TargetChanges,
    last_commit: Option<crate::ecs::Tick>,
    detached: removal::Detached,
    jobs: Vec<Job>,
    split_groups: Vec<u32>,
    next_split: Vec<u32>,
    members: filter::GroupMembers,
    switched: crate::foundation::collections::HashSet<u32>,
    scheduled: crate::ecs::entity::EntityHashSet,
    sources: SourceList,
    camera: Option<Entity>,
    tan_half_fov: f32,
    views: RenderViewLayers,
    layers: Option<HashSet<u16>>,
    has_groups: bool,
    groups_dirty: bool,
    generations: BindingCursor,
    readiness: u64,
    refresh: bool,
    changed_assets: HashMap<AssetKey, Invalidation>,
    changed_inputs: filter::ChangedInputs,
    only_mesh_changes: bool,
    mesh_changes: MeshChanges,
    retirements: usize,
    removed: HashSet<Entity>,
    graphs: HashMap<u64, (Weak<PreparedMesh>, u64, u64)>,
    slot_sets: HashMap<u64, Weak<[MaterialOverride]>>,
    tier_sets: HashMap<u64, Weak<[LodTierRef]>>,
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

    if let Some(cur) = node.active_lod.map(|v| v as usize)
        && raw_best > cur
        && let Some(cur_tier) = node.tiers.get(cur)
        && is_within_exit(node.metric, metric_val, cur_tier)
    {
        return Some(cur);
    }
    Some(raw_best)
}

#[derive(Resource)]
struct StandaloneBindings(Schedule);

impl Default for StandaloneBindings {
    fn default() -> Self {
        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                rules::apply_lod_rules,
                select_lod,
                mesh_demand,
                material_demand,
                commit_bindings,
            )
                .chain(),
        );
        Self(schedule)
    }
}

/// Standalone Worlds use the same binding systems and retain their change ticks.
pub fn step_lod_residency_and_cut(
    world: &mut World,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) {
    let standalone = !world.ecs.contains_resource::<StreamingSources>();
    if standalone {
        let sources = super::section_box::collect_streaming_sources(world);
        world.ecs.insert_resource(StreamingSources(sources));
    }
    let ecs = &mut world.ecs;
    ecs.init_resource::<rules::LodRuleTable>();
    ecs.init_resource::<BindingWork>();
    ecs.resource_mut::<BindingWork>().camera = world.views.first().map(|v| v.main_camera);
    ecs.init_resource::<BindingStats>();
    ecs.init_resource::<StandaloneBindings>();
    let saved_store = ecs.remove_resource::<AssetStore>();
    let saved_mgr = ecs.remove_resource::<AssetLifecycleManager>();
    ecs.insert_resource(store.clone());
    ecs.insert_resource(std::mem::take(lifecycle));
    ecs.resource_scope::<StandaloneBindings, _>(|ecs, mut systems| systems.0.run(ecs));
    *lifecycle = ecs.remove_resource::<AssetLifecycleManager>().unwrap();
    ecs.remove_resource::<AssetStore>();
    if let Some(previous) = saved_mgr {
        ecs.insert_resource(previous);
    }
    if let Some(previous) = saved_store {
        ecs.insert_resource(previous);
    }
    if standalone {
        ecs.remove_resource::<StreamingSources>();
    }
}

#[cfg(test)]
use binding::BindingInputs;
#[cfg(test)]
mod mesh_bindings {
    use super::*;
    use crate::ecs::prelude::DetectChanges;
    use crate::residency::GpuResidencyEvent;
    use crate::scene::assets::fallback_cube_mesh;
    use std::sync::Arc;

    #[test]
    fn default_material_controls_handoff_and_unused_slots_are_not_requested() {
        let store = AssetStore::default();
        let model = AssetUid::deterministic("mesh", "tower");
        let wall = AssetUid::deterministic("material", "wall");
        let missing = AssetUid::deterministic("material", "absent-slot");
        let mut mesh = fallback_cube_mesh();
        mesh.submeshes[0].default_material = Some(wall);
        store.upsert_mesh(model, Arc::new(mesh));
        let mut lifecycle = AssetLifecycleManager::default();
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: model,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 1024,
        });
        let mut tier = LodTierRef {
            mesh: model,
            materials: Box::default(),
            use_renderer_mesh: false,
            use_renderer_materials: false,
            enter_threshold: 100.,
            exit_threshold: 110.,
            preload_margin: 10.,
        };
        let inputs = BindingInputs::default();
        assert!(
            !inputs
                .resolve(&store, tier.mesh, &tier.materials, 0, None)
                .ready(&lifecycle),
            "geometry alone cannot replace a working binding"
        );
        tier.materials = vec![None, Some(missing)].into();
        let assets = inputs
            .resolve(&store, tier.mesh, &tier.materials, 0, None)
            .assets;
        assert!(assets.contains(&(wall, ResourceKind::Material)));
        assert!(!assets.contains(&(missing, ResourceKind::Material)));
    }

    fn material(name: &str) -> AssetUid {
        AssetUid::deterministic("material", name)
    }

    fn assignment(slot: &str, name: &str, lod: Option<u8>) -> MaterialOverride {
        MaterialOverride {
            slot: slot.into(),
            material: material(name),
            lod,
        }
    }

    #[test]
    fn stable_bindings_follow_group_cut_and_reindexed_membership() {
        let mut world = World::new(crate::foundation::WorldId(908));
        let store = AssetStore::default();
        let mut mgr = AssetLifecycleManager::default();
        let mut table = GroupResidencyTable::default();
        table.states.push(GroupResidencyState::from_desc(
            &GroupDesc {
                group_id: 7,
                parent_group_id: None,
                center: [0.; 3],
                radius: 1.,
                metric: LodMetric::Distance,
                enter_threshold: 10.,
                exit_threshold: 12.,
                total_children: 1,
                proxy_section: None,
                data_layers: vec![],
            },
            &HashSet::new(),
        ));
        table.reindex();
        world.ecs.insert_resource(table);
        let node = |proxy: bool| LodCutNode {
            own_center: Vec3::ZERO,
            own_radius: 1.,
            use_live_transform: false,
            metric: LodMetric::Distance,
            max_range: 100.,
            parent_group_id: (!proxy).then_some(7),
            represents_group: proxy.then_some(7),
            entry_lod: 0,
            tiers: Arc::from([LodTierRef {
                mesh: crate::fileloader::uid::builtin_uids::cube_mesh(),
                materials: Box::default(),
                use_renderer_mesh: false,
                use_renderer_materials: false,
                enter_threshold: 100.,
                exit_threshold: 110.,
                preload_margin: 5.,
            }]),
            target_lod: None,
            active_lod: None,
            leased_lods: SmallVec::new(),
            reported_ready_as_child: false,
            reported_ready_as_proxy: false,
        };
        let proxy = world.ecs.spawn(node(true)).id();
        let child = world.ecs.spawn(node(false)).id();
        let mut frame = |world: &mut World, x: f32, split: bool| {
            world
                .ecs
                .insert_resource(StreamingSources(smallvec::smallvec![
                    ([80., 0., 0.], 1.),
                    ([x, 0., 0.], 2.)
                ]));
            step_lod_residency_and_cut(world, &store, &mut mgr);
            let visible = |e| world.ecs.get::<MeshBinding>(e).unwrap().is_visible();
            assert_eq!((visible(proxy), visible(child)), (!split, split));
        };
        frame(&mut world, 40., false);
        frame(&mut world, 40., false);
        frame(&mut world, 20., true);
        frame(&mut world, 24., true);
        frame(&mut world, 24.0_f32.next_up(), false);
        world
            .ecs
            .entity_mut(child)
            .remove::<LodCutNode>()
            .insert(node(false));
        frame(&mut world, 20., true);
        let members = world.ecs.resource::<BindingWork>().members.get(7);
        assert_eq!(members.len(), 2);
        assert!(members.contains(&child) && members.contains(&proxy));
    }

    #[test]
    fn stationary_view_tracks_live_motion_and_sparse_renderer_edits() {
        let mut world = World::new(crate::foundation::WorldId(909));
        let store = AssetStore::default();
        let mut mgr = AssetLifecycleManager::default();
        let mesh = crate::fileloader::uid::builtin_uids::cube_mesh();
        let renderer = MeshRenderer {
            mesh: store.mesh_handle(mesh),
            materials: vec![],
            lightmap: None,
            cast_shadow: true,
            receive_shadow: true,
            reflection_plane: None,
            render_layer_mask: 1,
        };
        world
            .ecs
            .insert_resource(StreamingSources(smallvec::smallvec![([0.; 3], 1.)]));
        let fixed: Vec<_> = (0..67)
            .map(|_| world.ecs.spawn((renderer.clone(), Visibility(true))).id())
            .collect();
        let moving = world
            .ecs
            .spawn((
                renderer,
                WorldTransform::default(),
                LodCutNode {
                    metric: LodMetric::Distance,
                    own_center: Vec3::ZERO,
                    own_radius: 1.,
                    use_live_transform: true,
                    max_range: 10.,
                    represents_group: None,
                    parent_group_id: None,
                    entry_lod: 0,
                    tiers: Arc::from([LodTierRef {
                        mesh,
                        materials: Box::default(),
                        use_renderer_mesh: false,
                        use_renderer_materials: false,
                        enter_threshold: 10.,
                        exit_threshold: 12.,
                        preload_margin: 0.,
                    }]),
                    target_lod: None,
                    active_lod: None,
                    leased_lods: SmallVec::new(),
                    reported_ready_as_child: false,
                    reported_ready_as_proxy: false,
                },
            ))
            .id();
        let mut step = |world: &mut World| {
            step_lod_residency_and_cut(world, &store, &mut mgr);
            *world.ecs.resource::<BindingStats>()
        };
        let visible = |world: &World, e| world.ecs.get::<MeshBinding>(e).unwrap().is_visible();
        step(&mut world);
        step(&mut world);
        let idle = step(&mut world);
        assert_eq!(
            (idle.lod_scanned, idle.lod_visited, idle.mesh_scanned),
            (1, 0, 0)
        );
        assert_eq!(idle.lod_selected, 0);
        assert!(visible(&world, moving));
        world
            .ecs
            .get_mut::<WorldTransform>(moving)
            .unwrap()
            .model
            .w_axis
            .x = 14.;
        world.ecs.get_mut::<Visibility>(fixed[65]).unwrap().0 = false;
        world
            .ecs
            .get_mut::<MeshRenderer>(fixed[65])
            .unwrap()
            .cast_shadow = false;
        let stats = step(&mut world);
        assert_eq!((stats.lod_selected, stats.mesh_scanned), (1, 1));
        assert!(!visible(&world, moving) && !visible(&world, fixed[65]));
        assert!(visible(&world, fixed[64]));
        world.ecs.entity_mut(fixed[65]).remove::<Visibility>();
        world
            .ecs
            .get_mut::<WorldTransform>(moving)
            .unwrap()
            .model
            .w_axis
            .x = 10.;
        step(&mut world);
        assert!(visible(&world, moving) && visible(&world, fixed[65]));
    }

    #[test]
    fn cooked_slots_survive_reorder_and_inherit_after_clearing() {
        let authored = [
            assignment("Body", "body", None),
            assignment("Body", "simple", Some(2)),
            assignment("Weapon", "gun", None),
        ];
        for (lod, slots, expected) in [
            (
                0,
                vec!["Body", "Armor", "Weapon", "Glass"],
                vec!["body", "Armor", "gun", "Glass"],
            ),
            (
                1,
                vec!["Armor", "Body", "Weapon"],
                vec!["Armor", "body", "gun"],
            ),
            (
                2,
                vec!["Body", "Weapon", "Body"],
                vec!["simple", "gun", "simple"],
            ),
        ] {
            let mut mesh = fallback_cube_mesh();
            let base = mesh.submeshes[0].clone();
            mesh.submeshes = slots
                .iter()
                .map(|&s| {
                    let mut sub = base.clone();
                    sub.name = "same display name".into();
                    sub.slot_id = s.into();
                    sub.default_material = Some(material(s));
                    sub
                })
                .collect();
            let decoded =
                crate::fileloader::cooked::MeshAsset::decode(&mesh.encode().unwrap()).unwrap();
            let mut gameplay = vec![
                assignment("Body", "dynamic", None),
                assignment("Body", "detail", Some(lod)),
            ];
            let i = slots.iter().position(|s| *s == "Body").unwrap();
            assert_eq!(
                decoded.resolved_materials(&[], &authored, &gameplay, lod)[i],
                Some(material("detail"))
            );
            gameplay.pop();
            assert_eq!(
                decoded.resolved_materials(&[], &authored, &gameplay, lod)[i],
                Some(material("dynamic"))
            );
            gameplay.clear();
            assert_eq!(
                decoded.resolved_materials(&[], &authored, &gameplay, lod),
                expected
                    .into_iter()
                    .map(|s| Some(material(s)))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn threshold_only_lod_uses_selected_mesh_and_reordered_shared_slots() {
        use crate::fileloader::{
            cooked::{ResolvedMaterialV2, SceneAsset},
            ecs_asset::Record,
        };
        use crate::foundation::{TargetId, ViewId, WorldId};
        use crate::scene::components::{DisplayName, Hierarchy, LodSpec, Pose, Visible};
        let store = AssetStore::default();
        let mut lifecycle = AssetLifecycleManager::default();
        let near = AssetUid::deterministic("mesh", "near");
        let far = AssetUid::deterministic("mesh", "far");
        let body = material("body");
        let prop = material("prop");
        for (id, slots) in [(near, ["Body", "Prop"]), (far, ["Prop", "Body"])] {
            let mut mesh = fallback_cube_mesh();
            let geometry = mesh.submeshes[0].clone();
            mesh.submeshes = slots
                .into_iter()
                .map(|slot| {
                    let mut sub = geometry.clone();
                    sub.slot_id = slot.into();
                    sub.default_material = Some(material("unused"));
                    sub
                })
                .collect();
            store.upsert_mesh(id, Arc::new(mesh));
        }
        for id in [body, prop] {
            store.upsert_material(id, Arc::new(ResolvedMaterialV2::default_standard_lit()));
        }
        let mut record = Record::new(1);
        record.put(DisplayName {
            value: "hero".into(),
        });
        record.put(Hierarchy {
            parent: None,
            order: 0,
        });
        record.put(Visible { value: true });
        record.put(Pose {
            translation: [0.; 3],
            rotation: [0.; 3],
            scale: [1.; 3],
        });
        let renderer: MeshRendererSpec = serde_json::from_value(serde_json::json!({
            "mesh": near, "lod_meshes": [far],
            "material_overrides": [
                {"slot":"Body","material":body},
                {"slot":"Prop","material":prop},
                {"slot":"Armor","material":material("absent")},
            ]
        }))
        .unwrap();
        record.put(renderer);
        let lod: LodSpec = serde_json::from_value(serde_json::json!({
            "lod_range": 100., "levels": [{"threshold": 25.}, {"threshold": 100.}]
        }))
        .unwrap();
        record.put(lod);
        let scene = SceneAsset {
            name: "hero".into(),
            entities: vec![record],
            ..Default::default()
        };
        let scene = SceneAsset::decode(&scene.encode().unwrap()).unwrap();
        let mut world =
            World::from_scene_asset(WorldId(2), &scene, &store, 80, 60, TargetId(1), ViewId(1))
                .unwrap();
        let camera = world.views[0].main_camera;
        let entity = world.source_id_to_entity[&1];
        let current = |world: &World| {
            let mut mr = world.ecs.get::<MeshRenderer>(entity).unwrap().clone();
            assert!(
                world
                    .ecs
                    .get::<MeshBinding>(entity)
                    .unwrap()
                    .apply(&mut mr, &store)
            );
            (
                mr.mesh.uid,
                mr.materials
                    .iter()
                    .map(|h| h.unwrap().uid)
                    .collect::<Vec<_>>(),
            )
        };
        world.ecs.get_mut::<Camera>(camera).unwrap().pose.eye = [50., 0., 0.];
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: far,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 1024,
        });
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert!(lifecycle.entry(near, ResourceKind::Mesh).is_none());
        assert!(
            lifecycle
                .entry(material("absent"), ResourceKind::Material)
                .is_none()
        );
        assert!(
            lifecycle
                .entry(material("unused"), ResourceKind::Material)
                .is_none()
        );
        assert_eq!(current(&world), (far, vec![prop, body]));
        let changed = |world: &World| {
            world
                .ecs
                .entity(entity)
                .get_ref::<LodCutNode>()
                .unwrap()
                .last_changed()
        };
        let before = changed(&world);
        world.ecs.increment_change_tick();
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(changed(&world), before, "idle LOD dirtied its component");
        world.ecs.get_mut::<Camera>(camera).unwrap().pose.eye = [49., 0., 0.];
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        let stats = world.ecs.resource::<BindingStats>();
        assert_eq!(
            (stats.lod_reused, stats.lod_selected, stats.mesh_changed),
            (1, 0, 0)
        );
        assert_eq!(current(&world), (far, vec![prop, body]));
        assert_eq!(
            world.ecs.get::<MeshRenderer>(entity).unwrap().mesh.uid,
            near
        );
        world.ecs.get_mut::<Visibility>(entity).unwrap().0 = false;
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert!(!world.ecs.get::<MeshBinding>(entity).unwrap().is_visible());
        assert!(!world.ecs.get::<Visibility>(entity).unwrap().0);
        world.ecs.get_mut::<Visibility>(entity).unwrap().0 = true;
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(current(&world), (far, vec![prop, body]));
        world.ecs.get_mut::<Camera>(camera).unwrap().pose.eye = [10., 0., 0.];
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(current(&world), (far, vec![prop, body]));
        assert_eq!(
            lifecycle.entry(far, ResourceKind::Mesh).unwrap().ref_count,
            1
        );
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: near,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 1024,
        });
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(current(&world), (near, vec![body, prop]));
        assert_eq!(
            lifecycle.entry(far, ResourceKind::Mesh).unwrap().ref_count,
            0
        );
        let node = world.ecs.get::<LodCutNode>(entity).unwrap();
        let exit = node.tiers[0].exit_threshold;
        let mut window = LodWindow::default();
        window.record(node, exit, false, true);
        assert!(window.contains(exit, false));
        assert!(!window.contains(exit.next_up(), false));
        assert!(!window.contains(exit, true));
        let preload = node.tiers[0].enter_threshold + node.tiers[0].preload_margin;
        window.record(node, preload.next_up(), false, true);
        assert!(!window.contains(preload, false));
        assert!(window.contains(preload.next_up(), false));
        assert_eq!(
            lifecycle
                .entry(body, ResourceKind::Material)
                .unwrap()
                .ref_count,
            1
        );
        // Both meshes are resident now. Reordered slots should only exchange
        // the geometry receipt, including on the return trip.
        for (distance, mesh, slots) in [(50., far, [prop, body]), (10., near, [body, prop])] {
            world.ecs.get_mut::<Camera>(camera).unwrap().pose.eye = [distance, 0., 0.];
            step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
            assert_eq!(current(&world), (mesh, slots.to_vec()));
            let stats = world.ecs.resource::<BindingStats>();
            assert_eq!((stats.leases_acquired, stats.leases_released), (1, 1));
        }
        world.ecs.entity_mut(entity).insert(AssetLoadMode::OnDemand);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(current(&world), (near, vec![body, prop]));
        assert!(world.ecs.get::<Visibility>(entity).unwrap().0);
        assert_eq!(
            lifecycle.entry(near, ResourceKind::Mesh).unwrap().ref_count,
            0
        );
        // Removing LodCutNode promotes the same renderer to fixed ownership.
        world.ecs.entity_mut(entity).insert(AssetLoadMode::Auto);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        world.ecs.entity_mut(entity).remove::<LodCutNode>();
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(
            lifecycle.entry(near, ResourceKind::Mesh).unwrap().ref_count,
            1
        );
        world.ecs.despawn(entity);
        world.release_all_leases(&mut lifecycle);
        assert_eq!(
            lifecycle.stats().active_leases,
            0,
            "same-frame scene switch"
        );
    }

    #[test]
    fn shared_graph_is_idle_until_one_instance_or_a_dependency_changes() {
        use crate::fileloader::{cooked::ResolvedMaterialV2, uid::builtin_uids};
        let mut world = World::new(crate::foundation::WorldId(207));
        let mut mgr = AssetLifecycleManager::default();
        let store = AssetStore::default();
        let cube = builtin_uids::cube_mesh();
        let mr = MeshRenderer {
            mesh: store.mesh_handle(cube),
            materials: vec![],
            lightmap: None,
            cast_shadow: true,
            receive_shadow: true,
            reflection_plane: None,
            render_layer_mask: 1,
        };
        let slots = || AuthoredMaterialOverrides(vec![assignment("unused", "shared", None)].into());
        let a = world.ecs.spawn((mr.clone(), slots())).id();
        let b = world.ecs.spawn((mr, slots())).id();
        let frame = |world: &mut World, mgr: &mut AssetLifecycleManager| {
            step_lod_residency_and_cut(world, &store, mgr);
            *world.ecs.resource::<BindingStats>()
        };
        let graph = |world: &World, entity| {
            world
                .ecs
                .get::<MeshBinding>(entity)
                .unwrap()
                .0
                .clone()
                .unwrap()
        };
        let initial = frame(&mut world, &mut mgr);
        assert_eq!(initial.materials_rebuilt, 1);
        let slot_table = |world: &World, entity| {
            world
                .ecs
                .get::<AuthoredMaterialOverrides>(entity)
                .unwrap()
                .0
                .clone()
        };
        let canonical = slot_table(&world, a);
        assert!(Arc::ptr_eq(&canonical, &slot_table(&world, b)));
        let reference = graph(&world, a);
        assert!(Arc::ptr_eq(
            &canonical,
            reference.authored.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(&reference, &graph(&world, b)));
        let idle = frame(&mut world, &mut mgr);
        assert_eq!(
            idle.materials_rebuilt
                + idle.leases_acquired
                + idle.leases_released
                + idle.bindings_committed,
            0
        );
        let swapped = material("swapped");
        store.upsert_material(
            swapped,
            Arc::new(ResolvedMaterialV2::default_standard_lit()),
        );
        world
            .ecs
            .entity_mut(a)
            .insert(InstanceMaterialOverrides(vec![assignment(
                "main", "swapped", None,
            )]));
        let swap = frame(&mut world, &mut mgr);
        assert_eq!(swap.materials_rebuilt, 1);
        assert_eq!(swap.mesh_changed, 1);
        assert!(Arc::ptr_eq(&reference, &graph(&world, b)));
        assert_eq!(graph(&world, a).materials[0], Some(swapped));
        world
            .ecs
            .entity_mut(a)
            .remove::<InstanceMaterialOverrides>();
        assert_eq!(frame(&mut world, &mut mgr).materials_rebuilt, 0);
        assert!(Arc::ptr_eq(&reference, &graph(&world, a)));
        assert_eq!(
            mgr.entry(swapped, ResourceKind::Material)
                .unwrap()
                .ref_count,
            0
        );
        world.ecs.entity_mut(a).remove::<MeshRenderer>();
        frame(&mut world, &mut mgr);
        assert!(world.ecs.get::<MeshBinding>(a).is_none());
        assert!(world.ecs.get::<EntityAssetLeases>(a).is_none());
        assert_eq!(mgr.entry(cube, ResourceKind::Mesh).unwrap().ref_count, 1);
        assert!(Arc::ptr_eq(&reference, &graph(&world, b)));
        let refs = mgr.stats().active_leases;
        world.ecs.entity_mut(b).remove::<EntityAssetLeases>();
        let reacquired = frame(&mut world, &mut mgr);
        assert_eq!(
            (reacquired.leases_acquired, reacquired.leases_released),
            (refs, refs)
        );
        assert_eq!(mgr.entry(cube, ResourceKind::Mesh).unwrap().ref_count, 1);
        world.ecs.despawn(b);
        assert_eq!(frame(&mut world, &mut mgr).leases_released, refs);
        assert_eq!(mgr.stats().active_leases, 0);
        assert_eq!(frame(&mut world, &mut mgr).leases_released, 0);
    }

    #[test]
    fn independent_views_acquire_only_matching_render_layers() {
        let mut world = World::new(crate::foundation::WorldId(9));
        let mut lifecycle = AssetLifecycleManager::default();
        let store = AssetStore::default();
        let mesh = AssetUid::deterministic("mesh", "tower");
        let lightmap = AssetUid::deterministic("tex", "baked");
        let entity = world
            .ecs
            .spawn((
                Visibility(true),
                MeshRenderer {
                    mesh: store.mesh_handle(mesh),
                    materials: vec![],
                    cast_shadow: false,
                    receive_shadow: true,
                    reflection_plane: None,
                    render_layer_mask: 4,
                    lightmap: Some(Lightmap {
                        texture: lightmap,
                        uv_transform: [1., 1., 0., 0.],
                        scale: 1.,
                        dual_state: true,
                        baked_model: None,
                    }),
                },
            ))
            .id();
        let layers = RenderViewLayers {
            primary: 1,
            shadow: 4,
            reflection: 0,
        };
        world.ecs.insert_resource(layers);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert!(lifecycle.entry(mesh, ResourceKind::Mesh).is_none());
        world
            .ecs
            .get_mut::<MeshRenderer>(entity)
            .unwrap()
            .cast_shadow = true;
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(
            lifecycle.entry(mesh, ResourceKind::Mesh).unwrap().ref_count,
            1
        );
        assert!(lifecycle.entry(lightmap, ResourceKind::Texture).is_none());
        world.ecs.insert_resource(RenderViewLayers {
            shadow: 0,
            reflection: 4,
            ..layers
        });
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(
            lifecycle.entry(mesh, ResourceKind::Mesh).unwrap().ref_count,
            1
        );
        assert_eq!(
            lifecycle
                .entry(lightmap, ResourceKind::Texture)
                .unwrap()
                .ref_count,
            1
        );
        world
            .ecs
            .entity_mut(entity)
            .insert(super::super::LevelActivity(false));
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(
            lifecycle.entry(mesh, ResourceKind::Mesh).unwrap().ref_count,
            0
        );
        assert_eq!(
            lifecycle
                .entry(lightmap, ResourceKind::Texture)
                .unwrap()
                .ref_count,
            0
        );
    }

    #[test]
    fn mesh_and_skin_change_together_after_the_replacement_arrives() {
        use crate::render::skinning::SkinPose;
        use crate::render::sync::{RenderStateDelta, extract_world_delta};
        let mut world = World::new(crate::foundation::WorldId(77));
        let mut lifecycle = AssetLifecycleManager::default();
        let store = AssetStore::default();
        let a = AssetUid::deterministic("mesh", "old");
        let b = AssetUid::deterministic("mesh", "new");
        for uid in [a, b] {
            store.upsert_mesh(uid, Arc::new(fallback_cube_mesh()));
        }
        let entity = world
            .ecs
            .spawn((
                Visibility(true),
                MeshRenderer {
                    mesh: store.mesh_handle(a),
                    materials: vec![],
                    lightmap: None,
                    cast_shadow: true,
                    receive_shadow: true,
                    reflection_plane: None,
                    render_layer_mask: 1,
                },
            ))
            .id();
        let frame = |world: &mut World, lifecycle: &mut AssetLifecycleManager| {
            step_lod_residency_and_cut(world, &store, lifecycle);
            world.needs_full_sync = true;
            extract_world_delta(world, &store)
                .render_states
                .into_iter()
                .find_map(|d| match d {
                    RenderStateDelta::UpsertMesh(e, m) if e == entity && m.visible => {
                        Some((m.mesh.uid, m.skin.map(|p| p.0.len())))
                    }
                    _ => None,
                })
        };
        let uploaded = |uid| GpuResidencyEvent::Ready {
            uid,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 1024,
        };
        lifecycle.on_gpu_event(uploaded(a));
        assert_eq!(frame(&mut world, &mut lifecycle), Some((a, None)));
        world.ecs.get_mut::<MeshRenderer>(entity).unwrap().mesh = store.mesh_handle(b);
        world
            .ecs
            .entity_mut(entity)
            .insert(SkinPose(Arc::from([glam::Mat4::IDENTITY; 3])));
        assert_eq!(frame(&mut world, &mut lifecycle), Some((a, None)));
        lifecycle.on_gpu_event(uploaded(b));
        assert_eq!(frame(&mut world, &mut lifecycle), Some((b, Some(3))));
        world
            .ecs
            .entity_mut(entity)
            .insert(SkinPose(Arc::from([glam::Mat4::IDENTITY; 5])));
        assert_eq!(frame(&mut world, &mut lifecycle), Some((b, Some(5))));
        world.ecs.entity_mut(entity).remove::<SkinPose>();
        assert_eq!(frame(&mut world, &mut lifecycle), Some((b, None)));
    }

    #[test]
    fn idle_mesh_keeps_leases_and_reacts_to_same_uid_hot_reload_and_gpu_eviction() {
        use crate::fileloader::cooked::ResolvedMaterialV2;
        let mut world = World::new(crate::foundation::WorldId(88));
        let mut lifecycle = AssetLifecycleManager::default();
        let store = AssetStore::default();
        let model = AssetUid::deterministic("mesh", "idle");
        let wall = material("wall");
        let detail = AssetUid::deterministic("tex", "detail");
        let mut mesh = fallback_cube_mesh();
        mesh.submeshes[0].default_material = Some(wall);
        let handle = store.upsert_mesh(model, Arc::new(mesh));
        store.upsert_material(wall, Arc::new(ResolvedMaterialV2::default_standard_lit()));
        let entity = world
            .ecs
            .spawn(MeshRenderer {
                mesh: handle,
                materials: vec![],
                lightmap: None,
                cast_shadow: true,
                receive_shadow: true,
                reflection_plane: None,
                render_layer_mask: 1,
            })
            .id();
        let frame = |world: &mut World, lifecycle: &mut AssetLifecycleManager| {
            world.ecs.increment_change_tick();
            step_lod_residency_and_cut(world, &store, lifecycle);
            world
                .ecs
                .entity(entity)
                .get_ref::<EntityAssetLeases>()
                .unwrap()
                .last_changed()
        };
        let uploaded = |uid, kind| GpuResidencyEvent::Ready {
            uid,
            kind,
            version: 1,
            vram_bytes: 64,
        };
        lifecycle.on_gpu_event(uploaded(model, ResourceKind::Mesh));
        let initial = frame(&mut world, &mut lifecycle);
        assert_eq!(initial, frame(&mut world, &mut lifecycle));
        let cached = |world: &World| {
            world.ecs.get::<CachedBindings>(entity).unwrap().tiers[0]
                .1
                .clone()
        };
        let initial_graph = cached(&world);
        store.upsert_material(
            material("unrelated"),
            Arc::new(ResolvedMaterialV2::default_standard_lit()),
        );
        assert_eq!(initial, frame(&mut world, &mut lifecycle));
        assert!(Arc::ptr_eq(&initial_graph, &cached(&world)));
        assert_eq!(world.ecs.resource::<BindingStats>().mesh_changed, 0);
        lifecycle.on_gpu_event(uploaded(material("unrelated"), ResourceKind::Material));
        assert_eq!(initial, frame(&mut world, &mut lifecycle));
        assert_eq!(world.ecs.resource::<BindingStats>().mesh_changed, 0);
        let mut updated = ResolvedMaterialV2::default_standard_lit();
        updated.textures.insert("detail".into(), Some(detail));
        store.upsert_material(wall, Arc::new(updated));
        let pending = frame(&mut world, &mut lifecycle);
        assert_ne!(initial, pending);
        assert!(!Arc::ptr_eq(&initial_graph, &cached(&world)));
        assert_eq!(
            lifecycle
                .entry(detail, ResourceKind::Texture)
                .unwrap()
                .ref_count,
            1
        );
        assert_eq!(pending, frame(&mut world, &mut lifecycle));
        lifecycle.on_gpu_event(uploaded(detail, ResourceKind::Texture));
        frame(&mut world, &mut lifecycle);
        let bound = |world: &World| world.ecs.get::<MeshBinding>(entity).unwrap().0.is_some();
        assert!(bound(&world));
        lifecycle.on_gpu_event(GpuResidencyEvent::Evicted {
            uid: detail,
            kind: ResourceKind::Texture,
        });
        frame(&mut world, &mut lifecycle);
        assert!(!bound(&world));
        lifecycle.on_gpu_event(uploaded(detail, ResourceKind::Texture));
        frame(&mut world, &mut lifecycle);
        assert!(bound(&world));
        store.upsert_mesh(model, Arc::new(fallback_cube_mesh()));
        frame(&mut world, &mut lifecycle);
        assert_eq!(
            lifecycle
                .entry(detail, ResourceKind::Texture)
                .unwrap()
                .ref_count,
            0
        );
    }

    #[test]
    fn ordinary_renderer_keeps_committed_material_until_the_new_texture_is_on_gpu() {
        use crate::fileloader::cooked::ResolvedMaterialV2;
        use crate::render::sync::{RenderStateDelta, extract_world_delta};
        let mut world = World::new(crate::foundation::WorldId(77));
        let mut lifecycle = AssetLifecycleManager::default();
        let store = AssetStore::default();
        let model = AssetUid::deterministic("mesh", "hero");
        let old = material("old");
        let new = material("new");
        let texture = AssetUid::deterministic("tex", "diffuse");
        let parent = material("resolved-parent");
        let mut mesh = fallback_cube_mesh();
        mesh.submeshes[0].default_material = Some(old);
        mesh.submeshes[0].slot_id = "Body".into();
        store.upsert_mesh(model, Arc::new(mesh));
        store.upsert_material(old, Arc::new(ResolvedMaterialV2::default_standard_lit()));
        let mut replacement = ResolvedMaterialV2::default_standard_lit();
        replacement.textures.insert("diffuse".into(), Some(texture));
        replacement.parent_uid = Some(parent);
        store.upsert_material(new, Arc::new(replacement));
        let entity = world
            .ecs
            .spawn((
                Visibility(false),
                MeshRenderer {
                    mesh: store.mesh_handle(model),
                    materials: vec![],
                    lightmap: None,
                    cast_shadow: true,
                    receive_shadow: true,
                    reflection_plane: None,
                    render_layer_mask: 1,
                },
            ))
            .id();
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert!(lifecycle.entry(model, ResourceKind::Mesh).is_none());
        world.ecs.entity_mut(entity).insert(Visibility(true));
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: model,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 1024,
        });
        let drawn = |world: &mut World| {
            world.needs_full_sync = true;
            extract_world_delta(world, &store)
                .render_states
                .into_iter()
                .find_map(|d| match d {
                    RenderStateDelta::UpsertMesh(e, m) if e == entity && m.visible => {
                        Some(m.materials[0].unwrap().uid)
                    }
                    _ => None,
                })
        };
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(drawn(&mut world), Some(old));
        world
            .ecs
            .entity_mut(entity)
            .insert(InstanceMaterialOverrides(vec![
                assignment("Body", "new", None),
                assignment("Armor", "absent", None),
            ]));
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(drawn(&mut world), Some(old));
        assert_eq!(
            lifecycle
                .entry(old, ResourceKind::Material)
                .unwrap()
                .ref_count,
            1
        );
        assert!(
            lifecycle
                .entry(material("absent"), ResourceKind::Material)
                .is_none()
        );
        assert!(lifecycle.entry(parent, ResourceKind::Texture).is_none());
        assert!(lifecycle.entry(texture, ResourceKind::Texture).is_some());
        lifecycle.on_failed(texture, ResourceKind::Texture, "retry".into(), false);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(drawn(&mut world), Some(old));
        lifecycle.retry_failed(texture, ResourceKind::Texture);
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: texture,
            kind: ResourceKind::Texture,
            version: 1,
            vram_bytes: 64,
        });
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(drawn(&mut world), Some(new));
        assert_eq!(
            lifecycle
                .entry(old, ResourceKind::Material)
                .unwrap()
                .ref_count,
            0
        );
        world
            .ecs
            .entity_mut(entity)
            .remove::<InstanceMaterialOverrides>();
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(drawn(&mut world), Some(old));
        assert_eq!(
            lifecycle
                .entry(texture, ResourceKind::Texture)
                .unwrap()
                .ref_count,
            0
        );
    }
}
