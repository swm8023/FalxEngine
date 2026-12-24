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
    while !stop.load(Ordering::Acquire) {
        if let Some(rx) = &req_rx {
            while let Ok(uid) = rx.try_recv() {
                if !uid.is_nil() {
                    required.insert(uid);
                    stream.enqueue(uid, Some(super::uid::ResourceKind::Scene));
                }
            }
        }
        for (generation, uid) in stream.next_batch() {
            let loader = loader.clone();
            submit_read(&finished, move || (generation, uid, loader.read_asset(uid)));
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
        let (generation, uid, result) =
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
