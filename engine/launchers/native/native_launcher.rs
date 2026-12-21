#[cfg(windows)]
mod windows_player {
    #[cfg(not(feature = "pc-vulkan"))]
    use falx_runtime::rhi::gfx::TrustedDxil;
    #[cfg(feature = "pc-vulkan")]
    use falx_runtime::rhi::gfx::TrustedSpirv;
    use falx_runtime::{
        application::Application,
        fileloader::{
            cooked::{CookedAsset, SceneAsset},
            mount::{MultiMountLoader, PakMount},
            shader::ShaderLibrary,
            streamer::{AsyncAssetStreamer, LoadAllAsyncPolicy},
            uid::{AssetUid, ResourceKind},
        },
        filesystem::{LocalFileSystem, ready},
        foundation::{Error, Result, log},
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
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
            mpsc::{Receiver, TryRecvError, sync_channel},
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

    fn compute_shader() -> Result<gpu::ShaderStage<'static>> {
        let compute = COMPUTE_CHECK
            .ok_or_else(|| Error("missing embedded compute verification shader".into()))?;
        #[cfg(not(feature = "pc-vulkan"))]
        let source = unsafe { gpu::ShaderSource::dxil(compute) };
        #[cfg(feature = "pc-vulkan")]
        let source = unsafe { gpu::ShaderSource::spirv(compute) };
        Ok(gpu::ShaderStage {
            source,
            entry: "compute_main",
            constants: &[],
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

    enum StreamMessage {
        Asset(AssetUid, Arc<CookedAsset>),
        Settled,
    }

    struct MountedScene {
        entry_scene: SceneAsset,
        loader: MultiMountLoader,
    }

    fn open_mounted_scene(path: &Path) -> Result<MountedScene> {
        let (directory, pak_names) = discover_paks(path)?;
        let mut loader = MultiMountLoader::default();
        let mut first_scene_uid = None;
        for (idx, name) in pak_names.iter().enumerate() {
            let fs = LocalFileSystem::new(&directory)?;
            let mount = ready(PakMount::open(fs, name, PACKAGE_TARGET))?;
            for (uid, meta) in mount.entries() {
                if meta.kind == ResourceKind::Scene && first_scene_uid.is_none() {
                    first_scene_uid = Some(*uid);
                }
            }
            loader.mount(idx as i32, Box::new(mount));
        }
        let scene_uid = first_scene_uid
            .ok_or_else(|| Error("no scene entry found in mounted .fpak files".into()))?;
        let scene_asset = ready(loader.load_single(scene_uid))?;
        let CookedAsset::Scene(entry_scene) = scene_asset else {
            return Err(Error("failed to decode entry scene from pak".into()));
        };
        Ok(MountedScene {
            entry_scene,
            loader,
        })
    }

    fn spawn_asset_streamer(
        entry_scene: SceneAsset,
        loader: MultiMountLoader,
        stop: Arc<AtomicBool>,
    ) -> Result<(Receiver<StreamMessage>, thread::JoinHandle<Result<()>>)> {
        let (tx, rx) = sync_channel::<StreamMessage>(32);
        let handle = thread::Builder::new()
            .name("AssetIO".into())
            .spawn(move || -> Result<()> {
                falx_runtime::profile_thread!("AssetIO");
                let mut streamer = AsyncAssetStreamer::new(LoadAllAsyncPolicy::default());
                streamer.enqueue_dependencies(&CookedAsset::Scene(entry_scene));
                while !stop.load(Ordering::Acquire) {
                    let batch = streamer.next_batch();
                    if batch.is_empty() {
                        let _ = tx.send(StreamMessage::Settled);
                        break;
                    }
                    for (generation, uid) in batch {
                        if stop.load(Ordering::Acquire) {
                            return Ok(());
                        }
                        falx_runtime::profile_scope!(
                            falx_runtime::profiler::MODULE_CPU,
                            "AssetIO::LoadSingle"
                        );
                        match ready(loader.load_single(uid)) {
                            Ok(asset) => {
                                streamer.complete(generation, uid, &asset);
                                if tx.send(StreamMessage::Asset(uid, Arc::new(asset))).is_err() {
                                    return Ok(());
                                }
                            }
                            Err(err) => {
                                log::warn!(
                                    target: "falx::stream",
                                    "native async asset {uid} failed: {err}"
                                );
                                streamer.fail(generation, uid, err.0);
                            }
                        }
                    }
                }
                Ok(())
            })?;
        Ok((rx, handle))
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
        if message == WM_CLOSE {
            unsafe { PostQuitMessage(0) };
            return 0;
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

    fn play(
        path: &Path,
        lighting_path_override: Option<LightingPath>,
        #[cfg(feature = "profiler")] profiler_cli_bind: Option<&str>,
        #[cfg(feature = "profiler")] profiler_cli_port: Option<u16>,
    ) -> Result<()> {
        let mounted = open_mounted_scene(path)?;
        let lighting_path = lighting_path_override.unwrap_or(mounted.entry_scene.lighting_path);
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
        let bytes = RENDER_SHADERS.ok_or_else(|| {
            Error(format!(
                "missing embedded {BACKEND} shader library. Build through falx-cli export"
            ))
        })?;
        let library = ShaderLibrary::decode(bytes)?;
        let window = Window::open()?;
        let hwnd = NonZeroIsize::new(window.0 as isize).expect("valid Win32 window");
        let size = Arc::new(AtomicU64::new(window.size()));
        let stop = Arc::new(AtomicBool::new(false));
        let (asset_rx, asset_io) = spawn_asset_streamer(
            mounted.entry_scene.clone(),
            mounted.loader,
            Arc::clone(&stop),
        )?;
        let (game_tx, game_rx) = sync_channel(1);
        let (render_tx, render_rx) = sync_channel::<Frame>(1);

        let entry_scene = mounted.entry_scene;
        let game_size = Arc::clone(&size);
        let game_stop = Arc::clone(&stop);
        let game = thread::Builder::new()
            .name("Game".into())
            .spawn(move || -> Result<()> {
                falx_runtime::profile_thread!("Game");
                let mut app = Application::default();
                app.load_scene_asset(&entry_scene, 640, 480)?;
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
                                    log::info!(target: "falx::stream", "Native async asset streaming settled");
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
                        let data = app.game(dt)?;
                        if game_tx
                            .send((frame_id, data, app.pipelines.clone(), app.targets.clone()))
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
                    for (frame_id, data, pipelines, targets) in game_rx {
                        let frame =
                            render_frame(frame_id, &mut scenes, data, &pipelines, &targets)?;
                        if render_tx.send(frame).is_err() {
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
                for frame in render_rx {
                    if rhi_stop.load(Ordering::Acquire) {
                        break;
                    }
                    #[cfg(feature = "profiler")]
                    let frame_start_ns = falx_runtime::profiler::now_ns();
                    let drawn = if !frame.pbr_passes.is_empty() {
                        pbr.draw(
                            &mut device,
                            unsafe { PbrShaders::embedded_native(&library) },
                            &frame,
                        )?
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
                            log::info!(
                                target: "falx::render",
                                "PBR required PSOs warmed: {}",
                                pbr.last_frame_prewarmed()
                            );
                            last_size = Some(dimensions);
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
        let lighting_path = lighting_path_override.unwrap_or(mounted.entry_scene.lighting_path);
        let bytes = RENDER_SHADERS.ok_or_else(|| {
            Error(format!(
                "missing embedded {BACKEND} shader library. Build through falx-cli export"
            ))
        })?;
        let library = ShaderLibrary::decode(bytes)?;
        let mut device = unsafe { open_device(None) }?;
        log::info!(target: "falx::rhi", "Native graphics adapter: {}", device.adapter_name());
        let mut app = Application::default();
        app.load_scene_asset(&mounted.entry_scene, 320, 240)?;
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
        let _ = pbr.draw(
            &mut device,
            unsafe { PbrShaders::embedded_native(&library) },
            &skeleton_frame,
        )?;

        let stop = Arc::new(AtomicBool::new(false));
        let (asset_rx, asset_io) = spawn_asset_streamer(
            mounted.entry_scene,
            mounted.loader,
            Arc::clone(&stop),
        )?;
        for msg in asset_rx {
            match msg {
                StreamMessage::Asset(uid, asset) => {
                    app.assets.upsert_cooked(uid, asset.as_ref());
                }
                StreamMessage::Settled => break,
            }
        }
        asset_io
            .join()
            .map_err(|_| Error("AssetIO worker panicked".into()))??;

        let frame0 = app.frame(0.0)?;
        let drawn0 = pbr.draw(
            &mut device,
            unsafe { PbrShaders::embedded_native(&library) },
            &frame0,
        )?;
        let target_id = frame0
            .first_target()
            .ok_or_else(|| Error("no render target in frame".into()))?
            .id;
        let tex0 = pbr
            .output(target_id)
            .ok_or_else(|| Error("missing offscreen output texture".into()))?;
        let rgba0 = pollster::block_on(falx_runtime::rhi::gpu::Device::read_rgba(&device, tex0))?;

        let frame1 = app.frame(0.75)?;
        let drawn1 = pbr.draw(
            &mut device,
            unsafe { PbrShaders::embedded_native(&library) },
            &frame1,
        )?;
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
                pollster::block_on(verify_compute(&device, compute_shader()?))?;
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
