use crate::{commands, project::Project};
use falx_runtime::{
    application::browser as rt,
    wgpu_backend::{SurfaceTargetUnsafe, WgpuDevice, rwh},
};
use serde_json::{Value, json};
use std::{num::NonZeroIsize, sync::mpsc, thread};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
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

pub fn start(hwnd: isize, project: Project, channel: Channel) -> Session {
    let (sender, receiver) = mpsc::channel::<Call>();
    let thread = thread::spawn(move || {
        falx_runtime::profile_thread!("Editor");
        let adapter = device(hwnd, &project.target);
        let ok = adapter.is_ok();
        channel.send(Event::Device(adapter));
        if !ok {
            return;
        }
        let mut opened = false;
        let mut outstanding = std::collections::BTreeSet::<String>::new();
        let mut latest = None;
        for call in receiver {
            let id = call.id;
            let track = matches!(
                call.name.as_str(),
                "editor_open_bootstrap"
                    | "editor_sync_backend"
                    | "editor_pending_scene_deps"
                    | "editor_apply_cooked_asset"
            );
            let applied = (call.name == "editor_apply_cooked_asset").then(|| {
                call.args
                    .first()
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            });
            let opening = call.name == "editor_open_bootstrap";
            if call.name == "resume" {
                channel.send(Event::Reply(id, Ok(packet(json!(outstanding), &[]))));
                continue;
            }
            let result = match call.name.as_str() {
                "capture" => {
                    crate::renderdoc::capture(hwnd, &project.target, id).and_then(|path| {
                        latest = Some(path.clone());
                        if std::env::var_os("FALX_TEST_NO_VIEWER").is_none() {
                            crate::renderdoc::open(&path)?;
                        }
                        Ok(packet(json!(path), &[]))
                    })
                }
                "recent" => latest
                    .as_deref()
                    .ok_or_else(|| "当前会话还没有可打开的抓帧".to_string())
                    .and_then(crate::renderdoc::open)
                    .map(|_| packet(json!(0), &[])),
                "folder" => crate::renderdoc::show_folder().map(|_| packet(json!(0), &[])),
                _ => execute(call, &project, &mut opened),
            };
            if track && result.is_ok() {
                if opening {
                    outstanding.clear();
                }
                if let Some(uid) = applied {
                    outstanding.remove(&uid);
                }
                if let Ok(deps) = rt::with(|s| serde_json::from_slice::<Vec<String>>(&s.output)) {
                    outstanding.extend(deps);
                }
            }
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

fn execute(call: Call, project: &Project, opened: &mut bool) -> Result<Vec<u8>, String> {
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
            rt::tick(w, h).map_err(|e| e.0)?;
            let geometry: Vec<_> = ids
                .into_iter()
                .map(|id| (id, falx_editor::session::editor_geometry(id, aspect)))
                .collect();
            let stats = if hud {
                rt::profiler_hud_bytes()
            } else {
                vec![]
            };
            let frames = rt::with(|s| s.frames);
            return Ok(packet(
                json!({ "frames": frames, "geometry": geometry }),
                &stats,
            ));
        }
        "library" => {
            let library = project.shaders(&input)?;
            // SAFETY: this exact library and its reflection were signed by the
            // pinned builder for this project, protocol and device backend.
            unsafe {
                rt::install_native_library(library);
            }
            return Ok(packet(json!(0), &[]));
        }
        "attached" => return Ok(packet(json!(*opened), &[])),
        "editor_open_bootstrap" => {
            let value = commands::dispatch(&name, &args, input)?;
            *opened = true;
            value
        }
        _ => commands::dispatch(&name, &args, input)?,
    };
    Ok(rt::with(|s| packet(value, &s.output)))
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
