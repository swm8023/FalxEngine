//! Regression coverage for the actual map builder and Cell installation path.
use falx_build::{
    cook::{map::project_geometry, resolve_map_source},
    mesh_source::geometry_model,
    meta::CookPlatform,
    partition::ColumnCook,
    project::Source,
    registry::AssetRegistry,
};
use falx_runtime::{
    ecs::EcsWorld,
    fileloader::{
        cooked::CookedAsset,
        ecs_asset::{Document, FalxComponent, Record},
        uid::{AssetUid, builtin_uids},
        world_format::{
            CellId,
            cell_codec::Purpose,
            columns::{scene_registry, variable_rows},
        },
    },
    foundation::Result,
    physics::{
        self, Collider, ColliderShape, CollisionMesh, CollisionSource, PhysicsMaterial,
        PhysicsMaterialRef,
        geometry::{CookedCollision, effective_collider},
    },
    scene::{
        AssetStore, Name, Pose,
        assets::{fallback_cube_mesh, fallback_plane_mesh},
        components::{Hierarchy, MeshRendererSpec, columns::ScenePlacement},
    },
};
use glam::Vec3;
use std::collections::BTreeMap;

fn row(id: u32) -> Record {
    let mut row = Record::new(id);
    row.put(Name(format!("node{id}")));
    row.put(Hierarchy {
        parent: None,
        order: id,
    });
    row.put(Pose {
        translation: [4. * (id - 1) as f32, 0., 0.],
        scale: [-1., 2., 3.],
        ..Default::default()
    });
    row
}

fn fixture() -> Result<(AssetRegistry, Document)> {
    let mut registry = AssetRegistry::default();
    registry.register_builtins()?;
    let cube = builtin_uids::cube_mesh();
    let mut model = geometry_model(cube, &fallback_cube_mesh().geometry_info())?;
    // A logical model need not be loadable as a Mesh itself.
    model.uid = AssetUid::generate(88, 1);
    let logical = model.uid;
    registry.models.insert(logical, model);
    let mut doc = Document::new("scene", AssetUid::generate(88, 2), "Physics".into());
    doc.next_id = 5;
    for id in 1..=3 {
        let mut body = row(id);
        if id == 3 {
            body.put(CollisionSource {
                mesh: Some(cube),
                split_submeshes: false,
            });
        } else {
            body.put(MeshRendererSpec::new(logical));
        }
        body.put(Collider {
            shape: if id == 3 {
                ColliderShape::ConvexHull
            } else {
                ColliderShape::TriMesh
            },
            ..Default::default()
        });
        body.put(PhysicsMaterialRef::new(4));
        doc.entities.push(body);
    }
    let mut material = row(4);
    material.put(PhysicsMaterial {
        friction: 1.25,
        restitution: 0.35,
    });
    doc.entities.push(material);
    Ok((registry, doc))
}

#[test]
fn physics_cook_mount_query_unload_and_material_remap() -> Result<()> {
    let (assets, doc) = fixture()?;
    let cook = ColumnCook::new()?;
    let mut reads = 0;
    let map = cook.build_map_incremental(
        &doc,
        &assets,
        CookPlatform::Pc,
        Purpose::Release,
        &BTreeMap::new(),
        |uid| {
            assert_eq!(uid, builtin_uids::cube_mesh());
            reads += 1;
            project_geometry(uid, "cube".into(), CookedAsset::Mesh(fallback_cube_mesh()))
        },
    )?;
    assert_eq!(reads, 1);
    assert!(
        !doc.entities
            .iter()
            .any(|row| row.components.contains_key(CookedCollision::KEY))
    );
    let root = map.entry.manifest.persistent_cell;
    let raw = &map.cells[&root];
    let registry = scene_registry()?;
    let cell = map.entry.decode_cell_v8(root, raw, &registry)?;
    let batch = cell.batches.iter().find(|b| b.ids.contains(&1)).unwrap();
    assert_eq!(batch.ids, [1, 2]);
    let column = batch
        .columns
        .iter()
        .find(|c| c.key == CookedCollision::KEY)
        .unwrap();
    let rows = variable_rows(&column.data, 2)?.collect::<Vec<_>>();
    assert!(rows[0].len() < fallback_cube_mesh().encode()?.len() / 4);
    assert_eq!(rows[1], 0u32.to_le_bytes());

    let mut ecs = EcsWorld::new();
    let store = AssetStore::default();
    let mount = |ecs: &mut EcsWorld, id| {
        map.entry
            .prepare_cell_v8(root, raw, &registry)?
            .stage(ecs, ScenePlacement::new(CellId(id), &store))
    };
    let mut first = mount(&mut ecs, 10)?;
    let entity = |n| first.columns.entity(n).unwrap();
    let a = entity(1);
    let b = entity(2);
    let c = entity(3);
    let material = entity(4);
    assert_eq!(first.columns.reference_lookups, 3);
    assert_eq!(
        ecs.get::<CollisionMesh>(a).unwrap().uid(),
        builtin_uids::cube_mesh()
    );
    assert_eq!(
        ecs.get::<CollisionMesh>(a).unwrap().version(),
        ecs.get::<CollisionMesh>(b).unwrap().version()
    );
    assert!(
        ecs.get::<CollisionMesh>(c)
            .unwrap()
            .shape(Vec3::ONE)
            .unwrap()
            .as_convex_polyhedron()
            .is_some()
    );
    assert!(ecs.get_resource::<AssetStore>().is_none());
    // Physics works before any render assets are streamed into this World.
    physics::sync(&mut ecs);
    assert_eq!(physics::stats(&ecs).colliders, 3);
    let hit = physics::raycast(
        &ecs,
        Vec3::new(0.1, 5., 0.),
        -Vec3::Y,
        10.,
        Default::default(),
    )
    .unwrap();
    assert_eq!(hit.entity, a);
    assert!((hit.distance - 4.).abs() < 0.001);
    let mut second = mount(&mut ecs, 11)?;
    let d = second.columns.entity(1).unwrap();
    let friction =
        |ecs: &EcsWorld, e| effective_collider(ecs, e, *ecs.get::<Collider>(e).unwrap()).friction;
    ecs.get_mut::<PhysicsMaterial>(material).unwrap().friction = 0.9;
    assert_eq!(friction(&ecs, a), 0.9);
    assert_eq!(friction(&ecs, b), 0.9);
    assert_eq!(friction(&ecs, d), 1.25);
    first.unload(&mut ecs)?;
    assert_eq!(friction(&ecs, d), 1.25);
    second.unload(&mut ecs)?;
    physics::sync(&mut ecs);
    assert_eq!(physics::stats(&ecs).colliders, 0);
    Ok(())
}

