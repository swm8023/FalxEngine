use super::*;
use crate::service::editor_changes::{EditorChanges, MapRequest};
use falx_runtime::{
    application::Application,
    environment::EnvironmentSettings,
    fileloader::{cooked::SceneAsset, volume::VolumeRegistry},
    foundation::WorldId,
    scene::{Volume, VolumeProfileBinding, VolumeShape, VolumeShapeKind},
};

fn command(p: &DirectoryProject, input: Value) -> Result<Value> {
    execute(
        &p.registry,
        Pending::default(),
        None,
        serde_json::from_value(input).unwrap(),
        |path| {
            p.files
                .get(path)
                .cloned()
                .ok_or_else(|| Error(format!("missing {path}")))
        },
    )
}

fn changes(reply: &Value) -> Vec<Change> {
    serde_json::from_value(reply["changes"].clone()).unwrap()
}

#[test]
fn volume_editor_definitions_field_identity_repair_undo_and_reopen() {
    let mut project = DirectoryProject::new("volume");
    project.set_file(
        "gameplay/forest.rs".into(),
        br#"// @volume Forest {"key":{"native":"game.forest"},"version":1,"fields":[]}
#[falx(profile, key = "game.forest", version = 1)]
pub struct Forest {}
"#
        .to_vec(),
    );
    project.rescan().unwrap();
    let mut ed = Editor::new(project);
    ed.acknowledge_save();
    let id = WorldId(1);
    let mut app = Application::default();
    ed.mount_edit_streaming_world(&mut app, id, 640, 480)
        .unwrap();
    let mut tx = EditorChanges::attach(
        &app,
        id,
        MapRequest {
            project_id: "test".into(),
            revision: "base".into(),
            map: ed.project.active_scene,
            platform: CookPlatform::Pc,
            purpose: Purpose::Edit,
            patches: vec![],
        },
        false,
    )
    .unwrap();
    let uid = AssetUid([41; 16]);
    let profile = AssetUid([42; 16]);
    let mut definition = json!({"path":"assets/forest.volume-type.toml","create":true,
        "source":{"definition":{"key":{"dynamic":uid},"version":1,"fields":[
            {"key":"amount","default":{"float":1.0}},{"key":"lit","default":{"bool":true}}]}}});
    let mut source = json!({"path":"assets/night.volume.toml","create":true,"source":{"profile":{
        "uid":profile,"version":1,"groups":[{"id":"Night","type_key":{"dynamic":uid},"version":1,
        "fields":[{"key":"lit","enabled":true,"source":{"constant":{"bool":false}}},
        {"key":"amount","enabled":false,"source":{"constant":{"float":0.0}}}]}]}}});
    let reply = command(
        &ed.project,
        json!({"op":"write","edits":[definition,source]}),
    )
    .unwrap();
    tx.volume_edit(&mut app, &mut ed, changes(&reply), None, true)
        .unwrap();
    assert!(ed.dirty());
    let catalog = command(&ed.project, json!({"op":"catalog"})).unwrap();
    assert_eq!(
        catalog["definitions"].as_array().unwrap().len(),
        VolumeRegistry::builtins().definitions.len() + 2
    );
    assert!(!catalog["targets"]["falx.light"].is_null());
    tx.history(&mut app, Some(&mut ed), false).unwrap();
    assert!(!ed.dirty());
    tx.history(&mut app, Some(&mut ed), true).unwrap();
    definition["create"] = json!(false);
    source["create"] = json!(false);
    let fields = &mut definition["source"]["definition"]["fields"];
    fields[0]["display_name"] = json!("Humidity");
    fields.as_array_mut().unwrap().reverse();
    let reply = command(&ed.project, json!({"op":"write","edits":[definition]})).unwrap();
    tx.volume_edit(&mut app, &mut ed, changes(&reply), None, true)
        .unwrap();
    let reopened = DirectoryProject::from_files(ed.project.files.clone()).unwrap();
    let read = command(&reopened, json!({"op":"read","uid":profile})).unwrap();
    assert_eq!(read["source"], source["source"]);
    definition["source"]["definition"]["fields"]
        .as_array_mut()
        .unwrap()
        .pop();
    let blocked = command(&reopened, json!({"op":"write","edits":[definition]})).unwrap();
    assert_eq!(blocked["needs_repair"], true);
    assert_eq!(blocked["references"][0]["field"], "amount");
    assert!(
        command(
            &reopened,
            json!({"op":"write","edits":[definition],"repair":true})
        )
        .is_err()
    );
    source["source"]["profile"]["groups"][0]["fields"]
        .as_array_mut()
        .unwrap()
        .pop();
    let fixed = command(
        &reopened,
        json!({"op":"write","edits":[definition,source],"repair":true}),
    )
    .unwrap();
    tx.volume_edit(&mut app, &mut ed, changes(&fixed), None, true)
        .unwrap();
    assert_eq!(tx.undo_len(), 3);
    assert_eq!(ed.pending_volumes().unwrap().files.len(), 2);
    assert_eq!(
        command(&ed.project, json!({"op":"read","uid":profile})).unwrap()["source"],
        source["source"]
    );
}

fn debug_cmd(app: &mut Application, op: Value) -> Value {
    debug::execute(app, 1, None, serde_json::from_value(op).unwrap()).unwrap()
}

