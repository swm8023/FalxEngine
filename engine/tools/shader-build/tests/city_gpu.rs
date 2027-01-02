//! Headless Vulkan counterpart to the CPU city benchmark. Run on Windows using
//! cargo test --release --locked -p falx-shader-build --features city-gpu
//! --test city_gpu -- --ignored --nocapture
//! Uses the same virtual files, route and real Play World. The CPU submits one
//! frame at a time and waits for GPU completion. Wall time is serialized latency.
//! GPU timings are from per-pass hardware timestamps. Pixel checks are untimed.
#![cfg(windows)]

#[path = "../../../runtime/tests/city_roam/city.rs"]
mod city;
#[path = "../../../runtime/tests/city_roam/files.rs"]
mod files;

use falx_runtime::{
    foundation::tasks::block_on,
    profiler,
    render::{
        Frame, TargetKind,
        pbr::{PbrRenderer, PbrShaders},
    },
    residency::LifecycleAction,
    rhi::gpu::Device,
    wgpu_backend::WgpuDevice,
};
use falx_shader_build::{
    BUILTIN_SYSTEM_SHADERS, ShaderCompileRequestV2, ShaderTarget, build_library_v2,
};
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};

const STAGES: [&str; 6] = ["commands", "frame", "sync", "draw", "wait", "results"];

struct Costs {
    number: u64,
    phase: &'static str,
    elapsed: Duration,
    stages: [Duration; STAGES.len()],
    uploads: usize,
    warmed: bool,
}

/// Cold draws can warm compute before any geometry arrives. Attribute each
/// slow scope to its frame, without adding nested timings to their parent.
fn report_cold_draw(frame: u64) {
    use profiler::ProfilerChunkPayload as Payload;
    profiler::stop_session(profiler::SessionEndReason::Stopped);
    let mut names = BTreeMap::new();
    let mut scopes = Vec::new();
    for chunk in profiler::drain_chunks() {
        let strings = match profiler::decode_chunk(&chunk).unwrap().0.payload {
            Payload::SessionHeader(header) => header.metadata.strings,
            Payload::MetadataDelta(delta) => delta.strings,
            Payload::EventBatch(batch) => {
                scopes.extend(batch.cpu_scopes);
                continue;
            }
            _ => continue,
        };
        names.extend(strings.into_iter().map(|s| (s.id, s.text)));
    }
    scopes.sort_unstable_by_key(|s| s.start_ns);
    for scope in scopes {
        let name = &names[&scope.name_str];
        if (name.starts_with("RHI::") || name.starts_with("ViewPrepare::"))
            && (frame == 0 || scope.end_ns - scope.start_ns >= 500_000)
        {
            println!(
                "cold_draw/{frame}/{name}={:.3}ms",
                (scope.end_ns - scope.start_ns) as f64 / 1e6
            );
        }
    }
}

fn report_costs(frames: &[Costs]) {
    if let Some(slow) = frames.iter().find(|f| f.elapsed.as_secs_f64() > 1. / 60.) {
        println!(
            "first_slow_frame={} phase={} elapsed={:?} uploads={} warmed={}",
            slow.number, slow.phase, slow.elapsed, slow.uploads, slow.warmed
        );
        for (stage, time) in STAGES.iter().zip(slow.stages) {
            println!("  {stage}={:.3}ms", time.as_secs_f64() * 1000.);
        }
    }
    for (i, stage) in STAGES.iter().enumerate() {
        let peak = frames.iter().max_by_key(|f| f.stages[i]).unwrap();
        println!(
            "peak/{stage}={:.3}ms frame={} phase={} uploads={} warmed={}",
            peak.stages[i].as_secs_f64() * 1000.,
            peak.number,
            peak.phase,
            peak.uploads,
            peak.warmed
        );
        let mut by_phase = BTreeMap::<_, Vec<Duration>>::new();
        for f in frames {
            by_phase.entry(f.phase).or_default().push(f.stages[i]);
        }
        for (phase, samples) in &mut by_phase {
            city::report(&format!("stage/{phase}/{stage}"), samples);
        }
    }
}

struct Capture {
    phase: &'static str,
    checkpoint: bool,
    background: Frame,
    counts: profiler::RenderingFrameCounts,
    rgb: Vec<[u8; 3]>,
}

fn read_colors(
    device: &WgpuDevice,
    renderer: &PbrRenderer,
    frame: &Frame,
    checkpoint: bool,
) -> Vec<[u8; 3]> {
    let target = frame.first_target().unwrap();
    let pixels = block_on(device.read_rgba(renderer.output(target.id).unwrap())).unwrap();
    assert_eq!(pixels.len(), (target.width * target.height * 4) as usize);
    // Retain all checkpoint pixels. Sample every 31st pixel while moving so the
    // samples span different columns each row without retaining full movies.
    let (rgba, _) = pixels.as_chunks::<4>();
    rgba.iter()
        .step_by(if checkpoint { 1 } else { 31 })
        .map(|p| [p[0], p[1], p[2]])
        .collect()
}

