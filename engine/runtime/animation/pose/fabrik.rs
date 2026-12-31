//! Multi-bone FABRIK inverse kinematics solver with per-joint cone and hinge angular limits.
use super::{Skeleton, clamp_cone, ik::swing};
use crate::{
    animation::schema::{FabrikChainDef, JointLimitKind},
    foundation::{Error, Result, collections::HashSet, ensure},
    rig::Local,
};
use glam::{Mat4, Quat, Vec3};
use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JointLimit {
    Cone {
        axis: Vec3,
        max_angle: f32,
    },
    Hinge {
        axis: Vec3,
        min_angle: f32,
        max_angle: f32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct FabrikChain {
    pub bones: Vec<usize>,
    pub target: Vec3,
    pub max_iterations: u32,
    pub tolerance: f32,
    pub limits: Vec<(usize, JointLimit)>,
    pub weight: f32,
}

impl FabrikChain {
    pub fn bind(skeleton: &Skeleton, def: &FabrikChainDef) -> Result<Self> {
        let name = def.name.trim();
        ensure(!name.is_empty(), "FABRIK chain requires a non-empty name")?;
        ensure(
            def.bones.len() >= 2,
            "FABRIK chain requires at least two bones",
        )?;
        let target = Vec3::from(def.target);
        ensure(target.is_finite(), "FABRIK target must be finite")?;
        ensure(
            def.max_iterations >= 1,
            "FABRIK max_iterations must be at least 1",
        )?;
        ensure(
            def.tolerance.is_finite() && def.tolerance >= 0.,
            "FABRIK tolerance must be finite and non-negative",
        )?;
        ensure(
            (0.0..=1.0).contains(&def.weight),
            "FABRIK weight must be within [0, 1]",
        )?;

        let mut bones = Vec::with_capacity(def.bones.len());
        for bone_name in &def.bones {
            let idx = skeleton
                .resolve(bone_name)
                .map_err(|e| Error(format!("FABRIK {name:?}: {e}")))?;
            bones.push(idx);
        }
        for pair in bones.windows(2) {
            if !skeleton.descends(pair[1], pair[0]) {
                return Err(Error(format!(
                    "FABRIK {name:?}: bones must form a strictly descending chain"
                )));
            }
        }

        let mut seen_limits = HashSet::with_capacity(def.limits.len());
        let mut limits = Vec::with_capacity(def.limits.len());
        for limit in &def.limits {
            let bone = skeleton
                .resolve(&limit.bone)
                .map_err(|e| Error(format!("FABRIK {name:?}: {e}")))?;
            ensure(
                bones.contains(&bone),
                "FABRIK joint limit bone must belong to the chain",
            )?;
            ensure(
                seen_limits.insert(bone),
                "duplicate FABRIK joint limit on the same bone",
            )?;
            let bound_limit = match limit.kind {
                JointLimitKind::Cone { axis, max_angle } => {
                    let axis = Vec3::from(axis)
                        .try_normalize()
                        .ok_or_else(|| Error(format!("FABRIK {name:?}: invalid cone axis")))?;
                    ensure(
                        (0.0..=PI).contains(&max_angle),
                        "FABRIK cone max_angle must be within [0, pi]",
                    )?;
                    JointLimit::Cone { axis, max_angle }
                }
                JointLimitKind::Hinge {
                    axis,
                    min_angle,
                    max_angle,
                } => {
                    let axis = Vec3::from(axis)
                        .try_normalize()
                        .ok_or_else(|| Error(format!("FABRIK {name:?}: invalid hinge axis")))?;
                    ensure(
                        (-PI..=PI).contains(&min_angle)
                            && (-PI..=PI).contains(&max_angle)
                            && min_angle <= max_angle,
                        "FABRIK hinge angles must be within [-pi, pi] with min_angle <= max_angle",
                    )?;
                    JointLimit::Hinge {
                        axis,
                        min_angle,
                        max_angle,
                    }
                }
            };
            limits.push((bone, bound_limit));
        }

        Ok(Self {
            bones,
            target,
            max_iterations: def.max_iterations,
            tolerance: def.tolerance,
            limits,
            weight: def.weight,
        })
    }
}

impl Skeleton {
    /// Solve one or more multi-bone FABRIK chains in order, refreshing each
    /// affected subtree so downstream chains observe updated FK transforms.
    pub fn solve_fabrik(
        &self,
        local: &mut [Local],
        global: &mut [Mat4],
        chains: &[FabrikChain],
    ) -> Result<()> {
        self.check_buffers(local, global)?;
        for chain in chains {
            self.validate_fabrik_chain(chain)?;
        }
        for chain in chains {
            if chain.weight <= 0. {
                continue;
            }
            self.solve_fabrik_chain(local, global, chain)?;
        }
        Ok(())
    }

    fn validate_fabrik_chain(&self, chain: &FabrikChain) -> Result<()> {
        ensure(
            chain.bones.len() >= 2,
            "FABRIK chain requires at least two bones",
        )?;
        ensure(
            chain.target.is_finite()
                && chain.tolerance.is_finite()
                && chain.tolerance >= 0.
                && (0.0..=1.0).contains(&chain.weight),
            "invalid FABRIK chain parameters",
        )?;
        for &bone in &chain.bones {
            ensure(bone < self.order.len(), "invalid FABRIK bone index")?;
        }
        for pair in chain.bones.windows(2) {
            ensure(
                self.descends(pair[1], pair[0]),
                "FABRIK bones must form a strictly descending chain",
            )?;
        }
        for &(bone, limit) in &chain.limits {
            ensure(
                chain.bones.contains(&bone),
                "FABRIK joint limit bone must belong to the chain",
            )?;
            match limit {
                JointLimit::Cone { axis, max_angle } => {
                    ensure(
                        axis.is_finite()
                            && axis.try_normalize().is_some()
                            && (0.0..=PI).contains(&max_angle),
                        "invalid FABRIK cone limit",
                    )?;
                }
                JointLimit::Hinge {
                    axis,
                    min_angle,
                    max_angle,
                } => {
                    ensure(
                        axis.is_finite()
                            && axis.try_normalize().is_some()
                            && (-PI..=PI).contains(&min_angle)
                            && (-PI..=PI).contains(&max_angle)
                            && min_angle <= max_angle,
                        "invalid FABRIK hinge limit",
                    )?;
                }
            }
        }
        Ok(())
    }

    fn solve_fabrik_chain(
        &self,
        local: &mut [Local],
        global: &mut [Mat4],
        chain: &FabrikChain,
    ) -> Result<()> {
        let n = chain.bones.len();
        let m = n - 1;
        let root_bone = chain.bones[0];
        let root_pos = global[root_bone].w_axis.truncate();
        let parent0_basis = self.parent_basis(global, root_bone);
        let Some(parent0_inv) = parent0_basis.try_inverse() else {
            return Ok(());
        };

        let mut pos: Vec<Vec3> = chain
            .bones
            .iter()
            .map(|&b| parent0_inv * (global[b].w_axis.truncate() - root_pos))
            .collect();
        let target_p = parent0_inv * (chain.target - root_pos);
        if !target_p.is_finite() {
            return Ok(());
        }

        let mut lengths = Vec::with_capacity(m);
        let mut orig_dirs = Vec::with_capacity(m);
        let mut total_len = 0_f32;
        for k in 0..m {
            let seg = pos[k + 1] - pos[k];
            let len = seg.length();
            if len <= f32::EPSILON || !len.is_finite() {
                return Ok(());
            }
            lengths.push(len);
            orig_dirs.push(seg / len);
            total_len += len;
        }

        let b0_parent = self.rig.nodes[root_bone].parent;
        let mut init_parent_rot = Vec::with_capacity(m);
        let mut init_bone_rot = Vec::with_capacity(m);
        let mut between_rot = Vec::with_capacity(m);
        for k in 0..m {
            let b_k = chain.bones[k];
            let p_rot = if k == 0 {
                Quat::IDENTITY
            } else {
                self.relative_rotation(local, self.rig.nodes[b_k].parent.unwrap(), b0_parent)
            };
            let b_rot = self.relative_rotation(local, b_k, b0_parent);
            init_parent_rot.push(p_rot);
            init_bone_rot.push(b_rot);
        }
        for k in 0..m {
            let between = if k + 1 < m {
                (init_bone_rot[k].conjugate() * init_parent_rot[k + 1]).normalize()
            } else {
                Quat::IDENTITY
            };
            between_rot.push(between);
        }

        // Precompute per-segment limits and hinge zero-angle reference directions in each bone's parent space.
        let mut seg_limits: Vec<Option<(JointLimit, Vec3)>> = vec![None; m];
        for k in 0..m {
            let b_k = chain.bones[k];
            if let Some(&(_, limit)) = chain.limits.iter().find(|&&(b, _)| b == b_k) {
                let normalized_limit = match limit {
                    JointLimit::Cone { axis, max_angle } => JointLimit::Cone {
                        axis: axis.normalize(),
                        max_angle,
                    },
                    JointLimit::Hinge {
                        axis,
                        min_angle,
                        max_angle,
                    } => JointLimit::Hinge {
                        axis: axis.normalize(),
                        min_angle,
                        max_angle,
                    },
                };
                let ref_dir = match normalized_limit {
                    JointLimit::Cone { axis, .. } => axis,
                    JointLimit::Hinge { axis, .. } => {
                        let rest_seg = self.rest_segment_in_parent(b_k, chain.bones[k + 1]);
                        rest_seg
                            .reject_from_normalized(axis)
                            .try_normalize()
                            .or_else(|| {
                                (init_parent_rot[k].conjugate() * orig_dirs[k])
                                    .reject_from_normalized(axis)
                                    .try_normalize()
                            })
                            .unwrap_or_else(|| axis.any_orthonormal_vector())
                    }
                };
                seg_limits[k] = Some((normalized_limit, ref_dir));
            }
        }

        let tip_error = |tip_p: Vec3| (root_pos + parent0_basis * tip_p).distance(chain.target);

        // Break exact collinear singularity when target lies strictly inside chain reach.
        if m >= 2 && tip_error(pos[n - 1]) > chain.tolerance && target_p.length() < total_len {
            let line_dir = orig_dirs[0];
            let collinear = orig_dirs[1..]
                .iter()
                .all(|&d| d.cross(line_dir).length_squared() < 1e-10)
                && target_p.cross(line_dir).length_squared() < 1e-10 * target_p.length_squared();
            if collinear {
                let nudge_dir = match seg_limits[0] {
                    Some((
                        JointLimit::Hinge {
                            axis,
                            min_angle,
                            max_angle,
                        },
                        ref_dir,
                    )) => {
                        let mid = 0.5 * (min_angle + max_angle);
                        let test = if mid.abs() > 1e-3 {
                            mid
                        } else if max_angle.abs() > min_angle.abs() {
                            max_angle
                        } else {
                            min_angle
                        };
                        Quat::from_axis_angle(axis, test) * ref_dir
                    }
                    _ => line_dir.any_orthonormal_vector(),
                };
                for (p, &len) in pos[1..n - 1].iter_mut().zip(&lengths[..m - 1]) {
                    *p += nudge_dir * (1e-3 * len);
                }
            }
        }

        for _ in 0..chain.max_iterations {
            if tip_error(pos[n - 1]) <= chain.tolerance && seg_limits.iter().all(Option::is_none) {
                break;
            }

            // Forward pass: pull tip to target and walk back toward root.
            pos[n - 1] = target_p;
            for k in (0..m).rev() {
                let dir = (pos[k] - pos[k + 1])
                    .try_normalize()
                    .unwrap_or(-orig_dirs[k]);
                pos[k] = pos[k + 1] + dir * lengths[k];
            }

            // Backward pass: pin root, walk toward tip, and enforce per-joint limits.
            pos[0] = Vec3::ZERO;
            let mut cur_parent_rot = Quat::IDENTITY;
            for k in 0..m {
                let delta_parent = (cur_parent_rot * init_parent_rot[k].conjugate()).normalize();
                let default_dir = (delta_parent * orig_dirs[k]).normalize();
                let mut dir = (pos[k + 1] - pos[k]).try_normalize().unwrap_or(default_dir);

                if let Some((limit, ref_dir_local)) = seg_limits[k] {
                    dir = apply_joint_limit(dir, cur_parent_rot, limit, ref_dir_local);
                }

                pos[k + 1] = pos[k] + dir * lengths[k];
                let step_swing = swing(default_dir, dir).unwrap_or(Quat::IDENTITY);
                let cur_bone_rot = (step_swing * delta_parent * init_bone_rot[k]).normalize();
                cur_parent_rot = (cur_bone_rot * between_rot[k]).normalize();
            }

            if tip_error(pos[n - 1]) <= chain.tolerance {
                break;
            }
        }

        // Convert solved joint positions back into local swing rotations.
        let orig_local_rots: Vec<Quat> = chain.bones[..m]
            .iter()
            .map(|&b| local[b].rotation)
            .collect();
        for k in 0..m {
            let b_k = chain.bones[k];
            let b_next = chain.bones[k + 1];
            let cur_from = global[b_next].w_axis.truncate() - global[b_k].w_axis.truncate();
            let desired = parent0_basis * (pos[k + 1] - pos[k]);
            let Some(inv) = self.parent_basis(global, b_k).try_inverse() else {
                continue;
            };
            if let Some(delta) = swing(inv * cur_from, inv * desired) {
                local[b_k].rotation = (delta * local[b_k].rotation).normalize();
                self.update(local, global, &self.order[self.subtrees[b_k].clone()])?;
            }
        }

        if chain.weight < 1. {
            for (&b, orig) in chain.bones[..m].iter().zip(orig_local_rots) {
                local[b].rotation = orig.slerp(local[b].rotation, chain.weight).normalize();
            }
            self.update(local, global, &self.order[self.subtrees[root_bone].clone()])?;
        }
        Ok(())
    }

    fn relative_rotation(&self, local: &[Local], bone: usize, stop_at: Option<usize>) -> Quat {
        let mut rot = Quat::IDENTITY;
        let mut at = Some(bone);
        while let Some(i) = at {
            if Some(i) == stop_at {
                break;
            }
            rot = local[i].rotation * rot;
            at = self.rig.nodes[i].parent;
        }
        rot.normalize()
    }

    fn rest_segment_in_parent(&self, bone: usize, child: usize) -> Vec3 {
        let mut point = Vec3::ZERO;
        let mut at = child;
        while at != bone {
            let t = self.rest[at];
            point = t.translation + t.rotation * (t.scale * point);
            let Some(parent) = self.rig.nodes[at].parent else {
                break;
            };
            at = parent;
        }
        let t = self.rest[bone];
        t.rotation * (t.scale * point)
    }
}

fn apply_joint_limit(dir: Vec3, parent_rot: Quat, limit: JointLimit, ref_dir_local: Vec3) -> Vec3 {
    match limit {
        JointLimit::Cone { axis, max_angle } => {
            let cone_axis = (parent_rot * axis).normalize();
            clamp_cone(dir, cone_axis, max_angle)
        }
        JointLimit::Hinge {
            axis,
            min_angle,
            max_angle,
        } => {
            let hinge_axis = (parent_rot * axis).normalize();
            let ref_dir = (parent_rot * ref_dir_local)
                .reject_from_normalized(hinge_axis)
                .try_normalize()
                .unwrap_or_else(|| hinge_axis.any_orthonormal_vector());
            let proj = dir
                .reject_from_normalized(hinge_axis)
                .try_normalize()
                .unwrap_or(ref_dir);
            let sin_a = hinge_axis.dot(ref_dir.cross(proj));
            let cos_a = ref_dir.dot(proj);
            let clamped = sin_a.atan2(cos_a).clamp(min_angle, max_angle);
            (Quat::from_axis_angle(hinge_axis, clamped) * ref_dir).normalize()
        }
    }
}
