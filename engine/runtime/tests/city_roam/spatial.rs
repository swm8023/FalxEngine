//! Paired no-render experiment. Replay only the *input* file availability of C.
//! No entity IDs, tier decisions, vehicle positions or cut results are replayed.
use super::{
    Roam,
    city::{self, CELLS, LEVELS, Step, WORLD, metro::*},
    memory,
};
use falx_runtime::{
    ecs::{Entity, IntoScheduleConfigs, Query, ResMut, Resource, Schedule, Without},
    fileloader::{cooked::CookedAsset, ecs_asset::PersistentId},
    foundation::math::Vec3,
    scene::{
        HlodMember, HlodProxy, LocalTransform, Lod, World, WorldTransform,
        streaming::{CellMountBudget, demand, step_cells},
    },
};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

const N: usize = CELLS as usize;
const D: usize = LEVELS as usize;
const HOUSES: usize = BUILDINGS as usize;
const CARS: usize = TRAFFIC as usize;
const BINS: usize = 4; // 8 x 32 m for vehicles. Streets wrap within a 32 m block.

fn block(p: Vec3) -> usize {
    let (x, z) = (p.x as usize / 32, p.z as usize / 32);
    (z / 8 * 8 + x / 8) * 64 + z % 8 * 8 + x % 8
}
fn corner(b: usize) -> Vec3 {
    Vec3::new(
        ((b / 64 % 8) * 256 + b % 8 * 32) as f32,
        0.,
        ((b / 512) * 256 + b % 64 / 8 * 32) as f32,
    )
}

#[derive(Default, Clone)]
struct Files {
    pages: u64,
    blocks: Vec<usize>,
}
impl Files {
    fn record(world: &World) -> Self {
        let mut f = Self::default();
        for c in world.mounted_cells() {
            assert!(c.active);
            let level = world
                .ecs
                .get::<PersistentId>(c.placement.unwrap())
                .unwrap()
                .0
                - 1;
            match c.local_id {
                PROXY_CELL => f.pages |= 1 << level,
                id if id.is_persistent() => (),
                id => f.blocks.push((level * 64 + id.0 - 1) as usize),
            }
        }
        f.blocks.sort_unstable();
        assert!(f.blocks.windows(2).all(|p| p[0] < p[1]));
        f
    }
}

// Entity handles only. Static bins never move. Queue all outgoing handles
// before reinsertion so crossing into a later bin cannot advance a car twice.
struct Grid {
    proxies: Vec<Entity>,
    houses: Vec<Vec<Entity>>,
    cars: Vec<[Vec<Entity>; BINS]>,
    moves: Vec<[usize; 4]>,
}
fn bin(offset: f32) -> usize {
    offset as usize / 8
}
impl Grid {
    fn build(w: &mut World) -> Self {
        let mut g = Self {
            proxies: Vec::with_capacity(D + N),
            houses: (0..N).map(|_| Vec::with_capacity(HOUSES)).collect(),
            cars: (0..N)
                .map(|_| std::array::from_fn(|_| Vec::with_capacity(32)))
                .collect(),
            moves: Vec::new(),
        };
        for (e, t, _, _, proxy) in w
            .ecs
            .query::<(
                Entity,
                &WorldTransform,
                &Lod,
                Option<&HlodMember>,
                Option<&HlodProxy>,
            )>()
            .iter(&w.ecs)
        {
            if proxy.is_some() {
                g.proxies.push(e);
            } else {
                g.houses[block(t.model.w_axis.truncate())].push(e);
            }
        }
        for (e, t) in w
            .ecs
            .query_filtered::<(Entity, &WorldTransform), falx_runtime::ecs::With<TrafficLane>>()
            .iter(&w.ecs)
        {
            let p = t.model.w_axis.truncate();
            g.cars[block(p)][bin(p.x % 32.)].push(e);
        }
        g
    }
    fn bytes(&self) -> (usize, usize) {
        let handles = |v: &Vec<Entity>| v.capacity() * size_of::<Entity>();
        (
            self.houses.capacity() * size_of::<Vec<Entity>>()
                + self.houses.iter().map(handles).sum::<usize>()
                + handles(&self.proxies),
            self.cars.capacity() * size_of::<[Vec<Entity>; BINS]>()
                + self.cars.iter().flatten().map(handles).sum::<usize>()
                + self.moves.capacity() * size_of::<[usize; 4]>(),
        )
    }
}

