use super::{
    AffineGlobalPrefix, AffineSample, Baseline, Evaluator, GlobalPrefix, GroupId, IndexedSource,
    Slot, SlotGlobalPrefix, SlotSnapshot, Snapshot, TrackCache, Value, VolumeTarget,
    assets::Slots, commands::Layers,
};
use crate::{
    environment::WeatherWeights,
    fileloader::volume::VolumeGeneration,
    foundation::{Result, hash::FixedHasher},
    scene::{
        VolumeSamplePoint,
        streaming::volume::{Index, QueryScratch, VolumeCandidate},
    },
};
use smallvec::SmallVec;
use std::{collections::HashMap, sync::Arc};

type FastMap<K, V> = HashMap<K, V, FixedHasher>;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeStats {
    pub candidates: usize,
    pub distance_tests: usize,
    pub track_samples: u64,
    pub programs: usize,
    pub waiting: usize,
    pub conflicts: usize,
    pub rebinds: usize,
    pub writes: usize,
    pub removals: usize,
    pub samples: usize,
    pub cache_hits: usize,
    pub prefixes: usize,
}

#[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
impl VolumeStats {
    pub(super) fn merge_from(&mut self, other: &VolumeStats) {
        self.candidates += other.candidates;
        self.distance_tests += other.distance_tests;
        self.samples += other.samples;
        self.cache_hits += other.cache_hits;
        self.prefixes += other.prefixes;
    }
}

#[derive(Debug)]
pub struct VolumeTrace {
    pub point: VolumeSamplePoint,
    pub hour: f64,
    pub weather: WeatherWeights,
    pub candidates: Vec<VolumeCandidate>,
    pub sample: Snapshot,
}

// One slot is different in a binding baseline. The slot carries its kind and
// group generation. The bits of the actual operand distinguish different bases.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Base {
    Consumer(GroupId),
    Binding(Slot<Value>, [u32; 4]),
    Affine(Slot<Value>),
}

impl Base {
    fn group(self) -> GroupId {
        match self {
            Self::Consumer(group) => group,
            Self::Binding(slot, _) | Self::Affine(slot) => slot.group(),
        }
    }

    pub fn value_bits(initial: &Value) -> [u32; 4] {
        let mut bits = [0; 4];
        match initial {
            Value::Float(x) | Value::Angle(x) => bits[0] = x.to_bits(),
            Value::Int(x) => bits[0] = *x as u32,
            Value::Color(v) | Value::Vec3(v) => bits[..3].copy_from_slice(&v.map(f32::to_bits)),
            Value::Quaternion(v) | Value::Vec4(v) => bits = v.map(f32::to_bits),
            Value::Vec2(v) => bits[..2].copy_from_slice(&v.map(f32::to_bits)),
            Value::Bool(v) => bits[0] = *v as u32,
            Value::Resource(uid) => {
                for (dst, &chunk) in bits.iter_mut().zip(uid.0.as_chunks::<4>().0) {
                    *dst = u32::from_le_bytes(chunk);
                }
            }
            Value::Enum(s) => {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                s.hash(&mut h);
                let v = h.finish();
                bits[0] = v as u32;
                bits[1] = (v >> 32) as u32;
            }
        }
        bits
    }

