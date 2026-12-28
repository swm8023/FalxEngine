//! Independent scalar reference, scheduled boundary checks and isolated Release comparison.
use super::rules::{Intent, LodRule, LodRuleTable, RuleEdit};
use super::*;

fn tower_world() -> (World, Entity) {
    let mut world = World::new(crate::foundation::WorldId(92));
    world.ecs.init_resource::<LodRuleTable>();
    let entity = world
        .ecs
        .spawn(LodCutNode {
            own_center: Vec3::ZERO,
            own_radius: 1.,
            use_live_transform: false,
            parent_group_id: None,
            represents_group: None,
            metric: LodMetric::Distance,
            entry_lod: 0,
            target_lod: None,
            active_lod: None,
            reported_ready_as_child: false,
            reported_ready_as_proxy: false,
            max_range: 300.,
            leased_lods: SmallVec::new(),
            tiers: [30., 80., 160., 300.]
                .into_iter()
                .enumerate()
                .map(|(i, t)| LodTierRef {
                    mesh: AssetUid([1 + i as u8; 16]),
                    materials: Box::default(),
                    use_renderer_mesh: false,
                    use_renderer_materials: false,
                    enter_threshold: t,
                    exit_threshold: t * 1.1,
                    preload_margin: 0.,
                })
                .collect(),
        })
        .id();
    world
        .ecs
        .resource_mut::<LodRuleTable>()
        .queue(RuleEdit::Mount {
            entity,
            source: 1,
            max_range: 300.,
            scale: 2.,
            rule: LodRule::new(LodMetric::Distance, 0, 0.1, 0.15, &[30., 80., 160., 300.]).unwrap(),
        });
    (world, entity)
}

#[test]
fn leaf_window_tracks_its_parent_not_unrelated_group_edits() {
    let (mut world, e) = tower_world();
    world.ecs.get_mut::<LodCutNode>(e).unwrap().parent_group_id = Some(7);
    let mut groups = GroupResidencyTable::default();
    for group_id in [7, 8] {
        groups.states.push(GroupResidencyState::from_desc(
            &GroupDesc {
                group_id,
                parent_group_id: None,
                center: [0.; 3],
                radius: 1.,
                metric: LodMetric::Distance,
                enter_threshold: 10.,
                exit_threshold: 12.,
                total_children: 1,
                proxy_section: None,
                data_layers: vec![],
            },
            &HashSet::new(),
        ));
    }
    groups.reindex();
    world.ecs.insert_resource(groups);
    world
        .ecs
        .insert_resource(StreamingSources(smallvec::smallvec![([700., 0., 0.], 1.)]));
    let store = AssetStore::default();
    let mut mgr = AssetLifecycleManager::default();
    let mut frame = |world: &mut World| {
        step_lod_residency_and_cut(world, &store, &mut mgr);
        world.ecs.get::<LodCutNode>(e).unwrap().target_lod
    };
    assert_eq!(frame(&mut world), None);
    assert_eq!(frame(&mut world), None);
    for (id, expect, reads) in [(8, None, 0), (7, Some(0), 1)] {
        world
            .ecs
            .resource_mut::<GroupResidencyTable>()
            .get_mut(id)
            .unwrap()
            .manual_pin_count = 1;
        assert_eq!(frame(&mut world), expect);
        let stats = world.ecs.resource::<BindingStats>();
        assert_eq!(stats.lod_rule_reads, reads);
        assert_eq!(stats.lod_reused, 1 - reads);
    }
}

