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
    PatchShader(u64, String, Option<String>),
}
enum Completion {
    Asset(Key, u32, Reply),
    Library(u64, Result<ShaderLibraryV2, String>),
    PatchShader(u64, Result<ShaderLibraryV2, String>),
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
        Work::PatchShader(id, uid, variants) => Completion::PatchShader(
            id,
            project.fetch_single_shader(&uid, variants.as_deref()),
        ),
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
        let mut progress = self.assets.status();
        progress["shader_base_ready"] = json!(self.library_ready && self.latest_library.is_none());
        progress
    }

    fn submit(&mut self, job: Work) {
        let project = self.project.clone();
        self.pending
            .push(IoTaskPool::get().spawn(async move { read(&project, job) }));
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
            "library" => {
                self.submit(Work::Library(id));
                self.latest_library = Some(id);
            }
            "patch_shader" => {
                let uid: String =
                    serde_json::from_value(args.first().cloned().ok_or("missing shader uid")?)
                        .map_err(|e| e.to_string())?;
                let variants: Option<String> = match args.get(1) {
                    Some(v) if !v.is_null() => {
                        Some(serde_json::from_value(v.clone()).map_err(|e| e.to_string())?)
                    }
                    _ => None,
                };
                self.submit(Work::PatchShader(id, uid, variants));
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
                // The desktop host owns the stream across WebView reloads.
                // Only an explicit project refresh cancels the old tickets.
                let reset =
                    name == "editor_pending_scene_deps" && args.first() == Some(&Value::Bool(true));
                let value = commands::dispatch(&name, &args, input)?;
                self.assets.sync(reset, &changed)?;
                return Ok(Some(packet(value, b"[]")));
            }
            _ => return Err("未知加载命令".into()),
        }
        Ok(None)
    }

    fn finish(&mut self, job: Completion) {
        let (id, result) = match job {
            Completion::Asset(key, ticket, bytes) => return self.assets.finish(key, ticket, bytes),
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
                let installed = library.and_then(|lib| {
                    // SAFETY: Project::fetch_library checks the pinned builder, project,
                    // target and signed shader bytes before the session sees this library.
                    unsafe {
                        if self.library_ready {
                            rt::patch_native_library(lib).map_err(|e| e.0)?;
                        } else {
                            rt::install_native_library(lib);
                        }
                    }
                    self.library_ready = true;
                    Ok(packet(json!(0), &[]))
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
