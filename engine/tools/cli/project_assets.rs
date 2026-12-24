use crate::{
    Result,
    export::Target,
    shader_build::{self, ShaderTarget},
};
use falx_build::{
    cook::{CookStats, DiskCooker, collect_project_export_roots},
    material_v2::MaterialInheritanceGraph,
    meta::CookPlatform,
    pak::build_paks_v3_from_store,
    project::{MaterialToml, ProjectManifest, RenderSettings},
    registry::{AssetRegistry, scan_store},
    store::{DiskWorkspaceStore, MemoryWorkspaceStore, WorkspaceStore},
};
use falx_editor::project::DirectoryProject;
use falx_runtime::fileloader::{
    cooked::{AlphaMode, BootManifest, CookedAsset},
    material_v2::MaterialRenderState,
    shader::{ShaderArtifact, ShaderLibrary, ShaderRequest, VariantValue},
    shader_v2::ShaderLibraryV2,
    ui_asset::BOOT_MANIFEST_VERSION,
    uid::{AssetUid, ResourceKind, builtin_uids},
};
use falx_shader_build::v2::{ShaderCompileRequestV2, build_library_v2};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub const LIT: &str = "engine/lit.shader.toml";
pub const UNLIT: &str = "engine/unlit.shader.toml";
pub const DEFERRED_LIGHTING: &str = "engine/deferred-lighting.shader.toml";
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
        return Err(format!(
            "project directory {} is missing project.toml",
            path.display()
        )
        .into());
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

