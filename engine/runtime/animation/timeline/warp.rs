//! A target is relative to the start of one segment playback. Store no world pose
//! or accepted displacement here. A blocked step never feeds the next one.
use super::{Clip, Motion, Travel, duration};
use crate::{
    animation::motion::motion_delta,
    foundation::{Error, Result, ensure},
};
use glam::Vec3;
use smallvec::SmallVec;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Window {
    pub(super) segment: usize,
    // Clip-relative source seconds, just like Travel.
    pub(super) start: f64,
    pub(super) end: f64,
    // Original clip authored displacement from 0.0 to `end`.
    authored_end: Motion,
    // Baseline endpoint at `end` (initially `authored_end`, updated on multi-window
    // chaining or mid-window live target retargeting).
    base_end: Motion,
    // Desired 3D XYZ + Yaw displacement at `end`.
    target: Motion,
}

impl Window {
    #[allow(dead_code)]
    pub(crate) fn source_end_time(clip: &Clip, rate: f32, end: f32) -> Result<f64> {
        ensure(
            clip.speed > 0. && rate.is_finite() && rate > 0.,
            "warping requires positive forward clip speed and rate",
        )?;
        let length = duration(clip);
        let speed = f64::from(clip.speed) * f64::from(rate);
        ensure(
            end.is_finite() && end > 0. && end <= length as f32 / (clip.speed * rate),
            "warp window must be within the action's playback duration",
        )?;
        Ok((f64::from(end) * speed).min(length))
    }

    #[allow(dead_code)]
    pub(crate) fn new(clip: &Clip, target: Motion, start: f32, end: f32) -> Result<Self> {
        Self::new_for_segment(clip, 0, clip.looping, 1., target, start, end)
    }

    pub(crate) fn new_for_segment(
        clip: &Clip,
        segment: usize,
        looping: bool,
        rate: f32,
        target: Motion,
        start: f32,
        end: f32,
    ) -> Result<Self> {
        ensure(
            !looping && clip.speed > 0. && clip.motion.len() >= 2,
            "warping requires a forward non-looping clip with explicit motion keys",
        )?;
        let (start_src, end_src) = Self::validate_range(clip, rate, start, end)?;
        let authored = motion_delta(clip, 0., end_src);
        Self::build(segment, start_src, end_src, authored, target)
    }

