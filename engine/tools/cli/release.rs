//! Build on the development machine. The deployment server never runs this code.
use crate::{Result, android_build, export::Target, native_project, project_assets, web_build};
use falx_build::{
    cook::{COOKER_VERSION, DiskCooker, collect_project_export_roots},
    project::{ProjectManifest, RenderSettings},
    registry::AssetRegistry,
    store::WorkspaceStore,
};
use falx_runtime::fileloader::{
    cooked::{BootManifest, CookedAsset},
    release::{self, Manifest, Ticket},
    ui_asset::CloudManifest,
    uid::{AssetUid, ResourceKind},
};
use ring::signature::KeyPair;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub fn directory(source: &Path) -> PathBuf {
    if source.is_dir() {
        source.join(".falx/deploy")
    } else {
        source.with_extension("deploy")
    }
}
pub fn ticket(project: String, target: Target) -> Result<Ticket> {
    Ok(Ticket {
        protocol: release::PROTOCOL,
        project,
        target: target.name().into(),
        cooker: COOKER_VERSION,
        key: native_project::builder_key()?
            .public_key()
            .as_ref()
            .to_vec(),
    })
}

fn gameplay(
    root: &Path,
    stage: &Path,
    target: Target,
    source: Option<&Path>,
    profiler: bool,
) -> Result<Vec<u8>> {
    let Some(source) = source else {
        return Ok(falx_runtime::gameplay::EMPTY_MODULE.to_vec());
    };
    match target {
        Target::Web => crate::gameplay::web_release(root, stage, source, profiler),
        Target::Android => android_build::gameplay(root, source, profiler),
        Target::Dx12 | Target::Vulkan => {
            let gpu = if target == Target::Vulkan {
                "pc-vulkan"
            } else {
                "wgpu-backend"
            };
            let mut features = vec!["module", gpu];
            if profiler {
                features.push("profiler");
            }
            let bin = web_build::cargo_with_features(
                root,
                "falx-gameplay",
                "x86_64-pc-windows-msvc",
                None,
                &features,
                None,
                Some(source),
            )?;
            Ok(fs::read(bin.join("falx_gameplay.dll"))?)
        }
    }
}

pub fn build(
    root: &Path,
    stage: &Path,
    source: &Path,
    target: Target,
    store: &dyn WorkspaceStore,
    project: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
    player_profiler: Option<bool>,
) -> Result<PathBuf> {
    let dir = directory(source);
    let ticket = ticket(native_project::project_id(source), target)?;
    let mut library = project_assets::project_shader_library_v2_from_store(
        root,
        store,
        registry,
        target,
        Some(settings.lighting_path),
    )?;
    if target == Target::Android {
        android_build::optimize_shaders(stage, &mut library)?;
    }
    let shaders = release::publish_object(&dir, &library.encode()?)?;
    // Changes published after export must use the same runtime features as that player.
    let profile = web_build::cargo_target_dir(root)
        .join("gameplay/cloud")
        .join(&ticket.project)
        .join(target.name());
    let profiler = match player_profiler {
        Some(enabled) => enabled,
        None => match fs::read(&profile) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            Err(err) => return Err(err.into()),
        },
    };
    let code = crate::gameplay::source(root, store, registry)?;
    let gameplay = release::publish_object(
        &dir,
        &gameplay(root, stage, target, code.as_deref(), profiler)?,
    )?;
    let (boot, assets) = publish_assets(&dir, target, store, project, settings, registry, &ticket)?;
    let manifest = Manifest {
        protocol: release::PROTOCOL,
        abi: release::GAMEPLAY_ABI,
        boot,
        shaders,
        gameplay,
        assets,
    };
    let signed = manifest.sign(&native_project::builder_key()?)?;
    ticket.verify(&signed)?;
    if player_profiler.is_some() {
        fs::create_dir_all(profile.parent().unwrap())?;
        release::atomic_write(&profile, &serde_json::to_vec(&profiler)?)?;
    }
    release::atomic_write(&dir.join(format!("{}.manifest", target.name())), &signed)?;
    Ok(dir)
}

