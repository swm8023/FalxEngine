#[cfg(feature = "profiler")]
pub mod collector;
#[cfg(feature = "profiler")]
pub mod protocol;
#[cfg(all(feature = "profiler", not(target_arch = "wasm32")))]
pub mod remote;

#[cfg(feature = "profiler")]
pub use collector::*;
#[cfg(feature = "profiler")]
pub use protocol::*;

/// Built-in module constants are always defined as plain integers so call sites
/// using `profile_scope!(profiler::MODULE_CPU, ...)` compile identically when stripped.
#[cfg(not(feature = "profiler"))]
pub const MODULE_CPU: u16 = 0;
#[cfg(not(feature = "profiler"))]
pub const MODULE_GPU: u16 = 1;
#[cfg(not(feature = "profiler"))]
pub const MODULE_RENDERING: u16 = 2;

#[cfg(feature = "profiler")]
#[macro_export]
macro_rules! profile_scope {
    ($module:expr, $name:expr $(,)?) => {
        let _falx_prof_scope = if $crate::profiler::is_capturing() {
            Some($crate::profiler::enter_scope($module, $name, None))
        } else {
            None
        };
    };
    ($module:expr, $name:expr, $frame_id:expr $(,)?) => {
        let _falx_prof_scope = if $crate::profiler::is_capturing() {
            Some($crate::profiler::enter_scope(
                $module,
                $name,
                Some($frame_id),
            ))
        } else {
            None
        };
    };
}

#[cfg(not(feature = "profiler"))]
#[macro_export]
macro_rules! profile_scope {
    ($module:expr, $name:expr $(,)?) => {};
    ($module:expr, $name:expr, $frame_id:expr $(,)?) => {};
}

#[cfg(feature = "profiler")]
#[macro_export]
macro_rules! profile_counter {
    ($module:expr, $group:expr, $name:expr, $unit:expr, $value:expr $(,)?) => {
        if $crate::profiler::is_capturing() {
            $crate::profiler::record_counter_named(
                $module,
                $group,
                $name,
                $unit,
                ($value) as f64,
                0,
                None,
            );
        }
    };
    ($module:expr, $group:expr, $name:expr, $unit:expr, $value:expr, $frame_id:expr $(,)?) => {
        if $crate::profiler::is_capturing() {
            $crate::profiler::record_counter_named(
                $module,
                $group,
                $name,
                $unit,
                ($value) as f64,
                0,
                Some($frame_id),
            );
        }
    };
}

#[cfg(not(feature = "profiler"))]
#[macro_export]
macro_rules! profile_counter {
    ($module:expr, $group:expr, $name:expr, $unit:expr, $value:expr $(,)?) => {};
    ($module:expr, $group:expr, $name:expr, $unit:expr, $value:expr, $frame_id:expr $(,)?) => {};
}

#[cfg(feature = "profiler")]
#[macro_export]
macro_rules! profile_counter_add {
    ($module:expr, $group:expr, $name:expr, $unit:expr, $delta:expr $(,)?) => {
        if $crate::profiler::is_capturing() {
            $crate::profiler::record_counter_named(
                $module,
                $group,
                $name,
                $unit,
                ($delta) as f64,
                $crate::profiler::COUNTER_SAMPLE_ADD_DELTA,
                None,
            );
        }
    };
}

#[cfg(not(feature = "profiler"))]
#[macro_export]
macro_rules! profile_counter_add {
    ($module:expr, $group:expr, $name:expr, $unit:expr, $delta:expr $(,)?) => {};
}

#[cfg(feature = "profiler")]
#[macro_export]
macro_rules! profile_marker {
    ($module:expr, $name:expr $(,)?) => {
        if $crate::profiler::is_capturing() {
            $crate::profiler::record_marker($module, $name, None);
        }
    };
    ($module:expr, $name:expr, $frame_id:expr $(,)?) => {
        if $crate::profiler::is_capturing() {
            $crate::profiler::record_marker($module, $name, Some($frame_id));
        }
    };
}

#[cfg(not(feature = "profiler"))]
#[macro_export]
macro_rules! profile_marker {
    ($module:expr, $name:expr $(,)?) => {};
    ($module:expr, $name:expr, $frame_id:expr $(,)?) => {};
}

#[cfg(feature = "profiler")]
#[macro_export]
macro_rules! profile_thread {
    ($name:expr $(,)?) => {
        let _ = $crate::profiler::set_current_thread_name($name);
    };
}

#[cfg(not(feature = "profiler"))]
#[macro_export]
macro_rules! profile_thread {
    ($name:expr $(,)?) => {};
}

#[cfg(feature = "profiler")]
#[macro_export]
macro_rules! profile_set_frame {
    ($frame_id:expr $(,)?) => {
        $crate::profiler::set_current_frame($frame_id);
    };
}

#[cfg(not(feature = "profiler"))]
#[macro_export]
macro_rules! profile_set_frame {
    ($frame_id:expr $(,)?) => {};
}

#[cfg(test)]
pub(crate) mod tests;
