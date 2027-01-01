//! Compile once per layout and mapping. The hot path has no field lookup, JSON
//! conversion, full-group Baseline cloning, or borrowed ECS state surviving the query.
use super::{FieldMeta, Mapping, Resolution, TargetField};
use crate::{
    ecs::{
        Component, DetectChanges, EcsWorld, Entity, Mut, Or, Ref, Resource, Tick, With, Without,
        prelude::ContiguousRef,
        query::QueryState,
    },
    fileloader::ecs_asset::FalxComponent,
    foundation::{Error, Result, ensure},
    scene::VolumeSampleMode,
    volume::{
        AffineSample, Angle, Baseline, CompiledTable, FrameInvalidation, LinearColor, Operation,
        Slot, SlotSnapshot, SlotValue, Snapshot, Value,
    },
};
use smallvec::SmallVec;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// Generated for explicitly writable components. The order matches `FalxComponent::TARGETS`.
pub trait BindingTarget: FalxComponent + Clone + PartialEq {
    const ACCESSORS: &'static [&'static dyn TargetAccessor<Self>];
    fn validate_result(&self) -> Result<()>;

    /// Default sampling mode when an entity has no explicit `VolumeListener` component.
    fn default_sample_mode(&self) -> VolumeSampleMode {
        VolumeSampleMode::SelfEntity
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy, Hash)]
pub struct BindingOwner {
    pub entity: Entity,
    pub index: usize,
}

/// Opaque, world-local identity of an effective sampling request. Independent
/// of the binding program, as are owners and target entities.
#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash)]
pub struct SampleId(pub u64);

#[derive(Debug, PartialEq, Eq)]
pub struct Route {
    pub owners: Vec<BindingOwner>,
    pub sample: SampleId,
}

/// Single-slot request passed by compiled instructions during hot-path execution.
pub struct SlotSampleRequest<'a> {
    pub target: Entity,
    pub sample: SampleId,
    pub owners: &'a [BindingOwner],
    pub field: &'static FieldMeta,
    pub operation: Operation,
    pub weight: f32,
    pub slot: Slot<Value>,
}

/// Full-baseline request passed only on cold-path Debugger inspection (`Bound::inspect`).
pub struct SampleRequest<'a> {
    pub target: Entity,
    pub sample: SampleId,
    pub owners: &'a [BindingOwner],
    pub field: &'static FieldMeta,
    pub operation: Operation,
    pub weight: f32,
    pub slot: Slot<Value>,
    pub initial: Value,
    pub baseline: &'a Baseline,
}

/// Read-only shared factory passed to parallel binding workers on native multi-threaded builds.
#[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
pub trait ParallelBindingAccess: Sync {
    fn borrow_worker(&self) -> Box<dyn BindingSampler + '_>;
}

