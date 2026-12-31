//! Offline cross-skeleton IK Rig retargeting solver (`.ikrig.json` + `.retarget.json`).
//!
//! Transfers clips between skeletons with different proportions, rest poses (T-Pose / A-Pose),
//! chain bone counts, and bone naming conventions by aligning reference poses, scaling root and
//! pelvis motion by pelvis height ratio, transferring normalized world-space rotation deltas along
//! mapped chains with hemisphere continuity, and optionally refining end-effectors via 2-bone Limb
//! or multi-bone FABRIK IK.

use super::pose::{FabrikChain, IkTargets, Limb, Skeleton};
use crate::{
    fileloader::{
        cooked::{AnimationClipAsset, TrackProperty, TransformTrack},
        uid::AssetUid,
    },
    foundation::{Error, Result, ensure},
    rig::{Interpolation, Local, Rig},
};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const IKRIG_VERSION: u32 = 1;
pub const RETARGET_PROFILE_VERSION: u32 = 1;

const MAX_RETARGET_FRAMES: usize = 100_000;
const MAX_SAMPLE_RATE: f32 = 1000.0;
const DEFAULT_SAMPLE_RATE: f32 = 30.0;
const FABRIK_MAX_ITERATIONS: u32 = 24;
const FABRIK_TOLERANCE: f32 = 1e-4;

fn default_one() -> f32 {
    1.0
}

fn default_sample_rate() -> f32 {
    DEFAULT_SAMPLE_RATE
}

/// Authoring definition of a skeleton's retargeting structure (`.ikrig.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IkRig {
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub skeleton: AssetUid,
    pub root_bone: String,
    pub pelvis_bone: String,
    #[serde(default)]
    pub reference_pose_offsets: BTreeMap<String, [f32; 4]>,
    pub chains: Vec<RetargetChain>,
}

/// Named descending bone chain within an `IkRig` (`start_bone -> ... -> end_bone`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetargetChain {
    pub name: String,
    pub start_bone: String,
    pub end_bone: String,
    #[serde(default)]
    pub ik_blend: f32,
    #[serde(default)]
    pub pole_hint: Option<[f32; 3]>,
}

/// Root translation scaling policy during retargeting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootScaleMode {
    #[default]
    GloballyScaled,
    None,
    Manual(f32),
}

/// Mapping between one source chain and one target chain.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainMapping {
    pub source_chain: String,
    pub target_chain: String,
    #[serde(default)]
    pub ik_blend: Option<f32>,
    #[serde(default = "default_one")]
    pub rotation_alpha: f32,
}

/// Authoring definition binding a source and target `IkRig` for offline retargeting (`.retarget.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetargetProfile {
    pub version: u32,
    pub name: String,
    pub source_rig: String,
    pub target_rig: String,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: f32,
    #[serde(default)]
    pub root_scale_mode: RootScaleMode,
    #[serde(default = "default_one")]
    pub stride_scale: f32,
    pub chain_mappings: Vec<ChainMapping>,
}

/// End-effector position error statistics recorded for a mapped chain.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChainRetargetError {
    pub chain_name: String,
    pub max_end_effector_error: f32,
    pub mean_end_effector_error: f32,
}

/// Summary metrics emitted alongside a retargeted `AnimationClipAsset`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RetargetReport {
    pub frames_sampled: usize,
    pub pelvis_height_ratio: f32,
    pub effective_root_scale: f32,
    pub max_end_effector_error: f32,
    pub chain_reports: Vec<ChainRetargetError>,
}

impl IkRig {
    pub fn from_json(text: &str) -> Result<Self> {
        serde_json::from_str(text).map_err(|e| Error(format!("invalid .ikrig.json: {e}")))
    }

    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| Error(format!("failed to serialize .ikrig.json: {e}")))
    }

    pub fn validate(&self, skeleton: &Skeleton) -> Result<()> {
        ensure(
            self.version == IKRIG_VERSION,
            &format!(
                "unsupported IkRig version {} (expected {IKRIG_VERSION})",
                self.version
            ),
        )?;
        ensure(!self.name.trim().is_empty(), "IkRig name cannot be empty")?;
        skeleton
            .resolve(&self.root_bone)
            .map_err(|e| Error(format!("IkRig {:?}: root_bone: {e}", self.name)))?;
        skeleton
            .resolve(&self.pelvis_bone)
            .map_err(|e| Error(format!("IkRig {:?}: pelvis_bone: {e}", self.name)))?;

        for (bone_name, raw_q) in &self.reference_pose_offsets {
            skeleton.resolve(bone_name).map_err(|e| {
                Error(format!(
                    "IkRig {:?}: reference_pose_offsets[{bone_name:?}]: {e}",
                    self.name
                ))
            })?;
            let q = Quat::from_array(*raw_q);
            ensure(
                q.is_finite() && q.length_squared() > 1e-10,
                &format!(
                    "IkRig {:?}: invalid reference_pose_offsets quaternion on {bone_name:?}",
                    self.name
                ),
            )?;
        }

        let mut seen_chains = BTreeSet::new();
        for chain in &self.chains {
            ensure(
                !chain.name.trim().is_empty(),
                &format!("IkRig {:?}: chain name cannot be empty", self.name),
            )?;
            ensure(
                seen_chains.insert(chain.name.as_str()),
                &format!("IkRig {:?}: duplicate chain {:?}", self.name, chain.name),
            )?;
            ensure(
                chain.ik_blend.is_finite() && (0.0..=1.0).contains(&chain.ik_blend),
                &format!(
                    "IkRig {:?}: chain {:?} ik_blend must be in [0, 1]",
                    self.name, chain.name
                ),
            )?;
            if let Some(pole) = chain.pole_hint {
                let v = Vec3::from_array(pole);
                ensure(
                    v.is_finite() && v.length_squared() > 1e-10,
                    &format!(
                        "IkRig {:?}: chain {:?} has invalid pole_hint",
                        self.name, chain.name
                    ),
                )?;
            }
            let start = skeleton.resolve(&chain.start_bone).map_err(|e| {
                Error(format!(
                    "IkRig {:?}: chain {:?} start_bone: {e}",
                    self.name, chain.name
                ))
            })?;
            let end = skeleton.resolve(&chain.end_bone).map_err(|e| {
                Error(format!(
                    "IkRig {:?}: chain {:?} end_bone: {e}",
                    self.name, chain.name
                ))
            })?;
            resolve_bone_chain(skeleton, start, end).map_err(|e| {
                Error(format!(
                    "IkRig {:?}: chain {:?}: {e}",
                    self.name, chain.name
                ))
            })?;
        }
        Ok(())
    }
}

impl RetargetProfile {
    pub fn from_json(text: &str) -> Result<Self> {
        serde_json::from_str(text).map_err(|e| Error(format!("invalid .retarget.json: {e}")))
    }

    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| Error(format!("failed to serialize .retarget.json: {e}")))
    }

    pub fn validate(&self, src_ik: &IkRig, tgt_ik: &IkRig) -> Result<()> {
        ensure(
            self.version == RETARGET_PROFILE_VERSION,
            &format!(
                "unsupported RetargetProfile version {} (expected {RETARGET_PROFILE_VERSION})",
                self.version
            ),
        )?;
        ensure(
            !self.name.trim().is_empty(),
            "RetargetProfile name cannot be empty",
        )?;
        ensure(
            self.sample_rate.is_finite()
                && self.sample_rate > 0.0
                && self.sample_rate <= MAX_SAMPLE_RATE,
            "RetargetProfile sample_rate must be finite and in (0, 1000]",
        )?;
        ensure(
            self.stride_scale.is_finite() && self.stride_scale >= 0.0,
            "RetargetProfile stride_scale must be finite and non-negative",
        )?;
        if let RootScaleMode::Manual(scale) = self.root_scale_mode {
            ensure(
                scale.is_finite() && scale >= 0.0,
                "RetargetProfile manual root scale must be finite and non-negative",
            )?;
        }

        let mut seen_targets = BTreeSet::new();
        for mapping in &self.chain_mappings {
            ensure(
                src_ik.chains.iter().any(|c| c.name == mapping.source_chain),
                &format!(
                    "RetargetProfile {:?}: unknown source_chain {:?} in IkRig {:?}",
                    self.name, mapping.source_chain, src_ik.name
                ),
            )?;
            ensure(
                tgt_ik.chains.iter().any(|c| c.name == mapping.target_chain),
                &format!(
                    "RetargetProfile {:?}: unknown target_chain {:?} in IkRig {:?}",
                    self.name, mapping.target_chain, tgt_ik.name
                ),
            )?;
            ensure(
                seen_targets.insert(mapping.target_chain.as_str()),
                &format!(
                    "RetargetProfile {:?}: duplicate target_chain mapping {:?}",
                    self.name, mapping.target_chain
                ),
            )?;
            ensure(
                mapping.rotation_alpha.is_finite()
                    && (0.0..=1.0).contains(&mapping.rotation_alpha),
                &format!(
                    "RetargetProfile {:?}: chain {:?} rotation_alpha must be in [0, 1]",
                    self.name, mapping.target_chain
                ),
            )?;
            if let Some(ik_blend) = mapping.ik_blend {
                ensure(
                    ik_blend.is_finite() && (0.0..=1.0).contains(&ik_blend),
                    &format!(
                        "RetargetProfile {:?}: chain {:?} ik_blend must be in [0, 1]",
                        self.name, mapping.target_chain
                    ),
                )?;
            }
        }
        Ok(())
    }
}

