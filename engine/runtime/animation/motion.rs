//! Root motion is integrated in the actor's rotating frame. Repeating a turn
//! rotates the next stride too. Rejected displacement is never carried over.
use super::{Clip, Motion};
use glam::{Mat4, Quat, Vec3};
use std::f32::consts::{PI, TAU};

fn shortest_angle_delta(from: f32, to: f32) -> f32 {
    let mut delta = (to - from) % TAU;
    if delta > PI {
        delta -= TAU;
    } else if delta < -PI {
        delta += TAU;
    }
    delta
}

impl Motion {
    pub(crate) fn compose(self, next: Self) -> Self {
        let v = Quat::from_rotation_y(self.yaw) * Vec3::from(next.translation);
        Self {
            translation: (Vec3::from(self.translation) + v).to_array(),
            yaw: self.yaw + next.yaw,
        }
    }

    pub(crate) fn inverse(self) -> Self {
        Self {
            translation: (Quat::from_rotation_y(-self.yaw) * -Vec3::from(self.translation))
                .to_array(),
            yaw: -self.yaw,
        }
    }

    pub fn scale(self, weight: f32) -> Self {
        if !weight.is_finite() {
            return Self::default();
        }
        Self {
            translation: (Vec3::from(self.translation) * weight).to_array(),
            yaw: self.yaw * weight,
        }
    }

    /// Renormalize positive finite weights and blend 3D translation and yaw.
    /// Yaw blends along the shortest arc relative to the dominant contributor,
    /// preserving continuous multi-turn angles when inputs agree in winding.
    pub fn blend_weighted(contributions: &[(Motion, f32)]) -> Motion {
        let mut total = 0.0_f64;
        let mut anchor_weight = -1.0_f32;
        let mut anchor_yaw = 0.0_f32;
        for &(motion, weight) in contributions {
            if !weight.is_finite()
                || weight <= 0.
                || !Vec3::from(motion.translation).is_finite()
                || !motion.yaw.is_finite()
            {
                continue;
            }
            total += f64::from(weight);
            if weight > anchor_weight {
                anchor_weight = weight;
                anchor_yaw = motion.yaw;
            }
        }
        if total <= 0. {
            return Motion::default();
        }
        let mut translation = [0.0_f64; 3];
        let mut yaw_offset = 0.0_f64;
        for &(motion, weight) in contributions {
            if !weight.is_finite()
                || weight <= 0.
                || !Vec3::from(motion.translation).is_finite()
                || !motion.yaw.is_finite()
            {
                continue;
            }
            let nw = f64::from(weight) / total;
            translation[0] += f64::from(motion.translation[0]) * nw;
            translation[1] += f64::from(motion.translation[1]) * nw;
            translation[2] += f64::from(motion.translation[2]) * nw;
            yaw_offset += f64::from(shortest_angle_delta(anchor_yaw, motion.yaw)) * nw;
        }
        Motion {
            translation: [
                translation[0] as f32,
                translation[1] as f32,
                translation[2] as f32,
            ],
            yaw: (f64::from(anchor_yaw) + yaw_offset) as f32,
        }
    }

    fn repeated(mut self, n: i64) -> Self {
        if n < 0 {
            self = self.inverse();
        }
        let mut n = n.unsigned_abs();
        let mut t = Self::default();
        while n > 0 {
            if n & 1 == 1 {
                t = t.compose(self);
            }
            self = self.compose(self);
            n >>= 1;
        }
        t
    }

