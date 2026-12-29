//! File mounting and resource use have different lifetimes. Diff each consumer's
//! declarations, acquiring replacements before releasing old references.
pub use super::active;
use super::{Activity, PRIORITY_HIGH, lod_cut::LightmapLease};
use crate::{
    ecs::{
        Component, EcsWorld, Entity, IntoScheduleConfigs, Query, Ref, RemovedComponents, Res,
        ResMut, Resource,
    },
    fileloader::uid::{AssetUid, ResourceKind as Kind},
    residency::{
        AssetGroupProgress, AssetLease, AssetLifecycleManager, AssetResidencyState, HardAssetRef,
    },
    scene::{
        AssetStore, EntityAssetLeases, Environment, LodLeases, LodState, TransformAnimator, World,
        animation::BoundClip,
        components::{Behaviors, UiDocument},
    },
    ui::{UiComputedNode, UiImage, UiText},
};
use std::collections::{HashMap, HashSet};

/// Required references installed with the owning entity, independent of visibility.
#[derive(Component, Default)]
pub struct RequiredAssets(pub Vec<(HardAssetRef<()>, Kind)>);

#[derive(Resource, Default)]
pub(crate) struct PlayDemands {
    pub pages: HashSet<AssetUid>,
    pub sampling: HashSet<(Entity, AssetUid, Kind)>,
    pub groups: HashMap<String, Option<Entity>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Usage {
    Hard,
    Environment,
    Animation,
    Sample,
    Page,
    Behavior,
    Image,
    Text,
}

type Key = (Entity, Usage, AssetUid, Kind);
type AssetKey = (AssetUid, Kind);
type TargetCounts = crate::foundation::collections::HashMap<AssetKey, usize>;

#[derive(Default, Resource)]
struct Demands {
    leases: HashMap<Key, AssetLease>,
    wanted: HashSet<Key>,
    operation: HashMap<AssetKey, bool>,
    geometry: TargetCounts,
    departed: Departed,
}

impl Demands {
    fn operation_assets(&self) -> impl Iterator<Item = (AssetKey, bool)> + '_ {
        self.geometry
            .keys()
            .map(|&key| {
                let gpu = matches!(key.1, Kind::Mesh | Kind::Texture | Kind::Ibl)
                    || self.operation.get(&key).copied().unwrap_or_default();
                (key, gpu)
            })
            .chain(self.operation.iter().filter_map(|(&key, &gpu)| {
                (!self.geometry.contains_key(&key)).then_some((key, gpu))
            }))
    }
}

// Each producer owns its buffer. Merging in a fixed order keeps lease and
// request order independent of the executor's completion order.
#[derive(Default, Resource)]
struct HardRequests(Vec<Key>);
#[derive(Default, Resource)]
struct EnvironmentRequests(Vec<Key>);
#[derive(Default, Resource)]
struct AnimationRequests(Vec<Key>);
#[derive(Default, Resource)]
struct PlayRequests(Vec<Key>, Vec<String>);
#[derive(Default, Resource)]
struct BehaviorRequests(Vec<Key>);
#[derive(Default, Resource)]
struct UiRequests(Vec<Key>, HashMap<Entity, AssetUid>);

pub(crate) fn init(ecs: &mut EcsWorld) {
    ecs.init_resource::<HardRequests>();
    ecs.init_resource::<EnvironmentRequests>();
    ecs.init_resource::<AnimationRequests>();
    ecs.init_resource::<PlayRequests>();
    ecs.init_resource::<BehaviorRequests>();
    ecs.init_resource::<UiRequests>();
    ecs.init_resource::<Demands>();
}

fn hard_demand(hard: Query<(Entity, &RequiredAssets)>, mut out: ResMut<HardRequests>) {
    out.0.clear();
    for (e, list) in &hard {
        out.0.extend(
            list.0
                .iter()
                .map(|(asset, kind)| (e, Usage::Hard, asset.uid(), *kind)),
        );
    }
}

fn environment_demand(
    env: Query<(Entity, &Environment)>,
    activity: Activity,
    mut out: ResMut<EnvironmentRequests>,
) {
    out.0.clear();
    for (e, env) in &env {
        if activity.active(e)
            && let Some(ibl) = env.ibl
        {
            out.0.push((e, Usage::Environment, ibl.uid, Kind::Ibl));
        }
    }
}

