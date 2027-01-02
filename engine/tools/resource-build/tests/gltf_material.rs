//! Exercise the embedded, extracted and inherited StandardLit paths without a project on disk.
use base64::Engine;
use falx_build::{
    cook::{
        CacheIndex, CookStats, DiskCooker, LazyCooker, cache_index_rel_path, cooked_cache_rel_path,
        encode_fcook_storage,
    },
    import_gltf::{import_gltf, import_gltf_materials_only},
    material_v2::{
        MaterialInheritanceGraph, MaterialTomlV2, ShaderMaterialHints, record_v2_texture_usage,
        strip_ghost_textures_for_cook,
    },
    meta::{AssetMeta, CookPlatform, TextureType},
    registry::scan_workspace,
    store::MemoryWorkspaceStore,
};
use falx_runtime::fileloader::{
    cooked::{CookedAsset, CookedPixelFormat},
    material_v2::{MaterialAssetV2, ParamValue, ResolvedMaterialV2},
    shader::VariantValue,
    uid::{AssetUid, ResourceKind, builtin_uids},
};
use falx_runtime::foundation::binary::{hex_encode, sha256};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAPS: [&str; 4] = [
    "coat_map",
    "coat_roughness_map",
    "transmission_map",
    "thickness_map",
];
const SWITCH: &str = "USE_EXTENSION_MAPS";

fn uid(i: usize) -> AssetUid {
    AssetUid::deterministic("gltf", &i.to_string())
}

fn document() -> Value {
    let mut bytes = Vec::new();
    let mut png = png::Encoder::new(&mut bytes, 2, 1);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()
        .unwrap()
        .write_image_data(&[0, 255, 63, 255, 255, 0, 127, 255])
        .unwrap();
    let uri = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    );
    let vertices = [0f32, 0., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 1.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    let mesh = base64::engine::general_purpose::STANDARD.encode(vertices);
    json!({
        "asset":{"version":"2.0"},
        "buffers":[{"uri":format!("data:application/octet-stream;base64,{mesh}"),"byteLength":60}],
        "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":24}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
                     {"bufferView":1,"componentType":5126,"count":3,"type":"VEC2"}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0,"TEXCOORD_0":1},"material":0}]}],
        "nodes":[{"mesh":0}],"scenes":[{"nodes":[0]}],"scene":0,
        "images":(0..9).map(|i| json!({"name":format!("mask{i}"),"uri":uri})).collect::<Vec<_>>(),
        "textures":(0..9).map(|i| json!({"source":8-i})).collect::<Vec<_>>(),
        "materials":[{"name":"Layers","pbrMetallicRoughness":{"metallicFactor":0},
            "extensions":{
                "KHR_materials_clearcoat":{"clearcoatFactor":0.75, "clearcoatRoughnessFactor":0.625,
                    "clearcoatTexture":{"index":0}, "clearcoatRoughnessTexture":{"index":1}},
                "KHR_materials_transmission":{"transmissionFactor":0.875, "transmissionTexture":{"index":2}},
                "KHR_materials_volume":{"thicknessFactor":0.125, "thicknessTexture":{"index":3}}
            }
        }]
    })
}

