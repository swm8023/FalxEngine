use crate::{
    ipc,
    project::{Project, local_dir},
    renderdoc,
    session::{self, Channel, Event},
    win::{self, Overlay},
};
use falx_runtime::foundation::binary::hex_encode;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::mpsc,
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::{
        Foundation::*,
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
    core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, Result, w},
};

pub type Any<T> = std::result::Result<T, Box<dyn std::error::Error>>;
thread_local! {static UI:RefCell<Option<Rc<App>>> = const {RefCell::new(None)};}
pub fn current() -> Option<Rc<App>> {
    UI.with(|v| v.borrow().clone())
}
const START: &str = "https://falx-start.invalid/index.html";

pub struct App {
    pub hwnd: HWND,
    pub viewport: HWND,
    pub env: ICoreWebView2Environment,
    pub login: ICoreWebView2Controller,
    pub overlay: Overlay,
    pub active: Cell<bool>,
    pub project: RefCell<Option<Project>>,
    pub token: RefCell<String>,
    pub session: RefCell<Option<session::Session>>,
    pub pending: RefCell<HashMap<u64, ipc::Pending>>,
    pub serial: Cell<u64>,
    pub children: RefCell<HashMap<isize, ICoreWebView2Controller>>,
    pub channel: Channel,
    rx: mpsc::Receiver<Event>,
    adapter: RefCell<String>,
    ready: Cell<bool>,
    workbench_caption: Cell<bool>,
    probing: Cell<bool>,
    preference: Cell<bool>,
    pub restart: Cell<Option<bool>>,
    pub capture: Cell<Option<u64>>,
    pub visible: Cell<bool>,
    pub mouse_tracked: Cell<bool>,
}

