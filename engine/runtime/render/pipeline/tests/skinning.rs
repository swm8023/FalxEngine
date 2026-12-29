use super::*;
use crate::render::skinning::SkinPose;
use gpu::RenderCommand as Cmd;

fn fixture() -> (ShaderLibraryV2, Frame) {
    let mut lib = storage_shader_library();
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/skinning"),
        path: "engine/skinning.shader.toml".into(),
        name: "Skinning".into(),
        variants: vec![CompiledVariant {
            pass: "skinning".into(),
            role: "skinning".into(),
            variant_key_hash: compute_variant_key_hash("skinning", &BTreeMap::new(), None),
            values: BTreeMap::new(),
            bindings: Vec::new(),
            stages: vec![mk_stage_v2(Stage::Compute)],
            capabilities: ShaderCapabilities::default(),
            default_render_state: MaterialRenderState::default(),
        }],
        ..Default::default()
    });
    let mut pass = make_test_pass(1, 300, false, false);
    pass.post_process.taa = true;
    let mut mesh = crate::scene::assets::fallback_cube_mesh();
    mesh.binding = Some(Box::new(crate::rig::Binding {
        weights: vec![
            crate::rig::Weights {
                joints: [0; 4],
                weights: [1., 0., 0., 0.],
            };
            mesh.vertices.len()
        ],
        ..Default::default()
    }));
    let uid = AssetUid::deterministic("test", "/skin");
    let skin_mesh = pass.assets.upsert_mesh(uid, Arc::new(mesh));
    mutate_objects(&mut pass, |objs| {
        objs[0].mesh = skin_mesh;
        objs[0].skin = Some(SkinPose(Arc::from([Mat4::IDENTITY])));
    });
    let frame = Frame {
        number: 1,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    (lib, frame)
}

#[test]
fn skinning_compute_precedes_forward_draw_and_binds_prev_slot2_in_velocity() {
    let (lib, frame) = fixture();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame)
            .unwrap()
    );
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let id = |name: &str| {
        snap.passes
            .iter()
            .find(|p| p.name.contains(name))
            .unwrap()
            .id
    };
    assert!(
        snap.edges
            .iter()
            .any(|e| e.from_pass == id("Skinning") && e.to_pass == id("PrePassVelocity"))
    );
    // Skinned mesh in PrePassVelocity binds Vertex Buffer Slot 2 (previous deformed buffer)!
    let cmds = dev.last_submission_commands();
    let vel_cmds = find_pass_commands(&cmds, "PrePassVelocity");
    assert!(
        vel_cmds
            .iter()
            .any(|c| matches!(c, gpu::RenderCommand::VertexBuffer(2, _, _))),
        "skinned mesh in PrePassVelocity must bind Slot 2 previous vertex buffer"
    );
}

fn velocity(dev: &FakeDevice) -> Vec<(usize, usize)> {
    let cmds = dev.last_submission_commands();
    let mut current = None;
    let mut previous = None;
    let mut pairs = Vec::new();
    for cmd in find_pass_commands(&cmds, "PrePassVelocity") {
        match cmd {
            Cmd::VertexBuffer(0, vb, _) => current = Some(vb.resource_key()),
            Cmd::VertexBuffer(2, vb, _) => previous = Some(vb.resource_key()),
            Cmd::DrawIndexed(..) => pairs.push((current.unwrap(), previous.unwrap())),
            _ => {}
        }
    }
    pairs
}

