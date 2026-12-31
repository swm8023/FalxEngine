//! Cooked state machine for the base pose. The plan is shared, clocks and
//! parameters live on each instance. Slots are evaluated by the timeline.
use super::{
    schema::*,
    timeline::{ActionPlan, Travel},
};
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

pub(super) use blend::{Point, Pose};
use sync::{duration, local_time};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Program {
    pub source: GraphSource,
    pub actions: ActionPlan,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pose_plan: Option<Vec<PoseInstruction>>,
    pub(super) parameters: BTreeMap<String, usize>,
    pub(super) initial: usize,
    pub(super) states: Vec<StatePlan>,
    pub(super) marker_origins: Vec<usize>,
    #[serde(default)]
    pub(super) poses: Vec<Pose>,
    #[serde(default)]
    pub(super) group_exits: Vec<Vec<Exit>>,
    #[serde(default)]
    pub(super) global_exits: Vec<Exit>,
}

/// The source index preserves node identity for the editor and diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PoseInstruction {
    pub node: usize,
    pub op: PoseOp,
}

/// Pose operands (input, a, b) index earlier instructions. Clip, slot,
/// parameter and mask indices address the original GraphSource arrays.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum PoseOp {
    Machine,
    Rest,
    Clip {
        clip: usize,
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
    },
    Ik {
        input: usize,
    },
    Output {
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
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct StatePlan {
    pub(super) pose: Pose,
    pub(super) exits: Vec<Exit>,
    /// Indices into source.groups in root-to-leaf order.
    #[serde(default)]
    pub(super) groups: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Exit {
    pub(super) target: usize,
    pub(super) duration: f32,
    pub(super) phase: f32,
    pub(super) conditions: Vec<Predicate>,
    #[serde(default)]
    pub(super) interrupt: bool,
}

impl Program {
    fn pose(&self, state: usize) -> &Pose {
        match &self.states[state].pose {
            Pose::Shared(index) => &self.poses[*index],
            pose => pose,
        }
    }

    // Keep one copy of the predicates for each inherited transition. A held
    // group or wildcard condition must not keep restarting its destination.
    fn exits(&self, index: usize) -> impl Iterator<Item = &Exit> {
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Predicate {
    pub(super) input: usize,
    pub(super) op: Op,
    pub(super) value: Value,
}

impl Predicate {
    fn matches(&self, values: &[Value]) -> bool {
        let order = match (values[self.input], self.value) {
            (Value::Float(a), Value::Float(b)) => a.partial_cmp(&b),
            (Value::Int(a), Value::Int(b)) => Some(a.cmp(&b)),
            (Value::Bool(a), Value::Bool(b)) | (Value::Trigger(a), Value::Trigger(b)) => {
                Some(a.cmp(&b))
            }
            _ => None,
        };
        order.is_some_and(|cmp| match self.op {
            Op::Eq => cmp.is_eq(),
            Op::Ne => cmp.is_ne(),
            Op::Lt => cmp.is_lt(),
            Op::Le => cmp.is_le(),
            Op::Gt => cmp.is_gt(),
            Op::Ge => cmp.is_ge(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Machine {
    values: Vec<Value>,
    current: Cursor,
    fade: Option<Fade>,
    // Retained only for transitions that may be interrupted.
    last_blend: Vec<Sample>,
}

#[derive(Clone, Debug)]
struct Fade {
    outgoing: Cursor,
    elapsed: f64,
    duration: f64,
    can_interrupt: bool,
    frozen: Vec<Sample>,
}

#[derive(Clone, Debug)]
struct Cursor {
    state: usize,
    leader: usize,
    /// Relative seconds, including complete cycles and the sign of playback.
    time: f64,
    /// An exit gate remains open after the first crossing, including phase 1.
    progress: f64,
    entered: bool,
}

impl Cursor {
    fn new(program: &Program, values: &[Value], state: usize) -> Self {
        let leader = program.pose(state).weights(values).leader(None);
        let clip = &program.source.clips[leader];
        Self {
            state,
            leader,
            time: sync::start_time(clip),
            progress: 0.,
            entered: true,
        }
    }

    fn advance(
        &mut self,
        program: &Program,
        values: &[Value],
        dt: f64,
        opacity: f32,
        samples: &mut Vec<Sample>,
    ) -> Travel {
        let pose = program.pose(self.state);
        let weights = pose.weights(values);
        let leader = weights.leader(Some(self.leader));
        let clip = &program.source.clips[leader];
        if leader != self.leader {
            if self.entered || matches!(pose, Pose::Select { .. }) {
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

        for (index, weight) in weights.0 {
            let weight = weight as f32 * opacity;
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

impl Machine {
    pub fn new(program: &Program) -> Self {
        let values: Vec<_> = program
            .source
            .parameters
            .iter()
            .map(|p| p.default)
            .collect();
        Self {
            current: Cursor::new(program, &values, program.initial),
            values,
            fade: None,
            last_blend: Vec::new(),
        }
    }

    pub fn set(&mut self, program: &Program, name: &str, value: Value) -> Result<()> {
        let index = compile::resolve(&program.parameters, "parameter", name)?;
        compile::validate_value(&program.source.parameters[index], value)?;
        self.values[index] = value;
        Ok(())
    }

    /// Active leaf in GraphSource::states, including during a crossfade.
    pub(crate) fn state_index(&self) -> usize {
        self.current.state
    }

    pub(crate) fn directional(&self, program: &Program) -> bool {
        matches!(program.pose(self.current.state), Pose::Plane { .. })
    }

    pub(crate) fn pose_float(&self, index: usize) -> f32 {
        match self.values[index] {
            Value::Float(value) => value,
            _ => unreachable!("compiled pose parameter must be a float"),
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
    fn transition(&mut self, program: &Program) {
        let Some(exit) = program.exits(self.current.state).find(|edge| {
            (self.fade.is_none() || edge.interrupt)
                && self.current.progress >= f64::from(edge.phase)
                && edge.conditions.iter().all(|c| c.matches(&self.values))
        }) else {
            return;
        };
        for condition in &exit.conditions {
            if let Value::Trigger(flag) = &mut self.values[condition.input] {
                *flag = false;
            }
        }
        let next = Cursor::new(program, &self.values, exit.target);
        let outgoing = std::mem::replace(&mut self.current, next);
        // A cut retires the old fade immediately. An interrupted blend starts
        // at the previous mixture and sample times, even after input changes.
        let previous = self.fade.take();
        self.fade = (exit.duration > 0.).then(|| {
            let frozen = previous.map_or_else(Vec::new, |old| {
                std::mem::replace(&mut self.last_blend, old.frozen)
            });
            Fade {
                outgoing,
                elapsed: 0.,
                duration: exit.duration.into(),
                can_interrupt: program.exits(exit.target).any(|edge| edge.interrupt),
                frozen,
            }
        });
    }

    fn remember_blend(&mut self, base: &[Sample]) {
        self.last_blend.clear();
        let Some(fade) = &self.fade else { return };
        if !fade.can_interrupt {
            return;
        }
        // A repeated fixed-step interruption often adds the same clip at the
        // same time. The old prefix is already coalesced, so only the live
        // contributions need a lookup. Retire negligible old weights.
        let (old, live) = base.split_at(fade.frozen.len());
        self.last_blend
            .extend(old.iter().copied().filter(|s| s.weight > f32::EPSILON));
        for sample in live {
            if let Some(existing) = self
                .last_blend
                .iter_mut()
                .find(|s| s.clip == sample.clip && s.time == sample.time)
            {
                existing.weight += sample.weight;
            } else {
                self.last_blend.push(*sample);
            }
        }
    }

    /// Append normalized base contributions. Logical ownership of events and
    /// motion passes to the destination on entry, even while the old pose fades.
    pub fn step(
        &mut self,
        program: &Program,
        dt: f32,
        samples: &mut Vec<Sample>,
    ) -> Result<Option<Travel>> {
        ensure(dt.is_finite() && dt >= 0., "invalid animation step")?;
        let dt = f64::from(dt);
        if dt > 0. && self.fade.as_ref().is_none_or(|fade| fade.can_interrupt) {
            self.transition(program);
        }
        let start = samples.len();
        let mut alpha = 1.;
        if let Some(fade) = &mut self.fade {
            fade.elapsed += dt;
            if fade.elapsed >= fade.duration {
                self.fade = None;
            } else {
                alpha = (fade.elapsed / fade.duration) as f32;
                if fade.frozen.is_empty() {
                    fade.outgoing
                        .advance(program, &self.values, dt, 1. - alpha, samples);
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
            .advance(program, &self.values, dt, alpha, samples);
        let base = &mut samples[start..];
        let total: f32 = base.iter().map(|s| s.weight).sum();
        for sample in base.iter_mut() {
            sample.weight /= total;
        }
        self.remember_blend(base);
        Ok((dt > 0.).then_some(travel))
    }

    pub fn snapshot(&self, program: &Program) -> serde_json::Value {
        let src = &program.source;
        let current = &self.current;
        let clip = &src.clips[current.leader];
        let time = local_time(clip, current.time);
        let path: Vec<_> = program.states[current.state]
            .groups
            .iter()
            .map(|&index| &src.groups[index].name)
            .chain(std::iter::once(&src.states[current.state].name))
            .collect();
        let transition = self.fade.as_ref().map(|fade| {
            json!({
                "from": src.states[fade.outgoing.state].name,
                "to": src.states[current.state].name,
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
            "state": src.states[current.state].name,
            "path": path,
            "triangles": program.pose(current.state).triangles(),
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
