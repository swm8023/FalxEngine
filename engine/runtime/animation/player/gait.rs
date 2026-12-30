//! Adapt locomotion in model space. Resolve all skeleton paths once at bind.
use super::{IkTargets, Local, Mat4, Quat, Result, Skeleton, Vec3, ensure};
use crate::animation::{Limb, PoseNodeKind};

pub(super) struct GaitRig {
    pelvis: usize,
    spine: usize,
    legs: Vec<Limb>,
    pub stride: f32,
    pub yaw: f32,
}

impl GaitRig {
    pub fn bind(skel: &Skeleton, node: &PoseNodeKind) -> Result<Self> {
        let PoseNodeKind::Gait {
            pelvis,
            spine,
            legs,
            stride,
            yaw,
            ..
        } = node
        else {
            unreachable!()
        };
        let pelvis = skel.resolve(pelvis)?;
        let spine = skel.resolve(spine)?;
        ensure(
            skel.descends(spine, pelvis),
            "gait spine must descend from the pelvis",
        )?;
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
            };
            let overlap = |a, b| a == b || skel.descends(a, b) || skel.descends(b, a);
            ensure(
                skel.valid_limb_chain(&limb)
                    && skel.descends(limb.root, pelvis)
                    && !overlap(limb.root, spine)
                    && !bound.iter().any(|other| overlap(limb.root, other.root)),
                "gait requires independent spine and ordered leg chains under the pelvis",
            )?;
            bound.push(limb);
        }
        Ok(Self {
            pelvis,
            spine,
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
            // Swing the pelvis in model space, then restore the original spine
            // orientation even if the imported rig has helper nodes between them.
            let parent = parent_rotation(skel, local, self.pelvis);
            let spine = parent_rotation(skel, local, self.spine) * local[self.spine].rotation;
            let hip = &mut local[self.pelvis];
            hip.rotation = (parent.conjugate() * turn * parent * hip.rotation).normalize();
            local[self.spine].rotation =
                (parent_rotation(skel, local, self.spine).conjugate() * spine).normalize();
        }
        if stride == 1. {
            return Ok(());
        }
        skel.fk(local, global)?;
        let pivot = global[self.pelvis].w_axis.truncate();
        let forward = turn * Vec3::Z;
        scratch.limbs.clear();
        let mut rotations = [Quat::IDENTITY; 2];
        for (i, mut leg) in self.legs.iter().copied().enumerate() {
            let ankle = global[leg.tip].w_axis.truncate();
            let reach = (ankle - pivot).dot(forward);
            leg.target = ankle + forward * (reach * (stride - 1.));
            leg.pole = pivot + turn * (leg.pole - pivot);
            rotations[i] = parent_rotation(skel, local, leg.tip) * local[leg.tip].rotation;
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
