use falx_build::{
    cook::{DiskCooker, LazyCooker, cook_record_uncached, record_rule_hash},
    import_gltf::{build_sample_glb, builtin_cube_mesh},
    meta::{AssetMeta, CookPlatform},
    pak::{build_paks_v3, build_paks_v3_from_store},
    project::{AnimationToml, RenderSettings},
    registry::{find_referencers, find_referencers_in_store, scan_store, scan_workspace},
    store::{MemoryWorkspaceStore, WorkspaceStore},
};
use falx_runtime::{
    fileloader::{
        WEB_PACKAGE_TARGET,
        cooked::{AnimationClipAsset, CookedAsset},
        mount::{CookedAssetSource, PakMount},
        uid::{AssetUid, ResourceKind},
    },
    filesystem::{MemoryFileSystem, ready},
    rig::Interpolation,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SOURCE: &str = "assets/motion.gltf";
const BIN: &str = "assets/motion.bin";
const META: &str = "assets/motion.gltf.meta";
const GRAPH: &str = "assets/hero.animgraph.json";
const WEB: CookPlatform = CookPlatform::Web;

fn motion_data(duration: f32) -> Vec<u8> {
    [
        0., duration, 0., 0., 0., 1., 2., 3., 1., 1., 1., 2., 2., 2.,
        // Each cubic key stores an in-tangent, the value and an out-tangent.
        0., 0., 0., 0., 0., 0., 0., 1., 0., 0.5, 0., 0., 0., 0., 0., -0.5, 0., 1., 0., 0., 0., 0.,
        0., 0.,
    ]
    .into_iter()
    .flat_map(f32::to_le_bytes)
    .collect()
}

fn motion(names: &[(&str, &str)], target: usize) -> Value {
    let animations: Vec<_> = names
        .iter()
        .map(|(name, mode)| {
            json!({
                "name": name,
                "samplers": [
                    {"input":0, "output":1, "interpolation":mode},
                    {"input":0, "output":2, "interpolation":"STEP"},
                    {"input":0, "output":3, "interpolation":"CUBICSPLINE"}
                ],
                "channels": [
                    {"sampler":0, "target":{"node":target, "path":"translation"}},
                    {"sampler":1, "target":{"node":target, "path":"scale"}},
                    {"sampler":2, "target":{"node":target, "path":"rotation"}}
                ]
            })
        })
        .collect();
    json!({
        "asset": {"version":"2.0"},
        "nodes":[
            {"name":"Hand"}, {"name":"Left","children":[0]},
            {"name":"Root","children":[1,3]}, {"name":"Right","children":[4]}, {"name":"Hand"}
        ],
        "buffers":[{"uri":"motion.bin","byteLength":152}],
        "bufferViews":[
            {"buffer":0,"byteLength":8},
            {"buffer":0,"byteOffset":8,"byteLength":24},
            {"buffer":0,"byteOffset":32,"byteLength":24},
            {"buffer":0,"byteOffset":56,"byteLength":96}
        ],
        "accessors":[
            {"bufferView":0,"componentType":5126,"type":"SCALAR","count":2},
            {"bufferView":1,"componentType":5126,"type":"VEC3","count":2},
            {"bufferView":2,"componentType":5126,"type":"VEC3","count":2},
            {"bufferView":3,"componentType":5126,"type":"VEC4","count":6}
        ],
        "animations": animations
    })
}

fn glb(mut doc: Value, bin: &[u8]) -> Vec<u8> {
    doc["buffers"][0].as_object_mut().unwrap().remove("uri");
    let mut bytes = serde_json::to_vec(&doc).unwrap();
    while !bytes.len().is_multiple_of(4) {
        bytes.push(b' ');
    }
    let len = 28 + bytes.len() + bin.len();
    let mut out = b"glTF".to_vec();
    for word in [2, len as u32, bytes.len() as u32, 0x4e4f534a] {
        out.extend(word.to_le_bytes());
    }
    out.extend(bytes);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(bin);
    out
}

#[test]
fn motion_only_glb_and_gltf_extract_recook_and_sample_losslessly() {
    let doc = motion(&[("Wave", "LINEAR")], 0);
    let bin = motion_data(1.);
    let mut files = BTreeMap::from([
        (SOURCE.to_owned(), serde_json::to_vec(&doc).unwrap()),
        ("assets/other.glb".to_owned(), glb(doc, &bin)),
        (BIN.to_owned(), bin),
    ]);
    let store = MemoryWorkspaceStore::from_files(files.clone());
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let (disk_registry, _) = scan_store(&store).unwrap();
    assert_eq!(registry.records, disk_registry.records);
    assert!(
        !registry
            .records
            .values()
            .any(|r| !r.is_builtin && r.kind == ResourceKind::Mesh)
    );
    for path in ["/assets/motion", "/assets/other"] {
        let uid = registry.resolve_path(path).unwrap();
        let CookedAsset::AnimationClip(clip) = DiskCooker::new(&store, &disk_registry)
            .cook_uid(uid, WEB)
            .unwrap()
        else {
            panic!("expected clip")
        };
        assert_eq!(
            clip.tracks
                .iter()
                .map(|t| t.interpolation)
                .collect::<Vec<_>>(),
            [
                Interpolation::Linear,
                Interpolation::Step,
                Interpolation::Cubic
            ]
        );
        assert!(
            clip.tracks
                .iter()
                .all(|t| t.target_node == "Root/Left/Hand" && t.node_index == Some(0))
        );
        let extracted = AssetUid::deterministic("test", path);
        files.insert(
            "assets/extracted.anim.toml".into(),
            AnimationToml::from_cooked(extracted, &clip)
                .to_toml_bytes()
                .unwrap(),
        );
        let (updated, _) = scan_workspace(&mut files).unwrap();
        let cooked = LazyCooker::new(&mut files, &updated)
            .cook_uid(extracted, WEB)
            .unwrap();
        let restored = AnimationClipAsset::decode(&cooked.encode().unwrap()).unwrap();
        assert_eq!(restored, clip);
        for (a, b) in clip.tracks.iter().zip(&restored.tracks) {
            for t in [0., 0.125, 0.5, 0.99, 1.] {
                assert_eq!(a.sample(t), b.sample(t));
            }
        }
    }
}

#[test]
fn legacy_node_animation_defaults_to_unindexed_linear() {
    let uid = AssetUid::deterministic("test", "legacy");
    let text = format!(
        r#"uid = "{uid}"
name = "Old"
duration = 1.0
[[tracks]]
target_node = ""
property = "rotation_euler"
times = [0.0, 1.0]
values = [[0.0, 0.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0]]
"#
    );
    let clip = AnimationToml::parse("old.anim.toml", text.as_bytes())
        .unwrap()
        .to_cooked()
        .unwrap();
    assert_eq!(clip.tracks[0].node_index, None);
    assert_eq!(clip.tracks[0].interpolation, Interpolation::Linear);
    assert_eq!(clip.tracks[0].sample(0.5)[0], 0.5);
}

#[test]
fn reimport_tracks_source_names_and_unique_renames_without_reusing_ambiguous_ids() {
    let source = |names: &[(&str, &str)]| serde_json::to_vec(&motion(names, 0)).unwrap();
    let mut files = BTreeMap::from([
        (
            SOURCE.to_owned(),
            source(&[("Run A", "LINEAR"), ("Run_A", "STEP")]),
        ),
        (BIN.to_owned(), motion_data(1.)),
    ]);
    let (before, _) = scan_workspace(&mut files).unwrap();
    let primary = before.resolve_path("/assets/motion").unwrap();
    let mut meta = AssetMeta::parse(META, &files[META]).unwrap();
    let second = &mut meta.model.as_mut().unwrap().sub_assets[1];
    let second_uid = second.uid;
    let extracted = AssetUid::deterministic("test", "standalone");
    second.extracted_to = Some(extracted);
    files.insert(META.into(), meta.to_toml_bytes().unwrap());
    files.insert(
        SOURCE.into(),
        source(&[("Run_A", "STEP"), ("Run A", "LINEAR")]),
    );
    let (after, _) = scan_workspace(&mut files).unwrap();
    assert_eq!(after.resolve_path("/assets/motion"), Some(primary));
    assert_eq!(after.get(primary).unwrap().sub_index, Some(1));
    assert_eq!(after.get(second_uid).unwrap().sub_index, Some(0));
    files.insert(
        SOURCE.into(),
        source(&[("Sprint", "STEP"), ("Run A", "LINEAR")]),
    );
    let (renamed, _) = scan_workspace(&mut files).unwrap();
    assert_eq!(
        renamed.resolve_path("/assets/motion.sprint"),
        Some(second_uid)
    );
    let previous = files[META].clone();
    let meta = AssetMeta::parse(META, &previous).unwrap();
    assert_eq!(
        meta.model.unwrap().sub_assets[0].extracted_to,
        Some(extracted)
    );
    files.insert(
        SOURCE.into(),
        source(&[("Sprint", "STEP"), ("Sprint", "STEP")]),
    );
    let err = scan_workspace(&mut files).unwrap_err().to_string();
    assert!(err.contains("ambiguous") && err.contains("Sprint"), "{err}");
    assert_eq!(files[META], previous);
}

#[test]
fn duplicate_full_path_and_cyclic_hierarchy_are_diagnostics() {
    for cycle in [false, true] {
        let mut doc = motion(&[("Wave", "LINEAR")], 0);
        if cycle {
            doc["nodes"][0]["children"] = json!([2]);
        } else {
            doc["nodes"][3]["name"] = json!("Left");
        }
        let mut files = BTreeMap::from([
            (SOURCE.to_owned(), serde_json::to_vec(&doc).unwrap()),
            (BIN.to_owned(), motion_data(1.)),
        ]);
        let err = scan_workspace(&mut files).unwrap_err().to_string();
        assert!(
            err.contains(if cycle { "cyclic" } else { "Root/Left/Hand" }),
            "{err}"
        );
        assert!(!files.contains_key(META));
    }
}

#[test]
fn duplicate_names_follow_distinct_tracks_across_clip_and_node_reorders() {
    let first = motion(&[("Move", "LINEAR"), ("Move", "STEP")], 0);
    let store = MemoryWorkspaceStore::from_files(BTreeMap::from([
        (SOURCE.into(), serde_json::to_vec(&first).unwrap()),
        (BIN.into(), motion_data(1.)),
    ]));
    let (before, _) = scan_store(&store).unwrap();
    let primary = before.resolve_path("/assets/motion").unwrap();
    let secondary = before.resolve_path("/assets/motion.move_1").unwrap();
    let mut next = motion(&[("Move", "STEP"), ("Move", "LINEAR")], 4);
    next["nodes"][1]["children"] = json!([4]);
    next["nodes"][3]["children"] = json!([0]);
    store
        .write_file_atomic(SOURCE, &serde_json::to_vec(&next).unwrap())
        .unwrap();
    let (after, _) = scan_store(&store).unwrap();
    assert_eq!(after.get(primary).unwrap().sub_index, Some(1));
    assert_eq!(after.get(secondary).unwrap().sub_index, Some(0));
    let CookedAsset::AnimationClip(clip) = DiskCooker::new(&store, &after)
        .cook_uid(primary, WEB)
        .unwrap()
    else {
        panic!("expected primary clip")
    };
    assert_eq!(clip.tracks[0].node_index, Some(4));
    assert_eq!(clip.tracks[0].target_node, "Root/Left/Hand");
    assert_eq!(clip.tracks[0].interpolation, Interpolation::Linear);
    let previous = store.read_file(META).unwrap();
    // Both source names still collide, but neither old track is present.
    store.write_file_atomic(BIN, &motion_data(2.)).unwrap();
    let err = scan_store(&store).unwrap_err().to_string();
    assert!(err.contains("ambiguous") && err.contains("Move"), "{err}");
    assert_eq!(store.read_file(META).unwrap(), previous);
}

fn graph_fixture() -> (BTreeMap<String, Vec<u8>>, AssetUid, AssetUid, AssetUid) {
    let mesh = build_sample_glb(&[("Root", &builtin_cube_mesh(), None)], &[], None);
    let mut files = BTreeMap::from([
        ("assets/body.glb".to_owned(), mesh),
        (
            SOURCE.to_owned(),
            serde_json::to_vec(&motion(&[("Wave", "LINEAR")], 2)).unwrap(),
        ),
        (BIN.to_owned(), motion_data(1.)),
    ]);
    let (reg, _) = scan_workspace(&mut files).unwrap();
    let rig = reg.resolve_path("/assets/body.root").unwrap();
    let clip = reg.resolve_path("/assets/motion").unwrap();
    let graph = AssetUid::deterministic("test", "graph");
    let doc = json!({
        "uid":graph, "skeleton":rig, "initial":"Idle",
        "clips":[{"name":"Wave","asset":clip,"end":1.0}],
        "states":[{"name":"Idle","pose":{"kind":"clip","clip":"Wave"}}]
    });
    files.insert(GRAPH.into(), serde_json::to_vec(&doc).unwrap());
    (files, graph, rig, clip)
}

#[test]
fn graph_cooks_with_real_dependencies_and_rechecks_when_only_external_keys_change() {
    let (mut files, graph, rig, clip) = graph_fixture();
    let scene = AssetUid::deterministic("test", "scene");
    files.insert(
        "assets/start.scene.toml".into(),
        format!(
            r#"
format = "falx.ecs"
version = 2
kind = "scene"
name = "Actor"
uid = "{scene}"
next_id = 2
[[entities]]
id = 1
[entities.components]
"falx.name" = {{value = "Actor"}}
"falx.transform" = {{}}
"falx.hierarchy" = {{order = 0}}
"falx.character_animator" = {{graph = "{graph}"}}
"#
        )
        .into_bytes(),
    );
    let store = MemoryWorkspaceStore::from_files(files.clone());
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let (disk, _) = scan_store(&store).unwrap();
    assert_eq!(registry.records, disk.records);
    assert_eq!(registry.resolve_path("/assets/hero"), Some(graph));
    assert!(registry.get(graph).unwrap().meta_file.is_none());
    let rule = record_rule_hash(&store, disk.get(graph).unwrap(), WEB).unwrap();
    let single = cook_record_uncached(&store, disk.get(graph).unwrap(), WEB).unwrap();
    let mut lazy = LazyCooker::new(&mut files, &registry);
    assert_eq!(
        single.encode().unwrap(),
        lazy.cook_uid(graph, WEB).unwrap().encode().unwrap()
    );
    for uid in [rig, clip, graph] {
        lazy.cook_uid(uid, WEB).unwrap();
    }
    assert_eq!(lazy.stats.cache_hits, 3);
    for dep in [rig, clip] {
        assert!(find_referencers(&files, dep).iter().any(|p| p == GRAPH));
        assert!(
            find_referencers_in_store(&store, dep)
                .unwrap()
                .iter()
                .any(|p| p == GRAPH)
        );
    }
    let settings = RenderSettings::default();
    let packages = build_paks_v3(
        &mut files,
        &registry,
        &[scene],
        WEB_PACKAGE_TARGET,
        &settings,
        None,
    )
    .unwrap();
    assert_eq!(
        packages,
        build_paks_v3_from_store(&store, &disk, &[scene], WEB_PACKAGE_TARGET, &settings, None)
            .unwrap()
    );
    let fs = MemoryFileSystem::from_file("game.fpak", packages["game.fpak"].clone());
    let pak = ready(PakMount::open(fs, "game.fpak", WEB_PACKAGE_TARGET)).unwrap();
    assert_eq!(pak.entries()[&graph].kind, ResourceKind::AnimationGraph);
    for dep in [rig, clip] {
        assert!(pak.entries()[&graph].dependencies.contains(&dep));
        assert!(pak.entries().contains_key(&dep));
    }
    let CookedAsset::AnimationGraph(program) = ready(pak.load_cooked(graph)).unwrap() else {
        panic!("wrong graph kind")
    };
    assert_eq!(program.source.skeleton, rig);
    assert_eq!(program.source.clips[0].asset, clip);
    let mut warm = DiskCooker::new(&store, &disk);
    warm.cook_uid(graph, WEB).unwrap();
    assert_eq!(warm.stats.cache_hits, 1);

    // A duration reduction must invalidate a warm graph even with the same glTF and graph JSON.
    files.insert(BIN.into(), motion_data(0.5));
    store.write_file_atomic(BIN, &files[BIN]).unwrap();
    let (updated, _) = scan_workspace(&mut files).unwrap();
    let (disk, _) = scan_store(&store).unwrap();
    assert_eq!(updated.records, disk.records);
    assert_ne!(
        rule,
        record_rule_hash(&store, disk.get(graph).unwrap(), WEB).unwrap()
    );
    assert_ne!(
        updated.get(clip).unwrap().source_hash,
        registry.get(clip).unwrap().source_hash
    );
    assert!(
        LazyCooker::new(&mut files, &updated)
            .cook_uid(graph, WEB)
            .is_err()
    );
    assert!(DiskCooker::new(&store, &disk).cook_uid(graph, WEB).is_err());
}

#[test]
fn invalid_graph_references_never_publish_a_program() {
    let (mut files, graph, rig, clip) = graph_fixture();
    let original: Value = serde_json::from_slice(&files[GRAPH]).unwrap();
    let model = AssetMeta::parse("body.glb.meta", &files["assets/body.glb.meta"])
        .unwrap()
        .uid;
    for (key, value) in [
        ("/skeleton", json!(model)),
        ("/skeleton", json!(AssetUid::NIL)),
        ("/skeleton", json!(clip)),
        (
            "/skeleton",
            json!(AssetUid::deterministic("test", "absent")),
        ),
        ("/clips/0/asset", json!(rig)),
        ("/clips/0/end", json!(0.)),
        ("/states/0/pose/clip", json!("unknown")),
    ] {
        let mut data = original.clone();
        *data.pointer_mut(key).unwrap() = value;
        files.insert(GRAPH.into(), serde_json::to_vec(&data).unwrap());
        let (registry, _) = scan_workspace(&mut files).unwrap();
        let err = LazyCooker::new(&mut files, &registry)
            .cook_uid(graph, WEB)
            .unwrap_err()
            .to_string();
        assert!(err.contains(GRAPH), "{err}");
    }
}
