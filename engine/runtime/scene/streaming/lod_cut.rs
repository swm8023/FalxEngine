//! Stage 3 unified flat LOD / multi-level HLOD residency & atomic zero-flicker cut system.
//!
//! Selection touches numeric inputs only. HLOD membership and binding receipts are separate.

use super::cell_box::{
    CellMembership, CellStatus, PRIORITY_CRITICAL, PRIORITY_HIGH, PRIORITY_LOW, PRIORITY_NORMAL,
    WorldStreamingState,
};
use super::{
    StreamingActivity,
    cell_box::{SourceList, StreamingSources},
};
use crate::ecs::{
    Commands, Component, DetectChanges, Entity, IntoScheduleConfigs, Mut, Query, Ref,
    RemovedComponents, Res, ResMut, Resource, Schedule, With, Without,
};
use crate::fileloader::{
    cooked::{DEFAULT_RENDER_LAYER_MASK, Lightmap, MaterialOverride},
    uid::{AssetUid, ResourceKind},
    world_format::{CellId, GroupDesc, LodMetric, WorldManifest},
};
use crate::foundation::collections::HashMap;
use crate::foundation::hash::{DefaultHasher, FixedHasher};
use crate::foundation::math::{Affine3, Mat3, Vec3};
use crate::render::skinning::SkinPose;
use crate::residency::{AssetLease, AssetLifecycleManager, AssetLoadMode};
use crate::scene::{
    AssetStore, Camera, FrameView, MeshDescriptors, MeshProjection, MeshRenderer, Visibility,
    World, WorldTransform, assets::BindingCursor, components::MeshRendererSpec,
};
use smallvec::SmallVec;
use std::collections::HashSet;
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::{Arc, Weak};

mod binding;
mod commit;
#[cfg(test)]
mod compact_tests;
mod filter;
mod ranges;
mod removal;
#[cfg(test)]
mod rule_tests;
pub mod rules;
mod selection;
pub use filter::LodState;
use filter::{MeshChanges, MeshKeys};
pub use rules::Lod;

pub(crate) use binding::material_demand;
pub(crate) use commit::commit_bindings;
pub(crate) use removal::release_pending;
pub(crate) use selection::{
    mesh_demand, prepare_lod, queue_lod_demand, select_lod, update_world_bounds,
};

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
#[component(on_remove = removal::fixed_removed, summary_tick)]
pub struct EntityAssetLeases {
    pub leases: Vec<AssetLease>,
}

/// A chart is shared across all tiers of one receiver. Keep its receipt out of
/// the shared mesh graphs, including while a replacement tier is loading.
#[derive(Component)]
#[component(on_remove = removal::lightmap_removed)]
pub(in crate::scene) struct LightmapLease(pub Option<AssetLease>);

/// Rendering defaults for procedural proxy tiers without an authored mesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshRenderFlags {
    pub cast_shadow: bool,
    pub receive_shadow: bool,
    pub render_layer_mask: u32,
}

impl Default for MeshRenderFlags {
    fn default() -> Self {
        Self {
            cast_shadow: true,
            receive_shadow: true,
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
                render_layer_mask: mr.render_layer_mask,
            },
            None => Self::default(),
        }
    }
}

/// Current world-space sampling sphere. Overrides ignore the object's own pose.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldBounds {
    pub center: Vec3,
    pub radius: f32,
}

impl WorldBounds {
    /// The transformed box is centrally symmetric. Its farthest corner is
    /// one of four opposite pairs, even for a sheared or mirrored basis.
    pub(crate) fn from_model(
        model: Affine3,
        definition: &crate::scene::components::MeshDefinition,
    ) -> Self {
        let lo = Vec3::from_array(definition.aabb_min);
        let hi = Vec3::from_array(definition.aabb_max);
        let half = (hi - lo) * 0.5;
        let x = model.matrix3.x_axis * half.x;
        let y = model.matrix3.y_axis * half.y;
        let z = model.matrix3.z_axis * half.z;
        let (a, b) = (x + y, x - y);
        let radius_squared = (a + z)
            .length_squared()
            .max((a - z).length_squared())
            .max((b + z).length_squared())
            .max((b - z).length_squared());
        Self {
            center: model.transform_point3((lo + hi) * 0.5),
            radius: radius_squared.sqrt(),
        }
    }

    /// The largest absolute row sum of MᵀM bounds its largest eigenvalue.
    /// This is the maximum axis scale for orthogonal columns. Using only
    /// column lengths would underestimate the stretch under shear.
    pub(crate) fn sphere_scale(linear: Mat3) -> f32 {
        let gram = linear.transpose() * linear;
        (gram.x_axis.abs() + gram.y_axis.abs() + gram.z_axis.abs())
            .max_element()
            .sqrt()
    }

