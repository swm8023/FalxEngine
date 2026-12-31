use super::*;
use std::f32::consts::PI;

fn motion_nodes() -> serde_json::Value {
    let legs = json!([
        {"thigh":"LeftThigh","shin":"LeftShin","ankle":"LeftAnkle","pole":[-1,0,1],"sole_height":0.1},
        {"thigh":"RightThigh","shin":"RightShin","ankle":"RightAnkle","pole":[1,0,1],"sole_height":0.1}
    ]);
    json!([
        {"id":"out","position":[5,0],"kind":"output","input":"feet"},
        {"id":"walk","position":[3,0],"kind":"gait","input":"smooth",
         "pelvis":"Root/Hips","spine":"Spine","legs":legs,"stride":1,"yaw":0,
         "stride_parameter":"lateral","yaw_parameter":"speed"},
        {"id":"base","position":[0,0],"kind":"machine"},
        {"id":"smooth","position":[2,0],"kind":"inertial","input":"upper","duration":0.2},
        {"id":"feet","position":[4,0],"kind":"ground","input":"walk",
         "pelvis":"Root/Hips","legs":legs,"plant":0.05,"release":0.1,"max_distance":0.4,"max_pelvis":0.2},
        {"id":"upper","position":[1,0],"kind":"slot","input":"base","slot":"arms"}
    ])
}

#[test]
fn motion_instructions_use_plan_inputs_and_source_config_indices() {
    let p = Program::compile(with_nodes(motion_nodes())).unwrap();
    let plan = p.pose_plan.as_deref().unwrap();
    let expected = [
        (2, PoseOp::Machine { machine: 0 }),
        (5, PoseOp::Slot { input: 0, slot: 0 }),
        (3, PoseOp::Inertial { input: 1 }),
        (
            1,
            PoseOp::Gait {
                input: 2,
                stride_parameter: Some(1),
                yaw_parameter: Some(0),
            },
        ),
        (4, PoseOp::Ground { input: 3 }),
        (0, PoseOp::Output { input: 4 }),
    ];
    assert_eq!(plan.len(), expected.len());
    for (actual, (node, op)) in plan.iter().zip(expected) {
        assert_eq!(*actual, PoseInstruction { node, op });
    }
    let encoded = serde_json::to_vec(&p).unwrap();
    assert_eq!(serde_json::from_slice::<Program>(&encoded).unwrap(), p);
    let mut m = Machine::new(&p);
    assert_eq!(m.state_index(), 0);
    m.set(&p, "speed", Value::Float(1.5)).unwrap();
    m.step(&p, 0.0625, &mut vec![]).unwrap();
    // Report the incoming leaf during a fade, including when speed changes
    // the clip leader within that same state.
    assert_eq!(m.state_index(), 1);
    m.set(&p, "speed", Value::Float(4.5)).unwrap();
    m.step(&p, 0.0625, &mut vec![]).unwrap();
    assert_eq!(m.state_index(), 1);
}

#[test]
fn motion_bounds_allow_one_leg_and_unparameterized_gait() {
    for (duration, stride, yaw, offset) in [(0.01, 0.25, -PI, 0.), (1., 2., PI, 0.4)] {
        let mut n = motion_nodes();
        n[3]["duration"] = json!(duration);
        n[1]["stride"] = json!(stride);
        n[1]["yaw"] = json!(yaw);
        n[1].as_object_mut().unwrap().remove("stride_parameter");
        n[1].as_object_mut().unwrap().remove("yaw_parameter");
        n[4]["plant"] = json!(0.);
        n[4]["release"] = json!(0.4);
        n[4]["max_pelvis"] = json!(offset);
        for i in [1usize, 4] {
            n[i]["legs"].as_array_mut().unwrap().truncate(1);
            n[i]["legs"][0]["sole_height"] = json!(0.);
        }
        let p = Program::compile(with_nodes(n)).unwrap();
        assert_eq!(
            p.pose_plan.unwrap()[3].op,
            PoseOp::Gait {
                input: 2,
                stride_parameter: None,
                yaw_parameter: None
            }
        );
    }
}

#[test]
fn allows_multiple_motion_stages_and_rejects_missing_inputs_and_cycles() {
    for index in [1usize, 3, 4] {
        let mut n = motion_nodes();
        let mut copy = n[index].clone();
        copy["input"] = json!("feet");
        copy["id"] = json!("second_stage");
        n[0]["input"] = json!("second_stage");
        n.as_array_mut().unwrap().push(copy);
        assert_eq!(
            Program::compile(with_nodes(n))
                .unwrap()
                .pose_plan
                .unwrap()
                .len(),
            7
        );

        for input in ["", "missing", "feet"] {
            let mut n = motion_nodes();
            n[index]["input"] = json!(input);
            assert!(Program::compile(with_nodes(n)).is_err());
        }
    }
}