#[test]
fn embedded_and_extracted_cook_preserve_linear_layers() {
    let source = document().to_string().into_bytes();
    let path = "assets/layers.gltf";
    let gltf = import_gltf(path, &source, 1., true, &|_| None).unwrap();
    let header = import_gltf_materials_only(path, &source).unwrap();
    let m = &gltf.materials[0];
    let expected = m.resolve(|i| Some(uid(i)));
    assert_eq!(expected, header[0].resolve(|i| Some(uid(i))));
    assert_eq!(expected.keywords[SWITCH], VariantValue::Bool(true));
    assert_eq!(expected.params["coat_weight"], ParamValue::F32(0.75));
    assert_eq!(expected.params["coat_roughness"], ParamValue::F32(0.625));
    assert_eq!(expected.params["transmission"], ParamValue::F32(0.875));
    assert_eq!(
        expected.params["optics_params"],
        ParamValue::Vec4([0.125, 1., 0., 0.])
    );

    let mut files = BTreeMap::from([(path.into(), source)]);
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let find = |kind, i| {
        registry
            .records
            .values()
            .find(|r| r.source_file == path && r.kind == kind && r.sub_index == Some(i))
            .unwrap()
            .uid
    };
    let mut cooker = LazyCooker::new(&mut files, &registry);
    let material = find(ResourceKind::Material, 0);
    for platform in [CookPlatform::Web, CookPlatform::Pc, CookPlatform::Android] {
        let CookedAsset::Material(cooked) = cooker.cook_uid(material, platform).unwrap() else {
            panic!("material not cooked");
        };
        assert_eq!(cooked.dependencies().len(), 4);
        assert_eq!(cooked.keywords, expected.keywords);
        assert_eq!(cooked.params, expected.params);
        assert_eq!(
            ResolvedMaterialV2::decode(&cooked.encode().unwrap()).unwrap(),
            cooked
        );
        for (i, slot) in MAPS.iter().enumerate() {
            let texture = find(ResourceKind::Texture, 8 - i as u32);
            assert_eq!(cooked.textures[*slot], Some(texture));
            let CookedAsset::Texture(tex) = cooker.cook_uid(texture, platform).unwrap() else {
                panic!("mask not cooked");
            };
            assert!(
                !tex.format.is_srgb(),
                "{platform:?} {slot} {:?}",
                tex.format
            );
            assert_ne!(
                tex.format,
                CookedPixelFormat::Bc4RUnorm,
                "must retain green"
            );
            assert!(tex.width >= 2);
        }
    }

    // Simulate an extracted V2 asset saved before the derived keyword existed.
    let mut doc = m.resolve_v2_toml(uid(77), |i| Some(uid(i)));
    doc.keywords.remove(SWITCH);
    let mut usages = BTreeMap::new();
    record_v2_texture_usage(&doc, &mut usages);
    for (i, name) in MAPS.iter().enumerate() {
        assert_eq!(expected.textures[*name], Some(uid(8 - i)));
        assert_eq!(gltf.info.texture_types[8 - i], TextureType::Masks);
        assert_eq!(usages[&uid(8 - i)], TextureType::Masks);
    }
    let mut graph = MaterialInheritanceGraph::from_files(&BTreeMap::from([(
        "assets/extracted.material.toml".into(),
        doc.to_toml_bytes().unwrap(),
    )]))
    .unwrap();
    let (extracted, _) = graph
        .resolve_with_hints(doc.uid, |_| ShaderMaterialHints::builtin_lit())
        .unwrap();
    assert_eq!(extracted.keywords, expected.keywords);
    assert_eq!(
        extracted.effective_compile_key,
        expected.effective_compile_key
    );

    let mut child = MaterialAssetV2 {
        parent: Some(doc.uid),
        shader: None,
        ..Default::default()
    };
    // Clearing one slot in the Inspector writes false for its binding keyword.
    // The resolved material still needs the other inherited maps.
    child.texture_overrides.insert("coat_map".into(), None);
    child
        .keyword_overrides
        .insert(SWITCH.into(), VariantValue::Bool(false));
    let insert_saved_child = |graph: &mut MaterialInheritanceGraph, id, child: &MaterialAssetV2| {
        let raw = MaterialTomlV2::from_asset(id, child)
            .to_toml_bytes()
            .unwrap();
        let path = format!("assets/{id}.material.toml");
        let saved = MaterialTomlV2::parse(&path, &raw).unwrap();
        assert_eq!(saved.to_asset(), *child);
        assert!(!saved.referenced_uids().contains(&AssetUid::NIL));
        graph.insert(id, path, saved.to_asset(), &raw);
    };
    insert_saved_child(&mut graph, uid(79), &child);
    let partial = graph
        .resolve(uid(79), Default::default(), |_| false)
        .unwrap();
    assert_eq!(partial.keywords[SWITCH], VariantValue::Bool(true));
    assert_eq!(partial.textures["coat_map"], None);
    for name in &MAPS[1..] {
        assert_eq!(partial.textures[*name], extracted.textures[*name]);
    }
    child.keyword_overrides.clear();
    for name in MAPS {
        child.texture_overrides.insert(name.into(), None);
    }
    // Even when the reflected variant now has no active slots, cleaning ghost
    // images must not restore the parent's maps when the child is saved again.
    let mut cleared = MaterialTomlV2::from_asset(uid(78), &child);
    cleared.textures.insert("normal_map".into(), Some(uid(7)));
    assert_eq!(cleared.clean_ghost_textures(&[]), ["normal_map"]);
    assert_eq!(cleared.to_asset(), child);
    insert_saved_child(&mut graph, uid(78), &cleared.to_asset());
    let (child, _) = graph
        .resolve_with_hints(uid(78), |_| ShaderMaterialHints::builtin_lit())
        .unwrap();
    assert!(!child.keywords.contains_key(SWITCH));
    assert_ne!(child.effective_compile_key, extracted.effective_compile_key);
    let locked = graph
        .resolve(uid(78), Default::default(), |_| true)
        .unwrap();
    assert_eq!(
        locked.effective_compile_key,
        extracted.effective_compile_key
    );
}

