use super::*;

#[test]
fn volume_post_switches_only_incompatible_history_and_replans_ao() {
    let lib = stack_library();
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![make_test_pass(1, 10, false, false)],
        ui_passes: vec![],
    };
    let mut draw = |settings: PostProcessSettings, temporal, adaptation| {
        frame.pbr_passes[0].post_process = settings;
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        let g = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        assert_eq!(renderer.post_states[&10].number, frame.number as u32);
        assert_eq!(
            samples(&g, "TemporalAA", "OldTaaHistory"),
            temporal,
            "frame {}",
            frame.number
        );
        // Forward-only path no longer binds `reflection_history` directly on ForwardOpaque
        // (SSR executes in the standalone `SsrFeature` pass on Deferred views).
        assert!(!samples(&g, "ForwardOpaque", "OldTaaHistory"));
        assert_eq!(samples(&g, "ExposureAdapt", "OldAdaptHistory"), adaptation);
        assert_eq!(
            g.passes.iter().any(|p| p.name == "ExposureHistogram"),
            settings.exposure_mode == ExposureMode::Auto
        );
        let ao = g
            .resources
            .iter()
            .find(|r| r.name == "Post_visibility")
            .unwrap();
        let size = if settings.ao_full_res { 128 } else { 64 };
        assert_eq!((ao.width, ao.height), (size, size));
        frame.number += 1;
    };
    let mut s = PostProcessSettings {
        taa: true,
        ao: true,
        fog: true,
        exposure_mode: ExposureMode::Auto,
        ..Default::default()
    };
    draw(s, false, false);
    s.fog_density = 0.018;
    s.fog_color = [0.1, 0.5, 1.5];
    s.exposure_ev = 1.;
    draw(s, true, true);
    s.ao_full_res = true;
    draw(s, true, true);
    s.ssr = true;
    draw(s, false, true);
    draw(s, true, true);
    s.taa = false;
    draw(s, false, true);
    s.exposure_mode = ExposureMode::Manual;
    draw(s, true, false);
    s.exposure_mode = ExposureMode::Auto;
    draw(s, true, false);
    s.taa = true;
    draw(s, false, true);
    s.ssr = false;
    draw(s, false, true);
    draw(s, true, true);
}

#[test]
fn volume_post_depth_fallback_precedes_warmup_and_keeps_adaptation() {
    let lib = stack_library();
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut pass = make_test_pass(1, 10, false, false);
    let settings = PostProcessSettings {
        taa: true,
        ssr: true,
        ao: true,
        fog: true,
        motion_blur: true,
        dof: true,
        exposure_mode: ExposureMode::Auto,
        ..Default::default()
    };
    pass.post_process = settings;
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![pass],
        ui_passes: vec![],
    };
    // Simulate the two mismatches independently, then recover on the same device.
    for missing in [
        None,
        Some(gfx::Format::Depth24PlusStencil8),
        Some(gfx::Format::Depth32Float),
        None,
    ] {
        device.no_sampled_format = missing;
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        assert_eq!(renderer.post_warning().is_some(), missing.is_some(), "{missing:?}");
        let g = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        assert!(g.passes.iter().any(|p| p.name == "ExposureAdapt"));
        for name in [
            "PrePassVelocity",
            "TemporalAA",
            "PostAO",
            "FogScatter",
            "MotionBlur",
            "DofLens",
        ] {
            assert_eq!(
                g.passes.iter().any(|p| p.name == name),
                missing.is_none(),
                "{name} with sampled {missing:?} unavailable"
            );
        }
        assert_eq!(
            samples(&g, "ExposureAdapt", "OldAdaptHistory"),
            frame.number != 0
        );
        assert!(!samples(&g, "TemporalAA", "OldTaaHistory"));
        assert_eq!(frame.pbr_passes[0].post_process, settings);
        frame.number += 1;
    }
}

