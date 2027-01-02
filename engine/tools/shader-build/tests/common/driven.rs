use falx_runtime::{
    fileloader::{
        cooked::{LightData, LightKind},
        uid::{AssetUid, builtin_uids},
    },
    foundation::{
        CameraPose, TargetId,
        math::{Mat4, Vec3},
        tasks::block_on,
    },
    render::{
        Frame, RenderTarget, TargetKind,
        driven::SubmissionMode,
        pbr::{LightingPath, PbrDrawItem, PbrLight, PbrPass, PbrRenderer, PbrShaders},
    },
    rhi::gpu::Device,
    scene::{AssetStore, assets::fallback_cube_mesh},
    wgpu_backend::WgpuDevice,
};
use std::sync::Arc;

fn fixture() -> Frame {
    let assets = AssetStore::default();
    let mesh = assets.upsert_mesh(
        AssetUid::deterministic("driven", "cube"),
        Arc::new(fallback_cube_mesh()),
    );
    let objects = [-0.75, 0.75, 500.]
        .into_iter()
        .enumerate()
        .map(|(i, x)| PbrDrawItem {
            source: Default::default(),
            skin: None,
            skin_mode: Default::default(),
            morph: None,
            object_key: i as u64 + 1,
            model: Mat4::from_translation(Vec3::X * x),
            normal_to_world: Mat4::IDENTITY,
            mesh,
            materials: vec![Some(
                assets.material_handle(builtin_uids::default_material()),
            )],
            cast_shadow: true,
            receive_shadow: true,
            lightmap: None,
            reflection_plane: None,
            render_layer_mask: 1,
            world_center: [x, 0., 0.],
            world_extent: [0.5; 3],
            bounds_valid: true,
            custom_data: [[0.; 4]; 2],
        })
        .collect::<Vec<_>>();
    let pass = PbrPass {
        source_scale: 1.,
        ranges: None,
        view_layers: Default::default(),
        post_process: Default::default(),
        view_key: 1,
        dt: 1. / 60.,
        target: RenderTarget {
            id: TargetId(1),
            kind: TargetKind::Texture,
            width: 160,
            height: 90,
        },
        clear: [0., 0., 0., 1.],
        camera: CameraPose {
            eye: [0., 0., 3.],
            look_at: [0.; 3],
            ..Default::default()
        },
        orthographic_height: Some(2.),
        exposure: 1.,
        shadow_map_size: 256,
        environment: Default::default(),
        global_params: Default::default(),
        custom_post_passes: Vec::new(),
        baked_light_occlusion: Default::default(),
        lights: vec![PbrLight {
            model: Mat4::IDENTITY,
            data: LightData {
                kind: LightKind::Directional,
                intensity: 2.,
                cast_shadow: true,
                ..Default::default()
            },
        }],
        objects: objects.into(),
        assets,
    };
    Frame {
        pbr_passes: vec![pass],
        ..Default::default()
    }
}

