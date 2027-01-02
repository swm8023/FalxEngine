//! Real engine, native shader libraries and RGBA8 readback. Run with
//! cargo test --release --locked -p falx-shader-build --features city-gpu --test csm -- --ignored --nocapture --test-threads=1
#![cfg(all(windows, feature = "city-gpu"))]

use falx_runtime::{
    fileloader::{
        cooked::{LightData, LightKind},
        shader::VariantValue,
        shader_v2::ShaderLibraryV2,
        uid::builtin_uids,
    },
    foundation::{
        CameraPose, TargetId,
        math::{Mat4, Vec3},
        tasks::block_on,
    },
    render::{
        Frame, RenderTarget, TargetKind,
        graph::{RgCaptureMode, RgDebugSnapshot},
        pbr::{LightingPath, PbrDrawItem, PbrLight, PbrPass, PbrRenderer, PbrShaders},
    },
    rhi::gpu::Device,
    scene::{AssetStore, assets::fallback_cube_mesh},
    wgpu_backend::WgpuDevice,
};
use falx_shader_build::{
    BUILTIN_SYSTEM_SHADERS, ProjectSources, ShaderCompileRequestV2, ShaderTarget,
    v2::{ShaderModules, compile_prepared_shader, prepare_shader},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

const WIDTH: u32 = 256;
const HEIGHT: u32 = 128;
const TARGET: TargetId = TargetId(1);

fn cube(assets: &AssetStore, key: u64, center: Vec3, size: Vec3) -> PbrDrawItem {
    let model = Mat4::from_translation(center) * Mat4::from_scale(size);
    PbrDrawItem {
        source: Default::default(),
        object_key: key,
        model,
        normal_to_world: model.inverse().transpose(),
        mesh: assets.mesh_handle(builtin_uids::cube_mesh()),
        materials: vec![Some(
            assets.material_handle(builtin_uids::default_material()),
        )],
        cast_shadow: key != 1,
        receive_shadow: key == 1,
        render_layer_mask: if key == 1 { 1 } else { 2 },
        world_center: center.to_array(),
        world_extent: (size * 0.5).to_array(),
        bounds_valid: true,
        skin: None,
        skin_mode: Default::default(),
        morph: None,
        lightmap: None,
        reflection_plane: None,
        custom_data: [[0.; 4]; 2],
    }
}

// Sun, point and spot contribute to different channels. Only layer 1 is
// camera-visible. A change of shadow cannot be mistaken for moving geometry.
fn scene(assets: &AssetStore, depth: f32, caster_x: f32, mixed: bool) -> Frame {
    let mut objects = vec![
        cube(
            assets,
            1,
            Vec3::new(0., 0., -depth - 0.125),
            Vec3::new(40., 20., 0.25),
        ),
        cube(
            assets,
            2,
            Vec3::new(caster_x, 0., -depth + 8.),
            Vec3::splat(2.5),
        ),
    ];
    let mut lights = vec![PbrLight {
        model: Mat4::IDENTITY,
        data: LightData {
            color: [1., 0., 0.],
            intensity: 2.,
            ..Default::default()
        },
    }];
    if mixed {
        for (key, kind, x, color) in [
            (3, LightKind::Point, -5., [0., 1., 0.]),
            (4, LightKind::Spot, 5., [0., 0., 1.]),
        ] {
            objects.push(cube(
                assets,
                key,
                Vec3::new(x, 0., -depth + 2.),
                Vec3::splat(0.9),
            ));
            lights.push(PbrLight {
                model: Mat4::from_translation(Vec3::new(x, 0., -depth + 4.)),
                data: LightData {
                    kind,
                    color,
                    intensity: 110.,
                    range: 5.5,
                    inner_cone: 0.5,
                    outer_cone: 0.65,
                    ..Default::default()
                },
            });
        }
    }
    let mut pass = PbrPass {
        source_scale: 1.,
        ranges: None,
        view_layers: Default::default(),
        post_process: Default::default(),
        view_key: 1,
        dt: 0.,
        target: RenderTarget {
            id: TARGET,
            kind: TargetKind::Texture,
            width: WIDTH,
            height: HEIGHT,
        },
        clear: [0., 0., 0., 1.],
        camera: CameraPose {
            eye: [0.; 3],
            look_at: [0., 0., -1.],
            fov_y: 0.16,
            far: 200.,
            ..Default::default()
        },
        orthographic_height: Some(8.),
        exposure: 1.,
        shadow_map_size: 512,
        environment: Default::default(),
        global_params: Default::default(),
        custom_post_passes: Vec::new(),
        baked_light_occlusion: Default::default(),
        lights,
        objects: objects.into(),
        assets: assets.clone(),
    };
    pass.view_layers.primary = 1;
    pass.view_layers.shadow = 2;
    Frame {
        pbr_passes: vec![pass],
        ..Default::default()
    }
}

struct Output {
    pixels: Vec<u8>,
    graph: RgDebugSnapshot,
}

impl Output {
    fn pass(&self, name: &str) -> bool {
        self.graph
            .passes
            .iter()
            .any(|p| p.name == name && p.exec_order.is_some())
    }

    fn red(&self) -> u8 {
        self.pixels[((HEIGHT / 2 * WIDTH + WIDTH / 2) * 4) as usize]
    }

    fn delta(&self, other: &Self) -> u8 {
        self.pixels
            .iter()
            .zip(&other.pixels)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap()
    }

    fn darkened(&self, reference: &Self, channel: usize) -> usize {
        self.pixels
            .chunks_exact(4)
            .zip(reference.pixels.chunks_exact(4))
            .filter(|(a, b)| b[channel].saturating_sub(a[channel]) > 12)
            .count()
    }
}

struct Rig {
    device: WgpuDevice,
    renderer: PbrRenderer,
    serial: u64,
}

impl Rig {
    fn draw(&mut self, shaders: PbrShaders<'_>, mut frame: Frame, levels: u8) -> Output {
        self.serial += 1;
        frame.number = self.serial;
        assert!(
            self.renderer
                .draw(&mut self.device, shaders, &frame)
                .unwrap()
        );
        assert_eq!(self.renderer.active_sun_cascades(1), levels);
        let graph =
            RgDebugSnapshot::decode_binary(self.renderer.last_rg_snapshot().unwrap()).unwrap();
        let pixels =
            block_on(self.device.read_rgba(self.renderer.output(TARGET).unwrap())).unwrap();
        assert_eq!(pixels.len(), (WIDTH * HEIGHT * 4) as usize);
        Output { pixels, graph }
    }
}

fn mixed_receivers(rig: &mut Rig, shaders: PbrShaders<'_>, assets: &AssetStore) {
    for (path, ortho, radius) in [
        (LightingPath::Forward, true, 0.),
        (LightingPath::TiledForward, false, 0.015),
        (LightingPath::DeferredPrimary, true, 0.015),
        (LightingPath::Deferred, false, 0.),
    ] {
        rig.renderer.set_lighting_path(path);
        let frame = |x| {
            let mut f = scene(assets, 80., x, true);
            f.pbr_passes[0].lights[0].data.source_radius = radius;
            if !ortho {
                f.pbr_passes[0].orthographic_height = None;
            }
            f
        };
        let mut empty = frame(0.);
        for l in &mut empty.pbr_passes[0].lights {
            l.data.cast_shadow = false;
        }
        let lit = rig.draw(shaders, empty, 0);
        rig.renderer.set_sun_cascades(1, 100., 0.2).unwrap();
        let single = rig.draw(shaders, frame(0.), 1);
        rig.renderer.set_sun_cascades(2, 100., 0.2).unwrap();
        let two = rig.draw(shaders, frame(0.), 2);
        rig.renderer.set_sun_cascades(4, 100., 0.2).unwrap();
        let four = rig.draw(shaders, frame(0.), 4);
        let still = rig.draw(shaders, frame(0.), 4);
        let moved = rig.draw(shaders, frame(3.), 4);
        let gone = rig.draw(shaders, frame(600.), 4);
        let back = rig.draw(shaders, frame(0.), 4);
        let counts = [0, 1, 2].map(|c| four.darkened(&lit, c));
        println!(
            "{path:?} ortho={ortho} radius={radius} darkened RGB={counts:?} center single/2/4/moved/gone={:?} cache/return max delta={:?}",
            [single.red(), two.red(), four.red(), moved.red(), gone.red()],
            [still.delta(&four), back.delta(&four)]
        );
        assert_eq!(
            four.pass("TiledLighting"),
            matches!(path, LightingPath::Deferred | LightingPath::DeferredPrimary)
        );
        assert!(counts.into_iter().all(|n| n >= 40));
        assert!(single.red().saturating_sub(two.red()) > 20);
        assert!(single.red().saturating_sub(four.red()) > 20);
        assert!(single.red().abs_diff(moved.red()) <= 1 && single.red().abs_diff(gone.red()) <= 1);
        assert!(!still.pass("ShadowMap") && moved.pass("ShadowMap") && gone.pass("ShadowMap"));
        assert_eq!((still.delta(&four), back.delta(&four)), (0, 0));
        for ch in [1, 2] {
            assert!(single.darkened(&lit, ch) >= 40);
            assert_eq!(single.darkened(&lit, ch), four.darkened(&lit, ch));
        }
    }
}

fn overlap(rig: &mut Rig, shaders: PbrShaders<'_>, assets: &AssetStore) {
    rig.renderer.set_lighting_path(LightingPath::Forward);
    rig.renderer.set_sun_cascades(4, 64., 0.25).unwrap();
    // Orthographic slices end at 16/32/48/64 m. Their lateral footprint
    // stays constant as we move the wall and its caster together in depth.
    let mut draw = |z| {
        let mut f = scene(assets, z, 0., false);
        let p = &mut f.pbr_passes[0];
        p.camera.near = 0.04;
        p.orthographic_height = Some(6.);
        rig.draw(shaders, f, 4)
    };
    let first = draw(12.);
    let middle = draw(14.);
    let second = draw(16.1);
    let mut between = 0;
    let mut overshoot = 0;
    for ((a, b), m) in first
        .pixels
        .iter()
        .zip(&second.pixels)
        .zip(&middle.pixels)
        .step_by(4)
    {
        let (lo, hi) = ((*a).min(*b), (*a).max(*b));
        between += usize::from(m.saturating_sub(lo) > 2 && hi.saturating_sub(*m) > 2);
        overshoot += usize::from(lo.saturating_sub(*m) > 2 || m.saturating_sub(hi) > 2);
    }
    let samples = [
        12., 14., 16.1, 31., 32.1, 47., 48.1, 59.9, 61., 62., 63., 64.2,
    ]
    .map(|z| draw(z).red());
    println!("overlap edge pixels={between} overshoots={overshoot} center={samples:?}");
    assert!(
        between > 20,
        "both levels must contribute inside the overlap"
    );
    assert_eq!(overshoot, 0);
    assert!(samples[..8].iter().all(|x| x.abs_diff(samples[0]) < 3));
    assert!(samples[7..].windows(2).all(|v| v[0] < v[1]));
}

fn fog_and_mirror(rig: &mut Rig, shaders: PbrShaders<'_>, assets: &AssetStore) {
    rig.renderer.set_sun_cascades(4, 100., 0.15).unwrap();
    // Changing the number of rows below local pages must preserve local
    // in-scattering, including against a wall lit by the same two lamps.
    let mut local = scene(assets, 80., 0., true);
    let p = &mut local.pbr_passes[0];
    Arc::make_mut(&mut p.objects)[0].receive_shadow = false;
    p.post_process.fog = true;
    p.post_process.fog_density = 0.015;
    p.post_process.fog_distance = 100.;
    p.post_process.fog_local = 3.;
    p.post_process.fog_sun = 0.;
    let wall_four = rig.draw(shaders, local.clone(), 4);
    rig.renderer.set_sun_cascades(1, 100., 0.15).unwrap();
    let wall_one = rig.draw(shaders, local.clone(), 1);
    local.pbr_passes[0].post_process.fog_local = 0.;
    let wall_off = rig.draw(shaders, local.clone(), 1);
    let max_gain = |on: &Output, off: &Output, ch: usize| {
        on.pixels
            .iter()
            .zip(&off.pixels)
            .skip(ch)
            .step_by(4)
            .map(|(a, b)| a.saturating_sub(*b))
            .max()
            .unwrap()
    };
    let wall_gains = [1, 2].map(|ch| max_gain(&wall_four, &wall_off, ch));
    println!(
        "lit wall fog peak gains={wall_gains:?} single/4 delta={}",
        wall_one.delta(&wall_four)
    );
    assert_eq!(wall_one.delta(&wall_four), 0);
    assert!(wall_gains.into_iter().all(|x| x > 0));

    // Isolate scattering from direct light: move both lamps and occluders
    // 20 m toward the camera, well outside their 5.5 m reach of the wall.
    let p = &mut local.pbr_passes[0];
    p.post_process.fog_color = [0.; 3];
    p.post_process.fog_anisotropy = 0.;
    p.post_process.fog_local = 3.;
    for light in &mut p.lights[1..] {
        light.model.w_axis.z += 20.;
    }
    for obj in &mut Arc::make_mut(&mut p.objects)[2..] {
        obj.model.w_axis.z += 20.;
        obj.world_center[2] += 20.;
    }
    let single = rig.draw(shaders, local.clone(), 1);
    rig.renderer.set_sun_cascades(4, 100., 0.15).unwrap();
    let four = rig.draw(shaders, local.clone(), 4);
    for obj in &mut Arc::make_mut(&mut local.pbr_passes[0].objects)[2..] {
        obj.cast_shadow = false;
    }
    let clear = rig.draw(shaders, local.clone(), 4);
    let shadow = [1, 2].map(|ch| max_gain(&clear, &four, ch));
    local.pbr_passes[0].post_process.fog_local = 0.;
    let off = rig.draw(shaders, local, 4);
    let gains = [1, 2].map(|ch| off.darkened(&four, ch));
    println!(
        "local fog point/spot gains={gains:?} peak shadow={shadow:?} single/4 delta={}",
        single.delta(&four)
    );
    assert!(four.pass("FogLocalScatter") && gains.into_iter().all(|n| n > 10));
    assert!(shadow.into_iter().all(|peak| peak > 0));
    assert_eq!(single.delta(&four), 0);
    for ortho in [true, false] {
        let mut f = scene(assets, 80., 0., false);
        let p = &mut f.pbr_passes[0];
        if !ortho {
            p.orthographic_height = None;
        }
        // Isolate scattering: disable shadow reception on the only visible
        // surface. A caster 320 m behind the eye must still shadow the ray.
        let objects = Arc::make_mut(&mut p.objects);
        objects[0].receive_shadow = false;
        objects[1] = cube(assets, 2, Vec3::new(0., 0., 320.), Vec3::splat(5.));
        p.post_process.fog = true;
        p.post_process.fog_density = 0.025;
        p.post_process.fog_sun = 3.;
        p.post_process.fog_distance = 100.;
        p.post_process.fog_anisotropy = 0.;
        p.post_process.dust_intensity = 0.01;
        let dark = rig.draw(shaders, f.clone(), 4);
        Arc::make_mut(&mut f.pbr_passes[0].objects)[1].cast_shadow = false;
        let lit = rig.draw(shaders, f, 4);
        println!(
            "fog ortho={ortho} center shadow/lit={}/{}",
            dark.red(),
            lit.red()
        );
        assert!(dark.pass("FogScatter") && lit.red().saturating_sub(dark.red()) > 10);
    }
    // The reflected object has no primary visibility. Its back is toward
    // the reflected eye and the sun. The caster is invisible in both cameras.
    for (path, name) in [
        (LightingPath::DeferredPrimary, "PlanarOpaque_0"),
        (LightingPath::Deferred, "PlanarLighting_0"),
    ] {
        rig.renderer.set_lighting_path(path);
        let mut f = scene(assets, 80., 0., false);
        let p = &mut f.pbr_passes[0];
        p.view_layers.reflection = 2;
        p.view_layers.shadow = 4;
        p.lights[0].model = Mat4::from_rotation_y(std::f32::consts::PI);
        p.lights[0].data.intensity = 8.;
        let mut objects = p.objects.to_vec();
        objects[0].reflection_plane = Some([0., 0., 1., -0.5]);
        objects[0].receive_shadow = false;
        objects[1] = cube(assets, 2, Vec3::new(0., 0., -77.), Vec3::splat(2.));
        objects[1].render_layer_mask = 4;
        let mut reflected = cube(assets, 3, Vec3::new(0., 0., -71.), Vec3::splat(5.));
        reflected.cast_shadow = false;
        reflected.receive_shadow = true;
        objects.push(reflected);
        p.objects = objects.into();
        let dark = rig.draw(shaders, f.clone(), 4);
        Arc::make_mut(&mut f.pbr_passes[0].objects)[1].cast_shadow = false;
        let lit = rig.draw(shaders, f, 4);
        println!(
            "mirror {path:?} active={} shadow delta={}",
            dark.pass(name),
            dark.delta(&lit)
        );
        assert!(dark.pass(name) && dark.delta(&lit) > 0);
    }
}

const LIT: &str = "engine/surface/lit.shader.toml";

fn compile(target: ShaderTarget, root: &Path, cache: &Path) -> (ShaderLibraryV2, ShaderLibraryV2) {
    let mut lib = ShaderLibraryV2::default();
    let sources = ProjectSources::new();
    let modules = ShaderModules::new(root, &sources).unwrap();
    let compile = |path: &str, modules: &ShaderModules| {
        let mut req = ShaderCompileRequestV2::default_only(path);
        req.platform = Some(
            if target == ShaderTarget::Vulkan {
                "vulkan"
            } else {
                "dx12"
            }
            .into(),
        );
        if path == LIT {
            req.variant_sets
                .push([("USE_PLANAR_CLIP".into(), VariantValue::Bool(true))].into());
        }
        let input = prepare_shader(root, &sources, &req).unwrap();
        compile_prepared_shader(
            cache,
            modules,
            input,
            &req,
            target,
            None,
            &Default::default(),
        )
        .unwrap()
    };
    for path in [LIT, "engine/surface/unlit.shader.toml"]
        .into_iter()
        .chain(BUILTIN_SYSTEM_SHADERS.iter().copied())
    {
        let program = compile(path, &modules);
        lib.upsert_shader(program.entry, &program.blobs, None)
            .unwrap();
    }
    // Allow an exact pre-CSM snapshot of the two changed surface includes.
    // Without one, a zero-initialized private value forces the single-level
    // branch while still compiling the native program with the old slots.
    let old_sources = if let Some(dir) = std::env::var_os("FALX_CSM_LEGACY_INCLUDE") {
        println!("pre-CSM surface includes from {dir:?}");
        ["scene_common.wesl", "lighting.wesl"]
            .map(|file| {
                (
                    format!("engine/{file}"),
                    std::fs::read(Path::new(&dir).join(file)).unwrap(),
                )
            })
            .into()
    } else {
        let old_common =
            std::fs::read_to_string(root.join("engine/assets/shaders/include/scene_common.wesl"))
                .unwrap()
                .replace(
                    "@group(0) @binding(23) public var<uniform> sun_cascades",
                    "public var<private> sun_cascades",
                );
        [("engine/scene_common.wesl".into(), old_common.into_bytes())].into()
    };
    let old = compile(LIT, &ShaderModules::new(root, &old_sources).unwrap());
    assert!(
        old.entry
            .variants
            .iter()
            .all(|v| v.bindings.iter().all(|b| b.name != "sun_cascades"))
    );
    let mut legacy = lib.clone();
    legacy.upsert_shader(old.entry, &old.blobs, None).unwrap();
    (
        lib,
        ShaderLibraryV2::decode(&legacy.encode().unwrap()).unwrap(),
    )
}

fn run(target: ShaderTarget) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    let parent = root.join("build/verification");
    std::fs::create_dir_all(&parent).unwrap();
    let cache = parent.join(format!("csm-gpu-{target:?}-{}", std::process::id()));
    std::fs::create_dir(&cache).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    let cache = Cleanup(cache);
    let (lib, old) = compile(target, &root, &cache.0);
    // SAFETY: trusted shaders emitted with matching native reflection above.
    let (shaders, legacy) = unsafe {
        (
            PbrShaders::embedded_native(&lib),
            PbrShaders::embedded_native(&old),
        )
    };
    let device = match target {
        ShaderTarget::Vulkan => block_on(WgpuDevice::vulkan_headless()).unwrap(),
        // SAFETY: no surface or borrowed window handles.
        ShaderTarget::Dx12 => block_on(unsafe { WgpuDevice::dx12(None) }).unwrap(),
        _ => unreachable!(),
    };
    println!(
        "{target:?} {} RGBA8 {WIDTH}x{HEIGHT}",
        device.adapter_name()
    );
    let assets = AssetStore::default();
    assets.upsert_mesh(builtin_uids::cube_mesh(), Arc::new(fallback_cube_mesh()));
    let mut rig = Rig {
        device,
        renderer: PbrRenderer::default(),
        serial: 0,
    };
    rig.renderer.set_rg_capture_mode(RgCaptureMode::Live);
    rig.renderer.set_lighting_path(LightingPath::Forward);
    let f = scene(&assets, 10., 0., true);
    let initial = rig.draw(shaders, f.clone(), 1);
    rig.renderer.set_sun_cascades(4, 100., 0.2).unwrap();
    let old = rig.draw(legacy, f.clone(), 1);
    let _ = rig.draw(shaders, f.clone(), 4);
    rig.renderer.set_sun_cascades(1, 100., 0.2).unwrap();
    let restored = rig.draw(shaders, f, 1);
    println!(
        "legacy/explicit single max delta={:?}",
        [initial.delta(&old), initial.delta(&restored)]
    );
    assert_eq!((initial.delta(&old), initial.delta(&restored)), (0, 0));
    mixed_receivers(&mut rig, shaders, &assets);
    // Simulate a deferred-only opaque package with the real native stages.
    let mut stripped = lib.clone();
    for s in &mut stripped.shaders {
        s.variants.retain(|v| v.pass != "forward");
    }
    // SAFETY: only whole variants removed from the trusted library above.
    let lean = unsafe { PbrShaders::embedded_native(&stripped) };
    let f = scene(&assets, 80., 0., true);
    let full = rig.draw(shaders, f.clone(), 4);
    let slim = rig.draw(lean, f, 4);
    println!("deferred-only max delta={}", full.delta(&slim));
    assert!(slim.pass("TiledLighting"));
    assert_eq!(full.delta(&slim), 0);
    overlap(&mut rig, shaders, &assets);
    fog_and_mirror(&mut rig, shaders, &assets);
}

#[test]
#[ignore = "requires Windows Vulkan and built-in shader sources"]
fn csm_vulkan_pixels() {
    run(ShaderTarget::Vulkan);
}

#[test]
#[ignore = "requires Windows DX12, DXC and built-in shader sources"]
fn csm_dx12_pixels() {
    run(ShaderTarget::Dx12);
}
