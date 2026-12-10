use crate::{Editor, project::Project};
use falx_runtime::{
    application::browser as runtime,
    fileloader::FileLoader,
    filesystem::{MemoryFileSystem, ready},
    foundation::{Error, Result, Transform},
};
use std::cell::RefCell;
thread_local! { static EDITOR:RefCell<Editor>=RefCell::new(Editor::new(Project::new("Untitled"))); }
fn preview() -> Result<()> {
    let package = EDITOR.with(|e| falx_build::build_package(&e.borrow().project.scene, 1))?;
    let mut loader = ready(FileLoader::open(
        MemoryFileSystem::from_file("preview.fpak", package),
        "preview.fpak",
        1,
    ))?;
    let scene = ready(loader.scene(1))?;
    runtime::preview(&scene)
}
fn execute(f: impl FnOnce(&mut Editor) -> Result<()>) -> i32 {
    let result = EDITOR
        .with(|e| f(&mut e.borrow_mut()))
        .and_then(|()| preview());
    runtime::result(result)
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_new() -> i32 {
    let name = String::from_utf8_lossy(&runtime::input()).to_string();
    let project = Project::new(if name.is_empty() { "Untitled" } else { &name });
    if let Err(e) = project.encode() {
        return runtime::result(Err(e));
    }
    EDITOR.with(|e| *e.borrow_mut() = Editor::new(project));
    runtime::result(preview())
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_open() -> i32 {
    let bytes = runtime::input();
    let result = Project::decode(&bytes).and_then(|p| {
        let mut editor = Editor::new(p);
        editor.acknowledge_save(bytes)?;
        EDITOR.with(|e| *e.borrow_mut() = editor);
        preview()
    });
    runtime::result(result)
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_state() {
    runtime::output(EDITOR.with(|e| e.borrow().state_json().into_bytes()));
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_save_bytes() -> i32 {
    match EDITOR.with(|e| e.borrow().project.encode()) {
        Ok(b) => {
            runtime::output(b);
            0
        }
        Err(e) => runtime::result(Err(e)),
    }
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_ack_save() -> i32 {
    let bytes = runtime::input();
    runtime::result(EDITOR.with(|e| e.borrow_mut().acknowledge_save(bytes)))
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_add(primitive: u32) -> i32 {
    execute(|e| e.add(primitive))
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_delete(id: u32) -> i32 {
    execute(|e| e.remove(id))
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_undo() -> i32 {
    execute(|e| {
        e.undo();
        Ok(())
    })
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_redo() -> i32 {
    execute(|e| {
        e.redo();
        Ok(())
    })
}
#[wasm_bindgen::prelude::wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn editor_transform(
    id: u32,
    x: f32,
    y: f32,
    z: f32,
    rx: f32,
    ry: f32,
    rz: f32,
    sx: f32,
    sy: f32,
    sz: f32,
) -> i32 {
    execute(|e| {
        e.transform(
            id,
            Transform {
                translation: [x, y, z],
                rotation: [rx, ry, rz],
                scale: [sx, sy, sz],
            },
        )
    })
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_color(id: u32, r: f32, g: f32, b: f32) -> i32 {
    execute(|e| e.color(id, [r, g, b, 1.]))
}
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_commit_camera() -> i32 {
    match runtime::with(|s| s.app.camera_pose()) {
        Some(pose) => execute(|e| e.camera(pose)),
        None => runtime::result(Err(Error("camera missing".into()))),
    }
}
