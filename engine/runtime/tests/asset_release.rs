//! Isolated CPU Play lifecycle test. Run with --ignored --exact city_release --test-threads=1.
#[allow(dead_code)]
#[path = "city_roam/city.rs"]
mod city;
use city::{WORLD, metro};
use falx_runtime::{
    application::Application,
    fileloader::{
        cooked::CookedAsset,
        uid::{AssetUid, ResourceKind},
    },
    residency::{AssetResidencyState, GpuResidencyEvent, LifecycleAction},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicIsize, Ordering::Relaxed},
};

struct Meter;
#[global_allocator]
static ALLOC: Meter = Meter;
static BYTES: AtomicIsize = AtomicIsize::new(0);

// SAFETY: forward the original layout unchanged. The counter performs no allocations.
// Default realloc/alloc_zeroed route through these operations.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            BYTES.fetch_add(l.size() as isize, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        BYTES.fetch_sub(l.size() as isize, Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}
fn live() -> isize {
    BYTES.load(Relaxed)
}

#[derive(Default)]
struct Host {
    cpu: Vec<(AssetUid, CookedAsset)>,
    gpu: Vec<GpuResidencyEvent>,
}

impl Host {
    fn advance(&mut self, app: &mut Application, point: city::Point) {
        metro::camera(app, point);
        for (id, asset) in self.cpu.drain(..) {
            app.install_streamed_asset(id, asset);
        }
        app.apply_gpu_residency_events(self.gpu.drain(..));
        app.simulate(1. / 60.).unwrap();
        let (uploads, evictions) = app.take_frame_gpu_ops();
        drop(app.drain_streaming_outputs());
        let mut reads = std::collections::BTreeMap::new();
        for action in app.drain_lifecycle_actions() {
            match action {
                LifecycleAction::RequestLoad { uid, kind, .. }
                    if !app.assets.is_resident(kind, uid) =>
                {
                    reads.insert(uid, kind);
                }
                LifecycleAction::CancelLoad { uid, .. } => {
                    reads.remove(&uid);
                }
                _ => {}
            }
        }
        for (id, kind) in reads {
            let asset = city::read(id);
            assert_eq!(asset.kind(), kind);
            self.cpu.push((id, asset));
        }
        for (uid, kind) in uploads {
            self.gpu.push(GpuResidencyEvent::Ready {
                uid,
                kind,
                version: app.assets.resident_version(kind, uid).unwrap(),
                vram_bytes: 0,
            });
        }
        for (uid, kind) in evictions {
            self.gpu.push(GpuResidencyEvent::Evicted { uid, kind });
        }
    }
}

fn snapshot(app: &Application, phase: &str) {
    let ecs = &app.worlds[&WORLD].ecs;
    let mut reserved = 0;
    let mut inline = 0;
    let mut tables = std::collections::HashSet::new();
    for a in ecs.archetypes().iter() {
        let width = a
            .table_components()
            .map(|id| ecs.components().get_info(id).unwrap().layout().size())
            .sum::<usize>();
        inline += width * a.len() as usize;
        if tables.insert(a.table_id().as_u32()) {
            reserved += width * ecs.storages().tables.get(a.table_id()).unwrap().capacity();
        }
    }
    println!(
        "{phase} entities={} dense_inline={inline} dense_reserved={reserved} store={} live={}",
        ecs.entity_count(),
        app.assets.total_cpu_bytes(),
        live()
    );
}

