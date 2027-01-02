use super::*;
use crate::ecs::EcsWorldExt;
use crate::{
    fileloader::{
        cooked::{
            CellAsset, CellDesc, CellId, SceneAsset, SpatialAxes, StreamingBucketConfig,
            WorldManifest,
        },
        ecs_asset::Record,
        uid::{AssetUid, ResourceKind},
    },
    foundation::{TargetId, ViewId, WorldId},
    residency::AssetLoadMode,
    scene::{
        Camera, WorldTransform,
        components::{DisplayName, Hierarchy, LevelSpec, LoadModeSpec, LodSpec, Pose, Visible},
    },
};
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn v8_level_from_mount_keeps_local_tables_and_placement() {
    use crate::{
        fileloader::{
            cooked::MaterialSlot,
            mount::{CookedAssetSource, MultiMountLoader, PakMount, PakV3Input, PakV3Writer},
            world_format::cell_codec::*,
        },
        filesystem::{LocalFileSystem, ready},
        scene::{
            MeshDescriptors, MeshRenderer,
            components::{MeshDefinition, MeshLevel, MeshLodDefaults, MeshRendererSpec},
        },
    };
    let (mut world, store, mut life) = fixture(AssetLoadMode::Auto);
    let map = uid("outpost");
    let mut child = cell(1, 3., 2, 10);
    child.local_offset.translation = [4., 0., 0.];
    child.entities[1].put(Hierarchy {
        parent: Some(10),
        order: 0,
    });
    let renderer: MeshRendererSpec =
        serde_json::from_value(serde_json::json!({"mesh":uid("building")})).unwrap();
    child.entities[0].put(renderer.clone());
    let lod = LodSpec {
        lod_range: Some(100.),
        parent_group: Some(7),
        bounds_override: Some(([3., 0., 0.], 1.)),
        ..Default::default()
    };
    child.entities[0].put(lod.clone());
    let input = ResolvedInput::from_model(
        ModelTableEntry {
            version: "v1".into(),
            definition: MeshDefinition {
                cluster_rendering: true,
                uid: renderer.mesh,
                aabb_min: [-1.; 3],
                aabb_max: [1.; 3],
                slots: vec![MaterialSlot {
                    id: "10".into(),
                    display_name: "wall".into(),
                    default_material: None,
                }],
                levels: vec![MeshLevel {
                    geometry: uid("geometry"),
                    ranges: vec!["10".into()],
                    exceptions: vec![],
                }],
                lod: MeshLodDefaults::from_lod(None),
            },
        },
        &renderer,
        Some(&lod),
        1.,
    )
    .unwrap();
    let mut conflict = input.model.as_ref().unwrap().definition.clone();
    let mut entries = Vec::new();
    let mut entry = MapEntry {
        manifest: WorldManifest {
            world_uid: map,
            name: "outpost".into(),
            lighting_path: Default::default(),
            post_process: Default::default(),
            spatial_axes: SpatialAxes::Xz,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![],
            persistent_cell: uid("cell-0"),
            cells: vec![CellDesc {
                bucket_range: 128.,
                load_range: 124.,
                unload_range: 148.,
                ..desc(1, 0., 2)
            }],
            groups: vec![test_group()],
        },
        revision: "r1".into(),
        platform: "pc".into(),
        purpose: Purpose::Edit,
        hierarchy_uid: uid("tree"),
        hashes: [(uid("tree"), digest(b"tree"))].into(),
    };
    for (file, inputs) in [
        (cell(0, 0., 1, 1), Default::default()),
        (child, [(10, input)].into()),
    ] {
        let id = uid(&file.name);
        let bytes = crate::fileloader::world_format::columns::fixture::encode(
            map,
            id,
            &file,
            &inputs,
            entry.purpose,
        )
        .unwrap();
        entry.hashes.insert(id, digest(&bytes));
        entries.push(PakV3Input {
            uid: id,
            kind: ResourceKind::Cell,
            payload: bytes,
            dependencies: vec![],
        });
    }
    let key = uid("manifest");
    entries.push(PakV3Input {
        uid: key,
        kind: ResourceKind::WorldManifest,
        payload: entry.encode().unwrap(),
        dependencies: vec![],
    });
    let dir = std::env::var_os("FALX_TEST_VERIFICATION_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/verification")
        })
        .join("ecs-v2-d-world");
    std::fs::create_dir_all(&dir).unwrap();
    let path = format!("map-{}.fpak", std::process::id());
    let package = PakV3Writer::write(1, &[], &entries).unwrap();
    std::fs::write(dir.join(&path), package).unwrap();
    let mount = ready(PakMount::open(
        LocalFileSystem::new(&dir).unwrap(),
        &path,
        1,
    ))
    .unwrap();
    let mut loader = MultiMountLoader::default();
    loader.mount(1, Box::new(mount));
    let file = ready(loader.load_map(key)).unwrap();
    let root = ready(loader.load_map_cell(&file, uid("cell-0"))).unwrap();
    let detail = ready(loader.load_map_cell(&file, uid("cell-1"))).unwrap();
    let old = ready(loader.load_map(key)).unwrap();
    assert!(file.prepare_cell(uid("cell-0"), &[0; 4]).is_err());
    let id = world.id;
    let stale = ready(loader.load_map_cell(&old, uid("cell-1"))).unwrap();
    // Both the general asset loader and the typed reader feed the same transaction.
    let generic = crate::scene::AssetStore::default();
    for file_uid in [key, uid("cell-0"), uid("cell-1")] {
        generic.upsert_cooked_owned(file_uid, ready(loader.load_cooked(file_uid)).unwrap());
    }
    let (_, manifest) = generic.world_manifest_by_uid(key).unwrap();
    let base = generic
        .map_cell(&manifest, manifest.persistent_cell)
        .unwrap()
        .unwrap();
    let mut ordinary =
        World::from_column_map(id, base, &generic, 640, 480, TargetId(1), ViewId(1)).unwrap();
    camera(&mut ordinary, 0.);
    step_world_streaming(&mut ordinary, &generic, &mut Default::default());
    let tower = ordinary.resolve_instance_path(&[10]).unwrap();
    assert_eq!(ordinary.ecs.get::<LodSpec>(tower), Some(&lod));
    assert!(
        ordinary.ecs.get::<MeshRenderer>(tower).is_some(),
        "generic Cell load discarded the shared model table"
    );
    store.register_world_manifest(map, key);
    for file_uid in [key, uid("cell-0"), uid("cell-1")] {
        store.upsert_cooked_owned(file_uid, ready(loader.load_cooked(file_uid)).unwrap());
    }
    world
        .streaming_state_mut()
        .unwrap()
        .mount_budget
        .max_mount_us = 0;
    drop(loader);
    std::fs::remove_file(dir.join(path)).unwrap();
    let _ = std::fs::remove_dir(dir);
    let mut boot =
        World::from_column_map(id, root, &store, 640, 480, TargetId(1), ViewId(1)).unwrap();
    boot.streaming_state_mut()
        .unwrap()
        .mount_budget
        .max_mount_us = 0;
    conflict.aabb_max = [2.; 3];
    let version = u64::from_le_bytes(
        crate::foundation::binary::sha256(b"v1")[..8]
            .try_into()
            .unwrap(),
    );
    let held = boot
        .ecs
        .get_resource_or_init::<MeshDescriptors>()
        .remap("old", "pc", [(version, conflict)])
        .unwrap();
    camera(&mut boot, 0.);
    step_world_streaming(&mut boot, &AssetStore::default(), &mut life);
    let request = boot.cell_column_request(CellId(1)).unwrap();
    assert!(!boot.queue_columns(DeliverColumns(request.clone(), stale, vec![])));
    assert!(boot.queue_columns(DeliverColumns(request, detail, vec![])));
    let dynamic = boot.ecs.spawn(CellMembership(CellId(1))).id();
    let rows = |world: &mut World| {
        world
            .ecs
            .query::<&crate::fileloader::ecs_asset::PersistentId>()
            .iter(&world.ecs)
            .count()
    };
    let count = rows(&mut boot);
    step_world_streaming(&mut boot, &store, &mut life);
    assert!(
        boot.streaming_state().unwrap().cells[0]
            .failure
            .as_ref()
            .unwrap()
            .contains("conflicting Mesh")
    );
    assert_eq!(rows(&mut boot), count);
    assert!(boot.ecs.contains_entity(dynamic));
    assert!(boot.resolve_instance_path(&[10]).is_none());
    boot.ecs
        .resource_mut::<MeshDescriptors>()
        .release(held)
        .unwrap();
    step_world_streaming(&mut boot, &store, &mut life);
    let obj = boot.resolve_instance_path(&[10]).unwrap();
    assert!(boot.ecs.get::<MeshRenderer>(obj).is_some());
    // The same decoded rows are used after a real departure and remount.
    let selected = boot.entity_handle(obj).unwrap();
    let h = boot.ecs.get::<MeshRenderer>(obj).unwrap().handle();
    let mut edit = crate::application::Application::default();
    edit.load_scene_asset(&SceneAsset::default(), 640, 480)
        .unwrap();
    edit.assets = store.clone();
    edit.lifecycle = std::mem::take(&mut life);
    let command = edit_residency::ResidenceEdit {
        world: id,
        instance: boot.instance_id,
        address: edit_residency::EditAddress {
            map,
            path: vec![10],
        },
        change: 1,
        action: edit_residency::ResidenceAction::Detach,
    };
    camera(&mut boot, 500.);
    edit.worlds.insert(id, boot);
    assert!(edit.dispatch(command.clone()));
    edit.simulate(0.016).unwrap();
    let boot = edit.worlds.get_mut(&id).unwrap();
    assert_eq!(boot.resolve_entity(selected), Some(obj));
    assert_eq!(boot.ecs.resource::<MeshDescriptors>().references(h), 1);
    assert!(boot.mounted_cells().next().is_none());
    camera(boot, 0.);
    edit.simulate(0.016).unwrap();
    let boot = &edit.worlds[&id];
    assert!(
        boot.mounted_cells()
            .all(|c| c.source_id_to_entity.is_empty())
    );
    assert_eq!(boot.ecs.resource::<MeshDescriptors>().references(h), 1);
    assert!(edit.dispatch(edit_residency::ResidenceEdit {
        action: edit_residency::ResidenceAction::Restore,
        ..command
    }));
    edit.simulate(0.016).unwrap();
    let boot = edit.worlds.get_mut(&id).unwrap();
    assert_eq!(boot.entity_for_source_id(CellId(1), 10), Some(obj));
    assert_eq!(boot.ecs.get::<MeshRenderer>(obj).unwrap().handle(), h);
    boot.release_all_leases(&mut edit.lifecycle);
    let west = world.source_id_to_entity[&2];
    camera(&mut world, 269.);
    step_world_streaming(&mut world, &store, &mut life);
    assert_eq!(world.active_cells().count(), 0);
    camera(&mut world, 382.);
    step_world_streaming(&mut world, &store, &mut life);
    let warm = world.resolve_instance_path(&[1, 10]).unwrap();
    assert!(!demand::active(&world.ecs, warm));
    assert!(
        !world
            .active_cells()
            .any(|c| c.source_id_to_entity.contains_key(&10))
    );
    assert!(world.pin_level(west));
    camera(&mut world, 500.);
    step_world_streaming(&mut world, &store, &mut life);
    let a = world.resolve_instance_path(&[1, 10]).unwrap();
    assert_eq!(a, warm);
    assert!(demand::active(&world.ecs, a));
    let b = world.resolve_instance_path(&[2, 10]).unwrap();
    for (obj, x) in [(a, 507.), (b, -493.)] {
        let renderer = world.ecs.get::<MeshRenderer>(obj).unwrap();
        let node = world.ecs.get::<WorldBounds>(obj).unwrap();
        assert_eq!(node.center.x, x);
        assert_eq!(world.ecs.get::<Lod>(obj).unwrap().max_range(), 100.);
        let table = world.ecs.resource::<MeshDescriptors>();
        assert_eq!(table.key(renderer.handle()).unwrap().uid, uid("building"));
        assert_eq!(
            table.resolve(renderer, 0, &[]).unwrap().geometry,
            uid("geometry")
        );
        let child = world.resolve_file_entity(obj, 11).unwrap();
        assert_eq!(
            world
                .ecs
                .get::<WorldTransform>(child)
                .unwrap()
                .model
                .translation
                .x,
            x + 3.
        );
    }
    assert_ne!(
        world.ecs.get::<HlodMember>(a).unwrap().0,
        world.ecs.get::<HlodMember>(b).unwrap().0
    );
    let handle = world.ecs.get::<MeshRenderer>(a).unwrap().handle();
    assert_eq!(
        world.ecs.resource::<MeshDescriptors>().references(handle),
        2
    );
    camera(&mut world, 2000.);
    step_world_streaming(&mut world, &store, &mut life);
    assert_eq!(
        world.ecs.resource::<MeshDescriptors>().references(handle),
        1
    );
    assert!(world.unpin_level(west));
    step_world_streaming(&mut world, &store, &mut life);
    assert_eq!(
        world.ecs.resource::<MeshDescriptors>().references(handle),
        0
    );
}

