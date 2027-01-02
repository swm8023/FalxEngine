//! Native stream workers never touch the renderer or the session's asset store.
//! Both the package player and the editor admit work through AsyncAssetStreamer.
use super::{
    cooked::{CookedAsset, SceneAsset},
    mount::MultiMountLoader,
    streamer::{AsyncAssetStreamer, LoadAllAsyncPolicy},
    uid::AssetUid,
};
use crate::{
    filesystem::ready,
    foundation::{Error, Result, log, tasks::IoTaskPool},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

pub enum NativeSource {
    Local(MultiMountLoader),
    Cloud(Box<super::cloud::CloudSource>),
    Release(Arc<super::release::Session>),
}

impl NativeSource {
    /// Resolve the release once. The same session serves the entry and every later map.
    pub fn bootstrap(
        config: Option<&str>,
        bytes: Option<&[u8]>,
        target: &str,
        cache: Option<std::path::PathBuf>,
    ) -> Result<(Option<super::cooked::BootManifest>, Option<Self>)> {
        if let Some(config) = config {
            let root = cache.ok_or_else(|| Error("no private cloud cache directory".into()))?;
            let raw = bytes.ok_or_else(|| Error("missing bound cloud ticket".into()))?;
            let player = super::release::Player::new(config, raw, target, root)?;
            let session = player.start()?;
            // PlayConfig captures the project factory before the shader library
            // is loaded. Install it on this thread before returning the manifest.
            #[cfg(feature = "remote-gameplay")]
            crate::gameplay::bridge::install(&session)?;
            return Ok((
                Some(session.manifest.boot.clone()),
                Some(Self::Release(Arc::new(session))),
            ));
        }
        let (boot, _) = super::cloud::BoundServer::open(None, bytes, target)?;
        Ok((boot, None))
    }

    pub fn startup_library(
        &self,
        embedded: Option<&[u8]>,
    ) -> Result<super::shader_v2::ShaderLibraryV2> {
        use super::shader_v2::ShaderLibraryV2;
        if let Self::Release(session) = self {
            let data = session.object(&session.manifest.shaders)?;
            return ShaderLibraryV2::decode(&data);
        }
        ShaderLibraryV2::decode(
            embedded.ok_or_else(|| Error("missing embedded shader library".into()))?,
        )
    }

    pub fn new(
        mounts: MultiMountLoader,
        server: Option<super::cloud::BoundServer>,
        root: Option<std::path::PathBuf>,
    ) -> Self {
        match server {
            Some(server) => Self::Cloud(Box::new(super::cloud::CloudSource::new(server, root))),
            None => Self::Local(mounts),
        }
    }

    fn load(&self, uid: AssetUid) -> Result<CookedAsset> {
        match self {
            Self::Local(mounts) => ready(mounts.load_single(uid)),
            Self::Cloud(cloud) => cloud.load(uid),
            Self::Release(session) => {
                let item = session
                    .manifest
                    .assets
                    .get(&uid)
                    .ok_or_else(|| Error(format!("asset {uid} absent from release")))?;
                let mut asset = CookedAsset::decode_auto(&session.object(item)?)?.check_uid(uid)?;
                if let CookedAsset::Scene(scene) = &mut asset {
                    let boot = &session.manifest.boot;
                    scene.post_process = boot.cloud.as_ref().unwrap().post_process;
                    scene.lighting_path = boot.lighting_path.unwrap_or_default();
                }
                Ok(asset)
            }
        }
    }

    pub fn entry(&self, uid: AssetUid) -> Result<CookedAsset> {
        match self {
            Self::Local(_) => self.load(uid),
            Self::Cloud(_) | Self::Release(_) => IoTaskPool::get()
                .scope_with_executor(false, None, |scope| {
                    scope.spawn(async move { self.read_asset(uid) });
                })
                .pop()
                .expect("one entry read"),
        }
    }

    // Always send a completion, even if decoding panics. Otherwise the stream
    // would wait indefinitely with an occupied in-flight slot.
    fn read_asset(&self, uid: AssetUid) -> Result<CookedAsset> {
        crate::profile_scope!(crate::profiler::MODULE_CPU, "AssetIO::LoadSingle");
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.load(uid)))
            .unwrap_or_else(|_| Err(Error(format!("asset worker stopped reading {uid}"))))
    }
}

