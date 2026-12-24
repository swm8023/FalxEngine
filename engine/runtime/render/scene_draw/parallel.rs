//! Ordered draw-list work shares the frame compute pool with ECS on native targets.
//! Web executes the same operations sequentially without Send or Sync bounds.

#[cfg(not(target_arch = "wasm32"))]
use crate::foundation::tasks::{ComputeTaskPool, TaskPool, TaskPoolBuilder};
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

#[derive(Clone, Debug)]
pub struct ParallelRunner {
    max_threads: usize,
    #[cfg(not(target_arch = "wasm32"))]
    dedicated: Option<Arc<TaskPool>>,
}

impl Default for ParallelRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl ParallelRunner {
    pub fn new() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        return Self {
            max_threads: ComputeTaskPool::get().thread_num(),
            dedicated: None,
        };
        #[cfg(target_arch = "wasm32")]
        Self::sequential()
    }

    pub fn sequential() -> Self {
        Self::with_max_threads(1)
    }

    /// Explicit thread limits use an isolated pool. The caller can also run a chunk.
    pub fn with_max_threads(max_threads: usize) -> Self {
        Self {
            max_threads: if cfg!(target_arch = "wasm32") {
                1
            } else {
                max_threads.max(1)
            },
            #[cfg(not(target_arch = "wasm32"))]
            dedicated: (max_threads > 1).then(|| {
                Arc::new(
                    TaskPoolBuilder::new()
                        .num_threads(max_threads - 1)
                        .thread_name("Draw".into())
                        .build(),
                )
            }),
        }
    }

    pub fn worker_count(&self, item_count: usize, threshold: usize) -> usize {
        if item_count < threshold.max(2) {
            1
        } else {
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
        if self.worker_count(items.len(), threshold) == 1 {
            return items
                .iter()
                .enumerate()
                .map(|(i, item)| f(i, item))
                .collect();
        }
        self.map_chunks(items, threshold, |base, chunk| {
            chunk
                .iter()
                .enumerate()
                .map(|(i, item)| f(base + i, item))
                .collect::<Vec<_>>()
        })
        .into_iter()
        .flatten()
        .collect()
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
            let pool = self
                .dedicated
                .as_deref()
                .unwrap_or_else(|| ComputeTaskPool::get());
            let chunk_size = items.len().div_ceil(workers);
            let f = &f;
            // Each task borrows its own slot so R can also borrow the input.
            let chunks = items.chunks(chunk_size);
            let mut slots: Vec<Option<R>> = (0..chunks.len()).map(|_| None).collect();
            pool.scope(|scope| {
                for (i, (slot, chunk)) in slots.iter_mut().zip(chunks).enumerate() {
                    scope.spawn(async move { *slot = Some(f(i * chunk_size, chunk)) });
                }
            });
            slots.into_iter().map(Option::unwrap).collect()
        }
        #[cfg(target_arch = "wasm32")]
        unreachable!("the Web runner always has one worker")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_results_borrow_input_in_order() {
        let data = (0..103).map(|i| i.to_string()).collect::<Vec<_>>();
        let runner = ParallelRunner::with_max_threads(4);
        let result = runner.map_indexed(&data, 2, |i, _| data[i].as_str());
        assert_eq!(result, data);
        assert!(
            runner
                .map_chunks::<String, _, _>(&[], 2, |_, _| 0)
                .is_empty()
        );
    }
}
