use super::*;
use crate::render::{ExposureMode, LightingFallback, OpaqueLightingPath};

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
    "post_local_scatter",
    "post_fog_local",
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

fn stack_library() -> ShaderLibraryV2 {
    let mut lib = test_shader_library();
    let mut post_variants = Vec::new();
    for &role in SHADER_ROLES {
        if role == "velocity" {
            continue;
        }
        let kw: Option<&str> = match role {
            "post_taa" => Some("TAA_REACTIVE"),
            "post_bright" => Some("ENABLE_FLARE"),
            "post_color" => Some("FILMIC"),
            "post_final" => Some("OUTPUT_SRGB"),
            _ => None,
        };
        if let Some(kw_name) = kw {
            for val in [false, true] {
                let vals = BTreeMap::from([(kw_name.to_owned(), VariantValue::Bool(val))]);
                post_variants.push(CompiledVariant {
                    pass: role.into(),
                    role: role.into(),
                    variant_key_hash: compute_variant_key_hash(
                        role,
                        &vals,
                        Some(&[kw_name.to_owned()]),
                    ),
                    values: vals,
                    bindings: Vec::new(),
                    stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
                    capabilities: ShaderCapabilities::default(),
                    default_render_state: MaterialRenderState::default(),
                });
            }
        } else {
            post_variants.push(CompiledVariant {
                pass: role.into(),
                role: role.into(),
                variant_key_hash: compute_variant_key_hash(role, &BTreeMap::new(), None),
                values: BTreeMap::new(),
                bindings: Vec::new(),
                stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
                capabilities: ShaderCapabilities::default(),
                default_render_state: MaterialRenderState::default(),
            });
        }
    }
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/post_stack_mock"),
        path: "engine/system/post-color.shader.toml".into(),
        name: "PostStackMock".into(),
        default_keywords: BTreeMap::from([
            ("TAA_REACTIVE".into(), VariantValue::Bool(false)),
            ("ENABLE_FLARE".into(), VariantValue::Bool(false)),
            ("FILMIC".into(), VariantValue::Bool(false)),
            ("OUTPUT_SRGB".into(), VariantValue::Bool(false)),
        ]),
        inferred_pass_keywords: BTreeMap::from([
            ("post_taa".into(), vec!["TAA_REACTIVE".into()]),
            ("post_bright".into(), vec!["ENABLE_FLARE".into()]),
            ("post_color".into(), vec!["FILMIC".into()]),
            ("post_final".into(), vec!["OUTPUT_SRGB".into()]),
        ]),
        variants: post_variants,
        ..Default::default()
    });
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/velocity"),
        path: "engine/system/velocity.shader.toml".into(),
        name: "GeometryPrepass".into(),
        variants: vec![
            mk_vel_variant("velocity-opaque", "velocity_opaque", true),
            mk_vel_variant("velocity-skinned-opaque", "velocity_skinned_opaque", true),
            mk_vel_variant("pre-depth-opaque", "pre_depth_opaque", false),
        ],
        ..Default::default()
    });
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
fn taa_warms_only_the_active_variant_and_accepts_base_only_libraries() {
    use crate::render::features::{SCENE_COLOR, ShaderIndex, post};

    let mut lib = stack_library();
    let index = ShaderIndex::build(&lib);
    let base = index.fullscreen_key("post_taa", SCENE_COLOR, &[]).unwrap();
    let reactive = post::post_taa_key(&index, true).unwrap();
    assert_ne!(base, reactive);
    let mut pass = make_test_pass(1, 10, false, false);
    pass.post_process.taa = true;
    for value in [0.0, 0.25, 1.0] {
        pass.post_process.taa_reactivity = value;
        let mut keys = std::collections::HashSet::new();
        post::Plan::new(&pass.post_process, [17, 9])
            .warm(&pass, &index, SCENE_COLOR, SCENE_COLOR, &mut keys)
            .unwrap();
        assert_eq!(keys.contains(&base), value == 0.0);
        assert_eq!(keys.contains(&reactive), value > 0.0);
    }

    // Simulate stripping the optional specialization, then a pre-keyword library.
    for legacy in [false, true] {
        let shader = lib.shaders.iter_mut().find(|s| s.name == "PostStackMock").unwrap();
        shader.variants.retain(|v| {
            v.role != "post_taa" || v.values["TAA_REACTIVE"] == VariantValue::Bool(false)
        });
        if legacy {
            shader.default_keywords.remove("TAA_REACTIVE");
            shader.inferred_pass_keywords.remove("post_taa");
            let v = shader.variants.iter_mut().find(|v| v.role == "post_taa").unwrap();
            v.values.clear();
            v.variant_key_hash = compute_variant_key_hash("post_taa", &v.values, None);
        }
        let fallback = ShaderIndex::build(&lib);
        assert_eq!(
            post::post_taa_key(&fallback, true).unwrap(),
            fallback.fullscreen_key("post_taa", SCENE_COLOR, &[]).unwrap()
        );
    }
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
     ui_passes: Vec::new() };
    frame.pbr_passes[0].post_process = PostProcessSettings {
        ao: true,
        fog: true,
        taa: true,
        taa_reactivity: 1.0,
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
    assert!(!samples(&steady, "ForwardOpaque", "OldTaaHistory"));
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
fn fog_local_tracks_live_shadowed_lights_and_reuses_the_primary_grid() {
    use crate::fileloader::cooked::{LightData, LightKind};
    use crate::foundation::math::Vec3;
    use crate::render::features::{SCENE_COLOR, ShaderIndex, post};
    use crate::render::graph::ResourceStateFlags;
    use crate::render::pbr::PbrLight;

    let mut lib = deferred_library();
    let mut fog = stack_library()
        .shaders
        .into_iter()
        .find(|s| s.name == "PostStackMock")
        .unwrap();
    fog.variants.retain(|v| {
        matches!(
            v.role.as_str(),
            "post_scatter" | "post_fog" | "post_local_scatter" | "post_fog_local"
        )
    });
    lib.shaders.push(fog);
    let index = ShaderIndex::build(&lib);
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut pass = make_test_pass(1, 45, false, false);
    pass.target.width = 129;
    pass.target.height = 67;
    pass.post_process.fog = true;
    pass.post_process.fog_sun = 0.;
    let mut number = 0;
    let mut capture = |pass: &PbrPass, path, active: bool| {
        let mut keys = std::collections::HashSet::new();
        post::Plan::new(&pass.post_process, [pass.target.width, pass.target.height])
            .warm(pass, &index, SCENE_COLOR, SCENE_COLOR, &mut keys)
            .unwrap();
        for role in ["post_local_scatter", "post_fog_local"] {
            let key = index.fullscreen_key(role, SCENE_COLOR, &[]).unwrap();
            assert_eq!(keys.contains(&key), active, "{role} prewarm");
        }
        number += 1;
        renderer.set_lighting_path(path);
        let frame = Frame {
            number,
            pbr_passes: vec![pass.clone()],
            ui_passes: vec![],
        };
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        device.validate_last_submission_bind_groups().unwrap();
        let graph = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let has = |name| {
            graph
                .passes
                .iter()
                .any(|p| p.name == name && p.exec_order.is_some())
        };
        let local = graph
            .resources
            .iter()
            .find(|r| r.name == "Post_local_scatter");
        assert_eq!(has("FogLocalScatter"), active);
        assert_eq!(local.is_some(), active);
        assert_eq!(has("FogScatter"), pass.post_process.fog);
        assert_eq!(has("FogComposite"), pass.post_process.fog);
        assert_eq!(
            samples(&graph, "FogComposite", "Post_local_scatter"),
            active
        );
        if let Some(tex) = local {
            assert_eq!((tex.width, tex.height, tex.backing), (33, 17, 0));
            assert!(samples(&graph, "FogLocalScatter", "SceneDepth"));
            assert!(samples(&graph, "FogLocalScatter", "ShadowAtlas"));
            let grid = graph.accesses.iter().find(|a| {
                graph.passes[a.pass_id as usize].name == "FogLocalScatter"
                    && graph.resources[a.resource_id as usize].name == "LightTiles"
            });
            assert_eq!(
                grid.map(|a| a.state_flags),
                path.tiled()
                    .then_some(ResourceStateFlags::SHADER_READ_PS.bits())
            );
            assert_eq!(has("GBuffer"), path.deferred());
        }
    };
    pass.post_process.fog_local = 1.;
    capture(&pass, LightingPath::Deferred, false);
    pass.lights.push(PbrLight {
        model: Mat4::IDENTITY,
        data: LightData {
            kind: LightKind::Point,
            ..Default::default()
        },
    });
    capture(&pass, LightingPath::Deferred, true);
    pass.lights[0].data.kind = LightKind::Spot;
    capture(&pass, LightingPath::Forward, true);
    capture(&pass, LightingPath::TiledForward, true);
    capture(&pass, LightingPath::DeferredPrimary, true);
    let eye = Vec3::from_array(pass.camera.eye);
    let back = (eye - Vec3::from_array(pass.camera.look_at)).normalize();
    pass.lights[0].model = Mat4::from_translation(eye + back * 25.);
    capture(&pass, LightingPath::Deferred, false);
    pass.lights[0].model = Mat4::from_translation(eye - back * 100.);
    capture(&pass, LightingPath::Deferred, false);
    pass.lights[0].model = Mat4::IDENTITY;
    pass.lights[0].data.intensity = 0.;
    capture(&pass, LightingPath::Deferred, false);
    pass.lights[0].data.intensity = 1.;
    pass.lights[0].data.cast_shadow = false;
    capture(&pass, LightingPath::Deferred, false);
    pass.lights[0].data.cast_shadow = true;
    pass.post_process.fog_local = 0.;
    capture(&pass, LightingPath::Deferred, false);
    pass.post_process.fog_local = 1.;
    pass.post_process.fog_density = 0.;
    capture(&pass, LightingPath::Deferred, false);
    pass.post_process.fog_density = 0.02;
    pass.post_process.fog = false;
    capture(&pass, LightingPath::Deferred, false);

    // A 20 x 10 orthographic view. The ray through (7.5, 0, 10) crosses (7.5, 0, 2)
    // even though that light's sphere is entirely outside the central eye's fog radius.
    pass.target.width = 130;
    pass.target.height = 65;
    pass.post_process.fog = true;
    pass.post_process.fog_distance = 4.;
    pass.camera.eye = [0.; 3];
    pass.camera.look_at = [0., 0., 1.];
    pass.camera.far = 10.;
    pass.orthographic_height = Some(10.);
    pass.lights[0].data.kind = LightKind::Point;
    pass.lights[0].data.range = 1.;
    for path in [
        LightingPath::Forward,
        LightingPath::TiledForward,
        LightingPath::DeferredPrimary,
        LightingPath::Deferred,
    ] {
        for (position, active) in [
            ([7.5, 0., 2.], true),
            ([-7.5, 0., 2.], true),
            ([1.5, 0., 2.], true), // Visible elsewhere, but excluded along the edge ray.
            ([12., 0., 2.], false),
            ([0., 7., 2.], false),
            ([0., 0., 6.], false),
            ([0., 0., -2.], false),
        ] {
            pass.lights[0].model = Mat4::from_translation(position.into());
            capture(&pass, path, active);
        }
    }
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
     ui_passes: Vec::new() };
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
    assert!(samples(&manual, "TemporalAA", "OldTaaHistory"));
    assert!(!samples(&manual, "ForwardOpaque", "OldTaaHistory"));
    let resumed = draw(true, ExposureMode::Auto);
    assert!(samples(&resumed, "TemporalAA", "OldTaaHistory"));
    assert!(!samples(&resumed, "ExposureAdapt", "OldAdaptHistory"));
    draw(false, ExposureMode::Auto);
    let resumed = draw(true, ExposureMode::Auto);
    assert!(!samples(&resumed, "ForwardOpaque", "OldTaaHistory"));
    assert!(!samples(&resumed, "TemporalAA", "OldTaaHistory"));
    assert!(samples(&resumed, "ExposureAdapt", "OldAdaptHistory"));
}

