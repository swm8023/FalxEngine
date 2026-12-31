use super::*;

fn grouped() -> GraphSource {
    let mut s = locomotion();
    s.initial = "Body".into();
    s.groups = serde_json::from_value(json!([
        {"name":"Body", "initial":"Ground", "members":["Ground","Jump"]},
        {"name":"Ground", "initial":"Idle", "members":["Idle","Move"]},
        {"name":"Air", "initial":"Fall", "members":["Fall","Land"]}
    ]))
    .unwrap();
    // The least specific transitions intentionally appear first.
    s.transitions = serde_json::from_value(json!([
        {"from":"*", "to":"Land", "conditions":[{"parameter":"stance","op":"gt","value":{"int":0}}]},
        {"from":"Body", "to":"Jump", "conditions":[{"parameter":"stance","op":"le","value":{"int":3}}]},
        {"from":"Ground", "to":"Air", "conditions":[{"parameter":"stance","op":"le","value":{"int":2}}]},
        {"from":"Idle", "to":"Move", "conditions":[{"parameter":"stance","op":"eq","value":{"int":1}}]},
        {"from":"Idle", "to":"Land", "conditions":[{"parameter":"stance","op":"eq","value":{"int":1}}]},
        {"from":"Land", "to":"Body", "conditions":[{"parameter":"stance","op":"eq","value":{"int":0}}]}
    ])).unwrap();
    s
}

#[test]
fn nested_entry_and_leaf_group_global_priority_survive_roundtrip() {
    let cooked = Program::compile(grouped()).unwrap();
    let p: Program = serde_json::from_slice(&serde_json::to_vec(&cooked).unwrap()).unwrap();
    assert_eq!(p, cooked);
    for (stance, target) in [(1, "Move"), (2, "Fall"), (3, "Jump"), (4, "Land")] {
        let mut m = Machine::new(&p);
        assert_eq!(m.snapshot(&p)["path"], json!(["Body", "Ground", "Idle"]));
        m.set(&p, "stance", Value::Int(stance)).unwrap();
        m.step(&p, 0.125, &mut vec![]).unwrap();
        assert_eq!(m.snapshot(&p)["state"], target);
        if target == "Move" {
            // Both leaves inherit Ground's exit and Air's nested entry.
            m.step(&p, 0.125, &mut vec![]).unwrap();
            assert_eq!(m.snapshot(&p)["path"], json!(["Air", "Fall"]));
        }
        if target == "Land" {
            let next = m.step(&p, 0.0625, &mut vec![]).unwrap().unwrap();
            assert!(
                !next.entered,
                "a held wildcard must not restart its destination"
            );
            m.set(&p, "stance", Value::Int(0)).unwrap();
            m.step(&p, 0.125, &mut vec![]).unwrap();
            assert_eq!(m.snapshot(&p)["path"], json!(["Body", "Ground", "Idle"]));
        }
    }
}

#[test]
fn groups_validate_membership_cycles_entries_and_resolved_reachability() {
    let invalid: &[fn(&mut GraphSource)] = &[
        |s| s.groups[0].name = "Idle".into(),
        |s| s.groups[0].name = "*".into(),
        |s| s.groups[0].members.push("Ghost".into()),
        |s| s.groups[0].members.push("Idle".into()),
        |s| s.groups[0].members.push("Ground".into()),
        |s| s.groups[0].initial = "Idle".into(),
        // Both entry paths end at a leaf, but the membership links still cycle.
        |s| {
            s.groups[0].initial = "Jump".into();
            s.groups[1].members.push("Body".into());
        },
        |s| s.transitions[1].to = "*".into(),
        |s| s.transitions[2].to = "Jump".into(),
        |s| {
            s.transitions[2].conditions.clear();
            s.transitions[5].conditions.clear();
            s.transitions[5].from = "Air".into();
        },
    ];
    for (case, mutate) in invalid.iter().enumerate() {
        let mut s = grouped();
        mutate(&mut s);
        assert!(
            Program::compile(s).is_err(),
            "invalid hierarchy case {case}"
        );
    }
}

#[test]
fn only_interrupting_edges_can_replace_a_fade_and_preserve_its_visible_pose() {
    for interrupt in [false, true] {
        let mut s = locomotion();
        s.transitions[3].interrupt = interrupt;
        s.transitions[3].duration = 0.25;
        let p = Program::compile(s).unwrap();
        let mut m = Machine::new(&p);
        m.set(&p, "speed", Value::Float(1.5)).unwrap();
        m.step(&p, 0.0625, &mut vec![]).unwrap();
        m.set(&p, "jump", Value::Trigger(true)).unwrap();
        m.set(&p, "speed", Value::Float(4.5)).unwrap();
        let mut samples = Vec::new();
        let travel = m.step(&p, 0.0625, &mut samples).unwrap().unwrap();
        if interrupt {
            assert_eq!(m.snapshot(&p)["state"], "Jump");
            assert_eq!(m.snapshot(&p)["transition"]["from"], "Move");
            assert_eq!(m.snapshot(&p)["parameters"]["jump"]["trigger"], false);
            assert!(travel.entered && travel.clip == 3);
            assert_eq!(sample(&samples, 0).weight, 0.5625);
            assert_eq!(sample(&samples, 1).weight, 0.1875);
            assert_eq!(sample(&samples, 3).weight, 0.25);
        } else {
            assert_eq!(m.snapshot(&p)["state"], "Move");
            assert_eq!(m.snapshot(&p)["parameters"]["jump"]["trigger"], true);
        }
    }
}

