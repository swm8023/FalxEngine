use super::*;
use crate::meta::CookPlatform;
use falx_runtime::{
    fileloader::{cooked::MaterialOverride, ecs_asset::Record, world_format::LodMetric},
    scene::components::{
        DisplayName, EditorOnly, Hierarchy, LevelRefSpec, MeshRendererSpec, Pose, SectionBoxMode,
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
fn tower() -> ResolvedInput {
    ResolvedInput {
        model: Some(ModelTableEntry {
            uid: uid(1),
            version: "rev1".into(),
            bounds: ([-2.; 3], [2.; 3]),
            slots: [("10".into(), Some(uid(2))), ("20".into(), Some(uid(3)))].into(),
            tiers: [
                vec!["10", "20", "10"],
                vec!["20", "10"],
                vec!["10"],
                vec!["10"],
            ]
            .into_iter()
            .enumerate()
            .map(|(i, slots)| GeometryRef {
                geometry: uid(i as u64 + 10),
                segments: slots.into_iter().map(String::from).collect(),
                exceptions: if i == 1 {
                    [("20".into(), uid(4))].into()
                } else {
                    Default::default()
                },
            })
            .collect(),
        }),
        rule: Some(RuleTableEntry {
            metric: LodMetric::Distance,
            entry: 0,
            thresholds: vec![30., 80., 160.],
            hysteresis: 0.1,
            preload: 0.15,
        }),
        range: Some(300.),
        multiplier: 1.,
        overrides: vec![MaterialOverride {
            slot: "10".into(),
            material: uid(5),
            lod: None,
        }],
    }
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
            input.model.as_mut().unwrap().uid = uid(6);
        }
        if id == 2 {
            input.multiplier = 2.;
        }
        r.put(serde_json::from_value::<MeshRendererSpec>(serde_json::json!({"mesh":input.model.as_ref().unwrap().uid,"material_overrides":input.overrides})).unwrap());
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
        assert!(full.entry.manifest.sections.is_empty());
        let decoded = full
            .entry
            .decode_cell(
                full.entry.manifest.persistent_section,
                &full.cells[&full.entry.manifest.persistent_section],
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
        manual.put(SectionBoxSpec {
            mode: SectionBoxMode::Manual,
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
        assert!(entry.manifest.sections.iter().any(|s| s.is_manual));
        let index = entry.decode_hierarchy(&map.hierarchy).unwrap();
        assert_eq!(index.iter().find(|e| e.id == 7).unwrap().parent, Some(9));
        let read = |id| {
            let owner = index.iter().find(|e| e.id == id).unwrap().cell.unwrap();
            let desc = entry
                .manifest
                .sections
                .iter()
                .find(|s| s.section_uid == owner)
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
            SectionAsset::decode(&map.cells[&first.uid]).unwrap(),
            first.cell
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
        assert_eq!(first.models[0], tower().model.unwrap());
        assert_eq!(first.rules[0], tower().rule.unwrap());
        assert_eq!(first.overrides[0], tower().overrides);
        assert_eq!(first.instances[0].range, Some(300.));
        let second = read(4);
        assert_eq!(second.instances[1].model, Some(1));
        drop(first);
        assert_eq!(second.models[1], tower().model.unwrap());
        let mut bad = second;
        bad.instances[0].model = Some(10);
        assert!(bad.encode().is_err());
        let mut broken = bytes.clone();
        broken[8] = 0;
        assert!(MapEntry::decode(&broken).is_err());
        assert!(MapEntry::decode(&bytes[..bytes.len() - 1]).is_err());
        let mut bad = map.cells[&entry.manifest.persistent_section].clone();
        bad[20] ^= 1;
        assert!(
            entry
                .decode_cell(entry.manifest.persistent_section, &bad)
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
    invalid
        .get_mut(&1)
        .unwrap()
        .model
        .as_mut()
        .unwrap()
        .slots
        .remove("20");
    assert!(cook(&doc, &invalid).is_err());
    doc.entities[0].put(Hierarchy {
        parent: Some(1),
        order: 0,
    });
    assert!(cook(&doc, &inputs).is_err());
}