#[test]
fn motion_stages_reject_bad_ranges_parameters_and_bones() {
    for (index, field, value) in [
        (3usize, "duration", json!(0.009)),
        (3, "duration", json!(1.01)),
        (1, "stride", json!(0.249)),
        (1, "stride", json!(2.1)),
        (1, "yaw", json!(-3.15)),
        (1, "yaw", json!(3.15)),
        (1, "spine", json!(" ")),
        (1, "spine", json!("Root/Hips")),
        (1, "spine", json!("LeftThigh")),
        (4, "plant", json!(-0.01)),
        (4, "plant", json!(0.1)),
        (4, "release", json!(0.04)),
        (4, "release", json!(0.41)),
        (4, "max_distance", json!(0.09)),
        (4, "max_pelvis", json!(-0.01)),
        (4, "max_pelvis", json!(0.41)),
        (5, "slot", json!("ghost")),
    ] {
        let mut n = motion_nodes();
        n[index][field] = value;
        assert!(Program::compile(with_nodes(n)).is_err(), "{index} {field}");
    }
    for field in ["stride_parameter", "yaw_parameter"] {
        for name in ["", "missing", "grounded", "jump", "stance"] {
            let mut n = motion_nodes();
            n[1][field] = json!(name);
            let error = Program::compile(with_nodes(n)).unwrap_err().to_string();
            assert!(error.contains("walk"), "{error}");
        }
    }
    let invalid: &[fn(&mut serde_json::Value)] = &[
        |v| v["pelvis"] = json!(""),
        |v| v["legs"] = json!([]),
        |v| {
            let legs = v["legs"].as_array_mut().unwrap();
            for extra in 2..9 {
                legs.push(json!({
                    "thigh": format!("Thigh{extra}"),
                    "shin": format!("Shin{extra}"),
                    "ankle": format!("Ankle{extra}"),
                    "pole": [0, 0, 1],
                    "sole_height": 0.05
                }));
            }
        },
        |v| v["legs"][0]["ankle"] = json!(" "),
        |v| v["legs"][0]["shin"] = json!("Root//Shin"),
        |v| v["legs"][0]["thigh"] = json!("Root/Hips"),
        |v| v["legs"][0]["shin"] = json!("LeftThigh"),
        |v| v["legs"][1]["ankle"] = json!("LeftShin"),
        |v| v["legs"][0]["sole_height"] = json!(-0.01),
    ];
    for index in [1usize, 4] {
        for (case, mutate) in invalid.iter().enumerate() {
            let mut n = motion_nodes();
            mutate(&mut n[index]);
            assert!(
                Program::compile(with_nodes(n)).is_err(),
                "node {index}, leg case {case}"
            );
        }
    }
}

#[test]
fn multi_leg_quadruped_octopod_and_multi_spine_gait_validate_cleanly() {
    for leg_count in [4usize, 8] {
        let mut n = motion_nodes();
        let legs: Vec<_> = (0..leg_count)
            .map(|i| {
                json!({
                    "thigh": format!("Thigh{i}"),
                    "shin": format!("Shin{i}"),
                    "ankle": format!("Ankle{i}"),
                    "pole": [0, 0, 1],
                    "sole_height": 0.05
                })
            })
            .collect();
        n[1]["legs"] = json!(legs);
        n[4]["legs"] = json!(legs);
        n[1]["spine"] = json!("");
        n[1]["spines"] = json!([
            {"bone": "Spine1", "weight": 0.4},
            {"bone": "Spine2", "weight": 0.6}
        ]);
        assert!(Program::compile(with_nodes(n)).is_ok());
    }

    // Invalid spines cases.
    let bad_spines = [
        json!([]),
        json!([{"bone": "Spine1", "weight": 0.0}]),
        json!([{"bone": "Spine1", "weight": -0.5}, {"bone": "Spine2", "weight": 1.0}]),
        json!([{"bone": "Spine1", "weight": 0.5}, {"bone": "Spine1", "weight": 0.5}]),
        json!([{"bone": "Root/Hips", "weight": 1.0}]),
    ];
    for (case, spines) in bad_spines.into_iter().enumerate() {
        let mut n = motion_nodes();
        n[1]["spine"] = json!("");
        n[1]["spines"] = spines;
        assert!(
            Program::compile(with_nodes(n)).is_err(),
            "bad spines case {case}"
        );
    }
}

#[test]
fn in_memory_motion_graph_rejects_non_finite_scalars_and_poles() {
    let src = with_nodes(motion_nodes());
    for (index, count) in [(3usize, 1), (1, 4), (4, 6)] {
        for field in 0..count {
            for invalid in [f32::INFINITY, f32::NAN] {
                let mut bad = src.clone();
                let value = match &mut bad.pose_graph.as_mut().unwrap().nodes[index].kind {
                    PoseNodeKind::Inertial { duration, .. } => duration,
                    PoseNodeKind::Gait {
                        stride, yaw, legs, ..
                    } => match field {
                        0 => stride,
                        1 => yaw,
                        2 => &mut legs[0].sole_height,
                        _ => &mut legs[1].pole[0],
                    },
                    PoseNodeKind::Ground {
                        plant,
                        release,
                        max_distance,
                        max_pelvis,
                        legs,
                        ..
                    } => match field {
                        0 => plant,
                        1 => release,
                        2 => max_distance,
                        3 => max_pelvis,
                        4 => &mut legs[1].sole_height,
                        _ => &mut legs[0].pole[2],
                    },
                    _ => unreachable!(),
                };
                *value = invalid;
                assert!(
                    Program::compile(bad).is_err(),
                    "node {index}, field {field}"
                );
            }
        }
    }
}
