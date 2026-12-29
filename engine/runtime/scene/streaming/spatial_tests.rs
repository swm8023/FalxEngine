use super::*;
use crate::{
    fileloader::{
        cooked::{
            CellAsset, CellDesc, CellId, DataLayerDef, SpatialAxes, StreamingBucketConfig,
            WorldManifest,
        },
        uid::AssetUid,
    },
    foundation::{TargetId, ViewId, WorldId},
    scene::Camera,
};
use std::sync::Arc;

#[test]
fn sparse_layer_membership_follows_domain_edits_without_crossing_files() {
    use crate::scene::components::{CellBox, CellBoxMode, DataLayersSpec};
    let (mut w, _, _) = fixture();
    let domain = w
        .ecs
        .spawn((
            CellMembership(CellId(1)),
            CellBox {
                data_layers: vec!["shops".into()],
                load_range: Some(2.),
                mode: CellBoxMode::Manual,
                ..Default::default()
            },
        ))
        .id();
    let neutral = w.ecs.spawn(CellMembership(CellId(1))).id();
    let child = w.ecs.spawn(CellMembership(CellId(1))).id();
    let leaf = w.ecs.spawn(CellMembership(CellId(1))).id();
    let nested = w.ecs.spawn(CellMembership(CellId(2))).id();
    w.set_parent(leaf, child).unwrap();
    w.set_parent(child, domain).unwrap();
    w.set_parent(nested, child).unwrap();
    source::install_domains(&mut w, &[leaf, child, neutral, domain]);
    assert_eq!(
        w.ecs.get::<DataLayerMembership>(leaf).unwrap().layer_ids,
        [7]
    );
    assert_eq!(
        w.ecs.get::<SourceActivity>(leaf),
        Some(&SourceActivity(false))
    );
    assert!(w.ecs.get::<DataLayerMembership>(nested).is_none());
    w.ecs.clear_trackers();
    w.set_parent(child, neutral).unwrap();
    source::step_domains(&mut w);
    for e in [neutral, child, leaf, nested] {
        assert!(w.ecs.get::<DataLayerMembership>(e).is_none());
        assert!(w.ecs.get::<SourceActivity>(e).is_none());
    }
    w.ecs.clear_trackers();
    w.ecs.entity_mut(neutral).insert(DataLayersSpec {
        layers: vec!["shops".into()],
    });
    source::step_domains(&mut w);
    assert_eq!(
        w.ecs.get::<DataLayerMembership>(leaf).unwrap().layer_ids,
        [7]
    );
    w.ecs.clear_trackers();
    w.ecs.entity_mut(neutral).remove::<DataLayersSpec>();
    source::step_domains(&mut w);
    assert!(w.ecs.get::<DataLayerMembership>(leaf).is_none());
}

fn uid(i: u32) -> AssetUid {
    AssetUid::deterministic("spatial.test", &i.to_string())
}

fn file(i: u32) -> CellAsset {
    CellAsset {
        name: format!("cell-{i}"),
        cell_id: CellId(i),
        ..Default::default()
    }
}

fn fixture() -> (World, AssetStore, AssetLifecycleManager) {
    let store = AssetStore::default();
    let manifest = WorldManifest {
        world_uid: uid(9999),
        name: "city".into(),
        lighting_path: Default::default(),
        post_process: Default::default(),
        spatial_axes: SpatialAxes::Xz,
        buckets: StreamingBucketConfig::default_buckets(),
        data_layers: vec![DataLayerDef {
            id: 7,
            name: "shops".into(),
            default_active: true,
        }],
        persistent_cell: uid(0),
        cells: (1..=1024)
            .map(|id| {
                let x = (id - 1) as f32 * 64.;
                CellDesc {
                    cell_id: CellId(id),
                    label: format!("cell-{id}"),
                    bucket_range: 64.,
                    cell_coord: [0; 3],
                    aabb_min: [x - 1., -1., -1.],
                    aabb_max: [x + 1., 1., 1.],
                    load_range: 16.,
                    unload_range: 24.,
                    always_loaded: false,
                    is_manual: false,
                    data_layers: vec![7],
                    cell_uid: uid(id),
                    entity_count: 0,
                    estimated_gpu_bytes: 0,
                }
            })
            .collect(),
        groups: vec![],
    };
    let mut w = World::from_world_manifest(
        WorldId(1),
        manifest,
        &file(0),
        &store,
        640,
        480,
        TargetId(1),
        ViewId(1),
    )
    .unwrap();
    move_eye(&mut w, 0.);
    (w, store, Default::default())
}

