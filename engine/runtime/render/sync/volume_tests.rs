use super::*;
use crate::{
    application::Application,
    binding::{BindingDeclaration, BindingRule, TargetKey, VolumeBinding},
    environment::{
        EnvironmentSettings,
        render_params::{
            self, GLOBAL_RENDER_PARAMS, POST_COLOR_GRADING, POST_DOF, POST_EXPOSURE, POST_FOG,
            PostProcessSlots, ViewLimits, ViewPostProcess,
        },
    },
    fileloader::{
        cooked::{CookedAsset, LightKind, SceneAsset},
        ecs_asset::{FalxComponent, Record},
        uid::AssetUid,
        volume::{VolumeAsset, VolumeSource},
    },
    foundation::ViewId,
    render::{
        ExposureMode, PostProcessSettings, RenderQualitySettings,
        features::{collect_lights, pack_user_globals},
    },
    scene::{
        Camera, Name, Pose, SoftEntityRef, Volume, VolumeListener, VolumeProfileBinding,
        VolumeSampleMode, VolumeShape, VolumeShapeKind, components::Hierarchy,
    },
    volume::{
        FieldSource, LinearColor, Operation, Profile, ProfileField, ProfileGroup, Value,
        VolumeTarget,
    },
};
use glam::Quat;
use std::collections::HashSet;

const MAIN: WorldId = WorldId(1);

fn row(id: u32) -> Record {
    let mut row = Record::new(id);
    row.put(Name(format!("entity {id}")));
    row.put(Hierarchy {
        parent: None,
        order: id,
    });
    row.put(Pose::default());
    row
}

fn post_group(name: &str, fields: &[(&str, Value)]) -> ProfileGroup {
    let (_, key, version) = render_params::required_groups()
        .into_iter()
        .find(|g| g.0 == name)
        .unwrap();
    ProfileGroup {
        id: name.into(),
        type_key: key.clone(),
        version,
        fields: fields
            .iter()
            .map(|(k, v)| ProfileField {
                key: (*k).into(),
                enabled: true,
                source: FieldSource::Constant(v.clone()),
            })
            .collect(),
    }
}

fn install_post_groups(app: &mut Application, uid: AssetUid, groups: Vec<ProfileGroup>) {
    app.install_streamed_asset(
        uid,
        CookedAsset::Volume(VolumeAsset {
            source: VolumeSource::Profile(Profile {
                uid,
                version: 1,
                groups,
            }),
            dependencies: Default::default(),
        }),
    );
}

