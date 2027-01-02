pub mod anim_compress;
mod animation_graph;
pub mod compact_toml;
pub mod compress;
pub mod cook;
mod hybrid_cache;
pub mod ibl;
#[cfg(not(target_arch = "wasm32"))]
pub mod import_fbx;
pub mod import_gltf;
pub mod import_texture;
pub mod legacy_v1_toml;
pub mod material_v2;
pub mod mesh_source;
pub mod meta;
pub mod pak;
#[path = "partition/partition.rs"]
pub mod partition;
pub mod project;
pub mod registry;
pub mod store;
mod texture_auto_size;
pub mod volume;

/// Dispatches model import across `.glb`/`.gltf` and host-only `.fbx` while keeping
/// `wasm32` builds 100% pure Rust with zero `ufbx` dependency.
pub fn import_model_source(
    source_path: &str,
    bytes: &[u8],
    scale: f32,
    generate_tangents: bool,
    resolve_external: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> falx_runtime::foundation::Result<import_gltf::ImportedGltf> {
    let is_fbx = std::path::Path::new(source_path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("fbx"));
    if is_fbx {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut imported = import_fbx::import_fbx(source_path, bytes, scale, generate_tangents)?;
            for (mesh_entry, morph_set) in imported
                .model
                .meshes
                .iter_mut()
                .zip(imported.mesh_morphs)
            {
                if let Some(raw) = morph_set
                    && !raw.names.is_empty()
                {
                    let per_target = raw
                        .per_target
                        .into_iter()
                        .map(|list| {
                            list.into_iter()
                                .map(|d| falx_runtime::fileloader::cooked::MorphDelta {
                                    vertex_index: d.vertex_index,
                                    dp: d.dp,
                                    dn: d.dn,
                                    dt: d.dt,
                                })
                                .collect()
                        })
                        .collect();
                    let built = falx_runtime::fileloader::cooked::MorphTargets::build_sparse(
                        raw.names,
                        raw.default_weights,
                        per_target,
                        1e-6,
                    )?;
                    built.validate(mesh_entry.mesh.vertices.len())?;
                    mesh_entry.mesh.morph_targets = Some(built);
                }
            }
            return Ok(imported.model);
        }
        #[cfg(target_arch = "wasm32")]
        {
            return Err(falx_runtime::foundation::Error(format!(
                "{source_path}: FBX import is only supported on native host builds"
            )));
        }
    }
    import_gltf::import_gltf(source_path, bytes, scale, generate_tangents, resolve_external)
}

/// Dispatches animation clip + rest-rig import across `.glb`/`.gltf` and host-only `.fbx`,
/// embedding FBX BlendShape tracks as `TrackProperty::MorphWeight`.
pub fn import_model_clip_with_rest_rig(
    source_path: &str,
    bytes: &[u8],
    scale: f32,
    index: usize,
    resolve_external: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> falx_runtime::foundation::Result<(
    falx_runtime::fileloader::cooked::AnimationClipAsset,
    falx_runtime::rig::Rig,
)> {
    let is_fbx = std::path::Path::new(source_path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("fbx"));
    if is_fbx {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (mut clip, morph_tracks, rest_rig) =
                import_fbx::import_fbx_clip_with_rest_rig(source_path, bytes, scale, index)?;
            for mt in morph_tracks {
                if mt.times.is_empty() || mt.times.len() != mt.weights.len() {
                    continue;
                }
                if let Some(&last) = mt.times.last() {
                    clip.duration = clip.duration.max(last);
                }
                clip.tracks
                    .push(falx_runtime::fileloader::cooked::TransformTrack {
                        node_index: None,
                        interpolation: falx_runtime::rig::Interpolation::Linear,
                        target_node: mt.target_name,
                        property: falx_runtime::fileloader::cooked::TrackProperty::MorphWeight,
                        times: mt.times,
                        values: mt.weights.into_iter().map(|w| [w, 0.0, 0.0, 0.0]).collect(),
                    });
            }
            clip.validate()?;
            return Ok((clip, rest_rig));
        }
        #[cfg(target_arch = "wasm32")]
        {
            return Err(falx_runtime::foundation::Error(format!(
                "{source_path}: FBX clip import is only supported on native host builds"
            )));
        }
    }
    import_gltf::import_clip_with_rest_rig(source_path, bytes, scale, index, resolve_external)
}

#[cfg(test)]
mod tests {
    use crate::meta::{AssetMeta, CookPlatform};
    use falx_runtime::{
        fileloader::{
            ANDROID_PACKAGE_TARGET, DX12_PACKAGE_TARGET, PC_VULKAN_PACKAGE_TARGET,
            WEB_PACKAGE_TARGET,
            cooked::SceneAsset,
            mount::{PakMount, PakV3Input, PakV3Writer},
            uid::{AssetUid, PackagePath, ResourceKind},
        },
        filesystem::{MemoryFileSystem, ready},
    };

