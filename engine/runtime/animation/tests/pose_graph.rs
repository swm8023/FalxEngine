use super::*;

fn build(nodes: serde_json::Value) -> Player {
    let mut def = source();
    def.parameters.push(Parameter {
        name: "strength".to_owned(),
        default: Value::Float(0.25),
    });
    def.pose_graph = Some(serde_json::from_value(json!({ "nodes": nodes })).unwrap());
    Player::from_store(Arc::new(Program::compile(def).unwrap()), &assets()).unwrap()
}

fn evaluate(player: &mut Player) {
    player.play("fire").unwrap();
    let motion = player.advance(0.25).unwrap();
    assert!((motion.translation[0] - 0.25).abs() < 1e-5);
    assert_eq!(player.events.len(), 2);
    player.solve().unwrap();
}

#[test]
fn shared_machine_drives_two_branches_but_steps_only_once() {
    let mut player = build(json!([
        {"id":"result","position":[5,0],"kind":"output","input":"mix"},
        {"id":"mix","position":[4,0],"kind":"blend","a":"base","b":"shot","parameter":"strength"},
        {"id":"shot","position":[2,1],"kind":"slot","slot":"weapon","input":"base"},
        {"id":"base","position":[1,0],"kind":"machine"}
    ]));
    evaluate(&mut player);
    // Locomotion arm = 0.25, weapon arm = 1.25. A quarter of the difference is 0.25.
    assert_eq!(player.socket("muzzle").unwrap().w_axis.x, 1.5);
    assert_eq!(player.locals()[2].translation.x, 0.25);
    let snapshot = player.snapshot();
    let info = &snapshot["pose_graph"];
    assert_eq!(info["nodes"].as_array().unwrap().len(), 4);
    assert_eq!(info["nodes"][0]["id"], "base");
    assert_eq!(info["nodes"][2]["weight"], 0.25);
    assert_eq!(info["buffers"], 2);
    assert_eq!(player.sampled_tracks(), 6);
    for (strength, expected) in [(-1., 1.25), (2., 2.25), (0.25, 1.5)] {
        player.set("strength", Value::Float(strength)).unwrap();
        player.solve().unwrap();
        assert_eq!(player.socket("muzzle").unwrap().w_axis.x, expected);
        assert_eq!(player.sampled_tracks(), if strength < 0. { 3 } else { 6 });
        assert_eq!(player.events.len(), 2);
    }
}

#[test]
fn ordered_explicit_pipeline_matches_legacy_and_event_substeps() {
    let mut player = build(json!([
        {"id":"base","position":[0,0],"kind":"machine"},
        {"id":"shot","position":[1,0],"kind":"slot","slot":"weapon","input":"base"},
        {"id":"ik","position":[2,0],"kind":"ik","input":"shot"},
        {"id":"out","position":[3,0],"kind":"output","input":"ik"}
    ]));
    let store = assets();
    let mut legacy =
        Player::from_store(store.get_animation_graph_by_uid(GRAPH).unwrap().1, &store).unwrap();
    for actor in [&mut player, &mut legacy] {
        actor.ik.aim.push(Aim {
            bone: 1,
            axis: Vec3::X,
            direction: Vec3::Y,
            weight: 1.,
        });
        evaluate(actor);
    }
    assert_eq!(player.globals(), legacy.globals());
    assert_eq!(player.palette(0).unwrap(), legacy.palette(0).unwrap());
    assert_eq!(player.snapshot()["pose_graph"]["buffers"], 0);
    assert!(legacy.snapshot()["pose_graph"].is_null());
    let mut probe = build(json!([
        {"id":"base","position":[0,0],"kind":"machine"},
        {"id":"slot","position":[0,1],"kind":"slot","slot":"weapon","input":"base"},
        {"id":"rest","position":[0,2],"kind":"rest"},
        {"id":"mix","position":[0,3],"kind":"blend","a":"rest","b":"slot","alpha":0.5},
        {"id":"out","position":[0,4],"kind":"output","input":"mix"}
    ]));
    probe.play("fire").unwrap();
    let origin = probe.event_origin().unwrap();
    probe.advance(0.2).unwrap();
    let (mut event, motion) = probe.event_probe(&origin, 0.03).unwrap();
    event.solve().unwrap();
    assert!((event.socket("muzzle").unwrap().w_axis.x - 1.075).abs() < 0.0001);
    assert!((motion.translation[0] - 0.03).abs() < 0.0001);
    assert_eq!(probe.events.len(), 2);
}

