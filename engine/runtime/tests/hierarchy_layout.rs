//! Compare real ECS rows. Run `--include-ignored --nocapture --test-threads=1`
//! without competing builds. Verify the complete ordered tree before timing.
//! The same pre-spawned Pose rows and resolved links isolate the storage cost.
//! Check structure, measure heap and time operations in separate passes.
//!
//! T04 kept Children. On the Core Ultra 9 285 the alternatives reduced deep
//! tree heap usage and mount time, but following sibling links slowed wide
//! walks and repairing packed offsets increased deep reparent tail latency.
use falx_runtime::{
    ecs::{Component, EcsWorld, Entity, prelude::RelationshipTarget},
    scene::{Children, Parent, Pose},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering::Relaxed},
    time::Instant,
};

const ARMS: usize = 32;
const WIDTH: usize = 256;
const ROWS: usize = 1 + ARMS * WIDTH;

struct Fixture {
    world: EcsWorld,
    ids: Vec<Entity>,
    groups: Vec<Vec<Entity>>,
    edits: Vec<(Entity, Entity, usize)>,
}

impl Fixture {
    fn new(deep: bool) -> Self {
        let mut world = EcsWorld::new();
        let ids: Vec<_> = world.spawn_batch(vec![Pose::default(); ROWS]).collect();
        let mut groups = vec![Vec::new(); ROWS];
        for i in 1..ROWS {
            let offset = (i - 1) % WIDTH;
            let p = match offset {
                0 => 0,
                _ if deep => i - 1 - (offset - 1) % 2, // spine with a leaf at every step
                _ => i - offset,
            };
            groups[p].push(ids[i]);
        }
        let mut edits = Vec::new();
        for round in 0..8 {
            for arm in 0..ARMS {
                let depth = if deep {
                    (round * 31 + arm * 11) % 127 * 2
                } else {
                    0
                };
                let a = 1 + arm * WIDTH + depth;
                let b = 1 + (arm + 1) % ARMS * WIDTH + depth;
                let c = ids[a + 1];
                edits.extend([
                    (c, ids[a], groups[a].len() - 1),
                    (c, ids[b + 1], 0), // turn a leaf into a parent
                    (c, ids[b], groups[b].len() / 2),
                    (c, ids[a], 0),
                ]);
            }
        }
        Self {
            world,
            ids,
            groups,
            edits,
        }
    }

    fn mount(&mut self, layout: &mut impl LayoutKind) {
        for (&p, group) in self.ids.iter().zip(&self.groups) {
            if !group.is_empty() {
                layout.attach(&mut self.world, p, group);
            }
        }
    }
}

trait LayoutKind: Default {
    type Up: Component;
    type Down: Component;
    const NAME: &'static str;
    fn attach(&mut self, w: &mut EcsWorld, p: Entity, children: &[Entity]);
    fn parent(&self, w: &EcsWorld, e: Entity) -> Option<Entity>;
    fn append(&self, w: &EcsWorld, e: Entity, out: &mut Vec<Entity>);
    fn place(&mut self, w: &mut EcsWorld, e: Entity, p: Entity, index: usize);
    fn destroy(&mut self, w: &mut EcsWorld, root: Entity);
    fn slots(&self, w: &EcsWorld, ids: &[Entity]) -> usize;

    fn walk(&self, w: &EcsWorld, root: Entity, order: &mut Vec<Entity>, stack: &mut Vec<Entity>) {
        order.clear();
        stack.push(root);
        while let Some(e) = stack.pop() {
            order.push(e);
            let start = stack.len();
            self.append(w, e, stack);
            stack[start..].reverse();
        }
    }
}

