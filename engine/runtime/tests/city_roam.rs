//! CPU-only Play benchmark. Run with cargo test --release --locked -p falx-runtime
//! --test city_roam -- --ignored --nocapture --test-threads=1.
//! All routes include asset installation, game schedules and residency queues.
//! ECS-only runs skip RenderScene extraction. File runs use the v8 Cook output.
//! GPU acknowledgements here are simulated, see city_gpu for pixel verification.
#[path = "city_roam/city.rs"]
mod city;
#[path = "city_roam/files.rs"]
mod files;

#[test]
#[ignore = "run falx-build city_cook before reading the v8 files"]
fn city_hlod_files() {
    run_route(true, true);
}

#[test]
#[ignore = "v8 CPU extraction, simulated GPU acknowledgements"]
fn city_hlod_extract() {
    run_route(false, true);
}

#[test]
#[ignore = "isolated allocator measurement with actual v8 files"]
fn city_hlod_heap() {
    memory::measure(|| run_route(true, true));
}
#[path = "city_roam/memory.rs"]
mod memory;
#[path = "city_roam/spatial.rs"]
mod spatial;

use falx_runtime::{
    application::{Application, WorldCommand},
    fileloader::{
        cooked::CookedAsset,
        uid::{AssetUid, ResourceKind},
    },
    residency::{GpuResidencyEvent, LifecycleAction},
    scene::streaming::{CellMountBudget, lod_cut::BindingStats},
};
use std::{
    collections::{BTreeMap, HashSet},
    time::{Duration, Instant},
};

use city::{Point, WORLD, metro};

#[derive(Default)]
struct Traffic {
    requests: usize,
    seen: HashSet<AssetUid>,
    reads: HashSet<AssetUid>,
    reloads: usize,
    geometry: HashSet<([u32; 3], usize)>,
    distinct_cells: HashSet<AssetUid>,
    cancels: usize,
    evictions: usize,
    mounts: usize,
    unmounts: usize,
    peak_cells: usize,
    peak_levels: usize,
    peak_primitives: usize,
    peak_active: usize,
    deferred_frames: usize,
    peak_deferred: usize,
    oversized: usize,
    slowest_cell_us: u64,
    candidates: usize,
    distances: usize,
    levels: usize,
    lod_scans: usize,
    lod_selections: usize,
    mesh_scans: usize,
    mesh_changes: usize,
    material_builds: usize,
    commits: usize,
    uploads: usize,
}

// One simulated frame to read a requested file, one further frame for GPU uploads.
#[derive(Default)]
struct Host {
    files: Option<files::Files>,
    generate: Duration,
    cpu: Vec<(AssetUid, CookedAsset)>,
    gpu: Vec<GpuResidencyEvent>,
}