#[test]
fn dual_buffer_skin_cache_ping_pongs_only_after_submission() {
    use crate::render::features::RenderFeature;
    use crate::render::graph::{AttachmentAccess, RenderGraph};

    struct Abort;
    impl RenderFeature for Abort {
        fn name(&self) -> &'static str {
            "AbortSkinFrame"
        }

        fn add_passes(
            &self,
            graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
            _: &mut ViewBuildContext<'_>,
        ) -> Result<()> {
            let output = graph.blackboard().require::<SceneTextures>()?.output;
            let mut pass = graph.add_raster_pass(self.name());
            pass.use_color_target(0, output, AttachmentAccess::ReadModifyWrite);
            pass.execute(|_| Err(Error("abort skin frame".into())));
            Ok(())
        }
    }

    // Retry the same frame number. Neither prewarm nor an abort after recording
    // the compute pass may publish the spare buffer as the previous pose.
    let (lib, mut frame) = fixture();
    frame.pbr_passes[0].target.kind = TargetKind::Present;
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let shaders = PbrShaders::web(&lib);
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let (first, prev) = velocity(&dev)[0];
    assert_eq!(first, prev);
    let stats = renderer.last_skinning_stats();
    assert_eq!(stats.history_resets, 1);
    renderer.pipeline_cache.clear();
    dev.hold_next_pipeline.set(true);
    assert!(!renderer.draw(&mut dev, shaders, &frame).unwrap());
    assert_eq!(renderer.last_skinning_stats(), stats);
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let (second, prev) = velocity(&dev)[0];
    assert_ne!(first, second);
    assert_eq!(prev, first);
    assert_eq!(renderer.last_skinning_stats().history_resets, 0);

    let kind = PipelineKind::MainPbr;
    renderer
        .extensions
        .insert(kind, FeaturePoint::AfterOutput, Abort)
        .unwrap();
    let failed = renderer.draw(&mut dev, shaders, &frame).unwrap_err();
    assert!(failed.0.contains("abort skin frame"));
    assert!(renderer.extensions.remove(kind, "AbortSkinFrame"));
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    assert_eq!(velocity(&dev), [(first, second)]);
}

#[test]
fn views_share_deformation_but_keep_independent_history_on_split_and_reentry() {
    let (lib, mut frame) = fixture();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let shaders = PbrShaders::web(&lib);
    let mut other = frame.pbr_passes[0].clone();
    other.view_key += 1;
    other.target.id = TargetId(2);
    frame.pbr_passes.push(other);
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let first = velocity(&dev)[0].0;
    assert_eq!(velocity(&dev), [(first, first); 2]);
    let stats = renderer.last_skinning_stats();
    assert_eq!(
        (stats.instances, stats.dispatches, stats.palette_bytes),
        (2, 1, 64)
    );
    assert_eq!(stats.history_resets, 2);
    assert_eq!(stats.primary_visible, 2);
    assert_eq!(
        stats.gpu_bytes,
        64 + 2 * 24 * crate::fileloader::cooked::MeshVertex::STRIDE as u64
    );

    // One spare can only be written by one job when the views diverge.
    mutate_objects(&mut frame.pbr_passes[1], |objs| {
        objs[0].skin = Some(SkinPose(Arc::from([Mat4::from_translation(
            [0.1, 0., 0.].into(),
        )])));
    });
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let split = velocity(&dev);
    assert_eq!(renderer.last_skinning_stats().dispatches, 2);
    assert_ne!(split[0].0, split[1].0);
    assert!(
        split
            .iter()
            .all(|&(cur, prev)| cur != first && prev == first)
    );

    frame.pbr_passes[1].objects = frame.pbr_passes[0].objects.clone();
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let joined = velocity(&dev);
    assert_eq!(joined[0].0, joined[1].0);
    assert_eq!((joined[0].1, joined[1].1), (split[0].0, split[1].0));
    let retired = frame.pbr_passes.pop().unwrap();
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let last = velocity(&dev)[0].0;
    frame.pbr_passes.insert(0, retired);
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let current = velocity(&dev)[0].0;
    assert_eq!(velocity(&dev), [(current, current), (current, last)]);
    assert_ne!(current, last);
    assert_eq!(renderer.last_skinning_stats().history_resets, 1);
}