    #[test]
    fn volume_index_uses_embedded_identity_and_strips_both_extensions() {
        let ty = AssetUid::generate(23, 1);
        let profile = AssetUid::generate(23, 2);
        let mut files = std::collections::BTreeMap::from([
            (
                "assets/rain.volume-type.toml".into(),
                format!("key = {{ dynamic = '{ty}' }}\nversion = 1\nfields = []").into_bytes(),
            ),
            (
                "assets/storm.volume.toml".into(),
                format!("uid = '{profile}'\nversion = 2\ngroups = []").into_bytes(),
            ),
        ]);
        let (registry, _) = crate::registry::scan_workspace(&mut files).unwrap();
        let index = registry.to_asset_index().unwrap();
        assert_eq!(index.resolve_path("/assets/rain"), Some(ty));
        assert_eq!(index.resolve_path("/assets/storm"), Some(profile));
        assert_eq!(index.kind(ty).unwrap() as u32, 14);
        assert_eq!(index.kind(profile).unwrap() as u32, 15);
    }

    #[test]
    fn texture_type_is_persistent_and_defaults_stay_implicit() {
        use falx_runtime::fileloader::cooked::CookedPixelFormat::*;
        for (path, kind, web) in [
            ("assets/wood_base.png", "color", Bc3RgbaUnormSrgb),
            ("assets/wood_normal.png", "normal", Bc5RgUnorm),
            ("assets/wood_orm.png", "masks", Bc3RgbaUnorm),
            ("assets/wood_ao.png", "grayscale", Bc4RUnorm),
            ("assets/wood_height.png", "height", Bc4RUnorm),
            ("assets/room_gi.png", "lightmap", Rgba8Unorm),
            ("assets/ui/icon.png", "ui", Rgba8UnormSrgb),
        ] {
            let uid = AssetUid::deterministic("test", path);
            let meta = AssetMeta::new_texture(uid, path);
            let bytes = meta.to_toml_bytes().unwrap();
            let doc: toml::Table = toml::from_slice(&bytes).unwrap();
            let texture = doc["texture"].as_table().unwrap();
            assert_eq!(
                texture.get("texture_type").and_then(|v| v.as_str()),
                Some(kind)
            );
            assert_eq!(texture.len(), 1);
            let moved = AssetMeta::parse("assets/renamed.png.meta", &bytes).unwrap();
            assert_eq!(moved, meta);
            let tex = moved.texture.unwrap();
            assert_eq!(tex.effective_rule(CookPlatform::Web).0, web);
            let [pc, web, android] = [CookPlatform::Pc, CookPlatform::Web, CookPlatform::Android]
                .map(|p| tex.effective_rule_detail(p));
            assert_eq!(
                [pc.max_size, web.max_size, android.max_size],
                [2048, 1024, 1024],
                "{kind}"
            );
            assert!(pc.min_psnr_db.unwrap() > web.min_psnr_db.unwrap());
            assert!(web.min_psnr_db.unwrap() > android.min_psnr_db.unwrap());
        }
    }

    #[test]
    fn platform_override_keeps_other_platforms_inherited() {
        use falx_runtime::fileloader::cooked::CookedPixelFormat::*;
        let uid = AssetUid::deterministic("test", "tex");
        let source =
            format!("uid = \"{uid}\"\nkind = \"texture\"\n[texture]\ntexture_type = \"normal\"\n");
        let parse = |s: &str| AssetMeta::parse("image.png.meta", s.as_bytes()).unwrap();
        let base = parse(&source);
        let changed = parse(&format!(
            "{source}[texture.platforms.android]\nformat = \"astc6x6_unorm\"\n"
        ));
        assert_eq!(
            changed
                .texture
                .as_ref()
                .unwrap()
                .effective_rule(CookPlatform::Web),
            (Bc5RgUnorm, 1024)
        );
        assert_eq!(
            changed.platform_rule_hash(CookPlatform::Pc),
            base.platform_rule_hash(CookPlatform::Pc)
        );
        assert_ne!(
            changed.platform_rule_hash(CookPlatform::Android),
            base.platform_rule_hash(CookPlatform::Android)
        );
        let limited = parse(&format!(
            "{source}[texture.platforms.web]\nmax_size = 512\n"
        ));
        let web = CookPlatform::Web;
        let rule = limited.texture.as_ref().unwrap().effective_rule_detail(web);
        assert_eq!((rule.format, rule.max_size), (Bc5RgUnorm, 512));
        assert!(rule.is_override);
        assert_eq!(rule.min_psnr_db, None);
        let manual_cap = parse(&format!("{source}max_size = 1024\n"));
        assert_ne!(
            manual_cap.platform_rule_hash(web),
            base.platform_rule_hash(web)
        );
        let auto = parse(&format!(
            "{source}max_size = 256\n[texture.platforms.web]\nauto_size = true\n"
        ));
        assert_eq!(auto.platform_rule_hash(web), base.platform_rule_hash(web));
        assert_eq!(
            auto.texture
                .as_ref()
                .unwrap()
                .effective_rule(CookPlatform::Pc)
                .1,
            256
        );
        assert_ne!(
            limited.platform_rule_hash(web),
            base.platform_rule_hash(web)
        );
        for platform in [CookPlatform::Pc, CookPlatform::Android] {
            assert_eq!(
                limited.platform_rule_hash(platform),
                base.platform_rule_hash(platform)
            );
        }
    }

