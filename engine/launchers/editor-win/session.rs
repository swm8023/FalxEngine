use crate::{commands, project::Project, streaming::Streaming};
use falx_runtime::{
    application::browser as rt,
    wgpu_backend::{SurfaceTargetUnsafe, WgpuDevice, rwh},
};
use serde_json::{Value, json};
use std::{num::NonZeroIsize, sync::mpsc, thread, time::Duration};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    Media::{TIMERR_NOERROR, timeBeginPeriod, timeEndPeriod},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub const COMPLETE: u32 = WM_APP + 1;
pub struct Call {
    pub id: u64,
    pub name: String,
    pub args: Vec<Value>,
    pub input: Vec<u8>,
}
pub enum Event {
    Probed(Result<Project, String>),
    Device(Result<String, String>),
    Reply(u64, Result<Vec<u8>, String>),
}
#[derive(Clone)]
pub struct Channel(pub isize, pub mpsc::Sender<Event>);
impl Channel {
    pub fn send(&self, event: Event) {
        if self.1.send(event).is_ok() {
            unsafe {
                let _ = PostMessageW(Some(HWND(self.0 as _)), COMPLETE, WPARAM(0), LPARAM(0));
            }
        }
    }
}
pub struct Session {
    pub sender: mpsc::Sender<Call>,
    pub thread: thread::JoinHandle<()>,
}

fn device(hwnd: isize, target: &str) -> Result<String, String> {
    let mut window = rwh::Win32WindowHandle::new(NonZeroIsize::new(hwnd).ok_or("no viewport")?);
    window.hinstance = NonZeroIsize::new(unsafe {
        windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
            .map_err(|e| e.to_string())?
            .0 as isize
    });
    let surface = SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: Some(rwh::RawDisplayHandle::Windows(
            rwh::WindowsDisplayHandle::new(),
        )),
        raw_window_handle: rwh::RawWindowHandle::Win32(window),
    };
    // The owner joins the session before destroying the viewport HWND.
    let device = unsafe {
        if target == "dx12" {
            pollster::block_on(WgpuDevice::dx12_with_capture(
                Some(surface),
                crate::renderdoc::enabled(),
            ))
        } else {
            pollster::block_on(WgpuDevice::vulkan(Some(surface)))
        }
    }
    .map_err(|e| e.0)?;
    let adapter = device.adapter_name().to_owned();
    use falx_runtime::profiler::{self, PlatformKind};
    profiler::configure_target(
        if target == "dx12" {
            PlatformKind::WindowsDx12
        } else {
            PlatformKind::WindowsVulkan
        },
        "Falx Editor",
        &adapter,
    );
    rt::attach_device(device);
    Ok(adapter)
}

impl Session {
    pub fn resize(&self, width: u32, height: u32) {
        // Id zero is reserved for host lifecycle events, never an IPC response.
        let _ = self.sender.send(Call {
            id: 0,
            name: "resize".into(),
            args: vec![json!(width), json!(height)],
            input: vec![],
        });
    }
}

// A coarse recv_timeout can stretch a 16.67 ms frame to two timer ticks.
// Keep commands interruptible and request finer waits only while drawing.
struct FrameTimer(bool);

impl FrameTimer {
    fn acquire() -> Self {
        Self(unsafe { timeBeginPeriod(1) } == TIMERR_NOERROR)
    }
}

impl Drop for FrameTimer {
    fn drop(&mut self) {
        if self.0 {
            // Match each successful request even on disconnect or render failure.
            unsafe { timeEndPeriod(1) };
        }
    }
}

// If presentation takes longer than the frame period, a fixed deadline
// would allow just one asset batch before the next draw. Give the pump and
// editor commands a bounded share of the session while reads are in flight.
fn frame_period(render_time: Duration, streaming: bool) -> Duration {
    const TARGET: Duration = Duration::from_micros(16_667);
    if streaming {
        TARGET.max(render_time + (render_time / 4).min(TARGET))
    } else {
        TARGET
    }
}

