use super::*;
use falx_build::import_gltf::{build_sample_glb, builtin_cube_mesh};
use falx_runtime::{
    animation::{AnimationDiagnostic, CharacterAnimator},
    application::AssetCommand,
    fileloader::cooked::{AnimationClipAsset, CookedAsset, TrackProperty, TransformTrack},
    residency::LifecycleAction,
    rig::{Binding, Node, Skin},
    scene::{Name, World, assets::fallback_cube_mesh},
};

mod history;

fn fixture() -> (DirectoryProject, Json) {
    let mut project = DirectoryProject::new("animation");
    project.set_file(
        "assets/actor.glb".into(),
        build_sample_glb(&[("part", &builtin_cube_mesh(), None)], &[], Some(0)),
    );
    project.rescan().unwrap();
    let asset = |kind| {
        project
            .registry
            .records
            .values()
            .find(|r| r.source_file == "assets/actor.glb" && r.kind == kind && r.sub_name.is_some())
            .unwrap()
            .uid
    };
    let source = json!({
        "uid": AssetUid::deterministic("test", "graph"),
        "skeleton": asset(ResourceKind::Mesh),
        "parameters": [{"name":"speed","default":{"float":0}}],
        "clips": [{"name":"move","asset":asset(ResourceKind::AnimationClip),"end":1.,
                   "events":[{"name":"step","time":0.25}]}],
        "states": [{"name":"walk","pose":{"kind":"clip","clip":"move"}}],
        "initial": "walk",
        "slots": [{"name":"upper"}],
        "actions": [{"name":"wave","slot":"upper","clip":"move"}],
        "sockets": [{"name":"hand","bone":"part"}]
    });
    (project, source)
}

fn call(project: &DirectoryProject, app: &mut Application, input: Json) -> Result<Json> {
    execute(project, app, &serde_json::to_vec(&input).unwrap())
}

#[test]
fn graph_commands_round_trip_uid_and_prepare_writes_without_mutating_the_project() {
    let (mut project, source) = fixture();
    let mut app = Application::default();
    let uid = &source["uid"];
    let validate = json!({"op":"validate","source":source});
    assert_eq!(
        call(&project, &mut app, validate).unwrap(),
        json!({"ok":true})
    );
    let old = project.authoring_hashes();
    let write = json!({"op":"write","source":source});
    let result = call(&project, &mut app, write.clone()).unwrap();
    assert_eq!(
        result["path"],
        format!("assets/animations/{}.animgraph.json", uid.as_str().unwrap())
    );
    assert_eq!(old, project.authoring_hashes());
    let content = result["content"].as_str().unwrap();
    let path = "assets/characters/hero.animgraph.json";
    project.set_file(path.into(), content.as_bytes().to_vec());
    project.rescan().unwrap();
    let read = json!({"op":"read","uid":uid});
    let loaded = call(&project, &mut app, read.clone()).unwrap();
    assert_eq!(loaded, serde_json::from_str::<Json>(content).unwrap());
    assert_eq!(call(&project, &mut app, write).unwrap()["path"], path);

    let mut changed = source.clone();
    changed["uid"] = json!(project.active_scene);
    project.set_file(path.into(), serde_json::to_vec(&changed).unwrap());
    assert!(call(&project, &mut app, read).is_err());
    assert!(call(&project, &mut app, json!({"op":"write","source":changed})).is_err());
}

