use super::*;
use crate::render::features::RenderFeature;
use crate::render::graph::{AttachmentAccess, RenderGraph, validate_pass_contract};
use crate::render::skinning::SkinPose;
use gpu::RenderCommand as Cmd;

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

fn skinning_bindings() -> Vec<Binding> {
    let mk = |binding: u32, name: &str, kind: BindingKind, minimum_size: Option<u32>| Binding {
        group: 0,
        binding,
        name: name.into(),
        kind,
        stages: vec![Stage::Compute],
        fields: Vec::new(),
        minimum_size,
    };
    vec![
        mk(
            0,
            "vertices",
            BindingKind::Storage { read_only: true },
            None,
        ),
        mk(
            1,
            "influences",
            BindingKind::Storage { read_only: true },
            None,
        ),
        mk(2, "palette", BindingKind::Storage { read_only: true }, None),
        mk(
            3,
            "deformed",
            BindingKind::Storage { read_only: false },
            None,
        ),
        mk(4, "params", BindingKind::Uniform, Some(32)),
        mk(
            5,
            "morph_offsets",
            BindingKind::Storage { read_only: true },
            None,
        ),
        mk(
            6,
            "morph_deltas",
            BindingKind::Storage { read_only: true },
            None,
        ),
        mk(
            7,
            "morph_weights",
            BindingKind::Storage { read_only: true },
            None,
        ),
    ]
}

