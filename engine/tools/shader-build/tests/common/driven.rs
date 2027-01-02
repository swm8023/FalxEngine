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

// Keep timestamp queries entirely outside throughput samples. The Android
// probe can also be built without the optional profiler.
macro_rules! sample_gpu {
    ($device:expr, $shaders:expr, $frame:expr, $renderer:expr, $label:expr) => {
        sample_gpu!($device, $shaders, $frame, $renderer, $label, |_| {});
    };
    ($device:expr, $shaders:expr, $frame:expr, $renderer:expr, $label:expr, $tick:expr) => {{
        #[cfg(windows)]
        crate::timing::profile($device, $shaders, $frame, $renderer, $label, $tick);
        #[cfg(target_os = "android")]
        {
            #[cfg(feature = "profiler")]
            crate::timing::profile($device, $shaders, $frame, $renderer, $label, $tick);
        }
    }};
}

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

fn verify_streamed_members(device: &mut WgpuDevice, shaders: PbrShaders<'_>, target: &str) {
    use falx_runtime::{
        ecs::Tick,
        fileloader::{
            hybrid::{ClusterNode, HybridGeometry},
            uid::ResourceKind,
            world_format::CellId,
        },
        foundation::WorldId,
        render::{
            driven::clusters::ClusterOptions,
            sync::{RenderScene, extract_world_delta},
        },
        residency::{AssetLifecycleManager, GpuResidencyEvent},
        scene::{
            CellMembership, InstancedMeshRenderer as Instances, MeshRenderer, Pose,
            StreamingSource, World, WorldTransform,
            components::{LodLevelSpec, LodSpec, MeshDefinition, MeshRendererSpec},
            hierarchy::propagate_transforms,
            step_lod_residency_and_cut,
            streaming::install_source_model,
        },
    };
    let mut frame = fixture();
    let store = frame.pbr_passes[0].assets.clone();
    let mut mesh = fallback_cube_mesh();
    mesh.submeshes[0].slot_id = "base".into();
    mesh.submeshes[0].default_material = Some(builtin_uids::default_material());
    mesh.hybrid = Some(Arc::new(HybridGeometry {
        original: vec![],
        nodes: vec![ClusterNode {
            min: mesh.aabb_min,
            max: mesh.aabb_max,
            section: 0,
            first_index: 0,
            index_count: 36,
            escape: 1,
        }],
    }));
    let ids = ["near", "middle", "entry"].map(|name| AssetUid::deterministic("streamed", name));
    let uid = AssetUid::deterministic("streamed", "model");
    let info = mesh.geometry_info();
    let lod = LodSpec {
        entry_lod: 2,
        levels: [40., 100., 200.]
            .map(|threshold| LodLevelSpec { threshold })
            .to_vec(),
        lod_range: Some(230.),
        ..Default::default()
    };
    let model = MeshDefinition::from_geometries("mixed", 1, uid, &ids, Some(&lod), |_| Some(&info))
        .unwrap();
    let spec = MeshRendererSpec::new(uid);
    let mut world = World::new(WorldId(159));
    let mut scene = RenderScene::new(WorldId(159));
    let mut life = AssetLifecycleManager::default();
    let pose = |x, sign| Pose {
        translation: [x, 0., 0.],
        scale: [sign, 1., 1.],
        ..Default::default()
    };
    let ecs = &mut world.ecs;
    ecs.insert_resource(SubmissionMode::Gpu);
    ecs.spawn((StreamingSource::default(), pose(3., 1.)));
    let left = ecs
        .spawn((
            pose(-0.7, 1.),
            WorldTransform::default(),
            CellMembership(CellId(1)),
        ))
        .id();
    install_source_model(ecs, left, &model, spec.clone(), None).unwrap();
    let handle = ecs.get::<MeshRenderer>(left).unwrap().handle();
    let owner = Instances::spawn(ecs, handle, spec).unwrap();
    ecs.entity_mut(owner).insert(CellMembership(CellId(2)));
    let mut right = Instances::add(ecs, owner, &[(pose(0.7, 1.), true)]).unwrap()[0];
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(LightingPath::Deferred);
    assert!(renderer.set_submission_mode(SubmissionMode::Gpu));
    renderer.set_depth_capture(true);
    renderer.set_cluster_options(ClusterOptions {
        enabled: true,
        ..Default::default()
    });
    let mut positive = None;
    for step in 0..10 {
        if step < 3 {
            let id = ids[[1, 2, 0][step]];
            let mut physical = mesh.clone();
            if id == ids[1] {
                // Distinct silhouette, still inside the authored bounds.
                for v in &mut physical.vertices {
                    v.position[1] *= 0.6;
                }
            }
            let handle = store.upsert_mesh(id, Arc::new(physical));
            life.on_gpu_event(GpuResidencyEvent::Ready {
                uid: id,
                kind: ResourceKind::Mesh,
                version: store.get_mesh(handle).unwrap().0,
                vram_bytes: 1,
            });
        }
        match step {
            3 => Instances::set_transforms(&mut world.ecs, owner, &[(right, pose(0.7, -1.))])
                .unwrap(),
            4 => {
                world
                    .ecs
                    .entity_mut(right)
                    .insert(CellMembership(CellId(3)));
            }
            5 => Instances::set_visible(&mut world.ecs, owner, &[right], false).unwrap(),
            6 => Instances::set_visible(&mut world.ecs, owner, &[right], true).unwrap(),
            7 => Instances::remove(&mut world.ecs, owner, &[right]).unwrap(),
            8 => {
                let stale = right;
                right = Instances::add(&mut world.ecs, owner, &[(pose(0.7, 1.), true)]).unwrap()[0];
                assert_ne!(stale.to_bits(), right.to_bits());
                assert!(Instances::set_visible(&mut world.ecs, owner, &[stale], false).is_err());
            }
            9 => {
                world.ecs.despawn(left);
            }
            _ => {}
        }
        world.ecs.increment_change_tick();
        propagate_transforms(&mut world.ecs, Tick::new(0));
        step_lod_residency_and_cut(&mut world, &store, &mut life);
        scene
            .apply_delta(extract_world_delta(&mut world, &store))
            .unwrap();
        let objects = scene.draw_items_snapshot();
        let count = if matches!(step, 5 | 7 | 9) { 1 } else { 2 };
        assert_eq!(objects.len(), count, "mixed step {step}");
        assert!(
            objects
                .iter()
                .all(|o| o.cast_shadow && o.source.payload.is_some())
        );
        if step == 4 {
            assert_eq!(
                objects
                    .iter()
                    .find(|o| o.object_key == right.to_bits())
                    .unwrap()
                    .source
                    .cell,
                Some(3)
            );
        }
        if step == 0 {
            assert!(objects.iter().all(|o| o.mesh.uid == ids[1]));
        }
        frame.number += 1;
        frame.pbr_passes[0].objects = objects;
        assert!(renderer.draw(device, shaders, &frame).unwrap());
        let report = block_on(renderer.submission_report(device)).unwrap();
        let actual = if step < 2 { 1 } else { 0 };
        assert_eq!(report.selections.len(), count);
        assert!(report.selections.iter().all(|(_, v)| *v == Some(actual)));
        assert_eq!(report.actual, SubmissionMode::Gpu);
        assert_eq!(report.main_shading(1).triangles, 12 * count as u64);
        assert!(report.passes.iter().any(|p| matches!(
            p.view,
            falx_runtime::render::scene_draw::CullViewKind::ShadowTile(_)
        ) && p.indirect.nonempty > 0));
        let pixels = block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
        let (depth, atlas) = block_on(renderer.submitted_depth_samples(device, 1))
            .unwrap()
            .unwrap();
        assert!(!atlas.is_empty() && !depth.is_empty());
        let mut full = frame.clone();
        for o in Arc::make_mut(&mut full.pbr_passes[0].objects) {
            o.mesh = store.mesh_handle(ids[actual as usize]);
            o.source = Default::default();
        }
        let mut oracle = PbrRenderer::default();
        oracle.set_lighting_path(LightingPath::Deferred);
        oracle.set_depth_capture(true);
        assert!(oracle.draw(device, shaders, &full).unwrap());
        let (fresh_depth, fresh_atlas) = block_on(oracle.submitted_depth_samples(device, 1))
            .unwrap()
            .unwrap();
        assert!(
            depth == fresh_depth && atlas == fresh_atlas,
            "mixed step {step} differs from full redraw"
        );
        if step == 2 {
            positive = Some((pixels.clone(), depth.clone(), atlas.clone()));
        }
        if matches!(step, 3 | 4 | 6) {
            let (color, d, s) = positive.as_ref().unwrap();
            assert!(
                color.iter().zip(&pixels).all(|(x, y)| x.abs_diff(*y) <= 1),
                "mirrored color step {step}"
            );
            assert!(d == &depth && s == &atlas, "mirrored coverage step {step}");
            assert!(report.passes.iter().any(|p| p.cluster_batches >= 2));
        }
        println!(
            "DRIVEN_MIXED {target} step={step} members={count} tier={actual} main={:?}",
            report.main_shading(1)
        );
    }
    // Screen-size assets still commit on the CPU. Move only the streaming
    // source, leaving the renderer camera fixed at the original pose.
    let uid = AssetUid::deterministic("streamed", "screen");
    let lod = LodSpec {
        metric: falx_runtime::fileloader::world_format::LodMetric::ScreenSize,
        levels: [0.8, 0.1, 0.0]
            .map(|threshold| LodLevelSpec { threshold })
            .to_vec(),
        ..lod
    };
    let model =
        MeshDefinition::from_geometries("screen", 1, uid, &ids, Some(&lod), |_| Some(&info))
            .unwrap();
    let mut screen_world = World::new(WorldId(160));
    let ecs = &mut screen_world.ecs;
    ecs.insert_resource(SubmissionMode::Gpu);
    let source = ecs.spawn((StreamingSource::default(), pose(1., 1.))).id();
    let object = ecs.spawn((pose(0., 1.), WorldTransform::default())).id();
    install_source_model(ecs, object, &model, MeshRendererSpec::new(uid), None).unwrap();
    let mut screen_scene = RenderScene::new(WorldId(160));
    let mut screen = PbrRenderer::default();
    screen.set_depth_capture(true);
    screen.set_lighting_path(LightingPath::Deferred);
    assert!(screen.set_submission_mode(SubmissionMode::Gpu));
    let mut last = None;
    for (distance, level) in [(1., 0), (8., 1), (80., 2)] {
        screen_world.ecs.increment_change_tick();
        screen_world
            .ecs
            .entity_mut(source)
            .insert(pose(distance, 1.));
        propagate_transforms(&mut screen_world.ecs, Tick::new(0));
        step_lod_residency_and_cut(&mut screen_world, &store, &mut life);
        screen_scene
            .apply_delta(extract_world_delta(&mut screen_world, &store))
            .unwrap();
        let items = screen_scene.draw_items_snapshot();
        assert_eq!(items.len(), 1);
        assert!(items[0].source.payload.is_none());
        assert_eq!(items[0].mesh.uid, ids[level]);
        frame.number += 1;
        frame.pbr_passes[0].objects = items;
        assert!(screen.draw(device, shaders, &frame).unwrap());
        let report = block_on(screen.submission_report(device)).unwrap();
        assert!(report.selections.is_empty());
        assert_eq!(report.actual, SubmissionMode::Gpu);
        assert_eq!(report.main_shading(1).triangles, 12);
        let mut full = PbrRenderer::default();
        full.set_depth_capture(true);
        full.set_lighting_path(LightingPath::Deferred);
        assert!(full.draw(device, shaders, &frame).unwrap());
        let capture = |r: &PbrRenderer| {
            block_on(r.submitted_depth_samples(device, 1))
                .unwrap()
                .unwrap()
        };
        let result = capture(&screen);
        assert!(result == capture(&full), "screen metric atlas {distance}");
        if let Some((d, s)) = last.take() {
            assert!(
                d != result.0 && s != result.1,
                "screen metric silhouette {distance}"
            );
        }
        last = Some(result);
        println!("DRIVEN_SCREEN {target} source={distance} cpu_tier={level}");
    }
}

