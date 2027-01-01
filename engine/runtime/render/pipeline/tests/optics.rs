//! Glass coverage and transmission are independent, including in depth-only lists.
use super::*;

const GLASS_MODES: [MaterialBlendMode; 3] = [
    MaterialBlendMode::Opaque,
    MaterialBlendMode::Mask,
    MaterialBlendMode::Blend,
];

fn glass_pass(blend: MaterialBlendMode) -> PbrPass {
    let mut mat = ResolvedMaterialV2::default_standard_lit();
    mat.render_state.blend = blend;
    mat.keywords
        .insert("USE_TRANSMISSION".into(), VariantValue::Bool(true));
    mat.params
        .insert("transmission".into(), ParamValue::F32(0.9));
    material_pass(mat)
}

fn material_pass(mut mat: ResolvedMaterialV2) -> PbrPass {
    let mut pass = make_test_pass(1, 440, true, false);
    pass.camera.eye = [0., 0., 3.];
    pass.camera.look_at = [0.; 3];
    mat.recompute_compile_key();
    let uid = AssetUid::deterministic("falx.test", "/mat/window");
    let window = pass.assets.upsert_material(uid, Arc::new(mat));
    mutate_objects(&mut pass, |objs| {
        objs[1].materials = vec![Some(window)];
        objs[1].cast_shadow = true;
    });
    pass
}

fn capture(
    lib: &ShaderLibraryV2,
    pass: PbrPass,
    kind: PipelineKind,
    lighting: LightingPath,
) -> (RgDebugSnapshot, FakeDevice) {
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::with_pipeline(kind);
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    // Keep physical render pass labels separate so the indexed draws can be counted.
    renderer.set_immediate_mode(true);
    renderer.set_lighting_path(lighting);
    let frame = Frame {
        number: 1,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(lib), &frame)
            .unwrap()
    );
    dev.validate_last_submission_bind_groups().unwrap();
    let graph = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    (graph, dev)
}

fn draws(dev: &FakeDevice, name: &str) -> usize {
    find_pass_commands(&dev.last_submission_commands(), name)
        .iter()
        .map(|cmd| match cmd {
            gpu::RenderCommand::DrawIndexed(_, _, instances) => instances.len(),
            _ => 0,
        })
        .sum()
}

fn transparent_blends(dev: &FakeDevice, name: &str) -> Vec<gfx::Blend> {
    let commands = dev.last_submission_commands();
    let mut pipe = None;
    let mut blends = Vec::new();
    for cmd in find_pass_commands(&commands, name) {
        match cmd {
            gpu::RenderCommand::Pipeline(p) => pipe = Some(p),
            gpu::RenderCommand::DrawIndexed(_, _, instances) => {
                let (targets, depth) = dev.pipeline_targets_and_depth(pipe.unwrap()).unwrap();
                let depth = depth.unwrap();
                assert!(!depth.write, "{name} must not write depth");
                assert_eq!(depth.compare, gfx::DepthCompare::LessEqual);
                blends.extend(instances.clone().map(|_| targets[0].blend));
            }
            _ => {}
        }
    }
    blends
}

fn check_glass_draw(dev: &FakeDevice, name: &str, blend: gfx::Blend) {
    assert_eq!(transparent_blends(dev, name), [blend], "{name} coverage");
}

fn check_snapshot(graph: &RgDebugSnapshot) {
    let order = |name: &str| {
        graph
            .passes
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.exec_order)
            .unwrap_or_else(|| panic!("expected a live {name}"))
    };
    assert!(order("Skybox") < order("OpaqueSnapshot"));
    assert!(order("OpaqueSnapshot") < order("Transparent"));
    let consumers: Vec<_> = graph
        .accesses
        .iter()
        .filter(|a| {
            !a.is_attachment && graph.resources[a.resource_id as usize].name == "OpaqueSnapshot"
        })
        .map(|a| graph.passes[a.pass_id as usize].name.as_str())
        .collect();
    assert_eq!(consumers, ["Transparent"]);
}

