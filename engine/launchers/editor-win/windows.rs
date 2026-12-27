//! HWND ownership and the WebView2 composition layer above the 3D child.
use crate::host;
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::core::Result;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            DirectComposition::*,
            Gdi::{
                GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO,
                MonitorFromPoint, MonitorFromWindow, ScreenToClient,
            },
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, GetSystemMetricsForDpi},
            Input::KeyboardAndMouse::*,
            WindowsAndMessaging::*,
        },
    },
    core::*,
};

pub const QUIT: u32 = WM_APP + 2;
pub const OPEN: u32 = WM_APP + 3;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

// Keep the OS resize frame, system menu and minimize/maximize styles. A page
// opts in only after its replacement buttons have mounted. Old servers and
// WebView2 runtimes without caption hit testing retain the standard title bar.
const CLIENT_FRAME: WINDOW_STYLE = WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0 & !WS_CAPTION.0);
const SET_FRAME: u32 = WM_APP + 7;

fn custom_frame(hwnd: HWND) -> bool {
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) as u32 };
    style & (WS_CAPTION.0 | WS_THICKFRAME.0) == WS_THICKFRAME.0
}

pub fn set_custom_frame(hwnd: HWND, custom: bool) -> Result<()> {
    unsafe {
        if custom_frame(hwnd) == custom {
            return Ok(());
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let style = if custom {
            style & !WS_CAPTION.0
        } else {
            style | WS_CAPTION.0
        };
        SetWindowLongW(hwnd, GWL_STYLE, style as i32);
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED,
        )
    }
}

// WebView2 applies this setting at the next navigation, including the initial
// about:blank document supplied to a new tool window.
pub fn enable_drag(web: &ICoreWebView2) -> Result<()> {
    unsafe {
        if let Ok(settings) = web.Settings()?.cast::<ICoreWebView2Settings9>() {
            settings.SetIsNonClientRegionSupportEnabled(true)?;
        }
        Ok(())
    }
}

fn notify_state(hwnd: HWND, c: &ICoreWebView2Controller) -> Result<()> {
    if !custom_frame(hwnd) {
        return Ok(());
    }
    unsafe {
        let state = if IsZoomed(hwnd).as_bool() {
            w!(r#"{"op":"windowState","maximized":true}"#)
        } else {
            w!(r#"{"op":"windowState","maximized":false}"#)
        };
        c.CoreWebView2()?.PostWebMessageAsJson(state)
    }
}

/// Receives only a verb. The owning controller, never the document, selects
/// the target HWND. Post back to the window loop to avoid reentrant teardown.
pub fn caption_command(hwnd: HWND, web: &ICoreWebView2, action: &str) -> Result<()> {
    unsafe {
        let command = match action {
            "attach" => {
                if web.Settings()?.cast::<ICoreWebView2Settings9>().is_err() {
                    return Ok(());
                }
                return PostMessageW(Some(hwnd), SET_FRAME, WPARAM(0), LPARAM(0));
            }
            "minimize" => SC_MINIMIZE,
            "maximize" if IsZoomed(hwnd).as_bool() => SC_RESTORE,
            "maximize" => SC_MAXIMIZE,
            "close" => SC_CLOSE,
            _ => return Ok(()),
        };
        PostMessageW(
            Some(hwnd),
            WM_SYSCOMMAND,
            WPARAM(command as usize),
            LPARAM(0),
        )
    }
}

fn caption_hit(hwnd: HWND, l: LPARAM, overlay: &Overlay) -> Option<LRESULT> {
    let mut pt = POINT {
        x: l.0 as i16 as i32,
        y: (l.0 >> 16) as i16 as i32,
    };
    unsafe {
        let comp = overlay
            .composition
            .cast::<ICoreWebView2CompositionController4>()
            .ok()?;
        if !ScreenToClient(hwnd, &mut pt).as_bool() {
            return None;
        }
        let mut kind = COREWEBVIEW2_NON_CLIENT_REGION_KIND_CLIENT;
        comp.GetNonClientRegionAtPoint(pt, &mut kind).ok()?;
        (kind == COREWEBVIEW2_NON_CLIENT_REGION_KIND_CAPTION).then_some(LRESULT(HTCAPTION as isize))
    }
}

pub fn window(parent: Option<HWND>, title: &str, width: i32, height: i32) -> Result<HWND> {
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let class = w!("FalxEditorWindow");
        let _ = RegisterClassW(&WNDCLASSW {
            hInstance: instance,
            lpfnWndProc: Some(procedure),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        });
        let child = parent.is_some();
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            &HSTRING::from(title),
            if child {
                WS_CHILD | WS_DISABLED
            } else {
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN
            },
            if child { 0 } else { CW_USEDEFAULT },
            if child { 0 } else { CW_USEDEFAULT },
            width,
            height,
            parent,
            None,
            Some(instance),
            None,
        )
    }
}

