//! Exercise the same schedules, leases and render extraction across many activations.
//! Only the RHI is a recorder. Device execution is measured separately in the browser.
use super::{
    tests::{GRAPH, MESH, assets, source},
    *,
};
use crate::{
    application::SimulationTime,
    ecs::{Entity, IntoScheduleConfigs, Schedule},
    fileloader::uid::ResourceKind,
    foundation::WorldId,
    render::{
        graph::tests::FakeDevice,
        pbr::PbrDrawItem,
        resource::{GpuResourceCache, SharedGpuMesh},
        skinning::{SkinCache, SkinFrame, SkinPose},
        sync::{RenderScene, extract_world_delta},
    },
    residency::AssetLifecycleManager,
    rig::Weights,
    scene::{
        AssetStore, MeshRenderer, Pose, Visibility, World,
        assets::fallback_sphere_mesh,
        components::MeshRendererSpec,
        hierarchy::propagate_transforms,
        streaming::{
            LevelActivity, StreamingActivitySystem, demand,
            lod_cut::{MeshBinding, step_lod_residency_and_cut},
        },
    },
};
use glam::Mat4;
use serde_json::{Value, json};
use std::sync::Arc;

fn scene_assets(bones: usize) -> AssetStore {
    let store = assets();
    let clip = source().clips[0].asset;
    let (_, mut walk) = store.get_animation_by_uid(clip).unwrap();
    let (_, skeleton) = store.get_mesh_by_uid(MESH).unwrap();
    let mut binding = skeleton.binding.clone().unwrap();
    let rig = &mut binding.rig;
    for i in rig.nodes.len()..bones {
        let mut node = rig.nodes[2].clone();
        node.name = format!("joint{i}");
        let mut track = walk.tracks[2].clone();
        track.target_node = node.name.clone();
        track.node_index = Some(i as u32);
        Arc::make_mut(&mut walk).tracks.push(track);
        rig.nodes.push(node);
        rig.skins[0].joints.push(i);
        rig.skins[0].inverse.push(Mat4::IDENTITY.to_cols_array());
    }
    let mut mesh = fallback_sphere_mesh();
    mesh.submeshes[0].default_material = None;
    binding.weights = (0..mesh.vertices.len())
        .map(|i| Weights {
            joints: [(i % bones) as u32, 0, 0, 0],
            weights: [1., 0., 0., 0.],
        })
        .collect();
    mesh.binding = Some(binding);
    store.upsert_mesh(MESH, Arc::new(mesh));
    store.upsert_animation(clip, walk);
    store
}

struct Scene {
    world: World,
    store: AssetStore,
    lifecycle: AssetLifecycleManager,
    actors: Vec<Entity>,
    bind: Schedule,
    step: Schedule,
    demand: Schedule,
    display: Schedule,
    render: RenderScene,
    device: FakeDevice,
    mesh: SharedGpuMesh,
    cache: SkinCache,
}

impl Scene {
    fn new(count: usize, bones: usize) -> Self {
        let store = scene_assets(bones);
        let mut world = World::new(WorldId(1));
        let ecs = &mut world.ecs;
        init(ecs);
        demand::init(ecs);
        ecs.insert_resource(CharacterFrame {
            instance: world.instance_id,
            playing: true,
        });
        ecs.insert_resource(SimulationTime(0.));
        ecs.insert_resource(store.clone());
        let mut bind = Schedule::default();
        bind.add_systems((StreamingActivitySystem, bind_characters).chain());
        let mut step = Schedule::default();
        step.add_systems(step_characters);
        let mut demand = Schedule::default();
        demand.add_systems(demand::systems());
        let mut display = Schedule::default();
        display.add_systems(commit_palettes);
        let device = FakeDevice::default_wgpu_like();
        let mut gpu = GpuResourceCache::default();
        gpu.ensure_device(&device).unwrap();
        let mesh = gpu
            .try_shared_mesh(&device, &store, store.mesh_handle(MESH))
            .unwrap()
            .unwrap()
            .clone();
        let mut lifecycle = AssetLifecycleManager::default();
        for event in gpu.drain_residency_events() {
            lifecycle.on_gpu_event(event);
        }
        let mut scene = Self {
            render: RenderScene::new(world.id),
            world,
            store,
            lifecycle,
            actors: Vec::new(),
            bind,
            step,
            demand,
            display,
            device,
            mesh,
            cache: SkinCache::default(),
        };
        scene.spawn(count);
        scene
    }

