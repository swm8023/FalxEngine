//! Local-space inertial transitions. History belongs to the displayed pose of
//! this node, so an interruption starts from the previous transition's output.
use crate::rig::Local;
use glam::{Quat, Vec3};
use std::f32::consts::PI;

#[derive(Default, Clone)]
pub(crate) struct Inertia {
    joints: Vec<Joint>,
    sample_dt: f32,
    elapsed: f64,
    window: f64,
}

#[derive(Clone)]
struct Joint {
    previous: Local,
    last: Local,
    start: Local,
    // Tangents in parent space, scaled to the duration of this transition.
    linear: Vec3,
    angular: Vec3,
    arc: Quat,
}

fn sanitize(input: &mut Local) {
    if !input.translation.is_finite() {
        input.translation = Vec3::ZERO;
    }
    if !input.scale.is_finite() {
        input.scale = Vec3::ONE;
    }
    if !input.rotation.is_normalized() {
        let len = input.rotation.length_squared();
        input.rotation = if len.is_finite() && len > 1e-12 {
            input.rotation.normalize()
        } else {
            Quat::IDENTITY
        };
    }
}

// Choose the short arc on entry. Follow its hemisphere as the target moves
// through 180 degrees or the source switches quaternion sign.
fn aligned(q: Quat, reference: Quat) -> Quat {
    let dot = q.dot(reference);
    // At exactly half a turn either direction is shortest. Pick the same
    // representative for q and -q, even when the scalar part is signed zero.
    if dot < 0. || (dot == 0. && q.to_array() < [0.; 4]) {
        -q
    } else {
        q
    }
}

impl Joint {
    fn new(last: Local) -> Self {
        Self {
            previous: last,
            last,
            start: last,
            linear: Vec3::ZERO,
            angular: Vec3::ZERO,
            arc: Quat::IDENTITY,
        }
    }

    fn begin(&mut self, target: Local, ratio: f32) {
        self.start = self.last;
        self.arc = aligned(
            self.start.rotation * target.rotation.conjugate(),
            Quat::IDENTITY,
        );
        let step = self.last.translation - self.previous.translation;
        let distance = self.last.translation.distance(target.translation);
        // The tangent basis peaks below 0.2. Bound extrapolation relative to
        // this joint's motion, independent of character units or rig scale.
        let limit = 2. * distance.max(step.length());
        self.linear = if limit.is_finite() {
            (step * ratio).clamp_length_max(limit)
        } else {
            Vec3::ZERO
        };
        let turn = self.last.rotation * self.previous.rotation.conjugate();
        self.angular =
            (aligned(turn, Quat::IDENTITY).to_scaled_axis() * ratio).clamp_length_max(PI);
    }

    fn sample(&mut self, target: &mut Local, weight: f32, tangent: f32) {
        let position =
            target.translation.lerp(self.start.translation, weight) + self.linear * tangent;
        if position.is_finite() {
            target.translation = position;
        }
        // Convex scale interpolation also handles zero and mirrored axes.
        target.scale = target.scale.lerp(self.start.scale, weight);
        self.arc = aligned(self.start.rotation * target.rotation.conjugate(), self.arc);
        let offset = Quat::from_scaled_axis(self.arc.to_scaled_axis() * weight);
        let spin = Quat::from_scaled_axis(self.angular * tangent);
        target.rotation = (spin * offset * target.rotation).normalize();
    }
}

impl Inertia {
    pub(crate) fn reset(&mut self) {
        self.joints.clear();
        self.sample_dt = 0.;
        self.elapsed = 0.;
        self.window = 0.;
    }

    /// `dt` is time since the last visual solve, including any skipped ticks.
    #[cfg(test)]
    pub(crate) fn apply(
        &mut self,
        pose: &mut [Local],
        dt: f32,
        changed: bool,
        duration: f32,
    ) -> f32 {
        self.apply_with_age(pose, dt, changed, dt, duration)
    }

