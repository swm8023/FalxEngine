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

fn verify_submission(
    renderer: &PbrRenderer,
    device: &WgpuDevice,
    key: u64,
    mode: SubmissionMode,
    cluster: bool,
) {
    let report = block_on(renderer.submission_report(device)).unwrap();
    assert_eq!(report.actual, mode);
    assert_eq!(report.fallback, None);
    if mode == SubmissionMode::Gpu {
        assert_eq!(report.capacity_fallbacks, 0);
        assert!(report.passes.iter().any(|p| p.view_key == key
            && matches!(
                p.view,
                falx_runtime::render::scene_draw::CullViewKind::Primary
            )
            && p.indirect.nonempty > 0
            && (!cluster || p.cluster_batches > 0)));
    }
}

struct Trace {
    color: Vec<u8>,
    base: Vec<u8>,
    depth: Vec<u8>,
    atlas: Vec<u8>,
    hot: usize,
}

fn snapshot(
    device: &mut WgpuDevice,
    shaders: PbrShaders<'_>,
    frame: &Frame,
    mode: SubmissionMode,
    cluster: bool,
    hiz: bool,
) -> Trace {
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(LightingPath::Deferred);
    assert!(renderer.set_submission_mode(mode));
    renderer.set_cluster_options(ClusterOptions {
        enabled: cluster,
        prefer_instancing: true,
        ..Default::default()
    });
    renderer.set_hiz(hiz);
    renderer.set_depth_capture(true);
    let mut copy = frame.clone();
    copy.pbr_passes[0].dt = 0.;
    let target = copy.pbr_passes[0].target.id;
    let mut render = |renderer: &mut PbrRenderer, frames: usize| {
        for _ in 0..frames {
            copy.number += 1;
            assert!(renderer.draw(device, shaders, &copy).unwrap());
            drain(device);
        }
        block_on(device.read_rgba(renderer.output(target).unwrap())).unwrap()
    };
    let color = render(&mut renderer, 3);
    let repeated = render(&mut renderer, 1);
    let compare = |stage: &str, x: &[u8], y: &[u8]| {
        let n = x
            .chunks_exact(4)
            .zip(y.chunks_exact(4))
            .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 1))
            .count();
        println!("REPEAT {mode:?} cluster={cluster} hiz={hiz} {stage} pixels_gt1={n}");
        n
    };
    let mut hot = compare("lit", &color, &repeated);
    renderer.set_debug_view_mode(falx_runtime::render::DebugViewMode::BaseColor);
    let base = render(&mut renderer, 3);
    let repeated = render(&mut renderer, 1);
    hot += compare("base", &base, &repeated);
    verify_submission(
        &renderer,
        device,
        frame.pbr_passes[0].view_key,
        mode,
        cluster,
    );
    let (depth, atlas) =
        block_on(renderer.submitted_depth_samples(device, frame.pbr_passes[0].view_key))
            .unwrap()
            .expect("sampled primary depth");
    Trace {
        color,
        base,
        depth,
        atlas,
        hot,
    }
}

// Geometric candidates at a pixel centre. Do not infer the depth-test winner
// from CPU float math: mask discard, derivatives and hardware rounding differ.
fn candidates(frame: &Frame, index: usize, depth: f32) {
    use falx_runtime::foundation::math::Vec3;
    let pass = &frame.pbr_passes[0];
    let (w, h) = (pass.target.width as usize, pass.target.height as usize);
    let vp = pass
        .camera
        .viewport_projection(w as f32 / h as f32, pass.orthographic_height)
        .view_projection();
    let x = 2.0 * ((index % w) as f32 + 0.5) / w as f32 - 1.;
    let y = 1. - 2.0 * ((index / w) as f32 + 0.5) / h as f32;
    let mut hits = Vec::new();
    for item in pass.objects.iter() {
        let Some((_, mesh)) = pass.assets.get_mesh(item.mesh) else {
            continue;
        };
        let matrix = vp * item.model;
        let v: Vec<_> = mesh
            .vertices
            .iter()
            .map(|v| {
                let clip = matrix * Vec3::from_array(v.position).extend(1.);
                // Solve for homogeneous barycentrics before division. A back-facing
                // vertex with negative w must not invert a triangle over the camera.
                clip - falx_runtime::foundation::math::Vec4::new(x, y, 0., 0.) * clip.w
            })
            .collect();
        for (section, sub) in mesh.submeshes.iter().enumerate() {
            let start = sub.first_index as usize;
            for (triangle, tri) in mesh.indices[start..start + sub.index_count as usize]
                .chunks_exact(3)
                .enumerate()
            {
                let [a, b, c] =
                    [0, 1, 2].map(|i| v[(i64::from(tri[i]) + i64::from(sub.base_vertex)) as usize]);
                let e = b - a;
                let f = c - a;
                let d = e.x * f.y - e.y * f.x;
                let s = (a.y * f.x - a.x * f.y) / d;
                let t = (a.x * e.y - a.y * e.x) / d;
                if s >= 0. && t >= 0. && s + t <= 1. {
                    let w = a.w + s * e.w + t * f.w;
                    if w <= 0. {
                        continue;
                    }
                    let z = (a.z + s * e.z + t * f.z) / w;
                    if !(0.0..=1.0).contains(&z) {
                        continue;
                    }
                    let material = item
                        .materials
                        .get(section)
                        .and_then(|m| m.map(|h| h.uid))
                        .or(sub.default_material);
                    hits.push((
                        z,
                        item.object_key,
                        item.mesh.uid,
                        section,
                        triangle,
                        material,
                    ));
                }
            }
        }
    }
    hits.sort_by(|a, b| (a.0 - depth).abs().total_cmp(&(b.0 - depth).abs()));
    hits.truncate(4);
    println!("TRIANGLE ({},{}) {hits:?}", index % w, index / w);
}

