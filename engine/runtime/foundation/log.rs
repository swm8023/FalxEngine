//! Engine diagnostics. Each launcher installs one output for the process or Wasm instance.

use std::sync::Once;

pub use ::log::{Level, LevelFilter};

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub engine_level: LevelFilter,
    pub dependency_level: LevelFilter,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            engine_level: LevelFilter::Info,
            dependency_level: LevelFilter::Warn,
        }
    }
}

/// Initializes the platform output once. An existing host logger takes precedence.
pub fn init(config: Config) {
    static INIT: Once = Once::new();
    INIT.call_once(|| install(config));
}

#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
fn install(config: Config) {
    let filter = format!("{},falx={}", config.dependency_level, config.engine_level);
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(filter))
        .try_init();
}

#[cfg(any(target_arch = "wasm32", target_os = "android"))]
struct PlatformLogger(Config);

#[cfg(any(target_arch = "wasm32", target_os = "android"))]
impl ::log::Log for PlatformLogger {
    fn enabled(&self, metadata: &::log::Metadata<'_>) -> bool {
        let level = if metadata.target().starts_with("falx") {
            self.0.engine_level
        } else {
            self.0.dependency_level
        };
        metadata.level() <= level
    }

    fn log(&self, record: &::log::Record<'_>) {
        if self.enabled(record.metadata()) {
            write_record(record);
        }
    }

    fn flush(&self) {}
}

#[cfg(any(target_arch = "wasm32", target_os = "android"))]
fn install(config: Config) {
    if ::log::set_boxed_logger(Box::new(PlatformLogger(config))).is_ok() {
        ::log::set_max_level(config.engine_level.max(config.dependency_level));
    }
}

#[cfg(target_arch = "wasm32")]
fn write_record(record: &::log::Record<'_>) {
    use web_sys::console;

    let message = format!("[{}] {}", record.target(), record.args());
    let message = wasm_bindgen::JsValue::from_str(&message);
    match record.level() {
        Level::Error => console::error_1(&message),
        Level::Warn => console::warn_1(&message),
        Level::Info => console::info_1(&message),
        Level::Debug | Level::Trace => console::debug_1(&message),
    }
}

#[cfg(target_os = "android")]
fn write_record(record: &::log::Record<'_>) {
    use std::ffi::{CString, c_char, c_int};

    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    let priority = match record.level() {
        Level::Error => 6,
        Level::Warn => 5,
        Level::Info => 4,
        Level::Debug => 3,
        Level::Trace => 2,
    };
    let message = format!("[{}] {}", record.target(), record.args()).replace('\0', "\\0");
    let message = CString::new(message).expect("NUL characters have been escaped");
    // Android copies both NUL-terminated strings before returning.
    unsafe { __android_log_write(priority, c"FalxEngine".as_ptr(), message.as_ptr()) };
}

#[doc(hidden)]
pub mod __private {
    pub use ::log::{debug, error, info, log_enabled, trace, warn};
}

#[macro_export]
macro_rules! falx_log_error {
    ($($args:tt)*) => { $crate::foundation::log::__private::error!($($args)*) };
}

#[macro_export]
macro_rules! falx_log_warn {
    ($($args:tt)*) => { $crate::foundation::log::__private::warn!($($args)*) };
}

#[macro_export]
macro_rules! falx_log_info {
    ($($args:tt)*) => { $crate::foundation::log::__private::info!($($args)*) };
}

#[macro_export]
macro_rules! falx_log_debug {
    ($($args:tt)*) => { $crate::foundation::log::__private::debug!($($args)*) };
}

#[macro_export]
macro_rules! falx_log_trace {
    ($($args:tt)*) => { $crate::foundation::log::__private::trace!($($args)*) };
}

#[macro_export]
macro_rules! falx_log_enabled {
    ($($args:tt)*) => { $crate::foundation::log::__private::log_enabled!($($args)*) };
}

pub use crate::{
    falx_log_debug as debug, falx_log_enabled as enabled, falx_log_error as error,
    falx_log_info as info, falx_log_trace as trace, falx_log_warn as warn,
};
