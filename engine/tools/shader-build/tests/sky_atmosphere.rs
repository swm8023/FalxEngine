//! The atmosphere has a private uniform and must work with a library that contains
//! no project shaders. The optional device test below renders into a texture.
use falx_runtime::render::{
    features::builtin_system_shader_contracts, graph::validate_pass_contract,
};
use falx_shader_build::{
    BUILTIN_SYSTEM_SHADERS, ShaderCompileRequestV2, ShaderTarget, build_library_v2,
};
use std::path::Path;

const MANIFEST: &str = "engine/system/sky-atmosphere.shader.toml";
const ROLES: [&str; 5] = [
    "sky_transmittance",
    "sky_multiscatter",
    "sky_view",
    "sky_background",
    "sky_aerial",
];

#[test]
fn sky_atmosphere_compiles_with_private_bindings() {
    use falx_runtime::fileloader::uid::builtin_uids;

    assert!(BUILTIN_SYSTEM_SHADERS.contains(&MANIFEST));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let contracts = builtin_system_shader_contracts();
    for target in [ShaderTarget::Web, ShaderTarget::Vulkan] {
        let library = build_library_v2(
            &root,
            &Default::default(),
            &[ShaderCompileRequestV2::default_only(MANIFEST)],
            target,
            false,
        )
        .unwrap_or_else(|err| panic!("{target:?} sky atmosphere: {err}"));
        let shader = &library.shaders[0];
        assert_eq!(shader.uid, builtin_uids::sky_atmosphere_shader());
        assert!(builtin_uids::is_builtin(shader.uid));
        let info = builtin_uids::shader_info(shader.uid).unwrap();
        assert_eq!(info.path, "/engine/shaders/sky-atmosphere");
        assert_eq!(info.domain, shader.domain);
        assert!(shader.hidden);
        assert_eq!(shader.variants.len(), ROLES.len());
        for role in ROLES {
            let pass = shader.variants.iter().find(|p| p.role == role).unwrap();
            assert_eq!(pass.stages.len(), 2);
            assert!(
                pass.bindings
                    .iter()
                    .all(|b| b.group == 0 && b.name != "view")
            );
            let contract = contracts.iter().find(|c| c.role == role).unwrap();
            validate_pass_contract(contract, &library)
                .unwrap_or_else(|err| panic!("{target:?} {role}: {err}"));
        }
    }
}

/// Use the same compiled slots and override path as a Volume-controlled view.
fn sky_settings() -> falx_runtime::render::PostProcessSettings {
    use falx_runtime::{
        environment::{
            WeatherWeights,
            render_params::{
                POST_GROUPS, PostProcessSlots, PostProcessSnapshots, ViewLimits, definitions,
                required_groups,
            },
        },
        volume::{CompiledTable, Evaluator, TrackCache},
    };
    let table = CompiledTable::compile_with_groups(definitions(), &[], &required_groups()).unwrap();
    let slots = PostProcessSlots::new(&table).unwrap();
    let mut changes = table.overrides();
    changes
        .set("sky", 1, 1., slots.fog.sky_atmosphere, true)
        .unwrap();
    changes
        .set("sky", 1, 1., slots.fog.sky_mie_g, 0.75)
        .unwrap();
    let weather = WeatherWeights::new("clear", [("clear", 1.)]).unwrap();
    let mut tracks = TrackCache::default();
    let mut eval = Evaluator::new(&table, &mut tracks, 0., &weather)
        .unwrap()
        .with_overrides(&changes);
    let snapshots =
        POST_GROUPS.map(|name| eval.evaluate(&table.baseline(name).unwrap(), &[]).unwrap());
    let ids = slots.group_ids();
    let lookup = |id| ids.iter().position(|&g| g == id).map(|i| &snapshots[i]);
    let input = PostProcessSnapshots::from_lookup(&slots, lookup).unwrap();
    slots
        .extract(&Default::default(), input, ViewLimits::default())
        .unwrap()
        .settings
}

