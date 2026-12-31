//! Adapt locomotion in model space. Resolve all skeleton paths once at bind.
use super::{IkTargets, Local, Mat4, Quat, Result, Skeleton, Vec3, ensure};
use crate::animation::{Limb, PoseNodeKind};
use smallvec::SmallVec;

pub(crate) const MAX_LEGS: usize = 8;

pub(super) struct GaitRig {
    pub pelvis: usize,
    /// Ordered descending spine chain under pelvis with normalized weights summing to 1.
    spines: Vec<(usize, f32)>,
    legs: Vec<Limb>,
    pub stride: f32,
    pub yaw: f32,
}

impl GaitRig {
    pub fn bind(skel: &Skeleton, node: &PoseNodeKind) -> Result<Self> {
        let PoseNodeKind::Gait {
            pelvis,
            spine,
            spines,
            legs,
            stride,
            yaw,
            ..
        } = node
        else {
            unreachable!()
        };
        ensure(
            (1..=MAX_LEGS).contains(&legs.len()),
            "gait requires between 1 and 8 leg chains",
        )?;
        ensure(
            stride.is_finite() && yaw.is_finite(),
            "gait stride and yaw must be finite",
        )?;
        let pelvis = skel.resolve(pelvis)?;
        let bound_spines = if !spines.is_empty() {
            let mut resolved = Vec::with_capacity(spines.len());
            let mut weight_sum = 0_f32;
            for entry in spines {
                ensure(
                    entry.weight.is_finite() && entry.weight >= 0.,
                    "gait spine weight must be finite and non-negative",
                )?;
                let bone = skel.resolve(&entry.bone)?;
                resolved.push((bone, entry.weight));
                weight_sum += entry.weight;
            }
            ensure(
                weight_sum.is_finite() && weight_sum > 0.,
                "gait spine weights must sum to a positive value",
            )?;
            ensure(
                skel.descends(resolved[0].0, pelvis),
                "gait spine chain must descend from the pelvis",
            )?;
            for pair in resolved.windows(2) {
                ensure(
                    skel.descends(pair[1].0, pair[0].0),
                    "gait spines must form an ordered descending chain under the pelvis",
                )?;
            }
            for (_, w) in &mut resolved {
                *w /= weight_sum;
            }
            resolved
        } else {
            let s = skel.resolve(spine)?;
            ensure(
                skel.descends(s, pelvis),
                "gait spine must descend from the pelvis",
            )?;
            vec![(s, 1.)]
        };

        let overlap = |a, b| a == b || skel.descends(a, b) || skel.descends(b, a);
        let mut bound: Vec<Limb> = Vec::with_capacity(legs.len());
        for leg in legs {
            let limb = Limb {
                root: skel.resolve(&leg.thigh)?,
                mid: skel.resolve(&leg.shin)?,
                tip: skel.resolve(&leg.ankle)?,
                pole: leg.pole.into(),
                target: Vec3::ZERO,
                normal: None,
                weight: 1.,
                soft_limit: 0.,
                max_stretch: 1.,
            };
            ensure(limb.pole.is_finite(), "invalid gait knee pole")?;
            ensure(
                skel.valid_limb_chain(&limb)
                    && skel.descends(limb.root, pelvis)
                    && bound_spines
                        .iter()
                        .all(|&(spine_bone, _)| !overlap(limb.root, spine_bone))
                    && !bound.iter().any(|other| overlap(limb.root, other.root)),
                "gait requires independent spines and ordered leg chains under the pelvis",
            )?;
            bound.push(limb);
        }
        Ok(Self {
            pelvis,
            spines: bound_spines,
            legs: bound,
            stride: *stride,
            yaw: *yaw,
        })
    }

    pub fn apply(
        &self,
        skel: &Skeleton,
        local: &mut [Local],
        global: &mut [Mat4],
        scratch: &mut IkTargets,
        settings: (f32, f32),
    ) -> Result<()> {
        let (stride, yaw) = settings;
        if yaw == 0. && stride == 1. {
            return Ok(());
        }
        let turn = Quat::from_rotation_y(yaw);
        if yaw != 0. {
            // Swing the pelvis in model space, then distribute counter-yaw across the
            // ordered spine chain so each spine bone absorbs its normalized share and
            // the top spine restores the upper body's original model-space orientation.
            let orig_spines: SmallVec<[Quat; 4]> = self
                .spines
                .iter()
                .map(|&(bone, _)| {
                    (parent_rotation(skel, local, bone) * local[bone].rotation).normalize()
                })
                .collect();
            let parent = parent_rotation(skel, local, self.pelvis);
            let hip = &mut local[self.pelvis];
            hip.rotation = (parent.conjugate() * turn * parent * hip.rotation).normalize();

            let last = self.spines.len() - 1;
            let mut absorbed = 0_f32;
            for (i, (&(bone, weight), &orig)) in self.spines.iter().zip(&orig_spines).enumerate() {
                absorbed = if i == last {
                    1.
                } else {
                    (absorbed + weight).min(1.)
                };
                let remaining = Quat::from_rotation_y(yaw * (1. - absorbed));
                let target = (remaining * orig).normalize();
                local[bone].rotation =
                    (parent_rotation(skel, local, bone).conjugate() * target).normalize();
            }
        }
        if stride == 1. {
            return Ok(());
        }
        skel.fk(local, global)?;
        let pivot = global[self.pelvis].w_axis.truncate();
        let forward = turn * Vec3::Z;
        scratch.limbs.clear();
        let mut rotations: SmallVec<[Quat; MAX_LEGS]> = SmallVec::with_capacity(self.legs.len());
        for mut leg in self.legs.iter().copied() {
            let ankle = global[leg.tip].w_axis.truncate();
            let reach = (ankle - pivot).dot(forward);
            leg.target = ankle + forward * (reach * (stride - 1.));
            leg.pole = pivot + turn * (leg.pole - pivot);
            rotations.push(
                (parent_rotation(skel, local, leg.tip) * local[leg.tip].rotation).normalize(),
            );
            scratch.limbs.push(leg);
        }
        skel.solve_ik(local, global, scratch)?;
        for (leg, q) in scratch.limbs.iter().zip(rotations) {
            local[leg.tip].rotation =
                (parent_rotation(skel, local, leg.tip).conjugate() * q).normalize();
        }
        Ok(())
    }
}

// Accumulate the rotation chain directly. Decomposing a matrix after
// nonuniform inherited scale can turn shear into a spurious rotation.
fn parent_rotation(skel: &Skeleton, local: &[Local], bone: usize) -> Quat {
    let mut rot = Quat::IDENTITY;
    let mut at = skel.rig.nodes[bone].parent;
    while let Some(i) = at {
        rot = local[i].rotation * rot;
        at = skel.rig.nodes[i].parent;
    }
    rot.normalize()
}
