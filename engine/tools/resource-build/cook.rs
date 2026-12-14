use crate::ibl::cook_hdri_to_ibl;
use crate::import_gltf::{builtin_cube_mesh, builtin_plane_mesh, builtin_sphere_mesh, import_gltf};
use crate::import_texture::cook_texture_2d;
use crate::meta::{AssetMeta, CookPlatform, MetaKind, TextureMeta, TextureType};
use crate::project::{AnimationToml, MaterialToml, SceneToml};
use crate::registry::{AssetRecord, AssetRegistry};
use crate::store::WorkspaceStore;
#[cfg(not(target_arch = "wasm32"))]
use falx_runtime::fileloader::cooked::{FCOOK_ZSTD_MAGIC, is_zstd_fcook};
use falx_runtime::{
    fileloader::{
        cooked::{CookedAsset, MaterialAsset, TextureAsset},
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
pub const COOKER_VERSION: u32 = 4;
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
        serde_json::to_vec_pretty(self)
            .map_err(|e| Error(format!("serialize cache index: {e}")))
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

/// Computes the effective platform rule hash for `record` from a `WorkspaceStore`.
pub fn record_rule_hash(
    store: &dyn WorkspaceStore,
    record: &AssetRecord,
    platform: CookPlatform,
) -> Result<String> {
    if let Some(meta_path) = &record.meta_file {
        let meta_bytes = store.read_file(meta_path)?;
        Ok(AssetMeta::parse(meta_path, &meta_bytes)?
            .platform_rule_hash_for(platform, &record.source_file))
    } else {
        Ok("native".to_owned())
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
    let src_bytes = store.read_file(&record.source_file)?;
    cook_record_with_bytes(
        record,
        &src_bytes,
        platform,
        &|p| store.read_file(p),
    )
}

fn cook_record_with_bytes(
    record: &AssetRecord,
    src_bytes: &[u8],
    platform: CookPlatform,
    read_rel: &dyn Fn(&str) -> Result<Vec<u8>>,
) -> Result<CookedAsset> {
    if record.meta_file.is_none() {
        return match record.kind {
            ResourceKind::Scene => Ok(CookedAsset::Scene(
                SceneToml::parse(&record.source_file, src_bytes)?.to_cooked()?,
            )),
            ResourceKind::Material => Ok(CookedAsset::Material(
                MaterialToml::parse(&record.source_file, src_bytes)?.to_cooked()?,
            )),
            ResourceKind::AnimationClip => Ok(CookedAsset::AnimationClip(
                AnimationToml::parse(&record.source_file, src_bytes)?.to_cooked()?,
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
            let tex = cook_texture_2d(&record.source_file, src_bytes, tex_meta, platform)?;
            Ok(CookedAsset::Texture(tex))
        }
        MetaKind::Hdri => {
            let hdri_meta = meta.hdri.clone().unwrap_or_default();
            let ibl = cook_hdri_to_ibl(src_bytes, &hdri_meta)?;
            Ok(CookedAsset::Ibl(ibl))
        }
        MetaKind::Model => {
            let model_meta = meta.model.as_ref().cloned().unwrap_or_default();
            let imported = import_gltf(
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
                    let mut mesh = mesh_entry.mesh.clone();
                    for (slot_idx, submesh) in mesh.submeshes.iter_mut().enumerate() {
                        let slot_key = format!("{}:{}", mesh_entry.name, slot_idx);
                        if let Some(&overridden) = model_meta
                            .material_overrides
                            .get(&slot_key)
                            .or_else(|| model_meta.material_overrides.get(&submesh.name))
                        {
                            submesh.default_material = Some(overridden);
                        } else if let Some(Some(mat_idx)) = mesh_entry.material_slots.get(slot_idx)
                        {
                            if let Some(mat_sub) = model_meta.sub_assets.iter().find(|s| {
                                s.kind == ResourceKind::Material
                                    && s.source_index == *mat_idx as u32
                            }) {
                                submesh.default_material =
                                    Some(mat_sub.extracted_to.unwrap_or(mat_sub.uid));
                            }
                        } else {
                            submesh.default_material = Some(builtin_uids::default_material());
                        }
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
                    let mut mat = mat_entry.material.clone();
                    let resolve_img = |img_idx: Option<usize>| -> Option<AssetUid> {
                        let idx = img_idx? as u32;
                        model_meta
                            .sub_assets
                            .iter()
                            .find(|s| s.kind == ResourceKind::Texture && s.source_index == idx)
                            .map(|s| s.extracted_to.unwrap_or(s.uid))
                    };
                    mat.base_color_texture = resolve_img(mat_entry.base_color_image);
                    mat.normal_texture = resolve_img(mat_entry.normal_image);
                    mat.metallic_roughness_texture =
                        resolve_img(mat_entry.metallic_roughness_image);
                    mat.occlusion_texture = resolve_img(mat_entry.occlusion_image);
                    mat.emissive_texture = resolve_img(mat_entry.emissive_image);
                    Ok(CookedAsset::Material(mat))
                }
                ResourceKind::Texture => {
                    let img = imported.images.get(sub_index).ok_or_else(|| {
                        Error(format!(
                            "{}: missing embedded texture index {sub_index}",
                            record.source_file
                        ))
                    })?;
                    let materials = &imported.materials;
                    let index = Some(sub_index);
                    let usage = if materials.iter().any(|m| m.normal_image == index) {
                        TextureType::Normal
                    } else if materials
                        .iter()
                        .any(|m| m.metallic_roughness_image == index)
                    {
                        TextureType::Masks
                    } else if materials
                        .iter()
                        .any(|m| m.base_color_image == index || m.emissive_image == index)
                    {
                        TextureType::Color
                    } else if materials.iter().any(|m| m.occlusion_image == index) {
                        TextureType::Grayscale
                    } else {
                        TextureType::infer(&img.name)
                    };
                    let tex_meta = TextureMeta::for_type(usage);
                    let ext_hint = if img.mime_type.contains("jpeg") {
                        format!("{}.jpg", img.name)
                    } else {
                        format!("{}.png", img.name)
                    };
                    let tex = cook_texture_2d(&ext_hint, &img.bytes, &tex_meta, platform)?;
                    Ok(CookedAsset::Texture(tex))
                }
                ResourceKind::AnimationClip => {
                    let clip = imported.animations.get(sub_index).ok_or_else(|| {
                        Error(format!(
                            "{}: missing animation sub-asset index {sub_index}",
                            record.source_file
                        ))
                    })?;
                    Ok(CookedAsset::AnimationClip(clip.clone()))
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

        let rule_hash = record_rule_hash(self.store, &record, platform)?;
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
            && bytes.len() as u64 == entry.byte_len
        {
            self.stats.cache_hits += 1;
            return Ok((record.kind, bytes, entry.content_hash));
        }

        let cooked = cook_record_uncached(self.store, &record, platform)?;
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
        let mut cooked_map = BTreeMap::new();
        let mut queue: Vec<AssetUid> = roots.to_vec();
        let mut visited = BTreeSet::new();
        while let Some(uid) = queue.pop() {
            if !visited.insert(uid) {
                continue;
            }
            if self
                .registry
                .get(uid)
                .is_some_and(|r| r.kind == ResourceKind::ShaderLibrary)
            {
                continue;
            }
            let cooked = self.cook_uid(uid, platform)?;
            for dep in cooked.dependencies() {
                if !visited.contains(&dep) {
                    queue.push(dep);
                }
            }
            cooked_map.insert(uid, cooked);
        }
        Ok(cooked_map)
    }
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

    fn rule_hash(&self, record: &AssetRecord, platform: CookPlatform) -> Result<String> {
        if let Some(meta_path) = &record.meta_file {
            let meta_bytes = self
                .files
                .get(meta_path)
                .ok_or_else(|| Error(format!("missing meta file {meta_path}")))?;
            Ok(AssetMeta::parse(meta_path, meta_bytes)?
                .platform_rule_hash_for(platform, &record.source_file))
        } else {
            Ok("native".to_owned())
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
        match self.cook_uncached(record, platform)? {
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
        let mut index = self
            .files
            .get(&index_key)
            .and_then(|b| CacheIndex::parse(b))
            .unwrap_or_default();

        if let Some(entry) = index.entries.get(&uid)
            && entry.kind == record.kind
            && entry.source_hash == record.source_hash
            && entry.rule_hash == rule_hash
            && entry.cooker_version == COOKER_VERSION
            && let Some(cached_bytes) = self.files.get(&cache_key)
            && cached_bytes.len() as u64 == entry.byte_len
        {
            self.stats.cache_hits += 1;
            return CookedAsset::decode(record.kind, cached_bytes);
        }

        let cooked = self.cook_uncached(&record, platform)?;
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
        let mut cooked_map = BTreeMap::new();
        let mut queue: Vec<AssetUid> = roots.to_vec();
        let mut visited = BTreeSet::new();
        while let Some(uid) = queue.pop() {
            if !visited.insert(uid) {
                continue;
            }
            if self
                .registry
                .get(uid)
                .is_some_and(|r| r.kind == ResourceKind::ShaderLibrary)
            {
                continue;
            }
            let cooked = self.cook_uid(uid, platform)?;
            for dep in cooked.dependencies() {
                if !visited.contains(&dep) {
                    queue.push(dep);
                }
            }
            cooked_map.insert(uid, cooked);
        }
        Ok(cooked_map)
    }

    fn cook_uncached(&self, record: &AssetRecord, platform: CookPlatform) -> Result<CookedAsset> {
        let src_bytes = self
            .files
            .get(&record.source_file)
            .ok_or_else(|| Error(format!("missing source file {}", record.source_file)))?;
        cook_record_with_bytes(record, src_bytes, platform, &|p| {
            self.files
                .get(p)
                .cloned()
                .ok_or_else(|| Error(format!("missing workspace file {p}")))
        })
    }
}

pub fn cook_builtin(uid: AssetUid) -> Result<CookedAsset> {
    if uid == builtin_uids::cube_mesh() {
        Ok(CookedAsset::Mesh(builtin_cube_mesh()))
    } else if uid == builtin_uids::plane_mesh() {
        Ok(CookedAsset::Mesh(builtin_plane_mesh()))
    } else if uid == builtin_uids::sphere_mesh() {
        Ok(CookedAsset::Mesh(builtin_sphere_mesh(24, 32)))
    } else if uid == builtin_uids::default_material() {
        Ok(CookedAsset::Material(MaterialAsset::default_pbr()))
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
    fn disk_cooker_uses_uid_cache_files_and_tracks_default_vs_override_invalidation() {
        let stamp = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("falx-disk-cook-{}-{stamp}", std::process::id()));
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
        let meta_raw = String::from_utf8(store.read_file("assets/textures/wall_albedo.png.meta").unwrap()).unwrap();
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
        let meta_after = String::from_utf8(store.read_file("assets/textures/wall_albedo.png.meta").unwrap()).unwrap();
        assert_eq!(meta_after, meta_raw);

        // Second cook hits cache on a fresh DiskCooker instance.
        let mut cooker2 = DiskCooker::new(&store, &reg);
        let _ = cooker2.cook_uid(uid, CookPlatform::Web).unwrap();
        assert_eq!(cooker2.stats.cache_hits, 1);
        assert_eq!(cooker2.stats.cache_misses, 0);

        // Explicit RGBA8 override invalidates Web cache only and atomically replaces the single `<uid>.fcook`.
        let mut meta = AssetMeta::parse(
            "assets/textures/wall_albedo.png.meta",
            &store.read_file("assets/textures/wall_albedo.png.meta").unwrap(),
        )
        .unwrap();
        meta.texture.as_mut().unwrap().platforms.insert(
            "web".into(),
            TexturePlatformRule {
                format: Some(CookedPixelFormat::Rgba8UnormSrgb),
                max_size: None,
            },
        );
        store
            .write_file_atomic("assets/textures/wall_albedo.png.meta", &meta.to_toml_bytes().unwrap())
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
        assert_eq!(fcook_files.len(), 1, "atomic overwrite leaves only one .fcook per UID");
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
            CookedAsset::Material(MaterialAsset::default_pbr()),
            CookedAsset::Scene(SceneAsset {
                name: "LosslessScene".into(),
                ..Default::default()
            }),
            CookedAsset::AnimationClip(AnimationClipAsset {
                name: "spin".into(),
                duration: 2.0,
                looping: true,
                tracks: vec![],
            }),
        ];
        for asset in samples {
            let raw = asset.encode().unwrap();
            let stored = encode_fcook_storage(&asset).unwrap();
            if raw.len() >= 128 {
                assert!(stored.starts_with(FCOOK_ZSTD_MAGIC), "expected FLXZ0001 envelope for {:?}", asset.kind());
                assert!(is_zstd_fcook(&stored));
                assert!(is_zstd_frame(&stored[16..]), "expected inner zstd frame for {:?}", asset.kind());
                assert!(stored.len() < raw.len(), "expected zstd shrinkage for {:?}", asset.kind());
            }
            let restored = decompress_fcook_if_zstd(&stored).unwrap();
            assert_eq!(restored.as_ref(), raw.as_slice(), "bit-for-bit lossless identity");
            assert_eq!(CookedAsset::decode_auto(&stored).unwrap().kind(), asset.kind());
            assert_eq!(CookedAsset::decode_auto(&raw).unwrap().kind(), asset.kind());
        }
    }
}
