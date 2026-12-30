use super::{
    Baseline, Evaluator, GlobalPrefix, GroupId, Slot, Snapshot, TrackCache, Value, VolumeTarget,
    assets::Slots, commands::Layers,
};
use crate::{
    environment::WeatherWeights,
    fileloader::volume::VolumeGeneration,
    foundation::Result,
    scene::{
        VolumeSamplePoint,
        streaming::volume::{Index, VolumeCandidate},
    },
};
use std::{collections::HashMap, sync::Arc};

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
}

impl Base {
    fn group(self) -> GroupId {
        match self {
            Self::Consumer(group) => group,
            Self::Binding(slot, _) => slot.group(),
        }
    }
    pub fn binding(slot: Slot<Value>, initial: &Value) -> Self {
        let mut bits = [0; 4];
        match initial {
            Value::Float(x) => bits[0] = x.to_bits(),
            Value::Color(v) | Value::Vec3(v) => bits[..3].copy_from_slice(&v.map(f32::to_bits)),
            Value::Quaternion(v) | Value::Vec4(v) => bits = v.map(f32::to_bits),
            Value::Vec2(v) => bits[..2].copy_from_slice(&v.map(f32::to_bits)),
            Value::Bool(v) => bits[0] = *v as u32,
            _ => unreachable!("unsupported binding operand"),
        }
        Self::Binding(slot, bits)
    }
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct GlobalKey {
    base: Base,
    mask: u32,
}

#[derive(PartialEq, Eq, Hash)]
struct Key {
    globals: GlobalKey,
    position: Option<[u32; 3]>,
    scope: VolumeTarget,
}

#[derive(Default)]
pub(super) struct Cache {
    pub tracks: TrackCache,
    prefixes: HashMap<GlobalKey, (u64, GlobalPrefix)>,
    samples: HashMap<Key, (u64, Arc<Snapshot>)>,
    frame: u64,
    tracks_before: u64,
}

impl Cache {
    pub fn begin(
        &mut self,
        invalidate: bool,
        (globals, locals): (u32, u32),
        animated: Option<&[bool]>,
    ) {
        self.tracks_before = self.tracks.samples();
        if invalidate {
            self.prefixes.clear();
            self.samples.clear();
        } else {
            let keep = |key: GlobalKey| {
                key.mask & globals == 0
                    && !animated.is_some_and(|tracks| tracks[key.base.group().index])
            };
            self.prefixes
                .retain(|key, (last, _)| *last == self.frame && keep(*key));
            self.samples.retain(|key, (last, _)| {
                *last == self.frame
                    && keep(key.globals)
                    && (key.position.is_none() || key.globals.mask & locals == 0)
            });
        }
        self.frame += 1;
    }

    pub fn track_samples(&self) -> u64 {
        self.tracks.samples() - self.tracks_before
    }
}

pub(super) struct Inputs<'a> {
    pub generation: &'a VolumeGeneration<Slots>,
    pub index: &'a Index,
    pub hour: f64,
    pub weather: &'a WeatherWeights,
    pub layers: &'a Layers,
}

impl Inputs<'_> {
    pub fn trace(
        &self,
        target: VolumeTarget,
        point: VolumeSamplePoint,
        base: &Baseline,
    ) -> Result<VolumeTrace> {
        let g = self.generation;
        let globals = self.index.candidates(point, false);
        let locals = self.index.candidates(point, true);
        let mut tracks = TrackCache::default();
        let ready = |uid| g.resource_ready(uid);
        let mut evaluator = Evaluator::new(&g.table, &mut tracks, self.hour, self.weather)?
            .traced()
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
        let key = Key {
            globals,
            position: point.position.map(|p| p.to_array().map(f32::to_bits)),
            scope,
        };
        if let Some((last, value)) = cache.samples.get_mut(&key) {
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
        let hour = if g.programs.animated[base.group().index] {
            self.hour
        } else {
            0.
        };
        let mut evaluator = Evaluator::new(&g.table, &mut cache.tracks, hour, self.weather)?
            .with_resources(g.revision.get(), &ready);
        if let Some(layers) = self.layers.values.get(&scope) {
            evaluator = evaluator.with_overrides(layers);
        }
        let (last, prefix) = match cache.prefixes.entry(globals) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let candidates = self.index.candidates(point, false);
                let sources = candidates.weighted();
                stats.candidates += sources.len();
                stats.prefixes += 1;
                entry.insert((cache.frame, evaluator.global_prefix(base, &sources)?))
            }
        };
        *last = cache.frame;
        let locals = self.index.candidates(point, true);
        let sources = locals.weighted();
        stats.candidates += sources.len();
        stats.distance_tests += sources.len();
        stats.samples += 1;
        let sample = Arc::new(evaluator.evaluate_from(prefix, &sources)?);
        cache.samples.insert(key, (cache.frame, sample.clone()));
        Ok(sample)
    }
}
