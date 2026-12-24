use falx_runtime::{
    fileloader::{
        WEB_PACKAGE_TARGET,
        mount::{PakMount, PakV3EntryMeta},
        uid::AssetUid,
    },
    filesystem::{LocalFileSystem, ready},
    foundation::{binary::hex_encode, log},
    platform::http_server::{HttpRequest, HttpResponse, RouteResult, StaticServer},
};
use std::{
    collections::HashMap,
    env,
    error::Error,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Debug, PartialEq, Eq)]
struct Options {
    directory: Option<PathBuf>,
    host: String,
    port: u16,
    #[cfg(feature = "profiler")]
    profiler_bind: Option<String>,
    #[cfg(feature = "profiler")]
    profiler_port: Option<u16>,
    help: bool,
}

impl Options {
    fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let mut iter = args.into_iter();
        let mut opts = Self {
            directory: None,
            host: "0.0.0.0".to_owned(),
            port: 8810,
            #[cfg(feature = "profiler")]
            profiler_bind: None,
            #[cfg(feature = "profiler")]
            profiler_port: None,
            help: false,
        };
        while let Some(arg) = iter.next() {
            match arg.to_str() {
                Some("--help" | "-h" | "help") => opts.help = true,
                Some("--directory" | "--dir") => {
                    opts.directory = Some(iter.next().ok_or("--directory requires a path")?.into());
                }
                Some("--host") => {
                    opts.host = iter
                        .next()
                        .ok_or("--host requires an IP or hostname")?
                        .to_str()
                        .ok_or("invalid host")?
                        .to_owned();
                }
                Some("--port") => {
                    opts.port = iter
                        .next()
                        .ok_or("--port requires a port number")?
                        .to_str()
                        .ok_or("invalid port")?
                        .parse()
                        .map_err(|_| "--port must be between 0 and 65535")?;
                }
                #[cfg(feature = "profiler")]
                Some("--profiler-bind") => {
                    opts.profiler_bind = Some(
                        iter.next()
                            .ok_or("--profiler-bind requires host:port")?
                            .to_str()
                            .ok_or("invalid --profiler-bind")?
                            .to_owned(),
                    );
                }
                #[cfg(feature = "profiler")]
                Some("--profiler-port") => {
                    opts.profiler_port = Some(
                        iter.next()
                            .ok_or("--profiler-port requires a port number")?
                            .to_str()
                            .ok_or("invalid --profiler-port")?
                            .parse()
                            .map_err(|_| "--profiler-port must be between 0 and 65535")?,
                    );
                }
                _ => return Err(format!("unknown argument: {}", arg.to_string_lossy()).into()),
            }
        }
        Ok(opts)
    }
}

fn parse_paks_json(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let trimmed = text.trim();
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        for part in inner.split(',') {
            let s = part.trim();
            if let Some(unquoted) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                && !unquoted.is_empty()
            {
                out.push(unquoted.replace("\\\"", "\"").replace("\\\\", "\\"));
            }
        }
    }
    out
}

fn discover_paks(dir: &Path) -> Result<Vec<String>> {
    let manifest = dir.join("paks.json");
    if manifest.is_file() {
        let list = parse_paks_json(&fs::read_to_string(&manifest)?);
        if !list.is_empty() {
            return Ok(list);
        }
    }
    let mut paks = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_file() && name.ends_with(".fpak") {
            paks.push(name);
        }
    }
    paks.sort();
    if paks.is_empty() {
        return Err(format!("no .fpak files found in {}", dir.display()).into());
    }
    Ok(paks)
}

/// Only the local host talks to the fixed upstream. Each tab retains its
/// signed index, including when another tab opens after a new publication.
struct WebReleases {
    player: falx_runtime::fileloader::release::Player,
    sessions: std::sync::Mutex<HashMap<String, Arc<falx_runtime::fileloader::release::Session>>>,
}