    fn spawn(&mut self, count: usize) {
        let ecs = &mut self.world.ecs;
        for _ in 0..count {
            let mut config = CharacterAnimator::new(GRAPH);
            config.root_motion = true;
            let actor = ecs
                .spawn((
                    config,
                    Pose::default(),
                    Visibility(true),
                    LevelActivity(true),
                ))
                .id();
            MeshRenderer::install_geometry(ecs, actor, MeshRendererSpec::new(MESH)).unwrap();
            self.actors.push(actor);
        }
    }

    fn residency(&mut self) {
        self.lifecycle.set_frame(self.lifecycle.current_frame() + 1);
        propagate_transforms(&mut self.world.ecs, self.world.last_sync_tick);
        step_lod_residency_and_cut(&mut self.world, &self.store, &mut self.lifecycle);
        let ecs = &mut self.world.ecs;
        ecs.insert_resource(std::mem::take(&mut self.lifecycle));
        self.demand.run(ecs);
        self.lifecycle = ecs.remove_resource().unwrap();
    }

    fn extract(&mut self) -> Arc<[PbrDrawItem]> {
        self.render
            .apply_delta(extract_world_delta(&mut self.world, &self.store))
            .unwrap();
        self.render.draw_items_snapshot()
    }

    fn frame(&mut self, dt: f32) -> Arc<[PbrDrawItem]> {
        let ecs = &mut self.world.ecs;
        ecs.resource_mut::<SimulationTime>().0 = dt;
        self.bind.run(ecs);
        self.step.run(ecs);
        self.residency();
        self.display.run(&mut self.world.ecs);
        self.extract()
    }

    fn prepare(&self, items: &[PbrDrawItem], views: &[u64]) -> SkinFrame {
        let mut frame = SkinFrame::default();
        let visible: Vec<_> = (0..items.len() as u32).collect();
        for &view in views {
            for item in items {
                frame
                    .prepare(
                        &self.device,
                        &self.cache,
                        view,
                        item,
                        &self.mesh,
                        item.skin.as_ref(),
                        item.morph.as_ref(),
                    )
                    .unwrap();
            }
            frame.mark_visible(view, items, &visible);
        }
        frame
    }

    fn trace(&mut self) -> Value {
        let focus = self.actors[0].to_bits().to_string();
        let rows = inspect_actor(&mut self.world.ecs, Some(&focus));
        rows.as_array()
            .unwrap()
            .iter()
            .find(|row| row["entity"] == focus)
            .unwrap()["history"]
            .clone()
    }

    fn check_leases(&self, active: usize) {
        let refs = |uid, kind| self.lifecycle.entry(uid, kind).unwrap().ref_count as usize;
        assert_eq!(refs(GRAPH, ResourceKind::AnimationGraph), active);
        for clip in source().clips {
            assert_eq!(refs(clip.asset, ResourceKind::AnimationClip), active);
        }
        // Each actor needs the skeleton and the displayed geometry independently.
        assert_eq!(refs(MESH, ResourceKind::Mesh), active * 2);
        if active == 0 {
            assert_eq!(self.lifecycle.stats().active_leases, 0);
        }
    }
}

