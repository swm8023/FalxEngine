//! A read-only, ordered sampling index. Only the local list participates in the BVH.
use super::super::{
    ActivityStats, StreamingActivity, demand,
    spatial::{Bounds, SpatialIndex},
};
use super::{RuntimeVolumeKey, VolumeSamplePoint, VolumeSortKey};
use crate::{
    ecs::{
        Component, DetectChanges, EcsWorld, Entity, Ref, Tick, With,
        archetype::ArchetypeGeneration,
        prelude::ContiguousRef,
        query::QueryState,
    },
    fileloader::{ecs_asset::PersistentId, uid::AssetUid, world_format::SpatialAxes},
    foundation::{Error, Result, math::Affine3},
    scene::{
        CellMembership, Volume, VolumeProfileBinding, VolumeShape, World, WorldTransform,
        WorldVolumeShape,
    },
    volume::{IndexedSource, WeightedSource},
};
use glam::Vec3;
use smallvec::SmallVec;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub struct VolumeCandidate {
    pub entity: Entity,
    pub key: VolumeSortKey,
    pub distance: f32,
    pub weight: f32,
}

#[derive(PartialEq)]
struct Source {
    entity: Entity,
    key: VolumeSortKey,
    volume: Volume,
    shape: WorldVolumeShape,
    default_profile: Option<AssetUid>,
    variants: Box<[(Box<str>, AssetUid)]>,
}

impl Source {
    fn read(world: &World, entity: Entity, poses: &HashMap<Entity, Affine3>) -> Result<Self> {
        let (key, volume, shape) = world
            .volume_source(entity)
            .ok_or_else(|| Error("missing stable Volume key".into()))?;
        let model = if key.local {
            poses
                .get(&entity)
                .copied()
                .or_else(|| world.ecs.get::<WorldTransform>(entity).map(|t| t.model))
                .ok_or_else(|| Error("missing local Volume pose".into()))?
        } else {
            Affine3::IDENTITY
        };
        let shape = shape.world(model.into())?;
        shape.bounds(volume.blend_distance)?;
        let (default_profile, variants) = match world.ecs.get::<VolumeProfileBinding>(entity) {
            Some(binding) => (
                binding.default_profile,
                binding
                    .weather
                    .iter()
                    .map(|(k, &v)| (k.as_str().into(), v))
                    .collect(),
            ),
            None => (None, Box::default()),
        };
        Ok(Self {
            entity,
            key,
            volume,
            shape,
            default_profile,
            variants,
        })
    }
}

/// Reusable scratch buffers for zero-allocation BVH and local candidate queries.
#[derive(Default)]
pub(crate) struct QueryScratch {
    pub indices: Vec<usize>,
    pub hits: Vec<(usize, f32)>,
}

struct DirtyQueries {
    volumes: QueryState<Ref<'static, Volume>>,
    shapes: QueryState<Ref<'static, VolumeShape>, With<Volume>>,
    bindings: QueryState<Ref<'static, VolumeProfileBinding>, With<Volume>>,
    transforms: QueryState<Ref<'static, WorldTransform>, With<Volume>>,
    runtime_keys: QueryState<Ref<'static, RuntimeVolumeKey>, With<Volume>>,
    persistent_ids: QueryState<Ref<'static, PersistentId>, With<Volume>>,
    memberships: QueryState<Ref<'static, CellMembership>, With<Volume>>,
    activities: QueryState<Ref<'static, StreamingActivity>, With<Volume>>,
    all_volumes: QueryState<(Entity, &'static Volume)>,
    counts: [usize; 8],
}

impl DirtyQueries {
    fn new(ecs: &mut EcsWorld) -> Self {
        Self {
            volumes: ecs.query(),
            shapes: ecs.query_filtered(),
            bindings: ecs.query_filtered(),
            transforms: ecs.query_filtered(),
            runtime_keys: ecs.query_filtered(),
            persistent_ids: ecs.query_filtered(),
            memberships: ecs.query_filtered(),
            activities: ecs.query_filtered(),
            all_volumes: ecs.query(),
            counts: [0; 8],
        }
    }

    fn check_column<T: Component, F: crate::ecs::query::ArchetypeFilter>(
        query: &mut QueryState<Ref<'static, T>, F>,
        ecs: &EcsWorld,
        prev_count: &mut usize,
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
        let count_changed = count != *prev_count;
        *prev_count = count;
        changed || count_changed
    }

