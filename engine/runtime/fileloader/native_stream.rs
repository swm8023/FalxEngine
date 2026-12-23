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
}

impl NativeSource {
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
        }
    }

    pub fn entry(&self, uid: AssetUid) -> Result<CookedAsset> {
        match self {
            Self::Local(_) => self.load(uid),
            Self::Cloud(_) => std::thread::scope(|scope| {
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

/// Streams `scene`'s dependency closure plus `extra_roots` (such as project-default scripts,
/// UI layouts, and fonts), emits `StreamMessage::Settled`, and optionally remains alive to
/// serve runtime `load_scene` UIDs sent over `req_rx` until disconnected or `stop` is set.
pub fn stream_package_with_requests(
    scene: SceneAsset,
    extra_roots: Vec<AssetUid>,
    loader: NativeSource,
    stop: &AtomicBool,
    req_rx: Option<mpsc::Receiver<AssetUid>>,
    tx: mpsc::SyncSender<StreamMessage>,
) -> Result<()> {
    let cloud = matches!(&loader, NativeSource::Cloud(_));
    let mut required: std::collections::HashSet<_> = extra_roots.iter().copied().collect();
    required.extend(scene.gameplay.game_mode);
    required.extend(scene.gameplay.initial_ui);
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
                    required.extend(scene.gameplay.game_mode);
                    required.extend(scene.gameplay.initial_ui);
                }
                stream.complete(generation, uid, &asset);
                if tx.send(StreamMessage::Asset(uid, Box::new(asset))).is_err() {
                    break;
                }
            }
            Err(e) => {
                log::warn!(target: "falx::stream", "async asset {uid} failed: {e}");
                stream.fail(generation, uid, e.0);
                if cloud
                    && required.contains(&uid)
                    && tx.send(StreamMessage::RequiredFailed(uid)).is_err()
                {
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