#[test]
fn volume_post_per_camera_anchor_and_per_view_lens_follow_current_weather() {
    let (dry, rain, indoors) = (AssetUid([1; 16]), AssetUid([2; 16]), AssetUid([3; 16]));
    let mut global = row(1);
    global.put(EnvironmentSettings {
        speed: 3600.,
        ..Default::default()
    });
    global.put(Volume::default());
    global.put(VolumeProfileBinding {
        default_profile: Some(dry),
        weather: [("rain".into(), rain)].into(),
    });
    let mut local = row(2);
    local.put(Volume::default());
    local.put(VolumeShape {
        kind: VolumeShapeKind::Sphere,
        radius: 2.,
        ..Default::default()
    });
    local.put(VolumeProfileBinding {
        default_profile: Some(indoors),
        ..Default::default()
    });
    let quality = RenderQualitySettings {
        taa: true,
        ao: true,
        ..Default::default()
    };
    let mut app = Application::default();
    app.load_scene_asset(
        &SceneAsset {
            post_process: quality,
            entities: vec![global, local, row(3)],
            ..Default::default()
        },
        320,
        200,
    )
    .unwrap();
    install_post_groups(
        &mut app,
        dry,
        vec![
            post_group(
                POST_FOG,
                &[
                    ("fog", Value::Bool(true)),
                    ("sky_atmosphere", Value::Bool(true)),
                    ("sky_rayleigh", Value::Float(1.5)),
                ],
            ),
            post_group(POST_COLOR_GRADING, &[("filmic", Value::Bool(true))]),
            post_group(
                POST_EXPOSURE,
                &[
                    ("exposure_mode", Value::Enum("manual".into())),
                    ("exposure_ev", Value::Float(1.)),
                ],
            ),
            post_group(
                POST_DOF,
                &[
                    ("dof", Value::Bool(true)),
                    ("focus_distance", Value::Float(6.)),
                ],
            ),
        ],
    );
    install_post_groups(
        &mut app,
        rain,
        vec![post_group(
            POST_DOF,
            &[("focus_distance", Value::Float(12.))],
        )],
    );
    install_post_groups(
        &mut app,
        indoors,
        vec![post_group(
            POST_FOG,
            &[("fog_density", Value::Float(0.002))],
        )],
    );

    let world = app.worlds.get_mut(&MAIN).unwrap();
    let main = world.views[0].main_camera;
    world.ecs.get_mut::<Camera>(main).unwrap().exposure = 1.5;
    let camera = *world.ecs.get::<Camera>(main).unwrap();
    let mut second = world.views[0].clone();
    second.id = ViewId(2);
    world.views.push(second);
    let outside = world.ecs.spawn(camera).id();
    world.views[0].cameras.push(outside);
    let initial = app.frame(0.).unwrap().pbr_passes;
    assert_eq!(initial.len(), 3);
    let keys = initial.iter().map(|p| p.view_key).collect::<Vec<_>>();
    assert_eq!(keys.iter().collect::<HashSet<_>>().len(), 3);
    let android = cfg!(target_os = "android");
    // Sample the published camera again with explicit limits on every host.
    // The mobile view must not overwrite the sky switch in the source snapshot.
    let world = &app.worlds[&MAIN];
    let sample = |android| {
        world
            .volume_post_process(world.views[0].id, main, ViewLimits { android, ..Default::default() })
            .unwrap()
            .unwrap()
    };
    let mobile = sample(true);
    let expected_mobile = PostProcessSettings {
        exposure_mode: ExposureMode::Manual,
        exposure_ev: 1.,
        filmic: true,
        sky_rayleigh: 1.5,
        focus_distance: 6.,
        ..Default::default()
    };
    assert_eq!(mobile.settings, expected_mobile);
    assert!(mobile.adjustments.iter().any(|a| {
        a.reason == "Android compatibility mode" && a.fields.contains(&"sky_atmosphere")
    }));
    let desktop = sample(false).settings;
    assert!(desktop.sky_atmosphere && desktop.fog && desktop.dof && desktop.taa && desktop.ao);
    assert_eq!(desktop.sky_rayleigh, 1.5);
    for p in &initial {
        assert!(p.post_process.enabled() && p.post_process.filmic);
        assert_eq!(p.post_process.sky_atmosphere, !android);
        if android {
            assert_eq!(p.post_process, expected_mobile);
        }
    }
    assert!(initial.iter().all(|p| p.post_process.focus_distance == 6.));
    let world = app.worlds.get_mut(&MAIN).unwrap();
    world.ecs.entity_mut(main).insert(VolumeListener {
        mode: VolumeSampleMode::Anchor,
        anchor: Some(SoftEntityRef::Local { source_id: 3 }),
        ..Default::default()
    });
    let slots = PostProcessSlots::new(world.volumes().table().unwrap()).unwrap();
    let target = VolumeTarget::View(world.views[0].id, world.entity_handle(main).unwrap());
    let lens = world
        .volume_commands()
        .acquire(Default::default(), target, "director", 1, 1.)
        .unwrap();
    world
        .volume_commands()
        .set(lens, slots.dof.focus_distance, 2.)
        .unwrap();
    world
        .volume_commands()
        .transition([("rain".into(), 1.)].into(), 2.)
        .unwrap();

    let frame = app.frame(1.).unwrap();
    let passes = &frame.pbr_passes;
    for (i, p) in passes.iter().enumerate() {
        assert_eq!(p.view_key, keys[i]);
        assert_eq!(p.camera, camera.pose);
        assert_eq!(p.exposure, 1.5);
        assert_eq!(p.post_process.exposure_gain(p.exposure), 3.);
        assert_eq!(p.post_process.focus_distance, if i == 0 { 2. } else { 9. });
        assert_eq!(
            p.post_process.fog_density,
            if android || i == 1 {
                PostProcessSettings::default().fog_density
            } else {
                0.002
            }
        );
    }
    let world = app.worlds.get_mut(&MAIN).unwrap();
    assert_eq!(world.volumes().hour(), 1.);
    assert_eq!(world.post_process, quality);
    assert_eq!(world.ecs.get::<Camera>(main).unwrap().pose, camera.pose);
    assert!(world.volume_commands().release(lens));
    world.views[1].orthographic_height = Some(4.);
    let released = app.frame(1.).unwrap().pbr_passes;
    assert_eq!(released[0].view_key, keys[0]);
    assert_eq!(released[0].post_process.focus_distance, 12.);
    assert_eq!(released[0].post_process.dof, !android);
    assert_eq!(released[1].post_process.taa, !android);
    assert_eq!(released[2].orthographic_height, Some(4.));
    let ortho = released[2].post_process;
    assert_eq!(ortho.ao, !android);
    assert!(!ortho.dof && !ortho.taa);
    assert_eq!(ortho.fog, !android);
    assert_eq!(ortho.fog, released[0].post_process.fog);
    assert_eq!(ortho.fog_density, released[0].post_process.fog_density);
    app.set_post_process(MAIN, quality, true).unwrap();
    assert!(
        app.frame(0.)
            .unwrap()
            .pbr_passes
            .iter()
            .all(|p| p.post_process == PostProcessSettings::default())
    );
    assert_eq!(app.worlds[&MAIN].post_process, quality);
}

