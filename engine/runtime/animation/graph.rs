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
mod sync;
#[cfg(test)]
mod tests;

use blend::Pose;
use sync::{duration, local_time};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Program {
    pub source: GraphSource,
    pub actions: ActionPlan,
    parameters: BTreeMap<String, usize>,
    initial: usize,
    states: Vec<StatePlan>,
    marker_origins: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct StatePlan {
    pose: Pose,
    exits: Vec<Exit>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Exit {
    target: usize,
    duration: f32,
    phase: f32,
    conditions: Vec<Predicate>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Predicate {
    input: usize,
    op: Op,
    value: Value,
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
}

#[derive(Clone, Debug)]
struct Fade {
    outgoing: Cursor,
    elapsed: f64,
    duration: f64,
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
        let leader = program.states[state].pose.weights(values).leader(None);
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
        let pose = &program.states[self.state].pose;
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
        }
    }

    pub fn set(&mut self, program: &Program, name: &str, value: Value) -> Result<()> {
        let index = compile::resolve(&program.parameters, "parameter", name)?;
        compile::validate_value(&program.source.parameters[index], value)?;
        self.values[index] = value;
        Ok(())
    }

    // Declaration order is priority. A fixed tick takes at most one exit,
    // and an in-flight crossfade finishes before the next exit is considered.
    fn transition(&mut self, program: &Program) {
        let state = &program.states[self.current.state];
        let Some(exit) = state.exits.iter().find(|edge| {
            self.current.progress >= f64::from(edge.phase)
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
        if exit.duration > 0. {
            self.fade = Some(Fade {
                outgoing,
                elapsed: 0.,
                duration: exit.duration.into(),
            });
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
        if dt > 0. && self.fade.is_none() {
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
                fade.outgoing
                    .advance(program, &self.values, dt, 1. - alpha, samples);
            }
        }
        let travel = self
            .current
            .advance(program, &self.values, dt, alpha, samples);
        let base = &mut samples[start..];
        let total: f32 = base.iter().map(|s| s.weight).sum();
        for sample in base {
            sample.weight /= total;
        }
        Ok((dt > 0.).then_some(travel))
    }

    pub fn snapshot(&self, program: &Program) -> serde_json::Value {
        let src = &program.source;
        let current = &self.current;
        let clip = &src.clips[current.leader];
        let time = local_time(clip, current.time);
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
