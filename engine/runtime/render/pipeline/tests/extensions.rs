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
         ui_passes: Vec::new() };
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
                .starts_with("OffscreenView_")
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
     ui_passes: Vec::new() };
    renderer
        .draw(&mut dev, PbrShaders::web(&lib), &frame)
        .unwrap();
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let glass_views = snap
        .passes
        .iter()
        .filter(|p| p.name == "OpaqueSnapshot")
        .map(|p| {
            let scope = &snap.scopes[p.scope_id as usize];
            assert_eq!(scope.name, "Forward");
            snap.scopes[scope.parent.unwrap() as usize].name.as_str()
        })
        .collect::<Vec<_>>();
    assert_eq!(glass_views, ["OffscreenView_1"]);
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
         ui_passes: Vec::new() };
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
     ui_passes: Vec::new() };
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
fn extension_renderer_list_filters_by_layer_mask_and_participates_in_rg_culling() {
    use crate::render::graph::{RendererListCullPolicy, ResourceStateFlags};
    use crate::render::scene_draw::RendererListFilter;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    const HIGHLIGHT_LAYER: u32 = 1 << 2;

    struct LayerHighlightExt {
        submitted_draws: Arc<AtomicUsize>,
    }

    impl RenderFeature for LayerHighlightExt {
        fn name(&self) -> &'static str {
            "LayerHighlightExt"
        }

        fn add_passes(
            &self,
            graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
            view: &mut ViewBuildContext<'_>,
        ) -> Result<()> {
            let scene = graph.blackboard().require::<SceneTextures>()?.clone();
            let reg = view.create_renderer_list(
                graph,
                "LayerHighlight",
                RendererListFilter::forward_opaque(view.primary_cull_view(), false)
                    .with_layer_mask(HIGHLIGHT_LAYER),
            );
            let Some(pass_data) = view.primary_forward_pass_data() else {
                return Ok(());
            };
            let view_buf = pass_data.primary_view_buf.clone();
            let ibl = pass_data.ibl.clone();
            let counter = self.submitted_draws.clone();

            let mut pass = graph.add_raster_pass("LayerHighlight");
            let shadow_tok =
                pass.read_texture(scene.shadow_atlas, ResourceStateFlags::SHADER_READ_PS);
            pass.use_color_target(0, scene.scene_color, AttachmentAccess::ReadModifyWrite);
            pass.use_depth_readonly(scene.depth);
            let list_tok = pass.use_renderer_list(reg.handle, RendererListCullPolicy::CullPassIfEmpty);
            pass.execute(move |ctx| {
                let Some(list_id) = ctx.renderer_list_id(list_tok)? else {
                    return Ok(());
                };
                let Some(group0_pipe) = ctx.env().renderer_list_group0_pipe(list_id) else {
                    return Ok(());
                };
                let group0 = crate::render::features::forward::bind_forward_group0(
                    ctx,
                    group0_pipe,
                    &view_buf,
                    &ibl,
                    shadow_tok,
                    None,
                    None,
                )?;
                let (rp, env) = ctx.split_raster_and_env()?;
                rp.set_bind_group(0, &group0);
                let drawn = env.submit_renderer_list(rp, list_id)?;
                counter.fetch_add(drawn, Ordering::Relaxed);
                Ok(())
            });
            Ok(())
        }
    }

    let submitted = Arc::new(AtomicUsize::new(0));
    let mut renderer = PbrRenderer::default();
    let mut dev = FakeDevice::mobile_tbdr();
    let lib = test_shader_library();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    renderer
        .extensions
        .insert(
            PipelineKind::MainPbr,
            FeaturePoint::AfterOpaque,
            LayerHighlightExt {
                submitted_draws: submitted.clone(),
            },
        )
        .unwrap();

    // Frame 1: only default layer (1 << 0) objects -> LayerHighlight pass is culled!
    let pass1 = make_test_pass(1, 500, false, false);
    renderer
        .draw(
            &mut dev,
            PbrShaders::web(&lib),
            &Frame {
                number: 1,
                pbr_passes: vec![pass1.clone()],
             ui_passes: Vec::new() },
        )
        .unwrap();
    let snap1 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let ext1 = snap1
        .passes
        .iter()
        .find(|p| p.name == "LayerHighlight")
        .unwrap();
    assert!(ext1.is_culled, "extension pass with no matching layer objects must cull");
    assert_eq!(submitted.load(Ordering::Relaxed), 0);

    // Frame 2: tag object with HIGHLIGHT_LAYER -> LayerHighlight runs and submits 1 draw!
    let mut pass2 = pass1;
    mutate_objects(&mut pass2, |objs| {
        objs[0].render_layer_mask |= HIGHLIGHT_LAYER;
    });
    renderer
        .draw(
            &mut dev,
            PbrShaders::web(&lib),
            &Frame {
                number: 2,
                pbr_passes: vec![pass2],
             ui_passes: Vec::new() },
        )
        .unwrap();
    let snap2 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let ext2 = snap2
        .passes
        .iter()
        .find(|p| p.name == "LayerHighlight")
        .unwrap();
    assert!(!ext2.is_culled);
    assert_eq!(submitted.load(Ordering::Relaxed), 1);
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
     ui_passes: Vec::new() };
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
     ui_passes: Vec::new() };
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
     ui_passes: Vec::new() };
    renderer
        .draw(&mut dev, PbrShaders::web(&lib), &frame3)
        .unwrap();
    let view_after = renderer.output(TargetId(1)).unwrap();
    assert!(
        view_before.same_resource(view_after),
        "FrameSlot offscreen texture view must survive a failed frame without reallocation"
    );
}