#[test]
fn volume_post_projection_cut_is_local_and_quality_settings_stay_live() {
    let mut app = Application::default();
    app.load_scene_asset(&SceneAsset::default(), 320, 200)
        .unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let mut other = w.views[0].clone();
    other.id = ViewId(2);
    w.views.push(other);
    let mut quality = RenderQualitySettings {
        taa: true,
        motion_blur: true,
        ao: true,
        ..Default::default()
    };
    w.post_process = quality;
    let before = app.frame(0.).unwrap().pbr_passes;
    quality.history_weight = 0.75;
    quality.ao_full_res = true;
    app.worlds.get_mut(&MAIN).unwrap().post_process = quality;
    app.set_orthographic_height(Some(5.)).unwrap();
    let after = app.frame(0.).unwrap().pbr_passes;
    assert_ne!(after[0].view_key, before[0].view_key);
    assert_eq!(after[1].view_key, before[1].view_key);
    assert!(!after[0].post_process.fog && !after[1].post_process.fog);
    let expected_mobile = PostProcessSettings {
        history_weight: 0.75,
        ao_full_res: true,
        ..Default::default()
    };
    for orthographic in [false, true] {
        let limits = ViewLimits { android: true, orthographic, ..Default::default() };
        assert_eq!(
            ViewPostProcess::limited(quality.to_post_process(), limits).settings,
            expected_mobile
        );
    }
    assert_eq!(
        after[1].post_process,
        if cfg!(target_os = "android") {
            expected_mobile
        } else {
            quality.to_post_process()
        }
    );
    assert!(!after[0].post_process.taa && !after[0].post_process.motion_blur);
    assert_eq!(app.worlds[&MAIN].post_process, quality);
}

