#![cfg(target_os = "android")]

use android_activity::{AndroidApp, MainEvent, PollEvent, ndk::native_window::NativeWindow};
use falx_runtime::{
    application::Application,
    fileloader::{
        ANDROID_PACKAGE_TARGET,
        cooked::{CookedAsset, SceneAsset},
        mount::{MultiMountLoader, PakMount},
        shader::ShaderLibrary,
        streamer::{AsyncAssetStreamer, LoadAllAsyncPolicy},
        uid::{AssetUid, ResourceKind},
    },
    filesystem::{MemoryFileSystem, ready},
    foundation::{Error, Result, log},
    render::{
        Frame, LightingPath,
        pbr::{PbrRenderer, PbrShaders},
        render_frame,
    },
    wgpu_backend::{SurfaceTargetUnsafe, WgpuDevice, rwh},
};
use std::{
    collections::HashMap,
    ffi::CString,
    io::Read,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, TryRecvError, TrySendError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

include!(concat!(env!("OUT_DIR"), "/built_shaders.rs"));
const FRAME_TIME: Duration = Duration::from_millis(16);

enum StreamMessage {
    Asset(AssetUid, Arc<CookedAsset>),
    Settled,
}

struct MountedScene {
    entry_scene: SceneAsset,
    loader: MultiMountLoader,
}

fn parse_paks_json(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let trimmed = text.trim();
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        for part in inner.split(',') {
            let s = part.trim();
            if let Some(unquoted) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                && !unquoted.is_empty()
            {
                out.push(unquoted.replace("\\\"", "\"").replace("\\\\", "\\"));
            }
        }
    }
    out
}

fn open_mounted_scene(app: &AndroidApp) -> Result<MountedScene> {
    let pak_names = if let Some(mut manifest) = app.asset_manager().open(c"paks.json") {
        let mut text = String::new();
        let _ = manifest.read_to_string(&mut text);
        let parsed = parse_paks_json(&text);
        if parsed.is_empty() {
            vec!["game.fpak".to_owned()]
        } else {
            parsed
        }
    } else {
        vec!["game.fpak".to_owned()]
    };

    let mut loader = MultiMountLoader::default();
    let mut first_scene_uid = None;
    for (idx, name) in pak_names.iter().enumerate() {
        let c_name = CString::new(name.as_str())
            .map_err(|_| Error(format!("invalid APK asset name {name}")))?;
        let mut asset = app
            .asset_manager()
            .open(&c_name)
            .ok_or_else(|| Error(format!("missing APK asset {name}")))?;
        let mut bytes = Vec::new();
        asset.read_to_end(&mut bytes)?;
        let filesystem = MemoryFileSystem::from_file(name, bytes);
        let mount = ready(PakMount::open(filesystem, name, ANDROID_PACKAGE_TARGET))?;
        for (uid, meta) in mount.entries() {
            if meta.kind == ResourceKind::Scene && first_scene_uid.is_none() {
                first_scene_uid = Some(*uid);
            }
        }
        loader.mount(idx as i32, Box::new(mount));
    }

    let scene_uid =
        first_scene_uid.ok_or_else(|| Error("no scene entry found in APK .fpak assets".into()))?;
    let scene_asset = ready(loader.load_single(scene_uid))?;
    let CookedAsset::Scene(entry_scene) = scene_asset else {
        return Err(Error("failed to decode entry scene from APK pak".into()));
    };

    Ok(MountedScene {
        entry_scene,
        loader,
    })
}

struct Workers {
    size: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    frames: Receiver<Frame>,
    asset_io: JoinHandle<Result<()>>,
    game: JoinHandle<Result<()>>,
    render: JoinHandle<Result<()>>,
}

