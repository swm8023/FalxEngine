//! Run with `cargo test --release --locked -p falx-shader-build --features city-gpu --test dual_state_lightmap -- --ignored`.
#![cfg(all(windows, feature = "city-gpu"))]

use falx_runtime::{
    ecs::EcsWorld,
    fileloader::{
        cooked::{
            CookedPixelFormat, CookedTextureDimension, IblAsset, IrradianceVolume, LightData,
            LightKind, Lightmap, TextureAsset, TextureMip,
        },
        uid::{AssetUid, builtin_uids},
    },
    foundation::{CameraPose, TargetId, math::Mat4, tasks::block_on},
    render::{
        BakedLightOcclusion, Frame, RenderTarget, TargetKind,
        pbr::{LightingPath, PbrDrawItem, PbrLight, PbrPass, PbrRenderer, PbrShaders},
    },
    rhi::gpu::Device,
    scene::{
        AssetHandle, AssetStore, BakedLightOccluder, WorldTransform, assets::fallback_cube_mesh,
    },
    wgpu_backend::WgpuDevice,
};
use falx_shader_build::{
    BUILTIN_SYSTEM_SHADERS, ShaderCompileRequestV2, ShaderTarget, build_library_v2,
};
use std::{path::Path, sync::Arc};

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
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let requests: Vec<_> = [
        "engine/surface/lit.shader.toml",
        "engine/surface/unlit.shader.toml",
    ]
    .into_iter()
    .chain(BUILTIN_SYSTEM_SHADERS.iter().copied())
    .map(|path| {
        let mut req = ShaderCompileRequestV2::default_only(path);
        req.platform = Some(platform.into());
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
        skin: None,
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
}
