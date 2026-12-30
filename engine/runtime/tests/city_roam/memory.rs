//! Opt-in, process-wide Rust heap metering for one isolated test process.
//! Requested bytes exclude allocator slack, native driver allocations and VRAM.
//! Frame deltas exclude host/fixture generation. Overall live includes both.
use super::{Application, WORLD};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    collections::{BTreeMap, HashSet},
    sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering::Relaxed},
};

struct Counted;
#[global_allocator]
static ALLOC: Counted = Counted;
static ENABLED: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);
static FRAME_PEAK: AtomicIsize = AtomicIsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

fn allocated(new: usize, old: usize) {
    if ENABLED.load(Relaxed) {
        BYTES.fetch_add(new, Relaxed);
        ALLOCS.fetch_add(1, Relaxed);
        let delta = new as isize - old as isize;
        let live = LIVE.fetch_add(delta, Relaxed) + delta;
        PEAK.fetch_max(live, Relaxed);
        FRAME_PEAK.fetch_max(live, Relaxed);
    }
}

// SAFETY: every allocation and deallocation uses System with the caller's exact
// layout. Metering uses only atomics, with no allocation or pointer adjustment.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            allocated(layout.size(), 0);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            allocated(layout.size(), 0);
        }
        p
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, size) };
        if !p.is_null() {
            allocated(size, layout.size());
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ENABLED.load(Relaxed) {
            LIVE.fetch_sub(layout.size() as isize, Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[derive(Default)]
struct Phase {
    frames: usize,
    allocations: usize,
    bytes: usize,
    inline: usize,
    max_inline: usize,
    live: isize,
    max_live: isize,
}

#[derive(Default)]
pub(super) struct Samples(BTreeMap<&'static str, Phase>);

pub(super) fn begin() -> Option<(usize, usize)> {
    ENABLED.load(Relaxed).then(|| {
        FRAME_PEAK.store(live(), Relaxed);
        (ALLOCS.load(Relaxed), BYTES.load(Relaxed))
    })
}

impl Samples {
    pub(super) fn frame(
        &mut self,
        phase: &'static str,
        before: Option<(usize, usize)>,
        app: &Application,
    ) {
        if let Some((n, b)) = before {
            let count = ALLOCS.load(Relaxed) - n;
            let bytes = BYTES.load(Relaxed) - b;
            let peak = FRAME_PEAK.load(Relaxed);
            let live = live();
            let ecs = &app.worlds[&WORLD].ecs;
            let row = self.0.entry(phase).or_default();
            row.frames += 1;
            row.allocations += count;
            row.bytes += bytes;
            row.inline = ecs
                .archetypes()
                .iter()
                .map(|a| {
                    let stride: usize = a
                        .iter_components()
                        .map(|id| ecs.components().get_info(id).unwrap().layout().size())
                        .sum();
                    stride * a.len() as usize
                })
                .sum();
            row.max_inline = row.max_inline.max(row.inline);
            row.live = live;
            row.max_live = row.max_live.max(peak);
        }
    }

    pub(super) fn report(&self) {
        for (phase, row) in &self.0 {
            let (n, count, bytes) = (row.frames, row.allocations, row.bytes);
            println!(
                "alloc/{phase} n={n} allocations={count} bytes={bytes} per_frame={:.2} bytes_per_frame={:.2}",
                count as f64 / n as f64,
                bytes as f64 / n as f64
            );
            // Inline is a subset of the heap. Live includes retained host state.
            // Peaks here only sample ECS intervals, unlike the whole-run PEAK.
            println!(
                "memory/{phase} end_inline={} peak_inline={} end_live={} peak_live={}",
                row.inline, row.max_inline, row.live, row.max_live
            );
        }
    }
}

pub(super) fn snapshot(app: &Application, phase: &str) {
    if !ENABLED.load(Relaxed) {
        return;
    }
    let live = LIVE.load(Relaxed);
    let peak = PEAK.load(Relaxed);
    let world = &app.worlds[&WORLD];
    let ecs = &world.ecs;
    let mut counts = BTreeMap::new();
    let mut inline = 0;
    let mut dense_reserved = 0;
    let mut sparse = 0;
    let mut seen = HashSet::new();
    for a in ecs.archetypes().iter() {
        for id in a.iter_components() {
            let info = ecs.components().get_info(id).unwrap();
            let bytes = info.layout().size();
            let count = a.len() as usize;
            inline += bytes * count;
            let row = counts.entry(id).or_insert((0, bytes));
            row.0 += count;
        }
        if seen.insert(a.table_id().as_u32()) {
            let cap = ecs.storages().tables.get(a.table_id()).unwrap().capacity();
            dense_reserved += a
                .table_components()
                .map(|id| ecs.components().get_info(id).unwrap().layout().size() * cap)
                .sum::<usize>();
        }
        sparse += a
            .sparse_set_components()
            .map(|id| ecs.components().get_info(id).unwrap().layout().size() * a.len() as usize)
            .sum::<usize>();
    }
    let index_entries: usize = world
        .mounted_cells()
        .map(|c| c.source_id_to_entity.len())
        .sum();
    println!(
        "heap/{phase} entities={} inline={inline} sparse={sparse} dense_reserved={dense_reserved} archetypes={} tables={} file_index={index_entries} assets={} live={live} peak={peak}",
        ecs.entity_count(),
        ecs.archetypes().len(),
        seen.len(),
        app.assets.total_cpu_bytes()
    );
    if phase == "intersection" {
        for (id, (count, size)) in counts {
            let name = ecs.components().get_info(id).unwrap().name();
            if count > 0 {
                println!(
                    "component {id:?} {name} count={count} size={size} inline={}",
                    count * size
                );
            }
        }
    }
}

#[test]
#[ignore = "heap accounting requires --exact memory::city_memory --test-threads=1"]
fn city_memory() {
    measure(|| {
        let mut run = super::Roam::start();
        run.run();
        run.samples.report();
    });
}

#[test]
#[ignore = "isolated heap accounting, use --exact memory::city_hlod_ecs_memory --test-threads=1"]
fn city_hlod_ecs_memory() {
    measure(|| super::run_metro(true));
}

pub(super) fn live() -> isize {
    LIVE.load(Relaxed)
}

pub(super) fn measure(run: impl FnOnce()) {
    struct Meter;
    impl Drop for Meter {
        fn drop(&mut self) {
            ENABLED.store(false, Relaxed);
        }
    }
    assert!(!ENABLED.swap(true, Relaxed));
    let _guard = Meter;
    LIVE.store(0, Relaxed);
    PEAK.store(0, Relaxed);
    BYTES.store(0, Relaxed);
    ALLOCS.store(0, Relaxed);
    run();
    println!(
        "heap/drop live={} peak={} total_bytes={} total_allocations={}",
        LIVE.load(Relaxed),
        PEAK.load(Relaxed),
        BYTES.load(Relaxed),
        ALLOCS.load(Relaxed)
    );
}
pub(super) fn drain(r: &mut super::Roam) {
    use falx_runtime::scene::{
        Lod, LodLeases, LodState, MeshRenderer, WorldBounds, streaming::lod_cut::MeshBinding,
    };
    println!(
        "layout renderer={} lod={} bounds={} leases={} state={} binding={}",
        size_of::<MeshRenderer>(),
        size_of::<Lod>(),
        size_of::<WorldBounds>(),
        size_of::<LodLeases>(),
        size_of::<LodState>(),
        size_of::<MeshBinding>()
    );
    // Keep the same Application, Level placements, host and allocator for each revisit.
    for cycle in 0..3 {
        if cycle != 0 {
            for _ in 0..150 {
                r.advance("reenter", [304., 1024.], true);
            }
            snapshot(&r.app, "reenter");
        }
        let budget = r.app.lifecycle.budget;
        let frames = budget.grace_ttl_frames as usize
            + r.app
                .lifecycle
                .stats()
                .total_entries
                .div_ceil(budget.max_evictions_per_frame.max(1))
            + 32;
        for _ in 0..frames {
            r.advance("away", [-512., 1024.], true);
        }
        let stats = r.app.lifecycle.stats();
        println!("cycle={cycle} after_grace={stats:?}");
        snapshot(&r.app, "away");
        if let Some(models) = r.app.worlds[&WORLD]
            .ecs
            .get_resource::<falx_runtime::scene::MeshDescriptors>()
        {
            println!(
                "after_grace definitions={} overrides={} {:?}",
                models.len(),
                models.override_count(),
                models.memory()
            );
        }
        assert_eq!((stats.grace_count, stats.failed_count), (0, 0));
        assert!(r.host.cpu.is_empty() && r.host.gpu.is_empty());
        assert!(
            r.app.worlds[&WORLD]
                .mounted_cells()
                .all(|c| c.local_id.is_persistent() || c.source_id_to_entity.contains_key(&2))
        );
    }
    r.app.stop_play_session(None);
    println!(
        "stopped world_retained={} live={}",
        r.app.worlds.contains_key(&WORLD),
        live()
    );
    let assets = r.app.assets.clone();
    drop(std::mem::take(&mut r.app));
    println!(
        "retaining_store live={} slots={}",
        live(),
        assets.mesh_slot_count()
    );
    drop(assets);
    println!("after_app live={}", live());
}