/// Hot-path sampler interface supporting single-slot and entity-independent affine sampling.
pub trait BindingSampler {
    fn sample_slot(&mut self, req: SlotSampleRequest<'_>, base: &Value) -> Result<SlotSnapshot>;
    fn sample_affine(&mut self, req: SlotSampleRequest<'_>) -> Result<AffineSample>;

    /// Optional parallel execution hook. Returns `true` when `run` was executed with
    /// lock-free per-worker samplers and merged back; default returns `false` (serial fallback).
    #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
    fn with_parallel(&mut self, _run: &mut dyn FnMut(&dyn ParallelBindingAccess)) -> bool {
        false
    }
}

type Apply<C> =
    dyn Fn(Entity, &Route, &C, &mut C, &mut dyn BindingSampler) -> Result<bool> + Send + Sync;
type InspectSampler<'a> = dyn FnMut(SampleRequest<'_>) -> Result<Arc<Snapshot>> + 'a;
type Inspect<C> =
    dyn Fn(Entity, &Route, &C, &mut C, &mut InspectSampler<'_>) -> Result<bool> + Send + Sync;

#[doc(hidden)]
pub struct Instruction<C> {
    slot: Slot<Value>,
    apply: Box<Apply<C>>,
    inspect: Box<Inspect<C>>,
}

#[doc(hidden)]
pub trait TargetAccessor<C>: Sync {
    fn compile(&'static self, table: &CompiledTable, mapping: &Mapping) -> Result<Instruction<C>>;
}

type Arithmetic<T> = (T, fn(T, T) -> T);

#[inline]
fn f32_in_range(x: f32, min: Option<f64>, max: Option<f64>) -> bool {
    let n = f64::from(x);
    n.is_finite() && min.is_none_or(|lo| n >= lo) && max.is_none_or(|hi| n <= hi)
}

#[inline]
fn lerp_f32(a: f32, b: f32, weight: f32) -> f32 {
    let w = weight.clamp(0., 1.) as f64;
    (f64::from(a) * (1. - w) + f64::from(b) * w) as f32
}

/// Override and Lerp use the common volume semantics. Linear operands support
/// entity-independent affine decomposition (`keep * base + accum`). Arithmetic
/// requires an explicit identity and a component-wise implementation.
trait Operand: SlotValue + Copy + Send + Sync + 'static {
    const IS_LINEAR: bool = false;

    fn arithmetic(_: Operation) -> Option<Arithmetic<Self>> {
        None
    }

    fn in_range(self, _min: Option<f64>, _max: Option<f64>) -> bool {
        true
    }

    fn to_linear(self) -> [f64; 4] {
        unreachable!("non-linear operand")
    }

    fn from_linear(_: [f64; 4]) -> Self {
        unreachable!("non-linear operand")
    }

    fn lerp_linear(self, _other: Self, _weight: f32) -> Self {
        unreachable!("non-linear operand")
    }
}

impl Operand for glam::Quat {}
impl Operand for bool {}

impl Operand for Angle {
    fn arithmetic(op: Operation) -> Option<Arithmetic<Self>> {
        match op {
            Operation::Add => Some((Angle(0.), |a, b| Angle(a.0 + b.0))),
            _ => None,
        }
    }
}

impl Operand for i32 {
    const IS_LINEAR: bool = true;

    fn arithmetic(op: Operation) -> Option<Arithmetic<Self>> {
        match op {
            Operation::Multiply => Some((1, |a, b| a.saturating_mul(b))),
            Operation::Add => Some((0, |a, b| a.saturating_add(b))),
            _ => None,
        }
    }

    fn in_range(self, min: Option<f64>, max: Option<f64>) -> bool {
        let n = f64::from(self);
        min.is_none_or(|lo| n >= lo) && max.is_none_or(|hi| n <= hi)
    }

    fn to_linear(self) -> [f64; 4] {
        [f64::from(self), 0., 0., 0.]
    }

    fn from_linear(v: [f64; 4]) -> Self {
        v[0].round() as i32
    }

    fn lerp_linear(self, other: Self, weight: f32) -> Self {
        let w = weight.clamp(0., 1.) as f64;
        (f64::from(self) * (1. - w) + f64::from(other) * w).round() as i32
    }
}

impl Operand for f32 {
    const IS_LINEAR: bool = true;

    fn arithmetic(op: Operation) -> Option<Arithmetic<Self>> {
        match op {
            Operation::Multiply => Some((1., |a, b| a * b)),
            Operation::Add => Some((0., |a, b| a + b)),
            _ => None,
        }
    }

    #[inline]
    fn in_range(self, min: Option<f64>, max: Option<f64>) -> bool {
        f32_in_range(self, min, max)
    }

    #[inline]
    fn to_linear(self) -> [f64; 4] {
        [f64::from(self), 0., 0., 0.]
    }

    #[inline]
    fn from_linear(v: [f64; 4]) -> Self {
        v[0] as f32
    }

    #[inline]
    fn lerp_linear(self, other: Self, weight: f32) -> Self {
        lerp_f32(self, other, weight)
    }
}

impl<const N: usize> Operand for [f32; N]
where
    [f32; N]: SlotValue,
{
    const IS_LINEAR: bool = true;

    fn arithmetic(op: Operation) -> Option<Arithmetic<Self>> {
        match op {
            Operation::Multiply => Some(([1.; N], |a, b| std::array::from_fn(|i| a[i] * b[i]))),
            Operation::Add => Some(([0.; N], |a, b| std::array::from_fn(|i| a[i] + b[i]))),
            _ => None,
        }
    }

    #[inline]
    fn in_range(self, min: Option<f64>, max: Option<f64>) -> bool {
        self.iter().all(|&x| f32_in_range(x, min, max))
    }

    #[inline]
    fn to_linear(self) -> [f64; 4] {
        let mut out = [0.; 4];
        for i in 0..N {
            out[i] = f64::from(self[i]);
        }
        out
    }

    #[inline]
    fn from_linear(v: [f64; 4]) -> Self {
        std::array::from_fn(|i| v[i] as f32)
    }

    #[inline]
    fn lerp_linear(self, other: Self, weight: f32) -> Self {
        std::array::from_fn(|i| lerp_f32(self[i], other[i], weight))
    }
}

impl Operand for LinearColor {
    const IS_LINEAR: bool = true;

    fn arithmetic(op: Operation) -> Option<Arithmetic<Self>> {
        match op {
            Operation::Multiply => Some((Self([1.; 3]), |a, b| {
                Self(std::array::from_fn(|i| a.0[i] * b.0[i]))
            })),
            Operation::Add => Some((Self([0.; 3]), |a, b| {
                Self(std::array::from_fn(|i| a.0[i] + b.0[i]))
            })),
            _ => None,
        }
    }

    #[inline]
    fn in_range(self, min: Option<f64>, max: Option<f64>) -> bool {
        self.0.iter().all(|&x| f32_in_range(x, min, max))
    }

    #[inline]
    fn to_linear(self) -> [f64; 4] {
        [
            f64::from(self.0[0]),
            f64::from(self.0[1]),
            f64::from(self.0[2]),
            0.,
        ]
    }

    #[inline]
    fn from_linear(v: [f64; 4]) -> Self {
        Self([v[0] as f32, v[1] as f32, v[2] as f32])
    }

    #[inline]
    fn lerp_linear(self, other: Self, weight: f32) -> Self {
        Self(std::array::from_fn(|i| {
            lerp_f32(self.0[i], other.0[i], weight)
        }))
    }
}

impl<C: 'static, T: Operand> TargetAccessor<C> for TargetField<C, T> {
    fn compile(&'static self, table: &CompiledTable, mapping: &Mapping) -> Result<Instruction<C>> {
        let rule = &mapping.rule;
        let (op, weight) = (rule.operation, rule.weight);
        let slot = table.slot::<T>(&mapping.group, &rule.source)?;
        let untyped = slot.untyped();
        ensure(untyped == mapping.slot, "stale binding mapping")?;
        let field_def = table.field(slot)?;
        self.meta.check(field_def, op)?;
        let field_min = field_def.min;
        let field_max = field_def.max;
        let arithmetic = T::arithmetic(op);
        let mut defaults = table.baseline(&mapping.group)?;
        let identity_value = if matches!(op, Operation::Add | Operation::Multiply) {
            let (identity, _) =
                arithmetic.ok_or_else(|| Error("unsupported arithmetic".into()))?;
            defaults.set(slot, identity)?;
            Some(identity.into_value())
        } else {
            None
        };

        let apply: Box<Apply<C>> = if let Some((_identity, combine)) = arithmetic {
            let identity_val = identity_value.unwrap();
            Box::new(move |entity, route, base, out, sampler| {
                let b = (self.read)(base);
                let result = sampler.sample_slot(
                    SlotSampleRequest {
                        target: entity,
                        sample: route.sample,
                        owners: &route.owners,
                        field: &self.meta,
                        operation: op,
                        weight,
                        slot: untyped,
                    },
                    &identity_val,
                )?;
                if !result.contributed {
                    return Ok(false);
                }
                let v = T::read(&result.value)
                    .ok_or_else(|| Error("incompatible binding sample".into()))?;
                (self.write)(out, combine(b, v));
                Ok(true)
            })
        } else if T::IS_LINEAR {
            // Linear Override / Lerp: entity-independent affine evaluation!
            Box::new(move |entity, route, base, out, sampler| {
                if op == Operation::Lerp && weight == 0. {
                    return Ok(false);
                }
                let b = (self.read)(base);
                ensure(
                    b.in_range(field_min, field_max),
                    "baseline value outside field range",
                )?;
                let affine = sampler.sample_affine(SlotSampleRequest {
                    target: entity,
                    sample: route.sample,
                    owners: &route.owners,
                    field: &self.meta,
                    operation: op,
                    weight,
                    slot: untyped,
                })?;
                if !affine.contributed {
                    return Ok(false);
                }
                let v = T::from_linear(affine.eval_linear(b.to_linear()));
                ensure(
                    v.in_range(field_min, field_max),
                    "sampled value outside field range",
                )?;
                let value = match op {
                    Operation::Override => v,
                    Operation::Lerp => b.lerp_linear(v, weight),
                    _ => unreachable!(),
                };
                (self.write)(out, value);
                Ok(true)
            })
        } else {
            // Non-linear Override / Lerp (e.g., Quat, Bool, Angle): single-slot sample.
            Box::new(move |entity, route, base, out, sampler| {
                if op == Operation::Lerp && weight == 0. {
                    return Ok(false);
                }
                let b = (self.read)(base);
                let b_val = b.into_value();
                let result = sampler.sample_slot(
                    SlotSampleRequest {
                        target: entity,
                        sample: route.sample,
                        owners: &route.owners,
                        field: &self.meta,
                        operation: op,
                        weight,
                        slot: untyped,
                    },
                    &b_val,
                )?;
                if !result.contributed {
                    return Ok(false);
                }
                let v = T::read(&result.value)
                    .ok_or_else(|| Error("incompatible binding sample".into()))?;
                let value = match op {
                    Operation::Override => v,
                    Operation::Lerp => T::read(&b_val.blend(&v.into_value(), weight)?)
                        .ok_or_else(|| Error("incompatible lerp operands".into()))?,
                    _ => unreachable!(),
                };
                (self.write)(out, value);
                Ok(true)
            })
        };

        let inspect: Box<Inspect<C>> = Box::new(move |entity, route, base, out, sample| {
            if op == Operation::Lerp && weight == 0. {
                return Ok(false);
            }
            let b = (self.read)(base);
            let mut scratch;
            let (initial, baseline) = if let Some((identity, _)) = arithmetic {
                (identity, &defaults)
            } else {
                scratch = defaults.clone();
                scratch.set(slot, b)?;
                (b, &scratch)
            };
            let result = sample(SampleRequest {
                target: entity,
                sample: route.sample,
                owners: &route.owners,
                field: &self.meta,
                operation: op,
                weight,
                slot: untyped,
                initial: initial.into_value(),
                baseline,
            })?;
            ensure(
                result.group() == slot.group(),
                "wrong or stale binding sample",
            )?;
            if !result.contributed(slot) {
                return Ok(false);
            }
            let v = result
                .read(slot)
                .ok_or_else(|| Error("incompatible binding sample".into()))?;
            let value = match op {
                Operation::Override => v,
                Operation::Lerp => T::read(&b.into_value().blend(&v.into_value(), weight)?)
                    .ok_or_else(|| Error("incompatible lerp operands".into()))?,
                _ => (arithmetic.unwrap().1)(b, v),
            };
            (self.write)(out, value);
            Ok(true)
        });

        Ok(Instruction {
            slot: untyped,
            apply,
            inspect,
        })
    }
}

struct Program<C> {
    steps: Vec<Instruction<C>>,
    groups: SmallVec<[usize; 2]>,
}

#[derive(Component)]
#[component(summary_tick)]
pub struct Bound<C: BindingTarget> {
    program: Arc<Program<C>>,
    routes: Vec<Route>,
}

impl<C: BindingTarget> Bound<C> {
    pub fn routes(&self) -> &[Route] {
        &self.routes
    }

