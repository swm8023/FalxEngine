//! A read-only, ordered sampling index. Local volumes use a static BVH paired
//! with an automatic dynamic side list (and secondary BVH above `DYNAMIC_TREE_THRESHOLD`)
//! so moving local volumes never trigger a full static BVH rebuild.
use super::super::{
    ActivityStats, StreamingActivity, demand,
    spatial::{Bounds, SpatialIndex},
};
use super::{RuntimeVolumeKey, VolumeSamplePoint, VolumeSortKey};
use crate::{
    ecs::{
        Component, DetectChanges, EcsWorld, Entity, Ref, Tick, With,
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

/// Above this count of concurrently dynamic local volumes, build a secondary BVH
/// over the dynamic set alone while leaving `static_tree` untouched.
const DYNAMIC_TREE_THRESHOLD: usize = 64;

/// Stationary frames before a promoted dynamic local volume demotes back into `static_tree`.
const IDLE_DEMOTE_FRAMES: u16 = 60;

#[derive(Clone, Copy, Debug)]
struct DynamicLocal {
    index: usize,
    min: Vec3,
    max: Vec3,
    idle_frames: u16,
}

#[derive(Clone, Copy)]
struct DirtyState {
    structural: bool,
    volumes_changed: bool,
    transforms_changed: bool,
}

type HotUpdate = (bool, usize, Volume, WorldVolumeShape, Option<(Vec3, Vec3)>);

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
    fn read(world: &World, entity: Entity) -> Result<Self> {
        let (key, volume, shape) = world
            .volume_source(entity)
            .ok_or_else(|| Error("missing stable Volume key".into()))?;
        let model = if key.local {
            world
                .ecs
                .get::<WorldTransform>(entity)
                .map(|t| t.model)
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
    hot_transforms: QueryState<(Entity, Ref<'static, WorldTransform>), With<Volume>>,
    hot_volumes: QueryState<(Entity, Ref<'static, Volume>)>,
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
            hot_transforms: ecs.query_filtered(),
            hot_volumes: ecs.query(),
            all_volumes: ecs.query(),
            counts: [0; 8],
        }
    }

    fn check_column<T: Component, F: crate::ecs::query::ArchetypeFilter>(
        query: &mut QueryState<Ref<'static, T>, F>,
        ecs: &EcsWorld,
        prev_count: &mut usize,
    ) -> (bool, bool) {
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
        (changed, count_changed)
    }

    fn check_dirty(&mut self, ecs: &EcsWorld) -> DirtyState {
        // Evaluate every check so all saved counts stay synchronized.
        let (vol_tick, vol_count) = Self::check_column(&mut self.volumes, ecs, &mut self.counts[0]);
        let (shp_tick, shp_count) = Self::check_column(&mut self.shapes, ecs, &mut self.counts[1]);
        let (bnd_tick, bnd_count) =
            Self::check_column(&mut self.bindings, ecs, &mut self.counts[2]);
        let (tx_tick, tx_count) =
            Self::check_column(&mut self.transforms, ecs, &mut self.counts[3]);
        let (rk_tick, rk_count) =
            Self::check_column(&mut self.runtime_keys, ecs, &mut self.counts[4]);
        let (pid_tick, pid_count) =
            Self::check_column(&mut self.persistent_ids, ecs, &mut self.counts[5]);
        let (mem_tick, mem_count) =
            Self::check_column(&mut self.memberships, ecs, &mut self.counts[6]);
        let (act_tick, act_count) =
            Self::check_column(&mut self.activities, ecs, &mut self.counts[7]);
        let structural = vol_count
            || shp_tick
            || shp_count
            || bnd_tick
            || bnd_count
            || tx_count
            || rk_tick
            || rk_count
            || pid_tick
            || pid_count
            || mem_tick
            || mem_count
            || act_tick
            || act_count;
        DirtyState {
            structural,
            volumes_changed: vol_tick,
            transforms_changed: tx_tick,
        }
    }
}

#[derive(Default)]
pub(crate) struct Index {
    globals: Vec<Source>,
    locals: Vec<Source>,
    static_tree: SpatialIndex<usize>,
    is_dynamic: Vec<bool>,
    dynamic_locals: Vec<DynamicLocal>,
    dynamic_pos: HashMap<usize, usize>,
    dynamic_tree: SpatialIndex<usize>,
    dynamic_tree_dirty: bool,
    owners: HashMap<Entity, (bool, usize)>,
    queries: Option<DirtyQueries>,
    initialized: bool,
    last_tick: Tick,
    mount_revision: u64,
    activity_transitions: usize,
    cached_errors: Vec<String>,
    revision: u64,
    #[cfg(test)]
    pub(crate) rebuilds: usize,
    #[cfg(test)]
    pub(crate) dynamic_updates: usize,
    #[cfg(test)]
    pub(crate) demotions: usize,
}

impl Index {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    #[cfg(test)]
    pub(crate) fn dynamic_count(&self) -> usize {
        self.dynamic_locals.len()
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
    pub fn refresh(&mut self, world: &mut World, errors: &mut Vec<String>) -> (u32, u32) {
        let this_run = world.ecs.read_change_tick();
        let prev_tick = self.last_tick;
        let mount_rev = world.mount_revision();
        let transitions = world
            .ecs
            .get_resource::<ActivityStats>()
            .map_or(0, |s| s.transitions);
        let queries = self
            .queries
            .get_or_insert_with(|| DirtyQueries::new(&mut world.ecs));
        let dirty = world
            .ecs
            .last_change_tick_scope(prev_tick, |ecs| queries.check_dirty(ecs));
        let must_rebuild = !self.initialized
            || this_run == prev_tick
            || mount_rev != self.mount_revision
            || transitions != self.activity_transitions
            || dirty.structural;
        let hot_dirty = dirty.transforms_changed || dirty.volumes_changed;

        self.last_tick = this_run;
        self.mount_revision = mount_rev;
        self.activity_transitions = transitions;

        if !must_rebuild && !hot_dirty {
            self.advance_idle_and_demote(&[]);
            errors.extend_from_slice(&self.cached_errors);
            return (0, 0);
        }

        if !must_rebuild
            && hot_dirty
            && self.cached_errors.is_empty()
            && let Some(masks) = self.try_hot_refresh(
                world,
                prev_tick,
                dirty.transforms_changed,
                dirty.volumes_changed,
            )
        {
            return masks;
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
                match Source::read(world, e) {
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
        for (i, s) in self.locals.iter().enumerate() {
            self.owners.insert(s.entity, (true, i));
        }
        self.is_dynamic.clear();
        self.is_dynamic.resize(self.locals.len(), false);
        self.dynamic_locals.clear();
        self.dynamic_pos.clear();
        self.dynamic_tree.rebuild(&mut [], SpatialAxes::Xyz);
        self.dynamic_tree_dirty = false;
        self.rebuild_static_tree();
        self.revision = self.revision.wrapping_add(1);
        masks
    }

    /// Incremental hot path for existing volumes whose `WorldTransform` or non-structural
    /// `Volume` parameters changed. Returns `None` if any changed entity requires a full rebuild.
    fn try_hot_refresh(
        &mut self,
        world: &mut World,
        prev_tick: Tick,
        transforms_changed: bool,
        volumes_changed: bool,
    ) -> Option<(u32, u32)> {
        let mut dirty_entities = SmallVec::<[Entity; 16]>::new();
        let queries = self.queries.as_mut().unwrap();
        world.ecs.last_change_tick_scope(prev_tick, |ecs| {
            if transforms_changed {
                for (e, tf) in queries.hot_transforms.iter(ecs) {
                    if tf.is_changed() {
                        dirty_entities.push(e);
                    }
                }
            }
            if volumes_changed {
                for (e, vol) in queries.hot_volumes.iter(ecs) {
                    if vol.is_changed() {
                        dirty_entities.push(e);
                    }
                }
            }
        });
        if dirty_entities.len() > 1 {
            dirty_entities.sort_unstable();
            dirty_entities.dedup();
        }

        // Validate every dirty entity before mutating self so fallback leaves state intact.
        let mut updates = SmallVec::<[HotUpdate; 16]>::new();
        for &e in &dirty_entities {
            let Some(v) = world.ecs.get::<Volume>(e).copied() else {
                return None;
            };
            if !v.weight.is_finite() {
                return None;
            }
            let active = v.enabled && v.weight > 0. && demand::active(&world.ecs, e);
            let Some(&(is_local, idx)) = self.owners.get(&e) else {
                // Previously inactive/disabled volume: stay on hot path only if still inactive.
                if active {
                    return None;
                }
                continue;
            };
            if !active {
                return None;
            }
            let old = if is_local {
                &self.locals[idx]
            } else {
                &self.globals[idx]
            };
            if v.priority != old.volume.priority {
                return None;
            }
            if !is_local {
                old.shape.bounds(v.blend_distance).ok()?;
                if v != old.volume {
                    updates.push((false, idx, v, old.shape, None));
                }
            } else {
                let model = world.ecs.get::<WorldTransform>(e)?.model;
                let shape_comp = world.ecs.get::<VolumeShape>(e)?;
                let new_shape = shape_comp.world(model.into()).ok()?;
                let (min, max) = new_shape.bounds(v.blend_distance).ok()??;
                if v != old.volume || new_shape != old.shape {
                    updates.push((
                        true,
                        idx,
                        v,
                        new_shape,
                        Some((Vec3::from_array(min), Vec3::from_array(max))),
                    ));
                }
            }
        }

        if updates.is_empty() {
            self.advance_idle_and_demote(&[]);
            return Some((0, 0));
        }

        let mut global_mask = 0u32;
        let mut local_mask = 0u32;
        let mut moved_dynamic = SmallVec::<[usize; 16]>::new();

        for (is_local, idx, new_vol, new_shape, new_bounds) in updates {
            if !is_local {
                global_mask |= self.globals[idx].volume.layer_mask | new_vol.layer_mask;
                self.globals[idx].volume = new_vol;
            } else {
                let old_vol = self.locals[idx].volume;
                let bounds_changed = new_shape != self.locals[idx].shape
                    || new_vol.blend_distance != old_vol.blend_distance;
                local_mask |= old_vol.layer_mask | new_vol.layer_mask;
                self.locals[idx].volume = new_vol;
                self.locals[idx].shape = new_shape;
                if bounds_changed {
                    let (min, max) = new_bounds.unwrap();
                    if let Some(&slot) = self.dynamic_pos.get(&idx) {
                        let entry = &mut self.dynamic_locals[slot];
                        entry.min = min;
                        entry.max = max;
                        entry.idle_frames = 0;
                    } else {
                        self.is_dynamic[idx] = true;
                        let slot = self.dynamic_locals.len();
                        self.dynamic_locals.push(DynamicLocal {
                            index: idx,
                            min,
                            max,
                            idle_frames: 0,
                        });
                        self.dynamic_pos.insert(idx, slot);
                    }
                    self.dynamic_tree_dirty = true;
                    moved_dynamic.push(idx);
                }
            }
        }

        self.advance_idle_and_demote(&moved_dynamic);
        if self.dynamic_locals.len() > DYNAMIC_TREE_THRESHOLD && self.dynamic_tree_dirty {
            self.rebuild_dynamic_tree();
        }
        self.revision = self.revision.wrapping_add(1);
        #[cfg(test)]
        {
            self.dynamic_updates += 1;
        }
        Some((global_mask, local_mask))
    }

    fn advance_idle_and_demote(&mut self, moved: &[usize]) {
        if self.dynamic_locals.is_empty() {
            return;
        }
        let mut any_demote = false;
        for d in &mut self.dynamic_locals {
            if !moved.contains(&d.index) {
                d.idle_frames = d.idle_frames.saturating_add(1);
                if d.idle_frames >= IDLE_DEMOTE_FRAMES {
                    any_demote = true;
                }
            }
        }
        if !any_demote {
            return;
        }
        self.dynamic_locals.retain(|d| {
            if d.idle_frames >= IDLE_DEMOTE_FRAMES {
                self.is_dynamic[d.index] = false;
                false
            } else {
                true
            }
        });
        self.dynamic_pos.clear();
        for (slot, d) in self.dynamic_locals.iter().enumerate() {
            self.dynamic_pos.insert(d.index, slot);
        }
        self.rebuild_static_tree();
        if self.dynamic_locals.len() > DYNAMIC_TREE_THRESHOLD {
            self.rebuild_dynamic_tree();
        } else {
            self.dynamic_tree.rebuild(&mut [], SpatialAxes::Xyz);
            self.dynamic_tree_dirty = false;
        }
        #[cfg(test)]
        {
            self.demotions += 1;
        }
    }

    fn rebuild_static_tree(&mut self) {
        let mut bounds = Vec::with_capacity(self.locals.len().saturating_sub(self.dynamic_locals.len()));
        for (i, s) in self.locals.iter().enumerate() {
            if self.is_dynamic.get(i).copied().unwrap_or(false) {
                continue;
            }
            let (min, max) = s.shape.bounds(s.volume.blend_distance).unwrap().unwrap();
            bounds.push(Bounds {
                id: i,
                min: Vec3::from_array(min),
                max: Vec3::from_array(max),
                range: 0.,
            });
        }
        self.static_tree.rebuild(&mut bounds, SpatialAxes::Xyz);
    }

    fn rebuild_dynamic_tree(&mut self) {
        let mut bounds: Vec<Bounds<usize>> = self
            .dynamic_locals
            .iter()
            .map(|d| Bounds {
                id: d.index,
                min: d.min,
                max: d.max,
                range: 0.,
            })
            .collect();
        self.dynamic_tree.rebuild(&mut bounds, SpatialAxes::Xyz);
        self.dynamic_tree_dirty = false;
    }

    #[inline]
    fn collect_local_candidates(&self, position: Vec3, out: &mut Vec<usize>) {
        out.clear();
        if self.locals.is_empty() {
            return;
        }
        self.static_tree
            .query(position, 1., SpatialAxes::Xyz, out);
        if !self.dynamic_locals.is_empty() {
            out.retain(|&i| !self.is_dynamic[i]);
            if self.dynamic_locals.len() > DYNAMIC_TREE_THRESHOLD {
                self.dynamic_tree
                    .query(position, 1., SpatialAxes::Xyz, out);
            } else {
                for d in &self.dynamic_locals {
                    if position.x >= d.min.x
                        && position.x <= d.max.x
                        && position.y >= d.min.y
                        && position.y <= d.max.y
                        && position.z >= d.min.z
                        && position.z <= d.max.z
                    {
                        out.push(d.index);
                    }
                }
            }
        }
        if out.len() > 1 {
            out.sort_unstable();
        }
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

    /// Queries the static BVH and dynamic side index for local volumes influencing `point`
    /// into caller-owned `scratch`. Returns the number of exact distance tests performed.
    /// Only hits with `weight > 0` are pushed into `scratch.hits`.
    pub fn query_locals_into(&self, point: VolumeSamplePoint, scratch: &mut QueryScratch) -> usize {
        scratch.indices.clear();
        scratch.hits.clear();
        let Some(position) = point.position else {
            return 0;
        };
        if self.locals.is_empty() {
            return 0;
        }
        self.collect_local_candidates(position, &mut scratch.indices);
        if scratch.indices.is_empty() {
            return 0;
        }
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
                self.collect_local_candidates(position, &mut indices);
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
                let pos = point.position.unwrap();
                if let Ok(Some((min, max))) = s.shape.bounds(s.volume.blend_distance)
                    && (pos.x < min[0]
                        || pos.x > max[0]
                        || pos.y < min[1]
                        || pos.y > max[1]
                        || pos.z < min[2]
                        || pos.z > max[2])
                {
                    continue;
                }
                s.shape.distance(pos)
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