#[test]
fn hundred_level_round_trips_release_poses_leases_and_history() {
    const N: usize = 4;
    let mut scene = Scene::new(N, 3);
    let bytes = scene.store.total_cpu_bytes();
    let version = scene.store.get_animation_graph_by_uid(GRAPH).unwrap().0;
    let mut tick = 0;
    for round in 0..100 {
        if scene.actors.is_empty() {
            scene.spawn(N);
        }
        let quota = [0, 1, N, 2][round % 4];
        let ecs = &mut scene.world.ecs;
        ecs.resource_mut::<AnimationBudget>().max_visual_solves = quota;
        for &e in &scene.actors {
            ecs.entity_mut(e).insert(LevelActivity(true));
        }
        let initial = scene.frame(0.);
        scene.check_leases(N);
        assert_eq!(initial.len(), N);
        assert_eq!(scene.trace(), json!([]));
        let bindings = Arc::downgrade(
            &scene
                .world
                .ecs
                .get::<RuntimeAnimator>(scene.actors[0])
                .unwrap()
                .player
                .bindings,
        );
        for &e in &scene.actors {
            let actor = scene.world.ecs.get::<RuntimeAnimator>(e).unwrap();
            assert!(Arc::ptr_eq(
                &bindings.upgrade().unwrap(),
                &actor.player.bindings
            ));
            assert_eq!(actor.solved, 1);
            assert_eq!(actor.player.curve("heel"), Some(0.));
            assert!(actor.events.is_empty());
        }
        let frame = scene.prepare(&initial, &[1, 2]);
        scene.cache.commit(frame);
        assert_eq!(scene.cache.stats.history_resets, 2 * N);
        drop(initial);

        // Three fixed ticks per frame. A full rotation must give every due
        // character the same number of solves even if the budget is one.
        for batch in 0..N {
            let items = scene.frame(0.05);
            tick += 3;
            let frame = scene.prepare(&items, &[1, 2]);
            scene.cache.commit(frame);
            assert_eq!(scene.cache.stats.history_resets, 0);
            assert_eq!(scene.cache.stats.dispatches, N);
            let ecs = &scene.world.ecs;
            assert_eq!(ecs.resource::<AnimationClock>().tick, tick);
            let budget = ecs.resource::<AnimationBudget>();
            assert_eq!(
                (budget.active, budget.solved, budget.bones),
                (N, quota, 3 * quota)
            );
            for &e in &scene.actors {
                let actor = ecs.get::<RuntimeAnimator>(e).unwrap();
                assert!(actor.error.is_none(), "{:?}", actor.error);
                assert!(
                    (actor.player.curve("heel").unwrap() - 0.05 * (batch + 1) as f32).abs() < 1e-5
                );
                assert!((actor.actual.translation[0] - AnimationClock::STEP).abs() < 1e-5);
                assert_eq!(actor.events.len(), usize::from(batch == 0));
                if let Some(event) = actor.events.first() {
                    assert_eq!(event.actor, e);
                    assert_eq!(event.world, scene.world.instance_id);
                    assert_eq!(event.graph_version, version);
                    assert_eq!(event.tick, tick - 1);
                }
                let pose = &ecs.get::<SkinPose>(e).unwrap().0;
                let displayed = &ecs.get::<MeshBinding>(e).unwrap().1.as_ref().unwrap().0;
                assert!(Arc::ptr_eq(pose, displayed));
                assert_eq!(pose[2], actor.player.globals()[2]);
                if batch == N - 1 {
                    assert_eq!(actor.solved, 1 + quota as u64);
                }
            }
        }
        // Leave the other recordings unread to catch stale traces on re-entry.
        if round % 3 == 0 {
            let history = scene.trace();
            let history = history.as_array().unwrap();
            assert_eq!(history.len(), 3 * N);
            for (offset, sample) in history.iter().rev().enumerate() {
                assert_eq!(sample["tick"], tick - offset as u64);
            }
            assert_eq!(scene.trace(), json!([]));
        }
        let poses: Vec<_> = scene
            .actors
            .iter()
            .map(|&e| Arc::downgrade(&scene.world.ecs.get::<SkinPose>(e).unwrap().0))
            .collect();

        // Exercise both deactivation in place and removal with generation reuse.
        for &e in &scene.actors {
            if round % 2 == 0 {
                scene.world.ecs.entity_mut(e).insert(LevelActivity(false));
            } else {
                scene.world.ecs.despawn(e);
            }
        }
        assert!(scene.frame(0.).is_empty());
        scene.cache.commit(SkinFrame::default());
        assert_eq!(scene.cache.stats, Default::default());
        scene.check_leases(0);
        assert_eq!(scene.world.ecs.resource::<AnimationClock>().tick, tick);
        assert_eq!(scene.world.ecs.resource::<AnimationBudget>().active, 0);
        assert!(bindings.upgrade().is_none());
        assert!(poses.iter().all(|pose| pose.upgrade().is_none()));
        assert_eq!(scene.store.total_cpu_bytes(), bytes);
        if round % 2 == 1 {
            scene.actors.clear();
        }
    }
}

