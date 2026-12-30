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
    ] {
        assert!(Program::compile(single(pose)).is_err());
    }
}