/// Assemble the cloud boot directory and its immutable asset closure before
/// the release manifest is signed and published.
fn publish_assets(
    dir: &Path,
    target: Target,
    store: &dyn WorkspaceStore,
    project: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
    ticket: &Ticket,
) -> Result<(BootManifest, BTreeMap<AssetUid, release::Object>)> {
    settings.post_process.validate()?;
    let window = project_assets::load_window_config(store)?;
    let mut boot = project_assets::build_boot_manifest_with_window(
        target,
        project,
        settings,
        window.as_ref(),
        registry,
        &Default::default(),
    )?;
    boot.cloud = Some(CloudManifest {
        project: ticket.project.clone(),
        cooker: ticket.cooker,
        namespace: String::new(),
        post_process: settings.post_process,
    });
    let mut assets = BTreeMap::new();
    // Share the editor's exact cooked bytes. Large projects need not retain every decoded
    // mesh and texture until the last map has been visited.
    let mut cooker = DiskCooker::new(store, registry);
    let mut roots = collect_project_export_roots(project, registry);
    while let Some(uid) = roots.pop() {
        if assets.contains_key(&uid)
            || registry
                .get(uid)
                .is_some_and(|r| r.kind == ResourceKind::ShaderLibrary)
        {
            continue;
        }
        let (kind, bytes, hash) = cooker.cook_uid_bytes(uid, target.cook_platform())?;
        if release::digest(&bytes) != hash {
            return Err(format!("damaged build cache for {uid}").into());
        }
        let mut asset = CookedAsset::decode(kind, &bytes)?;
        // Keep the raw cooker cache reusable. Resolve instance defaults in the
        // published copy before collecting UI, behavior and font dependencies.
        let resolve = matches!(kind, ResourceKind::Scene | ResourceKind::UiLayout);
        if resolve {
            falx_build::cook::resolve_bindings(&mut asset, registry, &|path| {
                store.read_file(path)
            })?;
        }
        if let CookedAsset::Scene(scene) = &mut asset {
            let mut map = release_map(
                uid,
                scene,
                registry,
                &mut cooker,
                target.cook_platform(),
                settings,
            )?;
            let entry = falx_build::partition::world_manifest_uid_for_scene(uid);
            let typed = falx_build::pak::package_column_map(&mut map)?;
            roots.extend(map.dependencies);
            let hierarchy = falx_build::cook::compress_fcook_bytes(map.hierarchy)?;
            for (id, storage) in std::iter::once((map.entry.hierarchy_uid, hierarchy))
                .chain(typed.into_iter().map(|item| (item.uid, item.payload)))
            {
                if registry.get(id).is_some()
                    || assets
                        .insert(id, release::publish_object(dir, &storage)?)
                        .is_some()
                {
                    return Err(format!("map product UID collision {id}").into());
                }
            }
            boot.world_manifests.insert(uid, entry);
            // Match the package writer: compute the revision from the raw
            // scene, then overlay settings on both published representations.
            settings.apply_to_scene(scene);
        } else {
            roots.extend(asset.dependencies());
        }
        let bytes = if resolve {
            falx_build::cook::encode_fcook_storage(&asset)?
        } else {
            bytes
        };
        assets.insert(uid, release::publish_object(dir, &bytes)?);
    }
    boot.ui_layouts.retain(|_, uid| assets.contains_key(uid));
    Ok((boot, assets))
}

/// Resolve the exact, behavior-expanded scene used in the export closure. The
/// boot index remains unpublished until all deferred geometry/materials exist.
fn release_map(
    uid: falx_runtime::fileloader::uid::AssetUid,
    scene: &falx_runtime::fileloader::cooked::SceneAsset,
    registry: &AssetRegistry,
    cooker: &mut DiskCooker<'_>,
    platform: falx_build::meta::CookPlatform,
    settings: &RenderSettings,
) -> Result<falx_build::partition::BuiltMap> {
    let mut map = falx_build::cook::map::release_map(uid, scene, registry, platform, |id| {
        cooker.cook_uid(id, platform)
    })?;
    settings.apply_to_map(&mut map.entry.manifest);
    Ok(map)
}