fn verify_tier_motion(device: &mut WgpuDevice, shaders: PbrShaders<'_>) {
    use falx_runtime::render::{
        DebugViewMode,
        driven::{
            clusters::ClusterOptions,
            lod::{DrawTier, Payload},
        },
    };
    let mut scene = fixture();
    let pass = &mut scene.pbr_passes[0];
    let near = pass.objects[0].mesh.uid;
    let far = pass
        .assets
        .upsert_mesh(
            AssetUid::deterministic("driven", "motion-far"),
            Arc::new({
                let mut far = fallback_cube_mesh();
                for v in &mut far.vertices {
                    v.position[1] *= 0.6;
                }
                far
            }),
        )
        .uid;
    let mut o = pass.objects[0].clone();
    o.source.model = 33;
    o.source.payload = Some(Arc::new(Payload {
        revision: 3,
        entry: 1,
        max_range: 300.,
        distance_scale: 1.,
        tiers: [near, far]
            .into_iter()
            .enumerate()
            .map(|(i, geometry)| DrawTier {
                level: i as u8,
                geometry,
                ready: true,
                materials: Arc::from([Some(builtin_uids::default_material())]),
                enter_sq: if i == 0 { 10000. } else { 40000. },
                exit_sq: if i == 0 { 12100. } else { 48400. },
            })
            .collect(),
    }));
    pass.objects = Arc::from([o]);
    let mut reference = Vec::new();
    for mode in [SubmissionMode::Cpu, SubmissionMode::Gpu] {
        let mut renderer = PbrRenderer::default();
        renderer.set_lighting_path(LightingPath::Deferred);
        renderer.set_cluster_options(ClusterOptions {
            enabled: true,
            ..Default::default()
        });
        assert!(renderer.set_submission_mode(mode));
        renderer.set_debug_view_mode(DebugViewMode::Velocity);
        renderer.set_depth_capture(true);
        let mut frame = scene.clone();
        for (step, (distance, expected)) in [
            (90., 0),
            (105., 0),
            (111., 1),
            (105., 1),
            (100., 0),
            (80., 0),
        ]
        .into_iter()
        .enumerate()
        {
            frame.number += 1;
            let o = &mut Arc::make_mut(&mut frame.pbr_passes[0].objects)[0];
            o.source.center = Some(Vec3::Z * (3. - distance));
            let t = Vec3::X * (-0.5 + step as f32 * 0.15);
            o.model = Mat4::from_translation(t);
            o.world_center = t.to_array();
            assert!(renderer.draw(device, shaders, &frame).unwrap());
            let report = block_on(renderer.submission_report(device)).unwrap();
            assert_eq!(report.actual, mode);
            assert_eq!(report.selections[0].1, Some(expected));
            let image = block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
            let (depth, atlas) = block_on(renderer.submitted_depth_samples(device, 1))
                .unwrap()
                .unwrap();
            if mode == SubmissionMode::Cpu {
                reference.push((image, depth, atlas));
            } else {
                let (v, d, s) = &reference[step];
                assert!(
                    v.iter().zip(&image).all(|(x, y)| x.abs_diff(*y) <= 1),
                    "tier motion step {step}"
                );
                assert!(depth == *d && atlas == *s, "tier depth step {step}");
            }
        }
    }
    assert!(
        reference[1].0 != reference[2].0,
        "valid and reset velocity must be distinguishable"
    );
    println!("DRIVEN_TIER_MOTION 90/105/111/105/100/80 B=C");
}

