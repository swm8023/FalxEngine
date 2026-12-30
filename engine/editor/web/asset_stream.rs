//! Queue, invalidation and dependency discovery are identical on Windows and
//! Wasm. Only the transport knows about worker threads or browser promises.
use super::session::{editor_apply_cooked_asset, editor_cache_texture_variant, resource_kind};
use falx_runtime::application::AssetCommand;
use falx_runtime::{
    application::browser as rt,
    fileloader::{
        streamer::{AssetLoadState, AsyncAssetStreamer, LoadAllAsyncPolicy},
        uid::{AssetUid, ResourceKind},
    },
};
use serde_json::{Value, json};
use std::collections::HashMap;

type Key = (AssetUid, String);

fn rig_dependency(kind: ResourceKind) -> bool {
    matches!(
        kind,
        ResourceKind::Mesh | ResourceKind::AnimationClip | ResourceKind::AnimationGraph
    )
}

#[derive(Default)]
struct Preview {
    replies: Vec<u64>,
    retain: bool,
}

pub struct EditorStream {
    platform: &'static str,
    stream: AsyncAssetStreamer,
    material_revision: Option<u64>,
    surfaces: std::collections::BTreeSet<AssetUid>,

    previews: HashMap<Key, Preview>,
    // A reimport replaces a single ticket without invalidating unrelated reads.
    tickets: HashMap<Key, u32>,
    serial: u32,
    reads: Vec<(u32, Key)>,
    replies: Vec<(u64, Option<String>)>,
    pub warning: Option<String>,
    #[cfg(target_arch = "wasm32")]
    cancelled: Vec<u32>,
}

impl EditorStream {
    pub fn new(platform: &'static str, max_in_flight: usize) -> Self {
        Self {
            platform,
            stream: AsyncAssetStreamer::new(LoadAllAsyncPolicy { max_in_flight }),
            material_revision: None,
            surfaces: Default::default(),

            previews: HashMap::new(),
            tickets: HashMap::new(),
            serial: 0,
            warning: None,
            reads: vec![],
            replies: vec![],
            #[cfg(target_arch = "wasm32")]
            cancelled: vec![],
        }
    }

    /// Called from the frame loop on both platforms. No batch or JSON on idle frames.
    pub fn pump_play_scene(&mut self) -> bool {
        // Editor preview owns the reader when no standalone player is running.
        // Drain it even if we have no Play session or scene switch.
        super::session::sync_play_world();
        let events = rt::drain_gpu_residency_events();
        for event in &events {
            use falx_runtime::residency::GpuResidencyEvent;
            match event {
                GpuResidencyEvent::Ready { uid, .. } if self.stream.state(*uid).is_cpu_ready() => {
                    self.stream.mark_gpu_ready(*uid);
                }
                GpuResidencyEvent::Failed { uid, message, .. } => {
                    self.warning = Some(format!("{uid} · {message}"));
                }
                _ => {}
            }
        }
        let (actions, evictions) = rt::with(|s| {
            s.app.apply_gpu_residency_events(events);
            (s.app.drain_lifecycle_actions(), s.app.drain_gpu_evictions())
        });
        let changed = !actions.is_empty();
        for action in actions {
            use falx_runtime::residency::LifecycleAction;
            match action {
                LifecycleAction::RequestLoad {
                    ticket: _,
                    uid,
                    kind,
                    priority,
                    required,
                } => {
                    if let Some(version) = rt::with(|s| s.app.assets.resident_version(kind, uid)) {
                        rt::with(|s| {
                            let bytes = s.app.assets.cpu_bytes_of(kind, uid);
                            s.app.dispatch(AssetCommand::Ready(uid, kind, version, bytes));
                        });
                        continue;
                    }
                    match super::session::read_local_demand(uid, kind) {
                        Ok(true) => continue,
                        Err(err) => {
                            rt::with(|s| s.app.dispatch(AssetCommand::Failed(uid, err.0.clone())));
                            self.warning = Some(format!("{uid} · {err}"));
                            continue;
                        }
                        Ok(false) => {}
                    }
                    if self.stream.state(uid).is_cpu_ready() {
                        self.stream.forget(uid);
                    }
                    self.stream.enqueue_demand(uid, kind, priority, required);
                }
                LifecycleAction::CancelLoad { uid, .. } => {
                    if !self.previews.keys().any(|(id, _)| *id == uid) {
                        self.cancel_uid(uid);
                    }
                }
                LifecycleAction::EvictAsset { uid, kind } => {
                    // A preview can already have queued (or completed) a newer
                    // read between the host eviction and this frame's pump.
                    if !rig_dependency(kind)
                        || (self.stream.state(uid).is_cpu_ready()
                            && !rt::with(|s| s.app.assets.is_resident(kind, uid)))
                    {
                        self.stream.forget(uid);
                    }
                }
            }
        }
        for (uid, kind) in evictions {
            rt::evict_gpu_asset(uid, kind);
        }
        changed || rt::with(|s| self.material_revision != Some(s.app.lifecycle.material_revision()))
    }

