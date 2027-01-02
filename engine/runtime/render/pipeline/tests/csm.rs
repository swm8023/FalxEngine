use super::*;
use crate::foundation::math::Vec3;
use crate::rhi::gpu::{Device, RenderCommand as Cmd};

fn mixed_view() -> Frame {
    let mut pass = shadow_test_pass();
    pass.camera = CameraPose {
        eye: [0.; 3],
        look_at: [0., 0., -1.],
        // Keep the near mask out of the last enclosing sphere. Moving the
        // only far caster away must issue a page clear with no redraw.
        fov_y: 0.6,
        ..Default::default()
    };
    pass.shadow_map_size = 512;
    // Light rays point straight down. The high caster is behind the primary
    // frustum planes but projects onto the wall at 100 m camera depth.
    pass.lights[0].model = Mat4::from_cols(
        Vec3::X.extend(0.),
        Vec3::NEG_Z.extend(0.),
        Vec3::Y.extend(0.),
        Vec3::ZERO.extend(1.),
    );
    mutate_objects(&mut pass, |objects| {
        for (obj, center) in objects.iter_mut().zip([[0., 320., -100.], [0., 2.5, -3.]]) {
            obj.world_center = center;
            obj.model = Mat4::from_translation(center.into());
        }
    });
    Frame {
        pbr_passes: vec![pass],
        ..Default::default()
    }
}

#[test]
fn csm_shadow_graph_culls_per_page_and_preserves_local_depth() {
    let lib = shadow_clear_library();
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.sun_cascades = shadow::CascadeSettings {
        count: 4,
        distance: 140.,
        overlap: 0.15,
        ..Default::default()
    };
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut frame = mixed_view();
    let near = [0, 0, 512, 512];
    let local = [340, 682, 170, 170];
    let distant = [0, 1108, 256, 256];
    let mut key = None;
    for (step, (x, load)) in [(0., 2), (0., 0), (3., 1), (600., 1), (600., 0)]
        .into_iter()
        .enumerate()
    {
        let pass = &mut frame.pbr_passes[0];
        frame.number += 1;
        let view = pass.view_key;
        mutate_objects(pass, |objects| {
            objects[0].world_center[0] = x;
            objects[0].model.w_axis.x = x;
        });
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        device.validate_last_submission_bind_groups().unwrap();
        let atlas = &renderer.atlases[&view];
        assert_eq!(atlas.size(), [512, 1364]);
        let texture = atlas.persistent.texture.resource_key();
        assert_eq!(*key.get_or_insert(texture), texture);
        let graph = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let raster = graph
            .passes
            .iter()
            .find(|p| p.name == "ShadowMap" && !p.is_culled);
        let depth = raster.and_then(|p| {
            graph.accesses.iter().find(|a| {
                a.pass_id == p.id
                    && a.is_attachment
                    && graph.resources[a.resource_id as usize].name == "ShadowAtlas"
            })
        });
        assert_eq!(depth.map_or(0, |a| a.load_op), load, "step {step}");

        let commands = device.last_submission_commands();
        let mut viewport = [0; 4];
        let mut clears = Vec::new();
        let mut draws = Vec::new();
        for cmd in find_pass_commands(&commands, "ShadowMap") {
            match cmd {
                Cmd::Viewport(rect) => viewport = *rect,
                Cmd::Draw(..) => clears.push(viewport),
                Cmd::DrawIndexed(..) => draws.push(viewport),
                _ => {}
            }
        }
        if step == 0 {
            assert!(draws.contains(&near) && draws.contains(&local));
            assert!(
                draws.contains(&distant),
                "off-camera caster was lost: {draws:?}"
            );
        } else if step == 2 {
            assert_eq!(draws, [distant]);
        } else {
            assert!(draws.is_empty());
        }
        if load == 1 {
            assert_eq!(clears, [distant]);
        } else {
            assert!(clears.is_empty());
        }
    }
}

#[test]
fn csm_shadow_graph_clamps_to_device_limit_and_returns_to_single_level() {
    let lib = shadow_clear_library();
    let mut caps = FakeDevice::default_wgpu_like().capabilities();
    caps.max_texture_size_2d = 980;
    let mut device = FakeDevice::new(caps);
    let mut renderer = PbrRenderer::default();
    let mut frame = mixed_view();
    let view = frame.pbr_passes[0].view_key;
    assert_eq!(renderer.sun_cascades.count, 1);
    for (count, height, redraw) in [
        (1, 852, true),
        (1, 852, false),
        (4, 980, true),
        (2, 980, true),
        (2, 980, false),
        (1, 852, true),
    ] {
        renderer.sun_cascades.count = count;
        frame.number += 1;
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        device.validate_last_submission_bind_groups().unwrap();
        assert_eq!(renderer.atlases[&view].size(), [512, height]);
        let commands = device.last_submission_commands();
        assert_eq!(
            !find_pass_commands(&commands, "ShadowMap").is_empty(),
            redraw,
            "count {count}"
        );
    }
}
