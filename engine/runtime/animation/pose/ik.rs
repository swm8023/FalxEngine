use super::Skeleton;
use crate::{
    foundation::{Result, ensure},
    rig::Local,
};
use glam::{Mat3, Mat4, Quat, Vec3};

#[derive(Clone, Debug, Default)]
pub struct IkTargets {
    pub aim: Vec<Aim>,
    pub limbs: Vec<Limb>,
}

#[derive(Clone, Copy, Debug)]
pub struct Aim {
    pub bone: usize,
    /// Local axis of the bone.
    pub axis: Vec3,
    /// Desired direction in character model space.
    pub direction: Vec3,
    pub weight: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Limb {
    pub root: usize,
    pub mid: usize,
    pub tip: usize,
    /// Desired wrist or ankle position in model space.
    pub target: Vec3,
    /// Model-space point on the preferred side of the elbow or knee.
    pub pole: Vec3,
    /// Optional model-space surface normal for the tip's local +Y axis.
    pub normal: Option<Vec3>,
    pub weight: f32,
    /// Soft knee extension damping zone fraction in `[0.0, 0.5]`. Zero preserves hard clamp.
    pub soft_limit: f32,
    /// Maximum uniform limb stretch multiplier in `[1.0, 2.0]`. `1.0` disables stretch.
    pub max_stretch: f32,
}

impl Skeleton {
    /// Apply constraints in order to the current FK pose. Refresh every affected
    /// subtree before the next constraint, including off-chain sockets and fingers.
    pub fn solve_ik(&self, local: &mut [Local], global: &mut [Mat4], ik: &IkTargets) -> Result<()> {
        self.check_buffers(local, global)?;
        for aim in &ik.aim {
            ensure(aim.bone < local.len(), "invalid aim bone")?;
            ensure(
                aim.weight.is_finite() && aim.axis.is_finite() && aim.direction.is_finite(),
                "invalid aim target",
            )?;
        }
        for limb in &ik.limbs {
            ensure(self.valid_limb_chain(limb), "invalid IK chain")?;
            ensure(
                limb.weight.is_finite()
                    && limb.target.is_finite()
                    && limb.pole.is_finite()
                    && limb.normal.is_none_or(|n| n.is_finite())
                    && (0.0..=0.5).contains(&limb.soft_limit)
                    && (1.0..=2.0).contains(&limb.max_stretch),
                "invalid IK target",
            )?;
        }
        for &aim in &ik.aim {
            self.aim(local, global, aim)?;
        }
        for limb in &ik.limbs {
            if limb.weight <= 0. {
                continue;
            }
            if let Some((upper, lower, stretch)) = self.limb_solve(global, limb) {
                rotate(&mut local[limb.root], upper, limb.weight);
                rotate(&mut local[limb.mid], lower, limb.weight);
                let applied_stretch = 1. + (stretch - 1.) * limb.weight.clamp(0., 1.);
                if (applied_stretch - 1.).abs() > f32::EPSILON {
                    self.scale_chain_translations(local, limb.root, limb.mid, applied_stretch);
                    self.scale_chain_translations(local, limb.mid, limb.tip, applied_stretch);
                }
                self.update(local, global, &self.order[self.subtrees[limb.root].clone()])?;
            }
            if let Some(direction) = limb.normal {
                self.aim(
                    local,
                    global,
                    Aim {
                        bone: limb.tip,
                        axis: Vec3::Y,
                        direction,
                        weight: limb.weight,
                    },
                )?;
            }
        }
        Ok(())
    }

    // Allow twist and other helper nodes between the three controlled joints.
    pub(in crate::animation) fn valid_limb_chain(&self, limb: &Limb) -> bool {
        self.descends(limb.mid, limb.root) && self.descends(limb.tip, limb.mid)
    }

    pub(in crate::animation) fn descends(&self, child: usize, ancestor: usize) -> bool {
        child != ancestor
            && child < self.order.len()
            && ancestor < self.order.len()
            && self.subtrees[ancestor].contains(&self.subtrees[child].start)
    }

    pub(super) fn parent_basis(&self, global: &[Mat4], bone: usize) -> Mat3 {
        self.rig.nodes[bone]
            .parent
            .map_or(Mat3::IDENTITY, |p| Mat3::from_mat4(global[p]))
    }

    fn scale_chain_translations(
        &self,
        local: &mut [Local],
        ancestor: usize,
        descendant: usize,
        factor: f32,
    ) {
        let mut at = descendant;
        while at != ancestor {
            local[at].translation *= factor;
            let Some(parent) = self.rig.nodes[at].parent else {
                break;
            };
            at = parent;
        }
    }

    fn aim(&self, local: &mut [Local], global: &mut [Mat4], aim: Aim) -> Result<()> {
        if aim.weight <= 0. {
            return Ok(());
        }
        let Some(inverse) = self.parent_basis(global, aim.bone).try_inverse() else {
            return Ok(());
        };
        let bone = &mut local[aim.bone];
        let from = bone.rotation * (bone.scale * aim.axis);
        if let Some(delta) = swing(from, inverse * aim.direction) {
            rotate(bone, delta, aim.weight);
            self.update(local, global, &self.order[self.subtrees[aim.bone].clone()])?;
        }
        Ok(())
    }