struct ResolvedChainMapping {
    mapping_idx: usize,
    target_chain_name: String,
    src_bones: Vec<usize>,
    tgt_bones: Vec<usize>,
    src_ref_len: f32,
    tgt_ref_len: f32,
    rotation_alpha: f32,
    ik_blend: f32,
    pole_hint: Option<Vec3>,
    tgt_start_depth: usize,
}

struct AlignedReference {
    local: Vec<Local>,
    global: Vec<Mat4>,
    world_rot: Vec<Quat>,
}

struct TrackBuffer {
    bone: usize,
    path: String,
    values: Vec<[f32; 4]>,
}

/// Retargets `clip` authored on `source_rig` onto `target_rig` using `source_ik`, `target_ik`,
/// and `profile`, returning a validated target `AnimationClipAsset` and per-chain error report.
pub fn retarget_clip(
    source_rig: &Rig,
    source_ik: &IkRig,
    target_rig: &Rig,
    target_ik: &IkRig,
    profile: &RetargetProfile,
    clip: &AnimationClipAsset,
) -> Result<(AnimationClipAsset, RetargetReport)> {
    let unpacked_clip;
    let clip = if clip.compressed.is_some() {
        unpacked_clip = clip.to_uncompressed();
        &unpacked_clip
    } else {
        clip
    };
    let src_skeleton = Skeleton::new(source_rig)?;
    let tgt_skeleton = Skeleton::new(target_rig)?;
    source_ik.validate(&src_skeleton)?;
    target_ik.validate(&tgt_skeleton)?;
    profile.validate(source_ik, target_ik)?;
    let src_targets = bind_source_clip(&src_skeleton, clip)?;

    let src_order = source_rig.order()?;
    let tgt_order = target_rig.order()?;

    let src_root = src_skeleton.resolve(&source_ik.root_bone)?;
    let src_pelvis = src_skeleton.resolve(&source_ik.pelvis_bone)?;
    let tgt_root = tgt_skeleton.resolve(&target_ik.root_bone)?;
    let tgt_pelvis = tgt_skeleton.resolve(&target_ik.pelvis_bone)?;

    let AlignedReference {
        local: _,
        global: src_ref_global,
        world_rot: src_ref_world_rot,
    } = compute_aligned_reference(&src_skeleton, &src_order, source_ik)?;
    let AlignedReference {
        local: tgt_ref_local,
        global: tgt_ref_global,
        world_rot: tgt_ref_world_rot,
    } = compute_aligned_reference(&tgt_skeleton, &tgt_order, target_ik)?;

    let src_chain_ends = collect_chain_end_bones(&src_skeleton, source_ik)?;
    let tgt_chain_ends = collect_chain_end_bones(&tgt_skeleton, target_ik)?;
    let src_pelvis_y =
        compute_pelvis_height(src_root, src_pelvis, &src_ref_global, &src_chain_ends);
    let tgt_pelvis_y =
        compute_pelvis_height(tgt_root, tgt_pelvis, &tgt_ref_global, &tgt_chain_ends);
    let pelvis_height_ratio = tgt_pelvis_y / src_pelvis_y;
    let base_root_scale = match profile.root_scale_mode {
        RootScaleMode::GloballyScaled => pelvis_height_ratio,
        RootScaleMode::None => 1.0,
        RootScaleMode::Manual(scale) => scale,
    };
    let effective_root_scale = base_root_scale * profile.stride_scale;

    let mut resolved_mappings = Vec::with_capacity(profile.chain_mappings.len());
    for (mapping_idx, mapping) in profile.chain_mappings.iter().enumerate() {
        let src_def = source_ik
            .chains
            .iter()
            .find(|c| c.name == mapping.source_chain)
            .ok_or_else(|| Error(format!("missing source chain {:?}", mapping.source_chain)))?;
        let tgt_def = target_ik
            .chains
            .iter()
            .find(|c| c.name == mapping.target_chain)
            .ok_or_else(|| Error(format!("missing target chain {:?}", mapping.target_chain)))?;
        let src_start = src_skeleton.resolve(&src_def.start_bone)?;
        let src_end = src_skeleton.resolve(&src_def.end_bone)?;
        let tgt_start = tgt_skeleton.resolve(&tgt_def.start_bone)?;
        let tgt_end = tgt_skeleton.resolve(&tgt_def.end_bone)?;
        let src_bones = resolve_bone_chain(&src_skeleton, src_start, src_end)?;
        let tgt_bones = resolve_bone_chain(&tgt_skeleton, tgt_start, tgt_end)?;
        let src_ref_len = chain_reference_length(&src_bones, &src_ref_global);
        let tgt_ref_len = chain_reference_length(&tgt_bones, &tgt_ref_global);
        let ik_blend = mapping.ik_blend.unwrap_or(tgt_def.ik_blend).clamp(0.0, 1.0);
        let pole_hint = tgt_def
            .pole_hint
            .and_then(|p| Vec3::from_array(p).try_normalize());
        let tgt_start_depth = bone_depth(&tgt_skeleton.rig, tgt_bones[0]);
        resolved_mappings.push(ResolvedChainMapping {
            mapping_idx,
            target_chain_name: tgt_def.name.clone(),
            src_bones,
            tgt_bones,
            src_ref_len,
            tgt_ref_len,
            rotation_alpha: mapping.rotation_alpha,
            ik_blend,
            pole_hint,
            tgt_start_depth,
        });
    }

    // Solve ancestor chains (e.g. Spine) before descendant chains (e.g. Arms, Head) so
    // live parent transforms are always current while preserving profile order in reports.
    let mut eval_order: Vec<usize> = (0..resolved_mappings.len()).collect();
    eval_order.sort_by_key(|&idx| (resolved_mappings[idx].tgt_start_depth, idx));

    let frames = if clip.duration == 0.0 {
        1
    } else {
        (clip.duration * profile.sample_rate).ceil().max(1.0) as usize + 1
    };
    ensure(
        frames <= MAX_RETARGET_FRAMES,
        "retarget frame count exceeds 100,000 keyframe limit",
    )?;
    let times: Vec<f32> = if frames == 1 {
        vec![0.0]
    } else {
        (0..frames)
            .map(|k| {
                if k + 1 == frames {
                    clip.duration
                } else {
                    (k as f32 / (frames - 1) as f32) * clip.duration
                }
            })
            .collect()
    };

    // Build deterministic, deduplicated output track buffers.
    let mut trans_bones = Vec::new();
    let mut trans_seen = BTreeSet::new();
    for bone in [tgt_root, tgt_pelvis] {
        if trans_seen.insert(bone) {
            trans_bones.push(bone);
        }
    }
    let mut rot_bones = Vec::new();
    let mut rot_seen = BTreeSet::new();
    for bone in [tgt_root, tgt_pelvis] {
        if rot_seen.insert(bone) {
            rot_bones.push(bone);
        }
    }
    for chain in &resolved_mappings {
        for &bone in &chain.tgt_bones {
            if rot_seen.insert(bone) {
                rot_bones.push(bone);
            }
        }
    }
    for bone_name in target_ik.reference_pose_offsets.keys() {
        let bone = tgt_skeleton.resolve(bone_name)?;
        if rot_seen.insert(bone) {
            rot_bones.push(bone);
        }
    }

    let mut trans_tracks = Vec::with_capacity(trans_bones.len());
    for bone in trans_bones {
        trans_tracks.push(TrackBuffer {
            bone,
            path: full_bone_path(&tgt_skeleton.rig, bone)?,
            values: Vec::with_capacity(frames),
        });
    }
    let mut rot_tracks = Vec::with_capacity(rot_bones.len());
    for bone in rot_bones {
        rot_tracks.push(TrackBuffer {
            bone,
            path: full_bone_path(&tgt_skeleton.rig, bone)?,
            values: Vec::with_capacity(frames),
        });
    }

    let mut src_local = src_skeleton.rest.clone();
    let mut src_global = vec![Mat4::IDENTITY; src_local.len()];
    let mut src_world_rot = vec![Quat::IDENTITY; src_local.len()];

    let mut tgt_local = tgt_ref_local.clone();
    let mut tgt_global = vec![Mat4::IDENTITY; tgt_local.len()];
    let mut prev_tgt_rot: Vec<Option<Quat>> = vec![None; tgt_local.len()];

    let mut chain_max_err = vec![0.0_f32; resolved_mappings.len()];
    let mut chain_sum_err = vec![0.0_f32; resolved_mappings.len()];
    let mut src_chain_deltas = Vec::new();

    let src_ref_root_pos = src_ref_global[src_root].w_axis.truncate();
    let tgt_ref_root_pos = tgt_ref_global[tgt_root].w_axis.truncate();
    let src_ref_pelvis_offset = src_ref_global[src_pelvis].w_axis.truncate() - src_ref_root_pos;
    let tgt_ref_pelvis_offset = tgt_ref_global[tgt_pelvis].w_axis.truncate() - tgt_ref_root_pos;
    let tgt_root_parent_inv = tgt_skeleton.rig.nodes[tgt_root]
        .parent
        .and_then(|p| tgt_ref_global[p].try_inverse())
        .unwrap_or(Mat4::IDENTITY);

    for &t in &times {
        // 1. Sample source clip and compute source global matrices + world rotations.
        src_skeleton.sample(clip, &src_targets, t, &mut src_local)?;
        src_skeleton.fk(&src_local, &mut src_global)?;
        compute_world_rotations(&src_skeleton.rig, &src_order, &src_local, &mut src_world_rot);

        // 2. Reset target local pose to aligned target reference pose.
        tgt_local.copy_from_slice(&tgt_ref_local);

        // 3. Transfer root translation delta (scaled) and root rotation delta.
        let src_root_pos = src_global[src_root].w_axis.truncate();
        let src_root_delta = src_root_pos - src_ref_root_pos;
        let tgt_root_world_pos = tgt_ref_root_pos + src_root_delta * effective_root_scale;
        tgt_local[tgt_root].translation = if tgt_skeleton.rig.nodes[tgt_root].parent.is_some() {
            tgt_root_parent_inv.transform_point3(tgt_root_world_pos)
        } else {
            tgt_root_world_pos
        };

        let delta_root =
            (src_world_rot[src_root] * src_ref_world_rot[src_root].conjugate()).normalize();
        let tgt_root_world_rot = (delta_root * tgt_ref_world_rot[tgt_root]).normalize();
        let tgt_root_parent_rot = parent_world_rotation(&tgt_skeleton.rig, &tgt_local, tgt_root);
        tgt_local[tgt_root].rotation = ensure_hemisphere(
            tgt_root_parent_rot.conjugate() * tgt_root_world_rot,
            prev_tgt_rot[tgt_root],
        );

        // 4. If pelvis != root, transfer pelvis world rotation delta and scaled relative translation.
        if tgt_pelvis != tgt_root {
            tgt_skeleton.fk(&tgt_local, &mut tgt_global)?;

            let delta_pelvis_rot =
                (src_world_rot[src_pelvis] * src_ref_world_rot[src_pelvis].conjugate()).normalize();
            let tgt_pelvis_world_rot = (delta_pelvis_rot * tgt_ref_world_rot[tgt_pelvis]).normalize();
            let tgt_pelvis_parent_rot =
                parent_world_rotation(&tgt_skeleton.rig, &tgt_local, tgt_pelvis);
            tgt_local[tgt_pelvis].rotation = ensure_hemisphere(
                tgt_pelvis_parent_rot.conjugate() * tgt_pelvis_world_rot,
                prev_tgt_rot[tgt_pelvis],
            );

            let src_live_offset = src_global[src_pelvis].w_axis.truncate() - src_root_pos;
            let src_rel_delta = src_live_offset - (delta_root * src_ref_pelvis_offset);
            let live_tgt_root_pos = tgt_global[tgt_root].w_axis.truncate();
            let tgt_pelvis_world_pos = live_tgt_root_pos
                + delta_root * tgt_ref_pelvis_offset
                + src_rel_delta * pelvis_height_ratio;
            let parent_mat = tgt_skeleton.rig.nodes[tgt_pelvis]
                .parent
                .map_or(Mat4::IDENTITY, |p| tgt_global[p]);
            if let Some(parent_inv) = parent_mat.try_inverse() {
                let local_t = parent_inv.transform_point3(tgt_pelvis_world_pos);
                if local_t.is_finite() {
                    tgt_local[tgt_pelvis].translation = local_t;
                }
            }
        }

        // 5. Transfer mapped chain rotations in parent-to-child order.
        for &eval_idx in &eval_order {
            let chain = &resolved_mappings[eval_idx];
            src_chain_deltas.clear();
            src_chain_deltas.extend(chain.src_bones.iter().map(|&b| {
                (src_world_rot[b] * src_ref_world_rot[b].conjugate()).normalize()
            }));
            let src_len = src_chain_deltas.len();
            let tgt_len = chain.tgt_bones.len();

            for (k, &tgt_bone) in chain.tgt_bones.iter().enumerate() {
                let u = if tgt_len <= 1 {
                    0.0
                } else {
                    k as f32 / (tgt_len - 1) as f32
                };
                let delta_w = sample_chain_delta(&src_chain_deltas, src_len, u);
                let scaled_delta = slerp_shortest(Quat::IDENTITY, delta_w, chain.rotation_alpha);
                let tgt_world_rot = (scaled_delta * tgt_ref_world_rot[tgt_bone]).normalize();
                let tgt_parent_rot = parent_world_rotation(&tgt_skeleton.rig, &tgt_local, tgt_bone);
                tgt_local[tgt_bone].rotation = ensure_hemisphere(
                    tgt_parent_rot.conjugate() * tgt_world_rot,
                    prev_tgt_rot[tgt_bone],
                );
            }
        }

        // 6. Run target FK for all bones before IK refinement.
        tgt_skeleton.fk(&tgt_local, &mut tgt_global)?;

        // 7. End-effector IK refinement per mapped chain with ik_blend > 0 and len >= 2.
        for &eval_idx in &eval_order {
            let chain = &resolved_mappings[eval_idx];
            if chain.ik_blend <= 0.0
                || chain.tgt_bones.len() < 2
                || chain.src_bones.len() < 2
                || chain.src_ref_len <= 1e-4
                || chain.tgt_ref_len <= 1e-4
            {
                continue;
            }
            let src_start = chain.src_bones[0];
            let src_end = *chain.src_bones.last().unwrap();
            let tgt_start = chain.tgt_bones[0];
            let tgt_end = *chain.tgt_bones.last().unwrap();

            let src_vec = src_global[src_end].w_axis.truncate()
                - src_global[src_start].w_axis.truncate();
            let chain_scale = chain.tgt_ref_len / chain.src_ref_len.max(1e-4);
            let tgt_start_pos = tgt_global[tgt_start].w_axis.truncate();
            let fk_end_pos = tgt_global[tgt_end].w_axis.truncate();
            let ik_goal = tgt_start_pos + src_vec * chain_scale;
            let goal = fk_end_pos.lerp(ik_goal, chain.ik_blend);

            // Preserve the FK-retargeted end-effector world orientation while aligning position.
            let desired_end_world_rot = bone_world_rotation(&tgt_skeleton.rig, &tgt_local, tgt_end);

            if chain.tgt_bones.len() == 3
                && let Some(pole_hint_dir) = chain.pole_hint
            {
                let live_parent_rot =
                    parent_world_rotation(&tgt_skeleton.rig, &tgt_local, tgt_start);
                let ref_parent_rot =
                    parent_world_rotation(&tgt_skeleton.rig, &tgt_ref_local, tgt_start);
                let parent_delta = (live_parent_rot * ref_parent_rot.conjugate()).normalize();
                let pole_dir = (parent_delta * pole_hint_dir)
                    .try_normalize()
                    .unwrap_or(pole_hint_dir);
                let pole = tgt_start_pos + pole_dir * chain.tgt_ref_len;
                let ik = IkTargets {
                    aim: Vec::new(),
                    limbs: vec![Limb {
                        root: chain.tgt_bones[0],
                        mid: chain.tgt_bones[1],
                        tip: chain.tgt_bones[2],
                        target: goal,
                        pole,
                        normal: None,
                        weight: 1.0,
                        soft_limit: 0.0,
                        max_stretch: 1.0,
                    }],
                };
                tgt_skeleton.solve_ik(&mut tgt_local, &mut tgt_global, &ik)?;
            } else {
                let fabrik = FabrikChain {
                    bones: chain.tgt_bones.clone(),
                    target: goal,
                    max_iterations: FABRIK_MAX_ITERATIONS,
                    tolerance: FABRIK_TOLERANCE,
                    limits: Vec::new(),
                    weight: 1.0,
                };
                tgt_skeleton.solve_fabrik(&mut tgt_local, &mut tgt_global, &[fabrik])?;
            }

            let end_parent_rot = parent_world_rotation(&tgt_skeleton.rig, &tgt_local, tgt_end);
            tgt_local[tgt_end].rotation =
                (end_parent_rot.conjugate() * desired_end_world_rot).normalize();
            for &b in &chain.tgt_bones {
                tgt_local[b].rotation = ensure_hemisphere(tgt_local[b].rotation, prev_tgt_rot[b]);
            }
            tgt_skeleton.fk(&tgt_local, &mut tgt_global)?;

            let err = tgt_global[tgt_end].w_axis.truncate().distance(goal);
            ensure(err.is_finite(), "non-finite end-effector error after IK")?;
            let report_idx = chain.mapping_idx;
            chain_max_err[report_idx] = chain_max_err[report_idx].max(err);
            chain_sum_err[report_idx] += err;
        }

        // 8. Record final frame transforms and update previous-frame hemisphere history.
        for track in &mut trans_tracks {
            let v = tgt_local[track.bone].translation;
            ensure(v.is_finite(), "non-finite retargeted translation")?;
            track.values.push([v.x, v.y, v.z, 0.0]);
        }
        for track in &mut rot_tracks {
            let q = ensure_hemisphere(tgt_local[track.bone].rotation, prev_tgt_rot[track.bone]);
            ensure(q.is_normalized(), "non-normalized retargeted rotation")?;
            prev_tgt_rot[track.bone] = Some(q);
            track.values.push(q.to_array());
        }
    }

    let mut tracks = Vec::with_capacity(trans_tracks.len() + rot_tracks.len());
    for track in trans_tracks {
        let node_index = u32::try_from(track.bone)
            .ok()
            .filter(|&i| i != u32::MAX)
            .ok_or_else(|| Error("target bone index exceeds u32".into()))?;
        tracks.push(TransformTrack {
            node_index: Some(node_index),
            interpolation: Interpolation::Linear,
            target_node: track.path,
            property: TrackProperty::Translation,
            times: times.clone(),
            values: track.values,
        });
    }
    for track in rot_tracks {
        let node_index = u32::try_from(track.bone)
            .ok()
            .filter(|&i| i != u32::MAX)
            .ok_or_else(|| Error("target bone index exceeds u32".into()))?;
        tracks.push(TransformTrack {
            node_index: Some(node_index),
            interpolation: Interpolation::Linear,
            target_node: track.path,
            property: TrackProperty::RotationQuat,
            times: times.clone(),
            values: track.values,
        });
    }

    let retargeted = AnimationClipAsset {
        name: clip.name.clone(),
        duration: clip.duration,
        looping: clip.looping,
        tracks,
        compressed: None,
    };
    retargeted.validate()?;

    let mut max_end_effector_error = 0.0_f32;
    let mut chain_reports = Vec::with_capacity(resolved_mappings.len());
    for (idx, chain) in resolved_mappings.iter().enumerate() {
        let max_err = chain_max_err[idx];
        let mean_err = chain_sum_err[idx] / frames as f32;
        max_end_effector_error = max_end_effector_error.max(max_err);
        chain_reports.push(ChainRetargetError {
            chain_name: chain.target_chain_name.clone(),
            max_end_effector_error: max_err,
            mean_end_effector_error: mean_err,
        });
    }

    let report = RetargetReport {
        frames_sampled: frames,
        pelvis_height_ratio,
        effective_root_scale,
        max_end_effector_error,
        chain_reports,
    };
    Ok((retargeted, report))
}