#[test]
fn residence_moves_before_parent_exit_and_tracks_real_commits() {
    use super::edit_residency::*;
    use crate::scene::Parent;
    use ResidenceAction::*;
    let (mut world, store, _) = fixture(AssetLoadMode::Auto);
    let manifest = WorldManifest {
        world_uid: uid("outpost"),
        name: "outpost".into(),
        lighting_path: Default::default(),
        post_process: Default::default(),
        spatial_axes: SpatialAxes::Xz,
        buckets: StreamingBucketConfig::default_buckets(),
        data_layers: vec![],
        persistent_cell: uid("cell-0"),
        cells: vec![desc(1, 0., 3), desc(2, 500., 1)],
        groups: vec![test_group()],
    };
    store.register_world_manifest(uid("outpost"), uid("entry"));
    store.upsert_world_manifest(uid("entry"), Arc::new(manifest));
    let mut a = cell(1, 3., 3, 10);
    a.entities[1].put(Hierarchy {
        parent: Some(10),
        order: 0,
    });
    a.entities[0].put(LodSpec {
        parent_group: Some(7),
        ..Default::default()
    });
    for asset in [cell(0, 0., 1, 1), a, cell(2, 500., 1, 20)] {
        store.upsert_cell(uid(&asset.name), Arc::new(asset));
    }
    let id = world.id;
    let instance = world.instance_id;
    let mut app = crate::application::Application::default();
    app.load_scene_asset(&SceneAsset::default(), 640, 480)
        .unwrap();
    app.assets = store;
    camera(&mut world, 500.);
    app.worlds.insert(id, world);
    let run = |app: &mut crate::application::Application| {
        app.game(0.016).unwrap();
    };
    let cmd = |change, action| ResidenceEdit {
        world: id,
        instance,
        address: EditAddress {
            map: uid("outpost"),
            path: vec![1, 10],
        },
        change,
        action,
    };
    run(&mut app);
    let world = app.worlds.get_mut(&id).unwrap();
    let e = world.resolve_instance_path(&[1, 10]).unwrap();
    let child = world.resolve_file_entity(e, 11).unwrap();
    let selected = world.entity_handle(e).unwrap();
    world.ecs.get_mut::<Pose>(e).unwrap().translation[0] = 503.;
    camera(world, 5000.);
    assert!(app.dispatch(cmd(1, Detach)));
    run(&mut app);
    let world = &app.worlds[&id];
    assert_eq!(world.resolve_entity(selected), Some(e));
    assert_eq!(world.instance_path(e), Some(vec![1, 10]));
    assert!(
        !world
            .iter_edit_instances()
            .any(|(_, entity)| entity == e || entity == child)
    );
    assert_eq!(world.resolve_file_entity(e, 11), Some(child));
    assert_eq!(world.ecs.get::<Parent>(child).unwrap().parent(), e);
    assert_eq!(
        world
            .ecs
            .get::<WorldTransform>(child)
            .unwrap()
            .model
            .translation
            .x,
        1006.
    );
    assert!(world.ecs.get::<CellMembership>(e).is_none());
    assert_eq!(world.mounted_cells().count(), 0);
    for _ in 0..3 {
        run(&mut app);
    }
    camera(app.worlds.get_mut(&id).unwrap(), 500.);
    run(&mut app);
    let world = app.worlds.get_mut(&id).unwrap();
    assert_eq!(world.resolve_instance_path(&[1, 10]), Some(e));
    assert!(
        world
            .mounted_cells()
            .all(|c| !c.source_id_to_entity.contains_key(&10)
                && !c.source_id_to_entity.contains_key(&11))
    );
    let sibling = world.resolve_instance_path(&[1, 12]).unwrap();
    assert_eq!(world.resolve_file_entity(sibling, 10), Some(e));
    assert!(world.group_residency().unwrap().states[0].is_split);
    let anchor = world.source_id_to_entity[&1];
    assert!(world.pin_level(anchor));
    let save = Saved {
        cell: Some(uid("cell-2")),
    };
    assert!(app.dispatch(cmd(1, save)));
    assert!(app.dispatch(cmd(2, Detach)));
    assert!(!app.dispatch(cmd(1, save)));
    run(&mut app);
    let world = &app.worlds[&id];
    assert!(world.ecs.get::<CellMembership>(e).is_none());
    assert!(app.dispatch(cmd(2, save)));
    run(&mut app);
    let world = app.worlds.get_mut(&id).unwrap();
    let target = world.resolve_instance_path(&[1, 20]).unwrap();
    let cell_b = world.ecs.get::<CellMembership>(target).unwrap().0;
    assert_eq!(world.entity_for_source_id(cell_b, 10), Some(e));
    assert_eq!(world.entity_for_source_id(cell_b, 11), Some(child));
    assert_eq!(
        world
            .ecs
            .get::<WorldTransform>(child)
            .unwrap()
            .model
            .translation
            .x,
        1006.
    );
    assert!(app.dispatch(cmd(3, Detach)));
    run(&mut app);
    assert!(app.dispatch(cmd(3, Restore)));
    run(&mut app);
    assert_eq!(app.worlds[&id].entity_for_source_id(cell_b, 10), Some(e));
    assert!(app.dispatch(cmd(4, Delete)));
    run(&mut app);
    assert!(app.worlds[&id].resolve_instance_path(&[1, 10]).is_none());
    assert!(app.dispatch(cmd(4, Saved { cell: None })));
    let world = app.worlds.get_mut(&id).unwrap();
    assert!(world.unpin_level(anchor));
    camera(world, 5000.);
    run(&mut app);
    camera(app.worlds.get_mut(&id).unwrap(), 500.);
    run(&mut app);
    assert!(app.worlds[&id].resolve_instance_path(&[1, 10]).is_none());
    assert!(app.worlds[&id].resolve_instance_path(&[1, 11]).is_none());
}

#[test]
fn same_frame_undo_redo_commits_only_the_latest_new_rows() {
    use super::edit_residency::*;
    use crate::fileloader::ecs_asset::PersistentId;
    use ResidenceAction::*;
    let (mut world, _, _) = budget_fixture();
    let id = world.id;
    let instance = world.instance_id;
    let create = |world: &mut World, n| {
        let e = world.ecs.spawn(PersistentId(n)).id();
        world.source_id_to_entity.insert(n, e);
        e
    };
    let dropped = create(&mut world, 101);
    let kept = create(&mut world, 102);
    let mut app = crate::application::Application::default();
    app.worlds.insert(id, world);
    let cmd = |n, change, action| ResidenceEdit {
        world: id,
        instance,
        address: EditAddress {
            map: uid("city"),
            path: vec![n],
        },
        change,
        action,
    };
    for edit in [
        cmd(101, 1, Detach),
        cmd(101, 1, Restore),
        cmd(102, 2, Detach),
        cmd(102, 2, Restore),
        cmd(101, 3, Detach),
        cmd(102, 4, Detach),
        cmd(101, 3, Restore),
    ] {
        assert!(app.dispatch(edit));
    }
    let world = app.worlds.get_mut(&id).unwrap();
    world.commit_residence();
    let receipts = world.take_residence_receipts();
    assert!(receipts.iter().all(|r| r.error.is_none()), "{receipts:?}");
    assert_eq!(
        receipts.into_iter().map(|r| r.edit).collect::<Vec<_>>(),
        [
            cmd(101, 3, Detach),
            cmd(102, 4, Detach),
            cmd(101, 3, Restore),
        ]
    );
    assert!(!world.ecs.contains_entity(dropped));
    assert!(!world.source_id_to_entity.contains_key(&102));
    assert_eq!(world.resolve_instance_path(&[102]), Some(kept));
    let rows = world
        .iter_edit_instances()
        .filter(|&(n, _)| n >= 101)
        .collect::<Vec<_>>();
    assert_eq!(rows, [(102, kept)]);
}

