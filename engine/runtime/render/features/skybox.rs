//! Skybox and distant exterior fog compositing over `SceneTextures::scene_color`.
use crate::foundation::Result;
use crate::render::features::{PipelineExecEnv, RenderFeature, SceneTextures, ViewBuildContext};
use crate::render::graph::{AttachmentAccess, RenderGraph, ResourceStateFlags};

pub struct SkyboxFeature;

impl RenderFeature for SkyboxFeature {
    fn name(&self) -> &'static str {
        "SkyboxFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let sky = view
            .forward_prepared
            .as_mut()
            .and_then(|f| f.background.sky.take());
        let exterior = view
            .post_prepared
            .as_mut()
            .and_then(|p| p.exterior.take());
        if sky.is_none() && exterior.is_none() {
            return Ok(());
        }

        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let mut pass = graph.add_raster_pass("Skybox");
        let ext_info = exterior.map(|ext| {
            let depth_tok = pass.read_texture(ext.depth_handle, ResourceStateFlags::SHADER_READ_PS);
            (ext.pipeline_key, ext.post_uniform, depth_tok)
        });
        pass.use_color_target(0, scene.scene_color, AttachmentAccess::ReadModifyWrite);
        pass.use_depth_readonly_from_blackboard::<SceneTextures>()?;

        pass.execute(move |ctx| {
            let ext_resolved = if let Some((pipe_key, post_uniform, depth_tok)) = ext_info {
                let depth_view = ctx.texture_srv(depth_tok)?.clone();
                Some((pipe_key, post_uniform, depth_view))
            } else {
                None
            };
            let device = ctx.device();
            let (rp, env) = ctx.split_raster_and_env()?;
            if let Some(d) = sky {
                rp.set_pipeline(&d.pipeline);
                rp.set_bind_group(0, &d.bindings);
                rp.draw(0..3, 0..1);
            }
            if let Some((pipe_key, post_uniform, depth_view)) = ext_resolved {
                let pipe = &env.pipelines[&pipe_key];
                let bindings = env.resources.bindings(
                    device,
                    pipe,
                    &[("post", &post_uniform)],
                    &[("depth_tex", &depth_view)],
                    &[],
                )?;
                rp.set_pipeline(&pipe.raw);
                rp.set_bind_group(0, &bindings);
                rp.draw(0..3, 0..1);
            }
            Ok(())
        });
        Ok(())
    }
}
