//! Explicitly opt-in real project check. Never scan the user's source project:
//! registry refresh and derived assets belong to the isolated verification copy.
use super::{Target, project_assets};
use falx_runtime::{
    application::Application,
    foundation::{TargetId, tasks::block_on},
    render::{
        Frame, TargetKind,
        driven::{SubmissionMode, clusters::ClusterOptions},
        pbr::{LightingPath, PbrRenderer, PbrShaders},
    },
    rhi::gpu::Device,
    wgpu_backend::WgpuDevice,
};
use std::{path::Path, time::Instant};

fn drain(device: &WgpuDevice) {
    let end = device.queue().submit(Vec::new()).unwrap();
    block_on(device.queue().wait(end)).unwrap();
    device.check().unwrap();
}

fn fixed_frame(app: &mut Application) -> Frame {
    let mut frame = app.frame(1. / 60.).unwrap();
    assert_eq!(frame.pbr_passes.len(), 1);
    let p = &mut frame.pbr_passes[0];
    p.target.kind = TargetKind::Texture;
    // Keep the authored view and material/lighting settings. Freeze temporal
    // post effects so all paths see the same sample positions.
    p.post_process = Default::default();
    frame
}

fn submit(
    device: &mut WgpuDevice,
    shaders: PbrShaders<'_>,
    renderer: &mut PbrRenderer,
    app: &mut Application,
    frame: &Frame,
) {
    let (uploads, evict) = app.take_frame_gpu_ops();
    renderer
        .sync_gpu_residency(device, Some(&app.assets), frame.number, &uploads, &evict)
        .unwrap();
    let start = Instant::now();
    while !renderer.draw(device, shaders, frame).unwrap() {
        assert!(
            start.elapsed().as_secs() < 60,
            "no eligible draw slot in 60 s"
        );
        std::thread::yield_now();
    }
    app.apply_gpu_residency_events(renderer.drain_gpu_residency_events());
}

// Diagnostics run after throughput measurements. No submission depends on a readback.
fn profile(
    project: &str,
    target: Target,
    mode: SubmissionMode,
    device: &mut WgpuDevice,
    shaders: PbrShaders<'_>,
    renderer: &mut PbrRenderer,
    app: &mut Application,
) {
    use falx_runtime::profiler::{self, ProfilerChunkPayload as Payload};
    use std::collections::BTreeMap;
    profiler::hud_reset();
    profiler::start_session(profiler::CAT_CPU | profiler::CAT_GPU);
    let mut first = 0;
    for i in 0..8 {
        let frame = fixed_frame(app);
        if i == 0 {
            first = frame.number;
        }
        submit(device, shaders, renderer, app, &frame);
    }
    drain(device);
    device.poll_profiler_gpu();
    let hud = profiler::hud_snapshot();
    profiler::stop_session(profiler::SessionEndReason::Stopped);
    let mut names = BTreeMap::new();
    let mut samples = BTreeMap::new();
    for chunk in profiler::drain_chunks() {
        match profiler::decode_chunk(&chunk).unwrap().0.payload {
            Payload::SessionHeader(h) => {
                names.extend(h.metadata.strings.into_iter().map(|s| (s.id, s.text)))
            }
            Payload::MetadataDelta(d) => {
                names.extend(d.strings.into_iter().map(|s| (s.id, s.text)))
            }
            Payload::EventBatch(b) => {
                for (gpu, name, frame, ns) in b
                    .cpu_scopes
                    .into_iter()
                    .map(|s| {
                        (
                            false,
                            s.name_str,
                            s.frame_id,
                            s.end_ns.saturating_sub(s.start_ns),
                        )
                    })
                    .chain(b.gpu_scopes.into_iter().map(|s| {
                        (
                            true,
                            s.name_str,
                            s.frame_id,
                            s.end_ns.saturating_sub(s.start_ns),
                        )
                    }))
                {
                    if (first..first + 8).contains(&frame) {
                        *samples
                            .entry((gpu, name))
                            .or_insert_with(|| [0u64; 8])
                            .get_mut((frame - first) as usize)
                            .unwrap() += ns;
                    }
                }
            }
            _ => {}
        }
    }
    println!("DRIVEN {project} {target:?} {mode:?} profile={hud:?}");
    for ((gpu, id), mut series) in samples {
        let Some(name) = names.get(&id) else { continue };
        if !gpu
            && !name.starts_with("RHI::")
            && !name.starts_with("Submit::")
            && !name.starts_with("ViewCull::")
        {
            continue;
        }
        series.sort_unstable();
        println!(
            "DRIVEN_STAGE {project} {target:?} {mode:?} {} {name} median_us={} max_us={} samples={}",
            if gpu { "GPU" } else { "CPU" },
            series[3] / 1000,
            series[7] / 1000,
            series.iter().filter(|&&x| x > 0).count()
        );
    }
}

