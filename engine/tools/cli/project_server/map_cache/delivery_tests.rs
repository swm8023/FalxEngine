use super::tests::{fetch, network_pair, open, open_on, request, row};
use super::*;
use falx_build::project::Source;
use falx_runtime::fileloader::world_format::columns;
use falx_runtime::{
    fileloader::{
        ecs_asset::{Document, FalxComponent},
        world_format::{WorldPartitionSettings, cell_codec::MapEntry},
    },
    scene::components::{Behaviors, Binding, EditorOnly, Hierarchy, Lightmap, Pose},
};
use serde_json::json;
use std::fs;

struct Project(PathBuf);

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

impl Project {
    fn new(name: &str) -> Self {
        Self(super::super::tests::create_temp_project(name))
    }
    fn server(&self) -> ProjectServer {
        ProjectServer::open(self.0.clone(), self.0.clone(), false).unwrap()
    }
}

fn scene(server: &ProjectServer) -> (SceneToml, String) {
    let state = server.state.read().unwrap();
    let map = state.startup_scene();
    let path = state.registry.get(map).unwrap().source_file.clone();
    let mut doc = Source::<false>(Document::new("scene", map, "Map".into()));
    doc.next_id = 5;
    doc.entities = vec![row(1, 1.)];
    (doc, path)
}

fn write(server: &ProjectServer, doc: &SceneToml, path: &str) {
    server
        .store
        .write_file_atomic(path, &doc.to_toml_bytes().unwrap())
        .unwrap();
    assert_eq!(server.api_rescan().status, 200);
}

#[test]
fn map_cache_repair_tracks_the_snapshot_not_unrelated_project_edits() {
    let project = Project::new("repair");
    let server = project.server();
    let (mut doc, path) = scene(&server);
    write(&server, &doc, &path);
    let cold = open(&server, Purpose::Edit, vec![]);
    let uid = world_manifest_uid_for_scene(doc.uid);
    let original = fetch(&server, &cold, uid);
    server
        .store
        .write_file_atomic("cameras.json", b"{}")
        .unwrap();
    assert_eq!(server.api_rescan().status, 200);
    assert_eq!(
        open(&server, Purpose::Edit, vec![])["version"],
        cold["version"]
    );
    let mut bad = original.clone();
    bad[0] ^= 1;
    server
        .store
        .write_file_atomic(
            &server
                .maps
                .object_path(cold["entry_hash"].as_str().unwrap()),
            &bad,
        )
        .unwrap();
    assert_eq!(fetch(&server, &cold, uid), original);

    // A genuine source change cannot repair an old version. In particular,
    // a failed GET must not publish the new scene's owners or move the head.
    doc.entities[0] = row(1, 300.);
    write(&server, &doc, &path);
    let owner = format!("{}/owners/{uid}", server.maps.root());
    server.store.remove_file(&owner).unwrap();
    server
        .store
        .write_file_atomic(
            &server
                .maps
                .object_path(cold["entry_hash"].as_str().unwrap()),
            &bad,
        )
        .unwrap();
    let old_url = format!(
        "/api/project/map/{}/{uid}",
        cold["version"].as_str().unwrap()
    );
    assert_eq!(request(&server, "GET", &old_url, json!(null)).status, 404);
    assert!(!server.store.exists(&owner));
    let head = server
        .maps
        .head_path(doc.uid, CookPlatform::Pc, Purpose::Edit);
    assert_eq!(server.head(&head).unwrap().0, cold["version"]);
    let rebuilt = open(&server, Purpose::Edit, vec![]);
    assert_ne!(rebuilt["version"], cold["version"]);
    assert!(server.store.exists(&owner));
}

#[test]
fn map_cache_vfs_does_not_stream_a_same_length_damaged_scene() {
    let project = Project::new("vfs");
    let server = project.server();
    let (doc, path) = scene(&server);
    write(&server, &doc, &path);
    let platform = CookPlatform::Web;
    let expected = server.get_or_cook_fcook(platform, doc.uid).unwrap();
    let cache = cooked_cache_rel_path(platform, doc.uid);
    let mut corrupt = expected.bytes.clone();
    corrupt[0] ^= 1;
    server.store.write_file_atomic(&cache, &corrupt).unwrap();
    assert!(
        server
            .try_fresh_cache_file_path(platform, doc.uid)
            .is_none()
    );
    let response = request(&server, "GET", &format!("/{cache}"), json!(null));
    assert_eq!(response.status, 200);
    assert_eq!(response.body, expected.bytes);
    assert_eq!(server.store.read_file(&cache).unwrap(), expected.bytes);
}

