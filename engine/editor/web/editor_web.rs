use crate::{Editor, asset_ops, project::DirectoryProject};
use falx_build::{
    material_v2::MaterialTomlV2,
    meta::{AssetMeta, CookPlatform, MetaKind, TextureMeta},
    project::{AnimatorToml, EnvironmentToml, LightToml},
    registry::AssetRegistry,
};
use falx_runtime::{
    application::browser as runtime,
    fileloader::{
        cooked::{
            AnimatorData, CameraData, CookedAsset, EnvironmentData, LightData, LightKind,
            MeshRendererData, RenderBundle, SceneAsset, TextureAsset,
        },
        uid::{AssetUid, ResourceKind, builtin_uids},
    },
    foundation::{CameraPose, Error, Result, Transform, WorldId, ensure, math::Vec3},
    gameplay::{PlayConfig, PlayStatus, WORLD_PLAY},
    input::InputState,
    render::{LightingPath, PostProcessSettings},
    scene::{MeshRenderer, WorldTransform},
};
use serde::Deserialize;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

pub mod animation_preview;
#[path = "projection.rs"]
pub mod projection;

#[cfg(target_arch = "wasm32")]
const EDITOR_PLATFORM: CookPlatform = CookPlatform::Web;
#[cfg(not(target_arch = "wasm32"))]
const EDITOR_PLATFORM: CookPlatform = CookPlatform::Pc;
#[cfg(target_arch = "wasm32")]
type TextureError = wasm_bindgen::JsError;
#[cfg(not(target_arch = "wasm32"))]
type TextureError = Box<dyn std::error::Error>;

const WORLD_UI_PREVIEW: WorldId = WorldId(5);
const WORLD_MAIN: WorldId = WorldId(1);
const WORLD_MODEL_PREVIEW: WorldId = WorldId(2);
const WORLD_MATERIAL_PREVIEW: WorldId = WorldId(3);
const PREVIEW_SUBJECT: u32 = 5;

thread_local! {
    // Only the editor's free view survives a rebuild of the same scene.
    // Never put navigation in the project, asset registry or undo history.
    static FREE_VIEW: Cell<Option<(AssetUid, CameraPose)>> = const { Cell::new(None) };
    static EDITOR: RefCell<Editor> = RefCell::new(Editor::new(DirectoryProject::new("Untitled")));
    static LOADED_ASSET_KEYS: RefCell<BTreeMap<AssetUid, String>> = const { RefCell::new(BTreeMap::new()) };
    static PENDING_REMOTE_DEPS: RefCell<Vec<AssetUid>> = const { RefCell::new(Vec::new()) };
    // Only maps visited in this Play session have resolved behavior and UI dependencies.
    static PLAY_ROOTS: RefCell<BTreeMap<AssetUid, Vec<AssetUid>>> = const { RefCell::new(BTreeMap::new()) };
    // Bounded working buffer for active Texture Editor mip/channel inspection (all platforms,
    // including Web after scene CPU texture pixels have been released post-WebGPU upload).
    static TEXTURE_VARIANTS: RefCell<VecDeque<(AssetUid, CookPlatform, Arc<TextureAsset>)>> =
        const { RefCell::new(VecDeque::new()) };
}

fn enqueue_pending_remote(uids: &[AssetUid]) {
    if uids.is_empty() {
        return;
    }
    PENDING_REMOTE_DEPS.with(|p| {
        let mut pending = p.borrow_mut();
        for &uid in uids {
            if !pending.contains(&uid) {
                pending.push(uid);
            }
        }
    });
}

fn take_pending_remote_json() -> Vec<u8> {
    let list: Vec<String> = PENDING_REMOTE_DEPS.with(|p| {
        std::mem::take(&mut *p.borrow_mut())
            .into_iter()
            .map(|u| u.to_canonical())
            .collect()
    });
    serde_json::to_vec(&list).unwrap_or_else(|_| b"[]".to_vec())
}

pub(crate) fn resource_kind(uid: AssetUid) -> Option<falx_runtime::fileloader::uid::ResourceKind> {
    EDITOR.with(|e| e.borrow().project.registry.get(uid).map(|r| r.kind))
}

fn record_loaded_asset(project: &DirectoryProject, uid: AssetUid) {
    if let Some(key) = asset_ops::asset_residency_key(project, uid) {
        LOADED_ASSET_KEYS.with(|k| {
            k.borrow_mut().insert(uid, key);
        });
    }
}

fn sync_main_preview() -> Result<()> {
    let (scene, cooked_map, pending_remote) = EDITOR.with(|e| {
        LOADED_ASSET_KEYS.with(|keys| {
            asset_ops::cook_active_scene_streaming(
                &mut e.borrow_mut().project,
                EDITOR_PLATFORM,
                &mut keys.borrow_mut(),
            )
        })
    })?;
    enqueue_pending_remote(&pending_remote);
    let batch: Vec<(AssetUid, Arc<CookedAsset>)> = cooked_map
        .into_iter()
        .map(|(u, a)| (u, Arc::new(a)))
        .collect();
    let mounted_partition = EDITOR.with(|e| {
        let ed = e.borrow();
        runtime::with(|s| {
            s.app.assets.load_cooked_batch(&batch);
            ed.mount_edit_streaming_world(&mut s.app, WORLD_MAIN, s.width, s.height)
        })
    })?;
    if !mounted_partition {
        runtime::preview_scene(WORLD_MAIN, &scene, &batch)?;
    }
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
        sync_render_settings(&editor)
    })
}

