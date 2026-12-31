use super::*;
use glam::Quat;

fn standing() -> (GraphSource, Rig, Vec<Arc<AnimationClipAsset>>) {
    let bone = |name: &str, parent, translation| Node {
        name: name.into(),
        parent,
        mesh: None,
        skin: None,
        translation,
        rotation: Quat::IDENTITY.to_array(),
        scale: [1.; 3],
    };
    let rig = Rig {
        roots: vec![0],
        nodes: vec![
            bone("hip", None, [0., 0.9, 0.]),
            bone("spine", Some(0), [0., 0.3, 0.]),
            bone("thigh", Some(0), [0.1, 0., 0.]),
            bone("knee", Some(2), [0., -0.4, 0.3]),
            bone("ankle", Some(3), [0., -0.4, -0.1]),
            bone("toe", Some(4), [0., -0.1, 0.1]),
        ],
        skins: vec![],
        diagnostic: None,
    };
    let def=serde_json::from_value(json!({
        "uid":GRAPH,"skeleton":MESH,
        "parameters":[{"name":"stride","default":{"float":1.0}},{"name":"yaw","default":{"float":0.0}}],
        "clips":[{"asset":MOVE,"name":"stand","end":1}],
        "states":[{"name":"idle","pose":{"kind":"clip","clip":"stand"}}],
        "initial":"idle","pose_graph":{"nodes":[
            {"id":"state","kind":"machine","position":[0,0]},
            {"id":"step","kind":"gait","input":"state","position":[1,0],"pelvis":"hip","spine":"spine",
             "legs":[{"thigh":"thigh","shin":"knee","ankle":"ankle","pole":[0.1,0.6,1],"sole_height":0.1}],
             "stride":1,"yaw":0,"stride_parameter":"stride","yaw_parameter":"yaw"},
            {"id":"out","kind":"output","input":"step","position":[2,0]}
        ]}
    })).unwrap();
    let clips = vec![Arc::new(AnimationClipAsset {
        name: "stand".into(),
        duration: 1.,
        tracks: Vec::new(),
        looping: true,
        compressed: None,
    })];
    (def, rig, clips)
}

#[test]
fn stride_alters_only_the_forward_component_and_yaw_keeps_spine_facing() {
    let (def, rig, clips) = standing();
    let mut player = Player::new(Arc::new(Program::compile(def).unwrap()), &rig, clips).unwrap();
    player.advance(0.).unwrap();
    player.solve().unwrap();
    for (local, rest) in player.locals().iter().zip(&player.skeleton().rest) {
        assert_eq!(
            (local.translation, local.rotation, local.scale),
            (rest.translation, rest.rotation, rest.scale)
        );
    }
    player.set("stride", Value::Float(0.5)).unwrap();
    player.advance(1. / 60.).unwrap();
    player.solve().unwrap();
    let feet = |p: &Player| p.globals()[4].w_axis.truncate();
    assert!(feet(&player).abs_diff_eq(Vec3::new(0.1, 0.1, 0.1), 1e-4));
    player
        .set("yaw", Value::Float(std::f32::consts::FRAC_PI_2))
        .unwrap();
    player.advance(1. / 60.).unwrap();
    player.solve().unwrap();
    assert!(feet(&player).abs_diff_eq(Vec3::new(0.1, 0.1, -0.1), 1e-4));
    assert!(
        player.globals()[1]
            .z_axis
            .truncate()
            .abs_diff_eq(Vec3::Z, 1e-4)
    );
    assert!(
        player.globals()[0]
            .z_axis
            .truncate()
            .abs_diff_eq(Vec3::X, 1e-4)
    );
    let before = player.snapshot()["quality"].clone();
    assert!(before["joint_delta_deg"].as_f64().unwrap() >= 89.);
    player.solve().unwrap();
    assert_eq!(before, player.snapshot()["quality"]);
    player.reset_pose_history();
    player.advance(0.5).unwrap();
    player.solve().unwrap();
    assert_eq!(player.snapshot()["quality"]["joint_delta_deg"], 0.0);
}

#[test]
fn gait_checks_hierarchy_and_parameter_limits() {
    let (mut def, rig, clips) = standing();
    let mut player = Player::new(
        Arc::new(Program::compile(def.clone()).unwrap()),
        &rig,
        clips.clone(),
    )
    .unwrap();
    for (input, result) in [(0., 0.25), (4., 2.)] {
        player.set("stride", Value::Float(input)).unwrap();
        player.advance(1. / 60.).unwrap();
        player.solve().unwrap();
        assert_eq!(player.snapshot()["quality"]["stride"], result);
    }
    let PoseNodeKind::Gait { spine, .. } = &mut def.pose_graph.as_mut().unwrap().nodes[1].kind
    else {
        unreachable!()
    };
    // A unique name passes graph validation but the toe belongs to the leg subtree.
    *spine = "toe".into();
    let program = Arc::new(Program::compile(def).unwrap());
    let error = Player::new(program, &rig, clips).err().unwrap();
    assert!(error.0.contains("independent spine"));
}