    /// Apply inertial smoothing using `dt` since the previous visual solve and
    /// `change_age` since the upstream transition occurred (which may be
    /// smaller than `dt` when ticks were skipped under `stride > 1`).
    pub(crate) fn apply_with_age(
        &mut self,
        pose: &mut [Local],
        dt: f32,
        changed: bool,
        change_age: f32,
        duration: f32,
    ) -> f32 {
        if self.joints.len() != pose.len()
            || pose.is_empty()
            || !dt.is_finite()
            || dt < 0.
            || !change_age.is_finite()
            || change_age < 0.
            || !(0.01..=1.).contains(&duration)
        {
            self.reset();
            self.joints.extend(pose.iter_mut().map(|p| {
                sanitize(p);
                Joint::new(*p)
            }));
            return 0.;
        }

        if changed {
            self.window = f64::from(duration);
            self.elapsed = f64::from(change_age);
        } else if self.window > 0. {
            // Keep tick accumulation wider than the input. Intervals such as
            // 60 * (1/60) must expire on the last tick, including f32 rounding.
            self.elapsed += f64::from(dt);
        }
        if self.window > 0. && self.elapsed >= self.window * (1. - f64::from(f32::EPSILON)) {
            self.window = 0.;
            self.elapsed = 0.;
        }
        // Quintic Hermite bases on [0,1]. The correction starts with the
        // outgoing velocity and ends with zero value, velocity and acceleration.
        let t = if self.window > 0. {
            self.elapsed / self.window
        } else {
            1.
        };
        let tail = (1. - t).powi(3);
        let weight = (tail * (1. + 3. * t + 6. * t * t)) as f32;
        let tangent = (tail * t * (1. + 3. * t)) as f32;
        let ratio = if changed && self.window > 0. && self.sample_dt > 1e-6 {
            duration / self.sample_dt
        } else {
            0.
        };
        for (joint, input) in self.joints.iter_mut().zip(pose) {
            sanitize(input);
            if changed && self.window > 0. {
                joint.begin(*input, ratio);
            }
            if dt == 0. {
                // A second solve may supply either a freshly sampled input or
                // the previous output. Neither case may shift the two samples.
                if self.window > 0. {
                    *input = joint.last;
                }
                continue;
            }
            if self.window > 0. {
                joint.sample(input, weight, tangent);
            }
            joint.previous = joint.last;
            joint.last = *input;
        }
        if dt > 0. {
            self.sample_dt = dt;
        }
        weight
    }
}

#[cfg(test)]
mod tests {
    use super::{Inertia, Local};
    use glam::{Quat, Vec3};

    const DT: f32 = 1. / 60.;
    const WINDOW: f32 = 0.3;

    fn pose(x: f32, degrees: f32) -> Local {
        Local {
            translation: Vec3::X * x,
            rotation: Quat::from_rotation_y(degrees.to_radians()),
            scale: Vec3::ONE,
        }
    }

    fn step(state: &mut Inertia, mut input: Local, dt: f32, changed: bool) -> (Local, f32) {
        let weight = state.apply(std::slice::from_mut(&mut input), dt, changed, WINDOW);
        assert!((0.0..=1.0).contains(&weight));
        assert!(input.translation.is_finite() && input.scale.is_finite());
        assert!(input.rotation.is_normalized());
        (input, weight)
    }

    fn same(a: Local, b: Local) {
        assert!(a.translation.abs_diff_eq(b.translation, 1e-6));
        assert!(a.scale.abs_diff_eq(b.scale, 1e-6));
        assert!(
            a.rotation.abs_diff_eq(b.rotation, 1e-6) || a.rotation.abs_diff_eq(-b.rotation, 1e-6)
        );
    }

    #[test]
    fn transition_reduces_joint_jump_and_preserves_outgoing_velocity() {
        let mut state = Inertia::default();
        // The two displayed frames are two ticks apart. Only one tick has
        // elapsed since the last one. Both velocities must use the old interval.
        let mut before = pose(-0.02, -4.);
        let mut last = pose(0., 0.);
        let mut target = pose(0.8, 100.);
        let tilt = Quat::from_rotation_x(0.6);
        before.rotation *= tilt;
        last.rotation *= tilt;
        target.rotation *= tilt;
        target.scale = Vec3::splat(1.5);
        step(&mut state, before, 0., false);
        step(&mut state, last, 2. * DT, false);
        let (shown, weight) = step(&mut state, target, DT, true);
        let raw = last.rotation.angle_between(target.rotation).to_degrees();
        let smooth = last.rotation.angle_between(shown.rotation).to_degrees();
        println!("switch jump (deg) raw={raw:.3} inertial={smooth:.3}");
        assert!((raw - 100.).abs() < 0.01 && (smooth - 2.).abs() < 0.25);
        let turn = (shown.rotation * last.rotation.conjugate()).to_scaled_axis();
        assert!(turn.x.abs() < 1e-5 && turn.z.abs() < 1e-5 && turn.y > 0.);
        assert!((shown.translation.x - 0.01).abs() < 0.002);
        assert!(shown.scale.x > 1. && shown.scale.x < 1.01);
        assert!(weight > 0.95 && weight < 1.);
        // An equally large velocity in the other direction must survive too.
        let mut reverse = Inertia::default();
        step(&mut reverse, pose(0.02, 4.), 0., false);
        step(&mut reverse, pose(0., 0.), 2. * DT, false);
        let (shown, _) = step(&mut reverse, pose(0.8, 100.), DT, true);
        assert!(shown.translation.x < -0.007 && shown.rotation.y < -0.01);
    }

