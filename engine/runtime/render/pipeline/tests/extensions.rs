use super::*;
use crate::render::features::RenderFeature;
use crate::render::graph::{AttachmentAccess, RenderGraph};

struct Overlay(&'static str, bool);

struct PreparedView(u64);

impl RenderFeature for Overlay {
    fn name(&self) -> &'static str {
        self.0
    }

    fn prepare(
        &self,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        view: &mut ViewBuildContext<'_>,
        _scene: &mut SceneTextures,
    ) -> Result<()> {
        graph
            .blackboard_mut()
            .insert(PreparedView(view.pass.view_key));
        Ok(())
    }

    fn add_passes(
        &self,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        view: &mut ViewBuildContext<'_>,
    ) -> Result<()> {
        let scene = graph.blackboard().require::<SceneTextures>()?;
        let prepared = graph.blackboard().require::<PreparedView>()?;
        assert_eq!(prepared.0, view.pass.view_key);
        let target = if self.1 {
            scene.output
        } else {
            scene.scene_color
        };
        let mut pass = graph.add_raster_pass(self.name());
        pass.use_color_target(0, target, AttachmentAccess::ReadModifyWrite);
        pass.execute(|_| Ok(()));
        Ok(())
    }
}

#[test]
fn extension_order_scope_removal_and_pipeline_isolation() {
    let mut renderer = PbrRenderer::default();
    let mut dev = FakeDevice::mobile_tbdr();
    let lib = test_shader_library();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let kind = PipelineKind::MainPbr;
    for (slot, name) in [
        (FeaturePoint::BeforePost, "Water"),
        (FeaturePoint::AfterOutput, "UI"),
        (FeaturePoint::AfterOpaque, "Clouds"),
        (FeaturePoint::BeforePost, "Mist"),
    ] {
        renderer
            .extensions
            .insert(kind, slot, Overlay(name, slot == FeaturePoint::AfterOutput))
            .unwrap();
    }
    assert!(
        renderer
            .extensions
            .insert(kind, FeaturePoint::BeforePost, Overlay("Water", false))
            .is_err()
    );
    assert!(
        renderer
            .extensions
            .insert(
                kind,
                FeaturePoint::BeforePost,
                crate::render::features::skybox::SkyboxFeature
            )
            .is_err()
    );
    let mut capture = |renderer: &mut PbrRenderer, number| {
        let frame = Frame {
            number,
            pbr_passes: vec![
                make_test_pass(1, 10, true, true),
                make_test_pass(2, 20, true, true),
            ],
        };
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame)
            .unwrap();
        RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap()
    };
    let snap = capture(&mut renderer, 1);
    let sequence: Vec<_> = snap
        .passes
        .iter()
        .filter(|p| !p.is_culled && p.name != "ShadowMap")
        .map(|p| p.name.as_str())
        .collect();
    let order = [
        "ForwardOpaque",
        "Skybox",
        "Clouds",
        "OpaqueSnapshot",
        "Transparent",
        "Water",
        "Mist",
        "ToneMap",
        "UI",
    ];
    assert_eq!(sequence, order.repeat(2));
    for p in snap.passes.iter().filter(|p| p.name == "Water") {
        let scope = &snap.scopes[p.scope_id as usize];
        assert_eq!(scope.name, "Water");
        assert!(
            snap.scopes[scope.parent.unwrap() as usize]
                .name
                .starts_with("View_")
        );
    }
    renderer.set_pipeline_kind(PipelineKind::Preview);
    assert!(
        !capture(&mut renderer, 2)
            .passes
            .iter()
            .any(|p| ["Water", "Mist", "UI", "Clouds"].contains(&p.name.as_str()))
    );
    renderer.set_pipeline_kind(kind);
    assert!(renderer.extensions.remove(kind, "Water"));
    assert!(!renderer.extensions.remove(kind, "Water"));
    let snap = capture(&mut renderer, 3);
    assert!(!snap.passes.iter().any(|p| p.name == "Water"));
    assert!(snap.passes.iter().any(|p| p.name == "Mist"));
}

