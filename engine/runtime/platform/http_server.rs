mod encoding;

use crate::foundation::log;
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};

const MAX_HEADERS: usize = 16 * 1024;
const MAX_POST_BODY: usize = 128 * 1024 * 1024;
const MAX_CONCURRENT_CONNECTIONS: usize = 64;
const MAX_KEEP_ALIVE_REQUESTS: usize = 512;
const KEEP_ALIVE_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
const KEEP_ALIVE_POLL_INTERVAL: Duration = Duration::from_millis(250);
const REQUEST_HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const FILE_COPY_BUF_SIZE: usize = 256 * 1024;

struct Request {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    keep_alive: bool,
}

enum ReadRequest {
    Ready(Request),
    Eof,
    Error(u16),
}

fn header_has_token(value: &str, token: &str) -> bool {
    value
        .split(',')
        .any(|part| part.trim().eq_ignore_ascii_case(token))
}

impl Request {
    fn read(
        stream: &mut TcpStream,
        pending: &mut Vec<u8>,
        stopped: &AtomicBool,
    ) -> ReadRequest {
        let idle_started = Instant::now();
        let mut header_started: Option<Instant> = if pending.is_empty() {
            None
        } else {
            Some(idle_started)
        };
        let header_end = loop {
            if let Some(end) = pending.windows(4).position(|part| part == b"\r\n\r\n") {
                if end > MAX_HEADERS {
                    return ReadRequest::Error(431);
                }
                break end;
            }
            if pending.len() > MAX_HEADERS {
                return ReadRequest::Error(431);
            }
            if stopped.load(Ordering::Acquire) {
                return ReadRequest::Eof;
            }
            let _ = stream.set_read_timeout(Some(KEEP_ALIVE_POLL_INTERVAL));
            let mut chunk = [0_u8; 4096];
            match stream.read(&mut chunk) {
                Ok(0) => {
                    return if pending.is_empty() {
                        ReadRequest::Eof
                    } else {
                        ReadRequest::Error(400)
                    };
                }
                Ok(count) => {
                    if header_started.is_none() {
                        header_started = Some(Instant::now());
                    }
                    pending.extend_from_slice(&chunk[..count]);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    if stopped.load(Ordering::Acquire) {
                        return ReadRequest::Eof;
                    }
                    match header_started {
                        None if idle_started.elapsed() >= KEEP_ALIVE_IDLE_TIMEOUT => {
                            return ReadRequest::Eof;
                        }
                        Some(started) if started.elapsed() >= REQUEST_HEADER_TIMEOUT => {
                            return ReadRequest::Error(400);
                        }
                        _ => continue,
                    }
                }
                Err(_) => {
                    return if pending.is_empty() {
                        ReadRequest::Eof
                    } else {
                        ReadRequest::Error(400)
                    };
                }
            }
        };
        let text = match std::str::from_utf8(&pending[..header_end]) {
            Ok(text) => text,
            Err(_) => return ReadRequest::Error(400),
        };
        let mut lines = text.split("\r\n");
        let Some(first_line) = lines.next() else {
            return ReadRequest::Error(400);
        };
        let parts: Vec<_> = first_line.split_whitespace().collect();
        if parts.len() != 3 || !matches!(parts[2], "HTTP/1.0" | "HTTP/1.1") {
            return ReadRequest::Error(400);
        }
        let http_11 = parts[2] == "HTTP/1.1";
        let mut headers = HashMap::new();
        for line in lines {
            if line.starts_with([' ', '\t']) {
                return ReadRequest::Error(400);
            }
            let Some((name, value)) = line.split_once(':') else {
                return ReadRequest::Error(400);
            };
            let name = name.to_ascii_lowercase();
            if name == "accept-encoding" {
                let combined: &mut String = headers.entry(name).or_default();
                if !combined.is_empty() {
                    combined.push(',');
                }
                combined.push_str(value.trim());
                continue;
            }
            if headers
                .insert(name.clone(), value.trim().to_owned())
                .is_some()
                && matches!(
                    name.as_str(),
                    "range" | "if-range" | "content-length" | "host" | "origin"
                )
            {
                return ReadRequest::Error(400);
            }
        }
        let keep_alive = match headers.get("connection") {
            Some(conn) if http_11 => !header_has_token(conn, "close"),
            Some(conn) => header_has_token(conn, "keep-alive"),
            None => http_11,
        };
        let method = parts[0].to_owned();
        let target = parts[1].to_owned();
        pending.drain(..header_end + 4);
        ReadRequest::Ready(Self {
            method,
            target,
            headers,
            keep_alive,
        })
    }
}

pub struct PostResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

