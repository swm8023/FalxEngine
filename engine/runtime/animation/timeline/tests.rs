use super::super::schema::Marker;
use super::*;
use crate::fileloader::uid::AssetUid;
use serde_json::json;

mod segments;

fn source() -> GraphSource {
    serde_json::from_value(json!({
        "uid": AssetUid([1; 16]),
        "clips": [
            {
                "name": "walk", "asset": AssetUid([2; 16]), "end": 1,
                "markers": [{"name":"left","time":0.25},{"name":"right","time":0.75}],
                "events": [
                    {"name":"step","time":0},
                    {"name":"foot","time":0.25,"end":0.75},
                    {"name":"toe","time":0.5}
                ],
                "motion": [{"time":0,"translation":[0,0,0]}, {"time":1,"translation":[0,0,1]}]
            },
            {
                "name":"roll", "asset":AssetUid([3; 16]), "start":2, "end":3, "looping":false,
                "events":[
                    {"name":"shield","time":0.125,"end":0.875},
                    {"name":"strike","time":0.375},
                    {"name":"settle","time":0.75}
                ],
                "motion": [{"time":0,"translation":[0,0,0]}, {"time":1,"translation":[0,0,2]}]
            },
            {
                "name":"shot", "asset":AssetUid([4; 16]), "start":4, "end":5, "looping":false,
                "events":[{"name":"fire","time":0}]
            }
        ],
        "initial":"move", "states":[{"name":"move","pose":{"kind":"clip","clip":"walk"}}],
        "slots":[{"name":"body"},{"name":"upper","additive":true}],
        "actions":[
            {
                "name":"roll","clip":"roll","slot":"body","priority":10,"fade_out":0.25,
                "blocks":["upper"],"cancel":[[0.625,0.875]],
                "sections":[{"name":"push","time":0.25},{"name":"recover","time":0.75}]
            },
            {"name":"fire","clip":"shot","slot":"upper","priority":1,"fade_in":0.5},
            {"name":"hit","clip":"shot","slot":"body","priority":11},
            {"name":"dodge","clip":"roll","slot":"body","priority":1}
        ]
    }))
    .unwrap()
}

fn advance(
    t: &mut Timeline,
    p: &Program,
    dt: f32,
    base: Option<Travel>,
) -> (Vec<Sample>, Vec<Event>, Option<Travel>) {
    let mut samples = vec![];
    let mut events = vec![];
    let motion = t.step(p, dt, base, &mut samples, &mut events).unwrap();
    (samples, events, motion)
}

fn edges(events: &[Event]) -> Vec<(u64, usize, Edge, i64, f32)> {
    events
        .iter()
        .map(|e| (e.token, e.notify, e.edge, e.cycle, e.offset))
        .collect()
}

#[test]
fn rejects_ambiguous_or_out_of_range_action_data_before_playback() {
    let s = source();
    let plan = compile_actions(&s).unwrap();
    let bytes = serde_json::to_vec(&plan).unwrap();
    assert_eq!(serde_json::from_slice::<ActionPlan>(&bytes).unwrap(), plan);
    let invalid: &[fn(&mut GraphSource)] = &[
        |s| s.actions.push(s.actions[0].clone()),
        |s| s.actions[0].slot = "ghost".into(),
        |s| s.actions[0].clip.clear(),
        |s| s.actions[0].blocks.push("ghost".into()),
        |s| s.actions[0].blocks.push("body".into()),
        |s| s.actions[0].sections[1].name = "push".into(),
        |s| s.actions[0].sections[0].time = 1.5,
        |s| s.actions[0].fade_in = f32::NAN,
        |s| s.actions[0].fade_out = -1.,
        |s| s.actions[0].cancel[0] = [0.5, 0.5],
        |s| s.actions[0].cancel[0] = [0., 1.1],
        |s| s.clips[0].markers[0].time = -1.,
        |s| s.clips[0].events[1].end = Some(0.25),
        |s| s.clips[0].events[1].time = f32::INFINITY,
        |s| s.clips[0].events[1].socket = Some("unknown".into()),
    ];
    for (i, invalidate) in invalid.iter().enumerate() {
        let mut bad = s.clone();
        invalidate(&mut bad);
        assert!(compile_actions(&bad).is_err(), "case {i}");
    }
}