fn frozen_image(
    device: &mut WgpuDevice,
    shaders: PbrShaders<'_>,
    mode: SubmissionMode,
    frame: &Frame,
    clusters: bool,
    debug: bool,
) -> Vec<u8> {
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(LightingPath::Deferred);
    renderer.set_submission_mode(mode);
    if debug {
        renderer.set_debug_view_mode(falx_runtime::render::DebugViewMode::BaseColor);
    }
    renderer.set_cluster_options(ClusterOptions {
        enabled: clusters,
        prefer_instancing: true,
        ..Default::default()
    });
    let mut copy = frame.clone();
    copy.pbr_passes[0].dt = 0.;
    let target = copy.pbr_passes[0].target.id;
    for _ in 0..3 {
        copy.number += 1;
        assert!(renderer.draw(device, shaders, &copy).unwrap());
        drain(device);
    }
    block_on(device.read_rgba(renderer.output(target).unwrap())).unwrap()
}

// The two HLOD proxies and their child have distinguishable X scales.
// Use the authored mesh and palette, including the shared LOD1/LOD2 geometry.
// No gameplay DLL, wall clock controller, or external streaming source is used.
fn tour(
    device: &mut WgpuDevice,
    shaders: PbrShaders<'_>,
    renderer: &mut PbrRenderer,
    app: &mut Application,
    mode: SubmissionMode,
    target: Target,
) -> Vec<String> {
    let mut trace = Vec::new();
    let mut pose = app.camera_pose().unwrap();
    pose.look_at = [0., 14., 0.];
    let mut seen = std::collections::BTreeSet::new();
    for z in [
        320., 150., 60., 25., 60., 100., 105., 111., 230., 510., 150., 25.,
    ] {
        pose.eye = [0., 14., z];
        app.set_camera(pose).unwrap();
        for i in 0..8 {
            let frame = fixed_frame(app);
            submit(device, shaders, renderer, app, &frame);
            let pass = &frame.pbr_passes[0];
            let center = pass
                .objects
                .iter()
                .filter(|o| {
                    let t = o.model.w_axis;
                    t.x.abs() < 0.01 && t.z.abs() < 0.01 && t.y > 12. && t.y < 18.
                })
                .collect::<Vec<_>>();
            assert!(center.len() <= 1, "HLOD overlap at {z}m frame {i}");
            if i != 7 {
                continue;
            }
            assert_eq!(pass.camera.eye, pose.eye);
            let report = block_on(renderer.submission_report(device)).unwrap();
            assert_eq!(mode, report.actual);
            let state = center.first().map(|o| {
                let width = o.model.x_axis.truncate().length().round() as u32;
                let selection = report
                    .selections
                    .iter()
                    .find(|(k, _)| k.object == o.object_key)
                    .map(|(_, selected)| selected.unwrap());
                let lod = selection.unwrap_or(o.source.committed);
                let (mesh, material) = if let Some(payload) = &o.source.payload
                    && selection.is_some()
                {
                    let t = payload
                        .tiers
                        .iter()
                        .find(|t| t.ready && t.level == lod)
                        .unwrap();
                    (t.geometry, t.materials.first().copied().flatten())
                } else {
                    (
                        o.mesh.uid,
                        o.materials.first().copied().flatten().map(|m| m.uid),
                    )
                };
                let geometry_version = pass.assets.get_mesh_by_uid(mesh).unwrap().0;
                let palette =
                    material.map(|id| (id, pass.assets.get_material_by_uid(id).unwrap().0));
                if width == 14 {
                    let expected = if z <= 40. {
                        0
                    } else if z <= 110. {
                        1
                    } else {
                        2
                    };
                    assert_eq!(lod, expected, "wrong committed tier at {z}m");
                    assert_eq!(
                        material.unwrap().to_string(),
                        format!("c3000003-0000-4000-8000-00000000000{}", 5 - lod)
                    );
                }
                seen.insert((width, lod));
                format!(
                    "width={width} lod={lod} mesh={mesh}@{geometry_version} material={palette:?}"
                )
            });
            let main = report.main_shading(pass.view_key);
            println!(
                "DRIVEN_TOUR {target:?} {mode:?} z={z} members={} central={state:?} selected={} main={main:?}",
                pass.objects.len(),
                report.selections.len()
            );
            trace.push(state.unwrap_or_default());
        }
    }
    println!("DRIVEN_TOUR {target:?} {mode:?} observed={seen:?}");
    assert!(
        seen.contains(&(16, 0)) && seen.iter().any(|&(w, _)| w == 14),
        "missing HLOD handoff"
    );
    trace
}