fn bind_source_clip(skeleton: &Skeleton, clip: &AnimationClipAsset) -> Result<Vec<usize>> {
    if clip.duration > 0.0 {
        return skeleton.bind(clip);
    }
    clip.validate()?;
    let mut channels = BTreeSet::new();
    let mut targets = Vec::with_capacity(clip.tracks.len());
    for track in &clip.tracks {
        if track.property == TrackProperty::MorphWeight {
            targets.push(usize::MAX);
            continue;
        }
        let idx = skeleton
            .resolve(&track.target_node)
            .map_err(|e| Error(format!("{}: {e}", clip.name)))?;
        if !channels.insert((idx, track.property as u8)) {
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
                let (offset, stride) = if track.interpolation == Interpolation::Cubic {
                    (1, 3)
                } else {
                    (0, 1)
                };
                for key in track.values.iter().skip(offset).step_by(stride) {
                    let length = Quat::from_array(*key).length_squared();
                    ensure(
                        length.is_finite() && length > 0.0,
                        "invalid animation quaternion",
                    )?;
                }
            }
            TrackProperty::Translation | TrackProperty::Scale | TrackProperty::MorphWeight => {}
        }
        targets.push(idx);
    }
    Ok(targets)
}

fn resolve_bone_chain(skeleton: &Skeleton, start: usize, end: usize) -> Result<Vec<usize>> {
    let mut chain = Vec::new();
    let mut cur = Some(end);
    let max_steps = skeleton.rig.nodes.len();
    while let Some(idx) = cur {
        chain.push(idx);
        if idx == start {
            chain.reverse();
            return Ok(chain);
        }
        if chain.len() > max_steps {
            return Err(Error("cyclic skeleton hierarchy while resolving chain".into()));
        }
        cur = skeleton.rig.nodes[idx].parent;
    }
    Err(Error(format!(
        "start_bone {:?} is not an ancestor of end_bone {:?}",
        skeleton.rig.nodes[start].name, skeleton.rig.nodes[end].name
    )))
}

