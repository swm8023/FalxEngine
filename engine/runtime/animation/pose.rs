//! Immutable skeleton binding. Hot paths use rig indices and caller-owned pose buffers.
mod ik;
#[cfg(test)]
mod tests;

use super::schema::Mask;
use crate::{
    fileloader::cooked::{AnimationClipAsset, TrackProperty},
    foundation::{
        Error, Result,
        collections::{HashMap, HashSet},
        ensure,
    },
    rig::{Interpolation, Local, Node, Rig},
};
use glam::{Mat4, Quat, Vec3, Vec4};
pub use ik::{Aim, IkTargets, Limb};
use std::ops::Range;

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