#[test]
fn rotating_first_view_reuses_buffers_without_borrowing_velocity() {
    use std::collections::HashMap;
    const N: usize = 3;
    let mut scene = Scene::new(N, 3);
    let mut previous = HashMap::new();
    let mut allocations = None;
    let visible: Vec<u32> = (0..N as u32).collect();
    for i in 0..=100 {
        let items = scene.frame(AnimationClock::STEP);
        assert_eq!(items.len(), N);
        let mut frame = SkinFrame::default();
        let mut current = HashMap::new();
        let temporary = 10 + i;
        for view in [temporary, 1] {
            for item in items.iter() {
                let pose = item.skin.as_ref().unwrap();
                let mesh = frame
                    .prepare(
                        &scene.device,
                        &scene.cache,
                        view,
                        item,
                        &scene.mesh,
                        Some(pose),
                        item.morph.as_ref(),
                    )
                    .unwrap()
                    .mesh;
                let cur = mesh.vertex_buffer.resource_key();
                let prev = mesh.prev_vertex_buffer.as_ref().unwrap().resource_key();
                if view == temporary {
                    assert_eq!(prev, cur);
                    assert!(!current.values().any(|&key| key == cur));
                    assert!(!previous.values().any(|&key| key == cur));
                    current.insert(item.object_key, cur);
                } else {
                    assert_eq!(cur, current[&item.object_key]);
                    assert_eq!(prev, previous.get(&item.object_key).copied().unwrap_or(cur));
                }
            }
            frame.mark_visible(view, &items, &visible);
        }
        scene.cache.commit(frame);
        assert_eq!(
            scene.cache.stats.history_resets,
            if i == 0 { 2 * N } else { N }
        );
        assert_eq!(scene.cache.stats.dispatches, N);
        let created = scene.device.created_buffers.borrow().len();
        assert_eq!(created, *allocations.get_or_insert(created));
        previous = current;
    }
}