#[test]
fn only_the_stale_embedded_material_is_recooked() {
    let path = "assets/layers.gltf";
    let source = document().to_string().into_bytes();
    let mut files = BTreeMap::from([(path.into(), source)]);
    let (registry, _) = scan_workspace(&mut files).unwrap();
    let find = |kind, i| {
        registry
            .records
            .values()
            .find(|r| r.source_file == path && r.kind == kind && r.sub_index == Some(i))
            .unwrap()
            .uid
    };
    let material = find(ResourceKind::Material, 0);
    let mesh = find(ResourceKind::Mesh, 0);
    let texture = find(ResourceKind::Texture, 8);
    let meta_path = registry.records[&material].meta_file.as_ref().unwrap();
    let meta = AssetMeta::parse(meta_path, &files[meta_path]).unwrap();

    // Model the old FLXMAT02 payload: the scalar factors survived, but Cook
    // stripped every layer image. Use the real old rule, length and checksum
    // so this would be a valid cache hit without the material rule change.
    let old = import_gltf_materials_only(path, &files[path]).unwrap()[0].resolve(|_| None);
    assert!(old.dependencies().is_empty());
    assert!(!old.keywords.contains_key(SWITCH));
    let bytes = encode_fcook_storage(&CookedAsset::Material(old.clone())).unwrap();
    for platform in [CookPlatform::Web, CookPlatform::Pc, CookPlatform::Android] {
        let mut seed = LazyCooker::new(&mut files, &registry);
        seed.cook_uid(mesh, platform).unwrap();
        seed.cook_uid(texture, platform).unwrap();
        let CookedAsset::Material(expected) = seed.cook_uid(material, platform).unwrap() else {
            panic!("missing embedded material");
        };
        assert_eq!(expected.params, old.params);
        assert_eq!(expected.dependencies().len(), 4);
        let index_path = cache_index_rel_path(platform);
        let cache_path = cooked_cache_rel_path(platform, material);
        let mut index = CacheIndex::parse(&files[&index_path]).unwrap();
        let rule = meta.platform_rule_hash(platform);
        assert_eq!(
            index.entries[&mesh].rule_hash,
            format!("mesh-hybrid1:{rule}")
        );
        assert_eq!(index.entries[&texture].rule_hash, rule);
        let entry = index.entries.get_mut(&material).unwrap();
        assert_ne!(entry.rule_hash, rule);
        entry.rule_hash = rule;
        entry.byte_len = bytes.len() as u64;
        entry.content_hash = hex_encode(&sha256(&bytes));
        assert!(entry.matches_bytes(&bytes));
        files.insert(cache_path, bytes.clone());
        files.insert(index_path, index.to_json_bytes().unwrap());

        // The two backends start from independent copies of the same old cache.
        let store = MemoryWorkspaceStore::from_files(files.clone());
        let mut disk = DiskCooker::new(&store, &registry);
        let mut lazy = LazyCooker::new(&mut files, &registry);
        let check = |cook: &mut dyn FnMut(AssetUid) -> CookedAsset| {
            for _ in 0..2 {
                let CookedAsset::Material(mat) = cook(material) else {
                    panic!("expected material")
                };
                assert_eq!(mat, expected);
            }
            cook(mesh);
            cook(texture);
        };
        check(&mut |id| disk.cook_uid(id, platform).unwrap());
        check(&mut |id| lazy.cook_uid(id, platform).unwrap());
        let stats = CookStats {
            cache_misses: 1,
            cache_hits: 3,
        };
        assert_eq!(disk.stats, stats);
        assert_eq!(lazy.stats, stats);
    }
}

