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
/// Input comes solely from MapEntry::decode_cell; neither model nor LOD is injected at mount.
fn check_runtime_models(first: &DecodedCell, second: &DecodedCell, platform: &str) {
    use falx_runtime::{
        fileloader::ecs_asset::PersistentId,
        foundation::WorldId,
        residency::AssetLifecycleManager,
        scene::{
            AssetStore, LodLeases, LodState, MeshDescriptors, MeshRenderer, World, WorldTransform,
            components::MaterialSource,
            streaming::{
                StreamingSource, install_cell_models,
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
    let mut ids = Vec::new();
    for cell in [first, second] {
        let destinations: Vec<_> = cell
            .cell
            .entities
            .iter()
            .map(|r| {
                let mut wt = WorldTransform::default();
                wt.model.translation.x = r.require::<Pose>().unwrap().translation[0];
                Some(world.ecs.spawn((PersistentId(r.id), wt)).id())
            })
            .collect();
        let mut invalid = destinations.clone();
        invalid[1] = invalid[0];
        assert!(install_cell_models(&mut world.ecs, platform, cell, &invalid).is_err());
        assert!(
            world
                .ecs
                .get::<MeshRenderer>(destinations[0].unwrap())
                .is_none()
        );
        install_cell_models(&mut world.ecs, platform, cell, &destinations).unwrap();
        ids.extend(destinations.into_iter().flatten());
    }
    assert_eq!(ids.len(), 4);
    let store = AssetStore::default();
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
    for purpose in [Purpose::Edit, Purpose::Play, Purpose::Release] {
        let cook = |doc: &Document| {
            build_map(
                doc,
                &AssetRegistry::default(),
                CookPlatform::Pc,
                purpose,
                "v1",
                &inputs,
            )
        };
        let full = cook(&doc).unwrap();
        assert!(full.entry.manifest.cells.is_empty());
        let decoded = full
            .entry
            .decode_cell(
                full.entry.manifest.persistent_cell,
                &full.cells[&full.entry.manifest.persistent_cell],
            )
            .unwrap();
        assert_eq!(
            decoded.cell.entities.len(),
            if purpose == Purpose::Edit { 8 } else { 6 }
        );
        assert_eq!(
            decoded
                .cell
                .entities
                .iter()
                .filter(|r| r.read::<LevelRefSpec>().unwrap().is_some())
                .count(),
            2
        );
        assert!(
            decoded
                .cell
                .entities
                .iter()
                .all(|r| !r.components.contains_key("falx.lod"))
        );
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
            entry.decode_cell(owner, &map.cells[&owner]).unwrap()
        };
        let first = read(1);
        assert_eq!(first.models.len(), 1);
        assert!(!map.dependencies.contains(&uid(1)));
        assert!((10..14).all(|id| map.dependencies.contains(&uid(id))));
        assert_eq!(WorldManifest::decode(&bytes).unwrap(), entry.manifest);
        assert_eq!(
            CellAsset::decode(&map.cells[&first.uid]).unwrap(),
            *first.cell
        );
        let mut wrong = entry.clone();
        wrong
            .hashes
            .insert(first.uid, digest(&map.cells[&first.uid][..50]));
        assert!(
            wrong
                .decode_cell(first.uid, &map.cells[&first.uid][..50])
                .is_err()
        );
        assert_eq!(first.rules.len(), 1);
        assert_eq!(first.instances[0].model, Some(0));
        assert_eq!(first.instances[1].multiplier, 2.);
        assert_eq!(&first.models[0], tower().model.as_deref().unwrap());
        assert_eq!(first.rules[0], tower().rule.unwrap());
        assert_eq!(first.overrides[0], tower().overrides);
        assert_eq!(first.instances[0].range, Some(300.));
        let second = read(4);
        assert_eq!(second.instances[1].model, Some(1));
        check_runtime_models(&first, &second, &entry.platform);
        drop(first);
        assert_eq!(&second.models[1], tower().model.as_deref().unwrap());
        let mut bad = second;
        bad.instances[0].model = Some(10);
        assert!(bad.encode().is_err());
        let mut broken = bytes.clone();
        broken[8] = 0;
        assert!(MapEntry::decode(&broken).is_err());
        assert!(MapEntry::decode(&bytes[..bytes.len() - 1]).is_err());
        let mut bad = map.cells[&entry.manifest.persistent_cell].clone();
        bad[20] ^= 1;
        assert!(
            entry
                .decode_cell(entry.manifest.persistent_cell, &bad)
                .is_err()
        );
        let mut missing = entry;
        missing.hashes.clear();
        assert!(missing.encode().is_err());
    }
    let cook = |d: &Document, i: &BTreeMap<u32, ResolvedInput>| {
        build_map(
            d,
            &AssetRegistry::default(),
            CookPlatform::Web,
            Purpose::Play,
            "v",
            i,
        )
    };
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