impl Host {
    fn dispatch(
        &mut self,
        app: &Application,
        actions: Vec<LifecycleAction>,
        uploads: Vec<(AssetUid, ResourceKind)>,
        evictions: Vec<(AssetUid, ResourceKind)>,
        traffic: &mut Traffic,
    ) {
        let mut pending = BTreeMap::new();
        for action in actions {
            match action {
                LifecycleAction::RequestLoad { uid, kind, .. } => {
                    traffic.requests += 1;
                    traffic.seen.insert(uid);
                    if !app.assets.is_resident(kind, uid) {
                        pending.insert(uid, kind);
                    }
                }
                LifecycleAction::CancelLoad { uid, .. } => {
                    traffic.cancels += 1;
                    pending.remove(&uid);
                }
                LifecycleAction::EvictAsset { .. } => traffic.evictions += 1,
            }
        }
        for (uid, kind) in pending {
            traffic.reloads += usize::from(!traffic.reads.insert(uid));
            let asset = if let Some(files) = &mut self.files {
                files.load(uid, kind)
            } else {
                let start = Instant::now();
                let asset = city::read(uid);
                self.generate += start.elapsed();
                asset
            };
            assert_eq!(asset.kind(), kind);
            match &asset {
                CookedAsset::Mesh(m) => {
                    m.validate().unwrap();
                    // This fixture's dimensions and index count identify distinct meshes.
                    traffic
                        .geometry
                        .insert((m.aabb_max.map(f32::to_bits), m.indices.len()));
                }
                CookedAsset::MapCell(c) if !c.cell_id().is_persistent() => {
                    traffic.distinct_cells.insert(uid);
                }
                CookedAsset::Cell(s) if !s.cell_id.is_persistent() => {
                    traffic.distinct_cells.insert(uid);
                }
                _ => {}
            }
            self.cpu.push((uid, asset));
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

#[derive(Default)]
struct Roam {
    ecs_only: bool,
    app: Application,
    host: Host,
    traffic: Traffic,
    samples: memory::Samples,
    unmounts: usize,
    files_applied: usize,
    install: Duration,
    receipts: Duration,
    mounted: HashSet<u64>,
    phases: BTreeMap<&'static str, Vec<Duration>>,
}

impl Roam {
    fn start() -> Self {
        let app = city::start();
        Self {
            app,
            ..Default::default()
        }
    }

    fn metropolis() -> Self {
        Self {
            app: metro::start(),
            ..Default::default()
        }
    }

    fn frame(&mut self, phase: &'static str, point: Point) {
        self.advance(phase, point, false);
    }

    fn advance(&mut self, phase: &'static str, point: Point, dense: bool) {
        let app = &mut self.app;
        let before = memory::begin();
        let start = Instant::now();
        if dense {
            metro::camera(app, point);
        } else {
            city::camera(app, point);
        }
        self.files_applied = self.host.cpu.len();
        let install = Instant::now();
        for (id, asset) in self.host.cpu.drain(..) {
            app.install_streamed_asset(id, asset);
        }
        self.install = install.elapsed();
        let receipts = Instant::now();
        app.apply_gpu_residency_events(self.host.gpu.drain(..));
        self.receipts = receipts.elapsed();
        if self.ecs_only {
            app.simulate(1. / 60.).unwrap();
        } else {
            drop(std::hint::black_box(app.frame(1. / 60.).unwrap()));
        }
        let (uploads, evictions) = app.take_frame_gpu_ops();
        let actions = app.drain_lifecycle_actions();
        self.unmounts = app
            .drain_streaming_outputs()
            .iter()
            .map(|(_, o)| o.cells_unmounted.len())
            .sum();
        let elapsed = start.elapsed();
        self.samples.frame(phase, before, app);
        self.phases.entry(phase).or_default().push(elapsed);

        let t = &mut self.traffic;
        if !dense && matches!(phase, "still" | "return") {
            assert!(
                !actions
                    .iter()
                    .any(|a| matches!(a, LifecycleAction::RequestLoad { .. })),
                "{phase}: unexpected read in warm area"
            );
        }
        if phase == "still" {
            assert!(uploads.is_empty(), "repeated GPU uploads");
        }
        t.uploads += uploads.len();
        self.host.dispatch(app, actions, uploads, evictions, t);
        if dense {
            return;
        }
        let mut current = HashSet::new();
        let mut levels = 0;
        let world = &app.worlds[&WORLD];
        let mut active = 0;
        for cell in world.mounted_cells() {
            if cell.local_id.is_persistent() {
                levels += 1;
            } else {
                assert_eq!(
                    cell.source_id_to_entity.len(),
                    city::MODELS as usize,
                    "partially committed cell in {phase}"
                );
                assert!(current.insert(cell.instance));
                if cell.active {
                    active += cell.source_id_to_entity.len();
                }
            }
        }
        if let Some(state) = world.streaming_state() {
            let stats = state.mount_stats;
            let binding = world.ecs.resource::<BindingStats>();
            t.candidates += stats.candidate_cells;
            t.distances += stats.distance_tests;
            t.levels += stats.level_distance_tests;
            t.lod_scans += binding.lod_scanned;
            t.lod_selections += binding.lod_selected;
            t.mesh_scans += binding.mesh_scanned;
            t.mesh_changes += binding.mesh_changed;
            t.material_builds += binding.materials_rebuilt;
            t.commits += binding.bindings_committed;
            if phase == "still" {
                assert_eq!(
                    binding.materials_rebuilt, 0,
                    "idle dependencies: {binding:?}"
                );
                assert_eq!(binding.bindings_committed, 0, "idle bindings: {binding:?}");
                assert_eq!((binding.leases_acquired, binding.leases_released), (0, 0));
                assert!(stats.distance_tests < city::CELLS as usize);
            }
            let limit = state.mount_budget.max_entities_per_frame;
            assert!(limit == 0 || stats.mounted_entities <= limit || stats.mounted_cells == 1);
            t.deferred_frames += usize::from(stats.deferred_cells > 0);
            t.peak_deferred = t.peak_deferred.max(stats.deferred_cells);
            t.oversized += stats.oversized_cells;
            t.slowest_cell_us = t.slowest_cell_us.max(stats.slowest_cell_us);
        }
        t.mounts += current.difference(&self.mounted).count();
        t.unmounts += self.mounted.difference(&current).count();
        t.peak_cells = t.peak_cells.max(current.len());
        t.peak_levels = t.peak_levels.max(levels);
        t.peak_active = t.peak_active.max(active);
        t.peak_primitives = t
            .peak_primitives
            .max(app.render_scenes[&WORLD].primitives.len());
        self.mounted = current;
    }

    fn hold(&mut self, phase: &'static str, p: Point, frames: usize) {
        for _ in 0..frames {
            self.frame(phase, p);
        }
    }

    fn check(&self, phase: &str, p: Point) {
        memory::snapshot(&self.app, phase);
        city::assert_settled(&self.app, phase, p);
        assert!(self.host.cpu.is_empty() && self.host.gpu.is_empty());
    }

    fn run(&mut self) {
        for step in city::route() {
            self.frame(step.phase, step.point);
            if step.checkpoint {
                self.check(step.phase, step.point);
            }
        }
        self.finish();
        assert!(self.traffic.geometry.len() >= city::VARIANTS as usize);
        assert!(self.traffic.mounts > self.traffic.distinct_cells.len());
    }

    fn finish(&mut self) {
        let far = [-1024., -1024.];
        self.hold("exit", far, 4);
        memory::snapshot(&self.app, "exit");
        let stats = self.app.lifecycle.stats();
        println!("exit: {stats:?}");
        assert_eq!(stats.active_leases, 0);
        assert!(stats.grace_count > 0);
        assert_eq!(self.app.worlds[&WORLD].mounted_cells().count(), 0);
        assert!(self.app.render_scenes[&WORLD].primitives.is_empty());
        let budget = self.app.lifecycle.budget;
        self.hold(
            "grace",
            far,
            budget.grace_ttl_frames as usize
                + stats
                    .grace_count
                    .div_ceil(budget.max_evictions_per_frame.max(1))
                + 2,
        );
        let stats = self.app.lifecycle.stats();
        memory::snapshot(&self.app, "grace");
        println!("end: {stats:?}");
        assert_eq!(
            (
                stats.active_leases,
                stats.grace_count,
                stats.failed_count,
                stats.cpu_bytes,
                stats.vram_bytes
            ),
            (0, 0, 0, 0, 0)
        );
        assert!(self.host.cpu.is_empty() && self.host.gpu.is_empty());
        let t = &self.traffic;
        assert_eq!(t.mounts, t.unmounts);
        println!(
            "requests={} unique={} reads={} reloads={} cancel={} evict={} meshes={} cells={} mounts={} unmounts={} peak_levels={} peak_cells={} peak_active={} peak_primitives={}",
            t.requests,
            t.seen.len(),
            t.reads.len() + t.reloads,
            t.reloads,
            t.cancels,
            t.evictions,
            t.geometry.len(),
            t.distinct_cells.len(),
            t.mounts,
            t.unmounts,
            t.peak_levels,
            t.peak_cells,
            t.peak_active,
            t.peak_primitives
        );
        println!(
            "deferred_frames={} peak_deferred={} oversized={} slowest_cell_us={}",
            t.deferred_frames, t.peak_deferred, t.oversized, t.slowest_cell_us
        );
        println!(
            "work candidates={} cell_distances={} level_distances={} lod_scans={} selections={} mesh_scans={} changes={} material_builds={} commits={} uploads={}",
            t.candidates,
            t.distances,
            t.levels,
            t.lod_scans,
            t.lod_selections,
            t.mesh_scans,
            t.mesh_changes,
            t.material_builds,
            t.commits,
            t.uploads
        );
        for (phase, samples) in &mut self.phases {
            city::report(phase, samples);
        }
    }
}

#[test]
#[ignore = "million-building Play benchmark with streamed traffic and two HLOD layers"]
fn city_hlod_roam() {
    run_metro(false);
}

#[test]
#[ignore = "million-building ECS benchmark without render extraction or scene sync"]
fn city_hlod_ecs() {
    run_metro(true);
}

/// Consume the actual first teleport batch once in an empty store. No simulation,
/// lifecycle notification, mounting or retirement occurs inside this timer.
#[test]
#[ignore = "separate store-only control for the teleport spike"]
fn city_hlod_install() {
    let mut r = Roam {
        app: metro::start(),
        ecs_only: true,
        ..Default::default()
    };
    for step in metro::route() {
        r.advance(step.phase, step.point, true);
        if step.phase == "teleport" {
            break;
        }
    }
    let store = falx_runtime::scene::AssetStore::default();
    let batch = std::mem::take(&mut r.host.cpu);
    let count = batch.len();
    let mut rows = 0;
    let mut cells = 0;
    let start = Instant::now();
    for (uid, asset) in batch {
        if let CookedAsset::Cell(cell) = &asset {
            rows += cell.entities.len();
            cells += 1;
        }
        store.upsert_cooked_owned(uid, asset);
    }
    let elapsed = start.elapsed();
    assert!(rows > 0);
    println!("store only: files={count} cells={cells} rows={rows} elapsed={elapsed:?}");
}

fn run_metro(ecs_only: bool) {
    run_route(ecs_only, false);
}

fn run_route(ecs_only: bool, disk: bool) {
    let boot = Instant::now();
    let mut r = Roam {
        app: metro::start_with_files(disk),
        ..Default::default()
    };
    r.host.files = disk.then(|| {
        files::Files::new(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
    });
    let mut frames = Vec::new();
    let start = Instant::now();
    let startup = start.duration_since(boot);
    let mut ready = false;
    r.ecs_only = ecs_only;
    let mut boundary = BindingStats::default();
    let mut still = BindingStats::default();
    let mut refreshes = BTreeMap::new();
    let mut audit = metro::Audit::default();
    for step in metro::route() {
        r.advance(step.phase, step.point, true);
        let world = &r.app.worlds[&WORLD];
        let b = world.ecs.resource::<BindingStats>();
        let stats = world
            .streaming_state()
            .map(|s| s.mount_stats)
            .unwrap_or_default();
        frames.push((
            step.phase,
            *r.phases[step.phase].last().unwrap(),
            stats,
            *b,
            r.unmounts,
            r.traffic.evictions,
            world.ecs.entity_count(),
            r.files_applied,
            r.install.as_micros(),
            r.receipts.as_micros(),
        ));
        if frames.len() == 1 {
            println!("first={:?}", start.elapsed());
        }
        if b.full_refresh {
            *refreshes.entry(step.phase).or_insert(0) += 1;
        }
        if step.phase == "still" {
            still.lod_scanned += b.lod_scanned;
            still.lod_visited += b.lod_visited;
            still.lod_selected += b.lod_selected;
            still.mesh_scanned += b.mesh_scanned;
            still.mesh_changed += b.mesh_changed;
        }
        if step.phase == "boundary" {
            boundary.lod_scanned += b.lod_scanned;
            boundary.lod_selected += b.lod_selected;
            boundary.lod_reused += b.lod_reused;
            boundary.lod_switches += b.lod_switches;
            boundary.mesh_changed += b.mesh_changed;
            boundary.materials_rebuilt += b.materials_rebuilt;
            boundary.bindings_committed += b.bindings_committed;
        }
        let covered = if ecs_only {
            audit.observe_ecs(&r.app, &step)
        } else {
            audit.observe(&r.app, &step)
        };
        if covered && !ready {
            ready = true;
            println!(
                "first coverage frame={} wall={:?}",
                frames.len(),
                start.elapsed()
            );
        }
        if step.checkpoint {
            println!(
                "checkpoint/{} wall={:?} {:?}",
                step.phase,
                start.elapsed(),
                r.app.lifecycle.stats()
            );
            memory::snapshot(&r.app, step.phase);
        }
    }
    println!(
        "route wall={:?} virtual generation={:?}",
        start.elapsed(),
        r.host.generate
    );
    if let Some(files) = &r.host.files {
        assert_eq!(frames.len(), 1168);
        assert!(ready && boundary.lod_switches > 0);
        println!("startup={startup:?}");
        files.report();
        let mut rows = 0;
        let mut batches = 0;
        let mut bulk = 0;
        let mut owned = 0;
        let mut models = 0;
        let mut groups = 0;
        let mut rules = 0;
        for (_, _, stats, ..) in &frames {
            let c = stats.columns;
            assert_eq!(stats.mounted_entities, c.reserved_rows);
            rows += c.reserved_rows;
            batches += c.batches;
            bulk += c.bulk_writes;
            owned += c.owned_writes;
            models += c.models;
            groups += c.groups;
            rules += c.rules;
        }
        assert!(rows > 0 && bulk > 0 && models > 0);
        println!(
            "columns reserved_rows={rows} batches={batches} bulk={bulk} owned={owned} models={models} groups={groups} rules={rules}"
        );
    }
    if std::env::var_os("FALX_CITY_TRACE").is_some() {
        println!(
            "phase,frame,us,prepare,structure,mount_us,mounts,rows,oversize,deferred,unmounts,releases,evict_total,eligible,visited,selected,reused,rules,switches,jobs,commits,entities,files,install,receipts"
        );
        for (i, (p, d, s, b, u, e, n, files, install, receipts)) in frames.iter().enumerate() {
            println!(
                "{p},{i},{},{},{},{},{},{},{},{},{u},{},{e},{},{},{},{},{},{},{},{},{n},{files},{install},{receipts}",
                d.as_micros(),
                s.prepare_us,
                s.structure_us,
                s.elapsed_us,
                s.mounted_cells,
                s.mounted_entities,
                s.oversized_cells,
                s.deferred_cells,
                b.leases_released,
                b.lod_scanned,
                b.lod_visited,
                b.lod_selected,
                b.lod_reused,
                b.lod_rule_reads,
                b.lod_switches,
                b.mesh_changed,
                b.bindings_committed
            );
        }
    }
    r.samples.report();
    audit.report();
    println!("full binding refreshes={refreshes:?}");
    println!(
        "still LOD eligible={} visited={} evaluated={} mesh_scans={} jobs={}",
        still.lod_scanned,
        still.lod_visited,
        still.lod_selected,
        still.mesh_scanned,
        still.mesh_changed
    );
    println!(
        "boundary LOD scanned={} evaluated={} reused={} switches={}",
        boundary.lod_scanned, boundary.lod_selected, boundary.lod_reused, boundary.lod_switches
    );
    println!(
        "boundary total jobs={} rebuilt={} commits={}",
        boundary.mesh_changed, boundary.materials_rebuilt, boundary.bindings_committed
    );
    let t = &r.traffic;
    println!(
        "unique_reads={} reloads={} uploads={}",
        t.reads.len(),
        t.reloads,
        t.uploads
    );
    for (phase, samples) in &mut r.phases {
        city::report(phase, samples);
    }
    if memory::begin().is_some() {
        memory::drain(&mut r);
    }
}

#[test]
#[ignore = "isolate raw distance and four thresholds on resident buildings, no hysteresis or IO"]
fn city_hlod_math() {
    use falx_runtime::scene::{Lod, WorldBounds, streaming::lod_cut::rules::LodRuleTable};
    use std::hint::black_box;
    let mut r = Roam::metropolis();
    r.ecs_only = true;
    for step in metro::route() {
        r.advance(step.phase, step.point, true);
        if step.phase == "still" && step.checkpoint {
            break;
        }
    }
    let ecs = &r.app.worlds[&WORLD].ecs;
    let rules = ecs.resource::<LodRuleTable>();
    let mut query = ecs.try_query::<(&WorldBounds, &Lod)>().unwrap();
    let buildings: Vec<_> = query
        .iter(ecs)
        .filter(|(_, l)| {
            rules
                .get(l.rule_index())
                .is_some_and(|r| r.level_count() == 4)
        })
        .collect();
    assert!(buildings.len() >= 10_000);
    let centers: Vec<_> = buildings.iter().map(|(n, _)| n.center).collect();
    let thresholds: [f32; 4] = std::array::from_fn(|i| {
        rules
            .get(buildings[0].1.rule_index())
            .unwrap()
            .threshold(i)
            .unwrap()
    });
    println!("buildings={} thresholds={thresholds:?}", buildings.len());
    let mut packed = Vec::with_capacity(1024);
    let mut indirect = Vec::with_capacity(1024);
    for i in 0..1024 {
        let mut eye = centers[0];
        eye.x = 208. + (i % 128) as f32 * 0.75;
        eye.y = 20.;
        eye.z = 1024.;
        let eye = black_box(eye);
        let now = Instant::now();
        let dense: usize = black_box(&centers)
            .iter()
            .map(|&center| {
                let d = eye.distance(center);
                thresholds.iter().position(|&t| d <= t).unwrap_or(4)
            })
            .sum();
        black_box(dense);
        packed.push(now.elapsed());
        let now = Instant::now();
        let from_nodes: usize = black_box(&buildings)
            .iter()
            .map(|(bounds, input)| {
                let d = eye.distance(bounds.center);
                let rule = rules.get(input.rule_index()).unwrap();
                (0..rule.level_count())
                    .position(|i| d <= rule.threshold(i).unwrap())
                    .unwrap_or(4)
            })
            .sum();
        black_box(from_nodes);
        indirect.push(now.elapsed());
        assert_eq!(dense, from_nodes);
    }
    city::report("packed", &mut packed);
    city::report("rule_lookup", &mut indirect);
}

#[test]
#[ignore = "independent full target-set check on every frame of the dense city"]
fn city_hlod_progress() {
    verify_progress(false);
}

#[test]
#[ignore = "separate full-file lease and target audit after city_cook"]
fn city_hlod_file_progress() {
    verify_progress(true);
}

fn verify_progress(disk: bool) {
    use falx_runtime::scene::{EntityAssetLeases, LodLeases, LodState, streaming::demand};
    let mut r = Roam::metropolis();
    r.ecs_only = true;
    if disk {
        r.host.files = Some(files::Files::new(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        ));
    }
    let mut expected = HashSet::new();
    let mut previous = HashSet::new();
    let mut held = std::collections::HashMap::new();
    let mut peak = 0;
    let mut released = 0;
    let mut frames = 0;
    for step in metro::route() {
        r.advance(step.phase, step.point, true);
        let ecs = &r.app.worlds[&WORLD].ecs;
        frames += 1;
        expected.clear();
        held.clear();
        let mut record = |lease: &falx_runtime::residency::AssetLease, target| {
            let key = (lease.uid, lease.kind);
            *held.entry(key).or_insert(0u32) += 1;
            if target {
                expected.insert(key);
            }
        };
        if let Some(mut fixed) = ecs.try_query::<&EntityAssetLeases>() {
            for holder in fixed.iter(ecs) {
                for lease in &holder.leases {
                    record(lease, true);
                }
            }
        }
        if let Some(mut lods) = ecs.try_query::<(&LodState, &LodLeases)>() {
            for (state, node) in lods.iter(ecs) {
                for (tier, leases) in &node.leased_lods {
                    for lease in leases {
                        record(lease, Some(*tier) == state.target_lod());
                    }
                }
            }
        }
        let actual = demand::scene_progress(ecs, &r.app.lifecycle);
        assert_eq!(actual.failed, 0);
        assert_eq!(actual.total, expected.len(), "{}", step.phase);
        for &(uid, kind) in &expected {
            assert!(
                demand::in_operation(ecs, uid, kind),
                "{}: {uid:?} {kind:?}",
                step.phase
            );
        }
        // Target progress excludes prefetched and retained tiers. All tiers,
        // including those tiers, must still have exactly their live receipts.
        for (&(uid, kind), &count) in &held {
            assert_eq!(r.app.lifecycle.entry(uid, kind).unwrap().ref_count, count);
        }
        for &(uid, kind) in &previous {
            if !held.contains_key(&(uid, kind)) {
                assert!(
                    r.app
                        .lifecycle
                        .entry(uid, kind)
                        .is_none_or(|e| e.ref_count == 0)
                );
                released += 1;
            }
        }
        previous.clear();
        previous.extend(held.keys().copied());
        peak = peak.max(expected.len());
        if step.checkpoint {
            println!(
                "resources/{} target={} held={} gpu_ready={} released={released}",
                step.phase,
                actual.total,
                held.len(),
                actual.gpu_ready
            );
        }
    }
    assert!(released > 0 && peak > 0);
    println!("resources frames={frames} peak_target={peak} released={released}");
    if let Some(files) = &r.host.files {
        files.report();
    }
}

#[test]
fn city_hlod_stable_cut_skips_material_work() {
    let mut r = Roam::metropolis();
    r.ecs_only = true;
    let mut audit = metro::Audit::default();
    let mut point = [0.; 2];
    for step in metro::route()
        .into_iter()
        .take_while(|s| s.phase == "skyline")
    {
        r.advance(step.phase, step.point, true);
        audit.observe_ecs(&r.app, &step);
        point = step.point;
    }
    point[0] += 1.;
    r.advance("skyline", point, true);
    let stats = r.app.worlds[&WORLD].ecs.resource::<BindingStats>();
    assert!(stats.lod_selected >= city::LEVELS as usize);
    assert_eq!(stats.mesh_changed, 0);
    assert_eq!(stats.bindings_committed, 0);
}

#[test]
fn city_hlod_skyline() {
    let mut r = Roam::metropolis();
    let mut audit = metro::Audit::default();
    for step in metro::route()
        .into_iter()
        .take_while(|s| s.phase == "skyline")
    {
        r.advance(step.phase, step.point, true);
        audit.observe(&r.app, &step);
    }
    let scene = &r.app.render_scenes[&WORLD];
    assert_eq!(
        scene.primitives.iter().filter(|p| p.desc.visible).count(),
        city::LEVELS as usize,
        "one distant representative per district"
    );
}

#[test]
fn city_cell_smoke() {
    let mut r = Roam::start();
    r.hold("cold", [256., 256.], 20);
    r.check("cold", [256., 256.]);
    assert!(r.traffic.peak_levels >= 4);
    assert!(r.traffic.peak_cells < city::CELLS as usize);
    assert!(r.traffic.deferred_frames > 0);
    r.finish();
}

#[cfg(all(feature = "multi_threaded", not(target_arch = "wasm32")))]
#[test]
fn city_executors_agree_on_residency_and_material_slots() {
    struct Configure(bool);
    impl WorldCommand for Configure {
        type Reply = ();
        fn apply(self, app: &mut Application) {
            app.worlds
                .get_mut(&WORLD)
                .unwrap()
                .set_parallel_frame_systems(self.0);
        }
    }
    let run = |parallel| {
        let mut r = Roam::start();
        r.app.dispatch(Configure(parallel));
        let mut snapshots = Vec::new();
        for (phase, point) in [
            ("first", [256., 256.]),
            ("second", [1664., 1792.]),
            ("revisit", [256., 256.]),
        ] {
            r.hold(phase, point, 20);
            r.check(phase, point);
            let mut bindings = r.app.render_scenes[&WORLD]
                .primitives
                .iter()
                .map(|p| {
                    (
                        p.desc.mesh.uid,
                        p.desc
                            .materials
                            .iter()
                            .map(|slot| slot.map(|h| h.uid))
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>();
            bindings.sort_unstable();
            snapshots.push((bindings, r.app.lifecycle.stats().active_leases));
        }
        r.finish();
        (
            snapshots,
            r.traffic.reads,
            r.traffic.mounts,
            r.traffic.unmounts,
        )
    };
    assert_eq!(run(false), run(true));
}

#[test]
#[ignore = "2 km city CPU benchmark, run alone with --nocapture"]
fn city_roam() {
    Roam::start().run();
}

/// Compare with the original eager commit path under the same per-frame workload.
#[test]
#[ignore = "2 km city CPU comparison without a Cell commit budget"]
fn city_roam_unbudgeted() {
    struct Unlimited;
    impl WorldCommand for Unlimited {
        type Reply = ();
        fn apply(self, app: &mut Application) {
            let world = app.worlds.get_mut(&WORLD).unwrap();
            world.streaming_state_mut().unwrap().mount_budget = CellMountBudget {
                max_entities_per_frame: 0,
                max_mount_us: 0,
            };
        }
    }
    let mut r = Roam::start();
    r.app.dispatch(Unlimited);
    r.run();
    assert_eq!(r.traffic.deferred_frames, 0);
    assert_eq!(r.traffic.oversized, 0);
}

/// Enable with --features ecs-monitor and run only this test. Snapshot serialization
/// and per-system clocks are deliberately absent from the comparison run above.
#[cfg(feature = "ecs-monitor")]
#[test]
#[ignore = "ECS Monitor diagnostics for city_roam"]
fn city_system_timings() {
    monitor_route(false, false);
}

#[cfg(feature = "ecs-monitor")]
#[test]
#[ignore = "ECS Monitor diagnostics for the two-level HLOD city"]
fn city_hlod_system_timings() {
    monitor_route(true, false);
}

#[cfg(feature = "ecs-monitor")]
#[test]
#[ignore = "ECS Monitor diagnostics without rendering"]
fn city_hlod_ecs_timings() {
    monitor_route(true, true);
}

#[cfg(feature = "ecs-monitor")]
fn monitor_route(dense: bool, ecs_only: bool) {
    #[derive(serde::Deserialize)]
    struct Snapshot {
        systems: Vec<String>,
        frames: Vec<Sample>,
    }
    #[derive(serde::Deserialize)]
    struct Sample {
        id: u64,
        systems: Vec<Option<u64>>,
    }
    let (mut r, route) = if dense {
        (Roam::metropolis(), metro::route())
    } else {
        (Roam::start(), city::route())
    };
    let mut timings = BTreeMap::<(&str, String), Vec<Duration>>::new();
    r.ecs_only = ecs_only;
    let mut observed = 0;
    r.app.ecs_monitor(true).unwrap();
    // Poll in batches smaller than the monitor's 120-frame history.
    for batch in route.chunks(80) {
        let first = observed as u64;
        let mut work = Vec::new();
        for step in batch {
            r.advance(step.phase, step.point, dense);
            work.push((
                r.unmounts,
                r.install.as_micros(),
                r.receipts.as_micros(),
                r.app.worlds[&WORLD]
                    .streaming_state()
                    .map(|s| s.mount_stats)
                    .unwrap_or_default(),
                *r.phases[step.phase].last().unwrap(),
            ));
        }
        let snapshot = serde_json::to_value(r.app.ecs_monitor(true).unwrap()).unwrap();
        let snapshot: Snapshot = serde_json::from_value(snapshot).unwrap();
        for frame in snapshot.frames.into_iter().filter(|f| f.id >= first) {
            let phase = batch[(frame.id - first) as usize].phase;
            assert_eq!(snapshot.systems.len(), frame.systems.len());
            observed += 1;
            for (name, elapsed) in snapshot.systems.iter().zip(frame.systems) {
                if let Some(ns) = elapsed {
                    if matches!(phase, "fast" | "teleport") {
                        let (unloads, install, receipts, stats, wall) =
                            work[(frame.id - first) as usize];
                        if wall.as_millis() >= 8 {
                            println!(
                                "slow,{phase},{},{},{},{},{},{unloads},{install},{receipts},{name},{ns}",
                                frame.id,
                                wall.as_micros(),
                                stats.prepare_us,
                                stats.structure_us,
                                stats.elapsed_us
                            );
                        }
                    }
                    timings
                        .entry((phase, name.clone()))
                        .or_default()
                        .push(Duration::from_nanos(ns));
                }
            }
        }
    }
    assert!(r.app.ecs_monitor(false).is_none());
    assert_eq!(observed, route.len());
    assert!(!timings.is_empty());
    for ((phase, name), samples) in &mut timings {
        city::report(&format!("{phase}/{name}"), samples);
    }
}
