//! Standalone HDR-to-display tone mapping pass used when post-processing is disabled
//! or inside lightweight pipelines such as `PreviewPipeline`.
use crate::foundation::Result;
use crate::render::features::{
    PipelineExecEnv, RenderFeature, SceneColorRead, SceneTextures, ViewBuildContext,
};
use crate::render::graph::{AttachmentAccess, RenderGraph};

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
        let tk = view.shaders.tone_map(scene.output_format)?;
        let pipe = &view.pipelines[&tk];
        let raw_pipe = pipe.raw.clone();
        let layout = pipe.layout.clone();
        let reflection = pipe.bindings.clone();

        let mut pass = graph.add_raster_pass("ToneMap");
        let bound = pass.bind_from_blackboard::<SceneColorRead>()?;
        pass.use_color_target(0, scene.output, AttachmentAccess::WriteOverwrite);
        pass.execute(move |ctx| {
            let bindings =
                ctx.build_params_bind_group::<SceneColorRead>(&bound, &layout, &reflection)?;
            let rp = ctx.render_pass()?;
            rp.set_pipeline(&raw_pipe);
            rp.set_bind_group(0, &bindings);
            rp.draw(0..3, 0..1);
            Ok(())
        });
        Ok(())
    }
}
