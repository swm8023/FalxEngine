//! Stage 3 unified flat LOD / multi-level HLOD residency & atomic zero-flicker cut system.
//!
//! Every `falx.lod` entity (single-LOD, multi-tier LOD, HLOD0, HLOD1, ...) shares one uniform
//! `LodCutNode` representation and a flat O(1) parent-gated `GroupResidencyTable`.

use super::section_box::{
    PRIORITY_CRITICAL, PRIORITY_HIGH, PRIORITY_LOW, PRIORITY_NORMAL, SectionBoxStatus,
    SectionMembership, WorldStreamingState,
};
use crate::ecs::{Component, Entity, Mut, Resource, With, Without};
use crate::fileloader::{
    cooked::{DEFAULT_RENDER_LAYER_MASK, Lightmap, MaterialOverride},
    uid::{AssetUid, ResourceKind},
    world_format::{GroupDesc, LodMetric, SectionId, WorldManifest},
};
use crate::foundation::math::Vec3;
use crate::residency::{AssetLease, AssetLifecycleManager, AssetLoadMode};
use crate::scene::{
    AssetStore, Camera, MeshRenderer, Visibility, World, WorldTransform,
    components::MeshRendererSpec, streaming::demand::active,
};
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Preserves the authored/user visibility flag separately from the effective rendered
/// `Visibility(bool)` driven by `LodCutNode` / `GroupResidencyTable` cuts.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthoredVisibility(pub bool);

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
    /// The selected display tier. Adjacent prefetch and an outgoing binding are separate.
    pub target_lod: Option<u8>,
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

fn compute_metric_value(
    metric: LodMetric,
    sources: &[([f32; 3], f32)],
    tan_half_fov: f32,
    center: Vec3,
    radius: f32,
) -> f32 {
    let dist = sources
        .iter()
        .map(|&(p, scale)| Vec3::from_array(p).distance(center) / scale)
        .fold(f32::INFINITY, f32::min);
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
    pub fn apply(&self, renderer: &mut MeshRenderer, store: &AssetStore) -> bool {
        let Some(binding) = &self.0 else {
            return false;
        };
        renderer.mesh = store.mesh_handle(binding.mesh);
        renderer.materials = binding
            .materials
            .iter()
            .map(|m| m.map(|id| store.material_handle(id)))
            .collect();
        renderer.lightmap = binding.lightmap;
        true
    }
}

#[derive(Debug)]
struct PreparedMesh {
    mesh: AssetUid,
    positional: Vec<Option<AssetUid>>,
    materials: Vec<Option<AssetUid>>,
    lightmap: Option<Lightmap>,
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

#[derive(Default)]
struct BindingInputs<'a> {
    authored: &'a [MaterialOverride],
    gameplay: &'a [MaterialOverride],
    views: RenderViewLayers,
}

impl<'a> BindingInputs<'a> {
    fn read(world: &'a World, entity: Entity, views: RenderViewLayers) -> Self {
        Self {
            views,
            authored: world
                .ecs
                .get::<MeshRendererSpec>(entity)
                .map(|r| r.material_overrides.as_slice())
                .unwrap_or_default(),
            gameplay: world
                .ecs
                .get::<InstanceMaterialOverrides>(entity)
                .map(|v| v.0.as_slice())
                .unwrap_or_default(),
        }
    }

    fn resolve_tier(
        &self,
        node: &LodCutNode,
        tier_idx: u8,
        store: &AssetStore,
    ) -> Option<PreparedMesh> {
        let tier = node.tiers.get(tier_idx as usize)?;
        let flags = node.render_flags;
        let lightmap = flags
            .lightmap
            .filter(|_| self.views.color(flags.render_layer_mask));
        Some(self.resolve(store, tier.mesh, &tier.materials, tier_idx, lightmap))
    }

