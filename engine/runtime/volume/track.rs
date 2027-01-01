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
    choices: Vec<String>,
}

impl Track {
    /// Normalize authoring hours once. Even e.g. -1 and 23 are the same key.
    pub fn compile(&self, field: &FieldDefinition) -> Result<CompiledTrack> {
        ensure(!self.keys.is_empty(), "empty enabled track")?;
        let mut keys = Vec::with_capacity(self.keys.len());
        for key in &self.keys {
            field.validate_value(&key.value)?;
            keys.push((
                normalize_hour(key.hour)?,
                Sample::from_validated(field, &key.value),
            ));
        }
        keys.sort_by(|a, b| a.0.total_cmp(&b.0));
        ensure(
            keys.windows(2).all(|w| w[0].0 != w[1].0),
            "duplicate track hour",
        )?;
        let choices = if field.kind() == ValueKind::Enum {
            field.choices.clone()
        } else {
            Vec::new()
        };
        Ok(CompiledTrack {
            kind: field.kind(),
            interpolation: self.interpolation,
            keys,
            choices,
        })
    }
}

impl CompiledTrack {
    /// Standalone sampling for tooling. The evaluator carries unrounded samples through blending.
    pub fn sample(&self, hour: f64) -> Result<Value> {
        Ok(self
            .at(normalize_hour(hour)?)
            .finish_with(self.kind, &self.choices))
    }

    pub(super) fn constant(&self) -> Option<Sample> {
        (self.keys.len() == 1).then(|| self.keys[0].1)
    }

    pub(super) fn at(&self, hour: f64) -> Sample {
        let n = self.keys.len();
        let i = self.keys.partition_point(|(time, _)| *time <= hour);
        let (a, x) = self.keys[(i + n - 1) % n];
        if n == 1 || self.kind.discrete() || a == hour {
            return x;
        }
        let (b, y) = self.keys[i % n];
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
/// Only a new compiled table data revision invalidates every entry. The count is cumulative.
#[derive(Default, Debug)]
pub struct TrackCache {
    data_revision: u64,
    entries: Vec<Option<(f64, Sample)>>,
    samples: u64,
}

impl TrackCache {
    pub fn samples(&self) -> u64 {
        self.samples
    }

    #[inline]
    pub(super) fn get(&self, data_revision: u64, index: usize, hour: f64) -> Option<Sample> {
        if data_revision != self.data_revision {
            return None;
        }
        match self.entries.get(index).copied().flatten() {
            Some((time, sample)) if time == hour => Some(sample),
            _ => None,
        }
    }

    pub(super) fn sample(
        &mut self,
        data_revision: u64,
        tracks: &[CompiledTrack],
        index: usize,
        hour: f64,
    ) -> Sample {
        if data_revision != self.data_revision {
            self.entries.clear();
            self.entries.resize_with(tracks.len(), || None);
            self.data_revision = data_revision;
        }
        let entry = &mut self.entries[index];
        if let Some((time, sample)) = *entry
            && time == hour
        {
            return sample;
        }
        let sample = tracks[index].at(hour);
        *entry = Some((hour, sample));
        self.samples += 1;
        sample
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
    #[inline]
    pub(super) fn sample_with_fallback(
        &mut self,
        shared: &TrackCache,
        data_revision: u64,
        tracks: &[CompiledTrack],
        index: usize,
        hour: f64,
    ) -> Sample {
        if let Some(sample) = shared.get(data_revision, index, hour) {
            return sample;
        }
        self.sample(data_revision, tracks, index, hour)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
    pub(crate) fn merge_from(&mut self, other: &TrackCache) {
        if other.entries.is_empty() {
            return;
        }
        if self.data_revision != other.data_revision {
            self.entries.clear();
            self.entries.resize_with(other.entries.len(), || None);
            self.data_revision = other.data_revision;
        } else if self.entries.len() < other.entries.len() {
            self.entries.resize_with(other.entries.len(), || None);
        }
        for (dst, &src) in self.entries.iter_mut().zip(&other.entries) {
            if let Some(entry) = src {
                *dst = Some(entry);
            }
        }
        self.samples += other.samples;
    }
}
