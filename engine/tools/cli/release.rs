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

fn gameplay(root: &Path, stage: &Path, target: Target) -> Result<Vec<u8>> {
    match target {
        Target::Android => android_build::gameplay(root),
        Target::Dx12 | Target::Vulkan => {
            let bin = web_build::cargo_with_features(
                root,
                "falx-gameplay",
                "x86_64-pc-windows-msvc",
                None,
                &["module"],
                None,
            )?;
            Ok(fs::read(bin.join("falx_gameplay.dll"))?)
        }
        Target::Web => {
            let out = stage.join("gameplay");
            fs::create_dir_all(&out)?;
            web_build::wasm_with_features(root, &out, "falx-gameplay", "gameplay", &["module"])?;
            // Keep the generated wasm-bindgen glue and its exact WASM in one signed object.
            let js = fs::read(out.join("gameplay.js"))?;
            let mut bytes = u32::try_from(js.len())?.to_le_bytes().to_vec();
            bytes.extend(js);
            bytes.extend(fs::read(out.join("gameplay_bg.wasm"))?);
            Ok(bytes)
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
    let mut library = project_assets::project_shader_library_from_store(
        root,
        store,
        registry,
        target.shader_target(),
    )?;
    if target == Target::Android {
        android_build::optimize_shaders(stage, &mut library)?;
    }
    let shaders = release::publish_object(&dir, &library.encode()?)?;
    let gameplay = release::publish_object(&dir, &gameplay(root, stage, target)?)?;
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
        // published copy before collecting UI, script and font dependencies.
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
    release::atomic_write(&dir.join(format!("{}.manifest", target.name())), &signed)?;
    Ok(dir)
}