    fn resolve(
        &self,
        store: &AssetStore,
        mesh: AssetUid,
        positional: &[Option<AssetUid>],
        lod: u8,
        lightmap: Option<Lightmap>,
    ) -> PreparedMesh {
        // Wait for the actual geometry before requesting a slot. Overrides for
        // absent geometry, including a retired LOD, cannot introduce demand.
        let geometry = store.get_mesh_by_uid(mesh);
        let materials = geometry
            .as_ref()
            .map(|(_, m)| m.resolved_materials(positional, self.authored, self.gameplay, lod))
            .unwrap_or_default();
        let mut assets = Vec::with_capacity(1 + materials.len());
        let mut versions = SmallVec::new();
        if !mesh.is_nil() {
            assets.push((mesh, ResourceKind::Mesh));
            versions.push(geometry.map_or(0, |(v, _)| v));
        }
        for &uid in materials.iter().flatten() {
            if assets.contains(&(uid, ResourceKind::Material)) {
                continue;
            }
            assets.push((uid, ResourceKind::Material));
            let data = store.get_material_by_uid(uid);
            versions.push(data.as_ref().map_or(0, |(v, _)| *v));
            if let Some((_, material)) = data {
                // Resolved materials already include their parent's parameters.
                // Material::dependencies also lists the parent, which isn't a texture.
                for &texture in material.textures.values().flatten() {
                    if !texture.is_nil() && !assets.contains(&(texture, ResourceKind::Texture)) {
                        assets.push((texture, ResourceKind::Texture));
                    }
                }
            }
        }
        if let Some(lm) = lightmap
            && !lm.texture.is_nil()
            && !assets.contains(&(lm.texture, ResourceKind::Texture))
        {
            assets.push((lm.texture, ResourceKind::Texture));
        }
        PreparedMesh {
            mesh,
            positional: positional.to_vec(),
            materials,
            lightmap,
            assets,
            versions,
        }
    }
}

impl PreparedMesh {
    fn versions_match(&self, store: &AssetStore) -> bool {
        self.assets
            .iter()
            .filter(|(_, kind)| matches!(kind, ResourceKind::Mesh | ResourceKind::Material))
            .zip(&self.versions)
            .all(|(&(uid, kind), &v)| store.resident_version(kind, uid).unwrap_or(0) == v)
    }

    fn ready(&self, lifecycle: &AssetLifecycleManager) -> bool {
        !self.mesh.is_nil()
            && self.assets.iter().all(|&(uid, kind)| match kind {
                ResourceKind::Material => lifecycle.is_cpu_or_gpu_ready(uid, kind),
                _ => lifecycle.is_gpu_ready(uid, kind),
            })
    }

    /// GPU residency can change independently of the cached dependency graph.
    /// Avoid an additional CPU lookup for every asset on already-ready tiers.
    fn ready_or_refresh(
        &self,
        priority: u8,
        store: &AssetStore,
        lifecycle: &mut AssetLifecycleManager,
    ) -> bool {
        if self.ready(lifecycle) {
            return true;
        }
        for &(uid, kind) in &self.assets {
            if lifecycle.is_cpu_or_gpu_ready(uid, kind) {
                continue;
            }
            if let Some(version) = store.resident_version(kind, uid) {
                lifecycle.on_cpu_ready(uid, kind, version, store.cpu_bytes_of(kind, uid));
            } else {
                lifecycle.request_reload(uid, kind, priority);
            }
        }
        self.ready(lifecycle)
    }
}

fn commit_binding(world: &mut World, entity: Entity, next: Option<Arc<PreparedMesh>>) {
    // The palette belongs to this mesh. A pending swap may already have
    // installed an incompatible SkinPose on the gameplay entity.
    let pose = next.as_ref().and_then(|_| {
        world
            .ecs
            .get::<crate::render::skinning::SkinPose>(entity)
            .cloned()
    });
    let binding = MeshBinding(next, pose);
    if world.ecs.get::<MeshBinding>(entity) != Some(&binding) {
        world.ecs.entity_mut(entity).insert(binding);
    }
}

type PreparedTiers = SmallVec<[(u8, Arc<PreparedMesh>); 2]>;