mod volume;

// Minimal reflected subset. Real shader layouts are verified by falx-shader-build.
pub(super) fn deferred_library() -> ShaderLibraryV2 {
    let mut lib = storage_shader_library();
    let mk_b = |group: u32, binding: u32, name: &str, kind: BindingKind| Binding {
        group,
        binding,
        name: name.into(),
        kind,
        stages: vec![Stage::Vertex, Stage::Fragment],
        fields: Vec::new(),
        minimum_size: None,
    };
    let ro_storage = BindingKind::Storage { read_only: true };
    // Add `gbuffer` (`deferred`) variants to built-in StandardLit
    let lit = lib
        .shaders
        .iter_mut()
        .find(|s| s.uid == builtin_uids::lit_shader())
        .unwrap();
    lit.inferred_pass_keywords
        .insert("gbuffer".into(), vec!["USE_ALPHA_MASK".into()]);
    for use_mask in [false, true] {
        let vals = BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(use_mask))]);
        let mut caps = ShaderCapabilities {
            shading_model: ShadingModelId::DefaultLit,
            has_alpha_clip: use_mask,
            ..Default::default()
        };
        caps.recompute_fallback_gates(false);
        lit.variants.push(CompiledVariant {
            pass: "gbuffer".into(),
            role: "deferred".into(),
            variant_key_hash: compute_variant_key_hash(
                "gbuffer",
                &vals,
                Some(&["USE_ALPHA_MASK".into()]),
            ),
            values: vals,
            bindings: vec![
                mk_b(0, 0, "view", BindingKind::Uniform),
                mk_b(0, 5, "brdf_lut", BindingKind::Texture2D),
                mk_b(0, 6, "ibl_sampler", BindingKind::Sampler),
                mk_b(0, 7, "screen_ao", BindingKind::Texture2D),
                mk_b(0, 12, "user_globals", BindingKind::Uniform),
                mk_b(1, 0, "materials", ro_storage),
                mk_b(2, 0, "objects", ro_storage),
                mk_b(2, 1, "lightmap", BindingKind::Texture2D),
            ],
            stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
            capabilities: caps,
            default_render_state: MaterialRenderState {
                depth_write: false,
                ..Default::default()
            },
        });
    }

    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/deferred_lighting"),
        path: "engine/deferred_lighting.shader.toml".into(),
        name: "DeferredLighting".into(),
        variants: vec![CompiledVariant {
            pass: "tiled_lighting".into(),
            role: "tiled_lighting".into(),
            variant_key_hash: compute_variant_key_hash("tiled_lighting", &BTreeMap::new(), None),
            values: BTreeMap::new(),
            bindings: vec![
                mk_b(0, 0, "view", BindingKind::Uniform),
                mk_b(0, 1, "shadow_map", BindingKind::DepthTexture2D),
                mk_b(0, 2, "shadow_sampler", BindingKind::ComparisonSampler),
                mk_b(0, 3, "irradiance_map", BindingKind::TextureCube),
                mk_b(0, 4, "prefilter_map", BindingKind::TextureCube),
                mk_b(0, 5, "brdf_lut", BindingKind::Texture2D),
                mk_b(0, 6, "ibl_sampler", BindingKind::Sampler),
                mk_b(0, 7, "screen_ao", BindingKind::Texture2D),
                mk_b(0, 8, "reflection_depth", BindingKind::DepthTexture2D),
                mk_b(0, 9, "screen_ssr", BindingKind::Texture2D),
                mk_b(0, 11, "light_tiles", ro_storage),
                mk_b(0, 12, "deferred_params", BindingKind::Uniform),
                mk_b(0, 13, "gb_a", BindingKind::Texture2D),
                mk_b(0, 14, "gb_b", BindingKind::Texture2D),
                mk_b(0, 15, "gb_c", BindingKind::Texture2D),
                mk_b(0, 16, "gb_d", BindingKind::Texture2D),
                mk_b(0, 17, "planar_receivers", BindingKind::Uniform),
                mk_b(0, 18, "plane0", BindingKind::Texture2D),
                mk_b(0, 19, "plane1", BindingKind::Texture2D),
                mk_b(0, 20, "plane2", BindingKind::Texture2D),
                mk_b(0, 21, "plane3", BindingKind::Texture2D),
                mk_b(0, 22, "irradiance_volume", ro_storage),
            ],
            stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
            capabilities: ShaderCapabilities::default(),
            default_render_state: MaterialRenderState {
                depth_write: false,
                ..Default::default()
            },
        }],
        ..Default::default()
    });
    lib.shaders.push(ShaderEntry {
        uid: builtin_uids::post_ssr_shader(),
        path: "engine/system/post-ssr.shader.toml".into(),
        name: "PostSsr".into(),
        variants: vec![
            CompiledVariant {
                pass: "post_ssr_trace".into(),
                role: "post_ssr_trace".into(),
                variant_key_hash: compute_variant_key_hash(
                    "post_ssr_trace",
                    &BTreeMap::new(),
                    None,
                ),
                values: BTreeMap::new(),
                bindings: vec![
                    mk_b(0, 0, "view", BindingKind::Uniform),
                    mk_b(1, 0, "params", BindingKind::Uniform),
                    mk_b(1, 1, "gb_a", BindingKind::Texture2D),
                    mk_b(1, 2, "gb_c", BindingKind::Texture2D),
                    mk_b(1, 3, "depth_tex", BindingKind::DepthTexture2D),
                    mk_b(1, 4, "velocity", BindingKind::Texture2D),
                    mk_b(1, 5, "history", BindingKind::Texture2D),
                    mk_b(1, 6, "post_sampler", BindingKind::Sampler),
                ],
                stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
                capabilities: ShaderCapabilities::default(),
                default_render_state: MaterialRenderState {
                    depth_write: false,
                    ..Default::default()
                },
            },
            CompiledVariant {
                pass: "post_ssr_denoise".into(),
                role: "post_ssr_denoise".into(),
                variant_key_hash: compute_variant_key_hash(
                    "post_ssr_denoise",
                    &BTreeMap::new(),
                    None,
                ),
                values: BTreeMap::new(),
                bindings: vec![
                    mk_b(0, 0, "view", BindingKind::Uniform),
                    mk_b(1, 0, "params", BindingKind::Uniform),
                    mk_b(1, 1, "gb_a", BindingKind::Texture2D),
                    mk_b(1, 3, "depth_tex", BindingKind::DepthTexture2D),
                    mk_b(1, 7, "ssr_raw", BindingKind::Texture2D),
                ],
                stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
                capabilities: ShaderCapabilities::default(),
                default_render_state: MaterialRenderState {
                    depth_write: false,
                    ..Default::default()
                },
            },
        ],
        ..Default::default()
    });
    lib.shaders.push(ShaderEntry {
        uid: builtin_uids::post_debug_velocity_shader(),
        path: "engine/system/post-debug-velocity.shader.toml".into(),
        name: "PostDebugVelocity".into(),
        variants: vec![CompiledVariant {
            pass: "post_debug_velocity".into(),
            role: "post_debug_velocity".into(),
            variant_key_hash: compute_variant_key_hash(
                "post_debug_velocity",
                &BTreeMap::new(),
                None,
            ),
            values: BTreeMap::new(),
            bindings: vec![mk_b(0, 0, "velocity", BindingKind::Texture2D)],
            stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
            capabilities: ShaderCapabilities::default(),
            default_render_state: MaterialRenderState {
                depth_write: false,
                ..Default::default()
            },
        }],
        ..Default::default()
    });
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/light_tiles"),
        path: "engine/light_tiles.shader.toml".into(),
        name: "LightTiles".into(),
        variants: vec![CompiledVariant {
            pass: "build_light_tiles".into(),
            role: "build_light_tiles".into(),
            variant_key_hash: compute_variant_key_hash("build_light_tiles", &BTreeMap::new(), None),
            values: BTreeMap::new(),
            bindings: vec![Binding {
                group: 0,
                binding: 0,
                name: "view".into(),
                kind: BindingKind::Uniform,
                stages: vec![Stage::Compute],
                fields: Vec::new(),
                minimum_size: None,
            }],
            stages: vec![mk_stage_v2(Stage::Compute)],
            capabilities: ShaderCapabilities::default(),
            default_render_state: MaterialRenderState::default(),
        }],
        ..Default::default()
    });
    lib
}

