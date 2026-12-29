use super::tests::{fetch, open, request, row};
use super::*;
use falx_build::project::Source;
use falx_editor::service::{
    editor_changes::EditorChanges, map_session::MapSession, world_events::PollHierarchy,
};
use falx_runtime::{
    application::Application,
    fileloader::{ecs_asset::Document, world_format::cell_codec::MapEntry},
    foundation::WorldId,
    gameplay::{PlayConfig, WORLD_PLAY},
    scene::Pose,
};
use std::fs;

struct Switch(&'static str);
impl falx_runtime::gameplay::GameplayHost for Switch {
    fn on_start(
        &mut self,
        ctx: &mut falx_runtime::gameplay::GameplayContext<'_>,
    ) -> falx_runtime::foundation::Result<()> {
        ctx.instance
            .set("visits", falx_runtime::gameplay::GameplayValue::Int(1));
        ctx.load_scene(self.0);
        Ok(())
    }
    fn on_stop(
        &mut self,
        ctx: &mut falx_runtime::gameplay::GameplayContext<'_>,
    ) -> falx_runtime::foundation::Result<()> {
        ctx.instance
            .set("stopped", falx_runtime::gameplay::GameplayValue::Bool(true));
        Ok(())
    }
}

fn serve(server: &ProjectServer, app: &mut Application, session: &mut MapSession) -> Vec<String> {
    let mut paths = vec![];
    while let Some(io) = session.next_fetch() {
        let response = request(server, io.method, &io.path, io.body);
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        paths.push(io.path);
        session
            .accept(app, io.ticket, &response.body, 640, 480)
            .unwrap();
    }
    paths
}

#[test]
fn save_validates_new_demand_while_a_replacement_is_in_flight() {
    use falx_runtime::{
        fileloader::world_format::WorldPartitionSettings, scene::components::DisplayName,
    };
    let dir = super::super::tests::create_temp_project("save-demand");
    let server = ProjectServer::open(dir.clone(), dir.clone(), false).unwrap();
    let (map, path) = {
        let state = server.state.read().unwrap();
        let map = state.startup_scene();
        (map, state.registry.get(map).unwrap().source_file.clone())
    };
    let mut doc = Source::<false>(Document::new("scene", map, "Two cells".into()));
    doc.world_partition = Some(WorldPartitionSettings {
        enabled: true,
        ..Default::default()
    });
    doc.next_id = 3;
    doc.entities = vec![row(1, 1.), row(2, 500.)];
    server
        .store
        .write_file_atomic(&path, &doc.to_toml_bytes().unwrap())
        .unwrap();
    assert_eq!(server.api_rescan().status, 200);
    let mut edit = MapRequest {
        project_id: crate::native_project::project_id(server.project_root()),
        revision: server.state.read().unwrap().revision.clone(),
        map,
        platform: CookPlatform::Pc,
        purpose: Purpose::Edit,
        patches: vec![],
    };
    let mut session = MapSession::new(edit.clone(), None).unwrap();
    let mut app = Application::default();
    serve(&server, &mut app, &mut session);
    let original = session.version(map).unwrap().to_owned();
    for mut record in doc.entities.clone() {
        let name = |r: &Record| {
            BTreeMap::from([(
                "falx.name".to_owned(),
                Some(r.components["falx.name"].clone()),
            )])
        };
        let before = Some(name(&record));
        record.put(DisplayName {
            value: format!("new{}", record.id),
        });
        edit.patches.push(Patch {
            path: vec![record.id],
            change: 1,
            before,
            after: Some(name(&record)),
        });
    }
    let response = request(&server, "PUT", "/api/project/map", serde_json::json!(edit));
    let reply: SaveReply = serde_json::from_slice(&response.body).unwrap();
    let p = reply.published.as_ref().unwrap();
    let a = p.cells[&1].unwrap();
    let b = p.cells[&2].unwrap();
    assert_ne!(a, b);
    assert!(session.demand(a, ResourceKind::Cell).unwrap());
    serve(&server, &mut app, &mut session);
    session.publication(&reply, p).unwrap();
    let entry = session.next_fetch().unwrap();
    let bytes = request(&server, entry.method, &entry.path, entry.body).body;
    session
        .accept(&mut app, entry.ticket, &bytes, 640, 480)
        .unwrap();
    let replacement = session.next_fetch().unwrap();
    assert!(replacement.path.ends_with(&a.to_string()));
    assert!(session.demand(b, ResourceKind::Cell).unwrap());
    let late = session.next_fetch().unwrap();
    let old = request(&server, late.method, &late.path, late.body).body;
    let bytes = request(
        &server,
        replacement.method,
        &replacement.path,
        replacement.body,
    )
    .body;
    session
        .accept(&mut app, replacement.ticket, &bytes, 640, 480)
        .unwrap();
    let current = session.version(map).unwrap().to_owned();
    let reads = serve(&server, &mut app, &mut session);
    fs::remove_dir_all(dir).unwrap();
    assert_eq!(current, original);
    assert_eq!(reads, [format!("/api/project/map/{}/{b}", p.version)]);
    assert_eq!(session.take_publication().unwrap().ticket, reply.ticket);
    assert!(
        session
            .accept(&mut app, late.ticket, &old, 640, 480)
            .is_err()
    );
    assert_eq!(session.version(map), Some(p.version.as_str()));
}

#[test]
fn map_session_saves_to_a_cold_cell_then_mounts_the_new_revision() {
    use falx_runtime::{
        fileloader::{uid::builtin_uids, world_format::WorldPartitionSettings},
        scene::{CellMembership, MeshDescriptors, MeshRenderer},
    };
    let dir = super::super::tests::create_temp_project("map-streaming-commit");
    let server = ProjectServer::open(dir.clone(), dir.clone(), false).unwrap();
    let (map, path) = {
        let s = server.state.read().unwrap();
        let map = s.startup_scene();
        (map, s.registry.get(map).unwrap().source_file.clone())
    };
    let mut doc = Source::<false>(Document::new("scene", map, "District".into()));
    let settings = server.api_document(Some("root=1"));
    assert_eq!(settings.status, 200);
    let settings: serde_json::Value = serde_json::from_slice(&settings.body).unwrap();
    let files = settings["files"].as_object().unwrap();
    assert!(files.contains_key("project.toml") && !files.contains_key(&path));
    assert_eq!(
        server.api_document(Some("root=1&revision=stale")).status,
        409
    );
    assert_eq!(server.api_document(Some("root=1&uid=invalid")).status, 400);
    assert_eq!(server.api_document(None).status, 400);
    doc.next_id = 4;
    doc.world_partition = Some(WorldPartitionSettings {
        enabled: true,
        ..Default::default()
    });
    doc.entities = vec![row(1, 1.), row(2, 20.), row(3, 500.)];
    server
        .store
        .write_file_atomic(&path, &doc.to_toml_bytes().unwrap())
        .unwrap();
    assert_eq!(server.api_rescan().status, 200);
    let base = MapRequest {
        project_id: crate::native_project::project_id(server.project_root()),
        revision: server.state.read().unwrap().revision.clone(),
        map,
        platform: CookPlatform::Pc,
        purpose: Purpose::Edit,
        patches: vec![],
    };
    let id = WorldId(1);
    let mut app = Application::default();
    let mut session = MapSession::new(base.clone(), None).unwrap();
    assert_eq!(serve(&server, &mut app, &mut session).len(), 3);
    let mut tx = EditorChanges::attach(&app, id, base, false).unwrap();
    let first = session
        .entry(map)
        .unwrap()
        .manifest
        .cells
        .iter()
        .find(|d| d.entity_count == 2)
        .unwrap()
        .clone();
    let w = app.worlds.get_mut(&id).unwrap();
    w.streaming_state_mut().unwrap().camera_streaming_enabled = false;
    assert!(w.pin_cell(first.cell_id));
    app.simulate(0.016).unwrap();
    assert!(session.demand(first.cell_uid, ResourceKind::Cell).unwrap());
    assert_eq!(serve(&server, &mut app, &mut session).len(), 1);
    app.simulate(0.016).unwrap();
    let w = &app.worlds[&id];
    let stats = w.streaming_state().unwrap().mount_stats.columns;
    assert_eq!(
        (stats.batches, stats.reserved_rows, stats.models),
        (1, 2, 1)
    );
    let e = w.resolve_instance_path(&[1]).unwrap();
    let old = w.ecs.get::<MeshRenderer>(e).unwrap().handle();
    assert!(w.ecs.get::<MeshRenderer>(e).is_some());
    assert_eq!(w.ecs.resource::<MeshDescriptors>().references(old), 2);
    let view = app
        .dispatch(PollHierarchy {
            world: id,
            version: session.version(map).unwrap().into(),
            since: None,
            subscribe: true,
        })
        .unwrap()
        .unwrap();
    let key = view
        .rows
        .iter()
        .find(|v| v.path.as_deref() == Some(&[1][..]))
        .unwrap();
    let selected =
        falx_editor::service::world_events::selected(&app.worlds[&id], &view.cursor, &key.entity)
            .unwrap();
    assert_eq!(
        selected["mesh_renderer"]["tiers"][0]["geometry"],
        serde_json::json!(builtin_uids::cube_mesh())
    );
    assert!(session.next_fetch().is_none() && !tx.dirty());
    let moved = Pose {
        translation: [6400., 0., 0.],
        ..Default::default()
    };
    tx.transform(&mut app, vec![1], moved, true).unwrap();
    app.simulate(0.016).unwrap();
    tx.collect_receipts(&mut app).unwrap();
    let w = &app.worlds[&id];
    assert_eq!(w.resolve_instance_path(&[1]), Some(e));
    assert!(w.ecs.get::<CellMembership>(e).is_none());
    assert_eq!(w.ecs.get::<MeshRenderer>(e).unwrap().handle(), old);
    let frozen = tx.freeze(&app).unwrap();
    let response = request(
        &server,
        "PUT",
        "/api/project/map",
        serde_json::json!(frozen),
    );
    assert_eq!(
        response.status,
        200,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    let reply: SaveReply = serde_json::from_slice(&response.body).unwrap();
    let p = reply.published.as_ref().unwrap();
    let dst = p.cells[&1].unwrap();
    assert_ne!(dst, first.cell_uid);
    session.publication(&reply, p).unwrap();
    let paths = serve(&server, &mut app, &mut session);
    assert!(paths.iter().all(|x| !x.ends_with(&dst.to_string())));
    tx.acknowledge(&mut app, &session.take_publication().unwrap())
        .unwrap();
    assert_eq!(tx.pending_returns(), 1);
    app.simulate(0.016).unwrap();
    tx.collect_receipts(&mut app).unwrap();
    assert_eq!(tx.pending_returns(), 0);
    let w = app.worlds.get_mut(&id).unwrap();
    assert!(w.resolve_instance_path(&[1]).is_none());
    assert!(w.resolve_instance_path(&[2]).is_some());
    assert_eq!(w.ecs.resource::<MeshDescriptors>().references(old), 1);
    let next = session
        .entry(map)
        .unwrap()
        .manifest
        .cells
        .iter()
        .find(|s| s.cell_uid == dst)
        .unwrap()
        .clone();
    assert!(w.pin_cell(next.cell_id));
    app.simulate(0.016).unwrap();
    assert!(session.demand(dst, ResourceKind::Cell).unwrap());
    assert_eq!(serve(&server, &mut app, &mut session).len(), 1);
    app.simulate(0.016).unwrap();
    let w = &app.worlds[&id];
    let restored = w.resolve_instance_path(&[1]).unwrap();
    assert_eq!(w.ecs.get::<Pose>(restored), Some(&moved));
    assert_eq!(w.ecs.get::<MeshRenderer>(restored).unwrap().handle(), old);
    assert_eq!(w.ecs.resource::<MeshDescriptors>().references(old), 2);
    session.stop(&mut app);
    let mut reopened = MapSession::new(tx.base().clone(), None).unwrap();
    let mut fresh = Application::default();
    serve(&server, &mut fresh, &mut reopened);
    let w = fresh.worlds.get_mut(&id).unwrap();
    w.streaming_state_mut().unwrap().camera_streaming_enabled = false;
    assert!(w.pin_cell(next.cell_id));
    fresh.simulate(0.016).unwrap();
    assert!(reopened.demand(dst, ResourceKind::Cell).unwrap());
    serve(&server, &mut fresh, &mut reopened);
    fresh.simulate(0.016).unwrap();
    let w = &fresh.worlds[&id];
    assert_eq!(
        w.ecs.get::<Pose>(w.resolve_instance_path(&[1]).unwrap()),
        Some(&moved)
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn map_session_two_plays_cancel_switch_and_stop() {
    let dir = super::super::tests::create_temp_project("map-play");
    let server = ProjectServer::open(dir.clone(), dir.clone(), false).unwrap();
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
    let child = AssetUid::generate(68, 2);
    let level = AssetUid::generate(68, 3);
    for (uid, file) in [
        (map, path.as_str()),
        (child, "assets/second.scene.toml"),
        (level, "assets/level.scene.toml"),
    ] {
        let mut source = Source::<false>(Document::new("scene", uid, "Map".into()));
        source.next_id = 5;
        source.entities = vec![row(1, 1.)];
        if uid == map {
            let mut anchor = row(2, 4.);
            anchor.put(falx_runtime::scene::Level {
                scene: level,
                data_layers: vec![],
            });
            anchor.put(falx_runtime::scene::components::LoadModeSpec {
                mode: falx_runtime::residency::AssetLoadMode::AlwaysResident,
            });
            source.entities.push(anchor);
        }
        server
            .store
            .write_file_atomic(file, &source.to_toml_bytes().unwrap())
            .unwrap();
    }
    assert_eq!(server.api_rescan().status, 200);
    let base = MapRequest {
        project_id: crate::native_project::project_id(server.project_root()),
        revision: server.state.read().unwrap().revision.clone(),
        map,
        platform: CookPlatform::Pc,
        purpose: Purpose::Edit,
        patches: vec![],
    };
    let mut app = Application::default();
    let mut edit = MapSession::new(base.clone(), None).unwrap();
    assert_eq!(serve(&server, &mut app, &mut edit).len(), 3);
    let main = WorldId(1);
    let instance = app.worlds[&main].instance_id;
    let mut tx = EditorChanges::attach(&app, main, base, false).unwrap();
    let formal = open(&server, Purpose::Edit, vec![]);
    let before = server.store.read_file(&path).unwrap();
    let transform = |app: &Application, id| {
        let w = &app.worlds[&id];
        *w.ecs.get::<Pose>(w.source_id_to_entity[&1]).unwrap()
    };
    let config = PlayConfig {
        world_id: WORLD_PLAY,
        scenes: BTreeMap::from([
            ("main".into(), map),
            ("second".into(), child),
            ("level".into(), level),
        ]),
        ..Default::default()
    };
    let mut cancelled = MapSession::new(tx.play_request().unwrap(), Some(config.clone())).unwrap();
    let ticket = cancelled.next_fetch().unwrap().ticket;
    cancelled.stop(&mut app);
    assert!(
        cancelled
            .accept(&mut app, ticket, b"late", 640, 480)
            .is_err()
    );
    let mut last = None;
    for x in [11., 22.] {
        let value = Pose {
            translation: [x, 0., 0.],
            ..Default::default()
        };
        tx.transform(&mut app, vec![1], value, true).unwrap();
        assert_eq!(
            tx.original_cell(&[1]),
            Some(edit.entry(map).unwrap().manifest.persistent_cell)
        );
        let mut play = MapSession::new(tx.play_request().unwrap(), Some(config.clone())).unwrap();
        let start = serve(&server, &mut app, &mut play);
        assert_eq!(start.len(), 3);
        assert!(play.entry(level).is_none());
        assert_eq!(transform(&app, WORLD_PLAY), value);
        let version = play.version(map).unwrap().to_owned();
        assert_ne!(last.as_ref(), Some(&version));
        last = Some(version.clone());
        app.update_transform(WORLD_PLAY, 1, Pose::default())
            .unwrap();
        app.set_play_paused(true);
        let page = app
            .dispatch(PollHierarchy {
                world: WORLD_PLAY,
                version,
                since: None,
                subscribe: true,
            })
            .unwrap()
            .unwrap();
        assert!(page.rows.iter().any(|r| r.path == Some(vec![1])));
        assert_eq!(transform(&app, main), value);
        app.simulate(0.016).unwrap();
        let uid = app.assets.manifest_for_scene(level).unwrap();
        let requested=app.drain_lifecycle_actions().into_iter().any(|action|matches!(action,falx_runtime::residency::LifecycleAction::RequestLoad{uid:id,kind:ResourceKind::WorldManifest,..} if uid==id));
        assert!(requested);
        assert!(play.demand(uid, ResourceKind::WorldManifest).unwrap());
        let external = serve(&server, &mut app, &mut play);
        assert_eq!(external.len(), 3);
        eprintln!("Play start={start:?} Level demand={external:?}");
        app.simulate(0.016).unwrap();
        let mounted = app.worlds[&WORLD_PLAY].resolve_instance_path(&[2, 1]);
        assert!(mounted.is_some());
        let level_world = &app.worlds[&WORLD_PLAY];
        assert!(
            level_world
                .ecs
                .get::<falx_runtime::scene::MeshRenderer>(mounted.unwrap())
                .is_some()
        );
        // A basic instance has no optional lightmap or reflection payload.
        assert!(
            level_world
                .ecs
                .get::<falx_runtime::scene::Lightmap>(mounted.unwrap())
                .is_none()
        );
        assert!(
            level_world
                .ecs
                .get::<falx_runtime::scene::PlanarReflection>(mounted.unwrap())
                .is_none()
        );
        let changes = app
            .dispatch(PollHierarchy {
                world: WORLD_PLAY,
                version: page.cursor.version.clone(),
                since: Some(page.cursor),
                subscribe: true,
            })
            .unwrap()
            .unwrap();
        assert!(!changes.snapshot && changes.rows.iter().any(|r| r.path == Some(vec![2, 1])));
        app.set_play_paused(false);
        app.play_session_mut()
            .unwrap()
            .set_rust_host(Box::new(Switch("second")));
        app.simulate(0.016).unwrap();
        assert_eq!(
            app.play_session().unwrap().pending_scene_switch(),
            Some(child)
        );
        app.set_play_paused(true);
        play.require_map(child).unwrap();
        let bad = play.next_fetch().unwrap();
        assert!(
            play.accept(&mut app, bad.ticket, b"broken", 640, 480)
                .is_err()
        );
        assert_eq!(app.worlds[&WORLD_PLAY].root_scene_uid(), map);
        let alias = app.assets.manifest_for_scene(map).unwrap();
        assert!(play.demand(alias, ResourceKind::WorldManifest).unwrap());
        let old = play.next_fetch().unwrap();
        let late = request(&server, old.method, &old.path, old.body);
        assert_eq!(late.status, 200);
        play.require_map(child).unwrap();
        let switch = serve(&server, &mut app, &mut play);
        assert_eq!(switch.len(), 3);
        assert!(
            play.accept(&mut app, old.ticket, &late.body, 640, 480)
                .is_err()
        );
        assert!(app.assets.manifest_for_scene(child).is_some());
        assert_eq!(app.worlds[&WORLD_PLAY].root_scene_uid(), child);
        let game_state = &app.play_session().unwrap().instance;
        assert_eq!(
            game_state.get("visits"),
            Some(&falx_runtime::gameplay::GameplayValue::Int(1))
        );
        assert_eq!(
            game_state.get("stopped"),
            Some(&falx_runtime::gameplay::GameplayValue::Bool(true))
        );
        app.set_play_paused(false);
        app.play_session_mut()
            .unwrap()
            .set_rust_host(Box::new(Switch("main")));
        app.simulate(0.016).unwrap();
        play.sync_play_world(&app);
        assert_eq!(app.worlds[&WORLD_PLAY].root_scene_uid(), map);
        assert_eq!(transform(&app, WORLD_PLAY), value);
        assert_eq!(play.version(map), last.as_deref());
        assert!(play.next_fetch().is_none());
        eprintln!("switch={switch:?} return to snapshot={last:?} network reads=0");
        play.stop(&mut app);
        assert!(app.assets.manifest_for_scene(child).is_none());
        assert!(!app.worlds.contains_key(&WORLD_PLAY));
        assert_eq!(app.worlds[&main].instance_id, instance);
        assert_eq!(transform(&app, main), value);
        assert_eq!(server.store.read_file(&path).unwrap(), before);
        assert_eq!(
            open(&server, Purpose::Edit, vec![])["version"],
            formal["version"]
        );
    }
    tx.undo(&mut app).unwrap();
    assert_eq!(transform(&app, main).translation[0], 11.);
    let release = open(&server, Purpose::Release, vec![]);
    let entry =
        MapEntry::decode(&fetch(&server, &release, world_manifest_uid_for_scene(map))).unwrap();
    assert_eq!(entry.manifest, edit.entry(map).unwrap().manifest);
    let clean = open(&server, Purpose::Play, vec![]);
    let play_entry =
        MapEntry::decode(&fetch(&server, &clean, world_manifest_uid_for_scene(map))).unwrap();
    assert_eq!(entry.manifest, play_entry.manifest);
    assert_eq!(entry.hashes, play_entry.hashes);
    // Compare the common runtime entry method independently of the editor
    // adapter. No source document or geometry is installed in either run.
    let observe = |directory: &MapEntry, receipt: &serde_json::Value| {
        let mut runtime = Application::default();
        let uid = directory.manifest.persistent_cell;
        let reader = falx_runtime::fileloader::mount::ColumnMap::decode(
            world_manifest_uid_for_scene(map),
            &directory.encode().unwrap(),
        )
        .unwrap();
        let root = reader
            .prepare_cell(uid, &fetch(&server, receipt, uid))
            .unwrap();
        runtime
            .mount_column_map(root, Some(config.clone()), 640, 480)
            .unwrap();
        runtime
            .play_session_mut()
            .unwrap()
            .set_rust_host(Box::new(Switch("second")));
        runtime.simulate(0.016).unwrap();
        let mut ids = runtime.worlds[&WORLD_PLAY]
            .source_id_to_entity
            .keys()
            .copied()
            .collect::<Vec<_>>();
        ids.sort_unstable();
        let mut loads = runtime
            .drain_lifecycle_actions()
            .into_iter()
            .filter_map(|action| match action {
                falx_runtime::residency::LifecycleAction::RequestLoad {
                    uid,
                    kind,
                    priority,
                    required,
                    ..
                } => Some((uid, format!("{kind:?}"), priority, required)),
                _ => None,
            })
            .collect::<Vec<_>>();
        loads.sort();
        assert!(!loads.is_empty());
        let session = runtime.play_session().unwrap();
        assert_eq!(session.pending_scene_switch(), Some(child));
        let game = session.instance.clone();
        runtime.stop_play_session(None);
        (ids, loads, game)
    };
    assert_eq!(observe(&entry, &release), observe(&play_entry, &clean));
    // Reopen a projection of the unchanged source in both domains, then use
    // the same transaction client for row creation, reparent, delete and undo.
    let mut added = Record::new(7);
    added.put(falx_runtime::scene::Name("detail".into()));
    added.put(falx_runtime::scene::components::Hierarchy {
        parent: None,
        order: 7,
    });
    added.put(Pose::default());
    added.put(falx_runtime::scene::Visibility(true));
    tx.row(&mut app, vec![7], added, true).unwrap();
    tx.reparent(&mut app, vec![7], Some(1), 0).unwrap();
    let frozen = tx.freeze(&app).unwrap();
    let response = request(
        &server,
        "PUT",
        "/api/project/map",
        serde_json::json!(frozen),
    );
    let reply: SaveReply = serde_json::from_slice(&response.body).unwrap();
    assert!(tx.matches_save(&reply));
    edit.publication(&reply, reply.published.as_ref().unwrap())
        .unwrap();
    let stale = edit.next_fetch().unwrap();
    let old_bytes = fetch(&server, &formal, world_manifest_uid_for_scene(map));
    assert!(
        edit.accept(&mut app, stale.ticket, &old_bytes, 640, 480)
            .is_err()
    );
    assert!(tx.dirty() && edit.take_publication().is_none());
    edit.publication(&reply, reply.published.as_ref().unwrap())
        .unwrap();
    let directory = edit.next_fetch().unwrap();
    let response = request(&server, directory.method, &directory.path, directory.body);
    edit.accept(&mut app, directory.ticket, &response.body, 640, 480)
        .unwrap();
    let replacement = edit.next_fetch().unwrap();
    let cell = edit.entry(map).unwrap().manifest.persistent_cell;
    let old_cell = fetch(&server, &formal, cell);
    assert!(
        edit.accept(&mut app, replacement.ticket, &old_cell, 640, 480)
            .is_err()
    );
    assert_eq!(edit.version(map), formal["version"].as_str());
    assert!(tx.dirty() && edit.take_publication().is_none());
    edit.publication(&reply, reply.published.as_ref().unwrap())
        .unwrap();
    let published_paths = serve(&server, &mut app, &mut edit);
    assert_eq!(published_paths.len(), 2);
    assert!(
        published_paths[1].ends_with(
            &edit
                .entry(map)
                .unwrap()
                .manifest
                .persistent_cell
                .to_string()
        )
    );
    tx.acknowledge(&mut app, &edit.take_publication().unwrap())
        .unwrap();
    assert_eq!(edit.base().revision, tx.base().revision);
    app.simulate(0.016).unwrap();
    tx.collect_receipts(&mut app).unwrap();
    assert_eq!(tx.pending_returns(), 0);
    let saved = app.worlds[&main].resolve_instance_path(&[7]).unwrap();
    assert!(
        app.worlds[&main]
            .ecs
            .get::<falx_runtime::scene::CellMembership>(saved)
            .is_some()
    );
    assert!(!tx.dirty());
    let read = || SceneToml::parse(&path, &server.store.read_file(&path).unwrap()).unwrap();
    assert_eq!(
        read()
            .entities
            .iter()
            .find(|r| r.id == 7)
            .unwrap()
            .require::<falx_runtime::scene::components::Hierarchy>()
            .unwrap()
            .parent,
        Some(1)
    );
    tx.delete(&mut app, vec![7]).unwrap();
    let commit = |tx: &mut EditorChanges, app: &mut Application| {
        let response = request(
            &server,
            "PUT",
            "/api/project/map",
            serde_json::json!(tx.freeze(app).unwrap()),
        );
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        let reply: SaveReply = serde_json::from_slice(&response.body).unwrap();
        tx.acknowledge(app, &reply).unwrap();
    };
    commit(&mut tx, &mut app);
    assert!(!read().entities.iter().any(|r| r.id == 7));
    tx.undo(&mut app).unwrap();
    tx.component(&mut app, vec![7], "falx.name", true, |v| {
        *v = Some(serde_json::json!({"value":"restored"}));
        Ok(())
    })
    .unwrap();
    commit(&mut tx, &mut app);
    assert_eq!(
        read()
            .entities
            .iter()
            .find(|r| r.id == 7)
            .unwrap()
            .require::<falx_runtime::scene::Name>()
            .unwrap()
            .0,
        "restored"
    );
    fs::remove_dir_all(dir).unwrap();
}
