use crate::{animation_graph, volume};
use crate::ibl::companion_paths;
use crate::import_model_source;
use crate::material_v2::{
    MaterialInheritanceGraph, MaterialTomlV2, convert_v1_material_toml_to_v2,
    is_v2_material_toml, record_v2_texture_usage,
};
use crate::meta::{AssetMeta, MetaKind, SubAssetMeta, TextureMeta, TextureType};
use crate::project::{AnimationToml, MaterialToml, SceneToml, ShaderUidHeader, UiLayoutToml};
use crate::store::WorkspaceStore;
use falx_runtime::{
    fileloader::uid::{AssetIndex, AssetUid, PackagePath, ResourceKind, builtin_uids},
    foundation::{
        Error, Result,
        binary::{hex_encode, sha256},
        ensure,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod animation;

// Single-record callers without an in-memory registry can also cook from
// an uncached, read-only workspace.
pub(crate) fn store_registry(store: &dyn WorkspaceStore) -> Result<AssetRegistry> {
    if let Ok(data) = store.read_file(".falx/registry.json")
        && let Ok(index) = AssetRegistry::from_json_bytes(&data)
    {
        return Ok(index);
    }
    Ok(scan_store_with_options(store, false, false)?.0)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssetRecord {
    pub uid: AssetUid,
    pub package_path: PackagePath,
    pub kind: ResourceKind,
    pub source_file: String,
    #[serde(default)]
    pub meta_file: Option<String>,
    #[serde(default)]
    pub sub_name: Option<String>,
    #[serde(default)]
    pub sub_index: Option<u32>,
    pub source_hash: String,
    #[serde(default)]
    pub is_builtin: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AssetRegistry {
    /// Engine and Gameplay descriptors injected by the host. No executable data.
    #[serde(default, skip_serializing_if = "volume::VolumeRegistry::is_empty")]
    pub volume: volume::VolumeRegistry,
    /// Lightweight reverse lookup for validating edits in a placed source.
    /// These are authoring links, never runtime package dependencies.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub volume_scenes: BTreeMap<AssetUid, volume::SceneLinks>,
    /// Authoring-only data, separate from the downloadable geometry namespace.
    #[serde(skip)]
    pub models: BTreeMap<AssetUid, falx_runtime::scene::components::MeshDefinition>,
    #[serde(skip)]
    pub model_hashes: BTreeMap<AssetUid, String>,
    pub records: BTreeMap<AssetUid, AssetRecord>,
    pub path_to_uid: BTreeMap<String, AssetUid>,
}

impl AssetRegistry {
    pub fn model(&self, uid: AssetUid) -> Option<&falx_runtime::scene::components::MeshDefinition> {
        self.models.get(&uid)
    }

    pub fn add_model(&mut self, path: &str, bytes: &[u8]) -> Result<()> {
        let model = crate::mesh_source::parse_model(path, bytes)?;
        self.model_hashes
            .insert(model.uid, hex_encode(&sha256(bytes)));
        self.models.insert(model.uid, model);
        Ok(())
    }

    pub fn insert(&mut self, record: AssetRecord) -> Result<()> {
        if let Some(old) = self.get(record.uid)
            && (old.kind.is_volume() || record.kind.is_volume())
            && (old.source_file != record.source_file || old.kind != record.kind)
        {
            return Err(Error(format!(
                "duplicate volume UID {} in {} and {}",
                record.uid, old.source_file, record.source_file
            )));
        }
        if let Some(existing) = self.path_to_uid.get(record.package_path.as_str()) {
            ensure(
                *existing == record.uid,
                &format!(
                    "package path collision: {} already bound to {}",
                    record.package_path, existing
                ),
            )?;
        }
        if let Some(old) = self.records.insert(record.uid, record.clone())
            && old.package_path != record.package_path
        {
            self.path_to_uid.remove(old.package_path.as_str());
        }
        self.path_to_uid
            .insert(record.package_path.as_str().to_owned(), record.uid);
        Ok(())
    }

    pub fn get(&self, uid: AssetUid) -> Option<&AssetRecord> {
        self.records.get(&uid)
    }

    pub fn resolve_path(&self, path: &str) -> Option<AssetUid> {
        self.path_to_uid.get(path).copied()
    }

    pub fn to_asset_index(&self) -> Result<AssetIndex> {
        let mut idx = AssetIndex::default();
        for rec in self.records.values() {
            idx.insert(rec.package_path.clone(), rec.uid, rec.kind)?;
        }
        Ok(idx)
    }

    pub fn to_json_bytes(&self) -> Result<Vec<u8>> {
        serde_json::to_vec_pretty(self).map_err(|e| Error(format!("serialize registry.json: {e}")))
    }

    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self> {
        serde_json::from_slice(bytes).map_err(|e| Error(format!("parse registry.json: {e}")))
    }

    pub fn register_builtins(&mut self) -> Result<()> {
        for shader in builtin_uids::all_shaders() {
            self.insert(AssetRecord {
                uid: shader.uid,
                package_path: PackagePath::parse(shader.path)?,
                kind: ResourceKind::ShaderLibrary,
                source_file: shader.path.to_owned(),
                meta_file: None,
                sub_name: None,
                sub_index: None,
                source_hash: "builtin-v1".into(),
                is_builtin: true,
            })?;
        }
        let builtins = [
            (
                "/engine/materials/default",
                builtin_uids::default_material(),
                ResourceKind::Material,
            ),
            (
                "/engine/materials/default_unlit",
                builtin_uids::default_unlit_material(),
                ResourceKind::Material,
            ),
            (
                "/engine/meshes/cube",
                builtin_uids::cube_mesh(),
                ResourceKind::Mesh,
            ),
            (
                "/engine/meshes/plane",
                builtin_uids::plane_mesh(),
                ResourceKind::Mesh,
            ),
            (
                "/engine/meshes/sphere",
                builtin_uids::sphere_mesh(),
                ResourceKind::Mesh,
            ),
        ];
        for (path, uid, kind) in builtins {
            self.insert(AssetRecord {
                uid,
                package_path: PackagePath::parse(path)?,
                kind,
                source_file: path.to_owned(),
                meta_file: None,
                sub_name: None,
                sub_index: None,
                source_hash: "builtin-v1".into(),
                is_builtin: true,
            })?;
        }
        Ok(())
    }
}

fn record_texture_usage(mat: &MaterialToml, usages: &mut BTreeMap<AssetUid, TextureType>) {
    use crate::legacy_v1_toml::LegacyMapSlot as MapSlot;
    let mut record = |uid: Option<AssetUid>, usage| {
        if let Some(uid) = uid {
            // Never reduce a packed multichannel texture to its occlusion channel.
            let existing = usages.entry(uid).or_insert(usage);
            if *existing == TextureType::Grayscale {
                *existing = usage;
            }
        }
    };
    record(mat.normal_texture, TextureType::Normal);
    record(mat.metallic_roughness_texture, TextureType::Masks);
    record(mat.base_color_texture, TextureType::Color);
    record(mat.emissive_texture, TextureType::Color);
    record(mat.occlusion_texture, TextureType::Grayscale);
    if let Some(pbr) = &mat.pbr {
        for (slot, map) in &pbr.maps {
            let usage = match slot {
                MapSlot::CoatNormal => TextureType::Normal,
                MapSlot::SpecularColor | MapSlot::SheenColor => TextureType::Color,
                _ => TextureType::Masks,
            };
            record(map.texture, usage);
        }
    }
}

// Include optional companions in cache invalidation after the .hdr UID
// has been assigned. An environment without probes keeps its original key.
fn hdri_source_hash(
    mut source: String,
    hdr: &str,
    lookup: impl Fn(&str) -> Result<Option<String>>,
) -> Result<String> {
    for (path, kind) in companion_paths(hdr).into_iter().zip(["FLXIRR01", "FLXRCP01"]) {
        if let Some(hash) = lookup(&path)? {
            source = hex_encode(&sha256(format!("{source}:{kind}:{hash}").as_bytes())[..16]);
        }
    }
    Ok(source)
}

/// Scans a directory workspace (`files` map keyed by forward-slash relative path from `<ProjectRoot>`).
/// - Scans assets/ and gameplay/**/*.rs (ignoring `.falx/`, `settings/`, `project.toml`, dotfiles).
/// - Native TOML assets and `.animgraph.json` never create `.meta`.
/// - External raw sources (`.png`, `.jpg`, `.jpeg`, `.hdr`, `.glb`, `.gltf`) auto-generate `.meta` if absent.
/// - Returns `(AssetRegistry, newly_generated_meta_paths)`.
pub fn scan_workspace(
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(AssetRegistry, Vec<String>)> {
    let mut registry = AssetRegistry::default();
    let mut gameplay = volume::GameplayProfiles::default();
    registry.register_builtins()?;
    if let Some(bytes) = files.get(falx_runtime::environment::SHADER_GLOBALS_PATH) {
        let text = std::str::from_utf8(bytes)
            .map_err(|e| Error(format!("{}: {e}", falx_runtime::environment::SHADER_GLOBALS_PATH)))?;
        let cfg: falx_runtime::environment::ShaderGlobalsConfig = toml::from_str(text)
            .map_err(|e| Error(format!("{}: {e}", falx_runtime::environment::SHADER_GLOBALS_PATH)))?;
        registry.volume.register_shader_globals(&cfg)?;
    }
    let mut created_metas = Vec::new();

    let mut asset_paths: Vec<String> = files
        .keys()
        .filter(|p| {
            !p.ends_with(".meta")
                && !is_hidden_path(p)
                && (p.starts_with("assets/")
                    || (p.starts_with("gameplay/") && p.to_ascii_lowercase().ends_with(".rs")))
        })
        .cloned()
        .collect();

    // Gather usage before creating any missing texture sidecars. Explicit
    // types in existing sidecars always win, including after a move.
    asset_paths.sort_by_cached_key(|p| !p.to_ascii_lowercase().ends_with(".toml"));
    let mut usages = BTreeMap::new();
    let mut mat_graph = MaterialInheritanceGraph::with_builtins();
    let mut scanned_material_uids = Vec::new();
    for rel_path in asset_paths {
        let lower = rel_path.to_ascii_lowercase();
        if lower.ends_with(".wesl") || lower.ends_with(".bin") {
            // Shader module or binary companion referenced by its owning asset.
            continue;
        }
        let source_bytes = &files[&rel_path];
        if lower.ends_with(".mesh.toml") {
            registry.add_model(&rel_path, source_bytes)?;
            continue;
        }
        let source_hash = hex_encode(&sha256(source_bytes)[..16]);

        if lower.ends_with(".scene.toml") {
            let scene = SceneToml::parse(&rel_path, source_bytes)?;
            registry.index_volume_scene(&scene)?;
            for row in &scene.entities {
                if let Some(map) = row.read::<falx_runtime::scene::Lightmap>()? {
                    usages.insert(map.texture, TextureType::Lightmap);
                }
            }
            let pkg = source_to_package_path(&rel_path, ".scene.toml")?;
            registry.insert(AssetRecord {
                uid: scene.uid,
                package_path: pkg,
                kind: ResourceKind::Scene,
                source_file: rel_path,
                meta_file: None,
                sub_name: None,
                sub_index: None,
                source_hash,
                is_builtin: false,
            })?;
        } else if lower.ends_with(".material.toml") {
            let uid = if is_v2_material_toml(source_bytes) {
                let mat = MaterialTomlV2::parse(&rel_path, source_bytes)?;
                record_v2_texture_usage(&mat, &mut usages);
                mat_graph.insert(mat.uid, rel_path.clone(), mat.to_asset(), source_bytes);
                mat.uid
            } else {
                let mat = MaterialToml::parse(&rel_path, source_bytes)?;
                record_texture_usage(&mat, &mut usages);
                let v2 = convert_v1_material_toml_to_v2(&mat);
                mat_graph.insert(v2.uid, rel_path.clone(), v2.to_asset(), source_bytes);
                mat.uid
            };
            scanned_material_uids.push(uid);
            let pkg = source_to_package_path(&rel_path, ".material.toml")?;
            registry.insert(AssetRecord {
                uid,
                package_path: pkg,
                kind: ResourceKind::Material,
                source_file: rel_path,
                meta_file: None,
                sub_name: None,
                sub_index: None,
                source_hash,
                is_builtin: false,
            })?;
        } else if lower.ends_with(".ui.toml") {
            let ui = UiLayoutToml::parse(&rel_path, source_bytes)?;
            for node in &ui.entities {
                if let Some(falx_runtime::scene::components::Image { value: img }) = node.read()? {
                    usages.insert(img.texture, TextureType::Ui);
                }
            }
            let pkg = source_to_package_path(&rel_path, ".ui.toml")?;
            registry.insert(AssetRecord {
                uid: ui.uid,
                package_path: pkg,
                kind: ResourceKind::UiLayout,
                source_file: rel_path,
                meta_file: None,
                sub_name: None,
                sub_index: None,
                source_hash,
                is_builtin: false,
            })?;
        } else if volume::kind(&lower).is_some() {
            volume::register(&mut registry, &rel_path, source_bytes, source_hash)?;
        } else if lower.ends_with(animation_graph::EXT) {
            animation_graph::register(&mut registry, &rel_path, source_bytes, source_hash)?;
        } else if lower.ends_with(".anim.toml") {
            let anim = AnimationToml::parse(&rel_path, source_bytes)?;
            let pkg = source_to_package_path(&rel_path, ".anim.toml")?;
            registry.insert(AssetRecord {
                uid: anim.uid,
                package_path: pkg,
                kind: ResourceKind::AnimationClip,
                source_file: rel_path,
                meta_file: None,
                sub_name: None,
                sub_index: None,
                source_hash,
                is_builtin: false,
            })?;
        } else if lower.ends_with(".shader.toml") {
            let text =
                std::str::from_utf8(source_bytes).map_err(|e| Error(format!("{rel_path}: {e}")))?;
            let header: ShaderUidHeader =
                toml::from_str(text).map_err(|e| Error(format!("{rel_path}: {e}")))?;
            let pkg = source_to_package_path(&rel_path, ".shader.toml")?;
            let uid = header
                .uid
                .unwrap_or_else(|| AssetUid::deterministic("falx.shader", pkg.as_str()));
            registry.insert(AssetRecord {
                uid,
                package_path: pkg,
                kind: ResourceKind::ShaderLibrary,
                source_file: rel_path,
                meta_file: None,
                sub_name: None,
                sub_index: None,
                source_hash,
                is_builtin: false,
            })?;
        } else if let Some((ext, meta_kind)) = classify_external_source(&lower) {
            let pkg = source_to_package_path(&rel_path, ext)?;
            let meta_path = format!("{rel_path}.meta");
            let source_hash = if ext == ".gltf" {
                animation::source_hash(&rel_path, source_hash, source_bytes, |path| {
                    files
                        .get(path)
                        .map(|bytes| hex_encode(&sha256(bytes)[..16]))
                        .ok_or_else(|| Error(format!("missing external glTF resource {path}")))
                })?
            } else {
                source_hash
            };
            if meta_kind == MetaKind::Behavior {
                gameplay.scan(&rel_path, source_bytes)?;
                if !files.contains_key(&meta_path)
                    && !std::str::from_utf8(source_bytes).ok().is_some_and(is_behavior_entrypoint)
                {
                    continue;
                }
            }
            let meta = if let Some(meta_bytes) = files.get(&meta_path) {
                let mut meta = AssetMeta::parse(&meta_path, meta_bytes)?;
                if refresh_model(&mut meta, &meta_path, &source_hash, || {
                    import_model_source(&rel_path, source_bytes, 1.0, true, &|path| {
                        files.get(path).cloned()
                    })
                })? {
                    files.insert(meta_path.clone(), meta.to_toml_bytes()?);
                }
                meta
            } else {
                let uid =
                    AssetUid::deterministic("falx.asset", &format!("{rel_path}:{source_hash}"));
                let generated = match meta_kind {
                    MetaKind::Texture => {
                        let mut meta = AssetMeta::new_texture(uid, &rel_path);
                        if let Some(&usage) = usages.get(&uid) {
                            meta.texture = Some(TextureMeta::for_type(usage));
                        }
                        meta
                    }
                    MetaKind::Hdri => AssetMeta::new_hdri(uid),
                    MetaKind::Behavior => AssetMeta::new_behavior(uid),
                    MetaKind::Font => AssetMeta::new_font(uid),
                    MetaKind::Model => {
                        let imported =
                            import_model_source(&rel_path, source_bytes, 1.0, true, &|ext_path| {
                                files.get(ext_path).cloned()
                            })?;
                        let mut meta = AssetMeta::new_model(uid, vec![]);
                        update_model_meta(&mut meta, imported, &source_hash)?;
                        meta
                    }
                };
                files.insert(meta_path.clone(), generated.to_toml_bytes()?);
                created_metas.push(meta_path.clone());
                generated
            };

            match meta.kind {
                MetaKind::Texture => {
                    registry.insert(AssetRecord {
                        uid: meta.uid,
                        package_path: pkg,
                        kind: ResourceKind::Texture,
                        source_file: rel_path,
                        meta_file: Some(meta_path),
                        sub_name: None,
                        sub_index: None,
                        source_hash,
                        is_builtin: false,
                    })?;
                }
                MetaKind::Hdri => {
                    let source_hash = hdri_source_hash(source_hash, &rel_path, |path| {
                        Ok(files.get(path).map(|bytes| hex_encode(&sha256(bytes)[..16])))
                    })?;
                    registry.insert(AssetRecord {
                        uid: meta.uid,
                        package_path: pkg,
                        kind: ResourceKind::Ibl,
                        source_file: rel_path,
                        meta_file: Some(meta_path),
                        sub_name: None,
                        sub_index: None,
                        source_hash,
                        is_builtin: false,
                    })?;
                }
                MetaKind::Behavior => {
                    registry.insert(AssetRecord {
                        uid: meta.uid,
                        package_path: pkg,
                        kind: ResourceKind::Behavior,
                        source_file: rel_path,
                        meta_file: Some(meta_path),
                        sub_name: None,
                        sub_index: None,
                        source_hash,
                        is_builtin: false,
                    })?;
                }
                MetaKind::Font => {
                    registry.insert(AssetRecord {
                        uid: meta.uid,
                        package_path: pkg,
                        kind: ResourceKind::Font,
                        source_file: rel_path,
                        meta_file: Some(meta_path),
                        sub_name: None,
                        sub_index: None,
                        source_hash,
                        is_builtin: false,
                    })?;
                }
                MetaKind::Model => animation::register_model(
                    &mut registry,
                    &meta,
                    pkg,
                    rel_path,
                    meta_path,
                    source_hash,
                )?,
            }
        }
    }

    for uid in scanned_material_uids {
        if let Ok(eff_hash) = mat_graph.effective_source_hash(uid)
            && let Some(rec) = registry.records.get_mut(&uid)
        {
            rec.source_hash = eff_hash;
        }
    }

    registry.volume = gameplay.manifest()?.registry;
    Ok((registry, created_metas))
}

/// Scans an on-demand `WorkspaceStore` (such as `DiskWorkspaceStore`) without loading heavy
/// external binary files into RAM. Streaming SHA-256 hashes every asset, auto-generates missing
/// `.meta` files (with empty `platforms`), and writes `.falx/registry.json`.
pub fn scan_store(store: &dyn WorkspaceStore) -> Result<(AssetRegistry, Vec<String>)> {
    scan_store_with_options(store, true, true)
}

/// Variant of `scan_store` that allows read-only mounts to scan without mutating `assets/*.meta`.
pub fn scan_store_with_options(
    store: &dyn WorkspaceStore,
    write_missing_meta: bool,
    write_registry: bool,
) -> Result<(AssetRegistry, Vec<String>)> {
    let mut registry = AssetRegistry::default();
    let mut gameplay = volume::GameplayProfiles::default();
    registry.register_builtins()?;
    if let Ok(bytes) = store.read_file(falx_runtime::environment::SHADER_GLOBALS_PATH) {
        let text = std::str::from_utf8(&bytes)
            .map_err(|e| Error(format!("{}: {e}", falx_runtime::environment::SHADER_GLOBALS_PATH)))?;
        let cfg: falx_runtime::environment::ShaderGlobalsConfig = toml::from_str(text)
            .map_err(|e| Error(format!("{}: {e}", falx_runtime::environment::SHADER_GLOBALS_PATH)))?;
        registry.volume.register_shader_globals(&cfg)?;
    }
    let mut created_metas = Vec::new();

    let mut asset_paths: Vec<String> = store
        .list_files()?
        .into_iter()
        .filter(|p| {
            !p.ends_with(".meta")
                && !is_hidden_path(p)
                && (p.starts_with("assets/")
                    || (p.starts_with("gameplay/") && p.to_ascii_lowercase().ends_with(".rs")))
        })
        .collect();

    // Gather material/lightmap slot usage before creating any missing texture sidecars.
    asset_paths.sort_by_cached_key(|p| !p.to_ascii_lowercase().ends_with(".toml"));
    let mut usages = BTreeMap::new();
    let mut mat_graph = MaterialInheritanceGraph::with_builtins();
    let mut scanned_material_uids = Vec::new();
    for rel_path in asset_paths {
        let lower = rel_path.to_ascii_lowercase();
        if lower.ends_with(".wesl") || lower.ends_with(".bin") {
            continue;
        }
        if lower.ends_with(".mesh.toml") {
            registry.add_model(&rel_path, &store.read_file(&rel_path)?)?;
            continue;
        }
        let source_hash = store.file_hash_prefix(&rel_path)?;

        if lower.ends_with(".scene.toml") {
            let source_bytes = store.read_file(&rel_path)?;
            let scene = SceneToml::parse(&rel_path, &source_bytes)?;
            registry.index_volume_scene(&scene)?;
            for row in &scene.entities {
                if let Some(map) = row.read::<falx_runtime::scene::Lightmap>()? {
                    usages.insert(map.texture, TextureType::Lightmap);
                }
            }
            let pkg = source_to_package_path(&rel_path, ".scene.toml")?;
            registry.insert(AssetRecord {
                uid: scene.uid,
                package_path: pkg,
                kind: ResourceKind::Scene,
                source_file: rel_path,
                meta_file: None,
                sub_name: None,
                sub_index: None,
                source_hash,
                is_builtin: false,
            })?;
        } else if lower.ends_with(".material.toml") {
            let source_bytes = store.read_file(&rel_path)?;
            let uid = if is_v2_material_toml(&source_bytes) {
                let mat = MaterialTomlV2::parse(&rel_path, &source_bytes)?;
                record_v2_texture_usage(&mat, &mut usages);
                mat_graph.insert(mat.uid, rel_path.clone(), mat.to_asset(), &source_bytes);
                mat.uid
            } else {
                let mat = MaterialToml::parse(&rel_path, &source_bytes)?;
                record_texture_usage(&mat, &mut usages);
                let v2 = convert_v1_material_toml_to_v2(&mat);
                mat_graph.insert(v2.uid, rel_path.clone(), v2.to_asset(), &source_bytes);
                mat.uid
            };
            scanned_material_uids.push(uid);
            let pkg = source_to_package_path(&rel_path, ".material.toml")?;
            registry.insert(AssetRecord {
                uid,
                package_path: pkg,
                kind: ResourceKind::Material,
                source_file: rel_path,
                meta_file: None,
                sub_name: None,
                sub_index: None,
                source_hash,
                is_builtin: false,
            })?;
        } else if lower.ends_with(".ui.toml") {
            let source_bytes = store.read_file(&rel_path)?;
            let ui = UiLayoutToml::parse(&rel_path, &source_bytes)?;
            for node in &ui.entities {
                if let Some(falx_runtime::scene::components::Image { value: img }) = node.read()? {
                    usages.insert(img.texture, TextureType::Ui);
                }
            }
            let pkg = source_to_package_path(&rel_path, ".ui.toml")?;
            registry.insert(AssetRecord {
                uid: ui.uid,
                package_path: pkg,
                kind: ResourceKind::UiLayout,
                source_file: rel_path,
                meta_file: None,
                sub_name: None,
                sub_index: None,
                source_hash,
                is_builtin: false,
            })?;
        } else if volume::kind(&lower).is_some() {
            volume::register(
                &mut registry,
                &rel_path,
                &store.read_file(&rel_path)?,
                source_hash,
            )?;
        } else if lower.ends_with(animation_graph::EXT) {
            animation_graph::register(
                &mut registry,
                &rel_path,
                &store.read_file(&rel_path)?,
                source_hash,
            )?;
        } else if lower.ends_with(".anim.toml") {
            let source_bytes = store.read_file(&rel_path)?;
            let anim = AnimationToml::parse(&rel_path, &source_bytes)?;
            let pkg = source_to_package_path(&rel_path, ".anim.toml")?;
            registry.insert(AssetRecord {
                uid: anim.uid,
                package_path: pkg,
                kind: ResourceKind::AnimationClip,
                source_file: rel_path,
                meta_file: None,
                sub_name: None,
                sub_index: None,
                source_hash,
                is_builtin: false,
            })?;
        } else if lower.ends_with(".shader.toml") {
            let source_bytes = store.read_file(&rel_path)?;
            let text = std::str::from_utf8(&source_bytes)
                .map_err(|e| Error(format!("{rel_path}: {e}")))?;
            let header: ShaderUidHeader =
                toml::from_str(text).map_err(|e| Error(format!("{rel_path}: {e}")))?;
            let pkg = source_to_package_path(&rel_path, ".shader.toml")?;
            let uid = header
                .uid
                .unwrap_or_else(|| AssetUid::deterministic("falx.shader", pkg.as_str()));
            registry.insert(AssetRecord {
                uid,
                package_path: pkg,
                kind: ResourceKind::ShaderLibrary,
                source_file: rel_path,
                meta_file: None,
                sub_name: None,
                sub_index: None,
                source_hash,
                is_builtin: false,
            })?;
        } else if let Some((ext, meta_kind)) = classify_external_source(&lower) {
            let pkg = source_to_package_path(&rel_path, ext)?;
            let meta_path = format!("{rel_path}.meta");
            let source_hash = if ext == ".gltf" {
                animation::source_hash(
                    &rel_path,
                    source_hash,
                    &store.read_file(&rel_path)?,
                    |path| store.file_hash_prefix(path),
                )?
            } else {
                source_hash
            };
            if meta_kind == MetaKind::Behavior {
                let source_bytes = store.read_file(&rel_path)?;
                gameplay.scan(&rel_path, &source_bytes)?;
                if !store.exists(&meta_path)
                    && !std::str::from_utf8(&source_bytes).ok().is_some_and(is_behavior_entrypoint)
                {
                    continue;
                }
            }
            let meta = if store.exists(&meta_path) {
                let meta_bytes = store.read_file(&meta_path)?;
                let mut meta = AssetMeta::parse(&meta_path, &meta_bytes)?;
                if refresh_model(&mut meta, &meta_path, &source_hash, || {
                    let bytes = store.read_file(&rel_path)?;
                    import_model_source(&rel_path, &bytes, 1.0, true, &|path| {
                        store.read_file(path).ok()
                    })
                })? && write_missing_meta
                {
                    store.write_file_atomic(&meta_path, &meta.to_toml_bytes()?)?;
                }
                meta
            } else {
                let uid =
                    AssetUid::deterministic("falx.asset", &format!("{rel_path}:{source_hash}"));
                let generated = match meta_kind {
                    MetaKind::Texture => {
                        let mut meta = AssetMeta::new_texture(uid, &rel_path);
                        if let Some(&usage) = usages.get(&uid) {
                            meta.texture = Some(TextureMeta::for_type(usage));
                        }
                        meta
                    }
                    MetaKind::Hdri => AssetMeta::new_hdri(uid),
                    MetaKind::Behavior => AssetMeta::new_behavior(uid),
                    MetaKind::Font => AssetMeta::new_font(uid),
                    MetaKind::Model => {
                        let source_bytes = store.read_file(&rel_path)?;
                        let imported =
                            import_model_source(&rel_path, &source_bytes, 1.0, true, &|ext_path| {
                                store.read_file(ext_path).ok()
                            })?;
                        let mut meta = AssetMeta::new_model(uid, vec![]);
                        update_model_meta(&mut meta, imported, &source_hash)?;
                        meta
                    }
                };
                if write_missing_meta {
                    store.write_file_atomic(&meta_path, &generated.to_toml_bytes()?)?;
                }
                created_metas.push(meta_path.clone());
                generated
            };

            match meta.kind {
                MetaKind::Texture => {
                    registry.insert(AssetRecord {
                        uid: meta.uid,
                        package_path: pkg,
                        kind: ResourceKind::Texture,
                        source_file: rel_path,
                        meta_file: Some(meta_path),
                        sub_name: None,
                        sub_index: None,
                        source_hash,
                        is_builtin: false,
                    })?;
                }
                MetaKind::Hdri => {
                    let source_hash = hdri_source_hash(source_hash, &rel_path, |path| {
                        store.exists(path).then(|| store.file_hash_prefix(path)).transpose()
                    })?;
                    registry.insert(AssetRecord {
                        uid: meta.uid,
                        package_path: pkg,
                        kind: ResourceKind::Ibl,
                        source_file: rel_path,
                        meta_file: Some(meta_path),
                        sub_name: None,
                        sub_index: None,
                        source_hash,
                        is_builtin: false,
                    })?;
                }
                MetaKind::Behavior => {
                    registry.insert(AssetRecord {
                        uid: meta.uid,
                        package_path: pkg,
                        kind: ResourceKind::Behavior,
                        source_file: rel_path,
                        meta_file: Some(meta_path),
                        sub_name: None,
                        sub_index: None,
                        source_hash,
                        is_builtin: false,
                    })?;
                }
                MetaKind::Font => {
                    registry.insert(AssetRecord {
                        uid: meta.uid,
                        package_path: pkg,
                        kind: ResourceKind::Font,
                        source_file: rel_path,
                        meta_file: Some(meta_path),
                        sub_name: None,
                        sub_index: None,
                        source_hash,
                        is_builtin: false,
                    })?;
                }
                MetaKind::Model => animation::register_model(
                    &mut registry,
                    &meta,
                    pkg,
                    rel_path,
                    meta_path,
                    source_hash,
                )?,
            }
        }
    }

    for uid in scanned_material_uids {
        if let Ok(eff_hash) = mat_graph.effective_source_hash(uid)
            && let Some(rec) = registry.records.get_mut(&uid)
        {
            rec.source_hash = eff_hash;
        }
    }

    registry.volume = gameplay.manifest()?.registry;
    if write_registry {
        store.write_file_atomic(".falx/registry.json", &registry.to_json_bytes()?)?;
    }
    Ok((registry, created_metas))
}

/// Finds all authoring files in `store` referencing `target_uid` without reading binary assets.
pub fn find_referencers_in_store(
    store: &dyn WorkspaceStore,
    target_uid: AssetUid,
) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for path in store.list_files()? {
        if !path.starts_with("assets/") && path != "project.toml" {
            continue;
        }
        let lower = path.to_ascii_lowercase();
        let matched = if path == "project.toml" {
            store
                .read_file(&path)
                .ok()
                .and_then(|b| crate::project::ProjectManifest::parse(&b).ok())
                .is_some_and(|m| m.referenced_uids().contains(&target_uid))
        } else if volume::kind(&lower).is_some() {
            store
                .read_file(&path)
                .is_ok_and(|data| volume::references(&path, &data, target_uid))
        } else if lower.ends_with(animation_graph::EXT) {
            store
                .read_file(&path)
                .is_ok_and(|data| animation_graph::references(&path, &data, target_uid))
        } else if lower.ends_with(".mesh.toml") {
            store.read_file(&path).is_ok_and(|data| {
                crate::mesh_source::parse_model(&path, &data).is_ok_and(|model| {
                    crate::mesh_source::references(&model).any(|id| id == target_uid)
                })
            })
        } else if lower.ends_with(".scene.toml") {
            store
                .read_file(&path)
                .ok()
                .and_then(|b| SceneToml::parse(&path, &b).ok())
                .is_some_and(|s| s.referenced_uids().contains(&target_uid))
        } else if lower.ends_with(".ui.toml") {
            store
                .read_file(&path)
                .ok()
                .and_then(|b| UiLayoutToml::parse(&path, &b).ok())
                .is_some_and(|u| u.referenced_uids().contains(&target_uid))
        } else if lower.ends_with(".material.toml") {
            store.read_file(&path).ok().is_some_and(|b| {
                if is_v2_material_toml(&b) {
                    MaterialTomlV2::parse(&path, &b)
                        .is_ok_and(|m| m.referenced_uids().contains(&target_uid))
                } else {
                    MaterialToml::parse(&path, &b)
                        .is_ok_and(|m| m.referenced_uids().contains(&target_uid))
                }
            })
        } else if lower.ends_with(".meta") {
            store
                .read_file(&path)
                .ok()
                .and_then(|b| AssetMeta::parse(&path, &b).ok())
                .is_some_and(|m| m.model.as_ref().is_some_and(|mm| mm.references(target_uid)))
        } else {
            false
        };
        if matched {
            out.push(path);
        }
    }
    Ok(out)
}

/// Finds all authoring files in `files` that reference `target_uid` (for safe delete warnings).
pub fn find_referencers(files: &BTreeMap<String, Vec<u8>>, target_uid: AssetUid) -> Vec<String> {
    let mut out = Vec::new();
    for (path, bytes) in files {
        if !path.starts_with("assets/") && path != "project.toml" {
            continue;
        }
        let lower = path.to_ascii_lowercase();
        let matched = if path == "project.toml" {
            crate::project::ProjectManifest::parse(bytes)
                .is_ok_and(|m| m.referenced_uids().contains(&target_uid))
        } else if volume::kind(&lower).is_some() {
            volume::references(path, bytes, target_uid)
        } else if lower.ends_with(animation_graph::EXT) {
            animation_graph::references(path, bytes, target_uid)
        } else if lower.ends_with(".mesh.toml") {
            crate::mesh_source::parse_model(path, bytes).is_ok_and(|model| {
                crate::mesh_source::references(&model).any(|id| id == target_uid)
            })
        } else if lower.ends_with(".scene.toml") {
            SceneToml::parse(path, bytes).is_ok_and(|s| s.referenced_uids().contains(&target_uid))
        } else if lower.ends_with(".ui.toml") {
            UiLayoutToml::parse(path, bytes)
                .is_ok_and(|u| u.referenced_uids().contains(&target_uid))
        } else if lower.ends_with(".material.toml") {
            if is_v2_material_toml(bytes) {
                MaterialTomlV2::parse(path, bytes)
                    .is_ok_and(|m| m.referenced_uids().contains(&target_uid))
            } else {
                MaterialToml::parse(path, bytes)
                    .is_ok_and(|m| m.referenced_uids().contains(&target_uid))
            }
        } else if lower.ends_with(".meta") {
            AssetMeta::parse(path, bytes)
                .is_ok_and(|m| m.model.as_ref().is_some_and(|mm| mm.references(target_uid)))
        } else {
            false
        };
        if matched {
            out.push(path.clone());
        }
    }
    out
}

// Legacy animated sidecars have no revision, so verify their clip mapping even
// on the first scan. Avoid rewriting tracked sidecars for an unchanged layout.
fn refresh_model(
    meta: &mut AssetMeta,
    path: &str,
    hash: &str,
    load: impl FnOnce() -> Result<crate::import_gltf::ImportedGltf>,
) -> Result<bool> {
    let Some(model) = &meta.model else {
        return Ok(false);
    };
    let legacy = model.info_source_hash.is_none();
    if model.info_source_hash.as_deref() == Some(hash)
        || legacy
            && !model
                .sub_assets
                .iter()
                .any(|s| s.kind == ResourceKind::AnimationClip)
    {
        return Ok(false);
    }
    let mut updated = meta.clone();
    update_model_meta(&mut updated, load()?, hash).map_err(|e| Error(format!("{path}: {e}")))?;
    if legacy
        && updated
            .model
            .as_ref()
            .is_some_and(|m| m.sub_assets == model.sub_assets)
    {
        return Ok(false);
    }
    *meta = updated;
    Ok(true)
}

pub fn update_model_meta(
    meta: &mut AssetMeta,
    imported: crate::import_gltf::ImportedGltf,
    hash: &str,
) -> Result<()> {
    ensure(
        !imported.meshes.is_empty() || !imported.animation_names.is_empty(),
        "model has no meshes or TRS animations",
    )?;
    let model = meta
        .model
        .as_mut()
        .ok_or_else(|| Error("missing [model] section".into()))?;
    let mut subs = build_model_sub_assets(meta.uid, &imported);
    let old: BTreeMap<_, _> = model
        .sub_assets
        .iter()
        .map(|s| (s.sub_name.as_str(), s))
        .collect();
    for sub in subs
        .iter_mut()
        .filter(|s| s.kind != ResourceKind::AnimationClip)
    {
        if let Some(prev) = old
            .get(sub.sub_name.as_str())
            .filter(|p| p.kind == sub.kind)
        {
            sub.uid = prev.uid;
            sub.extracted_to = prev.extracted_to;
        }
    }
    animation::reconcile(meta.uid, model, &imported, &mut subs)?;
    model.sub_assets = subs;
    model.info = Some(imported.info);
    model.info_source_hash = Some(hash.to_owned());
    Ok(())
}

fn build_model_sub_assets(
    model_uid: AssetUid,
    imported: &crate::import_gltf::ImportedGltf,
) -> Vec<SubAssetMeta> {
    let mut subs = Vec::new();
    let mut used_names = BTreeSet::new();
    let mut unique = |base: &str| -> String {
        if used_names.insert(base.to_owned()) {
            return base.to_owned();
        }
        for n in 1..1000 {
            let cand = format!("{base}_{n}");
            if used_names.insert(cand.clone()) {
                return cand;
            }
        }
        format!("{base}_x")
    };
    let ns = model_uid.to_canonical();
    for (i, mesh) in imported.meshes.iter().enumerate() {
        let sub_name = unique(&mesh.name);
        subs.push(SubAssetMeta {
            uid: AssetUid::deterministic(&ns, &format!("mesh:{i}:{sub_name}")),
            sub_name,
            kind: ResourceKind::Mesh,
            source_index: i as u32,
            extracted_to: None,
        });
    }
    for (i, mat) in imported.materials.iter().enumerate() {
        let sub_name = unique(&mat.name);
        subs.push(SubAssetMeta {
            uid: AssetUid::deterministic(&ns, &format!("mat:{i}:{sub_name}")),
            sub_name,
            kind: ResourceKind::Material,
            source_index: i as u32,
            extracted_to: None,
        });
    }
    for (i, img) in imported.images.iter().enumerate() {
        let sub_name = unique(&img.name);
        subs.push(SubAssetMeta {
            uid: AssetUid::deterministic(&ns, &format!("tex:{i}:{sub_name}")),
            sub_name,
            kind: ResourceKind::Texture,
            source_index: i as u32,
            extracted_to: None,
        });
    }
    for (i, anim) in imported.animation_names.iter().enumerate() {
        let sub_name = unique(anim);
        subs.push(SubAssetMeta {
            uid: AssetUid::deterministic(&ns, &format!("anim:{i}:{sub_name}")),
            sub_name,
            kind: ResourceKind::AnimationClip,
            source_index: i as u32,
            extracted_to: None,
        });
    }
    subs
}

pub fn classify_external_source(lower_path: &str) -> Option<(&'static str, MetaKind)> {
    if lower_path.ends_with(".png") {
        Some((".png", MetaKind::Texture))
    } else if lower_path.ends_with(".jpg") {
        Some((".jpg", MetaKind::Texture))
    } else if lower_path.ends_with(".jpeg") {
        Some((".jpeg", MetaKind::Texture))
    } else if lower_path.ends_with(".hdr") {
        Some((".hdr", MetaKind::Hdri))
    } else if lower_path.ends_with(".glb") {
        Some((".glb", MetaKind::Model))
    } else if lower_path.ends_with(".gltf") {
        Some((".gltf", MetaKind::Model))
    } else if lower_path.ends_with(".fbx") {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Some((".fbx", MetaKind::Model))
        }
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
    } else if lower_path.starts_with("gameplay/") && lower_path.ends_with(".rs") {
        Some((".rs", MetaKind::Behavior))
    } else if lower_path.ends_with(".ttf") {
        Some((".ttf", MetaKind::Font))
    } else if lower_path.ends_with(".otf") {
        Some((".otf", MetaKind::Font))
    } else {
        None
    }
}

pub fn source_to_package_path(rel_path: &str, suffix: &str) -> Result<PackagePath> {
    let stripped = rel_path
        .strip_suffix(suffix)
        .ok_or_else(|| Error(format!("path {rel_path} missing suffix {suffix}")))?;
    PackagePath::parse(&format!("/{stripped}"))
}

fn is_hidden_path(path: &str) -> bool {
    path.split('/').any(|seg| seg.starts_with('.'))
}

/// Detects whether a Rust source file under `gameplay/` is a behavior entrypoint
/// (`impl ... GameplayHost for Behavior` outside comments/strings, or an explicit
/// `// @behavior` line comment directive). Helper modules under `gameplay/` return `false`.
pub fn is_behavior_entrypoint(source: &str) -> bool {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Token<'a> {
        Ident(&'a str),
        ColonColon,
        Punct(char),
    }

    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut tokens: Vec<Token<'_>> = Vec::new();

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comment: check for explicit `// @behavior` directive.
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let start = i + 2;
            i = start;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            let body = source[start..i].trim();
            if body == "@behavior"
                || body.starts_with("@behavior ")
                || body.starts_with("@behavior\t")
                || body.starts_with("@behavior:")
            {
                return true;
            }
            continue;
        }
        // Nested block comment `/* ... */`.
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let mut depth = 1usize;
            i += 2;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // String literal `"..."`.
        if b == b'"' {
            i = skip_quoted_string(bytes, i + 1);
            continue;
        }
        // Character literal vs lifetime `'a`.
        if b == b'\'' {
            if bytes.get(i + 1) == Some(&b'\\') {
                i += 2;
                if i < len {
                    i += 1;
                }
                while i < len && bytes[i] != b'\'' && bytes[i] != b'\n' {
                    i += 1;
                }
                if i < len && bytes[i] == b'\'' {
                    i += 1;
                }
                continue;
            }
            if let Some(ch) = source[i + 1..].chars().next()
                && ch != '\''
                && ch != '\n'
                && bytes.get(i + 1 + ch.len_utf8()) == Some(&b'\'')
            {
                i = i + 1 + ch.len_utf8() + 1;
                continue;
            }
            tokens.push(Token::Punct('\''));
            i += 1;
            continue;
        }
        // Identifier or string prefix (`r#"..."#`, `br#"..."#`, `cr#"..."#`, `b"..."`, `c"..."`, `b'x'`).
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &source[start..i];
            if matches!(ident, "r" | "br" | "cr") {
                let mut hashes = 0usize;
                while bytes.get(i + hashes) == Some(&b'#') {
                    hashes += 1;
                }
                if bytes.get(i + hashes) == Some(&b'"') {
                    i = skip_raw_string(bytes, i + hashes + 1, hashes);
                    continue;
                }
            } else if matches!(ident, "b" | "c") && bytes.get(i) == Some(&b'"') {
                i = skip_quoted_string(bytes, i + 1);
                continue;
            } else if ident == "b" && bytes.get(i) == Some(&b'\'') {
                i += 1;
                if bytes.get(i) == Some(&b'\\') {
                    i += 2;
                }
                while i < len && bytes[i] != b'\'' && bytes[i] != b'\n' {
                    i += 1;
                }
                if i < len && bytes[i] == b'\'' {
                    i += 1;
                }
                continue;
            }
            tokens.push(Token::Ident(ident));
            continue;
        }
        // `::` path separator.
        if b == b':' && bytes.get(i + 1) == Some(&b':') {
            tokens.push(Token::ColonColon);
            i += 2;
            continue;
        }
        if b.is_ascii() {
            tokens.push(Token::Punct(b as char));
            i += 1;
        } else {
            let ch = source[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
    }

    fn skip_quoted_string(bytes: &[u8], mut i: usize) -> usize {
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                i = (i + 2).min(bytes.len());
            } else if bytes[i] == b'"' {
                return i + 1;
            } else {
                i += 1;
            }
        }
        i
    }

    fn skip_raw_string(bytes: &[u8], mut i: usize, hashes: usize) -> usize {
        while i < bytes.len() {
            if bytes[i] == b'"' {
                let mut matched = 0usize;
                while matched < hashes && bytes.get(i + 1 + matched) == Some(&b'#') {
                    matched += 1;
                }
                if matched == hashes {
                    return i + 1 + hashes;
                }
            }
            i += 1;
        }
        i
    }

    fn skip_angle_brackets(tokens: &[Token<'_>], mut p: usize) -> usize {
        if tokens.get(p) != Some(&Token::Punct('<')) {
            return p;
        }
        let mut depth = 0usize;
        while p < tokens.len() {
            match tokens[p] {
                Token::Punct('<') => depth += 1,
                Token::Punct('>') => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return p + 1;
                    }
                }
                _ => {}
            }
            p += 1;
        }
        p
    }

    for idx in 0..tokens.len() {
        if tokens[idx] != Token::Ident("impl") {
            continue;
        }
        let mut p = idx + 1;
        if tokens.get(p) == Some(&Token::Punct('<')) {
            p = skip_angle_brackets(&tokens, p);
        }
        // Parse trait path before `for`.
        let mut last_trait_ident = None;
        while p < tokens.len() {
            match tokens[p] {
                Token::Ident("for") => break,
                Token::Ident(name) => {
                    last_trait_ident = Some(name);
                    p += 1;
                }
                Token::ColonColon => p += 1,
                Token::Punct('<') => p = skip_angle_brackets(&tokens, p),
                _ => break,
            }
        }
        if last_trait_ident != Some("GameplayHost") || tokens.get(p) != Some(&Token::Ident("for")) {
            continue;
        }
        p += 1;
        // Parse target type path (`Behavior`, `self::Behavior`, `crate::...::Behavior`).
        let mut last_type_ident = None;
        while p < tokens.len() {
            match tokens[p] {
                Token::Ident("where") => break,
                Token::Ident(name) => {
                    last_type_ident = Some(name);
                    p += 1;
                }
                Token::ColonColon => p += 1,
                _ => break,
            }
        }
        if last_type_ident == Some("Behavior")
            && matches!(
                tokens.get(p),
                Some(Token::Punct('{') | Token::Punct('<') | Token::Ident("where"))
            )
        {
            return true;
        }
    }
    false
}
