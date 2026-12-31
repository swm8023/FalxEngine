//! Character animation. Shared immutable plans, one mutable Player per actor.
mod binary;
mod character;
mod constraints;
mod controller;
mod graph;
mod motion;
mod player;
mod pose;
mod schema;
mod timeline;

pub use character::*;
pub use controller::*;
pub use graph::{Machine, Program};
pub use motion::motion_delta;
pub use player::{MotionQuality, Player};
pub use pose::{Aim, IkTargets, Limb, Skeleton, blend};
pub use schema::*;
pub use timeline::{Timeline, Travel};

use crate::fileloader::uid::{AssetUid, ResourceKind};

impl Program {
    pub fn assets(&self) -> impl Iterator<Item = (AssetUid, ResourceKind)> + '_ {
        std::iter::once((self.source.skeleton, ResourceKind::Mesh))
            .chain(
                self.source
                    .clips
                    .iter()
                    .map(|c| (c.asset, ResourceKind::AnimationClip)),
            )
            .filter(|(uid, _)| !uid.is_nil())
    }
}

#[cfg(test)]
mod stress;
#[cfg(test)]
mod tests;