fn submit_read<T: Send + 'static>(tx: &mpsc::Sender<T>, read: impl FnOnce() -> T + Send + 'static) {
    let tx = tx.clone();
    IoTaskPool::get()
        .spawn(async move {
            let _ = tx.send(read());
        })
        .detach();
}

pub enum StreamMessage {
    Asset(AssetUid, Box<CookedAsset>, u64),
    RequiredFailed(AssetUid),
    ReadFailed(AssetUid, super::uid::ResourceKind, String, u64),
    Settled,
}

/// Native & Android share the same typed startup path. Opening a partitioned
/// entry reads only its manifest and persistent Cell. Other maps remain UIDs.
pub struct MountedScene {
    pub entry: EntryWorld,
    pub lighting_path: Option<crate::render::LightingPath>,
    pub library: super::shader_v2::ShaderLibraryV2,
    pub loader: NativeSource,
}

pub struct EntryWorld {
    uid: AssetUid,
    root: EntryRoot,
    boot: Option<super::cooked::BootManifest>,
    factory: Option<crate::gameplay::GameplayFactory>,
}

enum EntryRoot {
    Scene(SceneAsset),
    Partitioned(Box<(CookedAsset, CookedAsset)>),
}

impl MountedScene {
    pub fn open(
        loader: NativeSource,
        uid: AssetUid,
        boot: Option<super::cooked::BootManifest>,
        shaders: Option<&[u8]>,
    ) -> Result<Self> {
        let entry = EntryWorld::read(&loader, uid, boot)?;
        Ok(Self {
            lighting_path: entry.boot.as_ref().and_then(|b| b.lighting_path),
            library: loader.startup_library(shaders)?,
            entry,
            loader,
        })
    }
}

impl EntryWorld {
    fn read(
        loader: &NativeSource,
        uid: AssetUid,
        boot: Option<super::cooked::BootManifest>,
    ) -> Result<Self> {
        let root =
            if let Some(manifest_uid) = boot.as_ref().and_then(|b| b.world_manifests.get(&uid)) {
                let entry = loader.entry(*manifest_uid)?;
                let manifest = entry
                    .manifest()
                    .ok_or_else(|| Error(format!("expected world manifest {manifest_uid}")))?;
                if manifest.world_uid != uid {
                    return Err(Error("wrong entry map owner".into()));
                }
                let cell = loader.entry(manifest.persistent_cell)?;
                if cell.kind() != super::uid::ResourceKind::Cell {
                    return Err(Error(format!(
                        "expected persistent Cell {}",
                        manifest.persistent_cell
                    )));
                }
                EntryRoot::Partitioned(Box::new((entry, cell)))
            } else {
                let CookedAsset::Scene(scene) = loader.entry(uid)? else {
                    return Err(Error(format!("expected entry scene {uid}")));
                };
                EntryRoot::Scene(scene)
            };
        Ok(Self {
            uid,
            root,
            boot,
            factory: crate::gameplay::bridge::factory(),
        })
    }

    pub fn is_partitioned(&self) -> bool {
        matches!(self.root, EntryRoot::Partitioned(..))
    }

    pub fn lighting_path(&self) -> crate::render::LightingPath {
        match &self.root {
            EntryRoot::Scene(scene) => scene.lighting_path,
            EntryRoot::Partitioned(files) => files.0.manifest().unwrap().lighting_path,
        }
    }

    pub fn sun_cascades(&self) -> crate::render::SunCascades {
        self.boot
            .as_ref()
            .map(|b| b.sun_cascades)
            .unwrap_or_default()
    }

    pub fn window_config(&self) -> crate::window::WindowConfig {
        self.boot
            .as_ref()
            .map(|b| b.effective_window_config())
            .unwrap_or_default()
    }

    pub fn window_title(&self) -> &str {
        self.boot
            .as_ref()
            .map_or("Falx Game", |b| b.effective_window_title())
    }

    pub fn start(
        self,
        app: &mut crate::application::Application,
        width: u32,
        height: u32,
    ) -> Result<()> {
        app.dispatch(StartEntry(self, width, height))
    }
}

