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
                let mut asset = CookedAsset::decode_auto(&session.object(item)?)?;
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
    Asset(AssetUid, Box<CookedAsset>),
    RequiredFailed(AssetUid),
    Settled,
}

/// Dynamic runtime control command accepted by native and Android asset streaming workers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamCommand {
    LoadScene(AssetUid),
    Enqueue {
        uid: AssetUid,
        kind: Option<super::uid::ResourceKind>,
        required: bool,
    },
    Cancel(AssetUid),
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
            .flat_map(|row| row.startup_dependencies()),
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
            submit_read(&finished, move || (generation, ticket, uid, loader.read_asset(uid)));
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
                    for dep in scene.entities.iter().flat_map(|row| row.startup_dependencies()) {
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
                if tx.send(StreamMessage::Asset(uid, Box::new(asset))).is_err() {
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

/// Streams initial roots and serves dynamic `StreamCommand`s (including in-flight cancellation).
pub fn stream_package_with_commands(
    scene: SceneAsset,
    extra_roots: Vec<AssetUid>,
    loader: NativeSource,
    stop: &AtomicBool,
    cmd_rx: mpsc::Receiver<StreamCommand>,
    tx: mpsc::SyncSender<StreamMessage>,
) -> Result<()> {
    stream_root_asset_with_commands(
        CookedAsset::Scene(scene),
        extra_roots,
        loader,
        stop,
        cmd_rx,
        tx,
    )
}

/// Streams persistent `Section 0` initial dependencies for a partitioned world and serves dynamic
/// `StreamCommand`s for Stage-2 `SectionAsset`s and Stage-3 per-LOD heavy assets.
pub fn stream_world_with_commands(
    persistent_section: super::cooked::SectionAsset,
    extra_roots: Vec<AssetUid>,
    loader: NativeSource,
    stop: &AtomicBool,
    cmd_rx: mpsc::Receiver<StreamCommand>,
    tx: mpsc::SyncSender<StreamMessage>,
) -> Result<()> {
    stream_root_asset_with_commands(
        CookedAsset::Section(persistent_section),
        extra_roots,
        loader,
        stop,
        cmd_rx,
        tx,
    )
}

fn stream_root_asset_with_commands(
    root_asset: CookedAsset,
    extra_roots: Vec<AssetUid>,
    loader: NativeSource,
    stop: &AtomicBool,
    cmd_rx: mpsc::Receiver<StreamCommand>,
    tx: mpsc::SyncSender<StreamMessage>,
) -> Result<()> {
    let mut pending_release = match &loader {
        NativeSource::Release(session) => Some(session.clone()),
        _ => None,
    };
    let mut required: std::collections::HashSet<_> = extra_roots.iter().copied().collect();
    match &root_asset {
        CookedAsset::Scene(scene) => {
            required.extend(
                scene
                    .entities
                    .iter()
                    .flat_map(|row| row.startup_dependencies()),
            );
        }
        CookedAsset::Section(section) => {
            required.extend(
                section
                    .entities
                    .iter()
                    .flat_map(|row| row.startup_dependencies()),
            );
        }
        _ => {}
    }
    let policy = LoadAllAsyncPolicy::default();
    let loader = Arc::new(loader);
    let (finished, ready) = mpsc::channel();
    let mut stream = AsyncAssetStreamer::new(policy);
    for &u in &required {
        stream.mark_required(u);
    }
    match &root_asset {
        CookedAsset::Section(section) if section.section_id.is_persistent() => {
            for row in &section.entities {
                for (dep_uid, dep_kind) in row.initial_stream_dependencies() {
                    stream.enqueue(dep_uid, Some(dep_kind));
                }
            }
        }
        other => {
            let _ = stream.enqueue_dependencies(other);
        }
    }
    for uid in extra_roots {
        if !uid.is_nil() {
            stream.enqueue_required(uid, None);
        }
    }
    let mut pending = 0usize;
    let mut initial_settled = false;
    let mut had_required_failure = false;

    let apply_cmd = |cmd: StreamCommand,
                     stream: &mut AsyncAssetStreamer<LoadAllAsyncPolicy>,
                     required: &mut std::collections::HashSet<AssetUid>| {
        match cmd {
            StreamCommand::LoadScene(uid) if !uid.is_nil() => {
                required.insert(uid);
                stream.enqueue_required(uid, Some(super::uid::ResourceKind::Scene));
            }
            StreamCommand::Enqueue {
                uid,
                kind,
                required: is_req,
            } if !uid.is_nil() => {
                if is_req {
                    required.insert(uid);
                    stream.enqueue_required(uid, kind);
                } else {
                    stream.enqueue(uid, kind);
                }
            }
            StreamCommand::Cancel(uid) => {
                required.remove(&uid);
                let _ = stream.cancel(uid);
            }
            _ => {}
        }
    };

    while !stop.load(Ordering::Acquire) {
        while let Ok(cmd) = cmd_rx.try_recv() {
            apply_cmd(cmd, &mut stream, &mut required);
        }
        for (generation, ticket, uid) in stream.next_batch_with_tickets() {
            let loader = loader.clone();
            submit_read(&finished, move || (generation, ticket, uid, loader.read_asset(uid)));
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
            match cmd_rx.recv_timeout(std::time::Duration::from_millis(25)) {
                Ok(cmd) => {
                    apply_cmd(cmd, &mut stream, &mut required);
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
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
                    for dep in scene.entities.iter().flat_map(|row| row.startup_dependencies()) {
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
                if tx.send(StreamMessage::Asset(uid, Box::new(asset))).is_err() {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
