use super::*;
use crate::{
    fileloader::cooked::BehaviorAsset,
    foundation::Result,
    gameplay::{GameplayContext, GameplayHost, PlayConfig, bridge},
    scene::components::{Behaviors, Binding},
};
use std::sync::Arc;

fn play(
    app: &mut Application,
    mut records: Vec<Record>,
    factory: crate::gameplay::GameplayFactory,
) {
    let id = uid(77);
    app.assets
        .upsert_behavior(id, Arc::new(BehaviorAsset::from_rust("test", "").unwrap()));
    let mut controller = row(99);
    controller.put(Behaviors {
        bindings: vec![Binding {
            key: 7,
            behavior: id,
            enabled: true,
            overrides: Default::default(),
        }],
    });
    records.push(controller);
    app.start_play_session(
        PlayConfig {
            factory: Some(factory),
            ..Default::default()
        },
        None,
        &SceneAsset {
            entities: records,
            ..Default::default()
        },
        320,
        200,
    )
    .unwrap();
}

fn two_lamps(factory: crate::gameplay::GameplayFactory) -> Application {
    let mut app = Application::default();
    profile(&mut app, 1, 1, vec![scale(0.6)]);
    let light = |id, power| {
        let mut r = row(id);
        r.put(lamp(power));
        r.put(scale_binding(SoftEntityRef::SelfEntity));
        r
    };
    play(
        &mut app,
        vec![source(1, 0., Some(1), None), light(2, 100.), light(3, 200.)],
        factory,
    );
    app
}

// The first update holds the switch across paused publications. The next
// running update releases it through the same Gameplay API.
fn paused_lamps() -> Application {
    struct Switch(Option<VolumeHandle>);
    impl GameplayHost for Switch {
        fn on_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
            if let Some(h) = self.0.take() {
                return ctx.volume_release(h);
            }
            let first = ctx.world.source_id_to_entity[&2];
            let target = VolumeTarget::Entity(ctx.world.entity_handle(first).unwrap());
            let h = ctx.volume_acquire(target, "switch", 5, 1.)?;
            ctx.volume_light_scale(h, 0.5)?;
            self.0 = Some(h);
            Ok(())
        }
    }
    let mut app = two_lamps(|_| Some(Box::new(Switch(None))));
    app.simulate(0.).unwrap();
    assert!(app.play_session().unwrap().is_running());
    app.play_session_mut().unwrap().set_paused(true);
    app
}

#[test]
fn volume_gameplay_light_switch_survives_environment_release() {
    let mut app = paused_lamps();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    let [source, first, second] = [1, 2, 3].map(|id| w.source_id_to_entity[&id]);
    let check = |w: &World, expected: [f32; 2]| {
        for ((e, base), value) in [(first, 100.), (second, 200.)].into_iter().zip(expected) {
            assert_eq!(w.ecs.get::<Light>(e).unwrap().0.intensity, base);
            assert!(w.ecs.get::<crate::binding::Bound<Light>>(e).is_some());
            let actual = resolved(w, e).unwrap_or(base);
            assert!((actual - value).abs() < 2e-5, "{e:?}: {actual} != {value}");
        }
    };
    check(w, [30., 120.]);
    w.ecs.get_mut::<Volume>(source).unwrap().weight = 0.;
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    check(w, [50., 200.]);
    assert_eq!(resolved(w, second), None);
    assert_eq!(
        (w.volumes().stats.writes, w.volumes().stats.removals),
        (1, 1)
    );
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    check(w, [50., 200.]);
    assert_eq!(
        (w.volumes().stats.writes, w.volumes().stats.removals),
        (0, 0)
    );

    app.play_session_mut().unwrap().set_paused(false);
    app.simulate(0.).unwrap();
    assert!(app.play_session().unwrap().is_running());
    let w = &app.worlds[&MAIN];
    check(w, [100., 200.]);
    assert_eq!([resolved(w, first), resolved(w, second)], [None, None]);
    assert_eq!(
        (w.volumes().stats.writes, w.volumes().stats.removals),
        (0, 1)
    );
    app.play_session_mut().unwrap().set_paused(true);
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    check(w, [100., 200.]);
    assert!(w.volumes().committed.is_empty());
}

#[test]
fn volume_gameplay_light_switch_requires_a_live_binding_and_component() {
    for remove_binding in [true, false] {
        let mut app = paused_lamps();
        let w = app.worlds.get_mut(&MAIN).unwrap();
        let first = w.source_id_to_entity[&2];
        assert!(resolved(w, first).is_some());
        if remove_binding {
            w.ecs.entity_mut(first).remove::<VolumeBinding>();
        } else {
            w.ecs.entity_mut(first).remove::<Light>();
        }
        app.simulate(0.).unwrap();
        let w = &app.worlds[&MAIN];
        assert!(w.ecs.get::<crate::binding::Bound<Light>>(first).is_none());
        assert_eq!(resolved(w, first), None);
        assert_eq!(w.volumes().stats.removals, 1);
    }
}