pub fn resize(hwnd: HWND, controller: &ICoreWebView2Controller) -> Result<()> {
    let mut rect = RECT::default();
    unsafe {
        GetClientRect(hwnd, &mut rect)?;
        controller.SetBounds(rect)
    }
}

pub struct Overlay {
    pub controller: ICoreWebView2Controller,
    pub composition: ICoreWebView2CompositionController,
    _device: IDCompositionDevice,
    _target: IDCompositionTarget,
    _root: IDCompositionVisual,
}
impl Overlay {
    pub fn new(hwnd: HWND, env: &ICoreWebView2Environment) -> host::Any<Self> {
        let (tx, rx) = std::sync::mpsc::channel();
        let env = env.cast::<ICoreWebView2Environment3>()?;
        CreateCoreWebView2CompositionControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |cb| unsafe {
                env.CreateCoreWebView2CompositionController(hwnd, &cb)
                    .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |status, c| {
                let _ = tx.send(status.and_then(|_| c.ok_or_else(|| E_POINTER.into())));
                Ok(())
            }),
        )?;
        let composition = rx.recv()??;
        let controller = composition.cast::<ICoreWebView2Controller>()?;
        unsafe {
            controller.SetIsVisible(false)?;
            controller
                .cast::<ICoreWebView2Controller2>()?
                .SetDefaultBackgroundColor(COREWEBVIEW2_COLOR::default())?;
            let device: IDCompositionDevice = DCompositionCreateDevice(None)?;
            let target = device.CreateTargetForHwnd(hwnd, true)?;
            let root = device.CreateVisual()?;
            target.SetRoot(&root)?;
            composition.SetRootVisualTarget(&root)?;
            device.Commit()?;
            resize(hwnd, &controller)?;
            Ok(Self {
                controller,
                composition,
                _device: device,
                _target: target,
                _root: root,
            })
        }
    }
    fn mouse(&self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) {
        let mut pt = POINT {
            x: l.0 as i16 as i32,
            y: (l.0 >> 16) as i16 as i32,
        };
        unsafe {
            if matches!(msg, WM_MOUSEMOVE)
                && let Some(app) = host::current()
                && !app.mouse_tracked.get()
            {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    app.mouse_tracked.set(true);
                }
            }
            if matches!(msg, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) {
                let _ = ScreenToClient(hwnd, &mut pt);
            }
            if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
                SetCapture(hwnd);
                let _ = self
                    .controller
                    .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
            if matches!(msg, WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP) {
                let _ = ReleaseCapture();
            }
            let data = if matches!(msg, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) {
                (w.0 >> 16) as i16 as i32 as u32
            } else if matches!(msg, WM_XBUTTONDOWN | WM_XBUTTONUP) {
                (w.0 >> 16) as u32
            } else {
                0
            };
            let _ = self.composition.SendMouseInput(
                COREWEBVIEW2_MOUSE_EVENT_KIND(msg as i32),
                COREWEBVIEW2_MOUSE_EVENT_VIRTUAL_KEYS((w.0 & 0xffff) as i32),
                data,
                pt,
            );
        }
    }
}

fn top_resize_hit(hwnd: HWND, l: LPARAM) -> Option<LRESULT> {
    let x = l.0 as i16 as i32;
    let y = (l.0 >> 16) as i16 as i32;
    let mut bounds = RECT::default();
    let grip = unsafe {
        GetWindowRect(hwnd, &mut bounds).ok()?;
        let dpi = GetDpiForWindow(hwnd);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    };
    if !(bounds.top..bounds.top + grip).contains(&y) {
        return None;
    }
    let hit = if x < bounds.left + 2 * grip {
        HTTOPLEFT
    } else if x >= bounds.right - 2 * grip {
        HTTOPRIGHT
    } else {
        HTTOP
    };
    Some(LRESULT(hit as isize))
}