// Render the same views again after all timed frames, with only geometry removed.
// A sky gradient, tone mapping or a full-screen pass alone cannot qualify as a model.
fn verify_images(
    captures: Vec<Capture>,
    device: &mut WgpuDevice,
    renderer: &mut PbrRenderer,
    shaders: PbrShaders<'_>,
    dense: bool,
) {
    let mut moving = BTreeMap::<_, (usize, usize, usize)>::new();
    for c in captures {
        assert!(renderer.draw(device, shaders, &c.background).unwrap());
        let bg = device.last_submission_rendering_counts();
        let pixels = read_colors(device, renderer, &c.background, c.checkpoint);
        let drawn = c.counts.draw_calls > bg.draw_calls && c.counts.triangles > bg.triangles;
        let changed = c
            .rgb
            .iter()
            .zip(&pixels)
            .filter(|(a, b)| (0..3).any(|i| a[i].abs_diff(b[i]) > 2))
            .count();
        if c.checkpoint {
            println!(
                "{}: city_px={changed}/{} draw_calls={}/{} triangles={}/{} (city/background)",
                c.phase,
                c.rgb.len(),
                c.counts.draw_calls,
                bg.draw_calls,
                c.counts.triangles,
                bg.triangles
            );
            assert!(
                drawn && changed > c.rgb.len() / 100,
                "{}: missing city pixels",
                c.phase
            );
        } else {
            let (total, submitted, visible) = moving.entry(c.phase).or_default();
            *total += 1;
            *submitted += usize::from(drawn);
            *visible += usize::from(drawn && changed > 0);
        }
    }
    for (phase, (total, submitted, visible)) in moving {
        if dense {
            assert_eq!(visible, total, "{phase}: empty city frame");
        }
        println!(
            "{phase}: geometry_frames={submitted}/{total} nonempty_frames={visible}/{total} ({:.1}%)",
            visible as f64 * 100. / total as f64
        );
    }
}

#[test]
#[ignore = "requires a Windows Vulkan adapter and compiles built-in shaders"]
fn city_gpu() {
    render_route(false, false);
}

#[test]
#[ignore = "Windows Vulkan million-building city, two HLOD layers and moving vehicles"]
fn city_hlod_gpu() {
    render_route(true, false);
}

#[test]
#[ignore = "requires city_cook and a Windows Vulkan adapter"]
fn city_hlod_files_gpu() {
    render_route(true, true);
}

#[path = "common/shader_workspace.rs"]
mod shader_workspace;

