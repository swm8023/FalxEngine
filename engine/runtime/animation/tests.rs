use super::*;
use crate::{
    application::SimulationTime,
    ecs::{EcsWorld, IntoScheduleConfigs, Schedule, WorldInstanceId},
    fileloader::{
        cooked::{AnimationClipAsset, CookedAsset, MeshAsset, TrackProperty, TransformTrack},
        uid::{AssetUid, ResourceKind},
    },
    rig::{Binding, Node, Rig, Skin},
    scene::{AssetStore, Parent, Pose, Visibility},
};
use glam::{Mat4, Vec3};
use serde_json::json;
use std::sync::Arc;

mod locomotion;
mod pose_graph;

pub(super) const GRAPH: AssetUid = AssetUid([1; 16]);
pub(super) const MESH: AssetUid = AssetUid([2; 16]);
const MOVE: AssetUid = AssetUid([3; 16]);
const FIRE: AssetUid = AssetUid([4; 16]);

pub(super) fn source() -> GraphSource {
    serde_json::from_value(json!({
        "uid": GRAPH, "skeleton": MESH,
        "clips":[
            {"name":"move","asset":MOVE,"end":1,"motion_bone":"hip",
             "events":[{"time":0.02,"name":"step"}],
             "curves":[{"name":"heel","keys":[[0,0],[1,1]]}]},
            {"name":"fire","asset":FIRE,"end":1,"looping":false,
             "events":[{"time":0.03,"name":"shot","socket":"muzzle"}]}],
        "states":[{"name":"moving","pose":{"kind":"clip","clip":"move"}}],
        "initial":"moving",
        "masks":[{"name":"upper","branches":[{"bone":"arm"}]}],
        "slots":[{"name":"weapon","mask":"upper"}],
        "actions":[{"name":"fire","clip":"fire","slot":"weapon"}],
        "sockets":[{"name":"muzzle","bone":"arm","translation":[1,0,0]}]
    }))
    .unwrap()
}

pub(super) fn assets() -> AssetStore {
    let node = |name: &str, parent| Node {
        name: name.into(),
        parent,
        mesh: None,
        skin: None,
        rotation: [0., 0., 0., 1.],
        translation: [0.; 3],
        scale: [1.; 3],
    };
    let rig = Rig {
        nodes: vec![
            node("hip", None),
            node("arm", Some(0)),
            node("leg", Some(0)),
        ],
        roots: vec![0],
        skins: vec![Skin {
            joints: vec![0, 1, 2],
            skeleton: Some(0),
            inverse: vec![Mat4::IDENTITY.to_cols_array(); 3],
        }],
        diagnostic: None,
    };
    let store = AssetStore::default();
    store.upsert_mesh(
        MESH,
        Arc::new(MeshAsset {
            hybrid: None,
            binding: Some(Box::new(Binding {
                rig,
                weights: vec![],
            })),
            morph_targets: None,
            vertices: vec![],
            indices: vec![],
            submeshes: vec![],
            aabb_min: [0.; 3],
            aabb_max: [1.; 3],
        }),
    );
    for (uid, name, distance) in [(MOVE, "move", 1.), (FIRE, "fire", 5.)] {
        let tracks = ["hip", "arm", "leg"]
            .iter()
            .enumerate()
            .map(|(i, n)| TransformTrack {
                target_node: n.to_string(),
                node_index: Some(i as u32),
                property: TrackProperty::Translation,
                interpolation: Default::default(),
                times: vec![0., 1.],
                values: vec![[0.; 4], [distance, 0., 0., 0.]],
            })
            .collect();
        store.upsert_animation(
            uid,
            Arc::new(AnimationClipAsset {
                name: name.into(),
                duration: 1.,
                looping: true,
                tracks,
                compressed: None,
            }),
        );
    }
    store.upsert_cooked_owned(
        GRAPH,
        CookedAsset::AnimationGraph(Program::compile(source()).unwrap()),
    );
    store
}

#[test]
fn graph_wire_format_is_verified_and_preserves_dependencies() {
    let asset = CookedAsset::AnimationGraph(Program::compile(source()).unwrap());
    let mut bytes = asset.encode().unwrap();
    assert_eq!(&bytes[..8], b"FLXAGR02");
    let decoded = CookedAsset::decode_auto(&bytes).unwrap();
    assert_eq!(decoded.kind(), ResourceKind::AnimationGraph);
    assert_eq!(decoded.dependencies(), vec![MESH, MOVE, FIRE]);
    assert_eq!(decoded.encode().unwrap(), bytes);
    let last = bytes.len() - 1;
    bytes[last] ^= 0xFF;
    assert!(CookedAsset::decode_auto(&bytes).is_err());
}

#[test]
fn masked_weapon_does_not_override_stride_or_add_root_twice() {
    let store = assets();
    let (_, p) = store.get_animation_graph_by_uid(GRAPH).unwrap();
    let mut a = Player::from_store(p, &store).unwrap();
    let mut b = Player::bound(a.bindings.clone()).unwrap();
    a.play("fire").unwrap();
    let delta = a.advance(0.25).unwrap();
    a.solve().unwrap();
    b.advance(0.125).unwrap();
    b.solve().unwrap();
    assert!((delta.translation[0] - 0.25).abs() < 1e-5);
    assert_eq!(a.globals()[0], Mat4::IDENTITY);
    assert_eq!(a.curve("heel"), Some(0.));
    assert_eq!(b.curve("heel"), Some(0.125));
    assert_eq!(a.globals()[2].w_axis.x, 0.25);
    assert_eq!(a.socket("muzzle").unwrap().w_axis.x, 2.25);
    assert_eq!(b.globals()[2].w_axis.x, 0.125);
    assert_eq!(a.events.len(), 2);
    assert_eq!(b.events.len(), 1);
    a.sample_clip("fire", 0.2).unwrap();
    assert!(a.events.is_empty());
}

