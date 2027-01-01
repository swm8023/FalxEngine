mod gameplay;

use crate::{
    application::Application,
    environment::{EnvironmentSettings, WorldClock},
    fileloader::{cooked::SceneAsset, ecs_asset::Record},
    foundation::{ViewId, WorldId},
    scene::{Name, Pose, components::Hierarchy},
};

fn row(id: u32) -> Record {
    let mut r = Record::new(id);
    r.put(Name(format!("entity {id}")));
    r.put(Hierarchy {
        parent: None,
        order: id,
    });
    r.put(Pose::default());
    r
}

#[test]
fn volume_simulate_advances_root_clock_once_for_two_views() {
    let mut root = row(1);
    root.put(EnvironmentSettings {
        hour: 23.,
        speed: 3600.,
        ..Default::default()
    });
    let mut app = Application::default();
    app.load_scene_asset(
        &SceneAsset {
            entities: vec![root],
            ..Default::default()
        },
        320,
        200,
    )
    .unwrap();
    let id = WorldId(1);
    let world = app.worlds.get_mut(&id).unwrap();
    assert_eq!(world.volumes().hour(), 23.);
    assert_eq!(
        world.volumes().read(VolumeTarget::World, fog_slot(world)),
        Some(crate::render::PostProcessSettings::default().fog_density)
    );
    let mut second = world.views[0].clone();
    second.id = ViewId(2);
    world.views.push(second);
    app.simulate(1.5).unwrap();
    assert_eq!(
        app.worlds[&id]
            .ecs
            .get_resource::<WorldClock>()
            .map(WorldClock::hour),
        Some(0.5)
    );
    app.simulate(0.).unwrap();
    assert_eq!(app.worlds[&id].ecs.resource::<WorldClock>().hour(), 0.5);
}

use super::*;
use crate::{
    binding::{
        BindingDeclaration, BindingRule, NativeProfile, Resolved, TargetKey, VolumeBinding,
    },
    ecs::{DetectChanges, Entity},
    environment::{
        WeatherState,
        render_params::{self, POST_DOF, POST_FOG, ViewLimits},
    },
    fileloader::{
        cooked::{CellAsset, CellId, CookedAsset, LightData, LightKind},
        ecs_asset::FalxComponent,
        uid::{AssetUid, ResourceKind},
        volume::{VolumeAsset, VolumeRegistry, VolumeSource},
    },
    foundation::TargetId,
    scene::{
        Camera, Environment, Light, SoftEntityRef, Volume, VolumeFallback, VolumeListener,
        VolumeProfileBinding, VolumeSampleMode, VolumeShape, VolumeShapeKind, World,
        WorldTransform,
        components::{LightProfile, volume_bindings},
    },
};
use glam::{Quat, Vec3};
use std::collections::BTreeMap;

const MAIN: WorldId = WorldId(1);

fn uid(n: u8) -> AssetUid {
    AssetUid([n; 16])
}

fn profile(app: &mut Application, n: u8, version: u32, groups: Vec<ProfileGroup>) {
    app.install_streamed_asset(
        uid(n),
        CookedAsset::Volume(VolumeAsset {
            source: VolumeSource::Profile(Profile {
                uid: uid(n),
                version,
                groups,
            }),
            dependencies: BTreeMap::new(),
        }),
    );
}

fn fog(value: f32) -> ProfileGroup {
    ProfileGroup {
        id: POST_FOG.into(),
        type_key: render_params::definitions()[0].key.clone(),
        version: 1,
        fields: vec![ProfileField {
            key: "fog_density".into(),
            enabled: true,
            source: FieldSource::Constant(Value::Float(value)),
        }],
    }
}

fn source(id: u32, radius: f32, default: Option<u8>, rain: Option<u8>) -> Record {
    let mut r = row(id);
    r.put(Volume {
        blend_distance: 2.,
        ..Default::default()
    });
    r.put(VolumeShape {
        kind: if radius > 0. {
            VolumeShapeKind::Sphere
        } else {
            VolumeShapeKind::Global
        },
        radius: radius.max(1.),
        ..Default::default()
    });
    r.put(VolumeProfileBinding {
        default_profile: default.map(uid),
        weather: rain.into_iter().map(|n| ("rain".into(), uid(n))).collect(),
    });
    r
}

fn scene(entities: Vec<Record>) -> Application {
    let mut app = Application::default();
    app.load_scene_asset(
        &SceneAsset {
            entities,
            ..Default::default()
        },
        320,
        200,
    )
    .unwrap();
    app
}

fn anchor(id: u32) -> VolumeListener {
    VolumeListener {
        mode: VolumeSampleMode::Anchor,
        anchor: Some(SoftEntityRef::Local { source_id: id }),
        layer_mask: 1,
    }
}

fn fog_scene() -> Application {
    let mut global = source(1, 0., Some(1), Some(2));
    global.put(EnvironmentSettings {
        weights: [("sun".into(), 3.), ("rain".into(), 1.)].into(),
        ..Default::default()
    });
    let mut app = scene(vec![
        global,
        source(2, 5., None, Some(3)),
        source(3, 1., Some(4), None),
        row(4),
    ]);
    for (n, value) in [(1, 0.004), (2, 0.012), (3, 0.024), (4, 0.002)] {
        profile(&mut app, n, 1, vec![fog(value)]);
    }
    app
}

fn close(a: f32, b: f32) {
    assert!((a - b).abs() < 1e-6, "{a} != {b}");
}

fn fog_slot(w: &World) -> Slot<f32> {
    w.volumes()
        .table()
        .unwrap()
        .slot(POST_FOG, "fog_density")
        .unwrap()
}

fn view(w: &World, view: u32, camera: Entity) -> VolumeTarget {
    VolumeTarget::View(ViewId(view), w.entity_handle(camera).unwrap())
}

#[test]
fn volume_default_shape_prefetches_root_and_waits_for_weather_like_explicit_global() {
    let world_fog = |w: &World| w.volumes().read(VolumeTarget::World, fog_slot(w)).unwrap();
    for explicit in [true, false] {
        let mut root = source(1, 0., Some(1), Some(2));
        if !explicit {
            root.components.remove(VolumeShape::KEY);
        }
        root.validate_values(false, None, None).unwrap();
        assert_eq!(root.volume_baseline(), Some(uid(1)));
        let mut app = scene(vec![root]);
        app.simulate(0.).unwrap();
        assert!(
            !app.worlds[&MAIN].volumes().required_ready(),
            "explicit={explicit}"
        );
        assert!(
            app.lifecycle
                .entry(uid(1), ResourceKind::VolumeProfile)
                .unwrap()
                .required_refs
                > 0
        );
        profile(&mut app, 1, 1, vec![fog(0.01)]);
        app.simulate(0.).unwrap();
        let w = app.worlds.get_mut(&MAIN).unwrap();
        assert!(w.volumes().required_ready());
        close(world_fog(w), 0.01);
        w.volume_commands()
            .transition([("rain".into(), 1.)].into(), 0.)
            .unwrap();
        app.simulate(1.).unwrap();
        let w = &app.worlds[&MAIN];
        assert!(!w.volumes().required_ready());
        close(world_fog(w), 0.01);
        profile(&mut app, 2, 1, vec![fog(0.03)]);
        app.simulate(0.).unwrap();
        let w = &app.worlds[&MAIN];
        assert!(w.volumes().required_ready());
        close(world_fog(w), 0.03);
    }
}