fn move_eye(world: &mut World, x: f32) {
    world
        .ecs
        .get_mut::<Camera>(world.views[0].main_camera)
        .unwrap()
        .pose
        .eye = [x, 500., 0.];
}

#[test]
fn pinned_live_cell_keeps_entities_across_layer_activation_changes() {
    use crate::fileloader::ecs_asset::Record;
    use crate::scene::{LocalTransform, Name, components::Hierarchy};
    let (mut w, store, mut lifecycle) = fixture();
    let mut asset = file(1);
    let mut row = Record::new(1);
    row.put(Name("shop".into()));
    row.put(LocalTransform(Default::default()));
    row.put(Hierarchy {
        parent: None,
        order: 0,
    });
    asset.entities.push(row);
    store.upsert_cell(uid(1), Arc::new(asset));
    assert!(w.pin_cell(CellId(1)));
    step_world_streaming(&mut w, &store, &mut lifecycle);
    let e = w.entity_for_source_id(CellId(1), 1).unwrap();
    assert!(w.ecs.get::<LevelActivity>(e).is_none());
    for active in [false, true, false, true] {
        w.streaming_state_mut()
            .unwrap()
            .set_data_layer("shops", active);
        let changes = step_world_streaming(&mut w, &store, &mut lifecycle);
        assert_eq!(changes, StreamingStepOutput::default());
        assert_eq!(w.entity_for_source_id(CellId(1), 1), Some(e));
        assert_eq!(demand::active(&w.ecs, e), active);
        assert_eq!(w.active_cells().count(), usize::from(active));
    }
}

#[test]
fn stationary_cells_handle_receipts_without_repeating_distance_queries() {
    let (mut w, store, mut lifecycle) = fixture();
    let state = w.streaming_state().unwrap();
    assert!(std::ptr::eq(
        &*state.cells()[0].desc,
        &state.manifest.cells[0]
    ));
    let first = step_world_streaming(&mut w, &store, &mut lifecycle);
    assert_eq!(first.cells_to_request, [(CellId(1), uid(1))]);
    assert!(w.streaming_state().unwrap().mount_stats.distance_tests < 24);
    let payload = Arc::new(file(1));
    let old = Arc::downgrade(&payload);
    store.upsert_cell(uid(1), payload);
    let second = step_world_streaming(&mut w, &store, &mut lifecycle);
    assert_eq!(second.cells_mounted, [CellId(1)]);
    assert_eq!(w.streaming_state().unwrap().mount_stats.distance_tests, 0);
    step_world_streaming(&mut w, &store, &mut lifecycle);
    let stats = w.streaming_state().unwrap().mount_stats;
    assert_eq!(stats.candidate_cells, 0);
    assert_eq!(stats.distance_tests, 0);
    move_eye(&mut w, 21.);
    assert!(
        step_world_streaming(&mut w, &store, &mut lifecycle)
            .cells_unmounted
            .is_empty()
    );
    move_eye(&mut w, 64. * 1023.);
    let out = step_world_streaming(&mut w, &store, &mut lifecycle);
    assert_eq!(out.cells_unmounted, [CellId(1)]);
    assert_eq!(out.cells_to_request, [(CellId(1024), uid(1024))]);
    assert!(store.evict_uid(crate::fileloader::uid::ResourceKind::Cell, uid(1)));
    assert!(old.upgrade().is_none());
    w.streaming_state_mut().unwrap().camera_streaming_enabled = false;
    let out = step_world_streaming(&mut w, &store, &mut lifecycle);
    assert_eq!(out.cells_to_cancel, [(CellId(1024), uid(1024))]);
    assert_eq!(lifecycle.stats().active_leases, 0);
}