    #[test]
    fn repeated_solve_and_interruption_use_displayed_history() {
        let mut state = Inertia::default();
        let start = pose(0., 0.);
        let target = pose(1., 90.);
        step(&mut state, start, 0., false);
        step(&mut state, target, DT, true);
        let (shown, weight) = step(&mut state, target, 3. * DT, false);
        let mut once = state.clone();
        for input in [target, shown, target] {
            let (again, w) = step(&mut state, input, 0., false);
            same(shown, again);
            assert_eq!(weight, w);
        }
        let cut = pose(-1., -90.);
        let (restarted, w) = step(&mut state, cut, DT, true);
        let (control, cw) = step(&mut once, cut, DT, true);
        same(restarted, control);
        assert_eq!(w, cw);
        assert!(w > weight);
        assert!(restarted.translation.x > shown.translation.x);
        assert!(
            shown
                .rotation
                .angle_between(restarted.rotation)
                .to_degrees()
                < 6.
        );
        // A second switch at the same instant must not record a zero-length sample.
        let (instant, w) = step(&mut state, target, 0., true);
        same(instant, restarted);
        assert_eq!(w, 1.);
        for i in 0..120 {
            let (next, _) = step(&mut state, if i % 2 == 0 { cut } else { target }, DT, true);
            assert!(next.translation.x.abs() < 2.);
        }
    }

    #[test]
    fn shortest_arc_and_sign_flips_converge_to_the_live_pose() {
        let mut state = Inertia::default();
        step(&mut state, pose(0., 177.), 0., false);
        let mut last = pose(0., 179.);
        last.rotation = -last.rotation;
        step(&mut state, last, DT, false);
        let mut previous = last;
        let mut weight = 1.;
        for i in 1..=18 {
            let mut target = pose(0.02 * i as f32, -165. + i as f32);
            if i % 2 == 0 {
                target.rotation = -target.rotation;
            }
            let (shown, w) = step(&mut state, target, DT, i == 1);
            let turn = shown.rotation * previous.rotation.conjugate();
            let delta = (if turn.w < 0. { -turn } else { turn }).to_scaled_axis();
            assert!(delta.y.to_degrees() > -0.1 && delta.length().to_degrees() < 5.);
            assert!(w <= weight);
            previous = shown;
            weight = w;
            if i == 18 {
                assert_eq!(w, 0.);
                same(shown, target);
            }
        }
    }

    #[test]
    fn half_turn_is_independent_of_quaternion_sign() {
        let origin = pose(0., 0.);
        let mut a = Inertia::default();
        step(&mut a, origin, 0., false);
        let mut b = a.clone();
        let mut target = origin;
        target.rotation = Quat::from_xyzw(0., 1., 0., 0.);
        let (positive, _) = step(&mut a, target, WINDOW / 2., true);
        target.rotation = -target.rotation;
        let (negative, _) = step(&mut b, target, WINDOW / 2., true);
        same(positive, negative);
    }

    #[test]
    fn animated_target_crossing_half_turn_does_not_reverse_the_blend() {
        let mut state = Inertia::default();
        let mut previous = pose(0., 0.);
        step(&mut state, previous, 0., false);
        step(&mut state, pose(0., 179.), 0., true);
        for i in 1..=18 {
            let target = pose(0., 179. + 2. * i as f32);
            let (shown, _) = step(&mut state, target, DT, false);
            let turn = shown.rotation * previous.rotation.conjugate();
            let delta = (if turn.w < 0. { -turn } else { turn }).to_scaled_axis();
            assert!((0.0..25.).contains(&delta.y.to_degrees()));
            previous = shown;
        }
    }

