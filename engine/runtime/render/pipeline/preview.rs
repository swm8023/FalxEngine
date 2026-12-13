//! Lightweight preview / thumbnail pipeline omitting PrePass, Planar captures, OpaqueSnapshot
//! and PostProcess so `ForwardOpaque + Skybox + Transparent` merge into a single RenderPass
//! and `SceneDepth` automatically derives `StoreOp::Discard` + `Memoryless`.
use crate::foundation::Result;
use crate::render::features::{
    PipelineExecEnv, RenderFeature, ViewBuildContext,
    forward::{ForwardOpaqueFeature, TransparentFeature},
    shadow::ShadowFeature,
    skybox::SkyboxFeature,
    tonemap::ToneMapFeature,
};
use crate::render::graph::RenderGraph;

pub struct PreviewPipeline;

impl PreviewPipeline {
    pub fn build_view<'g, 'e, 'v>(
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        ShadowFeature.add_passes(graph, view)?;
        ForwardOpaqueFeature.add_passes(graph, view)?;
        SkyboxFeature.add_passes(graph, view)?;
        TransparentFeature.add_passes(graph, view)?;
        ToneMapFeature.add_passes(graph, view)?;
        Ok(())
    }
}