#[test]
fn residence_restore_deleted_rows_and_ignore_missing_edit() {
    use super::edit_residency::*;
    use ResidenceAction::*;
    let (mut world, store, _) = budget_fixture();
    let id = world.id;
    let instance = world.instance_id;
    let mut app = crate::application::Application::default();
    app.load_scene_asset(&SceneAsset::default(), 640, 480)
        .unwrap();
    app.assets = store;
    world
        .streaming_state_mut()
        .unwrap()
        .mount_budget
        .max_entities_per_frame = 0;
    app.worlds.insert(id, world);
    let cmd = |n, change, action| ResidenceEdit {
        world: id,
        instance,
        address: EditAddress {
            map: uid("city"),
            path: vec![n],
        },
        change,
        action,
    };
    app.simulate(0.).unwrap();
    let original = app.worlds[&id].resolve_instance_path(&[2]).unwrap();
    let sibling = app.worlds[&id].resolve_instance_path(&[3]).unwrap();
    assert_eq!(
        app.worlds[&id]
            .iter_edit_instances()
            .filter(|&(source, _)| source == 2)
            .collect::<Vec<_>>(),
        [(2, original)]
    );
    assert!(app.dispatch(cmd(2, 1, Delete)));
    assert!(app.dispatch(cmd(9999, 2, Detach)));
    app.simulate(0.).unwrap();
    let world = app.worlds.get_mut(&id).unwrap();
    assert!(!world.ecs.contains_entity(original));
    assert!(world.resolve_instance_path(&[2]).is_none());
    let receipts = world.take_residence_receipts();
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[0].pending_change, Some(1));
    assert_eq!(receipts[0].origin, Some(uid("cell-1")));
    assert!(receipts[1].error.is_some());
    assert!(app.dispatch(cmd(2, 1, Restore)));
    app.simulate(0.).unwrap();
    let world = app.worlds.get_mut(&id).unwrap();
    let restored = world.resolve_instance_path(&[2]).unwrap();
    assert_ne!(restored, original);
    assert_eq!(world.resolve_instance_path(&[3]), Some(sibling));
    assert_eq!(world.take_residence_receipts()[0].resident, Some(CellId(1)));
    assert!(app.dispatch(cmd(2, 3, Detach)));
    app.simulate(0.).unwrap();
    let world = app.worlds.get_mut(&id).unwrap();
    world.set_parent(restored, sibling).unwrap();
    camera(world, 5000.);
    app.simulate(0.).unwrap();
    let world = app.worlds.get_mut(&id).unwrap();
    assert_eq!(world.resolve_instance_path(&[2]), Some(restored));
    assert!(world.iter_edit_instances().any(|row| row == (2, restored)));
    assert!(!world.ecs.contains_entity(sibling));
    assert!(app.dispatch(cmd(
        2,
        3,
        Saved {
            cell: Some(uid("cell-2"))
        }
    )));
    app.simulate(0.).unwrap();
    let world = app.worlds.get_mut(&id).unwrap();
    assert!(!world.ecs.contains_entity(restored));
    assert_eq!(
        world.pending_residence_change(&cmd(2, 3, Detach).address),
        None
    );
}

fn uid(name: &str) -> AssetUid {
    AssetUid::deterministic("test.level", name)
}

fn entity(id: u32, order: u32, x: f32) -> Record {
    let mut row = Record::new(id);
    row.put(DisplayName {
        value: format!("object{id}"),
    });
    row.put(Hierarchy {
        parent: None,
        order,
    });
    row.put(Visible { value: true });
    row.put(Pose {
        translation: [x, 0., 0.],
        rotation: [0.; 3],
        scale: [1.; 3],
    });
    row
}

fn fixture(mode: AssetLoadMode) -> (World, AssetStore, AssetLifecycleManager) {
    let store = AssetStore::default();
    let mut east = entity(1, 0, 500.);
    east.put(LevelSpec {
        scene: uid("outpost"),
        data_layers: vec![],
    });
    east.put(LoadModeSpec { mode });
    east.put(LodSpec {
        lod_range: Some(200.),
        preload_margin_ratio: 0.16,
        hysteresis_ratio: 0.16,
        ..Default::default()
    });
    let mut west = entity(2, 1, -500.);
    west.put(LevelSpec {
        scene: uid("outpost"),
        data_layers: vec![],
    });
    west.put(LoadModeSpec {
        mode: AssetLoadMode::OnDemand,
    });
    let source = SceneAsset {
        name: "main".into(),
        entities: vec![east, west],
        ..Default::default()
    };
    let mut world = World::from_scene_asset(
        WorldId(1),
        &source,
        &store,
        640,
        480,
        TargetId(1),
        ViewId(1),
    )
    .unwrap();
    world.set_root_scene_uid(uid("main"));
    (world, store, Default::default())
}

fn camera(world: &mut World, x: f32) {
    let cam = world.views[0].main_camera;
    world.ecs.get_mut::<Camera>(cam).unwrap().pose.eye = [x, 0., 0.];
}

// A nested Level and a model share a file-space sphere. Neither object's
// local pose participates in the override, even when a Cell folds translation
// into its roots. Use the real mount, streaming and eviction paths.
fn placed_spheres(offset: Pose) -> (World, AssetStore, AssetLifecycleManager) {
    let (mut world, store, mut life) = fixture(AssetLoadMode::OnDemand);
    let outer = world.source_id_to_entity[&1];
    *world.ecs.get_mut::<Pose>(outer).unwrap() = Pose {
        translation: [100., 0., 0.],
        scale: [2.; 3],
        ..Default::default()
    };
    let mut file = cell(0, 37., 2, 10);
    file.local_offset = offset;
    for row in &mut file.entities {
        row.put(LodSpec {
            lod_range: Some(10.),
            bounds_override: Some(([3., 0., 0.], 1.)),
            preload_margin_ratio: 0.25,
            hysteresis_ratio: 0.,
            ..Default::default()
        });
    }
    file.entities[0].put(LevelSpec {
        scene: uid("nested"),
        data_layers: vec![],
    });
    file.entities[0].put(LoadModeSpec {
        mode: AssetLoadMode::Auto,
    });
    let (model, spec) = crate::scene::components::mesh_definition::tests::tower();
    file.models.insert(model.uid, model);
    file.entities[1].put(spec);
    store.upsert_scene(
        uid("nested"),
        Arc::new(SceneAsset {
            entities: vec![entity(20, 0, 0.)],
            ..Default::default()
        }),
    );
    store.register_world_manifest(uid("outpost"), uid("manifest"));
    store.upsert_world_manifest(
        uid("manifest"),
        Arc::new(WorldManifest {
            world_uid: uid("outpost"),
            name: "outpost".into(),
            lighting_path: Default::default(),
            post_process: Default::default(),
            spatial_axes: SpatialAxes::Xz,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![],
            persistent_cell: uid(&file.name),
            cells: vec![],
            groups: vec![],
        }),
    );
    store.upsert_cell(uid(&file.name), Arc::new(file));
    assert!(world.load_level(outer));
    move_and_step(&mut world, &store, &mut life);
    (world, store, life)
}

fn move_and_step(world: &mut World, store: &AssetStore, life: &mut AssetLifecycleManager) {
    crate::scene::hierarchy::propagate_transforms(&mut world.ecs, crate::ecs::Tick::new(0));
    step_world_streaming(world, store, life);
}

#[test]
fn affine_nested_level_activates_at_the_placed_sphere_and_follows_its_owner() {
    let (mut world, store, mut life) = placed_spheres(Pose {
        translation: [4., 0., 0.],
        ..Default::default()
    });
    let outer = world.source_id_to_entity[&1];
    let inner = world.resolve_instance_path(&[1, 10]).unwrap();
    let model = world.resolve_instance_path(&[1, 11]).unwrap();
    assert!(world.ecs.get::<lod_cut::FixedModels>(outer).is_some());
    assert!(world.ecs.get::<lod_cut::FixedPlacement>(inner).is_none());
    let check = |w: &World, x, active| {
        let sphere = w.ecs.get::<WorldBounds>(model).unwrap();
        assert_eq!((sphere.center.x, sphere.radius), (x, 2.));
        let status = w.ecs.get::<LevelStatus>(inner).unwrap();
        assert!(status.mounted, "{status:?}");
        assert_eq!(status.active, active);
    };
    // x = 100 + 2 * (4 + 3), radius 2, activation range 10.
    for (x, active) in [(126.125, false), (126., true)] {
        camera(&mut world, x);
        step_world_streaming(&mut world, &store, &mut life);
        check(&world, 114., active);
    }
    for row in [inner, model] {
        world.ecs.get_mut::<Pose>(row).unwrap().translation[0] -= 200.;
    }
    move_and_step(&mut world, &store, &mut life);
    check(&world, 114., true);
    // The existing active placement stays active through the preload band.
    world.ecs.get_mut::<Pose>(outer).unwrap().translation[0] = 125.;
    move_and_step(&mut world, &store, &mut life);
    check(&world, 139., true);
    // Crossing the unload boundary invalidates a stationary camera's index.
    world.ecs.get_mut::<Pose>(outer).unwrap().translation[0] = 127.;
    move_and_step(&mut world, &store, &mut life);
    assert!(!world.ecs.get::<LevelStatus>(inner).unwrap().mounted);
    world.ecs.get_mut::<Pose>(outer).unwrap().translation[0] = 125.;
    move_and_step(&mut world, &store, &mut life);
    check(&world, 139., false);
    camera(&mut world, 127.);
    step_world_streaming(&mut world, &store, &mut life);
    check(&world, 139., true);
    assert!(world.unload_level(outer));
    step_world_streaming(&mut world, &store, &mut life);
    assert!(!world.ecs.contains_entity(inner) && !world.ecs.contains_entity(model));
    assert!(world.ecs.get::<lod_cut::FixedModels>(outer).is_none());
    assert_eq!(world.mounted_cells().count(), 0);
    assert!(world.load_level(outer));
    step_world_streaming(&mut world, &store, &mut life);
    let replacement = world.resolve_instance_path(&[1, 11]).unwrap();
    assert_ne!(replacement, model);
    assert_eq!(
        world.ecs.get::<WorldBounds>(replacement).unwrap().center.x,
        139.
    );
}

#[test]
fn affine_fixed_model_tracks_sheared_placement_without_accumulating_offsets() {
    use crate::foundation::math::Vec3;
    let offset = Pose {
        translation: [4., 1., 0.],
        rotation: [0., 0., std::f32::consts::FRAC_PI_4],
        scale: [2.; 3],
    };
    let (mut world, store, mut life) = placed_spheres(offset);
    let outer = world.source_id_to_entity[&1];
    let model = world.resolve_instance_path(&[1, 11]).unwrap();
    for x in [6., 19., 6.] {
        let pose = Pose {
            translation: [x, -3., 0.],
            rotation: [0.1, -0.4, 0.3],
            scale: [-3., 1., 2.],
        };
        *world.ecs.get_mut::<Pose>(outer).unwrap() = pose;
        move_and_step(&mut world, &store, &mut life);
        let reference = pose.matrices().0 * offset.matrices().0;
        let bounds = world.ecs.get::<WorldBounds>(model).unwrap();
        let center = Vec3::X * 3.;
        assert!(
            bounds
                .center
                .abs_diff_eq(reference.transform_point3(center), 1e-5),
            "{bounds:?}"
        );
        assert!((bounds.radius - 6.).abs() < 1e-5);
        for axis in [Vec3::X, Vec3::Y, Vec3::Z, (Vec3::X - Vec3::Y).normalize()] {
            let p = reference.transform_point3(center + axis);
            assert!(p.distance(bounds.center) <= bounds.radius + 1e-5);
        }
    }
}

