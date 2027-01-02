use super::*;
use crate::{
    application::Application,
    fileloader::cooked::SceneAsset,
    foundation::Result,
    gameplay::{GameplayContext, GameplayHost, PlayConfig, WORLD_PLAY},
    input::{InputEvent, KeyCode},
    scene::{EntityHandle, Pose, World},
};
use glam::Vec3;

fn play() -> Application {
    let mut app = Application::default();
    app.start_play_session(
        PlayConfig {
            world_id: WORLD_PLAY,
            ..Default::default()
        },
        None,
        &SceneAsset::default(),
        640,
        360,
    )
    .unwrap();
    app
}

fn cube(ecs: &mut EcsWorld, xyz: [f32; 3]) -> crate::ecs::Entity {
    ecs.spawn((
        Pose {
            translation: xyz,
            ..Default::default()
        },
        Collider::default(),
        RigidBody::default(),
    ))
    .id()
}

#[test]
fn fixed_gameplay_hits_first_frame_consumes_input_once_and_rejects_a_stale_world() {
    struct Shooter(EntityHandle);
    impl GameplayHost for Shooter {
        fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
            let hit = ctx
                .physics()
                .raycast(Vec3::Y * 4., -Vec3::Y, 8., Default::default())
                .unwrap();
            assert_eq!(hit.handle(), self.0);
            assert_eq!(ctx.world.resolve_entity(hit.handle()), Some(hit.entity));
            assert!((hit.distance - 1.5).abs() < 1e-5);
            Ok(())
        }

        fn on_fixed_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
            let tick = ctx.fixed_tick.unwrap();
            assert_eq!(
                ctx.input().keys_just_pressed.contains(&KeyCode::D),
                tick == 1
            );
            assert!(ctx.input().is_key_down(KeyCode::D));
            if tick == 1 {
                let entity = ctx.world.resolve_entity(self.0).unwrap();
                assert!(ctx.physics().apply_impulse(entity, Vec3::X * 3.));
            }
            ctx.log(format!("before {tick}"));
            Ok(())
        }

        fn on_after_physics(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
            let tick = ctx.fixed_tick.unwrap();
            let entity = ctx.world.resolve_entity(self.0).unwrap();
            let p = Vec3::from(ctx.world.ecs.get::<Pose>(entity).unwrap().translation);
            assert!((p.x - 3. * tick as f32 * FixedClock::STEP).abs() < 1e-4);
            assert_eq!(
                ctx.physics().overlap_sphere(p, 0.15, Default::default()),
                [entity]
            );
            ctx.log(format!("after {tick}"));
            Ok(())
        }
    }

    let mut app = play();
    let w = app.worlds.get_mut(&WORLD_PLAY).unwrap();
    let entity = cube(&mut w.ecs, [0., 2., 0.]);
    let handle = w.entity_handle(entity).unwrap();
    app.play_session_mut()
        .unwrap()
        .set_rust_host(Box::new(Shooter(handle)));
    app.push_input_event(InputEvent::KeyDown { key: KeyCode::D });
    app.simulate(FixedClock::STEP * 0.5).unwrap();
    assert!(app.play_session().unwrap().logs.is_empty());
    app.simulate(FixedClock::STEP * 1.5).unwrap();
    assert_eq!(
        app.play_session().unwrap().logs,
        ["before 1", "after 1", "before 2", "after 2"]
    );
    app.set_play_paused(true);
    app.simulate(0.25).unwrap();
    assert_eq!(stats(&app.worlds[&WORLD_PLAY].ecs).tick, 2);
    app.stop_play_session(None);
    app.start_play_session(
        PlayConfig {
            world_id: WORLD_PLAY,
            ..Default::default()
        },
        None,
        &SceneAsset::default(),
        640,
        360,
    )
    .unwrap();
    let w = app.worlds.get_mut(&WORLD_PLAY).unwrap();
    cube(&mut w.ecs, [0., 2., 0.]);
    assert!(w.resolve_entity(handle).is_none());
    assert_eq!(stats(&w.ecs).tick, 0);
}

