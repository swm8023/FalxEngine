use super::*;

// The first two clips deliberately loop when played on their own. In this
// action they must each play exactly once, in opposite directions.
fn sequence() -> GraphSource {
    let mut s = source();
    let roll = &mut s.clips[1];
    roll.looping = true;
    roll.speed = 2.;
    roll.events = serde_json::from_value(json!([
        {"name":"launch","time":0},
        {"name":"shield","time":0.25,"end":1},
        {"name":"touch","time":1}
    ]))
    .unwrap();
    roll.markers.push(Marker {
        name: "contact".into(),
        time: 1.,
    });
    s.clips.push(
        serde_json::from_value(json!({
            "name":"reverse", "asset":AssetUid([5;16]), "start":6, "end":7, "speed":-2,
            "events":[
                {"name":"turn","time":1},
                {"name":"trail","time":0.25,"end":0.75},
                {"name":"ready","time":0}
            ],
            "markers":[{"name":"plant","time":0.5}],
            "motion":[{"time":0,"translation":[0,0,0]}, {"time":1,"translation":[0,0,3]}]
        }))
        .unwrap(),
    );
    s.actions[0].segments = serde_json::from_value(json!([
        {"name":"back","clip":"reverse","blend":0.25,"cancel":[[0.25,0.75]]},
        {"name":"release","clip":"shot"}
    ]))
    .unwrap();
    s
}

fn span(clip: usize, from: f64, to: f64, entered: bool) -> Travel {
    Travel {
        clip,
        from,
        to,
        entered,
    }
}

#[test]
fn compile_resolves_segments_and_rejects_ambiguous_destinations_and_stalls() {
    let s = sequence();
    let plan = compile_actions(&s).unwrap();
    assert_eq!(
        serde_json::from_value::<ActionPlan>(json!(plan)).unwrap(),
        plan
    );
    let invalid: &[fn(&mut GraphSource)] = &[
        |s| s.actions[0].segments[0].clip = "missing".into(),
        |s| s.actions[0].segments[0].name.clear(),
        |s| s.actions[0].segments[0].name = "roll".into(),
        |s| s.actions[0].segments[0].name = "recover".into(),
        |s| s.actions[0].segments[0].name = "release".into(),
        |s| s.actions[0].segments[0].blend = -1.,
        |s| s.actions[0].segments[0].blend = f32::NAN,
        |s| s.actions[0].segments[0].cancel = vec![[0.25, 1.01]],
        |s| s.actions[0].segments[0].cancel = vec![[0.75, 0.25]],
        |s| s.clips[1].speed = 0.,
        |s| s.clips[3].speed = 0.,
    ];
    for (i, invalidate) in invalid.iter().enumerate() {
        let mut bad = s.clone();
        invalidate(&mut bad);
        assert!(compile_actions(&bad).is_err(), "case {i}");
    }
}