#[test]
fn volume_default_shape_sorts_before_locals_and_preserves_explicit_geometry_errors() {
    for explicit in [true, false] {
        let mut global = source(2, 0., Some(2), None);
        global.put(Volume {
            priority: 10,
            ..Default::default()
        });
        if !explicit {
            global.components.remove(VolumeShape::KEY);
        }
        let mut app = scene(vec![
            source(1, 1., Some(1), None),
            global,
            source(3, 0., Some(3), None),
        ]);
        for (n, value) in [(1, 0.01), (2, 0.02), (3, 0.03)] {
            profile(&mut app, n, 1, vec![fog(value)]);
        }
        app.simulate(0.).unwrap();
        let w = app.worlds.get_mut(&MAIN).unwrap();
        let sphere = w.source_id_to_entity[&1];
        let root = w.source_id_to_entity[&2];
        let slot = fog_slot(w);
        let v = w.volumes();
        let trace = v.trace_at(slot.group(), Vec3::ZERO, 1).unwrap();
        assert_eq!(
            trace
                .candidates
                .iter()
                .map(|c| (c.entity, c.key.local))
                .collect::<Vec<_>>(),
            [
                (w.source_id_to_entity[&3], false),
                (root, false),
                (sphere, true)
            ],
            "explicit={explicit}, diagnostics={:?}",
            v.diagnostics
        );
        assert_eq!(w.ecs.get::<VolumeShape>(root).is_some(), explicit);
        assert_eq!(
            w.volume_sort_key(w.entity_handle(root).unwrap()).as_ref(),
            Some(&trace.candidates[1].key)
        );
        assert!(v.diagnostics.is_empty());
        close(v.read(VolumeTarget::World, slot).unwrap(), 0.02);
        for (x, expected) in [(0., 0.01), (2., 0.015), (4., 0.02)] {
            close(
                v.query(slot.group(), Vec3::X * x, 1)
                    .unwrap()
                    .read(slot)
                    .unwrap(),
                expected,
            );
        }

        // A malformed explicit shape must be skipped, never promoted to Global.
        w.ecs.get_mut::<VolumeShape>(sphere).unwrap().radius = 0.;
        app.simulate(0.).unwrap();
        let v = app.worlds[&MAIN].volumes();
        assert!(
            v.diagnostics
                .iter()
                .any(|s| s.contains("positive finite radius"))
        );
        close(
            v.query(slot.group(), Vec3::ZERO, 1)
                .unwrap()
                .read(slot)
                .unwrap(),
            0.02,
        );
    }
}

