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
            (1, 1, Edge::Tick, 0.5),
            (1, 1, Edge::End, 0.5),
            (1, 2, Edge::Point, 0.5),
            (3, 0, Edge::Point, 0.5),
            (3, 1, Edge::Begin, 0.625),
            (3, 1, Edge::Tick, 0.875),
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
    assert_eq!(events.len(), 6);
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
        [
            (token, 1, Edge::End, 0, 0.),
            (token, 1, Edge::Begin, 0, 0.),
            (token, 1, Edge::Tick, 0, 0.125)
        ]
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
    let whole_edges: Vec<_> = whole
        .iter()
        .filter(|e| e.edge != Edge::Tick)
        .cloned()
        .collect();
    let parts_edges: Vec<_> = parts
        .iter()
        .filter(|e| e.edge != Edge::Tick)
        .cloned()
        .collect();
    assert_eq!(parts_edges, whole_edges);
    assert_eq!(whole_edges.len(), 8);
    let whole_dt: f32 = whole
        .iter()
        .filter(|e| e.edge == Edge::Tick)
        .map(|e| e.dt)
        .sum();
    let parts_dt: f32 = parts
        .iter()
        .filter(|e| e.edge == Edge::Tick)
        .map(|e| e.dt)
        .sum();
    assert!((parts_dt - whole_dt).abs() < 1e-5);
    assert!((whole_dt - 0.75).abs() < 1e-5);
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

#[test]
fn mid_loop_intro_loop_outro_holds_until_jump_and_delays_fade_out() {
    let mut s = sequence();
    s.actions[0].fade_out = 0.25;
    s.actions[0].segments = serde_json::from_value(json!([
        {"name": "hold", "clip": "walk", "looping": true},
        {"name": "outro", "clip": "shot", "blend": 0.25}
    ]))
    .unwrap();
    let p = Program::compile(s).unwrap();
    assert!(p.actions.bindings[0].segments[0].looping);
    assert!(p.actions.bindings[0].segments[0].remaining.is_infinite());
    assert!((p.actions.bindings[0].segments[1].remaining - 1.0).abs() < 1e-6);

    let mut t = Timeline::new(&p);
    let tok = t.play(&p, "roll").unwrap();
    // During intro (0.5s): even with 0.125s left (< fade_out 0.25s), no fade_out engages
    // because the following segment loops infinitely.
    let (samples, _, _) = advance(&mut t, &p, 0.375, None);
    assert_eq!(samples[0].weight, 1.);
    assert_eq!(t.snapshot(&p)["active"][0]["segment"], "roll");

    // Cross into hold and spin for 3.375s: stays in hold at weight 1.0 with cycle advancing
    // and walk's ranged notify [0.25, 0.75] currently open at segment_time = 0.375.
    let (samples, _, _) = advance(&mut t, &p, 3.5, None);
    assert_eq!(samples[0].weight, 1.);
    let active = &t.snapshot(&p)["active"][0];
    assert_eq!(active["segment"], "hold");
    assert_eq!(active["cycle"], 3);
    assert!((active["segment_time"].as_f64().unwrap() - 0.375).abs() < 1e-6);

    // Jump to outro: closes hold's open window, blends over 0.25s, and engages fade_out at end.
    t.jump(&p, tok, "outro").unwrap();
    let (samples, events, _) = advance(&mut t, &p, 0.125, None);
    assert!(events.iter().any(|e| e.edge == Edge::End && e.clip == 0));
    assert!(events.iter().any(|e| e.edge == Edge::Point && e.clip == 2));
    assert_eq!(samples.len(), 2);
    let (prev, curr, progress, total) = t.slot_blend_pair(0).unwrap();
    assert_eq!((prev.clip, curr.clip), (0, 2));
    assert!((progress - 0.5).abs() < 1e-6 && (total - 1.).abs() < 1e-6);

    // Advance to 0.875s of 1.0s outro -> remaining 0.125s / fade_out 0.25s = 0.5.
    let (samples, _, _) = advance(&mut t, &p, 0.75, None);
    assert!((samples[0].weight - 0.5).abs() < 1e-6);
    advance(&mut t, &p, 0.25, None);
    assert!(!t.cancel(&p, tok));
}

