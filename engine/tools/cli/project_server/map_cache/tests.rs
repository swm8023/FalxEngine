use super::*;
use falx_build::project::Source;
use falx_runtime::fileloader::world_format::cell_codec::MapEntry;
use falx_runtime::fileloader::world_format::columns;
use falx_runtime::{
    fileloader::{ecs_asset::Document, uid::builtin_uids, world_format::WorldPartitionSettings},
    scene::components::{DisplayName, Hierarchy, MeshRendererSpec, Pose},
};
use serde_json::json;
use std::fs;

pub(super) fn row(id: u32, x: f32) -> Record {
    let mut r = Record::new(id);
    r.put(DisplayName {
        value: format!("house{id}"),
    });
    r.put(Hierarchy {
        parent: None,
        order: id,
    });
    r.put(Pose {
        translation: [x, 0., 0.],
        rotation: [0.; 3],
        scale: [1.; 3],
    });
    r.put(
        serde_json::from_value::<MeshRendererSpec>(json!({"mesh":builtin_uids::cube_mesh()}))
            .unwrap(),
    );
    r
}

pub(super) fn request(
    server: &ProjectServer,
    method: &str,
    path: &str,
    body: serde_json::Value,
) -> HttpResponse {
    let req = HttpRequest {
        method: method.into(),
        path: path.into(),
        target: path.into(),
        query: None,
        headers: HashMap::new(),
        body: serde_json::to_vec(&body).unwrap(),
    };
    let RouteResult::Handled(response) = server.route(req) else {
        panic!("missing {path}")
    };
    response
}
pub(super) fn open(
    server: &ProjectServer,
    purpose: Purpose,
    delta: Vec<Record>,
) -> serde_json::Value {
    open_on(server, CookPlatform::Pc, purpose, delta)
}

