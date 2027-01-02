use super::*;
use crate::meta::CookPlatform;
use falx_runtime::{
    fileloader::{cooked::MaterialOverride, ecs_asset::Record, world_format::LodMetric},
    scene::components::{
        CellBoxMode, DisplayName, EditorOnly, Hierarchy, LevelRefSpec, MeshRendererSpec, Pose,
    },
};
fn uid(i: u64) -> AssetUid {
    AssetUid::generate(33, i)
}
fn row(id: u32, x: f32) -> Record {
    let mut r = Record::new(id);
    r.put(DisplayName {
        value: format!("Tower{id}"),
    });
    r.put(Hierarchy {
        parent: None,
        order: id,
    });
    r.put(Pose {
        translation: [x, 0., 0.],
        rotation: [0.; 3],
        scale: [1.; 3],
    });
    r
}

fn build_volume_map(doc: &Document) -> BuiltMap {
    let cook = ColumnCook::new().unwrap();
    let purpose = Purpose::Release;
    let source = column_source(doc, purpose, &cook.registry).unwrap();
    build_normalized(
        &source,
        &AssetRegistry::default(),
        CookPlatform::Web,
        purpose,
        &cook,
        (&BTreeMap::new(), &BTreeMap::new()),
        &BTreeMap::new(),
    )
    .unwrap()
}

fn mount_volume_root(built: &BuiltMap) -> falx_runtime::scene::World {
    use falx_runtime::{
        fileloader::mount::ColumnMap,
        foundation::{TargetId, ViewId, WorldId},
        scene::{AssetStore, World},
    };
    let entry = &built.entry;
    let map = ColumnMap::decode(
        world_manifest_uid_for_scene(entry.manifest.world_uid),
        &entry.encode().unwrap(),
    )
    .unwrap();
    let id = entry.manifest.persistent_cell;
    let cell = map.prepare_cell(id, &built.cells[&id]).unwrap();
    World::from_column_map(
        WorldId(1),
        cell,
        &AssetStore::default(),
        640,
        480,
        TargetId(1),
        ViewId(1),
    )
    .unwrap()
}

#[test]
fn volume_soft_addresses_cross_cells_but_hard_references_stay_file_local() {
    use falx_runtime::scene::{SoftEntityRef, Volume, VolumeListener, VolumeSampleMode};
    use serde_json::json;
    for anchor in [
        SoftEntityRef::Local { source_id: 42 },
        SoftEntityRef::InstancePath {
            root: uid(50),
            path: vec![42],
        },
    ] {
        let mut doc = Document::new("scene", uid(50), "listener".into());
        let listener = VolumeListener {
            mode: VolumeSampleMode::Anchor,
            anchor: Some(anchor),
            ..Default::default()
        };
        let mut record = row(1, 0.);
        record.put(Volume::default());
        record.put(listener.clone());
        doc.world_partition = Some(WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });
        doc.entities = vec![record, row(42, 500.)];
        doc.next_id = 43;
        let built = build_volume_map(&doc);
        assert!(built.dependencies.is_empty());
        assert_eq!(built.entry.manifest.cells.len(), 1);
        let world = mount_volume_root(&built);
        assert!(!world.source_id_to_entity.contains_key(&42));
        assert_eq!(
            world
                .ecs
                .get::<VolumeListener>(world.source_id_to_entity[&1]),
            Some(&listener)
        );
        doc.entities[0].components.insert(
            "falx.behaviors".into(),
            json!({"bindings":[{"key":1,"behavior":uid(100),"overrides":{"target":{"entity":42}}}]}),
        );
        let err = check_save_cells(&doc, &AssetRegistry::default()).unwrap_err();
        assert!(err.0.contains("missing entity 42"), "{err}");
    }
}