#[test]
fn repeated_preemption_does_not_accumulate_identical_samples() {
    let mut s = locomotion();
    for edge in &mut s.transitions[1..=2] {
        edge.interrupt = true;
        edge.duration = 0.25;
    }
    let p = Program::compile(s).unwrap();
    let mut machine = Machine::new(&p);
    for i in 0..1000 {
        let speed = if i % 2 == 0 { 1.5 } else { 0. };
        machine.set(&p, "speed", Value::Float(speed)).unwrap();
        let mut samples = vec![];
        let travel = machine.step(&p, 0.0625, &mut samples).unwrap().unwrap();
        assert!(travel.entered);
        assert_eq!(travel.clip, usize::from(i % 2 == 0));
        assert!(samples.len() <= 3);
        close(samples.iter().map(|s| f64::from(s.weight)).sum(), 1.);
    }
    let mut samples = vec![];
    machine.step(&p, 0.25, &mut samples).unwrap();
    assert_eq!(samples.len(), 1);
    assert!(machine.last_blend.is_empty());
}

#[test]
fn an_interrupting_cut_clears_the_previous_fade_and_skips_blocked_edges() {
    let mut s = locomotion();
    // The earlier Move -> Idle edge is eligible but cannot preempt the fade.
    s.transitions[3].interrupt = true;
    s.transitions[3].from = "*".into();
    let p = Program::compile(s).unwrap();
    let mut m = Machine::new(&p);
    m.set(&p, "speed", Value::Float(2.)).unwrap();
    m.step(&p, 0.0625, &mut vec![]).unwrap();
    m.set(&p, "speed", Value::Float(0.)).unwrap();
    m.set(&p, "jump", Value::Trigger(true)).unwrap();
    let mut samples = vec![];
    m.step(&p, 0.125, &mut samples).unwrap();
    assert_eq!(m.snapshot(&p)["state"], "Jump");
    assert!(m.snapshot(&p)["transition"].is_null());
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].clip, 3);
    assert_eq!(samples[0].weight, 1.);
}

#[test]
fn reference_chains_share_one_compiled_pose_and_reject_dangling_or_cyclic_names() {
    let mut s = grouped();
    s.poses = serde_json::from_value(json!([
        {"name":"alias","pose":{"kind":"reference","name":"gait"}},
        {"name":"gait","pose":{"kind":"blend2d","x":"speed","y":"lateral","samples":[
            {"clip":"idle","x":0}, {"clip":"walk","x":1}, {"clip":"run","x":0,"y":1}
        ]}}
    ]))
    .unwrap();
    let reference = |name: &str| SourcePose::Reference { name: name.into() };
    s.states[0].pose = reference("alias");
    s.states[1].pose = reference("gait");
    let p = Program::compile(s.clone()).unwrap();
    assert!(std::ptr::eq(p.pose(0), p.pose(1)));
    let mut m = Machine::new(&p);
    assert_eq!(m.snapshot(&p)["triangles"].as_array().unwrap().len(), 1);
    m.set(&p, "stance", Value::Int(1)).unwrap();
    m.set(&p, "speed", Value::Float(0.75)).unwrap();
    let mut samples = vec![];
    m.step(&p, 0.125, &mut samples).unwrap();
    assert_eq!(sample(&samples, 1).weight, 0.75);
    assert_eq!(m.snapshot(&p)["state"], "Move");
    let mut duplicate = s.clone();
    duplicate.poses.push(s.poses[0].clone());
    assert!(Program::compile(duplicate).is_err());
    let mut missing = s.clone();
    missing.states[0].pose = reference("missing");
    assert!(Program::compile(missing).is_err());
    s.poses[1].pose = reference("alias");
    assert!(
        Program::compile(s)
            .unwrap_err()
            .to_string()
            .contains("cycle")
    );
}

#[test]
fn rapid_interrupts_cap_frozen_samples_and_renormalize() {
    let asset = AssetUid([2; 16]);
    let count = 24usize;
    let clips: Vec<_> = (0..count)
        .map(|i| {
            json!({
                "name": format!("c{i}"),
                "asset": asset,
                "end": 1.0
            })
        })
        .collect();
    let states: Vec<_> = (0..count)
        .map(|i| {
            json!({
                "name": format!("S{i}"),
                "pose": {"kind":"clip","clip":format!("c{i}")}
            })
        })
        .collect();
    let transitions: Vec<_> = (0..count)
        .map(|i| {
            let next = (i + 1) % count;
            json!({
                "from": format!("S{i}"),
                "to": format!("S{next}"),
                "duration": 1.0,
                "interrupt": true,
                "conditions": [{"parameter":"idx","op":"eq","value":{"int":next as i32}}]
            })
        })
        .collect();
    let src: GraphSource = serde_json::from_value(json!({
        "uid": AssetUid([7; 16]),
        "parameters": [{"name":"idx","default":{"int":0}}],
        "clips": clips,
        "initial": "S0",
        "states": states,
        "transitions": transitions
    }))
    .unwrap();
    let p = Program::compile(src).unwrap();
    let mut m = Machine::new(&p);
    for step in 1..=30 {
        let target = (step % count) as i32;
        m.set(&p, "idx", Value::Int(target)).unwrap();
        let mut samples = vec![];
        m.step(&p, 0.02, &mut samples).unwrap();
        assert!(m.last_blend.len() <= MAX_FROZEN_SAMPLES);
        assert!(samples.len() <= MAX_FROZEN_SAMPLES + 1);
        assert!(
            samples
                .iter()
                .all(|s| s.weight.is_finite() && s.weight > 0.)
        );
        close(samples.iter().map(|s| f64::from(s.weight)).sum(), 1.);
    }
}
