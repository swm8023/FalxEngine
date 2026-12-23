//! Owns script handles, while the interpreter lives in the Gameplay module.
use super::{GameplayContext, GameplayHost, api, bridge};
use crate::foundation::{Error, Result};
use crate::ui::UiEvent;
use serde_json::{Value, json};
use std::cell::Cell;

/// Default maximum Rhai VM operations allowed per lifecycle hook invocation (catches infinite loops).
pub const DEFAULT_MAX_OPERATIONS_PER_FRAME: u64 = 200_000;

thread_local! {
    static ACTIVE_CTX: Cell<*mut GameplayContext<'static>> = const { Cell::new(std::ptr::null_mut()) };
}

struct ActiveCtxGuard {
    prev: *mut GameplayContext<'static>,
}

impl ActiveCtxGuard {
    fn enter(ctx: &mut GameplayContext<'_>) -> Self {
        let ptr = (ctx as *mut GameplayContext<'_>).cast::<GameplayContext<'static>>();
        let prev = ACTIVE_CTX.with(|cell| cell.replace(ptr));
        Self { prev }
    }
}

impl Drop for ActiveCtxGuard {
    fn drop(&mut self) {
        ACTIVE_CTX.with(|cell| cell.set(self.prev));
    }
}

pub(super) fn request(bytes: &[u8]) -> Vec<u8> {
    let ptr = ACTIVE_CTX.with(Cell::get);
    if ptr.is_null() {
        return vec![];
    }
    // Only synchronous requests from inside a hook have an active context.
    api::request(unsafe { &mut *ptr }, bytes).unwrap_or_default()
}

pub struct RhaiGameplayHost(u32);

impl RhaiGameplayHost {
    pub fn compile(name: &str, source: &str, max_operations: u64) -> Result<Self> {
        bridge::invoke(0, &json!(["compile", [name, source, max_operations]])).map(Self)
    }
    fn hook(&self, ctx: &mut GameplayContext<'_>, op: &str, data: Value) -> Result<()> {
        let _guard = ActiveCtxGuard::enter(ctx);
        let result = bridge::invoke(self.0, &json!([op, data]))?;
        if result != self.0 {
            return Err(Error("invalid gameplay instance".into()));
        }
        Ok(())
    }
}
impl Drop for RhaiGameplayHost {
    fn drop(&mut self) {
        let _ = bridge::invoke(self.0, &json!(["drop", null]));
    }
}
impl GameplayHost for RhaiGameplayHost {
    fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        self.hook(ctx, "on_start", Value::Null)
    }
    fn on_stop(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
        self.hook(ctx, "on_stop", Value::Null)
    }
    fn on_update(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()> {
        self.hook(ctx, "on_update", f64::from(dt).into())
    }
    fn on_ui_event(&mut self, ctx: &mut GameplayContext<'_>, event: &UiEvent) -> Result<()> {
        self.hook(ctx, "on_ui_event", Value::Object(api::event(event)))
    }
}
