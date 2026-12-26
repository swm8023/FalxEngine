//! CPU viewport queries use the same resident geometry and animated world
//! transforms as rendering. No readback, scene re-cook or per-frame mesh copy.
use falx_runtime::{
    ecs::Entity,
    fileloader::cooked::{MeshAsset, SubMesh},
    foundation::math::{Mat4, Vec2, Vec3, Vec4},
    scene::{
        AssetStore, MeshRenderer, Visibility, World, WorldTransform,
        streaming::lod_cut::{MeshBinding, RenderViewLayers},
    },
};

pub(crate) struct Viewport<'a> {
    pub world: &'a World,
    pub assets: &'a AssetStore,
    pub vp: Mat4,
    pub eye: [f32; 3],
}

impl Viewport<'_> {
    // Picking must use the same material culling and geometry as render extraction,
    // including the previous binding while a replacement is being prepared.
    fn committed_renderer(&self, entity: Entity) -> Option<MeshRenderer> {
        let ecs = &self.world.ecs;
        let mut renderer = ecs.get::<MeshRenderer>(entity)?.clone();
        if renderer.render_layer_mask & RenderViewLayers::for_world(self.world).primary == 0 {
            return None;
        }
        if let Some(binding) = ecs.get::<MeshBinding>(entity)
            && !binding.apply(&mut renderer, self.assets)
        {
            return None;
        }
        Some(renderer)
    }

    /// Stable JS layout: unjittered VP, world, local bounds, eye, visibility.
    /// Both matrices are column-major. ID zero is reserved for camera-only queries.
    pub fn geometry(&self, id: u32) -> Vec<f32> {
        let mut data = vec![0.; 42];
        data[..16].copy_from_slice(&self.vp.to_cols_array());
        data[38..41].copy_from_slice(&self.eye);
        if id == 0 {
            data[16..32].copy_from_slice(&Mat4::IDENTITY.to_cols_array());
            return data;
        }
        let ecs = &self.world.ecs;
        let Some(&entity) = self.world.source_id_to_entity.get(&id) else {
            return Vec::new();
        };
        let Some(transform) = ecs.get::<WorldTransform>(entity) else {
            return Vec::new();
        };
        data[16..32].copy_from_slice(&transform.model.to_cols_array());
        let renderer = self.committed_renderer(entity);
        if let Some(renderer) = &renderer
            && let Some((_, mesh)) = self.assets.get_mesh(renderer.mesh)
        {
            data[32..35].copy_from_slice(&mesh.aabb_min);
            data[35..38].copy_from_slice(&mesh.aabb_max);
        }
        if ecs.get::<Visibility>(entity).is_none_or(|v| v.0)
            && (renderer.is_some() || ecs.get::<MeshRenderer>(entity).is_none())
        {
            data[41] = 1.;
        }
        data
    }

    /// Unproject the depth interval [0, 1] rather than tracing from the eye,
    /// so parallel projections and geometry behind the near plane work too.
    pub fn pick(&self, x: f32, y: f32) -> u32 {
        if !(-1.0..=1.).contains(&x) || !(-1.0..=1.).contains(&y) {
            return 0;
        }
        let inverse = self.vp.inverse();
        let start = inverse.project_point3(Vec3::new(x, y, 0.));
        let direction = (inverse.project_point3(Vec3::new(x, y, 0.5)) - start).normalize();
        if !direction.is_finite() {
            return 0;
        }
        let far = inverse * Vec4::new(x, y, 1., 1.);
        let mut distance = if far.w > 0. {
            start.distance(far.truncate() / far.w)
        } else {
            f32::INFINITY
        };
        let ecs = &self.world.ecs;
        let mut candidates = Vec::new();
        for (&id, &entity) in &self.world.source_id_to_entity {
            if ecs.get::<Visibility>(entity).is_some_and(|v| !v.0) {
                continue;
            }
            let Some(renderer) = self.committed_renderer(entity) else {
                continue;
            };
            let Some(model) = ecs.get::<WorldTransform>(entity).map(|t| t.model) else {
                continue;
            };
            let Some((_, mesh)) = self.assets.get_mesh(renderer.mesh) else {
                continue;
            };
            let local = model.inverse();
            let ray = Ray {
                origin: local.transform_point3(start),
                // Deliberately unnormalized: t remains in world units even under
                // non-uniform parent scales.
                delta: local.transform_vector3(direction),
            };
            if let Some(entry) = ray.enter(mesh.aabb_min, mesh.aabb_max, distance) {
                candidates.push((entry, id, ray, mesh, renderer, model.determinant().signum()));
            }
        }
        candidates.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut hit = 0;
        for (entry, id, ray, mesh, renderer, winding) in candidates {
            if entry > distance {
                break;
            }
            for (i, sub) in mesh.submeshes.iter().enumerate() {
                let both = renderer
                    .materials
                    .get(i)
                    .copied()
                    .flatten()
                    .map(|h| h.uid)
                    .or(sub.default_material)
                    .and_then(|uid| self.assets.get_material_by_uid(uid))
                    .is_some_and(|(_, m)| {
                        m.render_state.cull
                            == falx_runtime::fileloader::material_v2::MaterialCullMode::None
                    });
                for tri in triangles(&mesh, sub) {
                    if let Some(t) = ray.intersect(tri, winding, both)
                        && (t < distance || (t == distance && (hit == 0 || id < hit)))
                    {
                        hit = id;
                        distance = t;
                    }
                }
            }
        }
        hit
    }

    /// Outline only the selected/hovered mesh. Taking the union of projected
    /// triangles preserves holes without drawing interior edges or UV seams.
    pub fn outline(&self, id: u32, width: u32, height: u32) -> Vec<f32> {
        let Some(&entity) = self.world.source_id_to_entity.get(&id) else {
            return Vec::new();
        };
        let ecs = &self.world.ecs;
        if ecs.get::<Visibility>(entity).is_some_and(|v| !v.0) || width < 2 || height < 2 {
            return Vec::new();
        }
        let Some(model) = ecs.get::<WorldTransform>(entity).map(|t| t.model) else {
            return Vec::new();
        };
        let Some(renderer) = self.committed_renderer(entity) else {
            return Vec::new();
        };
        let Some((_, mesh)) = self.assets.get_mesh(renderer.mesh) else {
            return Vec::new();
        };
        // Keep temporary storage and work bounded. The UI falls back to an OBB.
        if mesh.indices.len() > 900_000 {
            return Vec::new();
        }
        let w = width.min(1280) as usize;
        let h = height.min(1280) as usize;
        let mut mask = Mask {
            w,
            h,
            pixels: vec![0; w * h],
        };
        let mvp = self.vp * model;
        for sub in &mesh.submeshes {
            for tri in triangles(&mesh, sub) {
                mask.fill(tri.map(|v| mvp * v.extend(1.)));
            }
        }
        mask.edges()
    }
}