#[test]
fn shared_history_isolated_from_probes_and_reset_on_solo() {
    let mut def = source();
    def.pose_graph = Some(
        serde_json::from_value(json!({"nodes":[
            {"id":"base","kind":"machine","position":[0,0]},
            {"id":"slot","kind":"slot","slot":"weapon","input":"base","position":[1,0]},
            {"id":"smooth","kind":"inertial","duration":0.15,"input":"slot","position":[2,0]},
            {"id":"out","kind":"output","input":"smooth","position":[3,0]}
        ]}))
        .unwrap(),
    );
    let mut p = Player::from_store(Arc::new(Program::compile(def).unwrap()), &assets()).unwrap();
    assert!(p.requires_history());
    for _ in 0..10 {
        p.advance(0.02).unwrap();
        p.solve().unwrap();
    }
    p.play("fire").unwrap();
    let origin = p.event_origin().unwrap();
    p.advance(0.05).unwrap();
    p.solve().unwrap();
    let before = p.snapshot();
    assert!(before["quality"]["inertia"].as_f64().unwrap() > 0.);
    let (mut partial, _) = p.event_probe(&origin, 0.03).unwrap();
    partial.solve().unwrap();
    assert!(partial.snapshot()["quality"]["inertia"].as_f64().unwrap() > 0.);
    assert_eq!(before, p.snapshot());
    for _ in 0..12 {
        p.advance(0.02).unwrap();
        p.solve().unwrap();
    }
    assert_eq!(p.snapshot()["quality"]["inertia"], 0.);
    p.sample_clip("fire", 0.5).unwrap();
    assert!(p.snapshot()["quality"].is_null());
}

#[test]
fn downstream_action_does_not_restart_an_unrelated_inertial_transition() {
    let mut graph = source();
    graph
        .slots
        .push(serde_json::from_value(json!({"name":"extra"})).unwrap());
    graph.actions.push(
        serde_json::from_value(json!({"name":"extra","slot":"extra","clip":"fire"})).unwrap(),
    );
    graph.pose_graph = Some(
        serde_json::from_value(json!({"nodes":[
            {"id":"base","kind":"machine","position":[0,0]},
            {"id":"slot","kind":"slot","slot":"weapon","input":"base","position":[1,0]},
            {"id":"smooth","kind":"inertial","duration":0.15,"input":"slot","position":[2,0]},
            {"id":"extra","kind":"slot","slot":"extra","input":"smooth","position":[3,0]},
            {"id":"out","kind":"output","input":"extra","position":[4,0]}
        ]}))
        .unwrap(),
    );
    let mut actor =
        Player::from_store(Arc::new(Program::compile(graph).unwrap()), &assets()).unwrap();
    let step = |actor: &mut Player| {
        actor.advance(0.02).unwrap();
        actor.solve().unwrap();
        actor.quality().unwrap().inertia
    };
    assert_eq!(step(&mut actor), 0.);
    actor.play("fire").unwrap();
    let first = step(&mut actor);
    let other = actor.play("extra").unwrap();
    let second = step(&mut actor);
    assert!(second > 0. && second < first);
    assert!(actor.cancel(other));
    assert!(step(&mut actor) < second);
    actor.play("fire").unwrap();
    assert_eq!(step(&mut actor), first);
}

#[test]
fn planted_ankle_tracks_a_step_even_when_the_actor_moves_and_probes_are_sampled() {
    let (mut graph, rig, clips) = standing();
    let nodes = &mut graph.pose_graph.as_mut().unwrap().nodes;
    nodes[1].kind = serde_json::from_value(json!({
        "kind":"ground","input":"state","pelvis":"hip",
        "legs":[{"thigh":"thigh","shin":"knee","ankle":"ankle","pole":[0.1,0.6,1],"sole_height":0.1}],
        "plant":0.01, "release":0.04, "max_distance":0.3, "max_pelvis":0.08
    })).unwrap();
    graph.sockets = serde_json::from_value(json!([{"name":"sock","bone":"ankle"}])).unwrap();
    graph.clips[0].events =
        serde_json::from_value(json!([{"name":"step","time":0.03,"socket":"sock"}])).unwrap();
    let mut p = Player::new(Arc::new(Program::compile(graph).unwrap()), &rig, clips).unwrap();
    let ground = |pos: Vec3| {
        Some(GroundHit {
            position: pos.with_y(0.06),
            normal: Vec3::Y,
        })
    };
    let model = |z| Mat4::from_translation(Vec3::Z * z);
    let ankle = |p: &Player, z| (model(z) * p.socket("sock").unwrap()).w_axis.truncate();
    p.advance(0.02).unwrap();
    p.solve_on(model(0.), &ground).unwrap();
    let start = ankle(&p, 0.);
    assert!((p.quality().unwrap().pelvis - 0.06).abs() < 1e-5);
    let origin = p.event_origin().unwrap();
    p.advance(0.02).unwrap();
    p.solve_on(model(0.06), &ground).unwrap();
    assert!(ankle(&p, 0.06).abs_diff_eq(start, 1e-4));
    let before = p.snapshot();
    let (mut probe, _) = p.event_probe(&origin, 0.01).unwrap();
    probe.solve_on(model(0.03), &ground).unwrap();
    assert!(ankle(&probe, 0.03).abs_diff_eq(start, 1e-4));
    p.solve_on(model(0.06), &ground).unwrap();
    assert_eq!(before, p.snapshot());
    assert_eq!(p.quality().unwrap().locked, 1);
    assert!(p.quality().unwrap().slip < 1e-4);
    p.advance(0.02).unwrap();
    p.solve().unwrap();
    assert_eq!(p.quality().unwrap().locked, 0);
}
