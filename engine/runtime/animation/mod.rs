//! Character animation. Shared immutable plans, one mutable Player per actor.
mod binary;
mod character;
mod clock;
mod constraints;
mod controller;
mod curve_binding;
mod graph;
pub mod lod;
mod morph;
mod motion;
mod player;
mod pose;
pub mod retarget;
mod schema;
pub mod streaming;
mod timeline;

pub use character::*;
pub(crate) use clock::FixedFrame;
pub use clock::{FixedClock, FixedClock as AnimationClock};
pub use constraints::bind_ik_subset;
pub use controller::*;
pub use curve_binding::{AnimatedMaterials, CurveEvalTable, CurveOutputs, apply_curve_bindings};
pub use graph::{Machine, Program};
pub use lod::{
    AnimationCameraView, AnimationLodDecision, AnimationLodPolicy, AnimationLodTier,
    CrowdPoolStats, CrowdPoseKey, CrowdPosePool,
};
pub use morph::{MorphState, MorphWeights};
pub use motion::motion_delta;
pub use player::{MotionQuality, Player};
pub use pose::{
    Aim, BoneOverride, FabrikChain, FkCache, IkTargets, JointLimit, Limb, Skeleton, SpringBoneRig,
    SpringBoneState, TwistRig, blend, blend_lod, blend_mesh_space_additive,
};
pub use schema::*;
pub use streaming::{DEFAULT_RETAIN_TICKS, StreamingClipLru, reachable_clip_indices};
pub use timeline::{Timeline, Travel};

use crate::fileloader::uid::{AssetUid, ResourceKind};

impl Program {
    pub fn sub_graph_uids(&self) -> impl Iterator<Item = AssetUid> + '_ {
        self.source
            .pose_graph
            .iter()
            .flat_map(|g| g.nodes.iter())
            .filter_map(|n| match &n.kind {
                PoseNodeKind::SubGraph { graph, .. } if !graph.is_nil() => Some(*graph),
                _ => None,
            })
    }

    pub fn assets(&self) -> impl Iterator<Item = (AssetUid, ResourceKind)> + '_ {
        std::iter::once((self.source.skeleton, ResourceKind::Mesh))
            .chain(
                self.source
                    .clips
                    .iter()
                    .map(|c| (c.asset, ResourceKind::AnimationClip)),
            )
            .chain(
                self.sub_graph_uids()
                    .map(|uid| (uid, ResourceKind::AnimationGraph)),
            )
            .filter(|(uid, _)| !uid.is_nil())
    }
}

// Standalone animation fixtures drive the same frame system without Play.
#[cfg(test)]
use clock::FixedFrame as CharacterFrame;
#[cfg(test)]
fn step_characters(ecs: &mut crate::ecs::EcsWorld, characters: &mut CharacterSystems) {
    crate::application::WorldSchedules::fixed_frame(ecs, characters);
}

#[cfg(test)]
mod stress;
#[cfg(test)]
mod tests;
