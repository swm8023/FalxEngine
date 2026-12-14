//! Prepare the primary draw list and share its uploads with every capture.
use super::*;

impl ForwardOpaqueFeature {
    pub(super) fn prepare_draws(
        &self,
        view: &mut ViewBuildContext<'_>,
        reuse_depth: bool,
    ) -> Result<()> {
        let clip_depth = !view.custom_vertices
            && (view.pass.post_process.enabled() || !view.planar_captures.surfaces.is_empty())
            && view.shaders.shadow(true, false).is_some();
        let mut object_uniforms = Vec::with_capacity(view.pass.objects.len());
        let mut materials = ViewMaterials::new(view.forward_keys);
        let mut prepare = |camera: planar::Camera<'_>| {
            let (vp, reuse, prev, post, update) = match camera {
                planar::Camera::Primary(_) => (
                    view.view_proj,
                    reuse_depth,
                    view.prev_post_state,
                    view.post_prepared.as_ref(),
                    view.shadow_update.as_mut(),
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
                view.meshes,
                view.size,
                view.shadow_size,
                &view.lights,
                &view.shadow_view,
                prev,
                post,
                reuse,
                vp,
                camera,
                view.animation_seconds,
                update,
                &mut object_uniforms,
                &mut materials,
            )
        };
        view.forward_prepared = Some(prepare(planar::Camera::Primary(&view.planar_captures))?);
        view.planar_pass_batches =
            view.planar_captures
                .prepare_batches(clip_depth, view.pass.clear, |pv| {
                    prepare(planar::Camera::Capture(pv))
                })?;
        Ok(())
    }
}
