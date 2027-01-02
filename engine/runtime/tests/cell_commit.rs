//! End-to-end directory, file and World commits. Records are only used to cook fixtures.
use falx_runtime::{
    application::Application,
    ecs::{EcsWorldExt, Entity},
    fileloader::{
        cooked::MaterialSlot,
        ecs_asset::{FalxComponent, PersistentId, Record},
        mount::{ColumnCell, ColumnMap},
        uid::{AssetUid, ResourceKind},
        world_format::{
            CellDesc, CellId, DataLayerDef, GroupDesc, StreamingBucketConfig, WorldManifest,
            cell_codec::{MapEntry, ModelTableEntry, Purpose, ResolvedInput, digest},
            columns::{
                Batch, CellColumns, Column, Dependency, SharedBlock, pack_fixed, pack_variable,
                scene_registry,
            },
        },
    },
    foundation::{Error, Result, TargetId, ViewId, WorldId, binary::sha256},
    gameplay::{GameplayContext, GameplayHost, PlayConfig},
    residency::AssetLifecycleManager,
    scene::{
        AssetStore, CellMembership, MeshDescriptors, World, WorldTransform,
        components::{
            columns::{FileColumn, FileWriter},
            *,
        },
        hierarchy,
        streaming::{
            self, CellMountBudget, CellStatus, DeliverColumns, LevelStatus, StreamingActivity,
            active,
            edit_residency::{EditAddress, ResidenceAction, ResidenceEdit},
            lod_cut::rules::{LodRule, LodRuleTable, RuleEdit},
            step_world_streaming,
        },
    },
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

fn uid(key: &str) -> AssetUid {
    AssetUid::deterministic("cell.commit", key)
}

fn row(id: u32) -> Record {
    let mut row = Record::new(id);
    row.put(Name(format!("entity {id}")));
    row.put(Visibility(true));
    row.put(Pose {
        translation: [id as f32, 0., 0.],
        ..Default::default()
    });
    row
}

fn batch(rows: &[&Record], links: &[[u32; 2]]) -> Result<Batch<'static>> {
    let mut b = Batch::from_records(&scene_registry()?, rows)?;
    b.columns
        .push(Column::new(Hierarchy::KEY, pack_fixed(links)?));
    Ok(b)
}

fn encode(map: AssetUid, id: u32, batches: Vec<Batch<'static>>) -> Result<(AssetUid, Vec<u8>)> {
    let uid = uid(&format!("{map}-{id}"));
    let raw = CellColumns {
        owner: map,
        uid,
        cell_id: CellId(id),
        local_offset: Pose::default(),
        name: format!("file {id}"),
        dependencies: vec![],
        shared: vec![],
        batches,
    }
    .encode(&scene_registry()?)?;
    Ok((uid, raw))
}

fn directory(map: AssetUid, root: &(AssetUid, Vec<u8>)) -> MapEntry {
    MapEntry {
        manifest: WorldManifest {
            world_uid: map,
            name: "map".into(),
            lighting_path: Default::default(),
            post_process: Default::default(),
            spatial_axes: Default::default(),
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![],
            persistent_cell: root.0,
            cells: vec![],
            groups: vec![],
        },
        revision: "r1".into(),
        platform: "pc".into(),
        purpose: Purpose::Play,
        hierarchy_uid: uid("tree"),
        hashes: [(uid("tree"), digest(b"tree")), (root.0, digest(&root.1))].into(),
    }
}

#[test]
fn v8_directory_reaches_world_with_complete_root_and_camera() -> Result<()> {
    let map = uid("root");
    let mut camera = row(2);
    camera.put(CameraSpec::from(
        falx_runtime::fileloader::cooked::CameraData::default(),
    ));
    let root = encode(
        map,
        0,
        vec![batch(&[&camera], &[[1, 0]])?, batch(&[&row(1)], &[[0, 0]])?],
    )?;
    let bytes = directory(map, &root).encode()?;
    let entry = MapEntry::decode(&bytes)?;
    entry.prepare_cell_v8(root.0, &root.1, &scene_registry()?)?;
    let file = ColumnMap::decode(uid("entry"), &bytes)?;
    let cell = file.prepare_cell(root.0, &root.1)?;
    let world = World::from_column_map(
        WorldId(1),
        cell,
        &AssetStore::default(),
        640,
        480,
        TargetId(1),
        ViewId(1),
    )?;
    let main = world.resolve_instance_path(&[2]).unwrap();
    assert_eq!(world.views[0].main_camera, main);
    assert_eq!(
        world
            .ecs
            .get::<WorldTransform>(main)
            .unwrap()
            .model
            .translation
            .x,
        3.
    );
    assert!(world.ecs.get::<StreamingActivity>(main).is_none());
    assert!(world.ecs.get::<Hierarchy>(main).is_none());
    Ok(())
}

type Wire = (AssetUid, Vec<u8>);

fn describe(entry: &mut MapEntry, detail: &Wire, local: u32, count: u32) {
    entry.hashes.insert(detail.0, digest(&detail.1));
    entry.manifest.cells.push(CellDesc {
        cell_id: CellId(local),
        cell_uid: detail.0,
        label: format!("cell {local}"),
        bucket_range: 64.,
        cell_coord: [0; 3],
        aabb_min: [-1.; 3],
        aabb_max: [1.; 3],
        load_range: 64.,
        unload_range: 72.,
        always_loaded: true,
        is_manual: true,
        data_layers: vec![],
        entity_count: count,
        estimated_gpu_bytes: 0,
    });
}

fn open(entry: &MapEntry) -> Result<ColumnMap> {
    ColumnMap::decode(
        uid(&format!("entry-{}", entry.manifest.world_uid)),
        &entry.encode()?,
    )
}

fn prepare(map: &ColumnMap, file: &Wire) -> Result<ColumnCell> {
    map.prepare_cell(file.0, &file.1)
}

fn files(counts: &[u32]) -> Result<(MapEntry, Wire, Vec<Wire>)> {
    let map = uid("streaming");
    let root = encode(map, 0, vec![batch(&[&row(1000)], &[[0, 0]])?])?;
    let mut entry = directory(map, &root);
    let mut details = vec![];
    for (i, &count) in counts.iter().enumerate() {
        let id = i as u32 + 1;
        let rows: Vec<_> = (0..count).map(|n| row(id * 100 + n)).collect();
        let links: Vec<_> = (0..count).map(|n| [0, n]).collect();
        let detail = encode(
            map,
            id,
            vec![batch(&rows.iter().collect::<Vec<_>>(), &links)?],
        )?;
        describe(&mut entry, &detail, id, count);
        details.push(detail);
    }
    Ok((entry, root, details))
}

fn boot(cell: ColumnCell, store: &AssetStore) -> Result<World> {
    World::from_column_map(WorldId(1), cell, store, 640, 480, TargetId(1), ViewId(1))
}

fn query(world: &mut World) -> Vec<u32> {
    let mut ids: Vec<_> = world
        .ecs
        .query::<&PersistentId>()
        .iter(&world.ecs)
        .map(|p| p.0)
        .collect();
    ids.sort_unstable();
    ids
}

fn refs(life: &AssetLifecycleManager, uid: AssetUid, kind: ResourceKind) -> u32 {
    life.entry(uid, kind).map_or(0, |e| e.ref_count)
}