#[test]
fn stationary_scope_changes_revisit_ranges_layers_and_pins() {
    let (mut w, store, mut lifecycle) = fixture();
    move_eye(&mut w, 32.);
    store.upsert_cell(uid(1), Arc::new(file(1)));
    store.upsert_cell(uid(800), Arc::new(file(800)));
    step_world_streaming(&mut w, &store, &mut lifecycle);
    w.streaming_state_mut().unwrap().global_radius_scale = 2.;
    let out = step_world_streaming(&mut w, &store, &mut lifecycle);
    assert_eq!(out.cells_mounted, [CellId(1)]);
    assert_eq!(out.cells_to_request, [(CellId(2), uid(2))]);
    w.streaming_state_mut()
        .unwrap()
        .set_data_layer("shops", false);
    let out = step_world_streaming(&mut w, &store, &mut lifecycle);
    assert_eq!(out.cells_unmounted, [CellId(1)]);
    assert_eq!(out.cells_to_cancel, [(CellId(2), uid(2))]);
    w.streaming_state_mut().unwrap().pin_cell(CellId(800));
    assert_eq!(
        step_world_streaming(&mut w, &store, &mut lifecycle).cells_mounted,
        [CellId(800)]
    );
    assert_eq!(w.active_cells().count(), 0);
    w.streaming_state_mut().unwrap().unpin_cell(CellId(800));
    assert_eq!(
        step_world_streaming(&mut w, &store, &mut lifecycle).cells_unmounted,
        [CellId(800)]
    );
    w.streaming_state_mut()
        .unwrap()
        .set_data_layer("shops", true);
    assert_eq!(
        step_world_streaming(&mut w, &store, &mut lifecycle).cells_mounted,
        [CellId(1)]
    );
    w.streaming_state_mut()
        .unwrap()
        .force_unload_cell(CellId(1));
    assert_eq!(
        step_world_streaming(&mut w, &store, &mut lifecycle).cells_unmounted,
        [CellId(1)]
    );
    w.streaming_state_mut()
        .unwrap()
        .clear_force_unload(CellId(1));
    assert_eq!(
        step_world_streaming(&mut w, &store, &mut lifecycle).cells_mounted,
        [CellId(1)]
    );
}

#[test]
fn saved_directory_can_reassign_layers_and_rebuild_hlod_without_reopening() {
    use crate::fileloader::world_format::{GroupDesc, LodMetric};
    let (mut w, store, mut lifecycle) = fixture();
    let mut next = (*w.streaming_state().unwrap().manifest).clone();
    w.streaming_state_mut()
        .unwrap()
        .set_data_layer("shops", false);
    next.data_layers[0].id = 12;
    next.data_layers.push(DataLayerDef {
        name: "night".into(),
        id: 7,
        default_active: true,
    });
    next.groups.push(GroupDesc {
        group_id: 9,
        parent_group_id: None,
        center: [0.; 3],
        radius: 1.,
        metric: LodMetric::Distance,
        enter_threshold: 5.,
        exit_threshold: 8.,
        total_children: 2,
        proxy_cell: Some(CellId(333)),
        data_layers: vec![12],
    });
    let entity = w.ecs.spawn(DataLayerMembership { layer_ids: vec![7] }).id();
    w.publish_edit_directory(Arc::new(next.clone())).unwrap();
    assert!(w.streaming_state().unwrap().manifest.groups.is_empty());
    step_world_streaming(&mut w, &store, &mut lifecycle);
    let state = w.streaming_state().unwrap();
    assert!(!state.is_data_layer_active("shops") && state.is_data_layer_active("night"));
    assert_eq!(
        w.ecs.get::<DataLayerMembership>(entity).unwrap().layer_ids,
        [12]
    );
    assert!(
        !w.group_residency_mut()
            .unwrap()
            .get(9)
            .unwrap()
            .data_layer_active
    );
    next.groups.clear();
    w.publish_edit_directory(Arc::new(next)).unwrap();
    step_world_streaming(&mut w, &store, &mut lifecycle);
    assert!(w.group_residency_mut().unwrap().get(9).is_none());
}

#[test]
fn proxy_requests_survive_idle_frames_without_full_cell_traversal() {
    use crate::ecs::DetectChanges;
    use crate::fileloader::world_format::{GroupDesc, LodMetric};
    let (mut w, store, mut lifecycle) = fixture();
    move_eye(&mut w, -1000.);
    let mut group = GroupResidencyState::from_desc(
        &GroupDesc {
            group_id: 9,
            parent_group_id: None,
            center: [0.; 3],
            radius: 1.,
            metric: LodMetric::Distance,
            enter_threshold: 5.,
            exit_threshold: 8.,
            total_children: 2,
            proxy_cell: Some(CellId(333)),
            data_layers: vec![],
        },
        &Default::default(),
    );
    group.is_split = true;
    group.wants_proxy_reload = true;
    w.group_residency_mut().unwrap().states.push(group);
    assert_eq!(
        step_cells(&mut w, &store, &mut lifecycle).cells_to_request,
        [(CellId(333), uid(333))]
    );
    store.upsert_cell(uid(333), Arc::new(file(333)));
    assert_eq!(
        step_cells(&mut w, &store, &mut lifecycle).cells_mounted,
        [CellId(333)]
    );
    assert_eq!(w.streaming_state().unwrap().mount_stats.distance_tests, 0);
    w.ecs.clear_trackers();
    step_cells(&mut w, &store, &mut lifecycle);
    assert_eq!(w.streaming_state().unwrap().mount_stats.candidate_cells, 0);
    assert!(
        !w.ecs
            .get_resource_ref::<GroupResidencyTable>()
            .unwrap()
            .is_changed()
    );
    w.group_residency_mut().unwrap().states[0].wants_proxy_reload = false;
    assert_eq!(
        step_cells(&mut w, &store, &mut lifecycle).cells_unmounted,
        [CellId(333)]
    );
    assert_eq!(lifecycle.stats().active_leases, 0);
}