#[test]
fn blocks_until_recovery_then_releases_motion_and_closes_once_before_fire() {
    let p = Program::compile(source()).unwrap();
    let mut t = Timeline::new(&p);
    let roll = t.play(&p, "roll").unwrap();
    let (samples, events, motion) = advance(&mut t, &p, 0.25, None);
    assert_eq!(
        samples,
        [Sample {
            clip: 1,
            slot: Some(0),
            time: 2.25,
            weight: 1.
        }]
    );
    assert_eq!(
        edges(&events),
        [
            (roll, 0, Edge::Begin, 0, 0.125),
            (roll, 0, Edge::Tick, 0, 0.25)
        ]
    );
    assert!((events[1].progress - (1. / 6.)).abs() < 1e-6);
    assert!((events[1].dt - 0.125).abs() < 1e-6);
    assert_eq!(
        motion,
        Some(Travel {
            clip: 1,
            from: 0.,
            to: 0.25,
            entered: true
        })
    );
    assert!(t.play(&p, "fire").is_err());
    assert!(t.play(&p, "dodge").is_err());
    assert!(t.jump(&p, roll, "missing").is_err());
    let base = Travel {
        clip: 0,
        from: 0.,
        to: 0.375,
        entered: true,
    };
    let (_, events, motion) = advance(&mut t, &p, 0.375, Some(base));
    assert_eq!(motion.unwrap().clip, 1);
    assert_eq!(
        edges(&events),
        [
            (0, 0, Edge::Point, 0, 0.),
            (roll, 1, Edge::Point, 0, 0.125),
            (0, 1, Edge::Begin, 0, 0.25),
            (0, 1, Edge::Tick, 0, 0.375),
            (roll, 0, Edge::Tick, 0, 0.375)
        ]
    );
    let fire = t.play(&p, "fire").unwrap();
    assert_ne!(fire, roll);
    assert!(!t.cancel(&p, roll));
    assert!(t.jump(&p, roll, "push").is_err());
    assert!(advance(&mut t, &p, 0., None).1.is_empty());
    let base = Travel {
        clip: 0,
        from: 0.375,
        to: 0.5,
        entered: false,
    };
    let (samples, events, motion) = advance(&mut t, &p, 0.125, Some(base));
    assert_eq!(motion, Some(base));
    assert_eq!(
        samples,
        [
            Sample {
                clip: 1,
                slot: Some(0),
                time: 2.625,
                weight: 0.5
            },
            Sample {
                clip: 2,
                slot: Some(1),
                time: 4.125,
                weight: 0.25
            }
        ]
    );
    assert_eq!(
        edges(&events),
        [
            (roll, 0, Edge::End, 0, 0.),
            (fire, 0, Edge::Point, 0, 0.),
            (0, 2, Edge::Point, 0, 0.125),
            (0, 1, Edge::Tick, 0, 0.125)
        ]
    );
    let (_, events, _) = advance(&mut t, &p, 0.5, None);
    assert_eq!(edges(&events), [(0, 1, Edge::End, 0, 0.)]);
    assert!(t.cancel(&p, fire));
    assert!(!t.cancel(&p, fire));
}

#[test]
fn priority_preempts_a_locked_slot_and_stale_tokens_cannot_stop_replays() {
    let p = Program::compile(source()).unwrap();
    let mut t = Timeline::new(&p);
    let old = t.play(&p, "roll").unwrap();
    advance(&mut t, &p, 0.25, None);
    let hit = t.play(&p, "hit").unwrap();
    assert!(!t.cancel(&p, old));
    let (_, events, _) = advance(&mut t, &p, 1., None);
    assert_eq!(
        edges(&events),
        [(old, 0, Edge::End, 0, 0.), (hit, 0, Edge::Point, 0, 0.)]
    );
    assert!(!t.cancel(&p, hit));
    let new = t.play(&p, "roll").unwrap();
    assert_ne!(old, new);
    assert!(!t.cancel(&p, old));
    advance(&mut t, &p, 0.25, None);
    assert!(t.cancel(&p, new));
    assert!(!t.cancel(&p, new));
    assert_eq!(
        edges(&advance(&mut t, &p, 1., None).1),
        [(new, 0, Edge::End, 0, 0.)]
    );
    assert!(advance(&mut t, &p, 1., None).1.is_empty());
}

