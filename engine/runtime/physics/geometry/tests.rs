use super::*;
use crate::{
    ecs::ChildOf,
    fileloader::{
        ecs_asset::{PersistentId, Record, decode},
        uid::ResourceKind,
        world_format::{CellId, columns::variable_rows},
    },
    scene::{
        CellMembership, Pose,
        assets::{fallback_cube_mesh, fallback_plane_mesh},
        components::MeshRendererSpec,
    },
};

fn uid() -> AssetUid {
    AssetUid::deterministic("physics.collision", "test")
}

fn collider(shape: ColliderShape) -> Collider {
    Collider {
        shape,
        ..Default::default()
    }
}

#[test]
fn compact_data_welds_seams_and_mirrors_winding() {
    let source = fallback_cube_mesh();
    let baked = CollisionMesh::cook(uid(), &source, Mode::Triangles).unwrap();
    let bytes = baked.encode().unwrap();
    assert!(bytes.len() < source.encode().unwrap().len() / 4);
    let mesh = CollisionMesh::decode(&bytes).unwrap();
    assert_eq!(mesh.uid(), uid());
    assert_eq!(mesh.version(), baked.version());
    assert_eq!(mesh.encode().unwrap(), bytes);
    let normal = mesh.shape(Vec3::ONE).unwrap();
    let mirrored = mesh.shape(Vec3::new(-2., 3., 4.)).unwrap();
    let a = normal.as_trimesh().unwrap();
    let b = mirrored.as_trimesh().unwrap();
    assert_eq!(a.vertices().len(), 8);
    assert_eq!(b.indices().len(), 12);
    for (&[i, j, k], face) in a.indices().iter().zip(b.indices()) {
        assert_eq!(*face, [i, k, j]);
    }
    assert_eq!(mirrored.compute_local_aabb().maxs, Vec3::new(1., 1.5, 2.));
    assert!(mesh.shape(Vec3::ZERO).is_none());
    assert!(mesh.shape(Vec3::splat(f32::NAN)).is_none());

    let packed = encode_batch([&mesh, &mesh, &mesh].into_iter()).unwrap();
    let rows: Vec<_> = variable_rows(&packed, 3).unwrap().collect();
    assert_eq!(rows, [bytes.as_slice(), &[0; 4], &[0; 4]]);
}

#[test]
fn draw_ranges_honor_base_vertex_and_compound_hulls_keep_the_gap() {
    let mut source = fallback_cube_mesh();
    let mut part = source.submeshes[0].clone();
    part.base_vertex = source.vertices.len() as i32;
    // The second draw reuses the same index range with a different base.
    source.submeshes.push(part);
    let mut right = source.vertices.clone();
    for v in &mut right {
        v.position[0] += 3.;
    }
    source.vertices.extend(right);
    let mut unused = source.vertices[0];
    unused.position = [100.; 3];
    source.vertices.push(unused);
    let mesh = CollisionMesh::cook(uid(), &source, Mode::Compound).unwrap();
    let shape = CollisionMesh::decode(&mesh.encode().unwrap())
        .unwrap()
        .shape(Vec3::new(-2., 1., 1.))
        .unwrap();
    let pieces = shape.as_compound().unwrap().shapes();
    assert_eq!(pieces.len(), 2);
    assert_eq!(pieces[0].1.compute_local_aabb().mins.x, -1.);
    assert_eq!(pieces[1].1.compute_local_aabb().maxs.x, -5.);
    let hull = CollisionMesh::cook(uid(), &source, Mode::Hull)
        .unwrap()
        .shape(Vec3::ONE)
        .unwrap();
    assert!(hull.as_convex_polyhedron().is_some());
    assert_eq!(hull.compute_local_aabb().maxs.x, 3.5);
    let mut shifted = fallback_plane_mesh();
    for index in &mut shifted.indices {
        *index += 10;
    }
    shifted.submeshes[0].base_vertex = -10;
    assert!(CollisionMesh::cook(uid(), &shifted, Mode::Triangles).is_ok());
}