#[test]
fn partial_catalog_defers_unknown_graph_dependencies_and_cooking_to_the_server() {
    use falx_build::meta::CookPlatform;

    let (mut full, source) = fixture();
    let graph: AssetUid = serde_json::from_value(source["uid"].clone()).unwrap();
    full.set_file(
        "assets/hero.animgraph.json".into(),
        serde_json::to_vec(&source).unwrap(),
    );
    full.rescan().unwrap();
    let mut registry = full.registry.clone();
    registry
        .records
        .retain(|_, r| r.source_file != "assets/actor.glb");
    let mut files = full.files.clone();
    files.remove("assets/actor.glb");
    let mut partial = DirectoryProject::from_bootstrap(registry, files).unwrap();
    let mut app = Application::default();
    let mut draft = source;
    draft["clips"][0]["asset"] = json!(AssetUid::deterministic("test", "unknown-clip"));
    let write = json!({"op":"write","source":draft});
    assert!(call(&full, &mut app, write.clone()).is_err());
    let prepared = call(&partial, &mut app, write).unwrap();
    assert_eq!(prepared["path"], "assets/hero.animgraph.json");
    let graph_source =
        parse_source("draft", prepared["content"].as_str().unwrap().as_bytes()).unwrap();
    assert!(prepare(&full.registry, graph_source, false).is_err());

    // An indexed asset with a known wrong type must still fail locally.
    draft["skeleton"] = json!(partial.active_scene);
    assert!(call(&partial, &mut app, json!({"op":"validate","source":draft})).is_err());
    let (local, remote) = crate::asset_ops::cook_closure_streaming(
        &mut partial,
        &[graph],
        CookPlatform::Web,
        &mut BTreeMap::new(),
    )
    .unwrap();
    assert!(local.is_empty());
    assert_eq!(remote, [graph]);
}

#[test]
fn invalid_graphs_and_untrusted_save_paths_are_rejected() {
    let (mut project, source) = fixture();
    let mut app = Application::default();
    for (key, value) in [
        ("uid", json!(AssetUid::NIL)),
        ("uid", json!(builtin_uids::cube_mesh())),
        ("skeleton", json!(AssetUid::NIL)),
        (
            "skeleton",
            json!(project.registry.resolve_path("/assets/actor").unwrap()),
        ),
        ("skeleton", source["clips"][0]["asset"].clone()),
        ("initial", json!("missing")),
    ] {
        let mut bad = source.clone();
        bad[key] = value;
        for op in ["validate", "write"] {
            assert!(
                call(&project, &mut app, json!({"op":op, "source":bad})).is_err(),
                "{op}: {bad}"
            );
        }
    }
    let write = json!({"op":"write", "source":source});
    let next = call(&project, &mut app, write.clone()).unwrap();
    project.set_file(
        next["path"].as_str().unwrap().into(),
        next["content"].as_str().unwrap().as_bytes().to_vec(),
    );
    project.rescan().unwrap();
    let uid: AssetUid = serde_json::from_value(source["uid"].clone()).unwrap();
    for path in [
        "assets/../escape.animgraph.json",
        "assets/x.meta",
        "gameplay/actor.animgraph.json",
        "assets/.private/a.animgraph.json",
    ] {
        project.registry.records.get_mut(&uid).unwrap().source_file = path.into();
        assert!(call(&project, &mut app, write.clone()).is_err(), "{path}");
    }
}