/// Decoded HTTP request delivered to a custom `StaticServer::run_router` callback.
pub struct HttpRequest {
    pub method: String,
    pub target: String,
    pub path: String,
    pub query: Option<String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

/// Complete HTTP response returned by a router callback.
pub struct HttpResponse {
    pub status: u16,
    pub content_type: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn bytes(status: u16, content_type: impl Into<String>, body: Vec<u8>) -> Self {
        Self {
            status,
            content_type: content_type.into(),
            headers: Vec::new(),
            body,
        }
    }

    pub fn text(status: u16, text: impl Into<String>) -> Self {
        Self::bytes(status, "text/plain; charset=utf-8", text.into().into_bytes())
    }

    pub fn json(status: u16, body: Vec<u8>) -> Self {
        Self::bytes(status, "application/json", body)
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Apply the same content negotiation used by static files. The router can
    /// supply an existing representation or encode the selected format on demand.
    pub fn with_negotiated_encoding(
        mut self,
        accept: &str,
        mut encode: impl FnMut(&'static str, &[u8]) -> Option<Vec<u8>>,
    ) -> Self {
        let Some((body, coding)) = encoding::negotiate(self.body, accept, false, |name, bytes| {
            encode(name, bytes)
        }) else {
            return Self::text(406, "").with_header("Vary", "Accept-Encoding");
        };
        self.body = body;
        if !coding.is_empty() {
            self = self.with_header("Content-Encoding", coding);
        }
        self.with_header("Vary", "Accept-Encoding")
    }
}

/// Routing decision returned by `StaticServer::run_router`.
pub enum RouteResult {
    Handled(HttpResponse),
    StaticFile(PathBuf),
    NotHandled,
}

type PostHandler = dyn Fn(&str, Vec<u8>) -> PostResponse + Send + Sync;
type RouterHandler = dyn Fn(HttpRequest) -> RouteResult + Send + Sync;

#[cfg(feature = "profiler")]
pub struct WsUpgradeRequest {
    pub path: String,
    pub query: Option<String>,
    pub headers: HashMap<String, String>,
    pub stream: super::websocket::WsStream,
    pub stopped: Arc<AtomicBool>,
}

#[cfg(feature = "profiler")]
type WsMatcher = dyn Fn(&str) -> bool + Send + Sync;
#[cfg(feature = "profiler")]
type WsHandler = dyn Fn(WsUpgradeRequest) + Send + Sync;

fn same_origin_ok(headers: &HashMap<String, String>) -> bool {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|value| value == "cross-site")
    {
        return false;
    }
    let Some(origin) = headers.get("origin") else {
        return true;
    };
    let Some(host) = headers.get("host").map(String::as_str).filter(|h| !h.is_empty()) else {
        return false;
    };
    origin == &format!("http://{host}") || origin == &format!("https://{host}")
}

fn read_request_body(
    stream: &mut TcpStream,
    headers: &HashMap<String, String>,
    pending: &mut Vec<u8>,
    require_content_length: bool,
) -> std::result::Result<Vec<u8>, u16> {
    if headers.contains_key("transfer-encoding") {
        return Err(400);
    }
    let Some(raw_len) = headers.get("content-length") else {
        return if require_content_length {
            Err(400)
        } else {
            Ok(Vec::new())
        };
    };
    let length = raw_len.parse::<usize>().map_err(|_| 400_u16)?;
    if length > MAX_POST_BODY {
        return Err(413);
    }
    if pending.len() >= length {
        return Ok(pending.drain(..length).collect());
    }
    let prefix = pending.len();
    let mut body = std::mem::take(pending);
    body.resize(length, 0);
    let _ = stream.set_read_timeout(Some(REQUEST_HEADER_TIMEOUT));
    if stream.read_exact(&mut body[prefix..]).is_err() {
        return Err(400);
    }
    Ok(body)
}

fn write_http_response(
    stream: &mut TcpStream,
    method: &str,
    resp: HttpResponse,
    keep_alive: bool,
) -> io::Result<()> {
    let mut headers: Vec<(&str, String)> = Vec::with_capacity(resp.headers.len() + 3);
    let has_cache_control = resp
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("cache-control"));
    headers.push(("Content-Type", resp.content_type));
    headers.push(("Content-Length", resp.body.len().to_string()));
    if !has_cache_control {
        headers.push(("Cache-Control", "no-store".into()));
    }
    for (k, v) in &resp.headers {
        if !k.eq_ignore_ascii_case("connection") {
            headers.push((k.as_str(), v.clone()));
        }
    }
    let body = if method == "HEAD" {
        &[][..]
    } else {
        resp.body.as_slice()
    };
    let head = format_response_head(resp.status, &headers, keep_alive)?;
    if body.is_empty() {
        return stream.write_all(&head);
    }
    // Coalesce HTTP headers with the first chunk into one write to avoid delayed-ACK stalls on
    // Keep-Alive sockets, and stream remaining payload in bounded 64 KiB chunks.
    let first_len = body.len().min(FILE_COPY_BUF_SIZE);
    let mut first_packet = Vec::with_capacity(head.len() + first_len);
    first_packet.extend_from_slice(&head);
    first_packet.extend_from_slice(&body[..first_len]);
    stream.write_all(&first_packet)?;
    for chunk in body[first_len..].chunks(FILE_COPY_BUF_SIZE) {
        stream.write_all(chunk)?;
    }
    Ok(())
}

fn copy_exact_buffered(file: &mut File, stream: &mut TcpStream, mut remaining: u64) -> io::Result<()> {
    let mut buf = vec![0_u8; (remaining as usize).min(FILE_COPY_BUF_SIZE)];
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let read = file.read(&mut buf[..to_read])?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "file truncated during HTTP transfer",
            ));
        }
        stream.write_all(&buf[..read])?;
        remaining -= read as u64;
    }
    Ok(())
}

