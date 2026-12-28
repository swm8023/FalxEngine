use super::*;
use crate::scene::assets::fallback_cube_mesh;

// A small prefix submesh, 16 full blocks and one triangle in the last block.
fn fixture(base_vertex: i32) -> MeshAsset {
    let mut asset = fallback_cube_mesh();
    asset.vertices.truncate(3);
    asset.indices = vec![0, 1, 2];
    asset.submeshes[0].index_count = 3;
    let mut sub = asset.submeshes[0].clone();
    sub.first_index = 3;
    sub.base_vertex = base_vertex;
    sub.aabb_min = [-5., -1., 0.];
    sub.aabb_max = [3., 1., 1.];
    for block in 0..=16 {
        let x = match block {
            3 | 12 => 0.,
            16 => 2.,
            _ => -4.,
        };
        let start = (asset.vertices.len() as i32 - base_vertex) as u32;
        for position in [[x - 0.1, -0.1, 0.5], [x + 0.1, -0.1, 0.5], [x, 0.1, 0.5]] {
            let mut vertex = asset.vertices[0];
            vertex.position = position;
            asset.vertices.push(vertex);
        }
        for _ in 0..if block == 16 { 1 } else { 1024 } {
            asset.indices.extend([start, start + 1, start + 2]);
        }
    }
    sub.index_count = asset.indices.len() as u32 - 3;
    asset.submeshes.push(sub);
    asset
}

fn frustum(matrix: Mat4) -> CullFrustum {
    CullFrustum::from_view_proj(matrix, Vec3::ZERO, -Vec3::Z, 0.1, 10., false, None)
}

#[test]
fn trims_only_whole_blocks_relative_to_each_indexed_draw() {
    for base in [3, -7] {
        let mesh = fixture(base);
        let bounds = ShadowBlocks::build(&mesh).unwrap();
        let range = |i: usize, x: f32| {
            bounds.visible_indices(
                i,
                &mesh.submeshes[i],
                &frustum(Mat4::IDENTITY),
                Mat4::from_translation(Vec3::X * x),
            )
        };
        // The prefix is ineligible. Two separated visible blocks stay in one draw.
        assert_eq!(range(0, 8.), Some(IndexRanges::single(0, 3)));
        assert_eq!(
            range(1, 0.),
            Some(IndexRanges::single(3 + 3 * 3072, 10 * 3072))
        );
        assert_eq!(range(1, -2.), Some(IndexRanges::single(3 + 16 * 3072, 3)));
        assert_eq!(range(1, 8.), None);
    }
}

#[test]
fn large_world_offsets_keep_boundary_blocks_visible_to_the_shader() {
    let mut mesh = fixture(3);
    for (v, p) in mesh.vertices[3..6].iter_mut().zip([
        [0.2565, -0.1, -1.],
        [0.2565, 0.1, -1.],
        [0.258, 0., -1.],
    ]) {
        v.position = p;
    }
    let model = Mat4::from_translation(Vec3::X * 16_384.);
    let mut vp = glam::camera::rh::proj::directx::perspective(1., 1., 0.1, 10.);
    vp.x_axis.x = 3.9;
    vp.w_axis.x = -16_384. * vp.x_axis.x;
    let v = Vec3::from_array(mesh.vertices[3].position).extend(1.);
    let composed = (vp * model) * v;
    let shader = vp * (model * v);
    assert!(composed.x > composed.w + 0.0001 && shader.x < shader.w);
    let bounds = ShadowBlocks::build(&mesh).unwrap();
    assert_eq!(
        bounds.visible_indices(1, &mesh.submeshes[1], &frustum(vp), model),
        Some(IndexRanges::single(3, 3072))
    );
}

#[test]
fn invalid_transforms_conservatively_keep_the_full_range() {
    let mesh = fixture(3);
    let bounds = ShadowBlocks::build(&mesh).unwrap();
    let sub = &mesh.submeshes[1];
    let full = Some(IndexRanges::single(sub.first_index, sub.index_count));
    let projection = frustum(Mat4::IDENTITY);
    let mut model = Mat4::IDENTITY;
    model.x_axis.w = 0.01;
    assert_eq!(bounds.visible_indices(1, sub, &projection, model), full);
    model = Mat4::IDENTITY;
    model.x_axis.x = f32::NAN;
    assert_eq!(bounds.visible_indices(1, sub, &projection, model), full);
    assert_eq!(
        bounds.visible_indices(1, sub, &frustum(model), Mat4::IDENTITY),
        full
    );
}

