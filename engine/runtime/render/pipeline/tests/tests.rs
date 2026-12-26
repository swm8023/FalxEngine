mod extensions;
mod post_stack;

use super::*;
use crate::fileloader::cooked::{ResolvedMaterialV2, Transmission};
use crate::fileloader::material_v2::{
    MaterialBlendMode, MaterialCullMode, MaterialRenderState, ParamValue,
};
use crate::fileloader::shader::{Binding, BindingKind, Stage, VariantValue};
use crate::fileloader::shader_v2::{
    CompiledStageRef, CompiledVariant, ExtraPassDesc, MaterialLayout, ParamDeclInput, ParamType,
    ReflectedTexture, SamplerRef, ShaderCapabilities, ShaderEntry, ShaderLibraryV2, ShadingModelId,
    StageBlob, StaticSamplerKind, TextureDim, TextureFallback, compute_variant_key_hash,
};
use crate::fileloader::uid::{AssetUid, builtin_uids};
use crate::foundation::math::Mat4;
use crate::foundation::{CameraPose, TargetId};
use crate::render::graph::RgDebugSnapshot;
use crate::render::graph::tests::FakeDevice;
use crate::render::pbr::{PbrDrawItem, PbrPass};
use crate::render::{PostProcessSettings, RenderTarget, TargetKind};
use crate::scene::AssetStore;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) fn mk_stage_v2(kind: Stage) -> CompiledStageRef {
    CompiledStageRef {
        kind,
        entry: "main".into(),
        blob_index: 0,
        constants: Vec::new(),
        inputs: Vec::new(),
        workgroup_size: [1, 1, 1],
    }
}

pub(super) fn mk_vel_variant(pass: &str, role: &str, has_frag: bool) -> CompiledVariant {
    let ro_storage = BindingKind::Storage { read_only: true };
    let stages = if has_frag {
        vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)]
    } else {
        vec![mk_stage_v2(Stage::Vertex)]
    };
    CompiledVariant {
        pass: pass.into(),
        role: role.into(),
        variant_key_hash: compute_variant_key_hash(pass, &BTreeMap::new(), None),
        values: BTreeMap::new(),
        bindings: vec![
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
                group: 2,
                binding: 0,
                name: "objects".into(),
                kind: ro_storage,
                stages: vec![Stage::Vertex],
                fields: Vec::new(),
                minimum_size: None,
            },
        ],
        stages,
        capabilities: ShaderCapabilities::default(),
        default_render_state: MaterialRenderState::default(),
    }
}

fn default_lit_layout() -> MaterialLayout {
    MaterialLayout::build(
        &[
            ParamDeclInput {
                name: "base_color".into(),
                ty: ParamType::Vec4,
                default_value: ParamValue::Vec4([1.0; 4]),
            },
            ParamDeclInput {
                name: "roughness".into(),
                ty: ParamType::F32,
                default_value: ParamValue::F32(0.5),
            },
            ParamDeclInput {
                name: "metallic".into(),
                ty: ParamType::F32,
                default_value: ParamValue::F32(0.0),
            },
        ],
        vec![ReflectedTexture {
            name: "albedo_map".into(),
            binding: 1,
            dim: TextureDim::D2,
            default_fallback: TextureFallback::White,
            expected_srgb: true,
            sampler_ref: SamplerRef::Static(StaticSamplerKind::LinearRepeat),
        }],
        Vec::new(),
    )
    .unwrap()
}

