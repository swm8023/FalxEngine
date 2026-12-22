use crate::{
    Result,
    export::Target,
    shader_build::{self, ShaderTarget},
};
use falx_build::{
    cook::{CookStats, DiskCooker},
    meta::CookPlatform,
    pak::build_paks_v3_from_store,
    project::{MaterialToml, ProjectManifest, RenderSettings},
    registry::{AssetRegistry, scan_store},
    store::{DiskWorkspaceStore, MemoryWorkspaceStore, WorkspaceStore},
};
use falx_editor::project::DirectoryProject;
use falx_runtime::fileloader::{
    cooked::{AlphaMode, CookedAsset},
    shader::{ShaderArtifact, ShaderLibrary, ShaderRequest, VariantValue},
    uid::{AssetUid, ResourceKind, builtin_uids},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub const LIT: &str = "engine/lit.shader.toml";
pub const SHADOW: &str = "engine/shadow.shader.toml";
pub const SKYBOX: &str = "engine/skybox.shader.toml";
pub const TONE_MAP: &str = "engine/tone-map.shader.toml";
const POST: &str = "engine/post.shader.toml";
const VELOCITY: &str = "engine/velocity.shader.toml";
const LIGHT_TILES: &str = "engine/light_tiles.shader.toml";
const SKINNING: &str = "engine/skinning.shader.toml";
pub const UI: &str = "engine/ui.shader.toml";

/// On-demand disk-backed project handle with zero whole-project memory cap.
pub struct DiskProject {
    #[allow(dead_code)]
    pub root: PathBuf,
    pub store: DiskWorkspaceStore,
    pub manifest: ProjectManifest,
    pub settings: RenderSettings,
    pub registry: AssetRegistry,
}

/// Opens a Falx directory project on disk, scanning with streaming SHA-256, auto-generating
/// missing `.meta` files (empty `platforms`), and persisting `.falx/registry.json`.
/// Never loads heavy raw binaries into memory and has no 256 MiB project limit.
pub fn open_disk_project(path: &Path) -> Result<DiskProject> {
    if !path.is_dir() {
        return Err(format!("project directory not found: {}", path.display()).into());
    }
    if !path.join("project.toml").is_file() {
        return Err(format!("project directory {} is missing project.toml", path.display()).into());
    }
    let store = DiskWorkspaceStore::new(path)?;
    let manifest_bytes = store.read_file("project.toml")?;
    let manifest = ProjectManifest::parse(&manifest_bytes)?;
    let settings = if store.exists("settings/render.toml") {
        RenderSettings::parse(&store.read_file("settings/render.toml")?)?
    } else {
        RenderSettings::default()
    };
    let (registry, _) = scan_store(&store)?;
    if registry.get(manifest.entry_scene).is_none() {
        return Err(format!(
            "project.toml entry_scene {} not found under assets/",
            manifest.entry_scene
        )
        .into());
    }
    Ok(DiskProject {
        root: store.root().to_owned(),
        store,
        manifest,
        settings,
        registry,
    })
}

/// Loads either a disk directory project (streaming, unbounded) or a ZIP archive into a
/// unified `WorkspaceStore` + metadata bundle for CLI `cook`/`pack`/`inspect`/`export`.
pub struct LoadedProject {
    pub store: Box<dyn WorkspaceStore>,
    pub manifest: ProjectManifest,
    pub settings: RenderSettings,
    pub registry: AssetRegistry,
}

pub fn load_project_store(path: &Path) -> Result<LoadedProject> {
    if path.is_dir() {
        let disk = open_disk_project(path)?;
        Ok(LoadedProject {
            store: Box::new(disk.store),
            manifest: disk.manifest,
            settings: disk.settings,
            registry: disk.registry,
        })
    } else if path.is_file() {
        let bytes = fs::read(path)?;
        if !bytes.starts_with(b"PK\x03\x04") {
            return Err(format!(
                "{} is not a Falx directory project or ZIP archive",
                path.display()
            )
            .into());
        }
        let dir_proj = DirectoryProject::from_zip_bytes(&bytes)?;
        let store = MemoryWorkspaceStore::from_files(dir_proj.files);
        Ok(LoadedProject {
            store: Box::new(store),
            manifest: dir_proj.manifest,
            settings: dir_proj.settings,
            registry: dir_proj.registry,
        })
    } else {
        Err(format!("project path not found: {}", path.display()).into())
    }
}

fn lit_request(use_alpha_mask: bool) -> ShaderRequest {
    let mut req = ShaderRequest::new(LIT);
    req.material
        .insert("USE_ALPHA_MASK".into(), VariantValue::Bool(use_alpha_mask));
    req
}

/// Builds the built-in Web shader library embedded alongside the browser editor (`dist/editor/shaders.fshader`).
pub fn editor_shader_library(root: &Path) -> Result<ShaderLibrary> {
    let requests = vec![
        lit_request(false),
        lit_request(true),
        ShaderRequest::new(SHADOW),
        ShaderRequest::new(SKYBOX),
        ShaderRequest::new(TONE_MAP),
        ShaderRequest::new(POST),
        ShaderRequest::new(VELOCITY),
        ShaderRequest::new(SKINNING),
        ShaderRequest::new(LIGHT_TILES),
        ShaderRequest::new(UI),
    ];
    let mut library =
        shader_build::build_assets(root, &BTreeMap::new(), &requests, ShaderTarget::Web)?;
    library
        .shader_uids
        .insert(builtin_uids::lit_shader().to_canonical(), LIT.into());
    library
        .shader_uids
        .insert(builtin_uids::ui_shader().to_canonical(), UI.into());
    Ok(library)
}

fn shader_declared_variants(bytes: &[u8]) -> BTreeSet<String> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return BTreeSet::new();
    };
    let Ok(val) = toml::from_str::<toml::Value>(text) else {
        return BTreeSet::new();
    };
    val.get("variants")
        .and_then(|v| v.as_table())
        .map(|tbl| tbl.keys().cloned().collect())
        .unwrap_or_default()
}