#[test]
fn mesh_revision_palette_resize_and_device_change_reset_velocity() {
    let (lib, mut frame) = fixture();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let shaders = PbrShaders::web(&lib);
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let mut resized = frame.clone();
    mutate_objects(&mut resized.pbr_passes[0], |objs| {
        objs[0].skin = Some(SkinPose(Arc::from([Mat4::IDENTITY; 2])));
    });
    let first = velocity(&dev)[0].0;
    drop(renderer.prewarm(&dev, shaders, &resized, None).unwrap());
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    assert_eq!(velocity(&dev)[0].1, first);
    frame = resized;
    for step in 0..4 {
        if step == 1 {
            let pass = &frame.pbr_passes[0];
            let handle = pass.objects[0].mesh;
            let (_, mesh) = pass.assets.get_mesh(handle).unwrap();
            pass.assets.upsert_mesh(handle.uid, mesh);
        } else if step == 2 {
            let pass = &mut frame.pbr_passes[0];
            let (_, mesh) = pass.assets.get_mesh(pass.objects[0].mesh).unwrap();
            let uid = AssetUid::deterministic("test", "/replacement_skin");
            let handle = pass.assets.upsert_mesh(uid, mesh);
            mutate_objects(pass, |objects| objects[0].mesh = handle);
        } else if step == 3 {
            dev = FakeDevice::default_wgpu_like();
        }
        assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
        let (cur, prev) = velocity(&dev)[0];
        assert_eq!(cur, prev, "step {step}");
        assert_eq!(renderer.last_skinning_stats().history_resets, 1);
    }
}

#[test]
fn primary_visibility_gap_and_teleport_reset_motion_for_resident_skins() {
    let (lib, mut frame) = fixture();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let shaders = PbrShaders::web(&lib);
    frame.pbr_passes[0].camera.eye = [0., 0., 10.];
    for (layers, x, reset) in [
        (1, 0., true),
        (1, 0.1, false),
        (0, 0.1, false),
        (1, 0.1, true),
        (1, 3., true),
        (1, 3.1, false),
    ] {
        frame.pbr_passes[0].view_layers.primary = layers;
        mutate_objects(&mut frame.pbr_passes[0], |objs| {
            objs[0].model = Mat4::from_translation([x, 0., 0.].into());
        });
        assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
        assert_eq!(
            renderer.last_skinning_stats().primary_visible,
            usize::from(layers != 0)
        );
        if layers == 0 {
            assert!(velocity(&dev).is_empty());
        } else {
            let (cur, prev) = velocity(&dev)[0];
            assert_eq!(cur == prev, reset);
        }
    }
}

#[test]
fn posed_bounds_replace_bind_pose_for_primary_submesh_and_shadow_culling() {
    let (lib, mut frame) = fixture();
    let pass = &mut frame.pbr_passes[0];
    pass.lights = vec![shadow_test_pass().lights[1]];
    pass.camera.eye = [0., 0., 3.];
    pass.camera.look_at = [0.; 3];
    let handle = pass.objects[0].mesh;
    let (_, mut mesh) = pass.assets.get_mesh(handle).unwrap();
    let ranges = &mut Arc::make_mut(&mut mesh).submeshes;
    ranges[0].index_count /= 2;
    let mut second = ranges[0].clone();
    second.first_index += second.index_count;
    ranges.push(second);
    pass.assets.upsert_mesh(handle.uid, mesh);
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    for (offset, visible) in [(-100., true), (0., false), (-100., true)] {
        mutate_objects(&mut frame.pbr_passes[0], |objs| {
            let o = &mut objs[0];
            o.cast_shadow = true;
            o.world_center = [100., 0., 0.]; // valid cached bind-pose bounds outside both frusta
            o.model = Mat4::from_translation(o.world_center.into());
            o.skin = Some(SkinPose(Arc::from([Mat4::from_translation(
                [offset, 0., 0.].into(),
            )])));
        });
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        assert_eq!(renderer.last_skinning_stats().dynamic_bounds, 1);
        let count = if visible { 2 } else { 0 };
        assert_eq!(velocity(&dev).len(), count);
        if visible {
            assert!(velocity(&dev).iter().all(|&(cur, prev)| cur == prev));
        }
        let cmds = dev.last_submission_commands();
        assert_eq!(
            find_pass_commands(&cmds, "ShadowMap")
                .iter()
                .filter(|cmd| matches!(cmd, Cmd::DrawIndexed(..)))
                .count(),
            count
        );
    }
}
