//! Explicit, local Vulkan replay of a cooked scene. No gameplay code is compiled.
//! Set FALX_SSR_REPLAY to a JSON file under build/verification, then run
//! cargo test --release --locked -j 1 -p falx-cli --features scene-gpu
//! ssr_scene::replay -- --ignored --exact --nocapture
//! Beside the JSON, supply project/ (a disposable copy) and a shader root
//! containing engine/assets/shaders. Example (repeat poses for warmup):
//! {"shader_root":"base","output":"trial","ssr":true,"frames":[
//! {"eye":[0,1,0],"look_at":[0,1,-1],"fov_y":0.8,"save":true}]}
//! Optional plane_entity adds a local horizontal reflector to a scene copy.
//! Frames are 1920x1080 RGBA8 in row order. GPU timestamps exclude readback.

use crate::{Target, project_assets};
use falx_runtime::{
    application::Application,
    fileloader::cooked::CookedAsset,
    fileloader::shader_v2::SHADER_LIB_V2_VERSION,
    foundation::{
        CameraPose, WorldId,
        binary::{hex_encode, sha256},
        tasks::block_on,
    },
    profiler::{self, ProfilerChunkPayload},
    render::{
        LightingPath, PostProcessSettings, TargetKind,
        graph::{RgCaptureMode, RgDebugSnapshot},
        pbr::{PbrRenderer, PbrShaders},
    },
    rhi::gpu::Device,
    scene::components::PlanarReflection,
    wgpu_backend::WgpuDevice,
};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, path::Path, time::Instant};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replay {
    shader_root: String,
    output: String,
    ssr: bool,
    plane_entity: Option<u32>,
    post_process: Option<PostProcessSettings>,
    frames: Vec<Pose>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pose {
    eye: [f32; 3],
    look_at: [f32; 3],
    fov_y: f32,
    #[serde(default)]
    save: bool,
}

fn gpu_times() {
    profiler::stop_session(profiler::SessionEndReason::Stopped);
    let mut names = BTreeMap::new();
    let mut scopes = Vec::new();
    for chunk in profiler::drain_chunks() {
        let strings = match profiler::decode_chunk(&chunk).unwrap().0.payload {
            ProfilerChunkPayload::SessionHeader(header) => header.metadata.strings,
            ProfilerChunkPayload::MetadataDelta(delta) => delta.strings,
            ProfilerChunkPayload::EventBatch(batch) => {
                scopes.extend(batch.gpu_scopes);
                continue;
            }
            _ => continue,
        };
        names.extend(strings.into_iter().map(|s| (s.id, s.text)));
    }
    for scope in scopes {
        let members: Vec<_> = scope
            .member_pass_strs
            .iter()
            .map(|id| names[id].as_str())
            .collect();
        println!(
            "gpu {} {} {} {:?}",
            scope.frame_id,
            scope.end_ns - scope.start_ns,
            names[&scope.name_str],
            members
        );
    }
}

#[test]
#[ignore = "needs an explicit trusted project copy and a Windows Vulkan adapter"]
fn replay() -> crate::Result<()> {
    let verification = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../build/verification")
        .canonicalize()?;
    let spec = fs::canonicalize(std::env::var("FALX_SSR_REPLAY")?)?;
    let dir = spec.parent().unwrap();
    assert!(dir.starts_with(verification));
    let replay: Replay = serde_json::from_slice(&fs::read(&spec)?)?;
    assert!(replay.frames.iter().any(|f| f.save));
    let project = dir.join("project").canonicalize()?;
    let root = dir.join(replay.shader_root).canonicalize()?;
    assert!(project.starts_with(dir) && root.starts_with(dir));
    let output = dir.join(replay.output);
    assert_eq!(output.parent(), Some(dir));
    fs::create_dir(&output)?;

    let loaded = project_assets::load_project_store(&project)?;
    let store = loaded.store.as_ref();
    let target = Target::Vulkan;
    let (sources, requests) = project_assets::collect_project_shader_requests_v2(
        store,
        &loaded.registry,
        target,
        Some(LightingPath::Deferred),
    )?;
    let library = falx_shader_build::build_library_v2(
        &root,
        &sources,
        &requests,
        target.shader_target(),
        false,
    )
    .expect("Vulkan project shader compilation");
    println!(
        "FLXSHD02 v{SHADER_LIB_V2_VERSION} sha256={}",
        hex_encode(&sha256(&library.encode()?))
    );
    // SAFETY: all variants were compiled and reflected together directly above
    // with this executable's compiler, without loading native shader binaries.
    let shaders = unsafe { PbrShaders::embedded_native(&library) };
    let (mut assets, _) = project_assets::cook_store_project(
        store,
        &loaded.manifest,
        &loaded.registry,
        target.cook_platform(),
    )?;
    let Some(CookedAsset::Scene(mut scene)) = assets.remove(&loaded.manifest.entry_scene) else {
        panic!("expected a scene entry point");
    };
    // Source scene records do not serialize the file-local model table.
    falx_build::mesh_source::project_scene(&mut scene, |id| {
        Ok(loaded.registry.model(id).cloned())
    })?;
    loaded.settings.apply_to_scene(&mut scene);
    scene.lighting_path = LightingPath::Deferred;
    scene.post_process.ssr = replay.ssr;
    if let Some(id) = replay.plane_entity {
        let obj = scene
            .entities
            .iter_mut()
            .find(|e| e.id == id)
            .expect("plane receiver");
        assert!(obj.read::<PlanarReflection>()?.is_none());
        obj.put(PlanarReflection {
            plane: [0., 1., 0., 0.],
        });
    }

    let mut app = Application::default();
    println!(
        "scene entities={} assets={} shaders={}",
        scene.entities.len(),
        assets.len(),
        library.shaders.len()
    );
    // This test has no async IO host. Hold the cooked closure across the
    // entire camera route, including meshes outside the initial frustum.
    let mut leases = Vec::with_capacity(assets.len());
    for (uid, asset) in assets {
        let kind = asset.kind();
        app.install_streamed_asset(uid, asset);
        leases.push(app.lifecycle.acquire_cpu_lease(uid, kind, 255, true));
    }
    let world = WorldId(1);
    app.load_owned_world_in_slot(world, scene, 1920, 1080)?;
    app.set_active_world(world)?;
    for target in app.targets.values_mut() {
        target.kind = TargetKind::Texture;
    }
    let home = app.camera_pose().expect("scene camera");
    let mut device = block_on(WgpuDevice::vulkan_headless())?;
    let mut renderer = PbrRenderer::default();
    renderer.set_lighting_path(LightingPath::Deferred);
    println!(
        "adapter={} timestamps={}",
        device.adapter_name(),
        device.timestamp_query_supported()
    );
    profiler::hud_reset();
    profiler::start_session(profiler::CAT_GPU);
    let mut checked = false;
    for (i, pose) in replay.frames.iter().enumerate() {
        app.set_camera(CameraPose {
            eye: pose.eye,
            look_at: pose.look_at,
            fov_y: pose.fov_y,
            ..home
        })?;
        let mut frame = app.frame(1. / 60.)?;
        assert_eq!(frame.pbr_passes.len(), 1);
        let pass = &mut frame.pbr_passes[0];
        assert_eq!(pass.camera.eye, pose.eye);
        assert_eq!(pass.camera.look_at, pose.look_at);
        assert_eq!(pass.camera.fov_y, pose.fov_y);
        if let Some(post) = replay.post_process {
            pass.post_process = post;
        }
        pass.post_process.ssr = replay.ssr;
        pass.shadow_map_size = loaded.settings.shadow_map_size;
        let target = pass.target;
        if pose.save && !checked {
            println!(
                "camera={:?} objects={} lights={} post={:?}",
                pass.camera,
                pass.objects.len(),
                pass.lights.len(),
                pass.post_process
            );
            assert!(!pass.objects.is_empty());
            assert!(pass.post_process.taa);
            renderer.set_rg_capture_mode(RgCaptureMode::CaptureNextFrame);
        }
        let (uploads, evictions) = app.take_frame_gpu_ops();
        renderer.sync_gpu_residency(
            &device,
            Some(&app.assets),
            frame.number,
            &uploads,
            &evictions,
        )?;
        let start = Instant::now();
        assert!(renderer.draw(&mut device, shaders, &frame)?);
        let counts = device.last_submission_rendering_counts();
        let ticket = device.queue().submit(vec![])?;
        block_on(device.queue().wait(ticket))?;
        device.poll_profiler_gpu();
        let wall = start.elapsed();
        app.apply_gpu_residency_events(renderer.drain_gpu_residency_events());
        drop(app.drain_streaming_outputs());
        drop(app.drain_lifecycle_actions());
        let hud = profiler::hud_snapshot();
        println!(
            "frame {i} {} {} {:?} {} {} {}",
            frame.number,
            wall.as_nanos(),
            hud.gpu_ms.filter(|_| hud.gpu_frame_id == frame.number),
            counts.draw_calls,
            counts.triangles,
            renderer.transient_bytes()
        );
        if !pose.save {
            continue;
        }
        if !checked {
            let snapshot =
                RgDebugSnapshot::decode_binary(renderer.last_rg_snapshot().expect("graph"))?;
            let passes: Vec<_> = snapshot
                .passes
                .iter()
                .filter(|p| !p.is_culled && p.exec_order.is_some())
                .map(|p| p.name.as_str())
                .collect();
            println!("executed {passes:?}");
            for res in &snapshot.resources {
                if !res.is_culled && (res.name.contains("Ssr") || res.name.contains("History")) {
                    println!(
                        "resource {} {}x{} {}",
                        res.name, res.width, res.height, res.format
                    );
                }
            }
            for pass in ["PostSsrTrace", "PostSsrDenoise"] {
                assert_eq!(passes.contains(&pass), replay.ssr, "{pass}");
            }
            assert!(passes.contains(&"Transparent"));
            checked = true;
        }
        let rgba = block_on(device.read_rgba(renderer.output(target.id).unwrap()))?;
        assert_eq!(rgba.len(), 1920 * 1080 * 4);
        assert!(
            rgba.chunks_exact(4).any(|p| p[..3] != [0, 0, 0]),
            "empty frame {i}"
        );
        fs::write(output.join(format!("{i:03}.rgba")), rgba)?;
    }
    gpu_times();
    for lease in leases {
        app.lifecycle.release_lease(lease);
    }
    Ok(())
}