fn animation_demand(
    animators: Query<(Entity, &TransformAnimator, Option<&BoundClip>)>,
    characters: Query<(
        Entity,
        &crate::animation::CharacterAnimator,
        Option<&crate::animation::RuntimeAnimator>,
    )>,
    store: Res<AssetStore>,
    activity: Activity,
    mut out: ResMut<AnimationRequests>,
) {
    out.0.clear();
    for (e, actor, current) in &characters {
        if !activity.active(e) || actor.graph.is_nil() {
            continue;
        }
        out.0
            .push((e, Usage::Animation, actor.graph, Kind::AnimationGraph));
        let requested = store.get_animation_graph_by_uid(actor.graph);
        if let Some((_, program)) = &requested {
            out.0.extend(
                program
                    .assets()
                    .map(|(uid, kind)| (e, Usage::Animation, uid, kind)),
            );
        }
        if let Some(bound) = current {
            let program = bound.player.program();
            if requested
                .as_ref()
                .is_some_and(|(_, p)| std::ptr::eq(&**p, program))
            {
                continue;
            }
            out.0.push((
                e,
                Usage::Animation,
                program.source.uid,
                Kind::AnimationGraph,
            ));
            out.0.extend(
                program
                    .assets()
                    .map(|(uid, kind)| (e, Usage::Animation, uid, kind)),
            );
        }
    }
    for (e, animator, current) in &animators {
        if animator.playing && activity.active(e) {
            out.0
                .push((e, Usage::Animation, animator.clip.uid, Kind::AnimationClip));
            if let Some(uid) = current.and_then(BoundClip::uid) {
                out.0.push((e, Usage::Animation, uid, Kind::AnimationClip));
            }
        }
    }
}

fn play_demand(
    play: Option<ResMut<PlayDemands>>,
    alive: Query<()>,
    docs: Query<(Entity, &UiDocument)>,
    activity: Activity,
    mut out: ResMut<PlayRequests>,
) {
    let PlayRequests(wanted, retired) = &mut *out;
    wanted.clear();
    retired.clear();
    let Some(mut play) = play else { return };
    for (e, uid, kind) in play.sampling.drain() {
        if activity.active(e) {
            wanted.push((e, Usage::Sample, uid, kind));
        }
    }
    play.groups.retain(|key, owner| {
        if owner.is_some_and(|e| !alive.contains(e)) {
            retired.push(key.clone());
            return false;
        }
        true
    });
    for &uid in &play.pages {
        wanted.push((Entity::PLACEHOLDER, Usage::Page, uid, Kind::UiLayout));
    }
    for (e, doc) in &docs {
        if activity.active(e) {
            wanted.push((e, Usage::Page, doc.asset, Kind::UiLayout));
        }
    }
}

fn behavior_demand(
    play: Option<Res<PlayDemands>>,
    store: Res<AssetStore>,
    behaviors: Query<(Entity, &Behaviors)>,
    activity: Activity,
    mut out: ResMut<BehaviorRequests>,
) {
    out.0.clear();
    if play.is_none() {
        return;
    }
    for (e, list) in &behaviors {
        if !activity.active(e) {
            continue;
        }
        for binding in list.bindings.iter().filter(|b| b.enabled) {
            out.0
                .push((e, Usage::Behavior, binding.behavior, Kind::Behavior));
            if let Some((_, data)) = store.get_behavior_by_uid(binding.behavior) {
                for field in &data.properties {
                    if let Some(kind) = crate::gameplay::properties::hard_kind(&field.kind)
                        && let Some(value) = binding
                            .overrides
                            .get(&field.name)
                            .or(field.default.as_ref())
                        && let Some(uid) = value["asset"]
                            .as_str()
                            .and_then(|v| AssetUid::parse(v).ok())
                    {
                        out.0.push((e, Usage::Hard, uid, kind));
                    }
                }
            }
        }
    }
}

