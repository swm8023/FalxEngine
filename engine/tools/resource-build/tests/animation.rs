use falx_build::{
    cook::{
        CacheIndex, DiskCooker, LazyCooker, cache_index_rel_path, cook_record_uncached,
        cooked_cache_rel_path, record_rule_hash,
    },
    import_gltf::{build_sample_glb, builtin_cube_mesh},
    meta::{AssetMeta, CookPlatform},
    pak::{build_paks_v3, build_paks_v3_from_store},
    project::{AnimationToml, RenderSettings},
    registry::{find_referencers, find_referencers_in_store, scan_store, scan_workspace},
    store::{MemoryWorkspaceStore, WorkspaceStore},
};
use falx_runtime::{
    animation::{GraphSource, Program},
    fileloader::{
        WEB_PACKAGE_TARGET,
        cooked::{
            ANIMATION_GRAPH_MAGIC, ANIMATION_GRAPH_PLAN_VERSION, AnimationClipAsset, CookedAsset,
            decompress_fcook_if_zstd,
        },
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

#[test]
fn batch_reorder_preserves_duplicate_names_even_when_groups_share_tracks() {
    // Neither name nor content is unique across the file. Each (name, track) is.
    let names: Vec<_> = (0..32).map(|i| format!("Take {i}")).collect();
    let mut clips: Vec<_> = names
        .iter()
        .flat_map(|name| [(name.as_str(), "LINEAR"), (name.as_str(), "STEP")])
        .collect();
    let mut files = BTreeMap::from([
        (
            SOURCE.to_owned(),
            serde_json::to_vec(&motion(&clips, 2)).unwrap(),
        ),
        (BIN.to_owned(), motion_data(1.)),
    ]);
    let (first, _) = scan_workspace(&mut files).unwrap();
    let primary = first.resolve_path("/assets/motion").unwrap();
    let mut meta = AssetMeta::parse(META, &files[META]).unwrap();
    let mut expected = BTreeMap::new();
    for sub in &mut meta.model.as_mut().unwrap().sub_assets {
        let i = sub.source_index as usize;
        sub.extracted_to = Some(AssetUid::deterministic("extracted", &i.to_string()));
        expected.insert(clips[i], (sub.uid, sub.extracted_to));
    }
    assert_eq!(expected.len(), clips.len());
    files.insert(META.into(), meta.to_toml_bytes().unwrap());

    clips.reverse();
    clips.rotate_left(13);
    files.insert(
        SOURCE.into(),
        serde_json::to_vec(&motion(&clips, 2)).unwrap(),
    );
    let (reordered, _) = scan_workspace(&mut files).unwrap();
    assert_eq!(reordered.resolve_path("/assets/motion"), Some(primary));
    let meta = AssetMeta::parse(META, &files[META]).unwrap();
    let subs = meta.model.unwrap().sub_assets;
    assert_eq!(subs.len(), clips.len());
    for sub in subs {
        let identity = expected[&clips[sub.source_index as usize]];
        assert_eq!((sub.uid, sub.extracted_to), identity);
        assert_eq!(
            reordered.get(sub.uid).unwrap().sub_index,
            Some(sub.source_index)
        );
    }
    let mut cooker = LazyCooker::new(&mut files, &reordered);
    for &(name, mode) in &[clips[0], clips[1], ("Take 0", "LINEAR")] {
        let CookedAsset::AnimationClip(clip) =
            cooker.cook_uid(expected[&(name, mode)].0, WEB).unwrap()
        else {
            panic!("expected animation clip")
        };
        assert_eq!(
            clip.tracks[0].interpolation,
            if mode == "STEP" {
                Interpolation::Step
            } else {
                Interpolation::Linear
            }
        );
    }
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

fn graph_bytes(plan: &Value) -> Vec<u8> {
    let mut bytes = ANIMATION_GRAPH_MAGIC.to_vec();
    serde_json::to_writer(&mut bytes, plan).unwrap();
    bytes
}

#[test]
fn published_sweep_plan_is_recompiled_and_current_plan_is_verified() {
    // Frozen FLXAGR01 layout. The old sweep used diagonal 1-2 for this quad.
    // Do not generate it with the current compiler or its serde defaults.
    let legacy = br#"FLXAGR01{
        "source":{
            "uid":"00000000-0000-0000-0000-000000000001",
            "skeleton":"00000000-0000-0000-0000-000000000002",
            "parameters":[{"name":"x","default":{"float":0.0}},{"name":"y","default":{"float":0.0}}],
            "clips":[{"name":"A","asset":"00000000-0000-0000-0000-000000000003",
                "start":0.0,"end":1.0,"speed":1.0,"looping":true,"markers":[],"events":[],
                "curves":[],"motion":[],"motion_bone":null}],
            "states":[{"name":"Move","pose":{"kind":"blend2d","x":"x","y":"y","samples":[
                {"x":0.0,"y":0.0,"clip":"A"},{"x":0.0,"y":2.0,"clip":"A"},
                {"x":2.0,"y":0.0,"clip":"A"},{"x":2.0,"y":1.0,"clip":"A"}]}}],
            "initial":"Move","transitions":[],"masks":[],"slots":[],"actions":[],"sockets":[]
        },
        "actions":{"names":{},"bindings":[],"tracks":[[]]},
        "parameters":{"x":0,"y":1},"initial":0,
        "states":[{"pose":{"Plane":{"x":0,"y":1,"points":[
            {"clip":0,"position":[0.0,0.0]},{"clip":0,"position":[0.0,2.0]},
            {"clip":0,"position":[2.0,0.0]},{"clip":0,"position":[2.0,1.0]}],
            "triangles":[[0,1,2],[1,2,3]],"hull":[[0,2],[2,3],[0,1],[1,3]]}},"exits":[]}],
        "marker_origins":[0]
    }"#;
    let mut old: Value = serde_json::from_slice(&legacy[8..]).unwrap();
    let fresh = Program::compile(serde_json::from_value(old["source"].clone()).unwrap()).unwrap();
    let upgraded = CookedAsset::decode_auto(legacy).unwrap();
    assert_eq!(
        upgraded.dependencies(),
        [fresh.source.skeleton, fresh.source.clips[0].asset]
    );
    let encoded = upgraded.encode().unwrap();
    assert_eq!(
        encoded,
        CookedAsset::AnimationGraph(fresh).encode().unwrap()
    );
    assert_eq!(&encoded[..8], b"FLXAGR01");
    let mut current: Value = serde_json::from_slice(&encoded[8..]).unwrap();
    assert_eq!(current["plan_version"], ANIMATION_GRAPH_PLAN_VERSION);
    let triangles = "/states/0/pose/Plane/triangles";
    assert_ne!(current.pointer(triangles), old.pointer(triangles));
    assert_eq!(
        CookedAsset::decode_auto(&encoded)
            .unwrap()
            .encode()
            .unwrap(),
        encoded
    );

    // The old indices are obsolete. Only the validated source may reach playback.
    *old.pointer_mut(triangles).unwrap() = json!([[999, 0, 1]]);
    assert_eq!(
        CookedAsset::decode_auto(&graph_bytes(&old))
            .unwrap()
            .encode()
            .unwrap(),
        encoded
    );
    old["plan_version"] = json!(0);
    assert!(CookedAsset::decode_auto(&graph_bytes(&old)).is_err());
    old.as_object_mut().unwrap().remove("plan_version");
    let mut disguised = old.clone();
    disguised["source"]["pose_graph"] = json!({"nodes":[
        {"kind":"machine","id":"base","position":[0,0]},
        {"kind":"output","id":"out","position":[1,0],"input":"base"}
    ]});
    assert!(CookedAsset::decode_auto(&graph_bytes(&disguised)).is_err());
    old["source"]["states"][0]["pose"]["samples"][0]["clip"] = json!("missing");
    assert!(CookedAsset::decode_auto(&graph_bytes(&old)).is_err());

    *current.pointer_mut(triangles).unwrap() = json!([[999, 0, 1]]);
    assert!(CookedAsset::decode_auto(&graph_bytes(&current)).is_err());
    current.as_object_mut().unwrap().remove("plan_version");
    assert!(CookedAsset::decode_auto(&graph_bytes(&current)).is_err());
}

fn verify_published_graph(bytes: &[u8]) -> Value {
    let original: Value = serde_json::from_slice(&bytes[8..]).unwrap();
    let upgraded = CookedAsset::decode_auto(bytes).unwrap().encode().unwrap();
    let mut expected = original.clone();
    expected["plan_version"] = json!(ANIMATION_GRAPH_PLAN_VERSION);
    assert_eq!(
        serde_json::from_slice::<Value>(&upgraded[8..]).unwrap(),
        expected
    );
    original
}

#[test]
fn published_v2_plan_is_verified_before_upgrading_without_a_pose_graph() {
    // Freeze the original V2 wire shape, independently of today's compiler.
    let v2 = br#"FLXAGR01{
        "plan_version":2,
        "source":{
            "uid":"00000000-0000-0000-0000-000000000001",
            "skeleton":"00000000-0000-0000-0000-000000000002",
            "parameters":[],
            "clips":[{"name":"A","asset":"00000000-0000-0000-0000-000000000003",
                "start":0.0,"end":1.0,"speed":1.0,"looping":true,"markers":[],"events":[],
                "curves":[],"motion":[],"motion_bone":null}],
            "states":[{"name":"Idle","pose":{"kind":"reference","name":"Base"}}],
            "groups":[{"name":"Ground","initial":"Idle","members":["Idle"]}],
            "poses":[{"name":"Base","pose":{"kind":"clip","clip":"A"}}],
            "layout":{},"ik":[],"initial":"Ground",
            "transitions":[],"masks":[],"slots":[],"actions":[],"sockets":[]
        },
        "actions":{"names":{},"bindings":[],"tracks":[[]]},
        "parameters":{},"initial":0,
        "states":[{"pose":{"Shared":0},"exits":[],"groups":[0]}],
        "marker_origins":[0],"poses":[{"Clip":0}],"group_exits":[[]],"global_exits":[]
    }"#;
    let original = verify_published_graph(v2);

    for path in ["/initial", "/states/0/groups/0", "/poses/0/Clip"] {
        let mut forged = original.clone();
        *forged.pointer_mut(path).unwrap() = json!(999);
        assert!(
            CookedAsset::decode_auto(&graph_bytes(&forged)).is_err(),
            "{path}"
        );
    }
    // A V2 document never emitted either optional V3 field, even as null.
    for (path, field) in [("", "pose_plan"), ("/source", "pose_graph")] {
        let mut forged = original.clone();
        forged.pointer_mut(path).unwrap()[field] = Value::Null;
        assert!(
            CookedAsset::decode_auto(&graph_bytes(&forged)).is_err(),
            "{field}"
        );
    }
}

#[test]
fn published_v3_pose_dag_is_verified_before_upgrading() {
    // Frozen FLXAGR01 validated by the V3 Web editor. Source order differs
    // from execution order, including a blend with two distinct predecessors.
    let v3 = br#"FLXAGR01{
        "plan_version":3,
        "source":{
            "uid":"00000000-0000-0000-0000-000000000011",
            "skeleton":"00000000-0000-0000-0000-000000000012",
            "parameters":[],
            "clips":[{"name":"A","asset":"00000000-0000-0000-0000-000000000013",
                "start":0.0,"end":1.0,"speed":1.0,"looping":true,"markers":[],"events":[],
                "curves":[],"motion":[],"motion_bone":null}],
            "states":[{"name":"Idle","pose":{"kind":"clip","clip":"A"}}],
            "groups":[],"poses":[],"layout":{},"ik":[],
            "pose_graph":{"nodes":[
                {"id":"out","position":[3.0,0.0],"kind":"output","input":"mix"},
                {"id":"base","position":[0.0,0.0],"kind":"machine"},
                {"id":"rest","position":[0.0,1.0],"kind":"rest"},
                {"id":"mix","position":[2.0,0.0],"kind":"blend","a":"base","b":"rest",
                    "alpha":0.25,"parameter":null,"mask":null,"additive":false}
            ]},
            "initial":"Idle","transitions":[],"masks":[],"slots":[],"actions":[],"sockets":[]
        },
        "actions":{"names":{},"bindings":[],"tracks":[[]]},
        "pose_plan":[{"node":1,"op":"Machine"},{"node":2,"op":"Rest"},
            {"node":3,"op":{"Blend":{"a":0,"b":1,"alpha":0.25,"parameter":null,"mask":null,"additive":false}}},
            {"node":0,"op":{"Output":{"input":2}}}],
        "parameters":{},"initial":0,
        "states":[{"pose":{"Clip":0},"exits":[],"groups":[]}],
        "marker_origins":[0],"poses":[],"group_exits":[],"global_exits":[]
    }"#;
    let original = verify_published_graph(v3);
    for (path, value) in [
        ("/pose_plan/2/op/Blend/b", json!(0)),
        ("/pose_plan/2/op", json!({"Inertial":{"input":0}})),
        ("/pose_plan/3/op/Output/input", json!(1)),
        ("/pose_plan", Value::Null),
        ("/source/pose_graph/nodes/3/alpha", json!(0.75)),
        ("/plan_version", json!(2)),
    ] {
        let mut forged = original.clone();
        *forged.pointer_mut(path).unwrap() = value;
        assert!(
            CookedAsset::decode_auto(&graph_bytes(&forged)).is_err(),
            "{path}"
        );
    }
}

