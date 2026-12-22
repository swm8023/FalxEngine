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
    fileloader::{cooked::decompress_fcook_if_zstd, shader::ShaderLibrary, uid::AssetUid},
    foundation::worker_pool::WorkerPool,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

type Reply = Result<Vec<u8>, String>;
type Key = (AssetUid, String);

enum Work {
    Asset(Key, u32),
    Library(u64),
    Open(u64, bool),
}
enum Completion {
    Asset(Key, u32, Reply),
    Library(u64, Result<ShaderLibrary, String>),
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
    pool: WorkerPool<Work, Completion>,
    channel: Channel,
    assets: EditorStream,
    pending: usize,
    library_ready: bool,
    latest_library: Option<u64>,
}

impl Streaming {
    pub fn start(project: Project, channel: Channel) -> Result<Self, String> {
        let pool =
            WorkerPool::start("AssetIO", 8, move |job| read(&project, job)).map_err(|e| e.0)?;
        Ok(Self {
            opened: false,
            pool,
            channel,
            pending: 0,
            library_ready: false,
            latest_library: None,
            assets: EditorStream::new("pc", 12),
        })
    }

    pub fn busy(&self) -> bool {
        self.pending != 0
    }
    pub fn status(&mut self) -> Value {
        self.assets.status()
    }

    fn submit(&mut self, job: Work) -> Result<(), String> {
        self.pool.submit(job).map_err(|e| e.0)?;
        self.pending += 1;
        Ok(())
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
                self.submit(Work::Open(id, args.first() == Some(&Value::Bool(true))))?;
                // Opening the editor and streaming assets do not wait for the shader server.
                if !self.library_ready && self.latest_library.is_none() {
                    self.submit(Work::Library(0))?;
                    self.latest_library = Some(0);
                }
            }
            "library" => {
                self.submit(Work::Library(id))?;
                self.latest_library = Some(id);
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
        };
        self.channel.send(Event::Reply(id, result));
    }

    pub fn pump(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_millis(4);
        while let Ok(job) = self.pool.ready.try_recv() {
            self.pending -= 1;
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
            self.submit(Work::Asset(key, ticket))?;
        }
        Ok(())
    }
}