impl WebReleases {
    fn response(&self, req: &HttpRequest) -> Result<HttpResponse> {
        use falx_runtime::fileloader::release::digest;
        if !matches!(req.method.as_str(), "GET" | "HEAD") {
            return Ok(HttpResponse::text(405, "method not allowed"));
        }
        if req.path == "/boot.json" {
            let session = self.player.start()?;
            let manifest = &session.manifest;
            let mut boot = serde_json::to_value(&manifest.boot)?;
            let id = digest(&serde_json::to_vec(manifest)?);
            boot["release"] = serde_json::json!({
                "id":id,"abi":manifest.abi,"assets":manifest.assets,
                "shaders":manifest.shaders,"gameplay":manifest.gameplay,
            });
            let body = serde_json::to_vec(&boot)?;
            self.sessions
                .lock()
                .map_err(|_| "cloud sessions unavailable")?
                .insert(id, Arc::new(session));
            return Ok(HttpResponse::json(200, body));
        }
        let missing = || HttpResponse::text(404, "unknown cloud object");
        let Some((id, key)) = req
            .path
            .strip_prefix("/cloud/")
            .and_then(|s| s.split_once('/'))
        else {
            return Ok(missing());
        };
        let Some(session) = self
            .sessions
            .lock()
            .map_err(|_| "cloud sessions unavailable")?
            .get(id)
            .cloned()
        else {
            return Ok(missing());
        };
        if key == "ready" {
            session.activate()?;
            return Ok(HttpResponse::text(200, "ok"));
        }
        let manifest = &session.manifest;
        let obj = match key {
            "gameplay" => &manifest.gameplay,
            "shaders" => &manifest.shaders,
            uid => {
                let Ok(uid) = AssetUid::parse(uid) else {
                    return Ok(missing());
                };
                let Some(obj) = manifest.assets.get(&uid) else {
                    return Ok(missing());
                };
                obj
            }
        };
        let bytes = session.object(obj)?;
        Ok(HttpResponse::bytes(200, "application/octet-stream", bytes)
            .with_header("ETag", format!("\"{}\"", obj.hash)))
    }
}

/// Read-only VFS slice router mounting packed `.fpak` v3 containers and serving
/// `/.falx/cache/web/<uid>.fcook` transparently via exact offset/length byte slices.
pub struct PakSliceVfs {
    releases: Option<WebReleases>,
    cloud: Option<(falx_runtime::fileloader::cloud::BoundServer, Vec<u8>)>,
    entries: HashMap<AssetUid, (PathBuf, PakV3EntryMeta, String)>,
}

