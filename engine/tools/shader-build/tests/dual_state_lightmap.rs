//! Run with `cargo test --release --locked -p falx-shader-build --features city-gpu --test dual_state_lightmap -- --ignored`.
#![cfg(all(windows, feature = "city-gpu"))]

use falx_runtime::{
    ecs::{EcsWorld, Tick},
    fileloader::{
        cooked::{
            CookedPixelFormat, CookedTextureDimension, IblAsset, IrradianceVolume, LightData,
            LightKind, Lightmap, TextureAsset, TextureMip,
        },
        material_v2::{MaterialBlendMode, ParamValue, ResolvedMaterialV2},
        shader::VariantValue,
        uid::{AssetUid, builtin_uids},
    },
    foundation::{
        CameraPose, TargetId, WorldId,
        math::{Mat3, Mat4, Vec3},
        tasks::block_on,
    },
    render::{
        BakedLightOcclusion, Frame, RenderScene, RenderTarget, TargetKind, extract_world_delta,
        features::planar::prepare_captures,
        graph::{RgCaptureMode, RgDebugSnapshot},
        pbr::{LightingPath, PbrDrawItem, PbrLight, PbrPass, PbrRenderer, PbrShaders},
    },
    rhi::{
        gfx::Format,
        gpu::{Device, TextureUsage},
    },
    scene::{
        AssetHandle, AssetStore, BakedLightOccluder, MeshRenderer, Parent, PlanarReflection, Pose,
        World, WorldTransform, assets::fallback_cube_mesh, components::MeshRendererSpec,
        hierarchy::propagate_transforms,
    },
    wgpu_backend::WgpuDevice,
};
use falx_shader_build::{
    BUILTIN_SYSTEM_SHADERS, ShaderCompileRequestV2, ShaderTarget, build_library_v2,
};
use std::sync::Arc;
#[path = "common/shader_workspace.rs"]
mod shader_workspace;

fn upload(assets: &AssetStore, name: &str, row: &[[u8; 4]]) -> AssetUid {
    let uid = AssetUid::deterministic("dual-lightmap", name);
    let width = row.len() as u32;
    // Minify vertically. Implicit mip selection would read the cyan mip.
    let height = 256;
    assets.upsert_texture(
        uid,
        Arc::new(TextureAsset {
            width,
            height,
            layers: 1,
            dimension: CookedTextureDimension::D2,
            format: CookedPixelFormat::Rgba8Unorm,
            sampler: Default::default(),
            mips: vec![
                TextureMip { width, height, data: row.repeat(height as usize).into_flattened() },
                TextureMip {
                    width: width / 2,
                    height: height / 2,
                    data: [0, 255, 255, 0].repeat((width / 2 * (height / 2)) as usize),
                },
            ],
        }),
    );
    uid
}

fn max_delta(a: &[u8], b: &[u8]) -> u8 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap()
}

fn environment(assets: &AssetStore, gain: f32) -> AssetHandle<IblAsset> {
    let tex = |rgba: [u8; 4], layers| TextureAsset {
        width: 1,
        height: 1,
        layers,
        dimension: if layers == 6 {
            CookedTextureDimension::Cube
        } else {
            CookedTextureDimension::D2
        },
        format: CookedPixelFormat::Rgba8Unorm,
        sampler: Default::default(),
        mips: vec![TextureMip {
            width: 1,
            height: 1,
            data: rgba.repeat(layers as usize),
        }],
    };
    // Deliberately keep the fallback sky and specular maps bright enough to
    // catch a change in probe confidence or lightmap horizon alpha.
    let mut grid = b"FLXIRR02".to_vec();
    for value in [-1., -1., -1., gain, 2., 2., 2., 0., 2., 2., 2., 0.] {
        grid.extend_from_slice(&value.to_le_bytes());
    }
    for color in [[0.8_f32, 0.3, 0.1, 2.], [0.2, 0.4, 0.7, 2.]] {
        grid.extend(
            color
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>()
                .repeat(8 * 6),
        );
    }
    assets.upsert_ibl(
        AssetUid::deterministic("baked-light-test", &format!("grid-{gain}")),
        Arc::new(IblAsset {
            skybox: tex([0, 0, 0, 255], 6),
            irradiance: tex([25, 150, 230, 255], 6),
            prefilter: tex([212, 200, 184, 255], 6),
            brdf_lut: tex([255, 0, 0, 255], 1),
            irradiance_volume: Some(IrradianceVolume::decode(&grid).unwrap()),
            local_reflections: None,
        }),
    )
}

