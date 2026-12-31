//! Immutable skeleton binding. Hot paths use rig indices and caller-owned pose buffers.
mod fabrik;
mod ik;
mod spring;
#[cfg(test)]
mod tests;
mod twist;

use super::schema::{BoneModifyDef, BoneModifyMode, BoneSpace, Mask};
use crate::{
    fileloader::cooked::{AnimationClipAsset, TrackProperty},
    foundation::{
        Error, Result,
        collections::{HashMap, HashSet},
        ensure,
    },
    rig::{Interpolation, Local, Node, Rig},
};
pub use fabrik::{FabrikChain, JointLimit};
use glam::{Mat4, Quat, Vec3, Vec4};
pub use ik::{Aim, IkTargets, Limb};
pub use spring::{SpringBoneRig, SpringBoneState};
use std::ops::Range;
pub use twist::TwistRig;

#[derive(Clone, Debug)]
pub struct Skeleton {
    pub rig: Rig,
    pub rest: Vec<Local>,
    by_name: HashMap<String, Vec<usize>>,
    // Depth-first traversal. Every subtree occupies a contiguous range of order.
    order: Vec<usize>,
    subtrees: Vec<Range<usize>>,
}

fn reference(node: &Node) -> Result<Local> {
    let translation = Vec3::from(node.translation);
    let rotation = Quat::from_array(node.rotation);
    let scale = Vec3::from(node.scale);
    if !translation.is_finite() || !scale.is_finite() || !rotation.is_normalized() {
        return Err(Error(format!(
            "invalid reference transform on {}",
            node.name
        )));
    }
    Ok(Local {
        translation,
        rotation,
        scale,
    })
}

impl Skeleton {
    pub fn new(rig: &Rig) -> Result<Self> {
        let topological = rig.order()?;
        let count = topological.len();
        ensure(count > 0, "empty skeleton")?;
        let rest = rig.nodes.iter().map(reference).collect::<Result<_>>()?;
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::with_capacity(count);

        // Compute subtree sizes bottom up. Each parent then reserves one contiguous
        // span for each direct child, even if imported indices interleave the branches.
        let mut sizes = vec![1; count];
        for &i in topological.iter().rev() {
            if let Some(p) = rig.nodes[i].parent {
                let size = sizes[i];
                sizes[p] += size;
            }
        }
        let mut order = vec![0; count];
        let mut subtrees = vec![0..0; count];
        let mut next_root = 0;
        for i in topological {
            let node = &rig.nodes[i];
            by_name.entry(node.name.clone()).or_default().push(i);
            let cursor = match node.parent {
                Some(p) => &mut subtrees[p].end,
                None => &mut next_root,
            };
            let start = *cursor;
            *cursor += sizes[i];
            order[start] = i;
            subtrees[i] = start..start + 1;
        }
        Ok(Self {
            rig: rig.clone(),
            rest,
            by_name,
            order,
            subtrees,
        })
    }

