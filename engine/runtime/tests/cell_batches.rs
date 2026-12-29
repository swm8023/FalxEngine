//! Production registrations and typed installation, independent of the map builder.
use falx_runtime::{
    ecs::{ColumnWrite, EcsWorld},
    fileloader::{
        cooked::{CameraData, LightKind, UiHitTestMode, UiWidgetDef},
        ecs_asset::{FalxComponent, Record, Registry},
        uid::AssetUid,
        world_format::{
            CellId,
            cell_codec::Purpose,
            columns::{Batch, CellColumns, Column, pack_fixed, scene_registry},
        },
    },
    foundation::{Result, TargetId},
    residency::AssetLoadMode,
    scene::{
        AssetStore, CellMembership, WorldTransform,
        components::{
            self,
            columns::{PreparedScene, ScenePlacement},
            *,
        },
        hierarchy,
    },
};

#[test]
fn every_persistent_component_has_a_versioned_scene_column() -> Result<()> {
    let registry = scene_registry()?;
    for (&key, source) in &components::registry().0 {
        let output = registry.get(key)?;
        assert_eq!(source.version, output.version, "{key}");
        assert!(output.column.is_some(), "{key} missing schema");
    }
    Ok(())
}

fn row(id: u32) -> Record {
    let mut r = Record::new(id);
    r.put(Name(format!("row {id}")));
    r.put(Visibility(id % 2 == 1));
    r.put(Pose {
        translation: [id as f32, 0., 0.],
        ..Default::default()
    });
    r
}

fn batch(reg: &Registry, rows: &[&Record], links: &[[u32; 2]]) -> Result<Batch<'static>> {
    let mut batch = Batch::from_records(reg, rows)?;
    batch
        .columns
        .push(Column::new(Hierarchy::KEY, pack_fixed(links)?));
    Ok(batch)
}

