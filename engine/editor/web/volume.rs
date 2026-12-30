use super::*;
use crate::service::volume::{Change, SceneEdit, debug};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Command {
    Worlds,
    Context,
    Apply {
        token: String,
        changes: Vec<Change>,
        scene: Option<SceneEdit>,
    },
    Gesture {
        scene: SceneEdit,
    },
    Cancel {
        path: Vec<u32>,
        token: Option<String>,
    },
    #[serde(untagged)]
    Runtime {
        world: u32,
        instance: Option<u64>,
        #[serde(flatten)]
        action: debug::Operation,
    },
}

/// One buffer protocol for WebAssembly and the native IPC dispatcher.
/// The request sent to the server identifies the exact authoring revision.
/// A late reply may never edit a different gesture, World or file revision.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_volume() -> i32 {
    let cmd = match serde_json::from_slice::<Command>(&runtime::take_input()) {
        Ok(cmd) => cmd,
        Err(e) => return runtime::result(Err(Error(format!("invalid Volume command: {e}")))),
    };
    let result = match cmd {
        Command::Worlds => runtime::with(|s| Ok(debug::worlds(&s.app))),
        Command::Runtime {
            world,
            instance,
            action,
        } => runtime::with(|s| debug::execute(&mut s.app, world, instance, action)),
        Command::Context => MAPS.with(|slot| {
            let maps = slot.borrow();
            let tx = maps
                .as_ref()
                .and_then(|m| m.changes.as_ref())
                .ok_or_else(|| Error("Map is not ready".into()))?;
            EDITOR.with(|e| tx.volume_context(&e.borrow()))
        }),
        Command::Gesture { scene } => {
            return map_edit(|tx, app| {
                EDITOR
                    .with(|e| tx.volume_edit(app, &mut e.borrow_mut(), vec![], Some(scene), false))
            });
        }
        Command::Cancel { path, token } => {
            return map_edit(|tx, app| {
                if let Some(token) = token
                    && EDITOR.with(|e| tx.volume_context(&e.borrow()))?["token"] != token
                {
                    return Ok(());
                }
                tx.cancel_volume(app, &path)
            });
        }
        Command::Apply {
            token,
            changes,
            scene,
        } => {
            return map_edit(|tx, app| {
                EDITOR.with(|e| {
                    let mut editor = e.borrow_mut();
                    ensure(
                        tx.volume_context(&editor)?["token"] == token,
                        "stale Volume command",
                    )?;
                    tx.volume_edit(app, &mut editor, changes, scene, true)
                })
            });
        }
    };
    match result {
        Ok(value) => {
            runtime::output(value.to_string().into_bytes());
            0
        }
        Err(e) => runtime::result(Err(e)),
    }
}
