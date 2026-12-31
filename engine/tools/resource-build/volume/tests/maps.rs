use super::*;
use crate::partition::world_manifest_uid_for_scene;
use falx_runtime::{
    binding::{BindingDeclaration, BindingRule, TargetKey, VolumeBinding},
    environment::EnvironmentSettings,
    fileloader::world_format::{WorldPartitionSettings, cell_codec::Purpose},
    scene::components::{
        Behaviors, Binding, LevelRefSpec, LightSpec, SoftEntityRef, VolumeListener,
        VolumeSampleMode, VolumeShapeKind,
    },
    volume::Operation,
};

const ROOT: &str = "assets/main.scene.toml";
const CHILD: &str = "assets/block.scene.toml";
const WEATHER: &str = "assets/rain.volume.toml";

fn path(placement: u32, id: u32) -> SoftEntityRef {
    SoftEntityRef::InstancePath {
        root: uid(5),
        path: vec![placement, id],
    }
}

fn listener(anchor: SoftEntityRef) -> VolumeListener {
    VolumeListener {
        mode: VolumeSampleMode::Anchor,
        anchor: Some(anchor),
        ..Default::default()
    }
}

fn rule(target: SoftEntityRef) -> BindingDeclaration {
    BindingDeclaration {
        group: "mist".into(),
        target,
        rules: vec![BindingRule {
            source: "density".into(),
            target: TargetKey::new("falx.light", "intensity"),
            operation: Operation::Override,
            weight: 1.,
        }],
        ..Default::default()
    }
}

fn maps() -> BTreeMap<String, Vec<u8>> {
    let mut files = files();
    let mut def = definition();
    def.fields[1].semantic = "intensity".into();
    files.insert(
        TYPE.into(),
        to_toml_bytes(&VolumeSource::Definition(def)).unwrap(),
    );
    files.insert(
        WEATHER.into(),
        to_toml_bytes(&VolumeSource::Profile(profile(3))).unwrap(),
    );
    let mut main = SceneToml::new(uid(5), "Main".into(), vec![]);
    main.world_partition = Some(WorldPartitionSettings {
        enabled: true,
        ..Default::default()
    });
    main.next_id = 21;
    let mut base = entity(1, 0.);
    base.put(Volume::default());
    base.put(VolumeShape::default());
    base.put(VolumeProfileBinding {
        default_profile: Some(uid(2)),
        ..Default::default()
    });
    base.put(EnvironmentSettings {
        hour: 23.,
        default_weather: "sun".into(),
        ..Default::default()
    });
    let mut central = rule(path(10, 2));
    central.sampling = Some(listener(path(10, 3)));
    base.put(VolumeBinding {
        declarations: vec![central],
    });
    main.entities.push(base);
    for id in [10, 20] {
        let mut placement = entity(id, id as f32 * 100.);
        placement.put(LevelRefSpec {
            scene: uid(6),
            data_layers: vec![],
        });
        main.entities.push(placement);
    }
    let mut child = SceneToml::new(uid(6), "Block".into(), vec![]);
    child.world_partition = main.world_partition.clone();
    child.next_id = 5;
    let mut global = entity(1, 0.);
    global.put(Volume::default());
    global.put(VolumeShape::default());
    global.put(EnvironmentSettings {
        hour: 5.,
        ..Default::default()
    });
    global.put(VolumeBinding {
        declarations: vec![rule(SoftEntityRef::Local { source_id: 2 })],
    });
    let mut light = entity(2, 500.);
    light.put(LightSpec::default());
    light.put(listener(SoftEntityRef::Local { source_id: 3 }));
    let mut local = entity(4, -500.);
    local.put(Volume::default());
    local.put(VolumeShape {
        kind: VolumeShapeKind::Sphere,
        ..Default::default()
    });
    local.put(VolumeProfileBinding {
        default_profile: None,
        weather: BTreeMap::from([("rain".into(), uid(3))]),
    });
    child.entities = vec![global, light, entity(3, 900.), local];
    files.insert(ROOT.into(), main.to_toml_bytes().unwrap());
    files.insert(CHILD.into(), child.to_toml_bytes().unwrap());
    files
}