#[test]
#[ignore = "requires a Windows Vulkan adapter and the built-in shader sources"]
fn dual_state_lightmap_matches_independent_single_pages() {
    run(ShaderTarget::Vulkan);
}

#[test]
#[ignore = "requires a Windows DX12 adapter, DXC and the built-in shader sources"]
fn dual_state_lightmap_and_baked_light_occlusion_dx12() {
    run(ShaderTarget::Dx12);
}

fn run(target: ShaderTarget) {
    let platform = match target {
        ShaderTarget::Dx12 => "dx12",
        ShaderTarget::Vulkan => "vulkan",
        ShaderTarget::Web => unreachable!(),
    };
    let root = shader_workspace::prepare(&format!("lightmaps-{target:?}"));
    let requests: Vec<_> = [
        "engine/surface/lit.shader.toml",
        "engine/surface/unlit.shader.toml",
    ]
    .into_iter()
    .chain(BUILTIN_SYSTEM_SHADERS.iter().copied())
    .map(|path| {
        let mut req = ShaderCompileRequestV2::default_only(path);
        req.platform = Some(platform.into());
        if path == "engine/surface/lit.shader.toml" {
            req.variant_sets.push(
                [("USE_ALPHA_MASK".into(), VariantValue::Bool(true))].into(),
            );
        }
        req
    })
    .collect();
    let library = build_library_v2(&root, &Default::default(), &requests, target, false).unwrap();
    // SAFETY: only trusted built-in shaders compiled together above.
    let shaders = unsafe { PbrShaders::embedded_native(&library) };
    let mut device = match target {
        // SAFETY: this offscreen test has no borrowed window or surface handles.
        ShaderTarget::Dx12 => block_on(unsafe { WgpuDevice::dx12(None) }).unwrap(),
        ShaderTarget::Vulkan => block_on(WgpuDevice::vulkan_headless()).unwrap(),
        ShaderTarget::Web => unreachable!(),
    };
    let depth_usage = TextureUsage::SAMPLED | TextureUsage::RENDER_ATTACHMENT;
    eprintln!(
        "{target:?} adapter: {}, sampled D24S8={}, D32F={}",
        device.adapter_name(),
        device.supports_texture(Format::Depth24PlusStencil8, depth_usage),
        device.supports_texture(Format::Depth32Float, depth_usage),
    );
    let mut renderer = PbrRenderer::default();
    let assets = AssetStore::default();
    // Exactly representable midpoint in the decoded domain: (175² + 25²) / 2 = 125².
    let a = [175, 25, 100, 190];
    let b = [25, 175, 100, 190];
    let packed = upload(&assets, "AB", &[a, a, b, b]);
    let black = upload(&assets, "black", &[[0, 0, 0, 190]; 4]);
    let odd = upload(&assets, "odd", &[a, a, b]);
    let singles = [
        upload(&assets, "A", &[a; 4]),
        upload(&assets, "mid", &[[125, 125, 100, 190]; 4]),
        upload(&assets, "B", &[b; 4]),
    ];
    let object = PbrDrawItem {
        source: Default::default(),
        skin: None,
        skin_mode: Default::default(),
        morph: None,
        object_key: 1,
        model: Mat4::IDENTITY,
        normal_to_world: Mat4::IDENTITY,
        mesh: assets.mesh_handle(builtin_uids::cube_mesh()),
        materials: vec![Some(assets.material_handle(builtin_uids::default_material()))],
        cast_shadow: false,
        receive_shadow: true,
        lightmap: None,
        reflection_plane: None,
        render_layer_mask: 1,
        world_center: [0.; 3],
        world_extent: [0.5; 3],
        bounds_valid: true,
        custom_data: [[0.; 4]; 2],
    };
    let pass = PbrPass {
        source_scale: 1.,
        ranges: None,
        view_layers: Default::default(),
        post_process: Default::default(),
        view_key: 1,
        dt: 1. / 60.,
        target: RenderTarget { id: TargetId(1), kind: TargetKind::Texture, width: 80, height: 64 },
        clear: [0., 0., 0., 1.],
        camera: CameraPose { eye: [0., 0., 2.], look_at: [0.; 3], ..Default::default() },
        orthographic_height: Some(1.4),
        exposure: 1.,
        shadow_map_size: 256,
        environment: Default::default(),
        global_params: Default::default(),
        custom_post_passes: Vec::new(),
        baked_light_occlusion: Default::default(),
        // Suppress the fallback sun so an absent bake cannot pass the comparison.
        lights: vec![PbrLight {
            model: Mat4::IDENTITY,
            data: LightData {
                kind: LightKind::Directional,
                intensity: 0.,
                cast_shadow: false,
                ..Default::default()
            },
        }],
        objects: Arc::from([object]),
        assets: assets.clone(),
    };
    let mut frame = Frame { pbr_passes: vec![pass], ..Default::default() };
    masked_lightmap_readback(target, &mut device, shaders, frame.clone(), singles[0]);
    let (grid, quarter_grid, fallback) = (
        environment(&assets, 1.),
        environment(&assets, 0.25),
        environment(&assets, 0.),
    );
    for path in [
        LightingPath::Forward,
        LightingPath::TiledForward,
        LightingPath::DeferredPrimary,
        LightingPath::Deferred,
    ] {
        renderer.set_lighting_path(path);
        frame.pbr_passes[0].environment.ibl = None;
        frame.pbr_passes[0].lights[0].data.intensity = 0.;
        frame.pbr_passes[0].baked_light_occlusion = Default::default();
        for x in [0., 1., 0.5] {
            let mut mesh = fallback_cube_mesh();
            for v in &mut mesh.vertices {
                v.lightmap_uv = [x, v.uv[1]];
            }
            let handle = assets.upsert_mesh(
                AssetUid::deterministic("dual-lightmap", &format!("cube{x}")),
                Arc::new(mesh),
            );
            let mut draw = |uid: Option<AssetUid>, dual_state, t, moved: bool| {
                let pass = &mut frame.pbr_passes[0];
                let obj = &mut Arc::make_mut(&mut pass.objects)[0];
                obj.mesh = handle;
                obj.lightmap = uid.map(|texture| Lightmap {
                    texture,
                    uv_transform: [1., 1., 0., 0.],
                    scale: 1.5,
                    dual_state,
                    baked_model: moved.then_some([0.; 16]),
                });
                pass.global_params.baked_lighting_blend = t;
                frame.number += 1;
                assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
                block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap()
            };
            let refs = singles.map(|id| draw(Some(id), false, 0., false));
            assert!(max_delta(&refs[0], &refs[2]) > 50, "missing lightmap in {path:?}");
            for (t, index) in
                [(0., 0), (0.5, 1), (1., 2), (-1., 0), (1.5, 2), (f32::NAN, 0), (f32::INFINITY, 0)]
            {
                let delta = max_delta(&draw(Some(packed), true, t, false), &refs[index]);
                assert!(delta <= 1, "{path:?} x={x} t={t} max delta {delta}");
            }
            assert_eq!(max_delta(&draw(Some(singles[0]), false, 1., false), &refs[0]), 0);
            let unbaked = draw(None, false, 0., false);
            assert_eq!(max_delta(&draw(Some(odd), true, 0.5, false), &unbaked), 0);
            assert_eq!(max_delta(&draw(Some(packed), true, 0.5, true), &unbaked), 0);
        }

        let mut render =
            |bake: Option<(AssetUid, f32)>, ibl, regions: &[BakedLightOccluder], sun| {
                let mut ecs = EcsWorld::new();
                for &region in regions {
                    ecs.spawn((WorldTransform::default(), region));
                }
                let pass = &mut frame.pbr_passes[0];
                pass.environment.ibl = Some(ibl);
                pass.lights[0].data.intensity = sun;
                pass.global_params.baked_lighting_blend = 0.5;
                pass.baked_light_occlusion = BakedLightOcclusion::extract(&ecs);
                Arc::make_mut(&mut pass.objects)[0].lightmap =
                    bake.map(|(texture, scale)| Lightmap {
                        texture,
                        uv_transform: [1., 1., 0., 0.],
                        scale,
                        dual_state: true,
                        baked_model: None,
                    });
                frame.number += 1;
                assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
                block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap()
            };
        let close = |label: &str, result: &[u8], expected: &[u8]| {
            let delta = max_delta(result, expected);
            assert!(delta <= 2, "{target:?} {path:?} {label} max delta {delta}");
        };
        let lightmap = BakedLightOccluder {
            weight: 0.5,
            ..Default::default()
        };
        let volume = BakedLightOccluder {
            lightmap_strength: 0.,
            irradiance_strength: 1.,
            ..lightmap
        };
        let page = Some((packed, 1.5));
        let reference = render(page, grid, &[], 0.);
        let quarter = render(Some((packed, 0.375)), grid, &[], 0.);
        assert!(max_delta(&reference, &quarter) > 12);
        close(
            "overlapping lightmaps",
            &render(page, grid, &[lightmap; 2], 0.),
            &quarter,
        );
        close(
            "lightmap ignores probe weights",
            &render(page, grid, &[volume], 0.),
            &reference,
        );
        let probes = render(None, grid, &[], 0.);
        let reduced = render(None, quarter_grid, &[], 0.);
        assert!(max_delta(&probes, &reduced) > 12);
        close(
            "overlapping probes",
            &render(None, grid, &[volume; 2], 0.),
            &reduced,
        );
        close(
            "probes ignore lightmap weights",
            &render(None, grid, &[lightmap], 0.),
            &probes,
        );
        let sky = render(None, fallback, &[], 0.);
        close(
            "zero confidence",
            &render(None, fallback, &[volume], 0.),
            &sky,
        );

        let dark = render(Some((black, 1.5)), grid, &[], 0.);
        let direct = render(Some((black, 1.5)), grid, &[], 0.7);
        assert!(max_delta(&dark, &direct) > 12);
        close(
            "sun and horizon",
            &render(page, grid, &[BakedLightOccluder::default()], 0.7),
            &direct,
        );

        // In this orthographic viewport column 48 is 8.5 pixels right of center.
        // It lies half-way into the positive X feather. The negative face is hard.
        let radius = 2. * 8.5 * 1.4 / 64.;
        let ramp = BakedLightOccluder {
            half_extents: [radius, 1., 1.],
            feather_min: [0.; 3],
            feather_max: [radius, 0., 0.],
            ..Default::default()
        };
        let half = render(Some((packed, 0.75)), grid, &[], 0.);
        let gradient = render(page, grid, &[ramp], 0.);
        for (x, expected) in [(20, &reference), (31, &dark), (48, &half), (59, &reference)] {
            let i = (32 * 80 + x) * 4;
            close("feather", &gradient[i..i + 4], &expected[i..i + 4]);
        }
        close("removed", &render(page, grid, &[], 0.), &reference);
    }

    affine_readback(target, &mut device, shaders, &mut renderer, frame, packed);
}