// The route and grace period use the normal Play schedule. Retain only test
// references to the already idle files, so we can isolate their exact Rust
// allocation cost after the real owners have released them.
#[test]
#[ignore = "process-wide heap meter, run alone with --test-threads=1"]
fn city_release() {
    let start = live();
    {
        let mut app = metro::start();
        let mut host = Host::default();
        let steps = metro::route();
        let far = steps.last().unwrap().point;
        let mut floor = None;
        for round in 1..=3 {
            let mut audit = metro::Audit::default();
            for step in &steps {
                host.advance(&mut app, step.point);
                audit.observe_ecs(&app, step);
                if step.checkpoint && step.phase == "still" {
                    snapshot(&app, "still");
                }
            }
            audit.report();
            drop(audit);
            snapshot(&app, "depart");
            let stats = app.lifecycle.stats();
            let mut idle = Vec::new();
            let mut estimate = 0;
            for entry in app
                .lifecycle
                .entries()
                .filter(|e| e.kind == ResourceKind::Cell && e.ref_count == 0 && e.pin_count == 0)
            {
                if let Some((_, cell)) = app.assets.section_by_uid(entry.uid) {
                    estimate += entry.cpu_bytes;
                    idle.push(cell);
                }
            }
            println!(
                "round={round} depart={stats:?} idle_cells={} estimate={estimate}",
                idle.len()
            );
            let mut frames = 0;
            loop {
                host.advance(&mut app, far);
                frames += 1;
                if frames > app.lifecycle.budget.grace_ttl_frames
                    && host.cpu.is_empty()
                    && host.gpu.is_empty()
                    && app.lifecycle.stats().grace_count == 0
                {
                    break;
                }
                assert!(frames < 10000, "eviction backlog failed to drain");
            }
            assert!(
                idle.iter()
                    .all(|cell| std::sync::Arc::strong_count(cell) == 1)
            );
            let before = live();
            idle.clear();
            let bytes = before - live();
            drop(idle);

            let stats = app.lifecycle.stats();
            assert!(
                !app.lifecycle
                    .entries()
                    .any(|e| matches!(e.state, AssetResidencyState::Evicting { .. })
                        || e.state.is_in_flight())
            );
            snapshot(&app, "grace");
            let net = live();
            println!(
                "round={round} grace={stats:?} frames={frames} idle_file_heap={bytes} net={net}"
            );
            assert!(
                bytes > 0 && estimate.abs_diff(bytes as u64) < bytes as u64 / 5,
                "idle Cell budget diverges from measured payload allocations"
            );
            let baseline = *floor.get_or_insert((
                net,
                stats.active_leases,
                app.worlds[&WORLD].ecs.entity_count(),
            ));
            assert_eq!(stats.active_leases, baseline.1);
            assert_eq!(app.worlds[&WORLD].ecs.entity_count(), baseline.2);
            assert!(
                net < baseline.0 + 64 * 1024 * 1024,
                "post-grace heap grew by {} bytes",
                net - baseline.0
            );
        }
        let before = live();
        app.stop_play_session(None);
        // Standalone Play uses WORLD_MAIN. A scene reset discards that World.
        // Isolated WORLD_PLAY teardown is covered by the compact model tests.
        app.load_scene_asset(&Default::default(), 1280, 720)
            .unwrap();
        let world_bytes = before - live();
        assert_eq!(app.lifecycle.stats().active_leases, 0);
        let _ = app.reclaim_unused_now();
        let events = app
            .drain_gpu_evictions()
            .into_iter()
            .map(|(uid, kind)| GpuResidencyEvent::Evicted { uid, kind });
        app.apply_gpu_residency_events(events);
        println!(
            "stop_and_reset world_and_assets_heap={world_bytes} remaining={} assets={} stats={:?}",
            live(),
            app.assets.total_cpu_bytes(),
            app.lifecycle.stats()
        );
        let before = live();
        drop((app, host));
        println!("host_and_app_heap={}", before - live());
    }
    println!("post_drop_delta={}", live() - start);
}

#[test]
fn retired_upload_cannot_complete_a_later_read() {
    use falx_runtime::residency::AssetLifecycleManager;
    let mut mgr = AssetLifecycleManager::default();
    let uid = AssetUid::deterministic("mesh", "delayed");
    let kind = ResourceKind::Mesh;
    let a = mgr.acquire_lease(uid, kind, 0, true);
    mgr.on_cpu_ready(uid, kind, 1, 128);
    assert_eq!(mgr.pending_gpu_uploads(|_, _| true), [(uid, kind)]);
    mgr.release_lease(a);
    assert_eq!(mgr.evict_unused_now(9), [(uid, kind)]);
    let b = mgr.acquire_lease(uid, kind, 0, true);
    mgr.on_gpu_event(GpuResidencyEvent::Ready {
        uid,
        kind,
        version: 1,
        vram_bytes: 256,
    });
    assert!(mgr.entry(uid, kind).unwrap().state.is_in_flight());
    mgr.on_cpu_ready(uid, kind, 3, 128);
    assert_eq!(mgr.pending_gpu_uploads(|_, _| true), [(uid, kind)]);
    mgr.on_gpu_event(GpuResidencyEvent::Ready {
        uid,
        kind,
        version: 3,
        vram_bytes: 512,
    });
    mgr.on_gpu_event(GpuResidencyEvent::RemovedVersion {
        uid,
        kind,
        version: 1,
    });
    mgr.on_gpu_event(GpuResidencyEvent::Failed {
        uid,
        kind,
        version: 1,
        message: "late".into(),
    });
    mgr.pump_evictions(20);
    assert!(mgr.is_gpu_ready(uid, kind));
    assert_eq!(mgr.stats().vram_bytes, 512);
    mgr.release_lease(b);
    mgr.evict_unused_now(21);
    mgr.pump_evictions(24);
    assert_eq!(
        mgr.entry(uid, kind).unwrap().state,
        AssetResidencyState::Unloaded
    );
}

#[test]
fn last_pin_cancels_a_pending_shared_read_once() {
    let mut mgr = falx_runtime::residency::AssetLifecycleManager::default();
    let uid = AssetUid::deterministic("mesh", "pin");
    let kind = ResourceKind::Mesh;
    let lease = mgr.acquire_lease(uid, kind, 1, false);
    mgr.pin_asset(uid, kind);
    mgr.drain_actions();
    mgr.release_lease(lease);
    assert!(mgr.drain_actions().is_empty());
    mgr.unpin_asset(uid, kind);
    mgr.unpin_asset(uid, kind);
    assert_eq!(
        mgr.drain_actions(),
        [LifecycleAction::CancelLoad { uid, kind }]
    );
}