pub(super) fn test_shader_library() -> ShaderLibraryV2 {
    let mut lib = ShaderLibraryV2::default();
    lib.intern_blob(StageBlob::from_wgsl(String::new()));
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

    // Built-in StandardLit 2.0 (Forward + synthesized geometric shadow/pre_depth/velocity/planar for AlphaMask)
    let mut lit_variants = Vec::new();
    let fwd_scope = vec!["USE_ALPHA_MASK".to_owned(), "USE_PLANAR_CLIP".to_owned()];
    let mask_scope = vec!["USE_ALPHA_MASK".to_owned()];
    for use_mask in [false, true] {
        let mut caps = ShaderCapabilities {
            shading_model: ShadingModelId::DefaultLit,
            has_alpha_clip: use_mask,
            ..Default::default()
        };
        caps.recompute_fallback_gates(false);
        for planar_clip in [false, true] {
            let vals = BTreeMap::from([
                ("USE_ALPHA_MASK".into(), VariantValue::Bool(use_mask)),
                ("USE_PLANAR_CLIP".into(), VariantValue::Bool(planar_clip)),
            ]);
            lit_variants.push(CompiledVariant {
                pass: "forward".into(),
                role: "forward_opaque".into(),
                variant_key_hash: compute_variant_key_hash("forward", &vals, Some(&fwd_scope)),
                values: vals,
                bindings: vec![
                    mk_b(0, 0, "view", BindingKind::Uniform),
                    mk_b(0, 1, "shadow_map", BindingKind::DepthTexture2D),
                    mk_b(0, 2, "shadow_sampler", BindingKind::ComparisonSampler),
                    mk_b(0, 12, "user_globals", BindingKind::Uniform),
                    mk_b(1, 0, "materials", ro_storage),
                    mk_b(1, 1, "albedo_map", BindingKind::Texture2D),
                    mk_b(2, 0, "objects", ro_storage),
                    mk_b(2, 1, "lightmap", BindingKind::Texture2D),
                    mk_b(2, 2, "planar_color", BindingKind::Texture2D),
                ],
                stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
                capabilities: caps.clone(),
                default_render_state: MaterialRenderState::default(),
            });
        }
        let mask_vals = BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(use_mask))]);
        lit_variants.push(CompiledVariant {
            pass: "shadow".into(),
            role: if use_mask { "shadow_mask" } else { "shadow_depth" }.into(),
            variant_key_hash: compute_variant_key_hash("shadow", &mask_vals, Some(&mask_scope)),
            values: mask_vals.clone(),
            bindings: vec![
                mk_b(0, 0, "shadow", BindingKind::Uniform),
                mk_b(1, 0, "materials", ro_storage),
                mk_b(1, 1, "albedo_map", BindingKind::Texture2D),
                mk_b(2, 0, "objects", ro_storage),
            ],
            stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
            capabilities: caps.clone(),
            default_render_state: MaterialRenderState::default(),
        });
        for (pass_name, role) in [
            ("pre_depth", if use_mask { "pre_depth_mask" } else { "pre_depth_opaque" }),
            ("velocity", if use_mask { "velocity_mask" } else { "velocity_opaque" }),
            ("planar", if use_mask { "pre_depth_planar_mask" } else { "pre_depth_planar_opaque" }),
        ] {
            lit_variants.push(CompiledVariant {
                pass: pass_name.into(),
                role: role.into(),
                variant_key_hash: compute_variant_key_hash(pass_name, &mask_vals, Some(&mask_scope)),
                values: mask_vals.clone(),
                bindings: vec![
                    mk_b(0, 0, "geometry", BindingKind::Uniform),
                    mk_b(1, 0, "materials", ro_storage),
                    mk_b(1, 1, "albedo_map", BindingKind::Texture2D),
                    mk_b(2, 0, "objects", ro_storage),
                ],
                stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
                capabilities: caps.clone(),
                default_render_state: MaterialRenderState::default(),
            });
        }
    }
    lib.shaders.push(ShaderEntry {
        uid: builtin_uids::lit_shader(),
        path: "engine/lit.shader.toml".into(),
        name: "StandardLit".into(),
        shading_model: ShadingModelId::DefaultLit,
        layout: default_lit_layout(),
        inferred_pass_keywords: BTreeMap::from([
            ("forward".into(), fwd_scope),
            ("shadow".into(), mask_scope.clone()),
            ("pre_depth".into(), mask_scope.clone()),
            ("velocity".into(), mask_scope.clone()),
            ("planar".into(), mask_scope),
        ]),
        default_keywords: BTreeMap::from([
            ("USE_ALPHA_MASK".into(), VariantValue::Bool(false)),
            ("USE_PLANAR_CLIP".into(), VariantValue::Bool(false)),
        ]),
        variants: lit_variants,
        ..Default::default()
    });

    // Skybox
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/skybox"),
        path: "engine/skybox.shader.toml".into(),
        name: "Skybox".into(),
        variants: vec![CompiledVariant {
            pass: "skybox".into(),
            role: "skybox".into(),
            variant_key_hash: compute_variant_key_hash("skybox", &BTreeMap::new(), None),
            values: BTreeMap::new(),
            bindings: vec![
                mk_b(0, 0, "sky", BindingKind::Uniform),
                mk_b(0, 1, "skybox_map", BindingKind::TextureCube),
                mk_b(0, 2, "skybox_sampler", BindingKind::Sampler),
            ],
            stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
            capabilities: ShaderCapabilities::default(),
            default_render_state: MaterialRenderState {
                cull: MaterialCullMode::None,
                depth_write: false,
                ..Default::default()
            },
        }],
        ..Default::default()
    });

    // Opaque snapshot
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/opaque_snapshot"),
        path: "engine/opaque_snapshot.shader.toml".into(),
        name: "OpaqueSnapshot".into(),
        variants: vec![CompiledVariant {
            pass: "opaque_snapshot".into(),
            role: "opaque_snapshot".into(),
            variant_key_hash: compute_variant_key_hash("opaque_snapshot", &BTreeMap::new(), None),
            values: BTreeMap::new(),
            bindings: vec![
                mk_b(0, 0, "src", BindingKind::Texture2D),
                mk_b(0, 1, "depth_tex", BindingKind::DepthTexture2D),
            ],
            stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
            capabilities: ShaderCapabilities::default(),
            default_render_state: MaterialRenderState::default(),
        }],
        ..Default::default()
    });

    // ToneMap
    let mut tm_variants = Vec::new();
    for srgb in [false, true] {
        let vals = BTreeMap::from([("OUTPUT_SRGB".into(), VariantValue::Bool(srgb))]);
        tm_variants.push(CompiledVariant {
            pass: "tone_map".into(),
            role: "tone_map".into(),
            variant_key_hash: compute_variant_key_hash(
                "tone_map",
                &vals,
                Some(&["OUTPUT_SRGB".into()]),
            ),
            values: vals,
            bindings: vec![mk_b(0, 0, "scene_color", BindingKind::Texture2D)],
            stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
            capabilities: ShaderCapabilities::default(),
            default_render_state: MaterialRenderState::default(),
        });
    }
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/tone_map"),
        path: "engine/tone_map.shader.toml".into(),
        name: "ToneMap".into(),
        variants: tm_variants,
        ..Default::default()
    });

    // Built-in default rigid Shadow
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/shadow"),
        path: "engine/shadow.shader.toml".into(),
        name: "Shadow".into(),
        variants: vec![CompiledVariant {
            pass: "shadow".into(),
            role: "shadow_depth".into(),
            variant_key_hash: compute_variant_key_hash("shadow", &BTreeMap::new(), None),
            values: BTreeMap::new(),
            bindings: vec![
                Binding {
                    group: 0,
                    binding: 0,
                    name: "shadow".into(),
                    kind: BindingKind::Uniform,
                    stages: vec![Stage::Vertex],
                    fields: Vec::new(),
                    minimum_size: None,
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
            stages: vec![mk_stage_v2(Stage::Vertex)],
            capabilities: ShaderCapabilities::default(),
            default_render_state: MaterialRenderState::default(),
        }],
        ..Default::default()
    });

    lib
}