#[test]
fn map_cache_v8_reopens_cell_zero_and_refuses_an_old_unsourced_cache() {
    let project = Project::new("versions");
    let old = ProjectServer::open(project.0.clone(), project.0.clone(), false).unwrap();
    let (doc, path) = scene(&old);
    write(&old, &doc, &path);
    let server = Arc::new(project.server());
    let manifest = world_manifest_uid_for_scene(doc.uid);
    // A v7 index has no column schema fingerprint. Even moving its object
    // into the current namespace and repointing a head must force a rebuild.
    let seed = open(&old, Purpose::Play, vec![]);
    let index = old
        .version_index(seed["version"].as_str().unwrap())
        .unwrap();
    let mut prior = serde_json::to_value(index.as_ref()).unwrap();
    prior.as_object_mut().unwrap().remove("column_version");
    prior["request"]["purpose"] = json!("edit");
    let index = serde_json::to_vec(&prior).unwrap();
    let version = digest(&index);
    let old_url = format!("/api/project/map/{version}/{manifest}");
    let relative = format!("versions/{version}.json");
    server
        .store
        .write_file_atomic(&format!(".falx/cache/maps-v7/{relative}"), &index)
        .unwrap();
    assert_eq!(request(&server, "GET", &old_url, json!(null)).status, 404);
    server
        .store
        .write_file_atomic(&format!("{}/{relative}", server.maps.root()), &index)
        .unwrap();
    server
        .store
        .write_file_atomic(
            &server
                .maps
                .head_path(doc.uid, CookPlatform::Pc, Purpose::Edit),
            version.as_bytes(),
        )
        .unwrap();
    let rejected = request(&server, "GET", &old_url, json!(null));
    assert_eq!(rejected.status, 404);
    assert!(String::from_utf8_lossy(&rejected.body).contains("incompatible"));
    server.store.remove_file(&path).unwrap();
    let state = server.state.read().unwrap();
    let base = json!({"project_id":crate::native_project::project_id(server.project_root()),
        "revision":state.revision,"map":doc.uid,"platform":"pc","purpose":"edit"});
    drop(state);
    let failure = request(&server, "POST", "/api/project/map", base);
    assert_eq!(failure.status, 500);
    let message = String::from_utf8(failure.body).unwrap();
    assert!(
        message.contains("incompatible") && message.contains("rebuild") && message.contains(&path),
        "{message}"
    );
    write(&server, &doc, &path);
    let cold = open(&server, Purpose::Edit, vec![]);
    assert_eq!(cold["hit"], false);
    assert_eq!(cold["encoded"], 1);
    network_pair(&server, &cold, manifest);
    let entry = MapEntry::decode(&fetch(&server, &cold, manifest)).unwrap();
    assert!(entry.manifest.cells.is_empty());
    assert_eq!(
        entry
            .decode_hierarchy(&fetch(&server, &cold, entry.hierarchy_uid))
            .unwrap()
            .len(),
        1
    );
    let warm = open(&project.server(), Purpose::Edit, vec![]);
    assert_eq!(warm["hit"], true);
    assert_eq!(warm["version"], cold["version"]);
}

