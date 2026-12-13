use super::Application;
use crate::fileloader::{
    cooked::{CookedAsset, SceneAsset, TextureAsset},
    mount::{MultiMountLoader, PakMount},
    shader::ShaderLibrary,
    uid::{AssetUid, ResourceKind},
};
use crate::filesystem::{FileSystem, HttpFileSystem, LocalFileSystem};
use crate::foundation::{Error, Result, WorldId, ensure, log};
use crate::render::{
    graphics::{verify_compute, verify_textures},
    pbr::{PbrRenderer, PbrShaders},
};
use crate::rhi::gfx::ShaderCode;
use crate::rhi::gpu;
use crate::wgpu_backend::WgpuDevice;
use std::{
    cell::RefCell,
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
};
use wasm_bindgen::JsValue;
use web_sys::HtmlCanvasElement;

#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = performance, js_name = now)]
    fn performance_now() -> f64;
}

pub struct LoadedBundle {
    pub entry_scene: SceneAsset,
    pub assets: Vec<(AssetUid, Arc<CookedAsset>)>,
    pub web_shaders: ShaderLibrary,
}

type LoadJob = Pin<Box<dyn Future<Output = Result<LoadedBundle>>>>;

pub struct BrowserState {
    pub app: Application,
    pub input: Vec<u8>,
    pub output: Vec<u8>,
    pub error: String,
    pub width: u32,
    pub height: u32,
    pub status: i32,
    pending: Option<LoadJob>,
    device: Option<WgpuDevice>,
    pbr: PbrRenderer,
    pbr_shaders: ShaderLibrary,
    pub frames: u32,
}

impl Default for BrowserState {
    fn default() -> Self {
        Self {
            app: Application::default(),
            input: Vec::new(),
            output: Vec::new(),
            error: String::new(),
            width: 1,
            height: 1,
            status: 0,
            pending: None,
            device: None,
            pbr: PbrRenderer::default(),
            pbr_shaders: ShaderLibrary::default(),
            frames: 0,
        }
    }
}

impl BrowserState {
    pub fn apply_bundle(&mut self, bundle: LoadedBundle) -> Result<()> {
        self.app.assets.load_cooked_batch(&bundle.assets);
        self.app
            .load_scene_asset(&bundle.entry_scene, self.width, self.height)?;
        if !bundle.web_shaders.variants.is_empty() {
            self.pbr_shaders = bundle.web_shaders;
            self.pbr = PbrRenderer::default();
        }
        Ok(())
    }

    pub fn set_shaders(&mut self, shaders: ShaderLibrary) {
        self.pbr_shaders = shaders;
        self.pbr.reset_shaders();
    }

    pub fn pso_warm(&self) -> bool {
        self.pbr.last_frame_prewarmed()
    }
}

thread_local! { static STATE: RefCell<BrowserState> = RefCell::new(BrowserState::default()); }