pub(super) fn storage_shader_library() -> ShaderLibraryV2 {
    let mut lib = test_shader_library();
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/velocity"),
        path: "engine/velocity.shader.toml".into(),
        name: "GeometryPrepass".into(),
        variants: vec![
            mk_vel_variant("pre-depth-opaque", "pre_depth_opaque", false),
            mk_vel_variant("pre-depth-planar-opaque", "pre_depth_planar_opaque", true),
            mk_vel_variant("velocity-opaque", "velocity_opaque", true),
            mk_vel_variant("velocity-skinned-opaque", "velocity_skinned_opaque", true),
        ],
        ..Default::default()
    });
    let mut post_variants = Vec::new();
    for role in ["post_ao", "post_denoise", "post_taa", "post_color", "post_final"] {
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
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/post_mock"),
        path: "engine/system/post-color.shader.toml".into(),
        name: "PostMock".into(),
        variants: post_variants,
        ..Default::default()
    });
    lib
}

pub(super) fn make_test_pass(
    target_id: u32,
    view_key: u64,
    with_transparent: bool,
    with_transmissive: bool,
) -> PbrPass {
    let assets = AssetStore::default();
    let mesh_h = assets.mesh_handle(builtin_uids::cube_mesh());
    let opaque_mat_h = assets.material_handle(builtin_uids::default_material());

    let mut objects = vec![PbrDrawItem {
        skin: None,
        object_key: 1,
        model: Mat4::IDENTITY,
        normal_to_world: Mat4::IDENTITY,
        mesh: mesh_h,
        materials: vec![Some(opaque_mat_h)],
        cast_shadow: false,
        receive_shadow: true,
        lightmap: None,
        reflection_plane: None,
        render_layer_mask: 1,
        world_center: [0.0; 3],
        world_extent: [0.5; 3],
        bounds_valid: true,
        custom_data: [[0.0; 4]; 2],
    }];

    if with_transparent || with_transmissive {
        let trans_mat_uid = AssetUid::deterministic(
            "falx.test",
            if with_transmissive {
                "/mat/glass"
            } else {
                "/mat/trans"
            },
        );
        let mut mat = ResolvedMaterialV2::default_standard_lit();
        mat.render_state.blend = MaterialBlendMode::Blend;
        mat.render_state.depth_write = false;
        if with_transmissive {
            mat.params.insert("transmission".into(), ParamValue::F32(0.9));
            mat.params.insert("ior".into(), ParamValue::F32(1.5));
            mat.params.insert("thickness".into(), ParamValue::F32(0.1));
            mat.params
                .insert("attenuation_distance".into(), ParamValue::F32(10.0));
        }
        let trans_mat_h = assets.upsert_material(trans_mat_uid, Arc::new(mat));
        objects.push(PbrDrawItem {
            skin: None,
            object_key: 2,
            model: Mat4::from_translation([0., 0., 1.].into()),
            normal_to_world: Mat4::IDENTITY,
            mesh: mesh_h,
            materials: vec![Some(trans_mat_h)],
            cast_shadow: false,
            receive_shadow: true,
            lightmap: None,
            reflection_plane: None,
            render_layer_mask: 1,
            world_center: [0.0, 0.0, 1.0],
            world_extent: [0.5; 3],
            bounds_valid: true,
            custom_data: [[0.0; 4]; 2],
        });
    }

    PbrPass {
        view_layers: Default::default(),
        post_process: PostProcessSettings::default(),
        view_key,
        dt: 1.0 / 60.0,
        target: RenderTarget {
            id: TargetId(target_id),
            kind: TargetKind::Texture,
            width: 128,
            height: 128,
        },
        clear: [0.1, 0.1, 0.1, 1.0],
        camera: CameraPose::default(),
        orthographic_height: None,
        exposure: 1.0,
        shadow_map_size: 256,
        environment: Default::default(),
        global_params: Default::default(),
        lights: Vec::new(),
        objects: Arc::from(objects),
        assets,
    }
}

pub(super) fn mutate_objects(pass: &mut PbrPass, f: impl FnOnce(&mut Vec<PbrDrawItem>)) {
    let mut objs = pass.objects.to_vec();
    f(&mut objs);
    pass.objects = Arc::from(objs);
}