#[test]
fn v8_service_isolates_platform_purpose_and_play_patches_and_filters_references() {
    let project = Project::new("snapshots");
    let server = project.server();
    let (mut doc, path) = scene(&server);
    let mut editor = row(2, 2.);
    editor.put(EditorOnly {});
    let mut child = row(3, 3.);
    child.put(Hierarchy {
        parent: Some(2),
        order: 7,
    });
    doc.entities.extend([editor, child]);
    write(&server, &doc, &path);
    let before = server.store.read_file(&path).unwrap();
    let manifest = world_manifest_uid_for_scene(doc.uid);
    let mut versions = BTreeSet::new();
    let registry = columns::scene_registry().unwrap();
    for platform in [CookPlatform::Web, CookPlatform::Pc, CookPlatform::Android] {
        for purpose in [Purpose::Edit, Purpose::Play, Purpose::Release] {
            let cold = open_on(&server, platform, purpose, vec![]);
            assert_eq!(cold["hit"], false);
            assert!(versions.insert(cold["version"].as_str().unwrap().to_owned()));
            let dir = MapEntry::decode(&fetch(&server, &cold, manifest)).unwrap();
            assert_eq!(
                (dir.platform.as_str(), dir.purpose),
                (platform.as_str(), purpose)
            );
            let tree = dir
                .decode_hierarchy(&fetch(&server, &cold, dir.hierarchy_uid))
                .unwrap();
            let ids = if purpose == Purpose::Edit {
                vec![1, 2, 3]
            } else {
                vec![1]
            };
            assert_eq!(tree.iter().map(|r| r.id).collect::<Vec<_>>(), ids);
            assert_eq!(tree[0].order, 1);
            let cell = dir.manifest.persistent_cell;
            let packed = fetch(&server, &cold, cell);
            let raw = decompress_fcook_if_zstd(&packed).unwrap();
            let decoded = dir.decode_cell_v8(cell, &raw, &registry).unwrap();
            assert_eq!(decoded.hierarchy().unwrap().len(), ids.len());
            assert_eq!(
                decoded
                    .batches
                    .iter()
                    .flat_map(|b| &b.columns)
                    .any(|c| c.key == EditorOnly::KEY),
                purpose == Purpose::Edit
            );
            let warm = open_on(&server, platform, purpose, vec![]);
            assert_eq!(warm["version"], cold["version"]);
            assert_eq!(warm["hit"], true);
            assert_eq!(warm["encoded"], 0);
            if purpose == Purpose::Release {
                assert_eq!(
                    server.get_or_cook_fcook(platform, cell).unwrap().bytes,
                    packed
                );
            }
        }
    }
    let revision = server.state.read().unwrap().revision.clone();
    let play = |x: f32| {
        let pose = |x| row(1, x).components[Pose::KEY].clone();
        let body = json!({
            "map":doc.uid, "project_id":crate::native_project::project_id(server.project_root()),
            "revision":revision, "platform":"pc", "purpose":"play",
            "patches":[{"path":[1],"change":1,"before":{(Pose::KEY):pose(1.)},"after":{(Pose::KEY):pose(x)}}]
        });
        let response = request(&server, "POST", "/api/project/map", body);
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        serde_json::from_slice::<serde_json::Value>(&response.body).unwrap()
    };
    let first = play(11.);
    let second = play(22.);
    assert_ne!(first["version"], second["version"]);
    assert_eq!(play(11.)["version"], first["version"]);
    for (receipt, x) in [(&first, 11.), (&second, 22.)] {
        let dir = MapEntry::decode(&fetch(&server, receipt, manifest)).unwrap();
        let uid = dir.manifest.persistent_cell;
        let bytes = fetch(&server, receipt, uid);
        let raw = decompress_fcook_if_zstd(&bytes).unwrap();
        let cell = dir.decode_cell_v8(uid, &raw, &registry).unwrap();
        let pose = cell.batches[0]
            .columns
            .iter()
            .find(|c| c.key == Pose::KEY)
            .unwrap();
        assert_eq!(pose.read_fixed::<Pose>().unwrap()[0].translation[0], x);
    }
    assert_eq!(server.store.read_file(&path).unwrap(), before);
    assert_eq!(open(&server, Purpose::Edit, vec![])["hit"], true);

    // Behavior defaults are materialized on the filtered document, including
    // references that were implicit in the source.
    let behavior = AssetUid::generate(13, 60);
    server
        .store
        .write_file_atomic(
            "gameplay/check.rs.meta",
            format!("uid = \"{behavior}\"\nimporter_version = 1\nkind = \"behavior\"\n").as_bytes(),
        )
        .unwrap();
    server
        .store
        .write_file_atomic(
            "gameplay/check.rs",
            b"// @property child entity = {\"entity\":3}\npub struct Behavior;",
        )
        .unwrap();
    doc.entities[0].put(Behaviors {
        bindings: vec![Binding {
            key: 1,
            behavior,
            enabled: true,
            overrides: Default::default(),
        }],
    });
    write(&server, &doc, &path);
    open(&server, Purpose::Edit, vec![]);
    for purpose in [Purpose::Play, Purpose::Release] {
        let body = json!({"map":doc.uid, "project_id":crate::native_project::project_id(server.project_root()),
            "revision":server.state.read().unwrap().revision,"platform":"pc","purpose":purpose});
        let bad = request(&server, "POST", "/api/project/map", body);
        assert_eq!(bad.status, 500);
        let message = String::from_utf8_lossy(&bad.body);
        assert!(message.contains("missing entity 3"), "{message}");
    }
}

