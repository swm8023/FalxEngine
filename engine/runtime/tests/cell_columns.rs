use falx_runtime::{
    ecs::{ColumnBatchStats, ColumnWrite, Component, DetectChanges, EcsWorld, Entity, Resource},
    fileloader::{
        ecs_asset::{ComponentFields, FalxComponent, PersistentId, Record, Registry, encode},
        uid::AssetUid,
        world_format::{
            CellId,
            column_install::{
                ColumnAdapter, InstalledColumns, PreparedCell, PreparedColumn, source_values,
            },
            columns::{
                Batch, CellColumns, Column, ColumnSchema, Encoding, pack_fixed, pack_variable,
            },
        },
    },
    foundation::{Error, Result},
    scene::{Name, Pose, components::registry},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

// The complete registration for an ordinary non-rendering component.
mod gameplay {
    use super::*;

    #[derive(Component, FalxComponent, Debug, PartialEq, Serialize, Deserialize)]
    #[falx(key = "demo.score", version = 2, addable, column)]
    pub struct Score {
        pub points: u16,
        #[falx(min = 0, max = 10)]
        pub multiplier: f32,
        #[falx(transient)]
        pub ticks: u32,
    }

    pub fn register(reg: &mut Registry) {
        reg.register::<Score>().unwrap();
    }
}

use gameplay::Score;

fn score(points: u16) -> Score {
    Score {
        points,
        multiplier: 1.5,
        ticks: 0,
    }
}

fn registered() -> Registry {
    let mut reg = Registry::default();
    reg.register::<Name>().unwrap();
    reg.register::<Pose>().unwrap();
    gameplay::register(&mut reg);
    reg
}

fn row(id: u32, name: &str) -> Record {
    let mut row = Record::new(id);
    row.put(Name(name.into()));
    row.put(Pose {
        translation: [id as f32, 0., 0.],
        ..Default::default()
    });
    row.put(score(id as u16));
    row
}

fn cell(batches: Vec<Batch<'static>>) -> CellColumns<'static> {
    CellColumns {
        owner: AssetUid::deterministic("world", "typed"),
        uid: AssetUid::deterministic("cell", "typed"),
        cell_id: CellId::PERSISTENT,
        local_offset: Pose::default(),
        name: "typed".into(),
        dependencies: vec![],
        shared: vec![],
        batches,
    }
}

#[test]
fn builtins_accept_nine_floats_and_utf8_but_reject_invalid_rows() {
    let pose = [1_f32, 0., 0., 0., 0., 0., 1., 1., 1.];
    let mut source = cell(vec![Batch {
        ids: vec![7],
        columns: vec![
            Column::new(Pose::KEY, pack_fixed(&[pose]).unwrap()),
            Column::new(Name::KEY, pack_variable(&["入口".as_bytes()]).unwrap()),
        ],
    }]);
    let bytes = source.encode(registry()).unwrap();
    assert_eq!(
        CellColumns::decode("demo", &bytes, registry()).unwrap(),
        source
    );
    source.batches[0].columns[1].data = pack_variable(&[&[0xff]]).unwrap().into();
    let error = source.encode(registry()).unwrap_err();
    assert!(
        error.0.contains("falx.name") && error.0.contains("row 0"),
        "{error}"
    );
    source.batches[0].columns.pop();
    source.batches[0].columns[0].data.to_mut()[..4].copy_from_slice(&f32::NAN.to_le_bytes());
    let error = source.encode(registry()).unwrap_err();
    assert!(
        error.0.contains("falx.transform") && error.0.contains("row 0"),
        "{error}"
    );
    source.batches[0].columns[0].data = pack_fixed(&[[0_f32; 9]]).unwrap().into();
    assert!(
        source
            .encode(registry())
            .unwrap_err()
            .0
            .contains("invalid falx.transform")
    );
}

#[test]
fn edit_save_cook_prepare_query_and_unload_registered_score() -> Result<()> {
    let reg = registered();
    let desc = reg.get(Score::KEY)?;
    let mut edit = EcsWorld::new();
    let id = edit.spawn_empty().id();
    row(17, "start").install_with(&reg, &mut edit, id)?;
    let mut fields = (desc.read)(&edit, id)?.unwrap();
    fields["points"] = json!(81);
    fields["multiplier"] = json!(11.);
    assert!((desc.insert)(&mut edit, id, &fields).is_err());
    fields["multiplier"] = json!(1.5);
    (desc.insert)(&mut edit, id, &fields)?;
    edit.get_mut::<Score>(id).unwrap().ticks = 10;
    edit.get_mut::<Name>(id).unwrap().0 = "终点".into();
    edit.get_mut::<Pose>(id).unwrap().scale = [-1., 3., 0.5];
    let captured = Record::capture_with(&reg, &edit, id)?;
    assert_eq!(captured.components[Score::KEY], fields);
    assert_eq!(fields["version"], 2);
    assert!(fields.get("ticks").is_none());
    let saved = serde_json::to_vec(&captured).unwrap();
    let reopened: Record = serde_json::from_slice(&saved).unwrap();
    assert_eq!(reopened.require::<Score>()?, score(81));
    let batch = Batch::from_records(&reg, &[&reopened, &row(9, "")])?;
    let bytes = cell(vec![batch]).encode(&reg)?;
    let decoded = CellColumns::decode("game", &bytes, &reg)?;
    assert!(decoded.shared.is_empty());
    let batch = &decoded.batches[0];
    assert_eq!(batch.ids, [17, 9]);
    assert_eq!(batch.columns.len(), 3);
    let size = |key| {
        batch
            .columns
            .iter()
            .find(|c| c.key == key)
            .unwrap()
            .data
            .len()
    };
    assert_eq!(size(Score::KEY), 2 * (2 + 4));
    assert_eq!(size(Pose::KEY), 2 * 36);
    assert_eq!(size(Name::KEY), 3 * 4 + "终点".len());
    // The source buffer and registry die before the receiving World exists.
    let prepared = std::thread::spawn(move || PreparedCell::decode("game", &bytes, &reg))
        .join()
        .unwrap()?;
    let mut play = EcsWorld::new();
    let baseline = play.entity_count();
    let mut placement = prepared.install(&mut play)?;
    let mut query = play.query::<(&PersistentId, &Name, &Pose, &Score)>();
    assert_eq!(query.iter(&play).count(), 2);
    let entity = placement.entity(17).unwrap();
    let (pid, name, pose, points) = query.get(&play, entity).unwrap();
    assert_eq!(pid.0, 17);
    assert_eq!(name.0, "终点");
    assert_eq!(pose, &reopened.require::<Pose>()?);
    assert_eq!(points, &score(81));
    assert_eq!(
        play.get::<Name>(placement.entity(9).unwrap()).unwrap().0,
        ""
    );
    play.get_mut::<Score>(entity).unwrap().points += 1;
    assert_eq!(edit.get::<Score>(id).unwrap().points, 81);
    placement.unload(&mut play)?;
    assert_eq!(play.entity_count(), baseline);
    assert_eq!(query.iter(&play).count(), 0);
    assert!(placement.entity(17).is_none());
    Ok(())
}

#[derive(Component, FalxComponent, Serialize, Deserialize)]
#[falx(key = "demo.wire_only", column = ColumnSchema::new(Encoding::Marker))]
struct WireOnly {}

#[test]
fn cook_rejects_mixed_shapes_missing_adapters_and_invalid_source_fields() {
    let mut reg = registered();
    let first = row(1, "first");
    let mut other = row(2, "other");
    other.components.remove(Score::KEY);
    let error = Batch::from_records(&reg, &[&first, &other]).unwrap_err();
    assert!(
        error.0.contains("entity 2") && error.0.contains("column set"),
        "{error}"
    );
    for invalid in [
        json!({"version":1,"points":5,"multiplier":1.}),
        json!({"version":2,"points":5,"multiplier":30.}),
    ] {
        other.components.insert(Score::KEY.into(), invalid);
        let error = Batch::from_records(&reg, &[&first, &other]).unwrap_err();
        assert!(
            error.0.contains("entity 2") && error.0.contains(Score::KEY),
            "{error}"
        );
    }

    reg.register::<WireOnly>().unwrap();
    let mut record = Record::new(1);
    record.put(WireOnly {});
    assert!(Batch::from_records(&reg, &[&record]).is_err());
    let bytes = cell(vec![Batch {
        ids: vec![1],
        columns: vec![Column::new(WireOnly::KEY, vec![])],
    }])
    .encode(&reg)
    .unwrap();
    let error = PreparedCell::decode("file", &bytes, &reg).err().unwrap();
    assert!(
        error.0.contains("file batch 0 column demo.wire_only") && error.0.contains("adapter"),
        "{error}"
    );
}

#[derive(Component, Copy, Clone, Default, FalxComponent, Serialize, Deserialize)]
#[falx(key = "demo.active", column_with = ColumnAdapter::marker::<Self>())]
struct Active {}

#[derive(Component, FalxComponent, Serialize, Deserialize)]
#[component(storage = "SparseSet")]
#[falx(key = "demo.rank", column)]
struct Rank {
    group: u8,
}

#[derive(Component)]
struct Link(Entity);

#[derive(FalxComponent, Serialize, Deserialize)]
#[falx(component = Link, key = "demo.link", column_with = LINK_COLUMN)]
struct LinkFields {
    entity: u32,
}

const LINK_COLUMN: ColumnAdapter = ColumnAdapter {
    schema: ColumnSchema::new(Encoding::LocalRef),
    encode: |rows| {
        let ids: Vec<_> = source_values::<LinkFields>(rows)?
            .into_iter()
            .map(|v| v.entity)
            .collect();
        pack_fixed(&ids)
    },
    prepare: |column, _| PreparedColumn::local_refs(column, Link),
};

impl ComponentFields for LinkFields {
    type Component = Link;

    fn install(self, world: &mut EcsWorld, entity: Entity) -> Result<()> {
        let target = world
            .query::<(Entity, &PersistentId)>()
            .iter(world)
            .find(|(_, id)| id.0 == self.entity)
            .ok_or_else(|| Error("missing target".into()))?
            .0;
        world.entity_mut(entity).insert(Link(target));
        Ok(())
    }

    fn capture(world: &EcsWorld, entity: Entity) -> Result<Option<Value>> {
        world
            .get::<Link>(entity)
            .map(|link| {
                let id = world
                    .get::<PersistentId>(link.0)
                    .ok_or_else(|| Error("missing target".into()))?;
                encode(&Self { entity: id.0 })
            })
            .transpose()
    }
}

fn mixed() -> Result<(Registry, Vec<u8>)> {
    let mut reg = registered();
    reg.register::<Active>()?;
    reg.register::<Rank>()?;
    reg.register::<Link>()?;
    let linked = |id, entity| {
        let mut record = row(id, &format!("row{id}"));
        record.put(Active {});
        record.put(Rank { group: id as u8 });
        record.put(LinkFields { entity });
        record
    };
    let a = Batch::from_records(&reg, &[&linked(7, 93), &linked(42, 7)])?;
    let mut b = Batch::from_records(&reg, &[&linked(93, 42)])?;
    b.columns.reverse();
    let bytes = cell(vec![a, b]).encode(&reg)?;
    Ok((reg, bytes))
}

fn check_writes<T: Component>(
    world: &EcsWorld,
    stats: &ColumnBatchStats,
    mode: ColumnWrite,
    writes: usize,
) {
    let id = world.component_id::<T>().unwrap();
    let column = stats.columns.iter().find(|c| c.component_id == id).unwrap();
    assert_eq!(
        (column.mode, column.writes),
        (mode, writes),
        "{}",
        std::any::type_name::<T>()
    );
}

fn check_placement(world: &EcsWorld, placement: &InstalledColumns, preparations: usize) {
    use ColumnWrite::*;
    assert_eq!(placement.reference_lookups, 3);
    assert_eq!(placement.stats.len(), 2);
    assert_eq!(placement.stats[0].layout_preparations, preparations);
    assert_eq!(placement.stats[1].layout_preparations, 0);
    let mut migrations = 0;
    let mut ids = placement.entities().iter();
    for (stats, rows) in placement.stats.iter().zip([2, 1]) {
        assert_eq!(stats.reserved_rows, rows);
        assert_eq!(stats.columns.len(), 7);
        check_writes::<PersistentId>(world, stats, Bulk, 1);
        check_writes::<Pose>(world, stats, Bulk, 1);
        check_writes::<Score>(world, stats, Bulk, 1);
        check_writes::<Link>(world, stats, Bulk, 1);
        check_writes::<Name>(world, stats, Owned, rows);
        check_writes::<Active>(world, stats, Marker, 0);
        check_writes::<Rank>(world, stats, Sparse, rows);
        for &entity in ids.by_ref().take(rows) {
            migrations +=
                usize::from(world.entity(entity).location().archetype_id != stats.archetype_id);
        }
    }
    assert_eq!(migrations, 0);
    assert_eq!(ids.next(), None);
    for (id, target) in [(7, 93), (42, 7), (93, 42)] {
        let entity = placement.entity(id).unwrap();
        assert_eq!(
            world.get::<Link>(entity).unwrap().0,
            placement.entity(target).unwrap()
        );
        assert_eq!(world.get::<PersistentId>(entity).unwrap().0, id);
        assert_eq!(world.get::<Name>(entity).unwrap().0, format!("row{id}"));
        assert_eq!(world.get::<Rank>(entity).unwrap().group, id as u8);
        assert!(world.get::<Active>(entity).is_some());
        assert_eq!(world.get::<Pose>(entity).unwrap().translation[0], id as f32);
        assert_eq!(world.get::<Score>(entity), Some(&score(id as u16)));
    }
    let writes = |mode| {
        placement
            .stats
            .iter()
            .flat_map(|b| &b.columns)
            .filter(|c| c.mode == mode)
            .map(|c| c.writes)
            .sum::<usize>()
    };
    let growth: usize = placement
        .stats
        .iter()
        .map(|b| b.table_capacity_growth)
        .sum();
    println!(
        "rows={} layouts={preparations} growth={growth} bulk={} owned={} sparse={} marker={} remaps={} migrations={migrations}",
        placement.entities().len(),
        writes(Bulk),
        writes(Owned),
        writes(Sparse),
        writes(Marker),
        placement.reference_lookups
    );
}

#[test]
fn forward_references_and_layouts_are_local_to_the_placement_and_world() -> Result<()> {
    let (reg, bytes) = mixed()?;
    let prepare = || PreparedCell::decode("linked", &bytes, &reg);
    let (first, second, third) = (prepare()?, prepare()?, prepare()?);
    let mut a = EcsWorld::new();
    let mut b = EcsWorld::new();
    let baseline = (a.entity_count(), b.entity_count());
    a.register_component::<Score>();
    a.register_component::<Name>();
    b.register_component::<Name>();
    b.register_component::<Score>();
    assert_ne!(a.component_id::<Score>(), b.component_id::<Score>());
    let mut first = first.install(&mut a)?;
    let mut second = second.install(&mut a)?;
    let mut third = third.install(&mut b)?;
    check_placement(&a, &first, 1);
    check_placement(&a, &second, 0);
    check_placement(&b, &third, 1);
    assert!(
        first
            .entities()
            .iter()
            .all(|e| !second.entities().contains(e))
    );
    assert!(first.unload(&mut b).is_err());
    first.unload(&mut a)?;
    assert_eq!(a.entity_count(), baseline.0 + 3);
    check_placement(&a, &second, 0);
    check_placement(&b, &third, 1);
    second.unload(&mut a)?;
    third.unload(&mut b)?;
    assert_eq!((a.entity_count(), b.entity_count()), baseline);
    Ok(())
}

#[test]
fn local_reference_can_target_an_id_only_batch() -> Result<()> {
    let mut reg = Registry::default();
    reg.register::<Link>()?;
    let mut source = Record::new(11);
    source.put(LinkFields { entity: 23 });
    let batches = vec![
        Batch::from_records(&reg, &[&source])?,
        Batch::from_records(&reg, &[&Record::new(23)])?,
    ];
    let bytes = cell(batches).encode(&reg)?;
    let mut world = EcsWorld::new();
    let mut placed = PreparedCell::decode("minimal", &bytes, &reg)?.install(&mut world)?;
    assert_eq!(placed.reference_lookups, 1);
    assert_eq!(placed.stats[0].layout_preparations, 1);
    assert_eq!(placed.stats[1].layout_preparations, 1);
    assert_eq!(placed.stats[1].columns.len(), 1);
    let target = placed.entity(23).unwrap();
    assert_eq!(
        world.get::<Link>(placed.entity(11).unwrap()).unwrap().0,
        target
    );
    assert_eq!(world.get::<PersistentId>(target).unwrap().0, 23);
    assert!(world.get::<Link>(target).is_none());
    placed.unload(&mut world)
}

#[derive(Component)]
struct Required(u32);

#[derive(Default, Resource)]
struct Events(Vec<(&'static str, u16)>);

fn check_new<T: Component>(world: &EcsWorld, entity: Entity) {
    let value = world.entity(entity).get_ref::<T>().unwrap();
    let tick = world
        .entities()
        .entity_get_spawn_or_despawn_tick(entity)
        .unwrap();
    assert!(value.is_added() && value.is_changed());
    assert_eq!((value.added(), value.last_changed()), (tick, tick));
}

fn lifecycle(columns: bool) -> Result<Vec<(&'static str, u16)>> {
    let mut world = EcsWorld::new();
    world.init_resource::<Events>();
    world.register_required_components_with::<Score, Required>(|| Required(123));
    world
        .register_component_hooks::<Score>()
        .on_add(|mut world, ctx| {
            let row = world.entity(ctx.entity);
            let points = row.get::<Score>().unwrap().points;
            assert_eq!(row.get::<Required>().unwrap().0, 123);
            assert_eq!(row.get::<Name>().unwrap().0, format!("row{points}"));
            assert!(row.contains::<Active>() && row.contains::<Rank>());
            world.resource_mut::<Events>().0.push(("add", points));
        })
        .on_insert(|mut world, ctx| {
            let n = world.get::<Score>(ctx.entity).unwrap().points;
            world.resource_mut::<Events>().0.push(("insert", n));
        })
        .on_remove(|mut world, ctx| {
            let n = world.get::<Score>(ctx.entity).unwrap().points;
            world.resource_mut::<Events>().0.push(("remove", n));
        });
    world.clear_trackers();
    let baseline = world.entity_count();
    let mut placement = None;
    let ids = if columns {
        let (reg, bytes) = mixed()?;
        let mounted = PreparedCell::decode("hooks", &bytes, &reg)?.install(&mut world)?;
        for stats in &mounted.stats {
            check_writes::<Required>(&world, stats, ColumnWrite::Required, stats.reserved_rows);
        }
        let ids = mounted.entities().to_vec();
        placement = Some(mounted);
        ids
    } else {
        let ids: Vec<_> = world.entity_allocator().alloc_many(3).collect();
        for (i, n) in [7, 42, 93].into_iter().enumerate() {
            world
                .spawn_at(
                    ids[i],
                    (
                        PersistentId(n),
                        Active {},
                        Link(ids[(i + 2) % 3]),
                        Rank { group: n as u8 },
                        score(n as u16),
                        Name(format!("row{n}")),
                        Pose {
                            translation: [n as f32, 0., 0.],
                            ..Default::default()
                        },
                    ),
                )
                .unwrap();
        }
        ids
    };
    for &entity in &ids {
        check_new::<PersistentId>(&world, entity);
        check_new::<Pose>(&world, entity);
        check_new::<Link>(&world, entity);
        check_new::<Score>(&world, entity);
        check_new::<Name>(&world, entity);
        check_new::<Rank>(&world, entity);
        check_new::<Active>(&world, entity);
        check_new::<Required>(&world, entity);
    }
    world.clear_trackers();
    assert!(
        ids.iter()
            .all(|&e| !world.entity(e).get_ref::<Score>().unwrap().is_changed())
    );
    if let Some(mut placement) = placement {
        placement.unload(&mut world)?;
    } else {
        for &entity in ids.iter().rev() {
            assert!(world.despawn(entity));
        }
    }
    assert_eq!(world.entity_count(), baseline);
    Ok(world.resource::<Events>().0.clone())
}

#[test]
fn hooks_requirements_and_change_ticks_match_standard_creation() -> Result<()> {
    let standard = lifecycle(false)?;
    assert_eq!(standard.len(), 9);
    assert_eq!(lifecycle(true)?, standard);
    Ok(())
}

#[test]
fn owned_values_drop_once_on_discard_partial_failure_and_unload() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROPS: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
    let counts = || DROPS.each_ref().map(|count| count.load(Ordering::Relaxed));

    #[derive(Component, FalxComponent, Serialize, Deserialize)]
    #[falx(key = "demo.owned", column)]
    struct Owned {
        index: u8,
        #[falx(transient)]
        allocation: Box<u32>,
    }
    impl Drop for Owned {
        fn drop(&mut self) {
            DROPS[self.index as usize].fetch_add(1, Ordering::Relaxed);
        }
    }

    #[derive(Component, FalxComponent, Serialize, Deserialize)]
    #[falx(key = "demo.reject", column_with = REJECT)]
    struct Reject {}

    // The preceding column is already in ColumnBatch when this adapter fails.
    const REJECT: ColumnAdapter = ColumnAdapter {
        schema: ColumnSchema::new(Encoding::Marker),
        encode: |_| Ok(vec![]),
        prepare: |_, _| {
            Ok(PreparedColumn::new(|_, _| {
                Err(Error("rejected placement".into()))
            }))
        },
    };

    let mut reg = Registry::default();
    reg.register::<Owned>()?;
    reg.register::<Reject>()?;
    reg.register::<WireOnly>()?;
    let batch = |ids, indices: Vec<u8>| Batch {
        ids,
        columns: vec![Column::new(Owned::KEY, indices)],
    };
    let mut file = cell(vec![
        batch(vec![1, 2], vec![0, 1]),
        batch(vec![3], vec![2]),
        batch(vec![4], vec![3]),
    ]);
    let bytes = file.encode(&reg)?;
    let prepare = || PreparedCell::decode("owned", &bytes, &reg);
    let pending = prepare()?;
    assert_eq!(counts(), [0; 4]);
    drop(pending);
    assert_eq!(counts(), [1; 4]);

    let mut world = EcsWorld::new();
    let baseline = world.entity_count();
    let mut resident = prepare()?.install(&mut world)?;
    for stats in &resident.stats {
        check_writes::<Owned>(&world, stats, ColumnWrite::Owned, stats.reserved_rows);
    }
    assert_eq!(counts(), [1; 4]);
    file.batches[1]
        .columns
        .push(Column::new(Reject::KEY, vec![]));
    let bad = PreparedCell::decode("bad", &file.encode(&reg)?, &reg)?;
    let error = bad.install(&mut world).unwrap_err();
    assert!(
        error
            .0
            .contains("batch 1 column demo.reject: rejected placement"),
        "{error}"
    );
    // Two published, one pending in ColumnBatch and one still in PreparedCell.
    assert_eq!(counts(), [2; 4]);
    assert_eq!(world.entity_count(), baseline + 4);
    for (index, &id) in resident.entities().iter().enumerate() {
        let value = world.get::<Owned>(id).unwrap();
        assert_eq!(value.index as usize, index);
        assert_eq!(*value.allocation, 0);
    }
    let mut retry = prepare()?.install(&mut world)?;
    resident.unload(&mut world)?;
    assert_eq!(counts(), [3; 4]);
    retry.unload(&mut world)?;
    assert_eq!(counts(), [4; 4]);
    assert_eq!(world.entity_count(), baseline);

    // A missing adapter in the middle aborts preparation before the last batch.
    file.batches[1].columns.pop();
    file.batches[1]
        .columns
        .push(Column::new(WireOnly::KEY, vec![]));
    let error = PreparedCell::decode("unsupported", &file.encode(&reg)?, &reg)
        .err()
        .unwrap();
    assert!(error.0.contains("batch 1 column demo.wire_only"), "{error}");
    assert_eq!(counts(), [5, 5, 5, 4]);
    Ok(())
}