fn triangles<'a>(mesh: &'a MeshAsset, sub: &SubMesh) -> impl Iterator<Item = [Vec3; 3]> + 'a {
    let first = sub.first_index as usize;
    let base = sub.base_vertex as i64;
    let vertex = move |i: u32| {
        let v = mesh.vertices.get((i as i64 + base) as usize)?;
        Some(Vec3::from_array(v.position))
    };
    mesh.indices[first..first + sub.index_count as usize]
        .as_chunks::<3>()
        .0
        .iter()
        .filter_map(move |t| Some([vertex(t[0])?, vertex(t[1])?, vertex(t[2])?]))
}

struct Ray {
    origin: Vec3,
    delta: Vec3,
}

impl Ray {
    fn enter(&self, min: [f32; 3], max: [f32; 3], mut exit: f32) -> Option<f32> {
        let mut enter = 0.0_f32;
        for i in 0..3 {
            let o = self.origin[i];
            let d = self.delta[i];
            if d == 0. {
                if o < min[i] || o > max[i] {
                    return None;
                }
                continue;
            }
            let a = (min[i] - o) / d;
            let b = (max[i] - o) / d;
            enter = enter.max(a.min(b));
            exit = exit.min(a.max(b));
            if exit < enter {
                return None;
            }
        }
        Some(enter)
    }

    fn intersect(&self, [a, b, c]: [Vec3; 3], winding: f32, both: bool) -> Option<f32> {
        let e1 = b - a;
        let e2 = c - a;
        let p = self.delta.cross(e2);
        let det = e1.dot(p);
        if det == 0. || (!both && det * winding < 0.) {
            return None;
        }
        let v = self.origin - a;
        let u = v.dot(p) / det;
        if !(0.0..=1.).contains(&u) {
            return None;
        }
        let q = v.cross(e1);
        let t = self.delta.dot(q) / det;
        if t < 0. || u + t > 1. {
            return None;
        }
        let distance = e2.dot(q) / det;
        (distance >= 0.).then_some(distance)
    }
}

struct Mask {
    w: usize,
    h: usize,
    pixels: Vec<u8>,
}