#[test]
fn custom_pass_tag_extension_compiles_on_demand_and_submits_draws() {
    use crate::render::graph::{RendererListCullPolicy, ResourceStateFlags};
    use crate::render::scene_draw::{PassTag, RendererListFilter};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct CustomOutlineExt {
        submitted_draws: Arc<AtomicUsize>,
    }

    impl RenderFeature for CustomOutlineExt {
        fn name(&self) -> &'static str {
            "CustomOutlineExt"
        }

        fn add_passes(
            &self,
            graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
            view: &mut ViewBuildContext<'_>,
        ) -> Result<()> {
            let scene = graph.blackboard().require::<SceneTextures>()?.clone();
            let reg = view.create_renderer_list(
                graph,
                "CustomOutline",
                RendererListFilter::forward_opaque(view.primary_cull_view(), false)
                    .with_pass_tag(PassTag::Custom("custom_outline"))
                    .with_color_format(scene.scene_color_format),
            );
            let Some(pass_data) = view.primary_forward_pass_data() else {
                return Ok(());
            };
            let view_buf = pass_data.primary_view_buf.clone();
            let ibl = pass_data.ibl.clone();
            let counter = self.submitted_draws.clone();

            let mut pass = graph.add_raster_pass("CustomOutline");
            let shadow_tok =
                pass.read_texture(scene.shadow_atlas, ResourceStateFlags::SHADER_READ_PS);
            pass.use_color_target(0, scene.scene_color, AttachmentAccess::ReadModifyWrite);
            let list_tok = pass.use_renderer_list(reg.handle, RendererListCullPolicy::CullPassIfEmpty);
            pass.execute(move |ctx| {
                let Some(list_id) = ctx.renderer_list_id(list_tok)? else {
                    return Ok(());
                };
                let Some(group0_pipe) = ctx.env().renderer_list_group0_pipe(list_id) else {
                    return Ok(());
                };
                let group0 = crate::render::features::forward::bind_forward_group0(
                    ctx,
                    group0_pipe,
                    &view_buf,
                    &ibl,
                    shadow_tok,
                    None,
                    None,
                )?;
                let (rp, env) = ctx.split_raster_and_env()?;
                rp.set_bind_group(0, &group0);
                let drawn = env.submit_renderer_list(rp, list_id)?;
                counter.fetch_add(drawn, Ordering::Relaxed);
                Ok(())
            });
            Ok(())
        }
    }

    let mut lib = storage_shader_library();
    let ro_storage = BindingKind::Storage { read_only: true };
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.test", "/shaders/outline"),
        path: "assets/shaders/outline.shader.toml".into(),
        name: "Outline".into(),
        variants: vec![CompiledVariant {
            pass: "custom_outline".into(),
            role: "custom_outline".into(),
            variant_key_hash: compute_variant_key_hash("custom_outline", &BTreeMap::new(), None),
            values: BTreeMap::new(),
            bindings: vec![
                Binding {
                    group: 0,
                    binding: 0,
                    name: "view".into(),
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex],
                    fields: Vec::new(),
                    minimum_size: Some(2880),
                },
                Binding {
                    group: 2,
                    binding: 0,
                    name: "objects".into(),
                    kind: ro_storage,
                    stages: vec![Stage::Vertex],
                    fields: Vec::new(),
                    minimum_size: None,
                },
            ],
            stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
            capabilities: ShaderCapabilities::default(),
            default_render_state: MaterialRenderState {
                cull: MaterialCullMode::Front,
                depth_write: false,
                ..Default::default()
            },
        }],
        ..Default::default()
    });

    let submitted = Arc::new(AtomicUsize::new(0));
    let mut renderer = PbrRenderer::default();
    let mut dev = FakeDevice::default_wgpu_like();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    renderer
        .extensions
        .insert(
            PipelineKind::MainPbr,
            FeaturePoint::AfterOpaque,
            CustomOutlineExt {
                submitted_draws: submitted.clone(),
            },
        )
        .unwrap();

    let frame = Frame {
        number: 1,
        pbr_passes: vec![make_test_pass(1, 707, false, false)],
     ui_passes: Vec::new() };
    renderer
        .draw(&mut dev, PbrShaders::web(&lib), &frame)
        .unwrap();
    dev.validate_last_submission_bind_groups()
        .expect("on-demand PassTag::Custom pipeline must validate cleanly");
    assert_eq!(
        submitted.load(Ordering::Relaxed),
        1,
        "PassTag::Custom('custom_outline') must compile on demand and submit draws without silent drop"
    );
}