    pub fn binding(slot: Slot<Value>, initial: &Value) -> Self {
        Self::Binding(slot, Self::value_bits(initial))
    }
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct GlobalKey {
    base: Base,
    mask: u32,
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct GlobalSampleKey {
    globals: GlobalKey,
    scope: VolumeTarget,
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct LocalKey {
    globals: GlobalKey,
    position: [u32; 3],
    scope: VolumeTarget,
}

/// Summary of what changed on this frame so binding execution can skip clean targets.
#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct FrameInvalidation<'a> {
    pub full: bool,
    pub weather_changed: bool,
    pub hour_changed: bool,
    pub spatial_globals: u32,
    pub spatial_locals: u32,
    pub animated: &'a [bool],
    pub weather_variants: &'a [bool],
}

#[derive(Default)]
pub(super) struct Cache {
    pub tracks: TrackCache,
    pub scratch: QueryScratch,
    global_hits: Vec<(usize, f32)>,
    // Full group caches
    prefixes: FastMap<GlobalKey, (u64, GlobalPrefix)>,
    global_samples: FastMap<GlobalSampleKey, (u64, Arc<Snapshot>)>,
    local_samples: FastMap<LocalKey, (u64, Arc<Snapshot>)>,
    // Single-slot caches
    slot_prefixes: FastMap<GlobalKey, (u64, SlotGlobalPrefix)>,
    global_slots: FastMap<GlobalSampleKey, (u64, SlotSnapshot)>,
    local_slots: FastMap<LocalKey, (u64, SlotSnapshot)>,
    // Affine linear single-slot caches (entity-base independent!)
    affine_prefixes: FastMap<GlobalKey, (u64, AffineGlobalPrefix)>,
    global_affines: FastMap<GlobalSampleKey, (u64, AffineSample)>,
    local_affines: FastMap<LocalKey, (u64, AffineSample)>,
    frame: u64,
    tracks_before: u64,
}

impl Cache {
    pub fn begin(
        &mut self,
        full_invalidate: bool,
        weather_changed: bool,
        (globals, locals): (u32, u32),
        animated: Option<&[bool]>,
        weather_variants: Option<&[bool]>,
    ) {
        self.tracks_before = self.tracks.samples();
        if full_invalidate {
            self.prefixes.clear();
            self.global_samples.clear();
            self.local_samples.clear();
            self.slot_prefixes.clear();
            self.global_slots.clear();
            self.local_slots.clear();
            self.affine_prefixes.clear();
            self.global_affines.clear();
            self.local_affines.clear();
        } else {
            let keep_group = |key: GlobalKey| {
                let g = key.base.group().index;
                key.mask & globals == 0
                    && !animated.is_some_and(|tracks| tracks.get(g).copied().unwrap_or(true))
                    && !(weather_changed
                        && weather_variants.is_none_or(|v| v.get(g).copied().unwrap_or(true)))
            };
            if weather_changed {
                // Evaluator validates exact weather weights on prefixes; drop prefixes
                // while retaining final snapshots for groups unaffected by weather variants.
                self.prefixes.clear();
                self.slot_prefixes.clear();
                self.affine_prefixes.clear();
            } else {
                self.prefixes
                    .retain(|key, (last, _)| *last == self.frame && keep_group(*key));
                self.slot_prefixes
                    .retain(|key, (last, _)| *last == self.frame && keep_group(*key));
                self.affine_prefixes
                    .retain(|key, (last, _)| *last == self.frame && keep_group(*key));
            }
            self.global_samples
                .retain(|key, (last, _)| *last == self.frame && keep_group(key.globals));
            self.local_samples.retain(|key, (last, _)| {
                *last == self.frame && keep_group(key.globals) && key.globals.mask & locals == 0
            });
            self.global_slots
                .retain(|key, (last, _)| *last == self.frame && keep_group(key.globals));
            self.local_slots.retain(|key, (last, _)| {
                *last == self.frame && keep_group(key.globals) && key.globals.mask & locals == 0
            });
            self.global_affines
                .retain(|key, (last, _)| *last == self.frame && keep_group(key.globals));
            self.local_affines.retain(|key, (last, _)| {
                *last == self.frame && keep_group(key.globals) && key.globals.mask & locals == 0
            });
        }
        self.frame += 1;
    }

    pub fn track_samples(&self) -> u64 {
        self.tracks.samples() - self.tracks_before
    }

    pub fn get_global_snapshot(
        &self,
        base: Base,
        mask: u32,
        scope: VolumeTarget,
    ) -> Option<Arc<Snapshot>> {
        self.global_samples
            .get(&GlobalSampleKey {
                globals: GlobalKey { base, mask },
                scope,
            })
            .map(|(_, s)| s.clone())
    }

    pub fn get_local_snapshot(
        &self,
        base: Base,
        mask: u32,
        position: [u32; 3],
        scope: VolumeTarget,
    ) -> Option<Arc<Snapshot>> {
        self.local_samples
            .get(&LocalKey {
                globals: GlobalKey { base, mask },
                position,
                scope,
            })
            .map(|(_, s)| s.clone())
    }

    pub fn get_global_prefix(&self, base: Base, mask: u32) -> Option<&GlobalPrefix> {
        self.prefixes
            .get(&GlobalKey { base, mask })
            .map(|(_, p)| p)
    }

    pub fn get_global_slot(
        &self,
        slot: Slot<Value>,
        base: &Value,
        mask: u32,
        scope: VolumeTarget,
    ) -> Option<&SlotSnapshot> {
        self.global_slots
            .get(&GlobalSampleKey {
                globals: GlobalKey {
                    base: Base::binding(slot, base),
                    mask,
                },
                scope,
            })
            .map(|(_, s)| s)
    }

    pub fn get_local_slot(
        &self,
        slot: Slot<Value>,
        base: &Value,
        mask: u32,
        position: [u32; 3],
        scope: VolumeTarget,
    ) -> Option<&SlotSnapshot> {
        self.local_slots
            .get(&LocalKey {
                globals: GlobalKey {
                    base: Base::binding(slot, base),
                    mask,
                },
                position,
                scope,
            })
            .map(|(_, s)| s)
    }

    pub fn get_slot_prefix(
        &self,
        slot: Slot<Value>,
        base: &Value,
        mask: u32,
    ) -> Option<&SlotGlobalPrefix> {
        self.slot_prefixes
            .get(&GlobalKey {
                base: Base::binding(slot, base),
                mask,
            })
            .map(|(_, p)| p)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
    pub fn merge_worker(&mut self, worker: &mut WorkerCache) {
        self.tracks.merge_from(&worker.tracks);
        let frame = self.frame;
        for key in worker.touched_slot_prefixes.drain(..) {
            if let Some((used, _)) = self.slot_prefixes.get_mut(&key) {
                *used = frame;
            }
        }
        for key in worker.touched_affine_prefixes.drain(..) {
            if let Some((used, _)) = self.affine_prefixes.get_mut(&key) {
                *used = frame;
            }
        }
        for (key, prefix) in worker.slot_prefixes.drain() {
            match self.slot_prefixes.entry(key) {
                std::collections::hash_map::Entry::Occupied(mut e) => e.get_mut().0 = frame,
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert((frame, prefix));
                }
            }
        }
        for (key, prefix) in worker.affine_prefixes.drain() {
            match self.affine_prefixes.entry(key) {
                std::collections::hash_map::Entry::Occupied(mut e) => e.get_mut().0 = frame,
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert((frame, prefix));
                }
            }
        }
        for (key, value) in worker.global_slots.drain() {
            if let Some((used, _)) = self.slot_prefixes.get_mut(&key.globals) {
                *used = frame;
            }
            match self.global_slots.entry(key) {
                std::collections::hash_map::Entry::Occupied(mut e) => e.get_mut().0 = frame,
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert((frame, value));
                }
            }
        }
        for (key, value) in worker.global_affines.drain() {
            if let Some((used, _)) = self.affine_prefixes.get_mut(&key.globals) {
                *used = frame;
            }
            match self.global_affines.entry(key) {
                std::collections::hash_map::Entry::Occupied(mut e) => e.get_mut().0 = frame,
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert((frame, value));
                }
            }
        }
        // Only merge low-cardinality local maps (e.g. shared Anchors) to avoid
        // single-threaded rehashing of 10k unique Self positions every dynamic frame.
        if worker.local_slots.len() <= 128 {
            for (key, value) in worker.local_slots.drain() {
                if let Some((used, _)) = self.slot_prefixes.get_mut(&key.globals) {
                    *used = frame;
                }
                self.local_slots.insert(key, (frame, value));
            }
        } else {
            worker.local_slots.clear();
        }
        if worker.local_affines.len() <= 128 {
            for (key, value) in worker.local_affines.drain() {
                if let Some((used, _)) = self.affine_prefixes.get_mut(&key.globals) {
                    *used = frame;
                }
                self.local_affines.insert(key, (frame, value));
            }
        } else {
            worker.local_affines.clear();
        }
    }
}