#[test]
fn bad_mesh_input_and_corrupt_rows_are_rejected_without_panics() {
    let mut source = fallback_plane_mesh();
    assert!(CollisionMesh::cook(uid(), &source, Mode::Hull).is_err());
    let valid = CollisionMesh::cook(uid(), &source, Mode::Triangles)
        .unwrap()
        .encode()
        .unwrap();
    for end in 0..valid.len() {
        assert!(CollisionMesh::decode(&valid[..end]).is_err());
    }
    for offset in [16, 17, 21, 25, 29, valid.len() - 2] {
        let mut bytes = valid.clone();
        let end = (offset + 4).min(bytes.len());
        bytes[offset..end].fill(255);
        assert!(CollisionMesh::decode(&bytes).is_err(), "offset {offset}");
    }
    source.indices[0] = u32::MAX;
    assert!(CollisionMesh::cook(uid(), &source, Mode::Triangles).is_err());
    source.indices.fill(0);
    assert!(CollisionMesh::cook(uid(), &source, Mode::Triangles).is_err());
    source.submeshes[0].index_count = 2;
    assert!(CollisionMesh::cook(uid(), &source, Mode::Triangles).is_err());
    source = fallback_cube_mesh();
    source.vertices[0].position[0] = f32::INFINITY;
    assert!(CollisionMesh::cook(uid(), &source, Mode::Hull).is_err());
}

#[test]
fn corrupt_hull_winding_and_forward_aliases_fail_before_install() {
    use crate::fileloader::world_format::columns::{Column, pack_variable};
    let hull = CollisionMesh::cook(uid(), &fallback_cube_mesh(), Mode::Hull).unwrap();
    let mut bytes = hull.encode().unwrap();
    let n = bytes.len();
    // The cube uses 16-bit indices. Reverse the final face only.
    bytes.swap(n - 4, n - 2);
    bytes.swap(n - 3, n - 1);
    assert!(CollisionMesh::decode(&bytes).is_err());
    let data = pack_variable(&[&1u32.to_le_bytes(), &hull.encode().unwrap()]).unwrap();
    let column = Column::new(CookedCollision::KEY, data);
    let prepare = CookedCollision::COLUMN_ADAPTER.unwrap().prepare;
    assert!(prepare(&column, 2).is_err());
}

#[test]
fn wide_mesh_preserves_indices_above_u16() {
    let mut source = fallback_plane_mesh();
    source.indices.clear();
    let mut v = source.vertices[0];
    source.vertices.clear();
    for i in 0..21_846 {
        let x = (i * 2) as f32;
        for p in [[x, 0., 0.], [x, 0., 1.], [x + 1., 0., 0.]] {
            v.position = p;
            source.indices.push(source.vertices.len() as u32);
            source.vertices.push(v);
        }
    }
    source.submeshes[0].index_count = source.indices.len() as u32;
    let baked = CollisionMesh::cook(uid(), &source, Mode::Triangles).unwrap();
    let decoded = CollisionMesh::decode(&baked.encode().unwrap()).unwrap();
    let shape = decoded.shape(Vec3::ONE).unwrap();
    assert_eq!(
        shape.as_trimesh().unwrap().indices().last(),
        Some(&[65_535, 65_536, 65_537])
    );
}

#[test]
fn baked_mesh_keeps_its_hot_replacement_after_render_eviction() {
    let mut ecs = EcsWorld::new();
    let store = AssetStore::default();
    let cube = fallback_cube_mesh();
    let baked = CollisionMesh::cook(uid(), &cube, Mode::Triangles).unwrap();
    let entity = ecs
        .spawn((Pose::default(), collider(ColliderShape::TriMesh), baked))
        .id();
    prepare(&mut ecs);
    let (initial, shape) = mesh_shape(&ecs, entity).unwrap();
    assert_eq!(shape.as_trimesh().unwrap().indices().len(), 12);
    store.upsert_mesh(uid(), Arc::new(cube));
    ecs.insert_resource(store.clone());
    prepare(&mut ecs);
    assert!(Arc::ptr_eq(
        &shape.0,
        &mesh_shape(&ecs, entity).unwrap().1.0
    ));
    store.upsert_mesh(uid(), Arc::new(fallback_plane_mesh()));
    prepare(&mut ecs);
    let (updated, plane) = mesh_shape(&ecs, entity).unwrap();
    assert_ne!(updated, initial);
    assert_eq!(plane.as_trimesh().unwrap().indices().len(), 2);
    assert!(store.evict_uid(ResourceKind::Mesh, uid()));
    prepare(&mut ecs);
    assert!(Arc::ptr_eq(
        &plane.0,
        &mesh_shape(&ecs, entity).unwrap().1.0
    ));
}

