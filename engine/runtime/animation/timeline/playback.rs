//! One token and action clock span the whole sequence. Only the clip cursor,
//! cancel windows and local transition change when a segment is entered.
use super::{
    Clip, Event, Program, Sample, Signals, SlotLayer, Travel, duration,
    events::{self, Sweep},
    split,
};
use crate::foundation::{Error, Result};
use smallvec::SmallVec;

fn entrance(clip: &Clip) -> f64 {
    if clip.speed < 0. { duration(clip) } else { 0. }
}

#[derive(Clone, Copy, Debug)]
struct Blend {
    from: Sample,
    started: f64,
    seconds: f64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Playing {
    pub action: usize,
    pub token: u64,
    pub segment: usize,
    pub jumps: u32,
    pub rate: f32,
    pub time: f64,
    age: f64,
    entered: bool,
    blend: Option<Blend>,
}

impl Playing {
    pub fn new(program: &Program, action: usize, token: u64, rate: f32) -> Self {
        let clip = &program.source.clips[program.actions.bindings[action].clip];
        Self {
            action,
            token,
            segment: 0,
            jumps: 0,
            rate,
            time: entrance(clip),
            age: 0.,
            entered: true,
            blend: None,
        }
    }

    fn clip(&self, program: &Program) -> usize {
        program.actions.bindings[self.action].clip_at(self.segment)
    }

    fn effective_speed(&self, clip: &Clip) -> f64 {
        f64::from(clip.speed) * f64::from(self.rate)
    }

    pub fn looping(&self, program: &Program) -> bool {
        let binding = &program.actions.bindings[self.action];
        if self.segment == 0 {
            binding.segments.is_empty() && program.source.clips[binding.clip].looping
        } else {
            binding.segments[self.segment - 1].looping
        }
    }

    pub fn position(&self, program: &Program) -> (i64, f64) {
        let clip = &program.source.clips[self.clip(program)];
        split(clip, self.time, self.looping(program), clip.speed < 0.)
    }

