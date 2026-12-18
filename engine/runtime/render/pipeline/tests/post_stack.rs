use super::*;
use crate::render::ExposureMode;

// One opaque object and a glass surface. No moving shadows after the first frame.
const STEADY_STACK: &[&str] = &[
    "PrePassVelocity",
    "PostAO",
    "PostAODenoise",
    "ForwardOpaque",
    "Skybox",
    "OpaqueSnapshot",
    "Transparent",
    "FogScatter",
    "FogComposite",
    "TemporalAA",
    "ExposureHistogram",
    "ExposureAdapt",
    "DofLens",
    "DofBokeh",
    "DofComposite",
    "MotionBlur",
    "BloomBright",
    "BloomDownQuarter",
    "BloomDownEighth",
    "BloomUpQuarter",
    "BloomUpHalf",
    "LocalExposureMoments",
    "LocalExposureGuided",
    "ColorGrading",
    "PostFinal",
];

const SHADER_ROLES: &[&str] = &[
    "velocity",
    "post_ao",
    "post_denoise",
    "post_scatter",
    "post_fog",
    "post_taa",
    "post_histogram",
    "post_adapt",
    "post_lens",
    "post_bokeh",
    "post_dof",
    "post_motion",
    "post_bright",
    "post_down",
    "post_up",
    "post_moments",
    "post_guided",
    "post_color",
    "post_final",
];

fn stack_library() -> ShaderLibrary {
    let mut lib = test_shader_library();
    for &role in SHADER_ROLES {
        if lib.variants.iter().any(|v| v.role == role) {
            continue;
        }
        let mut variant = lib.variants[0].clone();
        variant.role = role.into();
        variant.pass = role.into();
        if role == "velocity" {
            variant.shader = "engine/velocity.shader.toml".into();
            variant.bindings = vec![
                Binding {
                    group: 0,
                    binding: 0,
                    name: "geometry".into(),
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex, Stage::Fragment],
                    fields: Vec::new(),
                    minimum_size: None,
                },
                Binding {
                    group: 1,
                    binding: 0,
                    name: "surface".into(),
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex, Stage::Fragment],
                    fields: Vec::new(),
                    minimum_size: None,
                },
                Binding {
                    group: 2,
                    binding: 0,
                    name: "object".into(),
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex, Stage::Fragment],
                    fields: Vec::new(),
                    minimum_size: None,
                },
            ];
        } else {
            variant.bindings.clear();
        }
        lib.variants.push(variant);
    }
    lib
}

fn assert_execution(graph: &RgDebugSnapshot, expected: &[&str]) {
    let mut passes = graph.passes.iter().collect::<Vec<_>>();
    passes.sort_by_key(|p| p.exec_order.expect("unexpected dead pass"));
    let names = passes.iter().map(|p| p.name.as_str()).collect::<Vec<_>>();
    assert_eq!(names, expected);
}

fn samples(graph: &RgDebugSnapshot, pass: &str, texture: &str) -> bool {
    graph.accesses.iter().any(|a| {
        !a.is_attachment
            && graph.passes[a.pass_id as usize].name == pass
            && graph.resources[a.resource_id as usize].name == texture
    })
}