#[test]
fn volume_forest_and_cave_follow_anchor_and_keep_camera_and_queries_independent() {
    let mut app = fog_scene();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let player = w.source_id_to_entity[&4];
    let camera = w.views[0].main_camera;
    let mut outside = *w.ecs.get::<Camera>(camera).unwrap();
    outside.pose.eye = [9., 0., 0.];
    w.ecs.entity_mut(camera).insert((outside, anchor(4)));
    let other = w.ecs.spawn(outside).id();
    w.views[0].cameras.push(other);
    let target = view(w, 1, camera);
    let exterior = view(w, 1, other);
    let entity = VolumeTarget::Entity(w.entity_handle(player).unwrap());
    let request = w
        .volume_commands()
        .acquire(Default::default(), entity, "player", 0, 1.)
        .unwrap();
    w.volume_commands().request(request, POST_FOG).unwrap();
    let mut values = Vec::new();
    for (x, expected) in [
        (9., 0.006),
        (6., 0.0075),
        (4., 0.009),
        (2., 0.0055),
        (0., 0.002),
    ] {
        let w = app.worlds.get_mut(&MAIN).unwrap();
        w.ecs.get_mut::<Pose>(player).unwrap().translation[0] = x;
        app.simulate(0.25).unwrap();
        let w = &app.worlds[&MAIN];
        let v = w.volumes();
        assert!(v.diagnostics.is_empty(), "{:?}", v.diagnostics);
        let slot = fog_slot(w);
        let value = v.read(target, slot).unwrap();
        values.push(value);
        close(value, expected);
        close(v.read(exterior, slot).unwrap(), 0.006);
        close(v.read(entity, slot).unwrap(), expected);
        close(v.read(VolumeTarget::World, slot).unwrap(), 0.006);
        let before = (v.stats, v.hour(), app.lifecycle.stats().active_leases);
        let trace = v.trace(target, slot.group()).unwrap();
        assert_eq!(trace.point.source, w.entity_handle(player));
        let branches = &trace.sample.trace(slot).unwrap().branches;
        assert_eq!(branches.len(), 2);
        if x == 6. {
            assert_eq!(branches["sun"].value, Value::Float(0.004));
            assert_eq!(branches["rain"].value, Value::Float(0.018));
        }
        close(
            v.query(slot.group(), Vec3::new(x, 0., 0.), 1)
                .unwrap()
                .read(slot)
                .unwrap(),
            expected,
        );
        assert_eq!(
            before,
            (v.stats, v.hour(), app.lifecycle.stats().active_leases)
        );
        assert_eq!(
            w.ecs.get::<Camera>(camera).unwrap().pose.eye,
            outside.pose.eye
        );
        close(
            w.volume_post_process(
                ViewId(1),
                camera,
                ViewLimits {
                    android: false,
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap()
            .settings
            .fog_density,
            expected,
        );
    }
    println!("anchor fog = {values:?}");
    let w = app.worlds.get_mut(&MAIN).unwrap();
    w.ecs
        .entity_mut(player)
        .insert(crate::scene::streaming::SourceActivity(false));
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    assert_eq!(
        w.volumes().point(target).unwrap().fallback,
        Some(VolumeFallback::AnchorUnavailable)
    );
    close(w.volumes().read(target, fog_slot(w)).unwrap(), 0.006);
    let w = app.worlds.get_mut(&MAIN).unwrap();
    w.ecs
        .entity_mut(player)
        .remove::<crate::scene::streaming::SourceActivity>();
    let cave = w.source_id_to_entity[&3];
    w.ecs.get_mut::<Volume>(cave).unwrap().layer_mask = 2;
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    close(w.volumes().read(target, fog_slot(w)).unwrap(), 0.009);
    assert_eq!(w.volumes().point(target).unwrap().fallback, None);
}

#[test]
fn volume_weather_wait_retry_view_override_release_and_generation_revoke() {
    let mut app = scene(vec![source(1, 0., Some(1), Some(2)), row(2)]);
    profile(&mut app, 1, 1, vec![fog(0.01)]);
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let mut second = w.views[0].clone();
    second.id = ViewId(2);
    let camera = second.main_camera;
    w.views.push(second);
    let a = view(w, 1, camera);
    let b = view(w, 2, camera);
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let slot = fog_slot(w);
    let holder = VolumeHolder {
        generation: Some(9),
        behavior: Some(3),
        entity: w.entity_handle(w.source_id_to_entity[&2]),
    };
    let handle = w
        .volume_commands()
        .acquire(holder, a, "director", 20, 1.)
        .unwrap();
    w.volume_commands().set(handle, slot, 0.05).unwrap();
    w.volume_commands()
        .transition([("rain".into(), 1.)].into(), 2.)
        .unwrap();
    close(w.volumes().read(a, slot).unwrap(), 0.01); // commands not yet committed
    app.simulate(1.).unwrap();
    assert!(!app.worlds[&MAIN].volumes().required_ready());
    app.lifecycle
        .on_failed(uid(2), ResourceKind::VolumeProfile, "offline".into(), false);
    app.simulate(1.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    assert!(
        w.volumes()
            .diagnostics
            .iter()
            .any(|s| s.contains("offline"))
    );
    assert_eq!(w.volumes().weather().unwrap().get("rain"), 0.);
    close(w.volumes().read(a, slot).unwrap(), 0.05);
    close(w.volumes().read(b, slot).unwrap(), 0.01);
    w.volume_commands().retry_failed();
    app.simulate(0.).unwrap();
    profile(&mut app, 2, 1, vec![fog(0.03)]);
    app.simulate(1.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    assert_eq!(w.ecs.resource::<WeatherState>().progress(), 0.5);
    assert_eq!(slot, fog_slot(w));
    close(w.volumes().read(a, slot).unwrap(), 0.05);
    close(w.volumes().read(b, slot).unwrap(), 0.02);
    assert_eq!(
        w.volumes()
            .trace(a, slot.group())
            .unwrap()
            .sample
            .trace(slot)
            .unwrap()
            .overrides[0]
            .source,
        "director"
    );
    w.volume_commands().set_weight(handle, 0.5).unwrap();
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    close(w.volumes().read(a, slot).unwrap(), 0.035);
    assert!(w.volume_commands().release(handle));
    app.simulate(1.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    close(w.volumes().read(a, slot).unwrap(), 0.03);
    let handle = w
        .volume_commands()
        .acquire(holder, b, "director", 10, 1.)
        .unwrap();
    w.volume_commands().set(handle, slot, 0.2).unwrap();
    w.volume_commands().revoke_generation(9);
    assert!(w.volume_commands().set(handle, slot, 0.).is_err());
    assert!(
        w.volume_commands()
            .acquire(holder, b, "late", 10, 1.)
            .is_err()
    );
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    close(w.volumes().read(b, fog_slot(w)).unwrap(), 0.03);
}

fn scale_binding(target: SoftEntityRef) -> VolumeBinding {
    VolumeBinding {
        declarations: vec![BindingDeclaration {
            group: "Light".into(),
            target,
            rules: vec![BindingRule {
                source: "intensity_scale".into(),
                target: TargetKey::new(Light::KEY, "intensity"),
                operation: Operation::Multiply,
                weight: 1.,
            }],
            ..Default::default()
        }],
    }
}

fn lamp(intensity: f32) -> Light {
    Light(LightData {
        kind: LightKind::Point,
        intensity,
        ..Default::default()
    })
}

fn resolved(w: &World, e: Entity) -> Option<f32> {
    w.ecs.get::<Resolved<Light>>(e).map(|l| l.0.0.intensity)
}

fn scale(value: f32) -> ProfileGroup {
    LightProfile {
        intensity_scale: value,
        ..Default::default()
    }
    .group("Light")
}

#[test]
fn volume_ten_thousand_real_ecs_lights_one_program() {
    use crate::platform::time::Instant;
    let mut app = scene(vec![source(1, 0., Some(1), None)]);
    profile(&mut app, 1, 1, vec![scale(0.6)]);
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let listener = VolumeListener {
        mode: VolumeSampleMode::World,
        ..Default::default()
    };
    let binding = scale_binding(SoftEntityRef::SelfEntity);
    let lights = (0..10_000)
        .map(|i| {
            w.ecs
                .spawn((
                    lamp(100. + (i % 2) as f32 * 100.),
                    listener.clone(),
                    binding.clone(),
                ))
                .id()
        })
        .collect::<Vec<_>>();
    for i in 0..4 {
        let start = Instant::now();
        app.simulate(1. / 60.).unwrap();
        let elapsed = start.elapsed();
        let w = &app.worlds[&MAIN];
        let stats = w.volumes().stats;
        println!("volume 10000 lights frame {i}: {elapsed:?}, {stats:?}");
        assert_eq!(stats.programs, 1);
        assert_eq!(stats.rebinds, if i == 0 { 10_000 } else { 0 });
        assert_eq!(stats.writes, if i == 0 { 10_000 } else { 0 });
        assert_eq!(stats.waiting + stats.conflicts, 0);
        if i == 0 {
            assert!(stats.cache_hits >= 9999);
        } else {
            assert_eq!(stats.samples, 0);
            assert!(stats.cache_hits <= 24, "{stats:?}");
        }
        for (j, &lamp) in lights.iter().enumerate() {
            assert!(
                (resolved(w, lamp).unwrap() - if j % 2 == 0 { 60. } else { 120. }).abs() < 0.00002
            );
        }
    }
}

#[test]
fn volume_pose_propagates_to_child_same_frame_and_child_volume_next_frame() {
    let mut sun = row(2);
    sun.put(VolumeBinding {
        declarations: vec![BindingDeclaration {
            group: "Light".into(),
            sampling: Some(VolumeListener {
                mode: VolumeSampleMode::World,
                ..Default::default()
            }),
            accepted: vec![TargetKey::new(Pose::KEY, "rotation")],
            ..Default::default()
        }],
    });
    let mut moving = source(3, 1., Some(2), None);
    moving.put(Hierarchy {
        parent: Some(2),
        order: 0,
    });
    moving.put(Pose {
        translation: [5., 0., 0.],
        ..Default::default()
    });
    let region = source(1, 0., Some(1), None);
    let mut app = scene(vec![region, sun, moving]);
    let rotation = Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2);
    profile(
        &mut app,
        1,
        1,
        vec![
            LightProfile {
                rotation,
                ..Default::default()
            }
            .group("Light"),
        ],
    );
    profile(&mut app, 2, 1, vec![fog(0.006)]);
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let camera = w.views[0].main_camera;
    w.ecs.get_mut::<Camera>(camera).unwrap().pose.eye = [0., -5., 0.];
    let target = view(w, 1, camera);
    let sun = w.source_id_to_entity[&2];
    let child = w.source_id_to_entity[&3];
    let base = *w.ecs.get::<Pose>(sun).unwrap();
    let mut previous = None;
    for frame in 0..4 {
        app.simulate(0.).unwrap();
        let w = &app.worlds[&MAIN];
        let wt = w.ecs.get::<WorldTransform>(child).unwrap();
        // Sun rotation propagates to its child WorldTransform in the same frame.
        assert!(
            wt.model
                .translation
                .abs_diff_eq(Vec3::new(0., -5., 0.), 0.00001),
            "{wt:?}"
        );
        assert_eq!(*w.ecs.get::<Pose>(sun).unwrap(), base);
        let tick = w
            .ecs
            .entity(child)
            .get_ref::<WorldTransform>()
            .unwrap()
            .last_changed();
        if let Some(prev) = previous {
            assert_eq!(tick, prev);
            assert_eq!(w.volumes().stats.writes, 0);
        }
        previous = Some(tick);
        // A local Volume attached to a Volume-rotated entity updates on the next frame.
        if frame >= 1 {
            close(w.volumes().read(target, fog_slot(w)).unwrap(), 0.006);
        }
    }
    let w = app.worlds.get_mut(&MAIN).unwrap();
    w.ecs.entity_mut(sun).remove::<VolumeBinding>();
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    assert!(w.ecs.get::<Resolved<Pose>>(sun).is_none());
    // Removing the binding restores base Pose WorldTransform in the same frame.
    assert_eq!(
        w.ecs
            .get::<WorldTransform>(child)
            .unwrap()
            .model
            .translation
            .x,
        5.
    );
    // Child local Volume reflects the restored position on the next frame.
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    close(
        w.volumes().read(target, fog_slot(w)).unwrap(),
        crate::render::PostProcessSettings::default().fog_density,
    );
}

#[test]
fn volume_local_central_declaration_tracks_target_once_and_restores_components() {
    let mut region = source(1, 1., Some(1), None);
    let mut central = scale_binding(SoftEntityRef::Local { source_id: 2 });
    central.declarations[0].sampling = Some(VolumeListener::default());
    region.put(central.clone());
    let mut light = row(2);
    light.put(lamp(100.));
    light.put(Pose {
        translation: [2., 0., 0.],
        ..Default::default()
    });
    let mut app = scene(vec![region, light]);
    profile(&mut app, 1, 1, vec![scale(0.6)]);
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let e = w.source_id_to_entity[&2];
    let owner = w.source_id_to_entity[&1];
    close(resolved(w, e).unwrap(), 80.);
    let trace = w.trace_volume_binding::<Light>(e).unwrap();
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0].operation, Operation::Multiply);
    close(trace[0].trace.candidates[0].weight, 0.5);
    assert_eq!(trace[0].trace.point.source, w.entity_handle(e));
    w.ecs.entity_mut(e).remove::<Light>();
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    assert!(resolved(w, e).is_none());
    assert_eq!(w.volumes().stats.waiting, 1);
    w.ecs.entity_mut(e).insert(lamp(200.));
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    close(resolved(w, e).unwrap(), 160.);
    w.ecs.get_mut::<Pose>(e).unwrap().translation[0] = 4.;
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    assert!(resolved(w, e).is_none());
    w.ecs.get_mut::<Volume>(owner).unwrap().blend_distance = 6.;
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    close(resolved(w, e).unwrap(), 160.);
    w.ecs.get_mut::<Volume>(owner).unwrap().enabled = false;
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    assert!(resolved(w, e).is_none());
    assert_eq!(w.ecs.get::<Light>(e).unwrap().0.intensity, 200.);
}

#[test]
fn volume_cross_cell_arrival_unload_reload_removes_waiters_and_late_assets() {
    for target_first in [true, false] {
        let mut app = scene(vec![row(1)]);
        let mut declaration = source(2, 0., Some(1), None);
        declaration.put(scale_binding(SoftEntityRef::Local { source_id: 3 }));
        let mut light = row(3);
        light.put(lamp(100.));
        let cell = |id, row| CellAsset {
            name: format!("cell-{id}"),
            cell_id: CellId(id),
            entities: vec![row],
            ..Default::default()
        };
        let a = cell(10, declaration);
        let b = cell(11, light);
        let mount = |app: &mut Application, file: &CellAsset| {
            app.worlds
                .get_mut(&MAIN)
                .unwrap()
                .mount_cell(file, &app.assets, TargetId(1))
                .unwrap()[0]
        };
        let unmount = |app: &mut Application, id| {
            app.worlds
                .get_mut(&MAIN)
                .unwrap()
                .unmount_cell(CellId(id), Some(&mut app.lifecycle));
        };
        let (first, second) = if target_first { (&b, &a) } else { (&a, &b) };
        mount(&mut app, first);
        app.simulate(0.).unwrap();
        assert_eq!(
            app.worlds[&MAIN].volumes().stats.waiting,
            usize::from(!target_first)
        );
        mount(&mut app, second);
        app.simulate(0.).unwrap();
        let w = &app.worlds[&MAIN];
        let old = w.resolve_instance_path(&[3]).unwrap();
        let handle = w.entity_handle(old).unwrap();
        assert!(resolved(w, old).is_none());
        unmount(&mut app, 10);
        app.simulate(0.).unwrap();
        assert_eq!(
            app.lifecycle
                .entry(uid(1), ResourceKind::VolumeProfile)
                .map_or(0, |e| e.ref_count),
            0
        );
        profile(&mut app, 1, 1, vec![scale(0.5)]);
        app.simulate(0.).unwrap();
        assert!(resolved(&app.worlds[&MAIN], old).is_none());
        mount(&mut app, &a);
        app.simulate(0.).unwrap();
        close(resolved(&app.worlds[&MAIN], old).unwrap(), 50.);
        unmount(&mut app, 11);
        app.simulate(0.).unwrap();
        assert_eq!(app.worlds[&MAIN].volumes().stats.waiting, 1);
        let new = mount(&mut app, &b);
        app.simulate(0.).unwrap();
        let w = &app.worlds[&MAIN];
        assert_ne!(new, old);
        assert!(w.resolve_entity(handle).is_none());
        close(resolved(w, new).unwrap(), 50.);
        unmount(&mut app, 10);
        app.simulate(0.).unwrap();
        let w = &app.worlds[&MAIN];
        assert_eq!(w.volumes().stats.waiting, 0);
        assert!(resolved(w, new).is_none());
        assert_eq!(app.lifecycle.stats().active_leases, 0);
    }
}

#[test]
fn volume_preview_world_rebuild_and_play_keep_inputs_isolated() {
    use crate::gameplay::{PlayConfig, WORLD_PLAY};
    let mut root = row(1);
    root.put(EnvironmentSettings {
        hour: 5.,
        speed: 3600.,
        ..Default::default()
    });
    let asset = SceneAsset {
        entities: vec![root],
        ..Default::default()
    };
    let mut app = Application::default();
    app.load_scene_asset(&asset, 320, 200).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    w.set_source_editing(true);
    w.volume_commands().seek(10.).unwrap();
    app.simulate(0.5).unwrap();
    assert_eq!(app.worlds[&MAIN].volumes().hour(), 10.);
    let w = app.worlds.get_mut(&MAIN).unwrap();
    w.volume_commands().preview_step(0.5).unwrap();
    let stale = w
        .volume_commands()
        .acquire(Default::default(), VolumeTarget::World, "old", 0, 1.)
        .unwrap();
    app.simulate(1.).unwrap();
    assert_eq!(app.worlds[&MAIN].volumes().hour(), 10.5);
    app.start_play_session(
        PlayConfig {
            world_id: WORLD_PLAY,
            ..Default::default()
        },
        None,
        &asset,
        320,
        200,
    )
    .unwrap();
    app.simulate(0.25).unwrap();
    assert_eq!(app.worlds[&WORLD_PLAY].volumes().hour(), 5.25);
    app.play_session_mut().unwrap().set_paused(true);
    app.simulate(2.).unwrap();
    assert_eq!(app.worlds[&WORLD_PLAY].volumes().hour(), 5.25);
    assert_eq!(app.worlds[&MAIN].volumes().hour(), 10.5);
    app.stop_play_session(Some(MAIN));
    app.simulate(1.).unwrap();
    assert_eq!(app.worlds[&MAIN].volumes().hour(), 10.5);
    assert!(!app.worlds.contains_key(&WORLD_PLAY));
    app.load_world_in_slot(MAIN, &asset, 320, 200).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    assert!(!w.volume_commands().release(stale));
    assert_eq!(w.ecs.resource::<WorldClock>().hour(), 5.);
}

#[test]
fn volume_native_and_dynamic_requests_share_tracks_and_keep_last_good_reload() {
    let mut app = scene(vec![source(1, 0., Some(1), None)]);
    let g = TypeKey::Native("game.forest".into());
    let w = app.worlds.get_mut(&MAIN).unwrap();
    w.volume_commands()
        .set_registry(VolumeRegistry {
            definitions: vec![Definition::new(
                g.clone(),
                1,
                vec![FieldDefinition::new("density", Value::Float(0.))],
            )],
            groups: vec![("Forest".into(), g.clone(), 1)],
        })
        .unwrap();
    w.volume_commands().set_paused(true);
    let dynamic = ProfileGroup {
        id: "Forest".into(),
        type_key: g,
        version: 1,
        fields: vec![ProfileField {
            key: "density".into(),
            enabled: true,
            source: FieldSource::Track(Track {
                interpolation: Interpolation::Linear,
                keys: vec![
                    Keyframe {
                        hour: 23.,
                        value: Value::Float(2.),
                    },
                    Keyframe {
                        hour: 1.,
                        value: Value::Float(6.),
                    },
                ],
            }),
        }],
    };
    let live = vec![dynamic.clone(), scale(0.5)];
    profile(&mut app, 1, 1, live.clone());
    app.simulate(1.).unwrap();
    let w = &app.worlds[&MAIN];
    let v = w.volumes();
    let table = v.table().unwrap();
    let slot = table.slot::<Value>("Forest", "density").unwrap();
    let typed = LightProfile::INTENSITY_SCALE.slot(table, "Light").unwrap();
    assert_eq!(v.read(VolumeTarget::World, slot), Some(Value::Float(4.)));
    assert_eq!(v.read(VolumeTarget::World, typed), Some(0.5));
    assert_eq!(v.stats.track_samples, 1);
    app.simulate(2.).unwrap();
    assert_eq!(app.worlds[&MAIN].volumes().stats.track_samples, 0);
    let mut bad = dynamic;
    bad.fields[0].key = "missing".into();
    profile(&mut app, 1, 2, vec![bad]);
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    assert!(
        w.volumes()
            .diagnostics
            .iter()
            .any(|e| e.contains("missing"))
    );
    assert_eq!(
        w.volumes().read(VolumeTarget::World, slot),
        Some(Value::Float(4.))
    );
    w.volume_commands().seek(1.).unwrap();
    profile(&mut app, 1, 3, live);
    app.simulate(0.).unwrap();
    let v = app.worlds[&MAIN].volumes();
    assert_eq!(v.read(VolumeTarget::World, slot), Some(Value::Float(6.)));
    let current = v.table().unwrap().slot::<f32>("Forest", "density").unwrap();
    assert_eq!(v.read(VolumeTarget::World, current), Some(6.));
}

#[test]
fn volume_binding_uses_per_target_base_and_environment_in_the_same_frame() {
    let mut region = source(1, 0., Some(1), None);
    region.put(Volume {
        weight: 0.5,
        ..Default::default()
    });
    let mut app = scene(vec![region]);
    profile(
        &mut app,
        1,
        1,
        vec![
            LightProfile {
                intensity: 10.,
                ambient_intensity: 2.,
                ..Default::default()
            }
            .group("Light"),
        ],
    );
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let binding = VolumeBinding {
        declarations: vec![BindingDeclaration {
            group: "Light".into(),
            accepted: vec![
                TargetKey::new(Light::KEY, "intensity"),
                TargetKey::new(Environment::KEY, "ambient_intensity"),
            ],
            ..Default::default()
        }],
    };
    let entities = [100., 200.].map(|base| {
        w.ecs
            .spawn((lamp(base), Environment::default(), binding.clone()))
            .id()
    });
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    for (entity, expected) in entities.into_iter().zip([55., 105.]) {
        close(resolved(w, entity).unwrap(), expected);
        close(
            w.ecs
                .get::<Resolved<Environment>>(entity)
                .unwrap()
                .0
                .ambient_intensity,
            1.125,
        );
    }
}

#[test]
#[cfg(all(feature = "multi_threaded", not(target_arch = "wasm32")))]
fn volume_parallel_and_serial_replay_have_identical_weights_values_and_commits() {
    type Frame = (Vec<u32>, Vec<u32>, Vec<(&'static str, Entity)>);
    fn replay(parallel: bool) -> Vec<Frame> {
        let mut app = fog_scene();
        let w = app.worlds.get_mut(&MAIN).unwrap();
        w.set_parallel_frame_systems(parallel);
        let lamps = (0..32)
            .map(|i| {
                w.ecs
                    .spawn((
                        lamp((i + 1) as f32),
                        Pose::default(),
                        scale_binding(SoftEntityRef::SelfEntity),
                    ))
                    .id()
            })
            .collect::<Vec<_>>();
        profile(&mut app, 3, 1, vec![fog(0.024), scale(0.25)]);
        let mut replay = Vec::new();
        for x in [9., 6., 4., 2., 0., 6., 9.] {
            let w = app.worlds.get_mut(&MAIN).unwrap();
            for &e in &lamps {
                w.ecs.get_mut::<Pose>(e).unwrap().translation[0] = x;
            }
            app.simulate(0.02).unwrap();
            let w = &app.worlds[&MAIN];
            let v = w.volumes();
            let slot = fog_slot(w);
            let trace = v.trace_at(slot.group(), Vec3::new(x, 0., 0.), 1).unwrap();
            let weights = trace
                .candidates
                .iter()
                .map(|c| c.weight.to_bits())
                .collect();
            let mut values = vec![trace.sample.read(slot).unwrap().to_bits()];
            values.extend(
                lamps
                    .iter()
                    .map(|&e| resolved(w, e).unwrap_or(0.).to_bits()),
            );
            replay.push((weights, values, v.committed.clone()));
        }
        replay
    }
    let serial = replay(false);
    assert_eq!(serial[1].2.len(), 32);
    assert_eq!(serial, replay(true));
}

#[test]
fn volume_holder_destruction_view_close_and_behavior_end_restore_the_current_base() {
    let mut app = scene(vec![row(1)]);
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let slot = fog_slot(w);
    let mut second = w.views[0].clone();
    second.id = ViewId(2);
    w.views.push(second);
    let view = view(w, 2, w.views[0].main_camera);
    let e = w.ecs.spawn_empty().id();
    let owner = VolumeHolder {
        entity: w.entity_handle(e),
        ..Default::default()
    };
    let behavior = VolumeHolder {
        behavior: Some(5),
        ..Default::default()
    };
    let world = w
        .volume_commands()
        .acquire(owner, VolumeTarget::World, "owner", 1, 1.)
        .unwrap();
    let local = w
        .volume_commands()
        .acquire(Default::default(), view, "preview", 2, 1.)
        .unwrap();
    let effect = w
        .volume_commands()
        .acquire(behavior, VolumeTarget::World, "script", 3, 1.)
        .unwrap();
    for (handle, value) in [(world, 0.1), (local, 0.2), (effect, 0.3)] {
        w.volume_commands().set(handle, slot, value).unwrap();
    }
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    close(w.volumes().read(view, slot).unwrap(), 0.3);
    w.volume_commands().release_behavior(behavior);
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    close(w.volumes().read(view, slot).unwrap(), 0.2);
    close(w.volumes().read(VolumeTarget::World, slot).unwrap(), 0.1);
    w.ecs.despawn(e);
    w.views.pop();
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    assert!(w.volumes().read(view, slot).is_none());
    close(
        w.volumes().read(VolumeTarget::World, slot).unwrap(),
        crate::render::PostProcessSettings::default().fog_density,
    );
    for handle in [effect, local, world] {
        assert!(!w.volume_commands().release(handle));
    }
}

#[test]
fn volume_single_group_fog_tod_leaves_other_seven_post_groups_cached() {
    let mut env = source(1, 0., Some(1), None);
    env.put(EnvironmentSettings {
        hour: 0.,
        speed: 3600.,
        ..Default::default()
    });
    let mut app = scene(vec![env]);
    let mut fog_track = fog(0.01);
    fog_track.fields[0].source = FieldSource::Track(Track {
        interpolation: Interpolation::Linear,
        keys: vec![
            Keyframe {
                hour: 0.,
                value: Value::Float(0.01),
            },
            Keyframe {
                hour: 12.,
                value: Value::Float(0.05),
            },
        ],
    });
    profile(&mut app, 1, 1, vec![fog_track]);
    // Frame 0 populates all groups.
    app.simulate(0.).unwrap();
    // Subsequent clock-advancing frames re-evaluate ONLY the animated fog group;
    // the other 7 modular post-process groups stay cached!
    for frame in 1..=3 {
        app.simulate(1.).unwrap();
        let w = &app.worlds[&MAIN];
        let stats = w.volumes().stats;
        // 1 animated group (fog) sampled once (view camera reuses world snapshot when outside locals),
        // while all remaining world + 7 static view post-process groups hit cache!
        assert_eq!(stats.samples, 1, "frame {frame}: {stats:?}");
        assert!(stats.cache_hits >= 15, "frame {frame}: {stats:?}");
        let expected = 0.01 + (0.04 / 12.) * frame as f32;
        close(w.volumes().read(VolumeTarget::World, fog_slot(w)).unwrap(), expected);
    }
}

#[test]
fn volume_cell_mount_local_profile_with_thousand_lights_has_zero_rebinds_and_keeps_handles_valid() {
    let mut app = scene(vec![source(1, 0., Some(1), None)]);
    profile(&mut app, 1, 1, vec![scale(0.6), fog(0.01)]);
    profile(&mut app, 2, 1, vec![fog(0.04)]);
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let listener = VolumeListener {
        mode: VolumeSampleMode::World,
        ..Default::default()
    };
    let binding = scale_binding(SoftEntityRef::SelfEntity);
    let lights: Vec<Entity> = (0..1_000)
        .map(|i| {
            w.ecs
                .spawn((lamp(100. + (i % 4) as f32 * 50.), listener.clone(), binding.clone()))
                .id()
        })
        .collect();
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    let gen_before = w.volumes().table().unwrap().layout_generation();
    let rev_before = w.volumes().table().unwrap().data_revision();
    let slot_before = fog_slot(w);
    assert_eq!(w.volumes().stats.rebinds, 1_000);
    assert!((resolved(w, lights[0]).unwrap() - 60.).abs() < 2e-5);

    // Mount a streamed Cell carrying a local Volume + new local Profile using existing groups.
    let mut local_vol = source(10, 5., Some(2), None);
    local_vol.put(Pose {
        translation: [100., 0., 0.],
        ..Default::default()
    });
    let cell = CellAsset {
        cell_id: CellId(7),
        name: "district".into(),
        entities: vec![local_vol],
        ..Default::default()
    };
    app.worlds
        .get_mut(&MAIN)
        .unwrap()
        .mount_cell(&cell, &app.assets, TargetId(1))
        .unwrap();
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    assert_eq!(w.volumes().table().unwrap().layout_generation(), gen_before);
    assert_ne!(w.volumes().table().unwrap().data_revision(), rev_before);
    assert_eq!(w.volumes().stats.rebinds, 0);
    // Previously resolved slot stays valid across the Cell mount!
    close(w.volumes().query_slot(slot_before, Vec3::new(100., 0., 0.), u32::MAX).unwrap(), 0.04);
    assert!((resolved(w, lights[0]).unwrap() - 60.).abs() < 2e-5);

    // Unmounting the Cell also keeps layout_generation stable with zero rebinds.
    app.worlds
        .get_mut(&MAIN)
        .unwrap()
        .unmount_cell(CellId(7), Some(&mut app.lifecycle));
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    assert_eq!(w.volumes().table().unwrap().layout_generation(), gen_before);
    assert_eq!(w.volumes().stats.rebinds, 0);
    close(w.volumes().query_slot(slot_before, Vec3::new(100., 0., 0.), u32::MAX).unwrap(), 0.01);
}

#[test]
fn volume_registry_swap_validates_live_routes_before_replacing_slots() {
    let mut app = scene(vec![source(1, 0., Some(1), None)]);
    let key = TypeKey::Native("game.street".into());
    let mut definition = volume_bindings::definitions().remove(0);
    definition.key = key.clone();
    let mut project = VolumeRegistry {
        definitions: vec![definition],
        groups: vec![("Street".into(), key.clone(), 1)],
    };
    let mut group = scale(0.5);
    group.id = "Street".into();
    group.type_key = key;
    let mut b = scale_binding(SoftEntityRef::SelfEntity);
    b.declarations[0].group = "Street".into();
    profile(&mut app, 1, 1, vec![group]);
    let w = app.worlds.get_mut(&MAIN).unwrap();
    w.volume_commands().set_registry(project.clone()).unwrap();
    let e = w.ecs.spawn((lamp(100.), b)).id();
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let generation = w.volumes().table().unwrap().generation();
    close(resolved(w, e).unwrap(), 50.);
    project.definitions[0]
        .fields
        .iter_mut()
        .find(|f| f.key == "intensity_scale")
        .unwrap()
        .semantic = "intensity".into();
    w.volume_commands().set_registry(project).unwrap();
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    assert!(
        w.volumes()
            .diagnostics
            .iter()
            .any(|e| e.contains("intensity_scale")),
        "{:?}",
        w.volumes().diagnostics
    );
    assert_eq!(w.volumes().table().unwrap().generation(), generation);
    close(resolved(w, e).unwrap(), 50.);
    assert_eq!(w.volumes().stats.rebinds, 0);
}

#[test]
fn volume_conflict_appears_and_clears_without_losing_the_other_owner() {
    let mut central = source(1, 0., Some(1), None);
    central.put(scale_binding(SoftEntityRef::Local { source_id: 2 }));
    let mut target = row(2);
    target.put(lamp(100.));
    target.put(scale_binding(SoftEntityRef::SelfEntity));
    let mut app = scene(vec![central, target]);
    profile(&mut app, 1, 1, vec![scale(0.5)]);
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let e = w.source_id_to_entity[&2];
    close(resolved(w, e).unwrap(), 50.);
    assert_eq!(
        w.trace_volume_binding::<Light>(e).unwrap()[0].owners.len(),
        2
    );
    let mut conflict = scale_binding(SoftEntityRef::SelfEntity);
    conflict.declarations[0].sampling = Some(VolumeListener {
        layer_mask: 2,
        ..Default::default()
    });
    w.ecs.entity_mut(e).insert(conflict);
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    assert_eq!(w.volumes().stats.conflicts, 1);
    assert!(resolved(w, e).is_none());
    w.ecs.entity_mut(e).remove::<VolumeBinding>();
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    close(resolved(w, e).unwrap(), 50.);
    assert_eq!(w.volumes().stats.conflicts, 0);
}

#[test]
fn volume_runtime_owner_without_a_persistent_id_resolves_in_its_file() {
    let mut target = row(2);
    target.put(lamp(100.));
    let mut app = scene(vec![source(1, 0., Some(1), None), target]);
    profile(&mut app, 1, 1, vec![scale(0.5)]);
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let owner = w
        .ecs
        .spawn((
            crate::scene::CellMembership(CellId::PERSISTENT),
            crate::scene::RuntimeVolumeKey(42),
            Volume::default(),
            VolumeShape::default(),
            scale_binding(SoftEntityRef::Local { source_id: 2 }),
        ))
        .id();
    let e = w.source_id_to_entity[&2];
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    close(resolved(w, e).unwrap(), 50.);
    w.ecs.despawn(owner);
    app.simulate(0.).unwrap();
    assert_eq!(resolved(&app.worlds[&MAIN], e), None);
}

#[test]
fn volume_readonly_query_and_query_slot_match_trace_across_weather_tracks_masks_and_overrides() {
    let mut env = source(1, 0., Some(1), Some(2));
    env.put(EnvironmentSettings {
        hour: 6.,
        speed: 3600.,
        default_weather: "sun".into(),
        weights: BTreeMap::from([("sun".into(), 0.5), ("rain".into(), 0.5)]),
        ..Default::default()
    });
    let mut local_a = source(2, 10., Some(3), Some(4));
    local_a.put(Pose {
        translation: [10., 0., 0.],
        ..Default::default()
    });
    local_a.put(Volume {
        priority: 10,
        weight: 1.0,
        blend_distance: 4.0,
        layer_mask: 0b11,
        ..Default::default()
    });
    let mut local_b = source(3, 4., Some(5), None);
    local_b.put(Pose {
        translation: [10., 0., 0.],
        ..Default::default()
    });
    local_b.put(Volume {
        priority: 20,
        weight: 0.7,
        blend_distance: 2.0,
        layer_mask: 0b10,
        ..Default::default()
    });

    let mut app = scene(vec![env, local_a, local_b]);
    let fog_track = |a: f32, b: f32| {
        let mut g = fog(a);
        g.fields[0].source = FieldSource::Track(Track {
            interpolation: Interpolation::Linear,
            keys: vec![
                Keyframe {
                    hour: 0.,
                    value: Value::Float(a),
                },
                Keyframe {
                    hour: 12.,
                    value: Value::Float(b),
                },
            ],
        });
        g
    };
    profile(&mut app, 1, 1, vec![fog_track(0.01, 0.03)]);
    profile(&mut app, 2, 1, vec![fog_track(0.02, 0.06)]);
    profile(&mut app, 3, 1, vec![fog_track(0.04, 0.08)]);
    profile(&mut app, 4, 1, vec![fog_track(0.08, 0.16)]);
    profile(&mut app, 5, 1, vec![fog(0.20)]);

    // Simulate one frame so consumer global prefixes & tracks are populated,
    // and add a World temporary override layer on fog_density to verify override composition.
    app.simulate(0.).unwrap();
    {
        let w = app.worlds.get_mut(&MAIN).unwrap();
        let slot = fog_slot(w);
        let h = w
            .volume_commands()
            .acquire(Default::default(), VolumeTarget::World, "mist_boost", 50, 0.25)
            .unwrap();
        w.volume_commands().set(h, slot, 0.5_f32).unwrap();
    }
    app.simulate(1.).unwrap();

    let w = &app.worlds[&MAIN];
    let volumes = w.volumes();
    let table = volumes.table().unwrap();
    let fog_group = table.group_id(POST_FOG).unwrap();
    let slot = fog_slot(w);
    let stats_before = volumes.stats;

    // Test points: outside all locals, edge of local_a, core of local_a + local_b.
    let points = [
        Vec3::new(-50., 0., 0.),
        Vec3::new(10. + 12., 0., 0.),
        Vec3::new(10., 0., 0.),
    ];
    for pos in points {
        for mask in [u32::MAX, 0b01, 0b10, 0] {
            let traced = volumes
                .trace_at_slot(fog_group, pos, mask, Some(slot.index))
                .unwrap()
                .sample
                .read(slot)
                .unwrap();
            let queried_group = volumes
                .query(fog_group, pos, mask)
                .unwrap()
                .read(slot)
                .unwrap();
            let queried_slot = volumes.query_slot(slot, pos, mask).unwrap();
            assert!(
                (queried_group - traced).abs() < 1e-6,
                "query mismatch at {pos:?} mask={mask:#x}: {queried_group} vs {traced}"
            );
            assert!(
                (queried_slot - traced).abs() < 1e-6,
                "query_slot mismatch at {pos:?} mask={mask:#x}: {queried_slot} vs {traced}"
            );
        }
    }
    // Read-only queries must leave published frame stats completely untouched.
    assert_eq!(volumes.stats, stats_before);
}

#[test]
fn volume_parallel_binding_large_batch_handles_modes_affine_quat_structural_and_errors() {
    let mut env = source(1, 0., Some(1), Some(2));
    env.put(EnvironmentSettings {
        hour: 0.,
        speed: 3600.,
        default_weather: "sun".into(),
        weights: BTreeMap::from([("sun".into(), 0.6), ("rain".into(), 0.4)]),
        ..Default::default()
    });
    let mut local_a = source(2, 8., Some(3), Some(4));
    local_a.put(Pose {
        translation: [10., 0., 0.],
        ..Default::default()
    });
    local_a.put(Volume {
        priority: 10,
        weight: 1.0,
        blend_distance: 4.0,
        ..Default::default()
    });
    let mut anchor_in = row(50);
    anchor_in.put(Pose {
        translation: [10., 0., 0.],
        ..Default::default()
    });
    let mut anchor_out = row(51);
    anchor_out.put(Pose {
        translation: [-50., 0., 0.],
        ..Default::default()
    });

    let mut app = scene(vec![env, local_a, anchor_in, anchor_out]);

    let make_light_group = |scale_a: f32, scale_b: f32, intensity: f32, color: [f32; 3], yaw: f32| {
        let q0 = Quat::from_rotation_y(yaw).to_array();
        let q1 = Quat::from_rotation_y(yaw + 0.5).to_array();
        ProfileGroup {
            id: "Light".into(),
            type_key: volume_bindings::definitions()[0].key.clone(),
            version: 1,
            fields: vec![
                ProfileField {
                    key: "intensity_scale".into(),
                    enabled: true,
                    source: FieldSource::Track(Track {
                        interpolation: Interpolation::Linear,
                        keys: vec![
                            Keyframe {
                                hour: 0.,
                                value: Value::Float(scale_a),
                            },
                            Keyframe {
                                hour: 12.,
                                value: Value::Float(scale_b),
                            },
                        ],
                    }),
                },
                ProfileField {
                    key: "intensity".into(),
                    enabled: true,
                    source: FieldSource::Constant(Value::Float(intensity)),
                },
                ProfileField {
                    key: "color".into(),
                    enabled: true,
                    source: FieldSource::Constant(Value::Color(color)),
                },
                ProfileField {
                    key: "rotation".into(),
                    enabled: true,
                    source: FieldSource::Track(Track {
                        interpolation: Interpolation::Linear,
                        keys: vec![
                            Keyframe {
                                hour: 0.,
                                value: Value::Quaternion(q0),
                            },
                            Keyframe {
                                hour: 12.,
                                value: Value::Quaternion(q1),
                            },
                        ],
                    }),
                },
            ],
        }
    };
    // Global sun / rain
    profile(&mut app, 1, 1, vec![make_light_group(0.5, 1.0, 20., [1.0, 0.8, 0.6], 0.0)]);
    profile(&mut app, 2, 1, vec![make_light_group(0.25, 0.75, 40., [0.5, 0.6, 0.8], 0.2)]);
    // Local sun / rain
    profile(&mut app, 3, 1, vec![make_light_group(1.5, 2.0, 80., [0.9, 0.4, 0.2], 0.4)]);
    profile(&mut app, 4, 1, vec![make_light_group(1.0, 1.5, 60., [0.3, 0.4, 0.9], 0.6)]);

    let world_listener = VolumeListener {
        mode: VolumeSampleMode::World,
        ..Default::default()
    };
    let anchor_in_listener = VolumeListener {
        mode: VolumeSampleMode::Anchor,
        anchor: Some(SoftEntityRef::Local { source_id: 50 }),
        ..Default::default()
    };
    let anchor_out_listener = VolumeListener {
        mode: VolumeSampleMode::Anchor,
        anchor: Some(SoftEntityRef::Local { source_id: 51 }),
        ..Default::default()
    };
    let mul_binding = scale_binding(SoftEntityRef::SelfEntity);
    let affine_binding = VolumeBinding {
        declarations: vec![BindingDeclaration {
            group: "Light".into(),
            target: SoftEntityRef::SelfEntity,
            rules: vec![
                BindingRule {
                    source: "color".into(),
                    target: TargetKey::new(Light::KEY, "color"),
                    operation: Operation::Override,
                    weight: 1.0,
                },
                BindingRule {
                    source: "intensity".into(),
                    target: TargetKey::new(Light::KEY, "intensity"),
                    operation: Operation::Lerp,
                    weight: 0.5,
                },
            ],
            ..Default::default()
        }],
    };
    let rot_binding = VolumeBinding {
        declarations: vec![BindingDeclaration {
            group: "Light".into(),
            target: SoftEntityRef::SelfEntity,
            accepted: vec![TargetKey::new(Pose::KEY, "rotation")],
            ..Default::default()
        }],
    };

    let w = app.worlds.get_mut(&MAIN).unwrap();
    let mut world_lights = Vec::with_capacity(200);
    for i in 0..200 {
        world_lights.push(
            w.ecs
                .spawn((
                    lamp(100. + i as f32),
                    world_listener.clone(),
                    mul_binding.clone(),
                ))
                .id(),
        );
    }
    let mut self_affine_lights = Vec::with_capacity(200);
    for i in 0..200 {
        // Half inside local_a at x=10, half outside at x=-40.
        let x = if i % 2 == 0 { 10. } else { -40. };
        self_affine_lights.push(
            w.ecs
                .spawn((
                    lamp(40. + i as f32 * 0.5),
                    Pose {
                        translation: [x, 0., 0.],
                        ..Default::default()
                    },
                    affine_binding.clone(),
                ))
                .id(),
        );
    }
    let mut anchor_lights = Vec::with_capacity(100);
    for i in 0..100 {
        let listener = if i % 2 == 0 {
            anchor_in_listener.clone()
        } else {
            anchor_out_listener.clone()
        };
        anchor_lights.push(
            w.ecs
                .spawn((
                    crate::scene::CellMembership(CellId::PERSISTENT),
                    lamp(80. + i as f32),
                    listener,
                    mul_binding.clone(),
                ))
                .id(),
        );
    }
    let mut pose_entities = Vec::with_capacity(100);
    for i in 0..100 {
        let x = if i % 2 == 0 { 10. } else { -40. };
        pose_entities.push(
            w.ecs
                .spawn((
                    Pose {
                        translation: [x, 1., 0.],
                        ..Default::default()
                    },
                    rot_binding.clone(),
                ))
                .id(),
        );
    }

    // Frame 0: initial structural insert of 500 Resolved<Light> + 100 Resolved<Pose> (> PARALLEL_THRESHOLD).
    app.simulate(0.).unwrap();
    {
        let w = &app.worlds[&MAIN];
        let stats = w.volumes().stats;
        assert_eq!(stats.writes, 600, "{stats:?}");
        assert_eq!(stats.removals, 0);
        assert!(w.volumes().diagnostics.is_empty(), "{:?}", w.volumes().diagnostics);
        // Expected hour=0 weights (sun=0.6, rain=0.4):
        // Global scale = 0.6*0.5 + 0.4*0.25 = 0.4
        // Local scale  = 0.6*1.5 + 0.4*1.0  = 1.3
        // Global intensity = 0.6*20 + 0.4*40 = 28; Local intensity = 0.6*80 + 0.4*60 = 72
        for (i, &e) in world_lights.iter().enumerate() {
            close(resolved(w, e).unwrap(), (100. + i as f32) * 0.4);
        }
        for (i, &e) in self_affine_lights.iter().enumerate() {
            let base = 40. + i as f32 * 0.5;
            let target_i = if i % 2 == 0 { 72. } else { 28. };
            close(resolved(w, e).unwrap(), base * 0.5 + target_i * 0.5);
            let col = w.ecs.get::<Resolved<Light>>(e).unwrap().0.0.color;
            let exp_col = if i % 2 == 0 {
                [0.6 * 0.9 + 0.4 * 0.3, 0.4, 0.6 * 0.2 + 0.4 * 0.9]
            } else {
                [0.6 * 1.0 + 0.4 * 0.5, 0.6 * 0.8 + 0.4 * 0.6, 0.6 * 0.6 + 0.4 * 0.8]
            };
            for c in 0..3 {
                assert!((col[c] - exp_col[c]).abs() < 1e-4);
            }
        }
        for (i, &e) in anchor_lights.iter().enumerate() {
            let factor = if i % 2 == 0 { 1.3 } else { 0.4 };
            close(resolved(w, e).unwrap(), (80. + i as f32) * factor);
        }
        for &e in &pose_entities {
            assert!(w.ecs.get::<Resolved<Pose>>(e).is_some());
        }
    }

    // Frame 1: advance TOD by 6 hours (dt=6s at speed=3600) -> parallel in-place overwrite!
    app.simulate(6.).unwrap();
    {
        let w = &app.worlds[&MAIN];
        let stats = w.volumes().stats;
        // 300 animated scale lights (200 world + 100 anchor) + 100 animated pose entities = 400 writes;
        // 200 affine lights use constant intensity & color so their Resolved<Light> values are unchanged!
        assert_eq!(stats.writes, 400, "{stats:?}");
        assert_eq!(stats.removals, 0);
        // Hour=6: Global scale = 0.6*0.75 + 0.4*0.5 = 0.65; Local scale = 0.6*1.75 + 0.4*1.25 = 1.55
        for (i, &e) in world_lights.iter().enumerate() {
            close(resolved(w, e).unwrap(), (100. + i as f32) * 0.65);
        }
        for (i, &e) in anchor_lights.iter().enumerate() {
            let factor = if i % 2 == 0 { 1.55 } else { 0.65 };
            close(resolved(w, e).unwrap(), (80. + i as f32) * factor);
        }
    }

    // Frame 2: stationary frame -> table-level dirty skip!
    app.simulate(0.).unwrap();
    {
        let w = &app.worlds[&MAIN];
        assert_eq!(w.volumes().stats.writes, 0);
        assert_eq!(w.volumes().stats.removals, 0);
        assert_eq!(w.volumes().stats.samples, 0);
    }

    // Frame 3: mixed structural mutations, orphan cleanup, and validation errors in parallel.
    {
        let w = app.worlds.get_mut(&MAIN).unwrap();
        // 5 lights drop layer_mask to 0 -> no volume contribution -> Resolved<Light> removed.
        for &e in &world_lights[0..5] {
            w.ecs.get_mut::<VolumeListener>(e).unwrap().layer_mask = 0;
        }
        // 5 lights lose base Light component -> orphan Bound<Light> & Resolved<Light> removed.
        for &e in &world_lights[5..10] {
            w.ecs.entity_mut(e).remove::<Light>();
        }
        // 5 affine lights get negative base intensity -> validation error + Resolved<Light> removed.
        for &e in &self_affine_lights[0..5] {
            w.ecs.get_mut::<Light>(e).unwrap().0.intensity = -5.0;
        }
        // 5 world lights modify base intensity -> in-place recompute.
        for &e in &world_lights[10..15] {
            w.ecs.get_mut::<Light>(e).unwrap().0.intensity = 200.0;
        }
    }
    app.simulate(0.).unwrap();
    {
        let w = &app.worlds[&MAIN];
        assert_eq!(w.volumes().stats.writes, 5);
        assert_eq!(w.volumes().stats.removals, 15);
        assert_eq!(w.volumes().diagnostics.len(), 5, "{:?}", w.volumes().diagnostics);
        for &e in &world_lights[0..5] {
            assert_eq!(resolved(w, e), None);
        }
        for &e in &world_lights[5..10] {
            assert!(w.ecs.get::<crate::binding::Bound<Light>>(e).is_none());
            assert_eq!(resolved(w, e), None);
        }
        for &e in &self_affine_lights[0..5] {
            assert_eq!(resolved(w, e), None);
        }
        for &e in &world_lights[10..15] {
            close(resolved(w, e).unwrap(), 200.0 * 0.65);
        }
    }
}