fn add_end_clip(files: &mut BTreeMap<String, Vec<u8>>) -> AssetUid {
    files.insert(
        SOURCE.into(),
        serde_json::to_vec(&motion(&[("Wave", "LINEAR"), ("End", "STEP")], 2)).unwrap(),
    );
    let (registry, _) = scan_workspace(files).unwrap();
    registry.resolve_path("/assets/motion.end").unwrap()
}

#[test]
fn graph_cook_binds_nested_poses_segments_and_ik_and_follows_segment_dependencies() {
    let (mut files, graph, rig, clip) = graph_fixture();
    let end = add_end_clip(&mut files);
    let doc = json!({
        "uid":graph, "skeleton":rig, "initial":"RootMachine",
        "clips":[{"name":"Wave","asset":clip,"end":1.0},
                 {"name":"Finish","asset":end,"end":1.0,"looping":false}],
        "groups":[{"name":"RootMachine","initial":"Ground","members":["Ground"]},
                  {"name":"Ground","initial":"Idle","members":["Idle"]}],
        "poses":[{"name":"Base","pose":{"kind":"clip","clip":"Wave"}}],
        "states":[{"name":"Idle","pose":{"kind":"reference","name":"Base"}}],
        "layout":{"Idle":[8.0,-2.0]},
        "slots":[{"name":"Upper"}],
        "actions":[{"name":"Combo","slot":"Upper","clip":"Wave","segments":[
            {"name":"Stop","clip":"Finish","blend":0.1,"cancel":[[0.2,0.4]]}]}],
        "ik":[{"kind":"aim","name":"Look","bone":"Root","axis":[0,1,0],"direction":[1,0,0],"weight":0.75}]
    });
    files.insert(GRAPH.into(), serde_json::to_vec(&doc).unwrap());
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let store = MemoryWorkspaceStore::from_files(files.clone());
    let disk = DiskCooker::new(&store, &registry)
        .cook_uid(graph, WEB)
        .unwrap();
    let cooked = LazyCooker::new(&mut files, &registry)
        .cook_uid(graph, WEB)
        .unwrap();
    let mut dependencies = [rig, clip, end];
    dependencies.sort();
    assert_eq!(cooked.dependencies(), dependencies);
    assert!(find_referencers(&files, end).iter().any(|p| p == GRAPH));
    let encoded = cooked.encode().unwrap();
    assert_eq!(disk.encode().unwrap(), encoded);
    let current: Value = serde_json::from_slice(&encoded[8..]).unwrap();
    let CookedAsset::AnimationGraph(program) = CookedAsset::decode_auto(&encoded).unwrap() else {
        panic!("expected an animation graph")
    };
    assert_eq!(
        program.source,
        serde_json::from_value::<GraphSource>(doc.clone()).unwrap()
    );
    for (path, invalid) in [
        ("/actions/bindings/0/segments/0/clip", json!(0)),
        ("/states/0/groups/0", json!(999)),
        ("/initial", json!(999)),
        ("/plan_version", json!(0)),
        ("/plan_version", json!(1)),
        ("/plan_version", json!(ANIMATION_GRAPH_PLAN_VERSION + 1)),
        ("/plan_version", Value::Null),
    ] {
        let mut forged = current.clone();
        *forged.pointer_mut(path).unwrap() = invalid;
        assert!(
            CookedAsset::decode_auto(&graph_bytes(&forged)).is_err(),
            "{path}"
        );
    }
    for (path, invalid) in [
        ("/groups/1/initial", json!("Missing")),
        ("/poses/0/pose/clip", json!("Missing")),
        ("/actions/0/segments/0/clip", json!("Missing")),
        ("/actions/0/segments/0/cancel", json!([[0.1, 1.1]])),
        ("/ik/0/bone", json!("Missing")),
    ] {
        let mut bad = doc.clone();
        *bad.pointer_mut(path).unwrap() = invalid;
        files.insert(GRAPH.into(), serde_json::to_vec(&bad).unwrap());
        let (registry, _) = scan_workspace(&mut files).unwrap();
        let err = LazyCooker::new(&mut files, &registry)
            .cook_uid(graph, WEB)
            .unwrap_err();
        assert!(err.to_string().contains(GRAPH), "{path}: {err}");
    }
}

