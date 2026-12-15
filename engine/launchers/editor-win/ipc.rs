use crate::{
    host::{self, App},
    session::{Call, Event, packet},
};
use serde_json::{Value, json};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::core::Result;
use windows::{
    Win32::{Foundation::E_POINTER, System::Com::STATFLAG_NONAME, UI::Shell::SHCreateMemStream},
    core::*,
};

pub struct Pending {
    pub args: ICoreWebView2WebResourceRequestedEventArgs,
    pub deferral: ICoreWebView2Deferral,
}

pub fn reply(
    env: &ICoreWebView2Environment,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    result: std::result::Result<Vec<u8>, String>,
) -> Result<()> {
    let (status, data) = match result {
        Ok(data) => (200, data),
        Err(e) => (400, e.into_bytes()),
    };
    unsafe {
        let content =
            SHCreateMemStream(Some(&data)).ok_or_else(|| windows::core::Error::from(E_POINTER))?;
        let resp = env.CreateWebResourceResponse(
            &content,
            status,
            if status == 200 {
                w!("OK")
            } else {
                w!("Bad Request")
            },
            w!("Content-Type: application/octet-stream\r\nCache-Control: no-store\r\n"),
        )?;
        args.SetResponse(&resp)
    }
}

fn parse(req: &ICoreWebView2WebResourceRequest, app: &App) -> host::Any<Call> {
    let mut p = PWSTR::null();
    unsafe {
        req.Uri(&mut p)?;
        let uri = CoTaskMemPWSTR::from(p).to_string();
        let origin = app.origin();
        if !app.active.get()
            || app.token.borrow().is_empty()
            || uri != format!("{origin}/__falx/{}", app.token.borrow())
        {
            return Err("document expired".into());
        }
        req.Method(&mut p)?;
        if CoTaskMemPWSTR::from(p).to_string() != "POST" {
            return Err("only POST is allowed".into());
        }
        req.Headers()?.GetHeader(w!("Origin"), &mut p)?;
        if CoTaskMemPWSTR::from(p).to_string() != origin {
            return Err("wrong origin".into());
        }
        let stream = req.Content()?;
        let mut stat = Default::default();
        stream.Stat(&mut stat, STATFLAG_NONAME)?;
        if stat.cbSize == 0 || stat.cbSize > 512 * 1024 * 1024 {
            return Err("invalid request size".into());
        }
        let mut data = vec![0u8; stat.cbSize as usize];
        let mut read = 0;
        stream
            .Read(data.as_mut_ptr().cast(), data.len() as u32, Some(&mut read))
            .ok()?;
        if read as usize != data.len() {
            return Err("truncated editor message".into());
        }
        let n = data
            .iter()
            .take(65536)
            .position(|v| *v == b'\n')
            .ok_or("invalid editor header")?;
        let (name, args): (String, Vec<Value>) = serde_json::from_slice(&data[..n])?;
        if args.len() > 12 || name.len() > 64 {
            return Err("invalid editor command".into());
        }
        data.drain(..=n);
        let id = app.serial.get() + 1;
        app.serial.set(id);
        Ok(Call {
            id,
            name,
            args,
            input: data,
        })
    }
}

// WebView2 owns the COM objects on the STA. The RHI and network workers only
// see owned Rust data. Completing a deferral always happens back on this STA.
pub fn install(web: &ICoreWebView2) -> Result<()> {
    unsafe {
        web.AddWebResourceRequestedFilter(
            w!("http://*/__falx/*"),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        )?;
        web.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let (Some(app), Some(args)) = (host::current(), args) else {
                    return Ok(());
                };
                let call = match parse(&args.Request()?, &app) {
                    Ok(c) => c,
                    Err(e) => return reply(&app.env, &args, Err(e.to_string())),
                };
                if app.pending.borrow().len() >= 32 {
                    return reply(&app.env, &args, Err("too many editor requests".into()));
                }
                let id = call.id;
                if call.name == "capture" {
                    if !app.visible.get()
                        || app.capture.get().is_some()
                        || app.restart.get().is_some()
                    {
                        return reply(&app.env, &args, Err("视口隐藏或已有抓帧请求".into()));
                    }
                    app.capture.set(Some(id));
                }
                let deferral = args.GetDeferral()?;
                app.pending
                    .borrow_mut()
                    .insert(id, Pending { args, deferral });
                let channel = app.channel.clone();
                if call.name == "asset" {
                    let project = app.project.borrow().clone();
                    std::thread::spawn(move || {
                        let result = (|| {
                            let uid = call
                                .args
                                .first()
                                .and_then(Value::as_str)
                                .ok_or("missing asset uid")?;
                            let bytes = project.ok_or("project unavailable")?.asset(uid)?;
                            Ok(packet(json!(0), &bytes))
                        })();
                        channel.send(Event::Reply(id, result));
                    });
                } else if !app
                    .session
                    .borrow()
                    .as_ref()
                    .is_some_and(|s| s.sender.send(call).is_ok())
                {
                    channel.send(Event::Reply(id, Err("原生会话已结束".into())));
                }
                Ok(())
            })),
            &mut 0,
        )
    }
}
