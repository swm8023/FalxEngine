//! Per-actor temporal state. The event clock takes a cheap read-only snapshot
//! of the last solved step. A probe can then write to its own copy.
use super::{Player, Quat, SpringBoneState, grounding::Grounding, inertia::Inertia};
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
pub(super) struct InertialTrack {
    pub pending_change_age: Option<f32>,
    pub pending_duration: Option<f32>,
    pub initialized: bool,
    pub observed_machines: SmallVec<[Option<usize>; 2]>,
    pub observed_slots: SmallVec<[Option<(u64, usize, u32)>; 4]>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct BlendListState {
    pub active: Option<usize>,
    pub prev: Option<(usize, f32)>,
}

#[derive(Clone, Default)]
pub(super) struct InertialState {
    pub inertia: Inertia,
    pub machines: SmallVec<[Option<usize>; 2]>,
    pub slots: SmallVec<[Option<(u64, usize, u32)>; 4]>,
}

#[derive(Clone, Default)]
pub(super) struct History {
    pub elapsed: f32,
    pub inertial_tracks: SmallVec<[InertialTrack; 1]>,
    /// Pending `(change_age, duration)` cuts from `TransitionCurve::Inertialize`
    /// on machines without a downstream `PoseOp::Inertial` node.
    pub machine_inertial_cuts: SmallVec<[Option<(f32, f32)>; 2]>,
    /// Independent clocks for `PoseOp::Clip { sync_to_machine: false, .. }`.
    pub clip_clocks: SmallVec<[f64; 2]>,
    last: Option<Arc<State>>,
}

#[derive(Clone, Default)]
pub(super) struct State {
    pub inertias: Vec<InertialState>,
    pub machine_inertias: Vec<Inertia>,
    pub grounds: Vec<Grounding>,
    pub springs: Vec<SpringBoneState>,
    pub blend_lists: Vec<BlendListState>,
    pub quality: MotionQuality,
    previous: Vec<Quat>,
}

impl History {
    pub fn current(&mut self) -> &mut State {
        Arc::make_mut(self.last.get_or_insert_with(Arc::default))
    }

    pub fn peek(&self) -> Option<&State> {
        self.last.as_deref()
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
        if dt <= 0. {
            return;
        }
        let pipeline = &self.bindings.pipeline;
        let machine_count = self.bindings.program.machine_count();

        if self.history.inertial_tracks.len() != pipeline.inertials.len() {
            self.history
                .inertial_tracks
                .resize(pipeline.inertials.len(), InertialTrack::default());
        }
        for (idx, binding) in pipeline.inertials.iter().enumerate() {
            let track = &mut self.history.inertial_tracks[idx];
            if !track.initialized {
                continue;
            }
            let mut changed = false;
            let mut duration_override = None;
            if track.observed_machines.len() != binding.upstream_machines.len() {
                track
                    .observed_machines
                    .resize(binding.upstream_machines.len(), None);
            }
            for (slot_m, &m_idx) in binding.upstream_machines.iter().enumerate() {
                let m = if m_idx == 0 {
                    &self.machine
                } else {
                    &self.extra_machines[m_idx - 1]
                };
                let current = m.state_index();
                if m.last_inertial_cut() {
                    changed = true;
                    let d = m.last_inertial_duration();
                    if d > 0. {
                        duration_override = Some(d.clamp(0.01, 1.0));
                    }
                    track.observed_machines[slot_m] = Some(current);
                } else if track.observed_machines[slot_m] != Some(current) {
                    changed = true;
                    track.observed_machines[slot_m] = Some(current);
                }
            }
            if track.observed_slots.len() != binding.upstream_slots.len() {
                track
                    .observed_slots
                    .resize(binding.upstream_slots.len(), None);
            }
            for (i, &used) in binding.upstream_slots.iter().enumerate() {
                if used {
                    let current = self.timeline.pose_identity(i);
                    if track.observed_slots[i] != current {
                        changed = true;
                        track.observed_slots[i] = current;
                    }
                }
            }
            if changed {
                track.pending_change_age = Some(dt);
                track.pending_duration = duration_override;
            } else if let Some(age) = &mut track.pending_change_age {
                *age += dt;
            }
        }

        // Also track TransitionCurve::Inertialize cuts on machines that do not
        // flow into an explicit PoseOp::Inertial node.
        if self.history.machine_inertial_cuts.len() != machine_count {
            self.history
                .machine_inertial_cuts
                .resize(machine_count, None);
        }
        for m_idx in 0..machine_count {
            let covered = pipeline
                .machine_has_downstream_inertial
                .get(m_idx)
                .copied()
                .unwrap_or(false);
            if covered {
                self.history.machine_inertial_cuts[m_idx] = None;
                continue;
            }
            let m = if m_idx == 0 {
                &self.machine
            } else {
                &self.extra_machines[m_idx - 1]
            };
            if m.last_inertial_cut() {
                let dur = m.last_inertial_duration();
                let dur = if dur > 0. { dur.clamp(0.01, 1.0) } else { 0.2 };
                self.history.machine_inertial_cuts[m_idx] = Some((dt, dur));
            } else if let Some((age, _)) = &mut self.history.machine_inertial_cuts[m_idx] {
                *age += dt;
            }
        }
    }