/// CPU timings for a fixed, fully resident scene. The render graph is built
/// and palette writes reach FakeDevice. No command buffer executes here.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "wall clock scene benchmark, use --ignored --nocapture"]
fn animation_scene_matrix() {
    use crate::{
        fileloader::shader_v2::{
            CompiledVariant, ShaderEntry, ShaderLibraryV2, compute_variant_key_hash,
        },
        render::{graph::RenderGraphCache, shader::ShaderIndex, skinning},
    };
    use std::{
        mem::{size_of, size_of_val},
        time::Instant,
    };

    const BONES: usize = 50;
    const WARMUP: usize = 24;
    const SAMPLES: usize = 180;

    #[derive(Default)]
    struct Times(Vec<u128>);

    impl Times {
        fn measure<T>(&mut self, f: impl FnOnce() -> T) -> T {
            let start = Instant::now();
            let output = f();
            self.0.push(start.elapsed().as_nanos());
            output
        }

        fn us(mut self) -> Value {
            let samples = &mut self.0[WARMUP..];
            assert_eq!(samples.len(), SAMPLES);
            samples.sort_unstable();
            let percentile = |p: usize| samples[(SAMPLES * p).div_ceil(100) - 1] as f64 / 1000.;
            json!({"p50":percentile(50), "p95":percentile(95), "p99":percentile(99)})
        }
    }

    // Graph declaration only resolves the role. Execution would require a
    // compiled library, a pipeline cache and an actual device.
    let index = ShaderIndex::build(&ShaderLibraryV2 {
        shaders: vec![ShaderEntry {
            path: "engine/system/skinning.shader.toml".into(),
            variants: vec![CompiledVariant {
                pass: "deform".into(),
                role: "skinning".into(),
                variant_key_hash: compute_variant_key_hash("deform", &Default::default(), None),
                values: Default::default(),
                bindings: vec![],
                stages: vec![],
                capabilities: Default::default(),
                default_render_state: Default::default(),
            }],
            ..Default::default()
        }],
        ..Default::default()
    });
    for count in [1_usize, 10, 50, 100] {
        let mut quotas = vec![0, count.div_ceil(4), count];
        quotas.dedup();
        for quota in quotas {
            let mut scene = Scene::new(count, BONES);
            scene
                .world
                .ecs
                .resource_mut::<AnimationBudget>()
                .max_visual_solves = quota;
            let mut graph_cache = RenderGraphCache::default();
            let mut bind = Times::default();
            let mut step = Times::default();
            let mut residency = Times::default();
            let mut palettes = Times::default();
            let mut extract = Times::default();
            let mut prepare = Times::default();
            let mut schedule = Times::default();
            let mut total = Times::default();
            scene.world.ecs.resource_mut::<SimulationTime>().0 = AnimationClock::STEP;
            let mut allocated = 0;
            for n in 0..WARMUP + SAMPLES {
                scene.device.clear_buffer_uploads();
                total.measure(|| {
                    bind.measure(|| scene.bind.run(&mut scene.world.ecs));
                    step.measure(|| scene.step.run(&mut scene.world.ecs));
                    residency.measure(|| scene.residency());
                    palettes.measure(|| scene.display.run(&mut scene.world.ecs));
                    let items = extract.measure(|| scene.extract());
                    let mut frame = prepare.measure(|| scene.prepare(&items, &[1, 2]));
                    schedule.measure(|| {
                        let mut graph = graph_cache.begin_frame();
                        skinning::schedule(&mut graph, &index, &scene.device, &mut frame).unwrap();
                    });
                    graph_cache.rollback_frame_submission();
                    scene.cache.commit(frame);
                });
                let stats = scene.cache.stats;
                let expected_dispatches = if n == 0 { count } else { quota };
                assert_eq!(
                    (stats.instances, stats.dispatches),
                    (2 * count, expected_dispatches)
                );
                assert_eq!(
                    stats.palette_bytes as usize,
                    expected_dispatches * BONES * 64
                );
                let uploads = scene.device.buffer_uploads.borrow();
                assert_eq!(uploads.len(), if expected_dispatches > 0 { 2 } else { 0 });
                if expected_dispatches > 0 {
                    assert_eq!(uploads[0].2, stats.palette_bytes as usize);
                }
                let budget = scene.world.ecs.resource::<AnimationBudget>();
                assert_eq!(
                    (budget.active, budget.solved, budget.bones),
                    (count, quota, quota * BONES)
                );
                if n < WARMUP {
                    allocated = scene.device.created_buffers.borrow().len();
                } else {
                    assert_eq!(allocated, scene.device.created_buffers.borrow().len());
                    assert_eq!(stats.history_resets, 0);
                }
            }
            scene.check_leases(count);
            let ecs = &mut scene.world.ecs;
            let mut actors = ecs.query::<&mut RuntimeAnimator>();
            let mut pose_bytes = 0;
            let mut event_capacity_bytes = 0;
            for actor in actors.iter(ecs) {
                assert!(actor.error.is_none(), "{:?}", actor.error);
                pose_bytes +=
                    size_of_val(actor.player.locals()) + size_of_val(actor.player.globals());
                event_capacity_bytes += actor.events.capacity() * size_of::<AnimationEvent>();
            }
            let budget = ecs.resource::<AnimationBudget>();
            let mut row = json!({
                "actors":count, "bones_per_actor":BONES, "views":2,
                "warmup":WARMUP, "samples":SAMPLES, "ticks_per_frame":1,
                "max_visual_solves":quota, "solved":budget.solved,
                "tracks_solved":budget.tracks, "bones_solved":budget.bones,
                "active_leases":scene.lifecycle.stats().active_leases,
                "recorded_skinning_work":scene.cache.stats,
                "bytes":{
                    "asset_store_cpu":scene.store.total_cpu_bytes(),
                    "animator_inline":count * size_of::<RuntimeAnimator>(),
                    "local_and_global_pose_payload":pose_bytes,
                    "event_capacity":event_capacity_bytes,
                    "palette_payload":scene.cache.stats.palette_bytes,
                    "source_mesh_gpu_requested":scene.mesh.vram_bytes,
                    "skin_buffers_gpu_requested":scene.cache.stats.gpu_bytes
                },
                "cpu_us":{
                    "bind":bind.us(), "ecs_step_and_solve":step.us(),
                    "transforms_lod_demand":residency.us(), "commit_palettes":palettes.us(),
                    "extract":extract.us(), "skin_prepare":prepare.us(),
                    "skin_pack_fake_upload_and_graph":schedule.us(), "total":total.us()
                }
            });
            // The production system interleaves advance and solve. Time both
            // operations independently in a separate full-rate ECS pass.
            if quota == count {
                let mut advance = Times::default();
                let mut solve = Times::default();
                for _ in 0..WARMUP + SAMPLES {
                    advance.measure(|| {
                        for mut actor in actors.iter_mut(ecs) {
                            actor.player.advance(AnimationClock::STEP).unwrap();
                        }
                    });
                    solve.measure(|| {
                        for mut actor in actors.iter_mut(ecs) {
                            actor.player.solve().unwrap();
                        }
                    });
                }
                row["isolated_ecs_us"] = json!({"advance":advance.us(), "solve":solve.us()});
            }
            println!("animation_scene_matrix {row}");
        }
    }
}

