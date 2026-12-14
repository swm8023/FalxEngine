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
