//! Standalone HDR-to-display tone mapping pass used when post-processing is disabled
//! or inside lightweight pipelines such as `PreviewPipeline`.
use crate::foundation::Result;
use crate::render::features::{
    PipelineExecEnv, RenderFeature, SceneColorRead, SceneTextures, ViewBuildContext, common,
};
use crate::render::graph::{FromBlackboard, RenderGraph};

pub struct ToneMapFeature;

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
            move |env: &PipelineExecEnv<'_>| {
                let pipe = &env.pipelines[&tk];
                let (layout0, bindings0) = pipe.group0()?;
                Ok((&pipe.raw, layout0, bindings0))
            },
        )
    }
}