impl Workers {
    fn start(mounted: MountedScene) -> Result<Self> {
        let size = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (asset_tx, asset_rx) = sync_channel::<StreamMessage>(32);
        let (game_tx, game_rx) = sync_channel(1);
        let (frame_tx, frames) = sync_channel(1);

        let entry_for_io = mounted.entry_scene.clone();
        let loader = mounted.loader;
        let io_stop = Arc::clone(&stop);
        let asset_io = thread::Builder::new()
            .name("Falx AssetIO".into())
            .spawn(move || -> Result<()> {
                falx_runtime::profile_thread!("Falx AssetIO");
                let mut streamer = AsyncAssetStreamer::new(LoadAllAsyncPolicy::default());
                streamer.enqueue_dependencies(&CookedAsset::Scene(entry_for_io));
                while !io_stop.load(Ordering::Acquire) {
                    let batch = streamer.next_batch();
                    if batch.is_empty() {
                        let _ = asset_tx.send(StreamMessage::Settled);
                        break;
                    }
                    for (generation, uid) in batch {
                        if io_stop.load(Ordering::Acquire) {
                            return Ok(());
                        }
                        falx_runtime::profile_scope!(
                            falx_runtime::profiler::MODULE_CPU,
                            "AssetIO::LoadSingle"
                        );
                        match ready(loader.load_single(uid)) {
                            Ok(asset) => {
                                streamer.complete(generation, uid, &asset);
                                if asset_tx
                                    .send(StreamMessage::Asset(uid, Arc::new(asset)))
                                    .is_err()
                                {
                                    return Ok(());
                                }
                            }
                            Err(err) => {
                                log::warn!(
                                    target: "falx::stream",
                                    "Android async asset {uid} failed: {err}"
                                );
                                streamer.fail(generation, uid, err.0);
                            }
                        }
                    }
                }
                Ok(())
            })?;

        let entry_scene = mounted.entry_scene;
        let game_size = Arc::clone(&size);
        let game_stop = Arc::clone(&stop);
        let game =
            thread::Builder::new()
                .name("Falx Game".into())
                .spawn(move || -> Result<()> {
                    falx_runtime::profile_thread!("Falx Game");
                    let mut app = Application::default();
                    app.load_scene_asset(&entry_scene, 1, 1)?;
                    let origin = std::time::Instant::now();
                    let mut stream_settled = false;
                    let mut frame_seq = 0_u64;
                    while !game_stop.load(Ordering::Acquire) {
                        if !stream_settled {
                            loop {
                                match asset_rx.try_recv() {
                                    Ok(StreamMessage::Asset(uid, asset)) => {
                                        app.assets.upsert_cooked(uid, asset.as_ref());
                                    }
                                    Ok(StreamMessage::Settled) => {
                                        stream_settled = true;
                                        log::info!(target: "falx::stream", "Android async asset streaming settled");
                                        break;
                                    }
                                    Err(TryRecvError::Empty) => break,
                                    Err(TryRecvError::Disconnected) => {
                                        stream_settled = true;
                                        break;
                                    }
                                }
                            }
                        }
                        let dimensions = game_size.load(Ordering::Acquire);
                        if dimensions != 0 {
                            app.resize((dimensions >> 32) as u32, dimensions as u32);
                            let dt = app.elapsed_seconds(origin.elapsed().as_secs_f64());
                            let frame_id = frame_seq;
                            frame_seq = frame_seq.wrapping_add(1);
                            app.set_frame_number(frame_id);
                            let extracted = app.game(dt)?;
                            if let Err(TrySendError::Disconnected(_)) = game_tx.try_send((
                                frame_id,
                                extracted,
                                app.pipelines.clone(),
                                app.targets.clone(),
                            )) {
                                break;
                            }
                        }
                        thread::sleep(FRAME_TIME);
                    }
                    Ok(())
                })?;
        let render =
            thread::Builder::new()
                .name("Falx Render".into())
                .spawn(move || -> Result<()> {
                    falx_runtime::profile_thread!("Falx Render");
                    let mut scenes = HashMap::new();
                    for (frame_id, extracted, pipelines, targets) in game_rx {
                        let frame = render_frame(
                            frame_id,
                            &mut scenes,
                            extracted,
                            &pipelines,
                            &targets,
                        )?;
                        if frame_tx.send(frame).is_err() {
                            break;
                        }
                    }
                    Ok(())
                });
        let render = match render {
            Ok(render) => render,
            Err(error) => {
                stop.store(true, Ordering::Release);
                let _ = game.join();
                let _ = asset_io.join();
                return Err(error.into());
            }
        };
        Ok(Self {
            size,
            stop,
            frames,
            asset_io,
            game,
            render,
        })
    }