#[test]
fn volume_central_declaration_and_target_share_the_published_light_result() {
    use falx_runtime::{
        binding::{LightProfile, NativeProfile, VolumeBinding},
        fileloader::cooked::{LightData, LightKind},
        scene::Light,
    };
    let mut app = Application::default();
    let uid = AssetUid([77; 16]);
    let row = |id| {
        let mut r = Record::new(id);
        r.put(Hierarchy {
            parent: None,
            order: id,
        });
        r.put(Name(format!("row{id}")));
        r.put(LocalTransform(Transform::default()));
        r
    };
    let mut region = row(1);
    region.put(Volume::default());
    region.put(VolumeProfileBinding {
        default_profile: Some(uid),
        ..Default::default()
    });
    region.put(
        serde_json::from_value::<VolumeBinding>(json!({"declarations":[
        {"group":"Light","target":{"kind":"local","source_id":2},"rules":[
        {"source":"intensity_scale","target":{"component":"falx.light","field":"intensity"},
        "operation":"multiply","weight":1.0}]}]}))
        .unwrap(),
    );
    let mut lamp = row(2);
    lamp.put(Light(LightData {
        kind: LightKind::Point,
        intensity: 100.,
        ..Default::default()
    }));
    app.load_scene_asset(
        &SceneAsset {
            entities: vec![region, lamp],
            ..Default::default()
        },
        320,
        240,
    )
    .unwrap();
    let group = LightProfile {
        intensity_scale: 0.5,
        ..Default::default()
    }
    .group("Light");
    let source =
        serde_json::from_value(json!({"profile":{"uid":uid,"version":1,"groups":[group]}}))
            .unwrap();
    app.install_streamed_asset(
        uid,
        CookedAsset::Volume(VolumeAsset {
            source,
            dependencies: Default::default(),
        }),
    );
    app.simulate(0.).unwrap();
    let trace = |app: &mut Application, id: u32| {
        let entity = app.worlds[&WorldId(1)].source_id_to_entity[&id]
            .to_bits()
            .to_string();
        debug_cmd(
            app,
            json!({"op":"trace","group":"Light","target":{"kind":"live","entity":entity}}),
        )
    };
    let owner = trace(&mut app, 1);
    let target = trace(&mut app, 2);
    assert_eq!(owner["bindings"], target["bindings"]);
    let b = &owner["bindings"][0];
    assert_eq!(b["operation"], "multiply", "{owner}");
    assert_eq!(b["base"]["intensity"], 100.0);
    assert_eq!(b["final"]["intensity"], 50.0);
    assert_eq!(b["entity"], owner["declarations"][0]["entity"]);
}

#[test]
fn volume_published_weather_branches_limits_and_read_only_debugger() {
    let mut app = Application::default();
    let mut root = Record::new(1);
    root.put(Hierarchy {
        parent: None,
        order: 1,
    });
    root.put(Name("rain".into()));
    root.put(LocalTransform(Transform::default()));
    root.put(Volume::default());
    root.put(VolumeShape {
        kind: VolumeShapeKind::Global,
        ..Default::default()
    });
    root.put(VolumeProfileBinding {
        default_profile: Some(AssetUid([1; 16])),
        weather: [("rain".into(), AssetUid([2; 16]))].into(),
    });
    root.put(EnvironmentSettings {
        hour: 4.,
        weights: [("sun".into(), 3.), ("rain".into(), 1.)].into(),
        ..Default::default()
    });
    app.load_scene_asset(
        &SceneAsset {
            entities: vec![root],
            ..Default::default()
        },
        320,
        240,
    )
    .unwrap();
    let id = WorldId(1);
    app.worlds.get_mut(&id).unwrap().set_source_editing(true);
    for (n, density) in [(1, 0.004), (2, 0.012)] {
        let uid = AssetUid([n; 16]);
        let source=serde_json::from_value(json!({"profile":{"uid":uid,"version":1,
            "groups":[{"id":"post_process","type_key":{"native":"engine.post_process"},"version":1,
            "fields":[{"key":"fog_density","enabled":true,"source":{"constant":{"float":density}}}]}]}})).unwrap();
        app.install_streamed_asset(
            uid,
            CookedAsset::Volume(VolumeAsset {
                source,
                dependencies: Default::default(),
            }),
        );
    }
    debug_cmd(
        &mut app,
        json!({"op":"preview","hour":23.5,"speed":3600.0,"step":1.0}),
    );
    app.simulate(2.).unwrap();
    let state = debug_cmd(&mut app, json!({"op":"state"}));
    assert_eq!(state["hour"], 0.5);
    let view = app.worlds[&id].views[0].id.0;
    let trace = debug_cmd(
        &mut app,
        json!({"op":"trace","group":"post_process","field":"fog_density",
        "target":{"kind":"view","view":view},"android":true}),
    );
    let fog = &trace["fields"]["fog_density"];
    assert_eq!(fog["branches"]["rain"]["weight"], 0.25);
    assert_eq!(fog["branches"]["sun"]["weight"], 0.75);
    assert!((fog["value"]["float"].as_f64().unwrap() - 0.006).abs() < 1e-6);
    assert_eq!(
        trace["adjustments"][0]["reason"],
        "Android compatibility mode"
    );
    assert_eq!(state, debug_cmd(&mut app, json!({"op":"state"})));
    debug_cmd(
        &mut app,
        json!({"op":"preview","paused":true,"step":1.0,"weights":{"rain":1.0}}),
    );
    app.simulate(1.).unwrap();
    let state = debug_cmd(&mut app, json!({"op":"state"}));
    assert_eq!(state["hour"], 0.5);
    assert_eq!(state["weights"]["rain"], 1.);
}
