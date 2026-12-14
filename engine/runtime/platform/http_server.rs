use crate::foundation::log;
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{TrySendError, sync_channel},
    },
    thread,
    time::{Duration, UNIX_EPOCH},
};

const MAX_HEADERS: usize = 16 * 1024;
const MAX_POST_BODY: usize = 64 * 1024 * 1024;
struct Request {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body_prefix: Vec<u8>,
}
impl Request {
    fn read(stream: &mut TcpStream) -> std::result::Result<Self, u16> {
        let mut bytes = Vec::new();
        let header_end = loop {
            let mut chunk = [0; 1024];
            let count = stream.read(&mut chunk).map_err(|_| 400_u16)?;
            if count == 0 {
                return Err(400);
            }
            bytes.extend_from_slice(&chunk[..count]);
            if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                if end > MAX_HEADERS {
                    return Err(431);
                }
                break end;
            }
            if bytes.len() > MAX_HEADERS {
                return Err(431);
            }
        };
        let text = std::str::from_utf8(&bytes[..header_end]).map_err(|_| 400_u16)?;
        let mut lines = text.split("\r\n");
        let parts: Vec<_> = lines.next().ok_or(400_u16)?.split_whitespace().collect();
        if parts.len() != 3 || !matches!(parts[2], "HTTP/1.0" | "HTTP/1.1") {
            return Err(400);
        }
        let mut headers = HashMap::new();
        for line in lines {
            if line.starts_with([' ', '\t']) {
                return Err(400);
            }
            let (name, value) = line.split_once(':').ok_or(400_u16)?;
            let name = name.to_ascii_lowercase();
            if headers
                .insert(name.clone(), value.trim().to_owned())
                .is_some()
                && matches!(
                    name.as_str(),
                    "range" | "if-range" | "content-length" | "host" | "origin"
                )
            {
                return Err(400);
            }
        }
        Ok(Self {
            method: parts[0].into(),
            target: parts[1].into(),
            headers,
            body_prefix: bytes[header_end + 4..].to_vec(),
        })
    }
}

pub struct PostResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

type PostHandler = dyn Fn(&str, Vec<u8>) -> PostResponse + Send + Sync;

fn handle_post(stream: &mut TcpStream, request: Request, handler: &PostHandler) -> io::Result<()> {
    let port = stream.local_addr()?.port();
    let host = request
        .headers
        .get("host")
        .map(String::as_str)
        .unwrap_or("");
    if (host != format!("127.0.0.1:{port}") && host != format!("localhost:{port}"))
        || request
            .headers
            .get("origin")
            .is_some_and(|origin| origin != &format!("http://{host}"))
        || request
            .headers
            .get("sec-fetch-site")
            .is_some_and(|value| value == "cross-site")
    {
        return error(stream, 403);
    }
    if request.headers.contains_key("transfer-encoding") {
        return error(stream, 400);
    }
    let Some(length) = request
        .headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
    else {
        return error(stream, 400);
    };
    if length > MAX_POST_BODY {
        return error(stream, 413);
    }
    let mut body = request.body_prefix;
    if body.len() > length {
        return error(stream, 400);
    }
    let prefix = body.len();
    body.resize(length, 0);
    if stream.read_exact(&mut body[prefix..]).is_err() {
        return error(stream, 400);
    }
    let result = handler(&request.target, body);
    response(
        stream,
        result.status,
        &[
            ("Content-Type", result.content_type.into()),
            ("Content-Length", result.body.len().to_string()),
            ("Cache-Control", "no-store".into()),
        ],
    )?;
    stream.write_all(&result.body)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        206 => "Partial Content",
        301 => "Moved Permanently",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Content Too Large",
        416 => "Range Not Satisfiable",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}