fn difference(tag: &str, a: &Trace, b: &Trace, frame: &Frame, locate: bool) -> usize {
    let mismatch = |l: &[u8], r: &[u8]| {
        assert_eq!(l.len(), r.len());
        l.chunks_exact(4)
            .zip(r.chunks_exact(4))
            .enumerate()
            .filter_map(|(i, (x, y))| {
                x.iter()
                    .zip(y)
                    .any(|(a, b)| a.abs_diff(*b) > 1)
                    .then_some(i)
            })
            .collect::<Vec<_>>()
    };
    let floats = |l: &[u8], r: &[u8]| {
        assert_eq!(l.len(), r.len());
        let mut max = 0f32;
        let mut count = 0usize;
        for (x, y) in l.chunks_exact(4).zip(r.chunks_exact(4)) {
            if x != y {
                count += 1;
                max = max.max(
                    (f32::from_le_bytes(x.try_into().unwrap())
                        - f32::from_le_bytes(y.try_into().unwrap()))
                    .abs(),
                )
            }
        }
        (count, max)
    };
    let lit = mismatch(&a.color, &b.color);
    let base = mismatch(&a.base, &b.base);
    let width = frame.pbr_passes[0].target.width as usize;
    println!(
        "DIFF {tag} lit={} base={} depth={:?} atlas={:?}",
        lit.len(),
        base.len(),
        floats(&a.depth, &b.depth),
        floats(&a.atlas, &b.atlas)
    );
    for &i in base.iter().chain(&lit).take(6) {
        let at = i * 4..i * 4 + 4;
        let depth = |p: &Trace| f32::from_le_bytes(p.depth[at.clone()].try_into().unwrap());
        println!(
            "POINT {tag} ({},{}) {:?} {:?} z={} {} base={:?} {:?}",
            i % width,
            i / width,
            &a.color[at.clone()],
            &b.color[at.clone()],
            depth(a),
            depth(b),
            &a.base[at.clone()],
            &b.base[at]
        );
    }
    if locate {
        for &i in base.iter().take(3) {
            candidates(
                frame,
                i,
                f32::from_le_bytes(a.depth[4 * i..4 * i + 4].try_into().unwrap()),
            )
        }
    }
    lit.len() + base.len() + usize::from(a.depth != b.depth) + usize::from(a.atlas != b.atlas)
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
    verify_submission(
        &renderer,
        device,
        frame.pbr_passes[0].view_key,
        mode,
        clusters,
    );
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

// Compare world builds before attributing any live-frame differences to
// culling. Ignore renderer-specific payloads and native resource addresses.
fn fingerprint(frame: &Frame, mode: SubmissionMode, step: usize) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let hash = |s: &str| {
        let mut h = DefaultHasher::new();
        s.hash(&mut h);
        h.finish()
    };
    let p = &frame.pbr_passes[0];
    let mut items = p
        .objects
        .iter()
        .map(|o| {
            hash(&format!(
                "{:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?}",
                o.mesh.uid,
                o.materials
                    .iter()
                    .map(|m| m.map(|m| m.uid))
                    .collect::<Vec<_>>(),
                o.lightmap,
                o.model,
                o.normal_to_world,
                o.custom_data,
                o.reflection_plane,
                o.render_layer_mask
            ))
        })
        .collect::<Vec<_>>();
    let order = hash(&format!("{items:?}"));
    items.sort_unstable();
    let values = hash(&format!("{items:?}"));
    let ids = hash(&format!(
        "{:?}",
        p.objects.iter().map(|o| o.object_key).collect::<Vec<_>>()
    ));
    let lights = hash(&format!(
        "{:?}",
        p.lights
            .iter()
            .map(|l| (l.model, l.data))
            .collect::<Vec<_>>()
    ));
    let view = hash(&format!(
        "{:?} {:?} {:?} {:?} {:?} {:?}",
        p.camera, p.environment, p.exposure, p.baked_light_occlusion, p.dt, frame.number
    ));
    println!(
        "INPUT {mode:?} step={step} objects={} values={values:x} order={order:x} ids={ids:x} lights={lights:x} view={view:x}",
        items.len()
    );
}