#[test]
#[cfg(not(target_os = "android"))]
fn volume_post_orthographic_fog_requires_both_depth_formats() {
    use crate::{
        application::Application,
        environment::render_params::PostProcessSlots,
        fileloader::cooked::{LightData, LightKind, SceneAsset},
        foundation::WorldId,
        scene::Light,
        volume::VolumeTarget,
    };
    let mut app = Application::default();
    app.load_scene_asset(&SceneAsset::default(), 160, 80).unwrap();
    app.set_camera(CameraPose {
        eye: [0., 0., 2.],
        look_at: [0.; 3],
        ..Default::default()
    })
    .unwrap();
    app.set_orthographic_height(Some(10.)).unwrap();
    let initial = app.frame(0.).unwrap();
    assert!(!initial.pbr_passes[0].post_process.fog);
    {
        let world = app.worlds.get_mut(&WorldId(1)).unwrap();
        world.ecs.spawn(Light(LightData {
            kind: LightKind::Point,
            cast_shadow: true,
            ..Default::default()
        }));
        let slots = PostProcessSlots::new(world.volumes().table().unwrap()).unwrap();
        let mut commands = world.volume_commands();
        let handle = commands
            .acquire(Default::default(), VolumeTarget::World, "mist", 1, 1.)
            .unwrap();
        commands.set(handle, slots.fog.fog, true).unwrap();
        commands.set(handle, slots.fog.fog_local, 1.).unwrap();
        commands.set(handle, slots.fog.fog_distance, 4.).unwrap();
    }
    let mut frame = app.frame(0.).unwrap();
    assert_eq!(frame.pbr_passes[0].orthographic_height, Some(10.));
    let settings = frame.pbr_passes[0].post_process;
    assert!(settings.fog && settings.fog_local > 0.);
    let lib = stack_library();
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(LightingPath::Forward);
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    // The device applies its limits after Volume extraction. Both depth
    // resources are needed even when only the local light casts shadows.
    for missing in [
        None,
        Some(gfx::Format::Depth24PlusStencil8),
        Some(gfx::Format::Depth32Float),
        None,
    ] {
        device.no_sampled_format = missing;
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        device.validate_last_submission_bind_groups().unwrap();
        let g = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let supported = missing.is_none();
        assert_eq!(renderer.post_warning().is_none(), supported);
        for name in ["PrePassDepth", "FogScatter", "FogLocalScatter", "FogComposite"] {
            let active = g.passes.iter().any(|p| p.name == name && p.exec_order.is_some());
            assert_eq!(active, supported, "{name} with missing {missing:?}");
        }
        assert_eq!(samples(&g, "FogScatter", "SceneDepth"), supported);
        assert_eq!(samples(&g, "FogLocalScatter", "ShadowAtlas"), supported);
        assert_eq!(samples(&g, "FogComposite", "Post_local_scatter"), supported);
        assert_eq!(frame.pbr_passes[0].post_process, settings);
        frame.number += 1;
    }
}

#[test]
fn android_view_keeps_color_passes_without_depth_or_history() {
    let mut pass = make_test_pass(1, 10, false, false);
    let settings = PostProcessSettings {
        taa: true,
        ssr: true,
        ao: true,
        fog: true,
        motion_blur: true,
        dof: true,
        bloom: true,
        flare: true,
        exposure_mode: ExposureMode::Auto,
        exposure_ev: 1.,
        local_exposure: true,
        filmic: true,
        grading: true,
        vignette: true,
        ..Default::default()
    };
    let view = ViewPostProcess::limited(
        settings,
        ViewLimits {
            android: true,
            ..Default::default()
        },
    );
    assert_eq!(view.settings.exposure_mode, ExposureMode::Manual);
    assert!(view.adjustments.iter().any(|a| a.fields.contains(&"exposure_mode")));
    pass.post_process = view.settings;
    assert_eq!(pass.post_process.exposure_gain(1.5), 3.);
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(LightingPath::Forward);
    renderer.set_rg_capture_mode(RgCaptureMode::CaptureNextFrame);
    let frame = Frame {
        pbr_passes: vec![pass],
        ..Default::default()
    };
    assert!(renderer.draw(&mut device, PbrShaders::web(&stack_library()), &frame).unwrap());
    let graph = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let active = |name: &str| {
        graph.passes.iter().any(|p| p.exec_order.is_some() && p.name == name)
    };
    assert!(active("ColorGrading") && active("PostFinal"));
    for name in [
        "PrePassDepth", "PrePassVelocity", "PostAO", "FogScatter", "TemporalAA",
        "ExposureHistogram", "DofLens", "MotionBlur", "BloomBright", "LocalExposureMoments",
    ] {
        assert!(!active(name), "unexpected Android post pass {name}");
    }
}

