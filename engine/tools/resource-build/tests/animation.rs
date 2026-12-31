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
        assert!(clip.is_compressed(), "cooked clip must use FLXANM02 compression");
        let unpacked = clip.to_uncompressed();
        assert_eq!(
            unpacked
                .tracks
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
            unpacked
                .tracks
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
        assert!(restored.is_compressed());
        assert_eq!(restored.track_count(), clip.track_count());
        for idx in 0..clip.track_count() {
            for t in [0., 0.125, 0.5, 0.99, 1.] {
                let a = clip.sample_track(idx, t);
                let b = restored.sample_track(idx, t);
                for c in 0..4 {
                    assert!(
                        (a[c] - b[c]).abs() <= 1e-3,
                        "track {idx} t={t} c={c}: a={} b={}",
                        a[c],
                        b[c]
                    );
                }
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
    assert_eq!(clip.track_meta(0).unwrap().1, Some(4));
    assert_eq!(clip.track_meta(0).unwrap().0, "Root/Left/Hand");
    assert_eq!(clip.track_meta(0).unwrap().3, Interpolation::Linear);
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
            clip.track_meta(0).unwrap().3,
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

fn assert_flxagr02_header(bytes: &[u8]) {
    assert!(bytes.len() > 20, "FLXAGR02 payload too short");
    assert_eq!(&bytes[..8], ANIMATION_GRAPH_MAGIC);
    assert_eq!(&bytes[..8], b"FLXAGR02");
    assert_eq!(
        u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
        ANIMATION_GRAPH_PLAN_VERSION
    );
    assert_eq!(ANIMATION_GRAPH_PLAN_VERSION, 6);
    let digest = falx_runtime::foundation::binary::sha256(&bytes[20..]);
    assert_eq!(&bytes[12..20], &digest[..8]);
}

fn assert_rejects_header_and_payload_tampering(bytes: &[u8]) {
    for magic in [b"FLXAGR01", b"FLXAGR99"] {
        let mut bad = bytes.to_vec();
        bad[..8].copy_from_slice(magic);
        assert!(CookedAsset::decode_auto(&bad).is_err());
        assert!(CookedAsset::decode(ResourceKind::AnimationGraph, &bad).is_err());
    }
    for version in [0_u32, 1, 2, 3, 4, 5, ANIMATION_GRAPH_PLAN_VERSION + 1] {
        let mut bad = bytes.to_vec();
        bad[8..12].copy_from_slice(&version.to_le_bytes());
        assert!(CookedAsset::decode_auto(&bad).is_err(), "version {version}");
    }
    for len in [0, 8, 12, 19, 20, bytes.len() - 1] {
        assert!(
            CookedAsset::decode_auto(&bytes[..len]).is_err(),
            "len {len}"
        );
    }
    let mut tampered = bytes.to_vec();
    let mid = 20 + (tampered.len() - 20) / 2;
    tampered[mid] ^= 0x01;
    assert!(CookedAsset::decode_auto(&tampered).is_err());

    let mut trailing = bytes.to_vec();
    trailing.push(0);
    assert!(CookedAsset::decode_auto(&trailing).is_err());
    let digest = falx_runtime::foundation::binary::sha256(&trailing[20..]);
    trailing[12..20].copy_from_slice(&digest[..8]);
    assert!(CookedAsset::decode_auto(&trailing).is_err());
}

#[test]
fn legacy_flxagr01_json_payloads_are_rejected_and_flxagr02_round_trips() {
    let legacy_v1 = br#"FLXAGR01{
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
    let legacy_v2 = br#"FLXAGR01{"plan_version":2}"#;
    let legacy_v3 = br#"FLXAGR01{"plan_version":3}"#;
    let legacy_v4 = br#"FLXAGR01{"plan_version":4}"#;
    for legacy in [
        legacy_v1.as_slice(),
        legacy_v2.as_slice(),
        legacy_v3.as_slice(),
        legacy_v4.as_slice(),
    ] {
        assert!(CookedAsset::decode_auto(legacy).is_err());
        assert!(CookedAsset::decode(ResourceKind::AnimationGraph, legacy).is_err());
    }

    let old: Value = serde_json::from_slice(&legacy_v1[8..]).unwrap();
    let fresh = Program::compile(serde_json::from_value(old["source"].clone()).unwrap()).unwrap();
    let encoded = CookedAsset::AnimationGraph(fresh.clone()).encode().unwrap();
    assert_flxagr02_header(&encoded);
    assert_ne!(encoded[20], b'{');

    let decoded = CookedAsset::decode_auto(&encoded).unwrap();
    assert_eq!(
        decoded.dependencies(),
        [fresh.source.skeleton, fresh.source.clips[0].asset]
    );
    assert_eq!(decoded.encode().unwrap(), encoded);
    let CookedAsset::AnimationGraph(program) = decoded else {
        panic!("expected an animation graph");
    };
    assert_eq!(program, fresh);
    program.verify_compiled().unwrap();
    assert_rejects_header_and_payload_tampering(&encoded);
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
    assert_flxagr02_header(&encoded);
    let CookedAsset::AnimationGraph(program) = CookedAsset::decode_auto(&encoded).unwrap() else {
        panic!("expected an animation graph")
    };
    assert_eq!(
        program.source,
        serde_json::from_value::<GraphSource>(doc.clone()).unwrap()
    );
    program.verify_compiled().unwrap();
    assert_rejects_header_and_payload_tampering(&encoded);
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
fn flxagr02_encodes_all_motion_nodes_and_rejects_wrong_versions() {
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
        let bytes = CookedAsset::AnimationGraph(program.clone())
            .encode()
            .unwrap();
        assert_flxagr02_header(&bytes);
        let decoded = CookedAsset::decode_auto(&bytes).unwrap();
        assert_eq!(decoded.encode().unwrap(), bytes);
        let CookedAsset::AnimationGraph(restored) = decoded else {
            panic!("expected an animation graph");
        };
        assert_eq!(restored, program);
        restored.verify_compiled().unwrap();
        assert_rejects_header_and_payload_tampering(&bytes);
    }
}

#[test]
fn flxagr02_inertial_dag_round_trips_through_pak_and_rejects_tampering_and_downgrades() {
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
    assert_flxagr02_header(raw.as_ref());
    let loaded = ready(pak.load_cooked(graph)).unwrap();
    assert_eq!(loaded.encode().unwrap().as_slice(), raw.as_ref());
    let CookedAsset::AnimationGraph(program) = loaded else {
        panic!("expected an animation graph")
    };
    assert_eq!(
        program.source,
        serde_json::from_value::<GraphSource>(source.clone()).unwrap()
    );
    program.verify_compiled().unwrap();
    assert_rejects_header_and_payload_tampering(raw.as_ref());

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
    let prefix = format!("animgraph{ANIMATION_GRAPH_PLAN_VERSION}:");
    for version in [1, 2, 3, 4, 5] {
        let mut previous = CacheIndex::parse(&files[&index]).unwrap();
        let entry = previous.entries.get_mut(&graph).unwrap();
        let hash = entry.rule_hash.strip_prefix(&prefix).unwrap();
        entry.rule_hash = format!("animgraph{version}:{hash}");
        files.insert(index.clone(), previous.to_json_bytes().unwrap());
        let mut lazy = LazyCooker::new(&mut files, &registry);
        assert_eq!(
            lazy.cook_uid(graph, WEB).unwrap().encode().unwrap(),
            fresh.encode().unwrap()
        );
        assert_eq!(lazy.stats.cache_misses, 1);
    }

    // Flip a payload byte in the cached FLXAGR02 blob and verify both cookers rebuild.
    let tamper_idx = bytes.len() - 1;
    files.get_mut(&cache).unwrap()[tamper_idx] ^= 1;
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
                3 => row.put(SkinPart {
                    skin: 7,
                    ..Default::default()
                }),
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
            assert_eq!(data(3, SkinPart::KEY), [7, 0, 0, 0, 0]);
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

#[test]
fn gltf_morph_targets_and_weights_channel_cook_and_drive_player() {
    use falx_runtime::{
        animation::Player,
        fileloader::cooked::{ANIMATION_V2_MAGIC, MeshAsset, TrackProperty},
    };
    use std::sync::Arc;

    // Build a glTF binary buffer:
    // 0: 3 vertex positions (36 B)
    // 1: 3 morph target 0 position deltas ("Smile") (36 B)
    // 2: 3 morph target 1 position deltas ("Blink") (36 B)
    // 3: 2 animation timestamps [0.0, 1.0] (8 B)
    // 4: 4 morph weight keyframes [0.0, 1.0,  0.8, 0.2] (16 B)
    let mut bin = Vec::new();
    let push_f32s = |bin: &mut Vec<u8>, vals: &[f32]| -> (usize, usize) {
        let off = bin.len();
        for &v in vals {
            bin.extend_from_slice(&v.to_le_bytes());
        }
        (off, bin.len() - off)
    };
    let (p_off, p_len) = push_f32s(&mut bin, &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    let (d0_off, d0_len) = push_f32s(&mut bin, &[0.0, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.3, 0.0]);
    let (d1_off, d1_len) = push_f32s(&mut bin, &[0.0, 0.0, 0.0, 0.0, -0.1, 0.0, 0.0, 0.0, 0.0]);
    let (t_off, t_len) = push_f32s(&mut bin, &[0.0, 1.0]);
    let (w_off, w_len) = push_f32s(&mut bin, &[0.0, 1.0, 0.8, 0.2]);

    let doc = json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": p_off, "byteLength": p_len },
            { "buffer": 0, "byteOffset": d0_off, "byteLength": d0_len },
            { "buffer": 0, "byteOffset": d1_off, "byteLength": d1_len },
            { "buffer": 0, "byteOffset": t_off, "byteLength": t_len },
            { "buffer": 0, "byteOffset": w_off, "byteLength": w_len }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 3, "componentType": 5126, "count": 2, "type": "SCALAR" },
            { "bufferView": 4, "componentType": 5126, "count": 4, "type": "SCALAR" }
        ],
        "meshes": [{
            "name": "Face",
            "weights": [0.1, 0.0],
            "extras": { "targetNames": ["Smile", "Blink"] },
            "primitives": [{
                "attributes": { "POSITION": 0 },
                "targets": [
                    { "POSITION": 1 },
                    { "POSITION": 2 }
                ]
            }]
        }],
        "nodes": [{ "name": "Head", "mesh": 0 }],
        "animations": [{
            "name": "Emote",
            "samplers": [{ "input": 3, "output": 4, "interpolation": "LINEAR" }],
            "channels": [{ "sampler": 0, "target": { "node": 0, "path": "weights" } }]
        }]
    });
    let mut files = BTreeMap::from([("assets/face.glb".to_owned(), glb(doc, &bin))]);
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let mesh_rec = registry
        .records
        .values()
        .find(|r| r.source_file == "assets/face.glb" && r.kind == ResourceKind::Mesh)
        .unwrap();
    let clip_rec = registry
        .records
        .values()
        .find(|r| r.source_file == "assets/face.glb" && r.kind == ResourceKind::AnimationClip)
        .unwrap();

    let store = MemoryWorkspaceStore::from_files(files.clone());
    let CookedAsset::Mesh(mesh) = cook_record_uncached(&store, mesh_rec, WEB).unwrap() else {
        panic!("expected cooked mesh");
    };
    let encoded_mesh = mesh.encode().unwrap();
    let decoded_mesh = MeshAsset::decode(&encoded_mesh).unwrap();
    let morphs = decoded_mesh
        .morph_targets
        .as_ref()
        .expect("glTF morph targets must round-trip through MeshAsset v7 FLXMRP01");
    assert_eq!(morphs.names, vec!["Smile", "Blink"]);
    assert_eq!(morphs.default_weights, vec![0.1, 0.0]);
    assert_eq!(morphs.deltas.len(), 3, "sparse filtering must strip zero deltas");

    let CookedAsset::AnimationClip(clip) =
        cook_record_uncached(&store, clip_rec, WEB).unwrap()
    else {
        panic!("expected cooked clip");
    };
    let encoded_clip = clip.encode().unwrap();
    assert_eq!(&encoded_clip[..8], ANIMATION_V2_MAGIC);
    let decoded_clip = AnimationClipAsset::decode(&encoded_clip).unwrap();
    assert_eq!(decoded_clip.track_count(), 2);
    assert_eq!(
        decoded_clip.track_meta(0).unwrap().2,
        TrackProperty::MorphWeight
    );

    // Feed cooked clip into Player and verify clip -> AnimCurves -> set_morph priority.
    let graph: GraphSource = serde_json::from_value(json!({
        "uid": AssetUid::deterministic("test", "/morph_graph").to_string(),
        "skeleton": mesh_rec.uid.to_string(),
        "initial": "emote",
        "clips": [{
            "name": "emote",
            "asset": clip_rec.uid.to_string(),
            "start": 0.0,
            "end": 1.0,
            "looping": true,
            "speed": 1.0,
            "curves": [{
                "name": "blink_ctrl",
                "keys": [[0.0, 0.75], [1.0, 0.75]]
            }]
        }],
        "states": [{
            "name": "emote",
            "pose": { "kind": "clip", "clip": "emote" }
        }],
        "curve_bindings": [{
            "curve": "blink_ctrl",
            "target": { "kind": "morph", "name": "Blink" },
            "scale": 1.0,
            "bias": 0.0
        }]
    }))
    .unwrap();
    let program = Arc::new(Program::compile(graph).unwrap());
    let rig = &decoded_mesh.binding.as_ref().unwrap().rig;
    let mut player = Player::new(program, rig, vec![Arc::new(decoded_clip)]).unwrap();
    player.advance(0.5).unwrap();
    player.solve().unwrap();

    // At t = 0.5: clip Smile = 0.4, clip Blink = 0.6 overridden by AnimCurve Blink = 0.75.
    let w = player.resolve_morphs(morphs).unwrap();
    assert!((w.as_slice()[0] - 0.4).abs() < 1e-3, "Smile={}", w.as_slice()[0]);
    assert!((w.as_slice()[1] - 0.75).abs() < 1e-3, "Blink={}", w.as_slice()[1]);

    // Gameplay set_morph overrides both clip and AnimCurves.
    player.set_morph("Smile", 0.92);
    let w2 = player.resolve_morphs(morphs).unwrap();
    assert!((w2.as_slice()[0] - 0.92).abs() < 1e-5);
    assert!((w2.as_slice()[1] - 0.75).abs() < 1e-3);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn fbx_workspace_scan_cook_and_reimport_preserves_sub_asset_uids() {
    let build_fbx = |first_stack: (&str, f64), second_stack: (&str, f64)| -> Vec<u8> {
        let (n1, v1) = first_stack;
        let (n2, v2) = second_stack;
        format!(
            r#"; FBX 7.4.0 project file
FBXHeaderExtension:  {{
	FBXHeaderVersion: 1003
	FBXVersion: 7400
}}
GlobalSettings:  {{
	Version: 1000
	Properties70:  {{
		P: "UpAxis", "int", "Integer", "",1
		P: "UpAxisSign", "int", "Integer", "",1
		P: "FrontAxis", "int", "Integer", "",2
		P: "FrontAxisSign", "int", "Integer", "",1
		P: "CoordAxis", "int", "Integer", "",0
		P: "CoordAxisSign", "int", "Integer", "",1
		P: "UnitScaleFactor", "double", "Number", "",1.0
		P: "TimeMode", "enum", "", "",6
	}}
}}
Documents:  {{
	Count: 1
	Document: 1000, "", "Scene" {{
		RootNode: 0
	}}
}}
Objects:  {{
	Geometry: 100, "Geometry::FaceGeo", "Mesh" {{
		Vertices: *9 {{
			a: 0,0,0, 100,0,0, 0,100,0
		}}
		PolygonVertexIndex: *3 {{
			a: 0,1,-3
		}}
	}}
	Geometry: 101, "Geometry::SmileShape", "Shape" {{
		Indexes: *1 {{
			a: 2
		}}
		Vertices: *3 {{
			a: 0,40,0
		}}
		Normals: *3 {{
			a: 0,0,0
		}}
	}}
	Deformer: 200, "Deformer::Blend", "BlendShape" {{
		Version: 100
	}}
	Deformer: 201, "Deformer::Smile", "BlendShapeChannel" {{
		Version: 100
		FullWeights: *1 {{
			a: 100.0
		}}
		Properties70:  {{
			P: "DeformPercent", "Number", "", "A",0.0
		}}
	}}
	Model: 300, "Model::Head", "Mesh" {{
		Version: 232
	}}
	AnimationStack: 400, "AnimStack::{n1}", "" {{
		Properties70:  {{
			P: "LocalStart", "KTime", "Time", "",0
			P: "LocalStop", "KTime", "Time", "",46186158000
		}}
	}}
	AnimationLayer: 401, "AnimLayer::Base1", "" {{
	}}
	AnimationCurveNode: 402, "AnimCurveNode::DeformPercent", "" {{
		Properties70:  {{
			P: "d|DeformPercent", "Number", "", "A",0
		}}
	}}
	AnimationCurve: 403, "AnimCurve::", "" {{
		Default: 0
		KeyVer: 4008
		KeyTime: *2 {{
			a: 0,46186158000
		}}
		KeyValueFloat: *2 {{
			a: 0.0,{v1}
		}}
		KeyAttrFlags: *1 {{
			a: 4
		}}
		KeyAttrDataFloat: *4 {{
			a: 0,0,0,0
		}}
		KeyAttrRefCount: *1 {{
			a: 2
		}}
	}}
	AnimationStack: 500, "AnimStack::{n2}", "" {{
		Properties70:  {{
			P: "LocalStart", "KTime", "Time", "",0
			P: "LocalStop", "KTime", "Time", "",46186158000
		}}
	}}
	AnimationLayer: 501, "AnimLayer::Base2", "" {{
	}}
	AnimationCurveNode: 502, "AnimCurveNode::DeformPercent", "" {{
		Properties70:  {{
			P: "d|DeformPercent", "Number", "", "A",0
		}}
	}}
	AnimationCurve: 503, "AnimCurve::", "" {{
		Default: 0
		KeyVer: 4008
		KeyTime: *2 {{
			a: 0,46186158000
		}}
		KeyValueFloat: *2 {{
			a: 0.0,{v2}
		}}
		KeyAttrFlags: *1 {{
			a: 4
		}}
		KeyAttrDataFloat: *4 {{
			a: 0,0,0,0
		}}
		KeyAttrRefCount: *1 {{
			a: 2
		}}
	}}
}}
Connections:  {{
	C: "OO", 300, 0
	C: "OO", 100, 300
	C: "OO", 200, 100
	C: "OO", 201, 200
	C: "OO", 101, 201
	C: "OO", 401, 400
	C: "OO", 402, 401
	C: "OP", 402, 201, "DeformPercent"
	C: "OP", 403, 402, "d|DeformPercent"
	C: "OO", 501, 500
	C: "OO", 502, 501
	C: "OP", 502, 201, "DeformPercent"
	C: "OP", 503, 502, "d|DeformPercent"
}}
"#
        )
        .into_bytes()
    };

    let mut files = BTreeMap::from([(
        "assets/hero.fbx".to_owned(),
        build_fbx(("happy", 80.0), ("sad", 30.0)),
    )]);
    let (reg1, _) = scan_workspace(&mut files).unwrap();
    let mesh_uid_1 = reg1
        .records
        .values()
        .find(|r| r.source_file == "assets/hero.fbx" && r.kind == ResourceKind::Mesh)
        .unwrap()
        .uid;
    let happy_uid_1 = reg1
        .records
        .values()
        .find(|r| r.kind == ResourceKind::AnimationClip && r.sub_name.as_deref() == Some("happy"))
        .unwrap()
        .uid;
    let sad_uid_1 = reg1
        .records
        .values()
        .find(|r| r.kind == ResourceKind::AnimationClip && r.sub_name.as_deref() == Some("sad"))
        .unwrap()
        .uid;

    // Cook FBX mesh & clip via standard Cook pipeline.
    let store1 = MemoryWorkspaceStore::from_files(files.clone());
    let mesh_rec = &reg1.records[&mesh_uid_1];
    let CookedAsset::Mesh(mesh) = cook_record_uncached(&store1, mesh_rec, WEB).unwrap() else {
        panic!("expected cooked FBX mesh");
    };
    let morphs = mesh
        .morph_targets
        .as_ref()
        .expect("FBX BlendShape must populate MeshAsset.morph_targets");
    assert_eq!(morphs.names, vec!["Smile"]);
    assert_eq!(morphs.deltas.len(), 1);

    let happy_rec = &reg1.records[&happy_uid_1];
    let CookedAsset::AnimationClip(happy_clip) =
        cook_record_uncached(&store1, happy_rec, WEB).unwrap()
    else {
        panic!("expected cooked FBX clip");
    };
    assert_eq!(happy_clip.track_count(), 1);
    let end_w = happy_clip.sample_track(0, happy_clip.duration)[0];
    assert!(
        (end_w - 0.8).abs() < 0.02,
        "FBX DeformPercent=80 must normalize to 0.8, got {end_w}"
    );

    // Reorder AnimStacks in the source FBX and re-scan: sub-asset UIDs must remain identical!
    files.insert(
        "assets/hero.fbx".to_owned(),
        build_fbx(("sad", 30.0), ("happy", 80.0)),
    );
    let (reg2, _) = scan_workspace(&mut files).unwrap();
    let happy_uid_2 = reg2
        .records
        .values()
        .find(|r| r.kind == ResourceKind::AnimationClip && r.sub_name.as_deref() == Some("happy"))
        .unwrap()
        .uid;
    let sad_uid_2 = reg2
        .records
        .values()
        .find(|r| r.kind == ResourceKind::AnimationClip && r.sub_name.as_deref() == Some("sad"))
        .unwrap()
        .uid;
    assert_eq!(happy_uid_1, happy_uid_2, "Happy UID must survive AnimStack reorder");
    assert_eq!(sad_uid_1, sad_uid_2, "Sad UID must survive AnimStack reorder");
}
