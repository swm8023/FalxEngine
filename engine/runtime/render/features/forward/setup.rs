//! Explicit per-view draw preparation shared across primary, prepass, shadow, and planar captures.
use super::*;
use crate::render::features::FrameGlobals;

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_all_view_draws(
    graph: &RenderGraph<'_, PipelineExecEnv<'_>>,
    view: &mut ViewBuildContext<'_>,
    meshes: &[Option<PreparedMesh>],
    forward_keys: &mut ForwardKeys,
    prev_post_state: Option<&post::ViewPostState>,
    reuse_depth: bool,
) -> Result<()> {
    let animation_seconds = graph.blackboard().require::<FrameGlobals>()?.animation_seconds;
    let clip_depth = !view.custom_vertices
        && (view.pass.post_process.enabled() || !view.prepared.planar_captures.surfaces.is_empty())
        && view.shaders.shadow(true, false).is_some();
    let mut object_uniforms = Vec::with_capacity(view.pass.objects.len());
    let mut materials = ViewMaterials::new(forward_keys);
    let mut prepare = |camera: planar::Camera<'_>| {
        let (vp, reuse, prev, post, update) = match camera {
            planar::Camera::Primary(_) => (
                view.view_proj,
                reuse_depth,
                prev_post_state,
                view.prepared.post.as_ref(),
                view.prepared.shadow_update.as_mut(),
            ),
            planar::Camera::Capture(pv) => (pv.view_proj, clip_depth, None, None, None),
        };
        prepare_view_draws(
            view.device,
            view.shaders,
            view.pipelines,
            view.cache,
            view.resources,
            view.pass,
            meshes,
            view.size,
            view.shadow_size,
            &view.lights,
            prev,
            post,
            reuse,
            vp,
            camera,
            animation_seconds,
            update,
            &mut object_uniforms,
            &mut materials,
        )
    };
    view.prepared.forward = Some(prepare(planar::Camera::Primary(
        &view.prepared.planar_captures,
    ))?);
    let captures = std::mem::take(&mut view.prepared.planar_captures);
    let batches = captures.prepare_batches(clip_depth, view.pass.clear, |pv| {
        prepare(planar::Camera::Capture(pv))
    })?;
    view.prepared.planar_captures = captures;
    view.prepared.planar_batches = batches;
    Ok(())
}