    /// Replay one selected target on demand, using the exact same operand
    /// baselines as execution. The scratch copy is never written to the ECS.
    pub(crate) fn inspect(
        &self,
        entity: Entity,
        base: &C,
        mut sample: impl FnMut(SampleRequest<'_>) -> Result<Arc<Snapshot>>,
    ) -> Result<()> {
        let mut out = base.clone();
        for (step, route) in self.program.steps.iter().zip(&self.routes) {
            (step.inspect)(entity, route, base, &mut out, &mut sample)?;
        }
        Ok(())
    }
}

#[derive(Component, Clone, Debug, PartialEq)]
#[component(summary_tick)]
pub struct Resolved<C: BindingTarget>(pub C);

/// Slot includes table layout generation and group. Never hash component data, owner
/// identities or listener addresses into the compiled program key.
#[derive(PartialEq, Eq, Hash)]
struct OpKey {
    target: usize,
    slot: Slot<Value>,
    operation: u8,
    weight: u32,
}

#[derive(Resource)]
pub struct ProgramCache<C: BindingTarget> {
    layout_generation: Option<u64>,
    programs: HashMap<Vec<OpKey>, Arc<Program<C>>>,
    referenced_groups: SmallVec<[usize; 4]>,
}

impl<C: BindingTarget> Default for ProgramCache<C> {
    fn default() -> Self {
        Self {
            layout_generation: None,
            programs: HashMap::new(),
            referenced_groups: SmallVec::new(),
        }
    }
}

impl<C: BindingTarget> ProgramCache<C> {
    pub fn len(&self) -> usize {
        self.programs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.programs.is_empty()
    }