fn forward_glass(blend: MaterialBlendMode) {
    let mut pass = glass_pass(blend);
    pass.post_process.taa = true;
    let (graph, dev) = capture(
        &storage_shader_library(),
        pass,
        PipelineKind::MainPbr,
        LightingPath::Forward,
    );
    assert_eq!(
        draws(&dev, "PrePassVelocity"),
        1,
        "only the wall writes depth"
    );
    assert_eq!(
        draws(&dev, "ForwardOpaque"),
        1,
        "only the wall shades before the snapshot"
    );
    check_snapshot(&graph);
    check_glass_draw(&dev, "Transparent", blend.to_gfx_blend());
}

#[test]
fn opaque_glass_reads_the_background_once() {
    forward_glass(MaterialBlendMode::Opaque);
}

#[test]
fn masked_glass_reads_the_background_once() {
    forward_glass(MaterialBlendMode::Mask);
}

#[test]
fn blended_glass_keeps_alpha_coverage() {
    forward_glass(MaterialBlendMode::Blend);
}

#[test]
fn glass_and_regular_blends_sort_together_by_depth() {
    let lib = storage_shader_library();
    for mode in GLASS_MODES {
        let mut pass = glass_pass(mode);
        let uid = AssetUid::deterministic("falx.test", "/mat/trans");
        let ordinary = pass.assets.material_handle(uid);
        let mut glow = ResolvedMaterialV2::default_standard_lit();
        glow.render_state.blend = MaterialBlendMode::Additive;
        glow.recompute_compile_key();
        let glow = pass.assets.upsert_material(
            AssetUid::deterministic("falx.test", "/mat/glow"),
            Arc::new(glow),
        );
        mutate_objects(&mut pass, |objects| {
            // Distinct blend modes identify each draw even after sorting.
            for (object_key, z, material) in [(3, 1.8, glow), (4, 0.2, ordinary)] {
                let mut obj = objects[1].clone();
                obj.object_key = object_key;
                obj.world_center = [0., 0., z];
                obj.model = Mat4::from_translation(obj.world_center.into());
                obj.materials = vec![Some(material)];
                objects.push(obj);
            }
        });
        let (graph, dev) = capture(&lib, pass, PipelineKind::MainPbr, LightingPath::Forward);
        check_snapshot(&graph);
        assert_eq!(
            transparent_blends(&dev, "Transparent"),
            [
                gfx::Blend::Alpha,
                gfx::Blend::Premultiply,
                gfx::Blend::Additive
            ]
        );
    }
}

#[test]
fn inactive_standard_lit_transmission_keeps_opaque_depth_and_skips_snapshot() {
    let lib = storage_shader_library();
    for (enabled, factor) in [
        (Some(false), Some(0.9)),
        (None, Some(0.9)),
        (Some(true), Some(0.0)),
        (Some(true), None),
    ] {
        let mut mat = ResolvedMaterialV2::default_standard_lit();
        if let Some(on) = enabled {
            mat.keywords
                .insert("USE_TRANSMISSION".into(), VariantValue::Bool(on));
        }
        if let Some(amount) = factor {
            mat.params
                .insert("transmission".into(), ParamValue::F32(amount));
        }
        // The package must retain the clipped variant for later parameter changes.
        assert_eq!(mat.is_transmissive(), enabled.unwrap_or(false));
        let mut pass = material_pass(mat);
        pass.post_process.taa = true;
        let (graph, dev) = capture(&lib, pass, PipelineKind::MainPbr, LightingPath::Forward);
        assert!(!graph.passes.iter().any(|p| p.name == "OpaqueSnapshot"));
        assert_eq!(draws(&dev, "PrePassVelocity"), 2);
        assert_eq!(draws(&dev, "ForwardOpaque"), 2);
        assert_eq!(draws(&dev, "Transparent"), 0);
    }
}