#[test]
fn parallel_vs_single_threaded_determinism_100_actors() {
    const ACTORS: usize = 100;
    const BONES: usize = 32;

    let run_mode = |parallel: bool, quota: usize| {
        let mut scene = Scene::new(ACTORS, BONES);
        scene
            .world
            .ecs
            .insert_resource(AnimationParallelConfig {
                enabled: parallel,
                min_actors: 16,
            });
        scene
            .world
            .ecs
            .resource_mut::<AnimationBudget>()
            .max_visual_solves = quota;
        scene.bind.run(&mut scene.world.ecs);
        scene.residency();
        scene.world.ecs.resource_mut::<SimulationTime>().0 = AnimationClock::STEP;
        let mut all_events: Vec<Vec<(u64, usize, usize)>> = Vec::new();
        for _ in 0..12 {
            scene.step.run(&mut scene.world.ecs);
            scene.display.run(&mut scene.world.ecs);
            let mut tick_events = Vec::new();
            for &entity in &scene.actors {
                let actor = scene.world.ecs.get::<RuntimeAnimator>(entity).unwrap();
                assert!(actor.error.is_none(), "{:?}", actor.error);
                for ev in &actor.events {
                    tick_events.push((ev.tick, ev.event.clip, ev.event.notify));
                }
            }
            all_events.push(tick_events);
        }
        let budget = scene.world.ecs.resource::<AnimationBudget>();
        let budget_tuple = (
            budget.active,
            budget.solved,
            budget.event_solves,
            budget.tracks,
            budget.bones,
        );
        let poses: Vec<(Pose, Vec<Mat4>, u64)> = scene
            .actors
            .iter()
            .map(|&e| {
                let p = *scene.world.ecs.get::<Pose>(e).unwrap();
                let a = scene.world.ecs.get::<RuntimeAnimator>(e).unwrap();
                (p, a.player.globals().to_vec(), a.solved)
            })
            .collect();
        (budget_tuple, all_events, poses)
    };

    for quota in [usize::MAX, 25] {
        let (b_seq, ev_seq, poses_seq) = run_mode(false, quota);
        let (b_par, ev_par, poses_par) = run_mode(true, quota);
        assert_eq!(b_seq, b_par, "budget mismatch for quota={quota}");
        assert_eq!(ev_seq, ev_par, "event order mismatch for quota={quota}");
        assert_eq!(poses_seq.len(), poses_par.len());
        for (idx, ((p1, g1, s1), (p2, g2, s2))) in poses_seq.iter().zip(&poses_par).enumerate() {
            assert_eq!(s1, s2, "actor {idx} solve count mismatch");
            assert_eq!(p1, p2, "actor {idx} root Pose mismatch");
            assert_eq!(g1, g2, "actor {idx} global matrices mismatch");
        }
    }
}