fn custom_shader_request(
    shader_path: &str,
    declared: &BTreeSet<String>,
    use_base_color_texture: bool,
    use_alpha_mask: bool,
) -> ShaderRequest {
    let mut req = ShaderRequest::new(shader_path);
    if declared.contains("USE_BASE_COLOR_TEXTURE") {
        req.material.insert(
            "USE_BASE_COLOR_TEXTURE".into(),
            VariantValue::Bool(use_base_color_texture),
        );
    }
    if declared.contains("USE_ALPHA_MASK") {
        req.material
            .insert("USE_ALPHA_MASK".into(), VariantValue::Bool(use_alpha_mask));
    }
    req
}

/// Builds the minimal shader library required by a project stored in `store`, reading only
/// lightweight `.material.toml`, `.shader.toml`, and `.wesl` files (zero image reads).
pub fn project_shader_library_from_store(
    root: &Path,
    store: &dyn WorkspaceStore,
    registry: &AssetRegistry,
    target: ShaderTarget,
) -> Result<ShaderLibrary> {
    let mut lit_masks = BTreeSet::new();
    lit_masks.insert(false);

    let mut custom_shaders: BTreeMap<AssetUid, String> = BTreeMap::new();
    let mut custom_combos: BTreeMap<String, BTreeSet<(bool, bool)>> = BTreeMap::new();
    for rec in registry.records.values() {
        if rec.kind == ResourceKind::ShaderLibrary && !rec.is_builtin {
            custom_shaders.insert(rec.uid, rec.source_file.clone());
            let entry = custom_combos.entry(rec.source_file.clone()).or_default();
            entry.insert((false, false));
            entry.insert((true, false));
        }
    }

    let mut shader_sources: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for path in store.list_files()? {
        if path.starts_with("assets/") && path.ends_with(".material.toml") {
            let bytes = store.read_file(&path)?;
            let mat = MaterialToml::parse(&path, &bytes)?;
            let is_mask = mat.alpha_mode == AlphaMode::Mask;
            if let Some(custom_path) = custom_shaders.get(&mat.shader) {
                custom_combos
                    .entry(custom_path.clone())
                    .or_default()
                    .insert((mat.base_color_texture.is_some(), is_mask));
            } else {
                lit_masks.insert(is_mask);
            }
        } else if path.ends_with(".wesl") || path.ends_with(".shader.toml") {
            shader_sources.insert(path.clone(), store.read_file(&path)?);
        }
    }

    if registry
        .records
        .values()
        .any(|r| r.kind == ResourceKind::Material && r.sub_name.is_some())
    {
        lit_masks.extend([false, true]);
    }

    let mut requests = Vec::new();
    for mask in lit_masks {
        requests.push(lit_request(mask));
    }
    for (shader_path, combos) in &custom_combos {
        let declared = shader_sources
            .get(shader_path)
            .map(|b| shader_declared_variants(b))
            .unwrap_or_default();
        for &(tex, mask) in combos {
            requests.push(custom_shader_request(shader_path, &declared, tex, mask));
        }
    }
    requests.push(ShaderRequest::new(SHADOW));
    requests.push(ShaderRequest::new(SKYBOX));
    requests.push(ShaderRequest::new(TONE_MAP));
    requests.push(ShaderRequest::new(POST));
    requests.push(ShaderRequest::new(VELOCITY));
    requests.push(ShaderRequest::new(SKINNING));
    requests.push(ShaderRequest::new(LIGHT_TILES));
    requests.push(ShaderRequest::new(UI));

    let mut library = shader_build::build_assets(root, &shader_sources, &requests, target)?;
    library
        .shader_uids
        .insert(builtin_uids::lit_shader().to_canonical(), LIT.into());
    library
        .shader_uids
        .insert(builtin_uids::ui_shader().to_canonical(), UI.into());
    for (uid, path) in custom_shaders {
        library.shader_uids.insert(uid.to_canonical(), path);
    }
    Ok(library)
}

