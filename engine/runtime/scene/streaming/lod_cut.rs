//! Stage 3 unified flat LOD / multi-level HLOD residency & atomic zero-flicker cut system.
//!
//! Every `falx.lod` entity (single-LOD, multi-tier LOD, HLOD0, HLOD1, ...) shares one uniform
//! `LodCutNode` representation and a flat O(1) parent-gated `GroupResidencyTable`.

use super::section_box::{
    DataLayerMembership, PRIORITY_CRITICAL, PRIORITY_HIGH, PRIORITY_LOW, PRIORITY_NORMAL,
    SectionBoxStatus, SectionMembership, WorldStreamingState,
};
use crate::ecs::{Component, Entity, Resource};
use crate::fileloader::{
    cooked::{DEFAULT_RENDER_LAYER_MASK, Lightmap},
    uid::{AssetUid, ResourceKind},
    world_format::{GroupDesc, LodMetric, SectionId, WorldManifest},
};
use crate::foundation::math::Vec3;
use crate::residency::{AssetLease, AssetLifecycleManager, AssetLoadMode};
use crate::scene::{
    AssetStore, Camera, MeshRenderer, Visibility, World, WorldTransform,
    components::MeshRendererSpec,
};
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};

/// Preserves the authored/user visibility flag separately from the effective rendered
/// `Visibility(bool)` driven by `LodCutNode` / `GroupResidencyTable` cuts.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthoredVisibility(pub bool);

/// Active heavy asset leases held by a non-LOD `MeshRenderer` entity (driven by `AssetLoadMode` & `Visibility`).
#[derive(Component, Clone, Debug, Default)]
pub struct EntityAssetLeases {
    pub leases: Vec<AssetLease>,
}