/// Collects all Shader 2.0 compile requests for a project by resolving every 2.0 material
/// through `MaterialInheritanceGraph` and deduplicating `(shader_uid, EffectiveCompileKey)`
/// keyword tuples alongside built-in Surface & System shaders.
pub fn collect_project_shader_requests_v2(
    store: &dyn WorkspaceStore,
    registry: &AssetRegistry,
    target: Target,
) -> Result<(BTreeMap<String, Vec<u8>>, Vec<ShaderCompileRequestV2>)> {
    let mut shader_sources: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for path in store.list_files()? {
        if path.ends_with(".wesl") || path.ends_with(".shader.toml") {
            shader_sources.insert(path.clone(), store.read_file(&path)?);
        }
    }

    let mut uid_to_manifest: BTreeMap<AssetUid, String> = BTreeMap::new();
    uid_to_manifest.insert(builtin_uids::lit_shader(), LIT.to_owned());
    uid_to_manifest.insert(builtin_uids::unlit_shader(), UNLIT.to_owned());
    for rec in registry.records.values() {
        if rec.kind == ResourceKind::ShaderLibrary && !rec.is_builtin {
            uid_to_manifest.insert(rec.uid, rec.source_file.clone());
        }
    }

    // Collect distinct keyword maps per shader manifest from resolved 2.0 materials.
    let mut per_shader_sets: BTreeMap<String, Vec<BTreeMap<String, VariantValue>>> = BTreeMap::new();
    let mut push_unique = |manifest: &str, mut kws: BTreeMap<String, VariantValue>, is_mask: bool| {
        if is_mask {
            kws.insert("USE_ALPHA_MASK".into(), VariantValue::Bool(true));
        }
        let list = per_shader_sets.entry(manifest.to_owned()).or_default();
        if !list.contains(&kws) {
            list.push(kws);
        }
    };

    // Always include default opaque variants for StandardLit & Unlit plus all registered project shaders.
    push_unique(LIT, BTreeMap::new(), false);
    push_unique(UNLIT, BTreeMap::new(), false);
    for manifest in uid_to_manifest.values() {
        push_unique(manifest, BTreeMap::new(), false);
    }

    let graph = MaterialInheritanceGraph::from_store(store)?;
    for &mat_uid in graph.materials.keys() {
        let resolved = graph.resolve(mat_uid, MaterialRenderState::default(), |_| false)?;
        let manifest = uid_to_manifest
            .get(&resolved.shader_uid)
            .cloned()
            .unwrap_or_else(|| LIT.to_owned());
        let is_mask = resolved.render_state.blend.is_alpha_mask();
        push_unique(&manifest, resolved.keywords.clone(), is_mask);
        // Planar reflection clip variant for opaque/mask materials
        let mut planar_kws = resolved.keywords.clone();
        planar_kws.insert("USE_PLANAR_CLIP".into(), VariantValue::Bool(true));
        push_unique(&manifest, planar_kws, is_mask);
    }

    // Embedded glTF sub-materials may use opaque or alpha-mask StandardLit with maps.
    if registry
        .records
        .values()
        .any(|r| r.kind == ResourceKind::Material && r.sub_name.is_some())
    {
        push_unique(LIT, BTreeMap::new(), true);
        let mut common_pbr = BTreeMap::new();
        common_pbr.insert("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(true));
        common_pbr.insert("USE_NORMAL_MAP".into(), VariantValue::Bool(true));
        common_pbr.insert("USE_MR_MAP".into(), VariantValue::Bool(true));
        push_unique(LIT, common_pbr.clone(), false);
        push_unique(LIT, common_pbr, true);
    }

    let platform_name = Some(target.name().to_owned());
    let mut requests = Vec::new();
    for (manifest_path, variant_sets) in per_shader_sets {
        requests.push(ShaderCompileRequestV2 {
            manifest_path,
            variant_sets,
            platform: platform_name.clone(),
            quality: None,
        });
    }

    // Engine system shaders
    for sys in [
        DEFERRED_LIGHTING,
        SHADOW,
        VELOCITY,
        SKINNING,
        LIGHT_TILES,
        SKYBOX,
        POST,
        TONE_MAP,
        UI,
    ] {
        requests.push(ShaderCompileRequestV2 {
            manifest_path: sys.to_owned(),
            variant_sets: vec![BTreeMap::new()],
            platform: platform_name.clone(),
            quality: None,
        });
    }

    Ok((shader_sources, requests))
}

/// Builds a Shader 2.0 binary library (`FLXSHD02`) for `store` and `target`.
/// Release builds pass `include_ui_schema = false` to strip `ShaderUiSchema` cleanly.
pub fn project_shader_library_v2_from_store(
    root: &Path,
    store: &dyn WorkspaceStore,
    registry: &AssetRegistry,
    target: Target,
    include_ui_schema: bool,
) -> Result<ShaderLibraryV2> {
    let (sources, requests) = collect_project_shader_requests_v2(store, registry, target)?;
    build_library_v2(
        root,
        &sources,
        &requests,
        target.shader_target(),
        include_ui_schema,
    )
    .map_err(|e| format!("FLXSHD02 shader build failed: {e}").into())
}

/// Builds the built-in Web Shader 2.0 library (with `ShaderUiSchema`) for editor startup.
pub fn editor_shader_library_v2(root: &Path) -> Result<ShaderLibraryV2> {
    let mut lit_sets = vec![BTreeMap::new()];
    lit_sets.push(BTreeMap::from([(
        "USE_ALPHA_MASK".into(),
        VariantValue::Bool(true),
    )]));
    lit_sets.push(BTreeMap::from([(
        "USE_BASE_COLOR_MAP".into(),
        VariantValue::Bool(true),
    )]));
    let mut requests = vec![
        ShaderCompileRequestV2 {
            manifest_path: LIT.to_owned(),
            variant_sets: lit_sets,
            platform: Some("web".into()),
            quality: None,
        },
        ShaderCompileRequestV2::default_only(UNLIT),
    ];
    for sys in [
        DEFERRED_LIGHTING,
        SHADOW,
        VELOCITY,
        SKINNING,
        LIGHT_TILES,
        SKYBOX,
        POST,
        TONE_MAP,
        UI,
    ] {
        requests.push(ShaderCompileRequestV2::default_only(sys));
    }
    build_library_v2(root, &BTreeMap::new(), &requests, ShaderTarget::Web, true)
        .map_err(|e| format!("editor FLXSHD02 shader build failed: {e}").into())
}

pub fn cook_store_project(
    store: &dyn WorkspaceStore,
    manifest: &ProjectManifest,
    registry: &AssetRegistry,
    platform: CookPlatform,
) -> Result<(BTreeMap<AssetUid, CookedAsset>, CookStats)> {
    let mut cooker = DiskCooker::new(store, registry);
    let roots = collect_project_export_roots(manifest, registry);
    let cooked = cooker.cook_closure(&roots, platform)?;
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
    let library = project_shader_library_from_store(root, store, registry, target.shader_target())?;
    let roots = collect_project_export_roots(manifest, registry);
    let web_lib = (target == Target::Web).then_some(&library);
    let paks = build_paks_v3_from_store(
        store,
        registry,
        &roots,
        target.package_id(),
        settings,
        web_lib,
    )?;
    Ok((paks, library))
}

pub struct ExportAssets {
    pub paks: BTreeMap<String, Vec<u8>>,
    pub library: ShaderLibrary,
    pub boot_json: Vec<u8>,
    pub binding: Option<String>,
}

pub fn export_assets(
    root: &Path,
    store: &dyn WorkspaceStore,
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
    target: Target,
    source: Option<(std::net::SocketAddrV4, String)>,
) -> Result<ExportAssets> {
    use falx_runtime::fileloader::cloud;
    let Some((addr, project)) = source else {
        let (paks, library) =
            build_paks_from_store(root, store, manifest, settings, registry, target)?;
        let boot_json = boot_manifest_json(target, manifest, settings, registry, &paks)?;
        return Ok(ExportAssets {
            paks,
            library,
            boot_json,
            binding: None,
        });
    };
    let library = ShaderLibrary::default();
    let paks = BTreeMap::new();
    let boot_json = serde_json::to_vec(&crate::release::ticket(project, target)?)?;
    let binding = Some(cloud::binding(addr, &boot_json));
    Ok(ExportAssets {
        paks,
        library,
        boot_json,
        binding,
    })
}

pub fn paks_manifest_json(paks: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    serde_json::to_vec(&paks.keys().collect::<Vec<_>>()).unwrap_or_else(|_| b"[]".to_vec())
}

/// Builds the unified 4-platform `boot.json` descriptor shared by Web, DX12, PC Vulkan, and Android.
pub fn build_boot_manifest(
    target: Target,
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
    paks: &BTreeMap<String, Vec<u8>>,
) -> Result<BootManifest> {
    let mut included = BTreeSet::new();
    for bytes in paks.values() {
        included.extend(falx_runtime::fileloader::mount::packaged_paths(bytes)?.into_values());
    }
    let mut scenes = BTreeMap::new();
    let mut ui_layouts = BTreeMap::new();
    for rec in registry.records.values() {
        if rec.is_builtin || (!paks.is_empty() && !included.contains(&rec.uid)) {
            continue;
        }
        match rec.kind {
            ResourceKind::Scene => {
                scenes.insert(rec.package_path.as_str().to_owned(), rec.uid);
            }
            ResourceKind::UiLayout => {
                ui_layouts.insert(rec.package_path.as_str().to_owned(), rec.uid);
            }
            _ => {}
        }
    }
    Ok(BootManifest {
        cloud: None,
        version: BOOT_MANIFEST_VERSION,
        platform: target.name().to_owned(),
        entry_scene: manifest.entry_scene,
        shaders: "shaders.fshader".to_owned(),
        lighting_path: Some(settings.lighting_path),
        shadow_map_size: Some(settings.shadow_map_size),
        default_font: manifest.default_font,
        scenes,
        ui_layouts,
        paks: paks.keys().cloned().collect(),
    })
}

/// Serializes the unified `boot.json` payload for `target` (retaining `name`, `engine_version`,
/// and `paths` metadata alongside the typed `BootManifest` fields for backwards compatibility).
pub fn boot_manifest_json(
    target: Target,
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
    paks: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<u8>> {
    let boot = build_boot_manifest(target, manifest, settings, registry, paks)?;
    serialize_boot(&boot, manifest, registry, paks)
}

fn serialize_boot(
    boot: &BootManifest,
    manifest: &ProjectManifest,
    registry: &AssetRegistry,
    paks: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<u8>> {
    let mut value = serde_json::to_value(boot)?;
    if let Some(obj) = value.as_object_mut() {
        obj.insert("name".into(), serde_json::json!(manifest.name));
        obj.insert(
            "engine_version".into(),
            serde_json::json!(manifest.engine_version),
        );
        if boot.platform == "web" && boot.cloud.is_none() {
            let mut paths = BTreeMap::new();
            for bytes in paks.values() {
                paths.extend(falx_runtime::fileloader::mount::packaged_paths(bytes)?);
            }
            if paks.is_empty() {
                paths.extend(
                    registry
                        .path_to_uid
                        .iter()
                        .map(|(k, v)| (k.as_str().to_owned(), *v)),
                );
            }
            obj.insert("paths".into(), serde_json::json!(paths));
        }
    }
    Ok(serde_json::to_vec_pretty(&value)?)
}

/// Lightweight entry manifest written to Web Release bundles (`boot.json`).
#[allow(dead_code)]
pub fn web_boot_manifest_json(
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
) -> Result<Vec<u8>> {
    boot_manifest_json(Target::Web, manifest, settings, registry, &BTreeMap::new())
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

#[cfg(test)]
mod tests {
    use super::*;
    use falx_build::project::{SceneToml, UiLayoutToml};
    use falx_runtime::{
        fileloader::mount::PakMount,
        filesystem::{MemoryFileSystem, ready},
    };

    #[test]
    fn multi_scene_gameplay_ui_font_closure_and_unified_boot_manifest_work_across_targets() {
        let title_uid = AssetUid::deterministic("test", "/assets/scenes/title");
        let arena_uid = AssetUid::deterministic("test", "/assets/scenes/arena");
        let ui_uid = AssetUid::deterministic("test", "/assets/ui/title");
        let behavior_uid = AssetUid::deterministic("test", "/gameplay/title_mode");
        let font_uid = AssetUid::deterministic("test", "/assets/fonts/sans");

        let excluded = AssetUid::deterministic("test", "editor_ui");
        let dynamic = AssetUid::deterministic("test", "runtime_ui");
        let mut files = BTreeMap::new();
        for (name, uid) in [("excluded", excluded), ("dynamic", dynamic)] {
            files.insert(
                format!("assets/ui/{name}.ui.toml"),
                UiLayoutToml::new(uid, name.into(), None, vec![])
                    .to_toml_bytes()
                    .unwrap(),
            );
        }
        let mut preview = SceneToml::new(arena_uid, "Arena".into(), vec![])
            .with_controller(behavior_uid, excluded);
        preview.entities[0].put(falx_runtime::ecs::fields::EditorOnly {});
        let manifest = ProjectManifest {
            name: "MultiMapDemo".into(),
            engine_version: "0.2".into(),
            entry_scene: title_uid,
            editor_startup_scene: Some(arena_uid),
            default_environment: None,
            default_font: Some(font_uid),
        };
        files.insert("project.toml".into(), manifest.to_toml_bytes().unwrap());
        files.insert(
            "settings/render.toml".into(),
            RenderSettings::default().to_toml_bytes().unwrap(),
        );
        files.insert(
            "assets/scenes/title.scene.toml".into(),
            SceneToml::new(title_uid, "Title".into(), vec![])
                .with_controller(behavior_uid, ui_uid)
                .to_toml_bytes()
                .unwrap(),
        );
        files.insert(
            "assets/scenes/arena.scene.toml".into(),
            preview.to_toml_bytes().unwrap(),
        );
        files.insert(
            "assets/ui/title.ui.toml".into(),
            UiLayoutToml::new(ui_uid, "TitleUi".into(), Some(font_uid), vec![])
                .to_toml_bytes()
                .unwrap(),
        );
        files.insert(
            "gameplay/title_mode.rs".into(),
            format!("// @property popup asset = {{\"asset\":\"{dynamic}\"}}\npub struct Behavior;")
                .into_bytes(),
        );
        files.insert(
            "gameplay/title_mode.rs.meta".into(),
            format!("uid = \"{behavior_uid}\"\nimporter_version = 1\nkind = \"behavior\"\n")
                .into_bytes(),
        );
        files.insert(
            "assets/fonts/sans.ttf".into(),
            falx_runtime::ui::FALLBACK_FONT_BYTES.to_vec(),
        );
        files.insert(
            "assets/fonts/sans.ttf.meta".into(),
            format!("uid = \"{font_uid}\"\nimporter_version = 1\nkind = \"font\"\n").into_bytes(),
        );

        let store = MemoryWorkspaceStore::from_files(files);
        let (registry, _) = scan_store(&store).unwrap();
        let settings = RenderSettings::default();

        let (cooked, _) =
            cook_store_project(&store, &manifest, &registry, CookPlatform::Pc).unwrap();
        assert!(
            !cooked.contains_key(&excluded),
            "editor-only layout leaked into release"
        );
        assert!(cooked.contains_key(&dynamic));
        assert!(cooked.contains_key(&title_uid), "missing entry scene");
        assert!(cooked.contains_key(&arena_uid), "missing secondary scene");
        assert!(cooked.contains_key(&ui_uid), "missing UI layout");
        assert!(cooked.contains_key(&behavior_uid), "missing Rust behavior");
        assert!(cooked.contains_key(&font_uid), "missing font");

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        for target in [Target::Web, Target::Dx12, Target::Vulkan, Target::Android] {
            let (paks, _) =
                build_paks_from_store(&root, &store, &manifest, &settings, &registry, target)
                    .unwrap();
            assert!(paks.contains_key("game.fpak"));
            let paks_json: Vec<String> =
                serde_json::from_slice(&paks_manifest_json(&paks)).unwrap();
            assert_eq!(paks_json, vec!["game.fpak".to_owned()]);

            let boot_bytes =
                boot_manifest_json(target, &manifest, &settings, &registry, &paks).unwrap();
            let boot = BootManifest::parse_json(&boot_bytes).unwrap();
            assert_eq!(boot.platform, target.name());
            assert_eq!(boot.resolve_ui("excluded"), None);
            assert_eq!(boot.resolve_ui("dynamic"), Some(dynamic));
            assert_eq!(boot.entry_scene, title_uid);
            assert_eq!(boot.default_font, Some(font_uid));
            assert_eq!(boot.resolve_scene("title"), Some(title_uid));
            assert_eq!(boot.resolve_scene("arena"), Some(arena_uid));
            assert_eq!(boot.resolve_ui("title"), Some(ui_uid));
            assert_eq!(boot.paks, vec!["game.fpak".to_owned()]);
            assert!(boot.cloud.is_none());

            let addr = "192.168.0.2:8810".parse().unwrap();
            let cloud = export_assets(
                &root,
                &store,
                &manifest,
                &settings,
                &registry,
                target,
                Some((addr, "fixture".into())),
            )
            .unwrap();
            assert!(cloud.paks.is_empty());
            assert!(cloud.library.variants.is_empty());
            let ticket: serde_json::Value = serde_json::from_slice(&cloud.boot_json).unwrap();
            assert!(ticket.get("entry_scene").is_none());
            assert_eq!(ticket["project"], "fixture");
            assert_eq!(ticket["target"], target.name());
            assert_eq!(
                cloud.binding.unwrap(),
                falx_runtime::fileloader::cloud::binding(addr, &cloud.boot_json)
            );

            let fs = MemoryFileSystem::from_file("game.fpak", paks["game.fpak"].clone());
            let mount = ready(PakMount::open(fs, "game.fpak", target.package_id())).unwrap();
            assert!(!mount.entries().contains_key(&excluded));
            assert!(mount.entries().contains_key(&dynamic));
            assert!(mount.entries().contains_key(&title_uid));
            assert!(mount.entries().contains_key(&arena_uid));
            assert!(mount.entries().contains_key(&ui_uid));
            assert!(mount.entries().contains_key(&behavior_uid));
            assert!(mount.entries().contains_key(&font_uid));
        }
    }
}