#[derive(Default)]
struct Lists;
impl LayoutKind for Lists {
    type Up = Parent;
    type Down = Children;
    const NAME: &'static str = "Children";
    fn attach(&mut self, w: &mut EcsWorld, p: Entity, children: &[Entity]) {
        for &e in children {
            w.entity_mut(e).insert(Parent(p));
        }
    }
    fn parent(&self, w: &EcsWorld, e: Entity) -> Option<Entity> {
        w.get::<Parent>(e).map(Parent::parent)
    }
    fn append(&self, w: &EcsWorld, e: Entity, out: &mut Vec<Entity>) {
        if let Some(v) = w.get::<Children>(e) {
            out.extend_from_slice(v);
        }
    }
    fn place(&mut self, w: &mut EcsWorld, e: Entity, p: Entity, index: usize) {
        w.entity_mut(p).insert_child(index, e);
    }
    fn destroy(&mut self, w: &mut EcsWorld, root: Entity) {
        w.despawn(root);
    }
    fn slots(&self, w: &EcsWorld, ids: &[Entity]) -> usize {
        ids.iter()
            .filter_map(|&e| w.get::<Children>(e))
            .map(|c| c.collection().capacity())
            .sum()
    }
}

#[derive(Component)]
struct First(Entity);
#[derive(Component)]
struct Link {
    parent: Entity,
    next: Option<Entity>,
}
#[derive(Default)]
struct Siblings;
impl Siblings {
    fn unlink(&self, w: &mut EcsWorld, e: Entity) {
        let Some(&Link { parent, next }) = w.get::<Link>(e) else {
            return;
        };
        let mut cursor = w.get::<First>(parent).unwrap().0;
        if cursor == e {
            if let Some(next) = next {
                w.get_mut::<First>(parent).unwrap().0 = next;
            } else {
                w.entity_mut(parent).remove::<First>();
            }
        } else {
            while let Some(id) = w.get::<Link>(cursor).unwrap().next {
                if id == e {
                    w.get_mut::<Link>(cursor).unwrap().next = next;
                    break;
                }
                cursor = id;
            }
        }
    }
}
impl LayoutKind for Siblings {
    type Up = Link;
    type Down = First;
    const NAME: &'static str = "FirstNext";
    fn attach(&mut self, w: &mut EcsWorld, p: Entity, children: &[Entity]) {
        w.entity_mut(p).insert(First(children[0]));
        for (i, &e) in children.iter().enumerate() {
            w.entity_mut(e).insert(Link {
                parent: p,
                next: children.get(i + 1).copied(),
            });
        }
    }
    fn parent(&self, w: &EcsWorld, e: Entity) -> Option<Entity> {
        w.get::<Link>(e).map(|l| l.parent)
    }
    fn append(&self, w: &EcsWorld, e: Entity, out: &mut Vec<Entity>) {
        let mut cursor = w.get::<First>(e).map(|h| h.0);
        while let Some(child) = cursor {
            out.push(child);
            cursor = w.get::<Link>(child).unwrap().next;
        }
    }
    fn place(&mut self, w: &mut EcsWorld, e: Entity, p: Entity, index: usize) {
        self.unlink(w, e);
        let first = w.get::<First>(p).map(|h| h.0);
        let next = if index == 0 {
            w.entity_mut(p).insert(First(e));
            first
        } else {
            let mut prev = first.unwrap();
            for _ in 1..index {
                prev = w.get::<Link>(prev).unwrap().next.unwrap();
            }
            w.get_mut::<Link>(prev).unwrap().next.replace(e)
        };
        *w.get_mut::<Link>(e).unwrap() = Link { parent: p, next };
    }
    fn destroy(&mut self, w: &mut EcsWorld, root: Entity) {
        let mut order = Vec::new();
        self.walk(w, root, &mut order, &mut Vec::new());
        self.unlink(w, root);
        for e in order.into_iter().rev() {
            w.despawn(e);
        }
    }
    fn slots(&self, _: &EcsWorld, _: &[Entity]) -> usize {
        0
    }
}