fn compute_aligned_reference(
    skeleton: &Skeleton,
    order: &[usize],
    ik: &IkRig,
) -> Result<AlignedReference> {
    let mut local = skeleton.rest.clone();
    for (bone_name, raw_q) in &ik.reference_pose_offsets {
        let idx = skeleton.resolve(bone_name)?;
        let offset = Quat::from_array(*raw_q).normalize();
        local[idx].rotation = (local[idx].rotation * offset).normalize();
    }
    let mut global = vec![Mat4::IDENTITY; local.len()];
    skeleton.fk(&local, &mut global)?;
    let mut world_rot = vec![Quat::IDENTITY; local.len()];
    compute_world_rotations(&skeleton.rig, order, &local, &mut world_rot);
    Ok(AlignedReference {
        local,
        global,
        world_rot,
    })
}

fn collect_chain_end_bones(skeleton: &Skeleton, ik: &IkRig) -> Result<Vec<usize>> {
    ik.chains
        .iter()
        .map(|c| skeleton.resolve(&c.end_bone))
        .collect()
}

fn compute_pelvis_height(
    root_idx: usize,
    pelvis_idx: usize,
    ref_global: &[Mat4],
    chain_end_indices: &[usize],
) -> f32 {
    let pelvis_y = ref_global[pelvis_idx].w_axis.y;
    if root_idx != pelvis_idx {
        (pelvis_y - ref_global[root_idx].w_axis.y).abs().max(1e-3)
    } else if !chain_end_indices.is_empty() {
        let min_y = chain_end_indices
            .iter()
            .map(|&idx| ref_global[idx].w_axis.y)
            .fold(f32::INFINITY, f32::min);
        (pelvis_y - min_y).abs().max(1e-3)
    } else {
        pelvis_y.abs().max(1e-3)
    }
}

fn chain_reference_length(bones: &[usize], ref_global: &[Mat4]) -> f32 {
    bones
        .windows(2)
        .map(|w| {
            let a = ref_global[w[0]].w_axis.truncate();
            let b = ref_global[w[1]].w_axis.truncate();
            a.distance(b)
        })
        .sum()
}

fn bone_depth(rig: &Rig, bone: usize) -> usize {
    let mut depth = 0;
    let mut cur = rig.nodes[bone].parent;
    while let Some(p) = cur {
        depth += 1;
        cur = rig.nodes[p].parent;
    }
    depth
}

fn compute_world_rotations(rig: &Rig, order: &[usize], local: &[Local], out: &mut [Quat]) {
    for &i in order {
        let r = local[i].rotation.normalize();
        out[i] = match rig.nodes[i].parent {
            Some(p) => (out[p] * r).normalize(),
            None => r,
        };
    }
}

fn parent_world_rotation(rig: &Rig, local: &[Local], bone: usize) -> Quat {
    let mut rot = Quat::IDENTITY;
    let mut cur = rig.nodes[bone].parent;
    while let Some(p) = cur {
        rot = local[p].rotation * rot;
        cur = rig.nodes[p].parent;
    }
    rot.normalize()
}

fn bone_world_rotation(rig: &Rig, local: &[Local], bone: usize) -> Quat {
    (parent_world_rotation(rig, local, bone) * local[bone].rotation).normalize()
}

fn ensure_hemisphere(q: Quat, prev: Option<Quat>) -> Quat {
    let q = q.normalize();
    match prev {
        Some(p) if q.dot(p) < 0.0 => -q,
        None if q.w < 0.0 => -q,
        _ => q,
    }
}

