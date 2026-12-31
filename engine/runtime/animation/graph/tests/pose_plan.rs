use super::*;

mod motion;

fn with_nodes(nodes: serde_json::Value) -> GraphSource {
    let mut s = locomotion();
    s.pose_graph = Some(serde_json::from_value(json!({ "nodes": nodes })).unwrap());
    s
}

fn nodes() -> serde_json::Value {
    // Source order deliberately differs from execution order. Both blends
    // consume the same slot, which must be evaluated exactly once.
    json!([
        {"id":"out", "position":[8,0], "kind":"output", "input":"feet"},
        {"id":"mix", "position":[6,0], "kind":"blend", "a":"arms", "b":"layer",
            "alpha":0.25, "parameter":"lateral", "mask":"upper"},
        {"id":"rest", "position":[0,1], "kind":"rest"},
        {"id":"extra", "position":[0,2], "kind":"clip", "clip":"run"},
        {"id":"move", "position":[0,0], "kind":"machine"},
        {"id":"layer", "position":[5,1], "kind":"blend", "a":"arms", "b":"offset", "additive":true},
        {"id":"arms", "position":[3,0], "kind":"slot", "input":"move", "slot":"arms"},
        {"id":"feet", "position":[7,0], "kind":"ik", "input":"mix"},
        {"id":"offset", "position":[2,1], "kind":"blend", "a":"rest", "b":"extra"}
    ])
}

#[test]
fn output_walk_orders_inputs_once_and_preserves_both_index_spaces() {
    let mut src = with_nodes(nodes());
    let mut unused = src.masks[0].clone();
    unused.name = "unused".into();
    src.masks.insert(0, unused);
    src.slots.insert(
        0,
        Slot {
            name: "unused".into(),
            mask: None,
            additive: false,
        },
    );
    let p = Program::compile(src.clone()).unwrap();
    let plan = p.pose_plan.as_ref().unwrap();
    let expected = [
        (4, PoseOp::Machine { machine: 0 }),
        (6, PoseOp::Slot { input: 0, slot: 1 }),
        (2, PoseOp::Rest),
        (
            3,
            PoseOp::Clip {
                clip: 2,
                looping: None,
                sync_to_machine: true,
            },
        ),
        (
            8,
            PoseOp::Blend {
                a: 2,
                b: 3,
                alpha: 0.5,
                parameter: None,
                mask: None,
                additive: false,
                mesh_space: false,
            },
        ),
        (
            5,
            PoseOp::Blend {
                a: 1,
                b: 4,
                alpha: 0.5,
                parameter: None,
                mask: None,
                additive: true,
                mesh_space: false,
            },
        ),
        (
            1,
            PoseOp::Blend {
                a: 1,
                b: 5,
                alpha: 0.25,
                parameter: Some(1),
                mask: Some(1),
                additive: false,
                mesh_space: false,
            },
        ),
        (
            7,
            PoseOp::Ik {
                input: 6,
                constraints: Vec::new(),
            },
        ),
        (0, PoseOp::Output { input: 7 }),
    ];
    assert_eq!(plan.len(), expected.len());
    for (instruction, (node, op)) in plan.iter().zip(expected) {
        assert_eq!(*instruction, PoseInstruction { node, op });
    }
    let bytes = serde_json::to_vec(&p).unwrap();
    assert_eq!(serde_json::from_slice::<Program>(&bytes).unwrap(), p);
    src.pose_graph.as_mut().unwrap().nodes.reverse();
    let reversed = Program::compile(src).unwrap().pose_plan.unwrap();
    for (a, b) in plan.iter().zip(&reversed) {
        assert_eq!(a.op, b.op);
        assert_eq!(a.node + b.node, plan.len() - 1);
    }
}

#[test]
fn pose_instructions_keep_deterministic_v2_json_encoding() {
    let p = Program::compile(with_nodes(nodes())).unwrap();
    let expected = concat!(
        r#"[{"node":4,"op":{"Machine":{"machine":0}}},{"node":6,"op":{"Slot":{"input":0,"slot":0}}},"#,
        r#"{"node":2,"op":"Rest"},{"node":3,"op":{"Clip":{"clip":2,"looping":null,"sync_to_machine":true}}},"#,
        r#"{"node":8,"op":{"Blend":{"a":2,"b":3,"alpha":0.5,"parameter":null,"mask":null,"additive":false,"mesh_space":false}}},"#,
        r#"{"node":5,"op":{"Blend":{"a":1,"b":4,"alpha":0.5,"parameter":null,"mask":null,"additive":true,"mesh_space":false}}},"#,
        r#"{"node":1,"op":{"Blend":{"a":1,"b":5,"alpha":0.25,"parameter":1,"mask":0,"additive":false,"mesh_space":false}}},"#,
        r#"{"node":7,"op":{"Ik":{"input":6,"constraints":[]}}},{"node":0,"op":{"Output":{"input":7}}}]"#
    );
    assert_eq!(serde_json::to_string(&p.pose_plan).unwrap(), expected);
}

