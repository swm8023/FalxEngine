use super::Application;
#[cfg(target_arch = "wasm32")]
use crate::{fileloader::{mount::{CacheDirectoryMount, CookedAssetSource}, streamer::{AsyncAssetStreamer, LoadAllAsyncPolicy}}, render::graphics::{verify_compute, verify_textures}, foundation::log};
#[cfg(target_arch = "wasm32")]
use std::task::{Context, Poll, Waker};
#[cfg(any(target_arch = "wasm32", test))]
use crate::fileloader::cooked::BootManifest;
use crate::fileloader::{
    cooked::{CookedAsset, SceneAsset, TEXTURE_MAGIC, TextureAssetRef},
    shader_v2::ShaderLibraryV2,
    uid::{AssetUid, ResourceKind},
};
#[cfg(target_arch = "wasm32")]
use crate::filesystem::HttpFileSystem;
use crate::foundation::{Error, Result, WorldId};
#[cfg(target_arch = "wasm32")]
use crate::gameplay::PlayConfig;
use crate::gameplay::PlayStatus;
use crate::input::{InputEvent, InputState};
use crate::render::{
    SunCascades,
    features::{PipelineCache, ShaderIndex},
    pbr::{PbrRenderer, PbrShaders},
};
use crate::rhi::gpu;
use crate::wgpu_backend::WgpuDevice;
use std::{cell::RefCell, sync::Arc};
#[cfg(target_arch = "wasm32")]
use std::{future::Future, pin::Pin};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::JsValue;
#[cfg(target_arch = "wasm32")]
use web_sys::HtmlCanvasElement;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = performance, js_name = now)]
    fn performance_now() -> f64;
}

#[cfg(target_arch = "wasm32")]
type AssetFetchJob = Pin<Box<dyn Future<Output = Result<CookedAsset>>>>;

#[cfg(target_arch = "wasm32")]
struct StreamSession {
    source: Arc<CacheDirectoryMount<HttpFileSystem>>,
    streamer: AsyncAssetStreamer<LoadAllAsyncPolicy>,
    entry_scene_uid: AssetUid,
    entry_manifest_uid: Option<AssetUid>,
    pending_manifest: Option<crate::fileloader::cooked::WorldManifest>,
    play_config: PlayConfig,
    lighting_path: Option<crate::render::LightingPath>,
    cloud_post_process: Option<crate::render::RenderQualitySettings>,
    required: std::collections::HashSet<AssetUid>,
    entry_scene_loaded: bool,
    inflight: Vec<(u64, u64, AssetUid, AssetFetchJob)>,
}

pub struct BrowserState {
    pub app: Application,
    pub input: Vec<u8>,
    pub input_len: usize,
    pub output: Vec<u8>,
    pub error: String,
    pub width: u32,
    pub height: u32,
    pub status: i32,
    #[cfg(target_arch = "wasm32")]
    stream: Option<StreamSession>,
    device: Option<WgpuDevice>,
    pbr: PbrRenderer,
    pbr_shaders: ShaderLibraryV2,
    replacement: Option<Box<(ShaderLibraryV2, ShaderIndex, PipelineCache)>>,
    pub frames: u32,
    #[cfg(feature = "profiler")]
    last_scene_tick_ms: Option<f64>,
}

impl Default for BrowserState {
    fn default() -> Self {
        let mut pbr = PbrRenderer::default();
        pbr.set_release_cpu_textures_after_upload(true);
        Self {
            app: Application::default(),
            input: Vec::new(),
            input_len: 0,
            output: Vec::new(),
            error: String::new(),
            width: 1,
            height: 1,
            status: 0,
            #[cfg(target_arch = "wasm32")]
            stream: None,
            device: None,
            pbr,
            pbr_shaders: ShaderLibraryV2::default(),
            replacement: None,
            frames: 0,
            #[cfg(feature = "profiler")]
            last_scene_tick_ms: None,
        }
    }
}

#[cfg(all(windows, feature = "native-editor"))]
fn performance_now() -> f64 {
    use std::time::Instant;
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
}

fn render_shaders(library: &ShaderLibraryV2) -> PbrShaders<'_> {
    #[cfg(target_arch = "wasm32")]
    { PbrShaders::web(library) }
    #[cfg(all(windows, feature = "native-editor"))]
    // Native libraries are installed only by install_native_library after
    // authenticity, layout version and target checks by the Windows host.
    unsafe { PbrShaders::embedded_native(library) }
}

#[cfg(all(windows, feature = "native-editor"))]
pub fn attach_device(device: WgpuDevice) {
    with(|s| {
        if s.device.is_some() {
            s.app.dispatch(super::AssetCommand::ResetGpu);
        }
        s.device = Some(device);
    });
}

/// # Safety
/// The caller must authenticate the Falx builder and verify the native target
/// and the runtime layout contract before installing compiled shader artifacts.
#[cfg(all(windows, feature = "native-editor"))]
pub unsafe fn install_native_library(library: ShaderLibraryV2) {
    with(|s| s.set_shaders(library));
}

/// Incrementally merges one or more updated shaders into the live `ShaderLibraryV2`
/// without rebuilding untouched shaders.
/// # Safety
/// Caller must verify builder Ed25519 signature and target bytecode first.
#[cfg(all(windows, feature = "native-editor"))]
pub unsafe fn patch_native_library(patch: ShaderLibraryV2) -> Result<()> {
    with(|s| s.patch_shaders(patch))
}

impl BrowserState {
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn player_renderer(boot: &BootManifest) -> Result<PbrRenderer> {
        let mut renderer =
            PbrRenderer::for_player(boot.lighting_path.unwrap_or_default(), boot.sun_cascades)?;
        renderer.set_release_cpu_textures_after_upload(true);
        Ok(renderer)
    }

    #[cfg(test)]
    pub(crate) fn renderer_for_test(&mut self) -> &mut PbrRenderer {
        &mut self.pbr
    }

    /// Apply a project request directly on the host's existing state borrow.
    pub fn set_sun_cascades(&mut self, sun: SunCascades) -> Result<()> {
        self.pbr
            .set_sun_cascades(sun.count, sun.distance, sun.overlap)
    }

    /// Last successful draw of the current scene's main camera for this
    /// request. Some(0) means that camera had no directional shadows.
    pub fn main_sun_cascades(&self) -> Option<u8> {
        self.pbr.submitted_main_sun(self.app.main_scene_view_key()?)
    }

    fn set_shaders(&mut self, shaders: ShaderLibraryV2) {
        if self.frames == 0 {
            self.pbr_shaders = shaders;
            self.pbr.reset_shaders();
        } else {
            let index = ShaderIndex::build(&shaders);
            self.replacement = Some(Box::new((shaders, index, PipelineCache::new())));
        }
    }