fn verify_bvh(device: &mut WgpuDevice, shaders: PbrShaders<'_>) -> bool {
    let mut identical = true;
    use falx_runtime::{
        fileloader::hybrid::{ClusterNode, HybridGeometry},
        render::driven::clusters::ClusterOptions,
    };
    let mut frame = fixture();
    let view = &mut frame.pbr_passes[0];
    let mut mesh = fallback_cube_mesh();
    let cube = mesh.clone();
    // Two coplanar cubes with different vertex colors. Source order is
    // the reverse of BVH leaf order; the last two cubes are outside.
    for v in &mut mesh.vertices {
        v.color = [1., 0., 0., 1.];
    }
    for x in [0., 100., 110.] {
        let base = mesh.vertices.len() as u32;
        mesh.vertices
            .extend(cube.vertices.iter().cloned().map(|mut v| {
                v.position[0] += x;
                v.color = [0., 1., 0., 1.];
                v
            }));
        mesh.indices.extend(cube.indices.iter().map(|i| base + *i));
    }
    mesh.aabb_max[0] = 110.5;
    mesh.submeshes[0].index_count = 144;
    mesh.submeshes[0].aabb_max = mesh.aabb_max;
    let node = |lo, hi, first_index, index_count, escape| ClusterNode {
        min: [lo, -0.5, -0.5],
        max: [hi, 0.5, 0.5],
        section: 0,
        first_index,
        index_count,
        escape,
    };
    mesh.hybrid = Some(Arc::new(HybridGeometry {
        original: (12..24).chain(0..12).chain(24..48).collect(),
        nodes: vec![
            node(-0.5, 110.5, 0, 0, 7),
            node(-0.5, 0.5, 0, 0, 4),
            node(-0.5, 0.5, 0, 36, 3),
            node(-0.5, 0.5, 36, 36, 4),
            node(99.5, 110.5, 0, 0, 7),
            node(99.5, 100.5, 72, 36, 6),
            node(109.5, 110.5, 108, 36, 7),
        ],
    }));
    let mut o = view.objects[0].clone();
    o.mesh = view
        .assets
        .upsert_mesh(AssetUid::deterministic("driven", "subtree"), Arc::new(mesh));
    o.model = Mat4::from_translation(Vec3::X * -1.5);
    o.bounds_valid = false;
    view.objects = Arc::from([o]);
    let mut first = None;
    let mut first_depth = None;
    for (enabled, bypass_bvh) in [(false, false), (false, false), (true, true), (true, false)] {
        let mut renderer = PbrRenderer::default();
        renderer.set_debug_view_mode(falx_runtime::render::DebugViewMode::BaseColor);
        renderer.set_depth_capture(true);
        renderer.set_submission_mode(SubmissionMode::Gpu);
        renderer.set_lighting_path(LightingPath::Deferred);
        renderer.set_cluster_options(ClusterOptions {
            enabled,
            bypass_bvh,
            ..Default::default()
        });
        frame.number += 1;
        assert!(renderer.draw(device, shaders, &frame).unwrap());
        let report = block_on(renderer.submission_report(device)).unwrap();
        let main = report.main_shading(1);
        let image = block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
        let samples = block_on(renderer.submitted_depth_samples(device, 1))
            .unwrap()
            .unwrap();
        assert!(!samples.0.is_empty() && !samples.1.is_empty());
        let pixels: Vec<_> = image
            .chunks_exact(4)
            .filter(|p| p[0].abs_diff(p[1]) > 50)
            .collect();
        let red = pixels.iter().filter(|v| v[0] > v[1]).count();
        println!(
            "ORDER enabled={enabled} bypass={bypass_bvh} red={red} green={}",
            pixels.len() - red
        );
        identical &= red == pixels.len();
        assert_eq!(first_depth.get_or_insert_with(|| samples.clone()), &samples);
        assert!(image.chunks_exact(4).any(|v| v[0].abs_diff(v[1]) > 50));
        identical &= first
            .get_or_insert_with(|| image.clone())
            .iter()
            .zip(&image)
            .all(|(a, b)| a.abs_diff(*b) <= 1);
        assert_eq!(main.triangles, if enabled { 24 } else { 48 });
        if enabled {
            let expected = if bypass_bvh { (7, 0, 4) } else { (5, 2, 2) };
            assert!(
                report
                    .passes
                    .iter()
                    .any(|p| (p.node_visits, p.skipped_nodes, p.tested_leaves) == expected),
                "{report:?}"
            );
            println!("BVH bypass={bypass_bvh} visits/skipped/leaves={expected:?} main={main:?}");
        }
    }
    identical
}

fn upload(assets: &AssetStore, name: &str, alpha: u8) -> AssetUid {
    upload_alpha(assets, name, [alpha; 4])
}

fn upload_alpha(assets: &AssetStore, name: &str, alpha: [u8; 4]) -> AssetUid {
    use falx_runtime::fileloader::cooked::{
        CookedPixelFormat, CookedTextureDimension, TextureAsset, TextureMip,
    };
    let uid = AssetUid::deterministic("driven", name);
    assets.upsert_texture(
        uid,
        Arc::new(TextureAsset {
            width: 2,
            height: 2,
            layers: 1,
            dimension: CookedTextureDimension::D2,
            format: CookedPixelFormat::Rgba8Unorm,
            sampler: Default::default(),
            mips: vec![TextureMip {
                width: 2,
                height: 2,
                data: alpha.into_iter().flat_map(|a| [255, 255, 255, a]).collect(),
            }],
        }),
    );
    uid
}

