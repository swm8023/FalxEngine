use falx_build::{
    cook::map::project_geometry,
    mesh_source::geometry_model,
    meta::CookPlatform,
    partition::{BuiltMap, CellBuild, ColumnCook},
    project::SceneToml,
    registry::{AssetRecord, AssetRegistry},
};
use falx_runtime::{
    ecs::Component,
    fileloader::{
        cooked::CookedAsset,
        ecs_asset::{Document, FalxComponent, Record},
        uid::{AssetUid, PackagePath, ResourceKind, builtin_uids},
        world_format::{
            WorldPartitionSettings,
            cell_codec::{MapEntry, Purpose, digest},
            columns::{
                Batch, CellColumns, ColumnSchema, Encoding, SharedSchema, VERSION, pack_fixed,
                variable_rows,
            },
        },
    },
    foundation::{Result, binary::sha256},
    scene::{
        Name, Pose,
        assets::fallback_cube_mesh,
        components::{
            CellBox, CellBoxMode, EditorOnly, Hierarchy, Level, Light, LightSpec, LodSpec,
            MeshRenderer, MeshRendererSpec, Visibility,
        },
    },
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Component, FalxComponent, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "demo.score", version = 2, column)]
struct Score {
    points: u16,
    #[falx(min = 0, max = 10)]
    multiplier: f32,
    #[falx(transient)]
    ticks: u32,
}

#[derive(Component, FalxComponent, Serialize, Deserialize)]
#[falx(key = "demo.target")]
struct Target {
    entity: u32,
}

fn modules() -> Result<ColumnCook> {
    let mut cook = ColumnCook::new()?;
    cook.registry.register::<Score>()?;
    cook.register_output::<Target>(ColumnSchema::new(Encoding::LocalRef), |rows, _| {
        let ids = rows
            .iter()
            .map(|r| Ok(r.require::<Target>()?.entity))
            .collect::<Result<Vec<_>>>()?;
        pack_fixed(&ids)
    })?;
    cook.register_output::<Level>(
        ColumnSchema::new(Encoding::DependencyIndex),
        |rows, file| {
            let ids = rows
                .iter()
                .map(|r| file.dependency(r.require::<Level>()?.scene))
                .collect::<Result<Vec<_>>>()?;
            pack_fixed(&ids)
        },
    )?;
    Ok(cook)
}

fn score(points: u16) -> Score {
    Score {
        points,
        multiplier: 1.5,
        ticks: 0,
    }
}

#[test]
fn derived_column_membership_is_part_of_the_cache_key() -> Result<()> {
    #[derive(Component, FalxComponent, Serialize, Deserialize)]
    #[falx(key = "demo.selected")]
    struct Selected {}

    let mut cook = modules()?;
    cook.register_output::<Selected>(ColumnSchema::new(Encoding::Marker), |_, _| Ok(vec![]))?;
    let doc = scene(vec![row(5, None, 2), row(4, None, 3)]);
    let build = |cook: &ColumnCook, previous: &BTreeMap<_, _>| {
        cook.build_map_incremental(
            &doc,
            &AssetRegistry::default(),
            CookPlatform::Pc,
            Purpose::Edit,
            previous,
            |_| unreachable!(),
        )
    };
    cook.include_when::<Selected>(1, |row, _| row.id == 5);
    let old = build(&cook, &BTreeMap::new())?;
    let root = old.entry.manifest.persistent_cell;
    let version = cook.version()?;
    // The schema set is identical. Move the implicit column to the other row.
    cook.include_when::<Selected>(1, |row, _| row.id == 4);
    let next = build(&cook, &old.reuse)?;
    assert_ne!(old.entry.hashes[&root], next.entry.hashes[&root]);
    let file = next
        .entry
        .decode_cell_v8(root, &next.cells[&root], &cook.registry)?;
    assert!(bytes(batch(&file, 4), Selected::KEY).is_empty());
    assert_eq!(batch(&file, 4).ids, [4]);
    cook.include_when::<Selected>(2, |row, _| row.id == 4);
    assert_ne!(cook.version()?, version);
    let updated = build(&cook, &next.reuse)?;
    assert_eq!(updated.cells, next.cells);
    assert_ne!(updated.entry.revision, next.entry.revision);
    Ok(())
}

