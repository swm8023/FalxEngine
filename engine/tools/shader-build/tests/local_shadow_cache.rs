//! Run with `cargo test --release --locked -p falx-shader-build --features city-gpu --test local_shadow_cache -- --ignored --nocapture`.
//! Compare actual PBR output to a warm renderer forced to rebuild the entire atlas.
#![cfg(all(windows, feature = "city-gpu"))]

use falx_runtime::{
    fileloader::{
        cooked::{LightData, LightKind},
        uid::builtin_uids,
    },
    foundation::{
        CameraPose, TargetId,
        math::{Mat4, Vec3},
        tasks::block_on,
    },
    profiler::{self, RenderingFrameCounts},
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
    BUILTIN_SYSTEM_SHADERS, ShaderCompileRequestV2, ShaderTarget, build_library_v2,
};
use std::{collections::BTreeMap, sync::Arc, time::Instant};

#[path = "common/shader_workspace.rs"]
mod shader_workspace;

const WIDTH: u32 = 256;
const HEIGHT: u32 = 128;
const TARGET: TargetId = TargetId(1);
const SAMPLES: usize = 32;
const WARMUP: usize = 4;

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

#[derive(Clone, Copy, Debug)]
enum Position {
    Left,
    Right,
    Outside,
    Removed,
}

fn scene(assets: &AssetStore, side: f32, position: Position) -> Frame {
    // An orthographic receiver fills the frame. Casters are shadow-only so that
    // neither a moving silhouette nor a change in primary draws can mask a failure.
    // Each light sees only its own cube. Keep the other page occupied throughout.
    let mut objects = vec![
        cube(assets, 1, Vec3::new(0., 0., -0.1), Vec3::new(15., 8., 0.2)),
        cube(assets, 2, Vec3::new(-side, 0., 2.), Vec3::splat(0.52)),
    ];
    let center = match position {
        Position::Left => Some(Vec3::new(side - 0.55, 0., 2.)),
        Position::Right => Some(Vec3::new(side + 0.55, 0., 2.)),
        Position::Outside => Some(Vec3::new(side, 10., 2.)),
        Position::Removed => None,
    };
    if let Some(p) = center {
        objects.push(cube(assets, 3, p, Vec3::splat(0.52)));
    }
    let local = |kind, x| PbrLight {
        model: Mat4::from_translation(Vec3::new(x, 0., 4.)),
        data: LightData {
            kind,
            intensity: 110.,
            range: 5.5,
            inner_cone: 0.5,
            outer_cone: 0.65,
            cast_shadow: true,
            ..Default::default()
        },
    };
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
            eye: [0., 0., 6.],
            look_at: [0.; 3],
            ..Default::default()
        },
        orthographic_height: Some(7.),
        exposure: 1.,
        shadow_map_size: 512,
        environment: Default::default(),
        global_params: Default::default(),
        custom_post_passes: Vec::new(),
        baked_light_occlusion: Default::default(),
        lights: vec![
            PbrLight {
                model: Mat4::IDENTITY,
                data: LightData {
                    intensity: 0.,
                    cast_shadow: false,
                    ..Default::default()
                },
            },
            local(LightKind::Point, -3.5),
            local(LightKind::Spot, 3.5),
        ],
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

struct Harness<'a> {
    device: WgpuDevice,
    shaders: PbrShaders<'a>,
    serial: u64,
    reference_key: u64,
}

struct Sample {
    frame: u64,
    counts: RenderingFrameCounts,
    sync_ns: u64,
}

impl Harness<'_> {
    fn submit(&mut self, renderer: &mut PbrRenderer, frame: &mut Frame, rebuild: bool) -> Sample {
        self.serial += 1;
        frame.number = self.serial;
        if rebuild {
            // A new identity fails Caster::bounded_motion_from without changing
            // geometry, transforms, lights, camera, shader or atlas allocation.
            // Alternate two warmed keys to avoid growing per-object storage.
            self.reference_key ^= 1;
            Arc::make_mut(&mut frame.pbr_passes[0].objects)[1].object_key = self.reference_key;
        }
        let start = Instant::now();
        assert!(
            renderer
                .draw(&mut self.device, self.shaders, frame)
                .unwrap()
        );
        let counts = self.device.last_submission_rendering_counts();
        let ticket = self.device.queue().submit(vec![]).unwrap();
        block_on(self.device.queue().wait(ticket)).unwrap();
        let sync_ns = start.elapsed().as_nanos() as u64;
        self.device.poll_profiler_gpu();
        Sample {
            frame: self.serial,
            counts,
            sync_ns,
        }
    }

    fn pixels(&self, renderer: &PbrRenderer) -> Vec<u8> {
        let rgba = block_on(self.device.read_rgba(renderer.output(TARGET).unwrap())).unwrap();
        assert_eq!(rgba.len(), (WIDTH * HEIGHT * 4) as usize);
        rgba
    }
}