fn compare(target: Target, project: &str, scratch: &Path, repeat_only: bool) {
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
    let mut failures = 0;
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
        let mut accepted_seconds = 0f64;
        for i in 0..12 {
            let frame = fixed_frame(&mut app);
            let p = &frame.pbr_passes[0];
            key = (p.view_key, p.target.id);
            accepted_seconds += f64::from(p.dt);
            if i == 0 || i == 11 {
                fingerprint(&frame, mode, i);
            }
            if i == 11 && mode == Legacy {
                frozen = Some(frame.clone());
            }
            submit(&mut device, shaders, &mut renderer, &mut app, &frame);
        }
        drain(&device);
        let report = block_on(renderer.submission_report(&device)).unwrap();
        assert_eq!(
            report.animation_seconds, accepted_seconds,
            "retries advanced shader time"
        );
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
        failures += mismatches;
        let (mut cluster_pages, mut instance_pages) = (0, 0);
        for p in &report.passes {
            cluster_pages += p.cluster_pages;
            instance_pages += p.instance_pages;
        }
        println!(
            "DRIVEN_CULL {project} {target:?} {mode:?} cluster_pages={cluster_pages} instance_pages={instance_pages} dispatches={}",
            3 * cluster_pages + instance_pages
        );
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
            verify_submission(&renderer, &device, key.0, mode, true);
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
        if repeat_only {
            // A single immutable renderer input isolates driver/asset problems
            // without claiming that the A/B/C acceptance suite was exercised.
            let frame = frozen.as_ref().unwrap();
            drop(renderer);
            let a = snapshot(&mut device, shaders, frame, Legacy, false, false);
            let b = snapshot(&mut device, shaders, frame, Legacy, false, false);
            let tag = format!("{project} {target:?} A/A");
            let n = difference(&tag, &a, &b, frame, true);
            assert_eq!(a.hot + b.hot + n, 0, "legacy repeatability failure");
            return;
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
    if std::env::var_os("FALX_VERIFY_TRACE").is_some() {
        let frame = frozen.as_ref().unwrap();
        let mut reference = None;
        for (tag, mode, clusters, hiz) in [
            ("A", Legacy, false, false),
            ("B", Cpu, false, false),
            ("I", Gpu, false, false),
            ("C", Gpu, true, false),
            ("H", Gpu, true, true),
        ] {
            let read = || {
                let mut device = open_device();
                assert_eq!(device.adapter_name(), adapter);
                snapshot(&mut device, shaders, frame, mode, clusters, hiz)
            };
            let sample = read();
            if let Some(a) = &reference {
                failures += difference(
                    &format!("{project} {target:?} A/{tag}"),
                    a,
                    &sample,
                    frame,
                    tag == "C" || tag == "B",
                );
            }
            let repeat = read();
            failures += sample.hot + repeat.hot;
            failures += difference(
                &format!("{project} {target:?} {tag}/{tag}"),
                &sample,
                &repeat,
                frame,
                false,
            );
            if tag == "A" {
                reference = Some(sample)
            }
        }
        assert_eq!(failures, 0, "image, depth or repeatability failure");
        return;
    }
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
            failures += affected;
            println!(
                "DRIVEN_FROZEN {project} {target:?} {mode:?} cluster={cluster} albedo={debug} pixels_gt1={affected} gt1={} gt8={} gt32={} max={}",
                delta[2..].iter().sum::<usize>(),
                delta[9..].iter().sum::<usize>(),
                delta[33..].iter().sum::<usize>(),
                delta.iter().rposition(|&n| n > 0).unwrap()
            );
        }
    }
    assert_eq!(
        failures, 0,
        "strict scene or frozen image comparison failed"
    );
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
            compare(target, project, &scratch, false);
            runs += 1;
        }
    }
    assert!(runs > 0, "no matching project or backend");
}

#[test]
#[ignore = "isolate intra-path pixel drift on one frozen real-world input"]
fn legacy_repeatability() {
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../build/verification/gpu-driven-render-v1");
    let project = std::env::var("FALX_VERIFY_PROJECT").unwrap();
    assert!(matches!(
        project.as_str(),
        "college-office" | "after-the-rain"
    ));
    let target = match std::env::var("FALX_VERIFY_BACKEND").unwrap().as_str() {
        "Vulkan" => Target::Vulkan,
        "Dx12" => Target::Dx12,
        _ => panic!("unknown backend"),
    };
    compare(target, &project, &scratch, true);
}
