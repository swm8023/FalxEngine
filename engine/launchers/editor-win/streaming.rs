//! The Windows editor owns the lifetime of reads, even across WebView reloads.
//! Workers produce decompressed bytes. The session thread alone mutates editor and GPU state.
use crate::{
    commands,
    project::Project,
    session::{Call, Channel, Event, packet},
};
use falx_editor::session::resource_kind;
use falx_runtime::{
    application::browser as rt,
    fileloader::{
        cooked::decompress_fcook_if_zstd,
        native_stream::AssetWorkers,
        shader::ShaderLibrary,
        streamer::{AssetLoadState, AsyncAssetStreamer, LoadAllAsyncPolicy},
        uid::{AssetUid, ResourceKind},
    },
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

type Reply = Result<Vec<u8>, String>;
type Key = (AssetUid, String);

enum Work {
    Asset(Key, u64),
    Library(u64),
    Open(u64, bool),
}
enum Completion {
    Asset(Key, u64, Reply),
    Library(u64, Result<ShaderLibrary, String>),
    Open(u64, Result<Value, String>, bool),
}

fn read(project: &Project, work: Work) -> Completion {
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

#[derive(Default)]
struct Preview {
    replies: Vec<u64>,
    retain: bool,
}

pub struct Streaming {
    pub opened: bool,
    pool: AssetWorkers<Work, Completion>,
    channel: Channel,
    stream: AsyncAssetStreamer,
    previews: HashMap<Key, Preview>,
    // A reimport can replace one UID without invalidating unrelated outstanding reads.
    tickets: HashMap<Key, u64>,
    serial: u64,
    pending: usize,
    failure: Option<String>,
    library_ready: bool,
    latest_library: Option<u64>,
}

impl Streaming {
    pub fn start(project: Project, channel: Channel) -> Result<Self, String> {
        let pool = AssetWorkers::start(8, move |job| read(&project, job)).map_err(|e| e.0)?;
        Ok(Self {
            opened: false,
            pool,
            channel,
            pending: 0,
            serial: 0,
            failure: None,
            library_ready: false,
            latest_library: None,
            stream: AsyncAssetStreamer::new(LoadAllAsyncPolicy { max_in_flight: 12 }),
            previews: HashMap::new(),
            tickets: HashMap::new(),
        })
    }

    pub fn busy(&self) -> bool {
        self.pending != 0
    }
    pub fn status(&mut self) -> Value {
        let p = self.stream.progress();
        json!({"queued": p.queued, "loading": p.loading, "loaded": p.loaded, "failed": p.failed,
               "settled": p.is_settled(), "warning": self.failure.take()})
    }

    fn submit(&mut self, job: Work) -> Result<(), String> {
        self.pool.submit(job).map_err(|e| e.0)?;
        self.pending += 1;
        Ok(())
    }

    fn start_read(&mut self, key: Key) -> Result<(), String> {
        self.serial += 1;
        self.submit(Work::Asset(key.clone(), self.serial))?;
        self.tickets.insert(key, self.serial);
        Ok(())
    }

    fn enqueue_output(&mut self) -> Result<(), String> {
        let deps = rt::with(|s| serde_json::from_slice::<Vec<AssetUid>>(&s.output))
            .map_err(|e| e.to_string())?;
        for uid in deps {
            self.stream.enqueue(uid, resource_kind(uid));
        }
        Ok(())
    }

    fn cancel(&mut self, uid: Option<AssetUid>) {
        self.tickets
            .retain(|key, _| uid.is_some_and(|u| u != key.0));
        self.previews.retain(|key, wait| {
            if uid.is_some_and(|u| u != key.0) {
                return true;
            }
            for id in wait.replies.drain(..) {
                self.channel
                    .send(Event::Reply(id, Err("资源已失效".into())));
            }
            false
        });
        if let Some(uid) = uid {
            self.stream.forget(uid);
        } else {
            self.stream.reset();
            self.failure = None;
        }
    }

    fn open(&mut self, mut data: Value, rescan: bool) -> Reply {
        if !self.opened || rescan {
            let input = serde_json::to_vec(&data).map_err(|e| e.to_string())?;
            commands::dispatch("editor_open_bootstrap", &[], input)?;
            if self.opened {
                self.cancel(None);
            }
            self.enqueue_output()?;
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
                let kind = resource_kind(uid).ok_or("资源不存在")?;
                if !matches!(platform.as_str(), "pc" | "web" | "android")
                    || ((retain || platform != "pc") && kind != ResourceKind::Texture)
                {
                    return Err("预览资源类型或平台错误".into());
                }
                if matches!(kind, ResourceKind::ShaderLibrary | ResourceKind::Scene) {
                    return Err("该资源无可加载的预览".into());
                }
                let key = (uid, platform);
                if key.1 == "pc" {
                    if matches!(self.stream.state(uid), AssetLoadState::Loaded) {
                        if !retain {
                            return Ok(Some(packet(json!(0), &[])));
                        }
                        if !self.tickets.contains_key(&key) {
                            self.start_read(key.clone())?;
                        }
                    } else {
                        self.stream.enqueue(uid, Some(kind));
                        self.stream.promote(uid);
                    }
                } else if !self.tickets.contains_key(&key) {
                    self.start_read(key.clone())?;
                }
                let wait = self.previews.entry(key).or_default();
                wait.retain |= retain;
                wait.replies.push(id);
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
                for uid in changed {
                    self.cancel(Some(uid));
                    if let Some(kind) = resource_kind(uid)
                        && matches!(
                            kind,
                            ResourceKind::Texture | ResourceKind::Mesh | ResourceKind::Ibl
                        )
                    {
                        self.stream.enqueue(uid, Some(kind));
                    }
                }
                self.enqueue_output()?;
                return Ok(Some(packet(value, b"[]")));
            }
            _ => return Err("未知加载命令".into()),
        }
        Ok(None)
    }

    fn install(&mut self, key: &Key, preview: bool, bytes: Vec<u8>) -> Result<(), String> {
        let uid = key.0.to_canonical();
        if preview {
            let status = falx_editor::session::editor_cache_texture_variant(
                uid.clone(),
                key.1.clone(),
                &bytes,
            );
            if status < 0 {
                return Err(rt::with(|s| s.error.clone()));
            }
        }
        if key.1 == "pc" && !matches!(self.stream.state(key.0), AssetLoadState::Loaded) {
            commands::dispatch("editor_apply_cooked_asset", &[json!(uid)], bytes)?;
            self.enqueue_output()?;
        }
        Ok(())
    }

    fn finish(&mut self, job: Completion) {
        let (id, result) = match job {
            Completion::Asset(key, ticket, bytes) => {
                if self.tickets.get(&key) != Some(&ticket) {
                    return;
                }
                self.tickets.remove(&key);
                let wait = self.previews.remove(&key).unwrap_or_default();
                let res = bytes.and_then(|b| self.install(&key, wait.retain, b));
                if key.1 == "pc" && !matches!(self.stream.state(key.0), AssetLoadState::Loaded) {
                    if let Err(e) = &res {
                        self.failure = Some(format!("{} · {e}", key.0));
                        self.stream.fail(self.stream.generation(), key.0, e.clone());
                    } else {
                        self.stream.mark_loaded(key.0);
                    }
                }
                for id in wait.replies {
                    self.channel
                        .send(Event::Reply(id, res.clone().map(|_| packet(json!(0), &[]))));
                }
                return;
            }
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
                        self.failure = Some(format!("Shader 加载失败 · {e}"));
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
        for (_, uid) in self.stream.next_batch() {
            self.start_read((uid, "pc".into()))?;
        }
        Ok(())
    }
}