    fn unique(&self, name: &str, matches: impl Fn(usize) -> bool) -> Result<usize> {
        let mut candidates = self
            .by_name
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&i| matches(i));
        let Some(i) = candidates.next() else {
            return Err(Error(format!("unknown bone {name:?}")));
        };
        if candidates.next().is_some() {
            return Err(Error(format!("ambiguous bone {name:?}")));
        }
        Ok(i)
    }

    /// A unique short name or a complete, case-sensitive path from a root.
    pub fn resolve(&self, bone: &str) -> Result<usize> {
        if bone.split('/').any(|name| name.trim().is_empty()) {
            return Err(Error(format!("invalid bone path {bone:?}")));
        }
        let Some((path, name)) = bone.rsplit_once('/') else {
            return self.unique(bone, |_| true);
        };
        self.unique(name, |i| {
            let mut parent = self.rig.nodes[i].parent;
            for part in path.rsplit('/') {
                let Some(p) = parent else { return false };
                if self.rig.nodes[p].name != part {
                    return false;
                }
                parent = self.rig.nodes[p].parent;
            }
            parent.is_none()
        })
        .map_err(|e| Error(format!("{bone}: {e}")))
    }

    /// Node indices only describe the source import. Resolve once against this rig,
    /// including for tracks whose old index happens to be in range.
    pub fn bind(&self, clip: &AnimationClipAsset) -> Result<Vec<usize>> {
        clip.validate()?;
        ensure(clip.duration > 0., "empty animation duration")?;
        let mut channels = HashSet::with_capacity(clip.tracks.len());
        let mut targets = Vec::with_capacity(clip.tracks.len());
        for track in &clip.tracks {
            let i = self
                .resolve(&track.target_node)
                .map_err(|e| Error(format!("{}: {e}", clip.name)))?;
            if !channels.insert((i, track.property)) {
                return Err(Error(format!(
                    "{}: duplicate {:?} channel on {}",
                    clip.name, track.property, track.target_node
                )));
            }
            match track.property {
                TrackProperty::RotationEuler => {
                    return Err(Error("unexpected Euler track in rig".into()));
                }
                TrackProperty::RotationQuat => {
                    // Cubic keys store tangent, value, tangent. Only the value is a rotation.
                    let (offset, stride) = if track.interpolation == Interpolation::Cubic {
                        (1, 3)
                    } else {
                        (0, 1)
                    };
                    for key in track.values.iter().skip(offset).step_by(stride) {
                        let length = Quat::from_array(*key).length_squared();
                        ensure(
                            length.is_finite() && length > 0.,
                            "invalid animation quaternion",
                        )?;
                    }
                }
                _ => {}
            }
            targets.push(i);
        }
        Ok(targets)
    }

    /// Joint indices follow the mesh's palette order. Check each involved ancestor
    /// once, including non-joint helpers. Inverse bind matrices belong to the mesh.
    pub fn remap(&self, mesh: &Rig, skin: usize) -> Result<Vec<usize>> {
        let skin = mesh
            .skins
            .get(skin)
            .ok_or_else(|| Error("invalid skin index".into()))?;
        let order = mesh.order()?;
        let mut needed = vec![false; order.len()];
        for &j in &skin.joints {
            ensure(!needed[j], "duplicate skin joint")?;
            needed[j] = true;
        }
        for &i in order.iter().rev() {
            if needed[i]
                && let Some(p) = mesh.nodes[i].parent
            {
                needed[p] = true;
            }
        }

        let mut mapped = vec![0; order.len()];
        let mut siblings = HashMap::with_capacity(order.len());
        for i in order {
            let node = &mesh.nodes[i];
            if let Some(other) = siblings.insert((node.parent, node.name.as_str()), i)
                && (needed[i] || needed[other])
            {
                return Err(Error(format!("ambiguous mesh bone {:?}", node.name)));
            }
            if !needed[i] {
                continue;
            }
            ensure(
                !node.name.trim().is_empty() && !node.name.contains('/'),
                "invalid mesh bone name",
            )?;
            let parent = node.parent.map(|p| mapped[p]);
            let j = self.unique(&node.name, |j| self.rig.nodes[j].parent == parent)?;
            let a = self.rest[j];
            let b = reference(node)?;
            const EPS: f32 = 1e-4;
            if !a.translation.abs_diff_eq(b.translation, EPS)
                || !a.scale.abs_diff_eq(b.scale, EPS)
                || !(a.rotation.abs_diff_eq(b.rotation, EPS)
                    || a.rotation.abs_diff_eq(-b.rotation, EPS))
            {
                return Err(Error(format!(
                    "incompatible reference pose for {}",
                    node.name
                )));
            }
            mapped[i] = j;
        }
        Ok(skin.joints.iter().map(|&i| mapped[i]).collect())
    }

    /// Each bone inherits its closest explicit ancestor's weight, independent of
    /// branch declaration order. An explicit zero cuts out a subtree.
    pub fn mask(&self, mask: &Mask) -> Result<Vec<f32>> {
        let mut weights = vec![-1.; self.order.len()];
        for branch in &mask.branches {
            let i = self.resolve(&branch.bone)?;
            ensure(
                (0.0..=1.0).contains(&branch.weight),
                "invalid branch weight",
            )?;
            ensure(weights[i] < 0., "duplicate mask branch")?;
            weights[i] = branch.weight;
        }
        for &i in &self.order {
            if weights[i] < 0. {
                weights[i] = self.rig.nodes[i].parent.map_or(0., |p| weights[p]);
            }
        }
        Ok(weights)
    }

    /// Sample at absolute source seconds using the target table returned by bind.
    pub fn sample(
        &self,
        clip: &AnimationClipAsset,
        targets: &[usize],
        time: f32,
        out: &mut [Local],
    ) -> Result<()> {
        ensure(time.is_finite(), "non-finite animation time")?;
        ensure(
            targets.len() == clip.tracks.len() && out.len() == self.rest.len(),
            "pose binding size mismatch",
        )?;
        out.copy_from_slice(&self.rest);
        for (track, &i) in clip.tracks.iter().zip(targets) {
            let bone = out
                .get_mut(i)
                .ok_or_else(|| Error("invalid bound bone index".into()))?;
            let stride = if track.interpolation == Interpolation::Cubic {
                3
            } else {
                1
            };
            ensure(
                !track.times.is_empty() && track.values.len() == stride * track.times.len(),
                "invalid animation keys",
            )?;
            let v = Vec4::from_array(track.sample(time));
            ensure(v.is_finite(), "invalid animation sample")?;
            match track.property {
                TrackProperty::Translation => bone.translation = v.truncate(),
                TrackProperty::Scale => bone.scale = v.truncate(),
                TrackProperty::RotationQuat => bone.rotation = Quat::from_array(v.to_array()),
                TrackProperty::RotationEuler => {
                    return Err(Error("unexpected Euler track in rig".into()));
                }
            }
        }
        Ok(())
    }

    pub fn fk(&self, local: &[Local], global: &mut [Mat4]) -> Result<()> {
        self.check_buffers(local, global)?;
        self.update(local, global, &self.order)
    }

    fn check_buffers(&self, local: &[Local], global: &[Mat4]) -> Result<()> {
        ensure(
            local.len() == self.order.len() && global.len() == self.order.len(),
            "pose buffer size mismatch",
        )
    }

    fn update(&self, local: &[Local], global: &mut [Mat4], indices: &[usize]) -> Result<()> {
        for &i in indices {
            let t = local[i];
            ensure(t.rotation.is_normalized(), "invalid pose rotation")?;
            let m = Mat4::from_scale_rotation_translation(t.scale, t.rotation, t.translation);
            global[i] = self.rig.nodes[i].parent.map_or(m, |p| global[p] * m);
            ensure(global[i].is_finite(), "invalid pose transform")?;
        }
        Ok(())
    }

    pub(super) fn parent_rotation(&self, local: &[Local], bone: usize) -> Quat {
        let mut rot = Quat::IDENTITY;
        let mut at = self.rig.nodes[bone].parent;
        while let Some(i) = at {
            rot = local[i].rotation * rot;
            at = self.rig.nodes[i].parent;
        }
        rot.normalize()
    }

    /// Apply procedural local or model-space bone overrides in order, refreshing each
    /// affected subtree so downstream operations observe the updated FK matrices.
    pub fn apply_bone_overrides(
        &self,
        local: &mut [Local],
        global: &mut [Mat4],
        ops: &[BoneOverride],
    ) -> Result<()> {
        self.check_buffers(local, global)?;
        for op in ops {
            ensure(op.bone < local.len(), "invalid bone override index")?;
            ensure(
                (0.0..=1.0).contains(&op.weight)
                    && op.translation.is_none_or(|t| t.is_finite())
                    && op
                        .rotation
                        .is_none_or(|q| q.is_finite() && q.length_squared() > 1e-10)
                    && op.scale.is_none_or(|s| s.is_finite()),
                "invalid bone override parameters",
            )?;
        }
        for op in ops {
            let w = op.weight;
            if w <= 0. || (op.translation.is_none() && op.rotation.is_none() && op.scale.is_none())
            {
                continue;
            }
            match op.space {
                BoneSpace::Local => {
                    let bone = &mut local[op.bone];
                    match op.mode {
                        BoneModifyMode::Replace => {
                            if let Some(t) = op.translation {
                                bone.translation = bone.translation.lerp(t, w);
                            }
                            if let Some(r) = op.rotation {
                                bone.rotation = bone.rotation.slerp(r.normalize(), w).normalize();
                            }
                            if let Some(s) = op.scale {
                                bone.scale = bone.scale.lerp(s, w);
                            }
                        }
                        BoneModifyMode::Add => {
                            if let Some(t) = op.translation {
                                bone.translation += t * w;
                            }
                            if let Some(r) = op.rotation {
                                let delta = Quat::IDENTITY.slerp(r.normalize(), w);
                                bone.rotation = (bone.rotation * delta).normalize();
                            }
                            if let Some(s) = op.scale {
                                bone.scale += s * w;
                            }
                        }
                    }
                }
                BoneSpace::Model => {
                    let parent_mat = self.rig.nodes[op.bone]
                        .parent
                        .map_or(Mat4::IDENTITY, |p| global[p]);
                    if let Some(t) = op.translation
                        && let Some(parent_inv) = parent_mat.try_inverse()
                    {
                        let cur_pos = global[op.bone].w_axis.truncate();
                        let target_pos = match op.mode {
                            BoneModifyMode::Replace => cur_pos.lerp(t, w),
                            BoneModifyMode::Add => cur_pos + t * w,
                        };
                        let local_t = parent_inv.transform_point3(target_pos);
                        if local_t.is_finite() {
                            local[op.bone].translation = local_t;
                        }
                    }
                    if let Some(r) = op.rotation {
                        let parent_rot = self.parent_rotation(local, op.bone);
                        let cur_rot = (parent_rot * local[op.bone].rotation).normalize();
                        let r = r.normalize();
                        let target_rot = match op.mode {
                            BoneModifyMode::Replace => cur_rot.slerp(r, w).normalize(),
                            BoneModifyMode::Add => {
                                (Quat::IDENTITY.slerp(r, w) * cur_rot).normalize()
                            }
                        };
                        local[op.bone].rotation = (parent_rot.conjugate() * target_rot).normalize();
                    }
                    if let Some(s) = op.scale {
                        // Refresh this bone's matrix if rotation changed so axis lengths match the new basis.
                        let current_mat = if op.rotation.is_some() {
                            let b = local[op.bone];
                            parent_mat
                                * Mat4::from_scale_rotation_translation(
                                    b.scale,
                                    b.rotation,
                                    b.translation,
                                )
                        } else {
                            global[op.bone]
                        };
                        let cur_scale = Vec3::new(
                            current_mat.x_axis.truncate().length(),
                            current_mat.y_axis.truncate().length(),
                            current_mat.z_axis.truncate().length(),
                        );
                        let target_scale = match op.mode {
                            BoneModifyMode::Replace => cur_scale.lerp(s, w),
                            BoneModifyMode::Add => cur_scale + s * w,
                        };
                        for axis in 0..3 {
                            if cur_scale[axis] > f32::EPSILON {
                                local[op.bone].scale[axis] *= target_scale[axis] / cur_scale[axis];
                            } else {
                                local[op.bone].scale[axis] = target_scale[axis];
                            }
                        }
                    }
                }
            }
            self.update(local, global, &self.order[self.subtrees[op.bone].clone()])?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoneOverride {
    pub bone: usize,
    pub space: BoneSpace,
    pub mode: BoneModifyMode,
    pub translation: Option<Vec3>,
    pub rotation: Option<Quat>,
    pub scale: Option<Vec3>,
    pub weight: f32,
}

impl BoneOverride {
    pub fn bind(skeleton: &Skeleton, def: &BoneModifyDef) -> Result<Self> {
        let bone = skeleton.resolve(&def.bone)?;
        ensure(
            (0.0..=1.0).contains(&def.weight),
            "invalid bone override weight",
        )?;
        let translation = def
            .translation
            .map(|t| -> Result<Vec3> {
                let v = Vec3::from(t);
                ensure(v.is_finite(), "non-finite bone override translation")?;
                Ok(v)
            })
            .transpose()?;
        let rotation = def
            .rotation
            .map(|r| -> Result<Quat> {
                let q = Quat::from_array(r);
                ensure(
                    q.is_finite() && q.length_squared() > 1e-10,
                    "invalid bone override rotation",
                )?;
                Ok(q.normalize())
            })
            .transpose()?;
        let scale = def
            .scale
            .map(|s| -> Result<Vec3> {
                let v = Vec3::from(s);
                ensure(v.is_finite(), "non-finite bone override scale")?;
                Ok(v)
            })
            .transpose()?;
        Ok(Self {
            bone,
            space: def.space,
            mode: def.mode,
            translation,
            rotation,
            scale,
            weight: def.weight,
        })
    }
}

/// Clamp unit direction `dir` within a cone of half-angle `max_angle` around unit `axis`.
pub(super) fn clamp_cone(dir: Vec3, axis: Vec3, max_angle: f32) -> Vec3 {
    let cos = axis.dot(dir).clamp(-1., 1.);
    if cos >= max_angle.cos() {
        return dir;
    }
    if max_angle <= 0. {
        return axis;
    }
    let perp = dir
        .reject_from_normalized(axis)
        .try_normalize()
        .unwrap_or_else(|| axis.any_orthonormal_vector());
    let (sin_a, cos_a) = max_angle.sin_cos();
    (axis * cos_a + perp * sin_a).normalize()
}

/// Blend local TRS with a normalized layer weight. For additive layers, apply
/// rotation in the bone's reference frame and scale relative to each rest axis.
pub fn blend(
    base: &mut [Local],
    layer: &[Local],
    rest: &[Local],
    weight: f32,
    mask: Option<&[f32]>,
    additive: bool,
) {
    if !weight.is_finite()
        || weight <= 0.
        || base.len() != layer.len()
        || (additive && base.len() != rest.len())
        || mask.is_some_and(|m| m.len() != base.len())
    {
        return;
    }
    let weight = weight.min(1.);
    if !additive && weight == 1. && mask.is_none() {
        base.copy_from_slice(layer);
        return;
    }
    for (i, (a, b)) in base.iter_mut().zip(layer).enumerate() {
        let w = weight * mask.map_or(1., |m| m[i].clamp(0., 1.));
        if w <= 0. || !w.is_finite() {
            continue;
        }
        if additive {
            let reference = rest[i];
            a.translation += (b.translation - reference.translation) * w;
            let delta = reference.rotation.conjugate() * b.rotation;
            a.rotation = (a.rotation * Quat::IDENTITY.slerp(delta, w)).normalize();
            for axis in 0..3 {
                let r = reference.scale[axis];
                let factor = if r.abs() > f32::EPSILON {
                    a.scale[axis] / r
                } else {
                    1.
                };
                a.scale[axis] += (b.scale[axis] - r) * factor * w;
            }
        } else if w == 1. {
            *a = *b;
        } else {
            a.translation = a.translation.lerp(b.translation, w);
            a.scale = a.scale.lerp(b.scale, w);
            a.rotation = a.rotation.slerp(b.rotation, w).normalize();
        }
    }
}

/// Apply an additive layer whose rotation delta is composed in character model space
/// before converting back to local space (UE5 Mesh-Space Additive / AimOffset semantics).
/// Translation and scale use standard local rest-relative additive blending.
pub fn blend_mesh_space_additive(
    skeleton: &Skeleton,
    base: &mut [Local],
    layer: &[Local],
    rest: &[Local],
    weight: f32,
    mask: Option<&[f32]>,
) {
    let count = skeleton.order.len();
    if !weight.is_finite()
        || weight <= 0.
        || base.len() != count
        || layer.len() != count
        || rest.len() != count
        || mask.is_some_and(|m| m.len() != count)
    {
        return;
    }
    let weight = weight.min(1.);
    let mut rest_global_rot = vec![Quat::IDENTITY; count];
    let mut layer_global_rot = vec![Quat::IDENTITY; count];
    let mut base_global_rot = vec![Quat::IDENTITY; count];
    let mut target_global_rot = vec![Quat::IDENTITY; count];
    let mut dirty = vec![false; count];

    for &i in &skeleton.order {
        let parent = skeleton.rig.nodes[i].parent;
        let rest_parent = parent.map_or(Quat::IDENTITY, |p| rest_global_rot[p]);
        let layer_parent = parent.map_or(Quat::IDENTITY, |p| layer_global_rot[p]);
        let base_parent = parent.map_or(Quat::IDENTITY, |p| base_global_rot[p]);
        let target_parent = parent.map_or(Quat::IDENTITY, |p| target_global_rot[p]);

        rest_global_rot[i] = (rest_parent * rest[i].rotation).normalize();
        layer_global_rot[i] = (layer_parent * layer[i].rotation).normalize();
        base_global_rot[i] = (base_parent * base[i].rotation).normalize();

        let w = weight * mask.map_or(1., |m| m[i].clamp(0., 1.));
        let parent_dirty = parent.is_some_and(|p| dirty[p]);
        if (!w.is_finite() || w <= 0.) && !parent_dirty {
            target_global_rot[i] = base_global_rot[i];
            continue;
        }
        dirty[i] = true;

        if w.is_finite() && w > 0. {
            let delta_mesh = (layer_global_rot[i] * rest_global_rot[i].conjugate()).normalize();
            target_global_rot[i] =
                (Quat::IDENTITY.slerp(delta_mesh, w) * base_global_rot[i]).normalize();

            let reference = rest[i];
            let b = layer[i];
            let a = &mut base[i];
            a.translation += (b.translation - reference.translation) * w;
            for axis in 0..3 {
                let r = reference.scale[axis];
                let factor = if r.abs() > f32::EPSILON {
                    a.scale[axis] / r
                } else {
                    1.
                };
                a.scale[axis] += (b.scale[axis] - r) * factor * w;
            }
        } else {
            target_global_rot[i] = base_global_rot[i];
        }

        base[i].rotation = (target_parent.conjugate() * target_global_rot[i]).normalize();
    }
}