#[test]
fn rejects_wrong_world_version_cancelled_reissued_and_duplicate_reads() -> Result<()> {
    let (entry, root, details) = files(&[2])?;
    let detail = &details[0];
    let map = open(&entry)?;
    let store = AssetStore::default();
    let mut world = boot(prepare(&map, &root)?, &store)?;
    let mut life = AssetLifecycleManager::default();
    let id = CellId(1);
    assert!(world.cell_column_request(id).is_none());
    let tick = step_world_streaming(&mut world, &store, &mut life);
    assert_eq!(tick.cells_to_request, [(id, detail.0)]);
    let old = world.cell_column_request(id).unwrap();
    let ready = prepare(&map, detail)?;
    assert!(
        map.prepare_cell(detail.0, &detail.1[..detail.1.len() - 1])
            .is_err()
    );
    assert!(map.prepare_cell(detail.0, &root.1).is_err());
    assert!(!world.queue_columns(DeliverColumns(
        old.clone(),
        prepare(&open(&entry)?, detail)?,
        vec![]
    )));
    let mut other = boot(prepare(&map, &root)?, &store)?;
    step_world_streaming(&mut other, &store, &mut Default::default());
    assert!(!other.queue_columns(DeliverColumns(old.clone(), ready.clone(), vec![])));
    assert!(world.queue_columns(DeliverColumns(old.clone(), ready.clone(), vec![])));
    assert!(!world.queue_columns(DeliverColumns(old.clone(), ready.clone(), vec![])));
    assert!(world.streaming_state_mut().unwrap().force_unload_cell(id));
    let tick = step_world_streaming(&mut world, &store, &mut life);
    assert_eq!(tick.cells_to_cancel, [(id, detail.0)]);
    assert_eq!(refs(&life, detail.0, ResourceKind::Cell), 0);
    assert_eq!(query(&mut world), [1000]);
    assert!(!world.queue_columns(DeliverColumns(old.clone(), ready.clone(), vec![])));
    world.streaming_state_mut().unwrap().clear_force_unload(id);
    let tick = step_world_streaming(&mut world, &store, &mut life);
    assert_eq!(tick.cells_to_request, [(id, detail.0)]);
    assert!(!world.queue_columns(DeliverColumns(old, ready.clone(), vec![])));
    let new = world.cell_column_request(id).unwrap();
    assert!(world.queue_columns(DeliverColumns(new.clone(), ready.clone(), vec![])));
    assert_eq!(query(&mut world), [1000]);
    assert_eq!(
        step_world_streaming(&mut world, &store, &mut life).cells_mounted,
        [id]
    );
    assert!(!world.queue_columns(DeliverColumns(new, ready, vec![])));
    assert_eq!(query(&mut world), [100, 101, 1000]);
    assert_eq!(refs(&life, detail.0, ResourceKind::Cell), 1);
    assert_eq!(
        world
            .streaming_state()
            .unwrap()
            .mount_stats
            .columns
            .reserved_rows,
        2
    );
    assert!(world.streaming_state_mut().unwrap().force_unload_cell(id));
    assert_eq!(
        step_world_streaming(&mut world, &store, &mut life).cells_unmounted,
        [id]
    );
    assert_eq!(refs(&life, detail.0, ResourceKind::Cell), 0);
    assert_eq!(query(&mut world), [1000]);
    Ok(())
}

#[derive(Default, Clone)]
struct Observer(Arc<Mutex<Vec<Vec<u32>>>>);

impl GameplayHost for Observer {
    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
        self.0.lock().unwrap().push(query(ctx.world));
        Ok(())
    }
}

#[test]
fn gameplay_and_standalone_see_the_same_whole_files_and_overrun() -> Result<()> {
    let (entry, root, details) = files(&[2, 2, 7])?;
    let map = open(&entry)?;
    let mut app = Application::default();
    let id = WorldId(1);
    app.mount_column_map(prepare(&map, &root)?, Some(PlayConfig::default()), 640, 480)?;
    let observer = Observer::default();
    app.play_session_mut()
        .unwrap()
        .set_rust_host(Box::new(observer.clone()));
    let store = AssetStore::default();
    let mut solo = boot(prepare(&map, &root)?, &store)?;
    let mut life = AssetLifecycleManager::default();
    let budget = CellMountBudget {
        max_entities_per_frame: 4,
        max_mount_us: 0,
    };
    for w in [&mut solo, app.worlds.get_mut(&id).unwrap()] {
        w.streaming_state_mut().unwrap().mount_budget = budget;
    }
    step_world_streaming(&mut solo, &store, &mut life);
    app.simulate(0.016)?;
    for (i, raw) in details.iter().enumerate().rev() {
        let cell = CellId(i as u32 + 1);
        let ready = prepare(&map, raw)?;
        assert!(solo.queue_columns(DeliverColumns(
            solo.cell_column_request(cell).unwrap(),
            ready.clone(),
            vec![]
        )));
        assert!(app.dispatch(DeliverColumns(
            app.worlds[&id].cell_column_request(cell).unwrap(),
            ready,
            vec![]
        )));
    }
    let mut expected = vec![vec![1000]];
    for (cells, entities, deferred, large) in [(2, 4, 1, 0), (1, 7, 0, 1), (0, 0, 0, 0)] {
        expected.push(query(&mut solo));
        let output = step_world_streaming(&mut solo, &store, &mut life);
        assert_eq!(output.cells_mounted.len(), cells);
        app.simulate(0.016)?;
        let scheduled = app.worlds.get_mut(&id).unwrap();
        assert_eq!(query(scheduled), query(&mut solo));
        for world in [&solo, &*scheduled] {
            let stats = world.streaming_state().unwrap().mount_stats;
            assert_eq!(
                (
                    stats.mounted_cells,
                    stats.mounted_entities,
                    stats.deferred_cells,
                    stats.oversized_cells
                ),
                (cells, entities, deferred, large)
            );
            assert_eq!(stats.columns.batches, cells);
            assert_eq!(stats.columns.reserved_rows, entities);
            assert_eq!(stats.columns.owned_writes, entities);
            assert!(stats.columns.bulk_writes >= cells * 4);
            if large == 1 {
                assert_eq!(stats.elapsed_us, stats.slowest_cell_us);
                assert!(stats.slowest_cell_us > 0);
            }
        }
    }
    assert_eq!(expected[2], [100, 101, 200, 201, 1000]);
    assert_eq!(expected[3].len(), 12);
    assert_eq!(*observer.0.lock().unwrap(), expected);
    Ok(())
}

// Use the actual registered module writers, with tiny file-local tables.
// falx-build depends on the runtime, so it cannot be a runtime dependency.
#[derive(Default)]
struct Tables {
    deps: Vec<(AssetUid, ResourceKind)>,
    data: BTreeMap<&'static str, Vec<Vec<u8>>>,
    input: Option<ResolvedInput>,
}

impl FileWriter for Tables {
    fn dependency(&self, id: AssetUid) -> Result<u32> {
        self.deps
            .iter()
            .position(|(u, _)| *u == id)
            .map(|i| i as u32)
            .ok_or_else(|| Error(format!("missing test dependency {id}")))
    }
    fn intern(&mut self, key: &'static str, row: Vec<u8>) -> Result<u32> {
        let rows = self.data.entry(key).or_default();
        if let Some(i) = rows.iter().position(|r| *r == row) {
            return Ok(i as u32);
        }
        rows.push(row);
        Ok(rows.len() as u32 - 1)
    }
    fn input(&self, _: u32) -> Option<&ResolvedInput> {
        self.input.as_ref()
    }
    fn purpose(&self) -> Purpose {
        Purpose::Play
    }
}

