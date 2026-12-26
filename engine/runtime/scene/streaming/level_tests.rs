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
        lod_range: 200.,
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
            .w_axis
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
            .w_axis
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
        section_id: CellId(id),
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
            persistent_section: uid("cell-0"),
            sections: vec![desc(1, 0., 60)],
            groups: vec![],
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
    use crate::scene::{
        LocalTransform,
        components::{CellBoxMode, CellBoxSpec},
    };
    let store = AssetStore::default();
    let mut lifecycle = AssetLifecycleManager::default();
    let mut root = entity(1, 0, 0.);
    root.put(CellBoxSpec {
        mode: CellBoxMode::Manual,
        load_range: Some(100.),
        unload_range: Some(120.),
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
        entities: vec![root, anchor],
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
    let player = world
        .ecs
        .spawn((
            StreamingSource::default(),
            LocalTransform(Default::default()),
        ))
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
    world
        .ecs
        .get_mut::<LocalTransform>(player)
        .unwrap()
        .0
        .translation = [121., 0., 0.];
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(world.source_id_to_entity.len(), 2);
    assert_eq!(lifecycle.stats().active_leases, 0);
}
fn desc(id: u32, x: f32, n: u32) -> CellDesc {
    CellDesc {
        section_id: CellId(id),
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
        section_uid: uid(&format!("cell-{id}")),
        entity_count: n,
        estimated_gpu_bytes: 0,
    }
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
        persistent_section: uid("cell-0"),
        sections: vec![desc(1, 0., 60), desc(2, 500., 920)],
        groups: vec![],
    };
    store.register_world_manifest(uid("outpost"), uid("manifest"));
    store.upsert_world_manifest(uid("manifest"), Arc::new(manifest));
    for cell in [
        cell(0, 0., 20, 1),
        cell(1, 0., 60, 21),
        cell(2, 500., 920, 81),
    ] {
        store.upsert_section(uid(&cell.name), Arc::new(cell));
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
    assert!(
        lifecycle
            .entry(uid("cell-2"), ResourceKind::Section)
            .is_none()
    );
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
    assert!(world.request_streaming(Some(west), StreamRequest::PinLevel(east), false));
    step_world_streaming(&mut world, &store, &mut lifecycle);
    assert_eq!(count(&world), 940);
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
