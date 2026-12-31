use super::*;
mod maps;
use crate::{
    cook::{DiskCooker, LazyCooker, cook_record_uncached, record_rule_hash},
    meta::CookPlatform,
    pak::{build_paks_v3, build_paks_v3_from_store},
    project::{RenderSettings, SceneTemplate, SceneToml},
    registry::{find_referencers, find_referencers_in_store, scan_store, scan_workspace},
    store::{MemoryWorkspaceStore, WorkspaceStore},
};
use falx_runtime::{
    fileloader::{
        WEB_PACKAGE_TARGET,
        mount::{MultiMountLoader, PakMount},
        uid::builtin_uids,
    },
    filesystem::{MemoryFileSystem, ready},
    scene::components::{Volume, VolumeProfileBinding, VolumeShape},
    volume::{
        Definition, FieldDefinition, FieldSource, Keyframe, Profile, ProfileField, ProfileGroup,
        Track, TypeKey, Value,
    },
};

fn uid(n: u64) -> AssetUid {
    AssetUid::generate(45, n)
}

fn definition() -> Definition {
    Definition::new(
        TypeKey::Dynamic(uid(1)),
        3,
        vec![
            FieldDefinition::new("wet", Value::Bool(false)),
            FieldDefinition::new("density", Value::Float(0.)),
            FieldDefinition::new("sky", Value::Resource(builtin_uids::cube_mesh())),
        ],
    )
}

fn profile(n: u64) -> Profile {
    Profile {
        uid: uid(n),
        version: 5,
        groups: vec![ProfileGroup {
            id: "mist".into(),
            type_key: definition().key,
            version: 3,
            fields: vec![
                ProfileField {
                    key: "wet".into(),
                    enabled: true,
                    source: FieldSource::Constant(Value::Bool(false)),
                },
                ProfileField {
                    key: "density".into(),
                    enabled: true,
                    source: FieldSource::Constant(Value::Float(0.)),
                },
                ProfileField {
                    key: "sky".into(),
                    enabled: false,
                    source: FieldSource::Track(Track {
                        interpolation: Default::default(),
                        keys: vec![Keyframe {
                            hour: 5.,
                            value: Value::Resource(builtin_uids::plane_mesh()),
                        }],
                    }),
                },
            ],
        }],
    }
}

const TYPE: &str = "assets/fog.volume-type.toml";
const PROFILE: &str = "assets/base.volume.toml";

fn files() -> BTreeMap<String, Vec<u8>> {
    BTreeMap::from([
        (
            TYPE.into(),
            to_toml_bytes(&VolumeSource::Definition(definition())).unwrap(),
        ),
        (
            PROFILE.into(),
            to_toml_bytes(&VolumeSource::Profile(profile(2))).unwrap(),
        ),
    ])
}

fn entity(id: u32, x: f32) -> falx_runtime::fileloader::ecs_asset::Record {
    SceneTemplate {
        id,
        parent: None,
        name: format!("entity{id}"),
        position: [x, 0., 0.],
        rotation: [0.; 3],
        scale: [1.; 3],
        visible: true,
        mesh_renderer: None,
        light: None,
        camera: None,
        environment: None,
        animator: None,
    }
    .create(id)
}

#[test]
fn volume_cook_rejects_binding_with_invalid_semantics() {
    use falx_runtime::{
        binding::{BindingDeclaration, BindingRule, TargetKey, VolumeBinding},
        scene::components::LightSpec,
        volume::Operation,
    };
    let mut files = files();
    let mut light = entity(1, 0.);
    light.put(LightSpec::default());
    light.put(VolumeBinding {
        declarations: vec![BindingDeclaration {
            group: "mist".into(),
            rules: vec![BindingRule {
                source: "density".into(),
                target: TargetKey::new("falx.light", "intensity"),
                weight: 1.,
                operation: Operation::Override,
            }],
            ..Default::default()
        }],
    });
    let mut region = entity(2, 500.);
    region.put(Volume::default());
    region.put(VolumeShape::default());
    region.put(VolumeProfileBinding {
        default_profile: Some(uid(2)),
        ..Default::default()
    });
    let mut scene = SceneToml::new(uid(5), "fog".into(), vec![]);
    scene.entities = vec![light, region];
    scene.next_id = 3;
    files.insert(
        "assets/fog-test.scene.toml".into(),
        scene.to_toml_bytes().unwrap(),
    );
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let result = LazyCooker::new(&mut files, &registry).cook_closure(&[uid(5)], CookPlatform::Web);
    let error = result
        .err()
        .expect("Cook accepted density as light intensity")
        .0;
    for key in [
        "mist.density",
        "falx.light.intensity",
        "incompatible semantics",
    ] {
        assert!(error.contains(key), "{error}");
    }
}

