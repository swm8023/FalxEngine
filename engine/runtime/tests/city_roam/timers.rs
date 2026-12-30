//! Compiled only into the disposable ECS Monitor build by cell-layout-benchmark.ps1.
//! Inclusive wall clocks. In v7 INSTALL_MODELS contains MODEL_REMAP. A missing
//! call has no measurement and must not be reported as a zero-duration stage.
use std::{
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Instant,
};

pub struct Counter {
    calls: AtomicU64,
    ns: AtomicU64,
}

pub struct Scope(&'static Counter, Instant);

impl Counter {
    const fn new() -> Self {
        Self {
            calls: AtomicU64::new(0),
            ns: AtomicU64::new(0),
        }
    }

    pub fn start(&'static self) -> Scope {
        Scope(self, Instant::now())
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let elapsed = self.1.elapsed();
        self.0.ns.fetch_add(elapsed.as_nanos() as u64, Relaxed);
        self.0.calls.fetch_add(1, Relaxed);
    }
}

pub static MODEL_REMAP: Counter = Counter::new();
pub static PROPAGATE: Counter = Counter::new();
pub static UNMOUNT: Counter = Counter::new();
pub static ATTACH: Counter = Counter::new();
pub static WRITE_BATCH: Counter = Counter::new();
pub static INSTALL_MODELS: Counter = Counter::new();

const STAGES: [(&str, &Counter); 6] = [
    ("model_remap", &MODEL_REMAP),
    ("propagate", &PROPAGATE),
    ("unmount_siblings", &UNMOUNT),
    ("attach_ordered", &ATTACH),
    ("spawn_next", &WRITE_BATCH),
    ("install_models", &INSTALL_MODELS),
];

pub fn reset() {
    for (_, counter) in STAGES {
        counter.calls.store(0, Relaxed);
        counter.ns.store(0, Relaxed);
    }
}

pub fn report() {
    for (name, counter) in STAGES {
        let calls = counter.calls.load(Relaxed);
        if calls > 0 {
            let ns = counter.ns.load(Relaxed);
            println!("stage/{name} calls={calls} ns={ns}");
        }
    }
}