#[test]
fn volume_gameplay_light_modulation_runs_once_then_releases_and_respects_legacy_base_writes() {
    #[derive(Default)]
    struct Switch(Option<VolumeHandle>, usize);
    impl GameplayHost for Switch {
        fn on_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
            let first = ctx.world.source_id_to_entity[&2];
            let handle = ctx.world.entity_handle(first).unwrap();
            match self.1 {
                0 | 5 => {
                    let effect =
                        ctx.volume_acquire(VolumeTarget::Entity(handle), "switch", 5, 1.)?;
                    assert!(ctx.volume_light_scale(effect, -1.).is_err());
                    ctx.volume_light_scale(effect, 0.5)?;
                    self.0 = Some(effect);
                }
                2 => ctx.volume_weight(self.0.unwrap(), 0.5)?,
                3 => {
                    let h = self.0.take().unwrap();
                    ctx.volume_release(h)?;
                    assert!(ctx.volume_light_scale(h, 0.1).is_err());
                }
                4 => {
                    // practical.rs writes power * amount directly and never opts into modulation.
                    ctx.world.ecs.get_mut::<Light>(first).unwrap().0.intensity = 100. * 0.5;
                }
                _ => {}
            }
            self.1 += 1;
            Ok(())
        }
    }
    let mut app = two_lamps(|_| Some(Box::new(Switch::default())));
    for (frame, expected) in [30., 30., 45., 60., 30., 15., 30.].into_iter().enumerate() {
        if frame == 6 {
            let w = app.worlds.get_mut(&MAIN).unwrap();
            let owner = w.source_id_to_entity[&99];
            w.ecs.entity_mut(owner).remove::<Behaviors>();
        }
        app.simulate(0.).unwrap();
        assert!(app.play_session().unwrap().is_running());
        let w = &app.worlds[&MAIN];
        let first = w.source_id_to_entity[&2];
        let second = w.source_id_to_entity[&3];
        assert!(
            (resolved(w, first).unwrap() - expected).abs() < 2e-5,
            "frame {frame}"
        );
        assert!((resolved(w, second).unwrap() - 120.).abs() < 2e-5);
        assert_eq!(
            w.ecs.get::<Light>(first).unwrap().0.intensity,
            if frame < 4 { 100. } else { 50. }
        );
        if frame == 1 {
            assert_eq!(w.volumes().stats.writes, 0);
        }
    }
}

fn focus(value: f32) -> ProfileGroup {
    let mut g = fog(value);
    g.fields[0].key = "focus_distance".into();
    g
}

#[test]
fn volume_gameplay_director_reads_previous_publication_and_restores_live_weather() {
    #[derive(Default)]
    struct Director(usize, Option<VolumeHandle>);
    impl GameplayHost for Director {
        fn on_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
            let camera = ctx.world.views[0].main_camera;
            let target = view(ctx.world, 1, camera);
            let slot = ctx.volume_slot::<f32>(POST_PROCESS, "focus_distance")?;
            let dynamic = ctx.volume_slot::<Value>(POST_PROCESS, "focus_distance")?;
            let typed = ctx.volume_field("Light", LightProfile::INTENSITY_SCALE)?;
            assert_eq!(ctx.volume_read(VolumeTarget::World, typed)?, Some(1.));
            let before = ctx.volume_hour();
            let stats = ctx.world.volumes().stats;
            assert_eq!(
                ctx.volume_query(Vec3::ZERO, 0, dynamic)?,
                Value::Float(ctx.world.post_process.focus_distance)
            );
            assert_eq!(
                ctx.volume_query(Vec3::ZERO, 1, dynamic)?,
                ctx.volume_read(VolumeTarget::World, dynamic)?.unwrap()
            );
            assert_eq!(ctx.volume_hour(), before);
            assert_eq!(ctx.world.volumes().stats, stats);
            if self.0 == 0 {
                ctx.volume_seek(25.)?;
                ctx.volume_speed(3600.)?;
                ctx.volume_pause(false)?;
                ctx.volume_transition([("rain".into(), 1.)].into(), 2.)?;
                let h = ctx.volume_acquire(target, "director", 100, 1.)?;
                ctx.volume_set(h, slot, 8.)?;
                self.1 = Some(h);
                // Both the seek and temporary lens take effect only at publication.
                assert_eq!(ctx.volume_read(target, slot)?, Some(2.));
                assert_eq!(ctx.volume_hour(), before);
            } else if self.0 == 1 {
                assert_eq!(before, 2.);
                assert_eq!(ctx.volume_weather().unwrap().get("rain"), 0.5);
                assert_eq!(ctx.volume_read(target, dynamic)?, Some(Value::Float(8.)));
                ctx.volume_release(self.1.take().unwrap())?;
            }
            self.0 += 1;
            Ok(())
        }
    }
    let mut app = Application::default();
    profile(&mut app, 1, 1, vec![focus(2.)]);
    profile(&mut app, 2, 1, vec![focus(6.)]);
    play(&mut app, vec![source(1, 0., Some(1), Some(2))], |_| {
        Some(Box::new(Director::default()))
    });
    for expected in [8., 6.] {
        app.simulate(1.).unwrap();
        let session = app.play_session().unwrap();
        assert!(session.is_running(), "{:?}", session.errors);
        let w = &app.worlds[&MAIN];
        let slot = w
            .volumes()
            .table()
            .unwrap()
            .slot::<f32>(POST_PROCESS, "focus_distance")
            .unwrap();
        assert_eq!(
            w.volumes().read(view(w, 1, w.views[0].main_camera), slot),
            Some(expected)
        );
    }
}

