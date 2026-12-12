#![cfg(target_os = "android")]

use android_activity::{AndroidApp, MainEvent, PollEvent, ndk::native_window::NativeWindow};
use falx_runtime::{
    application::Application,
    fileloader::{
        ANDROID_PACKAGE_TARGET,
        cooked::{CookedAsset, SceneAsset},
        mount::{MultiMountLoader, PakMount},
        shader::ShaderLibrary,
        uid::{AssetUid, ResourceKind},
    },
    filesystem::{MemoryFileSystem, ready},
    foundation::{Error, Result, log},
    render::{
        Frame,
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
        mpsc::{Receiver, TrySendError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

include!(concat!(env!("OUT_DIR"), "/built_shaders.rs"));
const FRAME_TIME: Duration = Duration::from_millis(16);

struct LoadedBundle {
    entry_scene: SceneAsset,
    assets: Vec<(AssetUid, Arc<CookedAsset>)>,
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

fn load_bundle(app: &AndroidApp) -> Result<LoadedBundle> {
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
    let mut loaded = ready(loader.load_with_deps(scene_uid))?;
    let entry_scene = loaded
        .iter()
        .find_map(|(u, a)| {
            if *u == scene_uid
                && let CookedAsset::Scene(sc) = a.as_ref()
            {
                return Some(sc.clone());
            }
            None
        })
        .ok_or_else(|| Error("failed to decode entry scene from APK pak".into()))?;
    loaded.retain(|(u, _)| *u != scene_uid);

    Ok(LoadedBundle {
        entry_scene,
        assets: loaded,
    })
}

struct Workers {
    size: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    frames: Receiver<Frame>,
    game: JoinHandle<Result<()>>,
    render: JoinHandle<Result<()>>,
}

impl Workers {
    fn start(bundle: LoadedBundle) -> Result<Self> {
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
                    app.assets.load_cooked_batch(&bundle.assets);
                    app.load_scene_asset(&bundle.entry_scene, 1, 1)?;
                    let origin = std::time::Instant::now();
                    while !game_stop.load(Ordering::Acquire) {
                        let dimensions = game_size.load(Ordering::Acquire);
                        if dimensions != 0 {
                            app.resize((dimensions >> 32) as u32, dimensions as u32);
                            let dt = app.elapsed_seconds(origin.elapsed().as_secs_f64());
                            let extracted = app.game(dt)?;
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
        let device = pollster::block_on(unsafe { WgpuDevice::vulkan(target) })?;
        log::info!(target: "falx::rhi", "Android graphics adapter: {}", device.adapter_name());
        Ok(Self {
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

    fn draw(&mut self, frame: Frame, size: [u32; 2], library: &ShaderLibrary) -> Result<()> {
        let matching_target = frame
            .first_target()
            .is_some_and(|target| [target.width, target.height] == size);
        if !matching_target || frame.pbr_passes.is_empty() {
            return Ok(());
        }
        let drawn = self.pbr.draw(
            &mut self.device,
            unsafe { PbrShaders::embedded_native(library) },
            &frame,
        )?;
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

fn render_loop(app: &AndroidApp, workers: &Workers, library: &ShaderLibrary) -> Result<()> {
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
    let bytes = RENDER_SHADERS.ok_or_else(|| {
        Error("missing embedded SPIR-V library. Build through falx-cli export".into())
    })?;
    let library = ShaderLibrary::decode(bytes)?;
    let bundle = load_bundle(app)?;
    let workers = Workers::start(bundle)?;
    let rendered = render_loop(app, &workers, &library);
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