#[test]
fn volume_builtin_profiles_compile_with_gameplay_groups() {
    let mut files = files();
    let mut p = profile(2);
    p.groups.push(ProfileGroup {
        id: "Light".into(),
        type_key: TypeKey::Native("falx.light_profile".into()),
        version: 1,
        fields: vec![],
    });
    files.insert(
        PROFILE.into(),
        to_toml_bytes(&VolumeSource::Profile(p)).unwrap(),
    );
    let (mut registry, _) = scan_workspace(&mut files).unwrap();
    let mut def = definition();
    def.key = TypeKey::Native("game.weather".into());
    registry
        .volume
        .groups
        .push(("Weather".into(), def.key.clone(), def.version));
    registry.volume.definitions.push(def);
    let built = compile_sources(&registry, &[uid(2)], |p| Ok(files[p].clone())).unwrap();
    for group in [
        "Weather",
        "mist",
        "Light",
        "fog",
        "exposure",
        "color_grading",
        "bloom",
        "dof",
        "lens",
        "ao",
        "ssr",
        "global_render_params",
    ] {
        built.table.group_id(group).unwrap();
    }
}

#[test]
fn volume_scene_cooks_all_variants_and_transitive_resources_into_v3() {
    let mut files = files();
    let mut row = SceneTemplate {
        id: 1,
        parent: None,
        name: "Fog".into(),
        position: [0.; 3],
        rotation: [0.; 3],
        scale: [1.; 3],
        visible: true,
        mesh_renderer: None,
        light: None,
        camera: None,
        environment: None,
        animator: None,
    }
    .create(0);
    row.put(Volume::default());
    row.put(VolumeShape::default());
    row.put(VolumeProfileBinding {
        default_profile: Some(uid(2)),
        weather: BTreeMap::from([("rain".into(), uid(3)), ("snow".into(), uid(4))]),
    });
    assert_eq!(row.startup_dependencies(), [uid(2)].into());
    let mut scene = SceneToml::new(uid(5), "map".into(), vec![]);
    scene.entities.push(row);
    scene.next_id = 2;
    let scene_path = "assets/map.scene.toml";
    files.insert(scene_path.into(), scene.to_toml_bytes().unwrap());
    for n in 3..=4 {
        let mut p = profile(n);
        if n == 4 {
            p.groups[0].fields[2].enabled = true;
            p.groups[0].fields[2].source =
                FieldSource::Constant(Value::Resource(builtin_uids::sphere_mesh()));
        }
        files.insert(
            format!("assets/weather{n}.volume.toml"),
            to_toml_bytes(&VolumeSource::Profile(p)).unwrap(),
        );
    }
    let store = MemoryWorkspaceStore::from_files(files.clone());
    let (disk, _) = scan_store(&store).unwrap();
    let (registry, _) = scan_workspace(&mut files).unwrap();
    assert_eq!(disk.records, registry.records);
    assert_eq!(find_referencers(&files, uid(4)), [scene_path]);
    assert_eq!(
        find_referencers_in_store(&store, builtin_uids::cube_mesh()).unwrap(),
        [TYPE]
    );
    assert!(find_referencers(&files, uid(1)).contains(&PROFILE.to_owned()));
    let settings = RenderSettings::default();
    let target = WEB_PACKAGE_TARGET;
    let mut paks =
        build_paks_v3(&mut files, &registry, &[uid(5)], target, &settings, None).unwrap();
    assert_eq!(
        paks,
        build_paks_v3_from_store(&store, &disk, &[uid(5)], target, &settings, None).unwrap()
    );
    let fs = MemoryFileSystem::from_file("game.fpak", paks.remove("game.fpak").unwrap());
    let mut loader = MultiMountLoader::default();
    loader.mount(
        0,
        Box::new(ready(PakMount::open(fs, "game.fpak", target)).unwrap()),
    );
    let loaded = ready(loader.load_with_deps(uid(5))).unwrap();
    for id in [
        uid(1),
        uid(2),
        uid(3),
        uid(4),
        builtin_uids::cube_mesh(),
        builtin_uids::plane_mesh(),
        builtin_uids::sphere_mesh(),
    ] {
        assert!(loaded.iter().any(|(key, _)| *key == id), "missing {id}");
    }
    for (id, expected) in [
        (uid(1), VolumeSource::Definition(definition())),
        (uid(2), VolumeSource::Profile(profile(2))),
    ] {
        let bytes = ready(loader.read_uid_bytes(id)).unwrap();
        let CookedAsset::Volume(asset) = CookedAsset::decode_auto(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!(asset.source, expected);
        assert_eq!(
            asset,
            match cook_record_uncached(&store, disk.get(id).unwrap(), CookPlatform::Web).unwrap() {
                CookedAsset::Volume(v) => v,
                _ => panic!(),
            }
        );
    }
}

#[test]
fn volume_reorder_preserves_sparse_values_and_definition_changes_invalidate_cache() {
    let mut files = files();
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let mut def = definition();
    def.fields.reverse();
    def.display_name = "雾".into();
    def.fields[0].display_name = "天空".into();
    files.insert(
        TYPE.into(),
        to_toml_bytes(&VolumeSource::Definition(def.clone())).unwrap(),
    );
    let compiled = compile_sources(&registry, &[uid(2)], |path| Ok(files[path].clone())).unwrap();
    let table = compiled.table;
    let slot = table.slot::<AssetUid>("mist", "sky").unwrap();
    assert_eq!(table.field(slot).unwrap().display_name, "天空");
    assert_eq!(table.field_enabled(uid(2), slot).unwrap(), Some(false));
    assert_eq!(
        table
            .field_enabled(uid(2), table.slot::<f32>("mist", "density").unwrap())
            .unwrap(),
        Some(true)
    );
    assert_eq!(
        compiled.assets[&uid(2)].source,
        VolumeSource::Profile(profile(2))
    );

    let platform = CookPlatform::Web;
    let store = MemoryWorkspaceStore::from_files(files.clone());
    let mut disk = DiskCooker::new(&store, &registry);
    let mut lazy = LazyCooker::new(&mut files, &registry);
    for _ in 0..2 {
        disk.cook_uid(uid(2), platform).unwrap();
        lazy.cook_uid(uid(2), platform).unwrap();
    }
    assert_eq!(lazy.stats.cache_hits, 1);
    assert_eq!(disk.stats, lazy.stats);
    let rule = || record_rule_hash(&store, registry.get(uid(2)).unwrap(), platform);
    let old = rule().unwrap();
    def.version += 1;
    let bytes = to_toml_bytes(&VolumeSource::Definition(def)).unwrap();
    store.write_file_atomic(TYPE, &bytes).unwrap();
    lazy.files.insert(TYPE.into(), bytes);
    assert_ne!(old, rule().unwrap());
    for result in [
        disk.cook_uid(uid(2), platform),
        lazy.cook_uid(uid(2), platform),
    ] {
        let error = result.unwrap_err().0;
        for s in [uid(2).to_string().as_str(), "mist", "version 3", "found 4"] {
            assert!(error.contains(s), "{error}");
        }
    }
}

#[test]
fn volume_invalid_source_diagnostics_and_injected_native_registry() {
    let mut files = files();
    let change = |files: &mut BTreeMap<String, Vec<u8>>, p| {
        files.insert(
            PROFILE.into(),
            to_toml_bytes(&VolumeSource::Profile(p)).unwrap(),
        );
    };
    let mut p = profile(2);
    let mut g = p.groups[0].clone();
    p.groups.push(g.clone());
    change(&mut files, p.clone());
    let (mut registry, _) = scan_workspace(&mut files).unwrap();
    let error = |registry: &AssetRegistry, files: &BTreeMap<String, Vec<u8>>, hints: &[&str]| {
        let err = compile_sources(registry, &[uid(2)], |path| Ok(files[path].clone()))
            .err()
            .unwrap()
            .0;
        for hint in hints {
            assert!(err.contains(hint), "{err}");
        }
        assert!(
            err.contains(&uid(2).to_string()) && err.contains("mist"),
            "{err}"
        );
    };
    error(&registry, &files, &["duplicate group"]);
    let mut no_mesh = registry.clone();
    no_mesh.records.remove(&builtin_uids::plane_mesh());
    error(
        &no_mesh,
        &files,
        &["field 'sky'", &builtin_uids::plane_mesh().to_string()],
    );
    let mut missing = registry.clone();
    missing.records.remove(&uid(1));
    error(
        &missing,
        &files,
        &["missing definition", &uid(1).to_string()],
    );
    g.fields.push(g.fields[0].clone());
    p.groups = vec![g];
    change(&mut files, p.clone());
    error(&registry, &files, &["duplicate field", "wet"]);

    let mut native = definition();
    native.key = TypeKey::Native("game.fog".into());
    p.groups[0].fields.pop();
    p.groups[0].type_key = native.key.clone();
    change(&mut files, p);
    error(&registry, &files, &["unknown definition", "game.fog"]);
    registry
        .volume
        .groups
        .push(("mist".into(), native.key.clone(), native.version));
    registry.volume.definitions.push(native);
    let mut cooker = LazyCooker::new(&mut files, &registry);
    let asset = cooker.cook_uid(uid(2), CookPlatform::Pc).unwrap();
    assert!(asset.dependencies().contains(&builtin_uids::cube_mesh()));
    assert!(!asset.dependencies().contains(&uid(1)));
    registry.volume.definitions[0].version = 8;
    registry.volume.groups[0].2 = 8;
    error(&registry, &files, &["version 3", "found 8"]);
}