    fn set_size(&self, size: [u32; 2]) {
        let [width, height] = size;
        self.size.store(
            (u64::from(width) << 32) | u64::from(height),
            Ordering::Release,
        );
    }

    fn finish(self) -> Result<()> {
        self.stop.store(true, Ordering::Release);
        drop(self.frames);
        let game = self.game.join();
        let render = self.render.join();
        let asset_io = self.asset_io.join();
        game.map_err(|_| Error("Android Game worker panicked".into()))??;
        render.map_err(|_| Error("Android Render worker panicked".into()))??;
        asset_io.map_err(|_| Error("Android AssetIO worker panicked".into()))??;
        Ok(())
    }
}

struct Surface {
    pbr: PbrRenderer,
    device: WgpuDevice,
    window: NativeWindow,
    presented: Option<[u32; 2]>,
}

impl Surface {
    fn new(window: NativeWindow, lighting_path: LightingPath) -> Result<Self> {
        let target = SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(rwh::RawDisplayHandle::Android(
                rwh::AndroidDisplayHandle::new(),
            )),
            raw_window_handle: rwh::RawWindowHandle::AndroidNdk(rwh::AndroidNdkWindowHandle::new(
                window.ptr().cast(),
            )),
        };
        let device = pollster::block_on(unsafe { WgpuDevice::vulkan(target) })?;
        log::info!(target: "falx::rhi", "Android graphics adapter: {}", device.adapter_name());
        let mut pbr = PbrRenderer::default();
        pbr.set_lighting_path(lighting_path);
        log::info!(target: "falx::render", "Lighting path: {}", lighting_path.as_str());
        Ok(Self {
            pbr,
            device,
            window,
            presented: None,
        })
    }

    fn size(&self) -> [u32; 2] {
        [
            self.window.width().clamp(0, 8192) as u32,
            self.window.height().clamp(0, 8192) as u32,
        ]
    }

    fn draw(&mut self, frame: Frame, size: [u32; 2], library: &ShaderLibrary) -> Result<()> {
        let matching_target = frame
            .first_target()
            .is_some_and(|target| [target.width, target.height] == size);
        if !matching_target || frame.pbr_passes.is_empty() {
            return Ok(());
        }
        #[cfg(feature = "profiler")]
        let frame_start_ns = falx_runtime::profiler::now_ns();
        let drawn = self.pbr.draw(
            &mut self.device,
            unsafe { PbrShaders::embedded_native(library) },
            &frame,
        )?;
        #[cfg(feature = "profiler")]
        if drawn {
            let frame_end_ns = falx_runtime::profiler::now_ns();
            falx_runtime::profiler::record_frame_summary(
                frame.number,
                frame_start_ns,
                frame_end_ns,
                frame_end_ns.saturating_sub(frame_start_ns),
                0,
            );
        }
        if drawn && self.presented != Some(size) {
            log::info!(
                target: "falx::render",
                "Android Vulkan presented {}x{} using offline SPIR-V",
                size[0], size[1]
            );
            log::info!(
                target: "falx::render",
                "PBR required PSOs warmed: {}",
                self.pbr.last_frame_prewarmed()
            );
            self.presented = Some(size);
        }
        Ok(())
    }
}