fn fixture() -> (ShaderLibraryV2, Frame) {
    let mut lib = storage_shader_library();
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/skinning"),
        path: "engine/skinning.shader.toml".into(),
        domain: crate::fileloader::shader_v2::ShaderDomain::Compute,
        name: "Skinning".into(),
        variants: vec![CompiledVariant {
            pass: "skinning".into(),
            role: "skinning".into(),
            variant_key_hash: compute_variant_key_hash("skinning", &BTreeMap::new(), None),
            values: BTreeMap::new(),
            bindings: skinning_bindings(),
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

fn find_compute_passes<'a>(
    commands: &'a [gpu::Command],
    needle: &str,
) -> Vec<&'a [gpu::ComputeCommand]> {
    commands
        .iter()
        .filter_map(|cmd| match cmd {
            gpu::Command::Compute {
                label, commands, ..
            } if label.contains(needle) => Some(commands.as_slice()),
            _ => None,
        })
        .collect()
}

#[test]
fn skinning_params_contract_matches_five_binding_shader_schema() {
    let (lib, _) = fixture();
    validate_pass_contract(&crate::render::skinning::contract(), &lib).unwrap();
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

    // Advance pose for frame 2; prewarm hold must leave committed stats and history untouched.
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].skin = Some(SkinPose(Arc::from([Mat4::from_translation(
            [0.05, 0., 0.].into(),
        )])));
    });
    renderer.pipeline_cache.clear();
    dev.hold_next_pipeline.set(true);
    assert!(!renderer.draw(&mut dev, shaders, &frame).unwrap());
    assert_eq!(renderer.last_skinning_stats(), stats);
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let (second, prev) = velocity(&dev)[0];
    assert_ne!(first, second);
    assert_eq!(prev, first);
    assert_eq!(renderer.last_skinning_stats().history_resets, 0);

    // Advance pose for frame 3; an abort after compute recording must not publish `first`.
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].skin = Some(SkinPose(Arc::from([Mat4::from_translation(
            [0.1, 0., 0.].into(),
        )])));
    });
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
    assert_eq!(stats.passes, 1);
    assert_eq!(stats.history_resets, 2);
    assert_eq!(stats.primary_visible, 2);
    assert_eq!(
        stats.gpu_bytes,
        64 + 2 * 24 * crate::fileloader::cooked::MeshVertex::STRIDE as u64
    );

    // One spare can only be written by one job when the views diverge.
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].skin = Some(SkinPose(Arc::from([Mat4::from_translation(
            [-0.1, 0., 0.].into(),
        )])));
    });
    mutate_objects(&mut frame.pbr_passes[1], |objs| {
        objs[0].skin = Some(SkinPose(Arc::from([Mat4::from_translation(
            [0.1, 0., 0.].into(),
        )])));
    });
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let split = velocity(&dev);
    assert_eq!(renderer.last_skinning_stats().dispatches, 2);
    assert_eq!(renderer.last_skinning_stats().passes, 1);
    assert_ne!(split[0].0, split[1].0);
    assert!(
        split
            .iter()
            .all(|&(cur, prev)| cur != first && prev == first)
    );

    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].skin = Some(SkinPose(Arc::from([Mat4::from_translation(
            [0.05, 0., 0.].into(),
        )])));
    });
    frame.pbr_passes[1].objects = frame.pbr_passes[0].objects.clone();
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let joined = velocity(&dev);
    assert_eq!(joined[0].0, joined[1].0);
    assert_eq!((joined[0].1, joined[1].1), (split[0].0, split[1].0));
    let mut retired = frame.pbr_passes.pop().unwrap();
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].skin = Some(SkinPose(Arc::from([Mat4::from_translation(
            [0.15, 0., 0.].into(),
        )])));
    });
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let last = velocity(&dev)[0].0;
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].skin = Some(SkinPose(Arc::from([Mat4::from_translation(
            [0.2, 0., 0.].into(),
        )])));
    });
    retired.objects = frame.pbr_passes[0].objects.clone();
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
    for (step, (layers, x, reset)) in [
        (1, 0., true),
        (1, 0.1, false),
        (0, 0.1, false),
        (1, 0.1, true),
        (1, 3., true),
        (1, 3.1, false),
    ]
    .into_iter()
    .enumerate()
    {
        frame.pbr_passes[0].view_layers.primary = layers;
        mutate_objects(&mut frame.pbr_passes[0], |objs| {
            objs[0].model = Mat4::from_translation([x, 0., 0.].into());
            objs[0].skin = Some(SkinPose(Arc::from([Mat4::from_rotation_y(
                step as f32 * 0.05,
            )])));
        });
        assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
        assert_eq!(
            renderer.last_skinning_stats().primary_visible,
            usize::from(layers != 0)
        );
        if layers == 0 {
            assert!(velocity(&dev).is_empty());
            assert_eq!(renderer.last_skinning_stats().dispatches, 0);
            assert_eq!(renderer.last_skinning_stats().palette_bytes, 0);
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

#[test]
fn offscreen_frustum_culled_skinned_actor_skips_dispatch_and_uploads() {
    let (lib, mut frame) = fixture();
    let pass = &mut frame.pbr_passes[0];
    pass.camera.eye = [0., 0., 3.];
    pass.camera.look_at = [0.; 3];
    mutate_objects(pass, |objs| {
        objs[0].model = Mat4::from_translation([0., 0., 50.].into());
        objs[0].world_center = [0., 0., 50.];
        objs[0].cast_shadow = false;
    });
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let shaders = PbrShaders::web(&lib);

    dev.clear_buffer_uploads();
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let stats = renderer.last_skinning_stats();
    assert_eq!(stats.instances, 1);
    assert_eq!(stats.primary_visible, 0);
    assert_eq!(stats.dispatches, 0);
    assert_eq!(stats.passes, 0);
    assert_eq!(stats.vertices, 0);
    assert_eq!(stats.palette_bytes, 0);
    assert!(find_compute_passes(&dev.last_submission_commands(), "Skinning").is_empty());
    assert!(
        !dev.buffer_uploads
            .borrow()
            .iter()
            .any(|(label, _, _)| label == "SkinningPalette" || label == "SkinningParams"),
        "culled skinned actor must not upload palette or dispatch params"
    );

    // Moving the actor into view on the next frame with the exact same pose MUST dispatch
    // because its vertex buffer was never deformed while culled.
    frame.number += 1;
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].model = Mat4::IDENTITY;
        objs[0].world_center = [0.; 3];
    });
    dev.clear_buffer_uploads();
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let stats = renderer.last_skinning_stats();
    assert_eq!(stats.primary_visible, 1);
    assert_eq!(stats.dispatches, 1);
    assert_eq!(stats.passes, 1);
    assert_eq!(stats.palette_bytes, 64);
    assert_eq!(
        find_compute_passes(&dev.last_submission_commands(), "Skinning").len(),
        1
    );
}