    pub(crate) fn has_pending_inertial_transition(&self) -> bool {
        self.history
            .inertial_tracks
            .iter()
            .any(|t| t.pending_change_age.is_some())
            || self
                .history
                .machine_inertial_cuts
                .iter()
                .any(Option::is_some)
    }

    pub(super) fn smooth_transition(&mut self, slot: usize) -> f32 {
        let dt = self.history.elapsed;
        if self.history.inertial_tracks.len() <= slot {
            self.history
                .inertial_tracks
                .resize(slot + 1, InertialTrack::default());
        }
        let pending_age = self.history.inertial_tracks[slot].pending_change_age.take();
        let pending_dur = self.history.inertial_tracks[slot].pending_duration.take();
        let binding = &self.bindings.pipeline.inertials[slot];
        let base_duration = binding.duration;
        let slot_count = binding.upstream_slots.len();
        let machine_count = binding.upstream_machines.len();

        let mut direct_changed = false;
        let mut direct_dur = None;
        let mut current_machines: SmallVec<[usize; 2]> = SmallVec::with_capacity(machine_count);
        for &m_idx in &binding.upstream_machines {
            let m = if m_idx == 0 {
                &self.machine
            } else {
                &self.extra_machines[m_idx - 1]
            };
            current_machines.push(m.state_index());
            if m.last_inertial_cut() {
                direct_changed = true;
                let d = m.last_inertial_duration();
                if d > 0. {
                    direct_dur = Some(d.clamp(0.01, 1.0));
                }
            }
        }
        let duration = pending_dur.or(direct_dur).unwrap_or(base_duration);

        let weight = {
            let state = self.history.current();
            if state.inertias.len() <= slot {
                state.inertias.resize(slot + 1, InertialState::default());
            }
            let inst = &mut state.inertias[slot];
            if inst.machines.len() != machine_count {
                inst.machines.resize(machine_count, None);
            }
            for (k, &cur) in current_machines.iter().enumerate() {
                direct_changed |= inst.machines[k].is_some_and(|prev| prev != cur);
                inst.machines[k] = Some(cur);
            }
            if inst.slots.len() != slot_count {
                inst.slots.resize(slot_count, None);
            }
            for (i, &used) in binding.upstream_slots.iter().enumerate() {
                if used {
                    let current = self.timeline.pose_identity(i);
                    direct_changed |= inst.slots[i] != current;
                    inst.slots[i] = current;
                }
            }
            let (changed, change_age) = match pending_age {
                Some(age) => (true, age),
                None => (direct_changed, dt),
            };
            inst.inertia
                .apply_with_age(&mut self.local, dt, changed, change_age, duration)
        };

        let track = &mut self.history.inertial_tracks[slot];
        track.initialized = true;
        track.observed_machines.clear();
        for cur in current_machines {
            track.observed_machines.push(Some(cur));
        }
        track.observed_slots.resize(slot_count, None);
        for (i, &used) in binding.upstream_slots.iter().enumerate() {
            track.observed_slots[i] = if used {
                self.timeline.pose_identity(i)
            } else {
                None
            };
        }
        weight
    }

