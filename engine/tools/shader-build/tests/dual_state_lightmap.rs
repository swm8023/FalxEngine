//! Run with `cargo test --release --locked -p falx-shader-build --features city-gpu --test dual_state_lightmap -- --ignored`.
#![cfg(all(windows, feature = "city-gpu"))]

use falx_runtime::{
    fileloader::{
        cooked::{
            CookedPixelFormat, CookedTextureDimension, LightData, LightKind, Lightmap,
            TextureAsset, TextureMip,
        },
        uid::{AssetUid, builtin_uids},
    },
    foundation::{CameraPose, TargetId, math::Mat4, tasks::block_on},
    render::{
        Frame, RenderTarget, TargetKind,
        pbr::{LightingPath, PbrDrawItem, PbrLight, PbrPass, PbrRenderer, PbrShaders},
    },
    rhi::gpu::Device,
    scene::{AssetStore, assets::fallback_cube_mesh},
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

#[test]
#[ignore = "requires a Windows Vulkan adapter and the built-in shader sources"]
fn dual_state_lightmap_matches_independent_single_pages() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let requests: Vec<_> = ["engine/surface/lit.shader.toml", "engine/surface/unlit.shader.toml"]
        .into_iter()
        .chain(BUILTIN_SYSTEM_SHADERS.iter().copied())
        .map(|path| {
            let mut req = ShaderCompileRequestV2::default_only(path);
            req.platform = Some("vulkan".into());
            req
        })
        .collect();
    let library =
        build_library_v2(&root, &Default::default(), &requests, ShaderTarget::Vulkan, false)
            .unwrap();
    // SAFETY: only trusted built-in shaders compiled together above.
    let shaders = unsafe { PbrShaders::embedded_native(&library) };
    let mut device = block_on(WgpuDevice::vulkan_headless()).unwrap();
    let mut renderer = PbrRenderer::default();
    let assets = AssetStore::default();
    // Exactly representable midpoint in the decoded domain: (175² + 25²) / 2 = 125².
    let a = [175, 25, 100, 190];
    let b = [25, 175, 100, 190];
    let packed = upload(&assets, "AB", &[a, a, b, b]);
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
    for path in [
        LightingPath::Forward,
        LightingPath::TiledForward,
        LightingPath::DeferredPrimary,
        LightingPath::Deferred,
    ] {
        renderer.set_lighting_path(path);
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
    }
}
