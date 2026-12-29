use crate::ecs::{archetype::ArchetypeCreated, component::StorageType, prelude::*, world::*};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Component, Debug, PartialEq, Eq)]
#[component(summary_tick)]
struct Number(u32);

#[derive(Component, Default, Clone, Copy)]
struct Tag;

#[test]
fn column_batch_appends_a_span_to_an_existing_table() {
    let mut world = World::new();
    let first = world.spawn((Number(7), Tag)).id();
    world.clear_trackers();
    let tick = world.change_tick();
    let mut batch = ColumnBatch::new(3);
    batch.push(vec![Number(11), Number(13), Number(17)]);
    batch.push_marker::<Tag>();
    let spawned = world.spawn_column_batch(batch).unwrap();

    assert_eq!(spawned.stats.reserved_rows, 3);
    assert_eq!(spawned.stats.columns[0].mode, ColumnWrite::Bulk);
    assert_eq!(spawned.stats.columns[0].writes, 1);
    assert_eq!(spawned.stats.columns[1].mode, ColumnWrite::Marker);
    assert_eq!(spawned.stats.columns[1].writes, 0);
    assert_eq!(spawned.entities.len(), 3);
    assert_eq!(world.get::<Number>(first), Some(&Number(7)));
    let start = world.entity(first).location();
    let table = &world.storages().tables[start.table_id];
    assert_eq!(
        table
            .get_summary_tick(world.component_id::<Number>().unwrap())
            .unwrap()
            .get(),
        tick
    );
    assert!(
        !world
            .entity(first)
            .get_ref::<Number>()
            .unwrap()
            .is_changed()
    );
    for (i, &entity) in spawned.entities.iter().enumerate() {
        let row = world.entity(entity);
        assert_eq!(table.entities()[row.location().table_row.index()], entity);
        let record = &world.archetypes()[start.archetype_id].entities()
            [row.location().archetype_row.index()];
        assert_eq!(record.id(), entity);
        assert_eq!(record.table_row(), row.location().table_row);
        assert!(row.contains::<Tag>());
        assert_eq!(row.get::<Number>(), Some(&Number([11, 13, 17][i])));
        assert_eq!(row.location().table_id, start.table_id);
        assert_eq!(
            row.location().table_row.index(),
            start.table_row.index() + i + 1
        );
        assert_eq!(row.location().archetype_id, start.archetype_id);
        assert_eq!(
            row.location().archetype_row.index(),
            start.archetype_row.index() + i + 1
        );
    }
}

#[derive(Clone, Default)]
struct Count(Arc<AtomicUsize>);

impl Count {
    fn increment(&self) -> usize {
        self.0.fetch_add(1, Ordering::Relaxed)
    }