pub(super) fn find_pass_commands<'a>(
    commands: &'a [gpu::Command],
    needle: &str,
) -> Vec<&'a gpu::RenderCommand> {
    let mut out = Vec::new();
    for cmd in commands {
        if let gpu::Command::Render {
            label, commands, ..
        } = cmd
            && label.contains(needle)
        {
            out.extend(commands.iter());
        }
    }
    out
}

#[test]
fn mirror_capture_tracks_camera_but_not_taa_jitter() {
    use crate::render::features::planar::{optics::Lens, prepare_captures};

    let mut pass = make_test_pass(1, 1, false, true);
    pass.camera.eye = [0., 0., 3.];
    pass.camera.look_at = [0.; 3];
    pass.post_process.taa = true;
    mutate_objects(&mut pass, |objs| {
        objs[0].reflection_plane = Some([0., 0., 1., -0.5]);
    });
    let lens = Lens {
        object_index: 1,
        slot: (pass.objects[1].object_key, 0),
        model: pass.objects[1].model,
        min: [-0.07, -0.07, -0.008],
        max: [0.07, 0.07, 0.008],
        glass: Transmission {
            amount: 1.,
            ior: 1.5,
            thickness: 0.016,
            attenuation_distance: 1.,
            lens_radius: 0.648,
            dispersion: 0.,
        },
    };
    let capture = |pass: &PbrPass, frame| {
        let size = [512, 512];
        let vp = pass
            .camera
            .viewport_projection(1., pass.orthographic_height)
            .view_projection();
        let [x, y] = post::jitter(frame, size);
        let raster = Mat4::from_translation([2. * x, -2. * y, 0.].into()) * vp;
        prepare_captures(pass, raster, size, std::slice::from_ref(&lens), None)
    };
    for height in [None, Some(1. / 0.22)] {
        pass.orthographic_height = height;
        let a = capture(&pass, 1);
        let b = capture(&pass, 2);
        let mirror = a.surfaces[&pass.objects[0].object_key];
        let glass = a.lenses[&lens.slot];
        assert_eq!(a.views[mirror].transform, b.views[mirror].transform);
        assert_eq!(a.views[mirror].resolution, b.views[mirror].resolution);
        assert_eq!(a.views[mirror].view_proj, b.views[mirror].view_proj);
        assert_ne!(a.views[glass].view_proj, b.views[glass].view_proj);
        pass.camera.eye[0] = 0.25;
        assert_ne!(
            a.views[mirror].view_proj,
            capture(&pass, 1).views[mirror].view_proj
        );
        pass.camera.eye[0] = 0.;
    }
}

#[test]
fn main_pbr_merges_forward_skybox_transparent_and_splits_on_glass_snapshot() {
    let lib = test_shader_library();
    let mut dev = FakeDevice::mobile_tbdr();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);

    let frame_no_glass = Frame {
        number: 1,
        pbr_passes: vec![make_test_pass(1, 100, true, false)],
        ui_passes: Vec::new(),
    };
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame_no_glass)
            .unwrap()
    );
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let fwd = snap.passes.iter().find(|p| p.name == "ForwardOpaque").unwrap();
    let sky = snap.passes.iter().find(|p| p.name == "Skybox").unwrap();
    let trn = snap.passes.iter().find(|p| p.name == "Transparent").unwrap();
    assert_eq!(fwd.rp_group_id, sky.rp_group_id);
    assert_eq!(fwd.rp_group_id, trn.rp_group_id);
    let depth_res = snap.resources.iter().find(|r| r.name == "SceneDepth").unwrap();
    assert!(depth_res.memoryless_eligible);
    assert!(depth_res.is_memoryless);

    let frame_glass = Frame {
        number: 2,
        pbr_passes: vec![make_test_pass(1, 100, true, true)],
        ui_passes: Vec::new(),
    };
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame_glass)
            .unwrap()
    );
    let snap2 = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let fwd2 = snap2.passes.iter().find(|p| p.name == "ForwardOpaque").unwrap();
    let sky2 = snap2.passes.iter().find(|p| p.name == "Skybox").unwrap();
    let os2 = snap2.passes.iter().find(|p| p.name == "OpaqueSnapshot").unwrap();
    let trn2 = snap2.passes.iter().find(|p| p.name == "Transparent").unwrap();
    assert_eq!(fwd2.rp_group_id, sky2.rp_group_id);
    assert_ne!(fwd2.rp_group_id, os2.rp_group_id);
    assert_ne!(os2.rp_group_id, trn2.rp_group_id);
    let depth2 = snap2.resources.iter().find(|r| r.name == "SceneDepth").unwrap();
    assert!(!depth2.is_memoryless);
}

