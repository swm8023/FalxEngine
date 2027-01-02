use super::*;
use crate::render::features::RenderFeature;
use crate::render::graph::RenderGraph;

fn frame(ids: &[u32]) -> Frame {
    Frame {
        // Output selection must follow queue submission even if the caller repeats a number.
        number: 1,
        pbr_passes: ids
            .iter()
            .map(|&id| make_test_pass(id, u64::from(id), false, false))
            .collect(),
        ui_passes: Vec::new(),
    }
}

#[test]
fn reuse_of_lower_slot_publishes_all_new_targets() {
    let mut renderer = PbrRenderer::default();
    let mut dev = FakeDevice::default_wgpu_like();
    let lib = test_shader_library();
    let frame = frame(&[1, 2]);
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame)
            .unwrap()
    );

    // FakeQueue completes immediately. Model slot 0 becoming available again after
    // the previous frame was submitted in slot 1.
    renderer.frames.insert(0, FrameSlot::default());
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame)
            .unwrap()
    );
    for id in [TargetId(1), TargetId(2)] {
        let expected = &renderer.frames[0].offscreen_outputs[&id].1;
        assert!(renderer.output(id).unwrap().same_resource(expected));
    }
}

#[test]
fn skipped_frame_preserves_outputs_until_next_submission_retires_missing_targets() {
    let mut renderer = PbrRenderer::default();
    let mut dev = FakeDevice::default_wgpu_like();
    let lib = test_shader_library();
    let mut draw = |renderer: &mut PbrRenderer, ids: &[u32]| {
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame(ids))
            .unwrap()
    };
    assert!(draw(&mut renderer, &[1, 2]));
    let first = renderer.output(TargetId(1)).unwrap().clone();
    assert!(!draw(&mut renderer, &[]));
    assert!(renderer.output(TargetId(1)).unwrap().same_resource(&first));
    assert!(draw(&mut renderer, &[2]));
    assert!(renderer.output(TargetId(1)).is_none());
    assert!(renderer.output(TargetId(2)).is_some());
}

#[test]
fn failed_frame_cannot_publish_a_resize_or_a_new_target() {
    struct Reject;
    impl RenderFeature for Reject {
        fn name(&self) -> &'static str {
            "Reject"
        }

        fn add_passes(
            &self,
            _graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
            _view: &mut ViewBuildContext<'_>,
        ) -> Result<()> {
            Err(Error("injected build failure".into()))
        }
    }

    let mut renderer = PbrRenderer::default();
    let mut dev = FakeDevice::default_wgpu_like();
    let lib = test_shader_library();
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame(&[1]))
            .unwrap()
    );
    let first = renderer.output(TargetId(1)).unwrap().clone();
    let lighting = renderer.lighting_diagnostics(1).unwrap();
    renderer.set_lighting_path(LightingPath::Forward);
    renderer
        .extensions
        .insert(PipelineKind::MainPbr, FeaturePoint::BeforePost, Reject)
        .unwrap();
    for id in [2, 1] {
        let mut rejected = frame(&[id]);
        rejected.pbr_passes[0].target.width *= 2;
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &rejected)
                .is_err()
        );
    }
    assert!(renderer.output(TargetId(1)).unwrap().same_resource(&first));
    assert!(renderer.output(TargetId(2)).is_none());
    assert!(renderer.offscreen_scratch.is_empty());
    assert_eq!(renderer.lighting_diagnostics(1), Some(lighting));
    assert_eq!(renderer.lighting_diagnostics(2), None);
    assert!(renderer.extensions.remove(PipelineKind::MainPbr, "Reject"));
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame(&[1]))
            .unwrap()
    );
    assert!(renderer.output(TargetId(1)).unwrap().same_resource(&first));
    assert_eq!(renderer.lighting_diagnostics(1).unwrap().requested, LightingPath::Forward);

    let mut resized = frame(&[1]);
    resized.pbr_passes[0].target.width *= 2;
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &resized)
            .unwrap()
    );
    assert!(!renderer.output(TargetId(1)).unwrap().same_resource(&first));

    // Once the device changes even a rejected frame must invalidate old handles.
    let mut replacement = FakeDevice::default_wgpu_like();
    renderer
        .extensions
        .insert(PipelineKind::MainPbr, FeaturePoint::BeforePost, Reject)
        .unwrap();
    assert!(
        renderer
            .draw(&mut replacement, PbrShaders::web(&lib), &resized)
            .is_err()
    );
    assert!(renderer.output(TargetId(1)).is_none());
}