#[derive(Resource)]
struct Probe {
    grid: Option<Grid>,
    eye: Vec3,
    files: Files,
    // Dense mapping to this frame's output buffers. No ECS handles.
    row: Vec<Option<usize>>,
    age: Vec<usize>,
    tiers: Vec<u8>,
    positions: Vec<f32>,
    districts: [bool; D],
    proxies: Vec<bool>,
    fine: Vec<bool>,
    times: [Duration; 5],
    changes: usize,
}

impl Default for Probe {
    fn default() -> Self {
        Self {
            grid: None,
            eye: Vec3::ZERO,
            files: Files::default(),
            row: vec![None; N],
            age: vec![0; N],
            tiers: vec![],
            positions: vec![],
            districts: [false; D],
            proxies: vec![false; N],
            fine: vec![false; N],
            times: Default::default(),
            changes: 0,
        }
    }
}
impl Probe {
    fn input(&mut self, files: &Files, step: &Step) {
        self.eye = Vec3::new(step.point[0], 20., step.point[1]);
        self.files.clone_from(files);
        self.row.fill(None);
        for (i, &b) in files.blocks.iter().enumerate() {
            self.row[b] = Some(i);
        }
        for (age, row) in self.age.iter_mut().zip(&self.row) {
            *age = if row.is_some() { *age + 1 } else { 0 };
        }
        self.tiers.clear();
        self.tiers.resize(files.blocks.len() * HOUSES, 255);
        self.positions.clear();
        self.positions.resize(files.blocks.len() * CARS, f32::NAN);
        self.districts.fill(false);
        self.proxies.fill(false);
        self.fine.fill(false);
    }

    // Independent fixture oracle. Check every slot, including rejected LOD
    // and motion on the first frame following a revisit.
    fn verify(&self) -> [usize; 4] {
        let mut counts = [0; 4];
        for d in 0..D {
            let distance = self
                .eye
                .distance(corner(d * 64) + Vec3::new(128., 0., 128.));
            let split = self.files.pages & (1 << d) != 0 && distance <= DISTRICT_RANGE;
            assert_eq!(self.districts[d], !split);
            for b in d * 64..d * 64 + 64 {
                let fine = split
                    && self.row[b].is_some()
                    && self.eye.distance(corner(b) + Vec3::new(16., 0., 16.)) <= DETAIL_RANGE;
                assert_eq!((self.proxies[b], self.fine[b]), (split && !fine, fine));
                counts[0] += usize::from(fine);
            }
        }
        for (i, &b) in self.files.blocks.iter().enumerate() {
            for j in 0..HOUSES {
                let p =
                    corner(b) + Vec3::new((2 * (j % 16) + 1) as f32, 0., (2 * (j / 16) + 1) as f32);
                let r2 = self.eye.distance_squared(p);
                let want = THRESHOLDS.iter().filter(|&&t| r2 > t * t).count();
                assert_eq!(
                    self.tiers[i * HOUSES + j] as usize,
                    want,
                    "block {b} slot {j}"
                );
                if self.fine[b] {
                    assert!(want < 4);
                }
                counts[1] += usize::from(want < 4);
            }
            for j in 0..CARS {
                let lane = j / 8;
                let x = ((j % 8) * 4 + lane % 4) as i32 * 32 + 16;
                let v = if lane % 2 == 0 { 3 } else { -4 };
                let want = (x + self.age[b] as i32 * v).rem_euclid(1024) as f32 / 32.;
                assert_eq!(self.positions[i * CARS + j], want, "car {b}/{j}");
            }
        }
        counts[2] = self.positions.len();
        counts[3] = self.changes;
        counts
    }
}

