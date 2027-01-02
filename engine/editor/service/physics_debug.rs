//! One read-only batch for both editor hosts. Play entities need neither a
//! persistent ID nor a renderer. Only the debug toggle requests this projection.
use falx_runtime::{
    ecs::Entity,
    fileloader::{cooked::MeshAsset, uid::AssetUid},
    foundation::math::{Mat4, Vec3},
    physics::{
        self, BodyKind, CharacterMotor, Collider, ColliderShape, CollisionMesh, CollisionSource,
        PhysicsEventPhase, RigidBody, geometry::Mode,
    },
    scene::{AssetStore, MeshDescriptors, MeshRenderer, World, WorldTransform, streaming},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

const MAX_SHAPES: usize = 512;
const MAX_EDGES: usize = 4096;
type Edge = [[f32; 3]; 2];

struct MeshSource<'a> {
    uid: AssetUid,
    mode: Mode,
    baked: Option<&'a CollisionMesh>,
    live: Option<(u64, Arc<MeshAsset>)>,
}

fn source(world: &World, entity: Entity) -> Option<MeshSource<'_>> {
    let ecs = &world.ecs;
    let shape = ecs.get::<Collider>(entity)?.shape;
    if !matches!(shape, ColliderShape::TriMesh | ColliderShape::ConvexHull)
        || ecs.get::<CharacterMotor>(entity).is_some()
    {
        return None;
    }
    let config = ecs
        .get::<CollisionSource>(entity)
        .copied()
        .unwrap_or_default();
    let baked = ecs.get::<CollisionMesh>(entity);
    let uid = config
        .mesh
        .filter(|m| !m.is_nil())
        .or_else(|| {
            let model = ecs.get::<MeshRenderer>(entity)?;
            Some(
                ecs.get_resource::<MeshDescriptors>()?
                    .get(model.handle())?
                    .levels
                    .first()?
                    .geometry,
            )
        })
        .or_else(|| baked.map(CollisionMesh::uid))?;
    Some(MeshSource {
        uid,
        mode: Mode::for_shape(shape, config.split_submeshes)?,
        baked: baked.filter(|m| m.uid() == uid),
        live: ecs
            .get_resource::<AssetStore>()
            .and_then(|s| s.get_mesh_by_uid(uid)),
    })
}

impl MeshSource<'_> {
    fn key(&self, world: &World) -> String {
        format!(
            "{}:{}:{:?}:{}:{}",
            world.instance_id.0,
            self.uid,
            self.mode,
            self.baked.map_or(0, CollisionMesh::version),
            self.live.as_ref().map_or(0, |m| m.0)
        )
    }
}

// The selection feed and global debug batch only carry this key. Transfer
// local edges once, even for many instances of the same collider.
pub fn wire_key(world: &World, entity: Entity) -> Option<String> {
    Some(source(world, entity)?.key(world))
}

pub fn mesh_edges(world: &World, entity: &str, key: &str) -> Option<Vec<Edge>> {
    let entity = Entity::try_from_bits(entity.parse().ok()?)?;
    let input = source(world, entity)?;
    if input.key(world) != key {
        return None;
    }
    if let Some(baked) = input.baked
        && input.live.as_ref().is_none_or(|m| m.0 <= 1)
        && let Some(edges) = edges(baked, input.mode)
    {
        return Some(edges);
    }
    // A live shape change can precede the next Cell cook. Use the same
    // collision builder, never the currently displaying render LOD.
    let (_, mesh) = input.live?;
    if mesh.indices.len() > 120_000 {
        return None;
    }
    let live = CollisionMesh::cook(input.uid, &mesh, input.mode).ok()?;
    edges(&live, input.mode)
}

fn edges(mesh: &CollisionMesh, mode: Mode) -> Option<Vec<Edge>> {
    let shape = mesh.shape(Vec3::ONE)?;
    let mut lines = Vec::new();
    if mode == Mode::Triangles {
        let surface = shape.as_trimesh()?;
        let mut seen = BTreeSet::new();
        for &[a, b, c] in surface.indices() {
            for (i, j) in [(a, b), (b, c), (c, a)] {
                if seen.insert((i.min(j), i.max(j))) {
                    lines.push([i, j].map(|v| surface.vertices()[v as usize].to_array()));
                    if lines.len() > MAX_EDGES {
                        return None;
                    }
                }
            }
        }
    } else {
        // The runtime builds each submesh in the same local frame.
        let parts = if mode == Mode::Compound {
            shape
                .as_compound()?
                .shapes()
                .iter()
                .map(|(_, part)| part)
                .collect::<Vec<_>>()
        } else {
            vec![&shape]
        };
        for part in parts {
            let hull = part.as_convex_polyhedron()?;
            if lines.len() + hull.edges().len() > MAX_EDGES {
                return None;
            }
            for edge in hull.edges() {
                lines.push(edge.vertices.map(|i| hull.points()[i as usize].to_array()));
            }
        }
    }
    Some(lines)
}

