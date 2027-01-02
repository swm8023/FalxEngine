use super::*;
use crate::fileloader::uid::builtin_uids;
use crate::foundation::{CameraPose, TargetId};
use crate::render::pbr::PbrDrawItem;
use crate::render::scene_draw::ObjectClip;
use crate::render::{RenderTarget, TargetKind};
use crate::scene::AssetStore;

#[test]
fn grazing_receiver_crossing_the_eye_does_not_claim_the_entire_width() {
    let camera = CameraPose {
        eye: [0., 1., 0.],
        look_at: [0., 1., -1.],
        fov_y: std::f32::consts::FRAC_PI_2,
        near: 0.1,
        far: 20.,
    };
    let vp = camera.projection(2.).view_projection();
    let (lo, hi) = footprint(Vec4::Y, vp, [-0.4, 0., -4.], [0.6, 0., 1.]).unwrap();
    // At the bottom edge the closest visible point is one unit away. All
    // closer points, including the near-plane intersections, are offscreen.
    assert!(lo.abs_diff_eq(Vec2::new(0.4, 0.), 1e-5), "{lo:?}");
    assert!(hi.abs_diff_eq(Vec2::new(0.65, 0.375), 1e-5), "{hi:?}");
    let (tr, size) = mirror_viewport(Vec2::new(1600., 800.), lo, hi);
    assert!(size[0] <= 832 && size[1] <= 576, "{size:?}");

    let clip = ObjectClip::new(
        crop(tr) * vp * reflection(Vec4::Y),
        Mat4::IDENTITY,
        Some(Vec4::Y),
    );
    assert!(clip.visible([-0.1, 0.1, -2.], [0.1, 0.2, -1.9]));
    assert!(!clip.visible([3.5, 0.1, -2.], [3.6, 0.2, -1.9]));
    assert!(!clip.visible([0., -0.2, -2.], [0.1, -0.1, -1.9]));
}

#[test]
fn oblique_orthographic_slice_clips_both_depth_limits_and_empty_corners() {
    let camera = CameraPose {
        eye: [0.; 3],
        look_at: [0., 0., -1.],
        near: 1.,
        far: 5.,
        ..Default::default()
    };
    let vp = camera.viewport_projection(1., Some(2.)).view_projection();
    let plane = Vec4::new(-3., 0., 1., 3.);
    let (lo, hi) = footprint(plane, vp, [-1., -0.5, -6.], [1., 0.5, 0.]).unwrap();
    assert!(lo.abs_diff_eq(Vec2::new(1. / 6., 0.25), 1e-5));
    assert!(hi.abs_diff_eq(Vec2::new(5. / 6., 0.75), 1e-5));
    for z in [-5.1, -0.9, 1.] {
        assert!(footprint(Vec4::new(0., 0., 1., -z), vp, [-1., -1., z], [1., 1., z]).is_none());
    }
    // The projected AABB crosses both screen axes, but the actual section
    // requires x + y >= 2.25 and misses even the upper-right corner.
    let corner = Vec4::new(1., 1., 1., -3.15);
    assert!(footprint(corner, Mat4::IDENTITY, [-2., -2., 0.2], [2., 2., 0.9]).is_none());
}

#[test]
fn panning_keeps_resolution_pixel_grid_and_rough_filter_support() {
    for pixels in [
        Vec2::new(1600., 900.),
        Vec2::new(900., 1600.),
        Vec2::new(3440., 1440.),
    ] {
        let extent = Vec2::new(0.13, 0.07);
        let (_, expected) = mirror_viewport(pixels, Vec2::ZERO, extent);
        for step in 0..=512 {
            let min = (Vec2::ONE - extent) * (step as f32 / 512.);
            let max = min + extent;
            let (tr, size) = mirror_viewport(pixels, min, max);
            assert_eq!(size, expected);
            let dims = Vec2::new(size[0] as f32, size[1] as f32);
            let scale = Vec2::new(tr.x, tr.y);
            let shift = Vec2::new(tr.z, tr.w);
            assert!((dims * scale).abs_diff_eq(pixels, 0.001));
            let quad = shift * dims * 0.5;
            assert!(quad.abs_diff_eq(quad.round(), 0.001));
            let room = (min * scale + shift).min(Vec2::ONE - (max * scale + shift));
            assert!(room.cmpge(Vec2::splat(0.06)).all());
            assert!(((room - scale * 0.117) * dims).cmpge(Vec2::ONE).all());
        }
    }
    // A few pixels of camera motion fit within this capture's spare margin.
    // Preserve the texel seed of the roughness filter across the entire pan.
    let pixels = Vec2::new(1600., 900.);
    let min = Vec2::new(0.25, 0.);
    let max = Vec2::new(0.75, 0.33);
    let fixed = mirror_viewport(pixels, min, max);
    for dx in -8..=8 {
        let shift = Vec2::X * dx as f32 / pixels.x;
        assert_eq!(fixed, mirror_viewport(pixels, min + shift, max + shift));
    }
}