fn preview_fixture() -> (DirectoryProject, Json, Application) {
    let (project, source) = fixture();
    let mut app = Application::default();
    let mut rig = Rig {
        nodes: vec![Node {
            name: "part".into(),
            parent: None,
            mesh: Some(0),
            skin: None,
            translation: [0.; 3],
            rotation: [0., 0., 0., 1.],
            scale: [1.; 3],
        }],
        roots: vec![0],
        skins: vec![Skin {
            joints: vec![0],
            skeleton: Some(0),
            inverse: vec![Mat4::IDENTITY.to_cols_array()],
        }],
        ..Default::default()
    };
    rig.nodes.push(Node {
        name: "skin".into(),
        mesh: Some(1),
        parent: Some(0),
        skin: Some(0),
        ..rig.nodes[0].clone()
    });
    let mut mesh = fallback_cube_mesh();
    mesh.binding = Some(Box::new(Binding {
        rig: rig.clone(),
        weights: vec![],
    }));
    app.install_streamed_asset(
        serde_json::from_value(source["skeleton"].clone()).unwrap(),
        CookedAsset::Mesh(mesh),
    );
    let clip = AnimationClipAsset {
        name: "move".into(),
        duration: 1.,
        looping: true,
        tracks: vec![TransformTrack {
            target_node: "part".into(),
            node_index: Some(0),
            interpolation: Default::default(),
            property: TrackProperty::Translation,
            times: vec![0., 1.],
            values: vec![[0.; 4], [4., 0., 0., 0.]],
        }],
        compressed: None,
    };
    app.install_streamed_asset(
        serde_json::from_value(source["clips"][0]["asset"].clone()).unwrap(),
        CookedAsset::AnimationClip(clip),
    );
    let mut world = World::new(WORLD_MODEL_PREVIEW);
    let part = world.ecs.spawn(Visibility(false)).id();
    let skin = world.ecs.spawn(Visibility(true)).id();
    world.source_id_to_entity.insert(PREVIEW_SUBJECT, part);
    world.source_id_to_entity.insert(PREVIEW_SUBJECT + 1, skin);
    RigPreview {
        skeleton: serde_json::from_value(source["skeleton"].clone()).unwrap(),
        rig,
        parts: vec![0, 1],
        ..Default::default()
    }
    .install(&mut world.ecs, &app.assets, &mut app.lifecycle);
    app.worlds.insert(WORLD_MODEL_PREVIEW, world);
    app.set_active_world(WORLD_MODEL_PREVIEW).unwrap();
    (project, source, app)
}

#[test]
fn preview_seeks_from_start_updates_skin_and_rigid_parts_and_leaves_play_alone() {
    let (project, source, mut app) = preview_fixture();
    let entities = &app.worlds[&WORLD_MODEL_PREVIEW].source_id_to_entity;
    let part = entities[&PREVIEW_SUBJECT];
    let skin = entities[&(PREVIEW_SUBJECT + 1)];
    let inspect = json!({"op":"inspect"});
    assert_eq!(
        call(&project, &mut app, inspect.clone()).unwrap(),
        json!([])
    );
    let mut play = World::new(WORLD_PLAY);
    let uid: AssetUid = serde_json::from_value(source["uid"].clone()).unwrap();
    let other = play
        .ecs
        .spawn((
            WorldTransform::default(),
            Name("hero".into()),
            CharacterAnimator::new(uid),
            AnimationDiagnostic("waiting for clip".into()),
        ))
        .id();
    play.source_id_to_entity.insert(PREVIEW_SUBJECT, other);
    app.worlds.insert(WORLD_PLAY, play);
    let diagnostics = call(&project, &mut app, inspect.clone()).unwrap();
    assert_eq!(diagnostics.as_array().unwrap().len(), 1);
    assert_eq!(diagnostics[0]["name"], "hero");
    assert_eq!(diagnostics[0]["graph"], source["uid"]);
    assert_eq!(diagnostics[0]["error"], "waiting for clip");
    let request = |time: f32| {
        json!({
            "op":"preview", "source":source, "time":time,
            "parameters":{"speed":{"float":1.}}, "action":"wave"
        })
    };
    app.set_active_world(WORLD_PLAY).unwrap();
    assert!(call(&project, &mut app, request(0.5)).is_err());
    app.set_active_world(WORLD_MODEL_PREVIEW).unwrap();
    assert!(call(&project, &mut app, request(-1.)).is_err());
    let mut invalid = request(0.);
    invalid["parameters"]["speed"] = json!({"bool":true});
    assert!(call(&project, &mut app, invalid).is_err());
    for t in [0.75, 0.125, 0.75] {
        let result = call(&project, &mut app, request(t)).unwrap();
        assert_eq!(result["graph"]["state"], "walk");
        assert_eq!(result["graph"]["parameters"]["speed"], json!({"float":1.}));
        assert!(
            result["samples"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["slot"] == 0)
        );
        assert!((result["sockets"]["hand"][12].as_f64().unwrap() - 4. * f64::from(t)).abs() < 1e-4);
        let ecs = &app.worlds[&WORLD_MODEL_PREVIEW].ecs;
        assert!(ecs.get::<Visibility>(part).unwrap().0);
        assert!((ecs.get::<WorldTransform>(part).unwrap().model.w_axis.x - 4. * t).abs() < 1e-4);
        assert!((ecs.get::<SkinPose>(skin).unwrap().0[0].w_axis.x - 4. * t).abs() < 1e-4);
    }
    let mut seek = request(0.75);
    seek["source"]["states"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"run","pose":{"kind":"clip","clip":"move"}}));
    seek["source"]["transitions"] = json!([{"from":"walk","to":"run","exit_phase":0.5}]);
    assert_eq!(
        call(&project, &mut app, seek).unwrap()["graph"]["state"],
        "run"
    );
    assert_eq!(call(&project, &mut app, inspect).unwrap(), diagnostics);
    let request = json!({
        "op": "inspect", "entity": other.to_bits().to_string(),
        "budget": { "max_visual_solves": 0, "hidden_stride": 3 }
    });
    let focused = call(&project, &mut app, request).unwrap();
    assert_eq!(focused[0]["budget"]["max_visual_solves"], 0);
    assert_eq!(focused[0]["budget"]["hidden_stride"], 3);
    let restore = json!({
        "op": "inspect",
        "budget": { "max_visual_solves": null, "hidden_stride": 0 }
    });
    let restored = call(&project, &mut app, restore).unwrap();
    assert!(restored[0]["budget"]["max_visual_solves"].is_null());
    assert_eq!(restored[0]["budget"]["hidden_stride"], 1);
    assert_eq!(
        *app.worlds[&WORLD_PLAY]
            .ecs
            .get::<WorldTransform>(other)
            .unwrap(),
        WorldTransform::default()
    );
    assert_eq!(app.active_world, Some(WORLD_MODEL_PREVIEW));
}

