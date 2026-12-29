use super::*;
use falx_build::import_gltf::{build_sample_glb, builtin_cube_mesh};
use falx_runtime::{
    animation::{AnimationDiagnostic, CharacterAnimator},
    fileloader::cooked::{AnimationClipAsset, TrackProperty, TransformTrack},
    rig::{Binding, Node, Skin},
    scene::{Name, World, assets::fallback_cube_mesh},
};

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

#[test]
fn preview_seeks_from_start_updates_skin_and_rigid_parts_and_leaves_play_alone() {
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
    app.assets.upsert_mesh(
        serde_json::from_value(source["skeleton"].clone()).unwrap(),
        Arc::new(mesh),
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
    };
    app.assets.upsert_animation(
        serde_json::from_value(source["clips"][0]["asset"].clone()).unwrap(),
        Arc::new(clip),
    );
    let mut world = World::new(WORLD_MODEL_PREVIEW);
    let part = world.ecs.spawn(Visibility(false)).id();
    let skin = world.ecs.spawn(Visibility(true)).id();
    world.source_id_to_entity.insert(PREVIEW_SUBJECT, part);
    world.source_id_to_entity.insert(PREVIEW_SUBJECT + 1, skin);
    world.ecs.insert_resource(RigPreview {
        skeleton: serde_json::from_value(source["skeleton"].clone()).unwrap(),
        rig,
        parts: vec![0, 1],
        ..Default::default()
    });
    app.worlds.insert(WORLD_MODEL_PREVIEW, world);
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
    assert_eq!(
        *app.worlds[&WORLD_PLAY]
            .ecs
            .get::<WorldTransform>(other)
            .unwrap(),
        WorldTransform::default()
    );
    assert_eq!(app.active_world, Some(WORLD_MODEL_PREVIEW));
}
