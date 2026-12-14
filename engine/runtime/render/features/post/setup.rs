//! Explicit per-view post-processing preparation (jittered projection, geometry targets,
//! and keyed cross-frame histories) invoked during `ViewPrepare` before `Recipe::build_view`.
use super::*;

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_view(
    graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
    view: &mut ViewBuildContext<'_>,
    scene: &mut SceneTextures,
    plan: Plan,
    prev_post_state: Option<&ViewPostState>,
) -> Result<()> {
    let [w, h] = view.size;
    if let Some(role) = plan.geometry {
        scene.reuse_depth = !view.custom_vertices;
        scene.prepass_depth = Some(if scene.reuse_depth {
            scene.depth
        } else {
            graph.create_texture(
                "PrePassDepth",
                RgTextureDesc::d2(w, h, crate::render::features::DEPTH),
            )
        });
        if role == VELOCITY {
            scene.velocity =
                Some(graph.create_texture("Velocity", RgTextureDesc::d2(w, h, SCENE_COLOR)));
        }
    }
    let prepared = prepare_view_post(graph, view, scene.prepass_depth, plan, prev_post_state)?;
    view.view_proj = prepared.view_proj();
    scene.ssr_history = prepared.ssr_history;
    view.prepared.post = Some(prepared);
    Ok(())
}

fn prepare_view_post(
    graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
    view: &mut ViewBuildContext<'_>,
    prepass_depth: Option<RgHandle<TextureTag>>,
    plan: Plan,
    prev_post_state: Option<&ViewPostState>,
) -> Result<ViewPostPlan> {
    let pass = view.pass;
    let s = &pass.post_process;
    let device = view.device;
    let size = view.size;
    let animation_seconds = graph.blackboard().require::<FrameGlobals>()?.animation_seconds;
    let taa_slot = graph.history_slot(pass.view_key, TAA_HISTORY_KEY, HistoryReuseMode::ExactMatch);
    let adapt_slot =
        graph.history_slot(pass.view_key, ADAPT_HISTORY_KEY, HistoryReuseMode::ExactMatch);

    let continuous_prev =
        prev_post_state.filter(|last| last.size == size && continuous(last.camera, pass.camera));
    let number = continuous_prev.map_or(0, |h| h.number.wrapping_add(1));
    let j = if s.taa { jitter(number, size) } else { [0.; 2] };
    let base = view.view_proj;
    let vp = Mat4::from_translation(Vec3::new(j[0] * 2., -j[1] * 2., 0.)) * base;

    let mut next = ViewPostState {
        taa_slot,
        adapt_slot,
        wrote_taa: !plan.ranges.temporal.is_empty(),
        wrote_adapt: !plan.ranges.exposure.is_empty(),
        camera: pass.camera,
        size,
        vp,
        jitter: j,
        number,
        models: HashMap::new(),
    };

    // Import cross-frame history textures through RenderGraph's managed HistoryRegistry.
    let (old_taa, valid_taa) =
        if next.wrote_taa && continuous_prev.is_some_and(|last| last.wrote_taa) {
            let imp = graph.import_history(
                device,
                "OldTaaHistory",
                taa_slot,
                RgTextureDesc::d2(size[0], size[1], SCENE_COLOR),
                HistoryFallback::Black,
            )?;
            if imp.is_valid {
                (Some(imp.handle), true)
            } else {
                (None, false)
            }
        } else {
            (None, false)
        };
    let (old_adapt, valid_adapt) =
        if next.wrote_adapt && continuous_prev.is_some_and(|last| last.wrote_adapt) {
            let imp = graph.import_history(
                device,
                "OldAdaptHistory",
                adapt_slot,
                RgTextureDesc::d2(1, 1, SCENE_COLOR),
                HistoryFallback::White,
            )?;
            if imp.is_valid {
                (Some(imp.handle), true)
            } else {
                (None, false)
            }
        } else {
            (None, false)
        };

    let (post_bytes, geom_bytes) = build_uniforms(
        pass,
        &next,
        continuous_prev,
        valid_taa,
        valid_adapt,
        view.output_format,
        &view.lights,
        animation_seconds,
    );
    let post_uniform = view.resources.uniform(device, &post_bytes)?;

    let geometry = if let Some(role) = plan.geometry {
        if role == VELOCITY {
            next.models = pass
                .objects
                .iter()
                .map(|o| (o.object_key, (o.mesh.uid, o.model)))
                .collect();
        }
        let uniform = view.resources.uniform(device, &geom_bytes)?;
        let mut masks = Vec::with_capacity(4);
        for flags in 0..4 {
            let mut bytes = Vec::with_capacity(16);
            vec4(
                &mut bytes,
                [(flags & 1) as f32, (flags >> 1) as f32, 0., 0.],
            );
            masks.push(view.resources.uniform(device, &bytes)?);
        }
        Some(GeometrySetup {
            role,
            uniform,
            masks,
        })
    } else {
        None
    };

    let exterior = if plan.exterior && pass.environment.probe.is_some() {
        let depth_handle = prepass_depth
            .ok_or_else(|| Error("post_exterior requires prepass depth texture".into()))?;
        Some(ExteriorSetup {
            pipeline_key: post_key(view.shaders, "post_exterior", SCENE_COLOR, false)?,
            post_uniform: post_uniform.clone(),
            depth_handle,
        })
    } else {
        None
    };

    let ssr_history = if s.ssr { old_taa } else { None };
    Ok(ViewPostPlan {
        plan,
        next,
        post_uniform,
        geometry,
        exterior,
        old_taa,
        old_adapt,
        ssr_history,
        has_shadow_sun: view.lights.shadow_enabled,
        handles: None,
    })
}