#[test]
fn sky_atmosphere_is_independent_of_fog_and_opt_in() {
    use falx_runtime::{
        environment::render_params::PostProcessSlots, render::PostProcessSettings, volume::Value,
    };
    let legacy: PostProcessSettings = toml::from_str("fog = true").unwrap();
    assert!(!legacy.sky_atmosphere);
    let mut sky = sky_settings();
    assert!(sky.sky_atmosphere && !sky.fog && sky.enabled());
    let plan = falx_runtime::render::features::post::Plan::new(&sky, [161, 91]);
    assert!(plan.enabled && plan.geometry.is_none() && !plan.fog);
    assert_eq!(sky.sky_mie_g, 0.75);
    assert_eq!(
        PostProcessSlots::field_value(&sky, "sky_atmosphere"),
        Some(Value::Bool(true))
    );
    sky.validate().unwrap();
    sky.sky_mie_g = 1.;
    assert!(sky.validate().is_err());
    sky.sky_mie_g = 0.;
    sky.sky_ozone = f32::NAN;
    assert!(sky.validate().is_err());
}

mod fixture {
    use super::*;
    use falx_runtime::{
        fileloader::{
            cooked::{LightData, LightKind},
            uid::builtin_uids,
        },
        foundation::{
            CameraPose, TargetId,
            math::{Mat4, Vec3},
        },
        render::{
            Frame, RenderTarget, TargetKind,
            pbr::{PbrDrawItem, PbrLight, PbrPass},
        },
        scene::{AssetStore, assets::fallback_cube_mesh},
    };
    use std::sync::Arc;

    pub(super) const WIDTH: u32 = 161;
    pub(super) const HEIGHT: u32 = 91;

    pub(super) fn scene() -> Frame {
        let assets = AssetStore::default();
        let mesh = assets.upsert_mesh(builtin_uids::cube_mesh(), Arc::new(fallback_cube_mesh()));
        let center = Vec3::new(0., 2., -5000.);
        let object = PbrDrawItem {
            source: Default::default(),
            skin: None,
            skin_mode: Default::default(),
            morph: None,
            object_key: 1,
            model: Mat4::from_translation(center) * Mat4::from_scale(Vec3::splat(1000.)),
            normal_to_world: Mat4::IDENTITY,
            mesh,
            materials: vec![Some(
                assets.material_handle(builtin_uids::default_material()),
            )],
            cast_shadow: false,
            receive_shadow: false,
            lightmap: None,
            reflection_plane: None,
            render_layer_mask: 1,
            world_center: center.to_array(),
            world_extent: [500.; 3],
            bounds_valid: true,
            custom_data: [[0.; 4]; 2],
        };
        let pass = PbrPass {
            source_scale: 1.,
            ranges: None,
            view_layers: Default::default(),
            post_process: sky_settings(),
            view_key: 1,
            dt: 1. / 60.,
            target: RenderTarget {
                id: TargetId(1),
                kind: TargetKind::Texture,
                width: WIDTH,
                height: HEIGHT,
            },
            clear: [0., 0., 0., 1.],
            camera: CameraPose {
                eye: [0., 2., 0.],
                look_at: [0., 2., -1.],
                fov_y: 1.6,
                near: 1.,
                far: 20000.,
            },
            orthographic_height: None,
            exposure: 1.,
            shadow_map_size: 256,
            environment: Default::default(),
            global_params: Default::default(),
            custom_post_passes: Vec::new(),
            baked_light_occlusion: Default::default(),
            lights: vec![PbrLight {
                model: Mat4::from_rotation_x(-1.),
                data: LightData {
                    kind: LightKind::Directional,
                    color: [1.; 3],
                    intensity: 4.,
                    cast_shadow: false,
                    ..Default::default()
                },
            }],
            objects: Arc::from([object]),
            assets,
        };
        Frame {
            pbr_passes: vec![pass],
            ..Default::default()
        }
    }
}