type Cars<'a> = (
    &'a WorldTransform,
    &'a PersistentId,
    &'a TrafficLane,
    &'a mut LocalTransform,
);
fn tick(
    mut state: ResMut<Probe>,
    nodes: Query<(
        Entity,
        &WorldTransform,
        &Lod,
        Option<&HlodMember>,
        Option<&HlodProxy>,
    )>,
    mut cars: Query<Cars, Without<Lod>>,
) {
    let s = &mut *state;
    let start = Instant::now();
    let mut candidates = Vec::with_capacity(s.files.blocks.len() * HOUSES);
    // Compute the two-level distance cut with CPU files ready, independently
    // of the real asynchronous GPU-ready cut checked by metro::Audit.
    let mut split = [false; D];
    for (d, flag) in split.iter_mut().enumerate() {
        *flag = s.files.pages & (1 << d) != 0
            && s.eye.distance(corner(d * 64) + Vec3::new(128., 0., 128.)) <= DISTRICT_RANGE;
    }
    let mut visit = |row| {
        let (_, t, _, member, proxy): (
            Entity,
            &WorldTransform,
            &Lod,
            Option<&HlodMember>,
            Option<&HlodProxy>,
        ) = row;
        let p = t.model.w_axis.truncate();
        let b = block(p);
        if proxy.is_some() {
            if member.is_none() {
                s.districts[b / 64] = !split[b / 64];
            } else if split[b / 64] {
                s.fine[b] = s.row[b].is_some() && s.eye.distance(p) <= DETAIL_RANGE;
                s.proxies[b] = !s.fine[b];
            }
        } else if let Some(row) = s.row[b] {
            let slot = p.z as usize % 32 / 2 * 16 + p.x as usize % 32 / 2;
            candidates.push((row * HOUSES + slot, p));
        }
    };
    if let Some(g) = &s.grid {
        for &e in g
            .proxies
            .iter()
            .chain(s.files.blocks.iter().flat_map(|&b| g.houses[b].iter()))
        {
            visit(nodes.get(e).unwrap());
        }
    } else {
        for row in &nodes {
            visit(row);
        }
    }
    let selected = Instant::now();
    for (i, p) in candidates {
        let distance = s.eye.distance(p);
        // Independent spatial experiment uses the fixture's authored thresholds.
        s.tiers[i] = THRESHOLDS.iter().position(|&t| distance <= t).unwrap_or(4) as u8;
    }
    let motion = Instant::now();
    let mut advance =
        |i: usize, b: usize, id: &PersistentId, lane: &TrafficLane, local: &mut LocalTransform| {
            let j = ((id.0 - RECORD_BASE) % PER_BLOCK - BUILDINGS) as usize;
            let x = &mut local.0.translation[0];
            if s.age[b] == 1 {
                *x = lane.origin + ((j % 8) * 4 + j / 8 % 4) as f32 + 0.5;
            }
            let offset = (*x - lane.origin + lane.step).rem_euclid(32.);
            *x = lane.origin + offset;
            s.positions[i * CARS + j] = offset;
            offset
        };
    s.changes = 0;
    let mut relocation = Duration::ZERO;
    if let Some(g) = &mut s.grid {
        for (i, &b) in s.files.blocks.iter().enumerate() {
            for (k, bin_rows) in g.cars[b].iter().enumerate() {
                for (j, &e) in bin_rows.iter().enumerate() {
                    let (_, id, lane, mut local) = cars.get_mut(e).unwrap();
                    let dest = bin(advance(i, b, id, lane, &mut local));
                    if k != dest {
                        g.moves.push([b, k, j, dest]);
                    }
                }
            }
        }
        let t = Instant::now();
        s.changes = g.moves.len();
        // Reverse order preserves pending source indices, including for bins
        // receiving other vehicles during this batch.
        for [b, k, j, dest] in g.moves.drain(..).rev() {
            let e = g.cars[b][k].swap_remove(j);
            g.cars[b][dest].push(e);
        }
        relocation = t.elapsed();
    } else {
        for (t, id, lane, mut local) in &mut cars {
            let b = block(t.model.w_axis.truncate());
            if let Some(i) = s.row[b] {
                advance(i, b, id, lane, &mut local);
            }
        }
    }
    let end = Instant::now();
    s.times = [
        end - start,
        selected - start,
        motion - selected,
        end - motion,
        relocation,
    ];
}

#[derive(Default)]
struct Results {
    samples: BTreeMap<&'static str, Vec<[Duration; 5]>>,
    counts: Vec<[usize; 4]>,
}
impl Results {
    fn add(&mut self, step: &Step, p: &Probe) {
        let counts = p.verify();
        if step.checkpoint {
            println!(
                "{} blocks={} fine/within160/cars/moves={counts:?}",
                step.phase,
                p.files.blocks.len()
            );
        }
        self.samples.entry(step.phase).or_default().push(p.times);
        if matches!(step.phase, "boundary" | "fast" | "backtrack") {
            self.samples.entry("moving").or_default().push(p.times);
        }
        self.counts.push(counts);
    }
    fn report(&self, mode: &str) {
        for (phase, rows) in &self.samples {
            for (i, name) in ["kernel", "query", "tiers", "traffic", "relocate"]
                .iter()
                .enumerate()
            {
                let mut samples: Vec<_> = rows.iter().map(|r| r[i]).collect();
                if *name == "relocate" && mode == "B" {
                    let sum: Duration = samples.iter().sum();
                    println!(
                        "relocation/{phase} mean_us={:.3}",
                        sum.as_secs_f64() * 1e6 / samples.len() as f64
                    );
                }
                city::report(&format!("{mode}/{phase}/{name}"), &mut samples);
            }
        }
        println!(
            "{mode} peaks={:?} relocations={}",
            std::array::from_fn::<_, 4, _>(|i| self.counts.iter().map(|r| r[i]).max().unwrap()),
            self.counts.iter().map(|r| r[3]).sum::<usize>()
        );
    }
}