fn post(controller: &ICoreWebView2Controller, msg: Value) -> Result<()> {
    unsafe {
        controller
            .CoreWebView2()?
            .PostWebMessageAsJson(&HSTRING::from(msg.to_string()))
    }
}
impl App {
    pub fn origin(&self) -> String {
        self.project
            .borrow()
            .as_ref()
            .map_or(String::new(), |p| p.origin.clone())
    }
    fn ready_page(&self, error: String) {
        let _ = post(&self.login, json!({"op":"ready","error":error}));
    }
    pub fn request_close(&self) {
        if self.active.get() && self.ready.get() {
            let _ = post(&self.overlay.controller, json!({"op":"closing"}));
        } else {
            self.quit();
        }
    }
    fn quit(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), win::QUIT, WPARAM(0), LPARAM(0));
        }
    }
    pub fn complete(&self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Probed(result) => {
                    self.probing.set(false);
                    match result {
                        Ok(project) => {
                            let _ = post(
                                &self.login,
                                json!({"op":"proof","origin":project.origin,"key":hex_encode(&project.server.builder)}),
                            );
                            self.project.replace(Some(project));
                        }
                        Err(e) => self.ready_page(format!("连接失败 · {e}")),
                    }
                }
                Event::Device(Ok(adapter)) => {
                    self.adapter.replace(adapter);
                    if let Some(project) = self.project.borrow().as_ref() {
                        let _ = post(
                            &self.login,
                            json!({"op":"connected","origin":project.origin,"target":project.target}),
                        );
                    }
                }
                Event::Device(Err(e)) => {
                    self.session.borrow_mut().take();
                    self.ready_page(format!("图形设备初始化失败 · {e}"));
                }
                Event::Reply(id, result) => {
                    if self.capture.get() == Some(id) {
                        self.capture.set(None);
                    }
                    let pending = self.pending.borrow_mut().remove(&id);
                    if let Some(p) = pending {
                        let _ = ipc::reply(&self.env, &p.args, result);
                        unsafe {
                            let _ = p.deferral.Complete();
                        }
                    }
                }
            }
        }
    }
    pub fn open(&self) -> Result<()> {
        let url = self.origin() + "/";
        self.active.set(true);
        unsafe {
            self.login.SetIsVisible(false)?;
            self.overlay.controller.SetIsVisible(true)?;
            self.overlay
                .controller
                .CoreWebView2()?
                .Navigate(&HSTRING::from(url))
        }
    }
    fn return_to_login(&self, message: &str) -> Result<()> {
        self.active.set(false);
        // The login document stays alive while the workbench is active.
        if unsafe {
            self.login
                .CoreWebView2()?
                .Settings()?
                .cast::<ICoreWebView2Settings9>()
        }
        .is_ok()
        {
            win::set_custom_frame(self.hwnd, true)?;
        }
        self.ready.set(false);
        self.token.borrow_mut().clear();
        self.project.replace(None);
        self.adapter.borrow_mut().clear();
        if let Some(session) = self.session.borrow_mut().take() {
            drop(session.sender);
            let _ = session.thread.join();
        }
        unsafe {
            let _ = ShowWindow(self.viewport, SW_HIDE);
            self.overlay.controller.SetIsVisible(false)?;
            self.login.SetIsVisible(true)?;
        }
        self.ready_page(message.into());
        Ok(())
    }
    fn login_message(&self, op: &str, msg: &Value) -> Result<()> {
        if op == "preference" {
            if let Some(enabled) = self.restart.take() {
                let err = if msg["ok"] == true {
                    match renderdoc::restart(enabled) {
                        Ok(()) => {
                            self.quit();
                            return Ok(());
                        }
                        Err(err) => err,
                    }
                } else {
                    "无法保存本机偏好".to_string()
                };
                post(
                    &self.login,
                    json!({"op":"rollback","enabled":self.preference.get()}),
                )?;
                post(
                    &self.overlay.controller,
                    json!({"op":"restartError","error":err}),
                )?;
            }
            return Ok(());
        }
        if self.active.get() {
            return Ok(());
        }
        match op {
            "init" => post(&self.login, json!({"op":"boot"}))?,
            "started" => {
                let pref = msg["enabled"] == true;
                self.preference.set(pref);
                if pref && !renderdoc::injected_launch() {
                    match renderdoc::restart(true) {
                        Ok(()) => self.quit(),
                        Err(e) => self.ready_page(format!("{e}，本次以普通模式启动")),
                    }
                } else if pref && !renderdoc::enabled() {
                    self.ready_page("RenderDoc 接入失败，本次以普通模式启动".into());
                } else {
                    self.ready_page(String::new());
                }
            }
            "probe" if !self.probing.replace(true) && self.session.borrow().is_none() => {
                let address = msg["address"].as_str().unwrap_or("").to_owned();
                let target = msg["target"].as_str().unwrap_or("").to_owned();
                self.project.replace(None);
                let channel = self.channel.clone();
                std::thread::spawn(move || {
                    channel.send(Event::Probed(Project::probe(&address, &target)))
                });
            }
            "connect" if self.session.borrow().is_none() => {
                if let Some(project) = self.project.borrow().clone() {
                    self.session.replace(Some(session::start(
                        self.viewport.0 as isize,
                        project,
                        self.channel.clone(),
                    )));
                }
            }
            "open" if !self.adapter.borrow().is_empty() => unsafe {
                PostMessageW(Some(self.hwnd), win::OPEN, WPARAM(0), LPARAM(0))?;
            },
            _ => {}
        }
        Ok(())
    }
    fn remote_message(&self, op: &str, msg: &Value) -> Result<()> {
        if !self.active.get() {
            return Ok(());
        }
        if op == "hello" {
            // WindowControls attaches before the engine handshake. Keep the
            // existing frame across navigation to avoid moving a maximized
            // client. Only older workbenches need the system caption back.
            if !self.workbench_caption.get() {
                win::set_custom_frame(self.hwnd, false)?;
            }
            let mut key = [0u8; 24];
            use ring::rand::SecureRandom;
            if ring::rand::SystemRandom::new().fill(&mut key).is_err() {
                return Ok(());
            }
            let token = hex_encode(&key);
            self.token.replace(token.clone());
            if let Some(p) = self.project.borrow().as_ref() {
                post(
                    &self.overlay.controller,
                    json!({"op":"hello","token":token,"target":p.target,
                    "project":p.server.project,"adapter":*self.adapter.borrow(),"protocol":1,"nativeStream":true,
                    "renderdoc":renderdoc::enabled(),"installed":renderdoc::installed(),"preference":self.preference.get()}),
                )?;
            }
            return Ok(());
        }
        if self.token.borrow().is_empty()
            || msg["token"].as_str() != Some(self.token.borrow().as_str())
        {
            return Ok(());
        }
        match op {
            "viewport" => {
                if let Ok([x, y, w, h]) = serde_json::from_value::<[i32; 4]>(msg["bounds"].clone())
                {
                    if let Some(session) = self.session.borrow().as_ref() {
                        session.resize(w.clamp(0, 16384) as u32, h.clamp(0, 16384) as u32);
                    }
                    unsafe {
                        self.visible.set(w > 0 && h > 0);
                        if w <= 0 || h <= 0 {
                            let _ = ShowWindow(self.viewport, SW_HIDE);
                        } else {
                            SetWindowPos(
                                self.viewport,
                                None,
                                x.clamp(0, 32768),
                                y.clamp(0, 32768),
                                w.min(16384),
                                h.min(16384),
                                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
                            )?;
                        }
                    }
                }
            }
            "ready" => self.ready.set(true),
            "restart"
                if self.ready.get()
                    && self.capture.get().is_none()
                    && self.restart.get().is_none() =>
            {
                if let Some(enabled) = msg["enabled"].as_bool() {
                    self.restart.set(Some(enabled));
                    post(&self.login, json!({"op":"preference","enabled":enabled}))?;
                }
            }
            "cancel" if !self.ready.get() => self.return_to_login("连接已取消")?,
            "close" => self.quit(),
            _ => {}
        }
        Ok(())
    }

    fn listeners(&self, web: &ICoreWebView2, local: bool) -> Result<()> {
        win::enable_drag(web)?;
        unsafe {
            let mut id = 0;
            web.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let (Some(a), Some(app)) = (args, current()) {
                        let mut ptr = PWSTR::null();
                        a.Uri(&mut ptr)?;
                        let url = CoTaskMemPWSTR::from(ptr).to_string();
                        let allowed = if local {
                            url == START
                        } else {
                            app.active.get() && url == app.origin() + "/"
                        };
                        a.SetCancel(!allowed)?;
                        if !local && allowed {
                            app.token.borrow_mut().clear();
                            app.ready.set(false);
                            app.workbench_caption.set(false);
                        }
                    }
                    Ok(())
                })),
                &mut id,
            )?;
            web.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(a), Some(app)) = (args, current()) {
                        let mut ptr = PWSTR::null();
                        a.Source(&mut ptr)?;
                        let url = CoTaskMemPWSTR::from(ptr).to_string();
                        if if local {
                            url != START
                        } else {
                            url != app.origin() + "/"
                        } {
                            return Ok(());
                        }
                        a.WebMessageAsJson(&mut ptr)?;
                        let raw = CoTaskMemPWSTR::from(ptr).to_string();
                        if raw.len() > 8192 {
                            return Ok(());
                        }
                        if let Ok(msg) = serde_json::from_str::<Value>(&raw) {
                            let op = msg["op"].as_str().unwrap_or("");
                            if op == "caption" {
                                if local != app.active.get()
                                    && let Some(action) = msg["action"].as_str()
                                {
                                    let c = if local {
                                        &app.login
                                    } else {
                                        &app.overlay.controller
                                    };
                                    win::caption_command(app.hwnd, &c.CoreWebView2()?, action)?;
                                    if !local && action == "attach" {
                                        app.workbench_caption.set(true);
                                    }
                                }
                            } else if local {
                                app.login_message(op, &msg)?;
                            } else {
                                app.remote_message(op, &msg)?;
                            }
                        }
                    }
                    Ok(())
                })),
                &mut id,
            )?;
            web.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    if let (Some(a), Some(app)) = (args, current()) {
                        if local {
                            a.SetHandled(true)?;
                        } else {
                            win::popup(&app.env, a)?;
                        }
                    }
                    Ok(())
                })),
                &mut id,
            )?;
            if !local {
                ipc::install(web)?;
                web.add_NavigationCompleted(
                    &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                        if let (Some(a), Some(app)) = (args, current()) {
                            let mut ok = BOOL::default();
                            a.IsSuccess(&mut ok)?;
                            if !ok.as_bool() && app.active.get() && !app.ready.get() {
                                app.return_to_login("工作台加载失败，请检查服务器后重试")?;
                            }
                        }
                        Ok(())
                    })),
                    &mut id,
                )?;
            }
        }
        Ok(())
    }
}