impl PakSliceVfs {
    pub fn open(dir: &Path) -> Result<Self> {
        let canonical = dir.canonicalize()?;
        let path = canonical.join("boot.json");
        let raw = path.is_file().then(|| fs::read(&path)).transpose()?;
        if let Some(config) = option_env!("FALX_CLOUD") {
            let home = env::var_os("LOCALAPPDATA")
                .or_else(|| env::var_os("HOME"))
                .ok_or("missing local cache directory")?;
            let player = falx_runtime::fileloader::release::Player::new(
                config,
                raw.as_deref().ok_or("missing cloud ticket")?,
                "web",
                PathBuf::from(home).join("FalxEngine"),
            )?;
            return Ok(Self {
                releases: Some(WebReleases {
                    player,
                    sessions: Default::default(),
                }),
                cloud: None,
                entries: HashMap::new(),
            });
        }
        let (_, cloud) = falx_runtime::fileloader::cloud::BoundServer::open(
            option_env!("FALX_CLOUD"),
            raw.as_deref(),
            "web",
        )
        .map_err(|e| e.0)?;
        let pak_names = if cloud.is_some() {
            Vec::new()
        } else {
            discover_paks(&canonical)?
        };
        let mut entries = HashMap::new();
        for name in pak_names {
            let fs = LocalFileSystem::new(&canonical).map_err(|e| e.0)?;
            let mount = ready(PakMount::open(fs, &name, WEB_PACKAGE_TARGET)).map_err(|e| e.0)?;
            let pak_path = canonical.join(&name);
            for (&uid, meta) in mount.entries() {
                let etag = format!("\"{}\"", hex_encode(&meta.content_hash));
                // Later paks in `paks.json` take higher priority, matching MultiMountLoader.
                entries.insert(uid, (pak_path.clone(), meta.clone(), etag));
            }
        }
        Ok(Self {
            entries,
            releases: None,
            cloud: cloud.zip(raw),
        })
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn route(&self, req: HttpRequest) -> RouteResult {
        if let Some(host) = &self.releases
            && (req.path == "/boot.json" || req.path.starts_with("/cloud/"))
        {
            return RouteResult::Handled(host.response(&req).unwrap_or_else(|e| {
                eprintln!("cloud read failed: {e}");
                HttpResponse::text(502, format!("cloud read failed: {e}"))
            }));
        }
        // Serve the exact manifest verified at start even if the directory changes.
        if let Some((_, boot)) = &self.cloud
            && req.path == "/boot.json"
        {
            return RouteResult::Handled(if matches!(req.method.as_str(), "GET" | "HEAD") {
                HttpResponse::bytes(200, "application/json", boot.clone())
            } else {
                HttpResponse::text(405, "method not allowed")
            });
        }
        if let Some(rest) = req.path.strip_prefix("/.falx/cache/web/")
            && let Some(uid_str) = rest.strip_suffix(".fcook")
        {
            if !matches!(req.method.as_str(), "GET" | "HEAD") {
                return RouteResult::Handled(
                    HttpResponse::text(405, "method not allowed")
                        .with_header("Allow", "GET, HEAD"),
                );
            }
            let Ok(uid) = AssetUid::parse(uid_str) else {
                return RouteResult::Handled(HttpResponse::text(400, "invalid asset uid"));
            };
            if let Some((server, _)) = &self.cloud {
                // Reconstruct the path from a parsed UID. Never forward request headers,
                // query parameters, credentials or arbitrary URLs to the project server.
                if uid.is_nil() || uid_str != uid.to_canonical() {
                    return RouteResult::Handled(HttpResponse::text(400, "invalid asset uid"));
                }
                let response = match server.fetch(uid) {
                    Ok(data) => HttpResponse::bytes(200, "application/octet-stream", data.bytes)
                        .with_header("ETag", format!("\"{}\"", hex_encode(&data.digest)))
                        .with_header("Cache-Control", "no-store"),
                    Err(err) => {
                        eprintln!("cloud asset {uid} failed: {err}");
                        HttpResponse::text(502, "could not load cloud asset")
                    }
                };
                return RouteResult::Handled(response);
            }
            let Some((pak_path, meta, etag)) = self.entries.get(&uid) else {
                return RouteResult::Handled(HttpResponse::text(404, "cooked asset not found"));
            };
            if req
                .headers
                .get("if-none-match")
                .is_some_and(|v| v.trim() == etag)
            {
                return RouteResult::Handled(
                    HttpResponse::bytes(304, "application/octet-stream", Vec::new())
                        .with_header("ETag", etag.clone())
                        .with_header("Cache-Control", "public, max-age=31536000, immutable"),
                );
            }
            if req.method == "HEAD" {
                return RouteResult::Handled(
                    HttpResponse::bytes(200, "application/octet-stream", Vec::new())
                        .with_header("ETag", etag.clone())
                        .with_header("Cache-Control", "public, max-age=31536000, immutable"),
                );
            }
            match read_pak_slice(pak_path, meta.offset, meta.length) {
                Ok(bytes) => {
                    return RouteResult::Handled(
                        HttpResponse::bytes(200, "application/octet-stream", bytes)
                            .with_header("ETag", etag.clone())
                            .with_header("Cache-Control", "public, max-age=31536000, immutable"),
                    );
                }
                Err(err) => {
                    return RouteResult::Handled(HttpResponse::text(
                        500,
                        format!("failed reading cooked slice: {err}"),
                    ));
                }
            }
        }

        // Prevent direct raw `.fpak` or server binary exfiltration; static player assets pass through.
        let lower = req.path.to_ascii_lowercase();
        if lower.ends_with(".fpak")
            || lower == "/paks.json"
            || lower.ends_with(".exe")
            || lower.starts_with("/.falx/")
            || ((self.cloud.is_some() || self.releases.is_some())
                && (lower.starts_with("/api/")
                    || lower.starts_with("/assets/")
                    || lower.starts_with("/settings/")
                    || lower == "/project.toml"))
        {
            return RouteResult::Handled(HttpResponse::text(403, "forbidden"));
        }

        RouteResult::NotHandled
    }
}

fn read_pak_slice(path: &Path, offset: u64, length: u64) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0_u8; length as usize];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

