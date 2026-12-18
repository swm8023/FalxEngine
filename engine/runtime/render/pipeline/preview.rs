//! Preview keeps the opaque, sky and transparent draws mergeable by default.
use super::{
    FeaturePoint::*,
    PipelineKind,
    composition::{Recipe, Stage::*},
};
use crate::render::features::{
    forward::{ForwardOpaqueFeature, OpaqueSnapshotFeature, TransparentFeature},
    shadow::ShadowFeature,
    skybox::SkyboxFeature,
};

pub struct PreviewPipeline;

impl PreviewPipeline {
    pub(super) const RECIPE: Recipe = Recipe {
        kind: PipelineKind::Preview,
        stages: &[
            Builtin(&ShadowFeature),
            Scoped(
                "Forward",
                &[
                    Builtin(&ForwardOpaqueFeature),
                    Builtin(&SkyboxFeature),
                    Extensions(AfterOpaque),
                    Builtin(&OpaqueSnapshotFeature),
                    Builtin(&TransparentFeature),
                ],
            ),
            Extensions(BeforePost),
            Output,
            Extensions(AfterOutput),
        ],
    };
}
