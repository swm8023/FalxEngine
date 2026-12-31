//! Cooked state machines and V2 pose plans. The plan is shared; clocks and
//! parameters live on each instance. Slots are evaluated by the timeline.
use super::{
    schema::*,
    timeline::{ActionPlan, Travel},
};
use crate::fileloader::uid::AssetUid;
use crate::foundation::{Error, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

mod blend;
mod compile;
mod pose_plan;
mod sync;
#[cfg(test)]
mod tests;

pub(crate) use blend::{Point, Pose};
use sync::{duration, local_time};

const MAX_FROZEN_SAMPLES: usize = 16;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Program {
    pub source: GraphSource,
    pub actions: ActionPlan,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pose_plan: Option<Vec<PoseInstruction>>,
    pub(crate) parameters: BTreeMap<String, usize>,
    pub(crate) initial: usize,
    pub(crate) states: Vec<StatePlan>,
    pub(crate) marker_origins: Vec<usize>,
    #[serde(default)]
    pub(crate) poses: Vec<Pose>,
    #[serde(default)]
    pub(crate) group_exits: Vec<Vec<Exit>>,
    #[serde(default)]
    pub(crate) global_exits: Vec<Exit>,
    /// Additional compiled state machines corresponding 1-to-1 with `source.machines`
    /// (addressed as machine indices `1..=extra_machines.len()`, while `0` is the primary machine).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) extra_machines: Vec<CompiledMachine>,
    /// Maps each named machine in `source.machines` to its machine index (`1 + idx`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) machine_names: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct CompiledMachine {
    pub(crate) initial: usize,
    pub(crate) states: Vec<StatePlan>,
    #[serde(default)]
    pub(crate) group_exits: Vec<Vec<Exit>>,
    #[serde(default)]
    pub(crate) global_exits: Vec<Exit>,
}

impl CompiledMachine {
    pub(crate) fn exits(&self, index: usize) -> impl Iterator<Item = &Exit> {
        let state = &self.states[index];
        let inherited = state
            .groups
            .iter()
            .rev()
            .flat_map(move |&group| &self.group_exits[group])
            .chain(&self.global_exits)
            .filter(move |edge| edge.target != index);
        state.exits.iter().chain(inherited)
    }
}

/// The source index preserves node identity for the editor and diagnostics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PoseInstruction {
    pub node: usize,
    pub op: PoseOp,
}