#[test]
fn multi_actor_visible_scene_batches_into_single_compute_pass_and_shared_palette_upload() {
    const VISIBLE: usize = 5;
    const CULLED: usize = 2;
    let (lib, mut frame) = fixture();
    let pass = &mut frame.pbr_passes[0];
    pass.camera.eye = [0., 0., 12.];
    pass.camera.look_at = [0.; 3];
    mutate_objects(pass, |objs| {
        let template = objs[0].clone();
        objs.clear();
        for i in 0..VISIBLE {
            let mut o = template.clone();
            o.object_key = (i + 1) as u64;
            let x = (i as f32 - 2.0) * 1.2;
            o.model = Mat4::from_translation([x, 0., 0.].into());
            o.world_center = [x, 0., 0.];
            // Varying bone counts verify tight packing & palette_offset math.
            let mats = vec![Mat4::from_rotation_y(i as f32 * 0.1); i + 1];
            o.skin = Some(SkinPose(Arc::from(mats)));
            objs.push(o);
        }
        for j in 0..CULLED {
            let mut o = template.clone();
            o.object_key = (VISIBLE + j + 1) as u64;
            o.model = Mat4::from_translation([0., 0., 80. + j as f32 * 5.].into());
            o.world_center = [0., 0., 80. + j as f32 * 5.];
            o.skin = Some(SkinPose(Arc::from([Mat4::IDENTITY; 4])));
            objs.push(o);
        }
    });

    let expected_palette_bytes: u64 = (1..=VISIBLE as u64).sum::<u64>() * 64;
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let shaders = PbrShaders::web(&lib);

    dev.clear_buffer_uploads();
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let stats = renderer.last_skinning_stats();
    assert_eq!(stats.instances, VISIBLE + CULLED);
    assert_eq!(stats.primary_visible, VISIBLE);
    assert_eq!(stats.dispatches, VISIBLE);
    assert_eq!(stats.passes, 1);
    assert_eq!(stats.palette_bytes, expected_palette_bytes);

    // Exactly ONE RenderGraph compute pass ("Skinning") with edge to PrePassVelocity.
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let skin_passes: Vec<_> = snap
        .passes
        .iter()
        .filter(|p| p.name.contains("Skinning") && !p.is_culled)
        .collect();
    assert_eq!(skin_passes.len(), 1);
    let vel_pass = snap
        .passes
        .iter()
        .find(|p| p.name.contains("PrePassVelocity"))
        .unwrap();
    assert!(
        snap.edges
            .iter()
            .any(|e| e.from_pass == skin_passes[0].id && e.to_pass == vel_pass.id)
    );

    // Exactly ONE RHI compute pass binding the pipeline ONCE and dispatching VISIBLE times.
    {
        let cmds = dev.last_submission_commands();
        let compute_passes = find_compute_passes(&cmds, "Skinning");
        assert_eq!(compute_passes.len(), 1);
        let pipe_binds = compute_passes[0]
            .iter()
            .filter(|c| matches!(c, gpu::ComputeCommand::Pipeline(_)))
            .count();
        let bg_binds = compute_passes[0]
            .iter()
            .filter(|c| matches!(c, gpu::ComputeCommand::Binding(0, _)))
            .count();
        let dispatches = compute_passes[0]
            .iter()
            .filter(|c| matches!(c, gpu::ComputeCommand::Dispatch(_)))
            .count();
        assert_eq!(pipe_binds, 1);
        assert_eq!(bg_binds, VISIBLE);
        assert_eq!(dispatches, VISIBLE);
    }

    // Exactly ONE shared palette upload and ONE shared params upload.
    {
        let uploads = dev.buffer_uploads.borrow();
        let pal_uploads: Vec<_> = uploads
            .iter()
            .filter(|(label, _, _)| label == "SkinningPalette")
            .collect();
        let param_uploads: Vec<_> = uploads
            .iter()
            .filter(|(label, _, _)| label == "SkinningParams")
            .collect();
        assert_eq!(pal_uploads.len(), 1);
        assert_eq!(pal_uploads[0].2 as u64, expected_palette_bytes);
        assert_eq!(param_uploads.len(), 1);
        let align = gpu::Device::capabilities(&dev)
            .min_uniform_buffer_offset_alignment
            .max(16) as usize;
        assert_eq!(param_uploads[0].2, VISIBLE * align);
    }

    // Second animating frame reuses the cached shared palette and params GPU buffers.
    frame.number += 1;
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        for (i, o) in objs.iter_mut().take(VISIBLE).enumerate() {
            let mats = vec![Mat4::from_rotation_y((i + 1) as f32 * 0.2); i + 1];
            o.skin = Some(SkinPose(Arc::from(mats)));
        }
    });
    dev.clear_buffer_uploads();
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    assert_eq!(renderer.last_skinning_stats().dispatches, VISIBLE);
    assert_eq!(renderer.last_skinning_stats().passes, 1);
    {
        let created = dev.created_buffers.borrow();
        let pal_allocs = created
            .iter()
            .filter(|(label, _, _)| label == "SkinningPalette")
            .count();
        let param_allocs = created
            .iter()
            .filter(|(label, _, _)| label == "SkinningParams")
            .count();
        assert_eq!(
            (pal_allocs, param_allocs),
            (1, 1),
            "shared palette and params buffers must be reused across frames without reallocation"
        );
    }
}