#[test]
fn legacy_program_omits_the_plan_and_explicit_graph_can_skip_slots_and_ik() {
    let legacy = Program::compile(locomotion()).unwrap();
    let wire = serde_json::to_value(&legacy).unwrap();
    assert!(legacy.pose_plan.is_none() && wire.get("pose_plan").is_none());
    assert_eq!(serde_json::from_value::<Program>(wire).unwrap(), legacy);

    let src = with_nodes(json!([
        {"id":"base","position":[0,0],"kind":"machine"},
        {"id":"result","position":[0,0],"kind":"output","input":"base"}
    ]));
    let p = Program::compile(src).unwrap();
    assert_eq!(p.pose_plan.unwrap().len(), 2);
}

#[test]
fn allows_non_singleton_machines_ik_slots_and_machineless_graphs() {
    let mut src = with_nodes(json!([
        {"id":"rest","position":[0,0],"kind":"rest"},
        {"id":"out","position":[1,0],"kind":"output","input":"rest"}
    ]));
    assert_eq!(
        Program::compile(src.clone())
            .unwrap()
            .pose_plan
            .unwrap()
            .len(),
        2
    );

    src.machines = serde_json::from_value(json!([
        {
            "name": "upper",
            "initial": "Aim",
            "states": [{"name":"Aim","pose":{"kind":"clip","clip":"idle"}}],
            "transitions": []
        }
    ]))
    .unwrap();
    src.ik = serde_json::from_value(json!([
        {"kind":"aim","name":"look","bone":"Root/Spine","axis":[0,0,1],"direction":[0,0,1]},
        {"kind":"aim","name":"head","bone":"Root/Spine/Head","axis":[0,0,1],"direction":[0,0,1]}
    ]))
    .unwrap();
    src.pose_graph = Some(
        serde_json::from_value(json!({
            "nodes": [
                {"id":"m0","position":[0,0],"kind":"machine"},
                {"id":"m1","position":[0,1],"kind":"machine","machine":"upper"},
                {"id":"s0","position":[1,0],"kind":"slot","input":"m0","slot":"arms"},
                {"id":"s1","position":[1,1],"kind":"slot","input":"m1","slot":"arms"},
                {"id":"mix","position":[2,0],"kind":"blend","a":"s0","b":"s1","alpha":0.5,"mask":"upper"},
                {"id":"ik0","position":[3,0],"kind":"ik","input":"mix","constraints":["look"]},
                {"id":"ik1","position":[4,0],"kind":"ik","input":"ik0","constraints":["head"]},
                {"id":"out","position":[5,0],"kind":"output","input":"ik1"}
            ]
        }))
        .unwrap(),
    );
    let plan = Program::compile(src).unwrap().pose_plan.unwrap();
    assert_eq!(plan[0].op, PoseOp::Machine { machine: 0 });
    assert_eq!(plan[2].op, PoseOp::Machine { machine: 1 });
    assert_eq!(
        plan[5].op,
        PoseOp::Ik {
            input: 4,
            constraints: vec![0]
        }
    );
    assert_eq!(
        plan[6].op,
        PoseOp::Ik {
            input: 5,
            constraints: vec![1]
        }
    );
}