#[test]
fn live_edits_invalidate_only_changed_shapes_and_release_unused_entries() {
    let mut ecs = EcsWorld::new();
    let store = AssetStore::default();
    ecs.insert_resource(store.clone());
    let parent = ecs
        .spawn(Pose {
            scale: [-2., 3., 1.],
            ..Default::default()
        })
        .id();
    let mut spawn = || {
        let entity = ecs
            .spawn((
                Pose::default(),
                ChildOf(parent),
                collider(ColliderShape::TriMesh),
            ))
            .id();
        MeshRenderer::install_geometry(&mut ecs, entity, MeshRendererSpec::new(uid())).unwrap();
        entity
    };
    let a = spawn();
    let b = spawn();
    prepare(&mut ecs);
    assert!(mesh_shape(&ecs, a).is_none());
    store.upsert_mesh(uid(), Arc::new(fallback_cube_mesh()));
    prepare(&mut ecs);
    let (version, shape) = mesh_shape(&ecs, a).unwrap();
    assert_eq!(shape.compute_local_aabb().maxs, Vec3::new(1., 1.5, 0.5));
    assert!(Arc::ptr_eq(&shape.0, &mesh_shape(&ecs, b).unwrap().1.0));
    ecs.get_mut::<Pose>(a).unwrap().translation[0] = 100.;
    prepare(&mut ecs);
    assert!(Arc::ptr_eq(&shape.0, &mesh_shape(&ecs, a).unwrap().1.0));
    ecs.get_mut::<Pose>(a).unwrap().scale[2] = 4.;
    prepare(&mut ecs);
    let (next, changed) = mesh_shape(&ecs, a).unwrap();
    assert_ne!(version, next);
    assert_eq!(changed.compute_local_aabb().maxs.z, 2.);
    assert_eq!(mesh_shape(&ecs, b).unwrap().0, version);
    store.upsert_mesh(uid(), Arc::new(fallback_plane_mesh()));
    prepare(&mut ecs);
    let (changed_version, plane) = mesh_shape(&ecs, b).unwrap();
    assert_ne!(changed_version, version);
    assert_eq!(plane.as_trimesh().unwrap().indices().len(), 2);
    assert!(store.evict_uid(ResourceKind::Mesh, uid()));
    prepare(&mut ecs);
    assert!(mesh_shape(&ecs, a).is_none());
    store.upsert_mesh(uid(), Arc::new(fallback_cube_mesh()));
    ecs.get_mut::<Collider>(a).unwrap().shape = ColliderShape::ConvexHull;
    prepare(&mut ecs);
    assert!(
        mesh_shape(&ecs, a)
            .unwrap()
            .1
            .as_convex_polyhedron()
            .is_some()
    );
    ecs.entity_mut(a).remove::<Collider>();
    ecs.despawn(b);
    prepare(&mut ecs);
    let cache = ecs.resource::<GeometryCache>();
    assert!(cache.bindings.is_empty() && cache.shapes.is_empty() && cache.live.is_empty());
}

#[test]
fn reusable_material_links_follow_edits_and_never_persist_runtime_identity() {
    let mut ecs = EcsWorld::new();
    let material = PhysicsMaterial {
        friction: 1.2,
        restitution: 0.8,
    };
    let target = ecs
        .spawn((PersistentId(7), CellMembership(CellId(8)), material))
        .id();
    ecs.spawn((
        PersistentId(7),
        CellMembership(CellId(9)),
        PhysicsMaterial::default(),
    ));
    let c = Collider::default();
    let a = ecs
        .spawn((c, PhysicsMaterialRef::new(7), CellMembership(CellId(8))))
        .id();
    let b = ecs.spawn((c, PhysicsMaterialRef::runtime(target))).id();
    assert_eq!(effective_collider(&ecs, a, c).friction, 1.2);
    ecs.get_mut::<PhysicsMaterial>(target).unwrap().restitution = 0.4;
    assert_eq!(effective_collider(&ecs, a, c).restitution, 0.4);
    assert_eq!(effective_collider(&ecs, b, c).restitution, 0.4);
    assert_eq!(*ecs.get::<Collider>(a).unwrap(), c);
    let mut row = Record::new(9);
    row.put(*ecs.get::<PhysicsMaterialRef>(b).unwrap());
    assert_eq!(
        row.components[PhysicsMaterialRef::KEY],
        serde_json::json!({"version":1})
    );
    ecs.despawn(target);
    assert_eq!(effective_collider(&ecs, a, c), c);
    assert_eq!(effective_collider(&ecs, b, c), c);
    for bad in [
        serde_json::json!({"friction": -1}),
        serde_json::json!({"restitution":1.1}),
    ] {
        assert!(decode::<PhysicsMaterial>(&bad).is_err());
    }
}
