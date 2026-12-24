//! Provides `Instant` for all platforms.

pub use time::Instant;

crate::platform::base::cfg::switch! {
    crate::platform::base::cfg::web => {
        use web_time as time;
    }
    crate::platform::base::cfg::std => {
        use std::time;
    }
    _ => {
        mod fallback;

        use fallback as time;
    }
}