#[cfg(test)]
mod sun_cascade_tests {
    use super::*;
    use falx_build::{pak::build_paks_v3_from_store, project::SceneToml};
    use falx_editor::project::encode_stored_zip;
    use falx_runtime::render::SunCascades;
    use ring::signature::Ed25519KeyPair;

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sun_cascades_directory_zip_and_cached_publications() {
        let base = crate::workspace_root().join("build/verification");
        fs::create_dir_all(&base).unwrap();
        let dir = base.join(format!("render-csm-publish-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let scratch = Scratch(dir);
        let disk = scratch.0.join("project");
        let zip = scratch.0.join("project.zip");
        let deploy = scratch.0.join("cloud");
        fs::create_dir_all(disk.join("assets")).unwrap();
        fs::create_dir(disk.join("settings")).unwrap();
        let uid = AssetUid::deterministic("test", "cascades");
        let manifest = format!("name='Sun'\nentry_scene='{uid}'");
        let scene = SceneToml::new(uid, "Sun".into(), vec![])
            .to_toml_bytes()
            .unwrap();
        let sources = [
            ("project.toml", manifest.as_bytes()),
            ("assets/sun.scene.toml", scene.as_slice()),
        ];
        for (path, bytes) in sources {
            fs::write(disk.join(path), bytes).unwrap();
        }
        let write = |settings: Option<&[u8]>| {
            let mut files = sources.to_vec();
            if let Some(bytes) = settings {
                files.push(("settings/render.toml", bytes));
                fs::write(disk.join("settings/render.toml"), bytes).unwrap();
            }
            fs::write(&zip, encode_stored_zip(&files)).unwrap();
        };
        let key = Ed25519KeyPair::from_seed_unchecked(&[41; 32]).unwrap();
        let mut baselines = BTreeMap::new();
        for (source, count, distance, overlap) in [
            (None, 1, 100., 0.1),
            (
                Some("[sun_cascades]\ncount=4\ndistance=235.25\noverlap=0.5"),
                4,
                235.25,
                0.5,
            ),
            (Some("[sun_cascades]\ncount=2"), 2, 100., 0.1),
            (Some("[sun_cascades]\ndistance=45\noverlap=0"), 1, 45., 0.),
            (Some("max_lights = 32"), 1, 100., 0.1),
        ] {
            write(source.map(str::as_bytes));
            let project = project_assets::load_project_store(&disk).unwrap();
            let archived = project_assets::load_project_store(&zip).unwrap();
            let settings = &project.settings;
            let expected = SunCascades {
                count,
                distance,
                overlap,
            };
            assert_eq!(settings.sun_cascades, expected);
            assert_eq!(archived.settings, *settings);
            for target in [Target::Web, Target::Dx12, Target::Vulkan, Target::Android] {
                let store = project.store.as_ref();
                let registry = &project.registry;
                let paks = build_paks_v3_from_store(
                    store,
                    registry,
                    &[uid],
                    target.package_id(),
                    settings,
                    None,
                )
                .unwrap();
                let bytes = project_assets::boot_manifest_json(
                    target,
                    &project.manifest,
                    settings,
                    registry,
                    &paks,
                )
                .unwrap();
                let local = BootManifest::parse_json(&bytes).unwrap();
                assert_eq!(local.version, 2);
                assert_eq!(local.platform, target.name());
                assert_eq!(local.sun_cascades, expected);
                assert!(local.world_manifests.contains_key(&uid));
                assert_eq!(local.paks, ["game.fpak"]);

                let ticket = Ticket {
                    protocol: release::PROTOCOL,
                    project: "Sun".into(),
                    target: target.name().into(),
                    cooker: COOKER_VERSION,
                    key: key.public_key().as_ref().to_vec(),
                };
                let (boot, assets) = publish_assets(
                    &deploy,
                    target,
                    store,
                    &project.manifest,
                    settings,
                    registry,
                    &ticket,
                )
                .unwrap();
                assert_eq!(boot.sun_cascades, expected);
                assert_eq!(boot.world_manifests, local.world_manifests);
                // CSM travels only in boot. Compare real packages and cloud objects
                // after changing just render.toml in the same warm disk workspace.
                let products = (release::digest(&paks["game.fpak"]), &assets);
                if let Some((hash, objects)) = baselines.get(target.name()) {
                    assert_eq!(&products.0, hash);
                    assert_eq!(products.1, objects);
                    let mut cooker = DiskCooker::new(store, registry);
                    cooker.cook_uid(uid, target.cook_platform()).unwrap();
                    assert_eq!(cooker.stats.cache_hits, 1);
                } else {
                    baselines.insert(target.name(), (products.0, assets.clone()));
                }
                // Only the boot and asset closure are under test. Use fixture
                // descriptors for the two platform binaries, without building them.
                let release = Manifest {
                    protocol: release::PROTOCOL,
                    abi: release::GAMEPLAY_ABI,
                    boot,
                    shaders: assets[&uid].clone(),
                    gameplay: assets[&uid].clone(),
                    assets,
                };
                let signed = release.sign(&key).unwrap();
                let verified = ticket.verify(&signed).unwrap();
                assert_eq!(verified.boot.sun_cascades, expected);
                let mut invalid = serde_json::to_value(&release).unwrap();
                invalid["boot"]["sun_cascades"] = serde_json::json!({"distance": 1e-60});
                assert!(serde_json::from_value::<Manifest>(invalid).is_err());
            }
        }
        write(Some(b"[sun_cascades]\ncount=3"));
        for path in [&disk, &zip] {
            assert!(project_assets::load_project_store(path).is_err());
        }
    }
}

#[cfg(test)]
mod volume_tests {
    use super::*;
    use falx_build::{
        pak::build_paks_v3_from_store,
        project::{SceneTemplate, SceneToml},
        registry::scan_store,
        store::MemoryWorkspaceStore,
        volume::{VolumeSource, to_toml_bytes},
    };
    use falx_runtime::{
        fileloader::{
            cooked::CookedAsset,
            mount::{CookedMount, PakMount},
            uid::builtin_uids,
            world_format::WorldPartitionSettings,
        },
        filesystem::{MemoryFileSystem, ready},
        scene::{Volume, VolumeProfileBinding, VolumeShape, VolumeShapeKind},
        volume::{
            Definition, FieldDefinition, FieldSource, Profile, ProfileField, ProfileGroup, TypeKey,
            Value,
        },
    };

    fn uid(n: u64) -> AssetUid {
        AssetUid::generate(71, n)
    }

    fn project(volumes: bool) -> (MemoryWorkspaceStore, ProjectManifest) {
        let mut files = BTreeMap::new();
        let manifest =
            ProjectManifest::parse(format!("name='Weather'\nentry_scene='{}'", uid(1)).as_bytes())
                .unwrap();
        let mut scene = SceneToml::new(uid(1), "Day".into(), vec![]);
        if volumes {
            scene.world_partition = Some(WorldPartitionSettings {
                enabled: true,
                ..Default::default()
            });
            scene.next_id = 3;
            let def = Definition::new(
                TypeKey::Dynamic(uid(2)),
                1,
                vec![FieldDefinition::new(
                    "mesh",
                    Value::Resource(builtin_uids::plane_mesh()),
                )],
            );
            files.insert(
                "assets/sky.volume-type.toml".into(),
                to_toml_bytes(&VolumeSource::Definition(def.clone())).unwrap(),
            );
            for (n, mesh) in [
                (3, None),
                (4, Some(builtin_uids::cube_mesh())),
                (5, Some(builtin_uids::sphere_mesh())),
            ] {
                let profile = Profile {
                    uid: uid(n),
                    version: 1,
                    groups: vec![ProfileGroup {
                        id: "Sky".into(),
                        type_key: def.key.clone(),
                        version: 1,
                        fields: mesh
                            .into_iter()
                            .map(|mesh| ProfileField {
                                key: "mesh".into(),
                                enabled: true,
                                source: FieldSource::Constant(Value::Resource(mesh)),
                            })
                            .collect(),
                    }],
                };
                files.insert(
                    format!("assets/sky{n}.volume.toml"),
                    to_toml_bytes(&VolumeSource::Profile(profile)).unwrap(),
                );
            }
            for id in [1, 2] {
                let mut row = SceneTemplate {
                    id,
                    parent: None,
                    name: format!("region{id}"),
                    position: [0.; 3],
                    rotation: [0.; 3],
                    scale: [1.; 3],
                    visible: true,
                    mesh_renderer: None,
                    light: None,
                    camera: None,
                    environment: None,
                    animator: None,
                }
                .create(id);
                row.put(Volume::default());
                row.put(VolumeShape {
                    kind: if id == 1 {
                        VolumeShapeKind::Global
                    } else {
                        VolumeShapeKind::Sphere
                    },
                    ..Default::default()
                });
                row.put(if id == 1 {
                    VolumeProfileBinding {
                        default_profile: Some(uid(3)),
                        weather: BTreeMap::from([("rain".into(), uid(4))]),
                    }
                } else {
                    VolumeProfileBinding {
                        default_profile: Some(uid(5)),
                        ..Default::default()
                    }
                });
                scene.entities.push(row);
            }
        }
        files.insert(
            "assets/day.scene.toml".into(),
            scene.to_toml_bytes().unwrap(),
        );
        files.insert(
            "settings/render.toml".into(),
            b"[post_process]\ntaa=true\nhistory_weight=0.75\n".to_vec(),
        );
        (MemoryWorkspaceStore::from_files(files), manifest)
    }

    #[test]
    fn volume_analyzer_separates_root_defaults_from_weather_and_local_dependencies() {
        let (store, project) = project(true);
        let (registry, _) = scan_store(&store).unwrap();
        let settings =
            RenderSettings::parse(&store.read_file("settings/render.toml").unwrap()).unwrap();
        let report = crate::analyze::analyze_project_store(
            &store,
            &project,
            &settings,
            &registry,
            Target::Web,
            u64::MAX,
        )
        .unwrap();
        for uid in [uid(2), uid(3), builtin_uids::plane_mesh()] {
            assert!(
                report.startup_required.iter().any(|a| a.uid == uid),
                "{uid}"
            );
        }
        for uid in [
            uid(4),
            uid(5),
            builtin_uids::cube_mesh(),
            builtin_uids::sphere_mesh(),
        ] {
            assert!(
                !report.startup_required.iter().any(|a| a.uid == uid),
                "{uid}"
            );
            assert!(
                report.hidden_deferred_assets.iter().any(|a| a.uid == uid),
                "{uid}"
            );
        }
    }

    #[test]
    fn volume_package_and_cloud_publish_identical_baselines_and_profile_closures() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap()
            .join("build/verification/volume-system/T07");
        fs::create_dir_all(&base).unwrap();
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let path = base.join(format!("release-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let scratch = Scratch(path);
        let dir = &scratch.0;
        for volumes in [false, true] {
            let (store, project) = project(volumes);
            let (registry, _) = scan_store(&store).unwrap();
            let settings =
                RenderSettings::parse(&store.read_file("settings/render.toml").unwrap()).unwrap();
            for target in [Target::Web, Target::Dx12, Target::Android] {
                let mut paks = build_paks_v3_from_store(
                    &store,
                    &registry,
                    &[uid(1)],
                    target.package_id(),
                    &settings,
                    None,
                )
                .unwrap();
                let local = project_assets::build_boot_manifest(
                    target, &project, &settings, &registry, &paks,
                )
                .unwrap();
                let pak = ready(PakMount::open(
                    MemoryFileSystem::from_file("game.fpak", paks.remove("game.fpak").unwrap()),
                    "game.fpak",
                    target.package_id(),
                ))
                .unwrap();
                let ticket = Ticket {
                    protocol: release::PROTOCOL,
                    project: "Weather".into(),
                    target: target.name().into(),
                    cooker: COOKER_VERSION,
                    key: vec![],
                };
                let (cloud, objects) =
                    publish_assets(dir, target, &store, &project, &settings, &registry, &ticket)
                        .unwrap();
                let cloud: BootManifest =
                    serde_json::from_slice(&serde_json::to_vec(&cloud).unwrap()).unwrap();
                assert_eq!(cloud.world_manifests, local.world_manifests);
                assert_eq!(cloud.cloud.unwrap().post_process, settings.post_process);
                let entry = local.world_manifests[&uid(1)];
                let report = crate::analyze::analyze_project_store(
                    &store,
                    &project,
                    &settings,
                    &registry,
                    target,
                    u64::MAX,
                )
                .unwrap();
                for id in [uid(1), entry] {
                    assert_eq!(
                        report
                            .startup_required
                            .iter()
                            .find(|a| a.uid == id)
                            .unwrap()
                            .content_hash,
                        objects[&id].hash
                    );
                }
                let mut ids = vec![uid(1), entry];
                if volumes {
                    ids.extend([
                        uid(2),
                        uid(3),
                        uid(4),
                        uid(5),
                        builtin_uids::plane_mesh(),
                        builtin_uids::cube_mesh(),
                        builtin_uids::sphere_mesh(),
                    ]);
                }
                for id in ids {
                    let bytes = fs::read(dir.join("objects").join(&objects[&id].hash)).unwrap();
                    let local = ready(pak.read_entry_bytes(id)).unwrap();
                    let cloud = CookedAsset::decode_auto(&bytes).unwrap();
                    if let CookedAsset::Scene(scene) = &cloud {
                        assert_eq!(scene.post_process.history_weight, 0.75);
                    }
                    if let CookedAsset::Map(map) = &cloud {
                        assert_eq!(map.manifest.post_process, settings.post_process);
                    }
                    assert_eq!(
                        cloud.encode().unwrap(),
                        CookedAsset::decode_auto(&local).unwrap().encode().unwrap(),
                        "{id}"
                    );
                }
                let raw = DiskCooker::new(&store, &registry)
                    .cook_uid(uid(1), target.cook_platform())
                    .unwrap();
                let CookedAsset::Scene(scene) = raw else {
                    panic!()
                };
                assert_eq!(scene.post_process, Default::default());
            }
        }
    }
}

#[cfg(test)]
#[test]
fn release_map_includes_delayed_geometry_without_description_objects() {
    use falx_build::{meta::CookPlatform, project::Source, store::MemoryWorkspaceStore};
    use falx_runtime::{
        fileloader::{
            ecs_asset::{Document, Record},
            uid::{AssetUid, builtin_uids},
            world_format::cell_codec::{MapEntry, Purpose},
        },
        scene::components::{DisplayName, Hierarchy, LodSpec, MeshRendererSpec, Pose},
    };
    let mut registry = AssetRegistry::default();
    registry.register_builtins().unwrap();
    let store = MemoryWorkspaceStore::default();
    let uid = AssetUid::generate(100, 1);
    let mut doc = Document::new("scene", uid, "release".into());
    doc.next_id = 2;
    let mut r = Record::new(1);
    r.put(DisplayName {
        value: "Tower".into(),
    });
    r.put(Hierarchy {
        parent: None,
        order: 0,
    });
    r.put(Pose {
        translation: [0.; 3],
        rotation: [0.; 3],
        scale: [1.; 3],
    });
    let near = builtin_uids::cube_mesh();
    let far = builtin_uids::plane_mesh();
    let logical = AssetUid::generate(100, 2);
    let mut model = falx_build::mesh_source::geometry_model(
        near,
        &falx_build::import_gltf::builtin_cube_mesh().geometry_info(),
    )
    .unwrap();
    model.uid = logical;
    model.levels.push(model.levels[0].clone());
    model.levels[1].geometry = far;
    model.lod.thresholds = vec![30., 300.];
    registry.models.insert(logical, model);
    let mut cooker = DiskCooker::new(&store, &registry);
    r.put(serde_json::from_value::<MeshRendererSpec>(serde_json::json!({"mesh":logical})).unwrap());
    r.put(
        serde_json::from_value::<LodSpec>(
            serde_json::json!({"levels":[{"threshold":30.},{"threshold":300.}],"lod_range":300.}),
        )
        .unwrap(),
    );
    doc.entities.push(r);
    let scene = Source::<false>(doc).to_cooked().unwrap();
    for platform in [CookPlatform::Web, CookPlatform::Android, CookPlatform::Pc] {
        let mut map = release_map(
            uid,
            &scene,
            &registry,
            &mut cooker,
            platform,
            &RenderSettings::default(),
        )
        .unwrap();
        let entry = MapEntry::decode(&map.entry.encode().unwrap()).unwrap();
        assert_eq!(entry.platform, platform.as_str());
        assert_eq!(entry.purpose, Purpose::Release);
        assert!(map.dependencies.contains(&near) && map.dependencies.contains(&far));
        assert_eq!(map.cells.len(), 1);
        let cell = entry.manifest.persistent_cell;
        assert_eq!(map.cells[&cell][8..12], 8u32.to_le_bytes());

        use falx_runtime::{
            fileloader::mount::{CookedMount, PakMount, PakV3Input, PakV3Writer},
            filesystem::{MemoryFileSystem, ready},
        };
        let mut files = falx_build::pak::package_column_map(&mut map).unwrap();
        for dep in &map.dependencies {
            let (kind, payload, _) = cooker.cook_uid_bytes(*dep, platform).unwrap();
            files.push(PakV3Input {
                uid: *dep,
                kind,
                payload,
                dependencies: vec![],
            });
        }
        let target = match platform {
            CookPlatform::Pc => 2,
            CookPlatform::Web => 1,
            CookPlatform::Android => falx_runtime::fileloader::ANDROID_PACKAGE_TARGET,
        };
        let bytes = PakV3Writer::write(target, &[], &files).unwrap();
        let pak = ready(PakMount::open(
            MemoryFileSystem::from_file("test.fpak", bytes),
            "test.fpak",
            target,
        ))
        .unwrap();
        let directory =
            ready(pak.read_entry_bytes(falx_build::partition::world_manifest_uid_for_scene(uid)))
                .unwrap();
        use falx_runtime::{
            application::Application,
            fileloader::{cooked::CookedAsset, uid::ResourceKind},
            foundation::WorldId,
            scene::{MeshDescriptors, MeshRenderer},
        };
        assert_eq!(
            MapEntry::decode(&directory).unwrap().revision,
            entry.revision
        );
        let mut app = Application::default();
        let key = falx_build::partition::world_manifest_uid_for_scene(uid);
        app.install_streamed_asset(
            key,
            CookedAsset::decode(ResourceKind::WorldManifest, &directory).unwrap(),
        );
        let bytes = ready(pak.read_entry_bytes(cell)).unwrap();
        let mut bad = bytes.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(CookedAsset::decode(ResourceKind::Cell, &bad).is_err());
        app.install_streamed_asset(
            cell,
            CookedAsset::decode(ResourceKind::Cell, &bytes).unwrap(),
        );
        app.mount_cached_map(key, None, 640, 480).unwrap();
        let w = &app.worlds[&WorldId(1)];
        let renderer = w
            .ecs
            .get::<MeshRenderer>(w.source_id_to_entity[&1])
            .unwrap();
        let m = w
            .ecs
            .resource::<MeshDescriptors>()
            .get(renderer.handle())
            .unwrap();
        assert_eq!(m.uid, logical);
        assert_eq!(m.levels[1].geometry, far);
        assert_eq!(m.lod.thresholds, [30., 300.]);
        assert!(!ready(pak.read_entry_bytes(far)).unwrap().is_empty());
    }
}
