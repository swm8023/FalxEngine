//! Standalone HDR-to-display tone mapping pass used when post-processing is disabled
//! or inside lightweight pipelines such as `PreviewPipeline`.
use crate::fileloader::shader_v2::PostStage;
use crate::foundation::Result;
use crate::render::features::{
    OFFSCREEN, PipelineExecEnv, RenderFeature, SceneColorRead, SceneTextures, ViewBuildContext,
    common, post,
};
use crate::render::graph::{
    FromBlackboard, RenderGraph, RgPassParams, RgTextureDesc, SystemShaderContract,
};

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
        let mut scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let has_after_tonemap = post::has_active_custom_post(view, PostStage::AfterTonemap, scene.output_format);
        if has_after_tonemap {
            let ldr = graph.create_texture(
                "ToneMapLdr",
                RgTextureDesc::d2(scene.size[0], scene.size[1], OFFSCREEN),
            );
            let tk = view.shader_index.tone_map(OFFSCREEN)?;
            common::add_fullscreen_pass(
                graph,
                "ToneMap",
                ldr,
                FromBlackboard::<SceneColorRead>::new(),
                move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&tk),
            )?;
            scene.scene_color = ldr;
            graph.blackboard_mut().insert(scene);
            return Ok(());
        }
        let tk = view.shader_index.tone_map(scene.output_format)?;
        common::add_fullscreen_pass(
            graph,
            "ToneMap",
            scene.output,
            FromBlackboard::<SceneColorRead>::new(),
            move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&tk),
        )
    }
}
