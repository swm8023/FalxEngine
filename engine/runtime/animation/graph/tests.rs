use super::*;
use crate::fileloader::uid::AssetUid;
use serde_json::json;

mod directions;
mod hierarchy;
mod pose_plan;

fn locomotion() -> GraphSource {
    let asset = AssetUid([2; 16]);
    serde_json::from_value(json!({
        "uid": AssetUid([1; 16]),
        "parameters": [
            {"name":"speed", "default":{"float":0}},
            {"name":"lateral", "default":{"float":0}},
            {"name":"grounded", "default":{"bool":true}},
            {"name":"jump", "default":{"trigger":false}},
            {"name":"stance", "default":{"int":0}}
        ],
        "clips": [
            {"name":"idle", "asset":asset, "end":1},
            {"name":"walk", "asset":asset, "start":2, "end":3,
             "markers":[{"name":"L","time":0.1},{"name":"R","time":0.6}]},
            {"name":"run", "asset":asset, "start":4, "end":4.6,
             "markers":[{"name":"L","time":0.04},{"name":"R","time":0.34}]},
            {"name":"jump", "asset":asset, "end":0.5, "looping":false},
            {"name":"fall", "asset":asset, "end":0.5},
            {"name":"land", "asset":asset, "end":0.25, "looping":false}
        ],
        "initial":"Idle",
        "states": [
            {"name":"Idle","pose":{"kind":"clip","clip":"idle"}},
            {"name":"Move","pose":{"kind":"blend1d","x":"speed","samples":[
                {"x":4.5,"clip":"run"},{"x":1.5,"clip":"walk"}
            ]}},
            {"name":"Jump","pose":{"kind":"clip","clip":"jump"}},
            {"name":"Fall","pose":{"kind":"clip","clip":"fall"}},
            {"name":"Land","pose":{"kind":"clip","clip":"land"}}
        ],
        "transitions": [
            {"from":"Idle","to":"Jump","conditions":[
                {"parameter":"jump","op":"eq","value":{"trigger":true}},
                {"parameter":"grounded","op":"eq","value":{"bool":true}}
            ]},
            {"from":"Idle","to":"Move","duration":0.25,"conditions":[
                {"parameter":"speed","op":"ge","value":{"float":1}}
            ]},
            {"from":"Move","to":"Idle","duration":0.125,"conditions":[
                {"parameter":"speed","op":"lt","value":{"float":1}}
            ]},
            {"from":"Move","to":"Jump","conditions":[
                {"parameter":"jump","op":"eq","value":{"trigger":true}}
            ]},
            {"from":"Jump","to":"Fall","exit_phase":0.5,"conditions":[
                {"parameter":"grounded","op":"eq","value":{"bool":false}}
            ]},
            {"from":"Fall","to":"Land","conditions":[
                {"parameter":"grounded","op":"eq","value":{"bool":true}}
            ]},
            {"from":"Land","to":"Idle","exit_phase":1}
        ],
        "masks":[{"name":"upper","branches":[{"bone":"Root/Spine","weight":0.5}]}],
        "slots":[{"name":"arms","mask":"upper","additive":true}],
        "sockets":[{"name":"muzzle","bone":"Root/Spine/Hand"}]
    }))
    .unwrap()
}

fn single(pose: serde_json::Value) -> GraphSource {
    let mut source = locomotion();
    source.states.truncate(1);
    source.states[0].pose = serde_json::from_value(pose).unwrap();
    source.transitions.clear();
    source
}

fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
}

fn sample(samples: &[Sample], clip: usize) -> Sample {
    *samples.iter().find(|s| s.clip == clip).unwrap()
}

