use crate::ecs::{Resource, WorldInstanceId};

#[derive(Resource)]
pub(crate) struct FixedFrame {
    pub instance: WorldInstanceId,
    pub playing: bool,
}

/// One simulation timeline per world, shared by gameplay, physics and animation.
/// `AnimationClock` names the same resource for existing clients.
#[derive(Resource, Default)]
pub struct FixedClock {
    pub tick: u64,
    remainder: f64,
    playing: bool,
    interpolated: bool,
}

impl FixedClock {
    const HZ: f64 = 60.;
    pub const STEP: f32 = (1. / Self::HZ) as f32;
    const MAX_STEPS: u64 = 8;

    /// Fraction of the next fixed step accumulated for rendering, or zero
    /// outside running Play. Logical poses always remain on the fixed timeline.
    pub fn render_alpha(&self) -> f32 {
        if !self.playing {
            return 0.;
        }
        (self.remainder * Self::HZ).clamp(0., 1.) as f32
    }

    /// Once interpolation starts, an exact step boundary still blends at zero.
    /// A steady 60 Hz stream instead displays the latest completed pose.
    pub fn is_interpolated(&self) -> bool {
        self.playing && self.interpolated
    }

    pub(crate) fn pause(&mut self) {
        self.playing = false;
        self.interpolated = false;
    }

    /// Plan the batch without publishing future ticks to fixed-step callbacks.
    /// Suspension drops excess whole steps but retains the sub-step phase.
    pub(crate) fn begin_frame(&mut self, playing: bool, dt: f32) -> u64 {
        if !playing {
            self.pause();
            return self.tick;
        }
        self.playing = true;
        let mut count = 0.;
        if dt.is_finite() && dt > 0. {
            self.remainder += f64::from(dt);
            count = (self.remainder * Self::HZ + 1e-7).floor();
            self.remainder = (self.remainder - count / Self::HZ).max(0.);
            // Discard f32 -> f64 roundoff when crossing an exact 60 Hz boundary.
            if count > 0. && self.remainder * Self::HZ < 1e-6 {
                self.remainder = 0.;
            }
        }
        self.interpolated |= self.remainder > 0.;
        self.tick + (count as u64).min(Self::MAX_STEPS)
    }
}
