use super::*;
use crate::fileloader::cooked::{LightData, LightKind};
use crate::render::pbr::PbrLight;
use crate::render::{
    LightGridStatus::{self, *},
    LightingDiagnostics,
    LightingFallback::{self, *},
    OpaqueLightingPath as Actual,
};
use crate::rhi::gpu::Device;
use post_stack::deferred_library;
use std::cell::RefCell;

fn lit_frame() -> Frame {
    let mut pass = make_test_pass(1, 101, false, false);
    pass.lights.push(PbrLight {
        model: Mat4::from_translation([0.0, 2.5, 0.0].into()),
        data: LightData {
            kind: LightKind::Point,
            cast_shadow: false,
            ..Default::default()
        },
    });
    Frame {
        number: 1,
        pbr_passes: vec![pass],
        ui_passes: vec![],
    }
}

fn live(graph: &RgDebugSnapshot, name: &str) -> bool {
    graph
        .passes
        .iter()
        .any(|p| p.name == name && p.exec_order.is_some())
}

// Check an independently specified expectation against both the submitted
// commands and the graph. An empty clear pass alone cannot establish a path.
fn check_draw(
    renderer: &mut PbrRenderer,
    dev: &mut FakeDevice,
    lib: &ShaderLibraryV2,
    frame: &Frame,
    expected: (
        LightingPath,
        Option<LightingFallback>,
        Actual,
        LightGridStatus,
    ),
) -> RgDebugSnapshot {
    let (planned, fallback, actual, grid) = expected;
    let requested = renderer.lighting_path();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    assert!(renderer.draw(dev, PbrShaders::web(lib), frame).unwrap());
    dev.validate_last_submission_bind_groups().unwrap();
    let graph = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let cmds = dev.last_submission_commands();
    let deferred = actual == Actual::Deferred;
    assert_eq!(live(&graph, "GBuffer"), deferred);
    assert_eq!(live(&graph, "TiledLighting"), deferred);
    assert_eq!(live(&graph, "ForwardOpaque"), !deferred);
    let name = if deferred { "GBuffer" } else { "ForwardOpaque" };
    assert!(
        find_pass_commands(&cmds, name)
            .iter()
            .any(|c| matches!(c, gpu::RenderCommand::DrawIndexed(..))),
        "{name} missing indexed draw for {expected:?}"
    );
    assert_eq!(live(&graph, "LightTiles"), grid == Scheduled);
    let dispatched = cmds.iter().any(|cmd| {
        matches!(cmd,
            gpu::Command::Compute { label, commands, .. } if label.contains("LightTiles")
                && commands.iter().any(|c| matches!(c, gpu::ComputeCommand::Dispatch(_)))
        )
    });
    assert_eq!(dispatched, grid == Scheduled, "{expected:?}");
    assert_eq!(renderer.lighting_path(), requested);
    assert_eq!(
        renderer.lighting_diagnostics(frame.pbr_passes[0].view_key),
        Some(LightingDiagnostics {
            requested,
            planned,
            fallback,
            actual: Some(actual),
            grid,
            forward_opaque_extras: false,
        })
    );
    graph
}

#[test]
fn deferred_device_limits_and_recovery_match_recorded_draws() {
    use LightingPath::{Deferred, TiledForward};
    let lib = deferred_library();
    let frame = lit_frame();
    let mut renderer = PbrRenderer::default();
    let mut caps = FakeDevice::default_wgpu_like().capabilities();
    for (attachments, bytes, slots, reason) in [
        (5, 40, 16, None),
        (4, 40, 16, Some(ColorAttachments(4))),
        (5, 39, 16, Some(ColorBytesPerSample(39))),
        (5, 40, 15, Some(SampledTexturesPerStage(15))),
        (5, 40, 16, None),
    ] {
        caps.max_color_attachments = attachments;
        caps.max_color_attachment_bytes_per_sample = bytes;
        caps.max_sampled_textures_per_shader_stage = slots;
        let expected = if reason.is_some() {
            (TiledForward, reason, Actual::TiledForward, Scheduled)
        } else {
            (Deferred, None, Actual::Deferred, Scheduled)
        };
        check_draw(
            &mut renderer,
            &mut FakeDevice::new(caps),
            &lib,
            &frame,
            expected,
        );
    }
}