fn skyline() -> Roam {
    let now = Instant::now();
    let mut r = Roam::metropolis();
    r.ecs_only = true;
    for step in route().into_iter().take_while(|s| s.phase == "skyline") {
        r.advance(step.phase, step.point, true);
    }
    assert_eq!(r.app.worlds[&WORLD].mounted_cells().count(), D);
    println!("skyline24 wall={:?}", now.elapsed());
    r
}

// The C probe replaces drive only in this test. All engine systems, file
// budgets, transform propagation and real binding/lease systems still run.
fn stream(steps: &[Step], trace: &mut Vec<Files>) {
    let mut r = skyline();
    let w = r.app.worlds.get_mut(&WORLD).unwrap();
    w.ecs.insert_resource(Probe::default());
    w.systems = Schedule::default();
    w.systems.add_systems((attach_traffic, tick).chain());
    let mut results = Results::default();
    let mut audit = Audit::default();
    for step in steps {
        let w = r.app.worlds.get_mut(&WORLD).unwrap();
        let f = Files::record(w);
        w.ecs.resource_mut::<Probe>().input(&f, step);
        trace.push(f);
        r.advance(step.phase, step.point, true);
        let w = &r.app.worlds[&WORLD];
        results.add(step, w.ecs.resource::<Probe>());
        assert!(audit.observe_ecs(&r.app, step));
    }
    results.report("C");
}

fn resident(steps: &[Step], trace: &[Files], indexed: bool, small: bool) {
    let total = Instant::now();
    let mut r = skyline();
    let mode = if indexed { "B" } else { "A" };
    let w = r.app.worlds.get_mut(&WORLD).unwrap();
    let mut cells: Vec<_> = w
        .streaming_state()
        .unwrap()
        .cells()
        .iter()
        .map(|c| c.desc.cell_uid)
        .collect();
    cells.sort_by_key(|u| (u.0[0], u32::from_le_bytes(u.0[1..5].try_into().unwrap())));
    assert_eq!(cells.len(), N + D);
    let mut required = vec![!small; N];
    for f in trace {
        for &b in &f.blocks {
            required[b] = true;
        }
    }
    let mut generated = Duration::ZERO;
    let load = Instant::now();
    {
        let mut state = w.streaming_state_mut().unwrap();
        state.load_all_override = true;
        state.mount_budget = CellMountBudget {
            max_entities_per_frame: 0,
            max_mount_us: 0,
        };
    }
    for u in cells {
        let n = u32::from_le_bytes(u.0[1..5].try_into().unwrap()) as usize;
        if u.0[0] == DETAIL && !required[n] {
            continue;
        }
        assert!(matches!(u.0[0], DETAIL | PROXIES));
        let t = Instant::now();
        let CookedAsset::Cell(cell) = city::read(u) else {
            panic!()
        };
        generated += t.elapsed();
        r.app.assets.upsert_cell(u, std::sync::Arc::new(cell));
    }
    let installed = load.elapsed();
    let commit = step_cells(w, &r.app.assets, &mut r.app.lifecycle);
    assert_eq!(
        commit.cells_mounted.len(),
        D + required.iter().filter(|&&x| x).count()
    );
    let mounted = load.elapsed();
    let mut attach = Schedule::default();
    attach.add_systems(attach_traffic);
    attach.run(&mut w.ecs);
    let ready = load.elapsed();
    let total_ready = total.elapsed();
    let blocks = required.iter().filter(|&&x| x).count();
    assert_eq!(
        w.ecs.query::<&TrafficLane>().iter(&w.ecs).count(),
        blocks * CARS
    );
    assert_eq!(
        w.ecs
            .query_filtered::<&Lod, Without<HlodProxy>>()
            .iter(&w.ecs)
            .count(),
        blocks * HOUSES
    );
    println!(
        "{mode} blocks={blocks} generated={generated:?} install={:?} commit={:?} attach={:?} wall={ready:?} total={total_ready:?}",
        installed - generated,
        mounted - installed,
        ready - mounted
    );
    let mut p = Probe::default();
    if indexed {
        let before = memory::live();
        let t = Instant::now();
        let g = Grid::build(w);
        let elapsed = t.elapsed();
        let delta = memory::live() - before;
        println!(
            "index build={elapsed:?} heap_delta={delta} static_dynamic={:?}",
            g.bytes()
        );
        assert_eq!(g.proxies.len(), D + N);
        for (b, &present) in required.iter().enumerate() {
            assert_eq!(g.houses[b].len(), usize::from(present) * HOUSES);
            assert_eq!(
                g.cars[b].iter().map(Vec::len).sum::<usize>(),
                usize::from(present) * CARS
            );
        }
        p.grid = Some(g);
    }
    w.ecs.insert_resource(p);
    w.systems = Schedule::default();
    w.systems.add_systems(tick);
    memory::snapshot(&r.app, mode);
    let mut results = Results::default();
    for (step, f) in steps.iter().zip(trace) {
        let w = r.app.worlds.get_mut(&WORLD).unwrap();
        w.ecs.resource_mut::<Probe>().input(f, step);
        w.systems.run(&mut w.ecs);
        let p = w.ecs.resource::<Probe>();
        results.add(step, p);
        if step.checkpoint
            && let Some(g) = &p.grid
        {
            println!("index {} static_dynamic={:?}", step.phase, g.bytes());
            for &b in &f.blocks {
                let mut count = 0;
                for (k, bin_rows) in g.cars[b].iter().enumerate() {
                    for &e in bin_rows {
                        let x = w.ecs.get::<LocalTransform>(e).unwrap().0.translation[0];
                        assert_eq!(bin(x - w.ecs.get::<TrafficLane>(e).unwrap().origin), k);
                        count += 1;
                    }
                }
                assert_eq!(count, CARS);
            }
        }
    }
    results.report(mode);
    if !small {
        nearby(&r.app.worlds[&WORLD], steps);
    }
}

