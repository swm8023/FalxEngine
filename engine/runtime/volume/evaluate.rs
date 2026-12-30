use super::{
    Baseline, CompiledTable, GroupId, Overrides, Slot, SlotValue, TrackCache, Value, ValueKind,
    table::Input, value::Sample,
};
use crate::{
    environment::{WeatherWeights, normalize_hour},
    fileloader::uid::AssetUid,
    foundation::{Error, Result, ensure},
};
use std::collections::BTreeMap;

/// Already filtered and ordered by the caller. Weight includes the spatial
/// factor. A configured but unavailable Profile inherits the lower layer.
#[derive(Clone, Copy, Debug)]
pub struct WeightedSource<'a> {
    pub key: &'a str,
    pub weight: f32,
    pub default: Option<AssetUid>,
    pub variants: &'a [(&'a str, AssetUid)],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Default,
    Variant,
    Override { priority: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Applied,
    Inherited,
    Disabled,
    ProfileUnavailable,
    ResourceUnavailable,
    BelowThreshold,
    ZeroWeight,
}

#[derive(Clone, Debug)]
pub struct TraceStep {
    pub source: String,
    pub origin: Origin,
    pub profile: Option<AssetUid>,
    pub weight: f32,
    pub outcome: Outcome,
}

#[derive(Clone, Debug)]
pub struct BranchTrace {
    pub weight: f64,
    pub value: Value,
    /// Integer fields retain this fraction for the subsequent weather merge.
    pub unrounded_int: Option<f64>,
    pub steps: Vec<TraceStep>,
}

#[derive(Clone, Debug)]
pub struct FieldTrace {
    pub baseline: Value,
    pub branches: BTreeMap<String, BranchTrace>,
    pub overrides: Vec<TraceStep>,
}

/// Immutable, owned output for a single group. Slot reads check both group and
/// generation. No references to the evaluator, source assets or ECS are kept.
#[derive(Clone, Debug)]
pub struct Snapshot {
    group: GroupId,
    values: Vec<Value>,
    contributed: Vec<bool>,
    traces: Option<Vec<FieldTrace>>,
}

impl Snapshot {
    pub fn group(&self) -> GroupId {
        self.group
    }

    pub fn read<T: SlotValue>(&self, slot: Slot<T>) -> Option<T> {
        if self.group != slot.group {
            return None;
        }
        T::read(&self.values[slot.index])
    }

    pub fn contributed<T>(&self, slot: Slot<T>) -> bool {
        self.group == slot.group && self.contributed[slot.index]
    }

    pub fn trace<T>(&self, slot: Slot<T>) -> Option<&FieldTrace> {
        if self.group != slot.group {
            return None;
        }
        self.traces.as_ref()?.get(slot.index)
    }
}

#[derive(Clone, Debug)]
struct State {
    value: Sample,
    contributed: bool,
}

type Ready<'a> = dyn Fn(AssetUid) -> bool + 'a;

impl State {
    fn apply(&mut self, value: &Sample, weight: f32, ready: Option<&Ready<'_>>) -> Outcome {
        if weight == 0. {
            return Outcome::ZeroWeight;
        }
        if let Sample::Discrete(v) = value {
            if weight < 0.5 {
                return Outcome::BelowThreshold;
            }
            if let Value::Resource(uid) = v
                && !ready.is_some_and(|f| f(*uid))
            {
                return Outcome::ResourceUnavailable;
            }
        }
        self.value = self.value.blend(value, weight as f64);
        self.contributed = true;
        Outcome::Applied
    }
}

#[derive(Clone, Debug)]
struct Branch {
    fields: Vec<State>,
    steps: Option<Vec<Vec<TraceStep>>>,
}

/// An unmerged per-weather result. Scope it to one World, baseline, mask and
/// ordered global list. Rebuild after changes to those caller-owned inputs.
/// The evaluator checks time, weather, layout, tracing and readiness revision.
#[derive(Clone, Debug)]
pub struct GlobalPrefix {
    group: GroupId,
    hour: f64,
    weather: WeatherWeights,
    readiness: Option<u64>,
    baseline: Option<Vec<Value>>,
    branches: Vec<Branch>,
}

/// One read-only environment input set. Only the caller-owned track cache is mutated.
pub struct Evaluator<'a> {
    table: &'a CompiledTable,
    cache: &'a mut TrackCache,
    hour: f64,
    weather: &'a WeatherWeights,
    traced: bool,
    readiness: Option<u64>,
    ready: Option<&'a Ready<'a>>,
    overrides: Option<&'a Overrides>,
}