// With no direct light or IBL a surviving cutout must still receive the bake.
// Check the actual graph so a silent Forward fallback cannot stand in for Deferred.
fn masked_lightmap_readback(
    target: ShaderTarget,
    device: &mut WgpuDevice,
    shaders: PbrShaders<'_>,
    mut frame: Frame,
    texture: AssetUid,
) {
    let mut renderer = PbrRenderer::default();
    let pass = &mut frame.pbr_passes[0];
    // A short-range light inside the cube activates LightTiles without
    // illuminating any visible surface.
    pass.lights.push(PbrLight {
        model: Mat4::IDENTITY,
        data: LightData {
            kind: LightKind::Point,
            intensity: 1.,
            range: 0.1,
            cast_shadow: false,
            ..Default::default()
        },
    });
    let bake = Some(Lightmap {
        texture,
        uv_transform: [1., 1., 0., 0.],
        scale: 1.5,
        dual_state: false,
        baked_model: None,
    });
    let materials = [0.4, 0.5, 0.6, 1.0].map(|alpha| {
        let mut mat = ResolvedMaterialV2::default_standard_lit();
        mat.render_state.blend = MaterialBlendMode::Mask;
        mat.keywords.insert("USE_ALPHA_MASK".into(), VariantValue::Bool(true));
        mat.params.insert("base_color".into(), ParamValue::Vec4([1., 1., 1., alpha]));
        mat.params.insert("alpha_cutoff".into(), ParamValue::F32(0.5));
        mat.recompute_compile_key();
        pass.assets.upsert_material(
            AssetUid::deterministic("masked-lightmap", &alpha.to_string()),
            Arc::new(mat),
        )
    });
    let images = [
        LightingPath::Forward,
        LightingPath::TiledForward,
        LightingPath::DeferredPrimary,
        LightingPath::Deferred,
    ].map(|path| {
        renderer.set_lighting_path(path);
        renderer.set_rg_capture_mode(RgCaptureMode::CaptureNextFrame);
        let mut draw = |material, lightmap| {
            let obj = &mut Arc::make_mut(&mut frame.pbr_passes[0].objects)[0];
            obj.materials[0] = Some(material);
            obj.lightmap = lightmap;
            frame.number += 1;
            assert!(renderer.draw(device, shaders, &frame).unwrap());
            block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap()
        };
        let images = materials.map(|material| draw(material, bake));
        let clipped_delta = max_delta(&images[0], &draw(materials[0], None));
        let kept_delta = max_delta(&images[2], &draw(materials[2], None));
        let graph = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let active = |name: &str| {
            graph.passes.iter().any(|p| p.name == name && p.exec_order.is_some())
        };
        let deferred = matches!(path, LightingPath::DeferredPrimary | LightingPath::Deferred);
        assert!(active(if deferred { "GBuffer" } else { "ForwardOpaque" }), "{path:?}");
        assert_eq!(active("LightTiles"), path != LightingPath::Forward, "{path:?}");
        let center = (32 * 80 + 40) * 4;
        eprintln!(
            "{target:?} {path:?} Mask RGBA for 0.4/0.5/0.6/1.0: {:?}, bake delta clipped={clipped_delta} kept={kept_delta}",
            images.each_ref().map(|img| &img[center..center + 4])
        );
        assert_eq!(clipped_delta, 0, "clipped pixels changed with lightmap");
        assert!(kept_delta > 50, "missing lightmap at alpha 0.6");
        images
    });
    for [clipped, threshold, kept, solid] in &images {
        assert!(max_delta(clipped, solid) > 50, "cutout and lit references must differ");
        assert!(max_delta(kept, solid) <= 1, "alpha 0.6 must receive the full lightmap");
        assert!(max_delta(threshold, solid) <= 1, "alpha equal to cutoff must survive");
    }
    for other in &images[1..] {
        assert!(max_delta(&images[0][2], &other[2]) <= 2, "lighting path mask mismatch");
    }
}