#[derive(Component)]
struct Back(Entity);
#[derive(Component, Clone, Copy)]
struct Span {
    start: u32,
    len: u32,
}
#[derive(Default)]
struct Ranges(
    Vec<Entity>,
    Option<falx_runtime::ecs::query::QueryState<&'static mut Span>>,
);
impl LayoutKind for Ranges {
    type Up = Back;
    type Down = Span;
    const NAME: &'static str = "Packed";
    fn attach(&mut self, w: &mut EcsWorld, p: Entity, children: &[Entity]) {
        w.entity_mut(p).insert(Span {
            start: self.0.len() as u32,
            len: children.len() as u32,
        });
        self.0.extend_from_slice(children);
        for &e in children {
            w.entity_mut(e).insert(Back(p));
        }
    }
    fn parent(&self, w: &EcsWorld, e: Entity) -> Option<Entity> {
        w.get::<Back>(e).map(|r| r.0)
    }
    fn append(&self, w: &EcsWorld, e: Entity, out: &mut Vec<Entity>) {
        if let Some(s) = w.get::<Span>(e) {
            out.extend_from_slice(&self.0[s.start as usize..(s.start + s.len) as usize]);
        }
    }
    fn place(&mut self, w: &mut EcsWorld, e: Entity, p: Entity, index: usize) {
        let old = self.parent(w, e).unwrap();
        let from = *w.get::<Span>(old).unwrap();
        let i = from.start as usize;
        let pos = self.0[i..i + from.len as usize]
            .iter()
            .position(|&c| c == e)
            .unwrap();
        if old == p {
            let group = &mut self.0[i..i + from.len as usize];
            if pos < index {
                group[pos..=index].rotate_left(1);
            } else {
                group[index..=pos].rotate_right(1);
            }
            return;
        }
        self.0.remove(i + pos);
        if from.len == 1 {
            w.entity_mut(old).remove::<Span>();
        } else {
            w.get_mut::<Span>(old).unwrap().len -= 1;
        }
        let to = w
            .get::<Span>(p)
            .map_or(self.0.len() as u32 + 1, |s| s.start);
        // One dense table pass repairs all offsets between the two spans.
        let spans = self.1.get_or_insert_with(|| w.query());
        for mut span in spans.iter_mut(w) {
            if from.start < span.start && span.start <= to {
                span.start -= 1;
            } else if to < span.start && span.start <= from.start {
                span.start += 1;
            }
        }
        if let Some(mut span) = w.get_mut::<Span>(p) {
            span.len += 1;
            self.0.insert(span.start as usize + index, e);
        } else {
            w.entity_mut(p).insert(Span {
                start: self.0.len() as u32,
                len: 1,
            });
            self.0.push(e);
        }
        w.get_mut::<Back>(e).unwrap().0 = p;
    }
    fn destroy(&mut self, w: &mut EcsWorld, root: Entity) {
        let mut order = Vec::new();
        self.walk(w, root, &mut order, &mut Vec::new());
        if let Some(p) = self.parent(w, root) {
            let mut span = w.get_mut::<Span>(p).unwrap();
            span.len -= 1;
            if span.len == 0 {
                w.entity_mut(p).remove::<Span>();
            }
        }
        for e in order.into_iter().rev() {
            w.despawn(e);
        }
        // Compact once per unload. Do not rebuild the table once per descendant.
        let mut last = None;
        let mut start = 0;
        self.0.retain(|&e| {
            let Some(&Back(p)) = w.get::<Back>(e) else {
                return false;
            };
            if last != Some(p) {
                w.get_mut::<Span>(p).unwrap().start = start;
                last = Some(p);
            }
            start += 1;
            true
        });
    }
    fn slots(&self, _: &EcsWorld, _: &[Entity]) -> usize {
        self.0.capacity()
    }
}