#[test]
fn indexed_window_motion_and_gates() {
    let (mut world, e) = tower_world();
    let store = AssetStore::default();
    let mut mgr = AssetLifecycleManager::default();
    let mut frame = |w: &mut World, x: f32| {
        w.ecs.insert_resource(StreamingSources(smallvec::smallvec![
            ([x, 0., 0.], 1.),
            ([500., 0., 0.], 1.)
        ]));
        step_lod_residency_and_cut(w, &store, &mut mgr);
        w.ecs.get::<LodCutNode>(e).unwrap().target_lod
    };
    assert_eq!(frame(&mut world, 120.), Some(1));
    frame(&mut world, 120.);
    assert_eq!(frame(&mut world, 121.), Some(1));
    assert_eq!(world.ecs.resource::<BindingStats>().lod_reused, 1);
    assert_eq!(world.ecs.resource::<BindingStats>().lod_rule_reads, 0);
    world
        .ecs
        .get_mut::<LodCutNode>(e)
        .unwrap()
        .use_live_transform = true;
    world.ecs.entity_mut(e).insert(WorldTransform::default());
    frame(&mut world, 121.);
    frame(&mut world, 121.);
    world
        .ecs
        .get_mut::<WorldTransform>(e)
        .unwrap()
        .model
        .w_axis
        .x = 1.;
    assert_eq!(frame(&mut world, 121.), Some(1));
    assert_eq!(world.ecs.resource::<BindingStats>().lod_reused, 1);
    world
        .ecs
        .get_mut::<WorldTransform>(e)
        .unwrap()
        .model
        .w_axis
        .x = 0.;
    assert_eq!(frame(&mut world, 60.), Some(0));
    assert_eq!(frame(&mut world, 60.0_f32.next_up()), Some(1));
    world.ecs.insert_resource(RenderViewLayers {
        primary: 0,
        shadow: 0,
        reflection: 0,
    });
    assert_eq!(frame(&mut world, 61.), None);
    world.ecs.insert_resource(RenderViewLayers {
        primary: 0,
        shadow: 0,
        reflection: 1,
    });
    assert_eq!(frame(&mut world, 61.), Some(1));
    world
        .ecs
        .entity_mut(e)
        .insert(DataLayerMembership { layer_ids: vec![7] });
    let manifest: WorldManifest = serde_json::from_value(serde_json::json!({
        "world_uid":AssetUid([1;16]),"name":"layers","persistent_cell":AssetUid([2;16])
    }))
    .unwrap();
    world
        .ecs
        .insert_resource(WorldStreamingState::from_manifest(manifest));
    assert_eq!(frame(&mut world, 61.), None);
    world
        .ecs
        .resource_mut::<WorldStreamingState>()
        .active_data_layers
        .insert(7);
    assert_eq!(frame(&mut world, 61.), Some(1));
    world
        .ecs
        .resource_mut::<LodRuleTable>()
        .queue(RuleEdit::Parameters {
            entity: e,
            max_range: 300.,
            scale: 3.,
        });
    assert_eq!(frame(&mut world, 61.), Some(0));
    assert_eq!(frame(&mut world, 300.), Some(2));
    assert_eq!(frame(&mut world, 300.0_f32.next_up()), None);
    assert_eq!(world.ecs.get::<LodCutNode>(e).unwrap().active_lod, None);
}

fn reference(
    metric: LodMetric,
    thresholds: [f32; 4],
    value: f32,
    active: Option<u8>,
    force: bool,
) -> Intent {
    let dist = metric == LodMetric::Distance;
    let reached = |threshold| {
        if dist {
            value <= threshold
        } else {
            value >= threshold
        }
    };
    let mut target = None;
    if !dist || value <= 300. || force {
        let mut i = 0;
        while i < 4 && !reached(thresholds[i]) {
            i += 1;
        }
        if i == 4 {
            i = if force { 2 } else { 3 };
        }
        if let Some(old) = active
            && (old as usize) < i
        {
            let exit = thresholds[old as usize] * if dist { 1.1 } else { 0.9 };
            if reached(exit) {
                i = old as usize;
            }
        }
        target = Some(i);
    }
    let mut prefetch = None;
    for (i, t) in thresholds.into_iter().enumerate() {
        let limit = if dist {
            t + (t * 0.15).max(10.).min(t * 0.5)
        } else {
            t - t * 0.15
        };
        if Some(i + 1) == target.or(Some(4)) && !reached(t) && reached(limit) {
            prefetch = Some(i);
        }
    }
    Intent { target, prefetch }
}