#[test]
fn scene_depth_gates_lighting_but_shadow_depth_only_gates_post() {
    use LightingPath::{Deferred, Forward};
    let lib = deferred_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let mut frame = lit_frame();
    frame.pbr_passes[0].post_process.taa = true;
    for missing in [Some(DEPTH), Some(SHADOW_DEPTH), None] {
        dev.no_sampled_format = missing;
        let expected = if missing == Some(gfx::Format::Depth24PlusStencil8) {
            (
                Forward,
                Some(SceneDepthNotSampleable),
                Actual::Forward,
                Disabled,
            )
        } else {
            (Deferred, None, Actual::Deferred, Scheduled)
        };
        let graph = check_draw(&mut renderer, &mut dev, &lib, &frame, expected);
        assert_eq!(renderer.post_warning().is_some(), missing.is_some());
        assert_eq!(live(&graph, "TemporalAA"), missing.is_none());
    }
}

#[test]
fn missing_system_or_material_program_reports_the_first_unavailable_role() {
    use LightingPath::{Forward, TiledForward};
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let frame = lit_frame();
    for (role, planned, actual, grid) in [
        ("build_light_tiles", Forward, Actual::Forward, Disabled),
        ("velocity_opaque", Forward, Actual::Forward, Disabled),
        (
            "tiled_lighting",
            TiledForward,
            Actual::TiledForward,
            Scheduled,
        ),
        ("deferred", TiledForward, Actual::TiledForward, Scheduled),
    ] {
        let mut lib = deferred_library();
        for shader in &mut lib.shaders {
            shader.variants.retain(|v| v.role != role);
        }
        check_draw(
            &mut renderer,
            &mut dev,
            &lib,
            &frame,
            (planned, Some(MissingBuiltin(role)), actual, grid),
        );
    }
}

#[test]
fn policies_preview_and_empty_grid_are_distinct() {
    use LightingPath::{Forward, TiledForward};
    let lib = deferred_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let mut frame = lit_frame();
    renderer.set_lighting_path(Forward);
    check_draw(
        &mut renderer,
        &mut dev,
        &lib,
        &frame,
        (Forward, None, Actual::Forward, Disabled),
    );
    renderer.set_lighting_path(TiledForward);
    check_draw(
        &mut renderer,
        &mut dev,
        &lib,
        &frame,
        (TiledForward, None, Actual::TiledForward, Scheduled),
    );
    frame.pbr_passes[0].lights.clear();
    check_draw(
        &mut renderer,
        &mut dev,
        &lib,
        &frame,
        (TiledForward, None, Actual::Forward, NoLocalLights),
    );
    renderer.set_pipeline_kind(PipelineKind::Preview);
    check_draw(
        &mut renderer,
        &mut dev,
        &lib,
        &frame,
        (Forward, Some(Preview), Actual::Forward, Disabled),
    );
}

#[test]
fn preview_reports_only_a_change_of_policy() {
    let lib = deferred_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::with_pipeline(PipelineKind::Preview);
    let frame = lit_frame();
    for requested in [
        LightingPath::TiledForward,
        LightingPath::DeferredPrimary,
        LightingPath::Deferred,
        LightingPath::Forward,
    ] {
        renderer.set_lighting_path(requested);
        let fallback = (requested != LightingPath::Forward).then_some(Preview);
        check_draw(
            &mut renderer,
            &mut dev,
            &lib,
            &frame,
            (LightingPath::Forward, fallback, Actual::Forward, Disabled),
        );
    }
}

// FakeDevice retains layouts for validation but drops the resources supplied to
// bind_group. Keep the exact buffer, offset and size by live group identity so
// the command trace can compare a dispatch's output to a draw's active binding.
type BufferRange = (usize, u64, Option<u64>);
struct GridProbe {
    dev: FakeDevice,
    groups: RefCell<HashMap<usize, BTreeMap<u32, BufferRange>>>,
}

macro_rules! delegate_to_fake {
    ($(fn $method:ident($($arg:ident: $ty:ty),*) -> $out:ty;)+) => {
        $(fn $method(&self, $($arg: $ty),*) -> $out {
            self.dev.$method($($arg),*)
        })+
    };
}