    pub(crate) fn placed(placement: Affine3, center: [f32; 3], radius: f32) -> Self {
        Self {
            center: placement.transform_point3(center.into()),
            radius: radius * Self::sphere_scale(placement.matrix3),
        }
    }
}

#[derive(Component, Default)]
pub struct FixedBounds;

/// Only fixed models inside a Level need to follow a moving placement. Keep
/// the original sphere in file space and share the Cell offset across rows.
#[derive(Component)]
#[relationship(relationship_target = FixedModels)]
pub(crate) struct FixedPlacement {
    #[relationship]
    pub owner: Entity,
    pub offset: Arc<Affine3>,
    pub local: WorldBounds,
}

/// A non-owning reverse index. Removing a row or its placement unlinks it.
#[derive(Component)]
#[relationship_target(relationship = FixedPlacement)]
pub(crate) struct FixedModels(crate::ecs::entity::EntityHashSet);

#[derive(Component, Clone, Copy, Debug)]
pub struct HlodMember(pub u32);

#[derive(Component, Clone, Copy, Debug)]
pub struct HlodProxy(pub u32);

/// Owned by the binding pass. Selection never visits lease vectors.
#[derive(Component, Default, Debug)]
#[component(on_remove = removal::lod_removed)]
pub struct LodLeases {
    pub leased_lods: SmallVec<[(u8, Vec<AssetLease>); 1]>,
    pub reported_ready_as_child: bool,
    pub reported_ready_as_proxy: bool,
}

pub(crate) type LodComponents = (
    Lod,
    WorldBounds,
    LodState,
    FixedBounds,
    FixedPlacement,
    HlodMember,
    HlodProxy,
    LodLeases,
);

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
    pub proxy_cell: Option<CellId>,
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
            proxy_cell: desc.proxy_cell,
        }
    }

    /// Evaluates the single hysteresis latch bit `is_split` atomically for this frame.
    /// - Entering detail requires ALL fine replacement children's `entry_lod` to be `GpuReady`.
    /// - Exiting detail requires this group's HLOD representative (`self_ready`) to be `GpuReady`;
    ///   if evicted, holds `is_split = true` and flags `wants_proxy_reload = true`.
    pub fn evaluate_split(&mut self, metric_value: f32) -> bool {
        let intent = self.intent(metric_value);
        self.is_split = intent.split;
        self.wants_proxy_reload = intent.need_proxy && !self.self_ready;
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
    pub(crate) Option<Arc<crate::render::driven::lod::Payload>>,
    // The dependency graph can be shared across tiers. Its cache key uses
    // zero when no overrides are LOD-specific, even for nonzero draw tiers.
    u8,
);

impl MeshBinding {
    pub fn committed_level(&self) -> u8 {
        self.3
    }

    /// Mesh actually committed for display, including a retained fallback.
    pub fn mesh_uid(&self) -> Option<AssetUid> {
        self.0.as_ref().map(|b| b.mesh)
    }

    /// Committed draw order. This query never resolves descriptors or acquires assets.
    pub fn materials(&self) -> &[Option<AssetUid>] {
        self.0.as_ref().map_or(&[], |b| &b.materials)
    }

    pub fn is_visible(&self) -> bool {
        self.0.is_some()
    }

    pub fn apply(&self, renderer: &mut MeshProjection, store: &AssetStore) -> bool {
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
        true
    }
}

#[derive(Debug)]
struct PreparedMesh {
    mesh: AssetUid,
    resolved: bool,
    authored: Option<Arc<[MaterialOverride]>>,
    gameplay: Box<[MaterialOverride]>,
    lod: u8,
    materials: Vec<Option<AssetUid>>,
    assets: Vec<AssetKey>,
    // One version per mesh/material dependency in declaration order. Version
    // zero denotes an absent payload, including an outstanding first load.
    versions: SmallVec<[u64; 2]>,
}

