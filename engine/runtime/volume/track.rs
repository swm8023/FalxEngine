use super::{FieldDefinition, Interpolation, Track, Value, ValueKind, value::Sample};
use crate::{
    environment::normalize_hour,
    foundation::{Result, ensure},
};

#[derive(Clone, Debug)]
pub struct CompiledTrack {
    kind: ValueKind,
    interpolation: Interpolation,
    keys: Vec<(f64, Sample)>,
}

impl Track {
    /// Normalize authoring hours once. Even e.g. -1 and 23 are the same key.
    pub fn compile(&self, field: &FieldDefinition) -> Result<CompiledTrack> {
        ensure(!self.keys.is_empty(), "empty enabled track")?;
        let mut keys = Vec::with_capacity(self.keys.len());
        for key in &self.keys {
            field.validate_value(&key.value)?;
            keys.push((normalize_hour(key.hour)?, Sample::from(&key.value)));
        }
        keys.sort_by(|a, b| a.0.total_cmp(&b.0));
        ensure(
            keys.windows(2).all(|w| w[0].0 != w[1].0),
            "duplicate track hour",
        )?;
        Ok(CompiledTrack {
            kind: field.kind(),
            interpolation: self.interpolation,
            keys,
        })
    }
}

impl CompiledTrack {
    /// Standalone sampling for tooling. The evaluator carries unrounded samples through blending.
    pub fn sample(&self, hour: f64) -> Result<Value> {
        Ok(self.at(normalize_hour(hour)?).finish(self.kind))
    }

    pub(super) fn constant(&self) -> Option<&Sample> {
        (self.keys.len() == 1).then(|| &self.keys[0].1)
    }

    fn at(&self, hour: f64) -> Sample {
        let n = self.keys.len();
        let i = self.keys.partition_point(|(time, _)| *time <= hour);
        let (a, x) = &self.keys[(i + n - 1) % n];
        if n == 1 || self.kind.discrete() || *a == hour {
            return x.clone();
        }
        let (b, y) = &self.keys[i % n];
        let elapsed = if i == 0 { (24. - a) + hour } else { hour - a };
        let span = if i == 0 || i == n {
            (24. - a) + b
        } else {
            b - a
        };
        let t = elapsed / span;
        x.blend(
            y,
            match self.interpolation {
                Interpolation::Linear => t,
                Interpolation::Smoothstep => t * t * (3. - 2. * t),
            },
        )
    }
}

/// Per World or worker. Reuses each animated track at its last normalized hour.
/// Only a new compiled table invalidates every entry. The count is cumulative.
#[derive(Default, Debug)]
pub struct TrackCache {
    generation: u64,
    entries: Vec<Option<(f64, Sample)>>,
    samples: u64,
}

impl TrackCache {
    pub fn samples(&self) -> u64 {
        self.samples
    }

    pub(super) fn sample(
        &mut self,
        generation: u64,
        tracks: &[CompiledTrack],
        index: usize,
        hour: f64,
    ) -> &Sample {
        if generation != self.generation {
            self.entries.clear();
            self.entries.resize_with(tracks.len(), || None);
            self.generation = generation;
        }
        let entry = &mut self.entries[index];
        if entry.as_ref().is_none_or(|(time, _)| *time != hour) {
            *entry = Some((hour, tracks[index].at(hour)));
            self.samples += 1;
        }
        &entry.as_ref().unwrap().1
    }
}
