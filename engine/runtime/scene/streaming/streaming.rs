//! Scene streaming subsystem: numeric distance bucketing math, 3-tier dependency analysis,
//! `Cell` mount/unmount scheduler, unified `falx.lod` & multi-level HLOD atomic cut,
//! and shared operations for the application frame schedule.

mod activity;
pub(crate) use activity::Activity;
pub use activity::{ActivityStats, StreamingActivity, StreamingActivitySystem, active};
mod cell_install;
mod cell_models;
pub use cell_install::{DeliverMap, MapDelivery};
pub use cell_models::{install_cell_models, install_source_model};
pub(crate) use cell_models::{install_placed_cell_models, install_source_revision};
pub mod cell_box;
pub mod demand;
pub mod dependency;
pub mod edit_residency;
pub mod groups;
pub mod level;
#[cfg(test)]
mod level_tests;
pub mod lod_cut;
pub mod partition_math;
pub(crate) mod source;
mod spatial;
#[cfg(test)]
mod spatial_tests;

/// A preloaded Level may be mounted before its contents participate in playback.
/// Entities without this gate are active.
#[derive(crate::ecs::Component, Clone, Copy, Debug, PartialEq, Eq)]
#[component(summary_tick)]
#[require(StreamingActivity)]
pub struct LevelActivity(pub bool);

/// Authoring-domain activity is independent of the owning file's lifetime.
#[derive(crate::ecs::Component, Clone, Copy, Debug, PartialEq, Eq)]
#[component(summary_tick)]
#[require(StreamingActivity)]
pub struct SourceActivity(pub bool);

pub use cell_box::{
    CellMembership, CellMountBudget, CellMountStats, CellRuntime, CellStatus, ColumnMountStats,
    DataLayerMembership, PRIORITY_CRITICAL, PRIORITY_HIGH, PRIORITY_LOW, PRIORITY_NORMAL,
    StreamingSource, StreamingStepOutput, WorldStreamingState, begin_streaming_frame,
    end_streaming_frame, step_cells,
};
pub use level::{
    ActiveCell, Cell, ColumnRequest, DeliverColumns, LevelStatus, ResidenceReceipt, StreamRequest,
};
pub use lod_cut::{
    EntityAssetLeases, GroupResidencyState, GroupResidencyTable, HlodMember, HlodProxy, Lod,
    LodLeases, LodState, MeshRenderFlags, WorldBounds, step_lod_residency_and_cut,
};
pub use partition_math::{cell_coord_for_position, select_bucket_index, tightened_ranges};

use crate::scene::World;
use crate::{residency::AssetLifecycleManager, scene::AssetStore};

/// The exclusive file systems need to borrow their own query state together
/// with the rest of the World. Leave the resource entity in its archetype and
/// move only the box, including across the evaluation/commit barrier.
#[derive(crate::ecs::Resource)]
struct Scratch<T: Send + Sync + 'static>(Option<Box<T>>);

impl<T: Send + Sync + 'static> Scratch<T> {
    fn take(ecs: &mut crate::ecs::EcsWorld) -> Option<Box<T>> {
        ecs.get_resource_or_insert_with(|| Self(None)).0.take()
    }

    fn put(ecs: &mut crate::ecs::EcsWorld, work: Box<T>) {
        ecs.resource_mut::<Self>().0 = Some(work);
    }
}

pub(crate) fn step_domains(world: &mut World) {
    source::step_domains(world);
}

pub(crate) use cell_box::{commit_cells, evaluate_cells};
pub(crate) use level::{commit_levels, evaluate_levels};