    pub fn windows<'a>(&self, program: &'a Program) -> &'a [[f32; 2]] {
        let action = &program.source.actions[self.action];
        if self.segment == 0 {
            &action.cancel
        } else {
            &action.segments[self.segment - 1].cancel
        }
    }

    pub fn in_window(&self, program: &Program) -> bool {
        let clip = &program.source.clips[self.clip(program)];
        let (_, time) = self.position(program);
        self.windows(program)
            .iter()
            .any(|&[start, end]| events::contains(time, start, end, clip.speed < 0.))
    }

    /// Wall seconds until a segment handoff or natural completion.
    pub fn remaining(&self, program: &Program) -> f64 {
        let clip = &program.source.clips[self.clip(program)];
        if self.looping(program) || clip.speed == 0. {
            return f64::INFINITY;
        }
        let left = if clip.speed < 0. {
            self.time
        } else {
            duration(clip) - self.time
        };
        left / (f64::from(clip.speed.abs()) * f64::from(self.rate))
    }

    pub fn travel(&self, program: &Program, seconds: f64) -> Travel {
        let clip = self.clip(program);
        let def = &program.source.clips[clip];
        let to = self.time + seconds * self.effective_speed(def);
        let to = if self.looping(program) {
            to
        } else if seconds >= self.remaining(program) {
            // Snap the endpoint rather than leaving a fractional tick behind.
            if def.speed < 0. { 0. } else { duration(def) }
        } else {
            to.clamp(0., duration(def))
        };
        Travel {
            clip,
            from: self.time,
            to,
            entered: self.entered,
        }
    }

    pub fn advance(
        &mut self,
        program: &Program,
        offset: f64,
        seconds: f64,
        signals: &mut Signals,
        events: &mut Vec<Event>,
    ) -> (Travel, bool) {
        let travel = self.travel(program, seconds);
        let clip = &program.source.clips[travel.clip];
        let looping = self.looping(program);
        if clip.speed == 0. {
            return (travel, false);
        }
        signals.scan(
            program,
            travel,
            self.token,
            false,
            Sweep {
                offset,
                seconds,
                looping,
            },
            events,
        );
        self.time = travel.to;
        self.age += seconds;
        self.entered = false;
        let terminal = if clip.speed < 0. { 0. } else { duration(clip) };
        (travel, !looping && self.time == terminal)
    }

    fn enter(&mut self, program: &Program, index: usize, time: f64) {
        let seconds = if index == 0 {
            0.
        } else {
            f64::from(program.source.actions[self.action].segments[index - 1].blend)
        };
        // Freeze the outgoing pose. A direct start via play + jump has no
        // outgoing pose and must not expose the skipped clip in a preview.
        self.blend = (seconds > 0. && self.age > 0.).then(|| Blend {
            from: self.sample(program),
            started: self.age,
            seconds,
        });
        self.segment = index;
        self.time = time;
        self.entered = true;
    }

    pub fn next(&mut self, program: &Program, signals: &mut Signals) -> bool {
        let binding = &program.actions.bindings[self.action];
        let Some(next_index) = binding.next_of(self.segment) else {
            return false;
        };
        signals.close(self.token);
        if next_index == self.segment {
            self.jumps = self.jumps.wrapping_add(1);
        }
        let clip = &program.source.clips[binding.clip_at(next_index)];
        self.enter(program, next_index, entrance(clip));
        true
    }

    pub fn jump(&mut self, program: &Program, name: &str, signals: &mut Signals) -> Result<()> {
        let action = &program.source.actions[self.action];
        let binding = &program.actions.bindings[self.action];
        let section_target = action
            .sections
            .iter()
            .find(|s| s.name == name)
            .map(|s| (0_usize, s.time))
            .or_else(|| {
                action.segments.iter().enumerate().find_map(|(i, seg)| {
                    seg.sections
                        .iter()
                        .find(|s| s.name == name)
                        .map(|s| (i + 1, s.time))
                })
            });
        let (index, time) = if let Some((seg_idx, sec_time)) = section_target {
            let cycle = if self.segment == seg_idx {
                self.position(program).0
            } else {
                0
            };
            let clip_dur = duration(&program.source.clips[binding.clip_at(seg_idx)]);
            (seg_idx, cycle as f64 * clip_dur + f64::from(sec_time))
        } else {
            let index = if !action.segments.is_empty() && name == action.clip {
                0
            } else {
                action
                    .segments
                    .iter()
                    .position(|s| s.name == name)
                    .map(|i| i + 1)
                    .ok_or_else(|| {
                        Error(format!(
                            "unknown section or segment '{name}' of '{}'",
                            action.name
                        ))
                    })?
            };
            (
                index,
                entrance(&program.source.clips[binding.clip_at(index)]),
            )
        };
        if index != self.segment {
            // Even when two segments reuse a clip they own distinct windows.
            signals.close(self.token);
            self.enter(program, index, time);
        } else if self.time != time {
            let seconds = if index == 0 {
                0.
            } else {
                f64::from(action.segments[index - 1].blend)
            };
            if seconds > 0. && self.age > 0. {
                self.blend = Some(Blend {
                    from: self.sample(program),
                    started: self.age,
                    seconds,
                });
            }
            let clip = &program.source.clips[self.clip(program)];
            signals.seek(self.token, clip, time, self.looping(program));
            self.entered = true;
            self.time = time;
        }
        Ok(())
    }

    pub fn sample(&self, program: &Program) -> Sample {
        let action = &program.source.actions[self.action];
        let binding = &program.actions.bindings[self.action];
        let clip = binding.clip_at(self.segment);
        let def = &program.source.clips[clip];
        let (_, time) = self.position(program);
        let mut weight = 1.0_f64;
        if action.fade_in > 0. {
            weight = weight.min(self.age / f64::from(action.fade_in));
        }
        if action.fade_out > 0. {
            let rate = f64::from(self.rate);
            let tail = if self.segment == 0 {
                binding.segments.first().map_or(0., |next| next.remaining)
            } else {
                let seg = &binding.segments[self.segment - 1];
                if seg.remaining.is_infinite() {
                    f64::INFINITY
                } else {
                    match seg.next {
                        None => 0.,
                        Some(0) => {
                            let c0 = &program.source.clips[binding.clip];
                            duration(c0) / f64::from(c0.speed.abs())
                                + binding.segments.first().map_or(0., |next| next.remaining)
                        }
                        Some(k) => binding.segments[k - 1].remaining,
                    }
                }
            };
            let total_remaining = self.remaining(program) + tail / rate;
            weight = weight.min(total_remaining / f64::from(action.fade_out));
        }
        Sample {
            clip,
            slot: Some(binding.slot),
            time: (def.start + time as f32).min(def.end),
            weight: weight as f32,
        }
    }

    fn pose(&self, program: &Program) -> Pose {
        let slot = program.actions.bindings[self.action].slot;
        let previous = self.blend.and_then(|blend| {
            let progress = ((self.age - blend.started) / blend.seconds).max(0.) as f32;
            (progress < 1.).then_some((blend.from, progress))
        });
        Pose {
            current: self.sample(program),
            previous,
            additive: program.source.slots[slot].additive,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Pose {
    current: Sample,
    previous: Option<(Sample, f32)>,
    additive: bool,
}

impl Pose {
    fn append(
        self,
        slot: usize,
        gain: f32,
        samples: &mut Vec<Sample>,
        layers: &mut SmallVec<[SlotLayer; 4]>,
    ) {
        let mut current = self.current;
        current.weight *= gain;
        if current.weight > 0. {
            layers.push(SlotLayer {
                slot,
                current,
                previous: self.previous.map(|(mut prev, progress)| {
                    prev.weight = current.weight * (1. - progress);
                    (prev, progress)
                }),
                additive: self.additive,
            });
        }
        if let Some((mut previous, progress)) = self.previous {
            previous.weight = current.weight * (1. - progress);
            current.weight *= progress;
            // Player applies normal overlays successively for unmasked/curve paths.
            // Masked poses evaluate via `SlotLayer` to avoid 0 < mask < 1 distortion.
            if !self.additive && current.weight < 1. {
                previous.weight /= 1. - current.weight;
            }
            if previous.weight > 0. {
                samples.push(previous);
            }
        }
        samples.push(current);
    }
}

#[derive(Clone, Copy, Debug)]
struct Fade {
    pose: Pose,
    elapsed: f64,
    duration: f64,
}

#[derive(Clone, Debug, Default)]
pub(super) struct SlotState {
    pub playing: Option<Playing>,
    fade: Option<Fade>,
}

impl SlotState {
    pub fn interrupt(&mut self, program: &Program, signals: &mut Signals) {
        let Some(old) = self.playing.take() else {
            return;
        };
        signals.close(old.token);
        let duration = f64::from(program.source.actions[old.action].fade_out);
        if duration > 0. {
            let pose = old.pose(program);
            if pose.current.weight <= 0. {
                return;
            }
            self.fade = Some(Fade {
                pose,
                elapsed: 0.,
                duration,
            });
        }
    }

    pub fn sample(
        &mut self,
        slot: usize,
        program: &Program,
        dt: f64,
        samples: &mut Vec<Sample>,
        layers: &mut SmallVec<[SlotLayer; 4]>,
    ) {
        if let Some(fade) = &mut self.fade {
            fade.elapsed += dt;
            if fade.elapsed >= fade.duration {
                self.fade = None;
            } else {
                fade.pose.append(
                    slot,
                    (1. - fade.elapsed / fade.duration) as f32,
                    samples,
                    layers,
                );
            }
        }
        if let Some(active) = &self.playing {
            active.pose(program).append(slot, 1., samples, layers);
        }
    }
}