#[test]
fn stationary_unchanged_pose_skips_compute_preserves_buffers_and_rolls_back_on_abort() {
    let (lib, mut frame) = fixture();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let shaders = PbrShaders::web(&lib);

    // Frame 1: Pose A -> dispatches into buf_a.
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let (buf_a, prev_a) = velocity(&dev)[0];
    assert_eq!(buf_a, prev_a);
    assert_eq!(renderer.last_skinning_stats().dispatches, 1);
    assert_eq!(renderer.last_skinning_stats().passes, 1);

    // Frame 2: Pose A -> Pose B -> dispatches into buf_b with prev = buf_a.
    let pose_b = SkinPose(Arc::from([Mat4::from_translation([0.1, 0., 0.].into())]));
    frame.number += 1;
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].skin = Some(pose_b.clone());
    });
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let (buf_b, prev_b) = velocity(&dev)[0];
    assert_ne!(buf_b, buf_a);
    assert_eq!(prev_b, buf_a);
    assert_eq!(renderer.last_skinning_stats().dispatches, 1);
    assert_eq!(renderer.last_skinning_stats().history_resets, 0);

    // Frame 3: Pose B unchanged -> skip compute! Both current and prev reuse buf_b.
    frame.number += 1;
    dev.clear_buffer_uploads();
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    assert_eq!(velocity(&dev), [(buf_b, buf_b)]);
    let stats_f3 = renderer.last_skinning_stats();
    assert_eq!(stats_f3.dispatches, 0);
    assert_eq!(stats_f3.passes, 0);
    assert_eq!(stats_f3.palette_bytes, 0);
    assert_eq!(stats_f3.vertices, 0);
    assert_eq!(stats_f3.history_resets, 0);
    assert!(find_compute_passes(&dev.last_submission_commands(), "Skinning").is_empty());
    assert!(
        !dev.buffer_uploads
            .borrow()
            .iter()
            .any(|(label, _, _)| label == "SkinningPalette" || label == "SkinningParams")
    );

    // Frame 4: Insert a brand-new actor of the same mesh size BEFORE the stationary actor.
    // The new actor must NOT steal or overwrite the stationary actor's buffer pair.
    frame.number += 1;
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        let mut newcomer = objs[0].clone();
        newcomer.object_key = 99;
        newcomer.model = Mat4::from_translation([0., 1.5, 0.].into());
        newcomer.world_center = [0., 1.5, 0.];
        newcomer.skin = Some(SkinPose(Arc::from([Mat4::from_rotation_z(0.25)])));
        objs.insert(0, newcomer);
    });
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let stats_f4 = renderer.last_skinning_stats();
    assert_eq!(stats_f4.dispatches, 1);
    assert_eq!(stats_f4.passes, 1);
    let vel_f4 = velocity(&dev);
    assert_eq!(vel_f4.len(), 2);
    assert!(
        vel_f4.contains(&(buf_b, buf_b)),
        "stationary actor must retain its buffer pair (buf_b, buf_b)"
    );
    assert!(
        vel_f4
            .iter()
            .any(|&(cur, prev)| cur != buf_b && cur != buf_a && cur == prev),
        "newcomer must allocate its own pair without touching stationary actor's buffers"
    );

    // Frame 5: Abort while transitioning Actor 1 to Pose C -> committed stationary state survives.
    frame.number += 1;
    let pose_c = SkinPose(Arc::from([Mat4::from_translation([0.2, 0., 0.].into())]));
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs.remove(0); // drop newcomer, keep Actor 1
        objs[0].skin = Some(pose_c.clone());
    });
    let kind = PipelineKind::MainPbr;
    renderer
        .extensions
        .insert(kind, FeaturePoint::AfterOutput, Abort)
        .unwrap();
    let failed = renderer.draw(&mut dev, shaders, &frame).unwrap_err();
    assert!(failed.0.contains("abort skin frame"));
    assert!(renderer.extensions.remove(kind, "AbortSkinFrame"));
    assert_eq!(renderer.last_skinning_stats(), stats_f4);

    // Retrying with Pose B must still see Pose B committed in buf_b (dispatches == 0).
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].skin = Some(pose_b);
    });
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    assert_eq!(renderer.last_skinning_stats().dispatches, 0);
    assert_eq!(velocity(&dev), [(buf_b, buf_b)]);

    // Frame 6: Transition Pose B -> Pose C resumes continuous ping-pong into buf_a with prev = buf_b.
    frame.number += 1;
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].skin = Some(pose_c);
    });
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    assert_eq!(renderer.last_skinning_stats().dispatches, 1);
    assert_eq!(renderer.last_skinning_stats().history_resets, 0);
    assert_eq!(velocity(&dev), [(buf_a, buf_b)]);
}

