use super::*;
use falx_editor::{
    DirectoryProject,
    service::{
        editor_changes::{EditorChanges, MapRequest},
        map_session::MapSession,
        volume::debug,
    },
};
use falx_runtime::{
    application::Application, fileloader::world_format::cell_codec::Purpose, foundation::WorldId,
};
use serde_json::{Value, json};

struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str) -> Self {
        let dir = crate::workspace_root()
            .join("build/verification/volume-system/T10")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn volume_atomic_save_reopen_invalid_revision_retains_last_good_version() {
    let root = crate::workspace_root();
    let fixture = Fixture::new("save");
    let dir = fixture.0.clone();
    let store = DiskWorkspaceStore::new(&dir).unwrap();
    for (rel, bytes) in DirectoryProject::new("volume").files {
        if !rel.starts_with(".falx/") {
            store.write_file_atomic(&rel, &bytes).unwrap();
        }
    }
    let srv = ProjectServer::open(root, dir.clone(), false).unwrap();
    let id = crate::native_project::project_id(&srv.project_root);
    let uid = AssetUid::deterministic("test", "forest");
    let path = "assets/forest.volume-type.toml";
    let save = |content: &str, hashes: &Value| {
        let payload = json!({"project_id":id,"writes":{(path):content},"base_hashes":hashes});
        srv.api_save_files(&serde_json::to_vec(&payload).unwrap())
    };
    let source = format!(
        r#"key = {{dynamic = "{uid}"}}
version = 1
[[fields]]
key = "density"
default = {{float = 0.1}}
min = 0.0
"#
    );
    let reply = save(&source, &json!({}));
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let doc = srv.api_document(Some(&format!("uid={uid}")));
    let opened: Value = serde_json::from_slice(&doc.body).unwrap();
    assert_eq!(opened["files"][path], source);
    let bad = source.replace("0.1", "-0.1");
    let rejected = save(&bad, &opened["file_hashes"]);
    let on_disk = store.read_file(path).unwrap();
    let diagnostic = String::from_utf8_lossy(&rejected.body);
    assert_eq!(rejected.status, 400, "{diagnostic}");
    assert!(diagnostic.contains("density"), "{diagnostic}");
    assert_eq!(on_disk, source.as_bytes());
    let version = srv.state.read().unwrap().revision.clone();
    let index = store.read_file(".falx/registry.json").unwrap();
    store.write_file_atomic(path, bad.as_bytes()).unwrap();
    assert_eq!(srv.api_rescan().status, 500);
    assert_eq!(srv.state.read().unwrap().revision, version);
    assert_eq!(store.read_file(".falx/registry.json").unwrap(), index);
    store
        .write_file_atomic(path, source.replace("0.1", "0.2").as_bytes())
        .unwrap();
    assert_eq!(srv.api_rescan().status, 200);
    assert_ne!(srv.state.read().unwrap().revision, version);
}

fn serve(srv: &ProjectServer, app: &mut Application, session: &mut MapSession) {
    while let Some(ticket) = session.next_fetch() {
        let request = HttpRequest {
            method: ticket.method.into(),
            path: ticket.path.clone(),
            target: ticket.path,
            query: None,
            headers: HashMap::new(),
            body: serde_json::to_vec(&ticket.body).unwrap(),
        };
        let RouteResult::Handled(reply) = srv.route(request) else {
            panic!("missing route")
        };
        assert_eq!(
            reply.status,
            200,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        session
            .accept(app, ticket.ticket, &reply.body, 640, 480)
            .unwrap();
    }
}

#[test]
fn volume_edit_repeated_level_geometry_is_read_only() {
    use falx_build::project::Source;
    use falx_runtime::{
        fileloader::ecs_asset::{Document, Record},
        residency::AssetLoadMode,
        scene::{
            Level, Volume, VolumeListener, VolumeProfileBinding, VolumeShape, VolumeShapeKind,
            components::{DisplayName, Hierarchy, LoadModeSpec, Pose},
        },
    };
    let fixture = Fixture::new("levels");
    let store = DiskWorkspaceStore::new(&fixture.0).unwrap();
    let project = DirectoryProject::new("levels");
    let map = project.active_scene;
    let path = project.active_scene_path().unwrap();
    for (rel, bytes) in project.files {
        if !rel.starts_with(".falx/") {
            store.write_file_atomic(&rel, &bytes).unwrap();
        }
    }
    let child = AssetUid([55; 16]);
    let row = |id: u32| {
        let mut r = Record::new(id);
        r.put(DisplayName {
            value: format!("row{id}"),
        });
        r.put(Hierarchy {
            parent: None,
            order: id,
        });
        r.put(Pose {
            translation: [id as f32, 0., 0.],
            rotation: [0.; 3],
            scale: [1.; 3],
        });
        r
    };
    let mut source = Source::<false>(Document::new("scene", map, "Main".into()));
    source.next_id = 4;
    for id in 1..=2 {
        let mut anchor = row(id);
        anchor.put(Level {
            scene: child,
            data_layers: vec![],
        });
        anchor.put(LoadModeSpec {
            mode: AssetLoadMode::AlwaysResident,
        });
        source.entities.push(anchor);
    }
    let profile = AssetUid([56; 16]);
    let profile_path = "assets/old.volume.toml";
    store
        .write_file_atomic(
            profile_path,
            format!("uid = \"{profile}\"\nversion = 1\ngroups = []\n").as_bytes(),
        )
        .unwrap();
    let mut global = row(3);
    global.put(Volume::default());
    global.put(VolumeProfileBinding {
        default_profile: Some(profile),
        ..Default::default()
    });
    let field = "falx.volume_profile_binding".to_string();
    let before = global.components[&field].clone();
    source.entities.push(global);
    store
        .write_file_atomic(&path, &source.to_toml_bytes().unwrap())
        .unwrap();
    let mut nested = Source::<false>(Document::new("scene", child, "Local".into()));
    let mut region = row(1);
    region.put(Volume::default());
    region.put(VolumeListener::default());
    region.put(VolumeShape {
        kind: VolumeShapeKind::Sphere,
        ..Default::default()
    });
    nested.entities.push(region);
    nested.next_id = 2;
    store
        .write_file_atomic("assets/local.scene.toml", &nested.to_toml_bytes().unwrap())
        .unwrap();
    let srv = ProjectServer::open(crate::workspace_root(), fixture.0.clone(), false).unwrap();
    let mut app = Application::default();
    let mut edit = MapSession::new(
        MapRequest {
            project_id: crate::native_project::project_id(srv.project_root()),
            revision: srv.state.read().unwrap().revision.clone(),
            map,
            platform: CookPlatform::Pc,
            purpose: Purpose::Edit,
            patches: vec![],
        },
        None,
    )
    .unwrap();
    serve(&srv, &mut app, &mut edit);
    app.simulate(0.016).unwrap();
    let geometry = |app: &mut Application| {
        debug::execute(
            app,
            1,
            None,
            serde_json::from_value(json!({"op":"geometry","paths":[[1,1],[2,1]]})).unwrap(),
        )
        .unwrap()
    };
    assert!(geometry(&mut app)[0]["error"].is_string());
    assert!(edit.next_fetch().is_none());
    assert!(edit.demand(child, ResourceKind::Scene).unwrap());
    serve(&srv, &mut app, &mut edit);
    app.simulate(0.016).unwrap();
    let shapes = geometry(&mut app);
    assert_eq!(shapes[0]["shape"]["center"][0], 2.0, "{shapes}");
    assert_eq!(shapes[1]["shape"]["center"][0], 3.0, "{shapes}");
    assert_ne!(shapes[0]["entity"], shapes[1]["entity"]);
    assert!(edit.next_fetch().is_none());

    // Undoing a saved creation removes the profile and its binding together.
    // A subsequent Level cook must not reconstruct the parent from disk.
    use falx_runtime::gameplay::{PlayConfig, WORLD_PLAY};
    let mut base = edit.base().clone();
    base.purpose = Purpose::Play;
    base.patches
        .push(falx_editor::service::editor_changes::Patch {
            path: vec![3],
            change: 1,
            before: Some([(field.clone(), Some(before))].into()),
            after: Some([(field, None)].into()),
        });
    let mut pending = falx_editor::service::volume::Pending::default();
    pending.deleted.insert(profile_path.into());
    let mut play = MapSession::with_volumes(
        base,
        Some(PlayConfig {
            world_id: WORLD_PLAY,
            scenes: [("local".into(), child)].into(),
            ..Default::default()
        }),
        pending,
    )
    .unwrap();
    serve(&srv, &mut app, &mut play);
    play.require_map(child).unwrap();
    serve(&srv, &mut app, &mut play);
    app.simulate(0.016).unwrap();
    assert!(
        app.worlds[&WORLD_PLAY]
            .resolve_instance_path(&[2, 1])
            .is_some()
    );
    play.stop(&mut app);
}

#[test]
fn volume_map_unsaved_profile_play_isolated_preview_gesture_and_save() {
    use falx_editor::Editor;
    use falx_runtime::{
        gameplay::{PlayConfig, WORLD_PLAY},
        volume::VolumeTarget,
    };
    let fixture = Fixture::new("play");
    let store = DiskWorkspaceStore::new(&fixture.0).unwrap();
    let mut editor = Editor::new(DirectoryProject::new("volumes"));
    editor.acknowledge_save();
    for (path, bytes) in &editor.project.files {
        if !path.starts_with(".falx/") {
            store.write_file_atomic(path, bytes).unwrap();
        }
    }
    let srv = ProjectServer::open(crate::workspace_root(), fixture.0.clone(), false).unwrap();
    let main = WorldId(1);
    let map = editor.project.active_scene;
    let scene_path = editor.project.active_scene_path().unwrap();
    let original = store.read_file(&scene_path).unwrap();
    let base = MapRequest {
        project_id: crate::native_project::project_id(srv.project_root()),
        revision: srv.state.read().unwrap().revision.clone(),
        map,
        platform: CookPlatform::Pc,
        purpose: Purpose::Edit,
        patches: vec![],
    };
    let mut app = Application::default();
    let mut edit = MapSession::new(base.clone(), None).unwrap();
    serve(&srv, &mut app, &mut edit);
    let instance = app.worlds[&main].instance_id;
    let mut tx = EditorChanges::attach(&app, main, base.clone(), false).unwrap();
    let uid = AssetUid([98; 16]);
    let path = "assets/morning.volume.toml";
    let prepare = |tx: &EditorChanges, ed: &Editor, cmd: Value| {
        let mut input = tx.volume_context(ed).unwrap();
        input["command"] = cmd;
        let reply = srv.api_volume(&serde_json::to_vec(&input).unwrap());
        assert_eq!(
            reply.status,
            200,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        serde_json::from_slice::<Value>(&reply.body).unwrap()["result"].take()
    };
    let apply =
        |tx: &mut EditorChanges, ed: &mut Editor, app: &mut Application, cmd: Value, commit| {
            let reply = prepare(tx, ed, cmd);
            tx.volume_edit(
                app,
                ed,
                serde_json::from_value(reply["changes"].clone()).unwrap(),
                serde_json::from_value(reply["scene"].clone()).unwrap(),
                commit,
            )
            .unwrap();
        };
    let catalog = prepare(&tx, &editor, json!({"op":"catalog"}));
    assert!(catalog["groups"].as_array().unwrap().len() >= 3);
    apply(
        &mut tx,
        &mut editor,
        &mut app,
        json!({"op":"write","edits":[{"create":true,"path":path,
        "source":{"profile":{"uid":uid,"version":1,"groups":[{"id":"post_process",
        "type_key":{"native":"engine.post_process"},"version":1,
        "fields":[{"key":"fog_density","enabled":true,"source":{"constant":{"float":0.019}}}]}]}}}],
        "scene":{"path":[1],"components":{"falx.volume":{},"falx.volume_profile_binding":{"default_profile":uid},
        "falx.environment_settings":{"hour":8.0,"paused":true}}}}),
        true,
    );
    assert_eq!(tx.undo_len(), 1);
    for (weight, commit) in [(0.4, false), (0.8, false), (1.0, true)] {
        apply(
            &mut tx,
            &mut editor,
            &mut app,
            json!({"op":"write","scene":{"path":[1],
            "components":{"falx.volume":{"weight":weight,"priority":2}}}}),
            commit,
        );
    }
    assert_eq!(tx.undo_len(), 2);
    tx.history(&mut app, Some(&mut editor), false).unwrap();
    tx.history(&mut app, Some(&mut editor), true).unwrap();
    debug::execute(
        &mut app,
        1,
        None,
        serde_json::from_value(json!({"op":"preview","hour":15.5})).unwrap(),
    )
    .unwrap();
    app.simulate(1.).unwrap();
    let mut play = MapSession::with_volumes(
        tx.play_request().unwrap(),
        Some(PlayConfig {
            world_id: WORLD_PLAY,
            ..Default::default()
        }),
        editor.pending_volumes().unwrap(),
    )
    .unwrap();
    serve(&srv, &mut app, &mut play);
    app.simulate(0.).unwrap();
    let v = app.worlds[&WORLD_PLAY].volumes();
    assert_eq!(v.hour(), 8.);
    let fog = v
        .table()
        .unwrap()
        .slot::<f32>("post_process", "fog_density")
        .unwrap();
    assert_eq!(v.read(VolumeTarget::World, fog), Some(0.019));
    play.stop(&mut app);
    assert_eq!(app.worlds[&main].instance_id, instance);
    assert_eq!(app.worlds[&main].volumes().hour(), 15.5);
    assert!(tx.dirty() && editor.dirty() && tx.undo_len() == 2);
    assert!(!store.exists(path));
    assert_eq!(store.read_file(&scene_path).unwrap(), original);
    let files = editor.pending_volumes().unwrap().files;
    let reply = srv.api_save_files(
        &serde_json::to_vec(&json!({"project_id":base.project_id,
        "base_hashes":{},"writes":files,"volume_map":tx.volume_context(&editor).unwrap()}))
        .unwrap(),
    );
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    tx.rebase(&app, srv.state.read().unwrap().revision.clone())
        .unwrap();
    let reply = srv.api_save_map(&serde_json::to_vec(&tx.freeze(&app).unwrap()).unwrap());
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let published: Value = serde_json::from_slice(&reply.body).unwrap();
    assert!(published["published"].is_object(), "{published}");
    let doc =
        falx_build::project::SceneToml::parse(&scene_path, &store.read_file(&scene_path).unwrap())
            .unwrap();
    assert!(doc.referenced_uids().contains(&uid));
    editor.acknowledge_save();
    tx.acknowledge(&mut app, &serde_json::from_value(published).unwrap())
        .unwrap();
    tx.history(&mut app, Some(&mut editor), false).unwrap();
    tx.history(&mut app, Some(&mut editor), false).unwrap();
    assert!(editor.pending_volumes().unwrap().deleted.contains(path));
    let catalog = prepare(&tx, &editor, json!({"op":"catalog"}));
    assert!(catalog["assets"].as_array().unwrap().is_empty());
    tx.history(&mut app, Some(&mut editor), true).unwrap();
    assert!(editor.pending_volumes().unwrap().is_empty());
    assert_eq!(
        prepare(&tx, &editor, json!({"op":"read","uid":uid}))["path"],
        path
    );
}
