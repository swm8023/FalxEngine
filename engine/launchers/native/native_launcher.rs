#[cfg(windows)]
mod windows_player {
    #[cfg(not(feature = "pc-vulkan"))]
    use falx_runtime::rhi::gfx::TrustedDxil;
    #[cfg(feature = "pc-vulkan")]
    use falx_runtime::rhi::gfx::TrustedSpirv;
    use falx_runtime::{
        application::Application,
        fileloader::{
            mount::{MultiMountLoader, PakMount},
            native_stream::{
                MountedScene, NativeSource, StreamCommand, StreamMessage,
                stream_root_asset_with_commands,
            },
            uid::{AssetUid, ResourceKind},
        },
        filesystem::{LocalFileSystem, ready},
        foundation::{Error, Result, log},
        input::{InputEvent, KeyCode, MouseButton},
        render::{
            Frame, LightingPath,
            graphics::{verify_compute, verify_textures},
            pbr::{PbrRenderer, PbrShaders},
            render_frame,
        },
        rhi::{
            gfx::{Shader, ShaderCode},
            gpu::{self, Surface as _},
        },
        wgpu_backend::{SurfaceTargetUnsafe, WgpuDevice, rwh},
        window::{PresentMode, WindowCommand, WindowConfig, WindowMode},
    };
    use std::{
        cell::RefCell,
        collections::HashMap,
        fs,
        num::NonZeroIsize,
        path::{Path, PathBuf},
        ptr::{null, null_mut},
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
            mpsc::{Receiver, Sender, TryRecvError, channel, sync_channel},
        },
        thread,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Devices::HumanInterfaceDevice::{HID_USAGE_GENERIC_MOUSE, HID_USAGE_PAGE_GENERIC},
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO,
            MonitorFromWindow,
        },
        Media::{timeBeginPeriod, timeEndPeriod},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{
                AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                GetDpiForWindow, SetProcessDpiAwarenessContext,
            },
            Input::{
                GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE,
                RAWINPUTHEADER, RID_INPUT, RIM_TYPEMOUSE, RegisterRawInputDevices,
            },
            Input::KeyboardAndMouse::{
                GetKeyState, MAPVK_VSC_TO_VK_EX, MapVirtualKeyW, ReleaseCapture, SetCapture,
                TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_MENU,
            },
            WindowsAndMessaging::*,
        },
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
        let fs = LocalFileSystem::new(directory)?;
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
        MountedScene::open(loader, scene_uid, boot, RENDER_SHADERS)
    }

    fn spawn_asset_streamer(
        loader: NativeSource,
        stop: Arc<AtomicBool>,
        cmd_rx: Receiver<StreamCommand>,
    ) -> Result<(Receiver<StreamMessage>, thread::JoinHandle<Result<()>>)> {
        let (tx, rx) = sync_channel::<StreamMessage>(32);
        let handle = thread::Builder::new()
            .name("AssetIO".into())
            .spawn(move || {
                falx_runtime::profile_thread!("AssetIO");
                stream_root_asset_with_commands(loader, &stop, cmd_rx, tx)
            })?;
        Ok((rx, handle))
    }

    fn forward_lifecycle_actions(
        app: &mut Application,
        cmd_tx: &Sender<StreamCommand>,
        first: bool,
    ) -> Result<bool> {
        let actions = app.drain_lifecycle_actions();
        if !first && actions.is_empty() {
            return Ok(false);
        }
        cmd_tx
            .send(actions)
            .map_err(|_| Error("asset worker disconnected".into()))?;
        Ok(true)
    }

    const WM_APP_WINDOW_CMD: u32 = WM_APP + 1;
    const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
    const MK_ANY_MOUSE_BUTTON: usize = 0x0001 | 0x0002 | 0x0010;

    /// Accumulates UTF-16 code units from `WM_CHAR` (including surrogate pairs for emoji / CJK Ext)
    /// and filters out ASCII/Unicode control characters.
    #[derive(Clone, Copy, Debug, Default)]
    pub(crate) struct Utf16CharDecoder {
        pending_high: Option<u16>,
    }

    impl Utf16CharDecoder {
        pub(crate) fn clear(&mut self) {
            self.pending_high = None;
        }

        pub(crate) fn push(&mut self, unit: u16) -> Option<char> {
            if (0xD800..=0xDBFF).contains(&unit) {
                self.pending_high = Some(unit);
                return None;
            }
            if (0xDC00..=0xDFFF).contains(&unit) {
                let high = self.pending_high.take()?;
                let cp = 0x10000 + (((u32::from(high) - 0xD800) << 10) | (u32::from(unit) - 0xDC00));
                return char::from_u32(cp).filter(|ch| !ch.is_control());
            }
            self.pending_high = None;
            char::from_u32(u32::from(unit)).filter(|ch| !ch.is_control())
        }
    }

    /// Normalizes Win32 `WM_MOUSEWHEEL` `wparam` into logical scroll lines (positive = up, negative = down).
    pub(crate) fn win32_wheel_lines(wparam: WPARAM) -> f32 {
        (((wparam >> 16) as i16 as f32) / 120.0) * 3.0
    }

    /// Normalizes Win32 `WM_MOUSEHWHEEL` `wparam` into logical scroll lines.
    pub(crate) fn win32_hwheel_lines(wparam: WPARAM) -> f32 {
        -(((wparam >> 16) as i16 as f32) / 120.0) * 3.0
    }

    /// Saved windowed-mode rectangle and styles restored when leaving `BorderlessFullscreen`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct WindowedPlacement {
        pub(crate) left: i32,
        pub(crate) top: i32,
        pub(crate) right: i32,
        pub(crate) bottom: i32,
        pub(crate) style: u32,
        pub(crate) ex_style: u32,
    }

    impl WindowedPlacement {
        pub(crate) fn width(self) -> i32 {
            (self.right - self.left).max(1)
        }

        pub(crate) fn height(self) -> i32 {
            (self.bottom - self.top).max(1)
        }
    }

    /// Computes the target frame pacing interval for the Game thread deadline scheduler.
    /// Returns `None` when focused and uncapped (`max_fps == 0`) so swapchain backpressure paces frames.
    pub(crate) fn target_frame_interval(
        max_fps: u32,
        unfocused_fps: u32,
        focused: bool,
        minimized: bool,
    ) -> Option<Duration> {
        if minimized {
            return Some(Duration::from_millis(100));
        }
        let fps = if focused { max_fps } else { unfocused_fps };
        if fps == 0 {
            None
        } else {
            Some(Duration::from_secs_f64(1.0 / f64::from(fps.clamp(1, 1000))))
        }
    }

    struct TimerPeriodGuard(u32);

    impl TimerPeriodGuard {
        fn new(period_ms: u32) -> Self {
            unsafe {
                timeBeginPeriod(period_ms);
            }
            Self(period_ms)
        }
    }

    impl Drop for TimerPeriodGuard {
        fn drop(&mut self) {
            unsafe {
                timeEndPeriod(self.0);
            }
        }
    }

    enum HostWindowUpdate {
        Mode(WindowMode),
        Title(String),
        Dpi(f32),
        Focused(bool),
        Minimized(bool),
        CursorVisible(bool),
        CursorLocked(bool),
    }

    enum RhiUpdate {
        PresentState {
            mode: PresentMode,
            supported: Vec<PresentMode>,
        },
    }

    struct WindowHostState {
        hwnd: HWND,
        input_tx: Sender<InputEvent>,
        state_tx: Sender<HostWindowUpdate>,
        cmd_rx: Receiver<WindowCommand>,
        dpi: u32,
        min_logical_size: [u32; 2],
        resizable: bool,
        mode: WindowMode,
        title: String,
        saved_placement: Option<WindowedPlacement>,
        fullscreen_shortcuts: bool,
        focused: bool,
        minimized: bool,
        mouse_tracked: bool,
        cursor_visible: bool,
        cursor_locked: bool,
        cursor_hidden_by_host: bool,
        utf16: Utf16CharDecoder,
    }

    impl WindowHostState {
        fn dpi_scale(&self) -> f32 {
            (self.dpi.max(48) as f32 / 96.0).clamp(0.5, 4.0)
        }

        fn push_input(&self, ev: InputEvent) {
            let _ = self.input_tx.send(ev);
        }

        fn push_state(&self, update: HostWindowUpdate) {
            let _ = self.state_tx.send(update);
        }

        fn logical_xy(&self, lparam: LPARAM) -> (f32, f32) {
            let scale = self.dpi_scale();
            let x = (lparam & 0xFFFF) as i16 as f32 / scale;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32 / scale;
            (x, y)
        }

        fn emit_viewport_resize(&self) {
            let mut rect = RECT::default();
            if unsafe { IsIconic(self.hwnd) } != 0
                || unsafe { GetClientRect(self.hwnd, &mut rect) } == 0
            {
                return;
            }
            let width = (rect.right - rect.left).max(0) as f32;
            let height = (rect.bottom - rect.top).max(0) as f32;
            if width > 0.0 && height > 0.0 {
                let scale = self.dpi_scale();
                self.push_input(InputEvent::ViewportResize {
                    width: width / scale,
                    height: height / scale,
                    dpi_scale: scale,
                });
            }
        }

        fn windowed_style(&self) -> u32 {
            if self.resizable {
                WS_OVERLAPPEDWINDOW
            } else {
                WS_OVERLAPPEDWINDOW & !(WS_THICKFRAME | WS_MAXIMIZEBOX)
            }
        }

        fn set_os_cursor_hidden(&mut self, hidden: bool) {
            if self.cursor_hidden_by_host == hidden {
                return;
            }
            unsafe {
                if hidden {
                    while ShowCursor(0) >= 0 {}
                } else {
                    while ShowCursor(1) < 0 {}
                }
            }
            self.cursor_hidden_by_host = hidden;
        }

        fn apply_cursor_clip(&self) {
            unsafe {
                if self.cursor_locked && self.focused && !self.minimized {
                    let mut rect = RECT::default();
                    if GetClientRect(self.hwnd, &mut rect) != 0 {
                        let mut tl = POINT {
                            x: rect.left,
                            y: rect.top,
                        };
                        let mut br = POINT {
                            x: rect.right,
                            y: rect.bottom,
                        };
                        if ClientToScreen(self.hwnd, &mut tl) != 0
                            && ClientToScreen(self.hwnd, &mut br) != 0
                        {
                            let clip = RECT {
                                left: tl.x,
                                top: tl.y,
                                right: br.x,
                                bottom: br.y,
                            };
                            ClipCursor(&clip);
                            return;
                        }
                    }
                }
                ClipCursor(null());
            }
        }

        fn apply_cursor_visible(&mut self, visible: bool) {
            self.cursor_visible = visible;
            let should_hide = self.focused && (!self.cursor_visible || self.cursor_locked);
            self.set_os_cursor_hidden(should_hide);
            self.push_state(HostWindowUpdate::CursorVisible(visible));
        }

        fn apply_cursor_locked(&mut self, locked: bool) {
            let effective = locked && self.focused && !self.minimized;
            self.cursor_locked = effective;
            self.apply_cursor_clip();
            let should_hide = self.focused && (!self.cursor_visible || self.cursor_locked);
            self.set_os_cursor_hidden(should_hide);
            self.push_input(InputEvent::CursorLockChanged { locked: effective });
            self.push_state(HostWindowUpdate::CursorLocked(effective));
        }

        fn apply_title(&mut self, title: String) {
            if title == self.title {
                return;
            }
            let wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
            unsafe {
                SetWindowTextW(self.hwnd, wide.as_ptr());
            }
            self.title = title.clone();
            self.push_state(HostWindowUpdate::Title(title));
        }

        fn apply_logical_size(&mut self, width: u32, height: u32) {
            if self.mode != WindowMode::Windowed {
                return;
            }
            let w_logical = width.max(self.min_logical_size[0]).clamp(1, 8192);
            let h_logical = height.max(self.min_logical_size[1]).clamp(1, 8192);
            let scale = self.dpi_scale();
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: (w_logical as f32 * scale).round().max(1.0) as i32,
                bottom: (h_logical as f32 * scale).round().max(1.0) as i32,
            };
            let style = unsafe { GetWindowLongW(self.hwnd, GWL_STYLE) as u32 };
            let ex_style = unsafe { GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32 };
            unsafe {
                AdjustWindowRectExForDpi(&mut rect, style, 0, ex_style, self.dpi);
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    0,
                    0,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            self.emit_viewport_resize();
            self.apply_cursor_clip();
        }

        fn apply_mode(&mut self, mode: WindowMode) {
            if self.mode == mode {
                return;
            }
            match mode {
                WindowMode::BorderlessFullscreen => {
                    let mut rect = RECT::default();
                    unsafe {
                        GetWindowRect(self.hwnd, &mut rect);
                    }
                    let style = unsafe { GetWindowLongW(self.hwnd, GWL_STYLE) as u32 };
                    let ex_style = unsafe { GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32 };
                    self.saved_placement = Some(WindowedPlacement {
                        left: rect.left,
                        top: rect.top,
                        right: rect.right,
                        bottom: rect.bottom,
                        style,
                        ex_style,
                    });
                    let monitor = unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) };
                    let mut info = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
                        let m = info.rcMonitor;
                        unsafe {
                            SetWindowLongW(
                                self.hwnd,
                                GWL_STYLE,
                                ((style & !WS_OVERLAPPEDWINDOW) | WS_POPUP | WS_VISIBLE) as i32,
                            );
                            SetWindowPos(
                                self.hwnd,
                                HWND_TOP,
                                m.left,
                                m.top,
                                m.right - m.left,
                                m.bottom - m.top,
                                SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
                            );
                        }
                    }
                    self.mode = WindowMode::BorderlessFullscreen;
                }
                WindowMode::Windowed => {
                    let placement = self.saved_placement.take().unwrap_or(WindowedPlacement {
                        left: 100,
                        top: 100,
                        right: 1380,
                        bottom: 820,
                        style: self.windowed_style() | WS_VISIBLE,
                        ex_style: 0,
                    });
                    unsafe {
                        SetWindowLongW(
                            self.hwnd,
                            GWL_STYLE,
                            (placement.style | WS_VISIBLE) as i32,
                        );
                        SetWindowLongW(self.hwnd, GWL_EXSTYLE, placement.ex_style as i32);
                        SetWindowPos(
                            self.hwnd,
                            null_mut(),
                            placement.left,
                            placement.top,
                            placement.width(),
                            placement.height(),
                            SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
                        );
                    }
                    self.mode = WindowMode::Windowed;
                }
            }
            self.emit_viewport_resize();
            self.apply_cursor_clip();
            self.push_state(HostWindowUpdate::Mode(self.mode));
        }

        fn toggle_fullscreen(&mut self) {
            let next = match self.mode {
                WindowMode::Windowed => WindowMode::BorderlessFullscreen,
                WindowMode::BorderlessFullscreen => WindowMode::Windowed,
            };
            self.apply_mode(next);
        }

        fn drain_commands(&mut self) {
            let cmds: Vec<WindowCommand> = std::iter::from_fn(|| self.cmd_rx.try_recv().ok()).collect();
            for cmd in cmds {
                match cmd {
                    WindowCommand::SetMode { mode } => self.apply_mode(mode),
                    WindowCommand::ToggleFullscreen => self.toggle_fullscreen(),
                    WindowCommand::SetSize { width, height } => {
                        self.apply_logical_size(width, height);
                    }
                    WindowCommand::SetTitle { title } => self.apply_title(title),
                    WindowCommand::SetCursorVisible { visible } => {
                        self.apply_cursor_visible(visible);
                    }
                    WindowCommand::SetCursorLocked { locked } => {
                        self.apply_cursor_locked(locked);
                    }
                    WindowCommand::RequestExit => {
                        unsafe { PostQuitMessage(0) };
                    }
                    WindowCommand::SetPresentMode { .. }
                    | WindowCommand::SetFrameRateLimit { .. } => {}
                }
            }
        }
    }

    thread_local! {
        static HOST_STATE: RefCell<Option<WindowHostState>> = const { RefCell::new(None) };
    }

    fn with_host<R>(f: impl FnOnce(&mut WindowHostState) -> R) -> Option<R> {
        HOST_STATE.with(|cell| cell.borrow_mut().as_mut().map(f))
    }

    fn map_win32_key(wparam: WPARAM, lparam: LPARAM) -> Option<KeyCode> {
        let vk = wparam as u16;
        let scancode = ((lparam >> 16) & 0xFF) as u32;
        let extended = (lparam & (1 << 24)) != 0;
        let resolved_vk = match vk {
            0x10 => unsafe { MapVirtualKeyW(scancode, MAPVK_VSC_TO_VK_EX) as u16 },
            0x11 => {
                if extended {
                    0xA3
                } else {
                    0xA2
                }
            }
            0x12 => {
                if extended {
                    0xA5
                } else {
                    0xA4
                }
            }
            other => other,
        };
        KeyCode::from_win32_vk(resolved_vk).or_else(|| KeyCode::from_win32_vk(vk))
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
            WM_APP_WINDOW_CMD => {
                with_host(|s| s.drain_commands());
                return 0;
            }
            WM_GETMINMAXINFO => {
                if let Some((min_w, min_h, dpi, style, ex_style)) = with_host(|s| {
                    let scale = s.dpi_scale();
                    let min_w = (s.min_logical_size[0] as f32 * scale).round().max(1.0) as i32;
                    let min_h = (s.min_logical_size[1] as f32 * scale).round().max(1.0) as i32;
                    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) as u32 };
                    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 };
                    (min_w, min_h, s.dpi, style, ex_style)
                }) {
                    let mut rect = RECT {
                        left: 0,
                        top: 0,
                        right: min_w,
                        bottom: min_h,
                    };
                    unsafe {
                        AdjustWindowRectExForDpi(&mut rect, style, 0, ex_style, dpi);
                        let mmi = &mut *(lparam as *mut MINMAXINFO);
                        mmi.ptMinTrackSize.x = rect.right - rect.left;
                        mmi.ptMinTrackSize.y = rect.bottom - rect.top;
                    }
                    return 0;
                }
            }
            WM_DPICHANGED => {
                let new_dpi = (wparam & 0xFFFF) as u32;
                let suggested = unsafe { *(lparam as *const RECT) };
                unsafe {
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                with_host(|s| {
                    s.dpi = new_dpi.max(48);
                    s.push_state(HostWindowUpdate::Dpi(s.dpi_scale()));
                    s.emit_viewport_resize();
                    s.apply_cursor_clip();
                });
                return 0;
            }
            WM_SIZE => {
                let minimized = wparam == SIZE_MINIMIZED as usize;
                with_host(|s| {
                    if s.minimized != minimized {
                        s.minimized = minimized;
                        s.push_state(HostWindowUpdate::Minimized(minimized));
                    }
                    if !minimized {
                        s.emit_viewport_resize();
                    }
                    s.apply_cursor_clip();
                });
            }
            WM_MOVE => {
                with_host(|s| s.apply_cursor_clip());
            }
            WM_SETFOCUS => {
                with_host(|s| {
                    s.focused = true;
                    s.push_input(InputEvent::WindowFocusChanged { focused: true });
                    s.push_state(HostWindowUpdate::Focused(true));
                    let should_hide = !s.cursor_visible || s.cursor_locked;
                    s.set_os_cursor_hidden(should_hide);
                    s.apply_cursor_clip();
                });
            }
            WM_KILLFOCUS => {
                unsafe {
                    ReleaseCapture();
                    ClipCursor(null());
                }
                with_host(|s| {
                    s.focused = false;
                    s.utf16.clear();
                    s.set_os_cursor_hidden(false);
                    if s.cursor_locked {
                        s.cursor_locked = false;
                        s.push_input(InputEvent::CursorLockChanged { locked: false });
                        s.push_state(HostWindowUpdate::CursorLocked(false));
                    }
                    s.push_input(InputEvent::WindowFocusChanged { focused: false });
                    s.push_state(HostWindowUpdate::Focused(false));
                });
            }
            WM_SETCURSOR => {
                let hit_client = (lparam & 0xFFFF) as u32 == HTCLIENT;
                let hide = hit_client
                    && with_host(|s| s.focused && (!s.cursor_visible || s.cursor_locked))
                        .unwrap_or(false);
                if hide {
                    unsafe {
                        SetCursor(null_mut());
                    }
                    return 1;
                }
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let vk = wparam as u16;
                let repeat = (lparam & (1 << 30)) != 0;
                let alt_pressed =
                    (lparam & (1 << 29)) != 0 || ((unsafe { GetKeyState(i32::from(VK_MENU)) } as u16) & 0x8000) != 0;
                let shortcuts = with_host(|s| s.fullscreen_shortcuts).unwrap_or(false);
                if shortcuts && (vk == 0x7A || (vk == 0x0D && alt_pressed)) {
                    if !repeat {
                        with_host(|s| s.toggle_fullscreen());
                    }
                    return 0;
                }
                if let Some(key) = map_win32_key(wparam, lparam) {
                    with_host(|s| s.push_input(InputEvent::KeyDown { key }));
                }
            }
            WM_SYSCHAR => {
                if wparam == 0x0D && with_host(|s| s.fullscreen_shortcuts).unwrap_or(false) {
                    return 0;
                }
            }
            WM_KEYUP | WM_SYSKEYUP => {
                if let Some(key) = map_win32_key(wparam, lparam) {
                    with_host(|s| s.push_input(InputEvent::KeyUp { key }));
                }
            }
            WM_CHAR => {
                with_host(|s| {
                    if let Some(ch) = s.utf16.push(wparam as u16) {
                        s.push_input(InputEvent::TextInput {
                            text: ch.to_string(),
                        });
                    }
                });
            }
            WM_MOUSEMOVE => {
                with_host(|s| {
                    if !s.mouse_tracked {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if unsafe { TrackMouseEvent(&mut tme) } != 0 {
                            s.mouse_tracked = true;
                        }
                    }
                    if !s.cursor_locked {
                        let (x, y) = s.logical_xy(lparam);
                        s.push_input(InputEvent::PointerMove { x, y });
                    }
                });
            }
            WM_MOUSELEAVE_MSG => {
                with_host(|s| {
                    s.mouse_tracked = false;
                    s.push_input(InputEvent::PointerLeave);
                });
            }
            WM_LBUTTONDOWN => {
                unsafe { SetCapture(hwnd) };
                with_host(|s| {
                    let (x, y) = s.logical_xy(lparam);
                    s.push_input(InputEvent::PointerDown {
                        button: MouseButton::Left,
                        x,
                        y,
                    });
                });
            }
            WM_LBUTTONUP => {
                if (wparam & MK_ANY_MOUSE_BUTTON) == 0 {
                    unsafe { ReleaseCapture() };
                }
                with_host(|s| {
                    let (x, y) = s.logical_xy(lparam);
                    s.push_input(InputEvent::PointerUp {
                        button: MouseButton::Left,
                        x,
                        y,
                    });
                });
            }
            WM_RBUTTONDOWN => {
                unsafe { SetCapture(hwnd) };
                with_host(|s| {
                    let (x, y) = s.logical_xy(lparam);
                    s.push_input(InputEvent::PointerDown {
                        button: MouseButton::Right,
                        x,
                        y,
                    });
                });
            }
            WM_RBUTTONUP => {
                if (wparam & MK_ANY_MOUSE_BUTTON) == 0 {
                    unsafe { ReleaseCapture() };
                }
                with_host(|s| {
                    let (x, y) = s.logical_xy(lparam);
                    s.push_input(InputEvent::PointerUp {
                        button: MouseButton::Right,
                        x,
                        y,
                    });
                });
            }
            WM_MBUTTONDOWN => {
                unsafe { SetCapture(hwnd) };
                with_host(|s| {
                    let (x, y) = s.logical_xy(lparam);
                    s.push_input(InputEvent::PointerDown {
                        button: MouseButton::Middle,
                        x,
                        y,
                    });
                });
            }
            WM_MBUTTONUP => {
                if (wparam & MK_ANY_MOUSE_BUTTON) == 0 {
                    unsafe { ReleaseCapture() };
                }
                with_host(|s| {
                    let (x, y) = s.logical_xy(lparam);
                    s.push_input(InputEvent::PointerUp {
                        button: MouseButton::Middle,
                        x,
                        y,
                    });
                });
            }
            WM_MOUSEWHEEL => {
                let dy = win32_wheel_lines(wparam);
                with_host(|s| s.push_input(InputEvent::Wheel { dx: 0.0, dy }));
            }
            WM_MOUSEHWHEEL => {
                let dx = win32_hwheel_lines(wparam);
                with_host(|s| s.push_input(InputEvent::Wheel { dx, dy: 0.0 }));
            }
            WM_INPUT => {
                with_host(|s| {
                    if !s.cursor_locked || !s.focused {
                        return;
                    }
                    let mut raw = RAWINPUT::default();
                    let mut size = std::mem::size_of::<RAWINPUT>() as u32;
                    let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
                    let read = unsafe {
                        GetRawInputData(
                            lparam as HRAWINPUT,
                            RID_INPUT,
                            (&mut raw as *mut RAWINPUT).cast(),
                            &mut size,
                            header_size,
                        )
                    };
                    if read != u32::MAX && raw.header.dwType == RIM_TYPEMOUSE {
                        let mouse = unsafe { raw.data.mouse };
                        if (mouse.usFlags & MOUSE_MOVE_ABSOLUTE) == 0
                            && (mouse.lLastX != 0 || mouse.lLastY != 0)
                        {
                            s.push_input(InputEvent::PointerDelta {
                                dx: mouse.lLastX as f32,
                                dy: mouse.lLastY as f32,
                            });
                        }
                    }
                });
            }
            _ => {}
        }
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    struct Window(HWND);

    impl Window {
        fn open(
            config: &WindowConfig,
            title_str: &str,
            input_tx: Sender<InputEvent>,
            state_tx: Sender<HostWindowUpdate>,
            cmd_rx: Receiver<WindowCommand>,
        ) -> Result<Self> {
            unsafe {
                let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            }
            let title: Vec<_> = title_str.encode_utf16().chain([0]).collect();
            let class: Vec<_> = "FalxNativeWindow".encode_utf16().chain([0]).collect();
            let instance = unsafe { GetModuleHandleW(null()) };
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
            let _ = unsafe { RegisterClassW(&registration) };
            let windowed_style = if config.resizable {
                WS_OVERLAPPEDWINDOW
            } else {
                WS_OVERLAPPEDWINDOW & !(WS_THICKFRAME | WS_MAXIMIZEBOX)
            };
            let handle = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    title.as_ptr(),
                    windowed_style,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    config.width.clamp(1, 8192) as i32,
                    config.height.clamp(1, 8192) as i32,
                    null_mut(),
                    null_mut(),
                    instance,
                    null(),
                )
            };
            if handle.is_null() {
                return Err(win_error("creating game window"));
            }
            let dpi = unsafe { GetDpiForWindow(handle) };
            let dpi = if dpi == 0 { 96 } else { dpi };
            let dpi_scale = (dpi as f32 / 96.0).clamp(0.5, 4.0);
            let mut client = RECT {
                left: 0,
                top: 0,
                right: (config.width.clamp(1, 8192) as f32 * dpi_scale)
                    .round()
                    .max(1.0) as i32,
                bottom: (config.height.clamp(1, 8192) as f32 * dpi_scale)
                    .round()
                    .max(1.0) as i32,
            };
            unsafe {
                AdjustWindowRectExForDpi(&mut client, windowed_style, 0, 0, dpi);
                SetWindowPos(
                    handle,
                    null_mut(),
                    0,
                    0,
                    client.right - client.left,
                    client.bottom - client.top,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let rid = RAWINPUTDEVICE {
                usUsagePage: HID_USAGE_PAGE_GENERIC,
                usUsage: HID_USAGE_GENERIC_MOUSE,
                dwFlags: 0,
                hwndTarget: handle,
            };
            let _ = unsafe {
                RegisterRawInputDevices(&rid, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32)
            };

            HOST_STATE.with(|cell| {
                *cell.borrow_mut() = Some(WindowHostState {
                    hwnd: handle,
                    input_tx,
                    state_tx,
                    cmd_rx,
                    dpi,
                    min_logical_size: [config.min_width, config.min_height],
                    resizable: config.resizable,
                    mode: WindowMode::Windowed,
                    title: title_str.to_owned(),
                    saved_placement: None,
                    fullscreen_shortcuts: config.fullscreen_shortcuts,
                    focused: true,
                    minimized: false,
                    mouse_tracked: false,
                    cursor_visible: true,
                    cursor_locked: false,
                    cursor_hidden_by_host: false,
                    utf16: Utf16CharDecoder::default(),
                });
            });

            if config.mode == WindowMode::BorderlessFullscreen {
                with_host(|s| s.apply_mode(WindowMode::BorderlessFullscreen));
            }
            unsafe { ShowWindow(handle, SW_SHOW) };
            with_host(|s| {
                s.push_state(HostWindowUpdate::Dpi(s.dpi_scale()));
                s.emit_viewport_resize();
            });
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

        fn dpi_scale(&self) -> f32 {
            let dpi = unsafe { GetDpiForWindow(self.0) };
            let dpi = if dpi == 0 { 96 } else { dpi };
            (dpi as f32 / 96.0).clamp(0.5, 4.0)
        }

        fn wait_and_dispatch_messages(&self, timeout_ms: u32) -> bool {
            let mut message = MSG::default();
            if unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE) } == 0 {
                unsafe {
                    MsgWaitForMultipleObjects(0, null(), 0, timeout_ms, QS_ALLINPUT);
                }
            }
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
            unsafe {
                ClipCursor(null());
            }
            with_host(|s| s.set_os_cursor_hidden(false));
            HOST_STATE.with(|cell| *cell.borrow_mut() = None);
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
        let window_cfg = mounted.entry.window_config();
        let window_title = mounted.entry.window_title().to_owned();
        let library = mounted.library;
        let (input_tx, input_rx) = channel::<InputEvent>();
        let (host_update_tx, host_update_rx) = channel::<HostWindowUpdate>();
        let (main_cmd_tx, main_cmd_rx) = channel::<WindowCommand>();
        let (rhi_cmd_tx, rhi_cmd_rx) = channel::<PresentMode>();
        let (rhi_update_tx, rhi_update_rx) = channel::<RhiUpdate>();

        let window = Window::open(
            &window_cfg,
            &window_title,
            input_tx,
            host_update_tx,
            main_cmd_rx,
        )?;
        let initial_dpi = window.dpi_scale();
        let initial_size = window.size();
        let hwnd = NonZeroIsize::new(window.0 as isize).expect("valid Win32 window");
        let hwnd_raw = window.0 as isize;
        let size = Arc::new(AtomicU64::new(initial_size));
        let stop = Arc::new(AtomicBool::new(false));
        let (cmd_tx, cmd_rx) = channel::<StreamCommand>();
        let (gpu_ev_tx, gpu_ev_rx) = channel::<Vec<falx_runtime::residency::GpuResidencyEvent>>();
        let (asset_rx, asset_io) = spawn_asset_streamer(mounted.loader, Arc::clone(&stop), cmd_rx)?;
        let (game_tx, game_rx) = sync_channel(1);
        let (render_tx, render_rx) = sync_channel::<(
            Frame,
            Vec<(AssetUid, ResourceKind)>,
            Vec<(AssetUid, ResourceKind)>,
        )>(1);

        let entry = mounted.entry;
        let initial_present_mode = window_cfg.present_mode;
        let game_size = Arc::clone(&size);
        let game_stop = Arc::clone(&stop);
        let game = thread::Builder::new()
            .name("Game".into())
            .spawn(move || -> Result<()> {
                falx_runtime::profile_thread!("Game");
                let _timer_guard = TimerPeriodGuard::new(1);
                let mut app = Application::default();
                app.set_dpi_scale(initial_dpi);
                app.window_state_mut().dpi_scale = initial_dpi;
                let init_w = ((initial_size >> 32) as u32).max(1);
                let init_h = (initial_size as u32).max(1);
                entry.start(&mut app, init_w, init_h)?;
                let origin = Instant::now();
                let mut frame_seq = 0_u64;
                let mut max_fps = window_cfg.max_fps;
                let mut unfocused_fps = window_cfg.unfocused_fps;
                let mut focused = true;
                let mut minimized = false;
                let mut next_deadline = Instant::now();

                while !game_stop.load(Ordering::Acquire) {
                    while let Ok(events) = gpu_ev_rx.try_recv() {
                        app.apply_gpu_residency_events(events);
                    }
                    while let Ok(upd) = host_update_rx.try_recv() {
                        let ws = app.window_state_mut();
                        match upd {
                            HostWindowUpdate::Mode(m) => ws.mode = m,
                            HostWindowUpdate::Title(t) => ws.title = t,
                            HostWindowUpdate::Dpi(d) => {
                                ws.dpi_scale = d;
                                app.set_dpi_scale(d);
                            }
                            HostWindowUpdate::Focused(f) => {
                                ws.focused = f;
                                focused = f;
                            }
                            HostWindowUpdate::Minimized(m) => {
                                ws.minimized = m;
                                minimized = m;
                            }
                            HostWindowUpdate::CursorVisible(v) => ws.cursor_visible = v,
                            HostWindowUpdate::CursorLocked(l) => ws.cursor_locked = l,
                        }
                    }
                    while let Ok(upd) = rhi_update_rx.try_recv() {
                        match upd {
                            RhiUpdate::PresentState { mode, supported } => {
                                let ws = app.window_state_mut();
                                ws.present_mode = mode;
                                ws.supported_present_modes = supported;
                            }
                        }
                    }
                    for _ in 0..16 {
                        match asset_rx.try_recv() {
                            Ok(message) => {
                                if let Some((uid, kind)) = message.install(&mut app)? {
                                    if !retry_cloud_load() {
                                        return Err(Error(format!(
                                            "required cloud asset {uid} unavailable"
                                        )));
                                    }
                                    app.dispatch(falx_runtime::application::AssetCommand::Retry(uid, kind));
                                }
                            }
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => {
                                return Err(Error("asset worker disconnected".into()));
                            }
                        }
                    }
                    while let Ok(ev) = input_rx.try_recv() {
                        app.push_input_event(ev);
                    }

                    let dimensions = game_size.load(Ordering::Acquire);
                    if dimensions != 0 && !minimized {
                        app.resize((dimensions >> 32) as u32, dimensions as u32);
                        let dt = app.elapsed_seconds(origin.elapsed().as_secs_f64());
                        let frame_id = frame_seq;
                        frame_seq = frame_seq.wrapping_add(1);
                        app.set_frame_number(frame_id);
                        let data = app.game(dt)?;
                        let mut exit_requested = app
                            .play_session()
                            .is_some_and(|s| s.stop_requested());
                        let mut notify_main = false;
                        for cmd in app.take_window_commands() {
                            match cmd {
                                WindowCommand::SetPresentMode { mode } => {
                                    let _ = rhi_cmd_tx.send(mode);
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
                                    exit_requested = true;
                                }
                                other => {
                                    let _ = main_cmd_tx.send(other);
                                    notify_main = true;
                                }
                            }
                        }
                        if exit_requested {
                            let _ = main_cmd_tx.send(WindowCommand::RequestExit);
                            notify_main = true;
                        }
                        if notify_main {
                            unsafe {
                                PostMessageW(hwnd_raw as HWND, WM_APP_WINDOW_CMD, 0, 0);
                            }
                        }
                        if exit_requested {
                            break;
                        }
                        let ui_passes = app.take_ui_passes();
                        let (preuploads, evictions) = app.take_frame_gpu_ops();
                        forward_lifecycle_actions(&mut app, &cmd_tx, frame_id == 0)?;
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

                    if let Some(interval) =
                        target_frame_interval(max_fps, unfocused_fps, focused, minimized || dimensions == 0)
                    {
                        let now = Instant::now();
                        if next_deadline + interval.saturating_mul(2) < now {
                            next_deadline = now + interval;
                        } else {
                            next_deadline += interval;
                        }
                        if let Some(remaining) = next_deadline.checked_duration_since(now) {
                            let coarse = remaining.saturating_sub(Duration::from_millis(2));
                            if !coarse.is_zero() {
                                thread::sleep(coarse);
                            }
                            while Instant::now() < next_deadline {
                                thread::yield_now();
                            }
                        }
                    } else {
                        next_deadline = Instant::now();
                    }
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
                    NonZeroIsize::new(unsafe { GetModuleHandleW(null()) } as isize);
                let target = SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(rwh::RawDisplayHandle::Windows(
                        rwh::WindowsDisplayHandle::new(),
                    )),
                    raw_window_handle: rwh::RawWindowHandle::Win32(handle),
                };
                let mut device = unsafe { open_device(Some(target)) }?;
                let supported = device.supported_present_modes();
                let applied = device.set_present_mode(initial_present_mode)?;
                let _ = rhi_update_tx.send(RhiUpdate::PresentState {
                    mode: applied,
                    supported: supported.clone(),
                });
                log::info!(
                    target: "falx::rhi",
                    "Native graphics adapter: {} (present={:?}, supported={:?})",
                    device.adapter_name(),
                    applied,
                    supported
                );
                let mut pbr = PbrRenderer::default();
                pbr.set_lighting_path(lighting_path);
                log::info!(target: "falx::render", "Lighting path: {}", lighting_path.as_str());
                let mut last_size = None;
                let mut last_warm = None;
                for (frame, preuploads, evictions) in render_rx {
                    if rhi_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let mut latest_present = None;
                    while let Ok(mode) = rhi_cmd_rx.try_recv() {
                        latest_present = Some(mode);
                    }
                    if let Some(req_mode) = latest_present {
                        let actual = device.set_present_mode(req_mode)?;
                        let _ = rhi_update_tx.send(RhiUpdate::PresentState {
                            mode: actual,
                            supported: device.supported_present_modes(),
                        });
                    }
                    #[cfg(feature = "profiler")]
                    let frame_start_ns = falx_runtime::profiler::now_ns();
                    let drawn = if !frame.pbr_passes.is_empty() {
                        pbr.sync_gpu_residency(
                            &device,
                            frame.pbr_passes.first().map(|p| &p.assets),
                            frame.number,
                            &preuploads,
                            &evictions,
                        )?;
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

        while window.wait_and_dispatch_messages(50)
            && !rhi.is_finished()
            && !game.is_finished()
            && !render.is_finished()
        {
            size.store(window.size(), Ordering::Release);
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
        let lighting_path = lighting_path_override
            .or(mounted.lighting_path)
            .unwrap_or(mounted.entry.lighting_path());
        let library = mounted.library;
        let mut device = unsafe { open_device(None) }?;
        log::info!(target: "falx::rhi", "Native graphics adapter: {}", device.adapter_name());
        let mut app = Application::default();
        let is_partitioned = mounted.entry.is_partitioned();
        let (cmd_tx, cmd_rx) = channel::<StreamCommand>();
        let stop = Arc::new(AtomicBool::new(false));
        let (asset_rx, asset_io) = spawn_asset_streamer(mounted.loader, Arc::clone(&stop), cmd_rx)?;
        mounted.entry.start(&mut app, 320, 240)?;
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
        pbr.sync_gpu_residency(
            &device,
            Some(&app.assets),
            skeleton_frame.number,
            &pre,
            &evict,
        )?;
        let _ = pbr.draw(
            &mut device,
            unsafe { PbrShaders::embedded_native(&library) },
            &skeleton_frame,
        )?;
        app.apply_gpu_residency_events(pbr.drain_gpu_residency_events());
        forward_lifecycle_actions(&mut app, &cmd_tx, true)?;

        // The next material or texture can only be requested after installing
        // its owner. Await each I/O round, then let ECS evaluate the next one.
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        loop {
            loop {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                let message = asset_rx
                    .recv_timeout(remaining)
                    .map_err(|err| Error(format!("initial asset stream: {err}")))?;
                if matches!(message, StreamMessage::Settled) {
                    break;
                }
                if let Some((uid, _)) = message.install(&mut app)? {
                    return Err(Error(format!("required asset {uid} unavailable")));
                }
            }
            let f = app.frame(0.0)?;
            let (pre, evict) = app.take_frame_gpu_ops();
            pbr.sync_gpu_residency(&device, Some(&app.assets), f.number, &pre, &evict)?;
            pbr.draw(
                &mut device,
                unsafe { PbrShaders::embedded_native(&library) },
                &f,
            )?;
            app.apply_gpu_residency_events(pbr.drain_gpu_residency_events());
            if !forward_lifecycle_actions(&mut app, &cmd_tx, !pre.is_empty())? {
                break;
            }
            if std::time::Instant::now() >= deadline {
                return Err(Error("asset preparation did not settle".into()));
            }
        }

        let frame0 = app.frame(0.0)?;
        let (pre0, evict0) = app.take_frame_gpu_ops();
        pbr.sync_gpu_residency(&device, Some(&app.assets), frame0.number, &pre0, &evict0)?;
        let drawn0 = pbr.draw(
            &mut device,
            unsafe { PbrShaders::embedded_native(&library) },
            &frame0,
        )?;
        app.apply_gpu_residency_events(pbr.drain_gpu_residency_events());
        forward_lifecycle_actions(&mut app, &cmd_tx, false)?;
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
                pbr.sync_gpu_residency(&device, Some(&app.assets), f.number, &pre, &evict)?;
                let _ = pbr.draw(
                    &mut device,
                    unsafe { PbrShaders::embedded_native(&library) },
                    &f,
                )?;
                app.apply_gpu_residency_events(pbr.drain_gpu_residency_events());
                forward_lifecycle_actions(&mut app, &cmd_tx, false)?;
                thread::sleep(Duration::from_millis(8));
                while let Ok(message) = asset_rx.try_recv() {
                    if let Some((uid, _)) = message.install(&mut app)? {
                        return Err(Error(format!("required asset {uid} unavailable")));
                    }
                }
            }
        }

        let frame1 = app.frame(0.75)?;
        let (pre1, evict1) = app.take_frame_gpu_ops();
        pbr.sync_gpu_residency(&device, Some(&app.assets), frame1.number, &pre1, &evict1)?;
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

#[cfg(all(test, windows))]
mod tests {
    use super::windows_player::{
        Utf16CharDecoder, WindowedPlacement, target_frame_interval, win32_hwheel_lines,
        win32_wheel_lines,
    };
    use std::time::Duration;

    #[test]
    fn utf16_surrogate_pair_and_control_filtering() {
        let mut dec = Utf16CharDecoder::default();
        assert_eq!(dec.push('A' as u16), Some('A'));
        assert_eq!(dec.push(0x0008), None); // backspace control filtered
        assert_eq!(dec.push(0x4E2D), Some('中'));
        // Emoji U+1F600 = D83D DE00
        assert_eq!(dec.push(0xD83D), None);
        assert_eq!(dec.push(0xDE00), Some('😀'));
        // Orphan high surrogate followed by BMP char drops orphan and emits BMP char
        assert_eq!(dec.push(0xD83D), None);
        assert_eq!(dec.push('!' as u16), Some('!'));
        // Orphan low surrogate ignored
        assert_eq!(dec.push(0xDE00), None);
    }

    #[test]
    fn win32_wheel_line_normalization() {
        let up = (120_i16 as u16 as usize) << 16;
        let down = (-120_i16 as u16 as usize) << 16;
        assert!((win32_wheel_lines(up) - 3.0).abs() < 1e-5);
        assert!((win32_wheel_lines(down) + 3.0).abs() < 1e-5);
        assert!((win32_hwheel_lines(up) + 3.0).abs() < 1e-5);
        assert!((win32_hwheel_lines(down) - 3.0).abs() < 1e-5);
    }

    #[test]
    fn windowed_placement_preserves_and_restores_bounds() {
        let p = WindowedPlacement {
            left: 100,
            top: 80,
            right: 1380,
            bottom: 800,
            style: 0x00CF_0000,
            ex_style: 0,
        };
        assert_eq!(p.width(), 1280);
        assert_eq!(p.height(), 720);
    }

    #[test]
    fn deadline_frame_pacing_interval() {
        assert_eq!(target_frame_interval(0, 30, true, false), None);
        assert_eq!(
            target_frame_interval(120, 30, true, false),
            Some(Duration::from_secs_f64(1.0 / 120.0))
        );
        assert_eq!(
            target_frame_interval(0, 30, false, false),
            Some(Duration::from_secs_f64(1.0 / 30.0))
        );
        assert_eq!(target_frame_interval(0, 0, false, false), None);
        assert_eq!(
            target_frame_interval(120, 30, false, true),
            Some(Duration::from_millis(100))
        );
    }
}
