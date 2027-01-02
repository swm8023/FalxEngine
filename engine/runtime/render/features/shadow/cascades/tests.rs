use super::super::PageUpdate;
use super::*;
use crate::fileloader::cooked::{LightData, LightKind};
use crate::fileloader::uid::builtin_uids;
use crate::foundation::{CameraPose, TargetId};
use crate::render::features::collect_lights;
use crate::render::pbr::PbrLight;
use crate::render::{RenderTarget, TargetKind};
use crate::rhi::gfx;

fn pass() -> PbrPass {
    PbrPass {
        source_scale: 1.,
        ranges: None,
        view_layers: Default::default(),
        orthographic_height: None,
        post_process: Default::default(),
        view_key: 1,
        dt: 0.,
        target: RenderTarget {
            id: TargetId(1),
            kind: TargetKind::Texture,
            width: 128,
            height: 128,
        },
        clear: [0.; 4],
        camera: CameraPose {
            eye: [0.; 3],
            look_at: [0., 0., -1.],
            ..Default::default()
        },
        exposure: 1.,
        shadow_map_size: 1024,
        environment: Default::default(),
        global_params: Default::default(),
        custom_post_passes: Vec::new(),
        baked_light_occlusion: Default::default(),
        lights: vec![PbrLight {
            model: Mat4::from_cols(
                Vec3::X.extend(0.),
                Vec3::NEG_Z.extend(0.),
                Vec3::Y.extend(0.),
                Vec3::ZERO.extend(1.),
            ),
            data: LightData::default(),
        }],
        objects: Default::default(),
        assets: Default::default(),
    }
}

fn settings(count: u8) -> CascadeSettings {
    CascadeSettings {
        count,
        distance: 140.,
        overlap: 0.15,
        ..Default::default()
    }
}

fn layout(p: &PbrPass, count: u8, casters: &[Caster]) -> Layout {
    Layout::for_view(
        p,
        [128, 128],
        settings(count),
        8192,
        &mut collect_lights(p, 0.),
        casters,
    )
}

fn caster(center: Vec3) -> Caster {
    Caster {
        object_key: 42,
        rigid_bounds: Some(([-0.25; 3], [0.25; 3])),
        model: Mat4::from_translation(center),
        mesh: builtin_uids::cube_mesh(),
        version: 1,
        skin: None,
        skin_mode: Default::default(),
        morph: None,
        submesh: 0,
        cull: gfx::CullMode::Back,
        dynamic_stamp: None,
    }
}

#[test]
fn csm_single_level_matches_legacy_and_empty_atlas_stays_one_texel() {
    let mut p = pass();
    p.camera.look_at = [140., 3., -25.];
    let mut lights = collect_lights(&p, 0.);
    let legacy = Layout::new(1024, &mut lights);
    assert!(legacy == layout(&p, 1, &[]));
    assert_eq!(legacy.size, [1024, 1024]);
    assert_eq!(legacy.pages[0].matrix, lights.shadow_vp);
    assert_eq!(legacy.pages[0].eye, lights.sun_eye);
    assert_eq!((legacy.pages[0].near, legacy.pages[0].far), (0.5, 60.));
    // Pin the existing aim, 24 m square and snapped translation independently
    // of the projection helper shared by both paths.
    assert_eq!(lights.sun_eye, Vec3::new(140., 23., -25.));
    assert_eq!(lights.shadow_vp.x_axis.x, -1. / 12.);
    assert_eq!(lights.shadow_vp.z_axis.y, 1. / 12.);
    assert!((lights.shadow_vp.w_axis.x - 5973. / 512.).abs() < 1e-5);
    assert!((lights.shadow_vp.w_axis.y - 1067. / 512.).abs() < 1e-5);
    p.lights[0].data.cast_shadow = false;
    let empty = layout(&p, 4, &[]);
    assert_eq!(empty.size, [1, 1]);
    assert!(empty.pages.is_empty());
    assert_eq!(empty.splits.count, 0);
    let mut local = mixed();
    local.lights.remove(0);
    let only_locals = layout(&local, 4, &[]);
    assert_eq!(only_locals.splits.count, 0);
    assert_eq!(only_locals.pages.len(), 7);
    assert!(only_locals == layout(&local, 1, &[]));
}