#[test]
#[cfg(not(target_os = "android"))]
fn volume_post_draw_uses_effective_light_budget_fog_and_world_uniforms() {
    use crate::{
        application::Application,
        binding::{BindingDeclaration, TargetKey, VolumeBinding},
        environment::render_params::{GlobalRenderSlots, PostProcessSlots},
        fileloader::{
            cooked::{LightData, LightKind, SceneAsset},
            ecs_asset::FalxComponent,
        },
        foundation::WorldId,
        render::features::{MAX_PUNCTUAL_LIGHTS, VIEW_UNIFORM_BYTES},
        scene::{Camera, Light},
        volume::VolumeTarget,
    };
    let mut app = Application::default();
    app.load_scene_asset(&SceneAsset::default(), 320, 200)
        .unwrap();
    let w = app.worlds.get_mut(&WorldId(1)).unwrap();
    w.ecs
        .get_mut::<Camera>(w.views[0].main_camera)
        .unwrap()
        .exposure = 1.5;
    let binding = VolumeBinding {
        declarations: vec![BindingDeclaration {
            group: "Light".into(),
            accepted: vec![TargetKey::new(Light::KEY, "intensity")],
            ..Default::default()
        }],
    };
    // Only the two bound lights cast shadows. Both start outside the budget.
    for (kind, count) in [
        (LightKind::Directional, 1),
        (LightKind::Point, MAX_PUNCTUAL_LIGHTS),
    ] {
        let base = LightData {
            kind,
            intensity: 1.,
            ..Default::default()
        };
        w.ecs.spawn((Light(base), binding.clone()));
        for _ in 0..count {
            w.ecs.spawn(Light(LightData {
                intensity: 5.,
                cast_shadow: false,
                ..base
            }));
        }
    }
    let before = app.frame(0.).unwrap();
    let lights = collect_lights(&before.pbr_passes[0], 0.);
    assert!(!lights.shadow_enabled);
    assert!(lights.punctual.iter().all(|l| l.color_intensity[3] == 0.));
    let w = app.worlds.get_mut(&WorldId(1)).unwrap();
    let table = w.volumes().table().unwrap();
    let intensity = table.slot("Light", "intensity").unwrap();
    let globals = GlobalRenderSlots::new(table).unwrap();
    let post = PostProcessSlots::new(table).unwrap();
    {
        let mut commands = w.volume_commands();
        let h = commands
            .acquire(Default::default(), VolumeTarget::World, "storm", 1, 1.)
            .unwrap();
        commands.set(h, intensity, 20.).unwrap();
        commands.set(h, globals.wind, [0., 0., 1., 7.]).unwrap();
        commands.set(h, globals.baked_lighting_blend, 0.75).unwrap();
        commands.set(h, post.fog.fog, true).unwrap();
        commands.set(h, post.fog.fog_local, 1.).unwrap();
        commands
            .set(h, post.exposure.exposure_mode, ExposureMode::Manual)
            .unwrap();
        commands.set(h, post.exposure.exposure_ev, 1.).unwrap();
    }
    let frame = app.frame(0.).unwrap();
    let lights = collect_lights(&frame.pbr_passes[0], 0.);
    assert!(lights.shadow_enabled);
    assert_eq!(lights.punctual.len(), MAX_PUNCTUAL_LIGHTS);
    assert_eq!(lights.punctual[0].color_intensity[0], 20.);
    let lib = stack_library();
    let mut device = FakeDevice::default_wgpu_like();
    device.capture_uploads = Some(Default::default());
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    assert!(
        renderer
            .draw(&mut device, PbrShaders::web(&lib), &frame)
            .unwrap()
    );
    device.validate_last_submission_bind_groups().unwrap();
    let graph = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    assert!(samples(&graph, "FogLocalScatter", "ShadowAtlas"));
    assert!(samples(&graph, "FogComposite", "Post_local_scatter"));
    let uploads = device.capture_uploads.unwrap().into_inner();
    let word =
        |bytes: &[u8], offset| f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    let view = uploads
        .iter()
        .find(|b| b.len() == VIEW_UNIFORM_BYTES)
        .unwrap();
    // View's probe_max.w follows the matrices, six header vectors and punctual lights.
    assert_eq!(word(view, 128 + 96 + 64 * MAX_PUNCTUAL_LIGHTS + 44), 0.75);
    let user = pack_user_globals(0., 0., 0., frame.number, &frame.pbr_passes[0].global_params);
    assert_eq!(word(&user, 28), 7.);
    assert!(uploads.iter().any(|b| b.as_slice() == user));
    assert!(
        uploads
            .iter()
            .any(|b| b.len() == size_of::<post::AtmosphereParamsGpu>()
                && word(
                    b,
                    std::mem::offset_of!(post::AtmosphereParamsGpu, sun_power)
                ) == 20.)
    );
    assert!(
        uploads
            .iter()
            .any(|b| b.len() == size_of::<post::ColorParamsGpu>()
                && word(b, std::mem::offset_of!(post::ColorParamsGpu, exposure)) == 3.)
    );
}