#[test]
fn volume_partition_bounds_include_world_blend_before_preload() {
    use falx_runtime::scene::{Volume, VolumeShape, VolumeShapeKind};
    let mut doc = Document::new("scene", uid(90), "regions".into());
    doc.world_partition = Some(WorldPartitionSettings {
        enabled: true,
        default_entity_range: 64.,
        ..Default::default()
    });
    let mut forest = row(1, 64.);
    forest.put(Pose {
        translation: [64., 0., 0.],
        rotation: [0., std::f32::consts::FRAC_PI_4, 0.],
        scale: [-2., 1., 3.],
    });
    forest.put(Volume {
        blend_distance: 130.,
        ..Default::default()
    });
    forest.put(VolumeShape {
        kind: VolumeShapeKind::Box,
        half_extents: [4., 2., 2.],
        ..Default::default()
    });
    let mut bubble = row(2, -500.);
    bubble.put(Pose {
        translation: [-500., 0., 0.],
        rotation: [0.; 3],
        scale: [1., -4., 2.],
    });
    bubble.put(Volume {
        blend_distance: 5.,
        ..Default::default()
    });
    bubble.put(VolumeShape {
        kind: VolumeShapeKind::Sphere,
        radius: 3.,
        ..Default::default()
    });
    doc.entities = vec![forest, bubble];
    doc.next_id = 3;
    let built = build_volume_map(&doc);
    let index = built.entry.decode_hierarchy(&built.hierarchy).unwrap();
    let cells = &built.entry.manifest.cells;
    assert_eq!(cells.len(), 2);
    for item in index {
        let cell = cells
            .iter()
            .find(|d| Some(d.cell_uid) == item.cell)
            .unwrap();
        assert_eq!(item.bounds, (cell.aabb_min, cell.aabb_max));
        assert_eq!((cell.load_range, cell.unload_range), (80., 96.));
        if item.id == 1 {
            let reach = 130. + 14. * std::f32::consts::FRAC_1_SQRT_2;
            assert!((cell.aabb_min[0] - (64. - reach)).abs() < 1e-4, "{cell:?}");
            assert!((cell.aabb_max[2] - reach).abs() < 1e-4);
            assert_eq!(cell.aabb_max[1], 132.);
        } else {
            assert_eq!(item.bounds, ([-517., -17., -17.], [-483., 17., 17.]));
        }
    }
}

#[test]
fn volume_partition_preserves_box_axes_when_a_rotated_domain_is_removed() {
    use falx_runtime::scene::{Volume, VolumeShape, VolumeShapeKind};
    use std::f32::consts::FRAC_PI_2;
    let mut doc = Document::new("scene", uid(91), "boundary".into());
    let mut domain = row(1, 0.);
    domain.put(CellBox {
        mode: CellBoxMode::AutoPartition,
        ..Default::default()
    });
    domain.put(Pose {
        translation: [0.; 3],
        rotation: [FRAC_PI_2, 0., 0.],
        scale: [2.; 3],
    });
    let mut region = row(2, 0.);
    region.put(Hierarchy {
        parent: Some(1),
        order: 0,
    });
    region.put(Pose {
        translation: [0.; 3],
        rotation: [0., 0., FRAC_PI_2],
        scale: [1.; 3],
    });
    region.put(Volume {
        blend_distance: 10.,
        ..Default::default()
    });
    region.put(VolumeShape {
        kind: VolumeShapeKind::Box,
        half_extents: [1., 2., 4.],
        ..Default::default()
    });
    doc.entities = vec![domain, region];
    doc.next_id = 3;
    let built = build_volume_map(&doc);
    let tree = built.entry.decode_hierarchy(&built.hierarchy).unwrap();
    let cell = &built.entry.manifest.cells[0];
    for (axis, expected) in [14., 18., 12.].into_iter().enumerate() {
        assert!((tree[1].bounds.1[axis] - expected).abs() < 1e-4, "{tree:?}");
        assert!((cell.aabb_max[axis] - expected).abs() < 1e-4, "{cell:?}");
    }
    doc.entities[0].put(Pose {
        translation: [0.; 3],
        rotation: [0.; 3],
        scale: [2., 1., 1.],
    });
    doc.entities[1].put(Pose {
        translation: [0.; 3],
        rotation: [0., 0., FRAC_PI_2 * 0.5],
        scale: [1.; 3],
    });
    let err = partition_scene(&doc, &AssetRegistry::default()).unwrap_err();
    assert!(
        err.0.contains("entity 2") && err.0.contains("shear"),
        "{err}"
    );
}

