use crate::cook::{DiskCooker, LazyCooker, encode_fcook_storage};
use crate::meta::CookPlatform;
use crate::project::RenderSettings;
use crate::registry::AssetRegistry;
use crate::store::WorkspaceStore;
use falx_runtime::{
    fileloader::{
        cooked::CookedAsset,
        mount::{PakV3Input, PakV3Writer},
        shader_v2::ShaderLibraryV2,
        uid::{AssetUid, PackagePath, ResourceKind},
    },
    foundation::Result,
};
use std::collections::BTreeMap;

type PakGroupBucket = (Vec<(PackagePath, AssetUid)>, Vec<PakV3Input>);
pub type EncodedCookedEntry = (AssetUid, ResourceKind, Vec<u8>, Vec<AssetUid>);

/// Validate the complete v8 release before draining any Cell. The hierarchy
/// remains a separate sidecar and the caller publishes the boot index last.
pub(crate) fn validate_column_map(map: &crate::partition::BuiltMap) -> Result<()> {
    use falx_runtime::{
        fileloader::world_format::{cell_codec::Purpose, columns::scene_registry},
        foundation::{Error, ensure},
    };
    let entry = &map.entry;
    let cells = entry.manifest.dependencies();
    ensure(entry.purpose == Purpose::Release, "expected Release map")?;
    ensure(
        map.cells.len() == cells.len() && map.reuse.len() == cells.len(),
        "export requires a full map",
    )?;
    entry.decode_hierarchy(&map.hierarchy)?;
    let registry = scene_registry()?;
    let mut dependencies = std::collections::BTreeSet::new();
    for &uid in &cells {
        let (raw, build) = map
            .cells
            .get(&uid)
            .zip(map.reuse.get(&uid))
            .ok_or_else(|| Error(format!("missing package Cell {uid}")))?;
        let cell = entry.decode_cell_v8(uid, raw, &registry)?;
        ensure(
            build.hash == entry.hashes[&uid]
                && cell
                    .dependencies
                    .iter()
                    .map(|d| d.uid)
                    .eq(build.resources.iter().copied()),
            &format!("inconsistent package index for Cell {uid}"),
        )?;
        dependencies.extend(build.resources.iter().copied());
    }
    ensure(
        dependencies == map.dependencies,
        "incomplete map dependency closure",
    )?;
    Ok(())
}
pub fn package_column_map(map: &mut crate::partition::BuiltMap) -> Result<Vec<PakV3Input>> {
    use crate::cook::compress_fcook_bytes;
    validate_column_map(map)?;
    let entry = &map.entry;
    let directory = compress_fcook_bytes(entry.encode()?)?;
    let cells = entry.manifest.dependencies();
    let mut files = Vec::with_capacity(cells.len() + 1);
    for (uid, raw) in std::mem::take(&mut map.cells) {
        files.push(PakV3Input {
            uid,
            kind: ResourceKind::Cell,
            payload: compress_fcook_bytes(raw)?,
            dependencies: map.reuse[&uid].resources.clone(),
        });
    }
    files.push(PakV3Input {
        uid: crate::partition::world_manifest_uid_for_scene(entry.manifest.world_uid),
        kind: ResourceKind::WorldManifest,
        payload: directory,
        dependencies: cells,
    });
    Ok(files)
}

/// Deterministic UID used when embedding the Web shader library inside a `.fpak` v3 bundle.
pub fn web_shader_library_uid() -> AssetUid {
    AssetUid::deterministic("falx.runtime", "/engine/shaders/library")
}

/// Cooks all reachable assets for `pak_target` using the lazy `.falx/cache/<platform>/` store
/// and partitions them into one or more `.fpak` v3 containers according to `settings.pak_groups`.
/// If `settings.pak_groups` is empty, everything is placed into a single `"game.fpak"`.
pub fn build_paks_v3(
    files: &mut BTreeMap<String, Vec<u8>>,
    registry: &AssetRegistry,
    roots: &[AssetUid],
    pak_target: u32,
    settings: &RenderSettings,
    web_shader_library: Option<&ShaderLibraryV2>,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let platform = CookPlatform::from_pak_target(pak_target)?;
    settings.post_process.validate()?;
    let mut cooker = LazyCooker::new(files, registry);
    let cooked = cooker.cook_closure(roots, platform)?;
    pack_cooked_closure(cooked, registry, pak_target, settings, web_shader_library)
}