fn verify<L: LayoutKind>(deep: bool) {
    let mut f = Fixture::new(deep);
    let mut layout = L::default();
    f.mount(&mut layout);
    let Fixture {
        mut world,
        ids,
        mut groups,
        edits,
    } = f;
    let idx = |e: Entity| e.index_u32() as usize - ids[0].index_u32() as usize;
    let check = |w: &EcsWorld, layout: &L, p: Entity, expected: &[Entity]| {
        let mut actual = Vec::new();
        layout.append(w, p, &mut actual);
        assert_eq!(actual, expected, "{} children of {p}", L::NAME);
        assert_eq!(w.get::<L::Down>(p).is_none(), expected.is_empty());
        for &child in expected {
            assert_eq!(layout.parent(w, child), Some(p));
        }
    };
    let tree = |w: &EcsWorld, layout: &L, groups: &[Vec<Entity>]| {
        let mut expected = Vec::new();
        let mut stack = vec![ids[0]];
        while let Some(e) = stack.pop() {
            let children = &groups[idx(e)];
            check(w, layout, e, children);
            expected.push(e);
            stack.extend(children.iter().rev().copied());
        }
        let mut actual = Vec::new();
        layout.walk(w, ids[0], &mut actual, &mut stack);
        assert_eq!(actual, expected);
        assert!(layout.parent(w, ids[0]).is_none());
    };
    tree(&world, &layout, &groups);
    let mut migrations = 0;
    for (e, p, at) in edits {
        let old = layout.parent(&world, e).unwrap();
        let before = [old, p, e].map(|id| world.entity(id).location().archetype_id);
        groups[idx(old)].retain(|&child| child != e);
        groups[idx(p)].insert(at, e);
        layout.place(&mut world, e, p, at);
        for (id, original) in [old, p, e].into_iter().zip(before) {
            migrations += usize::from(world.entity(id).location().archetype_id != original);
        }
        check(&world, &layout, old, &groups[idx(old)]);
        check(&world, &layout, p, &groups[idx(p)]);
    }
    tree(&world, &layout, &groups);
    layout.destroy(&mut world, groups[0].remove(0));
    tree(&world, &layout, &groups);
    assert!(ids[1..=WIDTH].iter().all(|&e| world.get_entity(e).is_err()));
    layout.destroy(&mut world, ids[0]);
    assert!(ids.iter().all(|&e| world.get_entity(e).is_err()));
    println!(
        "{} deep={deep} edit_migrations={migrations} despawned={ROWS}",
        L::NAME
    );
}

fn compare(deep: bool) {
    verify::<Lists>(deep);
    verify::<Siblings>(deep);
    verify::<Ranges>(deep);
}

#[test]
fn wide_tree_order_links_and_deletion() {
    compare(false);
}
#[test]
fn deep_tree_order_links_and_deletion() {
    compare(true);
}

// Requested Rust heap deltas from a pre-spawned Pose-only World. These include
// table slack, reverse indexes, hooks and Vec storage. Do not add inline bytes.
struct Meter;
#[global_allocator]
static METER: Meter = Meter;
static ENABLED: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);
static CALLS: AtomicUsize = AtomicUsize::new(0);

fn account(ptr: *mut u8, new: usize, old: usize) -> *mut u8 {
    if !ptr.is_null() && ENABLED.load(Relaxed) {
        CALLS.fetch_add(1, Relaxed);
        let delta = new as isize - old as isize;
        PEAK.fetch_max(LIVE.fetch_add(delta, Relaxed) + delta, Relaxed);
    }
    ptr
}