impl Tables {
    fn add<T: FileColumn>(&mut self, batch: &mut Batch<'static>, rows: &[&Record]) -> Result<()> {
        batch
            .columns
            .push(Column::new(T::KEY, T::encode(rows, self)?));
        Ok(())
    }
    fn finish(self, map: AssetUid, local: u32, batches: Vec<Batch<'static>>) -> Result<Wire> {
        let mut shared = Vec::new();
        for (key, rows) in self.data {
            let component = match key {
                "models" | "overrides" => MeshRenderer::KEY,
                "rules" | "groups" => LodSpec::KEY,
                _ => panic!("unexpected table {key}"),
            };
            let data = if key == "groups" {
                rows.concat()
            } else {
                pack_variable(&rows.iter().map(Vec::as_slice).collect::<Vec<_>>())?
            };
            shared.push(SharedBlock {
                component,
                key,
                rows: rows.len() as u32,
                data: data.into(),
            });
        }
        let uid = uid(&format!("{map}-{local}"));
        let raw = CellColumns {
            owner: map,
            uid,
            cell_id: CellId(local),
            name: format!("file {local}"),
            local_offset: Pose::default(),
            batches,
            shared,
            dependencies: self
                .deps
                .into_iter()
                .map(|(uid, kind)| Dependency {
                    uid,
                    kind,
                    digest: sha256(uid.as_bytes()),
                    estimated_bytes: 64,
                })
                .collect(),
        }
        .encode(&scene_registry()?)?;
        Ok((uid, raw))
    }
}

#[test]
fn play_reports_enabled_root_bindings_before_the_first_tick_and_preserves_them_on_failure()
-> Result<()> {
    let mut app = Application::default();
    let world = WorldId(1);
    let scene = uid("play-root");
    for enabled in [None, Some(false), Some(true)] {
        let mut record = row(1);
        let mut rows = batch(&[&record], &[[0, 0]])?;
        let mut tables = Tables::default();
        if let Some(enabled) = enabled {
            let behavior = uid("script");
            record.put(Behaviors {
                bindings: vec![Binding {
                    key: 1,
                    behavior,
                    enabled,
                    overrides: Default::default(),
                }],
            });
            tables.deps.push((behavior, ResourceKind::Behavior));
            tables.add::<Behaviors>(&mut rows, &[&record])?;
        }
        let root = tables.finish(scene, 0, vec![rows])?;
        let map = open(&directory(scene, &root))?;
        app.mount_column_map(prepare(&map, &root)?, Some(PlayConfig::default()), 640, 480)?;
        let w = &app.worlds[&world];
        let e = w.resolve_instance_path(&[1]).unwrap();
        assert_eq!(
            w.ecs.get::<Behaviors>(e).map(|b| b.bindings[0].enabled),
            enabled
        );
        let session = app.play_session().unwrap();
        assert_eq!(session.active_scene_uid, Some(scene));
        assert!(session.errors.is_empty());
        assert_eq!(
            session.has_behaviors(),
            enabled == Some(true),
            "root binding {enabled:?}"
        );
    }

    // A rejected root must leave the pre-tick flag and session intact.
    let instance = app.worlds[&world].instance_id;
    app.play_session_mut().unwrap().set_paused(true);
    let (entry, _, details) = files(&[1])?;
    let invalid = prepare(&open(&entry)?, &details[0])?;
    assert!(
        app.mount_column_map(invalid, Some(PlayConfig::default()), 640, 480)
            .is_err()
    );
    assert_eq!(app.worlds[&world].instance_id, instance);
    let session = app.play_session().unwrap();
    assert_eq!(session.active_scene_uid, Some(scene));
    assert!(session.is_paused());
    assert!(session.has_behaviors());
    Ok(())
}

fn host(purpose: Purpose) -> Result<ColumnCell> {
    let owner = uid("host");
    let scene = uid("nested");
    let mut a = row(1);
    let mut b = row(2);
    let mut anchors = batch(&[&a, &b], &[[0, 0], [0, 1]])?;
    for r in [&mut a, &mut b] {
        r.put(LevelSpec {
            scene,
            data_layers: vec![],
        });
    }
    let mut tables = Tables {
        deps: vec![(scene, ResourceKind::Scene)],
        ..Default::default()
    };
    tables.add::<LevelSpec>(&mut anchors, &[&a, &b])?;
    let root = tables.finish(owner, 0, vec![anchors])?;
    let mut entry = directory(owner, &root);
    entry.purpose = purpose;
    prepare(&open(&entry)?, &root)
}

fn scripted(map: AssetUid, local: u32, x: f32) -> Result<Wire> {
    let mut parent = row(10);
    parent.put(Pose {
        translation: [x, 0., 0.],
        ..Default::default()
    });
    parent.put(DataLayers {
        layers: vec!["night".into()],
    });
    let mut child = row(11);
    child.put(LightSpec::default());
    let mut script = row(12);
    let mut scripts = batch(&[&script], &[[10, 1]])?;
    script.put(Behaviors {
        bindings: vec![Binding {
            key: 1,
            behavior: uid("script"),
            enabled: true,
            overrides: [(
                "target".into(),
                serde_json::json!({"entity":11,"component":Light::KEY}),
            )]
            .into(),
        }],
    });
    let mut t = Tables {
        deps: vec![(uid("script"), ResourceKind::Behavior)],
        ..Default::default()
    };
    t.add::<Behaviors>(&mut scripts, &[&script])?;
    scripts.columns.reverse();
    t.finish(
        map,
        local,
        vec![
            scripts,
            batch(&[&child], &[[10, 0]])?,
            batch(&[&parent], &[[0, 0]])?,
        ],
    )
}

fn night(entry: &mut MapEntry) {
    entry.manifest.data_layers.push(DataLayerDef {
        id: 1,
        name: "night".into(),
        default_active: false,
    });
}

fn edit(
    w: &World,
    map: AssetUid,
    path: &[u32],
    change: u64,
    action: ResidenceAction,
) -> ResidenceEdit {
    ResidenceEdit {
        world: w.id,
        instance: w.instance_id,
        address: EditAddress {
            map,
            path: path.to_vec(),
        },
        change,
        action,
    }
}

fn check_script(w: &World, path: &[u32]) -> Entity {
    let script = w.resolve_instance_path(path).unwrap();
    let binding = &w.ecs.get::<Behaviors>(script).unwrap().bindings[0];
    let target = binding.overrides["target"]["entity"].as_u64().unwrap() as u32;
    let light = w.resolve_file_entity(script, target).unwrap();
    assert!(w.ecs.get::<Light>(light).is_some());
    let mut light_path = path.to_vec();
    *light_path.last_mut().unwrap() = target;
    assert_eq!(w.instance_path(light).unwrap(), light_path);
    assert_eq!(w.resolve_file_entity(light, 12), Some(script));
    light
}