fn compare(target: Target, project: &str, scratch: &Path) {
    let root = scratch.join("projects").join(project);
    let source = project_assets::open_disk_project(&root).unwrap();
    let shaders_root = scratch.join(format!("{target:?}"));
    assert!(
        shaders_root.join("engine/assets/shaders").is_dir(),
        "run driven_scene first"
    );
    let assets = project_assets::cook_store_project(
        &source.store,
        &source.manifest,
        &source.registry,
        falx_build::meta::CookPlatform::Pc,
    )
    .unwrap()
    .0;
    let library = project_assets::project_shader_library_v2_from_store(
        &shaders_root,
        &source.store,
        &source.registry,
        target,
        None,
    )
    .unwrap();
    // SAFETY: The local CLI compiled the native shader library above.
    let shaders = unsafe { PbrShaders::embedded_native(&library) };
    let open_device = || match target {
        Target::Dx12 => block_on(unsafe { WgpuDevice::dx12(None) }).unwrap(),
        Target::Vulkan => block_on(WgpuDevice::vulkan_headless()).unwrap(),
        _ => unreachable!(),
    };
    let mut device = open_device();
    let entry = falx_build::partition::world_manifest_uid_for_scene(source.manifest.entry_scene);
    println!(
        "DRIVEN project={project} backend={target:?} adapter={} source={entry} viewport=1280x720 lighting=deferred post=off",
        device.adapter_name()
    );
    let mut expected: Option<Vec<u8>> = None;
    let mut reference_tour = None;
    let mut primary = None;
    let mut frozen = None;
    use SubmissionMode::*;
    let smoke = std::env::var_os("FALX_VERIFY_SMOKE").is_some();
    for mode in [Legacy, Cpu, Gpu] {
        let mut app = Application::default();
        app.assets.register_shader_library(&library);
        for (id, asset) in assets.clone() {
            app.install_streamed_asset(id, asset);
        }
        app.submission_mode = mode;
        app.mount_cached_map(entry, None, 1280, 720).unwrap();
        for t in app.targets.values_mut() {
            t.kind = TargetKind::Texture;
        }

        let mut renderer = PbrRenderer::default();
        renderer.set_lighting_path(LightingPath::Deferred);
        renderer.set_submission_mode(mode);
        renderer.set_cluster_options(ClusterOptions {
            enabled: mode == Gpu,
            prefer_instancing: true,
            ..Default::default()
        });
        if project == "world-streaming-demo" {
            let trace = tour(&mut device, shaders, &mut renderer, &mut app, mode, target);
            if mode == Cpu {
                reference_tour = Some(trace);
            } else if mode == Gpu {
                assert_eq!(Some(trace), reference_tour);
            }
            continue;
        }
        let mut key = (0, TargetId(0));
        for i in 0..12 {
            let frame = fixed_frame(&mut app);
            let p = &frame.pbr_passes[0];
            key = (p.view_key, p.target.id);
            if i == 11 && mode == Legacy {
                frozen = Some(frame.clone());
            }
            submit(&mut device, shaders, &mut renderer, &mut app, &frame);
        }
        drain(&device);
        let report = block_on(renderer.submission_report(&device)).unwrap();
        let main = report.main_shading(key.0);
        assert!(main.triangles > 0);
        assert_eq!(mode, report.actual);
        let image = block_on(device.read_rgba(renderer.output(key.1).unwrap())).unwrap();
        let reference = expected.get_or_insert_with(|| image.clone());
        assert_eq!(reference.len(), image.len());
        let delta = reference
            .iter()
            .zip(image.iter())
            .map(|(a, b)| a.abs_diff(*b))
            .collect::<Vec<_>>();
        let mismatches = delta.iter().filter(|x| **x > 1).count();
        let max = delta.iter().copied().max().unwrap();
        let clusters: u32 = report.passes.iter().map(|p| p.cluster_batches).sum();
        println!(
            "DRIVEN {project} {target:?} {mode:?} main={main:?} clusters_all={clusters} visibility_upload={} fallback={} asset_vram={:?} delta_gt1={mismatches} max={max}",
            report.uploaded_bytes,
            report.capacity_fallbacks,
            renderer.gpu_vram_bytes()
        );
        if mode == Legacy && project == "college-office" {
            println!("DRIVEN million_load={}", main.triangles >= 1_000_000);
        }
        if mode == Gpu {
            assert_ne!(clusters, 0);
            assert!(report.cluster_output_bytes <= 64 * 1024 * 1024);
        }
        println!(
            "DRIVEN template_hits={} order_hits={} output_bytes={} ranges={:?}",
            report.template_hits, report.order_hits, report.cluster_output_bytes, report.ranges
        );
        for p in &report.passes {
            println!(
                "DRIVEN pass={:?} queue={:?} view={:?} direct={:?} indirect={:?} clusters={} visits={} skips={} leaves={}",
                p.pass,
                p.queue,
                p.view,
                p.direct,
                p.indirect,
                p.cluster_batches,
                p.node_visits,
                p.skipped_nodes,
                p.tested_leaves
            );
        }
        if smoke {
            continue;
        }
        for round in 0..3 {
            let mut wall = Vec::new();
            let mut extract = Vec::new();
            let mut peaks = [0_u64; 5];
            let start = Instant::now();
            for _ in 0..32 {
                let begin = Instant::now();
                let frame = fixed_frame(&mut app);
                let p = &frame.pbr_passes[0];
                let view = (p.camera.eye, p.camera.look_at, p.objects.len());
                assert_eq!(*primary.get_or_insert(view), view);
                extract.push(begin.elapsed().as_secs_f64() * 1e3);
                submit(&mut device, shaders, &mut renderer, &mut app, &frame);
                wall.push(begin.elapsed().as_secs_f64() * 1e3);
                let (active, retired) = renderer.gpu_vram_bytes();
                let (geometry, culling) = renderer.submission_page_bytes();
                for (peak, sample) in peaks.iter_mut().zip([
                    active,
                    retired,
                    geometry,
                    culling,
                    renderer.transient_bytes(),
                ]) {
                    *peak = (*peak).max(sample);
                }
            }
            drain(&device);
            let ms = start.elapsed().as_secs_f64() * 1e3 / wall.len() as f64;
            extract.sort_by(f64::total_cmp);
            wall.sort_by(f64::total_cmp);
            println!(
                "DRIVEN {project} {target:?} {mode:?} round={round} n={} view={primary:?} submit_ms_p50={:.3} p95={:.3} drained_ms_per_frame={ms:.3} extract_ms_p50={:.3} peak_bytes_active_retired_geometry_culling_rg={peaks:?}",
                wall.len(),
                wall[15],
                wall[30],
                extract[15]
            );
        }
        profile(
            project,
            target,
            mode,
            &mut device,
            shaders,
            &mut renderer,
            &mut app,
        );
    }
    if reference_tour.is_some() {
        return;
    }
    // Use one immutable asset and object snapshot across all draws to
    // distinguish render differences from independent world construction.
    // These cold starts instantiate a complete renderer for every control.
    // Keep the allocator for that diagnostic independent of both throughput
    // samples and prior cold starts on memory-constrained Vulkan adapters.
    let adapter = device.adapter_name().to_owned();
    drop(device);
    for debug in [false, true] {
        let mut control = None;
        for (mode, cluster) in [
            (Legacy, false),
            (Legacy, false),
            (Cpu, false),
            (Gpu, false),
            (Gpu, true),
        ] {
            let mut device = open_device();
            assert_eq!(device.adapter_name(), adapter);
            let pixels = frozen_image(
                &mut device,
                shaders,
                mode,
                frozen.as_ref().unwrap(),
                cluster,
                debug,
            );
            let reference = control.get_or_insert_with(|| pixels.clone());
            assert_eq!(pixels.len(), reference.len());
            let mut delta = [0usize; 256];
            for (x, y) in pixels.iter().zip(&*reference) {
                delta[x.abs_diff(*y) as usize] += 1;
            }
            let affected = pixels
                .chunks_exact(4)
                .zip(reference.chunks_exact(4))
                .filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 1))
                .count();
            println!(
                "DRIVEN_FROZEN {project} {target:?} {mode:?} cluster={cluster} albedo={debug} pixels_gt1={affected} gt1={} gt8={} gt32={} max={}",
                delta[2..].iter().sum::<usize>(),
                delta[9..].iter().sum::<usize>(),
                delta[33..].iter().sum::<usize>(),
                delta.iter().rposition(|&n| n > 0).unwrap()
            );
        }
    }
}
#[test]
#[ignore = "requires isolated local project copies and Windows GPU"]
fn project() {
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../build/verification/gpu-driven-render-v1");
    let mut runs = 0;
    for project in ["world-streaming-demo", "college-office", "after-the-rain"] {
        if std::env::var("FALX_VERIFY_PROJECT").is_ok_and(|p| p != project) {
            continue;
        }
        for target in [Target::Vulkan, Target::Dx12] {
            if std::env::var("FALX_VERIFY_BACKEND").is_ok_and(|p| p != format!("{target:?}")) {
                continue;
            }
            compare(target, project, &scratch);
            runs += 1;
        }
    }
    assert!(runs > 0, "no matching project or backend");
}
