use super::*;
use crate::application::Application;
use crate::fileloader::cooked::SceneAsset;
use crate::foundation::WorldId;
use crate::foundation::math::Vec3;
use crate::gameplay::WORLD_PLAY;
use crate::rhi::gpu::{Device, RenderCommand as Cmd};
use crate::scene::{Camera, Light, Pose};

fn cascade_library() -> ShaderLibraryV2 {
    add_cascades(shadow_clear_library())
}

fn add_cascades(mut lib: ShaderLibraryV2) -> ShaderLibraryV2 {
    for v in lib.shaders.iter_mut().flat_map(|s| &mut s.variants) {
        if v.bindings.iter().any(|b| b.name == "shadow_map") {
            v.bindings.push(Binding {
                group: 0,
                binding: 23,
                name: "sun_cascades".into(),
                kind: BindingKind::Uniform,
                stages: vec![Stage::Fragment],
                fields: Vec::new(),
                minimum_size: Some(448),
            });
        }
    }
    lib
}

fn mixed_view() -> Frame {
    let mut pass = shadow_test_pass();
    pass.camera = CameraPose {
        eye: [0.; 3],
        look_at: [0., 0., -1.],
        // Keep the near mask out of the last enclosing sphere. Moving the
        // only far caster away must issue a page clear with no redraw.
        fov_y: 0.6,
        ..Default::default()
    };
    pass.shadow_map_size = 512;
    // Light rays point straight down. The high caster is behind the primary
    // frustum planes but projects onto the wall at 100 m camera depth.
    pass.lights[0].model = Mat4::from_cols(
        Vec3::X.extend(0.),
        Vec3::NEG_Z.extend(0.),
        Vec3::Y.extend(0.),
        Vec3::ZERO.extend(1.),
    );
    mutate_objects(&mut pass, |objects| {
        for (obj, center) in objects.iter_mut().zip([[0., 320., -100.], [0., 2.5, -3.]]) {
            obj.world_center = center;
            obj.model = Mat4::from_translation(center.into());
        }
    });
    Frame {
        pbr_passes: vec![pass],
        ..Default::default()
    }
}

fn sun_frame(app: &mut Application, taa: bool) -> (Frame, ProjectSunViews) {
    let data = app.game(1. / 60.).unwrap();
    let views = app.project_sun_views(&data);
    let mut frame = app.render(data).unwrap();
    for pass in &mut frame.pbr_passes {
        pass.target.kind = TargetKind::Texture;
        pass.post_process = PostProcessSettings {
            taa,
            ..Default::default()
        };
        pass.shadow_map_size = 256;
    }
    (frame, views)
}

