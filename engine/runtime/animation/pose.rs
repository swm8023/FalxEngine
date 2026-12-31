//! Immutable skeleton binding. Hot paths use rig indices and caller-owned pose buffers.
mod fabrik;
mod ik;
mod spring;
#[cfg(test)]
mod tests;
mod twist;

use super::schema::{BoneModifyDef, BoneModifyMode, BoneSpace, Mask};
use crate::{
    fileloader::{
        clip_codec::TrackEncoding,
        cooked::{AnimationClipAsset, SampleCursor, TrackProperty},
    },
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
use std::f32::consts::FRAC_1_SQRT_2;
use std::ops::Range;
pub use twist::TwistRig;

#[derive(Clone, Debug)]
pub struct Skeleton {
    pub rig: Rig,
    pub rest: Vec<Local>,
    pub parents: Vec<i32>,
    pub rest_t: Vec<Vec3>,
    pub rest_r: Vec<Quat>,
    pub rest_s: Vec<Vec3>,
    pub depth: Vec<u16>,
    pub bone_lod: Vec<u8>,
    by_name: HashMap<String, Vec<usize>>,
    // Depth-first traversal. Every subtree occupies a contiguous range of order.
    order: Vec<usize>,
    subtrees: Vec<Range<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoneNameClass {
    FineDistal,
    Core,
    Other,
}

fn bone_name_tokens(name: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let bytes = name.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if !bytes[i].is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < len && bytes[i].is_ascii_alphabetic() {
            let prev_lower = bytes[i - 1].is_ascii_lowercase();
            let curr_upper = bytes[i].is_ascii_uppercase();
            let acronym_end = bytes[i - 1].is_ascii_uppercase()
                && curr_upper
                && i + 1 < len
                && bytes[i + 1].is_ascii_lowercase();
            if (prev_lower && curr_upper) || acronym_end {
                break;
            }
            i += 1;
        }
        tokens.push(name[start..i].to_ascii_lowercase());
    }
    tokens
}

fn classify_bone_name(name: &str, is_leaf: bool, depth: u16) -> BoneNameClass {
    let tokens = bone_name_tokens(name);
    let has_any = |candidates: &[&str]| tokens.iter().any(|t| candidates.contains(&t.as_str()));
    if has_any(&[
        "finger", "fingers", "thumb", "thumbs", "pinky", "toe", "toes", "eyelid", "eyelids", "lid",
        "eyebrow", "eyebrows", "brow", "brows", "eyelash", "lash", "lashes", "lip", "lips", "jaw",
        "cheek", "tongue", "nostril", "hair", "hairs", "ponytail", "bangs", "cloth", "ribbon",
        "ribbons", "tassel", "cape", "skirt", "ear", "ears",
    ]) {
        return BoneNameClass::FineDistal;
    }
    if has_any(&["tail"]) && (is_leaf || depth >= 5 || has_any(&["tip", "tips", "end", "nub"])) {
        return BoneNameClass::FineDistal;
    }
    if has_any(&["index", "middle", "ring", "metacarpal", "phalanx"])
        && (depth >= 3 || has_any(&["hand", "finger"]))
    {
        return BoneNameClass::FineDistal;
    }
    if has_any(&[
        "root", "pelvis", "hip", "hips", "spine", "chest", "torso", "waist", "abdomen", "neck",
        "head", "clavicle", "collar", "shoulder", "arm", "upperarm", "forearm", "elbow", "wrist",
        "hand", "thigh", "upperleg", "leg", "knee", "shin", "calf", "lowerleg", "ankle", "foot",
        "feet",
    ]) {
        return BoneNameClass::Core;
    }
    BoneNameClass::Other
}

fn derive_bone_lod(
    rig: &Rig,
    topological: &[usize],
    parents: &[i32],
    depth: &[u16],
    sizes: &[usize],
) -> Vec<u8> {
    let count = topological.len();
    let has_skins = !rig.skins.is_empty();
    let mut skin_used = vec![false; count];
    for skin in &rig.skins {
        for &j in &skin.joints {
            if j < count {
                skin_used[j] = true;
            }
        }
    }
    for &i in topological.iter().rev() {
        let p = parents[i];
        if skin_used[i] && p >= 0 {
            skin_used[p as usize] = true;
        }
    }

    let classes: Vec<BoneNameClass> = rig
        .nodes
        .iter()
        .zip(sizes)
        .zip(depth)
        .map(|((node, &size), &d)| classify_bone_name(&node.name, size == 1, d))
        .collect();

    // Keep ancestors of core bones at LOD 0 unless explicitly classified as fine distal.
    let mut core_chain = vec![false; count];
    for &i in topological.iter().rev() {
        if matches!(classes[i], BoneNameClass::Core) {
            core_chain[i] = true;
        }
        let p = parents[i];
        if core_chain[i]
            && p >= 0
            && !matches!(classes[p as usize], BoneNameClass::FineDistal)
        {
            core_chain[p as usize] = true;
        }
    }

    let mut bone_lod = vec![0u8; count];
    for &i in topological {
        let p = parents[i];
        let is_root = p < 0;
        let is_leaf = sizes[i] == 1;
        let d = depth[i];
        let raw = if is_root {
            0
        } else if matches!(classes[i], BoneNameClass::FineDistal) {
            2
        } else if core_chain[i] {
            0
        } else if d >= 7 {
            2
        } else if (5..=6).contains(&d) || (has_skins && !skin_used[i] && is_leaf) {
            1
        } else {
            0
        };
        let parent_lod = if p >= 0 { bone_lod[p as usize] } else { 0 };
        bone_lod[i] = raw.max(parent_lod);
    }
    bone_lod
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
        ensure(count <= i32::MAX as usize, "skeleton exceeds i32 index limit")?;
        let rest: Vec<Local> = rig.nodes.iter().map(reference).collect::<Result<_>>()?;
        let parents: Vec<i32> = rig
            .nodes
            .iter()
            .map(|node| node.parent.map_or(-1, |p| p as i32))
            .collect();
        let rest_t: Vec<Vec3> = rest.iter().map(|l| l.translation).collect();
        let rest_r: Vec<Quat> = rest.iter().map(|l| l.rotation).collect();
        let rest_s: Vec<Vec3> = rest.iter().map(|l| l.scale).collect();
        let mut depth = vec![0u16; count];
        for &i in &topological {
            let p = parents[i];
            if p >= 0 {
                depth[i] = depth[p as usize].saturating_add(1);
            }
        }
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::with_capacity(count);

        // Compute subtree sizes bottom up. Each parent then reserves one contiguous
        // span for each direct child, even if imported indices interleave the branches.
        let mut sizes = vec![1; count];
        for &i in topological.iter().rev() {
            let p = parents[i];
            if p >= 0 {
                let size = sizes[i];
                sizes[p as usize] += size;
            }
        }
        let bone_lod = derive_bone_lod(rig, &topological, &parents, &depth, &sizes);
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
            parents,
            rest_t,
            rest_r,
            rest_s,
            depth,
            bone_lod,
            by_name,
            order,
            subtrees,
        })
    }

    pub fn bone_count(&self) -> usize {
        self.order.len()
    }

    pub fn order(&self) -> &[usize] {
        &self.order
    }

    /// Apply explicit bone LOD overrides and re-enforce parent-to-child monotonicity.
    pub fn set_bone_lod_overrides(&mut self, overrides: &[(usize, u8)]) -> Result<()> {
        for &(bone, _) in overrides {
            ensure(bone < self.bone_lod.len(), "invalid bone LOD override index")?;
        }
        for &(bone, lod) in overrides {
            self.bone_lod[bone] = lod;
        }
        for &i in &self.order {
            let p = self.parents[i];
            if p >= 0 {
                self.bone_lod[i] = self.bone_lod[i].max(self.bone_lod[p as usize]);
            }
        }
        Ok(())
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
        if let Some(compressed) = &clip.compressed {
            let mut channels = HashSet::with_capacity(compressed.tracks.len());
            let mut targets = Vec::with_capacity(compressed.tracks.len());
            for track in &compressed.tracks {
                if track.property == TrackProperty::MorphWeight {
                    targets.push(usize::MAX);
                    continue;
                }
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
                    TrackProperty::RotationQuat => match &track.encoding {
                        TrackEncoding::Constant(val) => {
                            let length = Quat::from_array(*val).length_squared();
                            ensure(
                                length.is_finite() && length > 0.,
                                "invalid animation quaternion",
                            )?;
                        }
                        TrackEncoding::QuantizedRot48 { .. } => {}
                        TrackEncoding::RawVec4 {
                            data_offset,
                            key_count,
                            ..
                        } => {
                            let (offset, stride) = if track.interpolation == Interpolation::Cubic {
                                (1usize, 3usize)
                            } else {
                                (0usize, 1usize)
                            };
                            let start = *data_offset as usize;
                            let end = start + (*key_count as usize) * stride;
                            for key in compressed.raw_vec4[start..end]
                                .iter()
                                .skip(offset)
                                .step_by(stride)
                            {
                                let length = Quat::from_array(*key).length_squared();
                                ensure(
                                    length.is_finite() && length > 0.,
                                    "invalid animation quaternion",
                                )?;
                            }
                        }
                        TrackEncoding::QuantizedVec3_16 { .. } => {
                            return Err(Error("invalid quantized rotation track encoding".into()));
                        }
                    },
                    _ => {}
                }
                targets.push(i);
            }
            return Ok(targets);
        }
        let mut channels = HashSet::with_capacity(clip.tracks.len());
        let mut targets = Vec::with_capacity(clip.tracks.len());
        for track in &clip.tracks {
            if track.property == TrackProperty::MorphWeight {
                targets.push(usize::MAX);
                continue;
            }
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
                let p = self.parents[i];
                weights[i] = if p >= 0 { weights[p as usize] } else { 0. };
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
        self.sample_lod(clip, targets, time, u8::MAX, out)?;
        Ok(())
    }

    /// Sample at absolute source seconds while pruning tracks whose bound bone
    /// exceeds `max_bone_lod` (leaving pruned bones at rest). Returns sampled track count.
    pub fn sample_lod(
        &self,
        clip: &AnimationClipAsset,
        targets: &[usize],
        time: f32,
        max_bone_lod: u8,
        out: &mut [Local],
    ) -> Result<usize> {
        ensure(time.is_finite(), "non-finite animation time")?;
        ensure(
            targets.len() == clip.track_count() && out.len() == self.rest.len(),
            "pose binding size mismatch",
        )?;
        out.copy_from_slice(&self.rest);
        let mut sampled = 0usize;
        if let Some(compressed) = &clip.compressed {
            for (track_idx, (track, &i)) in compressed.tracks.iter().zip(targets).enumerate() {
                if track.property == TrackProperty::MorphWeight {
                    continue;
                }
                let bone = out
                    .get_mut(i)
                    .ok_or_else(|| Error("invalid bound bone index".into()))?;
                if self.bone_lod[i] > max_bone_lod {
                    continue;
                }
                let v = Vec4::from_array(compressed.sample_track(track_idx, time));
                ensure(v.is_finite(), "invalid animation sample")?;
                match track.property {
                    TrackProperty::Translation => bone.translation = v.truncate(),
                    TrackProperty::Scale => bone.scale = v.truncate(),
                    TrackProperty::RotationQuat => bone.rotation = Quat::from_array(v.to_array()),
                    TrackProperty::RotationEuler => {
                        return Err(Error("unexpected Euler track in rig".into()));
                    }
                    TrackProperty::MorphWeight => unreachable!(),
                }
                sampled += 1;
            }
            return Ok(sampled);
        }
        for (track, &i) in clip.tracks.iter().zip(targets) {
            if track.property == TrackProperty::MorphWeight {
                continue;
            }
            let bone = out
                .get_mut(i)
                .ok_or_else(|| Error("invalid bound bone index".into()))?;
            if self.bone_lod[i] > max_bone_lod {
                continue;
            }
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
                TrackProperty::MorphWeight => unreachable!(),
            }
            sampled += 1;
        }
        Ok(sampled)
    }

    /// Sample using an instance-local [`SampleCursor`] for O(1) sequential keyframe lookup,
    /// supporting both `FLXANM02` compressed clips and `FLXANM01` raw clips with bone LOD pruning.
    pub fn sample_cursor_lod(
        &self,
        clip: &AnimationClipAsset,
        targets: &[usize],
        time: f32,
        max_bone_lod: u8,
        cursor: &mut SampleCursor,
        out: &mut [Local],
    ) -> Result<usize> {
        ensure(time.is_finite(), "non-finite animation time")?;
        ensure(
            targets.len() == clip.track_count() && out.len() == self.rest.len(),
            "pose binding size mismatch",
        )?;
        cursor.ensure_len(targets.len());
        out.copy_from_slice(&self.rest);
        let mut sampled = 0usize;
        if let Some(compressed) = &clip.compressed {
            for (track_idx, (track, &i)) in compressed.tracks.iter().zip(targets).enumerate() {
                if track.property == TrackProperty::MorphWeight {
                    continue;
                }
                let bone = out
                    .get_mut(i)
                    .ok_or_else(|| Error("invalid bound bone index".into()))?;
                if self.bone_lod[i] > max_bone_lod {
                    continue;
                }
                let v = Vec4::from_array(cursor.sample_compressed(compressed, track_idx, time));
                ensure(v.is_finite(), "invalid animation sample")?;
                match track.property {
                    TrackProperty::Translation => bone.translation = v.truncate(),
                    TrackProperty::Scale => bone.scale = v.truncate(),
                    TrackProperty::RotationQuat => bone.rotation = Quat::from_array(v.to_array()),
                    TrackProperty::RotationEuler => {
                        return Err(Error("unexpected Euler track in rig".into()));
                    }
                    TrackProperty::MorphWeight => unreachable!(),
                }
                sampled += 1;
            }
            return Ok(sampled);
        }
        for (track_idx, (track, &i)) in clip.tracks.iter().zip(targets).enumerate() {
            if track.property == TrackProperty::MorphWeight {
                continue;
            }
            let bone = out
                .get_mut(i)
                .ok_or_else(|| Error("invalid bound bone index".into()))?;
            if self.bone_lod[i] > max_bone_lod {
                continue;
            }
            let stride = if track.interpolation == Interpolation::Cubic {
                3
            } else {
                1
            };
            ensure(
                !track.times.is_empty() && track.values.len() == stride * track.times.len(),
                "invalid animation keys",
            )?;
            let v = Vec4::from_array(cursor.sample_track(track, track_idx, time));
            ensure(v.is_finite(), "invalid animation sample")?;
            match track.property {
                TrackProperty::Translation => bone.translation = v.truncate(),
                TrackProperty::Scale => bone.scale = v.truncate(),
                TrackProperty::RotationQuat => bone.rotation = Quat::from_array(v.to_array()),
                TrackProperty::RotationEuler => {
                    return Err(Error("unexpected Euler track in rig".into()));
                }
                TrackProperty::MorphWeight => unreachable!(),
            }
            sampled += 1;
        }
        Ok(sampled)
    }

    pub fn fk(&self, local: &[Local], global: &mut [Mat4]) -> Result<()> {
        self.check_buffers(local, global)?;
        self.update(local, global, &self.order)
    }

    /// Evaluate forward kinematics while substituting rest TRS for bones whose
    /// `bone_lod` exceeds `max_bone_lod`. Returns the count of full-LOD bones evaluated.
    pub fn fk_lod(
        &self,
        local: &[Local],
        global: &mut [Mat4],
        max_bone_lod: u8,
    ) -> Result<usize> {
        self.check_buffers(local, global)?;
        let mut evaluated = 0usize;
        for &i in &self.order {
            let m = if self.bone_lod[i] <= max_bone_lod {
                let t = local[i];
                ensure(t.rotation.is_normalized(), "invalid pose rotation")?;
                evaluated += 1;
                Mat4::from_scale_rotation_translation(t.scale, t.rotation, t.translation)
            } else {
                Mat4::from_scale_rotation_translation(
                    self.rest_s[i],
                    self.rest_r[i],
                    self.rest_t[i],
                )
            };
            let p = self.parents[i];
            global[i] = if p >= 0 { global[p as usize] * m } else { m };
            ensure(global[i].is_finite(), "invalid pose transform")?;
        }
        Ok(evaluated)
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
            let p = self.parents[i];
            global[i] = if p >= 0 { global[p as usize] * m } else { m };
            ensure(global[i].is_finite(), "invalid pose transform")?;
        }
        Ok(())
    }

    pub(super) fn parent_rotation(&self, local: &[Local], bone: usize) -> Quat {
        let mut rot = Quat::IDENTITY;
        let mut at = self.parents[bone];
        while at >= 0 {
            let i = at as usize;
            rot = local[i].rotation * rot;
            at = self.parents[i];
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
                    let parent_idx = self.parents[op.bone];
                    let parent_mat = if parent_idx >= 0 {
                        global[parent_idx as usize]
                    } else {
                        Mat4::IDENTITY
                    };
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

/// Dirty-subtree forward-kinematics cache. Tracks modified bones and LOD
/// promotions so repeated downstream passes only refresh dirty subtrees.
#[derive(Clone, Debug, Default)]
pub struct FkCache {
    dirty: Vec<bool>,
    full_dirty: bool,
    last_lod: u8,
}

impl FkCache {
    pub fn new(bone_count: usize) -> Self {
        Self {
            dirty: vec![false; bone_count],
            full_dirty: true,
            last_lod: 0,
        }
    }

    pub fn mark_all_dirty(&mut self) {
        self.full_dirty = true;
    }

    pub fn mark_clean(&mut self, max_bone_lod: u8) {
        self.full_dirty = false;
        self.dirty.fill(false);
        self.last_lod = max_bone_lod;
    }

    pub fn mark_bone_dirty(&mut self, skeleton: &Skeleton, bone: usize) {
        if self.full_dirty || bone >= skeleton.order.len() {
            return;
        }
        if self.dirty.len() != skeleton.order.len() {
            self.dirty.resize(skeleton.order.len(), false);
            self.full_dirty = true;
            return;
        }
        for &i in &skeleton.order[skeleton.subtrees[bone].clone()] {
            self.dirty[i] = true;
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.full_dirty || self.dirty.iter().any(|&d| d)
    }

    pub fn ensure_fk(
        &mut self,
        skeleton: &Skeleton,
        local: &[Local],
        global: &mut [Mat4],
        max_bone_lod: u8,
    ) -> Result<usize> {
        skeleton.check_buffers(local, global)?;
        if self.dirty.len() != skeleton.order.len() {
            self.dirty.resize(skeleton.order.len(), false);
            self.full_dirty = true;
        }
        if max_bone_lod > self.last_lod && !self.full_dirty {
            let prev_lod = self.last_lod;
            for &i in &skeleton.order {
                let lod = skeleton.bone_lod[i];
                if lod > prev_lod && lod <= max_bone_lod && !self.dirty[i] {
                    self.mark_bone_dirty(skeleton, i);
                }
            }
            if !self.is_dirty() {
                self.last_lod = max_bone_lod;
                return Ok(0);
            }
        }
        if !self.is_dirty() {
            return Ok(0);
        }
        if self.full_dirty {
            let evaluated = skeleton.fk_lod(local, global, max_bone_lod)?;
            self.dirty.fill(false);
            self.full_dirty = false;
            self.last_lod = max_bone_lod;
            return Ok(evaluated);
        }
        let mut recomputed = 0usize;
        for &i in &skeleton.order {
            if !self.dirty[i] {
                continue;
            }
            let m = if skeleton.bone_lod[i] <= max_bone_lod {
                let t = local[i];
                ensure(t.rotation.is_normalized(), "invalid pose rotation")?;
                Mat4::from_scale_rotation_translation(t.scale, t.rotation, t.translation)
            } else {
                Mat4::from_scale_rotation_translation(
                    skeleton.rest_s[i],
                    skeleton.rest_r[i],
                    skeleton.rest_t[i],
                )
            };
            let p = skeleton.parents[i];
            global[i] = if p >= 0 { global[p as usize] * m } else { m };
            ensure(global[i].is_finite(), "invalid pose transform")?;
            self.dirty[i] = false;
            recomputed += 1;
        }
        self.last_lod = max_bone_lod;
        Ok(recomputed)
    }
}

/// Fast shortest-path quaternion blend: branchless `nlerp` when angle <= 90 deg
/// (`|dot| >= cos(pi/4)`), falling back to exact `slerp` for large rotations (> 90 deg).
#[inline]
fn fast_nlerp_or_slerp(a: Quat, b: Quat, w: f32) -> Quat {
    let dot = a.dot(b);
    let b_aligned = if dot < 0.0 { -b } else { b };
    if dot.abs() >= FRAC_1_SQRT_2 {
        (a * (1.0 - w) + b_aligned * w).normalize()
    } else {
        a.slerp(b_aligned, w).normalize()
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
    if !additive && mask.is_none() {
        if weight == 1. {
            base.copy_from_slice(layer);
            return;
        }
        let inv_w = 1.0 - weight;
        let (base_chunks, base_rem) = base.as_chunks_mut::<4>();
        let (layer_chunks, layer_rem) = layer.as_chunks::<4>();
        for (bc, lc) in base_chunks.iter_mut().zip(layer_chunks) {
            let d0 = bc[0].rotation.dot(lc[0].rotation);
            let d1 = bc[1].rotation.dot(lc[1].rotation);
            let d2 = bc[2].rotation.dot(lc[2].rotation);
            let d3 = bc[3].rotation.dot(lc[3].rotation);
            if d0.abs() >= FRAC_1_SQRT_2
                && d1.abs() >= FRAC_1_SQRT_2
                && d2.abs() >= FRAC_1_SQRT_2
                && d3.abs() >= FRAC_1_SQRT_2
            {
                let dots = [d0, d1, d2, d3];
                for ((a, b), dot) in bc.iter_mut().zip(lc).zip(dots) {
                    a.translation = a.translation.lerp(b.translation, weight);
                    a.scale = a.scale.lerp(b.scale, weight);
                    let b_aligned = if dot < 0.0 { -b.rotation } else { b.rotation };
                    a.rotation = (a.rotation * inv_w + b_aligned * weight).normalize();
                }
            } else {
                for (a, b) in bc.iter_mut().zip(lc) {
                    a.translation = a.translation.lerp(b.translation, weight);
                    a.scale = a.scale.lerp(b.scale, weight);
                    a.rotation = fast_nlerp_or_slerp(a.rotation, b.rotation, weight);
                }
            }
        }
        for (a, b) in base_rem.iter_mut().zip(layer_rem) {
            a.translation = a.translation.lerp(b.translation, weight);
            a.scale = a.scale.lerp(b.scale, weight);
            a.rotation = fast_nlerp_or_slerp(a.rotation, b.rotation, weight);
        }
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

/// Blend local TRS while skipping bones whose `bone_lod[i] > max_bone_lod`.
#[allow(clippy::too_many_arguments)]
pub fn blend_lod(
    base: &mut [Local],
    layer: &[Local],
    rest: &[Local],
    weight: f32,
    mask: Option<&[f32]>,
    additive: bool,
    bone_lod: &[u8],
    max_bone_lod: u8,
) {
    if !weight.is_finite()
        || weight <= 0.
        || base.len() != layer.len()
        || base.len() != bone_lod.len()
        || (additive && base.len() != rest.len())
        || mask.is_some_and(|m| m.len() != base.len())
    {
        return;
    }
    if max_bone_lod == u8::MAX {
        blend(base, layer, rest, weight, mask, additive);
        return;
    }
    let weight = weight.min(1.);
    if !additive && mask.is_none() {
        if weight == 1. {
            for ((a, b), &lod) in base.iter_mut().zip(layer).zip(bone_lod) {
                if lod <= max_bone_lod {
                    *a = *b;
                }
            }
            return;
        }
        for ((a, b), &lod) in base.iter_mut().zip(layer).zip(bone_lod) {
            if lod > max_bone_lod {
                continue;
            }
            a.translation = a.translation.lerp(b.translation, weight);
            a.scale = a.scale.lerp(b.scale, weight);
            a.rotation = fast_nlerp_or_slerp(a.rotation, b.rotation, weight);
        }
        return;
    }
    for (i, ((a, b), &lod)) in base.iter_mut().zip(layer).zip(bone_lod).enumerate() {
        if lod > max_bone_lod {
            continue;
        }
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
        let p = skeleton.parents[i];
        let (rest_parent, layer_parent, base_parent, target_parent, parent_dirty) = if p >= 0 {
            let pu = p as usize;
            (
                rest_global_rot[pu],
                layer_global_rot[pu],
                base_global_rot[pu],
                target_global_rot[pu],
                dirty[pu],
            )
        } else {
            (
                Quat::IDENTITY,
                Quat::IDENTITY,
                Quat::IDENTITY,
                Quat::IDENTITY,
                false,
            )
        };

        rest_global_rot[i] = (rest_parent * rest[i].rotation).normalize();
        layer_global_rot[i] = (layer_parent * layer[i].rotation).normalize();
        base_global_rot[i] = (base_parent * base[i].rotation).normalize();

        let w = weight * mask.map_or(1., |m| m[i].clamp(0., 1.));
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

#[cfg(test)]
mod opt_tests {
    use super::*;
    use crate::{
        fileloader::cooked::TransformTrack,
        rig::{Interpolation, Node, Skin},
    };
    use std::f32::consts::PI;

    fn make_node(name: &str, parent: Option<usize>, offset: Vec3) -> Node {
        Node {
            name: name.into(),
            parent,
            mesh: None,
            skin: None,
            translation: offset.to_array(),
            rotation: Quat::IDENTITY.to_array(),
            scale: [1.; 3],
        }
    }

    fn humanoid_detail_rig() -> Rig {
        // 0: pelvis (root, depth 0)
        // 1: spine (depth 1)
        // 2: chest (depth 2)
        // 3: neck (depth 3)
        // 4: head (depth 4)
        // 5: jaw (depth 5, fine distal -> LOD 2)
        // 6: eyelid_l (depth 5, fine distal -> LOD 2)
        // 7: shoulder_l (depth 3, core -> LOD 0)
        // 8: forearm_l (depth 4, core — must NOT match "ear" -> LOD 0)
        // 9: hand_l (depth 5, core -> LOD 0)
        // 10: finger_index_01_l (depth 6, fine distal -> LOD 2)
        // 11: finger_index_02_l (depth 7, child of LOD 2 -> LOD 2)
        // 12: pauldron_l (depth 5, non-core at depth 5 -> LOD 1)
        // 13: pauldron_tip_l (depth 6, non-core at depth 6 -> LOD 1)
        // 14: socket_helper (depth 3, non-skin leaf -> LOD 1)
        // 15: ear_l (depth 5, fine distal -> LOD 2)
        let nodes = vec![
            make_node("pelvis", None, Vec3::Y),
            make_node("spine", Some(0), Vec3::Y * 0.2),
            make_node("chest", Some(1), Vec3::Y * 0.2),
            make_node("neck", Some(2), Vec3::Y * 0.15),
            make_node("head", Some(3), Vec3::Y * 0.1),
            make_node("jaw", Some(4), Vec3::new(0., -0.05, 0.08)),
            make_node("eyelid_l", Some(4), Vec3::new(0.03, 0.04, 0.08)),
            make_node("shoulder_l", Some(2), Vec3::X * 0.2),
            make_node("forearm_l", Some(7), Vec3::X * 0.3),
            make_node("hand_l", Some(8), Vec3::X * 0.25),
            make_node("finger_index_01_l", Some(9), Vec3::X * 0.06),
            make_node("finger_index_02_l", Some(10), Vec3::X * 0.04),
            make_node("pauldron_l", Some(4), Vec3::new(0.1, 0., 0.)),
            make_node("pauldron_tip_l", Some(12), Vec3::new(0.1, 0., 0.)),
            make_node("socket_helper", Some(2), Vec3::Z * 0.1),
            make_node("ear_l", Some(4), Vec3::new(0.08, 0.02, 0.)),
        ];
        // Include all nodes except socket_helper (14) in the skin.
        let joints: Vec<usize> = (0..nodes.len()).filter(|&i| i != 14).collect();
        let inverse = vec![Mat4::IDENTITY.to_cols_array(); joints.len()];
        Rig {
            nodes,
            roots: vec![0],
            skins: vec![Skin {
                skeleton: Some(0),
                joints,
                inverse,
            }],
            ..Rig::default()
        }
    }

    #[test]
    fn flat_arrays_match_rig_nodes_and_depths() {
        let rig = humanoid_detail_rig();
        let skel = Skeleton::new(&rig).unwrap();
        assert_eq!(skel.bone_count(), rig.nodes.len());
        assert_eq!(skel.order().len(), rig.nodes.len());
        assert_eq!(skel.parents.len(), rig.nodes.len());
        assert_eq!(skel.rest_t.len(), rig.nodes.len());
        assert_eq!(skel.rest_r.len(), rig.nodes.len());
        assert_eq!(skel.rest_s.len(), rig.nodes.len());
        assert_eq!(skel.depth.len(), rig.nodes.len());
        assert_eq!(skel.bone_lod.len(), rig.nodes.len());

        for (i, node) in rig.nodes.iter().enumerate() {
            let expected_parent = node.parent.map_or(-1, |p| p as i32);
            assert_eq!(skel.parents[i], expected_parent);
            assert_eq!(skel.rest_t[i], skel.rest[i].translation);
            assert_eq!(skel.rest_r[i], skel.rest[i].rotation);
            assert_eq!(skel.rest_s[i], skel.rest[i].scale);
        }
        assert_eq!(skel.depth[0], 0);
        assert_eq!(skel.depth[4], 4);
        assert_eq!(skel.depth[11], 7);
    }

    #[test]
    fn bone_lod_auto_derivation_monotonicity_and_overrides() {
        let rig = humanoid_detail_rig();
        let mut skel = Skeleton::new(&rig).unwrap();

        // Core skeleton including forearm_l (must not trigger "ear") and hand_l (depth 5 core).
        for core in [0, 1, 2, 3, 4, 7, 8, 9] {
            assert_eq!(
                skel.bone_lod[core], 0,
                "expected core bone {} to be LOD 0",
                rig.nodes[core].name
            );
        }
        // Intermediate distal (depth 5..=6 non-core) and non-skin helper leaf -> LOD 1.
        for mid in [12, 13, 14] {
            assert_eq!(
                skel.bone_lod[mid], 1,
                "expected intermediate bone {} to be LOD 1",
                rig.nodes[mid].name
            );
        }
        // Fine distal / facial / finger / ear twigs -> LOD 2.
        for fine in [5, 6, 10, 11, 15] {
            assert_eq!(
                skel.bone_lod[fine], 2,
                "expected fine bone {} to be LOD 2",
                rig.nodes[fine].name
            );
        }

        // Verify monotonicity across the entire hierarchy.
        for &i in skel.order() {
            let p = skel.parents[i];
            if p >= 0 {
                assert!(
                    skel.bone_lod[i] >= skel.bone_lod[p as usize],
                    "monotonicity violated at bone {i}"
                );
            }
        }

        // Overrides enforce parent -> child monotonicity: raising shoulder_l (7) to LOD 2
        // forces forearm_l (8), hand_l (9), finger_index_01_l (10), finger_index_02_l (11) >= 2.
        skel.set_bone_lod_overrides(&[(7, 2), (8, 0)]).unwrap();
        assert_eq!(skel.bone_lod[7], 2);
        assert_eq!(skel.bone_lod[8], 2);
        assert_eq!(skel.bone_lod[9], 2);
        assert_eq!(skel.bone_lod[10], 2);
        assert_eq!(skel.bone_lod[11], 2);
        assert!(skel.set_bone_lod_overrides(&[(999, 1)]).is_err());

        // Deep generic chain: depth 0..=4 -> 0, 5..=6 -> 1, 7+ -> 2.
        let chain_nodes: Vec<Node> = (0usize..9)
            .map(|i| make_node(&format!("seg_{i}"), i.checked_sub(1), Vec3::X))
            .collect();
        let chain_skel = Skeleton::new(&Rig {
            nodes: chain_nodes,
            roots: vec![0],
            ..Rig::default()
        })
        .unwrap();
        assert_eq!(chain_skel.bone_lod, vec![0, 0, 0, 0, 0, 1, 1, 2, 2]);
    }

    #[test]
    fn fk_cache_skips_clean_subtrees_and_matches_full_fk() {
        let rig = humanoid_detail_rig();
        let skel = Skeleton::new(&rig).unwrap();
        let mut local = skel.rest.clone();
        let mut cached_global = vec![Mat4::ZERO; skel.bone_count()];
        let mut full_global = vec![Mat4::ZERO; skel.bone_count()];
        let mut cache = FkCache::new(skel.bone_count());

        assert!(cache.is_dirty());
        let first = cache
            .ensure_fk(&skel, &local, &mut cached_global, u8::MAX)
            .unwrap();
        assert_eq!(first, skel.bone_count());
        assert!(!cache.is_dirty());

        // Second call with no edits does zero work.
        let second = cache
            .ensure_fk(&skel, &local, &mut cached_global, u8::MAX)
            .unwrap();
        assert_eq!(second, 0);

        // Mutate only shoulder_l (7); subtree is {7, 8, 9, 10, 11} = 5 bones.
        local[7].rotation = Quat::from_rotation_z(0.6);
        local[10].rotation = Quat::from_rotation_y(0.4);
        cache.mark_bone_dirty(&skel, 7);
        let partial = cache
            .ensure_fk(&skel, &local, &mut cached_global, u8::MAX)
            .unwrap();
        assert_eq!(partial, 5);
        assert!(!cache.is_dirty());

        skel.fk(&local, &mut full_global).unwrap();
        for (a, b) in cached_global.iter().zip(&full_global) {
            assert!(a.abs_diff_eq(*b, 1e-5));
        }

        // LOD promotion: compute at LOD 0 first, then promote to LOD 2 and verify
        // only newly promoted bones are updated and match full fk().
        local[5].rotation = Quat::from_rotation_x(0.35);
        local[12].rotation = Quat::from_rotation_y(-0.5);
        cache.mark_all_dirty();
        let lod0_eval = cache
            .ensure_fk(&skel, &local, &mut cached_global, 0)
            .unwrap();
        assert_eq!(lod0_eval, 8);
        let promoted = cache
            .ensure_fk(&skel, &local, &mut cached_global, 2)
            .unwrap();
        assert!(promoted > 0 && promoted < skel.bone_count());
        skel.fk(&local, &mut full_global).unwrap();
        for (a, b) in cached_global.iter().zip(&full_global) {
            assert!(a.abs_diff_eq(*b, 1e-5));
        }
    }

    #[test]
    fn fk_lod_and_sample_lod_prune_distal_bones() {
        let rig = humanoid_detail_rig();
        let skel = Skeleton::new(&rig).unwrap();

        let track = |name: &str, idx: u32, rot: Quat| TransformTrack {
            target_node: name.into(),
            node_index: Some(idx),
            property: TrackProperty::RotationQuat,
            interpolation: Interpolation::Linear,
            times: vec![0., 1.],
            values: vec![Quat::IDENTITY.to_array(), rot.to_array()],
        };
        let clip = AnimationClipAsset {
            name: "wave".into(),
            duration: 1.,
            looping: true,
            tracks: vec![
                track("shoulder_l", 7, Quat::from_rotation_z(0.8)),
                track("pauldron_l", 12, Quat::from_rotation_x(0.5)),
                track("finger_index_01_l", 10, Quat::from_rotation_y(1.0)),
                track("jaw", 5, Quat::from_rotation_x(0.6)),
            ],
            compressed: None,
        };
        let targets = skel.bind(&clip).unwrap();

        let mut local_lod0 = skel.rest.clone();
        let sampled_lod0 = skel
            .sample_lod(&clip, &targets, 0.5, 0, &mut local_lod0)
            .unwrap();
        assert_eq!(sampled_lod0, 1);
        assert!(!local_lod0[7].rotation.abs_diff_eq(Quat::IDENTITY, 1e-3));
        assert_eq!(local_lod0[12].rotation, skel.rest[12].rotation);
        assert_eq!(local_lod0[10].rotation, skel.rest[10].rotation);
        assert_eq!(local_lod0[5].rotation, skel.rest[5].rotation);

        let mut local_full = skel.rest.clone();
        let sampled_full = skel
            .sample_lod(&clip, &targets, 0.5, u8::MAX, &mut local_full)
            .unwrap();
        assert_eq!(sampled_full, 4);

        let mut global_lod0 = vec![Mat4::ZERO; skel.bone_count()];
        let mut global_full = vec![Mat4::ZERO; skel.bone_count()];
        let mut global_ref = vec![Mat4::ZERO; skel.bone_count()];
        let eval_lod0 = skel.fk_lod(&local_full, &mut global_lod0, 0).unwrap();
        let eval_full = skel.fk_lod(&local_full, &mut global_full, u8::MAX).unwrap();
        skel.fk(&local_full, &mut global_ref).unwrap();

        assert_eq!(eval_lod0, 8);
        assert_eq!(eval_full, skel.bone_count());
        assert_eq!(global_full, global_ref);

        // At LOD 0, finger uses rest local transform under animated hand_l (9),
        // differing from full-LOD bent finger while hand_l matches full-LOD exactly.
        assert!(global_lod0[9].abs_diff_eq(global_full[9], 1e-5));
        let expected_finger_lod0 = global_lod0[9]
            * Mat4::from_scale_rotation_translation(
                skel.rest_s[10],
                skel.rest_r[10],
                skel.rest_t[10],
            );
        assert!(global_lod0[10].abs_diff_eq(expected_finger_lod0, 1e-5));
        assert!(!global_lod0[10].abs_diff_eq(global_full[10], 1e-2));

        // blend_lod skips bones above max_bone_lod.
        let mut blended = skel.rest.clone();
        blend_lod(
            &mut blended,
            &local_full,
            &skel.rest,
            0.5,
            None,
            false,
            &skel.bone_lod,
            0,
        );
        assert!(!blended[7].rotation.abs_diff_eq(skel.rest[7].rotation, 1e-3));
        assert_eq!(blended[10].rotation, skel.rest[10].rotation);
        assert_eq!(blended[12].rotation, skel.rest[12].rotation);
    }

    #[test]
    fn four_wide_nlerp_accuracy_vs_slerp_across_angles_and_antipodal_quats() {
        let angle_err = |a: Quat, b: Quat| -> f32 { 2.0 * a.dot(b).abs().clamp(0.0, 1.0).acos() };

        // 11 bones exercise 2 full 4-wide chunks (one pure fast nlerp, one mixed >90 deg)
        // plus 3 remainder lanes.
        let axes = [
            Vec3::X,
            Vec3::Y,
            Vec3::Z,
            Vec3::new(1., 1., 0.).normalize(),
            Vec3::new(0., 1., 1.).normalize(),
            Vec3::new(1., 0., 1.).normalize(),
            Vec3::new(1., 1., 1.).normalize(),
            Vec3::X,
            Vec3::Y,
            Vec3::Z,
            Vec3::X,
        ];
        // Angles in degrees: chunk 0 all <= 90 deg; chunk 1 includes >90 deg & antipodal;
        // remainder includes small, >90 deg, and antipodal.
        let cases: [(f32, bool); 11] = [
            (5.0, false),   // small
            (20.0, true),   // small, negated hemisphere
            (60.0, false),  // medium
            (85.0, true),   // near 90 deg, negated hemisphere
            (120.0, false), // >90 deg -> exact slerp
            (165.0, true),  // >90 deg negated -> exact slerp
            (0.0, true),    // exact antipodal (q vs -q)
            (45.0, false),  // medium in mixed chunk
            (10.0, false),  // remainder small
            (140.0, true),  // remainder >90 deg negated
            (0.0, true),    // remainder antipodal
        ];

        let rest: Vec<Local> = (0..11)
            .map(|i| Local {
                translation: Vec3::splat(i as f32),
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
            })
            .collect();

        for weight in [0.15_f32, 0.25, 0.5, 0.75] {
            let mut base = rest.clone();
            let mut layer = rest.clone();
            for (((b, l), &axis), &(angle_deg, negate)) in base
                .iter_mut()
                .zip(&mut layer)
                .zip(&axes)
                .zip(&cases)
            {
                let start = Quat::from_axis_angle(axis, 0.2);
                let delta = Quat::from_axis_angle(axis, angle_deg.to_radians());
                let target = (start * delta).normalize();
                b.rotation = start;
                l.rotation = if negate { -target } else { target };
                l.translation = b.translation + Vec3::new(1., 2., 3.);
                l.scale = Vec3::splat(2.0);
            }
            let expected_rots: Vec<Quat> = base
                .iter()
                .zip(&layer)
                .map(|(a, b)| a.rotation.slerp(b.rotation, weight).normalize())
                .collect();

            blend(&mut base, &layer, &rest, weight, None, false);

            for (i, (((actual, r), &expected_rot), &(angle_deg, _))) in base
                .iter()
                .zip(&rest)
                .zip(&expected_rots)
                .zip(&cases)
                .enumerate()
            {
                assert!(actual.rotation.is_normalized());
                assert!(actual.translation.abs_diff_eq(
                    r.translation + Vec3::new(1., 2., 3.) * weight,
                    1e-5
                ));
                assert!(actual.scale.abs_diff_eq(Vec3::splat(1.0 + weight), 1e-5));
                let err = angle_err(actual.rotation, expected_rot);
                if angle_deg > 90.0 || angle_deg == 0.0 {
                    assert!(
                        err < 1e-4,
                        "lane {i} (angle={angle_deg} deg, w={weight}) should match exact slerp, err={err}"
                    );
                } else {
                    // nlerp max angular error for <= 90 deg is < 1 deg (< 0.018 rad).
                    let bound = if angle_deg <= 20.0 { 1e-3 } else { 0.02 };
                    assert!(
                        err < bound,
                        "lane {i} (angle={angle_deg} deg, w={weight}) nlerp err={err} >= {bound}"
                    );
                }
            }
        }
    }

    #[test]
    fn fast_nlerp_or_slerp_handles_half_turn() {
        let a = Quat::IDENTITY;
        let b = Quat::from_rotation_y(PI);
        let mid = fast_nlerp_or_slerp(a, b, 0.5);
        assert!(mid.is_normalized());
        let expected = a.slerp(b, 0.5).normalize();
        let err = 2.0 * mid.dot(expected).abs().clamp(0.0, 1.0).acos();
        assert!(err < 1e-5, "half-turn err={err}");
    }
}
