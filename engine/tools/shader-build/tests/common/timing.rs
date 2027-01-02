//! Optional profile window after the steady-state sweep. No timing sample
//! includes reading back an argument, color target, or timestamp buffer.
use falx_runtime::{
    foundation::tasks::block_on,
    profiler::{self, ProfilerChunkPayload as Payload},
    render::{
        Frame,
        pbr::{PbrRenderer, PbrShaders},
    },
    rhi::gpu::Device,
    wgpu_backend::WgpuDevice,
};
use std::{collections::BTreeMap, time::Instant};

// Diagnostic runs only. Keep the regular throughput window uninstrumented.
#[cfg(windows)]
pub(crate) fn print_trace(first: u64, label: &str, timings: &[(f64, f64, f64, u32)]) {
    profiler::stop_session(profiler::SessionEndReason::Stopped);
    let data = collect::<16>(first);
    for (i, (edit, blocked, draw, retries)) in timings.iter().enumerate() {
        let stages = data
            .iter()
            .filter(|((gpu, _), ns)| !*gpu && ns[i] >= 1_000_000)
            .map(|((_, name), ns)| format!("{name}={:.2}", ns[i] as f64 * 1e-6))
            .collect::<Vec<_>>();
        println!(
            "DRIVEN_FRAME {label} frame={} edit={edit:.3} blocked={blocked:.3} draw={draw:.3} retries={retries} {}",
            first + i as u64,
            stages.join(" ")
        );
    }
}

type ProfileSeries<const N: usize> = ((bool, String), [u64; N]);

fn collect<const N: usize>(first: u64) -> Vec<ProfileSeries<N>> {
    let mut names = BTreeMap::new();
    let mut buckets = BTreeMap::new();
    for chunk in profiler::drain_chunks() {
        let strings = match profiler::decode_chunk(&chunk).unwrap().0.payload {
            Payload::SessionHeader(h) => h.metadata.strings,
            Payload::MetadataDelta(d) => d.strings,
            Payload::EventBatch(b) => {
                for (gpu, id, frame, ns) in b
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
                    if (first..first + N as u64).contains(&frame) {
                        buckets.entry((gpu, id)).or_insert([0u64; N])[(frame - first) as usize] +=
                            ns;
                    }
                }
                continue;
            }
            _ => continue,
        };
        names.extend(strings.into_iter().map(|s| (s.id, s.text)));
    }
    buckets
        .into_iter()
        .filter_map(|((gpu, id), series)| Some(((gpu, names.get(&id)?.clone()), series)))
        .collect()
}

pub(crate) fn profile(
    device: &mut WgpuDevice,
    shaders: PbrShaders<'_>,
    frame: &mut Frame,
    renderer: &mut PbrRenderer,
    label: &str,
    tick: impl Fn(&mut Frame),
) {
    profiler::hud_reset();
    profiler::start_session(profiler::CAT_CPU | profiler::CAT_GPU);
    let first = frame.number + 1;
    for _ in 0..8 {
        frame.number += 1;
        tick(frame);
        let wait = Instant::now();
        while !renderer.draw(device, shaders, frame).unwrap() {
            assert!(wait.elapsed().as_secs() < 60);
            std::thread::yield_now();
        }
    }
    let end = device.queue().submit(vec![]).unwrap();
    block_on(device.queue().wait(end)).unwrap();
    device.check().unwrap();
    device.poll_profiler_gpu();
    let hud = profiler::hud_snapshot();
    profiler::stop_session(profiler::SessionEndReason::Stopped);
    println!(
        "DRIVEN_WINDOW {label} coverage={}/{} gpu_ms={:?}",
        hud.gpu_covered_passes, hud.gpu_total_passes, hud.gpu_ms
    );
    for ((gpu, name), mut series) in collect::<8>(first) {
        if !gpu
            && !["RHI::", "Submit::", "ViewCull::", "ViewPrepare::"]
                .iter()
                .any(|p| name.starts_with(*p))
        {
            continue;
        }
        series.sort_unstable();
        let domain = if gpu { "GPU" } else { "CPU" };
        println!(
            "DRIVEN_COST {label} {domain} {name} median_ns={} samples={}",
            (series[3] + series[4]) / 2,
            series.iter().filter(|&&n| n != 0).count()
        );
    }
}