    pub fn clear(&mut self) {
        self.layout_generation = None;
        self.programs.clear();
        self.referenced_groups.clear();
    }

    fn any_group_dirty(&self, inv: &FrameInvalidation<'_>) -> bool {
        if inv.full || inv.spatial_globals != 0 || inv.spatial_locals != 0 {
            return true;
        }
        for &g in &self.referenced_groups {
            if inv.hour_changed && inv.animated.get(g).copied().unwrap_or(true) {
                return true;
            }
            if inv.weather_changed && inv.weather_variants.get(g).copied().unwrap_or(true) {
                return true;
            }
        }
        false
    }

    /// Reconcile a changed target with all its active declarations. Returns
    /// whether `Bound` changed. Publication/removal of `Resolved` happens in `execute`.
    pub fn install(
        &mut self,
        world: &mut EcsWorld,
        target: Entity,
        table: &CompiledTable,
        resolution: &Resolution<BindingOwner, SampleId>,
    ) -> Result<bool> {
        if self.layout_generation != Some(table.layout_generation()) {
            self.layout_generation = Some(table.layout_generation());
            self.programs.clear();
            self.referenced_groups.clear();
        }
        let mut keys = Vec::new();
        let mut mappings = Vec::new();
        let mut routes = Vec::new();
        for selected in &resolution.fields {
            let mapping = &selected.mapping;
            let rule = &mapping.rule;
            if rule.target.component != C::KEY {
                continue;
            }
            table.field(mapping.slot)?;
            let index = C::TARGETS
                .iter()
                .position(|f| f.key == rule.target.field)
                .ok_or_else(|| {
                    Error(format!(
                        "unauthorized target {}.{}",
                        C::KEY,
                        rule.target.field
                    ))
                })?;
            keys.push(OpKey {
                target: index,
                slot: mapping.slot,
                operation: rule.operation as u8,
                weight: rule.weight.to_bits(),
            });
            mappings.push(mapping);
            let mut owners = selected.owners.clone();
            owners.sort_unstable();
            routes.push(Route {
                sample: selected.sample,
                owners,
            });
        }
        let old = world.get::<Bound<C>>(target);
        if keys.is_empty() || world.get::<C>(target).is_none() {
            if old.is_none() {
                return Ok(false);
            }
            world.entity_mut(target).remove::<Bound<C>>();
            return Ok(true);
        }
        let program = if let Some(program) = self.programs.get(&keys) {
            program.clone()
        } else {
            let steps = keys
                .iter()
                .zip(mappings)
                .map(|(key, mapping)| C::ACCESSORS[key.target].compile(table, mapping))
                .collect::<Result<Vec<_>>>()?;
            let mut groups = SmallVec::<[usize; 2]>::new();
            for step in &steps {
                let g = step.slot.group().index();
                if !groups.contains(&g) {
                    groups.push(g);
                }
                if !self.referenced_groups.contains(&g) {
                    self.referenced_groups.push(g);
                }
            }
            let program = Arc::new(Program { steps, groups });
            self.programs.insert(keys, program.clone());
            program
        };
        if old.is_some_and(|b| Arc::ptr_eq(&b.program, &program) && b.routes == routes) {
            return Ok(false);
        }
        world.entity_mut(target).insert(Bound { program, routes });
        Ok(true)
    }
}

#[derive(Default, Debug)]
pub struct Execution {
    pub writes: usize,
    pub removed: usize,
    pub errors: Vec<(Entity, Error)>,
    pub committed: Vec<Entity>,
}

/// Standalone execution entry point (used by unit tests and direct callers).
/// Runs one typed batch and publishes `Resolved<C>` in-place when already present.
pub fn execute<C: BindingTarget>(
    world: &mut EcsWorld,
    sampler: &mut dyn BindingSampler,
) -> Execution {
    let mut query = world.query_filtered::<
        (
            Entity,
            Option<Ref<'static, C>>,
            Option<Ref<'static, Bound<C>>>,
            Option<Mut<'static, Resolved<C>>>,
        ),
        Or<(With<Bound<C>>, With<Resolved<C>>)>,
    >();
    execute_with_query::<C>(world, &mut query, None, sampler)
}

pub(crate) struct ExecutionContext<'a> {
    pub invalidation: &'a FrameInvalidation<'a>,
    pub points_changed: &'a HashSet<Entity>,
}

#[derive(Clone, Copy)]
struct SkipFilter<'a> {
    points_changed: &'a HashSet<Entity>,
    invalidation: &'a FrameInvalidation<'a>,
}