#[test]
fn sky_atmosphere_prewarm_matches_available_passes() {
    use falx_runtime::{
        render::features::{DEPTH, OFFSCREEN, SCENE_COLOR, ShaderIndex, post::Plan},
        rhi::gfx,
    };
    use std::collections::HashSet;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let requests = [
        MANIFEST,
        "engine/system/skybox.shader.toml",
        "engine/system/post-color.shader.toml",
    ]
    .map(ShaderCompileRequestV2::default_only);
    let full = build_library_v2(
        &root,
        &Default::default(),
        &requests,
        ShaderTarget::Web,
        false,
    )
    .unwrap();
    let mut pass = fixture::scene().pbr_passes.remove(0);
    for (enabled, aerial, missing, expected) in [
        (false, 1., None, &ROLES[..0]),
        (true, 1., None, &ROLES[..]),
        (true, 0., None, &ROLES[..4]),
        (true, 1., Some("sky_aerial"), &ROLES[..4]),
        (true, 1., Some("sky_background"), &ROLES[..0]),
        (true, 1., Some("sky_transmittance"), &ROLES[..0]),
        (true, 1., Some("sky_multiscatter"), &ROLES[..0]),
        (true, 1., Some("sky_view"), &ROLES[..0]),
        (true, 1., Some(MANIFEST), &ROLES[..0]),
    ] {
        let mut lib = full.clone();
        if let Some(role) = missing {
            lib.shaders.retain(|s| s.path != role);
            for shader in &mut lib.shaders {
                shader.variants.retain(|p| p.role != role);
            }
        }
        let index = ShaderIndex::build(&lib);
        pass.post_process.sky_atmosphere = enabled;
        pass.post_process.sky_aerial_perspective = aerial;
        let plan = Plan::new(&pass.post_process, [fixture::WIDTH, fixture::HEIGHT]);
        let mut keys = HashSet::new();
        let hdr = gfx::Format::Rg11b10Ufloat;
        plan.warm(&pass, &index, OFFSCREEN, hdr, &mut keys).unwrap();
        let mut warmed = HashSet::new();
        for key in keys {
            let shader = &lib.shaders[usize::from(key.shader_idx)];
            if shader.path != MANIFEST {
                continue;
            }
            let role = shader.variants[usize::from(key.variant_idx)].role.as_str();
            assert!(warmed.insert(role), "redundant sky pipeline for {role}");
            assert_eq!(
                key.color,
                Some(if ROLES[..3].contains(&role) {
                    SCENE_COLOR
                } else {
                    hdr
                })
            );
            assert_eq!(key.depth, (role == "sky_background").then_some(DEPTH));
            assert!(!key.depth_write);
            if role == "sky_background" {
                assert_eq!(key.depth_compare, gfx::DepthCompare::LessEqual);
            }
        }
        assert_eq!(
            warmed,
            expected.iter().copied().collect(),
            "missing {missing:?}, aerial {aerial}"
        );
        // FrameQueue warms this independently, including for planar captures.
        assert!(index.skybox(hdr).is_some());
    }
}

#[cfg(all(windows, feature = "city-gpu"))]
mod gpu {
    use super::{
        fixture::{HEIGHT, WIDTH, scene},
        *,
    };
    use falx_runtime::{
        fileloader::shader_v2::ShaderLibraryV2,
        foundation::{TargetId, math::Mat4, tasks::block_on},
        render::{
            ExposureMode, Frame,
            graph::{RgCaptureMode, RgDebugSnapshot},
            pbr::{LightingPath, PbrRenderer, PbrShaders},
        },
        rhi::gpu::Device,
        wgpu_backend::WgpuDevice,
    };
    use std::{fs, path::PathBuf, time::Instant};