fn expire_idle(app: &mut Application) -> Vec<(AssetUid, ResourceKind)> {
    let frame = app.lifecycle.current_frame() + app.lifecycle.budget.grace_ttl_frames + 1;
    app.set_frame_number(frame);
    let expired = app.lifecycle.pump_evictions(frame);
    for &(uid, kind) in &expired {
        app.assets.evict_uid(kind, uid);
    }
    expired
}

#[test]
fn scrubbing_keeps_only_active_dependencies_across_grace_and_releases_on_world_replacement() {
    let (mut project, mut source, mut app) = preview_fixture();
    let kind = ResourceKind::AnimationClip;
    let first: AssetUid = serde_json::from_value(source["clips"][0]["asset"].clone()).unwrap();
    let (_, clip) = app.assets.get_animation_by_uid(first).unwrap();
    let mut ids = vec![first];
    for index in 1..31 {
        let name = format!("run_{index}");
        let uid = AssetUid::deterministic("preview", &name);
        let mut record = project.registry.get(first).unwrap().clone();
        record.uid = uid;
        record.source_file = format!("assets/{name}.anim.toml");
        record.package_path = source_to_package_path(&record.source_file, ".anim.toml").unwrap();
        record.sub_name = None;
        record.sub_index = None;
        project.registry.insert(record).unwrap();
        app.install_streamed_asset(uid, CookedAsset::AnimationClip((*clip).clone()));
        source["clips"].as_array_mut().unwrap().push(json!({
            "name":name, "asset":uid, "end":1.
        }));
        ids.push(uid);
    }
    // A second range on the same source must not create another owner.
    source["clips"].as_array_mut().unwrap().push(json!({
        "name":"intro", "asset":first, "end":0.5
    }));
    let seek = |app: &mut Application, source: &Json, time: f32| {
        call(
            &project,
            app,
            json!({"op":"preview", "source":source, "time":time}),
        )
        .unwrap()
    };
    seek(&mut app, &source, 0.);
    let program = |app: &Application| {
        app.worlds[&WORLD_MODEL_PREVIEW]
            .ecs
            .resource::<RigPreview>()
            .program
            .clone()
            .unwrap()
    };
    let initial = program(&app);
    for time in [0.75, 0.125, 0.5] {
        assert!(expire_idle(&mut app).is_empty());
        assert!(app.reclaim_unused_now().is_empty());
        assert_eq!(seek(&mut app, &source, time)["graph"]["state"], "walk");
        assert!(Arc::ptr_eq(&initial, &program(&app)));
        assert_eq!(app.lifecycle.stats().active_leases, ids.len() + 1);
        for &uid in &ids {
            let entry = app.lifecycle.entry(uid, kind).unwrap();
            assert_eq!(
                (entry.ref_count, entry.gpu_refs, entry.pin_count),
                (1, 0, 0)
            );
        }
    }
    source["uid"] = json!(AssetUid::deterministic("preview", "next"));
    source["clips"].as_array_mut().unwrap().truncate(2);
    seek(&mut app, &source, 0.25);
    assert!(!Arc::ptr_eq(&initial, &program(&app)));
    assert_eq!(app.lifecycle.stats().active_leases, 3);
    assert_eq!(app.reclaim_unused_now().len(), 29);
    assert!(expire_idle(&mut app).is_empty());
    seek(&mut app, &source, 0.5);
    // Replacing a world bypasses the tab-close command.
    app.load_world_in_slot(WORLD_MODEL_PREVIEW, &Default::default(), 640, 480)
        .unwrap();
    assert_eq!(app.lifecycle.stats().active_leases, 0);
    assert_eq!(expire_idle(&mut app).len(), 3);
    assert!(
        ids.into_iter()
            .all(|uid| !app.assets.is_resident(kind, uid))
    );
}