#[test]
fn unbinding_either_sibling_keeps_the_pair_until_the_last_image_is_removed() {
    let id = uid(81);
    for slot in MAPS {
        let coat = slot.starts_with("coat");
        let mut asset = MaterialAssetV2::master(builtin_uids::lit_shader());
        let mut graph = MaterialInheritanceGraph::with_builtins();
        let keywords = &mut asset.keyword_overrides;
        if coat {
            keywords.insert("SHADING_MODEL".into(), VariantValue::Int(2));
        } else {
            keywords.insert("USE_TRANSMISSION".into(), VariantValue::Bool(true));
        }
        let pair = if coat { &MAPS[..2] } else { &MAPS[2..] };
        for (i, &name) in pair.iter().enumerate() {
            asset.texture_overrides.insert(name.into(), Some(uid(i)));
        }
        let mut resolve = |asset: &MaterialAssetV2| {
            graph.insert(id, "pair".into(), asset.clone(), b"pair");
            graph.resolve(id, Default::default(), |_| false).unwrap()
        };
        let full = resolve(&asset);
        assert_eq!(full.keywords[SWITCH], VariantValue::Bool(true));
        // applyTextureBinding writes false even when the other slot is still set.
        asset
            .keyword_overrides
            .insert(SWITCH.into(), VariantValue::Bool(false));
        asset.texture_overrides.insert(slot.into(), None);
        let partial = resolve(&asset);
        let sibling = pair.iter().copied().find(|&name| name != slot).unwrap();
        assert_eq!(partial.effective_compile_key, full.effective_compile_key);
        assert_eq!(
            partial.dependencies(),
            vec![full.textures[sibling].unwrap()]
        );
        asset.texture_overrides.insert(sibling.into(), None);
        let empty = resolve(&asset);
        assert!(empty.dependencies().is_empty());
        assert!(!empty.keywords.contains_key(SWITCH));
        assert_ne!(empty.effective_compile_key, full.effective_compile_key);
    }
}

#[test]
fn legacy_single_map_and_locked_inheritance() {
    let source = format!(
        "uid = '{}'\nclearcoat = 0.7\n[pbr.maps.coat]\ntexture = '{}'\n",
        uid(20),
        uid(21)
    );
    let files = |s: String| BTreeMap::from([("assets/old.material.toml".into(), s.into_bytes())]);
    let graph = MaterialInheritanceGraph::from_files(&files(source.clone())).unwrap();
    let resolved = graph
        .resolve(uid(20), Default::default(), |_| false)
        .unwrap();
    assert_eq!(resolved.keywords[SWITCH], VariantValue::Bool(true));
    assert_eq!(resolved.textures["coat_map"], Some(uid(21)));
    assert!(!resolved.textures.contains_key("coat_roughness_map"));
    assert!(
        MaterialInheritanceGraph::from_files(&files(source + "uv = 1\n"))
            .err()
            .unwrap()
            .0
            .contains("TEXCOORD_0")
    );

    let old = format!("uid = '{}'\nclearcoat = 0.7\n", uid(20));
    let mut graph = MaterialInheritanceGraph::from_files(&files(old)).unwrap();
    let child = MaterialAssetV2 {
        parent: Some(uid(20)),
        shader: None,
        texture_overrides: BTreeMap::from([("coat_map".into(), Some(uid(21)))]),
        ..Default::default()
    };
    graph.insert(uid(22), "child".into(), child, b"child");
    let err = graph
        .resolve(uid(22), Default::default(), |_| true)
        .unwrap_err();
    assert!(err.0.contains("locked static switches"));
    let unlocked = graph
        .resolve(uid(22), Default::default(), |_| false)
        .unwrap();
    assert_eq!(unlocked.keywords[SWITCH], VariantValue::Bool(true));
}

#[test]
fn inactive_layers_are_only_stripped_at_cook_and_old_materials_keep_scalar_factors() {
    let mut doc = document();
    let e = &mut doc["materials"][0]["extensions"];
    e["KHR_materials_clearcoat"]["clearcoatFactor"] = json!(0);
    e["KHR_materials_transmission"]["transmissionFactor"] = json!(0);
    let header = import_gltf_materials_only("off.gltf", doc.to_string().as_bytes()).unwrap();
    let mut off = header[0].resolve(|i| Some(uid(i)));
    assert_eq!(off.textures.len(), 4);
    assert!(!off.keywords.contains_key(SWITCH));
    assert_eq!(
        strip_ghost_textures_for_cook(&mut off, &ShaderMaterialHints::builtin_lit()).len(),
        4
    );
    assert!(off.dependencies().is_empty());

    let legacy = format!(
        "uid = \"{}\"\nclearcoat = 0.7\ncoat_roughness = 0.4\n",
        uid(93)
    );
    let files = BTreeMap::from([("assets/old.material.toml".into(), legacy.into_bytes())]);
    let graph = MaterialInheritanceGraph::from_files(&files).unwrap();
    let old = graph
        .resolve(uid(93), Default::default(), |_| false)
        .unwrap();
    assert_eq!(old.params["coat_weight"], ParamValue::F32(0.7));
    assert_eq!(old.params["coat_roughness"], ParamValue::F32(0.4));
    assert!(!old.keywords.contains_key(SWITCH));
    assert_eq!(
        ResolvedMaterialV2::decode(&old.encode().unwrap()).unwrap(),
        old
    );
}

