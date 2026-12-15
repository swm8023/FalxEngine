use super::collector::*;
use super::protocol::*;
use crate::platform::{
    http_server::WsUpgradeRequest,
    websocket::{WsFrame, WsWriter},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const DEFAULT_PROFILER_PORT: u16 = 9100;
pub const REMOTE_WIRE_VERSION: u16 = 1;
const MAX_WIRE_FRAME_BYTES: usize = 32 * 1024 * 1024;

pub const MSG_HELLO_REQ: u8 = 1;
pub const MSG_HELLO_ACK: u8 = 2;
pub const MSG_LIST_INSTANCES: u8 = 3;
pub const MSG_INSTANCES_RESP: u8 = 4;
pub const MSG_SELECT_INSTANCE: u8 = 5;
pub const MSG_START_CAPTURE: u8 = 6;
pub const MSG_STOP_CAPTURE: u8 = 7;
pub const MSG_SET_CATEGORIES: u8 = 8;
pub const MSG_PROFILER_CHUNK: u8 = 9;
pub const MSG_ERROR: u8 = 10;
pub const MSG_STATUS: u8 = 11;
pub const MSG_PING: u8 = 12;
pub const MSG_PONG: u8 = 13;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfilerListenConfig {
    pub host: String,
    pub port: u16,
    pub enabled: bool,
}

impl Default for ProfilerListenConfig {
    fn default() -> Self {
        Self {
            host: "0.0.0.0".into(),
            port: DEFAULT_PROFILER_PORT,
            enabled: true,
        }
    }
}

impl ProfilerListenConfig {
    pub fn bind_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    pub fn parse_toml(text: &str) -> Self {
        let mut cfg = Self::default();
        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim().trim_matches('"').trim_matches('\'');
            match key {
                "host" if !val.is_empty() => cfg.host = val.to_owned(),
                "port" => {
                    if let Ok(p) = val.parse::<u16>() {
                        cfg.port = p;
                    }
                }
                "enabled" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.enabled = b;
                    }
                }
                _ => {}
            }
        }
        cfg
    }

    pub fn to_toml(&self) -> String {
        format!(
            "enabled = {}\nhost = \"{}\"\nport = {}\n",
            self.enabled, self.host, self.port
        )
    }
}

/// Precedence: CLI `--profiler-bind` / `--profiler-port` > local `profiler.toml` > defaults.
pub fn resolve_native_config(
    cli_bind: Option<&str>,
    cli_port: Option<u16>,
    file_toml: Option<&str>,
) -> ProfilerListenConfig {
    let mut cfg = file_toml
        .map(ProfilerListenConfig::parse_toml)
        .unwrap_or_default();
    if let Some(bind) = cli_bind {
        if let Some((h, p)) = bind.rsplit_once(':') {
            if !h.is_empty() {
                cfg.host = h.to_owned();
            }
            if let Ok(port) = p.parse::<u16>() {
                cfg.port = port;
            }
        } else if !bind.is_empty() {
            cfg.host = bind.to_owned();
        }
    }
    if let Some(port) = cli_port {
        cfg.port = port;
    }
    cfg
}

/// Precedence: `external_data_path()/profiler.toml` > APK bundled `profiler.toml` > defaults.
pub fn resolve_android_config(
    external_toml: Option<&str>,
    apk_toml: Option<&str>,
) -> ProfilerListenConfig {
    if let Some(ext) = external_toml {
        return ProfilerListenConfig::parse_toml(ext);
    }
    if let Some(apk) = apk_toml {
        return ProfilerListenConfig::parse_toml(apk);
    }
    ProfilerListenConfig::default()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloRequest {
    pub protocol_version: u16,
    pub client: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebInstanceInfo {
    pub id: String,
    pub label: String,
    pub user_agent: String,
    pub connected_at_ms: u64,
    pub capturing: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloAck {
    pub protocol_version: u16,
    pub target_kind: String,
    pub platform: String,
    pub target_name: String,
    pub adapter_name: String,
    pub capabilities: u32,
    pub gpu_timestamps: bool,
    pub gpu_calibrated: bool,
    #[serde(default)]
    pub sentinel: String,
    #[serde(default)]
    pub instances: Vec<WebInstanceInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectInstanceRequest {
    pub instance_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartCaptureRequest {
    #[serde(default)]
    pub session_id: u64,
    #[serde(default = "default_all_cats")]
    pub category_mask: u64,
}

fn default_all_cats() -> u64 {
    CAT_ALL
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCategoriesRequest {
    pub category_mask: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusNotice {
    pub state: String,
    pub session_id: u64,
    #[serde(default)]
    pub instance_id: Option<String>,
}

pub fn write_wire_frame(stream: &mut impl Write, msg_type: u8, payload: &[u8]) -> io::Result<()> {
    let len = payload.len();
    if len > MAX_WIRE_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "wire frame exceeds maximum size",
        ));
    }
    let mut header = [0_u8; 5];
    header[0] = msg_type;
    header[1..5].copy_from_slice(&(len as u32).to_le_bytes());
    stream.write_all(&header)?;
    if !payload.is_empty() {
        stream.write_all(payload)?;
    }
    stream.flush()
}

pub fn write_wire_json<T: Serialize>(
    stream: &mut impl Write,
    msg_type: u8,
    value: &T,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    write_wire_frame(stream, msg_type, &bytes)
}

pub enum ReadWireResult {
    Frame(u8, Vec<u8>),
    Timeout,
    Closed,
}

pub fn read_wire_frame(stream: &mut impl Read) -> io::Result<ReadWireResult> {
    let mut header = [0_u8; 5];
    match stream.read(&mut header[..1]) {
        Ok(0) => return Ok(ReadWireResult::Closed),
        Ok(_) => {}
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            return Ok(ReadWireResult::Timeout);
        }
        Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(ReadWireResult::Timeout),
        Err(e) => return Err(e),
    }
    stream.read_exact(&mut header[1..5])?;
    let msg_type = header[0];
    let len = u32::from_le_bytes([header[1], header[2], header[3], header[4]]) as usize;
    if len > MAX_WIRE_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "wire frame length exceeds limit",
        ));
    }
    let mut payload = vec![0_u8; len];
    if len > 0 {
        stream.read_exact(&mut payload)?;
    }
    Ok(ReadWireResult::Frame(msg_type, payload))
}