#[test]
fn adaptive_uro_bone_lod_and_500_actor_crowd_sharing_collapses_skinning_dispatches() {
    use crate::foundation::CameraPose;

    const CROWD_COUNT: usize = 500;
    const BONES: usize = 32;
    let mut scene = Scene::new(CROWD_COUNT + 2, BONES);
    let near_actor = scene.actors[0];
    let critical_far_actor = scene.actors[1];
    let crowd_actors: Vec<Entity> = scene.actors[2..].to_vec();

    // Configure camera at origin looking along -Z.
    let cam_pose = CameraPose {
        eye: [0.0, 2.0, 0.0],
        look_at: [0.0, 2.0, -50.0],
        fov_y: 0.9,
        near: 0.1,
        far: 500.0,
    };
    let vp = cam_pose.projection(16.0 / 9.0).view_projection();
    let cam_view = AnimationCameraView::from_projection(
        glam::Vec3::from_array(cam_pose.eye),
        glam::Vec3::from_array(cam_pose.look_at) - glam::Vec3::from_array(cam_pose.eye),
        vp,
        cam_pose.fov_y,
    );
    {
        let mut policy = scene.world.ecs.resource_mut::<AnimationLodPolicy>();
        policy.enabled = true;
        policy.camera = cam_view;
        policy.crowd_phase_buckets = 16;
    }

    // Place near_actor close to camera (screen height > 0.25 -> full precision).
    scene.world.ecs.get_mut::<Pose>(near_actor).unwrap().translation = [0.0, 0.0, -3.5];
    // Place critical_far_actor far away, but marked critical (must stay full precision).
    scene
        .world
        .ecs
        .get_mut::<Pose>(critical_far_actor)
        .unwrap()
        .translation = [0.0, 0.0, -80.0];
    scene
        .world
        .ecs
        .get_mut::<CharacterAnimator>(critical_far_actor)
        .unwrap()
        .critical = true;
    // Place 500 crowd actors far away at z = -80 (screen height ~0.025 -> crowd sharing + bone LOD 0).
    for (i, &actor) in crowd_actors.iter().enumerate() {
        let col = (i % 25) as f32 - 12.0;
        let row = (i / 25) as f32;
        scene.world.ecs.get_mut::<Pose>(actor).unwrap().translation =
            [col * 1.2, 0.0, -75.0 - row * 1.5];
    }

    scene.bind.run(&mut scene.world.ecs);
    scene.residency();
    // Stagger crowd actor phases slightly across the 16 buckets.
    for (i, &actor) in crowd_actors.iter().enumerate() {
        let dt = (i % 16) as f32 * (1.0 / 16.0);
        if dt > 0.0 {
            let mut rt = scene.world.ecs.get_mut::<RuntimeAnimator>(actor).unwrap();
            let _ = rt.player.advance(dt);
        }
    }

    scene.world.ecs.resource_mut::<SimulationTime>().0 = AnimationClock::STEP;
    for _ in 0..8 {
        scene.step.run(&mut scene.world.ecs);
        scene.residency();
        scene.display.run(&mut scene.world.ecs);
    }

    // Verify redlines: near_actor and critical_far_actor solved every tick at full bone LOD.
    let near_rt = scene.world.ecs.get::<RuntimeAnimator>(near_actor).unwrap();
    let crit_rt = scene
        .world
        .ecs
        .get::<RuntimeAnimator>(critical_far_actor)
        .unwrap();
    assert_eq!(near_rt.player.max_bone_lod(), u8::MAX);
    assert_eq!(crit_rt.player.max_bone_lod(), u8::MAX);
    assert!(
        crit_rt.solved >= 8,
        "critical actor must solve every tick, got {}",
        crit_rt.solved
    );

    // Verify distant crowd actors downgraded bone LOD and shared palettes.
    let sample_crowd = scene
        .world
        .ecs
        .get::<RuntimeAnimator>(crowd_actors[0])
        .unwrap();
    assert_eq!(sample_crowd.player.max_bone_lod(), 0);
    assert!(
        sample_crowd.solved < crit_rt.solved,
        "distant crowd actor should use URO reduced frequency: crowd={} vs critical={}",
        sample_crowd.solved,
        crit_rt.solved
    );
    let pool_stats = scene.world.ecs.resource::<CrowdPosePool>().stats();
    assert!(
        pool_stats.entries <= 16,
        "crowd pool entries {} exceeded 16 phase buckets",
        pool_stats.entries
    );
    assert!(
        pool_stats.hits >= CROWD_COUNT - 16,
        "expected >= {} crowd pool hits, got {}",
        CROWD_COUNT - 16,
        pool_stats.hits
    );

    // Verify SkinCache collapses 502 actors down to <= 16 crowd buckets + 2 non-crowd dispatches!
    let items = scene.extract();
    let frame = scene.prepare(&items, &[1]);
    scene.cache.commit(frame);
    let dispatches = scene.cache.stats.dispatches;
    assert_eq!(scene.cache.stats.instances, CROWD_COUNT + 2);
    assert!(
        dispatches <= 16 + 2,
        "expected <= 18 GPU skinning dispatches for 502 actors with crowd sharing, got {dispatches}"
    );
}