    pub fn status(&mut self) -> Value {
        let p = self.stream.progress();
        // Mesh preparation holds CPU leases on the resolved material. Its
        // geometry and textures have the GPU leases. Ignore cached but unused
        // materials, and report warm re-entry even if it has no network I/O.
        rt::with(|s| {
            let revision = Some(s.app.lifecycle.material_revision());
            if self.material_revision == revision {
                return;
            }
            self.material_revision = revision;
            let uids = &mut self.surfaces;
            uids.clear();
            for entry in s.app.lifecycle.entries() {
                if entry.kind == ResourceKind::Material && entry.ref_count > 0
                    && let Some((_, mat)) = s.app.assets.get_material_by_uid(entry.uid)
                {
                    uids.insert(mat.shader_uid);
                }
            }
            use falx_runtime::fileloader::uid::builtin_uids;
            uids.remove(&builtin_uids::lit_shader());
            uids.remove(&builtin_uids::unlit_shader());
        });
        json!({"shader_uids": self.surfaces, "queued": p.queued, "loading": p.loading, "loaded": p.loaded,
               "gpu_ready": p.gpu_ready, "failed": p.failed,
               "required_failed": p.required_failed,
               "settled": p.is_settled(), "warning": self.warning.take()})
    }

    fn start_read(&mut self, key: Key) {
        if self.tickets.contains_key(&key) {
            return;
        }
        self.serial = self.serial.wrapping_add(1);
        self.tickets.insert(key.clone(), self.serial);
        self.reads.push((self.serial, key));
    }

    pub fn take_reads(&mut self) -> Vec<(u32, Key)> {
        for (_, uid) in self.stream.next_batch() {
            self.start_read((uid, self.platform.into()));
        }
        std::mem::take(&mut self.reads)
    }

    pub fn take_replies(&mut self) -> Vec<(u64, Option<String>)> {
        std::mem::take(&mut self.replies)
    }

    fn cancel(&mut self, uid: Option<AssetUid>) {
        let matches = |key: &Key| uid.is_none_or(|id| id == key.0);
        self.tickets.retain(|key, _ticket| {
            let keep = !matches(key);
            #[cfg(target_arch = "wasm32")]
            if !keep {
                self.cancelled.push(*_ticket);
            }
            keep
        });
        self.reads.retain(|(_, key)| !matches(key));
        self.previews.retain(|key, wait| {
            if !matches(key) {
                return true;
            }
            for id in wait.replies.drain(..) {
                self.replies.push((id, Some("资源已失效".into())));
            }
            false
        });
        if let Some(uid) = uid {
            self.stream.forget(uid);
        } else {
            self.stream.reset();
            self.material_revision = None;
            self.warning = None;
        }
    }

    pub fn enqueue_uid(&mut self, uid: AssetUid, kind: Option<ResourceKind>) -> bool {
        self.stream.enqueue(uid, kind.or_else(|| resource_kind(uid)))
    }

    /// Cancels a queued or in-flight request for `uid`, invalidating its ticket so any
    /// late arriving bytes are discarded without uploading to CPU/GPU stores.
    pub fn cancel_uid(&mut self, uid: AssetUid) -> bool {
        let had = self.tickets.keys().any(|k| k.0 == uid)
            || self.reads.iter().any(|(_, k)| k.0 == uid)
            || !matches!(self.stream.state(uid), AssetLoadState::Missing);
        self.cancel(Some(uid));
        had
    }

    pub fn sync(&mut self, reset: bool, changed: &[AssetUid]) -> Result<(), String> {
        if reset {
            self.cancel(None);
        }
        for &uid in changed {
            let kind = resource_kind(uid);
            if kind.is_none() {
                super::session::animation_preview::removed(uid);
            }
            let used = !matches!(self.stream.state(uid), AssetLoadState::Missing)
                || self.previews.keys().any(|(id, _)| *id == uid)
                || kind.is_some_and(|kind| {
                    (rig_dependency(kind) || kind.is_volume())
                        && rt::with(|s| s.app.assets.is_resident(kind, uid))
                });
            // Join the replacement ticket without rejecting the caller's
            // whole rig load. Deleted UIDs and resets still cancel waiters.
            let pending = if kind.is_some_and(rig_dependency) {
                self.previews.remove_entry(&(uid, self.platform.into()))
            } else {
                None
            };
            self.cancel(Some(uid));
            if !used {
                continue;
            }
            if let Some(
                kind @ (ResourceKind::Texture
                | ResourceKind::Mesh
                | ResourceKind::Ibl
                | ResourceKind::AnimationClip
                | ResourceKind::AnimationGraph
                | ResourceKind::VolumeType
                | ResourceKind::VolumeProfile),
            ) = kind
            {
                self.stream.enqueue(uid, Some(kind));
                if let Some((key, wait)) = pending {
                    self.previews.insert(key, wait);
                    self.stream.promote(uid);
                }
            }
        }
        self.enqueue_output()
    }