#[test]
fn v3_rejects_each_v4_node_even_with_matching_instructions() {
    let (files, _, _, _) = graph_fixture();
    let mut source: Value = serde_json::from_slice(&files[GRAPH]).unwrap();
    let legs = json!([{
        "thigh":"Thigh","shin":"Shin","ankle":"Ankle","pole":[0,0,1],"sole_height":0.05
    }]);
    for mut node in [
        json!({"kind":"inertial","duration":0.2}),
        json!({"kind":"gait","pelvis":"Pelvis","spine":"Spine","legs":legs,
               "stride":1.2,"yaw":0.3}),
        json!({"kind":"ground","pelvis":"Pelvis","legs":legs,"plant":0.04,
               "release":0.1,"max_distance":0.5,"max_pelvis":0.2}),
    ] {
        node["id"] = json!("stage");
        node["position"] = json!([1, 0]);
        node["input"] = json!("base");
        source["pose_graph"] = json!({"nodes":[
            {"id":"base","position":[0,0],"kind":"machine"},
            node,
            {"id":"out","position":[2,0],"kind":"output","input":"stage"}
        ]});
        let program = Program::compile(serde_json::from_value(source.clone()).unwrap()).unwrap();
        let bytes = CookedAsset::AnimationGraph(program).encode().unwrap();
        let decoded = CookedAsset::decode_auto(&bytes).unwrap();
        assert_eq!(decoded.encode().unwrap(), bytes);
        let mut downgraded: Value = serde_json::from_slice(&bytes[8..]).unwrap();
        downgraded["plan_version"] = json!(3);
        assert!(
            CookedAsset::decode_auto(&graph_bytes(&downgraded)).is_err(),
            "{node}"
        );
    }
}