#[test]
fn main_stack_preserves_pass_order_history_and_preview_isolation() {
    let lib = stack_library();
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![make_test_pass(1, 10, true, true)],
    };
    frame.pbr_passes[0].post_process = PostProcessSettings {
        ao: true,
        fog: true,
        taa: true,
        ssr: true,
        exposure_mode: ExposureMode::Auto,
        dof: true,
        motion_blur: true,
        bloom: true,
        local_exposure: true,
        ..Default::default()
    };
    let mut capture = |kind, frame: &mut Frame| {
        frame.number += 1;
        renderer.set_pipeline_kind(kind);
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), frame)
                .unwrap()
        );
        RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap()
    };

    let first = capture(PipelineKind::MainPbr, &mut frame);
    assert!(!samples(&first, "TemporalAA", "OldTaaHistory"));
    assert!(!samples(&first, "ExposureAdapt", "OldAdaptHistory"));
    let steady = capture(PipelineKind::MainPbr, &mut frame);
    assert_execution(&steady, STEADY_STACK);
    // Verify Bloom passes have unique names (no duplicate post_down / post_up)
    let bloom_names: Vec<&str> = steady
        .passes
        .iter()
        .filter(|p| steady.scopes[p.scope_id as usize].name == "Bloom")
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(
        bloom_names,
        vec![
            "BloomBright",
            "BloomDownQuarter",
            "BloomDownEighth",
            "BloomUpQuarter",
            "BloomUpHalf",
        ]
    );
    // Verify View scope omits raw 64-bit hash
    assert!(steady.scopes.iter().any(|s| s.name == "OffscreenView_0"));
    for (name, scope_name) in [
        ("PrePassVelocity", "PrePass"),
        ("PostAO", "PostAO"),
        ("ForwardOpaque", "Forward"),
        ("Skybox", "Forward"),
        ("Transparent", "Forward"),
        ("FogScatter", "Fog"),
        ("TemporalAA", "Temporal"),
        ("ExposureHistogram", "AutoExposure"),
        ("DofComposite", "DepthOfField"),
        ("MotionBlur", "MotionBlur"),
        ("BloomBright", "Bloom"),
        ("LocalExposureGuided", "LocalExposure"),
        ("ColorGrading", "Color"),
        ("PostFinal", "Final"),
    ] {
        let pass = steady.passes.iter().find(|p| p.name == name).unwrap();
        let scope = &steady.scopes[pass.scope_id as usize];
        assert_eq!(scope.name, scope_name);
        if !matches!(scope_name, "PrePass" | "PostAO" | "Forward") {
            assert_eq!(
                steady.scopes[scope.parent.unwrap() as usize].name,
                "PostProcess"
            );
        }
    }
    assert!(samples(&steady, "ForwardOpaque", "ShadowAtlas"));
    assert!(samples(&steady, "Transparent", "ShadowAtlas"));
    assert!(samples(&steady, "FogScatter", "ShadowAtlas"));
    assert!(samples(&steady, "ForwardOpaque", "ScreenAO"));
    assert!(samples(&steady, "ForwardOpaque", "OldTaaHistory"));
    assert!(samples(&steady, "Transparent", "OpaqueSnapshot"));
    assert!(samples(&steady, "TemporalAA", "OldTaaHistory"));
    assert!(samples(&steady, "ExposureAdapt", "OldAdaptHistory"));
    for input in ["Post_motion", "Post_adapt", "Post_glow", "Post_guided"] {
        assert!(samples(&steady, "ColorGrading", input), "{input}");
    }

    let preview = capture(PipelineKind::Preview, &mut frame);
    assert_execution(
        &preview,
        &["ForwardOpaque", "Skybox", "Transparent", "ToneMap"],
    );
    let resumed = capture(PipelineKind::MainPbr, &mut frame);
    assert_execution(&resumed, STEADY_STACK);
    assert!(!samples(&resumed, "TemporalAA", "OldTaaHistory"));
    assert!(!samples(&resumed, "ExposureAdapt", "OldAdaptHistory"));

    frame.pbr_passes[0].post_process = PostProcessSettings::default();
    let disabled = capture(PipelineKind::MainPbr, &mut frame);
    assert_execution(
        &disabled,
        &[
            "ForwardOpaque",
            "Skybox",
            "OpaqueSnapshot",
            "Transparent",
            "ToneMap",
        ],
    );
}

#[test]
fn pausing_a_feature_invalidates_only_its_own_history() {
    let lib = stack_library();
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![make_test_pass(1, 10, false, false)],
    };
    let mut draw = |ssr, exposure_mode| {
        frame.number += 1;
        frame.pbr_passes[0].post_process = PostProcessSettings {
            bloom: true,
            ssr,
            exposure_mode,
            ..Default::default()
        };
        renderer
            .draw(&mut device, PbrShaders::web(&lib), &frame)
            .unwrap();
        RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap()
    };
    draw(true, ExposureMode::Auto);
    let manual = draw(true, ExposureMode::Camera);
    assert!(samples(&manual, "ForwardOpaque", "OldTaaHistory"));
    let resumed = draw(true, ExposureMode::Auto);
    assert!(samples(&resumed, "TemporalAA", "OldTaaHistory"));
    assert!(!samples(&resumed, "ExposureAdapt", "OldAdaptHistory"));
    draw(false, ExposureMode::Auto);
    let resumed = draw(true, ExposureMode::Auto);
    assert!(!samples(&resumed, "ForwardOpaque", "OldTaaHistory"));
    assert!(!samples(&resumed, "TemporalAA", "OldTaaHistory"));
    assert!(samples(&resumed, "ExposureAdapt", "OldAdaptHistory"));
}