#[test]
fn fixed_steps_interleave_gameplay_controller_and_character_motion() {
    use crate::{
        application::Application,
        ecs::Entity,
        fileloader::cooked::SceneAsset,
        foundation::{Result, WorldId},
        gameplay::{GameplayContext, GameplayHost, PlayConfig},
        physics::{self, CharacterMotor, Collider, RigidBody},
    };

    struct Observer(Entity);
    impl GameplayHost for Observer {
        fn on_fixed_update(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()> {
            let tick = ctx.fixed_tick.unwrap();
            let ecs = &ctx.world.ecs;
            assert_eq!(dt, AnimationClock::STEP);
            assert_eq!(ecs.resource::<AnimationClock>().tick, tick);
            assert_eq!(physics::stats(ecs).tick, tick - 1);
            let root = ecs.get::<Pose>(self.0).unwrap();
            assert!((root.translation[0] - (tick - 1) as f32 * dt).abs() < 1e-5);
            assert!(
                ctx.physics()
                    .move_character(self.0, Vec3::Z * tick as f32, false)
            );
            Ok(())
        }

        fn on_after_physics(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()> {
            let tick = ctx.fixed_tick.unwrap();
            let ecs = &ctx.world.ecs;
            assert_eq!(dt, FixedClock::STEP);
            assert_eq!(ecs.resource::<FixedClock>().tick, tick);
            assert_eq!(physics::stats(ecs).tick, tick);
            let contacts = ctx.physics_events();
            assert_eq!(contacts.len(), 1);
            assert!(contacts[0].sensor);
            assert_eq!(contacts[0].tick, tick);
            let actor = ecs.get::<RuntimeAnimator>(self.0).unwrap();
            assert_eq!(actor.events.iter().any(|e| e.tick == tick), tick == 2);
            // The animation history must already include this step's motor
            // input (Z) when it records the clip's root motion (X).
            let root = ecs.get::<Pose>(self.0).unwrap();
            let z = (tick * (tick + 1) / 2) as f32 * dt;
            assert!((root.translation[0] - tick as f32 * dt).abs() < 1e-5);
            assert!((root.translation[2] - z).abs() < 1e-5);
            assert_eq!(actor.render_root_pose(), Some(*root));
            ctx.log(format!("after {tick}"));
            Ok(())
        }
    }

    let mut app = Application::default();
    app.assets = assets();
    app.start_play_session(
        PlayConfig::default(),
        None,
        &SceneAsset::default(),
        640,
        480,
    )
    .unwrap();
    let ecs = &mut app.worlds.get_mut(&WorldId(1)).unwrap().ecs;
    let mut animator = CharacterAnimator::new(GRAPH);
    animator.root_motion = true;
    let motor = CharacterMotor {
        gravity: 0.,
        ..Default::default()
    };
    let actor = ecs.spawn((animator, motor, Pose::default())).id();
    ecs.spawn((
        RigidBody::default(),
        Collider {
            sensor: true,
            ..Default::default()
        },
        Pose::default(),
    ));
    app.play_session_mut()
        .unwrap()
        .set_rust_host(Box::new(Observer(actor)));
    app.simulate(0.05).unwrap();
    assert_eq!(
        app.play_session().unwrap().logs,
        ["after 1", "after 2", "after 3"]
    );
    let ecs = &app.worlds[&WorldId(1)].ecs;
    assert_eq!(ecs.resource::<AnimationBudget>().solved, 1);
    let actor = ecs.get::<RuntimeAnimator>(actor).unwrap();
    assert_eq!(actor.last_solved_tick, 3);
    assert_eq!(actor.events.len(), 1);
    assert_eq!(actor.events[0].tick, 2);
}

#[test]
fn gameplay_clock_publishes_one_pose_and_event_without_a_second_advance() {
    let mut ecs = EcsWorld::new();
    init(&mut ecs);
    ecs.insert_resource(assets());
    ecs.insert_resource(CharacterFrame {
        instance: WorldInstanceId::next(),
        playing: true,
    });
    ecs.insert_resource(SimulationTime(0.));
    let e = ecs
        .spawn((CharacterAnimator::new(GRAPH), Pose::default()))
        .id();
    let mut schedule = Schedule::default();
    schedule.add_systems((bind_characters, step_characters).chain());
    schedule.run(&mut ecs);
    let id = e.to_bits().to_string();
    inspect_actor(&mut ecs, Some(&id));
    let mut actor = ecs.get_mut::<RuntimeAnimator>(e).unwrap();
    actor
        .drive(|player| {
            player.play("fire")?;
            player.advance(0.04)?;
            player.solve()
        })
        .unwrap();
    let pose = actor.player.globals().to_vec();
    let samples = actor.player.snapshot()["samples"].clone();
    ecs.resource_mut::<SimulationTime>().0 = 0.05;
    schedule.run(&mut ecs);
    let actor = ecs.get::<RuntimeAnimator>(e).unwrap();
    assert_eq!(actor.solved, 2);
    assert_eq!(actor.player.globals(), pose);
    assert_eq!(actor.player.snapshot()["samples"], samples);
    assert_eq!(actor.events.len(), 2);
    assert!(actor.events[1].socket.is_some());
    let trace = inspect_actor(&mut ecs, Some(&id));
    assert_eq!(trace[0]["history"].as_array().unwrap().len(), 1);
    assert_eq!(
        trace[0]["history"][0]["events"].as_array().unwrap().len(),
        2
    );
    schedule.run(&mut ecs);
    assert!(ecs.get::<RuntimeAnimator>(e).unwrap().events.is_empty());
    assert_eq!(ecs.get::<RuntimeAnimator>(e).unwrap().solved, 2);
    let mut actor = ecs.get_mut::<RuntimeAnimator>(e).unwrap();
    actor
        .drive(|player| player.sample_clip("move", 0.7))
        .unwrap();
    ecs.resource_mut::<SimulationTime>().0 = 0.;
    schedule.run(&mut ecs);
    let actor = ecs.get::<RuntimeAnimator>(e).unwrap();
    assert_eq!(actor.solved, 3);
    assert!(actor.events.is_empty());
    // Sub-frame updates and a paused fixed clock must not grow inspection
    // history indefinitely. The most recent submission wins for that tick.
    for phase in [0.4, 0.8] {
        ecs.get_mut::<RuntimeAnimator>(e)
            .unwrap()
            .drive(|player| player.sample_clip("move", phase))
            .unwrap();
        schedule.run(&mut ecs);
    }
    let trace = inspect_actor(&mut ecs, Some(&id));
    assert_eq!(trace[0]["history"].as_array().unwrap().len(), 1);
    assert_eq!(trace[0]["history"][0]["solved"], 5);
    ecs.get_mut::<RuntimeAnimator>(e)
        .unwrap()
        .resume_fixed_clock();
    ecs.resource_mut::<SimulationTime>().0 = AnimationClock::STEP;
    schedule.run(&mut ecs);
    assert_eq!(ecs.get::<RuntimeAnimator>(e).unwrap().solved, 6);
}

#[test]
fn socket_events_use_individual_substeps_and_inspector_keeps_each_tick() {
    let mut ecs = EcsWorld::new();
    init(&mut ecs);
    let store = assets();
    let mut graph = source();
    let second = &mut graph.clips[1].events[0];
    second.time = 0.012;
    let mut first = second.clone();
    first.time = 0.004;
    graph.clips[1].events.insert(0, first);
    store.upsert_cooked_owned(
        GRAPH,
        CookedAsset::AnimationGraph(Program::compile(graph).unwrap()),
    );
    ecs.insert_resource(store);
    ecs.insert_resource(CharacterFrame {
        instance: WorldInstanceId::next(),
        playing: true,
    });
    ecs.insert_resource(SimulationTime(0.));
    ecs.insert_resource(CharacterPhysics(Arc::new(MovementBounds {
        min: Vec3::splat(-1.),
        max: Vec3::splat(0.008),
    })));
    let mut cfg = CharacterAnimator::new(GRAPH);
    cfg.root_motion = true;
    cfg.critical = true;
    let entity = ecs.spawn((cfg, Pose::default())).id();
    let mut schedule = Schedule::default();
    schedule.add_systems((bind_characters, step_characters).chain());
    schedule.run(&mut ecs);
    let id = entity.to_bits().to_string();
    let opening = inspect_actor(&mut ecs, Some(&id));
    assert_eq!(opening[0]["snapshot"]["joints"][1]["parent"], 0);
    ecs.get_mut::<RuntimeAnimator>(entity)
        .unwrap()
        .player
        .play("fire")
        .unwrap();
    ecs.resource_mut::<SimulationTime>().0 = 0.05;
    schedule.run(&mut ecs);
    let live = ecs.get::<RuntimeAnimator>(entity).unwrap();
    // The arm advances at 5 m/s. The actor hits the wall at 8 ms.
    for (event, x) in live.events.iter().take(2).zip([1.024, 1.068]) {
        assert!((event.socket.unwrap().w_axis.x - x).abs() < 1e-5);
    }
    assert_eq!(live.events.len(), 3);
    assert!((live.player.socket("muzzle").unwrap().w_axis.x - 1.25).abs() < 1e-5);
    let result = inspect_actor(&mut ecs, Some(&id));
    assert_eq!(result[0]["budget"]["event_solves"], 2);
    assert_eq!(result[0]["budget"]["solved"], 3);
    assert!(result[0]["budget"]["max_visual_solves"].is_null());
    let history = result[0]["history"].as_array().unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[0]["events"].as_array().unwrap().len(), 2);
    assert_eq!(history[1]["events"].as_array().unwrap().len(), 1);
    assert_eq!(history[2]["tick"], 3);
    assert_ne!(history[0]["joints"][1], history[2]["joints"][1]);
    assert_eq!(inspect_actor(&mut ecs, Some(&id))[0]["history"], json!([]));
    for _ in 0..10 {
        schedule.run(&mut ecs);
    }
    assert_eq!(inspect_actor(&mut ecs, Some(&id))[0]["history"], json!([]));
}

#[test]
fn authored_aim_is_bound_per_actor_and_reports_final_axis_error() {
    let store = assets();
    let mut graph = source();
    graph.ik.push(IkConstraint::Aim {
        name: "look".into(),
        bone: "arm".into(),
        axis: [0., 0., 1.],
        direction: [1., 0., 0.],
        weight: 1.,
    });
    let mut a = Player::from_store(Arc::new(Program::compile(graph).unwrap()), &store).unwrap();
    let mut b = Player::bound(a.bindings.clone()).unwrap();
    b.ik.aim[0].weight = 0.;
    a.solve().unwrap();
    b.solve().unwrap();
    let error = |p: &Player| p.snapshot()["ik"]["aim_errors"][0].as_f64().unwrap();
    assert!(error(&a) < 0.05);
    assert!((error(&b) - 90.).abs() < 0.05);
}

#[test]
fn multi_segment_motion_composes_turn_before_next_stride() {
    let store = assets();
    let mut graph = source();
    let mut second = graph.clips[1].clone();
    second.name = "stride".into();
    second.motion = vec![
        MotionKey {
            time: 0.,
            translation: [0.; 3],
            yaw: 0.,
        },
        MotionKey {
            time: 1.,
            translation: [1., 0., 0.],
            yaw: 0.,
        },
    ];
    graph.clips[1].motion = vec![
        MotionKey {
            time: 0.,
            translation: [0.; 3],
            yaw: 0.,
        },
        MotionKey {
            time: 1.,
            translation: [0.; 3],
            yaw: std::f32::consts::FRAC_PI_2,
        },
    ];
    graph.clips.push(second);
    graph.actions[0].segments.push(ActionSegment {
        name: "step".into(),
        clip: "stride".into(),
        blend: 0.1,
        cancel: vec![],
        looping: false,
        next: None,
        sections: vec![],
    });
    let mut player =
        Player::from_store(Arc::new(Program::compile(graph).unwrap()), &store).unwrap();
    player.play("fire").unwrap();
    let delta = player.advance(1.5).unwrap();
    assert!(Vec3::from(delta.translation).distance(Vec3::NEG_Z * 0.5) < 1e-5);
    assert!((delta.yaw - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
    assert_eq!(player.snapshot()["actions"]["active"][0]["segment"], "step");
}

#[test]
fn blocked_motion_has_no_debt_and_events_survive_visual_budget() {
    let mut ecs = EcsWorld::new();
    init(&mut ecs);
    let store = assets();
    ecs.insert_resource(store.clone());
    ecs.insert_resource(CharacterFrame {
        instance: WorldInstanceId::next(),
        playing: false,
    });
    ecs.insert_resource(SimulationTime(0.05));
    let mut cfg = CharacterAnimator::new(GRAPH);
    cfg.root_motion = true;
    let actor = ecs
        .spawn((cfg.clone(), Pose::default(), Visibility(false)))
        .id();
    let child = ecs
        .spawn((
            Parent(actor),
            Pose::default(),
            SocketBinding {
                socket: "muzzle".into(),
            },
        ))
        .id();
    let mut schedule = Schedule::default();
    schedule.add_systems(
        (
            bind_characters,
            step_characters,
            attach_sockets,
            commit_palettes,
        )
            .chain(),
    );
    schedule.run(&mut ecs);
    assert_eq!(ecs.resource::<AnimationClock>().tick, 0);
    assert_eq!(*ecs.get::<Pose>(child).unwrap(), Default::default());
    let mut live = ecs.get_mut::<RuntimeAnimator>(actor).unwrap();
    assert!(live.events.is_empty());
    live.player.play("fire").unwrap();
    ecs.resource_mut::<CharacterFrame>().playing = true;
    ecs.resource_mut::<AnimationBudget>().max_visual_solves = 0;
    ecs.insert_resource(CharacterPhysics(Arc::new(MovementBounds {
        min: Vec3::splat(-1.),
        max: Vec3::splat(0.025),
    })));
    schedule.run(&mut ecs);
    assert_eq!(ecs.resource::<AnimationClock>().tick, 3);
    assert_eq!(ecs.get::<Pose>(actor).unwrap().translation[0], 0.025);
    let a = ecs.get::<RuntimeAnimator>(actor).unwrap();
    assert_eq!(a.events.len(), 2);
    assert!(a.events[1].socket.is_some());
    assert_eq!(a.actual.translation[0], 0.);
    assert!(ecs.get::<Pose>(child).unwrap().translation[0] > 1.);
    ecs.insert_resource(CharacterPhysics::default());
    schedule.run(&mut ecs);
    assert!((ecs.get::<Pose>(actor).unwrap().translation[0] - 0.075).abs() < 1e-5);
    assert!(ecs.get::<RuntimeAnimator>(actor).unwrap().events.is_empty());
    // An incomplete replacement keeps the old graph and its clock alive.
    let mut replacement = source();
    replacement.clips[0].asset = AssetUid([5; 16]);
    store.upsert_cooked_owned(
        GRAPH,
        CookedAsset::AnimationGraph(Program::compile(replacement).unwrap()),
    );
    schedule.run(&mut ecs);
    assert_eq!(
        ecs.get::<RuntimeAnimator>(actor)
            .unwrap()
            .player
            .program()
            .source
            .clips[0]
            .asset,
        MOVE
    );
    ecs.despawn(actor);
    let new_actor = ecs.spawn((cfg, Pose::default())).id();
    schedule.run(&mut ecs);
    assert!(ecs.get::<RuntimeAnimator>(new_actor).is_none());
    let (_, clip) = store.get_animation_by_uid(MOVE).unwrap();
    store.upsert_animation(AssetUid([5; 16]), clip);
    ecs.resource_mut::<SimulationTime>().0 = 0.;
    schedule.run(&mut ecs);
    let fresh = ecs.get::<RuntimeAnimator>(new_actor).unwrap();
    assert!(fresh.events.is_empty());
    assert_eq!(
        fresh.player.program().source.clips[0].asset,
        AssetUid([5; 16])
    );
}

#[test]
fn inspection_only_records_the_selected_live_binding_and_leaves_components_clean() {
    use crate::ecs::DetectChanges;
    let mut ecs = EcsWorld::new();
    init(&mut ecs);
    let store = assets();
    ecs.insert_resource(store.clone());
    ecs.insert_resource(CharacterFrame {
        instance: WorldInstanceId::next(),
        playing: true,
    });
    ecs.insert_resource(SimulationTime(1. / 60.));
    let a = ecs.spawn(CharacterAnimator::new(GRAPH)).id();
    let b = ecs.spawn(CharacterAnimator::new(GRAPH)).id();
    let mut schedule = Schedule::default();
    schedule.add_systems((bind_characters, step_characters).chain());
    schedule.run(&mut ecs);
    assert!(!ecs.contains_resource::<PlayInspection>());
    let selected = b.to_bits().to_string();
    ecs.clear_trackers();
    inspect_actor(&mut ecs, Some(&selected));
    for id in [a, b] {
        assert!(
            !ecs.entity(id)
                .get_ref::<RuntimeAnimator>()
                .unwrap()
                .is_changed()
        );
    }
    schedule.run(&mut ecs);
    let data = inspect_actor(&mut ecs, Some(&selected));
    for row in data.as_array().unwrap() {
        let expected = usize::from(row["entity"] == selected);
        assert_eq!(row["history"].as_array().unwrap().len(), expected);
    }
    schedule.run(&mut ecs);
    let mut edited = source();
    edited.clips[1].end = 0.8;
    store.upsert_cooked_owned(
        GRAPH,
        CookedAsset::AnimationGraph(Program::compile(edited).unwrap()),
    );
    schedule.run(&mut ecs);
    let data = inspect_actor(&mut ecs, Some(&selected));
    assert!(
        data.as_array()
            .unwrap()
            .iter()
            .all(|row| row["history"] == json!([]))
    );
    schedule.run(&mut ecs);
    ecs.despawn(b);
    let c = ecs.spawn(CharacterAnimator::new(GRAPH)).id();
    schedule.run(&mut ecs);
    let data = inspect_actor(&mut ecs, Some(&c.to_bits().to_string()));
    assert!(
        data.as_array()
            .unwrap()
            .iter()
            .all(|row| row["history"] == json!([]))
    );
}

#[test]
fn inactive_socket_waits_for_both_gates_while_parent_keeps_playing() {
    use crate::scene::streaming::{LevelActivity, SourceActivity, StreamingActivitySystem};
    let mut ecs = EcsWorld::new();
    init(&mut ecs);
    ecs.insert_resource(assets());
    ecs.insert_resource(CharacterFrame {
        instance: WorldInstanceId::next(),
        playing: true,
    });
    ecs.insert_resource(SimulationTime(1. / 60.));
    let actor = ecs.spawn(CharacterAnimator::new(GRAPH)).id();
    let child = ecs
        .spawn((
            Parent(actor),
            Pose::default(),
            SocketBinding {
                socket: "muzzle".into(),
            },
            LevelActivity(false),
            SourceActivity(false),
        ))
        .id();
    let mut schedule = Schedule::default();
    schedule.add_systems(
        (
            StreamingActivitySystem,
            bind_characters,
            step_characters,
            attach_sockets,
        )
            .chain(),
    );
    schedule.run(&mut ecs);
    assert_eq!(*ecs.get::<Pose>(child).unwrap(), Pose::default());
    ecs.entity_mut(child).insert(LevelActivity(true));
    schedule.run(&mut ecs);
    assert_eq!(*ecs.get::<Pose>(child).unwrap(), Pose::default());
    assert_eq!(ecs.resource::<AnimationBudget>().active, 1);
    ecs.entity_mut(child).insert(SourceActivity(true));
    schedule.run(&mut ecs);
    assert_ne!(*ecs.get::<Pose>(child).unwrap(), Pose::default());
}

#[test]
fn graph_replacement_never_recycles_an_action_handle() {
    let mut ecs = EcsWorld::new();
    init(&mut ecs);
    let store = assets();
    ecs.insert_resource(store.clone());
    let actor = ecs.spawn(CharacterAnimator::new(GRAPH)).id();
    let mut schedule = Schedule::default();
    schedule.add_systems(bind_characters);
    schedule.run(&mut ecs);
    let stale = ecs
        .get_mut::<RuntimeAnimator>(actor)
        .unwrap()
        .player
        .play("fire")
        .unwrap();
    let mut edited = source();
    edited.clips[1].end = 0.8;
    store.upsert_cooked_owned(
        GRAPH,
        CookedAsset::AnimationGraph(Program::compile(edited).unwrap()),
    );
    schedule.run(&mut ecs);
    let mut current = ecs.get_mut::<RuntimeAnimator>(actor).unwrap();
    assert_eq!(current.player.program().source.clips[1].end, 0.8);
    let active = current.player.play("fire").unwrap();
    assert!(!current.player.cancel(stale));
    assert!(current.player.cancel(active));
}

#[test]
fn ground_query_uses_actor_space_and_a_miss_releases_the_foot() {
    let store = assets();
    let (_, mesh) = store.get_mesh_by_uid(MESH).unwrap();
    let mut rig = mesh.binding.as_ref().unwrap().rig.clone();
    rig.nodes[1].translation = [0., -1., 0.];
    rig.nodes[2].translation = [0., -1., 0.];
    rig.nodes[2].parent = Some(1);
    let (_, program) = store.get_animation_graph_by_uid(GRAPH).unwrap();
    let clips = [MOVE, FIRE].map(|uid| store.get_animation_by_uid(uid).unwrap().1);
    let mut p = Player::new(program, &rig, clips.to_vec()).unwrap();
    let feet = FootPlacement(vec![Foot {
        thigh: "hip".into(),
        shin: "arm".into(),
        ankle: "leg".into(),
        pole: Vec3::Z,
        weight: 1.,
        max_distance: 0.75,
        sole_height: 0.1,
    }]);
    let actor = EcsWorld::new().spawn_empty().id();
    let model = Mat4::from_translation(Vec3::Y * 3.);
    let floor = MovementBounds {
        min: Vec3::Y * 1.2,
        ..Default::default()
    };
    p.solve().unwrap();
    p.place_feet(actor, model, &floor, &feet).unwrap();
    assert!((p.globals()[2].w_axis.y + 1.7).abs() < 1e-4);
    p.solve().unwrap();
    p.place_feet(actor, model, &MovementBounds::default(), &feet)
        .unwrap();
    assert_eq!(p.globals()[2].w_axis.y, -2.);
}

#[test]
fn rotating_budget_does_not_starve_even_stride_or_drop_events() {
    let mut ecs = EcsWorld::new();
    init(&mut ecs);
    ecs.insert_resource(assets());
    ecs.insert_resource(CharacterFrame {
        instance: WorldInstanceId::next(),
        playing: true,
    });
    ecs.insert_resource(SimulationTime(AnimationClock::STEP));
    ecs.resource_mut::<AnimationBudget>().max_visual_solves = 1;
    let mut cfg = CharacterAnimator::new(GRAPH);
    cfg.stride = 2;
    let actors = [ecs.spawn(cfg.clone()).id(), ecs.spawn(cfg).id()];
    let mut schedule = Schedule::default();
    schedule.add_systems((bind_characters, step_characters).chain());
    for tick in 1..=9 {
        schedule.run(&mut ecs);
        assert!(ecs.resource::<AnimationBudget>().solved <= 1);
        if tick == 2 {
            for id in actors {
                assert_eq!(ecs.get::<RuntimeAnimator>(id).unwrap().events.len(), 1);
            }
        }
    }
    for id in actors {
        assert_eq!(ecs.get::<RuntimeAnimator>(id).unwrap().solved, 5);
    }
}

#[test]
fn shared_binding_distinct_palettes_and_no_leases_after_unmount() {
    use crate::{
        foundation::WorldId,
        residency::{AssetLifecycleManager, GpuResidencyEvent},
        scene::{
            MeshRenderer, World,
            components::MeshRendererSpec,
            streaming::{
                demand,
                lod_cut::{MeshBinding, step_lod_residency_and_cut},
            },
        },
    };
    let store = assets();
    let mut world = World::new(WorldId(1));
    let mut lifecycle = AssetLifecycleManager::default();
    let ecs = &mut world.ecs;
    init(ecs);
    ecs.insert_resource(CharacterFrame {
        instance: world.instance_id,
        playing: true,
    });
    ecs.insert_resource(SimulationTime(1. / 60.));
    ecs.insert_resource(store.clone());
    let spawn = |ecs: &mut EcsWorld| {
        let actor = ecs
            .spawn((CharacterAnimator::new(GRAPH), Visibility(true)))
            .id();
        MeshRenderer::install_geometry(ecs, actor, MeshRendererSpec::new(MESH)).unwrap();
        actor
    };
    let a = spawn(ecs);
    let b = spawn(ecs);
    let child = ecs
        .spawn((Parent(a), SkinPart::default(), Visibility(true)))
        .id();
    MeshRenderer::install_geometry(ecs, child, MeshRendererSpec::new(MESH)).unwrap();
    let mut simulation = Schedule::default();
    simulation.add_systems((bind_characters, step_characters).chain());
    simulation.run(ecs);
    assert!(Arc::ptr_eq(
        &ecs.get::<RuntimeAnimator>(a).unwrap().player.bindings,
        &ecs.get::<RuntimeAnimator>(b).unwrap().player.bindings
    ));
    ecs.get_mut::<RuntimeAnimator>(a)
        .unwrap()
        .player
        .play("fire")
        .unwrap();
    simulation.run(ecs);
    lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
        uid: MESH,
        kind: ResourceKind::Mesh,
        version: 1,
        vram_bytes: 1024,
    });
    step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
    let mut display = Schedule::default();
    display.add_systems(commit_palettes);
    display.run(&mut world.ecs);
    let palette = |e| {
        world
            .ecs
            .get::<MeshBinding>(e)
            .unwrap()
            .1
            .clone()
            .unwrap()
            .0
    };
    assert_ne!(palette(a)[1], palette(b)[1]);
    assert_eq!(palette(a)[2], palette(b)[2]);
    assert_eq!(palette(a), palette(child));
    // A child can stop independently, or its parent can stop after the
    // simulation pass but before palette commit in the very same frame.
    use crate::{
        render::skinning::SkinPose,
        scene::streaming::{SourceActivity, StreamingActivitySystem},
    };
    for stopped in [child, a] {
        world.ecs.entity_mut(stopped).insert(SourceActivity(false));
        StreamingActivitySystem(&mut world.ecs);
        display.run(&mut world.ecs);
        assert!(world.ecs.get::<SkinPose>(child).is_none());
        assert!(world.ecs.get::<MeshBinding>(child).unwrap().1.is_none());
        assert!(world.ecs.get::<SkinPose>(b).is_some());
        world.ecs.entity_mut(stopped).insert(SourceActivity(true));
        StreamingActivitySystem(&mut world.ecs);
        display.run(&mut world.ecs);
        assert_eq!(
            world.ecs.get::<SkinPose>(child),
            world.ecs.get::<SkinPose>(a)
        );
        assert!(world.ecs.get::<SkinPose>(child).is_some());
    }
    demand::test_reconcile(&mut world, &store, &mut lifecycle);
    assert_eq!(
        lifecycle
            .entry(GRAPH, ResourceKind::AnimationGraph)
            .unwrap()
            .ref_count,
        2
    );
    world.ecs.despawn(a);
    world.ecs.despawn(b);
    demand::test_reconcile(&mut world, &store, &mut lifecycle);
    for (uid, kind) in [
        (GRAPH, ResourceKind::AnimationGraph),
        (FIRE, ResourceKind::AnimationClip),
        (MOVE, ResourceKind::AnimationClip),
    ] {
        assert_eq!(lifecycle.entry(uid, kind).unwrap().ref_count, 0);
    }
    assert!(world.ecs.get::<RuntimeAnimator>(a).is_none());
}

/// Opt in to a repeatable CPU sample. This is not a GPU or a frame-rate target.
#[test]
#[ignore = "wall clock microbenchmark"]
fn animation_cpu_matrix() {
    use std::time::Instant;
    let store = assets();
    let (_, mesh) = store.get_mesh_by_uid(MESH).unwrap();
    let (_, program) = store.get_animation_graph_by_uid(GRAPH).unwrap();
    let (_, clip) = store.get_animation_by_uid(MOVE).unwrap();
    let (_, shot) = store.get_animation_by_uid(FIRE).unwrap();
    for bones in [50, 100, 200] {
        let mut rig = mesh.binding.as_ref().unwrap().rig.clone();
        let mut walk = (*clip).clone();
        for i in 3..bones {
            let name = format!("joint{i}");
            let mut node = rig.nodes[2].clone();
            node.name = name.clone();
            rig.nodes.push(node);
            let mut track = clip.tracks[2].clone();
            track.node_index = Some(i as u32);
            track.target_node = name;
            walk.tracks.push(track);
        }
        let mut input = program.source.clone();
        input.clips[0].motion_bone = None;
        let proto = Player::new(
            Arc::new(Program::compile(input).unwrap()),
            &rig,
            vec![Arc::new(walk), shot.clone()],
        )
        .unwrap();
        for count in [1, 10, 50, 100, 500, 1000] {
            let mut players = (0..count)
                .map(|_| Player::bound(proto.bindings.clone()).unwrap())
                .collect::<Vec<_>>();
            let mut elapsed = Vec::new();
            for step in 0..105 {
                let start = Instant::now();
                for p in &mut players {
                    p.advance(AnimationClock::STEP).unwrap();
                    p.solve().unwrap();
                    std::hint::black_box(p.globals());
                }
                if step >= 5 {
                    elapsed.push(start.elapsed().as_micros());
                }
            }
            elapsed.sort_unstable();
            println!(
                "actors={count} bones={bones} cpu_us p50={} p95={} p99={}",
                elapsed[49], elapsed[94], elapsed[98]
            );
        }
    }
}

#[test]
fn override_slot_without_curve_attenuates_base_while_additive_preserves_it() {
    let store = assets();
    let mut graph = source();
    graph
        .slots
        .push(serde_json::from_value(json!({"name":"boost","additive":true})).unwrap());
    graph.actions.push(
        serde_json::from_value(
            json!({"name":"fade_fire","clip":"fire","slot":"weapon","fade_in":0.5}),
        )
        .unwrap(),
    );
    graph.actions.push(
        serde_json::from_value(json!({"name":"boost","clip":"fire","slot":"boost"})).unwrap(),
    );
    let program = Arc::new(Program::compile(graph).unwrap());

    // Base only: heel == 0.5 at t = 0.5.
    let mut base_only = Player::from_store(program.clone(), &store).unwrap();
    base_only.advance(0.5).unwrap();
    assert!((base_only.curve("heel").unwrap() - 0.5).abs() < 1e-5);
    assert_eq!(base_only.curve("missing"), None);

    // Additive slot without the curve leaves base curve untouched.
    let mut additive = Player::from_store(program.clone(), &store).unwrap();
    additive.play("boost").unwrap();
    additive.advance(0.5).unwrap();
    assert!((additive.curve("heel").unwrap() - 0.5).abs() < 1e-5);

    // Non-additive override slot without the curve attenuates base by (1 - weight).
    let mut partial = Player::from_store(program.clone(), &store).unwrap();
    partial.play("fade_fire").unwrap();
    partial.advance(0.25).unwrap(); // base heel = 0.25, override slot weight = 0.5
    assert!((partial.curve("heel").unwrap() - 0.125).abs() < 1e-5);

    // At weight 1.0, non-additive override slot without the curve attenuates base to 0.
    let mut full = Player::from_store(program, &store).unwrap();
    full.play("fire").unwrap();
    full.advance(0.5).unwrap();
    assert_eq!(full.curve("heel"), Some(0.));
}

#[test]
fn high_refresh_render_interpolation_glides_smoothly_without_mutating_logical_pose() {
    use crate::{
        foundation::WorldId,
        render::skinning::SkinPose,
        residency::{AssetLifecycleManager, GpuResidencyEvent},
        scene::{
            MeshRenderer, World, components::MeshRendererSpec, hierarchy::propagate_transforms,
            streaming::lod_cut::step_lod_residency_and_cut,
        },
    };

    let build_scene = || {
        let store = assets();
        let mut world = World::new(WorldId(1));
        let mut lifecycle = AssetLifecycleManager::default();
        init(&mut world.ecs);
        world.ecs.insert_resource(CharacterFrame {
            instance: world.instance_id,
            playing: true,
        });
        world.ecs.insert_resource(SimulationTime(0.));
        world.ecs.insert_resource(store.clone());
        let mut cfg = CharacterAnimator::new(GRAPH);
        cfg.root_motion = true;
        let actor = world
            .ecs
            .spawn((cfg, Pose::default(), Visibility(true)))
            .id();
        MeshRenderer::install_geometry(&mut world.ecs, actor, MeshRendererSpec::new(MESH)).unwrap();
        let child = world
            .ecs
            .spawn((
                Parent(actor),
                Pose::default(),
                SocketBinding {
                    socket: "muzzle".into(),
                },
            ))
            .id();
        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                bind_characters,
                step_characters,
                attach_sockets,
                commit_palettes,
            )
                .chain(),
        );
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: MESH,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 1024,
        });
        propagate_transforms(&mut world.ecs, world.last_sync_tick);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        schedule.run(&mut world.ecs);
        (world, actor, child, schedule)
    };

    // 1. Exact 60 Hz keeps render_alpha == 0 and exact player.globals() equality.
    {
        let (mut world, actor, _, mut schedule) = build_scene();
        world.ecs.resource_mut::<SimulationTime>().0 = AnimationClock::STEP;
        for _ in 0..3 {
            schedule.run(&mut world.ecs);
            assert_eq!(world.ecs.resource::<AnimationClock>().render_alpha(), 0.);
            let animator = world.ecs.get::<RuntimeAnimator>(actor).unwrap();
            assert_eq!(animator.render_globals(), animator.player.globals());
            let skin = world.ecs.get::<SkinPose>(actor).unwrap();
            assert_eq!(
                skin.0.as_ref(),
                animator.player.palette(0).unwrap().as_slice()
            );
        }
    }

    // 2. 120 Hz smoothly interpolates root, skeleton palette, and socket without mutating logical Pose.
    {
        let (mut world, actor, child, mut schedule) = build_scene();
        let mut prev_root_x = None;
        let mut prev_leg_world_x = None;
        let mut prev_socket_world_x = None;
        let mut solved_at_frame_2 = 0;
        let mut skin_at_frame_2 = None;
        for frame in 1..=10 {
            world.ecs.resource_mut::<SimulationTime>().0 = 1. / 120.;
            schedule.run(&mut world.ecs);
            let clock = world.ecs.resource::<AnimationClock>();
            let alpha = clock.render_alpha();
            let tick = clock.tick;
            if frame % 2 == 1 {
                assert!((alpha - 0.5).abs() < 1e-4, "frame={frame} alpha={alpha}");
            } else {
                assert_eq!(alpha, 0., "frame={frame} alpha={alpha}");
            }
            let logical_pose = *world.ecs.get::<Pose>(actor).unwrap();
            let animator = world.ecs.get::<RuntimeAnimator>(actor).unwrap();
            let expected_logical = tick as f32 * AnimationClock::STEP;
            assert!(
                (logical_pose.translation[0] - expected_logical).abs() < 1e-5,
                "logical Pose must stay on 60 Hz grid"
            );
            assert!(
                (animator.player.globals()[2].w_axis.x - expected_logical).abs() < 1e-5,
                "player.globals() must stay on 60 Hz grid"
            );
            let render_root_x = animator.render_root_pose().unwrap().translation[0];
            let root_mat = Mat4::from(logical_pose.affine());
            let skin = world.ecs.get::<SkinPose>(actor).unwrap();
            let leg_world_x = (root_mat * skin.0[2]).w_axis.x;
            let child_pose = *world.ecs.get::<Pose>(child).unwrap();
            let socket_world_x = (root_mat * Mat4::from(child_pose.affine())).w_axis.x;
            if frame == 2 {
                solved_at_frame_2 = animator.solved;
                skin_at_frame_2 = Some(skin.0.clone());
            } else if frame == 3 {
                // Sub-tick frame: solved count did not advance, yet SkinPose updated smoothly.
                assert_eq!(animator.solved, solved_at_frame_2);
                assert_ne!(skin.0.as_ref(), skin_at_frame_2.as_ref().unwrap().as_ref());
            }
            if frame >= 2 {
                if let Some(prev) = prev_root_x {
                    assert!(
                        render_root_x > prev + 0.005,
                        "frame={frame} prev={prev} next={render_root_x}"
                    );
                }
                if let Some(prev) = prev_leg_world_x {
                    assert!(
                        leg_world_x > prev + 0.01,
                        "frame={frame} prev={prev} next={leg_world_x}"
                    );
                }
                if let Some(prev) = prev_socket_world_x {
                    assert!(
                        socket_world_x > prev + 0.01,
                        "frame={frame} prev={prev} next={socket_world_x}"
                    );
                }
                prev_root_x = Some(render_root_x);
                prev_leg_world_x = Some(leg_world_x);
                prev_socket_world_x = Some(socket_world_x);
            }
        }

        // Teleport snaps immediately without interpolation trail.
        world.ecs.get_mut::<Pose>(actor).unwrap().translation[0] = 25.;
        world.ecs.resource_mut::<SimulationTime>().0 = 1. / 120.;
        schedule.run(&mut world.ecs);
        let animator = world.ecs.get::<RuntimeAnimator>(actor).unwrap();
        assert!(!animator.is_render_continuous());
        assert_eq!(animator.render_globals(), animator.player.globals());

        // Restore continuity, then verify reset_pose_history() snaps immediately.
        for _ in 0..2 {
            schedule.run(&mut world.ecs);
        }
        assert!(
            world
                .ecs
                .get::<RuntimeAnimator>(actor)
                .unwrap()
                .is_render_continuous()
        );
        world
            .ecs
            .get_mut::<RuntimeAnimator>(actor)
            .unwrap()
            .player
            .reset_pose_history();
        let animator = world.ecs.get::<RuntimeAnimator>(actor).unwrap();
        assert_eq!(animator.render_globals(), animator.player.globals());
        schedule.run(&mut world.ecs);
        let animator = world.ecs.get::<RuntimeAnimator>(actor).unwrap();
        assert!(!animator.is_render_continuous());
        assert_eq!(animator.render_globals(), animator.player.globals());

        // Restore continuity, then verify drive() bypasses interpolation cleanly.
        for _ in 0..3 {
            schedule.run(&mut world.ecs);
        }
        world
            .ecs
            .get_mut::<RuntimeAnimator>(actor)
            .unwrap()
            .drive(|p| p.sample_clip("move", 0.5))
            .unwrap();
        schedule.run(&mut world.ecs);
        let animator = world.ecs.get::<RuntimeAnimator>(actor).unwrap();
        assert_eq!(animator.render_globals(), animator.player.globals());
        assert_eq!(
            world.ecs.get::<SkinPose>(actor).unwrap().0.as_ref(),
            animator.player.palette(0).unwrap().as_slice()
        );

        // Resume and pause: paused frame reports render_alpha == 0 and exact player.globals().
        world
            .ecs
            .get_mut::<RuntimeAnimator>(actor)
            .unwrap()
            .resume_fixed_clock();
        for _ in 0..3 {
            schedule.run(&mut world.ecs);
        }
        world.ecs.resource_mut::<CharacterFrame>().playing = false;
        schedule.run(&mut world.ecs);
        assert_eq!(world.ecs.resource::<AnimationClock>().render_alpha(), 0.);
        let animator = world.ecs.get::<RuntimeAnimator>(actor).unwrap();
        assert_eq!(animator.render_globals(), animator.player.globals());
    }

    // 3. 144 Hz stays strictly monotonic even across frame 12 where remainder wraps to 0.
    {
        let (mut world, actor, _, mut schedule) = build_scene();
        let mut prev_root_x = None;
        let mut prev_leg_world_x = None;
        for frame in 1..=16 {
            world.ecs.resource_mut::<SimulationTime>().0 = 1. / 144.;
            schedule.run(&mut world.ecs);
            let animator = world.ecs.get::<RuntimeAnimator>(actor).unwrap();
            if !animator.is_render_continuous() {
                continue;
            }
            let logical_pose = *world.ecs.get::<Pose>(actor).unwrap();
            let render_root_x = animator.render_root_pose().unwrap().translation[0];
            let leg_world_x = (Mat4::from(logical_pose.affine())
                * world.ecs.get::<SkinPose>(actor).unwrap().0[2])
                .w_axis
                .x;
            if let Some(prev) = prev_root_x {
                assert!(
                    render_root_x > prev + 0.005,
                    "144 Hz frame={frame} prev={prev} next={render_root_x}"
                );
            }
            if let Some(prev) = prev_leg_world_x {
                assert!(
                    leg_world_x > prev + 0.01,
                    "144 Hz frame={frame} prev={prev} next={leg_world_x}"
                );
            }
            prev_root_x = Some(render_root_x);
            prev_leg_world_x = Some(leg_world_x);
        }
        assert!(prev_root_x.is_some());
    }
}