/// Scope the cache to the entity. While its replacement is pending, MeshBinding
/// independently keeps the outgoing mesh, materials and skeleton together.
#[derive(Component)]
struct CachedBindings {
    generations: (usize, u64, u64),
    authored: Vec<MaterialOverride>,
    gameplay: Vec<MaterialOverride>,
    tiers: PreparedTiers,
}

struct BindingFrame<'a> {
    store: &'a AssetStore,
    generations: (usize, u64, u64),
    views: RenderViewLayers,
}

impl BindingFrame<'_> {
    fn prepare(&self, world: &mut World, entity: Entity, desired: &[(u8, u8)]) -> PreparedTiers {
        if desired.is_empty() {
            return PreparedTiers::new();
        }
        let inputs = BindingInputs::read(world, entity, self.views);
        let node = world.ecs.get::<LodCutNode>(entity);
        let fixed = if node.is_none() {
            world.ecs.get::<MeshRenderer>(entity)
        } else {
            None
        };
        let lightmap = fixed.and_then(|mr| {
            mr.lightmap
                .filter(|_| self.views.color(mr.render_layer_mask))
        });
        if let Some(cache) = world.ecs.get::<CachedBindings>(entity)
            && cache.authored == inputs.authored
            && cache.gameplay == inputs.gameplay
            && cache.generations.0 == self.generations.0
            && cache.tiers.len() == desired.len()
            && cache
                .tiers
                .iter()
                .zip(desired)
                .all(|((i, p), (target, _))| {
                    if i != target {
                        return false;
                    }
                    if let Some(mr) = fixed {
                        p.mesh == mr.mesh.uid
                            && p.lightmap == lightmap
                            && p.positional
                                .iter()
                                .copied()
                                .eq(mr.materials.iter().map(|h| h.map(|m| m.uid)))
                    } else {
                        node.is_some_and(|n| {
                            let flags = n.render_flags;
                            let lm = flags
                                .lightmap
                                .filter(|_| self.views.color(flags.render_layer_mask));
                            p.lightmap == lm
                                && n.tiers.get(*i as usize).is_some_and(|t| {
                                    p.mesh == t.mesh && p.positional == t.materials
                                })
                        })
                    }
                })
            && (cache.generations == self.generations
                || cache
                    .tiers
                    .iter()
                    .all(|(_, p)| p.versions_match(self.store)))
        {
            let tiers = cache.tiers.clone();
            if cache.generations != self.generations {
                // Unrelated assets streamed in. Avoid repeated per-UID reads.
                world
                    .ecs
                    .get_mut::<CachedBindings>(entity)
                    .unwrap()
                    .generations = self.generations;
            }
            return tiers;
        }

        let mut tiers = PreparedTiers::new();
        if let Some(mr) = fixed {
            let positional: SmallVec<[_; 4]> =
                mr.materials.iter().map(|h| h.map(|m| m.uid)).collect();
            tiers.push((
                0,
                Arc::new(inputs.resolve(self.store, mr.mesh.uid, &positional, 0, lightmap)),
            ));
        } else if let Some(node) = node {
            for &(idx, _) in desired {
                if let Some(p) = inputs.resolve_tier(node, idx, self.store) {
                    tiers.push((idx, Arc::new(p)));
                }
            }
        }
        let cache = CachedBindings {
            generations: self.generations,
            authored: inputs.authored.to_vec(),
            gameplay: inputs.gameplay.to_vec(),
            tiers: tiers.clone(),
        };
        world.ecs.entity_mut(entity).insert(cache);
        tiers
    }
}

fn leases_match(
    leases: &[AssetLease],
    desired: &[AssetKey],
    retained: Option<&PreparedMesh>,
) -> bool {
    // The usual case is an unchanged ordered list with no pending swap.
    if leases.len() == desired.len()
        && leases
            .iter()
            .zip(desired)
            .all(|(l, k)| (l.uid, l.kind) == *k)
    {
        return true;
    }
    desired
        .iter()
        .all(|k| leases.iter().any(|l| (l.uid, l.kind) == *k))
        && leases.iter().all(|l| {
            let key = (l.uid, l.kind);
            desired.contains(&key) || retained.is_some_and(|p| p.assets.contains(&key))
        })
}