#[test]
fn v8_only_reencodes_the_cell_using_a_changed_platform_rule_or_component() {
    let project = Project::new("rules");
    let mut server = project.server();
    let (mut doc, path) = scene(&server);
    let sidecar = "assets/textures/brick_albedo.png.meta";
    let mut meta = AssetMeta::parse(sidecar, &server.store.read_file(sidecar).unwrap()).unwrap();
    doc.entities[0].put(Lightmap {
        texture: meta.uid,
        uv_transform: [1., 1., 0., 0.],
        scale: 1.,
        dual_state: false,
        baked_model: None,
    });
    doc.entities.push(row(2, 500.));
    doc.world_partition = Some(WorldPartitionSettings {
        enabled: true,
        ..Default::default()
    });
    write(&server, &doc, &path);
    let manifest = world_manifest_uid_for_scene(doc.uid);
    let read = |server: &ProjectServer, receipt: &serde_json::Value| {
        MapEntry::decode(&fetch(server, receipt, manifest)).unwrap()
    };
    let pc = open(&server, Purpose::Edit, vec![]);
    let web = open_on(&server, CookPlatform::Web, Purpose::Edit, vec![]);
    assert_eq!(web["encoded"], 3);
    let first = read(&server, &web);
    let tree = first
        .decode_hierarchy(&fetch(&server, &web, first.hierarchy_uid))
        .unwrap();
    let (affected, other) = (tree[0].cell.unwrap(), tree[1].cell.unwrap());
    assert_ne!(affected, other);
    server
        .store
        .write_file_atomic(TEXTURE_SETTINGS_PATH, br#"{"web":{"max_size":64}}"#)
        .unwrap();
    assert_eq!(server.api_rescan().status, 200);
    let changed = open_on(&server, CookPlatform::Web, Purpose::Edit, vec![]);
    assert_eq!(changed["encoded"], 1);
    let second = read(&server, &changed);
    assert_ne!(first.hashes[&affected], second.hashes[&affected]);
    for uid in [other, first.hierarchy_uid, first.manifest.persistent_cell] {
        assert_eq!(first.hashes[&uid], second.hashes[&uid]);
    }
    meta.texture
        .as_mut()
        .unwrap()
        .platforms
        .entry("web".into())
        .or_default()
        .max_size = Some(128);
    server
        .store
        .write_file_atomic(sidecar, &meta.to_toml_bytes().unwrap())
        .unwrap();
    assert_eq!(server.api_rescan().status, 200);
    assert_eq!(
        open_on(&server, CookPlatform::Web, Purpose::Edit, vec![])["encoded"],
        1
    );
    assert_eq!(
        open(&server, Purpose::Edit, vec![])["version"],
        pc["version"]
    );

    let mut rules = project.server();
    rules.maps.columns = Some(|| {
        let mut cook = ColumnCook::new()?;
        cook.include_when::<Lightmap>(7, |_, _| false);
        Ok(cook)
    });
    let next = open(&rules, Purpose::Edit, vec![]);
    assert_ne!(next["version"], pc["version"]);
    assert_eq!(next["encoded"], 1);
    assert_eq!(open(&rules, Purpose::Edit, vec![])["hit"], true);
    server = project.server();
    server.maps.columns = Some(|| {
        let mut cook = ColumnCook::new()?;
        cook.include_when::<Lightmap>(7, |_, _| false);
        cook.registry.0.get_mut(Lightmap::KEY).unwrap().version += 1;
        Ok(cook)
    });
    let schema = open(&server, Purpose::Edit, vec![]);
    assert_eq!(schema["encoded"], 1);
    let old = read(&rules, &next);
    let new = read(&server, &schema);
    assert_ne!(old.hashes[&affected], new.hashes[&affected]);
    assert_eq!(old.hashes[&other], new.hashes[&other]);
    assert_eq!(
        old.hashes[&old.hierarchy_uid],
        new.hashes[&new.hierarchy_uid]
    );
}
