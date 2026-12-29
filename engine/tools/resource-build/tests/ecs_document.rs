use falx_build::project::{SceneToml, UiLayoutToml};

const SCENE: &str = r#"
format="falx.ecs"
version=2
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
        .replace("version=2", "version=1")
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
fn edited_scene_fields_cook_to_registered_pose_and_name_columns() {
    use falx_runtime::{
        ecs::EcsWorld,
        fileloader::{
            ecs_asset::FalxComponent,
            uid::AssetUid,
            world_format::{
                CellId,
                column_install::PreparedCell,
                columns::{Batch, CellColumns},
            },
        },
        scene::{Name, Pose, components::registry},
    };

    let mut scene = SceneToml::parse("before.scene.toml", SCENE.as_bytes()).unwrap();
    let root = &mut scene.entities[0];
    let pose = Pose {
        translation: [12., 0., -2.],
        rotation: [0., 0.75, 0.],
        ..Default::default()
    };
    root.put(pose);
    root.put(Name("入口".into()));
    let saved = scene.to_toml_bytes().unwrap();
    let reopened = SceneToml::parse("after.scene.toml", &saved).unwrap();
    let cooked = reopened.to_cooked().unwrap();
    let rows: Vec<_> = cooked.entities.iter().collect();
    assert_eq!(rows.len(), 1); // The editor-only child is excluded by the existing Cook.
    assert_eq!(rows[0].require::<Pose>().unwrap(), pose);
    assert_eq!(rows[0].require::<Name>().unwrap().0, "入口");

    let reg = registry();
    let batch = Batch {
        ids: rows.iter().map(|row| row.id).collect(),
        columns: [Pose::KEY, Name::KEY]
            .map(|key| reg.get(key).unwrap().encode_column(&rows).unwrap())
            .into(),
    };
    let file = CellColumns {
        owner: reopened.uid,
        uid: AssetUid::deterministic("test", "edited"),
        cell_id: CellId::PERSISTENT,
        local_offset: Pose::default(),
        name: reopened.name.clone(),
        dependencies: vec![],
        shared: vec![],
        batches: vec![batch],
    };
    let bytes = file.encode(reg).unwrap();
    let prepared = PreparedCell::decode("edited", &bytes, reg).unwrap();
    let mut world = EcsWorld::new();
    let mut installed = prepared.install(&mut world).unwrap();
    let entity = installed.entity(7).unwrap();
    assert_eq!(world.get::<Pose>(entity), Some(&pose));
    assert_eq!(world.get::<Name>(entity).unwrap().0, "入口");
    assert!(installed.entity(8).is_none());
    installed.unload(&mut world).unwrap();
    assert!(world.get_entity(entity).is_err());
}

#[test]
fn reject_obsolete_and_invalid() {
    let mesh = "d7b6e9ed-5167-5e12-8de7-6ee235e18c49";
    for raw in [
        SCENE.replace("format=\"falx.ecs\"", ""),
        SCENE.replace("order=0,parent=7", "order=0,parent=8"),
        SCENE.replace("falx.transform", "falx.unknown"),
        SCENE.replace("version=1", "version=7"),
        SCENE.replace("version=2", "version=1"),
        SCENE.replace("falx.transform", "falx.level_ref"),
        format!("{SCENE}\n\"falx.mesh_renderer\"={{ mesh=\"{mesh}\", materials=[] }}"),
        format!("{SCENE}\n\"falx.mesh_renderer\"={{ mesh=\"{mesh}\", lod_meshes=[] }}"),
        format!("{SCENE}\n\"falx.lod\"={{ levels=[{{ threshold=10.0, mesh=\"{mesh}\" }}] }}"),
        format!("{SCENE}\n\"falx.lod\"={{ levels=[{{ threshold=10.0, materials=[] }}] }}"),
    ] {
        assert!(SceneToml::parse("bad", raw.as_bytes()).is_err());
    }
}

