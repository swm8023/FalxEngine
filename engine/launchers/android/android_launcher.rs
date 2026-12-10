#![cfg(target_os = "android")]

use android_activity::{AndroidApp, MainEvent, PollEvent, ndk::native_window::NativeWindow};
use falx_runtime::{
    application::Application,
    fileloader::{ANDROID_PACKAGE_TARGET, FileLoader, SceneData, shader::ShaderLibrary},
    filesystem::{MemoryFileSystem, ready},
    foundation::{Error, Result, log},
    render::{
        Frame,
        graphics::SceneRenderer,
        pbr::{PbrRenderer, PbrShaders},
        render_frame,
    },
    rhi::gfx::{Shader, ShaderCode, TrustedSpirv},
    wgpu_backend::{SurfaceTargetUnsafe, WgpuDevice, rwh},
};
use std::{
    collections::HashMap,
    io::Read,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, TrySendError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

include!(concat!(env!("OUT_DIR"), "/built_shaders.rs"));
const FRAME_TIME: Duration = Duration::from_millis(16);

fn load_scene(app: &AndroidApp) -> Result<SceneData> {
    let name = "game.fpak";
    let mut asset = app
        .asset_manager()
        .open(c"game.fpak")
        .ok_or_else(|| Error("missing APK asset game.fpak".into()))?;
    let mut bytes = Vec::new();
    asset.read_to_end(&mut bytes)?;
    let filesystem = MemoryFileSystem::from_file(name, bytes);
    let mut loader = ready(FileLoader::open(filesystem, name, ANDROID_PACKAGE_TARGET))?;
    Ok((*ready(loader.scene(1))?).clone())
}

struct Workers {
    size: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    frames: Receiver<Frame>,
    game: JoinHandle<Result<()>>,
    render: JoinHandle<Result<()>>,
}

impl Workers {
    fn start(scene: SceneData) -> Result<Self> {
        let size = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (game_tx, game_rx) = sync_channel(1);
        let (frame_tx, frames) = sync_channel(1);
        let game_size = Arc::clone(&size);
        let game_stop = Arc::clone(&stop);
        let game =
            thread::Builder::new()
                .name("Falx Game".into())
                .spawn(move || -> Result<()> {
                    let mut app = Application::default();
                    app.load_scene(&scene, 1, 1)?;
                    while !game_stop.load(Ordering::Acquire) {
                        let dimensions = game_size.load(Ordering::Acquire);
                        if dimensions != 0 {
                            app.resize((dimensions >> 32) as u32, dimensions as u32);
                            let extracted = app.game(1.0 / 60.0)?;
                            if let Err(TrySendError::Disconnected(_)) = game_tx.try_send((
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
                    let mut scenes = HashMap::new();
                    for (number, (extracted, pipelines, targets)) in game_rx.into_iter().enumerate()
                    {
                        let frame = render_frame(
                            number as u64,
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
                return Err(error.into());
            }
        };
        Ok(Self {
            size,
            stop,
            frames,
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
        game.map_err(|_| Error("Android Game worker panicked".into()))??;
        render.map_err(|_| Error("Android Render worker panicked".into()))??;
        Ok(())
    }
}

struct Surface {
    renderer: SceneRenderer,
    pbr: PbrRenderer,
    device: WgpuDevice,
    window: NativeWindow,
    presented: Option<[u32; 2]>,
}

impl Surface {
    fn new(window: NativeWindow) -> Result<Self> {
        let target = SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(rwh::RawDisplayHandle::Android(
                rwh::AndroidDisplayHandle::new(),
            )),
            raw_window_handle: rwh::RawWindowHandle::AndroidNdk(rwh::AndroidNdkWindowHandle::new(
                window.ptr().cast(),
            )),
        };
        // The NativeWindow reference is retained until after the Vulkan surface is dropped.
        let device = pollster::block_on(unsafe { WgpuDevice::vulkan(target) })?;
        log::info!(target: "falx::rhi", "Android graphics adapter: {}", device.adapter_name());
        Ok(Self {
            renderer: SceneRenderer::default(),
            pbr: PbrRenderer::default(),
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

    fn draw(
        &mut self,
        frame: Frame,
        size: [u32; 2],
        shader: ShaderCode<'_>,
        library: Option<&ShaderLibrary>,
    ) -> Result<()> {
        let matching_target = frame
            .first_target()
            .is_some_and(|target| [target.width, target.height] == size);
        if !matching_target {
            return Ok(());
        }
        let drawn = if frame.pbr_passes.is_empty() {
            self.renderer.draw(&mut self.device, shader, &frame)?
        } else {
            let library = library.ok_or_else(|| Error("missing PBR shader library".into()))?;
            // The Android exporter compiles and embeds this library in the native player.
            self.pbr.draw(
                &mut self.device,
                unsafe { PbrShaders::embedded_native(library) },
                &frame,
            )?
        };
        if drawn && self.presented != Some(size) {
            log::info!(
                target: "falx::render",
                "Android Vulkan presented {}x{} using offline SPIR-V",
                size[0], size[1]
            );
            if !frame.pbr_passes.is_empty() {
                log::info!(
                    target: "falx::render",
                    "PBR required PSOs warmed: {}",
                    self.pbr.last_frame_prewarmed()
                );
            }
            self.presented = Some(size);
        }
        Ok(())
    }
}

fn render_loop(
    app: &AndroidApp,
    workers: &Workers,
    shader: ShaderCode<'_>,
    library: Option<&ShaderLibrary>,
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
            surface = Some(Surface::new(window)?);
        }
        if let Some(surface) = &mut surface {
            let size = surface.size();
            workers.set_size(size);
            if size.contains(&0) {
                continue;
            }
            if let Ok(frame) = workers.frames.try_recv() {
                surface.draw(frame, size, shader, library)?;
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
    let (Some(vertex), Some(fragment)) = (VERTEX, FRAGMENT) else {
        return Err(Error(
            "missing offline Vulkan shaders. Build through falx-cli export".into(),
        ));
    };
    // Both stages are generated from the built-in PSO and embedded by the CLI.
    let shader =
        ShaderCode::Spirv(unsafe { TrustedSpirv::new(Shader::Primitive, vertex, fragment) });
    let scene = load_scene(app)?;
    let library = if scene.assets.is_some() {
        let bytes = RENDER_SHADERS
            .ok_or_else(|| Error("missing embedded SPIR-V library for PBR project".into()))?;
        Some(ShaderLibrary::decode(bytes)?)
    } else {
        None
    };
    let workers = Workers::start(scene)?;
    let rendered = render_loop(app, &workers, shader, library.as_ref());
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