#[test]
fn render_rate_does_not_change_a_second_of_free_fall() {
    let simulate = |hz: u32| {
        let mut app = play();
        let e = cube(
            &mut app.worlds.get_mut(&WORLD_PLAY).unwrap().ecs,
            [0., 8., 0.],
        );
        for _ in 0..hz {
            app.simulate(1. / hz as f32).unwrap();
        }
        let ecs = &app.worlds[&WORLD_PLAY].ecs;
        assert_eq!(stats(ecs).tick, 60);
        let y = ecs.get::<Pose>(e).unwrap().translation[1];
        assert!((2.9..3.2).contains(&y), "y = {y}");
        y
    };
    assert_eq!(simulate(30), simulate(60));
    assert_eq!(simulate(120), simulate(60));
}

#[test]
fn scene_round_trip_keeps_authored_configuration_only() {
    use crate::{fileloader::ecs_asset::FalxComponent, scene::components::registry};
    let mut ecs = EcsWorld::new();
    let e = cube(&mut ecs, [0., 0., 0.]);
    ecs.entity_mut(e).insert(Velocity::default());
    for key in [RigidBody::KEY, Collider::KEY, CharacterMotor::KEY] {
        let desc = registry().get(key).unwrap();
        assert!(desc.column_adapter.is_some());
        let config = (desc.canonicalize)(&serde_json::json!({})).unwrap();
        let target = ecs.spawn_empty().id();
        (desc.insert)(&mut ecs, target, &config).unwrap();
        assert_eq!((desc.read)(&ecs, target).unwrap(), Some(config));
    }
    assert!(
        !registry()
            .0
            .values()
            .any(|d| d.component_type == std::any::TypeId::of::<Velocity>())
    );
}

#[test]
#[ignore = "manual release measurements, no pass/fail timing budget"]
fn physics_load_sweep() {
    use std::time::Instant;
    for n in [100, 500, 1000] {
        let mut w = World::new(WORLD_PLAY);
        let ecs = &mut w.ecs;
        ecs.spawn((
            Pose {
                translation: [0., -0.5, 0.],
                ..Default::default()
            },
            Collider {
                size: [64., 1., 64.],
                ..Default::default()
            },
        ));
        for i in 0..n {
            cube(
                ecs,
                [
                    (i % 10) as f32 * 1.04,
                    0.55 + (i / 100) as f32 * 1.04,
                    (i / 10 % 10) as f32 * 1.04,
                ],
            );
        }
        let mut samples = Vec::with_capacity(180);
        let mut active = Vec::with_capacity(180);
        let mut asleep = Vec::with_capacity(180);
        let mut cold = 0.;
        for tick in 1..=181 {
            let t0 = Instant::now();
            begin_step(ecs, tick, FixedClock::STEP);
            end_step(ecs, tick, FixedClock::STEP);
            let elapsed = t0.elapsed().as_secs_f64() * 1000.;
            if tick == 1 {
                cold = elapsed;
            } else {
                samples.push(elapsed);
                match stats(ecs).sleeping {
                    0 => active.push(elapsed),
                    count if count == n => asleep.push(elapsed),
                    _ => {}
                }
            }
        }
        assert_eq!(stats(ecs).dynamic, n);
        let query = Instant::now();
        let mut hits = 0;
        for i in 0..1000 {
            let start = Vec3::new((i % 10) as f32, 20., (i / 10 % 10) as f32);
            hits += raycast(ecs, start, -Vec3::Y, 50., Default::default()).is_some() as usize;
        }
        let rays = query.elapsed().as_secs_f64() * 1000.;
        assert_eq!(hits, 1000);
        println!(
            "physics boxes={n} first_ms={cold:.3} end_sleeping={} rays_1000_ms={rays:.3}",
            stats(ecs).sleeping,
        );
        for (phase, mut times) in [("all", samples), ("awake", active), ("asleep", asleep)] {
            if times.is_empty() {
                continue;
            }
            times.sort_by(f64::total_cmp);
            let count = times.len();
            let p = |percent: usize| times[(count * percent).div_ceil(100) - 1];
            println!(
                "  {phase} steps={count} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3}",
                p(50),
                p(95),
                p(99)
            );
        }
    }
}
