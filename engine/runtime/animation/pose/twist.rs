//! Axial twist extraction and weighted distribution across twist helper bones.
use super::Skeleton;
use crate::{
    animation::schema::TwistRuleDef,
    foundation::{Error, Result, collections::HashSet, ensure},
    rig::Local,
};
use glam::{Quat, Vec3};

#[derive(Clone, Debug)]
pub struct TwistRig {
    rules: Vec<TwistRule>,
}

#[derive(Clone, Debug)]
struct TwistRule {
    source: usize,
    axis: Vec3,
    targets: Vec<TwistTarget>,
}

#[derive(Clone, Copy, Debug)]
struct TwistTarget {
    bone: usize,
    weight: f32,
}

impl TwistRig {
    pub fn bind(skeleton: &Skeleton, rules: &[TwistRuleDef]) -> Result<Self> {
        let mut bound = Vec::with_capacity(rules.len());
        for (index, rule) in rules.iter().enumerate() {
            let source = skeleton
                .resolve(&rule.source)
                .map_err(|e| Error(format!("twist rule {index}: {e}")))?;
            let axis = Vec3::from(rule.axis)
                .try_normalize()
                .ok_or_else(|| Error(format!("twist rule {index}: invalid twist axis")))?;
            ensure(
                !rule.targets.is_empty(),
                "twist rule requires at least one target",
            )?;
            let mut seen = HashSet::with_capacity(rule.targets.len());
            let mut targets = Vec::with_capacity(rule.targets.len());
            for target in &rule.targets {
                let bone = skeleton
                    .resolve(&target.bone)
                    .map_err(|e| Error(format!("twist rule {index}: {e}")))?;
                ensure(bone != source, "twist target cannot be the source bone")?;
                ensure(seen.insert(bone), "duplicate twist target bone in rule")?;
                ensure(
                    (-1.0..=1.0).contains(&target.weight),
                    "twist target weight must be within [-1, 1]",
                )?;
                targets.push(TwistTarget {
                    bone,
                    weight: target.weight,
                });
            }
            bound.push(TwistRule {
                source,
                axis,
                targets,
            });
        }
        Ok(Self { rules: bound })
    }

    pub fn apply(&self, skeleton: &Skeleton, local: &mut [Local]) -> Result<()> {
        ensure(
            local.len() == skeleton.rest.len(),
            "pose buffer size mismatch",
        )?;
        for rule in &self.rules {
            let source_rot = local[rule.source].rotation;
            ensure(source_rot.is_normalized(), "invalid pose rotation")?;
            let mut delta =
                (skeleton.rest[rule.source].rotation.conjugate() * source_rot).normalize();
            if delta.w < 0. {
                delta = -delta;
            }
            let theta = extract_twist_angle(delta, rule.axis);
            if theta == 0. {
                continue;
            }
            for target in &rule.targets {
                if target.weight == 0. {
                    continue;
                }
                let twist = Quat::from_axis_angle(rule.axis, theta * target.weight);
                local[target.bone].rotation = (local[target.bone].rotation * twist).normalize();
            }
        }
        Ok(())
    }
}

/// Decompose `delta = swing * twist` around unit `axis` and return the signed twist angle.
fn extract_twist_angle(delta: Quat, axis: Vec3) -> f32 {
    let proj = axis * delta.xyz().dot(axis);
    let twist = Quat::from_xyzw(proj.x, proj.y, proj.z, delta.w);
    let len_sq = twist.length_squared();
    if len_sq <= 1e-12 || !len_sq.is_finite() {
        return 0.;
    }
    let twist = twist.normalize();
    let sin_half = twist.xyz().dot(axis);
    2. * sin_half.atan2(twist.w)
}