pub fn with<T>(f: impl FnOnce(&mut BrowserState) -> T) -> T {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

pub async fn init(
    canvas: HtmlCanvasElement,
    _shader: String,
    verification: Option<String>,
    compute_verification: Option<String>,
) -> std::result::Result<String, JsValue> {
    log::init(log::Config::default());
    let width = canvas.width().max(1);
    let height = canvas.height().max(1);
    let device = WgpuDevice::browser(canvas)
        .await
        .map_err(|e| JsValue::from_str(&e.0))?;
    let adapter = device.adapter_name().to_owned();
    log::info!(target: "falx::rhi", "WebGPU graphics adapter: {adapter}");
    if let Some(wgsl) = verification {
        verify_textures(&device, ShaderCode::Wgsl(&wgsl))
            .await
            .map_err(|e| JsValue::from_str(&e.0))?;
    }
    if let Some(source) = compute_verification {
        verify_compute(
            &device,
            gpu::ShaderStage {
                source: gpu::ShaderSource::Wgsl(&source),
                entry: "compute_main",
                constants: &[],
            },
        )
        .await
        .map_err(|e| JsValue::from_str(&e.0))?;
    }
    with(|state| {
        *state = BrowserState {
            width,
            height,
            device: Some(device),
            ..Default::default()
        };
    });
    Ok(adapter)
}

pub fn result(result: Result<()>) -> i32 {
    with(|s| match result {
        Ok(()) => 0,
        Err(e) => {
            s.error = e.0;
            -1
        }
    })
}

pub fn input() -> Vec<u8> {
    with(|s| s.input.clone())
}

pub fn output(bytes: Vec<u8>) {
    with(|s| s.output = bytes);
}

pub fn gpu_ready() -> bool {
    with(|s| s.device.is_some())
}

/// Keep the previous project live while a directory is being read. On error
/// dropping this value releases all of the partially uploaded GPU resources.
#[derive(Default)]
pub struct PreviewUpload {
    renderer: PbrRenderer,
}

impl PreviewUpload {
    pub fn texture(&mut self, uid: AssetUid, texture: &TextureAsset) -> Result<()> {
        with(|s| {
            let device = s
                .device
                .as_ref()
                .ok_or_else(|| Error("WebGPU is not initialized".into()))?;
            self.renderer.stage_texture(device, uid, texture)
        })
    }

    pub fn activate(
        self,
        world_id: WorldId,
        scene: &SceneAsset,
        assets: &[(AssetUid, Arc<CookedAsset>)],
    ) -> Result<()> {
        with(|s| {
            let mut app = Application::default();
            app.assets.load_cooked_batch(assets);
            app.load_world_in_slot(world_id, scene, s.width, s.height)?;
            app.set_active_world(world_id)?;
            s.app = app;
            s.pbr = self.renderer;
            s.pending = None;
            s.status = 2;
            s.error.clear();
            Ok(())
        })
    }
}

pub fn preview_scene(
    world_id: WorldId,
    scene: &SceneAsset,
    assets: &[(AssetUid, Arc<CookedAsset>)],
    shaders: Option<ShaderLibrary>,
) -> Result<()> {
    with(|s| {
        s.app.assets.load_cooked_batch(assets);
        s.app
            .load_world_in_slot(world_id, scene, s.width, s.height)?;
        s.app.set_active_world(world_id)?;
        if let Some(lib) = shaders {
            s.set_shaders(lib);
        }
        s.pending = None;
        s.status = 2;
        s.error.clear();
        Ok(())
    })
}

pub fn hot_swap_asset(uid: AssetUid, cooked: &CookedAsset) {
    with(|s| {
        s.app.assets.upsert_cooked(uid, cooked);
    });
}

pub fn activate_world(world_id: WorldId) -> Result<()> {
    with(|s| s.app.set_active_world(world_id))
}

pub fn post_warning() -> Option<&'static str> {
    with(|s| s.pbr.post_warning())
}

pub fn set_post_process(
    world_id: WorldId,
    settings: crate::render::PostProcessSettings,
    bypass: bool,
) -> Result<()> {
    with(|s| s.app.set_post_process(world_id, settings, bypass))
}

pub fn update_transform(
    world_id: WorldId,
    id: u32,
    transform: crate::foundation::Transform,
) -> Result<()> {
    with(|s| s.app.update_transform(world_id, id, transform))
}

async fn load_paks<F: FileSystem + Clone + 'static>(fs: F, spec: String) -> Result<LoadedBundle> {
    // Support comma-separated multi-pak list (e.g. "engine.fpak,game.fpak") or single "game.fpak".
    let pak_paths: Vec<&str> = spec
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    ensure(!pak_paths.is_empty(), "empty pak list")?;

    let mut loader = MultiMountLoader::default();
    let mut first_scene_uid = None;
    let mut shader_uid = None;
    for (idx, p) in pak_paths.iter().enumerate() {
        let mount = PakMount::open(fs.clone(), p, 1).await?;
        for (uid, meta) in mount.entries() {
            if meta.kind == ResourceKind::Scene && first_scene_uid.is_none() {
                first_scene_uid = Some(*uid);
            }
            if meta.kind == ResourceKind::ShaderLibrary {
                shader_uid = Some(*uid);
            }
        }
        loader.mount(idx as i32, Box::new(mount));
    }

    let scene_uid = first_scene_uid
        .ok_or_else(|| Error("no scene entry found in mounted .fpak files".into()))?;
    let mut loaded = loader.load_with_deps(scene_uid).await?;
    let web_shaders = if let Some(suid) = shader_uid {
        let s_items = loader.load_with_deps(suid).await?;
        s_items
            .into_iter()
            .find_map(|(_, a)| match a.as_ref() {
                CookedAsset::ShaderLibrary(lib) => Some(lib.clone()),
                _ => None,
            })
            .unwrap_or_default()
    } else {
        ShaderLibrary::default()
    };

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
        .ok_or_else(|| Error("failed to decode entry scene from pak".into()))?;
    loaded.retain(|(u, _)| *u != scene_uid);

    Ok(LoadedBundle {
        entry_scene,
        assets: loaded,
        web_shaders,
    })
}

pub fn request(mount: u32, local: u32) -> Result<()> {
    let path = String::from_utf8(input()).map_err(|_| Error("invalid load path".into()))?;
    with(|s| {
        s.pending = Some(if local != 0 {
            Box::pin(load_paks(LocalFileSystem { mount }, path))
        } else {
            Box::pin(load_paks(HttpFileSystem { mount }, path))
        });
        s.status = 1;
        s.error.clear();
    });
    Ok(())
}