/// Compare the actual scene extraction with full 4x4 reference draws from
/// the same camera. The front cube casts onto a lightmapped mirror.
fn affine_readback(
    target: ShaderTarget,
    device: &mut WgpuDevice,
    shaders: PbrShaders<'_>,
    renderer: &mut PbrRenderer,
    mut frame: Frame,
    texture: AssetUid,
) {
    let pass = &mut frame.pbr_passes[0];
    pass.view_key = 73;
    // Keep the mirror image visible beside its caster and freeze sampling
    // time across the reference, negative controls and extracted frame.
    pass.camera.eye = [0.85, 0.15, 2.];
    pass.orthographic_height = None;
    pass.dt = 0.;
    pass.environment = Default::default();
    pass.lights[0].model = Mat4::from_rotation_x(-0.5);
    pass.lights[0].data.intensity = 2.5;
    pass.lights[0].data.cast_shadow = true;
    let mut world = World::new(WorldId(73));
    let mut scene = RenderScene::new(world.id);
    let mesh = AssetUid::deterministic("dual-lightmap", "affine");
    pass.assets
        .upsert_mesh(mesh, Arc::new(fallback_cube_mesh()));
    let base = Pose {
        translation: [0.04, 0.1, 0.2],
        scale: [0.74, 0.55, 0.45],
        ..Default::default()
    };
    let local = Pose {
        rotation: [0.5, -0.27, 0.15],
        ..Default::default()
    };
    let mirror = Pose {
        translation: [0., 0., -0.5],
        scale: [1.7, 1.3, 0.08],
        ..Default::default()
    };
    let parent = world.ecs.spawn(base).id();
    let cube = world.ecs.spawn((Parent(parent), local)).id();
    let wall = world.ecs.spawn(mirror).id();
    MeshRenderer::install_geometry(&mut world.ecs, cube, MeshRendererSpec::new(mesh)).unwrap();
    MeshRenderer::install_geometry(&mut world.ecs, wall, MeshRendererSpec::new(mesh)).unwrap();
    let reflection = PlanarReflection {
        plane: [0., 0., 1., -0.5],
    };
    let map = Lightmap {
        texture,
        uv_transform: [1., 1., 0., 0.],
        scale: 0.5,
        dual_state: true,
        baked_model: Some(mirror.matrices().0.to_cols_array()),
    };
    let vp = pass
        .camera
        .viewport_projection(1.25, pass.orthographic_height)
        .view_projection();
    let translated = Pose {
        translation: [0.1, 0., -0.6],
        ..mirror
    };
    let rotated = Pose {
        rotation: [0.08, 0.14, 0.],
        ..translated
    };
    let mut frames = Vec::new();
    for (label, pose, baked, reflect) in [
        ("both", mirror, true, true),
        ("lightmap", mirror, true, false),
        ("neither", mirror, false, false),
        ("mirror", mirror, false, true),
        ("translated", translated, true, true),
        ("rotated", rotated, true, true),
    ] {
        let mut receiver = world.ecs.entity_mut(wall);
        // Change only the inputs under test. Rewriting Pose or an unchanged
        // component here would mask a missing attachment removal notification.
        if baked != receiver.contains::<Lightmap>() {
            if baked {
                receiver.insert(map);
            } else {
                receiver.remove::<Lightmap>();
            }
        }
        if reflect != receiver.contains::<PlanarReflection>() {
            if reflect {
                receiver.insert(reflection);
            } else {
                receiver.remove::<PlanarReflection>();
            }
        }
        if receiver.get::<Pose>() != Some(&pose) {
            receiver.insert(pose);
        }
        propagate_transforms(&mut world.ecs, Tick::new(0));
        scene
            .apply_delta(extract_world_delta(&mut world, &pass.assets))
            .unwrap();
        let actual = scene.draw_items_snapshot();
        assert_eq!(actual.len(), 2);
        pass.objects = actual.clone();
        assert_eq!(
            prepare_captures(pass, vp, [80, 64], &[], None).views.len(),
            usize::from(reflect),
            "{label}"
        );
        let mut reference = actual.clone();
        for obj in Arc::make_mut(&mut reference) {
            let model = if obj.object_key == cube.to_bits() {
                assert!(obj.cast_shadow);
                base.matrices().0 * local.matrices().0
            } else {
                assert!(obj.receive_shadow);
                assert_eq!(obj.lightmap, baked.then_some(map));
                assert_eq!(obj.reflection_plane, reflect.then_some(reflection.plane));
                // At the baked pose use the legacy draw inputs. After moving,
                // compare with a reference that has no baked lighting at all.
                obj.lightmap = (baked && pose == mirror).then_some(Lightmap {
                    baked_model: None,
                    ..map
                });
                obj.reflection_plane = reflect.then_some(reflection.plane);
                pose.matrices().0
            };
            assert!(obj.model.abs_diff_eq(model, 1e-5));
            obj.model = model;
            obj.normal_to_world = Mat4::from_mat3(Mat3::from_mat4(model.inverse().transpose()));
        }
        frames.push((label, reference, actual));
    }
    let reference = &frames[0].1;
    let mut inverted = reference.clone();
    let front = Arc::make_mut(&mut inverted)
        .iter_mut()
        .find(|o| o.object_key == cube.to_bits())
        .unwrap();
    front.normal_to_world *= Mat4::from_scale(-Vec3::ONE);
    for path in [
        LightingPath::Forward,
        LightingPath::TiledForward,
        LightingPath::DeferredPrimary,
        LightingPath::Deferred,
    ] {
        renderer.set_lighting_path(path);
        let mut draw = |objects| {
            frame.pbr_passes[0].objects = objects;
            frame.number += 1;
            assert!(renderer.draw(device, shaders, &frame).unwrap());
            block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap()
        };
        let expected = draw(reference.clone());
        let sensitivity = max_delta(&expected, &draw(inverted.clone()));
        let mut no_shadow = reference.clone();
        for obj in Arc::make_mut(&mut no_shadow) {
            obj.cast_shadow = false;
        }
        let shadow = max_delta(&expected, &draw(no_shadow));
        let reflection = max_delta(&expected, &draw(frames[1].1.clone()));
        let lighting = max_delta(&expected, &draw(frames[3].1.clone()));
        eprintln!(
            "{target:?} {path:?} 80x64 RGBA sensitivity: inverted normals {sensitivity}, no shadow {shadow}, no mirror {reflection}, no lightmap {lighting}"
        );
        assert!(sensitivity > 12, "normal input had no effect");
        assert!(shadow > 0, "shadow had no effect");
        assert!(reflection > 0, "reflection had no effect");
        assert!(lighting > 0, "lightmap had no effect");
        for (label, reference, actual) in &frames {
            let delta = max_delta(&draw(reference.clone()), &draw(actual.clone()));
            eprintln!("affine {target:?} {path:?} {label} max delta {delta}");
            assert!(delta <= 2, "{target:?} {path:?} {label} max delta {delta}");
        }
    }
}