fn render_route(dense: bool, disk: bool) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut reader = disk.then(|| files::Files::new(&root));
    let requests: Vec<_> = [
        "engine/surface/lit.shader.toml",
        "engine/surface/unlit.shader.toml",
    ]
    .into_iter()
    .chain(BUILTIN_SYSTEM_SHADERS.iter().copied())
    .map(|path| {
        let mut req = ShaderCompileRequestV2::default_only(path);
        req.platform = Some("vulkan".into());
        req
    })
    .collect();
    let startup = Instant::now();
    let library = build_library_v2(
        &shader_workspace::prepare(if dense { if disk { "city-hlod-files" } else { "city-hlod" } } else { "city" }),
        &Default::default(),
        &requests,
        ShaderTarget::Vulkan,
        false,
    )
    .expect("compile trusted engine shaders for Vulkan");
    // SAFETY: these are the engine's own shader manifests compiled and reflected
    // together above with this executable's compiler, with no project overrides.
    let shaders = unsafe { PbrShaders::embedded_native(&library) };
    let shaders_ready = Instant::now();
    let mut device = block_on(WgpuDevice::vulkan_headless()).unwrap();
    println!(
        "before_frames: compile={:?} open_device={:?}",
        shaders_ready - startup,
        shaders_ready.elapsed()
    );
    let mut renderer = PbrRenderer::default();
    let mut audit = dense.then(city::metro::Audit::default);
    let (mut app, steps) = if dense {
        (city::metro::start_with_files(disk), city::metro::route())
    } else {
        (city::start(), city::route())
    };
    for target in app.targets.values_mut() {
        target.kind = TargetKind::Texture;
    }
    println!(
        "adapter={} viewport=1280x720 lighting={} timestamps={}",
        device.adapter_name(),
        renderer.lighting_path().as_str(),
        device.timestamp_query_supported()
    );
    let mut wall = BTreeMap::<_, Vec<Duration>>::new();
    let mut gpu = BTreeMap::<_, Vec<Duration>>::new();
    let mut files = Vec::new();
    let mut captures = Vec::new();
    let mut costs = Vec::new();
    profiler::hud_reset();
    let diagnose = std::env::var_os("FALX_CITY_TRACE_FIRST_DRAW").is_some();
    for step in steps {
        let start = Instant::now();
        if dense {
            city::metro::camera(&mut app, step.point);
        } else {
            city::camera(&mut app, step.point);
        }
        for (id, asset) in files.drain(..) {
            app.install_streamed_asset(id, asset);
        }
        let commands_done = Instant::now();
        let frame = app.frame(1. / 60.).unwrap();
        let frame_done = Instant::now();
        let (uploads, evictions) = app.take_frame_gpu_ops();
        renderer
            .sync_gpu_residency(
                &device,
                Some(&app.assets),
                frame.number,
                &uploads,
                &evictions,
            )
            .unwrap();
        let trace = diagnose && step.phase == "cold";
        if trace {
            profiler::start_session(profiler::CAT_CPU);
        }
        let sync_done = Instant::now();
        assert!(renderer.draw(&mut device, shaders, &frame).unwrap());
        let draw_done = Instant::now();
        let counts = device.last_submission_rendering_counts();
        // The ticket covers the preceding real draw. Poll the completed timestamp
        // query before recording to avoid attributing delayed results to this frame.
        let ticket = device.queue().submit(vec![]).unwrap();
        block_on(device.queue().wait(ticket)).unwrap();
        device.poll_profiler_gpu();
        let wait_done = Instant::now();
        app.apply_gpu_residency_events(renderer.drain_gpu_residency_events());
        let actions = app.drain_lifecycle_actions();
        drop(app.drain_streaming_outputs());
        let done = Instant::now();
        if trace {
            report_cold_draw(frame.number);
        }
        wall.entry(step.phase).or_default().push(done - start);
        costs.push(Costs {
            number: frame.number,
            phase: step.phase,
            elapsed: done - start,
            stages: [
                commands_done - start,
                frame_done - commands_done,
                sync_done - frame_done,
                draw_done - sync_done,
                wait_done - draw_done,
                done - wait_done,
            ],
            uploads: uploads.len(),
            warmed: renderer.last_frame_prewarmed(),
        });
        let hud = profiler::hud_snapshot();
        if let Some(ms) = hud.gpu_ms.filter(|_| hud.gpu_frame_id == frame.number) {
            gpu.entry(step.phase)
                .or_default()
                .push(Duration::from_secs_f64(ms as f64 / 1000.));
        }

        let mut pending = BTreeMap::new();
        for action in actions {
            match action {
                LifecycleAction::RequestLoad { uid, kind, .. }
                    if !app.assets.is_resident(kind, uid) =>
                {
                    pending.insert(uid, kind);
                }
                LifecycleAction::CancelLoad { uid, .. } => {
                    pending.remove(&uid);
                }
                _ => {}
            }
        }
        for (id, kind) in pending {
            let asset = match &mut reader {
                Some(reader) => reader.load(id, kind),
                None => city::read(id),
            };
            assert_eq!(asset.kind(), kind);
            files.push((id, asset));
        }
        let covered = audit
            .as_mut()
            .is_some_and(|audit| audit.observe(&app, &step));
        if step.checkpoint {
            if !dense {
                city::assert_settled(&app, step.phase, step.point);
            }
            // The v7 proxy Cells have a 4096 m load radius. The entire skyline
            // is drawn before this background prefetch has drained at frame 24.
            if disk && step.phase == "skyline" {
                println!("skyline: pending files={}", files.len());
            } else {
                assert!(files.is_empty(), "pending files at {}", step.phase);
            }
            assert!(counts.draw_calls > 0 && counts.triangles > 0);
            println!(
                "{}: draws={} triangles={} timed_passes={}/{}",
                step.phase,
                counts.draw_calls,
                counts.triangles,
                hud.gpu_covered_passes,
                hud.gpu_total_passes
            );
        }
        if covered || step.checkpoint || matches!(step.phase, "fast" | "backtrack") {
            let rgb = read_colors(&device, &renderer, &frame, step.checkpoint);
            let mut background = frame;
            for pass in &mut background.pbr_passes {
                pass.objects = Default::default();
            }
            captures.push(Capture {
                phase: step.phase,
                checkpoint: step.checkpoint,
                background,
                counts,
                rgb,
            });
        }
    }
    if let Some(audit) = audit {
        audit.report();
    }
    if let Some(reader) = reader {
        reader.report();
    }
    report_costs(&costs);
    verify_images(captures, &mut device, &mut renderer, shaders, dense);
    for (phase, samples) in &mut wall {
        city::report(&format!("wall/{phase}"), samples);
    }
    for (phase, samples) in &mut gpu {
        city::report(&format!("gpu/{phase}"), samples);
    }
    assert!(!device.timestamp_query_supported() || !gpu.is_empty());
}