#[test]
fn cooked_plan_roundtrips_and_instances_keep_independent_typed_parameters() {
    let program = Program::compile(locomotion()).unwrap();
    let encoded = serde_json::to_vec(&program).unwrap();
    let p: Program = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(p, program);
    let mut a = Machine::new(&p);
    let mut b = Machine::new(&p);
    assert!(a.set(&p, "missing", Value::Bool(true)).is_err());
    assert!(a.set(&p, "speed", Value::Int(1)).is_err());
    assert!(a.set(&p, "jump", Value::Bool(true)).is_err());
    assert!(a.set(&p, "speed", Value::Float(f32::NAN)).is_err());
    a.set(&p, "speed", Value::Float(2.25)).unwrap();

    let mut samples = vec![];
    let travel = a.step(&p, 0.125, &mut samples).unwrap().unwrap();
    assert_eq!(a.snapshot(&p)["state"], "Move");
    assert_eq!(a.snapshot(&p)["transition"]["progress"], 0.5);
    assert_eq!(a.snapshot(&p)["leader"], "walk");
    assert!(travel.entered && travel.clip == 1);
    assert_eq!((travel.from, travel.to), (0., 0.125));
    assert_eq!(sample(&samples, 0).weight, 0.5);
    assert_eq!(sample(&samples, 1).weight, 0.375);
    assert_eq!(sample(&samples, 2).weight, 0.125);
    assert!(samples.iter().all(|s| s.slot.is_none()));
    samples.clear();
    a.step(&p, 0.125, &mut samples).unwrap();
    assert!(a.snapshot(&p)["transition"].is_null());
    assert_eq!(samples.len(), 2);
    assert_eq!(sample(&samples, 1).weight, 0.75);
    assert_eq!(sample(&samples, 2).weight, 0.25);

    // The second machine appends to the supplied buffer without touching earlier samples.
    b.step(&p, 0.25, &mut samples).unwrap();
    assert_eq!(samples.len(), 3);
    assert_eq!(samples[2].weight, 1.);
    assert_eq!(b.snapshot(&p)["state"], "Idle");
    assert_eq!(b.snapshot(&p)["path"], json!(["Idle"]));
    assert_eq!(b.snapshot(&p)["triangles"], json!([]));
    assert_eq!(b.snapshot(&p)["parameters"]["speed"]["float"], 0.);
}