fn ui_demand(
    nodes: Query<(Entity, &UiComputedNode, Option<&UiImage>, Option<&UiText>)>,
    activity: Activity,
    mgr: Res<AssetLifecycleManager>,
    mut out: ResMut<UiRequests>,
) {
    let UiRequests(wanted, images) = &mut *out;
    wanted.clear();
    for (e, node, image, text) in &nodes {
        if !node.visible || !activity.active(e) {
            continue;
        }
        if let Some(img) = image.filter(|img| !img.texture.is_nil() && img.tint[3] > 0.001) {
            wanted.push((e, Usage::Image, img.texture, Kind::Texture));
            if mgr.is_gpu_ready(img.texture, Kind::Texture) {
                images.insert(e, img.texture);
            } else if let Some(&old) = images.get(&e) {
                wanted.push((e, Usage::Image, old, Kind::Texture));
            }
        }
        if let Some(uid) = text.and_then(|t| t.font) {
            wanted.push((e, Usage::Text, uid, Kind::Font));
        }
    }
    images.retain(|e, _| {
        nodes.get(*e).is_ok_and(|(_, n, img, _)| {
            n.visible
                && activity.active(*e)
                && img.is_some_and(|i| !i.texture.is_nil() && i.tint[3] > 0.001)
        })
    });
}

#[derive(crate::ecs::system::SystemParam)]
struct Requests<'w> {
    hard: Res<'w, HardRequests>,
    environment: Res<'w, EnvironmentRequests>,
    animation: Res<'w, AnimationRequests>,
    play: Res<'w, PlayRequests>,
    behavior: Res<'w, BehaviorRequests>,
    ui: Res<'w, UiRequests>,
}

fn reconcile(
    requests: Requests,
    work: Option<Res<super::lod_cut::BindingWork>>,
    store: Res<AssetStore>,
    mut mgr: ResMut<AssetLifecycleManager>,
    mut state: ResMut<Demands>,
) {
    let Demands {
        wanted,
        leases,
        operation,
        ..
    } = &mut *state;
    operation.clear();
    if let Some(work) = work {
        operation.extend(
            work.lightmaps
                .keys()
                .map(|&uid| ((uid, Kind::Texture), true)),
        );
    }
    wanted.clear();
    for &key @ (_, usage, uid, kind) in [
        &requests.hard.0,
        &requests.environment.0,
        &requests.animation.0,
        &requests.play.0,
        &requests.behavior.0,
        &requests.ui.0,
    ]
    .into_iter()
    .flatten()
    {
        if uid.is_nil() || !wanted.insert(key) {
            continue;
        }
        let gpu = matches!(usage, Usage::Image | Usage::Environment);
        leases.entry(key).or_insert_with(|| {
            if !mgr.is_cpu_or_gpu_ready(uid, kind)
                && let Some(version) = store.resident_version(kind, uid)
            {
                mgr.on_cpu_ready(uid, kind, version, store.cpu_bytes_of(kind, uid));
            }
            if gpu {
                mgr.acquire_lease(uid, kind, PRIORITY_HIGH, true)
            } else {
                mgr.acquire_cpu_lease(uid, kind, PRIORITY_HIGH, true)
            }
        });
        if !matches!(
            usage,
            Usage::Image | Usage::Text | Usage::Page | Usage::Sample
        ) {
            *operation.entry((uid, kind)).or_default() |= gpu;
        }
    }
    for key in &requests.play.1 {
        mgr.release_group(key);
    }
    leases.retain(|k, lease| {
        if wanted.contains(k) {
            return true;
        }
        mgr.release_lease(*lease);
        false
    });
}

fn target_keys(node: &LodLeases, target: Option<u8>) -> impl Iterator<Item = AssetKey> + '_ {
    target
        .and_then(|lod| node.leased_lods.iter().find(|(tier, _)| *tier == lod))
        .into_iter()
        .flat_map(|(_, leases)| leases.iter().map(|l| (l.uid, l.kind)))
}

/// A Cell retires its receipts before the ECS removal events become visible.
/// Preserve just their target deltas until the next geometry progress pass.
#[derive(Default)]
pub(in crate::scene) struct Departed {
    fixed: usize,
    lods: usize,
    keys: Vec<AssetKey>,
}

impl Departed {
    pub(in crate::scene) fn lod(&mut self, node: &LodLeases, target: Option<u8>) {
        self.lods += 1;
        self.keys.extend(target_keys(node, target));
    }

    pub(in crate::scene) fn fixed(&mut self, holder: &EntityAssetLeases) {
        self.fixed += 1;
        self.keys
            .extend(holder.leases.iter().map(|l| (l.uid, l.kind)));
    }

