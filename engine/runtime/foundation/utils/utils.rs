//! Small helpers shared by runtime modules.

mod atomic_id;
mod debug_name;
pub mod memory_size;

pub use crate::{define_atomic_id, once};
pub use debug_name::DebugName;

pub mod prelude {
    pub use super::DebugName;
    pub use disqualified::ShortName;
}

/// Runs at most once per call site. Other threads do not wait for completion.
#[macro_export]
macro_rules! once {
    ($expression:expr) => {{
        static FIRST: $crate::platform::sync::atomic::AtomicBool =
            $crate::platform::sync::atomic::AtomicBool::new(true);
        if FIRST.swap(false, $crate::platform::sync::atomic::Ordering::Relaxed) {
            $expression;
        }
    }};
}

/// Runs the callback when dropped, including during unwinding.
#[must_use = "the callback runs as soon as the guard is dropped"]
pub struct OnDrop<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> OnDrop<F> {
    pub fn new(callback: F) -> Self {
        Self(Some(callback))
    }
}

impl<F: FnOnce()> Drop for OnDrop<F> {
    fn drop(&mut self) {
        if let Some(callback) = self.0.take() {
            callback();
        }
    }
}