#[test]
fn track3_scale_benchmark_100_and_500_actors() {
    use std::time::Instant;

    const BONES: usize = 48;
    const WARMUP: usize = 4;
    const SAMPLES: usize = 24;

    let bench = |count: usize, parallel: bool| -> (f64, f64, f64) {
        let mut scene = Scene::new(count, BONES);
        scene
            .world
            .ecs
            .insert_resource(AnimationParallelConfig {
                enabled: parallel,
                min_actors: 16,
            });
        scene.bind.run(&mut scene.world.ecs);
        scene.residency();
        scene.world.ecs.resource_mut::<SimulationTime>().0 = AnimationClock::STEP;
        let mut times = Vec::with_capacity(WARMUP + SAMPLES);
        for _ in 0..(WARMUP + SAMPLES) {
            let start = Instant::now();
            scene.step.run(&mut scene.world.ecs);
            scene.display.run(&mut scene.world.ecs);
            times.push(start.elapsed().as_nanos());
        }
        let mut s = times[WARMUP..].to_vec();
        s.sort_unstable();
        let pct = |p: usize| s[(SAMPLES * p).div_ceil(100) - 1] as f64 / 1000.0;
        (pct(50), pct(95), pct(99))
    };

    for count in [100usize, 500] {
        let (seq_p50, seq_p95, seq_p99) = bench(count, false);
        let (par_p50, par_p95, par_p99) = bench(count, true);
        println!(
            "track3_scale_benchmark actors={count} bones={BONES} seq_us=({seq_p50:.1},{seq_p95:.1},{seq_p99:.1}) par_us=({par_p50:.1},{par_p95:.1},{par_p99:.1})"
        );
        assert!(par_p95.is_finite() && seq_p95.is_finite());
    }
}