fn draw_views(
    renderer: &mut PbrRenderer,
    device: &mut FakeDevice,
    library: &ShaderLibraryV2,
    frame: &Frame,
    views: &ProjectSunViews,
) {
    assert!(
        renderer
            .draw_scoped(device, PbrShaders::web(library), frame, Some(views))
            .unwrap()
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn csm_player_boot_scene_map_surface_recreation_and_legacy_reload() {
    use crate::fileloader::{
        cooked::{BOOT_MANIFEST_VERSION, BootManifest},
        native_stream::EntryWorld,
    };
    use crate::gameplay::{GameplayContext, GameplayHost};
    struct Switch(AssetUid);
    impl GameplayHost for Switch {
        fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
            ctx.load_scene(self.0.to_canonical());
            Ok(())
        }
    }
    let uid = AssetUid::deterministic("test", "sun-entry");
    let mut json = serde_json::json!({
        "version": BOOT_MANIFEST_VERSION, "entry_scene": uid,
        "sun_cascades": {"count": 4, "distance": 125.5, "overlap": 0.25},
    });
    let parse =
        |j: &serde_json::Value| BootManifest::parse_json(&serde_json::to_vec(j).unwrap()).unwrap();
    let scene = parse(&json);
    let mut map = scene.clone();
    map.world_manifests
        .insert(uid, AssetUid::deterministic("test", "sun-map"));
    map.sun_cascades.count = 2;
    json.as_object_mut().unwrap().remove("sun_cascades");
    let legacy = parse(&json);
    let lib = cascade_library();
    let mut dev = FakeDevice::default_wgpu_like();
    for (boot, levels) in [
        (Some(scene), 4),
        (Some(map), 2),
        (Some(legacy), 1),
        (None, 1),
    ] {
        let entry = EntryWorld::test_player_entry(boot);
        assert_eq!(entry.is_partitioned(), levels == 2);
        let sun = entry.sun_cascades();
        let path = entry.lighting_path();
        let mut app = Application::default();
        entry.start(&mut app, 128, 128).unwrap();
        app.worlds
            .get_mut(&WorldId(1))
            .unwrap()
            .ecs
            .spawn((Pose::default(), Light(Default::default())));
        let (first, views) = sun_frame(&mut app, false);
        let next = AssetUid::deterministic("test", "next");
        app.assets
            .upsert_scene(next, Arc::new(SceneAsset::default()));
        app.play_session_mut()
            .unwrap()
            .set_rust_host(Box::new(Switch(next)));
        app.simulate(1. / 60.).unwrap();
        assert_eq!(app.play_session().unwrap().active_scene_uid, Some(next));
        app.worlds
            .get_mut(&WorldId(1))
            .unwrap()
            .ecs
            .spawn((Pose::default(), Light(Default::default())));
        let (second, after) = sun_frame(&mut app, false);
        assert_ne!(views.main.unwrap(), after.main.unwrap());
        // Android resumes with the copied settings even though the game
        // thread already consumed the entry. Native players use direct draw.
        for _ in 0..2 {
            let mut renderer = PbrRenderer::for_player(path, sun).unwrap();
            assert_eq!(
                renderer.sun_cascades.distance,
                if levels == 1 { 100. } else { 125.5 }
            );
            assert_eq!(
                renderer.sun_cascades.overlap,
                if levels == 1 { 0.1 } else { 0.25 }
            );
            for (frame, main) in [
                (&first, views.main.unwrap()),
                (&second, after.main.unwrap()),
            ] {
                assert!(
                    renderer
                        .draw(&mut dev, PbrShaders::web(&lib), frame)
                        .unwrap()
                );
                assert_eq!(renderer.active_sun_cascades(main), levels);
            }
        }
    }
}

fn shared_scene() -> Application {
    let mut app = Application::default();
    for id in 1..=6 {
        let target = RenderTarget {
            id: TargetId(id),
            kind: TargetKind::Texture,
            width: 128,
            height: 128,
        };
        app.targets.insert(target.id, target);
    }
    for id in [WorldId(1), WorldId(2), WorldId(3), WORLD_PLAY, WorldId(5)] {
        app.load_world_in_slot(id, &SceneAsset::default(), 128, 128)
            .unwrap();
        let world = app.worlds.get_mut(&id).unwrap();
        world.views[0].viewport.target = TargetId(id.0);
        world
            .ecs
            .spawn((Pose::default(), Light(Default::default())));
        if id == WorldId(1) {
            // A secondary camera listed first must not own the host readout.
            let mut camera = *world.ecs.get::<Camera>(world.views[0].main_camera).unwrap();
            camera.target = TargetId(6);
            let other = world.ecs.spawn(camera).id();
            world.views[0].cameras.insert(0, other);
        }
    }
    app
}

#[cfg(all(windows, feature = "native-editor"))]
#[test]
fn csm_browser_boot_and_editor_methods_share_one_state_borrow() {
    use crate::application::browser::{self, BrowserState};
    use crate::fileloader::cooked::{BOOT_MANIFEST_VERSION, BootManifest};
    let lib = cascade_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut json = serde_json::json!({
        "version": BOOT_MANIFEST_VERSION, "entry_scene": AssetUid::deterministic("test", "web"),
        "sun_cascades": {"count": 4},
    });
    browser::with(|state| {
        let draw = |s: &mut BrowserState, dev: &mut FakeDevice| {
            let (frame, views) = sun_frame(&mut s.app, false);
            draw_views(s.renderer_for_test(), dev, &lib, &frame, &views);
            s.main_sun_cascades()
        };
        for (cloud, count) in [(false, 4), (true, 4), (false, 1)] {
            if cloud {
                json["cloud"] = serde_json::json!({
                    "project": "test", "namespace": "test", "cooker": 1,
                    "post_process": crate::render::RenderQualitySettings::default(),
                });
            } else if count == 1 {
                json.as_object_mut().unwrap().remove("cloud");
                json.as_object_mut().unwrap().remove("sun_cascades");
            }
            let boot = BootManifest::parse_json(&serde_json::to_vec(&json).unwrap()).unwrap();
            *state.renderer_for_test() = BrowserState::player_renderer(&boot).unwrap();
            state.app = shared_scene();
            assert_eq!(state.main_sun_cascades(), None);
            assert_eq!(draw(state, &mut dev), Some(count));
            state.set_sun_cascades(boot.sun_cascades).unwrap();
            assert_eq!(state.main_sun_cascades(), Some(count));
            state
                .set_sun_cascades(SunCascades {
                    count: 2,
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(state.main_sun_cascades(), None);
            assert_eq!(draw(state, &mut dev), Some(2));
        }
        *state = BrowserState::default();
    });
}

#[test]
fn csm_shared_views_keep_camera_history_across_reorder_and_project_changes() {
    let mut app = shared_scene();
    let lib = add_cascades(storage_shader_library());
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let mut keys = [0; 6];
    let mut atlas_keys = [None; 6];
    for (step, (count, distance, overlap, age)) in [
        (1, 100., 0.1, 0),
        (1, 100., 0.1, 1),
        (4, 125., 0.2, 0),
        (4, 125., 0.2, 1),
        (4, 140., 0.2, 0),
        (4, 140., 0.2, 1),
        (4, 140., 0.3, 0),
        (2, 140., 0.3, 0),
        (2, 140., 0.3, 1),
        (1, 140., 0.3, 0),
        (1, 140., 0.3, 1),
    ]
    .into_iter()
    .enumerate()
    {
        let (mut frame, views) = sun_frame(&mut app, true);
        if step % 2 != 0 {
            frame.pbr_passes.reverse();
        }
        assert_eq!(frame.pbr_passes.len(), 6);
        assert_eq!(views.keys.len(), 3);
        let main = views.main.unwrap();
        renderer.set_sun_cascades(count, distance, overlap).unwrap();
        if age == 0 {
            assert_eq!(renderer.submitted_main_sun(main), None);
        }
        draw_views(&mut renderer, &mut dev, &lib, &frame, &views);
        for pass in &frame.pbr_passes {
            let id = pass.target.id.0;
            let slot = (id - 1) as usize;
            if step == 0 {
                keys[slot] = pass.view_key;
            }
            assert_eq!(keys[slot], pass.view_key);
            let project = matches!(id, 1 | 4 | 6);
            let texture = renderer.atlases[&pass.view_key].persistent.texture.resource_key();
            let previous = atlas_keys[slot].replace(texture);
            if age > 0 || (!project && step > 0) {
                assert_eq!(previous, Some(texture));
            }
            assert_eq!(
                renderer.active_sun_cascades(pass.view_key),
                if project { count } else { 1 }
            );
            assert_eq!(
                renderer.post_states[&pass.view_key].number,
                if project { age } else { step as u32 }
            );
        }
        assert_eq!(main, keys[0]);
        assert_eq!(renderer.submitted_main_sun(main), Some(count));
    }
}

#[test]
fn csm_main_submission_ignores_secondary_play_skips_errors_and_stale_worlds() {
    let mut app = shared_scene();
    let mut renderer = PbrRenderer::default();
    let lib = cascade_library();
    let old = shadow_clear_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let (mut frame, views) = sun_frame(&mut app, false);
    let main = views.main.unwrap();
    let report = |app: &Application, renderer: &PbrRenderer| {
        renderer.submitted_main_sun(app.main_scene_view_key()?)
    };
    renderer.set_sun_cascades(4, 100., 0.1).unwrap();
    assert_eq!(report(&app, &renderer), None);
    frame
        .pbr_passes
        .iter_mut()
        .find(|p| p.view_key == main)
        .unwrap()
        .lights
        .clear();
    draw_views(&mut renderer, &mut dev, &lib, &frame, &views);
    assert_eq!(report(&app, &renderer), Some(0));
    assert_eq!(
        renderer.active_sun_cascades(frame.pbr_passes[0].view_key),
        4
    );
    let (frame, views) = sun_frame(&mut app, false);
    for (library, actual) in [(&old, 1), (&lib, 4)] {
        draw_views(&mut renderer, &mut dev, library, &frame, &views);
        assert_eq!(report(&app, &renderer), Some(actual));
        assert_eq!(renderer.sun_cascades.count, 4);
    }
    // The host can submit a secondary-only frame, or skip the frame
    // entirely. Only a submitted main pass may establish a measurement.
    let mut secondary_only = frame.clone();
    secondary_only.pbr_passes.retain(|p| p.view_key != main);
    draw_views(&mut renderer, &mut dev, &lib, &secondary_only, &views);
    assert_eq!(report(&app, &renderer), None);
    draw_views(&mut renderer, &mut dev, &lib, &frame, &views);
    assert!(renderer.set_sun_cascades(3, 100., 0.1).is_err());
    assert_eq!(report(&app, &renderer), Some(4));
    assert!(
        !renderer
            .draw_scoped(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame::default(),
                Some(&views)
            )
            .unwrap()
    );
    assert_eq!(report(&app, &renderer), Some(4));
    renderer.set_sun_cascades(2, 100., 0.1).unwrap();
    assert!(
        !renderer
            .draw_scoped(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame::default(),
                Some(&views)
            )
            .unwrap()
    );
    let mut invalid = frame.clone();
    invalid.pbr_passes.push(frame.pbr_passes[0].clone());
    assert!(
        renderer
            .draw_scoped(&mut dev, PbrShaders::web(&lib), &invalid, Some(&views))
            .is_err()
    );
    assert_eq!(report(&app, &renderer), None);
    let mut caps = dev.capabilities();
    caps.max_texture_size_2d = 256;
    let mut limited = FakeDevice::new(caps);
    draw_views(&mut renderer, &mut limited, &lib, &frame, &views);
    assert_eq!(report(&app, &renderer), Some(1));
    assert_eq!(renderer.sun_cascades.count, 2);
    draw_views(&mut renderer, &mut dev, &lib, &frame, &views);
    assert_eq!(report(&app, &renderer), Some(2));
    app.set_active_world(WORLD_PLAY).unwrap();
    assert_eq!(report(&app, &renderer), None);
    let (play, keys) = sun_frame(&mut app, false);
    draw_views(&mut renderer, &mut dev, &lib, &play, &keys);
    assert_eq!(renderer.active_sun_cascades(play.pbr_passes[0].view_key), 2);
    assert_eq!(report(&app, &renderer), None);
    app.set_active_world(WorldId(1)).unwrap();
    assert_eq!(report(&app, &renderer), None);
    let (scene, keys) = sun_frame(&mut app, false);
    draw_views(&mut renderer, &mut dev, &lib, &scene, &keys);
    assert_eq!(report(&app, &renderer), Some(2));
    app.load_world_in_slot(WorldId(1), &SceneAsset::default(), 128, 128)
        .unwrap();
    assert_eq!(report(&app, &renderer), None);
    let (next, keys) = sun_frame(&mut app, false);
    draw_views(&mut renderer, &mut dev, &lib, &next, &keys);
    assert_eq!(report(&app, &renderer), Some(0));
}

#[test]
fn csm_shadow_graph_culls_per_page_and_preserves_local_depth() {
    let lib = cascade_library();
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_sun_cascades(4, 140., 0.15).unwrap();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut frame = mixed_view();
    let near = [0, 0, 512, 512];
    let local = [340, 682, 170, 170];
    let distant = [0, 1108, 256, 256];
    let mut key = None;
    for (step, (x, load)) in [(0., 2), (0., 0), (3., 1), (600., 1), (600., 0)]
        .into_iter()
        .enumerate()
    {
        let pass = &mut frame.pbr_passes[0];
        frame.number += 1;
        let view = pass.view_key;
        mutate_objects(pass, |objects| {
            objects[0].world_center[0] = x;
            objects[0].model.w_axis.x = x;
        });
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        device.validate_last_submission_bind_groups().unwrap();
        let atlas = &renderer.atlases[&view];
        assert_eq!(atlas.size(), [512, 1364]);
        let texture = atlas.persistent.texture.resource_key();
        assert_eq!(*key.get_or_insert(texture), texture);
        let graph = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let raster = graph
            .passes
            .iter()
            .find(|p| p.name == "ShadowMap" && !p.is_culled);
        let depth = raster.and_then(|p| {
            graph.accesses.iter().find(|a| {
                a.pass_id == p.id
                    && a.is_attachment
                    && graph.resources[a.resource_id as usize].name == "ShadowAtlas"
            })
        });
        assert_eq!(depth.map_or(0, |a| a.load_op), load, "step {step}");

        let commands = device.last_submission_commands();
        let mut viewport = [0; 4];
        let mut clears = Vec::new();
        let mut draws = Vec::new();
        for cmd in find_pass_commands(&commands, "ShadowMap") {
            match cmd {
                Cmd::Viewport(rect) => viewport = *rect,
                Cmd::Draw(..) => clears.push(viewport),
                Cmd::DrawIndexed(..) => draws.push(viewport),
                _ => {}
            }
        }
        if step == 0 {
            assert!(draws.contains(&near) && draws.contains(&local));
            assert!(
                draws.contains(&distant),
                "off-camera caster was lost: {draws:?}"
            );
        } else if step == 2 {
            assert_eq!(draws, [distant]);
        } else {
            assert!(draws.is_empty());
        }
        if load == 1 {
            assert_eq!(clears, [distant]);
        } else {
            assert!(clears.is_empty());
        }
    }
}

#[test]
fn csm_shadow_graph_clamps_to_device_limit_and_returns_to_single_level() {
    let lib = cascade_library();
    let mut caps = FakeDevice::default_wgpu_like().capabilities();
    caps.max_texture_size_2d = 980;
    let mut device = FakeDevice::new(caps);
    let mut renderer = PbrRenderer::default();
    let mut frame = mixed_view();
    let view = frame.pbr_passes[0].view_key;
    assert_eq!(renderer.sun_cascades.count, 1);
    for (count, height, redraw) in [
        (1, 852, true),
        (1, 852, false),
        (4, 980, true),
        (2, 980, true),
        (2, 980, false),
        (1, 852, true),
    ] {
        renderer.set_sun_cascades(count, 100., 0.1).unwrap();
        frame.number += 1;
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        device.validate_last_submission_bind_groups().unwrap();
        assert_eq!(renderer.atlases[&view].size(), [512, height]);
        assert_eq!(renderer.active_sun_cascades(view), count);
        let commands = device.last_submission_commands();
        assert_eq!(
            !find_pass_commands(&commands, "ShadowMap").is_empty(),
            redraw,
            "count {count}"
        );
    }
}

#[test]
fn csm_reflection_reload_falls_back_for_legacy_and_partial_libraries() {
    let modern = cascade_library();
    let old = shadow_clear_library();
    let mut partial = modern.clone();
    let clip = partial
        .shaders
        .iter_mut()
        .flat_map(|s| &mut s.variants)
        .find(|v| {
            v.pass == "forward"
                && v.values.get("USE_PLANAR_CLIP") == Some(&VariantValue::Bool(true))
        })
        .unwrap();
    clip.bindings.retain(|b| b.binding != 23);
    let mut device = FakeDevice::default_wgpu_like();
    device.capture_uploads = Some(Default::default());
    let mut renderer = PbrRenderer::default();
    let mut frame = mixed_view();
    let view = frame.pbr_passes[0].view_key;
    assert!(renderer.set_sun_cascades(3, 10., 0.1).is_err());
    assert!(renderer.set_sun_cascades(2, f32::INFINITY, 0.1).is_err());
    assert!(renderer.set_sun_cascades(4, 10., f32::NAN).is_err());
    renderer.set_sun_cascades(4, 140., 0.15).unwrap();
    for (lib, levels) in [
        (&old, 1),
        (&modern, 4),
        (&partial, 1),
        (&old, 1),
        (&modern, 4),
    ] {
        frame.number += 1;
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(lib), &frame)
                .unwrap()
        );
        device.validate_last_submission_bind_groups().unwrap();
        assert_eq!(renderer.active_sun_cascades(view), levels);
        let commands = device.last_submission_commands();
        assert!(!find_pass_commands(&commands, "ShadowMap").is_empty());
        let uploads = device.capture_uploads.as_ref().unwrap().borrow();
        if frame.number == 1 {
            assert!(!uploads.iter().any(|b| b.len() == 448));
        } else if frame.number == 2 {
            let data = uploads.iter().find(|b| b.len() == 448).unwrap();
            let f = |n: usize| f32::from_ne_bytes(data[n * 4..n * 4 + 4].try_into().unwrap());
            assert_eq!([f(3), f(6), f(11)], [4., -1., 140.]);
            assert!(f(8) > f(12) && f(15) < 140.);
            assert_eq!([f(92), f(93), f(94)], [0., 1108., 256.]);
            assert!(f(109) > 320. && f(97) < 50.);
            assert!((f(109) * f(110) - 59.5).abs() < 0.0001);
        }
    }
    frame.pbr_passes[0].lights.clear();
    frame.number += 1;
    assert!(
        renderer
            .draw(&mut device, PbrShaders::web(&modern), &frame)
            .unwrap()
    );
    assert_eq!(renderer.active_sun_cascades(view), 0);
    assert_eq!(renderer.atlases[&view].size(), [1, 1]);
}

#[test]
fn csm_deferred_only_package_uses_present_receivers_and_checks_active_fog() {
    let mut stripped = add_cascades(post_stack::deferred_library());
    for shader in &mut stripped.shaders {
        shader.variants.retain(|v| v.pass != "forward");
    }
    let post = stripped
        .shaders
        .iter_mut()
        .find(|s| s.name == "PostMock")
        .unwrap();
    for role in ["post_scatter", "post_fog", "post_dust"] {
        let mut v = post.variants[0].clone();
        v.pass = role.into();
        v.role = role.into();
        v.variant_key_hash = compute_variant_key_hash(role, &BTreeMap::new(), None);
        post.variants.push(v);
    }
    let mut modern_fog = stripped.clone();
    let marker = modern_fog
        .shaders
        .iter()
        .flat_map(|s| &s.variants)
        .flat_map(|v| &v.bindings)
        .find(|b| b.name == "sun_cascades")
        .unwrap()
        .clone();
    modern_fog
        .shaders
        .iter_mut()
        .flat_map(|s| &mut s.variants)
        .find(|v| v.role == "post_scatter")
        .unwrap()
        .bindings
        .push(marker);
    let mut old_tiled = modern_fog.clone();
    for v in old_tiled.shaders.iter_mut().flat_map(|s| &mut s.variants) {
        if v.role == "tiled_lighting" {
            v.bindings.retain(|b| b.name != "sun_cascades");
        }
    }
    let mut renderer = PbrRenderer::default();
    renderer.set_sun_cascades(4, 120., 0.2).unwrap();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut pass = make_test_pass(1, 20, false, false);
    pass.lights = shadow_test_pass().lights;
    let mut frame = Frame {
        pbr_passes: vec![pass],
        ..Default::default()
    };
    for (lib, fog, dust, count) in [
        (&stripped, false, 0., 4),
        (&stripped, true, 0., 1),
        (&modern_fog, true, 0., 4),
        (&modern_fog, true, 1., 1),
        (&old_tiled, false, 0., 1),
    ] {
        frame.number += 1;
        let post = &mut frame.pbr_passes[0].post_process;
        post.fog = fog;
        post.dust_intensity = dust;
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(lib), &frame)
                .unwrap()
        );
        dev.validate_last_submission_bind_groups().unwrap();
        assert_eq!(renderer.active_sun_cascades(20), count);
        assert!(!find_pass_commands(&dev.last_submission_commands(), "TiledLighting").is_empty());
    }
}