// Without WS_CAPTION, the default maximized bounds can cover the taskbar.
// Fit the client to this monitor's work area, not the invisible sizing frame.
fn maximize_bounds(hwnd: HWND, limits: &mut MINMAXINFO) {
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return;
        }
        let mut rect = info.rcWork;
        if AdjustWindowRectExForDpi(
            &mut rect,
            CLIENT_FRAME,
            false,
            WINDOW_EX_STYLE::default(),
            GetDpiForWindow(hwnd),
        )
        .is_ok()
        {
            limits.ptMaxPosition.x = rect.left - info.rcMonitor.left;
            limits.ptMaxPosition.y = rect.top - info.rcMonitor.top;
            limits.ptMaxSize.x = rect.right - rect.left;
            limits.ptMaxSize.y = rect.bottom - rect.top;
        }
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_GETMINMAXINFO && custom_frame(hwnd) {
        maximize_bounds(hwnd, unsafe { &mut *(l.0 as *mut MINMAXINFO) });
        return LRESULT(0);
    }
    // Let Windows keep the side/bottom sizing borders and all maximized work
    // area insets. In restored windows draw the header into the top border.
    if matches!(msg, WM_NCCALCSIZE | WM_NCHITTEST)
        && custom_frame(hwnd)
        && !unsafe { IsZoomed(hwnd) }.as_bool()
    {
        if msg == WM_NCCALCSIZE {
            // Both RECT and NCCALCSIZE_PARAMS start with the proposed rectangle.
            unsafe {
                let rect = l.0 as *mut RECT;
                let top = (*rect).top;
                DefWindowProcW(hwnd, msg, w, l);
                (*rect).top = top;
            }
            return LRESULT(0);
        }
        if let Some(hit) = top_resize_hit(hwnd, l) {
            return hit;
        }
    }
    if let Some(app) = host::current() {
        if hwnd == app.viewport {
            if msg == WM_NCHITTEST {
                return LRESULT(HTTRANSPARENT as isize);
            }
        } else if hwnd == app.hwnd {
            let controller = if app.active.get() {
                &app.overlay.controller
            } else {
                &app.login
            };
            match msg {
                SET_FRAME => {
                    let _ = set_custom_frame(hwnd, true);
                    let _ = notify_state(hwnd, controller);
                    return LRESULT(0);
                }
                WM_NCHITTEST if app.active.get() && custom_frame(hwnd) => {
                    let hit = unsafe { DefWindowProcW(hwnd, msg, w, l) };
                    if hit.0 == HTCLIENT as isize {
                        return caption_hit(hwnd, l, &app.overlay).unwrap_or(hit);
                    }
                    return hit;
                }
                WM_SIZE if w.0 != SIZE_MINIMIZED as usize => {
                    let _ = resize(hwnd, &app.login);
                    let _ = resize(hwnd, &app.overlay.controller);
                    let _ = notify_state(hwnd, controller);
                }
                WM_MOVE => unsafe {
                    let _ = app.overlay.controller.NotifyParentWindowPositionChanged();
                },
                WM_DPICHANGED => unsafe {
                    let r = *(l.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                },
                WM_MOUSEFIRST..=WM_MOUSELAST if app.active.get() => {
                    app.overlay.mouse(hwnd, msg, w, l);
                    return LRESULT(0);
                }
                WM_MOUSELEAVE_MSG if app.active.get() => {
                    app.mouse_tracked.set(false);
                    app.overlay.mouse(hwnd, msg, w, l);
                    return LRESULT(0);
                }
                WM_KILLFOCUS => unsafe {
                    app.mouse_tracked.set(false);
                    let _ = ReleaseCapture();
                },
                WM_SETFOCUS if app.active.get() => unsafe {
                    let _ = app
                        .overlay
                        .controller
                        .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                },
                WM_CLOSE => {
                    app.request_close();
                    return LRESULT(0);
                }
                QUIT => {
                    unsafe { PostQuitMessage(0) };
                    return LRESULT(0);
                }
                OPEN => {
                    let _ = app.open();
                    return LRESULT(0);
                }
                crate::session::COMPLETE => {
                    app.complete();
                    return LRESULT(0);
                }
                _ => {}
            }
        } else {
            let child = app.children.borrow().get(&(hwnd.0 as isize)).cloned();
            if let Some(c) = child {
                match msg {
                    SET_FRAME => {
                        let _ = set_custom_frame(hwnd, true);
                        let _ = notify_state(hwnd, &c);
                        return LRESULT(0);
                    }
                    WM_SIZE if w.0 != SIZE_MINIMIZED as usize => {
                        let _ = resize(hwnd, &c);
                        let _ = notify_state(hwnd, &c);
                    }
                    WM_DPICHANGED => unsafe {
                        let r = *(l.0 as *const RECT);
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            r.left,
                            r.top,
                            r.right - r.left,
                            r.bottom - r.top,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    },
                    WM_MOVE => unsafe {
                        let _ = c.NotifyParentWindowPositionChanged();
                    },
                    WM_CLOSE => {
                        app.children.borrow_mut().remove(&(hwnd.0 as isize));
                        unsafe {
                            let _ = c.Close();
                            let _ = DestroyWindow(hwnd);
                        }
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

pub fn popup(
    env: &ICoreWebView2Environment,
    args: ICoreWebView2NewWindowRequestedEventArgs,
) -> Result<()> {
    unsafe {
        args.SetHandled(true)?;
        let mut uri = PWSTR::null();
        args.Uri(&mut uri)?;
        let mut user = BOOL::default();
        args.IsUserInitiated(&mut user)?;
        let uri = CoTaskMemPWSTR::from(uri).to_string();
        if !user.as_bool()
            || !matches!(uri.as_str(), "" | "about:blank")
            || current_child_count() >= 2
        {
            return Ok(());
        }
        let features = args.WindowFeatures()?;
        let (mut width, mut height, mut x, mut y) = (0, 0, 0, 0);
        let mut position = BOOL::default();
        features.HasPosition(&mut position)?;
        features.Width(&mut width)?;
        features.Height(&mut height)?;
        features.Left(&mut x)?;
        features.Top(&mut y)?;
        // The browser saves the client rectangle in CSS pixels. CreateWindowExW
        // takes the outer frame in physical pixels, including title and borders.
        let window = window(None, "Falx Editor · Tools", 1240, 780)?;
        let dpi = GetDpiForWindow(window);
        let px = |v: i32| (v as f64 * dpi as f64 / 96.).round() as i32;
        let origin = POINT {
            x: px((x as i32).clamp(-65536, 65536)),
            y: px((y as i32).clamp(-65536, 65536)),
        };
        // WebView2 rounds the CSS viewport size up to a whole pixel.
        // Round the inverse down to avoid growth on each detach.
        let client_px = |v: i32| (v as i64 * dpi as i64 / 96) as i32;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: client_px(if width == 0 {
                1240
            } else {
                width.clamp(480, 8192) as i32
            }),
            bottom: client_px(if height == 0 {
                780
            } else {
                height.clamp(300, 8192) as i32
            }),
        };
        AdjustWindowRectExForDpi(
            &mut rect,
            CLIENT_FRAME,
            false,
            WINDOW_EX_STYLE::default(),
            dpi,
        )?;
        // Match WM_NCCALCSIZE so restoring a popout never grows its height.
        rect.top = 0;
        let (mut w, mut h) = (rect.right - rect.left, rect.bottom - rect.top);
        let mut flags = SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER;
        let (mut left, mut top) = (0, 0);
        let monitor = MonitorFromPoint(origin, MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if position.as_bool()
            && !monitor.is_invalid()
            && GetMonitorInfoW(monitor, &mut info).as_bool()
        {
            let area = info.rcWork;
            w = w.min(area.right - area.left);
            h = h.min(area.bottom - area.top);
            left = (origin.x + rect.left).clamp(area.left, area.right - w);
            top = (origin.y + rect.top).clamp(area.top, area.bottom - h);
            flags &= !SWP_NOMOVE;
        }
        SetWindowPos(window, None, left, top, w, h, flags)?;
        let deferral = args.GetDeferral()?;
        env.CreateCoreWebView2Controller(
            window,
            &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                move |status, controller| {
                    let result = (|| -> Result<()> {
                        status?;
                        let controller =
                            controller.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
                        let web = controller.CoreWebView2()?;
                        enable_drag(&web)?;
                        let mut token = 0;
                        web.add_WebMessageReceived(
                            &WebMessageReceivedEventHandler::create(Box::new(
                                move |sender, args| {
                                    let (Some(web), Some(args)) = (sender, args) else {
                                        return Ok(());
                                    };
                                    let mut ptr = PWSTR::null();
                                    args.Source(&mut ptr)?;
                                    if CoTaskMemPWSTR::from(ptr).to_string() != "about:blank" {
                                        return Ok(());
                                    }
                                    args.WebMessageAsJson(&mut ptr)?;
                                    let raw = CoTaskMemPWSTR::from(ptr).to_string();
                                    if raw.len() < 128
                                        && let Ok(m) =
                                            serde_json::from_str::<serde_json::Value>(&raw)
                                        && m["op"] == "caption"
                                        && let Some(action) = m["action"].as_str()
                                    {
                                        caption_command(window, &web, action)?;
                                    }
                                    Ok(())
                                },
                            )),
                            &mut token,
                        )?;
                        web.add_DocumentTitleChanged(
                            &DocumentTitleChangedEventHandler::create(Box::new(
                                move |sender, _| {
                                    if let Some(web) = sender {
                                        let mut title = PWSTR::null();
                                        web.DocumentTitle(&mut title)?;
                                        let title = CoTaskMemPWSTR::from(title).to_string();
                                        if matches!(
                                            title.as_str(),
                                            "Profiler · FalxEngine" | "RenderGraph · FalxEngine"
                                        ) {
                                            SetWindowTextW(window, &HSTRING::from(title))?;
                                        }
                                    }
                                    Ok(())
                                },
                            )),
                            &mut token,
                        )?;
                        web.add_WindowCloseRequested(
                            &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                                PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0))
                            })),
                            &mut token,
                        )?;
                        web.add_NavigationStarting(
                            &NavigationStartingEventHandler::create(Box::new(move |_, arg| {
                                if let Some(a) = arg {
                                    let mut p = PWSTR::null();
                                    a.Uri(&mut p)?;
                                    if CoTaskMemPWSTR::from(p).to_string() != "about:blank" {
                                        a.SetCancel(true)?;
                                    }
                                }
                                Ok(())
                            })),
                            &mut token,
                        )?;
                        resize(window, &controller)?;
                        controller.SetIsVisible(true)?;
                        args.SetNewWindow(&web)?;
                        if let Some(app) = host::current() {
                            app.children
                                .borrow_mut()
                                .insert(window.0 as isize, controller);
                        }
                        let _ = ShowWindow(window, SW_SHOW);
                        Ok(())
                    })();
                    if result.is_err() {
                        let _ = DestroyWindow(window);
                    }
                    deferral.Complete()
                },
            )),
        )
    }
}
fn current_child_count() -> usize {
    host::current().map_or(0, |a| a.children.borrow().len())
}