// Verify the actual attachment operation. A full clear resets all seven assigned
// pages, including the five empty cube faces. A partial update uses Load.
fn shadow_load(renderer: &PbrRenderer) -> u8 {
    let graph = RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().unwrap()).unwrap();
    let atlas = graph
        .resources
        .iter()
        .find(|r| r.name == "ShadowAtlas")
        .unwrap();
    assert_eq!([atlas.width, atlas.height], [512, 768]);
    let Some(pass) = graph
        .passes
        .iter()
        .find(|p| p.name == "ShadowMap" && p.exec_order.is_some())
    else {
        return 0;
    };
    let depth = graph
        .accesses
        .iter()
        .find(|a| a.pass_id == pass.id && a.is_attachment && a.resource_id == atlas.id)
        .unwrap();
    assert_eq!(depth.store_op, 1);
    assert!(matches!(depth.load_op, 1 | 2));
    depth.load_op
}

// Wgpu records submitted geometry before the fence. Subtract the identical
// receiver-only submission. Each occupied page has one 12-triangle cube draw,
// each scissored page clear has one triangle, including vacated pages.
fn page_draws(counts: RenderingFrameCounts, base: RenderingFrameCounts) -> (u64, u64) {
    let draws = u64::from(counts.draw_calls - base.draw_calls);
    let triangles = counts.triangles - base.triangles;
    let occupied = (triangles - draws) / 11;
    let clears = draws - occupied;
    assert_eq!(triangles, occupied * 12 + clears);
    (clears, occupied)
}

fn delta(a: &[u8], b: &[u8]) -> u8 {
    a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap()
}