    #[test]
    fn slot_inference_precedes_names_and_persisted_types_take_priority() {
        use crate::{meta::TextureType, registry::scan_workspace};
        use std::collections::BTreeMap;
        let path = "assets/ambiguous_base.png";
        let mut files = BTreeMap::from([(path.to_string(), vec![0u8])]);
        let (registry, _) = scan_workspace(&mut files).unwrap();
        let uid = registry
            .records
            .values()
            .find(|r| r.source_file == path)
            .unwrap()
            .uid;
        let sidecar = format!("{path}.meta");
        files.remove(&sidecar);
        let mat = AssetUid::deterministic("test", "fixture");
        files.insert("assets/z.material.toml".into(), format!(
            "uid = \"{mat}\"\nmetallic_roughness_texture = \"{uid}\"\nocclusion_texture = \"{uid}\"\n"
        ).into_bytes());
        scan_workspace(&mut files).unwrap();
        let generated = AssetMeta::parse(&sidecar, &files[&sidecar]).unwrap();
        assert_eq!(generated.texture.unwrap().texture_type, TextureType::Masks);
        let explicit = AssetMeta::new_texture(uid, "user_normal.png")
            .to_toml_bytes()
            .unwrap();
        files.insert(sidecar.clone(), explicit.clone());
        scan_workspace(&mut files).unwrap();
        assert_eq!(files[&sidecar], explicit);
    }

    #[test]
    fn legacy_and_custom_texture_settings_round_trip() {
        use crate::meta::TextureType;
        use falx_runtime::fileloader::cooked::CookedPixelFormat::*;
        let uid = AssetUid::deterministic("test", "custom");
        let text = format!(
            r#"uid = "{uid}"
kind = "texture"
[texture]
color_space = "linear"
generate_mips = false
max_size = 0
[texture.platforms.web]
format = "rgba8_unorm"
"#
        );
        let legacy = AssetMeta::parse("a_normal.png.meta", text.as_bytes()).unwrap();
        let tex = legacy.texture.as_ref().unwrap();
        assert_eq!(tex.texture_type, TextureType::Normal);
        assert_eq!(tex.effective_rule(CookPlatform::Web), (Rgba8Unorm, 0));
        assert_eq!(tex.effective_rule(CookPlatform::Pc), (Bc5RgUnorm, 0));
        assert!(!tex.effective_mips());
        let custom = text.replace("[texture]", "[texture]\ntexture_type = \"custom\"");
        assert!(AssetMeta::parse("a.meta", custom.as_bytes()).is_err());
        let full = format!(
            "{custom}[texture.platforms.pc]\nformat = \"bc7_rgba_unorm\"\n[texture.platforms.android]\nformat = \"astc6x6_unorm\"\n"
        );
        let meta = AssetMeta::parse("a.meta", full.as_bytes()).unwrap();
        assert_eq!(
            meta.texture
                .as_ref()
                .unwrap()
                .effective_rule(CookPlatform::Android),
            (Astc6x6Unorm, 0)
        );
        assert_eq!(
            AssetMeta::parse("renamed.meta", &meta.to_toml_bytes().unwrap()).unwrap(),
            meta
        );
    }

    #[test]
    fn pak_v3_roundtrip_target_check_and_corruption_detection() {
        let uid = AssetUid::deterministic("test", "/assets/scenes/main");
        let path = PackagePath::parse("/assets/scenes/main").unwrap();
        let payload = SceneAsset::default().encode().unwrap();
        let bytes = PakV3Writer::write(
            ANDROID_PACKAGE_TARGET,
            &[(path, uid)],
            &[PakV3Input {
                uid,
                kind: ResourceKind::Scene,
                payload,
                dependencies: Vec::new(),
            }],
        )
        .unwrap();

        let fs = MemoryFileSystem::from_file("game.fpak", bytes.clone());
        let mount = ready(PakMount::open(fs, "game.fpak", ANDROID_PACKAGE_TARGET)).unwrap();
        assert_eq!(mount.entries().len(), 1);

        // Wrong target rejected.
        for wrong in [
            WEB_PACKAGE_TARGET,
            DX12_PACKAGE_TARGET,
            PC_VULKAN_PACKAGE_TARGET,
        ] {
            let fs = MemoryFileSystem::from_file("game.fpak", bytes.clone());
            assert!(ready(PakMount::open(fs, "game.fpak", wrong)).is_err());
        }

        // Truncated packages rejected before decode.
        for len in [0, 8, 20, 31, bytes.len() - 1] {
            let fs = MemoryFileSystem::from_file("game.fpak", bytes[..len].to_vec());
            assert!(ready(PakMount::open(fs, "game.fpak", ANDROID_PACKAGE_TARGET)).is_err());
        }

        // Corrupted magic rejected.
        let mut bad = bytes.clone();
        bad[0] = b'X';
        assert!(
            ready(PakMount::open(
                MemoryFileSystem::from_file("game.fpak", bad),
                "game.fpak",
                ANDROID_PACKAGE_TARGET,
            ))
            .is_err()
        );
    }
}