#[test]
fn animated_factor_reclassifies_the_same_material_without_changing_its_variant() {
    let mut pass = glass_pass(MaterialBlendMode::Opaque);
    pass.post_process.taa = true;
    let mut glass = crate::render::material::DynamicMaterial::from_asset(
        &pass.assets,
        AssetUid::deterministic("falx.test", "/mat/window"),
    )
    .unwrap();
    let variant = glass.material().effective_compile_key;
    mutate_objects(&mut pass, |objs| {
        objs[1].materials = vec![Some(glass.handle())];
    });
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    let lib = storage_shader_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_immediate_mode(true);
    for amount in [0.0, 0.8, 0.0] {
        frame.number += 1;
        glass
            .set_param(
                &frame.pbr_passes[0].assets,
                "transmission",
                ParamValue::F32(amount),
            )
            .unwrap();
        assert_eq!(glass.material().effective_compile_key, variant);
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        dev.validate_last_submission_bind_groups().unwrap();
        let transparent = usize::from(amount > 0.0);
        assert_eq!(draws(&dev, "PrePassVelocity"), 2 - transparent);
        assert_eq!(draws(&dev, "Transparent"), transparent);
    }
}

#[test]
fn solid_metal_cannot_transmit_but_a_metallic_map_can_expose_glass() {
    let mut mat = ResolvedMaterialV2::default_standard_lit();
    mat.keywords
        .insert("USE_TRANSMISSION".into(), VariantValue::Bool(true));
    mat.params
        .insert("transmission".into(), ParamValue::F32(0.8));
    mat.params.insert("metallic".into(), ParamValue::F32(1.0));
    let mut pass = material_pass(mat.clone());
    pass.post_process.taa = true;
    let (graph, dev) = capture(
        &storage_shader_library(),
        pass,
        PipelineKind::MainPbr,
        LightingPath::Forward,
    );
    assert!(!graph.passes.iter().any(|p| p.name == "OpaqueSnapshot"));
    assert_eq!(draws(&dev, "PrePassVelocity"), 2);
    assert_eq!(draws(&dev, "Transparent"), 0);

    mat.textures.insert(
        "metallic_roughness_map".into(),
        Some(AssetUid::deterministic("falx.test", "/tex/metallic")),
    );
    let lib = storage_shader_library();
    let idx = crate::render::features::ShaderIndex::build(&lib);
    let caps = idx.capabilities_for(mat.shader_uid, &mat.keywords, mat.render_state);
    assert!(mat.has_active_transmission(&caps));
}

#[test]
fn tiled_and_deferred_glass_never_writes_prepass_gbuffer_or_opaque_extras() {
    let lib = post_stack::deferred_library();
    for path in [
        LightingPath::TiledForward,
        LightingPath::DeferredPrimary,
        LightingPath::Deferred,
    ] {
        for mode in GLASS_MODES {
            let (graph, dev) = capture(&lib, glass_pass(mode), PipelineKind::MainPbr, path);
            assert_eq!(draws(&dev, "PrePassVelocity"), 1, "{path:?} {mode:?} depth");
            assert_eq!(
                draws(
                    &dev,
                    if path.deferred() {
                        "GBuffer"
                    } else {
                        "ForwardOpaque"
                    }
                ),
                1
            );
            assert_eq!(draws(&dev, "ForwardOpaqueExtras"), 0);
            check_snapshot(&graph);
            check_glass_draw(&dev, "Transparent", mode.to_gfx_blend());
        }
    }
}

#[test]
fn transmissive_surfaces_do_not_cast_solid_shadows() {
    let lib = test_shader_library();
    for mode in GLASS_MODES {
        let mut pass = glass_pass(mode);
        pass.lights = shadow_test_pass().lights;
        let (_, dev) = capture(&lib, pass, PipelineKind::MainPbr, LightingPath::Forward);
        assert_eq!(
            draws(&dev, "ShadowMap"),
            0,
            "{mode:?} glass casts a solid shadow"
        );
    }
}