    fn enqueue_output(&mut self) -> Result<(), String> {
        let deps = rt::with(|s| serde_json::from_slice::<Vec<AssetUid>>(&s.output))
            .map_err(|e| e.to_string())?;
        for uid in deps {
            self.stream.enqueue(uid, resource_kind(uid));
        }
        Ok(())
    }

    pub fn preview(
        &mut self,
        id: u64,
        uid: AssetUid,
        platform: String,
        retain: bool,
    ) -> Result<(), String> {
        let kind = resource_kind(uid).ok_or("资源不存在")?;
        if !matches!(platform.as_str(), "pc" | "web" | "android")
            || ((retain || platform != self.platform) && kind != ResourceKind::Texture)
            || matches!(kind, ResourceKind::ShaderLibrary | ResourceKind::Scene)
        {
            return Err("预览资源类型或平台错误".into());
        }
        let key = (uid, platform);
        if rig_dependency(kind)
            && self.stream.state(uid).is_cpu_ready()
            && !rt::with(|s| s.app.assets.is_resident(kind, uid))
        {
            self.stream.forget(uid);
        }
        let resident = self.stream.state(uid).is_cpu_ready();
        if key.1 == self.platform && !resident {
            self.stream.enqueue(uid, Some(kind));
            self.stream.promote(uid);
        } else if key.1 == self.platform && !retain {
            self.replies.push((id, None));
            return Ok(());
        } else {
            // Resident textures may have released their CPU mips after upload.
            self.start_read(key.clone());
        }
        let wait = self.previews.entry(key).or_default();
        wait.retain |= retain;
        wait.replies.push(id);
        Ok(())
    }

    pub fn finish(&mut self, key: Key, ticket: u32, bytes: Result<Vec<u8>, String>) {
        if self.tickets.get(&key) != Some(&ticket) {
            return;
        }
        self.tickets.remove(&key);
        let wait = self.previews.remove(&key).unwrap_or_default();
        let install =
            key.1 == self.platform
                && !matches!(
                    self.stream.state(key.0),
                    AssetLoadState::Loaded | AssetLoadState::GpuReady
                );
        let result = bytes.and_then(|bytes| {
            let uid = key.0.to_canonical();
            if wait.retain && editor_cache_texture_variant(uid.clone(), key.1, &bytes) < 0 {
                return Err(rt::with(|s| s.error.clone()));
            }
            if install {
                rt::with(|s| {
                    s.input_len = bytes.len();
                    s.input = bytes;
                });
                if editor_apply_cooked_asset(uid) < 0 {
                    return Err(rt::with(|s| s.error.clone()));
                }
                self.enqueue_output()?;
            }
            Ok(())
        });
        if install {
            if let Err(e) = &result {
                rt::with(|s| s.app.dispatch(AssetCommand::Failed(key.0, e.clone())));
                self.warning = Some(format!("{} · {e}", key.0));
                self.stream.fail(self.stream.generation(), key.0, e.clone());
            } else {
                self.stream.mark_loaded(key.0);
            }
        }
        let error = result.err();
        for id in wait.replies {
            self.replies.push((id, error.clone()));
        }
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;

    #[test]
    fn editor_stream_cancellation_discards_late_arrival() {
        let mut es = EditorStream::new("pc", 4);
        let uid = AssetUid::deterministic("editor.cancel", "distant_mesh");
        assert!(es.enqueue_uid(uid, Some(ResourceKind::Mesh)));
        let reads = es.take_reads();
        assert_eq!(reads.len(), 1);
        let (ticket, key) = reads[0].clone();
        assert_eq!(key.0, uid);

        // Cancel withdrawn request while in-flight.
        assert!(es.cancel_uid(uid));
        assert_eq!(es.stream.state(uid), &AssetLoadState::Missing);

        // Late arrival with cancelled ticket is silently dropped without error or state pollution.
        es.finish(key, ticket, Ok(vec![0, 1, 2, 3]));
        assert_eq!(es.stream.state(uid), &AssetLoadState::Missing);
        assert!(es.warning.is_none());
    }
}

#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    pub struct WebEditorStream(EditorStream);