fn start() -> Any<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let hwnd = win::window(None, "Falx Editor", 1550, 980)?;
        let viewport = win::window(Some(hwnd), "Viewport", 16, 16)?;
        let dir = local_dir().join("Start");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("index.html"), include_str!("start.html"))?;
        let user = HSTRING::from(local_dir().join("WebView2").as_os_str());
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |cb| {
                CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &user, None, &cb)
                    .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |status, c| {
                let _ = tx.send(status.and_then(|_| c.ok_or_else(|| E_POINTER.into())));
                Ok(())
            }),
        )?;
        let env = rx.recv()??;
        let e = env.clone();
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |cb| {
                e.CreateCoreWebView2Controller(hwnd, &cb)
                    .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |status, c| {
                let _ = tx.send(status.and_then(|_| c.ok_or_else(|| E_POINTER.into())));
                Ok(())
            }),
        )?;
        let login = rx.recv()??;
        let overlay = Overlay::new(hwnd, &env)?;
        let (tx, rx) = mpsc::channel();
        let app = Rc::new(App {
            hwnd,
            viewport,
            env,
            login,
            overlay,
            channel: Channel(hwnd.0 as isize, tx),
            rx,
            active: Cell::new(false),
            project: RefCell::default(),
            token: RefCell::default(),
            session: RefCell::default(),
            pending: RefCell::default(),
            serial: Cell::new(0),
            children: RefCell::default(),
            adapter: RefCell::default(),
            ready: Cell::new(false),
            workbench_caption: Cell::new(false),
            probing: Cell::new(false),
            preference: Cell::new(false),
            restart: Cell::new(None),
            capture: Cell::new(None),
            visible: Cell::new(false),
            mouse_tracked: Cell::new(false),
        });
        UI.with(|v| v.replace(Some(app.clone())));
        win::resize(hwnd, &app.login)?;
        let local = app.login.CoreWebView2()?;
        local
            .cast::<ICoreWebView2_3>()?
            .SetVirtualHostNameToFolderMapping(
                w!("falx-start.invalid"),
                &HSTRING::from(dir.as_os_str()),
                COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY,
            )?;
        app.listeners(&local, true)?;
        app.listeners(&app.overlay.controller.CoreWebView2()?, false)?;
        app.login.SetIsVisible(true)?;
        local.Navigate(&HSTRING::from(START))?;
        let _ = ShowWindow(hwnd, SW_SHOW);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        UI.with(|v| v.borrow_mut().take());
        if let Some(s) = app.session.borrow_mut().take() {
            drop(s.sender);
            let _ = s.thread.join();
        }
        for (_, c) in app.children.borrow_mut().drain() {
            let _ = c.Close();
        }
        app.overlay.controller.Close()?;
        app.login.Close()?;
        DestroyWindow(hwnd)?;
        Ok(())
    }
}

pub fn run() {
    if let Err(e) = start() {
        let msg = format!("启动失败，请检查 WebView2 Runtime 和图形驱动。\n{e}");
        unsafe {
            MessageBoxW(None, &HSTRING::from(msg), w!("Falx Editor"), MB_ICONERROR);
        }
    }
}
