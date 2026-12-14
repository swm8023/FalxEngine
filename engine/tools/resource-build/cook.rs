use crate::ibl::cook_hdri_to_ibl;
use crate::import_gltf::{builtin_cube_mesh, builtin_plane_mesh, builtin_sphere_mesh, import_gltf};
use crate::import_texture::cook_texture_2d;
use crate::meta::{AssetMeta, CookPlatform, MetaKind, TextureMeta, TextureType};
use crate::project::{AnimationToml, MaterialToml, SceneToml};
use crate::registry::{AssetRecord, AssetRegistry};
use falx_runtime::{
    fileloader::{
        cooked::{CookedAsset, MaterialAsset, TextureAsset},
        uid::{AssetUid, ResourceKind, builtin_uids},
    },
    foundation::{Error, Result},
};
use std::collections::{BTreeMap, BTreeSet};

// Embedded glTF textures now use material slots to choose a preset.
pub const COOKER_VERSION: u32 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CookStats {
    pub cache_hits: usize,
    pub cache_misses: usize,
}

/// Content-addressed per-platform lazy cooker backed by `.falx/cache/<platform>/` entries inside
/// the workspace file map (works identically on native disk and browser Wasm/OPFS).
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
        let rule_hash = if let Some(meta_path) = &record.meta_file {
            let meta_bytes = self
                .files
                .get(meta_path)
                .ok_or_else(|| Error(format!("missing meta file {meta_path}")))?;
            AssetMeta::parse(meta_path, meta_bytes)?.platform_rule_hash(platform)
        } else {
            "native".to_owned()
        };
        Ok(format!(
            ".falx/cache/{}/{}-{}-{}-v{}.fcook",
            platform.as_str(),
            record.uid,
            &record.source_hash[..record.source_hash.len().min(12)],
            rule_hash,
            COOKER_VERSION
        ))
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

        let cache_key = self.cache_path(&record, platform)?;
        if let Some(cached_bytes) = self.files.get(&cache_key) {
            self.stats.cache_hits += 1;
            return CookedAsset::decode(record.kind, cached_bytes);
        }

        let cooked = self.cook_uncached(&record, platform)?;
        let encoded = cooked.encode()?;
        self.files.insert(cache_key, encoded);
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
                // Shader libraries are compiled by `falx-shader-build` per target backend.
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
        let meta_bytes = self
            .files
            .get(meta_path)
            .ok_or_else(|| Error(format!("missing meta file {meta_path}")))?;
        let meta = AssetMeta::parse(meta_path, meta_bytes)?;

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
                    &|ext| self.files.get(ext).cloned(),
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
                        // Wire each submesh's default material: explicit override in .meta > extracted > embedded sub-asset.
                        for (slot_idx, submesh) in mesh.submeshes.iter_mut().enumerate() {
                            let slot_key = format!("{}:{}", mesh_entry.name, slot_idx);
                            if let Some(&overridden) = model_meta
                                .material_overrides
                                .get(&slot_key)
                                .or_else(|| model_meta.material_overrides.get(&submesh.name))
                            {
                                submesh.default_material = Some(overridden);
                            } else if let Some(Some(mat_idx)) =
                                mesh_entry.material_slots.get(slot_idx)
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
