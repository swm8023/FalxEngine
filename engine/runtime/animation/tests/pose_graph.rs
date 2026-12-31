use super::*;

fn build(nodes: serde_json::Value) -> Player {
    let mut def = source();
    def.parameters.push(Parameter {
        name: "strength".to_owned(),
        default: Value::Float(0.25),
        auto_reset: false,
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

#[test]
fn v2_subgraph_multi_machine_and_hot_reload_rebind() {
    let store = assets();
    let sub_uid = AssetUid::deterministic("v2-test", "weapon_subgraph");
    let sub_source: GraphSource = serde_json::from_value(json!({
        "uid": sub_uid,
        "skeleton": MESH,
        "parameters": [{"name":"fire_blend","default":{"float":0.0}}],
        "clips": [
            {"name":"move","asset":MOVE,"end":1.0},
            {"name":"fire","asset":FIRE,"end":1.0}
        ],
        "states": [{"name":"idle","pose":{"kind":"clip","clip":"move"}}],
        "initial": "idle",
        "pose_graph": {"nodes":[
            {"id":"in_rest","position":[0,0],"kind":"rest"},
            {"id":"fire_clip","position":[0,1],"kind":"clip","clip":"fire"},
            {"id":"mix","position":[1,0],"kind":"blend","a":"in_rest","b":"fire_clip","parameter":"fire_blend"},
            {"id":"out","position":[2,0],"kind":"output","input":"mix"}
        ]}
    }))
    .unwrap();
    store.upsert_cooked_owned(
        sub_uid,
        CookedAsset::AnimationGraph(Program::compile(sub_source.clone()).unwrap()),
    );

    let main_uid = AssetUid::deterministic("v2-test", "main_graph");
    let main_source: GraphSource = serde_json::from_value(json!({
        "uid": main_uid,
        "skeleton": MESH,
        "parameters": [
            {"name":"upper_blend","default":{"float":0.5}},
            {"name":"combat","default":{"bool":false}}
        ],
        "clips": [
            {"name":"move","asset":MOVE,"end":1.0,"sync_group":"loco",
             "markers":[{"name":"L","time":0.25},{"name":"R","time":0.75}]},
            {"name":"fire","asset":FIRE,"end":1.0,"sync_group":"loco",
             "markers":[{"name":"L","time":0.25},{"name":"R","time":0.75}]}
        ],
        "states": [{"name":"walk","pose":{"kind":"clip","clip":"move"}}],
        "initial": "walk",
        "machines": [{
            "name": "Upper",
            "initial": "Calm",
            "states": [
                {"name":"Calm","pose":{"kind":"clip","clip":"move"}},
                {"name":"Alert","pose":{"kind":"clip","clip":"fire"}}
            ],
            "transitions": [
                {"from":"Calm","to":"Alert","duration":0.0,
                 "conditions":[{"parameter":"combat","op":"eq","value":{"bool":true}}]}
            ]
        }],
        "masks": [{"name":"upper","branches":[{"bone":"arm","weight":1.0}]}],
        "pose_graph": {"nodes":[
            {"id":"m0","position":[0,0],"kind":"machine"},
            {"id":"m1","position":[0,1],"kind":"machine","machine":"Upper"},
            {"id":"cached","position":[1,0],"kind":"cached_pose","name":"lower","input":"m0"},
            {"id":"use_a","position":[2,0],"kind":"use_cached_pose","name":"lower"},
            {"id":"layer","position":[3,0],"kind":"blend","a":"use_a","b":"m1","alpha":1.0,"mask":"upper"},
            {"id":"sub","position":[4,0],"kind":"sub_graph","graph":sub_uid,"input":"layer",
             "parameters":[{"target":"fire_blend","source":"upper_blend"}]},
            {"id":"out","position":[5,0],"kind":"output","input":"sub"}
        ]}
    }))
    .unwrap();
    store.upsert_cooked_owned(
        main_uid,
        CookedAsset::AnimationGraph(Program::compile(main_source).unwrap()),
    );

    // Direct Player test: multi-machine + SubGraph param mapping + input pose forwarding.
    let (_, prog) = store.get_animation_graph_by_uid(main_uid).unwrap();
    let mut player = Player::from_store(prog, &store).unwrap();
    player.set("combat", Value::Bool(true)).unwrap();
    player.set("upper_blend", Value::Float(0.0)).unwrap();
    player.advance(0.25).unwrap();
    player.solve().unwrap();
    // Upper machine transitioned to Alert (fire = 5.0 * 0.25 = 1.25 on arm),
    // lower machine stayed in walk (move = 1.0 * 0.25 = 0.25 on leg).
    assert!((player.locals()[1].translation.x - 1.25).abs() < 1e-4);
    assert!((player.locals()[2].translation.x - 0.25).abs() < 1e-4);
    assert_eq!(player.snapshot()["machines"]["Upper"]["state"], "Alert");

    // Now drive SubGraph parameter fire_blend = 1.0 -> child graph mixes fire clip on all bones.
    player.set("upper_blend", Value::Float(1.0)).unwrap();
    player.advance(0.0).unwrap();
    player.solve().unwrap();
    assert!(
        (player.locals()[2].translation.x - 0.0).abs() < 1e-4
            || player.locals()[2].translation.x > 0.25
    );

    // Hot-reload child SubGraph in AssetStore and verify bind_characters automatically rebinds.
    let mut ecs = EcsWorld::new();
    init(&mut ecs);
    ecs.insert_resource(store.clone());
    let entity = ecs.spawn(CharacterAnimator::new(main_uid)).id();
    let mut sched = Schedule::default();
    sched.add_systems(bind_characters);
    sched.run(&mut ecs);
    let initial_ptr = Arc::as_ptr(&ecs.get::<RuntimeAnimator>(entity).unwrap().player.bindings);

    // Update SubGraph revision in store -> bind_characters must detect transitive dependency change.
    let mut updated_sub = sub_source;
    updated_sub.parameters[0].default = Value::Float(0.5);
    store.upsert_cooked_owned(
        sub_uid,
        CookedAsset::AnimationGraph(Program::compile(updated_sub).unwrap()),
    );
    sched.run(&mut ecs);
    let updated_ptr = Arc::as_ptr(&ecs.get::<RuntimeAnimator>(entity).unwrap().player.bindings);
    assert_ne!(
        initial_ptr, updated_ptr,
        "SubGraph hot-reload must trigger actor rebind"
    );
}

#[test]
fn v2_blend_list_aim_offset_advanced_constraints_spring_and_curve_bindings() {
    use crate::{
        fileloader::{material_v2::ParamValue, uid::builtin_uids},
        render::material::DynamicMaterial,
    };

    let store = assets();
    let uid = AssetUid::deterministic("v2-test", "full_pipeline");
    let source: GraphSource = serde_json::from_value(json!({
        "uid": uid,
        "skeleton": MESH,
        "parameters": [
            {"name":"mode","default":{"int":0}},
            {"name":"aim_x","default":{"float":1.0}},
            {"name":"aim_y","default":{"float":0.0}},
            {"name":"curve_out_param","default":{"float":0.0}}
        ],
        "clips": [
            {"name":"move","asset":MOVE,"end":1.0,
             "curves":[{"name":"glow","keys":[[0.0,0.4],[1.0,0.8]]}]},
            {"name":"fire","asset":FIRE,"end":1.0,
             "curves":[{"name":"pruned_curve","keys":[[0.0,9.0],[1.0,9.0]]}]}
        ],
        "states": [{"name":"walk","pose":{"kind":"clip","clip":"move"}}],
        "initial": "walk",
        "ik": [
            {"kind":"aim","name":"LookArm","bone":"arm","axis":[1.0,0.0,0.0],"direction":[0.0,1.0,0.0],"weight":0.0}
        ],
        "curve_bindings": [
            {"curve":"glow","target":{"kind":"material_param","param":"emissive_scale","slot":0},"scale":2.0,"bias":0.2},
            {"curve":"glow","target":{"kind":"parameter","name":"curve_out_param"},"scale":1.0,"bias":0.0},
            {"curve":"glow","target":{"kind":"ik_weight","name":"LookArm"},"scale":1.0,"bias":0.0},
            {"curve":"glow","target":{"kind":"morph","name":"Smile"},"scale":0.5,"bias":0.0},
            {"curve":"pruned_curve","target":{"kind":"material_param","param":"should_not_write","slot":0},"scale":1.0,"bias":0.0}
        ],
        "pose_graph": {"nodes":[
            {"id":"m0","position":[0,0],"kind":"machine"},
            {"id":"c_fire","position":[0,1],"kind":"clip","clip":"fire"},
            {"id":"list","position":[1,0],"kind":"blend_list","index":"mode","inputs":["m0","c_fire"],"blend_time":0.2,"curve":"ease_in_out"},
            {"id":"aim","position":[2,0],"kind":"aim_offset","input":"list","x":"aim_x","y":"aim_y","alpha":0.5,"samples":[
                {"x":0.0,"y":0.0,"clip":"move"},
                {"x":1.0,"y":0.0,"clip":"move"},
                {"x":0.0,"y":1.0,"clip":"move"}
            ]},
            {"id":"ik_stage","position":[3,0],"kind":"ik","input":"aim","constraints":["LookArm"]},
            {"id":"tw","position":[4,0],"kind":"twist","input":"ik_stage","rules":[
                {"source":"arm","axis":[1.0,0.0,0.0],"targets":[{"bone":"leg","weight":0.5}]}
            ]},
            {"id":"mod_b","position":[5,0],"kind":"modify_bone","input":"tw","ops":[
                {"bone":"leg","space":"local","mode":"add","translation":[0.0,0.25,0.0],"weight":1.0}
            ]},
            {"id":"spr","position":[6,0],"kind":"spring_bone","input":"mod_b",
             "chains":[{"name":"arm_spring","bones":["hip","arm"],"stiffness":0.5,"damping":0.3,"gravity":[0.0,-9.8,0.0],"max_angle":1.5,"weight":1.0}],
             "colliders":[]},
            {"id":"out","position":[7,0],"kind":"output","input":"spr"}
        ]}
    }))
    .unwrap();
    store.upsert_cooked_owned(
        uid,
        CookedAsset::AnimationGraph(Program::compile(source).unwrap()),
    );

    let base_mat = DynamicMaterial::from_asset(&store, builtin_uids::default_material()).unwrap();
    let mat_handle = base_mat.handle();

    let mut ecs = EcsWorld::new();
    init(&mut ecs);
    ecs.insert_resource(store.clone());
    ecs.insert_resource(CharacterFrame {
        instance: WorldInstanceId(1),
        playing: true,
    });
    ecs.insert_resource(SimulationTime(AnimationClock::STEP));

    let entity = ecs
        .spawn((
            CharacterAnimator::new(uid),
            AnimatedMaterials::from_single(base_mat),
        ))
        .id();

    let mut sched = Schedule::default();
    sched.add_systems((bind_characters, step_characters, apply_curve_bindings).chain());
    sched.run(&mut ecs);

    // 1. Verify zero-weight BlendList branch (`c_fire`) was pruned so `pruned_curve` never writes.
    let outputs = ecs.get::<CurveOutputs>(entity).unwrap();
    assert!(!outputs.material_params.is_empty());
    let (_, mat) = store.get_material(mat_handle).unwrap();
    assert_eq!(
        mat.params.get("should_not_write"),
        None,
        "pruned BlendList branch curve must not leak into DynamicMaterial"
    );
    let emissive = match mat.params.get("emissive_scale") {
        Some(ParamValue::F32(v)) => *v,
        other => panic!("expected F32 emissive_scale, got {other:?}"),
    };
    assert!(
        emissive > 0.9,
        "emissive_scale should be driven by glow curve: {emissive}"
    );
    assert!(outputs.morphs.contains_key("Smile"));

    // 2. Verify ModifyBone shifted leg Y by +0.25 and Gameplay set_bone_override works.
    {
        let mut actor = ecs.get_mut::<RuntimeAnimator>(entity).unwrap();
        assert!((actor.player.locals()[2].translation.y - 0.25).abs() < 1e-4);
        assert!(
            actor.player.ik.aim[0].weight > 0.35,
            "IkWeight curve should drive LookArm"
        );

        actor
            .player
            .set_bone_override(BoneOverride {
                bone: 2,
                space: BoneSpace::Local,
                mode: BoneModifyMode::Add,
                translation: Some(Vec3::new(0., 0.5, 0.)),
                rotation: None,
                scale: None,
                weight: 1.,
            })
            .unwrap();
        actor.player.solve().unwrap();
        assert!((actor.player.locals()[2].translation.y - 0.75).abs() < 1e-4);

        // 3. Verify SpringBone requires history and resets cleanly on reset_pose_history().
        assert!(actor.player.requires_history());
        actor.reset_pose_history();
        actor.player.solve().unwrap();
    }
}