#[test]
fn two_level_placements_remap_scripts_siblings_activity_and_detached_rows() -> Result<()> {
    let mut app = Application::default();
    let id = WorldId(1);
    app.mount_column_map(host(Purpose::Edit)?, None, 640, 480)?;
    app.set_active_world(id)?;
    let scene = uid("nested");
    let root = scripted(scene, 0, 30.)?;
    let mut entry = directory(scene, &root);
    night(&mut entry);
    entry.purpose = Purpose::Edit;
    let map = open(&entry)?;
    let w = app.worlds.get_mut(&id).unwrap();
    w.streaming_state_mut().unwrap().mount_budget.max_mount_us = 0;
    let a = w.resolve_instance_path(&[1]).unwrap();
    let b = w.resolve_instance_path(&[2]).unwrap();
    app.simulate(0.016)?;
    let ticket = app.worlds[&id].level_column_request(a).unwrap();
    let mut wrong = entry.clone();
    wrong.purpose = Purpose::Play;
    assert!(!app.dispatch(DeliverColumns(
        ticket.clone(),
        prepare(&open(&wrong)?, &root)?,
        vec![]
    )));
    assert!(app.dispatch(DeliverColumns(ticket, prepare(&map, &root)?, vec![])));
    app.simulate(0.016)?;
    let w = &app.worlds[&id];
    assert_eq!(w.mounted_cells().count(), 2);
    let mut lights = Vec::new();
    for i in [1, 2] {
        let parent = w.resolve_instance_path(&[i, 10]).unwrap();
        let script = w.resolve_instance_path(&[i, 12]).unwrap();
        let light = check_script(w, &[i, 12]);
        lights.push(light);
        assert_eq!(hierarchy::children(&w.ecs, parent), [light, script]);
        assert_eq!(
            w.ecs
                .get::<WorldTransform>(light)
                .unwrap()
                .model
                .translation
                .x,
            i as f32 + 41.
        );
        assert!(!active(&w.ecs, light));
        assert!(!active(&w.ecs, script));
        assert_eq!(w.ecs.get::<Hierarchy>(script).unwrap().order, 1);
    }
    assert_ne!(lights[0], lights[1]);
    assert_eq!(refs(&app.lifecycle, root.0, ResourceKind::Cell), 2);
    assert_eq!(
        w.streaming_state().unwrap().mount_stats.columns.references,
        6
    );
    let detach = edit(w, scene, &[1, 11], 11, ResidenceAction::Detach);
    assert!(app.dispatch(detach.clone()));
    app.simulate(0.016)?;
    let w = app.worlds.get_mut(&id).unwrap();
    let receipt = w.take_residence_receipts().pop().unwrap();
    assert_eq!(receipt.entity, Some(lights[0]));
    assert_eq!(receipt.origin, Some(root.0));
    assert_eq!(receipt.pending_change, Some(11));
    assert_eq!(check_script(w, &[1, 12]), lights[0]);
    assert!(
        w.streaming_state_mut()
            .unwrap()
            .set_data_layer("night", true)
    );
    w.ecs
        .entity_mut(a)
        .insert(falx_runtime::residency::AssetLoadMode::OnDemand);
    app.simulate(0.016)?;
    let w = app.worlds.get_mut(&id).unwrap();
    assert!(w.resolve_instance_path(&[1, 12]).is_none());
    assert!(hierarchy::parent(&w.ecs, lights[0]).is_none());
    assert_eq!(w.resolve_instance_path(&[1, 11]), Some(lights[0]));
    assert_eq!(check_script(w, &[2, 12]), lights[1]);
    assert!(active(&w.ecs, lights[1]));
    assert_eq!(refs(&app.lifecycle, root.0, ResourceKind::Cell), 1);
    assert!(w.load_level(a));
    app.simulate(0.016)?;
    let w = app.worlds.get_mut(&id).unwrap();
    assert_eq!(check_script(w, &[1, 12]), lights[0]);
    assert_eq!(query(w).iter().filter(|&&n| n == 11).count(), 2);
    assert!(w.ecs.get::<LevelStatus>(b).unwrap().mounted);
    let restore = ResidenceEdit {
        action: ResidenceAction::Restore,
        ..detach
    };
    assert!(app.dispatch(restore));
    app.simulate(0.016)?;
    let w = app.worlds.get_mut(&id).unwrap();
    let receipt = w.take_residence_receipts().pop().unwrap();
    assert_eq!(receipt.error, None);
    assert!(receipt.resident.is_some());
    let parent = w.resolve_instance_path(&[1, 10]).unwrap();
    assert_eq!(hierarchy::children(&w.ecs, parent)[0], lights[0]);
    assert_eq!(check_script(w, &[1, 12]), lights[0]);
    assert_eq!(check_script(w, &[2, 12]), lights[1]);
    Ok(())
}

fn model(size: f32) -> MeshDefinition {
    let mut lod = MeshLodDefaults::from_lod(None);
    lod.lod_range = Some(150.);
    lod.entry_lod = 1;
    lod.thresholds = vec![10., 90.];
    MeshDefinition {
        cluster_rendering: true,
        uid: uid("building"),
        aabb_min: [-size; 3],
        aabb_max: [size; 3],
        levels: ["near", "far"]
            .map(|key| MeshLevel {
                geometry: uid(key),
                ranges: vec!["10".into()],
                exceptions: vec![],
            })
            .into(),
        slots: vec![MaterialSlot {
            id: "10".into(),
            display_name: "wall".into(),
            default_material: None,
        }],
        lod,
    }
}

fn models(scene: AssetUid, version: &str, size: f32, lod_range: Option<f32>) -> Result<Wire> {
    let mut spec = MeshRendererSpec::new(uid("building"));
    spec.set_material("10", None, Some(uid("material")));
    let lod = LodSpec {
        lod_range,
        parent_group: Some(7),
        ..Default::default()
    };
    let mut t = Tables {
        deps: vec![
            (uid("near"), ResourceKind::Mesh),
            (uid("far"), ResourceKind::Mesh),
            (uid("material"), ResourceKind::Material),
        ],
        input: Some(ResolvedInput::from_model(
            ModelTableEntry {
                version: version.into(),
                definition: model(size),
            },
            &spec,
            Some(&lod),
            1.,
        )?),
        ..Default::default()
    };
    let mut rows = [row(20), row(21)];
    let mut group = batch(&[&rows[0], &rows[1]], &[[0, 0], [0, 1]])?;
    for r in &mut rows {
        r.put(spec.clone());
        r.put(lod.clone());
    }
    t.add::<MeshRenderer>(&mut group, &[&rows[0], &rows[1]])?;
    t.add::<LodSpec>(&mut group, &[&rows[0], &rows[1]])?;
    let mut camera = row(22);
    camera.put(CameraSpec::from(
        falx_runtime::fileloader::cooked::CameraData::default(),
    ));
    t.finish(
        scene,
        1,
        vec![
            group,
            batch(&[&camera], &[[20, 0]])?,
            batch(&[&row(23)], &[[22, 0]])?,
        ],
    )
}

fn replacement(revision: &str, version: &str, size: f32) -> Result<(ColumnMap, Wire, Wire)> {
    let scene = uid("nested");
    let root = scripted(scene, 0, size)?;
    let detail = models(scene, version, size, None)?;
    let mut entry = directory(scene, &root);
    describe(&mut entry, &detail, 1, 4);
    night(&mut entry);
    entry.revision = revision.into();
    entry.manifest.groups.push(GroupDesc {
        group_id: 7,
        center: [0.; 3],
        radius: 1.,
        metric: Default::default(),
        enter_threshold: 1.,
        exit_threshold: 2.,
        total_children: 2,
        proxy_cell: None,
        data_layers: vec![],
        parent_group_id: None,
    });
    Ok((open(&entry)?, root, detail))
}

