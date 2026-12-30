use super::*;
use crate::service::editor_changes::{EditorChanges, MapRequest};
use falx_runtime::{
    application::Application,
    binding::{BindingRule, LightProfile, NativeProfile, Resolved, TargetKey, VolumeBinding},
    environment::EnvironmentSettings,
    fileloader::{
        cooked::{LightData, SceneAsset},
        volume::VolumeRegistry,
    },
    foundation::{WorldId, math::Quat},
    scene::{
        Camera, Light, SoftEntityRef, Volume, VolumeListener, VolumeProfileBinding,
        VolumeSampleMode, VolumeShape, VolumeShapeKind, streaming::SourceActivity,
    },
    volume::{Operation, Profile, VolumeTarget},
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
    // A baseline edit must precede the Profile creation on undo, and must
    // restore the authored bytes while keeping comparison mode local.
    let original = ed.project.files["settings/render.toml"].clone();
    let baseline = ed.project.settings.post_process;
    let mut post = baseline;
    post.taa = true;
    post.history_weight = 0.38;
    ed.post_process_bypass = true;
    tx.set_post_process(&mut app, &mut ed, post).unwrap();
    tx.set_post_process(&mut app, &mut ed, post).unwrap();
    assert_eq!(tx.undo_len(), 2);
    assert_eq!(app.worlds[&id].post_process, post);
    assert!(app.worlds[&id].bypass_post_process);
    post.low_percent = post.high_percent;
    assert!(tx.set_post_process(&mut app, &mut ed, post).is_err());
    assert_eq!(tx.undo_len(), 2);
    tx.history(&mut app, Some(&mut ed), false).unwrap();
    assert_eq!(ed.project.files["settings/render.toml"], original);
    assert_eq!(app.worlds[&id].post_process, baseline);
    assert!(ed.dirty());
    tx.history(&mut app, Some(&mut ed), false).unwrap();
    assert!(!ed.dirty());
    tx.history(&mut app, Some(&mut ed), true).unwrap();
    tx.history(&mut app, Some(&mut ed), true).unwrap();
    assert_eq!(ed.project.settings.post_process.history_weight, 0.38);
    tx.history(&mut app, Some(&mut ed), false).unwrap();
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

fn row(id: u32, x: f32) -> Record {
    let mut row = Record::new(id);
    row.put(Hierarchy {
        parent: None,
        order: id,
    });
    row.put(Name(format!("row{id}")));
    row.put(Pose {
        translation: [x, 0., 0.],
        ..Default::default()
    });
    row
}

fn region(id: u32, layer_mask: u32, kind: VolumeShapeKind) -> Record {
    let mut r = row(id, 0.);
    r.put(Volume {
        layer_mask,
        ..Default::default()
    });
    r.put(VolumeShape {
        kind,
        ..Default::default()
    });
    r.put(VolumeProfileBinding {
        default_profile: Some(AssetUid([id as u8; 16])),
        ..Default::default()
    });
    r
}

fn scale(value: f32) -> LightProfile {
    LightProfile {
        intensity_scale: value,
        ..Default::default()
    }
}

fn light_scene(entities: Vec<Record>, profiles: &[LightProfile]) -> Application {
    let mut app = Application::default();
    app.load_scene_asset(
        &SceneAsset {
            entities,
            ..Default::default()
        },
        320,
        240,
    )
    .unwrap();
    for (index, profile) in profiles.iter().enumerate() {
        let uid = AssetUid([index as u8 + 1; 16]);
        app.install_streamed_asset(
            uid,
            CookedAsset::Volume(VolumeAsset {
                source: VolumeSource::Profile(Profile {
                    uid,
                    version: 1,
                    groups: vec![profile.group("Light")],
                }),
                dependencies: Default::default(),
            }),
        );
    }
    app.simulate(0.).unwrap();
    assert!(app.worlds[&WorldId(1)].volumes().diagnostics.is_empty());
    app
}

fn light_trace(app: &mut Application, id: u32) -> Value {
    debug_cmd(
        app,
        json!({"op":"trace","group":"Light","field":"intensity_scale",
        "target":{"kind":"entity","path":[id]}}),
    )
}

#[test]
fn volume_unsubscribed_world_listener_keeps_mask_sources_and_entity_override() {
    let mut listener = row(3, 0.);
    listener.put(VolumeListener {
        mode: VolumeSampleMode::World,
        layer_mask: 1,
        anchor: None,
    });
    let mut app = light_scene(
        vec![
            region(1, 1, VolumeShapeKind::Global),
            region(2, 2, VolumeShapeKind::Global),
            listener,
        ],
        &[scale(0.25), scale(0.75)],
    );
    let main = WorldId(1);
    let w = &app.worlds[&main];
    let entity = w.source_id_to_entity[&3];
    let target = VolumeTarget::Entity(w.entity_handle(entity).unwrap());
    let slot = LightProfile::INTENSITY_SCALE
        .slot(w.volumes().table().unwrap(), "Light")
        .unwrap();
    assert_eq!(w.volumes().read(VolumeTarget::World, slot), Some(0.75));
    assert!(w.volumes().point(target).is_none());
    let state = debug_cmd(&mut app, json!({"op":"state"}));
    let leases = app.lifecycle.stats();
    let trace = light_trace(&mut app, 3);
    assert_eq!(trace["point"]["mask"], 1);
    assert!(trace["point"]["position"].is_null());
    let field = &trace["fields"]["intensity_scale"];
    assert_eq!(field["value"]["float"], 0.25, "{}", trace["candidates"]);
    assert_eq!(trace["candidates"].as_array().unwrap().len(), 1);
    let candidate = &trace["candidates"][0];
    assert_eq!(candidate["path"], json!([1]));
    let branch = &field["branches"]["default"];
    assert_eq!(branch["steps"].as_array().unwrap().len(), 1);
    assert_eq!(branch["steps"][0]["source"], candidate["source"]);
    assert_eq!(branch["steps"][0]["profile"], json!(AssetUid([1; 16])));
    assert_eq!(branch["steps"][0]["outcome"], "Applied");
    assert_eq!(state, debug_cmd(&mut app, json!({"op":"state"})));
    assert_eq!(leases, app.lifecycle.stats());
    let w = app.worlds.get_mut(&main).unwrap();
    assert!(w.volumes().point(target).is_none());
    assert!(w.volumes().snapshot(target, slot.group()).is_none());
    // Setting a field also requests a group. Publish while inactive so the
    // layer exists but the consumer has no point when it becomes active.
    let handle = w
        .volume_commands()
        .acquire(Default::default(), target, "only-three", 9, 1.)
        .unwrap();
    w.volume_commands().set(handle, slot, 1.25).unwrap();
    assert_eq!(trace, light_trace(&mut app, 3));
    app.worlds
        .get_mut(&main)
        .unwrap()
        .ecs
        .entity_mut(entity)
        .insert(SourceActivity(false));
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&main).unwrap();
    w.ecs.entity_mut(entity).remove::<SourceActivity>();
    // Publish the streaming gate before the next Volume update creates a point.
    falx_runtime::scene::streaming::StreamingActivitySystem(&mut w.ecs);
    assert!(w.volumes().point(target).is_none());
    assert!(w.volumes().snapshot(target, slot.group()).is_none());
    let scoped = light_trace(&mut app, 3);
    assert_eq!(scoped["candidates"], trace["candidates"]);
    let field = &scoped["fields"]["intensity_scale"];
    assert_eq!(field["branches"]["default"], *branch);
    assert_eq!(field["overrides"][0]["source"], "only-three");
    assert_eq!(field["overrides"][0]["outcome"], "Applied");
    assert_eq!(field["value"]["float"], 1.25);
    // The same position and mask alone have no entity override.
    let w = app.worlds.get_mut(&main).unwrap();
    w.ecs.get_mut::<VolumeListener>(entity).unwrap().mode = VolumeSampleMode::SelfEntity;
    let positioned = light_trace(&mut app, 3);
    let at = debug_cmd(
        &mut app,
        json!({"op":"trace","group":"Light","field":"intensity_scale",
        "target":{"kind":"position","position":[0.,0.,0.],"mask":1}}),
    );
    assert_eq!(positioned["point"]["path"], json!([3]));
    assert_eq!(positioned["candidates"], at["candidates"]);
    assert_eq!(at["fields"], trace["fields"]);
    assert_eq!(positioned["fields"], scoped["fields"]);
    assert!(app.worlds[&main].volumes().point(target).is_none());
    app.simulate(0.).unwrap();
    assert_eq!(light_trace(&mut app, 3)["fields"], scoped["fields"]);
    let w = app.worlds.get_mut(&main).unwrap();
    assert_eq!(w.volumes().read(target, slot), Some(1.25));
    assert_eq!(w.volumes().read(VolumeTarget::World, slot), Some(0.75));
    assert!(w.volume_commands().release(handle));
    app.simulate(0.).unwrap();
    assert!(app.worlds[&main].volumes().point(target).is_none());
    assert_eq!(light_trace(&mut app, 3)["fields"], trace["fields"]);
}

