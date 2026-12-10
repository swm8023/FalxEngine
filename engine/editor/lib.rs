#[path = "project/project.rs"]
pub mod project;
#[path = "service/editor_service.rs"]
mod service;
#[cfg(target_arch = "wasm32")]
#[path = "web/editor_web.rs"]
mod web;

pub use service::Editor;

#[cfg(target_arch = "wasm32")]
falx_runtime::export_browser_runtime!();