#[test]
fn strided_actor_preserves_inertial_transition_when_stride_exceeds_duration() {
    let store = assets();
    let mut graph = source();
    graph.pose_graph = Some(
        serde_json::from_value(json!({"nodes":[
            {"id":"base","kind":"machine","position":[0,0]},
            {"id":"slot","kind":"slot","slot":"weapon","input":"base","position":[1,0]},
            {"id":"smooth","kind":"inertial","duration":0.06,"input":"slot","position":[2,0]},
            {"id":"out","kind":"output","input":"smooth","position":[3,0]}
        ]}))
        .unwrap(),
    );
    let program = Arc::new(Program::compile(graph).unwrap());
    store.upsert_cooked_owned(GRAPH, CookedAsset::AnimationGraph((*program).clone()));

    // Part A: ECS strided actor (stride = 4 -> 66.7 ms > 60 ms duration) wakes on transition.
    let mut ecs = EcsWorld::new();
    init(&mut ecs);
    ecs.insert_resource(store.clone());
    ecs.insert_resource(CharacterFrame {
        instance: WorldInstanceId::next(),
        playing: true,
    });
    ecs.insert_resource(SimulationTime(0.));
    let mut cfg = CharacterAnimator::new(GRAPH);
    cfg.stride = 4;
    let entity = ecs.spawn((cfg, Visibility(true))).id();
    let mut schedule = Schedule::default();
    schedule.add_systems((bind_characters, step_characters).chain());
    schedule.run(&mut ecs);

    ecs.resource_mut::<SimulationTime>().0 = AnimationClock::STEP;
    for _ in 0..8 {
        schedule.run(&mut ecs);
    }
    let before = ecs.get::<RuntimeAnimator>(entity).unwrap();
    assert_eq!(before.solved, 3); // bind + tick 4 + tick 8
    assert_eq!(before.player.quality().unwrap().inertia, 0.);

    // Start an upstream slot action on a non-stride tick (tick 9).
    ecs.get_mut::<RuntimeAnimator>(entity)
        .unwrap()
        .player
        .play("fire")
        .unwrap();
    schedule.run(&mut ecs);
    let after = ecs.get::<RuntimeAnimator>(entity).unwrap();
    assert_eq!(after.solved, 4);
    let inertia = after.player.quality().unwrap().inertia;
    assert!(inertia > 0.5 && inertia < 1.0, "inertia={inertia}");

    // Part B: standalone Player skipping 4 ticks (dt = 66.7 ms > 60 ms) where the
    // transition occurred 2 ticks prior (age = 33.3 ms < 60 ms) still blends smoothly.
    let mut p = Player::from_store(program, &store).unwrap();
    p.advance(0.).unwrap();
    p.solve().unwrap();
    for _ in 0..4 {
        p.advance(AnimationClock::STEP).unwrap();
    }
    p.solve().unwrap();
    assert_eq!(p.quality().unwrap().inertia, 0.);
    for _ in 0..2 {
        p.advance(AnimationClock::STEP).unwrap();
    }
    p.play("fire").unwrap();
    for _ in 0..2 {
        p.advance(AnimationClock::STEP).unwrap();
    }
    p.solve().unwrap();
    let late_inertia = p.quality().unwrap().inertia;
    assert!(
        late_inertia > 0.25 && late_inertia < 0.6,
        "late_inertia={late_inertia}"
    );
}

