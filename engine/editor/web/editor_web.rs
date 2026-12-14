use crate::{Editor, asset_ops, project::DirectoryProject};
use falx_build::{
    cook::LazyCooker,
    import_texture::cook_texture_2d,
    meta::{AssetMeta, CookPlatform, TextureMeta},
    project::{AnimatorToml, EnvironmentToml, LightToml, MaterialToml},
};
use falx_runtime::{
    application::browser as runtime,
    fileloader::{
        cooked::{
            AnimatorData, CameraData, CookedAsset, EnvironmentData, LightData, LightKind,
            MeshRendererData, SceneAsset, SceneEntityData, TextureAsset,
        },
        uid::{AssetUid, builtin_uids},
    },
    foundation::{CameraPose, Error, Result, Transform, WorldId, math::Vec3},
    render::PostProcessSettings,
    scene::{MeshRenderer, WorldTransform},
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    sync::Arc,
};

#[path = "projection.rs"]
mod projection;

const WORLD_MAIN: WorldId = WorldId(1);
const WORLD_MODEL_PREVIEW: WorldId = WorldId(2);
const WORLD_MATERIAL_PREVIEW: WorldId = WorldId(3);

thread_local! {
    // Only the editor's free view survives a rebuild of the same scene.
    // Never put navigation in the project, asset registry or undo history.
    static FREE_VIEW: Cell<Option<(AssetUid, CameraPose)>> = const { Cell::new(None) };
    static EDITOR: RefCell<Editor> = RefCell::new(Editor::new(DirectoryProject::new("Untitled")));
    static LOADED_ASSET_KEYS: RefCell<BTreeMap<AssetUid, String>> = const { RefCell::new(BTreeMap::new()) };
}

fn record_loaded_asset(project: &DirectoryProject, uid: AssetUid) {
    if let Some(key) = asset_ops::asset_residency_key(project, uid) {
        LOADED_ASSET_KEYS.with(|k| {
            k.borrow_mut().insert(uid, key);
        });
    }
}

fn sync_main_preview() -> Result<()> {
    let (scene, cooked_map) = EDITOR.with(|e| {
        LOADED_ASSET_KEYS.with(|keys| {
            asset_ops::cook_active_scene_delta(
                &mut e.borrow_mut().project,
                CookPlatform::Web,
                &mut keys.borrow_mut(),
            )
        })
    })?;
    let batch: Vec<(AssetUid, Arc<CookedAsset>)> = cooked_map
        .into_iter()
        .map(|(u, a)| (u, Arc::new(a)))
        .collect();
    runtime::preview_scene(WORLD_MAIN, &scene, &batch, None)?;
    EDITOR.with(|e| {
        let editor = e.borrow();
        if let Some((uid, pose)) = FREE_VIEW.get() {
            if editor.project.active_scene == uid {
                runtime::with(|s| s.app.set_camera(pose))?;
            } else {
                FREE_VIEW.set(None);
                projection::clear();
            }
        }
        projection::restore(editor.project.active_scene)?;
        sync_post_process(&editor)
    })
}