#[test]
fn boundary_sweep_and_return() {
    for (metric, thresholds) in [
        (LodMetric::Distance, [30., 80., 160., 300.]),
        (LodMetric::ScreenSize, [0.8, 0.4, 0.2, 0.1]),
    ] {
        let rule = LodRule::new(metric, 2, 0.1, 0.15, &thresholds).unwrap();
        let distance = metric == LodMetric::Distance;
        let mut positions = vec![0.0, 1., 360.];
        for t in thresholds {
            for edge in [
                t,
                t * 1.1,
                t * 0.9,
                t + (t * 0.15).max(10.).min(t * 0.5),
                t - t * 0.15,
            ] {
                positions.extend([edge.next_down(), edge, edge.next_up()]);
            }
        }
        positions.sort_by(f32::total_cmp);
        for force in [false, true] {
            for active in [None, Some(0), Some(1), Some(2), Some(3)] {
                let mut window = LodWindow::default();
                let mut saved = None;
                for &x in positions.iter().chain(positions.iter().rev()) {
                    let value = if distance { x * x } else { x };
                    let outside = distance && x > 300.;
                    let expected = reference(metric, thresholds, x, active, force);
                    let full = rule.select(value, outside, active, force);
                    assert_eq!(full, expected, "{metric:?} {x} {active:?}");
                    if window.hit(value, outside, force) {
                        assert!(distance);
                        assert_eq!(saved, Some(expected));
                    } else {
                        window.record_rule(&rule, value, outside, force, false);
                        saved = Some(full);
                    }
                }
            }
        }
    }
}

#[test]
fn projection_and_proxy_intent() {
    let mut g = GroupResidencyState::from_desc(
        &GroupDesc {
            group_id: 1,
            parent_group_id: None,
            center: [0.; 3],
            radius: 2.,
            metric: LodMetric::ScreenSize,
            enter_threshold: 0.5,
            exit_threshold: 0.25,
            total_children: 2,
            proxy_section: None,
            data_layers: vec![],
        },
        &HashSet::new(),
    );
    let project = |fov| {
        compute_metric_value(
            LodMetric::ScreenSize,
            &[([40., 0., 0.], 1.), ([8., 0., 0.], 2.)],
            fov,
            Vec3::ZERO,
            2.,
        )
    };
    assert_eq!(project(1.), 0.5);
    assert_eq!(project(2.), 0.25);
    for metric in [LodMetric::ScreenSize, LodMetric::Distance] {
        let screen = metric == LodMetric::ScreenSize;
        g.metric = metric;
        g.enter_threshold = if screen { project(1.) } else { 30. };
        g.exit_threshold = if screen { project(2.) } else { 33. };
        let enter = g.enter_threshold;
        let exit = g.exit_threshold;
        let beyond = if screen {
            exit.next_down()
        } else {
            exit.next_up()
        };
        let before = if screen {
            enter.next_down()
        } else {
            enter.next_up()
        };
        g.is_split = false;
        for (x, children, ready, layer, pin, split, reload) in [
            (enter, 1, true, true, 0, false, false),
            (before, 2, true, true, 0, false, false),
            (enter, 2, true, true, 0, true, false),
            (exit, 2, false, true, 0, true, false),
            (beyond, 2, false, true, 0, true, true),
            (beyond, 2, true, true, 0, false, false),
            (beyond, 2, false, false, 1, true, false),
            (enter, 2, false, false, 0, true, true),
            (enter, 2, true, false, 0, false, false),
        ] {
            g.ready_children = children;
            g.self_ready = ready;
            g.data_layer_active = layer;
            g.manual_pin_count = pin;
            let snapshot = g.clone();
            let intent = g.intent(x);
            assert_eq!(g, snapshot);
            assert_eq!((intent.split, intent.need_proxy && !ready), (split, reload));
            assert_eq!(g.evaluate_split(x), split);
            assert_eq!(g.wants_proxy_reload, reload);
        }
    }
}

#[test]
fn stationary_projection_edit_and_screen_prefetch() {
    use crate::foundation::{CameraPose, PipelineId, TargetId};
    let (mut world, e) = tower_world();
    let store = AssetStore::default();
    let mut mgr = AssetLifecycleManager::default();
    let camera = world
        .ecs
        .spawn(Camera {
            pose: CameraPose::default(),
            pipeline: PipelineId(2),
            target: TargetId(0),
            exposure: 1.,
        })
        .id();
    world.ecs.insert_resource(FrameView {
        camera: Some(camera),
    });
    world
        .ecs
        .insert_resource(StreamingSources(smallvec::smallvec![
            ([10., 0., 0.], 1.),
            ([4., 0., 0.], 1.)
        ]));
    world
        .ecs
        .resource_mut::<LodRuleTable>()
        .queue(RuleEdit::SetDefault {
            source: 1,
            rule: LodRule::new(LodMetric::ScreenSize, 0, 0.1, 0.15, &[0.8, 0.4, 0.2, 0.1]).unwrap(),
        });
    for (tan, expected, warm) in [
        (1., 2, None),
        (0.7, 2, Some(1)),
        (0.5, 1, None),
        (0.25, 0, None),
    ] {
        world.ecs.get_mut::<Camera>(camera).unwrap().pose.fov_y = 2. * f32::atan(tan);
        step_lod_residency_and_cut(&mut world, &store, &mut mgr);
        assert_eq!(
            world.ecs.get::<LodCutNode>(e).unwrap().target_lod,
            Some(expected)
        );
        assert_eq!(world.ecs.get::<LodWindow>(e).unwrap().prefetch(), warm);
        assert_eq!(world.ecs.resource::<BindingStats>().lod_rule_reads, 1);
    }
}