fn ui_cache_control(path: &Path) -> &'static str {
    let hashed = path.parent().and_then(Path::file_name).and_then(|v| v.to_str()) == Some("ui-assets")
        && matches!(path.extension().and_then(|v| v.to_str()), Some("js" | "css"))
        && path.file_stem().and_then(|v| v.to_str()).is_some_and(|stem| {
            stem.as_bytes().split_at_checked(stem.len().saturating_sub(8))
                .is_some_and(|(prefix, hash)| prefix.ends_with(b"-")
                    && hash.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
        });
    if hashed { "public, max-age=31536000, immutable" } else { "no-store" }
}

fn serve_file(
    stream: &mut TcpStream,
    method: &str,
    req_headers: &HashMap<String, String>,
    path: &Path,
    keep_alive: bool,
) -> io::Result<bool> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(_) => {
            error(stream, 404, keep_alive)?;
            return Ok(keep_alive);
        }
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        error(stream, 404, keep_alive)?;
        return Ok(keep_alive);
    }
    let vary = encoding::supported(path);
    let (mut file, coding) = if vary && let Some(accept) = req_headers.get("accept-encoding") {
        let Some(selected) = encoding::select(
            path, file, metadata.modified()?, accept, req_headers.contains_key("range"),
        ) else {
            response(
                stream,
                406,
                &[("Content-Length", "0".into()), ("Vary", "Accept-Encoding".into())],
                keep_alive,
            )?;
            return Ok(keep_alive);
        };
        selected
    } else {
        (file, "")
    };
    let metadata = if coding.is_empty() { metadata } else { file.metadata()? };
    let length = metadata.len();
    let modified = metadata
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let etag = if coding.is_empty() {
        format!("\"{modified:x}-{length:x}\"")
    } else {
        format!("\"{modified:x}-{length:x}-{coding}\"")
    };
    let requested = req_headers.get("range").filter(|_| {
        coding.is_empty() && req_headers.get("if-range").is_none_or(|value| value == &etag)
    });
    let (start, count) = match requested {
        Some(value) => match byte_range(value, length) {
            Ok(range) => range,
            Err(status) => {
                response(
                    stream,
                    status,
                    &[
                        ("Content-Length", "0".into()),
                        ("Content-Range", format!("bytes */{length}")),
                    ],
                    keep_alive,
                )?;
                return Ok(keep_alive);
            }
        },
        None => (0, length),
    };
    let mut headers = vec![
        ("Content-Type", mime(path).to_owned()),
        ("Content-Length", count.to_string()),
        ("ETag", etag),
        ("Cache-Control", ui_cache_control(path).into()),
    ];
    if vary {
        headers.push(("Vary", "Accept-Encoding".into()));
    }
    if coding.is_empty() {
        headers.push(("Accept-Ranges", "bytes".into()));
    } else {
        headers.push(("Content-Encoding", coding.into()));
    }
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
        keep_alive,
    )?;
    if method == "GET" && count > 0 {
        file.seek(SeekFrom::Start(start))?;
        copy_exact_buffered(&mut file, stream, count)?;
    }
    Ok(keep_alive)
}

fn handle_post(
    stream: &mut TcpStream,
    request: Request,
    pending: &mut Vec<u8>,
    handler: &PostHandler,
    keep_alive: bool,
) -> io::Result<bool> {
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
        error(stream, 403, false)?;
        return Ok(false);
    }
    let body = match read_request_body(stream, &request.headers, pending, true) {
        Ok(body) => body,
        Err(status) => {
            error(stream, status, false)?;
            return Ok(false);
        }
    };
    let result = handler(&request.target, body);
    response(
        stream,
        result.status,
        &[
            ("Content-Type", result.content_type.into()),
            ("Content-Length", result.body.len().to_string()),
            ("Cache-Control", "no-store".into()),
        ],
        keep_alive,
    )?;
    if !result.body.is_empty() {
        stream.write_all(&result.body)?;
    }
    Ok(keep_alive)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        304 => "Not Modified",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        409 => "Conflict",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        416 => "Range Not Satisfiable",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}
