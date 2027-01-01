use super::{
    Baseline, CompiledTable, FieldDefinition, GroupId, Overrides, Slot, SlotValue, TrackCache,
    Value, ValueKind,
    table::{CompiledGroup, EnabledInput},
    value::{DiscreteSample, Sample},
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

/// Zero-allocation source reference borrowing pre-flattened weather variants from `Index`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct IndexedSource<'a> {
    pub weight: f32,
    pub default: Option<AssetUid>,
    pub variants: &'a [(Box<str>, AssetUid)],
}

trait SourceInput {
    fn key(&self) -> &str;
    fn weight(&self) -> f32;
    fn default_profile(&self) -> Option<AssetUid>;
    fn variant_for(&self, weather: &str) -> Option<AssetUid>;
}

impl SourceInput for WeightedSource<'_> {
    #[inline]
    fn key(&self) -> &str {
        self.key
    }
    #[inline]
    fn weight(&self) -> f32 {
        self.weight
    }
    #[inline]
    fn default_profile(&self) -> Option<AssetUid> {
        self.default
    }
    #[inline]
    fn variant_for(&self, weather: &str) -> Option<AssetUid> {
        self.variants
            .iter()
            .find(|(k, _)| *k == weather)
            .map(|(_, uid)| *uid)
    }
}

impl SourceInput for IndexedSource<'_> {
    #[inline]
    fn key(&self) -> &str {
        "<indexed>"
    }
    #[inline]
    fn weight(&self) -> f32 {
        self.weight
    }
    #[inline]
    fn default_profile(&self) -> Option<AssetUid> {
        self.default
    }
    #[inline]
    fn variant_for(&self, weather: &str) -> Option<AssetUid> {
        self.variants
            .iter()
            .find(|(k, _)| k.as_ref() == weather)
            .map(|(_, uid)| *uid)
    }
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

#[derive(Clone, Debug)]
enum SnapshotTraces {
    All(Vec<FieldTrace>),
    Single(usize, Box<FieldTrace>),
}

/// Immutable, owned output for a single group. Slot reads check both group and
/// generation. No references to the evaluator, source assets or ECS are kept.
#[derive(Clone, Debug)]
pub struct Snapshot {
    group: GroupId,
    values: Vec<Value>,
    contributed: Vec<bool>,
    traces: Option<SnapshotTraces>,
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
        match self.traces.as_ref()? {
            SnapshotTraces::All(v) => v.get(slot.index),
            SnapshotTraces::Single(index, trace) => (*index == slot.index).then_some(trace.as_ref()),
        }
    }
}

/// Output of evaluating a single slot without allocating a full group `Snapshot`.
#[derive(Clone, Debug, PartialEq)]
pub struct SlotSnapshot {
    pub value: Value,
    pub contributed: bool,
}

impl SlotSnapshot {
    pub fn read<T: SlotValue>(&self) -> Option<T> {
        T::read(&self.value)
    }
}

/// Linear field evaluation factored as `final(base) = keep * base + accum`.
/// Independent of any entity's base value so distinct bases share one evaluation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AffineSample {
    pub keep: f64,
    pub accum: [f64; 4],
    pub contributed: bool,
}

impl AffineSample {
    pub const IDENTITY: Self = Self {
        keep: 1.,
        accum: [0.; 4],
        contributed: false,
    };

    #[inline]
    fn apply_linear(&mut self, value: [f64; 4], alpha: f64) {
        if alpha <= 0. {
            return;
        }
        if alpha >= 1. {
            self.keep = 0.;
            self.accum = value;
        } else {
            let inv = 1. - alpha;
            self.keep *= inv;
            for (dst, src) in self.accum.iter_mut().zip(value) {
                *dst = *dst * inv + src * alpha;
            }
        }
        self.contributed = true;
    }

    /// Evaluates `keep * base + accum` for a concrete base `Value`, preserving
    /// baseline validation and final field range validation.
    pub fn apply_to(self, field: &FieldDefinition, base: &Value) -> Result<Option<Value>> {
        ensure(field.kind().linear(), "affine sample requires linear field")?;
        field
            .validate_value(base)
            .map_err(|e| Error(format!("baseline field '{}': {e}", field.key)))?;
        if !self.contributed {
            return Ok(None);
        }
        let Sample::Linear(b) = Sample::from_validated(field, base) else {
            unreachable!("linear field");
        };
        let value =
            Sample::Linear(std::array::from_fn(|i| self.keep * b[i] + self.accum[i])).finish(field);
        field
            .validate_value(&value)
            .map_err(|e| Error(format!("field '{}': {e}", field.key)))?;
        Ok(Some(value))
    }

    #[inline]
    pub fn eval_linear(self, base: [f64; 4]) -> [f64; 4] {
        std::array::from_fn(|i| self.keep * base[i] + self.accum[i])
    }
}

#[derive(Clone, Copy, Debug)]
struct State {
    value: Sample,
    contributed: bool,
}

type Ready<'a> = dyn Fn(AssetUid) -> bool + 'a;

