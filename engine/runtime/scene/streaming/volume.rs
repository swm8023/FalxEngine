//! Read-only placement resolution for listeners, binding targets and sources.
use super::demand;
mod index;
use crate::{
    ecs::{Component, DetectChanges, EcsWorld, Entity, Ref, Tick, prelude::ContiguousRef, query::QueryState},
    foundation::math::Vec3,
    scene::{
        Camera, EntityHandle, SoftEntityRef, Volume, VolumeListener, VolumeSampleMode, VolumeShape,
        VolumeShapeKind, World, WorldTransform,
    },
};
pub(crate) use index::{Index, QueryScratch};
pub use index::VolumeCandidate;

/// Runtime spawners supply a stable, unique key. It never enters a Record.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
#[component(summary_tick)]
pub struct RuntimeVolumeKey(pub u64);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VolumeSourceKey {
    Scene { placement: Vec<u32>, source_id: u32 },
    Runtime(u64),
}

/// Ascending order applies all globals first, then locals. Compare the
/// placement separately so a root source sorts before any child placement.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VolumeSortKey {
    pub local: bool,
    pub priority: i32,
    pub source: VolumeSourceKey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeFallback {
    AnchorUnavailable,
    MissingPosition,
}

/// `None` position means World sampling. The source is the entity actually
/// used, even when a requested Anchor temporarily fell back to Self.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VolumeSamplePoint {
    pub position: Option<Vec3>,
    pub source: Option<EntityHandle>,
    pub layer_mask: u32,
    pub fallback: Option<VolumeFallback>,
}

/// Tracks whether any `WorldTransform` or `Camera` changed in O(archetypes)
/// without exposing concrete `Camera`/`WorldTransform` types to `binding/`.
#[derive(Default)]
pub(crate) struct PositionTracker {
    transforms: Option<QueryState<Ref<'static, WorldTransform>>>,
    cameras: Option<QueryState<Ref<'static, Camera>>>,
    counts: [usize; 2],
}

impl PositionTracker {
    pub fn any_changed(&mut self, ecs: &mut EcsWorld, last_tick: Tick) -> bool {
        if self.transforms.is_none() {
            self.transforms = Some(ecs.query());
            self.cameras = Some(ecs.query());
        }
        let transforms = self.transforms.as_mut().unwrap();
        let cameras = self.cameras.as_mut().unwrap();
        let counts = &mut self.counts;
        ecs.last_change_tick_scope(last_tick, |ecs| {
            fn check<T: Component>(
                query: &mut QueryState<Ref<'static, T>>,
                ecs: &EcsWorld,
                prev: &mut usize,
            ) -> bool {
                let mut count = 0usize;
                let mut changed = false;
                if let Ok(tables) = query.contiguous_iter(ecs) {
                    for col in tables {
                        let (values, ticks) = ContiguousRef::split(col);
                        count += values.len();
                        if !changed && ticks.summary_tick_is_changed() != Some(false) {
                            changed = true;
                        }
                    }
                } else {
                    for item in query.iter(ecs) {
                        count += 1;
                        if !changed && item.is_changed() {
                            changed = true;
                        }
                    }
                }
                let diff = count != *prev;
                *prev = count;
                changed || diff
            }
            let t = check(transforms, ecs, &mut counts[0]);
            let c = check(cameras, ecs, &mut counts[1]);
            t || c
        })
    }
}

impl World {
    pub(crate) fn has_view_camera(&self, view: crate::foundation::ViewId, entity: Entity) -> bool {
        self.views
            .iter()
            .any(|v| v.id == view && v.cameras.contains(&entity))
    }