#[test]
fn every_batch_boundary_and_unpublished_rules_rollback_model_and_override_ownership() -> Result<()>
{
    use falx_runtime::{ecs::EcsWorld, scene::components::columns::ScenePlacement};
    let (map, _, detail) = replacement("r1", "v1", 1.)?;
    let store = AssetStore::default();
    let mut world = EcsWorld::new();
    world.init_resource::<MeshDescriptors>();
    world.init_resource::<LodRuleTable>();
    let base = world.entity_count();
    let missing = Default::default();
    let mut placement = ScenePlacement::new(CellId(8), &store);
    placement.groups = Some(&missing);
    let prepared = map
        .entry()
        .prepare_cell_v8(detail.0, &detail.1, &scene_registry()?)?;
    let error = prepared.stage(&mut world, placement).err().unwrap();
    assert!(error.0.contains("missing group 7"));
    assert_eq!(world.entity_count(), base);
    assert_eq!(world.resource::<MeshDescriptors>().len(), 0);
    assert_eq!(world.resource::<MeshDescriptors>().override_count(), 0);
    for stop in 0..=3 {
        let prepared = map
            .entry()
            .prepare_cell_v8(detail.0, &detail.1, &scene_registry()?)?;
        let mut n = 0;
        let result = prepared.stage_with(
            &mut world,
            ScenePlacement::new(CellId(8), &store),
            |_, _, _| {
                if n == stop {
                    return Err(Error("injected batch failure".into()));
                }
                n += 1;
                Ok(())
            },
        );
        if stop == 3 {
            let mut stage = result?;
            assert_eq!(stage.remaps.models, 1);
            assert_eq!(stage.remaps.rules, 1);
            assert_eq!(stage.remaps.overrides, 1);
            assert_eq!(stage.remaps.groups, 1);
            let e = stage.columns.entity(20).unwrap();
            let h = world.get::<MeshRenderer>(e).unwrap().handle();
            assert_eq!(world.resource::<MeshDescriptors>().references(h), 2);
            assert!(world.resource::<LodRuleTable>().receipt(e).is_none());
            stage.unload(&mut world)?;
        } else {
            assert!(result.err().unwrap().0.contains("injected batch failure"));
        }
        assert_eq!(world.entity_count(), base);
        let table = world.resource::<MeshDescriptors>();
        assert_eq!((table.len(), table.override_count()), (0, 0));
    }
    Ok(())
}

#[test]
fn queued_level_rechecks_path_and_cancellation_before_publishing() -> Result<()> {
    use falx_runtime::residency::AssetLoadMode;
    let store = AssetStore::default();
    let mut life = AssetLifecycleManager::default();
    let mut w = boot(host(Purpose::Play)?, &store)?;
    let anchor = w.resolve_instance_path(&[1]).unwrap();
    let other = w.resolve_instance_path(&[2]).unwrap();
    w.ecs.entity_mut(other).insert(AssetLoadMode::OnDemand);
    let (map, root, _) = replacement("r1", "m1", 1.)?;
    let file = prepare(&map, &root)?;
    step_world_streaming(&mut w, &store, &mut life);
    let request = w.level_column_request(anchor).unwrap();
    let read = DeliverColumns(request.clone(), file.clone(), vec![]);
    assert!(w.queue_columns(read));
    // Invalidate the path after delivery without changing the lease or Entity.
    w.ecs.entity_mut(anchor).insert(PersistentId(99));
    step_world_streaming(&mut w, &store, &mut life);
    assert_eq!(w.mounted_cells().count(), 0);
    assert!(w.level_column_request(anchor).is_none());
    assert_eq!(refs(&life, root.0, ResourceKind::Cell), 0);
    w.ecs.entity_mut(anchor).insert(PersistentId(1));
    assert!(w.queue_columns(DeliverColumns(request.clone(), file.clone(), vec![])));
    w.ecs.entity_mut(anchor).insert(AssetLoadMode::OnDemand);
    step_world_streaming(&mut w, &store, &mut life);
    assert_eq!(query(&mut w), [1, 2]);
    assert_eq!(refs(&life, root.0, ResourceKind::Cell), 0);
    assert!(w.load_level(anchor));
    step_world_streaming(&mut w, &store, &mut life);
    assert!(!w.queue_columns(DeliverColumns(request, file.clone(), vec![])));
    let next = w.level_column_request(anchor).unwrap();
    assert!(w.queue_columns(DeliverColumns(next, file, vec![])));
    step_world_streaming(&mut w, &store, &mut life);
    assert_eq!(query(&mut w), [1, 2, 10, 11, 12]);
    assert_eq!(refs(&life, root.0, ResourceKind::Cell), 1);
    Ok(())
}

fn load_two() -> Result<(World, AssetStore, AssetLifecycleManager, Wire, Wire)> {
    let store = AssetStore::default();
    let mut life = AssetLifecycleManager::default();
    let mut w = boot(host(Purpose::Play)?, &store)?;
    w.streaming_state_mut().unwrap().mount_budget.max_mount_us = 0;
    let a = w.resolve_instance_path(&[1]).unwrap();
    let (map, root, detail) = replacement("r1", "m1", 1.)?;
    step_world_streaming(&mut w, &store, &mut life);
    assert!(w.queue_columns(DeliverColumns(
        w.level_column_request(a).unwrap(),
        prepare(&map, &root)?,
        vec![]
    )));
    let output = step_world_streaming(&mut w, &store, &mut life);
    assert_eq!(output.cells_to_request.len(), 2);
    let ready = prepare(&map, &detail)?;
    let ticket = w.cell_column_request(output.cells_to_request[0].0).unwrap();
    assert!(w.queue_columns(DeliverColumns(ticket, ready, vec![])));
    step_world_streaming(&mut w, &store, &mut life);
    step_world_streaming(&mut w, &store, &mut life);
    assert_eq!(w.mounted_cells().count(), 4);
    Ok((w, store, life, root, detail))
}

#[test]
fn replacement_recomputes_resident_preload_distance_before_first_use() -> Result<()> {
    use falx_runtime::residency::AssetLoadMode;
    let store = AssetStore::default();
    let mut life = AssetLifecycleManager::default();
    let mut w = boot(host(Purpose::Play)?, &store)?;
    let anchor = w.resolve_instance_path(&[1]).unwrap();
    let other = w.resolve_instance_path(&[2]).unwrap();
    w.ecs.entity_mut(other).insert(AssetLoadMode::OnDemand);
    w.streaming_state_mut().unwrap().mount_budget.max_mount_us = 0;
    let (base, root, detail) = replacement("initial", "m1", 1.)?;
    let directory_at = |revision: &str, load_range, file: &Wire| {
        let mut entry = base.entry().clone();
        entry.revision = revision.into();
        entry.hashes.insert(file.0, digest(&file.1));
        let desc = &mut entry.manifest.cells[0];
        desc.always_loaded = false;
        desc.is_manual = false;
        desc.bucket_range = 256.; // 32 m preload margin
        desc.load_range = load_range;
        desc.unload_range = 224.;
        open(&entry)
    };
    let camera = w.views[0].main_camera;
    let set_distance = |w: &mut World, distance: f32| {
        // Anchor x = 1, local AABB ends at x = 1.
        w.ecs.get_mut::<Camera>(camera).unwrap().pose.eye = [distance + 2., 0., 0.];
    };
    set_distance(&mut w, 170.);
    step_world_streaming(&mut w, &store, &mut life);
    let initial = directory_at("r1", 192., &detail)?;
    assert!(w.queue_columns(DeliverColumns(
        w.level_column_request(anchor).unwrap(),
        prepare(&initial, &root)?,
        vec![]
    )));
    let out = step_world_streaming(&mut w, &store, &mut life);
    assert_eq!(out.cells_to_request.len(), 1);
    let id = out.cells_to_request[0].0;
    assert!(w.queue_columns(DeliverColumns(
        w.cell_column_request(id).unwrap(),
        prepare(&initial, &detail)?,
        vec![]
    )));
    step_world_streaming(&mut w, &store, &mut life);
    let check = |w: &World, distance, enabled, phase: &str| {
        let b = &w.streaming_state().unwrap().cells[0];
        assert_eq!(b.last_distance, distance, "{phase}");
        let e = w.resolve_instance_path(&[1, 20]).unwrap();
        assert_eq!(w.ecs.get::<CellMembership>(e).unwrap().0, id);
        assert_eq!(
            active(&w.ecs, e),
            enabled,
            "first consumer at {distance} m: {phase}"
        );
        assert_eq!(b.active, enabled, "{phase}");
        assert_eq!(
            w.mounted_cells().find(|c| c.id == id).unwrap().active,
            enabled
        );
    };
    check(&w, 170., false, "first mount");
    let swap = |w: &mut World,
                life: &mut AssetLifecycleManager,
                revision,
                load_range,
                file: &Wire|
     -> Result<()> {
        let map = directory_at(revision, load_range, file)?;
        let old = w.resolve_instance_path(&[1, 20]).unwrap();
        assert!(w.queue_columns(DeliverColumns(
            w.level_column_request(anchor).unwrap(),
            prepare(&map, &root)?,
            vec![prepare(&map, file)?]
        )));
        step_world_streaming(w, &store, life);
        assert!(!w.ecs.contains_entity(old));
        let stats = w.streaming_state().unwrap().mount_stats;
        assert_eq!(
            (
                stats.mounted_cells,
                stats.mounted_entities,
                stats.columns.reserved_rows
            ),
            (2, 7, 7)
        );
        assert_eq!(refs(life, file.0, ResourceKind::Cell), 1);
        Ok(())
    };

    // New column range 156 wins over 180 - 32. The old threshold was 160.
    let changed = models(uid("nested"), "m1", 1., Some(156.))?;
    swap(&mut w, &mut life, "r2", 180., &changed)?;
    check(&w, 170., false, "replaced in preload band");
    for (distance, enabled) in [(158., false), (156., true)] {
        set_distance(&mut w, distance);
        step_world_streaming(&mut w, &store, &mut life);
        check(&w, distance, enabled, "column range");
    }

    // An active old file must not bypass the new file's first distance check.
    set_distance(&mut w, 170.);
    swap(&mut w, &mut life, "r3", 192., &detail)?;
    check(&w, 170., false, "previous file was active");
    set_distance(&mut w, 160.);
    step_world_streaming(&mut w, &store, &mut life);
    check(&w, 160., true, "directory range exceeds model range");

    set_distance(&mut w, 170.);
    swap(&mut w, &mut life, "r4", 180., &changed)?;
    check(&w, 170., false, "before manual pin");
    assert!(w.streaming_state_mut().unwrap().pin_cell(id));
    step_world_streaming(&mut w, &store, &mut life);
    check(&w, 170., true, "manual pin");
    swap(&mut w, &mut life, "r5", 192., &detail)?;
    check(&w, 170., true, "manual pin across replacement");
    assert_eq!(
        w.streaming_state().unwrap().cells[0].status,
        CellStatus::Pinned
    );
    Ok(())
}

