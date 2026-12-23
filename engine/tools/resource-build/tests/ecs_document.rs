use falx_build::project::{SceneToml, UiLayoutToml};

const SCENE: &str = r#"
format="falx.ecs"
version=1
kind="scene"
name="Office"
uid="e8784d57-17c9-5250-b7a8-fceb614b8e20"
next_id=19
[[entities]]
id=8
[entities.components]
"falx.name"={version=1,value="Camera"}
"falx.hierarchy"={version=1,order=0,parent=7}
"falx.transform"={version=1}
"falx.editor_only"={version=1}
[[entities]]
id=7
[entities.components]
"falx.name"={version=1,value="Root"}
"falx.hierarchy"={version=1,order=0}
"falx.transform"={version=1}
"#;

#[test]
fn scene_and_ui_roundtrip() {
    let scene = SceneToml::parse("test.scene.toml", SCENE.as_bytes()).unwrap();
    let bytes = scene.to_toml_bytes().unwrap();
    let loaded = SceneToml::parse("again", &bytes).unwrap();
    assert_eq!(loaded.to_toml_bytes().unwrap(), bytes);
    assert_eq!(loaded.entities[0].id, 7);
    assert_eq!(loaded.to_cooked().unwrap().entities.len(), 1);
    let ui = SCENE
        .replace("scene", "ui")
        .replace("falx.transform", "falx.layout");
    let layout = UiLayoutToml::parse("test.ui.toml", ui.as_bytes()).unwrap();
    let saved = layout.to_toml_bytes().unwrap();
    assert_eq!(
        UiLayoutToml::parse("again", &saved)
            .unwrap()
            .to_toml_bytes()
            .unwrap(),
        saved
    );
    assert_eq!(layout.to_cooked().unwrap().nodes.len(), 1);
}
#[test]
fn reject_obsolete_and_invalid() {
    for raw in [
        SCENE.replace("format=\"falx.ecs\"", ""),
        SCENE.replace("order=0,parent=7", "order=0,parent=8"),
        SCENE.replace("falx.transform", "falx.unknown"),
        SCENE.replace("version=1", "version=7"),
    ] {
        assert!(SceneToml::parse("bad", raw.as_bytes()).is_err());
    }
}

#[test]
fn shipped_assets_load_and_cook() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples");
    for name in [
        "small-scene/assets/scenes/main",
        "pbr/assets/scenes/main",
        "gameplay-ui-demo/assets/scenes/title",
        "gameplay-ui-demo/assets/scenes/arena",
    ] {
        let scene = SceneToml::parse(
            name,
            &std::fs::read(root.join(format!("{name}.scene.toml"))).unwrap(),
        )
        .unwrap();
        let bytes = scene.to_toml_bytes().unwrap();
        let asset = scene.to_cooked().unwrap();
        assert_eq!(
            asset,
            SceneToml::parse(name, &bytes).unwrap().to_cooked().unwrap()
        );
        assert_eq!(
            asset,
            falx_runtime::fileloader::cooked::SceneAsset::decode(&asset.encode().unwrap()).unwrap()
        );
    }
    for name in [
        "college-office/assets/ui/roam",
        "gameplay-ui-demo/assets/ui/title",
        "gameplay-ui-demo/assets/ui/arena_hud",
    ] {
        let ui = UiLayoutToml::parse(
            name,
            &std::fs::read(root.join(format!("{name}.ui.toml"))).unwrap(),
        )
        .unwrap();
        let asset = ui.to_cooked().unwrap();
        assert_eq!(
            asset,
            UiLayoutToml::parse(name, &ui.to_toml_bytes().unwrap())
                .unwrap()
                .to_cooked()
                .unwrap()
        );
        assert_eq!(
            asset,
            falx_runtime::fileloader::cooked::UiLayoutAsset::decode(&asset.encode().unwrap())
                .unwrap()
        );
    }
}
#[test]
fn preserve_sparse_material_slots_and_refuse_unknown_nested_ui_fields() {
    use falx_runtime::{ecs::fields::MeshRendererSpec, fileloader::uid::AssetUid};
    let mut doc = SceneToml::parse("mesh.scene.toml", SCENE.as_bytes()).unwrap();
    let mesh = AssetUid::deterministic("test", "mesh");
    let mat = AssetUid::deterministic("test", "mat");
    let mut renderer: MeshRendererSpec =
        serde_json::from_value(serde_json::json!({"mesh":mesh})).unwrap();
    renderer.materials = vec![None, Some(mat), None];
    doc.entities[0].put(renderer);
    let bytes = doc.to_toml_bytes().unwrap();
    let again = SceneToml::parse("mesh.scene.toml", &bytes).unwrap();
    assert_eq!(
        again.entities[0]
            .require::<MeshRendererSpec>()
            .unwrap()
            .materials,
        [None, Some(mat), None]
    );
    assert_eq!(bytes, again.to_toml_bytes().unwrap());
    let invalid = SCENE
        .replace("scene", "ui")
        .replace("falx.transform", "falx.layout")
        .replace(
            "\"falx.layout\"={version=1}",
            "\"falx.layout\"={version=1,value={widht=10}}",
        );
    let error = UiLayoutToml::parse("broken.ui.toml", invalid.as_bytes())
        .err()
        .unwrap();
    assert!(error.0.contains("widht"), "{error}");
}