pub fn verify(target: &str, mut device: WgpuDevice, shaders: PbrShaders<'_>) {
    use SubmissionMode::*;
    println!(
        "adapter={} limits={:?}",
        device.adapter_name(),
        device.indirect_limits()
    );
    for path in [LightingPath::Forward, LightingPath::Deferred] {
        let mut reference = None;
        for mode in [Legacy, Cpu, Gpu] {
            let mut frame = fixture();
            let mut renderer = PbrRenderer::default();
            renderer.set_lighting_path(path);
            renderer.set_submission_mode(mode);
            for visible in [true, false] {
                frame.number += 1;
                if !visible {
                    for obj in Arc::make_mut(&mut frame.pbr_passes[0].objects) {
                        obj.model = Mat4::from_translation(Vec3::X * 500.);
                        obj.world_center[0] = 500.;
                    }
                }
                assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
                let report = block_on(renderer.submission_report(&device)).unwrap();
                let counts = report.main_shading(1);
                let image =
                    block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
                device.check().unwrap();
                println!("{target:?} {path:?} visible={visible} main={counts:?} {report:?}");
                assert_eq!(report.actual, mode);
                assert_eq!(counts.triangles, if visible { 24 } else { 0 });
                if mode == Gpu {
                    assert!(report.passes.iter().any(|p| {
                        p.arguments
                            .iter()
                            .any(|a| a[0] == 36 && a[1] == if visible { 2 } else { 0 })
                    }));
                }
                if visible {
                    let expected = reference.get_or_insert_with(|| image.clone());
                    assert!(
                        image
                            .iter()
                            .zip(expected.iter())
                            .all(|(a, b)| a.abs_diff(*b) <= 1)
                    );
                } else {
                    assert_ne!(
                        Some(&image),
                        reference.as_ref(),
                        "geometry must change the output"
                    );
                }
            }
        }
    }
    {
        use falx_runtime::fileloader::{
            hybrid::{ClusterNode, HybridGeometry},
            material_v2::{ParamValue, ResolvedMaterialV2},
        };
        use falx_runtime::render::driven::clusters::ClusterOptions;
        let mut frame = fixture();
        let view = &mut frame.pbr_passes[0];
        let mut mesh = fallback_cube_mesh();
        mesh.hybrid = Some(Arc::new(HybridGeometry {
            original: vec![],
            nodes: vec![
                ClusterNode {
                    min: [-0.5; 3],
                    max: [0.5; 3],
                    section: 0,
                    first_index: 0,
                    index_count: 0,
                    escape: 3,
                },
                ClusterNode {
                    min: [-0.5; 3],
                    max: [0.5; 3],
                    section: 0,
                    first_index: 0,
                    index_count: 18,
                    escape: 2,
                },
                ClusterNode {
                    min: [-0.5; 3],
                    max: [0.5; 3],
                    section: 0,
                    first_index: 18,
                    index_count: 18,
                    escape: 3,
                },
            ],
        }));
        let a = view.assets.upsert_mesh(
            AssetUid::deterministic("cluster", "left"),
            Arc::new(mesh.clone()),
        );
        for v in &mut mesh.vertices {
            v.position[1] *= 0.5;
        }
        let b = view
            .assets
            .upsert_mesh(AssetUid::deterministic("cluster", "right"), Arc::new(mesh));
        let mut mat = ResolvedMaterialV2::default_standard_lit();
        mat.params
            .insert("base_color".into(), ParamValue::Vec4([0.1, 0.8, 0.2, 1.]));
        let green = view
            .assets
            .upsert_material(AssetUid::deterministic("cluster", "green"), Arc::new(mat));
        for (i, o) in Arc::make_mut(&mut view.objects).iter_mut().enumerate() {
            o.mesh = [a, b, a][i];
            let x = [-1.1, 0., 1.1][i];
            o.model = Mat4::from_translation(Vec3::X * x);
            o.world_center = [x, 0., 0.];
            o.source.cell = Some(i as u32);
            if i == 1 {
                o.materials[0] = Some(green);
            }
        }
        for path in [LightingPath::Forward, LightingPath::Deferred] {
            let mut reference = None;
            for (enabled, bypass_bvh, index_limit, reference_limit) in [
                (false, false, None, None),
                (true, false, None, None),
                (true, true, None, None),
                (true, false, Some(72), None),
                (true, false, None, Some(72)),
                (true, false, Some(0), None),
            ] {
                let mut renderer = PbrRenderer::default();
                renderer.set_lighting_path(path);
                renderer.set_submission_mode(Gpu);
                renderer.set_cluster_options(ClusterOptions {
                    enabled,
                    bypass_bvh,
                    index_limit,
                    reference_limit,
                });
                frame.number += 1;
                assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
                let report = block_on(renderer.submission_report(&device)).unwrap();
                let image =
                    block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
                device.check().unwrap();
                let counts = report.main_shading(1);
                println!(
                    "{target:?} {path:?} cluster={enabled} capacity={index_limit:?}/{reference_limit:?} report={report:?}"
                );
                assert_eq!(counts.triangles, 36);
                let expected = reference.get_or_insert_with(|| image.clone());
                assert!(
                    image
                        .iter()
                        .zip(expected.iter())
                        .all(|(a, b)| a.abs_diff(*b) <= 1)
                );
                if enabled {
                    let limit = index_limit.or(reference_limit).unwrap_or(108);
                    assert!(
                        report.passes.iter().any(|p| p.cluster_batches == 1
                            && p.tested_leaves == 6
                            && p.direct_items == 0
                            && p.arguments[0][0] == limit),
                        "{report:?}"
                    );
                    assert_eq!(report.capacity_fallbacks > 0, limit < 108);
                    if limit == 108 {
                        assert_eq!(counts.nonempty, 1);
                    }
                }
            }
        }
        for path in [LightingPath::TiledForward, LightingPath::Deferred] {
            for cluster in [false, true] {
                let mut reference = Vec::new();
                for hiz in [false, true] {
                    let mut renderer = PbrRenderer::default();
                    renderer.set_lighting_path(path);
                    renderer.set_submission_mode(Gpu);
                    renderer.set_cluster_options(ClusterOptions {
                        enabled: cluster,
                        ..Default::default()
                    });
                    renderer.set_hiz(hiz);
                    for step in 0..4 {
                        frame.number += 1;
                        let v = &mut frame.pbr_passes[0];
                        v.target.width = if step == 3 { 161 } else { 159 };
                        v.target.height = 91;
                        for (i, o) in Arc::make_mut(&mut v.objects).iter_mut().enumerate() {
                            let scale = [1.7, 0.25, 1.][i];
                            let center = [
                                Vec3::X * if step < 2 { 0. } else { 500. },
                                Vec3::Z * (-2.),
                                Vec3::X * 500.,
                            ][i];
                            o.model = Mat4::from_translation(center)
                                * Mat4::from_scale(Vec3::splat(scale));
                            o.world_center = center.to_array();
                            o.world_extent = [scale * 0.5; 3];
                        }
                        assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
                        let report = block_on(renderer.submission_report(&device)).unwrap();
                        let image =
                            block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap()))
                                .unwrap();
                        device.check().unwrap();
                        if !hiz {
                            reference.push(image);
                            continue;
                        }
                        let count = report.main_shading(1);
                        let extra: u64 = report
                            .passes
                            .iter()
                            .filter(|p| p.supplementary)
                            .map(|p| p.indirect.triangles)
                            .sum();
                        println!(
                            "{target:?} {path:?} HiZ cluster={cluster} step={step} main={count:?} supplement={extra}"
                        );
                        assert_eq!(
                            count.triangles,
                            if step == 0 { 24 } else { 12 },
                            "{report:?}"
                        );
                        assert_eq!(extra, if step == 2 { 12 } else { 0 }, "{report:?}");
                        if step == 3 {
                            assert!(report.passes.iter().all(|p| !p.supplementary));
                        }
                        assert!(
                            image
                                .iter()
                                .zip(reference[step].iter())
                                .all(|(a, b)| a.abs_diff(*b) <= 1)
                        );
                    }
                }
            }
        }
    }
    // Static inputs must survive a full frame-slot rotation. The output
    // counters are reset from a retained template, including after culling.
    let mut renderer = PbrRenderer::default();
    renderer.set_submission_mode(Gpu);
    let mut frame = fixture();
    frame.pbr_passes[0].lights.clear();
    for i in 1..=10 {
        frame.number = i;
        if i == 9 {
            let item = &mut Arc::make_mut(&mut frame.pbr_passes[0].objects)[0];
            item.world_center[0] = 500.;
            item.model = Mat4::from_translation(Vec3::X * 500.);
        }
        assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
        let report = block_on(renderer.submission_report(&device)).unwrap();
        if i == 8 {
            assert_eq!(report.uploaded_bytes, 0);
        }
        if i >= 9 {
            assert_eq!(report.main_shading(1).triangles, 12);
        } else {
            assert_eq!(report.main_shading(1).triangles, 24);
        }
    }
    let mut renderer = PbrRenderer::default();
    let mut frame = fixture();
    for (mode, d, two, third, history) in [
        (Gpu, 35., 1, 0, true),
        (Gpu, 60., 1, 0, true),
        (Gpu, 60., 1, 2, false),
        (Gpu, 60., 1, 2, true),
        (Gpu, 100., 1, 2, true),
        (Cpu, 105., 1, 2, true),
        (Gpu, 105., 1, 2, true),
        (Gpu, 110., 1, 2, true),
        (Gpu, 111., 2, 2, true),
        (Cpu, 105., 2, 2, true),
        (Gpu, 105., 2, 2, true),
        (Gpu, 100., 1, 2, true),
    ] {
        use falx_runtime::render::driven::lod::{DrawTier, Payload};
        frame.number += 1;
        for (i, o) in Arc::make_mut(&mut frame.pbr_passes[0].objects)
            .iter_mut()
            .enumerate()
        {
            o.source.model = 20;
            o.source.cell = Some(i as u32);
            o.source.center = Some(Vec3::Z * (3. - d));
            let levels: &[u8] = match i {
                0 => &[2],
                1 => &[1, 2],
                _ if history => &[0, 1, 2],
                _ => &[0, 2],
            };
            o.source.payload = Some(Arc::new(Payload {
                revision: 1,
                entry: 2,
                max_range: 210.,
                distance_scale: 1.,
                tiers: levels
                    .iter()
                    .map(|&level| {
                        let r = [40f32, 100., 200.][level as usize];
                        DrawTier {
                            level,
                            enter_sq: r * r,
                            exit_sq: (r * 1.1).powi(2),
                            geometry: o.mesh.uid,
                            materials: Arc::from([Some(builtin_uids::default_material())]),
                            ready: i != 2 || level != 1,
                        }
                    })
                    .collect(),
            }));
        }
        block_on(renderer.switch_submission_mode(&device, mode)).unwrap();
        assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
        let report = block_on(renderer.submission_report(&device)).unwrap();
        let chosen = report
            .selections
            .iter()
            .map(|(_, l)| *l)
            .collect::<Vec<_>>();
        println!("{target:?} {mode:?} distance={d} selected={chosen:?}");
        assert_eq!(chosen, [Some(2), Some(two), Some(third)]);
        assert_eq!(report.main_shading(1).triangles, 24, "{report:?}");
        if mode == Gpu {
            assert!(
                report
                    .passes
                    .iter()
                    .any(|p| p.arguments.contains(&[36, 2, 0, 0, 0])),
                "{report:?}"
            );
        }
        device.check().unwrap();
    }
    // The only survivor is beyond the old u16 boundary. A wrapped object
    // reference addresses an off-camera transform and fails the color check.
    let mut frame = fixture();
    let pass = &mut frame.pbr_passes[0];
    let mut off = pass.objects[2].clone();
    off.cast_shadow = false;
    let mut items = vec![off; 65537];
    items[65536] = pass.objects[0].clone();
    for (i, item) in items.iter_mut().enumerate() {
        item.object_key = 1 + i as u64;
        item.cast_shadow = false;
    }
    pass.objects = items.into();
    let mut reference = None;
    for mode in [Cpu, Gpu] {
        let mut renderer = PbrRenderer::default();
        renderer.set_submission_mode(mode);
        renderer.set_lighting_path(LightingPath::Forward);
        frame.number += 1;
        assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
        let report = block_on(renderer.submission_report(&device)).unwrap();
        let main = report.main_shading(1);
        assert_eq!(main.triangles, 12);
        if mode == Gpu {
            assert!(
                report
                    .passes
                    .iter()
                    .any(|p| p.arguments.contains(&[36, 1, 0, 0, 0]))
            );
        }
        let image = block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
        assert_eq!(reference.get_or_insert_with(|| image.clone()), &image);
        println!("{target:?} {mode:?} candidates=65537 last visible {main:?}");
    }
}