    pub(crate) fn planar(matrix: Mat4) -> Self {
        let p = matrix.w_axis;
        let z = matrix.z_axis;
        Self {
            translation: [p.x, 0., p.z],
            yaw: z.x.atan2(z.z),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn spatial(matrix: Mat4) -> Self {
        let p = matrix.w_axis;
        let z = matrix.z_axis;
        Self {
            translation: [p.x, p.y, p.z],
            yaw: z.x.atan2(z.z),
        }
    }
}

pub(crate) fn sample_motion_keys(clip: &Clip, time: f32) -> Motion {
    let keys = &clip.motion;
    if keys.is_empty() {
        return Motion::default();
    }
    let i = keys.partition_point(|k| k.time <= time).saturating_sub(1);
    let a = &keys[i];
    let b = &keys[(i + 1).min(keys.len() - 1)];
    let alpha = if a.time < b.time {
        ((time - a.time) / (b.time - a.time)).clamp(0., 1.)
    } else {
        0.
    };
    Motion {
        translation: Vec3::from(a.translation)
            .lerp(b.translation.into(), alpha)
            .to_array(),
        yaw: a.yaw + (b.yaw - a.yaw) * alpha,
    }
}

pub(crate) fn integrate(clip: &Clip, from: f64, to: f64, at: impl FnMut(f32) -> Motion) -> Motion {
    integrate_looping(clip, from, to, clip.looping, at)
}

pub(crate) fn integrate_looping(
    clip: &Clip,
    from: f64,
    to: f64,
    looping: bool,
    mut at: impl FnMut(f32) -> Motion,
) -> Motion {
    let duration = f64::from(clip.end - clip.start);
    if duration <= 0. || !from.is_finite() || !to.is_finite() || from == to {
        return Motion::default();
    }
    let split = |t: f64| {
        if looping {
            ((t / duration).floor() as i64, t.rem_euclid(duration) as f32)
        } else {
            (0, t.clamp(0., duration) as f32)
        }
    };
    let (a, start) = split(from);
    let (b, end) = split(to);
    let left = at(start).inverse();
    if a == b {
        return left.compose(at(end));
    }
    let cycle = at(duration as f32).compose(at(0.).inverse());
    left.compose(cycle.repeated(b.saturating_sub(a)))
        .compose(at(end))
}

/// Integrate authored trajectory keys over an unwrapped interval, in seconds.
/// Key yaw values are continuous radians. Reverse playback yields the inverse transform.
pub fn motion_delta(clip: &Clip, from: f64, to: f64) -> Motion {
    if clip.motion.is_empty() {
        return Motion::default();
    }
    integrate(clip, from, to, |time| sample_motion_keys(clip, time))
}

#[test]
fn turning_root_composes_strides_and_inverts_across_wraps() {
    let clip: Clip = serde_json::from_value(serde_json::json!({
        "name":"turn", "asset":crate::fileloader::uid::AssetUid([3;16]), "end":1.0,
        "motion":[{"time":0,"translation":[0,0,0]},
                  {"time":1,"translation":[0,0,1],"yaw":std::f32::consts::FRAC_PI_2}]
    }))
    .unwrap();
    let stride = motion_delta(&clip, 0., 2.);
    assert!(Vec3::from(stride.translation).distance(Vec3::new(1., 0., 1.)) < 1e-5);
    let back = motion_delta(&clip, 2.25, -0.125);
    let forth = motion_delta(&clip, -0.125, 2.25);
    let identity = back.compose(forth);
    assert!(identity.yaw.abs() < 1e-5 && Vec3::from(identity.translation).length() < 1e-5);
}

#[test]
fn scale_and_blend_weighted_renormalize_3d_translation_and_shortest_yaw() {
    let a = Motion {
        translation: [1., 2., 3.],
        yaw: 0.4,
    };
    let scaled = a.scale(0.5);
    assert!(Vec3::from(scaled.translation).distance(Vec3::new(0.5, 1., 1.5)) < 1e-6);
    assert!((scaled.yaw - 0.2).abs() < 1e-6);
    assert_eq!(a.scale(f32::NAN), Motion::default());

    assert_eq!(Motion::blend_weighted(&[]), Motion::default());
    assert_eq!(
        Motion::blend_weighted(&[(a, 0.), (a, -1.), (a, f32::NAN)]),
        Motion::default()
    );

    // Non-normalized weights renormalize cleanly across all 3 axes and yaw.
    let b = Motion {
        translation: [5., 6., 7.],
        yaw: 0.8,
    };
    let blended = Motion::blend_weighted(&[(a, 1.), (b, 3.)]);
    assert!(Vec3::from(blended.translation).distance(Vec3::new(4., 5., 6.)) < 1e-5);
    assert!((blended.yaw - 0.7).abs() < 1e-5);

    // Wrapping across +-pi takes the shortest arc instead of averaging through 0.
    let left = Motion {
        translation: [0., 0., 1.],
        yaw: 3.0,
    };
    let right = Motion {
        translation: [0., 0., 1.],
        yaw: -3.0,
    };
    let mid = Motion::blend_weighted(&[(left, 0.5), (right, 0.5)]);
    assert!((mid.yaw.abs() - PI).abs() < 1e-5, "mid.yaw={}", mid.yaw);

    // Continuous multi-turn angles keep their winding when blending nearby turns.
    let spin_a = Motion {
        translation: [0.; 3],
        yaw: TAU + 0.1,
    };
    let spin_b = Motion {
        translation: [0.; 3],
        yaw: TAU + 0.3,
    };
    let spin_mid = Motion::blend_weighted(&[(spin_a, 0.5), (spin_b, 0.5)]);
    assert!((spin_mid.yaw - (TAU + 0.2)).abs() < 1e-5);
}