#[test]
fn replacement_keeps_both_views_and_receipts_until_all_resident_cells_succeed() -> Result<()> {
    let (mut w, store, mut life, root, detail) = load_two()?;
    let a = w.resolve_instance_path(&[1]).unwrap();
    let ticket = w.level_column_request(a).unwrap();
    let actor = w.resolve_instance_path(&[1, 20]).unwrap();
    let old = w.ecs.get::<MeshRenderer>(actor).unwrap().handle();
    let receipt = w.ecs.resource::<LodRuleTable>().receipt(actor).unwrap();
    let members: Vec<_> = w.mounted_cells().map(|c| (c.id, c.instance)).collect();
    let children = hierarchy::children(&w.ecs, a).to_vec();
    let count = w.ecs.entity_count();
    let views = w.views[0].cameras.clone();
    assert_eq!(views.len(), 3);
    let progress = streaming::demand::scene_progress(&w.ecs, &life);
    let holds = |life: &AssetLifecycleManager| {
        life.entries()
            .filter(|e| e.ref_count != 0)
            .map(|e| (e.uid, e.ref_count))
            .collect::<BTreeMap<_, _>>()
    };
    let held = holds(&life);
    life.drain_actions();
    let (bad, next, invalid) = replacement("r2", "m1", 2.)?;
    let (good, valid_root, valid_detail) = replacement("r2", "m2", 2.)?;
    assert!(!w.queue_columns(DeliverColumns(
        ticket.clone(),
        prepare(&bad, &next)?,
        vec![prepare(&good, &valid_detail)?]
    )));
    for (siblings, message) in [
        (vec![], "missing resident"),
        (vec![prepare(&bad, &invalid)?], "conflicting Mesh"),
    ] {
        assert!(w.queue_columns(DeliverColumns(
            ticket.clone(),
            prepare(&bad, &next)?,
            siblings
        )));
        step_world_streaming(&mut w, &store, &mut life);
        let status = w.ecs.get::<LevelStatus>(a).unwrap();
        assert!(
            status.mounted
                && status
                    .failure
                    .as_deref()
                    .is_some_and(|s| s.contains(message)),
            "{status:?}"
        );
        assert_eq!(w.ecs.entity_count(), count);
        assert_eq!(
            w.mounted_cells()
                .map(|c| (c.id, c.instance))
                .collect::<Vec<_>>(),
            members
        );
        assert_eq!(hierarchy::children(&w.ecs, a), children);
        assert_eq!(w.views[0].cameras, views);
        assert_eq!(w.ecs.resource::<MeshDescriptors>().references(old), 4);
        assert_eq!(w.ecs.resource::<MeshDescriptors>().override_count(), 1);
        let table = w.ecs.resource::<LodRuleTable>();
        assert!(table.accepts(receipt));
        assert_eq!(table.references(receipt.index), 4);
        assert!(table.errors().is_empty());
        assert_eq!(holds(&life), held);
        assert!(life.drain_actions().is_empty());
        assert_eq!(streaming::demand::scene_progress(&w.ecs, &life), progress);
        assert_eq!(w.streaming_state().unwrap().mount_stats.mounted_cells, 0);
        assert_eq!(w.group_residency().unwrap().states.len(), 2);
    }
    // Four files in one swap. Only the two 4-row details are oversized.
    w.streaming_state_mut()
        .unwrap()
        .mount_budget
        .max_entities_per_frame = 3;
    assert!(w.queue_columns(DeliverColumns(
        ticket.clone(),
        prepare(&good, &valid_root)?,
        vec![prepare(&good, &valid_detail)?]
    )));
    step_world_streaming(&mut w, &store, &mut life);
    assert!(!w.queue_columns(DeliverColumns(ticket, prepare(&bad, &next)?, vec![])));
    assert_eq!(w.mounted_cells().count(), 4);
    assert_eq!(w.streaming_state().unwrap().mount_stats.mounted_cells, 4);
    assert_eq!(w.streaming_state().unwrap().mount_stats.oversized_cells, 2);
    assert_eq!(w.views[0].cameras.len(), 3);
    assert!(views[1..].iter().all(|&e| !w.ecs.contains_entity(e)));
    assert!(!w.ecs.resource::<LodRuleTable>().accepts(receipt));
    assert_eq!(w.ecs.resource::<MeshDescriptors>().references(old), 0);
    let next = w.resolve_instance_path(&[1, 20]).unwrap();
    let h = w.ecs.get::<MeshRenderer>(next).unwrap().handle();
    assert_eq!(w.ecs.resource::<MeshDescriptors>().references(h), 4);
    assert_eq!(w.ecs.resource::<MeshDescriptors>().get(h), Some(&model(2.)));
    assert_eq!(refs(&life, root.0, ResourceKind::Cell), 2);
    assert_eq!(refs(&life, detail.0, ResourceKind::Cell), 2);
    w.ecs
        .entity_mut(a)
        .insert(falx_runtime::residency::AssetLoadMode::OnDemand);
    step_world_streaming(&mut w, &store, &mut life);
    assert_eq!(w.ecs.resource::<MeshDescriptors>().references(h), 2);
    assert_eq!(refs(&life, detail.0, ResourceKind::Cell), 1);
    let b = w.resolve_instance_path(&[2]).unwrap();
    w.ecs
        .entity_mut(b)
        .insert(falx_runtime::residency::AssetLoadMode::OnDemand);
    step_world_streaming(&mut w, &store, &mut life);
    assert_eq!(w.ecs.resource::<MeshDescriptors>().references(h), 0);
    assert_eq!(w.ecs.resource::<MeshDescriptors>().override_count(), 0);
    assert_eq!(refs(&life, root.0, ResourceKind::Cell), 0);
    assert_eq!(refs(&life, detail.0, ResourceKind::Cell), 0);
    assert!(w.group_residency().unwrap().states.is_empty());
    assert_eq!(w.views[0].cameras.len(), 1);
    Ok(())
}