#[test]
fn volume_repeated_placements_resolve_locally_and_sort_across_reload() {
    use crate::scene::components::{
        SoftEntityRef, Volume, VolumeListener, VolumeSampleMode, VolumeShape,
    };

    let (mut world, store, mut life) = fixture(AssetLoadMode::Auto);
    let mut source = entity(17, 0, 6.);
    source.put(Volume::default());
    source.put(VolumeShape::default());
    let mut listener = entity(18, 1, 10.);
    listener.put(VolumeListener {
        mode: VolumeSampleMode::Anchor,
        anchor: Some(SoftEntityRef::Local { source_id: 17 }),
        ..Default::default()
    });
    store.upsert_scene(
        uid("outpost"),
        Arc::new(SceneAsset {
            name: "outpost".into(),
            entities: vec![source, listener],
            ..Default::default()
        }),
    );
    let east = world.entity_handle(world.source_id_to_entity[&1]).unwrap();
    let west = world.source_id_to_entity[&2];
    let path = |root| SoftEntityRef::InstancePath {
        root,
        path: vec![1, 17],
    };
    let anchor = path(uid("main"));
    assert_eq!(
        world.resolve_soft_entity(east, &SoftEntityRef::SelfEntity),
        Some(east)
    );
    assert_eq!(world.resolve_soft_entity(east, &anchor), None);
    camera(&mut world, 269.);
    step_world_streaming(&mut world, &store, &mut life);
    let a = world.resolve_instance_path(&[1, 17]).unwrap();
    assert_eq!(world.resolve_soft_entity(east, &anchor), None); // preloaded only

    assert!(world.load_level(west));
    camera(&mut world, 300.);
    step_world_streaming(&mut world, &store, &mut life);
    let first = world.entity_handle(a).unwrap();
    assert_eq!(world.resolve_soft_entity(east, &anchor), Some(first));
    assert_eq!(world.resolve_soft_entity(east, &path(uid("other"))), None);
    let (other, _, _) = fixture(AssetLoadMode::Auto);
    assert_eq!(
        other.resolve_soft_entity(east, &SoftEntityRef::SelfEntity),
        None
    );
    for (placement, x) in [(1, 506.), (2, -494.)] {
        let owner = world.resolve_instance_path(&[placement, 18]).unwrap();
        let listener = world.ecs.get::<VolumeListener>(owner).unwrap();
        let handle = world.entity_handle(owner).unwrap();
        let sample = world.volume_sample_point(handle, listener).unwrap();
        assert_eq!(sample.position.unwrap().x, x);
        assert_eq!(
            sample.source,
            world.entity_handle(world.resolve_instance_path(&[placement, 17]).unwrap())
        );
        assert_eq!(
            world.soft_entity_ref(handle, sample.source.unwrap()),
            listener.anchor
        );
    }
    let second = world
        .entity_handle(world.resolve_instance_path(&[2, 17]).unwrap())
        .unwrap();
    assert_eq!(world.soft_entity_ref(second, first), Some(anchor.clone()));
    // A central declaration can sample a local anchor or the remote target itself.
    let mut override_sample = VolumeListener {
        mode: VolumeSampleMode::Anchor,
        anchor: Some(SoftEntityRef::Local { source_id: 18 }),
        ..Default::default()
    };
    let point = world
        .volume_sample_point_for(first, second, &override_sample)
        .unwrap();
    assert_eq!(point.position.unwrap().x, 510.);
    override_sample.anchor = Some(SoftEntityRef::SelfEntity);
    let point = world
        .volume_sample_point_for(first, second, &override_sample)
        .unwrap();
    assert_eq!(point.source, Some(second));
    let key = world.volume_sort_key(first).unwrap();
    assert!(key < world.volume_sort_key(second).unwrap());
    camera(&mut world, 0.);
    step_world_streaming(&mut world, &store, &mut life);
    assert_eq!(world.resolve_soft_entity(east, &anchor), None);
    assert!(world.resolve_entity(first).is_none());
    assert!(world.resolve_entity(second).is_some());
    assert!(
        world
            .volume_sample_point_for(first, second, &override_sample)
            .is_none()
    );
    camera(&mut world, 500.);
    step_world_streaming(&mut world, &store, &mut life);
    let remounted = world.resolve_soft_entity(east, &anchor).unwrap();
    assert_ne!(first, remounted);
    assert!(world.resolve_soft_entity(first, &anchor).is_none());
    assert_eq!(world.volume_sort_key(remounted).unwrap(), key);
    assert_eq!(
        world.stream_request_count(None, StreamRequest::PinEntity(a)),
        0
    );
    camera(&mut world, 0.);
    assert!(world.unload_level(west));
    step_world_streaming(&mut world, &store, &mut life);
    assert_eq!(life.stats().active_leases, 0);
}

#[test]
fn volume_cross_cell_anchor_tracks_detached_rows_and_layer_gates() {
    use super::edit_residency::{EditAddress, ResidenceAction, ResidenceEdit};
    use crate::scene::components::SoftEntityRef;

    let (mut world, store, _) = budget_fixture();
    let owner = world.entity_handle(world.source_id_to_entity[&1]).unwrap();
    let addr = SoftEntityRef::Local { source_id: 4 };
    assert_eq!(world.resolve_soft_entity(owner, &addr), None);
    let file = cell(2, 10., 1, 4);
    let target = world.mount_cell(&file, &store, TargetId(1)).unwrap()[0];
    world.activate_cell(CellId(2), true);
    let handle = world.entity_handle(target).unwrap();
    assert_eq!(world.resolve_soft_entity(owner, &addr), Some(handle));
    world.ecs.entity_mut(target).insert(DataLayerMembership {
        layer_ids: vec![17],
    });
    crate::scene::streaming::StreamingActivitySystem(&mut world.ecs);
    assert_eq!(world.resolve_soft_entity(owner, &addr), None);
    world
        .streaming_state_mut()
        .unwrap()
        .active_data_layers
        .insert(17);
    crate::scene::streaming::StreamingActivitySystem(&mut world.ecs);
    assert_eq!(world.resolve_soft_entity(owner, &addr), Some(handle));
    let edit = ResidenceEdit {
        world: world.id,
        instance: world.instance_id,
        address: EditAddress {
            map: uid("city"),
            path: vec![4],
        },
        change: 1,
        action: ResidenceAction::Detach,
    };
    let mut app = crate::application::Application::default();
    app.worlds.insert(world.id, world);
    assert!(app.dispatch(edit));
    let world = app.worlds.get_mut(&WorldId(1)).unwrap();
    world.commit_residence();
    world.unmount_cell(CellId(2), None);
    assert!(world.ecs.get::<CellMembership>(target).is_none());
    assert_eq!(world.resolve_soft_entity(owner, &addr), Some(handle));
    assert_eq!(
        world.resolve_soft_entity(handle, &SoftEntityRef::Local { source_id: 1 }),
        Some(owner)
    );
    let path = SoftEntityRef::InstancePath {
        root: uid("city"),
        path: vec![4],
    };
    assert_eq!(world.resolve_soft_entity(owner, &path), Some(handle));
}

#[test]
fn source_placements_share_reads_not_transforms_and_only_reject_ancestor_cycles() {
    let (mut world, store, mut lifecycle) = fixture(AssetLoadMode::Auto);
    world.set_source_editing(true);
    store.register_world_manifest(uid("outpost"), uid("play"));
    let mut tower = entity(17, 0, 6.);
    tower.put(LevelSpec {
        scene: uid("main"),
        data_layers: vec![],
    });
    store.upsert_scene(
        uid("outpost"),
        Arc::new(SceneAsset {
            name: "outpost".into(),
            entities: vec![tower],
            ..Default::default()
        }),
    );
    let east = world.source_id_to_entity[&1];
    let west = world.source_id_to_entity[&2];
    camera(&mut world, 0.);
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(world.source_id_to_entity.len(), 2);
    assert!(
        lifecycle
            .entry(uid("outpost"), ResourceKind::Scene)
            .is_none()
    );

    camera(&mut world, 269.); // 231m, preloading but not active
    step_world_streaming(&mut world, &store, &mut lifecycle);
    let tower_a = world.resolve_instance_path(&[1, 17]).unwrap();
    assert_eq!(world.active_cells().count(), 0);
    assert_eq!(
        world
            .ecs
            .get::<WorldTransform>(tower_a)
            .unwrap()
            .model
            .translation
            .x,
        506.
    );
    assert!(world.load_level(west));
    camera(&mut world, 300.);
    step_world_streaming(&mut world, &store, &mut lifecycle);
    let tower_b = world.resolve_instance_path(&[2, 17]).unwrap();
    assert_ne!(tower_a, tower_b);
    assert_eq!(
        world
            .ecs
            .get::<WorldTransform>(tower_b)
            .unwrap()
            .model
            .translation
            .x,
        -494.
    );
    assert_eq!(world.active_cells().count(), 2);
    assert_eq!(
        lifecycle
            .entry(uid("outpost"), ResourceKind::Scene)
            .unwrap()
            .ref_count,
        2
    );
    assert!(
        lifecycle
            .entry(uid("play"), ResourceKind::WorldManifest)
            .is_none()
    );
    camera(&mut world, 290.); // leaving at 210m, still active
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(world.active_cells().count(), 2);
    assert!(
        world
            .ecs
            .get::<LevelStatus>(tower_a)
            .unwrap()
            .failure
            .as_deref()
            .unwrap()
            .contains("cyclic")
    );
    assert!(lifecycle.entry(uid("main"), ResourceKind::Scene).is_none());

    camera(&mut world, 230.);
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert!(!world.ecs.contains_entity(tower_a));
    assert!(world.ecs.contains_entity(east));
    assert!(world.ecs.contains_entity(tower_b));
    assert!(world.unload_level(west));
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(world.mounted_cells().count(), 0);
    assert_eq!(lifecycle.stats().active_leases, 0);
}

fn cell(id: u32, x: f32, n: u32, base: u32) -> CellAsset {
    CellAsset {
        name: format!("cell-{id}"),
        cell_id: CellId(id),
        entities: (0..n).map(|i| entity(base + i, i, x)).collect(),
        ..Default::default()
    }
}

#[test]
fn play_waits_for_temporary_partition_even_if_source_is_in_store() {
    let (mut world, store, mut lifecycle) = fixture(AssetLoadMode::OnDemand);
    world.id = crate::gameplay::WORLD_PLAY;
    let mut source = SceneAsset {
        name: "outpost".into(),
        entities: vec![entity(90, 0, 0.)],
        ..Default::default()
    };
    source.world_partition = Some(crate::fileloader::world_format::WorldPartitionSettings {
        enabled: true,
        ..Default::default()
    });
    store.upsert_scene(uid("outpost"), Arc::new(source));
    assert!(world.load_level(world.source_id_to_entity[&1]));
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(world.mounted_cells().count(), 0);
    store.register_world_manifest(uid("outpost"), uid("play"));
    store.upsert_world_manifest(
        uid("play"),
        Arc::new(WorldManifest {
            world_uid: uid("outpost"),
            name: "outpost".into(),
            lighting_path: Default::default(),
            post_process: Default::default(),
            spatial_axes: SpatialAxes::Xz,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![],
            persistent_cell: uid("cell-0"),
            cells: vec![desc(1, 0., 60)],
            groups: vec![test_group()],
        }),
    );
    store.upsert_cell(uid("cell-0"), Arc::new(cell(0, 0., 20, 1)));
    camera(&mut world, 0.);
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(
        world
            .active_cells()
            .next()
            .unwrap()
            .source_id_to_entity
            .len(),
        20
    );
    assert!(world.resolve_instance_path(&[1, 90]).is_none());
    let anchor = world.source_id_to_entity[&1];
    let bounds = |world: &World| {
        let group = &world.group_residency().unwrap().states[0];
        (group.center.x, group.radius)
    };
    assert_eq!(bounds(&world), (500., 1.));
    world.ecs.clear_trackers();
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(bounds(&world), (500., 1.));
    for x in [70., -40.] {
        use crate::foundation::math::{Affine3, Vec3};
        world.ecs.get_mut::<WorldTransform>(anchor).unwrap().model =
            Affine3::from_translation(Vec3::X * x) * Affine3::from_scale(Vec3::new(1., 2., 3.));
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert_eq!(bounds(&world), (x, 3.));
    }
    assert_eq!(
        lifecycle
            .entry(uid("outpost"), ResourceKind::Scene)
            .unwrap()
            .ref_count,
        0
    );
}