#[test]
fn local_reference_cannot_target_a_different_file() -> Result<()> {
    let cook = modules()?;
    let mut far = row(5, None, 2);
    far.put(Pose {
        translation: [4000., 0., 0.],
        ..Default::default()
    });
    let mut near = row(4, None, 3);
    near.put(Target { entity: 5 });
    let mut doc = scene(vec![far, near]);
    doc.world_partition = Some(WorldPartitionSettings {
        enabled: true,
        ..Default::default()
    });
    let error = cook
        .build_map_incremental(
            &doc,
            &AssetRegistry::default(),
            CookPlatform::Pc,
            Purpose::Play,
            &BTreeMap::new(),
            |_| unreachable!(),
        )
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("Cell ") && error.contains("entity 4 demo.target: missing entity 5"),
        "{error}"
    );
    Ok(())
}

fn bytes<'a>(batch: &'a Batch<'_>, key: &str) -> &'a [u8] {
    &batch.columns.iter().find(|c| c.key == key).unwrap().data
}

fn index(word: &[u8]) -> u32 {
    u32::from_le_bytes(word.try_into().unwrap())
}

fn batch<'a>(cell: &'a CellColumns<'_>, id: u32) -> &'a Batch<'a> {
    cell.batches.iter().find(|b| b.ids.contains(&id)).unwrap()
}

fn uid(n: u64) -> AssetUid {
    AssetUid::generate(8, n)
}

fn row(id: u32, parent: Option<u32>, order: u32) -> Record {
    let mut row = Record::new(id);
    row.put(Name(format!("node{id}")));
    row.put(Hierarchy { parent, order });
    row.put(Pose::default());
    row
}

fn scene(entities: Vec<Record>) -> Document {
    let mut doc = Document::new("scene", uid(1), "columns".into());
    doc.next_id = entities.iter().map(|r| r.id).max().unwrap_or_default() + 1;
    doc.entities = entities;
    doc
}

fn cook(
    doc: &Document,
    purpose: Purpose,
    previous: &BTreeMap<AssetUid, CellBuild>,
) -> Result<BuiltMap> {
    ColumnCook::new()?.build_map_incremental(
        doc,
        &AssetRegistry::default(),
        CookPlatform::Pc,
        purpose,
        previous,
        |_| panic!("unexpected geometry read"),
    )
}

#[test]
fn unpartitioned_scene_has_three_independent_v8_files() -> Result<()> {
    let built = cook(
        &scene(vec![row(19, None, 7)]),
        Purpose::Edit,
        &BTreeMap::new(),
    )?;
    let resident = built.entry.manifest.persistent_cell;
    assert_eq!(built.cells.len(), 1);
    let directory = built.entry.encode_v8()?;
    for raw in [&built.cells[&resident], &built.hierarchy, &directory] {
        assert_eq!(raw[8..12], VERSION.to_le_bytes());
    }
    let entry = MapEntry::decode_v8(&directory)?;
    assert!(MapEntry::decode(&directory).is_err());
    assert!(MapEntry::decode_v8(&entry.encode()?).is_err());
    assert_eq!(entry.decode_hierarchy_v8(&built.hierarchy)?[0].order, 7);
    let cell = entry.decode_cell_v8(
        resident,
        &built.cells[&resident],
        &ColumnCook::new()?.registry,
    )?;
    assert!(cell.cell_id.is_persistent());
    assert_eq!(
        cell.hierarchy()?,
        [(
            19,
            Hierarchy {
                parent: None,
                order: 7
            }
        )]
    );
    assert!(cell.shared.is_empty() && cell.dependencies.is_empty());
    Ok(())
}

