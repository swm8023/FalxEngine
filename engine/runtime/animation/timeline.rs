//! Action slots are evaluated bottom to top. Gameplay ownership ends at the
//! interruption, even if the outgoing pose remains visible during a fade.

mod compile;
mod events;
mod playback;
#[cfg(test)]
mod tests;
mod warp;

use super::graph::Program;
use super::motion::sample_motion_keys;
use super::schema::{Action, Clip, Edge, Event, GraphSource, Motion, RootMotionBlend, Sample};
use crate::foundation::{Error, Result, ensure};
pub use compile::{ActionPlan, compile_actions};
use events::{Signals, Sweep};
use playback::{Playing, SlotState};
use serde_json::json;
use smallvec::SmallVec;
use std::ops::Range;
use warp::WarpState;
pub(crate) use warp::Window;

/// Source seconds relative to clip.start, unwrapped across loops. An entry may
/// include the origin. All subsequent steps exclude their origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Travel {
    pub clip: usize,
    pub from: f64,
    pub to: f64,
    pub entered: bool,
}

/// Exact slot overlay layer produced by the last `Timeline::step`.
///
/// When `previous` is `Some((prev, progress))` on a non-additive slot, evaluate
/// `slot_pose = lerp(prev, current, progress)` unmasked, then blend `slot_pose`
/// over the base pose with `current.weight` and the slot's bone mask. This
/// eliminates the `0 < mask < 1` weight distortion of scalar sequential compensation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SlotLayer {
    pub slot: usize,
    /// Active pose sample whose `weight` is the layer's true total opacity in `(0, 1]`.
    pub current: Sample,
    /// Outgoing segment pose `(sample, progress)` with `progress` in `[0, 1)`.
    pub previous: Option<(Sample, f32)>,
    pub additive: bool,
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