#[test]
fn shadow_and_planar_only_skinned_actors_deform_without_primary_visibility() {
    // 1. Shadow-only skinned actor behind the primary camera.
    let (lib, mut frame) = fixture();
    let pass = &mut frame.pbr_passes[0];
    pass.lights = vec![shadow_test_pass().lights[1]];
    pass.camera.eye = [0., 0., 3.];
    pass.camera.look_at = [0.; 3];
    mutate_objects(pass, |objs| {
        objs[0].cast_shadow = true;
        // Behind the primary camera (+Z = 5 > eye.z = 3), yet within the point light range (12) at (0, 2.5, 0).
        objs[0].model = Mat4::from_translation([0., 0., 5.].into());
        objs[0].world_center = [0., 0., 5.];
    });
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let shaders = PbrShaders::web(&lib);
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let stats = renderer.last_skinning_stats();
    assert_eq!(stats.primary_visible, 0);
    assert_eq!(stats.dispatches, 1);
    assert_eq!(stats.passes, 1);
    assert!(velocity(&dev).is_empty());
    assert!(
        find_pass_commands(&dev.last_submission_commands(), "ShadowMap")
            .iter()
            .any(|cmd| matches!(cmd, Cmd::DrawIndexed(..))),
        "shadow-only skinned actor must draw into ShadowMap"
    );

    // 2. Planar mirror-only skinned actor behind the primary camera.
    let (lib, mut frame) = fixture();
    let pass = &mut frame.pbr_passes[0];
    pass.camera.eye = [0., 0., 3.];
    pass.camera.look_at = [0.; 3];
    let rigid_cube = pass.assets.mesh_handle(builtin_uids::cube_mesh());
    mutate_objects(pass, |objs| {
        let mut skinned = objs[0].clone();
        skinned.object_key = 2;
        skinned.cast_shadow = false;
        skinned.model = Mat4::from_translation([0., 0., 6.].into());
        skinned.world_center = [0., 0., 6.];

        // Rigid mirror at origin facing +Z (front face z = +0.5) reflects the skinned actor at z = 6.
        objs[0].mesh = rigid_cube;
        objs[0].skin = None;
        objs[0].reflection_plane = Some([0., 0., 1., -0.5]);
        objs.push(skinned);
    });
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame)
            .unwrap()
    );
    let stats = renderer.last_skinning_stats();
    assert_eq!(stats.primary_visible, 0);
    assert_eq!(stats.dispatches, 1);
    assert_eq!(stats.passes, 1);
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let skin_id = snap
        .passes
        .iter()
        .find(|p| p.name == "Skinning" && !p.is_culled)
        .unwrap()
        .id;
    assert!(
        snap.edges.iter().any(|e| {
            e.from_pass == skin_id
                && snap
                    .passes
                    .iter()
                    .find(|p| p.id == e.to_pass)
                    .is_some_and(|p| p.name.starts_with("Planar"))
        }),
        "planar-only skinned actor must create a RenderGraph dependency from Skinning to Planar passes"
    );
}

