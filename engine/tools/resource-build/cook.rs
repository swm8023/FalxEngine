use crate::animation_graph;
use crate::ibl::{MAX_REFLECTION_BYTES, companion_paths, cook_hdri_to_ibl, cook_local_reflections};
use crate::import_gltf::{builtin_cube_mesh, builtin_plane_mesh, builtin_sphere_mesh};
use crate::{import_model_clip_with_rest_rig, import_model_source};
use crate::import_texture::cook_texture_with_settings;
use crate::material_v2::{
    MaterialInheritanceGraph, ShaderMaterialHints, shader_material_hints_from_files,
    shader_material_hints_from_store, strip_ghost_textures_for_cook,
};
use crate::meta::{
    AssetMeta, CookPlatform, MetaKind, TEXTURE_SETTINGS_PATH, TextureMeta, TextureSettings,
};
use crate::project::{AnimationToml, ProjectManifest, SceneToml, UiLayoutToml};
use crate::registry::{AssetRecord, AssetRegistry, store_registry};
use crate::volume;
use crate::store::WorkspaceStore;
#[cfg(not(target_arch = "wasm32"))]
use falx_runtime::fileloader::cooked::{FCOOK_ZSTD_MAGIC, is_zstd_fcook};
use falx_runtime::{
    fileloader::{
        cooked::{BehaviorAsset, CookedAsset, FontAsset, IrradianceVolume, TextureAsset},
        material_v2::ResolvedMaterialV2,
        uid::{AssetUid, ResourceKind, builtin_uids},
    },
    foundation::{
        Error, Result,
        binary::{hex_encode, sha256},
    },
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

// v4: single-file RFC 8878 lossless zstd `.fcook` payloads in `.falx/cache/<platform>/<uid>.fcook`
// and `.fpak` v3 entries (decoded transparently across all platforms via `CookedAsset::decode_auto`).
// v5: glTF materials, vertex colors and additional UV sets.
// v7: Scene gameplay overrides (v7), declarative UI layouts, Rust behaviors, and fonts.
// v8: typed per-entity scene and UI documents.
// v9: Rust behavior metadata replaces executable source assets.
// v10: Shader & Material 2.0 (FLXSHD02 / FLXMAT02) with material inheritance graph resolution.
// v11: FLXSHD02 v4 enum keyword reflection, converged StandardLit keywords, and 3-bit Stencil Deferred.
// v12: mesh material-slot tables and per-LOD assignments.
// v13: versioned map directory, hierarchy, and local Cell tables.
// v14: strict logical model sources, unified versioned Map + Cell output.
// v15: Volume source graph checks, spatial bounds and persistent ownership.
// v16: Real shader default_render_state / @lock_static_switches resolution and cook-time ghost texture cleanup.
// v17: shared, versioned Hybrid mesh geometry and model cluster opt-out.
pub const COOKER_VERSION: u32 = 17;
pub mod map;
pub const CACHE_INDEX_VERSION: u32 = 1;
pub const FCOOK_ZSTD_LEVEL: i32 = 3;

/// Compresses raw `.fcook` bytes into Falx's single-file zstd envelope
/// (`FLXZ0001` + `u64 LE` uncompressed byte length + RFC 8878 zstd frame) when compression
/// shrinks the payload (native build/server hosts); passes through untouched on `wasm32`.
pub fn compress_fcook_bytes(raw: Vec<u8>) -> Result<Vec<u8>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if raw.len() < 128 || is_zstd_fcook(&raw) {
            return Ok(raw);
        }
        let compressed = zstd::bulk::compress(&raw, FCOOK_ZSTD_LEVEL)
            .map_err(|e| Error(format!("zstd compress fcook: {e}")))?;
        if 16 + compressed.len() < raw.len() {
            let mut out = Vec::with_capacity(16 + compressed.len());
            out.extend_from_slice(FCOOK_ZSTD_MAGIC);
            out.extend_from_slice(&(raw.len() as u64).to_le_bytes());
            out.extend_from_slice(&compressed);
            Ok(out)
        } else {
            Ok(raw)
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        Ok(raw)
    }
}