pub fn tick(width: u32, height: u32) -> Result<()> {
    with(|s| {
        s.width = width.clamp(1, 8192);
        s.height = height.clamp(1, 8192);
        if let Some(job) = s.pending.as_mut()
            && let Poll::Ready(result) = job.as_mut().poll(&mut Context::from_waker(Waker::noop()))
        {
            s.pending = None;
            match result {
                Ok(bundle) => {
                    s.apply_bundle(bundle)?;
                    s.status = 2;
                    s.error.clear();
                }
                Err(error) => {
                    s.status = -1;
                    s.error = error.0;
                    return Err(Error(s.error.clone()));
                }
            }
        }
        s.app.resize(s.width, s.height);
        if s.app.worlds.is_empty() || s.pbr_shaders.variants.is_empty() {
            return Ok(());
        }
        let dt = s.app.elapsed_seconds(performance_now() * 0.001);
        let frame = s.app.frame(dt)?;
        let Some(device) = s.device.as_mut() else {
            return Ok(());
        };
        if !frame.pbr_passes.is_empty() {
            let shaders = PbrShaders::web(&s.pbr_shaders);
            if s.pbr.draw(device, shaders, &frame)? {
                s.frames = s.frames.saturating_add(1);
            }
        }
        Ok(())
    })
}

pub fn orbit(yaw: f32, pitch: f32, distance: f32) -> Result<()> {
    with(|s| {
        let Some(mut c) = s.app.camera_pose() else {
            return Ok(());
        };
        let r = distance.clamp(0.3, 300.0);
        let el = pitch.clamp(-1.45, 1.45);
        c.eye = [
            c.look_at[0] + r * el.cos() * yaw.sin(),
            c.look_at[1] + r * el.sin(),
            c.look_at[2] + r * el.cos() * yaw.cos(),
        ];
        s.app.set_camera(c)
    })
}

pub fn load_web_shaders(bytes: &[u8]) -> Result<()> {
    let lib = ShaderLibrary::decode(bytes)?;
    with(|s| {
        s.set_shaders(lib);
    });
    Ok(())
}

pub fn camera() -> Result<Vec<u8>> {
    with(|s| {
        let c = s
            .app
            .camera_pose()
            .ok_or_else(|| Error("no active camera".into()))?;
        Ok(c.eye
            .into_iter()
            .chain(c.look_at)
            .chain([c.fov_y, c.near, c.far])
            .flat_map(f32::to_le_bytes)
            .collect())
    })
}

pub fn set_rg_capture_mode(mode: u8) -> Result<()> {
    let parsed = crate::render::graph::RgCaptureMode::from_u8(mode)?;
    with(|s| {
        s.pbr.set_rg_capture_mode(parsed);
    });
    Ok(())
}

pub fn rg_snapshot() -> Vec<u8> {
    with(|s| s.pbr.last_rg_snapshot().unwrap_or(&[]).to_vec())
}

pub fn dispose() {
    with(|s| *s = BrowserState::default());
}

#[macro_export]
macro_rules! export_browser_runtime {
    () => {
        use $crate::{application::browser, platform};
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub async fn engine_init(
            canvas: web_sys::HtmlCanvasElement,
            shader: String,
            verification: Option<String>,
            compute_verification: Option<String>,
        ) -> Result<String, wasm_bindgen::JsValue> {
            browser::init(canvas, shader, verification, compute_verification).await
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_dispose() {
            browser::dispose();
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_frames() -> u32 {
            browser::with(|s| s.frames)
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_pso_warm() -> bool {
            browser::with(|s| s.pso_warm())
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_input(length: usize) -> *mut u8 {
            browser::with(|s| {
                s.input.resize(length, 0);
                s.input.as_mut_ptr()
            })
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_output_ptr() -> *const u8 {
            browser::with(|s| s.output.as_ptr())
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_output_len() -> usize {
            browser::with(|s| s.output.len())
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_error_ptr() -> *const u8 {
            browser::with(|s| s.error.as_ptr())
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_error_len() -> usize {
            browser::with(|s| s.error.len())
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_status() -> i32 {
            browser::with(|s| s.status)
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_request_load(mount: u32, local: u32) -> i32 {
            browser::result(browser::request(mount, local))
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_tick(width: u32, height: u32) -> i32 {
            browser::result(browser::tick(width, height))
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_orbit(yaw: f32, pitch: f32, zoom: f32) -> i32 {
            browser::result(browser::orbit(yaw, pitch, zoom))
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_camera() -> i32 {
            match browser::camera() {
                Ok(b) => {
                    browser::output(b);
                    0
                }
                Err(e) => browser::result(Err(e)),
            }
        }
    };
}