// Separate unmodified C run. No probe, tracing or oracle allocations in
// the timer. The existing frame timer excludes Host::dispatch.
fn baseline(steps: &[Step]) {
    let init = Instant::now();
    let mut r = Roam::metropolis();
    r.ecs_only = true;
    let mut elapsed = init.elapsed();
    let mut first = false;
    let mut skyline_ready = false;
    let mut cpu = Duration::ZERO;
    let mut peak = 0;
    let mut moving = vec![];
    for (i, s) in steps.iter().enumerate() {
        let t = Instant::now();
        r.advance(s.phase, s.point, true);
        elapsed += t.elapsed();
        cpu += *r.phases[s.phase].last().unwrap();
        let w = &r.app.worlds[&WORLD];
        let n = w.ecs.entity_count();
        peak = peak.max(n);
        if !skyline_ready
            && s.phase == "skyline"
            && w.mounted_cells().count() == D
            && r.host.cpu.is_empty()
            && r.host.gpu.is_empty()
            && demand::scene_progress(&w.ecs, &r.app.lifecycle).is_gpu_ready()
        {
            skyline_ready = true;
            println!(
                "C skyline_ready frame={} cumulative={elapsed:?} frames_cpu={cpu:?}",
                i + 1
            );
        }
        if s.phase == "cold"
            && !first
            && w.mounted_cells().count() > D
            && r.host.cpu.is_empty()
            && r.host.gpu.is_empty()
            && w.streaming_state().unwrap().mount_stats.deferred_cells == 0
            && demand::scene_progress(&w.ecs, &r.app.lifecycle).is_gpu_ready()
        {
            first = true;
            println!(
                "C ready frame={} cumulative={elapsed:?} frames_cpu={cpu:?} entities={n}",
                i + 1
            );
        }
        if matches!(s.phase, "boundary" | "fast" | "backtrack") {
            moving.push(*r.phases[s.phase].last().unwrap());
        }
        if s.checkpoint {
            println!("C {} cumulative={elapsed:?} entities={n}", s.phase);
            memory::snapshot(&r.app, s.phase);
        }
    }
    assert!(first && skyline_ready);
    println!("C peak_entities={peak}");
    for (phase, samples) in &mut r.phases {
        city::report(&format!("play/{phase}"), samples);
    }
    if !moving.is_empty() {
        city::report("play/moving", &mut moving);
    }
}

