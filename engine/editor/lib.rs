pub mod asset_ops;
#[path = "project/project.rs"]
pub mod project;
#[path = "service/editor_service.rs"]
pub mod service;
#[cfg(any(test, target_arch = "wasm32"))]
mod viewport;
#[cfg(target_arch = "wasm32")]
#[path = "web/editor_web.rs"]
mod web;

pub use project::DirectoryProject;
pub use service::Editor;

#[cfg(target_arch = "wasm32")]
falx_runtime::export_browser_runtime!();