    pub(in crate::scene) fn submit(self, ecs: &mut EcsWorld) {
        if let Some(mut state) = ecs.get_resource_mut::<Demands>() {
            let batch = &mut state.departed;
            batch.fixed += self.fixed;
            batch.lods += self.lods;
            batch.keys.extend(self.keys);
        }
    }
}

/// One frame's edits to the distinct target set. The authoritative receipts
/// stay on the entity. No permanent per-entity copy or reverse index.
#[derive(Default)]
pub(super) struct TargetChanges {
    synced: bool,
    incremental: bool,
    edited_fixed: usize,
    removed: Vec<AssetKey>,
    added: Vec<AssetKey>,
}

impl TargetChanges {
    pub(super) fn begin(&mut self) {
        self.incremental = std::mem::take(&mut self.synced);
        self.edited_fixed = 0;
        self.removed.clear();
        self.added.clear();
    }

    pub(super) fn before(&mut self, node: &LodLeases, target: Option<u8>) {
        if self.incremental {
            self.removed.extend(target_keys(node, target));
        }
    }

    // Inactive fixed receivers retain an empty holder. Account for both
    // suspension and resume without recounting all other geometry receipts.
    pub(super) fn before_fixed(&mut self, holder: &EntityAssetLeases) {
        if self.incremental {
            self.edited_fixed += 1;
            self.removed
                .extend(holder.leases.iter().map(|l| (l.uid, l.kind)));
        }
    }

    pub(super) fn after(&mut self, node: &LodLeases, target: Option<u8>) {
        if self.incremental {
            self.added.extend(target_keys(node, target));
        }
    }

    fn apply(&self, target: &mut TargetCounts, departed: &Departed) -> bool {
        // A teleport can retire the whole district. Recounting the small
        // remainder then costs less than chasing every departed receipt.
        if departed.keys.len() > target.len() {
            return false;
        }
        for key in self.removed.iter().chain(&departed.keys) {
            let Some(count) = target.get_mut(key) else {
                // The progress resource may have been reset independently.
                return false;
            };
            *count -= 1;
            if *count == 0 {
                target.remove(key);
            }
        }
        for &key in &self.added {
            *target.entry(key).or_default() += 1;
        }
        true
    }
}

fn geometry_progress(
    mut state: ResMut<Demands>,
    work: Option<ResMut<super::lod_cut::BindingWork>>,
    mut removed_fixed: RemovedComponents<EntityAssetLeases>,
    mut removed_lod: RemovedComponents<LodLeases>,
    fixed: Query<(Entity, Ref<EntityAssetLeases>)>,
    lods: Query<(&LodLeases, &LodState)>,
) {
    // Unknown removals and external receipt edits still require a recount.
    let Demands {
        geometry: target,
        departed,
        ..
    } = &mut *state;
    let known = removed_fixed.len() == departed.fixed && removed_lod.len() == departed.lods;
    removed_fixed.clear();
    removed_lod.clear();
    let mut synced = false;
    if let Some(mut work) = work {
        let edits = &mut work.targets;
        edits.synced = true;
        if std::mem::take(&mut edits.incremental) && known {
            let mut changed = 0;
            super::activity::visit_changed(&fixed, |_, holder, added| {
                changed += usize::from(!added);
                edits
                    .added
                    .extend(holder.leases.iter().map(|l| (l.uid, l.kind)));
            });
            synced = changed == edits.edited_fixed && edits.apply(target, departed);
        }
    }
    departed.fixed = 0;
    departed.lods = 0;
    departed.keys.clear();
    if synced {
        return;
    }
    target.clear();
    for (_, mesh) in &fixed {
        for lease in &mesh.leases {
            *target.entry((lease.uid, lease.kind)).or_default() += 1;
        }
    }
    for (node, state) in &lods {
        for key in target_keys(node, state.target_lod()) {
            *target.entry(key).or_default() += 1;
        }
    }
}

pub(crate) fn systems() -> crate::ecs::schedule::ScheduleConfigs<crate::ecs::system::ScheduleSystem>
{
    (
        (
            hard_demand,
            environment_demand,
            animation_demand,
            play_demand,
            behavior_demand,
            ui_demand,
            geometry_progress,
        ),
        reconcile,
    )
        .chain()
}

