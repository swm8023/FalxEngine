use super::{TaskPool, TaskPoolBuilder, available_parallelism};
use crate::platform::sync::OnceLock;
use core::ops::Deref;

macro_rules! taskpool {
    ($(#[$attr:meta])* ($static:ident, $type:ident, $name:literal, $threads:expr)) => {
        static $static: OnceLock<$type> = OnceLock::new();

        $(#[$attr])*
        #[derive(Debug)]
        pub struct $type(TaskPool);

        impl $type {
            #[doc = concat!(" Gets the global [`", stringify!($type), "`] instance, or initializes it with `f`.")]
            pub fn get_or_init(f: impl FnOnce() -> TaskPool) -> &'static Self {
                $static.get_or_init(|| Self(f()))
            }

            #[doc = concat!(" Attempts to get the global [`", stringify!($type), "`] instance, \
                or returns `None` if it is not initialized.")]
            pub fn try_get() -> Option<&'static Self> {
                $static.get()
            }

            /// Lazily creates the pool on first use. Call `get_or_init` first to override its defaults.
            pub fn get() -> &'static Self {
                Self::get_or_init(|| {
                    TaskPoolBuilder::new()
                        .num_threads($threads)
                        .thread_name($name.into())
                        .on_thread_spawn(|| { crate::profile_thread!($name); })
                        .build()
                })
            }
        }

        impl Deref for $type {
            type Target = TaskPool;

            fn deref(&self) -> &Self::Target {
                &self.0
            }
        }
    };
}

taskpool! {
    /// A newtype for a task pool for CPU-intensive work that must be completed to
    /// deliver the next frame
    ///
    /// See [`TaskPool`] documentation for details on tasks.
    /// [`AsyncComputeTaskPool`] should be preferred if the work does not have to be
    /// completed before the next frame.
    (COMPUTE_TASK_POOL, ComputeTaskPool, "Compute", available_parallelism().min(8))
}

taskpool! {
    /// A newtype for a task pool for CPU-intensive work that may span across multiple frames
    ///
    /// See [`TaskPool`] documentation for details on tasks.
    /// Use [`ComputeTaskPool`] if the work must be complete before advancing to the next frame.
    (ASYNC_COMPUTE_TASK_POOL, AsyncComputeTaskPool, "AsyncCompute", 2)
}

taskpool! {
    /// A newtype for a task pool for IO-intensive work (i.e. tasks that spend very little time in a
    /// "woken" state)
    ///
    /// See [`TaskPool`] documentation for details on tasks.
    (IO_TASK_POOL, IoTaskPool, "AssetIO", 8)
}

crate::foundation::tasks::cfg::web! {
    if {} else {
        /// Ticks the global task pools on the main thread.
        /// Each thread has one shared local executor across all three pools.
        pub fn tick_global_task_pools_on_main_thread() {
            TaskPool::LOCAL_EXECUTOR.with(|executor| {
                for _ in 0..100 {
                    if !executor.try_tick() {
                        break;
                    }
                }
            });
        }
    }
}