/// Minimum matched binding rows before engaging multi-threaded `QueryState::par_iter_mut`.
#[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
const PARALLEL_THRESHOLD: usize = 256;

type ExecQuery<C> = QueryState<
    (
        Entity,
        Option<Ref<'static, C>>,
        Option<Ref<'static, Bound<C>>>,
        Option<Mut<'static, Resolved<C>>>,
    ),
    Or<(With<Bound<C>>, With<Resolved<C>>)>,
>;

type StructuralOp<C> = (Entity, Option<C>, bool, bool);

#[inline]
fn should_skip<C: BindingTarget>(
    skip: Option<SkipFilter<'_>>,
    entity: Entity,
    base: &Option<Ref<'_, C>>,
    bound: &Option<Ref<'_, Bound<C>>>,
) -> bool {
    let Some(filter) = skip else {
        return false;
    };
    let (Some(base_ref), Some(bound_ref)) = (base, bound) else {
        return false;
    };
    !base_ref.is_changed()
        && !bound_ref.is_changed()
        && !filter.points_changed.contains(&entity)
        && !bound_ref.program.groups.iter().any(|&g| {
            filter.invalidation.full
                || filter.invalidation.spatial_globals != 0
                || filter.invalidation.spatial_locals != 0
                || (filter.invalidation.hour_changed
                    && filter.invalidation.animated.get(g).copied().unwrap_or(true))
                || (filter.invalidation.weather_changed
                    && filter
                        .invalidation
                        .weather_variants
                        .get(g)
                        .copied()
                        .unwrap_or(true))
        })
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn process_row<C: BindingTarget>(
    entity: Entity,
    base: Option<Ref<'_, C>>,
    bound: Option<Ref<'_, Bound<C>>>,
    old: Option<Mut<'_, Resolved<C>>>,
    sampler: &mut dyn BindingSampler,
    writes: &mut usize,
    committed: &mut Vec<Entity>,
    errors: &mut Vec<(Entity, Error)>,
    structural: &mut Vec<StructuralOp<C>>,
) {
    let mut derive = || -> Result<Option<C>> {
        let (Some(base), Some(bound)) = (base.as_deref(), bound.as_deref()) else {
            return Ok(None);
        };
        let mut out = base.clone();
        let mut contributed = false;
        for (instruction, route) in bound.program.steps.iter().zip(&bound.routes) {
            contributed |= (instruction.apply)(entity, route, base, &mut out, sampler)?;
        }
        if !contributed {
            return Ok(None);
        }
        out.validate_result()?;
        Ok(Some(out))
    };
    let next = derive().unwrap_or_else(|error| {
        errors.push((entity, Error(format!("{}: {error}", C::KEY))));
        None
    });
    let missing = base.is_none() && bound.is_some();
    match (next, old, missing) {
        // Hot path: in-place overwrite of existing Resolved<C> without ECS structural insert!
        (Some(value), Some(mut resolved), false) => {
            if resolved.0 != value {
                resolved.0 = value;
                *writes += 1;
                committed.push(entity);
            }
        }
        (Some(value), None, false) => {
            structural.push((entity, Some(value), false, false));
        }
        (None, Some(_), missing) => {
            structural.push((entity, None, missing, true));
        }
        (None, None, true) => {
            structural.push((entity, None, true, false));
        }
        (None, None, false) => {}
        (Some(value), Some(_), true) => {
            structural.push((entity, Some(value), true, true));
        }
        (Some(value), None, true) => {
            structural.push((entity, Some(value), true, false));
        }
    }
}

fn apply_structural_and_finalize<C: BindingTarget>(
    world: &mut EcsWorld,
    mut execution: Execution,
    mut structural: Vec<StructuralOp<C>>,
) -> Execution {
    if !structural.is_empty() {
        structural.sort_unstable_by_key(|(entity, ..)| *entity);
        for (entity, next, missing, published) in structural {
            execution.committed.push(entity);
            let mut row = world.entity_mut(entity);
            if missing {
                row.remove::<Bound<C>>();
            }
            if let Some(value) = next {
                row.insert(Resolved(value));
                execution.writes += 1;
            } else if published {
                row.remove::<Resolved<C>>();
                execution.removed += 1;
            }
        }
    }
    if execution.committed.len() > 1 {
        execution.committed.sort_unstable();
    }
    if execution.errors.len() > 1 {
        execution.errors.sort_unstable_by_key(|(entity, _)| *entity);
    }
    execution
}

fn execute_with_query<C: BindingTarget>(
    world: &mut EcsWorld,
    query: &mut ExecQuery<C>,
    skip: Option<SkipFilter<'_>>,
    sampler: &mut dyn BindingSampler,
) -> Execution {
    let mut execution = Execution::default();
    let mut structural: Vec<StructuralOp<C>> = Vec::new();
    for (entity, base, bound, old) in query.iter_mut(world) {
        if should_skip(skip, entity, &base, &bound) {
            continue;
        }
        process_row::<C>(
            entity,
            base,
            bound,
            old,
            sampler,
            &mut execution.writes,
            &mut execution.committed,
            &mut execution.errors,
            &mut structural,
        );
    }
    apply_structural_and_finalize(world, execution, structural)
}

#[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
fn execute_parallel_with_query<C: BindingTarget>(
    world: &mut EcsWorld,
    query: &mut ExecQuery<C>,
    skip: Option<SkipFilter<'_>>,
    sampler: &mut dyn BindingSampler,
) -> Execution {
    use crate::ecs::batching::BatchingStrategy;
    use crate::foundation::tasks::Parallel;

    struct WorkerExec<C> {
        writes: usize,
        committed: Vec<Entity>,
        errors: Vec<(Entity, Error)>,
        structural: Vec<StructuralOp<C>>,
    }

    impl<C> Default for WorkerExec<C> {
        fn default() -> Self {
            Self {
                writes: 0,
                committed: Vec::new(),
                errors: Vec::new(),
                structural: Vec::new(),
            }
        }
    }

    let mut execution = Execution::default();
    let mut structural: Vec<StructuralOp<C>> = Vec::new();

    // Warm global prefixes, global samples, and tracks once on the main thread
    // using the first active entity so all parallel workers hit shared cache entries.
    let mut warmed: Option<Entity> = None;
    for (entity, base, bound, old) in query.iter_mut(world) {
        if should_skip(skip, entity, &base, &bound) {
            continue;
        }
        warmed = Some(entity);
        process_row::<C>(
            entity,
            base,
            bound,
            old,
            sampler,
            &mut execution.writes,
            &mut execution.committed,
            &mut execution.errors,
            &mut structural,
        );
        break;
    }
    let Some(warmed_entity) = warmed else {
        return execution;
    };

    let mut parallel_acc = Parallel::<WorkerExec<C>>::default();
    let strategy = BatchingStrategy::new()
        .min_batch_size(64)
        .batches_per_thread(2);
    let ran_parallel = sampler.with_parallel(&mut |access| {
        query
            .par_iter_mut(world)
            .batching_strategy(strategy.clone())
            .for_each_init(
                || (parallel_acc.borrow_local_mut(), access.borrow_worker()),
                |(acc, worker), (entity, base, bound, old)| {
                    if entity == warmed_entity || should_skip(skip, entity, &base, &bound) {
                        return;
                    }
                    let acc = &mut **acc;
                    process_row::<C>(
                        entity,
                        base,
                        bound,
                        old,
                        worker.as_mut(),
                        &mut acc.writes,
                        &mut acc.committed,
                        &mut acc.errors,
                        &mut acc.structural,
                    );
                },
            );
    });

    if ran_parallel {
        for acc in parallel_acc.iter_mut() {
            execution.writes += acc.writes;
            execution.committed.append(&mut acc.committed);
            execution.errors.append(&mut acc.errors);
            structural.append(&mut acc.structural);
        }
    } else {
        for (entity, base, bound, old) in query.iter_mut(world) {
            if entity == warmed_entity || should_skip(skip, entity, &base, &bound) {
                continue;
            }
            process_row::<C>(
                entity,
                base,
                bound,
                old,
                sampler,
                &mut execution.writes,
                &mut execution.committed,
                &mut execution.errors,
                &mut structural,
            );
        }
    }

    apply_structural_and_finalize(world, execution, structural)
}

pub(crate) trait TargetAdapter: Send + Sync {
    fn key(&self) -> &'static str;
    fn has_component(&self, ecs: &EcsWorld, entity: Entity) -> bool;
    fn default_sample_mode(&self, ecs: &EcsWorld, entity: Entity) -> Option<VolumeSampleMode>;
    fn availability_changed(&mut self, ecs: &mut EcsWorld, last_tick: Tick) -> bool;
    fn install(
        &mut self,
        ecs: &mut EcsWorld,
        target: Entity,
        table: &CompiledTable,
        resolution: &Resolution<BindingOwner, SampleId>,
    ) -> Result<bool>;
    fn remove_all(&mut self, ecs: &mut EcsWorld, targets: &[Entity]);
    fn clear_programs(&mut self);
    fn program_count(&self) -> usize;
    fn execute(
        &mut self,
        ecs: &mut EcsWorld,
        ctx: &ExecutionContext<'_>,
        sampler: &mut dyn BindingSampler,
    ) -> Execution;
}

type OrphanBaseQuery<C> =
    QueryState<(), (Or<(With<Bound<C>>, With<Resolved<C>>)>, Without<C>)>;
type OrphanBoundQuery<C> = QueryState<(), (With<Resolved<C>>, Without<Bound<C>>)>;

struct TypedTargetAdapter<C: BindingTarget> {
    cache: ProgramCache<C>,
    exec_query: Option<ExecQuery<C>>,
    avail_query: Option<QueryState<Ref<'static, C>>>,
    avail_count: usize,
    check_base: Option<QueryState<Ref<'static, C>, With<Bound<C>>>>,
    check_bound: Option<QueryState<Ref<'static, Bound<C>>>>,
    check_resolved: Option<QueryState<Ref<'static, Resolved<C>>>>,
    check_orphan_base: Option<OrphanBaseQuery<C>>,
    check_orphan_bound: Option<OrphanBoundQuery<C>>,
    counts: [usize; 3],
    last_tick: Tick,
    initialized: bool,
    had_errors: bool,
}

impl<C: BindingTarget> Default for TypedTargetAdapter<C> {
    fn default() -> Self {
        Self {
            cache: ProgramCache::default(),
            exec_query: None,
            avail_query: None,
            avail_count: 0,
            check_base: None,
            check_bound: None,
            check_resolved: None,
            check_orphan_base: None,
            check_orphan_bound: None,
            counts: [0; 3],
            last_tick: Tick::new(0),
            initialized: false,
            had_errors: false,
        }
    }
}

fn column_changed<T: Component, F: crate::ecs::query::ArchetypeFilter>(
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
    let diff = count != *prev_count;
    *prev_count = count;
    changed || diff
}

impl<C: BindingTarget> TargetAdapter for TypedTargetAdapter<C> {
    fn key(&self) -> &'static str {
        C::KEY
    }

    fn has_component(&self, ecs: &EcsWorld, entity: Entity) -> bool {
        ecs.get::<C>(entity).is_some()
    }

    fn default_sample_mode(&self, ecs: &EcsWorld, entity: Entity) -> Option<VolumeSampleMode> {
        ecs.get::<C>(entity).map(C::default_sample_mode)
    }

    fn availability_changed(&mut self, ecs: &mut EcsWorld, last_tick: Tick) -> bool {
        let query = self.avail_query.get_or_insert_with(|| ecs.query());
        let prev = &mut self.avail_count;
        ecs.last_change_tick_scope(last_tick, |ecs| column_changed(query, ecs, prev))
    }

    fn install(
        &mut self,
        ecs: &mut EcsWorld,
        target: Entity,
        table: &CompiledTable,
        resolution: &Resolution<BindingOwner, SampleId>,
    ) -> Result<bool> {
        self.cache.install(ecs, target, table, resolution)
    }

    fn remove_all(&mut self, ecs: &mut EcsWorld, targets: &[Entity]) {
        for &entity in targets {
            if let Ok(mut row) = ecs.get_entity_mut(entity) {
                row.remove::<(Bound<C>, Resolved<C>)>();
            }
        }
    }

    fn clear_programs(&mut self) {
        self.cache.clear();
    }

    fn program_count(&self) -> usize {
        self.cache.len()
    }

    fn execute(
        &mut self,
        ecs: &mut EcsWorld,
        ctx: &ExecutionContext<'_>,
        sampler: &mut dyn BindingSampler,
    ) -> Execution {
        let this_run = ecs.read_change_tick();
        if self.exec_query.is_none() {
            self.exec_query = Some(ecs.query_filtered());
            self.check_base = Some(ecs.query_filtered());
            self.check_bound = Some(ecs.query());
            self.check_resolved = Some(ecs.query());
            self.check_orphan_base = Some(ecs.query_filtered());
            self.check_orphan_bound = Some(ecs.query_filtered());
        }
        let any_group_dirty = self.cache.any_group_dirty(ctx.invalidation);
        let can_try_skip = self.initialized && this_run != self.last_tick && !self.had_errors;

        // Always update O(archetypes) counts so counts stay synchronized across frames.
        let (base_dirty, bound_dirty, resolved_dirty, has_orphans) =
            ecs.last_change_tick_scope(self.last_tick, |ecs| {
                let b = column_changed(self.check_base.as_mut().unwrap(), ecs, &mut self.counts[0]);
                let bnd =
                    column_changed(self.check_bound.as_mut().unwrap(), ecs, &mut self.counts[1]);
                let res = column_changed(
                    self.check_resolved.as_mut().unwrap(),
                    ecs,
                    &mut self.counts[2],
                );
                let orphans = !self.check_orphan_base.as_mut().unwrap().query(ecs).is_empty()
                    || !self.check_orphan_bound.as_mut().unwrap().query(ecs).is_empty();
                (b, bnd, res, orphans)
            });

        if can_try_skip
            && !any_group_dirty
            && ctx.points_changed.is_empty()
            && !base_dirty
            && !bound_dirty
            && !resolved_dirty
            && !has_orphans
        {
            self.last_tick = this_run;
            return Execution::default();
        }

        let use_row_skip = can_try_skip && !any_group_dirty && !resolved_dirty && !has_orphans;
        let row_count = self.counts[1].max(self.counts[2]);
        let query = self.exec_query.as_mut().unwrap();
        let execution = ecs.last_change_tick_scope(self.last_tick, |ecs| {
            let skip = use_row_skip.then_some(SkipFilter {
                points_changed: ctx.points_changed,
                invalidation: ctx.invalidation,
            });
            #[cfg(all(not(target_arch = "wasm32"), feature = "multi_threaded"))]
            {
                let worth_parallel = !use_row_skip
                    || base_dirty
                    || bound_dirty
                    || ctx.points_changed.len() >= PARALLEL_THRESHOLD;
                if worth_parallel
                    && row_count >= PARALLEL_THRESHOLD
                    && crate::foundation::tasks::ComputeTaskPool::get().thread_num() > 1
                {
                    return execute_parallel_with_query::<C>(ecs, query, skip, sampler);
                }
            }
            #[cfg(any(target_arch = "wasm32", not(feature = "multi_threaded")))]
            let _ = row_count;
            execute_with_query::<C>(ecs, query, skip, sampler)
        });
        self.initialized = true;
        self.last_tick = this_run;
        self.had_errors = !execution.errors.is_empty();
        // Refresh cached resolved count after any structural writes/removals.
        if execution.writes > 0 || execution.removed > 0 {
            self.counts[2] = self
                .check_resolved
                .as_mut()
                .unwrap()
                .iter(ecs)
                .len();
            self.counts[1] = self
                .check_bound
                .as_mut()
                .unwrap()
                .iter(ecs)
                .len();
        }
        execution
    }
}