#[test]
fn preview_pipeline_skips_post_and_keeps_scene_depth_memoryless() {
    let lib = test_shader_library();
    let mut dev = FakeDevice::mobile_tbdr();
    let mut renderer = PbrRenderer::with_pipeline(PipelineKind::Preview);
    renderer.set_rg_capture_mode(RgCaptureMode::CaptureNextFrame);

    let mut pass = make_test_pass(1, 200, true, true);
    pass.post_process.bloom = true;
    pass.post_process.ao = true;
    let frame = Frame {
        number: 1,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    assert!(renderer.draw(&mut dev, PbrShaders::web(&lib), &frame).unwrap());
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    assert!(!snap.passes.iter().any(|p| p.name == "OpaqueSnapshot"));
    assert!(!snap.passes.iter().any(|p| p.name.starts_with("post_")));
    let depth = snap.resources.iter().find(|r| r.name == "SceneDepth").unwrap();
    assert!(depth.is_memoryless);
    assert_eq!(renderer.rg_capture_mode(), RgCaptureMode::Off);
}

#[test]
fn history_camera_cuts_retire_only_the_departing_view() {
    let mut lib = storage_shader_library();
    let post = lib
        .shaders
        .iter_mut()
        .find(|s| s.path == "engine/system/post-color.shader.toml")
        .unwrap();
    for role in ["post_histogram", "post_adapt"] {
        post.variants.push(CompiledVariant {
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

    let mut device = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![
            make_test_pass(1, 10, false, false),
            make_test_pass(2, 100, false, false),
        ],
        ui_passes: Vec::new(),
    };
    for pass in &mut frame.pbr_passes {
        pass.post_process.taa = true;
        pass.post_process.exposure_mode = crate::render::ExposureMode::Auto;
    }
    let mut allocations: Vec<gfx::TextureView> = Vec::new();
    for i in 0..12 {
        let old = renderer
            .post_states
            .get(&frame.pbr_passes[1].view_key)
            .map(|st| (st.taa_slot, st.adapt_slot));
        frame.number = i;
        frame.pbr_passes[1].view_key = 100 + i;
        assert!(renderer.draw(&mut device, PbrShaders::web(&lib), &frame).unwrap());
        let history = renderer.rg_cache.history();
        assert_eq!(history.keyed_slot_count(), 4);
        assert_eq!(renderer.post_states[&10].number, i as u32);
        assert_eq!(renderer.post_states[&(100 + i)].number, 0);
        if let Some((taa, adapt)) = old {
            assert!(history.get(taa).is_none() && history.get(adapt).is_none());
        }
        for st in renderer.post_states.values() {
            for slot in [st.taa_slot, st.adapt_slot] {
                let view = &history.get(slot).unwrap().view;
                if !allocations.iter().any(|v| v.same_resource(view)) {
                    allocations.push(view.clone());
                }
            }
        }
    }
    assert_eq!(allocations.len(), 8);
}

#[test]
fn multi_view_single_frame_graph_isolates_scopes_and_supports_immediate_mode() {
    let lib = test_shader_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);

    for n in 1..=2 {
        let frame = Frame {
            number: n,
            pbr_passes: vec![
                make_test_pass(1, 10, false, false),
                make_test_pass(2, 20, false, false),
            ],
            ui_passes: Vec::new(),
        };
        assert!(renderer.draw(&mut dev, PbrShaders::web(&lib), &frame).unwrap());
    }
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    assert!(snap.scopes.iter().any(|s| s.name == "OffscreenView_0"));
    assert!(snap.scopes.iter().any(|s| s.name == "OffscreenView_1"));
    let normal_rp_count = renderer.last_render_pass_group_count();
    assert_eq!(normal_rp_count, 4);

    renderer.set_immediate_mode(true);
    let frame_imm = Frame {
        number: 3,
        pbr_passes: vec![
            make_test_pass(1, 10, false, false),
            make_test_pass(2, 20, false, false),
        ],
        ui_passes: Vec::new(),
    };
    assert!(renderer.draw(&mut dev, PbrShaders::web(&lib), &frame_imm).unwrap());
    assert_eq!(renderer.last_render_pass_group_count(), 6);
}

#[test]
fn skinning_compute_precedes_forward_draw_and_binds_prev_slot2_in_velocity() {
    let mut lib = storage_shader_library();
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/skinning"),
        path: "engine/skinning.shader.toml".into(),
        name: "Skinning".into(),
        variants: vec![CompiledVariant {
            pass: "skinning".into(),
            role: "skinning".into(),
            variant_key_hash: compute_variant_key_hash("skinning", &BTreeMap::new(), None),
            values: BTreeMap::new(),
            bindings: Vec::new(),
            stages: vec![mk_stage_v2(Stage::Compute)],
            capabilities: ShaderCapabilities::default(),
            default_render_state: MaterialRenderState::default(),
        }],
        ..Default::default()
    });
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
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
        objs[0].skin = Some(crate::render::skinning::SkinPose(Arc::from([Mat4::IDENTITY])));
    });
    let frame = Frame {
        number: 1,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    assert!(renderer.draw(&mut dev, PbrShaders::web(&lib), &frame).unwrap());
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let id = |name: &str| snap.passes.iter().find(|p| p.name.contains(name)).unwrap().id;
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

#[test]
fn empty_transparent_culls_transparent_and_cascades_opaque_snapshot() {
    let lib = test_shader_library();
    let mut dev = FakeDevice::mobile_tbdr();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);

    let mut pass = make_test_pass(1, 400, true, true);
    mutate_objects(&mut pass, |objs| {
        objs[1].model = Mat4::from_translation([0.0, 0.0, 60.0].into());
        objs[1].world_center = [0.0, 0.0, 60.0];
    });
    let frame = Frame {
        number: 1,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    assert!(renderer.draw(&mut dev, PbrShaders::web(&lib), &frame).unwrap());
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let trn = snap.passes.iter().find(|p| p.name == "Transparent").unwrap();
    let os = snap.passes.iter().find(|p| p.name == "OpaqueSnapshot").unwrap();
    assert!(trn.is_culled);
    assert!(os.is_culled);
    assert_eq!(renderer.last_compiled_renderer_list_count(), 1);
}

fn shadow_test_pass() -> PbrPass {
    use crate::fileloader::cooked::{LightData, LightKind};
    use crate::render::pbr::PbrLight;

    let mut pass = make_test_pass(1, 601, false, false);
    mutate_objects(&mut pass, |objs| objs[0].cast_shadow = true);

    let mask_uid = AssetUid::deterministic("falx.test", "/mat/leaf_mask");
    let mut mask_mat = ResolvedMaterialV2::default_standard_lit();
    mask_mat.render_state.blend = MaterialBlendMode::Mask;
    let mask_h = pass.assets.upsert_material(mask_uid, Arc::new(mask_mat));
    let mut mask_obj = pass.objects[0].clone();
    mask_obj.object_key = 2;
    mask_obj.model = Mat4::from_translation([0.3, 0.0, 0.2].into());
    mask_obj.world_center = [0.3, 0.0, 0.2];
    mask_obj.materials = vec![Some(mask_h)];
    mutate_objects(&mut pass, |objs| objs.push(mask_obj));

    pass.lights.push(PbrLight {
        model: Mat4::from_rotation_x(-0.8),
        data: LightData {
            kind: LightKind::Directional,
            color: [1.0, 1.0, 1.0],
            intensity: 3.0,
            range: 50.0,
            inner_cone: 0.4,
            outer_cone: 0.6,
            cast_shadow: true,
            shadow_bias: 0.002,
            source_radius: 0.0,
            rect_size: [1.0, 1.0],
            baked_diffuse: 0.0,
            flicker: 0.0,
        },
    });
    pass.lights.push(PbrLight {
        model: Mat4::from_translation([0.0, 2.5, 0.0].into()),
        data: LightData {
            kind: LightKind::Point,
            color: [1.0, 0.8, 0.6],
            intensity: 5.0,
            range: 12.0,
            inner_cone: 0.4,
            outer_cone: 0.6,
            cast_shadow: true,
            shadow_bias: 0.002,
            source_radius: 0.0,
            rect_size: [1.0, 1.0],
            baked_diffuse: 0.0,
            flicker: 0.0,
        },
    });

    pass
}

#[test]
fn pending_shadow_retries_in_the_same_atlas_then_reuses_it() {
    let lib = test_shader_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let mut pass = shadow_test_pass();
    pass.target.kind = TargetKind::Present;
    let view = pass.view_key;
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    let mut texture = None;
    for (pending, expect_shadow) in [(true, false), (false, true), (false, false)] {
        frame.number += 1;
        dev.hold_pipeline.set(pending.then_some("shadow"));
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        assert_eq!(renderer.last_frame_prewarmed(), !pending);
        let cmds = dev.last_submission_commands();
        let shadow_drawn = find_pass_commands(&cmds, "ShadowMap")
            .iter()
            .any(|c| matches!(c, gpu::RenderCommand::DrawIndexed(..)));
        assert_eq!(shadow_drawn, expect_shadow);
        let key = renderer.atlases[&view].persistent.texture.resource_key();
        assert_eq!(*texture.get_or_insert(key), key);
        dev.validate_last_submission_bind_groups().unwrap();
    }
}

#[test]
fn shadow_map_with_opaque_and_mask_across_multiple_tiles_passes_strict_webgpu_validation() {
    let lib = test_shader_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let pass = shadow_test_pass();
    renderer
        .draw(
            &mut dev,
            PbrShaders::web(&lib),
            &Frame {
                number: 1,
                pbr_passes: vec![pass],
                ui_passes: Vec::new(),
            },
        )
        .unwrap();
    dev.validate_last_submission_bind_groups()
        .expect("multi-tile ShadowMap with opaque + mask casters must satisfy strict WebGPU rules");
}

#[test]
fn static_scene_uploads_zero_object_and_material_heap_and_dirty_object_uploads_192_bytes() {
    let lib = storage_shader_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let mut pass = make_test_pass(1, 702, false, false);
    for i in 1..3u64 {
        let mut o = pass.objects[0].clone();
        o.object_key = i + 1;
        o.model = Mat4::from_translation([i as f32 * 0.4, 0.0, 0.0].into());
        o.world_center = [i as f32 * 0.4, 0.0, 0.0];
        mutate_objects(&mut pass, |objs| objs.push(o));
    }

    renderer
        .draw(
            &mut dev,
            PbrShaders::web(&lib),
            &Frame {
                number: 1,
                pbr_passes: vec![pass.clone()],
                ui_passes: Vec::new(),
            },
        )
        .unwrap();
    dev.validate_last_submission_bind_groups().unwrap();

    dev.clear_buffer_uploads();
    renderer
        .draw(
            &mut dev,
            PbrShaders::web(&lib),
            &Frame {
                number: 2,
                pbr_passes: vec![pass.clone()],
                ui_passes: Vec::new(),
            },
        )
        .unwrap();
    {
        let uploads_f2 = dev.buffer_uploads.borrow();
        assert_eq!(
            uploads_f2
                .iter()
                .filter(|(label, _, _)| label == "FalxSceneObjectStorage")
                .count(),
            0
        );
        assert_eq!(
            uploads_f2
                .iter()
                .filter(|(label, _, _)| label == "FalxMaterialHeap")
                .count(),
            0
        );
    }

    dev.clear_buffer_uploads();
    mutate_objects(&mut pass, |objs| {
        objs[1].model = Mat4::from_translation([0.9, 0.2, 0.0].into());
        objs[1].world_center = [0.9, 0.2, 0.0];
    });
    renderer
        .draw(
            &mut dev,
            PbrShaders::web(&lib),
            &Frame {
                number: 3,
                pbr_passes: vec![pass],
                ui_passes: Vec::new(),
            },
        )
        .unwrap();
    let uploads_f3 = dev.buffer_uploads.borrow();
    let obj_uploads_f3: Vec<_> = uploads_f3
        .iter()
        .filter(|(label, _, _)| label == "FalxSceneObjectStorage")
        .collect();
    assert_eq!(obj_uploads_f3.len(), 1);
    assert_eq!(
        obj_uploads_f3[0].2,
        crate::render::scene_draw::OBJECT_UNIFORM_BYTES
    );
    assert_eq!(crate::render::scene_draw::OBJECT_UNIFORM_BYTES, 192);
}

#[test]
fn three_distinct_untextured_pbr_materials_batch_into_single_pso_and_single_bind_groups() {
    let lib = storage_shader_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_immediate_mode(true);
    let mut pass = make_test_pass(1, 703, false, false);
    let template = pass.objects[0].clone();
    let mut objs = Vec::new();
    for i in 0..3u32 {
        let uid = AssetUid::deterministic("falx.test", &format!("/mat/untextured_{i}"));
        let mut m = ResolvedMaterialV2::default_standard_lit();
        m.params.insert(
            "base_color".into(),
            ParamValue::Vec4([0.2 * (i + 1) as f32, 0.4, 0.8, 1.0]),
        );
        m.params
            .insert("roughness".into(), ParamValue::F32(0.25 * (i + 1) as f32));
        let h = pass.assets.upsert_material(uid, Arc::new(m));
        let mut o = template.clone();
        o.object_key = 100 + i as u64;
        o.model = Mat4::from_translation([i as f32 * 0.2, 0.0, 0.0].into());
        o.world_center = [i as f32 * 0.2, 0.0, 0.0];
        o.materials = vec![Some(h)];
        objs.push(o);
    }
    pass.objects = Arc::from(objs);

    renderer
        .draw(
            &mut dev,
            PbrShaders::web(&lib),
            &Frame {
                number: 1,
                pbr_passes: vec![pass],
                ui_passes: Vec::new(),
            },
        )
        .unwrap();
    dev.validate_last_submission_bind_groups().unwrap();

    let cmds = dev.last_submission_commands();
    let fwd_cmds = find_pass_commands(&cmds, "ForwardOpaque");
    assert_eq!(
        fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Pipeline(_)))
            .count(),
        1
    );
    assert_eq!(
        fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(0, _, _)))
            .count(),
        1
    );
    assert_eq!(
        fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(1, _, _)))
            .count(),
        1
    );
    assert_eq!(
        fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::Binding(2, _, offsets) if offsets.is_empty()))
            .count(),
        1
    );
    assert_eq!(
        fwd_cmds
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::VertexBuffer(1, _, _)))
            .count(),
        1
    );
}

