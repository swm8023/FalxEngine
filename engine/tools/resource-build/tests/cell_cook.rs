use falx_build::{
    cook::map::project_geometry,
    mesh_source::geometry_model,
    meta::CookPlatform,
    partition::{BuiltMap, CellBuild, ColumnCook},
    registry::{AssetRecord, AssetRegistry},
};
use falx_runtime::{
    ecs::{ColumnWrite, Component, EcsWorld},
    fileloader::{
        cooked::CookedAsset,
        ecs_asset::{Document, FalxComponent, Record},
        uid::{AssetUid, PackagePath, ResourceKind, builtin_uids},
        world_format::{
            WorldPartitionSettings,
            cell_codec::{MapEntry, Purpose, digest},
            columns::{
                Batch, CellColumns, ColumnSchema, Encoding, VERSION, pack_fixed, scene_registry,
                variable_rows,
            },
        },
    },
    foundation::{Result, binary::sha256},
    scene::{
        AssetStore, Lod, LodState, MeshDescriptors, Name, Pose, WorldBounds, WorldTransform,
        assets::fallback_cube_mesh,
        components::{
            CellBox, CellBoxMode, EditorOnly, Hierarchy, Level, Light, LightSpec, LodSpec,
            MeshRenderer, MeshRendererSpec, Visibility, columns::ScenePlacement,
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
    let directory = built.entry.encode()?;
    for raw in [&built.cells[&resident], &built.hierarchy, &directory] {
        assert_eq!(raw[8..12], VERSION.to_le_bytes());
    }
    let entry = MapEntry::decode(&directory)?;
    let mut old = entry.encode()?;
    old[8..12].copy_from_slice(&7u32.to_le_bytes());
    assert!(
        MapEntry::decode(&old)
            .unwrap_err()
            .to_string()
            .contains("rebuild")
    );
    let mut old_tree = built.hierarchy.clone();
    old_tree[8..12].copy_from_slice(&7u32.to_le_bytes());
    let mut wrong = entry.clone();
    wrong.hashes.insert(entry.hierarchy_uid, digest(&old_tree));
    assert!(
        wrong
            .decode_hierarchy(&old_tree)
            .unwrap_err()
            .to_string()
            .contains("rebuild")
    );
    assert_eq!(entry.decode_hierarchy(&built.hierarchy)?[0].order, 7);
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
    let cook = modules()?;
    let map = cook.build_map_incremental(
        &doc,
        &assets,
        CookPlatform::Pc,
        Purpose::Play,
        &BTreeMap::new(),
        |id| project_geometry(id, "cube".into(), CookedAsset::Mesh(fallback_cube_mesh())),
    )?;
    let tree = map.entry.decode_hierarchy(&map.hierarchy)?;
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
    model.cluster_rendering = false;
    model.lod.lod_range = Some(300.);
    assets.models.insert(model.uid, model);
    let mut doc = scene(vec![row(10, None, 9), row(11, None, 10)]);
    doc.entities[1].put(score(312));
    // This round trip must also run in an isolated worktree without private examples.
    use falx_runtime::fileloader::cooked::LightKind;
    for (id, kind, intensity, range) in [
        (2, LightKind::Directional, 3.2, 40.),
        (3, LightKind::Point, 6.5, 9.),
        (4, LightKind::Spot, 8., 12.),
    ] {
        let mut light = row(id, None, id - 1);
        light.put(LightSpec {
            kind,
            intensity,
            range,
            cast_shadow: id == 2,
            ..Default::default()
        });
        doc.entities.push(light);
    }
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
    let cook = modules()?;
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
    // Only the explicitly authored Edit row receives a source LodSpec.
    assert_eq!(cell.batches.len(), 6);
    assert_eq!(
        map.dependencies,
        [mesh, builtin_uids::default_material()].into()
    );
    assert_eq!(cell.dependencies.len(), 2);
    assert_eq!(cell.shared.len(), 1);
    assert_eq!(cell.shared[0].rows, 2);
    assert_eq!(batch(&cell, 20).ids, [20, 23]);
    assert_eq!(batch(&cell, 21).ids, [21]);
    assert_eq!(batch(&cell, 22).ids, [22]);
    let mut world = EcsWorld::new();
    let store = AssetStore::default();
    let mut mounted = map
        .entry
        .prepare_cell_v8(root, raw, &cook.registry)?
        .stage(&mut world, ScenePlacement::new(cell.cell_id, &store))?;
    assert_eq!(mounted.remaps.models, 2);
    for (id, model) in [(20, uid(90)), (21, uid(91)), (22, uid(91)), (23, uid(90))] {
        let entity = mounted.columns.entity(id).unwrap();
        let renderer = world.get::<MeshRenderer>(entity).unwrap();
        let descriptors = world.resource::<MeshDescriptors>();
        assert_eq!(
            descriptors.get(renderer.handle()),
            Some(&assets.models[&model])
        );
        assert_eq!(descriptors.resolve(renderer, 0, &[])?.geometry, mesh);
        assert_eq!(
            descriptors.get(renderer.handle()).unwrap().cluster_rendering,
            model == uid(90)
        );
        assert_eq!(
            world.get::<Lod>(entity).map(Lod::max_range),
            (model == uid(91)).then_some(300.)
        );
        assert_eq!(
            world.get::<LodSpec>(entity).and_then(|v| v.lod_range),
            (id == 22).then_some(300.)
        );
    }
    assert_eq!(batch(&cell, 2).ids, [2, 3, 4]);
    for (id, intensity, range) in [(2, 3.2, 40.), (3, 6.5, 9.), (4, 8., 12.)] {
        let light = &world
            .get::<Light>(mounted.columns.entity(id).unwrap())
            .unwrap()
            .0;
        assert_eq!((light.intensity, light.range), (intensity, range));
        assert_eq!(
            light,
            &doc.entities
                .iter()
                .find(|r| r.id == id)
                .unwrap()
                .require::<LightSpec>()?
        );
    }
    mounted.unload(&mut world)?;
    assert!(world.resource::<MeshDescriptors>().is_empty());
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
    assert_eq!(reordered.entry.encode()?, map.entry.encode()?);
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
    assert_eq!(
        variable_rows(bytes(&parent.batches[0], Level::KEY), 2)?
            .map(index)
            .collect::<Vec<_>>(),
        [0, 0]
    );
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
    assert_eq!(
        index(
            variable_rows(bytes(batch(&cell, 30), Level::KEY), 1)?
                .next()
                .unwrap()
        ),
        0
    );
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
        let tree = map.entry.decode_hierarchy(&map.hierarchy)?;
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
    let dir = MapEntry::decode(&initial.entry.encode()?)?;
    let tree = dir.decode_hierarchy(&initial.hierarchy)?;
    let scene_uid = tree[0].cell.unwrap();
    let score_uid = tree[1].cell.unwrap();
    assert_ne!(scene_uid, score_uid);
    assert_eq!(initial.cells.len(), 3);
    assert_eq!(initial.reuse[&scene_uid].resources, [uid(2)]);
    let prior = &initial.reuse;
    let warm = build(&modules, &assets, CookPlatform::Pc, prior)?;
    assert!(warm.cells.is_empty());
    assert_eq!(warm.entry.encode()?, initial.entry.encode()?);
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

fn geometry_map(doc: &Document, assets: &AssetRegistry, purpose: Purpose) -> Result<BuiltMap> {
    modules()?.build_map_incremental(
        doc,
        assets,
        CookPlatform::Pc,
        purpose,
        &BTreeMap::new(),
        |id| project_geometry(id, "v1".into(), CookedAsset::Mesh(fallback_cube_mesh())),
    )
}

#[test]
fn three_production_batches_share_one_model_for_256_rows() -> Result<()> {
    use falx_runtime::{
        fileloader::{cooked::LightKind, world_format::CellId},
        scene::{Lightmap, LodLeases, PlanarReflection, components::columns::PreparedScene},
    };
    let mut assets = AssetRegistry::default();
    assets.register_builtins()?;
    let mesh = builtin_uids::cube_mesh();
    let mut model = geometry_model(mesh, &fallback_cube_mesh().geometry_info())?;
    model.uid = uid(92);
    // A lone threshold does not introduce a cut.
    model.lod.thresholds = vec![50.];
    assets.models.insert(model.uid, model);
    let rows = (1..=256)
        .map(|id| {
            let mut r = row(id, None, id - 1);
            match id {
                1..=192 => r.put(MeshRendererSpec::new(uid(92))),
                193..=240 => r.put(LightSpec {
                    kind: LightKind::Point,
                    intensity: id as f32,
                    ..Default::default()
                }),
                _ => r.put(score(id as u16)),
            }
            r
        })
        .collect();
    let map = geometry_map(&scene(rows), &assets, Purpose::Release)?;
    let root = map.entry.manifest.persistent_cell;
    let raw = &map.cells[&root];
    let mut reader = scene_registry()?;
    reader.register::<Score>()?;
    let cell = map.entry.decode_cell_v8(root, raw, &reader)?;
    assert_eq!(cell.batches.len(), 3);
    assert_eq!(cell.shared.len(), 1);
    assert_eq!((cell.shared[0].key, cell.shared[0].rows), ("models", 1));
    assert_eq!(cell.dependencies.len(), 2);
    println!(
        "file={} dependencies={} shared={:?}",
        raw.len(),
        cell.dependencies.len(),
        cell.shared
            .iter()
            .map(|t| (t.key, t.rows, t.data.len()))
            .collect::<Vec<_>>()
    );
    for (id, rows, key, width) in [
        (1, 192, MeshRenderer::KEY, 14),
        (193, 48, Light::KEY, 54),
        (241, 16, Score::KEY, 6),
    ] {
        let b = batch(&cell, id);
        assert_eq!(b.ids.len(), rows);
        assert_eq!(b.columns.len(), 5);
        assert_eq!(bytes(b, key).len(), rows * width);
        assert_eq!(bytes(b, Pose::KEY).len(), rows * 36);
        assert_eq!(bytes(b, Visibility::KEY).len(), rows);
        assert_eq!(bytes(b, Hierarchy::KEY).len(), rows * 8);
        println!(
            "rows={rows} payload={} id={} columns={:?}",
            b.payload_bytes(),
            rows * 4,
            b.columns
                .iter()
                .map(|c| (c.key, c.data.len()))
                .collect::<Vec<_>>()
        );
    }

    let mut missing = cell.clone();
    missing.batches[0].columns.retain(|c| c.key != Pose::KEY);
    let err = PreparedScene::decode(
        "missing",
        &missing.encode(&reader)?,
        &reader,
        Purpose::Release,
        "pc",
    )
    .err()
    .unwrap();
    assert!(
        err.0.contains("batch 0: missing column falx.transform"),
        "{err}"
    );
    println!("rejected: {err}");
    let mut missing = cell.clone();
    missing.shared.clear();
    let err = missing.encode(&reader).unwrap_err();
    assert!(err.0.contains("missing shared block models"), "{err}");
    println!("rejected: {err}");

    let mut world = EcsWorld::new();
    // ECS resources have backing entities. Measure user rows against the
    // initialized World, with the same descriptor resource before and after.
    world.init_resource::<MeshDescriptors>();
    let table = world.resource_entity::<MeshDescriptors>().unwrap();
    let baseline = world.entity_count();
    let store = AssetStore::default();
    let prepare = || map.entry.prepare_cell_v8(root, raw, &reader);
    let mut mounted = prepare()?.stage(&mut world, ScenePlacement::new(CellId(10), &store))?;
    assert_eq!(mounted.remaps.models, 1);
    assert_eq!(
        (
            mounted.remaps.overrides,
            mounted.remaps.rules,
            mounted.remaps.rule_users
        ),
        (0, 0, 0)
    );
    assert_eq!(mounted.columns.reference_lookups, 0);
    assert_eq!(mounted.columns.stats.len(), 3);
    let mut migrations = 0;
    for (b, stats) in cell.batches.iter().zip(&mounted.columns.stats) {
        assert_eq!(stats.layout_preparations, 1);
        assert_eq!(stats.reserved_rows, b.ids.len());
        let bulk = stats
            .columns
            .iter()
            .filter(|c| c.mode == ColumnWrite::Bulk)
            .count();
        let owned = stats
            .columns
            .iter()
            .filter(|c| c.mode == ColumnWrite::Owned)
            .map(|c| c.writes)
            .sum::<usize>();
        assert!(
            stats
                .columns
                .iter()
                .filter(|c| c.mode == ColumnWrite::Bulk)
                .all(|c| c.writes == 1)
        );
        assert_eq!((bulk, owned), (6, b.ids.len()));
        let names = [
            (
                world.component_id::<falx_runtime::fileloader::ecs_asset::PersistentId>(),
                "PersistentId",
            ),
            (world.component_id::<Name>(), "Name"),
            (world.component_id::<Pose>(), "Pose"),
            (world.component_id::<WorldTransform>(), "WorldTransform"),
            (
                world.component_id::<falx_runtime::scene::CellMembership>(),
                "CellMembership",
            ),
            (world.component_id::<Visibility>(), "Visibility"),
            (world.component_id::<Light>(), "Light"),
            (world.component_id::<MeshRenderer>(), "MeshRenderer"),
            (world.component_id::<Score>(), "Score"),
        ];
        let columns = stats
            .columns
            .iter()
            .map(|c| {
                let name = names
                    .iter()
                    .find(|(id, _)| *id == Some(c.component_id))
                    .map(|(_, name)| *name)
                    .unwrap_or_else(|| {
                        assert_eq!(c.mode, ColumnWrite::Marker);
                        "FileEntity"
                    });
                (name, c.writes)
            })
            .collect::<Vec<_>>();
        println!(
            "rows={} bulk={bulk} owned={owned} growth={} components={columns:?}",
            b.ids.len(),
            stats.table_capacity_growth
        );
        for &id in &b.ids {
            let e = mounted.columns.entity(id).unwrap();
            migrations +=
                usize::from(world.entity(e).location().archetype_id != stats.archetype_id);
            assert_eq!(world.get::<Name>(e).unwrap().0, format!("node{id}"));
            assert_eq!(world.get::<Pose>(e), Some(&Pose::default()));
            assert!(world.get::<WorldTransform>(e).is_some());
            assert!(world.get::<Hierarchy>(e).is_none());
            assert_eq!(world.get::<MeshRenderer>(e).is_some(), id <= 192);
            assert_eq!(
                world.get::<Light>(e).map(|v| v.0.intensity),
                (193..=240).contains(&id).then_some(id as f32)
            );
            assert_eq!(
                world.get::<Score>(e),
                (id > 240).then(|| score(id as u16)).as_ref()
            );
            assert!(
                world.get::<Lod>(e).is_none()
                    && world.get::<LodState>(e).is_none()
                    && world.get::<WorldBounds>(e).is_none()
                    && world.get::<LodLeases>(e).is_none()
                    && world.get::<Lightmap>(e).is_none()
                    && world.get::<PlanarReflection>(e).is_none()
            );
        }
    }
    println!(
        "{:?} local={} migrations={migrations}",
        mounted.remaps, mounted.columns.reference_lookups
    );
    assert_eq!(migrations, 0);
    let first = mounted.columns.entity(1).unwrap();
    let handle = world.get::<MeshRenderer>(first).unwrap().handle();
    assert_eq!(world.resource::<MeshDescriptors>().references(handle), 192);
    let mut second = prepare()?.stage(&mut world, ScenePlacement::new(CellId(11), &store))?;
    let other = second.columns.entity(1).unwrap();
    assert_ne!(first, other);
    assert!(
        second
            .columns
            .stats
            .iter()
            .all(|s| s.layout_preparations == 0)
    );
    assert_eq!(world.get::<MeshRenderer>(other).unwrap().handle(), handle);
    assert_eq!(world.resource::<MeshDescriptors>().references(handle), 384);
    mounted.unload(&mut world)?;
    assert_eq!(world.resource::<MeshDescriptors>().references(handle), 192);
    assert!(world.get::<MeshRenderer>(other).is_some());
    second.unload(&mut world)?;
    assert!(world.resource::<MeshDescriptors>().is_empty());
    assert_eq!(world.resource_entity::<MeshDescriptors>(), Some(table));
    assert_eq!(
        world
            .query::<&falx_runtime::fileloader::ecs_asset::PersistentId>()
            .iter(&world)
            .count(),
        0
    );
    assert_eq!(world.entity_count(), baseline);
    Ok(())
}

#[test]
fn shared_rules_equal_overrides_fixed_spheres_and_two_placement_lifetimes() -> Result<()> {
    use falx_runtime::{
        ecs::Schedule,
        fileloader::{cooked::MaterialSlot, world_format::CellId},
        scene::{
            components::{LodLevelSpec, MaterialSource, columns::PreparedScene},
            streaming::lod_cut::{
                FixedBounds,
                rules::{LodRule, LodRuleTable, RuleEdit, apply_lod_rules},
            },
        },
    };
    let mut assets = AssetRegistry::default();
    assets.register_builtins()?;
    let mut model = geometry_model(
        builtin_uids::cube_mesh(),
        &fallback_cube_mesh().geometry_info(),
    )?;
    model.uid = uid(50);
    model.lod.thresholds = vec![10., 90.];
    model.lod.lod_range = Some(150.);
    model.lod.entry_lod = 1;
    let slot = model.slots[0].id.clone();
    let shared = builtin_uids::default_material();
    let other = builtin_uids::default_unlit_material();
    let mut far = model.levels[0].clone();
    far.geometry = builtin_uids::plane_mesh();
    far.exceptions.push(MaterialSlot {
        id: slot.clone(),
        display_name: "far".into(),
        default_material: Some(other),
    });
    model.levels.push(far);
    assets.models.insert(model.uid, model.clone());
    let mut rows = vec![];
    for id in 1..=4 {
        let mut r = row(id, None, id);
        let mut spec = MeshRendererSpec::new(model.uid);
        spec.cast_shadow = id != 2;
        spec.receive_shadow = id != 3;
        spec.render_layer_mask = id;
        if id > 1 {
            // Equal shared and per-tier values remain explicit instance edits.
            spec.set_material(&slot, None, Some(shared));
            spec.set_material(&slot, Some(1), Some(other));
        }
        r.put(spec);
        if id == 2 || id == 4 {
            r.put(LodSpec {
                lod_range: Some(150.),
                distance_scale: 1.5,
                levels: [10., 90.]
                    .into_iter()
                    .map(|threshold| LodLevelSpec { threshold })
                    .collect(),
                entry_lod: 1,
                bounds_override: (id == 4).then_some(([3., 0., 0.], 1.)),
                ..Default::default()
            });
        }
        rows.push(r);
    }
    let reader = scene_registry()?;
    let doc = scene(rows);
    let map = geometry_map(&doc, &assets, Purpose::Play)?;
    let uid = map.entry.manifest.persistent_cell;
    let mut cell = map.entry.decode_cell_v8(uid, &map.cells[&uid], &reader)?;
    assert_eq!(cell.batches.len(), 2);
    assert_eq!(batch(&cell, 1).ids, [1, 2, 3]);
    assert_eq!(
        cell.shared
            .iter()
            .map(|b| (b.key, b.rows))
            .collect::<BTreeMap<_, _>>(),
        [("models", 1), ("rules", 1), ("overrides", 1)].into()
    );
    cell.batches.reverse();
    cell.shared.reverse();
    for b in &mut cell.batches {
        b.columns.reverse();
    }
    cell.local_offset.translation[0] = 4.;
    let raw = cell.encode(&reader)?;
    let prepare = || PreparedScene::decode("tier", &raw, &reader, Purpose::Play, "pc");
    let mut world = EcsWorld::new();
    world.init_resource::<LodRuleTable>();
    world.init_resource::<MeshDescriptors>();
    let store = AssetStore::default();
    let mut rules = Schedule::default();
    rules.add_systems(apply_lod_rules);
    let mut placed = vec![];
    for (id, x) in [(100, 100.), (200, 50.)] {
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
        let mut place = ScenePlacement::new(CellId(id), &store);
        place.owner = Some(owner);
        let mut result = prepare()?.stage(&mut world, place)?;
        assert_eq!(result.remaps.models, 1);
        assert_eq!(result.remaps.rules, 1);
        assert_eq!(result.remaps.overrides, 1);
        assert_eq!(result.remaps.rule_users, 4);
        for id in 1..=4 {
            let e = result.columns.entity(id).unwrap();
            let renderer = world.get::<MeshRenderer>(e).unwrap();
            let table = world.resource::<MeshDescriptors>();
            assert_eq!(
                renderer.project(table)?,
                doc.entities[id as usize - 1].require::<MeshRendererSpec>()?
            );
            let draw = table.resolve(renderer, 1, &[])?;
            assert_eq!(draw.geometry, builtin_uids::plane_mesh());
            assert_eq!(draw.ranges[0].material, Some(other));
            assert_eq!(
                draw.ranges[0].source,
                if id == 1 {
                    MaterialSource::ModelLod
                } else {
                    MaterialSource::InstanceLod
                }
            );
            let lod = world.get::<Lod>(e).unwrap();
            assert_eq!(lod.max_range(), 150.);
            assert_eq!(lod.distance_scale(), if id % 2 == 0 { 1.5 } else { 1. });
            assert!(world.get::<LodSpec>(e).is_none());
            let state = world.get::<LodState>(e).unwrap();
            assert_eq!(
                (state.active_lod(), state.target_lod(), state.prefetch()),
                (None, None, None)
            );
            assert_eq!(world.get::<FixedBounds>(e).is_some(), id == 4);
            if id == 4 {
                let sphere = world.get::<WorldBounds>(e).unwrap();
                assert_eq!(sphere.center.x, x + 14.);
                assert_eq!(sphere.radius, 2.);
            }
            assert_eq!(
                world.get::<WorldTransform>(e).unwrap().model.translation.x,
                x + 8.
            );
        }
        result.publish_rules(&mut world)?;
        rules.run(&mut world);
        assert!(world.resource::<LodRuleTable>().errors().is_empty());
        placed.push(result);
    }
    let first = placed[0].columns.entity(1).unwrap();
    let handle = world.get::<MeshRenderer>(first).unwrap().handle();
    let old = world.get::<Lod>(first).unwrap().rule_index();
    assert_eq!(world.resource::<LodRuleTable>().references(old), 8);
    assert_eq!(world.resource::<MeshDescriptors>().references(handle), 8);
    assert_eq!(world.resource::<MeshDescriptors>().override_count(), 1);
    // The first batch is complete when a later module rejects its final
    // layout. Only the previous placement's ownership may survive.
    let mut attempt = 0;
    let error = prepare()?
        .stage_with(
            &mut world,
            ScenePlacement::new(CellId(300), &store),
            |_, _, _| {
                attempt += 1;
                if attempt == 2 {
                    return Err(falx_runtime::foundation::Error("reject late batch".into()));
                }
                Ok(())
            },
        )
        .err()
        .unwrap();
    assert!(error.0.contains("reject late batch"), "{error}");
    assert_eq!(world.resource::<MeshDescriptors>().references(handle), 8);
    assert_eq!(world.resource::<MeshDescriptors>().override_count(), 1);
    rules.run(&mut world);
    assert!(world.resource::<LodRuleTable>().errors().is_empty());
    assert_eq!(world.resource::<LodRuleTable>().references(old), 8);
    let rule = LodRule::new(model.lod.metric, 1, 0.1, 0.15, &[35., 90.]).unwrap();
    world
        .resource_mut::<LodRuleTable>()
        .queue(RuleEdit::SetDefault {
            source: handle.rule_source(),
            rule,
        });
    rules.run(&mut world);
    let new = world.get::<Lod>(first).unwrap().rule_index();
    assert_ne!(old, new);
    for result in &placed {
        for id in 1..=4 {
            let e = result.columns.entity(id).unwrap();
            assert_eq!(
                world.get::<Lod>(e).unwrap().rule_index(),
                if id % 2 == 0 { old } else { new }
            );
        }
    }
    for (idx, result) in placed.iter_mut().enumerate() {
        result.unload(&mut world)?;
        rules.run(&mut world);
        let remaining = 1 - idx;
        let table = world.resource::<LodRuleTable>();
        assert!(table.errors().is_empty());
        assert_eq!(table.references(old), 2 * remaining);
        assert_eq!(table.references(new), 2 * remaining);
        assert_eq!(
            world.resource::<MeshDescriptors>().references(handle),
            4 * remaining
        );
        assert_eq!(
            world.resource::<MeshDescriptors>().override_count(),
            remaining
        );
    }
    let mut cancelled = prepare()?.stage(&mut world, ScenePlacement::new(CellId(300), &store))?;
    cancelled.unload(&mut world)?;
    rules.run(&mut world);
    assert!(world.resource::<LodRuleTable>().errors().is_empty());
    assert!(world.resource::<MeshDescriptors>().is_empty());
    assert_eq!(world.resource::<MeshDescriptors>().override_count(), 0);
    let mut bad = cell.clone();
    bad.batches[1].columns.retain(|c| c.key != LodSpec::KEY);
    let raw = bad.encode(&reader)?;
    let error = PreparedScene::decode("bad", &raw, &reader, Purpose::Play, "pc")
        .err()
        .unwrap();
    assert!(error.0.contains("missing column falx.lod"), "{error}");
    for kind in [ResourceKind::Material, ResourceKind::Mesh] {
        let mut bad = cell.clone();
        bad.dependencies
            .iter_mut()
            .find(|d| d.kind == kind)
            .unwrap()
            .kind = ResourceKind::Texture;
        assert!(bad.encode(&reader).unwrap_err().0.contains("dependency"));
    }
    Ok(())
}

#[test]
fn typed_asset_columns_keep_attachments_and_script_links_independent() -> Result<()> {
    use falx_runtime::{
        fileloader::{
            cooked::{ReflectionProbe, UiImageDef, UiTextDef},
            world_format::CellId,
        },
        scene::{
            Environment, Lightmap, PlanarReflection, TransformAnimator,
            components::{
                AnimatorSpec, Behaviors, Binding, EnvironmentSpec, Image, Text, UiDocument,
            },
            hierarchy,
        },
    };
    let mut assets = AssetRegistry::default();
    assets.register_builtins()?;
    let mesh = builtin_uids::cube_mesh();
    let mut model = geometry_model(mesh, &fallback_cube_mesh().geometry_info())?;
    model.uid = uid(80);
    assets.models.insert(model.uid, model);
    for (n, kind) in [
        (10, ResourceKind::Texture),
        (11, ResourceKind::AnimationClip),
        (12, ResourceKind::Ibl),
        (13, ResourceKind::Scene),
        (14, ResourceKind::UiLayout),
        (15, ResourceKind::Behavior),
        (16, ResourceKind::Font),
    ] {
        assets.insert(AssetRecord {
            uid: uid(n),
            package_path: PackagePath::parse(&format!("/assets/columns/{n}"))?,
            kind,
            source_file: format!("assets/columns/{n}"),
            meta_file: None,
            sub_name: None,
            sub_index: None,
            source_hash: format!("rev{n}"),
            is_builtin: false,
        })?;
    }
    let lightmap = Lightmap {
        texture: uid(10),
        uv_transform: [0.5, 1., 0.5, 0.],
        scale: 5.,
        dual_state: true,
        baked_model: Some(glam::Mat4::IDENTITY.to_cols_array()),
    };
    let mirror = PlanarReflection {
        plane: [0., 1., 0., 4.],
    };
    let mut rows = vec![];
    for id in 1..=5 {
        let mut r = row(id, None, id);
        if id <= 4 {
            r.put(MeshRendererSpec::new(uid(80)));
        }
        if id == 2 || id >= 4 {
            r.put(lightmap);
        }
        if id >= 3 {
            r.put(mirror);
        }
        rows.push(r);
    }
    let mut host = row(6, None, 6);
    host.put(Level {
        scene: uid(13),
        data_layers: vec!["a".into(), "冬".into()],
    });
    host.put(LodSpec {
        lod_range: Some(90.),
        bounds_override: Some(([3., 0., 0.], 1.)),
        ..Default::default()
    });
    host.put(AnimatorSpec {
        clip: uid(11),
        speed: -2.,
        playing: true,
        looping: false,
    });
    host.put(EnvironmentSpec {
        ibl: Some(uid(12)),
        probe: Some(ReflectionProbe {
            position: [0.; 3],
            min: [-1.; 3],
            max: [1.; 3],
        }),
        ..Default::default()
    });
    host.put(Behaviors {
        bindings: vec![Binding {
            key: 88,
            behavior: uid(15),
            enabled: true,
            overrides: [
                (
                    "page".into(),
                    serde_json::json!({"entity":7,"component":"falx.ui_document"}),
                ),
                ("speed".into(), serde_json::json!(-1.2)),
                ("chart".into(), serde_json::json!({"soft_asset":uid(10)})),
            ]
            .into(),
        }],
    });
    rows.push(host);
    let mut page = row(7, Some(6), 3);
    page.put(UiDocument { asset: uid(14) });
    page.put(Text {
        value: serde_json::from_value::<UiTextDef>(serde_json::json!({
            "font":uid(16), "content":"路灯", "align":"center"
        }))
        .unwrap(),
    });
    page.put(Image {
        value: UiImageDef {
            texture: uid(10),
            tint: [1.; 4],
            scale_mode: Default::default(),
        },
    });
    rows.push(page);
    let doc = scene(rows);
    let map = geometry_map(&doc, &assets, Purpose::Play)?;
    let root = map.entry.manifest.persistent_cell;
    let reader = scene_registry()?;
    let mut cell = map.entry.decode_cell_v8(root, &map.cells[&root], &reader)?;
    assert_eq!(cell.shared.len(), 1);
    assert_eq!(cell.shared[0].rows, 1);
    assert_eq!(cell.dependencies.len(), 9);
    for n in 10..=16 {
        assert!(map.dependencies.contains(&uid(n)));
    }
    cell.local_offset.translation[0] = 4.;
    cell.batches.reverse();
    for b in &mut cell.batches {
        b.columns.reverse();
    }
    let raw = cell.encode(&reader)?;
    let mut placed = Vec::new();
    let store = AssetStore::default();
    let mut world = EcsWorld::new();
    for id in [40, 50] {
        let prepared = falx_runtime::scene::components::columns::PreparedScene::decode(
            "assets",
            &raw,
            &reader,
            Purpose::Play,
            "pc",
        )?;
        let result = prepared.stage(&mut world, ScenePlacement::new(CellId(id), &store))?;
        let columns = &result.columns;
        assert_eq!(columns.reference_lookups, 2);
        for n in 1..=5 {
            let e = columns.entity(n).unwrap();
            assert_eq!(world.get::<MeshRenderer>(e).is_some(), n <= 4);
            assert_eq!(
                world.get::<Lightmap>(e).copied(),
                (n == 2 || n >= 4).then_some(lightmap)
            );
            assert_eq!(
                world.get::<PlanarReflection>(e).copied(),
                (n >= 3).then_some(mirror)
            );
        }
        let owner = columns.entity(6).unwrap();
        let target = columns.entity(7).unwrap();
        let anim = world.get::<TransformAnimator>(owner).unwrap();
        assert_eq!(anim.clip, store.animation_handle(uid(11)));
        assert_eq!(
            (anim.time, anim.speed, anim.playing, anim.looping),
            (0., -2., true, false)
        );
        assert_eq!(
            world.get::<Environment>(owner).unwrap().ibl,
            Some(store.ibl_handle(uid(12)))
        );
        assert_eq!(
            world.get::<Level>(owner),
            Some(&doc.entities[5].require::<Level>()?)
        );
        assert_eq!(
            world.get::<LodSpec>(owner),
            Some(&doc.entities[5].require::<LodSpec>()?)
        );
        assert!(world.get::<Lod>(owner).is_none());
        let scripts = world.get::<Behaviors>(owner).unwrap();
        assert_eq!(scripts, &doc.entities[5].require::<Behaviors>()?);
        let source = scripts.bindings[0].overrides["page"]["entity"]
            .as_u64()
            .unwrap() as u32;
        assert_eq!(columns.entity(source), Some(target));
        assert_eq!(hierarchy::parent(&world, target), Some(owner));
        assert_eq!(world.get::<UiDocument>(target).unwrap().asset, uid(14));
        assert_eq!(
            world.get::<Text>(target),
            Some(&doc.entities[6].require::<Text>()?)
        );
        assert_eq!(
            world.get::<Image>(target),
            Some(&doc.entities[6].require::<Image>()?)
        );
        placed.push(result);
    }
    assert_ne!(placed[0].columns.entity(7), placed[1].columns.entity(7));
    for mut result in placed {
        result.unload(&mut world)?;
    }
    assert!(world.resource::<MeshDescriptors>().is_empty());
    for dep in &mut cell.dependencies {
        if dep.uid == uid(10) {
            dep.kind = ResourceKind::Ibl;
        }
    }
    let error = cell.encode(&reader).unwrap_err();
    assert!(error.0.contains("expected Texture"), "{error}");
    Ok(())
}

#[test]
fn explicit_single_tier_without_a_gate_uses_the_same_play_layout() -> Result<()> {
    use falx_runtime::scene::components::LodLevelSpec;
    let mut assets = AssetRegistry::default();
    assets.register_builtins()?;
    let mesh = builtin_uids::cube_mesh();
    assets.models.insert(
        mesh,
        geometry_model(mesh, &fallback_cube_mesh().geometry_info())?,
    );
    let mut a = row(1, None, 0);
    let mut b = row(2, None, 1);
    a.put(MeshRendererSpec::new(mesh));
    b.put(MeshRendererSpec::new(mesh));
    let spec = LodSpec {
        levels: vec![LodLevelSpec { threshold: 70. }],
        distance_scale: 1.5,
        ..Default::default()
    };
    b.put(spec.clone());
    let doc = scene(vec![a, b]);
    let registry = scene_registry()?;
    for purpose in [Purpose::Play, Purpose::Edit] {
        let map = geometry_map(&doc, &assets, purpose)?;
        let uid = map.entry.manifest.persistent_cell;
        let raw = &map.cells[&uid];
        let cell = map.entry.decode_cell_v8(uid, raw, &registry)?;
        if purpose == Purpose::Play {
            assert_eq!(cell.batches.len(), 1);
            assert_eq!(cell.shared.len(), 1);
            assert!(
                !cell.batches[0]
                    .columns
                    .iter()
                    .any(|c| c.key == LodSpec::KEY)
            );
        }
        let mut world = EcsWorld::new();
        let store = AssetStore::default();
        let mut result = map
            .entry
            .prepare_cell_v8(uid, raw, &registry)?
            .stage(&mut world, ScenePlacement::new(cell.cell_id, &store))?;
        for id in [1, 2] {
            let entity = result.columns.entity(id).unwrap();
            assert!(world.get::<Lod>(entity).is_none());
            assert!(world.get::<WorldBounds>(entity).is_none());
            assert_eq!(
                world.get::<LodSpec>(entity),
                (id == 2 && purpose == Purpose::Edit).then_some(&spec)
            );
        }
        result.unload(&mut world)?;
    }
    Ok(())
}