#[test]
fn cross_cell_move_survives_unload_and_deleted_child_restores_in_place() -> Result<()> {
    let (mut entry, root, mut details) = files(&[3, 1])?;
    entry.purpose = Purpose::Edit;
    night(&mut entry);
    let map = entry.manifest.world_uid;
    details[0] = scripted(map, 1, 30.)?;
    entry.hashes.insert(details[0].0, digest(&details[0].1));
    let reader = open(&entry)?;
    let mut app = Application::default();
    let world = WorldId(1);
    app.mount_column_map(prepare(&reader, &root)?, None, 640, 480)?;
    app.set_active_world(world)?;
    app.worlds
        .get_mut(&world)
        .unwrap()
        .streaming_state_mut()
        .unwrap()
        .mount_budget
        .max_mount_us = 0;
    app.simulate(0.016)?;
    for (i, raw) in details.iter().enumerate() {
        let ticket = app.worlds[&world]
            .cell_column_request(CellId(1 + i as u32))
            .unwrap();
        assert!(app.dispatch(DeliverColumns(ticket, prepare(&reader, raw)?, vec![])));
    }
    app.simulate(0.016)?;
    let w = &app.worlds[&world];
    let parent = w.resolve_instance_path(&[10]).unwrap();
    let original = check_script(w, &[12]);
    let delete = edit(w, map, &[11], 1, ResidenceAction::Delete);
    assert!(app.dispatch(delete.clone()));
    app.simulate(0.016)?;
    let w = app.worlds.get_mut(&world).unwrap();
    assert_eq!(w.take_residence_receipts()[0].pending_change, Some(1));
    assert!(!w.ecs.contains_entity(original));
    assert_eq!(w.resolve_file_entity(parent, 11), None);
    assert!(app.dispatch(ResidenceEdit {
        action: ResidenceAction::Restore,
        ..delete
    }));
    app.simulate(0.016)?;
    let w = app.worlds.get_mut(&world).unwrap();
    let receipt = w.take_residence_receipts().pop().unwrap();
    assert_eq!(receipt.error, None);
    let light = check_script(w, &[12]);
    assert_ne!(light, original);
    assert_eq!(hierarchy::children(&w.ecs, parent)[0], light);
    let detach = edit(w, map, &[10], 2, ResidenceAction::Detach);
    assert!(app.dispatch(detach.clone()));
    app.simulate(0.016)?;
    let w = app.worlds.get_mut(&world).unwrap();
    assert_eq!(w.take_residence_receipts()[0].entity, Some(parent));
    assert!(
        w.streaming_state_mut()
            .unwrap()
            .force_unload_cell(CellId(1))
    );
    app.simulate(0.016)?;
    assert_eq!(check_script(&app.worlds[&world], &[12]), light);
    let saved = ResidenceEdit {
        action: ResidenceAction::Saved {
            cell: Some(details[1].0),
        },
        ..detach
    };
    assert!(!app.dispatch(ResidenceEdit {
        change: 1,
        ..saved.clone()
    }));
    assert!(app.dispatch(saved.clone()));
    app.simulate(0.016)?;
    let w = app.worlds.get_mut(&world).unwrap();
    let receipt = w.take_residence_receipts().pop().unwrap();
    assert_eq!(receipt.error, None);
    assert_eq!(receipt.resident, Some(CellId(2)));
    assert_eq!(w.pending_residence_change(&saved.address), None);
    assert!(
        w.streaming_state_mut()
            .unwrap()
            .clear_force_unload(CellId(1))
    );
    app.simulate(0.016)?;
    let w = app.worlds.get_mut(&world).unwrap();
    assert_eq!(
        w.streaming_state().unwrap().cell_status(CellId(1)),
        Some(CellStatus::Mounted)
    );
    assert_eq!(query(w), [10, 11, 12, 200, 1000]);
    assert_eq!(check_script(w, &[12]), light);
    assert_eq!(
        w.ecs.get::<CellMembership>(light),
        Some(&CellMembership(CellId(2)))
    );
    assert_eq!(hierarchy::parent(&w.ecs, light), Some(parent));
    assert_eq!(w.entity_for_source_id(CellId(1), 10), None);
    assert_eq!(w.entity_for_source_id(CellId(2), 10), Some(parent));
    Ok(())
}

#[test]
fn rule_conflict_after_staging_rolls_back_every_placement_and_allows_retry() -> Result<()> {
    let (mut w, store, mut life, _, _) = load_two()?;
    let anchor = w.resolve_instance_path(&[1]).unwrap();
    let actor = w.resolve_instance_path(&[1, 20]).unwrap();
    let handle = w.ecs.get::<MeshRenderer>(actor).unwrap().handle();
    let source = handle.rule_source();
    let table = w.ecs.resource::<LodRuleTable>();
    let original = table
        .get(table.receipt(actor).unwrap().index)
        .unwrap()
        .clone();
    let changed = LodRule::new(Default::default(), 1, 0.1, 0.2, &[30., 140.]).unwrap();
    w.ecs
        .resource_mut::<LodRuleTable>()
        .queue(RuleEdit::SetDefault {
            source,
            rule: changed,
        });
    step_world_streaming(&mut w, &store, &mut life);
    let receipt = w.ecs.resource::<LodRuleTable>().receipt(actor).unwrap();
    let count = w.ecs.entity_count();
    let (reader, root, detail) = replacement("r2", "m1", 1.)?;
    let replace = |w: &World| -> Result<DeliverColumns> {
        Ok(DeliverColumns(
            w.level_column_request(anchor).unwrap(),
            prepare(&reader, &root)?,
            vec![prepare(&reader, &detail)?],
        ))
    };
    life.drain_actions();
    assert!(w.queue_columns(replace(&w)?));
    step_world_streaming(&mut w, &store, &mut life);
    let status = w.ecs.get::<LevelStatus>(anchor).unwrap();
    assert!(
        status
            .failure
            .as_deref()
            .is_some_and(|e| e.contains("conflicting default")),
        "{status:?}"
    );
    assert_eq!(w.ecs.entity_count(), count);
    assert_eq!(w.ecs.resource::<MeshDescriptors>().references(handle), 4);
    assert_eq!(w.ecs.resource::<MeshDescriptors>().override_count(), 1);
    assert!(w.ecs.resource::<LodRuleTable>().accepts(receipt));
    assert!(w.ecs.resource::<LodRuleTable>().errors().is_empty());
    assert!(life.drain_actions().is_empty());
    w.ecs
        .resource_mut::<LodRuleTable>()
        .queue(RuleEdit::SetDefault {
            source,
            rule: original,
        });
    step_world_streaming(&mut w, &store, &mut life);
    assert!(w.queue_columns(replace(&w)?));
    step_world_streaming(&mut w, &store, &mut life);
    assert_eq!(w.ecs.get::<LevelStatus>(anchor).unwrap().failure, None);
    assert!(!w.ecs.contains_entity(actor));
    assert_eq!(w.ecs.resource::<MeshDescriptors>().references(handle), 4);
    assert!(w.ecs.resource::<LodRuleTable>().errors().is_empty());
    Ok(())
}

