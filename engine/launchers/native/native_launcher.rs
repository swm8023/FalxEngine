#[cfg(windows)]
mod windows_player {
    #[cfg(not(feature = "pc-vulkan"))]
    use falx_runtime::rhi::gfx::TrustedDxil;
    #[cfg(feature = "pc-vulkan")]
    use falx_runtime::rhi::gfx::TrustedSpirv;
    use falx_runtime::{
        application::Application,
        fileloader::{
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
        filesystem::{LocalFileSystem, ready},
        foundation::{Error, Result, WorldId, log},
        gameplay::PlayConfig,
        input::{InputEvent, KeyCode, MouseButton},
        render::{
            Frame, LightingPath,
            graphics::{verify_compute, verify_textures},
            pbr::{PbrRenderer, PbrShaders},
            render_frame,
        },
        rhi::{
            gfx::{Shader, ShaderCode},
            gpu,
        },
        wgpu_backend::{SurfaceTargetUnsafe, WgpuDevice, rwh},
    };
    use std::{
        collections::HashMap,
        fs,
        num::NonZeroIsize,
        path::{Path, PathBuf},
        ptr::null_mut,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicU64, Ordering},
            mpsc::{Receiver, Sender, TryRecvError, channel, sync_channel},
        },
        thread,
        time::Duration,
    };
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    };

    #[cfg(not(feature = "pc-vulkan"))]
    type EmbeddedStage = [u8];
    #[cfg(feature = "pc-vulkan")]
    type EmbeddedStage = [u32];
    #[cfg(not(feature = "pc-vulkan"))]
    const BACKEND: &str = "DX12";
    #[cfg(feature = "pc-vulkan")]
    const BACKEND: &str = "Vulkan";
    #[cfg(not(feature = "pc-vulkan"))]
    const PACKAGE_TARGET: u32 = falx_runtime::fileloader::DX12_PACKAGE_TARGET;
    #[cfg(feature = "pc-vulkan")]
    const PACKAGE_TARGET: u32 = falx_runtime::fileloader::PC_VULKAN_PACKAGE_TARGET;

    include!(concat!(env!("OUT_DIR"), "/built_shaders.rs"));

    fn built_shader(
        shader: Shader,
        stages: Option<(&'static EmbeddedStage, &'static EmbeddedStage)>,
    ) -> Result<ShaderCode<'static>> {
        let (vertex, fragment) = stages.ok_or_else(|| {
            Error(format!(
                "offline {BACKEND} shaders are missing. Build the player through falx-cli export"
            ))
        })?;
        #[cfg(not(feature = "pc-vulkan"))]
        let code = ShaderCode::Dxil(unsafe { TrustedDxil::new(shader, vertex, fragment) });
        #[cfg(feature = "pc-vulkan")]
        let code = ShaderCode::Spirv(unsafe { TrustedSpirv::new(shader, vertex, fragment) });
        Ok(code)
    }

    fn compute_shader_module(device: &dyn gpu::Device) -> Result<gpu::ShaderModule> {
        let compute = COMPUTE_CHECK
            .ok_or_else(|| Error("missing embedded compute verification shader".into()))?;
        #[cfg(not(feature = "pc-vulkan"))]
        let source = unsafe { gpu::ShaderSource::dxil(compute) };
        #[cfg(feature = "pc-vulkan")]
        let source = unsafe { gpu::ShaderSource::spirv(compute) };
        device.create_shader_module(&gpu::ShaderModuleDesc {
            label: "Falx compute check",
            source,
            entry: "compute_main",
            workgroup_size: [1, 1, 1],
        })
    }

    unsafe fn open_device(surface: Option<SurfaceTargetUnsafe>) -> Result<WgpuDevice> {
        #[cfg(not(feature = "pc-vulkan"))]
        let device = unsafe { WgpuDevice::dx12(surface) };
        #[cfg(feature = "pc-vulkan")]
        let device = unsafe { WgpuDevice::vulkan(surface) };
        pollster::block_on(device)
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

    fn discover_paks(path: &Path) -> Result<(PathBuf, Vec<String>)> {
        if path.is_dir() {
            let dir = path.canonicalize()?;
            let manifest = dir.join("paks.json");
            if manifest.is_file() {
                let list = parse_paks_json(&fs::read_to_string(&manifest)?);
                if !list.is_empty() {
                    return Ok((dir, list));
                }
            }
            let mut paks = Vec::new();
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                if entry.file_type()?.is_file() && name.ends_with(".fpak") {
                    paks.push(name);
                }
            }
            paks.sort();
            if paks.is_empty() {
                return Err(Error(format!("no .fpak files found in {}", dir.display())));
            }
            Ok((dir, paks))
        } else {
            let file = path.canonicalize()?;
            let dir = file
                .parent()
                .ok_or_else(|| Error("missing package directory".into()))?
                .to_owned();
            let manifest = dir.join("paks.json");
            if manifest.is_file() {
                let list = parse_paks_json(&fs::read_to_string(&manifest)?);
                if !list.is_empty() {
                    return Ok((dir, list));
                }
            }
            let name = file
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or_else(|| Error("invalid package filename".into()))?
                .to_owned();
            Ok((dir, vec![name]))
        }
    }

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
        streaming_budget: Option<falx_runtime::scene::AssetBudgetConfig>,
        library: ShaderLibraryV2,
        loader: NativeSource,
    }

    fn open_mounted_scene(path: &Path) -> Result<MountedScene> {
        #[cfg(feature = "project-gameplay")]
        falx_runtime::gameplay::bridge::set_factory(Some(falx_gameplay::create));
        let canonical = path.canonicalize()?;
        let directory = if canonical.is_dir() {
            canonical.as_path()
        } else {
            canonical
                .parent()
                .ok_or_else(|| Error("invalid package path".into()))?
        };
        let boot_path = directory.join("boot.json");
        let bytes = boot_path
            .is_file()
            .then(|| fs::read(&boot_path))
            .transpose()?;
        let platform = if cfg!(feature = "pc-vulkan") {
            "vulkan"
        } else {
            "dx12"
        };
        let (boot, server) = NativeSource::bootstrap(
            option_env!("FALX_CLOUD"),
            bytes.as_deref(),
            platform,
            std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("FalxEngine")),
        )?;
        let pak_names = if server.is_some() {
            Vec::new()
        } else {
            let (_, discovered) = discover_paks(path)?;
            boot.as_ref()
                .filter(|b| !b.paks.is_empty())
                .map(|b| b.paks.clone())
                .unwrap_or(discovered)
        };

        let mut loader = MultiMountLoader::default();
        let mut first_scene_uid = None;
        let fs = LocalFileSystem::new(&directory)?;
        for (idx, name) in pak_names.iter().enumerate() {
            let file = fs.open_read_only(name)?;
            let mount = ready(PakMount::open(file, name, PACKAGE_TARGET))?;
            for (uid, meta) in mount.entries() {
                if meta.kind == ResourceKind::Scene && first_scene_uid.is_none() {
                    first_scene_uid = Some(*uid);
                }
            }
            loader.mount(idx as i32, Box::new(mount));
        }
        let scene_uid = boot
            .as_ref()
            .map(|b| b.entry_scene)
            .or(first_scene_uid)
            .ok_or_else(|| Error("no scene entry found in mounted .fpak files".into()))?;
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
                return Err(Error("failed to decode entry scene from pak".into()));
            };
            EntryWorld::Legacy(entry_scene)
        };

        let mut extra_roots = Vec::new();
        let (play_config, lighting_path, shadow_map_size, streaming_budget) = if let Some(b) = boot
        {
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

    fn spawn_asset_streamer(
        entry: &EntryWorld,
        extra_roots: Vec<AssetUid>,
        loader: NativeSource,
        stop: Arc<AtomicBool>,
        cmd_rx: Receiver<StreamCommand>,
    ) -> Result<(Receiver<StreamMessage>, thread::JoinHandle<Result<()>>)> {
        let (tx, rx) = sync_channel::<StreamMessage>(32);
        let entry_root = match entry {
            EntryWorld::Legacy(s) => Ok(s.clone()),
            EntryWorld::Partitioned {
                persistent_section, ..
            } => Err(persistent_section.clone()),
        };
        let handle =
            thread::Builder::new()
                .name("AssetIO".into())
                .spawn(move || -> Result<()> {
                    falx_runtime::profile_thread!("AssetIO");
                    match entry_root {
                        Ok(scene) => stream_package_with_commands(
                            scene,
                            extra_roots,
                            loader,
                            &stop,
                            cmd_rx,
                            tx,
                        ),
                        Err(sec0) => stream_world_with_commands(
                            sec0,
                            extra_roots,
                            loader,
                            &stop,
                            cmd_rx,
                            tx,
                        ),
                    }
                })?;
        Ok((rx, handle))
    }

    fn forward_lifecycle_actions(app: &mut Application, cmd_tx: &Sender<StreamCommand>) -> bool {
        let actions = app.drain_lifecycle_actions();
        let had_any = !actions.is_empty();
        for action in actions {
            match action {
                falx_runtime::scene::LifecycleAction::RequestLoad {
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
                falx_runtime::scene::LifecycleAction::CancelLoad { uid, .. } => {
                    let _ = cmd_tx.send(StreamCommand::Cancel(uid));
                }
                falx_runtime::scene::LifecycleAction::EvictAsset { .. } => {}
            }
        }
        had_any
    }

    static INPUT_TX: Mutex<Option<Sender<InputEvent>>> = Mutex::new(None);

    fn push_win32_input(ev: InputEvent) {
        if let Ok(guard) = INPUT_TX.lock()
            && let Some(tx) = guard.as_ref()
        {
            let _ = tx.send(ev);
        }
    }

    fn lparam_xy(lparam: LPARAM) -> (f32, f32) {
        let x = (lparam & 0xFFFF) as i16 as f32;
        let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
        (x, y)
    }

    fn win_error(action: &str) -> Error {
        Error(format!("{action}: {}", std::io::Error::last_os_error()))
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_CLOSE => {
                unsafe { PostQuitMessage(0) };
                return 0;
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if let Some(key) = KeyCode::from_win32_vk(wparam as u16) {
                    push_win32_input(InputEvent::KeyDown { key });
                }
            }
            WM_KEYUP | WM_SYSKEYUP => {
                if let Some(key) = KeyCode::from_win32_vk(wparam as u16) {
                    push_win32_input(InputEvent::KeyUp { key });
                }
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(wparam as u32)
                    && !ch.is_control()
                {
                    push_win32_input(InputEvent::TextInput {
                        text: ch.to_string(),
                    });
                }
            }
            WM_MOUSEMOVE => {
                let (x, y) = lparam_xy(lparam);
                push_win32_input(InputEvent::PointerMove { x, y });
            }
            WM_LBUTTONDOWN => {
                let (x, y) = lparam_xy(lparam);
                push_win32_input(InputEvent::PointerDown {
                    button: MouseButton::Left,
                    x,
                    y,
                });
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lparam);
                push_win32_input(InputEvent::PointerUp {
                    button: MouseButton::Left,
                    x,
                    y,
                });
            }
            WM_RBUTTONDOWN => {
                let (x, y) = lparam_xy(lparam);
                push_win32_input(InputEvent::PointerDown {
                    button: MouseButton::Right,
                    x,
                    y,
                });
            }
            WM_RBUTTONUP => {
                let (x, y) = lparam_xy(lparam);
                push_win32_input(InputEvent::PointerUp {
                    button: MouseButton::Right,
                    x,
                    y,
                });
            }
            WM_MBUTTONDOWN => {
                let (x, y) = lparam_xy(lparam);
                push_win32_input(InputEvent::PointerDown {
                    button: MouseButton::Middle,
                    x,
                    y,
                });
            }
            WM_MBUTTONUP => {
                let (x, y) = lparam_xy(lparam);
                push_win32_input(InputEvent::PointerUp {
                    button: MouseButton::Middle,
                    x,
                    y,
                });
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam >> 16) as i16 as f32) / 120.0;
                push_win32_input(InputEvent::Wheel {
                    dx: 0.0,
                    dy: -delta * 36.0,
                });
            }
            WM_KILLFOCUS => {
                push_win32_input(InputEvent::FocusLost);
            }
            _ => {}
        }
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    struct Window(HWND);

    impl Window {
        fn open() -> Result<Self> {
            let title: Vec<_> = "Falx Game".encode_utf16().chain([0]).collect();
            let class: Vec<_> = "FalxNativeWindow".encode_utf16().chain([0]).collect();
            let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
            if instance.is_null() {
                return Err(win_error("loading Win32 module"));
            }
            let registration = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class.as_ptr(),
                hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
                ..Default::default()
            };
            if unsafe { RegisterClassW(&registration) } == 0 {
                return Err(win_error("registering game window"));
            }
            let handle = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    title.as_ptr(),
                    WS_OVERLAPPEDWINDOW,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    960,
                    640,
                    null_mut(),
                    null_mut(),
                    instance,
                    std::ptr::null(),
                )
            };
            if handle.is_null() {
                return Err(win_error("creating game window"));
            }
            unsafe { ShowWindow(handle, SW_SHOW) };
            Ok(Self(handle))
        }

        fn size(&self) -> u64 {
            let mut rect = RECT::default();
            if unsafe { IsIconic(self.0) } != 0 || unsafe { GetClientRect(self.0, &mut rect) } == 0
            {
                return 0;
            }
            let width = (rect.right - rect.left).max(0) as u32;
            let height = (rect.bottom - rect.top).max(0) as u32;
            (u64::from(width) << 32) | u64::from(height)
        }

        fn dispatch_messages(&self) -> bool {
            let mut message = MSG::default();
            while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                if message.message == WM_QUIT {
                    return false;
                }
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            true
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            unsafe { DestroyWindow(self.0) };
        }
    }

    fn retry_cloud_load() -> bool {
        let message = "无法加载场景所需资源。请检查网络连接后重试。\0"
            .encode_utf16()
            .collect::<Vec<_>>();
        let title = "Falx Engine\0".encode_utf16().collect::<Vec<_>>();
        unsafe {
            MessageBoxW(
                null_mut(),
                message.as_ptr(),
                title.as_ptr(),
                MB_RETRYCANCEL | MB_ICONERROR,
            ) == IDRETRY
        }
    }

    fn play(
        path: &Path,
        lighting_path_override: Option<LightingPath>,
        #[cfg(feature = "profiler")] profiler_cli_bind: Option<&str>,
        #[cfg(feature = "profiler")] profiler_cli_port: Option<u16>,
    ) -> Result<()> {
        let mounted = loop {
            match open_mounted_scene(path) {
                Ok(mounted) => break mounted,
                Err(err) if option_env!("FALX_CLOUD").is_some() => {
                    log::error!(target: "falx::launcher", "{err}");
                    if !retry_cloud_load() {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            }
        };
        let lighting_path = lighting_path_override
            .or(mounted.lighting_path)
            .unwrap_or(mounted.entry.lighting_path());
        #[cfg(feature = "profiler")]
        let _profiler_server = {
            let file_toml = fs::read_to_string(path.join("profiler.toml")).ok();
            let cfg = falx_runtime::profiler::remote::resolve_native_config(
                profiler_cli_bind,
                profiler_cli_port,
                file_toml.as_deref(),
            );
            if cfg.enabled {
                let platform = if cfg!(feature = "pc-vulkan") {
                    falx_runtime::profiler::PlatformKind::WindowsVulkan
                } else {
                    falx_runtime::profiler::PlatformKind::WindowsDx12
                };
                match falx_runtime::profiler::remote::ProfilerTcpServer::start(
                    &cfg.bind_addr(),
                    platform,
                    "FalxGame".into(),
                    BACKEND.into(),
                ) {
                    Ok(srv) => {
                        log::info!(
                            target: "falx::profiler",
                            "Native profiler listening on {}",
                            srv.address()
                        );
                        Some(srv)
                    }
                    Err(err) => {
                        log::warn!(
                            target: "falx::profiler",
                            "Native profiler listener failed on {}: {err}",
                            cfg.bind_addr()
                        );
                        None
                    }
                }
            } else {
                None
            }
        };
        let library = mounted.library;
        let (input_tx, input_rx) = channel::<InputEvent>();
        if let Ok(mut guard) = INPUT_TX.lock() {
            *guard = Some(input_tx);
        }
        let window = Window::open()?;
        let hwnd = NonZeroIsize::new(window.0 as isize).expect("valid Win32 window");
        let size = Arc::new(AtomicU64::new(window.size()));
        let stop = Arc::new(AtomicBool::new(false));
        let (cmd_tx, cmd_rx) = channel::<StreamCommand>();
        let (gpu_ev_tx, gpu_ev_rx) = channel::<Vec<falx_runtime::scene::GpuResidencyEvent>>();
        let (asset_rx, asset_io) = spawn_asset_streamer(
            &mounted.entry,
            mounted.extra_roots,
            mounted.loader,
            Arc::clone(&stop),
            cmd_rx,
        )?;
        let (game_tx, game_rx) = sync_channel(1);
        let (render_tx, render_rx) = sync_channel::<(
            Frame,
            Vec<(AssetUid, ResourceKind)>,
            Vec<(AssetUid, ResourceKind)>,
        )>(1);

        let entry_scene_uid = mounted.entry_scene_uid;
        let entry = mounted.entry;
        let play_config = mounted.play_config;
        let shadow_map_size = mounted.shadow_map_size;
        let streaming_budget = mounted.streaming_budget;
        let game_size = Arc::clone(&size);
        let game_stop = Arc::clone(&stop);
        let game = thread::Builder::new()
            .name("Game".into())
            .spawn(move || -> Result<()> {
                falx_runtime::profile_thread!("Game");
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
                            640,
                            480,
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
                            640,
                            480,
                        )?;
                    }
                }
                let origin = std::time::Instant::now();
                let mut frame_seq = 0_u64;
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
                                if !retry_cloud_load() {
                                    return Err(Error(format!("required cloud asset {uid} unavailable")));
                                }
                                let _ = cmd_tx.send(StreamCommand::Enqueue {
                                    uid,
                                    kind: None,
                                    required: true,
                                });
                            }
                            Ok(StreamMessage::Settled) => {
                                log::info!(target: "falx::stream", "Native async asset streaming settled");
                            }
                            Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                        }
                    }
                    while let Ok(ev) = input_rx.try_recv() {
                        app.push_input_event(ev);
                    }
                    let dimensions = game_size.load(Ordering::Acquire);
                    if dimensions != 0 {
                        app.resize((dimensions >> 32) as u32, dimensions as u32);
                        let dt = app.elapsed_seconds(origin.elapsed().as_secs_f64());
                        let frame_id = frame_seq;
                        frame_seq = frame_seq.wrapping_add(1);
                        app.set_frame_number(frame_id);
                        let data = app.game(dt)?;
                        let ui_passes = app.take_ui_passes();
                        let (preuploads, evictions) = app.take_frame_gpu_ops();
                        let _ = forward_lifecycle_actions(&mut app, &cmd_tx);
                        if let Some(next_scene) = app.take_scene_stream_request() {
                            let _ = cmd_tx.send(StreamCommand::LoadScene(next_scene));
                        }
                        if game_tx
                            .send((
                                frame_id,
                                data,
                                ui_passes,
                                preuploads,
                                evictions,
                                app.pipelines.clone(),
                                app.targets.clone(),
                            ))
                            .is_err()
                        {
                            break;
                        }
                    }
                    thread::sleep(Duration::from_millis(16));
                }
                Ok(())
            })?;
        let render =
            thread::Builder::new()
                .name("Render".into())
                .spawn(move || -> Result<()> {
                    falx_runtime::profile_thread!("Render");
                    let mut scenes = HashMap::new();
                    for (frame_id, data, ui_passes, preuploads, evictions, pipelines, targets) in
                        game_rx
                    {
                        let mut frame =
                            render_frame(frame_id, &mut scenes, data, &pipelines, &targets)?;
                        frame.ui_passes = ui_passes;
                        if render_tx.send((frame, preuploads, evictions)).is_err() {
                            break;
                        }
                    }
                    Ok(())
                })?;
        let rhi_stop = Arc::clone(&stop);
        let rhi = thread::Builder::new()
            .name("RHI".into())
            .spawn(move || -> Result<()> {
                falx_runtime::profile_thread!("RHI");
                let mut handle = rwh::Win32WindowHandle::new(hwnd);
                handle.hinstance =
                    NonZeroIsize::new(unsafe { GetModuleHandleW(std::ptr::null()) } as isize);
                let target = SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(rwh::RawDisplayHandle::Windows(
                        rwh::WindowsDisplayHandle::new(),
                    )),
                    raw_window_handle: rwh::RawWindowHandle::Win32(handle),
                };
                let mut device = unsafe { open_device(Some(target)) }?;
                log::info!(target: "falx::rhi", "Native graphics adapter: {}", device.adapter_name());
                let mut pbr = PbrRenderer::default();
                pbr.set_lighting_path(lighting_path);
                log::info!(target: "falx::render", "Lighting path: {}", lighting_path.as_str());
                let mut last_size = None;
                let mut last_warm = None;
                for (frame, preuploads, evictions) in render_rx {
                    if rhi_stop.load(Ordering::Acquire) {
                        break;
                    }
                    #[cfg(feature = "profiler")]
                    let frame_start_ns = falx_runtime::profiler::now_ns();
                    let drawn = if !frame.pbr_passes.is_empty() {
                        let _ = pbr.apply_streaming_gpu_ops(
                            &device,
                            frame.pbr_passes.first().map(|p| &p.assets),
                            frame.number,
                            &preuploads,
                            &evictions,
                        );
                        let ok = pbr.draw(
                            &mut device,
                            unsafe { PbrShaders::embedded_native(&library) },
                            &frame,
                        )?;
                        let gpu_events = pbr.drain_gpu_residency_events();
                        if !gpu_events.is_empty() {
                            let _ = gpu_ev_tx.send(gpu_events);
                        }
                        ok
                    } else {
                        false
                    };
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
                    if drawn && let Some(target) = frame.first_target() {
                        let dimensions = (target.width, target.height);
                        if last_size != Some(dimensions) {
                            log::info!(target: "falx::render", "{BACKEND} presented {}x{}", dimensions.0, dimensions.1);
                            last_size = Some(dimensions);
                        }
                        let warm = pbr.last_frame_prewarmed();
                        if last_warm != Some(warm) {
                            log::info!(target: "falx::render", "PBR required PSOs warmed: {warm}");
                            last_warm = Some(warm);
                        }
                    }
                }
                device.wait_idle()
            })?;

        while window.dispatch_messages()
            && !rhi.is_finished()
            && !game.is_finished()
            && !render.is_finished()
        {
            size.store(window.size(), Ordering::Release);
            thread::sleep(Duration::from_millis(8));
        }
        stop.store(true, Ordering::Release);
        if let Ok(mut guard) = INPUT_TX.lock() {
            *guard = None;
        }
        let rhi_result = rhi.join();
        let render_result = render.join();
        let game_result = game.join();
        let asset_io_result = asset_io.join();
        for (name, result) in [
            ("RHI", rhi_result),
            ("Render", render_result),
            ("Game", game_result),
            ("AssetIO", asset_io_result),
        ] {
            result.map_err(|_| Error(format!("{name} worker panicked")))??;
        }
        Ok(())
    }

    fn verify_offscreen(
        path: &Path,
        out_ppm: &Path,
        lighting_path_override: Option<LightingPath>,
    ) -> Result<()> {
        use falx_runtime::render::{RenderTarget, TargetKind};
        let mounted = open_mounted_scene(path)?;
        let lighting_path = lighting_path_override
            .or(mounted.lighting_path)
            .unwrap_or(mounted.entry.lighting_path());
        let library = mounted.library;
        let mut device = unsafe { open_device(None) }?;
        log::info!(target: "falx::rhi", "Native graphics adapter: {}", device.adapter_name());
        let mut app = Application::default();
        if let Some(budget) = mounted.streaming_budget {
            app.lifecycle.set_budget(budget);
        }
        if let Some(sz) = mounted.shadow_map_size {
            for p in app.pipelines.values_mut() {
                p.shadow_map_size = sz;
            }
        }
        let is_partitioned = matches!(&mounted.entry, EntryWorld::Partitioned { .. });
        let (cmd_tx, cmd_rx) = channel::<StreamCommand>();
        let stop = Arc::new(AtomicBool::new(false));
        let (asset_rx, asset_io) = spawn_asset_streamer(
            &mounted.entry,
            mounted.extra_roots,
            mounted.loader,
            Arc::clone(&stop),
            cmd_rx,
        )?;
        match mounted.entry {
            EntryWorld::Legacy(entry_scene) => {
                app.assets
                    .upsert_scene(mounted.entry_scene_uid, Arc::new(entry_scene.clone()));
                app.start_play_session(
                    mounted.play_config,
                    Some(mounted.entry_scene_uid),
                    &entry_scene,
                    320,
                    240,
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
                    mounted.play_config,
                    Some(mounted.entry_scene_uid),
                    manifest,
                    &persistent_section,
                    320,
                    240,
                )?;
            }
        }
        for target in app.targets.values_mut() {
            *target = RenderTarget {
                id: target.id,
                width: 320,
                height: 240,
                kind: TargetKind::Texture,
            };
        }
        // Step one skeleton frame before async assets arrive to verify progressive fallback safety.
        let mut pbr = PbrRenderer::default();
        pbr.set_lighting_path(lighting_path);
        log::info!(target: "falx::render", "Lighting path: {}", lighting_path.as_str());
        let skeleton_frame = app.frame(0.0)?;
        let (pre, evict) = app.take_frame_gpu_ops();
        let _ = pbr.apply_streaming_gpu_ops(&device, Some(&app.assets), skeleton_frame.number, &pre, &evict);
        let _ = pbr.draw(
            &mut device,
            unsafe { PbrShaders::embedded_native(&library) },
            &skeleton_frame,
        )?;
        app.apply_gpu_residency_events(pbr.drain_gpu_residency_events());
        let _ = forward_lifecycle_actions(&mut app, &cmd_tx);

        if is_partitioned {
            // Pump dynamic Stage-2 section & Stage-3 LOD/Proxy requests until initial frame settles.
            for _ in 0..32 {
                let mut received_any = false;
                while let Ok(msg) = asset_rx.try_recv() {
                    match msg {
                        StreamMessage::Asset(uid, asset) => {
                            app.install_streamed_asset(uid, *asset);
                            received_any = true;
                        }
                        StreamMessage::RequiredFailed(uid) => {
                            stop.store(true, Ordering::Release);
                            drop(cmd_tx);
                            let _ = asset_io.join();
                            return Err(Error(format!("required cloud asset {uid} unavailable")));
                        }
                        StreamMessage::Settled => {}
                    }
                }
                let f = app.frame(0.0)?;
                let (pre, evict) = app.take_frame_gpu_ops();
                let _ = pbr.apply_streaming_gpu_ops(&device, Some(&app.assets), f.number, &pre, &evict);
                let _ = pbr.draw(
                    &mut device,
                    unsafe { PbrShaders::embedded_native(&library) },
                    &f,
                )?;
                app.apply_gpu_residency_events(pbr.drain_gpu_residency_events());
                let had_actions = forward_lifecycle_actions(&mut app, &cmd_tx);
                if !received_any && !had_actions {
                    thread::sleep(Duration::from_millis(8));
                    if let Ok(StreamMessage::Asset(uid, asset)) = asset_rx.try_recv() {
                        app.install_streamed_asset(uid, *asset);
                        continue;
                    }
                }
            }
        } else {
            for msg in &asset_rx {
                match msg {
                    StreamMessage::Asset(uid, asset) => {
                        app.install_streamed_asset(uid, *asset);
                    }
                    StreamMessage::RequiredFailed(uid) => {
                        stop.store(true, Ordering::Release);
                        drop(cmd_tx);
                        let _ = asset_io.join();
                        return Err(Error(format!("required cloud asset {uid} unavailable")));
                    }
                    StreamMessage::Settled => break,
                }
            }
        }

        let frame0 = app.frame(0.0)?;
        let (pre0, evict0) = app.take_frame_gpu_ops();
        let _ = pbr.apply_streaming_gpu_ops(&device, Some(&app.assets), frame0.number, &pre0, &evict0);
        let drawn0 = pbr.draw(
            &mut device,
            unsafe { PbrShaders::embedded_native(&library) },
            &frame0,
        )?;
        app.apply_gpu_residency_events(pbr.drain_gpu_residency_events());
        let _ = forward_lifecycle_actions(&mut app, &cmd_tx);
        let target_id = frame0
            .first_target()
            .ok_or_else(|| Error("no render target in frame".into()))?
            .id;
        let tex0 = pbr
            .output(target_id)
            .ok_or_else(|| Error("missing offscreen output texture".into()))?;
        let rgba0 = pollster::block_on(falx_runtime::rhi::gpu::Device::read_rgba(&device, tex0))?;

        if is_partitioned {
            // Advance camera tour frames and drain streamed sections/LODs before capturing frame1.
            for _ in 0..8 {
                let f = app.frame(0.25)?;
                let (pre, evict) = app.take_frame_gpu_ops();
                let _ = pbr.apply_streaming_gpu_ops(&device, Some(&app.assets), f.number, &pre, &evict);
                let _ = pbr.draw(
                    &mut device,
                    unsafe { PbrShaders::embedded_native(&library) },
                    &f,
                )?;
                app.apply_gpu_residency_events(pbr.drain_gpu_residency_events());
                let _ = forward_lifecycle_actions(&mut app, &cmd_tx);
                thread::sleep(Duration::from_millis(8));
                while let Ok(StreamMessage::Asset(uid, asset)) = asset_rx.try_recv() {
                    app.install_streamed_asset(uid, *asset);
                }
            }
        }

        let frame1 = app.frame(0.75)?;
        let (pre1, evict1) = app.take_frame_gpu_ops();
        let _ = pbr.apply_streaming_gpu_ops(&device, Some(&app.assets), frame1.number, &pre1, &evict1);
        let drawn1 = pbr.draw(
            &mut device,
            unsafe { PbrShaders::embedded_native(&library) },
            &frame1,
        )?;
        stop.store(true, Ordering::Release);
        drop(cmd_tx);
        drop(asset_rx);
        asset_io
            .join()
            .map_err(|_| Error("AssetIO worker panicked".into()))??;
        let tex1 = pbr
            .output(target_id)
            .ok_or_else(|| Error("missing offscreen output texture".into()))?;
        let rgba1 = pollster::block_on(falx_runtime::rhi::gpu::Device::read_rgba(&device, tex1))?;

        let mut unique = std::collections::HashSet::new();
        for &px in rgba0.as_chunks::<4>().0 {
            unique.insert(px);
        }
        if !drawn0 || !drawn1 || unique.len() < 16 {
            return Err(Error(format!(
                "{BACKEND} offscreen verification rendered insufficient content (drawn={drawn0}/{drawn1}, unique_colors={})",
                unique.len()
            )));
        }
        let frames_differ = rgba0 != rgba1;
        let mut ppm = "P6\n320 240\n255\n".as_bytes().to_vec();
        for px in rgba0.as_chunks::<4>().0 {
            ppm.extend_from_slice(&px[..3]);
        }
        fs::write(out_ppm, ppm)?;
        log::info!(target: "falx::render", "{BACKEND} presented 320x240");
        log::info!(target: "falx::render", "PBR required PSOs warmed: {}", pbr.last_frame_prewarmed());
        println!(
            "{BACKEND} offscreen verified unique_colors={} frames_differ={} warmed={}",
            unique.len(),
            frames_differ,
            pbr.last_frame_prewarmed()
        );
        Ok(())
    }

    pub fn run() -> Result<()> {
        let mut arguments = std::env::args_os().skip(1);
        let mut package: Option<PathBuf> = None;
        let mut offscreen: Option<(PathBuf, PathBuf)> = None;
        let mut lighting_path: Option<LightingPath> = None;
        #[cfg(feature = "profiler")]
        let mut profiler_bind: Option<String> = None;
        #[cfg(feature = "profiler")]
        let mut profiler_port: Option<u16> = None;

        while let Some(flag) = arguments.next() {
            if flag == "--verify-gpu" {
                let texture_check = built_shader(Shader::TextureCheck, TEXTURE_CHECK)?;
                let device = unsafe { open_device(None) }?;
                pollster::block_on(verify_textures(&device, texture_check))?;
                let compute_mod = compute_shader_module(&device)?;
                pollster::block_on(verify_compute(
                    &device,
                    gpu::ShaderStage {
                        module: &compute_mod,
                        entry: "compute_main",
                        constants: &[],
                    },
                ))?;
                println!(
                    "{} verified 2D/3D texture upload and sampling and compute readback",
                    device.adapter_name()
                );
                return Ok(());
            } else if flag == "--verify-offscreen" {
                let pkg = PathBuf::from(
                    arguments
                        .next()
                        .ok_or_else(|| Error("missing package path".into()))?,
                );
                let out = PathBuf::from(
                    arguments
                        .next()
                        .ok_or_else(|| Error("missing output ppm path".into()))?,
                );
                offscreen = Some((pkg, out));
            } else if flag == "--lighting-path" {
                let value = arguments
                    .next()
                    .ok_or_else(|| Error("missing --lighting-path value".into()))?;
                lighting_path = Some(LightingPath::parse(&value.to_string_lossy())?);
            } else if flag == "--package" {
                package = Some(PathBuf::from(
                    arguments
                        .next()
                        .ok_or_else(|| Error("missing --package path".into()))?,
                ));
            } else {
                #[cfg(feature = "profiler")]
                if flag == "--profiler-bind" {
                    let v = arguments
                        .next()
                        .ok_or_else(|| Error("missing --profiler-bind address".into()))?;
                    profiler_bind = Some(v.to_string_lossy().into_owned());
                    continue;
                } else if flag == "--profiler-port" {
                    let v = arguments
                        .next()
                        .ok_or_else(|| Error("missing --profiler-port value".into()))?;
                    let port = v
                        .to_string_lossy()
                        .parse::<u16>()
                        .map_err(|_| Error("invalid --profiler-port".into()))?;
                    profiler_port = Some(port);
                    continue;
                }
                return Err(Error(format!(
                    "unknown player argument: {}",
                    flag.to_string_lossy()
                )));
            }
        }
        if let Some((pkg, out)) = offscreen {
            return verify_offscreen(&pkg, &out, lighting_path);
        }
        let path = match package {
            Some(p) => p,
            None => std::env::current_exe()?
                .parent()
                .ok_or_else(|| Error("missing executable directory".into()))?
                .to_owned(),
        };
        play(
            &path,
            lighting_path,
            #[cfg(feature = "profiler")]
            profiler_bind.as_deref(),
            #[cfg(feature = "profiler")]
            profiler_port,
        )
    }
}

fn main() {
    use falx_runtime::foundation::log;

    log::init(log::Config::default());
    #[cfg(windows)]
    let result = windows_player::run();
    #[cfg(not(windows))]
    let result: falx_runtime::foundation::Result<()> = Err(falx_runtime::foundation::Error(
        "the native PC player requires Windows".into(),
    ));
    if let Err(error) = result {
        log::error!(target: "falx::launcher", "{error}");
        std::process::exit(1);
    }
}
