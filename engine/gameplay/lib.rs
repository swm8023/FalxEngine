//! Interpreter and script instances. This crate has no dependency on the engine.
#[macro_use]
#[allow(dead_code)]
mod abi;
use rhai::{AST, Array, CallFnOptions, Dynamic, Engine, INT, Map, Scope};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU32, Ordering},
    sync::{Mutex, OnceLock},
};

type Result<T> = std::result::Result<T, String>;
type Callback = fn(&[u8]) -> Vec<u8>;
static HOST: OnceLock<Callback> = OnceLock::new();
static INSTANCES: OnceLock<Mutex<HashMap<u32, Script>>> = OnceLock::new();
static NEXT: AtomicU32 = AtomicU32::new(1);

#[derive(Clone, Copy, Debug)]
struct ScriptCtx;
#[derive(Clone, Copy, Debug)]
struct WorldApi;
#[derive(Clone, Copy, Debug)]
struct UiApi;
#[derive(Clone, Copy, Debug)]
struct InputApi;
#[derive(Clone, Copy, Debug)]
struct GameApi;

/// Rhai-backed `GameplayHost` compiling one `.rhai` entity script into a sandboxed `Engine`.
pub struct Script {
    name: String,
    engine: Engine,
    ast: AST,
    scope: Scope<'static>,
    has_start: bool,
    has_ui_event: bool,
    has_update: bool,
    has_stop: bool,
}

impl Script {
    pub fn compile(name: &str, source: &str, max_operations: u64) -> Result<Self> {
        let engine = build_sandboxed_engine(max_operations);
        let ast = engine
            .compile(source)
            .map_err(|e| format!("compile script '{name}': {e}"))?;

        let mut has_start = false;
        let mut has_ui_event = false;
        let mut has_update = false;
        let mut has_stop = false;
        for f in ast.iter_functions() {
            match (f.name, f.params.len()) {
                ("on_start", 1) => has_start = true,
                ("on_ui_event", 2) => has_ui_event = true,
                ("on_update", 2) => has_update = true,
                ("on_stop", 1) => has_stop = true,
                _ => {}
            }
        }

        let mut scope = Scope::new();
        let _ = engine
            .eval_ast_with_scope::<Dynamic>(&mut scope, &ast)
            .map_err(|e| format!("init script '{name}': {e}"))?;

        Ok(Self {
            name: name.to_owned(),
            engine,
            ast,
            scope,
            has_start,
            has_ui_event,
            has_update,
            has_stop,
        })
    }

    fn hook(&mut self, op: &str, input: Value) -> Result<()> {
        let args = match op {
            "on_start" if self.has_start => vec![Dynamic::from(ScriptCtx)],
            "on_stop" if self.has_stop => vec![Dynamic::from(ScriptCtx)],
            "on_ui_event" if self.has_ui_event => vec![Dynamic::from(ScriptCtx), from_value(input)],
            "on_update" if self.has_update => vec![Dynamic::from(ScriptCtx), from_value(input)],
            "on_start" | "on_stop" | "on_update" | "on_ui_event" => return Ok(()),
            _ => return Err("invalid gameplay hook".into()),
        };
        self.engine
            .call_fn_with_options::<Dynamic>(
                CallFnOptions::new().eval_ast(false),
                &mut self.scope,
                &self.ast,
                op,
                args,
            )
            .map(|_| ())
            .map_err(|e| format!("script '{}' in {op}(): {e}", self.name))
    }
}

fn from_value(v: Value) -> Dynamic {
    match v {
        Value::Null => Dynamic::UNIT,
        Value::Bool(b) => Dynamic::from(b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Dynamic::from(i)
            } else {
                Dynamic::from(n.as_f64().unwrap_or_default())
            }
        }
        Value::String(s) => Dynamic::from(s),
        Value::Array(a) => Dynamic::from(a.into_iter().map(from_value).collect::<Array>()),
        Value::Object(o) => Dynamic::from(
            o.into_iter()
                .map(|(k, v)| (k.into(), from_value(v)))
                .collect::<Map>(),
        ),
    }
}
fn to_value(v: Dynamic) -> Value {
    if v.is_unit() {
        Value::Null
    } else if let Ok(b) = v.as_bool() {
        b.into()
    } else if let Ok(i) = v.as_int() {
        i.into()
    } else if let Ok(f) = v.as_float() {
        f.into()
    } else if v.is_array() {
        Value::Array(v.cast::<Array>().into_iter().map(to_value).collect())
    } else {
        v.to_string().into()
    }
}
fn call(name: &str, args: &[Value]) -> Dynamic {
    let Some(host) = HOST.get() else {
        return Dynamic::UNIT;
    };
    let request = serde_json::to_vec(&(name, args)).expect("serializing API call");
    from_value(serde_json::from_slice(&host(&request)).unwrap_or_default())
}