fn lamp(id: u32, kind: LightKind) -> Record {
    let mut r = row(id, 0.);
    r.put(Light(LightData {
        kind,
        intensity: 100.,
        ..Default::default()
    }));
    r
}

fn scale_declaration(source_id: u32) -> BindingDeclaration {
    BindingDeclaration {
        group: "Light".into(),
        target: SoftEntityRef::Local { source_id },
        rules: vec![BindingRule {
            source: "intensity_scale".into(),
            target: TargetKey::new(Light::KEY, "intensity"),
            operation: Operation::Multiply,
            weight: 1.,
        }],
        ..Default::default()
    }
}

fn anchor(source_id: u32) -> VolumeListener {
    VolumeListener {
        mode: VolumeSampleMode::Anchor,
        anchor: Some(SoftEntityRef::Local { source_id }),
        ..Default::default()
    }
}

#[test]
fn volume_directional_and_point_lights_agree_across_debug_and_binding() {
    let mut global = region(1, 1, VolumeShapeKind::Global);
    global.put(VolumeBinding {
        declarations: vec![scale_declaration(3), scale_declaration(4)],
    });
    let mut app = light_scene(
        vec![
            global,
            region(2, 1, VolumeShapeKind::Sphere),
            lamp(3, LightKind::Directional),
            lamp(4, LightKind::Point),
            row(5, 8.),
        ],
        &[scale(0.5), scale(0.25)],
    );
    let main = WorldId(1);
    let w = &app.worlds[&main];
    let sun = w.source_id_to_entity[&3];
    let bulb = w.source_id_to_entity[&4];
    let target = VolumeTarget::Entity(w.entity_handle(sun).unwrap());
    assert!(w.volumes().point(target).is_none());
    let check = |app: &mut Application, expected: [(Value, f32); 2]| {
        let owner = light_trace(app, 1);
        let shapes = debug_cmd(app, json!({"op":"geometry","paths":[[3],[4]]}));
        for (index, (path, value)) in expected.into_iter().enumerate() {
            let id = index as u32 + 3;
            let trace = light_trace(app, id);
            let binding = &trace["bindings"][0];
            let w = &app.worlds[&main];
            let light = w
                .ecs
                .get::<Resolved<Light>>(w.source_id_to_entity[&id])
                .unwrap();
            assert_eq!(light.0.0.intensity, 100. * value);
            assert_eq!(binding["final"]["intensity"], json!(light.0.0.intensity));
            assert_eq!(binding["point"]["path"], path);
            assert_eq!(owner["declarations"][index]["point"], binding["point"]);
            assert_eq!(shapes[index]["point"], binding["point"]);
            assert_eq!(trace["point"], binding["point"]);
            assert_eq!(trace["candidates"], binding["candidates"]);
            assert_eq!(
                trace["fields"]["intensity_scale"]["value"]["float"],
                json!(value)
            );
            assert_eq!(binding["trace"]["value"]["float"], json!(value));
            let paths = trace["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| &c["path"])
                .collect::<Vec<_>>();
            assert_eq!(
                json!(paths),
                if value == 0.25 {
                    json!([[1], [2]])
                } else {
                    json!([[1]])
                }
            );
        }
    };
    check(&mut app, [(Value::Null, 0.5), (json!([4]), 0.25)]);
    let w = app.worlds.get_mut(&main).unwrap();
    let slot = LightProfile::INTENSITY_SCALE
        .slot(w.volumes().table().unwrap(), "Light")
        .unwrap();
    let h = w
        .volume_commands()
        .acquire(Default::default(), target, "sun", 0, 1.)
        .unwrap();
    w.volume_commands().request(h, "Light").unwrap();
    app.simulate(0.).unwrap();
    assert_eq!(app.worlds[&main].volumes().read(target, slot), Some(0.5));
    check(&mut app, [(Value::Null, 0.5), (json!([4]), 0.25)]);
    let w = app.worlds.get_mut(&main).unwrap();
    w.ecs.entity_mut(sun).insert(VolumeListener::default());
    // A pending edit cannot replace the already published consumer point.
    check(&mut app, [(Value::Null, 0.5), (json!([4]), 0.25)]);
    let w = app.worlds.get_mut(&main).unwrap();
    w.ecs.entity_mut(bulb).insert(anchor(5));
    app.simulate(0.).unwrap();
    assert_eq!(app.worlds[&main].volumes().read(target, slot), Some(0.25));
    check(&mut app, [(json!([3]), 0.25), (json!([5]), 0.5)]);

    // Declaration overrides take priority over the target's listener.
    let w = app.worlds.get_mut(&main).unwrap();
    let owner = w.source_id_to_entity[&1];
    let mut binding = w.ecs.get_mut::<VolumeBinding>(owner).unwrap();
    binding.declarations[0].sampling = Some(anchor(5));
    binding.declarations[1].sampling = Some(VolumeListener::default());
    app.simulate(0.).unwrap();
    let owner = light_trace(&mut app, 1);
    for (i, id, path, value) in [(0, 3, 5, 50.), (1, 4, 4, 25.)] {
        let trace = light_trace(&mut app, id);
        let binding = &trace["bindings"][0];
        assert_eq!(owner["declarations"][i]["point"], binding["point"]);
        assert_eq!(binding["point"]["path"], json!([path]));
        assert_eq!(binding["final"]["intensity"], value);
    }
}

#[test]
fn volume_pose_declaration_keeps_the_pre_rotation_sample() {
    let mut sphere = region(1, 1, VolumeShapeKind::Sphere);
    sphere.put(Pose {
        translation: [5., 0., 0.],
        ..Default::default()
    });
    let mut parent = lamp(2, LightKind::Directional);
    parent.put(VolumeBinding {
        declarations: vec![BindingDeclaration {
            group: "Light".into(),
            sampling: Some(anchor(3)),
            accepted: vec![TargetKey::new(Pose::KEY, "rotation")],
            ..Default::default()
        }],
    });
    let mut child = row(3, 5.);
    child.put(Hierarchy {
        parent: Some(2),
        order: 0,
    });
    let mut app = light_scene(
        vec![sphere, parent, child],
        &[LightProfile {
            intensity: 20.,
            rotation: Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2),
            ..Default::default()
        }],
    );
    let trace = light_trace(&mut app, 2);
    let pose = &trace["bindings"][0];
    assert_eq!(pose["point"]["position"], json!([5., 0., 0.]));
    assert_eq!(pose["candidates"][0]["path"], json!([1]));
    assert_eq!(trace["declarations"][0]["point"], pose["point"]);
    let moved = light_trace(&mut app, 3);
    assert!((moved["point"]["position"][1].as_f64().unwrap() + 5.).abs() < 1e-5);
    assert_eq!(moved["candidates"], json!([]));

    // With both phases on one declaration the light samples the moved anchor.
    // Its base intensity survives because only the pose saw the sphere.
    let w = app.worlds.get_mut(&WorldId(1)).unwrap();
    let parent = w.source_id_to_entity[&2];
    w.ecs.get_mut::<VolumeBinding>(parent).unwrap().declarations[0]
        .accepted
        .push(TargetKey::new(Light::KEY, "intensity"));
    app.simulate(0.).unwrap();
    let mixed = light_trace(&mut app, 2);
    let intensity = &mixed["bindings"][0];
    assert_eq!(intensity["field"], "intensity");
    assert_eq!(intensity["point"], moved["point"]);
    assert_eq!(intensity["candidates"], json!([]));
    assert_eq!(intensity["final"]["intensity"], 100.);
    assert_eq!(mixed["declarations"][0]["point"], intensity["point"]);
    assert_eq!(mixed["bindings"][1]["point"], pose["point"]);
    assert_eq!(mixed["bindings"][1]["candidates"], pose["candidates"]);
}

