//! An application camera and real Volume switches feed the native PBR renderer.
//! Only the geometry, neutral lighting and offscreen target are supplied here.
#![cfg(all(windows, feature = "city-gpu"))]

use falx_runtime::{
    application::Application,
    environment::render_params::PostProcessSlots,
    fileloader::{
        cooked::{LightData, LightKind, SceneAsset},
        uid::builtin_uids,
    },
    foundation::{
        CameraPose, TargetId, WorldId,
        math::{Mat4, Vec3},
        tasks::block_on,
    },
    render::{
        Frame, RenderTarget, TargetKind,
        graph::{RgCaptureMode, RgDebugSnapshot},
        pbr::{LightingPath, PbrDrawItem, PbrLight, PbrRenderer, PbrShaders, PipelineKind},
    },
    rhi::gpu::Device,
    scene::{AssetStore, assets::fallback_cube_mesh},
    volume::{LinearColor, VolumeTarget},
    wgpu_backend::WgpuDevice,
};
use falx_shader_build::{ShaderCompileRequestV2, ShaderTarget, build_library_v2};
use std::{path::Path, sync::Arc};

const WIDTH: u32 = 160;
const HEIGHT: u32 = 80;
const WORLD: WorldId = WorldId(1);
// The first and third samples have the same depth but are 12 m apart.
// Front faces of the final two cubes exceed the 8 m integration cap.
const PATCHES: [(f32, f32); 5] = [(-12., 2.), (-6., 6.), (0., 2.), (6., 12.), (12., 24.)];

fn cubes(assets: &AssetStore) -> Arc<[PbrDrawItem]> {
    let mesh = assets.upsert_mesh(builtin_uids::cube_mesh(), Arc::new(fallback_cube_mesh()));
    PATCHES
        .iter()
        .enumerate()
        .map(|(i, &(x, distance))| {
            let center = Vec3::new(x, 0., -distance - 1.);
            PbrDrawItem {
                source: Default::default(),
                skin: None,
                skin_mode: Default::default(),
                morph: None,
                object_key: i as u64 + 1,
                model: Mat4::from_translation(center) * Mat4::from_scale(Vec3::splat(2.)),
                normal_to_world: Mat4::IDENTITY,
                mesh: mesh.clone(),
                materials: vec![Some(
                    assets.material_handle(builtin_uids::default_material()),
                )],
                cast_shadow: false,
                receive_shadow: false,
                lightmap: None,
                reflection_plane: None,
                render_layer_mask: 1,
                world_center: center.to_array(),
                world_extent: [1.; 3],
                bounds_valid: true,
                custom_data: [[0.; 4]; 2],
            }
        })
        .collect()
}