/// Standalone counterpart to the application streaming schedule.
pub fn step_world_streaming(
    world: &mut World,
    store: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
) -> StreamingStepOutput {
    if world.column_directory(world.root_scene_uid()).is_some() {
        world.retain_root_files(store, lifecycle);
    }
    let previous_store = world.ecs.remove_resource::<AssetStore>();
    let previous_life = world.ecs.remove_resource::<AssetLifecycleManager>();
    world.ecs.insert_resource(store.clone());
    world.ecs.insert_resource(std::mem::take(lifecycle));
    begin_streaming_frame(world);
    *lifecycle = world.ecs.remove_resource().unwrap();
    world.ecs.remove_resource::<AssetStore>();
    if let Some(store) = previous_store {
        world.ecs.insert_resource(store);
    }
    if let Some(life) = previous_life {
        world.ecs.insert_resource(life);
    }
    step_domains(world);
    evaluate_levels(world);
    commit_levels(world, store, lifecycle);
    evaluate_cells(world);
    let out = commit_cells(world, store, lifecycle);
    step_lod_residency_and_cut(world, store, lifecycle);
    demand::reconcile_standalone(world, store, lifecycle);
    end_streaming_frame(world);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::Application;
    use crate::fileloader::{
        cooked::{MeshRendererData, RenderBundle, SceneAsset},
        ecs_asset::Record,
        uid::{AssetUid, ResourceKind},
        world_format::{
            CellAsset, CellDesc, CellId, DataLayerDef, GroupDesc, LodMetric, SpatialAxes,
            StreamingBucketConfig, WorldManifest,
        },
    };
    use crate::foundation::{CameraPose, TargetId, Transform, ViewId, WorldId};
    use crate::render::{RenderScene, extract_world_delta};
    use crate::residency::{AssetBudgetConfig, AssetLoadMode, GpuResidencyEvent, LifecycleAction};
    use crate::scene::{
        Camera, Visibility,
        components::{
            DataLayersSpec, DisplayName, Hierarchy, LoadModeSpec, LodLevelSpec, LodSpec,
            MeshRendererSpec, Pose, Visible,
        },
    };
    use std::sync::Arc;

    fn drawn(world: &World, entity: crate::ecs::Entity) -> bool {
        world.ecs.get::<Visibility>(entity).is_none_or(|v| v.0)
            && world
                .ecs
                .get::<lod_cut::MeshBinding>(entity)
                .is_some_and(|b| b.is_visible())
    }

    fn make_world_fixture() -> (
        World,
        AssetStore,
        AssetLifecycleManager,
        CellAsset,
        CellAsset,
        CellAsset,
        [AssetUid; 5],
    ) {
        let store = AssetStore::default();
        let lifecycle = AssetLifecycleManager::new(AssetBudgetConfig {
            soft_vram_bytes: 100 * 1024 * 1024,
            hard_vram_bytes: 200 * 1024 * 1024,
            soft_cpu_bytes: 100 * 1024 * 1024,
            hard_cpu_bytes: 200 * 1024 * 1024,
            grace_ttl_frames: 5,
            max_evictions_per_frame: 32,
        });

        let prop_mesh = AssetUid::deterministic("stream.t", "prop_64m");
        let lod0_mesh = AssetUid::deterministic("stream.t", "bldg_lod0");
        let lod1_mesh = AssetUid::deterministic("stream.t", "bldg_lod1");
        let lod2_mesh = AssetUid::deterministic("stream.t", "bldg_lod2");
        let proxy_mesh = AssetUid::deterministic("stream.t", "bldg_proxy");

        let cell0_uid = AssetUid::deterministic("stream.t", "cell0");
        let cell64_uid = AssetUid::deterministic("stream.t", "cell64");
        let cell256_uid = AssetUid::deterministic("stream.t", "cell256");
        let cell1024_uid = AssetUid::deterministic("stream.t", "cell1024");

        // Cell 1: 64m prop bucket
        let prop_rec = RenderBundle {
            id: 1,
            parent: None,
            name: "Prop64".into(),
            transform: Transform::default(),
            visible: true,
            mesh_renderer: Some(MeshRendererData {
                material_overrides: vec![],
                mesh: prop_mesh,
                cast_shadow: true,
                receive_shadow: true,
                render_layer_mask: 1,
            }),
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .record(0);
        let cell64 = CellAsset {
            models: Default::default(),
            cell_id: CellId(1),
            name: "bucket_64m".into(),
            local_offset: Transform::default(),
            entities: vec![prop_rec],
            asset_summary: vec![],
        };

        // Cell 2: 200m 3-LOD building in 256m bucket (parent_group = 10, entry_lod = 2)
        let mut bldg_rec = Record::new(1);
        bldg_rec.put(DisplayName {
            value: "Building200".into(),
        });
        bldg_rec.put(Hierarchy {
            parent: None,
            order: 0,
        });
        bldg_rec.put(Pose {
            translation: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        bldg_rec.put(Visible { value: true });
        bldg_rec.put(
            serde_json::from_value::<MeshRendererSpec>(serde_json::json!({
                "mesh":lod0_mesh
            }))
            .unwrap(),
        );
        bldg_rec.put(LodSpec {
            lod_range: Some(200.0),
            distance_scale: 1.,
            metric: LodMetric::Distance,
            hysteresis_ratio: 0.1,
            preload_margin_ratio: 0.15,
            levels: vec![
                LodLevelSpec { threshold: 40.0 },
                LodLevelSpec { threshold: 100.0 },
                LodLevelSpec { threshold: 200.0 },
            ],
            entry_lod: 2,
            represents_group: None,
            parent_group: Some(10),
            split_threshold: None,
            bounds_override: None,
        });
        bldg_rec.put(DataLayersSpec {
            layers: vec!["city".into()],
        });
        let info = crate::scene::assets::fallback_cube_mesh().geometry_info();
        let model = crate::scene::components::MeshDefinition::from_geometries(
            "world",
            1,
            lod0_mesh,
            &[lod0_mesh, lod1_mesh, lod2_mesh],
            bldg_rec.read::<LodSpec>().unwrap().as_ref(),
            |_| Some(&info),
        )
        .unwrap();
        let cell256 = CellAsset {
            models: [(lod0_mesh, model)].into(),
            cell_id: CellId(2),
            name: "bucket_256m".into(),
            local_offset: Transform::default(),
            entities: vec![bldg_rec],
            asset_summary: vec![],
        };

        // Cell 3: 800m distant HLOD in 1024m bucket (represents_group = 10)
        let mut proxy_rec = Record::new(1);
        proxy_rec.put(DisplayName {
            value: "Proxy800".into(),
        });
        proxy_rec.put(Hierarchy {
            parent: None,
            order: 0,
        });
        proxy_rec.put(Pose {
            translation: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        proxy_rec.put(Visible { value: true });
        proxy_rec.put(MeshRendererSpec {
            material_overrides: vec![],
            mesh: proxy_mesh,
            cast_shadow: false,
            receive_shadow: false,
            render_layer_mask: 1,
        });
        proxy_rec.put(LodSpec {
            lod_range: Some(800.0),
            distance_scale: 1.,
            metric: LodMetric::Distance,
            hysteresis_ratio: 0.1,
            preload_margin_ratio: 0.15,
            levels: vec![],
            entry_lod: 0,
            represents_group: Some(10),
            parent_group: None,
            split_threshold: Some(200.0),
            bounds_override: Some(([0.0; 3], 10.0)),
        });
        let cell1024 = CellAsset {
            models: Default::default(),
            cell_id: CellId(3),
            name: "bucket_1024m".into(),
            local_offset: Transform::default(),
            entities: vec![proxy_rec],
            asset_summary: vec![],
        };

        let manifest = WorldManifest {
            world_uid: AssetUid::deterministic("stream.t", "world"),
            name: "StreamWorld".into(),
            lighting_path: Default::default(),
            post_process: Default::default(),
            spatial_axes: SpatialAxes::Xz,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![DataLayerDef {
                id: 1,
                name: "city".into(),
                default_active: true,
            }],
            persistent_cell: cell0_uid,
            cells: vec![
                CellDesc {
                    cell_id: CellId(1),
                    label: "b64".into(),
                    bucket_range: 64.0,
                    cell_coord: [0, 0, 0],
                    aabb_min: [-2.0; 3],
                    aabb_max: [2.0; 3],
                    load_range: 80.0,
                    unload_range: 96.0,
                    always_loaded: false,
                    is_manual: false,
                    data_layers: vec![],
                    cell_uid: cell64_uid,
                    entity_count: 1,
                    estimated_gpu_bytes: 16_000,
                },
                CellDesc {
                    cell_id: CellId(2),
                    label: "b256".into(),
                    bucket_range: 256.0,
                    cell_coord: [0, 0, 0],
                    aabb_min: [-5.0; 3],
                    aabb_max: [5.0; 3],
                    load_range: 232.0,
                    unload_range: 264.0,
                    always_loaded: false,
                    is_manual: false,
                    data_layers: vec![1],
                    cell_uid: cell256_uid,
                    entity_count: 1,
                    estimated_gpu_bytes: 512_000,
                },
                CellDesc {
                    cell_id: CellId(3),
                    label: "b1024".into(),
                    bucket_range: 1024.0,
                    cell_coord: [0, 0, 0],
                    aabb_min: [-5.0; 3],
                    aabb_max: [5.0; 3],
                    load_range: 896.0,
                    unload_range: 992.0,
                    always_loaded: false,
                    is_manual: false,
                    data_layers: vec![],
                    cell_uid: cell1024_uid,
                    entity_count: 1,
                    estimated_gpu_bytes: 32_000,
                },
            ],
            groups: vec![GroupDesc {
                group_id: 10,
                center: [0.0; 3],
                radius: 10.0,
                metric: LodMetric::Distance,
                enter_threshold: 200.0,
                exit_threshold: 220.0,
                total_children: 1,
                proxy_cell: Some(CellId(3)),
                data_layers: vec![1],
                parent_group_id: None,
            }],
        };

        let mut world = World::from_scene_asset(
            WorldId(1),
            &SceneAsset::default(),
            &store,
            1280,
            720,
            TargetId(1),
            ViewId(1),
        )
        .unwrap();
        world.init_world_streaming(manifest);

        (
            world,
            store,
            lifecycle,
            cell64,
            cell256,
            cell1024,
            [prop_mesh, lod0_mesh, lod1_mesh, lod2_mesh, proxy_mesh],
        )
    }

    fn set_cam_distance(world: &mut World, dist: f32) {
        let cam = world.views[0].main_camera;
        if let Some(mut c) = world.ecs.get_mut::<Camera>(cam) {
            c.pose = CameraPose {
                eye: [0.0, 0.0, dist],
                look_at: [0.0, 0.0, 0.0],
                fov_y: 0.8,
                near: 0.1,
                far: 2000.0,
            };
        }
    }

    #[test]
    fn timeline_64m_vs_200m_3lod_vs_800m_hlod_walk_in_and_out() {
        let (mut world, store, mut lifecycle, cell64, cell256, cell1024, meshes) =
            make_world_fixture();
        let [_prop_mesh, lod0_mesh, lod1_mesh, lod2_mesh, proxy_mesh] = meshes;
        let cell64_uid = AssetUid::deterministic("stream.t", "cell64");
        let cell256_uid = AssetUid::deterministic("stream.t", "cell256");
        let cell1024_uid = AssetUid::deterministic("stream.t", "cell1024");

        // 800m: ONLY 1024m HLOD box is requested/mounted; 256m & 64m stay Unloaded.
        set_cam_distance(&mut world, 800.0);
        let out = step_world_streaming(&mut world, &store, &mut lifecycle);
        assert_eq!(out.cells_to_request, vec![(CellId(3), cell1024_uid)]);
        store.upsert_cell(cell1024_uid, Arc::new(cell1024));
        let out = step_world_streaming(&mut world, &store, &mut lifecycle);
        assert_eq!(out.cells_mounted, vec![CellId(3)]);
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: proxy_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 32_000,
        });
        step_world_streaming(&mut world, &store, &mut lifecycle);

        let proxy_e = world.entity_for_source_id(CellId(3), 1).unwrap();
        assert!(drawn(&world, proxy_e));
        assert_eq!(
            world.ecs.get::<Visibility>(proxy_e),
            Some(&Visibility(true))
        );
        assert!(
            !world
                .ecs
                .get::<crate::scene::MeshRenderer>(proxy_e)
                .unwrap()
                .cast_shadow(),
            "MeshRenderFlags must preserve cast_shadow=false on HLOD"
        );
        assert_eq!(
            world
                .ecs
                .resource::<WorldStreamingState>()
                .cell_status(CellId(2)),
            Some(CellStatus::Unloaded)
        );
        assert_eq!(
            world
                .ecs
                .resource::<WorldStreamingState>()
                .cell_status(CellId(1)),
            Some(CellStatus::Unloaded)
        );

        // 230m: 256m box mounts (Stage 2), ONLY LOD2 is leased (64m box & LOD0/LOD1 = 0 requests).
        set_cam_distance(&mut world, 230.0);
        let out = step_world_streaming(&mut world, &store, &mut lifecycle);
        assert_eq!(out.cells_to_request, vec![(CellId(2), cell256_uid)]);
        store.upsert_cell(cell256_uid, Arc::new(cell256));
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert!(lifecycle.entry(lod2_mesh, ResourceKind::Mesh).is_some());
        assert!(lifecycle.entry(lod1_mesh, ResourceKind::Mesh).is_none());
        assert!(lifecycle.entry(lod0_mesh, ResourceKind::Mesh).is_none());

        // 200m with LOD2 GpuReady: atomic flip HLOD(false) -> Building LOD2(true).
        set_cam_distance(&mut world, 200.0);
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: lod2_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 128_000,
        });
        step_world_streaming(&mut world, &store, &mut lifecycle);
        let bldg_e = world.entity_for_source_id(CellId(2), 1).unwrap();
        assert_eq!(
            world.ecs.get::<Visibility>(proxy_e),
            Some(&Visibility(true))
        );
        assert!(!drawn(&world, proxy_e));
        assert!(drawn(&world, bldg_e));
        assert_eq!(
            world.ecs.get::<LodState>(bldg_e).unwrap().active_lod(),
            Some(2)
        );

        // 50m -> 35m: 64m box mounts; LOD0 preloads and becomes active once GpuReady.
        set_cam_distance(&mut world, 50.0);
        store.upsert_cell(cell64_uid, Arc::new(cell64));
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert!(lifecycle.entry(lod0_mesh, ResourceKind::Mesh).is_some());
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: lod1_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 256_000,
        });
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: lod0_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 512_000,
        });
        set_cam_distance(&mut world, 35.0);
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert_eq!(
            world.ecs.get::<LodState>(bldg_e).unwrap().active_lod(),
            Some(0)
        );

        // 120m retreat: Building stays on LOD2, while LOD0 & LOD1 leases release and evict after TTL.
        set_cam_distance(&mut world, 120.0);
        lifecycle.set_frame(10);
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert_eq!(
            world.ecs.get::<LodState>(bldg_e).unwrap().active_lod(),
            Some(2)
        );
        assert_eq!(
            lifecycle
                .entry(lod0_mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count,
            0
        );
        assert_eq!(
            lifecycle
                .entry(lod1_mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count,
            0
        );
        assert!(
            lifecycle
                .entry(lod2_mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count
                > 0
        );
        let evicted = lifecycle.pump_evictions(20);
        assert!(evicted.contains(&(lod0_mesh, ResourceKind::Mesh)));
        assert!(evicted.contains(&(lod1_mesh, ResourceKind::Mesh)));
        assert!(!evicted.contains(&(lod2_mesh, ResourceKind::Mesh)));

        // 320m retreat: HLOD returns atomically, 256m box unmounts cleanly with zero RenderScene residue.
        let mut rscene = RenderScene::new(WorldId(1));
        rscene
            .apply_delta(extract_world_delta(&mut world, &store))
            .unwrap();
        assert!(rscene.transforms.contains_key(&bldg_e));

        set_cam_distance(&mut world, 320.0);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        let out = step_cells(&mut world, &store, &mut lifecycle);
        assert!(out.cells_unmounted.contains(&CellId(2)));
        assert!(drawn(&world, proxy_e));
        assert_eq!(
            world.ecs.get::<Visibility>(proxy_e),
            Some(&Visibility(true))
        );
        rscene
            .apply_delta(extract_world_delta(&mut world, &store))
            .unwrap();
        assert!(!rscene.transforms.contains_key(&bldg_e));
    }

    #[test]
    fn delayed_async_load_boundary_jitter_and_proxy_eviction_have_zero_hole_or_flicker() {
        let (mut world, store, mut lifecycle, _cell64, cell256, cell1024, meshes) =
            make_world_fixture();
        let [_prop_mesh, _lod0, _lod1, lod2_mesh, proxy_mesh] = meshes;
        let cell256_uid = AssetUid::deterministic("stream.t", "cell256");
        let cell1024_uid = AssetUid::deterministic("stream.t", "cell1024");

        store.upsert_cell(cell1024_uid, Arc::new(cell1024));
        store.upsert_cell(cell256_uid, Arc::new(cell256));

        set_cam_distance(&mut world, 500.0);
        step_world_streaming(&mut world, &store, &mut lifecycle);
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: proxy_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 32_000,
        });
        step_world_streaming(&mut world, &store, &mut lifecycle);

        set_cam_distance(&mut world, 190.0);
        step_cells(&mut world, &store, &mut lifecycle);
        let proxy_e = world.entity_for_source_id(CellId(3), 1).unwrap();
        let bldg_e = world.entity_for_source_id(CellId(2), 1).unwrap();

        for frame in 1..=30u64 {
            lifecycle.set_frame(frame);
            step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
            let p_vis = drawn(&world, proxy_e);
            let b_vis = drawn(&world, bldg_e);
            assert!(
                p_vis && !b_vis,
                "frame {frame}: HLOD must hold until LOD2 GpuReady"
            );
        }
        let stats = world.ecs.resource::<lod_cut::BindingStats>();
        assert_eq!(
            stats.mesh_changed, 0,
            "a pending stationary cut is not a new demand"
        );

        lifecycle.set_frame(31);
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: lod2_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 128_000,
        });
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        assert!(!drawn(&world, proxy_e));
        assert!(drawn(&world, bldg_e));

        for (i, dist) in [202.0, 199.0, 215.0, 205.0, 219.0, 198.0]
            .into_iter()
            .enumerate()
        {
            lifecycle.set_frame(32 + i as u64);
            set_cam_distance(&mut world, dist);
            step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
            let p_vis = drawn(&world, proxy_e);
            let b_vis = drawn(&world, bldg_e);
            assert!(
                !p_vis && b_vis,
                "jitter at {dist}m must not flicker back to HLOD"
            );
        }

        lifecycle.on_gpu_event(GpuResidencyEvent::Evicted {
            uid: proxy_mesh,
            kind: ResourceKind::Mesh,
        });

        set_cam_distance(&mut world, 300.0);
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        let out = step_cells(&mut world, &store, &mut lifecycle);
        assert!(
            out.cells_unmounted.is_empty(),
            "must hold detail box while HLOD reloads"
        );
        assert!(drawn(&world, bldg_e));
        assert!(!drawn(&world, proxy_e));
        assert!(
            world
                .ecs
                .resource::<GroupResidencyTable>()
                .get(10)
                .unwrap()
                .wants_proxy_reload
        );

        let actions = lifecycle.drain_actions();
        assert!(actions.iter().any(|a| matches!(
            a,
            LifecycleAction::RequestLoad { uid, kind: ResourceKind::Mesh, .. }
                if *uid == proxy_mesh
        )));
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: proxy_mesh,
            kind: ResourceKind::Mesh,
            version: 2,
            vram_bytes: 32_000,
        });
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        let out = step_cells(&mut world, &store, &mut lifecycle);
        assert!(drawn(&world, proxy_e));
        assert!(out.cells_unmounted.contains(&CellId(2)));
    }

    #[test]
    fn pin_and_unpin_recompute_hlod_without_camera_or_readiness_changes() {
        let (mut world, store, mut lifecycle, _, detail, proxy, meshes) = make_world_fixture();
        store.upsert_cell(
            AssetUid::deterministic("stream.t", "cell1024"),
            Arc::new(proxy),
        );
        store.upsert_cell(
            AssetUid::deterministic("stream.t", "cell256"),
            Arc::new(detail),
        );
        set_cam_distance(&mut world, 230.);
        for uid in [meshes[3], meshes[4]] {
            lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
                uid,
                kind: ResourceKind::Mesh,
                version: 1,
                vram_bytes: 1024,
            });
        }
        for _ in 0..4 {
            step_world_streaming(&mut world, &store, &mut lifecycle);
        }
        let coarse = world.entity_for_source_id(CellId(3), 1).unwrap();
        let fine = world.entity_for_source_id(CellId(2), 1).unwrap();
        assert!(drawn(&world, coarse) && !drawn(&world, fine));
        for (count, split) in [(1, true), (0, false)] {
            world
                .ecs
                .resource_mut::<GroupResidencyTable>()
                .get_mut(10)
                .unwrap()
                .manual_pin_count = count;
            step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
            assert_eq!(drawn(&world, coarse), !split);
            assert_eq!(drawn(&world, fine), split);
            assert_eq!(world.ecs.get::<Visibility>(coarse), Some(&Visibility(true)));
        }
    }

    #[test]
    fn two_level_chained_hlod_zero_flicker_split_collapse_and_midlevel_recovery() {
        let store = AssetStore::default();
        let mut lifecycle = AssetLifecycleManager::default();
        let fine_a_mesh = AssetUid::deterministic("hlod2", "fine_a");
        let fine_b_mesh = AssetUid::deterministic("hlod2", "fine_b");
        let hlod0_mesh = AssetUid::deterministic("hlod2", "hlod0");
        let hlod1_mesh = AssetUid::deterministic("hlod2", "hlod1");
        let cell0_uid = AssetUid::deterministic("hlod2", "cell0");
        let cell_fine_uid = AssetUid::deterministic("hlod2", "cell_fine");
        let cell_hlod0_uid = AssetUid::deterministic("hlod2", "cell_hlod0");
        let cell_hlod1_uid = AssetUid::deterministic("hlod2", "cell_hlod1");

        let make_lod_rec = |id: u32, name: &str, mesh: AssetUid, lod: LodSpec| {
            let mut r = Record::new(id);
            r.put(DisplayName { value: name.into() });
            r.put(Hierarchy {
                parent: None,
                order: id - 1,
            });
            r.put(Pose {
                translation: [0.0; 3],
                rotation: [0.0; 3],
                scale: [1.0; 3],
            });
            r.put(Visible { value: true });
            r.put(MeshRendererSpec {
                material_overrides: vec![],
                mesh,
                cast_shadow: true,
                receive_shadow: true,
                render_layer_mask: 1,
            });
            r.put(lod);
            r
        };

        // Group 100 (HLOD1, split at 300m, exit at 330m) -> Group 10 (HLOD0, split at 120m, exit at 132m) -> fine_a & fine_b
        let cell_fine = CellAsset {
            models: Default::default(),
            cell_id: CellId(1),
            name: "fine".into(),
            local_offset: Transform::default(),
            entities: vec![
                make_lod_rec(
                    1,
                    "FineA",
                    fine_a_mesh,
                    LodSpec {
                        lod_range: Some(120.0),
                        parent_group: Some(10),
                        ..LodSpec::default()
                    },
                ),
                make_lod_rec(
                    2,
                    "FineB",
                    fine_b_mesh,
                    LodSpec {
                        lod_range: Some(120.0),
                        parent_group: Some(10),
                        ..LodSpec::default()
                    },
                ),
            ],
            asset_summary: vec![],
        };
        let cell_hlod0 = CellAsset {
            models: Default::default(),
            cell_id: CellId(2),
            name: "hlod0".into(),
            local_offset: Transform::default(),
            entities: vec![make_lod_rec(
                1,
                "Hlod0Cluster",
                hlod0_mesh,
                LodSpec {
                    lod_range: Some(300.0),
                    represents_group: Some(10),
                    parent_group: Some(100),
                    split_threshold: Some(120.0),
                    bounds_override: Some(([0.0; 3], 15.0)),
                    ..LodSpec::default()
                },
            )],
            asset_summary: vec![],
        };
        let cell_hlod1 = CellAsset {
            models: Default::default(),
            cell_id: CellId(3),
            name: "hlod1".into(),
            local_offset: Transform::default(),
            entities: vec![make_lod_rec(
                1,
                "Hlod1District",
                hlod1_mesh,
                LodSpec {
                    lod_range: Some(900.0),
                    represents_group: Some(100),
                    parent_group: None,
                    split_threshold: Some(300.0),
                    bounds_override: Some(([0.0; 3], 40.0)),
                    ..LodSpec::default()
                },
            )],
            asset_summary: vec![],
        };

        store.upsert_cell(cell_fine_uid, Arc::new(cell_fine));
        store.upsert_cell(cell_hlod0_uid, Arc::new(cell_hlod0));
        store.upsert_cell(cell_hlod1_uid, Arc::new(cell_hlod1));

        let manifest = WorldManifest {
            world_uid: AssetUid::deterministic("hlod2", "world"),
            name: "TwoLevelHlod".into(),
            lighting_path: Default::default(),
            post_process: Default::default(),
            spatial_axes: SpatialAxes::Xz,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![],
            persistent_cell: cell0_uid,
            cells: vec![
                CellDesc {
                    cell_id: CellId(1),
                    label: "fine".into(),
                    bucket_range: 128.0,
                    cell_coord: [0, 0, 0],
                    aabb_min: [-5.0; 3],
                    aabb_max: [5.0; 3],
                    load_range: 160.0,
                    unload_range: 190.0,
                    always_loaded: false,
                    is_manual: false,
                    data_layers: vec![],
                    cell_uid: cell_fine_uid,
                    entity_count: 2,
                    estimated_gpu_bytes: 0,
                },
                CellDesc {
                    cell_id: CellId(2),
                    label: "hlod0".into(),
                    bucket_range: 512.0,
                    cell_coord: [0, 0, 0],
                    aabb_min: [-10.0; 3],
                    aabb_max: [10.0; 3],
                    load_range: 360.0,
                    unload_range: 420.0,
                    always_loaded: false,
                    is_manual: false,
                    data_layers: vec![],
                    cell_uid: cell_hlod0_uid,
                    entity_count: 1,
                    estimated_gpu_bytes: 0,
                },
                CellDesc {
                    cell_id: CellId(3),
                    label: "hlod1".into(),
                    bucket_range: 1024.0,
                    cell_coord: [0, 0, 0],
                    aabb_min: [-20.0; 3],
                    aabb_max: [20.0; 3],
                    load_range: 950.0,
                    unload_range: 1050.0,
                    always_loaded: false,
                    is_manual: false,
                    data_layers: vec![],
                    cell_uid: cell_hlod1_uid,
                    entity_count: 1,
                    estimated_gpu_bytes: 0,
                },
            ],
            // Deliberately supply child group (10) BEFORE parent group (100) to test topological order!
            groups: vec![
                GroupDesc {
                    group_id: 10,
                    center: [0.0; 3],
                    radius: 15.0,
                    metric: LodMetric::Distance,
                    enter_threshold: 120.0,
                    exit_threshold: 132.0,
                    total_children: 2,
                    proxy_cell: Some(CellId(2)),
                    data_layers: vec![],
                    parent_group_id: Some(100),
                },
                GroupDesc {
                    group_id: 100,
                    center: [0.0; 3],
                    radius: 40.0,
                    metric: LodMetric::Distance,
                    enter_threshold: 300.0,
                    exit_threshold: 330.0,
                    total_children: 1,
                    proxy_cell: Some(CellId(3)),
                    data_layers: vec![],
                    parent_group_id: None,
                },
            ],
        };

        let mut world = World::from_scene_asset(
            WorldId(1),
            &SceneAsset::default(),
            &store,
            1280,
            720,
            TargetId(1),
            ViewId(1),
        )
        .unwrap();
        world.init_world_streaming(manifest);

        let vis_of = |w: &World, cell: CellId, id: u32| -> bool {
            w.entity_for_source_id(cell, id)
                .is_some_and(|e| drawn(w, e))
        };

        // 1. 700m: Only HLOD1 visible.
        set_cam_distance(&mut world, 700.0);
        step_world_streaming(&mut world, &store, &mut lifecycle);
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: hlod1_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 16_000,
        });
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert!(vis_of(&world, CellId(3), 1));
        assert!(!vis_of(&world, CellId(2), 1));

        // 2. 280m (< 300m): HLOD0 mounts but not yet GpuReady -> HLOD1 MUST still hold!
        set_cam_distance(&mut world, 280.0);
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert!(vis_of(&world, CellId(3), 1));
        assert!(!vis_of(&world, CellId(2), 1));

        // 3. HLOD0 hits GpuReady -> atomic swap HLOD1(false) -> HLOD0(true)!
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: hlod0_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 32_000,
        });
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert!(!vis_of(&world, CellId(3), 1));
        assert!(vis_of(&world, CellId(2), 1));

        // 4. 100m (< 120m): FineA ready, FineB NOT ready yet -> HLOD0 MUST still hold (zero partial hole)!
        set_cam_distance(&mut world, 100.0);
        step_world_streaming(&mut world, &store, &mut lifecycle);
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: fine_a_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 64_000,
        });
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert!(!vis_of(&world, CellId(3), 1));
        assert!(vis_of(&world, CellId(2), 1));
        assert!(!vis_of(&world, CellId(1), 1));
        assert!(!vis_of(&world, CellId(1), 2));

        // 5. FineB hits GpuReady -> atomic swap HLOD0(false) -> FineA & FineB(true)!
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: fine_b_mesh,
            kind: ResourceKind::Mesh,
            version: 1,
            vram_bytes: 64_000,
        });
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert!(!vis_of(&world, CellId(3), 1));
        assert!(!vis_of(&world, CellId(2), 1));
        assert!(vis_of(&world, CellId(1), 1));
        assert!(vis_of(&world, CellId(1), 2));

        // 6. Evict HLOD1 while HLOD0 stays GpuReady, then jump directly to 400m (> both exits):
        //    Group 100 holds split (awaiting HLOD1 reload) while Group 10 collapses cleanly to HLOD0!
        lifecycle.on_gpu_event(GpuResidencyEvent::Evicted {
            uid: hlod1_mesh,
            kind: ResourceKind::Mesh,
        });
        set_cam_distance(&mut world, 400.0);
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert!(!vis_of(&world, CellId(3), 1));
        assert!(
            vis_of(&world, CellId(2), 1),
            "HLOD0 must step in cleanly while HLOD1 reloads"
        );
        assert!(!vis_of(&world, CellId(1), 1));
        assert!(!vis_of(&world, CellId(1), 2));

        // 7. HLOD1 finishes reload -> atomic collapse HLOD0(false) -> HLOD1(true)!
        lifecycle.on_gpu_event(GpuResidencyEvent::Ready {
            uid: hlod1_mesh,
            kind: ResourceKind::Mesh,
            version: 2,
            vram_bytes: 16_000,
        });
        step_world_streaming(&mut world, &store, &mut lifecycle);
        assert!(vis_of(&world, CellId(3), 1));
        assert!(!vis_of(&world, CellId(2), 1));
        assert!(!vis_of(&world, CellId(1), 1));
    }

    #[test]
    fn always_loaded_cell_box_loads_and_stays_resident_at_any_distance() {
        let store = AssetStore::default();
        let mut lifecycle = AssetLifecycleManager::default();
        let cell0_uid = AssetUid::deterministic("alw", "cell0");
        let cell_alw_uid = AssetUid::deterministic("alw", "cell_alw");
        let mesh_uid = AssetUid::deterministic("alw", "landmark");

        let cell_alw = CellAsset {
            models: Default::default(),
            cell_id: CellId(1),
            name: "ManualAlwaysLoaded".into(),
            local_offset: Transform::default(),
            entities: vec![
                RenderBundle {
                    id: 1,
                    parent: None,
                    name: "Landmark".into(),
                    transform: Transform::default(),
                    visible: true,
                    mesh_renderer: Some(MeshRendererData {
                        material_overrides: vec![],
                        mesh: mesh_uid,
                        cast_shadow: true,
                        receive_shadow: true,
                        render_layer_mask: 1,
                    }),
                    light: None,
                    camera: None,
                    environment: None,
                    animator: None,
                }
                .record(0),
            ],
            asset_summary: vec![],
        };
        store.upsert_cell(cell_alw_uid, Arc::new(cell_alw));

        let manifest = WorldManifest {
            world_uid: AssetUid::deterministic("alw", "world"),
            name: "AlwaysLoadedWorld".into(),
            lighting_path: Default::default(),
            post_process: Default::default(),
            spatial_axes: SpatialAxes::Xz,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![],
            persistent_cell: cell0_uid,
            cells: vec![CellDesc {
                cell_id: CellId(1),
                label: "ManualAlwaysLoaded".into(),
                bucket_range: 64.0,
                cell_coord: [0, 0, 0],
                aabb_min: [-2.0; 3],
                aabb_max: [2.0; 3],
                load_range: 64.0,
                unload_range: 80.0,
                always_loaded: true,
                is_manual: true,
                data_layers: vec![],
                cell_uid: cell_alw_uid,
                entity_count: 1,
                estimated_gpu_bytes: 0,
            }],
            groups: vec![],
        };

        let mut world = World::from_scene_asset(
            WorldId(1),
            &SceneAsset::default(),
            &store,
            640,
            480,
            TargetId(1),
            ViewId(1),
        )
        .unwrap();
        world.init_world_streaming(manifest);

        // Camera 5000m away -> always_loaded box STILL mounts immediately and stays mounted!
        set_cam_distance(&mut world, 5000.0);
        let out = step_world_streaming(&mut world, &store, &mut lifecycle);
        assert_eq!(out.cells_mounted, vec![CellId(1)]);
        assert!(world.entity_for_source_id(CellId(1), 1).is_some());

        // Second step at 5000m -> remains resident (never unmounts).
        let out2 = step_world_streaming(&mut world, &store, &mut lifecycle);
        assert!(out2.cells_unmounted.is_empty());
        assert!(world.entity_for_source_id(CellId(1), 1).is_some());
    }

    #[test]
    fn hidden_auto_entity_skips_heavy_leases_until_visible_and_load_scene_reclaims_old_assets() {
        let mut app = Application::default();
        let hidden_mesh = AssetUid::deterministic("stream.vis", "hidden_codex");
        let always_mesh = AssetUid::deterministic("stream.vis", "always_hero");
        let scene_a_mesh = AssetUid::deterministic("stream.vis", "scene_a_prop");
        let shared_mesh = AssetUid::deterministic("stream.vis", "shared_cross_map");

        let fallback = Arc::new(crate::scene::assets::fallback_cube_mesh());
        for u in [hidden_mesh, always_mesh, scene_a_mesh, shared_mesh] {
            app.assets.upsert_mesh(u, Arc::clone(&fallback));
        }

        let mut hidden_rec = RenderBundle {
            id: 1,
            parent: None,
            name: "HiddenCodex".into(),
            transform: Transform::default(),
            visible: false,
            mesh_renderer: Some(MeshRendererData {
                material_overrides: vec![],
                mesh: hidden_mesh,
                cast_shadow: true,
                receive_shadow: true,
                render_layer_mask: 1,
            }),
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .record(0);
        hidden_rec.put(LoadModeSpec {
            mode: AssetLoadMode::Auto,
        });

        let mut always_rec = RenderBundle {
            id: 2,
            parent: None,
            name: "AlwaysHero".into(),
            transform: Transform::default(),
            visible: false,
            mesh_renderer: Some(MeshRendererData {
                material_overrides: vec![],
                mesh: always_mesh,
                cast_shadow: true,
                receive_shadow: true,
                render_layer_mask: 1,
            }),
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .record(1);
        always_rec.put(LoadModeSpec {
            mode: AssetLoadMode::AlwaysResident,
        });

        let visible_rec = RenderBundle {
            id: 3,
            parent: None,
            name: "SceneAProp".into(),
            transform: Transform::default(),
            visible: true,
            mesh_renderer: Some(MeshRendererData {
                material_overrides: vec![],
                mesh: scene_a_mesh,
                cast_shadow: true,
                receive_shadow: true,
                render_layer_mask: 1,
            }),
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .record(2);

        let scene_a = SceneAsset {
            name: "SceneA".into(),
            entities: vec![hidden_rec, always_rec, visible_rec],
            ..Default::default()
        };

        app.lifecycle.preload_group(
            "cross_map",
            &[(shared_mesh, ResourceKind::Mesh)],
            PRIORITY_HIGH,
            true,
        );
        app.load_scene_asset(&scene_a, 640, 480).unwrap();
        app.frame(0.016).unwrap();

        assert!(
            app.lifecycle
                .entry(hidden_mesh, ResourceKind::Mesh)
                .is_none()
        );
        assert_eq!(
            app.lifecycle
                .entry(always_mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count,
            1
        );
        assert_eq!(
            app.lifecycle
                .entry(scene_a_mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count,
            1
        );

        let hidden_e = app.worlds[&WorldId(1)].source_id_to_entity[&1];
        app.worlds
            .get_mut(&WorldId(1))
            .unwrap()
            .ecs
            .get_mut::<Visibility>(hidden_e)
            .unwrap()
            .0 = true;
        app.frame(0.016).unwrap();
        assert_eq!(
            app.lifecycle
                .entry(hidden_mesh, ResourceKind::Mesh)
                .unwrap()
                .ref_count,
            1
        );

        app.load_scene_asset(&SceneAsset::default(), 640, 480)
            .unwrap();
        assert!(!app.assets.is_resident(ResourceKind::Mesh, scene_a_mesh));
        assert!(!app.assets.is_resident(ResourceKind::Mesh, hidden_mesh));
        assert!(!app.assets.is_resident(ResourceKind::Mesh, always_mesh));
        assert!(app.assets.is_resident(ResourceKind::Mesh, shared_mesh));
        let gpu_evictions = app.drain_gpu_evictions();
        assert!(gpu_evictions.contains(&(scene_a_mesh, ResourceKind::Mesh)));
    }
}