pub(super) fn open_on(
    server: &ProjectServer,
    platform: CookPlatform,
    purpose: Purpose,
    delta: Vec<Record>,
) -> serde_json::Value {
    let state = server.state.read().unwrap();
    let body = json!({"project_id":crate::native_project::project_id(server.project_root()),"revision":state.revision,"map":state.startup_scene(),"platform":platform,"purpose":purpose,"upsert":delta});
    drop(state);
    let response = request(server, "POST", "/api/project/map", body);
    assert_eq!(
        response.status,
        200,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    serde_json::from_slice(&response.body).unwrap()
}
pub(super) fn fetch(server: &ProjectServer, v: &serde_json::Value, id: AssetUid) -> Vec<u8> {
    let path = format!("/api/project/map/{}/{id}", v["version"].as_str().unwrap());
    let resp = request(server, "GET", &path, json!(null));
    assert_eq!(
        resp.status,
        200,
        "{path}: {}",
        String::from_utf8_lossy(&resp.body)
    );
    assert!(
        resp.headers
            .iter()
            .any(|(k, v)| k == "Cache-Control" && v == "no-store")
    );
    resp.body
}

#[test]
fn editor_sparse_save_route_requires_a_valid_base() {
    let dir = super::super::tests::create_temp_project("edit-save");
    let server = ProjectServer::open(dir.clone(), dir.clone(), false).unwrap();
    let reply = request(&server, "PUT", "/api/project/map", json!({}));
    assert_eq!(reply.status, 400);
    let readonly = ProjectServer::open(dir.clone(), dir.clone(), true).unwrap();
    assert_eq!(
        request(&readonly, "PUT", "/api/project/map", json!({})).status,
        403
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn model_edit_rebuilds_only_its_cells_and_invalidates_play() {
    use falx_build::mesh_source::{encode_model, model_path};
    let dir = super::super::tests::create_temp_project("model-cache");
    let server = ProjectServer::open(dir.clone(), dir.clone(), false).unwrap();
    let (map, path, mut model) = {
        let state = server.state.read().unwrap();
        let id = state.startup_scene();
        (
            id,
            state.registry.get(id).unwrap().source_file.clone(),
            state
                .registry
                .model(builtin_uids::cube_mesh())
                .unwrap()
                .clone(),
        )
    };
    let mut source = Source::<false>(Document::new("scene", map, "Map".into()));
    source.next_id = 3;
    source.world_partition = Some(WorldPartitionSettings {
        enabled: true,
        ..Default::default()
    });
    let mut other = row(2, 500.);
    let mut spec = other.require::<MeshRendererSpec>().unwrap();
    spec.mesh = builtin_uids::sphere_mesh();
    other.put(spec);
    model.uid = AssetUid::generate(2026, 12);
    let mut first = row(1, 1.);
    let mut renderer = first.require::<MeshRendererSpec>().unwrap();
    renderer.mesh = model.uid;
    first.put(renderer);
    server
        .store
        .write_file_atomic(&model_path(model.uid), &encode_model(&model).unwrap())
        .unwrap();
    source.entities = vec![first, other];
    let original = source.to_toml_bytes().unwrap();
    server.store.write_file_atomic(&path, &original).unwrap();
    assert_eq!(server.api_rescan().status, 200);
    let prior = open(&server, Purpose::Edit, vec![]);
    let play = open(&server, Purpose::Play, vec![]);
    let revision = server.state.read().unwrap().revision.clone();
    let asset = model_path(model.uid);
    let hash = digest(&server.store.read_file(&asset).unwrap());
    model.slots[0].display_name.push_str(" renamed");
    let body = json!({
        "project_id": crate::native_project::project_id(server.project_root()),
        "base_hashes": { (asset.clone()): hash },
        "writes": { (asset): String::from_utf8(encode_model(&model).unwrap()).unwrap() }
    });
    let save = request(&server, "PUT", "/api/project/files", body.clone());
    assert_eq!(save.status, 200, "{}", String::from_utf8_lossy(&save.body));
    assert_eq!(
        request(&server, "PUT", "/api/project/files", body).status,
        409
    );
    assert_ne!(server.state.read().unwrap().revision, revision);
    let updated = open(&server, Purpose::Edit, vec![]);
    assert_ne!(updated["version"], prior["version"]);
    assert_eq!(updated["encoded"], 1);
    assert_eq!(open(&server, Purpose::Edit, vec![])["hit"], true);
    let updated_play = open(&server, Purpose::Play, vec![]);
    assert_ne!(updated_play["version"], play["version"]);
    assert_eq!(updated_play["encoded"], 1);
    assert_eq!(server.store.read_file(&path).unwrap(), original);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn map_versions_isolate_play_incremental_and_repair() {
    let dir = super::super::tests::create_temp_project("map-cache");
    let server = Arc::new(ProjectServer::open(dir.clone(), dir.clone(), false).unwrap());
    let (map, path) = {
        let state = server.state.read().unwrap();
        let id = state.startup_scene();
        (id, state.registry.get(id).unwrap().source_file.clone())
    };
    let mut source = Source::<false>(Document::new("scene", map, "Map".into()));
    source.next_id = 10;
    source.world_partition = Some(WorldPartitionSettings {
        enabled: true,
        ..Default::default()
    });
    source.entities = vec![row(1, 1.), row(2, 20.), row(3, 200.), row(4, 500.)];
    let save = |src: &Source<false>| {
        server
            .store
            .write_file_atomic(&path, &src.to_toml_bytes().unwrap())
            .unwrap();
        assert_eq!(server.api_rescan().status, 200);
    };
    save(&source);
    let manifest = world_manifest_uid_for_scene(map);
    let read = |v: &serde_json::Value| MapEntry::decode(&fetch(&server, v, manifest)).unwrap();
    let cold = open(&server, Purpose::Edit, vec![]);
    assert_eq!(cold["encoded"], 4);
    assert_eq!(cold["next_id"], 10);
    assert_eq!(cold["next_order"], 5);
    let old = read(&cold);
    network_pair(&server, &cold, manifest);
    assert_eq!(old.manifest.cells.len(), 3);
    let warm = open(&server, Purpose::Edit, vec![]);
    assert_eq!(warm["version"], cold["version"]);
    assert_eq!(warm["hit"], true);
    assert_eq!(warm["next_id"], 10);
    assert_eq!(warm["next_order"], 5);
    let reopened = ProjectServer::open(dir.clone(), dir.clone(), false).unwrap();
    assert_eq!(open(&reopened, Purpose::Edit, vec![])["hit"], true);
    source.entities[0] = row(1, 4.);
    save(&source);
    let local = open(&server, Purpose::Edit, vec![]);
    assert_eq!(local["encoded"], 1);
    source.entities[0] = row(1, 220.);
    save(&source);
    let moved = open(&server, Purpose::Edit, vec![]);
    assert_eq!(moved["encoded"], 2);
    let moved_entry = read(&moved);
    assert_eq!(
        old.hashes
            .iter()
            .filter(|(id, hash)| moved_entry.hashes.get(id) != Some(*hash))
            .count(),
        3
    );
    source
        .world_partition
        .as_mut()
        .unwrap()
        .default_entity_range = 200.;
    save(&source);
    let global = open(&server, Purpose::Edit, vec![]);
    // The range change rebuckets both spatial Cells. Cell 0 is unchanged.
    assert_eq!(global["encoded"], 2);
    let root = moved_entry.manifest.persistent_cell;
    assert_eq!(read(&global).hashes[&root], moved_entry.hashes[&root]);
    let before = server.store.read_file(&path).unwrap();
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| open(&server, Purpose::Play, vec![row(1, 11.)]));
        let b = s.spawn(|| open(&server, Purpose::Play, vec![row(1, 23.)]));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a["version"], b["version"]);
    for (play, x) in [(&a, 11.), (&b, 23.)] {
        let entry = read(play);
        let uid = entry
            .manifest
            .cells
            .iter()
            .find(|s| s.cell_coord[0] == 0)
            .unwrap()
            .cell_uid;
        let bytes = fetch(&server, play, uid);
        let raw = decompress_fcook_if_zstd(&bytes).unwrap();
        let decoded = entry
            .decode_cell_v8(uid, &raw, &columns::scene_registry().unwrap())
            .unwrap();
        assert_eq!(
            decoded
                .shared
                .iter()
                .find(|b| b.key == "models")
                .unwrap()
                .rows,
            1
        );
        let batch = decoded.batches.iter().find(|b| b.ids.contains(&1)).unwrap();
        let row = batch.ids.iter().position(|&id| id == 1).unwrap();
        let pose = batch
            .columns
            .iter()
            .find(|c| c.key == "falx.transform")
            .unwrap();
        assert_eq!(pose.read_fixed::<Pose>().unwrap()[row].translation[0], x);
    }
    assert_eq!(server.store.read_file(&path).unwrap(), before);
    assert_eq!(
        open(&server, Purpose::Edit, vec![])["version"],
        global["version"]
    );
    let entry = read(&global);
    let uid = entry.manifest.cells[0].cell_uid;
    let original = fetch(&server, &global, uid);
    let object = server.maps.object_path(&entry.hashes[&uid]);
    server.store.remove_file(&object).unwrap();
    assert_eq!(fetch(&server, &global, uid), original);
    let release = open(&server, Purpose::Release, vec![]);
    let cooked = server.get_or_cook_fcook(CookPlatform::Pc, uid).unwrap();
    read(&release)
        .prepare_cell_v8(
            uid,
            &decompress_fcook_if_zstd(&cooked.bytes).unwrap(),
            &columns::scene_registry().unwrap(),
        )
        .unwrap();
    assert!(
        server
            .get_or_cook_fcook(CookPlatform::Pc, AssetUid::generate(42, 8))
            .is_err()
    );
    let readonly = ProjectServer::open(dir.clone(), dir.clone(), true).unwrap();
    let readonly_open = open(&readonly, Purpose::Edit, vec![]);
    assert_eq!(
        read(&global).manifest,
        MapEntry::decode(&fetch(&readonly, &readonly_open, manifest))
            .unwrap()
            .manifest
    );
    assert!(
        readonly
            .maps
            .transient
            .exists(&readonly.maps.object_path(&entry.hashes[&uid]))
    );
    let reject = request(
        &readonly,
        "POST",
        "/api/project/map",
        json!({"project_id":crate::native_project::project_id(readonly.project_root()),"revision":readonly.state.read().unwrap().revision,"map":map,"platform":"pc","purpose":"play","upsert":[row(1,3.)]}),
    );
    assert_eq!(reject.status, 403);
    let current = server.maps.head_path(map, CookPlatform::Pc, Purpose::Edit);
    let formal = server.store.read_file(&current).unwrap();
    source.entities[0] = row(1, 27.);
    save(&source);
    let versions = dir.join(server.maps.root()).join("versions");
    let backup = dir.join(server.maps.root()).join("versions-backup");
    fs::rename(&versions, &backup).unwrap();
    fs::write(&versions, b"block publication").unwrap();
    let body = json!({"project_id":crate::native_project::project_id(server.project_root()),"revision":server.state.read().unwrap().revision,"map":map,"platform":"pc","purpose":"edit"});
    assert_eq!(
        request(&server, "POST", "/api/project/map", body).status,
        500
    );
    assert_eq!(server.store.read_file(&current).unwrap(), formal);
    fs::remove_file(versions.clone()).unwrap();
    fs::rename(backup, versions).unwrap();
    assert_eq!(fetch(&server, &global, uid), original);
    let retry = open(&server, Purpose::Edit, vec![]);
    assert_ne!(retry["version"], global["version"]);
    eprintln!(
        "source={} cold={cold} warm={warm} local={local} moved={moved} global={global} play={a},{b} retry={retry} repaired={uid} hash={}",
        digest(&before),
        entry.hashes[&uid]
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn map_route_rejects_stale_project() {
    let dir = super::super::tests::create_temp_project("map-route");
    let server = ProjectServer::open(dir.clone(), dir.clone(), false).unwrap();
    let path = "/api/project/map";
    let request=HttpRequest{method:"POST".into(),path:path.into(),target:path.into(),query:None,headers:HashMap::new(),
        body:serde_json::to_vec(&serde_json::json!({"project_id":"stale","revision":"old","map":server.state.read().unwrap().startup_scene(),"platform":"pc","purpose":"edit"})).unwrap()};
    let RouteResult::Handled(response) = server.route(request) else {
        panic!("missing map route")
    };
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(response.status, 409);
}

/// Trace the actual object paths delivered to the HTTP router. Getting the
/// selection inputs for this Cell must not require another request.
pub(super) fn network_pair(
    server: &Arc<ProjectServer>,
    receipt: &serde_json::Value,
    manifest: AssetUid,
) {
    use falx_runtime::platform::http_server::StaticServer;
    let http = StaticServer::bind_addr("127.0.0.1", 0, server.project_root()).unwrap();
    let addr = http.address();
    let shutdown = http.shutdown_handle();
    let service = server.clone();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let trace = requests.clone();
    let worker = std::thread::spawn(move || {
        http.run_router(move |req| {
            trace.lock().unwrap().push(req.path.clone());
            service.route(req)
        })
    });
    let get = |uid| {
        let path = format!(
            "/api/project/map/{}/{uid}",
            receipt["version"].as_str().unwrap()
        );
        let (headers, data) = super::super::tests::http_req(
            addr,
            &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        );
        assert!(
            headers.starts_with("HTTP/1.1 200")
                && headers.to_lowercase().contains("cache-control: no-store"),
            "{headers}"
        );
        data
    };
    let directory = get(manifest);
    let entry = MapEntry::decode(&directory).unwrap();
    let uid = entry
        .manifest
        .cells
        .first()
        .map_or(entry.manifest.persistent_cell, |d| d.cell_uid);
    let bytes = get(uid);
    shutdown.stop();
    worker.join().unwrap().unwrap();
    {
        let raw = decompress_fcook_if_zstd(&bytes).unwrap();
        let registry = columns::scene_registry().unwrap();
        entry.prepare_cell_v8(uid, &raw, &registry).unwrap();
        assert!(
            entry
                .decode_cell_v8(uid, &raw, &registry)
                .unwrap()
                .dependencies
                .iter()
                .any(|d| d.uid == builtin_uids::cube_mesh())
        );
    }
    let trace = requests.lock().unwrap();
    assert_eq!(trace.len(), 2);
    eprintln!("HTTP reads={trace:?} objects={:?}", entry.hashes);
}

use falx_editor::service::editor_changes::EditorChanges;
use falx_runtime::{
    application::Application,
    foundation::WorldId,
    scene::{World, streaming::edit_residency::ResidenceAction},
};

#[test]
fn editor_drag_reopen_conflict_and_publish_retry() {
    let dir = super::super::tests::create_temp_project("editor-transactions");
    let connect = || ProjectServer::open(dir.clone(), dir.clone(), false).unwrap();
    let server = connect();
    let map = server.state.read().unwrap().startup_scene();
    let path = server
        .state
        .read()
        .unwrap()
        .registry
        .get(map)
        .unwrap()
        .source_file
        .clone();
    let mut doc = Source::<false>(Document::new("scene", map, "Map".into()));
    doc.next_id = 8;
    doc.world_partition = Some(WorldPartitionSettings {
        enabled: true,
        ..Default::default()
    });
    doc.entities = vec![row(1, 1.), row(2, 600.)];
    server
        .store
        .write_file_atomic(&path, &doc.to_toml_bytes().unwrap())
        .unwrap();
    assert_eq!(server.api_rescan().status, 200);
    let read = || SceneToml::parse(&path, &server.store.read_file(&path).unwrap()).unwrap();
    let original = read();
    let formal = open(&server, Purpose::Edit, vec![]);
    let mut app = Application::default();
    let id = WorldId(1);
    let mut world = World::new(id);
    world.set_root_scene_uid(map);
    // The edit World has only one transform, no copy of the Mesh or distant row.
    let e = world
        .ecs
        .spawn(original.entities[0].require::<Pose>().unwrap())
        .id();
    world.source_id_to_entity.insert(1, e);
    app.worlds.insert(id, world);
    let base = MapRequest {
        project_id: crate::native_project::project_id(server.project_root()),
        revision: server.state.read().unwrap().revision.clone(),
        map,
        platform: CookPlatform::Pc,
        purpose: Purpose::Edit,
        patches: vec![],
    };
    let mut tx = EditorChanges::attach(&app, id, base, false).unwrap();
    let pos = |x| Pose {
        translation: [x, 0., 0.],
        ..Default::default()
    };
    let drain = |app: &mut Application| app.worlds.get_mut(&id).unwrap().take_residence_edits();
    tx.transform(&mut app, vec![1], pos(7.), false).unwrap();
    tx.cancel(&mut app).unwrap();
    assert!(!tx.dirty());
    assert_eq!(drain(&mut app)[1].action, ResidenceAction::Restore);
    tx.transform(&mut app, vec![1], pos(4.), false).unwrap();
    tx.transform(&mut app, vec![1], pos(1.), true).unwrap();
    assert!(!tx.dirty());
    assert_eq!(drain(&mut app).len(), 2);
    let cooks = || server.maps.calls.load(std::sync::atomic::Ordering::Relaxed);
    let before = cooks();
    for n in 1..=100 {
        tx.transform(&mut app, vec![1], pos(1. + n as f32 * 3.), false)
            .unwrap();
    }
    tx.transform(&mut app, vec![1], pos(301.), true).unwrap();
    assert_eq!(tx.undo_len(), 1);
    assert_eq!(cooks() - before, 0);
    assert_eq!(drain(&mut app).len(), 1);
    assert_eq!(app.worlds[&id].source_id_to_entity[&1], e);
    let save = |r: &MapRequest| request(&server, "PUT", "/api/project/map", json!(r));
    let ack = |r: &MapRequest| -> SaveReply {
        let resp = save(r);
        assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
        serde_json::from_slice(&resp.body).unwrap()
    };
    let frozen = tx.freeze(&app).unwrap();
    assert_eq!(frozen.patches.len(), 1);
    assert_eq!(frozen.patches[0].after.as_ref().unwrap().len(), 1);
    fs::write(dir.join("cameras.json"), b"{}").unwrap();
    assert_eq!(server.api_rescan().status, 200);
    assert_eq!(save(&frozen).status, 409);
    tx.rejected(&mut app, &frozen.ticket().unwrap()).unwrap();
    assert!(tx.dirty() && tx.undo_len() == 1);
    tx.rebase(&app, server.state.read().unwrap().revision.clone())
        .unwrap();
    let frozen = tx.freeze(&app).unwrap();
    assert_eq!(read().entities, original.entities);
    tx.transform(&mut app, vec![1], pos(401.), true).unwrap();
    let again = drain(&mut app);
    assert!(again[0].change > frozen.patches[0].change);
    let versions = dir.join(server.maps.root()).join("versions");
    let backup = dir.join(server.maps.root()).join("backup");
    fs::rename(&versions, &backup).unwrap();
    fs::write(&versions, b"block publication").unwrap();
    let failed = ack(&frozen);
    assert!(failed.build_error.is_some());
    assert!(tx.acknowledge(&mut app, &failed).is_err());
    assert!(tx.dirty() && drain(&mut app).is_empty());
    assert_eq!(read().entities[0].require::<Pose>().unwrap(), pos(301.));
    let head = server.maps.head_path(map, CookPlatform::Pc, Purpose::Edit);
    assert_eq!(
        server.store.read_file(&head).unwrap(),
        formal["version"].as_str().unwrap().as_bytes()
    );
    fs::remove_file(&versions).unwrap();
    fs::rename(backup, versions).unwrap();
    let reply = ack(&tx.freeze(&app).unwrap());
    assert_eq!(reply.revision, failed.revision);
    tx.acknowledge(&mut app, &reply).unwrap();
    assert!(tx.dirty() && drain(&mut app).is_empty());
    let newer = tx.freeze(&app).unwrap();
    let reply = ack(&newer);
    tx.acknowledge(&mut app, &reply).unwrap();
    assert!(!tx.dirty());
    assert_eq!(tx.pending_returns(), 1);
    let returned = drain(&mut app);
    assert_eq!(returned.len(), 1);
    assert!(matches!(
        returned[0].action,
        ResidenceAction::Saved { cell: Some(_) }
    ));
    assert_eq!(returned[0].change, again[0].change);
    assert_eq!(save(&frozen).status, 409);
    let reopened = connect();
    assert_eq!(reopened.state.read().unwrap().revision, reply.revision);
    assert_eq!(
        open(&reopened, Purpose::Edit, vec![])["version"],
        reply.published.unwrap().version
    );
    let mut expected = original.entities.clone();
    expected[0].put(pos(401.));
    assert_eq!(read().entities, expected);
    tx.undo(&mut app).unwrap();
    assert_eq!(*app.worlds[&id].ecs.get::<Pose>(e).unwrap(), pos(301.));
    tx.redo(&mut app).unwrap();
    assert!(!tx.dirty());
    fs::remove_dir_all(dir).unwrap();
}