#[test]
fn v4_inertial_dag_round_trips_through_pak_and_rejects_tampering_and_downgrades() {
    let (mut files, graph, rig, clip) = graph_fixture();
    let extra = add_end_clip(&mut files);
    // Deliberately put the output first. Only the DAG references the second clip.
    let mut source: Value = serde_json::from_slice(&files[GRAPH]).unwrap();
    source["clips"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"End","asset":extra,"end":1.0}));
    source["parameters"] = json!([{"name":"Weight","default":{"float":0.25}}]);
    source["masks"] = json!([{"name":"Body","branches":[{"bone":"Root"}]}]);
    source["slots"] = json!([{"name":"Upper","mask":"Body"}]);
    source["pose_graph"] = json!({"nodes":[
        {"id":"out","position":[5,0],"kind":"output","input":"ik"},
        {"id":"layer","position":[1,0],"kind":"slot","slot":"Upper","input":"base"},
        {"id":"extra","position":[1,1],"kind":"clip","clip":"End"},
        {"id":"base","position":[0,0],"kind":"machine"},
        {"id":"ik","position":[4,0],"kind":"ik","input":"smooth"},
        {"id":"mix","position":[2,0],"kind":"blend","a":"layer","b":"extra",
            "alpha":0.5,"parameter":"Weight","mask":"Body"},
        {"id":"smooth","position":[3,0],"kind":"inertial","input":"mix","duration":0.15}
    ]});
    files.insert(GRAPH.into(), serde_json::to_vec(&source).unwrap());
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let store = MemoryWorkspaceStore::from_files(files.clone());
    let settings = RenderSettings::default();
    let paks = build_paks_v3(
        &mut files,
        &registry,
        &[graph],
        WEB_PACKAGE_TARGET,
        &settings,
        None,
    )
    .unwrap();
    assert_eq!(
        paks,
        build_paks_v3_from_store(
            &store,
            &registry,
            &[graph],
            WEB_PACKAGE_TARGET,
            &settings,
            None
        )
        .unwrap()
    );
    let fs = MemoryFileSystem::from_file("game.fpak", paks["game.fpak"].clone());
    let pak = ready(PakMount::open(fs, "game.fpak", WEB_PACKAGE_TARGET)).unwrap();
    let mut deps = [rig, clip, extra];
    deps.sort();
    assert_eq!(pak.entries()[&graph].dependencies, deps);
    assert!(pak.entries().contains_key(&extra));
    let payload = ready(pak.read_cooked_bytes(graph)).unwrap();
    let raw = decompress_fcook_if_zstd(&payload).unwrap();
    let loaded = ready(pak.load_cooked(graph)).unwrap();
    assert_eq!(loaded.encode().unwrap().as_slice(), raw.as_ref());
    let plan: Value = serde_json::from_slice(&raw[8..]).unwrap();
    assert_eq!(plan["plan_version"], 4);
    let instructions = plan["pose_plan"].as_array().unwrap();
    assert_eq!(instructions.len(), 7);
    assert_eq!(
        instructions[4],
        json!({"node":6,"op":{"Inertial":{"input":3}}})
    );
    assert_eq!(instructions.last().unwrap()["node"], 0);
    let CookedAsset::AnimationGraph(program) = loaded else {
        panic!("expected an animation graph")
    };
    assert_eq!(
        program.source,
        serde_json::from_value::<GraphSource>(source.clone()).unwrap()
    );

    // Bypass IK with an otherwise in-range predecessor. Bounds checks alone
    // cannot detect this change to the authored connections.
    let mut rerouted = plan.clone();
    let output = rerouted["pose_plan"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap();
    let input = output.pointer_mut("/op/Output/input").unwrap();
    assert_eq!(*input, 5);
    *input = json!(4);
    assert!(CookedAsset::decode_auto(&graph_bytes(&rerouted)).is_err());

    let mut invalid_duration = plan.clone();
    invalid_duration["source"]["pose_graph"]["nodes"][6]["duration"] = json!(0.0);
    assert!(CookedAsset::decode_auto(&graph_bytes(&invalid_duration)).is_err());

    // Changing only the version of a self-consistent V4 plan must fail too.
    for version in [2, 3, 4] {
        let mut forged = plan.clone();
        forged["plan_version"] = json!(version);
        if version < 4 {
            assert!(CookedAsset::decode_auto(&graph_bytes(&forged)).is_err());
        }
        forged["pose_plan"][4]["op"]["Inertial"]["input"] = json!(0);
        assert!(CookedAsset::decode_auto(&graph_bytes(&forged)).is_err());
        forged.as_object_mut().unwrap().remove("pose_plan");
        assert!(CookedAsset::decode_auto(&graph_bytes(&forged)).is_err());
    }
    let mut stripped = plan;
    stripped.as_object_mut().unwrap().remove("plan_version");
    assert!(CookedAsset::decode_auto(&graph_bytes(&stripped)).is_err());

    source["pose_graph"]["nodes"][0]["input"] = json!("out");
    files.insert(GRAPH.into(), serde_json::to_vec(&source).unwrap());
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let err = LazyCooker::new(&mut files, &registry)
        .cook_uid(graph, WEB)
        .unwrap_err();
    assert!(err.to_string().contains(GRAPH), "{err}");
}