    /// Fallback inertial smoothing for machines that fire `TransitionCurve::Inertialize`
    /// without a downstream explicit `PoseOp::Inertial` node.
    pub(super) fn smooth_machine_inertial(&mut self, machine_idx: usize) -> f32 {
        let covered = self
            .bindings
            .pipeline
            .machine_has_downstream_inertial
            .get(machine_idx)
            .copied()
            .unwrap_or(false);
        if covered {
            return 0.;
        }
        let pending = self
            .history
            .machine_inertial_cuts
            .get_mut(machine_idx)
            .and_then(Option::take);
        let m = if machine_idx == 0 {
            &self.machine
        } else {
            &self.extra_machines[machine_idx - 1]
        };
        let has_existing = self
            .history
            .peek()
            .is_some_and(|s| s.machine_inertias.len() > machine_idx);
        let uses_inertialize = self
            .bindings
            .program
            .machine_states(machine_idx)
            .iter()
            .flat_map(|s| s.exits.iter())
            .chain(
                self.bindings
                    .program
                    .machine_group_exits(machine_idx)
                    .iter()
                    .flatten(),
            )
            .chain(self.bindings.program.machine_global_exits(machine_idx))
            .any(|e| e.curve == super::TransitionCurve::Inertialize);
        if !uses_inertialize && pending.is_none() && !has_existing {
            return 0.;
        }
        let dt = self.history.elapsed;
        let (changed, change_age, duration) = match pending {
            Some((age, dur)) => (true, age, dur),
            None if m.last_inertial_cut() => {
                let d = m.last_inertial_duration();
                (true, dt, if d > 0. { d.clamp(0.01, 1.0) } else { 0.2 })
            }
            None => (false, dt, 0.2),
        };
        let state = self.history.current();
        if state.machine_inertias.len() <= machine_idx {
            state
                .machine_inertias
                .resize(machine_idx + 1, Inertia::default());
        }
        state.machine_inertias[machine_idx].apply_with_age(
            &mut self.local,
            dt,
            changed,
            change_age,
            duration,
        )
    }

    pub(super) fn record_quality(
        &mut self,
        active_grounds: &[bool],
        active_inertials: &[bool],
        active_springs: &[bool],
        max_inertia: f32,
        gait: Option<(f32, f32)>,
    ) {
        let dt = self.history.elapsed;
        for (i, &active) in active_inertials.iter().enumerate() {
            if !active && let Some(track) = self.history.inertial_tracks.get_mut(i) {
                *track = InertialTrack::default();
            }
        }
        let state = self.history.current();
        for (i, ground) in state.grounds.iter_mut().enumerate() {
            if !active_grounds.get(i).copied().unwrap_or(false) {
                ground.reset();
            }
        }
        for (i, inst) in state.inertias.iter_mut().enumerate() {
            if !active_inertials.get(i).copied().unwrap_or(false) {
                inst.inertia.reset();
                inst.machines.clear();
                inst.slots.clear();
            }
        }
        for (i, spring) in state.springs.iter_mut().enumerate() {
            if !active_springs.get(i).copied().unwrap_or(false) {
                spring.reset();
            }
        }

        let mut slip = 0.0_f32;
        let mut locked = 0usize;
        let mut pelvis = 0.0_f32;
        for (i, ground) in state.grounds.iter().enumerate() {
            if active_grounds.get(i).copied().unwrap_or(false) {
                slip = slip.max(ground.slip);
                locked += ground.locked;
                if ground.pelvis.abs() > pelvis.abs() {
                    pelvis = ground.pelvis;
                }
            }
        }
        let q = &mut state.quality;
        q.slip = slip;
        q.locked = locked;
        q.pelvis = pelvis;
        q.inertia = max_inertia;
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