// SAFETY: Forward the original pointer and layouts to System without alteration.
// Counters never allocate or dereference a pointer.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        account(unsafe { System.alloc(layout) }, layout.size(), 0)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        account(unsafe { System.alloc_zeroed(layout) }, layout.size(), 0)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        account(
            unsafe { System.realloc(ptr, layout, size) },
            size,
            layout.size(),
        )
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ENABLED.load(Relaxed) {
            LIVE.fetch_sub(layout.size() as isize, Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn memory<L: LayoutKind>(deep: bool) {
    let mut f = Fixture::new(deep);
    let mut layout = L::default();
    LIVE.store(0, Relaxed);
    PEAK.store(0, Relaxed);
    CALLS.store(0, Relaxed);
    ENABLED.store(true, Relaxed);
    f.mount(&mut layout);
    let mount = (CALLS.load(Relaxed), LIVE.load(Relaxed));
    for &(child, parent, index) in &f.edits {
        layout.place(&mut f.world, child, parent, index);
    }
    let edit = (CALLS.load(Relaxed), LIVE.load(Relaxed));
    let slots = layout.slots(&f.world, &f.ids);
    let mut reserved = 0;
    let mut inline = 0;
    let mut added = 0;
    for a in f.world.archetypes().iter() {
        let cap = f
            .world
            .storages()
            .tables
            .get(a.table_id())
            .unwrap()
            .capacity();
        for id in [
            f.world.component_id::<L::Up>(),
            f.world.component_id::<L::Down>(),
        ]
        .into_iter()
        .flatten()
        {
            if a.contains(id) {
                let size = f.world.components().get_info(id).unwrap().layout().size();
                inline += size * a.len() as usize;
                reserved += size * cap; // all fixture components are dense
                added += a.len();
            }
        }
    }
    layout.destroy(&mut f.world, f.ids[1]);
    layout.destroy(&mut f.world, f.ids[0]);
    ENABLED.store(false, Relaxed);
    println!(
        "{} deep={deep} mount_adds={added} inline={inline} column_capacity_B={reserved} child_capacity={slots} mount_allocs/live={mount:?} through_edits={edit:?} total_allocs={} peak_B={} unloaded_live_B={}",
        L::NAME,
        CALLS.load(Relaxed),
        PEAK.load(Relaxed),
        LIVE.load(Relaxed)
    );
}

#[derive(Default)]
struct Samples {
    mount: Vec<u64>,
    walk: Vec<u64>,
    reorder: Vec<u64>,
    reparent: Vec<u64>,
    destroy: Vec<u64>,
    unload: Vec<u64>,
}
fn timed(out: &mut Vec<u64>, op: impl FnOnce()) {
    let start = Instant::now();
    op();
    out.push(start.elapsed().as_nanos() as u64);
}

fn run<L: LayoutKind>(deep: bool, s: &mut Samples) {
    let mut f = Fixture::new(deep);
    let mut layout = L::default();
    timed(&mut s.mount, || f.mount(&mut layout));
    let mut stack = Vec::with_capacity(ROWS);
    let mut order = Vec::with_capacity(ROWS);
    for _ in 0..16 {
        timed(&mut s.walk, || {
            layout.walk(&f.world, f.ids[0], &mut order, &mut stack);
            black_box(&order);
        });
    }
    for &(e, p, i) in &f.edits {
        let samples = if layout.parent(&f.world, e) == Some(p) {
            &mut s.reorder
        } else {
            &mut s.reparent
        };
        timed(samples, || layout.place(&mut f.world, e, p, i));
    }
    timed(&mut s.destroy, || layout.destroy(&mut f.world, f.ids[1]));
    timed(&mut s.unload, || layout.destroy(&mut f.world, f.ids[0]));
}

#[test]
#[ignore = "single-threaded, isolated Release comparison"]
fn hierarchy_layout() {
    for deep in [false, true] {
        compare(deep);
        let runs = [run::<Lists>, run::<Siblings>, run::<Ranges>];
        for measure in [memory::<Lists>, memory::<Siblings>, memory::<Ranges>] {
            for _ in 0..3 {
                measure(deep);
            }
        }
        for warmup in runs {
            warmup(deep, &mut Samples::default());
        }
        let mut samples = [Samples::default(), Samples::default(), Samples::default()];
        for round in 0..15 {
            for j in 0..3 {
                let i = (round + j) % 3;
                runs[i](deep, &mut samples[i]);
            }
        }
        for (name, s) in [Lists::NAME, Siblings::NAME, Ranges::NAME]
            .into_iter()
            .zip(samples)
        {
            for (phase, mut values) in [
                ("mount", s.mount),
                ("walk", s.walk),
                ("reorder", s.reorder),
                ("reparent", s.reparent),
                ("destroy", s.destroy),
                ("unload", s.unload),
            ] {
                values.sort_unstable();
                let n = values.len();
                let ns = [50, 95, 99, 100].map(|p| values[(p * n).div_ceil(100) - 1]);
                println!("{name} deep={deep} {phase} n={n} p50/p95/p99/max_ns={ns:?}");
            }
        }
    }
}
