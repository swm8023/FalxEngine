use super::*;
use columns::pack_fixed;
use components::{CellBoxMode, Level, LodSpec, Name, Pose};

fn row(id: u32, parent: Option<u32>, order: u32) -> Record {
    let mut r = Record::new(id);
    r.put(Name(format!("v8-{id}")));
    r.put(Hierarchy { parent, order });
    r.put(Pose::default());
    r
}

fn scene(rows: Vec<Record>) -> Document {
    let mut doc = Document::new("scene", AssetUid::generate(8, 33), "world".into());
    doc.entities = rows;
    doc.next_id = 100;
    doc
}

fn build(doc: &Document, cook: &ColumnCook) -> Result<BuiltMap> {
    cook.build_map_incremental(
        doc,
        &AssetRegistry::default(),
        CookPlatform::Web,
        Purpose::Play,
        &BTreeMap::new(),
        |_| unreachable!(),
    )
}

#[test]
fn partition_empty_v8_scene_roundtrips_cell_zero() -> Result<()> {
    let cook = ColumnCook::new()?;
    let map = build(&scene(vec![]), &cook)?;
    let uid = map.entry.manifest.persistent_cell;
    let cell = map
        .entry
        .decode_cell_v8(uid, &map.cells[&uid], &cook.registry)?;
    assert!(cell.batches.is_empty());
    assert!(map.entry.decode_hierarchy_v8(&map.hierarchy)?.is_empty());
    Ok(())
}

#[test]
fn affine_boundary_rejects_shear_only_when_a_single_root_pose_is_required() -> Result<()> {
    let mut parent = row(1, None, 0);
    parent.put(Pose {
        scale: [10., 1., 1.],
        ..Default::default()
    });
    let mut child = row(2, Some(1), 0);
    let local = Pose {
        rotation: [0., 0., std::f32::consts::FRAC_PI_4],
        ..Default::default()
    };
    child.put(local);
    let doc = scene(vec![parent.clone(), child.clone()]);
    let cook = ColumnCook::new()?;
    let map = build(&doc, &cook)?;
    let uid = map.entry.manifest.persistent_cell;
    let cell = map
        .entry
        .decode_cell_v8(uid, &map.cells[&uid], &cook.registry)?;
    let poses = cell.batches[0]
        .columns
        .iter()
        .find(|c| c.key == Pose::KEY)
        .unwrap()
        .read_fixed::<Pose>()?;
    assert_eq!(poses[1], local);

    let boundary = CellBox {
        mode: CellBoxMode::Manual,
        ..Default::default()
    };
    parent.put(boundary.clone());
    let mut doc = scene(vec![parent, child]);
    // Intact subtree promoted to root, payload preceding a nested boundary,
    // and payload on the boundary itself all need an encodable root.
    for case in 0..3 {
        if case == 1 {
            let mut nested = row(3, Some(2), 0);
            nested.put(boundary.clone());
            doc.entities.push(nested);
            doc.entities[1].put(LodSpec::default());
        } else if case == 2 {
            doc.entities[1].put(boundary.clone());
        }
        let err = build(&doc, &cook)
            .err()
            .expect("a sheared file root must prevent Cook")
            .to_string();
        assert!(
            err.contains("entity 2") && err.contains("Pose") && err.contains("shear"),
            "{err}"
        );
        assert_eq!(doc.entities[1].require::<Pose>()?, local);
    }
    Ok(())
}

#[test]
fn affine_manual_override_uses_the_full_marker_matrix() -> Result<()> {
    let mut ancestor = row(1, None, 0);
    ancestor.put(Pose {
        scale: [10., 1., 1.],
        ..Default::default()
    });
    let mut marker = row(2, Some(1), 0);
    marker.put(Pose {
        translation: [3., 0., 0.],
        rotation: [0., 0., std::f32::consts::FRAC_PI_2],
        ..Default::default()
    });
    marker.put(CellBox {
        mode: CellBoxMode::Manual,
        bounds_override: Some(([-1.; 3], [1.; 3])),
        ..Default::default()
    });
    let mut member = row(3, Some(2), 0);
    member.put(Pose {
        scale: [0.01; 3],
        ..Default::default()
    });
    let map = build(&scene(vec![ancestor, marker, member]), &ColumnCook::new()?)?;
    let desc = &map.entry.manifest.cells[0];
    assert!(desc.is_manual);
    assert!(
        (desc.aabb_min[0] - 20.).abs() < 0.0001 && (desc.aabb_max[0] - 40.).abs() < 0.0001,
        "{:?}..{:?}",
        desc.aabb_min,
        desc.aabb_max
    );
    Ok(())
}

