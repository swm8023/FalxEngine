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
        mount::{MultiMountLoader, PakMount},
        native_stream::{
            MountedScene, NativeSource, StreamCommand, StreamMessage,
            stream_root_asset_with_commands,
        },
        shader_v2::ShaderLibraryV2,
        uid::{AssetUid, ResourceKind},
    },
    filesystem::{FileSlice, FileSystem, MemoryFileSystem, ready},
    foundation::{Error, Result, log},
    input::{InputEvent, KeyCode},
    render::{
        Frame, LightingPath,
        pbr::{PbrRenderer, PbrShaders},
        render_frame,
    },
    rhi::gpu::Surface as _,
    wgpu_backend::{SurfaceTargetUnsafe, WgpuDevice, rwh},
    window::{PresentMode, WindowCommand, WindowConfig, WindowMode},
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
    time::{Duration, Instant},
};

include!(concat!(env!("OUT_DIR"), "/built_shaders.rs"));
const FRAME_TIME: Duration = Duration::from_millis(16);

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
    falx_gameplay::install()?;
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
    MountedScene::open(loader, scene_uid, boot, RENDER_SHADERS)
}

struct Workers {
    size: Arc<AtomicU64>,
    focused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    exit_requested: Arc<AtomicBool>,
    input_tx: Sender<InputEvent>,
    gpu_ev_tx: Sender<Option<Vec<falx_runtime::residency::GpuResidencyEvent>>>,
    present_rx: Receiver<PresentMode>,
    rhi_present_tx: Sender<(PresentMode, Vec<PresentMode>)>,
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
    fn start(
        mounted: MountedScene,
        window_cfg: WindowConfig,
        activity: AndroidApp,
    ) -> Result<Self> {
        let size = Arc::new(AtomicU64::new(0));
        let focused = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let exit_requested = Arc::new(AtomicBool::new(false));
        let (input_tx, input_rx) = channel::<InputEvent>();
        let (cmd_tx, cmd_rx) = channel::<StreamCommand>();
        let (gpu_ev_tx, gpu_ev_rx) =
            channel::<Option<Vec<falx_runtime::residency::GpuResidencyEvent>>>();
        let (present_tx, present_rx) = channel::<PresentMode>();
        let (rhi_present_tx, rhi_present_rx) = channel::<(PresentMode, Vec<PresentMode>)>();
        let (asset_tx, asset_rx) = sync_channel::<StreamMessage>(32);
        let (game_tx, game_rx) = sync_channel(1);
        let (frame_tx, frames) = sync_channel(1);

        let loader = mounted.loader;
        let io_stop = Arc::clone(&stop);
        let asset_io =
            thread::Builder::new()
                .name("Falx AssetIO".into())
                .spawn(move || -> Result<()> {
                    falx_runtime::profile_thread!("Falx AssetIO");
                    stream_root_asset_with_commands(loader, &io_stop, cmd_rx, asset_tx)
                })?;

        let entry = mounted.entry;
        let game_size = Arc::clone(&size);
        let game_focused = Arc::clone(&focused);
        let game_stop = Arc::clone(&stop);
        let game_exit = Arc::clone(&exit_requested);
        let game =
            thread::Builder::new()
                .name("Falx Game".into())
                .spawn(move || -> Result<()> {
                    falx_runtime::profile_thread!("Falx Game");
                    let mut app = Application::default();
                    app.submission_mode = falx_runtime::render::driven::SubmissionMode::Gpu;
                    entry.start(&mut app, 1, 1)?;
                    app.window_state_mut().mode = WindowMode::BorderlessFullscreen;
                    let origin = Instant::now();
                    let mut frame_seq = 0_u64;
                    let mut failed = Vec::new();
                    let mut max_fps = window_cfg.max_fps;
                    let mut unfocused_fps = window_cfg.unfocused_fps;
                    let mut next_deadline = Instant::now();
                    while !game_stop.load(Ordering::Acquire) {
                        while let Ok(events) = gpu_ev_rx.try_recv() {
                            if let Some(events) = events {
                                app.apply_gpu_residency_events(events);
                            } else {
                                app.dispatch(falx_runtime::application::AssetCommand::ResetGpu);
                            }
                        }
                        while let Ok((mode, supported)) = rhi_present_rx.try_recv() {
                            let ws = app.window_state_mut();
                            ws.present_mode = mode;
                            ws.supported_present_modes = supported;
                        }
                        for _ in 0..16 {
                            match asset_rx.try_recv() {
                                Ok(message) => {
                                    if let Some(asset) = message.install(&mut app)? {
                                        if failed.is_empty() {
                                            show_retry(&activity, false);
                                        }
                                        failed.push(asset);
                                    }
                                }
                                Err(TryRecvError::Empty) => break,
                                Err(TryRecvError::Disconnected) => {
                                    return Err(Error("asset worker disconnected".into()));
                                }
                            }
                        }
                        while let Ok(ev) = input_rx.try_recv() {
                            if matches!(ev, InputEvent::TouchStart { .. }) && !failed.is_empty() {
                                for (uid, kind) in failed.drain(..) {
                                    app.dispatch(falx_runtime::application::AssetCommand::Retry(
                                        uid, kind,
                                    ));
                                }
                                continue;
                            }
                            app.push_input_event(ev);
                        }
                        let dimensions = game_size.load(Ordering::Acquire);
                        let is_focused = game_focused.load(Ordering::Acquire);
                        app.window_state_mut().focused = is_focused;
                        app.window_state_mut().minimized = dimensions == 0;
                        if dimensions != 0 {
                            app.resize((dimensions >> 32) as u32, dimensions as u32);
                            let dt = app.elapsed_seconds(origin.elapsed().as_secs_f64());
                            let frame_id = frame_seq;
                            frame_seq = frame_seq.wrapping_add(1);
                            app.set_frame_number(frame_id);
                            let extracted = app.game(dt)?;
                            let mut should_exit =
                                app.play_session().is_some_and(|s| s.stop_requested());
                            for cmd in app.take_window_commands() {
                                match cmd {
                                    WindowCommand::SetPresentMode { mode } => {
                                        let _ = present_tx.send(mode);
                                    }
                                    WindowCommand::SetFrameRateLimit {
                                        max_fps: next_max,
                                        unfocused_fps: next_unfocused,
                                    } => {
                                        max_fps = next_max.min(1000);
                                        unfocused_fps = next_unfocused.min(1000);
                                        let ws = app.window_state_mut();
                                        ws.max_fps = max_fps;
                                        ws.unfocused_fps = unfocused_fps;
                                    }
                                    WindowCommand::RequestExit => {
                                        should_exit = true;
                                    }
                                    _ => {}
                                }
                            }
                            if should_exit {
                                game_exit.store(true, Ordering::Release);
                                finish_activity(&activity);
                                break;
                            }
                            let ui_passes = app.take_ui_passes();
                            let (preuploads, evictions) = app.take_frame_gpu_ops();
                            let actions = app.drain_lifecycle_actions();
                            if frame_id == 0 || !actions.is_empty() {
                                cmd_tx
                                    .send(actions)
                                    .map_err(|_| Error("asset worker disconnected".into()))?;
                            }
                            let mut payload = (
                                frame_id,
                                extracted,
                                ui_passes,
                                preuploads,
                                evictions,
                                app.pipelines.clone(),
                                app.targets.clone(),
                            );
                            loop {
                                match game_tx.try_send(payload) {
                                    Ok(()) => break,
                                    Err(TrySendError::Full(returned)) => {
                                        if game_stop.load(Ordering::Acquire) {
                                            return Ok(());
                                        }
                                        payload = returned;
                                        thread::sleep(Duration::from_millis(1));
                                    }
                                    Err(TrySendError::Disconnected(_)) => return Ok(()),
                                }
                            }
                        }
                        let interval = if dimensions == 0 {
                            Some(Duration::from_millis(50))
                        } else {
                            let fps = if is_focused { max_fps } else { unfocused_fps };
                            (fps > 0).then(|| {
                                Duration::from_secs_f64(1.0 / f64::from(fps.clamp(1, 1000)))
                            })
                        };
                        if let Some(interval) = interval {
                            let now = Instant::now();
                            if next_deadline + interval.saturating_mul(2) < now {
                                next_deadline = now + interval;
                            } else {
                                next_deadline += interval;
                            }
                            if let Some(remaining) = next_deadline.checked_duration_since(now) {
                                thread::sleep(remaining);
                            }
                        } else {
                            next_deadline = Instant::now();
                        }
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
            focused,
            stop,
            exit_requested,
            input_tx,
            gpu_ev_tx,
            present_rx,
            rhi_present_tx,
            frames,
            asset_io,
            game,
            render,
        })
    }

    fn push_input(&self, ev: InputEvent) {
        let _ = self.input_tx.send(ev);
    }

    fn set_focused(&self, focused: bool) {
        self.focused.store(focused, Ordering::Release);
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
    fn new(
        window: NativeWindow,
        lighting_path: LightingPath,
        present_mode: PresentMode,
        rhi_present_tx: &Sender<(PresentMode, Vec<PresentMode>)>,
    ) -> Result<Self> {
        let target = SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(rwh::RawDisplayHandle::Android(
                rwh::AndroidDisplayHandle::new(),
            )),
            raw_window_handle: rwh::RawWindowHandle::AndroidNdk(rwh::AndroidNdkWindowHandle::new(
                window.ptr().cast(),
            )),
        };
        let mut device = pollster::block_on(unsafe { WgpuDevice::vulkan(target) })?;
        let supported = device.supported_present_modes();
        let applied = device.set_present_mode(present_mode)?;
        let _ = rhi_present_tx.send((applied, supported.clone()));
        log::info!(
            target: "falx::rhi",
            "Android graphics adapter: {} (present={:?}, supported={:?})",
            device.adapter_name(),
            applied,
            supported
        );
        let mut pbr = PbrRenderer::default();
        pbr.set_lighting_path(lighting_path);
        pbr.set_submission_mode(falx_runtime::render::driven::SubmissionMode::Gpu);
        pbr.set_cluster_options(falx_runtime::render::driven::clusters::ClusterOptions {
            enabled: true,
            prefer_instancing: true,
            ..Default::default()
        });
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
        self.pbr.sync_gpu_residency(
            &self.device,
            frame.pbr_passes.first().map(|p| &p.assets),
            frame.number,
            preuploads,
            evictions,
        )?;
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
    initial_present_mode: PresentMode,
    mut resumed: bool,
) -> Result<()> {
    let mut window_ready = app.native_window().is_some();
    let mut stopped = false;
    let mut surface: Option<Surface> = None;
    let mut desired_present_mode = initial_present_mode;
    let mut dpi = if window_ready {
        android_window_metrics(app, workers)
    } else {
        1.0
    };
    let mut next_poll_timeout: Option<Duration> = Some(Duration::ZERO);
    while !stopped && !workers.exit_requested.load(Ordering::Acquire) {
        let timeout = if resumed && window_ready {
            next_poll_timeout
        } else {
            None
        };
        app.poll_events(timeout, |event| {
            if let PollEvent::Main(event) = event {
                match event {
                    MainEvent::InitWindow { .. } => {
                        surface = None;
                        window_ready = true;
                        dpi = android_window_metrics(app, workers);
                    }
                    MainEvent::TerminateWindow { .. } => {
                        workers.set_focused(false);
                        workers.push_input(InputEvent::WindowFocusChanged { focused: false });
                        workers.set_size([0, 0]);
                        window_ready = false;
                        surface = None;
                    }
                    MainEvent::Resume { .. } => {
                        resumed = true;
                        log::info!(target: "falx::launcher", "Android Activity resumed");
                    }
                    MainEvent::Pause | MainEvent::Stop => {
                        workers.set_focused(false);
                        workers.push_input(InputEvent::WindowFocusChanged { focused: false });
                        resumed = false;
                        workers.set_size([0, 0]);
                        surface = None;
                        log::info!(target: "falx::launcher", "Android Activity paused");
                    }
                    MainEvent::Destroy => stopped = true,
                    MainEvent::GainedFocus => {
                        workers.set_focused(true);
                        workers.push_input(InputEvent::WindowFocusChanged { focused: true });
                        if window_ready {
                            dpi = android_window_metrics(app, workers);
                        }
                    }
                    MainEvent::LostFocus => {
                        workers.set_focused(false);
                        workers.push_input(InputEvent::WindowFocusChanged { focused: false });
                    }
                    MainEvent::ConfigChanged { .. }
                    | MainEvent::WindowResized { .. }
                    | MainEvent::ContentRectChanged { .. } => {
                        dpi = android_window_metrics(app, workers);
                    }
                    MainEvent::InputAvailable => {
                        if let Ok(mut input) = app.input_events_iter() {
                            while input.next(|ev| forward_android_input(ev, workers, dpi)) {}
                        }
                    }
                    _ => {}
                }
            }
        });
        if stopped || workers.exit_requested.load(Ordering::Acquire) {
            break;
        }
        if !resumed || !window_ready {
            while workers.frames.try_recv().is_ok() {}
            next_poll_timeout = Some(Duration::ZERO);
            continue;
        }
        while let Ok(mode) = workers.present_rx.try_recv() {
            desired_present_mode = mode;
            if let Some(surface) = &mut surface {
                let actual = surface.device.set_present_mode(mode)?;
                let _ = workers
                    .rhi_present_tx
                    .send((actual, surface.device.supported_present_modes()));
            }
        }
        if surface.is_none()
            && let Some(window) = app.native_window()
        {
            surface = Some(Surface::new(
                window,
                lighting_path,
                desired_present_mode,
                &workers.rhi_present_tx,
            )?);
            // FIFO with old receipts. Pausing discards previously queued frames.
            let _ = workers.gpu_ev_tx.send(None);
        }
        if let Some(surface) = &mut surface {
            let size = surface.size();
            workers.set_size(size);
            if size.contains(&0) {
                next_poll_timeout = Some(Duration::from_millis(8));
                continue;
            }
            if let Ok((frame, preuploads, evictions)) = workers.frames.try_recv() {
                surface.draw(frame, &preuploads, &evictions, size, library)?;
                let gpu_events = surface.pbr.drain_gpu_residency_events();
                if !gpu_events.is_empty() {
                    let _ = workers.gpu_ev_tx.send(Some(gpu_events));
                }
                next_poll_timeout = Some(Duration::ZERO);
            } else {
                next_poll_timeout = Some(Duration::from_millis(2));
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
        Keycode::MoveHome => Some(KeyCode::Home),
        Keycode::MoveEnd => Some(KeyCode::End),
        Keycode::PageUp => Some(KeyCode::PageUp),
        Keycode::PageDown => Some(KeyCode::PageDown),
        Keycode::ShiftLeft => Some(KeyCode::ShiftLeft),
        Keycode::ShiftRight => Some(KeyCode::ShiftRight),
        Keycode::CtrlLeft => Some(KeyCode::ControlLeft),
        Keycode::CtrlRight => Some(KeyCode::ControlRight),
        Keycode::AltLeft => Some(KeyCode::AltLeft),
        Keycode::AltRight => Some(KeyCode::AltRight),
        Keycode::F1 => Some(KeyCode::F1),
        Keycode::F2 => Some(KeyCode::F2),
        Keycode::F3 => Some(KeyCode::F3),
        Keycode::F4 => Some(KeyCode::F4),
        Keycode::F5 => Some(KeyCode::F5),
        Keycode::F6 => Some(KeyCode::F6),
        Keycode::F7 => Some(KeyCode::F7),
        Keycode::F8 => Some(KeyCode::F8),
        Keycode::F9 => Some(KeyCode::F9),
        Keycode::F10 => Some(KeyCode::F10),
        Keycode::F11 => Some(KeyCode::F11),
        Keycode::F12 => Some(KeyCode::F12),
        _ => None,
    }
}

fn android_window_metrics(app: &AndroidApp, workers: &Workers) -> f32 {
    let dpi = (app.config().density().unwrap_or(160) as f32 / 160.0).clamp(0.5, 4.0);
    if let Some(window) = app.native_window() {
        let width = window.width().max(1);
        let height = window.height().max(1);
        workers.push_input(InputEvent::ViewportResize {
            width: width as f32 / dpi,
            height: height as f32 / dpi,
            dpi_scale: dpi,
        });
        let content = app.content_rect();
        let (top, right, bottom, left) =
            if content.right > content.left && content.bottom > content.top {
                (
                    content.top.max(0) as f32 / dpi,
                    (width - content.right).max(0) as f32 / dpi,
                    (height - content.bottom).max(0) as f32 / dpi,
                    content.left.max(0) as f32 / dpi,
                )
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };
        workers.push_input(InputEvent::SafeAreaChanged {
            top,
            right,
            bottom,
            left,
        });
    }
    dpi
}

fn forward_android_input(ev: &AndroidInputEvent<'_>, workers: &Workers, dpi: f32) -> InputStatus {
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
            InputStatus::Handled
        }
        AndroidInputEvent::KeyEvent(key_ev) => {
            if let Some(key) = map_android_keycode(key_ev.key_code()) {
                match key_ev.action() {
                    KeyAction::Down => workers.push_input(InputEvent::KeyDown { key }),
                    KeyAction::Up => workers.push_input(InputEvent::KeyUp { key }),
                    _ => {}
                }
                InputStatus::Handled
            } else {
                // Leave system keys such as volume up/down to Android.
                InputStatus::Unhandled
            }
        }
        _ => InputStatus::Unhandled,
    }
}

fn finish_activity(app: &AndroidApp) {
    use jni::{jni_sig, jni_str, objects::JObject, refs::Global};
    let activity = app.clone();
    app.run_on_java_main_thread(Box::new(move || {
        let vm = unsafe { jni::JavaVM::from_raw(activity.vm_as_ptr().cast()) };
        if let Err(err) = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
            let raw = activity.activity_as_ptr() as jni::sys::jobject;
            let obj = unsafe { env.as_cast_raw::<Global<JObject>>(&raw)? };
            env.call_method(obj.as_ref(), jni_str!("finish"), jni_sig!("()V"), &[])?;
            Ok(())
        }) {
            log::warn!(target: "falx::launcher", "activity finish: {err}");
        }
    }));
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
    let window_cfg = mounted.entry.window_config();
    let initial_present_mode = window_cfg.present_mode;
    let mut mounted = mounted;
    let library = std::mem::take(&mut mounted.library);
    let workers = Workers::start(mounted, window_cfg, app.clone())?;
    let rendered = render_loop(
        app,
        &workers,
        &library,
        lighting_path,
        initial_present_mode,
        resumed,
    );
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