fn pass_attachment_load_op(graph: &RgDebugSnapshot, pass: &str, resource: &str) -> u8 {
    graph
        .accesses
        .iter()
        .find(|a| {
            a.is_attachment
                && graph.passes[a.pass_id as usize].name == pass
                && graph.resources[a.resource_id as usize].name == resource
        })
        .unwrap_or_else(|| panic!("missing attachment {resource} on pass {pass}"))
        .load_op
}

fn resource_format<'a>(graph: &'a RgDebugSnapshot, name: &str) -> &'a str {
    graph
        .resources
        .iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("missing resource {name}"))
        .format
        .as_str()
}

#[test]
fn deferred_opaque_draws_without_any_forward_bytecode() {
    let mut lib = deferred_library();
    for shader in &mut lib.shaders {
        shader.variants.retain(|v| v.pass != "forward");
    }
    let mut renderer = PbrRenderer::default();
    let mut device = FakeDevice::default_wgpu_like();
    let frame = Frame {
        number: 1,
        pbr_passes: vec![make_test_pass(1, 20, false, false)],
        ui_passes: vec![],
    };
    assert!(
        renderer
            .draw(&mut device, PbrShaders::web(&lib), &frame)
            .unwrap()
    );
    device.validate_last_submission_bind_groups().unwrap();
    let cmds = device.last_submission_commands();
    assert!(
        find_pass_commands(&cmds, "GBuffer")
            .iter()
            .any(|c| matches!(c, gpu::RenderCommand::DrawIndexed(..)))
    );
}

#[test]
fn deferred_only_requests_forward_for_visible_transparency() {
    let lib = deferred_library();
    let mut renderer = PbrRenderer::default();
    let mut device = FakeDevice::default_wgpu_like();
    device.hold_pipeline.set(Some("forward"));
    let mut pass = make_test_pass(1, 20, true, false);
    pass.target.kind = TargetKind::Present;
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![pass],
        ui_passes: vec![],
    };
    for (z, visible) in [(60.0, false), (1.0, true)] {
        frame.number += 1;
        mutate_objects(&mut frame.pbr_passes[0], |objects| {
            objects[1].world_center = [0.0, 0.0, z];
            objects[1].model = Mat4::from_translation(objects[1].world_center.into());
        });
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        assert_eq!(renderer.last_frame_prewarmed(), !visible);
        let cmds = device.last_submission_commands();
        assert!(
            find_pass_commands(&cmds, "GBuffer")
                .iter()
                .any(|c| matches!(c, gpu::RenderCommand::DrawIndexed(..)))
        );
    }
}

#[test]
fn pending_gbuffer_skips_the_corresponding_depth_until_ready() {
    let lib = deferred_library();
    let mut renderer = PbrRenderer::default();
    let mut device = FakeDevice::default_wgpu_like();
    let mut pass = make_test_pass(1, 20, false, false);
    pass.target.kind = TargetKind::Present;
    let mut frame = Frame {
        number: 1,
        pbr_passes: vec![pass],
        ui_passes: vec![],
    };
    for pending in [true, false] {
        device.hold_pipeline.set(pending.then_some("gbuffer"));
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        assert_eq!(renderer.last_frame_prewarmed(), !pending);
        assert_eq!(
            renderer.lighting_diagnostics(20).unwrap().actual,
            (!pending).then_some(OpaqueLightingPath::Deferred)
        );
        device.validate_last_submission_bind_groups().unwrap();
        let cmds = device.last_submission_commands();
        for name in ["PrePassVelocity", "GBuffer"] {
            let draws = find_pass_commands(&cmds, name)
                .iter()
                .filter(|c| matches!(c, gpu::RenderCommand::DrawIndexed(..)))
                .count();
            assert_eq!(draws, usize::from(!pending), "{name}");
        }
        frame.number += 1;
    }
}

#[test]
fn material_pso_misses_are_polled_once_per_frame_including_deferred() {
    use crate::render::scene_draw::PassTag;
    use crate::rhi::gpu::Device;
    let lib = deferred_library();
    let device = FakeDevice::default_wgpu_like();
    let shaders = PbrShaders::web(&lib);
    let key = ShaderIndex::build(&lib)
        .resolve_pass_v2(
            builtin_uids::lit_shader(),
            PassTag::Deferred,
            &BTreeMap::new(),
            MaterialRenderState::default(),
            false,
            true,
            None,
            None,
            false,
        )
        .unwrap()
        .unwrap();
    let empty = device.bind_group_layout(&[]).unwrap();
    let mut cache = PipelineCache::new();
    cache.warm_keys(&device, shaders, [], &empty, true).unwrap();
    device.hold_next_pipeline.set(true);
    for _ in 0..2 {
        assert!(
            cache
                .prepare_draw(&device, shaders, key, &empty)
                .unwrap()
                .is_none()
        );
    }
    assert!(!cache.all_draws_ready());
    cache.warm_keys(&device, shaders, [], &empty, true).unwrap();
    assert!(
        cache
            .prepare_draw(&device, shaders, key, &empty)
            .unwrap()
            .is_some()
    );
    assert!(cache.all_draws_ready());
    assert_eq!(cache.len(), 1);
}

