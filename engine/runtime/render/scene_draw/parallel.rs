//! Lightweight zero-dependency parallel executor backed by a persistent stdlib worker pool.
//!
//! On native targets, spawns reusable background worker threads once per `ParallelRunner`
//! (with the calling thread participating directly as worker 0), avoiding per-frame OS thread
//! creation/destruction overhead while guaranteeing deterministic ascending output order.
//! On `wasm32`, runs sequentially through the exact same interface without `Send`/`Sync` bounds.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
pub trait ParallelSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send> ParallelSend for T {}

#[cfg(target_arch = "wasm32")]
pub trait ParallelSend {}
#[cfg(target_arch = "wasm32")]
impl<T> ParallelSend for T {}

#[cfg(not(target_arch = "wasm32"))]
pub trait ParallelSync: Sync {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Sync> ParallelSync for T {}

#[cfg(target_arch = "wasm32")]
pub trait ParallelSync {}
#[cfg(target_arch = "wasm32")]
impl<T> ParallelSync for T {}

#[cfg(not(target_arch = "wasm32"))]
mod pool {
    use std::any::Any;
    use std::cell::UnsafeCell;
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
    use std::sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use std::thread::{self, JoinHandle};

    struct Dispatch {
        job: *const (dyn Fn(usize) + Sync),
        task_count: usize,
        next_task: AtomicUsize,
        panicked: Mutex<Option<Box<dyn Any + Send>>>,
    }

    // SAFETY: `job` points to a `Sync` closure alive on the calling thread's stack
    // strictly until all active worker threads finish executing and `active_workers == 0`.
    unsafe impl Send for Dispatch {}
    unsafe impl Sync for Dispatch {}

    struct PoolState {
        shutdown: bool,
        generation: u64,
        active: Option<Arc<Dispatch>>,
        active_workers: usize,
    }

    struct PoolShared {
        dispatch_lock: Mutex<()>,
        state: Mutex<PoolState>,
        wake_workers: Condvar,
        done_cv: Condvar,
    }

    pub(super) struct ThreadPool {
        shared: Arc<PoolShared>,
        workers: Vec<JoinHandle<()>>,
    }

    impl std::fmt::Debug for ThreadPool {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("ThreadPool")
                .field("background_workers", &self.workers.len())
                .finish()
        }
    }

    impl ThreadPool {
        pub(super) fn new(background_workers: usize) -> Self {
            let shared = Arc::new(PoolShared {
                dispatch_lock: Mutex::new(()),
                state: Mutex::new(PoolState {
                    shutdown: false,
                    generation: 0,
                    active: None,
                    active_workers: 0,
                }),
                wake_workers: Condvar::new(),
                done_cv: Condvar::new(),
            });

            let mut workers = Vec::with_capacity(background_workers);
            for i in 0..background_workers {
                let s = Arc::clone(&shared);
                let handle = thread::Builder::new()
                    .name(format!("falx-scene-worker-{i}"))
                    .spawn(move || worker_loop(&s))
                    .expect("spawn falx scene worker");
                workers.push(handle);
            }
            Self { shared, workers }
        }

        pub(super) fn scope_run(&self, task_count: usize, f: &(dyn Fn(usize) + Sync)) {
            if task_count == 0 {
                return;
            }
            let _serial = self.shared.dispatch_lock.lock().unwrap();

            // SAFETY: Lifetime erasure from `'_` to `'static` is strictly bounded by
            // `FinishGuard`, which clears `active` and blocks until `active_workers == 0`
            // before `scope_run` can return (both normally and during panic unwinding).
            let erased_job: *const (dyn Fn(usize) + Sync) =
                unsafe { std::mem::transmute::<&(dyn Fn(usize) + Sync), &'static (dyn Fn(usize) + Sync)>(f) };

            let dispatch = Arc::new(Dispatch {
                job: erased_job,
                task_count,
                next_task: AtomicUsize::new(0),
                panicked: Mutex::new(None),
            });

            {
                let mut st = self.shared.state.lock().unwrap();
                st.generation = st.generation.wrapping_add(1);
                st.active = Some(Arc::clone(&dispatch));
                self.shared.wake_workers.notify_all();
            }

            struct FinishGuard<'a> {
                shared: &'a PoolShared,
            }
            impl Drop for FinishGuard<'_> {
                fn drop(&mut self) {
                    let mut st = self.shared.state.lock().unwrap();
                    st.active = None;
                    while st.active_workers > 0 {
                        st = self.shared.done_cv.wait(st).unwrap();
                    }
                }
            }
            let _guard = FinishGuard {
                shared: &self.shared,
            };