fn default_directory() -> Result<PathBuf> {
    if let Ok(exe) = env::current_exe()
        && let Some(parent) = exe.parent()
        && (parent.join("boot.json").is_file() || parent.join("paks.json").is_file())
    {
        return Ok(parent.to_owned());
    }
    Ok(env::current_dir()?)
}

fn run() -> Result<()> {
    let opts = Options::parse(env::args_os().skip(1))?;
    if opts.help {
        println!(
            "Falx Web Release Server\n\n  falx-web-server [--directory DIR] [--host 0.0.0.0] [--port 8810]\n\nServes Web assets from local .fpak containers or the bound project server."
        );
        return Ok(());
    }
    let dir = match opts.directory {
        Some(d) => d,
        None => default_directory()?,
    };
    let vfs = Arc::new(PakSliceVfs::open(&dir)?);
    let server = StaticServer::bind_addr(&opts.host, opts.port, &dir)?;
    let addr = server.address();
    let display_host = if addr.ip().is_unspecified() {
        "127.0.0.1".to_owned()
    } else {
        addr.ip().to_string()
    };
    println!(
        "Falx Web Server ({} cooked assets) at http://{display_host}:{} (bound {addr})",
        vfs.entry_count(),
        addr.port()
    );
    #[cfg(feature = "profiler")]
    {
        let file_toml = fs::read_to_string(dir.join("profiler.toml")).ok();
        let cfg = falx_runtime::profiler::remote::resolve_native_config(
            opts.profiler_bind.as_deref(),
            opts.profiler_port,
            file_toml.as_deref(),
        );
        if cfg.enabled {
            let relay = falx_runtime::profiler::remote::WebProfilerRelay::start(&cfg.bind_addr())?;
            println!(
                "Falx Web Profiler Relay listening on {} (browser WS /__falx_profiler/ws)",
                relay.address()
            );
            io::stdout().flush()?;
            let ws_handler = relay.ws_handler();
            let res = server.run_router_with_ws(
                move |req| vfs.route(req),
                |path| path == "/__falx_profiler/ws",
                ws_handler,
            );
            relay.stop();
            res?;
            return Ok(());
        }
    }
    io::stdout().flush()?;
    server.run_router(move |req| vfs.route(req))?;
    Ok(())
}

