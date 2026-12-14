use crate::{Result, export, web_build};
use falx_runtime::platform::http_server::StaticServer;
use std::{
    net::TcpListener,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
};

pub fn run(root: PathBuf, port: u16) -> Result<()> {
    if !root.join("node_modules/vite/package.json").is_file() {
        return Err("Vite is missing. Run `npm ci` in the workspace root.".into());
    }
    // Fail before compiling if the requested port is busy. Vite treats 0 as
    // its default port, so let the OS select an available port here instead.
    let reserved = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("cannot bind editor port {port}: {e}"))?;
    let port = reserved.local_addr()?.port();
    let directory = root.join("build/editor-dev");
    web_build::editor_runtime(&root, &directory)?;
    let mut backend = StaticServer::bind(&directory, 0)?;
    let office = root.join("examples/college-office");
    if office.is_dir() {
        backend.mount("office", &office)?;
    }

    let mut command = Command::new(std::env::var_os("NODE").unwrap_or_else(|| "node".into()));
    command
        .current_dir(&root)
        .arg("engine/editor/ui/dev.mjs")
        .arg(port.to_string())
        .env("FALX_EDITOR_API", format!("http://{}", backend.address()))
        .stdin(Stdio::piped());
    drop(reserved);
    let mut vite = command.spawn()?;
    // Keep the pipe open through wait(). EOF tells Node to exit even if
    // the parent is killed directly by a test runner or IDE.
    let _lifetime = vite.stdin.take();
    let shutdown = backend.shutdown_handle();
    let worker = thread::spawn(move || {
        backend.run_editor(move |route, bytes| export::request(&root, route, &bytes))
    });
    let status = vite.wait();
    shutdown.stop();
    worker.join().map_err(|_| "editor backend panicked")??;
    let status = status?;
    if !status.success() {
        return Err(format!("Vite dev server exited with {status}").into());
    }
    Ok(())
}