fn format_response_head(
    status: u16,
    headers: &[(&str, String)],
    keep_alive: bool,
) -> io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(256);
    if keep_alive {
        write!(
            head,
            "HTTP/1.1 {status} {}\r\nConnection: keep-alive\r\nKeep-Alive: timeout={}, max={}\r\n",
            reason(status),
            KEEP_ALIVE_IDLE_TIMEOUT.as_secs(),
            MAX_KEEP_ALIVE_REQUESTS,
        )?;
    } else {
        write!(head, "HTTP/1.1 {status} {}\r\nConnection: close\r\n", reason(status))?;
    }
    for (name, value) in headers {
        write!(head, "{name}: {value}\r\n")?;
    }
    head.extend_from_slice(b"\r\n");
    Ok(head)
}
fn response(
    stream: &mut TcpStream,
    status: u16,
    headers: &[(&str, String)],
    keep_alive: bool,
) -> io::Result<()> {
    let head = format_response_head(status, headers, keep_alive)?;
    stream.write_all(&head)
}
fn error(stream: &mut TcpStream, status: u16, keep_alive: bool) -> io::Result<()> {
    response(stream, status, &[("Content-Length", "0".into())], keep_alive)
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
fn handle_request(
    stream: &mut TcpStream,
    request: Request,
    pending: &mut Vec<u8>,
    root: &Path,
    mounts: &HashMap<PathBuf, PathBuf>,
    post: Option<&PostHandler>,
    router: Option<&RouterHandler>,
    allow_keep_alive: bool,
) -> io::Result<bool> {
    let keep_alive = allow_keep_alive && request.keep_alive;
    if let Some(router) = router {
        let is_mutating = matches!(request.method.as_str(), "POST" | "PUT" | "DELETE");
        if (is_mutating || request.headers.contains_key("origin")) && !same_origin_ok(&request.headers)
        {
            error(stream, 403, false)?;
            return Ok(false);
        }
        let (rel_path, raw_path) = match decode_path(&request.target) {
            Ok((p, r)) => (p, r.to_owned()),
            Err(status) => {
                error(stream, status, false)?;
                return Ok(false);
            }
        };
        let query = request.target.split_once('?').map(|(_, q)| q.to_owned());
        let decoded_path = format!(
            "/{}",
            rel_path
                .iter()
                .map(|part| part.to_string_lossy())
                .collect::<Vec<_>>()
                .join("/")
        );
        let body = match read_request_body(
            stream,
            &request.headers,
            pending,
            matches!(request.method.as_str(), "POST" | "PUT"),
        ) {
            Ok(b) => b,
            Err(status) => {
                error(stream, status, false)?;
                return Ok(false);
            }
        };
        let method = request.method.clone();
        let req_headers = request.headers.clone();
        let target = request.target.clone();
        let raw_ends_slash = raw_path.ends_with('/');
        match router(HttpRequest {
            method: request.method,
            target: request.target,
            path: decoded_path,
            query,
            headers: request.headers,
            body,
        }) {
            RouteResult::Handled(resp) => {
                write_http_response(stream, &method, resp, keep_alive)?;
                return Ok(keep_alive);
            }
            RouteResult::StaticFile(file_path) => {
                if !matches!(method.as_str(), "GET" | "HEAD") {
                    response(
                        stream,
                        405,
                        &[
                            ("Content-Length", "0".into()),
                            ("Allow", "GET, HEAD".into()),
                        ],
                        keep_alive,
                    )?;
                    return Ok(keep_alive);
                }
                return serve_file(stream, &method, &req_headers, &file_path, keep_alive);
            }
            RouteResult::NotHandled => {
                if !matches!(method.as_str(), "GET" | "HEAD") {
                    response(
                        stream,
                        405,
                        &[
                            ("Content-Length", "0".into()),
                            ("Allow", "GET, HEAD".into()),
                        ],
                        keep_alive,
                    )?;
                    return Ok(keep_alive);
                }
                let mut parts = rel_path.iter();
                let (root, relative) = match parts.next().and_then(|name| mounts.get(Path::new(name))) {
                    Some(directory) => (directory.as_path(), parts.as_path()),
                    None => (root, rel_path.as_path()),
                };
                let mut path = match open_file(root, relative) {
                    Ok(path) => path,
                    Err(status) => {
                        error(stream, status, keep_alive)?;
                        return Ok(keep_alive);
                    }
                };
                if path.is_dir() {
                    if !raw_ends_slash {
                        let query_str = target
                            .split_once('?')
                            .map(|(_, q)| format!("?{q}"))
                            .unwrap_or_default();
                        response(
                            stream,
                            301,
                            &[
                                ("Content-Length", "0".into()),
                                ("Location", format!("{raw_path}/{query_str}")),
                            ],
                            keep_alive,
                        )?;
                        return Ok(keep_alive);
                    }
                    path = match open_file(root, &relative.join("index.html")) {
                        Ok(path) => path,
                        Err(status) => {
                            error(stream, status, keep_alive)?;
                            return Ok(keep_alive);
                        }
                    };
                }
                return serve_file(stream, &method, &req_headers, &path, keep_alive);
            }
        }
    }
    if request.method == "POST"
        && let Some(post) = post
    {
        return handle_post(stream, request, pending, post, keep_alive);
    }
    let keep_alive = keep_alive
        && !request.headers.contains_key("content-length")
        && !request.headers.contains_key("transfer-encoding");
    if !matches!(request.method.as_str(), "GET" | "HEAD") {
        response(
            stream,
            405,
            &[
                ("Content-Length", "0".into()),
                ("Allow", "GET, HEAD".into()),
            ],
            keep_alive,
        )?;
        return Ok(keep_alive);
    }
    let (relative, raw) = match decode_path(&request.target) {
        Ok(path) => path,
        Err(status) => {
            error(stream, status, false)?;
            return Ok(false);
        }
    };
    let mut parts = relative.iter();
    let (root, relative) = match parts.next().and_then(|name| mounts.get(Path::new(name))) {
        Some(directory) => (directory.as_path(), parts.as_path()),
        None => (root, relative.as_path()),
    };
    let mut path = match open_file(root, relative) {
        Ok(path) => path,
        Err(status) => {
            error(stream, status, keep_alive)?;
            return Ok(keep_alive);
        }
    };
    if path.is_dir() {
        if !raw.ends_with('/') {
            let query = request
                .target
                .split_once('?')
                .map(|(_, query)| format!("?{query}"))
                .unwrap_or_default();
            response(
                stream,
                301,
                &[
                    ("Content-Length", "0".into()),
                    ("Location", format!("{raw}/{query}")),
                ],
                keep_alive,
            )?;
            return Ok(keep_alive);
        }
        path = match open_file(root, &relative.join("index.html")) {
            Ok(path) => path,
            Err(status) => {
                error(stream, status, keep_alive)?;
                return Ok(keep_alive);
            }
        };
    }
    serve_file(stream, &request.method, &request.headers, &path, keep_alive)
}

fn handle_connection(
    mut stream: TcpStream,
    root: &Path,
    mounts: &HashMap<PathBuf, PathBuf>,
    post: Option<&PostHandler>,
    router: Option<&RouterHandler>,
    #[cfg(feature = "profiler")] ws: Option<&(Arc<WsMatcher>, Arc<WsHandler>)>,
    stopped: &Arc<AtomicBool>,
) -> io::Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let mut pending = Vec::new();
    for served in 0..MAX_KEEP_ALIVE_REQUESTS {
        if stopped.load(Ordering::Acquire) {
            break;
        }
        let request = match Request::read(&mut stream, &mut pending, stopped) {
            ReadRequest::Ready(request) => request,
            ReadRequest::Eof => break,
            ReadRequest::Error(status) => {
                let _ = error(&mut stream, status, false);
                break;
            }
        };
        #[cfg(feature = "profiler")]
        if let Some((matcher, handler)) = ws
            && request.method == "GET"
            && request
                .headers
                .get("upgrade")
                .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
            && request
                .headers
                .get("connection")
                .is_some_and(|v| header_has_token(v, "upgrade"))
        {
            let (raw_path, query) = match request.target.split_once('?') {
                Some((p, q)) => (p.to_owned(), Some(q.to_owned())),
                None => (request.target.clone(), None),
            };
            if matcher(&raw_path) {
                match super::websocket::WsStream::accept_from_headers(
                    stream,
                    &request.headers,
                    pending,
                ) {
                    Ok(ws_stream) => {
                        let handler = Arc::clone(handler);
                        let req = WsUpgradeRequest {
                            path: raw_path,
                            query,
                            headers: request.headers,
                            stream: ws_stream,
                            stopped: Arc::clone(stopped),
                        };
                        let _ = thread::Builder::new()
                            .name("falx-ws".into())
                            .spawn(move || handler(req));
                        return Ok(());
                    }
                    Err(_) => return Ok(()),
                }
            }
        }
        let allow_keep_alive =
            served + 1 < MAX_KEEP_ALIVE_REQUESTS && !stopped.load(Ordering::Acquire);
        let keep_open = handle_request(
            &mut stream,
            request,
            &mut pending,
            root,
            mounts,
            post,
            router,
            allow_keep_alive,
        )?;
        if !keep_open {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
fn handle(
    stream: &mut TcpStream,
    root: &Path,
    mounts: &HashMap<PathBuf, PathBuf>,
    post: Option<&PostHandler>,
    router: Option<&RouterHandler>,
) -> io::Result<()> {
    let stopped = AtomicBool::new(false);
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let mut pending = Vec::new();
    match Request::read(stream, &mut pending, &stopped) {
        ReadRequest::Ready(request) => {
            handle_request(stream, request, &mut pending, root, mounts, post, router, false)?;
            Ok(())
        }
        ReadRequest::Eof => Ok(()),
        ReadRequest::Error(status) => error(stream, status, false),
    }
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
        Self::bind_addr("127.0.0.1", port, directory)
    }

    pub fn bind_addr(host: &str, port: u16, directory: &Path) -> io::Result<Self> {
        let root = directory.canonicalize()?;
        if !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "serve directory is not a directory",
            ));
        }
        let listener = TcpListener::bind((host, port))?;
        let local = listener.local_addr()?;
        let wake_addr = if local.ip().is_unspecified() {
            if local.is_ipv6() {
                SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], local.port()))
            } else {
                SocketAddr::from(([127, 0, 0, 1], local.port()))
            }
        } else {
            local
        };
        let shutdown = Shutdown {
            stopped: Arc::new(AtomicBool::new(false)),
            address: wake_addr,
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
        self.listener.local_addr().unwrap_or(self.shutdown.address)
    }
    pub fn shutdown_handle(&self) -> Shutdown {
        self.shutdown.clone()
    }
    pub fn run(self) -> io::Result<()> {
        self.run_inner(
            None,
            None,
            #[cfg(feature = "profiler")]
            None,
        )
    }

    pub fn run_editor(
        self,
        handler: impl Fn(&str, Vec<u8>) -> PostResponse + Send + Sync + 'static,
    ) -> io::Result<()> {
        self.run_inner(
            Some(Arc::new(handler)),
            None,
            #[cfg(feature = "profiler")]
            None,
        )
    }

    pub fn run_router(
        self,
        handler: impl Fn(HttpRequest) -> RouteResult + Send + Sync + 'static,
    ) -> io::Result<()> {
        self.run_inner(
            None,
            Some(Arc::new(handler)),
            #[cfg(feature = "profiler")]
            None,
        )
    }

    #[cfg(feature = "profiler")]
    pub fn run_router_with_ws(
        self,
        handler: impl Fn(HttpRequest) -> RouteResult + Send + Sync + 'static,
        ws_match: impl Fn(&str) -> bool + Send + Sync + 'static,
        ws_handler: impl Fn(WsUpgradeRequest) + Send + Sync + 'static,
    ) -> io::Result<()> {
        self.run_inner(
            None,
            Some(Arc::new(handler)),
            Some((Arc::new(ws_match), Arc::new(ws_handler))),
        )
    }

    fn run_inner(
        self,
        post: Option<Arc<PostHandler>>,
        router: Option<Arc<RouterHandler>>,
        #[cfg(feature = "profiler")] ws: Option<(Arc<WsMatcher>, Arc<WsHandler>)>,
    ) -> io::Result<()> {
        struct ConnectionQueue {
            pending: VecDeque<TcpStream>,
            idle_workers: usize,
            total_workers: usize,
            closed: bool,
        }

        let Self {
            root,
            mounts,
            listener,
            shutdown,
        } = self;
        let root = Arc::new(root);
        let mounts = Arc::new(mounts);
        let pool = Arc::new((
            Mutex::new(ConnectionQueue {
                pending: VecDeque::new(),
                idle_workers: 0,
                total_workers: 0,
                closed: false,
            }),
            Condvar::new(),
        ));
        let mut workers = Vec::new();
        let spawn_worker = |index: usize,
                            pool: Arc<(Mutex<ConnectionQueue>, Condvar)>,
                            root: Arc<PathBuf>,
                            mounts: Arc<HashMap<PathBuf, PathBuf>>,
                            stopped: Arc<AtomicBool>,
                            post: Option<Arc<PostHandler>>,
                            router: Option<Arc<RouterHandler>>,
                            #[cfg(feature = "profiler")] ws: Option<(
                                Arc<WsMatcher>,
                                Arc<WsHandler>,
                            )>|
         -> io::Result<thread::JoinHandle<()>> {
            thread::Builder::new()
                .name(format!("falx-http-{index}"))
                .spawn(move || {
                    let (lock, cvar) = &*pool;
                    loop {
                        let stream = {
                            let Ok(mut state) = lock.lock() else {
                                return;
                            };
                            loop {
                                if let Some(stream) = state.pending.pop_front() {
                                    break stream;
                                }
                                if state.closed || stopped.load(Ordering::Acquire) {
                                    return;
                                }
                                state.idle_workers += 1;
                                let Ok(guard) = cvar.wait(state) else {
                                    return;
                                };
                                state = guard;
                                state.idle_workers = state.idle_workers.saturating_sub(1);
                            }
                        };
                        if stopped.load(Ordering::Acquire) {
                            return;
                        }
                        if let Err(error) = handle_connection(
                            stream,
                            &root,
                            &mounts,
                            post.as_deref(),
                            router.as_deref(),
                            #[cfg(feature = "profiler")]
                            ws.as_ref(),
                            &stopped,
                        ) {
                            if !matches!(
                                error.kind(),
                                io::ErrorKind::ConnectionReset
                                    | io::ErrorKind::ConnectionAborted
                                    | io::ErrorKind::BrokenPipe
                            ) {
                                log::warn!(target: "falx::platform", "HTTP connection: {error}");
                            }
                        }
                    }
                })
        };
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
                let (lock, cvar) = &*pool;
                let mut state = match lock.lock() {
                    Ok(guard) => guard,
                    Err(_) => {
                        return Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "HTTP worker pool poisoned",
                        ));
                    }
                };
                while state.pending.len() >= MAX_CONCURRENT_CONNECTIONS
                    && !shutdown.stopped.load(Ordering::Acquire)
                {
                    let Ok((guard, _)) = cvar.wait_timeout(state, Duration::from_millis(50)) else {
                        return Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "HTTP worker pool poisoned",
                        ));
                    };
                    state = guard;
                }
                if shutdown.stopped.load(Ordering::Acquire) {
                    break;
                }
                state.pending.push_back(stream);
                let spawn_index = if state.pending.len() > state.idle_workers
                    && state.total_workers < MAX_CONCURRENT_CONNECTIONS
                {
                    let idx = state.total_workers;
                    state.total_workers += 1;
                    Some(idx)
                } else {
                    None
                };
                drop(state);
                if let Some(index) = spawn_index {
                    workers.push(spawn_worker(
                        index,
                        pool.clone(),
                        root.clone(),
                        mounts.clone(),
                        shutdown.stopped.clone(),
                        post.clone(),
                        router.clone(),
                        #[cfg(feature = "profiler")]
                        ws.clone(),
                    )?);
                } else {
                    cvar.notify_one();
                }
            }
            Ok(())
        })();
        shutdown.stopped.store(true, Ordering::Release);
        {
            let (lock, cvar) = &*pool;
            if let Ok(mut state) = lock.lock() {
                state.closed = true;
                state.pending.clear();
            }
            cvar.notify_all();
        }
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
        client
            .write_all(b"GET / HTTP/1.1\r\nConnection: close\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        assert!(response.ends_with("editor"));
        shutdown.stop();
        worker.join().unwrap().unwrap();
        assert!(TcpStream::connect(address).is_err());
    }
    #[test]
    fn keep_alive_serves_multiple_sequential_requests_on_single_tcp_stream() {
        let fixture = Fixture::new();
        let server = StaticServer::bind(&fixture.0, 0).unwrap();
        let address = server.address();
        let shutdown = server.shutdown_handle();
        let worker = thread::spawn(move || server.run());
        let mut client = TcpStream::connect(address).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        let read_one = |stream: &mut TcpStream, buf: &mut Vec<u8>| -> (String, Vec<u8>) {
            let end = loop {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos;
                }
                let mut tmp = [0_u8; 1024];
                let n = stream.read(&mut tmp).unwrap();
                assert!(n > 0, "unexpected EOF while reading keep-alive headers");
                buf.extend_from_slice(&tmp[..n]);
            };
            let head = String::from_utf8(buf[..end].to_vec()).unwrap();
            buf.drain(..end + 4);
            let content_len: usize = head
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap();
            while buf.len() < content_len {
                let mut tmp = [0_u8; 1024];
                let n = stream.read(&mut tmp).unwrap();
                assert!(n > 0, "unexpected EOF while reading keep-alive body");
                buf.extend_from_slice(&tmp[..n]);
            }
            let body: Vec<u8> = buf.drain(..content_len).collect();
            (head, body)
        };

        let mut buf = Vec::new();
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let (head1, body1) = read_one(&mut client, &mut buf);
        assert!(head1.starts_with("HTTP/1.1 200"));
        assert!(head1.contains("Connection: keep-alive"));
        assert_eq!(body1, b"editor");

        client
            .write_all(b"GET /runtime.wasm HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let (head2, body2) = read_one(&mut client, &mut buf);
        assert!(head2.starts_with("HTTP/1.1 200"));
        assert!(head2.contains("Connection: keep-alive"));
        assert_eq!(body2, b"0123456789");

        // Verify Shutdown::stop() finishes promptly even while a keep-alive client stays connected.
        let stop_started = Instant::now();
        shutdown.stop();
        worker.join().unwrap().unwrap();
        assert!(
            stop_started.elapsed() < Duration::from_secs(2),
            "shutdown stalled for {:?}",
            stop_started.elapsed()
        );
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
            write!(client, "GET {path} HTTP/1.1\r\nConnection: close\r\n\r\n").unwrap();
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
                handle(&mut stream, &root, &HashMap::new(), None, None).unwrap();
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
    fn static_encoding_respects_preferences_and_range_offsets() {
        let fixture = Fixture::new();
        let get = |headers: &str| {
            fixture.request(&format!("GET /runtime.wasm HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{headers}\r\n\r\n"))
        };
        let (plain, bytes) = get("Accept-Encoding: br");
        assert_eq!(bytes, b"0123456789");
        assert!(plain.contains("Vary: Accept-Encoding"));
        // Encoded "0123456789". Use valid streams even on hosts with HTTP filtering.
        let br: &[u8] = &[139, 4, 128, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 3];
        let gzip: &[u8] = &[
            31, 139, 8, 0, 0, 0, 0, 0, 0, 10, 51, 48, 52, 50, 54, 49, 53, 51, 183, 176, 4, 0,
            198, 199, 132, 166, 10, 0, 0, 0,
        ];
        fs::write(fixture.0.join("runtime.wasm.br"), br).unwrap();
        fs::write(fixture.0.join("runtime.wasm.gz"), gzip).unwrap();
        let (headers, body) = get("Accept-Encoding: gzip, BR");
        assert_eq!(body, br);
        assert!(headers.contains("Content-Encoding: br"));
        assert!(headers.contains("Content-Type: application/wasm"));
        assert!(headers.contains("Content-Length: 14"));
        assert_eq!(get("Accept-Encoding: br;q=0.1, gzip;q=0.9").1, gzip);
        assert_eq!(get("Accept-Encoding: br;q=0\r\nAccept-Encoding: *").1, gzip);
        assert_eq!(get("Accept-Encoding: br;q=0, gzip;q=0").1, b"0123456789");
        assert_eq!(get("Accept-Encoding: identity;q=1, gzip;q=0.5").1, b"0123456789");
        assert!(get("Accept-Encoding: *;q=0").0.starts_with("HTTP/1.1 406"));
        let (headers, body) = get("Accept-Encoding: br\r\nRange: bytes=2-4");
        assert_eq!(body, b"234");
        assert!(headers.contains("Content-Range: bytes 2-4/10"));
        assert!(!headers.contains("Content-Encoding"));
        let (head, bytes) = fixture.request("HEAD /runtime.wasm HTTP/1.1\r\nHost: localhost\r\nAccept-Encoding: gzip\r\nConnection: close\r\n\r\n");
        assert!(head.contains("Content-Encoding: gzip"));
        assert!(head.contains("Content-Length: 30"));
        assert!(bytes.is_empty());
        // A newly published original must never use a stale sibling.
        File::options().write(true).open(fixture.0.join("runtime.wasm.br")).unwrap().set_modified(UNIX_EPOCH).unwrap();
        assert_eq!(get("Accept-Encoding: br").1, b"0123456789");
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

    #[test]
    fn router_allows_same_origin_non_loopback_host_and_blocks_cross_origin() {
        let fixture = Fixture::new();
        let server = StaticServer::bind_addr("127.0.0.1", 0, &fixture.0).unwrap();
        let address = server.address();
        let shutdown = server.shutdown_handle();
        let worker = thread::spawn(move || {
            server.run_router(|req| {
                if req.method == "PUT" && req.path == "/api/test" {
                    RouteResult::Handled(HttpResponse::text(200, "ok"))
                } else {
                    RouteResult::NotHandled
                }
            })
        });
        let send = |raw: &str| {
            let mut client = TcpStream::connect(address).unwrap();
            client.write_all(raw.as_bytes()).unwrap();
            let mut resp = String::new();
            client.read_to_string(&mut resp).unwrap();
            resp
        };
        let same_lan = send(
            "PUT /api/test HTTP/1.1\r\nHost: 192.168.1.25:8810\r\nOrigin: http://192.168.1.25:8810\r\nConnection: close\r\nContent-Length: 2\r\n\r\nhi",
        );
        assert!(same_lan.starts_with("HTTP/1.1 200"), "got: {same_lan}");
        let cross = send(
            "PUT /api/test HTTP/1.1\r\nHost: 192.168.1.25:8810\r\nOrigin: http://evil.example\r\nConnection: close\r\nContent-Length: 2\r\n\r\nhi",
        );
        assert!(cross.starts_with("HTTP/1.1 403"), "got: {cross}");
        shutdown.stop();
        worker.join().unwrap().unwrap();
    }
}