#[test]
fn affine_fixed_sphere_uses_only_the_collapsed_domain_offset_once() -> Result<()> {
    let mut marker = row(1, None, 0);
    let offset = Pose {
        translation: [7., 1., -2.],
        rotation: [0., 0., std::f32::consts::FRAC_PI_2],
        scale: [-2., 3., 1.],
    };
    marker.put(offset);
    marker.put(CellBox {
        mode: CellBoxMode::Manual,
        ..Default::default()
    });
    let mut root = row(2, Some(1), 0);
    root.put(Pose {
        translation: [9., 0., 1.],
        scale: [4.; 3],
        ..Default::default()
    });
    let mut child = row(3, Some(2), 0);
    child.put(Pose {
        translation: [17.; 3],
        ..Default::default()
    });
    let center = [1., 3., 5.];
    child.put(LodSpec {
        bounds_override: Some((center, 2.)),
        ..Default::default()
    });
    let units = collect::collect_partition_units(&scene(vec![marker, root, child]))?;
    let (out, radius) = units[0].records[1]
        .require::<LodSpec>()?
        .bounds_override
        .unwrap();
    assert!(glam::Vec3::from_array(out).abs_diff_eq(offset.point(center).into(), 0.0001));
    assert!((radius - 6.).abs() < 0.0001);
    Ok(())
}

#[test]
fn missing_output_schema_encoder_and_dependency_each_block_cook() -> Result<()> {
    let mut host = row(7, None, 5);
    host.put(Level {
        scene: AssetUid::generate(8, 2),
        data_layers: vec![],
    });
    let doc = scene(vec![host]);
    let reject = |cook: &ColumnCook, reason: &str| {
        let err = build(&doc, cook).err().unwrap().to_string();
        assert!(err.contains("Cell ") && err.contains(reason), "{err}");
    };
    let mut cook = ColumnCook::new()?;
    reject(&cook, "missing dependency");
    cook.encoders.remove(Level::KEY);
    reject(&cook, "missing column encoder falx.level");
    cook.registry.0.get_mut(Level::KEY).unwrap().column = None;
    reject(&cook, "missing column schema falx.level");
    cook.registry.0.remove(Level::KEY);
    reject(&cook, "entity 7: missing column falx.level");
    Ok(())
}

#[test]
fn directory_tree_and_cell_have_independent_identity_and_integrity_checks() -> Result<()> {
    let cook = ColumnCook::new()?;
    let map = build(&scene(vec![row(8, None, 12), row(1, Some(8), 19)]), &cook)?;
    let mut entry = map.entry;
    let uid = entry.manifest.persistent_cell;
    let mut raw = map.cells[&uid].clone();
    let mut directory = entry.encode_v8()?;
    directory[16] ^= 1;
    assert!(MapEntry::decode_v8(&directory).is_err());
    let mut tree = map.hierarchy.clone();
    tree[16] ^= 1;
    assert!(entry.decode_hierarchy_v8(&tree).is_err());
    assert!(entry.decode_hierarchy(&map.hierarchy).is_err());
    raw[16] ^= 1;
    assert!(entry.decode_cell_v8(uid, &raw, &cook.registry).is_err());
    let mut cell = entry.decode_cell_v8(uid, &map.cells[&uid], &cook.registry)?;
    // Give invalid files valid hashes to independently exercise semantic checks.
    let check = |entry: &mut MapEntry, cell: &CellColumns<'_>, why: &str| -> Result<()> {
        let raw = cell.encode(&cook.registry)?;
        entry.hashes.insert(uid, digest(&raw));
        let error = entry
            .decode_cell_v8(uid, &raw, &cook.registry)
            .unwrap_err()
            .to_string();
        assert!(error.contains(why), "{error}");
        Ok(())
    };
    cell.owner = uid;
    check(&mut entry, &cell, "owner")?;
    cell.owner = entry.manifest.world_uid;
    let link = cell.batches[0]
        .columns
        .iter()
        .position(|c| c.key == Hierarchy::KEY)
        .unwrap();
    for (parent, reason) in [(1, "cycle"), (77, "missing parent")] {
        cell.batches[0].columns[link].data.to_mut()[..4].copy_from_slice(&u32::to_le_bytes(parent));
        check(&mut entry, &cell, reason)?;
    }
    cell.batches[0].columns[link].data = pack_fixed(&[[0u32, 9], [0, 9]])?.into();
    check(&mut entry, &cell, "duplicate sibling order")?;
    cell.batches[0].columns.remove(link);
    check(&mut entry, &cell, "missing hierarchy")?;
    Ok(())
}

