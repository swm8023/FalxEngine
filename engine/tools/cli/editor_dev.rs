use crate::{Result, project_server::ProjectServer, web_build};
use falx_runtime::platform::http_server::StaticServer;
use std::{
    net::TcpListener,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
    thread,
};

pub fn run(
    root: PathBuf,
    project_dir: PathBuf,
    host: String,
    port: u16,
    read_only: bool,
) -> Result<()> {
    if !root
        .ancestors()
        .any(|dir| dir.join("node_modules/vite/package.json").is_file())
    {
        return Err("Vite is missing. Run `npm ci` in the workspace root.".into());
    }
    let reserved = TcpListener::bind((host.as_str(), port))
        .map_err(|e| format!("cannot bind editor {host}:{port}: {e}"))?;
    let port = reserved.local_addr()?.port();
    let directory = root.join("build/editor-dev");
    web_build::editor_runtime(&root, &directory, false)?;
    let project_server = Arc::new(ProjectServer::open(root.clone(), project_dir, read_only)?);
    let backend = StaticServer::bind_addr("127.0.0.1", 0, &directory)?;

    let mut command = Command::new(std::env::var_os("NODE").unwrap_or_else(|| "node".into()));
    command
        .current_dir(&root)
        .arg("engine/editor/ui/dev.mjs")
        .arg(port.to_string())
        .arg(&host)
        .env("FALX_EDITOR_API", format!("http://{}", backend.address()))
        .stdin(Stdio::piped());
    drop(reserved);
    let mut vite = command.spawn()?;
    let _lifetime = vite.stdin.take();
    let shutdown = backend.shutdown_handle();
    let srv_bg = Arc::clone(&project_server);
    let worker = thread::spawn(move || {
        backend.run_router_with_ws(
            move |req| srv_bg.route(req),
            |path| path == "/api/profiler/ws",
            crate::profiler_bridge::handle_editor_ws,
        )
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