fn save(
    doc: &SceneToml,
    registry: &AssetRegistry,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<u8>> {
    doc.to_toml_bytes_with_registry(registry, |p| Ok(files[p].clone()))
}

#[test]
fn repeated_placement_soft_targets_survive_save_reopen_and_cook_without_a_pin() {
    let mut files = maps();
    let (registry, _) = scan_workspace(&mut files).unwrap();
    for path in [ROOT, CHILD] {
        let source = SceneToml::parse(path, &files[path]).unwrap();
        let bytes = save(&source, &registry, &files).unwrap();
        assert_eq!(SceneToml::parse(path, &bytes).unwrap(), source);
    }
    // Same writer via Local + target listener and absolute path + sampling
    // override merges for [10, 2], independently of [20, 2].
    let store = MemoryWorkspaceStore::from_files(files.clone());
    let mut cooker = DiskCooker::new(&store, &registry);
    let assets = cooker.cook_closure(&[uid(5)], CookPlatform::Pc).unwrap();
    let map = |n| match &assets[&world_manifest_uid_for_scene(uid(n))] {
        CookedAsset::Map(entry) => entry,
        _ => panic!(),
    };
    let cell = |id| match &assets[&id] {
        CookedAsset::MapCell(object) => object,
        _ => panic!(),
    };
    let main = &map(5).manifest;
    let child = &map(6).manifest;
    let base = cell(main.persistent_cell);
    let global = cell(child.persistent_cell);
    assert_eq!(base.resources(), [uid(2)]);
    assert!(global.resources().is_empty());
    let schema = falx_runtime::fileloader::world_format::columns::scene_registry().unwrap();
    let store = falx_runtime::scene::AssetStore::default();
    let stage = |n, id| {
        let object = cell(id);
        let scene = map(n).prepare_cell_v8(id, object.raw(), &schema).unwrap();
        let mut ecs = falx_runtime::ecs::EcsWorld::new();
        let place =
            falx_runtime::scene::components::columns::ScenePlacement::new(object.cell_id(), &store);
        let mounted = scene.stage(&mut ecs, place).unwrap();
        let entity = mounted.columns.entities()[0];
        (ecs, entity)
    };
    let (root, r) = stage(5, main.persistent_cell);
    let (block, g) = stage(6, child.persistent_cell);
    assert_eq!(root.get::<EnvironmentSettings>(r).unwrap().hour, 23.);
    assert_eq!(block.get::<EnvironmentSettings>(g).unwrap().hour, 5.);
    assert_eq!(
        root.get::<VolumeBinding>(r).unwrap().declarations[0].target,
        path(10, 2)
    );
    assert_eq!(main.cells.len(), 2);
    for desc in &main.cells {
        let (ecs, e) = stage(5, desc.cell_uid);
        assert_eq!(ecs.get::<LevelRefSpec>(e).unwrap().scene, uid(6));
    }
    assert_eq!(child.cells.len(), 3);
    assert!(
        child
            .cells
            .iter()
            .any(|d| cell(d.cell_uid).resources() == [uid(3)])
    );
    assert!(!global.resources().contains(&uid(5)));
    assert!(assets.contains_key(&uid(3)));
    let mut broken = SceneToml::parse(CHILD, &files[CHILD]).unwrap();
    broken.entities[0].put(Behaviors {
        bindings: vec![Binding {
            key: 1,
            behavior: uid(40),
            enabled: true,
            overrides: BTreeMap::from([(
                "light".into(),
                serde_json::json!({"entity":2, "component":"falx.light"}),
            )]),
        }],
    });
    let err = save(&broken, &registry, &files).unwrap_err().0;
    assert!(
        err.contains("missing entity 2") && err.contains("persistent"),
        "{err}"
    );
}

#[test]
fn invalid_placement_target_anchor_mappings_and_conflicting_owners_have_context() {
    let mut files = maps();
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let scene = SceneToml::parse(ROOT, &files[ROOT]).unwrap();
    let reject = |d: BindingDeclaration, hints: &[&str]| {
        let mut bad = scene.clone();
        bad.entities[0].put(VolumeBinding {
            declarations: vec![d],
        });
        let err = save(&bad, &registry, &files).unwrap_err().0;
        for hint in hints {
            assert!(err.contains(hint), "{err}");
        }
    };
    reject(rule(path(19, 2)), &["entity 1", "placement 19"]);
    reject(rule(path(10, 9)), &["missing entity 9", "[10, 9]"]);
    reject(
        rule(path(20, 3)),
        &["[20, 3]", "missing component falx.light"],
    );
    reject(
        rule(SoftEntityRef::InstancePath {
            root: uid(9),
            path: vec![10, 2],
        }),
        &["wrong root"],
    );
    let mut d = rule(path(10, 2));
    d.sampling = Some(listener(path(20, 8)));
    reject(d, &["anchor", "missing entity 8"]);
    let mut d = rule(path(10, 2));
    d.rules[0].source = "wet".into();
    reject(d, &["mist.wet", "incompatible value types"]);
    let mut d = rule(path(10, 2));
    d.rules[0].operation = Operation::Multiply;
    reject(d, &["Multiply", "operation not permitted"]);
    let mut d = rule(path(10, 2));
    d.rules[0].source = "deleted".into();
    reject(d, &["missing field", "deleted"]);
    let mut d = rule(path(10, 2));
    d.rules[0].target.field = "deleted".into();
    reject(d, &["unauthorized", "falx.light.deleted"]);
    let mut d = rule(path(10, 2));
    d.sampling = Some(listener(path(20, 3)));
    reject(
        d,
        &[
            "conflicting bindings",
            "falx.light.intensity",
            "path [1]",
            "path [10, 1]",
        ],
    );
    // Changing the child must also validate incoming references from its parent.
    let mut block = SceneToml::parse(CHILD, &files[CHILD]).unwrap();
    block.entities[0].put(VolumeBinding::default());
    block.entities.retain(|r| r.id != 2);
    let err = save(&block, &registry, &files).unwrap_err().0;
    assert!(
        err.contains("[10, 2]") && err.contains("missing entity 2"),
        "{err}"
    );
}

#[test]
fn field_impact_and_cache_recheck_cover_all_profiles_and_bindings() {
    let mut files = maps();
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let mut def = definition();
    def.fields.remove(1);
    let store = MemoryWorkspaceStore::from_files(files.clone());
    let mut disk = DiskCooker::new(&store, &registry);
    let mut lazy = LazyCooker::new(&mut files, &registry);
    for _ in 0..2 {
        disk.cook_uid(uid(5), CookPlatform::Web).unwrap();
        lazy.cook_uid(uid(5), CookPlatform::Web).unwrap();
    }
    assert_eq!(lazy.stats.cache_hits, 1);
    let deleted = to_toml_bytes(&VolumeSource::Definition(def.clone())).unwrap();
    store.write_file_atomic(TYPE, &deleted).unwrap();
    lazy.files.insert(TYPE.into(), deleted);
    let refs = affected_references(&registry, &def.key, Some("density"), |p| {
        Ok(lazy.files[p].clone())
    })
    .unwrap();
    assert_eq!(refs.len(), 4);
    assert_eq!(
        refs.iter()
            .filter(|r| r.entity == Some(1) && r.declaration == Some(0))
            .count(),
        2
    );
    assert!(refs.iter().any(|r| r.path == WEATHER));
    for result in [
        disk.cook_uid(uid(5), CookPlatform::Web),
        lazy.cook_uid(uid(5), CookPlatform::Web),
    ] {
        let err = result.unwrap_err().0;
        assert!(err.contains("mist") && err.contains("density"), "{err}");
    }
    let mut files = maps();
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let mut rain = profile(3);
    rain.groups[0].type_key = TypeKey::Native("falx.light_profile".into());
    rain.groups[0].version = 1;
    rain.groups[0].fields.clear();
    files.insert(
        WEATHER.into(),
        to_toml_bytes(&VolumeSource::Profile(rain)).unwrap(),
    );
    let err = LazyCooker::new(&mut files, &registry)
        .cook_uid(uid(5), CookPlatform::Web)
        .unwrap_err()
        .0;
    assert!(
        err.contains("group type conflict") && err.contains("mist"),
        "{err}"
    );
}

#[test]
fn soft_reference_to_editor_only_target_fails_play_even_if_edit_can_see_it() {
    let mut files = maps();
    let mut block = SceneToml::parse(CHILD, &files[CHILD]).unwrap();
    block.entities[1].put(falx_runtime::scene::components::EditorOnly {});
    files.insert(CHILD.into(), block.to_toml_bytes().unwrap());
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let scene = SceneToml::parse(ROOT, &files[ROOT]).unwrap();
    save(&scene, &registry, &files).unwrap();
    let err = validate_scene(&scene, &registry, Purpose::Play, |p| Ok(files[p].clone()))
        .unwrap_err()
        .0;
    assert!(err.contains("missing entity 2"), "{err}");
}

#[test]
fn volume_marker_is_not_a_live_anchor_and_editor_only_profiles_are_not_dependencies() {
    use falx_runtime::scene::components::{CellBox, EditorOnly};
    let mut files = maps();
    let mut block = SceneToml::parse(CHILD, &files[CHILD]).unwrap();
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let anchor = block.entities[2].clone();
    block.entities[2].put(CellBox::default());
    let err = save(&block, &registry, &files)
        .err()
        .expect("pure CellBox disappears at Cook");
    assert!(
        err.0.contains("anchor") && err.0.contains("entity 3"),
        "{err}"
    );

    block.entities[2] = anchor;
    block.entities[3].put(EditorOnly {});
    files.insert(CHILD.into(), block.to_toml_bytes().unwrap());
    files.remove(WEATHER);
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let assets = LazyCooker::new(&mut files, &registry)
        .cook_closure(&[uid(5)], CookPlatform::Web)
        .unwrap();
    assert!(!assets.contains_key(&uid(3)));
}
