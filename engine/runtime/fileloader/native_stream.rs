//! Native stream workers never touch the renderer or the session's asset store.
//! Both the package player and the editor admit work through AsyncAssetStreamer.
use super::{
    cooked::{CookedAsset, SceneAsset},
    mount::MultiMountLoader,
    streamer::{AsyncAssetStreamer, LoadAllAsyncPolicy},
    uid::AssetUid,
};
use crate::foundation::worker_pool::WorkerPool;
use crate::{
    filesystem::ready,
    foundation::{Error, Result, log},
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};

pub enum NativeSource {
    Local(MultiMountLoader),
    Cloud(Box<super::cloud::CloudSource>),
    Release(std::sync::Arc<super::release::Session>),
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
                Some(Self::Release(std::sync::Arc::new(session))),
            ));
        }
        let (boot, _) = super::cloud::BoundServer::open(None, bytes, target)?;
        Ok((boot, None))
    }

    pub fn startup_library(&self, embedded: Option<&[u8]>) -> Result<super::shader::ShaderLibrary> {
        use super::shader::ShaderLibrary;
        if let Self::Release(session) = self {
            let data = session.object(&session.manifest.shaders)?;
            return ShaderLibrary::decode(&data);
        }
        ShaderLibrary::decode(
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
            Self::Cloud(_) | Self::Release(_) => std::thread::scope(|scope| {
                scope
                    .spawn(|| self.load(uid))
                    .join()
                    .map_err(|_| Error("entry worker stopped".into()))?
            }),
        }
    }
}

pub enum StreamMessage {
    Asset(AssetUid, Box<CookedAsset>),
    RequiredFailed(AssetUid),
    Settled,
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
    let readers = WorkerPool::start("AssetIO", policy.max_in_flight, move |(generation, uid)| {
        crate::profile_scope!(crate::profiler::MODULE_CPU, "AssetIO::LoadSingle");
        (generation, uid, loader.load(uid))
    })?;
    let mut stream = AsyncAssetStreamer::new(policy);
    stream.enqueue_dependencies(&CookedAsset::Scene(scene));
    for uid in extra_roots {
        if !uid.is_nil() {
            stream.enqueue(uid, None);
        }
    }
    let mut pending = 0usize;
    let mut initial_settled = false;
    while !stop.load(Ordering::Acquire) {
        if let Some(rx) = &req_rx {
            while let Ok(uid) = rx.try_recv() {
                if !uid.is_nil() {
                    required.insert(uid);
                    stream.enqueue(uid, Some(super::uid::ResourceKind::Scene));
                }
            }
        }
        for task in stream.next_batch() {
            readers.submit(task)?;
            pending += 1;
        }
        if pending == 0 {
            if !initial_settled {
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
                        stream.enqueue(uid, Some(super::uid::ResourceKind::Scene));
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        // Keep shutdown responsive even while a worker is waiting on a remote asset.
        let (generation, uid, result) = match readers
            .ready
            .recv_timeout(std::time::Duration::from_millis(50))
        {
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
                    required.extend(
                        scene
                            .entities
                            .iter()
                            .flat_map(|row| row.startup_dependencies()),
                    );
                } else if let CookedAsset::UiLayout(layout) = &asset {
                    required.extend(layout.dependencies());
                }
                stream.complete(generation, uid, &asset);
                if tx.send(StreamMessage::Asset(uid, Box::new(asset))).is_err() {
                    break;
                }
            }
            Err(e) => {
                log::warn!(target: "falx::stream", "async asset {uid} failed: {e}");
                if required.contains(&uid) {
                    pending_release = None;
                }
                stream.fail(generation, uid, e.0);
                if required.contains(&uid) && tx.send(StreamMessage::RequiredFailed(uid)).is_err() {
                    break;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    #[test]
    fn a_blocked_read_does_not_block_the_next_asset() {
        let (release, wait) = mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let pool = WorkerPool::start("AssetIO", 2, move |id: u32| {
            if id == 1 {
                wait.lock().unwrap().recv().unwrap()
            }
            id
        })
        .unwrap();
        pool.submit(1).unwrap();
        pool.submit(2).unwrap();
        assert_eq!(
            pool.ready
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap(),
            2
        );
        release.send(()).unwrap();
        assert_eq!(pool.ready.recv().unwrap(), 1);
    }
}