#[test]
fn physics_edit_play_snapshot_can_use_metadata_only_geometry_cache() -> Result<()> {
    let (registry, doc) = fixture()?;
    let source = Source::<false>(doc).to_toml_bytes()?;
    let cook = ColumnCook::new()?;
    for purpose in [Purpose::Edit, Purpose::Play] {
        let mut scene = Source::<false>::parse("assets/physics.scene.toml", &source)?;
        resolve_map_source(&mut scene, purpose, &cook, &registry, &|_| {
            panic!("builtins are local")
        })?;
        let map = cook.build_map_incremental(
            &scene,
            &registry,
            CookPlatform::Web,
            purpose,
            &BTreeMap::new(),
            |_| panic!("already staged the collision geometry"),
        )?;
        let root = map.entry.manifest.persistent_cell;
        let cell = map
            .entry
            .decode_cell_v8(root, &map.cells[&root], &cook.registry)?;
        assert!(
            cell.batches
                .iter()
                .any(|b| b.columns.iter().any(|c| c.key == CookedCollision::KEY))
        );
    }
    Ok(())
}

#[test]
fn physics_lod_zero_is_independent_of_the_initial_render_tier() -> Result<()> {
    use falx_runtime::fileloader::world_format::LodMetric;
    let (mut assets, doc) = fixture()?;
    let model = assets.models.values_mut().next().unwrap();
    let mut low = model.levels[0].clone();
    low.geometry = builtin_uids::plane_mesh();
    model.levels.push(low);
    model.lod.metric = LodMetric::Distance;
    model.lod.thresholds = vec![30., 100.];
    model.lod.entry_lod = 1;
    let cook = ColumnCook::new()?;
    let map = cook.build_map_incremental(
        &doc,
        &assets,
        CookPlatform::Pc,
        Purpose::Play,
        &BTreeMap::new(),
        |uid| {
            let mesh = if uid == builtin_uids::cube_mesh() {
                fallback_cube_mesh()
            } else {
                assert_eq!(uid, builtin_uids::plane_mesh());
                fallback_plane_mesh()
            };
            project_geometry(uid, uid.to_string(), CookedAsset::Mesh(mesh))
        },
    )?;
    let root = map.entry.manifest.persistent_cell;
    let cell = map
        .entry
        .decode_cell_v8(root, &map.cells[&root], &cook.registry)?;
    let batch = cell.batches.iter().find(|b| b.ids.contains(&1)).unwrap();
    let column = batch
        .columns
        .iter()
        .find(|c| c.key == CookedCollision::KEY)
        .unwrap();
    let first = variable_rows(&column.data, batch.ids.len())?
        .next()
        .unwrap();
    assert_eq!(
        CollisionMesh::decode(first)?.uid(),
        builtin_uids::cube_mesh()
    );
    Ok(())
}

#[test]
fn physics_explicit_source_rebuilds_on_geometry_change_and_rejects_bad_inputs() -> Result<()> {
    let (registry, mut doc) = fixture()?;
    doc.entities.retain(|row| row.id >= 3);
    let cook = ColumnCook::new()?;
    let build = |doc: &Document, prior: &BTreeMap<_, _>, mesh| {
        let mut mesh = Some(mesh);
        cook.build_map_incremental(
            doc,
            &registry,
            CookPlatform::Android,
            Purpose::Release,
            prior,
            |uid| project_geometry(uid, "fixed".into(), CookedAsset::Mesh(mesh.take().unwrap())),
        )
    };
    let first = build(&doc, &BTreeMap::new(), fallback_cube_mesh())?;
    assert!(!first.dependencies.contains(&builtin_uids::cube_mesh()));
    assert!(
        build(&doc, &first.reuse, fallback_cube_mesh())?
            .cells
            .is_empty()
    );
    let mut large = fallback_cube_mesh();
    for vertex in &mut large.vertices {
        vertex.position[0] *= 4.;
    }
    let changed = build(&doc, &first.reuse, large)?;
    assert_eq!(changed.cells.len(), 1);
    assert_ne!(first.entry.revision, changed.entry.revision);
    let error = build(&doc, &first.reuse, fallback_plane_mesh())
        .err()
        .unwrap();
    assert!(error.to_string().contains("entity 3"), "{error}");
    doc.entities[1].components.remove(PhysicsMaterial::KEY);
    let error = build(&doc, &first.reuse, fallback_cube_mesh())
        .err()
        .unwrap();
    assert!(error.to_string().contains("physics material"), "{error}");
    doc.entities[0].components.remove(PhysicsMaterialRef::KEY);
    doc.entities[0].components.remove(CollisionSource::KEY);
    let error = build(&doc, &first.reuse, fallback_cube_mesh())
        .err()
        .unwrap();
    assert!(
        error.to_string().contains("missing collision mesh"),
        "{error}"
    );
    Ok(())
}