impl Device for GridProbe {
    delegate_to_fake! {
        fn id() -> gfx::DeviceId;
        fn capabilities() -> gpu::Capabilities;
        fn supports_texture(format: gfx::Format, usage: gpu::TextureUsage) -> bool;
        fn buffer(size: u64, usage: gpu::BufferUsage) -> Result<gfx::Buffer>;
        fn labeled_buffer(label: &str, size: u64, usage: gpu::BufferUsage) -> Result<gfx::Buffer>;
        fn upload_buffer(buffer: &gfx::Buffer, offset: u64, bytes: &[u8]) -> Result<()>;
        fn texture(desc: gpu::TextureDesc) -> Result<gfx::Texture>;
        fn labeled_texture(label: &str, desc: gpu::TextureDesc) -> Result<gfx::Texture>;
        fn view_as(texture: &gfx::Texture, desc: gpu::ViewDesc) -> Result<gfx::TextureView>;
        fn upload_texture(texture: &gfx::Texture, bytes: &[u8]) -> Result<()>;
        fn upload_texture_mip(texture: &gfx::Texture, mip: u32, layer: u32, w: u32, h: u32, bytes: &[u8]) -> Result<()>;
        fn sampler() -> Result<gfx::Sampler>;
        fn sampler_with(desc: gfx::SamplerDesc) -> Result<gfx::Sampler>;
        fn create_shader_module(desc: &gpu::ShaderModuleDesc<'_>) -> Result<gpu::ShaderModule>;
        fn bind_group_layout(entries: &[gpu::BindingLayoutEntry]) -> Result<gpu::BindGroupLayout>;
        fn graphics_pipeline(desc: &gpu::GraphicsPipelineDesc<'_>) -> Result<gfx::GraphicsPipeline>;
        fn prepare_graphics_pipeline(desc: &gpu::GraphicsPipelineDesc<'_>) -> Result<Option<gfx::GraphicsPipeline>>;
        fn compute_pipeline(desc: &gpu::ComputePipelineDesc<'_>) -> Result<gpu::ComputePipeline>;
        fn queue() -> &dyn gpu::Queue;
    }

    fn surface(&mut self) -> &mut dyn gpu::Surface {
        self.dev.surface()
    }

    fn read_rgba<'a>(&'a self, texture: &'a gfx::Texture) -> gfx::Readback<'a> {
        self.dev.read_rgba(texture)
    }

    fn read_buffer<'a>(
        &'a self,
        buffer: &'a gfx::Buffer,
        range: std::ops::Range<u64>,
        submission: gpu::SubmissionId,
    ) -> gfx::Readback<'a> {
        self.dev.read_buffer(buffer, range, submission)
    }

    fn bind_group(
        &self,
        layout: &gpu::BindGroupLayout,
        entries: &[gpu::BindingEntry<'_>],
    ) -> Result<gfx::Bindings> {
        let group = self.dev.bind_group(layout, entries)?;
        let buffers = entries
            .iter()
            .filter_map(|e| {
                let range = match e.resource {
                    gpu::Binding::Buffer(buf) => (buf.resource_key(), 0, None),
                    gpu::Binding::BufferSlice {
                        buffer,
                        offset,
                        size,
                    } => (buffer.resource_key(), offset, size),
                    _ => return None,
                };
                Some((e.binding, range))
            })
            .collect();
        self.groups
            .borrow_mut()
            .insert(group.resource_key(), buffers);
        Ok(group)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum TileBinding {
    Lite,
    Empty,
    ViewGrid,
}

impl GridProbe {
    fn new() -> Self {
        Self {
            dev: FakeDevice::default_wgpu_like(),
            groups: RefCell::default(),
        }
    }

    fn trace(&self) -> (usize, Vec<TileBinding>) {
        let groups = self.groups.borrow();
        let mut grids = HashMap::new();
        let mut draws = Vec::new();
        for cmd in self.dev.last_submission_commands().iter() {
            let mut active = None;
            match cmd {
                gpu::Command::Compute {
                    label, commands, ..
                } if label.contains("LightTiles") => {
                    for c in commands {
                        match c {
                            gpu::ComputeCommand::Binding(0, group) => {
                                active = Some(&groups[&group.resource_key()])
                            }
                            gpu::ComputeCommand::Dispatch(_) => {
                                let g0 = active.expect("dispatch without group 0");
                                assert!(g0[&3].2.is_some());
                                assert!(grids.insert(g0[&0], g0[&3]).is_none());
                            }
                            _ => {}
                        }
                    }
                }
                gpu::Command::Render {
                    label, commands, ..
                } if label.contains("ForwardOpaque") && !label.contains("Extras") => {
                    for c in commands {
                        match c {
                            gpu::RenderCommand::Binding(0, group, _) => {
                                active = Some(&groups[&group.resource_key()])
                            }
                            gpu::RenderCommand::DrawIndexed(..) => {
                                let g0 = active.expect("opaque draw without group 0");
                                draws.push(match g0.get(&11) {
                                    None => TileBinding::Lite,
                                    Some((_, _, None)) => TileBinding::Empty,
                                    Some(range) => {
                                        assert_eq!(
                                            grids.get(&g0[&0]),
                                            Some(range),
                                            "wrong view or tile slice"
                                        );
                                        TileBinding::ViewGrid
                                    }
                                });
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        draws.sort_unstable();
        (grids.len(), draws)
    }
}

fn grid_fixture() -> (ShaderLibraryV2, Frame) {
    let mut lib = deferred_library();
    let mut frame = lit_frame();
    post_stack::add_unlit_lite(&mut lib, &mut frame.pbr_passes[0]);
    // The minimal mock normally reflects only view. Include the real storage
    // output of system/light_tiles.wesl to observe the writable slice.
    let tiles = lib
        .shaders
        .iter_mut()
        .flat_map(|s| &mut s.variants)
        .find(|v| v.role == "build_light_tiles")
        .unwrap();
    tiles.bindings.push(Binding {
        group: 0,
        binding: 3,
        name: "tiles".into(),
        kind: BindingKind::Storage { read_only: false },
        stages: vec![Stage::Compute],
        fields: vec![],
        minimum_size: None,
    });
    (lib, frame)
}

#[test]
fn tiled_forward_requires_a_draw_with_the_dispatched_grid_bound() {
    use TileBinding::*;
    let (lib, base) = grid_fixture();
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(LightingPath::TiledForward);
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut probe = GridProbe::new();
    let mut results = vec![];
    let mut expected = vec![];
    for (case, bindings, actual) in [
        ("full", vec![ViewGrid], Actual::TiledForward),
        ("lite", vec![Lite], Actual::Forward),
        ("mixed", vec![Lite, ViewGrid], Actual::TiledForward),
        ("culled_full", vec![Lite], Actual::Forward),
        ("no_lights", vec![Lite, Empty], Actual::Forward),
    ] {
        let mut frame = base.clone();
        let pass = &mut frame.pbr_passes[0];
        if case == "no_lights" {
            pass.lights.clear();
        }
        mutate_objects(pass, |objects| match case {
            "full" => objects.truncate(1),
            "lite" => {
                objects.remove(0);
            }
            "culled_full" => objects[0].world_center = [1e6; 3],
            _ => {}
        });
        assert!(
            renderer
                .draw(&mut probe, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        probe.dev.validate_last_submission_bind_groups().unwrap();
        let graph = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let scheduled = case != "no_lights";
        assert!(live(&graph, "ForwardOpaque"));
        assert_eq!(live(&graph, "LightTiles"), scheduled);
        let (dispatches, draws) = probe.trace();
        assert_eq!(dispatches, usize::from(scheduled), "{case}");
        assert_eq!(draws, bindings, "{case}");
        let report = renderer.lighting_diagnostics(101).unwrap();
        assert_eq!(report.planned, LightingPath::TiledForward);
        assert_eq!(report.fallback, None);
        assert_eq!(
            report.grid,
            if scheduled { Scheduled } else { NoLocalLights }
        );
        assert!(!report.forward_opaque_extras);
        results.push((case, dispatches, draws, report.actual));
        expected.push((case, dispatches, bindings, Some(actual)));
    }
    assert_eq!(results, expected);
}

#[test]
fn pending_full_pipeline_leaves_only_lite_until_ready() {
    for stage in ["forward", "velocity"] {
        check_pending_full(stage);
    }
}

fn check_pending_full(stage: &'static str) {
    use TileBinding::*;
    let (lib, mut frame) = grid_fixture();
    if stage == "velocity" {
        // The masked surface has its own velocity variant. Delaying just that
        // variant leaves a Full group in the table but no Full draw using it.
        let pass = &mut frame.pbr_passes[0];
        let mut mat = ResolvedMaterialV2::default_standard_lit();
        mat.render_state.blend = MaterialBlendMode::Mask;
        mat.recompute_compile_key();
        let mask = pass.assets.upsert_material(
            AssetUid::deterministic("falx.test", "/mat/full_mask"),
            Arc::new(mat),
        );
        mutate_objects(pass, |objects| objects[0].materials = vec![Some(mask)]);
    }
    let mut probe = GridProbe::new();
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(LightingPath::TiledForward);
    frame.pbr_passes[0].target.kind = TargetKind::Present;
    // Warm Lite before delaying the previously unseen Full material's PSO.
    let mut lite = frame.clone();
    mutate_objects(&mut lite.pbr_passes[0], |objects| {
        objects.remove(0);
    });
    let shaders = PbrShaders::web(&lib);
    assert!(renderer.draw(&mut probe, shaders, &lite).unwrap());
    for pending in [true, false] {
        probe.dev.hold_pipeline.set(pending.then_some(stage));
        assert!(renderer.draw(&mut probe, shaders, &frame).unwrap());
        probe.dev.validate_last_submission_bind_groups().unwrap();
        assert_eq!(renderer.last_frame_prewarmed(), !pending, "{stage}");
        let (draws, actual) = if pending {
            (vec![Lite], Actual::Forward)
        } else {
            (vec![Lite, ViewGrid], Actual::TiledForward)
        };
        assert_eq!(probe.trace(), (1, draws), "{stage}");
        let report = renderer.lighting_diagnostics(101).unwrap();
        assert_eq!(report.grid, Scheduled);
        assert_eq!(report.actual, Some(actual), "{stage}");
    }
}

#[test]
fn two_active_grids_do_not_share_a_forward_reading() {
    let (lib, mut frame) = grid_fixture();
    let mut full = frame.pbr_passes[0].clone();
    full.view_key = 202;
    full.target.id = TargetId(2);
    full.target.width = 96;
    mutate_objects(&mut full, |objects| objects.truncate(1));
    mutate_objects(&mut frame.pbr_passes[0], |objects| {
        objects.remove(0);
    });
    frame.pbr_passes.push(full);
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(LightingPath::TiledForward);
    let mut probe = GridProbe::new();
    for _ in 0..2 {
        assert!(
            renderer
                .draw(&mut probe, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        probe.dev.validate_last_submission_bind_groups().unwrap();
        assert_eq!(
            probe.trace(),
            (2, vec![TileBinding::Lite, TileBinding::ViewGrid])
        );
        for (key, actual) in [(101, Actual::Forward), (202, Actual::TiledForward)] {
            let report = renderer.lighting_diagnostics(key).unwrap();
            assert_eq!(report.grid, Scheduled);
            assert_eq!(report.actual, Some(actual));
        }
        frame.pbr_passes.reverse();
    }
}

#[test]
fn primary_deferred_does_not_report_the_mirror_forward_pass() {
    use LightingPath::{Deferred, DeferredPrimary};
    let lib = deferred_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let mut pass = make_test_pass(1, 101, false, false);
    pass.camera.eye = [0.0, 0.0, 3.0];
    pass.camera.look_at = [0.0; 3];
    mutate_objects(&mut pass, |objects| {
        objects[0].reflection_plane = Some([0.0, 0.0, 1.0, -0.5]);
    });
    let frame = Frame {
        number: 1,
        pbr_passes: vec![pass],
        ui_passes: vec![],
    };
    for path in [DeferredPrimary, Deferred] {
        renderer.set_lighting_path(path);
        let graph = check_draw(
            &mut renderer,
            &mut dev,
            &lib,
            &frame,
            (path, None, Actual::Deferred, NoLocalLights),
        );
        assert_eq!(live(&graph, "PlanarOpaque_0"), path == DeferredPrimary);
        assert_eq!(live(&graph, "PlanarGBuffer_0"), path == Deferred);
    }
}

#[test]
fn only_successful_submissions_replace_the_keyed_camera_set() {
    let lib = deferred_library();
    let shaders = PbrShaders::web(&lib);
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(LightingPath::TiledForward);
    let mut frame = lit_frame();
    frame.pbr_passes.push(make_test_pass(2, 202, false, false));
    assert_eq!(renderer.lighting_diagnostics(101), None);
    for _ in 0..2 {
        assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
        assert_eq!(
            renderer.lighting_diagnostics(101).unwrap().actual,
            Some(Actual::TiledForward)
        );
        assert_eq!(
            renderer.lighting_diagnostics(202).unwrap().actual,
            Some(Actual::Forward)
        );
        frame.pbr_passes.reverse();
    }
    let previous = renderer.lighting_diagnostics(101);
    renderer.set_lighting_path(LightingPath::Deferred);
    assert!(!renderer.draw(&mut dev, shaders, &Frame::default()).unwrap());
    assert_eq!(renderer.lighting_diagnostics(101), previous);
    frame.pbr_passes.truncate(1);
    frame.pbr_passes[0].target.kind = TargetKind::Present;
    renderer.pipeline_cache.clear();
    dev.hold_next_pipeline.set(true);
    assert!(!renderer.draw(&mut dev, shaders, &frame).unwrap());
    assert_eq!(renderer.lighting_diagnostics(101), previous);
    assert!(renderer.lighting_diagnostics(202).is_some());
    assert!(renderer.draw(&mut dev, shaders, &frame).unwrap());
    assert_eq!(
        renderer.lighting_diagnostics(101).unwrap().actual,
        Some(Actual::Deferred)
    );
    assert_eq!(renderer.lighting_diagnostics(202), None);
}