/// Type-erased registry of all `BindingTarget` component adapters active in a World.
/// Arbitrary components register via `register::<C>()` without editing `binding/`.
#[derive(Default)]
pub struct TargetRegistry {
    adapters: Vec<Box<dyn TargetAdapter>>,
    by_key: HashMap<&'static str, usize>,
}

impl TargetRegistry {
    pub fn register<C: BindingTarget>(&mut self) {
        if self.by_key.contains_key(C::KEY) {
            return;
        }
        assert!(
            self.adapters.len() < 64,
            "TargetRegistry supports at most 64 BindingTarget component types"
        );
        let id = self.adapters.len();
        self.adapters
            .push(Box::new(TypedTargetAdapter::<C>::default()));
        self.by_key.insert(C::KEY, id);
    }

    pub fn is_empty(&self) -> bool {
        self.adapters.is_empty()
    }

    pub(crate) fn bit(&self, key: &str) -> u64 {
        self.by_key.get(key).map_or(0, |&id| 1u64 << id)
    }

    pub(crate) fn available_mask(&self, ecs: &EcsWorld, entity: Entity) -> u64 {
        let mut mask = 0u64;
        for (i, adapter) in self.adapters.iter().enumerate() {
            if adapter.has_component(ecs, entity) {
                mask |= 1u64 << i;
            }
        }
        mask
    }