use super::rules::{Band, RuleIndex};
use crate::foundation::math::Vec4;

fn simd(bands: &[Band], x: f32, active: Option<u8>) -> Intent {
    // Four tiers in parallel, then latch and prefetch in scalar order.
    let thresholds = Vec4::new(
        bands[0].enter,
        bands[1].enter,
        bands[2].enter,
        bands[3].enter,
    );
    let mask = thresholds.cmpge(Vec4::splat(x * x)).bitmask();
    let raw = mask.trailing_zeros().min(3) as usize;
    let target = (x <= 300.).then(|| match active.map(usize::from) {
        Some(i) if i < raw && x * x <= bands[i].exit => i,
        _ => raw,
    });
    let prefetch = target
        .unwrap_or(4)
        .checked_sub(1)
        .filter(|&i| x * x > bands[i].enter && x * x <= bands[i].preload);
    Intent { target, prefetch }
}

#[derive(Clone, Copy, Debug)]
enum Path {
    Inline,
    Indexed,
    Window,
    Grouped,
    Simd,
}

#[test]
#[ignore = "isolated numeric selection, no file IO, asset work or rendering"]
fn compare_rules() {
    println!(
        "SSE2={} Vec4 align={}",
        cfg!(target_feature = "sse2"),
        align_of::<Vec4>()
    );
    for n in [10_000, 100_000, 1_000_000] {
        for (k, random, motion) in [
            (1, false, 100),
            (64, false, 100),
            (64, true, 100),
            (64, true, 10),
            (64, true, 1),
        ] {
            compare_case(n, k, random, motion);
        }
    }
}