#[test]
fn feature_extensions_invoke_prewarm_and_allow_controlled_uniform_allocation() {
    use crate::render::graph::GpuUniform;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[repr(C)]
    #[derive(Clone, Copy, GpuUniform)]
    struct ExtParamsGpu {
        tint: [f32; 4],
    }

    struct PrewarmProbeExt {
        prewarm_calls: Arc<AtomicUsize>,
        alloc_ok: Arc<AtomicUsize>,
    }

    impl RenderFeature for PrewarmProbeExt {
        fn name(&self) -> &'static str {
            "PrewarmProbeExt"
        }

        fn prewarm(
            &self,
            _pass: &crate::render::pbr::PbrPass,
            _shader_index: &crate::render::shader::ShaderIndex,
            _output_format: gfx::Format,
            _scene_color_format: gfx::Format,
            _keys: &mut std::collections::HashSet<crate::render::shader::PipelineKey>,
        ) -> Result<()> {
            self.prewarm_calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn add_passes<'g, 'e, 'v>(
            &self,
            _graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
            view: &mut ViewBuildContext<'v>,
        ) -> Result<()> {
            let _buf = view.alloc_uniform_pod(&ExtParamsGpu {
                tint: [1.0, 0.5, 0.25, 1.0],
            })?;
            self.alloc_ok.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    let prewarm_calls = Arc::new(AtomicUsize::new(0));
    let alloc_ok = Arc::new(AtomicUsize::new(0));
    let lib = storage_shader_library();
    let mut renderer = PbrRenderer::default();
    let mut dev = FakeDevice::default_wgpu_like();
    renderer
        .extensions
        .insert(
            PipelineKind::MainPbr,
            FeaturePoint::BeforePost,
            PrewarmProbeExt {
                prewarm_calls: prewarm_calls.clone(),
                alloc_ok: alloc_ok.clone(),
            },
        )
        .unwrap();
    let frame = Frame {
        number: 1,
        pbr_passes: vec![make_test_pass(1, 708, false, false)],
        ui_passes: Vec::new(),
    };
    assert!(renderer.draw(&mut dev, PbrShaders::web(&lib), &frame).unwrap());
    assert_eq!(prewarm_calls.load(Ordering::Relaxed), 1);
    assert_eq!(alloc_ok.load(Ordering::Relaxed), 1);
}
