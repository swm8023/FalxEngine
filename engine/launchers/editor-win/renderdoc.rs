use crate::project::local_dir;
use falx_runtime::application::browser as rt;
use renderdoc_sys as rd;
use std::{
    ffi::{CString, c_void},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::{
    Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    core::w,
};

const FLAG: &str = "--renderdoc-once";
pub fn injected_launch() -> bool {
    std::env::args().any(|v| v == FLAG)
}
fn installation() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_default()).join("RenderDoc")
}
pub fn installed() -> bool {
    let dir = installation();
    ["renderdoccmd.exe", "renderdoc.dll", "qrenderdoc.exe"]
        .iter()
        .all(|p| dir.join(p).is_file())
}

pub fn restart(enabled: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = if enabled {
        if !installed() {
            return Err("未找到 RenderDoc，请安装到 Program Files/RenderDoc 后重试".into());
        }
        let mut cmd = Command::new(installation().join("renderdoccmd.exe"));
        cmd.arg("capture").arg(exe).arg(FLAG);
        cmd
    } else {
        Command::new(exe)
    };
    cmd.creation_flags(0x08000000)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

type Api = &'static rd::RENDERDOC_API_1_6_0;

fn api() -> Option<Api> {
    if !injected_launch() {
        return None;
    }
    // The trusted launcher loads the module before device creation. Do not
    // search for or load a DLL supplied by the project or the current directory.
    unsafe {
        let module = GetModuleHandleW(w!("renderdoc.dll")).ok()?;
        let proc = GetProcAddress(module, windows::core::s!("RENDERDOC_GetAPI"))?;
        let get: rd::pRENDERDOC_GetAPI = Some(std::mem::transmute(proc));
        let mut ptr = std::ptr::null_mut::<c_void>();
        if get?(rd::eRENDERDOC_API_Version_1_6_0, &mut ptr) != 1 {
            return None;
        }
        let api = ptr.cast::<rd::RENDERDOC_API_1_6_0>().as_ref()?;
        api.MaskOverlayBits?(0, 0);
        api.SetCaptureKeys?(std::ptr::null_mut(), 0);
        api.StartFrameCapture?;
        api.EndFrameCapture?;
        api.DiscardFrameCapture?;
        api.GetCapture?;
        api.GetNumCaptures?;
        api.IsFrameCapturing?;
        api.__bindgen_anon_2.SetCaptureFilePathTemplate?;
        Some(api)
    }
}
pub fn enabled() -> bool {
    api().is_some()
}

fn folder() -> Result<PathBuf, String> {
    let path = local_dir().join("Captures");
    std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    Ok(path)
}
pub fn show_folder() -> Result<(), String> {
    Command::new("explorer.exe")
        .arg(folder()?)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}
pub fn open(path: &Path) -> Result<(), String> {
    if path.parent() != Some(folder()?.as_path())
        || path.extension().and_then(|v| v.to_str()) != Some("rdc")
        || !path.is_file()
    {
        return Err("最近一次抓帧文件不可用".into());
    }
    Command::new(installation().join("qrenderdoc.exe"))
        .arg(path)
        .spawn()
        .map_err(|e| format!("已保存 {}，打开失败 · {e}", path.display()))?;
    Ok(())
}

struct Frame {
    api: Api,
    device: *mut c_void,
    window: *mut c_void,
    active: bool,
}
impl Drop for Frame {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                (self.api.DiscardFrameCapture.unwrap())(self.device, self.window);
            }
        }
    }
}

fn path_for(api: Api, idx: u32) -> Option<PathBuf> {
    let mut buf = vec![0u8; 32768];
    let mut len = buf.len() as u32;
    let ok =
        unsafe { (api.GetCapture?)(idx, buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut()) };
    if ok == 0 || len == 0 || len as usize > buf.len() {
        return None;
    }
    let path = std::ffi::CStr::from_bytes_until_nul(&buf)
        .ok()?
        .to_str()
        .ok()?;
    Some(PathBuf::from(path))
}

fn matches_request(path: &Path, dir: &Path, stem: &str) -> bool {
    path.parent() == Some(dir)
        && path.extension().is_some_and(|s| s == "rdc")
        && path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with(stem))
}

pub fn capture(hwnd: isize, target: &str, id: u64) -> Result<PathBuf, String> {
    let api = api().ok_or("RenderDoc 未接入，请重新启用并重启")?;
    let device = rt::scene_capture_device().ok_or("请等待场景视口完成首帧")?;
    let window = hwnd as *mut c_void;
    let (width, height) = rt::with(|s| (s.width, s.height));
    let dir = folder()?;
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let stem = format!("falx-{target}-{time}-{}-{id}_", std::process::id());
    let prefix = dir.join(&stem);
    let template = CString::new(prefix.to_string_lossy().as_bytes()).map_err(|_| "抓帧目录无效")?;
    // Only this session thread can advance the scene and change its world.
    // The API's start/end interval includes command recording, submit and present.
    unsafe {
        if api.IsFrameCapturing.unwrap()() != 0 {
            return Err("RenderDoc 正在采集".into());
        }
        api.__bindgen_anon_2.SetCaptureFilePathTemplate.unwrap()(template.as_ptr());
        let base = api.GetNumCaptures.unwrap()();
        let deadline = Instant::now() + Duration::from_secs(5);
        for _ in 0..3 {
            if Instant::now() > deadline || rt::scene_capture_device() != Some(device) {
                return Err("目标视口已改变或抓帧超时".into());
            }
            let before = rt::with(|s| s.frames);
            api.StartFrameCapture.unwrap()(device, window);
            if api.IsFrameCapturing.unwrap()() == 0 {
                return Err("RenderDoc 没有匹配当前设备与视口".into());
            }
            let mut frame = Frame {
                api,
                device,
                window,
                active: true,
            };
            rt::tick(width, height).map_err(|e| e.0)?;
            if rt::with(|s| s.frames) == before {
                continue;
            }
            let ok = api.EndFrameCapture.unwrap()(device, window);
            frame.active = false;
            if ok == 0 {
                return Err(format!("抓帧结束失败，请检查 {}", dir.display()));
            }
            for idx in base..api.GetNumCaptures.unwrap()() {
                if let Some(path) = path_for(api, idx)
                    && matches_request(&path, &dir, &stem)
                    && path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
                {
                    return Ok(path);
                }
            }
            return Err(format!(
                "未确认本次 .rdc 文件，检查路径 {}",
                prefix.display()
            ));
        }
    }
    Err("未呈现有效帧，已取消本次抓帧".into())
}

#[test]
fn refuses_unrelated_captures() {
    let dir = Path::new("C:/captures");
    assert!(matches_request(&dir.join("new_frame1.rdc"), dir, "new_"));
    for p in [
        "C:/other/new_frame1.rdc",
        "C:/captures/old_frame1.rdc",
        "C:/captures/new_frame1.tmp",
    ] {
        assert!(!matches_request(Path::new(p), dir, "new_"));
    }
}