#[test]
fn extra_pass_schedules_and_draws_only_materials_declaring_extra_pass() {
    let mut lib = test_shader_library();
    let ro_storage = BindingKind::Storage { read_only: true };
    let outline_shader_uid = AssetUid::deterministic("falx.test", "/shaders/toon_outline");
    let mut caps = ShaderCapabilities {
        shading_model: ShadingModelId::CustomForward,
        ..Default::default()
    };
    caps.recompute_fallback_gates(false);
    let extra_desc = ExtraPassDesc {
        name: "outline".into(),
        role: "extra_outline".into(),
        render_state: MaterialRenderState {
            cull: MaterialCullMode::Front,
            depth_write: false,
            ..Default::default()
        },
    };
    lib.shaders.push(ShaderEntry {
        uid: outline_shader_uid,
        path: "assets/shaders/toon_outline.shader.toml".into(),
        name: "ToonOutline".into(),
        shading_model: ShadingModelId::CustomForward,
        layout: default_lit_layout(),
        extra_passes: vec![extra_desc.clone()],
        variants: vec![
            CompiledVariant {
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
                        kind: ro_storage,
                        stages: vec![Stage::Fragment],
                        fields: Vec::new(),
                        minimum_size: None,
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
                capabilities: caps.clone(),
                default_render_state: MaterialRenderState::default(),
            },
            CompiledVariant {
                pass: "outline".into(),
                role: "extra_outline".into(),
                variant_key_hash: compute_variant_key_hash("outline", &BTreeMap::new(), None),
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
                        kind: ro_storage,
                        stages: vec![Stage::Vertex, Stage::Fragment],
                        fields: Vec::new(),
                        minimum_size: None,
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
                capabilities: caps,
                default_render_state: extra_desc.render_state,
            },
        ],
        ..Default::default()
    });

    let mut pass = make_test_pass(1, 709, false, false);
    let mut toon_mat = ResolvedMaterialV2::default_standard_lit();
    toon_mat.shader_uid = outline_shader_uid;
    let toon_h = pass.assets.upsert_material(
        AssetUid::deterministic("falx.test", "/mat/toon"),
        Arc::new(toon_mat),
    );
    let mut toon_obj = pass.objects[0].clone();
    toon_obj.object_key = 55;
    toon_obj.materials = vec![Some(toon_h)];
    mutate_objects(&mut pass, |objs| objs.push(toon_obj));

    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    renderer.set_immediate_mode(true);
    assert!(
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: 1,
                    pbr_passes: vec![pass],
                    ui_passes: Vec::new(),
                },
            )
            .unwrap()
    );
    dev.validate_last_submission_bind_groups().unwrap();
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    assert!(
        snap.passes
            .iter()
            .any(|p| p.name == "ForwardExtraPass_0" && p.exec_order.is_some()),
        "@extra_pass must execute as ForwardExtraPass_0"
    );
    let cmds = dev.last_submission_commands();
    let extra_cmds = find_pass_commands(&cmds, "ForwardExtraPass_0");
    let extra_draws = extra_cmds
        .iter()
        .filter(|c| matches!(c, gpu::RenderCommand::DrawIndexed(_, _, _)))
        .count();
    assert_eq!(extra_draws, 1, "only the toon object should draw in ForwardExtraPass_0");
}