#[test]
fn volume_view_trace_preserves_the_published_eye_and_view_override() {
    let mut app = light_scene(vec![region(1, 1, VolumeShapeKind::Sphere)], &[scale(0.25)]);
    let main = WorldId(1);
    let w = app.worlds.get_mut(&main).unwrap();
    let camera = w.views[0].main_camera;
    let view = w.views[0].id;
    w.ecs.get_mut::<Camera>(camera).unwrap().pose.eye = [0.; 3];
    let target = VolumeTarget::View(view, w.entity_handle(camera).unwrap());
    let slot = LightProfile::INTENSITY_SCALE
        .slot(w.volumes().table().unwrap(), "Light")
        .unwrap();
    let h = w
        .volume_commands()
        .acquire(Default::default(), target, "eye", 1, 1.)
        .unwrap();
    w.volume_commands().set(h, slot, 0.5).unwrap();
    app.simulate(0.).unwrap();
    let w = app.worlds.get_mut(&main).unwrap();
    w.ecs.get_mut::<Camera>(camera).unwrap().pose.eye = [8., 0., 0.];
    let trace = debug_cmd(
        &mut app,
        json!({"op":"trace","target":{"kind":"view","view":view.0},
        "group":"Light","field":"intensity_scale"}),
    );
    assert_eq!(trace["point"]["position"], json!([0., 0., 0.]));
    assert_eq!(trace["candidates"][0]["path"], json!([1]));
    let field = &trace["fields"]["intensity_scale"];
    assert_eq!(field["branches"]["default"]["value"]["float"], 0.25);
    assert_eq!(field["overrides"][0]["source"], "eye");
    assert_eq!(field["value"]["float"], 0.5);
}

#[test]
fn volume_central_declaration_and_target_share_the_published_light_result() {
    let mut region = region(1, 1, VolumeShapeKind::Global);
    region.put(
        serde_json::from_value::<VolumeBinding>(json!({"declarations":[
        {"group":"Light","target":{"kind":"local","source_id":2},"rules":[
        {"source":"intensity_scale","target":{"component":"falx.light","field":"intensity"},
        "operation":"multiply","weight":1.0}]}]}))
        .unwrap(),
    );
    let mut app = light_scene(vec![region, lamp(2, LightKind::Point)], &[scale(0.5)]);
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
    root.put(Pose::default());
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