#[test]
fn branching_next_links_and_self_loops_resolve_and_validate() {
    let mut s = sequence();
    s.actions[0].fade_out = 0.25;
    s.actions[0].segments = serde_json::from_value(json!([
        {"name": "branch_a", "clip": "reverse", "next": "__end__"},
        {"name": "branch_b", "clip": "shot", "next": "repeat"},
        {"name": "repeat", "clip": "reverse", "blend": 0.125, "next": "repeat"}
    ]))
    .unwrap();
    let p = Program::compile(s.clone()).unwrap();
    let mut t = Timeline::new(&p);
    let tok = t.play(&p, "roll").unwrap();
    // roll (0.5s) -> branch_a (0.5s, next: "__end__") terminates cleanly without entering branch_b!
    advance(&mut t, &p, 0.875, None);
    assert_eq!(t.snapshot(&p)["active"][0]["segment"], "branch_a");
    let (samples, _, _) = advance(&mut t, &p, 0., None);
    assert!((samples[0].weight - 0.5).abs() < 1e-6);
    advance(&mut t, &p, 0.25, None);
    assert!(!t.cancel(&p, tok));

    // Jumping into branch_b flows into self-looping `repeat` indefinitely with no fade_out.
    let tok2 = t.play(&p, "roll").unwrap();
    t.jump(&p, tok2, "branch_b").unwrap();
    let (samples, _, _) = advance(&mut t, &p, 2.25, None);
    assert_eq!(t.snapshot(&p)["active"][0]["segment"], "repeat");
    assert_eq!(samples.last().unwrap().weight, 1.);
    assert!(t.cancel(&p, tok2));

    // Reject unknown next targets, reserved "__end__" segment name, and cross-segment section collisions.
    let invalid: &[fn(&mut GraphSource)] = &[
        |s| s.actions[0].segments[0].next = Some("ghost".into()),
        |s| s.actions[0].segments[0].name = "__end__".into(),
        |s| {
            s.actions[0].segments[0].sections = vec![Marker {
                name: "push".into(),
                time: 0.25,
            }];
        },
        |s| {
            s.actions[0].segments[0].sections = vec![Marker {
                name: "bad_time".into(),
                time: 1.5,
            }];
        },
        |s| {
            s.actions[0].segments[0].sections = vec![
                Marker {
                    name: "dup_a".into(),
                    time: 0.5,
                },
                Marker {
                    name: "dup_b".into(),
                    time: 0.5,
                },
            ];
        },
    ];
    for (i, mutate) in invalid.iter().enumerate() {
        let mut bad = s.clone();
        mutate(&mut bad);
        assert!(compile_actions(&bad).is_err(), "case {i}");
    }
}

#[test]
fn per_segment_sections_support_crossfade_and_unskewed_masked_blend_weights() {
    let mut s = sequence();
    s.masks = serde_json::from_value(json!([
        {"name": "upper", "branches": [{"bone": "spine", "weight": 0.5}]}
    ]))
    .unwrap();
    s.slots[0].mask = Some("upper".into());
    s.actions[0].segments = serde_json::from_value(json!([
        {
            "name": "combo", "clip": "roll", "blend": 0.25,
            "sections": [
                {"name": "entry", "time": 0.0},
                {"name": "mid_hit", "time": 0.5}
            ]
        },
        {
            "name": "finisher", "clip": "shot", "blend": 0.25,
            "sections": [
                {"name": "follow", "time": 0.5}
            ]
        }
    ]))
    .unwrap();
    let p = Program::compile(s).unwrap();
    let mut t = Timeline::new(&p);
    let tok = t.play(&p, "roll").unwrap();
    advance(&mut t, &p, 0.125, None);

    // Jump directly to a section on segment 1 with crossfade.
    t.jump(&p, tok, "mid_hit").unwrap();
    advance(&mut t, &p, 0.125, None);
    let active = &t.snapshot(&p)["active"][0];
    assert_eq!(active["segment"], "combo");
    assert_eq!(active["section"], "mid_hit");
    let (prev, curr, progress, total) = t.slot_blend_pair(0).unwrap();
    assert_eq!((prev.clip, curr.clip), (1, 1));
    assert!((progress - 0.5).abs() < 1e-6 && (total - 1.).abs() < 1e-6);

    // Intra-segment section jump inside segment 1 also crossfades smoothly.
    t.jump(&p, tok, "entry").unwrap();
    advance(&mut t, &p, 0.0625, None);
    let (_, _, progress2, _) = t.slot_blend_pair(0).unwrap();
    assert!((progress2 - 0.25).abs() < 1e-6);
    assert_eq!(t.snapshot(&p)["active"][0]["section"], "entry");

    // Jump to segment 2 section.
    t.jump(&p, tok, "follow").unwrap();
    advance(&mut t, &p, 0.125, None);
    assert_eq!(t.snapshot(&p)["active"][0]["segment"], "finisher");
    assert_eq!(t.snapshot(&p)["active"][0]["section"], "follow");

    // Verify masked crossfade weights have zero 0 < mask < 1 distortion.
    for w in [0.5_f32, 1.0] {
        for p_val in [0.25_f32, 0.5, 0.75] {
            for m in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
                let (w_prev, w_curr) = Timeline::masked_crossfade_weights(w, p_val, m);
                // Sequential blend of scalar base=1, prev=0, curr=0 -> effective base weight:
                let eff_base = (1. - w_curr) * (1. - w_prev);
                let eff_prev = (1. - w_curr) * w_prev;
                let eff_curr = w_curr;
                assert!((eff_base - (1. - m * w)).abs() < 1e-6);
                assert!((eff_prev - (m * w * (1. - p_val))).abs() < 1e-6);
                assert!((eff_curr - (m * w * p_val)).abs() < 1e-6);
            }
        }
    }
}
