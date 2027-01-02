use crate::{
    Result,
    export::Target,
    shader_build::ShaderTarget,
};
use falx_build::{
    cook::{CookStats, DiskCooker, collect_project_export_roots},
    material_v2::{MaterialInheritanceGraph, shader_material_hints_from_store},
    meta::CookPlatform,
    pak::build_paks_v3_from_store,
    project::{ProjectManifest, RenderSettings},
    registry::{AssetRegistry, scan_store},
    store::{DiskWorkspaceStore, MemoryWorkspaceStore, WorkspaceStore},
};
use falx_editor::project::DirectoryProject;
use falx_runtime::fileloader::{
    cooked::{BootManifest, CookedAsset},
    material_v2::ResolvedMaterialV2,
    shader::VariantValue,
    shader_v2::{ShaderLibraryV2, StageBlobPayload},
    ui_asset::BOOT_MANIFEST_VERSION,
    uid::{AssetUid, ResourceKind, builtin_uids},
};
use falx_runtime::render::LightingPath;
use falx_shader_build::v2::{ShaderCompileRequestV2, compile_single_shader_v2};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub const LIT: &str = "engine/surface/lit.shader.toml";
pub const UNLIT: &str = "engine/surface/unlit.shader.toml";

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

/// Collects all Shader 2.0 compile requests for a project by resolving every 2.0 material
/// through `MaterialInheritanceGraph` and deduplicating `(shader_uid, EffectiveCompileKey)`
/// keyword tuples alongside built-in Surface & System shaders.
pub fn collect_project_shader_requests_v2(
    store: &dyn WorkspaceStore,
    registry: &AssetRegistry,
    target: Target,
    export_path: Option<LightingPath>,
) -> Result<(BTreeMap<String, Vec<u8>>, Vec<ShaderCompileRequestV2>)> {
    let mut shader_sources: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for path in store.list_files()? {
        if path.ends_with(".wesl")
            || path.ends_with(".shader.toml")
            || path == falx_runtime::environment::SHADER_GLOBALS_PATH
        {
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

    // Collect exact Shader 2.0 keyword variants from embedded glTF/GLB sub-materials.
    let mut gltf_sources: BTreeSet<String> = BTreeSet::new();
    for rec in registry.records.values() {
        if rec.kind == ResourceKind::Material
            && rec.sub_name.is_some()
            && (rec.source_file.to_ascii_lowercase().ends_with(".glb")
                || rec.source_file.to_ascii_lowercase().ends_with(".gltf"))
        {
            gltf_sources.insert(rec.source_file.clone());
        }
    }
    if !gltf_sources.is_empty() {
        push_unique(LIT, BTreeMap::new(), true);
    }

    // Opaque planar captures use clipped depth and depth-equal shading. Keep
    // unclipped Forward for device fallbacks and player lighting overrides.
    let mut push_material = |resolved: ResolvedMaterialV2| {
        let manifest = uid_to_manifest
            .get(&resolved.shader_uid)
            .map(String::as_str)
            .unwrap_or(LIT);
        let blend = resolved.render_state.blend;
        let needs_clip = export_path != Some(LightingPath::Deferred)
            || blend.is_transparent()
            || resolved.is_transmissive()
            || !matches!(manifest, LIT | UNLIT);
        let mut keywords = resolved.keywords;
        push_unique(manifest, keywords.clone(), blend.is_alpha_mask());
        if needs_clip {
            keywords.insert("USE_PLANAR_CLIP".into(), VariantValue::Bool(true));
            push_unique(manifest, keywords, blend.is_alpha_mask());
        }
    };

    let graph = MaterialInheritanceGraph::from_store(store)?;
    for &mat_uid in graph.materials.keys() {
        let (resolved, _) = graph.resolve_with_hints(mat_uid, |shader_uid| {
            shader_material_hints_from_store(store, registry, shader_uid)
        })?;
        push_material(resolved);
    }
    for src in gltf_sources {
        if let Ok(bytes) = store.read_file(&src)
            && let Ok(mats) = falx_build::import_gltf::import_gltf_materials_only(&src, &bytes)
        {
            for m in mats {
                push_material(
                    m.resolve(|idx| Some(AssetUid::from_bytes((idx as u128 + 1).to_le_bytes()))),
                );
            }
        }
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

    // Engine system shaders (single source of truth from falx_shader_build)
    for &sys in falx_shader_build::BUILTIN_SYSTEM_SHADERS {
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
/// Pass the exported lighting path to strip UI schemas and unreachable variants.
/// Editor builds pass None so a project can change paths without recompiling.
pub fn project_shader_library_v2_from_store(
    root: &Path,
    store: &dyn WorkspaceStore,
    registry: &AssetRegistry,
    target: Target,
    export_path: Option<LightingPath>,
) -> Result<ShaderLibraryV2> {
    let (sources, requests) =
        collect_project_shader_requests_v2(store, registry, target, export_path)?;
    let cooked = crate::shader_cook::cook(root, store, &sources, &requests, target.shader_target())
        .map_err(|e| format!("FLXSHD02 shader build failed: {e}"))?;
    crate::shader_cook::combine(cooked, export_path.is_none())
}

/// Builds the built-in Web Shader 2.0 library (with `ShaderUiSchema`) for editor startup.
pub fn editor_shader_library_v2(root: &Path) -> Result<ShaderLibraryV2> {
    let lit_sets = vec![
        BTreeMap::new(),
        BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(true))]),
        BTreeMap::from([("USE_PLANAR_CLIP".into(), VariantValue::Bool(true))]),
        BTreeMap::from([
            ("USE_ALPHA_MASK".into(), VariantValue::Bool(true)),
            ("USE_PLANAR_CLIP".into(), VariantValue::Bool(true)),
        ]),
        BTreeMap::from([("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(true))]),
        BTreeMap::from([("USE_TRANSMISSION".into(), VariantValue::Bool(true))]),
        // Until project shaders arrive, glass still needs coverage and planar
        // clipping together. A missing tuple falls back to solid StandardLit.
        BTreeMap::from([
            ("USE_TRANSMISSION".into(), VariantValue::Bool(true)),
            ("USE_ALPHA_MASK".into(), VariantValue::Bool(true)),
        ]),
        BTreeMap::from([
            ("USE_TRANSMISSION".into(), VariantValue::Bool(true)),
            ("USE_PLANAR_CLIP".into(), VariantValue::Bool(true)),
        ]),
        BTreeMap::from([
            ("USE_TRANSMISSION".into(), VariantValue::Bool(true)),
            ("USE_ALPHA_MASK".into(), VariantValue::Bool(true)),
            ("USE_PLANAR_CLIP".into(), VariantValue::Bool(true)),
        ]),
        BTreeMap::from([("SHADING_MODEL".into(), VariantValue::Int(2))]),
        BTreeMap::from([("SHADING_MODEL".into(), VariantValue::Int(3))]),
        BTreeMap::from([("SHADING_MODEL".into(), VariantValue::Int(4))]),
        BTreeMap::from([("SHADING_MODEL".into(), VariantValue::Int(5))]),
        BTreeMap::from([("SHADING_MODEL".into(), VariantValue::Int(6))]),
        BTreeMap::from([("SHADING_MODEL".into(), VariantValue::Int(7))]),
        BTreeMap::from([("AO_SOURCE".into(), VariantValue::Int(2))]),
        BTreeMap::from([
            ("USE_NORMAL_MAP".into(), VariantValue::Bool(true)),
            ("SHADING_MODEL".into(), VariantValue::Int(3)),
        ]),
    ];
    let mut requests = vec![
        ShaderCompileRequestV2 {
            manifest_path: LIT.to_owned(),
            variant_sets: lit_sets,
            platform: Some("web".into()),
            quality: None,
        },
        ShaderCompileRequestV2::default_only(UNLIT),
    ];
    for &sys in falx_shader_build::BUILTIN_SYSTEM_SHADERS {
        requests.push(ShaderCompileRequestV2::default_only(sys));
    }
    for req in &mut requests {
        req.platform = Some("web".into());
    }
    let cooked = crate::shader_cook::cook(
        root, &DiskWorkspaceStore::new(root)?, &BTreeMap::new(), &requests, ShaderTarget::Web,
    ).map_err(|e| format!("editor FLXSHD02 shader build failed: {e}"))?;
    crate::shader_cook::combine(cooked, true)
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
) -> Result<(BTreeMap<String, Vec<u8>>, ShaderLibraryV2)> {
    settings.sun_cascades.validate()?;
    let library = project_shader_library_v2_from_store(
        root,
        store,
        registry,
        target,
        Some(settings.lighting_path),
    )?;
    let roots = collect_project_export_roots(manifest, registry);
    // Web exports ship `player/shaders.fshader` alongside the host files and load it via HTTP
    // (`engine.js`), so do not duplicate the shader library inside `game.fpak`.
    let paks = build_paks_v3_from_store(
        store,
        registry,
        &roots,
        target.package_id(),
        settings,
        None,
    )?;
    Ok((paks, library))
}

pub struct ExportAssets {
    pub paks: BTreeMap<String, Vec<u8>>,
    pub library: ShaderLibraryV2,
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
        let window = load_window_config(store)?;
        let boot_json = boot_manifest_json_with_window(
            target,
            manifest,
            settings,
            window.as_ref(),
            registry,
            &paks,
        )?;
        return Ok(ExportAssets {
            paks,
            library,
            boot_json,
            binding: None,
        });
    };
    settings.sun_cascades.validate()?;
    let library = ShaderLibraryV2::default();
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

pub fn load_window_config(
    store: &dyn WorkspaceStore,
) -> Result<Option<falx_runtime::window::WindowConfig>> {
    use falx_build::project::WindowSettings;
    use falx_runtime::window::WINDOW_SETTINGS_PATH;
    if !store.exists(WINDOW_SETTINGS_PATH) {
        return Ok(None);
    }
    let parsed = WindowSettings::parse(&store.read_file(WINDOW_SETTINGS_PATH)?)?;
    Ok(Some(parsed.0))
}

/// Builds the unified 4-platform `boot.json` descriptor shared by Web, DX12, PC Vulkan, and Android.
#[allow(dead_code)]
pub fn build_boot_manifest(
    target: Target,
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
    paks: &BTreeMap<String, Vec<u8>>,
) -> Result<BootManifest> {
    build_boot_manifest_with_window(target, manifest, settings, None, registry, paks)
}

pub fn build_boot_manifest_with_window(
    target: Target,
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    window: Option<&falx_runtime::window::WindowConfig>,
    registry: &AssetRegistry,
    paks: &BTreeMap<String, Vec<u8>>,
) -> Result<BootManifest> {
    settings.sun_cascades.validate()?;
    let mut included = BTreeSet::new();
    for bytes in paks.values() {
        included.extend(falx_runtime::fileloader::mount::packaged_paths(bytes)?.into_values());
    }
    let mut scenes = BTreeMap::new();
    let mut ui_layouts = BTreeMap::new();
    let mut world_manifests = BTreeMap::new();
    for rec in registry.records.values() {
        if rec.is_builtin || (!paks.is_empty() && !included.contains(&rec.uid)) {
            continue;
        }
        match rec.kind {
            ResourceKind::Scene => {
                scenes.insert(rec.package_path.as_str().to_owned(), rec.uid);
                let manifest_uid =
                    falx_runtime::fileloader::cooked::world_manifest_uid_for_scene(rec.uid);
                if included.contains(&manifest_uid) {
                    world_manifests.insert(rec.uid, manifest_uid);
                }
            }
            ResourceKind::UiLayout => {
                ui_layouts.insert(rec.package_path.as_str().to_owned(), rec.uid);
            }
            _ => {}
        }
    }
    let streaming_budget = (!settings.streaming.budget.is_empty())
        .then(|| settings.streaming.budget.resolve_for(target.name()));
    Ok(BootManifest {
        cloud: None,
        version: BOOT_MANIFEST_VERSION,
        platform: target.name().to_owned(),
        entry_scene: manifest.entry_scene,
        shaders: "shaders.fshader".to_owned(),
        lighting_path: Some(settings.lighting_path),
        shadow_map_size: Some(settings.shadow_map_size),
        sun_cascades: settings.sun_cascades,
        max_lights: settings.max_lights,
        default_font: manifest.default_font,
        scenes,
        ui_layouts,
        paks: paks.keys().cloned().collect(),
        world_manifests,
        streaming_budget,
        name: Some(manifest.name.clone()),
        window: window.cloned(),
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
    boot_manifest_json_with_window(target, manifest, settings, None, registry, paks)
}

pub fn boot_manifest_json_with_window(
    target: Target,
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    window: Option<&falx_runtime::window::WindowConfig>,
    registry: &AssetRegistry,
    paks: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<u8>> {
    let boot = build_boot_manifest_with_window(target, manifest, settings, window, registry, paks)?;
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

/// Compiles an internal verification shader into a standalone V2 `FLXSHD02` binary library.
pub fn verification_library_v2(
    root: &Path,
    manifest_path: &str,
    target: ShaderTarget,
) -> Result<Vec<u8>> {
    let lib = falx_shader_build::build_library_v2(
        root,
        &BTreeMap::new(),
        &[ShaderCompileRequestV2::default_only(manifest_path)],
        target,
        false,
    )
    .map_err(|e| format!("verification shader '{manifest_path}' failed: {e}"))?;
    Ok(lib.encode()?)
}

/// Compiles `compute-check.shader.toml` via V2 for WebGPU verification and returns its WGSL text.
pub fn verification_compute_wgsl(root: &Path) -> Result<Vec<u8>> {
    let single = compile_single_shader_v2(
        root,
        &BTreeMap::new(),
        &ShaderCompileRequestV2::default_only("engine/internal/compute-check.shader.toml"),
        ShaderTarget::Web,
    )
    .map_err(|e| format!("compute verification shader failed: {e}"))?;
    let stage = single
        .entry
        .variants
        .first()
        .and_then(|variant| variant.stages.first())
        .ok_or("missing compute verification stage")?;
    let blob = single
        .blobs
        .get(stage.blob_index as usize)
        .ok_or("missing compute verification blob")?;
    match &blob.payload {
        StageBlobPayload::Wgsl(source) => Ok(source.as_bytes().to_vec()),
        _ => Err("expected Web WGSL blob for compute verification shader".into()),
    }
}

/// Validates `texture-check.shader.toml` via V2 and returns combined WGSL (`vertex_main` + `fragment_main`)
/// for browser GPU verification.
pub fn verification_texture_wgsl(root: &Path) -> Result<Vec<u8>> {
    let _ = compile_single_shader_v2(
        root,
        &BTreeMap::new(),
        &ShaderCompileRequestV2::default_only("engine/internal/texture-check.shader.toml"),
        ShaderTarget::Web,
    )
    .map_err(|e| format!("texture verification shader failed: {e}"))?;
    let source_path = root.join("engine/assets/shaders/internal/texture_check.wesl");
    let raw = fs::read_to_string(&source_path)?;
    let parsed = falx_shader_build::frontend::parse_surface_wesl(
        falx_runtime::fileloader::uid::builtin_uids::texture_check_shader(),
        "Texture Check",
        "engine/internal/texture_check.wesl",
        &raw,
    )
    .map_err(|e| format!("parse texture_check.wesl failed: {e}"))?;
    Ok(parsed.cleaned_wesl.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_build::project::{SceneToml, UiLayoutToml};
    use falx_runtime::{
        fileloader::mount::PakMount,
        filesystem::{MemoryFileSystem, ready},
        render::SunCascades,
    };

    #[test]
    fn sun_cascades_default_project_and_invalid_manual_publication() {
        let project = DirectoryProject::new("Cascades");
        let mut settings = RenderSettings::parse(&project.files["settings/render.toml"]).unwrap();
        assert_eq!(settings.sun_cascades, SunCascades::default());
        let boot = |settings: &RenderSettings| {
            build_boot_manifest(
                Target::Web,
                &project.manifest,
                settings,
                &project.registry,
                &BTreeMap::new(),
            )
        };
        let old = serde_json::to_value(boot(&settings).unwrap()).unwrap();
        assert_eq!(old["version"], 2);
        assert!(old.get("sun_cascades").is_none());
        for (count, distance, overlap) in [(3, 100., 0.), (1, f32::INFINITY, 0.), (4, 80., 0.6)] {
            settings.sun_cascades = SunCascades {
                count,
                distance,
                overlap,
            };
            assert!(boot(&settings).is_err());
        }
    }

    #[test]
    fn light_budget_is_published_for_all_players() {
        let project = DirectoryProject::new("LightBudget");
        for (source, expected) in [("", 32), ("max_lights = 8", 8), ("max_lights = 16", 16)] {
            let settings = RenderSettings::parse(source.as_bytes()).unwrap();
            for target in [Target::Web, Target::Dx12, Target::Vulkan, Target::Android] {
                let bytes = boot_manifest_json(
                    target,
                    &project.manifest,
                    &settings,
                    &project.registry,
                    &BTreeMap::new(),
                )
                .unwrap();
                let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(json["max_lights"], expected);
                assert_eq!(
                    BootManifest::parse_json(&bytes).unwrap().platform,
                    target.name()
                );
            }
        }
    }

    #[test]
    fn deferred_package_strips_opaque_clip_but_keeps_transparent_and_fallback_programs() {
        let project = DirectoryProject::new("DeferredVariants");
        let mut files = project.files.clone();
        let shader = builtin_uids::lit_shader();
        for (name, blend, keyword) in [
            ("opaque", "opaque", "USE_NORMAL_MAP"),
            ("mask", "mask", "USE_BASE_COLOR_MAP"),
            ("glass", "blend", "USE_TRANSMISSION"),
            ("add", "additive", "USE_EMISSIVE_MAP"),
        ] {
            let uid = AssetUid::deterministic("test", name);
            files.insert(format!("assets/{name}.material.toml"), format!(
                "schema_version = 2\nuid = '{uid}'\nshader = '{shader}'\n[render_state]\nblend = '{blend}'\n[keywords]\n{keyword} = true\n"
            ).into_bytes());
        }
        let root = crate::workspace_root();
        let store = MemoryWorkspaceStore::from_files(files);
        let registry = &project.registry;
        let release = project_shader_library_v2_from_store(
            &root,
            &store,
            registry,
            Target::Web,
            Some(LightingPath::Deferred),
        )
        .unwrap();
        let has = |lib: &ShaderLibraryV2, kw: &str, clip: bool| {
            lib.shader_by_uid(shader).unwrap().variants.iter().any(|v| {
                v.pass == "forward"
                    && v.values.get(kw) == Some(&VariantValue::Bool(true))
                    && v.values.get("USE_PLANAR_CLIP") == Some(&VariantValue::Bool(clip))
            })
        };
        assert!(!has(&release, "USE_NORMAL_MAP", true));
        assert!(!has(&release, "USE_BASE_COLOR_MAP", true));
        assert!(has(&release, "USE_NORMAL_MAP", false));
        for clip in [false, true] {
            assert!(has(&release, "USE_TRANSMISSION", clip));
            assert!(has(&release, "USE_EMISSIVE_MAP", clip));
        }
        let editor =
            project_shader_library_v2_from_store(&root, &store, registry, Target::Web, None)
                .unwrap();
        assert!(has(&editor, "USE_NORMAL_MAP", true));
        assert!(release.blobs.len() < editor.blobs.len());
        let (_, requests) = collect_project_shader_requests_v2(
            &store,
            registry,
            Target::Web,
            Some(LightingPath::Forward),
        )
        .unwrap();
        let lit = requests.iter().find(|r| r.manifest_path == LIT).unwrap();
        assert!(
            lit.variant_sets
                .iter()
                .any(|k| k.contains_key("USE_NORMAL_MAP") && k.contains_key("USE_PLANAR_CLIP"))
        );
    }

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
        preview.entities[0].put(falx_runtime::scene::components::EditorOnly {});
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
            assert!(cloud.library.shaders.is_empty());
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
            assert!(
                !mount
                    .entries()
                    .contains_key(&falx_build::pak::web_shader_library_uid()),
                "game.fpak must not duplicate player/shaders.fshader for {target:?}"
            );
        }
    }
}
