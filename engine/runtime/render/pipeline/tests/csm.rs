use super::*;
use crate::foundation::math::Vec3;
use crate::rhi::gpu::{Device, RenderCommand as Cmd};

fn cascade_library() -> ShaderLibraryV2 {
    add_cascades(shadow_clear_library())
}

fn add_cascades(mut lib: ShaderLibraryV2) -> ShaderLibraryV2 {
    for v in lib.shaders.iter_mut().flat_map(|s| &mut s.variants) {
        if v.bindings.iter().any(|b| b.name == "shadow_map") {
            v.bindings.push(Binding {
                group: 0,
                binding: 23,
                name: "sun_cascades".into(),
                kind: BindingKind::Uniform,
                stages: vec![Stage::Fragment],
                fields: Vec::new(),
                minimum_size: Some(448),
            });
        }
    }
    lib
}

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
    let lib = cascade_library();
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_sun_cascades(4, 140., 0.15).unwrap();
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
    let lib = cascade_library();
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
        renderer.set_sun_cascades(count, 100., 0.1).unwrap();
        frame.number += 1;
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        device.validate_last_submission_bind_groups().unwrap();
        assert_eq!(renderer.atlases[&view].size(), [512, height]);
        assert_eq!(renderer.active_sun_cascades(view), count);
        let commands = device.last_submission_commands();
        assert_eq!(
            !find_pass_commands(&commands, "ShadowMap").is_empty(),
            redraw,
            "count {count}"
        );
    }
}

#[test]
fn csm_reflection_reload_falls_back_for_legacy_and_partial_libraries() {
    let modern = cascade_library();
    let old = shadow_clear_library();
    let mut partial = modern.clone();
    let clip = partial
        .shaders
        .iter_mut()
        .flat_map(|s| &mut s.variants)
        .find(|v| {
            v.pass == "forward"
                && v.values.get("USE_PLANAR_CLIP") == Some(&VariantValue::Bool(true))
        })
        .unwrap();
    clip.bindings.retain(|b| b.binding != 23);
    let mut device = FakeDevice::default_wgpu_like();
    device.capture_uploads = Some(Default::default());
    let mut renderer = PbrRenderer::default();
    let mut frame = mixed_view();
    let view = frame.pbr_passes[0].view_key;
    assert!(renderer.set_sun_cascades(3, 10., 0.1).is_err());
    assert!(renderer.set_sun_cascades(2, f32::INFINITY, 0.1).is_err());
    assert!(renderer.set_sun_cascades(4, 10., f32::NAN).is_err());
    renderer.set_sun_cascades(4, 140., 0.15).unwrap();
    for (lib, levels) in [
        (&old, 1),
        (&modern, 4),
        (&partial, 1),
        (&old, 1),
        (&modern, 4),
    ] {
        frame.number += 1;
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(lib), &frame)
                .unwrap()
        );
        device.validate_last_submission_bind_groups().unwrap();
        assert_eq!(renderer.active_sun_cascades(view), levels);
        let commands = device.last_submission_commands();
        assert!(!find_pass_commands(&commands, "ShadowMap").is_empty());
        let uploads = device.capture_uploads.as_ref().unwrap().borrow();
        if frame.number == 1 {
            assert!(!uploads.iter().any(|b| b.len() == 448));
        } else if frame.number == 2 {
            let data = uploads.iter().find(|b| b.len() == 448).unwrap();
            let f = |n: usize| f32::from_ne_bytes(data[n * 4..n * 4 + 4].try_into().unwrap());
            assert_eq!([f(3), f(6), f(11)], [4., -1., 140.]);
            assert!(f(8) > f(12) && f(15) < 140.);
            assert_eq!([f(92), f(93), f(94)], [0., 1108., 256.]);
            assert!(f(109) > 320. && f(97) < 50.);
            assert!((f(109) * f(110) - 59.5).abs() < 0.0001);
        }
    }
    frame.pbr_passes[0].lights.clear();
    frame.number += 1;
    assert!(
        renderer
            .draw(&mut device, PbrShaders::web(&modern), &frame)
            .unwrap()
    );
    assert_eq!(renderer.active_sun_cascades(view), 0);
    assert_eq!(renderer.atlases[&view].size(), [1, 1]);
}

#[test]
fn csm_deferred_only_package_uses_present_receivers_and_checks_active_fog() {
    let mut stripped = add_cascades(post_stack::deferred_library());
    for shader in &mut stripped.shaders {
        shader.variants.retain(|v| v.pass != "forward");
    }
    let post = stripped
        .shaders
        .iter_mut()
        .find(|s| s.name == "PostMock")
        .unwrap();
    for role in ["post_scatter", "post_fog", "post_dust"] {
        let mut v = post.variants[0].clone();
        v.pass = role.into();
        v.role = role.into();
        v.variant_key_hash = compute_variant_key_hash(role, &BTreeMap::new(), None);
        post.variants.push(v);
    }
    let mut modern_fog = stripped.clone();
    let marker = modern_fog
        .shaders
        .iter()
        .flat_map(|s| &s.variants)
        .flat_map(|v| &v.bindings)
        .find(|b| b.name == "sun_cascades")
        .unwrap()
        .clone();
    modern_fog
        .shaders
        .iter_mut()
        .flat_map(|s| &mut s.variants)
        .find(|v| v.role == "post_scatter")
        .unwrap()
        .bindings
        .push(marker);
    let mut old_tiled = modern_fog.clone();
    for v in old_tiled.shaders.iter_mut().flat_map(|s| &mut s.variants) {
        if v.role == "tiled_lighting" {
            v.bindings.retain(|b| b.name != "sun_cascades");
        }
    }
    let mut renderer = PbrRenderer::default();
    renderer.set_sun_cascades(4, 120., 0.2).unwrap();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut pass = make_test_pass(1, 20, false, false);
    pass.lights = shadow_test_pass().lights;
    let mut frame = Frame {
        pbr_passes: vec![pass],
        ..Default::default()
    };
    for (lib, fog, dust, count) in [
        (&stripped, false, 0., 4),
        (&stripped, true, 0., 1),
        (&modern_fog, true, 0., 4),
        (&modern_fog, true, 1., 1),
        (&old_tiled, false, 0., 1),
    ] {
        frame.number += 1;
        let post = &mut frame.pbr_passes[0].post_process;
        post.fog = fog;
        post.dust_intensity = dust;
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(lib), &frame)
                .unwrap()
        );
        dev.validate_last_submission_bind_groups().unwrap();
        assert_eq!(renderer.active_sun_cascades(20), count);
        assert!(!find_pass_commands(&dev.last_submission_commands(), "TiledLighting").is_empty());
    }
}