#[test]
fn manual_and_auto_cells_keep_hlod_and_source_domain_order() -> Result<()> {
    let cook = ColumnCook::new()?;
    let mut manual = row(77, None, 3);
    manual.put(CellBox {
        mode: CellBoxMode::Manual,
        always_loaded: true,
        ..Default::default()
    });
    let mut proxy = row(60, Some(77), 5);
    proxy.put(LodSpec {
        represents_group: Some(44),
        lod_range: Some(500.),
        ..Default::default()
    });
    let mut member = row(4, None, 19);
    member.put(LodSpec {
        parent_group: Some(44),
        lod_range: Some(100.),
        ..Default::default()
    });
    let map = build(&scene(vec![member, proxy, manual]), &cook)?;
    let entry = MapEntry::decode_v8(&map.entry.encode_v8()?)?;
    assert_eq!(entry.manifest.cells.len(), 2);
    let manual = entry.manifest.cells.iter().find(|s| s.is_manual).unwrap();
    assert!(manual.always_loaded);
    let auto = entry.manifest.cells.iter().find(|s| !s.is_manual).unwrap();
    let group = &entry.manifest.groups[0];
    assert_eq!(
        (group.group_id, group.total_children, group.proxy_cell),
        (44, 1, Some(manual.cell_id))
    );
    let tree = entry.decode_hierarchy_v8(&map.hierarchy)?;
    assert_eq!(
        tree.iter()
            .map(|i| (i.id, i.parent, i.order, i.cell))
            .collect::<Vec<_>>(),
        [
            (77, None, 3, None),
            (60, Some(77), 5, Some(manual.cell_uid)),
            (4, None, 19, Some(auto.cell_uid))
        ]
    );
    let mut roots = vec![];
    for uid in [manual.cell_uid, auto.cell_uid] {
        let cell = entry.decode_cell_v8(uid, &map.cells[&uid], &cook.registry)?;
        assert_eq!(cell.shared.len(), 1);
        assert_eq!(cell.shared[0].key, "groups");
        assert_eq!(&cell.shared[0].data[..], &44u32.to_le_bytes());
        let mut world = falx_runtime::ecs::EcsWorld::new();
        let prepared = entry.prepare_cell_v8(uid, &map.cells[&uid], &cook.registry)?;
        let store = falx_runtime::scene::AssetStore::default();
        let groups = [(44, 81)].into();
        let mut options = components::columns::ScenePlacement::new(cell.cell_id, &store);
        options.groups = Some(&groups);
        let mut result = prepared.stage(&mut world, options)?;
        let entity = result.columns.entities()[0];
        assert_eq!(result.remaps.groups, 1);
        if uid == manual.cell_uid {
            assert_eq!(
                world
                    .get::<falx_runtime::scene::HlodProxy>(entity)
                    .unwrap()
                    .0,
                81
            );
        } else {
            assert_eq!(
                world
                    .get::<falx_runtime::scene::HlodMember>(entity)
                    .unwrap()
                    .0,
                81
            );
        }
        result.unload(&mut world)?;
        roots.extend(cell.hierarchy()?);
    }
    assert!(roots.iter().all(|(_, h)| h.parent.is_none()));
    assert!(roots[0].1.order < roots[1].1.order);
    Ok(())
}