/// Preserved rendering flags from `MeshRendererSpec` so `LodCutNode` mesh swaps never overwrite
/// shadow, lightmap, reflection plane, or render layer settings.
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
    pub materials: Vec<Option<AssetUid>>,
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
pub struct LodCutNode {
    pub metric: LodMetric,
    pub own_center: Vec3,
    pub own_radius: f32,
    pub use_live_transform: bool,
    pub max_range: f32,
    /// Optional coarse HLOD group ID that this entity represents (`falx.lod.represents_group`).
    pub represents_group: Option<u32>,
    /// Optional parent HLOD group ID that this entity replaces when split (`falx.lod.parent_group`).
    pub parent_group_id: Option<u32>,
    pub entry_lod: u8,
    pub tiers: Vec<LodTierRef>,
    pub render_flags: MeshRenderFlags,
    /// Currently displayed LOD tier index (`None` when hidden/cut-off or not yet `GpuReady`).
    pub active_lod: Option<u8>,
    /// Per-tier active leases so close `LOD0` can be released and evicted early while coarser tiers remain resident.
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
        visit(idx, states, id_to_index, &mut visited, &mut visiting, &mut order);
    }
    order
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
    desired_tiers: &[(u8, u8)],
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) {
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

#[derive(Clone, Copy, Debug)]
struct PostGroupSnapshot {
    is_split: bool,
    all_split_to_root: bool,
    wants_proxy_reload: bool,
    is_pinned: bool,
}

/// Stage 3 ECS system: evaluates mounted unified `LodCutNode`s and `AssetLoadMode` entities,
/// acquires/releases per-LOD `AssetLease`s, updates multi-level `GroupResidencyTable` top-down
/// from `GpuReady` state, and applies zero-flicker atomic cuts to `MeshRenderer` & `Visibility`.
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

    // Snapshot pre-step group split/pin/reload flags.
    let mut pre_group_flags: HashMap<u32, (bool, bool, bool)> = HashMap::new(); // gid -> (is_split, is_pinned, wants_proxy_reload)
    if let Some(table) = world.ecs.get_resource::<GroupResidencyTable>() {
        for g in &table.states {
            pre_group_flags.insert(
                g.group_id,
                (g.is_split, g.manual_pin_count > 0, g.wants_proxy_reload),
            );
        }
    }

    // Pass 1: Unified per-LOD leasing & O(1) readiness reporting for ALL LodCutNodes
    // (supporting nodes that simultaneously act as a child of `parent_group_id` AND
    // representative of `represents_group`, e.g. mid-level HLOD0).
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
            .is_none_or(|v| v.0);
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
        if node.use_live_transform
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

        let (parent_split, parent_pinned, _) = node
            .parent_group_id
            .and_then(|gid| pre_group_flags.get(&gid).copied())
            .unwrap_or((false, false, false));
        let (_, _, rep_wants_reload) = node
            .represents_group
            .and_then(|gid| pre_group_flags.get(&gid).copied())
            .unwrap_or((false, false, false));

        let mut desired_tiers = SmallVec::<[(u8, u8); 4]>::new();
        if wants_lease_any {
            for (idx, tier) in node.tiers.iter().enumerate() {
                let idx_u8 = idx as u8;
                let is_entry = idx_u8 == node.entry_lod;
                let in_preload = is_within_preload(node.metric, metric_val, tier);
                let keep_entry_safety = is_entry && (parent_pinned || parent_split);
                let force_reload = is_entry && rep_wants_reload;
                let keep_active_hyst = node.active_lod == Some(idx_u8)
                    && is_within_exit(node.metric, metric_val, tier);
                if in_preload || keep_entry_safety || force_reload || keep_active_hyst {
                    let prio = if force_reload {
                        PRIORITY_CRITICAL
                    } else if is_entry
                        || node.represents_group.is_some()
                        || load_mode == AssetLoadMode::AlwaysResident
                    {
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

        let entry_ready = wants_lease_any
            && node
                .tiers
                .get(node.entry_lod as usize)
                .is_some_and(|t| is_tier_gpu_ready(t, store, lifecycle));

        if let Some(pgid) = node.parent_group_id
            && entry_ready != node.reported_ready_as_child
        {
            node.reported_ready_as_child = entry_ready;
            ready_child_deltas.push((pgid, if entry_ready { 1 } else { -1 }));
        }
        if let Some(rgid) = node.represents_group {
            node.reported_ready_as_proxy = entry_ready;
            proxy_ready_updates.push((rgid, entry_ready));
        }
    }

    // Pass 2: Apply O(1) readiness updates to GroupResidencyTable and evaluate multi-level
    // parent-gated `is_split` atomically top-down (parents before children).
    let mut post_group_states: HashMap<u32, PostGroupSnapshot> = HashMap::new();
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

        let order: Vec<usize> = table.eval_order().to_vec();
        for idx in order {
            let parent_all_split = match table.states[idx].parent_group_id {
                Some(pgid) => post_group_states
                    .get(&pgid)
                    .is_some_and(|ps| ps.all_split_to_root),
                None => true,
            };
            let g = &mut table.states[idx];
            if !parent_all_split {
                // Coarser ancestor is unsplit and covers this subtree: collapse cleanly.
                g.is_split = false;
                g.wants_proxy_reload = false;
            } else {
                let metric_val =
                    compute_metric_value(g.metric, cam_pos, tan_half_fov, g.center, g.radius);
                g.evaluate_split(metric_val);
            }
            post_group_states.insert(
                g.group_id,
                PostGroupSnapshot {
                    is_split: g.is_split,
                    all_split_to_root: parent_all_split && g.is_split,
                    wants_proxy_reload: g.wants_proxy_reload,
                    is_pinned: g.manual_pin_count > 0,
                },
            );
        }
    }

    // Pass 3: Unified atomic visibility & MeshRenderer cuts for ALL LodCutNodes:
    // Visible iff `all_ancestors_split(parent_group_id) && represents_group.map_or(true, !is_split)`.
    let mut active_sections: HashSet<SectionId> = HashSet::new();
    for &entity in &lod_entities {
        let authored_visible = world
            .ecs
            .get::<AuthoredVisibility>(entity)
            .is_none_or(|v| v.0);
        let load_mode = world
            .ecs
            .get::<AssetLoadMode>(entity)
            .copied()
            .unwrap_or(AssetLoadMode::Auto);
        let data_layer_ok = layer_is_active(world.ecs.get::<DataLayerMembership>(entity));
        let section_id = world.ecs.get::<SectionMembership>(entity).map(|s| s.0);

        #[allow(clippy::type_complexity)]
        let mut render_update: Option<(
            bool,
            Option<(AssetUid, Vec<Option<AssetUid>>, MeshRenderFlags)>,
        )> = None;

        if let Some(mut node) = world.ecs.get_mut::<LodCutNode>(entity) {
            let metric_val = compute_metric_value(
                node.metric,
                cam_pos,
                tan_half_fov,
                node.own_center,
                node.own_radius,
            );

            // If this node's represented group just entered `wants_proxy_reload` in Pass 2,
            // immediately acquire/re-request its entry tier at PRIORITY_CRITICAL on this same frame!
            if let Some(rgid) = node.represents_group
                && post_group_states
                    .get(&rgid)
                    .is_some_and(|s| s.wants_proxy_reload)
                && data_layer_ok
                && (load_mode == AssetLoadMode::AlwaysResident
                    || (load_mode == AssetLoadMode::Auto && authored_visible))
            {
                let mut desired: SmallVec<[(u8, u8); 4]> = node
                    .leased_lods
                    .iter()
                    .map(|(i, _)| (*i, PRIORITY_HIGH))
                    .collect();
                let entry = node.entry_lod;
                if let Some(slot) = desired.iter_mut().find(|(i, _)| *i == entry) {
                    slot.1 = PRIORITY_CRITICAL;
                } else {
                    desired.push((entry, PRIORITY_CRITICAL));
                }
                sync_tier_leases(&mut node, &desired, store, lifecycle);
            }

            let (parent_allows, parent_pinned) = match node.parent_group_id {
                Some(pgid) => match post_group_states.get(&pgid) {
                    Some(ps) => (ps.all_split_to_root, ps.is_pinned),
                    None => (false, false),
                },
                None => (true, false),
            };
            let rep_allows = match node.represents_group {
                Some(rgid) => post_group_states.get(&rgid).is_none_or(|rs| !rs.is_split),
                None => true,
            };

            let can_show = authored_visible && data_layer_ok && parent_allows && rep_allows;
            // While covering a split parent group (either fine children or an intermediate HLOD
            // holding while a coarser ancestor reloads), keep entry_lod alive even beyond max_range.
            let keep_entry_alive =
                parent_pinned || (node.parent_group_id.is_some() && parent_allows && rep_allows);

            if !can_show {
                node.active_lod = None;
                render_update = Some((false, None));
            } else if let Some(ideal) = select_ideal_lod_tier(&node, metric_val, keep_entry_alive) {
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
                    render_update =
                        Some((true, Some((t.mesh, t.materials.clone(), node.render_flags))));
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

        if let Some((visible, mesh_update)) = render_update {
            if let Some((mesh_uid, mat_uids, flags)) = mesh_update {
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
                        cast_shadow: flags.cast_shadow,
                        receive_shadow: flags.receive_shadow,
                        lightmap: flags.lightmap,
                        reflection_plane: flags.reflection_plane,
                        render_layer_mask: flags.render_layer_mask,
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
    // and OnDemand heavy asset fetches).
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
            .is_none_or(|v| v.0);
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
                && state.boxes[idx].status == SectionBoxStatus::Stage2Loaded
            {
                state.boxes[idx].status = SectionBoxStatus::Active;
            }
        }
    }
}