#[test]
fn deferred_without_post_keeps_velocity_and_shares_the_grid_with_glass() {
    use crate::fileloader::cooked::{LightData, LightKind};
    use crate::render::pbr::PbrLight;
    use crate::rhi::gpu::Device;
    let mut lib = deferred_library();
    let custom_fwd_uid = AssetUid::deterministic("falx.test", "/shaders/custom_forward_only");
    let mut fwd_only_caps = ShaderCapabilities {
        shading_model: ShadingModelId::CustomForward,
        ..Default::default()
    };
    fwd_only_caps.recompute_fallback_gates(false);
    lib.shaders.push(ShaderEntry {
        uid: custom_fwd_uid,
        path: "assets/shaders/custom_forward_only.shader.toml".into(),
        name: "CustomForwardOnly".into(),
        shading_model: ShadingModelId::CustomForward,
        layout: MaterialLayout::build(&[], vec![], vec![]).unwrap(),
        variants: vec![CompiledVariant {
            pass: "forward".into(),
            role: "forward_opaque".into(),
            variant_key_hash: compute_variant_key_hash("forward", &BTreeMap::new(), None),
            values: BTreeMap::new(),
            bindings: vec![
                Binding {
                    group: 0,
                    binding: 0,
                    name: "view".into(),
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex, Stage::Fragment],
                    fields: Vec::new(),
                    minimum_size: None,
                },
                Binding {
                    group: 1,
                    binding: 0,
                    name: "materials".into(),
                    kind: BindingKind::Storage { read_only: true },
                    stages: vec![Stage::Fragment],
                    fields: Vec::new(),
                    minimum_size: None,
                },
                Binding {
                    group: 2,
                    binding: 0,
                    name: "objects".into(),
                    kind: BindingKind::Storage { read_only: true },
                    stages: vec![Stage::Vertex],
                    fields: Vec::new(),
                    minimum_size: None,
                },
            ],
            stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
            capabilities: fwd_only_caps,
            default_render_state: MaterialRenderState::default(),
        }],
        ..Default::default()
    });
    let mut pass = make_test_pass(1, 20, true, false);
    assert!(!pass.post_process.enabled());
    let mut renderer = PbrRenderer::default();
    assert_eq!(renderer.lighting_path(), LightingPath::Deferred);
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut device = FakeDevice::default_wgpu_like();
    let capture = |renderer: &mut PbrRenderer, device: &mut FakeDevice, pass: &PbrPass, number| {
        let frame = Frame {
            number,
            pbr_passes: vec![pass.clone()],
         ui_passes: Vec::new() };
        assert!(
            renderer
                .draw(device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        device.validate_last_submission_bind_groups().unwrap();
        RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap()
    };
    let graph = capture(&mut renderer, &mut device, &pass, 1);
    let has = |g: &RgDebugSnapshot, name: &str| {
        g.passes
            .iter()
            .any(|p| p.name == name && p.exec_order.is_some())
    };
    for p in [
        "PrePassVelocity",
        "GBuffer",
        "TiledLighting",
        "Transparent",
        "ToneMap",
    ] {
        assert!(has(&graph, p), "missing {p} without post-processing");
    }
    assert!(!has(&graph, "LightTiles"));
    assert!(!has(&graph, "ForwardOpaque"));
    assert!(!samples(&graph, "GBuffer", "Velocity"));
    fn writes<'a>(g: &'a RgDebugSnapshot, name: &str) -> Vec<&'a str> {
        g.accesses
            .iter()
            .filter(|a| a.is_attachment && g.passes[a.pass_id as usize].name == name)
            .map(|a| g.resources[a.resource_id as usize].name.as_str())
            .collect()
    }
    assert!(writes(&graph, "PrePassVelocity").contains(&"Velocity"));
    assert!(!writes(&graph, "GBuffer").contains(&"Velocity"));
    // 5 color targets (SceneColor + GBufferA/B/C/D) + 1 read-only depth (SceneDepth) = 6 attachments.
    assert_eq!(writes(&graph, "GBuffer").len(), 6);
    assert_eq!(resource_format(&graph, "SceneColor"), "Rg11b10Ufloat");
    assert_eq!(resource_format(&graph, "GBufferA"), "Rgb10a2Unorm");
    assert_eq!(resource_format(&graph, "GBufferB"), "Rgba8Srgb");
    assert_eq!(resource_format(&graph, "GBufferC"), "Rgba8");
    assert_eq!(resource_format(&graph, "GBufferD"), "Rgba8");
    // Pure GBuffer total size = 16 B/px (4 x 4 B/px at 128x128).
    let gbuffer_bytes: u64 = ["GBufferA", "GBufferB", "GBufferC", "GBufferD"]
        .into_iter()
        .map(|n| graph.resources.iter().find(|r| r.name == n).unwrap().size_bytes)
        .sum();
    assert_eq!(gbuffer_bytes, 128 * 128 * 16);
    // LoadOps: SceneColor=Clear(2), GBufferA=DontCare(3), GBufferB=DontCare(3), GBufferC=Clear(2), GBufferD=DontCare(3).
    assert_eq!(pass_attachment_load_op(&graph, "GBuffer", "SceneColor"), 2);
    assert_eq!(pass_attachment_load_op(&graph, "GBuffer", "GBufferA"), 3);
    assert_eq!(pass_attachment_load_op(&graph, "GBuffer", "GBufferB"), 3);
    assert_eq!(pass_attachment_load_op(&graph, "GBuffer", "GBufferC"), 2);
    assert_eq!(pass_attachment_load_op(&graph, "GBuffer", "GBufferD"), 3);
    // TiledLighting accumulates additively onto BasePass SceneColor (LoadOp::Load = 1).
    assert_eq!(pass_attachment_load_op(&graph, "TiledLighting", "SceneColor"), 1);
    for gb in ["GBufferA", "GBufferB", "GBufferC", "GBufferD"] {
        assert!(samples(&graph, "TiledLighting", gb), "TiledLighting must sample {gb}");
    }

    pass.lights.push(PbrLight {
        model: Mat4::from_translation([0.0, 2.5, 0.0].into()),
        data: LightData {
            kind: LightKind::Point,
            color: [1.0, 0.8, 0.6],
            intensity: 5.0,
            range: 12.0,
            inner_cone: 0.4,
            outer_cone: 0.6,
            cast_shadow: false,
            shadow_bias: 0.002,
            source_radius: 0.0,
            rect_size: [1.0, 1.0],
            baked_diffuse: 0.0,
            flicker: 0.0,
        },
    });
    let graph = capture(&mut renderer, &mut device, &pass, 2);
    assert!(samples(&graph, "TiledLighting", "LightTiles"));
    assert!(samples(&graph, "Transparent", "LightTiles"));
    assert!(!samples(&graph, "GBuffer", "LightTiles"));

    // StandardLit 2.0 materials (Anisotropy, ClearCoat, Cloth, Subsurface) ALL stay in fixed 4-RT GBuffer!
    let mut aniso = ResolvedMaterialV2::default_standard_lit();
    aniso.params.insert("anisotropy".into(), ParamValue::F32(0.75));
    let mut clearcoat = ResolvedMaterialV2::default_standard_lit();
    clearcoat.params.insert("clearcoat".into(), ParamValue::F32(1.0));
    clearcoat.params.insert("clearcoat_roughness".into(), ParamValue::F32(0.15));
    let mut cloth = ResolvedMaterialV2::default_standard_lit();
    cloth.params.insert("sheen_color".into(), ParamValue::Vec3([0.8, 0.3, 0.4]));
    let mut sss = ResolvedMaterialV2::default_standard_lit();
    sss.params.insert("subsurface_weight".into(), ParamValue::F32(0.8));
    for (idx, (tag, mat)) in [
        ("/mat/aniso", aniso),
        ("/mat/coat", clearcoat),
        ("/mat/cloth", cloth),
        ("/mat/sss", sss),
    ]
    .into_iter()
    .enumerate()
    {
        let h = pass
            .assets
            .upsert_material(AssetUid::deterministic("falx.test", tag), Arc::new(mat));
        mutate_objects(&mut pass, |objects| {
            let mut extra = objects[0].clone();
            extra.object_key = 40 + idx as u64;
            extra.materials = vec![Some(h)];
            objects.push(extra);
        });
    }
    let graph = capture(&mut renderer, &mut device, &pass, 3);
    assert!(has(&graph, "GBuffer"));
    assert!(
        !has(&graph, "ForwardOpaqueExtras"),
        "StandardLit 2.0 materials must all stay in fixed 4-RT GBuffer on baseline WebGPU"
    );

    // CustomForward shader routes per-draw to ForwardOpaqueExtras without downgrading Deferred!
    let mut custom_fwd_mat = ResolvedMaterialV2::default_standard_lit();
    custom_fwd_mat.shader_uid = custom_fwd_uid;
    let multi_h = pass.assets.upsert_material(
        AssetUid::deterministic("falx.test", "/mat/custom_fwd"),
        Arc::new(custom_fwd_mat),
    );
    mutate_objects(&mut pass, |objects| {
        let mut extra = objects[0].clone();
        extra.object_key = 99;
        extra.materials = vec![Some(multi_h)];
        objects.push(extra);
    });
    let graph = capture(&mut renderer, &mut device, &pass, 4);
    assert!(has(&graph, "GBuffer"));
    assert!(has(&graph, "ForwardOpaqueExtras"));
    assert!(samples(&graph, "ForwardOpaqueExtras", "LightTiles"));
    let mixed = renderer.lighting_diagnostics(pass.view_key).unwrap();
    assert_eq!(mixed.actual, Some(OpaqueLightingPath::Deferred));
    assert_eq!(mixed.fallback, None);
    assert!(mixed.forward_opaque_extras);

    // Frustum-culling the multi-lobe object automatically culls ForwardOpaqueExtras again.
    mutate_objects(&mut pass, |objects| {
        objects.last_mut().unwrap().world_center = [1e6; 3];
    });
    let graph = capture(&mut renderer, &mut device, &pass, 5);
    assert!(has(&graph, "GBuffer"));
    assert!(!has(&graph, "ForwardOpaqueExtras"));
    assert!(!renderer.lighting_diagnostics(pass.view_key).unwrap().forward_opaque_extras);

    // Device with fewer than 5 color attachments or WebGPU 32-byte budget degrades cleanly to TiledForward.
    let mut caps = device.capabilities();
    caps.max_color_attachment_bytes_per_sample = 32;
    let graph = capture(&mut renderer, &mut FakeDevice::new(caps), &pass, 6);
    assert!(!has(&graph, "GBuffer"));
    assert!(samples(&graph, "ForwardOpaque", "LightTiles"));

    caps.max_color_attachment_bytes_per_sample = 40;
    caps.max_color_attachments = 4;
    let graph = capture(&mut renderer, &mut FakeDevice::new(caps), &pass, 7);
    assert!(!has(&graph, "GBuffer"));
    assert!(samples(&graph, "ForwardOpaque", "LightTiles"));

    renderer.set_lighting_path(LightingPath::Forward);
    let graph = capture(&mut renderer, &mut device, &pass, 8);
    assert!(has(&graph, "ForwardOpaque"));
    assert!(!has(&graph, "PrePassVelocity"));
    assert!(!has(&graph, "LightTiles"));

    // Leave a Lite opaque object and a Full transparent one. Both passes
    // declare a grid read, but only the transparent draw can bind it.
    renderer.set_lighting_path(LightingPath::Deferred);
    mutate_objects(&mut pass, |objects| {
        objects.truncate(2);
        objects[0].materials = vec![Some(multi_h)];
    });
    let graph = capture(&mut renderer, &mut device, &pass, 9);
    assert!(samples(&graph, "ForwardOpaque", "LightTiles"));
    assert!(samples(&graph, "Transparent", "LightTiles"));
    assert!(!has(&graph, "GBuffer"));
    assert!(!has(&graph, "ForwardOpaqueExtras"));
    let report = renderer.lighting_diagnostics(pass.view_key).unwrap();
    assert_eq!(report.planned, LightingPath::TiledForward);
    assert_eq!(report.fallback, Some(LightingFallback::NoDeferredMaterial));
    assert_eq!(report.grid, crate::render::LightGridStatus::Scheduled);
    assert_eq!(report.actual, Some(OpaqueLightingPath::Forward));
    assert!(!report.forward_opaque_extras);
}

