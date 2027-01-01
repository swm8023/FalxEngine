use super::*;

fn clear_variant(library: &mut ShaderLibraryV2) -> &mut CompiledVariant {
    library
        .shaders
        .iter_mut()
        .flat_map(|shader| &mut shader.variants)
        .find(|variant| variant.role == "shadow_clear")
        .unwrap()
}

#[test]
fn invalid_shader_contract_is_rejected_on_retry_and_can_be_repaired() {
    let mut library = shadow_clear_library();
    // Empty blobs in the fake library bypass reflection checks. Give only the
    // clear stage a compiled payload and corrupt its reflected binding list.
    let index = library.intern_blob(StageBlob::from_wgsl(
        "@vertex fn main() -> @builtin(position) vec4f { return vec4f(0., 0., 1., 1.); }".into(),
    ));
    let clear = clear_variant(&mut library);
    clear.stages[0].blob_index = index;
    clear.bindings.push(Binding {
        group: 0,
        binding: 0,
        name: "unexpected_clear_binding".into(),
        kind: BindingKind::Uniform,
        stages: vec![Stage::Vertex],
        fields: Vec::new(),
        minimum_size: None,
    });

    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let frame = Frame {
        pbr_passes: vec![shadow_test_pass()],
        ..Default::default()
    };
    for _ in 0..2 {
        let error = renderer
            .draw(&mut dev, PbrShaders::web(&library), &frame)
            .unwrap_err();
        assert!(error.0.contains("shadow_clear") && error.0.contains("unexpected_clear_binding"));
        assert!(!renderer.last_frame_prewarmed());
        assert!(dev.last_submission_commands().is_empty());
    }
    #[cfg(any(target_arch = "wasm32", feature = "native-editor"))]
    {
        let error = renderer
            .warm_skinning(&dev, PbrShaders::web(&library))
            .unwrap_err();
        assert!(error.0.contains("unexpected_clear_binding"));
    }

    // Keep the same address and counts. A failed signature must not be cached.
    clear_variant(&mut library).bindings.clear();
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&library), &frame)
            .unwrap()
    );
    dev.validate_last_submission_bind_groups().unwrap();
}

#[test]
fn changing_shader_library_redraws_static_shadows_once() {
    let original = shadow_clear_library();
    let identical_clone = shadow_clear_library();
    let mut replacement = shadow_clear_library();
    replacement.intern_blob(StageBlob::from_wgsl("/* hot reloaded shader */".into()));
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let mut pass = shadow_test_pass();
    mutate_objects(&mut pass, |objects| objects.truncate(1));
    let mut frame = Frame {
        pbr_passes: vec![pass],
        ..Default::default()
    };
    for (library, first_redraw) in [(&original, true), (&identical_clone, false), (&replacement, true)] {
        for redraw in [first_redraw, false] {
            frame.number += 1;
            assert!(
                renderer
                    .draw(&mut dev, PbrShaders::web(library), &frame)
                    .unwrap()
            );
            let commands = dev.last_submission_commands();
            assert_eq!(
                !find_pass_commands(&commands, "ShadowMap").is_empty(),
                redraw
            );
        }
    }
}