type Text = String;
macro_rules! arg {
    ($v:expr,Dynamic) => {
        to_value($v)
    };
    ($v:expr,Array) => {
        to_value(Dynamic::from($v))
    };
    ($v:expr,$ty:ident) => {
        Value::from($v)
    };
}
macro_rules! register {
    ($($api:ident $name:ident $call:ident($($param:ident: $ty:ident),*);)*)=>{
        fn register_api(engine:&mut Engine){
            $(engine.register_fn(stringify!($name),|_:&mut $api,$($param:$ty),*| {
                call(stringify!($call), &[$(arg!($param,$ty)),*])
            });)*
        }
    }
}
gameplay_api!(register);

fn build_sandboxed_engine(max_operations: u64) -> Engine {
    let mut engine = Engine::new();
    engine.set_max_operations(max_operations.max(1_000));
    engine.set_max_call_levels(32);
    engine.set_max_expr_depths(64, 32);
    engine.set_max_string_size(64 * 1024);
    engine.set_max_array_size(4096);
    engine.set_max_map_size(2048);

    engine
        .register_type_with_name::<ScriptCtx>("GameplayCtx")
        .register_type_with_name::<WorldApi>("WorldApi")
        .register_type_with_name::<UiApi>("UiApi")
        .register_type_with_name::<InputApi>("InputApi")
        .register_type_with_name::<GameApi>("GameApi");

    // Top-level ctx sub-API getters + convenience log()
    engine
        .register_get("entity", |_: &mut ScriptCtx| call("context_entity", &[]))
        .register_get("properties", |_: &mut ScriptCtx| {
            call("context_properties", &[])
        })
        .register_get("world", |_: &mut ScriptCtx| WorldApi)
        .register_get("ui", |_: &mut ScriptCtx| UiApi)
        .register_get("input", |_: &mut ScriptCtx| InputApi)
        .register_get("game", |_: &mut ScriptCtx| GameApi)
        .register_fn("log", |_: &mut ScriptCtx, msg: &str| {
            let _ = call("game_log", &[msg.into()]);
        });

    register_api(&mut engine);

    engine
}

/// Each instance has one owner. The synchronous callback is only valid inside a hook.
pub fn invoke(id: u32, request: &[u8], host: Callback) -> Result<u32> {
    HOST.get_or_init(|| host);
    let (op, input): (&str, Value) = serde_json::from_slice(request).map_err(|e| e.to_string())?;
    let mut scripts = INSTANCES
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| "gameplay lock failed")?;
    if op == "compile" && id == 0 {
        let (name, source, max): (String, String, u64) =
            serde_json::from_value(input).map_err(|e| e.to_string())?;
        let script = Script::compile(&name, &source, max)?;
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        if id == 0 || scripts.contains_key(&id) {
            return Err("no free gameplay handle".into());
        }
        scripts.insert(id, script);
        return Ok(id);
    }
    let script = scripts.get_mut(&id).ok_or("invalid script handle")?;
    if op == "drop" {
        scripts.remove(&id);
    } else {
        script.hook(op, input)?;
    }
    Ok(id)
}

#[cfg(all(feature = "module", not(target_arch = "wasm32")))]
mod native {
    use super::*;
    use std::ffi::c_void;
    static CALLBACK: OnceLock<abi::Host> = OnceLock::new();
    fn host(request: &[u8]) -> Vec<u8> {
        let mut reply = Vec::new();
        unsafe {
            CALLBACK.get().unwrap()(
                request.as_ptr(),
                request.len(),
                (&mut reply as *mut Vec<u8>).cast(),
                abi::receive,
            );
        }
        reply
    }
    #[unsafe(no_mangle)]
    pub extern "C" fn falx_gameplay_abi() -> u32 {
        abi::ABI
    }
    // SAFETY: request and error target must be live for this synchronous call.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn falx_gameplay_invoke(
        id: u32,
        data: *const u8,
        len: usize,
        callback: abi::Host,
        out: *mut c_void,
        reply: abi::Sink,
    ) -> u32 {
        CALLBACK.get_or_init(|| callback);
        match invoke(id, unsafe { std::slice::from_raw_parts(data, len) }, host) {
            Ok(handle) => handle,
            Err(e) => {
                unsafe { reply(out, e.as_ptr(), e.len()) };
                0
            }
        }
    }
    const _: abi::Entry = falx_gameplay_invoke;
}

#[cfg(all(feature = "module", target_arch = "wasm32"))]
mod browser {
    use super::*;
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace=globalThis)]
        fn falx_gameplay_request(data: &[u8]) -> Vec<u8>;
    }
    #[wasm_bindgen]
    pub fn falx_gameplay_abi() -> u32 {
        abi::ABI
    }
    #[wasm_bindgen]
    pub fn falx_gameplay_invoke(id: u32, request: &[u8]) -> Result<u32> {
        invoke(id, request, |bytes| falx_gameplay_request(bytes))
    }
}
