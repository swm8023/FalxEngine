//! Skybox and distant exterior fog compositing over `SceneTextures::scene_color`.
use crate::foundation::Result;
use crate::render::features::{
    PipelineExecEnv, RenderFeature, SceneTextures, SkyboxParams, ViewBuildContext, post,
    record_sky_draw_bound,
};
use crate::render::graph::{AttachmentAccess, RenderGraph};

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
        if let Some(plan) = view.prepared.post.as_ref().and_then(|p| p.sky) {
            // Produce linear HDR before the exterior haze, glass snapshot and local fog.
            plan.draw(graph, view)?;
        }
        let sky = view
            .prepared
            .view_pass_data
            .as_mut()
            .and_then(|f| f.primary_sky.take());
        let exterior = view
            .prepared
            .post
            .as_mut()
            .and_then(|p| p.exterior.take());
        if sky.is_none() && exterior.is_none() {
            return Ok(());
        }

        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let mut pass = graph.add_raster_pass("Skybox");
        let sky_bound = if let Some(d) = sky {
            Some((
                d.pipeline_key,
                pass.bind_params(SkyboxParams {
                    sky: d.sky_buf,
                    skybox_map: d.sky_view,
                    skybox_sampler: d.sampler,
                })?,
            ))
        } else {
            None
        };
        let ext_bound = if let Some(ext) = exterior {
            Some((
                ext.pipeline_key,
                pass.bind_params(post::PostExteriorParams {
                    params: ext.params_buf,
                    depth_tex: ext.depth_handle,
                })?,
            ))
        } else {
            None
        };
        pass.use_color_target(0, scene.scene_color, AttachmentAccess::ReadModifyWrite);
        pass.use_depth_readonly_from_blackboard::<SceneTextures>()?;

        pass.execute(move |ctx| {
            if let Some((pipe_key, ref bound)) = sky_bound {
                record_sky_draw_bound(ctx, pipe_key, bound)?;
            }
            if let Some((pipe_key, ref bound)) = ext_bound {
                let bindings = ctx
                    .build_params_bind_group_with::<post::PostExteriorParams, _>(bound, |env| {
                        let (_, layout, reflection) = env.pipelines.fullscreen_entry(&pipe_key)?;
                        Ok((layout, reflection))
                    })?;
                let (rp, env) = ctx.split_raster_and_env()?;
                let (pipeline, _, _) = env.pipelines.fullscreen_entry(&pipe_key)?;
                rp.set_pipeline(pipeline);
                rp.set_bind_group(0, &bindings);
                rp.draw(0..3, 0..1);
            }
            Ok(())
        });
        Ok(())
    }
}
