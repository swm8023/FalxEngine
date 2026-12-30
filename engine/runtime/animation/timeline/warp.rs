//! A target is relative to the start of one playback. Store no world pose or
//! accepted displacement here. A blocked step never feeds the next one.
use super::{Clip, Motion, Program, Travel, duration};
use crate::{
    animation::motion_delta,
    foundation::{Result, ensure},
};
use glam::Vec3;
use smallvec::SmallVec;

#[derive(Clone, Copy, Debug)]
pub(super) struct Window {
    // Clip-relative source seconds, just like Travel.
    start: f64,
    end: f64,
    authored: Motion,
    target: Motion,
}

impl Window {
    pub fn new(clip: &Clip, mut target: Motion, start: f32, end: f32) -> Result<Self> {
        ensure(
            !clip.looping && clip.speed > 0. && clip.motion.len() >= 2,
            "warping requires a forward non-looping clip with explicit motion keys",
        )?;
        ensure(
            Vec3::from(target.translation).is_finite()
                && target.translation[1] == 0.
                && target.yaw.is_finite(),
            "warp target must have finite XZ translation and yaw, with Y zero",
        )?;
        let length = duration(clip);
        ensure(
            start >= 0. && start < end && end.is_finite() && end <= length as f32 / clip.speed,
            "warp window must be within the action's playback duration",
        )?;
        let speed = f64::from(clip.speed);
        let start = f64::from(start) * speed;
        let end = (f64::from(end) * speed).min(length);
        ensure(start < end, "empty warp window")?;
        let authored = motion_delta(clip, 0., end);
        // Elevation always follows the authored curve, including at the goal.
        target.translation[1] = authored.translation[1];
        ensure(
            (Vec3::from(target.translation) - Vec3::from(authored.translation)).is_finite()
                && (target.yaw - authored.yaw).is_finite(),
            "non-finite warp correction",
        )?;
        Ok(Self {
            start,
            end,
            authored,
            target,
        })
    }

    fn at(self, clip: &Clip, time: f64) -> Motion {
        if time <= self.start {
            return motion_delta(clip, 0., time);
        }
        if time >= self.end {
            return self.target.compose(motion_delta(clip, self.end, time));
        }
        // Move the window's endpoint frame, then express the original sample
        // in that frame. Smoothstep gives zero correction velocity at both
        // boundaries. Turning the goal rotates the remaining stride with it.
        let u = ((time - self.start) / (self.end - self.start)) as f32;
        let weight = u * u * (3. - 2. * u);
        Motion {
            translation: Vec3::from(self.authored.translation)
                .lerp(self.target.translation.into(), weight)
                .to_array(),
            yaw: self.authored.yaw + (self.target.yaw - self.authored.yaw) * weight,
        }
        .compose(motion_delta(clip, self.end, time))
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct WarpState {
    // Several slots can receive commands before the next positive step.
    pending: SmallVec<[(u64, Window); 1]>,
    // After arbitration only one request can survive. A single forward clip
    // can own one contiguous interval before it ends or loses the root.
    // Keep that interval available even after its token has been retired.
    applied: Option<(usize, Window)>,
}

impl WarpState {
    pub fn start(&mut self, token: u64, window: Window) {
        self.pending.push((token, window));
    }

    pub fn release(&mut self, token: u64) {
        self.pending.retain(|(id, _)| *id != token);
    }

    pub fn begin_step(&mut self) {
        self.applied = None;
    }

    pub fn record(&mut self, token: u64, travel: Travel, index: usize) {
        if self.pending.is_empty() {
            return;
        }
        // Losing ownership invalidates the action-relative target. No later
        // span can inherit or resume it, even when reusing the same clip.
        self.pending.retain(|(id, _)| *id == token);
        if let Some(&(_, window)) = self.pending.first() {
            if travel.from < window.end && travel.to > window.start {
                self.applied = Some((index, window));
            }
            if travel.to >= window.end {
                self.pending.clear();
            }
        }
    }

    pub fn delta(&self, program: &Program, spans: &[Travel]) -> Option<(usize, Motion)> {
        let (index, window) = self.applied?;
        // Read the final coalesced span. Its end may extend past the window.
        let travel = spans[index];
        let clip = &program.source.clips[travel.clip];
        let from = window.at(clip, travel.from);
        let to = window.at(clip, travel.to);
        Some((index, from.inverse().compose(to)))
    }
}
