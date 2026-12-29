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
    assert_eq!(edges(&events), [(roll, 0, Edge::Begin, 0, 0.125)]);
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
            (0, 1, Edge::Begin, 0, 0.25)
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
            (0, 2, Edge::Point, 0, 0.125)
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
            (token, 0, Edge::End, 0, 0.125)
        ]
    );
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
            (token, 1, Edge::End, 0, 0.75),
            (token, 0, Edge::Point, 1, 1.),
            (token, 1, Edge::Begin, 1, 1.25),
            (token, 2, Edge::Point, 1, 1.5),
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
    assert_eq!(advance(&mut t, &p, 0.5, Some(walk)).1.len(), 3);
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
            (0, 2, Edge::Point, 0, 0.375)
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
            (body, 0, Edge::Begin, 0, 0.125)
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
    assert_eq!(edges(&events), [(roll, 2, Edge::Point, 0, 0.)]);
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
        assert_eq!(parts, whole);
        assert_eq!(whole.iter().filter(|e| e.edge == Edge::Point).count(), 7);
        assert_eq!(t.snapshot(&p)["windows"].as_array().unwrap().len(), 2);
    }
}