fn slerp_shortest(a: Quat, b: Quat, t: f32) -> Quat {
    let a = a.normalize();
    let mut b = b.normalize();
    if a.dot(b) < 0.0 {
        b = -b;
    }
    a.slerp(b, t).normalize()
}

fn sample_chain_delta(deltas: &[Quat], len: usize, u: f32) -> Quat {
    if len <= 1 {
        return deltas[0];
    }
    let pos = (u * (len - 1) as f32).clamp(0.0, (len - 1) as f32);
    let i0 = (pos.floor() as usize).min(len - 1);
    let i1 = (i0 + 1).min(len - 1);
    let frac = pos - i0 as f32;
    if i0 == i1 || frac <= 0.0 {
        deltas[i0]
    } else {
        slerp_shortest(deltas[i0], deltas[i1], frac)
    }
}

fn full_bone_path(rig: &Rig, bone: usize) -> Result<String> {
    let mut parts = Vec::new();
    let mut cur = Some(bone);
    let limit = rig.nodes.len();
    while let Some(idx) = cur {
        ensure(parts.len() < limit, "cyclic rig hierarchy")?;
        let name = &rig.nodes[idx].name;
        ensure(
            !name.trim().is_empty() && !name.contains('/'),
            &format!("invalid target bone name {name:?}"),
        )?;
        parts.push(name.as_str());
        cur = rig.nodes[idx].parent;
    }
    parts.reverse();
    let path = parts.join("/");
    ensure(
        path.len() <= 512,
        "target bone path exceeds cooked limit of 512 bytes",
    )?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::{Node, Skin};

    fn make_node(name: &str, parent: Option<usize>, translation: Vec3, rotation: Quat) -> Node {
        Node {
            name: name.into(),
            parent,
            mesh: None,
            skin: None,
            translation: translation.to_array(),
            rotation: rotation.normalize().to_array(),
            scale: [1.0; 3],
        }
    }

    /// Source humanoid rig: 1.45 m tall, T-Pose, 2 spine bones, distinct `src_*` names.
    fn build_source_humanoid() -> (Rig, IkRig) {
        let id = Quat::IDENTITY;
        let nodes = vec![
            make_node("src_root", None, Vec3::ZERO, id),                     // 0
            make_node("src_hips", Some(0), Vec3::new(0.0, 0.78, 0.0), id),   // 1
            make_node("src_spine1", Some(1), Vec3::new(0.0, 0.18, 0.0), id), // 2
            make_node("src_spine2", Some(2), Vec3::new(0.0, 0.24, 0.0), id), // 3
            make_node("src_head", Some(3), Vec3::new(0.0, 0.25, 0.0), id),   // 4 (top 1.45m)
            make_node("src_l_thigh", Some(1), Vec3::new(0.09, 0.0, 0.0), id), // 5
            make_node("src_l_shin", Some(5), Vec3::new(0.0, -0.40, 0.0), id), // 6
            make_node("src_l_foot", Some(6), Vec3::new(0.0, -0.38, 0.0), id), // 7 (y=0.0)
            make_node("src_r_thigh", Some(1), Vec3::new(-0.09, 0.0, 0.0), id), // 8
            make_node("src_r_shin", Some(8), Vec3::new(0.0, -0.40, 0.0), id), // 9
            make_node("src_r_foot", Some(9), Vec3::new(0.0, -0.38, 0.0), id), // 10 (y=0.0)
            make_node("src_l_upperarm", Some(3), Vec3::new(0.16, 0.0, 0.0), id), // 11
            make_node("src_l_forearm", Some(11), Vec3::new(0.25, 0.0, 0.0), id), // 12
            make_node("src_l_hand", Some(12), Vec3::new(0.23, 0.0, 0.0), id),    // 13
            make_node("src_r_upperarm", Some(3), Vec3::new(-0.16, 0.0, 0.0), id), // 14
            make_node("src_r_forearm", Some(14), Vec3::new(-0.25, 0.0, 0.0), id), // 15
            make_node("src_r_hand", Some(15), Vec3::new(-0.23, 0.0, 0.0), id),    // 16
        ];
        let joints: Vec<usize> = (0..nodes.len()).collect();
        let rig = Rig {
            skins: vec![Skin {
                inverse: vec![Mat4::IDENTITY.to_cols_array(); joints.len()],
                joints,
                skeleton: Some(0),
            }],
            roots: vec![0],
            nodes,
            diagnostic: None,
        };
        let ik = IkRig {
            version: IKRIG_VERSION,
            name: "source_145cm".into(),
            skeleton: AssetUid::NIL,
            root_bone: "src_root".into(),
            pelvis_bone: "src_hips".into(),
            reference_pose_offsets: BTreeMap::new(),
            chains: vec![
                RetargetChain {
                    name: "Spine".into(),
                    start_bone: "src_spine1".into(),
                    end_bone: "src_spine2".into(),
                    ik_blend: 0.0,
                    pole_hint: None,
                },
                RetargetChain {
                    name: "Head".into(),
                    start_bone: "src_head".into(),
                    end_bone: "src_head".into(),
                    ik_blend: 0.0,
                    pole_hint: None,
                },
                RetargetChain {
                    name: "LeftLeg".into(),
                    start_bone: "src_l_thigh".into(),
                    end_bone: "src_l_foot".into(),
                    ik_blend: 1.0,
                    pole_hint: Some([0.0, 0.0, 1.0]),
                },
                RetargetChain {
                    name: "RightLeg".into(),
                    start_bone: "src_r_thigh".into(),
                    end_bone: "src_r_foot".into(),
                    ik_blend: 1.0,
                    pole_hint: Some([0.0, 0.0, 1.0]),
                },
                RetargetChain {
                    name: "LeftArm".into(),
                    start_bone: "src_l_upperarm".into(),
                    end_bone: "src_l_hand".into(),
                    ik_blend: 0.0,
                    pole_hint: Some([0.0, 0.0, -1.0]),
                },
                RetargetChain {
                    name: "RightArm".into(),
                    start_bone: "src_r_upperarm".into(),
                    end_bone: "src_r_hand".into(),
                    ik_blend: 0.0,
                    pole_hint: Some([0.0, 0.0, -1.0]),
                },
            ],
        };
        (rig, ik)
    }

    /// Target humanoid rig: 2.05 m tall (>41% taller), different leg/arm segment ratios,
    /// 3 spine bones (`tgt_spine_a/b/c`), A-Pose shoulders compensated via `reference_pose_offsets`.
    fn build_target_humanoid() -> (Rig, IkRig) {
        let id = Quat::IDENTITY;
        let a_pose_angle = 0.55_f32;
        let nodes = vec![
            make_node("tgt_root", None, Vec3::ZERO, id),                        // 0
            make_node("tgt_hips", Some(0), Vec3::new(0.0, 1.10, 0.0), id),      // 1 (ratio ~1.41)
            make_node("tgt_spine_a", Some(1), Vec3::new(0.0, 0.20, 0.0), id),   // 2
            make_node("tgt_spine_b", Some(2), Vec3::new(0.0, 0.20, 0.0), id),   // 3
            make_node("tgt_spine_c", Some(3), Vec3::new(0.0, 0.23, 0.0), id),   // 4 (y=1.73)
            make_node("tgt_head", Some(4), Vec3::new(0.0, 0.32, 0.0), id),      // 5 (top 2.05m)
            make_node("tgt_l_thigh", Some(1), Vec3::new(0.13, 0.0, 0.0), id),   // 6
            make_node("tgt_l_shin", Some(6), Vec3::new(0.0, -0.60, 0.0), id),   // 7
            make_node("tgt_l_foot", Some(7), Vec3::new(0.0, -0.50, 0.0), id),   // 8 (y=0.0)
            make_node("tgt_r_thigh", Some(1), Vec3::new(-0.13, 0.0, 0.0), id),  // 9
            make_node("tgt_r_shin", Some(9), Vec3::new(0.0, -0.60, 0.0), id),   // 10
            make_node("tgt_r_foot", Some(10), Vec3::new(0.0, -0.50, 0.0), id),  // 11 (y=0.0)
            make_node(
                "tgt_l_upperarm",
                Some(4),
                Vec3::new(0.22, 0.0, 0.0),
                Quat::from_rotation_z(-a_pose_angle),
            ), // 12
            make_node("tgt_l_forearm", Some(12), Vec3::new(0.42, 0.0, 0.0), id), // 13
            make_node("tgt_l_hand", Some(13), Vec3::new(0.34, 0.0, 0.0), id),    // 14
            make_node(
                "tgt_r_upperarm",
                Some(4),
                Vec3::new(-0.22, 0.0, 0.0),
                Quat::from_rotation_z(a_pose_angle),
            ), // 15
            make_node("tgt_r_forearm", Some(15), Vec3::new(-0.42, 0.0, 0.0), id), // 16
            make_node("tgt_r_hand", Some(16), Vec3::new(-0.34, 0.0, 0.0), id),    // 17
        ];
        let joints: Vec<usize> = (0..nodes.len()).collect();
        let rig = Rig {
            skins: vec![Skin {
                inverse: vec![Mat4::IDENTITY.to_cols_array(); joints.len()],
                joints,
                skeleton: Some(0),
            }],
            roots: vec![0],
            nodes,
            diagnostic: None,
        };
        let reference_pose_offsets = BTreeMap::from([
            (
                "tgt_l_upperarm".into(),
                Quat::from_rotation_z(a_pose_angle).to_array(),
            ),
            (
                "tgt_r_upperarm".into(),
                Quat::from_rotation_z(-a_pose_angle).to_array(),
            ),
        ]);
        let ik = IkRig {
            version: IKRIG_VERSION,
            name: "target_205cm".into(),
            skeleton: AssetUid::NIL,
            root_bone: "tgt_root".into(),
            pelvis_bone: "tgt_hips".into(),
            reference_pose_offsets,
            chains: vec![
                RetargetChain {
                    name: "Spine".into(),
                    start_bone: "tgt_spine_a".into(),
                    end_bone: "tgt_spine_c".into(),
                    ik_blend: 0.0,
                    pole_hint: None,
                },
                RetargetChain {
                    name: "Head".into(),
                    start_bone: "tgt_head".into(),
                    end_bone: "tgt_head".into(),
                    ik_blend: 0.0,
                    pole_hint: None,
                },
                RetargetChain {
                    name: "LeftLeg".into(),
                    start_bone: "tgt_l_thigh".into(),
                    end_bone: "tgt_l_foot".into(),
                    ik_blend: 1.0,
                    pole_hint: Some([0.0, 0.0, 1.0]),
                },
                RetargetChain {
                    name: "RightLeg".into(),
                    start_bone: "tgt_r_thigh".into(),
                    end_bone: "tgt_r_foot".into(),
                    ik_blend: 1.0,
                    pole_hint: Some([0.0, 0.0, 1.0]),
                },
                RetargetChain {
                    name: "LeftArm".into(),
                    start_bone: "tgt_l_upperarm".into(),
                    end_bone: "tgt_l_hand".into(),
                    ik_blend: 0.0,
                    pole_hint: Some([0.0, 0.0, -1.0]),
                },
                RetargetChain {
                    name: "RightArm".into(),
                    start_bone: "tgt_r_upperarm".into(),
                    end_bone: "tgt_r_hand".into(),
                    ik_blend: 0.0,
                    pole_hint: Some([0.0, 0.0, -1.0]),
                },
            ],
        };
        (rig, ik)
    }

    fn build_profile(
        root_scale_mode: RootScaleMode,
        leg_ik: Option<f32>,
        arm_ik: Option<f32>,
    ) -> RetargetProfile {
        RetargetProfile {
            version: RETARGET_PROFILE_VERSION,
            name: "small_to_tall".into(),
            source_rig: "src.ikrig.json".into(),
            target_rig: "tgt.ikrig.json".into(),
            sample_rate: 30.0,
            root_scale_mode,
            stride_scale: 1.0,
            chain_mappings: vec![
                ChainMapping {
                    source_chain: "Spine".into(),
                    target_chain: "Spine".into(),
                    ik_blend: Some(0.0),
                    rotation_alpha: 1.0,
                },
                ChainMapping {
                    source_chain: "Head".into(),
                    target_chain: "Head".into(),
                    ik_blend: Some(0.0),
                    rotation_alpha: 1.0,
                },
                ChainMapping {
                    source_chain: "LeftLeg".into(),
                    target_chain: "LeftLeg".into(),
                    ik_blend: leg_ik,
                    rotation_alpha: 1.0,
                },
                ChainMapping {
                    source_chain: "RightLeg".into(),
                    target_chain: "RightLeg".into(),
                    ik_blend: leg_ik,
                    rotation_alpha: 1.0,
                },
                ChainMapping {
                    source_chain: "LeftArm".into(),
                    target_chain: "LeftArm".into(),
                    ik_blend: arm_ik,
                    rotation_alpha: 1.0,
                },
                ChainMapping {
                    source_chain: "RightArm".into(),
                    target_chain: "RightArm".into(),
                    ik_blend: arm_ik,
                    rotation_alpha: 1.0,
                },
            ],
        }
    }

    fn track(
        target_node: &str,
        node_index: u32,
        property: TrackProperty,
        times: Vec<f32>,
        values: Vec<[f32; 4]>,
    ) -> TransformTrack {
        TransformTrack {
            node_index: Some(node_index),
            interpolation: Interpolation::Linear,
            target_node: target_node.into(),
            property,
            times,
            values,
        }
    }

    #[test]
    fn walking_clip_retargets_across_41_percent_height_diff_without_flips() {
        let (src_rig, src_ik) = build_source_humanoid();
        let (tgt_rig, tgt_ik) = build_target_humanoid();
        let profile = build_profile(RootScaleMode::GloballyScaled, Some(1.0), Some(0.0));

        // Verify JSON schema round-trip as well.
        assert_eq!(IkRig::from_json(&src_ik.to_json().unwrap()).unwrap(), src_ik);
        assert_eq!(IkRig::from_json(&tgt_ik.to_json().unwrap()).unwrap(), tgt_ik);
        assert_eq!(
            RetargetProfile::from_json(&profile.to_json().unwrap()).unwrap(),
            profile
        );

        let times = vec![0.0, 0.25, 0.5, 0.75, 1.0];
        let src_travel = 1.2_f32;
        let walk_clip = AnimationClipAsset {
            name: "walk_cycle".into(),
            duration: 1.0,
            looping: true,
            tracks: vec![
                // Forward root displacement.
                track(
                    "src_root",
                    0,
                    TrackProperty::Translation,
                    times.clone(),
                    times
                        .iter()
                        .map(|&t| [0.0, 0.0, src_travel * t, 0.0])
                        .collect(),
                ),
                // Pelvis vertical bob + subtle yaw (including a deliberately sign-flipped key to test continuity).
                track(
                    "src_hips",
                    1,
                    TrackProperty::Translation,
                    times.clone(),
                    vec![
                        [0.0, 0.78, 0.0, 0.0],
                        [0.0, 0.74, 0.0, 0.0],
                        [0.0, 0.78, 0.0, 0.0],
                        [0.0, 0.74, 0.0, 0.0],
                        [0.0, 0.78, 0.0, 0.0],
                    ],
                ),
                track(
                    "src_hips",
                    1,
                    TrackProperty::RotationQuat,
                    times.clone(),
                    vec![
                        Quat::from_rotation_y(0.08).to_array(),
                        (-Quat::from_rotation_y(0.0)).to_array(),
                        Quat::from_rotation_y(-0.08).to_array(),
                        (-Quat::from_rotation_y(0.0)).to_array(),
                        Quat::from_rotation_y(0.08).to_array(),
                    ],
                ),
                // Spine lean mapped from 2 source spine bones to 3 target spine bones.
                track(
                    "src_spine1",
                    2,
                    TrackProperty::RotationQuat,
                    times.clone(),
                    vec![
                        Quat::from_rotation_x(0.05).to_array(),
                        Quat::from_rotation_x(0.08).to_array(),
                        Quat::from_rotation_x(0.05).to_array(),
                        Quat::from_rotation_x(0.08).to_array(),
                        Quat::from_rotation_x(0.05).to_array(),
                    ],
                ),
                track(
                    "src_spine2",
                    3,
                    TrackProperty::RotationQuat,
                    times.clone(),
                    vec![
                        Quat::from_rotation_y(-0.06).to_array(),
                        Quat::from_rotation_y(0.0).to_array(),
                        Quat::from_rotation_y(0.06).to_array(),
                        Quat::from_rotation_y(0.0).to_array(),
                        Quat::from_rotation_y(-0.06).to_array(),
                    ],
                ),
                // Left leg stride + knee bend.
                track(
                    "src_l_thigh",
                    5,
                    TrackProperty::RotationQuat,
                    times.clone(),
                    vec![
                        Quat::from_rotation_x(-0.40).to_array(),
                        Quat::from_rotation_x(0.05).to_array(),
                        Quat::from_rotation_x(0.35).to_array(),
                        Quat::from_rotation_x(-0.15).to_array(),
                        Quat::from_rotation_x(-0.40).to_array(),
                    ],
                ),
                track(
                    "src_l_shin",
                    6,
                    TrackProperty::RotationQuat,
                    times.clone(),
                    vec![
                        Quat::from_rotation_x(0.20).to_array(),
                        Quat::from_rotation_x(0.15).to_array(),
                        Quat::from_rotation_x(0.35).to_array(),
                        Quat::from_rotation_x(0.70).to_array(),
                        Quat::from_rotation_x(0.20).to_array(),
                    ],
                ),
                // Right leg opposite phase.
                track(
                    "src_r_thigh",
                    8,
                    TrackProperty::RotationQuat,
                    times.clone(),
                    vec![
                        Quat::from_rotation_x(0.35).to_array(),
                        Quat::from_rotation_x(-0.15).to_array(),
                        Quat::from_rotation_x(-0.40).to_array(),
                        Quat::from_rotation_x(0.05).to_array(),
                        Quat::from_rotation_x(0.35).to_array(),
                    ],
                ),
                track(
                    "src_r_shin",
                    9,
                    TrackProperty::RotationQuat,
                    times,
                    vec![
                        Quat::from_rotation_x(0.35).to_array(),
                        Quat::from_rotation_x(0.70).to_array(),
                        Quat::from_rotation_x(0.20).to_array(),
                        Quat::from_rotation_x(0.15).to_array(),
                        Quat::from_rotation_x(0.35).to_array(),
                    ],
                ),
            ],
            compressed: None,
        };

        let (retargeted, report) =
            retarget_clip(&src_rig, &src_ik, &tgt_rig, &tgt_ik, &profile, &walk_clip).unwrap();

        let expected_ratio = 1.10 / 0.78;
        assert!(
            (report.pelvis_height_ratio - expected_ratio).abs() < 1e-4,
            "pelvis_height_ratio={} expected={expected_ratio}",
            report.pelvis_height_ratio
        );
        assert!(
            (report.effective_root_scale - expected_ratio).abs() < 1e-4,
            "effective_root_scale={}",
            report.effective_root_scale
        );
        assert_eq!(report.frames_sampled, 31);
        assert!(
            report.max_end_effector_error <= 0.03,
            "max_end_effector_error={}",
            report.max_end_effector_error
        );
        for leg in ["LeftLeg", "RightLeg"] {
            let entry = report
                .chain_reports
                .iter()
                .find(|c| c.chain_name == leg)
                .expect("leg report");
            assert!(
                entry.max_end_effector_error <= 0.03,
                "{leg} max_error={}",
                entry.max_end_effector_error
            );
        }

        // Verify frame-to-frame quaternion hemisphere continuity on every RotationQuat track.
        for tr in &retargeted.tracks {
            if tr.property == TrackProperty::RotationQuat {
                for pair in tr.values.windows(2) {
                    let a = Quat::from_array(pair[0]);
                    let b = Quat::from_array(pair[1]);
                    assert!(a.is_normalized() && b.is_normalized());
                    assert!(
                        a.dot(b) >= 0.0,
                        "quaternion hemisphere flip on {}: dot={}",
                        tr.target_node,
                        a.dot(b)
                    );
                }
            }
        }

        // Play the retargeted clip back on the target skeleton and check root travel & finite FK.
        let tgt_skel = Skeleton::new(&tgt_rig).unwrap();
        let tgt_targets = tgt_skel.bind(&retargeted).unwrap();
        let mut local = tgt_skel.rest.clone();
        let mut global = vec![Mat4::IDENTITY; local.len()];

        tgt_skel.sample(&retargeted, &tgt_targets, 0.0, &mut local).unwrap();
        tgt_skel.fk(&local, &mut global).unwrap();
        let start_z = global[0].w_axis.z;

        // A-Pose shoulder offset compensation: source arm is in T-Pose (horizontal), so target hand
        // should stay near shoulder height (~1.73 m) rather than drooping to A-Pose (~1.33 m).
        let shoulder_y = global[12].w_axis.y;
        let hand_y = global[14].w_axis.y;
        assert!(
            (hand_y - shoulder_y).abs() < 0.08,
            "A-Pose offset not compensated: shoulder_y={shoulder_y} hand_y={hand_y}"
        );

        for step in 0..=10 {
            let t = step as f32 * 0.1;
            tgt_skel.sample(&retargeted, &tgt_targets, t, &mut local).unwrap();
            tgt_skel.fk(&local, &mut global).unwrap();
            for m in &global {
                assert!(m.is_finite());
            }
        }

        let end_z = global[0].w_axis.z;
        let expected_travel = src_travel * report.effective_root_scale;
        let rel_err = ((end_z - start_z) - expected_travel).abs() / expected_travel;
        assert!(
            rel_err < 0.01,
            "target root travel={} expected={expected_travel} rel_err={rel_err}",
            end_z - start_z
        );
    }

    #[test]
    fn attack_reach_clip_with_arm_ik_and_manual_root_scale_preserves_bone_lengths() {
        let (src_rig, src_ik) = build_source_humanoid();
        let (tgt_rig, tgt_ik) = build_target_humanoid();
        let profile = build_profile(RootScaleMode::Manual(0.5), Some(0.0), Some(1.0));

        let times = vec![0.0, 0.3, 0.6];
        let reach_clip = AnimationClipAsset {
            name: "attack_reach".into(),
            duration: 0.6,
            looping: false,
            tracks: vec![
                track(
                    "src_root",
                    0,
                    TrackProperty::Translation,
                    times.clone(),
                    vec![
                        [0.0, 0.0, 0.0, 0.0],
                        [0.0, 0.0, 0.4, 0.0],
                        [0.0, 0.0, 0.8, 0.0],
                    ],
                ),
                // Right arm reaches forward and across with elbow bent.
                track(
                    "src_r_upperarm",
                    14,
                    TrackProperty::RotationQuat,
                    times.clone(),
                    vec![
                        Quat::from_rotation_y(0.2).to_array(),
                        Quat::from_rotation_y(0.75).to_array(),
                        (Quat::from_rotation_y(1.1) * Quat::from_rotation_z(-0.2)).to_array(),
                    ],
                ),
                track(
                    "src_r_forearm",
                    15,
                    TrackProperty::RotationQuat,
                    times.clone(),
                    vec![
                        Quat::from_rotation_y(0.3).to_array(),
                        Quat::from_rotation_y(0.65).to_array(),
                        Quat::from_rotation_y(0.45).to_array(),
                    ],
                ),
                // Left arm pulls back in counter-pose.
                track(
                    "src_l_upperarm",
                    11,
                    TrackProperty::RotationQuat,
                    times.clone(),
                    vec![
                        Quat::from_rotation_y(-0.2).to_array(),
                        Quat::from_rotation_y(-0.6).to_array(),
                        Quat::from_rotation_y(-0.8).to_array(),
                    ],
                ),
                track(
                    "src_l_forearm",
                    12,
                    TrackProperty::RotationQuat,
                    times,
                    vec![
                        Quat::from_rotation_y(-0.4).to_array(),
                        Quat::from_rotation_y(-0.7).to_array(),
                        Quat::from_rotation_y(-0.5).to_array(),
                    ],
                ),
            ],
            compressed: None,
        };

        let (retargeted, report) =
            retarget_clip(&src_rig, &src_ik, &tgt_rig, &tgt_ik, &profile, &reach_clip).unwrap();

        assert!((report.effective_root_scale - 0.5).abs() < 1e-6);
        let right_arm_report = report
            .chain_reports
            .iter()
            .find(|c| c.chain_name == "RightArm")
            .expect("RightArm report");
        assert!(
            right_arm_report.max_end_effector_error <= 0.02,
            "RightArm max_error={}",
            right_arm_report.max_end_effector_error
        );
        let left_arm_report = report
            .chain_reports
            .iter()
            .find(|c| c.chain_name == "LeftArm")
            .expect("LeftArm report");
        assert!(
            left_arm_report.max_end_effector_error <= 0.02,
            "LeftArm max_error={}",
            left_arm_report.max_end_effector_error
        );

        // Verify hand reaches scaled target and segment bone lengths do not collapse on playback.
        let src_skel = Skeleton::new(&src_rig).unwrap();
        let src_targets = src_skel.bind(&reach_clip).unwrap();
        let mut src_local = src_skel.rest.clone();
        let mut src_global = vec![Mat4::IDENTITY; src_local.len()];

        let tgt_skel = Skeleton::new(&tgt_rig).unwrap();
        let tgt_targets = tgt_skel.bind(&retargeted).unwrap();
        let mut tgt_local = tgt_skel.rest.clone();
        let mut tgt_global = vec![Mat4::IDENTITY; tgt_local.len()];

        let arm_scale = (0.42_f32 + 0.34_f32) / (0.25_f32 + 0.23_f32);
        for t in [0.0_f32, 0.15, 0.3, 0.45, 0.6] {
            src_skel.sample(&reach_clip, &src_targets, t, &mut src_local).unwrap();
            src_skel.fk(&src_local, &mut src_global).unwrap();
            tgt_skel.sample(&retargeted, &tgt_targets, t, &mut tgt_local).unwrap();
            tgt_skel.fk(&tgt_local, &mut tgt_global).unwrap();

            for m in &tgt_global {
                assert!(m.is_finite());
            }

            // Check manual 0.5 root scale.
            let expected_root_z = src_global[0].w_axis.z * 0.5;
            assert!(
                (tgt_global[0].w_axis.z - expected_root_z).abs() < 1e-4,
                "t={t} root_z={} expected={expected_root_z}",
                tgt_global[0].w_axis.z
            );

            // Check scaled right hand target accuracy.
            let src_hand_vec = src_global[16].w_axis.truncate() - src_global[14].w_axis.truncate();
            let expected_hand = tgt_global[15].w_axis.truncate() + src_hand_vec * arm_scale;
            let actual_hand = tgt_global[17].w_axis.truncate();
            let dist = actual_hand.distance(expected_hand);
            assert!(dist <= 0.02, "t={t} hand_err={dist}");

            // Check upperarm (0.42) and forearm (0.34) lengths stay preserved (no collapse).
            let upper_len = tgt_global[15]
                .w_axis
                .truncate()
                .distance(tgt_global[16].w_axis.truncate());
            let lower_len = tgt_global[16]
                .w_axis
                .truncate()
                .distance(tgt_global[17].w_axis.truncate());
            assert!((upper_len - 0.42).abs() < 1e-4, "upper_len={upper_len}");
            assert!((lower_len - 0.34).abs() < 1e-4, "lower_len={lower_len}");
        }
    }

    #[test]
    fn fabrik_fallback_handles_general_chain_without_pole_hint() {
        let (src_rig, src_ik) = build_source_humanoid();
        let (tgt_rig, mut tgt_ik) = build_target_humanoid();
        // Disable pole_hint on RightArm so solver exercises the multi-bone FABRIK path.
        tgt_ik
            .chains
            .iter_mut()
            .find(|c| c.name == "RightArm")
            .unwrap()
            .pole_hint = None;
        let profile = build_profile(RootScaleMode::None, Some(0.0), Some(1.0));
        let clip = AnimationClipAsset {
            name: "fabrik_reach".into(),
            duration: 0.4,
            looping: false,
            tracks: vec![
                track(
                    "src_r_upperarm",
                    14,
                    TrackProperty::RotationQuat,
                    vec![0.0, 0.4],
                    vec![
                        Quat::from_rotation_y(0.3).to_array(),
                        Quat::from_rotation_y(0.9).to_array(),
                    ],
                ),
                track(
                    "src_r_forearm",
                    15,
                    TrackProperty::RotationQuat,
                    vec![0.0, 0.4],
                    vec![
                        Quat::from_rotation_y(0.4).to_array(),
                        Quat::from_rotation_y(0.6).to_array(),
                    ],
                ),
            ],
            compressed: None,
        };
        let (_, report) =
            retarget_clip(&src_rig, &src_ik, &tgt_rig, &tgt_ik, &profile, &clip).unwrap();
        let arm = report
            .chain_reports
            .iter()
            .find(|c| c.chain_name == "RightArm")
            .unwrap();
        assert!(
            arm.max_end_effector_error <= 0.01,
            "FABRIK max_error={}",
            arm.max_end_effector_error
        );
    }

    #[test]
    fn pelvis_equals_root_uses_lowest_chain_end_effector_for_height_ratio() {
        let id = Quat::IDENTITY;
        let make_pelvis_root_rig = |prefix: &str, pelvis_y: f32, thigh: f32, shin: f32| -> (Rig, IkRig) {
            let nodes = vec![
                make_node(&format!("{prefix}_pelvis"), None, Vec3::new(0.0, pelvis_y, 0.0), id),
                make_node(&format!("{prefix}_thigh"), Some(0), Vec3::new(0.1, 0.0, 0.0), id),
                make_node(&format!("{prefix}_shin"), Some(1), Vec3::new(0.0, -thigh, 0.0), id),
                make_node(&format!("{prefix}_foot"), Some(2), Vec3::new(0.0, -shin, 0.0), id),
            ];
            let rig = Rig {
                skins: vec![Skin {
                    inverse: vec![Mat4::IDENTITY.to_cols_array(); 4],
                    joints: vec![0, 1, 2, 3],
                    skeleton: Some(0),
                }],
                roots: vec![0],
                nodes,
                diagnostic: None,
            };
            let ik = IkRig {
                version: IKRIG_VERSION,
                name: format!("{prefix}_ik"),
                skeleton: AssetUid::NIL,
                root_bone: format!("{prefix}_pelvis"),
                pelvis_bone: format!("{prefix}_pelvis"),
                reference_pose_offsets: BTreeMap::new(),
                chains: vec![RetargetChain {
                    name: "Leg".into(),
                    start_bone: format!("{prefix}_thigh"),
                    end_bone: format!("{prefix}_foot"),
                    ik_blend: 1.0,
                    pole_hint: Some([0.0, 0.0, 1.0]),
                }],
            };
            (rig, ik)
        };

        let (src_rig, src_ik) = make_pelvis_root_rig("a", 0.80, 0.40, 0.40);
        let (tgt_rig, tgt_ik) = make_pelvis_root_rig("b", 1.20, 0.65, 0.55);
        let profile = RetargetProfile {
            version: RETARGET_PROFILE_VERSION,
            name: "pelvis_root".into(),
            source_rig: "a.ikrig.json".into(),
            target_rig: "b.ikrig.json".into(),
            sample_rate: 20.0,
            root_scale_mode: RootScaleMode::GloballyScaled,
            stride_scale: 1.0,
            chain_mappings: vec![ChainMapping {
                source_chain: "Leg".into(),
                target_chain: "Leg".into(),
                ik_blend: Some(1.0),
                rotation_alpha: 1.0,
            }],
        };
        let clip = AnimationClipAsset {
            name: "step".into(),
            duration: 0.5,
            looping: false,
            tracks: vec![track(
                "a_pelvis",
                0,
                TrackProperty::Translation,
                vec![0.0, 0.5],
                vec![[0.0, 0.80, 0.0, 0.0], [0.0, 0.80, 1.0, 0.0]],
            )],
            compressed: None,
        };
        let (_, report) =
            retarget_clip(&src_rig, &src_ik, &tgt_rig, &tgt_ik, &profile, &clip).unwrap();
        assert!((report.pelvis_height_ratio - 1.5).abs() < 1e-4);
        assert!((report.effective_root_scale - 1.5).abs() < 1e-4);
    }

    #[test]
    fn invalid_ikrig_and_retarget_profile_are_rejected() {
        let (src_rig, src_ik) = build_source_humanoid();
        let (tgt_rig, tgt_ik) = build_target_humanoid();
        let src_skel = Skeleton::new(&src_rig).unwrap();

        // Missing bone in IkRig.
        let mut missing_bone = src_ik.clone();
        missing_bone.chains[0].end_bone = "does_not_exist".into();
        assert!(missing_bone.validate(&src_skel).is_err());

        // Non-ancestor chain (reversed: foot -> thigh).
        let mut reversed_chain = src_ik.clone();
        reversed_chain.chains[2].start_bone = "src_l_foot".into();
        reversed_chain.chains[2].end_bone = "src_l_thigh".into();
        assert!(reversed_chain.validate(&src_skel).is_err());

        // Cross-branch chain (left thigh -> right foot).
        let mut cross_branch = src_ik.clone();
        cross_branch.chains[2].start_bone = "src_l_thigh".into();
        cross_branch.chains[2].end_bone = "src_r_foot".into();
        assert!(cross_branch.validate(&src_skel).is_err());

        // Invalid reference_pose_offsets bone / zero quaternion.
        let mut bad_offset = src_ik.clone();
        bad_offset
            .reference_pose_offsets
            .insert("src_hips".into(), [0.0; 4]);
        assert!(bad_offset.validate(&src_skel).is_err());

        // Unknown chain in RetargetProfile.
        let mut unknown_src_chain = build_profile(RootScaleMode::GloballyScaled, None, None);
        unknown_src_chain.chain_mappings[0].source_chain = "Tail".into();
        assert!(unknown_src_chain.validate(&src_ik, &tgt_ik).is_err());

        let mut unknown_tgt_chain = build_profile(RootScaleMode::GloballyScaled, None, None);
        unknown_tgt_chain.chain_mappings[0].target_chain = "Wing".into();
        assert!(unknown_tgt_chain.validate(&src_ik, &tgt_ik).is_err());

        // Reject via retarget_clip as well.
        let dummy_clip = AnimationClipAsset {
            name: "idle".into(),
            duration: 0.0,
            looping: false,
            tracks: vec![],
            compressed: None,
        };
        assert!(
            retarget_clip(
                &src_rig,
                &reversed_chain,
                &tgt_rig,
                &tgt_ik,
                &build_profile(RootScaleMode::GloballyScaled, None, None),
                &dummy_clip
            )
            .is_err()
        );
        assert!(
            retarget_clip(
                &src_rig,
                &src_ik,
                &tgt_rig,
                &tgt_ik,
                &unknown_tgt_chain,
                &dummy_clip
            )
            .is_err()
        );
    }
}
