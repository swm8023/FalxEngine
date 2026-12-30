//! Per-actor temporal state. The event clock takes a cheap read-only snapshot
//! of the last solved step. A probe can then write to its own copy.
use super::{Player, Quat, grounding::Grounding, inertia::Inertia};
use serde::Serialize;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct MotionQuality {
    /// Maximum local joint rotation since the previous visual step.
    pub joint_delta_deg: f32,
    /// Largest model-space end effector error of the player's IK targets.
    pub hand_error: f32,
    /// Largest horizontal displacement of a continuously planted foot.
    pub slip: f32,
    pub pelvis: f32,
    pub locked: usize,
    pub inertia: f32,
    pub stride: f32,
    pub yaw: f32,
}

impl Default for MotionQuality {
    fn default() -> Self {
        Self {
            joint_delta_deg: 0.,
            hand_error: 0.,
            slip: 0.,
            pelvis: 0.,
            locked: 0,
            inertia: 0.,
            stride: 1.,
            yaw: 0.,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct History {
    pub elapsed: f32,
    last: Option<Arc<State>>,
}

#[derive(Clone, Default)]
pub(super) struct State {
    pub inertia: Inertia,
    pub ground: Grounding,
    pub quality: MotionQuality,
    previous: Vec<Quat>,
    machine: Option<usize>,
    slots: Vec<Option<(u64, usize, u32)>>,
}

impl History {
    pub fn current(&mut self) -> &mut State {
        Arc::make_mut(self.last.get_or_insert_with(Arc::default))
    }
}

impl Player {
    pub fn quality(&self) -> Option<MotionQuality> {
        let mut quality = self.history.last.as_ref()?.quality;
        quality.hand_error = self
            .ik
            .limbs
            .iter()
            .filter(|l| l.weight > 0.)
            .filter_map(|limb| {
                let solved = self.global.get(limb.tip)?.w_axis.truncate();
                let distance = solved.distance(limb.target);
                distance.is_finite().then_some(distance)
            })
            .fold(0., f32::max);
        Some(quality)
    }

    pub(super) fn smooth_transition(&mut self, duration: f32) -> f32 {
        let slots = &self.bindings.pipeline.inertial_slots;
        let dt = self.history.elapsed;
        let state = self.history.current();
        let current = self.machine.state_index();
        let mut changed = self.bindings.pipeline.inertial_machine
            && state.machine.is_some_and(|previous| previous != current);
        state.machine = Some(current);
        state.slots.resize(slots.len(), None);
        for (i, &used) in slots.iter().enumerate() {
            if used {
                let current = self.timeline.pose_identity(i);
                changed |= state.slots[i] != current;
                state.slots[i] = current;
            }
        }
        state.quality.inertia = state.inertia.apply(&mut self.local, dt, changed, duration);
        state.quality.inertia
    }

    pub(super) fn record_quality(
        &mut self,
        grounded: bool,
        smoothed: bool,
        gait: Option<(f32, f32)>,
    ) {
        let dt = self.history.elapsed;
        let state = self.history.current();
        if !grounded {
            state.ground.reset();
        }
        if !smoothed {
            state.inertia.reset();
            state.machine = None;
            state.slots.clear();
            state.quality.inertia = 0.;
        }
        let q = &mut state.quality;
        q.slip = state.ground.slip;
        q.locked = state.ground.locked;
        q.pelvis = state.ground.pelvis;
        (q.stride, q.yaw) = gait.unwrap_or((1., 0.));
        if dt > 0. || state.previous.is_empty() {
            // A chord retains precision near zero and treats q and -q equally.
            let mut chord_sq = 0.0_f32;
            for (joint, last) in self.local.iter().zip(&state.previous) {
                let next = joint.rotation;
                let aligned = if next.dot(*last) < 0. { -next } else { next };
                chord_sq = chord_sq.max((aligned - *last).length_squared());
            }
            q.joint_delta_deg = (4. * (0.5 * chord_sq.sqrt()).min(1.).asin()).to_degrees();
        }
        state.previous.clear();
        state
            .previous
            .extend(self.local.iter().map(|joint| joint.rotation));
    }
}