/// Cooks all reachable assets for `pak_target` from an on-demand `WorkspaceStore` (such as
/// `DiskWorkspaceStore`) and partitions them into `.fpak` v3 containers without keeping all
/// source files in memory.
pub fn build_paks_v3_from_store(
    store: &dyn WorkspaceStore,
    registry: &AssetRegistry,
    roots: &[AssetUid],
    pak_target: u32,
    settings: &RenderSettings,
    web_shader_library: Option<&ShaderLibraryV2>,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let platform = CookPlatform::from_pak_target(pak_target)?;
    settings.post_process.validate()?;
    let mut cooker = DiskCooker::new(store, registry);
    let cooked = cooker.cook_closure(roots, platform)?;
    pack_cooked_closure(cooked, registry, pak_target, settings, web_shader_library)
}

fn pack_cooked_closure(
    mut cooked: BTreeMap<AssetUid, CookedAsset>,
    registry: &AssetRegistry,
    pak_target: u32,
    settings: &RenderSettings,
    web_shader_library: Option<&ShaderLibraryV2>,
) -> Result<BTreeMap<String, Vec<u8>>> {
    // The asset cache is independent of project settings. Overlay only the
    // copies being packaged so changing settings never requires a re-cook.
    for asset in cooked.values_mut() {
        match asset {
            CookedAsset::Scene(scene) => {
                scene.lighting_path = settings.lighting_path;
                scene.post_process = settings.post_process;
            }
            CookedAsset::Map(entry) => {
                let wm = &mut std::sync::Arc::make_mut(entry).manifest;
                wm.lighting_path = settings.lighting_path;
                wm.post_process = settings.post_process;
            }
            _ => {}
        }
    }

    if let Some(lib) = web_shader_library {
        cooked.insert(
            web_shader_library_uid(),
            CookedAsset::ShaderLibrary(lib.clone()),
        );
    }

    // Group entries into target pak filenames.
    let mut grouped: BTreeMap<String, PakGroupBucket> = BTreeMap::new();

    for (uid, asset) in &cooked {
        let pkg_path = if *uid == web_shader_library_uid() {
            PackagePath::parse("/engine/shaders/library")?
        } else {
            registry
                .get(*uid)
                .map(|r| r.package_path.clone())
                .unwrap_or(PackagePath::parse(&format!("/assets/uid_{uid}"))?)
        };
        let pak_name = select_pak_name(pkg_path.as_str(), &settings.pak_groups);
        let entry = grouped.entry(pak_name).or_default();
        entry.0.push((pkg_path, *uid));
        entry.1.push(PakV3Input {
            uid: *uid,
            kind: asset.kind(),
            payload: encode_fcook_storage(asset)?,
            dependencies: match asset {
                CookedAsset::Scene(_) => vec![crate::partition::world_manifest_uid_for_scene(*uid)],
                _ => asset.dependencies(),
            },
        });
    }

    let mut out = BTreeMap::new();
    for (pak_name, (paths, inputs)) in grouped {
        let bytes = PakV3Writer::write(pak_target, &paths, &inputs)?;
        out.insert(pak_name, bytes);
    }
    Ok(out)
}

fn select_pak_name(package_path: &str, groups: &BTreeMap<String, Vec<String>>) -> String {
    for (pak, prefixes) in groups {
        if prefixes
            .iter()
            .any(|p| package_path.starts_with(p.as_str()))
        {
            return if pak.ends_with(".fpak") {
                pak.clone()
            } else {
                format!("{pak}.fpak")
            };
        }
    }
    "game.fpak".to_owned()
}