            // Calling thread participates directly as worker 0.
            run_dispatch(&dispatch);

            // Drop guard clears `active` and waits for all background workers to finish.
            drop(_guard);

            if let Some(payload) = dispatch.panicked.lock().unwrap().take() {
                resume_unwind(payload);
            }
        }
    }

    impl Drop for ThreadPool {
        fn drop(&mut self) {
            {
                let mut st = self.shared.state.lock().unwrap();
                st.shutdown = true;
                st.active = None;
                self.shared.wake_workers.notify_all();
            }
            for handle in self.workers.drain(..) {
                let _ = handle.join();
            }
        }
    }

    fn run_dispatch(dispatch: &Dispatch) {
        loop {
            let idx = dispatch.next_task.fetch_add(1, Ordering::Relaxed);
            if idx >= dispatch.task_count {
                break;
            }
            let res = catch_unwind(AssertUnwindSafe(|| unsafe {
                (*dispatch.job)(idx);
            }));
            if let Err(payload) = res {
                let mut slot = dispatch.panicked.lock().unwrap();
                if slot.is_none() {
                    *slot = Some(payload);
                }
                // Stop claiming further tasks on panic.
                dispatch
                    .next_task
                    .store(dispatch.task_count, Ordering::Relaxed);
                break;
            }
        }
    }

    fn worker_loop(shared: &PoolShared) {
        let mut seen_gen = 0u64;
        loop {
            let dispatch = {
                let mut st = shared.state.lock().unwrap();
                loop {
                    if st.shutdown {
                        return;
                    }
                    if st.generation != seen_gen
                        && let Some(active) = st.active.as_ref().cloned()
                    {
                        seen_gen = st.generation;
                        st.active_workers += 1;
                        break active;
                    }
                    st = shared.wake_workers.wait(st).unwrap();
                }
            };

            run_dispatch(&dispatch);

            let mut st = shared.state.lock().unwrap();
            st.active_workers -= 1;
            if st.active_workers == 0 {
                shared.done_cv.notify_all();
            }
        }
    }

    /// Disjoint-slot output container allowing each unique task index `0..len` to write its own slot.
    pub(super) struct SlotVec<T> {
        slots: Vec<UnsafeCell<Option<T>>>,
    }

    unsafe impl<T: Send> Sync for SlotVec<T> {}

    impl<T> SlotVec<T> {
        pub(super) fn new(len: usize) -> Self {
            let mut slots = Vec::with_capacity(len);
            for _ in 0..len {
                slots.push(UnsafeCell::new(None));
            }
            Self { slots }
        }

        /// # Safety
        /// Caller must ensure `index < len` and each `index` is written at most once across threads.
        pub(super) unsafe fn write(&self, index: usize, value: T) {
            unsafe {
                *self.slots[index].get() = Some(value);
            }
        }

        pub(super) fn into_vec(self) -> Vec<T> {
            self.slots
                .into_iter()
                .map(|cell| cell.into_inner().expect("parallel task slot populated"))
                .collect()
        }
    }
}

/// Threshold-gated deterministic parallel runner backed by a reusable native thread pool.
#[derive(Clone, Debug)]
pub struct ParallelRunner {
    max_threads: usize,
    force_sequential: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pool: Option<Arc<pool::ThreadPool>>,
}

