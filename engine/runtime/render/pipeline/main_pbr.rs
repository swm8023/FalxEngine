//! Production PBR features in declaration order.
use super::{
    FeaturePoint::*,
    PipelineKind,
    composition::{Recipe, Stage::*},
};
use crate::render::features::{
    forward::{ForwardOpaqueFeature, OpaqueSnapshotFeature, PrePassFeature, TransparentFeature},
    planar::PlanarFeature,
    post::{CUSTOM_POST_BEFORE_TRANSPARENCY, PostPreAoFeature},
    shadow::ShadowFeature,
    skybox::SkyboxFeature,
    ui::UiRenderFeature,
};

pub struct MainPbrPipeline;

impl MainPbrPipeline {
    pub(super) const RECIPE: Recipe = Recipe {
        kind: PipelineKind::MainPbr,
        stages: &[
            Builtin(&ShadowFeature),
            Builtin(&PrePassFeature),
            Builtin(&PostPreAoFeature),
            Builtin(&PlanarFeature),
            Scoped(
                "Forward",
                &[
                    Builtin(&ForwardOpaqueFeature),
                    Builtin(&SkyboxFeature),
                    Builtin(&CUSTOM_POST_BEFORE_TRANSPARENCY),
                    Extensions(AfterOpaque),
                    Builtin(&OpaqueSnapshotFeature),
                    Builtin(&TransparentFeature),
                ],
            ),
            Extensions(BeforePost),
            Output,
            Builtin(&UiRenderFeature),
            Extensions(AfterOutput),
        ],
    };
}