#[test]
fn volume_partition_globals_and_clock_stay_in_their_own_persistent_cell() {
    use falx_runtime::{
        environment::EnvironmentSettings,
        scene::{Volume, VolumeShape},
    };
    let mut doc = Document::new("scene", uid(93), "child".into());
    let mut domain = row(1, 200.);
    domain.put(CellBox {
        mode: CellBoxMode::Manual,
        ..Default::default()
    });
    let mut global = row(2, 0.);
    global.put(Hierarchy {
        parent: Some(1),
        order: 0,
    });
    global.put(Volume::default());
    global.put(VolumeShape::default());
    let initial = EnvironmentSettings {
        hour: 23.5,
        speed: -2.,
        paused: true,
        default_weather: "sun".into(),
        weights: BTreeMap::from([("rain".into(), 0.25), ("sun".into(), 0.75)]),
    };
    let mut clock = row(3, 450.);
    clock.put(initial.clone());
    doc.entities = vec![domain, global, clock, row(4, 60.)];
    doc.next_id = 5;
    let built = build_volume_map(&doc);
    let world = mount_volume_root(&built);
    assert_eq!(world.source_id_to_entity.len(), 2);
    assert!(
        world
            .ecs
            .get::<Volume>(world.source_id_to_entity[&2])
            .is_some()
    );
    assert_eq!(
        world
            .ecs
            .get::<EnvironmentSettings>(world.source_id_to_entity[&3]),
        Some(&initial)
    );
    assert_eq!(built.entry.manifest.cells.len(), 1);
}

#[test]
fn cook_reuses_descriptors_across_instance_assignments() {
    use crate::cook::map::{project_geometry, resolve_inputs};
    use falx_runtime::{fileloader::cooked::CookedAsset, scene::assets::fallback_cube_mesh};

    let mut doc = Document::new("scene", uid(92), "repeated geometry".into());
    let mut models = BTreeMap::new();
    for i in [2, 3] {
        let mut m =
            crate::mesh_source::geometry_model(uid(1), &fallback_cube_mesh().geometry_info())
                .unwrap();
        m.uid = uid(100 + i);
        let mut second = m.levels[0].clone();
        second.geometry = uid(i);
        m.levels.push(second);
        m.lod.thresholds = vec![50., 250.];
        m.lod.lod_range = Some(300.);
        models.insert(m.uid, m);
    }
    for id in 1..=10_000 {
        let mut r = row(id, id as f32);
        let model = &models[&uid(if id == 10_000 { 103 } else { 102 })];
        let mut renderer: MeshRendererSpec =
            serde_json::from_value(serde_json::json!({"mesh":model.uid})).unwrap();
        if id == 1 {
            renderer.set_material(&model.slots[0].id, None, Some(uid(17)));
        }
        r.put(renderer);
        doc.entities.push(r);
    }
    doc.next_id = 10_001;
    let mut loads = 0;
    let inputs = resolve_inputs(&doc, &models, |id| {
        loads += 1;
        project_geometry(id, "v1".into(), CookedAsset::Mesh(fallback_cube_mesh()))
    })
    .unwrap();
    assert_eq!(loads, 3);
    let model = |id| inputs[&id].model.as_ref().unwrap();
    assert!((2..10_000).all(|id| std::sync::Arc::ptr_eq(model(1), model(id))));
    assert_ne!(model(1).version, model(10_000).version);
    assert_eq!(inputs[&1].rule.as_ref().unwrap().thresholds, [50., 250.]);
    assert_eq!(inputs[&1].range, Some(300.));
    assert_eq!(inputs[&1].overrides[0].material, uid(17));
    assert!(inputs[&2].overrides.is_empty());
}