#[test]
#[cfg_attr(
    not(local_scene_examples),
    ignore = "requires local scene and UI examples"
)]
fn local_assets_load_and_cook() {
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
fn preserve_named_shared_and_lod_material_overrides() {
    use falx_runtime::{fileloader::uid::AssetUid, scene::components::MeshRendererSpec};
    let mut doc = SceneToml::parse("mesh.scene.toml", SCENE.as_bytes()).unwrap();
    let mesh = AssetUid::deterministic("test", "mesh");
    let mat = AssetUid::deterministic("test", "mat");
    let mut renderer: MeshRendererSpec =
        serde_json::from_value(serde_json::json!({"mesh":mesh})).unwrap();
    let detail = AssetUid::deterministic("test", "detail");
    renderer.set_material("paint", None, Some(mat));
    renderer.set_material("paint", Some(1), Some(detail));
    let expected = renderer.material_overrides.clone();
    doc.entities[0].put(renderer);
    let bytes = doc.to_toml_bytes().unwrap();
    let again = SceneToml::parse("mesh.scene.toml", &bytes).unwrap();
    assert_eq!(
        again.entities[0]
            .require::<MeshRendererSpec>()
            .unwrap()
            .material_overrides,
        expected
    );
    assert_eq!(bytes, again.to_toml_bytes().unwrap());
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(!text.contains("materials =") && !text.contains("lod_meshes"));
}

#[test]
fn refuse_unknown_nested_ui_fields() {
    let invalid = SCENE
        .replace("scene", "ui")
        .replace("version=2", "version=1")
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

#[test]
fn unified_compact_toml_covers_all_seven_asset_types_and_prunes_defaults() {
    use falx_build::{
        material_v2::MaterialTomlV2,
        meta::{AssetMeta, SubAssetMeta, TexturePlatformRule},
        project::{AnimationToml, AnimationTrackToml, ProjectManifest, RenderSettings},
    };
    use falx_runtime::{
        fileloader::{
            cooked::{CookedPixelFormat, SamplerConfig, TrackProperty, WrapMode},
            material_v2::{MaterialSamplerDesc, ParamValue},
            uid::{AssetUid, ResourceKind},
            world_format::{SpatialAxes, StreamingBucketConfig, WorldPartitionSettings},
        },
        render::{LightingPath, PostProcessSettings},
    };
    use std::collections::BTreeMap;

    // 1. SceneToml: single-line components, version=1 & visible=true omitted, defaults pruned, enabled=false kept
    let mut scene = SceneToml::parse("test.scene.toml", SCENE.as_bytes()).unwrap();
    scene.world_partition = Some(WorldPartitionSettings {
        enabled: false,
        spatial_axes: SpatialAxes::Xz,
        default_entity_range: 128.0,
        buckets: StreamingBucketConfig::default_buckets(),
        data_layers: vec![],
    });
    let scene_bytes = scene.to_toml_bytes().unwrap();
    let scene_text = String::from_utf8(scene_bytes.clone()).unwrap();
    assert!(!scene_text.contains("[entities.components.\"falx."), "{scene_text}");
    assert!(!scene_text.contains("version = 1,"), "{scene_text}");
    assert!(!scene_text.contains("\"falx.visibility\""), "{scene_text}");
    assert!(scene_text.contains("\"falx.transform\" = {}"), "{scene_text}");
    assert!(scene_text.contains("\"falx.hierarchy\" = {}"), "{scene_text}");
    assert!(scene_text.contains("enabled = false"), "{scene_text}");
    assert!(!scene_text.contains("spatial_axes"), "{scene_text}");
    let scene2 = SceneToml::parse("again.scene.toml", &scene_bytes).unwrap();
    assert_eq!(scene2.to_toml_bytes().unwrap(), scene_bytes);
    assert_eq!(scene2.to_cooked().unwrap(), scene.to_cooked().unwrap());
    assert_eq!(scene2.world_partition, scene.world_partition);

    // 2. UiLayoutToml: compact single-line components + pruned UiStyleDef
    let ui_src = SCENE
        .replace("scene", "ui")
        .replace("version=2", "version=1")
        .replace("falx.transform", "falx.layout");
    let ui = UiLayoutToml::parse("test.ui.toml", ui_src.as_bytes()).unwrap();
    let ui_bytes = ui.to_toml_bytes().unwrap();
    let ui_text = String::from_utf8(ui_bytes.clone()).unwrap();
    assert!(ui_text.contains("\"falx.layout\" = {}"), "{ui_text}");
    assert!(!ui_text.contains("[entities.components.\"falx."), "{ui_text}");
    let ui2 = UiLayoutToml::parse("again.ui.toml", &ui_bytes).unwrap();
    assert_eq!(ui2.to_toml_bytes().unwrap(), ui_bytes);
    assert_eq!(ui2.to_cooked().unwrap(), ui.to_cooked().unwrap());

    // 3. MaterialTomlV2: single-line params + pruned sampler defaults
    let mut params = BTreeMap::new();
    params.insert("base_color".into(), ParamValue::Vec4([0.85, 0.94, 1.0, 1.0]));
    let mut samplers = BTreeMap::new();
    samplers.insert(
        "albedo".into(),
        MaterialSamplerDesc {
            wrap_u: WrapMode::ClampToEdge,
            ..MaterialSamplerDesc::default()
        },
    );
    let mat = MaterialTomlV2 {
        schema_version: 2,
        uid: AssetUid::deterministic("test", "mat_compact"),
        shader: Some(AssetUid::deterministic("test", "shd")),
        parent: None,
        lock_static_switches: false,
        render_state: Default::default(),
        params,
        textures: BTreeMap::new(),
        samplers,
        keywords: BTreeMap::new(),
    };
    let mat_bytes = mat.to_toml_bytes().unwrap();
    let mat_text = String::from_utf8(mat_bytes.clone()).unwrap();
    assert!(!mat_text.contains("[params.base_color]"), "{mat_text}");
    assert!(
        mat_text.contains("base_color = { type = \"vec4\", value = [0.85, 0.94, 1.0, 1.0] }"),
        "{mat_text}"
    );
    assert!(mat_text.contains("albedo = { wrap_u = \"clamp_to_edge\" }"), "{mat_text}");
    let mat2 = MaterialTomlV2::parse("mat.material.toml", &mat_bytes).unwrap();
    assert_eq!(mat2, mat);
    assert_eq!(mat2.to_toml_bytes().unwrap(), mat_bytes);

    // 4. AssetMeta: texture (prunes partial sampler, keeps explicit platform), hdri (prunes default sizes), model (compact sub_assets)
    let mut tex_meta = AssetMeta::new_texture(AssetUid::deterministic("test", "t"), "wall.png");
    let tex = tex_meta.texture.as_mut().unwrap();
    tex.sampler = SamplerConfig {
        wrap_u: WrapMode::ClampToEdge,
        ..SamplerConfig::default()
    };
    tex.platforms.insert(
        "web".into(),
        TexturePlatformRule {
            format: Some(CookedPixelFormat::Rgba8UnormSrgb),
            ..Default::default()
        },
    );
    let tex_bytes = tex_meta.to_toml_bytes().unwrap();
    let tex_text = String::from_utf8(tex_bytes.clone()).unwrap();
    assert!(tex_text.contains("sampler = { wrap_u = \"clamp_to_edge\" }"), "{tex_text}");
    assert!(tex_text.contains("[texture.platforms]\nweb = { format = \"rgba8_unorm_srgb\" }"), "{tex_text}");
    assert!(!tex_text.contains("[texture.platforms.web]"), "{tex_text}");
    assert_eq!(AssetMeta::parse("wall.png.meta", &tex_bytes).unwrap(), tex_meta);

    let hdri_meta = AssetMeta::new_hdri(AssetUid::deterministic("test", "h"));
    let hdri_bytes = hdri_meta.to_toml_bytes().unwrap();
    let hdri_text = String::from_utf8(hdri_bytes.clone()).unwrap();
    assert!(!hdri_text.contains("skybox_size"), "{hdri_text}");
    assert!(hdri_text.contains("[hdri]\n"), "{hdri_text}");
    assert_eq!(AssetMeta::parse("sky.hdr.meta", &hdri_bytes).unwrap(), hdri_meta);

    let model_meta = AssetMeta::new_model(
        AssetUid::deterministic("test", "m"),
        vec![SubAssetMeta {
            sub_name: "cube".into(),
            kind: ResourceKind::Mesh,
            uid: AssetUid::deterministic("test", "cube_mesh"),
            source_index: 0,
            extracted_to: None,
        }],
    );
    let model_bytes = model_meta.to_toml_bytes().unwrap();
    let model_text = String::from_utf8(model_bytes.clone()).unwrap();
    assert!(!model_text.contains("scale ="), "{model_text}");
    assert!(!model_text.contains("generate_tangents"), "{model_text}");
    assert!(!model_text.contains("[[model.sub_assets]]"), "{model_text}");
    assert!(model_text.contains("sub_assets = ["), "{model_text}");
    assert_eq!(AssetMeta::parse("box.glb.meta", &model_bytes).unwrap(), model_meta);

    // 5. RenderSettings: prunes all defaults (incl. 75 PostProcessSettings fields) and preserves unknown tables
    let mut rs = RenderSettings::default();
    assert_eq!(rs.to_toml_bytes().unwrap(), b"");
    rs.post_process.bloom = true;
    let rs_bytes = rs.to_toml_bytes().unwrap();
    let rs_text = String::from_utf8(rs_bytes.clone()).unwrap();
    assert_eq!(rs_text, "[post_process]\nbloom = true\n");
    assert_eq!(RenderSettings::parse(&rs_bytes).unwrap(), rs);

    let with_custom = b"[custom_tool]\nflag = true\n";
    rs.lighting_path = LightingPath::Forward;
    let lp_bytes = rs.with_lighting_path_bytes(Some(with_custom)).unwrap();
    let lp_text = String::from_utf8(lp_bytes.clone()).unwrap();
    assert!(lp_text.contains("lighting_path = \"forward\""), "{lp_text}");
    assert!(lp_text.contains("[custom_tool]\nflag = true"), "{lp_text}");
    let pp_bytes = rs.with_post_process_bytes(Some(&lp_bytes)).unwrap();
    let pp_text = String::from_utf8(pp_bytes.clone()).unwrap();
    assert!(pp_text.contains("[post_process]\nbloom = true\n"), "{pp_text}");
    assert!(pp_text.contains("[custom_tool]\nflag = true"), "{pp_text}");
    // Resetting post_process back to defaults removes [post_process] while preserving [custom_tool]
    rs.post_process = PostProcessSettings::default();
    let pp_reset = rs.with_post_process_bytes(Some(&pp_bytes)).unwrap();
    let pp_reset_text = String::from_utf8(pp_reset).unwrap();
    assert!(!pp_reset_text.contains("post_process"), "{pp_reset_text}");
    assert!(pp_reset_text.contains("[custom_tool]\nflag = true"), "{pp_reset_text}");

    // 6. ProjectManifest: header keys preserved, compact output
    let manifest = ProjectManifest {
        name: "Demo".into(),
        engine_version: "0.2".into(),
        entry_scene: AssetUid::deterministic("test", "entry"),
        editor_startup_scene: None,
        default_environment: None,
        default_font: None,
    };
    let pm_bytes = manifest.to_toml_bytes().unwrap();
    let pm_text = String::from_utf8(pm_bytes.clone()).unwrap();
    assert!(pm_text.contains("engine_version = \"0.2\""), "{pm_text}");
    assert_eq!(ProjectManifest::parse(&pm_bytes).unwrap(), manifest);

    // 7. AnimationToml: skips default looping=true, keeps times/values single-line
    let anim = AnimationToml {
        uid: AssetUid::deterministic("test", "anim"),
        name: "Spin".into(),
        duration: 1.0,
        looping: true,
        tracks: vec![AnimationTrackToml {
            target_node: "Cube".into(),
            node_index: None,
            interpolation: Default::default(),
            property: TrackProperty::RotationQuat,
            times: vec![0.0, 0.5, 1.0],
            values: vec![
                [0.0, 0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }],
    };
    let anim_bytes = anim.to_toml_bytes().unwrap();
    let anim_text = String::from_utf8(anim_bytes.clone()).unwrap();
    assert!(!anim_text.contains("looping"), "{anim_text}");
    assert!(
        anim_text.contains("times = [0.0, 0.5, 1.0]\n"),
        "{anim_text}"
    );
    assert_eq!(
        AnimationToml::parse("spin.anim.toml", &anim_bytes).unwrap(),
        anim
    );
}

#[test]
#[cfg_attr(
    not(local_document_examples),
    ignore = "requires local example projects"
)]
fn local_examples_match_compact_toml_and_preserve_cooked_semantics() {
    use falx_build::{
        material_v2::MaterialTomlV2,
        mesh_source::{encode_model, model_path, parse_model},
        meta::{AssetMeta, CookPlatform},
        project::{ProjectManifest, RenderSettings},
    };
    use falx_runtime::scene::components::MeshRendererSpec;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../");
    let documents = [
        "examples/college-office/assets/ui/roam.ui.toml",
        "examples/college-office/assets/ui/tour_sc.ttf.meta",
        "examples/college-office/gameplay/roam.rs.meta",
        "examples/gameplay-ui-demo/assets/materials/beacon.material.toml",
        "examples/gameplay-ui-demo/assets/materials/floor.material.toml",
        "examples/gameplay-ui-demo/assets/scenes/arena.scene.toml",
        "examples/gameplay-ui-demo/assets/scenes/title.scene.toml",
        "examples/gameplay-ui-demo/assets/textures/panel_9slice.png.meta",
        "examples/gameplay-ui-demo/assets/ui/arena_hud.ui.toml",
        "examples/gameplay-ui-demo/assets/ui/title.ui.toml",
        "examples/gameplay-ui-demo/gameplay/arena_mode.rs.meta",
        "examples/gameplay-ui-demo/gameplay/title_mode.rs.meta",
        "examples/gameplay-ui-demo/project.toml",
        "examples/gameplay-ui-demo/settings/render.toml",
        "examples/pbr/assets/materials/ceramic.material.toml",
        "examples/pbr/assets/materials/ground.material.toml",
        "examples/pbr/assets/materials/polished-copper.material.toml",
        "examples/pbr/assets/materials/rough-copper.material.toml",
        "examples/pbr/assets/materials/tiles.material.toml",
        "examples/pbr/assets/scenes/main.scene.toml",
        "examples/pbr/assets/textures/tiles.png.meta",
        "examples/pbr/project.toml",
        "examples/pbr/settings/render.toml",
        "examples/shader-material-v2-demo/assets/materials/custom_toon_hero.material.toml",
        "examples/shader-material-v2-demo/assets/materials/dissolve_mask_template.material.toml",
        "examples/shader-material-v2-demo/assets/materials/dynamic_hero_opaque.material.toml",
        "examples/shader-material-v2-demo/assets/materials/foliage_rigid_default_fallback.material.toml",
        "examples/shader-material-v2-demo/assets/materials/fwd_transmission_glass.material.toml",
        "examples/shader-material-v2-demo/assets/materials/leaf_autumn_variant.material.toml",
        "examples/shader-material-v2-demo/assets/materials/master_wind_foliage.material.toml",
        "examples/shader-material-v2-demo/assets/materials/mid_autumn_foliage.material.toml",
        "examples/shader-material-v2-demo/assets/materials/sm0_unlit_beacon.material.toml",
        "examples/shader-material-v2-demo/assets/materials/sm1_default_lit_metal.material.toml",
        "examples/shader-material-v2-demo/assets/materials/sm2_clearcoat_carpaint.material.toml",
        "examples/shader-material-v2-demo/assets/materials/sm3_cloth_velvet.material.toml",
        "examples/shader-material-v2-demo/assets/materials/sm4_aniso_brushed.material.toml",
        "examples/shader-material-v2-demo/assets/materials/sm5_foliage_leaf.material.toml",
        "examples/shader-material-v2-demo/assets/materials/sm6_specular_tint_gem.material.toml",
        "examples/shader-material-v2-demo/assets/materials/sm7_subsurface_jade.material.toml",
        "examples/shader-material-v2-demo/assets/materials/terrain_array_ground.material.toml",
        "examples/shader-material-v2-demo/assets/scenes/main.scene.toml",
        "examples/shader-material-v2-demo/gameplay/v2_showcase.rs.meta",
        "examples/shader-material-v2-demo/project.toml",
        "examples/shader-material-v2-demo/settings/render.toml",
        "examples/small-scene/assets/env/studio.hdr.meta",
        "examples/small-scene/assets/materials/carved_stone.material.toml",
        "examples/small-scene/assets/materials/emissive_beacon.material.toml",
        "examples/small-scene/assets/materials/floor_slate.material.toml",
        "examples/small-scene/assets/materials/polished_gold.material.toml",
        "examples/small-scene/assets/models/pavilion.glb.meta",
        "examples/small-scene/assets/scenes/main.scene.toml",
        "examples/small-scene/assets/textures/accent_emissive.png.meta",
        "examples/small-scene/assets/textures/stone_albedo.png.meta",
        "examples/small-scene/assets/textures/stone_ao.png.meta",
        "examples/small-scene/assets/textures/stone_mr.png.meta",
        "examples/small-scene/assets/textures/stone_normal.png.meta",
        "examples/small-scene/project.toml",
        "examples/small-scene/settings/render.toml",
        "examples/world-streaming-demo/assets/materials/codex_hidden.material.toml",
        "examples/world-streaming-demo/assets/materials/ground.material.toml",
        "examples/world-streaming-demo/assets/materials/night_beacon.material.toml",
        "examples/world-streaming-demo/assets/materials/prewarm_always.material.toml",
        "examples/world-streaming-demo/assets/materials/prop_64m.material.toml",
        "examples/world-streaming-demo/assets/materials/proxy_distant.material.toml",
        "examples/world-streaming-demo/assets/materials/sublevel_east.material.toml",
        "examples/world-streaming-demo/assets/materials/sublevel_west.material.toml",
        "examples/world-streaming-demo/assets/materials/tower_lod0.material.toml",
        "examples/world-streaming-demo/assets/materials/tower_lod1.material.toml",
        "examples/world-streaming-demo/assets/materials/tower_lod2.material.toml",
        "examples/world-streaming-demo/assets/scenes/sublevels/outpost_east.scene.toml",
        "examples/world-streaming-demo/assets/scenes/sublevels/outpost_west.scene.toml",
        "examples/world-streaming-demo/assets/scenes/world.scene.toml",
        "examples/world-streaming-demo/gameplay/world_tour.rs.meta",
        "examples/world-streaming-demo/project.toml",
        "examples/world-streaming-demo/settings/render.toml",
    ];

    let mut models = std::collections::BTreeMap::new();
    for rel in documents {
        let full = root.join(rel);
        let raw = std::fs::read(&full).unwrap_or_else(|e| panic!("read {rel}: {e}"));
        let raw_lf = String::from_utf8(raw.clone())
            .unwrap()
            .replace("\r\n", "\n")
            .into_bytes();

        let compact = if rel.ends_with(".scene.toml") {
            let parsed = SceneToml::parse(rel, &raw).unwrap();
            let project = root.join(rel.split_once("/assets/").unwrap().0);
            for row in &parsed.entities {
                let Some(renderer) = row.read::<MeshRendererSpec>().unwrap() else {
                    continue;
                };
                let path = model_path(renderer.mesh);
                let full = project.join(&path);
                let model = models.entry(full.clone()).or_insert_with(|| {
                    let raw = std::fs::read_to_string(&full)
                        .unwrap_or_else(|e| panic!("read {}: {e}", full.display()));
                    let model = parse_model(&path, raw.as_bytes()).unwrap();
                    let encoded = encode_model(&model).unwrap();
                    assert_eq!(raw.replace("\r\n", "\n").as_bytes(), encoded, "{path}");
                    assert_eq!(parse_model(&path, &encoded).unwrap(), model);
                    model
                });
                model.validate_renderer(rel, row.id, &renderer).unwrap();
            }
            let cooked_before = parsed.to_cooked().unwrap();
            let out = parsed.to_toml_bytes().unwrap();
            let reparsed = SceneToml::parse(rel, &out).unwrap();
            assert_eq!(reparsed.to_cooked().unwrap(), cooked_before, "cooked scene mismatch: {rel}");
            assert_eq!(reparsed.world_partition, parsed.world_partition, "world_partition mismatch: {rel}");
            assert_eq!(reparsed.to_toml_bytes().unwrap(), out, "non-idempotent scene: {rel}");
            out
        } else if rel.ends_with(".ui.toml") {
            let parsed = UiLayoutToml::parse(rel, &raw).unwrap();
            let cooked_before = parsed.to_cooked().unwrap();
            let out = parsed.to_toml_bytes().unwrap();
            let reparsed = UiLayoutToml::parse(rel, &out).unwrap();
            assert_eq!(reparsed.to_cooked().unwrap(), cooked_before, "cooked ui mismatch: {rel}");
            assert_eq!(reparsed.to_toml_bytes().unwrap(), out, "non-idempotent ui: {rel}");
            out
        } else if rel.ends_with(".material.toml") {
            let parsed = MaterialTomlV2::parse(rel, &raw).unwrap();
            let asset_before = parsed.to_asset();
            let out = parsed.to_toml_bytes().unwrap();
            let reparsed = MaterialTomlV2::parse(rel, &out).unwrap();
            assert_eq!(reparsed.to_asset(), asset_before, "material asset mismatch: {rel}");
            assert_eq!(reparsed.to_toml_bytes().unwrap(), out, "non-idempotent material: {rel}");
            out
        } else if rel.ends_with(".meta") {
            let parsed = AssetMeta::parse(rel, &raw).unwrap();
            let out = parsed.to_toml_bytes().unwrap();
            let reparsed = AssetMeta::parse(rel, &out).unwrap();
            assert_eq!(reparsed, parsed, "meta mismatch: {rel}");
            for p in [CookPlatform::Pc, CookPlatform::Web, CookPlatform::Android] {
                assert_eq!(reparsed.platform_rule_hash(p), parsed.platform_rule_hash(p), "rule hash mismatch: {rel}");
            }
            assert_eq!(reparsed.to_toml_bytes().unwrap(), out, "non-idempotent meta: {rel}");
            out
        } else if rel.ends_with("/project.toml") {
            let parsed = ProjectManifest::parse(&raw).unwrap();
            let out = parsed.to_toml_bytes().unwrap();
            let reparsed = ProjectManifest::parse(&out).unwrap();
            assert_eq!(reparsed, parsed, "project manifest mismatch: {rel}");
            assert_eq!(reparsed.to_toml_bytes().unwrap(), out, "non-idempotent project: {rel}");
            out
        } else if rel.ends_with("/settings/render.toml") {
            let parsed = RenderSettings::parse(&raw).unwrap();
            let out = parsed.to_toml_bytes().unwrap();
            let reparsed = RenderSettings::parse(&out).unwrap();
            assert_eq!(reparsed, parsed, "render settings mismatch: {rel}");
            assert_eq!(reparsed.to_toml_bytes().unwrap(), out, "non-idempotent render settings: {rel}");
            out
        } else {
            panic!("unexpected example file kind: {rel}");
        };

        assert_eq!(
            String::from_utf8(raw_lf).unwrap(),
            String::from_utf8(compact).unwrap(),
            "{rel} is not in canonical compact TOML format"
        );
    }
}

#[test]
fn window_settings_validation_compact_toml_and_boot_manifest_compat() {
    use falx_build::project::WindowSettings;
    use falx_runtime::fileloader::{
        cooked::{BOOT_MANIFEST_VERSION, BootManifest},
        uid::AssetUid,
    };
    use falx_runtime::window::{PresentMode, WindowConfig, WindowMode};

    // Default config prunes all default keys to empty TOML.
    let def = WindowSettings::default();
    let def_bytes = def.to_toml_bytes().unwrap();
    assert_eq!(String::from_utf8(def_bytes.clone()).unwrap().trim(), "");
    assert_eq!(WindowSettings::parse(&def_bytes).unwrap(), def);

    // Non-default fields round-trip cleanly with default pruning.
    let custom = WindowSettings(WindowConfig {
        title: Some("Starfall Front".into()),
        mode: WindowMode::BorderlessFullscreen,
        width: 1920,
        height: 1080,
        min_width: 640,
        min_height: 360,
        resizable: true,
        present_mode: PresentMode::Mailbox,
        max_fps: 120,
        unfocused_fps: 15,
        fullscreen_shortcuts: false,
    });
    let compact = custom.to_toml_bytes().unwrap();
    let text = String::from_utf8(compact.clone()).unwrap();
    assert!(text.contains("mode = \"borderless_fullscreen\""));
    assert!(text.contains("present_mode = \"mailbox\""));
    assert!(!text.contains("resizable"));
    assert_eq!(WindowSettings::parse(&compact).unwrap(), custom);

    // Invalid configs fail validation clearly.
    assert!(WindowSettings::parse(b"width = 0\n").is_err());
    assert!(WindowSettings::parse(b"width = 640\nmin_width = 800\n").is_err());
    assert!(WindowSettings::parse(b"max_fps = 5000\n").is_err());

    // BootManifest stays backward compatible when `window` is absent and round-trips when present.
    let entry = AssetUid::deterministic("test", "/assets/scenes/main");
    let legacy_json = serde_json::json!({
        "version": BOOT_MANIFEST_VERSION,
        "platform": "dx12",
        "entry_scene": entry,
        "shaders": "shaders.fshader",
        "name": "Legacy Game"
    });
    let parsed_legacy =
        BootManifest::parse_json(&serde_json::to_vec(&legacy_json).unwrap()).unwrap();
    assert_eq!(parsed_legacy.window, None);
    assert_eq!(parsed_legacy.effective_window_title(), "Legacy Game");

    let mut with_window = parsed_legacy;
    with_window.window = Some(custom.0.clone());
    let roundtrip = BootManifest::parse_json(&with_window.to_json_bytes().unwrap()).unwrap();
    assert_eq!(roundtrip.window, Some(custom.0));
    assert_eq!(roundtrip.effective_window_title(), "Starfall Front");
}

#[test]
fn hit_test_component_compact_toml_default_pruning_and_roundtrip() {
    use falx_build::project::UiLayoutToml;
    use falx_runtime::fileloader::{
        cooked::{UiHitTestMode, UiNodeDef},
        uid::AssetUid,
    };

    let auto_node = UiNodeDef {
        id: "auto_node".into(),
        hit_test: UiHitTestMode::Auto,
        ..Default::default()
    };
    let pass_node = UiNodeDef {
        id: "pass_node".into(),
        parent: Some("auto_node".into()),
        hit_test: UiHitTestMode::PassThrough,
        ..Default::default()
    };
    let ignore_node = UiNodeDef {
        id: "ignore_node".into(),
        parent: Some("auto_node".into()),
        hit_test: UiHitTestMode::Ignore,
        ..Default::default()
    };
    let block_node = UiNodeDef {
        id: "block_node".into(),
        parent: Some("auto_node".into()),
        hit_test: UiHitTestMode::Block,
        ..Default::default()
    };

    let doc = UiLayoutToml::new(
        AssetUid::deterministic("test", "/assets/ui/hittest_compact"),
        "HitTestCompact".into(),
        None,
        vec![auto_node, pass_node, ignore_node, block_node],
    );
    let bytes = doc.to_toml_bytes().unwrap();
    let text = String::from_utf8(bytes.clone()).unwrap();
    // Auto is omitted; non-default modes serialize compactly at v1.
    assert!(!text.contains("mode = \"auto\""), "{text}");
    assert!(text.contains("pass_through"), "{text}");
    assert!(text.contains("ignore"), "{text}");
    assert!(text.contains("block"), "{text}");

    let parsed = UiLayoutToml::parse("hittest.ui.toml", &bytes).unwrap();
    let projected = parsed.to_cooked().unwrap().projected_nodes().unwrap();
    assert_eq!(projected[0].hit_test, UiHitTestMode::Auto);
    assert_eq!(projected[1].hit_test, UiHitTestMode::PassThrough);
    assert_eq!(projected[2].hit_test, UiHitTestMode::Ignore);
    assert_eq!(projected[3].hit_test, UiHitTestMode::Block);
}

#[test]
fn gameplay_behavior_entrypoint_detection_and_helper_exclusion() {
    use falx_build::{
        registry::{is_behavior_entrypoint, scan_store, scan_workspace},
        store::{DiskWorkspaceStore, WorkspaceStore},
    };
    use falx_runtime::fileloader::uid::ResourceKind;
    use std::collections::BTreeMap;

    assert!(is_behavior_entrypoint(
        "pub struct Behavior;\nimpl GameplayHost for Behavior {}"
    ));
    assert!(is_behavior_entrypoint(
        "pub struct Behavior;\nimpl falx_runtime::gameplay::GameplayHost for self::Behavior {}"
    ));
    assert!(is_behavior_entrypoint(
        "pub struct Behavior;\nimpl<'a> ::falx_runtime::gameplay::GameplayHost for Behavior {}"
    ));
    assert!(is_behavior_entrypoint(
        "// @behavior\nmacro_rules! mk { () => {}; }"
    ));
    assert!(!is_behavior_entrypoint(
        "// impl GameplayHost for Behavior {}\npub fn helper() -> f32 { 1.0 }"
    ));
    assert!(!is_behavior_entrypoint(
        "/* outer /* impl GameplayHost for Behavior {} */ still comment */\npub fn helper() {}"
    ));
    assert!(!is_behavior_entrypoint(
        "pub const DOC: &str = \"impl GameplayHost for Behavior {}\";"
    ));
    assert!(!is_behavior_entrypoint(
        "pub const RAW: &str = r#\"// @behavior\nimpl GameplayHost for Behavior {}\"#;"
    ));
    assert!(!is_behavior_entrypoint(
        "pub struct Behavior;\nimpl Default for Behavior { fn default() -> Self { Self } }"
    ));
    assert!(!is_behavior_entrypoint(
        "pub struct Other;\nimpl GameplayHost for Other {}"
    ));

    let entry_src = b"pub struct Behavior;\nimpl GameplayHost for Behavior {}\n".to_vec();
    let tagged_src = b"// @behavior\npub struct Behavior;\n".to_vec();
    let util_src = concat!(
        "// impl GameplayHost for Behavior {}\n",
        "pub const NOTE: &str = \"impl GameplayHost for Behavior {}\";\n",
        "pub fn double(x: f32) -> f32 { x * 2.0 }\n",
    )
    .as_bytes()
    .to_vec();
    let nested_helper_src = b"pub fn triple(x: f32) -> f32 { x * 3.0 }\n".to_vec();
    let data_json = br#"{"wave": 1}"#.to_vec();
    let legacy_src = b"pub struct Behavior;\n".to_vec();
    let legacy_meta =
        b"uid = \"01234567-89ab-cdef-0123-456789abcdef\"\nimporter_version = 1\nkind = \"behavior\"\n"
            .to_vec();

    // 1. In-memory scan_workspace
    let mut files = BTreeMap::new();
    files.insert("gameplay/entry.rs".into(), entry_src.clone());
    files.insert("gameplay/tagged.rs".into(), tagged_src.clone());
    files.insert("gameplay/util.rs".into(), util_src.clone());
    files.insert("gameplay/sub/helper.rs".into(), nested_helper_src.clone());
    files.insert("gameplay/data.json".into(), data_json.clone());
    files.insert("gameplay/legacy.rs".into(), legacy_src.clone());
    files.insert("gameplay/legacy.rs.meta".into(), legacy_meta.clone());

    let (reg, created) = scan_workspace(&mut files).unwrap();
    assert_eq!(created.len(), 2, "only new behavior entrypoints get .meta: {created:?}");
    assert!(files.contains_key("gameplay/entry.rs.meta"));
    assert!(files.contains_key("gameplay/tagged.rs.meta"));
    assert!(!files.contains_key("gameplay/util.rs.meta"));
    assert!(!files.contains_key("gameplay/sub/helper.rs.meta"));
    assert!(!files.contains_key("gameplay/data.json.meta"));

    assert_eq!(
        reg.get(reg.resolve_path("/gameplay/entry").unwrap()).unwrap().kind,
        ResourceKind::Behavior
    );
    assert_eq!(
        reg.get(reg.resolve_path("/gameplay/tagged").unwrap()).unwrap().kind,
        ResourceKind::Behavior
    );
    assert_eq!(
        reg.get(reg.resolve_path("/gameplay/legacy").unwrap()).unwrap().kind,
        ResourceKind::Behavior
    );
    assert!(reg.resolve_path("/gameplay/util").is_none());
    assert!(reg.resolve_path("/gameplay/sub/helper").is_none());

    // 2. Disk-backed scan_store
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "falx-behavior-discovery-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(root.join("gameplay/sub")).unwrap();
    std::fs::write(root.join("gameplay/entry.rs"), &entry_src).unwrap();
    std::fs::write(root.join("gameplay/tagged.rs"), &tagged_src).unwrap();
    std::fs::write(root.join("gameplay/util.rs"), &util_src).unwrap();
    std::fs::write(root.join("gameplay/sub/helper.rs"), &nested_helper_src).unwrap();
    std::fs::write(root.join("gameplay/data.json"), &data_json).unwrap();
    std::fs::write(root.join("gameplay/legacy.rs"), &legacy_src).unwrap();
    std::fs::write(root.join("gameplay/legacy.rs.meta"), &legacy_meta).unwrap();

    let store = DiskWorkspaceStore::new(&root).unwrap();
    let (disk_reg, disk_created) = scan_store(&store).unwrap();
    assert_eq!(disk_created.len(), 2, "disk scan created: {disk_created:?}");
    assert!(store.exists("gameplay/entry.rs.meta"));
    assert!(store.exists("gameplay/tagged.rs.meta"));
    assert!(!store.exists("gameplay/util.rs.meta"));
    assert!(!store.exists("gameplay/sub/helper.rs.meta"));
    assert!(disk_reg.resolve_path("/gameplay/entry").is_some());
    assert!(disk_reg.resolve_path("/gameplay/tagged").is_some());
    assert!(disk_reg.resolve_path("/gameplay/legacy").is_some());
    assert!(disk_reg.resolve_path("/gameplay/util").is_none());
    assert!(disk_reg.resolve_path("/gameplay/sub/helper").is_none());
    let _ = std::fs::remove_dir_all(&root);
}
