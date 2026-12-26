//! The Windows editor owns the lifetime of reads, even across WebView reloads.
//! Workers produce decompressed bytes. The session thread alone mutates editor and GPU state.
use crate::{
    commands,
    project::Project,
    session::{Call, Channel, Event, packet},
};
use falx_editor::asset_stream::EditorStream;
use falx_runtime::{
    application::browser as rt,
    fileloader::{cooked::decompress_fcook_if_zstd, shader_v2::ShaderLibraryV2, uid::AssetUid},
    foundation::tasks::{IoTaskPool, Task, block_on},
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

type Reply = Result<Vec<u8>, String>;
type Key = (AssetUid, String);

enum Work {
    Asset(Key, u32),
    Library(u64),
    PatchShader(u64, String),
    Open(u64, bool),
}
enum Completion {
    Asset(Key, u32, Reply),
    Library(u64, Result<ShaderLibraryV2, String>),
    PatchShader(u64, Result<ShaderLibraryV2, String>),
    Open(u64, Result<Value, String>, bool),
}

fn read(project: &Project, work: Work) -> Completion {
    falx_runtime::profile_scope!(falx_runtime::profiler::MODULE_CPU, "AssetIO::Read");
    match work {
        Work::Asset(key, ticket) => {
            let bytes = project.asset(key.0, &key.1).and_then(|raw| {
                if !falx_runtime::fileloader::cooked::is_zstd_fcook(&raw) {
                    return Ok(raw);
                }
                decompress_fcook_if_zstd(&raw)
                    .map(|v| v.into_owned())
                    .map_err(|e| e.0)
            });
            Completion::Asset(key, ticket, bytes)
        }
        Work::Library(id) => Completion::Library(id, project.fetch_library()),
        Work::PatchShader(id, uid) => Completion::PatchShader(id, project.fetch_single_shader(&uid)),
        Work::Open(id, rescan) => {
            let data = project.bootstrap(rescan).and_then(|raw| {
                let data: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
                if data["project_id"] != project.server.project || !data["file_hashes"].is_object()
                {
                    return Err("工程身份或版本不匹配，请重新连接".into());
                }
                Ok(data)
            });
            Completion::Open(id, data, rescan)
        }
    }
}

pub struct Streaming {
    pub opened: bool,
    project: Arc<Project>,
    channel: Channel,
    assets: EditorStream,
    pending: Vec<Task<Completion>>,
    library_ready: bool,
    latest_library: Option<u64>,
}

impl Streaming {
    pub fn new(project: Project, channel: Channel) -> Self {
        Self {
            opened: false,
            project: Arc::new(project),
            channel,
            pending: Vec::new(),
            library_ready: false,
            latest_library: None,
            assets: EditorStream::new("pc", 12),
        }
    }

    pub fn busy(&self) -> bool {
        !self.pending.is_empty()
    }
    pub fn status(&mut self) -> Value {
        self.assets.status()
    }

    fn submit(&mut self, job: Work) {
        let project = self.project.clone();
        self.pending
            .push(IoTaskPool::get().spawn(async move { read(&project, job) }));
    }

    fn open(&mut self, mut data: Value, rescan: bool) -> Reply {
        if !self.opened || rescan {
            let input = serde_json::to_vec(&data).map_err(|e| e.to_string())?;
            commands::dispatch("editor_open_bootstrap", &[], input)?;
            self.assets.sync(self.opened, &[])?;
            self.opened = true;
        }
        // The UI needs optimistic-save hashes and labels only.
        data["registry"] = Value::Null;
        data["files"] = json!({});
        Ok(packet(
            json!({"data": data, "progress": self.status()}),
            &[],
        ))
    }

    /// None means the matching asynchronous completion will reply to the caller.
    pub fn handle(&mut self, call: Call) -> Result<Option<Vec<u8>>, String> {
        let Call {
            id,
            name,
            args,
            input,
        } = call;
        match name.as_str() {
            "open" => {
                self.submit(Work::Open(id, args.first() == Some(&Value::Bool(true))));
                // Opening the editor and streaming assets do not wait for the shader server.
                if !self.library_ready && self.latest_library.is_none() {
                    self.submit(Work::Library(0));
                    self.latest_library = Some(0);
                }
            }
            "library" => {
                self.submit(Work::Library(id));
                self.latest_library = Some(id);
            }
            "patch_shader" => {
                let uid: String =
                    serde_json::from_value(args.first().cloned().ok_or("missing shader uid")?)
                        .map_err(|e| e.to_string())?;
                self.submit(Work::PatchShader(id, uid));
            }
            "preview" => {
                let (uid, platform, retain): (AssetUid, String, bool) =
                    serde_json::from_value(Value::Array(args)).map_err(|e| e.to_string())?;
                self.assets.preview(id, uid, platform, retain)?;
            }
            "editor_pending_scene_deps" | "editor_sync_backend" => {
                #[derive(serde::Deserialize)]
                struct Changes {
                    #[serde(default)]
                    invalidated_uids: Vec<AssetUid>,
                }
                let changed = if name == "editor_sync_backend" {
                    serde_json::from_slice::<Changes>(&input)
                        .map_err(|e| e.to_string())?
                        .invalidated_uids
                } else {
                    Vec::new()
                };
                let value = commands::dispatch(&name, &args, input)?;
                self.assets.sync(false, &changed)?;
                return Ok(Some(packet(value, b"[]")));
            }
            _ => return Err("未知加载命令".into()),
        }
        Ok(None)
    }

    fn finish(&mut self, job: Completion) {
        let (id, result) = match job {
            Completion::Asset(key, ticket, bytes) => return self.assets.finish(key, ticket, bytes),
            Completion::Open(id, data, rescan) => (id, data.and_then(|v| self.open(v, rescan))),
            Completion::Library(id, library) => {
                if self.latest_library != Some(id) {
                    if id != 0 {
                        self.channel.send(Event::Reply(
                            id,
                            Err("Shader 请求已被更新的版本替代".into()),
                        ));
                    }
                    return;
                }
                self.latest_library = None;
                let installed = library.map(|lib| {
                    // SAFETY: Project::fetch_library checks the pinned builder, project,
                    // target and signed shader bytes before the session sees this library.
                    unsafe {
                        rt::install_native_library(lib);
                    }
                    self.library_ready = true;
                    packet(json!(0), &[])
                });
                if id == 0 {
                    if let Err(e) = installed {
                        self.assets.warning = Some(format!("Shader 加载失败 · {e}"));
                    }
                    return;
                }
                (id, installed)
            }
            Completion::PatchShader(id, patch) => {
                let installed = patch.and_then(|lib| {
                    // SAFETY: Project::fetch_single_shader verified Ed25519 signature & target bytecode.
                    unsafe { rt::patch_native_library(lib).map_err(|e| e.0) }?;
                    Ok(packet(json!(0), &[]))
                });
                (id, installed)
            }
        };
        self.channel.send(Event::Reply(id, result));
    }

    pub fn pump(&mut self) {
        self.assets.pump_play_scene();
        let deadline = Instant::now() + Duration::from_millis(4);
        while let Some(index) = self.pending.iter().position(Task::is_finished) {
            let job = block_on(self.pending.remove(index));
            self.finish(job);
            if Instant::now() >= deadline {
                break;
            }
        }
        // Forward dynamic edit-mode lifecycle requests, cancellations, and GPU evictions.
        let events = rt::drain_gpu_residency_events();
        let (actions, gpu_evictions) = rt::with(|s| {
            s.app.apply_gpu_residency_events(events);
            (s.app.drain_lifecycle_actions(), s.app.drain_gpu_evictions())
        });
        for action in actions {
            match action {
                falx_runtime::residency::LifecycleAction::RequestLoad { uid, kind, .. } => {
                    self.assets.enqueue_uid(uid, Some(kind));
                }
                falx_runtime::residency::LifecycleAction::CancelLoad { uid, .. } => {
                    self.assets.cancel_uid(uid);
                }
                falx_runtime::residency::LifecycleAction::EvictAsset { uid, kind } => {
                    self.assets.cancel_uid(uid);
                    rt::evict_gpu_asset(uid, kind);
                }
            }
        }
        for (uid, kind) in gpu_evictions {
            rt::evict_gpu_asset(uid, kind);
        }

        for (id, error) in self.assets.take_replies() {
            let reply = match error {
                Some(e) => Err(e),
                None => Ok(packet(json!(0), &[])),
            };
            self.channel.send(Event::Reply(id, reply));
        }
        for (ticket, key) in self.assets.take_reads() {
            self.submit(Work::Asset(key, ticket));
        }
    }
}
