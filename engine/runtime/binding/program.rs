//! Compile once per layout and mapping. The hot path has no field lookup, JSON
//! conversion or borrowed ECS state surviving the query.
use super::{FieldMeta, Mapping, Resolution, TargetField};
use crate::{
    ecs::{Component, EcsWorld, Entity, Or, Resource, With},
    fileloader::ecs_asset::FalxComponent,
    foundation::{Error, Result, ensure},
    volume::{Baseline, CompiledTable, LinearColor, Operation, Slot, SlotValue, Snapshot, Value},
};
use std::{collections::HashMap, sync::Arc};

/// Generated for explicitly writable components. The order matches FalxComponent::TARGETS.
pub trait BindingTarget: FalxComponent + Clone + PartialEq {
    const ACCESSORS: &'static [&'static dyn TargetAccessor<Self>];
    fn validate_result(&self) -> Result<()>;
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

pub struct SampleRequest<'a> {
    pub target: Entity,
    pub sample: SampleId,
    pub owners: &'a [BindingOwner],
    pub field: &'static FieldMeta,
    pub operation: Operation,
    pub weight: f32,
    pub slot: Slot<Value>,
    /// Only this slot differs from group defaults. Use slot and initial value
    /// in a sample cache key. Fan-out to two fields may need different bases.
    pub initial: Value,
    pub baseline: &'a Baseline,
}

type Sampler<'a> = dyn FnMut(SampleRequest<'_>) -> Result<Arc<Snapshot>> + 'a;
type Apply<C> = dyn Fn(Entity, &Route, &C, &mut C, &mut Sampler<'_>) -> Result<bool> + Send + Sync;

#[doc(hidden)]
pub struct Instruction<C>(Box<Apply<C>>);

#[doc(hidden)]
pub trait TargetAccessor<C>: Sync {
    fn compile(&'static self, table: &CompiledTable, mapping: &Mapping) -> Result<Instruction<C>>;
}

type Arithmetic<T> = (T, fn(T, T) -> T);

/// Override and Lerp use the common volume semantics. Arithmetic requires
/// an explicit identity and a component-wise implementation.
trait Operand: SlotValue + Copy + Send + Sync + 'static {
    fn arithmetic(_: Operation) -> Option<Arithmetic<Self>> {
        None
    }
}

impl Operand for glam::Quat {}
impl Operand for bool {}

impl Operand for f32 {
    fn arithmetic(op: Operation) -> Option<Arithmetic<Self>> {
        match op {
            Operation::Multiply => Some((1., |a, b| a * b)),
            Operation::Add => Some((0., |a, b| a + b)),
            _ => None,
        }
    }
}

impl<const N: usize> Operand for [f32; N]
where
    [f32; N]: SlotValue,
{
    fn arithmetic(op: Operation) -> Option<Arithmetic<Self>> {
        match op {
            Operation::Multiply => Some(([1.; N], |a, b| std::array::from_fn(|i| a[i] * b[i]))),
            Operation::Add => Some(([0.; N], |a, b| std::array::from_fn(|i| a[i] + b[i]))),
            _ => None,
        }
    }
}

impl Operand for LinearColor {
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
}

impl<C: 'static, T: Operand> TargetAccessor<C> for TargetField<C, T> {
    fn compile(&'static self, table: &CompiledTable, mapping: &Mapping) -> Result<Instruction<C>> {
        let rule = &mapping.rule;
        let (op, weight) = (rule.operation, rule.weight);
        let slot = table.slot::<T>(&mapping.group, &rule.source)?;
        ensure(slot.untyped() == mapping.slot, "stale binding mapping")?;
        self.meta.check(table.field(slot)?, op)?;
        let mut defaults = table.baseline(&mapping.group)?;
        let arithmetic = T::arithmetic(op);
        if matches!(op, Operation::Add | Operation::Multiply) {
            let (identity, _) = arithmetic.ok_or_else(|| Error("unsupported arithmetic".into()))?;
            defaults.set(slot, identity)?;
        }

        Ok(Instruction(Box::new(
            move |entity, route, base, out, sample| {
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
                    slot: slot.untyped(),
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
            },
        )))
    }
}

type Program<C> = Vec<Instruction<C>>;

#[derive(Component)]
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
        for (step, route) in self.program.iter().zip(&self.routes) {
            (step.0)(entity, route, base, &mut out, &mut sample)?;
        }
        Ok(())
    }
}

#[derive(Component, Clone, Debug, PartialEq)]
pub struct Resolved<C: BindingTarget>(pub C);

/// Slot includes table generation and group. Never hash component data, owner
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
    generation: Option<u64>,
    programs: HashMap<Vec<OpKey>, Arc<Program<C>>>,
}

impl<C: BindingTarget> Default for ProgramCache<C> {
    fn default() -> Self {
        Self {
            generation: None,
            programs: HashMap::new(),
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

    /// Reconcile a changed target with all its active declarations. Returns
    /// whether Bound changed. Publication/removal of Resolved happens in execute.
    pub fn install(
        &mut self,
        world: &mut EcsWorld,
        target: Entity,
        table: &CompiledTable,
        resolution: &Resolution<BindingOwner, SampleId>,
    ) -> Result<bool> {
        if self.generation != Some(table.generation()) {
            self.generation = Some(table.generation());
            self.programs.clear();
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
            let program = Arc::new(steps);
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

/// Run one typed batch, then publish changes. A failed group drops its previous
/// result, while other entities and component types continue. For each live
/// binding, modulate the fresh copy once and report whether gameplay contributed,
/// independently of the sampled environment.
pub fn execute<C: BindingTarget>(
    world: &mut EcsWorld,
    mut sample: impl FnMut(SampleRequest<'_>) -> Result<Arc<Snapshot>>,
    mut modulate: impl FnMut(Entity, &mut C) -> Result<bool>,
) -> Execution {
    let mut execution = Execution::default();
    let mut changes = Vec::new();
    let mut query = world.query_filtered::<
        (Entity, Option<&C>, Option<&Bound<C>>, Option<&Resolved<C>>),
        Or<(With<Bound<C>>, With<Resolved<C>>)>,
    >();
    for (entity, base, bound, old) in query.iter(world) {
        let mut derive = || -> Result<Option<C>> {
            let (Some(base), Some(bound)) = (base, bound) else {
                return Ok(None);
            };
            let mut out = base.clone();
            let mut contributed = false;
            for (instruction, route) in bound.program.iter().zip(&bound.routes) {
                contributed |= (instruction.0)(entity, route, base, &mut out, &mut sample)?;
            }
            contributed |= modulate(entity, &mut out)?;
            if !contributed {
                return Ok(None);
            }
            out.validate_result()?;
            Ok(Some(out))
        };
        let next = derive().unwrap_or_else(|error| {
            execution
                .errors
                .push((entity, Error(format!("{}: {error}", C::KEY))));
            None
        });
        let missing = base.is_none() && bound.is_some();
        if missing || next.as_ref() != old.map(|resolved| &resolved.0) {
            changes.push((entity, next, missing, old.is_some()));
        }
    }
    changes.sort_unstable_by_key(|(entity, ..)| *entity);
    for (entity, next, missing, published) in changes {
        execution.committed.push(entity);
        let mut entity = world.entity_mut(entity);
        if missing {
            entity.remove::<Bound<C>>();
        }
        if let Some(value) = next {
            entity.insert(Resolved(value));
            execution.writes += 1;
        } else if published {
            entity.remove::<Resolved<C>>();
            execution.removed += 1;
        }
    }
    execution
}