#[test]
fn max_scope_and_late_receipts_return_to_empty_idle_work() {
    let (mut w, store, mut lifecycle) = fixture();
    w.streaming_state_mut().unwrap().camera_streaming_enabled = false;
    w.streaming_state_mut().unwrap().load_all_override = true;
    let first = step_world_streaming(&mut w, &store, &mut lifecycle);
    assert_eq!(first.cells_to_request.len(), 1024);
    assert_eq!(
        w.streaming_state().unwrap().mount_stats.candidate_cells,
        1024
    );
    w.streaming_state_mut().unwrap().load_all_override = false;
    let cancel = step_world_streaming(&mut w, &store, &mut lifecycle);
    assert_eq!(cancel.cells_to_cancel.len(), 1024);
    assert_eq!(lifecycle.stats().active_leases, 0);
    store.upsert_cell(uid(333), Arc::new(file(333)));
    assert_eq!(
        step_world_streaming(&mut w, &store, &mut lifecycle),
        StreamingStepOutput::default()
    );
    assert_eq!(
        w.streaming_state().unwrap().mount_stats,
        CellMountStats::default()
    );
    assert_eq!(w.mounted_cells().count(), 0);
}

#[test]
fn level_range_index_updates_bounds_and_stops_testing_stationary_sources() {
    use crate::scene::components::{LevelSpec, LodSpec};
    let (mut w, store, mut lifecycle) = fixture();
    let anchors: Vec<_> = (0..256)
        .map(|index| {
            w.ecs
                .spawn((
                    LevelSpec {
                        scene: uid(10_000 + index),
                        data_layers: vec![],
                    },
                    LodSpec {
                        lod_range: Some(32.),
                        bounds_override: Some(([index as f32 * 128., 500., 0.], 0.)),
                        ..Default::default()
                    },
                ))
                .id()
        })
        .collect();
    step_world_streaming(&mut w, &store, &mut lifecycle);
    assert!(w.ecs.get::<LevelStatus>(anchors[0]).unwrap().requested);
    assert!(
        w.streaming_state()
            .unwrap()
            .mount_stats
            .level_distance_tests
            < 16
    );
    step_world_streaming(&mut w, &store, &mut lifecycle);
    let stats = w.streaming_state().unwrap().mount_stats;
    assert_eq!(stats.level_distance_tests, 0);
    assert_eq!(stats.level_candidates, 1);
    w.ecs
        .get_mut::<LodSpec>(anchors[0])
        .unwrap()
        .bounds_override = Some(([0., 0., 0.], 0.));
    w.ecs
        .get_mut::<LodSpec>(anchors[100])
        .unwrap()
        .bounds_override = Some(([0., 500., 0.], 0.));
    step_world_streaming(&mut w, &store, &mut lifecycle);
    assert!(!w.ecs.get::<LevelStatus>(anchors[0]).unwrap().requested);
    assert!(w.ecs.get::<LevelStatus>(anchors[100]).unwrap().requested);
    assert!(
        w.streaming_state()
            .unwrap()
            .mount_stats
            .level_distance_tests
            < 16
    );
    w.ecs.entity_mut(anchors[100]).remove::<LevelSpec>();
    w.ecs.entity_mut(anchors[101]).remove::<LevelSpec>();
    w.streaming_state_mut().unwrap().camera_streaming_enabled = false;
    step_world_streaming(&mut w, &store, &mut lifecycle);
    assert_eq!(lifecycle.stats().active_leases, 0);
    assert!(w.ecs.get::<LevelStatus>(anchors[100]).is_none());
    assert!(w.ecs.get::<LevelStatus>(anchors[101]).is_none());
}