pub fn snapshot(world: &World, vp: Mat4) -> Value {
    let ecs = &world.ecs;
    let mut rows = Vec::new();
    let mut total = 0;
    let mut project = |entity: Entity,
                       transform: &WorldTransform,
                       collider: Option<&Collider>,
                       motor: Option<&CharacterMotor>| {
        if !streaming::active(ecs, entity) || !transform.model.is_finite() {
            return;
        }
        total += 1;
        if rows.len() == MAX_SHAPES {
            return;
        }
        let body = ecs.get::<RigidBody>(entity);
        let (kind, value) = if let Some(m) = motor {
            // The motor replaces any authored shape on the same entity.
            (
                BodyKind::Kinematic,
                json!({"radius":m.radius, "half_height":m.half_height}),
            )
        } else {
            (body.map_or(BodyKind::Static, |b| b.kind), json!(collider))
        };
        let bounds = collider
            .filter(|c| matches!(c.shape, ColliderShape::ConvexHull | ColliderShape::TriMesh))
            .filter(|_| {
                ecs.get::<CollisionSource>(entity)
                    .and_then(|source| source.mesh)
                    .is_none_or(|uid| uid.is_nil())
            })
            .and_then(|_| ecs.get::<MeshRenderer>(entity))
            .and_then(|r| ecs.get_resource::<MeshDescriptors>()?.get(r.handle()))
            .map(|model| json!({"aabb_min":model.aabb_min,"aabb_max":model.aabb_max}));
        rows.push(json!({
            "entity":entity.to_bits().to_string(),
            "matrix":transform.matrix().to_cols_array(),
            "kind":kind, "motor":motor.is_some(), "value":value, "bounds":bounds,
            "wire":wire_key(world, entity)
        }));
    };
    // Don't register a physics component in a world that has none. Registration
    // alone is enough to wake up the simulation's synchronization systems.
    if let Some(mut q) = ecs.try_query::<(Entity, &WorldTransform, &Collider)>() {
        for (e, transform, collider) in q.iter(ecs) {
            if ecs.get::<CharacterMotor>(e).is_none() {
                project(e, transform, Some(collider), None);
            }
        }
    }
    if let Some(mut q) = ecs.try_query::<(Entity, &WorldTransform, &CharacterMotor)>() {
        for (e, transform, motor) in q.iter(ecs) {
            project(e, transform, None, Some(motor));
        }
    }
    let stats = physics::stats(ecs);
    let contacts: Vec<_> = physics::events(ecs)
        .iter()
        .filter(|e| !e.sensor && e.phase != PhysicsEventPhase::Exit)
        .take(256)
        .map(|e| (e.point.to_array(), e.normal.to_array()))
        .collect();
    json!({
        "world":world.id.0, "vp":vp.to_cols_array(),
        "total":total, "rows":rows, "contacts":contacts,
        "stats":{"tick":stats.tick,"dynamic":stats.dynamic,"sleeping":stats.sleeping,
            "sensors":stats.sensors,"intersections":stats.intersections,"contacts":stats.contacts,
            "skipped":stats.skipped}
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_runtime::{gameplay::WORLD_PLAY, scene::assets::fallback_cube_mesh};

    #[test]
    fn cooked_wire_is_local_and_survives_without_the_render_mesh() {
        let mut world = World::new(WORLD_PLAY);
        for (mode, shape) in [
            (Mode::Triangles, ColliderShape::TriMesh),
            (Mode::Hull, ColliderShape::ConvexHull),
        ] {
            let mesh = CollisionMesh::cook(AssetUid::generate(52, 11), &fallback_cube_mesh(), mode)
                .unwrap();
            let id = world
                .ecs
                .spawn((
                    Collider {
                        shape,
                        offset: [4., 1., 0.],
                        ..Default::default()
                    },
                    mesh,
                ))
                .id();
            let key = wire_key(&world, id).unwrap();
            let entity = id.to_bits().to_string();
            let lines = mesh_edges(&world, &entity, &key).unwrap();
            assert!(lines.len() >= 12);
            assert!(lines.iter().flatten().flatten().all(|&x| x.abs() < 0.51));
            assert!(mesh_edges(&world, &entity, "stale").is_none());
        }
    }

    #[test]
    fn projects_live_play_shapes_without_source_rows_or_renderers() {
        let mut w = World::new(WORLD_PLAY);
        let transform = WorldTransform::from(Mat4::from_translation(Vec3::Y * 3.));
        w.ecs.spawn((transform, RigidBody::default()));
        w.ecs.spawn((
            transform,
            Collider {
                sensor: true,
                ..Default::default()
            },
        ));
        w.ecs
            .spawn((transform, CharacterMotor::default(), Collider::default()));
        let batch = snapshot(&w, Mat4::IDENTITY);
        assert_eq!(batch["world"], WORLD_PLAY.0);
        assert_eq!(batch["total"], 2);
        let rows = batch["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let trigger = rows.iter().find(|r| r["motor"] == false).unwrap();
        assert_eq!(trigger["kind"], "static");
        assert_eq!(trigger["value"]["sensor"], true);
        assert_eq!(trigger["matrix"][13], 3.0);
        let motor = rows.iter().find(|r| r["motor"] == true).unwrap();
        assert_eq!(motor["kind"], "kinematic");
        assert!(motor["value"].get("size").is_none());
    }

    #[test]
    fn a_debug_query_does_not_activate_physics() {
        let w = World::new(WORLD_PLAY);
        let before = w.ecs.component_id::<Collider>();
        assert_eq!(snapshot(&w, Mat4::IDENTITY)["total"], 0);
        assert_eq!(w.ecs.component_id::<Collider>(), before);
    }
}