#[test]
fn changing_purpose_invalidates_even_without_editor_only_rows() -> Result<()> {
    let doc = scene(vec![row(19, None, 0)]);
    let edit = cook(&doc, Purpose::Edit, &BTreeMap::new())?;
    let play = cook(&doc, Purpose::Play, &edit.reuse)?;
    assert_eq!(play.cells.len(), 1);
    assert_ne!(play.entry.revision, edit.entry.revision);
    let release = cook(&doc, Purpose::Release, &play.reuse)?;
    assert_eq!(release.cells.len(), 1);
    assert_ne!(release.entry.revision, play.entry.revision);
    Ok(())
}

// Exercise the module boundary with selected light/model fields. Full business
// adapters and ECS resource ownership are independent of the Cook directory.
fn render_modules() -> Result<ColumnCook> {
    let mut cook = modules()?;
    cook.register_output::<Light>(
        ColumnSchema::new(Encoding::fixed::<[f32; 2]>()),
        |rows, _| {
            let mut values = vec![];
            for row in rows {
                let light = row.require::<LightSpec>()?;
                values.push([light.intensity, light.range]);
            }
            pack_fixed(&values)
        },
    )?;
    cook.register_output::<MeshRenderer>(
        ColumnSchema {
            encoding: Encoding::SharedIndex("models"),
            shared: &[SharedSchema {
                key: "models",
                encoding: Encoding::Fixed {
                    width: 16 + 32 + 4,
                    validate: |row, refs| refs.dependency(index(&row[48..])).map(|_| ()),
                },
            }],
        },
        |rows, file| {
            let mut indices = vec![];
            for row in rows {
                let model = file.inputs[&row.id].model.as_ref().unwrap();
                let geometry = file.dependency(model.definition.levels[0].geometry)?;
                let mut descriptor = model.definition.uid.as_bytes().to_vec();
                descriptor.extend_from_slice(&sha256(model.version.as_bytes()));
                descriptor.extend_from_slice(&geometry.to_le_bytes());
                indices.push(file.intern("models", descriptor)?);
            }
            pack_fixed(&indices)
        },
    )?;
    cook.register_output::<LodSpec>(
        ColumnSchema::new(Encoding::fixed::<[u32; 2]>()),
        |rows, file| {
            let mut values = vec![];
            for row in rows {
                let authored = row.read::<LodSpec>()?.and_then(|v| v.lod_range).is_some();
                values.push([
                    file.inputs[&row.id].range.unwrap_or_default().to_bits(),
                    authored as u32,
                ]);
            }
            pack_fixed(&values)
        },
    )?;
    Ok(cook)
}

