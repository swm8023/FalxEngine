#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("FalxEditor requires Windows x64");
}

#[cfg(windows)]
mod commands;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod ipc;
#[cfg(windows)]
mod project;
#[cfg(windows)]
mod renderdoc;
#[cfg(windows)]
mod session;
#[cfg(windows)]
mod streaming;
#[cfg(windows)]
#[path = "windows.rs"]
mod win;
#[cfg(windows)]
fn main() {
    host::run();
}

#[cfg(all(windows, feature = "shared-runtime"))]
extern crate falx_engine;