fn render_loop(
    app: &AndroidApp,
    workers: &Workers,
    library: &ShaderLibrary,
    lighting_path: LightingPath,
) -> Result<()> {
    let mut resumed = false;
    let mut window_ready = false;
    let mut stopped = false;
    let mut surface: Option<Surface> = None;
    while !stopped {
        let timeout = (resumed && window_ready).then_some(FRAME_TIME);
        app.poll_events(timeout, |event| {
            if let PollEvent::Main(event) = event {
                match event {
                    MainEvent::InitWindow { .. } => {
                        surface = None;
                        window_ready = true;
                    }
                    MainEvent::TerminateWindow { .. } => {
                        workers.set_size([0, 0]);
                        window_ready = false;
                        surface = None;
                    }
                    MainEvent::Resume { .. } => {
                        resumed = true;
                        log::info!(target: "falx::launcher", "Android Activity resumed");
                    }
                    MainEvent::Pause | MainEvent::Stop => {
                        resumed = false;
                        workers.set_size([0, 0]);
                        surface = None;
                        log::info!(target: "falx::launcher", "Android Activity paused");
                    }
                    MainEvent::Destroy => stopped = true,
                    MainEvent::InputAvailable => {
                        if let Ok(mut input) = app.input_events_iter() {
                            while input.next(|_| android_activity::InputStatus::Unhandled) {}
                        }
                    }
                    _ => {}
                }
            }
        });
        if stopped || !resumed || !window_ready {
            while workers.frames.try_recv().is_ok() {}
            continue;
        }
        if surface.is_none()
            && let Some(window) = app.native_window()
        {
            surface = Some(Surface::new(window, lighting_path)?);
        }
        if let Some(surface) = &mut surface {
            let size = surface.size();
            workers.set_size(size);
            if size.contains(&0) {
                continue;
            }
            if let Ok(frame) = workers.frames.try_recv() {
                surface.draw(frame, size, library)?;
            }
            surface.device.check()?;
        }
        if workers.game.is_finished() || workers.render.is_finished() {
            break;
        }
    }
    Ok(())
}

fn run(app: &AndroidApp) -> Result<()> {
    falx_runtime::profile_thread!("Falx RHI");
    #[cfg(feature = "profiler")]
    let _profiler_server = {
        let external_toml = app
            .external_data_path()
            .and_then(|dir| std::fs::read_to_string(dir.join("profiler.toml")).ok());
        let apk_toml = app.asset_manager().open(c"profiler.toml").and_then(|mut f| {
            let mut s = String::new();
            f.read_to_string(&mut s).ok().map(|_| s)
        });
        let cfg = falx_runtime::profiler::remote::resolve_android_config(
            external_toml.as_deref(),
            apk_toml.as_deref(),
        );
        if cfg.enabled {
            match falx_runtime::profiler::remote::ProfilerTcpServer::start(
                &cfg.bind_addr(),
                falx_runtime::profiler::PlatformKind::AndroidVulkan,
                "FalxAndroid".into(),
                "Android Vulkan".into(),
            ) {
                Ok(srv) => {
                    log::info!(
                        target: "falx::profiler",
                        "Android profiler listening on {}",
                        srv.address()
                    );
                    Some(srv)
                }
                Err(err) => {
                    log::warn!(
                        target: "falx::profiler",
                        "Android profiler listener failed: {err}"
                    );
                    None
                }
            }
        } else {
            None
        }
    };
    let bytes = RENDER_SHADERS.ok_or_else(|| {
        Error("missing embedded SPIR-V library. Build through falx-cli export".into())
    })?;
    let library = ShaderLibrary::decode(bytes)?;
    let mounted = open_mounted_scene(app)?;
    let lighting_path = mounted.entry_scene.lighting_path;
    let workers = Workers::start(mounted)?;
    let rendered = render_loop(app, &workers, &library, lighting_path);
    let finished = workers.finish();
    rendered.and(finished)
}

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    log::init(log::Config::default());
    if let Err(error) = run(&app) {
        log::error!(target: "falx::launcher", "{error}");
    }
}
