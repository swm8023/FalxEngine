#[cfg(windows)]
mod windows_player {
    #[cfg(not(feature = "pc-vulkan"))]
    use falx_runtime::rhi::gfx::TrustedDxil;
    #[cfg(feature = "pc-vulkan")]
    use falx_runtime::rhi::gfx::TrustedSpirv;
    use falx_runtime::{
        application::Application,
        fileloader::{FileLoader, SceneData, shader::ShaderLibrary},
        filesystem::{LocalFileSystem, ready},
        foundation::{Error, Result, log},
        render::{
            Frame,
            graphics::{SceneRenderer, Shaders, verify_compute, verify_textures},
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
        num::NonZeroIsize,
        path::{Path, PathBuf},
        ptr::null_mut,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
            mpsc::sync_channel,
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
    const PACKAGE_TARGET: u32 = 2;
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
        // The CLI compiles and validates these embedded stage blobs against the built-in layout.
        #[cfg(not(feature = "pc-vulkan"))]
        let code = ShaderCode::Dxil(unsafe { TrustedDxil::new(shader, vertex, fragment) });
        #[cfg(feature = "pc-vulkan")]
        let code = ShaderCode::Spirv(unsafe { TrustedSpirv::new(shader, vertex, fragment) });
        Ok(code)
    }

    fn compute_shader() -> Result<gpu::ShaderStage<'static>> {
        let compute = COMPUTE_CHECK
            .ok_or_else(|| Error("missing embedded compute verification shader".into()))?;
        // The exporter compiles this shader for the verification shader's single storage binding.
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

    // The caller retains the backing Win32 window for the device's lifetime.
    unsafe fn open_device(surface: Option<SurfaceTargetUnsafe>) -> Result<WgpuDevice> {
        #[cfg(not(feature = "pc-vulkan"))]
        let device = unsafe { WgpuDevice::dx12(surface) };
        #[cfg(feature = "pc-vulkan")]
        let device = unsafe { WgpuDevice::vulkan(surface) };
        pollster::block_on(device)
    }

    fn load_scene(path: &Path) -> Result<SceneData> {
        let path = path.canonicalize()?;
        let directory = path
            .parent()
            .ok_or_else(|| Error("missing package directory".into()))?;
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| Error("invalid package filename".into()))?;
        let mut loader = ready(FileLoader::open(
            LocalFileSystem::new(directory)?,
            name,
            PACKAGE_TARGET,
        ))?;
        Ok((*ready(loader.scene(1))?).clone())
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
            // The message loop releases the renderer before destroying its window.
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

    fn play(path: &Path, shader: ShaderCode<'static>) -> Result<()> {
        let scene = load_scene(path)?;
        let library = if scene.assets.is_some() {
            let bytes = RENDER_SHADERS.ok_or_else(|| {
                Error(format!(
                    "missing embedded {BACKEND} library for PBR project"
                ))
            })?;
            Some(ShaderLibrary::decode(bytes)?)
        } else {
            None
        };
        let window = Window::open()?;
        let hwnd = NonZeroIsize::new(window.0 as isize).expect("valid Win32 window");
        let size = Arc::new(AtomicU64::new(window.size()));
        let stop = Arc::new(AtomicBool::new(false));
        let (game_tx, game_rx) = sync_channel(1);
        let (render_tx, render_rx) = sync_channel::<Frame>(1);

        let game_size = Arc::clone(&size);
        let game_stop = Arc::clone(&stop);
        let game = thread::Builder::new()
            .name("Game".into())
            .spawn(move || -> Result<()> {
                let mut app = Application::default();
                app.load_scene(&scene, 640, 480)?;
                while !game_stop.load(Ordering::Acquire) {
                    let dimensions = game_size.load(Ordering::Acquire);
                    if dimensions != 0 {
                        app.resize((dimensions >> 32) as u32, dimensions as u32);
                        let data = app.game(1. / 60.)?;
                        if game_tx
                            .send((data, app.pipelines.clone(), app.targets.clone()))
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
                    let mut scenes = HashMap::new();
                    for (number, (data, pipelines, targets)) in game_rx.into_iter().enumerate() {
                        let frame =
                            render_frame(number as u64, &mut scenes, data, &pipelines, &targets)?;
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
                let mut handle = rwh::Win32WindowHandle::new(hwnd);
                handle.hinstance =
                    NonZeroIsize::new(unsafe { GetModuleHandleW(std::ptr::null()) } as isize);
                let target = SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(rwh::RawDisplayHandle::Windows(
                        rwh::WindowsDisplayHandle::new(),
                    )),
                    raw_window_handle: rwh::RawWindowHandle::Win32(handle),
                };
                // The UI thread waits for this worker before destroying the window.
                let mut device = unsafe { open_device(Some(target)) }?;
                log::info!(target: "falx::rhi", "Native graphics adapter: {}", device.adapter_name());
                let mut renderer = SceneRenderer::default();
                let mut pbr = PbrRenderer::default();
                let mut last_size = None;
                for frame in render_rx {
                    if rhi_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let drawn = if frame.pbr_passes.is_empty() {
                        renderer.draw(&mut device, shader, &frame)?
                    } else {
                        let library = library
                            .as_ref()
                            .ok_or_else(|| Error("missing PBR shader library".into()))?;
                        // The executable embeds only the shader library compiled by its exporter.
                        pbr.draw(
                            &mut device,
                            unsafe { PbrShaders::embedded_native(library) },
                            &frame,
                        )?
                    };
                    if drawn && let Some(target) = frame.first_target() {
                        let dimensions = (target.width, target.height);
                        if last_size != Some(dimensions) {
                            log::info!(target: "falx::render", "{BACKEND} presented {}x{}", dimensions.0, dimensions.1);
                            if !frame.pbr_passes.is_empty() {
                                log::info!(
                                    target: "falx::render",
                                    "PBR required PSOs warmed: {}",
                                    pbr.last_frame_prewarmed()
                                );
                            }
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
        for (name, result) in [
            ("RHI", rhi_result),
            ("Render", render_result),
            ("Game", game_result),
        ] {
            result.map_err(|_| Error(format!("{name} worker panicked")))??;
        }
        Ok(())
    }

    pub fn run() -> Result<()> {
        let shaders = Shaders {
            primitive: built_shader(Shader::Primitive, PRIMITIVE)?,
            texture_check: built_shader(Shader::TextureCheck, TEXTURE_CHECK)?,
        };
        let mut arguments = std::env::args_os().skip(1);
        let path = match arguments.next() {
            Some(flag) if flag == "--verify-gpu" => {
                let device = unsafe { open_device(None) }?;
                pollster::block_on(verify_textures(&device, shaders.texture_check))?;
                pollster::block_on(verify_compute(&device, compute_shader()?))?;
                println!(
                    "{} verified 2D/3D texture upload and sampling and compute readback",
                    device.adapter_name()
                );
                return Ok(());
            }
            Some(flag) if flag == "--package" => PathBuf::from(
                arguments
                    .next()
                    .ok_or_else(|| Error("missing --package path".into()))?,
            ),
            Some(flag) => {
                return Err(Error(format!(
                    "unknown player argument: {}",
                    flag.to_string_lossy()
                )));
            }
            None => std::env::current_exe()?.with_file_name("game.fpak"),
        };
        play(&path, shaders.primitive)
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