#[test]
#[ignore = "requires a Vulkan adapter"]
fn orthographic_fog_from_volume_to_pixels() {
    let mut app = Application::default();
    app.load_scene_asset(&SceneAsset::default(), WIDTH, HEIGHT)
        .unwrap();
    let pose = CameraPose {
        eye: [0.; 3],
        look_at: [0., 0., -1.],
        near: 1.,
        far: 41.,
        ..Default::default()
    };
    app.set_camera(pose).unwrap();
    app.set_orthographic_height(Some(16.)).unwrap();
    let first = app.frame(0.).unwrap();
    assert!(!first.pbr_passes[0].post_process.fog);
    let objects = cubes(&first.pbr_passes[0].assets);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let requests = [
        "engine/surface/lit.shader.toml",
        "engine/surface/unlit.shader.toml",
        "engine/system/skybox.shader.toml",
        "engine/system/shadow.shader.toml",
        "engine/system/velocity.shader.toml",
        "engine/system/post-atmosphere.shader.toml",
        "engine/system/post-color.shader.toml",
        "engine/system/tone-map.shader.toml",
    ]
    .map(|path| {
        let mut request = ShaderCompileRequestV2::default_only(path);
        request.platform = Some("vulkan".into());
        request
    });
    let library = build_library_v2(
        &root,
        &Default::default(),
        &requests,
        ShaderTarget::Vulkan,
        false,
    )
    .unwrap();
    // SAFETY: the library contains only these built-in shaders compiled from the working tree.
    let shaders = unsafe { PbrShaders::embedded_native(&library) };
    let mut device = block_on(WgpuDevice::vulkan_headless()).unwrap();
    eprintln!("orthographic fog adapter {}", device.adapter_name());
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(LightingPath::Forward);
    renderer.set_rg_capture_mode(RgCaptureMode::Live);
    let mut draw = |mut frame: Frame, kind, expected: bool, label: &str| {
        let p = &mut frame.pbr_passes[0];
        assert_eq!(p.orthographic_height, Some(16.));
        let s = p.post_process;
        p.target = RenderTarget {
            id: TargetId(1),
            kind: TargetKind::Texture,
            width: WIDTH,
            height: HEIGHT,
        };
        p.objects = objects.clone();
        p.environment.ambient_intensity = 0.;
        p.lights = vec![PbrLight {
            model: Mat4::IDENTITY,
            data: LightData {
                kind: LightKind::Directional,
                intensity: 0.,
                cast_shadow: false,
                ..Default::default()
            },
        }];
        renderer.set_pipeline_kind(kind);
        assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
        let graph = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
        let active = |name: &str| {
            graph
                .passes
                .iter()
                .any(|p| p.name == name && p.exec_order.is_some())
        };
        let image = block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
        let blue = PATCHES.map(|(x, _)| {
            let column = (WIDTH as f32 * 0.5 + x * HEIGHT as f32 / 16.) as usize;
            image[4 * ((HEIGHT / 2 * WIDTH) as usize + column) + 2]
        });
        eprintln!(
            "{label}: Volume fog={}, density={}, FogComposite={}, blue={blue:?}",
            s.fog,
            s.fog_density,
            active("FogComposite")
        );
        for name in ["PrePassDepth", "FogScatter", "FogComposite"] {
            assert_eq!(active(name), expected, "{label} {name}");
        }
        assert_eq!(s.fog, expected || kind == PipelineKind::Preview);
        assert_eq!((s.dust_intensity, s.exterior_density), (0., 0.));
        blue
    };
    let main = PipelineKind::MainPbr;
    let clear = draw(first, main, false, "default");
    let world = app.worlds.get_mut(&WORLD).unwrap();
    let fog = PostProcessSlots::new(world.volumes().table().unwrap())
        .unwrap()
        .fog;
    let handle = {
        let mut commands = world.volume_commands();
        let handle = commands
            .acquire(Default::default(), VolumeTarget::World, "mist", 1, 1.)
            .unwrap();
        commands.set(handle, fog.fog, true).unwrap();
        commands
            .set(handle, fog.fog_color, LinearColor([0., 0., 0.5]))
            .unwrap();
        commands.set(handle, fog.fog_sun, 0.).unwrap();
        commands.set(handle, fog.fog_density, 0.08).unwrap();
        commands.set(handle, fog.fog_distance, 8.).unwrap();
        commands.set(handle, fog.dust_intensity, 1.).unwrap();
        commands.set(handle, fog.exterior_density, 0.1).unwrap();
        handle
    };
    let frame = app.frame(0.).unwrap();
    let lit = draw(frame.clone(), main, true, "enabled");
    assert!(lit[0] > clear[0] + 20 && lit[1] > lit[0] + 20 && lit[3] > lit[1]);
    assert!(
        lit[0].abs_diff(lit[2]) <= 1,
        "parallel rays have the same axial distance"
    );
    assert!(
        lit[3].abs_diff(lit[4]) <= 1,
        "fog_distance clamps both far patches"
    );
    assert_eq!(draw(frame, PipelineKind::Preview, false, "preview"), clear);
    app.set_camera(CameraPose {
        near: 0.25,
        far: 80.,
        ..pose
    })
    .unwrap();
    let remapped = draw(app.frame(0.).unwrap(), main, true, "clip range");
    assert!(lit.iter().zip(remapped).all(|(a, b)| a.abs_diff(b) <= 1));
    app.worlds
        .get_mut(&WORLD)
        .unwrap()
        .volume_commands()
        .set(handle, fog.fog_distance, 3.)
        .unwrap();
    let capped = draw(app.frame(0.).unwrap(), main, true, "short cap");
    assert_eq!(capped[0], lit[0]);
    assert!(capped[1] > capped[0] && capped[1] < lit[1]);
    assert_eq!(capped[1], capped[3]);
    assert_eq!(capped[3], capped[4]);
    app.set_post_process(WORLD, Default::default(), true)
        .unwrap();
    assert_eq!(draw(app.frame(0.).unwrap(), main, false, "bypass"), clear);
    app.set_post_process(WORLD, Default::default(), false)
        .unwrap();
    app.worlds
        .get_mut(&WORLD)
        .unwrap()
        .volume_commands()
        .set(handle, fog.fog, false)
        .unwrap();
    assert_eq!(draw(app.frame(0.).unwrap(), main, false, "disabled"), clear);
}