/// Builds an in-memory cooked asset payload list directly from a `CookedAsset` map (used by editor preview).
pub fn encode_cooked_entries(
    cooked: &BTreeMap<AssetUid, CookedAsset>,
) -> Result<Vec<EncodedCookedEntry>> {
    let mut out = Vec::with_capacity(cooked.len());
    for (&uid, asset) in cooked {
        out.push((uid, asset.kind(), asset.encode()?, asset.dependencies()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ibl::generate_studio_hdr;
    use crate::import_gltf::{build_sample_glb, builtin_cube_mesh};
    use crate::meta::AssetMeta;
    use crate::project::{
        EnvironmentToml, MaterialToml, MeshRendererToml, ProjectManifest, RenderSettings,
        SceneTemplate, SceneToml,
    };
    use crate::registry::{find_referencers, scan_workspace};
    use falx_runtime::{
        fileloader::{
            ANDROID_PACKAGE_TARGET, PC_VULKAN_PACKAGE_TARGET,
            cooked::CookedPixelFormat,
            mount::{MultiMountLoader, PakMount},
        },
        filesystem::{MemoryFileSystem, ready},
    };

    fn make_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut buf, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            let pixels: Vec<u8> = std::iter::repeat_n(rgba, (w * h) as usize)
                .flatten()
                .collect();
            writer.write_image_data(&pixels).unwrap();
        }
        buf
    }

    #[test]
    fn settings_only_change_overlays_every_scene_after_lazy_cache() {
        let mut files = BTreeMap::new();
        let roots = ["first", "second"].map(|name| {
            let uid = AssetUid::deterministic("demo", name);
            let scene = SceneToml::new(uid, name.into(), vec![]);
            files.insert(
                format!("assets/{name}.scene.toml"),
                scene.to_toml_bytes().unwrap(),
            );
            uid
        });
        let (registry, _) = scan_workspace(&mut files).unwrap();
        let mut settings = RenderSettings::default();
        for (threshold, lighting_path) in [
            (1., falx_runtime::render::LightingPath::Deferred),
            (-1., falx_runtime::render::LightingPath::TiledForward),
            (2., falx_runtime::render::LightingPath::Forward),
        ] {
            settings.lighting_path = lighting_path;
            settings.post_process.bloom_threshold = threshold;
            settings.post_process.bloom = threshold != 1.;
            let target = PC_VULKAN_PACKAGE_TARGET;
            let mut paks =
                build_paks_v3(&mut files, &registry, &roots, target, &settings, None).unwrap();
            let fs = MemoryFileSystem::from_file("game.fpak", paks.remove("game.fpak").unwrap());
            let mut loader = MultiMountLoader::default();
            loader.mount(
                0,
                Box::new(ready(PakMount::open(fs, "game.fpak", target)).unwrap()),
            );
            for uid in roots {
                let loaded = ready(loader.load_with_deps(uid)).unwrap();
                let asset = |wanted| {
                    loaded
                        .iter()
                        .find(|(id, _)| *id == wanted)
                        .unwrap()
                        .1
                        .as_ref()
                };
                let CookedAsset::Map(entry) =
                    asset(crate::partition::world_manifest_uid_for_scene(uid))
                else {
                    panic!("release map expected")
                };
                assert_eq!(entry.manifest.lighting_path, settings.lighting_path);
                assert_eq!(entry.manifest.post_process, settings.post_process);
                let CookedAsset::Scene(scene) = asset(uid) else {
                    panic!("scene expected")
                };
                assert_eq!(scene.lighting_path, settings.lighting_path);
                assert_eq!(scene.post_process, settings.post_process);
            }
        }
        let mut cooker = LazyCooker::new(&mut files, &registry);
        let cached = cooker.cook_uid(roots[0], CookPlatform::Pc).unwrap();
        assert_eq!(cooker.stats.cache_hits, 1);
        let CookedAsset::Scene(scene) = cached else {
            panic!("scene expected")
        };
        assert_eq!(
            scene.lighting_path,
            falx_runtime::render::LightingPath::Deferred
        );
        assert_eq!(scene.post_process, Default::default());
    }

    #[test]
    fn directory_scan_meta_rules_lazy_cook_uid_move_and_multi_pak() {
        let mut files = BTreeMap::new();
        // Ignored non-code file at root gameplay/
        files.insert("gameplay/README.txt".into(), b"// future behavior".to_vec());
        // External sources in free assets/ folders
        files.insert(
            "assets/arts/albedo.png".into(),
            make_png(8, 8, [180, 120, 60, 255]),
        );
        files.insert(
            "assets/arts/surface_normal.png".into(),
            make_png(8, 8, [128, 128, 255, 255]),
        );
        files.insert("assets/env/studio.hdr".into(), generate_studio_hdr(32, 16));
        let cube = builtin_cube_mesh();
        let glb = build_sample_glb(
            &[("body", &cube, Some(0))],
            &[("copper", [0.9, 0.5, 0.3, 1.0], 0.9, 0.2)],
            Some(0),
        );
        files.insert("assets/props/hero.glb".into(), glb);

        // First scan auto-generates .meta ONLY for external sources, ignores non-code gameplay files.
        let (reg1, created) = scan_workspace(&mut files).unwrap();
        assert_eq!(created.len(), 4);
        assert!(files.contains_key("assets/arts/albedo.png.meta"));
        assert!(files.contains_key("assets/props/hero.glb.meta"));
        assert!(reg1.resolve_path("/assets/props/hero.body").is_some());
        assert!(reg1.resolve_path("/assets/props/hero.turntable").is_some());

        let albedo_uid = reg1.resolve_path("/assets/arts/albedo").unwrap();
        let normal_uid = reg1.resolve_path("/assets/arts/surface_normal").unwrap();
        let hero_body_uid = reg1.resolve_path("/assets/props/hero.body").unwrap();
        let store = crate::store::MemoryWorkspaceStore::from_files(files.clone());
        let models =
            crate::mesh_source::import_definitions(&store, &reg1, "assets/props/hero.glb").unwrap();
        let path = crate::mesh_source::model_path(hero_body_uid);
        let model = crate::mesh_source::parse_model(&path, &models[&path]).unwrap();
        files.extend(models);
        let ibl_uid = reg1.resolve_path("/assets/env/studio").unwrap();

        // Add native TOML assets (no .meta generated) referencing external assets by UID ONLY.
        let mat_uid = AssetUid::deterministic("test", "/assets/looks/copper");
        let mat_toml = MaterialToml {
            pbr: None,
            uid: mat_uid,
            shader: falx_runtime::fileloader::uid::builtin_uids::lit_shader(),
            base_color: [1.0, 1.0, 1.0, 1.0],
            emissive_factor: [0.0; 3],
            metallic: 0.2,
            roughness: 0.4,
            normal_scale: 1.0,
            occlusion_strength: 1.0,
            alpha_mode: falx_runtime::fileloader::cooked::AlphaMode::Opaque,
            alpha_cutoff: 0.5,
            double_sided: false,
            uv_transform: [1., 1., 0., 0.],
            sheen: 0.,
            translucency: 0.,
            clearcoat: 0.,
            coat_roughness: 0.22,
            emissive_animation: None,
            detail: None,
            transmission: None,
            base_color_texture: Some(albedo_uid),
            normal_texture: Some(normal_uid),
            metallic_roughness_texture: None,
            occlusion_texture: None,
            emissive_texture: None,
        };
        files.insert(
            "assets/looks/copper.material.toml".into(),
            mat_toml.to_toml_bytes().unwrap(),
        );

        let scene_uid = AssetUid::deterministic("test", "/assets/levels/main");
        let scene_toml = SceneToml::new(
            scene_uid,
            "Main".into(),
            vec![
                SceneTemplate {
                    id: 1,
                    parent: None,
                    name: "Env".into(),
                    position: [0.0; 3],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    visible: true,
                    mesh_renderer: None,
                    light: None,
                    camera: None,
                    environment: Some(EnvironmentToml {
                        ibl: Some(ibl_uid),
                        skybox_intensity: 1.0,
                        ibl_intensity: 1.0,
                        ambient_color: [0.1, 0.1, 0.1],
                        ambient_intensity: 0.2,
                        probe: None,
                    }),
                    animator: None,
                },
                SceneTemplate {
                    id: 2,
                    parent: None,
                    name: "Hero".into(),
                    position: [0.0, 0.5, 0.0],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    visible: true,
                    mesh_renderer: Some(MeshRendererToml {
                        material_overrides: vec![
                            falx_runtime::fileloader::cooked::MaterialOverride {
                                slot: model.slots[0].id.clone(),
                                lod: None,
                                material: mat_uid,
                            },
                        ],
                        mesh: hero_body_uid,
                        cast_shadow: true,
                        receive_shadow: true,
                        render_layer_mask: 1,
                    }),
                    light: None,
                    camera: None,
                    environment: None,
                    animator: None,
                },
            ],
        );
        files.insert(
            "assets/levels/main.scene.toml".into(),
            scene_toml.to_toml_bytes().unwrap(),
        );
        files.insert(
            "project.toml".into(),
            ProjectManifest {
                name: "Test".into(),
                engine_version: "0.2".into(),
                entry_scene: scene_uid,
                editor_startup_scene: None,
                default_environment: Some(ibl_uid),
                default_font: None,
            }
            .to_toml_bytes()
            .unwrap(),
        );

        // Move albedo.png + albedo.png.meta to a new folder WITHOUT editing copper.material.toml!
        let img_bytes = files.remove("assets/arts/albedo.png").unwrap();
        let meta_bytes = files.remove("assets/arts/albedo.png.meta").unwrap();
        files.insert("assets/moved/brick_albedo.png".into(), img_bytes);
        files.insert("assets/moved/brick_albedo.png.meta".into(), meta_bytes);

        let (reg2, created2) = scan_workspace(&mut files).unwrap();
        assert!(
            created2.is_empty(),
            "native TOML and moved asset must not create extra metas"
        );
        assert!(!files.contains_key("assets/looks/copper.material.toml.meta"));
        assert_eq!(
            reg2.resolve_path("/assets/moved/brick_albedo"),
            Some(albedo_uid)
        );
        assert_eq!(
            find_referencers(&files, albedo_uid),
            vec!["assets/looks/copper.material.toml".to_owned()]
        );

        // Verify per-platform Lazy Cook: PC uses BC7/BC5, Android uses ASTC4x4, second cook hits cache.
        {
            let mut cooker = LazyCooker::new(&mut files, &reg2);
            let pc_tex = cooker.cook_uid(normal_uid, CookPlatform::Pc).unwrap();
            assert_eq!(cooker.stats.cache_misses, 1);
            match pc_tex {
                CookedAsset::Texture(t) => assert_eq!(t.format, CookedPixelFormat::Bc5RgUnorm),
                _ => panic!("expected texture"),
            }
            let _ = cooker.cook_uid(normal_uid, CookPlatform::Pc).unwrap();
            assert_eq!(cooker.stats.cache_hits, 1);

            let android_tex = cooker.cook_uid(normal_uid, CookPlatform::Android).unwrap();
            match android_tex {
                CookedAsset::Texture(t) => assert_eq!(t.format, CookedPixelFormat::Astc4x4Unorm),
                _ => panic!("expected texture"),
            }
        }

        // Modify Android rule ONLY -> PC cache still hits, Android re-cooks.
        {
            let mut meta = AssetMeta::parse(
                "assets/arts/surface_normal.png.meta",
                &files["assets/arts/surface_normal.png.meta"],
            )
            .unwrap();
            meta.texture
                .as_mut()
                .unwrap()
                .platforms
                .entry("android".into())
                .or_default()
                .format = Some(CookedPixelFormat::Astc6x6Unorm);
            files.insert(
                "assets/arts/surface_normal.png.meta".into(),
                meta.to_toml_bytes().unwrap(),
            );
        }
        {
            let mut cooker = LazyCooker::new(&mut files, &reg2);
            let _ = cooker.cook_uid(normal_uid, CookPlatform::Pc).unwrap();
            assert_eq!(cooker.stats.cache_hits, 1);
            assert_eq!(cooker.stats.cache_misses, 0);
            let android_tex = cooker.cook_uid(normal_uid, CookPlatform::Android).unwrap();
            assert_eq!(cooker.stats.cache_misses, 1);
            match android_tex {
                CookedAsset::Texture(t) => assert_eq!(t.format, CookedPixelFormat::Astc6x6Unorm),
                _ => panic!("expected texture"),
            }
        }

        // Split into 2 .fpak files (shared.fpak + game.fpak) and verify MultiMountLoader loads via PackagePath.
        let mut settings = RenderSettings::default();
        settings.pak_groups.insert(
            "shared".into(),
            vec!["/assets/moved/".into(), "/assets/arts/".into()],
        );
        let paks = build_paks_v3(
            &mut files,
            &reg2,
            &[scene_uid],
            PC_VULKAN_PACKAGE_TARGET,
            &settings,
            None,
        )
        .unwrap();
        assert!(paks.contains_key("shared.fpak"));
        assert!(paks.contains_key("game.fpak"));

        let mut loader = MultiMountLoader::default();
        for (idx, (name, bytes)) in paks.into_iter().enumerate() {
            let mount = ready(PakMount::open(
                MemoryFileSystem::from_file(&name, bytes),
                &name,
                PC_VULKAN_PACKAGE_TARGET,
            ))
            .unwrap();
            loader.mount(idx as i32, Box::new(mount));
        }
        let (loaded_uid, deps) = ready(loader.load_by_path("/assets/levels/main")).unwrap();
        assert_eq!(loaded_uid, scene_uid);
        assert!(deps.len() >= 5);

        // Also build Android target pak and verify target tag.
        let android_paks = build_paks_v3(
            &mut files,
            &reg2,
            &[scene_uid],
            ANDROID_PACKAGE_TARGET,
            &RenderSettings::default(),
            None,
        )
        .unwrap();
        assert!(android_paks.contains_key("game.fpak"));
    }
}
