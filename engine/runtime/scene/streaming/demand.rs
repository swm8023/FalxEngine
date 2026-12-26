//! File mounting and resource use have different lifetimes. Diff each consumer's
//! declarations, acquiring replacements before releasing old references.
use super::{DataLayerMembership, LevelActivity, PRIORITY_HIGH, WorldStreamingState};
use crate::{
    ecs::{Component, EcsWorld, Entity, Resource},
    fileloader::uid::{AssetUid, ResourceKind as Kind},
    residency::{
        AssetGroupProgress, AssetLease, AssetLifecycleManager, AssetResidencyState, HardAssetRef,
    },
    scene::{
        AssetStore, EntityAssetLeases, Environment, LodCutNode, TransformAnimator, World,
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

#[derive(Default, Resource)]
struct Demands {
    leases: HashMap<Key, AssetLease>,
    operation: HashMap<(AssetUid, Kind), bool>,
    images: HashMap<Entity, AssetUid>,
    geometry: HashMap<(AssetUid, Kind), Vec<(Entity, Option<u8>)>>,
}

pub(crate) fn active(ecs: &EcsWorld, e: Entity) -> bool {
    ecs.get::<LevelActivity>(e).is_none_or(|a| a.0)
        && ecs.get::<super::SourceActivity>(e).is_none_or(|a| a.0)
        && ecs.get::<DataLayerMembership>(e).is_none_or(|m| {
            ecs.get_resource::<WorldStreamingState>()
                .is_none_or(|s| s.layers_match_active(&m.layer_ids))
        })
}

pub fn reconcile(world: &mut World, store: &AssetStore, mgr: &mut AssetLifecycleManager) {
    let ecs = &mut world.ecs;
    let mut state = ecs.remove_resource::<Demands>().unwrap_or_default();
    state.operation.clear();
    let mut wanted = HashSet::<Key>::new();
    for (e, hard) in ecs.query::<(Entity, &RequiredAssets)>().iter(ecs) {
        for (asset, kind) in &hard.0 {
            wanted.insert((e, Usage::Hard, asset.uid(), *kind));
        }
    }
    for (e, env) in ecs.query::<(Entity, &Environment)>().iter(ecs) {
        if active(ecs, e)
            && let Some(ibl) = env.ibl
        {
            wanted.insert((e, Usage::Environment, ibl.uid, Kind::Ibl));
        }
    }
    for (e, animator, current) in ecs
        .query::<(Entity, &TransformAnimator, Option<&BoundClip>)>()
        .iter(ecs)
    {
        if animator.playing && active(ecs, e) {
            wanted.insert((e, Usage::Animation, animator.clip.uid, Kind::AnimationClip));
            if let Some(clip) = current {
                wanted.insert((e, Usage::Animation, clip.0, Kind::AnimationClip));
            }
        }
    }
    if let Some(mut play) = ecs.remove_resource::<PlayDemands>() {
        for (e, uid, kind) in play.sampling.drain() {
            if ecs.entities().contains(e) {
                wanted.insert((e, Usage::Sample, uid, kind));
            }
        }
        play.groups.retain(|key, owner| {
            if owner.is_some_and(|e| !ecs.entities().contains(e)) {
                mgr.release_group(key);
                return false;
            }
            true
        });
        for &uid in &play.pages {
            wanted.insert((Entity::PLACEHOLDER, Usage::Page, uid, Kind::UiLayout));
        }
        for (e, doc) in ecs.query::<(Entity, &UiDocument)>().iter(ecs) {
            if active(ecs, e) {
                wanted.insert((e, Usage::Page, doc.asset, Kind::UiLayout));
            }
        }
        for (e, list) in ecs.query::<(Entity, &Behaviors)>().iter(ecs) {
            if active(ecs, e) {
                for binding in list.bindings.iter().filter(|b| b.enabled) {
                    wanted.insert((e, Usage::Behavior, binding.behavior, Kind::Behavior));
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
                                wanted.insert((e, Usage::Hard, uid, kind));
                            }
                        }
                    }
                }
            }
        }
        ecs.insert_resource(play);
    }
    let previous = std::mem::take(&mut state.images);
    for (e, node, image, text) in ecs
        .query::<(Entity, &UiComputedNode, Option<&UiImage>, Option<&UiText>)>()
        .iter(ecs)
    {
        if !node.visible {
            continue;
        }
        if let Some(img) = image.filter(|img| !img.texture.is_nil() && img.tint[3] > 0.001) {
            wanted.insert((e, Usage::Image, img.texture, Kind::Texture));
            if mgr.is_gpu_ready(img.texture, Kind::Texture) {
                state.images.insert(e, img.texture);
            } else if let Some(&old) = previous.get(&e) {
                wanted.insert((e, Usage::Image, old, Kind::Texture));
                state.images.insert(e, old);
            }
        }
        if let Some(uid) = text.and_then(|t| t.font) {
            wanted.insert((e, Usage::Text, uid, Kind::Font));
        }
    }

    for &key @ (_, usage, uid, kind) in &wanted {
        if uid.is_nil() {
            continue;
        }
        let gpu = matches!(usage, Usage::Image | Usage::Environment);
        state.leases.entry(key).or_insert_with(|| {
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
            *state.operation.entry((uid, kind)).or_default() |= gpu;
        }
    }
    state.leases.retain(|k, lease| {
        if wanted.contains(k) {
            return true;
        }
        mgr.release_lease(*lease);
        false
    });
    state.geometry.clear();
    let mut include = |entity: Entity, tier: Option<u8>, lease: &AssetLease, required: bool| {
        state
            .geometry
            .entry((lease.uid, lease.kind))
            .or_default()
            .push((entity, tier));
        if !required {
            return;
        }
        state.operation.insert(
            (lease.uid, lease.kind),
            matches!(lease.kind, Kind::Mesh | Kind::Texture | Kind::Ibl),
        );
    };
    for (e, fixed) in ecs.query::<(Entity, &EntityAssetLeases)>().iter(ecs) {
        for lease in &fixed.leases {
            include(e, None, lease, true);
        }
    }
    for (e, node) in ecs.query::<(Entity, &LodCutNode)>().iter(ecs) {
        for (tier, leases) in &node.leased_lods {
            for lease in leases {
                include(e, Some(*tier), lease, node.target_lod == Some(*tier));
            }
        }
    }
    ecs.insert_resource(state);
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
    for (&(uid, _), owners) in &d.geometry {
        for &(e, tier) in owners {
            add(
                uid,
                e,
                tier.map_or_else(|| "MeshRenderer".into(), |i| format!("LOD{i}")),
            );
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
    ecs.get_resource::<Demands>()
        .is_some_and(|state| state.operation.contains_key(&(uid, kind)))
}

/// Scene preparation excludes other worlds, unrelated prefetches and page images.
pub fn scene_progress(ecs: &EcsWorld, mgr: &AssetLifecycleManager) -> AssetGroupProgress {
    let mut out = AssetGroupProgress::default();
    let Some(state) = ecs.get_resource::<Demands>() else {
        return out;
    };
    for (&(uid, kind), &gpu) in &state.operation {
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
    ecs.get_resource::<Demands>()?.images.get(&entity).copied()
}

pub(crate) fn retry_scene(ecs: &EcsWorld, mgr: &mut AssetLifecycleManager) {
    if let Some(state) = ecs.get_resource::<Demands>() {
        for &(uid, kind) in state.operation.keys() {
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
        reconcile(&mut world, &store, &mut mgr);
        reconcile(&mut world, &store, &mut mgr);
        assert!(
            matches!(mgr.drain_actions().as_slice(),[LifecycleAction::RequestLoad{uid,..}] if *uid==a)
        );
        assert_eq!(mgr.entry(a, Kind::Mesh).unwrap().gpu_refs, 0);
        world.ecs.get_mut::<RequiredAssets>(e).unwrap().0[0].0 = HardAssetRef::new(b);
        reconcile(&mut world, &store, &mut mgr);
        assert_eq!(mgr.entry(a, Kind::Mesh).unwrap().ref_count, 0);
        assert_eq!(mgr.entry(b, Kind::Mesh).unwrap().ref_count, 1);
        world.ecs.entity_mut(e).remove::<RequiredAssets>();
        reconcile(&mut world, &store, &mut mgr);
        assert_eq!(mgr.stats().active_leases, 0);
        world
            .ecs
            .entity_mut(e)
            .insert(RequiredAssets(vec![(HardAssetRef::new(a), Kind::Mesh)]));
        reconcile(&mut world, &store, &mut mgr);
        world.ecs.despawn(e);
        reconcile(&mut world, &store, &mut mgr);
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
        reconcile(&mut world, &store, &mut mgr);
        assert!(mgr.entry(a, Kind::Texture).is_none());
        assert_eq!(mgr.entry(rig, Kind::Mesh).unwrap().gpu_refs, 0);
        world.ecs.get_mut::<UiComputedNode>(e).unwrap().visible = true;
        reconcile(&mut world, &store, &mut mgr);
        assert_eq!(mgr.entry(rig, Kind::Mesh).unwrap().ref_count, 0);
        for uid in [a, b] {
            mgr.on_gpu_event(GpuResidencyEvent::Ready {
                uid,
                kind: Kind::Texture,
                version: 1,
                vram_bytes: 8,
            });
            reconcile(&mut world, &store, &mut mgr);
            assert_eq!(bound_image(&world.ecs, e), Some(uid));
            if uid == a {
                world.ecs.get_mut::<UiImage>(e).unwrap().texture = b;
                reconcile(&mut world, &store, &mut mgr);
                assert_eq!(bound_image(&world.ecs, e), Some(a));
            }
        }
        assert_eq!(mgr.entry(a, Kind::Texture).unwrap().ref_count, 0);
        assert_eq!(scene_progress(&world.ecs, &mgr).total, 0);
        world.release_all_leases(&mut mgr);
        assert_eq!(mgr.stats().active_leases, 0);
    }
}