fn response(stream: &mut TcpStream, status: u16, headers: &[(&str, String)]) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status} {}\r\nConnection: close\r\n",
        reason(status)
    )?;
    for (name, value) in headers {
        write!(stream, "{name}: {value}\r\n")?;
    }
    write!(stream, "\r\n")
}
fn error(stream: &mut TcpStream, status: u16) -> io::Result<()> {
    response(stream, status, &[("Content-Length", "0".into())])
}
fn decode_path(target: &str) -> std::result::Result<(PathBuf, &str), u16> {
    let raw = target.split('?').next().ok_or(400_u16)?;
    if !raw.starts_with('/') {
        return Err(400);
    }
    let mut bytes = Vec::new();
    let mut source = raw.as_bytes().iter().copied();
    while let Some(value) = source.next() {
        if value == b'%' {
            let a = (source.next().ok_or(400_u16)? as char)
                .to_digit(16)
                .ok_or(400_u16)?;
            let b = (source.next().ok_or(400_u16)? as char)
                .to_digit(16)
                .ok_or(400_u16)?;
            bytes.push((a * 16 + b) as u8);
        } else {
            bytes.push(value);
        }
    }
    let decoded = std::str::from_utf8(&bytes).map_err(|_| 400_u16)?;
    if decoded.chars().any(|c| c.is_control()) {
        return Err(400);
    }
    if decoded.contains(['\\', ':']) || decoded.split('/').any(|part| part == "..") {
        return Err(403);
    }
    let mut path = PathBuf::new();
    for part in decoded
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
    {
        path.push(part);
    }
    Ok((path, raw))
}
fn byte_range(value: &str, length: u64) -> std::result::Result<(u64, u64), u16> {
    let range = value.strip_prefix("bytes=").ok_or(416_u16)?;
    let (start, end) = range.split_once('-').ok_or(416_u16)?;
    if length == 0 {
        return Err(416);
    }
    if start.is_empty() {
        let count: u64 = end.parse().map_err(|_| 416_u16)?;
        if count == 0 {
            return Err(416);
        }
        let count = count.min(length);
        return Ok((length - count, count));
    }
    let start: u64 = start.parse().map_err(|_| 416_u16)?;
    let end = if end.is_empty() {
        length - 1
    } else {
        end.parse::<u64>().map_err(|_| 416_u16)?.min(length - 1)
    };
    if start >= length || end < start {
        return Err(416);
    }
    Ok((start, end - start + 1))
}
fn mime(path: &Path) -> &'static str {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("wasm") => "application/wasm",
        Some("wgsl" | "txt") => "text/plain; charset=utf-8",
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}
fn open_file(root: &Path, relative: &Path) -> std::result::Result<PathBuf, u16> {
    let path = root.join(relative).canonicalize().map_err(|error| {
        if error.kind() == io::ErrorKind::PermissionDenied {
            403_u16
        } else {
            404
        }
    })?;
    if !path.starts_with(root) {
        return Err(403);
    }
    Ok(path)
}
fn handle(
    stream: &mut TcpStream,
    root: &Path,
    mounts: &HashMap<PathBuf, PathBuf>,
    post: Option<&PostHandler>,
) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let request = match Request::read(stream) {
        Ok(request) => request,
        Err(status) => return error(stream, status),
    };
    if request.method == "POST"
        && let Some(post) = post
    {
        return handle_post(stream, request, post);
    }
    if !matches!(request.method.as_str(), "GET" | "HEAD") {
        return response(
            stream,
            405,
            &[
                ("Content-Length", "0".into()),
                ("Allow", "GET, HEAD".into()),
            ],
        );
    }
    let (relative, raw) = match decode_path(&request.target) {
        Ok(path) => path,
        Err(status) => return error(stream, status),
    };
    // Resolve the virtual first component after decoding. Keep canonical file
    // checks scoped to the selected directory, including directory indexes.
    let mut parts = relative.iter();
    let (root, relative) = match parts.next().and_then(|name| mounts.get(Path::new(name))) {
        Some(directory) => (directory.as_path(), parts.as_path()),
        None => (root, relative.as_path()),
    };
    let mut path = match open_file(root, relative) {
        Ok(path) => path,
        Err(status) => return error(stream, status),
    };
    if path.is_dir() {
        if !raw.ends_with('/') {
            let query = request
                .target
                .split_once('?')
                .map(|(_, query)| format!("?{query}"))
                .unwrap_or_default();
            return response(
                stream,
                301,
                &[
                    ("Content-Length", "0".into()),
                    ("Location", format!("{raw}/{query}")),
                ],
            );
        }
        path = match open_file(root, &relative.join("index.html")) {
            Ok(path) => path,
            Err(status) => return error(stream, status),
        };
    }
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(_) => return error(stream, 404),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return error(stream, 404);
    }
    let length = metadata.len();
    let modified = metadata
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let etag = format!("\"{modified:x}-{length:x}\"");
    let requested = request.headers.get("range").filter(|_| {
        request
            .headers
            .get("if-range")
            .is_none_or(|value| value == &etag)
    });
    let (start, count) = match requested {
        Some(value) => match byte_range(value, length) {
            Ok(range) => range,
            Err(status) => {
                return response(
                    stream,
                    status,
                    &[
                        ("Content-Length", "0".into()),
                        ("Content-Range", format!("bytes */{length}")),
                    ],
                );
            }
        },
        None => (0, length),
    };
    let mut headers = vec![
        ("Content-Type", mime(&path).to_owned()),
        ("Content-Length", count.to_string()),
        ("Accept-Ranges", "bytes".into()),
        ("ETag", etag),
        ("Cache-Control", "no-store".into()),
    ];
    if requested.is_some() {
        headers.push((
            "Content-Range",
            format!("bytes {start}-{}/{length}", start + count - 1),
        ));
    }
    response(
        stream,
        if requested.is_some() { 206 } else { 200 },
        &headers,
    )?;
    if request.method == "GET" {
        file.seek(SeekFrom::Start(start))?;
        io::copy(&mut file.take(count), stream)?;
    }
    Ok(())
}
pub struct StaticServer {
    root: PathBuf,
    mounts: HashMap<PathBuf, PathBuf>,
    listener: TcpListener,
    shutdown: Shutdown,
}