#[test]
fn same_uid_reload_and_explicit_unload_do_not_sample_an_old_binding() {
    let (mut project, source, mut app) = preview_fixture();
    let uid = serde_json::from_value(source["clips"][0]["asset"].clone()).unwrap();
    let kind = ResourceKind::AnimationClip;
    let request = json!({"op":"preview","source":source,"time":0.5});
    let seek = |project: &DirectoryProject, app: &mut Application| {
        call(project, app, request.clone()).map(|snapshot| snapshot["sockets"]["hand"][12].clone())
    };
    assert_eq!(seek(&project, &mut app).unwrap(), 2.);
    let (_, clip) = app.assets.get_animation_by_uid(uid).unwrap();
    let mut replacement = (*clip).clone();
    replacement.tracks[0].values[1][0] = 8.;
    app.install_streamed_asset(uid, CookedAsset::AnimationClip(replacement));
    assert_eq!(seek(&project, &mut app).unwrap(), 4.);
    app.dispatch(AssetCommand::Remove(uid, kind));
    assert!(
        seek(&project, &mut app)
            .unwrap_err()
            .0
            .contains("waiting for clip")
    );
    assert!(seek(&project, &mut app).is_err());
    assert_eq!(
        app.drain_lifecycle_actions()
            .iter()
            .filter(|a| matches!(a, LifecycleAction::RequestLoad { uid: id, .. } if *id == uid))
            .count(),
        1
    );
    app.install_streamed_asset(uid, CookedAsset::AnimationClip((*clip).clone()));
    assert_eq!(seek(&project, &mut app).unwrap(), 2.);
    let mesh_uid: AssetUid = serde_json::from_value(source["skeleton"].clone()).unwrap();
    let (_, original) = app.assets.get_mesh_by_uid(mesh_uid).unwrap();
    let mut changed = (*original).clone();
    changed.binding.as_mut().unwrap().rig.nodes[0].name = "new root".into();
    app.install_streamed_asset(mesh_uid, CookedAsset::Mesh(changed));
    assert!(
        seek(&project, &mut app)
            .unwrap_err()
            .0
            .contains("waiting for skeleton")
    );
    app.install_streamed_asset(mesh_uid, CookedAsset::Mesh((*original).clone()));
    assert_eq!(seek(&project, &mut app).unwrap(), 2.);
    assert_eq!(app.lifecycle.stats().active_leases, 2);
    project.registry.records.remove(&uid);
    assert!(seek(&project, &mut app).is_err());
}