#[test]
fn custom_frame_paints_to_top_and_keeps_resize_hits() -> Result<()> {
    use windows::Win32::Graphics::Gdi::ClientToScreen;

    let hwnd = window(None, "Frame test", 800, 600)?;
    unsafe {
        set_custom_frame(hwnd, true)?;
        let mut bounds = RECT::default();
        GetWindowRect(hwnd, &mut bounds)?;
        let mut origin = POINT::default();
        ClientToScreen(hwnd, &mut origin).ok()?;
        assert_eq!(origin.y, bounds.top);
        let hit = |x: i32, y: i32| {
            let point = LPARAM(((y as isize) << 16) | (x as u16 as isize));
            SendMessageW(hwnd, WM_NCHITTEST, None, Some(point)).0 as u32
        };
        let mid = (bounds.left + bounds.right) / 2;
        assert_eq!(hit(mid, bounds.top + 1), HTTOP);
        assert_eq!(hit(bounds.left + 1, bounds.top + 1), HTTOPLEFT);
        assert_eq!(hit(bounds.right - 2, bounds.top + 1), HTTOPRIGHT);
        assert_eq!(hit(mid, bounds.top + 60), HTCLIENT);
        set_custom_frame(hwnd, false)?;
        origin = POINT::default();
        ClientToScreen(hwnd, &mut origin).ok()?;
        assert!(origin.y > bounds.top);
        DestroyWindow(hwnd)
    }
}