    impl WebEditorStream {
        fn dispatch(&mut self) -> String {
            let reads = self.0.take_reads();
            let progress = self.0.status();
            let replies = self.0.take_replies();
            let cancelled = std::mem::take(&mut self.0.cancelled);
            json!({ "reads": reads, "progress": progress, "replies": replies, "cancelled": cancelled }).to_string()
        }
    }

    #[wasm_bindgen]
    impl WebEditorStream {
        #[wasm_bindgen(constructor)]
        pub fn new() -> Self {
            Self(EditorStream::new("web", 24))
        }

        pub fn sync(&mut self, reset: bool, changed: Vec<String>) -> Result<String, String> {
            let uids = changed
                .iter()
                .map(|uid| AssetUid::parse(uid).map_err(|e| e.0))
                .collect::<Result<Vec<_>, _>>()?;
            self.0.sync(reset, &uids)?;
            Ok(self.dispatch())
        }

        pub fn pump_play_scene(&mut self) -> Option<String> {
            self.0.pump_play_scene().then(|| self.dispatch())
        }

        pub fn cancel(&mut self, uid: String) -> Result<String, String> {
            let parsed = AssetUid::parse(&uid).map_err(|e| e.0)?;
            self.0.cancel_uid(parsed);
            Ok(self.dispatch())
        }

        pub fn preview(
            &mut self,
            id: u32,
            uid: String,
            platform: String,
            retain: bool,
        ) -> Result<String, String> {
            self.0.preview(
                id.into(),
                AssetUid::parse(&uid).map_err(|e| e.0)?,
                platform,
                retain,
            )?;
            Ok(self.dispatch())
        }

        pub fn finish(&mut self, ticket: u32, error: Option<String>) -> String {
            let key = self
                .0
                .tickets
                .iter()
                .find_map(|(key, &id)| (ticket == id).then(|| key.clone()));
            if let Some(key) = key {
                self.0.finish(
                    key,
                    ticket,
                    match error {
                        Some(err) => Err(err),
                        None => Ok(rt::take_input()),
                    },
                );
            }
            self.dispatch()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_material_requests_its_surface_with_a_cpu_lease_and_on_warm_reentry() {
        use falx_runtime::fileloader::material_v2::ResolvedMaterialV2;
        let uid = AssetUid::deterministic("test", "shader-material");
        let surface = AssetUid::deterministic("test", "shader");
        let mut stream = EditorStream::new("web", 4);
        let lease = rt::with(|s| {
            let mut mat = ResolvedMaterialV2::default_standard_lit();
            mat.shader_uid = surface;
            s.app.assets.upsert_material(uid, std::sync::Arc::new(mat));
            s.app.lifecycle.on_cpu_ready(uid, ResourceKind::Material, 1, 128);
            s.app.lifecycle.acquire_cpu_lease(uid, ResourceKind::Material, 0, false)
        });
        assert_eq!(stream.status()["shader_uids"], json!([surface]));
        rt::with(|s| s.app.lifecycle.release_lease(lease));
        assert!(stream.pump_play_scene());
        assert_eq!(stream.status()["shader_uids"], json!([]));
        let lease = rt::with(|s| {
            s.app.lifecycle.acquire_cpu_lease(uid, ResourceKind::Material, 0, false)
        });
        assert!(stream.pump_play_scene());
        assert!(stream.take_reads().is_empty());
        assert_eq!(stream.status()["shader_uids"], json!([surface]));
        rt::with(|s| s.app.lifecycle.release_lease(lease));
    }

    #[test]
    fn late_result_cannot_replace_a_reimported_asset() {
        let uid = AssetUid::deterministic("test", "texture");
        let mut s = EditorStream::new("pc", 1);
        s.stream.enqueue(uid, Some(ResourceKind::Texture));
        let (old, key) = s.take_reads().pop().unwrap();
        s.previews.entry(key.clone()).or_default().replies.push(17);
        s.cancel(Some(uid));
        assert_eq!(s.take_replies()[0].0, 17);
        s.stream.enqueue(uid, Some(ResourceKind::Texture));
        let (new, _) = s.take_reads().pop().unwrap();
        s.finish(key.clone(), old, Err("stale".into()));
        assert_eq!(s.stream.progress().loading, 1);
        assert!(s.warning.is_none());
        s.finish(key, new, Err("failed".into()));
        assert_eq!(s.stream.progress().failed, 1);
        assert!(s.stream.progress().is_settled());
    }
}