#[test]
fn rejects_invalid_topology_cardinality_and_typed_references() {
    let invalid: &[fn(&mut serde_json::Value)] = &[
        |n| n[4]["id"] = json!(" "),
        |n| n[3]["id"] = json!("rest"),
        |n| n[0]["input"] = json!(""),
        |n| n[1]["b"] = json!("unknown"),
        |n| n[7]["input"] = json!("feet"),
        |n| n[6]["input"] = json!("mix"),
        |n| n[6]["input"] = json!("out"),
        |n| n[0]["input"] = json!("move"),
        |n| n[0]["kind"] = json!("ik"),
        |n| n[7]["kind"] = json!("output"),
        |n| n[4]["machine"] = json!("missing"),
        |n| n[3]["clip"] = json!("missing"),
        |n| n[6]["slot"] = json!("missing"),
        |n| n[1]["mask"] = json!("missing"),
        |n| n[1]["parameter"] = json!("missing"),
        |n| n[1]["parameter"] = json!("grounded"),
        |n| n[1]["parameter"] = json!("jump"),
        |n| n[1]["parameter"] = json!("stance"),
        |n| n[1]["alpha"] = json!(-0.001),
        |n| n[1]["alpha"] = json!(1.001),
    ];
    for (i, change) in invalid.iter().enumerate() {
        let mut graph = nodes();
        change(&mut graph);
        assert!(
            Program::compile(with_nodes(graph)).is_err(),
            "invalid graph case {i}"
        );
    }
    assert!(Program::compile(with_nodes(json!([]))).is_err());
    let mut graph = nodes();
    graph[4].as_object_mut().unwrap().remove("id");
    assert!(serde_json::from_value::<PoseGraph>(json!({"nodes":graph})).is_err());
}

#[test]
fn finite_layout_and_blend_constants_are_required_even_with_a_parameter() {
    let mut src = with_nodes(nodes());
    src.pose_graph.as_mut().unwrap().nodes[0].position[0] = f32::INFINITY;
    assert!(Program::compile(src).is_err());
    let mut src = with_nodes(nodes());
    let PoseNodeKind::Blend { alpha, .. } = &mut src.pose_graph.as_mut().unwrap().nodes[1].kind
    else {
        unreachable!()
    };
    *alpha = f32::NAN;
    assert!(Program::compile(src).is_err());
}

#[test]
fn accepts_the_full_node_budget_and_rejects_one_more() {
    let chain = |count: usize| {
        let mut v = vec![json!({"id":"0","position":[0,0],"kind":"machine"})];
        for i in 1..count - 1 {
            v.push(json!({"id":i.to_string(),"position":[0,0],"kind":"blend",
                "a":(i-1).to_string(),"b":"0","alpha":if i%2==0 {1} else {0}}));
        }
        v.push(json!({"id":"end","position":[0,0],"kind":"output","input":(count-2).to_string()}));
        with_nodes(serde_json::Value::Array(v))
    };
    assert_eq!(
        Program::compile(chain(512))
            .unwrap()
            .pose_plan
            .unwrap()
            .len(),
        512
    );
    assert!(Program::compile(chain(513)).is_err());
}