fn tower() -> ResolvedInput {
    use falx_runtime::{
        fileloader::cooked::MaterialSlot,
        scene::components::{MeshDefinition, MeshLevel, MeshLodDefaults},
    };
    let slot = |id: &str, material| MaterialSlot {
        id: id.into(),
        display_name: format!("slot {id}"),
        default_material: material,
    };
    let definition = MeshDefinition {
        cluster_rendering: true,
        uid: uid(1),
        aabb_min: [-2.; 3],
        aabb_max: [2.; 3],
        slots: vec![slot("10", Some(uid(2))), slot("20", Some(uid(3)))],
        levels: [
            vec!["10", "20", "10"],
            vec!["20", "10"],
            vec!["10"],
            vec!["10"],
        ]
        .into_iter()
        .enumerate()
        .map(|(i, slots)| MeshLevel {
            geometry: uid(i as u64 + 10),
            ranges: slots.into_iter().map(String::from).collect(),
            exceptions: match i {
                1 => vec![slot("20", Some(uid(4)))],
                3 => vec![slot("10", None)],
                _ => vec![],
            },
        })
        .collect(),
        lod: MeshLodDefaults {
            metric: LodMetric::Distance,
            entry_lod: 0,
            thresholds: vec![30., 80., 160., 275.],
            lod_range: Some(300.),
            hysteresis_ratio: 0.1,
            preload_margin_ratio: 0.15,
        },
    };
    let mut renderer: MeshRendererSpec =
        serde_json::from_value(serde_json::json!({"mesh":definition.uid})).unwrap();
    renderer.material_overrides.push(MaterialOverride {
        slot: "10".into(),
        material: uid(5),
        lod: None,
    });
    ResolvedInput::from_model(
        ModelTableEntry {
            version: "rev1".into(),
            definition,
        },
        &renderer,
        None,
        1.,
    )
    .unwrap()
}
/// Check the descriptors, leases and draw ranges of both mounted files.
fn check_runtime_models(map: &BuiltMap, first: AssetUid, second: AssetUid) {
    use falx_runtime::{
        fileloader::world_format::columns::scene_registry,
        foundation::WorldId,
        residency::AssetLifecycleManager,
        scene::{
            AssetStore, LodLeases, LodState, MeshDescriptors, MeshRenderer, World, WorldTransform,
            components::MaterialSource,
            streaming::{
                StreamingSource,
                lod_cut::rules::{Lod, LodRuleTable},
                step_lod_residency_and_cut,
            },
        },
    };
    let mut world = World::new(WorldId(92));
    let source = world
        .ecs
        .spawn((StreamingSource::default(), WorldTransform::default()))
        .id();
    let store = AssetStore::default();
    let mut ids = Vec::new();
    let registry = scene_registry().unwrap();
    for uid in [first, second] {
        let file = map
            .entry
            .prepare_cell_v8(uid, &map.cells[&uid], &registry)
            .unwrap();
        let slot = file.file().cell_id;
        let mut stage = file
            .stage(
                &mut world.ecs,
                falx_runtime::scene::components::columns::ScenePlacement::new(slot, &store),
            )
            .unwrap();
        stage.publish_rules(&mut world.ecs).unwrap();
        ids.extend_from_slice(stage.columns.entities());
    }
    ids.sort_by_key(|&e| {
        world
            .ecs
            .get::<falx_runtime::fileloader::ecs_asset::PersistentId>(e)
            .unwrap()
            .0
    });
    assert_eq!(ids.len(), 4);
    let mut lifecycle = AssetLifecycleManager::default();
    step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
    let rules = world.ecs.resource::<LodRuleTable>();
    assert!(rules.errors().is_empty(), "{:?}", rules.errors());
    let receipt = rules.receipt(ids[0]).unwrap();
    assert_eq!(rules.references(receipt.index), 4);
    let descriptors = world.ecs.resource::<MeshDescriptors>();
    assert_eq!(descriptors.len(), 2);
    let renderer = |i: usize| world.ecs.get::<MeshRenderer>(ids[i]).unwrap();
    let handle = renderer(0).handle();
    assert_eq!(handle, renderer(3).handle());
    assert_eq!(descriptors.references(handle), 3);
    assert_eq!(
        descriptors.get(handle).unwrap().lod.thresholds.last(),
        Some(&275.)
    );
    for (i, expected) in [Some(2), Some(1), None, None].into_iter().enumerate() {
        assert!(world.ecs.get::<MeshRenderer>(ids[i]).is_some());
        let params = world.ecs.get::<Lod>(ids[i]).unwrap();
        assert_eq!(params.rule_index(), receipt.index);
        assert_eq!(params.max_range(), 300.);
        let node = world.ecs.get::<LodState>(ids[i]).unwrap();
        assert_eq!(node.target_lod(), expected);
        if let Some(level) = node.target_lod() {
            let draw = descriptors.resolve(renderer(i), level, &[]).unwrap();
            assert_eq!(draw.geometry, uid(10 + level as u64));
            assert!(
                world
                    .ecs
                    .get::<LodLeases>(ids[i])
                    .unwrap()
                    .leased_lods
                    .iter()
                    .any(|(tier, leases)| {
                        *tier == level
                            && leases.iter().any(|lease| {
                                lease.kind == falx_runtime::fileloader::uid::ResourceKind::Mesh
                                    && lease.uid == draw.geometry
                            })
                    })
            );
            assert_eq!(draw.ranges.last().unwrap().material, Some(uid(5)));
            if level == 1 {
                assert_eq!(draw.ranges[0].material, Some(uid(4)));
                assert_eq!(draw.ranges[0].source, MaterialSource::ModelLod);
            } else {
                assert_eq!(draw.ranges.len(), 1);
            }
        }
    }
    let unmodified = descriptors.resolve(renderer(3), 3, &[]).unwrap();
    assert_eq!(unmodified.ranges[0].material, None);
    assert_eq!(unmodified.ranges[0].source, MaterialSource::Fallback);

    world
        .ecs
        .get_mut::<WorldTransform>(source)
        .unwrap()
        .model
        .translation
        .x = -181.;
    step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
    assert!(
        ids.iter()
            .all(|&e| world.ecs.get::<LodState>(e).unwrap().target_lod().is_none())
    );
    for group in ids.chunks_exact(2) {
        for &e in group {
            assert!(world.ecs.despawn(e));
        }
        step_lod_residency_and_cut(&mut world, &store, &mut lifecycle);
        let live = usize::from(group[0] == ids[0]);
        assert_eq!(
            world.ecs.resource::<MeshDescriptors>().references(handle),
            live
        );
        assert_eq!(
            world
                .ecs
                .resource::<LodRuleTable>()
                .references(receipt.index),
            live * 2
        );
    }
    assert!(world.ecs.resource::<MeshDescriptors>().is_empty());
    assert!(!world.ecs.resource::<LodRuleTable>().accepts(receipt));
}

