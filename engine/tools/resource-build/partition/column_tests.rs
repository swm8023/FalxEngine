use super::*;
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
    reject(&cook, "entity 7: missing column falx.level");
    cook.registry.register::<Level>()?;
    reject(&cook, "missing column schema falx.level");
    let mut cook = ColumnCook::new()?;
    let schema = ColumnSchema::new(Encoding::DependencyIndex);
    cook.registry.register_schema::<Level>(schema)?;
    reject(&cook, "missing column encoder falx.level");
    let mut cook = ColumnCook::new()?;
    cook.register_output::<Level>(schema, |_, _| unreachable!())?;
    reject(&cook, "missing dependency");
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
    let mut cook = ColumnCook::new()?;
    cook.register_output::<LodSpec>(
        ColumnSchema::new(Encoding::fixed::<[u32; 2]>()),
        |rows, _| {
            let mut links = vec![];
            for row in rows {
                let lod = row.require::<LodSpec>()?;
                links.push([
                    lod.represents_group.unwrap_or_default(),
                    lod.parent_group.unwrap_or_default(),
                ]);
            }
            pack_fixed(&links)
        },
    )?;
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
        roots.extend(cell.hierarchy()?);
    }
    assert!(roots.iter().all(|(_, h)| h.parent.is_none()));
    assert!(roots[0].1.order < roots[1].1.order);
    Ok(())
}
