//! Lightweight zero-dependency parallel executor.
//!
//! On native targets, uses `std::thread::scope` only when the workload exceeds a caller-supplied
//! threshold, avoiding thread spawn overhead on small scenes. On `wasm32`, runs sequentially
//! through the exact same deterministic interface (allowing single-threaded `Rc` handles without
//! `Send`/`Sync` requirements).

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

/// Threshold-gated deterministic parallel runner.
#[derive(Clone, Copy, Debug)]
pub struct ParallelRunner {
    max_threads: usize,
    force_sequential: bool,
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
        Self {
            max_threads,
            force_sequential: false,
        }
    }

    pub fn sequential() -> Self {
        Self {
            max_threads: 1,
            force_sequential: true,
        }
    }

    pub fn with_max_threads(max_threads: usize) -> Self {
        let clamped = max_threads.max(1);
        Self {
            max_threads: clamped,
            force_sequential: clamped <= 1,
        }
    }

    /// Returns the number of workers to use for `item_count` items given `threshold`.
    pub fn worker_count(&self, item_count: usize, threshold: usize) -> usize {
        if self.force_sequential
            || self.max_threads <= 1
            || item_count < threshold.max(2)
        {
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
            let chunk_size = items.len().div_ceil(workers);
            let mut chunk_outputs: Vec<Vec<R>> = Vec::with_capacity(workers);
            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(workers);
                for (chunk_idx, slice) in items.chunks(chunk_size).enumerate() {
                    let base = chunk_idx * chunk_size;
                    let f_ref = &f;
                    handles.push(scope.spawn(move || {
                        slice
                            .iter()
                            .enumerate()
                            .map(|(local, item)| f_ref(base + local, item))
                            .collect::<Vec<R>>()
                    }));
                }
                for handle in handles {
                    chunk_outputs.push(handle.join().expect("parallel worker panicked"));
                }
            });
            let mut out = Vec::with_capacity(items.len());
            for mut part in chunk_outputs {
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
            let chunk_size = items.len().div_ceil(workers);
            let mut outputs = Vec::with_capacity(workers);
            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(workers);
                for (chunk_idx, slice) in items.chunks(chunk_size).enumerate() {
                    let base = chunk_idx * chunk_size;
                    let f_ref = &f;
                    handles.push(scope.spawn(move || f_ref(base, slice)));
                }
                for handle in handles {
                    outputs.push(handle.join().expect("parallel chunk worker panicked"));
                }
            });
            outputs
        }
        #[cfg(target_arch = "wasm32")]
        {
            vec![f(0, items)]
        }
    }
}
