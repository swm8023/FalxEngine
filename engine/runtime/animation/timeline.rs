//! Action slots are evaluated bottom to top. Gameplay ownership ends at the
//! interruption, even if the outgoing pose remains visible during a fade.

mod compile;
mod events;
#[cfg(test)]
mod tests;

use super::graph::Program;
use super::schema::{Action, Clip, Edge, Event, GraphSource, Sample};
use crate::foundation::{Error, Result, ensure};
pub use compile::{ActionPlan, compile_actions};
use events::Signals;
use serde_json::json;

/// Source seconds relative to clip.start, unwrapped across loops. An entry may
/// include the origin. All subsequent steps exclude their origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Travel {
    pub clip: usize,
    pub from: f64,
    pub to: f64,
    pub entered: bool,
}

fn duration(clip: &Clip) -> f64 {
    f64::from(clip.end - clip.start)
}

/// Own an exact wrap on the side about to play. In reverse, a new cycle
/// begins at its end, including when playing from rest at clip.end.
fn split(clip: &Clip, time: f64, reverse: bool) -> (i64, f64) {
    if !clip.looping {
        return (0, time);
    }
    let length = duration(clip);
    let cycle = time.div_euclid(length) as i64;
    let phase = time.rem_euclid(length);
    if reverse && phase == 0. {
        (cycle.saturating_sub(1), length)
    } else {
        (cycle, phase)
    }
}

#[derive(Clone, Copy, Debug)]
struct Playing {
    action: usize,
    token: u64,
    time: f64,
    age: f64,
    entered: bool,
}

impl Playing {
    fn travel(self, program: &Program, dt: f32) -> Travel {
        let clip = program.actions.bindings[self.action].clip;
        let def = &program.source.clips[clip];
        let to = self.time + f64::from(dt) * f64::from(def.speed);
        Travel {
            clip,
            from: self.time,
            to: if def.looping {
                to
            } else {
                to.clamp(0., duration(def))
            },
            entered: self.entered,
        }
    }

    fn in_window(self, program: &Program) -> bool {
        let clip = &program.source.clips[program.actions.bindings[self.action].clip];
        let (_, time) = split(clip, self.time, clip.speed < 0.);
        program.source.actions[self.action]
            .cancel
            .iter()
            .any(|&[start, end]| events::contains(time, start, end, clip.speed < 0.))
    }