#[test]
fn primary_scene_color_falls_back_to_rgba16float_and_planar_keeps_rgba16float() {
    use crate::rhi::gpu::Device;

    let lib = deferred_library();
    let mut pass = make_test_pass(1, 21, false, false);
    pass.camera.eye = [0.0, 0.0, 3.0];
    pass.camera.look_at = [0.0; 3];
    mutate_objects(&mut pass, |objs| {
        objs[0].reflection_plane = Some([0.0, 0.0, 1.0, -0.5]);
    });

    // 1. Adapter WITH RG11B10UFLOAT_RENDERABLE: primary SceneColor = Rg11b10Ufloat, PlanarColor_0 = Rgba16Float.
    let mut dev_r11 = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let frame = Frame {
        number: 1,
        pbr_passes: vec![pass.clone()],
     ui_passes: Vec::new() };
    assert!(renderer.draw(&mut dev_r11, PbrShaders::web(&lib), &frame).unwrap());
    dev_r11.validate_last_submission_bind_groups().unwrap();
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    assert_eq!(resource_format(&snap, "SceneColor"), "Rg11b10Ufloat");
    assert_eq!(resource_format(&snap, "PlanarColor_0"), "Rgba16Float");
    assert_eq!(resource_format(&snap, "PlanarGBufferA_0"), "Rgb10a2Unorm");
    assert_eq!(resource_format(&snap, "PlanarGBufferB_0"), "Rgba8Srgb");
    assert_eq!(resource_format(&snap, "PlanarGBufferC_0"), "Rgba8");
    assert_eq!(resource_format(&snap, "PlanarGBufferD_0"), "Rgba8");
    assert_eq!(pass_attachment_load_op(&snap, "PlanarGBuffer_0", "PlanarColor_0"), 2);
    assert_eq!(pass_attachment_load_op(&snap, "PlanarGBuffer_0", "PlanarGBufferA_0"), 3);
    assert_eq!(pass_attachment_load_op(&snap, "PlanarGBuffer_0", "PlanarGBufferC_0"), 2);
    assert_eq!(pass_attachment_load_op(&snap, "PlanarLighting_0", "PlanarColor_0"), 1);

    // 2. Adapter WITHOUT RG11B10UFLOAT_RENDERABLE: primary SceneColor transparently falls back to Rgba16Float.
    let mut caps = dev_r11.capabilities();
    caps.rg11b10ufloat_renderable = false;
    let mut dev_f16 = FakeDevice::new(caps);
    let mut renderer2 = PbrRenderer::default();
    renderer2.set_rg_capture_mode(RgCaptureMode::Live);
    assert!(renderer2.draw(&mut dev_f16, PbrShaders::web(&lib), &frame).unwrap());
    dev_f16.validate_last_submission_bind_groups().unwrap();
    let snap2 = RgDebugSnapshot::decode_binary(renderer2.last_rg_snapshot().unwrap()).unwrap();
    assert_eq!(resource_format(&snap2, "SceneColor"), "Rgba16Float");
    assert_eq!(resource_format(&snap2, "GBufferA"), "Rgb10a2Unorm");
    assert_eq!(resource_format(&snap2, "GBufferB"), "Rgba8Srgb");
    assert_eq!(resource_format(&snap2, "GBufferC"), "Rgba8");
    assert_eq!(resource_format(&snap2, "GBufferD"), "Rgba8");
}

#[test]
fn deferred_handles_over_32768_persistent_slots_without_downgrading() {
    use crate::render::scene_draw::ObjectUniformData;

    let lib = deferred_library();
    let pass = make_test_pass(1, 22, false, false);
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);

    // Seed persistent object storage with 33_000 slots (> legacy 15-bit 32768 INDEX_LIMIT).
    let storage = renderer.object_storages.entry(pass.view_key).or_default();
    storage.begin_frame();
    let dummy = ObjectUniformData::default();
    for i in 0..33_000u64 {
        storage.upsert((10_000 + i, None), &dummy);
    }
    assert!(storage.allocated_slot_count() >= 33_000);

    let frame = Frame {
        number: 1,
        pbr_passes: vec![pass],
     ui_passes: Vec::new() };
    assert!(renderer.draw(&mut device, PbrShaders::web(&lib), &frame).unwrap());
    device.validate_last_submission_bind_groups().unwrap();
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    assert!(
        snap.passes.iter().any(|p| p.name == "GBuffer" && p.exec_order.is_some()),
        ">32768 persistent slots must stay on LightingPath::Deferred without downgrading"
    );
    assert!(snap.passes.iter().any(|p| p.name == "TiledLighting" && p.exec_order.is_some()));
    assert!(!snap.passes.iter().any(|p| p.name == "ForwardOpaque" && p.exec_order.is_some()));
}

#[test]
fn custom_deferred_shader_shares_gbuffer_and_non_deferred_routes_to_extras() {
    let mut lib = deferred_library();
    let custom_def_uid = AssetUid::deterministic("falx.shader", "/assets/shaders/custom_def");
    let custom_fwd_uid = AssetUid::deterministic("falx.shader", "/assets/shaders/custom_fwd");

    let lit_entry = lib
        .shaders
        .iter()
        .find(|s| s.uid == builtin_uids::lit_shader())
        .unwrap()
        .clone();
    // Custom shader WITH gbuffer pass: joins GBuffer alongside built-in StandardLit.
    let mut custom_def_entry = lit_entry.clone();
    custom_def_entry.uid = custom_def_uid;
    custom_def_entry.path = "assets/shaders/custom_def.shader.toml".into();
    custom_def_entry.name = "CustomDef".into();
    lib.shaders.push(custom_def_entry);

    // Custom shader with ShadingModelId::CustomForward (no gbuffer): routes per-draw to ForwardOpaqueExtras.
    let mut custom_fwd_entry = lit_entry;
    custom_fwd_entry.uid = custom_fwd_uid;
    custom_fwd_entry.path = "assets/shaders/custom_fwd.shader.toml".into();
    custom_fwd_entry.name = "CustomFwd".into();
    custom_fwd_entry.shading_model = ShadingModelId::CustomForward;
    custom_fwd_entry.variants.retain(|v| v.pass != "gbuffer");
    for v in &mut custom_fwd_entry.variants {
        v.capabilities.shading_model = ShadingModelId::CustomForward;
        v.capabilities.recompute_fallback_gates(false);
    }
    lib.shaders.push(custom_fwd_entry);

    let mut pass = make_test_pass(1, 23, false, false);
    let mut def_mat = ResolvedMaterialV2::default_standard_lit();
    def_mat.shader_uid = custom_def_uid;
    let def_h = pass.assets.upsert_material(
        AssetUid::deterministic("falx.test", "/mat/custom_def"),
        Arc::new(def_mat),
    );
    let mut fwd_mat = ResolvedMaterialV2::default_standard_lit();
    fwd_mat.shader_uid = custom_fwd_uid;
    let fwd_h = pass.assets.upsert_material(
        AssetUid::deterministic("falx.test", "/mat/custom_fwd"),
        Arc::new(fwd_mat),
    );

    mutate_objects(&mut pass, |objs| {
        let mut o_def = objs[0].clone();
        o_def.object_key = 50;
        o_def.materials = vec![Some(def_h)];
        let mut o_fwd = objs[0].clone();
        o_fwd.object_key = 51;
        o_fwd.materials = vec![Some(fwd_h)];
        objs.push(o_def);
        objs.push(o_fwd);
    });

    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let frame = Frame {
        number: 1,
        pbr_passes: vec![pass],
     ui_passes: Vec::new() };
    assert!(renderer.draw(&mut device, PbrShaders::web(&lib), &frame).unwrap());
    device.validate_last_submission_bind_groups().unwrap();

    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    assert!(snap.passes.iter().any(|p| p.name == "GBuffer" && p.exec_order.is_some()));
    assert!(snap.passes.iter().any(|p| p.name == "TiledLighting" && p.exec_order.is_some()));
    assert!(snap.passes.iter().any(|p| p.name == "ForwardOpaqueExtras" && p.exec_order.is_some()));

    let cmds = device.last_submission_commands();
    let gb_cmds = find_pass_commands(&cmds, "GBuffer");
    let gb_draws = gb_cmds
        .iter()
        .filter(|c| matches!(c, gpu::RenderCommand::DrawIndexed(_, _, _)))
        .count();
    let gb_g0_binds = gb_cmds
        .iter()
        .filter(|c| matches!(c, gpu::RenderCommand::Binding(0, _, _)))
        .count();
    assert_eq!(gb_draws, 2, "GBuffer must draw both built-in lit and custom [passes.deferred] shader");
    assert_eq!(gb_g0_binds, 1, "built-in lit and custom deferred shader must share 1 Canonical @group(0) bind");

    // TiledLighting and ForwardOpaqueExtras share SceneColor + dual read-only Depth24PlusStencil8,
    // so RenderGraph merges them into a single on-chip RenderPass (`TiledLighting+1passes`).
    let lighting_pass = snap
        .passes
        .iter()
        .find(|p| p.name == "TiledLighting")
        .unwrap();
    let extras_pass = snap
        .passes
        .iter()
        .find(|p| p.name == "ForwardOpaqueExtras")
        .unwrap();
    assert_eq!(
        lighting_pass.rp_group_id, extras_pass.rp_group_id,
        "TiledLighting and ForwardOpaqueExtras should merge into one physical RenderPass"
    );
    let merged_cmds = find_pass_commands(&cmds, "TiledLighting");
    let extras_draws = merged_cmds
        .iter()
        .filter(|c| matches!(c, gpu::RenderCommand::DrawIndexed(_, _, _)))
        .count();
    assert_eq!(
        extras_draws, 1,
        "non-deferred custom shader must route to ForwardOpaqueExtras inside the merged lighting pass"
    );
    let report = renderer.lighting_diagnostics(23).unwrap();
    assert_eq!(report.actual, Some(OpaqueLightingPath::Deferred));
    assert_eq!(report.fallback, None);
    assert!(report.forward_opaque_extras);
}