#[test]
fn volume_effective_component_deltas_restore_only_live_active_bases() {
    use crate::scene::streaming::SourceActivity;

    let mut world = World::new(MAIN);
    let assets = AssetStore::default();
    let base = Light(LightData::default());
    let entity = world.ecs.spawn((base, Environment::default())).id();
    let mut scene = RenderScene::new(MAIN);
    let mut sync = |w: &mut World, count| {
        let delta = extract_world_delta(w, &assets);
        assert_eq!(
            delta.render_states.len(),
            count,
            "{:?}",
            delta.render_states
        );
        scene.apply_delta(delta).unwrap();
        (
            scene.lights.get(&entity).map(|l| l.data.intensity),
            scene.environments.get(&entity).map(|e| e.ambient_intensity),
        )
    };
    assert_eq!(sync(&mut world, 2), (Some(3.), Some(0.25)));
    let derived = |v| {
        (
            Resolved(Light(LightData {
                intensity: v,
                ..base.0
            })),
            Resolved(Environment {
                ambient_intensity: v,
                ..Default::default()
            }),
        )
    };
    world.ecs.entity_mut(entity).insert(derived(5.));
    assert_eq!(sync(&mut world, 2), (Some(5.), Some(5.)));
    world.ecs.entity_mut(entity).insert(derived(7.));
    assert_eq!(sync(&mut world, 2), (Some(7.), Some(7.)));
    world.ecs.get_mut::<Light>(entity).unwrap().0.intensity = 6.;
    assert_eq!(sync(&mut world, 0), (Some(7.), Some(7.)));
    world
        .ecs
        .entity_mut(entity)
        .remove::<(Resolved<Light>, Resolved<Environment>)>();
    assert_eq!(sync(&mut world, 2), (Some(6.), Some(0.25)));
    sync(&mut world, 0);
    world
        .ecs
        .entity_mut(entity)
        .insert((SourceActivity(false), derived(9.)));
    assert_eq!(sync(&mut world, 2), (None, None));
    world.ecs.entity_mut(entity).remove::<SourceActivity>();
    assert_eq!(sync(&mut world, 2), (Some(9.), Some(9.)));
    world
        .ecs
        .entity_mut(entity)
        .remove::<(Light, Resolved<Light>, Environment, Resolved<Environment>)>();
    assert_eq!(sync(&mut world, 2), (None, None));
    sync(&mut world, 0);
}

fn binding(accepted: Vec<TargetKey>, rules: Vec<BindingRule>) -> VolumeBinding {
    VolumeBinding {
        declarations: vec![BindingDeclaration {
            group: "Light".into(),
            accepted,
            rules,
            ..Default::default()
        }],
    }
}

