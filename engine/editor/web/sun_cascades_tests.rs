//! Exercise the same JSON buffers, Map tickets and editor history as the shared
//! Web/desktop bridge. Only transport and GPU presentation are absent.
use super::*;
use falx_build::{
    cook::{LazyCooker, map::project_geometry},
    partition::{ColumnCook, world_manifest_uid_for_scene},
    project::RenderSettings,
};
use falx_runtime::fileloader::world_format::cell_codec::{Purpose, digest};
use std::fs;

const PATH: &str = "settings/render.toml";
const FOUR: &str = "[sun_cascades]\ncount = 4\ndistance = 130.25\noverlap = 0.25\n";

fn input(bytes: Vec<u8>) {
    runtime::with(|s| {
        s.input_len = bytes.len();
        s.input = bytes;
    });
}

fn send(value: Value) {
    input(serde_json::to_vec(&value).unwrap());
}

fn ok(code: i32) {
    assert_eq!(code, 0, "{}", runtime::with(|s| s.error.clone()));
}

fn output() -> Value {
    runtime::with(|s| serde_json::from_slice(&s.output).unwrap())
}

fn command(value: Value) -> Value {
    send(value);
    ok(editor_map_command());
    output()
}

fn status() -> Value {
    command(json!({"op":"status"}))
}

fn sun() -> Value {
    status()["sunCascades"].clone()
}

fn set(token: &Value, value: Value) -> i32 {
    send(json!({"op":"set_sun_cascades", "token": token, "value": value}));
    editor_map_command()
}

fn two() -> Value {
    json!({"count":2, "distance":130.25, "overlap":0.25})
}

fn count(n: u8) {
    let state = sun();
    let mut settings = state["value"].clone();
    settings["count"] = n.into();
    ok(set(&state["token"], settings));
}

fn file() -> Option<Vec<u8>> {
    EDITOR.with(|e| e.borrow().project.files.get(PATH).cloned())
}

fn dirty() -> bool {
    EDITOR.with(|e| e.borrow().render_settings_dirty())
}

fn bootstrap(project: &DirectoryProject, text: Option<&str>) -> Value {
    let mut files = BTreeMap::new();
    for path in ["project.toml", &project.active_scene_path().unwrap()] {
        files.insert(
            path.to_owned(),
            std::str::from_utf8(&project.files[path]).unwrap(),
        );
    }
    if let Some(text) = text {
        files.insert(PATH.into(), text);
    }
    json!({"files":files, "registry":project.registry})
}

fn open(text: Option<&str>, read_only: bool) {
    open_project("csm", text, read_only)
}

fn open_project(id: &str, text: Option<&str>, read_only: bool) {
    let mut project = DirectoryProject::new("CSM editor");
    let uid = project.manifest.entry_scene;
    send(json!({
        "project_id":id, "revision":"1", "editor_startup_scene":uid,
        "read_only":read_only, "settings":bootstrap(&project, text),
    }));
    ok(editor_map_open());
    let doc = project.active_scene_toml().unwrap();
    let mut cooker = LazyCooker::new(&mut project.files, &project.registry);
    let built = ColumnCook::new()
        .unwrap()
        .build_map_incremental(
            &doc.0,
            &project.registry,
            EDITOR_PLATFORM,
            Purpose::Edit,
            &Default::default(),
            |id| project_geometry(id, id.to_string(), cooker.cook_uid(id, EDITOR_PLATFORM)?),
        )
        .unwrap();
    let entry = built.entry.encode().unwrap();
    let receipt = json!({
        "next_id":100, "next_order":100, "entry_hash":digest(&entry),
        "version":digest(&entry), "entry":world_manifest_uid_for_scene(uid)
    });
    for bytes in [
        serde_json::to_vec(&receipt).unwrap(),
        entry,
        built.cells[&built.entry.manifest.persistent_cell].clone(),
    ] {
        let ticket = command(json!({"op":"next"}))["ticket"].as_u64().unwrap();
        input(bytes);
        ok(editor_map_reply(ticket as u32, 200));
    }
    assert_eq!(sun()["activeCount"], Value::Null);
    assert_eq!(sun()["writable"], !read_only);
    assert!(!dirty());
}