#[test]
fn transition_order_trigger_consumption_and_exit_gates_drive_jump_fall_and_land() {
    let p = Program::compile(locomotion()).unwrap();
    let mut m = Machine::new(&p);
    m.set(&p, "grounded", Value::Bool(false)).unwrap();
    m.set(&p, "jump", Value::Trigger(true)).unwrap();
    assert!(m.step(&p, 0., &mut vec![]).unwrap().is_none());
    m.step(&p, 0.125, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Idle");
    assert_eq!(m.snapshot(&p)["parameters"]["jump"]["trigger"], true);
    m.set(&p, "grounded", Value::Bool(true)).unwrap();
    m.set(&p, "speed", Value::Float(4.)).unwrap();
    m.step(&p, 0.125, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Jump");
    assert_eq!(m.snapshot(&p)["parameters"]["jump"]["trigger"], false);
    m.set(&p, "speed", Value::Float(0.)).unwrap();
    m.set(&p, "grounded", Value::Bool(false)).unwrap();
    m.step(&p, 0.125, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Jump");
    m.step(&p, 0.125, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Fall");
    m.set(&p, "grounded", Value::Bool(true)).unwrap();
    m.step(&p, 0.25, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Land");
    m.step(&p, 0.125, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Idle");
}

#[test]
fn marker_interpolation_keeps_unwrapped_time_when_leadership_changes() {
    let p = Program::compile(locomotion()).unwrap();
    let mut m = Machine::new(&p);
    let mut samples = vec![];
    m.set(&p, "speed", Value::Float(2.25)).unwrap();
    let walk = m.step(&p, 2.35, &mut samples).unwrap().unwrap();
    assert_eq!(walk.clip, 1);
    close(walk.to, 2.35);
    close(sample(&samples, 1).time.into(), 2.35);
    close(sample(&samples, 2).time.into(), 4.19);
    samples.clear();
    m.set(&p, "speed", Value::Float(4.5)).unwrap();
    let run = m.step(&p, 0.05, &mut samples).unwrap().unwrap();
    assert_eq!(run.clip, 2);
    assert!(!run.entered);
    close(run.from, 1.39);
    close(run.to, 1.44);
    close(samples[0].time.into(), 4.24);
    close(m.leader_phase(&p).into(), 0.4);
    assert_eq!(samples.len(), 1);
}

#[test]
fn blend_plane_uses_barycentric_weights_and_projects_to_hull() {
    let p = Program::compile(single(json!({
        "kind":"blend2d","x":"speed","y":"lateral","samples":[
            {"x":1,"y":0,"clip":"walk"},
            {"x":0,"y":1,"clip":"run"},
            {"x":0,"y":0,"clip":"idle"}
        ]
    })))
    .unwrap();
    let mut m = Machine::new(&p);
    let mut samples = vec![];
    m.set(&p, "speed", Value::Float(0.25)).unwrap();
    m.set(&p, "lateral", Value::Float(0.125)).unwrap();
    m.step(&p, 0.25, &mut samples).unwrap();
    assert_eq!(sample(&samples, 0).weight, 0.625);
    assert_eq!(sample(&samples, 1).weight, 0.25);
    assert_eq!(sample(&samples, 2).weight, 0.125);
    // Idle has no sync markers. Its followers use normalized phase.
    close(sample(&samples, 2).time.into(), 4.15);
    samples.clear();
    m.set(&p, "speed", Value::Float(2.)).unwrap();
    m.set(&p, "lateral", Value::Float(2.)).unwrap();
    assert!(m.step(&p, 0., &mut samples).unwrap().is_none());
    assert_eq!(samples.len(), 2);
    assert_eq!(sample(&samples, 1).weight, 0.5);
    assert_eq!(sample(&samples, 2).weight, 0.5);
}

#[test]
fn select_reverse_one_shot_loop_and_invalid_delta_boundaries() {
    let mut src = single(json!({"kind":"select","parameter":"grounded","on":"jump","off":"idle"}));
    src.clips[3].speed = -2.;
    src.clips[3].start = 1.;
    src.clips[3].end = 1.5;
    src.clips[0].speed = -1.;
    let p = Program::compile(src).unwrap();
    let mut m = Machine::new(&p);
    let mut samples = vec![];
    for dt in [-1., f32::INFINITY, f32::NAN] {
        assert!(m.step(&p, dt, &mut samples).is_err());
    }
    assert!(samples.is_empty());
    assert!(m.step(&p, 0., &mut samples).unwrap().is_none());
    assert_eq!(samples[0].time, 1.5);
    let reverse = m.step(&p, 1., &mut samples).unwrap().unwrap();
    assert_eq!((reverse.from, reverse.to), (0.5, 0.));
    assert!(reverse.entered);
    assert_eq!(samples[1].time, 1.);
    m.set(&p, "grounded", Value::Bool(false)).unwrap();
    let loops = m.step(&p, 2.25, &mut samples).unwrap().unwrap();
    assert_eq!(loops.clip, 0);
    assert!(loops.entered);
    close(loops.to - loops.from, -2.25);
    assert_eq!(samples[2].time, 0.75);
}

#[test]
fn reverse_loop_owns_the_end_frame_and_rotated_marker_pairs_roundtrip() {
    let mut src = locomotion();
    src.clips[1].speed = -1.;
    src.clips[2].markers[0].name = "R".into();
    src.clips[2].markers[1].name = "L".into();
    let p = Program::compile(src).unwrap();
    let mut m = Machine::new(&p);
    m.set(&p, "speed", Value::Float(2.25)).unwrap();
    let mut samples = vec![];
    let walk = m.step(&p, 1., &mut samples).unwrap().unwrap();
    assert_eq!((walk.from, walk.to), (1., 0.));
    assert_eq!(sample(&samples, 1).time, 3.);
    close(sample(&samples, 2).time.into(), 4.28);
    for t in [-2.35, -1., -0.5, 0., 0.1, 0.35, 0.6, 0.9, 1., 2.25] {
        let run = p.sync_time(1, 2, t);
        close(p.sync_time(2, 1, run), t);
    }
}

#[test]
fn non_looping_exit_phase_one_opens_after_fractional_fixed_ticks() {
    let mut src = locomotion();
    src.initial = "Land".into();
    src.clips[5].end = 0.3;
    let p = Program::compile(src).unwrap();
    let mut m = Machine::new(&p);
    for _ in 0..20 {
        m.step(&p, 1. / 60., &mut vec![]).unwrap();
    }
    assert_eq!(m.snapshot(&p)["state"], "Idle");
}

#[test]
fn integer_conditions_are_exact_beyond_float_precision() {
    let mut src = locomotion();
    src.transitions[1].conditions[0] = Condition {
        parameter: "stance".into(),
        op: Op::Gt,
        value: Value::Int(16_777_216),
    };
    let p = Program::compile(src).unwrap();
    let mut m = Machine::new(&p);
    m.set(&p, "stance", Value::Int(16_777_217)).unwrap();
    m.step(&p, 0.125, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Move");
}

#[test]
fn compile_diagnoses_graph_structure_types_invalid_tracks_and_bindings() {
    let bad: &[fn(&mut GraphSource)] = &[
        |s| s.uid = AssetUid::NIL,
        |s| s.clips[0].asset = AssetUid::NIL,
        |s| s.clips[0].start = -1.,
        |s| s.clips[0].end = 0.,
        |s| s.clips[0].speed = f32::INFINITY,
        |s| s.clips[0].motion_bone = Some("/Root".into()),
        |s| {
            s.clips[0].curves.push(Curve {
                name: "stance".into(),
                keys: vec![[0., 1.], [0., 2.]],
            })
        },
        |s| {
            s.clips[0].motion.push(MotionKey {
                time: 1.1,
                translation: [0.; 3],
                yaw: 0.,
            })
        },
        |s| s.clips[1].markers[0].time = 0.6,
        |s| s.clips[1].markers[0].name = "R".into(),
        |s| s.clips[2].markers[0].name = "hand".into(),
        |s| s.clips.push(s.clips[0].clone()),
        |s| s.initial = "unknown".into(),
        |s| {
            s.states[0].pose = SourcePose::Clip {
                clip: "missing".into(),
            }
        },
        |s| s.states[0].name = "Move".into(),
        |s| s.parameters[0].name = " ".into(),
        |s| s.parameters[0].default = Value::Float(f32::NAN),
        |s| s.parameters[0].default = Value::Int(1),
        |s| s.parameters.push(s.parameters[0].clone()),
        |s| s.transitions[0].conditions[0].op = Op::Gt,
        |s| s.transitions[0].conditions[1].value = Value::Int(0),
        |s| s.transitions[0].conditions[1].parameter = "unknown".into(),
        |s| s.transitions[1].conditions[0].value = Value::Float(f32::INFINITY),
        |s| s.transitions[1].duration = -0.1,
        |s| s.transitions[1].exit_phase = Some(1.1),
        |s| s.transitions[1].from.clear(),
        |s| s.transitions[1].to.clear(),
        |s| s.masks[0].branches[0].bone.clear(),
        |s| s.masks[0].branches[0].weight = 1.1,
        |s| s.masks.push(s.masks[0].clone()),
        |s| s.slots[0].mask = Some("missing".into()),
        |s| s.slots.push(s.slots[0].clone()),
        |s| s.sockets[0].rotation = [0.; 4],
        |s| s.sockets[0].translation[1] = f32::NAN,
        |s| s.sockets[0].bone = "Root//Spine".into(),
        |s| s.sockets.push(s.sockets[0].clone()),
    ];
    for (case, mutate) in bad.iter().enumerate() {
        let mut s = locomotion();
        mutate(&mut s);
        assert!(Program::compile(s).is_err(), "invalid case {case} compiled");
    }
}

#[test]
fn reject_unreachable_states_and_zero_time_cycles_but_allow_guarded_returns() {
    let mut src = locomotion();
    src.transitions.remove(1);
    let err = Program::compile(src).unwrap_err().to_string();
    assert!(err.contains("unreachable") && err.contains("Move"), "{err}");
    let mut src = locomotion();
    for t in &mut src.transitions[1..=2] {
        t.duration = 0.;
    }
    // Disjoint guards on speed are a valid, instantaneous state switch.
    Program::compile(src.clone()).unwrap();
    for t in &mut src.transitions[1..=2] {
        t.conditions.clear();
    }
    let err = Program::compile(src).unwrap_err().to_string();
    assert!(err.contains("zero-time"), "{err}");
}

#[test]
fn invalid_blend_domains_and_select_types_are_compile_errors() {
    for pose in [
        json!({"kind":"blend1d","x":"speed","samples":[]}),
        json!({"kind":"blend1d","x":"speed","samples":[{"x":1,"clip":"walk"},{"x":1,"clip":"run"}]}),
        json!({"kind":"blend2d","x":"speed","y":"lateral","samples":[
            {"x":0,"y":1,"clip":"walk"},{"x":1,"y":2,"clip":"run"},{"x":2,"y":3,"clip":"idle"}
        ]}),
        json!({"kind":"select","parameter":"stance","on":"idle","off":"walk"}),
        json!({"kind":"select","parameter":"grounded","on":"idle","off":"walk","blend":-0.1}),
    ] {
        assert!(Program::compile(single(pose)).is_err());
    }
}

#[test]
fn multi_machine_compilation_stepping_parameter_sync_and_validation() {
    let mut src = locomotion();
    src.poses = serde_json::from_value(json!([
        {"name":"shared_walk","pose":{"kind":"clip","clip":"walk"}}
    ]))
    .unwrap();
    src.machines = serde_json::from_value(json!([
        {
            "name": "upper",
            "initial": "Combat",
            "groups": [{"name":"Combat","initial":"Ready","members":["Ready","Swing"]}],
            "states": [
                {"name":"Ready","pose":{"kind":"reference","name":"shared_walk"}},
                {"name":"Swing","pose":{"kind":"clip","clip":"jump"}}
            ],
            "transitions": [
                {"from":"Ready","to":"Swing","conditions":[{"parameter":"stance","op":"eq","value":{"int":1}}]},
                {"from":"Swing","to":"Ready","exit_phase":1}
            ]
        }
    ]))
    .unwrap();

    let p = Program::compile(src.clone()).unwrap();
    assert_eq!(p.machine_count(), 2);
    assert_eq!(p.machine_index(None), Some(0));
    assert_eq!(p.machine_index(Some("upper")), Some(1));
    assert_eq!(p.machine_index(Some("missing")), None);
    let roundtrip: Program = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
    assert_eq!(roundtrip, p);

    let mut base = Machine::new(&p);
    let mut upper = Machine::new_for(&p, 1);
    assert_eq!(
        upper.snapshot_for(&p, 1)["path"],
        json!(["Combat", "Ready"])
    );
    let stance_idx = p.parameter_index("stance").unwrap();
    base.set_param_by_index(stance_idx, Value::Int(1));
    upper.sync_values_from(&base);
    assert_eq!(upper.values()[stance_idx], Value::Int(1));

    let mut base_samples = vec![];
    let mut upper_samples = vec![];
    base.step(&p, 0.125, &mut base_samples).unwrap();
    upper.step_for(&p, 1, 0.125, &mut upper_samples).unwrap();
    assert_eq!(base.snapshot(&p)["state"], "Idle");
    assert_eq!(upper.snapshot_for(&p, 1)["state"], "Swing");
    assert_eq!(upper_samples.len(), 1);
    assert_eq!(upper_samples[0].clip, 3);
    assert!(upper.step_for(&p, 2, 0.125, &mut upper_samples).is_err());

    // Reject duplicate machine name, empty machine name, unreachable state, and zero-time cycle.
    let mut dup = src.clone();
    dup.machines.push(src.machines[0].clone());
    assert!(Program::compile(dup).is_err());

    let mut empty_name = src.clone();
    empty_name.machines[0].name = " ".into();
    assert!(Program::compile(empty_name).is_err());

    let mut unreachable = src.clone();
    unreachable.machines[0].transitions.clear();
    assert!(Program::compile(unreachable).is_err());

    let mut cycle = src;
    cycle.machines[0].transitions[0].conditions.clear();
    cycle.machines[0].transitions[1].exit_phase = None;
    assert!(Program::compile(cycle).is_err());
}

#[test]
fn auto_reset_trigger_clears_after_positive_step_even_when_unconsumed() {
    let mut src = locomotion();
    src.parameters[3].auto_reset = true;
    let p = Program::compile(src).unwrap();
    let mut m = Machine::new(&p);
    m.set(&p, "grounded", Value::Bool(false)).unwrap();
    m.set(&p, "jump", Value::Trigger(true)).unwrap();

    // Paused evaluation (dt == 0) must not clear triggers.
    m.step(&p, 0., &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["parameters"]["jump"]["trigger"], true);

    // Positive step where Idle -> Jump is blocked still resets auto_reset trigger.
    m.step(&p, 0.125, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Idle");
    assert_eq!(m.snapshot(&p)["parameters"]["jump"]["trigger"], false);

    // Explicit clear_auto_reset_triggers works outside step too.
    m.set(&p, "jump", Value::Trigger(true)).unwrap();
    m.clear_auto_reset_triggers(&p);
    assert_eq!(m.snapshot(&p)["parameters"]["jump"]["trigger"], false);
}

#[test]
fn recursive_expr_conditions_remaining_operands_and_trigger_consumption() {
    let mut src = locomotion();
    // Idle -> Move requires BOTH conditions (grounded == true) AND expr:
    // Any([All([speed > lateral, Not(stance == 2)]), jump == true])
    src.transitions[0].conditions.clear();
    src.transitions[0].expr = Some(serde_json::from_value(json!({
        "kind": "all",
        "items": [
            {"kind":"compare","lhs":{"kind":"param","name":"jump"},"op":"eq","rhs":{"kind":"const","value":{"trigger":true}}},
            {"kind":"not","item":{"kind":"compare","lhs":{"kind":"param","name":"stance"},"op":"eq","rhs":{"kind":"const","value":{"int":9}}}}
        ]
    })).unwrap());
    src.transitions[1].conditions = vec![Condition {
        parameter: "grounded".into(),
        op: Op::Eq,
        value: Value::Bool(true),
    }];
    src.transitions[1].expr = Some(serde_json::from_value(json!({
        "kind": "any",
        "items": [
            {"kind":"compare","lhs":{"kind":"param","name":"speed"},"op":"gt","rhs":{"kind":"param","name":"lateral"}},
            {"kind":"compare","lhs":{"kind":"param","name":"stance"},"op":"eq","rhs":{"kind":"const","value":{"int":7}}}
        ]
    })).unwrap());
    // Jump -> Fall triggers when RemainingTime <= 0.15 OR RemainingRatio <= 0.25.
    src.transitions[4].exit_phase = None;
    src.transitions[4].conditions.clear();
    src.transitions[4].expr = Some(
        serde_json::from_value(json!({
            "kind": "compare",
            "lhs": {"kind":"remaining_time"},
            "op": "le",
            "rhs": {"kind":"const","value":{"float":0.15}}
        }))
        .unwrap(),
    );
    // Fall (looping) -> Land checks RemainingTime < 10.0 (always false for looping!) OR RemainingRatio <= 0.25.
    src.transitions[5].conditions.clear();
    src.transitions[5].expr = Some(serde_json::from_value(json!({
        "kind": "any",
        "items": [
            {"kind":"compare","lhs":{"kind":"remaining_time"},"op":"lt","rhs":{"kind":"const","value":{"float":10.0}}},
            {"kind":"compare","lhs":{"kind":"remaining_ratio"},"op":"le","rhs":{"kind":"const","value":{"float":0.25}}}
        ]
    })).unwrap());

    let p = Program::compile(src.clone()).unwrap();
    let mut m = Machine::new(&p);

    // Block Idle -> Jump via stance == 9; trigger must NOT be consumed.
    m.set(&p, "stance", Value::Int(9)).unwrap();
    m.set(&p, "jump", Value::Trigger(true)).unwrap();
    m.step(&p, 0.1, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Idle");
    assert_eq!(m.snapshot(&p)["parameters"]["jump"]["trigger"], true);

    // Unblock stance; Idle -> Jump fires and consumes trigger from Expr.
    m.set(&p, "stance", Value::Int(0)).unwrap();
    m.step(&p, 0.2, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Jump");
    assert_eq!(m.snapshot(&p)["parameters"]["jump"]["trigger"], false);

    // Jump duration is 0.5; at t = 0.2, RemainingTime = 0.3 > 0.15 -> stays Jump.
    m.step(&p, 0.2, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Jump");

    // Now at t = 0.4, RemainingTime = 0.1 <= 0.15 -> enters Fall!
    m.step(&p, 0.1, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Fall");

    // Fall is looping (duration 0.5). At t = 0.1, RemainingTime is INFINITY and
    // RemainingRatio = 0.8 > 0.25 -> stays Fall.
    m.step(&p, 0.3, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Fall");

    // At t = 0.4, cycle_phase = 0.8 -> RemainingRatio = 0.2 <= 0.25 -> enters Land!
    m.step(&p, 0.1, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Land");

    // Test combined conditions + dual-param expr on Idle -> Move.
    let mut m2 = Machine::new(&p);
    m2.set(&p, "speed", Value::Float(2.0)).unwrap();
    m2.set(&p, "lateral", Value::Float(3.0)).unwrap();
    m2.step(&p, 0.1, &mut vec![]).unwrap();
    assert_eq!(m2.snapshot(&p)["state"], "Idle");
    m2.set(&p, "speed", Value::Float(4.0)).unwrap();
    m2.set(&p, "grounded", Value::Bool(false)).unwrap();
    m2.step(&p, 0.1, &mut vec![]).unwrap();
    assert_eq!(m2.snapshot(&p)["state"], "Idle");
    m2.set(&p, "grounded", Value::Bool(true)).unwrap();
    m2.step(&p, 0.1, &mut vec![]).unwrap();
    assert_eq!(m2.snapshot(&p)["state"], "Move");

    // Compile-time Expr type and finiteness diagnostics.
    let bad_exprs = [
        json!({"kind":"compare","lhs":{"kind":"param","name":"missing"},"op":"eq","rhs":{"kind":"const","value":{"float":1}}}),
        json!({"kind":"compare","lhs":{"kind":"param","name":"speed"},"op":"gt","rhs":{"kind":"param","name":"stance"}}),
        json!({"kind":"compare","lhs":{"kind":"remaining_time"},"op":"lt","rhs":{"kind":"const","value":{"int":1}}}),
        json!({"kind":"compare","lhs":{"kind":"param","name":"grounded"},"op":"gt","rhs":{"kind":"const","value":{"bool":false}}}),
        json!({"kind":"compare","lhs":{"kind":"param","name":"jump"},"op":"le","rhs":{"kind":"const","value":{"trigger":true}}}),
    ];
    for expr in bad_exprs {
        let mut bad = src.clone();
        bad.transitions[1].expr = Some(serde_json::from_value(expr).unwrap());
        assert!(Program::compile(bad).is_err());
    }
    let mut nan_expr = src;
    nan_expr.transitions[1].expr = Some(Expr::Compare {
        lhs: Operand::RemainingRatio,
        op: Op::Le,
        rhs: Operand::Const {
            value: Value::Float(f32::NAN),
        },
    });
    assert!(Program::compile(nan_expr).is_err());
}

#[test]
fn transition_curves_shape_fade_weights_and_inertialize_cuts_immediately() {
    for (curve, expected_at_quarter) in [
        (TransitionCurve::Linear, 0.25_f64),
        (TransitionCurve::EaseInOut, 0.15625_f64),
        (TransitionCurve::Cubic, 0.0625_f64),
        (TransitionCurve::Hermite, 0.103515625_f64),
    ] {
        close(
            eval_transition_curve(curve, 0.25).into(),
            expected_at_quarter,
        );
        close(eval_transition_curve(curve, 0.5).into(), 0.5);
        close(eval_transition_curve(curve, 0.0).into(), 0.0);
        close(eval_transition_curve(curve, 1.0).into(), 1.0);

        let mut src = locomotion();
        src.transitions[1].duration = 0.25;
        src.transitions[1].curve = curve;
        let p = Program::compile(src).unwrap();
        let mut m = Machine::new(&p);
        m.set(&p, "speed", Value::Float(1.5)).unwrap();
        let mut samples = vec![];
        m.step(&p, 0.0625, &mut samples).unwrap();
        assert!(!m.last_inertial_cut());
        close(sample(&samples, 1).weight.into(), expected_at_quarter);
        close(sample(&samples, 0).weight.into(), 1.0 - expected_at_quarter);
    }

    // Inertialize cuts immediately to destination and signals last_inertial_cut.
    let mut src = locomotion();
    src.transitions[1].duration = 0.2;
    src.transitions[1].curve = TransitionCurve::Inertialize;
    let p = Program::compile(src).unwrap();
    let mut m = Machine::new(&p);
    m.set(&p, "speed", Value::Float(1.5)).unwrap();
    let mut samples = vec![];
    m.step(&p, 0.0625, &mut samples).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Move");
    assert!(m.snapshot(&p)["transition"].is_null());
    assert!(m.last_inertial_cut());
    close(m.last_inertial_duration().into(), 0.2);
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].clip, 1);
    assert_eq!(samples[0].weight, 1.0);

    // Paused step preserves last_inertial_cut; next positive step clears it.
    m.step(&p, 0.0, &mut samples).unwrap();
    assert!(m.last_inertial_cut());
    m.step(&p, 0.0625, &mut samples).unwrap();
    assert!(!m.last_inertial_cut());
}

#[test]
fn looping_exit_phase_re_evaluates_each_cycle_without_latching() {
    let mut src = locomotion();
    src.transitions[1].exit_phase = Some(0.8);
    src.transitions[1].duration = 0.;
    let p = Program::compile(src).unwrap();
    let mut m = Machine::new(&p);

    // Cycle 1: advance past 0.8 and wrap into cycle 2 at phase 0.2.
    m.step(&p, 0.9, &mut vec![]).unwrap();
    m.step(&p, 0.3, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Idle");

    // In cycle 2 at phase 0.2 (< 0.8), enabling speed must NOT latch open.
    m.set(&p, "speed", Value::Float(2.0)).unwrap();
    m.step(&p, 0.2, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Idle");

    // Advance into cycle 2 phase 0.85 (>= 0.8), then next step exits cleanly.
    m.step(&p, 0.45, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Idle");
    m.step(&p, 0.05, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Move");
}

#[test]
fn non_interruptible_fade_completes_without_one_tick_exit_delay() {
    let mut src = locomotion();
    src.transitions[1].duration = 0.25;
    src.transitions[1].interrupt = false;
    src.transitions[2].duration = 0.125;
    src.transitions[2].interrupt = false;
    let p = Program::compile(src).unwrap();
    let mut m = Machine::new(&p);

    m.set(&p, "speed", Value::Float(1.5)).unwrap();
    m.step(&p, 0.125, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Move");
    assert_eq!(m.snapshot(&p)["transition"]["progress"], 0.5);

    // Drop speed while fade has 0.125s remaining; stepping 0.125s finishes the
    // outgoing fade and fires Move -> Idle on the very same tick.
    m.set(&p, "speed", Value::Float(0.0)).unwrap();
    m.step(&p, 0.125, &mut vec![]).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Idle");
}

#[test]
fn smooth_select_crossfades_outgoing_clip() {
    let src = single(json!({
        "kind": "select",
        "parameter": "grounded",
        "on": "walk",
        "off": "idle",
        "blend": 0.2
    }));
    let p = Program::compile(src).unwrap();
    let mut m = Machine::new(&p);
    let mut samples = vec![];
    m.step(&p, 0.1, &mut samples).unwrap();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].clip, 1);

    // Flip to off: halfway through the 0.2s blend both clips contribute 0.5.
    samples.clear();
    m.set(&p, "grounded", Value::Bool(false)).unwrap();
    m.step(&p, 0.1, &mut samples).unwrap();
    assert_eq!(samples.len(), 2);
    close(sample(&samples, 1).weight.into(), 0.5);
    close(sample(&samples, 0).weight.into(), 0.5);

    // Complete the blend: only the incoming clip remains.
    samples.clear();
    m.step(&p, 0.1, &mut samples).unwrap();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].clip, 0);
    close(samples[0].weight.into(), 1.0);
}

#[test]
fn repeated_markers_and_cross_state_sync_group_preserve_foot_phase() {
    let asset = AssetUid([2; 16]);
    let src: GraphSource = serde_json::from_value(json!({
        "uid": AssetUid([9; 16]),
        "parameters": [
            {"name":"crouch","default":{"bool":false}},
            {"name":"sprint","default":{"bool":false}}
        ],
        "clips": [
            {"name":"walk4","asset":asset,"end":2.0,"sync_group":"loco",
             "markers":[{"name":"L","time":0.0},{"name":"R","time":0.5},{"name":"L","time":1.0},{"name":"R","time":1.5}]},
            {"name":"crouch4","asset":asset,"end":2.0,"sync_group":"loco",
             "markers":[{"name":"R","time":0.2},{"name":"L","time":0.7},{"name":"R","time":1.2},{"name":"L","time":1.7}]},
            {"name":"run2","asset":asset,"end":1.0,"sync_group":"loco",
             "markers":[{"name":"L","time":0.1},{"name":"R","time":0.6}]}
        ],
        "initial": "Walk",
        "states": [
            {"name":"Walk","pose":{"kind":"clip","clip":"walk4"}},
            {"name":"Crouch","pose":{"kind":"clip","clip":"crouch4"}},
            {"name":"Run","pose":{"kind":"clip","clip":"run2"}}
        ],
        "transitions": [
            {"from":"Walk","to":"Crouch","duration":0.2,"conditions":[{"parameter":"crouch","op":"eq","value":{"bool":true}}]},
            {"from":"Crouch","to":"Walk","duration":0.2,"conditions":[{"parameter":"crouch","op":"eq","value":{"bool":false}}]},
            {"from":"Walk","to":"Run","duration":0.2,"sync_group":"loco","conditions":[{"parameter":"sprint","op":"eq","value":{"bool":true}}]},
            {"from":"Run","to":"Walk","duration":0.2,"conditions":[{"parameter":"sprint","op":"eq","value":{"bool":false}}]}
        ]
    }))
    .unwrap();

    let p = Program::compile(src.clone()).unwrap();
    // Repeated 4-step <-> rotated 4-step and 4-step <-> 2-step roundtrip cleanly.
    for t in [-2.3, -0.4, 0.0, 0.25, 0.75, 1.25, 1.75, 3.1] {
        let c = p.sync_time(0, 1, t);
        close(p.sync_time(1, 0, c), t);
        let r = p.sync_time(0, 2, t);
        close(p.sync_time(2, 0, r), t);
    }

    // Advance Walk to t = 0.25 (halfway from 1st L@0.0 to 1st R@0.5), then transition to Crouch.
    // In Crouch, 1st L is at 0.7 and 1st R after it is at 1.2, so midpoint is 0.95!
    let mut m = Machine::new(&p);
    m.step(&p, 0.25, &mut vec![]).unwrap();
    assert_eq!(m.sync_group_phase(&p, "loco"), Some((0, 0.25)));
    assert_eq!(m.sync_group_phase(&p, "other"), None);

    m.set(&p, "crouch", Value::Bool(true)).unwrap();
    let mut samples = vec![];
    let travel = m.step(&p, 0.1, &mut samples).unwrap().unwrap();
    assert_eq!(travel.clip, 1);
    close(travel.from, 0.95);
    close(travel.to, 1.05);

    // Cross-machine sync helper aligns a second machine onto the same SyncGroup.
    let mut follower = Machine::new(&p);
    let (leader_clip, leader_time) = m.sync_group_phase(&p, "loco").unwrap();
    assert!(follower.sync_to_group(&p, "loco", leader_clip, leader_time));
    let (_, synced_time) = follower.sync_group_phase(&p, "loco").unwrap();
    close(synced_time, 0.35);

    // Still reject duplicate timestamps and incompatible markers within the same SyncGroup.
    let mut dup_time = src.clone();
    dup_time.clips[0].markers[1].time = 0.0;
    assert!(Program::compile(dup_time).is_err());

    let mut bad_group = src;
    bad_group.clips[2].markers[0].name = "X".into();
    assert!(Program::compile(bad_group).is_err());
}
