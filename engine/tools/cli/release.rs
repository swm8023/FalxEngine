//! Build on the development machine. The deployment server never runs this code.
use crate::{Result, android_build, export::Target, native_project, project_assets, web_build};
use falx_build::{
    cook::{COOKER_VERSION, DiskCooker, collect_project_export_roots},
    project::{ProjectManifest, RenderSettings},
    registry::AssetRegistry,
    store::WorkspaceStore,
};
use falx_runtime::fileloader::{
    release::{self, Manifest, Ticket},
    ui_asset::CloudManifest,
};
use ring::signature::KeyPair;
use std::{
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
    let mut assets = std::collections::BTreeMap::new();
    // Share the editor's exact cooked bytes. Large projects need not retain every decoded
    // mesh and texture until the last map has been visited.
    let mut cooker = DiskCooker::new(store, registry);
    let mut roots = collect_project_export_roots(project, registry);
    while let Some(uid) = roots.pop() {
        if assets.contains_key(&uid)
            || registry.get(uid).is_some_and(|r| {
                r.kind == falx_runtime::fileloader::uid::ResourceKind::ShaderLibrary
            })
        {
            continue;
        }
        let (kind, bytes, hash) = cooker.cook_uid_bytes(uid, target.cook_platform())?;
        if release::digest(&bytes) != hash {
            return Err(format!("damaged build cache for {uid}").into());
        }
        let mut asset = falx_runtime::fileloader::cooked::CookedAsset::decode(kind, &bytes)?;
        // Keep the raw cooker cache reusable. Resolve instance defaults in the
        // published copy before collecting UI, behavior and font dependencies.
        let bytes = if matches!(
            kind,
            falx_runtime::fileloader::uid::ResourceKind::Scene
                | falx_runtime::fileloader::uid::ResourceKind::UiLayout
        ) {
            falx_build::cook::resolve_bindings(&mut asset, registry, &|path| {
                store.read_file(path)
            })?;
            falx_build::cook::encode_fcook_storage(&asset)?
        } else {
            bytes
        };
        if !matches!(
            asset,
            falx_runtime::fileloader::cooked::CookedAsset::Scene(_)
        ) {
            roots.extend(asset.dependencies());
        }
        assets.insert(uid, release::publish_object(&dir, &bytes)?);

        if let falx_runtime::fileloader::cooked::CookedAsset::Scene(scene) = &asset {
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
                        .insert(id, release::publish_object(&dir, &storage)?)
                        .is_some()
                {
                    return Err(format!("map product UID collision {id}").into());
                }
            }
            boot.world_manifests.insert(uid, entry);
        }
    }
    boot.ui_layouts.retain(|_, uid| assets.contains_key(uid));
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
    map.entry.manifest.lighting_path = settings.lighting_path;
    map.entry.manifest.post_process = settings.post_process;
    Ok(map)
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