#[test]
fn v2_pose_nodes_compile_cached_pose_blend_list_subgraph_aim_offset_and_constraints() {
    let sub_uid = AssetUid([42; 16]);
    let mut src = locomotion();
    src.ik = serde_json::from_value(json!([
        {"kind":"aim","name":"look","bone":"Root/Spine","axis":[0,0,1],"direction":[0,0,1]}
    ]))
    .unwrap();
    let v2_nodes = json!([
        {"id":"m0","position":[0,0],"kind":"machine"},
        {"id":"cache_loco","position":[1,0],"kind":"cached_pose","name":"loco","input":"m0"},
        {"id":"use_a","position":[2,0],"kind":"use_cached_pose","name":"loco"},
        {"id":"use_b","position":[2,1],"kind":"use_cached_pose","name":"loco"},
        {"id":"clip_ind","position":[2,2],"kind":"clip","clip":"walk","looping":false,"sync_to_machine":false},
        {"id":"sub","position":[3,0],"kind":"sub_graph","graph":sub_uid,"input":"use_a",
         "parameters":[{"target":"child_speed","source":"speed"}]},
        {"id":"list","position":[4,0],"kind":"blend_list","index":"stance","inputs":["sub","use_b","clip_ind"],
         "blend_time":0.15,"curve":"ease_in_out"},
        {"id":"aim","position":[5,0],"kind":"aim_offset","input":"list","x":"speed","y":"lateral",
         "samples":[
             {"x":0,"y":0,"clip":"idle"},
             {"x":1,"y":0,"clip":"walk"},
             {"x":0,"y":1,"clip":"run"}
         ],
         "alpha":0.8,"alpha_parameter":"lateral","mask":"upper"},
        {"id":"mesh_add","position":[6,0],"kind":"blend","a":"aim","b":"clip_ind","alpha":0.5,"additive":true,"mesh_space":true},
        {"id":"fabrik","position":[7,0],"kind":"fabrik","input":"mesh_add","chains":[
            {"name":"tail","bones":["Root","Tail1","Tail2"],"target":[0,1,2],"max_iterations":8,"tolerance":0.002,"weight":1.0,
             "limits":[
                 {"bone":"Tail1","kind":"cone","axis":[0,0,1],"max_angle":1.0},
                 {"bone":"Tail2","kind":"hinge","axis":[1,0,0],"min_angle":-0.5,"max_angle":0.5}
             ]}
        ]},
        {"id":"twist","position":[8,0],"kind":"twist","input":"fabrik","rules":[
            {"source":"Hand","axis":[0,1,0],"targets":[{"bone":"ForearmTwist","weight":0.5}]}
        ]},
        {"id":"mod_bone","position":[9,0],"kind":"modify_bone","input":"twist","ops":[
            {"bone":"Root/Spine","space":"model","mode":"add","translation":[0,0.1,0],"rotation":[0,0,0,1],"scale":[1,1,1],"weight":0.75}
        ]},
        {"id":"spring","position":[10,0],"kind":"spring_bone","input":"mod_bone","chains":[
            {"name":"cape","bones":["Neck","Cape1","Cape2"],"stiffness":0.4,"damping":0.3,"gravity":[0,-9.8,0],"wind":[1,0,0],"max_angle":1.2,"radius":0.05,"weight":1.0}
        ],"colliders":[
            {"bone":"Root/Spine","offset":[0,0,0],"end_offset":[0,0.4,0],"radius":0.2}
        ]},
        {"id":"ik","position":[11,0],"kind":"ik","input":"spring","constraints":["look"]},
        {"id":"out","position":[12,0],"kind":"output","input":"ik"}
    ]);
    src.pose_graph = Some(serde_json::from_value(json!({"nodes": v2_nodes})).unwrap());
    let p = Program::compile(src.clone()).unwrap();
    let plan = p.pose_plan.as_ref().unwrap();
    // 15 authored nodes minus 2 UseCachedPose aliases = 13 emitted instructions.
    assert_eq!(plan.len(), 13);
    // Both SubGraph and BlendList point directly at CachedPose instruction 1!
    assert_eq!(plan[1].op, PoseOp::CachedPose { input: 0 });
    assert_eq!(
        plan[2].op,
        PoseOp::SubGraph {
            graph: sub_uid,
            input: Some(1),
            parameters: vec![("child_speed".into(), 0)],
        }
    );
    assert_eq!(
        plan[3].op,
        PoseOp::Clip {
            clip: 1,
            looping: Some(false),
            sync_to_machine: false,
        }
    );
    assert_eq!(
        plan[4].op,
        PoseOp::BlendList {
            index: 4,
            inputs: vec![2, 1, 3],
            blend_time: 0.15,
            curve: TransitionCurve::EaseInOut,
        }
    );
    match &plan[5].op {
        PoseOp::AimOffset {
            input,
            x,
            y,
            pose,
            alpha,
            alpha_parameter,
            mask,
        } => {
            assert_eq!(
                (*input, *x, *y, *alpha, *alpha_parameter, *mask),
                (4, 0, 1, 0.8, Some(1), Some(0))
            );
            let mut m = Machine::new(&p);
            m.set(&p, "speed", Value::Float(0.25)).unwrap();
            m.set(&p, "lateral", Value::Float(0.25)).unwrap();
            let weights = pose.sample_weights(m.values());
            assert_eq!(weights.len(), 3);
            close(weights.iter().map(|(_, w)| f64::from(*w)).sum(), 1.0);
        }
        other => panic!("expected AimOffset, got {other:?}"),
    }
    assert!(matches!(
        plan[6].op,
        PoseOp::Blend {
            additive: true,
            mesh_space: true,
            ..
        }
    ));
    assert_eq!(plan[7].op, PoseOp::Fabrik { input: 6 });
    assert_eq!(plan[8].op, PoseOp::Twist { input: 7 });
    assert_eq!(plan[9].op, PoseOp::ModifyBone { input: 8 });
    assert_eq!(plan[10].op, PoseOp::SpringBone { input: 9 });
    assert_eq!(
        plan[11].op,
        PoseOp::Ik {
            input: 10,
            constraints: vec![0]
        }
    );
    assert_eq!(plan[12].op, PoseOp::Output { input: 11 });

    // Roundtrip the full V2 Program through serde_json.
    let bytes = serde_json::to_vec(&p).unwrap();
    assert_eq!(serde_json::from_slice::<Program>(&bytes).unwrap(), p);

    // Verify invalid V2 node configurations are rejected.
    let invalid: &[fn(&mut serde_json::Value)] = &[
        // CachedPose: empty name, missing target, self-cycle.
        |n| n[1]["name"] = json!(" "),
        |n| n[2]["name"] = json!("missing_cache"),
        |n| n[1]["input"] = json!("use_a"),
        // SubGraph: nil UID, self UID, empty target param, unknown source param.
        |n| n[5]["graph"] = json!(AssetUid::NIL),
        |n| n[5]["graph"] = json!(AssetUid([1; 16])),
        |n| n[5]["parameters"][0]["target"] = json!(" "),
        |n| n[5]["parameters"][0]["source"] = json!("missing"),
        // BlendList: float parameter, empty inputs, negative blend_time.
        |n| n[6]["index"] = json!("speed"),
        |n| n[6]["inputs"] = json!([]),
        |n| n[6]["blend_time"] = json!(-0.1),
        // AimOffset: collinear samples, out-of-range alpha.
        |n| n[7]["samples"] = json!([{"x":0,"y":0,"clip":"idle"},{"x":1,"y":1,"clip":"walk"},{"x":2,"y":2,"clip":"run"}]),
        |n| n[7]["alpha"] = json!(1.5),
        // Fabrik: empty chains, <2 bones, zero iterations, non-positive tolerance, out-of-chain limit, zero cone axis.
        |n| n[9]["chains"] = json!([]),
        |n| n[9]["chains"][0]["bones"] = json!(["Root"]),
        |n| n[9]["chains"][0]["max_iterations"] = json!(0),
        |n| n[9]["chains"][0]["tolerance"] = json!(0.0),
        |n| n[9]["chains"][0]["limits"][0]["bone"] = json!("Other"),
        |n| n[9]["chains"][0]["limits"][0]["axis"] = json!([0, 0, 0]),
        |n| n[9]["chains"][0]["limits"][1]["min_angle"] = json!(1.0),
        // Twist: empty rules, zero axis, empty targets.
        |n| n[10]["rules"] = json!([]),
        |n| n[10]["rules"][0]["axis"] = json!([0, 0, 0]),
        |n| n[10]["rules"][0]["targets"] = json!([]),
        // ModifyBone: empty ops, invalid weight, zero rotation quaternion.
        |n| n[11]["ops"] = json!([]),
        |n| n[11]["ops"][0]["weight"] = json!(1.2),
        |n| n[11]["ops"][0]["rotation"] = json!([0, 0, 0, 0]),
        // SpringBone: empty chains, <2 bones, stiffness > 1, max_angle == 0, negative radius, collider radius <= 0.
        |n| n[12]["chains"] = json!([]),
        |n| n[12]["chains"][0]["bones"] = json!(["Neck"]),
        |n| n[12]["chains"][0]["stiffness"] = json!(1.5),
        |n| n[12]["chains"][0]["max_angle"] = json!(0.0),
        |n| n[12]["chains"][0]["radius"] = json!(-0.1),
        |n| n[12]["colliders"][0]["radius"] = json!(0.0),
        // Ik: unknown constraint, duplicate constraint.
        |n| n[13]["constraints"] = json!(["ghost"]),
        |n| n[13]["constraints"] = json!(["look", "look"]),
    ];
    for (case, mutate) in invalid.iter().enumerate() {
        let mut nodes_case = v2_nodes.clone();
        mutate(&mut nodes_case);
        let mut bad = src.clone();
        bad.pose_graph = Some(serde_json::from_value(json!({"nodes": nodes_case})).unwrap());
        assert!(
            Program::compile(bad).is_err(),
            "invalid V2 pose node case {case} compiled"
        );
    }
}

#[test]
fn pose_inputs_use_live_float_and_leader_phase_instead_of_exit_progress() {
    let mut src = single(json!({"kind":"clip","clip":"walk"}));
    let p = Program::compile(src.clone()).unwrap();
    let mut m = Machine::new(&p);
    m.set(&p, "lateral", Value::Float(1.75)).unwrap();
    assert_eq!(m.pose_float(1), 1.75);
    m.step(&p, 2.25, &mut vec![]).unwrap();
    assert_eq!(m.leader_phase(&p), 0.25);
    src.clips[1].speed = -1.;
    let p = Program::compile(src.clone()).unwrap();
    let mut m = Machine::new(&p);
    assert_eq!(m.leader_phase(&p), 1.);
    m.step(&p, 1.25, &mut vec![]).unwrap();
    assert_eq!(m.leader_phase(&p), 0.75);
    src.clips[1].looping = false;
    let p = Program::compile(src).unwrap();
    let mut m = Machine::new(&p);
    m.step(&p, 1.25, &mut vec![]).unwrap();
    assert_eq!(m.leader_phase(&p), 0.);
}