fn check_affine_bounds(poses: &[Pose], manual: bool, min: [f32; 3], max: [f32; 3]) -> Result<()> {
    use glam::{Mat4, Vec3};
    let mut assets = AssetRegistry::default();
    assets.register_builtins()?;
    let mesh = builtin_uids::cube_mesh();
    let mut model = geometry_model(mesh, &fallback_cube_mesh().geometry_info())?;
    model.aabb_min = min;
    model.aabb_max = max;
    assets.models.insert(mesh, model);
    let mut rows = Vec::new();
    let mut reference = Mat4::IDENTITY;
    for (i, &pose) in poses.iter().enumerate() {
        let id = i as u32 + 1;
        let mut r = row(id, (i > 0).then_some(id - 1), 0);
        r.put(pose);
        if manual && i == 0 {
            r.put(CellBox {
                mode: CellBoxMode::Manual,
                ..Default::default()
            });
        }
        if i + 1 == poses.len() {
            r.put(MeshRendererSpec::new(mesh));
        }
        rows.push(r);
        let [x, y, z] = pose.rotation;
        reference *= Mat4::from_translation(pose.translation.into())
            * Mat4::from_rotation_z(z)
            * Mat4::from_rotation_y(y)
            * Mat4::from_rotation_x(x)
            * Mat4::from_scale(pose.scale.into());
    }
    let mut doc = scene(rows);
    doc.world_partition = Some(WorldPartitionSettings {
        enabled: true,
        ..Default::default()
    });
    let cook = render_modules()?;
    let map = cook.build_map_incremental(
        &doc,
        &assets,
        CookPlatform::Pc,
        Purpose::Play,
        &BTreeMap::new(),
        |id| project_geometry(id, "cube".into(), CookedAsset::Mesh(fallback_cube_mesh())),
    )?;
    let tree = map.entry.decode_hierarchy_v8(&map.hierarchy)?;
    let leaf = tree.last().unwrap();
    assert_eq!(tree.len(), poses.len());
    assert_eq!(leaf.id, poses.len() as u32);
    assert_eq!(leaf.parent, Some(leaf.id - 1));
    assert_eq!(map.entry.manifest.cells.len(), 1);
    let desc = &map.entry.manifest.cells[0];
    assert_eq!(desc.is_manual, manual);
    assert_eq!(leaf.cell, Some(desc.cell_uid));
    let cell =
        map.entry
            .decode_cell_v8(desc.cell_uid, &map.cells[&desc.cell_uid], &cook.registry)?;
    let mut mounted = Mat4::IDENTITY;
    let links = cell.hierarchy()?;
    let first_id = if manual { 2 } else { 1 };
    assert_eq!(links.len(), poses.len() - usize::from(manual));
    for (index, (id, h)) in links.into_iter().enumerate() {
        assert_eq!(id, first_id + index as u32);
        assert_eq!(h.parent, (index > 0).then_some(id - 1));
        let b = batch(&cell, id);
        let i = b.ids.iter().position(|&v| v == id).unwrap();
        let pose = b
            .columns
            .iter()
            .find(|c| c.key == Pose::KEY)
            .unwrap()
            .read_fixed::<Pose>()?[i];
        if !manual || id != 2 {
            assert_eq!(pose, poses[id as usize - 1]);
        }
        mounted *= pose.matrices().0;
    }
    let corners = (0..8).map(|bits| {
        let corner = std::array::from_fn(|i| if bits & (1 << i) == 0 { min[i] } else { max[i] });
        reference.transform_point3(Vec3::from_array(corner))
    });
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for p in corners {
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let (tree_min, tree_max) = leaf.bounds;
    println!(
        "manual={manual}: reference X max {}, hierarchy {}, partition {}",
        hi.x, tree_max[0], desc.aabb_max[0]
    );
    assert!(
        lo.abs_diff_eq(tree_min.into(), 0.0001) && hi.abs_diff_eq(tree_max.into(), 0.0001),
        "hierarchy {:?}, reference {lo:?}..{hi:?}",
        leaf.bounds
    );
    assert!(
        (lo + Vec3::splat(0.0001)).cmpge(desc.aabb_min.into()).all()
            && (hi - Vec3::splat(0.0001)).cmple(desc.aabb_max.into()).all(),
        "partition {:?}..{:?}, reference {lo:?}..{hi:?}",
        desc.aabb_min,
        desc.aabb_max
    );
    if poses == QUARTER_TURN {
        assert!((hi.x - 40.).abs() < 0.0001);
        assert!((desc.aabb_max[0] - 40.).abs() < 0.0001);
    }
    assert!(
        mounted.abs_diff_eq(reference, 0.0001),
        "{mounted:?} vs {reference:?}"
    );
    Ok(())
}

const QUARTER_TURN: [Pose; 2] = [
    Pose {
        translation: [0.; 3],
        rotation: [0.; 3],
        scale: [10., 1., 1.],
    },
    Pose {
        translation: [3., 0., 0.],
        rotation: [0., 0., std::f32::consts::FRAC_PI_2],
        scale: [1.; 3],
    },
];

#[test]
fn affine_intact_hierarchy_reaches_x40() -> Result<()> {
    check_affine_bounds(&QUARTER_TURN, false, [-1.; 3], [1.; 3])
}

#[test]
fn affine_manual_boundary_reaches_x40_and_keeps_world_pose() -> Result<()> {
    check_affine_bounds(&QUARTER_TURN, true, [-1.; 3], [1.; 3])
}

#[test]
fn affine_mirrored_nonuniform_chain_keeps_shear_below_the_file_root() -> Result<()> {
    let poses = [
        Pose {
            translation: [7., -1., 4.],
            rotation: [0.4, 0.9, -0.2],
            scale: [-2., 2., 2.],
        },
        Pose {
            translation: [6., 1., -5.],
            rotation: [-0.7, 0.2, 0.9],
            scale: [3., 0.5, 1.7],
        },
        Pose {
            translation: [2., 0., -8.],
            rotation: [0.9, -0.3, 0.6],
            scale: [1., 2., 1.],
        },
    ];
    for manual in [false, true] {
        check_affine_bounds(&poses, manual, [-3., 0.2, 1.], [1., 4., 2.])?;
    }
    Ok(())
}

#[test]
fn final_layout_uses_inherited_lod_and_preserves_explicit_defaults() -> Result<()> {
    let mut assets = AssetRegistry::default();
    assets.register_builtins()?;
    let mesh = builtin_uids::cube_mesh();
    let mut model = geometry_model(mesh, &fallback_cube_mesh().geometry_info())?;
    model.uid = uid(90);
    assets.models.insert(model.uid, model.clone());
    model.uid = uid(91);
    model.lod.lod_range = Some(300.);
    assets.models.insert(model.uid, model);
    let mut doc = scene(vec![row(10, None, 9), row(11, None, 10)]);
    doc.entities[1].put(score(312));
    let source = SceneToml::parse(
        "small-scene",
        include_bytes!("../../../../examples/small-scene/assets/scenes/main.scene.toml"),
    )?;
    doc.entities.extend(
        source
            .entities
            .iter()
            .filter(|r| r.components.contains_key(LightSpec::KEY))
            .cloned(),
    );
    for (id, model) in [(20, 90), (21, 91), (22, 91), (23, 90)] {
        let mut r = row(id, None, id);
        r.put(MeshRendererSpec::new(uid(model)));
        if id == 22 {
            r.put(LodSpec {
                lod_range: Some(300.),
                ..Default::default()
            });
        }
        doc.entities.push(r);
    }
    doc.next_id = 24;
    let cook = render_modules()?;
    let build = |doc: &Document, assets: &AssetRegistry, prior: &BTreeMap<_, _>, version: &str| {
        cook.build_map_incremental(doc, assets, CookPlatform::Web, Purpose::Edit, prior, |id| {
            assert_eq!(id, mesh);
            project_geometry(id, version.into(), CookedAsset::Mesh(fallback_cube_mesh()))
        })
    };
    let map = build(&doc, &assets, &BTreeMap::new(), "geo1")?;
    let root = map.entry.manifest.persistent_cell;
    let raw = &map.cells[&root];
    assert_eq!(map.entry.hashes[&root], digest(raw));
    assert_eq!(
        map.entry.hashes[&map.entry.hierarchy_uid],
        digest(&map.hierarchy)
    );
    let cell = map.entry.decode_cell_v8(root, raw, &cook.registry)?;
    assert_eq!(cell.batches.len(), 5);
    assert_eq!(
        map.dependencies,
        [mesh, builtin_uids::default_material()].into()
    );
    assert_eq!(cell.dependencies.len(), 2);
    assert_eq!(cell.shared.len(), 1);
    assert_eq!(cell.shared[0].rows, 2);
    assert_eq!(batch(&cell, 20).ids, [20, 23]);
    assert_eq!(batch(&cell, 21).ids, [21, 22]);
    for (id, model) in [(20, uid(90)), (21, uid(91))] {
        let rows = bytes(batch(&cell, id), MeshRendererSpec::KEY);
        assert_eq!(&rows[..4], &rows[4..]);
        let offset = index(&rows[..4]) as usize * 52;
        let descriptor = &cell.shared[0].data[offset..offset + 52];
        assert_eq!(&descriptor[..16], model.as_bytes());
        assert_eq!(
            cell.dependencies[index(&descriptor[48..]) as usize].uid,
            mesh
        );
    }
    assert_eq!(
        bytes(batch(&cell, 21), LodSpec::KEY),
        pack_fixed(&[[300f32.to_bits(), 0], [300f32.to_bits(), 1]])?
    );
    assert_eq!(batch(&cell, 2).ids, [2, 3, 4]);
    assert_eq!(
        bytes(batch(&cell, 2), LightSpec::KEY),
        pack_fixed(&[[3.2f32, 40.], [6.5, 9.], [8., 12.]])?
    );
    assert_eq!(bytes(batch(&cell, 11), Score::KEY), [56, 1, 0, 0, 192, 63]);
    for b in &cell.batches {
        let n = b.ids.len();
        assert_eq!(bytes(b, Pose::KEY).len(), 36 * n);
        assert_eq!(bytes(b, Hierarchy::KEY).len(), 8 * n);
        assert_eq!(bytes(b, Visibility::KEY), vec![1; n]);
        let names: Vec<_> = variable_rows(bytes(b, Name::KEY), n)?.collect();
        for (&id, name) in b.ids.iter().zip(names) {
            let source = doc.entities.iter().find(|r| r.id == id).unwrap();
            assert_eq!(name, source.require::<Name>()?.0.as_bytes());
        }
        if b.ids[0] < 20 {
            assert!(
                !b.columns
                    .iter()
                    .any(|c| matches!(c.key, MeshRendererSpec::KEY | LodSpec::KEY))
            );
        }
    }
    assert_eq!(
        batch(&cell, 10).payload_bytes(),
        4 + 36 + 8 + 1 + 8 + "node10".len()
    );
    doc.entities.reverse();
    let reordered = build(&doc, &assets, &BTreeMap::new(), "geo1")?;
    assert_eq!(reordered.cells, map.cells);
    assert_eq!(reordered.hierarchy, map.hierarchy);
    assert_eq!(reordered.entry.encode_v8()?, map.entry.encode_v8()?);
    assert!(build(&doc, &assets, &map.reuse, "geo1")?.cells.is_empty());
    let changed = build(&doc, &assets, &map.reuse, "geo2")?;
    assert_ne!(changed.entry.revision, map.entry.revision);
    assert_ne!(changed.entry.hashes[&root], map.entry.hashes[&root]);
    assert_eq!(changed.cells.len(), 1);
    assets.models.get_mut(&uid(91)).unwrap().lod.lod_range = Some(350.);
    let changed = build(&doc, &assets, &map.reuse, "geo1")?;
    assert_ne!(changed.cells[&root], *raw);
    Ok(())
}

fn scene_asset(assets: &mut AssetRegistry, id: AssetUid) -> Result<()> {
    assets.insert(AssetRecord {
        uid: id,
        package_path: PackagePath::parse(&format!("/assets/scenes/{id}"))?,
        kind: ResourceKind::Scene,
        source_file: format!("assets/scenes/{id}.scene.toml"),
        meta_file: None,
        sub_name: None,
        sub_index: None,
        source_hash: "source1".into(),
        is_builtin: false,
    })
}

fn placement(id: u32, order: u32, scene: AssetUid) -> Record {
    let mut host = row(id, None, order);
    host.put(Level {
        scene,
        data_layers: vec![],
    });
    host
}

#[test]
fn nested_placements_resolve_forward_and_parent_links_after_permutation() -> Result<()> {
    let mut assets = AssetRegistry::default();
    let cook = modules()?;
    let child = uid(2);
    let leaf = uid(3);
    for id in [child, leaf] {
        scene_asset(&mut assets, id)?;
    }
    let build = |doc: &Document| {
        cook.build_map_incremental(
            doc,
            &assets,
            CookPlatform::Pc,
            Purpose::Play,
            &BTreeMap::new(),
            |_| unreachable!(),
        )
    };
    let parent = build(&scene(vec![
        placement(9, 8, child),
        placement(30, 3, child),
    ]))?;
    assert_eq!(parent.dependencies, [child].into());
    let parent_uid = parent.entry.manifest.persistent_cell;
    let parent =
        parent
            .entry
            .decode_cell_v8(parent_uid, &parent.cells[&parent_uid], &cook.registry)?;
    assert_eq!(parent.batches.len(), 1);
    assert_eq!(parent.batches[0].ids, [30, 9]);
    assert_eq!(bytes(&parent.batches[0], Level::KEY), [0; 8]);
    assert_eq!(parent.dependencies[0].uid, child);

    let mut target = row(91, Some(9), 2);
    target.put(Target { entity: 5 });
    let mut other = row(5, Some(9), 18);
    other.put(score(14));
    let mut doc = scene(vec![
        other,
        row(9, None, 6),
        target,
        placement(30, 1, leaf),
        row(72, Some(9), 9),
    ]);
    doc.uid = child;
    let map = build(&doc)?;
    let root = map.entry.manifest.persistent_cell;
    let mut cell = map
        .entry
        .decode_cell_v8(root, &map.cells[&root], &cook.registry)?;
    assert_eq!(cell.dependencies.len(), 1);
    assert_eq!(cell.dependencies[0].uid, leaf);
    assert_eq!(index(bytes(batch(&cell, 30), Level::KEY)), 0);
    let mut entry = map.entry.clone();
    let mut placements = Vec::new();
    for &host in &parent.batches[0].ids {
        cell.batches.reverse();
        for b in &mut cell.batches {
            b.columns.reverse();
        }
        let raw = cell.encode(&cook.registry)?;
        entry.hashes.insert(root, digest(&raw));
        let placed = entry.decode_cell_v8(root, &raw, &cook.registry)?;
        let links = placed.hierarchy()?;
        assert_eq!(
            links
                .iter()
                .map(|(id, h)| (*id, h.parent, h.order))
                .collect::<Vec<_>>(),
            [
                (30, None, 1),
                (9, None, 6),
                (91, Some(9), 2),
                (72, Some(9), 9),
                (5, Some(9), 18)
            ]
        );
        // The placement owns its entire file ID space, even with overlapping
        // host IDs. Lookup must follow persistent IDs, never a batch offset.
        let local: BTreeMap<_, _> = placed
            .batches
            .iter()
            .flat_map(|b| b.ids.iter().copied())
            .map(|id| (id, (host, id)))
            .collect();
        let target = index(bytes(batch(&placed, 91), Target::KEY));
        let parent = links
            .iter()
            .find(|(id, _)| *id == 91)
            .unwrap()
            .1
            .parent
            .unwrap();
        placements.push((local[&parent], local[&target], local[&30]));
    }
    assert_eq!(
        placements,
        [((30, 9), (30, 5), (30, 30)), ((9, 9), (9, 5), (9, 30))]
    );
    Ok(())
}

#[test]
fn filters_editor_subtrees_before_model_resolution_and_rejects_surviving_refs() -> Result<()> {
    let cook = modules()?;
    let mut marker = row(40, None, 7);
    marker.put(EditorOnly {});
    let mut doc = scene(vec![
        row(6, Some(40), 0),
        row(10, None, 33),
        marker,
        row(3, Some(6), 0),
    ]);
    let build = |doc: &Document, purpose| {
        cook.build_map_incremental(
            doc,
            &AssetRegistry::default(),
            CookPlatform::Web,
            purpose,
            &BTreeMap::new(),
            |_| panic!("filtered model loaded"),
        )
    };
    let edit = build(&doc, Purpose::Edit)?;
    let root = edit.entry.manifest.persistent_cell;
    let cell = edit
        .entry
        .decode_cell_v8(root, &edit.cells[&root], &cook.registry)?;
    assert_eq!(cell.hierarchy()?.len(), 4);
    assert!(bytes(batch(&cell, 40), EditorOnly::KEY).is_empty());
    doc.entities[3].put(MeshRendererSpec::new(uid(60)));
    for purpose in [Purpose::Play, Purpose::Release] {
        let map = build(&doc, purpose)?;
        let tree = map.entry.decode_hierarchy_v8(&map.hierarchy)?;
        assert_eq!(tree.len(), 1);
        assert_eq!((tree[0].id, tree[0].order), (10, 33));
        assert_eq!(map.next_order, 34);
        assert_eq!(
            map.entry
                .decode_cell_v8(root, &map.cells[&root], &cook.registry)?
                .batches[0]
                .ids,
            [10]
        );
        assert!(map.dependencies.is_empty());
    }
    doc.entities[1].put(Target { entity: 3 });
    let error = build(&doc, Purpose::Play).err().unwrap().to_string();
    assert!(
        error.contains("entity 10 demo.target") && error.contains("missing entity 3"),
        "{error}"
    );
    Ok(())
}

#[test]
fn schema_dependencies_and_platform_only_invalidate_affected_files() -> Result<()> {
    let mut modules = modules()?;
    let mut assets = AssetRegistry::default();
    scene_asset(&mut assets, uid(2))?;
    let mut logic = row(7, None, 41);
    logic.put(score(28));
    logic.put(Pose {
        translation: [4000., 0., 0.],
        ..Default::default()
    });
    let mut doc = scene(vec![logic, placement(30, 3, uid(2))]);
    doc.world_partition = Some(WorldPartitionSettings {
        enabled: true,
        ..Default::default()
    });
    let build =
        |modules: &ColumnCook, assets: &AssetRegistry, platform, previous: &BTreeMap<_, _>| {
            modules.build_map_incremental(
                &doc,
                assets,
                platform,
                Purpose::Play,
                previous,
                |_| unreachable!(),
            )
        };
    let initial = build(&modules, &assets, CookPlatform::Pc, &BTreeMap::new())?;
    let dir = MapEntry::decode_v8(&initial.entry.encode_v8()?)?;
    let tree = dir.decode_hierarchy_v8(&initial.hierarchy)?;
    let scene_uid = tree[0].cell.unwrap();
    let score_uid = tree[1].cell.unwrap();
    assert_ne!(scene_uid, score_uid);
    assert_eq!(initial.cells.len(), 3);
    assert_eq!(initial.reuse[&scene_uid].resources, [uid(2)]);
    let prior = &initial.reuse;
    let warm = build(&modules, &assets, CookPlatform::Pc, prior)?;
    assert!(warm.cells.is_empty());
    assert_eq!(warm.entry.encode_v8()?, initial.entry.encode_v8()?);
    assert_eq!(warm.dependencies, initial.dependencies);
    let android = build(&modules, &assets, CookPlatform::Android, prior)?;
    assert_eq!(android.cells.len(), 3);
    assert_ne!(android.entry.revision, dir.revision);

    assets.records.get_mut(&uid(2)).unwrap().source_hash = "source2".into();
    let changed = build(&modules, &assets, CookPlatform::Pc, prior)?;
    assert_eq!(
        changed.cells.keys().copied().collect::<Vec<_>>(),
        [scene_uid]
    );
    assert_eq!(changed.hierarchy, initial.hierarchy);
    assert_eq!(changed.entry.hashes[&score_uid], dir.hashes[&score_uid]);
    assert_ne!(changed.entry.hashes[&scene_uid], dir.hashes[&scene_uid]);
    let changed_file =
        changed
            .entry
            .decode_cell_v8(scene_uid, &changed.cells[&scene_uid], &modules.registry)?;
    assert_eq!(changed_file.dependencies[0].digest, sha256(b"source2"));
    assert!(
        dir.decode_cell_v8(scene_uid, &changed.cells[&scene_uid], &modules.registry)
            .is_err()
    );
    modules.dependency_versions.insert(uid(2), "source1".into());
    assert!(
        build(&modules, &assets, CookPlatform::Pc, prior)?
            .cells
            .is_empty()
    );
    let version = modules.version()?;
    modules.registry.0.get_mut(Score::KEY).unwrap().version += 1;
    assert_ne!(modules.version()?, version);
    let bumped = build(&modules, &assets, CookPlatform::Pc, prior)?;
    assert_eq!(
        bumped.cells.keys().copied().collect::<Vec<_>>(),
        [score_uid]
    );
    assert!(
        dir.decode_cell_v8(score_uid, &initial.cells[&score_uid], &modules.registry)
            .is_err()
    );
    let cell =
        bumped
            .entry
            .decode_cell_v8(score_uid, &bumped.cells[&score_uid], &modules.registry)?;
    assert_eq!(cell.hierarchy()?[0].1.order, 41);
    let score_column = cell.batches[0]
        .columns
        .iter()
        .find(|c| c.key == Score::KEY)
        .unwrap();
    assert_eq!(score_column.read_fixed::<Score>()?, [score(28)]);
    Ok(())
}