#[test]
fn synced_clip_is_visual_only_and_additive_mask_respects_rest() {
    let mut player = build(json!([
        {"id":"base","position":[0,0],"kind":"machine"},
        {"id":"layer","position":[0,1],"kind":"clip","clip":"fire"},
        {"id":"result","position":[2,0],"kind":"blend","a":"base","b":"layer","alpha":0.5,"additive":true,"mask":"upper"},
        {"id":"out","position":[3,0],"kind":"output","input":"result"}
    ]));
    player.advance(0.25).unwrap();
    player.solve().unwrap();
    assert_eq!(player.events.len(), 1);
    assert_eq!(player.locals()[0].translation.x, 0.);
    assert_eq!(player.locals()[1].translation.x, 0.875);
    assert_eq!(player.locals()[2].translation.x, 0.25);
    player.sample_clip("fire", 0.5).unwrap();
    assert_eq!(player.locals()[1].translation.x, 2.5);
    assert!(player.snapshot()["pose_graph"].is_null());
    assert!(player.events.is_empty());
}

#[test]
fn a_zero_weight_path_does_not_evaluate_its_ik() {
    let mut player = build(json!([
        {"id":"base","position":[0,0],"kind":"machine"},
        {"id":"aim","position":[1,1],"kind":"ik","input":"base"},
        {"id":"mix","position":[2,0],"kind":"blend","a":"base","b":"aim","parameter":"strength"},
        {"id":"out","position":[3,0],"kind":"output","input":"mix"}
    ]));
    player.ik.aim.push(Aim {
        bone: 700,
        axis: Vec3::X,
        direction: Vec3::Y,
        weight: 1.,
    });
    player.set("strength", Value::Float(0.)).unwrap();
    player.advance(0.1).unwrap();
    player.solve().unwrap();
    assert_eq!(player.snapshot()["pose_graph"]["nodes"][1]["active"], false);
    player.set("strength", Value::Float(1.)).unwrap();
    assert!(player.solve().is_err());
}

#[test]
fn rewiring_the_same_aim_before_or_after_a_slot_changes_the_socket() {
    let mut before = build(json!([
        {"id":"base","position":[0,0],"kind":"machine"},
        {"id":"aim","position":[1,0],"kind":"ik","input":"base"},
        {"id":"shot","position":[2,0],"kind":"slot","slot":"weapon","input":"aim"},
        {"id":"out","position":[3,0],"kind":"output","input":"shot"}
    ]));
    let mut after = build(json!([
        {"id":"base","position":[0,0],"kind":"machine"},
        {"id":"aim","position":[1,0],"kind":"ik","input":"shot"},
        {"id":"shot","position":[2,0],"kind":"slot","slot":"weapon","input":"base"},
        {"id":"out","position":[3,0],"kind":"output","input":"aim"}
    ]));
    for player in [&mut before, &mut after] {
        player.ik.aim.push(Aim {
            bone: 1,
            axis: Vec3::X,
            direction: Vec3::Y,
            weight: 1.,
        });
        evaluate(player);
    }
    let muzzle = |p: &Player| p.socket("muzzle").unwrap().w_axis.truncate();
    assert!(muzzle(&before).abs_diff_eq(Vec3::new(2.25, 0., 0.), 1e-5));
    assert!(muzzle(&after).abs_diff_eq(Vec3::new(1.25, 1., 0.), 1e-5));
}

#[test]
fn expired_buffers_are_reused_without_reading_a_skipped_producer() {
    let mut player = build(json!([
        {"id":"base","position":[0,0],"kind":"machine"},
        {"id":"rest","position":[0,1],"kind":"rest"},
        {"id":"left","position":[1,0],"kind":"blend","a":"base","b":"rest","parameter":"strength"},
        {"id":"fire","position":[1,2],"kind":"clip","clip":"fire"},
        {"id":"right","position":[2,0],"kind":"blend","a":"left","b":"fire","parameter":"strength"},
        {"id":"extra","position":[3,0],"kind":"blend","a":"right","b":"right","additive":true,"alpha":0.5},
        {"id":"out","position":[4,0],"kind":"output","input":"extra"}
    ]));
    player.advance(0.25).unwrap();
    for t in [0.5, 0., 1., 0.25, 0.] {
        player.set("strength", Value::Float(t)).unwrap();
        player.solve().unwrap();
        let expected = (0.25 * (1. - t) * (1. - t) + 1.25 * t) * 1.5;
        assert_eq!(player.locals()[1].translation.x, expected);
        assert_eq!(player.snapshot()["pose_graph"]["buffers"], 2);
        assert_eq!(
            player.sampled_tracks(),
            if t == 0. || t == 1. { 3 } else { 6 }
        );
    }
}
