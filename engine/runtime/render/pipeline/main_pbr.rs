//! Full production PBR render pipeline composing Shadow, PrePass, AO, Planar Captures,
//! Forward Opaque, Skybox, OpaqueSnapshot, Transparent, and PostProcess / ToneMap features.
use crate::foundation::Result;
use crate::render::features::{
    PipelineExecEnv, RenderFeature, ViewBuildContext,
    forward::{ForwardOpaqueFeature, OpaqueSnapshotFeature, PrePassFeature, TransparentFeature},
    planar::PlanarFeature,
    post::{PostPreAoFeature, PostProcessFeature},
    shadow::ShadowFeature,
    skybox::SkyboxFeature,
    tonemap::ToneMapFeature,
};
use crate::render::graph::RenderGraph;

pub struct MainPbrPipeline;

impl MainPbrPipeline {
    pub fn build_view<'g, 'e, 'v>(
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        ShadowFeature.add_passes(graph, view)?;
        PrePassFeature.add_passes(graph, view)?;
        PostPreAoFeature.add_passes(graph, view)?;
        PlanarFeature.add_passes(graph, view)?;
        ForwardOpaqueFeature.add_passes(graph, view)?;
        SkyboxFeature.add_passes(graph, view)?;
        if view.has_transmitting {
            OpaqueSnapshotFeature.add_passes(graph, view)?;
        }
        TransparentFeature.add_passes(graph, view)?;
        if view.post_prepared.is_some() {
            PostProcessFeature.add_passes(graph, view)?;
        } else {
            ToneMapFeature.add_passes(graph, view)?;
        }
        Ok(())
    }
}