#[test]
fn jump_skips_points_enters_containing_window_and_moves_from_destination() {
    let p = Program::compile(source()).unwrap();
    let mut t = Timeline::new(&p);
    let token = t.play(&p, "roll").unwrap();
    t.jump(&p, token, "recover").unwrap();
    let (samples, events, motion) = advance(&mut t, &p, 0., None);
    assert_eq!(samples[0].time, 2.75);
    assert!(events.is_empty() && motion.is_none());
    let (samples, events, motion) = advance(&mut t, &p, 0.125, None);
    assert_eq!(
        motion,
        Some(Travel {
            clip: 1,
            from: 0.75,
            to: 0.875,
            entered: true
        })
    );
    assert_eq!(
        edges(&events),
        [
            (token, 0, Edge::Begin, 0, 0.),
            (token, 2, Edge::Point, 0, 0.),
            (token, 0, Edge::Tick, 0, 0.125),
            (token, 0, Edge::End, 0, 0.125)
        ]
    );
    assert_eq!(events[2].progress, 1.);
    assert!((events[2].dt - 0.125).abs() < 1e-6);
    assert_eq!(samples[0].weight, 0.5);
    assert!(t.play(&p, "fire").is_err());
    assert!(advance(&mut t, &p, 0.25, None).1.is_empty());
    assert!(!t.cancel(&p, token));
}

#[test]
fn loops_emit_entry_and_both_edges_in_order_without_replaying_boundaries() {
    let mut s = source();
    s.actions[3].clip = "walk".into();
    let p = Program::compile(s).unwrap();
    let mut t = Timeline::new(&p);
    let token = t.play(&p, "dodge").unwrap();
    let (samples, events, motion) = advance(&mut t, &p, 2., None);
    assert_eq!(t.motion_spans(), motion.as_slice());
    assert_eq!(
        motion,
        Some(Travel {
            clip: 0,
            from: 0.,
            to: 2.,
            entered: true
        })
    );
    assert_eq!(samples[0].time, 0.);
    assert_eq!(
        edges(&events),
        [
            (token, 0, Edge::Point, 0, 0.),
            (token, 1, Edge::Begin, 0, 0.25),
            (token, 2, Edge::Point, 0, 0.5),
            (token, 1, Edge::Tick, 0, 0.75),
            (token, 1, Edge::End, 0, 0.75),
            (token, 0, Edge::Point, 1, 1.),
            (token, 1, Edge::Begin, 1, 1.25),
            (token, 2, Edge::Point, 1, 1.5),
            (token, 1, Edge::Tick, 1, 1.75),
            (token, 1, Edge::End, 1, 1.75),
            (token, 0, Edge::Point, 2, 2.)
        ]
    );
    assert_eq!(t.snapshot(&p)["markers"].as_array().unwrap().len(), 4);
    assert!(advance(&mut t, &p, 0., None).1.is_empty());
    assert!(t.motion_spans().is_empty());
    assert_eq!(t.snapshot(&p)["markers"], json!([]));
    assert_eq!(
        edges(&advance(&mut t, &p, 0.25, None).1),
        [(token, 1, Edge::Begin, 2, 0.25)]
    );
}

#[test]
fn reverse_crossings_swap_window_edges_and_count_signed_cycles() {
    let mut s = source();
    s.actions[3].clip = "walk".into();
    s.clips[0].speed = -2.;
    let p = Program::compile(s).unwrap();
    let mut t = Timeline::new(&p);
    let token = t.play(&p, "dodge").unwrap();
    let (samples, events, motion) = advance(&mut t, &p, 0.625, None);
    assert_eq!(samples[0].time, 0.75);
    assert_eq!(
        motion,
        Some(Travel {
            clip: 0,
            from: 1.,
            to: -0.25,
            entered: true
        })
    );
    assert_eq!(
        edges(&events),
        [
            (token, 1, Edge::Begin, 0, 0.125),
            (token, 2, Edge::Point, 0, 0.25),
            (token, 1, Edge::Tick, 0, 0.375),
            (token, 1, Edge::End, 0, 0.375),
            (token, 0, Edge::Point, 0, 0.5),
            (token, 1, Edge::Begin, -1, 0.625)
        ]
    );
    assert!(t.cancel(&p, token));
    assert_eq!(
        edges(&advance(&mut t, &p, 0.5, None).1),
        [(token, 1, Edge::End, -1, 0.)]
    );
}