fn extend_leases(
    leases: &mut Vec<AssetLease>,
    desired: &[AssetKey],
    priority: u8,
    lifecycle: &mut AssetLifecycleManager,
) {
    for &(uid, kind) in desired {
        if !leases.iter().any(|l| l.uid == uid && l.kind == kind) {
            leases.push(if kind == ResourceKind::Material {
                lifecycle.acquire_cpu_lease(uid, kind, priority, false)
            } else {
                lifecycle.acquire_lease(uid, kind, priority, false)
            });
        }
    }
}

fn trim_leases(
    leases: &mut Vec<AssetLease>,
    desired: &[AssetKey],
    retained: Option<&PreparedMesh>,
    lifecycle: &mut AssetLifecycleManager,
) {
    leases.retain(|lease| {
        let key = (lease.uid, lease.kind);
        if desired.contains(&key) || retained.is_some_and(|b| b.assets.contains(&key)) {
            true
        } else {
            lifecycle.release_lease(*lease);
            false
        }
    });
}

fn sync_tier_leases(
    node: &mut Mut<'_, LodCutNode>,
    desired: &[(u8, u8)],
    resolved: &[(u8, Arc<PreparedMesh>)],
    target: Option<usize>,
    previous: Option<&PreparedMesh>,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) {
    let mut awaiting = false;
    for ((i, prepared), &(_, priority)) in resolved.iter().zip(desired) {
        let ready = prepared.ready_or_refresh(priority, store, lifecycle);
        awaiting |= target == Some(*i as usize) && !ready;
    }
    let active = node.active_lod;
    let keys = |idx| {
        resolved
            .iter()
            .find(|(i, _)| *i == idx)
            .map_or(&[][..], |(_, p)| p.assets.as_slice())
    };
    let retained = |idx| previous.filter(|_| awaiting && active == Some(idx));
    if resolved
        .iter()
        .all(|(idx, p)| p.assets.is_empty() || node.leased_lods.iter().any(|(i, _)| i == idx))
        && node
            .leased_lods
            .iter()
            .all(|(idx, leases)| leases_match(leases, keys(*idx), retained(*idx)))
    {
        return;
    }

    // Acquire before releasing so a shared dependency never drops to zero.
    for ((idx, prepared), &(_, priority)) in resolved.iter().zip(desired) {
        let slot = node
            .leased_lods
            .iter()
            .position(|(i, _)| i == idx)
            .unwrap_or_else(|| {
                node.leased_lods.push((*idx, Vec::new()));
                node.leased_lods.len() - 1
            });
        extend_leases(
            &mut node.leased_lods[slot].1,
            &prepared.assets,
            priority,
            lifecycle,
        );
    }
    node.leased_lods.retain(|(idx, leases)| {
        trim_leases(leases, keys(*idx), retained(*idx), lifecycle);
        !leases.is_empty()
    });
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

// The group pass can change the cut but cannot change these per-entity inputs.
struct PendingCut {
    entity: Entity,
    visible: bool,
    wants_lease: bool,
    metric: f32,
    previous: Option<Arc<PreparedMesh>>,
    tiers: PreparedTiers,
}

/// Stage 3 ECS system: evaluates mounted unified `LodCutNode`s and `AssetLoadMode` entities,
/// acquires/releases per-LOD `AssetLease`s, updates multi-level `GroupResidencyTable` top-down
/// from `GpuReady` state, and applies zero-flicker atomic cuts to `MeshRenderer` & `Visibility`.
pub fn step_lod_residency_and_cut(
    world: &mut World,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) {
    let bindings = BindingFrame {
        store,
        generations: store.binding_generations(),
        views: RenderViewLayers::for_world(world),
    };
    let mut sources = super::section_box::collect_streaming_sources(world);
    let tan_half_fov = world
        .views
        .first()
        .and_then(|view| world.ecs.get::<Camera>(view.main_camera))
        .map_or((std::f32::consts::FRAC_PI_4 * 0.5).tan(), |cam| {
            (cam.pose.fov_y * 0.5).tan().max(0.05)
        });
    if let Some(state) = world.streaming_state() {
        for (_, scale) in &mut sources {
            *scale *= state.global_radius_scale.max(0.01);
        }
    }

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
    let mut prepared = Vec::with_capacity(lod_entities.len());

    for entity in lod_entities {
        let authored_visible = world
            .ecs
            .get::<AuthoredVisibility>(entity)
            .is_none_or(|v| v.0);
        let load_mode = world
            .ecs
            .get::<AssetLoadMode>(entity)
            .copied()
            .unwrap_or(AssetLoadMode::Auto);
        let data_layer_ok = active(&world.ecs, entity);
        let live_pos = world
            .ecs
            .get::<WorldTransform>(entity)
            .map(|wt| wt.model.w_axis.truncate());

        let mut node = world.ecs.get_mut::<LodCutNode>(entity).unwrap();
        if node.use_live_transform
            && let Some(pos) = live_pos
            && node.own_center != pos
        {
            node.own_center = pos;
        }
        let metric_val = compute_metric_value(
            node.metric,
            &sources,
            tan_half_fov,
            node.own_center,
            node.own_radius,
        );

        let visible_in_view = authored_visible
            && bindings.views.draws(
                node.render_flags.render_layer_mask,
                node.render_flags.cast_shadow,
            );
        let wants_lease_any = data_layer_ok
            && match load_mode {
                AssetLoadMode::AlwaysResident => true,
                AssetLoadMode::Auto => visible_in_view && !sources.is_empty(),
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
        let manual = load_mode == AssetLoadMode::OnDemand
            && data_layer_ok
            && visible_in_view
            && !sources.is_empty();
        let target = select_ideal_lod_tier(&node, metric_val, parent_pinned || parent_split);
        let target_lod = target
            .filter(|_| wants_lease_any || manual)
            .map(|idx| idx as u8);
        if node.target_lod != target_lod {
            node.target_lod = target_lod;
        }
        if wants_lease_any {
            for (idx, tier) in node.tiers.iter().enumerate() {
                let idx_u8 = idx as u8;
                let is_entry = idx_u8 == node.entry_lod;
                // A near camera falls inside every coarser range. Keep the
                // selected tier and only the immediately approaching boundary.
                let in_preload = idx + 1 == target.unwrap_or(node.tiers.len())
                    && !is_within_enter(node.metric, metric_val, tier)
                    && is_within_preload(node.metric, metric_val, tier);
                let keep_entry_safety = is_entry
                    && (parent_pinned
                        || parent_split
                        || ((node.parent_group_id.is_some() || node.represents_group.is_some())
                            && target.is_some()));
                let force_reload = is_entry && rep_wants_reload;
                if target == Some(idx) || in_preload || keep_entry_safety || force_reload {
                    let prio = if force_reload {
                        PRIORITY_CRITICAL
                    } else if is_entry
                        || node.represents_group.is_some()
                        || load_mode == AssetLoadMode::AlwaysResident
                    {
                        PRIORITY_HIGH
                    } else if in_preload {
                        PRIORITY_LOW
                    } else {
                        PRIORITY_NORMAL
                    };
                    desired_tiers.push((idx_u8, prio));
                }
            }
        }
        // Explicitly preloaded assets can be displayed by an OnDemand renderer.
        // The caller's group owns these leases, so don't implicitly renew them.
        let tiers = if manual && let Some(idx) = target_lod {
            bindings.prepare(world, entity, &[(idx, PRIORITY_NORMAL)])
        } else {
            bindings.prepare(world, entity, &desired_tiers)
        };
        let previous = world
            .ecs
            .get::<MeshBinding>(entity)
            .and_then(|v| v.0.clone());
        let mut node = world.ecs.get_mut::<LodCutNode>(entity).unwrap();
        sync_tier_leases(
            &mut node,
            &desired_tiers,
            if manual { &[] } else { &tiers },
            target,
            previous.as_deref(),
            store,
            lifecycle,
        );
        let entry_ready = (node.parent_group_id.is_some() || node.represents_group.is_some())
            && tiers
                .iter()
                .any(|(i, t)| *i == node.entry_lod && t.ready(lifecycle));
        prepared.push(PendingCut {
            entity,
            visible: visible_in_view && data_layer_ok,
            wants_lease: wants_lease_any,
            metric: metric_val,
            previous,
            tiers,
        });

        if let Some(pgid) = node.parent_group_id
            && entry_ready != node.reported_ready_as_child
        {
            node.reported_ready_as_child = entry_ready;
            ready_child_deltas.push((pgid, if entry_ready { 1 } else { -1 }));
        }
        if let Some(rgid) = node.represents_group {
            if node.reported_ready_as_proxy != entry_ready {
                node.reported_ready_as_proxy = entry_ready;
            }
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
                    compute_metric_value(g.metric, &sources, tan_half_fov, g.center, g.radius);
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
    for PendingCut {
        entity,
        visible,
        wants_lease,
        metric,
        previous,
        mut tiers,
    } in prepared
    {
        let section_id = world.ecs.get::<SectionMembership>(entity).map(|s| s.0);
        let mut render_update = None;

        if let Some(mut node) = world.ecs.get_mut::<LodCutNode>(entity) {
            // If this node's represented group just entered `wants_proxy_reload` in Pass 2,
            // immediately acquire/re-request its entry tier at PRIORITY_CRITICAL on this same frame!
            if let Some(rgid) = node.represents_group
                && post_group_states
                    .get(&rgid)
                    .is_some_and(|s| s.wants_proxy_reload)
                && wants_lease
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
                tiers = bindings.prepare(world, entity, &desired);
                node = world.ecs.get_mut::<LodCutNode>(entity).unwrap();
                sync_tier_leases(
                    &mut node,
                    &desired,
                    &tiers,
                    Some(entry as usize),
                    previous.as_deref(),
                    store,
                    lifecycle,
                );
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

            let can_show = visible && parent_allows && rep_allows;
            // While covering a split parent group (either fine children or an intermediate HLOD
            // holding while a coarser ancestor reloads), keep entry_lod alive even beyond max_range.
            let keep_entry_alive =
                parent_pinned || (node.parent_group_id.is_some() && parent_allows && rep_allows);

            let mut active_lod = None;
            if !can_show {
                render_update = Some((false, None));
            } else if let Some(ideal) = select_ideal_lod_tier(&node, metric, keep_entry_alive) {
                let chosen = tiers
                    .iter()
                    .position(|(i, t)| *i as usize == ideal && t.ready(lifecycle))
                    .or_else(|| {
                        (node.active_lod.is_none())
                            .then(|| {
                                tiers
                                    .iter()
                                    .position(|(i, t)| *i == node.entry_lod && t.ready(lifecycle))
                            })
                            .flatten()
                    });
                if let Some(pos) = chosen {
                    let (idx, candidate) = tiers.swap_remove(pos);
                    active_lod = Some(idx);
                    render_update = Some((true, Some((candidate, node.render_flags))));
                    if let Some(sid) = section_id {
                        active_sections.insert(sid);
                    }
                } else if node.active_lod.is_some()
                    && !tiers.is_empty()
                    && previous.as_ref().is_some_and(|p| p.ready(lifecycle))
                {
                    active_lod = node.active_lod;
                    render_update = Some((true, None));
                } else {
                    render_update = Some((false, None));
                }
            } else {
                render_update = Some((false, None));
            }
            if node.active_lod != active_lod {
                node.active_lod = active_lod;
            }
        }

        if let Some((visible, mesh_update)) = render_update {
            if let Some((binding, flags)) = mesh_update {
                let mat_handles = || {
                    binding
                        .materials
                        .iter()
                        .map(|opt| opt.map(|u| store.material_handle(u)))
                        .collect()
                };
                if let Some(mut mr) = world.ecs.get_mut::<MeshRenderer>(entity) {
                    if mr.mesh.uid != binding.mesh {
                        mr.mesh = store.mesh_handle(binding.mesh);
                    }
                    if !mr
                        .materials
                        .iter()
                        .map(|m| m.map(|h| h.uid))
                        .eq(binding.materials.iter().copied())
                    {
                        mr.materials = mat_handles();
                    }
                } else {
                    world.ecs.entity_mut(entity).insert(MeshRenderer {
                        mesh: store.mesh_handle(binding.mesh),
                        materials: mat_handles(),
                        cast_shadow: flags.cast_shadow,
                        receive_shadow: flags.receive_shadow,
                        lightmap: flags.lightmap,
                        reflection_plane: flags.reflection_plane,
                        render_layer_mask: flags.render_layer_mask,
                    });
                }
                commit_binding(world, entity, Some(binding));
            } else if !visible {
                commit_binding(world, entity, None);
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

    // Pass 4: Renderers without a LOD component use the same preparation and
    // retain their committed handles while a replacement streams in.
    let non_lod_entities: Vec<Entity> = world
        .ecs
        .query_filtered::<Entity, (With<MeshRenderer>, Without<LodCutNode>)>()
        .iter(&world.ecs)
        .collect();

    for entity in non_lod_entities {
        let load_mode = world
            .ecs
            .get::<AssetLoadMode>(entity)
            .copied()
            .unwrap_or(AssetLoadMode::Auto);
        let visible = world.ecs.get::<Visibility>(entity).is_none_or(|v| v.0);
        let data_layer_ok = active(&world.ecs, entity);
        let display = visible
            && world
                .ecs
                .get::<MeshRenderer>(entity)
                .is_some_and(|mr| bindings.views.draws(mr.render_layer_mask, mr.cast_shadow));
        let enabled = data_layer_ok && (display || load_mode == AssetLoadMode::AlwaysResident);
        let priority = if load_mode == AssetLoadMode::AlwaysResident {
            PRIORITY_HIGH
        } else {
            PRIORITY_NORMAL
        };
        let prepared = enabled
            .then(|| bindings.prepare(world, entity, &[(0, priority)]).pop())
            .flatten()
            .map(|(_, p)| p);
        let desired = prepared
            .as_ref()
            .filter(|_| load_mode != AssetLoadMode::OnDemand)
            .map_or(&[][..], |p| p.assets.as_slice());
        let ready = prepared.as_ref().is_some_and(|p| {
            if load_mode == AssetLoadMode::OnDemand {
                p.ready(lifecycle)
            } else {
                p.ready_or_refresh(priority, store, lifecycle)
            }
        });
        let retained = if !ready && !desired.is_empty() {
            world
                .ecs
                .get::<MeshBinding>(entity)
                .and_then(|v| v.0.clone())
                .filter(|p| p.ready(lifecycle))
        } else {
            None
        };
        if world.ecs.get::<EntityAssetLeases>(entity).is_none() {
            world
                .ecs
                .entity_mut(entity)
                .insert(EntityAssetLeases::default());
        }
        let mut holder = world.ecs.get_mut::<EntityAssetLeases>(entity).unwrap();
        if !leases_match(&holder.leases, desired, retained.as_deref()) {
            extend_leases(&mut holder.leases, desired, priority, lifecycle);
            trim_leases(&mut holder.leases, desired, retained.as_deref(), lifecycle);
        }
        if retained.is_none() {
            commit_binding(world, entity, prepared.filter(|_| ready));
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
            materials: vec![],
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
        tier.materials = vec![None, Some(missing)];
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
            let mr = world.ecs.get::<MeshRenderer>(entity).unwrap();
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
        assert_eq!(
            lifecycle
                .entry(body, ResourceKind::Material)
                .unwrap()
                .ref_count,
            1
        );
        world.ecs.entity_mut(entity).insert(AssetLoadMode::OnDemand);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert_eq!(current(&world), (near, vec![body, prop]));
        assert!(world.ecs.get::<Visibility>(entity).unwrap().0);
        assert_eq!(
            lifecycle.entry(near, ResourceKind::Mesh).unwrap().ref_count,
            0
        );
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