impl Mask {
    fn fill(&mut self, tri: [Vec4; 3]) {
        // Clip against the near plane before division. In-screen scan lines
        // below clip the remaining X/Y coordinates to the viewport.
        if tri.iter().all(|v| v.z > v.w) {
            return;
        }
        let mut polygon = [Vec2::ZERO; 4];
        let mut n = 0;
        let mut a = tri[2];
        let scale = Vec2::new(self.w as f32, self.h as f32) * 0.5;
        let screen = |v: Vec4| (v.truncate().truncate() / v.w + Vec2::ONE) * scale;
        for b in tri {
            if (a.z >= 0.) != (b.z >= 0.) {
                polygon[n] = screen(a.lerp(b, a.z / (a.z - b.z)));
                n += 1;
            }
            if b.z >= 0. {
                polygon[n] = screen(b);
                n += 1;
            }
            a = b;
        }
        if n < 3 {
            return;
        }
        let poly = &polygon[..n];
        let low = poly.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let high = poly.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
        for row in low.floor() as usize..(high.ceil() as usize).min(self.h) {
            let y = row as f32 + 0.5;
            let (mut left, mut right) = (f32::INFINITY, f32::NEG_INFINITY);
            let mut a = poly[n - 1];
            for &b in poly {
                if (a.y > y) != (b.y > y) {
                    let x = a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x);
                    left = left.min(x);
                    right = right.max(x);
                }
                a = b;
            }
            let first = left.round() as usize;
            let end = (right.round() as usize).min(self.w);
            if first < end {
                self.pixels[row * self.w + first..row * self.w + end].fill(1);
            }
        }
    }

    /// March at half-pixel crossings, returning independent NDC line segments.
    fn edges(&self) -> Vec<f32> {
        let mut out = Vec::new();
        let sx = 2. / self.w as f32;
        let sy = 2. / self.h as f32;
        for y in 1..self.h {
            let lo = &self.pixels[(y - 1) * self.w..y * self.w];
            let hi = &self.pixels[y * self.w..(y + 1) * self.w];
            for x in 1..self.w {
                let code = lo[x - 1] | lo[x] << 1 | hi[x] << 2 | hi[x - 1] << 3;
                if code == 0 || code == 15 {
                    continue;
                }
                let cx = x as f32 * sx - 1.;
                let cy = y as f32 * sy - 1.;
                let l = [cx - sx * 0.5, cy];
                let r = [cx + sx * 0.5, cy];
                let t = [cx, cy + sy * 0.5];
                let b = [cx, cy - sy * 0.5];
                let mut line = |a: [f32; 2], b: [f32; 2]| {
                    out.extend(a);
                    out.extend(b)
                };
                match code {
                    1 | 14 => line(l, b),
                    2 | 13 => line(b, r),
                    3 | 12 => line(l, r),
                    4 | 11 => line(t, r),
                    6 | 9 => line(b, t),
                    7 | 8 => line(l, t),
                    5 => {
                        line(l, b);
                        line(t, r)
                    }
                    10 => {
                        line(l, t);
                        line(b, r)
                    }
                    _ => unreachable!(),
                }
                if out.len() > 65_536 {
                    return Vec::new();
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_runtime::{
        ecs::{EcsWorldExt, Tick},
        fileloader::uid::AssetUid,
        foundation::{CameraPose, Transform, WorldId},
        scene::{LocalTransform, assets::fallback_cube_mesh, hierarchy::propagate_transforms},
    };

    fn object(world: &mut World, assets: &AssetStore, id: u32, z: f32, mesh: MeshAsset) {
        let key = AssetUid::deterministic("test", &id.to_string());
        let entity = world
            .ecs
            .spawn((
                LocalTransform(Transform {
                    translation: [0., 0., z],
                    scale: [2., 1., 1.],
                    ..Default::default()
                }),
                MeshRenderer {
                    mesh: assets.upsert_mesh(key, mesh.into()),
                    materials: Vec::new(),
                    cast_shadow: false,
                    receive_shadow: false,
                    lightmap: None,
                    reflection_plane: None,
                    render_layer_mask: 1,
                },
            ))
            .id();
        world.source_id_to_entity.insert(id, entity);
        propagate_transforms(&mut world.ecs, Tick::new(0));
    }

    fn view<'a>(world: &'a World, assets: &'a AssetStore) -> Viewport<'a> {
        let pose = CameraPose {
            eye: [0., 0., 5.],
            look_at: [0.; 3],
            fov_y: std::f32::consts::FRAC_PI_2,
            near: 0.1,
            far: 10.,
        };
        Viewport {
            world,
            assets,
            eye: pose.eye,
            vp: pose.projection(1.).view_projection(),
        }
    }

    #[test]
    fn picking_uses_visible_triangles_not_just_bounding_boxes() {
        let mut world = World::new(WorldId(1));
        let assets = AssetStore::default();
        object(&mut world, &assets, 1, 0., fallback_cube_mesh());
        object(&mut world, &assets, 2, 2., fallback_cube_mesh());
        object(&mut world, &assets, 3, -8., fallback_cube_mesh());
        let mut half = fallback_cube_mesh();
        half.submeshes[0].index_count = 3;
        object(&mut world, &assets, 4, 3., half);
        assert_eq!(view(&world, &assets).pick(-0.05, 0.05), 2);
        assert_eq!(view(&world, &assets).pick(0.05, -0.05), 4);
        let second = world.source_id_to_entity[&2];
        world
            .ecs
            .try_insert_component(second, Visibility(false))
            .unwrap();
        let v = view(&world, &assets);
        assert_eq!(v.pick(-0.05, 0.05), 1);
        assert_eq!(v.pick(-0.95, 0.05), 0);
        assert_eq!(v.geometry(0).len(), 42);
        assert_eq!(v.geometry(2)[41], 0.);
        assert!(v.outline(2, 200, 200).is_empty());
        let first = world.source_id_to_entity[&1];
        world
            .ecs
            .try_insert_component(first, Visibility(false))
            .unwrap();
        assert_eq!(view(&world, &assets).pick(-0.05, 0.05), 0);
    }

    #[test]
    fn mesh_pending_a_first_binding_cannot_be_picked_or_outlined() {
        let mut world = World::new(WorldId(1));
        let assets = AssetStore::default();
        object(&mut world, &assets, 1, 0., fallback_cube_mesh());
        let entity = world.source_id_to_entity[&1];
        assert_eq!(view(&world, &assets).pick(0., 0.), 1);
        world.ecs.entity_mut(entity).insert(MeshBinding::default());
        let v = view(&world, &assets);
        assert_eq!(v.pick(0., 0.), 0);
        assert!(v.outline(1, 100, 100).is_empty());
        assert_eq!(v.geometry(1)[41], 0.);
    }

    #[test]
    fn top_view_pick_and_outline_follow_parent_transforms() {
        let mut world = World::new(WorldId(1));
        let assets = AssetStore::default();
        object(&mut world, &assets, 1, 1., fallback_cube_mesh());
        let parent = world
            .ecs
            .spawn(LocalTransform(Transform {
                translation: [2., 0., 0.],
                ..Default::default()
            }))
            .id();
        world
            .set_parent(world.source_id_to_entity[&1], parent)
            .unwrap();
        propagate_transforms(&mut world.ecs, Tick::new(0));
        let pose = CameraPose {
            eye: [0., 10., 0.],
            look_at: [0.; 3],
            ..Default::default()
        };
        let mut v = view(&world, &assets);
        v.vp = pose.viewport_projection(2., Some(4.)).view_projection();
        v.eye = pose.eye;
        assert_eq!(v.pick(0.5, -0.5), 1);
        assert_eq!(v.pick(0., -0.5), 0);
        assert_eq!(v.pick(0.5, 0.5), 0);
        assert_eq!(&v.geometry(1)[28..31], &[2., 0., 1.]);
        let edges = v.outline(1, 200, 100);
        assert!(!edges.is_empty());
        for p in edges.chunks_exact(2) {
            assert!((0.23..0.77).contains(&p[0]) && (-0.77..-0.23).contains(&p[1]));
        }
    }

    #[test]
    fn silhouette_has_no_internal_triangle_edges() {
        let mut world = World::new(WorldId(1));
        let assets = AssetStore::default();
        object(&mut world, &assets, 1, 0., fallback_cube_mesh());
        let v = view(&world, &assets);
        assert_eq!(&v.geometry(1)[32..38], &[-0.5, -0.5, -0.5, 0.5, 0.5, 0.5]);
        let edges = v.outline(1, 200, 200);
        assert!(!edges.is_empty());
        assert_eq!(edges.len() % 4, 0);
        for p in edges.chunks_exact(2) {
            let x = p[0].abs();
            let y = p[1].abs();
            assert!(x < 0.24 && y < 0.13 && (x > 0.2 || y > 0.10), "{x} {y}");
        }
    }

    #[test]
    fn unresident_mesh_is_skipped_safely_by_pick_geometry_and_outline() {
        let mut world = World::new(WorldId(1));
        let assets = AssetStore::default();
        let pending_uid = AssetUid::deterministic("test", "pending_mesh");
        let entity = world
            .ecs
            .spawn((
                LocalTransform(Transform::default()),
                MeshRenderer {
                    mesh: assets.mesh_handle(pending_uid),
                    materials: Vec::new(),
                    cast_shadow: true,
                    receive_shadow: true,
                    lightmap: None,
                    reflection_plane: None,
                    render_layer_mask: 1,
                },
            ))
            .id();
        world.source_id_to_entity.insert(9, entity);
        propagate_transforms(&mut world.ecs, Tick::new(0));

        let v = view(&world, &assets);
        assert_eq!(v.pick(0.0, 0.0), 0);
        assert!(v.outline(9, 128, 128).is_empty());
        let geom = v.geometry(9);
        assert_eq!(geom.len(), 42);
        assert_eq!(&geom[32..38], &[0.0; 6]);
    }
}