    fn any_dirty(&mut self, ecs: &EcsWorld) -> bool {
        // Evaluate every check so all saved counts stay synchronized.
        let mut dirty = false;
        dirty |= Self::check_column(&mut self.volumes, ecs, &mut self.counts[0]);
        dirty |= Self::check_column(&mut self.shapes, ecs, &mut self.counts[1]);
        dirty |= Self::check_column(&mut self.bindings, ecs, &mut self.counts[2]);
        dirty |= Self::check_column(&mut self.transforms, ecs, &mut self.counts[3]);
        dirty |= Self::check_column(&mut self.runtime_keys, ecs, &mut self.counts[4]);
        dirty |= Self::check_column(&mut self.persistent_ids, ecs, &mut self.counts[5]);
        dirty |= Self::check_column(&mut self.memberships, ecs, &mut self.counts[6]);
        dirty |= Self::check_column(&mut self.activities, ecs, &mut self.counts[7]);
        dirty
    }
}

#[derive(Default)]
pub(crate) struct Index {
    globals: Vec<Source>,
    locals: Vec<Source>,
    tree: SpatialIndex<usize>,
    owners: HashMap<Entity, (bool, usize)>,
    queries: Option<DirtyQueries>,
    initialized: bool,
    last_tick: Tick,
    mount_revision: u64,
    activity_transitions: usize,
    archetype_generation: Option<ArchetypeGeneration>,
    had_pose_overrides: bool,
    cached_errors: Vec<String>,
    revision: u64,
    #[cfg(test)]
    pub(crate) rebuilds: usize,
}

impl Index {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn sources_with_variants(
        &self,
    ) -> impl Iterator<Item = (Option<AssetUid>, impl Iterator<Item = AssetUid> + '_)> + '_ {
        self.globals
            .iter()
            .chain(&self.locals)
            .map(|s| (s.default_profile, s.variants.iter().map(|(_, uid)| *uid)))
    }

    /// Scene order is independent of storage order, including after a remount.
    pub fn refresh(
        &mut self,
        world: &mut World,
        poses: &HashMap<Entity, Affine3>,
        errors: &mut Vec<String>,
    ) -> (u32, u32) {
        let this_run = world.ecs.read_change_tick();
        let mount_rev = world.mount_revision();
        let transitions = world
            .ecs
            .get_resource::<ActivityStats>()
            .map_or(0, |s| s.transitions);
        let arch_gen = world.ecs.archetypes().generation();
        let poses_active = !poses.is_empty() || self.had_pose_overrides;
        let queries = self
            .queries
            .get_or_insert_with(|| DirtyQueries::new(&mut world.ecs));
        let ecs_dirty = world
            .ecs
            .last_change_tick_scope(self.last_tick, |ecs| queries.any_dirty(ecs));
        let dirty = !self.initialized
            || this_run == self.last_tick
            || mount_rev != self.mount_revision
            || transitions != self.activity_transitions
            || self.archetype_generation != Some(arch_gen)
            || poses_active
            || ecs_dirty;

        self.last_tick = this_run;
        self.mount_revision = mount_rev;
        self.activity_transitions = transitions;
        self.archetype_generation = Some(arch_gen);
        self.had_pose_overrides = !poses.is_empty();

        if !dirty {
            errors.extend_from_slice(&self.cached_errors);
            return (0, 0);
        }
        self.initialized = true;
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }

        let mut rebuild_errors = Vec::new();
        let mut entries = Vec::new();
        let queries = self.queries.as_mut().unwrap();
        for (e, v) in queries.all_volumes.iter(&world.ecs) {
            if !v.weight.is_finite() {
                rebuild_errors.push(format!("Volume {e:?}: non-finite weight"));
            } else if v.enabled && v.weight > 0. && demand::active(&world.ecs, e) {
                match Source::read(world, e, poses) {
                    Ok(source) => entries.push(source),
                    Err(error) => rebuild_errors.push(format!("Volume {e:?}: {error}")),
                }
            }
        }
        entries.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        let mut duplicates = std::collections::HashSet::new();
        for pair in entries.windows(2) {
            if pair[0].key == pair[1].key && duplicates.insert(pair[0].key.clone()) {
                rebuild_errors.push(format!("duplicate Volume key {:?}", pair[0].key));
            }
        }
        if !duplicates.is_empty() {
            entries.retain(|s| !duplicates.contains(&s.key));
        }
        self.cached_errors = rebuild_errors;
        errors.extend_from_slice(&self.cached_errors);

        let globals = entries.partition_point(|s| !s.key.local);
        if self.globals == entries[..globals] && self.locals == entries[globals..] {
            return (0, 0);
        }
        let affected = |old: &[Source], new: &[Source]| {
            old.iter()
                .filter(|s| {
                    !new.binary_search_by(|x| x.key.cmp(&s.key))
                        .is_ok_and(|i| new[i] == **s)
                })
                .fold(0, |mask, s| mask | s.volume.layer_mask)
        };
        let changed = |old: &[Source], new: &[Source]| affected(old, new) | affected(new, old);
        let masks = (
            changed(&self.globals, &entries[..globals]),
            changed(&self.locals, &entries[globals..]),
        );
        self.locals = entries.split_off(globals);
        self.globals = entries;
        self.owners.clear();
        for (i, s) in self.globals.iter().enumerate() {
            self.owners.insert(s.entity, (false, i));
        }
        let mut bounds = Vec::with_capacity(self.locals.len());
        for (i, s) in self.locals.iter().enumerate() {
            self.owners.insert(s.entity, (true, i));
            let (min, max) = s.shape.bounds(s.volume.blend_distance).unwrap().unwrap();
            bounds.push(Bounds {
                id: i,
                min: Vec3::from_array(min),
                max: Vec3::from_array(max),
                range: 0.,
            });
        }
        self.tree.rebuild(&mut bounds, SpatialAxes::Xyz);
        self.revision = self.revision.wrapping_add(1);
        masks
    }