#[test]
fn missing_glass_variants_preserve_mask_and_clip_but_exact_variants_win() {
    use crate::render::scene_draw::PassTag;
    use crate::render::shader::ShaderIndex;

    let mut mat = ResolvedMaterialV2::default_standard_lit();
    mat.render_state.blend = MaterialBlendMode::Mask;
    mat.render_state.cull = MaterialCullMode::None;
    let mut lib = test_shader_library();
    let lit = &mut lib.shaders[0];
    let scope = lit.inferred_pass_keywords.get_mut("forward").unwrap();
    for kw in ["USE_TRANSMISSION", "DOUBLE_SIDED"] {
        mat.keywords.insert(kw.into(), VariantValue::Bool(true));
        scope.push(kw.into());
        lit.default_keywords
            .insert(kw.into(), VariantValue::Bool(false));
    }
    mat.recompute_compile_key();

    for two_sided in [false, true] {
        let lit = &mut lib.shaders[0];
        let scope = &lit.inferred_pass_keywords["forward"];
        for clip in [false, true] {
            let mut variant = lit.variants[0].clone();
            variant.values = BTreeMap::from([
                ("USE_TRANSMISSION".into(), VariantValue::Bool(true)),
                ("DOUBLE_SIDED".into(), VariantValue::Bool(two_sided)),
                ("USE_ALPHA_MASK".into(), VariantValue::Bool(true)),
                ("USE_PLANAR_CLIP".into(), VariantValue::Bool(clip)),
            ]);
            variant.variant_key_hash =
                compute_variant_key_hash("forward", &variant.values, Some(scope));
            lit.variants.push(variant);
        }

        let mut index = ShaderIndex::build(&lib);
        let variants = index.material_variants(&mat);
        for clip in [false, true] {
            let key = index
                .resolve_material_pass(
                    &variants,
                    PassTag::Forward,
                    mat.render_state,
                    false,
                    false,
                    None,
                    None,
                    clip,
                )
                .unwrap()
                .unwrap();
            let values =
                &lib.shaders[key.shader_idx as usize].variants[key.variant_idx as usize].values;
            for (kw, enabled) in [
                ("USE_TRANSMISSION", true),
                ("USE_ALPHA_MASK", true),
                ("USE_PLANAR_CLIP", clip),
                ("DOUBLE_SIDED", two_sided),
            ] {
                assert_eq!(values.get(kw), Some(&VariantValue::Bool(enabled)), "{kw}");
            }
        }
    }
}

#[test]
fn preview_and_stripped_library_fall_back_without_sampling_a_snapshot() {
    for kind in [PipelineKind::MainPbr, PipelineKind::Preview] {
        let mut lib = test_shader_library();
        if matches!(kind, PipelineKind::MainPbr) {
            lib.shaders.retain(|s| s.name != "OpaqueSnapshot");
        }
        for mode in GLASS_MODES {
            let (graph, dev) = capture(&lib, glass_pass(mode), kind, LightingPath::Forward);
            assert!(!graph.passes.iter().any(|p| p.name == "OpaqueSnapshot"));
            assert_eq!(draws(&dev, "ForwardOpaque"), 1);
            check_glass_draw(&dev, "Transparent", gfx::Blend::Premultiply);
        }
    }
}

#[test]
fn reflected_glass_blends_over_the_capture_without_recursive_refraction() {
    let mut pass = glass_pass(MaterialBlendMode::Opaque);
    mutate_objects(&mut pass, |objs| {
        objs[0].reflection_plane = Some([0., 0., 1., -0.5]);
    });
    let (graph, dev) = capture(
        &storage_shader_library(),
        pass,
        PipelineKind::MainPbr,
        LightingPath::Forward,
    );
    check_glass_draw(&dev, "PlanarBackground_0", gfx::Blend::Premultiply);
    check_snapshot(&graph);
    check_glass_draw(&dev, "Transparent", gfx::Blend::Replace);
}