#[cfg(test)]
pub(crate) use reconcile_standalone as test_reconcile;

pub(crate) fn reconcile_standalone(
    world: &mut World,
    store: &AssetStore,
    mgr: &mut AssetLifecycleManager,
) {
    let ecs = &mut world.ecs;
    init(ecs);
    super::StreamingActivitySystem(ecs);
    let previous_store = ecs.remove_resource::<AssetStore>();
    let previous_life = ecs.remove_resource::<AssetLifecycleManager>();
    ecs.insert_resource(store.clone());
    ecs.insert_resource(std::mem::take(mgr));
    let mut schedule = super::Scratch::<crate::ecs::Schedule>::take(ecs).unwrap_or_else(|| {
        let mut schedule = Box::new(crate::ecs::Schedule::default());
        schedule.add_systems(systems());
        schedule
    });
    schedule.run(ecs);
    super::Scratch::put(ecs, schedule);
    *mgr = ecs.remove_resource().unwrap();
    ecs.remove_resource::<AssetStore>();
    if let Some(store) = previous_store {
        ecs.insert_resource(store);
    }
    if let Some(life) = previous_life {
        ecs.insert_resource(life);
    }
}

/// Create human-readable ownership paths only for an explicit inspection.
pub fn describe(world: &World) -> HashMap<AssetUid, Vec<String>> {
    let mut out = HashMap::<AssetUid, Vec<String>>::new();
    let Some(d) = world.ecs.get_resource::<Demands>() else {
        return out;
    };
    let mut add = |uid: AssetUid, e: Entity, role: String| {
        let path = world
            .instance_path(e)
            .map(|p| p.iter().map(u32::to_string).collect::<Vec<_>>().join("/"))
            .unwrap_or_else(|| format!("{e:?}"));
        out.entry(uid)
            .or_default()
            .push(format!("{} / {path} · {role}", world.instance_id.0));
    };
    for &(e, role, uid, _) in d.leases.keys() {
        add(uid, e, format!("{role:?}"));
    }
    if let Some(mut query) = world.ecs.try_query::<(Entity, &LightmapLease)>() {
        for (entity, holder) in query.iter(&world.ecs) {
            if let Some(lease) = holder.0 {
                add(lease.uid, entity, "Lightmap".into());
            }
        }
    }
    if let Some(mut query) = world.ecs.try_query::<(Entity, &EntityAssetLeases)>() {
        for (entity, mesh) in query.iter(&world.ecs) {
            for lease in &mesh.leases {
                add(lease.uid, entity, "MeshRenderer".into());
            }
        }
    }
    if let Some(mut query) = world.ecs.try_query::<(Entity, &LodLeases)>() {
        for (entity, node) in query.iter(&world.ecs) {
            for (tier, leases) in &node.leased_lods {
                for lease in leases {
                    add(lease.uid, entity, format!("LOD{tier}"));
                }
            }
        }
    }
    for paths in out.values_mut() {
        paths.sort();
        paths.dedup();
    }
    out
}

/// Membership is computed by the same pass as scene progress. Inspection never
/// walks the scene or starts a new read.
pub fn in_operation(ecs: &EcsWorld, uid: AssetUid, kind: Kind) -> bool {
    ecs.get_resource::<Demands>().is_some_and(|state| {
        state.operation.contains_key(&(uid, kind)) || state.geometry.contains_key(&(uid, kind))
    })
}

/// Scene preparation excludes other worlds, unrelated prefetches and page images.
pub fn scene_progress(ecs: &EcsWorld, mgr: &AssetLifecycleManager) -> AssetGroupProgress {
    let mut out = AssetGroupProgress::default();
    let Some(state) = ecs.get_resource::<Demands>() else {
        return out;
    };
    for ((uid, kind), gpu) in state.operation_assets() {
        out.total += 1;
        let cpu = mgr.is_cpu_or_gpu_ready(uid, kind);
        out.cpu_ready += usize::from(cpu);
        out.gpu_ready += usize::from(if gpu {
            mgr.is_gpu_ready(uid, kind)
        } else {
            cpu
        });
        if mgr.entry(uid, kind).is_some_and(|e| {
            matches!(e.state, AssetResidencyState::Failed { .. }) || gpu && e.gpu_failure.is_some()
        }) {
            out.failed += 1;
            out.required_failed += 1;
        }
    }
    out
}

