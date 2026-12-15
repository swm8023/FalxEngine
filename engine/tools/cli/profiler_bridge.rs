use falx_runtime::{
    platform::{
        http_server::WsUpgradeRequest,
        websocket::{WsFrame, WsWriter},
    },
    profiler::remote::{
        HelloAck, HelloRequest, MSG_ERROR, MSG_HELLO_ACK, MSG_HELLO_REQ, MSG_INSTANCES_RESP,
        MSG_LIST_INSTANCES, MSG_PROFILER_CHUNK, MSG_SELECT_INSTANCE, MSG_SET_CATEGORIES,
        MSG_START_CAPTURE, MSG_STATUS, MSG_STOP_CAPTURE, REMOTE_WIRE_VERSION, ReadWireResult,
        SelectInstanceRequest, SetCategoriesRequest, StartCaptureRequest, StatusNotice,
        WebInstanceInfo, read_wire_frame, write_wire_frame, write_wire_json,
    },
};
use serde::Deserialize;
use std::{
    io,
    net::{TcpStream, ToSocketAddrs},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum BridgeCommand {
    Connect {
        host: String,
        port: u16,
    },
    Disconnect,
    ListInstances,
    SelectInstance {
        #[serde(rename = "instanceId")]
        instance_id: String,
    },
    Start {
        #[serde(default, rename = "sessionId")]
        session_id: u64,
        #[serde(default = "default_mask_part", rename = "categoryMaskLo")]
        category_mask_lo: u32,
        #[serde(default = "default_mask_part", rename = "categoryMaskHi")]
        category_mask_hi: u32,
    },
    Stop,
    SetCategories {
        #[serde(rename = "categoryMaskLo")]
        category_mask_lo: u32,
        #[serde(rename = "categoryMaskHi")]
        category_mask_hi: u32,
    },
}

fn default_mask_part() -> u32 {
    u32::MAX
}

struct ActiveRemote {
    writer: Arc<Mutex<TcpStream>>,
    stop: Arc<AtomicBool>,
    reader_handle: Option<JoinHandle<()>>,
}

impl ActiveRemote {
    fn close(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(s) = self.writer.lock() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        if let Some(h) = self.reader_handle.take() {
            let _ = h.join();
        }
    }
}

fn send_ws_json(ws: &Arc<Mutex<WsWriter>>, value: serde_json::Value) {
    if let Ok(mut w) = ws.lock() {
        let _ = w.send_text(&value.to_string());
    }
}

/// Handles a single Editor UI WebSocket connection (`/api/profiler/ws`) for remote debugging.
/// Editor local profiling never uses this endpoint (it reads Wasm memory directly in-browser).
pub fn handle_editor_ws(mut req: WsUpgradeRequest) {
    let _ = req.stream.set_read_timeout(Some(Duration::from_millis(50)));
    let Ok(writer) = req.stream.clone_writer() else {
        return;
    };
    let ws_writer = Arc::new(Mutex::new(writer));
    let mut active: Option<ActiveRemote> = None;

    while !req.stopped.load(Ordering::Acquire) {
        match req.stream.read_frame() {
            Ok(Some(WsFrame::Text(txt))) => {
                let cmd: BridgeCommand = match serde_json::from_str(&txt) {
                    Ok(c) => c,
                    Err(e) => {
                        send_ws_json(
                            &ws_writer,
                            serde_json::json!({ "type": "error", "message": format!("invalid command: {e}") }),
                        );
                        continue;
                    }
                };
                match cmd {
                    BridgeCommand::Connect { host, port } => {
                        if let Some(prev) = active.take() {
                            prev.close();
                        }
                        match connect_remote(&host, port, Arc::clone(&ws_writer), Arc::clone(&req.stopped)) {
                            Ok((remote, ack)) => {
                                active = Some(remote);
                                send_ws_json(
                                    &ws_writer,
                                    serde_json::json!({
                                        "type": "connected",
                                        "host": host,
                                        "port": port,
                                        "ack": ack,
                                    }),
                                );
                            }
                            Err(err) => {
                                send_ws_json(
                                    &ws_writer,
                                    serde_json::json!({
                                        "type": "error",
                                        "message": err,
                                    }),
                                );
                            }
                        }
                    }
                    BridgeCommand::Disconnect => {
                        if let Some(prev) = active.take() {
                            prev.close();
                        }
                        send_ws_json(
                            &ws_writer,
                            serde_json::json!({ "type": "disconnected", "unexpected": false }),
                        );
                    }
                    BridgeCommand::ListInstances => {
                        if let Some(rem) = &active {
                            let _ = write_wire_frame(
                                &mut *rem.writer.lock().unwrap(),
                                MSG_LIST_INSTANCES,
                                &[],
                            );
                        }
                    }
                    BridgeCommand::SelectInstance { instance_id } => {
                        if let Some(rem) = &active {
                            let _ = write_wire_json(
                                &mut *rem.writer.lock().unwrap(),
                                MSG_SELECT_INSTANCE,
                                &SelectInstanceRequest { instance_id },
                            );
                        }
                    }
                    BridgeCommand::Start {
                        session_id,
                        category_mask_lo,
                        category_mask_hi,
                    } => {
                        if let Some(rem) = &active {
                            let mask = (u64::from(category_mask_hi) << 32)
                                | u64::from(category_mask_lo);
                            let _ = write_wire_json(
                                &mut *rem.writer.lock().unwrap(),
                                MSG_START_CAPTURE,
                                &StartCaptureRequest {
                                    session_id,
                                    category_mask: mask,
                                },
                            );
                        }
                    }
                    BridgeCommand::Stop => {
                        if let Some(rem) = &active {
                            let _ = write_wire_frame(
                                &mut *rem.writer.lock().unwrap(),
                                MSG_STOP_CAPTURE,
                                &[],
                            );
                        }
                    }
                    BridgeCommand::SetCategories {
                        category_mask_lo,
                        category_mask_hi,
                    } => {
                        if let Some(rem) = &active {
                            let mask = (u64::from(category_mask_hi) << 32)
                                | u64::from(category_mask_lo);
                            let _ = write_wire_json(
                                &mut *rem.writer.lock().unwrap(),
                                MSG_SET_CATEGORIES,
                                &SetCategoriesRequest {
                                    category_mask: mask,
                                },
                            );
                        }
                    }
                }
            }
            Ok(Some(WsFrame::Binary(_)) | Some(WsFrame::Ping(_)) | Some(WsFrame::Pong(_))) => {}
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

    if let Some(prev) = active.take() {
        prev.close();
    }
}

fn connect_remote(
    host: &str,
    port: u16,
    ws_writer: Arc<Mutex<WsWriter>>,
    server_stopped: Arc<AtomicBool>,
) -> std::result::Result<(ActiveRemote, HelloAck), String> {
    let target = format!("{host}:{port}");
    let sock_addr = target
        .to_socket_addrs()
        .map_err(|e| format!("无法解析地址 {target}: {e}"))?
        .next()
        .ok_or_else(|| format!("地址 {target} 未解析到有效端点"))?;
    let mut stream = TcpStream::connect_timeout(&sock_addr, Duration::from_secs(3))
        .map_err(|e| format!("无法连接到 {target}: {e}"))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    write_wire_json(
        &mut stream,
        MSG_HELLO_REQ,
        &HelloRequest {
            protocol_version: REMOTE_WIRE_VERSION,
            client: "FalxEditor".into(),
        },
    )
    .map_err(|e| format!("发送握手请求失败: {e}"))?;

    let ack = match read_wire_frame(&mut stream).map_err(|e| format!("握手读取失败: {e}"))? {
        ReadWireResult::Frame(MSG_HELLO_ACK, bytes) => {
            serde_json::from_slice::<HelloAck>(&bytes).map_err(|e| format!("握手响应无效: {e}"))?
        }
        ReadWireResult::Frame(MSG_ERROR, bytes) => {
            return Err(String::from_utf8_lossy(&bytes).into_owned());
        }
        ReadWireResult::Timeout => return Err(format!("连接 {target} 握手超时")),
        ReadWireResult::Closed => return Err(format!("目标 {target} 关闭了连接")),
        ReadWireResult::Frame(other, _) => {
            return Err(format!("收到未知握手消息类型 {other}"));
        }
    };
    if ack.protocol_version != REMOTE_WIRE_VERSION {
        return Err(format!(
            "协议版本不兼容: 目标 v{}, 编辑器 v{}",
            ack.protocol_version, REMOTE_WIRE_VERSION
        ));
    }

    let mut read_stream = stream
        .try_clone()
        .map_err(|e| format!("克隆连接失败: {e}"))?;
    let _ = read_stream.set_read_timeout(Some(Duration::from_millis(50)));
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);

    let reader_handle = thread::Builder::new()
        .name("falx-prof-bridge".into())
        .spawn(move || {
            while !stop_bg.load(Ordering::Acquire) && !server_stopped.load(Ordering::Acquire) {
                match read_wire_frame(&mut read_stream) {
                    Ok(ReadWireResult::Timeout) => continue,
                    Ok(ReadWireResult::Closed) => {
                        if !stop_bg.load(Ordering::Acquire) {
                            send_ws_json(
                                &ws_writer,
                                serde_json::json!({
                                    "type": "disconnected",
                                    "unexpected": true,
                                    "reason": "远端目标已断开连接",
                                }),
                            );
                        }
                        break;
                    }
                    Ok(ReadWireResult::Frame(msg_type, payload)) => match msg_type {
                        MSG_PROFILER_CHUNK => {
                            if let Ok(mut w) = ws_writer.lock() {
                                if w.send_binary(&payload).is_err() {
                                    break;
                                }
                            }
                        }
                        MSG_STATUS => {
                            if let Ok(st) = serde_json::from_slice::<StatusNotice>(&payload) {
                                send_ws_json(
                                    &ws_writer,
                                    serde_json::json!({ "type": "status", "status": st }),
                                );
                            }
                        }
                        MSG_INSTANCES_RESP => {
                            if let Ok(list) = serde_json::from_slice::<Vec<WebInstanceInfo>>(&payload) {
                                send_ws_json(
                                    &ws_writer,
                                    serde_json::json!({ "type": "instances", "instances": list }),
                                );
                            }
                        }
                        MSG_ERROR => {
                            send_ws_json(
                                &ws_writer,
                                serde_json::json!({
                                    "type": "error",
                                    "message": String::from_utf8_lossy(&payload),
                                }),
                            );
                        }
                        _ => {}
                    },
                    Err(err) => {
                        if !stop_bg.load(Ordering::Acquire) {
                            send_ws_json(
                                &ws_writer,
                                serde_json::json!({
                                    "type": "disconnected",
                                    "unexpected": true,
                                    "reason": format!("读取远端数据失败: {err}"),
                                }),
                            );
                        }
                        break;
                    }
                }
            }
        })
        .map_err(|e| format!("启动桥接线程失败: {e}"))?;

    Ok((
        ActiveRemote {
            writer: Arc::new(Mutex::new(stream)),
            stop,
            reader_handle: Some(reader_handle),
        },
        ack,
    ))
}