    pub(crate) fn volume_view_targets(
        &self,
    ) -> impl Iterator<Item = (crate::foundation::ViewId, EntityHandle)> + '_ {
        self.views.iter().flat_map(move |v| {
            v.cameras
                .iter()
                .filter_map(move |&camera| self.entity_handle(camera).map(|h| (v.id, h)))
        })
    }

    /// Resolves a listener sample point using explicit `VolumeListener` if present,
    /// otherwise falling back to `default_mode` supplied by the registered binding targets.
    pub(crate) fn volume_listener_point_with(
        &self,
        target: EntityHandle,
        default_mode: VolumeSampleMode,
    ) -> Option<VolumeSamplePoint> {
        if let Some(listener) = self.ecs.get::<VolumeListener>(target.entity) {
            return self.volume_sample_point(target, listener);
        }
        let listener = VolumeListener {
            mode: default_mode,
            ..VolumeListener::default()
        };
        self.volume_sample_point(target, &listener)
    }

    /// Recheck cached handles against world, entity generation and all three
    /// streaming gates. Unmounted and preloaded entities cannot participate.
    pub fn active_volume_entity(&self, handle: EntityHandle) -> Option<Entity> {
        self.resolve_entity(handle)
            .filter(|&e| demand::active(&self.ecs, e))
    }

    /// Author an address from two live selections without requiring activation.
    pub fn soft_entity_ref(
        &self,
        owner: EntityHandle,
        target: EntityHandle,
    ) -> Option<SoftEntityRef> {
        let owner = self.resolve_entity(owner)?;
        let target = self.resolve_entity(target)?;
        if target == owner {
            return Some(SoftEntityRef::SelfEntity);
        }
        let path = self.instance_path(target)?;
        let (&source_id, placement) = path.split_last()?;
        if self.instance_path(owner).is_some_and(|p| {
            p.split_last()
                .is_some_and(|(_, parent)| parent == placement)
        }) {
            return Some(SoftEntityRef::Local { source_id });
        }
        let root = self.root_scene_uid();
        (!root.is_nil()).then_some(SoftEntityRef::InstancePath { root, path })
    }

    /// Resolve relative to the declaration's own file instance. This never
    /// requests, pins or otherwise changes residency.
    pub fn resolve_soft_entity(
        &self,
        owner: EntityHandle,
        address: &SoftEntityRef,
    ) -> Option<EntityHandle> {
        let declaration = self.active_volume_entity(owner)?;
        address.validate().ok()?;
        let entity = match address {
            SoftEntityRef::SelfEntity => return Some(owner),
            SoftEntityRef::Local { source_id } => {
                self.resolve_file_entity(declaration, *source_id)?
            }
            SoftEntityRef::InstancePath { root, path } => {
                if *root != self.root_scene_uid() {
                    return None;
                }
                self.resolve_instance_path(path)?
            }
        };
        self.entity_handle(entity)
            .filter(|_| demand::active(&self.ecs, entity))
    }

    /// Compute once on installation or when placement, priority or scope
    /// changes. Never substitute an allocation index for a missing source key.
    pub fn volume_sort_key(&self, handle: EntityHandle) -> Option<VolumeSortKey> {
        self.volume_source(self.resolve_entity(handle)?)
            .map(|(key, ..)| key)
    }

    // Classify and sample the same shape. Only an absent component defaults to Global.
    fn volume_source(&self, entity: Entity) -> Option<(VolumeSortKey, Volume, VolumeShape)> {
        let volume = self.ecs.get::<Volume>(entity)?;
        let shape = self
            .ecs
            .get::<VolumeShape>(entity)
            .copied()
            .unwrap_or_default();
        let source = if let Some(mut placement) = self.instance_path(entity) {
            let source_id = placement.pop()?;
            VolumeSourceKey::Scene {
                placement,
                source_id,
            }
        } else {
            VolumeSourceKey::Runtime(self.ecs.get::<RuntimeVolumeKey>(entity)?.0)
        };
        let key = VolumeSortKey {
            local: shape.kind != VolumeShapeKind::Global,
            priority: volume.priority,
            source,
        };
        Some((key, *volume, shape))
    }

    fn volume_position(&self, entity: Entity) -> Option<Vec3> {
        let point = if let Some(camera) = self.ecs.get::<Camera>(entity) {
            Vec3::from_array(camera.pose.eye)
        } else {
            self.ecs.get::<WorldTransform>(entity)?.model.translation
        };
        point.is_finite().then_some(point)
    }

    pub fn volume_sample_point(
        &self,
        target: EntityHandle,
        listener: &VolumeListener,
    ) -> Option<VolumeSamplePoint> {
        self.volume_sample_point_for(target, target, listener)
    }

    /// For a sampling override declared on another entity, Local is relative
    /// to that declaration, while Self and fallback still refer to the target.
    pub fn volume_sample_point_for(
        &self,
        declaration: EntityHandle,
        target: EntityHandle,
        listener: &VolumeListener,
    ) -> Option<VolumeSamplePoint> {
        let entity = self.active_volume_entity(target)?;
        if declaration != target {
            self.active_volume_entity(declaration)?;
        }
        let mut sample = VolumeSamplePoint {
            position: None,
            source: None,
            layer_mask: listener.layer_mask,
            fallback: None,
        };
        if listener.mode == VolumeSampleMode::World {
            return Some(sample);
        }
        if listener.mode == VolumeSampleMode::Anchor
            && let Some(address) = &listener.anchor
            && *address != SoftEntityRef::SelfEntity
        {
            if let Some(anchor) = self.resolve_soft_entity(declaration, address)
                && let Some(position) = self.volume_position(anchor.entity)
            {
                sample.position = Some(position);
                sample.source = Some(anchor);
                return Some(sample);
            }
            sample.fallback = Some(VolumeFallback::AnchorUnavailable);
        }
        if let Some(position) = self.volume_position(entity) {
            sample.position = Some(position);
            sample.source = Some(target);
        } else {
            sample.fallback = Some(VolumeFallback::MissingPosition);
        }
        Some(sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fileloader::{
            cooked::{CameraData, SceneAsset},
            ecs_asset::Record,
            uid::AssetUid,
        },
        foundation::{TargetId, ViewId, WorldId, math::Affine3},
        scene::{
            AssetStore, Name, Pose,
            components::{CameraSpec, Hierarchy},
            streaming::SourceActivity,
        },
    };

    #[test]
    fn world_self_and_anchor_use_camera_eye_without_following_a_second_listener() {
        let mut row = Record::new(4);
        row.put(Name("Viewer".into()));
        row.put(Hierarchy {
            parent: None,
            order: 0,
        });
        row.put(Pose::default());
        row.put(CameraSpec::from(CameraData::default()));
        let mut world = World::from_scene_asset(
            WorldId(1),
            &SceneAsset {
                entities: vec![row],
                ..Default::default()
            },
            &AssetStore::default(),
            640,
            480,
            TargetId(1),
            ViewId(1),
        )
        .unwrap();
        let camera = world.views[0].main_camera;
        let eye = Vec3::new(12., 4., -6.);
        world.ecs.get_mut::<Camera>(camera).unwrap().pose.eye = eye.to_array();
        let camera_handle = world.entity_handle(camera).unwrap();
        let mut listener = VolumeListener {
            layer_mask: 7,
            ..Default::default()
        };
        let point = world.volume_sample_point(camera_handle, &listener).unwrap();
        assert_eq!(point.position, Some(eye));
        assert_eq!(point.source, Some(camera_handle));
        assert_eq!(point.layer_mask, 7);
        assert_eq!(point.fallback, None);
        listener.mode = VolumeSampleMode::World;
        let point = world.volume_sample_point(camera_handle, &listener).unwrap();
        assert_eq!(point.position, None);
        assert_eq!(point.source, None);
        assert_eq!(point.fallback, None);
        world.ecs.entity_mut(camera).insert(listener.clone());

        let root = AssetUid::deterministic("world", "game");
        world.set_root_scene_uid(root);
        let player = world
            .ecs
            .spawn(WorldTransform {
                model: Affine3::from_translation(Vec3::Y),
            })
            .id();
        let player_handle = world.entity_handle(player).unwrap();
        listener.mode = VolumeSampleMode::Anchor;
        let point = world.volume_sample_point(player_handle, &listener).unwrap();
        assert_eq!(point.position, Some(Vec3::Y)); // Empty Anchor uses Self.
        listener.anchor = Some(SoftEntityRef::InstancePath {
            root,
            path: vec![4],
        });
        let point = world.volume_sample_point(player_handle, &listener).unwrap();
        assert_eq!(point.position, Some(eye));
        assert_eq!(point.source, Some(camera_handle));
        assert_eq!(point.fallback, None);

        world.ecs.entity_mut(camera).insert(SourceActivity(false));
        crate::scene::streaming::StreamingActivitySystem(&mut world.ecs);
        assert!(
            world
                .volume_sample_point(camera_handle, &listener)
                .is_none()
        );
        let point = world.volume_sample_point(player_handle, &listener).unwrap();
        assert_eq!(point.position, Some(Vec3::Y));
        assert_eq!(point.fallback, Some(VolumeFallback::AnchorUnavailable));
        world.ecs.entity_mut(player).remove::<WorldTransform>();
        let point = world.volume_sample_point(player_handle, &listener).unwrap();
        assert_eq!(point.position, None);
        assert_eq!(point.fallback, Some(VolumeFallback::MissingPosition));
        world.ecs.entity_mut(camera).remove::<SourceActivity>();
        crate::scene::streaming::StreamingActivitySystem(&mut world.ecs);
        assert_eq!(
            world
                .volume_sample_point(player_handle, &listener)
                .unwrap()
                .position,
            Some(eye)
        );
        assert_eq!(
            world.ecs.get::<Camera>(camera).unwrap().pose.eye,
            eye.to_array()
        );
    }

    #[test]
    fn runtime_sources_sort_by_scope_priority_and_explicit_key_only() {
        let mut world = World::new(WorldId(1));
        let rows = [
            (VolumeShapeKind::Sphere, -5, 70),
            (VolumeShapeKind::Global, 1, 10),
            (VolumeShapeKind::Box, -5, 20),
            (VolumeShapeKind::Global, 0, 90),
        ];
        let mut keys = Vec::new();
        for (kind, priority, key) in rows {
            let e = world
                .ecs
                .spawn((
                    Volume {
                        priority,
                        ..Default::default()
                    },
                    VolumeShape {
                        kind,
                        ..Default::default()
                    },
                ))
                .id();
            let handle = world.entity_handle(e).unwrap();
            assert!(world.volume_sort_key(handle).is_none());
            world.ecs.entity_mut(e).insert(RuntimeVolumeKey(key));
            keys.push((world.volume_sort_key(handle).unwrap(), key));
        }
        keys.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            keys.iter().map(|e| e.1).collect::<Vec<_>>(),
            [90, 10, 20, 70]
        );
    }

    #[test]
    fn index_refresh_skips_clean_frames_and_rebuilds_on_mutations_and_removals() {
        let mut world = World::new(WorldId(1));
        let mut volumes = Vec::new();
        for i in 0..8u64 {
            let e = world
                .ecs
                .spawn((
                    Volume {
                        layer_mask: 1 << (i % 4),
                        blend_distance: 2.,
                        ..Default::default()
                    },
                    VolumeShape {
                        kind: VolumeShapeKind::Sphere,
                        radius: 4.,
                        ..Default::default()
                    },
                    WorldTransform {
                        model: Affine3::from_translation(Vec3::new(i as f32 * 20., 0., 0.)),
                    },
                    RuntimeVolumeKey(i + 1),
                ))
                .id();
            volumes.push(e);
        }
        let invalid = world
            .ecs
            .spawn((
                Volume {
                    weight: f32::NAN,
                    ..Default::default()
                },
                RuntimeVolumeKey(999),
            ))
            .id();
        let unrelated = world
            .ecs
            .spawn(WorldTransform {
                model: Affine3::from_translation(Vec3::new(500., 0., 0.)),
            })
            .id();

        let mut index = Index::default();
        let mut errors = Vec::new();

        // Frame 1: initial build captures error and builds BVH.
        world.ecs.increment_change_tick();
        let masks = index.refresh(&mut world, &mut errors);
        assert_eq!(index.rebuilds, 1);
        assert_ne!(masks.1, 0);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("non-finite"));

        // Frame 2: mutating an unrelated entity's WorldTransform skips rebuild and replays errors.
        world.ecs.increment_change_tick();
        world
            .ecs
            .get_mut::<WorldTransform>(unrelated)
            .unwrap()
            .model = Affine3::from_translation(Vec3::new(600., 0., 0.));
        errors.clear();
        let masks = index.refresh(&mut world, &mut errors);
        assert_eq!(index.rebuilds, 1);
        assert_eq!(masks, (0, 0));
        assert_eq!(errors.len(), 1);

        // Verify zero-alloc scratch queries inside and outside local volumes.
        let mut scratch = QueryScratch::default();
        let hit_pt = VolumeSamplePoint {
            position: Some(Vec3::new(20., 0., 0.)),
            source: None,
            layer_mask: u32::MAX,
            fallback: None,
        };
        let tests = index.query_locals_into(hit_pt, &mut scratch);
        assert!(tests >= 1);
        assert_eq!(scratch.hits.len(), 1);
        let miss_pt = VolumeSamplePoint {
            position: Some(Vec3::new(9000., 0., 0.)),
            source: None,
            layer_mask: u32::MAX,
            fallback: None,
        };
        let tests = index.query_locals_into(miss_pt, &mut scratch);
        assert_eq!(tests, 0);
        assert!(scratch.hits.is_empty());

        // Frame 3: moving a local Volume triggers rebuild.
        world.ecs.increment_change_tick();
        world
            .ecs
            .get_mut::<WorldTransform>(volumes[1])
            .unwrap()
            .model = Affine3::from_translation(Vec3::new(25., 0., 0.));
        errors.clear();
        let masks = index.refresh(&mut world, &mut errors);
        assert_eq!(index.rebuilds, 2);
        assert_ne!(masks.1, 0);

        // Frame 4: clean again -> skips.
        world.ecs.increment_change_tick();
        errors.clear();
        assert_eq!(index.refresh(&mut world, &mut errors), (0, 0));
        assert_eq!(index.rebuilds, 2);

        // Frame 5: removing VolumeShape (changes local -> global) triggers rebuild.
        world.ecs.increment_change_tick();
        world.ecs.entity_mut(volumes[2]).remove::<VolumeShape>();
        errors.clear();
        let masks = index.refresh(&mut world, &mut errors);
        assert_eq!(index.rebuilds, 3);
        assert_ne!(masks.0 | masks.1, 0);

        // Frame 6: despawning invalid Volume triggers rebuild and clears error.
        world.ecs.increment_change_tick();
        world.ecs.despawn(invalid);
        errors.clear();
        index.refresh(&mut world, &mut errors);
        assert_eq!(index.rebuilds, 4);
        assert!(errors.is_empty());
    }

    #[test]
    fn moving_local_volumes_use_dynamic_fast_path_without_rebuilding_static_bvh() {
        let mut world = World::new(WorldId(1));
        let global = world
            .ecs
            .spawn((
                Volume {
                    priority: 0,
                    ..Default::default()
                },
                VolumeShape {
                    kind: VolumeShapeKind::Global,
                    ..Default::default()
                },
                WorldTransform::default(),
                RuntimeVolumeKey(1),
            ))
            .id();
        let mut locals = Vec::new();
        for i in 0..80u64 {
            let e = world
                .ecs
                .spawn((
                    Volume {
                        priority: (i % 5) as i32,
                        weight: 1.0,
                        blend_distance: 2.0,
                        layer_mask: 1 << (i % 4),
                        ..Default::default()
                    },
                    VolumeShape {
                        kind: VolumeShapeKind::Sphere,
                        radius: 4.0,
                        ..Default::default()
                    },
                    WorldTransform {
                        model: Affine3::from_translation(Vec3::new(i as f32 * 10., 0., 0.)),
                    },
                    RuntimeVolumeKey(100 + i),
                ))
                .id();
            locals.push(e);
        }

        let mut index = Index::default();
        let mut errors = Vec::new();

        // Initial build.
        world.ecs.increment_change_tick();
        let masks = index.refresh(&mut world, &mut errors);
        assert_eq!(index.rebuilds, 1);
        assert!(errors.is_empty());
        assert_ne!(masks.1, 0);

        // Moving Global Volume transform produces zero mask and zero rebuilds.
        world.ecs.increment_change_tick();
        world
            .ecs
            .get_mut::<WorldTransform>(global)
            .unwrap()
            .model = Affine3::from_translation(Vec3::new(123., 0., 0.));
        let masks = index.refresh(&mut world, &mut errors);
        assert_eq!(masks, (0, 0));
        assert_eq!(index.rebuilds, 1);

        // Move one local Volume into overlapping range of locals[0] (at x = 0): must NOT rebuild static BVH!
        world.ecs.increment_change_tick();
        world
            .ecs
            .get_mut::<WorldTransform>(locals[5])
            .unwrap()
            .model = Affine3::from_translation(Vec3::new(1.5, 0., 0.));
        let masks = index.refresh(&mut world, &mut errors);
        assert_eq!(index.rebuilds, 1, "moving local volume must not trigger full BVH rebuild");
        assert_eq!(index.dynamic_updates, 1);
        assert_eq!(index.dynamic_count(), 1);
        assert_eq!(masks.0, 0);
        assert_ne!(masks.1, 0);

        // Query & trace results must match a freshly built reference Index identically (including VolumeSortKey order).
        let mut reference = Index::default();
        let mut ref_errors = Vec::new();
        reference.refresh(&mut world, &mut ref_errors);
        assert!(ref_errors.is_empty());

        let probe = VolumeSamplePoint {
            position: Some(Vec3::new(1.0, 0., 0.)),
            source: None,
            layer_mask: u32::MAX,
            fallback: None,
        };
        let mut scratch = QueryScratch::default();
        let mut ref_scratch = QueryScratch::default();
        index.query_locals_into(probe, &mut scratch);
        reference.query_locals_into(probe, &mut ref_scratch);
        assert_eq!(scratch.hits, ref_scratch.hits);
        assert_eq!(scratch.hits.len(), 2);

        let traced: Vec<_> = index
            .trace_candidates(probe, true)
            .describe()
            .map(|c| (c.entity, c.key, c.weight.to_bits()))
            .collect();
        let ref_traced: Vec<_> = reference
            .trace_candidates(probe, true)
            .describe()
            .map(|c| (c.entity, c.key, c.weight.to_bits()))
            .collect();
        assert_eq!(traced, ref_traced);

        // Animating weight/blend_distance without changing priority/enabled stays on hot path.
        world.ecs.increment_change_tick();
        {
            let mut vol = world.ecs.get_mut::<Volume>(locals[5]).unwrap();
            vol.weight = 0.6;
            vol.blend_distance = 3.5;
        }
        let masks = index.refresh(&mut world, &mut errors);
        assert_eq!(index.rebuilds, 1);
        assert_ne!(masks.1, 0);

        // Moving 70 (> DYNAMIC_TREE_THRESHOLD = 64) volumes engages secondary dynamic BVH with zero static rebuilds.
        world.ecs.increment_change_tick();
        for (k, &e) in locals.iter().take(70).enumerate() {
            world.ecs.get_mut::<WorldTransform>(e).unwrap().model =
                Affine3::from_translation(Vec3::new((k % 5) as f32 * 0.5 + 0.25, 0., 0.));
        }
        let masks = index.refresh(&mut world, &mut errors);
        assert_eq!(index.rebuilds, 1);
        assert_eq!(index.dynamic_count(), 70);
        assert_ne!(masks.1, 0);

        let mut reference2 = Index::default();
        reference2.refresh(&mut world, &mut ref_errors);
        index.query_locals_into(probe, &mut scratch);
        reference2.query_locals_into(probe, &mut ref_scratch);
        assert_eq!(scratch.hits, ref_scratch.hits);
        assert_eq!(scratch.hits.len(), 70);

        // 60 stationary frames demote idle dynamic volumes cleanly with zero spatial change masks.
        for _ in 0..60 {
            world.ecs.increment_change_tick();
            let m = index.refresh(&mut world, &mut errors);
            assert_eq!(m, (0, 0));
        }
        assert_eq!(index.rebuilds, 1);
        assert_eq!(index.dynamic_count(), 0);
        assert_eq!(index.demotions, 1);
        index.query_locals_into(probe, &mut scratch);
        assert_eq!(scratch.hits, ref_scratch.hits);

        // Changing priority must fall back to full structural rebuild (VolumeSortKey changed).
        world.ecs.increment_change_tick();
        world.ecs.get_mut::<Volume>(locals[5]).unwrap().priority = 99;
        let masks = index.refresh(&mut world, &mut errors);
        assert_eq!(index.rebuilds, 2);
        assert_ne!(masks.1, 0);

        // Disabling a volume must also fall back to full structural rebuild.
        world.ecs.increment_change_tick();
        world.ecs.get_mut::<Volume>(locals[5]).unwrap().enabled = false;
        let masks = index.refresh(&mut world, &mut errors);
        assert_eq!(index.rebuilds, 3);
        assert_ne!(masks.1, 0);
    }
}