    fn sample(self, program: &Program) -> Sample {
        let action = &program.source.actions[self.action];
        let binding = &program.actions.bindings[self.action];
        let clip = &program.source.clips[binding.clip];
        let (_, time) = split(clip, self.time, clip.speed < 0.);
        let mut weight = 1.0_f64;
        if action.fade_in > 0. {
            weight = weight.min(self.age / f64::from(action.fade_in));
        }
        if !clip.looping && action.fade_out > 0. && clip.speed != 0. {
            let left = if clip.speed < 0. {
                time
            } else {
                duration(clip) - time
            };
            weight = weight.min(left / f64::from(clip.speed.abs()) / f64::from(action.fade_out));
        }
        Sample {
            clip: binding.clip,
            slot: Some(binding.slot),
            time: (clip.start + time as f32).min(clip.end),
            weight: weight as f32,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Fade {
    pose: Sample,
    elapsed: f64,
    duration: f64,
}

#[derive(Clone, Debug, Default)]
struct SlotState {
    playing: Option<Playing>,
    fade: Option<Fade>,
}

impl SlotState {
    fn interrupt(&mut self, program: &Program, signals: &mut Signals) {
        let Some(old) = self.playing.take() else {
            return;
        };
        signals.close(old.token);
        let duration = f64::from(program.source.actions[old.action].fade_out);
        let pose = old.sample(program);
        if duration > 0. && pose.weight > 0. {
            self.fade = Some(Fade {
                pose,
                elapsed: 0.,
                duration,
            });
        }
    }

    fn fade(&mut self, dt: f32, samples: &mut Vec<Sample>) {
        let Some(fade) = &mut self.fade else { return };
        fade.elapsed += f64::from(dt);
        if fade.elapsed >= fade.duration {
            self.fade = None;
        } else {
            let mut sample = fade.pose;
            sample.weight *= (1. - fade.elapsed / fade.duration) as f32;
            samples.push(sample);
        }
    }
}

#[derive(Clone, Debug)]
pub struct Timeline {
    slots: Vec<SlotState>,
    pub(super) last_token: u64,
    base: Option<usize>,
    signals: Signals,
}

impl Timeline {
    pub fn new(program: &Program) -> Self {
        Self {
            slots: vec![SlotState::default(); program.source.slots.len()],
            last_token: 0,
            base: None,
            signals: Signals::default(),
        }
    }

    /// A higher priority forces a same-slot interruption. A cancel window
    /// admits lower priorities and lifts explicit blocks on other slots.
    /// Without windows, equal-priority peers may restart their own slot.
    pub fn play(&mut self, program: &Program, name: &str) -> Result<u64> {
        let &index = program
            .actions
            .names
            .get(name)
            .ok_or_else(|| Error(format!("unknown action '{name}'")))?;
        let next = &program.actions.bindings[index];
        let priority = program.source.actions[index].priority;
        let conflicts = |old: Playing| {
            let binding = &program.actions.bindings[old.action];
            binding.slot == next.slot
                || binding.blocks.contains(&next.slot)
                || next.blocks.contains(&binding.slot)
        };
        // Validate every occupied slot before retiring any token.
        for old in self
            .slots
            .iter()
            .filter_map(|s| s.playing)
            .filter(|p| conflicts(*p))
        {
            let active = &program.source.actions[old.action];
            let blocked = program.actions.bindings[old.action]
                .blocks
                .contains(&next.slot);
            let outranks = priority > active.priority
                || (priority == active.priority && active.cancel.is_empty());
            if (blocked || !outranks) && !old.in_window(program) {
                return Err(Error(format!(
                    "action '{name}' blocked by '{}'",
                    active.name
                )));
            }
        }
        // Zero is reserved for the state machine's event leader.
        let token = self
            .last_token
            .checked_add(1)
            .ok_or_else(|| Error("animation token space exhausted".into()))?;
        for slot in &mut self.slots {
            if slot.playing.is_some_and(conflicts) {
                slot.interrupt(program, &mut self.signals);
            }
        }
        let clip = &program.source.clips[next.clip];
        self.slots[next.slot].playing = Some(Playing {
            action: index,
            token,
            time: if clip.speed < 0. { duration(clip) } else { 0. },
            age: 0.,
            entered: true,
        });
        self.last_token = token;
        Ok(token)
    }

    /// The token owner can explicitly stop playback independently of the
    /// windows used to arbitrate competing play requests.
    pub fn cancel(&mut self, program: &Program, token: u64) -> bool {
        let Some(slot) = self
            .slots
            .iter_mut()
            .find(|s| s.playing.is_some_and(|p| p.token == token))
        else {
            return false;
        };
        slot.interrupt(program, &mut self.signals);
        true
    }

    /// Seek within the current cycle. The skipped interval contributes neither
    /// motion nor points. A point exactly at the new entrance is eligible once.
    pub fn jump(&mut self, program: &Program, token: u64, section: &str) -> Result<()> {
        let playing = self
            .slots
            .iter_mut()
            .filter_map(|s| s.playing.as_mut())
            .find(|p| p.token == token)
            .ok_or_else(|| Error(format!("inactive animation token {token}")))?;
        let action = &program.source.actions[playing.action];
        let target = action
            .sections
            .iter()
            .find(|s| s.name == section)
            .ok_or_else(|| Error(format!("unknown section '{section}' of '{}'", action.name)))?;
        let clip = &program.source.clips[program.actions.bindings[playing.action].clip];
        let (cycle, _) = split(clip, playing.time, clip.speed < 0.);
        let time = cycle as f64 * duration(clip) + f64::from(target.time);
        if playing.time != time {
            self.signals.seek(token, clip, time);
            playing.time = time;
            playing.entered = true;
        }
        Ok(())
    }

    /// Append to the machine's samples and to this step's events. A paused
    /// evaluation reads poses without consuming entries or pending exits.
    pub fn step(
        &mut self,
        program: &Program,
        dt: f32,
        base: Option<Travel>,
        samples: &mut Vec<Sample>,
        events: &mut Vec<Event>,
    ) -> Result<Option<Travel>> {
        ensure(dt.is_finite() && dt >= 0., "invalid animation step")?;
        let start = events.len();
        let mut motion = None;
        let mut priority = i32::MIN;
        if dt > 0. {
            // Catch invalid intervals before modifying any timeline state.
            for travel in base.into_iter().chain(
                self.slots
                    .iter()
                    .filter_map(|s| s.playing.map(|p| p.travel(program, dt))),
            ) {
                travel.validate(program)?;
            }
        }
        self.signals.markers.clear();
        if dt > 0. {
            let leader = base.map(|b| b.clip);
            let changed = self.base != leader;
            if changed || base.is_some_and(|b| b.entered) {
                self.signals.close(0);
            }
            self.base = leader;
            events.append(&mut self.signals.pending);
            if let Some(travel) = base {
                let clip = &program.source.clips[travel.clip];
                self.signals.scan(program, travel, 0, changed, dt, events);
                if has_motion(clip) && travel.from != travel.to {
                    motion = Some(travel);
                }
            }
        }

        for slot in &mut self.slots {
            slot.fade(dt, samples);
            let Some(playing) = &mut slot.playing else {
                continue;
            };
            let travel = playing.travel(program, dt);
            let clip = &program.source.clips[travel.clip];
            if dt > 0. && clip.speed != 0. {
                self.signals
                    .scan(program, travel, playing.token, false, dt, events);
                playing.time = travel.to;
                playing.age += f64::from(dt);
                playing.entered = false;

                // Higher priority owns motion. Equal priorities resolve in
                // favour of the upper slot. A pose-only layer cannot steal it.
                let rank = program.source.actions[playing.action].priority;
                if has_motion(clip) && travel.from != travel.to && rank >= priority {
                    motion = Some(travel);
                    priority = rank;
                }
                let terminal = if clip.speed < 0. { 0. } else { duration(clip) };
                if !clip.looping && playing.time == terminal {
                    // The terminal interval, including its last event and root
                    // displacement, has already been consumed.
                    slot.playing = None;
                    continue;
                }
            }
            samples.push(playing.sample(program));
        }
        // Stable ties preserve cancellation before entry, then base and slot order.
        events[start..].sort_by(|a, b| a.offset.total_cmp(&b.offset));
        self.signals
            .markers
            .sort_by(|a, b| a.offset.total_cmp(&b.offset));
        Ok(motion)
    }

    pub fn snapshot(&self, program: &Program) -> serde_json::Value {
        let active: Vec<_> = self
            .slots
            .iter()
            .filter_map(|s| s.playing)
            .map(|playing| {
                let binding = &program.actions.bindings[playing.action];
                let action = &program.source.actions[playing.action];
                let clip = &program.source.clips[binding.clip];
                let (cycle, time) = split(clip, playing.time, clip.speed < 0.);
                let sample = playing.sample(program);
                let section = binding
                    .sections
                    .iter()
                    .rev()
                    .map(|&i| &action.sections[i])
                    .find(|s| f64::from(s.time) <= time);
                json!({
                    "name": action.name, "token": playing.token, "priority": action.priority,
                    "slot": action.slot, "clip": action.clip, "cycle": cycle, "time": time,
                    "source_time": sample.time, "weight": sample.weight,
                    "section": section.map(|s| &s.name), "cancel_window": playing.in_window(program)
                })
            })
            .collect();
        let markers: Vec<_> = self
            .signals
            .markers
            .iter()
            .map(|m| {
                json!({
                    "name": program.source.clips[m.clip].markers[m.marker].name,
                    "clip": m.clip, "marker": m.marker, "cycle": m.cycle,
                    "offset": m.offset, "token": m.token
                })
            })
            .collect();
        json!({ "active": active, "windows": self.signals.open, "markers": markers })
    }
}

fn has_motion(clip: &Clip) -> bool {
    !clip.motion.is_empty() || clip.motion_bone.is_some()
}