#[test]
fn graph_cache_rebuilds_obsolete_rules_and_same_length_corruption() {
    let (mut files, graph, _, _) = graph_fixture();
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let fresh = LazyCooker::new(&mut files, &registry)
        .cook_uid(graph, WEB)
        .unwrap();
    let cache = cooked_cache_rel_path(WEB, graph);
    let index = cache_index_rel_path(WEB);
    let bytes = files[&cache].clone();
    for version in [1, 2, 3] {
        let mut previous = CacheIndex::parse(&files[&index]).unwrap();
        let entry = previous.entries.get_mut(&graph).unwrap();
        let hash = entry.rule_hash.strip_prefix("animgraph4:").unwrap();
        entry.rule_hash = format!("animgraph{version}:{hash}");
        files.insert(index.clone(), previous.to_json_bytes().unwrap());
        let mut lazy = LazyCooker::new(&mut files, &registry);
        assert_eq!(
            lazy.cook_uid(graph, WEB).unwrap().encode().unwrap(),
            fresh.encode().unwrap()
        );
        assert_eq!(lazy.stats.cache_misses, 1);
    }

    files.get_mut(&cache).unwrap()[0] ^= 1;
    let store = MemoryWorkspaceStore::from_files(files.clone());
    let mut disk = DiskCooker::new(&store, &registry);
    assert_eq!(disk.cook_uid_bytes(graph, WEB).unwrap().1, bytes);
    assert_eq!(disk.stats.cache_misses, 1);
    assert_eq!(store.read_file(&cache).unwrap(), bytes);
    let mut lazy = LazyCooker::new(&mut files, &registry);
    assert_eq!(
        lazy.cook_uid(graph, WEB).unwrap().encode().unwrap(),
        fresh.encode().unwrap()
    );
    assert_eq!(lazy.stats.cache_misses, 1);
    assert_eq!(files[&cache], bytes);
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

mod character_columns {
    use super::*;
    use falx_build::{
        partition::{BuiltMap, ColumnCook},
        project::SceneToml,
        registry::AssetRegistry,
    };
    use falx_runtime::{
        animation::{CharacterAnimator, RuntimeAnimator, SkinPart, SocketBinding},
        ecs::{ColumnWrite, EcsWorld},
        fileloader::{
            ecs_asset::{Document, FalxComponent, Record},
            world_format::{
                cell_codec::Purpose,
                columns::{scene_registry, variable_rows},
            },
        },
        foundation::Result,
        scene::{
            AssetStore, Name, Pose,
            components::{AnimatorSpec, Hierarchy, TransformAnimator, columns::ScenePlacement},
            hierarchy,
        },
    };

    fn source(graph: AssetUid) -> SceneToml {
        let mut doc = SceneToml::new(
            AssetUid::deterministic("test", "cast"),
            "Cast".into(),
            vec![],
        );
        doc.next_id = 7;
        for (id, parent, order) in [
            (1, None, 0),
            (2, None, 1),
            (3, Some(1), 3),
            (4, Some(1), 2),
            (5, Some(1), 7),
            (6, None, 2),
        ] {
            let mut row = Record::new(id);
            row.put(Name(format!("item{id}")));
            row.put(Hierarchy { parent, order });
            row.put(Pose::default());
            match id {
                1 => row.put(CharacterAnimator {
                    graph,
                    root_motion: true,
                    stride: 513,
                    critical: false,
                }),
                2 => row.put(CharacterAnimator {
                    critical: true,
                    ..CharacterAnimator::new(graph)
                }),
                3 => row.put(SkinPart { skin: 7 }),
                4 | 5 => row.put(SocketBinding {
                    socket: if id == 4 { "右手" } else { "hat" }.into(),
                }),
                _ => {}
            }
            doc.entities.push(row);
        }
        doc
    }

    fn cook(doc: &Document, assets: &AssetRegistry, purpose: Purpose) -> Result<BuiltMap> {
        ColumnCook::new()?.build_map_incremental(
            doc,
            assets,
            WEB,
            purpose,
            &BTreeMap::new(),
            |_| panic!("a graph reference must not open geometry during Cell Cook"),
        )
    }

    #[test]
    fn actor_parts_and_sockets_roundtrip_all_cell_purposes() -> Result<()> {
        let (mut files, graph, _, _) = graph_fixture();
        let (assets, _) = scan_workspace(&mut files)?;
        let doc = SceneToml::parse("cast.scene.toml", &source(graph).to_toml_bytes()?)?;
        let reader = scene_registry()?;
        let store = AssetStore::default();
        let mut world = EcsWorld::new();
        let baseline = world.entity_count();
        for purpose in [Purpose::Edit, Purpose::Play, Purpose::Release] {
            let map = cook(&doc, &assets, purpose)?;
            let root = map.entry.manifest.persistent_cell;
            let raw = &map.cells[&root];
            let cell = map.entry.decode_cell_v8(root, raw, &reader)?;
            assert_eq!(map.dependencies, [graph].into());
            assert_eq!(map.reuse[&root].resources, [graph]);
            assert_eq!(cell.dependencies.len(), 1);
            let dep = cell.dependencies[0];
            assert_eq!((dep.uid, dep.kind), (graph, ResourceKind::AnimationGraph));
            assert_eq!(cell.batches.len(), 4);
            let batch = |id| cell.batches.iter().find(|b| b.ids.contains(&id)).unwrap();
            let data = |id, key| {
                &batch(id)
                    .columns
                    .iter()
                    .find(|c| c.key == key)
                    .unwrap()
                    .data[..]
            };
            assert_eq!(data(1, CharacterAnimator::KEY).len(), 2 * 10);
            assert_eq!(data(3, SkinPart::KEY), 7_u32.to_le_bytes());
            let sockets = variable_rows(data(4, SocketBinding::KEY), 2)?.collect::<Vec<_>>();
            assert_eq!(sockets, ["右手".as_bytes(), b"hat"]);
            assert_eq!(batch(6).columns.len(), 4);
            let mut placed = map
                .entry
                .prepare_cell_v8(root, raw, &reader)?
                .stage(&mut world, ScenePlacement::new(cell.cell_id, &store))?;
            for (component, mode, writes) in [
                (
                    world.component_id::<CharacterAnimator>(),
                    ColumnWrite::Bulk,
                    1,
                ),
                (world.component_id::<SkinPart>(), ColumnWrite::Bulk, 1),
                (world.component_id::<SocketBinding>(), ColumnWrite::Owned, 2),
            ] {
                let stats = placed
                    .columns
                    .stats
                    .iter()
                    .flat_map(|b| &b.columns)
                    .find(|c| Some(c.component_id) == component)
                    .unwrap();
                assert_eq!((stats.mode, stats.writes), (mode, writes));
            }
            let entity = |id| placed.columns.entity(id).unwrap();
            assert_eq!(
                hierarchy::children(&world, entity(1)),
                &[entity(4), entity(3), entity(5)]
            );
            for row in &doc.entities {
                let e = entity(row.id);
                assert_eq!(
                    world.get::<CharacterAnimator>(e),
                    row.read::<CharacterAnimator>()?.as_ref()
                );
                assert_eq!(
                    world.get::<SocketBinding>(e),
                    row.read::<SocketBinding>()?.as_ref()
                );
                assert_eq!(world.get::<SkinPart>(e), row.read::<SkinPart>()?.as_ref());
                assert_eq!(
                    hierarchy::parent(&world, e),
                    row.require::<Hierarchy>()?.parent.map(entity)
                );
                assert!(world.get::<RuntimeAnimator>(e).is_none());
                assert!(world.get::<TransformAnimator>(e).is_none());
                if purpose == Purpose::Edit {
                    assert_eq!(Record::capture(&world, e)?, *row);
                }
            }
            placed.unload(&mut world)?;
            assert_eq!(world.entity_count(), baseline);
        }
        Ok(())
    }

    #[test]
    fn v8_play_samples_a_graph_socket_and_an_independent_transform_then_restores_edit() -> Result<()>
    {
        use falx_runtime::{
            application::Application,
            fileloader::mount::{ColumnCell, ColumnMap},
            foundation::WorldId,
            gameplay::{PlayConfig, WORLD_PLAY},
        };
        let (mut files, graph, rig, clip) = graph_fixture();
        let mut program: Value = serde_json::from_slice(&files[GRAPH]).unwrap();
        program["sockets"] = json!([{"name":"右手","bone":"Root"}]);
        files.insert(GRAPH.into(), serde_json::to_vec(&program).unwrap());
        let (assets, _) = scan_workspace(&mut files)?;
        let mut scene = source(graph);
        scene.entities.retain(|r| matches!(r.id, 1 | 4 | 6));
        scene.entities[0].put(CharacterAnimator::new(graph));
        scene.entities[2].put(AnimatorSpec {
            clip,
            speed: 2.,
            playing: true,
            looping: true,
        });
        let doc = SceneToml::parse("cast.scene.toml", &scene.to_toml_bytes()?)?;
        let root = |purpose| -> Result<ColumnCell> {
            let map = cook(&doc, &assets, purpose)?;
            assert_eq!(map.dependencies, [graph, clip].into());
            let key = falx_build::partition::world_manifest_uid_for_scene(doc.uid);
            let reader = ColumnMap::decode(key, &map.entry.encode()?)?;
            let wire = reader.manifest.persistent_cell;
            let reader = if purpose == Purpose::Play {
                reader.isolated_play(|id| AssetUid::deterministic("play", &id.to_string()))?
            } else {
                reader
            };
            reader.prepare_cell_as(reader.manifest.persistent_cell, wire, &map.cells[&wire])
        };
        let mut app = Application::default();
        let edit = WorldId(1);
        app.mount_column_map(root(Purpose::Edit)?, None, 640, 480)?;
        app.set_active_world(edit)?;
        let original = app.worlds[&edit].instance_id;
        let config = PlayConfig {
            world_id: WORLD_PLAY,
            ..Default::default()
        };
        app.mount_column_map(root(Purpose::Play)?, Some(config), 640, 480)?;
        let mut cooker = LazyCooker::new(&mut files, &assets);
        for uid in [graph, rig, clip] {
            app.install_streamed_asset(uid, cooker.cook_uid(uid, WEB)?);
        }
        app.simulate(0.05)?;
        let world = &app.worlds[&WORLD_PLAY];
        let entity = |id| world.source_id_to_entity[&id];
        let actor = world.ecs.get::<RuntimeAnimator>(entity(1)).unwrap();
        assert!(actor.error.is_none() && actor.solved > 0);
        let socket = actor.player.socket("右手").unwrap().w_axis;
        let child = world.ecs.get::<Pose>(entity(4)).unwrap();
        assert_eq!(child.translation, socket.truncate().to_array());
        assert!((socket.x - 0.05).abs() < 1e-5);
        let ordinary = world.ecs.get::<Pose>(entity(6)).unwrap();
        assert!((ordinary.translation[0] - 0.1).abs() < 1e-5);
        assert!(world.ecs.get::<TransformAnimator>(entity(1)).is_none());
        assert!(world.ecs.get::<RuntimeAnimator>(entity(6)).is_none());
        app.stop_play_session(Some(edit));
        assert!(!app.worlds.contains_key(&WORLD_PLAY));
        let world = &app.worlds[&edit];
        assert_eq!(world.instance_id, original);
        for row in &doc.entities {
            let e = world.source_id_to_entity[&row.id];
            assert_eq!(*world.ecs.get::<Pose>(e).unwrap(), row.require::<Pose>()?);
        }
        Ok(())
    }

    #[test]
    fn invalid_character_columns_are_rejected_before_placement() -> Result<()> {
        use falx_runtime::{
            fileloader::world_format::columns::Column, foundation::binary::sha256,
            scene::components::columns::PreparedScene,
        };
        let (mut files, graph, _, clip) = graph_fixture();
        let (assets, _) = scan_workspace(&mut files)?;
        let mut doc = source(graph);
        doc.entities[5].put(AnimatorSpec {
            clip,
            speed: 1.,
            playing: true,
            looping: false,
        });
        let map = cook(&doc, &assets, Purpose::Play)?;
        let root = map.entry.manifest.persistent_cell;
        let raw = &map.cells[&root];
        let reader = scene_registry()?;
        let mut cell = map.entry.decode_cell_v8(root, raw, &reader)?;
        let store = AssetStore::default();
        let mut world = EcsWorld::new();
        let base = world.entity_count();
        let mut reject = |bytes: &[u8], expected: &str| {
            let error = PreparedScene::decode("cast", bytes, &reader, Purpose::Play, "web")
                .and_then(|p| p.stage(&mut world, ScenePlacement::new(cell.cell_id, &store)))
                .err()
                .expect("invalid animation columns were installed");
            assert!(error.0.contains(expected), "{error}");
            assert_eq!(world.entity_count(), base);
        };
        let column = |key| {
            cell.batches
                .iter()
                .flat_map(|b| &b.columns)
                .find(|c| c.key == key)
                .unwrap()
        };
        let clip_index = cell
            .dependencies
            .iter()
            .position(|dep| dep.uid == clip)
            .unwrap() as u32;
        let actor = &column(CharacterAnimator::KEY).data;
        let start = raw
            .windows(actor.len())
            .position(|b| b == actor.as_ref())
            .unwrap();
        let socket = raw
            .windows("右手".len())
            .position(|b| b == "右手".as_bytes())
            .unwrap();
        // Reframe malformed rows so the column validators see them.
        for (offset, value, expected) in [
            (start, u32::MAX.to_le_bytes().to_vec(), "missing dependency"),
            (
                start,
                clip_index.to_le_bytes().to_vec(),
                "expected AnimationGraph",
            ),
            (start + 4, vec![2], "invalid boolean"),
            (start + 5, vec![0; 4], "stride"),
            (start + 9, vec![2], "invalid boolean"),
            (socket, vec![0xff], "UTF-8"),
        ] {
            let mut bad = raw.clone();
            bad[offset..offset + value.len()].copy_from_slice(&value);
            let hash = sha256(&bad[48..]);
            bad[16..48].copy_from_slice(&hash);
            reject(&bad, expected);
        }
        // Both columns are valid on their own but cannot drive the same Pose.
        let transform = column(TransformAnimator::KEY).data.repeat(2);
        cell.batches
            .iter_mut()
            .find(|b| b.ids.contains(&1))
            .unwrap()
            .columns
            .push(Column::new(TransformAnimator::KEY, transform));
        reject(&cell.encode(&reader)?, "single animator");
        Ok(())
    }

    #[test]
    fn invalid_character_sources_cannot_produce_a_cell() -> Result<()> {
        let (mut files, graph, _, clip) = graph_fixture();
        let (assets, _) = scan_workspace(&mut files)?;
        let absent = AssetUid::deterministic("test", "absent");
        for (id, stride, transform, expected) in [
            (AssetUid::NIL, 1, false, "valid character graph"),
            (absent, 1, false, "missing dependency"),
            (clip, 1, false, "expected AnimationGraph"),
            (graph, 0, false, "positive stride"),
            (graph, 1, true, "single animator"),
        ] {
            let mut doc = source(id);
            doc.entities[0].put(CharacterAnimator {
                stride,
                ..CharacterAnimator::new(id)
            });
            if transform {
                doc.entities[0].put(AnimatorSpec {
                    clip,
                    speed: 1.,
                    playing: true,
                    looping: true,
                });
            }
            let err = cook(&doc, &assets, Purpose::Play).err().unwrap();
            assert!(err.0.contains(expected), "{err}");
        }
        Ok(())
    }
}