/// Thread-local worker cache used during parallel binding execution.
/// Reads through the immutable published `&Cache` and writes misses locally
/// without locking; lightweight global/track entries merge back into `Cache`.
#[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
#[derive(Default)]
pub(super) struct WorkerCache {
    pub tracks: TrackCache,
    pub scratch: QueryScratch,
    global_hits: Vec<(usize, f32)>,
    slot_prefixes: FastMap<GlobalKey, SlotGlobalPrefix>,
    global_slots: FastMap<GlobalSampleKey, SlotSnapshot>,
    local_slots: FastMap<LocalKey, SlotSnapshot>,
    affine_prefixes: FastMap<GlobalKey, AffineGlobalPrefix>,
    global_affines: FastMap<GlobalSampleKey, AffineSample>,
    local_affines: FastMap<LocalKey, AffineSample>,
    touched_slot_prefixes: SmallVec<[GlobalKey; 4]>,
    touched_affine_prefixes: SmallVec<[GlobalKey; 4]>,
}

pub(super) struct Inputs<'a> {
    pub generation: &'a VolumeGeneration<Slots>,
    pub index: &'a Index,
    pub hour: f64,
    pub weather: &'a WeatherWeights,
    pub layers: &'a Layers,
}

impl Inputs<'_> {
    pub fn trace_slot(
        &self,
        target: VolumeTarget,
        point: VolumeSamplePoint,
        base: &Baseline,
        slot: Option<usize>,
    ) -> Result<VolumeTrace> {
        let g = self.generation;
        let globals = self.index.trace_candidates(point, false);
        let locals = self.index.trace_candidates(point, true);
        let mut tracks = TrackCache::default();
        let ready = |uid| g.resource_ready(uid);
        let mut evaluator = Evaluator::new(&g.table, &mut tracks, self.hour, self.weather)?
            .traced_slot(slot)
            .with_resources(g.revision.get(), &ready);
        if let Some(layers) = self.layers.values.get(&self.layers.scope(target)) {
            evaluator = evaluator.with_overrides(layers);
        }
        let prefix = evaluator.global_prefix(base, &globals.weighted())?;
        let sample = evaluator.evaluate_from(&prefix, &locals.weighted())?;
        Ok(VolumeTrace {
            point,
            hour: self.hour,
            weather: self.weather.clone(),
            candidates: globals.describe().chain(locals.describe()).collect(),
            sample,
        })
    }

    #[inline]
    fn effective_hour(&self, group_index: usize) -> f64 {
        if self.generation.programs.animated[group_index] {
            self.hour
        } else {
            0.
        }
    }

    pub fn sample(
        &self,
        cache: &mut Cache,
        stats: &mut VolumeStats,
        target: VolumeTarget,
        point: VolumeSamplePoint,
        id: Base,
        base: &Baseline,
    ) -> Result<Arc<Snapshot>> {
        let globals = GlobalKey {
            base: id,
            mask: point.layer_mask,
        };
        let scope = self.layers.scope(target);
        let pos_bits = point.position.map(|p| p.to_array().map(f32::to_bits));

        // 1. Check direct local cache hit if position is present.
        if let Some(position) = pos_bits {
            let local_key = LocalKey {
                globals,
                position,
                scope,
            };
            if let Some((last, value)) = cache.local_samples.get_mut(&local_key) {
                if *last != cache.frame
                    && let Some((used, _)) = cache.prefixes.get_mut(&globals)
                {
                    *used = cache.frame;
                }
                *last = cache.frame;
                stats.cache_hits += 1;
                return Ok(value.clone());
            }
            // Query BVH into reusable scratch; if zero local volumes hit, reuse global snapshot!
            let dist_tests = self.index.query_locals_into(point, &mut cache.scratch);
            stats.distance_tests += dist_tests;
            stats.candidates += cache.scratch.hits.len();
            if cache.scratch.hits.is_empty() {
                return self.sample_global_only(cache, stats, globals, scope, base);
            }
            return self.sample_local_hits(cache, stats, globals, local_key, base);
        }

        // 2. World sampling (no position): use global snapshot cache directly.
        self.sample_global_only(cache, stats, globals, scope, base)
    }

    fn sample_global_only(
        &self,
        cache: &mut Cache,
        stats: &mut VolumeStats,
        globals: GlobalKey,
        scope: VolumeTarget,
        base: &Baseline,
    ) -> Result<Arc<Snapshot>> {
        let global_key = GlobalSampleKey { globals, scope };
        if let Some((last, value)) = cache.global_samples.get_mut(&global_key) {
            if *last != cache.frame
                && let Some((used, _)) = cache.prefixes.get_mut(&globals)
            {
                *used = cache.frame;
            }
            *last = cache.frame;
            stats.cache_hits += 1;
            return Ok(value.clone());
        }
        let g = self.generation;
        let ready = |uid| g.resource_ready(uid);
        let hour = self.effective_hour(base.group().index);
        let mut evaluator = Evaluator::new(&g.table, &mut cache.tracks, hour, self.weather)?
            .with_resources(g.revision.get(), &ready);
        if let Some(layers) = self.layers.values.get(&scope) {
            evaluator = evaluator.with_overrides(layers);
        }
        let (last, prefix) = match cache.prefixes.entry(globals) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                self.index
                    .query_globals_into(globals.mask, &mut cache.global_hits);
                let mut sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
                self.index
                    .indexed_sources(false, &cache.global_hits, &mut sources);
                stats.candidates += sources.len();
                stats.prefixes += 1;
                entry.insert((
                    cache.frame,
                    evaluator.global_prefix_indexed(base, &sources)?,
                ))
            }
        };
        *last = cache.frame;
        stats.samples += 1;
        let sample = Arc::new(evaluator.evaluate_from_indexed(prefix, &[])?);
        cache
            .global_samples
            .insert(global_key, (cache.frame, sample.clone()));
        Ok(sample)
    }

    fn sample_local_hits(
        &self,
        cache: &mut Cache,
        stats: &mut VolumeStats,
        globals: GlobalKey,
        local_key: LocalKey,
        base: &Baseline,
    ) -> Result<Arc<Snapshot>> {
        let g = self.generation;
        let ready = |uid| g.resource_ready(uid);
        let hour = self.effective_hour(base.group().index);
        let mut evaluator = Evaluator::new(&g.table, &mut cache.tracks, hour, self.weather)?
            .with_resources(g.revision.get(), &ready);
        if let Some(layers) = self.layers.values.get(&local_key.scope) {
            evaluator = evaluator.with_overrides(layers);
        }
        let (last, prefix) = match cache.prefixes.entry(globals) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                self.index
                    .query_globals_into(globals.mask, &mut cache.global_hits);
                let mut sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
                self.index
                    .indexed_sources(false, &cache.global_hits, &mut sources);
                stats.candidates += sources.len();
                stats.prefixes += 1;
                entry.insert((
                    cache.frame,
                    evaluator.global_prefix_indexed(base, &sources)?,
                ))
            }
        };
        *last = cache.frame;
        let mut local_sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
        self.index
            .indexed_sources(true, &cache.scratch.hits, &mut local_sources);
        stats.samples += 1;
        let sample = Arc::new(evaluator.evaluate_from_indexed(prefix, &local_sources)?);
        cache
            .local_samples
            .insert(local_key, (cache.frame, sample.clone()));
        Ok(sample)
    }

    /// Single-slot cached sampling (used by bindings and Gameplay point queries).
    #[allow(clippy::too_many_arguments)]
    pub fn sample_slot(
        &self,
        cache: &mut Cache,
        stats: &mut VolumeStats,
        target: VolumeTarget,
        point: VolumeSamplePoint,
        slot: Slot<Value>,
        base: &Value,
    ) -> Result<SlotSnapshot> {
        let globals = GlobalKey {
            base: Base::binding(slot, base),
            mask: point.layer_mask,
        };
        let scope = self.layers.scope(target);
        if let Some(position) = point.position.map(|p| p.to_array().map(f32::to_bits)) {
            let local_key = LocalKey {
                globals,
                position,
                scope,
            };
            if let Some((last, value)) = cache.local_slots.get_mut(&local_key) {
                if *last != cache.frame
                    && let Some((used, _)) = cache.slot_prefixes.get_mut(&globals)
                {
                    *used = cache.frame;
                }
                *last = cache.frame;
                stats.cache_hits += 1;
                return Ok(value.clone());
            }
            let dist_tests = self.index.query_locals_into(point, &mut cache.scratch);
            stats.distance_tests += dist_tests;
            stats.candidates += cache.scratch.hits.len();
            if cache.scratch.hits.is_empty() {
                return self.sample_slot_global_only(cache, stats, globals, scope, slot, base);
            }
            let g = self.generation;
            let ready = |uid| g.resource_ready(uid);
            let hour = self.effective_hour(slot.group().index);
            let mut evaluator = Evaluator::new(&g.table, &mut cache.tracks, hour, self.weather)?
                .with_resources(g.revision.get(), &ready);
            if let Some(layers) = self.layers.values.get(&scope) {
                evaluator = evaluator.with_overrides(layers);
            }
            let (last, prefix) = match cache.slot_prefixes.entry(globals) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    self.index
                        .query_globals_into(globals.mask, &mut cache.global_hits);
                    let mut sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
                    self.index
                        .indexed_sources(false, &cache.global_hits, &mut sources);
                    stats.candidates += sources.len();
                    stats.prefixes += 1;
                    entry.insert((
                        cache.frame,
                        evaluator.slot_global_prefix_indexed(slot, base, &sources)?,
                    ))
                }
            };
            *last = cache.frame;
            let mut local_sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
            self.index
                .indexed_sources(true, &cache.scratch.hits, &mut local_sources);
            stats.samples += 1;
            let value = evaluator.evaluate_slot_from_indexed(prefix, &local_sources)?;
            cache
                .local_slots
                .insert(local_key, (cache.frame, value.clone()));
            return Ok(value);
        }
        self.sample_slot_global_only(cache, stats, globals, scope, slot, base)
    }

    fn sample_slot_global_only(
        &self,
        cache: &mut Cache,
        stats: &mut VolumeStats,
        globals: GlobalKey,
        scope: VolumeTarget,
        slot: Slot<Value>,
        base: &Value,
    ) -> Result<SlotSnapshot> {
        let global_key = GlobalSampleKey { globals, scope };
        if let Some((last, value)) = cache.global_slots.get_mut(&global_key) {
            if *last != cache.frame
                && let Some((used, _)) = cache.slot_prefixes.get_mut(&globals)
            {
                *used = cache.frame;
            }
            *last = cache.frame;
            stats.cache_hits += 1;
            return Ok(value.clone());
        }
        let g = self.generation;
        let ready = |uid| g.resource_ready(uid);
        let hour = self.effective_hour(slot.group().index);
        let mut evaluator = Evaluator::new(&g.table, &mut cache.tracks, hour, self.weather)?
            .with_resources(g.revision.get(), &ready);
        if let Some(layers) = self.layers.values.get(&scope) {
            evaluator = evaluator.with_overrides(layers);
        }
        let (last, prefix) = match cache.slot_prefixes.entry(globals) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                self.index
                    .query_globals_into(globals.mask, &mut cache.global_hits);
                let mut sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
                self.index
                    .indexed_sources(false, &cache.global_hits, &mut sources);
                stats.candidates += sources.len();
                stats.prefixes += 1;
                entry.insert((
                    cache.frame,
                    evaluator.slot_global_prefix_indexed(slot, base, &sources)?,
                ))
            }
        };
        *last = cache.frame;
        stats.samples += 1;
        let value = evaluator.evaluate_slot_from_indexed(prefix, &[])?;
        cache
            .global_slots
            .insert(global_key, (cache.frame, value.clone()));
        Ok(value)
    }

    /// Affine single-slot cached sampling: independent of entity initial base values.
    pub fn sample_affine(
        &self,
        cache: &mut Cache,
        stats: &mut VolumeStats,
        target: VolumeTarget,
        point: VolumeSamplePoint,
        slot: Slot<Value>,
    ) -> Result<AffineSample> {
        let globals = GlobalKey {
            base: Base::Affine(slot),
            mask: point.layer_mask,
        };
        let scope = self.layers.scope(target);
        if let Some(position) = point.position.map(|p| p.to_array().map(f32::to_bits)) {
            let local_key = LocalKey {
                globals,
                position,
                scope,
            };
            if let Some((last, value)) = cache.local_affines.get_mut(&local_key) {
                if *last != cache.frame
                    && let Some((used, _)) = cache.affine_prefixes.get_mut(&globals)
                {
                    *used = cache.frame;
                }
                *last = cache.frame;
                stats.cache_hits += 1;
                return Ok(*value);
            }
            let dist_tests = self.index.query_locals_into(point, &mut cache.scratch);
            stats.distance_tests += dist_tests;
            stats.candidates += cache.scratch.hits.len();
            if cache.scratch.hits.is_empty() {
                return self.sample_affine_global_only(cache, stats, globals, scope, slot);
            }
            let g = self.generation;
            let hour = self.effective_hour(slot.group().index);
            let mut evaluator = Evaluator::new(&g.table, &mut cache.tracks, hour, self.weather)?;
            if let Some(layers) = self.layers.values.get(&scope) {
                evaluator = evaluator.with_overrides(layers);
            }
            let (last, prefix) = match cache.affine_prefixes.entry(globals) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    self.index
                        .query_globals_into(globals.mask, &mut cache.global_hits);
                    let mut sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
                    self.index
                        .indexed_sources(false, &cache.global_hits, &mut sources);
                    stats.candidates += sources.len();
                    stats.prefixes += 1;
                    entry.insert((
                        cache.frame,
                        evaluator.affine_global_prefix_indexed(slot, &sources)?,
                    ))
                }
            };
            *last = cache.frame;
            let mut local_sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
            self.index
                .indexed_sources(true, &cache.scratch.hits, &mut local_sources);
            stats.samples += 1;
            let value = evaluator.evaluate_slot_affine_from_indexed(prefix, &local_sources)?;
            cache.local_affines.insert(local_key, (cache.frame, value));
            return Ok(value);
        }
        self.sample_affine_global_only(cache, stats, globals, scope, slot)
    }

    fn sample_affine_global_only(
        &self,
        cache: &mut Cache,
        stats: &mut VolumeStats,
        globals: GlobalKey,
        scope: VolumeTarget,
        slot: Slot<Value>,
    ) -> Result<AffineSample> {
        let global_key = GlobalSampleKey { globals, scope };
        if let Some((last, value)) = cache.global_affines.get_mut(&global_key) {
            if *last != cache.frame
                && let Some((used, _)) = cache.affine_prefixes.get_mut(&globals)
            {
                *used = cache.frame;
            }
            *last = cache.frame;
            stats.cache_hits += 1;
            return Ok(*value);
        }
        let g = self.generation;
        let hour = self.effective_hour(slot.group().index);
        let mut evaluator = Evaluator::new(&g.table, &mut cache.tracks, hour, self.weather)?;
        if let Some(layers) = self.layers.values.get(&scope) {
            evaluator = evaluator.with_overrides(layers);
        }
        let (last, prefix) = match cache.affine_prefixes.entry(globals) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                self.index
                    .query_globals_into(globals.mask, &mut cache.global_hits);
                let mut sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
                self.index
                    .indexed_sources(false, &cache.global_hits, &mut sources);
                stats.candidates += sources.len();
                stats.prefixes += 1;
                entry.insert((
                    cache.frame,
                    evaluator.affine_global_prefix_indexed(slot, &sources)?,
                ))
            }
        };
        *last = cache.frame;
        stats.samples += 1;
        let value = evaluator.evaluate_slot_affine_from_indexed(prefix, &[])?;
        cache
            .global_affines
            .insert(global_key, (cache.frame, value));
        Ok(value)
    }

    /// Lock-free worker single-slot sampling used during parallel binding execution.
    #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
    #[allow(clippy::too_many_arguments)]
    pub fn sample_slot_worker(
        &self,
        shared: &Cache,
        worker: &mut WorkerCache,
        stats: &mut VolumeStats,
        target: VolumeTarget,
        point: VolumeSamplePoint,
        slot: Slot<Value>,
        base: &Value,
    ) -> Result<SlotSnapshot> {
        let globals = GlobalKey {
            base: Base::binding(slot, base),
            mask: point.layer_mask,
        };
        let scope = self.layers.scope(target);
        if let Some(position) = point.position.map(|p| p.to_array().map(f32::to_bits)) {
            let local_key = LocalKey {
                globals,
                position,
                scope,
            };
            if let Some(value) = worker.local_slots.get(&local_key) {
                stats.cache_hits += 1;
                return Ok(value.clone());
            }
            if let Some((_, value)) = shared.local_slots.get(&local_key) {
                if worker.local_slots.len() < 128 {
                    worker.local_slots.insert(local_key, value.clone());
                }
                stats.cache_hits += 1;
                return Ok(value.clone());
            }
            let dist_tests = self.index.query_locals_into(point, &mut worker.scratch);
            stats.distance_tests += dist_tests;
            stats.candidates += worker.scratch.hits.len();
            if worker.scratch.hits.is_empty() {
                return self.sample_slot_global_only_worker(
                    shared, worker, stats, globals, scope, slot, base,
                );
            }
            let g = self.generation;
            let ready = |uid| g.resource_ready(uid);
            let hour = self.effective_hour(slot.group().index);
            let mut evaluator =
                Evaluator::new_worker(&g.table, &shared.tracks, &mut worker.tracks, hour, self.weather)?
                    .with_resources(g.revision.get(), &ready);
            if let Some(layers) = self.layers.values.get(&scope) {
                evaluator = evaluator.with_overrides(layers);
            }
            let prefix: &SlotGlobalPrefix = if let Some((last, p)) = shared.slot_prefixes.get(&globals) {
                if *last != shared.frame && !worker.touched_slot_prefixes.contains(&globals) {
                    worker.touched_slot_prefixes.push(globals);
                }
                p
            } else {
                match worker.slot_prefixes.entry(globals) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        self.index
                            .query_globals_into(globals.mask, &mut worker.global_hits);
                        let mut sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
                        self.index
                            .indexed_sources(false, &worker.global_hits, &mut sources);
                        stats.candidates += sources.len();
                        stats.prefixes += 1;
                        entry.insert(evaluator.slot_global_prefix_indexed(slot, base, &sources)?)
                    }
                }
            };
            let mut local_sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
            self.index
                .indexed_sources(true, &worker.scratch.hits, &mut local_sources);
            stats.samples += 1;
            let value = evaluator.evaluate_slot_from_indexed(prefix, &local_sources)?;
            worker.local_slots.insert(local_key, value.clone());
            return Ok(value);
        }
        self.sample_slot_global_only_worker(shared, worker, stats, globals, scope, slot, base)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
    #[allow(clippy::too_many_arguments)]
    fn sample_slot_global_only_worker(
        &self,
        shared: &Cache,
        worker: &mut WorkerCache,
        stats: &mut VolumeStats,
        globals: GlobalKey,
        scope: VolumeTarget,
        slot: Slot<Value>,
        base: &Value,
    ) -> Result<SlotSnapshot> {
        let global_key = GlobalSampleKey { globals, scope };
        if let Some(value) = worker.global_slots.get(&global_key) {
            stats.cache_hits += 1;
            return Ok(value.clone());
        }
        if let Some((_, value)) = shared.global_slots.get(&global_key) {
            worker.global_slots.insert(global_key, value.clone());
            stats.cache_hits += 1;
            return Ok(value.clone());
        }
        let g = self.generation;
        let ready = |uid| g.resource_ready(uid);
        let hour = self.effective_hour(slot.group().index);
        let mut evaluator =
            Evaluator::new_worker(&g.table, &shared.tracks, &mut worker.tracks, hour, self.weather)?
                .with_resources(g.revision.get(), &ready);
        if let Some(layers) = self.layers.values.get(&scope) {
            evaluator = evaluator.with_overrides(layers);
        }
        let prefix: &SlotGlobalPrefix = if let Some((last, p)) = shared.slot_prefixes.get(&globals) {
            if *last != shared.frame && !worker.touched_slot_prefixes.contains(&globals) {
                worker.touched_slot_prefixes.push(globals);
            }
            p
        } else {
            match worker.slot_prefixes.entry(globals) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    self.index
                        .query_globals_into(globals.mask, &mut worker.global_hits);
                    let mut sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
                    self.index
                        .indexed_sources(false, &worker.global_hits, &mut sources);
                    stats.candidates += sources.len();
                    stats.prefixes += 1;
                    entry.insert(evaluator.slot_global_prefix_indexed(slot, base, &sources)?)
                }
            }
        };
        stats.samples += 1;
        let value = evaluator.evaluate_slot_from_indexed(prefix, &[])?;
        worker.global_slots.insert(global_key, value.clone());
        Ok(value)
    }

    /// Lock-free worker affine sampling used during parallel binding execution.
    #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
    #[allow(clippy::too_many_arguments)]
    pub fn sample_affine_worker(
        &self,
        shared: &Cache,
        worker: &mut WorkerCache,
        stats: &mut VolumeStats,
        target: VolumeTarget,
        point: VolumeSamplePoint,
        slot: Slot<Value>,
    ) -> Result<AffineSample> {
        let globals = GlobalKey {
            base: Base::Affine(slot),
            mask: point.layer_mask,
        };
        let scope = self.layers.scope(target);
        if let Some(position) = point.position.map(|p| p.to_array().map(f32::to_bits)) {
            let local_key = LocalKey {
                globals,
                position,
                scope,
            };
            if let Some(value) = worker.local_affines.get(&local_key) {
                stats.cache_hits += 1;
                return Ok(*value);
            }
            if let Some((_, value)) = shared.local_affines.get(&local_key) {
                if worker.local_affines.len() < 128 {
                    worker.local_affines.insert(local_key, *value);
                }
                stats.cache_hits += 1;
                return Ok(*value);
            }
            let dist_tests = self.index.query_locals_into(point, &mut worker.scratch);
            stats.distance_tests += dist_tests;
            stats.candidates += worker.scratch.hits.len();
            if worker.scratch.hits.is_empty() {
                return self
                    .sample_affine_global_only_worker(shared, worker, stats, globals, scope, slot);
            }
            let g = self.generation;
            let hour = self.effective_hour(slot.group().index);
            let mut evaluator =
                Evaluator::new_worker(&g.table, &shared.tracks, &mut worker.tracks, hour, self.weather)?;
            if let Some(layers) = self.layers.values.get(&scope) {
                evaluator = evaluator.with_overrides(layers);
            }
            let prefix: &AffineGlobalPrefix =
                if let Some((last, p)) = shared.affine_prefixes.get(&globals) {
                    if *last != shared.frame && !worker.touched_affine_prefixes.contains(&globals) {
                        worker.touched_affine_prefixes.push(globals);
                    }
                    p
                } else {
                    match worker.affine_prefixes.entry(globals) {
                        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            self.index
                                .query_globals_into(globals.mask, &mut worker.global_hits);
                            let mut sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
                            self.index
                                .indexed_sources(false, &worker.global_hits, &mut sources);
                            stats.candidates += sources.len();
                            stats.prefixes += 1;
                            entry.insert(evaluator.affine_global_prefix_indexed(slot, &sources)?)
                        }
                    }
                };
            let mut local_sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
            self.index
                .indexed_sources(true, &worker.scratch.hits, &mut local_sources);
            stats.samples += 1;
            let value = evaluator.evaluate_slot_affine_from_indexed(prefix, &local_sources)?;
            worker.local_affines.insert(local_key, value);
            return Ok(value);
        }
        self.sample_affine_global_only_worker(shared, worker, stats, globals, scope, slot)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
    fn sample_affine_global_only_worker(
        &self,
        shared: &Cache,
        worker: &mut WorkerCache,
        stats: &mut VolumeStats,
        globals: GlobalKey,
        scope: VolumeTarget,
        slot: Slot<Value>,
    ) -> Result<AffineSample> {
        let global_key = GlobalSampleKey { globals, scope };
        if let Some(value) = worker.global_affines.get(&global_key) {
            stats.cache_hits += 1;
            return Ok(*value);
        }
        if let Some((_, value)) = shared.global_affines.get(&global_key) {
            worker.global_affines.insert(global_key, *value);
            stats.cache_hits += 1;
            return Ok(*value);
        }
        let g = self.generation;
        let hour = self.effective_hour(slot.group().index);
        let mut evaluator =
            Evaluator::new_worker(&g.table, &shared.tracks, &mut worker.tracks, hour, self.weather)?;
        if let Some(layers) = self.layers.values.get(&scope) {
            evaluator = evaluator.with_overrides(layers);
        }
        let prefix: &AffineGlobalPrefix =
            if let Some((last, p)) = shared.affine_prefixes.get(&globals) {
                if *last != shared.frame && !worker.touched_affine_prefixes.contains(&globals) {
                    worker.touched_affine_prefixes.push(globals);
                }
                p
            } else {
                match worker.affine_prefixes.entry(globals) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        self.index
                            .query_globals_into(globals.mask, &mut worker.global_hits);
                        let mut sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
                        self.index
                            .indexed_sources(false, &worker.global_hits, &mut sources);
                        stats.candidates += sources.len();
                        stats.prefixes += 1;
                        entry.insert(evaluator.affine_global_prefix_indexed(slot, &sources)?)
                    }
                }
            };
        stats.samples += 1;
        let value = evaluator.evaluate_slot_affine_from_indexed(prefix, &[])?;
        worker.global_affines.insert(global_key, value);
        Ok(value)
    }

    /// Read-only full-group query that reuses the published frame cache without
    /// mutating cache state or frame stats.
    pub fn query_readonly(
        &self,
        cache: &Cache,
        group: GroupId,
        position: glam::Vec3,
        mask: u32,
        base: &Baseline,
    ) -> Result<Arc<Snapshot>> {
        let id = Base::Consumer(group);
        let scope = self.layers.scope(VolumeTarget::World);
        let pos_bits = position.to_array().map(f32::to_bits);
        if let Some(hit) = cache.get_local_snapshot(id, mask, pos_bits, scope) {
            return Ok(hit);
        }
        let point = VolumeSamplePoint {
            position: Some(position),
            source: None,
            layer_mask: mask,
            fallback: None,
        };
        with_readonly_scratch(|scratch| {
            self.index.query_locals_into(point, &mut scratch.query);
            if scratch.query.hits.is_empty()
                && let Some(hit) = cache.get_global_snapshot(id, mask, scope)
            {
                return Ok(hit);
            }
            let g = self.generation;
            let ready = |uid| g.resource_ready(uid);
            let hour = self.effective_hour(group.index);
            let mut evaluator =
                Evaluator::new_readonly(&g.table, &cache.tracks, hour, self.weather)?
                    .with_resources(g.revision.get(), &ready);
            if let Some(layers) = self.layers.values.get(&scope) {
                evaluator = evaluator.with_overrides(layers);
            }
            let mut local_sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
            if !scratch.query.hits.is_empty() {
                self.index
                    .indexed_sources(true, &scratch.query.hits, &mut local_sources);
            }
            let sample = if let Some(prefix) = cache.get_global_prefix(id, mask) {
                evaluator.evaluate_from_indexed(prefix, &local_sources)?
            } else {
                self.index
                    .query_globals_into(mask, &mut scratch.global_hits);
                let mut global_sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
                self.index
                    .indexed_sources(false, &scratch.global_hits, &mut global_sources);
                evaluator.evaluate_globals_and_locals_indexed(
                    base,
                    &global_sources,
                    &local_sources,
                )?
            };
            Ok(Arc::new(sample))
        })
    }

    /// Read-only single-slot query reusing published snapshots/prefixes when available
    /// and falling back to single-slot evaluation without allocating a full group snapshot.
    pub fn query_readonly_slot(
        &self,
        cache: &Cache,
        slot: Slot<Value>,
        position: glam::Vec3,
        mask: u32,
        base: &Baseline,
    ) -> Result<SlotSnapshot> {
        let group_id = Base::Consumer(slot.group());
        let scope = self.layers.scope(VolumeTarget::World);
        let pos_bits = position.to_array().map(f32::to_bits);
        if let Some(hit) = cache.get_local_snapshot(group_id, mask, pos_bits, scope)
            && let Some(value) = hit.read(slot)
        {
            return Ok(SlotSnapshot {
                value,
                contributed: hit.contributed(slot),
            });
        }
        let point = VolumeSamplePoint {
            position: Some(position),
            source: None,
            layer_mask: mask,
            fallback: None,
        };
        with_readonly_scratch(|scratch| {
            self.index.query_locals_into(point, &mut scratch.query);
            if scratch.query.hits.is_empty()
                && let Some(hit) = cache.get_global_snapshot(group_id, mask, scope)
                && let Some(value) = hit.read(slot)
            {
                return Ok(SlotSnapshot {
                    value,
                    contributed: hit.contributed(slot),
                });
            }
            let g = self.generation;
            let ready = |uid| g.resource_ready(uid);
            let hour = self.effective_hour(slot.group().index);
            let mut local_sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
            if !scratch.query.hits.is_empty() {
                self.index
                    .indexed_sources(true, &scratch.query.hits, &mut local_sources);
            }
            // Fast path: reuse published consumer group GlobalPrefix directly without
            // allocating TrackCache, cloning baseline Value, or building a SlotGlobalPrefix.
            if let Some(prefix) = cache.get_global_prefix(group_id, mask) {
                let mut evaluator =
                    Evaluator::new_readonly(&g.table, &cache.tracks, hour, self.weather)?
                        .with_resources(g.revision.get(), &ready);
                if let Some(layers) = self.layers.values.get(&scope) {
                    evaluator = evaluator.with_overrides(layers);
                }
                return evaluator.evaluate_slot_from_group_prefix_indexed(
                    slot,
                    prefix,
                    &local_sources,
                );
            }
            let base_val = base.value(slot)?;
            if scratch.query.hits.is_empty() {
                if let Some(hit) = cache.get_global_slot(slot, &base_val, mask, scope) {
                    return Ok(hit.clone());
                }
            } else if let Some(hit) = cache.get_local_slot(slot, &base_val, mask, pos_bits, scope) {
                return Ok(hit.clone());
            }
            let mut evaluator =
                Evaluator::new_readonly(&g.table, &cache.tracks, hour, self.weather)?
                    .with_resources(g.revision.get(), &ready);
            if let Some(layers) = self.layers.values.get(&scope) {
                evaluator = evaluator.with_overrides(layers);
            }
            if let Some(prefix) = cache.get_slot_prefix(slot, &base_val, mask) {
                evaluator.evaluate_slot_from_indexed(prefix, &local_sources)
            } else {
                self.index
                    .query_globals_into(mask, &mut scratch.global_hits);
                let mut global_sources = SmallVec::<[IndexedSource<'_>; 8]>::new();
                self.index
                    .indexed_sources(false, &scratch.global_hits, &mut global_sources);
                evaluator.evaluate_slot_globals_and_locals_indexed(
                    slot,
                    &base_val,
                    &global_sources,
                    &local_sources,
                )
            }
        })
    }
}

#[derive(Default)]
struct ReadonlyScratch {
    query: QueryScratch,
    global_hits: Vec<(usize, f32)>,
}

std::thread_local! {
    static READONLY_SCRATCH: std::cell::RefCell<ReadonlyScratch> =
        std::cell::RefCell::new(ReadonlyScratch::default());
}

fn with_readonly_scratch<R>(f: impl FnOnce(&mut ReadonlyScratch) -> R) -> R {
    READONLY_SCRATCH.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            f(&mut guard)
        } else {
            let mut fallback = ReadonlyScratch::default();
            f(&mut fallback)
        }
    })
}
