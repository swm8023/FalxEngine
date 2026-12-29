use super::*;
use falx_build::import_gltf::{build_sample_glb, builtin_cube_mesh};
use falx_editor::DirectoryProject;
use serde_json::{Value, json};
use std::fs;

#[test]
fn graph_save_document_refresh_and_rejected_writes_keep_the_same_asset_identity() {
    let root = crate::workspace_root();
    let dir = root
        .join("build/verification/animation-p1/T07")
        .join(format!("project-{}", std::process::id()));
    fs::create_dir_all(dir.parent().unwrap()).unwrap();
    fs::create_dir(&dir).unwrap();
    let store = DiskWorkspaceStore::new(&dir).unwrap();
    for (rel, bytes) in DirectoryProject::new("graph").files {
        if !rel.starts_with(".falx/") {
            store.write_file_atomic(&rel, &bytes).unwrap();
        }
    }
    let glb = build_sample_glb(&[("part", &builtin_cube_mesh(), None)], &[], Some(0));
    store.write_file_atomic("assets/actor.glb", &glb).unwrap();
    let srv = ProjectServer::open(root, dir.clone(), false).unwrap();
    let id = crate::native_project::project_id(&srv.project_root);
    let asset = |kind| {
        srv.state
            .read()
            .unwrap()
            .registry
            .records
            .values()
            .find(|r| r.source_file == "assets/actor.glb" && r.kind == kind && r.sub_name.is_some())
            .unwrap()
            .uid
    };
    let skeleton = asset(ResourceKind::Mesh);
    let clip = asset(ResourceKind::AnimationClip);
    let uid = AssetUid::deterministic("test", "graph");
    let path = format!("assets/animations/{uid}.animgraph.json");
    let source = json!({
        "uid":uid,"skeleton":skeleton,
        "clips":[{"name":"spin","asset":clip,"end":1}],
        "states":[{"name":"turn","pose":{"kind":"clip","clip":"spin"}}],"initial":"turn"
    });
    let save = |target: &str, source: &Value, hashes: &Value| {
        let payload =
            json!({"project_id":id,"writes":{(target):source.to_string()},"base_hashes":hashes});
        srv.api_save_files(&serde_json::to_vec(&payload).unwrap())
    };
    for invalid in [
        "other.animgraph.json",
        "gameplay/other.animgraph.json",
        "assets/../../other.animgraph.json",
        "assets/other.json",
        "assets/animations/wrong-uid.animgraph.json",
    ] {
        assert_eq!(save(invalid, &source, &json!({})).status, 400, "{invalid}");
    }
    let first = save(&path, &source, &json!({}));
    assert_eq!(
        first.status,
        200,
        "{}",
        String::from_utf8_lossy(&first.body)
    );
    let receipt: Value = serde_json::from_slice(&first.body).unwrap();
    assert_eq!(receipt["invalidated_uids"], json!([uid]));
    let initial = srv.get_or_cook_fcook(CookPlatform::Web, uid).unwrap().etag;
    let doc = srv.api_document(Some(&format!("uid={uid}")));
    assert_eq!(doc.status, 200, "{}", String::from_utf8_lossy(&doc.body));
    let opened: Value = serde_json::from_slice(&doc.body).unwrap();
    assert_eq!(opened["files"][&path], source.to_string());
    let records = &opened["registry"]["records"];
    assert_eq!(records[uid.to_canonical()]["kind"], "AnimationGraph");
    assert_eq!(records[skeleton.to_canonical()]["kind"], "Mesh");
    assert_eq!(records[clip.to_canonical()]["kind"], "AnimationClip");
    assert!(opened["files"]["assets/actor.glb"].is_null());
    let hashes = &opened["file_hashes"];
    let original_index = store.read_file(".falx/registry.json").unwrap();
    let mut out_of_range = source.clone();
    out_of_range["clips"][0]["end"] = json!(7.);
    assert_eq!(save(&path, &out_of_range, hashes).status, 400);
    assert_eq!(
        store.read_file(".falx/registry.json").unwrap(),
        original_index
    );
    assert_eq!(
        store.read_file(&path).unwrap(),
        source.to_string().as_bytes()
    );
    for (key, value) in [
        ("uid", json!(clip)),
        ("initial", json!("missing")),
        ("skeleton", json!(clip)),
    ] {
        let mut bad = source.clone();
        bad[key] = value;
        assert_eq!(save(&path, &bad, hashes).status, 400);
        assert_eq!(
            store.read_file(&path).unwrap(),
            source.to_string().as_bytes()
        );
    }
    let mut updated = source.clone();
    updated["clips"][0]["end"] = json!(0.5);
    let second = save(&path, &updated, hashes);
    assert_eq!(
        second.status,
        200,
        "{}",
        String::from_utf8_lossy(&second.body)
    );
    assert_eq!(save(&path, &source, hashes).status, 409);
    for platform in [CookPlatform::Web, CookPlatform::Pc] {
        let revision = srv.get_or_cook_fcook(platform, uid).unwrap();
        assert_ne!(initial, revision.etag);
        let cooked = CookedAsset::decode(ResourceKind::AnimationGraph, &revision.bytes).unwrap();
        let CookedAsset::AnimationGraph(program) = cooked else {
            panic!("wrong animation resource");
        };
        assert_eq!(program.source.clips[0].end, 0.5);
    }
    let refresh = json!({"project_id":id,"active":srv.state.read().unwrap().manifest.entry_scene,
        "documents":[uid],"versions":opened["versions"],"hashes":hashes,"reuse_index":true});
    let response = srv.api_refresh(&serde_json::to_vec(&refresh).unwrap());
    assert_eq!(
        response.status,
        200,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    let delta: Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(delta["files"][&path], updated.to_string());
    assert!(
        delta["invalidated_uids"]
            .as_array()
            .unwrap()
            .contains(&json!(uid))
    );
    fs::remove_dir_all(dir).unwrap();
}