// Slot overrides and asset versions invalidate dependency resolution.
// Only the effective binding should invalidate render extraction, so a
// parameter-only hot swap can continue using its existing handles.
impl PartialEq for PreparedMesh {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
            || (self.mesh == other.mesh
                && self.materials == other.materials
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
    /// Distance intervals evaluated for grouped residency, not per-instance selections.
    pub lod_ranges: usize,
    pub lod_selected: usize,
    /// Distance-window hits and single-tier gates bypass the rule table.
    pub lod_rule_reads: usize,
    pub lod_reused: usize,
    /// Both the previous and next targets exist and refer to different tiers.
    pub lod_switches: usize,
    pub mesh_scanned: usize,
    pub mesh_changed: usize,
    /// Receiver payloads visited after filtering attachment and binding changes.
    pub lightmap_visited: usize,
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
    entry: u8,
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
    // Progress and late uploads need one entry per chart, not per receiver.
    pub(super) lightmaps: HashMap<AssetUid, usize>,
    invalidated: crate::ecs::entity::EntityHashMap<Invalidation>,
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
    camera_changed: bool,
    reset_windows: bool,
    decisions: Vec<selection::Decision>,
}

impl BindingWork {
    pub(in crate::scene) fn retire_lightmap(&mut self, uid: AssetUid) {
        if let Some(count) = self.lightmaps.get_mut(&uid) {
            *count -= 1;
            if *count == 0 {
                self.lightmaps.remove(&uid);
            }
        }
    }
}

pub(crate) fn systems() -> crate::ecs::schedule::ScheduleConfigs<crate::ecs::system::ScheduleSystem>
{
    (
        rules::apply_lod_rules,
        update_world_bounds,
        prepare_lod,
        select_lod,
        queue_lod_demand,
        mesh_demand,
        material_demand,
        commit_bindings,
        binding::lightmap_demand,
    )
        .chain()
}

#[derive(Resource)]
struct StandaloneBindings(Schedule);

impl Default for StandaloneBindings {
    fn default() -> Self {
        let mut schedule = Schedule::default();
        schedule.add_systems(systems());
        Self(schedule)
    }
}

/// Standalone Worlds use the same binding systems and retain their change ticks.
pub fn step_lod_residency_and_cut(
    world: &mut World,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) {
    super::StreamingActivitySystem(&mut world.ecs);
    let standalone = !world.ecs.contains_resource::<StreamingSources>();
    if standalone {
        let sources = super::cell_box::collect_streaming_sources(world);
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
mod mesh_bindings {
    use super::*;
    use crate::ecs::prelude::DetectChanges;
    use crate::residency::GpuResidencyEvent;
    use crate::scene::assets::fallback_cube_mesh;
    use std::sync::Arc;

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
                proxy_cell: None,
                data_layers: vec![],
            },
            &HashSet::new(),
        ));
        table.reindex();
        world.ecs.insert_resource(table);
        let node = Lod::single(100., 1.);
        let proxy = world.ecs.spawn((node, HlodProxy(7))).id();
        let child = world.ecs.spawn((node, HlodMember(7))).id();
        for entity in [proxy, child] {
            MeshRenderer::install_geometry(
                &mut world.ecs,
                entity,
                MeshRendererSpec::new(crate::fileloader::uid::builtin_uids::cube_mesh()),
            )
            .unwrap();
        }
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
        world.ecs.entity_mut(child).remove::<Lod>().insert(node);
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
        let mut renderer = MeshRendererSpec::new(mesh);
        world
            .ecs
            .insert_resource(StreamingSources(smallvec::smallvec![([0.; 3], 1.)]));
        let fixed: Vec<_> = (0..67)
            .map(|_| {
                let e = world.ecs.spawn(Visibility(true)).id();
                MeshRenderer::install_geometry(&mut world.ecs, e, renderer.clone()).unwrap();
                e
            })
            .collect();
        let moving = world
            .ecs
            .spawn((WorldTransform::default(), Lod::single(10., 1.)))
            .id();
        MeshRenderer::install_geometry(&mut world.ecs, moving, renderer.clone()).unwrap();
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
            .translation
            .x = 14.;
        world.ecs.get_mut::<Visibility>(fixed[65]).unwrap().0 = false;
        renderer.cast_shadow = false;
        MeshRenderer::install_geometry(&mut world.ecs, fixed[65], renderer).unwrap();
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
            .translation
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
                decoded.resolved_materials(&authored, &gameplay, lod)[i],
                Some(material("detail"))
            );
            gameplay.pop();
            assert_eq!(
                decoded.resolved_materials(&authored, &gameplay, lod)[i],
                Some(material("dynamic"))
            );
            gameplay.clear();
            assert_eq!(
                decoded.resolved_materials(&authored, &gameplay, lod),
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
        let model = AssetUid::deterministic("model", "hero");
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
            "mesh": model,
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
        let a = store.get_mesh_by_uid(near).unwrap().1.geometry_info();
        let b = store.get_mesh_by_uid(far).unwrap().1.geometry_info();
        let mut definition = crate::scene::components::MeshDefinition::from_geometries(
            "hero",
            1,
            model,
            &[near, far],
            Some(&lod),
            |uid| Some(if uid == near { &a } else { &b }),
        )
        .unwrap();
        definition
            .slots
            .push(crate::fileloader::cooked::MaterialSlot {
                id: "Armor".into(),
                display_name: "".into(),
                default_material: None,
            });
        record.put(lod);
        let scene = SceneAsset {
            name: "hero".into(),
            entities: vec![record],
            models: [(model, definition)].into(),
            ..Default::default()
        };
        let mut world =
            World::from_scene_asset(WorldId(2), &scene, &store, 80, 60, TargetId(1), ViewId(1))
                .unwrap();
        let camera = world.views[0].main_camera;
        let entity = world.source_id_to_entity[&1];
        assert!(world.ecs.get::<LodSpec>(entity).is_none());
        assert!(world.ecs.get::<Lod>(entity).is_some());
        let current = |world: &World| {
            let mut mr = MeshRenderer::projection(&world.ecs, entity).unwrap();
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
        assert!(lifecycle.entry(model, ResourceKind::Mesh).is_none());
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
        assert_eq!(
            world
                .ecs
                .get::<MeshBinding>(entity)
                .unwrap()
                .committed_level(),
            1
        );
        let changed = |world: &World| {
            world
                .ecs
                .entity(entity)
                .get_ref::<LodState>()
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
            world
                .ecs
                .get::<MeshBinding>(entity)
                .unwrap()
                .committed_level(),
            1
        );
        assert_eq!(
            world
                .ecs
                .resource::<MeshDescriptors>()
                .key(world.ecs.get::<MeshRenderer>(entity).unwrap().handle())
                .unwrap()
                .uid,
            model
        );
        world.ecs.get_mut::<Visibility>(entity).unwrap().0 = false;
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert!(!world.ecs.get::<MeshBinding>(entity).unwrap().is_visible());
        assert!(!world.ecs.get::<Visibility>(entity).unwrap().0);
        world.ecs.get_mut::<Visibility>(entity).unwrap().0 = true;
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(current(&world), (far, vec![prop, body]));
        assert_eq!(
            world
                .ecs
                .get::<MeshBinding>(entity)
                .unwrap()
                .committed_level(),
            1
        );
        world.ecs.get_mut::<Camera>(camera).unwrap().pose.eye = [10., 0., 0.];
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(current(&world), (far, vec![prop, body]));
        assert_eq!(
            world
                .ecs
                .get::<MeshBinding>(entity)
                .unwrap()
                .committed_level(),
            1
        );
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
        let input = world.ecs.get::<Lod>(entity).unwrap();
        let rule = world
            .ecs
            .resource::<rules::LodRuleTable>()
            .get(input.index)
            .unwrap();
        let exit = rule.bands[0].exit;
        let mut window = LodState::default();
        window.record_rule(rule, exit, false, false, false);
        assert!(window.contains(exit, false));
        assert!(!window.contains(exit.next_up(), false));
        assert!(!window.contains(exit, true));
        let preload = rule.bands[0].preload;
        window.record_rule(rule, preload.next_up(), false, false, false);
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
        // Removing Lod promotes the same renderer to fixed ownership.
        world.ecs.entity_mut(entity).insert(AssetLoadMode::Auto);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        world.ecs.entity_mut(entity).remove::<Lod>();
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
        let mut spec = MeshRendererSpec::new(cube);
        spec.material_overrides
            .push(assignment("unused", "shared", None));
        let a = world.ecs.spawn_empty().id();
        let b = world.ecs.spawn_empty().id();
        for e in [a, b] {
            MeshRenderer::install_geometry(&mut world.ecs, e, spec.clone()).unwrap();
        }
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
                .resource::<MeshDescriptors>()
                .list(world.ecs.get::<MeshRenderer>(entity).unwrap())
                .unwrap()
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
        let entity = world.ecs.spawn(Visibility(true)).id();
        let mut renderer = MeshRendererSpec::new(mesh);
        renderer.cast_shadow = false;
        renderer.render_layer_mask = 4;
        world.ecs.entity_mut(entity).insert(Lightmap {
            texture: lightmap,
            uv_transform: [1., 1., 0., 0.],
            scale: 1.,
            dual_state: true,
            baked_model: None,
        });
        MeshRenderer::install_geometry(&mut world.ecs, entity, renderer.clone()).unwrap();
        let layers = RenderViewLayers {
            primary: 1,
            shadow: 4,
            reflection: 0,
        };
        world.ecs.insert_resource(layers);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert!(lifecycle.entry(mesh, ResourceKind::Mesh).is_none());
        renderer.cast_shadow = true;
        MeshRenderer::install_geometry(&mut world.ecs, entity, renderer).unwrap();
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
        let entity = world.ecs.spawn(Visibility(true)).id();
        MeshRenderer::install_geometry(&mut world.ecs, entity, MeshRendererSpec::new(a)).unwrap();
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
        MeshRenderer::install_geometry(&mut world.ecs, entity, MeshRendererSpec::new(b)).unwrap();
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
        let entity = world.ecs.spawn_empty().id();
        MeshRenderer::install_geometry(&mut world.ecs, entity, MeshRendererSpec::new(handle.uid))
            .unwrap();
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
        let entity = world.ecs.spawn(Visibility(false)).id();
        MeshRenderer::install_geometry(&mut world.ecs, entity, MeshRendererSpec::new(model))
            .unwrap();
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