#[test]
fn stencil_deferred_dispatches_only_active_shading_models_in_single_render_pass() {
    check_stencil_deferred_dispatch(false);
}

#[test]
fn stencil_deferred_accepts_legacy_default_lit_without_gbuffer_d() {
    check_stencil_deferred_dispatch(true);
}

fn check_stencil_deferred_dispatch(legacy_default_lit: bool) {
    let mut lib = deferred_library();
    // Older libraries stripped gb_d only from the specialized DefaultLit variant.
    let dl = lib
        .shaders
        .iter_mut()
        .find(|s| s.name == "DeferredLighting")
        .unwrap();
    let template = dl.variants[0].clone();
    dl.variants.clear();
    dl.inferred_pass_keywords
        .insert("tiled_lighting".into(), vec!["DEFERRED_SHADING_MODEL".into()]);
    for sm in 0..=7i32 {
        let mut v = template.clone();
        v.values = BTreeMap::from([("DEFERRED_SHADING_MODEL".into(), VariantValue::Int(sm))]);
        v.variant_key_hash = compute_variant_key_hash(
            "tiled_lighting",
            &v.values,
            Some(&["DEFERRED_SHADING_MODEL".into()]),
        );
        if legacy_default_lit && sm == 1 {
            v.bindings.retain(|b| b.name != "gb_d");
        }
        dl.variants.push(v);
    }

    // Add a custom Subsurface deferred shader (ShadingModelId::Subsurface = 7) alongside default lit (1).
    let sss_uid = AssetUid::deterministic("falx.shader", "/assets/shaders/custom_sss");
    let mut sss_entry = lib
        .shaders
        .iter()
        .find(|s| s.uid == builtin_uids::lit_shader())
        .unwrap()
        .clone();
    sss_entry.uid = sss_uid;
    sss_entry.name = "CustomSSS".into();
    sss_entry.shading_model = ShadingModelId::Subsurface;
    for v in &mut sss_entry.variants {
        v.capabilities.shading_model = ShadingModelId::Subsurface;
        v.capabilities.recompute_fallback_gates(false);
    }
    lib.shaders.push(sss_entry);

    let mut pass = make_test_pass(1, 29, false, false);
    let mut sss_mat = ResolvedMaterialV2::default_standard_lit();
    sss_mat.shader_uid = sss_uid;
    let sss_h = pass.assets.upsert_material(
        AssetUid::deterministic("falx.test", "/mat/custom_sss"),
        Arc::new(sss_mat),
    );
    mutate_objects(&mut pass, |objs| {
        let mut o_sss = objs[0].clone();
        o_sss.object_key = 99;
        o_sss.materials = vec![Some(sss_h)];
        objs.push(o_sss);
    });

    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let frame = Frame {
        number: 1,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    assert!(renderer.draw(&mut device, PbrShaders::web(&lib), &frame).unwrap());
    device.validate_last_submission_bind_groups().unwrap();

    let cmds = device.last_submission_commands();
    // 1. BasePass stamps StencilRef 1 (DefaultLit) and 7 (Subsurface) with depth read-only + stencil write.
    let gb_pass = cmds
        .iter()
        .find_map(|c| match c {
            gpu::Command::Render {
                label,
                depth,
                commands,
                ..
            } if label == "GBuffer" => Some((depth.as_ref(), commands)),
            _ => None,
        })
        .expect("missing GBuffer RenderPass");
    let gb_depth = gb_pass.0.expect("GBuffer depth attachment");
    assert_eq!(gb_depth.ops, None, "GBuffer depth must be read-only");
    assert_eq!(
        gb_depth.stencil_ops,
        Some((gpu::LoadOp::Load, gpu::StoreOp::Store)),
        "GBuffer must write stencil"
    );
    let mut gb_refs: Vec<u32> = gb_pass
        .1
        .iter()
        .filter_map(|c| match c {
            gpu::RenderCommand::StencilRef(r) => Some(*r),
            _ => None,
        })
        .collect();
    gb_refs.sort_unstable();
    gb_refs.dedup();
    assert_eq!(gb_refs, vec![1, 7], "BasePass must stamp active models 1 and 7");

    // 2. TiledLighting executes in ONE physical RenderPass, dual read-only DepthStencil,
    //    and dispatches ONLY active models 1 and 7 (skipping inactive 2, 3, 4, 5, 6!).
    let lighting_passes: Vec<_> = cmds
        .iter()
        .filter_map(|c| match c {
            gpu::Command::Render {
                label,
                depth,
                commands,
                ..
            } if label.starts_with("TiledLighting") => Some((depth.as_ref(), commands)),
            _ => None,
        })
        .collect();
    assert_eq!(
        lighting_passes.len(),
        1,
        "Deferred Lighting must execute inside ONE single RenderPass"
    );
    let light_depth = lighting_passes[0]
        .0
        .expect("TiledLighting must bind read-only DepthStencil attachment");
    assert_eq!(light_depth.ops, None);
    assert_eq!(light_depth.stencil_ops, None);
    let light_refs: Vec<u32> = lighting_passes[0]
        .1
        .iter()
        .filter_map(|c| match c {
            gpu::RenderCommand::StencilRef(r) => Some(*r),
            _ => None,
        })
        .collect();
    // Note: Skybox (also fullscreen Draw(0..3, 0..1) with read-only depth & no stencil ref) merges
    // into the same on-chip RenderPass; count draws immediately paired with a StencilRef!
    let mut stencil_paired_draws = Vec::new();
    let mut pending_ref: Option<u32> = None;
    for cmd in lighting_passes[0].1 {
        match cmd {
            gpu::RenderCommand::StencilRef(r) => pending_ref = Some(*r),
            gpu::RenderCommand::Draw(v, i) if *v == (0..3) && *i == (0..1) => {
                if let Some(r) = pending_ref.take() {
                    stencil_paired_draws.push(r);
                }
            }
            _ => {}
        }
    }
    assert_eq!(
        light_refs,
        vec![1, 7],
        "TiledLighting must test ONLY active models [1, 7] and skip inactive models 2..=6"
    );
    assert_eq!(
        stencil_paired_draws,
        vec![1, 7],
        "must emit exactly 2 specialized fullscreen lighting draws paired with active models [1, 7]"
    );
}

#[test]
fn ssr_feature_schedules_only_when_enabled_with_valid_history_and_honors_full_res() {
    let mut lib = deferred_library();
    // Append post_taa / post_color / post_final variants so SSR writes temporal history on frame 2.
    let stack = stack_library();
    let existing_uids: std::collections::HashSet<_> = lib.shaders.iter().map(|s| s.uid).collect();
    for s in stack.shaders {
        if !existing_uids.contains(&s.uid) {
            lib.shaders.push(s);
        }
    }
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);

    // Frame 1: SSR off -> zero PostSsrTrace / PostSsrDenoise passes and zero ScreenSsr texture.
    let mut pass = make_test_pass(1, 2, false, false);
    pass.target.width = 128;
    pass.target.height = 64;
    pass.post_process.ssr = false;
    assert!(
        renderer
            .draw(
                &mut device,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass.clone()],
                    ui_passes: Vec::new(),
                },
            )
            .unwrap()
    );
    device.validate_last_submission_bind_groups().unwrap();
    let snap1 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    assert!(!snap1.passes.iter().any(|p| p.name == "PostSsrTrace"));
    assert!(!snap1.passes.iter().any(|p| p.name == "PostSsrDenoise"));
    assert!(!snap1.resources.iter().any(|r| r.name == "ScreenSsr"));

    // Frame 2: SSR on, first frame (no valid temporal history yet) -> still zero SSR passes.
    pass.post_process.ssr = true;
    pass.post_process.ssr_full_res = false;
    assert!(
        renderer
            .draw(
                &mut device,
                PbrShaders::web(&lib),
                &Frame {
                    number: 2,
                    pbr_passes: vec![pass.clone()],
                    ui_passes: Vec::new(),
                },
            )
            .unwrap()
    );
    device.validate_last_submission_bind_groups().unwrap();
    let snap2 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    assert!(!snap2.passes.iter().any(|p| p.name == "PostSsrTrace"));
    assert!(!snap2.resources.iter().any(|r| r.name == "ScreenSsr"));

    // Frame 3: SSR on, valid history, half-res default -> PostSsrTrace (64x32) + PostSsrDenoise (128x64)
    // run between GBuffer and TiledLighting.
    assert!(
        renderer
            .draw(
                &mut device,
                PbrShaders::web(&lib),
                &Frame {
                    number: 3,
                    pbr_passes: vec![pass.clone()],
                    ui_passes: Vec::new(),
                },
            )
            .unwrap()
    );
    device.validate_last_submission_bind_groups().unwrap();
    let snap3 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let gb_idx = snap3.passes.iter().position(|p| p.name == "GBuffer").unwrap();
    let trace_idx = snap3
        .passes
        .iter()
        .position(|p| p.name == "PostSsrTrace" && !p.is_culled)
        .expect("PostSsrTrace must execute on frame 3");
    let denoise_idx = snap3
        .passes
        .iter()
        .position(|p| p.name == "PostSsrDenoise" && !p.is_culled)
        .expect("PostSsrDenoise must execute on frame 3");
    let light_idx = snap3
        .passes
        .iter()
        .position(|p| p.name == "TiledLighting" && !p.is_culled)
        .unwrap();
    assert!(gb_idx < trace_idx && trace_idx < denoise_idx && denoise_idx < light_idx);
    assert!(samples(&snap3, "PostSsrTrace", "OldTaaHistory"));
    assert!(samples(&snap3, "TiledLighting", "ScreenSsr"));
    let raw_half = snap3
        .resources
        .iter()
        .find(|r| r.name == "SsrRaw")
        .expect("SsrRaw allocated");
    assert_eq!(raw_half.width, 64);
    assert_eq!(raw_half.height, 32);

    // Frame 4: ssr_full_res = true -> SsrRaw allocated at full 128x64 resolution.
    pass.post_process.ssr_full_res = true;
    assert!(
        renderer
            .draw(
                &mut device,
                PbrShaders::web(&lib),
                &Frame {
                    number: 4,
                    pbr_passes: vec![pass],
                    ui_passes: Vec::new(),
                },
            )
            .unwrap()
    );
    device.validate_last_submission_bind_groups().unwrap();
    let snap4 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let raw_full = snap4
        .resources
        .iter()
        .find(|r| r.name == "SsrRaw")
        .expect("SsrRaw allocated at full res");
    assert_eq!(raw_full.width, 128);
    assert_eq!(raw_full.height, 64);
}