#[test]
fn gameplay_failure_preserves_view_and_loading_ticket_then_retries_and_evicts() -> Result<()> {
    let owner = uid("resident");
    let root = encode(owner, 0, vec![batch(&[&row(1)], &[[0, 0]])?])?;
    let detail = models(owner, "m1", 1., None)?;
    let mut entry = directory(owner, &root);
    describe(&mut entry, &detail, 1, 4);
    entry.manifest.groups = replacement("r1", "m1", 1.)?
        .0
        .entry()
        .manifest
        .groups
        .clone();
    let file = open(&entry)?;
    let mut app = Application::default();
    let world = WorldId(1);
    app.mount_column_map(
        prepare(&file, &root)?,
        Some(PlayConfig::default()),
        640,
        480,
    )?;
    let observer = Observer::default();
    app.play_session_mut()
        .unwrap()
        .set_rust_host(Box::new(observer.clone()));
    let w = app.worlds.get_mut(&world).unwrap();
    let camera = w.views[0].main_camera;
    let instance = w.instance_id;
    let version = u64::from_le_bytes(sha256(b"m1")[..8].try_into().unwrap());
    let collision = w.ecs.get_resource_or_init::<MeshDescriptors>().remap(
        "earlier placement",
        "pc",
        [(version, model(9.))],
    )?;
    app.simulate(0.016)?;
    let id = CellId(1);
    let ticket = app.worlds[&world].cell_column_request(id).unwrap();
    let ready = prepare(&file, &detail)?;
    assert!(app.dispatch(DeliverColumns(ticket, ready.clone(), vec![])));
    app.drain_lifecycle_actions();
    let leases = app.lifecycle.stats().active_leases;
    for _ in 0..2 {
        app.simulate(0.016)?;
        let w = app.worlds.get_mut(&world).unwrap();
        let state = w.streaming_state().unwrap();
        assert_eq!(state.cells[0].status, CellStatus::Loading);
        assert!(
            state.cells[0]
                .failure
                .as_deref()
                .unwrap()
                .contains("conflicting Mesh")
        );
        assert_eq!(state.mount_stats.columns.reserved_rows, 0);
        assert_eq!(w.views[0].cameras, [camera]);
        assert_eq!(w.ecs.resource::<MeshDescriptors>().len(), 1);
        assert_eq!(query(w), [1]);
        assert_eq!(app.lifecycle.stats().active_leases, leases);
        assert_eq!(refs(&app.lifecycle, detail.0, ResourceKind::Cell), 1);
        assert!(app.drain_lifecycle_actions().is_empty());
    }
    // A non-root file cannot replace either the World or Play session.
    assert!(
        app.mount_column_map(ready, Some(PlayConfig::default()), 640, 480)
            .is_err()
    );
    let w = app.worlds.get_mut(&world).unwrap();
    assert_eq!(w.instance_id, instance);
    w.ecs.resource_mut::<MeshDescriptors>().release(collision)?;
    app.simulate(0.016)?;
    let w = app.worlds.get_mut(&world).unwrap();
    assert_eq!(w.views[0].cameras.len(), 2);
    assert_eq!(w.streaming_state().unwrap().cells[0].failure, None);
    assert_eq!(query(w), [1, 20, 21, 22, 23]);
    assert!(w.streaming_state_mut().unwrap().force_unload_cell(id));
    app.simulate(0.016)?;
    assert_eq!(
        *observer.0.lock().unwrap(),
        vec![vec![1], vec![1], vec![1], vec![1], vec![1, 20, 21, 22, 23]]
    );
    assert_eq!(app.worlds[&world].views[0].cameras, [camera]);
    assert_eq!(refs(&app.lifecycle, detail.0, ResourceKind::Cell), 0);
    assert!(
        app.reclaim_unused_now()
            .contains(&(detail.0, ResourceKind::Cell))
    );
    app.worlds
        .get_mut(&world)
        .unwrap()
        .streaming_state_mut()
        .unwrap()
        .clear_force_unload(id);
    app.simulate(0.016)?;
    let w = &app.worlds[&world];
    let ticket = w
        .cell_column_request(id)
        .expect("evicted file must be read again");
    assert_eq!(w.views[0].cameras, [camera]);
    assert!(app.dispatch(DeliverColumns(ticket, prepare(&file, &detail)?, vec![])));
    app.simulate(0.016)?;
    assert!(
        app.lifecycle
            .is_cpu_or_gpu_ready(detail.0, ResourceKind::Cell)
    );
    assert_eq!(refs(&app.lifecycle, detail.0, ResourceKind::Cell), 1);
    assert_eq!(
        query(app.worlds.get_mut(&world).unwrap()),
        [1, 20, 21, 22, 23]
    );
    Ok(())
}

#[test]
fn root_batch_counters_report_whole_columns_and_one_shared_model_for_256_rows() -> Result<()> {
    let scene = uid("large");
    let mut single = model(1.);
    single.levels.truncate(1);
    single.lod = MeshLodDefaults::from_lod(None);
    let spec = MeshRendererSpec::new(single.uid);
    let mut tables = Tables {
        deps: vec![(uid("near"), ResourceKind::Mesh)],
        input: Some(ResolvedInput::from_model(
            ModelTableEntry {
                version: "fixed".into(),
                definition: single,
            },
            &spec,
            None,
            1.,
        )?),
        ..Default::default()
    };
    let mut records: Vec<_> = (1..=256).map(row).collect();
    let links: Vec<_> = (0..256).map(|n| [0, n]).collect();
    for r in &mut records[192..240] {
        r.put(LightSpec::default());
    }
    let mut poles = batch(&records[..192].iter().collect::<Vec<_>>(), &links[..192])?;
    for r in &mut records[..192] {
        r.put(spec.clone());
    }
    tables.add::<MeshRenderer>(&mut poles, &records[..192].iter().collect::<Vec<_>>())?;
    let root = tables.finish(
        scene,
        0,
        vec![
            poles,
            batch(
                &records[192..240].iter().collect::<Vec<_>>(),
                &links[192..240],
            )?,
            batch(&records[240..].iter().collect::<Vec<_>>(), &links[240..])?,
        ],
    )?;
    let file = open(&directory(scene, &root))?;
    let mut w = boot(prepare(&file, &root)?, &AssetStore::default())?;
    let stats = w.streaming_state().unwrap().mount_stats.columns;
    println!("column commits: {stats:?}");
    assert_eq!(
        (
            stats.batches,
            stats.reserved_rows,
            stats.layouts,
            stats.models
        ),
        (3, 256, 3, 1)
    );
    assert_eq!((stats.rules, stats.rule_users, stats.overrides), (0, 0, 0));
    assert_eq!((stats.bulk_writes, stats.markers), (17, 3));
    assert!(stats.table_growth >= 256);
    assert_eq!(stats.owned_writes, 256);
    let e = w.resolve_instance_path(&[1]).unwrap();
    let h = w.ecs.get::<MeshRenderer>(e).unwrap().handle();
    assert_eq!(w.ecs.resource::<MeshDescriptors>().references(h), 192);
    assert_eq!(w.ecs.query::<&MeshRenderer>().iter(&w.ecs).count(), 192);
    assert_eq!(w.ecs.query::<&Light>().iter(&w.ecs).count(), 48);
    assert_eq!(w.ecs.query::<&streaming::Lod>().iter(&w.ecs).count(), 0);
    assert_eq!(w.ecs.query::<&StreamingActivity>().iter(&w.ecs).count(), 0);
    Ok(())
}