struct StartEntry(EntryWorld, u32, u32);
impl crate::application::WorldCommand for StartEntry {
    type Reply = Result<()>;
    fn apply(self, app: &mut crate::application::Application) -> Self::Reply {
        let StartEntry(entry, width, height) = self;
        if let Some(factory) = entry.factory {
            crate::gameplay::bridge::set_factory(Some(factory));
        }
        let mut config = crate::gameplay::PlayConfig::default();
        if let Some(boot) = entry.boot {
            let win_cfg = boot.effective_window_config();
            let win_title = boot.effective_window_title().to_owned();
            let mut ws = crate::window::WindowState::from_config(&win_cfg, &win_title);
            ws.dpi_scale = app.window_state().dpi_scale;
            ws.supported_present_modes = app.window_state().supported_present_modes.clone();
            ws.present_mode = app.window_state().present_mode;
            ws.safe_area_insets = app.window_state().safe_area_insets;
            ws.focused = app.window_state().focused;
            ws.minimized = app.window_state().minimized;
            ws.is_pie_embedded = app.window_state().is_pie_embedded;
            app.set_window_state(ws);
            if let Some(budget) = boot.streaming_budget {
                app.lifecycle.set_budget(budget);
            }
            for pipeline in app.pipelines.values_mut() {
                pipeline.max_lights = boot.max_lights;
                if let Some(size) = boot.shadow_map_size {
                    pipeline.shadow_map_size = size;
                }
            }
            for (scene, manifest) in boot.world_manifests {
                app.assets.register_world_manifest(scene, manifest);
            }
            config.world_id = crate::foundation::WorldId(1);
            config.default_font = boot.default_font;
            config.scenes = boot.scenes;
            config.ui_layouts = boot.ui_layouts;
        }
        match entry.root {
            EntryRoot::Scene(scene) => {
                app.assets.upsert_scene(entry.uid, Arc::new(scene.clone()));
                app.start_play_session(config, Some(entry.uid), &scene, width, height)
            }
            EntryRoot::Partitioned(files) => {
                let (manifest, cell) = *files;
                let uid = app
                    .assets
                    .manifest_for_scene(entry.uid)
                    .ok_or_else(|| Error("missing startup manifest registration".into()))?;
                let persistent = manifest.manifest().unwrap().persistent_cell;
                app.install_streamed_asset(uid, manifest);
                app.install_streamed_asset(persistent, cell);
                app.mount_cached_map(uid, Some(config), width, height)
            }
        }
    }
}

/// A single frame's request, cancellation, and eviction decisions. Empty
/// batches let the verification host wait for a complete round of reads.
pub type StreamCommand = Vec<crate::residency::LifecycleAction>;

impl StreamMessage {
    /// Returns a retry target only for a still-required read. An optional
    /// failure belongs to its binding and must not stop other requests.
    pub fn install(
        self,
        app: &mut crate::application::Application,
    ) -> Result<Option<(AssetUid, super::uid::ResourceKind)>> {
        app.dispatch(self)
    }
}

impl crate::application::WorldCommand for StreamMessage {
    type Reply = Result<Option<(AssetUid, super::uid::ResourceKind)>>;
    fn apply(self, app: &mut crate::application::Application) -> Self::Reply {
        use crate::residency::AssetResidencyState::{Fetching, Queued};
        let current = |entry: &crate::residency::AssetLifecycleEntry, request| matches!(entry.state, Queued{ticket,..} | Fetching{ticket} if ticket == request);
        match self {
            Self::Asset(uid, asset, request) => {
                if app
                    .lifecycle
                    .entry(uid, asset.kind())
                    .is_some_and(|e| current(e, request))
                {
                    app.install_streamed_asset(uid, *asset);
                }
            }
            Self::ReadFailed(uid, kind, message, request) => {
                if let Some(entry) = app
                    .lifecycle
                    .entry(uid, kind)
                    .filter(|e| current(e, request))
                {
                    let required = entry.required;
                    app.lifecycle.on_failed(uid, kind, message, required);
                    if required {
                        return Ok(Some((uid, kind)));
                    }
                }
            }
            Self::RequiredFailed(uid) => {
                return Err(Error(format!("required asset {uid} unavailable")));
            }
            Self::Settled => {}
        }
        Ok(None)
    }
}