#[test]
#[ignore = "isolated process, FALX_CITY_FULL=1 for all 1.58M entities"]
fn compare() {
    let small = std::env::var("FALX_CITY_FULL").as_deref() != Ok("1");
    let mut steps = route();
    if small {
        steps.truncate(24 + 116 + 100);
    }
    let heap = std::env::var("FALX_CITY_HEAP").as_deref() == Ok("1");
    let run = |f: &mut dyn FnMut()| if heap { memory::measure(f) } else { f() };
    run(&mut || baseline(&steps));
    let steps = &steps[24..];
    let mut trace = Vec::new();
    stream(steps, &mut trace);
    assert_eq!(trace.len(), steps.len());
    for indexed in [false, true] {
        run(&mut || resident(steps, &trace, indexed, small));
    }
}

// Independent full-resident editor-style search. No C trace, no pass over
// the available file list. Also try only the file maps that already exist.
fn nearby(w: &World, steps: &[Step]) {
    let mut q = w
        .ecs
        .try_query::<(&WorldTransform, &Lod, Option<&HlodProxy>)>()
        .unwrap();
    let grid = w.ecs.resource::<Probe>().grid.as_ref();
    let mut samples = Vec::new();
    let mut existing = Vec::new();
    let mut hits = Vec::new();
    let mut expected = Vec::new();
    for s in steps
        .iter()
        .filter(|s| matches!(s.phase, "boundary" | "fast" | "backtrack"))
        .step_by(4)
    {
        let eye = Vec3::new(s.point[0], 20., s.point[1]);
        let mut search = |t: &WorldTransform, proxy: Option<&HlodProxy>| {
            let p = t.model.w_axis.truncate();
            if proxy.is_none() && p.distance_squared(eye) <= 160. * 160. {
                hits.push((p.x as u32, p.z as u32));
            }
        };
        let start = Instant::now();
        if let Some(g) = grid {
            for z in
                ((s.point[1] - 160.) as usize / 32)..=((s.point[1] + 160.) as usize / 32).min(63)
            {
                for x in ((s.point[0] - 160.) as usize / 32)
                    ..=((s.point[0] + 160.) as usize / 32).min(63)
                {
                    let b = (z / 8 * 8 + x / 8) * 64 + z % 8 * 8 + x % 8;
                    for &e in &g.houses[b] {
                        let (t, _, l) = q.get(&w.ecs, e).unwrap();
                        search(t, l);
                    }
                }
            }
        } else {
            for (t, _, l) in q.iter(&w.ecs) {
                search(t, l);
            }
        }
        samples.push(start.elapsed());
        for z in (1..2048).step_by(2) {
            let dz = z as f32 - eye.z;
            if dz.abs() > 160. {
                continue;
            }
            for x in (1..2048).step_by(2) {
                let dx = x as f32 - eye.x;
                if dx * dx + dz * dz + 400. <= 25600. {
                    expected.push((x, z));
                }
            }
        }
        expected.sort_unstable();
        hits.sort_unstable();
        assert_eq!(hits, expected);
        hits.clear();
        if grid.is_some() {
            let start = Instant::now();
            for c in w
                .mounted_cells()
                .filter(|c| !c.local_id.is_persistent() && c.local_id != PROXY_CELL)
            {
                let level = w.ecs.get::<PersistentId>(c.placement.unwrap()).unwrap().0 - 1;
                let b = (level * 64 + c.local_id.0 - 1) as usize;
                let center = corner(b) + Vec3::new(16., 0., 16.);
                if (center.x - eye.x).abs() > 176. || (center.z - eye.z).abs() > 176. {
                    continue;
                }
                for &e in c.source_id_to_entity.values() {
                    if let Ok((t, _, None)) = q.get(&w.ecs, e) {
                        let p = t.model.w_axis.truncate();
                        if p.distance_squared(eye) <= 25600. {
                            hits.push((p.x as u32, p.z as u32));
                        }
                    }
                }
            }
            existing.push(start.elapsed());
            hits.sort_unstable();
            assert_eq!(hits, expected);
            hits.clear();
        }
        expected.clear();
    }
    city::report(
        if grid.is_some() {
            "nearby/B"
        } else {
            "nearby/A"
        },
        &mut samples,
    );
    if grid.is_some() {
        city::report("nearby/existing", &mut existing);
    }
}