impl State {
    #[inline]
    fn apply(&mut self, value: Sample, weight: f32, ready: Option<&Ready<'_>>) -> Outcome {
        if weight == 0. {
            return Outcome::ZeroWeight;
        }
        if let Sample::Discrete(d) = value {
            if weight < 0.5 {
                return Outcome::BelowThreshold;
            }
            if let DiscreteSample::Resource(uid) = d
                && !ready.is_some_and(|f| f(uid))
            {
                return Outcome::ResourceUnavailable;
            }
        }
        self.value = self.value.blend(value, weight as f64);
        self.contributed = true;
        Outcome::Applied
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TraceMode {
    Off,
    All,
    Slot(usize),
}

#[derive(Clone, Debug)]
enum BranchSteps {
    All(Vec<Vec<TraceStep>>),
    Single(Vec<TraceStep>),
}

#[derive(Clone, Debug)]
struct Branch {
    fields: Vec<State>,
    steps: Option<BranchSteps>,
}

/// Stack-friendly per-weather branch array avoiding heap allocation for <= 4 active weathers.
#[derive(Clone, Debug)]
enum InlineBranches<T: Copy> {
    Inline { len: u8, data: [T; 4] },
    Heap(Vec<T>),
}

impl<T: Copy> InlineBranches<T> {
    fn new(count: usize, init: T) -> Self {
        if count <= 4 {
            Self::Inline {
                len: count as u8,
                data: [init; 4],
            }
        } else {
            Self::Heap(vec![init; count])
        }
    }

    fn from_slice_map<U>(slice: &[U], mut f: impl FnMut(&U) -> T) -> Self {
        let count = slice.len();
        if count == 0 {
            Self::Heap(Vec::new())
        } else if count <= 4 {
            let mut data = [f(&slice[0]); 4];
            for (dst, src) in data[1..count].iter_mut().zip(&slice[1..]) {
                *dst = f(src);
            }
            Self::Inline {
                len: count as u8,
                data,
            }
        } else {
            Self::Heap(slice.iter().map(f).collect())
        }
    }

    #[inline]
    fn as_slice(&self) -> &[T] {
        match self {
            Self::Inline { len, data } => &data[..*len as usize],
            Self::Heap(v) => v,
        }
    }

    #[inline]
    fn as_mut_slice(&mut self) -> &mut [T] {
        match self {
            Self::Inline { len, data } => &mut data[..*len as usize],
            Self::Heap(v) => v,
        }
    }
}

/// An unmerged per-weather result. Scope it to one World, baseline, mask and
/// ordered global list. Rebuild after changes to those caller-owned inputs.
/// The evaluator checks time, weather, layout, data revision, tracing and readiness revision.
#[derive(Clone, Debug)]
pub struct GlobalPrefix {
    group: GroupId,
    data_revision: u64,
    hour: f64,
    weather: WeatherWeights,
    readiness: Option<u64>,
    trace: TraceMode,
    baseline: Option<Vec<Sample>>,
    branches: Vec<Branch>,
}

/// Unmerged per-weather global prefix for a single slot.
#[derive(Clone, Debug)]
pub struct SlotGlobalPrefix {
    slot: Slot<Value>,
    data_revision: u64,
    hour: f64,
    weather: WeatherWeights,
    readiness: Option<u64>,
    branches: InlineBranches<State>,
}

/// Unmerged per-weather global prefix for affine evaluation of a linear slot.
#[derive(Clone, Debug)]
pub struct AffineGlobalPrefix {
    slot: Slot<Value>,
    data_revision: u64,
    hour: f64,
    weather: WeatherWeights,
    branches: InlineBranches<AffineSample>,
}

enum TrackLookup<'a> {
    Mut(&'a mut TrackCache),
    ReadOnly(&'a TrackCache),
    #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
    Worker {
        shared: &'a TrackCache,
        local: &'a mut TrackCache,
    },
}

/// One read-only environment input set. Only the caller-owned track cache is mutated.
pub struct Evaluator<'a> {
    table: &'a CompiledTable,
    cache: TrackLookup<'a>,
    hour: f64,
    weather: &'a WeatherWeights,
    trace: TraceMode,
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
            cache: TrackLookup::Mut(cache),
            hour: normalize_hour(hour)?,
            weather,
            trace: TraceMode::Off,
            readiness: None,
            ready: None,
            overrides: None,
        })
    }

    pub(crate) fn new_readonly(
        table: &'a CompiledTable,
        cache: &'a TrackCache,
        hour: f64,
        weather: &'a WeatherWeights,
    ) -> Result<Self> {
        Ok(Self {
            table,
            cache: TrackLookup::ReadOnly(cache),
            hour: normalize_hour(hour)?,
            weather,
            trace: TraceMode::Off,
            readiness: None,
            ready: None,
            overrides: None,
        })
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
    pub(crate) fn new_worker(
        table: &'a CompiledTable,
        shared: &'a TrackCache,
        local: &'a mut TrackCache,
        hour: f64,
        weather: &'a WeatherWeights,
    ) -> Result<Self> {
        Ok(Self {
            table,
            cache: TrackLookup::Worker { shared, local },
            hour: normalize_hour(hour)?,
            weather,
            trace: TraceMode::Off,
            readiness: None,
            ready: None,
            overrides: None,
        })
    }

    pub fn traced(mut self) -> Self {
        self.trace = TraceMode::All;
        self
    }

    /// Trace only a single field index (or all fields when `None`), avoiding
    /// trace allocations for unrelated fields in the group.
    pub fn traced_slot(mut self, slot: Option<usize>) -> Self {
        self.trace = match slot {
            Some(index) => TraceMode::Slot(index),
            None => TraceMode::All,
        };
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
        self.finish(
            base.group,
            branches,
            (self.trace != TraceMode::Off).then_some(base.samples.as_slice()),
        )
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
            data_revision: self.table.data_revision(),
            hour: self.hour,
            weather: self.weather.clone(),
            readiness: self.readiness,
            trace: self.trace,
            baseline: (self.trace != TraceMode::Off).then(|| base.samples.clone()),
            branches,
        })
    }

    pub fn evaluate_from(
        &mut self,
        prefix: &GlobalPrefix,
        locals: &[WeightedSource<'_>],
    ) -> Result<Snapshot> {
        self.evaluate_from_impl(prefix, locals)
    }

    pub(crate) fn global_prefix_indexed(
        &mut self,
        base: &Baseline,
        globals: &[IndexedSource<'_>],
    ) -> Result<GlobalPrefix> {
        debug_assert_eq!(self.trace, TraceMode::Off);
        let mut branches = self.start(base)?;
        self.apply_sparse_sources(base.group, &mut branches, globals)?;
        Ok(GlobalPrefix {
            group: base.group,
            data_revision: self.table.data_revision(),
            hour: self.hour,
            weather: self.weather.clone(),
            readiness: self.readiness,
            trace: self.trace,
            baseline: None,
            branches,
        })
    }

    pub(crate) fn evaluate_from_indexed(
        &mut self,
        prefix: &GlobalPrefix,
        locals: &[IndexedSource<'_>],
    ) -> Result<Snapshot> {
        ensure(
            prefix.group.generation == self.table.layout_generation()
                && prefix.data_revision == self.table.data_revision()
                && prefix.hour == self.hour
                && prefix.weather == *self.weather
                && prefix.readiness == self.readiness
                && prefix.trace == self.trace
                && self.trace == TraceMode::Off,
            "stale global volume prefix",
        )?;
        let mut branches = prefix.branches.clone();
        if !locals.is_empty() {
            self.apply_sparse_sources(prefix.group, &mut branches, locals)?;
        }
        self.finish(prefix.group, branches, None)
    }

    pub(crate) fn evaluate_globals_and_locals_indexed(
        &mut self,
        base: &Baseline,
        globals: &[IndexedSource<'_>],
        locals: &[IndexedSource<'_>],
    ) -> Result<Snapshot> {
        debug_assert_eq!(self.trace, TraceMode::Off);
        let mut branches = self.start(base)?;
        if !globals.is_empty() {
            self.apply_sparse_sources(base.group, &mut branches, globals)?;
        }
        if !locals.is_empty() {
            self.apply_sparse_sources(base.group, &mut branches, locals)?;
        }
        self.finish(base.group, branches, None)
    }

    fn evaluate_from_impl(
        &mut self,
        prefix: &GlobalPrefix,
        locals: &[WeightedSource<'_>],
    ) -> Result<Snapshot> {
        ensure(
            prefix.group.generation == self.table.layout_generation()
                && prefix.data_revision == self.table.data_revision()
                && prefix.hour == self.hour
                && prefix.weather == *self.weather
                && prefix.readiness == self.readiness
                && prefix.trace == self.trace,
            "stale global volume prefix",
        )?;
        let mut branches = prefix.branches.clone();
        self.apply(prefix.group, &mut branches, locals)?;
        self.finish(prefix.group, branches, prefix.baseline.as_deref())
    }

    /// Evaluates a single slot against `sources` with zero group-level allocations.
    pub fn evaluate_slot(
        &mut self,
        slot: Slot<Value>,
        base: &Value,
        sources: &[WeightedSource<'_>],
    ) -> Result<SlotSnapshot> {
        let field = self.table.field(slot)?;
        field
            .validate_value(base)
            .map_err(|e| Error(format!("baseline field '{}': {e}", field.key)))?;
        let mut branches = InlineBranches::new(
            self.weather.iter().len(),
            State {
                value: Sample::from_validated(field, base),
                contributed: false,
            },
        );
        self.apply_slot(slot, branches.as_mut_slice(), sources)?;
        self.finish_slot(slot, branches.as_slice())
    }

    /// Computes a reusable global prefix for a single slot.
    pub fn slot_global_prefix(
        &mut self,
        slot: Slot<Value>,
        base: &Value,
        globals: &[WeightedSource<'_>],
    ) -> Result<SlotGlobalPrefix> {
        let field = self.table.field(slot)?;
        field
            .validate_value(base)
            .map_err(|e| Error(format!("baseline field '{}': {e}", field.key)))?;
        let mut branches = InlineBranches::new(
            self.weather.iter().len(),
            State {
                value: Sample::from_validated(field, base),
                contributed: false,
            },
        );
        self.apply_slot(slot, branches.as_mut_slice(), globals)?;
        Ok(SlotGlobalPrefix {
            slot,
            data_revision: self.table.data_revision(),
            hour: self.hour,
            weather: self.weather.clone(),
            readiness: self.readiness,
            branches,
        })
    }

    /// Completes single-slot evaluation from a `SlotGlobalPrefix` and local sources.
    pub fn evaluate_slot_from(
        &mut self,
        prefix: &SlotGlobalPrefix,
        locals: &[WeightedSource<'_>],
    ) -> Result<SlotSnapshot> {
        self.evaluate_slot_from_sources(prefix, locals)
    }

    pub(crate) fn slot_global_prefix_indexed(
        &mut self,
        slot: Slot<Value>,
        base: &Value,
        globals: &[IndexedSource<'_>],
    ) -> Result<SlotGlobalPrefix> {
        self.slot_global_prefix_sources(slot, base, globals)
    }

    pub(crate) fn evaluate_slot_from_indexed(
        &mut self,
        prefix: &SlotGlobalPrefix,
        locals: &[IndexedSource<'_>],
    ) -> Result<SlotSnapshot> {
        self.evaluate_slot_from_sources(prefix, locals)
    }

    /// Completes single-slot evaluation directly from an existing group-level `GlobalPrefix`
    /// without cloning the full group or `WeatherWeights`.
    pub(crate) fn evaluate_slot_from_group_prefix_indexed(
        &mut self,
        slot: Slot<Value>,
        prefix: &GlobalPrefix,
        locals: &[IndexedSource<'_>],
    ) -> Result<SlotSnapshot> {
        ensure(
            prefix.group == slot.group
                && prefix.group.generation == self.table.layout_generation()
                && prefix.data_revision == self.table.data_revision()
                && prefix.hour == self.hour
                && prefix.weather == *self.weather
                && prefix.readiness == self.readiness
                && prefix.trace == TraceMode::Off,
            "stale global volume prefix",
        )?;
        let mut branches =
            InlineBranches::from_slice_map(&prefix.branches, |branch| branch.fields[slot.index]);
        if !locals.is_empty() {
            self.apply_slot(slot, branches.as_mut_slice(), locals)?;
        }
        self.finish_slot(slot, branches.as_slice())
    }

    /// Evaluates a single slot across globals then locals in one stack-backed pass,
    /// avoiding temporary `SlotGlobalPrefix` / `WeatherWeights` cloning on prefix misses.
    pub(crate) fn evaluate_slot_globals_and_locals_indexed(
        &mut self,
        slot: Slot<Value>,
        base: &Value,
        globals: &[IndexedSource<'_>],
        locals: &[IndexedSource<'_>],
    ) -> Result<SlotSnapshot> {
        let field = self.table.field(slot)?;
        field
            .validate_value(base)
            .map_err(|e| Error(format!("baseline field '{}': {e}", field.key)))?;
        let mut branches = InlineBranches::new(
            self.weather.iter().len(),
            State {
                value: Sample::from_validated(field, base),
                contributed: false,
            },
        );
        if !globals.is_empty() {
            self.apply_slot(slot, branches.as_mut_slice(), globals)?;
        }
        if !locals.is_empty() {
            self.apply_slot(slot, branches.as_mut_slice(), locals)?;
        }
        self.finish_slot(slot, branches.as_slice())
    }

    fn slot_global_prefix_sources<S: SourceInput>(
        &mut self,
        slot: Slot<Value>,
        base: &Value,
        globals: &[S],
    ) -> Result<SlotGlobalPrefix> {
        let field = self.table.field(slot)?;
        field
            .validate_value(base)
            .map_err(|e| Error(format!("baseline field '{}': {e}", field.key)))?;
        let mut branches = InlineBranches::new(
            self.weather.iter().len(),
            State {
                value: Sample::from_validated(field, base),
                contributed: false,
            },
        );
        self.apply_slot(slot, branches.as_mut_slice(), globals)?;
        Ok(SlotGlobalPrefix {
            slot,
            data_revision: self.table.data_revision(),
            hour: self.hour,
            weather: self.weather.clone(),
            readiness: self.readiness,
            branches,
        })
    }

    fn evaluate_slot_from_sources<S: SourceInput>(
        &mut self,
        prefix: &SlotGlobalPrefix,
        locals: &[S],
    ) -> Result<SlotSnapshot> {
        ensure(
            prefix.slot.generation() == self.table.layout_generation()
                && prefix.data_revision == self.table.data_revision()
                && prefix.hour == self.hour
                && prefix.weather == *self.weather
                && prefix.readiness == self.readiness,
            "stale global volume slot prefix",
        )?;
        let mut branches = prefix.branches.clone();
        if !locals.is_empty() {
            self.apply_slot(prefix.slot, branches.as_mut_slice(), locals)?;
        }
        self.finish_slot(prefix.slot, branches.as_slice())
    }

    /// Evaluates a linear slot into an entity-independent `AffineSample`.
    pub fn evaluate_slot_affine(
        &mut self,
        slot: Slot<Value>,
        sources: &[WeightedSource<'_>],
    ) -> Result<AffineSample> {
        let field = self.table.field(slot)?;
        ensure(
            field.kind().linear(),
            "affine evaluation requires linear field",
        )?;
        let mut branches = InlineBranches::new(self.weather.iter().len(), AffineSample::IDENTITY);
        self.apply_slot_affine(slot, branches.as_mut_slice(), sources)?;
        self.finish_slot_affine(slot, branches.as_slice())
    }

    /// Computes a reusable global prefix for affine evaluation of a linear slot.
    pub fn affine_global_prefix(
        &mut self,
        slot: Slot<Value>,
        globals: &[WeightedSource<'_>],
    ) -> Result<AffineGlobalPrefix> {
        self.affine_global_prefix_sources(slot, globals)
    }

    /// Completes affine evaluation from an `AffineGlobalPrefix` and local sources.
    pub fn evaluate_slot_affine_from(
        &mut self,
        prefix: &AffineGlobalPrefix,
        locals: &[WeightedSource<'_>],
    ) -> Result<AffineSample> {
        self.evaluate_slot_affine_from_sources(prefix, locals)
    }

    pub(crate) fn affine_global_prefix_indexed(
        &mut self,
        slot: Slot<Value>,
        globals: &[IndexedSource<'_>],
    ) -> Result<AffineGlobalPrefix> {
        self.affine_global_prefix_sources(slot, globals)
    }

    pub(crate) fn evaluate_slot_affine_from_indexed(
        &mut self,
        prefix: &AffineGlobalPrefix,
        locals: &[IndexedSource<'_>],
    ) -> Result<AffineSample> {
        self.evaluate_slot_affine_from_sources(prefix, locals)
    }

    fn affine_global_prefix_sources<S: SourceInput>(
        &mut self,
        slot: Slot<Value>,
        globals: &[S],
    ) -> Result<AffineGlobalPrefix> {
        let field = self.table.field(slot)?;
        ensure(
            field.kind().linear(),
            "affine evaluation requires linear field",
        )?;
        let mut branches = InlineBranches::new(self.weather.iter().len(), AffineSample::IDENTITY);
        self.apply_slot_affine(slot, branches.as_mut_slice(), globals)?;
        Ok(AffineGlobalPrefix {
            slot,
            data_revision: self.table.data_revision(),
            hour: self.hour,
            weather: self.weather.clone(),
            branches,
        })
    }

    fn evaluate_slot_affine_from_sources<S: SourceInput>(
        &mut self,
        prefix: &AffineGlobalPrefix,
        locals: &[S],
    ) -> Result<AffineSample> {
        ensure(
            prefix.slot.generation() == self.table.layout_generation()
                && prefix.data_revision == self.table.data_revision()
                && prefix.hour == self.hour
                && prefix.weather == *self.weather,
            "stale global volume affine prefix",
        )?;
        let mut branches = prefix.branches.clone();
        if !locals.is_empty() {
            self.apply_slot_affine(prefix.slot, branches.as_mut_slice(), locals)?;
        }
        self.finish_slot_affine(prefix.slot, branches.as_slice())
    }

    #[inline]
    fn sample_input(&mut self, input: EnabledInput) -> Sample {
        match input {
            EnabledInput::Constant(value) => value,
            EnabledInput::Animated(index) => match &mut self.cache {
                TrackLookup::Mut(cache) => cache.sample(
                    self.table.data_revision(),
                    &self.table.tracks,
                    index,
                    self.hour,
                ),
                TrackLookup::ReadOnly(cache) => cache
                    .get(self.table.data_revision(), index, self.hour)
                    .unwrap_or_else(|| self.table.tracks[index].at(self.hour)),
                #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
                TrackLookup::Worker { shared, local } => local.sample_with_fallback(
                    shared,
                    self.table.data_revision(),
                    &self.table.tracks,
                    index,
                    self.hour,
                ),
            },
        }
    }

    fn start(&self, base: &Baseline) -> Result<Vec<Branch>> {
        ensure(
            base.group.generation == self.table.layout_generation(),
            "stale volume baseline",
        )?;
        if let TraceMode::Slot(index) = self.trace {
            ensure(index < base.samples.len(), "trace slot out of bounds")?;
        }
        let fields: Vec<State> = base
            .samples
            .iter()
            .map(|&value| State {
                value,
                contributed: false,
            })
            .collect();
        let steps = match self.trace {
            TraceMode::Off => None,
            TraceMode::All => Some(BranchSteps::All(vec![Vec::new(); base.samples.len()])),
            TraceMode::Slot(_) => Some(BranchSteps::Single(Vec::new())),
        };
        Ok(vec![Branch { fields, steps }; self.weather.iter().len()])
    }

    fn apply(
        &mut self,
        group: GroupId,
        branches: &mut [Branch],
        sources: &[WeightedSource<'_>],
    ) -> Result<()> {
        match self.trace {
            TraceMode::Off => self.apply_sparse_sources(group, branches, sources),
            TraceMode::All => self.apply_traced_all(group, branches, sources),
            TraceMode::Slot(target_idx) => {
                self.apply_traced_slot(group, branches, sources, target_idx)
            }
        }
    }

    fn apply_sparse_sources<S: SourceInput>(
        &mut self,
        group: GroupId,
        branches: &mut [Branch],
        sources: &[S],
    ) -> Result<()> {
        let table = self.table;
        let ready = self.ready;
        for source in sources {
            let raw_weight = source.weight();
            if !raw_weight.is_finite() {
                return Err(Error(format!(
                    "volume '{}': non-finite weight",
                    source.key()
                )));
            }
            let weight = raw_weight.clamp(0., 1.);
            if weight == 0. {
                continue;
            }
            let defaults = source
                .default_profile()
                .and_then(|uid| table.profiles.get(&uid)?.group(group.index));
            for ((weather, _), branch) in self.weather.iter().zip(branches.iter_mut()) {
                let variants = match source.variant_for(weather) {
                    Some(uid) => match table.profiles.get(&uid) {
                        Some(profile) => profile.group(group.index),
                        None => continue,
                    },
                    None => None,
                };
                self.apply_branch_sparse(defaults, variants, None, weight, ready, &mut branch.fields);
            }
        }
        Ok(())
    }

    fn apply_traced_slot(
        &mut self,
        group: GroupId,
        branches: &mut [Branch],
        sources: &[WeightedSource<'_>],
        target_idx: usize,
    ) -> Result<()> {
        let table = self.table;
        let ready = self.ready;
        for source in sources {
            if !source.weight.is_finite() {
                return Err(Error(format!("volume '{}': non-finite weight", source.key)));
            }
            let weight = source.weight.clamp(0., 1.);
            let defaults = source
                .default
                .and_then(|uid| table.profiles.get(&uid)?.group(group.index));
            for ((weather, _), branch) in self.weather.iter().zip(branches.iter_mut()) {
                let variant = source
                    .variants
                    .iter()
                    .find(|(key, _)| *key == weather)
                    .map(|(_, uid)| *uid);
                let (pending, variants) = match variant {
                    Some(uid) => match table.profiles.get(&uid) {
                        Some(profile) => (false, profile.group(group.index)),
                        None => (true, None),
                    },
                    None => (false, None),
                };
                if weight > 0. && !pending {
                    self.apply_branch_sparse(
                        defaults,
                        variants,
                        Some(target_idx),
                        weight,
                        ready,
                        &mut branch.fields,
                    );
                }
                let step = self.apply_field_traced(
                    source,
                    variant,
                    pending,
                    defaults,
                    variants,
                    target_idx,
                    weight,
                    &mut branch.fields[target_idx],
                );
                if let Some(BranchSteps::Single(steps)) = &mut branch.steps {
                    steps.push(step);
                }
            }
        }
        Ok(())
    }

    fn apply_traced_all(
        &mut self,
        group: GroupId,
        branches: &mut [Branch],
        sources: &[WeightedSource<'_>],
    ) -> Result<()> {
        let table = self.table;
        for source in sources {
            if !source.weight.is_finite() {
                return Err(Error(format!("volume '{}': non-finite weight", source.key)));
            }
            let weight = source.weight.clamp(0., 1.);
            let defaults = source
                .default
                .and_then(|uid| table.profiles.get(&uid)?.group(group.index));
            for ((weather, _), branch) in self.weather.iter().zip(branches.iter_mut()) {
                let variant = source
                    .variants
                    .iter()
                    .find(|(key, _)| *key == weather)
                    .map(|(_, uid)| *uid);
                let (pending, variants) = match variant {
                    Some(uid) => match table.profiles.get(&uid) {
                        Some(profile) => (false, profile.group(group.index)),
                        None => (true, None),
                    },
                    None => (false, None),
                };
                for i in 0..branch.fields.len() {
                    let step = self.apply_field_traced(
                        source,
                        variant,
                        pending,
                        defaults,
                        variants,
                        i,
                        weight,
                        &mut branch.fields[i],
                    );
                    if let Some(BranchSteps::All(steps)) = &mut branch.steps {
                        steps[i].push(step);
                    }
                }
            }
        }
        Ok(())
    }

    /// Merges sorted sparse enabled slices from `variants` (priority) and `defaults`.
    #[inline]
    fn apply_branch_sparse(
        &mut self,
        defaults: Option<&CompiledGroup>,
        variants: Option<&CompiledGroup>,
        skip: Option<usize>,
        weight: f32,
        ready: Option<&Ready<'_>>,
        fields: &mut [State],
    ) {
        match (variants, defaults) {
            (None, None) => {}
            (Some(v), None) => {
                for &(idx, input) in &v.enabled {
                    let i = idx as usize;
                    if skip == Some(i) {
                        continue;
                    }
                    let sample = self.sample_input(input);
                    fields[i].apply(sample, weight, ready);
                }
            }
            (None, Some(d)) => {
                for &(idx, input) in &d.enabled {
                    let i = idx as usize;
                    if skip == Some(i) {
                        continue;
                    }
                    let sample = self.sample_input(input);
                    fields[i].apply(sample, weight, ready);
                }
            }
            (Some(v), Some(d)) => {
                let ve = &v.enabled;
                let de = &d.enabled;
                let (mut vi, mut di) = (0, 0);
                while vi < ve.len() && di < de.len() {
                    let (v_idx, v_input) = ve[vi];
                    let (d_idx, d_input) = de[di];
                    let (idx, input) = if v_idx < d_idx {
                        vi += 1;
                        (v_idx, v_input)
                    } else if v_idx == d_idx {
                        vi += 1;
                        di += 1;
                        (v_idx, v_input)
                    } else {
                        di += 1;
                        (d_idx, d_input)
                    };
                    let i = idx as usize;
                    if skip == Some(i) {
                        continue;
                    }
                    let sample = self.sample_input(input);
                    fields[i].apply(sample, weight, ready);
                }
                while vi < ve.len() {
                    let (idx, input) = ve[vi];
                    vi += 1;
                    let i = idx as usize;
                    if skip == Some(i) {
                        continue;
                    }
                    let sample = self.sample_input(input);
                    fields[i].apply(sample, weight, ready);
                }
                while di < de.len() {
                    let (idx, input) = de[di];
                    di += 1;
                    let i = idx as usize;
                    if skip == Some(i) {
                        continue;
                    }
                    let sample = self.sample_input(input);
                    fields[i].apply(sample, weight, ready);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_field_traced(
        &mut self,
        source: &WeightedSource<'_>,
        variant: Option<AssetUid>,
        pending: bool,
        defaults: Option<&CompiledGroup>,
        variants: Option<&CompiledGroup>,
        field_idx: usize,
        weight: f32,
        state: &mut State,
    ) -> TraceStep {
        let selected = variants.and_then(|v| v.enabled_input(field_idx));
        let (origin, uid, input, disabled) = if pending || selected.is_some() {
            (Origin::Variant, variant, selected, false)
        } else {
            let d_input = defaults.and_then(|d| d.enabled_input(field_idx));
            let d_disabled =
                d_input.is_none() && defaults.is_some_and(|d| d.is_disabled(field_idx));
            (Origin::Default, source.default, d_input, d_disabled)
        };
        let outcome = if weight == 0. {
            Outcome::ZeroWeight
        } else if disabled {
            Outcome::Disabled
        } else if let Some(input) = input {
            let sample = self.sample_input(input);
            state.apply(sample, weight, self.ready)
        } else if uid.is_some_and(|id| !self.table.profiles.contains_key(&id)) {
            Outcome::ProfileUnavailable
        } else {
            Outcome::Inherited
        };
        TraceStep {
            source: source.key.into(),
            origin,
            profile: uid,
            weight,
            outcome,
        }
    }

    fn apply_slot<S: SourceInput>(
        &mut self,
        slot: Slot<Value>,
        branches: &mut [State],
        sources: &[S],
    ) -> Result<()> {
        let table = self.table;
        let group_idx = slot.group.index;
        let field_idx = slot.index;
        let ready = self.ready;
        for source in sources {
            let raw_weight = source.weight();
            if !raw_weight.is_finite() {
                return Err(Error(format!(
                    "volume '{}': non-finite weight",
                    source.key()
                )));
            }
            let weight = raw_weight.clamp(0., 1.);
            if weight == 0. {
                continue;
            }
            let default_input = source
                .default_profile()
                .and_then(|uid| table.profiles.get(&uid)?.group(group_idx))
                .and_then(|g| g.enabled_input(field_idx));
            for ((weather, _), state) in self.weather.iter().zip(branches.iter_mut()) {
                let input = match source.variant_for(weather) {
                    Some(uid) => match table.profiles.get(&uid) {
                        Some(profile) => profile
                            .group(group_idx)
                            .and_then(|g| g.enabled_input(field_idx))
                            .or(default_input),
                        None => continue,
                    },
                    None => default_input,
                };
                if let Some(input) = input {
                    let sample = self.sample_input(input);
                    state.apply(sample, weight, ready);
                }
            }
        }
        Ok(())
    }

    fn apply_slot_affine<S: SourceInput>(
        &mut self,
        slot: Slot<Value>,
        branches: &mut [AffineSample],
        sources: &[S],
    ) -> Result<()> {
        let table = self.table;
        let group_idx = slot.group.index;
        let field_idx = slot.index;
        for source in sources {
            let raw_weight = source.weight();
            if !raw_weight.is_finite() {
                return Err(Error(format!(
                    "volume '{}': non-finite weight",
                    source.key()
                )));
            }
            let weight = raw_weight.clamp(0., 1.);
            if weight == 0. {
                continue;
            }
            let default_input = source
                .default_profile()
                .and_then(|uid| table.profiles.get(&uid)?.group(group_idx))
                .and_then(|g| g.enabled_input(field_idx));
            for ((weather, _), affine) in self.weather.iter().zip(branches.iter_mut()) {
                let input = match source.variant_for(weather) {
                    Some(uid) => match table.profiles.get(&uid) {
                        Some(profile) => profile
                            .group(group_idx)
                            .and_then(|g| g.enabled_input(field_idx))
                            .or(default_input),
                        None => continue,
                    },
                    None => default_input,
                };
                if let Some(input) = input {
                    let Sample::Linear(v) = self.sample_input(input) else {
                        unreachable!("affine evaluation on linear field");
                    };
                    affine.apply_linear(v, weight as f64);
                }
            }
        }
        Ok(())
    }

    fn finish_slot(&self, slot: Slot<Value>, branches: &[State]) -> Result<SlotSnapshot> {
        let (name, definition) = &self.table.layout.groups[slot.group.index];
        let field = &definition.fields[slot.index];
        let mut merged = combine_slot(self.weather, branches);
        if let Some(overrides) = self.overrides {
            ensure(
                overrides.layout.generation == slot.generation(),
                "stale volume overrides",
            )?;
            for layer in &overrides.layers {
                if let Some(&value) = layer.fields.get(&(slot.group, slot.index)) {
                    merged.apply(value, layer.weight, self.ready);
                }
            }
        }
        let value = merged.value.finish(field);
        if merged.contributed {
            field
                .validate_value(&value)
                .map_err(|e| Error(format!("group '{name}' field '{}': {e}", field.key)))?;
        }
        Ok(SlotSnapshot {
            value,
            contributed: merged.contributed,
        })
    }

    fn finish_slot_affine(
        &self,
        slot: Slot<Value>,
        branches: &[AffineSample],
    ) -> Result<AffineSample> {
        let mut merged = combine_affine(self.weather, branches);
        if let Some(overrides) = self.overrides {
            ensure(
                overrides.layout.generation == slot.generation(),
                "stale volume overrides",
            )?;
            for layer in &overrides.layers {
                if layer.weight > 0.
                    && let Some(&Sample::Linear(value)) =
                        layer.fields.get(&(slot.group, slot.index))
                {
                    merged.apply_linear(value, layer.weight as f64);
                }
            }
        }
        Ok(merged)
    }

    fn finish(
        &self,
        group: GroupId,
        mut branches: Vec<Branch>,
        base: Option<&[Sample]>,
    ) -> Result<Snapshot> {
        let (name, definition) = &self.table.layout.groups[group.index];
        let mut traces = match (self.trace, base) {
            (TraceMode::All, Some(samples)) => Some(SnapshotTraces::All(
                samples
                    .iter()
                    .zip(&definition.fields)
                    .map(|(&sample, field)| FieldTrace {
                        baseline: sample.finish(field),
                        branches: BTreeMap::new(),
                        overrides: Vec::new(),
                    })
                    .collect(),
            )),
            (TraceMode::Slot(index), Some(samples)) => Some(SnapshotTraces::Single(
                index,
                Box::new(FieldTrace {
                    baseline: samples[index].finish(&definition.fields[index]),
                    branches: BTreeMap::new(),
                    overrides: Vec::new(),
                }),
            )),
            _ => None,
        };
        let mut merged = Vec::with_capacity(definition.fields.len());
        for (i, field) in definition.fields.iter().enumerate() {
            match &mut traces {
                Some(SnapshotTraces::All(all)) => {
                    for ((key, weight), branch) in self.weather.iter().zip(&mut branches) {
                        let value = branch.fields[i].value;
                        let unrounded_int = match value {
                            Sample::Linear(v) if field.kind() == ValueKind::Int => Some(v[0]),
                            _ => None,
                        };
                        let steps = match branch.steps.as_mut().unwrap() {
                            BranchSteps::All(all_steps) => std::mem::take(&mut all_steps[i]),
                            BranchSteps::Single(_) => unreachable!(),
                        };
                        all[i].branches.insert(
                            key.into(),
                            BranchTrace {
                                weight,
                                value: value.finish(field),
                                unrounded_int,
                                steps,
                            },
                        );
                    }
                }
                Some(SnapshotTraces::Single(target_idx, trace)) if *target_idx == i => {
                    for ((key, weight), branch) in self.weather.iter().zip(&mut branches) {
                        let value = branch.fields[i].value;
                        let unrounded_int = match value {
                            Sample::Linear(v) if field.kind() == ValueKind::Int => Some(v[0]),
                            _ => None,
                        };
                        let steps = match branch.steps.as_mut().unwrap() {
                            BranchSteps::Single(single_steps) => std::mem::take(single_steps),
                            BranchSteps::All(_) => unreachable!(),
                        };
                        trace.branches.insert(
                            key.into(),
                            BranchTrace {
                                weight,
                                value: value.finish(field),
                                unrounded_int,
                                steps,
                            },
                        );
                    }
                }
                _ => {}
            }
            merged.push(combine(self.weather, &branches, i));
        }
        if let Some(overrides) = self.overrides {
            ensure(
                overrides.layout.generation == group.generation,
                "stale volume overrides",
            )?;
            for layer in &overrides.layers {
                for (&(_, i), &value) in layer.fields.range((group, 0)..=(group, usize::MAX)) {
                    let outcome = merged[i].apply(value, layer.weight, self.ready);
                    let push_step = || TraceStep {
                        source: layer.key.clone(),
                        profile: None,
                        weight: layer.weight,
                        origin: Origin::Override {
                            priority: layer.priority,
                        },
                        outcome,
                    };
                    match &mut traces {
                        Some(SnapshotTraces::All(all)) => all[i].overrides.push(push_step()),
                        Some(SnapshotTraces::Single(target_idx, trace)) if *target_idx == i => {
                            trace.overrides.push(push_step());
                        }
                        _ => {}
                    }
                }
            }
        }
        let mut values = Vec::with_capacity(merged.len());
        let mut contributed = Vec::with_capacity(merged.len());
        for (state, field) in merged.into_iter().zip(&definition.fields) {
            let value = state.value.finish(field);
            if state.contributed {
                field
                    .validate_value(&value)
                    .map_err(|e| Error(format!("group '{name}' field '{}': {e}", field.key)))?;
            }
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
    let mut result = branches[0].fields[i];
    // Avoid passing an untouched baseline through numerical interpolation.
    if branches.len() == 1 || !branches.iter().any(|b| b.fields[i].contributed) {
        return result;
    }
    let mut largest = 0.;
    let mut total = 0.;
    let mut sum = [0.; 4];
    for ((_, weight), branch) in weights.iter().zip(branches) {
        let state = branch.fields[i];
        total += weight;
        match state.value {
            Sample::Discrete(_) => {
                if weight > largest {
                    largest = weight;
                    result = state;
                }
            }
            Sample::Linear(v) => {
                for j in 0..4 {
                    sum[j] += v[j] * weight
                }
                result.contributed |= state.contributed;
            }
            Sample::Angle(_) | Sample::Rotation(_) => {
                result.value = result.value.blend(state.value, weight / total);
                result.contributed |= state.contributed;
            }
        }
    }
    if let Sample::Linear(v) = &mut result.value {
        *v = sum;
    }
    result
}

fn combine_slot(weights: &WeatherWeights, branches: &[State]) -> State {
    let mut result = branches[0];
    if branches.len() == 1 || !branches.iter().any(|b| b.contributed) {
        return result;
    }
    let mut largest = 0.;
    let mut total = 0.;
    let mut sum = [0.; 4];
    for ((_, weight), &state) in weights.iter().zip(branches) {
        total += weight;
        match state.value {
            Sample::Discrete(_) => {
                if weight > largest {
                    largest = weight;
                    result = state;
                }
            }
            Sample::Linear(v) => {
                for j in 0..4 {
                    sum[j] += v[j] * weight
                }
                result.contributed |= state.contributed;
            }
            Sample::Angle(_) | Sample::Rotation(_) => {
                result.value = result.value.blend(state.value, weight / total);
                result.contributed |= state.contributed;
            }
        }
    }
    if let Sample::Linear(v) = &mut result.value {
        *v = sum;
    }
    result
}

fn combine_affine(weights: &WeatherWeights, branches: &[AffineSample]) -> AffineSample {
    let first = branches[0];
    if branches.len() == 1 || !branches.iter().any(|b| b.contributed) {
        return first;
    }
    let mut keep = 0.;
    let mut accum = [0.; 4];
    for ((_, weight), b) in weights.iter().zip(branches) {
        keep += b.keep * weight;
        for (dst, src) in accum.iter_mut().zip(b.accum) {
            *dst += src * weight;
        }
    }
    AffineSample {
        keep,
        accum,
        contributed: true,
    }
}
