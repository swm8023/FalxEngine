//! Root motion is integrated in the actor's rotating frame. Repeating a turn
//! rotates the next stride too. Rejected displacement is never carried over.
use super::{Clip, Motion};
use glam::{Mat4, Quat, Vec3};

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
}

pub(crate) fn integrate(
    clip: &Clip,
    from: f64,
    to: f64,
    mut at: impl FnMut(f32) -> Motion,
) -> Motion {
    let duration = f64::from(clip.end - clip.start);
    if duration <= 0. || !from.is_finite() || !to.is_finite() || from == to {
        return Motion::default();
    }
    let split = |t: f64| {
        if clip.looping {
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
    integrate(clip, from, to, |time| {
        let keys = &clip.motion;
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
    })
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