#[test]
fn volume_world_deltas_feed_both_views_and_resume_from_current_values() {
    let mut app = Application::default();
    app.load_scene_asset(&SceneAsset::default(), 320, 200)
        .unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let mut second = w.views[0].clone();
    second.id = ViewId(2);
    w.views.push(second);
    w.global_params.custom[3] = [1., 2., 3., 4.];
    let baseline = w.global_params;
    let scale = binding(
        vec![],
        vec![BindingRule {
            source: "intensity_scale".into(),
            target: TargetKey::new(Light::KEY, "intensity"),
            operation: Operation::Multiply,
            weight: 1.,
        }],
    );
    let [a, b] = [100., 200.].map(|intensity| {
        w.ecs
            .spawn((
                Light(LightData {
                    kind: LightKind::Point,
                    intensity,
                    ..Default::default()
                }),
                scale.clone(),
            ))
            .id()
    });
    let sun = w
        .ecs
        .spawn((
            Pose::default(),
            Light(LightData::default()),
            Environment::default(),
            binding(
                vec![
                    TargetKey::new(Pose::KEY, "rotation"),
                    TargetKey::new(Light::KEY, "color"),
                    TargetKey::new(Environment::KEY, "ambient_intensity"),
                    TargetKey::new(Environment::KEY, "skybox_intensity"),
                ],
                vec![],
            ),
        ))
        .id();
    w.ecs.entity_mut(a).insert(Pose {
        translation: [0., 0., 1.],
        ..Default::default()
    });
    w.set_parent(a, sun).unwrap();
    let first = app.frame(0.).unwrap();
    let initial_shadow = collect_lights(&first.pbr_passes[0], 0.).shadow_vp;
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let table = w.volumes().table().unwrap();
    let scale = table.slot("Light", "intensity_scale").unwrap();
    let rotation = table.slot("Light", "rotation").unwrap();
    let color = table.slot("Light", "color").unwrap();
    let ambient = table.slot("Light", "ambient_intensity").unwrap();
    let sky = table.slot("Light", "skybox_intensity").unwrap();
    let wind = table.slot(GLOBAL_RENDER_PARAMS, "wind").unwrap();
    let blend = table
        .slot(GLOBAL_RENDER_PARAMS, "baked_lighting_blend")
        .unwrap();
    let layer = {
        let mut commands = w.volume_commands();
        let layer = commands
            .acquire(Default::default(), VolumeTarget::World, "weather", 0, 1.)
            .unwrap();
        commands.set(layer, scale, 0.6).unwrap();
        commands
            .set(
                layer,
                rotation,
                Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            )
            .unwrap();
        commands
            .set(layer, color, LinearColor([2., 1., 0.]))
            .unwrap();
        commands.set(layer, ambient, 1.5).unwrap();
        commands.set(layer, sky, 0.5).unwrap();
        commands.set(layer, wind, [0., 1., 0., 7.]).unwrap();
        commands.set(layer, blend, 0.75).unwrap();
        layer
    };

    let changed = app.game(0.).unwrap();
    assert_eq!(changed[0].0.render_states.len(), 4);
    let frame = app.render(changed).unwrap();
    assert_eq!(frame.pbr_passes.len(), 2);
    let w = &app.worlds[&MAIN];
    assert!(
        w.volumes().diagnostics.is_empty(),
        "{:?}",
        w.volumes().diagnostics
    );
    assert_eq!(w.global_params, baseline);
    for (e, intensity) in [(a, 100.), (b, 200.)] {
        assert_eq!(w.ecs.get::<Light>(e).unwrap().0.intensity, intensity);
    }
    for pass in &frame.pbr_passes {
        assert_eq!(pass.environment.ambient_intensity, 1.5);
        assert_eq!(pass.environment.skybox_intensity, 0.5);
        assert_eq!(pass.global_params.custom, baseline.custom);
        assert_eq!(pass.global_params.baked_lighting_blend, 0.75);
        let globals = pack_user_globals(0., 0., 0., 0, &pass.global_params);
        assert_eq!(&globals[28..32], &7f32.to_le_bytes());
        let lights = collect_lights(pass, 0.);
        assert!(lights.shadow_enabled);
        assert_ne!(lights.shadow_vp, initial_shadow);
        assert!(lights.sun_dir.abs_diff_eq(Vec3::X, 1e-5));
        assert_eq!(lights.sun_color, Vec3::new(6., 3., 0.));
        assert_eq!(lights.punctual.len(), 2);
        for light in lights.punctual {
            let pos = Vec3::from_slice(&light.pos_kind);
            let expected = if pos == Vec3::ZERO {
                120.
            } else {
                assert!(pos.abs_diff_eq(Vec3::X, 1e-5));
                60.
            };
            assert!((light.color_intensity[0] - expected).abs() < 2e-5);
        }
    }
    let still = app.game(0.).unwrap();
    assert!(still[0].0.transforms.is_empty() && still[0].0.render_states.is_empty());
    app.render(still).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    w.volume_commands().set(layer, scale, 0.25).unwrap();
    let updated = app.game(0.).unwrap();
    assert_eq!(updated[0].0.render_states.len(), 2);
    app.render(updated).unwrap();
    assert_eq!(app.render_scenes[&MAIN].lights[&a].data.intensity, 25.);

    app.simulate(1.).unwrap();
    let resume = app.game(0.).unwrap();
    assert!(resume[0].0.reset);
    app.render(resume).unwrap();
    assert_eq!(app.render_scenes[&MAIN].lights[&b].data.intensity, 50.);
    assert_eq!(
        app.render_scenes[&MAIN].environments[&sun].skybox_intensity,
        0.5
    );
    assert!(
        app.worlds
            .get_mut(&MAIN)
            .unwrap()
            .volume_commands()
            .release(layer)
    );
    let released = app.game(0.).unwrap();
    assert_eq!(released[0].0.render_states.len(), 4);
    let frame = app.render(released).unwrap();
    let scene = &app.render_scenes[&MAIN];
    assert_eq!(scene.lights[&a].model.w_axis.truncate(), Vec3::Z);
    assert_eq!(scene.lights[&a].data.intensity, 100.);
    assert_eq!(scene.lights[&b].data.intensity, 200.);
    assert_eq!(scene.active_environment(), EnvironmentProxyDesc::default());
    assert_eq!(scene.global_params, baseline);
    assert_eq!(
        collect_lights(&frame.pbr_passes[0], 0.).shadow_vp,
        initial_shadow
    );
}