fn sync_render_settings(editor: &Editor) -> Result<()> {
    runtime::set_lighting_path(editor.project.settings.lighting_path);
    runtime::set_post_process(
        WORLD_MAIN,
        editor.project.settings.post_process,
        editor.post_process_bypass,
    )
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_streaming_snapshot() -> i32 {
    let snap = EDITOR.with(|e| {
        let ed = e.borrow();
        runtime::with(|s| ed.streaming_snapshot(&s.app, WORLD_MAIN))
    });
    match serde_json::to_vec(&snap) {
        Ok(bytes) => {
            runtime::output(bytes);
            0
        }
        Err(err) => runtime::result(Err(Error(err.to_string()))),
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_streaming_set_mode(camera_enabled: bool, load_all: bool, radius_scale: f32) -> i32 {
    EDITOR.with(|e| {
        let ed = e.borrow();
        runtime::with(|s| {
            ed.streaming_set_mode(
                &mut s.app,
                WORLD_MAIN,
                camera_enabled,
                load_all,
                radius_scale,
            );
        });
    });
    0
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_streaming_pin_section(section_id: u32, pin: bool) -> i32 {
    EDITOR.with(|e| {
        let ed = e.borrow();
        runtime::with(|s| {
            ed.streaming_pin_section(&mut s.app, WORLD_MAIN, section_id, pin);
        });
    });
    0
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_streaming_unload_section(section_id: u32) -> i32 {
    EDITOR.with(|e| {
        let ed = e.borrow();
        runtime::with(|s| {
            ed.streaming_unload_section(&mut s.app, WORLD_MAIN, section_id);
        });
    });
    0
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_streaming_pin_sub_level(uid_str: String, pin: bool) -> i32 {
    let res = (|| -> Result<()> {
        let uid = AssetUid::parse(&uid_str)?;
        EDITOR.with(|e| {
            let ed = e.borrow();
            runtime::with(|s| {
                ed.streaming_pin_sub_level(&mut s.app, WORLD_MAIN, uid, pin);
            });
        });
        Ok(())
    })();
    runtime::result(res)
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_streaming_set_data_layer(name: String, active: bool) -> i32 {
    EDITOR.with(|e| {
        let ed = e.borrow();
        runtime::with(|s| {
            ed.streaming_set_data_layer(&mut s.app, WORLD_MAIN, &name, active);
        });
    });
    0
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_streaming_evict_unused() -> i32 {
    let (count, gpu_evictions) = runtime::with(|s| {
        let count = s.app.reclaim_unused_now().len();
        (count, s.app.drain_gpu_evictions())
    });
    for (uid, kind) in gpu_evictions {
        runtime::evict_gpu_asset(uid, kind);
    }
    runtime::output(count.to_string().into_bytes());
    0
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_post_warning() -> Option<String> {
    runtime::post_warning().map(str::to_owned)
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_rg_set_capture(mode: u8) -> i32 {
    runtime::result(runtime::set_rg_capture_mode(mode))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_rg_snapshot() -> i32 {
    let bytes = runtime::rg_snapshot();
    runtime::output(bytes);
    0
}

#[cfg(feature = "profiler")]
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_ecs_monitor(enabled: bool) -> i32 {
    runtime::result(runtime::with(|state| {
        state.output.clear();
        if let Some(snapshot) = state.app.ecs_monitor(enabled) {
            serde_json::to_writer(&mut state.output, &snapshot)
                .map_err(|err| Error(format!("ECS snapshot: {err}")))?;
        }
        Ok(())
    }))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_set_lighting_path() -> i32 {
    runtime::result(EDITOR.with(|e| {
        let mut editor = e.borrow_mut();
        let value: LightingPath = serde_json::from_slice(&runtime::input())
            .map_err(|err| Error(format!("invalid lighting_path JSON: {err}")))?;
        editor.set_lighting_path(value)?;
        runtime::set_lighting_path(value);
        Ok(())
    }))
}

/// A slider only writes a project transaction on release. While dragging,
/// update the live scene in place and leave asset preview worlds alone.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
#[cfg(target_arch = "wasm32")]
pub fn editor_load_shaders() -> i32 {
    let bytes = runtime::take_input();
    runtime::result(runtime::load_web_shaders(&bytes))
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_get_shader_hashes() -> i32 {
    runtime::result(runtime::web_shader_hashes().map(runtime::output))
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn editor_load_shader_set() -> i32 {
    runtime::result(runtime::load_web_shader_set(&runtime::take_input()))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
#[cfg(target_arch = "wasm32")]
pub fn editor_patch_shaders() -> i32 {
    let bytes = runtime::take_input();
    runtime::result(runtime::patch_web_shaders(&bytes))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_get_shader_schemas() -> i32 {
    runtime::output(runtime::shader_schemas_json());
    0
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_set_debug_view_mode(mode_name: String) -> i32 {
    runtime::result(
        falx_runtime::render::DebugViewMode::parse(&mode_name).map(runtime::set_debug_view_mode),
    )
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_get_debug_view_mode() -> String {
    serde_json::to_string(&runtime::debug_view_mode())
        .unwrap_or_else(|_| "\"lit\"".into())
        .trim_matches('"')
        .to_owned()
}

#[derive(Deserialize)]
struct BootstrapPayload {
    registry: AssetRegistry,
    files: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct BackendSyncPayload {
    registry: AssetRegistry,
    #[serde(default)]
    files: Option<BTreeMap<String, String>>,
    #[serde(default)]
    updated_files: Option<BTreeMap<String, String>>,
    #[serde(default)]
    acknowledge_save: bool,
    #[serde(default)]
    committed_hashes: Option<BTreeMap<String, String>>,
    #[serde(default)]
    committed_deletes: Vec<String>,
    #[serde(default)]
    acknowledge_files: Vec<String>,
    #[serde(default)]
    invalidated_uids: Vec<String>,
}

/// Opens a backend-hosted project from lightweight bootstrap JSON (`registry` + text authoring
/// files, zero raw binary assets), activates `WORLD_MAIN` on frame 1 immediately, and returns the
/// initial list of external cooked asset UIDs to stream from `/.falx/cache/web/<uid>.fcook`.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_open_bootstrap() -> i32 {
    let res = (|| -> Result<Vec<u8>> {
        let payload: BootstrapPayload = serde_json::from_slice(&runtime::take_input())
            .map_err(|e| Error(format!("invalid bootstrap payload: {e}")))?;
        let files: BTreeMap<String, Vec<u8>> = payload
            .files
            .into_iter()
            .map(|(k, v)| (k, v.into_bytes()))
            .collect();
        let project = DirectoryProject::from_bootstrap(payload.registry, files)?;
        let mut editor = Editor::new(project);
        editor.acknowledge_save();

        let mut loaded_keys = BTreeMap::new();
        let (scene, cooked_map, pending_remote) = asset_ops::cook_active_scene_streaming(
            &mut editor.project,
            EDITOR_PLATFORM,
            &mut loaded_keys,
        )?;
        let batch: Vec<(AssetUid, Arc<CookedAsset>)> = cooked_map
            .into_iter()
            .map(|(u, a)| (u, Arc::new(a)))
            .collect();

        runtime::reset_and_preview_scene(WORLD_MAIN, &scene, &batch)?;
        let _ = runtime::with(|s| {
            editor.mount_edit_streaming_world(&mut s.app, WORLD_MAIN, s.width, s.height)
        })?;
        #[cfg(feature = "profiler")]
        {
            #[cfg(target_arch = "wasm32")]
            falx_runtime::profiler::configure_target(
                falx_runtime::profiler::PlatformKind::WebEditor,
                "Falx Editor",
                "",
            );
            runtime::profiler_reset_hud();
        }
        runtime::with(|s| {
            for pipeline in s.app.pipelines.values_mut() {
                pipeline.shadow_map_size = editor.project.settings.shadow_map_size;
            }
        });
        sync_render_settings(&editor)?;
        FREE_VIEW.set(None);
        projection::clear();
        projection::restore(editor.project.active_scene)?;

        EDITOR.with(|e| *e.borrow_mut() = editor);
        LOADED_ASSET_KEYS.with(|k| *k.borrow_mut() = loaded_keys);
        TEXTURE_VARIANTS.with(|v| v.borrow_mut().clear());
        PENDING_REMOTE_DEPS.with(|p| p.borrow_mut().clear());
        enqueue_pending_remote(&pending_remote);
        Ok(take_pending_remote_json())
    })();
    match res {
        Ok(out) => {
            runtime::output(out);
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

/// Synchronizes registry and optional lightweight text files from backend responses (after
/// `rescan`, `import`, `move`, `delete`, `extract`, or `.meta` writes) and outputs any pending
/// cooked UIDs that should be fetched/re-fetched.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_sync_backend() -> i32 {
    let res = (|| -> Result<Vec<u8>> {
        let payload: BackendSyncPayload = serde_json::from_slice(&runtime::take_input())
            .map_err(|e| Error(format!("invalid backend sync payload: {e}")))?;
        let full_files = payload.files.map(|m| {
            m.into_iter()
                .map(|(k, v)| (k, v.into_bytes()))
                .collect::<BTreeMap<_, _>>()
        });
        let invalidated: Vec<AssetUid> = payload
            .invalidated_uids
            .iter()
            .filter_map(|s| AssetUid::parse(s).ok())
            .collect();
        EDITOR.with(|e| -> Result<()> {
            let mut ed = e.borrow_mut();
            ed.sync_from_backend(payload.registry, full_files, payload.acknowledge_save)?;
            if let Some(versions) = payload.committed_hashes {
                ed.acknowledge_batch(versions, payload.committed_deletes);
            }
            if let Some(updated) = payload.updated_files {
                for (path, content) in updated {
                    ed.project.set_file(path, content.into_bytes());
                }
            }
            for path in &payload.acknowledge_files {
                ed.acknowledge_file(path);
            }
            Ok(())
        })?;
        TEXTURE_VARIANTS.with(|v| {
            EDITOR.with(|e| {
                let ed = e.borrow();
                v.borrow_mut().retain(|(uid, _, _)| {
                    !invalidated.contains(uid) && ed.project.registry.get(*uid).is_some()
                });
            });
        });
        if !invalidated.is_empty() {
            LOADED_ASSET_KEYS.with(|k| {
                let mut map = k.borrow_mut();
                for uid in &invalidated {
                    map.remove(uid);
                }
            });
        }
        // Syncing metadata rebuilds the scene, but the user is still on the asset tab or Play world.
        let preview = runtime::with(|s| s.app.active_world);
        sync_main_preview()?;
        if let Some(
            world @ (WORLD_MODEL_PREVIEW | WORLD_MATERIAL_PREVIEW | WORLD_UI_PREVIEW | WORLD_PLAY),
        ) = preview
        {
            let _ = runtime::activate_world(world);
        }
        Ok(take_pending_remote_json())
    })();
    match res {
        Ok(out) => {
            runtime::output(out);
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

/// Decodes a streamed `.fcook` payload from `runtime::input()` via `CookedAsset::decode_auto`,
/// hot-swaps it into `AssetStore` in place, cooks any newly discovered native TOML/builtin
/// dependencies locally, and outputs JSON `Vec<String>` of remaining remote UIDs to fetch.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_apply_cooked_asset(uid_str: String) -> i32 {
    let res = (|| -> Result<Vec<u8>> {
        let uid = AssetUid::parse(&uid_str)?;
        // Fast zero-copy path for worker-decompressed FLXTEX01 textures: validate borrowed mip
        // slices and upload directly to WebGPU without copying pixels into AssetStore.
        if runtime::try_upload_input_texture_zero_copy(uid)? {
            EDITOR.with(|e| {
                record_loaded_asset(&e.borrow().project, uid);
            });
            PENDING_REMOTE_DEPS.with(|p| p.borrow_mut().retain(|u| *u != uid));
            return Ok(b"[]".to_vec());
        }
        let bytes = runtime::take_input();
        let (cooked, raw_deps) = EDITOR.with(|e| {
            LOADED_ASSET_KEYS.with(|keys| {
                asset_ops::decode_cooked_asset_for_project(
                    &e.borrow().project,
                    uid,
                    &bytes,
                    &mut keys.borrow_mut(),
                )
            })
        })?;
        drop(bytes);
        let is_mesh = matches!(cooked, CookedAsset::Mesh(_));
        runtime::hot_swap_asset_owned(uid, cooked);
        if is_mesh {
            frame_preview_mesh(uid);
        }
        PENDING_REMOTE_DEPS.with(|p| p.borrow_mut().retain(|u| *u != uid));

        let (local_delta, remote_deps) = if raw_deps.is_empty() {
            (BTreeMap::new(), Vec::new())
        } else {
            EDITOR.with(|e| {
                LOADED_ASSET_KEYS.with(|keys| {
                    asset_ops::cook_new_deps_streaming(
                        &mut e.borrow_mut().project,
                        &raw_deps,
                        EDITOR_PLATFORM,
                        &mut keys.borrow_mut(),
                    )
                })
            })?
        };
        for (dep_uid, dep_asset) in local_delta {
            runtime::hot_swap_asset_owned(dep_uid, dep_asset);
        }
        let out: Vec<String> = remote_deps.iter().map(|u| u.to_canonical()).collect();
        Ok(serde_json::to_vec(&out).unwrap_or_else(|_| b"[]".to_vec()))
    })();
    match res {
        Ok(out) => {
            runtime::output(out);
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

/// Drains and outputs any external cooked asset UIDs queued by recent scene/material/preview edits.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_pending_scene_deps() -> i32 {
    runtime::output(take_pending_remote_json());
    0
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_state() {
    runtime::output(EDITOR.with(|e| e.borrow().state_json().into_bytes()));
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_read_file(path: String) -> i32 {
    let res = EDITOR.with(|e| {
        let mut editor = e.borrow_mut();
        if path.ends_with(".scene.toml") {
            editor.project.flush_scene()?;
        }
        editor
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

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_ack_save() {
    EDITOR.with(|e| e.borrow_mut().acknowledge_save());
}

fn apply_history(change: fn(&mut Editor) -> Result<()>) -> i32 {
    let settings_changed = EDITOR.with(|e| -> Result<bool> {
        let mut editor = e.borrow_mut();
        let before = (
            editor.project.settings.post_process,
            editor.project.settings.lighting_path,
        );
        change(&mut editor)?;
        Ok(before
            != (
                editor.project.settings.post_process,
                editor.project.settings.lighting_path,
            ))
    });
    let settings_changed = match settings_changed {
        Ok(v) => v,
        Err(err) => return runtime::result(Err(err)),
    };
    // Settings transactions never mutate scene files or the asset registry.
    runtime::result(if settings_changed {
        EDITOR.with(|e| sync_render_settings(&e.borrow()))
    } else {
        sync_main_preview()
    })
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_undo() -> i32 {
    apply_history(Editor::undo)
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_redo() -> i32 {
    apply_history(Editor::redo)
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_delete_entity(id: u32) -> i32 {
    execute(|e| e.remove_entity(id))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_reparent_entity(id: u32, parent_id: u32) -> i32 {
    execute(|e| e.reparent_entity(id, (parent_id != 0).then_some(parent_id)))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_rename_entity(id: u32, name: String) -> i32 {
    execute(|e| e.rename_entity(id, name))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_set_entity_camera(id: u32) -> i32 {
    match serde_json::from_slice(&runtime::input()) {
        Ok(camera) => execute(|e| e.set_entity_camera(id, camera)),
        Err(e) => runtime::result(Err(Error(format!("invalid camera JSON: {e}")))),
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_set_visibility(id: u32, visible: bool) -> i32 {
    execute(|e| e.set_visibility(id, visible))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_set_entity_shadows(id: u32, cast: bool, receive: bool) -> i32 {
    execute(|e| e.set_entity_shadows(id, cast, receive))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_set_reflection_plane(id: u32) -> i32 {
    match serde_json::from_slice::<Option<[f32; 4]>>(&runtime::input()) {
        Ok(plane) => execute(|e| e.set_reflection_plane(id, plane)),
        Err(e) => runtime::result(Err(Error(format!("invalid plane JSON: {e}")))),
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_set_entity_light(id: u32) -> i32 {
    let bytes = runtime::input();
    let res = serde_json::from_slice::<LightToml>(&bytes)
        .map_err(|e| Error(format!("invalid light JSON: {e}")));
    match res {
        Ok(light) => execute(|e| e.set_entity_light(id, light)),
        Err(e) => runtime::result(Err(e)),
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_set_entity_environment(id: u32) -> i32 {
    let bytes = runtime::input();
    let res = serde_json::from_slice::<EnvironmentToml>(&bytes)
        .map_err(|e| Error(format!("invalid environment JSON: {e}")));
    match res {
        Ok(env) => execute(|e| e.set_entity_environment(id, env)),
        Err(e) => runtime::result(Err(e)),
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_commit_camera() -> i32 {
    match runtime::with(|s| s.app.camera_pose()) {
        Some(pose) => runtime::result(EDITOR.with(|e| e.borrow_mut().set_main_camera(pose))),
        None => runtime::result(Err(Error("camera missing".into()))),
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_pick(x: f32, y: f32, aspect: f32) -> u32 {
    with_viewport(aspect, |view| view.pick(x, y))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_geometry(id: u32, aspect: f32) -> Vec<f32> {
    with_viewport(aspect, |view| view.geometry(id))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_outline(id: u32, aspect: f32, width: u32, height: u32) -> Vec<f32> {
    with_viewport(aspect, |view| view.outline(id, width, height))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_switch_scene(scene_uid: String) -> i32 {
    runtime::with(|s| {
        if s.app.play_session.is_some() {
            s.app.stop_play_session(Some(WORLD_MAIN));
        }
    });
    match AssetUid::parse(&scene_uid) {
        Ok(uid) => {
            #[cfg(feature = "profiler")]
            {
                runtime::profiler_reset_hud();
                falx_runtime::profile_marker!(falx_runtime::profiler::MODULE_CPU, "SceneSwitch");
            }
            execute(|e| e.switch_scene(uid))
        }
        Err(e) => runtime::result(Err(e)),
    }
}

fn default_commit_true() -> bool {
    true
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_component_command() -> i32 {
    #[derive(Deserialize)]
    struct Command {
        id: u32,
        key: String,
        value: Option<serde_json::Value>,
        binding: Option<u32>,
        #[serde(default)]
        path: Vec<String>,
        #[serde(default = "default_commit_true")]
        commit: bool,
        #[serde(default)]
        cancel_preview: bool,
    }
    match serde_json::from_slice::<Command>(&runtime::input()) {
        Ok(cmd) if !cmd.path.is_empty() => execute(|e| {
            e.edit_component_field_with_mode(
                cmd.id,
                &cmd.key,
                cmd.binding,
                &cmd.path,
                cmd.value,
                cmd.commit,
                cmd.cancel_preview,
            )
        }),
        Ok(cmd) => execute(|e| {
            e.change_component_with_mode(
                cmd.id,
                &cmd.key,
                cmd.value,
                cmd.commit,
                cmd.cancel_preview,
            )
        }),
        Err(err) => runtime::result(Err(Error(format!("invalid component command: {err}")))),
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_move_entity(id: u32, parent: u32, index: u32) -> i32 {
    execute(|e| e.move_entity(id, (parent != 0).then_some(parent), index))
}

#[derive(Deserialize, Default)]
struct PlayStartPayload {
    #[serde(default)]
    hot_files: BTreeMap<String, String>,
}

/// Install the destination documents so the runtime can complete load_scene.
pub(crate) fn prepare_play_destination(uid: AssetUid) -> Result<()> {
    let (_, cooked, roots) = EDITOR
        .with(|e| asset_ops::cook_play_map(&mut e.borrow_mut().project, uid, EDITOR_PLATFORM))?;
    runtime::with(|s| {
        for (id, asset) in cooked {
            s.app.assets.upsert_cooked_owned(id, asset);
        }
    });
    PLAY_ROOTS.with(|maps| maps.borrow_mut().insert(uid, roots));
    Ok(())
}

/// A map can still have its scene document after the runtime reclaimed some of its data.
pub(crate) fn stream_play_assets(uid: AssetUid) -> Result<Vec<AssetUid>> {
    if !PLAY_ROOTS.with(|maps| maps.borrow().contains_key(&uid)) {
        prepare_play_destination(uid)?;
    }
    let roots = PLAY_ROOTS.with(|maps| maps.borrow()[&uid].clone());
    let store = runtime::with(|s| s.app.assets.clone());
    let (delta, pending) = EDITOR.with(|e| {
        LOADED_ASSET_KEYS.with(|keys| {
            asset_ops::cook_play_assets(
                &mut e.borrow_mut().project,
                roots,
                &store,
                EDITOR_PLATFORM,
                &mut keys.borrow_mut(),
            )
        })
    })?;
    for (id, asset) in delta {
        runtime::hot_swap_asset_owned(id, asset);
    }
    Ok(pending)
}

/// Start the edited map in the isolated Play world. Other maps stay addressable
/// by name and UID without streaming their dependencies until load_scene.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_play_start() -> i32 {
    let raw = runtime::take_input();
    let payload: PlayStartPayload = if raw.is_empty() {
        PlayStartPayload::default()
    } else {
        match serde_json::from_slice(&raw) {
            Ok(p) => p,
            Err(err) => {
                return runtime::result(Err(Error(format!("invalid play start payload: {err}"))));
            }
        }
    };
    let res = (|| -> Result<Vec<u8>> {
        let (active_scene_uid, active_scene, cooked_map, play_config) =
            EDITOR.with(|e| -> Result<_> {
                let mut ed = e.borrow_mut();
                if !payload.hot_files.is_empty() {
                    LOADED_ASSET_KEYS.with(|keys| {
                        let mut key_map = keys.borrow_mut();
                        for (path, text) in &payload.hot_files {
                            let bytes = text.as_bytes().to_vec();
                            let prev_equal = ed
                                .project
                                .files
                                .get(path)
                                .is_some_and(|existing| existing == &bytes);
                            if !prev_equal {
                                ed.project.set_file(path.clone(), bytes);
                                ed.acknowledge_file(path);
                                let hash =
                                    ed.project.file_hash(path).unwrap_or_default().to_owned();
                                for rec in ed.project.registry.records.values_mut() {
                                    if rec.source_file == *path {
                                        rec.source_hash = hash.clone();
                                        key_map.remove(&rec.uid);
                                    }
                                }
                            }
                        }
                    });
                }

                let target = ed.project.active_scene;
                let (scene, cooked, roots) =
                    asset_ops::cook_play_map(&mut ed.project, target, EDITOR_PLATFORM)?;
                PLAY_ROOTS.with(|maps| *maps.borrow_mut() = BTreeMap::from([(target, roots)]));
                let mut scenes = BTreeMap::new();
                let mut ui_layouts = BTreeMap::new();
                for rec in ed.project.registry.records.values() {
                    if rec.is_builtin {
                        continue;
                    }
                    match rec.kind {
                        ResourceKind::Scene => {
                            scenes.insert(rec.package_path.as_str().to_owned(), rec.uid);
                        }
                        ResourceKind::UiLayout => {
                            ui_layouts.insert(rec.package_path.as_str().to_owned(), rec.uid);
                        }
                        _ => {}
                    }
                }
                let play_config = PlayConfig {
                    world_id: WORLD_PLAY,
                    default_font: ed.project.manifest.default_font,
                    scenes,
                    ui_layouts,
                    ..Default::default()
                };
                Ok((ed.project.active_scene, scene, cooked, play_config))
            })?;

        let pending = stream_play_assets(active_scene_uid)?;
        let batch: Vec<(AssetUid, Arc<CookedAsset>)> = cooked_map
            .into_iter()
            .map(|(u, a)| (u, Arc::new(a)))
            .collect();

        runtime::with(|s| -> Result<()> {
            // A previous Play session may have left a stale scene document in
            // the store. Keep shared meshes and textures, but rebind maps on demand.
            for &uid in play_config.scenes.values() {
                if uid != active_scene_uid {
                    s.app.assets.evict_uid(ResourceKind::Scene, uid);
                }
            }
            s.app.assets.load_cooked_batch(&batch);
            s.app.start_play_session(
                play_config,
                Some(active_scene_uid),
                &active_scene,
                s.width,
                s.height,
            )?;
            s.status = 2;
            s.error.clear();
            Ok(())
        })?;

        enqueue_pending_remote(&pending);
        Ok(take_pending_remote_json())
    })();

    match res {
        Ok(out) => {
            runtime::output(out);
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_play_pause(paused: bool) -> i32 {
    runtime::with(|s| s.app.set_play_paused(paused));
    0
}

/// Destroys isolated `WORLD_PLAY` and restores `WORLD_MAIN`, edit camera, and undo stack losslessly.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_play_stop() -> i32 {
    PLAY_ROOTS.with(|maps| maps.borrow_mut().clear());
    runtime::with(|s| {
        s.app.stop_play_session(Some(WORLD_MAIN));
    });
    0
}

/// Returns current PIE play state JSON and drains newly emitted gameplay logs & errors for ConsolePanel.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_play_state() -> i32 {
    let bytes = runtime::with(|s| {
        let (ui_ptr, ui_kb) = s
            .app
            .active_world
            .and_then(|wid| s.app.worlds.get(&wid))
            .and_then(|w| w.ecs.get_resource::<InputState>())
            .map_or((false, false), |i| {
                (i.pointer_captured_by_ui, i.keyboard_captured_by_ui)
            });
        let value = if let Some(session) = s.app.play_session_mut() {
            let (status, fault) = match &session.status {
                PlayStatus::Running => ("playing", None),
                PlayStatus::Paused => ("paused", None),
                PlayStatus::Faulted(msg) => ("faulted", Some(msg.clone())),
            };
            let new_logs = session.drain_logs();
            let new_errors = session.drain_errors();
            let stop_requested = session.take_stop_requested();
            serde_json::json!({
                "active": true,
                "status": status,
                "fault": fault,
                "activeScene": session.active_scene_uid.map(|u| u.to_canonical()),
                "uiCapturedPointer": ui_ptr,
                "uiCapturedKeyboard": ui_kb,
                "stopRequested": stop_requested,
                "newLogs": new_logs,
                "newErrors": new_errors,
            })
        } else {
            serde_json::json!({
                "active": false,
                "status": "editing",
                "fault": null,
                "activeScene": null,
                "uiCapturedPointer": false,
                "uiCapturedKeyboard": false,
                "stopRequested": false,
                "newLogs": [],
                "newErrors": [],
            })
        };
        serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec())
    });
    runtime::output(bytes);
    0
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_push_input() -> i32 {
    let bytes = runtime::input();
    runtime::result(runtime::push_input_json(&bytes))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_create_material_instance(
    folder: String,
    name: String,
    parent_uid_str: String,
) -> i32 {
    let res = AssetUid::parse(&parent_uid_str).and_then(|parent_uid| {
        EDITOR.with(|e| {
            e.borrow_mut()
                .create_material_instance(&folder, &name, parent_uid)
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

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_inspect_material(uid_str: String) -> i32 {
    let res = AssetUid::parse(&uid_str).and_then(|uid| {
        EDITOR.with(|e| asset_ops::inspect_material_v2(&e.borrow().project, uid, EDITOR_PLATFORM))
    });
    match res {
        Ok(insp) => {
            runtime::output(serde_json::to_vec(&insp).unwrap_or_default());
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrappedMaterialUpdate {
    material: Option<MaterialTomlV2>,
    #[serde(default = "default_commit_true")]
    commit: bool,
    #[serde(default)]
    cancel_preview: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum MaterialUpdatePayload {
    Wrapped(WrappedMaterialUpdate),
    Plain(MaterialTomlV2),
}

fn parse_material_update_payload(bytes: &[u8]) -> Result<(Option<MaterialTomlV2>, bool, bool)> {
    match serde_json::from_slice::<MaterialUpdatePayload>(bytes)
        .map_err(|e| Error(format!("invalid material JSON: {e}")))?
    {
        MaterialUpdatePayload::Wrapped(w) => Ok((w.material, w.commit, w.cancel_preview)),
        MaterialUpdatePayload::Plain(mat) => Ok((Some(mat), true, false)),
    }
}

/// Updates a `.material.toml` (v2) AND hot-swaps the cooked `ResolvedMaterialV2` (plus every
/// transitive child material instance!) in place inside `AssetStore` (zero entity dirties in
/// World/RenderScene!), queueing any un-resident external textures for streaming.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_update_material(uid_str: String) -> i32 {
    let bytes = runtime::input();
    let res = (|| -> Result<()> {
        let uid = AssetUid::parse(&uid_str)?;
        let (updated, commit, cancel_preview) = parse_material_update_payload(&bytes)?;
        let (cooked, cascade) = EDITOR.with(|e| {
            let mut ed = e.borrow_mut();
            let (c, desc) =
                ed.update_material_cascade_with_mode(uid, updated, commit, cancel_preview)?;
            record_loaded_asset(&ed.project, uid);
            for (duid, _) in &desc {
                record_loaded_asset(&ed.project, *duid);
            }
            Ok::<_, Error>((c, desc))
        })?;
        runtime::hot_swap_asset(uid, &cooked);
        let mut all_deps = Vec::new();
        if let CookedAsset::Material(ref m) = cooked {
            all_deps.extend(m.dependencies());
        }
        for (duid, dc) in cascade {
            runtime::hot_swap_asset(duid, &dc);
            if let CookedAsset::Material(ref dm) = dc {
                all_deps.extend(dm.dependencies());
            }
        }
        if !all_deps.is_empty() {
            let (local_delta, pending_remote) = EDITOR.with(|e| {
                LOADED_ASSET_KEYS.with(|keys| {
                    asset_ops::cook_closure_streaming(
                        &mut e.borrow_mut().project,
                        &all_deps,
                        EDITOR_PLATFORM,
                        &mut keys.borrow_mut(),
                    )
                })
            })?;
            for (dep, c) in local_delta {
                runtime::hot_swap_asset(dep, &c);
            }
            enqueue_pending_remote(&pending_remote);
        }
        Ok(())
    })();
    runtime::result(res)
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_clean_ghost_textures(uid_str: String) -> i32 {
    #[derive(Deserialize)]
    struct Payload {
        active_slots: Vec<String>,
    }
    let bytes = runtime::input();
    let res = (|| -> Result<Vec<u8>> {
        let uid = AssetUid::parse(&uid_str)?;
        let payload: Payload = serde_json::from_slice(&bytes)
            .map_err(|e| Error(format!("invalid ghost texture cleanup payload: {e}")))?;
        let (removed, cooked, cascade) = EDITOR.with(|e| {
            let mut ed = e.borrow_mut();
            let res = ed.clean_material_ghost_textures(uid, &payload.active_slots)?;
            record_loaded_asset(&ed.project, uid);
            for (duid, _) in &res.2 {
                record_loaded_asset(&ed.project, *duid);
            }
            Ok::<_, Error>(res)
        })?;
        runtime::hot_swap_asset(uid, &cooked);
        for (duid, dc) in cascade {
            runtime::hot_swap_asset(duid, &dc);
        }
        Ok(serde_json::to_vec(&serde_json::json!({ "removed": removed })).unwrap_or_default())
    })();
    match res {
        Ok(out) => {
            runtime::output(out);
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_fix_texture_srgb(uid_str: String, expect_srgb: bool) -> i32 {
    let res = AssetUid::parse(&uid_str).and_then(|uid| {
        EDITOR.with(|e| asset_ops::fix_texture_srgb_meta(&mut e.borrow_mut().project, uid, expect_srgb))
    });
    match res {
        Ok((meta_path, meta_content)) => {
            let out = serde_json::to_vec(&serde_json::json!({
                "meta_path": meta_path,
                "meta_content": meta_content,
            }))
            .unwrap_or_default();
            runtime::output(out);
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

/// Retains the active Texture Editor's compressed mip chain in a bounded working buffer (capped
/// at 128 MiB while always preserving the most recently opened texture) so switching mip levels
/// or color channels never re-downloads, even after Web scene CPU pixels are freed post-GPU upload.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_cache_texture_variant(uid_str: String, target: String, bytes: &[u8]) -> i32 {
    runtime::result((|| {
        let uid = AssetUid::parse(&uid_str)?;
        let platform = CookPlatform::parse(&target)?;
        let CookedAsset::Texture(tex) = CookedAsset::decode_auto(bytes)? else {
            return Err(Error(
                "cached variant payload is not a cooked texture".into(),
            ));
        };
        let tex_bytes: usize = tex.mips.iter().map(|m| m.data.len()).sum();
        TEXTURE_VARIANTS.with(|v| {
            let mut cache = v.borrow_mut();
            cache.retain(|(id, p, _)| (*id, *p) != (uid, platform));
            let mut size = tex_bytes;
            cache.retain(|(_, _, t)| {
                size += t.mips.iter().map(|m| m.data.len()).sum::<usize>();
                size <= 128 * 1024 * 1024
            });
            cache.push_front((uid, platform, Arc::new(tex)));
        });
        Ok(())
    })())
}

/// A miss asks the shared streamer for one .fcook. Pixels cross the WASM boundary
/// as a Uint8Array, separately from the small JSON inspector payload.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_texture_mip(
    uid_str: String,
    target: String,
    level: usize,
) -> std::result::Result<Option<Vec<u8>>, TextureError> {
    let uid = AssetUid::parse(&uid_str)?;
    let platform = CookPlatform::parse(&target)?;
    let lookup_variant = || {
        TEXTURE_VARIANTS.with(|v| {
            let mut cache = v.borrow_mut();
            let index = cache
                .iter()
                .position(|(id, p, _)| (*id, *p) == (uid, platform))?;
            let entry = cache.remove(index)?;
            let tex = Arc::clone(&entry.2);
            cache.push_front(entry);
            Some(tex)
        })
    };
    let tex = if platform == EDITOR_PLATFORM {
        LOADED_ASSET_KEYS
            .with(|keys| {
                if !keys.borrow().contains_key(&uid) {
                    return None;
                }
                runtime::with(|s| s.app.assets.get_texture_by_uid(uid).map(|(_, t)| t))
            })
            .or_else(lookup_variant)
    } else {
        lookup_variant()
    };
    let Some(tex) = tex else { return Ok(None) };
    let mut info = EDITOR.with(|e| {
        asset_ops::inspect_resident_texture(&e.borrow().project, uid, platform, &tex, level)
    })?;
    let pixels = std::mem::take(&mut info.preview_rgba);
    runtime::output(serde_json::to_vec(&info)?);
    Ok(Some(pixels))
}

/// Validates and serializes a texture's updated `.meta` TOML without mutating in-memory state
/// until the backend confirms `PUT /api/project/files`. Outputs `{ path, content }`.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_prepare_texture_meta_write(uid_str: String) -> i32 {
    let bytes = runtime::input();
    let res = (|| -> Result<Vec<u8>> {
        let uid = AssetUid::parse(&uid_str)?;
        let tex_meta: TextureMeta = serde_json::from_slice(&bytes)
            .map_err(|e| Error(format!("invalid texture meta JSON: {e}")))?;
        tex_meta.validate()?;
        let (path, content) = EDITOR.with(|e| -> Result<(String, String)> {
            let proj = &e.borrow().project;
            let rec = proj
                .registry
                .get(uid)
                .ok_or_else(|| Error("texture not found".into()))?;
            let meta_path = rec
                .meta_file
                .clone()
                .ok_or_else(|| Error("texture has no .meta file".into()))?;
            let existing = proj
                .files
                .get(&meta_path)
                .ok_or_else(|| Error(format!("missing meta file {meta_path}")))?;
            let mut meta = AssetMeta::parse(&meta_path, existing)?;
            ensure(meta.kind == MetaKind::Texture, "asset is not a texture")?;
            meta.texture = Some(tex_meta);
            let out_bytes = meta.to_toml_bytes()?;
            let content =
                String::from_utf8(out_bytes).map_err(|_| Error("non-UTF8 texture meta".into()))?;
            Ok((meta_path, content))
        })?;
        Ok(
            serde_json::to_vec(&serde_json::json!({ "path": path, "content": content }))
                .unwrap_or_default(),
        )
    })();
    match res {
        Ok(out) => {
            runtime::output(out);
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

/// Validates and serializes a model's updated `.meta` TOML for material slot overrides without
/// mutating in-memory state until the backend confirms `PUT /api/project/files`.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_prepare_model_slot_write(
    model_uid: String,
    slot_key: String,
    mat_uid: String,
) -> i32 {
    prepare_model_write(model_uid, |model| {
        if mat_uid.is_empty() {
            model.material_overrides.remove(&slot_key);
        } else {
            model
                .material_overrides
                .insert(slot_key, AssetUid::parse(&mat_uid)?);
        }
        Ok(())
    })
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_prepare_model_variant_write(model_uid: String, variant: i32) -> i32 {
    prepare_model_write(model_uid, |model| {
        if variant < -1
            || (variant >= 0
                && model.info.as_ref().is_some_and(|info| {
                    !info.variants.is_empty() && variant as usize >= info.variants.len()
                }))
        {
            return Err(Error("invalid model variant".into()));
        }
        model.active_variant = usize::try_from(variant).ok();
        Ok(())
    })
}

fn prepare_model_write(
    model_uid: String,
    apply: impl FnOnce(&mut falx_build::meta::ModelMeta) -> Result<()>,
) -> i32 {
    let res = (|| -> Result<Vec<u8>> {
        let muid = AssetUid::parse(&model_uid)?;
        let (path, content) = EDITOR.with(|e| -> Result<(String, String)> {
            let proj = &e.borrow().project;
            let rec = proj
                .registry
                .get(muid)
                .ok_or_else(|| Error("model not found".into()))?;
            let meta_path = rec
                .meta_file
                .clone()
                .ok_or_else(|| Error("model has no .meta file".into()))?;
            let existing = proj
                .files
                .get(&meta_path)
                .ok_or_else(|| Error(format!("missing meta file {meta_path}")))?;
            let mut meta = AssetMeta::parse(&meta_path, existing)?;
            let model_meta = meta
                .model
                .as_mut()
                .ok_or_else(|| Error("missing [model] section".into()))?;
            apply(model_meta)?;
            let out_bytes = meta.to_toml_bytes()?;
            let content =
                String::from_utf8(out_bytes).map_err(|_| Error("non-UTF8 model meta".into()))?;
            Ok((meta_path, content))
        })?;
        Ok(
            serde_json::to_vec(&serde_json::json!({ "path": path, "content": content }))
                .unwrap_or_default(),
        )
    })();
    match res {
        Ok(out) => {
            runtime::output(out);
            0
        }
        Err(err) => runtime::result(Err(err)),
    }
}

/// Switches the shared WebGPU viewport to Main Scene (`kind = "scene"`), Model Preview (`"model"`),
/// or Material Preview (`"material"`), queueing any un-resident external cooked assets for streaming.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn editor_activate_preview(
    kind: String,
    uid_str: String,
    shape: String,
    anim_uid_str: String,
) -> i32 {
    let res = (|| -> Result<()> {
        animation_preview::reset();
        match kind.as_str() {
            "scene" => {
                runtime::with(|s| {
                    if s.app.play_session.is_some() {
                        s.app.stop_play_session(Some(WORLD_MAIN));
                    }
                });
                runtime::activate_world(WORLD_MAIN)?;
                Ok(())
            }
            "ui" => {
                let uid = AssetUid::parse(&uid_str)?;
                let (layout, batch, pending) = EDITOR.with(|e| -> Result<_> {
                    let mut editor = e.borrow_mut();
                    let p = &mut editor.project;
                    let path = &p
                        .registry
                        .get(uid)
                        .ok_or_else(|| Error(format!("UI asset {uid} missing")))?
                        .source_file;
                    let bytes = p
                        .files
                        .get(path)
                        .ok_or_else(|| Error(format!("UI source {path} missing")))?;
                    let mut layout =
                        falx_build::project::UiLayoutToml::parse(path, bytes)?.editor_layout()?;
                    layout.default_font = layout.default_font.or(p.manifest.default_font);
                    let mut roots = layout.dependencies();
                    asset_ops::exclude_scene_links(p, &mut roots);
                    for dep in &roots {
                        ensure(
                            p.registry.get(*dep).is_some(),
                            &format!("{path}: unknown UI dependency {dep}"),
                        )?;
                    }
                    let (map, pending) = LOADED_ASSET_KEYS.with(|k| {
                        asset_ops::cook_closure_streaming(
                            p,
                            &roots,
                            EDITOR_PLATFORM,
                            &mut k.borrow_mut(),
                        )
                    })?;
                    Ok((
                        layout,
                        map.into_iter()
                            .map(|(u, a)| (u, Arc::new(a)))
                            .collect::<Vec<_>>(),
                        pending,
                    ))
                })?;
                enqueue_pending_remote(&pending);
                runtime::preview_scene(WORLD_UI_PREVIEW, &SceneAsset::default(), &batch)?;
                runtime::with(|s| -> Result<()> {
                    let w = s
                        .app
                        .worlds
                        .get_mut(&WORLD_UI_PREVIEW)
                        .ok_or_else(|| Error("UI preview world unavailable".into()))?;
                    falx_runtime::ui::mount_ui_layout(&mut w.ecs, uid, &layout)?;
                    Ok(())
                })
            }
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
                let (batch, pending_remote) = EDITOR.with(|e| -> Result<_> {
                    let (map, pending) = LOADED_ASSET_KEYS.with(|keys| {
                        asset_ops::cook_closure_streaming(
                            &mut e.borrow_mut().project,
                            &roots,
                            EDITOR_PLATFORM,
                            &mut keys.borrow_mut(),
                        )
                    })?;
                    Ok((
                        map.into_iter()
                            .map(|(u, a)| (u, Arc::new(a)))
                            .collect::<Vec<_>>(),
                        pending,
                    ))
                })?;
                enqueue_pending_remote(&pending_remote);
                let preview = build_asset_preview_scene(uid, None, anim_uid);
                runtime::preview_scene(WORLD_MODEL_PREVIEW, &preview, &batch)?;
                frame_preview_mesh(uid);
                Ok(())
            }
            "material" => {
                let mat_uid = AssetUid::parse(&uid_str)?;
                let mesh_uid = if shape == "cube" {
                    builtin_uids::cube_mesh()
                } else {
                    builtin_uids::sphere_mesh()
                };
                let (batch, pending_remote) = EDITOR.with(|e| -> Result<_> {
                    let (map, pending) = LOADED_ASSET_KEYS.with(|keys| {
                        asset_ops::cook_closure_streaming(
                            &mut e.borrow_mut().project,
                            &[mat_uid],
                            EDITOR_PLATFORM,
                            &mut keys.borrow_mut(),
                        )
                    })?;
                    Ok((
                        map.into_iter()
                            .map(|(u, a)| (u, Arc::new(a)))
                            .collect::<Vec<_>>(),
                        pending,
                    ))
                })?;
                enqueue_pending_remote(&pending_remote);
                let preview = build_asset_preview_scene(mesh_uid, Some(mat_uid), None);
                runtime::preview_scene(WORLD_MATERIAL_PREVIEW, &preview, &batch)
            }
            other => Err(Error(format!("unknown preview tab kind {other}"))),
        }
    })();
    runtime::result(res)
}

// Fit both already resident meshes and late streaming results. Never move the
// scene camera, or a different subject selected while this mesh was loading.
fn frame_preview_mesh(uid: AssetUid) {
    runtime::with(|s| {
        if s.app.active_world != Some(WORLD_MODEL_PREVIEW) {
            return;
        }
        let Some(world) = s.app.worlds.get(&WORLD_MODEL_PREVIEW) else {
            return;
        };
        let Some(&entity) = world.source_id_to_entity.get(&PREVIEW_SUBJECT) else {
            return;
        };
        let Some(subject) = world.ecs.get::<MeshRenderer>(entity) else {
            return;
        };
        if subject.mesh.uid != uid {
            return;
        }
        let Some((_, mesh)) = s.app.assets.get_mesh(subject.mesh) else {
            return;
        };
        let Some(mut pose) = s.app.camera_pose() else {
            return;
        };
        let min = Vec3::from_array(mesh.aabb_min);
        let max = Vec3::from_array(mesh.aabb_max);
        let center = (min + max) * 0.5;
        let radius = (max - min).length() * 0.5;
        let aspect = s.width.max(1) as f32 / s.height.max(1) as f32;
        let angle = ((pose.fov_y * 0.5).tan() * aspect.min(1.)).atan();
        let distance = (1.15 * radius / angle.sin()).max(0.01);
        let back = Vec3::new(0.32, 0.16, 1.).normalize();
        pose.eye = (center + back * distance).to_array();
        pose.look_at = center.to_array();
        pose.near = (distance * 0.01).min(0.05);
        pose.far = (distance * 4.).max(320.);
        if s.app.set_camera(pose).is_ok() {
            s.app.camera_cut();
        }
    });
}

fn build_asset_preview_scene(
    mesh: AssetUid,
    material_override: Option<AssetUid>,
    anim: Option<AssetUid>,
) -> SceneAsset {
    SceneAsset {
        lighting_path: Default::default(),
        post_process: Default::default(),
        name: "AssetPreview".into(),
        entities: vec![
            RenderBundle {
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
            }
            .record(0),
            RenderBundle {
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
            }
            .record(1),
            RenderBundle {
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
            }
            .record(2),
            RenderBundle {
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
            }
            .record(3),
            RenderBundle {
                id: PREVIEW_SUBJECT,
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
                    render_layer_mask: 1,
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
            }
            .record(4),
        ],
    }
}

#[cfg(test)]
mod payload_tests {
    use super::*;

    #[test]
    fn material_update_payload_distinguishes_plain_and_wrapped() {
        let uid = AssetUid::deterministic("mat", "test");
        let shader = AssetUid::deterministic("shader", "lit");
        let mat = MaterialTomlV2 {
            schema_version: 2,
            uid,
            shader: Some(shader),
            parent: None,
            lock_static_switches: false,
            keywords: Default::default(),
            params: Default::default(),
            textures: Default::default(),
            samplers: Default::default(),
            render_state: Default::default(),
        };
        let plain_bytes = serde_json::to_vec(&mat).unwrap();
        let (parsed, commit, cancel) = parse_material_update_payload(&plain_bytes).unwrap();
        assert_eq!(parsed.as_ref().map(|m| m.uid), Some(uid));
        assert!(commit);
        assert!(!cancel);

        let preview_bytes = serde_json::to_vec(&serde_json::json!({
            "material": mat,
            "commit": false,
            "cancel_preview": false,
        }))
        .unwrap();
        let (parsed, commit, cancel) = parse_material_update_payload(&preview_bytes).unwrap();
        assert_eq!(parsed.as_ref().map(|m| m.uid), Some(uid));
        assert!(!commit);
        assert!(!cancel);

        let cancel_bytes = serde_json::to_vec(&serde_json::json!({
            "material": null,
            "commit": false,
            "cancel_preview": true,
        }))
        .unwrap();
        let (parsed, commit, cancel) = parse_material_update_payload(&cancel_bytes).unwrap();
        assert!(parsed.is_none());
        assert!(!commit);
        assert!(cancel);
    }
}