#[test]
fn model_selection_cancels_an_abandoned_read_and_reset_respects_other_owners() {
    let (project, source, mut app) = preview_fixture();
    let uid = serde_json::from_value(source["clips"][0]["asset"].clone()).unwrap();
    let skeleton: AssetUid = serde_json::from_value(source["skeleton"].clone()).unwrap();
    let kind = ResourceKind::AnimationClip;
    let other = app.lifecycle.acquire_cpu_lease(uid, kind, 0, false);
    let select = |app: &mut Application, selected| {
        let world = app.worlds.get_mut(&WORLD_MODEL_PREVIEW).unwrap();
        world
            .ecs
            .try_resource_scope::<RigPreview, _>(|ecs, mut rig| {
                rig.bind_clip(ecs, &app.assets, &mut app.lifecycle, selected)
                    .map(|clip| clip.map(|(version, _)| version))
            })
            .unwrap()
    };
    call(
        &project,
        &mut app,
        json!({"op":"preview","source":source,"time":0.25}),
    )
    .unwrap();
    let version = select(&mut app, Some(uid)).unwrap().unwrap();
    assert_eq!(app.lifecycle.entry(uid, kind).unwrap().ref_count, 2);
    assert!(expire_idle(&mut app).is_empty());
    let pending = AssetUid::deterministic("preview", "pending");
    assert!(select(&mut app, Some(pending)).is_err());
    assert_eq!(app.lifecycle.entry(uid, kind).unwrap().ref_count, 1);
    assert_eq!(select(&mut app, Some(uid)).unwrap(), Some(version));
    assert!(app.drain_lifecycle_actions().iter().any(|action| {
        matches!(action, LifecycleAction::CancelLoad {uid, ..} if *uid == pending)
    }));
    let (_, clip) = app.assets.get_animation_by_uid(uid).unwrap();
    app.install_streamed_asset(uid, CookedAsset::AnimationClip((*clip).clone()));
    assert!(select(&mut app, Some(uid)).unwrap().unwrap() > version);
    let world = app.worlds.get_mut(&WORLD_MODEL_PREVIEW).unwrap();
    RigPreview::reset(&mut world.ecs, &mut app.lifecycle);
    assert!(world.ecs.get_resource::<RigPreview>().is_none());
    assert_eq!(app.lifecycle.stats().active_leases, 1);
    assert_eq!(expire_idle(&mut app), [(skeleton, ResourceKind::Mesh)]);
    assert!(app.assets.is_resident(kind, uid));
    app.lifecycle.release_lease(other);
    assert_eq!(expire_idle(&mut app), [(uid, kind)]);
}

#[test]
fn preview_jumps_before_seeking_and_does_not_inherit_a_previous_jump() {
    let (project, mut source, mut app) = preview_fixture();
    source["actions"][0]["sections"] = json!([{"name":"middle","time":0.5}]);
    source["actions"][0]["segments"] = json!([{"name":"finish","clip":"move"}]);
    let mut request = json!({"op":"preview","source":source,"time":0.125,"action":"wave"});
    request["section"] = json!("middle");
    let jumped = call(&project, &mut app, request.clone()).unwrap();
    assert_eq!(jumped["actions"]["active"][0]["source_time"], 0.625);
    request["section"] = json!("finish");
    let jumped = call(&project, &mut app, request.clone()).unwrap();
    let action = &jumped["actions"]["active"][0];
    assert_eq!(action["segment"], "finish");
    assert_eq!(action["segment_time"], 0.125);
    request["section"] = json!("unknown");
    assert!(call(&project, &mut app, request.clone()).is_err());
    request.as_object_mut().unwrap().remove("section");
    let original = call(&project, &mut app, request.clone()).unwrap();
    assert_eq!(original["actions"]["active"][0]["source_time"], 0.125);
    request.as_object_mut().unwrap().remove("action");
    request["section"] = json!("middle");
    assert!(call(&project, &mut app, request).is_err());
}
