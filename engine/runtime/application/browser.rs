use super::Application;
use crate::fileloader::{FileLoader, SceneData, shader::ShaderLibrary};
use crate::filesystem::{FileSystem, HttpFileSystem, LocalFileSystem};
use crate::foundation::{Error, Result, ensure, log};
use crate::render::{
    graphics::{SceneRenderer, verify_compute, verify_textures},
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
type LoadJob = Pin<Box<dyn Future<Output = Result<SceneData>>>>;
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
    renderer: SceneRenderer,
    pbr: PbrRenderer,
    pbr_shader_bytes: Arc<[u8]>,
    pbr_shaders: ShaderLibrary,
    shader: String,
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
            renderer: SceneRenderer::default(),
            pbr: PbrRenderer::default(),
            pbr_shader_bytes: Arc::default(),
            pbr_shaders: ShaderLibrary::default(),
            shader: String::new(),
            frames: 0,
        }
    }
}

impl BrowserState {
    fn load_scene(&mut self, scene: &SceneData) -> Result<()> {
        let bytes = scene
            .assets
            .as_ref()
            .map(|assets| assets.web_shaders.clone())
            .unwrap_or_default();
        if scene.assets.is_some() && bytes.is_empty() {
            return Err(Error("missing Web shader library in PBR project".into()));
        }
        if self.pbr_shader_bytes != bytes {
            let shaders = if bytes.is_empty() {
                ShaderLibrary::default()
            } else {
                ShaderLibrary::decode(&bytes)?
            };
            self.app.load_scene(scene, self.width, self.height)?;
            self.pbr_shader_bytes = bytes;
            self.pbr_shaders = shaders;
            self.pbr = PbrRenderer::default();
        } else {
            self.app.load_scene(scene, self.width, self.height)?;
        }
        Ok(())
    }

    pub fn pso_warm(&self) -> bool {
        self.pbr.last_frame_prewarmed()
    }
}
thread_local! { static STATE:RefCell<BrowserState>=RefCell::new(BrowserState::default()); }
pub fn with<T>(f: impl FnOnce(&mut BrowserState) -> T) -> T {
    STATE.with(|s| f(&mut s.borrow_mut()))
}
pub async fn init(
    canvas: HtmlCanvasElement,
    shader: String,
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
            shader,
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
pub fn preview(scene: &SceneData) -> Result<()> {
    with(|s| {
        s.load_scene(scene)?;
        s.pending = None;
        s.status = 2;
        s.error.clear();
        Ok(())
    })
}
async fn load<F: FileSystem>(fs: F, path: String) -> Result<SceneData> {
    let mut loader = FileLoader::open(fs, &path, 1).await?;
    Ok((*loader.scene(1).await?).clone())
}
pub fn request(mount: u32, local: u32) -> Result<()> {
    let path = String::from_utf8(input()).map_err(|_| Error("invalid load path".into()))?;
    with(|s| {
        s.pending = Some(if local != 0 {
            Box::pin(load(LocalFileSystem { mount }, path))
        } else {
            Box::pin(load(HttpFileSystem { mount }, path))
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
        if let Some(job) = &mut s.pending {
            match job.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
                Poll::Pending => {}
                Poll::Ready(loaded) => {
                    s.pending = None;
                    match loaded {
                        Ok(scene) => {
                            if let Err(error) = s.load_scene(&scene) {
                                s.status = -1;
                                return Err(error);
                            }
                            s.status = 2;
                        }
                        Err(error) => {
                            s.status = -1;
                            return Err(error);
                        }
                    }
                }
            }
        }
        if s.status == 2 {
            s.app.resize(s.width, s.height);
            let frame = s.app.frame(1. / 60.)?;
            let device = s
                .device
                .as_mut()
                .ok_or_else(|| Error("missing WebGPU device".into()))?;
            let drawn = if frame.pbr_passes.is_empty() {
                s.renderer.draw(device, ShaderCode::Wgsl(&s.shader), &frame)
            } else {
                s.pbr.draw(device, PbrShaders::web(&s.pbr_shaders), &frame)
            };
            match drawn {
                Ok(true) => s.frames = s.frames.wrapping_add(1),
                Ok(false) => {}
                Err(error) => {
                    s.status = -1;
                    return Err(error);
                }
            }
        }
        Ok(())
    })
}
pub fn orbit(yaw: f32, pitch: f32, distance: f32) -> Result<()> {
    ensure(
        yaw.is_finite() && pitch.is_finite() && distance.is_finite(),
        "invalid camera input",
    )?;
    with(|s| {
        if let Some(mut pose) = s.app.camera_pose() {
            let pitch = pitch.clamp(-1.4, 1.4);
            let d = distance.clamp(0.2, 500.);
            pose.eye = [
                pose.look_at[0] + d * pitch.cos() * yaw.sin(),
                pose.look_at[1] + d * pitch.sin(),
                pose.look_at[2] + d * pitch.cos() * yaw.cos(),
            ];
            s.app.set_camera(pose)?;
        }
        Ok(())
    })
}
pub fn camera() -> Result<()> {
    with(|s| {
        let pose = s
            .app
            .camera_pose()
            .ok_or_else(|| Error("camera missing".into()))?;
        s.output = pose
            .eye
            .into_iter()
            .chain(pose.look_at)
            .flat_map(f32::to_le_bytes)
            .collect();
        Ok(())
    })
}
#[macro_export]
macro_rules! export_browser_runtime {
    () => {
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub async fn engine_init(
            canvas: web_sys::HtmlCanvasElement,
            shader: String,
            verification: Option<String>,
            compute_verification: Option<String>,
        ) -> std::result::Result<String, wasm_bindgen::JsValue> {
            $crate::application::browser::init(canvas, shader, verification, compute_verification)
                .await
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_dispose() {
            $crate::application::browser::with(|s| *s = Default::default());
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_frames() -> u32 {
            $crate::application::browser::with(|s| s.frames)
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_pso_warm() -> bool {
            $crate::application::browser::with(|s| s.pso_warm())
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_input(length: u32) -> *mut u8 {
            if length > 16 * 1024 * 1024 {
                return std::ptr::null_mut();
            }
            $crate::application::browser::with(|s| {
                s.input.resize(length as usize, 0);
                s.input.as_mut_ptr()
            })
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_output_ptr() -> *const u8 {
            $crate::application::browser::with(|s| s.output.as_ptr())
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_output_len() -> u32 {
            $crate::application::browser::with(|s| s.output.len() as u32)
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_error_ptr() -> *const u8 {
            $crate::application::browser::with(|s| s.error.as_ptr())
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_error_len() -> u32 {
            $crate::application::browser::with(|s| s.error.len() as u32)
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_status() -> i32 {
            $crate::application::browser::with(|s| s.status)
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_request_load(mount: u32, local: u32) -> i32 {
            $crate::application::browser::result($crate::application::browser::request(
                mount, local,
            ))
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_tick(width: u32, height: u32) -> i32 {
            $crate::application::browser::result($crate::application::browser::tick(width, height))
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_orbit(yaw: f32, pitch: f32, distance: f32) -> i32 {
            $crate::application::browser::result($crate::application::browser::orbit(
                yaw, pitch, distance,
            ))
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_camera() -> i32 {
            $crate::application::browser::result($crate::application::browser::camera())
        }
    };
}