#[derive(Clone)]
pub struct Shutdown {
    stopped: Arc<AtomicBool>,
    address: SocketAddr,
}
impl Shutdown {
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        // Wake the blocking accept without a polling thread.
        let _ = TcpStream::connect_timeout(&self.address, Duration::from_secs(1));
    }
}
impl StaticServer {
    pub fn bind(directory: &Path, port: u16) -> io::Result<Self> {
        let root = directory.canonicalize()?;
        if !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "serve directory is not a directory",
            ));
        }
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let shutdown = Shutdown {
            stopped: Arc::new(AtomicBool::new(false)),
            address: listener.local_addr()?,
        };
        Ok(Self {
            root,
            mounts: HashMap::new(),
            listener,
            shutdown,
        })
    }
    pub fn mount(&mut self, name: &str, directory: &Path) -> io::Result<()> {
        let path = directory.canonicalize()?;
        if !path.is_dir() || Path::new(name).file_name() != Some(name.as_ref()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid directory mount",
            ));
        }
        self.mounts.insert(name.into(), path);
        Ok(())
    }
    pub fn address(&self) -> SocketAddr {
        self.shutdown.address
    }
    pub fn shutdown_handle(&self) -> Shutdown {
        self.shutdown.clone()
    }
    pub fn run(self) -> io::Result<()> {
        self.run_with_post_handler(None)
    }

    pub fn run_editor(
        self,
        handler: impl Fn(&str, Vec<u8>) -> PostResponse + Send + Sync + 'static,
    ) -> io::Result<()> {
        self.run_with_post_handler(Some(Arc::new(handler)))
    }

    fn run_with_post_handler(self, post: Option<Arc<PostHandler>>) -> io::Result<()> {
        let Self {
            root,
            mounts,
            listener,
            shutdown,
        } = self;
        let (sender, receiver) = sync_channel::<TcpStream>(32);
        let receiver = Arc::new(Mutex::new(receiver));
        let mut workers = Vec::new();
        for index in 0..4 {
            let receiver = receiver.clone();
            let root = root.clone();
            let mounts = mounts.clone();
            let stopped = shutdown.stopped.clone();
            let post = post.clone();
            workers.push(
                thread::Builder::new()
                    .name(format!("falx-http-{index}"))
                    .spawn(move || {
                        loop {
                            let mut stream = {
                                let Ok(queue) = receiver.lock() else {
                                    return;
                                };
                                let Ok(stream) = queue.recv() else {
                                    return;
                                };
                                stream
                            };
                            if stopped.load(Ordering::Acquire) {
                                return;
                            }
                            if let Err(error) = handle(&mut stream, &root, &mounts, post.as_deref())
                            {
                                log::warn!(target: "falx::platform", "HTTP connection: {error}");
                            }
                        }
                    })?,
            );
        }
        let result = (|| {
            while !shutdown.stopped.load(Ordering::Acquire) {
                let (stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                };
                if shutdown.stopped.load(Ordering::Acquire) {
                    break;
                }
                let mut pending = stream;
                while !shutdown.stopped.load(Ordering::Acquire) {
                    match sender.try_send(pending) {
                        Ok(()) => break,
                        Err(TrySendError::Full(stream)) => {
                            pending = stream;
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(TrySendError::Disconnected(_)) => {
                            return Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "HTTP workers stopped",
                            ));
                        }
                    }
                }
            }
            Ok(())
        })();
        shutdown.stopped.store(true, Ordering::Release);
        drop(sender);
        for worker in workers {
            let _ = worker.join();
        }
        result
    }
}
pub fn serve(directory: &Path, port: u16) -> io::Result<()> {
    let server = StaticServer::bind(directory, port)?;
    println!(
        "Serving {} at http://{}",
        server.root.display(),
        server.address()
    );
    io::stdout().flush()?;
    server.run()
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn bound_server_serves_and_shuts_down() {
        let fixture = Fixture::new();
        let server = StaticServer::bind(&fixture.0, 0).unwrap();
        let address = server.address();
        let shutdown = server.shutdown_handle();
        let worker = thread::spawn(move || server.run());
        let mut client = TcpStream::connect(address).unwrap();
        client.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        assert!(response.ends_with("editor"));
        shutdown.stop();
        worker.join().unwrap().unwrap();
        assert!(TcpStream::connect(address).is_err());
    }
    #[test]
    fn mount_serves_only_the_named_directory() {
        let root = Fixture::new();
        let project = Fixture::new();
        fs::write(project.0.join("project.toml"), b"office").unwrap();
        let mut server = StaticServer::bind(&root.0, 0).unwrap();
        server.mount("office", &project.0).unwrap();
        let address = server.address();
        let shutdown = server.shutdown_handle();
        let worker = thread::spawn(move || server.run());
        let get = |path: &str| {
            let mut client = TcpStream::connect(address).unwrap();
            write!(client, "GET {path} HTTP/1.1\r\n\r\n").unwrap();
            let mut response = String::new();
            client.read_to_string(&mut response).unwrap();
            response
        };
        assert!(get("/office/project.toml").ends_with("office"));
        assert!(get("/project.toml").starts_with("HTTP/1.1 404"));
        assert!(get("/office/%2e%2e/index.html").starts_with("HTTP/1.1 403"));
        shutdown.stop();
        worker.join().unwrap().unwrap();
    }
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root =
                std::env::temp_dir().join(format!("falx-cli-{}-{stamp}", std::process::id()));
            fs::create_dir(&root).unwrap();
            fs::write(root.join("index.html"), b"editor").unwrap();
            fs::write(root.join("runtime.wasm"), b"0123456789").unwrap();
            fs::write(root.join("你好.txt"), b"unicode").unwrap();
            Self(root.canonicalize().unwrap())
        }
        fn request(&self, request: &str) -> (String, Vec<u8>) {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let root = self.0.clone();
            let worker = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                handle(&mut stream, &root, &HashMap::new(), None).unwrap();
            });
            let mut client = TcpStream::connect(address).unwrap();
            client.write_all(request.as_bytes()).unwrap();
            let mut bytes = Vec::new();
            client.read_to_end(&mut bytes).unwrap();
            worker.join().unwrap();
            let end = bytes
                .windows(4)
                .position(|bytes| bytes == b"\r\n\r\n")
                .unwrap();
            (
                String::from_utf8(bytes[..end].to_vec()).unwrap(),
                bytes[end + 4..].to_vec(),
            )
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let temporary = std::env::temp_dir().canonicalize().unwrap();
            if self.0.starts_with(temporary)
                && self
                    .0
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("falx-cli-")
            {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
    }
    #[test]
    fn static_get_head_etag_and_range_behavior() {
        let fixture = Fixture::new();
        let (headers, body) = fixture.request("GET / HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(headers.starts_with("HTTP/1.1 200"));
        assert_eq!(body, b"editor");
        let (headers, body) =
            fixture.request("HEAD /runtime.wasm HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(headers.contains("Content-Type: application/wasm"));
        assert!(headers.contains("Content-Length: 10"));
        assert!(body.is_empty());
        let etag = headers
            .lines()
            .find_map(|line| line.strip_prefix("ETag: "))
            .unwrap();
        let (headers, body) = fixture.request(&format!(
            "GET /runtime.wasm HTTP/1.1\r\nRange: bytes=2-5\r\nIf-Range: {etag}\r\n\r\n"
        ));
        assert!(headers.starts_with("HTTP/1.1 206"));
        assert!(headers.contains("Content-Range: bytes 2-5/10"));
        assert_eq!(body, b"2345");
        let (headers, body) = fixture
            .request("GET /runtime.wasm HTTP/1.1\r\nRange: bytes=2-5\r\nIf-Range: \"old\"\r\n\r\n");
        assert!(headers.starts_with("HTTP/1.1 200"));
        assert_eq!(body, b"0123456789");
        let (headers, body) =
            fixture.request("GET /runtime.wasm HTTP/1.1\r\nRange: bytes=100-200\r\n\r\n");
        assert!(headers.starts_with("HTTP/1.1 416"));
        assert!(headers.contains("bytes */10"));
        assert!(body.is_empty());
        assert_eq!(byte_range("bytes=-3", 10), Ok((7, 3)));
        assert_eq!(byte_range("bytes=8-", 10), Ok((8, 2)));
        assert!(byte_range("bytes=-0", 10).is_err());
        assert!(byte_range("bytes=0-0", 0).is_err());
    }
    #[test]
    fn urls_methods_and_missing_files_are_handled() {
        let fixture = Fixture::new();
        let (headers, body) = fixture.request("GET /%E4%BD%A0%E5%A5%BD.txt?v=1 HTTP/1.1\r\n\r\n");
        assert!(headers.starts_with("HTTP/1.1 200"));
        assert_eq!(body, b"unicode");
        for (target, code) in [
            ("/%2e%2e/Cargo.toml", 403),
            ("/%GG", 400),
            ("/missing", 404),
        ] {
            let (headers, _) = fixture.request(&format!("GET {target} HTTP/1.1\r\n\r\n"));
            assert!(headers.starts_with(&format!("HTTP/1.1 {code}")));
        }
        let (headers, _) = fixture.request("PUT /index.html HTTP/1.1\r\n\r\n");
        assert!(headers.starts_with("HTTP/1.1 405"));
        assert!(headers.contains("Allow: GET, HEAD"));
    }
}