#[test]
fn changing_base_closes_old_window_and_resumes_only_the_new_leader() {
    let p = Program::compile(source()).unwrap();
    let mut t = Timeline::new(&p);
    let walk = Travel {
        clip: 0,
        from: 0.,
        to: 0.5,
        entered: true,
    };
    assert_eq!(advance(&mut t, &p, 0.5, Some(walk)).1.len(), 4);
    let change = Travel {
        clip: 1,
        from: 0.375, // The new leader has a point here. Do not replay it.
        to: 0.75,
        entered: false,
    };
    let (_, events, _) = advance(&mut t, &p, 0.375, Some(change));
    assert_eq!(
        edges(&events),
        [
            (0, 1, Edge::End, 0, 0.),
            (0, 0, Edge::Begin, 0, 0.),
            (0, 2, Edge::Point, 0, 0.375),
            (0, 0, Edge::Tick, 0, 0.375)
        ]
    );
    assert_eq!(events[0].clip, 0);
    assert_eq!(events[1].clip, 1);
    assert_eq!(
        edges(&advance(&mut t, &p, 0.25, None).1),
        [(0, 0, Edge::End, 0, 0.)]
    );
    assert!(advance(&mut t, &p, 0.25, None).1.is_empty());
}

#[test]
fn rejected_multi_slot_request_leaves_every_incumbent_playing() {
    let mut s = source();
    s.actions[1].priority = 20;
    let p = Program::compile(s).unwrap();
    let mut t = Timeline::new(&p);
    let body = t.play(&p, "dodge").unwrap();
    let upper = t.play(&p, "fire").unwrap();
    assert!(t.play(&p, "roll").is_err());
    let (samples, events, _) = advance(&mut t, &p, 0.25, None);
    assert_eq!((samples[0].slot, samples[1].slot), (Some(0), Some(1)));
    assert_eq!(
        edges(&events),
        [
            (upper, 0, Edge::Point, 0, 0.),
            (body, 0, Edge::Begin, 0, 0.125),
            (body, 0, Edge::Tick, 0, 0.25)
        ]
    );
    assert!(t.cancel(&p, body));
    assert!(t.cancel(&p, upper));

    // An explicit cross-slot block applies even to a higher-priority layer.
    t.play(&p, "roll").unwrap();
    assert!(t.play(&p, "fire").is_err());
    advance(&mut t, &p, 0.625, None);
    assert!(t.play(&p, "fire").is_ok());
}

#[test]
fn seeking_within_a_window_keeps_it_open_until_the_first_real_exit() {
    let mut s = source();
    s.actions[0].sections.push(Marker {
        name: "done".into(),
        time: 0.9375,
    });
    let p = Program::compile(s).unwrap();
    let mut t = Timeline::new(&p);
    let roll = t.play(&p, "roll").unwrap();
    advance(&mut t, &p, 0.25, None);
    t.jump(&p, roll, "recover").unwrap();
    let (_, events, _) = advance(&mut t, &p, 0.0625, None);
    assert_eq!(
        edges(&events),
        [
            (roll, 2, Edge::Point, 0, 0.),
            (roll, 0, Edge::Tick, 0, 0.0625)
        ]
    );
    assert_eq!(t.snapshot(&p)["active"][0]["section"], "recover");
    t.jump(&p, roll, "done").unwrap();
    assert!(t.cancel(&p, roll));
    assert_eq!(
        edges(&advance(&mut t, &p, 0.5, None).1),
        [(roll, 0, Edge::End, 0, 0.)]
    );
}

#[test]
fn overshooting_a_reversed_one_shot_keeps_real_offsets_and_final_motion() {
    let mut s = source();
    s.clips[1].speed = -2.;
    let p = Program::compile(s).unwrap();
    let mut t = Timeline::new(&p);
    let token = t.play(&p, "roll").unwrap();
    let (_, events, motion) = advance(&mut t, &p, 1., None);
    assert_eq!(
        motion,
        Some(Travel {
            clip: 1,
            from: 1.,
            to: 0.,
            entered: true
        })
    );
    assert_eq!(
        edges(&events),
        [
            (token, 0, Edge::Begin, 0, 0.0625),
            (token, 2, Edge::Point, 0, 0.125),
            (token, 1, Edge::Point, 0, 0.3125),
            (token, 0, Edge::Tick, 0, 0.4375),
            (token, 0, Edge::End, 0, 0.4375)
        ]
    );
    assert!(!t.cancel(&p, token));
    let (samples, events, motion) = advance(&mut t, &p, 1., None);
    assert!(samples.is_empty() && events.is_empty() && motion.is_none());
}