#[test]
fn reject_ambiguous_sources_and_over_budget_pairs_before_shader_collection() {
    let check = |doc: &Value, hint: &str| {
        let bytes = doc.to_string();
        for message in [
            import_gltf_materials_only("bad.gltf", bytes.as_bytes())
                .unwrap_err()
                .0,
            import_gltf("bad.gltf", bytes.as_bytes(), 1., true, &|_| None)
                .unwrap_err()
                .0,
        ] {
            assert!(message.contains(hint), "{message} should mention {hint}");
        }
    };
    let mut doc = document();
    let m = &mut doc["materials"][0];
    m["pbrMetallicRoughness"]["baseColorTexture"] = json!({"index":4});
    m["pbrMetallicRoughness"]["metallicRoughnessTexture"] = json!({"index":5});
    m["normalTexture"] = json!({"index":6});
    m["emissiveTexture"] = json!({"index":7});
    m["occlusionTexture"] = json!({"index":8});
    check(&doc, "limit 8");
    doc["materials"][0]["occlusionTexture"]["index"] = json!(5);
    import_gltf_materials_only("packed.gltf", doc.to_string().as_bytes()).unwrap();
    let mut doc = document();
    doc["materials"][0]["extensions"]["KHR_materials_volume"]["thicknessTexture"]["texCoord"] =
        json!(1);
    check(&doc, "TEXCOORD_0");
    let mut doc = document();
    doc["materials"][0]["normalTexture"] = json!({"index":1});
    check(&doc, "normal texture");
    let mut doc = document();
    doc["samplers"] = json!([{"wrapS":33071}]);
    doc["textures"][0]["sampler"] = json!(0);
    check(&doc, "linear repeat");
    let mut doc = document();
    doc["materials"][0]["extensions"]["KHR_materials_anisotropy"] =
        json!({"anisotropyStrength":0.5});
    check(&doc, "Anisotropic");
}

/// Optional check of unmapped legacy projects. Never invoke a project scan here:
/// the production registry may update metadata and private project caches.
#[test]
#[ignore = "set FALX_GLTF_LEGACY_PROJECTS to a path list of local legacy projects"]
fn legacy_project_variants_read_only() {
    use std::{env, fs, path::Path};

    fn inspect(root: &Path, dir: &Path, files: &mut BTreeMap<String, Vec<u8>>) -> usize {
        let mut embedded = 0;
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let ty = entry.file_type().unwrap();
            if ty.is_dir() {
                embedded += inspect(root, &path, files);
            } else if ty.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let lower = rel.to_ascii_lowercase();
                if lower.ends_with(".material.toml") {
                    files.insert(rel, fs::read(path).unwrap());
                } else if lower.ends_with(".gltf") || lower.ends_with(".glb") {
                    let materials =
                        import_gltf_materials_only(&rel, &fs::read(path).unwrap()).unwrap();
                    for m in &materials {
                        assert!(
                            !m.resolve(|i| Some(uid(i))).keywords.contains_key(SWITCH),
                            "{rel}"
                        );
                    }
                    embedded += materials.len();
                }
            }
        }
        embedded
    }

    let mut total = 0;
    for root in env::split_paths(&env::var_os("FALX_GLTF_LEGACY_PROJECTS").unwrap()) {
        let mut files = BTreeMap::new();
        let embedded = inspect(&root, &root.join("assets"), &mut files);
        let graph = MaterialInheritanceGraph::from_files(&files).unwrap();
        let mut mapless = 0;
        for &id in graph.materials.keys() {
            let old = ResolvedMaterialV2::resolve_chain(id, Default::default(), |key| {
                Ok(&graph.materials[&key])
            })
            .unwrap();
            let resolved = graph.resolve(id, Default::default(), |_| false).unwrap();
            assert!(!resolved.keywords.contains_key(SWITCH));
            assert_eq!(resolved, old, "{id}");
            if graph.paths[&id].starts_with("assets/")
                && resolved.shader_uid == builtin_uids::lit_shader()
                && resolved.textures.values().all(Option::is_none)
            {
                assert_eq!(
                    ResolvedMaterialV2::decode(&resolved.encode().unwrap()).unwrap(),
                    old
                );
                mapless += 1;
            }
        }
        total += files.len() + embedded;
        println!(
            "{}: {} standalone ({mapless} mapless StandardLit), {embedded} embedded",
            root.display(),
            files.len()
        );
    }
    assert!(total > 0);
}