#[test]
fn invalid_geometry_and_skinning_disable_trimming() {
    assert!(ShadowBlocks::build(&fallback_cube_mesh()).is_none());
    let mut mesh = fixture(3);
    mesh.binding = Some(Box::default());
    assert!(ShadowBlocks::build(&mesh).is_some());
    mesh.binding
        .as_mut()
        .unwrap()
        .weights
        .push(crate::rig::Weights {
            joints: [0; 4],
            weights: [0.; 4],
        });
    assert!(ShadowBlocks::build(&mesh).is_none());
    mesh.binding = None;
    let good = mesh.submeshes[1].clone();
    for (first_index, index_count, base_vertex) in [
        (u32::MAX, good.index_count, 0),
        (6, good.index_count, 3),
        (3, good.index_count - 1, 3),
        (3, good.index_count, -1),
    ] {
        mesh.submeshes[1] = SubMesh {
            first_index,
            index_count,
            base_vertex,
            ..good.clone()
        };
        assert!(ShadowBlocks::build(&mesh).is_none());
    }
    mesh.submeshes[1] = good;
    mesh.vertices[3].position[0] = f32::NAN;
    assert!(ShadowBlocks::build(&mesh).is_none());
    mesh.vertices[3].position[0] = 0.;
    mesh.indices[3] = u32::MAX;
    assert!(ShadowBlocks::build(&mesh).is_none());
}

#[test]
fn retains_every_potentially_visible_triangle_in_homogeneous_clip_space() {
    let mut mesh = fixture(-5);
    // A triangle crosses the near plane. All three vertices lie outside the frustum.
    for (v, p) in
        mesh.vertices[3..6]
            .iter_mut()
            .zip([[0., 0., -0.01], [-2., -0.1, -0.5], [2., -0.1, -0.5]])
    {
        v.position = p;
    }
    let bounds = ShadowBlocks::build(&mesh).unwrap();
    let sub = &mesh.submeshes[1];
    let light = frustum(glam::camera::rh::proj::directx::perspective(
        1.2, 1., 0.1, 10.,
    ));
    let mut retained = 0;
    let mut skipped = 0;
    for i in -10..=10 {
        let t = i as f32;
        let model = Mat4::from_translation(Vec3::new(0.22 * t, 0., -0.05 * t * t))
            * Mat4::from_rotation_y(0.26 * t)
            * Mat4::from_scale(Vec3::new(-1., 0.8, 1.3));
        let range = bounds.visible_indices(1, sub, &light, model);
        if i == 0 {
            assert_eq!(range, Some(IndexRanges::single(sub.first_index, 3072)));
        }
        for (tri, indices) in mesh.indices[sub.first_index as usize..]
            .chunks_exact(3)
            .enumerate()
        {
            let first = sub.first_index + (tri * 3) as u32;
            if range.is_some_and(|r| {
                std::iter::once(r.first)
                    .chain(r.second)
                    .any(|(start, count)| first >= start && first + 3 <= start + count)
            }) {
                retained += 1;
                continue;
            }
            skipped += 1;
            // Independent reference: transform each vertex like the shadow vertex shader.
            let vertices = [0, 1, 2].map(|j| {
                let v =
                    mesh.vertices[(i64::from(indices[j]) + i64::from(sub.base_vertex)) as usize];
                light.view_proj * (model * Vec3::from_array(v.position).extend(1.))
            });
            let distances =
                vertices.map(|v| [v.w + v.x, v.w - v.x, v.w + v.y, v.w - v.y, v.z, v.w - v.z]);
            assert!((0..6).any(|p| distances.iter().all(|v| v[p] < 0.)));
        }
    }
    assert!(retained > 0 && skipped > 0);
}

#[test]
fn split_keeps_only_one_large_gap_and_preserves_the_tail() {
    let mut mesh = fixture(-7);
    let visible = mesh.indices[3 + 3 * 3072..6 + 3 * 3072].to_vec();
    let hidden = mesh.indices[3..6].to_vec();
    mesh.indices.truncate(3);
    for (block, n) in [
        (&hidden, 2),
        (&visible, 1),
        (&hidden, 33),
        (&visible, 1),
        (&hidden, 51),
    ] {
        mesh.indices.extend(block.repeat(n * 1024));
    }
    mesh.indices.extend(visible);
    mesh.submeshes[1].index_count = mesh.indices.len() as u32 - 3;
    let bounds = ShadowBlocks::build(&mesh).unwrap();
    let ranges = bounds
        .visible_indices(
            1,
            &mesh.submeshes[1],
            &frustum(Mat4::IDENTITY),
            Mat4::IDENTITY,
        )
        .unwrap();
    assert_eq!(ranges.first, (3 + 2 * 3072, 35 * 3072));
    assert_eq!(ranges.second, Some((3 + 88 * 3072, 3)));
}

#[test]
fn gap_search_matches_exhaustive_scan_and_never_splits_at_the_threshold() {
    for a in [0, 1, 31, 32, 33, 34, 64, 95, 128] {
        for b in [0, 1, 31, 32, 33, 34, 64, 95, 128] {
            for c in [0, 1, 32, 33, 65, 137] {
                let live = [5, 6 + a, 7 + a + b, 8 + a + b + c];
                let mut expected = None;
                let mut width = 32;
                for pair in live.windows(2) {
                    let gap = pair[0] + 1..pair[1];
                    if gap.len() > width {
                        width = gap.len();
                        expected = Some(gap);
                    }
                }
                assert_eq!(
                    largest_gap(live[0], live[3], |i| live.contains(&i)),
                    expected
                );
            }
        }
    }
}