fn main() -> ExitCode {
    log::init(log::Config::default());
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Falx Web Server: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_runtime::fileloader::{
        cooked::{CookedAsset, SceneAsset},
        material_v2::ResolvedMaterialV2,
        mount::{PakV3Input, PakV3Writer},
        uid::{PackagePath, ResourceKind},
    };
    use std::{net::TcpStream, thread, time::UNIX_EPOCH};

    #[test]
    fn only_web_uid_reads_can_reach_the_cloud_upstream() {
        let vfs = PakSliceVfs {
            releases: None,
            entries: HashMap::new(),
            cloud: None,
        };
        let uid = AssetUid::deterministic("test", "scene");
        for (method, path, status) in [
            ("POST", format!("/.falx/cache/web/{uid}.fcook"), 405),
            ("GET", format!("/.falx/cache/android/{uid}.fcook"), 403),
            (
                "GET",
                "/.falx/cache/web/http://localhost.fcook".to_owned(),
                400,
            ),
            ("GET", "/.falx/cache/web/../other.fcook".to_owned(), 400),
        ] {
            let req = HttpRequest {
                method: method.into(),
                path: path.clone(),
                target: path,
                query: None,
                headers: HashMap::new(),
                body: vec![],
            };
            let RouteResult::Handled(res) = vfs.route(req) else {
                panic!("escaped route")
            };
            assert_eq!(res.status, status);
        }
    }

    #[test]
    fn pak_slice_vfs_serves_fcook_by_uid_and_blocks_raw_pak() {
        let stamp = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("falx-web-srv-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("index.html"), b"<html>player</html>").unwrap();

        let scene_uid = AssetUid::deterministic("test", "/assets/scenes/main");
        let mat_uid = AssetUid::deterministic("test", "/assets/materials/body");
        let scene_bytes = CookedAsset::Scene(SceneAsset::default()).encode().unwrap();
        let mat_bytes = CookedAsset::Material(ResolvedMaterialV2::default_standard_lit())
            .encode()
            .unwrap();
        let pak_bytes = PakV3Writer::write(
            WEB_PACKAGE_TARGET,
            &[
                (PackagePath::parse("/assets/scenes/main").unwrap(), scene_uid),
                (PackagePath::parse("/assets/materials/body").unwrap(), mat_uid),
            ],
            &[
                PakV3Input {
                    uid: scene_uid,
                    kind: ResourceKind::Scene,
                    payload: scene_bytes.clone(),
                    dependencies: vec![],
                },
                PakV3Input {
                    uid: mat_uid,
                    kind: ResourceKind::Material,
                    payload: mat_bytes.clone(),
                    dependencies: vec![],
                },
            ],
        )
        .unwrap();
        fs::write(root.join("game.fpak"), pak_bytes).unwrap();
        fs::write(root.join("paks.json"), r#"["game.fpak"]"#).unwrap();

        let vfs = Arc::new(PakSliceVfs::open(&root).unwrap());
        assert_eq!(vfs.entry_count(), 2);
        let server = StaticServer::bind_addr("127.0.0.1", 0, &root).unwrap();
        let addr = server.address();
        let shutdown = server.shutdown_handle();
        let vfs_bg = Arc::clone(&vfs);
        let worker = thread::spawn(move || server.run_router(move |req| vfs_bg.route(req)));

        let get = |path: &str| -> (String, Vec<u8>) {
            let mut client = TcpStream::connect(addr).unwrap();
            write!(client, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
            let mut raw = Vec::new();
            client.read_to_end(&mut raw).unwrap();
            let sep = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            (
                String::from_utf8(raw[..sep].to_vec()).unwrap(),
                raw[sep + 4..].to_vec(),
            )
        };

        let (hdr, body) = get(&format!("/.falx/cache/web/{mat_uid}.fcook"));
        assert!(hdr.starts_with("HTTP/1.1 200"), "hdr={hdr}");
        assert_eq!(body, mat_bytes);
        assert_eq!(CookedAsset::decode_auto(&body).unwrap().kind(), ResourceKind::Material);

        let (hdr_index, body_index) = get("/");
        assert!(hdr_index.starts_with("HTTP/1.1 200"));
        assert_eq!(body_index, b"<html>player</html>");

        let (hdr_pak, _) = get("/game.fpak");
        assert!(hdr_pak.starts_with("HTTP/1.1 403"));

        let (hdr_miss, _) = get(&format!(
            "/.falx/cache/web/{}.fcook",
            AssetUid::deterministic("test", "/missing")
        ));
        assert!(hdr_miss.starts_with("HTTP/1.1 404"));

        shutdown.stop();
        worker.join().unwrap().unwrap();
        let _ = fs::remove_dir_all(&root);
    }
}
