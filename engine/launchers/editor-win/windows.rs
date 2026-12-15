//! HWND ownership and the WebView2 composition layer above the 3D child.
use crate::host;
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::core::Result;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{DirectComposition::*, Gdi::ScreenToClient},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

pub const QUIT: u32 = WM_APP + 2;
pub const OPEN: u32 = WM_APP + 3;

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

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if let Some(app) = host::current() {
        if hwnd == app.viewport {
            if msg == WM_NCHITTEST {
                return LRESULT(HTTRANSPARENT as isize);
            }
        } else if hwnd == app.hwnd {
            match msg {
                WM_SIZE => {
                    let _ = resize(hwnd, &app.login);
                    let _ = resize(hwnd, &app.overlay.controller);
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
                WM_KILLFOCUS => unsafe {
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
                    WM_SIZE => {
                        let _ = resize(hwnd, &c);
                    }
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
        use windows::Win32::{
            Graphics::Gdi::{
                GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint,
            },
            UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
        };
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
            WS_OVERLAPPEDWINDOW,
            false,
            WINDOW_EX_STYLE::default(),
            dpi,
        )?;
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
                        let mut token = 0;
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