    fn limb_solve(&self, global: &[Mat4], limb: &Limb) -> Option<(Quat, Quat, f32)> {
        let root = global[limb.root].w_axis.truncate();
        let mid = global[limb.mid].w_axis.truncate();
        let tip = global[limb.tip].w_axis.truncate();
        // Remove inherited scale and orientation before solving the triangle.
        let basis = self.parent_basis(global, limb.root);
        let inverse = basis.try_inverse()?;
        let upper = inverse * (mid - root);
        let lower = inverse * (tip - mid);
        let goal = inverse * (limb.target - root);
        let pole = inverse * (limb.pole - root);
        let (to_mid, to_tip, stretch) =
            triangle(upper, lower, goal, pole, limb.soft_limit, limb.max_stretch)?;
        let first = swing(upper, to_mid)?;

        // Undo the full root correction on the new lower segment. Both deltas
        // then refer to the original locals and can be faded together in one FK pass.
        let to_parent = self.parent_basis(global, limb.mid).try_inverse()? * basis;
        let second = swing(to_parent * lower, to_parent * (first.conjugate() * to_tip))?;
        Some((first, second, stretch))
    }
}

pub(super) fn swing(from: Vec3, to: Vec3) -> Option<Quat> {
    let from = from.try_normalize()?;
    let to = to.try_normalize()?;
    let cos = from.dot(to);
    // The dot can round to +/-1 while the cross still captures a small correction.
    // Use the complementary half-angle formula near a half turn to avoid 1 + cos.
    let (v, w) = if cos >= 0. {
        (from.cross(to), 1. + cos)
    } else {
        // Cancel opposite components before the cross product. Normalizing
        // cross(from, to) directly here can amplify its rounding error.
        let cross = from.cross(from + to);
        let sin = cross.length();
        if sin <= f32::EPSILON {
            (from.any_orthonormal_vector(), 0.)
        } else {
            (cross * ((1. - cos) / sin), sin)
        }
    };
    Some(Quat::from_xyzw(v.x, v.y, v.z, w).normalize())
}

fn rotate(bone: &mut Local, delta: Quat, weight: f32) {
    let rotation = if weight >= 1. {
        delta
    } else {
        Quat::IDENTITY.slerp(delta, weight)
    };
    bone.rotation = (rotation * bone.rotation).normalize();
}

/// Return two segment vectors and uniform stretch multiplier, applying optional
/// C¹ soft-IK reach compression and uniform stretch beyond full reach.
fn triangle(
    upper: Vec3,
    lower: Vec3,
    goal: Vec3,
    pole: Vec3,
    soft_limit: f32,
    max_stretch: f32,
) -> Option<(Vec3, Vec3, f32)> {
    let a = upper.length();
    let b = lower.length();
    let max_len = a + b;
    let distance = goal.length();
    if a <= f32::EPSILON || b <= f32::EPSILON || !max_len.is_finite() || !distance.is_finite() {
        return None;
    }
    // At the root there is no distinguished target axis. In particular, taking
    // the residual direction of an almost folded chain would amplify roundoff.
    if distance <= f32::EPSILON * max_len {
        let direction = pole.normalize_or(upper / a);
        return Some((direction * a, -direction * b, 1.));
    }
    let axis = goal / distance;
    let stretch = if max_stretch > 1. && distance > max_len {
        (distance / max_len).min(max_stretch)
    } else {
        1.
    };
    let a_eff = a * stretch;
    let b_eff = b * stretch;
    let max_eff = a_eff + b_eff;

    let d_eff = if soft_limit > 0. {
        let soft_start = (max_len * (1. - soft_limit)).max((a - b).abs());
        if distance > soft_start {
            let span = max_len - soft_start;
            let compressed = soft_start + span * (1. - (-(distance - soft_start) / span).exp());
            compressed * stretch
        } else {
            distance
        }
    } else {
        distance
    };

    if d_eff >= max_eff {
        return Some((axis * a_eff, axis * b_eff, stretch));
    }
    if d_eff <= (a_eff - b_eff).abs() {
        let direction = if a_eff > b_eff { axis } else { -axis };
        return Some((direction * a_eff, -direction * b_eff, stretch));
    }

    // Near a collinear pole preserve the current bend. For a straight limb
    // choose a deterministic perpendicular to avoid normalizing roundoff noise.
    let project = |v: Vec3| {
        let side = v.reject_from_normalized(axis);
        if side.length_squared() > v.length_squared() * 1e-10 {
            side.try_normalize()
        } else {
            None
        }
    };
    let bend = project(pole)
        .or_else(|| project(upper))
        .unwrap_or_else(|| axis.any_orthonormal_vector());
    let along = (0.5 * (d_eff + (a_eff - b_eff) * max_eff / d_eff)).clamp(-a_eff, a_eff);
    let height = ((a_eff - along) * (a_eff + along)).sqrt();
    let to_mid = axis * along + bend * height;
    let eff_goal = axis * d_eff;
    Some((to_mid, eff_goal - to_mid, stretch))
}
