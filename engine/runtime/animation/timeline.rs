//! Action slots are evaluated bottom to top. Gameplay ownership ends at the
//! interruption, even if the outgoing pose remains visible during a fade.

mod compile;
mod events;
mod playback;
#[cfg(test)]
mod tests;
mod warp;

use super::graph::Program;
use super::schema::{Action, Clip, Edge, Event, GraphSource, Motion, Sample};
use crate::foundation::{Error, Result, ensure};
pub use compile::{ActionPlan, compile_actions};
use events::{Signals, Sweep};
use playback::{Playing, SlotState};
use serde_json::json;
use smallvec::SmallVec;
use warp::{WarpState, Window};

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
fn split(clip: &Clip, time: f64, looping: bool, reverse: bool) -> (i64, f64) {
    if !looping {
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

#[derive(Clone, Debug)]
pub struct Timeline {
    slots: Vec<SlotState>,
    pub(super) last_token: u64,
    base: Option<usize>,
    signals: Signals,
    // Event-time sampling clones the timeline. Keep ordinary strides and
    // two-part handoffs inline while allowing any number of segments.
    motion: SmallVec<[Travel; 2]>,
    warps: WarpState,
}

impl Timeline {
    pub fn new(program: &Program) -> Self {
        Self {
            slots: vec![SlotState::default(); program.source.slots.len()],
            last_token: 0,
            base: None,
            signals: Signals::default(),
            motion: SmallVec::new(),
            warps: WarpState::default(),
        }
    }

    /// A higher priority forces a same-slot interruption. A cancel window
    /// admits lower priorities and lifts explicit blocks on other slots.
    /// Without windows, equal-priority peers may restart their own slot.
    pub fn play(&mut self, program: &Program, name: &str) -> Result<u64> {
        self.play_with_target(program, name, None)
    }

    pub(super) fn play_with_target(
        &mut self,
        program: &Program,
        name: &str,
        target: Option<(Motion, f32, f32)>,
    ) -> Result<u64> {
        let &index = program
            .actions
            .names
            .get(name)
            .ok_or_else(|| Error(format!("unknown action '{name}'")))?;
        let next = &program.actions.bindings[index];
        // An invalid targeting request must not consume a token, interrupt a
        // slot, or queue exits from its active windows.
        let window = target
            .map(|(goal, start, end)| {
                ensure(
                    next.segments.is_empty(),
                    "warping requires a single-clip action",
                )?;
                Window::new(&program.source.clips[next.clip], goal, start, end)
            })
            .transpose()?;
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
                || (priority == active.priority && old.windows(program).is_empty());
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
            if let Some(old) = slot.playing
                && conflicts(old)
            {
                self.warps.release(old.token);
                slot.interrupt(program, &mut self.signals);
            }
        }
        self.slots[next.slot].playing = Some(Playing::new(program, index, token));
        if let Some(window) = window {
            self.warps.start(token, window);
        }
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
        self.warps.release(token);
        slot.interrupt(program, &mut self.signals);
        true
    }

    /// Seek to a named segment or first-clip section. The skipped interval contributes neither
    /// motion nor points. A point exactly at the new entrance is eligible once.
    pub fn jump(&mut self, program: &Program, token: u64, section: &str) -> Result<()> {
        let playing = self
            .slots
            .iter_mut()
            .filter_map(|s| s.playing.as_mut())
            .find(|p| p.token == token)
            .ok_or_else(|| Error(format!("inactive animation token {token}")))?;
        playing.jump(program, section, &mut self.signals)?;
        playing.jumps = playing.jumps.wrapping_add(1);
        self.warps.release(token);
        Ok(())
    }

    /// A restart, segment boundary or explicit seek only affects the visual
    /// transitions that consume this slot. Natural looping stays continuous.
    pub(super) fn pose_identity(&self, slot: usize) -> Option<(u64, usize, u32)> {
        self.slots[slot]
            .playing
            .map(|p| (p.token, p.segment, p.jumps))
    }

    /// All winning motion intervals in playback order for the last step.
    pub fn motion_spans(&self) -> &[Travel] {
        &self.motion
    }

    pub(super) fn warped_span(&self, program: &Program) -> Option<(usize, Motion)> {
        self.warps.delta(program, &self.motion)
    }

    /// Append to the machine's samples and to this step's events. A paused
    /// evaluation reads poses without consuming entries or pending exits.
    /// The return value is the first winning interval for single-clip callers.
    /// Use motion_spans to compose all intervals when the step crosses a cut.
    pub fn step(
        &mut self,
        program: &Program,
        dt: f32,
        base: Option<Travel>,
        samples: &mut Vec<Sample>,
        events: &mut Vec<Event>,
    ) -> Result<Option<Travel>> {
        ensure(dt.is_finite() && dt >= 0., "invalid animation step")?;
        let dt = f64::from(dt);
        let start = events.len();
        if dt > 0. {
            // Catch invalid intervals before modifying any timeline state.
            for travel in base.into_iter().chain(
                self.slots
                    .iter()
                    .filter_map(|s| s.playing.as_ref().map(|p| p.travel(program, dt))),
            ) {
                travel.validate(program)?;
            }
        }
        self.signals.markers.clear();
        self.motion.clear();
        self.warps.begin_step();
        if dt > 0. {
            let leader = base.map(|b| b.clip);
            let changed = self.base != leader;
            if changed || base.is_some_and(|b| b.entered) {
                self.signals.close(0);
            }
            self.base = leader;
            events.append(&mut self.signals.pending);
            let base_motion = base.and_then(|travel| {
                let clip = &program.source.clips[travel.clip];
                // The base cursor can reach its clamped endpoint before dt.
                let seconds = if !clip.looping
                    && clip.speed != 0.
                    && (travel.to == duration(clip) || travel.to == 0.)
                {
                    dt.min((travel.to - travel.from).abs() / f64::from(clip.speed.abs()))
                } else {
                    dt
                };
                self.signals.scan(
                    program,
                    travel,
                    0,
                    changed,
                    Sweep {
                        offset: 0.,
                        seconds,
                        looping: clip.looping,
                    },
                    events,
                );
                (has_motion(clip) && travel.from != travel.to).then_some((travel, seconds))
            });
            self.advance_slots(program, dt, base_motion, events);
        }
        for slot in &mut self.slots {
            slot.sample(program, dt, samples);
        }
        // Stable ties preserve cancellation before entry, then base and slot order.
        events[start..].sort_by(|a, b| a.offset.total_cmp(&b.offset));
        self.signals
            .markers
            .sort_by(|a, b| a.offset.total_cmp(&b.offset));
        Ok(self.motion.first().copied())
    }

    fn advance_slots(
        &mut self,
        program: &Program,
        dt: f64,
        base: Option<(Travel, f64)>,
        events: &mut Vec<Event>,
    ) {
        let mut offset = 0.;
        let mut owner = None;
        loop {
            // A motion owner can change only at a segment boundary. Advance
            // all slots to the nearest one, then re-evaluate ownership.
            let seconds = self
                .slots
                .iter()
                .filter_map(|s| s.playing.as_ref())
                .map(|p| p.remaining(program))
                .fold(dt - offset, f64::min);
            let end = if seconds == dt - offset {
                dt
            } else {
                (offset + seconds).min(dt)
            };
            let mut winner = base
                .and_then(|(travel, total)| travel.slice(total, offset, end))
                .map(|t| (0, t));
            let mut priority = i32::MIN;
            let mut entered_next = false;
            for slot in &mut self.slots {
                let Some(playing) = &mut slot.playing else {
                    continue;
                };
                let (travel, finished) =
                    playing.advance(program, offset, seconds, &mut self.signals, events);
                let clip = &program.source.clips[travel.clip];
                // Equal priorities resolve in favour of the upper slot.
                let rank = program.source.actions[playing.action].priority;
                if has_motion(clip) && travel.from != travel.to && rank >= priority {
                    winner = Some((playing.token, travel));
                    priority = rank;
                }
                if finished {
                    if playing.next(program) {
                        entered_next = true;
                    } else {
                        slot.playing = None;
                    }
                }
            }
            if let Some((token, travel)) = winner {
                // Other slots' cuts must not fragment a continuous stride.
                if owner == Some(token)
                    && !travel.entered
                    && let Some(last) = self.motion.last_mut()
                    && last.clip == travel.clip
                    && last.to == travel.from
                {
                    last.to = travel.to;
                } else {
                    self.motion.push(travel);
                }
                self.warps.record(token, travel, self.motion.len() - 1);
                owner = Some(token);
            } else {
                owner = None;
            }
            // If a cut falls exactly on dt, sweep the new origin at zero
            // width now. Its entry events belong to this tick only.
            offset = end;
            if offset >= dt && !entered_next {
                break;
            }
        }
    }

    pub fn snapshot(&self, program: &Program) -> serde_json::Value {
        let active: Vec<_> = self
            .slots
            .iter()
            .filter_map(|s| s.playing)
            .map(|playing| {
                let binding = &program.actions.bindings[playing.action];
                let action = &program.source.actions[playing.action];
                let (cycle, time) = playing.position(program);
                let sample = playing.sample(program);
                let segment = if playing.segment == 0 {
                    &action.clip
                } else {
                    &action.segments[playing.segment - 1].name
                };
                let section = binding
                    .sections
                    .iter()
                    .rev()
                    .map(|&i| &action.sections[i])
                    .find(|s| playing.segment == 0 && f64::from(s.time) <= time);
                json!({
                    "name": action.name, "token": playing.token, "priority": action.priority,
                    "slot": action.slot, "clip": program.source.clips[sample.clip].name,
                    "segment": segment, "segment_index": playing.segment, "segment_time": time,
                    "cycle": cycle, "time": time,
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

impl Travel {
    /// Restrict base motion to the wall-clock interval the action slots left free.
    fn slice(self, total: f64, start: f64, end: f64) -> Option<Self> {
        if start >= total || start >= end {
            return None;
        }
        let at = |s: f64| {
            if s >= total {
                self.to
            } else {
                self.from + (self.to - self.from) * (s / total)
            }
        };
        Some(Self {
            clip: self.clip,
            from: at(start),
            to: at(end),
            entered: self.entered && start == 0.,
        })
    }
}

fn has_motion(clip: &Clip) -> bool {
    !clip.motion.is_empty() || clip.motion_bone.is_some()
}