    fn patch_shaders(&mut self, patch: ShaderLibraryV2) -> Result<()> {
        let mut next = if let Some(ref rep) = self.replacement {
            rep.0.clone()
        } else {
            self.pbr_shaders.clone()
        };
        let mut ui_by_uid: std::collections::HashMap<AssetUid, crate::fileloader::shader_v2::ShaderUiSchema> =
            patch
                .ui_schemas
                .unwrap_or_default()
                .into_iter()
                .map(|u| (u.shader_uid, u))
                .collect();
        for entry in patch.shaders {
            let ui = ui_by_uid.remove(&entry.uid);
            next.upsert_shader(entry, &patch.blobs, ui)?;
        }
        self.set_shaders(next);
        Ok(())
    }

    /// Check the program before replacing the working static preview world.
    pub fn warm_skinning(&mut self) -> Result<()> {
        let device = self.device.as_ref().ok_or_else(|| Error("WebGPU unavailable".into()))?;
        self.pbr.warm_skinning(device, render_shaders(&self.pbr_shaders))
    }

    pub fn pso_warm(&self) -> bool {
        self.pbr.last_frame_prewarmed()
    }

    #[cfg(target_arch = "wasm32")]
    pub fn pending_assets(&self) -> u32 {
        match &self.stream {
            Some(stream) => stream.streamer.progress().pending() as u32,
            None => 0,
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn assets_settled(&self) -> bool {
        match &self.stream {
            Some(stream) => stream.entry_scene_loaded && stream.streamer.progress().is_settled(),
            None => true,
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn spawn_stream_jobs(stream: &mut StreamSession) {
        for (generation, ticket, uid) in stream.streamer.next_batch_with_tickets() {
            let source = Arc::clone(&stream.source);
            let job: AssetFetchJob = Box::pin(async move { source.load_cooked(uid).await });
            stream.inflight.push((generation, ticket, uid, job));
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn pump_stream(&mut self) -> Result<()> {
        let Some(mut stream) = self.stream.take() else {
            return Ok(());
        };
        let gpu_events = self.pbr.drain_gpu_residency_events();
        if !gpu_events.is_empty() {
            for ev in &gpu_events {
                if let crate::residency::GpuResidencyEvent::Ready { uid, .. } = ev {
                    stream.streamer.mark_gpu_ready(*uid);
                }
            }
            self.app.apply_gpu_residency_events(gpu_events);
        }
        for action in self.app.drain_lifecycle_actions() {
            match action {
                crate::residency::LifecycleAction::RequestLoad {
                    ticket: _,
                    uid,
                    kind,
                    required,
                    priority,
                } => {
                    stream
                        .streamer
                        .enqueue_demand(uid, kind, priority, required);
                }
                crate::residency::LifecycleAction::CancelLoad { uid, .. } => {
                    stream.required.remove(&uid);
                    let _ = stream.streamer.cancel(uid);
                }
                crate::residency::LifecycleAction::EvictAsset { uid, .. } => {
                    stream.streamer.forget(uid)
                }
            }
        }
        Self::spawn_stream_jobs(&mut stream);

        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut still_running = Vec::with_capacity(stream.inflight.len());
        let mut completed = Vec::new();
        for (generation, ticket, uid, mut job) in stream.inflight.drain(..) {
            if stream.streamer.generation() != generation || stream.streamer.active_ticket(uid) != Some(ticket) {
                // Dropping the cancelled future invokes `fs_close` -> `AbortController.abort()`.
                continue;
            }
            match job.as_mut().poll(&mut cx) {
                Poll::Ready(res) => completed.push((generation, ticket, uid, res)),
                Poll::Pending => still_running.push((generation, ticket, uid, job)),
            }
        }
        stream.inflight = still_running;

        for (generation, ticket, uid, res) in completed {
            if stream.streamer.generation() != generation || stream.streamer.active_ticket(uid) != Some(ticket) {
                continue;
            }
            match res {
                Ok(mut cooked) => {
                    if let CookedAsset::Scene(scene) = &mut cooked {
                        if let Some(settings) = stream.cloud_post_process {
                            scene.post_process = settings;
                            scene.lighting_path = stream.lighting_path.unwrap_or_default();
                        }
                    } else if let Some(wm) = cooked.manifest_mut() {
                        if let Some(settings) = stream.cloud_post_process {
                            wm.post_process = settings;
                            wm.lighting_path = stream.lighting_path.unwrap_or_default();
                        }
                    }
                    if !stream.entry_scene_loaded
                        && stream.entry_manifest_uid == Some(uid)
                    {
                        let Some(wm) = cooked.manifest().cloned() else {
                            self.status = -1;
                            self.error = format!("entry manifest {uid} is not a WorldManifest");
                            return Err(Error(self.error.clone()));
                        };
                        let persistent_uid = wm.persistent_cell;
                        stream.required.insert(persistent_uid);
                        stream
                            .streamer
                            .enqueue_required(persistent_uid, Some(ResourceKind::Cell));
                        self.app.install_streamed_asset(uid, cooked);
                        stream.pending_manifest = Some(wm);
                        stream.streamer.finish_read(generation, ticket, uid);
                    } else if !stream.entry_scene_loaded
                        && stream
                            .pending_manifest
                            .as_ref()
                            .is_some_and(|m| m.persistent_cell == uid)
                    {
                        if cooked.kind() != ResourceKind::Cell {
                            self.status = -1;
                            self.error = format!("persistent cell {uid} is not a CellAsset");
                            return Err(Error(self.error.clone()));
                        };
                        let wm = stream.pending_manifest.take().unwrap();
                        let lp = wm.lighting_path;
                        self.app.install_streamed_asset(uid, cooked);
                        self.app.mount_cached_map(stream.entry_manifest_uid.unwrap(), Some(stream.play_config.clone()), self.width, self.height)?;
                        if stream.lighting_path.is_none() {
                            self.pbr.set_lighting_path(lp);
                        }
                        stream.entry_scene_loaded = true;
                        self.status = 2;
                        self.error.clear();
                        stream.streamer.finish_read(generation, ticket, uid);
                    } else if !stream.entry_scene_loaded && uid == stream.entry_scene_uid {
                        let CookedAsset::Scene(scene) = cooked else {
                            self.status = -1;
                            self.error = format!("entry asset {uid} is not a scene");
                            return Err(Error(self.error.clone()));
                        };
                        self.app.install_streamed_asset(uid, CookedAsset::Scene(scene.clone()));
                        self.app.start_play_session(
                            stream.play_config.clone(),
                            Some(uid),
                            &scene,
                            self.width,
                            self.height,
                        )?;
                        if stream.lighting_path.is_none() {
                            self.pbr.set_lighting_path(scene.lighting_path);
                        }
                        stream.entry_scene_loaded = true;
                        self.status = 2;
                        self.error.clear();
                        stream.streamer.finish_read(generation, ticket, uid);
                    } else {
                        if !stream.streamer.finish_read(generation, ticket, uid) {
                            continue;
                        }
                        self.app.install_streamed_asset(uid, cooked);
                    }
                }
                Err(err) => {
                    let required = stream.required.contains(&uid);
                    if !stream.streamer.fail_ticket(generation, ticket, uid, err.0.clone()) { continue; }
                    self.app.dispatch(super::AssetCommand::Failed(uid, err.0.clone()));
                    if required
                        || (!stream.entry_scene_loaded
                            && (uid == stream.entry_scene_uid
                                || stream.entry_manifest_uid == Some(uid)))
                    {
                        self.status = -1;
                        self.error = err.0;
                        return Err(Error(self.error.clone()));
                    }
                    log::warn!(target: "falx::stream", "async asset {uid} failed: {}", err.0);
                }
            }
        }

        Self::spawn_stream_jobs(&mut stream);
        self.stream = Some(stream);
        Ok(())
    }
}

thread_local! { static STATE: RefCell<BrowserState> = RefCell::new(BrowserState::default()); }

pub fn with<T>(f: impl FnOnce(&mut BrowserState) -> T) -> T {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

#[cfg(target_arch = "wasm32")]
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
    #[cfg(feature = "profiler")]
    {
        let _ = crate::profiler::set_current_thread_name("Main");
        crate::profiler::configure_target(
            crate::profiler::PlatformKind::WebPlayer,
            "WebPlayer",
            &adapter,
        );
    }
    if let Some(wgsl) = verification {
        use gpu::Device as _;
        let vs_module = device
            .create_shader_module(&gpu::ShaderModuleDesc {
                label: "Falx texture check vertex",
                source: gpu::ShaderSource::Wgsl(&wgsl),
                entry: "vertex_main",
                workgroup_size: [0; 3],
            })
            .map_err(|e| JsValue::from_str(&e.0))?;
        let fs_module = device
            .create_shader_module(&gpu::ShaderModuleDesc {
                label: "Falx texture check fragment",
                source: gpu::ShaderSource::Wgsl(&wgsl),
                entry: "fragment_main",
                workgroup_size: [0; 3],
            })
            .map_err(|e| JsValue::from_str(&e.0))?;
        verify_textures(
            &device,
            gpu::ShaderStage {
                module: &vs_module,
                entry: "vertex_main",
                constants: &[],
            },
            gpu::ShaderStage {
                module: &fs_module,
                entry: "fragment_main",
                constants: &[],
            },
        )
        .await
        .map_err(|e| JsValue::from_str(&e.0))?;
    }
    if let Some(source) = compute_verification {
        use gpu::Device as _;
        let module = device
            .create_shader_module(&gpu::ShaderModuleDesc {
                label: "Falx compute check",
                source: gpu::ShaderSource::Wgsl(&source),
                entry: "compute_main",
                workgroup_size: [1, 1, 1],
            })
            .map_err(|e| JsValue::from_str(&e.0))?;
        verify_compute(
            &device,
            gpu::ShaderStage {
                module: &module,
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

const REUSABLE_INPUT_CAP_LIMIT: usize = 8 * 1024 * 1024;

pub fn input() -> Vec<u8> {
    with(|s| s.input[..s.input_len].to_vec())
}

/// Takes ownership of the current input buffer without cloning large binary payloads.
pub fn take_input() -> Vec<u8> {
    with(|s| {
        let len = s.input_len;
        s.input_len = 0;
        let mut buf = std::mem::take(&mut s.input);
        buf.truncate(len);
        buf
    })
}

/// The GPU owner borrows the input for the upload. Only a successful result
/// crosses the command boundary, with no borrowed pixels in the mailbox.
struct PublishTextureUpload {
    uid: AssetUid,
    width: u32,
    height: u32,
    version: u64,
}

impl super::WorldCommand for PublishTextureUpload {
    type Reply = Result<()>;

    fn apply(self, app: &mut Application) -> Self::Reply {
        let version =
            app.assets
                .publish_texture_upload(self.uid, self.width, self.height, self.version)?;
        app.lifecycle
            .on_cpu_ready(self.uid, ResourceKind::Texture, version, 0);
        Ok(())
    }
}

/// Fast zero-copy path for streaming `FLXTEX01` payloads: borrows the input slice, validates &
/// uploads mip levels straight to WebGPU, bumps the AssetStore texture version without holding
/// CPU pixels, and releases oversized (> 8 MiB) scratch input buffers immediately.
/// Returns `Ok(true)` if handled directly on GPU, or `Ok(false)` to fall back to generic decoding.
pub fn try_upload_input_texture_zero_copy(uid: AssetUid) -> Result<bool> {
    with(|s| {
        let Some(device) = s.device.as_ref() else {
            return Ok(false);
        };
        let slice = &s.input[..s.input_len];
        if slice.len() < 8 || &slice[..8] != TEXTURE_MAGIC {
            return Ok(false);
        }
        let tex_ref = TextureAssetRef::decode(slice)?;
        let upload = PublishTextureUpload {
            uid,
            width: tex_ref.width,
            height: tex_ref.height,
            version: s.app.assets.next_texture_version(uid),
        };
        let result = s
            .pbr
            .upload_texture_ref(device, uid, upload.version, &tex_ref);
        s.input_len = 0;
        if s.input.capacity() > REUSABLE_INPUT_CAP_LIMIT {
            s.input = Vec::new();
        }
        result?;
        s.app.dispatch(upload)?;
        Ok(true)
    })
}

pub fn output(bytes: Vec<u8>) {
    with(|s| s.output = bytes);
}

/// One explicit player query. Only the lifecycle manager's asset accounting
/// is included, excluding process memory and render-target/driver allocations.
/// Bytes and frame counts are decimal u64 strings. Counts of entries, leases
/// and evictions are wasm32 usize values, exactly representable by JS numbers.
#[cfg(any(target_arch = "wasm32", test))]
fn asset_residency_snapshot(s: &BrowserState, settled: bool) -> serde_json::Value {
    use serde_json::json;
    match s.status {
        0 => return json!({"status": "not_started"}),
        1 => return json!({"status": "loading"}),
        2 => {}
        _ => return json!({"status": "failed"}),
    }
    let Some(session) = s.app.play_session() else {
        return json!({"status": "no_scene"});
    };
    if matches!(session.status, PlayStatus::Faulted(_)) {
        return json!({"status": "failed"});
    }
    if session.pending_scene_switch().is_some() {
        return json!({"status": "loading"});
    }
    let world = session.config.world_id;
    let Some(scene) = session.active_scene_uid.filter(|uid| {
        !uid.is_nil()
            && !session.stop_requested()
            && s.app.active_world == Some(world)
            && s.app.worlds.contains_key(&world)
    }) else {
        return json!({"status": "no_scene"});
    };
    let lifecycle = &s.app.lifecycle;
    if !settled || lifecycle.current_frame() == 0 {
        return json!({"status": "loading"});
    }
    let budget = lifecycle.budget;
    let stats = lifecycle.stats();
    json!({
        "status": "ready",
        "active_scene": scene.to_canonical(),
        "lifecycle_frame": lifecycle.current_frame().to_string(),
        "budget": {
            "soft_vram_bytes": budget.soft_vram_bytes.to_string(),
            "hard_vram_bytes": budget.hard_vram_bytes.to_string(),
            "soft_cpu_bytes": budget.soft_cpu_bytes.to_string(),
            "hard_cpu_bytes": budget.hard_cpu_bytes.to_string(),
            "grace_ttl_frames": budget.grace_ttl_frames.to_string(),
            "max_evictions_per_frame": budget.max_evictions_per_frame,
        },
        "stats": {
            "cpu_bytes": stats.cpu_bytes.to_string(),
            "vram_bytes": stats.vram_bytes.to_string(),
            "total_entries": stats.total_entries,
            "active_leases": stats.active_leases,
            "grace_count": stats.grace_count,
            "failed_count": stats.failed_count,
            "required_failed_count": stats.required_failed_count,
        },
    })
}

/// Replace the output even on unavailable states. Never borrow STATE recursively.
#[cfg(any(target_arch = "wasm32", test))]
pub fn write_asset_residency() {
    let snapshot = with(|s| {
        #[cfg(target_arch = "wasm32")]
        let settled = s.stream.is_some() && s.assets_settled();
        #[cfg(not(target_arch = "wasm32"))]
        let settled = true;
        asset_residency_snapshot(s, settled)
    });
    output(snapshot.to_string().into_bytes());
}

#[cfg(all(windows, feature = "native-editor"))]
pub fn scene_capture_device() -> Option<*mut std::ffi::c_void> {
    with(|s| {
        if s.app.active_world != Some(WorldId(1)) || s.frames == 0 {
            return None;
        }
        s.device.as_ref()?.capture_device()
    })
}

pub fn gpu_ready() -> bool {
    with(|s| s.device.is_some())
}

/// Resets the active runtime `Application` and GPU cache cleanly for a newly opened project,
/// activating `scene` immediately while remaining assets stream in asynchronously via `hot_swap_asset`.
pub fn reset_and_preview_scene(
    world_id: WorldId,
    scene: &SceneAsset,
    assets: &[(AssetUid, Arc<CookedAsset>)],
) -> Result<()> {
    with(|s| {
        let mut app = Application::default();
        if !assets.is_empty() { app.dispatch(super::AssetCommand::Preload(assets.to_vec())); }
        app.load_world_in_slot(world_id, scene, s.width, s.height)?;
        app.set_active_world(world_id)?;
        s.app = app;
        s.pbr = PbrRenderer::default();
        s.pbr.set_release_cpu_textures_after_upload(true);
        #[cfg(target_arch = "wasm32")]
        { s.stream = None; }
        s.status = 2;
        s.error.clear();
        #[cfg(feature = "profiler")]
        {
            s.last_scene_tick_ms = None;
            crate::profiler::hud_reset();
        }
        Ok(())
    })
}

pub fn preview_scene(
    world_id: WorldId,
    scene: &SceneAsset,
    assets: &[(AssetUid, Arc<CookedAsset>)],
) -> Result<()> {
    with(|s| {
        if !assets.is_empty() { s.app.dispatch(super::AssetCommand::Preload(assets.to_vec())); }
        s.app
            .load_world_in_slot(world_id, scene, s.width, s.height)?;
        s.app.set_active_world(world_id)?;
        #[cfg(target_arch = "wasm32")]
        { s.stream = None; }
        s.status = 2;
        s.error.clear();
        #[cfg(feature = "profiler")]
        {
            s.last_scene_tick_ms = None;
            crate::profiler::hud_reset();
        }
        Ok(())
    })
}

pub fn hot_swap_asset(uid: AssetUid, cooked: &CookedAsset) {
    with(|s| {
        s.app.install_streamed_asset(uid,cooked.clone());
    });
}

pub fn hot_swap_asset_owned(uid: AssetUid, cooked: CookedAsset) {
    with(|s| {
        s.app.install_streamed_asset(uid, cooked);
    });
}

pub fn activate_world(world_id: WorldId) -> Result<()> {
    with(|s| s.app.set_active_world(world_id))
}

pub fn post_warning() -> Option<&'static str> {
    with(|s| s.pbr.post_warning())
}

pub fn set_lighting_path(path: crate::render::LightingPath) {
    with(|s| s.pbr.set_lighting_path(path));
}

pub fn set_debug_view_mode(mode: crate::render::DebugViewMode) {
    with(|s| s.pbr.set_debug_view_mode(mode));
}

pub fn debug_view_mode() -> crate::render::DebugViewMode {
    with(|s| s.pbr.debug_view_mode())
}

/// Serializes reflection + `ShaderUiSchema` + variant capabilities of the currently loaded
/// `ShaderLibraryV2` for the reflection-driven Editor Auto-UI and Shader Inspector.
pub fn shader_schemas_json() -> Vec<u8> {
    with(|s| {
        let lib = s
            .replacement
            .as_ref()
            .map(|r| &r.0)
            .unwrap_or(&s.pbr_shaders);
        let ui_map: std::collections::HashMap<AssetUid, &crate::fileloader::shader_v2::ShaderUiSchema> =
            lib.ui_schemas
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(|u| (u.shader_uid, u))
                .collect();
        let entries: Vec<serde_json::Value> = lib
            .shaders
            .iter()
            .map(|entry| {
                let variants: Vec<serde_json::Value> = entry
                    .variants
                    .iter()
                    .map(|v| {
                        serde_json::json!({
                            "pass": v.pass,
                            "role": v.role,
                            "variant_key_hash": format!("{:016x}", v.variant_key_hash),
                            "values": v.values,
                            "capabilities": v.capabilities,
                            "default_render_state": v.default_render_state,
                        })
                    })
                    .collect();
                serde_json::json!({
                    "uid": entry.uid,
                    "path": entry.path,
                    "name": entry.name,
                    "domain": entry.domain,
                    "hidden": entry.hidden,
                    "category": entry.category,
                    "post_stage": entry.post_stage,
                    "post_order": entry.post_order,
                    "shading_model": entry.shading_model,
                    "lock_static_switches": entry.lock_static_switches,
                    "default_render_state": entry.default_render_state,
                    "layout": entry.layout,
                    "inferred_pass_keywords": entry.inferred_pass_keywords,
                    "default_keywords": entry.default_keywords,
                    "extra_passes": entry.extra_passes,
                    "ui_schema": ui_map.get(&entry.uid).copied(),
                    "variants": variants,
                })
            })
            .collect();
        serde_json::to_vec(&serde_json::json!({
            "blob_count": lib.blobs.len(),
            "shaders": entries,
        }))
        .unwrap_or_else(|_| b"{\"blob_count\":0,\"shaders\":[]}".to_vec())
    })
}

pub fn set_post_process(
    world_id: WorldId,
    settings: crate::render::RenderQualitySettings,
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

/// Starts unified UID-addressed async asset streaming over `/.falx/cache/<platform>/<uid>.fcook`
/// driven by `boot.json` in `input()`.
#[cfg(target_arch = "wasm32")]
pub fn request(mount: u32, _local: u32) -> Result<()> {
    let raw = input();
    let boot = BootManifest::parse_json(&raw)?;
    let entry_scene_uid = boot.entry_scene;
    let entry_manifest_uid = boot.world_manifests.get(&entry_scene_uid).copied();
    let streaming_budget = boot.streaming_budget;
    let source = Arc::new(CacheDirectoryMount::new(
        HttpFileSystem { mount },
        boot.platform.clone(),
    ));
    let mut streamer = AsyncAssetStreamer::new(LoadAllAsyncPolicy { max_in_flight: 10 });
    if let Some(manifest_uid) = entry_manifest_uid {
        streamer.enqueue_required(manifest_uid, Some(ResourceKind::WorldManifest));
    } else {
        streamer.enqueue_required(entry_scene_uid, Some(ResourceKind::Scene));
    }

    let win_cfg = boot.effective_window_config();
    let win_title = boot.effective_window_title().to_owned();
    let renderer = BrowserState::player_renderer(&boot)?;
    let play_config = PlayConfig {
        world_id: WorldId(1),
        default_font: boot.default_font,
        scenes: boot.scenes,
        ui_layouts: boot.ui_layouts,
        ..Default::default()
    };

    with(|s| {
        s.app = Application::default();
        // Both standalone scenes and partitioned maps use this application.
        for pipeline in s.app.pipelines.values_mut() {
            pipeline.max_lights = boot.max_lights;
            if let Some(size) = boot.shadow_map_size {
                pipeline.shadow_map_size = size;
            }
        }
        let mut ws = crate::window::WindowState::from_config(&win_cfg, &win_title);
        ws.physical_size = [s.width.max(1), s.height.max(1)];
        s.app.set_window_state(ws);
        for (&scene, &manifest) in &boot.world_manifests {
            s.app.dispatch(super::AssetCommand::Manifest(scene,Some(manifest)));
        }
        if let Some(budget) = streaming_budget {
            s.app.set_asset_budget(budget);
        }
        s.pbr = renderer;
        let mut required: std::collections::HashSet<AssetUid> = std::collections::HashSet::new();
        required.insert(entry_manifest_uid.unwrap_or(entry_scene_uid));
        s.stream = Some(StreamSession {
            source,
            streamer,
            entry_scene_uid,
            entry_manifest_uid,
            pending_manifest: None,
            play_config,
            lighting_path: boot.lighting_path,
            cloud_post_process: boot.cloud.map(|c| c.post_process),
            required,
            entry_scene_loaded: false,
            inflight: Vec::new(),
        });
        s.status = 1;
        s.error.clear();
        #[cfg(feature = "profiler")]
        {
            s.last_scene_tick_ms = None;
            crate::profiler::hud_reset();
        }
    });
    Ok(())
}

pub fn push_input_json(bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    let events: Vec<InputEvent> = if bytes.first() == Some(&b'[') {
        serde_json::from_slice(bytes).map_err(|e| Error(format!("invalid input batch: {e}")))?
    } else {
        vec![
            serde_json::from_slice(bytes)
                .map_err(|e| Error(format!("invalid input event: {e}")))?,
        ]
    };
    with(|s| {
        for ev in events {
            s.app.push_input_event(ev);
        }
    });
    Ok(())
}

pub fn set_dpi_scale(scale: f32) {
    with(|s| s.app.set_dpi_scale(scale));
}

#[derive(serde::Deserialize, Default)]
struct WindowStatePatch {
    title: Option<String>,
    mode: Option<crate::window::WindowMode>,
    focused: Option<bool>,
    minimized: Option<bool>,
    cursor_visible: Option<bool>,
    cursor_locked: Option<bool>,
    safe_area_insets: Option<crate::window::SafeAreaInsets>,
    fullscreen_shortcuts: Option<bool>,
    is_pie_embedded: Option<bool>,
}

pub fn set_window_state_json(bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    let patch: WindowStatePatch = serde_json::from_slice(bytes)
        .map_err(|e| Error(format!("invalid window state patch: {e}")))?;
    with(|s| {
        let ws = s.app.window_state_mut();
        if let Some(title) = patch.title {
            ws.title = title;
        }
        if let Some(mode) = patch.mode {
            ws.mode = mode;
        }
        if let Some(focused) = patch.focused {
            ws.focused = focused;
        }
        if let Some(minimized) = patch.minimized {
            ws.minimized = minimized;
        }
        if let Some(visible) = patch.cursor_visible {
            ws.cursor_visible = visible;
        }
        if let Some(locked) = patch.cursor_locked {
            ws.cursor_locked = locked;
        }
        if let Some(insets) = patch.safe_area_insets {
            ws.safe_area_insets = insets;
        }
        if let Some(shortcuts) = patch.fullscreen_shortcuts {
            ws.fullscreen_shortcuts = shortcuts;
        }
        if let Some(pie) = patch.is_pie_embedded {
            ws.is_pie_embedded = pie;
        }
    });
    Ok(())
}

pub fn take_window_commands_json() -> Vec<u8> {
    let cmds = with(|s| s.app.take_window_commands());
    serde_json::to_vec(&cmds).unwrap_or_else(|_| b"[]".to_vec())
}

pub fn ui_captured_pointer() -> bool {
    with(|s| {
        s.app
            .active_world
            .and_then(|wid| s.app.worlds.get(&wid))
            .and_then(|w| w.ecs.get_resource::<InputState>())
            .is_some_and(|i| i.pointer_captured_by_ui)
    })
}

pub fn ui_captured_keyboard() -> bool {
    with(|s| {
        s.app
            .active_world
            .and_then(|wid| s.app.worlds.get(&wid))
            .and_then(|w| w.ecs.get_resource::<InputState>())
            .is_some_and(|i| i.keyboard_captured_by_ui)
    })
}

pub fn has_behaviors() -> bool {
    with(|s| {
        s.app
            .play_session()
            .is_some_and(crate::gameplay::PlaySession::has_behaviors)
    })
}

pub fn play_state_json() -> Vec<u8> {
    with(|s| {
        let (ui_ptr, ui_kb) = s
            .app
            .active_world
            .and_then(|wid| s.app.worlds.get(&wid))
            .and_then(|w| w.ecs.get_resource::<InputState>())
            .map_or((false, false), |i| {
                (i.pointer_captured_by_ui, i.keyboard_captured_by_ui)
            });
        let value = if let Some(session) = s.app.play_session() {
            let (status, fault) = match &session.status {
                PlayStatus::Running => ("playing", None),
                PlayStatus::Paused => ("paused", None),
                PlayStatus::Faulted(msg) => ("faulted", Some(msg.as_str())),
            };
            serde_json::json!({
                "active": true,
                "status": status,
                "fault": fault,
                "active_scene": session.active_scene_uid.map(|u| u.to_canonical()),
                "has_behaviors": session.has_behaviors(),
                "ui_captured_pointer": ui_ptr,
                "ui_captured_keyboard": ui_kb,
                "stop_requested": session.stop_requested(),
                "logs": session.logs,
                "errors": session.errors,
            })
        } else {
            serde_json::json!({
                "active": false,
                "status": "editing",
                "fault": null,
                "active_scene": null,
                "has_behaviors": false,
                "ui_captured_pointer": false,
                "ui_captured_keyboard": false,
                "stop_requested": false,
                "logs": [],
                "errors": [],
            })
        };
        serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec())
    })
}

pub fn tick(width: u32, height: u32) -> Result<()> {
    with(|s| {
        #[cfg(feature = "profiler")]
        let tick_start_ms = performance_now();
        #[cfg(feature = "profiler")]
        let tick_start_ns = crate::profiler::now_ns();
        #[cfg(feature = "profiler")]
        let frame_num_hint = s.app.number;
        crate::profile_set_frame!(frame_num_hint);
        crate::profile_scope!(crate::profiler::MODULE_CPU, "Frame::Tick", frame_num_hint);

        s.width = width.clamp(1, 8192);
        s.height = height.clamp(1, 8192);
        {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "AssetStream::Pump", frame_num_hint);
            #[cfg(target_arch = "wasm32")]
            s.pump_stream()?;
        }
        s.app.resize(s.width, s.height);
        if s.app.worlds.is_empty() || s.pbr_shaders.shaders.is_empty() {
            return Ok(());
        }
        let dt = s.app.elapsed_seconds(performance_now() * 0.001);
        #[cfg(feature = "profiler")]
        let t_game_start = performance_now();
        let extracted = s.app.game(dt)?;
        let project_views = s.app.project_sun_views(&extracted);
        #[cfg(feature = "profiler")]
        let t_game_end = performance_now();
        let frame = s.app.render(extracted)?;
        #[cfg(feature = "profiler")]
        let t_render_end = performance_now();
        let Some(device) = s.device.as_mut() else {
            return Ok(());
        };
        let (preuploads, evictions) = s.app.take_frame_gpu_ops();
        if let Err(error) = s.pbr.sync_gpu_residency(
            device,
            Some(&s.app.assets),
            frame.number,
            &preuploads,
            &evictions,
        ) {
            s.app.lifecycle.cancel_gpu_uploads(&preuploads);
            s.app.pending_gpu_evictions.extend(evictions);
            return Err(error);
        }
        #[cfg(feature = "profiler")]
        let mut drawn = false;
        if !frame.pbr_passes.is_empty() {
            if let Some(candidate) = s.replacement.as_deref_mut() {
                let (library, index, pipelines) = candidate;
                match s.pbr.prepare_replacement(device, render_shaders(library), &frame, index, pipelines) {
                    Ok(true) => {
                        let (library, index, pipelines) = *s.replacement.take().unwrap();
                        s.pbr_shaders = library;
                        s.pbr.install_prepared_replacement(device, index, pipelines);
                    }
                    Ok(false) => {} // The active library continues drawing below.
                    Err(e) => {
                        s.replacement = None;
                        crate::foundation::log::warn!(target: "falx::render", "shader replacement rejected: {e}");
                    }
                }
            }
            let shaders = render_shaders(&s.pbr_shaders);
            if s.pbr
                .draw_scoped(device, shaders, &frame, Some(&project_views))?
            {
                s.frames = s.frames.saturating_add(1);
                #[cfg(feature = "profiler")]
                {
                    drawn = true;
                }
            }
        }
        #[cfg(feature = "profiler")]
        if drawn {
            let tick_end_ms = performance_now();
            let tick_end_ns = crate::profiler::now_ns();
            let cpu_ms = (tick_end_ms - tick_start_ms).max(0.0) as f32;
            let game_ms = (t_game_end - t_game_start).max(0.0) as f32;
            let render_ms = (t_render_end - t_game_end).max(0.0) as f32;
            let rhi_ms = (tick_end_ms - t_render_end).max(0.0) as f32;
            let is_scene_world = s.app.active_world.is_none_or(|w| w == WorldId(1));
            if is_scene_world {
                let frame_ms = s
                    .last_scene_tick_ms
                    .map(|prev| (tick_start_ms - prev).max(0.0) as f32)
                    .unwrap_or(cpu_ms);
                s.last_scene_tick_ms = Some(tick_start_ms);
                let counts = gpu::Device::last_submission_rendering_counts(device);
                let gpu_pending = gpu::Device::last_submission_has_gpu_query(device);
                crate::profiler::hud_record_cpu_frame(
                    frame.number,
                    frame_ms,
                    cpu_ms,
                    game_ms,
                    render_ms,
                    rhi_ms,
                    counts,
                    gpu_pending,
                );
            }
            crate::profiler::record_frame_summary(
                frame.number,
                tick_start_ns,
                tick_end_ns,
                tick_end_ns.saturating_sub(tick_start_ns),
                0,
            );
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

#[cfg(target_arch = "wasm32")]
pub fn load_web_shaders(bytes: &[u8]) -> Result<()> {
    let lib = ShaderLibraryV2::decode(bytes)?;
    with(|s| {
        s.set_shaders(lib);
    });
    Ok(())
}

#[cfg(target_arch = "wasm32")]
impl BrowserState {
    fn current_shaders(&self) -> &ShaderLibraryV2 {
        self.replacement.as_ref().map(|r| &r.0).unwrap_or(&self.pbr_shaders)
    }
}

/// Hash the same single-entry FLXSHD02 representation used by the cooker. This
/// also recognizes system shaders loaded from the editor's built-in library.
#[cfg(target_arch = "wasm32")]
pub fn web_shader_hashes() -> Result<Vec<u8>> {
    use crate::foundation::binary::{hex_encode, sha256};
    with(|state| {
        let lib = state.current_shaders();
        let mut hashes = std::collections::BTreeMap::new();
        for entry in &lib.shaders {
            let mut single = ShaderLibraryV2::default();
            let schema = lib.ui_schemas.iter().flatten().find(|s| s.shader_uid == entry.uid);
            single.upsert_shader(entry.clone(), &lib.blobs, schema.cloned())?;
            hashes.insert(entry.uid.to_canonical(), hex_encode(&sha256(&single.encode()?)));
        }
        serde_json::to_vec(&hashes).map_err(|e| Error(e.to_string()))
    })
}

/// Complete manifest, in order. A zero-length entry reuses the active shader.
/// Rebuild the blob table once; no partial updates, stale blobs or deleted shaders.
#[cfg(target_arch = "wasm32")]
pub fn load_web_shader_set(bytes: &[u8]) -> Result<()> {
    use crate::foundation::{binary::Reader, ensure};
    with(|state| {
        let active = state.current_shaders();
        let mut next = ShaderLibraryV2::default();
        let mut reader = Reader::new(bytes);
        let count = reader.u32()?;
        ensure(count > 0, "empty shader manifest")?;
        for _ in 0..count {
            let uid = AssetUid::from_bytes(reader.fixed()?);
            let len = reader.u32()? as usize;
            let replacement;
            let source = if len == 0 {
                active
            } else {
                replacement = ShaderLibraryV2::decode(reader.bytes(len)?)?;
                ensure(replacement.shaders.len() == 1, "expected one shader per object")?;
                &replacement
            };
            let entry = source.shaders.iter().find(|s| s.uid == uid)
                .ok_or_else(|| Error(format!("shader object missing {uid}")))?;
            let schema = source.ui_schemas.iter().flatten().find(|s| s.shader_uid == uid);
            next.upsert_shader(entry.clone(), &source.blobs, schema.cloned())?;
        }
        reader.done()?;
        ensure(next.shaders.len() == count as usize, "duplicate shader uid")?;
        state.set_shaders(next);
        Ok(())
    })
}

#[cfg(target_arch = "wasm32")]
pub fn patch_web_shaders(bytes: &[u8]) -> Result<()> {
    let patch = ShaderLibraryV2::decode(bytes)?;
    with(|s| s.patch_shaders(patch))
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

pub fn evict_gpu_asset(uid: AssetUid, kind: ResourceKind) {
    with(|s| {
        s.pbr.evict_gpu_asset(kind, uid);
    });
}

pub fn drain_gpu_residency_events() -> Vec<crate::residency::GpuResidencyEvent> {
    with(|s| s.pbr.drain_gpu_residency_events())
}

pub fn rg_snapshot() -> Vec<u8> {
    with(|s| s.pbr.last_rg_snapshot().unwrap_or(&[]).to_vec())
}

pub fn dispose() {
    #[cfg(feature = "profiler")]
    {
        crate::profiler::stop_session(crate::profiler::SessionEndReason::Unmounted);
        crate::profiler::hud_reset();
    }
    with(|s| *s = BrowserState::default());
}

#[cfg(feature = "profiler")]
pub fn profiler_hud_bytes() -> Vec<u8> {
    with(|s| {
        if let Some(device) = s.device.as_ref() {
            gpu::Device::poll_profiler_gpu(device);
        }
    });
    crate::profiler::hud_snapshot().encode_binary().to_vec()
}

#[cfg(feature = "profiler")]
pub fn profiler_start(category_mask: u64) -> u64 {
    let _ = crate::profiler::set_current_thread_name("Main");
    with(|s| {
        if let Some(device) = s.device.as_ref() {
            crate::profiler::set_gpu_capabilities(
                gpu::Device::timestamp_query_supported(device),
                false,
                Some(device.adapter_name()),
            );
        }
    });
    crate::profiler::start_session(category_mask)
}

#[cfg(feature = "profiler")]
pub fn profiler_stop() {
    crate::profiler::stop_session(crate::profiler::SessionEndReason::Stopped);
}

#[cfg(feature = "profiler")]
pub fn profiler_set_categories(category_mask: u64) {
    crate::profiler::set_category_mask(category_mask);
}

#[cfg(feature = "profiler")]
pub fn profiler_drain_chunks() -> Vec<u8> {
    with(|s| {
        if let Some(device) = s.device.as_ref() {
            gpu::Device::poll_profiler_gpu(device);
        }
    });
    crate::profiler::drain_chunks_concat()
}

#[cfg(feature = "profiler")]
pub fn profiler_reset_hud() {
    with(|s| {
        s.last_scene_tick_ms = None;
    });
    crate::profiler::hud_reset();
}

#[cfg(feature = "profiler")]
pub fn profiler_info_json() -> Vec<u8> {
    let (adapter_name, gpu_timestamps, period_ns) = with(|s| match s.device.as_ref() {
        Some(d) => (
            d.adapter_name().to_owned(),
            gpu::Device::timestamp_query_supported(d),
            gpu::Device::timestamp_period_ns(d),
        ),
        None => (String::new(), false, 0.0),
    });
    serde_json::to_vec(&serde_json::json!({
        "adapterName": adapter_name,
        "gpuTimestamps": gpu_timestamps,
        "gpuTimestampPeriodNs": period_ns,
        "gpuCalibrated": false,
        "capturing": crate::profiler::is_capturing(),
        "sessionId": crate::profiler::active_session_id(),
        "categoryMask": crate::profiler::category_mask().to_string(),
        "sentinel": crate::profiler::PROFILER_RUNTIME_SENTINEL,
    }))
    .unwrap_or_else(|_| b"{}".to_vec())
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
                if length > s.input.len() {
                    s.input.resize(length, 0);
                }
                s.input_len = length;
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
        pub fn engine_load_shaders() -> i32 {
            let bytes = browser::input();
            browser::result(browser::load_web_shaders(&bytes))
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_pending_assets() -> u32 {
            browser::with(|s| s.pending_assets())
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_assets_settled() -> bool {
            browser::with(|s| s.assets_settled())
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
        pub fn engine_push_input() -> i32 {
            let bytes = browser::input();
            browser::result(browser::push_input_json(&bytes))
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_set_dpi_scale(scale: f32) {
            browser::set_dpi_scale(scale);
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_set_window_state() -> i32 {
            let bytes = browser::input();
            browser::result(browser::set_window_state_json(&bytes))
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_take_window_commands() -> i32 {
            browser::output(browser::take_window_commands_json());
            0
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_ui_captured_pointer() -> bool {
            browser::ui_captured_pointer()
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_ui_captured_keyboard() -> bool {
            browser::ui_captured_keyboard()
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_has_behaviors() -> bool {
            browser::has_behaviors()
        }
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_play_state() -> i32 {
            browser::output(browser::play_state_json());
            0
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
        #[cfg(feature = "profiler")]
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_profiler_hud() -> i32 {
            browser::output(browser::profiler_hud_bytes());
            0
        }
        #[cfg(feature = "profiler")]
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_profiler_start(mask_lo: u32, mask_hi: u32) -> f64 {
            let mask = (u64::from(mask_hi) << 32) | u64::from(mask_lo);
            browser::profiler_start(mask) as f64
        }
        #[cfg(feature = "profiler")]
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_profiler_stop() -> i32 {
            browser::profiler_stop();
            0
        }
        #[cfg(feature = "profiler")]
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_profiler_set_categories(mask_lo: u32, mask_hi: u32) -> i32 {
            let mask = (u64::from(mask_hi) << 32) | u64::from(mask_lo);
            browser::profiler_set_categories(mask);
            0
        }
        #[cfg(feature = "profiler")]
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_profiler_drain() -> i32 {
            browser::output(browser::profiler_drain_chunks());
            0
        }
        #[cfg(feature = "profiler")]
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_profiler_info() -> i32 {
            browser::output(browser::profiler_info_json());
            0
        }
        #[cfg(feature = "profiler")]
        #[wasm_bindgen::prelude::wasm_bindgen]
        pub fn engine_profiler_reset_hud() -> i32 {
            browser::profiler_reset_hud();
            0
        }
    };
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod asset_residency_tests {
    use super::*;
    use crate::gameplay::{PlayConfig, PlaySession};
    use crate::residency::{AssetBudgetConfig, GpuResidencyEvent, LifecycleAction};
    use serde_json::{Value, json};

    fn read() -> Value {
        write_asset_residency();
        with(|s| serde_json::from_slice(&s.output).unwrap())
    }

    fn activate(scene: AssetUid) {
        with(|s| {
            let mut session = PlaySession::new(PlayConfig::default());
            let world = session.config.world_id;
            session.active_scene_uid = Some(scene);
            s.app.worlds.insert(world, crate::scene::World::new(world));
            s.app.active_world = Some(world);
            s.app.play_session = Some(session);
            s.status = 2;
        });
    }

    #[test]
    fn reads_live_accounting_without_mutating_leases_or_draining_requests() {
        with(|s| *s = BrowserState::default());
        let scene = AssetUid::deterministic("test", "scene");
        let uid = AssetUid::deterministic("test", "texture");
        let kind = ResourceKind::Texture;
        let large = (1_u64 << 53) + 1;
        activate(scene);
        let lease = with(|s| {
            s.app.set_asset_budget(AssetBudgetConfig {
                hard_vram_bytes: u64::MAX,
                grace_ttl_frames: large,
                ..AssetBudgetConfig::web_default()
            });
            let manager = &mut s.app.lifecycle;
            manager.set_frame(large);
            let lease = manager.acquire_lease(uid, kind, 1, true);
            manager.on_cpu_ready(uid, kind, 1, large);
            lease
        });
        let first = read();
        assert_eq!(first["status"], "ready");
        assert_eq!(first["active_scene"], scene.to_canonical());
        assert_eq!(first["lifecycle_frame"], "9007199254740993");
        assert_eq!(first["budget"]["hard_vram_bytes"], "18446744073709551615");
        assert_eq!(first["budget"]["grace_ttl_frames"], "9007199254740993");
        assert_eq!(first["stats"], json!({
            "total_entries": 1, "active_leases": 1, "grace_count": 0,
            "cpu_bytes": "9007199254740993", "vram_bytes": "0",
            "failed_count": 0, "required_failed_count": 0,
        }));
        assert_eq!(read(), first);
        with(|s| {
            assert!(matches!(s.app.drain_lifecycle_actions().as_slice(),
                [LifecycleAction::RequestLoad { uid: k, .. }] if *k == uid));
            s.app.set_asset_budget(AssetBudgetConfig::pc_default());
            let manager = &mut s.app.lifecycle;
            manager.set_frame(large + 1);
            manager.on_gpu_event(GpuResidencyEvent::Ready {
                uid, kind, version: 1, vram_bytes: u64::MAX,
            });
            manager.release_lease(lease);
            manager.on_failed(AssetUid::deterministic("test", "other"), kind, "missing".into(), true);
        });
        let second = read();
        assert_eq!(second["lifecycle_frame"], "9007199254740994");
        assert_eq!(second["budget"]["hard_vram_bytes"], AssetBudgetConfig::pc_default().hard_vram_bytes.to_string());
        assert_eq!(second["stats"]["vram_bytes"], "18446744073709551615");
        assert_eq!(second["stats"]["active_leases"], 0);
        assert_eq!(second["stats"]["total_entries"], 2);
        assert_eq!(second["stats"]["failed_count"], 1);
        assert_eq!(second["stats"]["required_failed_count"], 1);
        assert_eq!(read(), second);
    }

    #[test]
    fn unavailable_and_replaced_scenes_overwrite_the_previous_response() {
        with(|s| *s = BrowserState::default());
        assert_eq!(read(), json!({"status": "not_started"}));
        activate(AssetUid::deterministic("test", "old"));
        assert_eq!(read(), json!({"status": "loading"}));
        with(|s| {
            s.app.lifecycle.set_frame(42);
            s.app.lifecycle.on_cpu_ready(AssetUid::deterministic("test", "old-mesh"), ResourceKind::Mesh, 1, 2048);
        });
        assert_eq!(read()["stats"]["cpu_bytes"], "2048");
        assert_eq!(with(|s| asset_residency_snapshot(s, false)), json!({"status": "loading"}));
        with(|s| {
            s.app = Application::default();
            s.status = 1;
        });
        assert_eq!(read(), json!({"status": "loading"}));
        with(|s| s.status = 2);
        assert_eq!(read(), json!({"status": "no_scene"}));
        let scene = AssetUid::deterministic("test", "new");
        activate(scene);
        with(|s| s.app.lifecycle.set_frame(1));
        let fresh = read();
        assert_eq!(fresh["active_scene"], scene.to_canonical());
        assert_eq!(fresh["stats"]["total_entries"], 0);
        assert_eq!(fresh["stats"]["cpu_bytes"], "0");
        with(|s| s.app.worlds.clear());
        assert_eq!(read(), json!({"status": "no_scene"}));
        with(|s| s.status = -1);
        assert_eq!(read(), json!({"status": "failed"}));
    }
}