#[test]
fn place_feet_transforms_slope_normal_accurately_under_non_uniform_scale() {
    use crate::{ecs::Entity, foundation::Transform};

    struct SlopeController(Vec3);
    impl CharacterController for SlopeController {
        fn move_root(&self, _: Entity, _: &mut Transform, _: Motion, _: f32) {}
        fn ground(&self, _: Entity, position: Vec3) -> Option<GroundHit> {
            Some(GroundHit {
                position: position.with_y(position.z + 0.05),
                normal: self.0,
            })
        }
    }

    let store = assets();
    let (_, mesh) = store.get_mesh_by_uid(MESH).unwrap();
    let mut rig = mesh.binding.as_ref().unwrap().rig.clone();
    rig.nodes[1].translation = [0., -1., 0.];
    rig.nodes[2].translation = [0., -1., 0.];
    rig.nodes[2].parent = Some(1);
    let (_, program) = store.get_animation_graph_by_uid(GRAPH).unwrap();
    let clips = [MOVE, FIRE].map(|uid| store.get_animation_by_uid(uid).unwrap().1);
    let feet = FootPlacement(vec![Foot {
        thigh: "hip".into(),
        shin: "arm".into(),
        ankle: "leg".into(),
        pole: Vec3::Z,
        weight: 1.,
        max_distance: 0.75,
        sole_height: 0.05,
    }]);
    let slope_normal = Vec3::new(0., 1., -1.).normalize();
    let controller = SlopeController(slope_normal);
    let actor = EcsWorld::new().spawn_empty().id();

    for scale in [Vec3::new(1.0, 0.5, 2.0), Vec3::new(-1.0, 0.5, 2.0)] {
        let mut p = Player::new(program.clone(), &rig, clips.to_vec()).unwrap();
        let model = Mat4::from_scale_rotation_translation(scale, glam::Quat::IDENTITY, Vec3::Y);
        p.solve().unwrap();
        p.place_feet(actor, model, &controller, &feet).unwrap();
        let ankle = p.globals()[2];
        let x_world = model.transform_vector3(ankle.x_axis.truncate()).normalize();
        let y_world = model.transform_vector3(ankle.y_axis.truncate()).normalize();
        let z_world = model.transform_vector3(ankle.z_axis.truncate()).normalize();
        assert!(x_world.dot(slope_normal).abs() < 1e-4, "scale={scale:?}");
        assert!(z_world.dot(slope_normal).abs() < 1e-4, "scale={scale:?}");
        assert!(y_world.dot(slope_normal) > 0.2, "scale={scale:?}");
    }
}