pub fn stream_package(
    scene: SceneAsset,
    loader: MultiMountLoader,
    stop: &AtomicBool,
    tx: mpsc::SyncSender<StreamMessage>,
) -> Result<()> {
    let (_req_tx, req_rx) = mpsc::channel();
    stream_package_with_requests(
        scene,
        Vec::new(),
        NativeSource::Local(loader),
        stop,
        Some(req_rx),
        tx,
    )
}

/// Streams `scene`'s dependency closure plus `extra_roots` (such as the project
/// default font), emits `StreamMessage::Settled`, and optionally remains alive to
/// serve runtime `load_scene` UIDs sent over `req_rx` until disconnected or `stop` is set.
pub fn stream_package_with_requests(
    scene: SceneAsset,
    extra_roots: Vec<AssetUid>,
    loader: NativeSource,
    stop: &AtomicBool,
    req_rx: Option<mpsc::Receiver<AssetUid>>,
    tx: mpsc::SyncSender<StreamMessage>,
) -> Result<()> {
    let mut pending_release = match &loader {
        NativeSource::Release(session) => Some(session.clone()),
        _ => None,
    };
    let mut required: std::collections::HashSet<_> = extra_roots.iter().copied().collect();
    required.extend(
        scene
            .entities
            .iter()
            .flat_map(|row| row.startup_dependencies_with_models(&scene.models)),
    );
    let policy = LoadAllAsyncPolicy::default();
    let loader = Arc::new(loader);
    // Admission remains bounded by next_batch. A closed session never blocks
    // a shared I/O worker or routes a late result to the next session.
    let (finished, ready) = mpsc::channel();
    let mut stream = AsyncAssetStreamer::new(policy);
    stream.enqueue_dependencies(&CookedAsset::Scene(scene));
    for uid in extra_roots {
        if !uid.is_nil() {
            stream.enqueue(uid, None);
        }
    }
    let mut pending = 0usize;
    let mut initial_settled = false;
    let mut had_required_failure = false;
    while !stop.load(Ordering::Acquire) {
        if let Some(rx) = &req_rx {
            while let Ok(uid) = rx.try_recv() {
                if !uid.is_nil() {
                    required.insert(uid);
                    stream.enqueue_required(uid, Some(super::uid::ResourceKind::Scene));
                }
            }
        }
        for (generation, ticket, uid) in stream.next_batch_with_tickets() {
            let loader = loader.clone();
            submit_read(&finished, move || {
                (generation, ticket, uid, loader.read_asset(uid))
            });
            pending += 1;
        }
        if pending == 0 {
            if !initial_settled && !had_required_failure && stream.progress().is_settled() {
                initial_settled = true;
                if let Some(session) = pending_release.take() {
                    session.activate()?;
                }
                let _ = tx.send(StreamMessage::Settled);
            }
            let Some(rx) = &req_rx else {
                break;
            };
            match rx.recv_timeout(std::time::Duration::from_millis(25)) {
                Ok(uid) => {
                    if !uid.is_nil() {
                        required.insert(uid);
                        stream.enqueue_required(uid, Some(super::uid::ResourceKind::Scene));
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        // Keep shutdown responsive even while a worker is waiting on a remote asset.
        let (generation, ticket, uid, result) =
            match ready.recv_timeout(std::time::Duration::from_millis(50)) {
                Ok(result) => result,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(Error("asset workers disconnected".into()));
                }
            };
        pending -= 1;
        match result {
            Ok(asset) => {
                if let CookedAsset::Scene(scene) = &asset {
                    for dep in scene
                        .entities
                        .iter()
                        .flat_map(|row| row.startup_dependencies_with_models(&scene.models))
                    {
                        required.insert(dep);
                        stream.mark_required(dep);
                    }
                } else if let CookedAsset::UiLayout(layout) = &asset {
                    for dep in layout.dependencies() {
                        required.insert(dep);
                        stream.mark_required(dep);
                    }
                }
                if !stream.complete_ticket(generation, ticket, uid, &asset) {
                    continue;
                }
                if tx
                    .send(StreamMessage::Asset(uid, Box::new(asset), 0))
                    .is_err()
                {
                    break;
                }
            }
            Err(e) => {
                log::warn!(target: "falx::stream", "async asset {uid} failed: {e}");
                if !stream.fail_ticket(generation, ticket, uid, e.0) {
                    continue;
                }
                if required.contains(&uid) {
                    had_required_failure = true;
                    pending_release = None;
                    if tx.send(StreamMessage::RequiredFailed(uid)).is_err() {
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Live sessions take requests only from ECS. Neither the boot scene nor a
/// streamed Cell, Mesh, or UI layout is permission to walk its package edges.
pub fn stream_root_asset_with_commands(
    loader: NativeSource,
    stop: &AtomicBool,
    cmd_rx: mpsc::Receiver<StreamCommand>,
    tx: mpsc::SyncSender<StreamMessage>,
) -> Result<()> {
    use crate::residency::LifecycleAction;
    use std::time::Duration;
    let mut pending_release = match &loader {
        NativeSource::Release(session) => Some(session.clone()),
        _ => None,
    };
    let loader = Arc::new(loader);
    let (finished, ready) = mpsc::channel();
    let mut stream = AsyncAssetStreamer::default();
    let mut kinds = std::collections::HashMap::new();
    let mut pending = 0usize;
    let mut dirty = false;
    let mut batch = None;
    while !stop.load(Ordering::Acquire) {
        for actions in batch.take().into_iter().chain(cmd_rx.try_iter()) {
            dirty = true;
            for action in actions {
                match action {
                    LifecycleAction::RequestLoad {
                        ticket: request,
                        uid,
                        kind,
                        priority,
                        required,
                    } => {
                        kinds.insert(uid, (kind, request));
                        stream.enqueue_demand(uid, kind, priority, required);
                    }
                    LifecycleAction::CancelLoad { uid, .. }
                    | LifecycleAction::EvictAsset { uid, .. } => {
                        // Also invalidate a completed ticket whose result is still
                        // in transit to a consumer that has since gone away.
                        stream.forget(uid);
                        kinds.remove(&uid);
                    }
                }
            }
        }
        for (generation, ticket, uid) in stream.next_batch_with_tickets() {
            let loader = loader.clone();
            submit_read(&finished, move || {
                (generation, ticket, uid, loader.read_asset(uid))
            });
            pending += 1;
        }
        if pending == 0 {
            if dirty {
                if stream.progress().is_settled()
                    && let Some(session) = pending_release.take()
                {
                    session.activate()?;
                }
                if tx.send(StreamMessage::Settled).is_err() {
                    break;
                }
                dirty = false;
            }
            match cmd_rx.recv_timeout(Duration::from_millis(25)) {
                Ok(commands) => batch = Some(commands),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            continue;
        }
        let (generation, ticket, uid, result) = match ready.recv_timeout(Duration::from_millis(10))
        {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error("asset workers disconnected".into()));
            }
        };
        pending -= 1;
        if stream.active_ticket(uid) != Some(ticket) {
            continue;
        }
        let Some((kind, request)) = kinds.remove(&uid) else {
            continue;
        };
        let message = match result.and_then(|asset| {
            if asset.kind() == kind {
                Ok(asset)
            } else {
                Err(Error(format!(
                    "asset {uid} has type {:?}, expected {kind:?}",
                    asset.kind()
                )))
            }
        }) {
            Ok(asset) => {
                if !stream.finish_read(generation, ticket, uid) {
                    continue;
                }
                StreamMessage::Asset(uid, Box::new(asset), request)
            }
            Err(error) => {
                if !stream.fail_ticket(generation, ticket, uid, error.0.clone()) {
                    continue;
                }
                log::warn!(target: "falx::stream", "asset {uid} failed: {error}");
                StreamMessage::ReadFailed(uid, kind, error.0, request)
            }
        };
        if tx.send(message).is_err() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    impl EntryWorld {
        /// In-memory player entry for the renderer startup tests. Exercise both
        /// the scene path and the production column-map mount without disk IO.
        pub(crate) fn test_player_entry(
            boot: Option<crate::fileloader::cooked::BootManifest>,
        ) -> Self {
            use crate::fileloader::world_format::{
                cell_codec::{MapEntry, Purpose, digest},
                columns::fixture,
            };
            let uid = boot.as_ref().map_or_else(
                || AssetUid::deterministic("test", "legacy"),
                |b| b.entry_scene,
            );
            let root = if boot
                .as_ref()
                .is_some_and(|b| b.world_manifests.contains_key(&uid))
            {
                let cell = AssetUid::deterministic("test", "persistent");
                let tree = AssetUid::deterministic("test", "hierarchy");
                let raw = fixture::encode(
                    uid,
                    cell,
                    &Default::default(),
                    &Default::default(),
                    Purpose::Play,
                )
                .unwrap();
                let map = MapEntry {
                    manifest: serde_json::from_value(serde_json::json!({
                        "world_uid": uid, "name": "CSM", "persistent_cell": cell,
                    }))
                    .unwrap(),
                    revision: "r1".into(),
                    platform: "pc".into(),
                    purpose: Purpose::Play,
                    hierarchy_uid: tree,
                    hashes: [(tree, digest(b"tree")), (cell, digest(&raw))].into(),
                };
                EntryRoot::Partitioned(Box::new((
                    CookedAsset::Map(Arc::new(map)),
                    CookedAsset::decode_auto(&raw).unwrap(),
                )))
            } else {
                EntryRoot::Scene(SceneAsset::default())
            };
            Self {
                uid,
                root,
                boot,
                factory: None,
            }
        }
    }

    #[test]
    fn light_budget_from_boot_reaches_the_play_camera() {
        use crate::fileloader::cooked::{
            BOOT_MANIFEST_VERSION, BootManifest, LightData, LightKind,
        };
        use crate::scene::{Light, Pose};

        let uid = AssetUid::deterministic("test", "light_budget");
        for limit in [Some(8), Some(16), Some(32), None] {
            let mut json = serde_json::json!({
                "version": BOOT_MANIFEST_VERSION, "entry_scene": uid,
            });
            if let Some(n) = limit {
                json["max_lights"] = n.into();
            }
            let boot = BootManifest::parse_json(&serde_json::to_vec(&json).unwrap()).unwrap();
            let entry = EntryWorld {
                uid,
                root: EntryRoot::Scene(SceneAsset::default()),
                boot: Some(boot),
                factory: None,
            };
            let mut app = crate::application::Application::default();
            entry.start(&mut app, 320, 240).unwrap();
            let world = app.worlds.get_mut(&app.active_world.unwrap()).unwrap();
            world
                .ecs
                .spawn((Pose::default(), Light(LightData::default())));
            for i in 0..40 {
                world.ecs.spawn((
                    Pose::default(),
                    Light(LightData {
                        kind: LightKind::Point,
                        intensity: (i + 1) as f32,
                        cast_shadow: i == 0 || i == 39,
                        ..Default::default()
                    }),
                ));
            }
            let frame = app.frame(0.).unwrap();
            let pass = &frame.pbr_passes[0];
            let n = limit.unwrap_or(32) as usize;
            assert_eq!(pass.lights.len(), 1 + n);
            let packed = crate::render::features::collect_lights(pass, 0.);
            assert!(packed.shadow_enabled);
            assert_eq!(packed.punctual.len(), n);
            assert_eq!(
                packed
                    .punctual
                    .iter()
                    .filter(|light| light.color_intensity[3] > 0.)
                    .map(|light| light.color_intensity[0])
                    .collect::<Vec<_>>(),
                [40.]
            );
            assert!(
                pass.lights
                    .iter()
                    .filter(|l| l.data.kind == LightKind::Point)
                    .all(|l| l.data.intensity > (40 - n) as f32)
            );
        }
    }

    #[test]
    fn a_cancelled_result_cannot_fail_a_new_request_for_the_same_uid() {
        use crate::application::Application;
        use crate::fileloader::uid::ResourceKind;
        use crate::residency::LifecycleAction;
        let mut app = Application::default();
        let uid = AssetUid::deterministic("test", "reentry");
        let kind = ResourceKind::Mesh;
        let begin = |app: &mut Application| {
            let lease = app.lifecycle.acquire_cpu_lease(uid, kind, 1, true);
            let ticket = app
                .drain_lifecycle_actions()
                .into_iter()
                .find_map(|a| match a {
                    LifecycleAction::RequestLoad { ticket, .. } => Some(ticket),
                    _ => None,
                })
                .unwrap();
            (lease, ticket)
        };
        let (lease, old) = begin(&mut app);
        app.lifecycle.release_lease(lease);
        let (_, new) = begin(&mut app);
        assert_ne!(old, new);
        let fail = |ticket| StreamMessage::ReadFailed(uid, kind, "network".into(), ticket);
        assert_eq!(fail(old).install(&mut app).unwrap(), None);
        assert!(app.lifecycle.entry(uid, kind).unwrap().state.is_in_flight());
        assert_eq!(fail(new).install(&mut app).unwrap(), Some((uid, kind)));
        assert!(!app.lifecycle.entry(uid, kind).unwrap().state.is_in_flight());
    }

    #[test]
    fn live_stream_loads_only_requested_mesh_and_can_reopen_it() {
        use crate::fileloader::mount::MemoryCookedMount;
        use crate::fileloader::uid::ResourceKind;
        let uid = AssetUid::deterministic("live", "tower");
        let material = AssetUid::deterministic("live", "overridden");
        let mut mesh = crate::scene::assets::fallback_cube_mesh();
        mesh.submeshes[0].default_material = Some(material);
        let mut memory = MemoryCookedMount::new("live");
        memory.upsert_cooked(uid, &CookedAsset::Mesh(mesh)).unwrap();
        memory
            .upsert_cooked(
                material,
                &CookedAsset::Material(
                    crate::fileloader::cooked::ResolvedMaterialV2::default_standard_lit(),
                ),
            )
            .unwrap();
        let mut loader = MultiMountLoader::default();
        loader.mount(0, Box::new(memory));
        let (commands, rx) = mpsc::channel();
        let (out, messages) = mpsc::sync_channel(8);
        use crate::residency::LifecycleAction;
        let request = LifecycleAction::RequestLoad {
            ticket: 1,
            uid,
            kind: ResourceKind::Mesh,
            priority: 2,
            required: false,
        };
        commands.send(vec![request.clone()]).unwrap();
        let worker = std::thread::spawn(move || {
            stream_root_asset_with_commands(
                NativeSource::Local(loader),
                &AtomicBool::new(false),
                rx,
                out,
            )
        });
        let receive = || {
            messages
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
        };
        assert!(matches!(receive(), StreamMessage::Asset(id, _, 1) if id == uid));
        assert!(
            matches!(receive(), StreamMessage::Settled),
            "an overridden default must not be read"
        );
        commands
            .send(vec![
                LifecycleAction::EvictAsset {
                    uid,
                    kind: ResourceKind::Mesh,
                },
                request,
            ])
            .unwrap();
        assert!(matches!(receive(), StreamMessage::Asset(id, _, 1) if id == uid));
        assert!(matches!(receive(), StreamMessage::Settled));
        let missing = AssetUid::deterministic("live", "missing");
        commands
            .send(vec![LifecycleAction::RequestLoad {
                ticket: 2,
                uid: missing,
                kind: ResourceKind::Texture,
                priority: 3,
                required: false,
            }])
            .unwrap();
        assert!(
            matches!(receive(), StreamMessage::ReadFailed(id, ResourceKind::Texture, _, 2) if id == missing)
        );
        drop(commands);
        worker.join().unwrap().unwrap();
    }

    #[test]
    fn a_blocked_read_does_not_block_the_next_asset() {
        let (release, wait) = mpsc::channel::<()>();
        let (tx, ready) = mpsc::channel();
        submit_read(&tx, move || {
            wait.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            1
        });
        submit_read(&tx, || 2);
        assert_eq!(
            ready
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap(),
            2
        );
        release.send(()).unwrap();
        assert_eq!(ready.recv().unwrap(), 1);
    }

    #[test]
    fn entry_world_transfers_gameplay_factory_to_game_thread() {
        fn dummy_factory(_name: &str) -> Option<Box<dyn crate::gameplay::GameplayHost>> {
            None
        }

        let prev = crate::gameplay::bridge::factory();
        crate::gameplay::bridge::set_factory(Some(dummy_factory));
        let entry = EntryWorld {
            uid: AssetUid::deterministic("test", "entry_factory"),
            root: EntryRoot::Scene(SceneAsset::default()),
            boot: None,
            factory: crate::gameplay::bridge::factory(),
        };
        crate::gameplay::bridge::set_factory(prev);

        std::thread::spawn(move || {
            assert!(crate::gameplay::bridge::factory().is_none());
            let mut app = crate::application::Application::default();
            entry.start(&mut app, 320, 240).unwrap();
            assert!(
                crate::gameplay::bridge::factory().is_some(),
                "EntryWorld::start must install captured gameplay factory on the Game thread"
            );
        })
        .join()
        .unwrap();
    }
}