#[test]
fn map_roundtrip_tower_and_domains() {
    let mut doc = Document::new("scene", uid(9), "Tower".into());
    doc.next_id = 20;
    let mut inputs = BTreeMap::new();
    for id in 1..=4 {
        let mut r = row(id, if id < 3 { 120. } else { 1200. });
        let mut input = tower();
        if id == 3 {
            std::sync::Arc::make_mut(input.model.as_mut().unwrap())
                .definition
                .uid = uid(6);
        }
        if id == 2 {
            input.multiplier = 2.;
        }
        if id == 4 {
            input.overrides.clear();
        }
        r.put(serde_json::from_value::<MeshRendererSpec>(serde_json::json!({"mesh":input.model.as_ref().unwrap().definition.uid,"material_overrides":input.overrides})).unwrap());
        inputs.insert(id, input);
        doc.entities.push(r);
    }
    let mut editor = row(5, 80.);
    editor.put(EditorOnly {});
    let mut child = row(6, 1.);
    child.put(Hierarchy {
        parent: Some(5),
        order: 0,
    });
    doc.entities.extend([editor, child]);
    for id in [7, 8] {
        let mut placed = row(id, 20. * id as f32);
        placed.put(LevelRefSpec {
            scene: uid(28),
            data_layers: vec![],
        });
        doc.entities.push(placed);
    }
    use falx_runtime::fileloader::uid::{PackagePath, ResourceKind};
    let mut registry = AssetRegistry::default();
    for i in [2, 3, 4, 5, 10, 11, 12, 13, 28] {
        let kind = match i {
            28 => ResourceKind::Scene,
            10..=13 => ResourceKind::Mesh,
            _ => ResourceKind::Material,
        };
        registry
            .insert(crate::registry::AssetRecord {
                uid: uid(i),
                kind,
                package_path: PackagePath::parse(&format!("/assets/{i}")).unwrap(),
                source_hash: format!("rev{i}"),
                source_file: format!("assets/{i}"),
                meta_file: None,
                sub_index: None,
                sub_name: None,
                is_builtin: false,
            })
            .unwrap();
    }
    let columns = ColumnCook::new().unwrap();
    let build = |doc: &Document, purpose, inputs: &BTreeMap<_, _>| {
        let source = column_source(doc, purpose, &columns.registry)?;
        build_normalized(
            &source,
            &registry,
            CookPlatform::Pc,
            purpose,
            &columns,
            (inputs, &BTreeMap::new()),
            &BTreeMap::new(),
        )
    };
    for purpose in [Purpose::Edit, Purpose::Play, Purpose::Release] {
        let cook = |doc: &Document| build(doc, purpose, &inputs);
        let full = cook(&doc).unwrap();
        assert!(full.entry.manifest.cells.is_empty());
        let id = full.entry.manifest.persistent_cell;
        let decoded = full
            .entry
            .decode_cell_v8(id, &full.cells[&id], &columns.registry)
            .unwrap();
        let rows = |key: &str| {
            decoded
                .batches
                .iter()
                .filter(|b| b.columns.iter().any(|c| c.key == key))
                .map(|b| b.ids.len())
                .sum::<usize>()
        };
        assert_eq!(
            rows(Pose::KEY),
            if purpose == Purpose::Edit { 8 } else { 6 }
        );
        assert_eq!(rows("falx.level"), 2);
        assert_eq!(rows("falx.lod"), 4);
        let mut spatial = doc.clone();
        spatial.world_partition = Some(WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });
        let mut manual = row(9, 500.);
        manual.put(CellBox {
            mode: CellBoxMode::Manual,
            ..Default::default()
        });
        spatial.entities.push(manual);
        spatial.entities[6].put(Hierarchy {
            parent: Some(9),
            order: 0,
        });
        let map = cook(&spatial).unwrap();
        assert_eq!(map.cells, cook(&spatial).unwrap().cells);
        let bytes = map.entry.encode().unwrap();
        let entry = MapEntry::decode(&bytes).unwrap();
        assert!(entry.manifest.cells.iter().any(|s| s.is_manual));
        let index = entry.decode_hierarchy(&map.hierarchy).unwrap();
        assert_eq!(index.iter().find(|e| e.id == 7).unwrap().parent, Some(9));
        let read = |id| {
            let owner = index.iter().find(|e| e.id == id).unwrap().cell.unwrap();
            let desc = entry
                .manifest
                .cells
                .iter()
                .find(|s| s.cell_uid == owner)
                .unwrap();
            assert!(desc.load_range >= 300.);
            entry
                .decode_cell_v8(owner, &map.cells[&owner], &columns.registry)
                .unwrap()
        };
        let first = read(1);
        let table = |cell: &CellColumns<'_>, key: &str| {
            cell.shared.iter().find(|b| b.key == key).unwrap().rows
        };
        assert_eq!(table(&first, "models"), 1);
        assert!(!map.dependencies.contains(&uid(1)));
        assert!((10..14).all(|id| map.dependencies.contains(&uid(id))));
        assert_eq!(WorldManifest::decode(&bytes).unwrap(), entry.manifest);
        let mut wrong = entry.clone();
        wrong
            .hashes
            .insert(first.uid, digest(&map.cells[&first.uid][..50]));
        assert!(
            wrong
                .decode_cell_v8(first.uid, &map.cells[&first.uid][..50], &columns.registry)
                .is_err()
        );
        assert_eq!(table(&first, "rules"), 1);
        assert_eq!(table(&first, "overrides"), 1);
        let second = read(4);
        assert_eq!(table(&second, "models"), 2);
        check_runtime_models(&map, first.uid, second.uid);
        let mut bad = second;
        bad.batches[0]
            .columns
            .iter_mut()
            .find(|c| c.key == "falx.mesh_renderer")
            .unwrap()
            .data
            .to_mut()[..4]
            .copy_from_slice(&10u32.to_le_bytes());
        assert!(bad.encode(&columns.registry).is_err());
        let mut broken = bytes.clone();
        broken[8] = 0;
        assert!(MapEntry::decode(&broken).is_err());
        assert!(MapEntry::decode(&bytes[..bytes.len() - 1]).is_err());
        let mut bad = map.cells[&entry.manifest.persistent_cell].clone();
        bad[20] ^= 1;
        assert!(
            entry
                .decode_cell_v8(entry.manifest.persistent_cell, &bad, &columns.registry)
                .is_err()
        );
        let mut missing = entry;
        missing.hashes.clear();
        assert!(missing.encode().is_err());
    }
    let cook = |d: &Document, i: &BTreeMap<u32, ResolvedInput>| build(d, Purpose::Play, i);
    assert!(cook(&doc, &BTreeMap::new()).is_err());
    let mut invalid = inputs.clone();
    std::sync::Arc::make_mut(invalid.get_mut(&1).unwrap().model.as_mut().unwrap())
        .definition
        .slots
        .retain(|s| s.id != "20");
    assert!(cook(&doc, &invalid).is_err());
    doc.entities[0].put(Hierarchy {
        parent: Some(1),
        order: 0,
    });
    assert!(cook(&doc, &inputs).is_err());
}
