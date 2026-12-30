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
                    && limb.normal.is_none_or(|n| n.is_finite()),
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
            if let Some((upper, lower)) = self.limb_rotations(global, limb) {
                rotate(&mut local[limb.root], upper, limb.weight);
                rotate(&mut local[limb.mid], lower, limb.weight);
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

    fn parent_basis(&self, global: &[Mat4], bone: usize) -> Mat3 {
        self.rig.nodes[bone]
            .parent
            .map_or(Mat3::IDENTITY, |p| Mat3::from_mat4(global[p]))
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

    fn limb_rotations(&self, global: &[Mat4], limb: &Limb) -> Option<(Quat, Quat)> {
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
        let (to_mid, to_tip) = triangle(upper, lower, goal, pole)?;
        let first = swing(upper, to_mid)?;

        // Undo the full root correction on the new lower segment. Both deltas
        // then refer to the original locals and can be faded together in one FK pass.
        let to_parent = self.parent_basis(global, limb.mid).try_inverse()? * basis;
        let second = swing(to_parent * lower, to_parent * (first.conjugate() * to_tip))?;
        Some((first, second))
    }
}

fn swing(from: Vec3, to: Vec3) -> Option<Quat> {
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

/// Return two segment vectors, clamping both unreachable extremes without stretching.
fn triangle(upper: Vec3, lower: Vec3, goal: Vec3, pole: Vec3) -> Option<(Vec3, Vec3)> {
    let a = upper.length();
    let b = lower.length();
    let distance = goal.length();
    if a <= f32::EPSILON || b <= f32::EPSILON || !(a + b).is_finite() || !distance.is_finite() {
        return None;
    }
    // At the root there is no distinguished target axis. In particular, taking
    // the residual direction of an almost folded chain would amplify roundoff.
    if distance <= f32::EPSILON * (a + b) {
        let direction = pole.normalize_or(upper / a);
        return Some((direction * a, -direction * b));
    }
    let axis = goal / distance;
    if distance >= a + b {
        return Some((axis * a, axis * b));
    }
    if distance <= (a - b).abs() {
        let direction = if a > b { axis } else { -axis };
        return Some((direction * a, -direction * b));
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
    let along = (0.5 * (distance + (a - b) * (a + b) / distance)).clamp(-a, a);
    let height = ((a - along) * (a + along)).sqrt();
    let to_mid = axis * along + bend * height;
    Some((to_mid, goal - to_mid))
}