// Compare every pixel to a rebuilt atlas and every previous dark pixel to
// the uncovered receiver. Also require live shadow contrast on both halves.
fn check_pixels(
    rig: &mut Harness,
    assets: &AssetStore,
    label: &str,
    side: f32,
) -> RenderingFrameCounts {
    use Position::*;
    let mut cached = renderer(RgCaptureMode::Live);
    let mut full = renderer(RgCaptureMode::Live);
    let mut captures = Vec::new();
    let mut base = None;
    for (step, pos, load, partial_clears, drawn) in [
        ("seed", Left, 2, 0, 2),
        ("still", Left, 0, 0, 0),
        ("move", Right, 1, 1, 1),
        ("vacate", Outside, 1, 1, 0),
        ("return", Right, 1, 1, 1),
        ("delete", Removed, 2, 0, 1),
        ("empty_still", Removed, 0, 0, 0),
    ] {
        let mut frame = scene(assets, side, pos);
        let a = rig.submit(&mut cached, &mut frame, false);
        let b = rig.submit(&mut full, &mut frame, true);
        let got = rig.pixels(&cached);
        let reference = rig.pixels(&full);
        let different = got
            .chunks_exact(4)
            .zip(reference.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        let error = delta(&got, &reference);
        let actual = shadow_load(&cached);
        assert_eq!(shadow_load(&full), 2, "reference must clear all pages");
        if step == "still" {
            base = Some(a.counts);
        }
        if let Some(base) = base {
            let updates = page_draws(a.counts, base);
            let rebuilt = page_draws(b.counts, base);
            let pages = if actual == 2 { 7 } else { updates.0 };
            println!(
                "{label}/{step} load={actual} updated={pages}/7 geometry={} reference=7/7 geometry={} diff_pixels={different} max_rgba8_delta={error}",
                updates.1, rebuilt.1
            );
            assert_eq!(updates, (partial_clears, drawn), "{label}/{step}");
            assert_eq!(
                rebuilt,
                (
                    0,
                    if matches!(pos, Outside | Removed) {
                        1
                    } else {
                        2
                    }
                )
            );
        }
        assert_eq!(actual, load, "{label}/{step}");
        assert_eq!(different, 0, "{label}/{step} max RGBA8 error {error}");
        captures.push(got);
    }
    let [seed, still, moved, outside, returned, removed, empty] = captures.as_slice() else {
        unreachable!()
    };
    assert_eq!(delta(seed, still), 0);
    assert_eq!(delta(moved, returned), 0);
    assert_eq!(delta(outside, removed), 0);
    assert_eq!(delta(empty, removed), 0);

    // A constant but never-visible second shadow would be a false positive.
    let mut clear = scene(assets, side, Removed);
    Arc::make_mut(&mut clear.pbr_passes[0].objects)[1].cast_shadow = false;
    rig.submit(&mut cached, &mut clear, false);
    let unblocked = rig.pixels(&cached);
    let mut retained = 0;
    let mut old = 0;
    let mut new = 0;
    let mut stale = 0;
    let mut other_changes = 0;
    for (i, ((a, b), c)) in still
        .chunks_exact(4)
        .zip(moved.chunks_exact(4))
        .zip(removed.chunks_exact(4))
        .enumerate()
    {
        if (i % (WIDTH as usize) < WIDTH as usize / 2) != (side < 0.) {
            other_changes += usize::from(a != b || a != c);
            retained += usize::from(unblocked[i * 4].saturating_sub(c[0]) >= 12);
            continue;
        }
        // The two silhouettes are deliberately disjoint. Compare to the
        // unobstructed value at the same pixel (falloff varies across the wall).
        if c[0].saturating_sub(a[0]) >= 12 {
            old += 1;
            stale += usize::from(b != c);
        }
        new += usize::from(c[0].saturating_sub(b[0]) >= 12);
    }
    println!(
        "{label} shadow_pixels_before={old} after={new} stale={stale} retained={retained} untouched_half_changes={other_changes}"
    );
    assert!(
        old >= 64 && new >= 64 && retained >= 64,
        "both shadows must be visible"
    );
    assert_eq!((stale, other_changes), (0, 0));
    base.unwrap()
}

fn renderer(capture: RgCaptureMode) -> PbrRenderer {
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(LightingPath::Forward);
    renderer.set_rg_capture_mode(capture);
    renderer
}

// Durations are differences of hardware timestamps within each submission.
// The profiler's approximate CPU/GPU clock alignment cancels in these spans.
#[derive(Default)]
struct GpuTimes {
    frame: BTreeMap<u64, u64>,
    shadow: BTreeMap<u64, u64>,
}

fn timings() -> GpuTimes {
    use profiler::ProfilerChunkPayload as Payload;
    let mut names = BTreeMap::new();
    let mut times = GpuTimes::default();
    for chunk in profiler::drain_chunks() {
        let strings = match profiler::decode_chunk(&chunk).unwrap().0.payload {
            Payload::SessionHeader(h) => h.metadata.strings,
            Payload::MetadataDelta(d) => d.strings,
            Payload::EventBatch(b) => {
                for f in b.frames {
                    if f.flags & profiler::FRAME_FLAG_HAS_GPU != 0 {
                        times
                            .frame
                            .insert(f.frame_id, f.gpu_end_ns - f.gpu_start_ns);
                    }
                }
                for s in b.gpu_scopes {
                    assert_eq!(s.flags & profiler::GPU_SCOPE_FLAG_TIMING_MISSING, 0);
                    if names[&s.name_str] == "ShadowMap" {
                        assert_eq!(s.flags & profiler::GPU_SCOPE_FLAG_MERGED_GROUP, 0);
                        assert!(
                            times
                                .shadow
                                .insert(s.frame_id, s.end_ns - s.start_ns)
                                .is_none()
                        );
                    }
                }
                continue;
            }
            _ => continue,
        };
        names.extend(strings.into_iter().map(|s| (s.id, s.text)));
    }
    times
}

fn percentiles(mut ns: Vec<u64>) -> String {
    if ns.is_empty() {
        return "n/a".into();
    }
    assert_eq!(ns.len(), SAMPLES);
    ns.sort_unstable();
    let us = |p: usize| ns[(ns.len() * p).div_ceil(100) - 1] as f64 / 1000.;
    format!("{:.3}/{:.3}", us(50), us(95))
}

fn measure(
    rig: &mut Harness,
    assets: &AssetStore,
    label: &str,
    side: f32,
    base: RenderingFrameCounts,
    moving: bool,
) {
    let mut cached = renderer(RgCaptureMode::Off);
    let mut full = renderer(RgCaptureMode::Off);
    let mut pairs = Vec::new();
    let frames = [
        scene(assets, side, Position::Left),
        scene(assets, side, Position::Right),
    ];
    // Interleave both warm paths on the same device. Frame construction,
    // graph debug capture and color readback are outside the timed interval.
    for i in 0..WARMUP + SAMPLES {
        if i == WARMUP {
            profiler::start_session(profiler::CAT_GPU);
        }
        let mut frame = frames[usize::from(moving && i % 2 == 1)].clone();
        let a = rig.submit(&mut cached, &mut frame, false);
        let b = rig.submit(&mut full, &mut frame, true);
        if i >= WARMUP {
            assert_eq!(
                page_draws(a.counts, base),
                if moving { (1, 1) } else { (0, 0) }
            );
            assert_eq!(page_draws(b.counts, base), (0, 2));
            pairs.push([a, b]);
        }
    }
    profiler::stop_session(profiler::SessionEndReason::Stopped);
    let times = timings();
    let phase = if moving { "switch" } else { "still" };
    for (idx, path) in ["cached", "rebuild"].into_iter().enumerate() {
        let samples = || pairs.iter().map(|p| &p[idx]);
        let sync = percentiles(samples().map(|s| s.sync_ns).collect());
        let gpu = |values: &BTreeMap<u64, u64>, expected| {
            let ns: Vec<_> = samples()
                .filter_map(|s| values.get(&s.frame).copied())
                .collect();
            assert_eq!(
                ns.len(),
                if expected && rig.device.timestamp_query_supported() {
                    SAMPLES
                } else {
                    0
                },
                "{label}/{phase}/{path} timestamp coverage"
            );
            percentiles(ns)
        };
        let frame = gpu(&times.frame, true);
        let shadow = gpu(&times.shadow, moving || idx == 1);
        println!(
            "{label}/{phase}/{path} n={SAMPLES} P50/P95 us GPU_frame={frame} GPU_ShadowMap={shadow} CPU_draw_and_wait={sync}"
        );
    }
}

// Only the distance reference changes. The caster is excluded from the
// primary layer and the geometry, lights and camera stay in the same place.
// Use the known tier, never the observed selection, to build the oracle.
fn check_driven_pages(rig: &mut Harness<'_>, assets: &AssetStore, label: &str, side: f32) {
    use falx_runtime::{
        fileloader::uid::AssetUid,
        render::{
            driven::{
                SubmissionMode,
                clusters::ClusterOptions,
                lod::{DrawTier, Payload},
            },
            scene_draw::CullViewKind,
        },
    };
    let mut short = fallback_cube_mesh();
    for v in &mut short.vertices {
        v.position[1] *= 0.45;
    }
    let far = assets.upsert_mesh(
        AssetUid::deterministic("driven", "short-caster"),
        Arc::new(short),
    );
    let mut cached = renderer(RgCaptureMode::Live);
    let mut full = renderer(RgCaptureMode::Live);
    for r in [&mut cached, &mut full] {
        r.set_lighting_path(LightingPath::Deferred);
        r.set_depth_capture(true);
    }
    assert!(cached.set_submission_mode(SubmissionMode::Gpu));
    cached.set_cluster_options(ClusterOptions {
        enabled: true,
        ..Default::default()
    });
    let mut previous: Option<Vec<u8>> = None;
    for (step, (distance, ready, expected)) in [
        (100., true, Some(0u8)),
        (110., true, Some(0)),
        (111., true, Some(1)),
        (105., true, Some(1)),
        (100., false, Some(1)),
        (100., true, Some(0)),
        (100., true, None),
    ]
    .into_iter()
    .enumerate()
    {
        let mut frame = scene(
            assets,
            side,
            if expected.is_some() {
                Position::Left
            } else {
                Position::Removed
            },
        );
        let mut reference = frame.clone();
        if let Some(level) = expected {
            let item = &mut Arc::make_mut(&mut frame.pbr_passes[0].objects)[2];
            let meshes = [item.mesh, far];
            Arc::make_mut(&mut reference.pbr_passes[0].objects)[2].mesh = meshes[level as usize];
            if !ready {
                item.mesh = far;
            }
            item.source.model = 33;
            item.source.center = Some(Vec3::Z * (6. - distance));
            item.source.payload = Some(Arc::new(Payload {
                revision: 7,
                entry: 1,
                max_range: 300.,
                distance_scale: 1.,
                tiers: meshes
                    .iter()
                    .enumerate()
                    .map(|(i, mesh)| DrawTier {
                        level: i as u8,
                        geometry: mesh.uid,
                        ready: ready || i == 1,
                        materials: Arc::from([Some(builtin_uids::default_material())]),
                        enter_sq: if i == 0 { 10000. } else { 40000. },
                        exit_sq: if i == 0 { 12100. } else { 48400. },
                    })
                    .collect(),
            }));
        }
        rig.submit(&mut cached, &mut frame, false);
        let report = block_on(cached.submission_report(&rig.device)).unwrap();
        assert_eq!(report.actual, SubmissionMode::Gpu);
        assert!(report.fallback.is_none());
        let tier = report
            .selections
            .iter()
            .find(|(id, _)| id.object == 3)
            .map(|(_, x)| *x);
        assert_eq!(tier, expected.map(Some), "{label}/{step} selection");
        assert_eq!(report.main_shading(1).triangles, 12);
        let shadow_draws: u64 = report
            .passes
            .iter()
            .filter(|p| matches!(p.view, CullViewKind::ShadowTile(_)))
            .map(|p| p.indirect.nonempty)
            .sum();
        let load = shadow_load(&cached);
        rig.submit(&mut full, &mut reference, true);
        assert_eq!(shadow_load(&full), 2);
        let read = |renderer: &PbrRenderer| {
            block_on(renderer.submitted_depth_samples(&rig.device, 1))
                .unwrap()
                .unwrap()
        };
        let (depth, atlas) = read(&cached);
        let (ref_depth, ref_atlas) = read(&full);
        assert!(depth == ref_depth);
        assert_eq!(atlas.len(), 512 * 768 * 4);
        assert_eq!(atlas.len(), ref_atlas.len());
        // 512x512 sun reservation, then four 128x128 faces per row.
        let mut changed = Vec::new();
        for page in 0..7 {
            let mut diff = false;
            for y in 0..128 {
                let start = ((512 + (page / 4) * 128 + y) * 512 + (page % 4) * 128) * 4;
                let row = start..start + 128 * 4;
                assert!(
                    atlas[row.clone()] == ref_atlas[row.clone()],
                    "{label}/{step} page {page}"
                );
                if let Some(old) = previous.as_deref() {
                    diff |= atlas[row.clone()] != old[row];
                }
            }
            if diff {
                changed.push(page);
            }
        }
        assert!(atlas == ref_atlas);
        assert_eq!(delta(&rig.pixels(&cached), &rig.pixels(&full)), 0);
        println!(
            "DRIVEN_PAGES {label}/{step} distance={distance} tier={expected:?} load={load} changed={changed:?} indirect={shadow_draws}"
        );
        if matches!(step, 2 | 5 | 6) {
            assert_eq!(changed.len(), 1);
            assert_ne!(load, 0);
            if expected.is_some() {
                assert!(shadow_draws > 0);
            }
        } else {
            assert!(changed.is_empty());
        }
        previous = Some(atlas);
    }
}

#[test]
#[ignore = "requires a Windows Vulkan adapter and built-in shader sources"]
fn local_shadow_cache_matches_full_redraw() {
    let root = shader_workspace::prepare("local-shadow");
    let requests: Vec<_> = [
        "engine/surface/lit.shader.toml",
        "engine/surface/unlit.shader.toml",
    ]
    .into_iter()
    .chain(BUILTIN_SYSTEM_SHADERS.iter().copied())
    .map(|path| {
        let mut request = ShaderCompileRequestV2::default_only(path);
        request.platform = Some("vulkan".into());
        request
    })
    .collect();
    let library = build_library_v2(
        &root,
        &Default::default(),
        &requests,
        ShaderTarget::Vulkan,
        false,
    )
    .unwrap();
    let mut rig = Harness {
        device: block_on(WgpuDevice::vulkan_headless()).unwrap(),
        // SAFETY: trusted built-in shaders compiled and reflected above.
        shaders: unsafe { PbrShaders::embedded_native(&library) },
        serial: 0,
        reference_key: 4,
    };
    println!(
        "Vulkan {} timestamps={} viewport={WIDTH}x{HEIGHT} atlas=512x768 warmup={WARMUP}",
        rig.device.adapter_name(),
        rig.device.timestamp_query_supported()
    );
    let assets = AssetStore::default();
    assets.upsert_mesh(builtin_uids::cube_mesh(), Arc::new(fallback_cube_mesh()));
    for (label, side) in [("point", -3.5), ("spot", 3.5)] {
        let base = check_pixels(&mut rig, &assets, label, side);
        for moving in [false, true] {
            measure(&mut rig, &assets, label, side, base, moving);
        }
        check_driven_pages(&mut rig, &assets, label, side);
    }
}