fn compare_case(n: usize, k: usize, random: bool, motion: usize) {
    use std::time::Instant;
    let (mut world, e) = tower_world();
    let mut schedule = Schedule::default();
    schedule.add_systems(rules::apply_lod_rules);
    let thresholds = |i: usize| {
        let d = i as f32 * 0.25;
        [30. + d, 80. + d, 160. + d, 300.]
    };
    let entities: Vec<_> = (0..k)
        .map(|i| {
            if i == 0 {
                return e;
            }
            let node = world.ecs.get::<LodCutNode>(e).unwrap().clone();
            let entity = world.ecs.spawn(node).id();
            world
                .ecs
                .resource_mut::<LodRuleTable>()
                .queue(RuleEdit::Mount {
                    entity,
                    source: (i + 1) as u64,
                    max_range: 300.,
                    scale: 1.,
                    rule: LodRule::new(LodMetric::Distance, 0, 0.1, 0.15, &thresholds(i)).unwrap(),
                });
            entity
        })
        .collect();
    schedule.run(&mut world.ecs);
    let table = world.ecs.resource::<LodRuleTable>();
    let keys: Vec<RuleIndex> = entities
        .iter()
        .map(|&e| table.receipt(e).unwrap().index)
        .collect();
    let mut seed = 0x12ab34cdu32;
    let mut next = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed
    };
    let mut distances = Vec::with_capacity(n);
    let mut ids = Vec::with_capacity(n);
    let mut indices = Vec::with_capacity(n);
    let mut moving = Vec::new();
    for i in 0..n {
        let draw = next() as usize;
        let j = if random { (draw >> 8) % k } else { i * k / n };
        ids.push(j);
        indices.push(keys[j]);
        distances.push((next() >> 8) as f32 * (370. / 16777216.));
        if i % 100 < motion {
            moving.push(i);
        }
    }
    let inline: Vec<[Band; 4]> = indices
        .iter()
        .map(|&ix| table.get(ix).unwrap().bands.as_ref().try_into().unwrap())
        .collect();
    let start = Instant::now();
    let mut groups = vec![Vec::new(); k];
    for (i, &j) in ids.iter().enumerate() {
        groups[j].push(i);
    }
    let setup = start.elapsed().as_secs_f64() * 1000.;
    let mut windows: Vec<_> = (0..n).map(|_| LodWindow::default()).collect();
    let mut previous = vec![None; n];
    let mut expected = vec![
        Intent {
            target: None,
            prefetch: None
        };
        n
    ];
    let mut output = vec![expected.clone(); 5];
    let mut times = [[0f64; 5]; 5];
    let mut hits = 0;
    let mut switches = 0;
    let paths = [
        Path::Inline,
        Path::Indexed,
        Path::Window,
        Path::Grouped,
        Path::Simd,
    ];
    for (frame, delta) in [0., 1., -2., 8., 50., -50.].into_iter().enumerate() {
        for &i in &moving {
            distances[i] = (distances[i] + delta).abs();
        }
        for i in 0..n {
            let result = reference(
                LodMetric::Distance,
                thresholds(ids[i]),
                distances[i],
                previous[i],
                false,
            );
            if previous[i].is_some()
                && result.target.is_some()
                && previous[i].map(usize::from) != result.target
            {
                switches += 1;
            }
            expected[i] = result;
        }
        // Rotate timing order. The first pass fills the windows and is excluded.
        for j in 0..paths.len() {
            let p = (j + frame) % paths.len();
            let path = paths[p];
            let out = &mut output[p];
            let start = Instant::now();
            match path {
                Path::Inline => {
                    for i in 0..n {
                        let x = distances[i];
                        out[i] = LodRule::select_bands(
                            &inline[i],
                            LodMetric::Distance,
                            0,
                            x * x,
                            x > 300.,
                            previous[i],
                            false,
                        );
                    }
                }
                Path::Indexed => {
                    for i in 0..n {
                        let x = distances[i];
                        out[i] = table.get(indices[i]).unwrap().select(
                            x * x,
                            x > 300.,
                            previous[i],
                            false,
                        );
                    }
                }
                Path::Window => {
                    let mut visit = |i: usize| {
                        let x = distances[i];
                        let w = &mut windows[i];
                        if w.hit(x * x, x > 300., false) {
                            hits += 1;
                            return;
                        }
                        let rule = table.get(indices[i]).unwrap();
                        out[i] = rule.select(x * x, x > 300., previous[i], false);
                        w.record_rule(rule, x * x, x > 300., false, false);
                    };
                    if frame == 0 {
                        (0..n).for_each(visit);
                    } else {
                        moving.iter().copied().for_each(&mut visit);
                    }
                }
                Path::Grouped => {
                    for (g, entries) in groups.iter().enumerate() {
                        let rule = table.get(keys[g]).unwrap();
                        for &i in entries {
                            let x = distances[i];
                            out[i] = rule.select(x * x, x > 300., previous[i], false);
                        }
                    }
                }
                Path::Simd => {
                    for i in 0..n {
                        out[i] = simd(
                            &table.get(indices[i]).unwrap().bands,
                            distances[i],
                            previous[i],
                        );
                    }
                }
            }
            std::hint::black_box(&out);
            if frame > 0 {
                times[p][frame - 1] = start.elapsed().as_secs_f64() * 1000.;
            }
            if let Some(i) = out.iter().zip(&expected).position(|(a, b)| a != b) {
                panic!(
                    "{path:?} frame {frame} row {i} x={} prev={:?} {:?} != {:?}",
                    distances[i], previous[i], out[i], expected[i]
                );
            }
        }
        for (last, result) in previous.iter_mut().zip(&expected) {
            *last = result.target.map(|i| i as u8);
        }
    }
    let median = times.map(|mut row| {
        row.sort_by(f64::total_cmp);
        row[2]
    });
    let visits = moving.len() * 5;
    println!(
        "N={n} K={k} random={random} moving={motion}% ms={median:.4?} setup={setup:.4} window visits={visits} hits={hits} reads={} switches={switches}",
        visits - hits
    );
}