#[test]
fn debug_view_velocity_uses_standalone_post_debug_velocity_pass() {
    let lib = deferred_library();
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    renderer.set_debug_view_mode(crate::render::DebugViewMode::Velocity);

    let pass = make_test_pass(1, 2, false, false);
    assert!(
        renderer
            .draw(
                &mut device,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass],
                    ui_passes: Vec::new(),
                },
            )
            .unwrap()
    );
    device.validate_last_submission_bind_groups().unwrap();
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    assert!(
        snap.passes
            .iter()
            .any(|p| p.name == "PostDebugVelocity" && !p.is_culled),
        "DebugViewMode::Velocity must run standalone PostDebugVelocity"
    );
    assert!(
        !snap.passes.iter().any(|p| p.name == "TiledLighting"),
        "DebugViewMode::Velocity must bypass TiledLighting"
    );
}

#[test]
fn consecutive_draws_with_shared_textures_and_distinct_material_heap_offsets_batch_into_single_draw_indexed() {
    use crate::fileloader::material_v2::{ParamValue, ResolvedMaterialV2};
    use crate::fileloader::shader::{Binding, BindingKind, Stage};
    use crate::fileloader::shader_v2::{
        MaterialLayout, ParamDeclInput, ParamType,
    };

    let mut lib = deferred_library();
    let lit = lib
        .shaders
        .iter_mut()
        .find(|s| s.uid == builtin_uids::lit_shader())
        .unwrap();
    lit.layout = MaterialLayout::build(
        &[ParamDeclInput {
            name: "base_color".into(),
            ty: ParamType::Vec4,
            default_value: ParamValue::Vec4([1.0, 1.0, 1.0, 1.0]),
        }],
        Vec::new(),
        Vec::new(),
    )
    .unwrap();
    for v in &mut lit.variants {
        if matches!(v.role.as_str(), "forward_opaque" | "deferred")
            && !v.bindings.iter().any(|b| b.group == 1 && b.binding == 0)
        {
            v.bindings.push(Binding {
                group: 1,
                binding: 0,
                name: "material_heap".into(),
                kind: BindingKind::Storage { read_only: true },
                stages: vec![Stage::Fragment],
                minimum_size: Some(16),
                fields: Vec::new(),
            });
        }
    }

    let mut pass = make_test_pass(1, 1, false, false);
    let mut mat_handles = Vec::new();
    for i in 0..4u32 {
        let mut mat = ResolvedMaterialV2::default_standard_lit();
        mat.shader_uid = builtin_uids::lit_shader();
        mat.params.insert(
            "base_color".into(),
            ParamValue::Vec4([0.2 * (i as f32 + 1.0), 0.5, 0.8, 1.0]),
        );
        let h = pass.assets.upsert_material(
            AssetUid::deterministic("falx.test", &format!("/mat/batch_scalar_{i}")),
            Arc::new(mat),
        );
        mat_handles.push(h);
    }
    mutate_objects(&mut pass, |objs| {
        let template = objs[0].clone();
        objs.clear();
        for (i, &h) in mat_handles.iter().enumerate() {
            let mut o = template.clone();
            o.object_key = 100 + i as u64;
            // Same depth so FrontToBack/ByState places all 4 identically adjacent.
            o.model = Mat4::from_translation(glam::Vec3::new((i as f32 - 1.5) * 0.1, 0.0, 0.0));
            o.materials = vec![Some(h)];
            objs.push(o);
        }
    });

    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    assert!(
        renderer
            .draw(
                &mut device,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass],
                    ui_passes: Vec::new(),
                },
            )
            .unwrap()
    );
    device.validate_last_submission_bind_groups().unwrap();

    let cmds = device.last_submission_commands();
    let gb_draws: Vec<std::ops::Range<u32>> = cmds
        .iter()
        .find_map(|c| match c {
            gpu::Command::Render {
                label, commands, ..
            } if label == "GBuffer" => Some(
                commands
                    .iter()
                    .filter_map(|rc| match rc {
                        gpu::RenderCommand::DrawIndexed(_, _, instances) => Some(instances.clone()),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => None,
        })
        .expect("missing GBuffer RenderPass");
    assert_eq!(
        gb_draws.len(),
        1,
        "4 identical meshes with shared Group 1 BindGroup and distinct MaterialHeap scalar offsets must merge into 1 DrawIndexed call, got {gb_draws:?}"
    );
    assert_eq!(gb_draws[0].len(), 4, "merged DrawIndexed must draw all 4 instances");
}

pub(super) fn add_unlit_lite(lib: &mut ShaderLibraryV2, pass: &mut PbrPass) {
    use crate::fileloader::material_v2::ResolvedMaterialV2;
    use crate::fileloader::shader::{Binding, BindingKind, Stage};
    use crate::fileloader::shader_v2::{CompiledVariant, ShaderCapabilities, ShaderEntry, ShadingModelId};

    let ro_storage = BindingKind::Storage { read_only: true };
    let mk_b = |group, binding, name: &str, kind| Binding {
        group,
        binding,
        name: name.into(),
        kind,
        stages: vec![Stage::Vertex, Stage::Fragment],
        fields: Vec::new(),
        minimum_size: None,
    };
    let unlit_uid = builtin_uids::unlit_shader();
    // Forward-Lite Unlit shader: uses ONLY view + user_globals in G0 and objects in G2 (0 engine textures).
    lib.shaders.push(ShaderEntry {
        uid: unlit_uid,
        path: "engine/surface/unlit.shader.toml".into(),
        name: "UnlitLite".into(),
        variants: vec![CompiledVariant {
            pass: "forward".into(),
            role: "forward_opaque".into(),
            variant_key_hash: compute_variant_key_hash("forward", &BTreeMap::new(), None),
            values: BTreeMap::new(),
            bindings: vec![
                mk_b(0, 0, "view", BindingKind::Uniform),
                mk_b(0, 12, "user_globals", BindingKind::Uniform),
                mk_b(2, 0, "objects", ro_storage),
            ],
            stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
            capabilities: ShaderCapabilities {
                shading_model: ShadingModelId::Unlit,
                supports_deferred: false,
                ..Default::default()
            },
            default_render_state: MaterialRenderState::default(),
        }],
        ..Default::default()
    });
    let mut unlit_mat = ResolvedMaterialV2::default_unlit();
    unlit_mat.shader_uid = unlit_uid;
    let unlit_h = pass.assets.upsert_material(
        AssetUid::deterministic("falx.test", "/mat/unlit_lite"),
        Arc::new(unlit_mat),
    );
    mutate_objects(pass, |objs| {
        let mut o2 = objs[0].clone();
        o2.object_key = 777;
        o2.model = Mat4::from_translation(glam::Vec3::new(0.5, 0.0, 0.0));
        o2.materials = vec![Some(unlit_h)];
        objs.push(o2);
    });
}

#[test]
fn mixed_full_and_forward_lite_draws_in_same_forward_list_validate_bind_groups() {
    // The base library's Lit forward variants already use shadow_map and planar_color.
    let mut lib = storage_shader_library();
    let mut pass = make_test_pass(1, 1, false, false);
    add_unlit_lite(&mut lib, &mut pass);

    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(crate::render::features::tiles::LightingPath::Forward);
    assert!(
        renderer
            .draw(
                &mut device,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass],
                    ui_passes: Vec::new(),
                },
            )
            .unwrap()
    );
    device
        .validate_last_submission_bind_groups()
        .expect("mixed Full Forward + Forward-Lite list must bind matching @group(0) layouts per draw");
}