#[test]
fn ui_overlay_runs_after_tonemap_when_present_and_adds_zero_passes_when_empty() {
    use crate::ui::{UiDrawList, UiPass, UiQuadCmd};
    let mut dev = FakeDevice::default_wgpu_like();
    let mut lib = test_shader_library();
    let mk_b = |group: u32, binding: u32, name: &str, kind: BindingKind| Binding {
        group,
        binding,
        name: name.into(),
        kind,
        stages: vec![Stage::Vertex, Stage::Fragment],
        fields: Vec::new(),
        minimum_size: None,
    };
    let mut ui_variants = Vec::new();
    for srgb in [false, true] {
        let vals = BTreeMap::from([("OUTPUT_SRGB".into(), VariantValue::Bool(srgb))]);
        ui_variants.push(CompiledVariant {
            pass: "ui".into(),
            role: "ui_2d".into(),
            variant_key_hash: compute_variant_key_hash(
                "ui",
                &vals,
                Some(&["OUTPUT_SRGB".into()]),
            ),
            values: vals,
            bindings: vec![
                mk_b(0, 0, "ui_batch", BindingKind::Uniform),
                mk_b(0, 1, "quads", BindingKind::Storage { read_only: true }),
                mk_b(0, 2, "ui_tex", BindingKind::Texture2D),
                mk_b(0, 3, "ui_sampler", BindingKind::Sampler),
            ],
            stages: vec![mk_stage_v2(Stage::Vertex), mk_stage_v2(Stage::Fragment)],
            capabilities: ShaderCapabilities::default(),
            default_render_state: MaterialRenderState::default(),
        });
    }
    lib.shaders.push(ShaderEntry {
        uid: AssetUid::deterministic("falx.engine", "/shaders/ui"),
        path: "engine/ui.shader.toml".into(),
        name: "Ui2D".into(),
        variants: ui_variants,
        ..Default::default()
    });

    let mut renderer = PbrRenderer::with_pipeline(PipelineKind::MainPbr);
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let pass = make_test_pass(1, 500, false, false);
    let assets = pass.assets.clone();
    for n in 1..=2 {
        renderer
            .draw(
                &mut dev,
                PbrShaders::web(&lib),
                &Frame {
                    number: n,
                    pbr_passes: vec![pass.clone()],
                    ui_passes: Vec::new(),
                },
            )
            .unwrap();
    }
    let base_passes = renderer.last_pass_count();
    let draw_list = Arc::new(UiDrawList {
        viewport_size: [640.0, 480.0],
        dpi_scale: 1.0,
        quads: vec![
            UiQuadCmd::solid([10.0, 10.0, 100.0, 40.0], [0.2, 0.4, 0.8, 1.0], None),
            UiQuadCmd::solid(
                [20.0, 60.0, 80.0, 20.0],
                [0.9, 0.2, 0.2, 1.0],
                Some([0.0, 0.0, 200.0, 100.0]),
            ),
        ],
        atlas_id: 1,
        atlas_generation: 1,
        atlas_uploads: Vec::new(),
        atlas_full_pages: Vec::new(),
    });
    renderer
        .draw(
            &mut dev,
            PbrShaders::web(&lib),
            &Frame {
                number: 3,
                pbr_passes: vec![pass],
                ui_passes: vec![UiPass {
                    target: TargetId(1),
                    draw_list,
                    assets,
                }],
            },
        )
        .unwrap();
    dev.validate_last_submission_bind_groups().unwrap();
    assert_eq!(renderer.last_pass_count(), base_passes + 1);
}
