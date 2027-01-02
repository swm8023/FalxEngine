//! Explicit per-view post-processing preparation (jittered projection, geometry targets,
//! and keyed cross-frame histories) invoked during `ViewPrepare` before `Recipe::build_view`.
use super::*;
use crate::environment::render_params::HistoryCompatibility;
use crate::foundation::Error;

pub(crate) fn prepare_view(
    graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
    view: &mut ViewBuildContext<'_>,
    scene: &mut SceneTextures,
    plan: Plan,
    prev_post_state: Option<&ViewPostState>,
    model_layout: &std::sync::Arc<()>,
) -> Result<()> {
    let [w, h] = view.size;
    if let Some(role) = plan.geometry {
        scene.reuse_depth = true;
        scene.prepass_depth = Some(scene.depth);
        if role == VELOCITY {
            scene.velocity =
                Some(graph.create_texture("Velocity", RgTextureDesc::d2(w, h, SCENE_COLOR)));
        }
    }
    let prepared = prepare_view_post(
        graph,
        view,
        scene.prepass_depth,
        scene.scene_color_format,
        plan,
        prev_post_state,
        model_layout,
    )?;
    view.view_proj = prepared.view_proj();
    scene.ssr_history = prepared.ssr_history;
    view.prepared.post = Some(prepared);
    Ok(())
}

fn prepare_view_post(
    graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
    view: &mut ViewBuildContext<'_>,
    prepass_depth: Option<RgHandle<TextureTag>>,
    scene_color_format: gfx::Format,
    plan: Plan,
    prev_post_state: Option<&ViewPostState>,
    model_layout: &std::sync::Arc<()>,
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
    // An effect change can invalidate a texture without cutting camera motion,
    // restarting jitter or disturbing the other history.
    let (reuse_taa, reuse_adapt) = continuous_prev.map_or((false, false), |last| {
        let compatible = HistoryCompatibility::between(&last.settings, s);
        (
            last.wrote_taa && compatible.temporal,
            last.wrote_adapt && compatible.adaptation,
        )
    });
    let number = continuous_prev.map_or(0, |h| h.number.wrapping_add(1));
    let j = if s.taa { jitter(number, size) } else { [0.0; 2] };
    let base = view.view_proj;
    let vp = Mat4::from_translation(Vec3::new(j[0] * 2.0, -j[1] * 2.0, 0.0)) * base;

    // These are radiometric tables. A camera cut or resize alone does not invalidate them.
    let sky = sky_atmosphere::SkyPlan::new(view, vp, prev_post_state.and_then(|p| p.sky_key));
    let mut next = ViewPostState {
        taa_slot,
        adapt_slot,
        settings: *s,
        sky_key: sky.as_ref().map(|p| p.key),
        wrote_taa: plan.temporal,
        wrote_adapt: plan.exposure,
        camera: pass.camera,
        size,
        vp,
        jitter: j,
        number,
        model_layout: model_layout.clone(),
        models: Default::default(),
        model_source: None,
    };

    // Import cross-frame history textures through RenderGraph's managed HistoryRegistry.
    let old_taa = if next.wrote_taa && reuse_taa {
        let imp = graph.import_history(
            device,
            "OldTaaHistory",
            taa_slot,
            RgTextureDesc::d2(size[0], size[1], SCENE_COLOR),
            HistoryFallback::Black,
        )?;
        imp.is_valid.then_some(imp.handle)
    } else {
        None
    };
    let old_adapt = if next.wrote_adapt && reuse_adapt {
        let imp = graph.import_history(
            device,
            "OldAdaptHistory",
            adapt_slot,
            RgTextureDesc::d2(1, 1, SCENE_COLOR),
            HistoryFallback::White,
        )?;
        imp.is_valid.then_some(imp.handle)
    } else {
        None
    };

    let (prev_vp, prev_jitter) = continuous_prev.map_or((vp, j), |p| (p.vp, p.jitter));
    let jitter_vec = [j[0], j[1], prev_jitter[0], prev_jitter[1]];
    let base_gain = s.exposure_gain(pass.exposure);
    let use_auto_exposure = f32::from(u8::from(s.exposure_mode == ExposureMode::Auto));

    let frame = PostFrameParams {
        size,
        vp,
        inv_vp: vp.inverse(),
        prev_vp,
        eye: pass.camera.eye,
        near: pass.camera.near,
        far: pass.camera.far,
        jitter: jitter_vec,
        dt: pass.dt,
        frame_number: number,
        valid_taa: old_taa.is_some(),
        valid_adapt: old_adapt.is_some(),
        base_gain,
        use_auto_exposure,
        sun_vp: view.lights.shadow_vp,
        sun_dir: view.lights.sun_dir,
        sun_color: view.lights.sun_color,
        shadow_enabled: view.lights.shadow_enabled,
        probe: pass.environment.probe,
        animation_seconds,
    };

    let geometry = if let Some(role) = plan.geometry {
        if role == VELOCITY {
            next.model_source = Some(pass.objects.clone());
            // A validated rigid pose edit preserves object order and tier
            // keys. Keep the index, not the old matrices: model_source is
            // always the snapshot of the actual submitted frame.
            next.models = if let Some(last) = prev_post_state
                && let Some(source) = &last.model_source
                && (std::sync::Arc::ptr_eq(source, &pass.objects)
                    || std::sync::Arc::ptr_eq(&last.model_layout, model_layout))
            {
                last.models.clone()
            } else {
                std::sync::Arc::new(
                    pass.objects
                        .iter()
                        .enumerate()
                        .map(|(i, o)| (super::model_key(o), i))
                        .collect(),
                )
            };
        }
        let geom_ubo = GeometryViewGpu {
            vp: vp.to_cols_array_2d(),
            previous_vp: prev_vp.to_cols_array_2d(),
            jitter: jitter_vec,
        };
        let uniform = view.resources.uniform_pod(device, &geom_ubo)?;
        Some(GeometrySetup { role, uniform })
    } else {
        None
    };

    // Share one uploaded AtmosphereParamsGpu across exterior, fog scatter, fog composite, and dust.
    let need_atmosphere = plan.fog || (plan.exterior && pass.environment.probe.is_some());
    let local_fog_mask = local_fog_mask(view);
    let atmosphere_buf = if need_atmosphere {
        let ubo = frame.atmosphere_uniform(s, local_fog_mask);
        Some(view.resources.uniform_pod(device, &ubo)?)
    } else {
        None
    };

    let exterior = if plan.exterior && pass.environment.probe.is_some() {
        let depth_handle = prepass_depth
            .ok_or_else(|| Error("post_exterior requires prepass depth texture".into()))?;
        let params_buf = atmosphere_buf
            .clone()
            .ok_or_else(|| Error("missing atmosphere uniform for post_exterior".into()))?;
        Some(ExteriorSetup {
            pipeline_key: post_exterior_key(view.shader_index, scene_color_format)?,
            params_buf,
            depth_handle,
        })
    } else {
        None
    };

    let ssr_history = if s.ssr { old_taa } else { None };
    Ok(ViewPostPlan {
        plan,
        sky,
        next,
        frame,
        atmosphere_buf,
        local_fog_mask,
        geometry,
        exterior,
        old_taa,
        old_adapt,
        ssr_history,
        has_shadow_sun: view.lights.shadow_enabled,
    })
}