/// Encodes `asset` into its canonical single-file `.fcook` storage representation (zstd when smaller).
pub fn encode_fcook_storage(asset: &CookedAsset) -> Result<Vec<u8>> {
    compress_fcook_bytes(asset.encode()?)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CookStats {
    pub cache_hits: usize,
    pub cache_misses: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CacheIndexEntry {
    pub kind: ResourceKind,
    pub source_hash: String,
    pub rule_hash: String,
    pub cooker_version: u32,
    pub content_hash: String,
    pub byte_len: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CacheIndex {
    #[serde(default = "default_cache_index_version")]
    pub version: u32,
    #[serde(default)]
    pub entries: BTreeMap<AssetUid, CacheIndexEntry>,
}

fn default_cache_index_version() -> u32 {
    CACHE_INDEX_VERSION
}

impl Default for CacheIndex {
    fn default() -> Self {
        Self {
            version: CACHE_INDEX_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

impl CacheIndex {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let idx: Self = serde_json::from_slice(bytes).ok()?;
        (idx.version == CACHE_INDEX_VERSION).then_some(idx)
    }

    pub fn to_json_bytes(&self) -> Result<Vec<u8>> {
        serde_json::to_vec_pretty(self).map_err(|e| Error(format!("serialize cache index: {e}")))
    }
}

impl CacheIndexEntry {
    pub fn matches_bytes(&self, bytes: &[u8]) -> bool {
        bytes.len() as u64 == self.byte_len && hex_encode(&sha256(bytes)) == self.content_hash
    }
}

/// Canonical per-UID cooked cache path: `.falx/cache/<platform>/<uid>.fcook`.
pub fn cooked_cache_rel_path(platform: CookPlatform, uid: AssetUid) -> String {
    format!(".falx/cache/{}/{}.fcook", platform.as_str(), uid)
}

/// Canonical per-platform freshness index path: `.falx/cache/<platform>/index.json`.
pub fn cache_index_rel_path(platform: CookPlatform) -> String {
    format!(".falx/cache/{}/index.json", platform.as_str())
}

// Invalidate only the affected sub-asset kind within a shared model source.
fn imported_rule_hash(kind: ResourceKind, rule: String) -> String {
    match kind {
        ResourceKind::Mesh => format!("mesh-hybrid{}:{rule}", falx_runtime::fileloader::hybrid::HYBRID_VERSION),
        ResourceKind::AnimationClip => format!("clip-anm3:{rule}"),
        // Older embedded materials dropped the StandardLit coat and glass masks.
        ResourceKind::Material => format!("mat-layer-maps1:{rule}"),
        _ => rule,
    }
}

fn native_rule_hash(kind: ResourceKind) -> String {
    match kind {
        ResourceKind::AnimationClip => "clip-tracks3".into(),
        _ => "native".into(),
    }
}

/// Computes the effective platform rule hash for `record` from a `WorkspaceStore`.
pub fn record_rule_hash(
    store: &dyn WorkspaceStore,
    record: &AssetRecord,
    platform: CookPlatform,
) -> Result<String> {
    if let Some(meta_path) = &record.meta_file {
        let meta_bytes = store.read_file(meta_path)?;
        let meta = AssetMeta::parse(meta_path, &meta_bytes)?;
        Ok(imported_rule_hash(
            record.kind,
            meta.rule_hash_with_settings(platform, &TextureSettings::load(store)?),
        ))
    } else if record.kind == ResourceKind::Scene {
        volume::scene_rule_hash(&store_registry(store)?, record.uid, |p| store.read_file(p))
    } else if record.kind.is_volume() {
        volume::rule_hash(&store_registry(store)?, record, |p| store.read_file(p))
    } else if record.kind == ResourceKind::AnimationGraph {
        animation_graph::rule_hash_recursive(
            &store_registry(store)?,
            record,
            &store.read_file(&record.source_file)?,
            |path| store.read_file(path),
            |path| store.file_hash_prefix(path),
        )
    } else if record.kind == ResourceKind::Material && !record.is_builtin {
        let graph = MaterialInheritanceGraph::from_store(store)?;
        let mat_hash = graph.effective_source_hash(record.uid)?;
        let shader_hash = graph
            .root_shader_uid(record.uid)
            .ok()
            .and_then(|suid| {
                store_registry(store)
                    .ok()
                    .and_then(|reg| shader_material_hints_from_store(store, &reg, suid).source_hash)
            })
            .unwrap_or_default();
        Ok(format!("mat2:{mat_hash}:{shader_hash}"))
    } else {
        Ok(native_rule_hash(record.kind))
    }
}

/// Cooks `record` directly from `store` without consulting or mutating cache files.
pub fn cook_record_uncached(
    store: &dyn WorkspaceStore,
    record: &AssetRecord,
    platform: CookPlatform,
) -> Result<CookedAsset> {
    if record.is_builtin {
        return cook_builtin(record.uid);
    }
    if record.kind == ResourceKind::Scene {
        return volume::cook_scene(&store_registry(store)?, record, |p| store.read_file(p));
    }
    if record.kind.is_volume() {
        return volume::cook(&store_registry(store)?, record, |p| store.read_file(p));
    }
    if record.kind == ResourceKind::AnimationGraph {
        let registry = store_registry(store)?;
        let bytes = store.read_file(&record.source_file)?;
        return animation_graph::cook(&registry, record, &bytes, |uid| {
            cook_record_uncached(store, &registry.records[&uid], platform)
        });
    }
    if record.meta_file.is_none() && record.kind == ResourceKind::Material {
        let graph = MaterialInheritanceGraph::from_store(store)?;
        let registry = store_registry(store)?;
        let (mut resolved, hints) = graph.resolve_with_hints(record.uid, |shader_uid| {
            shader_material_hints_from_store(store, &registry, shader_uid)
        })?;
        strip_ghost_textures_for_cook(&mut resolved, &hints);
        return Ok(CookedAsset::Material(resolved));
    }
    let src_bytes = store.read_file(&record.source_file)?;
    let settings = if record.kind == ResourceKind::Texture {
        TextureSettings::load(store)?
    } else {
        TextureSettings::default()
    };
    cook_record_with_bytes(
        record,
        &src_bytes,
        platform,
        &settings,
        &|p| store.read_file(p),
        &mut |p, bytes| store.publish_immutable(p, bytes),
        &|path, max_bytes| {
            if !store.exists(path) {
                return Ok(None);
            }
            if store.file_len(path)? > max_bytes as u64 {
                return Err(Error(format!("{path}: environment companion exceeds size limit")));
            }
            store.read_file(path).map(Some)
        },
    )
}

/// A missing slot on a multi-part mesh is positional. Giving every unknown
/// range the same name would make an edit to one part affect all of them.
fn inferred_slot(source: Option<AssetUid>, single_part: bool) -> String {
    match source.filter(|uid| !uid.is_nil()) {
        Some(id) => id.to_string(),
        None if single_part => "main".to_owned(),
        None => String::new(),
    }
}

/// Both import and Cook must agree on slot identity, variant, and material.
pub(crate) fn imported_geometry(
    mesh_entry: &crate::import_gltf::ImportedGltfMesh,
    model_meta: &crate::meta::ModelMeta,
) -> falx_runtime::fileloader::cooked::GeometryInfo {
    let mut info = mesh_entry.mesh.geometry_info();
    let single_part = info.ranges.len() == 1;
    for (slot_idx, submesh) in info.ranges.iter_mut().enumerate() {
        if submesh.id.is_empty() {
            // Identify the original material, never the selected variant,
            // an extracted replacement, the mesh name or a geometry index.
            let source = mesh_entry.material_slots[slot_idx]
                .and_then(|i| {
                    model_meta
                        .sub_assets
                        .iter()
                        .find(|s| s.kind == ResourceKind::Material && s.source_index == i as u32)
                })
                .map(|s| s.uid);
            submesh.id = inferred_slot(source, single_part);
        }
        let slot_key = format!("{}:{}", mesh_entry.name, slot_idx);
        let logical_key = (!submesh.id.is_empty()).then(|| format!("slot:{}", submesh.id));
        if let Some(&overridden) = logical_key
            .as_ref()
            .and_then(|key| model_meta.material_overrides.get(key))
            .or_else(|| model_meta.material_overrides.get(&slot_key))
            .or_else(|| model_meta.material_overrides.get(&submesh.display_name))
        {
            submesh.default_material = Some(overridden);
        } else if let Some(mat_idx) = model_meta
            .active_variant
            .and_then(|id| mesh_entry.variants.get(slot_idx)?.get(&id))
            .or_else(|| mesh_entry.material_slots.get(slot_idx)?.as_ref())
        {
            if let Some(mat_sub) = model_meta
                .sub_assets
                .iter()
                .find(|s| s.kind == ResourceKind::Material && s.source_index == *mat_idx as u32)
            {
                submesh.default_material = Some(mat_sub.extracted_to.unwrap_or(mat_sub.uid));
            }
        } else {
            submesh.default_material = Some(builtin_uids::default_material());
        }
    }
    info
}

fn cook_record_with_bytes<T: AsRef<[u8]>>(
    record: &AssetRecord,
    src_bytes: &[u8],
    platform: CookPlatform,
    settings: &TextureSettings,
    read_rel: &dyn Fn(&str) -> Result<Vec<u8>>,
    publish_geometry: &mut dyn FnMut(&str, &[u8]) -> Result<()>,
    read_companion: &dyn Fn(&str, usize) -> Result<Option<T>>,
) -> Result<CookedAsset> {
    if record.meta_file.is_none() {
        return match record.kind {
            ResourceKind::Material => Err(Error(
                "native materials must be cooked through MaterialInheritanceGraph".into(),
            )),
            ResourceKind::AnimationClip => {
                let raw = AnimationToml::parse(&record.source_file, src_bytes)?.to_cooked()?;
                let (compressed, _) = crate::anim_compress::compress_for_cook(
                    &raw,
                    None,
                    crate::anim_compress::CompressionTier::Standard,
                )?;
                Ok(CookedAsset::AnimationClip(
                    falx_runtime::fileloader::cooked::AnimationClipAsset::from_compressed(
                        compressed,
                    ),
                ))
            }
            ResourceKind::UiLayout => Ok(CookedAsset::UiLayout(
                UiLayoutToml::parse(&record.source_file, src_bytes)?.to_cooked()?,
            )),
            other => Err(Error(format!("cannot cook native asset kind {other:?}"))),
        };
    }

    let meta_path = record.meta_file.as_deref().unwrap();
    let meta_bytes = read_rel(meta_path)?;
    let meta = AssetMeta::parse(meta_path, &meta_bytes)?;

    match meta.kind {
        MetaKind::Texture => {
            let tex_meta = meta
                .texture
                .as_ref()
                .ok_or_else(|| Error(format!("{meta_path}: missing [texture] settings")))?;
            let tex = cook_texture_with_settings(
                &record.source_file,
                src_bytes,
                tex_meta,
                platform,
                settings,
            )?;
            Ok(CookedAsset::Texture(tex))
        }
        MetaKind::Hdri => {
            let hdri_meta = meta.hdri.clone().unwrap_or_default();
            let [grid, capture] = companion_paths(&record.source_file);
            let volume = read_companion(&grid, IrradianceVolume::MAX_BYTES)?
                .map(|bytes| IrradianceVolume::decode(bytes.as_ref()))
                .transpose()
                .map_err(|e| Error(format!("{grid}: {e}")))?;
            let reflections = read_companion(&capture, MAX_REFLECTION_BYTES)?
                .map(|bytes| cook_local_reflections(bytes.as_ref()))
                .transpose()
                .map_err(|e| Error(format!("{capture}: {e}")))?;
            let mut ibl = cook_hdri_to_ibl(src_bytes, &hdri_meta)?;
            ibl.irradiance_volume = volume;
            ibl.local_reflections = reflections;
            Ok(CookedAsset::Ibl(ibl))
        }
        MetaKind::Behavior => {
            let source = std::str::from_utf8(src_bytes)
                .map_err(|e| {
                    Error(format!(
                        "{}: invalid UTF-8 behavior: {e}",
                        record.source_file
                    ))
                })?
                .to_owned();
            let asset = BehaviorAsset::from_rust(record.package_path.as_str(), &source)?;
            Ok(CookedAsset::Behavior(asset))
        }
        MetaKind::Font => {
            let asset = FontAsset {
                name: record.package_path.as_str().to_owned(),
                bytes: src_bytes.to_vec(),
            };
            asset.validate()?;
            Ok(CookedAsset::Font(asset))
        }
        MetaKind::Model => {
            let model_meta = meta.model.as_ref().cloned().unwrap_or_default();
            if record.kind == ResourceKind::AnimationClip {
                let (raw, rest_rig) = import_model_clip_with_rest_rig(
                    &record.source_file,
                    src_bytes,
                    model_meta.scale,
                    record.sub_index.unwrap_or(0) as usize,
                    &|ext| read_rel(ext).ok(),
                )?;
                let tier = model_meta.animation_compression.tier_for(&raw.name);
                let (compressed, _) =
                    crate::anim_compress::compress_for_cook(&raw, Some(&rest_rig), tier)?;
                return Ok(CookedAsset::AnimationClip(
                    falx_runtime::fileloader::cooked::AnimationClipAsset::from_compressed(
                        compressed,
                    ),
                ));
            }
            let imported = import_model_source(
                &record.source_file,
                src_bytes,
                model_meta.scale,
                model_meta.generate_tangents,
                &|ext| read_rel(ext).ok(),
            )?;
            let sub_index = record.sub_index.unwrap_or(0) as usize;
            match record.kind {
                ResourceKind::Mesh => {
                    let mesh_entry = imported.meshes.get(sub_index).ok_or_else(|| {
                        Error(format!(
                            "{}: missing mesh sub-asset index {sub_index}",
                            record.source_file
                        ))
                    })?;
                    let info = imported_geometry(mesh_entry, &model_meta);
                    let mut mesh = imported.meshes.into_iter().nth(sub_index).unwrap().mesh;
                    crate::hybrid_cache::resolve_geometry(
                        crate::hybrid_cache::source_geometry(&record.source_file, sub_index),
                        &mut mesh,
                        &model_meta,
                        read_rel,
                        publish_geometry,
                    )?;
                    for (submesh, slot) in mesh.submeshes.iter_mut().zip(info.ranges) {
                        submesh.slot_id = slot.id;
                        submesh.default_material = slot.default_material;
                    }
                    Ok(CookedAsset::Mesh(mesh))
                }
                ResourceKind::Material => {
                    let mat_entry = imported.materials.get(sub_index).ok_or_else(|| {
                        Error(format!(
                            "{}: missing material sub-asset index {sub_index}",
                            record.source_file
                        ))
                    })?;
                    let mut mat = mat_entry.resolve(|image| {
                        let idx = image as u32;
                        model_meta
                            .sub_assets
                            .iter()
                            .find(|s| s.kind == ResourceKind::Texture && s.source_index == idx)
                            .map(|s| s.extracted_to.unwrap_or(s.uid))
                    });
                    if let Some(hints) = ShaderMaterialHints::for_builtin(mat.shader_uid) {
                        strip_ghost_textures_for_cook(&mut mat, &hints);
                    }
                    Ok(CookedAsset::Material(mat))
                }
                ResourceKind::Texture => {
                    let img = imported.images.get(sub_index).ok_or_else(|| {
                        Error(format!(
                            "{}: missing embedded texture index {sub_index}",
                            record.source_file
                        ))
                    })?;
                    let tex_meta = TextureMeta::for_type(imported.info.texture_types[sub_index]);
                    let ext_hint = if img.mime_type.contains("jpeg") {
                        format!("{}.jpg", img.name)
                    } else {
                        format!("{}.png", img.name)
                    };
                    let tex = cook_texture_with_settings(
                        &ext_hint, &img.bytes, &tex_meta, platform, settings,
                    )?;
                    Ok(CookedAsset::Texture(tex))
                }
                other => Err(Error(format!("unsupported model sub-asset kind {other:?}"))),
            }
        }
    }
}

/// On-demand per-platform cooker backed by any `WorkspaceStore` (such as `DiskWorkspaceStore`).
/// Stores one atomic `.fcook` file per UID at `.falx/cache/<platform>/<uid>.fcook` and tracks
/// freshness in `.falx/cache/<platform>/index.json`.
pub struct DiskCooker<'a> {
    store: &'a dyn WorkspaceStore,
    registry: &'a AssetRegistry,
    indices: BTreeMap<CookPlatform, CacheIndex>,
    pub stats: CookStats,
}

impl<'a> DiskCooker<'a> {
    pub fn new(store: &'a dyn WorkspaceStore, registry: &'a AssetRegistry) -> Self {
        Self {
            store,
            registry,
            indices: BTreeMap::new(),
            stats: CookStats::default(),
        }
    }

    fn load_index(&mut self, platform: CookPlatform) -> &mut CacheIndex {
        self.indices.entry(platform).or_insert_with(|| {
            let path = cache_index_rel_path(platform);
            self.store
                .read_file(&path)
                .ok()
                .and_then(|b| CacheIndex::parse(&b))
                .unwrap_or_default()
        })
    }

    fn save_index(&mut self, platform: CookPlatform) -> Result<()> {
        let bytes = self.load_index(platform).to_json_bytes()?;
        self.store
            .write_file_atomic(&cache_index_rel_path(platform), &bytes)
    }

    /// Returns `(kind, encoded_fcook_bytes, content_hash_hex)` for `uid`, hitting
    /// `.falx/cache/<platform>/<uid>.fcook` if fresh or cooking & atomically caching on miss.
    pub fn cook_uid_bytes(
        &mut self,
        uid: AssetUid,
        platform: CookPlatform,
    ) -> Result<(ResourceKind, Vec<u8>, String)> {
        let record = self
            .registry
            .get(uid)
            .ok_or_else(|| Error(format!("unregistered asset uid {uid}")))?
            .clone();

        if record.is_builtin {
            let cooked = cook_builtin(uid)?;
            let encoded = encode_fcook_storage(&cooked)?;
            let content_hash = hex_encode(&sha256(&encoded));
            return Ok((record.kind, encoded, content_hash));
        }

        let graph = (record.kind == ResourceKind::AnimationGraph)
            .then(|| self.store.read_file(&record.source_file))
            .transpose()?;
        let rule_hash = if record.kind == ResourceKind::Scene {
            volume::scene_rule_hash(self.registry, uid, |p| self.store.read_file(p))?
        } else if record.kind.is_volume() {
            volume::rule_hash(self.registry, &record, |p| self.store.read_file(p))?
        } else if let Some(bytes) = &graph {
            animation_graph::rule_hash_recursive(
                self.registry,
                &record,
                bytes,
                |p| self.store.read_file(p),
                |p| self.store.file_hash_prefix(p),
            )?
        } else {
            record_rule_hash(self.store, &record, platform)?
        };
        let cache_path = cooked_cache_rel_path(platform, uid);

        let hit_entry = self
            .load_index(platform)
            .entries
            .get(&uid)
            .filter(|entry| {
                entry.kind == record.kind
                    && entry.source_hash == record.source_hash
                    && entry.rule_hash == rule_hash
                    && entry.cooker_version == COOKER_VERSION
            })
            .cloned();

        if let Some(entry) = hit_entry
            && self.store.file_len(&cache_path).ok() == Some(entry.byte_len)
            && let Ok(bytes) = self.store.read_file(&cache_path)
            && entry.matches_bytes(&bytes)
        {
            self.stats.cache_hits += 1;
            return Ok((record.kind, bytes, entry.content_hash));
        }

        let cooked = if record.kind == ResourceKind::Scene {
            volume::cook_scene(self.registry, &record, |p| self.store.read_file(p))?
        } else if record.kind.is_volume() {
            volume::cook(self.registry, &record, |p| self.store.read_file(p))?
        } else if let Some(bytes) = graph {
            let registry = self.registry;
            animation_graph::cook(registry, &record, &bytes, |dep| {
                self.cook_uid(dep, platform)
            })?
        } else {
            cook_record_uncached(self.store, &record, platform)?
        };
        let encoded = encode_fcook_storage(&cooked)?;
        let content_hash = hex_encode(&sha256(&encoded));
        let byte_len = encoded.len() as u64;
        self.store.write_file_atomic(&cache_path, &encoded)?;
        self.load_index(platform).entries.insert(
            uid,
            CacheIndexEntry {
                kind: record.kind,
                source_hash: record.source_hash,
                rule_hash,
                cooker_version: COOKER_VERSION,
                content_hash: content_hash.clone(),
                byte_len,
            },
        );
        self.save_index(platform)?;
        self.stats.cache_misses += 1;
        Ok((record.kind, encoded, content_hash))
    }

    pub fn cook_uid(&mut self, uid: AssetUid, platform: CookPlatform) -> Result<CookedAsset> {
        let (kind, bytes, _) = self.cook_uid_bytes(uid, platform)?;
        CookedAsset::decode(kind, &bytes)
    }

    pub fn cook_closure(
        &mut self,
        roots: &[AssetUid],
        platform: CookPlatform,
    ) -> Result<BTreeMap<AssetUid, CookedAsset>> {
        let registry = self.registry;
        cook_project(roots, platform, registry, |uid| {
            let mut cooked = self.cook_uid(uid, platform)?;
            resolve_bindings(&mut cooked, registry, &|path| self.store.read_file(path))?;
            Ok(cooked)
        })
    }
}

/// Logical model UIDs in a scene are not payloads. Traverse the exact resources
/// encoded in the Cell, even for a map containing only the resident Cell.
fn cook_project(
    roots: &[AssetUid],
    platform: CookPlatform,
    registry: &AssetRegistry,
    mut load: impl FnMut(AssetUid) -> Result<CookedAsset>,
) -> Result<BTreeMap<AssetUid, CookedAsset>> {
    let mut output = BTreeMap::new();
    let mut queue = roots.to_vec();
    let mut visited = BTreeSet::new();
    while let Some(uid) = queue.pop() {
        if !visited.insert(uid)
            || registry
                .get(uid)
                .is_some_and(|r| r.kind == ResourceKind::ShaderLibrary)
        {
            continue;
        }
        let asset = load(uid)?;
        if let CookedAsset::Scene(scene) = &asset {
            let map = map::release_map(uid, scene, registry, platform, &mut load)?;
            crate::pak::validate_column_map(&map)?;
            queue.extend(map.dependencies);
            for (id, bytes) in map.cells {
                let cell = CookedAsset::decode(ResourceKind::Cell, &bytes)?;
                if registry.get(id).is_some() || output.insert(id, cell).is_some() {
                    return Err(Error(format!("Cell UID collision {id}")));
                }
            }
            let entry = crate::partition::world_manifest_uid_for_scene(uid);
            if registry.get(entry).is_some()
                || output
                    .insert(entry, CookedAsset::Map(map.entry.into()))
                    .is_some()
            {
                return Err(Error(format!("map entry UID collision {entry}")));
            }
        } else {
            queue.extend(asset.dependencies());
        }
        output.insert(uid, asset);
    }
    validate_dual_state_lightmaps(&output)?;
    Ok(output)
}

/// Validate the final platform texture, including cache hits and partitioned scenes.
/// A page may be shared by many renderers, so scan its AO channel only once.
fn validate_dual_state_lightmaps(assets: &BTreeMap<AssetUid, CookedAsset>) -> Result<()> {
    use falx_runtime::fileloader::cooked::{CookedPixelFormat, Lightmap};

    let mut checked = BTreeSet::new();
    for asset in assets.values() {
        let rows = match asset {
            CookedAsset::Scene(scene) => &scene.entities,
            CookedAsset::Cell(cell) => &cell.entities,
            // The source Scene above already covers each emitted Cell.
            _ => continue,
        };
        for row in rows {
            let Some(map) = row.read::<Lightmap>()? else {
                continue;
            };
            if !map.dual_state || !checked.insert(map.texture) {
                continue;
            }
            let uid = map.texture;
            let Some(CookedAsset::Texture(tex)) = assets.get(&uid) else {
                return Err(Error(format!("entity {}: missing dual-state lightmap {uid}", row.id)));
            };
            tex.validate()?;
            if !Lightmap::supports_dual_state(tex.dimension, tex.format, tex.width) {
                return Err(Error(format!(
                    "dual-state lightmap {uid} needs two equal block-aligned linear LDR pages, got {:?} {:?} {}x{}",
                    tex.dimension, tex.format, tex.width, tex.height
                )));
            }
            // Level zero is the only sampled level. Lossy block formats may
            // quantize the same alpha differently for different RGB values.
            if tex.format == CookedPixelFormat::Rgba8Unorm {
                for row in tex.mips[0].data.chunks_exact(tex.width as usize * 4) {
                    let (a, b) = row.split_at(row.len() / 2);
                    if !a.chunks_exact(4).zip(b.chunks_exact(4)).all(|(a, b)| a[3] == b[3]) {
                        return Err(Error(format!("dual-state lightmap {uid} has mismatched AO alpha")));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Content-addressed per-platform lazy cooker backed by `.falx/cache/<platform>/<uid>.fcook`
/// and `.falx/cache/<platform>/index.json` inside an in-memory file map.
pub struct LazyCooker<'a> {
    pub files: &'a mut BTreeMap<String, Vec<u8>>,
    pub registry: &'a AssetRegistry,
    pub stats: CookStats,
}

impl<'a> LazyCooker<'a> {
    pub fn new(files: &'a mut BTreeMap<String, Vec<u8>>, registry: &'a AssetRegistry) -> Self {
        Self {
            files,
            registry,
            stats: CookStats::default(),
        }
    }

    pub fn cache_path(&self, record: &AssetRecord, platform: CookPlatform) -> Result<String> {
        Ok(cooked_cache_rel_path(platform, record.uid))
    }

    fn texture_settings(&self) -> Result<TextureSettings> {
        self.files
            .get(TEXTURE_SETTINGS_PATH)
            .map(|bytes| TextureSettings::parse(bytes))
            .transpose()
            .map(Option::unwrap_or_default)
    }

    fn read_file(&self, path: &str) -> Result<Vec<u8>> {
        self.files
            .get(path)
            .cloned()
            .ok_or_else(|| Error(format!("missing workspace file {path}")))
    }

    fn rule_hash(&self, record: &AssetRecord, platform: CookPlatform) -> Result<String> {
        if let Some(meta_path) = &record.meta_file {
            let meta_bytes = self
                .files
                .get(meta_path)
                .ok_or_else(|| Error(format!("missing meta file {meta_path}")))?;
            Ok(imported_rule_hash(
                record.kind,
                AssetMeta::parse(meta_path, meta_bytes)?
                    .rule_hash_with_settings(platform, &self.texture_settings()?),
            ))
        } else if record.kind == ResourceKind::Scene {
            volume::scene_rule_hash(self.registry, record.uid, |p| self.read_file(p))
        } else if record.kind.is_volume() {
            volume::rule_hash(self.registry, record, |p| self.read_file(p))
        } else if record.kind == ResourceKind::AnimationGraph {
            let read = |path: &str| {
                self.files
                    .get(path)
                    .ok_or_else(|| Error(format!("missing workspace file {path}")))
            };
            animation_graph::rule_hash_recursive(
                self.registry,
                record,
                read(&record.source_file)?,
                |p| read(p).cloned(),
                |p| Ok(hex_encode(&sha256(read(p)?)[..16])),
            )
        } else if record.kind == ResourceKind::Material && !record.is_builtin {
            let graph = MaterialInheritanceGraph::from_files(self.files)?;
            let mat_hash = graph.effective_source_hash(record.uid)?;
            let shader_hash = graph
                .root_shader_uid(record.uid)
                .ok()
                .and_then(|suid| {
                    shader_material_hints_from_files(self.files, self.registry, suid).source_hash
                })
                .unwrap_or_default();
            Ok(format!("mat2:{mat_hash}:{shader_hash}"))
        } else {
            Ok(native_rule_hash(record.kind))
        }
    }

    pub fn cook_by_path(
        &mut self,
        package_path: &str,
        platform: CookPlatform,
    ) -> Result<(AssetUid, CookedAsset)> {
        let uid = self
            .registry
            .resolve_path(package_path)
            .ok_or_else(|| Error(format!("unregistered package path {package_path}")))?;
        let cooked = self.cook_uid(uid, platform)?;
        Ok((uid, cooked))
    }

    /// Decode one texture for direct GPU upload without persisting a second
    /// copy of all mip levels in the in-memory authoring directory.
    pub fn preview_texture(&self, uid: AssetUid, platform: CookPlatform) -> Result<TextureAsset> {
        let record = self
            .registry
            .get(uid)
            .filter(|r| r.kind == ResourceKind::Texture && !r.is_builtin)
            .ok_or_else(|| Error(format!("unregistered preview texture {uid}")))?;
        match self.cook_uncached(record, platform, &mut |_, _| Ok(()))? {
            CookedAsset::Texture(tex) => Ok(tex),
            _ => Err(Error(format!("invalid preview texture {uid}"))),
        }
    }

    pub fn cook_uid(&mut self, uid: AssetUid, platform: CookPlatform) -> Result<CookedAsset> {
        let record = self
            .registry
            .get(uid)
            .ok_or_else(|| Error(format!("unregistered asset uid {uid}")))?
            .clone();

        if record.is_builtin {
            return cook_builtin(uid);
        }

        let rule_hash = self.rule_hash(&record, platform)?;
        let cache_key = cooked_cache_rel_path(platform, uid);
        let index_key = cache_index_rel_path(platform);
        let load_index = |files: &BTreeMap<String, Vec<u8>>| {
            files
                .get(&index_key)
                .and_then(|b| CacheIndex::parse(b))
                .unwrap_or_default()
        };
        let mut index = load_index(self.files);

        if let Some(entry) = index.entries.get(&uid)
            && entry.kind == record.kind
            && entry.source_hash == record.source_hash
            && entry.rule_hash == rule_hash
            && entry.cooker_version == COOKER_VERSION
            && let Some(cached_bytes) = self.files.get(&cache_key)
            && entry.matches_bytes(cached_bytes)
        {
            self.stats.cache_hits += 1;
            return CookedAsset::decode(record.kind, cached_bytes);
        }

        let cooked = if record.kind == ResourceKind::AnimationGraph {
            let bytes = self.files[&record.source_file].clone();
            let registry = self.registry;
            let graph = animation_graph::cook(registry, &record, &bytes, |dep| {
                self.cook_uid(dep, platform)
            })?;
            // Recursive Cook may have published new dependency entries.
            index = load_index(self.files);
            graph
        } else {
            let mut derived = None;
            let asset = self.cook_uncached(&record, platform, &mut |path, bytes| {
                derived = Some((path.to_owned(), bytes.to_vec()));
                Ok(())
            })?;
            if let Some((path, bytes)) = derived {
                self.files.insert(path, bytes);
            }
            asset
        };
        let encoded = encode_fcook_storage(&cooked)?;
        let content_hash = hex_encode(&sha256(&encoded));
        let byte_len = encoded.len() as u64;
        self.files.insert(cache_key, encoded);
        index.entries.insert(
            uid,
            CacheIndexEntry {
                kind: record.kind,
                source_hash: record.source_hash,
                rule_hash,
                cooker_version: COOKER_VERSION,
                content_hash,
                byte_len,
            },
        );
        self.files.insert(index_key, index.to_json_bytes()?);
        self.stats.cache_misses += 1;
        Ok(cooked)
    }

    /// Recursively cooks `roots` and all transitive `AssetUid` dependencies for `platform`.
    pub fn cook_closure(
        &mut self,
        roots: &[AssetUid],
        platform: CookPlatform,
    ) -> Result<BTreeMap<AssetUid, CookedAsset>> {
        let registry = self.registry;
        cook_project(roots, platform, registry, |uid| {
            let mut cooked = self.cook_uid(uid, platform)?;
            resolve_bindings(&mut cooked, registry, &|path| {
                self.files
                    .get(path)
                    .cloned()
                    .ok_or_else(|| Error(format!("missing behavior {path}")))
            })?;
            Ok(cooked)
        })
    }

    fn cook_uncached(
        &self,
        record: &AssetRecord,
        platform: CookPlatform,
        publish_geometry: &mut dyn FnMut(&str, &[u8]) -> Result<()>,
    ) -> Result<CookedAsset> {
        if record.kind == ResourceKind::Scene {
            return volume::cook_scene(self.registry, record, |p| self.read_file(p));
        }
        if record.kind.is_volume() {
            return volume::cook(self.registry, record, |p| self.read_file(p));
        }
        if record.meta_file.is_none() && record.kind == ResourceKind::Material {
            let graph = MaterialInheritanceGraph::from_files(self.files)?;
            let (mut resolved, hints) = graph.resolve_with_hints(record.uid, |shader_uid| {
                shader_material_hints_from_files(self.files, self.registry, shader_uid)
            })?;
            strip_ghost_textures_for_cook(&mut resolved, &hints);
            return Ok(CookedAsset::Material(resolved));
        }
        let src_bytes = self
            .files
            .get(&record.source_file)
            .ok_or_else(|| Error(format!("missing source file {}", record.source_file)))?;
        cook_record_with_bytes(
            record,
            src_bytes,
            platform,
            &self.texture_settings()?,
            &|p| self.read_file(p),
            publish_geometry,
            &|path, _| Ok(self.files.get(path)),
        )
    }
}

/// Resolve declared properties on a game snapshot only. Source overrides remain sparse.
/// A cached scene can be reused after a behavior edit because this runs after the cache lookup.
pub fn resolve_bindings(
    asset: &mut CookedAsset,
    registry: &AssetRegistry,
    read_behavior: &dyn Fn(&str) -> Result<Vec<u8>>,
) -> Result<()> {
    let rows = match asset {
        CookedAsset::Scene(scene) => &mut scene.entities,
        CookedAsset::Cell(cell) => &mut cell.entities,
        CookedAsset::UiLayout(ui) => &mut ui.nodes,
        _ => return Ok(()),
    };
    resolve_rows(rows, registry, read_behavior)
}

/// Freeze the same rows used for model discovery and for encoding. The column
/// filter preserves authored sibling keys when removing editor-only subtrees.
pub fn resolve_map_source(
    scene: &mut SceneToml,
    purpose: falx_runtime::fileloader::world_format::cell_codec::Purpose,
    columns: &crate::partition::ColumnCook,
    registry: &AssetRegistry,
    read_behavior: &dyn Fn(&str) -> Result<Vec<u8>>,
) -> Result<()> {
    scene.0 = crate::partition::column_source(scene, purpose, &columns.registry)?;
    resolve_rows(&mut scene.entities, registry, read_behavior)?;
    columns.stage_collisions(scene, registry, purpose, read_behavior)
}

fn resolve_rows(
    rows: &mut [falx_runtime::fileloader::ecs_asset::Record],
    registry: &AssetRegistry,
    read_behavior: &dyn Fn(&str) -> Result<Vec<u8>>,
) -> Result<()> {
    use falx_runtime::{
        fileloader::ecs_asset::Document,
        gameplay::properties,
        scene::components::{Behaviors, registry as components},
    };
    let mut sources = BTreeMap::new();
    for row in rows.iter_mut() {
        for (key, value) in &row.components {
            for (name, kind) in components().get(key)?.fields {
                let Some(expected) = kind.strip_prefix("asset:") else {
                    continue;
                };
                let field = &value[*name];
                let values: Vec<_> = match field {
                    serde_json::Value::Array(a) => a
                        .iter()
                        .filter_map(|v| v.as_str())
                        .filter(|uid| !uid.is_empty())
                        .collect(),
                    serde_json::Value::Object(_) => field["texture"].as_str().into_iter().collect(),
                    _ => field.as_str().into_iter().collect(),
                };
                for uid in values {
                    let target = AssetUid::parse(uid)?;
                    // A renderer references its logical model. A multi-LOD
                    // model does not need a same-UID geometry asset.
                    let valid = if key == "falx.mesh_renderer" && *name == "mesh" {
                        registry.model(target).is_some()
                    } else {
                        registry
                            .get(target)
                            .is_some_and(|r| format!("{:?}", r.kind) == expected)
                    };
                    if !valid {
                        return Err(Error(format!(
                            "entity {} {key}.{name}: expected {expected} asset {target}",
                            row.id
                        )));
                    }
                }
            }
        }
        let Some(mut list) = row.read::<Behaviors>()? else {
            continue;
        };
        for b in &mut list.bindings {
            let location = format!("entity {} binding {}", row.id, b.key);
            let rec = registry
                .get(b.behavior)
                .filter(|r| r.kind == ResourceKind::Behavior)
                .ok_or_else(|| Error(format!("{location}: missing Rust asset {}", b.behavior)))?;
            let path = &rec.source_file;
            if let std::collections::btree_map::Entry::Vacant(e) = sources.entry(b.behavior) {
                let source = String::from_utf8(read_behavior(path)?)
                    .map_err(|err| Error(format!("{path}: {err}")))?;
                e.insert(source);
            }
            let values = properties::resolve(&sources[&b.behavior], &b.overrides)
                .map_err(|err| Error(format!("{path} {location}: {err}")))?;
            // Include typed asset and entity defaults in the dependency graph for this instance.
            for (name, v) in values {
                if v.is_object() {
                    b.overrides.insert(name, v);
                }
            }
        }
        row.put(list);
    }
    Document::check_entity_refs("play", rows)
}

/// Every scene is a possible map transition. Only live components pull in behaviors and UI.
pub fn collect_project_export_roots(
    manifest: &ProjectManifest,
    registry: &AssetRegistry,
) -> Vec<AssetUid> {
    let mut roots = BTreeSet::new();
    for uid in manifest.referenced_uids() {
        if registry.get(uid).is_some() {
            roots.insert(uid);
        }
    }
    for rec in registry.records.values() {
        if !rec.is_builtin && rec.kind == ResourceKind::Scene {
            roots.insert(rec.uid);
        }
    }
    roots.into_iter().collect()
}

pub fn cook_builtin(uid: AssetUid) -> Result<CookedAsset> {
    if uid == builtin_uids::cube_mesh() {
        Ok(CookedAsset::Mesh(builtin_cube_mesh()))
    } else if uid == builtin_uids::plane_mesh() {
        Ok(CookedAsset::Mesh(builtin_plane_mesh()))
    } else if uid == builtin_uids::sphere_mesh() {
        Ok(CookedAsset::Mesh(builtin_sphere_mesh(24, 32)))
    } else if uid == builtin_uids::default_material() {
        Ok(CookedAsset::Material(
            ResolvedMaterialV2::default_standard_lit(),
        ))
    } else if uid == builtin_uids::default_unlit_material() {
        Ok(CookedAsset::Material(ResolvedMaterialV2::default_unlit()))
    } else {
        Err(Error(format!("unknown builtin asset uid {uid}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meta::TexturePlatformRule;
    use crate::registry::scan_store;
    use crate::store::DiskWorkspaceStore;
    use falx_runtime::fileloader::cooked::CookedPixelFormat;
    use std::fs;
    use std::time::UNIX_EPOCH;

    #[test]
    fn irradiance_and_local_reflection_companions_invalidate_both_cookers_without_changing_ibl_uid() {
        use crate::registry::scan_workspace;
        use crate::store::MemoryWorkspaceStore;
        use falx_runtime::foundation::binary::Writer;

        const VOLUME: &str = "assets/env/sky.hdr.irradiance.bin";
        const CAPTURE: &str = "assets/env/sky.hdr.reflections.bin";
        let uid = AssetUid::deterministic("test", "sky");
        let mut meta = AssetMeta::new_hdri(uid);
        meta.hdri = Some(crate::meta::HdriMeta {
            skybox_size: 16,
            irradiance_size: 8,
            prefilter_size: 16,
            brdf_lut_size: 16,
        });
        let mut files = BTreeMap::from([
            ("assets/env/sky.hdr".into(), crate::ibl::generate_studio_hdr(8, 4)),
            ("assets/env/sky.hdr.meta".into(), meta.to_toml_bytes().unwrap()),
        ]);
        let store = MemoryWorkspaceStore::from_files(files.clone());
        let mut previous = None;
        for (red, blue) in [
            (None, None), (Some(0.25), None), (Some(0.75), None),
            (Some(0.75), Some(1.)), (Some(0.75), Some(2.)),
            (None, Some(2.)), (None, None),
        ] {
            if let Some(b) = blue {
                let mut capture = Writer::default();
                capture.bytes(b"FLXRCP01");
                for field in [1, 16, 32] {
                    capture.u32(field);
                }
                for f in [0., 0., 0., 1., -1., -1., -1., 0.2, 1., 1., 1., 1.] {
                    capture.f32(f);
                }
                for _ in 0..32 * 16 {
                    capture.u32(0);
                    capture.u16(crate::compress::f32_to_f16(b));
                }
                store.write_file_atomic(CAPTURE, &capture.0).unwrap();
                files.insert(CAPTURE.into(), capture.0);
            } else if files.remove(CAPTURE).is_some() {
                store.remove_file(CAPTURE).unwrap();
            }
            if let Some(r) = red {
                let mut sidecar = Writer::default();
                sidecar.bytes(b"FLXIRR01");
                for f in [0., 0., 0., 1., 1., 1., 1., 0.5, 2., 2., 2., 0.1] {
                    sidecar.f32(f);
                }
                for _ in 0..8 * 6 {
                    for f in [r, 0.2, 0.1, 2.] {
                        sidecar.f32(f);
                    }
                }
                store.write_file_atomic(VOLUME, &sidecar.0).unwrap();
                files.insert(VOLUME.into(), sidecar.0);
            } else if files.remove(VOLUME).is_some() {
                store.remove_file(VOLUME).unwrap();
            }
            let (registry, created) = scan_workspace(&mut files).unwrap();
            assert!(created.is_empty());
            let (disk_registry, created) = scan_store(&store).unwrap();
            assert!(created.is_empty());
            let record = registry.get(uid).unwrap();
            assert_eq!(disk_registry.get(uid), Some(record));
            assert_ne!(previous.as_ref(), Some(&record.source_hash));
            previous = Some(record.source_hash.clone());
            let mut cached = LazyCooker::new(&mut files, &registry);
            let mut disk = DiskCooker::new(&store, &disk_registry);
            let ibl = cached.cook_uid(uid, CookPlatform::Web).unwrap();
            let ibl_disk = disk.cook_uid(uid, CookPlatform::Web).unwrap();
            assert_eq!((cached.stats.cache_misses, disk.stats.cache_misses), (1, 1));
            assert_eq!(ibl.encode().unwrap(), ibl_disk.encode().unwrap());
            let CookedAsset::Ibl(ibl) = ibl else { panic!("expected IBL") };
            assert_eq!(ibl.local_reflections.map(|atlas| {
                let blue = &atlas.gpu_bytes()[68..70];
                crate::compress::f16_to_f32(u16::from_le_bytes(blue.try_into().unwrap()))
            }), blue);
            assert_eq!(ibl.irradiance_volume.map(|v| {
                f32::from_le_bytes(v.gpu_bytes()[48..52].try_into().unwrap())
            }), red);
            disk.cook_uid(uid, CookPlatform::Web).unwrap();
            assert_eq!(disk.stats.cache_hits, 1);
        }
        store.write_file_atomic(VOLUME, b"broken").unwrap();
        let (registry, _) = scan_store(&store).unwrap();
        let error = DiskCooker::new(&store, &registry).cook_uid(uid, CookPlatform::Web).unwrap_err();
        assert!(error.0.contains(VOLUME));
        store.remove_file(VOLUME).unwrap();
        store.write_file_atomic(CAPTURE, b"broken").unwrap();
        let (registry, _) = scan_store(&store).unwrap();
        let error = DiskCooker::new(&store, &registry).cook_uid(uid, CookPlatform::Web).unwrap_err();
        assert!(error.0.contains(CAPTURE));
    }

    #[test]
    fn anonymous_mesh_ranges_keep_defaults_while_known_slots_share_overrides() {
        use falx_runtime::fileloader::cooked::{MaterialOverride, MeshAsset};
        let body = AssetUid::deterministic("material", "body");
        let visor = AssetUid::deterministic("material", "visor");
        let paint = AssetUid::deterministic("material", "paint");
        let mut mesh = builtin_plane_mesh();
        let part = mesh.submeshes[0].clone();
        mesh.submeshes = [None, None, Some(body), Some(body)]
            .into_iter()
            .map(|source| {
                let mut sub = part.clone();
                sub.slot_id = inferred_slot(source, false);
                sub
            })
            .collect();
        mesh.submeshes[0].default_material = Some(body);
        mesh.submeshes[1].default_material = Some(visor);
        let decoded = MeshAsset::decode(&mesh.encode().unwrap()).unwrap();
        assert!(decoded.submeshes[..2].iter().all(|s| s.slot_id.is_empty()));
        assert_eq!(inferred_slot(None, true), "main");
        let changes = ["main".to_owned(), body.to_string()].map(|slot| MaterialOverride {
            slot,
            material: paint,
            lod: None,
        });
        assert_eq!(
            decoded.resolved_materials(&changes, &[], 0),
            vec![Some(body), Some(visor), Some(paint), Some(paint)]
        );
        assert_eq!(
            imported_rule_hash(ResourceKind::Mesh, "v".into()),
            "mesh-hybrid1:v"
        );
        assert_eq!(
            imported_rule_hash(ResourceKind::AnimationClip, "v".into()),
            "clip-anm3:v"
        );
        assert_eq!(
            imported_rule_hash(ResourceKind::Material, "v".into()),
            "mat-layer-maps1:v"
        );
        assert_eq!(imported_rule_hash(ResourceKind::Texture, "v".into()), "v");
    }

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
    fn dual_state_lightmap_roundtrips_both_cookers_and_checks_texture() {
        use crate::registry::scan_workspace;
        use crate::store::MemoryWorkspaceStore;
        use falx_runtime::fileloader::cooked::{Lightmap, PlanarReflection, SceneAsset};

        let scene_uid = AssetUid::deterministic("test", "dual-state-scene");
        let tex_uid = AssetUid::deterministic("test", "dual-state-page");
        let mesh = builtin_uids::plane_mesh();
        let path = "assets/room.scene.toml";
        let meta = AssetMeta::new_texture(tex_uid, "room_lightmap.png").to_toml_bytes().unwrap();
        for (dual, width) in [(false, 3), (true, 4), (true, 3)] {
            let flag = if dual { ", dual_state=true" } else { "" };
            let src = format!(r#"
format="falx.ecs"
version=2
kind="scene"
name="Room"
uid="{scene_uid}"
next_id=2
[[entities]]
id=1
[entities.components]
"falx.name"={{version=1,value="Wall"}}
"falx.hierarchy"={{version=1,order=0}}
"falx.transform"={{version=1}}
"falx.mesh_renderer"={{version=1,mesh="{mesh}"}}
"falx.lightmap"={{version=1,texture="{tex_uid}",scale=4.0,uv_transform=[0.5,1.0,0.25,0.0]{flag}}}
"falx.planar_reflection"={{version=1,plane=[0.0,1.0,0.0,-0.375]}}
"#
            );
            let source = SceneToml::parse(path, src.as_bytes()).unwrap();
            let saved = source.to_toml_bytes().unwrap();
            assert_eq!(String::from_utf8_lossy(&saved).contains("dual_state"), dual);
            assert_eq!(source.referenced_uids().iter().filter(|&&id| id == tex_uid).count(), 1);
            let mut files = BTreeMap::from([
                (path.into(), saved),
                ("assets/room_lightmap.png".into(), make_png(width, 2, [80, 60, 40, 130])),
                ("assets/room_lightmap.png.meta".into(), meta.clone()),
            ]);
            let model =
                crate::mesh_source::geometry_model(mesh, &builtin_plane_mesh().geometry_info())
                    .unwrap();
            files.insert(
                crate::mesh_source::model_path(mesh),
                crate::mesh_source::encode_model(&model).unwrap(),
            );
            let store = MemoryWorkspaceStore::from_files(files.clone());
            let (reg, _) = scan_workspace(&mut files).unwrap();
            let (disk_reg, _) = scan_store(&store).unwrap();
            let mut lazy = LazyCooker::new(&mut files, &reg);
            let mut disk = DiskCooker::new(&store, &disk_reg);
            for _ in 0..2 {
                for result in [
                    lazy.cook_closure(&[scene_uid], CookPlatform::Web),
                    disk.cook_closure(&[scene_uid], CookPlatform::Web),
                ] {
                    if dual && width == 3 {
                        assert!(result.err().unwrap().to_string().contains("dual-state lightmap"));
                        continue;
                    }
                    let mut assets = result.unwrap();
                    let CookedAsset::Scene(scene) = &assets[&scene_uid] else { panic!() };
                    let bytes = scene.encode().unwrap();
                    assert_eq!(&bytes[8..12], &8u32.to_le_bytes());
                    let decoded = SceneAsset::decode(&bytes).unwrap();
                    let map = decoded.entities[0].require::<Lightmap>().unwrap();
                    assert_eq!(
                        decoded.entities[0]
                            .require::<PlanarReflection>()
                            .unwrap()
                            .plane,
                        [0., 1., 0., -0.375]
                    );
                    assert_eq!(map.dual_state, dual);
                    assert_eq!(map.texture, tex_uid);
                    assert_eq!(map.uv_transform, [0.5, 1., 0.25, 0.]);
                    assert_eq!(map.scale, 4.);
                    if dual {
                        let Some(CookedAsset::Texture(tex)) = assets.get_mut(&tex_uid) else { panic!() };
                        *tex.mips[0].data.last_mut().unwrap() = 0;
                        let err = validate_dual_state_lightmaps(&assets).unwrap_err();
                        assert!(err.to_string().contains("AO alpha"));
                    }
                }
            }
            assert!(lazy.stats.cache_hits > 0 && disk.stats.cache_hits > 0);
        }
    }

    #[test]
    fn disk_cooker_uses_uid_cache_files_and_tracks_default_vs_override_invalidation() {
        let stamp = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("falx-disk-cook-{}-{stamp}", std::process::id()));
        fs::create_dir_all(root.join("assets/textures")).unwrap();
        fs::write(
            root.join("assets/textures/wall_albedo.png"),
            make_png(13, 11, [200, 120, 80, 255]),
        )
        .unwrap();

        let store = DiskWorkspaceStore::new(&root).unwrap();
        let (reg, created) = scan_store(&store).unwrap();
        assert_eq!(created, vec!["assets/textures/wall_albedo.png.meta"]);
        assert!(store.exists(".falx/registry.json"));
        let meta_raw = String::from_utf8(
            store
                .read_file("assets/textures/wall_albedo.png.meta")
                .unwrap(),
        )
        .unwrap();
        assert!(!meta_raw.contains("[texture.platforms"));

        let uid = reg.resolve_path("/assets/textures/wall_albedo").unwrap();
        let cache_rel = cooked_cache_rel_path(CookPlatform::Web, uid);
        assert_eq!(cache_rel, format!(".falx/cache/web/{uid}.fcook"));

        // First cook misses and writes `<uid>.fcook` + `index.json` using Web Color default BC3 + 4x4 align.
        let mut cooker = DiskCooker::new(&store, &reg);
        let cooked = cooker.cook_uid(uid, CookPlatform::Web).unwrap();
        assert_eq!(cooker.stats.cache_misses, 1);
        assert_eq!(cooker.stats.cache_hits, 0);
        match cooked {
            CookedAsset::Texture(t) => {
                assert_eq!(t.format, CookedPixelFormat::Bc3RgbaUnormSrgb);
                assert_eq!((t.width, t.height), (12, 8));
            }
            _ => panic!("expected texture"),
        }
        assert!(store.exists(&cache_rel));
        assert!(store.exists(&cache_index_rel_path(CookPlatform::Web)));
        // Default cook must not write platform override back into `.meta`.
        let meta_after = String::from_utf8(
            store
                .read_file("assets/textures/wall_albedo.png.meta")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(meta_after, meta_raw);

        // Second cook hits cache on a fresh DiskCooker instance.
        let mut cooker2 = DiskCooker::new(&store, &reg);
        let _ = cooker2.cook_uid(uid, CookPlatform::Web).unwrap();
        assert_eq!(cooker2.stats.cache_hits, 1);
        assert_eq!(cooker2.stats.cache_misses, 0);

        // Explicit RGBA8 override invalidates Web cache only and atomically replaces the single `<uid>.fcook`.
        let mut meta = AssetMeta::parse(
            "assets/textures/wall_albedo.png.meta",
            &store
                .read_file("assets/textures/wall_albedo.png.meta")
                .unwrap(),
        )
        .unwrap();
        meta.texture.as_mut().unwrap().platforms.insert(
            "web".into(),
            TexturePlatformRule {
                format: Some(CookedPixelFormat::Rgba8UnormSrgb),
                ..Default::default()
            },
        );
        store
            .write_file_atomic(
                "assets/textures/wall_albedo.png.meta",
                &meta.to_toml_bytes().unwrap(),
            )
            .unwrap();

        let mut cooker3 = DiskCooker::new(&store, &reg);
        let rgba = cooker3.cook_uid(uid, CookPlatform::Web).unwrap();
        assert_eq!(cooker3.stats.cache_misses, 1);
        match rgba {
            CookedAsset::Texture(t) => {
                assert_eq!(t.format, CookedPixelFormat::Rgba8UnormSrgb);
                assert_eq!((t.width, t.height), (13, 11));
            }
            _ => panic!("expected texture"),
        }
        let fcook_files: Vec<_> = fs::read_dir(root.join(".falx/cache/web"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".fcook"))
            .collect();
        assert_eq!(
            fcook_files.len(),
            1,
            "atomic overwrite leaves only one .fcook per UID"
        );
        let on_disk = store.read_file(&cache_rel).unwrap();
        assert!(
            on_disk.starts_with(FCOOK_ZSTD_MAGIC),
            "cached .fcook must be stored in Falx FLXZ0001 zstd envelope"
        );
        assert!(
            falx_runtime::fileloader::cooked::is_zstd_frame(&on_disk[16..]),
            "FLXZ0001 payload must contain an RFC 8878 zstd frame"
        );
        assert!(
            !store.exists(&format!("{cache_rel}.gz")),
            "must not write duplicate .gz sidecar files"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn zstd_fcook_roundtrips_all_asset_kinds_losslessly() {
        use falx_runtime::fileloader::cooked::{
            AnimationClipAsset, CookedTextureDimension, SamplerConfig, SceneAsset, TextureMip,
            decompress_fcook_if_zstd, is_zstd_fcook, is_zstd_frame,
        };
        let samples = vec![
            CookedAsset::Mesh(builtin_cube_mesh()),
            CookedAsset::Texture(TextureAsset {
                width: 32,
                height: 32,
                layers: 1,
                dimension: CookedTextureDimension::D2,
                format: CookedPixelFormat::Rgba8UnormSrgb,
                sampler: SamplerConfig::default(),
                mips: vec![TextureMip {
                    width: 32,
                    height: 32,
                    data: vec![128; 32 * 32 * 4],
                }],
            }),
            CookedAsset::Material(ResolvedMaterialV2::default_standard_lit()),
            CookedAsset::Scene(SceneAsset {
                name: "LosslessScene".into(),
                ..Default::default()
            }),
            CookedAsset::AnimationClip(AnimationClipAsset {
                name: "spin".into(),
                duration: 2.0,
                looping: true,
                tracks: vec![],
                compressed: None,
            }),
        ];
        for asset in samples {
            let raw = asset.encode().unwrap();
            let stored = encode_fcook_storage(&asset).unwrap();
            if raw.len() >= 128 {
                assert!(
                    stored.starts_with(FCOOK_ZSTD_MAGIC),
                    "expected FLXZ0001 envelope for {:?}",
                    asset.kind()
                );
                assert!(is_zstd_fcook(&stored));
                assert!(
                    is_zstd_frame(&stored[16..]),
                    "expected inner zstd frame for {:?}",
                    asset.kind()
                );
                assert!(
                    stored.len() < raw.len(),
                    "expected zstd shrinkage for {:?}",
                    asset.kind()
                );
            }
            let restored = decompress_fcook_if_zstd(&stored).unwrap();
            assert_eq!(
                restored.as_ref(),
                raw.as_slice(),
                "bit-for-bit lossless identity"
            );
            assert_eq!(
                CookedAsset::decode_auto(&stored).unwrap().kind(),
                asset.kind()
            );
            assert_eq!(CookedAsset::decode_auto(&raw).unwrap().kind(), asset.kind());
        }
    }

    #[test]
    fn scans_and_cooks_ui_layouts_rust_behaviors_fonts_and_multi_map_closure() {
        use falx_runtime::fileloader::cooked::{
            UiImageDef, UiImageScaleMode, UiNodeDef, UiTextAlign, UiTextDef, UiVal, UiWidgetDef,
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "falx-gameplay-ui-cook-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("assets/scenes")).unwrap();
        fs::create_dir_all(root.join("assets/ui")).unwrap();
        fs::create_dir_all(root.join("assets/textures")).unwrap();
        fs::create_dir_all(root.join("assets/fonts")).unwrap();
        fs::create_dir_all(root.join("gameplay")).unwrap();

        fs::write(
            root.join("assets/textures/panel.png"),
            make_png(16, 16, [255, 255, 255, 255]),
        )
        .unwrap();
        fs::write(
            root.join("assets/fonts/ui_sans.ttf"),
            b"\x00\x01\x00\x00fakefont",
        )
        .unwrap();
        fs::write(
            root.join("gameplay/title_mode.rs"),
            b"pub struct Behavior;\nimpl GameplayHost for Behavior {}\n",
        )
        .unwrap();
        fs::write(
            root.join("gameplay/helper.rs"),
            b"pub fn helper() -> f32 { 1.0 }\n",
        )
        .unwrap();
        fs::write(root.join("gameplay/README.txt"), b"ignored readme").unwrap();

        let store = DiskWorkspaceStore::new(&root).unwrap();
        let (reg0, created0) = scan_store(&store).unwrap();
        assert_eq!(created0.len(), 3, "only .png, .ttf, and behavior .rs get .meta");
        assert!(store.exists("assets/textures/panel.png.meta"));
        assert!(store.exists("assets/fonts/ui_sans.ttf.meta"));
        assert!(store.exists("gameplay/title_mode.rs.meta"));
        assert!(!store.exists("gameplay/helper.rs.meta"));
        assert!(!store.exists("gameplay/README.txt.meta"));

        let tex_uid = reg0.resolve_path("/assets/textures/panel").unwrap();
        let font_uid = reg0.resolve_path("/assets/fonts/ui_sans").unwrap();
        let behavior_uid = reg0.resolve_path("/gameplay/title_mode").unwrap();
        assert_eq!(reg0.get(font_uid).unwrap().kind, ResourceKind::Font);
        assert_eq!(reg0.get(behavior_uid).unwrap().kind, ResourceKind::Behavior);

        let ui_uid = AssetUid::deterministic("test", "/assets/ui/title");
        let mut ui_root = UiNodeDef {
            id: "root".into(),
            ..Default::default()
        };
        ui_root.style.width = UiVal::Percent(100.0);
        ui_root.style.height = UiVal::Percent(100.0);
        let ui_toml = UiLayoutToml::new(
            ui_uid,
            "TitleUI".into(),
            Some(font_uid),
            vec![
                ui_root,
                UiNodeDef {
                    id: "btn_start".into(),
                    parent: Some("root".into()),
                    image: Some(UiImageDef {
                        texture: tex_uid,
                        tint: [1.0; 4],
                        scale_mode: UiImageScaleMode::Sliced {
                            left: 4.0,
                            right: 4.0,
                            top: 4.0,
                            bottom: 4.0,
                        },
                    }),
                    text: Some(UiTextDef {
                        content: "Start".into(),
                        font: None,
                        size: 18.0,
                        line_height: None,
                        color: [1.0; 4],
                        align: UiTextAlign::Center,
                        wrap: false,
                    }),
                    widget: Some(UiWidgetDef::Button {
                        disabled: false,
                        hover_color: Some([0.3, 0.5, 0.9, 1.0]),
                        pressed_color: None,
                        disabled_color: None,
                    }),
                    ..Default::default()
                },
            ],
        );
        store
            .write_file_atomic("assets/ui/title.ui.toml", &ui_toml.to_toml_bytes().unwrap())
            .unwrap();

        let title_scene_uid = AssetUid::deterministic("test", "/assets/scenes/title");
        let arena_scene_uid = AssetUid::deterministic("test", "/assets/scenes/arena");
        let title_scene = SceneToml::new(title_scene_uid, "Title".into(), vec![])
            .with_controller(behavior_uid, ui_uid);
        let arena_scene = SceneToml::new(arena_scene_uid, "Arena".into(), vec![]);
        store
            .write_file_atomic(
                "assets/scenes/title.scene.toml",
                &title_scene.to_toml_bytes().unwrap(),
            )
            .unwrap();
        store
            .write_file_atomic(
                "assets/scenes/arena.scene.toml",
                &arena_scene.to_toml_bytes().unwrap(),
            )
            .unwrap();

        let manifest = ProjectManifest {
            name: "MultiMap".into(),
            engine_version: "0.2".into(),
            entry_scene: title_scene_uid,
            editor_startup_scene: Some(arena_scene_uid),
            default_environment: None,
            default_font: Some(font_uid),
        };
        assert_eq!(manifest.effective_editor_startup_scene(), arena_scene_uid);
        store
            .write_file_atomic("project.toml", &manifest.to_toml_bytes().unwrap())
            .unwrap();

        let (reg, created) = scan_store(&store).unwrap();
        assert!(
            created.is_empty(),
            ".ui.toml and .scene.toml must not create .meta"
        );
        assert_eq!(reg.resolve_path("/assets/ui/title"), Some(ui_uid));
        assert_eq!(reg.get(ui_uid).unwrap().kind, ResourceKind::UiLayout);

        let roots = collect_project_export_roots(&manifest, &reg);
        assert!(roots.contains(&title_scene_uid));
        assert!(roots.contains(&arena_scene_uid));
        assert!(!roots.contains(&behavior_uid));
        assert!(!roots.contains(&ui_uid));
        assert!(roots.contains(&font_uid));

        let mut cooker = DiskCooker::new(&store, &reg);
        let closure = cooker.cook_closure(&roots, CookPlatform::Web).unwrap();
        assert!(closure.contains_key(&title_scene_uid));
        assert!(closure.contains_key(&arena_scene_uid));
        assert!(closure.contains_key(&behavior_uid));
        assert!(closure.contains_key(&ui_uid));
        assert!(closure.contains_key(&font_uid));
        assert!(closure.contains_key(&tex_uid));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parent_material_edit_propagates_effective_hash_to_descendants_only() {
        use crate::material_v2::{MaterialInheritanceGraph, MaterialTomlV2};
        use falx_runtime::fileloader::material_v2::{
            MaterialRenderStateOverrides, ParamValue,
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "falx-mat-inherit-hash-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("assets/materials")).unwrap();

        let master_uid = AssetUid::deterministic("test", "/assets/materials/master");
        let child_uid = AssetUid::deterministic("test", "/assets/materials/child");
        let sibling_uid = AssetUid::deterministic("test", "/assets/materials/unrelated");

        let mut master = MaterialTomlV2 {
            schema_version: 2,
            uid: master_uid,
            shader: Some(builtin_uids::lit_shader()),
            parent: None,
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::from([("roughness".into(), ParamValue::F32(0.4))]),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        };
        let child = MaterialTomlV2 {
            schema_version: 2,
            uid: child_uid,
            shader: None,
            parent: Some(master_uid),
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::from([("metallic".into(), ParamValue::F32(0.8))]),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        };
        let sibling = MaterialTomlV2 {
            schema_version: 2,
            uid: sibling_uid,
            shader: Some(builtin_uids::lit_shader()),
            parent: None,
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::new(),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        };
        fs::write(
            root.join("assets/materials/master.material.toml"),
            master.to_toml_bytes().unwrap(),
        )
        .unwrap();
        fs::write(
            root.join("assets/materials/child.material.toml"),
            child.to_toml_bytes().unwrap(),
        )
        .unwrap();
        fs::write(
            root.join("assets/materials/unrelated.material.toml"),
            sibling.to_toml_bytes().unwrap(),
        )
        .unwrap();

        let store = DiskWorkspaceStore::new(&root).unwrap();
        let (reg1, _) = scan_store(&store).unwrap();
        let child_hash_before = reg1.get(child_uid).unwrap().source_hash.clone();
        let sibling_hash_before = reg1.get(sibling_uid).unwrap().source_hash.clone();

        // Verify find_referencers tracks parent edge in v2 .material.toml.
        let refs = crate::registry::find_referencers_in_store(&store, master_uid).unwrap();
        assert_eq!(refs, vec!["assets/materials/child.material.toml"]);

        // Edit master parameter -> child's effective source_hash MUST change while sibling stays identical!
        master
            .params
            .insert("roughness".into(), ParamValue::F32(0.75));
        store
            .write_file_atomic(
                "assets/materials/master.material.toml",
                &master.to_toml_bytes().unwrap(),
            )
            .unwrap();
        let (reg2, _) = scan_store(&store).unwrap();
        let child_hash_after = reg2.get(child_uid).unwrap().source_hash.clone();
        let sibling_hash_after = reg2.get(sibling_uid).unwrap().source_hash.clone();
        assert_ne!(child_hash_before, child_hash_after);
        assert_eq!(sibling_hash_before, sibling_hash_after);

        let graph = MaterialInheritanceGraph::from_store(&store).unwrap();
        let resolved = graph
            .resolve(child_uid, Default::default(), |_| false)
            .unwrap();
        assert_eq!(resolved.params.get("roughness"), Some(&ParamValue::F32(0.75)));
        assert_eq!(resolved.params.get("metallic"), Some(&ParamValue::F32(0.8)));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cook_material_inherits_shader_defaults_and_strips_ghost_textures() {
        use crate::material_v2::MaterialTomlV2;
        use falx_runtime::fileloader::material_v2::{
            MaterialBlendMode, MaterialCullMode, MaterialRenderStateOverrides,
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "falx-cook-shader-hints-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(root.join("assets/shaders")).unwrap();
        fs::create_dir_all(root.join("assets/materials")).unwrap();

        let shader_wesl = r#"
@shader(shading_model(default_lit), blend(blend), cull(none), depth_write(false), queue_offset(7))
@material_params
struct MaterialParams {
    tint: vec4<f32>,
};
@material_texture
@bind_keyword(USE_ALBEDO)
var albedo_map: texture_2d<f32>;
@keyword
override USE_ALBEDO: bool = false;
"#;
        fs::write(root.join("assets/shaders/water.wesl"), shader_wesl).unwrap();
        fs::write(
            root.join("assets/shaders/water.shader.toml"),
            "name = \"Water\"\nsource = \"water.wesl\"\n",
        )
        .unwrap();
        let store = DiskWorkspaceStore::new(&root).unwrap();
        let (reg0, _) = scan_store(&store).unwrap();
        let shader_uid = reg0
            .records
            .values()
            .find(|r| r.source_file == "assets/shaders/water.shader.toml")
            .unwrap()
            .uid;

        let mat_uid = AssetUid::deterministic("test", "/assets/materials/water");
        let ghost_tex = AssetUid::deterministic("test", "/assets/textures/ghost_coat");
        let mat = MaterialTomlV2 {
            schema_version: 2,
            uid: mat_uid,
            shader: Some(shader_uid),
            parent: None,
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::new(),
            textures: BTreeMap::from([
                ("albedo_map".into(), Some(ghost_tex)),
                ("coat_map".into(), Some(ghost_tex)),
            ]),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        };
        fs::write(
            root.join("assets/materials/water.material.toml"),
            mat.to_toml_bytes().unwrap(),
        )
        .unwrap();

        let (reg, _) = scan_store(&store).unwrap();
        let rec = reg.get(mat_uid).unwrap();
        let CookedAsset::Material(cooked) =
            cook_record_uncached(&store, rec, CookPlatform::Web).unwrap()
        else {
            panic!("expected cooked material");
        };
        assert_eq!(cooked.render_state.blend, MaterialBlendMode::Blend);
        assert_eq!(cooked.render_state.cull, MaterialCullMode::None);
        assert!(!cooked.render_state.depth_write);
        assert_eq!(cooked.render_state.queue_offset, 7);
        assert!(
            !cooked.textures.contains_key("coat_map"),
            "undeclared glTF ghost texture must be stripped at cook time: {:?}",
            cooked.textures
        );
        assert!(
            cooked.textures.contains_key("albedo_map"),
            "declared texture slot must be retained: {:?}",
            cooked.textures
        );

        let _ = fs::remove_dir_all(&root);
    }
}