#[test]
fn one_large_step_preserves_seam_order_offsets_and_winning_motion() {
    let p = Program::compile(sequence()).unwrap();
    let mut t = Timeline::new(&p);
    let token = t.play(&p, "roll").unwrap();
    let (samples, events, first) = advance(&mut t, &p, 1.25, Some(span(0, 0., 1.25, true)));
    let action: Vec<_> = events.into_iter().filter(|e| e.token == token).collect();
    let hits: Vec<_> = action
        .iter()
        .map(|e| (e.clip, e.notify, e.edge, e.offset))
        .collect();
    assert_eq!(
        hits,
        [
            (1, 0, Edge::Point, 0.),
            (1, 1, Edge::Begin, 0.125),
            (1, 1, Edge::End, 0.5),
            (1, 2, Edge::Point, 0.5),
            (3, 0, Edge::Point, 0.5),
            (3, 1, Edge::Begin, 0.625),
            (3, 1, Edge::End, 0.875),
            (3, 2, Edge::Point, 1.),
            (2, 0, Edge::Point, 1.)
        ]
    );
    assert!(action.iter().all(|e| e.cycle == 0));
    assert_eq!(
        t.motion_spans(),
        &[
            span(1, 0., 1., true),
            span(3, 1., 0., true),
            span(0, 1., 1.25, false)
        ]
    );
    assert_eq!(first, t.motion_spans().first().copied());
    assert_eq!(
        samples,
        [Sample {
            clip: 2,
            time: 4.25,
            weight: 1.,
            slot: Some(0)
        }]
    );
    let snapshot = t.snapshot(&p);
    let now = &snapshot["active"][0];
    assert_eq!(now["token"], token);
    assert_eq!(now["segment"], "release");
    assert_eq!(now["segment_index"], 2);
    assert_eq!(now["segment_time"], 0.25);
    assert!(now["section"].is_null());
    let markers: Vec<_> = snapshot["markers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["token"] == token)
        .map(|m| (m["name"].as_str().unwrap(), m["offset"].as_f64().unwrap()))
        .collect();
    assert_eq!(markers, [("contact", 0.5), ("plant", 0.75)]);
    advance(&mut t, &p, 1., None);
    assert!(!t.cancel(&p, token));
    assert!(t.motion_spans().is_empty());
}

#[test]
fn exact_boundary_enters_once_then_uses_the_new_window_and_cloned_clocks() {
    let p = Program::compile(sequence()).unwrap();
    let mut t = Timeline::new(&p);
    let roll = t.play(&p, "roll").unwrap();
    assert_eq!(t.snapshot(&p)["active"][0]["segment"], "roll");
    let (_, events, _) = advance(&mut t, &p, 0.5, None);
    assert_eq!(events.len(), 5);
    assert_eq!(events.last().unwrap().clip, 3);
    assert_eq!(t.snapshot(&p)["active"][0]["segment_time"], 1.);
    assert!(t.play(&p, "fire").is_err());
    let mut replay = t.clone();
    let (samples, events, motion) = advance(&mut t, &p, 0.125, None);
    assert_eq!(edges(&events), [(roll, 1, Edge::Begin, 0, 0.125)]);
    // Overlay weights are sequential. A full outgoing pose followed by
    // half of the new pose leaves equal visible contributions and no base.
    assert_eq!(
        samples,
        [
            Sample {
                clip: 1,
                time: 3.,
                weight: 1.,
                slot: Some(0)
            },
            Sample {
                clip: 3,
                time: 6.75,
                weight: 0.5,
                slot: Some(0)
            }
        ]
    );
    assert_eq!(
        advance(&mut replay, &p, 0.125, None),
        (samples, events, motion)
    );
    let fire = t.play(&p, "fire").unwrap();
    assert!(!t.cancel(&p, roll));
    assert!(advance(&mut t, &p, 0., None).1.is_empty());
    assert_eq!(
        edges(&advance(&mut t, &p, 0.25, None).1),
        [(roll, 1, Edge::End, 0, 0.), (fire, 0, Edge::Point, 0, 0.)]
    );
    assert!(replay.cancel(&p, roll));
}

#[test]
fn jumps_close_only_live_windows_and_skip_unplayed_motion() {
    let p = Program::compile(sequence()).unwrap();
    let mut t = Timeline::new(&p);
    let token = t.play(&p, "roll").unwrap();
    advance(&mut t, &p, 0.25, None);
    t.jump(&p, token, "back").unwrap();
    let (_, events, _) = advance(&mut t, &p, 0.125, None);
    assert_eq!(
        edges(&events),
        [
            (token, 1, Edge::End, 0, 0.),
            (token, 0, Edge::Point, 0, 0.),
            (token, 1, Edge::Begin, 0, 0.125)
        ]
    );
    assert_eq!(t.motion_spans(), &[span(3, 1., 0.75, true)]);
    assert!(t.jump(&p, token, "missing").is_err());
    t.jump(&p, token, "push").unwrap();
    let (_, events, _) = advance(&mut t, &p, 0.125, None);
    assert_eq!(
        edges(&events),
        [(token, 1, Edge::End, 0, 0.), (token, 1, Edge::Begin, 0, 0.)]
    );
    assert_eq!(events[0].clip, 3);
    assert_eq!(events[1].clip, 1);
    assert_eq!(t.motion_spans(), &[span(1, 0.25, 0.5, true)]);
    t.jump(&p, token, "release").unwrap();
    t.jump(&p, token, "roll").unwrap();
    assert_eq!(
        edges(&advance(&mut t, &p, 0.0625, None).1),
        [(token, 1, Edge::End, 0, 0.), (token, 0, Edge::Point, 0, 0.)]
    );
    assert_eq!(t.motion_spans(), &[span(1, 0., 0.125, true)]);
}

#[test]
fn additive_transition_shares_action_fades_even_if_interrupted() {
    let mut s = sequence();
    s.slots[0].additive = true;
    s.actions[0].fade_in = 1.;
    let p = Program::compile(s).unwrap();
    let mut t = Timeline::new(&p);
    let token = t.play(&p, "roll").unwrap();
    let (samples, _, _) = advance(&mut t, &p, 0.625, None);
    assert_eq!((samples[0].weight, samples[1].weight), (0.3125, 0.3125));
    assert!(t.cancel(&p, token));
    let (samples, events, motion) = advance(&mut t, &p, 0.125, None);
    assert_eq!((samples[0].weight, samples[1].weight), (0.15625, 0.15625));
    assert_eq!(edges(&events), [(token, 1, Edge::End, 0, 0.)]);
    assert!(motion.is_none() && t.motion_spans().is_empty());
}

#[test]
fn motion_ownership_is_resolved_per_interval_and_unaffected_tracks_stay_whole() {
    for (priority, expected) in [
        (
            1,
            vec![
                span(1, 0., 1., true),
                span(3, 1., 0., true),
                span(0, 1., 1.25, false),
            ],
        ),
        (10, vec![span(0, 0., 1.25, true)]),
    ] {
        let mut s = sequence();
        s.actions[0].blocks.clear();
        s.actions[1].clip = "walk".into();
        s.actions[1].priority = priority;
        let p = Program::compile(s).unwrap();
        let mut t = Timeline::new(&p);
        t.play(&p, "roll").unwrap();
        t.play(&p, "fire").unwrap();
        advance(&mut t, &p, 1.25, None);
        assert_eq!(t.motion_spans(), expected.as_slice());
    }
}

#[test]
fn repeated_clip_has_two_distinct_sweeps_and_no_phantom_wraps() {
    let mut s = sequence();
    s.actions[0].segments.truncate(1);
    s.actions[0].segments[0].clip = "roll".into();
    let p = Program::compile(s).unwrap();
    let mut t = Timeline::new(&p);
    let token = t.play(&p, "roll").unwrap();
    let mut split = t.clone();
    let (_, whole, _) = advance(&mut t, &p, 1., None);
    assert_eq!(
        t.motion_spans(),
        &[span(1, 0., 1., true), span(1, 0., 1., true)]
    );
    let mut parts = Vec::new();
    for i in 0..8 {
        let (_, mut events, _) = advance(&mut split, &p, 0.125, None);
        for e in &mut events {
            e.offset += i as f32 * 0.125;
        }
        parts.append(&mut events);
    }
    assert_eq!(parts, whole);
    assert_eq!(whole.len(), 8);
    assert_eq!(t.snapshot(&p)["markers"].as_array().unwrap().len(), 2);
    assert!(!t.cancel(&p, token));
    assert!(advance(&mut t, &p, 0.125, None).1.is_empty());
}

#[test]
fn starting_directly_on_a_segment_does_not_sample_the_skipped_clip() {
    let p = Program::compile(sequence()).unwrap();
    let mut t = Timeline::new(&p);
    let token = t.play(&p, "roll").unwrap();
    t.jump(&p, token, "back").unwrap();
    let (samples, events, motion) = advance(&mut t, &p, 0., None);
    assert_eq!(
        samples,
        [Sample {
            clip: 3,
            time: 7.,
            slot: Some(0),
            weight: 1.
        }]
    );
    assert!(events.is_empty() && motion.is_none());
    let (_, events, _) = advance(&mut t, &p, 0.0625, None);
    assert_eq!(edges(&events), [(token, 0, Edge::Point, 0, 0.)]);
    assert_eq!(events[0].clip, 3);
}