impl<'a> Evaluator<'a> {
    pub fn new(
        table: &'a CompiledTable,
        cache: &'a mut TrackCache,
        hour: f64,
        weather: &'a WeatherWeights,
    ) -> Result<Self> {
        Ok(Self {
            table,
            cache,
            hour: normalize_hour(hour)?,
            weather,
            traced: false,
            readiness: None,
            ready: None,
            overrides: None,
        })
    }

    pub fn traced(mut self) -> Self {
        self.traced = true;
        self
    }

    /// Without this predicate resource assignments never displace the consumer
    /// baseline. Change revision whenever the set of legal, ready handles changes.
    pub fn with_resources(mut self, revision: u64, ready: &'a Ready<'a>) -> Self {
        self.readiness = Some(revision);
        self.ready = Some(ready);
        self
    }

    pub fn with_overrides(mut self, overrides: &'a Overrides) -> Self {
        self.overrides = Some(overrides);
        self
    }

    pub fn evaluate(
        &mut self,
        base: &Baseline,
        sources: &[WeightedSource<'_>],
    ) -> Result<Snapshot> {
        let mut branches = self.start(base)?;
        self.apply(base.group, &mut branches, sources)?;
        self.finish(base.group, branches, self.traced.then_some(&base.values))
    }

    pub fn global_prefix(
        &mut self,
        base: &Baseline,
        globals: &[WeightedSource<'_>],
    ) -> Result<GlobalPrefix> {
        let mut branches = self.start(base)?;
        self.apply(base.group, &mut branches, globals)?;
        Ok(GlobalPrefix {
            group: base.group,
            hour: self.hour,
            weather: self.weather.clone(),
            readiness: self.readiness,
            baseline: self.traced.then(|| base.values.clone()),
            branches,
        })
    }

    pub fn evaluate_from(
        &mut self,
        prefix: &GlobalPrefix,
        locals: &[WeightedSource<'_>],
    ) -> Result<Snapshot> {
        ensure(
            prefix.group.generation == self.table.generation()
                && prefix.hour == self.hour
                && prefix.weather == *self.weather
                && prefix.readiness == self.readiness
                && prefix.baseline.is_some() == self.traced,
            "stale global volume prefix",
        )?;
        let mut branches = prefix.branches.clone();
        self.apply(prefix.group, &mut branches, locals)?;
        self.finish(prefix.group, branches, prefix.baseline.as_deref())
    }

    fn start(&self, base: &Baseline) -> Result<Vec<Branch>> {
        ensure(
            base.group.generation == self.table.generation(),
            "stale volume baseline",
        )?;
        let fields = base
            .values
            .iter()
            .map(|v| State {
                value: Sample::from(v),
                contributed: false,
            })
            .collect();
        let steps = self.traced.then(|| vec![Vec::new(); base.values.len()]);
        Ok(vec![Branch { fields, steps }; self.weather.iter().len()])
    }

    fn apply(
        &mut self,
        group: GroupId,
        branches: &mut [Branch],
        sources: &[WeightedSource<'_>],
    ) -> Result<()> {
        let table = self.table;
        let fields = |uid: AssetUid| table.profiles.get(&uid)?.groups.get(&group.index);
        for source in sources {
            if !source.weight.is_finite() {
                return Err(Error(format!("volume '{}': non-finite weight", source.key)));
            }
            let weight = source.weight.clamp(0., 1.);
            if weight == 0. && !self.traced {
                continue;
            }
            let defaults = source.default.and_then(fields);
            for ((weather, _), branch) in self.weather.iter().zip(branches.iter_mut()) {
                let variant = source
                    .variants
                    .iter()
                    .find(|(key, _)| *key == weather)
                    .map(|(_, uid)| *uid);
                let variants = variant.and_then(fields);
                let pending = variant.is_some_and(|id| !table.profiles.contains_key(&id));
                if !self.traced && (pending || (defaults.is_none() && variants.is_none())) {
                    continue;
                }
                for (i, state) in branch.fields.iter_mut().enumerate() {
                    // Exactly one candidate per source. A disabled or absent
                    // variant field falls through to the same source's default.
                    let selected = variants.and_then(|v| v[i].as_ref()).filter(|v| v.enabled());
                    let (origin, uid, input) = if pending || selected.is_some() {
                        (Origin::Variant, variant, selected)
                    } else {
                        (
                            Origin::Default,
                            source.default,
                            defaults.and_then(|d| d[i].as_ref()),
                        )
                    };
                    let outcome = if weight == 0. {
                        Outcome::ZeroWeight
                    } else if let Some(input) = input {
                        match input {
                            Input::Disabled => Outcome::Disabled,
                            Input::Constant(value) => state.apply(value, weight, self.ready),
                            Input::Animated(index) => {
                                let sample = self.cache.sample(
                                    table.generation(),
                                    &table.tracks,
                                    *index,
                                    self.hour,
                                );
                                state.apply(sample, weight, self.ready)
                            }
                        }
                    } else if uid.is_some_and(|id| !table.profiles.contains_key(&id)) {
                        Outcome::ProfileUnavailable
                    } else {
                        Outcome::Inherited
                    };
                    if let Some(steps) = &mut branch.steps {
                        steps[i].push(TraceStep {
                            source: source.key.into(),
                            origin,
                            profile: uid,
                            weight,
                            outcome,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    fn finish(
        &self,
        group: GroupId,
        mut branches: Vec<Branch>,
        base: Option<&[Value]>,
    ) -> Result<Snapshot> {
        let (name, definition) = &self.table.layout.groups[group.index];
        let mut traces = base.map(|values| {
            values
                .iter()
                .map(|v| FieldTrace {
                    baseline: v.clone(),
                    branches: BTreeMap::new(),
                    overrides: Vec::new(),
                })
                .collect::<Vec<_>>()
        });
        let mut merged = Vec::with_capacity(definition.fields.len());
        for (i, field) in definition.fields.iter().enumerate() {
            if let Some(traces) = &mut traces {
                for ((key, weight), branch) in self.weather.iter().zip(&mut branches) {
                    let value = &branch.fields[i].value;
                    let unrounded_int = match value {
                        Sample::Linear(v) if field.kind() == ValueKind::Int => Some(v[0]),
                        _ => None,
                    };
                    traces[i].branches.insert(
                        key.into(),
                        BranchTrace {
                            weight,
                            value: value.finish(field.kind()),
                            unrounded_int,
                            steps: std::mem::take(&mut branch.steps.as_mut().unwrap()[i]),
                        },
                    );
                }
            }
            merged.push(combine(self.weather, &branches, i));
        }
        if let Some(overrides) = self.overrides {
            ensure(
                overrides.layout.generation == group.generation,
                "stale volume overrides",
            )?;
            for layer in &overrides.layers {
                for (&(_, i), value) in layer.fields.range((group, 0)..=(group, usize::MAX)) {
                    let outcome = merged[i].apply(value, layer.weight, self.ready);
                    if let Some(traces) = &mut traces {
                        traces[i].overrides.push(TraceStep {
                            source: layer.key.clone(),
                            profile: None,
                            weight: layer.weight,
                            origin: Origin::Override {
                                priority: layer.priority,
                            },
                            outcome,
                        });
                    }
                }
            }
        }
        let mut values = Vec::with_capacity(merged.len());
        let mut contributed = Vec::with_capacity(merged.len());
        for (state, field) in merged.into_iter().zip(&definition.fields) {
            let value = state.value.finish(field.kind());
            field
                .validate_value(&value)
                .map_err(|e| Error(format!("group '{name}' field '{}': {e}", field.key)))?;
            values.push(value);
            contributed.push(state.contributed);
        }
        Ok(Snapshot {
            group,
            values,
            contributed,
            traces,
        })
    }
}

/// Weights are positive and already in stable key order. Only the winning
/// branch contributes to a discrete result, including a tie for first place.
fn combine(weights: &WeatherWeights, branches: &[Branch], i: usize) -> State {
    let mut result = branches[0].fields[i].clone();
    // Avoid passing an untouched baseline through numerical interpolation.
    if branches.len() == 1 || !branches.iter().any(|b| b.fields[i].contributed) {
        return result;
    }
    let mut largest = 0.;
    let mut total = 0.;
    let mut sum = [0.; 4];
    for ((_, weight), branch) in weights.iter().zip(branches) {
        let state = &branch.fields[i];
        total += weight;
        match &state.value {
            Sample::Discrete(_) => {
                if weight > largest {
                    largest = weight;
                    result = state.clone();
                }
            }
            Sample::Linear(v) => {
                for j in 0..4 {
                    sum[j] += v[j] * weight
                }
                result.contributed |= state.contributed;
            }
            Sample::Angle(_) | Sample::Rotation(_) => {
                result.value = result.value.blend(&state.value, weight / total);
                result.contributed |= state.contributed;
            }
        }
    }
    if let Sample::Linear(v) = &mut result.value {
        *v = sum;
    }
    result
}