    fn get(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

struct Probe(Count);

impl Drop for Probe {
    fn drop(&mut self) {
        self.0.increment();
    }
}

#[derive(Component)]
struct Owned(String, Probe);

#[derive(Component)]
#[component(storage = "SparseSet")]
struct Sparse(usize, Probe);

#[derive(Component, Default)]
#[component(storage = "SparseSet")]
struct Seed;

#[derive(Component)]
#[require(Seed)]
struct Implicit(usize, Probe);

#[derive(Component)]
struct Hooked(u32);

#[derive(Resource, Default)]
struct Trace(Vec<(&'static str, u32)>);

fn observe_rows(world: &mut World) {
    world.init_resource::<Trace>();
    world
        .register_component_hooks::<Hooked>()
        .on_add(|mut world, ctx| {
            let row = world.entity(ctx.entity);
            let number = row.get::<Number>().unwrap().0;
            assert_eq!(row.get::<Hooked>().unwrap().0, number);
            assert_eq!(row.get::<Owned>().unwrap().0, format!("row{number}"));
            assert_eq!(row.get::<Sparse>().unwrap().0, number as usize);
            assert_eq!(row.get::<Implicit>().unwrap().0, number as usize);
            assert!(row.contains::<Seed>() && row.contains::<Tag>());
            assert!(row.contains::<ChildOf>());
            world.resource_mut::<Trace>().0.push(("add", number));
        })
        .on_insert(|mut world, ctx| {
            let n = world.get::<Number>(ctx.entity).unwrap().0;
            world.resource_mut::<Trace>().0.push(("insert", n));
        })
        .on_remove(|mut world, ctx| {
            let n = world.get::<Number>(ctx.entity).unwrap().0;
            world.resource_mut::<Trace>().0.push(("remove", n));
        });
    world.add_observer(
        |ev: On<Add<Implicit>>, query: Query<&Number>, mut trace: ResMut<Trace>| {
            let n = query.get(ev.entity).unwrap().0;
            // Dense queries must see the complete prefix only, even if later spans are written.
            assert_eq!(query.iter().count(), n as usize + 1);
            trace.0.push(("observe add", n));
        },
    );
    world.add_observer(
        |ev: On<Insert<Sparse>>, query: Query<&Sparse>, mut trace: ResMut<Trace>| {
            let n = query.get(ev.entity).unwrap().0;
            assert_eq!(query.iter().count(), n + 1);
            trace.0.push(("observe insert", n as u32));
        },
    );
    world.add_observer(
        |ev: On<Remove<Hooked>>, query: Query<&Hooked>, mut trace: ResMut<Trace>| {
            trace
                .0
                .push(("observe remove", query.get(ev.entity).unwrap().0));
        },
    );
}

enum Spawn {
    Single,
    BundleBatch,
    Columns,
}

fn lifecycle(path: Spawn) -> Vec<(&'static str, u32)> {
    const ROWS: usize = 7;
    let mut world = World::new();
    let created = Count::default();
    let owned = Count::default();
    let sparse = Count::default();
    let required = Count::default();
    world.register_required_components_with::<Number, Implicit>({
        let created = created.clone();
        let required = required.clone();
        move || Implicit(created.increment(), Probe(required.clone()))
    });
    observe_rows(&mut world);
    let parent = world.spawn_empty().id();
    world.clear_trackers();
    let make_owned = |n| Owned(format!("row{n}"), Probe(owned.clone()));
    let make_sparse = |n| Sparse(n, Probe(sparse.clone()));
    let rows = (0..ROWS).map(|n| {
        (
            Number(n as u32),
            Tag,
            make_owned(n),
            make_sparse(n),
            Hooked(n as u32),
            ChildOf(parent),
        )
    });
    let ids: Vec<_> = match path {
        Spawn::Single => rows.map(|row| world.spawn(row).id()).collect(),
        Spawn::BundleBatch => world.spawn_batch(rows).collect(),
        Spawn::Columns => {
            let mut batch = ColumnBatch::new(ROWS);
            batch.push((0..ROWS as u32).map(Number).collect());
            batch.push_marker::<Tag>();
            batch.push((0..ROWS).map(make_owned).collect());
            batch.push((0..ROWS).map(make_sparse).collect());
            batch.push((0..ROWS as u32).map(Hooked).collect());
            batch.push(vec![ChildOf(parent); ROWS]);
            let result = world.spawn_column_batch(batch).unwrap();
            let stats = result.stats;
            assert_eq!(stats.layout_preparations, 1);
            assert!(stats.table_capacity_growth >= ROWS);
            assert!(
                result
                    .entities
                    .iter()
                    .all(|&e| world.entity(e).location().archetype_id == stats.archetype_id)
            );
            use ColumnWrite::*;
            assert_eq!(
                stats
                    .columns
                    .iter()
                    .map(|c| (c.mode, c.writes))
                    .collect::<Vec<_>>(),
                [
                    (Bulk, 1),
                    (Marker, 0),
                    (Owned, ROWS),
                    (Sparse, ROWS),
                    (Bulk, 1),
                    (Bulk, 1),
                    (Required, ROWS),
                    (Required, ROWS),
                ]
            );
            assert_eq!(stats.columns[6].storage, StorageType::SparseSet);
            assert_eq!(
                stats.columns[7].component_id,
                world.component_id::<Implicit>().unwrap()
            );
            result.entities
        }
    };
    assert_eq!(created.get(), ROWS);
    assert_eq!((owned.get(), sparse.get(), required.get()), (0, 0, 0));
    assert_eq!(&world.get::<Children>(parent).unwrap()[..], &ids);
    for &id in &ids {
        let row = world.entity(id);
        assert_eq!(row.get::<ChildOf>().unwrap().parent(), parent);
        let spawn_tick = world
            .entities()
            .entity_get_spawn_or_despawn_tick(id)
            .unwrap();
        fn check<T: Component>(row: &EntityRef<'_>, tick: crate::ecs::Tick) {
            let value = row.get_ref::<T>().unwrap();
            assert!(value.is_added() && value.is_changed());
            assert_eq!((value.added(), value.last_changed()), (tick, tick));
        }
        check::<Number>(&row, spawn_tick);
        check::<Tag>(&row, spawn_tick);
        check::<Owned>(&row, spawn_tick);
        check::<Sparse>(&row, spawn_tick);
        check::<Implicit>(&row, spawn_tick);
        check::<Seed>(&row, spawn_tick);
        check::<ChildOf>(&row, spawn_tick);
    }
    world.clear_trackers();
    assert_eq!(
        world
            .query_filtered::<Entity, Added<Tag>>()
            .iter(&world)
            .count(),
        0
    );
    world.get_mut::<Sparse>(ids[2]).unwrap().0 += 1;
    assert_eq!(
        world
            .query_filtered::<Entity, Changed<Sparse>>()
            .iter(&world)
            .collect::<Vec<_>>(),
        [ids[2]]
    );
    assert!(world.despawn(ids[1]));
    assert_eq!((owned.get(), sparse.get(), required.get()), (1, 1, 1));
    assert_eq!(world.get::<Children>(parent).unwrap().len(), ROWS - 1);
    assert!(world.despawn(parent));
    assert!(ids.iter().all(|&id| world.get_entity(id).is_err()));
    assert_eq!(
        (owned.get(), sparse.get(), required.get()),
        (ROWS, ROWS, ROWS)
    );
    assert_eq!(world.removed::<Sparse>().count(), ROWS);
    world.resource::<Trace>().0.clone()
}

#[test]
fn column_batch_matches_spawn_and_spawn_batch_lifecycle() {
    let reference = lifecycle(Spawn::Single);
    assert_eq!(reference.len(), 7 * 6);
    assert_eq!(lifecycle(Spawn::BundleBatch), reference);
    assert_eq!(lifecycle(Spawn::Columns), reference);
}

fn mixed(rows: usize, drops: &Count) -> ColumnBatch {
    let mut batch = ColumnBatch::new(rows);
    batch.push(
        (0..rows)
            .map(|n| Owned(n.to_string(), Probe(drops.clone())))
            .collect(),
    );
    batch.push((0..rows as u32).map(Number).collect());
    batch.push((0..rows).map(|n| Sparse(n, Probe(drops.clone()))).collect());
    batch
}

#[test]
fn column_batch_validates_before_writing_and_returns_unused_ids() {
    let mut world = World::new();
    let drops = Count::default();
    let baseline = world.entity_count();
    let before = world.entity_allocator().inner.total_entity_indices();
    let mut short = mixed(3, &drops);
    short.push(vec![Tag; 2]);
    assert_eq!(
        world.spawn_column_batch(short).unwrap_err(),
        ColumnBatchError::Length {
            index: 3,
            expected: 3,
            actual: 2
        }
    );
    assert_eq!(drops.get(), 6);
    let mut duplicate = mixed(2, &drops);
    duplicate.push(vec![Number(1), Number(2)]);
    assert!(matches!(
        world.spawn_column_batch(duplicate),
        Err(ColumnBatchError::Duplicate { index: 3, .. })
    ));
    assert_eq!(drops.get(), 10);
    assert!(matches!(
        world.spawn_column_batch(ColumnBatch::new(usize::MAX)),
        Err(ColumnBatchError::Capacity(_))
    ));
    assert_eq!(
        world.entity_allocator().inner.total_entity_indices(),
        before
    );

    let mut reserved = world.reserve_column_entities(2).unwrap();
    let ids = reserved.entities().to_vec();
    assert!(matches!(
        reserved.spawn_next(mixed(3, &drops)),
        Err(ColumnBatchError::Reservation { .. })
    ));
    drop(reserved);
    assert_eq!(drops.get(), 16);
    assert_eq!(world.entity_count(), baseline);
    assert!(ids.iter().all(|&id| !world.entities().contains(id)));
    world.entity_allocator_mut().inner.flush_freed();
    let retry = world.spawn_column_batch(mixed(2, &drops)).unwrap();
    assert_eq!(
        world.entity_allocator().inner.total_entity_indices(),
        before + 2
    );
    assert!(retry.entities.iter().all(|id| !ids.contains(id)));
    drop(world);
    assert_eq!(drops.get(), 20);
}

#[test]
fn column_batch_cancellation_preserves_pending_commands_and_existing_rows() {
    let mut world = World::new();
    let drops = Count::default();
    let resident = world.spawn_column_batch(mixed(1, &drops)).unwrap().entities[0];
    let location = world.entity(resident).location();
    world.commands().entity(resident).insert(Tag);

    let mut reserved = world.reserve_column_entities(4).unwrap();
    reserved.spawn_next(mixed(3, &drops)).unwrap();
    let mut invalid = mixed(1, &drops);
    invalid.push(Vec::<Tag>::new());
    assert!(reserved.spawn_next(invalid).is_err());
    drop(reserved);
    assert_eq!(drops.get(), 8);
    assert!(!world.entity(resident).contains::<Tag>());
    assert_eq!(world.entity(resident).location(), location);
    assert_eq!(world.get::<Owned>(resident).unwrap().0, "0");
    assert_eq!(world.get::<Sparse>(resident).unwrap().0, 0);
    world.flush();
    assert!(world.entity(resident).contains::<Tag>());
    drop(world);
    assert_eq!(drops.get(), 10);
}

#[test]
fn column_batch_resolves_forward_relationships_and_rolls_back_cancelled_rows() {
    let mut world = World::new();
    let baseline = world.entity_count();
    let drops = Count::default();
    let mut targets = Vec::new();
    for cancel in [true, false, false] {
        let mut reservation = world.reserve_column_entities(3).unwrap();
        let parent = reservation.entities()[2];
        let mut children = mixed(2, &drops);
        children.push(vec![ChildOf(parent); 2]);
        reservation.spawn_next(children).unwrap();
        if cancel {
            assert_eq!(
                reservation.finish().unwrap_err(),
                ColumnBatchError::Incomplete { remaining: 1 }
            );
            world.flush();
            assert_eq!(world.entity_count(), baseline);
            assert_eq!(drops.get(), 4);
            assert!(!world.entities().contains(parent));
            continue;
        }
        reservation.spawn_next(ColumnBatch::new(1)).unwrap();
        let ids = reservation.finish().unwrap();
        assert_eq!(ids[2], parent);
        assert_eq!(&world.get::<Children>(parent).unwrap()[..], &ids[..2]);
        targets.push(parent);
    }
    assert_ne!(targets[0], targets[1]);
    assert!(world.despawn(targets[0]));
    assert_eq!(drops.get(), 8);
    assert_eq!(world.get::<Children>(targets[1]).unwrap().len(), 2);
    assert!(world.despawn(targets[1]));
    assert_eq!(drops.get(), 12);
    assert_eq!(world.entity_count(), baseline);
}

#[test]
fn column_batch_layout_event_can_interrupt_before_any_row_is_visible() {
    let mut world = World::new();
    let drops = Count::default();
    let layouts = Count::default();
    world.add_observer({
        let layouts = layouts.clone();
        move |_: On<ArchetypeCreated>| {
            if layouts.increment() == 0 {
                panic!("interrupted layout");
            }
        }
    });
    let before = world.entity_count();
    let err = catch_unwind(AssertUnwindSafe(|| {
        world.spawn_column_batch(mixed(3, &drops))
    }))
    .unwrap_err();
    assert_eq!(err.downcast_ref::<&str>(), Some(&"interrupted layout"));
    assert_eq!(drops.get(), 6);
    assert_eq!(world.entity_count(), before);
    assert_eq!(layouts.get(), 1);
    let retry = world.spawn_column_batch(mixed(2, &drops)).unwrap();
    assert_eq!(retry.stats.layout_preparations, 0);
    assert_eq!(layouts.get(), 1);

    // Installing a new observer after caching must affect later spawns.
    let adds = Count::default();
    world.add_observer({
        let adds = adds.clone();
        move |_: On<Add<Number>>| {
            adds.increment();
        }
    });
    let repeated = world.spawn_column_batch(mixed(4, &drops)).unwrap();
    assert_eq!(repeated.stats.layout_preparations, 0);
    assert_eq!(adds.get(), 4);
    drop(world);
    assert_eq!(drops.get(), 18);
}

#[test]
fn column_batch_unwinds_each_partial_row_including_sparse_requirements() {
    #[derive(Component)]
    struct Last(Probe);

    for fail_at in 0..3 {
        let mut world = World::new();
        let drops = Count::default();
        let created = Count::default();
        let required = Count::default();
        let attempts = Count::default();
        let last = Count::default();
        world.register_required_components_with::<Number, Implicit>({
            let (created, required) = (created.clone(), required.clone());
            move || Implicit(created.increment(), Probe(required.clone()))
        });
        world.register_required_components_with::<Number, Last>({
            let (attempts, last) = (attempts.clone(), last.clone());
            move || {
                if attempts.increment() == fail_at {
                    panic!("interrupted constructor");
                }
                Last(Probe(last.clone()))
            }
        });
        let observed = Count::default();
        world.add_observer({
            let observed = observed.clone();
            move |_: On<Add<Number>>| {
                observed.increment();
            }
        });
        let before = world.entity_count();
        let err = catch_unwind(AssertUnwindSafe(|| {
            world.spawn_column_batch(mixed(3, &drops))
        }))
        .unwrap_err();
        assert_eq!(err.downcast_ref::<&str>(), Some(&"interrupted constructor"));
        assert_eq!(observed.get(), fail_at);
        assert_eq!(world.entity_count(), before);
        assert_eq!(world.query::<&Number>().iter(&world).count(), 0);
        for id in [
            world.component_id::<Seed>().unwrap(),
            world.component_id::<Sparse>().unwrap(),
        ] {
            assert!(world.storages().sparse_sets.get(id).unwrap().is_empty());
        }
        assert_eq!(drops.get(), 6);
        assert_eq!(
            (created.get(), required.get(), last.get()),
            (fail_at + 1, fail_at + 1, fail_at)
        );
        let retry = world.spawn_column_batch(mixed(3, &drops)).unwrap();
        assert_eq!(retry.stats.layout_preparations, 0);
        assert_eq!(retry.stats.table_capacity_growth, 0);
        assert_eq!(world.entity_count(), before + 3);
        assert_eq!(observed.get(), fail_at + 3);
        drop(world);
        assert_eq!(drops.get(), 12);
        assert_eq!(required.get(), created.get());
        assert_eq!(last.get(), fail_at + 3);
    }
}

#[test]
fn column_batch_rolls_back_after_notifications_and_flush() {
    for stage in ["hook", "observer", "flush"] {
        let mut world = World::new();
        let drops = Count::default();
        let parent = world.spawn_empty().id();
        let existing = world.spawn(ChildOf(parent)).id();
        if stage == "hook" {
            world
                .register_component_hooks::<Number>()
                .on_insert(|world, ctx| {
                    if world.get::<Number>(ctx.entity).unwrap().0 == 1 {
                        panic!("hook");
                    }
                });
        }
        world.add_observer(
            move |ev: On<Insert<Number>>, q: Query<&Number>, mut commands: Commands| {
                if q.get(ev.entity).unwrap().0 == 1 {
                    if stage == "observer" {
                        panic!("observer");
                    }
                    if stage == "flush" {
                        commands.queue(|_: &mut World| {
                            panic!("flush");
                        });
                    }
                }
            },
        );
        let before = world.entity_count();
        let mut batch = mixed(3, &drops);
        batch.push(vec![ChildOf(parent); 3]);
        let err = catch_unwind(AssertUnwindSafe(|| world.spawn_column_batch(batch))).unwrap_err();
        assert_eq!(err.downcast_ref::<&str>(), Some(&stage));
        world.flush();
        assert_eq!(world.entity_count(), before);
        assert_eq!(drops.get(), 6);
        assert_eq!(&world.get::<Children>(parent).unwrap()[..], &[existing]);
        assert_eq!(world.query::<&Number>().iter(&world).count(), 0);
        world.spawn_column_batch(mixed(1, &drops)).unwrap();
        drop(world);
        assert_eq!(drops.get(), 8);
    }
}

#[test]
fn column_batch_layouts_are_world_local_and_preserve_required_precedence() {
    #[derive(Component)]
    #[require(Number(10))]
    struct A;
    #[derive(Component)]
    #[require(Number(20))]
    struct B;
    for reverse in [false, true] {
        let mut world = World::new();
        if reverse {
            world.register_component::<B>();
        }
        let mut target = None;
        for (b_first, explicit, expected, preparations) in [
            (false, false, 10, 1),
            (false, false, 10, 0),
            (true, false, 20, 1),
            (true, true, 30, 1),
        ] {
            let mut batch = ColumnBatch::new(1);
            if b_first {
                batch.push(vec![B]);
                batch.push(vec![A]);
            } else {
                batch.push(vec![A]);
                batch.push(vec![B]);
            }
            if explicit {
                batch.push(vec![Number(30)]);
            }
            let result = world.spawn_column_batch(batch).unwrap();
            let stats = result.stats;
            assert_eq!(stats.layout_preparations, preparations);
            assert_eq!(
                stats.archetype_id,
                *target.get_or_insert(stats.archetype_id)
            );
            assert_eq!(stats.columns.len(), 3);
            let mode = if explicit {
                ColumnWrite::Bulk
            } else {
                ColumnWrite::Required
            };
            assert_eq!(stats.columns[2].mode, mode);
            assert_eq!(
                world.get::<Number>(result.entities[0]),
                Some(&Number(expected))
            );
        }
    }
}

#[test]
fn column_batch_handles_zero_rows_aligned_values_and_markers_with_drop() {
    #[derive(Component)]
    #[repr(align(64))]
    struct Aligned([u8; 129]);
    #[derive(Component)]
    struct DroppedTag;
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    impl Drop for DroppedTag {
        fn drop(&mut self) {
            DROPS.fetch_add(1, Ordering::Relaxed);
        }
    }

    let mut world = World::new();
    let baseline = world.entity_count();
    let mut previous = 0;
    for len in [0, 1, 65, 192] {
        let mut batch = ColumnBatch::new(len);
        batch.push((0..len).map(|i| Aligned([i as u8; 129])).collect());
        batch.push((0..len).map(|_| DroppedTag).collect());
        let result = world.spawn_column_batch(batch).unwrap();
        assert_eq!(result.stats.columns[0].writes, usize::from(len > 0));
        assert_eq!(result.stats.columns[1].mode, ColumnWrite::Owned);
        assert_eq!(result.stats.columns[1].writes, len);
        assert_eq!(result.entities.len(), len);
        for (i, &id) in result.entities.iter().enumerate() {
            let component = world.get::<Aligned>(id).unwrap();
            assert_eq!(component.0, [i as u8; 129]);
            assert_eq!(component as *const Aligned as usize % 64, 0);
        }
        for &id in &result.entities {
            assert!(world.despawn(id));
        }
        previous += len;
        assert_eq!(DROPS.load(Ordering::Relaxed), previous);
        assert_eq!(world.entity_count(), baseline);
    }
}