pub(crate) fn bound_image(ecs: &EcsWorld, entity: Entity) -> Option<AssetUid> {
    ecs.get_resource::<UiRequests>()?.1.get(&entity).copied()
}

pub(crate) fn retry_scene(ecs: &EcsWorld, mgr: &mut AssetLifecycleManager) {
    if let Some(state) = ecs.get_resource::<Demands>() {
        for ((uid, kind), _) in state.operation_assets() {
            mgr.retry_failed(uid, kind);
        }
    }
}

pub(crate) fn release(ecs: &mut EcsWorld, mgr: &mut AssetLifecycleManager) {
    if let Some(state) = ecs.remove_resource::<Demands>() {
        for lease in state.leases.into_values() {
            mgr.release_lease(lease);
        }
    }
    if let Some(play) = ecs.remove_resource::<PlayDemands>() {
        for key in play.groups.keys() {
            mgr.release_group(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        foundation::WorldId,
        residency::{GpuResidencyEvent, LifecycleAction},
        scene::Visibility,
    };
    fn id(name: &str) -> AssetUid {
        AssetUid::deterministic("stream-demand", name)
    }

    #[test]
    fn shared_geometry_counts_once_and_only_the_target_lod_gates_progress() {
        let mut world = World::new(WorldId(2));
        let store = AssetStore::default();
        let mut mgr = AssetLifecycleManager::default();
        let a = id("shared");
        let b = id("prefetched");
        let fixed = world
            .ecs
            .spawn((
                EntityAssetLeases {
                    leases: vec![mgr.acquire_lease(a, Kind::Mesh, 1, false)],
                },
                RequiredAssets(vec![(HardAssetRef::new(a), Kind::Mesh)]),
            ))
            .id();
        let lod = world
            .ecs
            .spawn((
                {
                    let mut state = LodState::default();
                    state.set_target(Some(0));
                    state
                },
                LodLeases {
                    leased_lods: smallvec::smallvec![
                        (0, vec![mgr.acquire_lease(a, Kind::Mesh, 1, false)]),
                        (1, vec![mgr.acquire_lease(b, Kind::Mesh, 1, false)]),
                    ],
                    reported_ready_as_child: false,
                    reported_ready_as_proxy: false,
                },
            ))
            .id();
        mgr.on_cpu_ready(a, Kind::Mesh, 1, 16);
        test_reconcile(&mut world, &store, &mut mgr);
        test_reconcile(&mut world, &store, &mut mgr);
        let progress = scene_progress(&world.ecs, &mgr);
        assert_eq!(
            (progress.total, progress.cpu_ready, progress.gpu_ready),
            (1, 1, 0)
        );
        assert!(!in_operation(&world.ecs, b, Kind::Mesh));
        assert_eq!(
            describe(&world)[&b].len(),
            1,
            "prefetch is still inspectable"
        );

        world
            .ecs
            .get_mut::<LodState>(lod)
            .unwrap()
            .set_target(Some(1));
        test_reconcile(&mut world, &store, &mut mgr);
        assert_eq!(scene_progress(&world.ecs, &mgr).total, 2);
        world.despawn_entity_tree(fixed, Some(&mut mgr));
        test_reconcile(&mut world, &store, &mut mgr);
        assert!(!in_operation(&world.ecs, a, Kind::Mesh));
        assert!(in_operation(&world.ecs, b, Kind::Mesh));
        assert_eq!(mgr.entry(a, Kind::Mesh).unwrap().ref_count, 1);
        world.despawn_entity_tree(lod, Some(&mut mgr));
        test_reconcile(&mut world, &store, &mut mgr);
        assert_eq!(scene_progress(&world.ecs, &mgr).total, 0);
        assert!(describe(&world).is_empty());
        assert_eq!(mgr.stats().active_leases, 0);
    }

    #[test]
    fn hard_refs_follow_entity_lifetime_even_when_hidden() {
        let mut world = World::new(WorldId(1));
        let store = AssetStore::default();
        let mut mgr = AssetLifecycleManager::default();
        let a = id("a");
        let b = id("b");
        let e = world
            .ecs
            .spawn((
                Visibility(false),
                RequiredAssets(vec![
                    (HardAssetRef::new(a), Kind::Mesh),
                    (HardAssetRef::new(AssetUid::NIL), Kind::Mesh),
                ]),
            ))
            .id();
        test_reconcile(&mut world, &store, &mut mgr);
        test_reconcile(&mut world, &store, &mut mgr);
        assert!(
            matches!(mgr.drain_actions().as_slice(),[LifecycleAction::RequestLoad{uid,..}] if *uid==a)
        );
        assert_eq!(mgr.entry(a, Kind::Mesh).unwrap().gpu_refs, 0);
        world.ecs.get_mut::<RequiredAssets>(e).unwrap().0[0].0 = HardAssetRef::new(b);
        test_reconcile(&mut world, &store, &mut mgr);
        assert_eq!(mgr.entry(a, Kind::Mesh).unwrap().ref_count, 0);
        assert_eq!(mgr.entry(b, Kind::Mesh).unwrap().ref_count, 1);
        world.ecs.entity_mut(e).remove::<RequiredAssets>();
        test_reconcile(&mut world, &store, &mut mgr);
        assert_eq!(mgr.stats().active_leases, 0);
        world
            .ecs
            .entity_mut(e)
            .insert(RequiredAssets(vec![(HardAssetRef::new(a), Kind::Mesh)]));
        test_reconcile(&mut world, &store, &mut mgr);
        world.ecs.despawn(e);
        test_reconcile(&mut world, &store, &mut mgr);
        assert_eq!(mgr.stats().active_leases, 0);
    }

    #[test]
    fn hidden_page_and_pose_do_not_gate_the_viewport() {
        let mut world = World::new(WorldId(1));
        let store = AssetStore::default();
        let mut mgr = AssetLifecycleManager::default();
        let a = id("image");
        let b = id("next");
        let rig = id("rig");
        let e = world
            .ecs
            .spawn((
                UiComputedNode::default(),
                UiImage {
                    texture: a,
                    tint: [1.; 4],
                    scale_mode: crate::fileloader::cooked::UiImageScaleMode::Stretch,
                },
            ))
            .id();
        let mut p = PlayDemands::default();
        p.sampling.insert((e, rig, Kind::Mesh));
        world.ecs.insert_resource(p);
        test_reconcile(&mut world, &store, &mut mgr);
        assert!(mgr.entry(a, Kind::Texture).is_none());
        assert_eq!(mgr.entry(rig, Kind::Mesh).unwrap().gpu_refs, 0);
        world.ecs.get_mut::<UiComputedNode>(e).unwrap().visible = true;
        test_reconcile(&mut world, &store, &mut mgr);
        assert_eq!(mgr.entry(rig, Kind::Mesh).unwrap().ref_count, 0);
        for uid in [a, b] {
            mgr.on_gpu_event(GpuResidencyEvent::Ready {
                uid,
                kind: Kind::Texture,
                version: 1,
                vram_bytes: 8,
            });
            test_reconcile(&mut world, &store, &mut mgr);
            assert_eq!(bound_image(&world.ecs, e), Some(uid));
            if uid == a {
                world.ecs.get_mut::<UiImage>(e).unwrap().texture = b;
                test_reconcile(&mut world, &store, &mut mgr);
                assert_eq!(bound_image(&world.ecs, e), Some(a));
            }
        }
        assert_eq!(mgr.entry(a, Kind::Texture).unwrap().ref_count, 0);
        world
            .ecs
            .entity_mut(e)
            .insert(crate::scene::streaming::SourceActivity(false));
        world
            .ecs
            .resource_mut::<PlayDemands>()
            .sampling
            .insert((e, rig, Kind::Mesh));
        test_reconcile(&mut world, &store, &mut mgr);
        assert_eq!(mgr.entry(rig, Kind::Mesh).unwrap().ref_count, 0);
        assert_eq!(mgr.entry(b, Kind::Texture).unwrap().ref_count, 0);
        assert_eq!(bound_image(&world.ecs, e), None);
        assert_eq!(scene_progress(&world.ecs, &mgr).total, 0);
        world.release_all_leases(&mut mgr);
        assert_eq!(mgr.stats().active_leases, 0);
    }
}
