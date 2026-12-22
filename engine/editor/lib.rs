pub mod asset_ops;
#[path = "project/project.rs"]
pub mod project;
#[path = "service/editor_service.rs"]
pub mod service;
#[cfg(any(test, target_arch = "wasm32", all(windows, feature = "native-editor")))]
mod viewport;
#[cfg(any(target_arch = "wasm32", all(windows, feature = "native-editor")))]
#[path = "web/asset_stream.rs"]
pub mod asset_stream;
#[cfg(any(target_arch = "wasm32", all(windows, feature = "native-editor")))]
#[path = "web/editor_web.rs"]
pub mod session;

pub use project::DirectoryProject;
pub use service::Editor;

#[cfg(target_arch = "wasm32")]
falx_runtime::export_browser_runtime!();