#[derive(FalxComponent)]
#[falx(profile, key = "game.street")]
struct Street {
    #[falx(source, semantic = "scale", operations = FACTORS)]
    intensity_scale: f32,
}

const FACTORS: &[Operation] = &[Operation::Multiply];

impl Default for Street {
    fn default() -> Self {
        Self {
            intensity_scale: 1.,
        }
    }
}

fn street_export() -> crate::gameplay::volume::VolumeExport {
    let mut export = crate::gameplay::volume::VolumeExport::new(br#"{"format":1,"registry":{
        "groups":[["Street",{"native":"game.street"},1]],
        "definitions":[{"key":{"native":"game.street"},"version":1,"fields":[
            {"key":"intensity_scale","default":{"float":1.0},"semantic":"scale","operations":["multiply"]}
        ]}]
    }}"#);
    export.register::<Street>();
    export
}

#[test]
fn volume_gameplay_staged_replacement_clears_handles_and_live_binding_programs() {
    use crate::{binding::Bound, ecs::Resource, gameplay::volume::VolumeExport};

    #[derive(Resource)]
    struct Held(VolumeHandle, crate::gameplay::VolumeField<f32>);

    struct Project;
    impl GameplayHost for Project {
        fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
            let field = ctx.volume_field("Street", Street::INTENSITY_SCALE)?;
            assert_eq!(ctx.volume_read(VolumeTarget::World, field)?, Some(1.));
            let h = ctx.volume_acquire(VolumeTarget::World, "shop", 10, 1.)?;
            ctx.volume_set(h, field, 0.6)?;
            ctx.world.ecs.insert_resource(Held(h, field));
            Ok(())
        }
        fn on_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
            let field = ctx.world.ecs.resource::<Held>().1;
            ctx.volume_read(VolumeTarget::World, field)?;
            Ok(())
        }
    }

    fn factory(_: &str) -> Option<Box<dyn GameplayHost>> {
        Some(Box::new(Project))
    }
    bridge::install_project(factory, street_export()).unwrap();
    let mut app = Application::default();
    let mut target = row(1);
    target.put(lamp(100.));
    let mut binding = scale_binding(SoftEntityRef::SelfEntity);
    binding.declarations[0].group = "Street".into();
    target.put(binding);
    play(&mut app, vec![target], factory);
    app.simulate(0.).unwrap();
    let w = &app.worlds[&MAIN];
    let e = w.source_id_to_entity[&1];
    let h = w.ecs.resource::<Held>().0;
    let slot = Street::INTENSITY_SCALE
        .slot(w.volumes().table().unwrap(), "Street")
        .unwrap();
    assert!((resolved(w, e).unwrap() - 60.).abs() < 2e-5);
    assert!(bridge::install_project(factory, VolumeExport::new(b"{}")).is_err());
    app.simulate(0.).unwrap();
    assert!(app.play_session().unwrap().is_running());
    assert_eq!(
        app.worlds[&MAIN].volumes().read(VolumeTarget::World, slot),
        Some(0.6)
    );

    // Re-selecting even the same cached factory is a distinct generation.
    app.play_session_mut().unwrap().set_paused(true);
    bridge::install_project(factory, street_export()).unwrap();
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&MAIN).unwrap();
    assert!(w.volumes().read(VolumeTarget::World, slot).is_none());
    assert!(w.volumes().table().unwrap().group_id("Street").is_err());
    assert!(w.volume_commands().set_weight(h, 0.).is_err());
    assert!(w.ecs.get::<Bound<Light>>(e).is_none());
    assert!(resolved(w, e).is_none());
    assert_eq!(w.volumes().stats.programs, 0);
    bridge::set_factory(None);
}