pub fn start(hwnd: isize, project: Project, channel: Channel) -> Session {
    let (sender, receiver) = mpsc::channel::<Call>();
    let thread = thread::spawn(move || {
        falx_runtime::profile_thread!("Editor");
        use std::time::Instant;
        let mut stream = Streaming::new(project.clone(), channel.clone());
        let adapter = device(hwnd, &project.target);
        let ok = adapter.is_ok();
        channel.send(Event::Device(adapter));
        if !ok {
            return;
        }
        let mut latest = None;
        let mut size = (0, 0);
        let mut next = Instant::now();
        let mut timer = None;
        let mut failure = None;
        loop {
            if failure.is_none() {
                stream.pump();
            }
            let drawing = stream.opened && size.0 > 0 && size.1 > 0 && failure.is_none();
            if drawing {
                timer.get_or_insert_with(FrameTimer::acquire);
            } else {
                timer = None;
            }
            if drawing && Instant::now() >= next {
                // Keep presenting when WebView2 is busy rendering panels or throttled.
                let start = Instant::now();
                if let Err(e) = rt::tick(size.0, size.1) {
                    failure = Some(e.0);
                }
                next = start + frame_period(start.elapsed(), stream.busy());
            }
            let mut wait = if drawing {
                next.saturating_duration_since(Instant::now())
            } else {
                Duration::from_secs(1)
            };
            if stream.busy() {
                wait = wait.min(Duration::from_millis(1));
            }
            let call = match receiver.recv_timeout(wait) {
                Ok(call) => call,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let id = call.id;
            if id == 0 {
                if let Ok(bounds) = serde_json::from_value(Value::Array(call.args)) {
                    size = bounds;
                }
                continue;
            }
            let result = match call.name.as_str() {
                "open"
                | "library"
                | "patch_shader"
                | "preview"
                | "editor_sync_backend"
                | "editor_pending_scene_deps" => match stream.handle(call) {
                    Ok(None) => continue,
                    Ok(Some(reply)) => Ok(reply),
                    Err(e) => Err(e),
                },
                "frame" if failure.is_some() => Err(failure.clone().unwrap()),
                "capture" => {
                    crate::renderdoc::capture(hwnd, &project.target, id).and_then(|path| {
                        latest = Some(path.clone());
                        if std::env::var_os("FALX_TEST_NO_VIEWER").is_none() {
                            crate::renderdoc::open(&path)?;
                        }
                        Ok(packet(json!(path), &[]))
                    })
                }
                "gameplay" => project
                    .prepare_gameplay(call.args.first().and_then(Value::as_str))
                    .map(|()| packet(json!(0), &[])),
                "recent" => latest
                    .as_deref()
                    .ok_or_else(|| "当前会话还没有可打开的抓帧".to_string())
                    .and_then(crate::renderdoc::open)
                    .map(|_| packet(json!(0), &[])),
                "folder" => crate::renderdoc::show_folder().map(|_| packet(json!(0), &[])),
                _ => execute(call, &mut stream),
            };
            channel.send(Event::Reply(id, result));
        }
        rt::dispose();
    });
    Session { sender, thread }
}

// A short JSON result and an optional binary payload. No image readback or
// serialization of an entire scene is needed to advance a frame.
pub fn packet(value: Value, bytes: &[u8]) -> Vec<u8> {
    let mut response = value.to_string().into_bytes();
    response.push(b'\n');
    response.extend_from_slice(bytes);
    response
}

fn execute(call: Call, stream: &mut Streaming) -> Result<Vec<u8>, String> {
    let Call {
        name, args, input, ..
    } = call;
    let value = match name.as_str() {
        "frame" => {
            let (w, h, aspect, ids, hud): (u32, u32, f32, Vec<u32>, bool) =
                serde_json::from_value(Value::Array(args)).map_err(|e| e.to_string())?;
            if !(1..=16384).contains(&w)
                || !(1..=16384).contains(&h)
                || ids.len() > 256
                || !aspect.is_finite()
                || aspect <= 0.0
            {
                return Err("invalid viewport query".into());
            }
            // Overlay sampling is read-only. Frame production is clocked by the session.
            let geometry: Vec<_> = ids
                .into_iter()
                .map(|id| (id, falx_editor::session::editor_geometry(id, aspect)))
                .collect();
            let stats = if hud {
                rt::profiler_hud_bytes()
            } else {
                vec![]
            };
            let (frames, warm) = rt::with(|s| (s.frames, s.pso_warm()));
            return Ok(packet(
                json!({ "frames": frames, "psoWarm": warm, "geometry": geometry, "progress": stream.status() }),
                &stats,
            ));
        }
        "attached" => return Ok(packet(json!(stream.opened), &[])),
        // Map startup bypasses the legacy source-document "open". Start the
        // session clock only once the persistent Cell has mounted.
        "editor_map_reply" => {
            let value = commands::dispatch(&name, &args, input)?;
            stream.opened |= rt::with(|s| s.status == 2);
            value
        }
        "editor_open_bootstrap" | "editor_apply_cooked_asset" | "editor_cache_texture_variant" => {
            return Err("请更新桌面编辑器工作台".into());
        }
        _ => commands::dispatch(&name, &args, input)?,
    };
    Ok(rt::with(|s| packet(value, &s.output)))
}

#[test]
fn slow_frames_leave_time_for_ready_assets_only_while_streaming() {
    let fast = Duration::from_millis(5);
    let slow = Duration::from_millis(130);
    let target = Duration::from_micros(16_667);
    assert_eq!(frame_period(fast, true), target);
    assert_eq!(frame_period(slow, false), target);
    assert_eq!(frame_period(slow, true), slow + target);
    assert_eq!(
        frame_period(Duration::from_millis(32), true),
        Duration::from_millis(40)
    );
}

#[test]
#[ignore = "requires Windows with a DX12 Shader Model 6.0 adapter"]
fn dx12_starts_without_dxc() {
    // Run in a fresh process so a developer tool on PATH cannot supply DXC.
    const CHILD: &str = "FALX_TEST_DX12_NO_DXC";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                std::thread::current().name().unwrap(),
            ])
            .env(CHILD, "1")
            .env_remove("PATH")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    // SAFETY: No surface handles are passed for this headless device.
    let device = pollster::block_on(unsafe { WgpuDevice::dx12(None) }).unwrap();
    device.check().unwrap();
    assert!(
        unsafe {
            windows::Win32::System::LibraryLoader::GetModuleHandleW(windows::core::w!(
                "dxcompiler.dll"
            ))
        }
        .is_err()
    );
}