#[derive(Clone, Copy)]
struct BaseWeighted {
    travel: Travel,
    total: f64,
    weight: f32,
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
    weighted_motion: SmallVec<[(Travel, f32); 4]>,
    weighted_groups: SmallVec<[Range<usize>; 2]>,
    layers: SmallVec<[SlotLayer; 4]>,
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
            weighted_motion: SmallVec::new(),
            weighted_groups: SmallVec::new(),
            layers: SmallVec::new(),
            warps: WarpState::default(),
        }
    }

    /// A higher priority forces a same-slot interruption. A cancel window
    /// admits lower priorities and lifts explicit blocks on other slots.
    /// Without windows, equal-priority peers may restart their own slot.
    pub fn play(&mut self, program: &Program, name: &str) -> Result<u64> {
        self.play_with_rate(program, name, 1.)
    }

    /// Start an action with a per-play clip playback rate multiplier (`rate > 0`).
    pub fn play_with_rate(&mut self, program: &Program, name: &str, rate: f32) -> Result<u64> {
        self.play_with_windows(program, name, rate, Vec::new())
    }

    /// Start an action with a single 3D XYZ+Yaw warp window on segment 0.
    pub fn play_warped(
        &mut self,
        program: &Program,
        name: &str,
        target: Motion,
        start: f32,
        end: f32,
    ) -> Result<u64> {
        self.play_with_target(program, name, Some((target, start, end)))
    }

    /// Start an action with multiple sorted, non-overlapping warp windows on segment 0.
    pub fn play_warped_windows(
        &mut self,
        program: &Program,
        name: &str,
        windows: &[(Motion, f32, f32)],
    ) -> Result<u64> {
        ensure(!windows.is_empty(), "at least one warp window is required")?;
        let &index = program
            .actions
            .names
            .get(name)
            .ok_or_else(|| Error(format!("unknown action '{name}'")))?;
        let binding = &program.actions.bindings[index];
        let clip = &program.source.clips[binding.clip];
        let looping = binding.segments.is_empty() && clip.looping;
        let mut built = Vec::with_capacity(windows.len());
        for &(goal, start, end) in windows {
            built.push(Window::new_for_segment(
                clip, 0, looping, 1., goal, start, end,
            )?);
        }
        self.play_with_windows(program, name, 1., built)
    }

    pub(super) fn play_with_target(
        &mut self,
        program: &Program,
        name: &str,
        target: Option<(Motion, f32, f32)>,
    ) -> Result<u64> {
        let windows = if let Some((goal, start, end)) = target {
            let &index = program
                .actions
                .names
                .get(name)
                .ok_or_else(|| Error(format!("unknown action '{name}'")))?;
            let binding = &program.actions.bindings[index];
            let clip = &program.source.clips[binding.clip];
            let looping = binding.segments.is_empty() && clip.looping;
            vec![Window::new_for_segment(
                clip, 0, looping, 1., goal, start, end,
            )?]
        } else {
            Vec::new()
        };
        self.play_with_windows(program, name, 1., windows)
    }

    pub(crate) fn play_with_windows(
        &mut self,
        program: &Program,
        name: &str,
        rate: f32,
        windows: Vec<Window>,
    ) -> Result<u64> {
        ensure(
            rate.is_finite() && rate > 0.,
            "animation playback rate must be finite and positive",
        )?;
        let &index = program
            .actions
            .names
            .get(name)
            .ok_or_else(|| Error(format!("unknown action '{name}'")))?;
        let next = &program.actions.bindings[index];
        // Validate every window before consuming a token or interrupting any slot.
        let mut windows: SmallVec<[Window; 2]> = windows.into_iter().collect();
        for w in &windows {
            ensure(
                w.segment() <= next.segments.len(),
                "warp window segment index out of bounds",
            )?;
        }
        WarpState::chain_windows(&mut windows)?;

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
        self.slots[next.slot].playing = Some(Playing::new(program, index, token, rate));
        if !windows.is_empty() {
            self.warps.start(token, windows)?;
        }
        self.last_token = token;
        Ok(token)
    }

    pub(crate) fn active_action_indices(&self) -> SmallVec<[usize; 4]> {
        let mut out = SmallVec::new();
        for slot in &self.slots {
            if let Some(p) = slot.playing
                && !out.contains(&p.action)
            {
                out.push(p.action);
            }
        }
        out
    }

    /// Add a sorted, non-overlapping warp window to the active segment of `token`.
    pub fn add_warp_window(
        &mut self,
        program: &Program,
        token: u64,
        target: Motion,
        start: f32,
        end: f32,
    ) -> Result<()> {
        let segment = self
            .slots
            .iter()
            .filter_map(|s| s.playing)
            .find(|p| p.token == token)
            .ok_or_else(|| Error(format!("inactive animation token {token}")))?
            .segment;
        self.add_warp_window_on_segment(program, token, segment, target, start, end)
    }

    /// Add a sorted, non-overlapping warp window for `segment_index` of `token`.
    pub fn add_warp_window_on_segment(
        &mut self,
        program: &Program,
        token: u64,
        segment_index: usize,
        target: Motion,
        start: f32,
        end: f32,
    ) -> Result<()> {
        let playing = self
            .slots
            .iter()
            .filter_map(|s| s.playing)
            .find(|p| p.token == token)
            .ok_or_else(|| Error(format!("inactive animation token {token}")))?;
        let binding = &program.actions.bindings[playing.action];
        ensure(
            segment_index <= binding.segments.len(),
            "warp window segment index out of bounds",
        )?;
        let clip = &program.source.clips[binding.clip_at(segment_index)];
        let looping = if segment_index == 0 {
            binding.segments.is_empty() && clip.looping
        } else {
            binding.segments[segment_index - 1].looping
        };
        let window = Window::new_for_segment(
            clip,
            segment_index,
            looping,
            playing.rate,
            target,
            start,
            end,
        )?;
        self.warps
            .add_window(token, playing.segment, playing.time, window)
    }

    #[allow(dead_code, clippy::too_many_arguments)]
    pub(crate) fn add_warp_window_with_authored(
        &mut self,
        program: &Program,
        token: u64,
        segment_index: usize,
        authored_at_end: Motion,
        target: Motion,
        start: f32,
        end: f32,
    ) -> Result<()> {
        let playing = self
            .slots
            .iter()
            .filter_map(|s| s.playing)
            .find(|p| p.token == token)
            .ok_or_else(|| Error(format!("inactive animation token {token}")))?;
        let binding = &program.actions.bindings[playing.action];
        ensure(
            segment_index <= binding.segments.len(),
            "warp window segment index out of bounds",
        )?;
        let clip = &program.source.clips[binding.clip_at(segment_index)];
        let looping = if segment_index == 0 {
            binding.segments.is_empty() && clip.looping
        } else {
            binding.segments[segment_index - 1].looping
        };
        let window = Window::new_segment_with_authored(
            clip,
            segment_index,
            looping,
            playing.rate,
            authored_at_end,
            target,
            start,
            end,
        )?;
        self.warps
            .add_window(token, playing.segment, playing.time, window)
    }

    /// Return `(clip_index, looping)` for segment 0 of named action `name`.
    pub(crate) fn action_start_info(program: &Program, name: &str) -> Result<(usize, bool)> {
        let &index = program
            .actions
            .names
            .get(name)
            .ok_or_else(|| Error(format!("unknown action '{name}'")))?;
        let binding = &program.actions.bindings[index];
        let clip = &program.source.clips[binding.clip];
        Ok((binding.clip, binding.segments.is_empty() && clip.looping))
    }

    /// Return `(clip_index, segment_index, looping, rate)` for an active `token`
    /// (using its current segment if `segment` is `None`).
    pub(crate) fn token_segment_info(
        &self,
        program: &Program,
        token: u64,
        segment: Option<usize>,
    ) -> Result<Option<(usize, usize, bool, f32)>> {
        let Some(playing) = self
            .slots
            .iter()
            .filter_map(|s| s.playing)
            .find(|p| p.token == token)
        else {
            return Ok(None);
        };
        let binding = &program.actions.bindings[playing.action];
        let seg = segment.unwrap_or(playing.segment);
        ensure(
            seg <= binding.segments.len(),
            "warp window segment index out of bounds",
        )?;
        let clip_index = binding.clip_at(seg);
        let clip = &program.source.clips[clip_index];
        let looping = if seg == 0 {
            binding.segments.is_empty() && clip.looping
        } else {
            binding.segments[seg - 1].looping
        };
        Ok(Some((clip_index, seg, looping, playing.rate)))
    }

    /// Update the active or next warp window's 3D target smoothly without
    /// resetting playback or jumping backwards.
    pub fn update_warp_target(&mut self, token: u64, target: Motion) -> Result<()> {
        let playing = self
            .slots
            .iter()
            .filter_map(|s| s.playing)
            .find(|p| p.token == token)
            .ok_or_else(|| Error(format!("inactive animation token {token}")))?;
        self.warps
            .update_target(token, playing.segment, playing.time, target)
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

    /// Seek to a named segment or any segment's section. The skipped interval contributes
    /// neither motion nor points. A point exactly at the new entrance is eligible once.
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

    /// Exact bottom-to-top overlay layers for `slot` from the last `step()`.
    #[allow(dead_code)]
    pub(crate) fn slot_layers(&self, slot: usize) -> impl Iterator<Item = SlotLayer> + '_ {
        self.layers
            .iter()
            .copied()
            .filter(move |layer| layer.slot == slot)
    }

    /// All exact overlay layers across all slots from the last `step()`.
    #[allow(dead_code)]
    pub(crate) fn all_slot_layers(&self) -> &[SlotLayer] {
        &self.layers
    }

    /// Returns `(previous, current, progress, total_weight)` for the latest
    /// crossfading layer in `slot`, if an intra-segment blend is active.
    pub fn slot_blend_pair(&self, slot: usize) -> Option<(Sample, Sample, f32, f32)> {
        self.layers
            .iter()
            .rev()
            .find(|layer| layer.slot == slot && layer.previous.is_some())
            .and_then(|layer| {
                let (prev, progress) = layer.previous?;
                Some((prev, layer.current, progress, layer.current.weight))
            })
    }

    /// Exact per-bone sequential weights `(w_prev, w_curr)` for blending a
    /// crossfading non-additive slot (`total_weight`, `progress`) over a base pose
    /// at bone mask `mask`, yielding:
    /// `(1 - m*w) * base + m*w*(1 - p) * prev + m*w*p * curr` with zero distortion
    /// for any `mask` in `[0, 1]`.
    pub fn masked_crossfade_weights(total_weight: f32, progress: f32, mask: f32) -> (f32, f32) {
        let w = total_weight.clamp(0., 1.);
        let p = progress.clamp(0., 1.);
        let m = mask.clamp(0., 1.);
        let eff_curr = (m * w * p).clamp(0., 1.);
        let eff_prev = if eff_curr < 1. {
            (m * w * (1. - p) / (1. - eff_curr)).clamp(0., 1.)
        } else {
            0.
        };
        (eff_prev, eff_curr)
    }

    /// All winning motion intervals in playback order for the last step.
    pub fn motion_spans(&self) -> &[Travel] {
        &self.motion
    }

    /// Weighted motion spans from the last step when `root_motion_blend == Weighted`.
    pub fn weighted_motion_spans(&self) -> &[(Travel, f32)] {
        &self.weighted_motion
    }

    /// Sequential sub-interval groups of weighted motion spans for coarse steps
    /// that cross a segment boundary. Each group blends simultaneously, and groups
    /// compose in playback order.
    pub fn weighted_motion_groups(&self) -> impl Iterator<Item = &[(Travel, f32)]> + '_ {
        self.weighted_groups
            .iter()
            .map(|range| &self.weighted_motion[range.clone()])
    }

    #[allow(dead_code)]
    pub(crate) fn has_warped_spans(&self) -> bool {
        self.warps.has_any()
    }

    #[allow(dead_code)]
    pub(crate) fn has_warped_span(&self, span_index: usize) -> bool {
        self.warps.has_span(span_index)
    }

    #[allow(dead_code)]
    pub(crate) fn eval_warped_span(&self, program: &Program, span_index: usize) -> Option<Motion> {
        let clip = &program.source.clips[self.motion.get(span_index)?.clip];
        self.warps
            .eval_span_with(&self.motion, span_index, |t| sample_motion_keys(clip, t))
    }

    #[allow(dead_code)]
    pub(crate) fn eval_warped_span_with(
        &self,
        span_index: usize,
        at: impl FnMut(f32) -> Motion,
    ) -> Option<Motion> {
        self.warps.eval_span_with(&self.motion, span_index, at)
    }

    #[allow(dead_code)]
    pub(crate) fn try_eval_warped_span_with(
        &self,
        span_index: usize,
        at: impl FnMut(f32) -> Result<Motion>,
    ) -> Result<Option<Motion>> {
        self.warps.try_eval_span_with(&self.motion, span_index, at)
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
            if let Some(travel) = base {
                let looping = program
                    .source
                    .clips
                    .get(travel.clip)
                    .is_some_and(|c| c.looping);
                travel.validate(program, looping)?;
            }
            for playing in self.slots.iter().filter_map(|s| s.playing.as_ref()) {
                playing
                    .travel(program, dt)
                    .validate(program, playing.looping(program))?;
            }
        }
        self.signals.begin_step(start);
        self.motion.clear();
        self.weighted_motion.clear();
        self.weighted_groups.clear();
        self.layers.clear();
        self.warps.begin_step();
        if dt > 0. {
            let leader = base.map(|b| b.clip);
            let changed = self.base != leader;
            if changed || base.is_some_and(|b| b.entered) {
                self.signals.close(0);
            }
            self.base = leader;
            events.append(&mut self.signals.pending);
            let mut base_seconds = None;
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
                base_seconds = Some(seconds);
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
            let base_weighted = if program.source.root_motion_blend == RootMotionBlend::Weighted {
                collect_base_weighted(program, dt, base, base_seconds, samples)
            } else {
                SmallVec::new()
            };
            self.advance_slots(program, dt, base_motion, &base_weighted, events);
        }
        for (slot_idx, slot) in self.slots.iter_mut().enumerate() {
            slot.sample(slot_idx, program, dt, samples, &mut self.layers);
        }
        // Stable ties preserve cancellation before entry, then base and slot order.
        events[start..].sort_by(|a, b| a.offset.total_cmp(&b.offset));
        self.signals
            .markers
            .sort_by(|a, b| a.offset.total_cmp(&b.offset));
        Ok(self.motion.first().copied())
    }

    fn push_winning_motion(
        &mut self,
        program: &Program,
        owner: &mut Option<u64>,
        token: u64,
        segment: usize,
        travel: Travel,
        seg_looping: bool,
    ) {
        let clip = &program.source.clips[travel.clip];
        let length = duration(clip);
        let needs_wrap_split = seg_looping
            && !clip.looping
            && (!(0.0..=length).contains(&travel.from) || !(0.0..=length).contains(&travel.to));
        if !needs_wrap_split {
            // Other slots' cuts must not fragment a continuous stride.
            if *owner == Some(token)
                && !travel.entered
                && let Some(last) = self.motion.last_mut()
                && last.clip == travel.clip
                && last.to == travel.from
            {
                last.to = travel.to;
            } else {
                self.motion.push(travel);
            }
            self.warps
                .record(token, segment, travel, self.motion.len() - 1);
            *owner = Some(token);
            return;
        }
        // Segment loops a clip whose asset is marked non-looping: split at cycle seams
        // into in-range intervals so motion_delta / extract_motion wrap accurately.
        let mut first = true;
        if travel.to > travel.from {
            let mut cur = travel.from;
            while cur < travel.to {
                let cycle = cur.div_euclid(length);
                let local_from = cur - cycle * length;
                let seg_end = travel.to.min((cycle + 1.) * length);
                let local_to = (seg_end - cycle * length).min(length);
                if local_to > local_from {
                    let piece = Travel {
                        clip: travel.clip,
                        from: local_from,
                        to: local_to,
                        entered: first && travel.entered,
                    };
                    self.motion.push(piece);
                    self.warps
                        .record(token, segment, piece, self.motion.len() - 1);
                    first = false;
                }
                cur = seg_end;
            }
        } else {
            let mut cur = travel.from;
            while cur > travel.to {
                let (cycle_i, local_from) = split(clip, cur, true, true);
                let cycle_start = cycle_i as f64 * length;
                let seg_end = travel.to.max(cycle_start);
                let local_to = (seg_end - cycle_start).max(0.);
                if local_from > local_to {
                    let piece = Travel {
                        clip: travel.clip,
                        from: local_from,
                        to: local_to,
                        entered: first && travel.entered,
                    };
                    self.motion.push(piece);
                    self.warps
                        .record(token, segment, piece, self.motion.len() - 1);
                    first = false;
                }
                cur = seg_end;
            }
        }
        *owner = Some(token);
    }

    fn push_weighted_group(&mut self, group: &[(Travel, f32)]) {
        if group.is_empty() {
            return;
        }
        if let Some(last_range) = self.weighted_groups.last().cloned()
            && last_range.len() == group.len()
        {
            let prev = &self.weighted_motion[last_range.clone()];
            let can_coalesce = prev.iter().zip(group).all(|((a, wa), (b, wb))| {
                a.clip == b.clip && !b.entered && a.to == b.from && (wa - wb).abs() <= 1e-6
            });
            if can_coalesce {
                for ((a, _), (b, _)) in self.weighted_motion[last_range].iter_mut().zip(group) {
                    a.to = b.to;
                }
                return;
            }
        }
        let start = self.weighted_motion.len();
        self.weighted_motion.extend_from_slice(group);
        self.weighted_groups.push(start..self.weighted_motion.len());
    }

    fn advance_slots(
        &mut self,
        program: &Program,
        dt: f64,
        base: Option<(Travel, f64)>,
        base_weighted: &[BaseWeighted],
        events: &mut Vec<Event>,
    ) {
        let weighted_mode = program.source.root_motion_blend == RootMotionBlend::Weighted;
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
                .map(|t| (0_u64, 0_usize, t, false));
            let mut sub_weighted: SmallVec<[(Travel, f32); 4]> = SmallVec::new();
            if weighted_mode && end > offset {
                for item in base_weighted {
                    if let Some(sliced) = item.travel.slice(item.total, offset, end) {
                        sub_weighted.push((sliced, item.weight));
                    }
                }
            }
            let mut priority = i32::MIN;
            let mut entered_next = false;
            for (slot_idx, slot) in self.slots.iter_mut().enumerate() {
                let Some(playing) = &mut slot.playing else {
                    continue;
                };
                let w_start = if weighted_mode {
                    playing.sample(program).weight
                } else {
                    0.
                };
                let seg_idx = playing.segment;
                let seg_looping = playing.looping(program);
                let (travel, finished) =
                    playing.advance(program, offset, seconds, &mut self.signals, events);
                let clip = &program.source.clips[travel.clip];
                let moves = has_motion(clip) && travel.from != travel.to;
                if weighted_mode && moves && end > offset {
                    let w_end = playing.sample(program).weight;
                    let slot_w = if finished && w_end <= 0. {
                        0.5 * w_start
                    } else {
                        w_end
                    }
                    .clamp(0., 1.);
                    if slot_w > 0. {
                        if !program.source.slots[slot_idx].additive {
                            let keep = 1. - slot_w;
                            for (_, w) in &mut sub_weighted {
                                *w *= keep;
                            }
                            sub_weighted.retain(|(_, w)| *w > 0.);
                        }
                        sub_weighted.push((travel, slot_w));
                    }
                }
                // Equal priorities resolve in favour of the upper slot.
                let rank = program.source.actions[playing.action].priority;
                if moves && rank >= priority {
                    winner = Some((playing.token, seg_idx, travel, seg_looping));
                    priority = rank;
                }
                if finished {
                    if playing.next(program, &mut self.signals) {
                        entered_next = true;
                    } else {
                        slot.playing = None;
                    }
                }
            }
            if let Some((token, segment, travel, seg_looping)) = winner {
                self.push_winning_motion(program, &mut owner, token, segment, travel, seg_looping);
            } else {
                owner = None;
            }
            if weighted_mode && !sub_weighted.is_empty() {
                self.push_weighted_group(&sub_weighted);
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
                let section = if playing.segment == 0 {
                    binding
                        .sections_at(0)
                        .iter()
                        .rev()
                        .map(|&i| &action.sections[i])
                        .find(|s| f64::from(s.time) <= time)
                } else {
                    let seg_idx = playing.segment - 1;
                    binding
                        .sections_at(playing.segment)
                        .iter()
                        .rev()
                        .map(|&i| &action.segments[seg_idx].sections[i])
                        .find(|s| f64::from(s.time) <= time)
                };
                json!({
                    "name": action.name, "token": playing.token, "priority": action.priority,
                    "slot": action.slot, "clip": program.source.clips[sample.clip].name,
                    "segment": segment, "segment_index": playing.segment, "segment_time": time,
                    "cycle": cycle, "time": time, "rate": playing.rate,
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

fn collect_base_weighted(
    program: &Program,
    dt: f64,
    base: Option<Travel>,
    base_seconds: Option<f64>,
    samples: &[Sample],
) -> SmallVec<[BaseWeighted; 4]> {
    let mut out = SmallVec::new();
    let base_samples: SmallVec<[Sample; 4]> = samples
        .iter()
        .copied()
        .filter(|s| s.slot.is_none() && s.weight.is_finite() && s.weight > 0.)
        .collect();
    if base_samples.is_empty() {
        if let Some(travel) = base {
            let clip = &program.source.clips[travel.clip];
            if has_motion(clip) && travel.from != travel.to {
                out.push(BaseWeighted {
                    travel,
                    total: base_seconds.unwrap_or(dt),
                    weight: 1.,
                });
            }
        }
        return out;
    }
    let any_motion = base_samples
        .iter()
        .any(|s| has_motion(&program.source.clips[s.clip]));
    if !any_motion {
        return out;
    }
    let mut used_leader = false;
    for s in base_samples {
        let clip = &program.source.clips[s.clip];
        if !used_leader
            && let Some(leader) = base
            && leader.clip == s.clip
        {
            used_leader = true;
            out.push(BaseWeighted {
                travel: leader,
                total: base_seconds.unwrap_or(dt),
                weight: s.weight,
            });
        } else if has_motion(clip) && clip.speed != 0. {
            let end_rel = f64::from((s.time - clip.start).max(0.));
            let delta = dt * f64::from(clip.speed);
            let (from, to) = if clip.looping {
                (end_rel - delta, end_rel)
            } else {
                let len = duration(clip);
                ((end_rel - delta).clamp(0., len), end_rel.clamp(0., len))
            };
            out.push(BaseWeighted {
                travel: Travel {
                    clip: s.clip,
                    from,
                    to,
                    entered: false,
                },
                total: dt,
                weight: s.weight,
            });
        } else {
            let t = f64::from((s.time - clip.start).max(0.));
            out.push(BaseWeighted {
                travel: Travel {
                    clip: s.clip,
                    from: t,
                    to: t,
                    entered: false,
                },
                total: dt,
                weight: s.weight,
            });
        }
    }
    out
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