fn partial(fields: Value) -> i32 {
    let mut payload = json!({"partial":true, "registry":AssetRegistry::default()});
    payload
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    send(payload);
    editor_sync_backend()
}

#[test]
fn csm_map_missing_file_undo_redo_save_disk_reload_and_legacy_default() {
    open(None, false);
    let initial = sun();
    assert_eq!(
        initial["value"],
        json!({"count":1, "distance":100.0, "overlap":0.1})
    );
    count(1);
    assert_eq!(file(), None);
    assert_eq!(status()["undo"], false);
    count(4);
    assert!(dirty());
    assert_eq!(
        status()["dirty"],
        false,
        "a project file needs no Map row save"
    );
    assert_eq!(sun()["value"]["count"], 4);
    assert_eq!(set(&initial["token"], two()), -1);
    count(4);
    ok(editor_undo());
    assert_eq!(sun()["value"]["count"], 1);
    assert_eq!(file(), None);
    assert!(!dirty());
    assert_eq!(status()["undo"], false);
    count(1);
    assert_eq!(status()["redo"], true);
    ok(editor_redo());
    editor_state();
    assert_eq!(output()["pendingWrites"], json!([PATH]));
    ok(editor_read_file(PATH.into()));
    let bytes = runtime::with(|s| s.output.clone());
    assert_eq!(RenderSettings::parse(&bytes).unwrap().sun_cascades.count, 4);

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build/verification");
    fs::create_dir_all(&root).unwrap();
    let dir = root.join(format!("render-csm-editor-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("render.toml");
    let read = fs::write(&path, &bytes).and_then(|_| fs::read_to_string(&path));
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
    let saved = read.unwrap();
    ok(partial(json!({"committed_hashes":{(PATH):digest(&bytes)}})));
    assert!(!dirty());
    let previous = sun();
    open(Some(&saved), false);
    assert_eq!(sun()["value"]["count"], 4);
    assert_eq!(set(&previous["token"], two()), -1);
    assert_eq!(status()["undo"], false);
    open_project("legacy", None, false);
    assert_eq!(sun()["value"], initial["value"]);
    assert!(!dirty());
}

#[test]
fn csm_map_rejects_invalid_stale_readonly_and_play_commands_atomically() {
    send(json!({"op":"status"}));
    assert_eq!(editor_map_command(), -1);
    assert_eq!(runtime::with(|s| s.error.clone()), "no Map session");
    assert_eq!(set(&json!("missing"), two()), -1);
    assert_eq!(runtime::with(|s| s.error.clone()), "no Map session");
    open(Some(FOUR), true);
    assert_eq!(set(&sun()["token"], two()), -1);
    assert_eq!(status()["undo"], false);
    open(Some(FOUR), false);
    let before = sun();
    input(vec![]);
    ok(editor_play_start());
    assert_eq!(sun()["writable"], false);
    assert_eq!(set(&before["token"], two()), -1);
    ok(editor_play_stop());
    let project = DirectoryProject::new("Invalid replacement");
    send(json!({
        "project_id":"bad", "revision":"1", "editor_startup_scene":project.manifest.entry_scene,
        "read_only":false, "settings":bootstrap(&project, Some("[sun_cascades]\ncount = 3")),
    }));
    assert_eq!(editor_map_open(), -1);
    assert_eq!(sun(), before);
    assert_eq!(set(&before["token"], json!({"count":1})), -1);
    for (key, bad) in [
        ("count", json!(3)),
        ("distance", json!(1e-60)),
        ("distance", json!(1e60)),
        ("distance", json!(0)),
        ("overlap", json!(0.500000001)),
    ] {
        let mut value = two();
        value[key] = bad;
        assert_eq!(set(&before["token"], value), -1);
        assert_eq!(sun(), before);
        assert_eq!(file().unwrap(), FOUR.as_bytes());
        assert_eq!(status()["undo"], false);
        assert!(!dirty());
    }
    for (distance, overlap) in [(1e-44_f64, 0.), (3.4028235e38, 0.5)] {
        ok(set(
            &sun()["token"],
            json!({"count":1, "distance":distance, "overlap":overlap}),
        ));
        let actual = RenderSettings::parse(&file().unwrap())
            .unwrap()
            .sun_cascades;
        assert_eq!(actual.distance, distance as f32);
        assert_eq!(
            sun()["value"]["distance"].as_f64().unwrap() as f32,
            actual.distance
        );
        assert_eq!(actual.overlap, overlap as f32);
        count(2);
        assert_eq!(
            RenderSettings::parse(&file().unwrap())
                .unwrap()
                .sun_cascades
                .distance,
            actual.distance
        );
    }
}

#[test]
fn csm_map_post_and_external_settings_preserve_independent_keys() {
    let original = "artist = 'A'\n[pak_groups]\nprops = ['/assets/props/']\n[post_process]\ntaa = true\nfog = true\n[sun_cascades]\nextra = 42\n";
    open(Some(original), false);
    count(4);
    let mut post = EDITOR.with(|e| e.borrow().project.settings.post_process);
    post.taa = false;
    send(json!(post));
    ok(editor_set_post_process(true));
    ok(editor_undo());
    assert_eq!(sun()["value"]["count"], 4);
    ok(editor_undo());
    assert_eq!(file().unwrap(), original.as_bytes());
    ok(editor_redo());
    ok(editor_redo());
    assert!(!EDITOR.with(|e| e.borrow().project.settings.post_process.taa));
    ok(editor_undo());
    editor_ack_save();
    // A change outside the undo timeline must survive a CSM-only restore.
    let external =
        format!("max_lights = 16\n{original}").replace("extra = 42", "extra = 72\ncount = 4");
    ok(partial(json!({"files":{(PATH):external}})));
    ok(editor_undo());
    let table: toml::Table = toml::from_slice(&file().unwrap()).unwrap();
    assert_eq!(table["artist"].as_str(), Some("A"));
    assert_eq!(table["max_lights"].as_integer(), Some(16));
    assert_eq!(table["sun_cascades"]["extra"].as_integer(), Some(72));
    assert!(table["sun_cascades"].get("count").is_none());
    assert_eq!(table["post_process"]["fog"].as_bool(), Some(true));
    assert_eq!(
        table["pak_groups"]["props"][0].as_str(),
        Some("/assets/props/")
    );
    ok(editor_redo());
    assert_eq!(sun()["value"]["count"], 4);
}

#[test]
fn csm_map_sync_local_conflicts_late_save_and_external_replacement() {
    open(None, false);
    count(4);
    let saved = file().unwrap();
    count(2);
    let expected = sun();
    ok(partial(json!({"committed_hashes":{(PATH):digest(&saved)}})));
    assert!(dirty());
    ok(partial(json!({"files":{(PATH):FOUR}})));
    ok(partial(
        json!({"updated_files":{(PATH):FOUR},"acknowledge_files":[PATH]}),
    ));
    assert_eq!(sun(), expected);
    assert!(dirty());
    let project = DirectoryProject::new("CSM editor");
    let mut full = bootstrap(&project, None);
    send(json!({
        "project_id":"other", "revision":"2", "editor_startup_scene":project.manifest.entry_scene,
        "read_only":false,"settings":full
    }));
    assert_eq!(editor_map_open(), -1);
    assert_eq!(sun(), expected);
    full["acknowledge_save"] = true.into();
    send(full.clone());
    assert_eq!(editor_sync_backend(), -1);
    assert_eq!(sun(), expected);
    editor_ack_save();
    ok(partial(json!({"files":{}})));
    assert_eq!(sun(), expected);
    assert_eq!(
        partial(json!({"updated_files":{(PATH):"[sun_cascades]\ncount = 3"}})),
        -1
    );
    assert_eq!(sun(), expected);
    ok(partial(json!({"updated_files":{(PATH):FOUR}})));
    assert!(!dirty());
    assert_eq!(sun()["value"]["count"], 4);
    assert_eq!(status()["undo"], false);
    assert_eq!(set(&expected["token"], two()), -1);
    send(full);
    ok(editor_sync_backend());
    assert_eq!(sun()["value"]["count"], 1);
    assert!(!dirty());
}