#[test]
fn custom_post_feature_executes_all_three_stages_in_order_and_skips_zero_weight() {
    use crate::environment::render_params::CustomPostEntry;
    use crate::fileloader::{
        material_v2::{MaterialRenderState, ParamValue, ResolvedMaterialV2},
        shader::{Binding, BindingKind, Stage},
        shader_v2::{
            CompiledVariant, MaterialLayout, ParamDeclInput, ParamType, PostStage,
            ShaderCapabilities, ShaderDomain, ShaderEntry, compute_variant_key_hash,
        },
        uid::AssetUid,
    };

    let mut lib = stack_library();
    let mk_post_shader = |uid: AssetUid, name: &str, stage: PostStage, order: i32| {
        let layout = MaterialLayout::build(
            &[
                ParamDeclInput {
                    name: "tint".into(),
                    ty: ParamType::Vec4,
                    default_value: ParamValue::Vec4([1.0, 0.5, 0.25, 1.0]),
                },
                ParamDeclInput {
                    name: "intensity".into(),
                    ty: ParamType::F32,
                    default_value: ParamValue::F32(0.5),
                },
            ],
            vec![],
            vec![],
        )
        .unwrap();
        let ro_storage = BindingKind::Storage { read_only: true };
        ShaderEntry {
            uid,
            path: format!("assets/shaders/{name}.shader.toml"),
            name: name.into(),
            domain: ShaderDomain::PostProcess,
            hidden: false,
            post_stage: Some(stage),
            post_order: order,
            layout,
            variants: vec![CompiledVariant {
                pass: "custom_post".into(),
                role: "custom_post".into(),
                variant_key_hash: compute_variant_key_hash("custom_post", &BTreeMap::new(), None),
                values: BTreeMap::new(),
                bindings: vec![
                    Binding {
                        group: 0,
                        binding: 1,
                        name: "post_dispatch".into(),
                        kind: BindingKind::Uniform,
                        stages: vec![Stage::Fragment],
                        fields: Vec::new(),
                        minimum_size: Some(112),
                    },
                    Binding {
                        group: 0,
                        binding: 2,
                        name: "scene_color".into(),
                        kind: BindingKind::Texture2D,
                        stages: vec![Stage::Fragment],
                        fields: Vec::new(),
                        minimum_size: None,
                    },
                    Binding {
                        group: 0,
                        binding: 14,
                        name: "sampler_linear_clamp".into(),
                        kind: BindingKind::Sampler,
                        stages: vec![Stage::Fragment],
                        fields: Vec::new(),
                        minimum_size: None,
                    },
                    Binding {
                        group: 1,
                        binding: 0,
                        name: "material_heap".into(),
                        kind: ro_storage,
                        stages: vec![Stage::Fragment],
                        fields: Vec::new(),
                        minimum_size: None,
                    },
                ],
                stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
                capabilities: ShaderCapabilities::default(),
                default_render_state: MaterialRenderState::default(),
            }],
            ..Default::default()
        }
    };

    let s_bt = AssetUid::deterministic("test.cp", "before_trans");
    let s_tm_hi = AssetUid::deterministic("test.cp", "before_tm_200");
    let s_tm_lo = AssetUid::deterministic("test.cp", "before_tm_50");
    let s_at = AssetUid::deterministic("test.cp", "after_tm");
    lib.shaders.push(mk_post_shader(s_bt, "BeforeTrans", PostStage::BeforeTransparency, 10));
    lib.shaders.push(mk_post_shader(s_tm_hi, "BeforeTM200", PostStage::BeforeTonemap, 200));
    lib.shaders.push(mk_post_shader(s_tm_lo, "BeforeTM50", PostStage::BeforeTonemap, 50));
    lib.shaders.push(mk_post_shader(s_at, "AfterTM", PostStage::AfterTonemap, 100));

    let make_mat = |shader_uid: AssetUid| -> ResolvedMaterialV2 {
        ResolvedMaterialV2 {
            shader_uid,
            parent_uid: None,
            lock_static_switches: false,
            effective_compile_key: ResolvedMaterialV2::compute_compile_key(
                shader_uid,
                &BTreeMap::new(),
                MaterialRenderState::default(),
            ),
            render_state: MaterialRenderState::default(),
            keywords: BTreeMap::new(),
            params: BTreeMap::new(),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
        }
    };
    let m_bt = AssetUid::deterministic("test.cp.mat", "bt");
    let m_tm_hi = AssetUid::deterministic("test.cp.mat", "tm_hi");
    let m_tm_lo = AssetUid::deterministic("test.cp.mat", "tm_lo");
    let m_at = AssetUid::deterministic("test.cp.mat", "at");

    // 1. Zero-weight entries must execute ZERO custom post passes (zero RT/pass overhead).
    let mut pass_zero = make_test_pass(1, 1, false, false);
    pass_zero.assets.upsert_material(m_bt, Arc::new(make_mat(s_bt)));
    pass_zero.assets.upsert_material(m_at, Arc::new(make_mat(s_at)));
    pass_zero.custom_post_passes = vec![
        CustomPostEntry { material: m_bt, weight: 0.0, param_overrides: Vec::new() },
        CustomPostEntry { material: m_at, weight: 0.0, param_overrides: Vec::new() },
    ];
    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    assert!(
        renderer
            .draw(
                &mut device,
                PbrShaders::web(&lib),
                &Frame { number: 1, pbr_passes: vec![pass_zero], ui_passes: Vec::new() }
            )
            .unwrap()
    );
    device.validate_last_submission_bind_groups().unwrap();
    let snap_zero = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let zero_names: Vec<&str> = snap_zero.passes.iter().map(|p| p.name.as_str()).collect();
    assert!(
        !zero_names.iter().any(|n| n.contains("CustomPost_")),
        "weight == 0.0 must skip all custom post passes, got {zero_names:?}"
    );

    // 2. Active entries across all 3 stages (native post disabled -> ToneMap -> AfterTonemap -> Output).
    let mut pass_no_post = make_test_pass(2, 2, false, false);
    pass_no_post.assets.upsert_material(m_bt, Arc::new(make_mat(s_bt)));
    pass_no_post.assets.upsert_material(m_tm_hi, Arc::new(make_mat(s_tm_hi)));
    pass_no_post.assets.upsert_material(m_tm_lo, Arc::new(make_mat(s_tm_lo)));
    pass_no_post.assets.upsert_material(m_at, Arc::new(make_mat(s_at)));
    pass_no_post.custom_post_passes = vec![
        CustomPostEntry { material: m_bt, weight: 0.5, param_overrides: Vec::new() },
        // Deliberately push order 200 before order 50 to assert sorting by post_order
        CustomPostEntry { material: m_tm_hi, weight: 0.8, param_overrides: Vec::new() },
        CustomPostEntry {
            material: m_tm_lo,
            weight: 1.0,
            param_overrides: vec![("tint".into(), ParamValue::Vec4([0.2, 0.4, 0.8, 1.0]))],
        },
        CustomPostEntry { material: m_at, weight: 0.75, param_overrides: Vec::new() },
    ];
    assert!(
        renderer
            .draw(
                &mut device,
                PbrShaders::web(&lib),
                &Frame { number: 2, pbr_passes: vec![pass_no_post], ui_passes: Vec::new() }
            )
            .unwrap()
    );
    device
        .validate_last_submission_bind_groups()
        .expect("custom post passes with @group(0)+@group(1) MaterialHeap must validate");
    let snap_active = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let names: Vec<&str> = snap_active.passes.iter().map(|p| p.name.as_str()).collect();
    let idx_bt = names.iter().position(|n| n.contains("CustomPost_before_transparency_0")).expect("missing BeforeTransparency");
    let idx_tm0 = names.iter().position(|n| n.contains("CustomPost_before_tonemap_0")).expect("missing BeforeTonemap 0");
    let idx_tm1 = names.iter().position(|n| n.contains("CustomPost_before_tonemap_1")).expect("missing BeforeTonemap 1");
    let idx_tonemap = names.iter().position(|n| n.ends_with("ToneMap")).expect("missing ToneMap");
    let idx_at = names.iter().position(|n| n.contains("CustomPost_after_tonemap_0")).expect("missing AfterTonemap");
    assert!(idx_bt < idx_tm0 && idx_tm0 < idx_tm1 && idx_tm1 < idx_tonemap && idx_tonemap < idx_at, "order={names:?}");

    // 3. Active entries with native PostProcess enabled (ColorGrading -> AfterTonemap -> PostFinal).
    let mut pass_with_post = make_test_pass(3, 3, false, false);
    pass_with_post.post_process.bloom = true;
    pass_with_post.assets.upsert_material(m_tm_lo, Arc::new(make_mat(s_tm_lo)));
    pass_with_post.assets.upsert_material(m_at, Arc::new(make_mat(s_at)));
    pass_with_post.custom_post_passes = vec![
        CustomPostEntry { material: m_tm_lo, weight: 0.9, param_overrides: Vec::new() },
        CustomPostEntry { material: m_at, weight: 0.5, param_overrides: Vec::new() },
    ];
    assert!(
        renderer
            .draw(
                &mut device,
                PbrShaders::web(&lib),
                &Frame { number: 3, pbr_passes: vec![pass_with_post], ui_passes: Vec::new() }
            )
            .unwrap()
    );
    device
        .validate_last_submission_bind_groups()
        .expect("custom post passes inside full PostProcess chain must validate");
    let snap_full = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let full_names: Vec<&str> = snap_full.passes.iter().map(|p| p.name.as_str()).collect();
    let f_btm = full_names.iter().position(|n| n.contains("CustomPost_before_tonemap_0")).unwrap();
    let f_color = full_names.iter().position(|n| n.ends_with("ColorGrading")).unwrap();
    let f_atm = full_names.iter().position(|n| n.contains("CustomPost_after_tonemap_0")).unwrap();
    let f_final = full_names.iter().position(|n| n.ends_with("PostFinal")).unwrap();
    assert!(f_btm < f_color && f_color < f_atm && f_atm < f_final, "full_order={full_names:?}");
}
