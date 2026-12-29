use crate::project::DirectoryProject;
use falx_build::{
    compress::decompress_to_rgba8,
    cook::LazyCooker,
    ibl::companion_paths,
    import_gltf::import_gltf,
    material_v2::{
        MATERIAL_TOML_SCHEMA_V2, MaterialInheritanceGraph, MaterialTomlV2,
        convert_v1_material_toml_to_v2, is_v2_material_toml,
    },
    mesh_source::{model_path, refresh_definitions},
    meta::{AssetMeta, CookPlatform, MetaKind, TextureMeta, TextureType},
    project::{AnimationToml, MaterialToml, SceneToml},
    registry::{AssetRecord, find_referencers, source_to_package_path},
    store::MemoryWorkspaceStore,
};
use falx_runtime::{
    fileloader::{
        cooked::{CookedAsset, CookedPixelFormat, TextureAsset},
        material_v2::{
            MaterialRenderState, MaterialRenderStateOverrides, ParamValue, ResolvedMaterialV2,
        },
        uid::{AssetUid, ResourceKind, builtin_uids},
    },
    filesystem::validate_path,
    foundation::{
        Error, Result,
        binary::{hex_encode, sha256},
        ensure,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TextureInspection {
    pub uid: AssetUid,
    pub package_path: String,
    pub source_file: String,
    pub width: u32,
    pub height: u32,
    pub mip_count: usize,
    pub cooked_format: CookedPixelFormat,
    pub effective_format: CookedPixelFormat,
    pub is_override: bool,
    pub platform_defaults: BTreeMap<String, CookedPixelFormat>,
    pub compressed_bytes: usize,
    pub meta: TextureMeta,
    pub preview_mip: usize,
    pub preview_width: u32,
    pub preview_height: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preview_rgba: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelSubAssetInfo {
    pub sub_name: String,
    pub package_path: String,
    pub uid: AssetUid,
    pub kind: ResourceKind,
    pub source_index: u32,
    pub extracted_to: Option<AssetUid>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelSlotInfo {
    pub slot_id: String,
    pub slot_key: String,
    pub mesh_name: String,
    pub submesh_name: String,
    pub current_material: Option<AssetUid>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelInspection {
    pub binding_error: Option<String>,
    pub active_variant: Option<usize>,
    pub uid: AssetUid,
    pub package_path: String,
    pub source_file: String,
    pub vertex_count: usize,
    pub triangle_count: usize,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
    pub sub_assets: Vec<ModelSubAssetInfo>,
    pub material_slots: Vec<ModelSlotInfo>,
    pub animations: Vec<(String, AssetUid, f32)>,
    pub info: falx_build::meta::ModelInfo,
}

/// Imports an external raw file (`.glb`/`.gltf`/`.png`/`.jpg`/`.hdr`) into `assets/<folder>/<filename>`,
/// generates its `.meta`, and registers it (plus sub-assets) in `AssetRegistry`.
pub fn import_external_asset(
    project: &mut DirectoryProject,
    folder: &str,
    filename: &str,
    bytes: Vec<u8>,
) -> Result<AssetUid> {
    let clean_folder = folder.trim_matches('/');
    let rel = if clean_folder.is_empty() || clean_folder == "assets" {
        format!("assets/{filename}")
    } else if clean_folder.starts_with("assets/") {
        format!("{clean_folder}/{filename}")
    } else {
        format!("assets/{clean_folder}/{filename}")
    };
    validate_path(&rel)?;
    project.files.insert(rel.clone(), bytes);
    project.rescan()?;
    // A glTF exposes a root mesh and individually draggable mesh sub-assets.
    // Material/animation records sharing the source do not own model files.
    if !model_uids(project, &rel).is_empty() {
        refresh_models(project, &rel, None)?;
    }
    project
        .registry
        .records
        .values()
        .find(|r| r.source_file == rel && r.sub_name.is_none())
        .map(|r| r.uid)
        .ok_or_else(|| {
            Error(format!(
                "imported file {rel} was not recognized as an asset"
            ))
        })
}

fn model_uids(project: &DirectoryProject, source: &str) -> Vec<AssetUid> {
    project
        .registry
        .records
        .values()
        .filter(|rec| rec.source_file == source && rec.kind == ResourceKind::Mesh)
        .map(|rec| rec.uid)
        .collect()
}

fn refresh_models(
    project: &mut DirectoryProject,
    source: &str,
    previous: Option<&[u8]>,
) -> Result<()> {
    // Use the service importer without cloning the raw GLB, textures or caches.
    let store = MemoryWorkspaceStore::from_files(std::mem::take(&mut project.files));
    let outputs = refresh_definitions(&store, &project.registry, source, previous);
    project.files = store.into_files();
    let outputs = outputs?;
    if !outputs.is_empty() {
        project.files.extend(outputs);
        project.rescan()?;
    }
    Ok(())
}

/// Creates a native `.material.toml` asset (no `.meta`) inside `assets/`.
pub fn create_material_asset(
    project: &mut DirectoryProject,
    folder: &str,
    name: &str,
) -> Result<AssetUid> {
    let clean_name = sanitize_file_stem(name, "new_material");
    let rel = asset_rel_path(folder, &format!("{clean_name}.material.toml"))?;
    ensure(
        !project.files.contains_key(&rel),
        "material file already exists",
    )?;
    let uid = AssetUid::generate(project.files.len() as u64 + 1, hash_str(&rel));
    let mat = MaterialTomlV2 {
        schema_version: MATERIAL_TOML_SCHEMA_V2,
        uid,
        shader: Some(builtin_uids::lit_shader()),
        parent: None,
        lock_static_switches: false,
        render_state: MaterialRenderStateOverrides::default(),
        params: BTreeMap::from([
            (
                "base_color".into(),
                ParamValue::Vec4([0.85, 0.85, 0.85, 1.0]),
            ),
            ("metallic".into(), ParamValue::F32(0.0)),
            ("roughness".into(), ParamValue::F32(0.5)),
        ]),
        textures: BTreeMap::new(),
        samplers: BTreeMap::new(),
        keywords: BTreeMap::new(),
    };
    let bytes = mat.to_toml_bytes()?;
    let source_hash = hex_encode(&sha256(&bytes)[..16]);
    let package_path = source_to_package_path(&rel, ".material.toml")?;
    project.set_file(rel.clone(), bytes);
    project.registry.insert(AssetRecord {
        uid,
        package_path,
        kind: ResourceKind::Material,
        source_file: rel,
        meta_file: None,
        sub_name: None,
        sub_index: None,
        source_hash,
        is_builtin: false,
    })?;
    project.refresh_registry_file()?;
    Ok(uid)
}

/// Creates a native `.scene.toml` asset (no `.meta`) inside `assets/`.
pub fn create_scene_asset(
    project: &mut DirectoryProject,
    folder: &str,
    name: &str,
) -> Result<AssetUid> {
    let clean_name = sanitize_file_stem(name, "new_scene");
    let rel = asset_rel_path(folder, &format!("{clean_name}.scene.toml"))?;
    ensure(
        !project.files.contains_key(&rel),
        "scene file already exists",
    )?;
    let uid = AssetUid::generate(project.files.len() as u64 + 17, hash_str(&rel));
    let scene = SceneToml::new(uid, name.to_owned(), Vec::new());
    let bytes = scene.to_toml_bytes()?;
    let source_hash = hex_encode(&sha256(&bytes)[..16]);
    let package_path = source_to_package_path(&rel, ".scene.toml")?;
    project.set_file(rel.clone(), bytes);
    project.registry.insert(AssetRecord {
        uid,
        package_path,
        kind: ResourceKind::Scene,
        source_file: rel,
        meta_file: None,
        sub_name: None,
        sub_index: None,
        source_hash,
        is_builtin: false,
    })?;
    project.refresh_registry_file()?;
    Ok(uid)
}

/// Moves or renames an asset under `assets/`. Companion metadata and probes move with their source;
/// because all cross-asset links store `AssetUid`, referencing TOML files need zero edits.
pub fn move_or_rename_asset(
    project: &mut DirectoryProject,
    uid: AssetUid,
    new_rel_path: &str,
) -> Result<String> {
    let rec = project
        .registry
        .get(uid)
        .ok_or_else(|| Error("asset not found".into()))?
        .clone();
    ensure(
        !rec.is_builtin && rec.sub_name.is_none(),
        "cannot move builtin or sub-asset",
    )?;
    ensure(
        new_rel_path.starts_with("assets/"),
        "target path must stay inside assets/",
    )?;
    validate_path(new_rel_path)?;
    ensure(
        (rec.kind == ResourceKind::AnimationGraph)
            == crate::service::animation_graph::is_graph_path(new_rel_path),
        "动画图必须保留 .animgraph.json 扩展名",
    )?;
    ensure(
        !project.files.contains_key(new_rel_path),
        "destination file already exists",
    )?;
    if rec.kind == ResourceKind::Ibl {
        ensure(
            new_rel_path.to_ascii_lowercase().ends_with(".hdr"),
            "IBL must remain an HDR",
        )?;
        ensure(
            companion_paths(new_rel_path)
                .iter()
                .all(|p| !project.files.contains_key(p))
                && !project.files.contains_key(&format!("{new_rel_path}.meta")),
            "destination environment companion already exists",
        )?;
    }
    let bytes = project
        .files
        .remove(&rec.source_file)
        .ok_or_else(|| Error("source file missing".into()))?;
    project.files.insert(new_rel_path.to_owned(), bytes);
    if rec.kind == ResourceKind::Ibl {
        let sources = companion_paths(&rec.source_file);
        for (src, dst) in sources.into_iter().zip(companion_paths(new_rel_path)) {
            if let Some(bytes) = project.files.remove(&src) {
                project.files.insert(dst, bytes);
            }
        }
    }
    if let Some(old_meta) = &rec.meta_file
        && let Some(meta_bytes) = project.files.remove(old_meta)
    {
        project
            .files
            .insert(format!("{new_rel_path}.meta"), meta_bytes);
    }
    project.rescan()?;
    Ok(project
        .registry
        .get(uid)
        .map(|r| r.package_path.as_str().to_owned())
        .unwrap_or_default())
}

/// Deletes an asset; refuses if referenced unless `force == true` and returns referencing files.
pub fn delete_asset(
    project: &mut DirectoryProject,
    uid: AssetUid,
    force: bool,
) -> Result<Vec<String>> {
    let rec = project
        .registry
        .get(uid)
        .ok_or_else(|| Error("asset not found".into()))?
        .clone();
    ensure(
        !rec.is_builtin && rec.sub_name.is_none(),
        "cannot delete builtin or sub-asset",
    )?;
    let owned_models: Vec<_> = model_uids(project, &rec.source_file)
        .into_iter()
        .map(model_path)
        .collect();
    let mut refs = find_referencers(&project.files, uid);
    refs.retain(|path| !owned_models.contains(path));
    if !refs.is_empty() && !force {
        return Ok(refs);
    }
    project.files.remove(&rec.source_file);
    for path in owned_models {
        project.files.remove(&path);
    }
    if rec.kind == ResourceKind::Ibl {
        for path in companion_paths(&rec.source_file) {
            project.files.remove(&path);
        }
    }
    if let Some(meta) = &rec.meta_file {
        project.files.remove(meta);
    }
    project.rescan()?;
    Ok(Vec::new())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MaterialChainNode {
    pub uid: AssetUid,
    pub package_path: String,
    pub source_file: String,
    pub lock_static_switches: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TextureSlotDiagnostic {
    pub uid: AssetUid,
    pub package_path: String,
    pub source_file: String,
    pub texture_type: TextureType,
    pub is_srgb_meta: bool,
    pub effective_format: CookedPixelFormat,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MaterialInspectionV2 {
    pub uid: AssetUid,
    pub package_path: String,
    pub source_file: String,
    pub authoring: MaterialTomlV2,
    pub resolved: ResolvedMaterialV2,
    pub parent_resolved: Option<ResolvedMaterialV2>,
    pub inheritance_chain: Vec<MaterialChainNode>,
    pub effective_lock_static_switches: bool,
    pub overridden_params: Vec<String>,
    pub overridden_textures: Vec<String>,
    pub overridden_samplers: Vec<String>,
    pub overridden_keywords: Vec<String>,
    pub overridden_render_state: MaterialRenderStateOverrides,
    pub texture_diagnostics: BTreeMap<String, TextureSlotDiagnostic>,
}

/// Creates a sparse Material 2.0 child instance inheriting from `parent_uid`.
pub fn create_material_instance(
    project: &mut DirectoryProject,
    folder: &str,
    name: &str,
    parent_uid: AssetUid,
) -> Result<AssetUid> {
    let parent_rec = project
        .registry
        .get(parent_uid)
        .ok_or_else(|| Error(format!("parent material {parent_uid} not found")))?;
    ensure(
        parent_rec.kind == ResourceKind::Material,
        "parent asset must be a material",
    )?;
    let clean_name = sanitize_file_stem(name, "material_instance");
    let rel = asset_rel_path(folder, &format!("{clean_name}.material.toml"))?;
    ensure(
        !project.files.contains_key(&rel),
        "material file already exists",
    )?;
    let uid = AssetUid::generate(project.files.len() as u64 + 13, hash_str(&rel));
    let mat = MaterialTomlV2 {
        schema_version: MATERIAL_TOML_SCHEMA_V2,
        uid,
        shader: None,
        parent: Some(parent_uid),
        lock_static_switches: false,
        render_state: MaterialRenderStateOverrides::default(),
        params: BTreeMap::new(),
        textures: BTreeMap::new(),
        samplers: BTreeMap::new(),
        keywords: BTreeMap::new(),
    };
    let bytes = mat.to_toml_bytes()?;
    let source_hash = hex_encode(&sha256(&bytes)[..16]);
    let package_path = source_to_package_path(&rel, ".material.toml")?;
    project.set_file(rel.clone(), bytes);
    project.registry.insert(AssetRecord {
        uid,
        package_path,
        kind: ResourceKind::Material,
        source_file: rel,
        meta_file: None,
        sub_name: None,
        sub_index: None,
        source_hash,
        is_builtin: false,
    })?;
    project.refresh_registry_file()?;
    Ok(uid)
}

/// Inspects a native `.material.toml` (v2) with its full inheritance chain, parent resolved values,
/// sparse override masks, `lock_static_switches` status, and bound texture sRGB/format diagnostics.
pub fn inspect_material_v2(
    project: &DirectoryProject,
    uid: AssetUid,
    platform: CookPlatform,
) -> Result<MaterialInspectionV2> {
    let rec = project
        .registry
        .get(uid)
        .ok_or_else(|| Error("material not found".into()))?;
    ensure(
        rec.kind == ResourceKind::Material && rec.meta_file.is_none() && !rec.is_builtin,
        "only native .material.toml assets support Material 2.0 inspection",
    )?;
    let authoring = read_material_toml(project, uid)?;
    let graph = MaterialInheritanceGraph::from_files(&project.files)?;
    let resolved = graph.resolve(uid, MaterialRenderState::default(), |_| false)?;
    let parent_resolved = match authoring.parent {
        Some(puid) => Some(graph.resolve(puid, MaterialRenderState::default(), |_| false)?),
        None => None,
    };
    let chain_uids = graph.inheritance_chain(uid)?;
    let mut effective_lock = false;
    let mut inheritance_chain = Vec::with_capacity(chain_uids.len());
    for (idx, cid) in chain_uids.iter().copied().enumerate() {
        let locked = graph
            .materials
            .get(&cid)
            .is_some_and(|m| m.lock_static_switches);
        if idx + 1 < chain_uids.len() && locked {
            effective_lock = true;
        }
        let (pkg, src) = project
            .registry
            .get(cid)
            .map(|r| (r.package_path.as_str().to_owned(), r.source_file.clone()))
            .unwrap_or_else(|| {
                (
                    graph.paths.get(&cid).cloned().unwrap_or_default(),
                    String::new(),
                )
            });
        inheritance_chain.push(MaterialChainNode {
            uid: cid,
            package_path: pkg,
            source_file: src,
            lock_static_switches: locked,
        });
    }
    let mut texture_diagnostics = BTreeMap::new();
    for (slot, tex_opt) in &resolved.textures {
        let Some(&tex_uid) = tex_opt.as_ref() else {
            continue;
        };
        if let Some(trec) = project.registry.get(tex_uid) {
            let tex_meta = trec
                .meta_file
                .as_ref()
                .and_then(|mp| project.files.get(mp))
                .and_then(|bytes| {
                    AssetMeta::parse(trec.meta_file.as_deref().unwrap_or(""), bytes).ok()
                })
                .and_then(|m| m.texture)
                .unwrap_or_else(|| TextureMeta::for_type(TextureType::infer(&trec.source_file)));
            let effective_format = tex_meta.effective_rule(platform).0;
            let is_srgb_meta = effective_format.is_srgb();
            texture_diagnostics.insert(
                slot.clone(),
                TextureSlotDiagnostic {
                    uid: tex_uid,
                    package_path: trec.package_path.as_str().to_owned(),
                    source_file: trec.source_file.clone(),
                    texture_type: tex_meta.texture_type,
                    is_srgb_meta,
                    effective_format,
                },
            );
        }
    }
    Ok(MaterialInspectionV2 {
        uid,
        package_path: rec.package_path.as_str().to_owned(),
        source_file: rec.source_file.clone(),
        overridden_params: authoring.params.keys().cloned().collect(),
        overridden_textures: authoring.textures.keys().cloned().collect(),
        overridden_samplers: authoring.samplers.keys().cloned().collect(),
        overridden_keywords: authoring.keywords.keys().cloned().collect(),
        overridden_render_state: authoring.render_state,
        authoring,
        resolved,
        parent_resolved,
        inheritance_chain,
        effective_lock_static_switches: effective_lock,
        texture_diagnostics,
    })
}

/// Extracts an explicit `domain(...)` annotation from a WESL `@shader(...)` header if present.
fn parse_wesl_shader_domain(
    src: &str,
) -> Option<falx_runtime::fileloader::shader_v2::ShaderDomain> {
    use falx_runtime::fileloader::shader_v2::ShaderDomain;
    let mut rest = src;
    while let Some(idx) = rest.find("@shader") {
        rest = &rest[idx + "@shader".len()..];
        let trimmed = rest.trim_start();
        let Some(after_open) = trimmed.strip_prefix('(') else {
            continue;
        };
        let mut depth = 1usize;
        let mut end = None;
        for (i, ch) in after_open.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = end.map_or(after_open, |i| &after_open[..i]);
        if let Some(d_idx) = body.find("domain") {
            let after_dom = body[d_idx + "domain".len()..].trim_start();
            if let Some(inner) = after_dom.strip_prefix('(')
                && let Some(close) = inner.find(')')
            {
                let ident = inner[..close].trim().trim_matches('"').trim_matches('\'');
                if let Some(dom) = ShaderDomain::parse_name(ident) {
                    return Some(dom);
                }
            }
        }
    }
    None
}

/// Resolves the `ShaderDomain` of `shader_uid` and rejects any non-`Surface` shader
/// from being assigned to a 3D surface material.
pub fn validate_material_shader_domain(
    project: &DirectoryProject,
    shader_uid: AssetUid,
) -> Result<()> {
    use falx_runtime::fileloader::shader_v2::ShaderDomain;

    let builtin_non_surface = [
        (
            builtin_uids::shadow_shader(),
            "/engine/shaders/shadow",
            ShaderDomain::System,
        ),
        (
            builtin_uids::skybox_shader(),
            "/engine/shaders/skybox",
            ShaderDomain::Skybox,
        ),
        (
            builtin_uids::tone_map_shader(),
            "/engine/shaders/tone-map",
            ShaderDomain::PostProcess,
        ),
        (
            builtin_uids::ui_shader(),
            "/engine/shaders/ui",
            ShaderDomain::Ui,
        ),
    ];
    for (uid, path, domain) in builtin_non_surface {
        if shader_uid == uid {
            return Err(Error(format!(
                "shader '{path}' has domain '{}' and cannot be assigned to a 3D surface material (requires domain 'surface')",
                domain.as_str()
            )));
        }
    }
    if shader_uid == builtin_uids::lit_shader() || shader_uid == builtin_uids::unlit_shader() {
        return Ok(());
    }

    let Some(rec) = project.registry.get(shader_uid) else {
        return Ok(());
    };
    if rec.kind != ResourceKind::ShaderLibrary {
        return Err(Error(format!(
            "asset '{}' is {:?}, not a Surface Shader",
            rec.package_path, rec.kind
        )));
    }

    let mut domain = ShaderDomain::Surface;
    if let Some(raw) = project.files.get(&rec.source_file)
        && let Ok(text) = std::str::from_utf8(raw)
    {
        if rec.source_file.ends_with(".wesl") {
            if let Some(parsed) = parse_wesl_shader_domain(text) {
                domain = parsed;
            }
        } else if let Ok(val) = toml::from_str::<toml::Value>(text) {
            if let Some(dom_str) = val.get("domain").and_then(toml::Value::as_str)
                && let Some(parsed) = ShaderDomain::parse_name(dom_str)
            {
                domain = parsed;
            } else if let Some(src_rel) = val.get("source").and_then(toml::Value::as_str) {
                let normalized = src_rel.replace('\\', "/");
                let resolved_wesl = if project.files.contains_key(&normalized) {
                    Some(normalized)
                } else if let Some((parent, _)) = rec.source_file.rsplit_once('/') {
                    let candidate = format!("{parent}/{normalized}");
                    project.files.contains_key(&candidate).then_some(candidate)
                } else {
                    None
                };
                if let Some(wesl_path) = resolved_wesl
                    && let Some(wesl_bytes) = project.files.get(&wesl_path)
                    && let Ok(wesl_text) = std::str::from_utf8(wesl_bytes)
                    && let Some(parsed) = parse_wesl_shader_domain(wesl_text)
                {
                    domain = parsed;
                }
            } else if let Some(passes) = val.get("passes").and_then(toml::Value::as_table) {
                let roles: Vec<&str> = passes
                    .values()
                    .filter_map(|p| p.get("role").and_then(toml::Value::as_str))
                    .collect();
                if !roles.is_empty() {
                    domain = ShaderDomain::infer_from_roles(&roles);
                }
            }
        }
    }

    if !domain.is_surface() {
        return Err(Error(format!(
            "shader '{}' has domain '{}' and cannot be assigned to a 3D surface material (requires domain 'surface')",
            rec.package_path,
            domain.as_str()
        )));
    }
    Ok(())
}

/// Updates a native `.material.toml` (v2), validates inheritance & `lock_static_switches`,
/// and returns its newly resolved `ResolvedMaterialV2` PLUS every transitive child material
/// re-resolved for immediate in-place hot-swap.
pub fn update_material_asset_cascade(
    project: &mut DirectoryProject,
    uid: AssetUid,
    updated: MaterialTomlV2,
) -> Result<(CookedAsset, Vec<(AssetUid, CookedAsset)>)> {
    let rec = project
        .registry
        .get(uid)
        .ok_or_else(|| Error("material not found".into()))?
        .clone();
    ensure(
        rec.kind == ResourceKind::Material && rec.meta_file.is_none() && !rec.is_builtin,
        "only native .material.toml assets can be edited directly",
    )?;
    if let Some(shader_uid) = updated.shader {
        validate_material_shader_domain(project, shader_uid)?;
    }
    let bytes = updated.to_toml_bytes()?;
    let mut trial_files = project.files.clone();
    trial_files.insert(rec.source_file.clone(), bytes.clone());
    let graph = MaterialInheritanceGraph::from_files(&trial_files)?;
    let cooked = graph.resolve(uid, MaterialRenderState::default(), |_| false)?;
    validate_material_shader_domain(project, cooked.shader_uid)?;
    let descendants = graph.reverse_dependents(uid);
    let mut cascade = Vec::with_capacity(descendants.len());
    for desc_uid in &descendants {
        let resolved_desc = graph.resolve(*desc_uid, MaterialRenderState::default(), |_| false)?;
        cascade.push((*desc_uid, CookedAsset::Material(resolved_desc)));
    }
    project.update_native_asset_file(uid, rec.source_file, bytes)?;
    // Propagate updated effective inheritance hashes into registry records for all descendants.
    if let Ok(eff) = graph.effective_source_hash(uid)
        && let Some(r) = project.registry.records.get_mut(&uid)
    {
        r.source_hash = eff;
    }
    for desc_uid in descendants {
        if let Ok(eff) = graph.effective_source_hash(desc_uid)
            && let Some(r) = project.registry.records.get_mut(&desc_uid)
        {
            r.source_hash = eff;
        }
    }
    Ok((CookedAsset::Material(cooked), cascade))
}

/// Updates a native `.material.toml` (v2) and returns its newly resolved `ResolvedMaterialV2` for in-place hot-swap.
pub fn update_material_asset(
    project: &mut DirectoryProject,
    uid: AssetUid,
    updated: MaterialTomlV2,
) -> Result<CookedAsset> {
    update_material_asset_cascade(project, uid, updated).map(|(cooked, _)| cooked)
}

/// Removes inactive ("ghost") texture overrides from a native `.material.toml` v2, returning
/// `(removed_slot_names, updated_cooked, cascaded_descendants)`.
pub fn clean_material_ghost_textures(
    project: &mut DirectoryProject,
    uid: AssetUid,
    active_slots: &[String],
) -> Result<(Vec<String>, CookedAsset, Vec<(AssetUid, CookedAsset)>)> {
    let mut mat = read_material_toml(project, uid)?;
    let refs: Vec<&str> = active_slots.iter().map(String::as_str).collect();
    let removed = mat.clean_ghost_textures(&refs);
    let (cooked, cascade) = update_material_asset_cascade(project, uid, mat)?;
    Ok((removed, cooked, cascade))
}

/// 1-click sRGB / Linear texture `.meta` fix: updates `texture_type` (and adjusts explicit
/// platform format overrides if present) in memory, returning `(meta_rel_path, toml_content)`.
pub fn fix_texture_srgb_meta(
    project: &mut DirectoryProject,
    tex_uid: AssetUid,
    expect_srgb: bool,
) -> Result<(String, String)> {
    let rec = project
        .registry
        .get(tex_uid)
        .ok_or_else(|| Error("texture not found".into()))?
        .clone();
    let meta_path = rec
        .meta_file
        .clone()
        .ok_or_else(|| Error("texture has no .meta file".into()))?;
    let existing = project
        .files
        .get(&meta_path)
        .ok_or_else(|| Error(format!("missing meta file {meta_path}")))?;
    let meta = AssetMeta::parse(&meta_path, existing)?;
    ensure(meta.kind == MetaKind::Texture, "asset is not a texture")?;
    let mut tex_meta = meta
        .texture
        .unwrap_or_else(|| TextureMeta::for_type(TextureType::infer(&rec.source_file)));
    if expect_srgb {
        tex_meta.texture_type = TextureType::Color;
    } else if matches!(tex_meta.texture_type, TextureType::Color | TextureType::Ui) {
        tex_meta.texture_type = TextureType::Masks;
    }
    // Clear any conflicting sRGB/Linear platform override so platform defaults align cleanly.
    for rule in tex_meta.platforms.values_mut() {
        if let Some(fmt) = rule.format
            && fmt.is_srgb() != expect_srgb
        {
            rule.format = None;
        }
    }
    prepare_texture_meta_write(project, tex_uid, tex_meta)
}

/// Updates a texture's `.meta` in memory and returns `(meta_rel_path, toml_content)` for
/// immediate backend persistence without requiring raw image bytes in Wasm memory.
pub fn prepare_texture_meta_write(
    project: &mut DirectoryProject,
    uid: AssetUid,
    updated_tex_meta: TextureMeta,
) -> Result<(String, String)> {
    let rec = project
        .registry
        .get(uid)
        .ok_or_else(|| Error("texture not found".into()))?
        .clone();
    let meta_path = rec
        .meta_file
        .clone()
        .ok_or_else(|| Error("texture has no .meta file".into()))?;
    let existing = project
        .files
        .get(&meta_path)
        .ok_or_else(|| Error(format!("missing meta file {meta_path}")))?;
    let mut meta = AssetMeta::parse(&meta_path, existing)?;
    ensure(meta.kind == MetaKind::Texture, "asset is not a texture")?;
    meta.texture = Some(updated_tex_meta);
    let bytes = meta.to_toml_bytes()?;
    let content =
        String::from_utf8(bytes.clone()).map_err(|_| Error("non-UTF8 texture meta".into()))?;
    project.set_file(meta_path.clone(), bytes);
    Ok((meta_path, content))
}

/// Updates a model's `.meta` material slot override in memory and returns `(meta_rel_path, toml_content)`
/// for immediate backend persistence without requiring raw `.glb`/`.gltf` bytes in Wasm memory.
pub fn prepare_model_slot_write(
    project: &mut DirectoryProject,
    model_uid: AssetUid,
    slot_key: &str,
    material_uid: Option<AssetUid>,
) -> Result<(String, String)> {
    let rec = project
        .registry
        .get(model_uid)
        .ok_or_else(|| Error("model not found".into()))?
        .clone();
    let meta_path = rec
        .meta_file
        .clone()
        .ok_or_else(|| Error("model has no .meta file".into()))?;
    let existing = project
        .files
        .get(&meta_path)
        .ok_or_else(|| Error(format!("missing meta file {meta_path}")))?;
    let mut meta = AssetMeta::parse(&meta_path, existing)?;
    let model_meta = meta
        .model
        .as_mut()
        .ok_or_else(|| Error("missing [model] section".into()))?;
    if let Some(muid) = material_uid {
        model_meta
            .material_overrides
            .insert(slot_key.to_owned(), muid);
    } else {
        model_meta.material_overrides.remove(slot_key);
    }
    let bytes = meta.to_toml_bytes()?;
    let content =
        String::from_utf8(bytes.clone()).map_err(|_| Error("non-UTF8 model meta".into()))?;
    project.set_file(meta_path.clone(), bytes);
    Ok((meta_path, content))
}

/// Updates a texture's `.meta` (including per-platform compression rules) and lazily re-cooks for `platform`.
pub fn update_texture_meta(
    project: &mut DirectoryProject,
    uid: AssetUid,
    updated_tex_meta: TextureMeta,
    platform: CookPlatform,
) -> Result<CookedAsset> {
    let rec = project
        .registry
        .get(uid)
        .ok_or_else(|| Error("texture not found".into()))?
        .clone();
    let meta_path = rec
        .meta_file
        .clone()
        .ok_or_else(|| Error("texture has no .meta file".into()))?;
    let mut meta = AssetMeta::parse(&meta_path, &project.files[&meta_path])?;
    ensure(meta.kind == MetaKind::Texture, "asset is not a texture")?;
    updated_tex_meta.validate()?;
    meta.texture = Some(updated_tex_meta);
    project.set_file(meta_path, meta.to_toml_bytes()?);
    let mut cooker = LazyCooker::new(&mut project.files, &project.registry);
    cooker.cook_uid(uid, platform)
}

/// Inspects a cooked texture for `platform` and decodes `mip_level` to RGBA8 for the Texture Editor.
pub fn inspect_texture(
    project: &mut DirectoryProject,
    uid: AssetUid,
    platform: CookPlatform,
    mip_level: usize,
) -> Result<TextureInspection> {
    let tex =
        LazyCooker::new(&mut project.files, &project.registry).preview_texture(uid, platform)?;
    inspect_resident_texture(project, uid, platform, &tex, mip_level)
}

/// Uses only the lightweight registry and sidecar from the project bootstrap.
pub fn inspect_resident_texture(
    project: &DirectoryProject,
    uid: AssetUid,
    platform: CookPlatform,
    tex: &TextureAsset,
    mip_level: usize,
) -> Result<TextureInspection> {
    let rec = project
        .registry
        .get(uid)
        .ok_or_else(|| Error("texture not found".into()))?;
    let meta_path = rec
        .meta_file
        .as_deref()
        .ok_or_else(|| Error("texture has no .meta file".into()))?;
    let bytes = project
        .files
        .get(meta_path)
        .ok_or_else(|| Error(format!("missing meta file {meta_path}")))?;
    let meta = AssetMeta::parse(meta_path, bytes)?;
    let tex_meta = meta
        .texture_settings(rec.sub_index)
        .ok_or_else(|| Error("missing texture settings in .meta".into()))?;
    inspect_cooked_texture(rec, tex_meta, platform, tex, mip_level)
}

pub fn inspect_cooked_texture(
    rec: &AssetRecord,
    tex_meta: TextureMeta,
    platform: CookPlatform,
    tex: &TextureAsset,
    mip_level: usize,
) -> Result<TextureInspection> {
    ensure(!tex.mips.is_empty(), "texture has no mips")?;
    let mip_idx = mip_level.min(tex.mips.len() - 1);
    let mip = &tex.mips[mip_idx];
    let preview_rgba = decompress_to_rgba8(&mip.data, mip.width, mip.height, tex.format)?;
    let compressed_bytes = tex.mips.iter().map(|m| m.data.len()).sum();
    Ok(TextureInspection {
        uid: rec.uid,
        package_path: rec.package_path.as_str().to_owned(),
        source_file: rec.source_file.clone(),
        width: tex.width,
        height: tex.height,
        mip_count: tex.mips.len(),
        cooked_format: tex.format,
        effective_format: tex.format,
        is_override: tex_meta.effective_rule_detail(platform).is_override,
        platform_defaults: [CookPlatform::Web, CookPlatform::Pc, CookPlatform::Android]
            .into_iter()
            .map(|p| (p.as_str().to_owned(), tex_meta.default_format(p)))
            .collect(),
        compressed_bytes,
        meta: tex_meta,
        preview_mip: mip_idx,
        preview_width: mip.width,
        preview_height: mip.height,
        preview_rgba,
    })
}

/// Redirects a material slot in a model's `.meta` to an external material `AssetUid` and re-cooks the mesh.
pub fn override_model_material_slot(
    project: &mut DirectoryProject,
    model_uid: AssetUid,
    slot_key: &str,
    material_uid: Option<AssetUid>,
    platform: CookPlatform,
) -> Result<CookedAsset> {
    let rec = project
        .registry
        .get(model_uid)
        .ok_or_else(|| Error("model not found".into()))?
        .clone();
    let meta_path = rec
        .meta_file
        .clone()
        .ok_or_else(|| Error("model has no .meta file".into()))?;
    let mut meta = AssetMeta::parse(&meta_path, &project.files[&meta_path])?;
    let model_meta = meta
        .model
        .as_mut()
        .ok_or_else(|| Error("missing [model] section".into()))?;
    if let Some(muid) = material_uid {
        model_meta
            .material_overrides
            .insert(slot_key.to_owned(), muid);
    } else {
        model_meta.material_overrides.remove(slot_key);
    }
    let old = project.files.insert(meta_path, meta.to_toml_bytes()?);
    project.rescan()?;
    refresh_models(project, &rec.source_file, old.as_deref())?;
    let mut cooker = LazyCooker::new(&mut project.files, &project.registry);
    cooker.cook_uid(model_uid, platform)
}

/// Extracts an embedded material or animation sub-asset from a `.glb`/`.gltf` model into a standalone
/// `.material.toml` or `.anim.toml` file and records `extracted_to` in the model's `.meta`.
pub fn extract_model_sub_asset(
    project: &mut DirectoryProject,
    model_uid: AssetUid,
    sub_name: &str,
    target_folder: &str,
) -> Result<AssetUid> {
    let rec = project
        .registry
        .get(model_uid)
        .ok_or_else(|| Error("model not found".into()))?
        .clone();
    let meta_path = rec
        .meta_file
        .clone()
        .ok_or_else(|| Error("model has no .meta file".into()))?;
    let mut meta = AssetMeta::parse(&meta_path, &project.files[&meta_path])?;
    let sub = meta
        .model
        .as_ref()
        .and_then(|m| m.sub_assets.iter().find(|s| s.sub_name == sub_name))
        .cloned()
        .ok_or_else(|| Error(format!("sub-asset {sub_name} not found")))?;

    let cooked = {
        let mut cooker = LazyCooker::new(&mut project.files, &project.registry);
        cooker.cook_uid(sub.uid, CookPlatform::Web)?
    };
    let stem = sanitize_file_stem(sub_name, "extracted");
    let (rel, bytes, new_uid) = match cooked {
        CookedAsset::Material(m) => {
            let rel = asset_rel_path(target_folder, &format!("{stem}.material.toml"))?;
            let new_uid = AssetUid::generate(project.files.len() as u64 + 31, hash_str(&rel));
            let toml = MaterialTomlV2::from_resolved(new_uid, &m);
            (rel, toml.to_toml_bytes()?, new_uid)
        }
        CookedAsset::AnimationClip(a) => {
            let rel = asset_rel_path(target_folder, &format!("{stem}.anim.toml"))?;
            let new_uid = AssetUid::generate(project.files.len() as u64 + 47, hash_str(&rel));
            let toml = AnimationToml::from_cooked(new_uid, &a);
            (rel, toml.to_toml_bytes()?, new_uid)
        }
        other => {
            return Err(Error(format!(
                "sub-asset kind {:?} does not support standalone extraction",
                other.kind()
            )));
        }
    };

    if let Some(m) = meta.model.as_mut()
        && let Some(entry) = m.sub_assets.iter_mut().find(|s| s.sub_name == sub_name)
    {
        entry.extracted_to = Some(new_uid);
    }
    project.files.insert(rel, bytes);
    let old = project.files.insert(meta_path, meta.to_toml_bytes()?);
    project.rescan()?;
    refresh_models(project, &rec.source_file, old.as_deref())?;
    Ok(new_uid)
}

pub fn inspect_model(
    project: &mut DirectoryProject,
    model_uid: AssetUid,
    platform: CookPlatform,
) -> Result<ModelInspection> {
    let rec = project
        .registry
        .get(model_uid)
        .ok_or_else(|| Error("model not found".into()))?
        .clone();
    let meta_path = rec
        .meta_file
        .clone()
        .ok_or_else(|| Error("model has no .meta file".into()))?;
    let meta = AssetMeta::parse(&meta_path, &project.files[&meta_path])?;
    let model_meta = meta.model.unwrap_or_default();
    let src_bytes = project.files[&rec.source_file].clone();
    let imported = import_gltf(
        &rec.source_file,
        &src_bytes,
        model_meta.scale,
        model_meta.generate_tangents,
        &|ext| project.files.get(ext).cloned(),
    )?;
    let cooked = {
        let mut cooker = LazyCooker::new(&mut project.files, &project.registry);
        cooker.cook_uid(model_uid, platform)?
    };
    let CookedAsset::Mesh(mesh) = cooked else {
        return Err(Error("expected cooked mesh".into()));
    };

    Ok(model_inspection(
        &project.registry,
        &rec,
        &mesh,
        &model_meta,
        imported.info,
    ))
}

pub fn model_inspection(
    registry: &falx_build::registry::AssetRegistry,
    rec: &AssetRecord,
    mesh: &falx_runtime::fileloader::cooked::MeshAsset,
    model_meta: &falx_build::meta::ModelMeta,
    info: falx_build::meta::ModelInfo,
) -> ModelInspection {
    let mut sub_assets = Vec::new();
    let mut animations = Vec::new();
    let mut mesh_name = "mesh_0".to_owned();
    for s in &model_meta.sub_assets {
        let Some(record) = registry.get(s.uid) else {
            continue;
        };
        if s.kind == ResourceKind::Mesh && s.source_index == rec.sub_index.unwrap_or(0) {
            mesh_name = s.sub_name.clone();
        }
        if s.kind == ResourceKind::AnimationClip
            && let Some(clip) = info.animations.get(s.source_index as usize)
        {
            animations.push((s.sub_name.clone(), s.uid, clip.duration));
        }
        sub_assets.push(ModelSubAssetInfo {
            sub_name: s.sub_name.clone(),
            package_path: record.package_path.as_str().to_owned(),
            uid: s.uid,
            kind: s.kind,
            source_index: s.source_index,
            extracted_to: s.extracted_to,
        });
    }
    let material_slots = mesh
        .submeshes
        .iter()
        .enumerate()
        .map(|(i, sm)| ModelSlotInfo {
            slot_id: sm.slot_id.clone(),
            slot_key: if sm.slot_id.is_empty() {
                format!("{mesh_name}:{i}")
            } else {
                format!("slot:{}", sm.slot_id)
            },
            mesh_name: mesh_name.clone(),
            submesh_name: sm.name.clone(),
            current_material: sm.default_material,
        })
        .collect();

    ModelInspection {
        binding_error: mesh.binding.as_ref().and_then(|b| b.rig.diagnostic.clone()),
        active_variant: model_meta.active_variant,
        info,
        uid: rec.uid,
        package_path: rec.package_path.as_str().to_owned(),
        source_file: rec.source_file.clone(),
        vertex_count: mesh.vertices.len(),
        triangle_count: mesh.indices.len() / 3,
        aabb_min: mesh.aabb_min,
        aabb_max: mesh.aabb_max,
        sub_assets,
        material_slots,
        animations,
    }
}

pub fn read_material_toml(project: &DirectoryProject, uid: AssetUid) -> Result<MaterialTomlV2> {
    let rec = project
        .registry
        .get(uid)
        .ok_or_else(|| Error("material not found".into()))?;
    ensure(
        rec.kind == ResourceKind::Material && rec.meta_file.is_none(),
        "not a native .material.toml",
    )?;
    let bytes = &project.files[&rec.source_file];
    if is_v2_material_toml(bytes) {
        MaterialTomlV2::parse(&rec.source_file, bytes)
    } else {
        let v1 = MaterialToml::parse(&rec.source_file, bytes)?;
        Ok(convert_v1_material_toml_to_v2(&v1))
    }
}

/// Computes a fast O(1) residency key for an asset based on its cached `source_hash` and optional
/// `.meta` cached hash (no raw file hashing or TOML parsing).
pub fn asset_residency_key(project: &DirectoryProject, uid: AssetUid) -> Option<String> {
    let rec = project.registry.get(uid)?;
    if rec.is_builtin {
        return Some("builtin-v1".to_owned());
    }
    let mut key = rec.source_hash.clone();
    if let Some(meta_path) = &rec.meta_file
        && let Some(mh) = project.file_hash(meta_path)
    {
        key.push(':');
        key.push_str(mh);
    }
    Some(key)
}

/// Scene UIDs in script properties are links, not instructions to open another map.
/// Keep the full dependency graph for exports.
pub(crate) fn exclude_scene_links(project: &DirectoryProject, deps: &mut Vec<AssetUid>) {
    deps.retain(|uid| {
        project
            .registry
            .get(*uid)
            .is_none_or(|r| r.kind != ResourceKind::Scene)
    });
}

fn preview_scene_dependencies(
    project: &DirectoryProject,
    scene: &falx_runtime::fileloader::cooked::SceneAsset,
) -> Vec<AssetUid> {
    use falx_runtime::scene::components::LevelSpec;

    let mut deps = scene.dependencies();
    exclude_scene_links(project, &mut deps);
    // Explicit Level sub-scenes compose this map, even if a script also links them.
    for row in &scene.entities {
        if let Ok(Some(lref)) = row.read::<LevelSpec>() {
            deps.push(lref.scene);
        }
    }
    deps
}

fn preview_dependencies(project: &DirectoryProject, asset: &CookedAsset) -> Vec<AssetUid> {
    match asset {
        CookedAsset::Scene(scene) => preview_scene_dependencies(project, scene),
        CookedAsset::UiLayout(layout) => {
            let mut deps = layout.dependencies();
            exclude_scene_links(project, &mut deps);
            deps
        }
        _ => asset.dependencies(),
    }
}
/// Cooks only missing or changed dependency assets for `roots`, skipping any asset whose cached
/// residency key already matches `loaded_keys` (preventing redundant `.fcook` decoding and GPU re-uploads).
pub fn cook_closure_delta(
    project: &mut DirectoryProject,
    roots: &[AssetUid],
    platform: CookPlatform,
    loaded_keys: &mut BTreeMap<AssetUid, String>,
) -> Result<BTreeMap<AssetUid, CookedAsset>> {
    cook_preview_delta(project, roots, platform, loaded_keys, None)
}

/// When opening a directory, queue leaf textures separately. Their decoded mip
/// chains may exceed the entire Wasm address space even if the sources fit.
pub fn cook_preview_delta(
    project: &mut DirectoryProject,
    roots: &[AssetUid],
    platform: CookPlatform,
    loaded_keys: &mut BTreeMap<AssetUid, String>,
    mut pending: Option<&mut Vec<AssetUid>>,
) -> Result<BTreeMap<AssetUid, CookedAsset>> {
    let mut queue: Vec<AssetUid> = Vec::new();
    let mut visited = std::collections::BTreeSet::new();

    // Re-cook any previously resident asset whose source or .meta hash changed (e.g., via edit or undo/redo).
    let stale: Vec<AssetUid> = loaded_keys
        .iter()
        .filter_map(|(&uid, loaded_key)| {
            let cur = asset_residency_key(project, uid);
            match cur {
                Some(ref k) if k == loaded_key => None,
                Some(_) => Some(uid),
                None => None,
            }
        })
        .collect();
    for uid in stale {
        queue.push(uid);
    }
    for &root in roots {
        queue.push(root);
    }

    let mut delta = BTreeMap::new();
    while let Some(uid) = queue.pop() {
        if !visited.insert(uid) {
            continue;
        }
        let Some(rec) = project.registry.get(uid) else {
            continue;
        };
        if rec.kind == ResourceKind::ShaderLibrary {
            continue;
        }
        let Some(cur_key) = asset_residency_key(project, uid) else {
            continue;
        };
        if loaded_keys.get(&uid) == Some(&cur_key) {
            continue;
        }
        if rec.kind == ResourceKind::Texture
            && !rec.is_builtin
            && let Some(textures) = pending.as_mut()
        {
            textures.push(uid);
            loaded_keys.insert(uid, cur_key);
            continue;
        }
        let cooked = {
            let mut cooker = LazyCooker::new(&mut project.files, &project.registry);
            cooker.cook_uid(uid, platform)?
        };
        for dep in preview_dependencies(project, &cooked) {
            if !visited.contains(&dep) {
                queue.push(dep);
            }
        }
        loaded_keys.insert(uid, cur_key);
        delta.insert(uid, cooked);
    }
    Ok(delta)
}

fn can_cook_locally(project: &DirectoryProject, rec: &AssetRecord) -> bool {
    if rec.is_builtin {
        return true;
    }
    // A graph document includes the dependency IDs, but the authoritative
    // geometry and motion sources needed to verify bindings stay on the server.
    if rec.kind == ResourceKind::AnimationGraph && project.is_partial() {
        return false;
    }
    if !project.files.contains_key(&rec.source_file) {
        return false;
    }
    if let Some(meta_path) = &rec.meta_file
        && !project.files.contains_key(meta_path)
    {
        return false;
    }
    true
}

fn cook_streaming_queue(
    project: &mut DirectoryProject,
    mut queue: Vec<AssetUid>,
    play_store: Option<&falx_runtime::scene::AssetStore>,
    platform: CookPlatform,
    loaded_keys: &mut BTreeMap<AssetUid, String>,
) -> Result<(BTreeMap<AssetUid, CookedAsset>, Vec<AssetUid>)> {
    let mut visited = std::collections::BTreeSet::new();
    let mut delta = BTreeMap::new();
    let mut pending_remote = Vec::new();
    let mut pending_seen = std::collections::BTreeSet::new();

    while let Some(uid) = queue.pop() {
        if !visited.insert(uid) {
            continue;
        }
        let Some(rec) = project.registry.get(uid).cloned() else {
            continue;
        };
        if rec.kind == ResourceKind::ShaderLibrary {
            continue;
        }
        let Some(cur_key) = asset_residency_key(project, uid) else {
            continue;
        };
        if loaded_keys.get(&uid) == Some(&cur_key) {
            // A world change can evict a child texture while its material stays resident.
            let Some(store) = play_store else { continue };
            if store.is_resident(rec.kind, uid) {
                match rec.kind {
                    ResourceKind::Mesh => {
                        if let Some((_, mesh)) = store.get_mesh_by_uid(uid) {
                            queue.extend(mesh.dependencies());
                        }
                    }
                    ResourceKind::Material => {
                        if let Some((_, mat)) = store.get_material_by_uid(uid) {
                            queue.extend(mat.dependencies());
                        }
                    }
                    ResourceKind::AnimationGraph => {
                        if let Some((_, program)) = store.get_animation_graph_by_uid(uid) {
                            queue.extend(program.assets().map(|(id, _)| id));
                        }
                    }
                    _ => {}
                }
                continue;
            }
            loaded_keys.remove(&uid);
        }
        if !can_cook_locally(project, &rec) {
            if pending_seen.insert(uid) {
                pending_remote.push(uid);
            }
            continue;
        }
        let cooked = {
            let mut cooker = LazyCooker::new(&mut project.files, &project.registry);
            cooker.cook_uid(uid, platform)?
        };
        for dep in preview_dependencies(project, &cooked) {
            if !visited.contains(&dep) {
                queue.push(dep);
            }
        }
        loaded_keys.insert(uid, cur_key);
        delta.insert(uid, cooked);
    }

    Ok((delta, pending_remote))
}

/// Streaming variant of `cook_closure_delta` for lightweight bootstrap projects where raw
/// external binary sources (`.png`/`.jpg`/`.hdr`/`.glb`/`.gltf`) live exclusively on the backend.
/// Locally cooks builtins and in-memory native TOML assets, and returns all un-resident external
/// asset UIDs that must be streamed asynchronously from `/.falx/cache/<platform>/<uid>.fcook`.
pub fn cook_closure_streaming(
    project: &mut DirectoryProject,
    roots: &[AssetUid],
    platform: CookPlatform,
    loaded_keys: &mut BTreeMap<AssetUid, String>,
) -> Result<(BTreeMap<AssetUid, CookedAsset>, Vec<AssetUid>)> {
    let mut queue: Vec<AssetUid> = Vec::new();

    let stale: Vec<AssetUid> = loaded_keys
        .iter()
        .filter_map(|(&uid, loaded_key)| {
            let cur = asset_residency_key(project, uid);
            match cur {
                Some(ref k) if k == loaded_key => None,
                Some(_) => Some(uid),
                None => None,
            }
        })
        .collect();
    for uid in stale {
        loaded_keys.remove(&uid);
        queue.push(uid);
    }
    for &root in roots {
        queue.push(root);
    }

    cook_streaming_queue(project, queue, None, platform, loaded_keys)
}

/// Incremental O(1) streaming dependency discovery for newly arrived cooked assets.
/// Inspects only `roots` and their transitive dependencies without re-scanning all previously
/// resident `loaded_keys`.
pub fn cook_new_deps_streaming(
    project: &mut DirectoryProject,
    roots: &[AssetUid],
    platform: CookPlatform,
    loaded_keys: &mut BTreeMap<AssetUid, String>,
) -> Result<(BTreeMap<AssetUid, CookedAsset>, Vec<AssetUid>)> {
    if roots.is_empty() {
        return Ok((BTreeMap::new(), Vec::new()));
    }
    cook_streaming_queue(project, roots.to_vec(), None, platform, loaded_keys)
}

/// Resolve the map's binary dependencies after its old world has released its leases.
pub fn cook_play_assets(
    project: &mut DirectoryProject,
    roots: Vec<AssetUid>,
    store: &falx_runtime::scene::AssetStore,
    platform: CookPlatform,
    loaded_keys: &mut BTreeMap<AssetUid, String>,
) -> Result<(BTreeMap<AssetUid, CookedAsset>, Vec<AssetUid>)> {
    cook_streaming_queue(project, roots, Some(store), platform, loaded_keys)
}

/// Partitions the active scene into `WorldManifest` (`FLXWLD01`) + per-bucket `CellAsset`s
/// when `[world_partition]`, explicit `falx.cell_box`, or `falx.level`
/// components are present. Returns `Ok(None)` for standard single-file scenes (Cell 0 zero-migration path).
pub fn partition_active_scene(
    project: &DirectoryProject,
) -> Result<Option<falx_build::partition::PartitionedWorld>> {
    let scene = project.active_scene_toml()?;
    falx_build::partition::partition_scene_document(&scene.0, &project.registry, &|p| {
        project
            .files
            .get(p)
            .cloned()
            .ok_or_else(|| Error(format!("missing project file {p}")))
    })
}

/// The edit world consumes one complete document. The ECS requests payloads after mounting.
pub fn cook_active_scene_streaming(
    project: &mut DirectoryProject,
    _platform: CookPlatform,
    _loaded_keys: &mut BTreeMap<AssetUid, String>,
) -> Result<(
    falx_runtime::fileloader::cooked::SceneAsset,
    BTreeMap<AssetUid, CookedAsset>,
    Vec<AssetUid>,
)> {
    Ok((project.preview_scene()?, BTreeMap::new(), Vec::new()))
}

/// Prepare live scripts and documents for one Play map. Return its binary roots separately.
pub fn cook_play_map(
    project: &mut DirectoryProject,
    target: AssetUid,
    platform: CookPlatform,
) -> Result<(
    falx_runtime::fileloader::cooked::SceneAsset,
    BTreeMap<AssetUid, CookedAsset>,
    Vec<AssetUid>,
)> {
    let Some(CookedAsset::Scene(scene)) = cook_requested_document(project, target, platform)?
    else {
        return Err(Error(format!("missing Play scene {target}")));
    };
    Ok((
        scene.clone(),
        BTreeMap::from([(target, CookedAsset::Scene(scene))]),
        Vec::new(),
    ))
}

/// Use unsaved local documents in preference to a server cook. Other UIDs are opaque
/// and can be read directly without a project-wide registry or recursive dependency walk.
pub fn cook_requested_document(
    project: &mut DirectoryProject,
    uid: AssetUid,
    platform: CookPlatform,
) -> Result<Option<CookedAsset>> {
    let mut asset = if uid == project.active_scene {
        let mut scene = project.active_scene_toml()?.to_cooked()?;
        falx_build::mesh_source::project_scene(&mut scene, |uid| project.model(uid))?;
        CookedAsset::Scene(scene)
    } else {
        let Some(rec) = project.registry.get(uid) else {
            return Ok(None);
        };
        if !matches!(
            rec.kind,
            ResourceKind::Scene
                | ResourceKind::UiLayout
                | ResourceKind::Material
                | ResourceKind::AnimationGraph
                | ResourceKind::Behavior
        ) || !can_cook_locally(project, rec)
        {
            return Ok(None);
        }
        LazyCooker::new(&mut project.files, &project.registry).cook_uid(uid, platform)?
    };
    // Full registries validate all field types during cook. A partial editor snapshot
    // already has typed behavior schemas. Play resolves their defaults on binding.
    if !project.is_partial() {
        falx_build::cook::resolve_bindings(&mut asset, &project.registry, &|path| {
            project
                .files
                .get(path)
                .cloned()
                .ok_or_else(|| Error(format!("missing behavior {path}")))
        })?;
    }
    if let CookedAsset::Scene(scene) = &mut asset {
        scene.lighting_path = project.settings.lighting_path;
        scene.post_process = project.settings.post_process;
    }
    Ok(Some(asset))
}

/// Decoding one requested file does not grant ownership of any referenced file.
pub fn decode_cooked_asset_for_project(
    project: &DirectoryProject,
    uid: AssetUid,
    bytes: &[u8],
    loaded_keys: &mut BTreeMap<AssetUid, String>,
) -> Result<(CookedAsset, Vec<AssetUid>)> {
    let cooked = CookedAsset::decode_auto(bytes)?;
    if let Some(key) = asset_residency_key(project, uid) {
        loaded_keys.insert(uid, key);
    }
    Ok((cooked, Vec::new()))
}

/// Cooks the active `SceneAsset` directly from its TOML and incrementally cooks ONLY missing or
/// changed transitive dependencies relative to `loaded_keys`.
pub fn cook_active_scene_delta(
    project: &mut DirectoryProject,
    platform: CookPlatform,
    loaded_keys: &mut BTreeMap<AssetUid, String>,
) -> Result<(
    falx_runtime::fileloader::cooked::SceneAsset,
    BTreeMap<AssetUid, CookedAsset>,
)> {
    let scene = project.preview_scene()?;
    let roots = preview_scene_dependencies(project, &scene);
    let delta = cook_closure_delta(project, &roots, platform, loaded_keys)?;
    Ok((scene, delta))
}

/// Cooks the entire active scene dependency closure for `platform` (for preview or export).
pub fn cook_active_scene_closure(
    project: &mut DirectoryProject,
    platform: CookPlatform,
) -> Result<(
    falx_runtime::fileloader::cooked::SceneAsset,
    BTreeMap<AssetUid, CookedAsset>,
)> {
    project.flush_scene()?;
    let mut cooker = LazyCooker::new(&mut project.files, &project.registry);
    let mut closure = cooker.cook_closure(&[project.active_scene], platform)?;
    let scene = match closure.remove(&project.active_scene) {
        Some(CookedAsset::Scene(s)) => s,
        _ => return Err(Error("active scene failed to cook".into())),
    };
    Ok((scene, closure))
}

fn asset_rel_path(folder: &str, file: &str) -> Result<String> {
    let clean = folder.trim_matches('/');
    let rel = if clean.is_empty() || clean == "assets" {
        format!("assets/{file}")
    } else if clean.starts_with("assets/") {
        format!("{clean}/{file}")
    } else {
        format!("assets/{clean}/{file}")
    };
    validate_path(&rel)?;
    Ok(rel)
}

fn sanitize_file_stem(raw: &str, fallback: &str) -> String {
    let mut s = String::new();
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('_') {
            s.push('_');
        }
    }
    let t = s.trim_matches('_');
    if t.is_empty() {
        fallback.to_owned()
    } else {
        t.to_owned()
    }
}

fn hash_str(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
    })
}