fn sync_post_process(editor: &Editor) -> Result<()> {
    runtime::set_post_process(
        WORLD_MAIN,
        editor.project.settings.post_process,
        editor.post_process_bypass,
    )
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_post_warning() -> Option<String> {
    runtime::post_warning().map(str::to_owned)
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_rg_set_capture(mode: u8) -> i32 {
    runtime::result(runtime::set_rg_capture_mode(mode))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_rg_snapshot() -> i32 {
    let bytes = runtime::rg_snapshot();
    runtime::output(bytes);
    0
}

/// A slider only writes a project transaction on release. While dragging,
/// update the live scene in place and leave asset preview worlds alone.
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_set_post_process(commit: bool) -> i32 {
    runtime::result(EDITOR.with(|e| {
        let mut editor = e.borrow_mut();
        let value: PostProcessSettings = serde_json::from_slice(&runtime::input())
            .map_err(|err| Error(format!("invalid post_process JSON: {err}")))?;
        if commit {
            editor.set_post_process(value)?;
        } else {
            value.validate()?;
        }
        runtime::set_post_process(WORLD_MAIN, value, editor.post_process_bypass)
    }))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_set_post_process_bypass(bypass: bool) -> i32 {
    runtime::result(EDITOR.with(|e| {
        let mut editor = e.borrow_mut();
        runtime::set_post_process(WORLD_MAIN, editor.project.settings.post_process, bypass)?;
        editor.post_process_bypass = bypass;
        Ok(())
    }))
}

fn execute<T>(f: impl FnOnce(&mut Editor) -> Result<T>) -> i32 {
    let result = EDITOR
        .with(|e| f(&mut e.borrow_mut()))
        .and_then(|_| sync_main_preview());
    runtime::result(result)
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_load_shaders() -> i32 {
    let bytes = runtime::input();
    runtime::result(runtime::load_web_shaders(&bytes))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_new() -> i32 {
    let name = String::from_utf8_lossy(&runtime::input()).to_string();
    let project = DirectoryProject::new(if name.is_empty() { "MyGame" } else { &name });
    runtime::result(PendingProject::prepare(Editor::new(project)).and_then(PendingProject::finish))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_open_zip() -> i32 {
    runtime::result(
        DirectoryProject::from_zip_bytes(&runtime::input())
            .and_then(PendingProject::open)
            .and_then(PendingProject::finish),
    )
}

/// Keep the active document and GPU cache intact until the new scene is ready.
/// Only the source files need to stay in Wasm memory after a direct upload.
struct PendingProject {
    editor: Editor,
    scene: SceneAsset,
    batch: Vec<(AssetUid, Arc<CookedAsset>)>,
    keys: BTreeMap<AssetUid, String>,
    textures: Vec<AssetUid>,
    upload: runtime::PreviewUpload,
}

impl PendingProject {
    fn open(project: DirectoryProject) -> Result<Self> {
        let mut editor = Editor::new(project);
        editor.acknowledge_save();
        Self::prepare(editor)
    }

    fn prepare(mut editor: Editor) -> Result<Self> {
        let scene = editor.project.active_scene_toml()?.to_cooked()?;
        let roots = CookedAsset::Scene(scene.clone()).dependencies();
        let mut keys = BTreeMap::new();
        let mut textures = Vec::new();
        let cooked = asset_ops::cook_preview_delta(
            &mut editor.project,
            &roots,
            CookPlatform::Web,
            &mut keys,
            runtime::gpu_ready().then_some(&mut textures),
        )?;
        let batch = cooked.into_iter().map(|(k, v)| (k, Arc::new(v))).collect();
        Ok(Self {
            editor,
            scene,
            batch,
            keys,
            textures,
            upload: Default::default(),
        })
    }

    fn upload_next(&mut self) -> Result<()> {
        if let Some(&uid) = self.textures.last() {
            let p = &mut self.editor.project;
            let cooker = LazyCooker::new(&mut p.files, &p.registry);
            let tex = cooker.preview_texture(uid, CookPlatform::Web)?;
            self.upload.texture(uid, &tex)?;
            self.textures.pop();
        }
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        while !self.textures.is_empty() {
            self.upload_next()?;
        }
        self.upload.activate(WORLD_MAIN, &self.scene, &self.batch)?;
        runtime::with(|s| {
            for pipeline in s.app.pipelines.values_mut() {
                pipeline.shadow_map_size = self.editor.project.settings.shadow_map_size;
            }
        });
        sync_post_process(&self.editor)?;
        FREE_VIEW.set(None);
        projection::clear();
        projection::restore(self.editor.project.active_scene)?;
        EDITOR.with(|e| *e.borrow_mut() = self.editor);
        LOADED_ASSET_KEYS.with(|k| *k.borrow_mut() = self.keys);
        Ok(())
    }
}

thread_local! {
    static STAGING: RefCell<BTreeMap<String, Vec<u8>>> = const { RefCell::new(BTreeMap::new()) };
    static PENDING: RefCell<Option<PendingProject>> = const { RefCell::new(None) };
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_begin_open() {
    STAGING.with(|s| s.borrow_mut().clear());
    PENDING.with(|p| p.borrow_mut().take());
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_stage_file(path: String) {
    let bytes = runtime::with(|s| std::mem::take(&mut s.input));
    STAGING.with(|s| {
        s.borrow_mut().insert(path, bytes);
    });
}

fn staged_project() -> Result<PendingProject> {
    let files = STAGING.with(|s| std::mem::take(&mut *s.borrow_mut()));
    DirectoryProject::from_files(files).and_then(PendingProject::open)
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_prepare_open() -> i32 {
    runtime::result(
        staged_project().map(|project| PENDING.with(|p| *p.borrow_mut() = Some(project))),
    )
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_pending_textures() -> usize {
    PENDING.with(|p| p.borrow().as_ref().map_or(0, |s| s.textures.len()))
}

/// Only standalone images can be decoded independently. Embedded model
/// textures keep using the shared importer on the main thread.
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_texture_jobs() -> String {
    PENDING.with(|p| {
        let pending = p.borrow();
        let Some(project) = pending.as_ref() else {
            return "[]".into();
        };
        let dir = &project.editor.project;
        let jobs: Vec<_> = project
            .textures
            .iter()
            .filter_map(|&uid| {
                let rec = dir.registry.get(uid)?;
                let meta = rec.meta_file.as_ref()?;
                let settings = AssetMeta::parse(meta, dir.files.get(meta)?).ok()?.texture?;
                let bytes = dir.files.get(&rec.source_file)?.len();
                Some(serde_json::json!({
                    "uid": uid.to_string(), "path": rec.source_file,
                    "settings": settings, "size": bytes
                }))
            })
            .collect();
        serde_json::to_string(&jobs).unwrap_or_default()
    })
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_texture_source(id: &str) -> Option<Vec<u8>> {
    PENDING.with(|p| {
        let pending = p.borrow();
        let project = pending.as_ref()?;
        let uid = AssetUid::parse(id).ok()?;
        if !project.textures.contains(&uid) {
            return None;
        }
        let dir = &project.editor.project;
        dir.files.get(&dir.registry.get(uid)?.source_file).cloned()
    })
}

/// The worker runs the same decoder and linear-space mip filter as the
/// editor. It owns no GPU state, project directory or asset cache.
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_cook_web_texture(
    path: &str,
    settings: &str,
    bytes: &[u8],
) -> std::result::Result<Vec<u8>, wasm_bindgen::JsError> {
    let meta: TextureMeta = serde_json::from_str(settings)?;
    let tex = cook_texture_2d(path, bytes, &meta, CookPlatform::Web)?;
    Ok(tex.encode()?)
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_upload_texture(id: &str, bytes: &[u8]) -> i32 {
    runtime::result(PENDING.with(|p| {
        let mut pending = p.borrow_mut();
        let project = pending
            .as_mut()
            .ok_or_else(|| Error("missing preview project".into()))?;
        let uid = AssetUid::parse(id)?;
        let index = project
            .textures
            .iter()
            .position(|v| *v == uid)
            .ok_or_else(|| Error(format!("unexpected preview texture {uid}")))?;
        project.upload.texture(uid, &TextureAsset::decode(bytes)?)?;
        project.textures.swap_remove(index);
        Ok(())
    }))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_upload_next() -> i32 {
    runtime::result(PENDING.with(|p| {
        p.borrow_mut()
            .as_mut()
            .ok_or_else(|| Error("missing preview project".into()))?
            .upload_next()
    }))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_finish_open() -> i32 {
    let project = PENDING
        .with(|p| p.borrow_mut().take())
        .map_or_else(staged_project, Ok);
    runtime::result(project.and_then(PendingProject::finish))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_state() {
    runtime::output(EDITOR.with(|e| e.borrow().state_json().into_bytes()));
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_read_file(path: String) -> i32 {
    let res = EDITOR.with(|e| {
        e.borrow()
            .project
            .files
            .get(&path)
            .cloned()
            .ok_or_else(|| Error(format!("file not found: {path}")))
    });
    match res {
        Ok(b) => {
            runtime::output(b);
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_manifest_json() -> i32 {
    match EDITOR.with(|e| e.borrow().project.http_manifest_json()) {
        Ok(b) => {
            runtime::output(b);
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_zip_bytes() -> i32 {
    match EDITOR.with(|e| e.borrow().project.to_zip_bytes()) {
        Ok(b) => {
            runtime::output(b);
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_ack_save() {
    EDITOR.with(|e| e.borrow_mut().acknowledge_save());
}

fn apply_history(change: fn(&mut Editor)) -> i32 {
    let settings_changed = EDITOR.with(|e| {
        let mut editor = e.borrow_mut();
        let before = editor.project.settings.post_process;
        change(&mut editor);
        before != editor.project.settings.post_process
    });
    // Settings transactions never mutate scene files or the asset registry.
    runtime::result(if settings_changed {
        EDITOR.with(|e| sync_post_process(&e.borrow()))
    } else {
        sync_main_preview()
    })
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_undo() -> i32 {
    apply_history(Editor::undo)
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_redo() -> i32 {
    apply_history(Editor::redo)
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_add_entity(kind: String, parent_id: u32, asset_uid: String) -> i32 {
    let parent = (parent_id != 0).then_some(parent_id);
    let uid = if asset_uid.is_empty() {
        None
    } else {
        match AssetUid::parse(&asset_uid) {
            Ok(u) => Some(u),
            Err(e) => return runtime::result(Err(e)),
        }
    };
    execute(|e| e.add_entity(&kind, parent, uid).map(|_| ()))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_delete_entity(id: u32) -> i32 {
    execute(|e| e.remove_entity(id))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_duplicate_entity(id: u32) -> i32 {
    let mut created_id = 0_u32;
    let code = execute(|e| {
        created_id = e.duplicate_entity(id)?;
        Ok(())
    });
    if code == 0 {
        runtime::output(created_id.to_string().into_bytes());
    }
    code
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_reparent_entity(id: u32, parent_id: u32) -> i32 {
    execute(|e| e.reparent_entity(id, (parent_id != 0).then_some(parent_id)))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_rename_entity(id: u32, name: String) -> i32 {
    execute(|e| e.rename_entity(id, name))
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
    let transform = Transform {
        translation: [x, y, z],
        rotation: [rx, ry, rz],
        scale: [sx, sy, sz],
    };
    if runtime::with(|s| {
        s.app.worlds.get(&WORLD_MAIN).is_some_and(|world| {
            world.source_id_to_entity.get(&id).is_some_and(|&entity| {
                world
                    .ecs
                    .get::<falx_runtime::scene::Camera>(entity)
                    .is_some()
            })
        })
    }) {
        // A camera has its own authored pose in addition to the entity TRS.
        return execute(|e| e.set_transform(id, transform));
    }
    runtime::result(EDITOR.with(|e| {
        e.borrow_mut().set_transform(id, transform)?;
        runtime::update_transform(WORLD_MAIN, id, transform)
    }))
}

/// Preview and cancellation deliberately do not touch the project or undo stack.
#[wasm_bindgen::prelude::wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn editor_preview_transform(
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
    runtime::result(runtime::update_transform(
        WORLD_MAIN,
        id,
        Transform {
            translation: [x, y, z],
            rotation: [rx, ry, rz],
            scale: [sx, sy, sz],
        },
    ))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_set_entity_camera(id: u32) -> i32 {
    match serde_json::from_slice(&runtime::input()) {
        Ok(camera) => execute(|e| e.set_entity_camera(id, camera)),
        Err(e) => runtime::result(Err(Error(format!("invalid camera JSON: {e}")))),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_set_visibility(id: u32, visible: bool) -> i32 {
    execute(|e| e.set_visibility(id, visible))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_set_entity_material(id: u32, slot: u32, mat_uid: String) -> i32 {
    let uid = if mat_uid.is_empty() {
        None
    } else {
        match AssetUid::parse(&mat_uid) {
            Ok(u) => Some(u),
            Err(e) => return runtime::result(Err(e)),
        }
    };
    execute(|e| e.set_entity_material(id, slot as usize, uid))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_set_entity_shadows(id: u32, cast: bool, receive: bool) -> i32 {
    execute(|e| e.set_entity_shadows(id, cast, receive))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_set_reflection_plane(id: u32) -> i32 {
    match serde_json::from_slice::<Option<[f32; 4]>>(&runtime::input()) {
        Ok(plane) => execute(|e| e.set_reflection_plane(id, plane)),
        Err(e) => runtime::result(Err(Error(format!("invalid plane JSON: {e}")))),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_set_entity_light(id: u32) -> i32 {
    let bytes = runtime::input();
    let res = serde_json::from_slice::<LightToml>(&bytes)
        .map_err(|e| Error(format!("invalid light JSON: {e}")));
    match res {
        Ok(light) => execute(|e| e.set_entity_light(id, light)),
        Err(e) => runtime::result(Err(e)),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_set_entity_environment(id: u32) -> i32 {
    let bytes = runtime::input();
    let res = serde_json::from_slice::<EnvironmentToml>(&bytes)
        .map_err(|e| Error(format!("invalid environment JSON: {e}")));
    match res {
        Ok(env) => execute(|e| e.set_entity_environment(id, env)),
        Err(e) => runtime::result(Err(e)),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_set_entity_animator(id: u32) -> i32 {
    let bytes = runtime::input();
    if bytes.is_empty() {
        return execute(|e| e.set_entity_animator(id, None));
    }
    let res = serde_json::from_slice::<AnimatorToml>(&bytes)
        .map_err(|e| Error(format!("invalid animator JSON: {e}")));
    match res {
        Ok(anim) => execute(|e| e.set_entity_animator(id, Some(anim))),
        Err(e) => runtime::result(Err(e)),
    }
}

/// Apply a camera bookmark or a frame of a camera take without modifying the
/// source scene or growing the undo stack. Lens overrides live only in this
/// preview. An explicit edit in the post-process panel still wins.
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_preview_camera(cut: bool) -> i32 {
    #[derive(serde::Deserialize)]
    struct View {
        #[serde(flatten)]
        pose: falx_build::project::CameraToml,
        lens: Option<f32>,
        focus: Option<f32>,
        f: Option<f32>,
    }

    runtime::result(EDITOR.with(|e| {
        let editor = e.borrow();
        let view: View = serde_json::from_slice(&runtime::input())
            .map_err(|err| Error(format!("invalid preview camera: {err}")))?;
        let mut post = editor.project.settings.post_process;
        if let (Some(lens), Some(focus), Some(f)) = (view.lens, view.focus, view.f) {
            post.dof = true;
            post.focal_length = lens;
            post.focus_distance = focus;
            post.aperture = f;
        }
        post.validate()?;
        let p = view.pose;
        let camera = CameraPose {
            eye: p.eye,
            look_at: p.look_at,
            fov_y: p.fov_y,
            near: p.near,
            far: p.far,
        };
        runtime::with(|s| {
            if s.app.active_world != Some(WORLD_MAIN) {
                return Err(Error("preview camera requires the scene tab".into()));
            }
            s.app.set_orthographic_height(None)?;
            s.app.set_camera(camera)?;
            FREE_VIEW.set(None);
            projection::clear();
            s.app
                .set_post_process(WORLD_MAIN, post, editor.post_process_bypass)?;
            if cut {
                s.app.camera_cut();
            }
            Ok(())
        })
    }))
}

/// Explicit authoring API. Navigation never calls this.
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_commit_camera() -> i32 {
    match runtime::with(|s| s.app.camera_pose()) {
        Some(pose) => runtime::result(EDITOR.with(|e| e.borrow_mut().set_main_camera(pose))),
        None => runtime::result(Err(Error("camera missing".into()))),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_navigate(x: f32, y: f32, z: f32, tx: f32, ty: f32, tz: f32, cut: bool) -> i32 {
    runtime::result(runtime::with(|s| {
        if s.app.active_world != Some(WORLD_MAIN) {
            return Err(Error("navigation requires the scene tab".into()));
        }
        let mut pose = s
            .app
            .camera_pose()
            .ok_or_else(|| Error("camera missing".into()))?;
        pose.eye = [x, y, z];
        pose.look_at = [tx, ty, tz];
        s.app.set_camera(pose)?;
        if cut {
            s.app.camera_cut();
        }
        let uid = EDITOR.with(|e| e.borrow().project.active_scene);
        if !projection::remember_pan(pose) {
            FREE_VIEW.set(Some((uid, pose)));
        }
        Ok(())
    }))
}

/// Use the same animated world matrix and resident mesh bounds as rendering.
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_focus_entity(id: u32, aspect: f32) -> i32 {
    let bounds = runtime::with(|s| {
        let world = s.app.worlds.get(&WORLD_MAIN)?;
        let entity = *world.source_id_to_entity.get(&id)?;
        let model = world.ecs.get::<WorldTransform>(entity)?.model;
        let mesh = world
            .ecs
            .get::<MeshRenderer>(entity)
            .and_then(|r| s.app.assets.get_mesh(r.mesh));
        let (center, radius) = if let Some((_, mesh)) = mesh {
            let min = Vec3::from_array(mesh.aabb_min);
            let max = Vec3::from_array(mesh.aabb_max);
            let half = (max - min) * 0.5;
            let extent = model.x_axis.truncate().abs() * half.x
                + model.y_axis.truncate().abs() * half.y
                + model.z_axis.truncate().abs() * half.z;
            (model.transform_point3((min + max) * 0.5), extent.length())
        } else {
            (model.w_axis.truncate(), 0.75)
        };
        let pose = s.app.camera_pose()?;
        let back = (Vec3::from_array(pose.eye) - Vec3::from_array(pose.look_at)).normalize();
        let half_angle = ((pose.fov_y * 0.5).tan() * aspect.min(1.0)).atan();
        let distance = (1.15 * radius / half_angle.sin()).max(radius + pose.near * 2.);
        Some((center + back * distance, center, radius))
    });
    let Some((eye, target, radius)) = bounds else {
        return runtime::result(Err(Error("focus target missing".into())));
    };
    if projection::is_ortho() {
        return projection::focus(target, radius, aspect);
    }
    editor_navigate(eye.x, eye.y, eye.z, target.x, target.y, target.z, true)
}

fn with_viewport<T: Default>(
    aspect: f32,
    query: impl FnOnce(crate::viewport::Viewport<'_>) -> T,
) -> T {
    if !aspect.is_finite() || aspect <= 0.0 {
        return T::default();
    }
    runtime::with(|s| {
        if s.app.active_world != Some(WORLD_MAIN) {
            return None;
        }
        let pose = s.app.camera_pose()?;
        Some(query(crate::viewport::Viewport {
            world: s.app.worlds.get(&WORLD_MAIN)?,
            assets: &s.app.assets,
            vp: projection::view_projection(pose, aspect),
            eye: pose.eye,
        }))
    })
    .unwrap_or_default()
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_pick(x: f32, y: f32, aspect: f32) -> u32 {
    with_viewport(aspect, |view| view.pick(x, y))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_geometry(id: u32, aspect: f32) -> Vec<f32> {
    with_viewport(aspect, |view| view.geometry(id))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_outline(id: u32, aspect: f32, width: u32, height: u32) -> Vec<f32> {
    with_viewport(aspect, |view| view.outline(id, width, height))
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_switch_scene(scene_uid: String) -> i32 {
    match AssetUid::parse(&scene_uid) {
        Ok(uid) => execute(|e| e.switch_scene(uid)),
        Err(e) => runtime::result(Err(e)),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_import_asset(folder: String, filename: String) -> i32 {
    let bytes = runtime::input();
    let res = EDITOR.with(|e| e.borrow_mut().import_asset(&folder, &filename, bytes));
    match res {
        Ok(uid) => {
            runtime::output(uid.to_canonical().into_bytes());
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_create_material(folder: String, name: String) -> i32 {
    let res = EDITOR.with(|e| e.borrow_mut().create_material(&folder, &name));
    match res {
        Ok(uid) => {
            runtime::output(uid.to_canonical().into_bytes());
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_create_scene(folder: String, name: String) -> i32 {
    let res = EDITOR.with(|e| e.borrow_mut().create_scene(&folder, &name));
    match res {
        Ok(uid) => {
            runtime::output(uid.to_canonical().into_bytes());
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_move_asset(uid_str: String, new_rel_path: String) -> i32 {
    let res = AssetUid::parse(&uid_str)
        .and_then(|uid| EDITOR.with(|e| e.borrow_mut().move_asset(uid, &new_rel_path)));
    match res {
        Ok(pkg) => {
            runtime::output(pkg.into_bytes());
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_delete_asset(uid_str: String, force: bool) -> i32 {
    let res = AssetUid::parse(&uid_str)
        .and_then(|uid| EDITOR.with(|e| e.borrow_mut().delete_asset(uid, force)));
    match res {
        Ok(refs) => {
            runtime::output(serde_json::to_vec(&refs).unwrap_or_default());
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_get_material(uid_str: String) -> i32 {
    let res = AssetUid::parse(&uid_str)
        .and_then(|uid| EDITOR.with(|e| asset_ops::read_material_toml(&e.borrow().project, uid)));
    match res {
        Ok(mat) => {
            runtime::output(serde_json::to_vec(&mat).unwrap_or_default());
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

/// Updates a `.material.toml` AND hot-swaps the cooked `MaterialAsset` in place inside `AssetStore`
/// (zero entity dirties in World/RenderScene!).
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_update_material(uid_str: String) -> i32 {
    let bytes = runtime::input();
    let res = (|| -> Result<()> {
        let uid = AssetUid::parse(&uid_str)?;
        let updated: MaterialToml = serde_json::from_slice(&bytes)
            .map_err(|e| Error(format!("invalid material JSON: {e}")))?;
        let cooked = EDITOR.with(|e| {
            let mut ed = e.borrow_mut();
            let c = ed.update_material(uid, updated)?;
            record_loaded_asset(&ed.project, uid);
            Ok::<_, Error>(c)
        })?;
        runtime::hot_swap_asset(uid, &cooked);
        // Ensure only newly referenced or modified textures are cooked and uploaded to AssetStore.
        if let CookedAsset::Material(ref m) = cooked {
            let deps = m.dependencies();
            let missing = EDITOR.with(|e| {
                LOADED_ASSET_KEYS.with(|keys| {
                    asset_ops::cook_closure_delta(
                        &mut e.borrow_mut().project,
                        &deps,
                        CookPlatform::Web,
                        &mut keys.borrow_mut(),
                    )
                })
            })?;
            for (dep, c) in missing {
                runtime::hot_swap_asset(dep, &c);
            }
        }
        Ok(())
    })();
    runtime::result(res)
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_inspect_texture(uid_str: String, platform_str: String, mip_level: u32) -> i32 {
    let platform = parse_platform(&platform_str);
    let res = AssetUid::parse(&uid_str).and_then(|uid| {
        EDITOR.with(|e| {
            asset_ops::inspect_texture(
                &mut e.borrow_mut().project,
                uid,
                platform,
                mip_level as usize,
            )
        })
    });
    match res {
        Ok(insp) => {
            runtime::output(serde_json::to_vec(&insp).unwrap_or_default());
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

/// Updates a texture's `.meta` compression/sampler rules, triggers Lazy Re-cook, and hot-swaps the
/// GPU texture in place inside `AssetStore`.
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_update_texture_meta(uid_str: String, platform_str: String) -> i32 {
    let bytes = runtime::input();
    let platform = parse_platform(&platform_str);
    let res = (|| -> Result<()> {
        let uid = AssetUid::parse(&uid_str)?;
        let meta: TextureMeta = serde_json::from_slice(&bytes)
            .map_err(|e| Error(format!("invalid texture meta JSON: {e}")))?;
        let cooked = EDITOR.with(|e| {
            let mut ed = e.borrow_mut();
            let c = ed.update_texture_meta(uid, meta, platform)?;
            if platform == CookPlatform::Web {
                record_loaded_asset(&ed.project, uid);
            }
            Ok::<_, Error>(c)
        })?;
        if platform == CookPlatform::Web {
            runtime::hot_swap_asset(uid, &cooked);
        } else if LOADED_ASSET_KEYS.with(|keys| keys.borrow().contains_key(&uid)) {
            // A type or common setting edited in PC/Android preview can also
            // change the Web texture used by the live scene.
            sync_main_preview()?;
        }
        Ok(())
    })();
    runtime::result(res)
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_inspect_model(uid_str: String) -> i32 {
    let res = AssetUid::parse(&uid_str).and_then(|uid| {
        EDITOR
            .with(|e| asset_ops::inspect_model(&mut e.borrow_mut().project, uid, CookPlatform::Web))
    });
    match res {
        Ok(insp) => {
            runtime::output(serde_json::to_vec(&insp).unwrap_or_default());
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_override_model_slot(model_uid: String, slot_key: String, mat_uid: String) -> i32 {
    let res = (|| -> Result<()> {
        let muid = AssetUid::parse(&model_uid)?;
        let mat = if mat_uid.is_empty() {
            None
        } else {
            Some(AssetUid::parse(&mat_uid)?)
        };
        let cooked = EDITOR.with(|e| {
            let mut ed = e.borrow_mut();
            let c = ed.override_model_slot(muid, &slot_key, mat, CookPlatform::Web)?;
            record_loaded_asset(&ed.project, muid);
            Ok::<_, Error>(c)
        })?;
        runtime::hot_swap_asset(muid, &cooked);
        Ok(())
    })();
    runtime::result(res)
}

#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_extract_model_sub(model_uid: String, sub_name: String, folder: String) -> i32 {
    let res = AssetUid::parse(&model_uid).and_then(|muid| {
        EDITOR.with(|e| {
            e.borrow_mut()
                .extract_model_sub_asset(muid, &sub_name, &folder)
        })
    });
    match res {
        Ok(uid) => {
            runtime::output(uid.to_canonical().into_bytes());
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

/// Switches the shared WebGPU viewport to Main Scene (`kind = "scene"`), Model Preview (`"model"`),
/// or Material Preview (`"material"`).
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_activate_preview(
    kind: String,
    uid_str: String,
    shape: String,
    anim_uid_str: String,
) -> i32 {
    let res = (|| -> Result<()> {
        match kind.as_str() {
            "scene" => runtime::activate_world(WORLD_MAIN),
            "model" => {
                let uid = AssetUid::parse(&uid_str)?;
                let anim_uid = if anim_uid_str.is_empty() {
                    None
                } else {
                    Some(AssetUid::parse(&anim_uid_str)?)
                };
                let mut roots = vec![uid];
                if let Some(a) = anim_uid {
                    roots.push(a);
                }
                let batch = EDITOR.with(|e| -> Result<Vec<(AssetUid, Arc<CookedAsset>)>> {
                    let map = LOADED_ASSET_KEYS.with(|keys| {
                        asset_ops::cook_closure_delta(
                            &mut e.borrow_mut().project,
                            &roots,
                            CookPlatform::Web,
                            &mut keys.borrow_mut(),
                        )
                    })?;
                    Ok(map.into_iter().map(|(u, a)| (u, Arc::new(a))).collect())
                })?;
                let preview = build_asset_preview_scene(uid, None, anim_uid);
                runtime::preview_scene(WORLD_MODEL_PREVIEW, &preview, &batch, None)
            }
            "material" => {
                let mat_uid = AssetUid::parse(&uid_str)?;
                let mesh_uid = if shape == "cube" {
                    builtin_uids::cube_mesh()
                } else {
                    builtin_uids::sphere_mesh()
                };
                let batch = EDITOR.with(|e| -> Result<Vec<(AssetUid, Arc<CookedAsset>)>> {
                    let map = LOADED_ASSET_KEYS.with(|keys| {
                        asset_ops::cook_closure_delta(
                            &mut e.borrow_mut().project,
                            &[mat_uid],
                            CookPlatform::Web,
                            &mut keys.borrow_mut(),
                        )
                    })?;
                    Ok(map.into_iter().map(|(u, a)| (u, Arc::new(a))).collect())
                })?;
                let preview = build_asset_preview_scene(mesh_uid, Some(mat_uid), None);
                runtime::preview_scene(WORLD_MATERIAL_PREVIEW, &preview, &batch, None)
            }
            other => Err(Error(format!("unknown preview tab kind {other}"))),
        }
    })();
    runtime::result(res)
}

fn build_asset_preview_scene(
    mesh: AssetUid,
    material_override: Option<AssetUid>,
    anim: Option<AssetUid>,
) -> SceneAsset {
    SceneAsset {
        post_process: Default::default(),
        name: "AssetPreview".into(),
        entities: vec![
            SceneEntityData {
                id: 1,
                parent: None,
                name: "KeyLight".into(),
                transform: Transform {
                    translation: [0.0, 4.0, 0.0],
                    rotation: [-0.7, 0.6, 0.0],
                    scale: [1.0; 3],
                },
                visible: true,
                mesh_renderer: None,
                light: Some(LightData {
                    kind: LightKind::Directional,
                    color: [1.0, 0.97, 0.92],
                    intensity: 3.4,
                    range: 20.0,
                    inner_cone: 0.4,
                    outer_cone: 0.6,
                    cast_shadow: false,
                    shadow_bias: 0.002,
                    source_radius: 0.,
                    rect_size: [1., 1.],
                    baked_diffuse: 0.,
                    flicker: 0.,
                }),
                camera: None,
                environment: None,
                animator: None,
            },
            SceneEntityData {
                id: 2,
                parent: None,
                name: "FillLight".into(),
                transform: Transform {
                    translation: [-3.0, 1.5, -2.0],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                },
                visible: true,
                mesh_renderer: None,
                light: Some(LightData {
                    kind: LightKind::Point,
                    color: [0.6, 0.78, 1.0],
                    intensity: 6.0,
                    range: 15.0,
                    inner_cone: 0.4,
                    outer_cone: 0.6,
                    cast_shadow: false,
                    shadow_bias: 0.002,
                    source_radius: 0.,
                    rect_size: [1., 1.],
                    baked_diffuse: 0.,
                    flicker: 0.,
                }),
                camera: None,
                environment: None,
                animator: None,
            },
            SceneEntityData {
                id: 3,
                parent: None,
                name: "PreviewEnv".into(),
                transform: Transform::default(),
                visible: true,
                mesh_renderer: None,
                light: None,
                camera: None,
                environment: Some(EnvironmentData::default()),
                animator: None,
            },
            SceneEntityData {
                id: 4,
                parent: None,
                name: "PreviewCamera".into(),
                transform: Transform::default(),
                visible: true,
                mesh_renderer: None,
                light: None,
                camera: Some(CameraData {
                    pose: CameraPose {
                        eye: [0.0, 0.8, 2.6],
                        look_at: [0.0, 0.0, 0.0],
                        fov_y: std::f32::consts::FRAC_PI_4,
                        near: 0.05,
                        far: 100.0,
                    },
                    is_main: true,
                    exposure: 1.0,
                }),
                environment: None,
                animator: None,
            },
            SceneEntityData {
                id: 5,
                parent: None,
                name: "PreviewSubject".into(),
                transform: Transform::default(),
                visible: true,
                mesh_renderer: Some(MeshRendererData {
                    mesh,
                    materials: material_override.map(|m| vec![Some(m)]).unwrap_or_default(),
                    cast_shadow: false,
                    receive_shadow: false,
                    lightmap: None,
                    reflection_plane: None,
                }),
                light: None,
                camera: None,
                environment: None,
                animator: anim.map(|clip| AnimatorData {
                    clip,
                    speed: 1.0,
                    playing: true,
                    looping: true,
                }),
            },
        ],
    }
}

fn parse_platform(s: &str) -> CookPlatform {
    match s {
        "pc" => CookPlatform::Pc,
        "android" => CookPlatform::Android,
        _ => CookPlatform::Web,
    }
}