pub fn platform_label(p: PlatformKind) -> &'static str {
    match p {
        PlatformKind::Unknown => "unknown",
        PlatformKind::WebEditor => "web-editor",
        PlatformKind::WebPlayer => "web-player",
        PlatformKind::WindowsDx12 => "windows-dx12",
        PlatformKind::WindowsVulkan => "windows-vulkan",
        PlatformKind::AndroidVulkan => "android-vulkan",
    }
}

pub struct ProfilerTcpServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl ProfilerTcpServer {
    pub fn start(
        bind_addr: &str,
        platform: PlatformKind,
        target_name: String,
        adapter_name: String,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(bind_addr)?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        configure_target(platform, &target_name, &adapter_name);

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("FalxProfilerNet".into())
            .spawn(move || {
                run_tcp_standby_loop(listener, stop_bg, platform, target_name, adapter_name);
            })?;
        Ok(Self {
            addr,
            stop,
            handle: Some(handle),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.addr
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ProfilerTcpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_tcp_standby_loop(
    listener: TcpListener,
    stop: Arc<AtomicBool>,
    platform: PlatformKind,
    target_name: String,
    adapter_name: String,
) {
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                handle_single_remote_session(
                    stream,
                    &stop,
                    platform,
                    &target_name,
                    &adapter_name,
                );
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn handle_single_remote_session(
    mut stream: TcpStream,
    stop: &AtomicBool,
    platform: PlatformKind,
    target_name: &str,
    adapter_name: &str,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    // 1. Handshake
    let hello = match read_wire_frame(&mut stream) {
        Ok(ReadWireResult::Frame(MSG_HELLO_REQ, bytes)) => {
            serde_json::from_slice::<HelloRequest>(&bytes).ok()
        }
        _ => None,
    };
    let Some(req) = hello else {
        let _ = write_wire_frame(&mut stream, MSG_ERROR, b"expected profiler HELLO handshake");
        return;
    };
    if req.protocol_version != REMOTE_WIRE_VERSION {
        let msg = format!(
            "incompatible profiler protocol version {} (expected {})",
            req.protocol_version, REMOTE_WIRE_VERSION
        );
        let _ = write_wire_frame(&mut stream, MSG_ERROR, msg.as_bytes());
        return;
    }

    let hud = hud_snapshot();
    let gpu_timestamps = (hud.flags & HUD_FLAG_GPU_SUPPORTED) != 0;
    let gpu_calibrated = (hud.flags & HUD_FLAG_GPU_CALIBRATED) != 0;
    let ack = HelloAck {
        protocol_version: REMOTE_WIRE_VERSION,
        target_kind: if platform == PlatformKind::AndroidVulkan {
            "android".into()
        } else {
            "native".into()
        },
        platform: platform_label(platform).into(),
        target_name: target_name.to_owned(),
        adapter_name: adapter_name.to_owned(),
        capabilities: CAP_MULTI_THREAD_CPU
            | CAP_REMOTE_CAPABLE
            | if gpu_timestamps {
                CAP_GPU_TIMESTAMPS
            } else {
                0
            },
        gpu_timestamps,
        gpu_calibrated,
        sentinel: PROFILER_RUNTIME_SENTINEL.into(),
        instances: Vec::new(),
    };
    if write_wire_json(&mut stream, MSG_HELLO_ACK, &ack).is_err() {
        return;
    }

    // Enter standby mode (no detailed capture until MSG_START_CAPTURE).
    let _ = stream.set_read_timeout(Some(Duration::from_millis(16)));
    let mut active_session: u64 = 0;

    while !stop.load(Ordering::Acquire) {
        if active_session != 0 {
            for chunk in drain_chunks() {
                if write_wire_frame(&mut stream, MSG_PROFILER_CHUNK, &chunk).is_err() {
                    stop_session(SessionEndReason::Disconnected);
                    return;
                }
            }
        }

        match read_wire_frame(&mut stream) {
            Ok(ReadWireResult::Timeout) => continue,
            Ok(ReadWireResult::Closed) => break,
            Ok(ReadWireResult::Frame(msg_type, payload)) => match msg_type {
                MSG_START_CAPTURE => {
                    let req = serde_json::from_slice::<StartCaptureRequest>(&payload)
                        .unwrap_or(StartCaptureRequest {
                            session_id: 0,
                            category_mask: CAT_ALL,
                        });
                    if active_session != 0 {
                        stop_session(SessionEndReason::Stopped);
                        for chunk in drain_chunks() {
                            let _ = write_wire_frame(&mut stream, MSG_PROFILER_CHUNK, &chunk);
                        }
                    }
                    active_session = if req.session_id > 0 {
                        start_session_with_id(req.session_id, req.category_mask)
                    } else {
                        start_session(req.category_mask)
                    };
                    if write_wire_json(
                        &mut stream,
                        MSG_STATUS,
                        &StatusNotice {
                            state: "capturing".into(),
                            session_id: active_session,
                            instance_id: None,
                        },
                    )
                    .is_err()
                    {
                        break;
                    }
                }
                MSG_STOP_CAPTURE => {
                    if active_session != 0 {
                        stop_session(SessionEndReason::Stopped);
                        for chunk in drain_chunks() {
                            if write_wire_frame(&mut stream, MSG_PROFILER_CHUNK, &chunk).is_err() {
                                return;
                            }
                        }
                        active_session = 0;
                    }
                    if write_wire_json(
                        &mut stream,
                        MSG_STATUS,
                        &StatusNotice {
                            state: "standby".into(),
                            session_id: 0,
                            instance_id: None,
                        },
                    )
                    .is_err()
                    {
                        break;
                    }
                }
                MSG_SET_CATEGORIES => {
                    if let Ok(req) = serde_json::from_slice::<SetCategoriesRequest>(&payload) {
                        set_category_mask(req.category_mask);
                    }
                }
                MSG_PING => {
                    let _ = write_wire_frame(&mut stream, MSG_PONG, &payload);
                }
                _ => {}
            },
            Err(_) => break,
        }
    }

    if active_session != 0 {
        stop_session(SessionEndReason::Disconnected);
        let _ = drain_chunks();
    }
}

// --- Web Release Server Multi-Instance Profiler Relay ---

struct RegisteredBrowserInstance {
    info: WebInstanceInfo,
    adapter_name: String,
    gpu_timestamps: bool,
    ws_writer: Arc<Mutex<WsWriter>>,
    chunk_sink: Option<SyncSender<RelayEvent>>,
}

enum RelayEvent {
    Chunk(Vec<u8>),
    Disconnected(String),
}

struct WebRelayState {
    instances: HashMap<String, RegisteredBrowserInstance>,
    next_id: u64,
}

/// Relays registered Web player browser instances (connected over same-origin WebSocket)
/// to an editor connected via the unified single-connection TCP control port.
pub struct WebProfilerRelay {
    state: Arc<Mutex<WebRelayState>>,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowserRegisterMsg {
    #[serde(default)]
    r#type: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    user_agent: String,
    #[serde(default)]
    adapter_name: String,
    #[serde(default)]
    gpu_timestamps: bool,
}

impl WebProfilerRelay {
    pub fn start(bind_addr: &str) -> io::Result<Self> {
        let listener = TcpListener::bind(bind_addr)?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let state = Arc::new(Mutex::new(WebRelayState {
            instances: HashMap::new(),
            next_id: 1,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let state_bg = Arc::clone(&state);
        let handle = thread::Builder::new()
            .name("FalxWebProfRelay".into())
            .spawn(move || {
                while !stop_bg.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            handle_web_relay_editor(stream, &state_bg, &stop_bg);
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(25));
                        }
                        Err(_) => {
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
            })?;
        Ok(Self {
            state,
            addr,
            stop,
            handle: Some(handle),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.addr
    }

    pub fn ws_handler(&self) -> impl Fn(WsUpgradeRequest) + Send + Sync + 'static {
        let state = Arc::clone(&self.state);
        move |mut req: WsUpgradeRequest| {
            let _ = req.stream.set_read_timeout(Some(Duration::from_millis(50)));
            let Ok(writer) = req.stream.clone_writer() else {
                return;
            };
            let writer = Arc::new(Mutex::new(writer));
            let instance_id = {
                let mut g = state.lock().unwrap();
                let id = format!("web-{}", g.next_id);
                g.next_id += 1;
                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let default_ua = req
                    .headers
                    .get("user-agent")
                    .cloned()
                    .unwrap_or_else(|| "Browser".into());
                g.instances.insert(
                    id.clone(),
                    RegisteredBrowserInstance {
                        info: WebInstanceInfo {
                            id: id.clone(),
                            label: format!("Web Player ({id})"),
                            user_agent: default_ua,
                            connected_at_ms: now_ms,
                            capturing: false,
                        },
                        adapter_name: String::new(),
                        gpu_timestamps: false,
                        ws_writer: Arc::clone(&writer),
                        chunk_sink: None,
                    },
                );
                id
            };

            let _ = writer.lock().unwrap().send_text(
                &serde_json::json!({
                    "type": "registered",
                    "instanceId": instance_id,
                })
                .to_string(),
            );

            while !req.stopped.load(Ordering::Acquire) {
                match req.stream.read_frame() {
                    Ok(Some(WsFrame::Text(txt))) => {
                        if let Ok(msg) = serde_json::from_str::<BrowserRegisterMsg>(&txt)
                            && msg.r#type == "register"
                        {
                            let mut g = state.lock().unwrap();
                            if let Some(inst) = g.instances.get_mut(&instance_id) {
                                if !msg.label.is_empty() {
                                    inst.info.label = msg.label;
                                }
                                if !msg.user_agent.is_empty() {
                                    inst.info.user_agent = msg.user_agent;
                                }
                                if !msg.adapter_name.is_empty() {
                                    inst.adapter_name = msg.adapter_name;
                                }
                                inst.gpu_timestamps = msg.gpu_timestamps;
                            }
                        }
                    }
                    Ok(Some(WsFrame::Binary(bytes))) => {
                        let sink = {
                            let g = state.lock().unwrap();
                            g.instances
                                .get(&instance_id)
                                .and_then(|i| i.chunk_sink.clone())
                        };
                        if let Some(tx) = sink {
                            // Bounded non-blocking forward to keep browser socket responsive.
                            let _ = tx.try_send(RelayEvent::Chunk(bytes));
                        }
                    }
                    Ok(Some(WsFrame::Ping(_)) | Some(WsFrame::Pong(_))) => {}
                    Ok(Some(WsFrame::Close) | None) => break,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => break,
                }
            }

            // Unregister browser instance and notify any active editor session.
            let sink = {
                let mut g = state.lock().unwrap();
                g.instances.remove(&instance_id).and_then(|i| i.chunk_sink)
            };
            if let Some(tx) = sink {
                let _ = tx.try_send(RelayEvent::Disconnected(instance_id));
            }
        }
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WebProfilerRelay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn list_web_instances(state: &Arc<Mutex<WebRelayState>>) -> Vec<WebInstanceInfo> {
    let g = state.lock().unwrap();
    let mut out: Vec<_> = g.instances.values().map(|i| i.info.clone()).collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn send_to_web_instance(
    state: &Arc<Mutex<WebRelayState>>,
    instance_id: &str,
    json: serde_json::Value,
    capturing_flag: Option<bool>,
) -> bool {
    let writer = {
        let mut g = state.lock().unwrap();
        let Some(inst) = g.instances.get_mut(instance_id) else {
            return false;
        };
        if let Some(c) = capturing_flag {
            inst.info.capturing = c;
        }
        Arc::clone(&inst.ws_writer)
    };
    writer.lock().unwrap().send_text(&json.to_string()).is_ok()
}

fn handle_web_relay_editor(
    mut stream: TcpStream,
    state: &Arc<Mutex<WebRelayState>>,
    stop: &AtomicBool,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let hello = match read_wire_frame(&mut stream) {
        Ok(ReadWireResult::Frame(MSG_HELLO_REQ, bytes)) => {
            serde_json::from_slice::<HelloRequest>(&bytes).ok()
        }
        _ => None,
    };
    let Some(req) = hello else {
        let _ = write_wire_frame(&mut stream, MSG_ERROR, b"expected profiler HELLO handshake");
        return;
    };
    if req.protocol_version != REMOTE_WIRE_VERSION {
        let msg = format!(
            "incompatible profiler protocol version {} (expected {})",
            req.protocol_version, REMOTE_WIRE_VERSION
        );
        let _ = write_wire_frame(&mut stream, MSG_ERROR, msg.as_bytes());
        return;
    }

    let instances = list_web_instances(state);
    let ack = HelloAck {
        protocol_version: REMOTE_WIRE_VERSION,
        target_kind: "web_relay".into(),
        platform: "web-player".into(),
        target_name: "Falx Web Server".into(),
        adapter_name: String::new(),
        capabilities: CAP_REMOTE_CAPABLE,
        gpu_timestamps: false,
        gpu_calibrated: false,
        sentinel: PROFILER_RUNTIME_SENTINEL.into(),
        instances,
    };
    if write_wire_json(&mut stream, MSG_HELLO_ACK, &ack).is_err() {
        return;
    }

    let _ = stream.set_read_timeout(Some(Duration::from_millis(16)));
    let mut selected_instance: Option<String> = None;
    let mut active_rx: Option<Receiver<RelayEvent>> = None;
    let mut active_session: u64 = 0;

    let detach = |state: &Arc<Mutex<WebRelayState>>, sel: &Option<String>, was_capturing: bool| {
        if let Some(id) = sel {
            if was_capturing {
                let _ = send_to_web_instance(
                    state,
                    id,
                    serde_json::json!({ "type": "stop" }),
                    Some(false),
                );
            }
            let mut g = state.lock().unwrap();
            if let Some(inst) = g.instances.get_mut(id) {
                inst.chunk_sink = None;
                inst.info.capturing = false;
            }
        }
    };

    while !stop.load(Ordering::Acquire) {
        if let Some(rx) = active_rx.as_ref() {
            let mut disconnected_inst = false;
            loop {
                match rx.try_recv() {
                    Ok(RelayEvent::Chunk(chunk)) => {
                        if write_wire_frame(&mut stream, MSG_PROFILER_CHUNK, &chunk).is_err() {
                            detach(state, &selected_instance, active_session != 0);
                            return;
                        }
                    }
                    Ok(RelayEvent::Disconnected(id)) => {
                        disconnected_inst = true;
                        let _ = write_wire_frame(
                            &mut stream,
                            MSG_ERROR,
                            format!("web instance {id} disconnected").as_bytes(),
                        );
                        let _ = write_wire_json(
                            &mut stream,
                            MSG_STATUS,
                            &StatusNotice {
                                state: "disconnected".into(),
                                session_id: active_session,
                                instance_id: Some(id),
                            },
                        );
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected_inst = true;
                        break;
                    }
                }
            }
            if disconnected_inst {
                selected_instance = None;
                active_rx = None;
                active_session = 0;
            }
        }

        match read_wire_frame(&mut stream) {
            Ok(ReadWireResult::Timeout) => continue,
            Ok(ReadWireResult::Closed) => break,
            Ok(ReadWireResult::Frame(msg_type, payload)) => match msg_type {
                MSG_LIST_INSTANCES => {
                    let list = list_web_instances(state);
                    if write_wire_json(&mut stream, MSG_INSTANCES_RESP, &list).is_err() {
                        break;
                    }
                }
                MSG_SELECT_INSTANCE => {
                    let Ok(req) = serde_json::from_slice::<SelectInstanceRequest>(&payload) else {
                        let _ = write_wire_frame(&mut stream, MSG_ERROR, b"invalid select request");
                        continue;
                    };
                    detach(state, &selected_instance, active_session != 0);
                    active_session = 0;
                    let (tx, rx) = mpsc::sync_channel::<RelayEvent>(256);
                    let found = {
                        let mut g = state.lock().unwrap();
                        if let Some(inst) = g.instances.get_mut(&req.instance_id) {
                            inst.chunk_sink = Some(tx);
                            Some((inst.adapter_name.clone(), inst.gpu_timestamps))
                        } else {
                            None
                        }
                    };
                    if found.is_some() {
                        selected_instance = Some(req.instance_id.clone());
                        active_rx = Some(rx);
                        let _ = write_wire_json(
                            &mut stream,
                            MSG_STATUS,
                            &StatusNotice {
                                state: "standby".into(),
                                session_id: 0,
                                instance_id: selected_instance.clone(),
                            },
                        );
                    } else {
                        selected_instance = None;
                        active_rx = None;
                        let _ = write_wire_frame(
                            &mut stream,
                            MSG_ERROR,
                            format!("web instance {} is offline", req.instance_id).as_bytes(),
                        );
                    }
                }
                MSG_START_CAPTURE => {
                    let Some(inst_id) = selected_instance.clone() else {
                        let _ = write_wire_frame(
                            &mut stream,
                            MSG_ERROR,
                            b"select a web browser instance before starting capture",
                        );
                        continue;
                    };
                    let req = serde_json::from_slice::<StartCaptureRequest>(&payload)
                        .unwrap_or(StartCaptureRequest {
                            session_id: 0,
                            category_mask: CAT_ALL,
                        });
                    static NEXT_WEB_SID: AtomicU64 = AtomicU64::new(1000);
                    let sid = if req.session_id > 0 {
                        req.session_id
                    } else {
                        NEXT_WEB_SID.fetch_add(1, Ordering::AcqRel)
                    };
                    if send_to_web_instance(
                        state,
                        &inst_id,
                        serde_json::json!({
                            "type": "start",
                            "sessionId": sid,
                            "categoryMaskLo": (req.category_mask & 0xffff_ffff) as u32,
                            "categoryMaskHi": (req.category_mask >> 32) as u32,
                        }),
                        Some(true),
                    ) {
                        active_session = sid;
                        let _ = write_wire_json(
                            &mut stream,
                            MSG_STATUS,
                            &StatusNotice {
                                state: "capturing".into(),
                                session_id: sid,
                                instance_id: Some(inst_id),
                            },
                        );
                    } else {
                        let _ = write_wire_frame(
                            &mut stream,
                            MSG_ERROR,
                            b"failed sending start to web instance",
                        );
                    }
                }
                MSG_STOP_CAPTURE => {
                    if let Some(inst_id) = selected_instance.clone() {
                        let _ = send_to_web_instance(
                            state,
                            &inst_id,
                            serde_json::json!({ "type": "stop" }),
                            Some(false),
                        );
                        // Give browser brief window to flush final SessionEnd chunk.
                        thread::sleep(Duration::from_millis(40));
                        if let Some(rx) = active_rx.as_ref() {
                            while let Ok(RelayEvent::Chunk(chunk)) = rx.try_recv() {
                                let _ = write_wire_frame(&mut stream, MSG_PROFILER_CHUNK, &chunk);
                            }
                        }
                    }
                    active_session = 0;
                    let _ = write_wire_json(
                        &mut stream,
                        MSG_STATUS,
                        &StatusNotice {
                            state: "standby".into(),
                            session_id: 0,
                            instance_id: selected_instance.clone(),
                        },
                    );
                }
                MSG_SET_CATEGORIES => {
                    if let Some(inst_id) = selected_instance.clone()
                        && let Ok(req) = serde_json::from_slice::<SetCategoriesRequest>(&payload)
                    {
                        let _ = send_to_web_instance(
                            state,
                            &inst_id,
                            serde_json::json!({
                                "type": "setCategories",
                                "categoryMaskLo": (req.category_mask & 0xffff_ffff) as u32,
                                "categoryMaskHi": (req.category_mask >> 32) as u32,
                            }),
                            None,
                        );
                    }
                }
                MSG_PING => {
                    let _ = write_wire_frame(&mut stream, MSG_PONG, &payload);
                }
                _ => {}
            },
            Err(_) => break,
        }
    }

    detach(state, &selected_instance, active_session != 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static REMOTE_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn runtime_config_precedence_for_native_and_android() {
        let toml = "host = \"192.168.1.5\"\nport = 9200\n";
        let from_file = resolve_native_config(None, None, Some(toml));
        assert_eq!(from_file.host, "192.168.1.5");
        assert_eq!(from_file.port, 9200);

        let cli_override = resolve_native_config(Some("127.0.0.1:9300"), Some(9400), Some(toml));
        assert_eq!(cli_override.host, "127.0.0.1");
        assert_eq!(cli_override.port, 9400);

        let apk = "port = 9150\n";
        let ext = "host = \"0.0.0.0\"\nport = 9188\n";
        assert_eq!(resolve_android_config(Some(ext), Some(apk)).port, 9188);
        assert_eq!(resolve_android_config(None, Some(apk)).port, 9150);
        assert_eq!(resolve_android_config(None, None).port, DEFAULT_PROFILER_PORT);
    }

    #[test]
    fn single_bidirectional_tcp_session_supports_standby_start_stop_restart_and_reconnect() {
        let _lock = REMOTE_TEST_LOCK.lock().unwrap();
        let server = ProfilerTcpServer::start(
            "127.0.0.1:0",
            PlatformKind::WindowsDx12,
            "FalxGame".into(),
            "DX12: TestAdapter".into(),
        )
        .unwrap();
        let addr = server.address();

        // First client connects and enters standby.
        let mut client = TcpStream::connect(addr).unwrap();
        client
            .set_read_timeout(Some(Duration::from_millis(120)))
            .unwrap();
        write_wire_json(
            &mut client,
            MSG_HELLO_REQ,
            &HelloRequest {
                protocol_version: REMOTE_WIRE_VERSION,
                client: "TestEditor".into(),
            },
        )
        .unwrap();
        let ReadWireResult::Frame(MSG_HELLO_ACK, ack_bytes) = read_wire_frame(&mut client).unwrap()
        else {
            panic!("expected HELLO_ACK");
        };
        let ack: HelloAck = serde_json::from_slice(&ack_bytes).unwrap();
        assert_eq!(ack.target_name, "FalxGame");
        assert_eq!(ack.protocol_version, REMOTE_WIRE_VERSION);

        // In standby, scopes must not produce wire chunks.
        {
            crate::profile_scope!(MODULE_CPU, "StandbyIgnored");
        }
        assert!(matches!(
            read_wire_frame(&mut client).unwrap(),
            ReadWireResult::Timeout
        ));

        // Start capture session #1.
        write_wire_json(
            &mut client,
            MSG_START_CAPTURE,
            &StartCaptureRequest {
                session_id: 11,
                category_mask: CAT_ALL,
            },
        )
        .unwrap();

        // Wait for status and emit a scope.
        let mut saw_capturing = false;
        for _ in 0..10 {
            if let ReadWireResult::Frame(MSG_STATUS, b) = read_wire_frame(&mut client).unwrap() {
                let st: StatusNotice = serde_json::from_slice(&b).unwrap();
                if st.state == "capturing" && st.session_id == 11 {
                    saw_capturing = true;
                    break;
                }
            }
        }
        assert!(saw_capturing);

        {
            crate::profile_scope!(MODULE_CPU, "RemoteCapturedScope");
        }
        flush_current_thread();

        // Stop capture: must receive SessionHeader + EventBatch + SessionEnd and stay connected.
        write_wire_frame(&mut client, MSG_STOP_CAPTURE, &[]).unwrap();
        let mut saw_header = false;
        let mut saw_batch = false;
        let mut saw_end = false;
        let mut saw_standby = false;
        for _ in 0..30 {
            match read_wire_frame(&mut client).unwrap() {
                ReadWireResult::Frame(MSG_PROFILER_CHUNK, raw) => {
                    let (ch, _) = decode_chunk(&raw).unwrap();
                    match ch.payload {
                        ProfilerChunkPayload::SessionHeader(_) => saw_header = true,
                        ProfilerChunkPayload::EventBatch(_) => saw_batch = true,
                        ProfilerChunkPayload::SessionEnd(_) => saw_end = true,
                        _ => {}
                    }
                }
                ReadWireResult::Frame(MSG_STATUS, b) => {
                    let st: StatusNotice = serde_json::from_slice(&b).unwrap();
                    if st.state == "standby" {
                        saw_standby = true;
                        break;
                    }
                }
                ReadWireResult::Timeout => {}
                ReadWireResult::Closed => break,
                _ => {}
            }
        }
        assert!(saw_header && saw_batch && saw_end && saw_standby);

        // Start capture a second time over the SAME connection!
        write_wire_json(
            &mut client,
            MSG_START_CAPTURE,
            &StartCaptureRequest {
                session_id: 12,
                category_mask: CAT_ALL,
            },
        )
        .unwrap();
        let mut saw_second_start = false;
        for _ in 0..10 {
            if let ReadWireResult::Frame(MSG_STATUS, b) = read_wire_frame(&mut client).unwrap() {
                let st: StatusNotice = serde_json::from_slice(&b).unwrap();
                if st.state == "capturing" && st.session_id == 12 {
                    saw_second_start = true;
                    break;
                }
            }
        }
        assert!(saw_second_start);

        // Drop client -> server returns to standby and accepts a new client cleanly.
        drop(client);
        thread::sleep(Duration::from_millis(60));
        assert!(!is_capturing());

        let mut client2 = TcpStream::connect(addr).unwrap();
        client2
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        write_wire_json(
            &mut client2,
            MSG_HELLO_REQ,
            &HelloRequest {
                protocol_version: REMOTE_WIRE_VERSION,
                client: "ReconnectEditor".into(),
            },
        )
        .unwrap();
        assert!(matches!(
            read_wire_frame(&mut client2).unwrap(),
            ReadWireResult::Frame(MSG_HELLO_ACK, _)
        ));
        drop(client2);
        server.stop();
    }

    #[test]
    fn web_profiler_relay_lists_selects_and_switches_between_two_browser_instances() {
        use crate::platform::{
            http_server::{RouteResult, StaticServer},
            websocket::WsStream,
        };

        let root = std::env::temp_dir();
        let http = StaticServer::bind_addr("127.0.0.1", 0, &root).unwrap();
        let http_addr = http.address();
        let shutdown = http.shutdown_handle();

        let relay = WebProfilerRelay::start("127.0.0.1:0").unwrap();
        let relay_addr = relay.address();
        let ws_handler = relay.ws_handler();
        let http_thread = thread::spawn(move || {
            let _ = http.run_router_with_ws(
                |_| RouteResult::NotHandled,
                |p| p == "/__falx_profiler/ws",
                ws_handler,
            );
        });

        // Two browser instances connect and register.
        let mut b1 =
            WsStream::connect(&http_addr.to_string(), &http_addr.to_string(), "/__falx_profiler/ws")
                .unwrap();
        let mut b2 =
            WsStream::connect(&http_addr.to_string(), &http_addr.to_string(), "/__falx_profiler/ws")
                .unwrap();
        let _ = b1.read_frame().unwrap();
        let _ = b2.read_frame().unwrap();
        b1.send_text(r#"{"type":"register","label":"Browser-A","adapterName":"WebGPU-A","gpuTimestamps":true}"#).unwrap();
        b2.send_text(r#"{"type":"register","label":"Browser-B","adapterName":"WebGPU-B","gpuTimestamps":false}"#).unwrap();
        thread::sleep(Duration::from_millis(80));

        // Editor connects to relay control port.
        let mut editor = TcpStream::connect(relay_addr).unwrap();
        editor.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        write_wire_json(
            &mut editor,
            MSG_HELLO_REQ,
            &HelloRequest {
                protocol_version: REMOTE_WIRE_VERSION,
                client: "TestEditor".into(),
            },
        )
        .unwrap();
        let ReadWireResult::Frame(MSG_HELLO_ACK, ack_bytes) = read_wire_frame(&mut editor).unwrap()
        else {
            panic!("expected HELLO_ACK");
        };
        let ack: HelloAck = serde_json::from_slice(&ack_bytes).unwrap();
        assert_eq!(ack.target_kind, "web_relay");
        assert_eq!(ack.instances.len(), 2);
        let id_a = ack
            .instances
            .iter()
            .find(|i| i.label == "Browser-A")
            .unwrap()
            .id
            .clone();
        let id_b = ack
            .instances
            .iter()
            .find(|i| i.label == "Browser-B")
            .unwrap()
            .id
            .clone();

        // Select Browser-A and start capture.
        write_wire_json(
            &mut editor,
            MSG_SELECT_INSTANCE,
            &SelectInstanceRequest {
                instance_id: id_a.clone(),
            },
        )
        .unwrap();
        let _ = read_wire_frame(&mut editor).unwrap();
        write_wire_json(
            &mut editor,
            MSG_START_CAPTURE,
            &StartCaptureRequest {
                session_id: 55,
                category_mask: CAT_ALL,
            },
        )
        .unwrap();
        let _ = read_wire_frame(&mut editor).unwrap();

        // Browser-A receives start command and pushes a binary chunk.
        let WsFrame::Text(start_cmd) = b1.read_frame().unwrap().unwrap() else {
            panic!("expected start text command on Browser-A");
        };
        assert!(start_cmd.contains("\"start\""));
        let sample_chunk = encode_chunk(
            55,
            0,
            0,
            0,
            0,
            &ProfilerChunkPayload::MetadataDelta(MetadataDelta::default()),
        );
        b1.send_binary(&sample_chunk).unwrap();

        let ReadWireResult::Frame(MSG_PROFILER_CHUNK, relayed) =
            read_wire_frame(&mut editor).unwrap()
        else {
            panic!("expected relayed binary chunk");
        };
        assert_eq!(relayed, sample_chunk);

        // Switch selection to Browser-B -> Browser-A receives stop!
        write_wire_json(
            &mut editor,
            MSG_SELECT_INSTANCE,
            &SelectInstanceRequest {
                instance_id: id_b.clone(),
            },
        )
        .unwrap();
        let _ = read_wire_frame(&mut editor).unwrap();
        let WsFrame::Text(stop_cmd) = b1.read_frame().unwrap().unwrap() else {
            panic!("expected stop command on Browser-A when switching instances");
        };
        assert!(stop_cmd.contains("\"stop\""));

        // Disconnect Browser-B -> unregisters cleanly.
        drop(b2);
        thread::sleep(Duration::from_millis(80));
        write_wire_frame(&mut editor, MSG_LIST_INSTANCES, &[]).unwrap();
        let mut remaining = None;
        for _ in 0..5 {
            if let ReadWireResult::Frame(MSG_INSTANCES_RESP, bytes) =
                read_wire_frame(&mut editor).unwrap()
            {
                remaining = Some(serde_json::from_slice::<Vec<WebInstanceInfo>>(&bytes).unwrap());
                break;
            }
        }
        let remaining = remaining.expect("expected instances response");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, id_a);

        drop(b1);
        drop(editor);
        relay.stop();
        shutdown.stop();
        http_thread.join().unwrap();
    }
}
