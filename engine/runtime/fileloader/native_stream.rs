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
    foundation::{Error, Result, log},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

/// The stream limits outstanding requests. A bounded completion channel also
/// applies backpressure when a scene is replaced with old reads still running.
pub struct AssetWorkers<J, T> {
    jobs: mpsc::Sender<J>,
    pub ready: mpsc::Receiver<T>,
}

impl<J: Send + 'static, T: Send + 'static> AssetWorkers<J, T> {
    pub fn start(count: usize, load: impl Fn(J) -> T + Send + Sync + 'static) -> Result<Self> {
        let count = count.max(1);
        let (jobs, requests) = mpsc::channel();
        let requests = Arc::new(Mutex::new(requests));
        let (tx, ready) = mpsc::sync_channel(count);
        let load = Arc::new(load);
        for i in 0..count {
            let (rx, tx, load) = (requests.clone(), tx.clone(), load.clone());
            thread::Builder::new()
                .name(format!("AssetIO-{i}"))
                .spawn(move || {
                    crate::profile_thread!("AssetIO");
                    loop {
                        let job = rx.lock().unwrap().recv();
                        let Ok(job) = job else { break };
                        crate::profile_scope!(crate::profiler::MODULE_CPU, "AssetIO::LoadSingle");
                        if tx.send(load(job)).is_err() {
                            break;
                        }
                    }
                })?;
        }
        Ok(Self { jobs, ready })
    }

    pub fn submit(&self, job: J) -> Result<()> {
        self.jobs
            .send(job)
            .map_err(|_| Error("asset workers stopped".into()))
    }
}

pub enum StreamMessage {
    Asset(AssetUid, Box<CookedAsset>),
    Settled,
}

pub fn stream_package(
    scene: SceneAsset,
    loader: MultiMountLoader,
    stop: &AtomicBool,
    tx: mpsc::SyncSender<StreamMessage>,
) -> Result<()> {
    let policy = LoadAllAsyncPolicy::default();
    let readers = AssetWorkers::start(policy.max_in_flight, move |(generation, uid)| {
        (generation, uid, ready(loader.load_single(uid)))
    })?;
    let mut stream = AsyncAssetStreamer::new(policy);
    stream.enqueue_dependencies(&CookedAsset::Scene(scene));
    let mut pending = 0;
    while !stop.load(Ordering::Acquire) {
        for task in stream.next_batch() {
            readers.submit(task)?;
            pending += 1;
        }
        if pending == 0 {
            let _ = tx.send(StreamMessage::Settled);
            break;
        }
        let (generation, uid, result) = readers
            .ready
            .recv()
            .map_err(|_| Error("asset workers disconnected".into()))?;
        pending -= 1;
        match result {
            Ok(asset) => {
                stream.complete(generation, uid, &asset);
                if tx.send(StreamMessage::Asset(uid, Box::new(asset))).is_err() {
                    break;
                }
            }
            Err(e) => {
                log::warn!(target: "falx::stream", "async asset {uid} failed: {e}");
                stream.fail(generation, uid, e.0);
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
        let wait = Mutex::new(wait);
        let pool = AssetWorkers::start(2, move |id: u32| {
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