#[test]
fn hot_path_skips_event_origin_reuses_probe_and_updates_skin_pose_in_place() {
    use crate::{
        ecs::DetectChanges,
        foundation::WorldId,
        render::skinning::SkinPose,
        residency::{AssetLifecycleManager, GpuResidencyEvent},
        scene::{
            MeshRenderer, World,
            components::MeshRendererSpec,
            hierarchy::propagate_transforms,
            streaming::lod_cut::{MeshBinding, step_lod_residency_and_cut},
        },
    };

    let store = assets();
    let mut graph = source();
    let second = &mut graph.clips[1].events[0];
    second.time = 0.012;
    let mut first = second.clone();
    first.time = 0.004;
    graph.clips[1].events.insert(0, first);
    store.upsert_cooked_owned(
        GRAPH,
        CookedAsset::AnimationGraph(Program::compile(graph).unwrap()),
    );

    let mut world = World::new(WorldId(1));
    let mut lifecycle = AssetLifecycleManager::default();
    init(&mut world.ecs);
    world.ecs.insert_resource(CharacterFrame {
        instance: world.instance_id,
        playing: true,
    });
    world.ecs.insert_resource(SimulationTime(0.));
    world.ecs.insert_resource(store.clone());
    let actor = world
        .ecs
        .spawn((
            CharacterAnimator::new(GRAPH),
            Pose::default(),
            Visibility(true),
        ))
        .id();
    MeshRenderer::install_geometry(&mut world.ecs, actor, MeshRendererSpec::new(MESH)).unwrap();
    lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
        uid: MESH,
        kind: ResourceKind::Mesh,
        version: 1,
        vram_bytes: 1024,
    });
    propagate_transforms(&mut world.ecs, world.last_sync_tick);
    step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);

    let mut schedule = Schedule::default();
    schedule.add_systems((bind_characters, step_characters, commit_palettes).chain());
    schedule.run(&mut world.ecs);
    assert!(
        world
            .ecs
            .entity(actor)
            .get_ref::<SkinPose>()
            .unwrap()
            .is_added()
    );

    // Ordinary base locomotion ticks neither clone EventOrigin nor allocate a probe,
    // and commit_palettes mutates SkinPose in place without re-inserting it.
    world.ecs.resource_mut::<SimulationTime>().0 = AnimationClock::STEP;
    for _ in 0..8 {
        world.ecs.clear_trackers();
        schedule.run(&mut world.ecs);
        let skin = world.ecs.entity(actor).get_ref::<SkinPose>().unwrap();
        assert!(skin.is_changed());
        assert!(!skin.is_added());
        let displayed = &world
            .ecs
            .get::<MeshBinding>(actor)
            .unwrap()
            .1
            .as_ref()
            .unwrap()
            .0;
        assert!(Arc::ptr_eq(&skin.0, displayed));
        let animator = world.ecs.get::<RuntimeAnimator>(actor).unwrap();
        assert!(!animator.has_cached_event_origin());
        assert!(animator.event_probe_ptr().is_none());
    }

    // Zero-step frame leaves SkinPose clean.
    world.ecs.clear_trackers();
    world.ecs.resource_mut::<SimulationTime>().0 = 0.;
    schedule.run(&mut world.ecs);
    assert!(
        !world
            .ecs
            .entity(actor)
            .get_ref::<SkinPose>()
            .unwrap()
            .is_changed()
    );

    // Multiple socket events across frames reuse the single scratch Player probe.
    world.ecs.resource_mut::<SimulationTime>().0 = AnimationClock::STEP;
    world
        .ecs
        .get_mut::<RuntimeAnimator>(actor)
        .unwrap()
        .player
        .play("fire")
        .unwrap();
    schedule.run(&mut world.ecs);
    assert_eq!(world.ecs.resource::<AnimationBudget>().event_solves, 2);
    let probe_ptr = world
        .ecs
        .get::<RuntimeAnimator>(actor)
        .unwrap()
        .event_probe_ptr()
        .expect("probe allocated on first socket event");

    world
        .ecs
        .get_mut::<RuntimeAnimator>(actor)
        .unwrap()
        .player
        .play("fire")
        .unwrap();
    schedule.run(&mut world.ecs);
    assert_eq!(world.ecs.resource::<AnimationBudget>().event_solves, 2);
    assert_eq!(
        world
            .ecs
            .get::<RuntimeAnimator>(actor)
            .unwrap()
            .event_probe_ptr(),
        Some(probe_ptr)
    );
}