    pub fn includes(
        &self,
        e: Entity,
        point: VolumeSamplePoint,
        stats: &mut crate::volume::VolumeStats,
    ) -> bool {
        let Some(&(local, i)) = self.owners.get(&e) else {
            return false;
        };
        let s = if local {
            &self.locals[i]
        } else {
            &self.globals[i]
        };
        if s.volume.layer_mask & point.layer_mask == 0 || (local && point.position.is_none()) {
            return false;
        }
        stats.candidates += 1;
        stats.distance_tests += usize::from(local);
        s.volume
            .effective_weight(&s.shape, point.position, point.layer_mask)
            > 0.
    }

    /// Collects matching global volume indices and weights into `out` without allocating.
    pub fn query_globals_into(&self, layer_mask: u32, out: &mut Vec<(usize, f32)>) {
        out.clear();
        for (i, s) in self.globals.iter().enumerate() {
            if s.volume.layer_mask & layer_mask == 0 {
                continue;
            }
            let weight = s.volume.weight_at_distance(0.);
            if weight > 0. {
                out.push((i, weight));
            }
        }
    }

    /// Queries the BVH for local volumes influencing `point` into caller-owned `scratch`.
    /// Returns the number of exact distance tests performed. Only hits with `weight > 0`
    /// are pushed into `scratch.hits`.
    pub fn query_locals_into(&self, point: VolumeSamplePoint, scratch: &mut QueryScratch) -> usize {
        scratch.indices.clear();
        scratch.hits.clear();
        let Some(position) = point.position else {
            return 0;
        };
        if self.locals.is_empty() {
            return 0;
        }
        self.tree
            .query(position, 1., SpatialAxes::Xyz, &mut scratch.indices);
        if scratch.indices.is_empty() {
            return 0;
        }
        scratch.indices.sort_unstable();
        let mut distance_tests = 0usize;
        for &i in &scratch.indices {
            let s = &self.locals[i];
            if s.volume.layer_mask & point.layer_mask == 0 {
                continue;
            }
            distance_tests += 1;
            let distance = s.shape.distance(position);
            let weight = s.volume.weight_at_distance(distance);
            if weight > 0. {
                scratch.hits.push((i, weight));
            }
        }
        distance_tests
    }

    /// Builds zero-allocation `IndexedSource` references for evaluator consumption.
    pub fn indexed_sources<'a>(
        &'a self,
        local: bool,
        hits: &[(usize, f32)],
        out: &mut SmallVec<[IndexedSource<'a>; 8]>,
    ) {
        out.clear();
        let list = if local { &self.locals } else { &self.globals };
        for &(i, weight) in hits {
            let s = &list[i];
            out.push(IndexedSource {
                weight,
                default: s.default_profile,
                variants: &s.variants,
            });
        }
    }

    /// Cold-path helper for Debugger tracing: lazily formats labels and keeps zero-weight hits.
    pub fn trace_candidates(&self, point: VolumeSamplePoint, local: bool) -> TraceCandidates<'_> {
        let mut indices = Vec::new();
        if local {
            if let Some(position) = point.position {
                self.tree
                    .query(position, 1., SpatialAxes::Xyz, &mut indices);
                indices.sort_unstable();
            }
        } else {
            indices.extend(0..self.globals.len());
        }
        let list = if local { &self.locals } else { &self.globals };
        let mut result = TraceCandidates::default();
        for i in indices {
            let s = &list[i];
            if s.volume.layer_mask & point.layer_mask == 0 {
                continue;
            }
            let distance = if local {
                s.shape.distance(point.position.unwrap())
            } else {
                0.
            };
            let weight = s.volume.weight_at_distance(distance);
            result.sources.push((s, distance, weight));
            result.labels.push(format!("{:?}", s.key.source));
            result.variants.push(
                s.variants
                    .iter()
                    .map(|(k, v)| (k.as_ref(), *v))
                    .collect(),
            );
        }
        result
    }
}

#[derive(Default)]
pub(crate) struct TraceCandidates<'a> {
    sources: Vec<(&'a Source, f32, f32)>,
    labels: Vec<String>,
    variants: Vec<Vec<(&'a str, AssetUid)>>,
}

impl TraceCandidates<'_> {
    pub fn describe(&self) -> impl Iterator<Item = VolumeCandidate> + '_ {
        self.sources.iter().map(|(s, d, w)| VolumeCandidate {
            entity: s.entity,
            key: s.key.clone(),
            distance: *d,
            weight: *w,
        })
    }

    pub fn weighted(&self) -> Vec<WeightedSource<'_>> {
        self.sources
            .iter()
            .zip(&self.labels)
            .zip(&self.variants)
            .map(|(((s, _, weight), label), variants)| WeightedSource {
                key: label.as_str(),
                weight: *weight,
                default: s.default_profile,
                variants,
            })
            .collect()
    }
}
