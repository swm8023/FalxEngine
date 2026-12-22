use super::{Error, Result};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
};

/// Separate queues for I/O and GPU compilation prevent either class of work
/// starving the other. The client controls admission. A bounded result queue
/// puts backpressure on workers if a scene changes or consumption pauses.
pub struct WorkerPool<J, T> {
    jobs: mpsc::Sender<J>,
    pub ready: mpsc::Receiver<T>,
}

impl<J: Send + 'static, T: Send + 'static> WorkerPool<J, T> {
    pub fn start(
        name: &'static str,
        count: usize,
        load: impl Fn(J) -> T + Send + Sync + 'static,
    ) -> Result<Self> {
        let count = count.max(1);
        let (jobs, requests) = mpsc::channel();
        let requests = Arc::new(Mutex::new(requests));
        let (tx, ready) = mpsc::sync_channel(count);
        let load = Arc::new(load);
        for i in 0..count {
            let (rx, tx, load) = (requests.clone(), tx.clone(), load.clone());
            thread::Builder::new()
                .name(format!("{name}-{i}"))
                .spawn(move || {
                    crate::profile_thread!(name);
                    loop {
                        let job = rx.lock().unwrap().recv();
                        let Ok(job) = job else { break };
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
            .map_err(|_| Error("background workers stopped".into()))
    }
}