#[test]
fn points_and_windows_on_exact_seams_do_not_depend_on_step_size() {
    for speed in [-1., 1.] {
        let mut s = source();
        s.clips[0].speed = speed;
        s.actions[3].clip = "walk".into();
        s.clips[0].events = serde_json::from_value(json!([
            {"name":"full","time":0,"end":1},
            {"name":"seam","time":0},
            {"name":"start","time":0,"end":0.25},
            {"name":"end","time":0.25,"end":1},
            {"name":"last","time":1}
        ]))
        .unwrap();
        let p = Program::compile(s).unwrap();
        let mut t = Timeline::new(&p);
        t.play(&p, "dodge").unwrap();
        let whole = advance(&mut t.clone(), &p, 3., None).1;
        let mut parts = vec![];
        for i in 0..12 {
            let (_, mut events, _) = advance(&mut t, &p, 0.25, None);
            for e in &mut events {
                e.offset += i as f32 * 0.25;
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
        assert_eq!(whole.iter().filter(|e| e.edge == Edge::Point).count(), 7);
        assert_eq!(t.snapshot(&p)["windows"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn notify_state_tick_tracks_progress_dt_reverse_and_coalesces_slot_cuts() {
    // 1. Forward ranged notify stepped in 4 equal increments reports monotonic progress and exact dt.
    let mut s = source();
    s.clips[1].events = serde_json::from_value(json!([
        {"name": "charge", "time": 0.25, "end": 0.75}
    ]))
    .unwrap();
    let p = Program::compile(s.clone()).unwrap();
    let mut t = Timeline::new(&p);
    let tok = t.play(&p, "roll").unwrap();
    let mut ticks = Vec::new();
    let mut begins = 0;
    let mut ends = 0;
    for _ in 0..8 {
        let (_, events, _) = advance(&mut t, &p, 0.125, None);
        for e in events {
            match e.edge {
                Edge::Begin => {
                    assert_eq!((e.progress, e.dt), (0., 0.));
                    begins += 1;
                }
                Edge::End => {
                    assert_eq!((e.progress, e.dt), (0., 0.));
                    ends += 1;
                }
                Edge::Tick => ticks.push((e.progress, e.dt)),
                Edge::Point => {}
            }
        }
    }
    assert_eq!((begins, ends), (1, 1));
    assert_eq!(ticks.len(), 4);
    for (i, &(progress, dt)) in ticks.iter().enumerate() {
        let expected = (i + 1) as f32 / 4.;
        assert!((progress - expected).abs() < 1e-6, "{i}: {progress}");
        assert!((dt - 0.125).abs() < 1e-6, "{i}: {dt}");
    }
    assert!(!t.cancel(&p, tok));

    // 2. Reverse playback still advances progress monotonically from 0 -> 1 with wall-clock dt.
    let mut rev = s.clone();
    rev.clips[1].speed = -2.;
    let p_rev = Program::compile(rev).unwrap();
    let mut t_rev = Timeline::new(&p_rev);
    t_rev.play(&p_rev, "roll").unwrap();
    let mut rev_ticks = Vec::new();
    for _ in 0..8 {
        let (_, events, _) = advance(&mut t_rev, &p_rev, 0.0625, None);
        for e in events {
            if e.edge == Edge::Tick {
                rev_ticks.push((e.progress, e.dt));
            }
        }
    }
    assert_eq!(rev_ticks.len(), 4);
    for (i, &(progress, dt)) in rev_ticks.iter().enumerate() {
        let expected = (i + 1) as f32 / 4.;
        assert!((progress - expected).abs() < 1e-6, "{i}: {progress}");
        assert!((dt - 0.0625).abs() < 1e-6, "{i}: {dt}");
    }

    // 3. An unrelated upper-slot action ending mid-step must coalesce Tick into ONE event.
    let mut cut = s;
    cut.actions[0].blocks.clear();
    cut.clips[2].end = 4.5; // 0.5s shot finishes right in the middle of roll's [0.25, 0.75] window.
    let p_cut = Program::compile(cut).unwrap();
    let mut t_cut = Timeline::new(&p_cut);
    let roll = t_cut.play(&p_cut, "roll").unwrap();
    t_cut.play(&p_cut, "fire").unwrap();
    let (_, events, _) = advance(&mut t_cut, &p_cut, 1., None);
    let roll_ticks: Vec<_> = events
        .iter()
        .filter(|e| e.token == roll && e.edge == Edge::Tick)
        .collect();
    assert_eq!(roll_ticks.len(), 1);
    assert!((roll_ticks[0].progress - 1.).abs() < 1e-6);
    assert!((roll_ticks[0].dt - 0.5).abs() < 1e-6);
    assert!((roll_ticks[0].offset - 0.75).abs() < 1e-6);
}

#[test]
fn play_with_rate_scales_clip_speed_events_fades_and_rejects_invalid_rates() {
    let p = Program::compile(source()).unwrap();
    let mut t = Timeline::new(&p);
    for bad in [0., -1., f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(t.play_with_rate(&p, "roll", bad).is_err());
    }
    let fast = t.play_with_rate(&p, "roll", 2.).unwrap();
    // Invalid rate request must not consume tokens or disturb the running action.
    assert!(t.play_with_rate(&p, "hit", 0.).is_err());
    assert_eq!(t.snapshot(&p)["active"][0]["rate"], 2.);
    // At 2x rate, 1.0s roll completes in 0.5s wall time; fade_out = 0.25s starts at 0.25s.
    let (samples, events, motion) = advance(&mut t, &p, 0.375, None);
    assert_eq!(
        motion,
        Some(Travel {
            clip: 1,
            from: 0.,
            to: 0.75,
            entered: true
        })
    );
    // Remaining wall time = 0.125s, fade_out = 0.25s => weight = 0.5.
    assert!((samples[0].weight - 0.5).abs() < 1e-5);
    let tick = events.iter().find(|e| e.edge == Edge::Tick).unwrap();
    // Active window [0.125, 0.875]: covered [0.125, 0.75] = 0.625 clip s = 0.3125 wall s.
    assert!((tick.dt - 0.3125).abs() < 1e-5);
    assert!((tick.progress - (0.625 / 0.75)).abs() < 1e-5);
    let begin = events.iter().find(|e| e.edge == Edge::Begin).unwrap();
    assert!((begin.offset - 0.0625).abs() < 1e-5);
    advance(&mut t, &p, 0.125, None);
    assert!(!t.cancel(&p, fast));
}

#[test]
fn dynamic_3d_warping_supports_xyz_yaw_multi_window_retarget_motion_bone_and_segments() {
    use super::super::motion::motion_delta;
    use glam::Vec3;

    let near = |a: Motion, b: Motion| {
        assert!(
            Vec3::from(a.translation).distance(b.translation.into()) < 1e-4
                && (a.yaw - b.yaw).abs() < 1e-4,
            "{a:?} != {b:?}"
        );
    };

    // 1. 3D XYZ + Yaw warping preserves authored arc when target.y == authored.y and warps Y otherwise.
    let mut s = source();
    s.clips[1].motion = serde_json::from_value(json!([
        {"time": 0.0, "translation": [0.0, 0.0, 0.0], "yaw": 0.0},
        {"time": 0.5, "translation": [0.0, 0.5, 1.0], "yaw": 0.25},
        {"time": 1.0, "translation": [0.0, 0.25, 2.0], "yaw": 0.5}
    ]))
    .unwrap();
    let p = Program::compile(s.clone()).unwrap();
    let target_3d = Motion {
        translation: [1.25, 1.5, 2.75],
        yaw: 0.875,
    };
    let mut t = Timeline::new(&p);
    t.play_warped(&p, "roll", target_3d, 0.25, 0.75).unwrap();
    let mut acc = Motion::default();
    for _ in 0..6 {
        advance(&mut t, &p, 0.125, None);
        let span = t.motion_spans()[0];
        let delta = t
            .eval_warped_span(&p, 0)
            .unwrap_or_else(|| motion_delta(&p.source.clips[1], span.from, span.to));
        acc = acc.compose(delta);
    }
    near(acc, target_3d);

    // Preserving authored Y: setting target.y == authored_y(0.75) leaves mid-arc Y identical.
    let authored_at_075 = motion_delta(&p.source.clips[1], 0., 0.75);
    let preserve_y = Motion {
        translation: [1.0, authored_at_075.translation[1], 3.0],
        yaw: 0.5,
    };
    let mut t_y = Timeline::new(&p);
    t_y.play_warped(&p, "roll", preserve_y, 0.25, 0.75).unwrap();
    advance(&mut t_y, &p, 0.5, None);
    let mid = t_y.eval_warped_span(&p, 0).unwrap();
    assert!((mid.translation[1] - 0.5).abs() < 1e-5);

    // 2. Multi-window warping: coarse step matches split steps and reaches both targets accurately.
    let w1 = Motion {
        translation: [0.5, 0.75, 1.25],
        yaw: 0.375,
    };
    let w2 = Motion {
        translation: [1.5, 0.25, 3.0],
        yaw: 1.0,
    };
    let mut coarse = Timeline::new(&p);
    coarse
        .play_warped_windows(&p, "roll", &[(w1, 0.125, 0.375), (w2, 0.5, 0.875)])
        .unwrap();
    advance(&mut coarse, &p, 1., None);
    let coarse_total = coarse.eval_warped_span(&p, 0).unwrap();

    let mut split = Timeline::new(&p);
    let tok = split.play_warped(&p, "roll", w1, 0.125, 0.375).unwrap();
    // Overlapping window rejected cleanly.
    assert!(split.add_warp_window(&p, tok, w2, 0.25, 0.875).is_err());
    split.add_warp_window(&p, tok, w2, 0.5, 0.875).unwrap();
    let mut split_total = Motion::default();
    let mut at_w1 = Motion::default();
    let mut at_w2 = Motion::default();
    for step in 1..=8 {
        advance(&mut split, &p, 0.125, None);
        let span = split.motion_spans()[0];
        let part = split
            .eval_warped_span(&p, 0)
            .unwrap_or_else(|| motion_delta(&p.source.clips[1], span.from, span.to));
        split_total = split_total.compose(part);
        if step == 3 {
            at_w1 = split_total;
        }
        if step == 7 {
            at_w2 = split_total;
        }
    }
    near(at_w1, w1);
    near(at_w2, w2);
    near(coarse_total, split_total);

    // 3. Live update_warp_target mid-window smoothly reaches moved target and keeps window 2 accurate.
    let w1_moved = Motion {
        translation: [0.875, 1.125, 1.625],
        yaw: 0.625,
    };
    let mut live = Timeline::new(&p);
    let live_tok = live
        .play_warped_windows(&p, "roll", &[(w1, 0.0, 0.5), (w2, 0.625, 0.875)])
        .unwrap();
    let mut pos = Motion::default();
    for step in 1..=7 {
        advance(&mut live, &p, 0.125, None);
        let span = live.motion_spans()[0];
        let part = live
            .eval_warped_span(&p, 0)
            .unwrap_or_else(|| motion_delta(&p.source.clips[1], span.from, span.to));
        pos = pos.compose(part);
        if step == 2 {
            // Mid-window target shift at t=0.25; must not reset playback or jump backwards.
            live.update_warp_target(live_tok, w1_moved).unwrap();
        }
        if step == 4 {
            near(pos, w1_moved);
        }
        if step == 7 {
            near(pos, w2);
        }
    }
    // No windows left after 0.875s -> update_warp_target rejects cleanly.
    assert!(live.update_warp_target(live_tok, w2).is_err());

    // 4. motion_bone clip warping via Window::new_with_authored + eval_warped_span_with closure.
    let mut bone_src = source();
    bone_src.clips[1].motion.clear();
    bone_src.clips[1].motion_bone = Some("hip".into());
    let p_bone = Program::compile(bone_src).unwrap();
    let bone_sampler = |t: f32| Motion {
        translation: [0., 0.5 * (t * std::f32::consts::PI).sin(), 2. * t],
        yaw: 0.4 * t,
    };
    let authored_end = bone_sampler(0.).inverse().compose(bone_sampler(0.75));
    let bone_goal = Motion {
        translation: [0.75, 1.25, 2.5],
        yaw: 0.875,
    };
    let window =
        Window::new_with_authored(&p_bone.source.clips[1], authored_end, bone_goal, 0.25, 0.75)
            .unwrap();
    let mut t_bone = Timeline::new(&p_bone);
    t_bone
        .play_with_windows(&p_bone, "roll", 1., vec![window])
        .unwrap();
    let mut bone_acc = Motion::default();
    for _ in 0..6 {
        advance(&mut t_bone, &p_bone, 0.125, None);
        let span = t_bone.motion_spans()[0];
        let part = t_bone
            .eval_warped_span_with(0, bone_sampler)
            .unwrap_or_else(|| {
                bone_sampler(span.from as f32)
                    .inverse()
                    .compose(bone_sampler(span.to as f32))
            });
        bone_acc = bone_acc.compose(part);
    }
    near(bone_acc, bone_goal);

    // 5. Multi-segment action warping on segment 1 leaves segment 0 unwarped and warps segment 1.
    let mut multi = s;
    multi.actions[0].segments = serde_json::from_value(json!([
        {"name": "vault", "clip": "roll"}
    ]))
    .unwrap();
    let p_multi = Program::compile(multi).unwrap();
    let mut t_multi = Timeline::new(&p_multi);
    let mtok = t_multi.play(&p_multi, "roll").unwrap();
    let vault_goal = Motion {
        translation: [0.5, 1.5, 2.5],
        yaw: 0.625,
    };
    t_multi
        .add_warp_window_on_segment(&p_multi, mtok, 1, vault_goal, 0.0, 1.0)
        .unwrap();
    advance(&mut t_multi, &p_multi, 1., None);
    assert!(!t_multi.has_warped_spans());
    advance(&mut t_multi, &p_multi, 1., None);
    assert!(t_multi.has_warped_span(0));
    near(t_multi.eval_warped_span(&p_multi, 0).unwrap(), vault_goal);
}

#[test]
fn weighted_root_motion_blends_blendspace_and_fading_action_slots() {
    use super::super::motion::motion_delta;
    use super::super::schema::RootMotionBlend;

    // WinnerTakesAll keeps weighted_motion_spans empty.
    let p_wta = Program::compile(source()).unwrap();
    let mut t_wta = Timeline::new(&p_wta);
    advance(
        &mut t_wta,
        &p_wta,
        0.25,
        Some(Travel {
            clip: 0,
            from: 0.,
            to: 0.25,
            entered: true,
        }),
    );
    assert!(t_wta.weighted_motion_spans().is_empty());

    // Weighted mode blends simultaneous base samples (e.g. BlendSpace walk + run).
    let mut s = source();
    s.root_motion_blend = RootMotionBlend::Weighted;
    s.actions[0].fade_in = 0.5;
    s.actions[0].blocks.clear();
    let p = Program::compile(s).unwrap();
    let mut t = Timeline::new(&p);

    let mut samples = vec![
        Sample {
            clip: 0, // walk: 1 m/s along +Z
            time: 0.25,
            weight: 0.6,
            slot: None,
        },
        Sample {
            clip: 1, // roll: 2 m/s along +Z (start=2, end=3)
            time: 2.25,
            weight: 0.4,
            slot: None,
        },
    ];
    let mut events = Vec::new();
    let base = Travel {
        clip: 0,
        from: 0.,
        to: 0.25,
        entered: true,
    };
    t.step(&p, 0.25, Some(base), &mut samples, &mut events)
        .unwrap();
    assert_eq!(t.weighted_motion_spans().len(), 2);
    let contribs: Vec<_> = t
        .weighted_motion_spans()
        .iter()
        .map(|&(tr, w)| (motion_delta(&p.source.clips[tr.clip], tr.from, tr.to), w))
        .collect();
    let blended = Motion::blend_weighted(&contribs);
    // 0.6 * 0.25 + 0.4 * 0.5 = 0.35
    assert!((blended.translation[2] - 0.35).abs() < 1e-5, "{blended:?}");

    // Fading-in override body action (weight 0.5) blends 50/50 with base walk;
    // non-motion upper-body action ("fire") does not dilute base root motion.
    t.play(&p, "roll").unwrap();
    t.play(&p, "fire").unwrap();
    let mut samples = vec![Sample {
        clip: 0,
        time: 0.5,
        weight: 1.,
        slot: None,
    }];
    events.clear();
    let base = Travel {
        clip: 0,
        from: 0.25,
        to: 0.5,
        entered: false,
    };
    t.step(&p, 0.25, Some(base), &mut samples, &mut events)
        .unwrap();
    let spans = t.weighted_motion_spans();
    assert_eq!(spans.len(), 2);
    assert!((spans[0].1 - 0.5).abs() < 1e-5 && (spans[1].1 - 0.5).abs() < 1e-5);
    let contribs: Vec<_> = spans
        .iter()
        .map(|&(tr, w)| (motion_delta(&p.source.clips[tr.clip], tr.from, tr.to), w))
        .collect();
    let blended = Motion::blend_weighted(&contribs);
    // 0.5 * 0.25 (walk) + 0.5 * 0.5 (roll) = 0.375
    assert!((blended.translation[2] - 0.375).abs() < 1e-5, "{blended:?}");
}