    #[test]
    fn fixed_ticks_land_exactly_on_the_end_and_reuse_storage() {
        let mut state = Inertia::default();
        let mut joints = [pose(0., 0.); 20];
        state.apply(&mut joints, 0., false, 1.);
        let storage = state.joints.as_ptr();
        for i in 1..=60 {
            joints.fill(pose(1., 90.));
            let weight = state.apply(&mut joints, DT, i == 1, 1.);
            assert_eq!(state.joints.as_ptr(), storage);
            if i < 60 {
                assert!(weight > 0.);
            } else {
                assert_eq!(weight, 0.);
                same(joints[0], pose(1., 90.));
            }
        }
    }

    #[test]
    fn invalid_intervals_resize_and_reset_discard_stale_motion() {
        let a = pose(0., 0.);
        let b = pose(1., 85.);
        for dt in [WINDOW, 30., -1., f32::NAN, f32::INFINITY] {
            let mut state = Inertia::default();
            step(&mut state, a, 0., false);
            step(&mut state, b, DT, true);
            let (shown, w) = step(&mut state, b, dt, true);
            same(shown, b);
            assert_eq!(w, 0.);
        }
        let mut state = Inertia::default();
        step(&mut state, a, 0., false);
        step(&mut state, b, DT, true);
        let mut resized = [a, b];
        assert_eq!(state.apply(&mut resized, DT, true, WINDOW), 0.);
        same(resized[0], a);
        same(resized[1], b);
        let mut swapped = [b, a];
        assert!(state.apply(&mut swapped, DT, true, WINDOW) > 0.);
        state.reset();
        let mut fresh = [b, a];
        assert_eq!(state.apply(&mut fresh, DT, true, WINDOW), 0.);
        same(fresh[0], b);
        same(fresh[1], a);
        assert_eq!(state.apply(&mut [], DT, true, WINDOW), 0.);
    }

    #[test]
    fn degenerate_samples_and_tiny_intervals_cannot_poison_later_frames() {
        let mut state = Inertia::default();
        let broken = Local {
            translation: Vec3::splat(f32::NAN),
            rotation: Quat::from_xyzw(0., 0., 0., 0.),
            scale: Vec3::splat(f32::INFINITY),
        };
        step(&mut state, broken, 0., false);
        step(&mut state, pose(10., 175.), 1e-8, false);
        let target = pose(11., 160.);
        let (shown, _) = step(&mut state, target, 0.1, true);
        assert!((10.0..=11.0).contains(&shown.translation.x));
        assert!(shown.rotation.angle_between(target.rotation).to_degrees() < 15.);
        for duration in [0., -0.1, f32::NAN, f32::INFINITY] {
            let mut raw = [target];
            assert_eq!(state.apply(&mut raw, DT, true, duration), 0.);
            same(raw[0], target);
        }
    }

    #[test]
    fn strided_steady_ticks_preserve_history_for_short_duration_transitions() {
        let mut state = Inertia::default();
        let duration = 0.06;
        let stride_dt = 4. * DT; // 66.7 ms > 60 ms duration
        let mut p0 = [pose(0., 0.)];
        assert_eq!(state.apply_with_age(&mut p0, 0., false, 0., duration), 0.);
        // Steady-state strided solve where dt >= duration must retain joint history.
        let mut p1 = [pose(0.1, 10.)];
        assert_eq!(
            state.apply_with_age(&mut p1, stride_dt, false, stride_dt, duration),
            0.
        );
        // Transition occurred 1 tick ago even though 4 ticks elapsed since last solve.
        let target = pose(1.0, 100.);
        let mut shown = [target];
        let weight = state.apply_with_age(&mut shown, stride_dt, true, DT, duration);
        assert!(weight > 0.7 && weight < 1.0, "weight={weight}");
        assert!(shown[0].translation.x > 0.1 && shown[0].translation.x < 0.5);
        assert!(
            shown[0].rotation.angle_between(p1[0].rotation).to_degrees()
                < target.rotation.angle_between(p1[0].rotation).to_degrees() * 0.4
        );
    }
}
