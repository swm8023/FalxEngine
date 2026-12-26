#![cfg(target_os = "android")]

use android_activity::{
    AndroidApp, InputStatus, MainEvent, PollEvent,
    input::{InputEvent as AndroidInputEvent, KeyAction, Keycode, MotionAction},
    ndk::native_window::NativeWindow,
};
use falx_runtime::{
    application::Application,
    fileloader::{
        ANDROID_PACKAGE_TARGET,
        cooked::{
            CookedAsset, SceneAsset, SectionAsset, WorldManifest, world_manifest_uid_for_scene,
        },
        mount::{MultiMountLoader, PakMount},
        native_stream::{
            NativeSource, StreamCommand, StreamMessage, stream_package_with_commands,
            stream_world_with_commands,
        },
        shader_v2::ShaderLibraryV2,
        uid::{AssetUid, ResourceKind},
    },
    filesystem::{FileSlice, FileSystem, MemoryFileSystem, ready},
    foundation::{Error, Result, WorldId, log},
    gameplay::PlayConfig,
    input::{InputEvent, KeyCode},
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
        mpsc::{Receiver, Sender, TryRecvError, TrySendError, channel, sync_channel},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

include!(concat!(env!("OUT_DIR"), "/built_shaders.rs"));
const FRAME_TIME: Duration = Duration::from_millis(16);

enum EntryWorld {
    Legacy(SceneAsset),
    Partitioned {
        manifest: WorldManifest,
        persistent_section: SectionAsset,
    },
}

impl EntryWorld {
    fn lighting_path(&self) -> LightingPath {
        match self {
            Self::Legacy(scene) => scene.lighting_path,
            Self::Partitioned { manifest, .. } => manifest.lighting_path,
        }
    }
}

struct MountedScene {
    entry_scene_uid: AssetUid,
    entry: EntryWorld,
    play_config: PlayConfig,
    extra_roots: Vec<AssetUid>,
    lighting_path: Option<LightingPath>,
    shadow_map_size: Option<u32>,
    streaming_budget: Option<falx_runtime::residency::AssetBudgetConfig>,
    library: ShaderLibraryV2,
    loader: NativeSource,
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

fn mount_package(
    loader: &mut MultiMountLoader,
    priority: i32,
    name: &str,
    fs: impl FileSystem + Send + Sync + 'static,
) -> Result<Option<AssetUid>> {
    let mount = ready(PakMount::open(fs, name, ANDROID_PACKAGE_TARGET))?;
    let scene = mount
        .entries()
        .iter()
        .find_map(|(uid, meta)| (meta.kind == ResourceKind::Scene).then_some(*uid));
    loader.mount(priority, Box::new(mount));
    Ok(scene)
}

fn open_mounted_scene(app: &AndroidApp) -> Result<MountedScene> {
    #[cfg(feature = "project-gameplay")]
    falx_runtime::gameplay::bridge::set_factory(Some(falx_gameplay::create));
    let raw = if let Some(mut boot_file) = app.asset_manager().open(c"boot.json") {
        let mut bytes = Vec::new();
        boot_file.read_to_end(&mut bytes)?;
        Some(bytes)
    } else {
        None
    };

    let (boot, server) = NativeSource::bootstrap(
        option_env!("FALX_CLOUD"),
        raw.as_deref(),
        "android",
        app.internal_data_path().map(|dir| dir.join("cache")),
    )?;
    let pak_names = if server.is_some() {
        Vec::new()
    } else if let Some(paks) = boot
        .as_ref()
        .filter(|b| !b.paks.is_empty())
        .map(|b| b.paks.clone())
    {
        paks
    } else if let Some(mut manifest) = app.asset_manager().open(c"paks.json") {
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
        // Our APK writer stores paks uncompressed, so the VFS can read just
        // the requested ranges. Retain compatibility with repacked APKs.
        let scene = if let Ok(fd) = asset.open_file_descriptor() {
            let slice = FileSlice::new(name, fd.fd.into(), fd.offset as u64, fd.size as u64)?;
            mount_package(&mut loader, idx as i32, name, slice)?
        } else {
            let mut bytes = Vec::new();
            asset.read_to_end(&mut bytes)?;
            let fs = MemoryFileSystem::from_file(name, bytes);
            mount_package(&mut loader, idx as i32, name, fs)?
        };
        first_scene_uid = first_scene_uid.or(scene);
    }

    let scene_uid = boot
        .as_ref()
        .map(|b| b.entry_scene)
        .or(first_scene_uid)
        .ok_or_else(|| Error("no scene entry found in APK .fpak assets".into()))?;
    let loader = server.unwrap_or(NativeSource::Local(loader));
    let manifest_uid_hint = boot
        .as_ref()
        .and_then(|b| b.world_manifests.get(&scene_uid).copied())
        .or_else(|| Some(world_manifest_uid_for_scene(scene_uid)));
    let entry = if let Some(m_uid) = manifest_uid_hint
        && let Ok(CookedAsset::WorldManifest(manifest)) = loader.entry(m_uid)
        && let Ok(CookedAsset::Section(persistent_section)) =
            loader.entry(manifest.persistent_section)
    {
        EntryWorld::Partitioned {
            manifest,
            persistent_section,
        }
    } else {
        let scene_asset = loader.entry(scene_uid)?;
        let CookedAsset::Scene(entry_scene) = scene_asset else {
            return Err(Error("failed to decode entry scene from APK pak".into()));
        };
        EntryWorld::Legacy(entry_scene)
    };

    let mut extra_roots = Vec::new();
    let (play_config, lighting_path, shadow_map_size, streaming_budget) = if let Some(b) = boot {
        if let Some(u) = b.default_font {
            extra_roots.push(u);
        }
        (
            PlayConfig {
                world_id: WorldId(1),
                default_font: b.default_font,
                scenes: b.scenes,
                ui_layouts: b.ui_layouts,
                ..Default::default()
            },
            b.lighting_path,
            b.shadow_map_size,
            b.streaming_budget,
        )
    } else {
        (PlayConfig::default(), None, None, None)
    };

    Ok(MountedScene {
        library: loader.startup_library(RENDER_SHADERS)?,
        entry_scene_uid: scene_uid,
        entry,
        play_config,
        extra_roots,
        lighting_path,
        shadow_map_size,
        streaming_budget,
        loader,
    })
}

struct Workers {
    size: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    input_tx: Sender<InputEvent>,
    gpu_ev_tx: Sender<Vec<falx_runtime::residency::GpuResidencyEvent>>,
    frames: Receiver<(
        Frame,
        Vec<(AssetUid, ResourceKind)>,
        Vec<(AssetUid, ResourceKind)>,
    )>,
    asset_io: JoinHandle<Result<()>>,
    game: JoinHandle<Result<()>>,
    render: JoinHandle<Result<()>>,
}

impl Workers {
    fn start(mounted: MountedScene, activity: AndroidApp) -> Result<Self> {
        let size = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (input_tx, input_rx) = channel::<InputEvent>();
        let (cmd_tx, cmd_rx) = channel::<StreamCommand>();
        let (gpu_ev_tx, gpu_ev_rx) = channel::<Vec<falx_runtime::residency::GpuResidencyEvent>>();
        let (asset_tx, asset_rx) = sync_channel::<StreamMessage>(32);
        let (game_tx, game_rx) = sync_channel(1);
        let (frame_tx, frames) = sync_channel(1);

        let entry_root = match &mounted.entry {
            EntryWorld::Legacy(s) => Ok(s.clone()),
            EntryWorld::Partitioned {
                persistent_section, ..
            } => Err(persistent_section.clone()),
        };
        let extra_roots = mounted.extra_roots;
        let loader = mounted.loader;
        let io_stop = Arc::clone(&stop);
        let asset_io =
            thread::Builder::new()
                .name("Falx AssetIO".into())
                .spawn(move || -> Result<()> {
                    falx_runtime::profile_thread!("Falx AssetIO");
                    match entry_root {
                        Ok(scene) => stream_package_with_commands(
                            scene,
                            extra_roots,
                            loader,
                            &io_stop,
                            cmd_rx,
                            asset_tx,
                        ),
                        Err(sec0) => stream_world_with_commands(
                            sec0,
                            extra_roots,
                            loader,
                            &io_stop,
                            cmd_rx,
                            asset_tx,
                        ),
                    }
                })?;

        let entry_scene_uid = mounted.entry_scene_uid;
        let entry = mounted.entry;
        let play_config = mounted.play_config;
        let shadow_map_size = mounted.shadow_map_size;
        let streaming_budget = mounted.streaming_budget;
        let game_size = Arc::clone(&size);
        let game_stop = Arc::clone(&stop);
        let game =
            thread::Builder::new()
                .name("Falx Game".into())
                .spawn(move || -> Result<()> {
                    falx_runtime::profile_thread!("Falx Game");
                    let mut app = Application::default();
                    if let Some(budget) = streaming_budget {
                        app.lifecycle.set_budget(budget);
                    }
                    if let Some(sz) = shadow_map_size {
                        for p in app.pipelines.values_mut() {
                            p.shadow_map_size = sz;
                        }
                    }
                    match entry {
                        EntryWorld::Legacy(entry_scene) => {
                            app.assets
                                .upsert_scene(entry_scene_uid, Arc::new(entry_scene.clone()));
                            app.start_play_session(
                                play_config,
                                Some(entry_scene_uid),
                                &entry_scene,
                                1,
                                1,
                            )?;
                        }
                        EntryWorld::Partitioned {
                            manifest,
                            persistent_section,
                        } => {
                            app.assets.upsert_section(
                                manifest.persistent_section,
                                Arc::new(persistent_section.clone()),
                            );
                            app.start_play_session_world_manifest(
                                play_config,
                                Some(entry_scene_uid),
                                manifest,
                                &persistent_section,
                                1,
                                1,
                            )?;
                        }
                    }
                    let origin = std::time::Instant::now();
                    let mut frame_seq = 0_u64;
                    let mut failed = Vec::new();
                    while !game_stop.load(Ordering::Acquire) {
                        while let Ok(events) = gpu_ev_rx.try_recv() {
                            app.apply_gpu_residency_events(events);
                        }
                        for _ in 0..16 {
                            match asset_rx.try_recv() {
                                Ok(StreamMessage::Asset(uid, asset)) => {
                                    app.install_streamed_asset(uid, *asset);
                                }
                                Ok(StreamMessage::RequiredFailed(uid)) => {
                                    if failed.is_empty() { show_retry(&activity, false); }
                                    failed.push(uid);
                                }
                                Ok(StreamMessage::Settled) => {
                                    log::info!(target: "falx::stream", "Android async asset streaming settled");
                                }
                                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                            }
                        }
                        while let Ok(ev) = input_rx.try_recv() {
                            if matches!(ev, InputEvent::TouchStart { .. }) && !failed.is_empty() {
                                for uid in failed.drain(..) {
                                    let _ = cmd_tx.send(StreamCommand::Enqueue {
                                        uid,
                                        kind: None,
                                        required: true,
                                    });
                                }
                                continue;
                            }
                            app.push_input_event(ev);
                        }
                        let dimensions = game_size.load(Ordering::Acquire);
                        if dimensions != 0 {
                            app.resize((dimensions >> 32) as u32, dimensions as u32);
                            let dt = app.elapsed_seconds(origin.elapsed().as_secs_f64());
                            let frame_id = frame_seq;
                            frame_seq = frame_seq.wrapping_add(1);
                            app.set_frame_number(frame_id);
                            let extracted = app.game(dt)?;
                            let ui_passes = app.take_ui_passes();
                            let (preuploads, evictions) = app.take_frame_gpu_ops();
                            for action in app.drain_lifecycle_actions() {
                                match action {
                                    falx_runtime::residency::LifecycleAction::RequestLoad {
                                        uid,
                                        kind,
                                        required,
                                        ..
                                    } => {
                                        let _ = cmd_tx.send(StreamCommand::Enqueue {
                                            uid,
                                            kind: Some(kind),
                                            required,
                                        });
                                    }
                                    falx_runtime::residency::LifecycleAction::CancelLoad {
                                        uid, ..
                                    } => {
                                        let _ = cmd_tx.send(StreamCommand::Cancel(uid));
                                    }
                                    falx_runtime::residency::LifecycleAction::EvictAsset { .. } => {}
                                }
                            }
                            if let Some(next_scene) = app.take_scene_stream_request() {
                                let _ = cmd_tx.send(StreamCommand::LoadScene(next_scene));
                            }
                            if let Err(TrySendError::Disconnected(_)) = game_tx.try_send((
                                frame_id,
                                extracted,
                                ui_passes,
                                preuploads,
                                evictions,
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
                    for (
                        frame_id,
                        extracted,
                        ui_passes,
                        preuploads,
                        evictions,
                        pipelines,
                        targets,
                    ) in game_rx
                    {
                        let mut frame =
                            render_frame(frame_id, &mut scenes, extracted, &pipelines, &targets)?;
                        frame.ui_passes = ui_passes;
                        if frame_tx.send((frame, preuploads, evictions)).is_err() {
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
            input_tx,
            gpu_ev_tx,
            frames,
            asset_io,
            game,
            render,
        })
    }

    fn push_input(&self, ev: InputEvent) {
        let _ = self.input_tx.send(ev);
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
    last_warm: Option<bool>,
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
            last_warm: None,
        })
    }

    fn size(&self) -> [u32; 2] {
        [
            self.window.width().clamp(0, 8192) as u32,
            self.window.height().clamp(0, 8192) as u32,
        ]
    }

    fn draw(
        &mut self,
        frame: Frame,
        preuploads: &[(AssetUid, ResourceKind)],
        evictions: &[(AssetUid, ResourceKind)],
        size: [u32; 2],
        library: &ShaderLibraryV2,
    ) -> Result<()> {
        let matching_target = frame
            .first_target()
            .is_some_and(|target| [target.width, target.height] == size);
        if !matching_target || frame.pbr_passes.is_empty() {
            return Ok(());
        }
        let _ = self.pbr.sync_gpu_residency(
            &self.device,
            frame.pbr_passes.first().map(|p| &p.assets),
            frame.number,
            preuploads,
            evictions,
        );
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
            self.presented = Some(size);
        }
        let warm = self.pbr.last_frame_prewarmed();
        if drawn && self.last_warm != Some(warm) {
            log::info!(target: "falx::render", "PBR required PSOs warmed: {warm}");
            self.last_warm = Some(warm);
        }
        Ok(())
    }
}

fn render_loop(
    app: &AndroidApp,
    workers: &Workers,
    library: &ShaderLibraryV2,
    lighting_path: LightingPath,
    mut resumed: bool,
) -> Result<()> {
    let mut window_ready = app.native_window().is_some();
    let mut stopped = false;
    let mut surface: Option<Surface> = None;
    let mut dpi = if window_ready {
        android_dpi(app, workers)
    } else {
        1.0
    };
    while !stopped {
        let timeout = (resumed && window_ready).then_some(FRAME_TIME);
        app.poll_events(timeout, |event| {
            if let PollEvent::Main(event) = event {
                match event {
                    MainEvent::InitWindow { .. } => {
                        surface = None;
                        window_ready = true;
                        dpi = android_dpi(app, workers);
                    }
                    MainEvent::TerminateWindow { .. } => {
                        workers.push_input(InputEvent::FocusLost);
                        workers.set_size([0, 0]);
                        window_ready = false;
                        surface = None;
                    }
                    MainEvent::Resume { .. } => {
                        resumed = true;
                        log::info!(target: "falx::launcher", "Android Activity resumed");
                    }
                    MainEvent::Pause | MainEvent::Stop => {
                        workers.push_input(InputEvent::FocusLost);
                        resumed = false;
                        workers.set_size([0, 0]);
                        surface = None;
                        log::info!(target: "falx::launcher", "Android Activity paused");
                    }
                    MainEvent::Destroy => stopped = true,
                    MainEvent::LostFocus => workers.push_input(InputEvent::FocusLost),
                    MainEvent::ConfigChanged { .. } => dpi = android_dpi(app, workers),
                    MainEvent::InputAvailable => {
                        if let Ok(mut input) = app.input_events_iter() {
                            while input.next(|ev| {
                                forward_android_input(ev, workers, dpi);
                                InputStatus::Handled
                            }) {}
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
            if let Ok((frame, preuploads, evictions)) = workers.frames.try_recv() {
                surface.draw(frame, &preuploads, &evictions, size, library)?;
                let gpu_events = surface.pbr.drain_gpu_residency_events();
                if !gpu_events.is_empty() {
                    let _ = workers.gpu_ev_tx.send(gpu_events);
                }
            }
            surface.device.check()?;
        }
        if workers.game.is_finished() || workers.render.is_finished() {
            break;
        }
    }
    Ok(())
}

fn map_android_keycode(code: Keycode) -> Option<KeyCode> {
    match code {
        Keycode::A => Some(KeyCode::A),
        Keycode::B => Some(KeyCode::B),
        Keycode::C => Some(KeyCode::C),
        Keycode::D => Some(KeyCode::D),
        Keycode::E => Some(KeyCode::E),
        Keycode::F => Some(KeyCode::F),
        Keycode::G => Some(KeyCode::G),
        Keycode::H => Some(KeyCode::H),
        Keycode::I => Some(KeyCode::I),
        Keycode::J => Some(KeyCode::J),
        Keycode::K => Some(KeyCode::K),
        Keycode::L => Some(KeyCode::L),
        Keycode::M => Some(KeyCode::M),
        Keycode::N => Some(KeyCode::N),
        Keycode::O => Some(KeyCode::O),
        Keycode::P => Some(KeyCode::P),
        Keycode::Q => Some(KeyCode::Q),
        Keycode::R => Some(KeyCode::R),
        Keycode::S => Some(KeyCode::S),
        Keycode::T => Some(KeyCode::T),
        Keycode::U => Some(KeyCode::U),
        Keycode::V => Some(KeyCode::V),
        Keycode::W => Some(KeyCode::W),
        Keycode::X => Some(KeyCode::X),
        Keycode::Y => Some(KeyCode::Y),
        Keycode::Z => Some(KeyCode::Z),
        Keycode::Keycode0 => Some(KeyCode::Digit0),
        Keycode::Keycode1 => Some(KeyCode::Digit1),
        Keycode::Keycode2 => Some(KeyCode::Digit2),
        Keycode::Keycode3 => Some(KeyCode::Digit3),
        Keycode::Keycode4 => Some(KeyCode::Digit4),
        Keycode::Keycode5 => Some(KeyCode::Digit5),
        Keycode::Keycode6 => Some(KeyCode::Digit6),
        Keycode::Keycode7 => Some(KeyCode::Digit7),
        Keycode::Keycode8 => Some(KeyCode::Digit8),
        Keycode::Keycode9 => Some(KeyCode::Digit9),
        Keycode::Space => Some(KeyCode::Space),
        Keycode::Enter => Some(KeyCode::Enter),
        Keycode::Escape | Keycode::Back => Some(KeyCode::Escape),
        Keycode::Del => Some(KeyCode::Backspace),
        Keycode::ForwardDel => Some(KeyCode::Delete),
        Keycode::Tab => Some(KeyCode::Tab),
        Keycode::DpadLeft => Some(KeyCode::ArrowLeft),
        Keycode::DpadRight => Some(KeyCode::ArrowRight),
        Keycode::DpadUp => Some(KeyCode::ArrowUp),
        Keycode::DpadDown => Some(KeyCode::ArrowDown),
        _ => None,
    }
}

fn android_dpi(app: &AndroidApp, workers: &Workers) -> f32 {
    let dpi = (app.config().density().unwrap_or(160) as f32 / 160.0).clamp(0.5, 4.0);
    if let Some(window) = app.native_window() {
        workers.push_input(InputEvent::ViewportResize {
            width: window.width() as f32 / dpi,
            height: window.height() as f32 / dpi,
            dpi_scale: dpi,
        });
    }
    dpi
}

fn forward_android_input(ev: &AndroidInputEvent<'_>, workers: &Workers, dpi: f32) {
    match ev {
        AndroidInputEvent::MotionEvent(motion) => {
            let action = motion.action();
            for (index, ptr) in motion.pointers().enumerate() {
                let id = ptr.pointer_id().max(0) as u64;
                let x = ptr.x() / dpi;
                let y = ptr.y() / dpi;
                match action {
                    // Move and cancel describe the entire gesture. Down/up identify one pointer.
                    MotionAction::Move => workers.push_input(InputEvent::TouchMove { id, x, y }),
                    MotionAction::Cancel => workers.push_input(InputEvent::TouchCancel { id }),
                    MotionAction::Down | MotionAction::PointerDown
                        if index == motion.pointer_index() =>
                    {
                        workers.push_input(InputEvent::TouchStart { id, x, y })
                    }
                    MotionAction::Up | MotionAction::PointerUp
                        if index == motion.pointer_index() =>
                    {
                        workers.push_input(InputEvent::TouchEnd { id, x, y })
                    }
                    _ => {}
                }
            }
        }
        AndroidInputEvent::KeyEvent(key_ev) => {
            if let Some(key) = map_android_keycode(key_ev.key_code()) {
                match key_ev.action() {
                    KeyAction::Down => workers.push_input(InputEvent::KeyDown { key }),
                    KeyAction::Up => workers.push_input(InputEvent::KeyUp { key }),
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

// Android's UI thread must be available while the entry scene downloads.
fn show_retry(app: &AndroidApp, before_first_frame: bool) {
    use jni::{JValue, jni_sig, jni_str, objects::JObject};
    use jni::{objects::JString, refs::Global};
    jni::bind_java_type! { Context => "android.content.Context" }
    jni::bind_java_type! {
        Activity => "android.app.Activity",
        type_map { Context => "android.content.Context" },
        is_instance_of { context: Context },
    }
    jni::bind_java_type! {
        Toast => "android.widget.Toast",
        type_map { Context => "android.content.Context" },
        methods {
            static fn make_text(context: Context, text: JCharSequence, duration: i32) -> Toast,
            fn show(),
        }
    }
    let activity = app.clone();
    app.run_on_java_main_thread(Box::new(move || {
        // AndroidApp owns the VM and the global Activity reference through this callback.
        let vm = unsafe { jni::JavaVM::from_raw(activity.vm_as_ptr().cast()) };
        if let Err(err) = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
            let raw = activity.activity_as_ptr() as jni::sys::jobject;
            let context = unsafe { env.as_cast_raw::<Global<Activity>>(&raw)? };
            if before_first_frame {
                // Until Vulkan presents, NativeActivity may have an empty touchable
                // region. A system dialog owns a separate input window. Its sole
                // button dismisses it and returns focus to the activity to retry.
                let owner: &Activity = context.as_ref();
                let builder = env.new_object(
                    jni_str!("android/app/AlertDialog$Builder"),
                    jni_sig!("(Landroid/content/Context;)V"),
                    &[JValue::Object(owner.as_ref())],
                )?;
                let message = JString::new(env, "场景加载失败，请检查网络连接后重试。")?;
                let retry = JString::new(env, "重试")?;
                env.call_method(&builder, jni_str!("setMessage"),
                    jni_sig!("(Ljava/lang/CharSequence;)Landroid/app/AlertDialog$Builder;"),
                    &[JValue::Object(&message)])?;
                env.call_method(&builder, jni_str!("setCancelable"),
                    jni_sig!("(Z)Landroid/app/AlertDialog$Builder;"), &[JValue::Bool(false)])?;
                env.call_method(&builder, jni_str!("setPositiveButton"),
                    jni_sig!("(Ljava/lang/CharSequence;Landroid/content/DialogInterface$OnClickListener;)Landroid/app/AlertDialog$Builder;"),
                    &[JValue::Object(&retry), JValue::Object(&JObject::null())])?;
                env.call_method(&builder, jni_str!("show"), jni_sig!("()Landroid/app/AlertDialog;"), &[])?;
            } else {
                let text = JString::new(env, "场景资源加载失败，请检查网络后轻触屏幕重试")?;
                Toast::make_text(env, context.as_ref(), &text, 1)?.show(env)?;
            }
            Ok(())
        }) {
            log::warn!(target: "falx::launcher", "load notice: {err}");
        }
    }));
}

fn load_cloud_scene(app: &AndroidApp, resumed: &mut bool) -> Result<Option<MountedScene>> {
    let mut retry = true;
    let mut focused = false;
    let mut dialog_open = false;
    let mut pending = None;
    loop {
        if retry {
            let handle = app.clone();
            pending = Some(
                thread::Builder::new()
                    .name("Falx Entry".into())
                    .spawn(move || open_mounted_scene(&handle))?,
            );
            retry = false;
        }
        let mut stop = false;
        app.poll_events(pending.as_ref().map(|_| FRAME_TIME), |event| {
            if let PollEvent::Main(event) = event {
                match event {
                    MainEvent::Resume { .. } => *resumed = true,
                    MainEvent::LostFocus => focused = false,
                    MainEvent::GainedFocus => {
                        focused = true;
                        if dialog_open {
                            dialog_open = false;
                            retry = true;
                        }
                    }
                    MainEvent::Pause | MainEvent::Stop => *resumed = false,
                    MainEvent::Destroy => stop = true,
                    MainEvent::InputAvailable => {
                        if let Ok(mut input) = app.input_events_iter() {
                            while input.next(|ev| {
                                if pending.is_none()
                                    && matches!(ev, AndroidInputEvent::MotionEvent(_))
                                {
                                    retry = true;
                                }
                                InputStatus::Unhandled
                            }) {}
                        }
                    }
                    _ => {}
                }
            }
        });
        if stop {
            return Ok(None);
        }
        if pending.as_ref().is_some_and(JoinHandle::is_finished) {
            match pending
                .take()
                .unwrap()
                .join()
                .map_err(|_| Error("entry worker stopped".into()))?
            {
                Ok(scene) => return Ok(Some(scene)),
                Err(err) => {
                    log::error!(target: "falx::launcher", "cloud startup: {err}");
                }
            }
        }
        if focused && pending.is_none() && !retry && !dialog_open {
            dialog_open = true;
            show_retry(app, true);
        }
    }
}

fn run(app: &AndroidApp) -> Result<()> {
    falx_runtime::profile_thread!("Falx RHI");
    #[cfg(feature = "profiler")]
    let _profiler_server = {
        let external_toml = app
            .external_data_path()
            .and_then(|dir| std::fs::read_to_string(dir.join("profiler.toml")).ok());
        let apk_toml = app
            .asset_manager()
            .open(c"profiler.toml")
            .and_then(|mut f| {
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
    let mut resumed = false;
    let mounted = if option_env!("FALX_CLOUD").is_some() {
        let Some(scene) = load_cloud_scene(app, &mut resumed)? else {
            return Ok(());
        };
        scene
    } else {
        open_mounted_scene(app)?
    };
    let lighting_path = mounted
        .lighting_path
        .unwrap_or(mounted.entry.lighting_path());
    let mut mounted = mounted;
    let library = std::mem::take(&mut mounted.library);
    let workers = Workers::start(mounted, app.clone())?;
    let rendered = render_loop(app, &workers, &library, lighting_path, resumed);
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