/// Pose operands (input, a, b, inputs) index earlier instructions. Clip, slot,
/// parameter, mask, machine and IK indices address the original GraphSource arrays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum PoseOp {
    Machine {
        machine: usize,
    },
    Rest,
    Clip {
        clip: usize,
        looping: Option<bool>,
        sync_to_machine: bool,
    },
    Slot {
        input: usize,
        slot: usize,
    },
    Blend {
        a: usize,
        b: usize,
        alpha: f32,
        parameter: Option<usize>,
        mask: Option<usize>,
        additive: bool,
        mesh_space: bool,
    },
    BlendList {
        index: usize,
        inputs: Vec<usize>,
        blend_time: f32,
        curve: TransitionCurve,
    },
    CachedPose {
        input: usize,
    },
    SubGraph {
        graph: AssetUid,
        input: Option<usize>,
        parameters: Vec<(String, usize)>,
    },
    AimOffset {
        input: usize,
        x: usize,
        y: usize,
        pose: Pose,
        alpha: f32,
        alpha_parameter: Option<usize>,
        mask: Option<usize>,
    },
    Ik {
        input: usize,
        constraints: Vec<usize>,
    },
    Fabrik {
        input: usize,
    },
    Twist {
        input: usize,
    },
    ModifyBone {
        input: usize,
    },
    SpringBone {
        input: usize,
    },
    // The player reads the authored settings from PoseInstruction::node.
    Inertial {
        input: usize,
    },
    Gait {
        input: usize,
        stride_parameter: Option<usize>,
        yaw_parameter: Option<usize>,
    },
    Ground {
        input: usize,
    },
    Output {
        input: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct StatePlan {
    pub(crate) pose: Pose,
    pub(crate) exits: Vec<Exit>,
    /// Indices into the owning machine's groups in root-to-leaf order.
    #[serde(default)]
    pub(crate) groups: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Exit {
    pub(crate) target: usize,
    pub(crate) duration: f32,
    pub(crate) phase: f32,
    pub(crate) conditions: Vec<Predicate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expr: Option<CompiledExpr>,
    #[serde(default)]
    pub(crate) interrupt: bool,
    #[serde(default)]
    pub(crate) curve: TransitionCurve,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sync_group: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum CompiledExpr {
    All(Vec<CompiledExpr>),
    Any(Vec<CompiledExpr>),
    Not(Box<CompiledExpr>),
    Compare {
        lhs: CompiledOperand,
        op: Op,
        rhs: CompiledOperand,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum CompiledOperand {
    Param(usize),
    Const(Value),
    RemainingTime,
    RemainingRatio,
}

impl CompiledOperand {
    fn eval(self, values: &[Value], remaining_time: f32, remaining_ratio: f32) -> Value {
        match self {
            Self::Param(i) => values[i],
            Self::Const(v) => v,
            Self::RemainingTime => Value::Float(remaining_time),
            Self::RemainingRatio => Value::Float(remaining_ratio),
        }
    }
}

impl CompiledExpr {
    pub(super) fn is_vacuously_true(&self) -> bool {
        match self {
            Self::All(items) => items.iter().all(Self::is_vacuously_true),
            Self::Any(items) => items.iter().any(Self::is_vacuously_true),
            Self::Not(item) => item.is_vacuously_false(),
            Self::Compare { .. } => false,
        }
    }

    fn is_vacuously_false(&self) -> bool {
        match self {
            Self::Any(items) => items.iter().all(Self::is_vacuously_false),
            Self::All(items) => items.iter().any(Self::is_vacuously_false),
            Self::Not(item) => item.is_vacuously_true(),
            Self::Compare { .. } => false,
        }
    }

    fn eval(&self, values: &[Value], remaining_time: f32, remaining_ratio: f32) -> bool {
        match self {
            Self::All(items) => items
                .iter()
                .all(|item| item.eval(values, remaining_time, remaining_ratio)),
            Self::Any(items) => items
                .iter()
                .any(|item| item.eval(values, remaining_time, remaining_ratio)),
            Self::Not(item) => !item.eval(values, remaining_time, remaining_ratio),
            Self::Compare { lhs, op, rhs } => compare_values(
                lhs.eval(values, remaining_time, remaining_ratio),
                *op,
                rhs.eval(values, remaining_time, remaining_ratio),
            ),
        }
    }

    fn consume_triggers(&self, values: &mut [Value]) {
        match self {
            Self::All(items) | Self::Any(items) => {
                for item in items {
                    item.consume_triggers(values);
                }
            }
            Self::Not(item) => item.consume_triggers(values),
            Self::Compare { lhs, rhs, .. } => {
                for operand in [*lhs, *rhs] {
                    if let CompiledOperand::Param(i) = operand
                        && let Value::Trigger(flag) = &mut values[i]
                    {
                        *flag = false;
                    }
                }
            }
        }
    }
}

pub(crate) fn eval_transition_curve(curve: TransitionCurve, t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    match curve {
        TransitionCurve::Linear => t,
        TransitionCurve::EaseInOut => t * t * (3. - 2. * t),
        TransitionCurve::Cubic => {
            if t < 0.5 {
                4. * t * t * t
            } else {
                1. - (-2. * t + 2.).powi(3) * 0.5
            }
        }
        TransitionCurve::Hermite => t * t * t * (10. + t * (-15. + 6. * t)),
        TransitionCurve::Inertialize => 1.,
    }
}

fn fade_done(elapsed: f64, duration: f64) -> bool {
    elapsed >= duration * (1. - f64::from(f32::EPSILON))
}

impl Program {
    pub fn machine_count(&self) -> usize {
        1 + self.extra_machines.len()
    }

    pub fn machine_index(&self, name: Option<&str>) -> Option<usize> {
        match name {
            None => Some(0),
            Some(name) => self.machine_names.get(name).copied(),
        }
    }

    pub fn parameter_index(&self, name: &str) -> Option<usize> {
        self.parameters.get(name).copied()
    }

    pub(crate) fn machine_initial(&self, machine: usize) -> usize {
        if machine == 0 {
            self.initial
        } else {
            self.extra_machines[machine - 1].initial
        }
    }

    pub(crate) fn machine_states(&self, machine: usize) -> &[StatePlan] {
        if machine == 0 {
            &self.states
        } else {
            &self.extra_machines[machine - 1].states
        }
    }

    pub(crate) fn machine_source_states(&self, machine: usize) -> &[State] {
        if machine == 0 {
            &self.source.states
        } else {
            &self.source.machines[machine - 1].states
        }
    }

    pub(crate) fn machine_source_groups(&self, machine: usize) -> &[StateGroup] {
        if machine == 0 {
            &self.source.groups
        } else {
            &self.source.machines[machine - 1].groups
        }
    }

    pub(crate) fn machine_group_exits(&self, machine: usize) -> &[Vec<Exit>] {
        if machine == 0 {
            &self.group_exits
        } else {
            &self.extra_machines[machine - 1].group_exits
        }
    }

    pub(crate) fn machine_global_exits(&self, machine: usize) -> &[Exit] {
        if machine == 0 {
            &self.global_exits
        } else {
            &self.extra_machines[machine - 1].global_exits
        }
    }

    #[allow(dead_code)]
    pub(crate) fn pose_plan(&self) -> Option<&[PoseInstruction]> {
        self.pose_plan.as_deref()
    }

    #[allow(dead_code)]
    pub(crate) fn extra_machines(&self) -> &[CompiledMachine] {
        &self.extra_machines
    }

    #[allow(dead_code)]
    pub(crate) fn machine_names(&self) -> &BTreeMap<String, usize> {
        &self.machine_names
    }

    pub(crate) fn pose_for(&self, machine: usize, state: usize) -> &Pose {
        match &self.machine_states(machine)[state].pose {
            Pose::Shared(index) => &self.poses[*index],
            pose => pose,
        }
    }

    #[cfg(test)]
    fn pose(&self, state: usize) -> &Pose {
        self.pose_for(0, state)
    }

    // Keep one copy of the predicates for each inherited transition. A held
    // group or wildcard condition must not keep restarting its destination.
    fn exits_for(&self, machine: usize, index: usize) -> impl Iterator<Item = &Exit> {
        let states = self.machine_states(machine);
        let group_exits = self.machine_group_exits(machine);
        let global_exits = self.machine_global_exits(machine);
        let state = &states[index];
        let inherited = state
            .groups
            .iter()
            .rev()
            .flat_map(move |&group| &group_exits[group])
            .chain(global_exits)
            .filter(move |edge| edge.target != index);
        state.exits.iter().chain(inherited)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Predicate {
    pub(crate) input: usize,
    pub(crate) op: Op,
    pub(crate) value: Value,
}

fn compare_values(lhs: Value, op: Op, rhs: Value) -> bool {
    let order = match (lhs, rhs) {
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(&b),
        (Value::Int(a), Value::Int(b)) => Some(a.cmp(&b)),
        (Value::Bool(a), Value::Bool(b)) | (Value::Trigger(a), Value::Trigger(b)) => {
            Some(a.cmp(&b))
        }
        _ => None,
    };
    order.is_some_and(|cmp| match op {
        Op::Eq => cmp.is_eq(),
        Op::Ne => cmp.is_ne(),
        Op::Lt => cmp.is_lt(),
        Op::Le => cmp.is_le(),
        Op::Gt => cmp.is_gt(),
        Op::Ge => cmp.is_ge(),
    })
}

impl Predicate {
    fn matches(&self, values: &[Value]) -> bool {
        compare_values(values[self.input], self.op, self.value)
    }
}

#[derive(Clone, Debug)]
pub struct Machine {
    values: Vec<Value>,
    current: Cursor,
    fade: Option<Fade>,
    // Retained only for transitions that may be interrupted.
    last_blend: Vec<Sample>,
    last_inertial_cut: bool,
    last_inertial_duration: f32,
}

#[derive(Clone, Debug)]
struct Fade {
    outgoing: Cursor,
    elapsed: f64,
    duration: f64,
    curve: TransitionCurve,
    can_interrupt: bool,
    frozen: Vec<Sample>,
}

#[derive(Clone, Debug)]
struct SelectBlend {
    clip: usize,
    time: f64,
    elapsed: f64,
    duration: f64,
}

#[derive(Clone, Debug)]
struct Cursor {
    state: usize,
    leader: usize,
    /// Relative seconds, including complete cycles and the sign of playback.
    time: f64,
    /// Cumulative clamped progress; non-looping exit gates use this so
    /// fractional fixed ticks still reach phase 1 cleanly at clip end.
    progress: f64,
    entered: bool,
    select_blend: Option<SelectBlend>,
}

impl Cursor {
    fn new(program: &Program, machine_index: usize, values: &[Value], state: usize) -> Self {
        let leader = program
            .pose_for(machine_index, state)
            .weights(values)
            .leader(None);
        let clip = &program.source.clips[leader];
        Self {
            state,
            leader,
            time: sync::start_time(clip),
            progress: 0.,
            entered: true,
            select_blend: None,
        }
    }

    /// Current normalized cycle phase in `[0, 1]`. For looping clips this wraps
    /// every cycle so `exit_phase` does not permanently latch open on cycle 2+;
    /// for non-looping clips it preserves clamped progress through clip end.
    fn cycle_phase(&self, program: &Program) -> f64 {
        let clip = &program.source.clips[self.leader];
        if !clip.looping {
            self.progress
        } else {
            let len = duration(clip);
            let local = local_time(clip, self.time);
            let phase = if clip.speed < 0. {
                (len - local) / len
            } else {
                local / len
            };
            phase.clamp(0., 1.)
        }
    }

    fn remaining_time(&self, program: &Program) -> f32 {
        let clip = &program.source.clips[self.leader];
        if clip.looping || clip.speed == 0. {
            return f32::INFINITY;
        }
        let left = if clip.speed < 0. {
            self.time.max(0.)
        } else {
            (duration(clip) - self.time).max(0.)
        };
        (left / f64::from(clip.speed.abs())) as f32
    }

    fn remaining_ratio(&self, program: &Program) -> f32 {
        (1. - self.cycle_phase(program)).clamp(0., 1.) as f32
    }

    fn advance(
        &mut self,
        program: &Program,
        machine_index: usize,
        values: &[Value],
        dt: f64,
        opacity: f32,
        samples: &mut Vec<Sample>,
    ) -> Travel {
        let pose = program.pose_for(machine_index, self.state);
        let weights = pose.weights(values);
        let leader = weights.leader(Some(self.leader));
        let clip = &program.source.clips[leader];
        if leader != self.leader {
            if let Pose::Select { blend, .. } = *pose {
                if !self.entered && blend > 0. {
                    self.select_blend = Some(SelectBlend {
                        clip: self.leader,
                        time: self.time,
                        elapsed: 0.,
                        duration: f64::from(blend),
                    });
                } else {
                    self.select_blend = None;
                }
                self.time = sync::start_time(clip);
                self.progress = 0.;
                self.entered = true;
            } else if self.entered {
                self.time = sync::start_time(clip);
                self.progress = 0.;
                self.entered = true;
            } else {
                // A blend leader inherits the old leader's position. It must
                // not replay a point event at the handoff or restart the gait.
                self.time = program.sync_time(self.leader, leader, self.time);
            }
            self.leader = leader;
        }
        let from = self.time;
        let length = duration(clip);
        self.time += dt * f64::from(clip.speed);
        if !clip.looping {
            self.time = self.time.clamp(0., length);
        }
        // Repeated normalized deltas can add up to just under one. A clamped
        // one-shot has no later delta that could open its final exit gate.
        let at_end = !clip.looping
            && ((clip.speed > 0. && self.time == length) || (clip.speed < 0. && self.time == 0.));
        self.progress = if at_end {
            1.
        } else {
            (self.progress + (self.time - from).abs() / length).min(1.)
        };
        let travel = Travel {
            clip: leader,
            from,
            to: self.time,
            entered: self.entered,
        };
        if dt > 0. {
            self.entered = false;
        }

        let mut incoming_opacity = opacity;
        if let Some(sb) = &mut self.select_blend {
            sb.elapsed += dt;
            if fade_done(sb.elapsed, sb.duration) {
                self.select_blend = None;
            } else {
                let out_clip = &program.source.clips[sb.clip];
                sb.time += dt * f64::from(out_clip.speed);
                if !out_clip.looping {
                    sb.time = sb.time.clamp(0., duration(out_clip));
                }
                let t = (sb.elapsed / sb.duration).clamp(0., 1.) as f32;
                let out_weight = opacity * (1. - t);
                if out_weight > 0. {
                    samples.push(Sample {
                        clip: sb.clip,
                        time: (out_clip.start + local_time(out_clip, sb.time) as f32)
                            .min(out_clip.end),
                        weight: out_weight,
                        slot: None,
                    });
                }
                incoming_opacity = opacity * t;
            }
        }

        for (index, weight) in weights.0 {
            let weight = weight as f32 * incoming_opacity;
            if weight > 0. {
                let target = &program.source.clips[index];
                let time = program.sync_time(leader, index, self.time);
                samples.push(Sample {
                    clip: index,
                    time: (target.start + local_time(target, time) as f32).min(target.end),
                    weight,
                    slot: None,
                });
            }
        }
        travel
    }
}

fn cap_frozen_samples(samples: &mut Vec<Sample>) {
    if samples.len() > MAX_FROZEN_SAMPLES {
        samples.sort_by(|a, b| b.weight.total_cmp(&a.weight));
        samples.truncate(MAX_FROZEN_SAMPLES);
    }
    let total: f32 = samples.iter().map(|s| s.weight).sum();
    if total > 0. && (total - 1.).abs() > f32::EPSILON {
        for sample in samples.iter_mut() {
            sample.weight /= total;
        }
    }
}

fn should_sync_transition(
    out_group: Option<&str>,
    in_group: Option<&str>,
    edge_group: Option<&str>,
) -> bool {
    match (out_group, in_group, edge_group) {
        (Some(a), Some(b), None) => a == b,
        (Some(a), Some(b), Some(edge)) => a == b && a == edge,
        (Some(a), None, Some(edge)) => a == edge,
        (None, Some(b), Some(edge)) => b == edge,
        (None, None, Some(_)) => true,
        _ => false,
    }
}

impl Machine {
    pub fn new(program: &Program) -> Self {
        Self::new_for(program, 0)
    }

    pub fn new_for(program: &Program, machine_index: usize) -> Self {
        assert!(
            machine_index < program.machine_count(),
            "animation machine index {machine_index} out of bounds ({})",
            program.machine_count()
        );
        let values: Vec<_> = program
            .source
            .parameters
            .iter()
            .map(|p| p.default)
            .collect();
        let initial = program.machine_initial(machine_index);
        Self {
            current: Cursor::new(program, machine_index, &values, initial),
            values,
            fade: None,
            last_blend: Vec::new(),
            last_inertial_cut: false,
            last_inertial_duration: 0.,
        }
    }

    pub fn set(&mut self, program: &Program, name: &str, value: Value) -> Result<()> {
        let index = compile::resolve(&program.parameters, "parameter", name)?;
        compile::validate_value(&program.source.parameters[index], value)?;
        self.values[index] = value;
        Ok(())
    }

    pub fn set_param_by_index(&mut self, index: usize, value: Value) {
        self.values[index] = value;
    }

    pub fn values(&self) -> &[Value] {
        &self.values
    }

    pub(crate) fn current_state_index(&self) -> usize {
        self.current.state
    }

    pub(crate) fn fade_from_state_index(&self) -> Option<usize> {
        self.fade.as_ref().map(|f| f.outgoing.state)
    }

    pub(crate) fn is_fading(&self) -> bool {
        self.fade.is_some()
    }

    pub fn sync_values_from(&mut self, other: &Machine) {
        self.values.clone_from(&other.values);
    }

    /// Clear any `Value::Trigger` parameter whose `Parameter::auto_reset` is enabled.
    pub fn clear_auto_reset_triggers(&mut self, program: &Program) {
        for (index, param) in program.source.parameters.iter().enumerate() {
            if param.auto_reset
                && let Some(Value::Trigger(flag)) = self.values.get_mut(index)
            {
                *flag = false;
            }
        }
    }

    /// True if the most recent positive step fired a `TransitionCurve::Inertialize` cut.
    pub fn last_inertial_cut(&self) -> bool {
        self.last_inertial_cut
    }

    /// Requested transition duration (seconds) of the last `Inertialize` cut, or `0.0`.
    pub fn last_inertial_duration(&self) -> f32 {
        self.last_inertial_duration
    }

    /// Return `(leader_clip_index, unwrapped_time)` when this machine's active leader clip
    /// belongs to `group`, enabling cross-machine `SyncGroup` alignment.
    pub fn sync_group_phase(&self, program: &Program, group: &str) -> Option<(usize, f64)> {
        let clip = &program.source.clips[self.current.leader];
        (clip.sync_group.as_deref() == Some(group))
            .then_some((self.current.leader, self.current.time))
    }

    /// Align this machine's active leader clock to another machine's `(from_clip, from_time)`
    /// when both belong to `group`.
    pub fn sync_to_group(
        &mut self,
        program: &Program,
        group: &str,
        from_clip: usize,
        from_time: f64,
    ) -> bool {
        let clip = &program.source.clips[self.current.leader];
        if clip.sync_group.as_deref() != Some(group) {
            return false;
        }
        let synced = program.sync_time(from_clip, self.current.leader, from_time);
        self.current.time = if clip.looping {
            synced
        } else {
            synced.clamp(0., duration(clip))
        };
        true
    }

    /// Active leaf in the machine's states, including during a crossfade.
    pub(crate) fn state_index(&self) -> usize {
        self.current.state
    }

    pub fn leader_clip(&self) -> usize {
        self.current.leader
    }

    pub(crate) fn directional(&self, program: &Program) -> bool {
        self.directional_for(program, 0)
    }

    pub(crate) fn directional_for(&self, program: &Program, machine_index: usize) -> bool {
        matches!(
            program.pose_for(machine_index, self.current.state),
            Pose::Plane { .. }
        )
    }

    pub(crate) fn pose_float(&self, index: usize) -> f32 {
        match self.values[index] {
            Value::Float(value) => value,
            _ => unreachable!("compiled pose parameter must be a float"),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn pose_index(&self, index: usize) -> usize {
        match self.values[index] {
            Value::Int(value) => value.max(0) as usize,
            Value::Bool(value) => usize::from(value),
            _ => unreachable!("compiled blend_list parameter must be an int or bool"),
        }
    }

    /// Additional pose clips share the leader's current position, including
    /// marker handoffs, reverse playback and the exact loop boundary.
    pub(crate) fn leader_phase(&self, program: &Program) -> f32 {
        let clip = &program.source.clips[self.current.leader];
        (local_time(clip, self.current.time) / duration(clip)) as f32
    }

    // One exit per fixed tick. During a fade only the incoming edge's
    // interrupt flag can authorize a replacement.
    fn transition(&mut self, program: &Program, machine_index: usize) {
        let cycle_phase = self.current.cycle_phase(program);
        let remaining_time = self.current.remaining_time(program);
        let remaining_ratio = self.current.remaining_ratio(program);
        let Some(exit) = program
            .exits_for(machine_index, self.current.state)
            .find(|edge| {
                (self.fade.is_none() || edge.interrupt)
                    && cycle_phase >= f64::from(edge.phase)
                    && edge.conditions.iter().all(|c| c.matches(&self.values))
                    && edge
                        .expr
                        .as_ref()
                        .is_none_or(|e| e.eval(&self.values, remaining_time, remaining_ratio))
            })
        else {
            return;
        };
        for condition in &exit.conditions {
            if let Value::Trigger(flag) = &mut self.values[condition.input] {
                *flag = false;
            }
        }
        if let Some(expr) = &exit.expr {
            expr.consume_triggers(&mut self.values);
        }
        let mut next = Cursor::new(program, machine_index, &self.values, exit.target);
        let out_clip = &program.source.clips[self.current.leader];
        let in_clip = &program.source.clips[next.leader];
        if should_sync_transition(
            out_clip.sync_group.as_deref(),
            in_clip.sync_group.as_deref(),
            exit.sync_group.as_deref(),
        ) {
            let synced = program.sync_time(self.current.leader, next.leader, self.current.time);
            next.time = if in_clip.looping {
                synced
            } else {
                synced.clamp(0., duration(in_clip))
            };
            if !in_clip.looping {
                let len = duration(in_clip);
                next.progress = if in_clip.speed < 0. {
                    ((len - next.time) / len).clamp(0., 1.)
                } else {
                    (next.time / len).clamp(0., 1.)
                };
            }
        }
        let outgoing = std::mem::replace(&mut self.current, next);
        // A cut (including Inertialize) retires the old fade immediately. An
        // interrupted blend starts at the previous mixture and sample times,
        // even after input changes.
        let previous = self.fade.take();
        if exit.curve == TransitionCurve::Inertialize {
            self.last_inertial_cut = true;
            self.last_inertial_duration = exit.duration;
            self.fade = None;
        } else {
            self.fade = (exit.duration > 0.).then(|| {
                let mut frozen = previous.map_or_else(Vec::new, |old| {
                    std::mem::replace(&mut self.last_blend, old.frozen)
                });
                cap_frozen_samples(&mut frozen);
                Fade {
                    outgoing,
                    elapsed: 0.,
                    duration: exit.duration.into(),
                    curve: exit.curve,
                    can_interrupt: program
                        .exits_for(machine_index, exit.target)
                        .any(|edge| edge.interrupt),
                    frozen,
                }
            });
        }
    }

    fn remember_blend(&mut self, base: &[Sample]) {
        self.last_blend.clear();
        let Some(fade) = &self.fade else { return };
        if !fade.can_interrupt {
            return;
        }
        // A repeated fixed-step interruption often adds the same clip at the
        // same time. The old prefix is already coalesced, so only the live
        // contributions need a lookup. Retire negligible old weights and cap
        // the frozen buffer so rapid interrupts never grow unboundedly.
        let (old, live) = base.split_at(fade.frozen.len().min(base.len()));
        self.last_blend
            .extend(old.iter().copied().filter(|s| s.weight > f32::EPSILON));
        for sample in live {
            if let Some(existing) = self
                .last_blend
                .iter_mut()
                .find(|s| s.clip == sample.clip && s.time == sample.time)
            {
                existing.weight += sample.weight;
            } else if sample.weight > f32::EPSILON {
                self.last_blend.push(*sample);
            }
        }
        cap_frozen_samples(&mut self.last_blend);
    }

    /// Append normalized base contributions for machine 0. Logical ownership
    /// of events and motion passes to the destination on entry, even while the
    /// old pose fades.
    pub fn step(
        &mut self,
        program: &Program,
        dt: f32,
        samples: &mut Vec<Sample>,
    ) -> Result<Option<Travel>> {
        self.step_for(program, 0, dt, samples)
    }

    /// Append normalized base contributions for `machine_index`.
    pub fn step_for(
        &mut self,
        program: &Program,
        machine_index: usize,
        dt: f32,
        samples: &mut Vec<Sample>,
    ) -> Result<Option<Travel>> {
        ensure(dt.is_finite() && dt >= 0., "invalid animation step")?;
        ensure(
            machine_index < program.machine_count(),
            "invalid animation machine index",
        )?;
        let dt = f64::from(dt);
        if dt > 0. {
            self.last_inertial_cut = false;
            self.last_inertial_duration = 0.;
            // Retire any fade that completes on this step before evaluating
            // exits so non-interruptible transitions fire without a 1-tick lag.
            if self
                .fade
                .as_ref()
                .is_some_and(|fade| fade_done(fade.elapsed + dt, fade.duration))
            {
                self.fade = None;
            }
            if self.fade.as_ref().is_none_or(|fade| fade.can_interrupt) {
                self.transition(program, machine_index);
            }
        }
        let start = samples.len();
        let mut alpha = 1.;
        if let Some(fade) = &mut self.fade {
            fade.elapsed += dt;
            if fade_done(fade.elapsed, fade.duration) {
                self.fade = None;
            } else {
                let linear = (fade.elapsed / fade.duration) as f32;
                alpha = eval_transition_curve(fade.curve, linear);
                if fade.frozen.is_empty() {
                    fade.outgoing.advance(
                        program,
                        machine_index,
                        &self.values,
                        dt,
                        1. - alpha,
                        samples,
                    );
                } else {
                    samples.extend(fade.frozen.iter().map(|s| Sample {
                        weight: s.weight * (1. - alpha),
                        ..*s
                    }));
                }
            }
        }
        let travel = self
            .current
            .advance(program, machine_index, &self.values, dt, alpha, samples);
        let base = &mut samples[start..];
        let total: f32 = base.iter().map(|s| s.weight).sum();
        if total > 0. {
            for sample in base.iter_mut() {
                sample.weight /= total;
            }
        }
        self.remember_blend(base);
        if dt > 0. {
            self.clear_auto_reset_triggers(program);
        }
        Ok((dt > 0.).then_some(travel))
    }

    pub fn snapshot(&self, program: &Program) -> serde_json::Value {
        self.snapshot_for(program, 0)
    }

    pub fn snapshot_for(&self, program: &Program, machine_index: usize) -> serde_json::Value {
        let src = &program.source;
        let state_plans = program.machine_states(machine_index);
        let state_defs = program.machine_source_states(machine_index);
        let group_defs = program.machine_source_groups(machine_index);
        let current = &self.current;
        let clip = &src.clips[current.leader];
        let time = local_time(clip, current.time);
        let path: Vec<_> = state_plans[current.state]
            .groups
            .iter()
            .map(|&index| &group_defs[index].name)
            .chain(std::iter::once(&state_defs[current.state].name))
            .collect();
        let transition = self.fade.as_ref().map(|fade| {
            json!({
                "from": state_defs[fade.outgoing.state].name,
                "to": state_defs[current.state].name,
                "elapsed": fade.elapsed,
                "duration": fade.duration,
                "progress": fade.elapsed / fade.duration,
            })
        });
        let parameters: BTreeMap<_, _> = program
            .parameters
            .iter()
            .map(|(name, &index)| (name, self.values[index]))
            .collect();
        let marker = clip
            .markers
            .iter()
            .rev()
            .find(|m| f64::from(m.time) <= time)
            .or_else(|| {
                if clip.looping {
                    clip.markers.last()
                } else {
                    None
                }
            });
        json!({
            "state": state_defs[current.state].name,
            "path": path,
            "triangles": program.pose_for(machine_index, current.state).triangles(),
            "parameters": parameters,
            "transition": transition,
            "leader": clip.name,
            "marker": marker.map(|m| &m.name),
            "time": time,
            "phase": time / duration(clip),
            "progress": current.progress,
        })
    }
}