pub fn cook_store_project(
    store: &dyn WorkspaceStore,
    manifest: &ProjectManifest,
    registry: &AssetRegistry,
    platform: CookPlatform,
) -> Result<(BTreeMap<AssetUid, CookedAsset>, CookStats)> {
    let mut cooker = DiskCooker::new(store, registry);
    let cooked = cooker.cook_closure(&[manifest.entry_scene], platform)?;
    let stats = cooker.stats;
    Ok((cooked, stats))
}

pub fn build_paks_from_store(
    root: &Path,
    store: &dyn WorkspaceStore,
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
    target: Target,
) -> Result<(BTreeMap<String, Vec<u8>>, ShaderLibrary)> {
    let library =
        project_shader_library_from_store(root, store, registry, target.shader_target())?;
    let entry = manifest.entry_scene;
    let web_lib = (target == Target::Web).then_some(&library);
    let paks = build_paks_v3_from_store(
        store,
        registry,
        &[entry],
        target.package_id(),
        settings,
        web_lib,
    )?;
    Ok((paks, library))
}

pub fn paks_manifest_json(paks: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    serde_json::to_vec(&paks.keys().collect::<Vec<_>>()).unwrap_or_else(|_| b"[]".to_vec())
}

/// Lightweight entry manifest written to Web Release bundles (`boot.json`).
/// Allows the Web Player to fetch `shaders.fshader` + `/.falx/cache/web/<entry_scene>.fcook`
/// immediately and stream all remaining assets asynchronously by UID.
pub fn web_boot_manifest_json(
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
) -> Result<Vec<u8>> {
    let paths: BTreeMap<&str, String> = registry
        .path_to_uid
        .iter()
        .map(|(k, v)| (k.as_str(), v.to_canonical()))
        .collect();
    let json = serde_json::json!({
        "name": manifest.name,
        "engine_version": manifest.engine_version,
        "platform": "web",
        "entry_scene": manifest.entry_scene.to_canonical(),
        "shaders": "shaders.fshader",
        "lighting_path": settings.lighting_path,
        "shadow_map_size": settings.shadow_map_size,
        "paths": paths,
    });
    Ok(serde_json::to_vec_pretty(&json)?)
}

pub fn verification_shader(root: &Path, target: ShaderTarget) -> Result<Vec<u8>> {
    let library = shader_build::build_assets(
        root,
        &BTreeMap::new(),
        &[ShaderRequest::new("compute-check.shader.toml")],
        target,
    )?;
    let stage = library
        .variants
        .first()
        .and_then(|variant| variant.stages.first())
        .ok_or("missing compute verification stage")?;
    match &stage.artifact {
        ShaderArtifact::Wgsl(source) => Ok(library.sources[source].as_bytes().to_vec()),
        ShaderArtifact::Dxil(bytes) => Ok(bytes.clone()),
        ShaderArtifact::Spirv(words) => {
            Ok(words.iter().flat_map(|word| word.to_le_bytes()).collect())
        }
    }
}