fn verify_surfaces(device: &mut WgpuDevice, shaders: PbrShaders<'_>, scene: &Frame) {
    use falx_runtime::fileloader::{
        material_v2::{MaterialBlendMode, ResolvedMaterialV2},
        shader::VariantValue,
    };
    use falx_runtime::render::{DebugViewMode, driven::clusters::ClusterOptions};
    for path in [LightingPath::TiledForward, LightingPath::Deferred] {
        let mut reference = Vec::new();
        for history in [false, true] {
            let mut renderer = PbrRenderer::default();
            renderer.set_submission_mode(SubmissionMode::Gpu);
            renderer.set_cluster_options(ClusterOptions {
                enabled: true,
                ..Default::default()
            });
            renderer.set_debug_view_mode(DebugViewMode::Velocity);
            renderer.set_lighting_path(path);
            let mut frame = scene.clone();
            let assets = frame.pbr_passes[0].assets.clone();
            let tex = upload(&assets, "shutter", 255);
            let mut mask = ResolvedMaterialV2::default_standard_lit();
            mask.render_state.blend = MaterialBlendMode::Mask;
            mask.textures.insert("base_color_map".into(), Some(tex));
            mask.keywords
                .insert("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(true));
            mask.keywords
                .insert("USE_ALPHA_MASK".into(), VariantValue::Bool(true));
            mask.effective_compile_key = ResolvedMaterialV2::compute_compile_key(
                mask.shader_uid,
                &mask.keywords,
                mask.render_state,
            );
            let mat = assets.upsert_material(
                AssetUid::deterministic("driven", "shutter-material"),
                Arc::new(mask),
            );
            for step in 0..7 {
                let p = &mut frame.pbr_passes[0];
                p.target.width = 159;
                p.target.height = 91;
                p.camera.near = 0.1;
                p.camera.look_at = if step == 4 { [3., 0., 3.] } else { [0.; 3] };
                if step == 2 {
                    upload_alpha(&assets, "shutter", [255, 0, 0, 0]);
                }
                for (i, o) in Arc::make_mut(&mut p.objects).iter_mut().enumerate() {
                    let scale = [1.7, 0.25, 1.][i];
                    let center = [
                        Vec3::X * if step < 3 { 0. } else { 500. },
                        Vec3::new(
                            if step < 2 { 0. } else { 0.04 },
                            0.,
                            if step == 3 { 2.9 } else { -2. },
                        ),
                        Vec3::X * 500.,
                    ][i];
                    o.model = Mat4::from_translation(center) * Mat4::from_scale(Vec3::splat(scale));
                    o.world_center = center.to_array();
                    o.world_extent = [scale * 0.5; 3];
                    if i == 0 {
                        o.materials[0] = Some(mat);
                    }
                }
                // Keep the current reduction for observation, but explicitly
                // discard prediction in the single-pass reference.
                if !history {
                    renderer.set_hiz(false);
                }
                renderer.set_hiz(true);
                frame.number += 1;
                assert!(renderer.draw(device, shaders, &frame).unwrap());
                let report = block_on(renderer.submission_report(device)).unwrap();
                let (depth, shadow) = block_on(renderer.submitted_depth_samples(device, 1))
                    .unwrap()
                    .unwrap();
                assert_eq!(depth.len(), 159 * 91 * 4);
                assert!(!shadow.is_empty());
                let velocity =
                    block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
                device.check().unwrap();
                if !history {
                    assert!(!report.passes.iter().any(|p| p.supplementary));
                    reference.push((depth, shadow, velocity));
                    continue;
                }
                let (d, s, v) = &reference[step];
                assert_eq!(d.len(), depth.len());
                assert_eq!(s.len(), shadow.len());
                let changed = |a: &[u8], b: &[u8]| {
                    a.chunks_exact(4)
                        .zip(b.chunks_exact(4))
                        .filter(|(x, y)| x != y)
                        .count()
                };
                let delta = (
                    changed(d, &depth),
                    changed(s, &shadow),
                    v.iter()
                        .zip(&velocity)
                        .filter(|(a, b)| a.abs_diff(**b) > 1)
                        .count(),
                );
                let late = report
                    .passes
                    .iter()
                    .filter(|p| p.supplementary)
                    .map(|p| p.indirect.triangles)
                    .sum::<u64>();
                println!(
                    "DRIVEN_SURFACES {path:?} step={step} depth_shadow_velocity_delta={delta:?} late={late}"
                );
                assert_eq!(delta, (0, 0, 0));
                if step == 2 {
                    assert!(late > 0);
                }
                if matches!(step, 0 | 4 | 5) {
                    assert!(!report.passes.iter().any(|p| p.supplementary));
                }
            }
            if !history {
                assert_ne!(
                    reference[1].0, reference[2].0,
                    "mask did not uncover the background"
                );
                assert_ne!(
                    reference[1].1, reference[2].1,
                    "mask did not change the shadow atlas"
                );
            }
        }
    }
}

fn verify_interleaved_page(device: &mut WgpuDevice, shaders: PbrShaders<'_>, mut frame: Frame) {
    use falx_runtime::render::{driven::clusters::ClusterOptions, scene_draw::PassTag};
    frame.number += 1;
    // Identical geometry, keys and depth, but the middle receiver is not
    // reorderable. Sharing compute must not join the two graphics batches.
    let objects = Arc::make_mut(&mut frame.pbr_passes[0].objects);
    objects[1].mesh = objects[0].mesh;
    objects[1].materials = objects[0].materials.clone();
    objects[1].reflection_plane = Some([0., 1., 0., 0.]);
    let mut control = None;
    for (mode, enabled) in [
        (SubmissionMode::Legacy, false),
        (SubmissionMode::Gpu, false),
        (SubmissionMode::Gpu, true),
    ] {
        let mut renderer = PbrRenderer::default();
        renderer.set_lighting_path(LightingPath::Deferred);
        assert!(renderer.set_submission_mode(mode));
        renderer.set_cluster_options(ClusterOptions {
            enabled,
            prefer_instancing: false,
            ..Default::default()
        });
        assert!(renderer.draw(device, shaders, &frame).unwrap());
        let report = block_on(renderer.submission_report(device)).unwrap();
        let color = block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
        assert!(
            control
                .get_or_insert_with(|| color.clone())
                .iter()
                .zip(&color)
                .all(|(a, b)| a.abs_diff(*b) <= 1)
        );
        assert_eq!(report.actual, mode);
        assert_eq!(report.main_shading(1).triangles, 36);
        if mode == SubmissionMode::Gpu {
            let pass = report
                .passes
                .iter()
                .find(|p| {
                    p.pass == PassTag::Deferred
                        && p.view == falx_runtime::render::scene_draw::CullViewKind::Primary
                })
                .unwrap();
            assert_eq!(pass.direct.nonempty, 1, "{pass:?}");
            assert_eq!(pass.indirect.nonempty, 2, "{pass:?}");
            assert_eq!(pass.instance_pages, u32::from(!enabled));
            assert_eq!(pass.cluster_pages, u32::from(enabled));
            println!("DRIVEN_INTERLEAVED cluster={enabled} direct=1 indirect=2 pages=1");
        }
    }
}

fn verify_splits(device: &mut WgpuDevice, shaders: PbrShaders<'_>, mut frame: Frame) {
    use falx_runtime::fileloader::{
        cooked::Lightmap,
        material_v2::{MaterialBlendMode, ParamValue, ResolvedMaterialV2},
        shader::VariantValue,
    };
    use falx_runtime::render::{driven::clusters::ClusterOptions, scene_draw::PassTag};
    let assets = frame.pbr_passes[0].assets.clone();
    let t = upload(&assets, "T", 180);
    let u = upload(&assets, "U", 180);
    let l0 = upload(&assets, "L0", 255);
    let l1 = upload(&assets, "L1", 255);
    let material = |id: &str, texture, cutoff| {
        let mut m = ResolvedMaterialV2::default_standard_lit();
        m.render_state.blend = MaterialBlendMode::Mask;
        m.textures.insert("base_color_map".into(), Some(texture));
        m.keywords
            .insert("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(true));
        m.keywords
            .insert("USE_ALPHA_MASK".into(), VariantValue::Bool(true));
        m.params
            .insert("alpha_cutoff".into(), ParamValue::F32(cutoff));
        m.effective_compile_key =
            ResolvedMaterialV2::compute_compile_key(m.shader_uid, &m.keywords, m.render_state);
        assets.upsert_material(AssetUid::deterministic("driven", id), Arc::new(m))
    };
    let m0 = material("clip0", t, 0.5);
    let m1 = material("clip1", u, 0.5);
    let mut renderer = PbrRenderer::default();
    renderer.set_submission_mode(SubmissionMode::Gpu);
    renderer.set_cluster_options(ClusterOptions {
        enabled: true,
        ..Default::default()
    });
    renderer.set_lighting_path(LightingPath::Deferred);
    renderer.set_depth_capture(true);
    let mut prior = None;
    for step in 0..8 {
        frame.number += 1;
        let p = &mut frame.pbr_passes[0];
        if step < 4 {
            for (i, o) in Arc::make_mut(&mut p.objects).iter_mut().enumerate() {
                o.materials[0] = Some(if step == 1 && i == 1 { m1 } else { m0 });
                o.lightmap = Some(Lightmap {
                    texture: if step == 2 && i == 1 { l1 } else { l0 },
                    uv_transform: [1., 1., 0., 0.],
                    scale: 1.,
                    dual_state: false,
                    baked_model: None,
                });
            }
        }
        match step {
            4 => p.lights[0].model = Mat4::from_rotation_y(0.45),
            5 => {
                material("clip0", t, 0.9);
            }
            6 => {
                upload(&assets, "T", 255);
            }
            7 => {
                for o in Arc::make_mut(&mut p.objects) {
                    o.cast_shadow = false;
                }
            }
            _ => {}
        }
        assert!(renderer.draw(device, shaders, &frame).unwrap());
        let report = block_on(renderer.submission_report(device)).unwrap();
        let image = block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
        // Fresh atlases force a full redraw and provide an independent GPU-free-culling reference.
        let mut reference = PbrRenderer::default();
        reference.set_lighting_path(LightingPath::Deferred);
        reference.set_depth_capture(true);
        assert!(reference.draw(device, shaders, &frame).unwrap());
        let capture = |r: &PbrRenderer| {
            block_on(r.submitted_depth_samples(device, 1))
                .unwrap()
                .unwrap()
        };
        let (depth, atlas) = capture(&renderer);
        let (expected_depth, expected_atlas) = capture(&reference);
        assert!(!depth.is_empty() && !atlas.is_empty());
        assert!(
            depth == expected_depth && atlas == expected_atlas,
            "Masked step {step}: depth or atlas differs from full redraw"
        );
        let full = block_on(device.read_rgba(reference.output(TargetId(1)).unwrap())).unwrap();
        device.check().unwrap();
        let max = image
            .iter()
            .zip(&full)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        let shadows = report
            .passes
            .iter()
            .filter(|p| matches!(p.pass, PassTag::ShadowDepth | PassTag::ShadowMask))
            .count();
        let batches = report
            .passes
            .iter()
            .filter(|p| p.pass == PassTag::Deferred)
            .map(|p| p.cluster_batches)
            .sum::<u32>();
        println!("Masked step={step} batches={batches} shadows={shadows} delta={max}");
        assert!(max <= 1, "masked step {step} differs by {max}");
        assert_eq!(
            batches,
            if matches!(step, 1 | 2) { 2 } else { 1 },
            "{report:?}"
        );
        if (4..=6).contains(&step) {
            assert!(shadows > 0, "missing shadow refresh {step}");
        }
        if matches!(step, 5 | 6) {
            assert_ne!(prior.as_ref(), Some(&image));
        }
        prior = Some(image);
    }
}

/// Geometry-only throughput sample. No ECS, gameplay or streaming time is
/// implied here. A frame never maps its own commands to decide what to draw.
// Rigid cutout foliage cards. This stresses view/LOD submission independently
// from the streaming map tour; no authored plant meshes are required.
fn verify_foliage(device: &mut WgpuDevice, shaders: PbrShaders<'_>, target: &str) {
    use falx_runtime::{
        fileloader::{
            hybrid::{ClusterNode, HybridGeometry},
            material_v2::{MaterialBlendMode, MaterialCullMode, ParamValue, ResolvedMaterialV2},
            shader::VariantValue,
        },
        render::driven::{
            clusters::ClusterOptions,
            lod::{DrawTier, Payload},
            ranges::Ranges,
        },
    };
    let mut scene = fixture();
    let p = &mut scene.pbr_passes[0];
    p.target.width = 320;
    p.target.height = 180;
    let assets = &p.assets;
    let texture = upload_alpha(assets, "foliage_mask", [0, 255, 255, 255]);
    let mut material = ResolvedMaterialV2::default_standard_lit();
    material.render_state.blend = MaterialBlendMode::Mask;
    material.render_state.cull = MaterialCullMode::None;
    material
        .textures
        .insert("base_color_map".into(), Some(texture));
    for name in ["USE_BASE_COLOR_MAP", "USE_ALPHA_MASK"] {
        material
            .keywords
            .insert(name.into(), VariantValue::Bool(true));
    }
    material.params.insert(
        "base_color".into(),
        ParamValue::Vec4([0.12, 0.67, 0.09, 1.]),
    );
    material.effective_compile_key = ResolvedMaterialV2::compute_compile_key(
        material.shader_uid,
        &material.keywords,
        material.render_state,
    );
    let cutout = assets.upsert_material(
        AssetUid::deterministic("driven", "foliage"),
        Arc::new(material),
    );
    let card = |name, blades: usize| {
        let mut m = fallback_cube_mesh();
        m.vertices.truncate(blades * 4);
        m.indices.truncate(blades * 6);
        for (i, v) in m.vertices.iter_mut().enumerate() {
            let slope = if i < 4 { 0.5 } else { -0.5 };
            v.position[2] = slope * v.position[0];
            v.position[0] *= if i < 4 { 0.9 } else { 0.7 };
            v.normal = [-slope, 0., 1.];
        }
        let n = m.indices.len() as u32;
        m.submeshes[0].index_count = n;
        m.hybrid = Some(Arc::new(HybridGeometry {
            original: vec![],
            nodes: vec![ClusterNode {
                min: [-0.5; 3],
                max: [0.5; 3],
                section: 0,
                first_index: 0,
                index_count: n,
                escape: 1,
            }],
        }));
        assets.upsert_mesh(AssetUid::deterministic("driven", name), Arc::new(m))
    };
    let near = card("two_blades", 2);
    let far = card("one_blade", 1);
    let payload = Arc::new(Payload {
        revision: 1,
        entry: 1,
        max_range: 3.36,
        distance_scale: 1.,
        tiers: [near, far]
            .into_iter()
            .enumerate()
            .map(|(i, h)| DrawTier {
                level: i as u8,
                enter_sq: if i == 0 { 3.12f32.powi(2) } else { 12. },
                exit_sq: if i == 0 { 3.2f32.powi(2) } else { 12. },
                geometry: h.uid,
                materials: Arc::from([Some(cutout.uid)]),
                ready: true,
            })
            .collect(),
    });
    let mut ranges = Ranges::default();
    let mut items = Vec::new();
    for i in 0..1024u32 {
        let center = Vec3::new(
            ((i % 32) as f32 - 15.5) * 0.1,
            ((i / 32) as f32 - 15.5) * 0.056,
            0.,
        );
        let mut o = p.objects[0].clone();
        o.object_key = i as u64 + 1;
        o.mesh = near;
        o.materials[0] = Some(cutout);
        o.source.model = 7;
        o.source.cell = Some(1 + i / 256);
        o.source.payload = Some(payload.clone());
        o.source.center = Some(center);
        o.model = Mat4::from_translation(center)
            * Mat4::from_scale(Vec3::new(
                if i % 2 == 0 { 0.062 } else { -0.062 },
                0.05,
                0.05,
            ));
        o.normal_to_world = o.model.inverse().transpose();
        o.world_center = center.to_array();
        o.world_extent = [0.031, 0.025, 0.025];
        ranges.add(i, &o.source, center, o.world_extent.into(), true);
        items.push(o);
    }
    p.objects = items.into();
    p.ranges = Some(Arc::new(ranges));
    let mut reference = Vec::new();
    for (mode, limited) in [
        (SubmissionMode::Cpu, false),
        (SubmissionMode::Gpu, false),
        (SubmissionMode::Gpu, true),
    ] {
        let mut renderer = PbrRenderer::default();
        renderer.set_lighting_path(LightingPath::Deferred);
        renderer.set_submission_mode(mode);
        renderer.set_cluster_options(ClusterOptions {
            enabled: mode == SubmissionMode::Gpu,
            prefer_instancing: true,
            index_limit: limited.then_some(72),
            ..Default::default()
        });
        for (step, z) in [3., 3.24, 3.].into_iter().enumerate() {
            scene.number += 1;
            scene.pbr_passes[0].camera.eye[2] = z;
            assert!(renderer.draw(device, shaders, &scene).unwrap());
            let report = block_on(renderer.submission_report(device)).unwrap();
            let image = block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
            device.check().unwrap();
            let levels: Vec<_> = report.selections.iter().map(|(_, l)| *l).collect();
            assert_eq!(levels.len(), 1024);
            let close = levels.iter().filter(|&&l| l == Some(0)).count();
            let distant = levels.iter().filter(|&&l| l == Some(1)).count();
            assert!(distant > 0 && close + distant < levels.len());
            assert_eq!(close == 0, step == 1);
            let triangles = report.main_shading(1).triangles;
            assert_eq!(triangles, (4 * close + 2 * distant) as u64);
            if mode == SubmissionMode::Cpu {
                reference.push((image, levels));
            } else {
                assert_eq!(reference[step].1, levels);
                assert!(
                    image
                        .iter()
                        .zip(&reference[step].0)
                        .all(|(x, y)| x.abs_diff(*y) <= 1)
                );
                assert!(report.passes.iter().any(|p| p.cluster_batches != 0));
                assert_eq!(report.capacity_fallbacks > 0, limited);
            }
            println!(
                "DRIVEN_FOLIAGE {target} {mode:?} limited={limited} step={step} near={close} far={distant} triangles={triangles}"
            );
        }
        if !limited {
            sample_gpu!(
                device,
                shaders,
                &mut scene,
                &mut renderer,
                &format!("foliage {target} {mode:?}")
            );
        }
    }
}

fn move_subset(frame: &mut Frame, moving: usize, unique: bool) {
    if moving > 0 {
        // Keep the original two-position trajectory for baseline comparison.
        // A frame slot may see the same position every other frame. The
        // supplemental run changes all 1,024 direct positions every time.
        let dz = if unique {
            (frame.number % 97) as f32 * (0.0001 / 97.)
        } else if frame.number.is_multiple_of(2) {
            0.
        } else {
            0.0001
        };
        for o in Arc::make_mut(&mut frame.pbr_passes[0].objects)
            .iter_mut()
            .step_by(moving)
        {
            // Small motion keeps the analytically fixed LOD.
            o.model.w_axis.z = dz;
            o.world_center[2] = dz;
            o.source.center = Some(o.world_center.into());
        }
    }
}

// A busy frame slot or a pending handoff can postpone publication.
// Retrying must use exactly the same frame, including its number.
fn submit_transfer(
    device: &mut WgpuDevice,
    shaders: PbrShaders<'_>,
    renderer: &mut PbrRenderer,
    frame: &Frame,
) {
    for _ in 0..8 {
        if renderer.draw(device, shaders, frame).unwrap() {
            return;
        }
        let ticket = device
            .queue()
            .submit(vec![device.encoder().finish()])
            .unwrap();
        block_on(device.queue().wait(ticket)).unwrap();
    }
    panic!("transfer failed to publish frame {}", frame.number);
}

fn sweep(device: &mut WgpuDevice, shaders: PbrShaders<'_>, target: &str) {
    use SubmissionMode::*;
    use falx_runtime::{
        fileloader::{
            hybrid::{ClusterNode, HybridGeometry},
            material_v2::{ParamValue, ResolvedMaterialV2},
        },
        render::driven::{
            clusters::ClusterOptions,
            lod::{DrawTier, Payload},
            ranges::Ranges,
        },
    };
    use std::time::Instant;
    let drain = |device: &WgpuDevice| {
        let ticket = device.queue().submit(vec![]).unwrap();
        block_on(device.queue().wait(ticket)).unwrap();
        device.check().unwrap();
    };
    let unique = std::env::var_os("FALX_VERIFY_UNIQUE_POSES").is_some();
    println!("DRIVEN_TRAJECTORY {target} unique={unique}");
    for (count, cells, moving) in [(1024usize, 1u32, 0usize), (8192, 8, 0), (8192, 8, 8)] {
        if unique && moving == 0 {
            continue;
        }
        let mut initial = fixture();
        let p = &mut initial.pbr_passes[0];
        p.target.width = 320;
        p.target.height = 180;
        p.lights.clear();
        let mut mesh = fallback_cube_mesh();
        mesh.hybrid = Some(Arc::new(HybridGeometry {
            original: vec![],
            nodes: vec![ClusterNode {
                min: [-0.5; 3],
                max: [0.5; 3],
                section: 0,
                first_index: 0,
                index_count: 36,
                escape: 1,
            }],
        }));
        let model = p
            .assets
            .upsert_mesh(AssetUid::deterministic("driven", "grid"), Arc::new(mesh));
        let mut material = ResolvedMaterialV2::default_standard_lit();
        material.params.insert(
            "base_color".into(),
            ParamValue::Vec4([0.14, 0.82, 0.19, 1.]),
        );
        let green = p.assets.upsert_material(
            AssetUid::deterministic("driven", "grid-far"),
            Arc::new(material),
        );
        let white = p.assets.material_handle(builtin_uids::default_material());
        let payload = Arc::new(Payload {
            revision: 1,
            entry: 1,
            distance_scale: 1.,
            max_range: 20.,
            tiers: [white, green]
                .into_iter()
                .enumerate()
                .map(|(i, mat)| {
                    let t = if i == 0 { 3.25f32 } else { 20. };
                    DrawTier {
                        level: i as u8,
                        enter_sq: t * t,
                        exit_sq: (t * 1.1).powi(2),
                        ready: true,
                        geometry: model.uid,
                        materials: Arc::from([Some(mat.uid)]),
                    }
                })
                .collect(),
        });
        let mut items = Vec::with_capacity(count);
        let mut near = 0;
        let mut ranges = Ranges::default();
        for i in 0..count {
            let mut item = p.objects[0].clone();
            item.mesh = model;
            item.object_key = 1 + i as u64;
            item.cast_shadow = false;
            let mut x = ((i % 128) as f32 - 63.5) * 0.025;
            let y = ((i / 128) as f32 - 31.5) * 0.025;
            let cell = (i as u32 % cells) + 1;
            if cells > 1 && cell == cells {
                x += 4.;
            }
            let center = Vec3::new(x, y, 0.);
            let level = payload
                .select(center.distance_squared(Vec3::Z * 3.), 1., None)
                .unwrap();
            near += usize::from(level == 0);
            item.materials[0] = Some(if level == 0 { white } else { green });
            item.source.cell = if moving > 0 && i % moving == 0 {
                None
            } else {
                Some(cell)
            };
            item.source.model = 100;
            item.source.payload = Some(payload.clone());
            item.source.center = Some(center);
            item.model = Mat4::from_translation(center) * Mat4::from_scale(Vec3::splat(0.018));
            item.world_center = center.to_array();
            item.world_extent = [0.009; 3];
            ranges.add(
                i as u32,
                &item.source,
                center,
                item.world_extent.into(),
                true,
            );
            items.push(item);
        }
        p.ranges = Some(Arc::new(ranges));
        p.objects = items.into();
        let mut baseline = None;
        let mut moved_reference = None;
        for (mode, cluster, hiz) in [
            (Legacy, false, false),
            (Cpu, false, false),
            (Gpu, false, false),
            (Gpu, true, false),
            (Gpu, true, true),
        ] {
            let mut frame = initial.clone();
            let mut renderer = PbrRenderer::default();
            renderer.set_submission_mode(mode);
            renderer.set_lighting_path(LightingPath::Deferred);
            renderer.set_cluster_options(ClusterOptions {
                enabled: mode == Gpu,
                prefer_instancing: !cluster,
                ..Default::default()
            });
            renderer.set_hiz(hiz);
            let mut peak = 0;
            #[cfg(windows)]
            let trace = std::env::var_os("FALX_VERIFY_FRAME_TRACE").is_some();
            for round in 0..=3 {
                #[cfg(windows)]
                let mut timings = Vec::new();
                #[cfg(windows)]
                if trace {
                    use falx_runtime::profiler;
                    profiler::start_session(profiler::CAT_CPU);
                }
                let wall = Instant::now();
                let mut samples = vec![];
                let mut edits = vec![];
                for _ in 0..16 {
                    let t = Instant::now();
                    frame.number += 1;
                    move_subset(&mut frame, moving, unique);
                    let edit = t.elapsed().as_secs_f64() * 1000.;
                    edits.push(edit);
                    #[cfg(windows)]
                    let mut retry = (0u32, 0.);
                    while !renderer.draw(device, shaders, &frame).unwrap() {
                        assert!(t.elapsed().as_secs() < 60);
                        std::thread::yield_now();
                        #[cfg(windows)]
                        if trace {
                            retry = (retry.0 + 1, t.elapsed().as_secs_f64() * 1000. - edit);
                        }
                    }
                    let elapsed = t.elapsed().as_secs_f64() * 1000.;
                    samples.push(elapsed);
                    #[cfg(windows)]
                    if trace {
                        timings.push((edit, retry.1, elapsed - edit - retry.1, retry.0));
                    }
                    peak = peak.max(renderer.submission_page_bytes().1);
                }
                drain(device);
                let mean = wall.elapsed().as_secs_f64() * 1000. / 16.;
                #[cfg(windows)]
                if trace {
                    crate::timing::print_trace(
                        frame.number - 15,
                        &format!("{target} {mode:?} cluster={cluster} hiz={hiz}"),
                        &timings,
                    );
                }
                if round > 0 {
                    samples.sort_by(f64::total_cmp);
                    edits.sort_by(f64::total_cmp);
                    println!(
                        "DRIVEN_GRID {target} {mode:?} cluster={cluster} hiz={hiz} count={count} cells={cells} moving_stride={moving} round={round} median={:.3} p95={:.3} drained={mean:.3} culling_peak={peak} edit_ms={:.3}",
                        (samples[7] + samples[8]) / 2.,
                        samples[15],
                        (edits[7] + edits[8]) / 2.
                    );
                }
            }
            let report = block_on(renderer.submission_report(device)).unwrap();
            let main = report.main_shading(1);
            assert_eq!(report.actual, mode);
            assert_eq!(
                report.animation_seconds,
                64.0 * f64::from(frame.pbr_passes[0].dt),
                "shader animation must advance once per accepted frame"
            );
            if mode != Legacy {
                assert_eq!(report.selections.len(), count);
                assert_eq!(
                    report
                        .selections
                        .iter()
                        .filter(|(_, l)| *l == Some(0))
                        .count(),
                    near
                );
                if cells > 1 {
                    assert_eq!(report.ranges[0].rejected_cells, 1);
                }
            }
            if mode == Gpu && moving > 0 {
                assert!(report.template_hits > 0);
                assert!(
                    !report.replayed,
                    "moved objects must not replay unchanged bounds"
                );
                assert!(
                    report.patched_poses >= count / moving,
                    "missing active pose patches: {}",
                    report.patched_poses
                );
                if unique {
                    assert!(report.cull_record_edits >= count / moving);
                    assert!((1..count / moving).contains(&report.cull_record_uploads));
                }
                assert_eq!(report.pose_upload_calls, 1, "scattered pose uploads");
                assert_eq!(report.pose_upload_bytes, 192 * report.patched_poses as u64);
                // One page header and one vec4 per direct instance.
                assert_eq!(report.lod_uploaded_bytes, 32 + 16 * (count / moving) as u64);
            }
            if mode == Gpu && moving == 0 {
                assert!(report.template_hits > 0 && (report.replayed || report.order_hits > 0));
                assert!(
                    report.replayed,
                    "stable candidate ranges should replay cull kernels"
                );
            }
            if cluster {
                assert!(report.passes.iter().any(|p| p.cluster_batches > 0));
            } else if mode == Gpu {
                assert_eq!(report.cluster_output_bytes, 0);
                assert!(report.instance_only_items > 0);
            }
            let image = block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
            let baseline = baseline.get_or_insert_with(|| (image.clone(), main.triangles));
            assert_eq!(main.triangles, baseline.1);
            assert!(
                baseline
                    .0
                    .iter()
                    .zip(&image)
                    .all(|(a, b)| a.abs_diff(*b) <= 1)
            );
            println!(
                "DRIVEN_GRID_COUNTS {target} {mode:?} cluster={cluster} hiz={hiz} count={count} near={near} main={main:?} ranges={:?} uploaded={} template_hits={} order_hits={} replayed={} cluster_output={} pose_upload_calls={} pose_upload_bytes={} cull_edits={} cull_writes={}",
                report.ranges,
                report.uploaded_bytes,
                report.template_hits,
                report.order_hits,
                report.replayed,
                report.cluster_output_bytes,
                report.pose_upload_calls,
                report.pose_upload_bytes,
                report.cull_record_edits,
                report.cull_record_uploads
            );
            if count == 8192 {
                let phase = if moving == 0 { "" } else { "moving " };
                sample_gpu!(
                    device,
                    shaders,
                    &mut frame,
                    &mut renderer,
                    &format!("{phase}{target} {mode:?} cluster={cluster} hiz={hiz}"),
                    |input| move_subset(input, moving, unique)
                );
            }
            if moving != 0 {
                // Move all direct instances outside the view, then stop. Reuse
                // both frame slots: stale model, stale cull data, or a lost
                // previous-frame update must change the count or pixels.
                for o in Arc::make_mut(&mut frame.pbr_passes[0].objects)
                    .iter_mut()
                    .step_by(moving)
                {
                    o.model.w_axis.x += 10.;
                    o.world_center[0] += 10.;
                    o.source.center = Some(o.world_center.into());
                }
                for step in 0..4 {
                    frame.number += 1;
                    submit_transfer(device, shaders, &mut renderer, &frame);
                    let shifted = block_on(renderer.submission_report(device)).unwrap();
                    assert_eq!(shifted.actual, mode);
                    if mode == Gpu && step == 0 {
                        println!(
                            "DRIVEN_PATCH {target} cluster={cluster} hiz={hiz} edits={} writes={} bytes={}",
                            shifted.cull_record_edits,
                            shifted.cull_record_uploads,
                            shifted.uploaded_bytes
                        );
                        assert!(shifted.cull_record_edits >= count / moving);
                        assert!(shifted.cull_record_uploads < count / moving);
                    }
                    let remaining = shifted.main_shading(1).triangles;
                    assert_eq!(remaining + 12 * (count / moving) as u64, main.triangles);
                    let color =
                        block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
                    let control = moved_reference.get_or_insert_with(|| color.clone());
                    assert!(control.iter().zip(&color).all(|(a, b)| a.abs_diff(*b) <= 1));
                    assert_ne!(color, image);
                    println!(
                        "DRIVEN_MOVED {target} {mode:?} cluster={cluster} hiz={hiz} step={step} patches={} triangles={remaining}",
                        shifted.patched_poses
                    );
                }
            }
            if count == 1024 && mode != Legacy {
                // No change to the range union. Every instance now crosses
                // its 3.575 m exit. Reusing the old count or LOD fails here.
                frame.pbr_passes[0].camera.eye[2] = 4.;
                // A changed view-projection invalidates the old pyramid. The
                // first frame loses its recheck phase, then both slots warm up.
                for step in 0..4 {
                    frame.number += 1;
                    submit_transfer(device, shaders, &mut renderer, &frame);
                    let moved = block_on(renderer.submission_report(device)).unwrap();
                    assert_eq!(moved.selections.len(), count);
                    assert!(moved.selections.iter().all(|(_, tier)| *tier == Some(1)));
                    if step == 0 || step == 3 || !hiz {
                        assert_eq!(moved.replayed, mode == Gpu && (!hiz || step != 0));
                    }
                    assert_eq!(moved.main_shading(1).triangles, main.triangles);
                    let color =
                        block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
                    let other = moved_reference.get_or_insert_with(|| color.clone());
                    assert!(other.iter().zip(&color).all(|(a, b)| a.abs_diff(*b) <= 1));
                    assert_ne!(image, color);
                    println!(
                        "DRIVEN_REPLAY {target} {mode:?} cluster={cluster} hiz={hiz} step={step} all_far={} triangles={} replayed={}",
                        count, main.triangles, moved.replayed
                    );
                }
            }
        }
    }
}

pub fn verify(target: &str, mut device: WgpuDevice, shaders: PbrShaders<'_>) {
    use SubmissionMode::*;
    println!(
        "adapter={} limits={:?}",
        device.adapter_name(),
        device.indirect_limits()
    );
    // Do not lose the independent sweep and paging diagnostics on a
    // backend that fails the coplanar color comparison.
    let ordered;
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
                (true, false, None, Some(2)),
                (true, false, None, Some(0)),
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
                    prefer_instancing: true,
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
                    let limit = index_limit
                        .or(reference_limit.map(|entries| entries * 36))
                        .unwrap_or(108);
                    assert!(
                        report.passes.iter().any(|p| p.cluster_batches == 1
                            && p.tested_leaves == 6
                            && p.direct_items == 0
                            && p.arguments[0][0] == limit),
                        "{report:?}"
                    );
                    assert_eq!(report.capacity_fallbacks > 0, limit < 108);
                    if limit == 72 {
                        assert_eq!(counts.nonempty, 2);
                        assert!(
                            report.passes.iter().any(|p| p.arguments
                                == [[72, 1, 0, 0, 0], [36, 0, 0, 0, 0], [36, 1, 0, 0, 0]]
                                && p.compact.iter().any(|(ib, refs)| {
                                    if reference_limit.is_some() {
                                        refs.len() == 2 && ib.len() == 108
                                    } else {
                                        refs.len() == 3 && ib.len() == 72
                                    }
                                })),
                            "independent reference/index bounds or fallback lost: {report:?}"
                        );
                    }
                    if limit == 108 {
                        assert_eq!(counts.nonempty, 1);
                        let pass = report
                            .passes
                            .iter()
                            .find(|p| {
                                p.direct_items == 0
                                    && p.compact.len() == 1
                                    && p.arguments[0][0] == 108
                            })
                            .unwrap();
                        let (indices, refs) = &pass.compact[0];
                        assert_eq!(refs.len(), 3);
                        assert_eq!(indices.len(), 108);
                        assert_eq!(
                            refs.iter()
                                .map(|r| r[1])
                                .collect::<std::collections::HashSet<_>>()
                                .len(),
                            3
                        );
                        assert_eq!(
                            refs.iter()
                                .map(|r| r[0])
                                .collect::<std::collections::HashSet<_>>()
                                .len(),
                            2
                        );
                        assert!(
                            report
                                .passes
                                .iter()
                                .flat_map(|p| &p.compact)
                                .any(|(_, rows)| rows
                                    .iter()
                                    .map(|r| r[2])
                                    .collect::<std::collections::HashSet<_>>()
                                    .len()
                                    == 2)
                        );
                        for (i, chunk) in indices.chunks_exact(36).enumerate() {
                            assert!(chunk.iter().all(|word| word >> 20 == i as u32));
                            assert_eq!(refs[i][3], i as u32);
                        }
                    }
                }
            }
        }
        verify_tier_motion(&mut device, shaders);
        ordered = verify_bvh(&mut device, shaders);
        verify_streamed_members(&mut device, shaders, target);
        verify_foliage(&mut device, shaders, target);
        verify_interleaved_page(&mut device, shaders, frame.clone());
        verify_splits(&mut device, shaders, frame.clone());
        verify_surfaces(&mut device, shaders, &frame);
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
            assert_eq!(report.template_hits, 1);
        }
        if i == 9 {
            assert_eq!(report.template_hits, 0);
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
    // Move only the eye. Stable rows must select against this camera even
    // when geometry pointers and source tier sets did not change.
    for (eye, level) in [(14., 2), (8., 2), (3., 1)] {
        frame.number += 1;
        frame.pbr_passes[0].camera.eye[2] = eye;
        assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
        let report = block_on(renderer.submission_report(&device)).unwrap();
        assert_eq!(report.selections[1].1, Some(level));
        assert_eq!(report.template_hits, 1);
    }
    // A newly visible capture changes ownership without changing renderer
    // mode, object identity or rule. Exercise both sides of the dead band.
    let glass = |name, radius| {
        use falx_runtime::fileloader::{
            material_v2::{ParamValue, ResolvedMaterialV2},
            shader::VariantValue,
        };
        let mut m = ResolvedMaterialV2::default_standard_lit();
        m.keywords
            .insert("USE_TRANSMISSION".into(), VariantValue::Bool(true));
        m.params.insert("transmission".into(), ParamValue::F32(0.9));
        m.params.insert(
            "optics_params".into(),
            ParamValue::Vec4([0.01, 1., radius, 0.]),
        );
        m.effective_compile_key =
            ResolvedMaterialV2::compute_compile_key(m.shader_uid, &m.keywords, m.render_state);
        frame.pbr_passes[0]
            .assets
            .upsert_material(AssetUid::deterministic("transfer", name), Arc::new(m))
            .uid
    };
    for (case, extra, affected) in [
        ("mirror", None, 3),
        ("lens", Some(glass("lens", 0.5)), 3),
        ("material", Some(glass("window", 0.)), 1),
    ] {
        for mode in [Cpu, Gpu] {
            let mut branch = frame.clone();
            let mut switched = PbrRenderer::default();
            assert!(switched.set_submission_mode(mode));
            for (active, d, expected) in [
                (false, 100., 1),
                (true, 105., 1),
                (false, 105., 1),
                (true, 111., 2),
                (false, 105., 2),
                (true, 105., 2),
                (true, 100., 1),
                (false, 105., 1),
                (false, 111., 2),
                (true, 105., 2),
                (false, 105., 2),
            ] {
                branch.number += 1;
                let items = Arc::make_mut(&mut branch.pbr_passes[0].objects);
                items[1].source.center = Some(Vec3::Z * (3. - d));
                items[2].reflection_plane = (active && extra.is_none()).then_some([0., 1., 0., 0.]);
                // The visible material stays opaque. Changing only the other
                // ready tier must move the owner without changing the selected ID.
                items[1].source.payload = frame.pbr_passes[0].objects[1].source.payload.clone();
                if active && let Some(material) = extra {
                    let p = Arc::make_mut(items[1].source.payload.as_mut().unwrap());
                    let alternate = p.tiers.iter_mut().find(|t| t.level != expected).unwrap();
                    alternate.materials = Arc::from([Some(material)]);
                }
                submit_transfer(&mut device, shaders, &mut switched, &branch);
                let report = block_on(switched.submission_report(&device)).unwrap();
                let actual = report
                    .selections
                    .iter()
                    .find(|(id, _)| id.object == 2)
                    .unwrap()
                    .1;
                assert_eq!(actual, Some(expected), "{mode:?} {case}={active} d={d}");
                assert_eq!(
                    report.compatibility_lods,
                    if active { affected } else { 0 },
                    "{case} d={d}"
                );
                assert_eq!(report.main_shading(1).triangles, 24);
            }
            // Recreate the renderer with the exact same 105 m input and mode.
            // A lost history must not inherit the last near tier by accident.
            let mut fresh = PbrRenderer::default();
            assert!(fresh.set_submission_mode(mode));
            for d in [100., 105.] {
                branch.number += 1;
                Arc::make_mut(&mut branch.pbr_passes[0].objects)[1]
                    .source
                    .center = Some(Vec3::Z * (3. - d));
                submit_transfer(&mut device, shaders, &mut switched, &branch);
                let selected = block_on(switched.submission_report(&device)).unwrap();
                assert_eq!(selected.selections[1].1, Some(1));
            }
            submit_transfer(&mut device, shaders, &mut fresh, &branch);
            let reset = block_on(fresh.submission_report(&device)).unwrap();
            assert_eq!(reset.selections[1].1, Some(2));
            println!("DRIVEN_RESET {target} {mode:?} distance=105 retained=1 fresh=2");
            println!("DRIVEN_AUTO_TRANSFER {target} {mode:?} {case} handoff in both directions");
        }
    }
    // The third object is outside the main view. Its entry is 2, level 1
    // is configured but streaming. Change history owner, retire and restore
    // individual tiers without ever selecting a missing or stale binding.
    for (revision, d, ready, expected) in [
        (41, 60., 0b101, Some(2)),
        (41, 35., 0b101, Some(0)),
        (41, 60., 0b101, Some(0)),
        (41, 60., 0b100, Some(2)),
        (41, 60., 0, None),
        (41, 60., 0b111, Some(1)),
        (42, 60., 0b101, Some(2)),
    ] {
        frame.number += 1;
        let o = &mut Arc::make_mut(&mut frame.pbr_passes[0].objects)[2];
        o.source.center = Some(Vec3::Z * (3. - d));
        let payload = Arc::make_mut(o.source.payload.as_mut().unwrap());
        payload.revision = revision;
        for t in &mut payload.tiers {
            t.ready = (ready & (1 << t.level)) != 0;
        }
        assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
        let report = block_on(renderer.submission_report(&device)).unwrap();
        assert_eq!(report.actual, Gpu);
        assert_eq!(report.selections[2].1, expected);
        assert_eq!(report.main_shading(1).triangles, 24);
        println!(
            "DRIVEN_WAIT {target} revision={revision} distance={d} ready={ready} selected={expected:?}"
        );
    }
    // Keep the other two objects in their static cells. Move the direct
    // member's reference point across both sides of the hysteresis band.
    for (i, (d, expected)) in [(100., 1), (111., 2), (105., 2), (100., 1)]
        .into_iter()
        .enumerate()
    {
        frame.number += 1;
        let o = &mut Arc::make_mut(&mut frame.pbr_passes[0].objects)[1];
        o.source.cell = None;
        o.source.center = Some(Vec3::Z * (3. - d));
        assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
        let report = block_on(renderer.submission_report(&device)).unwrap();
        assert_eq!(report.selections[1].1, Some(expected));
        assert_eq!(report.main_shading(1).triangles, 24);
        if i > 0 {
            assert_eq!(
                report.lod_uploaded_bytes, 48,
                "expected only direct center and camera"
            );
        }
    }
    if cfg!(target_os = "android") || std::env::var_os("FALX_VERIFY_SWEEP").is_some() {
        sweep(&mut device, shaders, target);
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
    assert!(ordered, "coplanar draw order mismatch");
}
