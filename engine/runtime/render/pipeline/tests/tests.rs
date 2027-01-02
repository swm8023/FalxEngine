mod csm;
mod extensions;
mod offscreen_output;
mod optics;
mod post_stack;
mod shader_library;
mod skinning;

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
    let fwd_scope = vec![
        "USE_ALPHA_MASK".to_owned(),
        "USE_PLANAR_CLIP".to_owned(),
        "USE_TRANSMISSION".to_owned(),
    ];
    let mask_scope = vec!["USE_ALPHA_MASK".to_owned()];
    let lit_transmission_caps = crate::fileloader::shader_v2::TransmissionCaps {
        enabled: true,
        amount_param: Some("transmission".into()),
        metallic_param: Some("metallic".into()),
        metallic_texture: Some("metallic_roughness_map".into()),
        ior_param: Some("ior".into()),
        thickness_param: Some(crate::fileloader::shader_v2::OpticalFieldRef {
            param: "optics_params".into(),
            component: Some(0),
        }),
        attenuation_distance_param: Some(crate::fileloader::shader_v2::OpticalFieldRef {
            param: "optics_params".into(),
            component: Some(1),
        }),
        lens_radius_param: Some(crate::fileloader::shader_v2::OpticalFieldRef {
            param: "optics_params".into(),
            component: Some(2),
        }),
        dispersion_param: Some(crate::fileloader::shader_v2::OpticalFieldRef {
            param: "optics_params".into(),
            component: Some(3),
        }),
    };
    for use_mask in [false, true] {
        let mut caps = ShaderCapabilities {
            shading_model: ShadingModelId::DefaultLit,
            has_alpha_clip: use_mask,
            ..Default::default()
        };
        caps.recompute_fallback_gates(false);
        for use_transmission in [false, true] {
            let mut fwd_caps = caps.clone();
            if use_transmission {
                fwd_caps.transmission = lit_transmission_caps.clone();
            }
            for planar_clip in [false, true] {
                let vals = BTreeMap::from([
                    ("USE_ALPHA_MASK".into(), VariantValue::Bool(use_mask)),
                    ("USE_PLANAR_CLIP".into(), VariantValue::Bool(planar_clip)),
                    (
                        "USE_TRANSMISSION".into(),
                        VariantValue::Bool(use_transmission),
                    ),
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
                    capabilities: fwd_caps.clone(),
                    default_render_state: MaterialRenderState::default(),
                });
            }
        }
        let mask_vals = BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(use_mask))]);
        lit_variants.push(CompiledVariant {
            pass: "shadow".into(),
            role: if use_mask {
                "shadow_mask"
            } else {
                "shadow_depth"
            }
            .into(),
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
            (
                "pre_depth",
                if use_mask {
                    "pre_depth_mask"
                } else {
                    "pre_depth_opaque"
                },
            ),
            (
                "velocity",
                if use_mask {
                    "velocity_mask"
                } else {
                    "velocity_opaque"
                },
            ),
            (
                "planar",
                if use_mask {
                    "pre_depth_planar_mask"
                } else {
                    "pre_depth_planar_opaque"
                },
            ),
        ] {
            lit_variants.push(CompiledVariant {
                pass: pass_name.into(),
                role: role.into(),
                variant_key_hash: compute_variant_key_hash(
                    pass_name,
                    &mask_vals,
                    Some(&mask_scope),
                ),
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
            ("USE_TRANSMISSION".into(), VariantValue::Bool(false)),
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
        domain: crate::fileloader::shader_v2::ShaderDomain::System,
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
    for role in [
        "post_ao",
        "post_denoise",
        "post_taa",
        "post_color",
        "post_final",
    ] {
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
        source: Default::default(),
        skin: None,
        skin_mode: Default::default(),
        morph: None,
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
            mat.keywords
                .insert("USE_TRANSMISSION".into(), VariantValue::Bool(true));
            mat.params
                .insert("transmission".into(), ParamValue::F32(0.9));
            mat.params.insert("ior".into(), ParamValue::F32(1.5));
            mat.params.insert("thickness".into(), ParamValue::F32(0.1));
            mat.params
                .insert("attenuation_distance".into(), ParamValue::F32(10.0));
        }
        mat.recompute_compile_key();
        let trans_mat_h = assets.upsert_material(trans_mat_uid, Arc::new(mat));
        objects.push(PbrDrawItem {
            source: Default::default(),
            skin: None,
            skin_mode: Default::default(),
            morph: None,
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
        source_scale: 1.,
        ranges: None,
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
        custom_post_passes: Vec::new(),
        baked_light_occlusion: Default::default(),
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
        axis: pass.objects[1].normal_to_world.z_axis.truncate(),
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
    let fwd = snap
        .passes
        .iter()
        .find(|p| p.name == "ForwardOpaque")
        .unwrap();
    let sky = snap.passes.iter().find(|p| p.name == "Skybox").unwrap();
    let trn = snap
        .passes
        .iter()
        .find(|p| p.name == "Transparent")
        .unwrap();
    assert_eq!(fwd.rp_group_id, sky.rp_group_id);
    assert_eq!(fwd.rp_group_id, trn.rp_group_id);
    let depth_res = snap
        .resources
        .iter()
        .find(|r| r.name == "SceneDepth")
        .unwrap();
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
    let fwd2 = snap2
        .passes
        .iter()
        .find(|p| p.name == "ForwardOpaque")
        .unwrap();
    let sky2 = snap2.passes.iter().find(|p| p.name == "Skybox").unwrap();
    let os2 = snap2
        .passes
        .iter()
        .find(|p| p.name == "OpaqueSnapshot")
        .unwrap();
    let trn2 = snap2
        .passes
        .iter()
        .find(|p| p.name == "Transparent")
        .unwrap();
    assert_eq!(fwd2.rp_group_id, sky2.rp_group_id);
    assert_ne!(fwd2.rp_group_id, os2.rp_group_id);
    assert_ne!(os2.rp_group_id, trn2.rp_group_id);
    let depth2 = snap2
        .resources
        .iter()
        .find(|r| r.name == "SceneDepth")
        .unwrap();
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
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame)
            .unwrap()
    );
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    assert!(!snap.passes.iter().any(|p| p.name == "OpaqueSnapshot"));
    assert!(!snap.passes.iter().any(|p| p.name.starts_with("post_")));
    let depth = snap
        .resources
        .iter()
        .find(|r| r.name == "SceneDepth")
        .unwrap();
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
        assert!(
            renderer
                .draw(&mut device, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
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
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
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
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame_imm)
            .unwrap()
    );
    assert_eq!(renderer.last_render_pass_group_count(), 6);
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
    assert!(
        renderer
            .draw(&mut dev, PbrShaders::web(&lib), &frame)
            .unwrap()
    );
    let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let trn = snap
        .passes
        .iter()
        .find(|p| p.name == "Transparent")
        .unwrap();
    let os = snap
        .passes
        .iter()
        .find(|p| p.name == "OpaqueSnapshot")
        .unwrap();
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
fn shadow_light_budget_is_stable_across_input_order_and_flicker() {
    use crate::render::features::MAX_PUNCTUAL_LIGHTS;
    let mut pass = shadow_test_pass();
    let local = pass.lights.pop().unwrap();
    let mut sun = pass.lights.pop().unwrap();
    for i in 0..MAX_PUNCTUAL_LIGHTS + 9 {
        let mut light = local;
        light.model = Mat4::from_translation([i as f32, 1., 0.].into());
        light.data.intensity = if i < 9 { 0.1 } else { 1. };
        light.data.flicker = 1.;
        pass.lights.push(light);
    }
    let ids = |pass: &PbrPass, time| {
        collect_lights(pass, time)
            .punctual
            .iter()
            .map(|l| l.pos_kind[0] as usize)
            .collect::<Vec<_>>()
    };
    let selected = ids(&pass, 0.);
    assert_eq!(selected.len(), MAX_PUNCTUAL_LIGHTS);
    assert!(selected.iter().all(|i| *i >= 9));
    pass.lights.reverse();
    assert_eq!(selected, ids(&pass, 0.));
    pass.lights.rotate_left(13);
    assert_eq!(selected, ids(&pass, 2.5));

    // Force a tie across the cutoff. The only shadow caster must win even
    // when the other 40 lights have the same peak and the order changes.
    for light in &mut pass.lights {
        light.data.intensity = 1.;
        light.data.cast_shadow = light.model.w_axis.x == (MAX_PUNCTUAL_LIGHTS + 8) as f32;
    }
    pass.lights.push(sun);
    sun.data.intensity = 10.;
    sun.data.cast_shadow = false;
    pass.lights.push(sun);
    let tied = ids(&pass, 0.);
    assert_eq!(tied[0], MAX_PUNCTUAL_LIGHTS + 8);
    for _ in 0..2 {
        let lights = collect_lights(&pass, 0.);
        assert_eq!(lights.sun_color.to_array(), [10.; 3]);
        assert!(!lights.shadow_enabled);
        assert_eq!(tied, ids(&pass, 0.));
        pass.lights.reverse();
    }
}

#[test]
fn shadow_empty_atlas_is_one_texel_and_rebuilds_when_lights_return() {
    let lib = shadow_clear_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut frame = Frame {
        pbr_passes: vec![shadow_test_pass()],
        ..Default::default()
    };
    let mut previous = None;
    for (sun, point, size, redraw) in [
        (false, false, [1, 1], true),
        (false, false, [1, 1], false),
        (false, true, [256, 426], true),
        (false, true, [256, 426], false),
        (false, false, [1, 1], true),
        (true, false, [256, 256], true),
        (true, true, [256, 426], true),
        (false, false, [1, 1], true),
    ] {
        let pass = &mut frame.pbr_passes[0];
        frame.number += 1;
        pass.lights[0].data.cast_shadow = sun;
        pass.lights[1].data.cast_shadow = point;
        pass.shadow_map_size = if frame.number == 1 { 4096 } else { 256 };
        let view = pass.view_key;
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        dev.validate_last_submission_bind_groups().unwrap();
        let atlas = &renderer.atlases[&view];
        assert_eq!(atlas.size(), size);
        assert_eq!(atlas.had_draws, sun || point);
        let key = atlas.persistent.texture.resource_key();
        assert_eq!(previous.replace(key) != Some(key), redraw);
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let texture = snap
            .resources
            .iter()
            .find(|r| r.name == "ShadowAtlas")
            .unwrap();
        assert_eq!([texture.width, texture.height], size);
        assert_eq!(
            snap.passes
                .iter()
                .any(|p| p.name == "ShadowMap" && !p.is_culled),
            redraw
        );
    }
}

#[test]
fn spot_shadow_motion_and_cache_are_visible_in_the_render_graph() {
    use crate::fileloader::cooked::LightKind;

    let lib = test_shader_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut pass = shadow_test_pass();
    let mut spot = pass.lights[1];
    spot.data.kind = LightKind::Spot;
    spot.data.source_radius = 0.05;
    spot.model = Mat4::from_translation([0., 0., 3.].into());
    pass.lights.push(spot);
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    let mut texture = None;
    for (step, redraw) in [true, false, false, true, false, true, true]
        .into_iter()
        .enumerate()
    {
        frame.number += 1;
        let pass = &mut frame.pbr_passes[0];
        match step {
            2 => {
                pass.lights[2].data.intensity *= 0.5;
                pass.lights[2].data.shadow_bias *= 2.;
            }
            3 => pass.lights[2].model *= Mat4::from_rotation_y(0.1),
            5 => pass.lights[2].data.outer_cone = 0.5,
            6 => mutate_objects(pass, |objs| {
                objs[0].model = Mat4::from_translation([0.1, 0., 0.].into());
                objs[0].world_center[0] = 0.1;
            }),
            _ => {}
        }
        let view = pass.view_key;
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        dev.validate_last_submission_bind_groups().unwrap();
        let key = renderer.atlases[&view].persistent.texture.resource_key();
        assert_eq!(*texture.get_or_insert(key), key);
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let atlas = snap
            .resources
            .iter()
            .find(|r| r.name == "ShadowAtlas")
            .unwrap();
        // Six point faces + one cone fit in two rows instead of three.
        assert_eq!([atlas.width, atlas.height], [256, 384]);
        let shadow = snap
            .passes
            .iter()
            .find(|p| p.name == "ShadowMap" && !p.is_culled);
        assert_eq!(shadow.is_some(), redraw, "step {step}");
        let cmds = dev.last_submission_commands();
        let draws = find_pass_commands(&cmds, "ShadowMap");
        if let Some(p) = shadow {
            assert!(snap.accesses.iter().any(|a| {
                a.pass_id == p.id && a.resource_id == atlas.id && a.is_attachment && a.load_op == 2
            }));
            // Older libraries lack shadow_clear, so they retain the full redraw path.
            let viewports: Vec<_> = draws
                .iter()
                .filter_map(|c| match c {
                    gpu::RenderCommand::Viewport(rect) => Some(*rect),
                    _ => None,
                })
                .collect();
            assert_eq!(
                viewports,
                [[0, 0, 256, 256], [192, 256, 64, 64], [128, 320, 64, 64]]
            );
            let count = draws
                .iter()
                .filter(|c| matches!(c, gpu::RenderCommand::DrawIndexed(..)))
                .count();
            assert_eq!(count, 6, "one opaque and one masked draw per nonempty page");
        } else {
            assert!(draws.is_empty());
        }
    }
}

fn shadow_clear_library() -> ShaderLibraryV2 {
    let mut lib = test_shader_library();
    let shadow = lib
        .shaders
        .iter_mut()
        .find(|s| s.path == "engine/shadow.shader.toml")
        .unwrap();
    shadow.variants.push(CompiledVariant {
        pass: "shadow_clear".into(),
        role: "shadow_clear".into(),
        variant_key_hash: compute_variant_key_hash("shadow_clear", &BTreeMap::new(), None),
        values: BTreeMap::new(),
        bindings: vec![],
        stages: vec![mk_stage_v2(Stage::Vertex)],
        capabilities: ShaderCapabilities::default(),
        default_render_state: MaterialRenderState::default(),
    });
    lib
}

#[test]
fn moving_spot_shadow_loads_clean_pages_and_clears_even_an_empty_page() {
    use crate::fileloader::cooked::LightKind;
    use gpu::RenderCommand as Cmd;

    let lib = shadow_clear_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut pass = shadow_test_pass();
    let mut spot = pass.lights[1];
    spot.data.kind = LightKind::Spot;
    spot.model = Mat4::from_translation([0., 0., 3.].into());
    pass.lights.push(spot);
    let view = pass.view_key;
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    // (LoadOp in RG snapshot, indexed draws). Two shadow casters per visible page.
    let expected = [
        (2, 6),
        (0, 0),
        (1, 2),
        (1, 0),
        (0, 0),
        (1, 2),
        (2, 6),
        (2, 6),
        (2, 0),
        (0, 0),
        (2, 6),
        (2, 6),
        (2, 6),
    ];
    let mut texture = None;
    for (step, (load, count)) in expected.into_iter().enumerate() {
        frame.number += 1;
        let pass = &mut frame.pbr_passes[0];
        match step {
            2 => pass.lights[2].model *= Mat4::from_rotation_y(0.1),
            3 => pass.lights[2].model = spot.model * Mat4::from_rotation_y(std::f32::consts::PI),
            5 => pass.lights[2].model = spot.model,
            6 => renderer.atlases.get_mut(&view).unwrap().needs_redraw = true,
            7 => mutate_objects(pass, |objs| {
                let mut added = objs[0].clone();
                added.object_key = 3;
                added.world_center = [100., 0., 0.];
                added.model = Mat4::from_translation(added.world_center.into());
                objs.push(added);
            }),
            8 => pass.view_layers.shadow = 0,
            10 => pass.view_layers.shadow = u32::MAX,
            11 => pass.shadow_map_size = 512,
            12 => pass.lights[2].data.outer_cone = 1.3,
            _ => {}
        }
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        dev.validate_last_submission_bind_groups().unwrap();
        let key = renderer.atlases[&view].persistent.texture.resource_key();
        if step < 11 {
            assert_eq!(*texture.get_or_insert(key), key);
        }
        let snap = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let shadow = snap
            .passes
            .iter()
            .find(|p| p.name == "ShadowMap" && !p.is_culled);
        let attachment = shadow.and_then(|p| {
            snap.accesses.iter().find(|a| {
                a.pass_id == p.id
                    && a.is_attachment
                    && snap.resources[a.resource_id as usize].name == "ShadowAtlas"
            })
        });
        assert_eq!(attachment.map_or(0, |a| a.load_op), load, "step {step}");
        if let Some(a) = attachment {
            assert_eq!(a.store_op, 1);
        }
        let cmds = dev.last_submission_commands();
        let mut clears = 0;
        let mut indexed = 0;
        let mut rect = [0; 4];
        let mut scissor = [0; 4];
        let mut depth = None;
        for command in find_pass_commands(&cmds, "ShadowMap") {
            match command {
                Cmd::Viewport(v) => rect = *v,
                Cmd::Scissor(v) => scissor = *v,
                Cmd::Pipeline(p) => depth = dev.pipeline_targets_and_depth(p).unwrap().1,
                Cmd::Draw(v, instances) => {
                    assert_eq!(load, 1);
                    assert_eq!(v, &(0..3));
                    assert_eq!(instances, &(0..1));
                    assert_eq!(rect, [128, 320, 64, 64]);
                    assert_eq!(scissor, rect);
                    let state = depth.unwrap();
                    assert!(state.write);
                    assert_eq!(state.compare, gfx::DepthCompare::Always);
                    assert_eq!(state.bias, gfx::DepthBias::ZERO);
                    clears += 1;
                }
                Cmd::DrawIndexed(..) => {
                    if load == 1 {
                        assert_eq!(clears, 1);
                        assert_eq!(rect, [128, 320, 64, 64]);
                        assert_eq!(scissor, rect);
                    }
                    indexed += 1;
                }
                _ => {}
            }
        }
        assert_eq!(clears, usize::from(load == 1), "step {step}");
        assert_eq!(indexed, count, "step {step}");
    }
}

#[test]
fn shadow_updates_track_two_headlights_between_light_set_changes() {
    use crate::fileloader::cooked::LightKind;
    use gpu::RenderCommand as Cmd;

    let lib = shadow_clear_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let mut pass = shadow_test_pass();
    for x in [-0.25, 0.25] {
        let mut spot = pass.lights[1];
        spot.data.kind = LightKind::Spot;
        spot.model = Mat4::from_translation([x, 0., 3.].into());
        spot.data.cast_shadow = false;
        pass.lights.push(spot);
    }
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    // Count explicit clears and indexed caster draws, including empty cube faces.
    for (step, expected) in [
        (0, 4), // sun + point
        (0, 8), // switch on, new packing
        (2, 4), // both cones move
        (1, 0), // one cone leaves the scene
        (1, 2), // only the other cone moves
        (0, 4), // switch off, restore original packing
        (0, 0), // radiance only
        (1, 2), // sun only
        (6, 2), // point only
        (0, 4), // all projections change
    ]
    .into_iter()
    .enumerate()
    {
        frame.number += 1;
        let pass = &mut frame.pbr_passes[0];
        match step {
            1 | 5 => {
                for spot in &mut pass.lights[2..] {
                    spot.data.cast_shadow = step == 1;
                }
            }
            2 => {
                for spot in &mut pass.lights[2..] {
                    spot.model *= Mat4::from_rotation_y(0.05);
                }
            }
            3 => pass.lights[2].model *= Mat4::from_rotation_y(std::f32::consts::PI),
            4 => pass.lights[3].model *= Mat4::from_rotation_y(0.05),
            6 => pass.lights[1].data.intensity *= 0.5,
            _ => {}
        }
        if step == 7 || step == 9 {
            pass.lights[0].model *= Mat4::from_rotation_x(0.05);
        }
        if step == 8 || step == 9 {
            pass.lights[1].model.w_axis.y += 0.1;
        }
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        dev.validate_last_submission_bind_groups().unwrap();
        let cmds = dev.last_submission_commands();
        let draws = find_pass_commands(&cmds, "ShadowMap");
        let clears = draws.iter().filter(|c| matches!(c, Cmd::Draw(..))).count();
        let indexed = draws
            .iter()
            .filter(|c| matches!(c, Cmd::DrawIndexed(..)))
            .count();
        assert_eq!((clears, indexed), expected, "step {step}");
    }
}

#[test]
fn shadow_tail_toggle_preserves_clean_depth_and_erases_reused_tiles() {
    use crate::fileloader::cooked::LightKind;
    use gpu::RenderCommand as Cmd;

    let lib = shadow_clear_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let mut pass = shadow_test_pass();
    pass.shadow_map_size = 4096;
    pass.lights.remove(0);
    pass.lights[0].model = Mat4::IDENTITY;
    // The first cube sees the caster. Four more cubes and eight cones
    // occupy the rest of the stable prefix, far outside the caster's range.
    let mut far = pass.lights[0];
    far.model = Mat4::from_translation([100., 0., 0.].into());
    pass.lights.extend([far; 4]);
    far.data.kind = LightKind::Spot;
    pass.lights.extend([far; 8]);
    let mut near = far;
    near.model = Mat4::from_translation([3., 0., 3.].into());
    let mut empty = far;
    empty.model = Mat4::from_translation([150., 0., 0.].into());
    let base = pass.lights.clone();
    let view = pass.view_key;
    let mut frame = Frame {
        pbr_passes: vec![pass],
        ..Default::default()
    };
    let x = [0, 4096, 585, 585];
    let z = [2925, 4096, 585, 585];
    let a = [1755, 7021, 585, 585];
    let b = [2340, 7021, 585, 585];
    let mut texture = None;
    for (step, (clears, draws)) in [
        (vec![], 1),           // initial +X
        (vec![a, b], 2),       // insert before and between stable groups
        (vec![], 0),           // remove, no pass
        (vec![a, b], 0),       // append empty cones over old silhouettes
        (vec![x, z], 1),       // remove while moving +X to -Z
        (vec![x, z, a, b], 3), // move back and insert occupied cones
        (vec![], 0),           // remove, no pass
        (vec![], 3),           // forced retry on append, full redraw
    ]
    .into_iter()
    .enumerate()
    {
        frame.number += 1;
        let pass = &mut frame.pbr_passes[0];
        pass.lights.clone_from(&base);
        match step {
            1 | 5 => {
                pass.lights.insert(0, near);
                pass.lights.insert(7, near);
            }
            3 => pass.lights.extend([empty; 2]),
            6 => pass.lights.reverse(),
            7 => pass.lights.extend([near; 2]),
            _ => {}
        }
        mutate_objects(pass, |objects| {
            objects.truncate(1);
            let center = if step == 4 {
                [0., 0., -3.]
            } else {
                [3., 0., 0.]
            };
            objects[0].model = Mat4::from_translation(center.into());
            objects[0].world_center = center;
        });
        if step == 7 {
            renderer.atlases.get_mut(&view).unwrap().needs_redraw = true;
        }
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        dev.validate_last_submission_bind_groups().unwrap();
        let atlas = &renderer.atlases[&view];
        let key = atlas.persistent.texture.resource_key();
        assert_eq!(*texture.get_or_insert(key), key);
        assert!(atlas.had_draws && !atlas.needs_redraw);
        let cmds = dev.last_submission_commands();
        let scheduled = cmds.iter().any(
            |cmd| matches!(cmd, gpu::Command::Render { label, .. } if label.contains("ShadowMap")),
        );
        assert_eq!(scheduled, !matches!(step, 2 | 6), "step {step}");
        let shadow = find_pass_commands(&cmds, "ShadowMap");
        let mut scissor = [0; 4];
        let mut cleared = Vec::new();
        let mut indexed = 0;
        for cmd in shadow {
            match cmd {
                Cmd::Scissor(rect) => scissor = *rect,
                Cmd::Draw(..) => cleared.push(scissor),
                Cmd::DrawIndexed(..) => indexed += 1,
                _ => {}
            }
        }
        cleared.sort_unstable_by_key(|r| (r[1], r[0]));
        assert_eq!((cleared, indexed), (clears, draws), "step {step}");
    }
}

#[test]
fn rigid_shadow_motion_erases_old_faces_and_retries_failed_and_incomplete_frames() {
    use crate::render::features::RenderFeature;
    use crate::render::graph::{AttachmentAccess, RenderGraph};
    use gpu::RenderCommand as Cmd;

    // Abort graph execution after recording shadows, before queue submission.
    struct AbortFrame;
    impl RenderFeature for AbortFrame {
        fn name(&self) -> &'static str {
            "AbortAfterShadow"
        }

        fn add_passes(
            &self,
            graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
            _: &mut ViewBuildContext<'_>,
        ) -> Result<()> {
            let output = graph.blackboard().require::<SceneTextures>()?.output;
            let mut pass = graph.add_raster_pass(self.name());
            pass.use_color_target(0, output, AttachmentAccess::ReadModifyWrite);
            pass.execute(|_| Err(Error("abort shadow frame".into())));
            Ok(())
        }
    }

    let lib = shadow_clear_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let mut pass = shadow_test_pass();
    pass.target.kind = TargetKind::Present;
    pass.lights.remove(0);
    pass.lights[0].model = Mat4::IDENTITY;
    let view = pass.view_key;
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    let x = [0, 256, 85, 85];
    let z = [170, 341, 85, 85];
    let mut texture = None;
    for (step, (position, resets, count)) in [
        ([3., 0., 0.], vec![], 2),      // static +Y and moving +X
        ([0., 0., -3.], vec![], 0),     // aborted
        ([0., 0., -3.], vec![x, z], 1), // old +X empty, new -Z visible
        ([0., 0., -3.], vec![], 0),
        ([0., 0., -30.], vec![z], 0), // erase the last silhouette
        ([0., 0., -31.], vec![], 0),  // movement outside every face
        ([3., 0., 0.], vec![x], 0),   // caster pipeline pending
        ([3., 0., 0.], vec![], 2),    // retry with a full redraw
        ([3., 0., 0.], vec![], 0),
    ]
    .into_iter()
    .enumerate()
    {
        frame.number += 1;
        mutate_objects(&mut frame.pbr_passes[0], |objs| {
            for (obj, center) in objs.iter_mut().zip([position, [0., 3., 0.]]) {
                obj.model = Mat4::from_translation(center.into());
                obj.world_center = center;
            }
        });
        if step == 1 {
            let kind = PipelineKind::MainPbr;
            renderer
                .extensions
                .insert(kind, FeaturePoint::AfterOutput, AbortFrame)
                .unwrap();
            let err = renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap_err();
            assert!(err.to_string().contains("abort shadow frame"));
            assert!(renderer.extensions.remove(kind, "AbortAfterShadow"));
            continue;
        }
        if step == 6 {
            renderer.pipeline_cache.clear();
        }
        dev.hold_pipeline.set((step == 6).then_some("shadow"));
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        dev.validate_last_submission_bind_groups().unwrap();
        let atlas = &renderer.atlases[&view];
        let key = atlas.persistent.texture.resource_key();
        assert_eq!(*texture.get_or_insert(key), key);
        assert_eq!(atlas.needs_redraw, step == 6, "step {step}");
        let cmds = dev.last_submission_commands();
        let mut scissor = [0; 4];
        let mut cleared = Vec::new();
        let mut indexed = 0;
        for cmd in find_pass_commands(&cmds, "ShadowMap") {
            match cmd {
                Cmd::Scissor(rect) => scissor = *rect,
                Cmd::Draw(..) => cleared.push(scissor),
                Cmd::DrawIndexed(..) => indexed += 1,
                _ => {}
            }
        }
        assert_eq!((cleared, indexed), (resets, count), "step {step}");
    }
}

#[test]
fn pending_shadow_clear_falls_back_without_blocking_rendering() {
    use gpu::RenderCommand as Cmd;

    let lib = shadow_clear_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let mut pass = shadow_test_pass();
    pass.target.kind = TargetKind::Present;
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    // Moving the point light leaves the sun clean. Its six faces can use
    // local clears as soon as the asynchronous optional pipeline is ready.
    for (step, expected) in [(4, 0), (4, 0), (2, 6), (0, 0)].into_iter().enumerate() {
        frame.number += 1;
        dev.hold_pipeline.set((step < 2).then_some("shadow_clear"));
        if step == 1 || step == 2 {
            frame.pbr_passes[0].lights[1].model.w_axis.y += 0.05;
        }
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        assert!(renderer.last_frame_prewarmed());
        dev.validate_last_submission_bind_groups().unwrap();
        let cmds = dev.last_submission_commands();
        let shadow = find_pass_commands(&cmds, "ShadowMap");
        let draws = shadow
            .iter()
            .filter(|c| matches!(c, Cmd::DrawIndexed(..)))
            .count();
        let clears = shadow.iter().filter(|c| matches!(c, Cmd::Draw(..))).count();
        assert_eq!((draws, clears), expected, "step {step}");
    }
}

#[test]
fn shadow_stamp_tracks_custom_globals_object_data_and_texture_revisions() {
    use crate::fileloader::cooked::{
        CookedPixelFormat, CookedTextureDimension, SamplerConfig, TextureAsset, TextureMip,
    };
    let pass = shadow_test_pass();
    let obj = &pass.objects[0];
    let globals = pack_user_globals(2., 1., 1., 42, &pass.global_params);
    let uid = AssetUid::deterministic("falx.test", "dynamic_caster");
    let tex = AssetUid::deterministic("falx.test", "dynamic_texture");
    let mut mat = ResolvedMaterialV2::default_standard_lit();
    mat.textures.insert("albedo_map".into(), Some(tex));
    let mask = ShaderCapabilities {
        has_alpha_clip: true,
        ..Default::default()
    };
    let opaque = ShaderCapabilities::default();
    let stamp = |mat: &ResolvedMaterialV2, caps: &ShaderCapabilities| {
        shadow::material_stamp(&pass, obj, (uid, 1, mat), caps, &globals)
    };
    assert_eq!(stamp(&mat, &opaque), None);
    let mut changed = obj.clone();
    changed.custom_data[1][3] = 9.;
    let next = pack_user_globals(3., 2., 1., 43, &pass.global_params);
    for shader in [builtin_uids::lit_shader(), builtin_uids::unlit_shader()] {
        mat.shader_uid = shader;
        mat.render_state.blend = MaterialBlendMode::Mask;
        let original = stamp(&mat, &mask);
        assert!(original.is_some());
        assert_eq!(original, stamp(&mat, &opaque));
        assert_eq!(
            original,
            shadow::material_stamp(&pass, &changed, (uid, 1, &mat), &mask, &next)
        );
    }
    mat.shader_uid = AssetUid::deterministic("falx.test", "custom_shadow");
    mat.render_state.blend = MaterialBlendMode::Opaque;
    for caps in [
        mask,
        ShaderCapabilities {
            has_wpo: true,
            ..Default::default()
        },
        ShaderCapabilities {
            has_pdo: true,
            ..Default::default()
        },
    ] {
        let original = stamp(&mat, &caps);
        assert!(original.is_some());
        for offset in [0, 4, 8, 12, 16, 32, 159] {
            let mut edited = globals;
            edited[offset] ^= 1;
            assert_ne!(
                original,
                shadow::material_stamp(&pass, obj, (uid, 1, &mat), &caps, &edited)
            );
        }
        assert_ne!(
            original,
            shadow::material_stamp(&pass, &changed, (uid, 1, &mat), &caps, &globals)
        );
        pass.assets.upsert_texture(
            tex,
            Arc::new(TextureAsset {
                dimension: CookedTextureDimension::D2,
                format: CookedPixelFormat::Rgba8UnormSrgb,
                width: 1,
                height: 1,
                layers: 1,
                mips: vec![TextureMip {
                    width: 1,
                    height: 1,
                    data: vec![255; 4],
                }],
                sampler: SamplerConfig::default(),
            }),
        );
        assert_ne!(original, stamp(&mat, &caps));
    }
}

#[test]
fn shadow_cull_flip_redraws_stationary_opaque_casters() {
    let lib = shadow_clear_library();
    let mut dev = FakeDevice::default_wgpu_like();
    let mut renderer = PbrRenderer::default();
    let pass = shadow_test_pass();
    let back = pass.objects[0].materials[0];
    let mut mat = ResolvedMaterialV2::default_standard_lit();
    mat.render_state.cull = MaterialCullMode::Front;
    mat.recompute_compile_key();
    let uid = AssetUid::deterministic("falx.test", "cull_front");
    let front = Some(pass.assets.upsert_material(uid, Arc::new(mat)));
    let mut frame = Frame {
        number: 0,
        pbr_passes: vec![pass],
        ui_passes: Vec::new(),
    };
    for (material, expected) in [(back, 4), (front, 4), (front, 0), (back, 4)] {
        frame.number += 1;
        mutate_objects(&mut frame.pbr_passes[0], |o| o[0].materials[0] = material);
        assert!(
            renderer
                .draw(&mut dev, PbrShaders::web(&lib), &frame)
                .unwrap()
        );
        dev.validate_last_submission_bind_groups().unwrap();
        let cmds = dev.last_submission_commands();
        let draws = find_pass_commands(&cmds, "ShadowMap")
            .iter()
            .filter(|c| matches!(c, gpu::RenderCommand::DrawIndexed(..)))
            .count();
        assert_eq!(draws, expected, "frame {}", frame.number);
    }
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
            .filter(
                |c| matches!(c, gpu::RenderCommand::Binding(2, _, offsets) if offsets.is_empty())
            )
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
    assert_eq!(
        extra_draws, 1,
        "only the toon object should draw in ForwardExtraPass_0"
    );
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
            variant_key_hash: compute_variant_key_hash("ui", &vals, Some(&["OUTPUT_SRGB".into()])),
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