impl Default for ParallelRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl ParallelRunner {
    pub fn new() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        let max_threads = std::thread::available_parallelism()
            .map(|n| n.get().min(8))
            .unwrap_or(1);
        #[cfg(target_arch = "wasm32")]
        let max_threads = 1;
        Self::with_max_threads(max_threads)
    }

    pub fn sequential() -> Self {
        Self {
            max_threads: 1,
            force_sequential: true,
            #[cfg(not(target_arch = "wasm32"))]
            pool: None,
        }
    }

    pub fn with_max_threads(max_threads: usize) -> Self {
        let clamped = max_threads.max(1);
        #[cfg(not(target_arch = "wasm32"))]
        let pool = (clamped > 1).then(|| Arc::new(pool::ThreadPool::new(clamped - 1)));
        Self {
            max_threads: clamped,
            force_sequential: clamped <= 1,
            #[cfg(not(target_arch = "wasm32"))]
            pool,
        }
    }

    /// Returns the number of workers to use for `item_count` items given `threshold`.
    pub fn worker_count(&self, item_count: usize, threshold: usize) -> usize {
        if self.force_sequential || self.max_threads <= 1 || item_count < threshold.max(2) {
            return 1;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = item_count;
            1
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            item_count.min(self.max_threads)
        }
    }

    /// Maps each `(index, &item)` in `items` and returns results in exact `0..items.len()` order.
    pub fn map_indexed<T, R, F>(&self, items: &[T], threshold: usize, f: F) -> Vec<R>
    where
        T: ParallelSync,
        R: ParallelSend,
        F: Fn(usize, &T) -> R + ParallelSync,
    {
        let workers = self.worker_count(items.len(), threshold);
        if workers <= 1 {
            return items
                .iter()
                .enumerate()
                .map(|(i, item)| f(i, item))
                .collect();
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(pool) = self.pool.as_ref() else {
                return items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| f(i, item))
                    .collect();
            };
            let chunk_size = items.len().div_ceil(workers);
            let chunks: Vec<(usize, &[T])> = items
                .chunks(chunk_size)
                .enumerate()
                .map(|(ci, slice)| (ci * chunk_size, slice))
                .collect();
            let outputs = pool::SlotVec::<Vec<R>>::new(chunks.len());
            pool.scope_run(chunks.len(), &|chunk_idx| {
                let (base, slice) = chunks[chunk_idx];
                let part: Vec<R> = slice
                    .iter()
                    .enumerate()
                    .map(|(local, item)| f(base + local, item))
                    .collect();
                // SAFETY: each `chunk_idx` in `0..chunks.len()` is claimed at most once.
                unsafe { outputs.write(chunk_idx, part) };
            });
            let mut out = Vec::with_capacity(items.len());
            for mut part in outputs.into_vec() {
                out.append(&mut part);
            }
            out
        }
        #[cfg(target_arch = "wasm32")]
        {
            items
                .iter()
                .enumerate()
                .map(|(i, item)| f(i, item))
                .collect()
        }
    }

    /// Splits `items` into up to `worker_count` contiguous chunks, invokes `f(base_index, chunk)`
    /// per chunk, and returns chunk outputs in exact ascending chunk order.
    pub fn map_chunks<T, R, F>(&self, items: &[T], threshold: usize, f: F) -> Vec<R>
    where
        T: ParallelSync,
        R: ParallelSend,
        F: Fn(usize, &[T]) -> R + ParallelSync,
    {
        if items.is_empty() {
            return Vec::new();
        }
        let workers = self.worker_count(items.len(), threshold);
        if workers <= 1 {
            return vec![f(0, items)];
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(pool) = self.pool.as_ref() else {
                return vec![f(0, items)];
            };
            let chunk_size = items.len().div_ceil(workers);
            let chunks: Vec<(usize, &[T])> = items
                .chunks(chunk_size)
                .enumerate()
                .map(|(ci, slice)| (ci * chunk_size, slice))
                .collect();
            let outputs = pool::SlotVec::<R>::new(chunks.len());
            pool.scope_run(chunks.len(), &|chunk_idx| {
                let (base, slice) = chunks[chunk_idx];
                let res = f(base, slice);
                // SAFETY: each `chunk_idx` in `0..chunks.len()` is claimed at most once.
                unsafe { outputs.write(chunk_idx, res) };
            });
            outputs.into_vec()
        }
        #[cfg(target_arch = "wasm32")]
        {
            vec![f(0, items)]
        }
    }
}