#[test]
fn authored_domain_inherits_layers_and_independent_sources_work_without_camera() {
    use crate::fileloader::world_format::{DataLayerDef, WorldPartitionSettings};
    use crate::scene::components::{CellBox, CellBoxMode};
    let store = AssetStore::default();
    let mut lifecycle = AssetLifecycleManager::default();
    let mut root = entity(1, 0, 0.);
    root.put(CellBox {
        mode: CellBoxMode::Manual,
        load_range: Some(100.),
        unload_range: Some(120.),
        bounds_override: Some(([-0.5; 3], [0.5; 3])),
        data_layers: vec!["night".into()],
        ..Default::default()
    });
    let mut anchor = entity(2, 0, 0.);
    anchor.put(Hierarchy {
        parent: Some(1),
        order: 0,
    });
    anchor.put(LevelSpec {
        scene: uid("outpost"),
        data_layers: vec![],
    });
    let source = SceneAsset {
        name: "night".into(),
        // Authored storage order does not require parents to appear first.
        entities: vec![anchor, root],
        world_partition: Some(WorldPartitionSettings {
            enabled: true,
            data_layers: vec![DataLayerDef {
                id: 12,
                name: "night".into(),
                default_active: false,
            }],
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut world = World::from_scene_asset(
        WorldId(1),
        &source,
        &store,
        640,
        480,
        TargetId(1),
        ViewId(1),
    )
    .unwrap();
    let anchor = world.source_id_to_entity[&2];
    assert_eq!(
        world
            .ecs
            .get::<DataLayerMembership>(anchor)
            .unwrap()
            .layer_ids,
        [12]
    );
    camera(&mut world, 0.);
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(lifecycle.stats().active_leases, 0);
    assert!(!demand::active(&world.ecs, anchor));
    world
        .streaming_state_mut()
        .unwrap()
        .camera_streaming_enabled = false;
    assert!(
        world
            .streaming_state_mut()
            .unwrap()
            .set_data_layer("night", true)
    );
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(lifecycle.stats().active_leases, 0);
    world.ecs.spawn((
        StreamingSource::default(),
        Pose {
            translation: [1_000., 0., 0.],
            ..Default::default()
        },
    ));
    let player = world
        .ecs
        .spawn((StreamingSource::default(), Pose::default()))
        .id();
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert!(demand::active(&world.ecs, anchor));
    assert_eq!(lifecycle.stats().active_leases, 1);
    lifecycle.on_failed(uid("outpost"), ResourceKind::Scene, "network".into(), false);
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(
        world
            .ecs
            .get::<LevelStatus>(anchor)
            .unwrap()
            .failure
            .as_deref(),
        Some("network")
    );
    assert!(world.retry_level(anchor, &mut lifecycle));
    world.ecs.get_mut::<Pose>(player).unwrap().translation = [121., 0., 0.];
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(world.source_id_to_entity.len(), 2);
    assert_eq!(lifecycle.stats().active_leases, 0);
}
fn desc(id: u32, x: f32, n: u32) -> CellDesc {
    CellDesc {
        cell_id: CellId(id),
        label: format!("cell-{id}"),
        bucket_range: 64.,
        cell_coord: [0; 3],
        aabb_min: [x - 1., -1., -1.],
        aabb_max: [x + 1., 1., 1.],
        load_range: 64.,
        unload_range: 72.,
        always_loaded: false,
        is_manual: false,
        data_layers: vec![],
        cell_uid: uid(&format!("cell-{id}")),
        entity_count: n,
        estimated_gpu_bytes: 0,
    }
}

#[test]
fn cached_level_retries_a_partial_replacement_for_all_placements() {
    use crate::fileloader::{
        cooked::CookedAsset,
        world_format::{
            cell_codec::{MapEntry, Purpose, digest},
            columns::fixture::encode,
        },
    };
    let (mut world, store, mut life) = fixture(AssetLoadMode::OnDemand);
    let map = uid("outpost");
    let key = uid("entry");
    store.register_world_manifest(map, key);
    let publish = |rev: u32| {
        let root = uid("cell-0");
        let detail = uid("cell-1");
        let file = |id, n| {
            encode(
                map,
                id,
                &cell(n, rev as f32, 1, 10 * rev + n),
                &Default::default(),
                Purpose::Play,
            )
            .unwrap()
        };
        let persistent = file(root, 0);
        let child = file(detail, 1);
        let entry = MapEntry {
            manifest: WorldManifest {
                world_uid: map,
                name: "outpost".into(),
                lighting_path: Default::default(),
                post_process: Default::default(),
                spatial_axes: SpatialAxes::Xz,
                buckets: StreamingBucketConfig::default_buckets(),
                data_layers: vec![],
                persistent_cell: root,
                cells: vec![CellDesc {
                    always_loaded: true,
                    ..desc(1, 0., 1)
                }],
                groups: vec![],
            },
            revision: format!("r{rev}"),
            platform: "pc".into(),
            purpose: Purpose::Play,
            hierarchy_uid: uid("tree"),
            hashes: [
                (root, digest(&persistent)),
                (detail, digest(&child)),
                (uid("tree"), digest(b"tree")),
            ]
            .into(),
        };
        store.upsert_cooked_owned(
            key,
            CookedAsset::decode_auto(&entry.encode().unwrap()).unwrap(),
        );
        store.upsert_cooked_owned(root, CookedAsset::decode_auto(&persistent).unwrap());
        CookedAsset::decode_auto(&child).unwrap()
    };
    store.upsert_cooked_owned(uid("cell-1"), publish(1));
    for id in [1, 2] {
        assert!(world.pin_level(world.source_id_to_entity[&id]));
    }
    world
        .streaming_state_mut()
        .unwrap()
        .mount_budget
        .max_mount_us = 0;
    step_world_streaming(&mut world, &store, &mut life);
    let placed = |world: &World, rev: u32| {
        [
            [1, 10 * rev],
            [1, 10 * rev + 1],
            [2, 10 * rev],
            [2, 10 * rev + 1],
        ]
        .map(|p| world.resolve_instance_path(&p))
    };
    let old = placed(&world, 1);
    assert!(old.iter().all(Option::is_some));
    let pending = publish(2);
    step_world_streaming(&mut world, &store, &mut life);
    assert_eq!(placed(&world, 1), old);
    assert_eq!(placed(&world, 2), [None; 4]);
    store.upsert_cooked_owned(uid("cell-1"), pending);
    step_world_streaming(&mut world, &store, &mut life);
    assert!(placed(&world, 2).iter().all(Option::is_some));
    assert_eq!(placed(&world, 1), [None; 4]);
}

#[test]
fn reopening_same_map_requests_removed_cell_again_and_mounts_it() {
    use crate::{
        application::{Application, AssetCommand},
        fileloader::{
            cooked::CookedAsset,
            world_format::cell_codec::{MapEntry, Purpose, digest},
        },
        residency::LifecycleAction,
    };
    let mut app = Application::default();
    let map = uid("reopened-city");
    let entry = uid("city-entry");
    let root = uid("cell-0");
    let detail = uid("cell-1");
    let file = |id, n| {
        let row = cell(n, 0., 1, 1 + 10 * n);
        let raw = crate::fileloader::world_format::columns::fixture::encode(
            map,
            id,
            &row,
            &Default::default(),
            Purpose::Edit,
        )
        .unwrap();
        (CookedAsset::decode_auto(&raw).unwrap(), digest(&raw))
    };
    let (persistent, a) = file(root, 0);
    let (nearby, b) = file(detail, 1);
    let directory = CookedAsset::Map(Arc::new(MapEntry {
        manifest: WorldManifest {
            world_uid: map,
            name: "city".into(),
            lighting_path: Default::default(),
            post_process: Default::default(),
            spatial_axes: SpatialAxes::Xz,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![],
            persistent_cell: root,
            cells: vec![desc(1, 0., 1)],
            groups: vec![],
        },
        revision: "rev".into(),
        platform: "pc".into(),
        purpose: Purpose::Edit,
        hierarchy_uid: uid("tree"),
        hashes: [(root, a), (detail, b), (uid("tree"), digest(b"tree"))].into(),
    }));
    let step = |app: &mut Application| {
        let world = app.worlds.get_mut(&WorldId(1)).unwrap();
        camera(world, 0.);
        step_world_streaming(world, &app.assets, &mut app.lifecycle)
    };
    let requests = |app: &mut Application| {
        app.drain_lifecycle_actions()
            .into_iter()
            .filter_map(|a| match a {
                LifecycleAction::RequestLoad {
                    uid,
                    kind: ResourceKind::Cell,
                    ticket,
                    ..
                } if uid == detail => Some(ticket),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut previous = None;
    for _ in 0..2 {
        app.install_streamed_asset(entry, directory.clone());
        app.install_streamed_asset(root, persistent.clone());
        app.mount_cached_map(entry, None, 640, 480).unwrap();
        assert_eq!(step(&mut app).cells_to_request, [(CellId(1), detail)]);
        let tickets = requests(&mut app);
        assert_eq!(tickets.len(), 1, "each open needs its own read");
        assert_ne!(previous, Some(tickets[0]));
        previous = Some(tickets[0]);
        step(&mut app);
        assert!(requests(&mut app).is_empty());
        app.install_streamed_asset(detail, nearby.clone());
        assert_eq!(step(&mut app).cells_mounted, [CellId(1)]);
        assert!(
            app.worlds[&WorldId(1)]
                .resolve_instance_path(&[11])
                .is_some()
        );

        // Edit sessions close while their World still owns leases. Slot replacement
        // happens only once the next directory and persistent Cell have arrived.
        let version = app
            .assets
            .resident_version(ResourceKind::Cell, detail)
            .unwrap();
        app.dispatch(AssetCommand::Remove(entry, ResourceKind::WorldManifest));
        for key in [root, detail] {
            app.dispatch(AssetCommand::Remove(key, ResourceKind::Cell));
        }
        app.dispatch(AssetCommand::Ready(
            detail,
            ResourceKind::Cell,
            version,
            128,
        ));
        let existing = app.lifecycle.entry(detail, ResourceKind::Cell).unwrap();
        assert_eq!(existing.ref_count, 1);
        assert_eq!(existing.cpu_bytes, 0);
        assert!(!existing.state.is_cpu_ready());
        assert!(requests(&mut app).is_empty(), "closing must not refetch");
    }
}

fn budget_fixture() -> (World, AssetStore, AssetLifecycleManager) {
    let store = AssetStore::default();
    let manifest = WorldManifest {
        world_uid: uid("city"),
        name: "city".into(),
        lighting_path: Default::default(),
        post_process: Default::default(),
        spatial_axes: SpatialAxes::Xz,
        buckets: StreamingBucketConfig::default_buckets(),
        data_layers: vec![],
        persistent_cell: uid("cell-0"),
        // The actual second file has five records. Estimates are not authoritative.
        cells: vec![desc(1, 0., 2), desc(2, 10., 1), desc(3, 20., 2)],
        groups: vec![],
    };
    let mut world = World::from_world_manifest(
        WorldId(1),
        manifest,
        &cell(0, 0., 1, 1),
        &store,
        640,
        480,
        TargetId(1),
        ViewId(1),
    )
    .unwrap();
    world.streaming_state_mut().unwrap().mount_budget = cell_box::CellMountBudget {
        max_entities_per_frame: 3,
        max_mount_us: 0,
    };
    store.upsert_cell(uid("cell-1"), Arc::new(cell(1, 0., 2, 2)));
    store.upsert_cell(uid("cell-2"), Arc::new(cell(2, 10., 5, 4)));
    camera(&mut world, 0.);
    (world, store, Default::default())
}

#[test]
fn cell_budget_commits_whole_files_prioritizes_waiters_and_keeps_requesting() {
    let (mut world, store, mut lifecycle) = budget_fixture();
    let first = step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(first.cells_mounted, [CellId(1)]);
    assert_eq!(first.cells_to_request, [(CellId(3), uid("cell-3"))]);
    let state = world.streaming_state().unwrap();
    assert_eq!(state.cell_status(CellId(2)), Some(CellStatus::Loading));
    assert_eq!(state.mount_stats.mounted_entities, 2);
    assert_eq!(state.mount_stats.deferred_cells, 1);
    assert_eq!(world.active_cells().count(), 1);

    // A newly ready nearer file cannot starve an old oversized waiter.
    store.upsert_cell(uid("cell-3"), Arc::new(cell(3, 20., 2, 9)));
    camera(&mut world, 20.);
    let second = step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(second.cells_mounted, [CellId(2)]);
    let stats = world.streaming_state().unwrap().mount_stats;
    assert_eq!(stats.mounted_entities, 5);
    assert_eq!(stats.oversized_cells, 1);
    assert_eq!(stats.deferred_cells, 1);
    assert_eq!(stats.elapsed_us, stats.slowest_cell_us);
    assert_eq!(
        world
            .active_cells()
            .find(|c| c.id == CellId(2))
            .unwrap()
            .source_id_to_entity
            .len(),
        5
    );
    let third = step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(third.cells_mounted, [CellId(3)]);
    let stats = world.streaming_state().unwrap().mount_stats;
    assert_eq!(stats.mounted_cells, 1);
    assert_eq!(stats.deferred_cells, 0);
    assert_eq!(stats.oversized_cells, 0);
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(
        world.streaming_state().unwrap().mount_stats,
        Default::default()
    );
}

#[test]
fn equally_old_waiters_favor_the_direction_of_travel_without_changing_residency() {
    let (mut world, store, mut lifecycle) = budget_fixture();
    store.upsert_cell(uid("cell-3"), Arc::new(cell(3, 20., 2, 9)));
    let first = step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(first.cells_mounted, [CellId(1)]);
    assert_eq!(
        world.streaming_state().unwrap().mount_stats.deferred_cells,
        2
    );
    camera(&mut world, 7.);
    let next = step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(next.cells_mounted, [CellId(3)]);
    assert!(next.cells_to_cancel.is_empty());
    let last = step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(last.cells_mounted, [CellId(2)]);
    assert_eq!(world.active_cells().count(), 3);
}

#[test]
fn cell_budget_cancels_deferred_files_when_the_source_moves_away() {
    let (mut world, store, mut lifecycle) = budget_fixture();
    let first = step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(first.cells_mounted, [CellId(1)]);
    assert_eq!(lifecycle.stats().active_leases, 3);
    camera(&mut world, 150.);
    let away = step_world_streaming(&mut world, &store, &mut lifecycle);
    assert!(away.cells_mounted.is_empty());
    assert_eq!(away.cells_unmounted, [CellId(1)]);
    assert_eq!(
        world.streaming_state().unwrap().cell_status(CellId(2)),
        Some(CellStatus::Unloaded)
    );
    assert_eq!(lifecycle.stats().active_leases, 0);
    camera(&mut world, 10.);
    let back = step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(back.cells_mounted, [CellId(2)]);
    assert_eq!(lifecycle.stats().active_leases, 3);
}

#[test]
fn cell_budget_counts_level_entries_and_keeps_owner_holds_during_deferral() {
    let (mut world, store, mut lifecycle) = fixture(AssetLoadMode::OnDemand);
    let east = world.source_id_to_entity[&1];
    let west = world.source_id_to_entity[&2];
    store.register_world_manifest(uid("outpost"), uid("manifest"));
    store.upsert_world_manifest(
        uid("manifest"),
        Arc::new(WorldManifest {
            world_uid: uid("outpost"),
            name: "outpost".into(),
            lighting_path: Default::default(),
            post_process: Default::default(),
            spatial_axes: SpatialAxes::Xz,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![],
            persistent_cell: uid("cell-0"),
            cells: vec![desc(1, 0., 2)],
            groups: vec![],
        }),
    );
    store.upsert_cell(uid("cell-0"), Arc::new(cell(0, 0., 2, 1)));
    store.upsert_cell(uid("cell-1"), Arc::new(cell(1, 0., 2, 3)));
    world.streaming_state_mut().unwrap().mount_budget = cell_box::CellMountBudget {
        max_entities_per_frame: 2,
        max_mount_us: 0,
    };
    assert!(world.pin_level(east));
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(world.active_cells().count(), 1);
    assert_eq!(
        world.streaming_state().unwrap().mount_stats.deferred_cells,
        1
    );
    assert!(world.resolve_instance_path(&[1, 1]).is_some());
    assert!(world.resolve_instance_path(&[1, 3]).is_none());

    // An earlier deferred Cell has priority over a new persistent entry.
    assert!(world.pin_level(west));
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert!(world.resolve_instance_path(&[1, 3]).is_some());
    assert!(world.resolve_instance_path(&[2, 1]).is_none());
    let status = world.ecs.get::<LevelStatus>(west).unwrap();
    assert!(status.requested && !status.mounted && status.failure.is_none());
    assert_eq!(
        lifecycle
            .entry(uid("cell-0"), ResourceKind::Cell)
            .unwrap()
            .ref_count,
        2
    );
    for n in [3, 4] {
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert_eq!(world.active_cells().count(), n);
        assert_eq!(
            world
                .streaming_state()
                .unwrap()
                .mount_stats
                .mounted_entities,
            2
        );
    }
    assert!(world.unpin_level(east));
    assert!(world.unpin_level(west));
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(lifecycle.stats().active_leases, 0);
}

#[test]
fn cell_budget_measures_overruns_and_stops_at_the_time_limit() {
    let budget = cell_box::CellMountBudget {
        max_entities_per_frame: 0,
        max_mount_us: 100,
    };
    let mut stats = cell_box::CellMountStats::default();
    assert!(budget.admits(stats, 1_000));
    budget.charge(&mut stats, 40, 80);
    assert!(budget.admits(stats, 1_000));
    budget.charge(&mut stats, 40, 20);
    assert!(!budget.admits(stats, 1));
    assert_eq!(stats.elapsed_us, 100);
    assert_eq!(stats.slowest_cell_us, 80);
    assert_eq!(stats.oversized_cells, 0);
    let mut stats = cell_box::CellMountStats::default();
    budget.charge(&mut stats, 40, 120);
    assert!(!budget.admits(stats, 1));
    assert_eq!(stats.oversized_cells, 1);
}

#[test]
fn large_cell_preserves_source_order_and_rejects_an_invalid_final_chunk_atomically() {
    let (mut world, store, _) = budget_fixture();
    let mut file = cell(1, 0., 385, 10);
    let count = world.ecs.entity_count();
    file.entities[384].put(Hierarchy {
        parent: Some(999),
        order: 0,
    });
    assert!(world.mount_cell(&file, &store, TargetId(1)).is_err());
    assert_eq!(world.ecs.entity_count(), count);
    assert!(world.entity_for_source_id(CellId(1), 10).is_none());
    file.entities[384].put(Hierarchy {
        parent: Some(10),
        order: 0,
    });
    let mounted = world.mount_cell(&file, &store, TargetId(1)).unwrap();
    assert_eq!(mounted.len(), 385);
    let stats = world.streaming_state().unwrap().mount_stats;
    eprintln!(
        "385 rows preparation {} us, structural commit {} us",
        stats.prepare_us, stats.structure_us
    );
    for (row, &entity) in file.entities.iter().zip(&mounted) {
        assert_eq!(world.entity_for_source_id(CellId(1), row.id), Some(entity));
        assert_eq!(
            world
                .ecs
                .get::<crate::fileloader::ecs_asset::PersistentId>(entity)
                .unwrap()
                .0,
            row.id
        );
    }
    assert_eq!(
        world
            .ecs
            .get::<crate::ecs::ChildOf>(mounted[384])
            .unwrap()
            .parent(),
        mounted[0]
    );
}

#[test]
fn unmount_includes_dynamic_members_and_remount_validates_a_replaced_file() {
    let (mut world, store, mut lifecycle) = budget_fixture();
    step_world_streaming(&mut world, &store, &mut lifecycle);
    let dynamic = world.ecs.spawn(CellMembership(CellId(1))).id();
    let independent = world.ecs.spawn_empty().id();
    camera(&mut world, 150.);
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert!(!world.ecs.contains_entity(dynamic));
    assert!(world.ecs.contains_entity(independent));
    assert!(world.entity_for_source_id(CellId(1), 2).is_none());

    let mut invalid = cell(1, 0., 2, 2);
    invalid.local_offset.translation[0] = f32::NAN;
    store.upsert_cell(uid("cell-1"), Arc::new(invalid));
    camera(&mut world, 0.);
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert!(world.streaming_state().unwrap().cells[0].failure.is_some());
    assert!(world.entity_for_source_id(CellId(1), 2).is_none());
    store.upsert_cell(uid("cell-1"), Arc::new(cell(1, 0., 2, 2)));
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert!(world.entity_for_source_id(CellId(1), 2).is_some());
}

#[test]
fn cell_exit_preserves_reused_slots_and_runs_hooks_before_the_next_batch() {
    use crate::ecs::{ChildOf, Component, Entity, Resource};
    #[derive(Component)]
    struct Tracked;
    #[derive(Resource, Default)]
    struct Removed(Vec<Entity>);

    let (mut world, store, mut lifecycle) = budget_fixture();
    world.ecs.insert_resource(Removed::default());
    world
        .ecs
        .register_component_hooks::<Tracked>()
        .on_remove(|mut ecs, ctx| {
            ecs.resource_mut::<Removed>().0.push(ctx.entity);
        });
    step_world_streaming(&mut world, &store, &mut lifecycle);
    let old = world.entity_for_source_id(CellId(1), 2).unwrap();
    let slot = world.ecs.despawn_no_free(old).unwrap();
    world.ecs.spawn_at(slot, Tracked).unwrap();
    let root = world.entity_for_source_id(CellId(1), 3).unwrap();
    let child = world.ecs.spawn((Tracked, ChildOf(root))).id();
    let dynamic = world.ecs.spawn((Tracked, CellMembership(CellId(1)))).id();
    let view = &mut world.views[0];
    let main = view.main_camera;
    view.cameras.extend([slot, dynamic]);
    camera(&mut world, 150.);
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert!(world.ecs.contains_entity(slot));
    assert!(!world.ecs.contains_entity(root));
    assert!(!world.ecs.contains_entity(child));
    assert!(!world.ecs.contains_entity(dynamic));
    assert_eq!(world.views[0].cameras, [main, slot]);
    assert_eq!(world.ecs.resource::<Removed>().0, [child, dynamic]);
}

fn test_group() -> crate::fileloader::world_format::GroupDesc {
    crate::fileloader::world_format::GroupDesc {
        group_id: 7,
        center: [0.; 3],
        radius: 1.,
        metric: Default::default(),
        enter_threshold: 1.,
        exit_threshold: 2.,
        total_children: 4,
        proxy_cell: None,
        data_layers: vec![],
        parent_group_id: None,
    }
}

#[test]
fn sibling_exit_publishes_group_counts_before_hooks_and_flushes_each_removal() {
    use crate::ecs::{BevyChildren, ChildOf, Component, EcsWorld, Entity, Resource};
    #[derive(Component)]
    struct Tracked;
    #[derive(Resource, Default)]
    struct Events(Vec<(Entity, bool)>);

    let (mut world, store, mut lifecycle) = budget_fixture();
    let anchor = world.source_id_to_entity[&1];
    world.streaming_state_mut().unwrap().cells[0].placement = Some(anchor);
    let mut manifest = (*world.streaming_state().unwrap().manifest).clone();
    manifest.groups.push(test_group());
    let mut table = GroupResidencyTable::from_manifest(&manifest, &Default::default());
    table.get_mut(7).unwrap().ready_children = 4;
    world.ecs.insert_resource(table);
    world.ecs.insert_resource(Events::default());
    world
        .ecs
        .register_component_hooks::<Tracked>()
        .on_remove(|mut ecs, ctx| {
            assert_eq!(
                ecs.resource::<GroupResidencyTable>()
                    .get(7)
                    .unwrap()
                    .ready_children,
                1
            );
            let id = ctx.entity;
            ecs.resource_mut::<Events>().0.push((id, false));
            ecs.commands().queue(move |ecs: &mut EcsWorld| {
                assert!(!ecs.contains_entity(id));
                ecs.resource_mut::<Events>().0.push((id, true));
            });
        });
    let survivor = world.ecs.spawn(ChildOf(anchor)).id();
    let mut members = world
        .mount_cell(&cell(1, 0., 2, 2), &store, TargetId(1))
        .unwrap();
    members.push(
        world
            .ecs
            .spawn((ChildOf(anchor), CellMembership(CellId(1))))
            .id(),
    );
    for &entity in &members {
        let mut node = LodLeases {
            reported_ready_as_child: true,
            ..Default::default()
        };
        let lease =
            lifecycle.acquire_lease(uid("shared"), ResourceKind::Mesh, PRIORITY_NORMAL, false);
        node.leased_lods.push((0, vec![lease]));
        world
            .ecs
            .entity_mut(entity)
            .insert((Tracked, Lod::single(128., 1.), HlodMember(7), node));
    }
    members.reverse();
    assert_eq!(world.unmount_cell(CellId(1), Some(&mut lifecycle)), members);
    assert_eq!(
        world.ecs.get::<BevyChildren>(anchor).unwrap().to_vec(),
        [survivor]
    );
    assert_eq!(lifecycle.stats().active_leases, 0);
    let expected: Vec<_> = members
        .into_iter()
        .flat_map(|e| [(e, false), (e, true)])
        .collect();
    assert_eq!(world.ecs.resource::<Events>().0, expected);
}

#[test]
fn mounting_a_cell_updates_its_hierarchy_without_dirtying_unrelated_roots() {
    use crate::ecs::DetectChanges;
    let (mut world, store, _) = budget_fixture();
    let persistent = world.source_id_to_entity[&1];
    let changed = |w: &World| {
        w.ecs
            .entity(persistent)
            .get_ref::<WorldTransform>()
            .unwrap()
            .last_changed()
    };
    let before = changed(&world);
    world.ecs.increment_change_tick();
    let mut nested = cell(1, 2., 2, 2);
    nested.entities[1].put(Hierarchy {
        parent: Some(2),
        order: 0,
    });
    let spawned = world.mount_cell(&nested, &store, TargetId(1)).unwrap();
    let transform = world.ecs.get::<WorldTransform>(spawned[1]).unwrap();
    assert_eq!(transform.model.translation.x, 4.);
    assert_eq!(changed(&world), before);
}

#[test]
fn cell_box_and_level_reject_renamed_component_before_mount() {
    use crate::scene::components::{CellBox, Level};
    let (mut world, store, _) = budget_fixture();
    let mut file = cell(1, 0., 2, 2);
    let row = &mut file.entities[0];
    row.put(Level {
        scene: uid("old-placed-scene"),
        data_layers: vec!["night".into()],
    });
    row.put(CellBox::default());
    let canonical = row.clone();
    let value = row.components.remove("falx.level").unwrap();
    row.components.insert("falx.level_ref".into(), value);
    let mut authoring = crate::ecs::EcsWorld::new();
    let edited = authoring.spawn_empty().id();
    assert!(row.install(&mut authoring, edited).is_err());
    let count = world.ecs.entities().len();
    assert!(world.mount_cell(&file, &store, TargetId(1)).is_err());
    assert_eq!(world.ecs.entities().len(), count);
    canonical.install(&mut authoring, edited).unwrap();
    assert_eq!(Record::capture(&authoring, edited).unwrap(), canonical);
    file.entities[0] = canonical;
    let mounted = world.mount_cell(&file, &store, TargetId(1)).unwrap();
    let entity = mounted[0];
    assert_eq!(
        world.ecs.get::<Level>(entity).unwrap().scene,
        uid("old-placed-scene")
    );
    assert!(world.ecs.get::<CellBox>(entity).is_some());
    assert_eq!(
        world.ecs.get::<Level>(entity).unwrap().data_layers,
        ["night"]
    );
}

#[test]
fn prepared_cells_preserve_reflected_components_and_reject_partial_installs() {
    use crate::fileloader::cooked::{AnimatorData, CameraData, EnvironmentData, LightData};
    use crate::scene::components::{CameraSpec, DataLayersSpec};
    let (mut world, store, _) = budget_fixture();
    let mut file = cell(1, 2., 2, 2);
    file.local_offset.translation[0] = 17.;
    file.entities[0].put(CameraSpec::from(CameraData {
        is_main: false,
        ..Default::default()
    }));
    let row = &mut file.entities[1];
    row.put(CameraSpec::from(CameraData::default()));
    row.put(AnimatorData {
        clip: uid("walk"),
        speed: 0.5,
        playing: true,
        looping: false,
    });
    row.put(EnvironmentData::default());
    row.put(LightData::default());
    row.put(LoadModeSpec {
        mode: AssetLoadMode::OnDemand,
    });
    row.put(DataLayersSpec {
        layers: vec!["night".into()],
    });
    row.put(Hierarchy {
        parent: Some(2),
        order: 0,
    });
    let spawned = world.mount_cell(&file, &store, TargetId(1)).unwrap();
    use crate::scene::{Camera, Environment, Light, Name, TransformAnimator, Visibility};
    let ecs = &world.ecs;
    let [root, child] = spawned[..] else {
        panic!("missing Cell entities")
    };
    assert_eq!(ecs.get::<Pose>(root).unwrap().translation[0], 19.);
    assert_eq!(ecs.get::<Pose>(child).unwrap().translation[0], 2.);
    assert_eq!(ecs.get::<Name>(child).unwrap().0, "object3");
    assert!(ecs.get::<Visibility>(child).unwrap().0);
    for (entity, is_main) in [(root, false), (child, true)] {
        assert_eq!(ecs.get::<Camera>(entity).unwrap().target, TargetId(1));
        let captured = Record::capture(ecs, entity).unwrap();
        assert_eq!(captured.require::<CameraSpec>().unwrap().is_main, is_main);
    }
    assert_eq!(ecs.get::<Environment>(child), Some(&Environment::default()));
    assert_eq!(ecs.get::<Light>(child).unwrap().0, LightData::default());
    let animator = ecs.get::<TransformAnimator>(child).unwrap();
    assert_eq!(animator.clip.uid, uid("walk"));
    assert_eq!(animator.speed, 0.5);
    assert_eq!(
        ecs.get::<AssetLoadMode>(child),
        Some(&AssetLoadMode::OnDemand)
    );
    assert!(ecs.get::<crate::scene::DataLayerMembership>(root).is_none());
    assert!(ecs.get::<crate::scene::EntityAssetLeases>(root).is_none());
    assert_eq!(
        world
            .ecs
            .get::<WorldTransform>(spawned[1])
            .unwrap()
            .model
            .translation
            .x,
        21.
    );
    world.unmount_cell(CellId(1), None);
    for (key, field) in [
        ("falx.transform", "unknown"),
        ("falx.data_layers", "unknown"),
    ] {
        let mut broken = file.clone();
        broken.entities[1].components.get_mut(key).unwrap()[field] = serde_json::json!(123);
        assert!(broken.validate().is_err());
        assert!(world.mount_cell(&broken, &store, TargetId(1)).is_err());
        assert!(world.entity_for_source_id(CellId(1), 2).is_none());
    }
    let mut cycle = file.clone();
    cycle.entities[0].put(Hierarchy {
        parent: Some(3),
        order: 0,
    });
    assert!(cycle.validate().is_err());
    assert!(world.mount_cell(&cycle, &store, TargetId(1)).is_err());
    assert!(world.entity_for_source_id(CellId(1), 2).is_none());
}

#[test]
fn streaming_source_snapshot_is_scoped_to_one_scheduled_tick() {
    let (mut world, _, _) = budget_fixture();
    cell_box::begin_streaming_frame(&mut world);
    camera(&mut world, 50.);
    assert_eq!(cell_box::collect_streaming_sources(&mut world)[0].0[0], 0.);
    cell_box::end_streaming_frame(&mut world);
    assert_eq!(cell_box::collect_streaming_sources(&mut world)[0].0[0], 50.);
}

#[test]
fn partitioned_level_load_pin_and_nested_entity_holds_are_per_placement() {
    let (mut world, store, mut lifecycle) = fixture(AssetLoadMode::OnDemand);
    let east = world.source_id_to_entity[&1];
    let west = world.source_id_to_entity[&2];
    let manifest = WorldManifest {
        world_uid: uid("outpost"),
        name: "outpost".into(),
        lighting_path: Default::default(),
        post_process: Default::default(),
        spatial_axes: SpatialAxes::Xz,
        buckets: StreamingBucketConfig::default_buckets(),
        data_layers: vec![],
        persistent_cell: uid("cell-0"),
        cells: vec![desc(1, 0., 60), desc(2, 500., 920)],
        groups: vec![],
    };
    store.register_world_manifest(uid("outpost"), uid("manifest"));
    store.upsert_world_manifest(uid("manifest"), Arc::new(manifest));
    for cell in [
        cell(0, 0., 20, 1),
        cell(1, 0., 60, 21),
        cell(2, 500., 920, 81),
    ] {
        store.upsert_cell(uid(&cell.name), Arc::new(cell));
    }
    camera(&mut world, 500.);
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(lifecycle.stats().active_leases, 0);
    assert!(world.load_level(east));
    step_world_streaming(&mut world, &store, &mut lifecycle);
    let count = |world: &World| {
        world
            .active_cells()
            .map(|c| c.source_id_to_entity.len())
            .sum::<usize>()
    };
    assert_eq!(count(&world), 80);
    assert_eq!(world.ecs.query::<&Cell>().iter(&world.ecs).count(), 2);
    let a = world.resolve_instance_path(&[1, 1]).unwrap();
    let b = world.resolve_instance_path(&[1, 21]).unwrap();
    assert_eq!(world.resolve_file_entity(a, 21), Some(b));
    assert!(world.resolve_instance_path(&[2, 1]).is_none());
    assert!(lifecycle.entry(uid("cell-2"), ResourceKind::Cell).is_none());
    assert!(world.request_streaming(Some(west), StreamRequest::PinLevel(east), true));
    assert!(world.pin_level(east));
    assert!(world.unload_level(east));
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(count(&world), 1000);
    let c = world.resolve_instance_path(&[1, 81]).unwrap();
    assert!(world.pin_entity(c));
    assert!(world.unpin_level(east));
    assert!(!world.unpin_level(east));
    camera(&mut world, 0.);
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(count(&world), 1000);
    let children = |w: &World| {
        w.ecs
            .get::<crate::ecs::BevyChildren>(east)
            .unwrap()
            .to_vec()
    };
    let mut survivors = children(&world);
    let leaving = world.ecs.get::<crate::scene::CellMembership>(b).unwrap().0;
    survivors.retain(|&e| {
        world
            .ecs
            .get::<crate::scene::CellMembership>(e)
            .is_none_or(|m| m.0 != leaving)
    });
    assert!(world.request_streaming(Some(west), StreamRequest::PinLevel(east), false));
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(count(&world), 940);
    assert!(!world.ecs.contains_entity(b));
    assert_eq!(children(&world), survivors);
    assert_eq!(world.resolve_instance_path(&[1, 1]), Some(a));
    assert!(world.unpin_entity(c));
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(count(&world), 0);
    assert_eq!(lifecycle.stats().active_leases, 0);
    assert_eq!(world.ecs.query::<&Cell>().iter(&world.ecs).count(), 0);
    assert!(
        lifecycle
            .entry(uid("outpost"), ResourceKind::Scene)
            .is_none()
    );
}

#[test]
fn volume_declarations_follow_repeated_level_activity_and_detached_target() {
    use super::edit_residency::{EditAddress, ResidenceAction, ResidenceEdit};
    use crate::{
        binding::{BindingDeclaration, Resolved, TargetKey, VolumeBinding},
        environment::{EnvironmentSettings, WorldClock},
        fileloader::ecs_asset::FalxComponent,
        scene::{Light, SoftEntityRef, Volume, VolumeShape},
        volume::VolumeTarget,
    };
    let (mut world, store, _) = fixture(AssetLoadMode::Auto);
    let mut owner = entity(17, 0, 6.);
    owner.put(Volume::default());
    owner.put(VolumeShape::default());
    owner.put(EnvironmentSettings {
        hour: 17.,
        speed: 0.,
        ..Default::default()
    });
    owner.put(crate::scene::components::DataLayersSpec {
        layers: vec!["night".into()],
    });
    owner.put(VolumeBinding {
        declarations: vec![BindingDeclaration {
            target: SoftEntityRef::Local { source_id: 18 },
            group: "Light".into(),
            accepted: vec![TargetKey::new(Light::KEY, "intensity")],
            ..Default::default()
        }],
    });
    let mut target = entity(18, 1, 10.);
    target.put(Light(Default::default()));
    store.upsert_scene(
        uid("outpost"),
        Arc::new(SceneAsset {
            name: "outpost".into(),
            entities: vec![owner, target],
            ..Default::default()
        }),
    );
    let id = world.id;
    let west = world.source_id_to_entity[&2];
    world.volume_commands().set_speed(3600.).unwrap();
    camera(&mut world, 269.);
    let mut app = crate::application::Application::default();
    app.assets = store;
    app.worlds.insert(id, world);
    app.simulate(1.).unwrap();
    let w = app.worlds.get_mut(&id).unwrap();
    let east_lamp = w.resolve_instance_path(&[1, 18]).unwrap();
    assert!(!demand::active(&w.ecs, east_lamp));
    let slot = w
        .volumes()
        .table()
        .unwrap()
        .slot::<f32>("Light", "intensity")
        .unwrap();
    let handle = w
        .volume_commands()
        .acquire(Default::default(), VolumeTarget::World, "sun", 0, 1.)
        .unwrap();
    w.volume_commands().set(handle, slot, 42.).unwrap();
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&id).unwrap();
    assert!(w.ecs.get::<Resolved<Light>>(east_lamp).is_none());
    assert!(w.load_level(west));
    camera(w, 300.);
    app.simulate(1.).unwrap();
    let w = app.worlds.get_mut(&id).unwrap();
    assert_eq!(w.ecs.resource::<WorldClock>().hour(), 2.);
    let west_lamp = w.resolve_instance_path(&[2, 18]).unwrap();
    for lamp in [east_lamp, west_lamp] {
        assert_eq!(
            w.ecs.get::<Resolved<Light>>(lamp).unwrap().0.0.intensity,
            42.
        );
    }
    let east_owner = w.resolve_instance_path(&[1, 17]).unwrap();
    w.ecs
        .entity_mut(east_owner)
        .remove::<crate::scene::components::DataLayersSpec>();
    assert!(
        w.streaming_state_mut()
            .unwrap()
            .set_data_layer("night", false)
    );
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&id).unwrap();
    assert!(w.ecs.get::<Resolved<Light>>(west_lamp).is_none());
    assert!(w.ecs.get::<Resolved<Light>>(east_lamp).is_some());
    assert!(
        w.streaming_state_mut()
            .unwrap()
            .set_data_layer("night", true)
    );
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&id).unwrap();
    assert!(w.ecs.get::<Resolved<Light>>(west_lamp).is_some());
    let instance = w.instance_id;
    camera(w, 0.);
    assert!(app.dispatch(ResidenceEdit {
        world: id,
        instance,
        address: EditAddress {
            map: uid("outpost"),
            path: vec![1, 18]
        },
        change: 1,
        action: ResidenceAction::Detach,
    }));
    app.simulate(1.).unwrap();
    let w = app.worlds.get_mut(&id).unwrap();
    assert!(w.ecs.get::<CellMembership>(east_lamp).is_none());
    assert!(w.ecs.get::<Resolved<Light>>(east_lamp).is_none());
    assert!(w.ecs.get::<Resolved<Light>>(west_lamp).is_some());
    camera(w, 300.);
    app.simulate(1.).unwrap();
    let w = &app.worlds[&id];
    assert_eq!(w.resolve_instance_path(&[1, 18]), Some(east_lamp));
    assert_eq!(
        w.ecs
            .get::<Resolved<Light>>(east_lamp)
            .unwrap()
            .0
            .0
            .intensity,
        42.
    );
    assert_eq!(w.ecs.resource::<WorldClock>().hour(), 4.);
}

#[test]
fn mounted_files_mount_revision_and_reverse_lookup_track_mounts_unmounts_and_forgets() {
    let mut world = World::new(WorldId(1));
    let store = AssetStore::default();
    let rev0 = world.mount_revision();

    let mut mounted_ids = Vec::new();
    for c in 1..=5u32 {
        let mut ents = Vec::new();
        for j in 0..3u32 {
            let sid = c * 100 + j;
            let mut r = Record::new(sid);
            r.put(DisplayName {
                value: format!("c{c}_e{j}"),
            });
            r.put(Hierarchy {
                parent: None,
                order: j,
            });
            r.put(Pose::default());
            ents.push(r);
        }
        let cell_asset = CellAsset {
            name: format!("cell_{c}"),
            cell_id: CellId(c),
            entities: ents,
            ..Default::default()
        };
        let spawned = world.mount_cell(&cell_asset, &store, TargetId(1)).unwrap();
        mounted_ids.push(spawned);
    }
    let rev1 = world.mount_revision();
    assert!(rev1 > rev0);

    // O(1) reverse lookup resolves every entity across all 5 mounted cells.
    for c in 1..=5u32 {
        for j in 0..3u32 {
            let sid = c * 100 + j;
            let expected = mounted_ids[(c - 1) as usize][j as usize];
            assert_eq!(world.resolve_instance_path(&[sid]), Some(expected));
            assert_eq!(
                world.resolve_file_entity(mounted_ids[0][0], sid),
                Some(expected)
            );
        }
    }

    // Unmount cell 3: mount_revision increments and cell 3 entities disappear.
    world.unmount_cell(CellId(3), None);
    let rev2 = world.mount_revision();
    assert!(rev2 > rev1);
    for j in 0..3u32 {
        assert_eq!(world.resolve_instance_path(&[300 + j]), None);
    }
    assert_eq!(world.resolve_instance_path(&[200]), Some(mounted_ids[1][0]));

    // Remount cell 3: new entity handles resolve properly.
    let mut remount_ents = Vec::new();
    for j in 0..3u32 {
        let mut r = Record::new(300 + j);
        r.put(DisplayName {
            value: format!("c3_re_{j}"),
        });
        r.put(Hierarchy {
            parent: None,
            order: j,
        });
        r.put(Pose::default());
        remount_ents.push(r);
    }
    let remounted = world
        .mount_cell(
            &CellAsset {
                name: "cell_3".into(),
                cell_id: CellId(3),
                entities: remount_ents,
                ..Default::default()
            },
            &store,
            TargetId(1),
        )
        .unwrap();
    let rev3 = world.mount_revision();
    assert!(rev3 > rev2);
    for j in 0..3u32 {
        assert_eq!(
            world.resolve_instance_path(&[300 + j]),
            Some(remounted[j as usize])
        );
    }

    // Despawn one entity in cell 2: mount_revision increments and only that entity is gone.
    world.despawn_entity_tree(mounted_ids[1][1], None);
    let rev4 = world.mount_revision();
    assert!(rev4 > rev3);
    assert_eq!(world.resolve_instance_path(&[201]), None);
    assert_eq!(world.resolve_instance_path(&[200]), Some(mounted_ids[1][0]));
    assert_eq!(world.resolve_instance_path(&[202]), Some(mounted_ids[1][2]));
}