#[test]
fn csm_covers_split_corners_and_overlap_for_both_projection_types() {
    let mut p = pass();
    for count in [2, 4] {
        for ortho in [None, Some(8.)] {
            for (width, height) in [(1920, 1080), (720, 1280)] {
                let aspect = width as f32 / height as f32;
                for eye in [Vec3::ZERO, Vec3::new(94500., -71700., 50200.)] {
                    p.camera.eye = eye.to_array();
                    p.camera.look_at = (eye + Vec3::new(2., -1., -3.)).to_array();
                    p.orthographic_height = ortho;
                    let mut lights = collect_lights(&p, 0.);
                    lights.sun_dir = Vec3::new(-0.3, 0.66, 0.73).normalize();
                    let l = Layout::for_view(
                        &p,
                        [width, height],
                        settings(count),
                        8192,
                        &mut lights,
                        &[],
                    );
                    assert_eq!(l.splits.count, count as usize);
                    assert_eq!(l.splits.end[count as usize - 1], 140.);
                    assert_eq!(l.pages[0].viewport, [0, 0, 1024, 1024]);
                    assert_eq!(l.pages[0].matrix, lights.shadow_vp);
                    let forward = (Vec3::from_array(p.camera.look_at) - eye).normalize();
                    let right = forward.cross(Vec3::Y).normalize();
                    let up = right.cross(forward);
                    let mut start = p.camera.near;
                    let mut previous_end = start;
                    for (i, page) in l.pages.iter().enumerate() {
                        let end = l.splits.end[i];
                        let fade = l.splits.fade_from[i];
                        assert!(previous_end < fade && fade < end);
                        assert!((end - fade - (end - previous_end) * 0.15).abs() < 0.0001);
                        for depth in [start, previous_end, fade, end] {
                            let y = ortho
                                .map_or_else(|| depth * (p.camera.fov_y * 0.5).tan(), |h| h * 0.5);
                            for sx in [-1., 1.] {
                                for sy in [-1., 1.] {
                                    let corner = eye
                                        + forward * depth
                                        + right * (sx * y * aspect)
                                        + up * (sy * y);
                                    let q = page.matrix.transform_point3(corner);
                                    assert!(
                                        q.x.abs() <= 1.
                                            && q.y.abs() <= 1.
                                            && (0.0..=1.).contains(&q.z),
                                        "level {i} depth {depth} ortho={ortho:?} clip={q:?}"
                                    );
                                }
                            }
                        }
                        previous_end = end;
                        start = fade;
                    }
                }
            }
        }
    }
}

#[test]
fn csm_snaps_by_level_and_invalidates_on_camera_motion_and_cut() {
    let mut p = pass();
    let base = layout(&p, 4, &[]);
    let width = 2. / base.pages[0].matrix.x_axis.x.abs();
    assert!(width <= 24.001, "near page spread across {width} metres");
    let texel = width / 1024.;
    let update = |new: &Layout| new.update_from(&base, &[], &[], true);
    for (x, expected) in [
        (texel * 0.2, PageUpdate::Reuse),
        (texel, PageUpdate::Partial(vec![true, false, false, false])),
        (60000., PageUpdate::Full),
    ] {
        p.camera.eye[0] = x;
        p.camera.look_at[0] = x;
        let moved = layout(&p, 4, &[]);
        assert_eq!(update(&moved), expected);
        if x == texel {
            assert!(
                ((moved.pages[0].matrix.w_axis.x - base.pages[0].matrix.w_axis.x).abs() * 512.
                    - 1.)
                    .abs()
                    < 1e-4
            );
        }
    }
    let mut p = pass();
    p.camera.far = 52.;
    let mut cfg = settings(2);
    cfg.overlap = 0.;
    let clamped = Layout::for_view(&p, [100, 100], cfg, 8192, &mut collect_lights(&p, 0.), &[]);
    assert_eq!(clamped.splits.end[1], 52.);
    assert_eq!(clamped.splits.end, clamped.splits.fade_from);
    assert_eq!(update(&clamped), PageUpdate::Full);
}

#[test]
fn csm_upstream_caster_behind_camera_bounds_still_shadows_distant_receiver() {
    let p = pass();
    let receiver = Vec3::new(0., 0., -100.);
    let high = receiver + Vec3::Y * 320.;
    let projected = p.camera.project(high.to_array(), 1.);
    assert!(projected[1] > projected[3]);
    let old = layout(&p, 1, &[]);
    assert!(
        !old.pages[0]
            .frustum()
            .test_world_aabb(receiver.to_array(), [0.25; 3])
    );
    let before = [caster(high)];
    let cached = layout(&p, 4, &before);
    let far = cached.pages.last().unwrap();
    for pos in [high, receiver] {
        assert!(far.frustum().test_world_aabb(pos.to_array(), [0.25; 3]));
        assert!((0.0..=1.).contains(&far.matrix.transform_point3(pos).z));
    }
    assert!(far.matrix.transform_point3(high).z < far.matrix.transform_point3(receiver).z);
    assert!(
        !cached.pages[0]
            .frustum()
            .test_world_aabb(high.to_array(), [0.25; 3])
    );
    assert_eq!(
        cached.update_from(&cached, &before, &before, true),
        PageUpdate::Reuse
    );
    // The old silhouette must be erased even when the new AABB is off every page.
    let gone = [caster(high + Vec3::X * 500.)];
    let moved = layout(&p, 4, &gone);
    let PageUpdate::Partial(dirty) = moved.update_from(&cached, &gone, &before, true) else {
        panic!("only affected projections should change")
    };
    assert!(dirty[3] && !dirty[0]);
    assert_eq!(
        moved.update_from(&cached, &[], &before, true),
        PageUpdate::Full
    );
}