    fn pixel(rgba: &[u8], x: u32, y: u32) -> [u8; 3] {
        let offset = ((y * WIDTH + x) * 4) as usize;
        rgba[offset..offset + 3].try_into().unwrap()
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn sky_atmosphere_pixels_and_history() {
        run(ShaderTarget::Vulkan);
    }

    #[test]
    #[ignore = "requires a Windows DX12 adapter and DXC"]
    fn sky_atmosphere_pixels_and_history_dx12() {
        run(ShaderTarget::Dx12);
    }

    /// Resolve the real engine inputs, but keep all DXC intermediates and
    /// cached artifacts under a fresh test-owned verification directory.
    fn dxil_library(root: &Path, requests: &[ShaderCompileRequestV2]) -> ShaderLibraryV2 {
        use falx_shader_build::v2::{ShaderModules, compile_prepared_shader, prepare_shader};
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                if let Err(err) = fs::remove_dir_all(&self.0) {
                    eprintln!("failed to clear {}: {err}", self.0.display());
                }
            }
        }
        let parent = root.canonicalize().unwrap().join("build/verification");
        fs::create_dir_all(&parent).unwrap();
        let directory = parent.join(format!("sky-atmosphere-dx12-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let scratch = Scratch(directory);
        let sources = Default::default();
        let modules = ShaderModules::new(root, &sources).unwrap();
        let mut library = ShaderLibraryV2::default();
        for request in requests {
            let input = prepare_shader(root, &sources, request).unwrap();
            let result = compile_prepared_shader(
                &scratch.0,
                &modules,
                input,
                request,
                ShaderTarget::Dx12,
                None,
                &Default::default(),
            )
            .unwrap();
            library
                .upsert_shader(result.entry, &result.blobs, None)
                .unwrap();
        }
        library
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
            "engine/system/skybox.shader.toml",
            MANIFEST,
            "engine/system/velocity.shader.toml",
            "engine/system/shadow.shader.toml",
            "engine/system/post-atmosphere.shader.toml",
            "engine/system/post-color.shader.toml",
            "engine/system/tone-map.shader.toml",
        ]
        .into_iter()
        .map(|path| {
            let mut request = ShaderCompileRequestV2::default_only(path);
            request.platform = Some(platform.into());
            request
        })
        .collect();
        let mut library = if target == ShaderTarget::Dx12 {
            dxil_library(&root, &requests)
        } else {
            build_library_v2(&root, &Default::default(), &requests, target, false).unwrap()
        };
        // SAFETY: only the engine's own shader sources are compiled above.
        let shaders = unsafe { PbrShaders::embedded_native(&library) };
        let mut device = match target {
            // SAFETY: offscreen rendering has no borrowed window handles.
            ShaderTarget::Dx12 => block_on(unsafe { WgpuDevice::dx12(None) }).unwrap(),
            ShaderTarget::Vulkan => block_on(WgpuDevice::vulkan_headless()).unwrap(),
            ShaderTarget::Web => unreachable!(),
        };
        eprintln!("{target:?} sky adapter: {}", device.adapter_name());
        let mut renderer = PbrRenderer::default();
        renderer.set_lighting_path(LightingPath::Forward);
        renderer.set_rg_capture_mode(RgCaptureMode::Live);
        let top = |image: &[u8]| pixel(image, WIDTH / 2, 3);
        let center = |image: &[u8]| pixel(image, WIDTH / 2, HEIGHT / 2);
        let mut frame = scene();
        let mut draw = |frame: &mut Frame, label: &str, expected: &[&str]| {
            frame.number += 1;
            let start = Instant::now();
            assert!(renderer.draw(&mut device, shaders, frame).unwrap());
            let image = block_on(device.read_rgba(renderer.output(TargetId(1)).unwrap())).unwrap();
            let elapsed = start.elapsed();
            let graph =
                RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
            let mut passes: Vec<_> = graph
                .passes
                .iter()
                .filter(|p| p.exec_order.is_some())
                .collect();
            passes.sort_by_key(|p| p.exec_order);
            let names: Vec<_> = passes.iter().map(|p| p.name.as_str()).collect();
            let luts: Vec<_> = names
                .iter()
                .copied()
                .filter(|s| ROLES[..3].contains(s))
                .collect();
            eprintln!(
                "{label} draw + readback {elapsed:?}, tables {luts:?}, upper {:?}, horizon {:?}, object {:?}",
                top(&image),
                pixel(&image, 10, HEIGHT / 2),
                center(&image)
            );
            assert_eq!(luts, expected, "{label}: {names:?}");
            let settings = frame.pbr_passes[0].post_process;
            if settings.sky_atmosphere {
                let pass = if settings.sky_aerial_perspective > 0. {
                    "SkyAerialPerspective"
                } else {
                    "SkyBackground"
                };
                let index = names.iter().position(|p| *p == pass).unwrap();
                if settings.fog {
                    assert!(names.iter().position(|p| *p == "FogComposite").unwrap() > index);
                }
            } else {
                assert!(
                    !names.contains(&"SkyAerialPerspective") && !names.contains(&"SkyBackground")
                );
                assert!(names.contains(&"Skybox"));
            }
            image
        };
        let day = draw(&mut frame, "day", &ROLES[..3]);
        assert!(
            day == draw(&mut frame, "steady", &[]),
            "steady frame changed"
        );
        assert!(top(&day)[2] > top(&day)[0]);
        assert_ne!(top(&day), pixel(&day, 10, HEIGHT / 2));
        frame.pbr_passes[0].exposure = 2.;
        let camera = draw(&mut frame, "camera x2", &[]);
        frame.pbr_passes[0].exposure = 1.;
        frame.pbr_passes[0].post_process.exposure_mode = ExposureMode::Manual;
        frame.pbr_passes[0].post_process.exposure_ev = 1.;
        let ev = draw(&mut frame, "EV +1", &[]);
        assert_ne!(top(&camera), top(&day));
        assert_eq!(top(&camera), top(&ev));
        frame.pbr_passes[0].post_process = sky_settings();
        frame.pbr_passes[0].post_process.sky_aerial_perspective = 0.;
        let bare = draw(&mut frame, "background only", &[]);
        assert_eq!(top(&bare), top(&day));
        assert_ne!(center(&bare), center(&day));
        frame.pbr_passes[0].post_process.sky_aerial_perspective = 1.;
        frame.pbr_passes[0].post_process.fog = true;
        draw(&mut frame, "fog", &[]);
        frame.pbr_passes[0].post_process.fog = false;
        frame.pbr_passes[0].camera.look_at[0] = 1.;
        draw(&mut frame, "rotation", &[]);
        frame.pbr_passes[0].camera.look_at[0] = 0.;
        frame.pbr_passes[0].orthographic_height = Some(10000.);
        let ortho = draw(&mut frame, "parallel rays", &[]);
        assert_eq!(top(&ortho), pixel(&ortho, 10, HEIGHT / 2));
        assert_ne!(top(&ortho), center(&ortho));
        frame.pbr_passes[0].orthographic_height = None;
        frame.pbr_passes[0].post_process.sky_sea_level = -30000.;
        let high = draw(&mut frame, "30 km altitude", &ROLES[2..3]);
        assert!(top(&high)[2] < top(&day)[2]);
        frame.pbr_passes[0].post_process.sky_sea_level = 0.;
        frame.pbr_passes[0].post_process.sky_multiple_scattering = 0.;
        let single = draw(&mut frame, "single scattering", &ROLES[2..3]);
        assert!(top(&single)[2] < top(&day)[2]);
        frame.pbr_passes[0].post_process.sky_multiple_scattering = 1.;
        frame.pbr_passes[0].post_process.sky_ground_albedo = 0.5;
        draw(&mut frame, "ground", &ROLES[1..3]);
        frame.pbr_passes[0].post_process.sky_ozone = 0.;
        draw(&mut frame, "ozone", &ROLES[..3]);
        frame.pbr_passes[0].lights[0].model = Mat4::from_rotation_x(0.3);
        let night = draw(&mut frame, "night", &ROLES[2..3]);
        assert!(top(&night)[2] < top(&day)[2]);
        // An empty medium must leave the off-disc upper sky black.
        frame.pbr_passes[0].lights[0].model = Mat4::from_rotation_x(-1.);
        frame.pbr_passes[0].post_process.sky_rayleigh = 0.;
        frame.pbr_passes[0].post_process.sky_mie = 0.;
        let vacuum = draw(&mut frame, "vacuum", &ROLES[..3]);
        assert_eq!(top(&vacuum), [0; 3]);
        frame.pbr_passes[0].camera.look_at = [0., 2. + 1_f32.sin(), 1_f32.cos()];
        let disk = draw(&mut frame, "sun disc", &[]);
        assert!(center(&disk)[0] > 230);
        // Face the light in a vacuum so the width comes solely from the disc,
        // without the forward lobe of the Mie phase function. Allow two edge pixels.
        for (diameter, fov) in [(0.53_f32, 0.065_f32), (15., 0.6)] {
            let slope = (0.5 * diameter.to_radians()).tan();
            frame.pbr_passes[0].lights[0].data.source_radius = slope;
            frame.pbr_passes[0].camera.fov_y = fov;
            let image = draw(&mut frame, "angular diameter", &[]);
            let width = (0..WIDTH)
                .filter(|&x| pixel(&image, x, HEIGHT / 2)[0] > 200)
                .count();
            let expected = HEIGHT as f32 * slope / (0.5 * fov).tan();
            eprintln!("solar diameter {diameter}°: {width} px, expected {expected:.2}");
            assert!((width as f32 - expected).abs() <= 2.);
        }
        frame.pbr_passes[0].lights[0].data.source_radius = 0.;
        frame.pbr_passes[0].camera.fov_y = 1.6;
        frame.pbr_passes[0].camera.look_at = [0., 2., -1.];
        frame.pbr_passes[0].post_process.sky_atmosphere = false;
        let old = draw(&mut frame, "off", &[]);
        assert_ne!(top(&old), top(&day));

        // Verify the actual selected pass and pixels when a package lacks the
        // optional aerial pass, then when it predates the entire sky manifest.
        frame.pbr_passes[0].post_process = sky_settings();
        let sky = library
            .shaders
            .iter_mut()
            .find(|s| s.path == MANIFEST)
            .unwrap();
        sky.variants.retain(|p| p.role != "sky_aerial");
        for (expected, reference) in [("SkyBackground", &bare), ("Skybox", &old)] {
            if expected == "Skybox" {
                library.shaders.retain(|s| s.path != MANIFEST);
            }
            let mut fallback = PbrRenderer::default();
            fallback.set_lighting_path(LightingPath::Forward);
            fallback.set_rg_capture_mode(RgCaptureMode::Live);
            frame.number += 1;
            // SAFETY: only passes were removed from the same trusted built-ins.
            let shaders = unsafe { PbrShaders::embedded_native(&library) };
            assert!(fallback.draw(&mut device, shaders, &frame).unwrap());
            let graph =
                RgDebugSnapshot::decode_binary(fallback.last_rg_snapshot().unwrap()).unwrap();
            let names: Vec<_> = graph
                .passes
                .iter()
                .filter(|p| p.exec_order.is_some())
                .map(|p| p.name.as_str())
                .collect();
            for name in ["Skybox", "SkyBackground", "SkyAerialPerspective"] {
                assert_eq!(names.contains(&name), name == expected, "{names:?}");
            }
            for role in &ROLES[..3] {
                assert_eq!(
                    names.contains(role),
                    expected == "SkyBackground",
                    "{names:?}"
                );
            }
            let image = block_on(device.read_rgba(fallback.output(TargetId(1)).unwrap())).unwrap();
            let delta = image
                .iter()
                .zip(reference)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            eprintln!("{target:?} fallback {expected}, max RGBA delta {delta}");
            assert_eq!(image.len(), reference.len());
            assert!(delta <= 1);
        }
    }
}