#[test]
fn panning_at_an_exact_size_boundary_tolerates_projection_roundoff() {
    let pixels = Vec2::new(1600., 900.);
    // The 578px receiver plus two 126px guards and 2px of alignment is
    // exactly 13 buckets. Project the edges independently as footprint does.
    let half_ndc = 578. / pixels.y;
    for step in 0..=2048 {
        let center = (step as f32 / 1024. - 1.) * (1. - half_ndc);
        let lo = Vec2::new(0.25, (center - half_ndc) * 0.5 + 0.5);
        let hi = Vec2::new(0.75, (center + half_ndc) * 0.5 + 0.5);
        let (_, size) = mirror_viewport(pixels, lo, hi);
        assert_eq!(size[1], 832, "step {step}");
    }
    // Genuine growth still crosses the bucket boundary.
    let hi = Vec2::new(0.75, 578.25 / pixels.y);
    assert_eq!(mirror_viewport(pixels, Vec2::ZERO, hi).1[1], 896);
}

#[test]
fn capped_mirrors_keep_at_least_the_original_sample_density() {
    for pixels in [
        Vec2::new(1024., 1024.),
        Vec2::new(1920., 1080.),
        Vec2::new(853., 479.),
    ] {
        for i in 0..=20 {
            let lo = Vec2::new(i as f32 * 0.01, 0.);
            let hi = Vec2::new(1., 1. - i as f32 * 0.01);
            let guard = Vec2::splat(pixels.y * 0.14);
            let old_span = (((hi * pixels + guard) / 64.).ceil()
                - ((lo * pixels - guard) / 64.).floor())
                * 64.;
            let (tr, size) = mirror_viewport(pixels, lo, hi);
            let dims = Vec2::new(size[0] as f32, size[1] as f32);
            assert!(dims.cmple(pixels).all());
            let density = dims * Vec2::new(tr.x, tr.y) / pixels;
            assert!(
                (density + Vec2::splat(1e-6))
                    .cmpge(pixels.min(old_span) / old_span)
                    .all()
            );
        }
    }
}

fn mirrors() -> PbrPass {
    let assets = AssetStore::default();
    let mirror = |key, x, z, facing| PbrDrawItem {
        source: Default::default(),
        object_key: key,
        model: Mat4::from_translation(Vec3::new(x, 0., z)),
        normal_to_world: Mat4::IDENTITY,
        mesh: assets.mesh_handle(builtin_uids::cube_mesh()),
        materials: Vec::new(),
        reflection_plane: Some([0., 0., facing, -0.5]),
        skin: None,
        skin_mode: Default::default(),
        morph: None,
        cast_shadow: false,
        receive_shadow: false,
        lightmap: None,
        render_layer_mask: 1,
        custom_data: Default::default(),
        world_center: [x, 0., z],
        world_extent: [0.5; 3],
        bounds_valid: true,
    };
    PbrPass {
        source_scale: 1.,
        ranges: None,
        camera: CameraPose {
            eye: [0., 0., 5.],
            look_at: [0.; 3],
            ..Default::default()
        },
        objects: std::sync::Arc::from([
            mirror(1, -1., 0., 1.),
            mirror(2, 1., 0., 1.),
            mirror(3, 0., -1., 1.),
            mirror(4, 0., 0., -1.),
            mirror(5, 0., 4.5, 1.),
        ]),
        assets,
        view_layers: Default::default(),
        orthographic_height: None,
        post_process: Default::default(),
        custom_post_passes: Vec::new(),
        view_key: 1,
        dt: 0.,
        target: RenderTarget {
            id: TargetId(1),
            width: 1600,
            height: 800,
            kind: TargetKind::Texture,
        },
        clear: [0.; 4],
        exposure: 1.,
        shadow_map_size: 256,
        environment: Default::default(),
        global_params: Default::default(),
        baked_light_occlusion: Default::default(),
        lights: Vec::new(),
    }
}

#[test]
fn only_visible_front_facing_coplanar_receivers_share_a_stable_capture() {
    let mut pass = mirrors();
    let size = [1600, 800];
    for height in [None, Some(4.)] {
        pass.orthographic_height = height;
        pass.post_process.taa = true;
        let vp = pass
            .camera
            .viewport_projection(2., height)
            .view_projection();
        let jittered = Mat4::from_translation(Vec3::new(0.0003, -0.001, 0.)) * vp;
        let mut caps = prepare_captures(&pass, jittered, size, &[], Some(&[0, 1, 2, 3, 4]));
        assert_eq!(caps.views.len(), 2);
        assert_eq!(caps.surfaces, HashMap::from([(1, 0), (2, 0), (3, 1)]));
        let one = prepare_captures(&pass, vp, size, &[], Some(&[0]));
        assert!(one.views[0].resolution[0] < caps.views[0].resolution[0]);
        pass.post_process.ao = !pass.post_process.ao;
        pass.post_process.taa = false;
        let stable = prepare_captures(&pass, vp, size, &[], None);
        for (a, b) in caps.views.iter().zip(&stable.views) {
            assert_eq!(a.transform, b.transform);
            assert_eq!(a.view_proj, b.view_proj);
            assert_eq!(a.resolution, b.resolution);
        }
        let descs = stage2_cull_descs(&caps, pass.camera.near, pass.camera.far);
        assert_eq!(descs.len(), 2);
        assign_stage2_cull_ids(&mut caps, &[CullViewId(5), CullViewId(6)]);
        assert_eq!(caps.views[1].cull_view_id, Some(CullViewId(6)));
        assert!(caps.views[1].diverging().is_none());
    }
}
