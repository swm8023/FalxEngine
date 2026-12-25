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
    let mut boot = project_assets::build_boot_manifest(
        target,
        project,
        settings,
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
        roots.extend(asset.dependencies());
        assets.insert(uid, release::publish_object(&dir, &bytes)?);

        // If this scene is world-partitioned, publish FLXWLD01 WorldManifest and per-bucket
        // FLXSEC01 SectionAssets individually so cloud players stream sections on demand.
        if kind == falx_runtime::fileloader::uid::ResourceKind::Scene
            && let Some(rec) = registry.get(uid)
            && !rec.is_builtin
            && let Ok(src_bytes) = store.read_file(&rec.source_file)
            && let Ok(scene_toml) =
                falx_build::project::SceneToml::parse(&rec.source_file, &src_bytes)
            && let Some(mut part) = falx_build::world_partition::partition_scene_document(
                &scene_toml.0,
                registry,
                &|p| store.read_file(p),
            )?
        {
            part.manifest.lighting_path = settings.lighting_path;
            part.manifest.post_process = settings.post_process;
            let mut publish_virtual =
                |vuid: falx_runtime::fileloader::uid::AssetUid,
                 mut vasset: falx_runtime::fileloader::cooked::CookedAsset|
                 -> Result<()> {
                    falx_build::cook::resolve_bindings(&mut vasset, registry, &|path| {
                        store.read_file(path)
                    })?;
                    let vbytes = falx_build::cook::encode_fcook_storage(&vasset)?;
                    roots.extend(vasset.dependencies());
                    assets.insert(vuid, release::publish_object(&dir, &vbytes)?);
                    Ok(())
                };
            let persistent_uid = part.manifest.persistent_section;
            boot.world_manifests.insert(uid, part.manifest_uid);
            publish_virtual(
                part.manifest_uid,
                falx_runtime::fileloader::cooked::CookedAsset::WorldManifest(part.manifest),
            )?;
            publish_virtual(
                persistent_uid,
                falx_runtime::fileloader::cooked::CookedAsset::Section(part.persistent_section),
            )?;
            for (sec_uid, sec) in part.sections {
                publish_virtual(
                    sec_uid,
                    falx_runtime::fileloader::cooked::CookedAsset::Section(sec),
                )?;
            }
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
