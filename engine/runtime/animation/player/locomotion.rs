//! Per-actor temporal state. The event clock takes a cheap read-only snapshot
//! of the last solved step. A probe can then write to its own copy.
use super::{Player, Quat, grounding::Grounding, inertia::Inertia};
use serde::Serialize;
use smallvec::SmallVec;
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
    pub pending_change_age: Option<f32>,
    inertial_initialized: bool,
    observed_machine: Option<usize>,
    observed_slots: SmallVec<[Option<(u64, usize, u32)>; 4]>,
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

    /// Drop any shared `Arc<State>` reference so live actors can mutate
    /// history in-place without deep-cloning `State`.
    pub fn clear_shared(&mut self) {
        self.last = None;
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

    /// Record upstream state/slot transitions on every fixed tick, including
    /// ticks skipped by `stride > 1`, so inertial smoothing starts at the exact
    /// transition age instead of losing short windows.
    pub(super) fn track_inertial_changes(&mut self, dt: f32) {
        if dt <= 0. || !self.bindings.pipeline.has_inertial() || !self.history.inertial_initialized
        {
            return;
        }
        let pipeline = &self.bindings.pipeline;
        let mut changed = false;
        if pipeline.inertial_machine {
            let current = self.machine.state_index();
            if self.history.observed_machine != Some(current) {
                changed = true;
                self.history.observed_machine = Some(current);
            }
        }
        if self.history.observed_slots.len() != pipeline.inertial_slots.len() {
            self.history
                .observed_slots
                .resize(pipeline.inertial_slots.len(), None);
        }
        for (i, &used) in pipeline.inertial_slots.iter().enumerate() {
            if used {
                let current = self.timeline.pose_identity(i);
                if self.history.observed_slots[i] != current {
                    changed = true;
                    self.history.observed_slots[i] = current;
                }
            }
        }
        if changed {
            self.history.pending_change_age = Some(dt);
        } else if let Some(age) = &mut self.history.pending_change_age {
            *age += dt;
        }
    }

    pub(crate) fn has_pending_inertial_transition(&self) -> bool {
        self.history.pending_change_age.is_some()
    }

    pub(super) fn smooth_transition(&mut self, duration: f32) -> f32 {
        let dt = self.history.elapsed;
        let pending_age = self.history.pending_change_age.take();
        let current_machine = self.machine.state_index();
        let inertial_machine = self.bindings.pipeline.inertial_machine;
        let slot_count = self.bindings.pipeline.inertial_slots.len();
        let weight = {
            let state = self.history.current();
            let mut direct_changed =
                inertial_machine && state.machine.is_some_and(|prev| prev != current_machine);
            state.machine = Some(current_machine);
            state.slots.resize(slot_count, None);
            for (i, &used) in self.bindings.pipeline.inertial_slots.iter().enumerate() {
                if used {
                    let current = self.timeline.pose_identity(i);
                    direct_changed |= state.slots[i] != current;
                    state.slots[i] = current;
                }
            }
            let (changed, change_age) = match pending_age {
                Some(age) => (true, age),
                None => (direct_changed, dt),
            };
            let weight =
                state
                    .inertia
                    .apply_with_age(&mut self.local, dt, changed, change_age, duration);
            state.quality.inertia = weight;
            weight
        };
        self.history.inertial_initialized = true;
        self.history.observed_machine = Some(current_machine);
        self.history.observed_slots.resize(slot_count, None);
        for (i, &used) in self.bindings.pipeline.inertial_slots.iter().enumerate() {
            self.history.observed_slots[i] = if used {
                self.timeline.pose_identity(i)
            } else {
                None
            };
        }
        weight
    }

    pub(super) fn record_quality(
        &mut self,
        grounded: bool,
        smoothed: bool,
        gait: Option<(f32, f32)>,
    ) {
        let dt = self.history.elapsed;
        if !smoothed {
            self.history.inertial_initialized = false;
            self.history.observed_machine = None;
            self.history.observed_slots.clear();
            self.history.pending_change_age = None;
        }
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