    #[allow(dead_code)]
    pub(crate) fn new_with_authored(
        clip: &Clip,
        authored_at_end: Motion,
        target: Motion,
        start: f32,
        end: f32,
    ) -> Result<Self> {
        Self::new_segment_with_authored(
            clip,
            0,
            clip.looping,
            1.,
            authored_at_end,
            target,
            start,
            end,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_segment_with_authored(
        clip: &Clip,
        segment: usize,
        looping: bool,
        rate: f32,
        authored_at_end: Motion,
        target: Motion,
        start: f32,
        end: f32,
    ) -> Result<Self> {
        let has_motion = clip.motion.len() >= 2 || clip.motion_bone.is_some();
        ensure(
            !looping && clip.speed > 0. && has_motion,
            "warping requires a forward non-looping clip with root motion",
        )?;
        let (start_src, end_src) = Self::validate_range(clip, rate, start, end)?;
        Self::build(segment, start_src, end_src, authored_at_end, target)
    }

    fn validate_range(clip: &Clip, rate: f32, start: f32, end: f32) -> Result<(f64, f64)> {
        ensure(
            rate.is_finite() && rate > 0.,
            "animation playback rate must be finite and positive",
        )?;
        let length = duration(clip);
        let max_playback = length as f32 / (clip.speed * rate);
        ensure(
            start.is_finite()
                && end.is_finite()
                && start >= 0.
                && start < end
                && end <= max_playback,
            "warp window must be within the action's playback duration",
        )?;
        let speed = f64::from(clip.speed) * f64::from(rate);
        let start_src = f64::from(start) * speed;
        let end_src = (f64::from(end) * speed).min(length);
        ensure(start_src < end_src, "empty warp window")?;
        Ok((start_src, end_src))
    }

    fn build(
        segment: usize,
        start: f64,
        end: f64,
        authored_end: Motion,
        target: Motion,
    ) -> Result<Self> {
        ensure(
            Vec3::from(target.translation).is_finite() && target.yaw.is_finite(),
            "warp target must have finite XYZ translation and yaw",
        )?;
        ensure(
            Vec3::from(authored_end.translation).is_finite() && authored_end.yaw.is_finite(),
            "authored warp endpoint must be finite",
        )?;
        ensure(
            (Vec3::from(target.translation) - Vec3::from(authored_end.translation)).is_finite()
                && (target.yaw - authored_end.yaw).is_finite(),
            "non-finite warp correction",
        )?;
        Ok(Self {
            segment,
            start,
            end,
            authored_end,
            base_end: authored_end,
            target,
        })
    }

    pub(crate) fn segment(&self) -> usize {
        self.segment
    }

    #[allow(dead_code)]
    pub(crate) fn start(&self) -> f64 {
        self.start
    }

    #[allow(dead_code)]
    pub(crate) fn end(&self) -> f64 {
        self.end
    }

    #[allow(dead_code)]
    pub(crate) fn target(&self) -> Motion {
        self.target
    }

    fn at_with_end_inv(
        self,
        time: f64,
        end_inv: Motion,
        at: &mut impl FnMut(f32) -> Motion,
    ) -> Motion {
        let from_end = if time == self.end {
            Motion::default()
        } else {
            end_inv.compose(at(time as f32))
        };
        if time <= self.start {
            return self.base_end.compose(from_end);
        }
        if time >= self.end {
            return self.target.compose(from_end);
        }
        // Move the window's endpoint frame, then express the original sample
        // in that frame. Smoothstep gives zero correction velocity at both
        // boundaries. Turning the goal rotates the remaining stride with it.
        let u = ((time - self.start) / (self.end - self.start)) as f32;
        let weight = u * u * (3. - 2. * u);
        Motion {
            translation: Vec3::from(self.base_end.translation)
                .lerp(self.target.translation.into(), weight)
                .to_array(),
            yaw: self.base_end.yaw + (self.target.yaw - self.base_end.yaw) * weight,
        }
        .compose(from_end)
    }

    /// Evaluate the warped motion delta across `[from, to]` using any clip-local
    /// motion sampler `at(t: f32) -> Motion` (explicit `clip.motion` keys or
    /// `motion_bone` FK extraction).
    pub(crate) fn delta_with(
        self,
        from: f64,
        to: f64,
        mut at: impl FnMut(f32) -> Motion,
    ) -> Motion {
        if from == to {
            return Motion::default();
        }
        if (from <= self.start && to <= self.start) || (from >= self.end && to >= self.end) {
            return at(from as f32).inverse().compose(at(to as f32));
        }
        let end_inv = at(self.end as f32).inverse();
        let p_from = self.at_with_end_inv(from, end_inv, &mut at);
        let p_to = self.at_with_end_inv(to, end_inv, &mut at);
        p_from.inverse().compose(p_to)
    }

    /// Fallible variant of `delta_with` for skeleton FK `motion_bone` samplers.
    #[allow(dead_code)]
    pub(crate) fn try_delta_with(
        self,
        from: f64,
        to: f64,
        mut at: impl FnMut(f32) -> Result<Motion>,
    ) -> Result<Motion> {
        let mut error = None;
        let delta = self.delta_with(from, to, |t| match at(t) {
            Ok(motion) => motion,
            Err(err) => {
                if error.is_none() {
                    error = Some(err);
                }
                Motion::default()
            }
        });
        if let Some(err) = error {
            return Err(err);
        }
        Ok(delta)
    }
}

#[derive(Clone, Debug)]
struct TokenWarps {
    token: u64,
    windows: SmallVec<[Window; 2]>,
}

#[derive(Clone, Copy, Debug)]
struct AppliedWindow {
    span_index: usize,
    window: Window,
}

#[derive(Clone, Debug, Default)]
pub(super) struct WarpState {
    // Several slots can receive commands before the next positive step.
    pending: SmallVec<[TokenWarps; 1]>,
    // Applied windows for the last step's coalesced winning motion spans.
    applied: SmallVec<[AppliedWindow; 2]>,
}

impl WarpState {
    pub fn chain_windows(windows: &mut [Window]) -> Result<()> {
        for i in 0..windows.len() {
            let seg = windows[i].segment;
            if let Some(prev) = windows[..i]
                .iter()
                .rev()
                .find(|w| w.segment == seg)
                .copied()
            {
                ensure(
                    windows[i].start >= prev.end,
                    "warp windows must be sorted and non-overlapping",
                )?;
                let chained = prev
                    .target
                    .compose(prev.authored_end.inverse().compose(windows[i].authored_end));
                ensure(
                    (Vec3::from(windows[i].target.translation) - Vec3::from(chained.translation))
                        .is_finite()
                        && (windows[i].target.yaw - chained.yaw).is_finite(),
                    "non-finite warp correction",
                )?;
                windows[i].base_end = chained;
            }
        }
        Ok(())
    }

    pub fn start(&mut self, token: u64, mut windows: SmallVec<[Window; 2]>) -> Result<()> {
        if windows.is_empty() {
            return Ok(());
        }
        Self::chain_windows(&mut windows)?;
        self.pending.push(TokenWarps { token, windows });
        Ok(())
    }

    pub fn add_window(
        &mut self,
        token: u64,
        current_segment: usize,
        current_time: f64,
        mut window: Window,
    ) -> Result<()> {
        if window.segment == current_segment {
            ensure(
                window.start >= current_time,
                "warp window starts in the past",
            )?;
        }
        if let Some(entry) = self.pending.iter_mut().find(|e| e.token == token) {
            if let Some(prev) = entry
                .windows
                .iter()
                .rev()
                .find(|w| w.segment == window.segment)
                .copied()
            {
                ensure(
                    window.start >= prev.end,
                    "warp windows must be sorted and non-overlapping",
                )?;
                let chained = prev
                    .target
                    .compose(prev.authored_end.inverse().compose(window.authored_end));
                ensure(
                    (Vec3::from(window.target.translation) - Vec3::from(chained.translation))
                        .is_finite()
                        && (window.target.yaw - chained.yaw).is_finite(),
                    "non-finite warp correction",
                )?;
                window.base_end = chained;
            }
            entry.windows.push(window);
        } else {
            let mut windows = SmallVec::new();
            windows.push(window);
            self.pending.push(TokenWarps { token, windows });
        }
        Ok(())
    }

    pub fn update_target(
        &mut self,
        token: u64,
        current_segment: usize,
        current_time: f64,
        target: Motion,
    ) -> Result<()> {
        ensure(
            Vec3::from(target.translation).is_finite() && target.yaw.is_finite(),
            "warp target must have finite XYZ translation and yaw",
        )?;
        let entry = self
            .pending
            .iter_mut()
            .find(|e| e.token == token)
            .ok_or_else(|| Error(format!("no active warp window for token {token}")))?;
        let idx = entry
            .windows
            .iter()
            .position(|w| w.segment == current_segment && w.end > current_time)
            .or_else(|| {
                entry
                    .windows
                    .iter()
                    .position(|w| w.segment != current_segment)
            })
            .ok_or_else(|| Error(format!("no active warp window for token {token}")))?;
        let w = entry.windows[idx];
        let (new_start, new_base_end) =
            if w.segment == current_segment && current_time > w.start && current_time < w.end {
                let u = ((current_time - w.start) / (w.end - w.start)) as f32;
                let weight = u * u * (3. - 2. * u);
                let anchor = Motion {
                    translation: Vec3::from(w.base_end.translation)
                        .lerp(w.target.translation.into(), weight)
                        .to_array(),
                    yaw: w.base_end.yaw + (w.target.yaw - w.base_end.yaw) * weight,
                };
                (current_time, anchor)
            } else {
                (w.start, w.base_end)
            };
        ensure(
            (Vec3::from(target.translation) - Vec3::from(new_base_end.translation)).is_finite()
                && (target.yaw - new_base_end.yaw).is_finite(),
            "non-finite warp correction",
        )?;
        entry.windows[idx].start = new_start;
        entry.windows[idx].base_end = new_base_end;
        entry.windows[idx].target = target;

        // Re-chain the immediately following window on the same segment, if any.
        let seg = w.segment;
        let authored_end = w.authored_end;
        if let Some(next_w) = entry.windows[idx + 1..]
            .iter_mut()
            .find(|nw| nw.segment == seg)
        {
            let chained = target.compose(authored_end.inverse().compose(next_w.authored_end));
            ensure(
                (Vec3::from(next_w.target.translation) - Vec3::from(chained.translation))
                    .is_finite()
                    && (next_w.target.yaw - chained.yaw).is_finite(),
                "non-finite warp correction",
            )?;
            next_w.base_end = chained;
        }
        Ok(())
    }

    pub fn release(&mut self, token: u64) {
        self.pending.retain(|entry| entry.token != token);
    }

    pub fn begin_step(&mut self) {
        self.applied.clear();
    }

    pub fn record(&mut self, token: u64, segment: usize, travel: Travel, span_index: usize) {
        if self.pending.is_empty() {
            return;
        }
        // Losing ownership invalidates the action-relative target. No later
        // span can inherit or resume it, even when reusing the same clip.
        self.pending.retain(|entry| entry.token == token);
        let Some(entry) = self.pending.first_mut() else {
            return;
        };
        for &window in &entry.windows {
            if window.segment != segment {
                continue;
            }
            if travel.from < window.end && travel.to > window.start {
                let duplicate = self.applied.iter().any(|a| {
                    a.span_index == span_index
                        && a.window.segment == window.segment
                        && a.window.end == window.end
                });
                if !duplicate {
                    self.applied.push(AppliedWindow { span_index, window });
                }
            }
        }
        entry
            .windows
            .retain(|w| !(w.segment == segment && travel.to >= w.end));
        if entry.windows.is_empty() {
            self.pending.clear();
        }
    }

    pub fn has_any(&self) -> bool {
        !self.applied.is_empty()
    }

    pub fn has_span(&self, span_index: usize) -> bool {
        self.applied.iter().any(|a| a.span_index == span_index)
    }

    pub fn eval_span_with(
        &self,
        spans: &[Travel],
        span_index: usize,
        mut at: impl FnMut(f32) -> Motion,
    ) -> Option<Motion> {
        let mut matched = self
            .applied
            .iter()
            .filter(|a| a.span_index == span_index)
            .map(|a| a.window);
        let first = matched.next()?;
        let travel = spans[span_index];
        let Some(second) = matched.next() else {
            return Some(first.delta_with(travel.from, travel.to, at));
        };
        let mut cursor = travel.from;
        let split = first.end.min(travel.to);
        let mut acc = first.delta_with(cursor, split, &mut at);
        cursor = split;
        let mut current = second;
        for next_w in matched {
            let split = current.end.min(travel.to);
            acc = acc.compose(current.delta_with(cursor, split, &mut at));
            cursor = split;
            current = next_w;
        }
        acc = acc.compose(current.delta_with(cursor, travel.to, &mut at));
        Some(acc)
    }

    pub fn try_eval_span_with(
        &self,
        spans: &[Travel],
        span_index: usize,
        mut at: impl FnMut(f32) -> Result<Motion>,
    ) -> Result<Option<Motion>> {
        let mut error = None;
        let out = self.eval_span_with(spans, span_index, |t| match at(t) {
            Ok(motion) => motion,
            Err(err) => {
                if error.is_none() {
                    error = Some(err);
                }
                Motion::default()
            }
        });
        if let Some(err) = error {
            return Err(err);
        }
        Ok(out)
    }
}