#[test]
fn views_sharing_a_target_only_capture_glass_where_needed() {
    let mut renderer = PbrRenderer::default();
    let mut dev = FakeDevice::mobile_tbdr();
    let lib = test_shader_library();
    renderer.set_rg_capture_mode(RgCaptureMode::CaptureNextFrame);
    let frame = Frame {
        number: 1,
        pbr_passes: vec![
            make_test_pass(1, 10, true, false),
            make_test_pass(1, 20, true, true),
        ],
    };
    renderer
        .draw(&mut dev, PbrShaders::web(&lib), &frame)
        .unwrap();
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let glass_views = snap
        .passes
        .iter()
        .filter(|p| p.name == "OpaqueSnapshot")
        .map(|p| snap.scopes[p.scope_id as usize].name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(glass_views, ["View_1_20"]);
}

#[test]
fn extension_can_allocate_use_and_retire_its_own_keyed_history() {
    use crate::render::graph::{
        HistoryFallback, HistoryReuseMode, ResourceStateFlags, RgTextureDesc,
    };
    use std::sync::{Arc, Mutex};

    struct TemporalExt {
        seen_valid: Arc<Mutex<Vec<bool>>>,
    }

    impl RenderFeature for TemporalExt {
        fn name(&self) -> &'static str {
            "TemporalExt"
        }

        fn add_passes(
            &self,
            graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
            view: &mut ViewBuildContext<'_>,
        ) -> Result<()> {
            let slot = graph.history_slot(
                view.pass.view_key,
                "ext_temporal",
                HistoryReuseMode::ExactMatch,
            );
            let desc = RgTextureDesc::d2(view.size[0], view.size[1], SCENE_COLOR);
            let imp = graph.import_history(
                view.device,
                "ExtPrev",
                slot,
                desc,
                HistoryFallback::Black,
            )?;
            self.seen_valid.lock().unwrap().push(imp.is_valid);
            let next = graph.create_texture("ExtNext", desc);
            let mut p = graph.add_raster_pass("TemporalExtPass");
            p.read_texture(imp.handle, ResourceStateFlags::SHADER_READ_PS);
            p.use_color_target(0, next, AttachmentAccess::WriteOverwrite);
            p.execute(|_| Ok(()));
            graph.extract_history(next, slot, ResourceStateFlags::SHADER_READ_PS)?;
            Ok(())
        }
    }

    let seen_valid = Arc::new(Mutex::new(Vec::new()));
    let mut renderer = PbrRenderer::default();
    let mut dev = FakeDevice::default_wgpu_like();
    let lib = test_shader_library();
    renderer
        .extensions
        .insert(
            PipelineKind::MainPbr,
            FeaturePoint::BeforePost,
            TemporalExt {
                seen_valid: seen_valid.clone(),
            },
        )
        .unwrap();

    // Frame 1 & Frame 2 on view_key=10 -> frame 1 invalid, frame 2 valid
    for n in 1..=2 {
        let frame = Frame {
            number: n,
            pbr_passes: vec![make_test_pass(1, 10, false, false)],
        };
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame)
            .unwrap();
    }
    assert_eq!(*seen_valid.lock().unwrap(), vec![false, true]);
    assert_eq!(renderer.rg_cache().history().keyed_slot_count(), 1);

    // Camera cut to view_key=20 -> view 10's extension history slot must be retired!
    let frame3 = Frame {
        number: 3,
        pbr_passes: vec![make_test_pass(1, 20, false, false)],
    };
    renderer
        .draw(&mut dev, PbrShaders::web(&lib), &frame3)
        .unwrap();
    assert_eq!(*seen_valid.lock().unwrap(), vec![false, true, false]);
    assert_eq!(
        renderer.rg_cache().history().keyed_slot_count(),
        1,
        "departed view's extension history slot must be retired after commit"
    );
}

#[test]
fn frame_slot_preserves_offscreen_outputs_on_mid_frame_error() {
    struct FailOnce;
    impl RenderFeature for FailOnce {
        fn name(&self) -> &'static str {
            "FailOnce"
        }
        fn add_passes(
            &self,
            _graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
            _view: &mut ViewBuildContext<'_>,
        ) -> Result<()> {
            Err(Error("injected mid-frame build error".into()))
        }
    }

    let mut renderer = PbrRenderer::default();
    let mut dev = FakeDevice::default_wgpu_like();
    let lib = test_shader_library();
    let frame1 = Frame {
        number: 1,
        pbr_passes: vec![make_test_pass(1, 10, false, false)],
    };
    renderer
        .draw(&mut dev, PbrShaders::web(&lib), &frame1)
        .unwrap();
    let view_before = renderer
        .output(TargetId(1))
        .expect("offscreen output exists after frame 1")
        .clone();

    // Inject mid-frame failure in frame 2
    renderer
        .extensions
        .insert(PipelineKind::MainPbr, FeaturePoint::BeforePost, FailOnce)
        .unwrap();
    let frame2 = Frame {
        number: 2,
        pbr_passes: vec![make_test_pass(1, 10, false, false)],
    };
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame2)
            .is_err()
    );
    assert!(
        renderer.output(TargetId(1)).is_some(),
        "mid-frame error must not drop FrameSlot::offscreen_outputs"
    );

    // Remove failing extension and render frame 3 -> reuses exact same offscreen output view!
    assert!(renderer.extensions.remove(PipelineKind::MainPbr, "FailOnce"));
    let frame3 = Frame {
        number: 3,
        pbr_passes: vec![make_test_pass(1, 10, false, false)],
    };
    renderer
        .draw(&mut dev, PbrShaders::web(&lib), &frame3)
        .unwrap();
    let view_after = renderer.output(TargetId(1)).unwrap();
    assert!(
        view_before.same_resource(view_after),
        "FrameSlot offscreen texture view must survive a failed frame without reallocation"
    );
}