fn mixed() -> PbrPass {
    let mut p = pass();
    for (kind, x) in [(LightKind::Point, 2.), (LightKind::Spot, -2.)] {
        p.lights.push(PbrLight {
            model: Mat4::from_translation(Vec3::X * x),
            data: LightData {
                kind,
                ..Default::default()
            },
        });
    }
    p
}

#[test]
fn csm_preserves_local_addresses_across_packing_and_reordering() {
    let mut p = mixed();
    let old = layout(&p, 1, &[]);
    let multi = layout(&p, 4, &[]);
    assert_eq!(old.size, [1024, 1536]);
    assert_eq!(multi.size, [1024, 2560]);
    assert!(multi.pages[4..] == old.pages[1..]);
    let mut seen = std::collections::HashSet::new();
    for (i, page) in multi.pages.iter().enumerate() {
        assert!(seen.insert(page.slot(1024)));
        let [x, y, w, h] = page.viewport;
        assert!(x + w <= multi.size[0] && y + h <= multi.size[1]);
        for other in &multi.pages[..i] {
            let [u, v, s, t] = other.viewport;
            assert!(x + w <= u || y + h <= v || u + s <= x || v + t <= y);
        }
    }
    p.lights.swap(1, 2);
    let mut lights = collect_lights(&p, 0.);
    let mut reordered = Layout::for_view(&p, [128, 128], settings(4), 8192, &mut lights, &[]);
    reordered.retain_slots(&multi, &mut lights);
    assert_eq!(lights.punctual[0].color_intensity[3], 7.);
    assert_eq!(lights.punctual[1].color_intensity[3], 1.);
    assert_eq!(
        reordered.update_from(&multi, &[], &[], true),
        PageUpdate::Reuse
    );
    // A different number of cascades can resize the tail. Rebuild the depth,
    // but keep the old physical addresses even after a light reorder.
    for count in [2, 1] {
        let mut lights = collect_lights(&p, 0.);
        let mut resized = Layout::for_view(&p, [128, 128], settings(count), 8192, &mut lights, &[]);
        resized.retain_slots(&reordered, &mut lights);
        assert_eq!(lights.punctual[0].color_intensity[3], 7.);
        assert_eq!(lights.punctual[1].color_intensity[3], 1.);
        assert_eq!(
            resized.update_from(&reordered, &[], &[], true),
            PageUpdate::Full
        );
    }
    // One local spot changes. No cascade or point face may be invalidated.
    p.lights[1].model.w_axis.x -= 0.5;
    let mut lights = collect_lights(&p, 0.);
    let mut next = Layout::for_view(&p, [128, 128], settings(4), 8192, &mut lights, &[]);
    next.retain_slots(&reordered, &mut lights);
    let mut expected = vec![false; 11];
    expected[4] = true;
    assert_eq!(
        next.update_from(&reordered, &[], &[], true),
        PageUpdate::Partial(expected)
    );
}

#[test]
fn csm_degrades_far_pages_before_base_and_respects_total_depth_budget() {
    let mut p = mixed();
    let build = |p: &PbrPass, max, bytes| {
        Layout::for_view(
            p,
            [128, 128],
            CascadeSettings {
                max_atlas_bytes: bytes,
                ..settings(4)
            },
            max,
            &mut collect_lights(p, 0.),
            &[],
        )
    };
    for (limit, size, count) in [
        (2560, [1024, 2560], 4),
        (2048, [1024, 1792], 4),
        (1600, [1024, 1600], 4),
        (1536, [1024, 1536], 1),
        (900, [512, 896], 4),
        (256, [128, 256], 2),
        (63, [1, 1], 0),
    ] {
        let l = build(&p, limit, 128 << 20);
        assert_eq!(l.size, size);
        assert_eq!(l.splits.count, count);
        assert!(l.size.into_iter().all(|s| s <= limit));
    }
    let budget = 1024 * 1600 * 4;
    let limited = build(&p, 8192, budget);
    assert_eq!(limited.size, [1024, 1600]);
    assert_eq!(limited.pages[0].viewport[2], 1024);
    assert_eq!(limited.pages[1].viewport[2], 64);
    p.shadow_map_size = 4096;
    p.lights.truncate(2);
    p.lights.resize(33, p.lights[1]);
    let full = build(&p, 8192, 128 << 20);
    assert_eq!(full.size, [4096, 8184]);
    assert_eq!(full.splits.count, 1);
    assert_eq!(full.pages.len(), 193);
}

#[test]
fn csm_missing_pose_bounds_are_conservative_but_unrelated_meshes_do_not_reduce_precision() {
    let p = pass();
    let normal = layout(&p, 4, &[]);
    let mut high = caster(Vec3::new(5000., 5000., 0.));
    let outside = layout(&p, 4, std::slice::from_ref(&high));
    assert!(outside.pages == normal.pages);
    high.rigid_bounds = None;
    let unbounded = layout(&p, 4, &[high]);
    for (i, page) in unbounded.pages.iter().enumerate() {
        let z = -unbounded.splits.end[i];
        assert!(page.frustum().test_world_aabb([0., 50_000., z], [0.25; 3]));
    }
}