#[test]
fn dqs_uses_half_palette_bandwidth_and_falls_back_to_lbs_on_non_uniform_scale() {
    use crate::render::skinning::SkinMode;
    use glam::Vec3;
    let (lib, mut frame) = fixture();
    let rigid_pose = SkinPose(Arc::from([
        Mat4::from_rotation_translation(glam::Quat::from_rotation_y(0.75), Vec3::new(0.1, 0.2, 0.0)),
        Mat4::from_rotation_translation(glam::Quat::from_rotation_z(-0.5), Vec3::new(-0.2, 0.0, 0.1)),
    ]));
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].skin = Some(rigid_pose.clone());
        objs[0].skin_mode = SkinMode::DualQuaternion;
    });
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let shaders = PbrShaders::web(&lib);
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let stats = renderer.last_skinning_stats();
    assert_eq!(stats.dispatches, 1);
    assert_eq!(
        stats.palette_bytes,
        2 * 32,
        "rigid DQS palette must pack 32 B/joint (half of 64 B LBS)"
    );

    // Non-uniform scale must silently fall back to 64 B/joint LBS without error.
    let scaled_pose = SkinPose(Arc::from([
        Mat4::from_scale(Vec3::new(1.5, 0.8, 1.0)),
        Mat4::IDENTITY,
    ]));
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].skin = Some(scaled_pose.clone());
        objs[0].skin_mode = SkinMode::DualQuaternion;
    });
    frame.number += 1;
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let stats = renderer.last_skinning_stats();
    assert_eq!(stats.dispatches, 1);
    assert_eq!(
        stats.palette_bytes,
        2 * 64,
        "non-uniform scale under SkinMode::DualQuaternion must fall back cleanly to 64 B/joint LBS"
    );
}

#[test]
fn morph_only_mesh_deforms_updates_velocity_vb_and_skips_when_stationary() {
    use crate::animation::MorphWeights;
    use crate::fileloader::cooked::{MorphDelta, MorphTargets};

    let (lib, mut frame) = fixture();
    let pass = &mut frame.pbr_passes[0];
    let mut mesh = crate::scene::assets::fallback_cube_mesh();
    let deltas: Vec<MorphDelta> = (0..mesh.vertices.len())
        .map(|i| MorphDelta {
            vertex_index: i as u32,
            dp: [0.0, 0.25, 0.0],
            dn: [0.0; 3],
            dt: [0.0; 3],
        })
        .collect();
    mesh.morph_targets = Some(
        MorphTargets::build_sparse(vec!["Lift".into()], vec![0.0], vec![deltas], 1e-6).unwrap(),
    );
    let uid = AssetUid::deterministic("test", "/morph_only_cube");
    let morph_mesh = pass.assets.upsert_mesh(uid, Arc::new(mesh));
    mutate_objects(pass, |objs| {
        objs[0].mesh = morph_mesh;
        objs[0].skin = None;
        objs[0].morph = Some(MorphWeights::new(Arc::from([0.5f32])));
    });

    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let shaders = PbrShaders::web(&lib);

    // Frame 1: morph-only mesh executes compute deformation and writes velocity VB.
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let s1 = renderer.last_skinning_stats();
    assert_eq!(s1.dispatches, 1);
    assert_eq!(s1.palette_bytes, 0);
    let v1 = velocity(&dev);
    assert_eq!(v1.len(), 1);
    assert_eq!(v1[0].0, v1[0].1, "first frame resets previous VB to current");

    // Frame 2: identical MorphWeights must skip Compute dispatch while preserving velocity history.
    frame.number += 1;
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let s2 = renderer.last_skinning_stats();
    assert_eq!(s2.dispatches, 0, "stationary morph mesh must skip compute pass");
    assert_eq!(s2.passes, 0);

    // Frame 3: changed MorphWeights re-dispatches and swaps current/prev VBs for motion vectors.
    mutate_objects(&mut frame.pbr_passes[0], |objs| {
        objs[0].morph = Some(MorphWeights::new(Arc::from([1.0f32])));
    });
    frame.number += 1;
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    let s3 = renderer.last_skinning_stats();
    assert_eq!(s3.dispatches, 1);
    let v3 = velocity(&dev);
    assert_eq!(v3.len(), 1);
    assert_ne!(
        v3[0].0, v3[0].1,
        "morph weight change must bind distinct current and previous deformed VBs for velocity"
    );
}