fn file(batches: Vec<Batch<'static>>) -> CellColumns<'static> {
    CellColumns {
        owner: AssetUid::generate(7, 1),
        uid: AssetUid::generate(7, 2),
        cell_id: CellId(4),
        local_offset: Pose::default(),
        name: "standalone".into(),
        dependencies: vec![],
        shared: vec![],
        batches,
    }
}

#[test]
fn edit_columns_match_component_capture_including_main_camera_ui_and_markers() -> Result<()> {
    let registry = scene_registry()?;
    let mut r = row(3);
    r.put(LightSpec {
        kind: LightKind::Rect,
        rect_size: [2., 3.],
        ..Default::default()
    });
    r.put(CameraSpec::from(CameraData::default()));
    r.put(BakedLightOccluder::default());
    r.put(PlanarReflection {
        plane: [0., 1., 0., -3.],
    });
    r.put(EditorOnly {});
    r.put(LoadModeSpec {
        mode: AssetLoadMode::AlwaysResident,
    });
    r.put(DataLayers {
        layers: vec!["day".into(), "夜晚".into()],
    });
    r.put(CellBox {
        mode: CellBoxMode::Manual,
        data_layers: vec!["blocks".into()],
        ..Default::default()
    });
    r.put(Layout {
        value: Default::default(),
    });
    r.put(Widget {
        value: UiWidgetDef::RadioGroup {
            selected: "选择".into(),
        },
    });
    r.put(Border {
        value: Default::default(),
    });
    r.put(Outline {
        value: Default::default(),
    });
    r.put(Background {
        value: [0., 0.5, 1., 1.],
    });
    r.put(Stacking {
        z_index: -2,
        global_z_index: Some(-3),
    });
    r.put(HitTest {
        mode: UiHitTestMode::PassThrough,
    });
    let raw = file(vec![batch(&registry, &[&r], &[[0, 8]])?]).encode(&registry)?;
    let mut world = EcsWorld::new();
    let store = AssetStore::default();
    let mut placement = ScenePlacement::new(CellId(22), &store);
    placement.target = TargetId(71);
    let mut result = PreparedScene::decode("edit", &raw, &registry, Purpose::Edit, "pc")?
        .stage(&mut world, placement)?;
    let entity = result.columns.entity(3).unwrap();
    assert_eq!(result.cameras, [entity]);
    assert_eq!(result.main_camera, Some(entity));
    assert_eq!(world.get::<Camera>(entity).unwrap().target, TargetId(71));
    assert_eq!(world.get::<CellMembership>(entity).unwrap().0, CellId(22));
    assert!(
        world
            .get_resource::<falx_runtime::scene::MeshDescriptors>()
            .is_none()
    );
    r.put(Hierarchy {
        parent: None,
        order: 8,
    });
    assert_eq!(Record::capture(&world, entity)?, r);
    let stats = &result.columns.stats[0];
    assert_eq!(
        stats.archetype_id,
        world.entity(entity).location().archetype_id
    );
    let marker = stats
        .columns
        .iter()
        .find(|s| s.component_id == world.component_id::<EditorOnly>().unwrap())
        .unwrap();
    assert_eq!((marker.mode, marker.writes), (ColumnWrite::Marker, 0));
    result.unload(&mut world)?;
    assert!(PreparedScene::decode("play", &raw, &registry, Purpose::Play, "pc").is_err());
    Ok(())
}

#[test]
fn rejects_invalid_enums_missing_scene_columns_and_invalid_values() -> Result<()> {
    let registry = scene_registry()?;
    let mut r = row(3);
    r.put(LightSpec::default());
    let source = file(vec![batch(&registry, &[&r], &[[0, 0]])?]);
    for (offset, bytes) in [
        (0, vec![4]),
        (13, (-2f32).to_le_bytes().to_vec()),
        (29, vec![2]),
    ] {
        let mut bad = source.clone();
        let c = bad.batches[0]
            .columns
            .iter_mut()
            .find(|c| c.key == Light::KEY)
            .unwrap();
        c.data.to_mut()[offset..offset + bytes.len()].copy_from_slice(&bytes);
        let error = bad.encode(&registry).unwrap_err();
        assert!(
            error.0.contains("falx.light") && error.0.contains("row 0"),
            "{error}"
        );
    }
    for key in [Name::KEY, Pose::KEY, Visibility::KEY, Hierarchy::KEY] {
        let mut bad = source.clone();
        bad.batches[0].columns.retain(|c| c.key != key);
        let raw = bad.encode(&registry)?;
        let error = PreparedScene::decode("missing", &raw, &registry, Purpose::Play, "pc")
            .err()
            .unwrap();
        println!("missing {key} rejected: {error}");
        assert!(error.0.contains("missing") && (error.0.contains(key) || key == Hierarchy::KEY));
    }
    Ok(())
}

#[test]
fn unordered_cross_batch_links_place_each_cell_offset_once_and_keep_local_order() -> Result<()> {
    let registry = scene_registry()?;
    let mut light = row(2);
    light.put(LightSpec::default());
    let mut source = file(vec![
        batch(&registry, &[&light], &[[1, 7]])?,
        batch(&registry, &[&row(3), &row(1)], &[[1, 3], [0, 0]])?,
    ]);
    source.batches[0].columns.reverse();
    let store = AssetStore::default();
    let mut world = EcsWorld::new();
    let baseline = world.entity_count();
    for scale in [[1.; 3], [-2., 3., 1.]] {
        source.local_offset = Pose {
            translation: [4., 0., 0.],
            scale,
            ..Default::default()
        };
        let raw = source.encode(&registry)?;
        let mut placements = vec![];
        for (id, x) in [(21, 100.), (22, -30.)] {
            let pose = Pose {
                translation: [x, 0., 0.],
                scale: [2.; 3],
                ..Default::default()
            };
            let owner = world
                .spawn((
                    pose,
                    WorldTransform {
                        model: pose.affine(),
                    },
                ))
                .id();
            let mut where_ = ScenePlacement::new(CellId(id), &store);
            where_.owner = Some(owner);
            let result = PreparedScene::decode("parent", &raw, &registry, Purpose::Release, "pc")?
                .stage(&mut world, where_)?;
            let ids = &result.columns;
            assert_eq!(ids.reference_lookups, 2);
            let [root, a, b] = [1, 2, 3].map(|n| ids.entity(n).unwrap());
            assert_eq!(hierarchy::children(&world, owner), &[root]);
            assert_eq!(hierarchy::children(&world, root), &[b, a]);
            assert_eq!(hierarchy::parent(&world, a), Some(root));
            assert!(world.get::<Hierarchy>(root).is_none());
            let expected = x + 2. * (4. + scale[0] * 3.);
            assert_eq!(
                world.get::<WorldTransform>(a).unwrap().model.translation.x,
                expected
            );
            assert_eq!(hierarchy::live_model(&world, Some(a))?.w_axis.x, expected);
            placements.push((owner, result));
        }
        assert_ne!(
            placements[0].1.columns.entity(1),
            placements[1].1.columns.entity(1)
        );
        for (owner, mut placed) in placements {
            placed.unload(&mut world)?;
            assert!(hierarchy::children(&world, owner).is_empty());
            assert!(world.despawn(owner));
        }
        assert_eq!(world.entity_count(), baseline);
    }
    Ok(())
}

#[test]
fn camera_order_and_main_follow_the_source_tree_after_regrouping() -> Result<()> {
    let registry = scene_registry()?;
    let mut front = row(8);
    let mut back = row(1);
    let mut root = row(2);
    back.put(LightSpec::default());
    let store = AssetStore::default();
    let mut world = EcsWorld::new();
    for main in [false, true] {
        for r in [&mut root, &mut front, &mut back] {
            let mut camera = CameraSpec::from(CameraData::default());
            camera.is_main = main;
            r.put(camera);
        }
        // Source order is root, child, second root. Neither the file batch
        // order nor the numeric ID order can stand in for this traversal.
        let raw = file(vec![
            batch(&registry, &[&back], &[[0, 2]])?,
            batch(&registry, &[&front, &root], &[[2, 1], [0, 0]])?,
        ])
        .encode(&registry)?;
        let mut placed = PreparedScene::decode("cameras", &raw, &registry, Purpose::Play, "pc")?
            .stage(&mut world, ScenePlacement::new(CellId(7), &store))?;
        let ordered = [2, 8, 1].map(|id| placed.columns.entity(id).unwrap());
        assert_eq!(placed.cameras, ordered);
        assert_eq!(
            placed.main_camera,
            Some(if main { ordered[2] } else { ordered[0] })
        );
        placed.unload(&mut world)?;
    }
    Ok(())
}

#[test]
fn placement_inputs_contribute_one_required_activity_column_and_rollback_bad_batches() -> Result<()>
{
    use falx_runtime::scene::streaming::{
        DataLayerMembership, LevelActivity, SourceActivity, StreamingActivity,
        StreamingActivitySystem, active,
    };
    let registry = scene_registry()?;
    let mut light = row(2);
    light.put(LightSpec::default());
    let mut other = row(3);
    other.put(LightSpec::default());
    let raw = file(vec![
        batch(&registry, &[&row(1)], &[[0, 0]])?,
        batch(&registry, &[&light, &other], &[[1, 0], [1, 1]])?,
    ])
    .encode(&registry)?;
    let store = AssetStore::default();
    let mut world = EcsWorld::new();
    let base = world.entity_count();
    for fault in [Some("length"), Some("duplicate"), None] {
        let prepared = PreparedScene::decode("activity", &raw, &registry, Purpose::Play, "pc")?;
        let result = prepared.stage_with(
            &mut world,
            ScenePlacement::new(CellId(1), &store),
            |source, _, batch| {
                if source[0].0 == 2 {
                    batch.push(vec![LevelActivity(false); 2]);
                    batch.push(vec![SourceActivity(true); 2]);
                    batch.push(vec![DataLayerMembership { layer_ids: vec![1] }; 2]);
                    match fault {
                        Some("length") => batch.push(vec![EditorOnly {}]),
                        Some("duplicate") => batch.push(vec![LevelActivity(true); 2]),
                        _ => {}
                    }
                }
                Ok(())
            },
        );
        if fault.is_some() {
            let err = result.err().unwrap().0;
            assert!(err.contains("batch 1"), "{err}");
            assert_eq!(world.entity_count(), base);
            continue;
        }
        let mut staged = result?;
        let id = world.component_id::<StreamingActivity>().unwrap();
        let required: Vec<_> = staged.columns.stats[1]
            .columns
            .iter()
            .filter(|c| c.component_id == id)
            .collect();
        assert_eq!(required.len(), 1);
        assert_eq!(
            (required[0].mode, required[0].writes),
            (ColumnWrite::Required, 2)
        );
        StreamingActivitySystem(&mut world);
        assert!(
            world
                .get::<StreamingActivity>(staged.columns.entity(1).unwrap())
                .is_none()
        );
        assert!(!active(&world, staged.columns.entity(2).unwrap()));
        staged.unload(&mut world)?;
    }
    Ok(())
}
