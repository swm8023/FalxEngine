//! Standalone HDR-to-display tone mapping pass used when post-processing is disabled
//! or inside lightweight pipelines such as `PreviewPipeline`.
use crate::foundation::Result;
use crate::render::features::{
    PipelineExecEnv, RenderFeature, SceneColorRead, SceneTextures, ViewBuildContext, common,
};
use crate::render::graph::{FromBlackboard, RenderGraph, RgPassParams, SystemShaderContract};

pub struct ToneMapFeature;

impl ToneMapFeature {
    pub const fn contract() -> SystemShaderContract {
        SystemShaderContract {
            role: "tone_map",
            collect_bindings: FromBlackboard::<SceneColorRead>::collect_schema,
            keywords: &["OUTPUT_SRGB"],
        }
    }
}

impl RenderFeature for ToneMapFeature {
    fn name(&self) -> &'static str {
        "ToneMapFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let tk = view.shader_index.tone_map(scene.output_format)?;
        common::add_fullscreen_pass(
            graph,
            "ToneMap",
            scene.output,
            FromBlackboard::<SceneColorRead>::new(),
            move |env: &PipelineExecEnv<'_>| env.pipelines.fullscreen_entry(&tk),
        )
    }
}
