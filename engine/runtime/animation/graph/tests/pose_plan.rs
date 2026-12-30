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
        (4, PoseOp::Machine),
        (6, PoseOp::Slot { input: 0, slot: 1 }),
        (2, PoseOp::Rest),
        (3, PoseOp::Clip { clip: 2 }),
        (
            8,
            PoseOp::Blend {
                a: 2,
                b: 3,
                alpha: 0.5,
                parameter: None,
                mask: None,
                additive: false,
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
            },
        ),
        (7, PoseOp::Ik { input: 6 }),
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
fn original_pose_instructions_keep_the_v3_json_encoding() {
    let p = Program::compile(with_nodes(nodes())).unwrap();
    let expected = concat!(
        r#"[{"node":4,"op":"Machine"},{"node":6,"op":{"Slot":{"input":0,"slot":0}}},"#,
        r#"{"node":2,"op":"Rest"},{"node":3,"op":{"Clip":{"clip":2}}},"#,
        r#"{"node":8,"op":{"Blend":{"a":2,"b":3,"alpha":0.5,"parameter":null,"mask":null,"additive":false}}},"#,
        r#"{"node":5,"op":{"Blend":{"a":1,"b":4,"alpha":0.5,"parameter":null,"mask":null,"additive":true}}},"#,
        r#"{"node":1,"op":{"Blend":{"a":1,"b":5,"alpha":0.25,"parameter":1,"mask":0,"additive":false}}},"#,
        r#"{"node":7,"op":{"Ik":{"input":6}}},{"node":0,"op":{"Output":{"input":7}}}]"#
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
        |n| n[4]["kind"] = json!("rest"),
        |n| n[2]["kind"] = json!("machine"),
        |n| n[0]["kind"] = json!("ik"),
        |n| n[7]["kind"] = json!("output"),
        |n| n[2] = json!({"id":"rest","position":[0,0],"kind":"ik","input":"move"}),
        |n| n[2] = json!({"id":"rest","position":[0,0],"kind":"slot","slot":"arms","input":"move"}),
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
        Program::compile(chain(128))
            .unwrap()
            .pose_plan
            .unwrap()
            .len(),
        128
    );
    assert!(Program::compile(chain(129)).is_err());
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