    pub(crate) fn default_sample_mode(&self, ecs: &EcsWorld, entity: Entity) -> VolumeSampleMode {
        for adapter in &self.adapters {
            if adapter.default_sample_mode(ecs, entity) == Some(VolumeSampleMode::World) {
                return VolumeSampleMode::World;
            }
        }
        VolumeSampleMode::SelfEntity
    }

    pub(crate) fn availability_changed(&mut self, ecs: &mut EcsWorld, last_tick: Tick) -> bool {
        let mut dirty = false;
        for adapter in &mut self.adapters {
            dirty |= adapter.availability_changed(ecs, last_tick);
        }
        dirty
    }

    pub(crate) fn install_mask(
        &mut self,
        ecs: &mut EcsWorld,
        target: Entity,
        table: &CompiledTable,
        resolution: &Resolution<BindingOwner, SampleId>,
        mask: u64,
        mut on_result: impl FnMut(Result<bool>),
    ) {
        for (i, adapter) in self.adapters.iter_mut().enumerate() {
            if mask & (1u64 << i) != 0 {
                on_result(adapter.install(ecs, target, table, resolution));
            }
        }
    }

    pub(crate) fn remove_all(&mut self, ecs: &mut EcsWorld, targets: &[Entity]) {
        for adapter in &mut self.adapters {
            adapter.remove_all(ecs, targets);
        }
    }

    pub(crate) fn clear_programs(&mut self) {
        for adapter in &mut self.adapters {
            adapter.clear_programs();
        }
    }

    pub(crate) fn program_count(&self) -> usize {
        self.adapters.iter().map(|a| a.program_count()).sum()
    }

    pub(crate) fn execute_all(
        &mut self,
        ecs: &mut EcsWorld,
        ctx: &ExecutionContext<'_>,
        sampler: &mut dyn BindingSampler,
        mut on_batch: impl FnMut(&'static str, Execution),
    ) {
        for adapter in &mut self.adapters {
            let key = adapter.key();
            let execution = adapter.execute(ecs, ctx, sampler);
            on_batch(key, execution);
        }
    }
}
