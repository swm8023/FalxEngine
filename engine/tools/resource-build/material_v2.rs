//! Material 2.0 authoring schema (`.material.toml` v2), arbitrary-depth `parent` inheritance
//! graph with cycle detection & `lock_static_switches` enforcement, reverse parent->child dirty
//! invalidation, ghost-texture cleanup, glTF->2.0 conversion, and lossless 1.0->2.0 migration.

use crate::legacy_v1_toml::{LEGACY_IDENTITY_UV, LegacyMapSlot, LegacyMaterialV1Data, MaterialToml};
use crate::meta::TextureType;
use crate::registry::AssetRegistry;
use crate::store::WorkspaceStore;
use falx_runtime::{
    fileloader::{
        cooked::AlphaMode,
        material_v2::{
            DepthCompareOp, MATERIAL_V2_VERSION, MaterialAssetV2, MaterialBlendMode,
            MaterialCullMode, MaterialRenderState, MaterialRenderStateOverrides,
            MaterialSamplerDesc, ParamValue, ResolvedMaterialV2,
        },
        shader::VariantValue,
        shader_v2::ShaderDomain,
        uid::{AssetUid, ResourceKind, builtin_uids},
    },
    foundation::{
        Error, Result,
        binary::{Blake3, hex_encode},
        ensure,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const MATERIAL_TOML_SCHEMA_V2: u32 = MATERIAL_V2_VERSION;

const LAYER_MAPS: &str = "USE_EXTENSION_MAPS";
const COAT_MAPS: [&str; 2] = ["coat_map", "coat_roughness_map"];
const GLASS_MAPS: [&str; 2] = ["transmission_map", "thickness_map"];

fn is_layer_map(slot: &str) -> bool {
    COAT_MAPS.contains(&slot) || GLASS_MAPS.contains(&slot)
}

// Check the source before conversion flattens the UVs into one shared transform.
// Embedded glTF images still have indices instead of UIDs at this stage.
pub(crate) fn check_layer_sources(
    mat: &LegacyMaterialV1Data,
    embedded: bool,
) -> Result<Vec<LegacyMapSlot>> {
    use LegacyMapSlot::*;
    let mut active = Vec::new();
    let Some(pbr) = mat.pbr.as_deref() else {
        return Ok(active);
    };
    if pbr.unlit || mat.shader != builtin_uids::lit_shader() {
        return Ok(active);
    }
    let base = pbr.maps.get(&Base).cloned().unwrap_or_default();
    let transmission = mat.transmission.map_or(pbr.transmission, |t| t.amount);
    for (&slot, info) in &pbr.maps {
        if !embedded && info.texture.is_none() {
            continue;
        }
        match slot {
            Coat | CoatRoughness if mat.clearcoat > 0.0 => {
                ensure(
                    pbr.anisotropy <= 0.0
                        && mat.sheen <= 0.0
                        && pbr.sheen_color.iter().all(|&c| c <= 0.0),
                    "StandardLit cannot combine a textured ClearCoat with Cloth or Anisotropic",
                )?;
            }
            Transmission | Thickness if transmission > 0.0 => {}
            _ => continue,
        }
        ensure(
            info.uv == 0
                && info.rotation == 0.0
                && info.scale == base.scale
                && info.offset == base.offset,
            &format!(
                "{slot:?} needs TEXCOORD_0 with StandardLit's shared UV scale/offset and no rotation"
            ),
        )?;
        ensure(
            info.wrap == [10497, 10497] && info.mag_filter == 9729 && info.min_filter == 9987,
            &format!("StandardLit {slot:?} needs the shared linear repeat sampler"),
        )?;
        active.push(slot);
    }
    Ok(active)
}

fn layer_active(keywords: &BTreeMap<String, VariantValue>, slot: &str) -> bool {
    if COAT_MAPS.contains(&slot) {
        keywords.get("SHADING_MODEL") == Some(&VariantValue::Int(2))
    } else {
        GLASS_MAPS.contains(&slot)
            && keywords.get("USE_TRANSMISSION") == Some(&VariantValue::Bool(true))
    }
}

// Embedded glTF and extracted V2 materials must request exactly the same variant.
// Derive after inheritance so a child can clear the last texture with a null override.
fn sync_layer_maps(
    keywords: &mut BTreeMap<String, VariantValue>,
    textures: &BTreeMap<String, Option<AssetUid>>,
) {
    if textures
        .iter()
        .any(|(slot, uid)| uid.is_some() && layer_active(keywords, slot))
    {
        keywords.insert(LAYER_MAPS.into(), VariantValue::Bool(true));
    } else {
        keywords.remove(LAYER_MAPS);
    }
}

pub(crate) fn validate_lit_layers(mat: &ResolvedMaterialV2) -> Result<()> {
    if mat.shader_uid != builtin_uids::lit_shader() || !mat.keywords.contains_key(LAYER_MAPS) {
        return Ok(());
    }
    let keywords = &mat.keywords;
    let base = [
        "USE_BASE_COLOR_MAP",
        "USE_NORMAL_MAP",
        "USE_MR_MAP",
        "USE_EMISSIVE_MAP",
        "USE_DETAIL_MAP",
    ]
    .iter()
    .filter(|&&k| keywords.get(k) == Some(&VariantValue::Bool(true)))
    .count()
        + usize::from(keywords.get("AO_SOURCE") == Some(&VariantValue::Int(2)));
    // Both members of each enabled pair are statically bound, even when one uses white.
    let layers = COAT_MAPS
        .into_iter()
        .chain(GLASS_MAPS)
        .filter(|s| layer_active(keywords, s))
        .count();
    ensure(
        base + layers <= 8,
        &format!(
            "StandardLit Forward Full needs {base} base + {layers} layer maps (limit 8). Pack AO into metallic-roughness or remove a base map"
        ),
    )?;
    for (slot, image) in &mat.textures {
        let Some(uid) = image else { continue };
        if !layer_active(keywords, slot) {
            continue;
        }
        ensure(
            mat.samplers
                .get(&format!("{slot}_sampler"))
                .is_none_or(|s| *s == MaterialSamplerDesc::default()),
            &format!("StandardLit {slot} needs the shared linear repeat sampler"),
        )?;
        for other in ["base_color_map", "emissive_map", "normal_map", "detail_map"] {
            ensure(
                mat.textures.get(other) != Some(&Some(*uid)),
                &format!("StandardLit {slot} needs a linear mask image separate from {other}"),
            )?;
        }
    }
    Ok(())
}

fn default_schema_v2() -> u32 {
    MATERIAL_TOML_SCHEMA_V2
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Native `.material.toml` 2.0 authoring schema (`schema_version = 2`).
///
/// Sparse by design: child materials declare `parent = "<uid>"` and only write overridden
/// `params`, `textures`, `samplers`, `keywords`, and `render_state`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialTomlV2 {
    #[serde(default = "default_schema_v2")]
    pub schema_version: u32,
    pub uid: AssetUid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader: Option<AssetUid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<AssetUid>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub lock_static_switches: bool,
    #[serde(default, skip_serializing_if = "MaterialRenderStateOverrides::is_empty")]
    pub render_state: MaterialRenderStateOverrides,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, ParamValue>,
    /// Map of texture slot name -> `Some(uid)` (bound) or `None` (explicitly unbound override).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub textures: BTreeMap<String, Option<AssetUid>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub samplers: BTreeMap<String, MaterialSamplerDesc>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keywords: BTreeMap<String, VariantValue>,
}

/// Returns `true` if raw `.material.toml` bytes represent a 2.0 material document.
pub fn is_v2_material_toml(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let Ok(val) = toml::from_str::<toml::Value>(text) else {
        return false;
    };
    let Some(tbl) = val.as_table() else {
        return false;
    };
    tbl.get("schema_version").and_then(|v| v.as_integer()) == Some(2)
        || tbl.contains_key("parent")
        || tbl.contains_key("params")
        || tbl.contains_key("textures")
        || tbl.contains_key("keywords")
}

impl MaterialTomlV2 {
    pub fn parse(path: &str, bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|e| Error(format!("{path}: {e}")))?;
        let mut parsed: Self = toml::from_str(text).map_err(|e| Error(format!("{path}: {e}")))?;
        if parsed.parent.is_some() {
            for (slot, image) in &mut parsed.textures {
                if is_layer_map(slot) && *image == Some(AssetUid::NIL) {
                    *image = None;
                }
            }
        }
        ensure(
            parsed.schema_version == MATERIAL_TOML_SCHEMA_V2,
            &format!("{path}: expected schema_version = 2"),
        )?;
        ensure(!parsed.uid.is_nil(), &format!("{path}: uid cannot be nil"))?;
        parsed
            .to_asset()
            .validate_authoring()
            .map_err(|e| Error(format!("{path}: {e}")))?;
        Ok(parsed)
    }

    fn cleared_layer_maps(&self) -> impl Iterator<Item = &String> {
        self.textures.iter().filter_map(|(slot, image)| {
            (self.parent.is_some() && image.is_none() && is_layer_map(slot)).then_some(slot)
        })
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        // TOML has no null. An absent child key inherits the parent's texture,
        // so encode an explicit layer unbind as a nil UID only on disk. Restore
        // None in parse() before dependency collection or shader selection.
        let mut wire = std::borrow::Cow::Borrowed(self);
        for slot in self.cleared_layer_maps() {
            wire.to_mut()
                .textures
                .insert(slot.clone(), Some(AssetUid::NIL));
        }
        crate::compact_toml::to_compact_toml_bytes(wire.as_ref(), &["schema_version", "uid"])
            .map_err(|e| Error(format!("serialize material v2 toml: {e}")))
    }

    pub fn to_asset(&self) -> MaterialAssetV2 {
        MaterialAssetV2 {
            format_version: self.schema_version,
            shader: self.shader,
            parent: self.parent,
            lock_static_switches: self.lock_static_switches,
            render_state_overrides: self.render_state,
            keyword_overrides: self.keywords.clone(),
            param_overrides: self.params.clone(),
            texture_overrides: self.textures.clone(),
            sampler_overrides: self.samplers.clone(),
        }
    }

    pub fn from_asset(uid: AssetUid, asset: &MaterialAssetV2) -> Self {
        Self {
            schema_version: asset.format_version,
            uid,
            shader: asset.shader,
            parent: asset.parent,
            lock_static_switches: asset.lock_static_switches,
            render_state: asset.render_state_overrides,
            params: asset.param_overrides.clone(),
            textures: asset.texture_overrides.clone(),
            samplers: asset.sampler_overrides.clone(),
            keywords: asset.keyword_overrides.clone(),
        }
    }

    /// Converts a fully resolved Material 2.0 asset (`FLXMAT02`) into a standalone authoring document.
    pub fn from_resolved(uid: AssetUid, resolved: &ResolvedMaterialV2) -> Self {
        let default_rs = MaterialRenderState::default();
        let rs = resolved.render_state;
        let render_state = MaterialRenderStateOverrides {
            blend: (rs.blend != default_rs.blend).then_some(rs.blend),
            cull: (rs.cull != default_rs.cull).then_some(rs.cull),
            depth_write: (rs.depth_write != default_rs.depth_write).then_some(rs.depth_write),
            depth_test: (rs.depth_test != default_rs.depth_test).then_some(rs.depth_test),
            queue_offset: (rs.queue_offset != default_rs.queue_offset).then_some(rs.queue_offset),
        };
        Self {
            schema_version: MATERIAL_TOML_SCHEMA_V2,
            uid,
            shader: Some(resolved.shader_uid),
            parent: None,
            lock_static_switches: false,
            render_state,
            params: resolved.params.clone(),
            textures: resolved.textures.clone(),
            samplers: resolved.samplers.clone(),
            keywords: resolved.keywords.clone(),
        }
    }

    pub fn referenced_uids(&self) -> Vec<AssetUid> {
        let mut out = Vec::new();
        if let Some(s) = self.shader {
            out.push(s);
        }
        if let Some(p) = self.parent {
            out.push(p);
        }
        out.extend(self.textures.values().flatten().copied());
        out
    }

    /// Removes texture overrides whose binding slot is inactive under the resolved shader variant.
    pub fn clean_ghost_textures(&mut self, active_texture_names: &[&str]) -> Vec<String> {
        let mut active: HashSet<String> =
            active_texture_names.iter().map(|s| (*s).to_owned()).collect();
        // Clearing the last layer image disables the pair. Dropping the explicit
        // unbind at that point would re-enable the inherited image on reload.
        active.extend(self.cleared_layer_maps().cloned());
        let mut asset = self.to_asset();
        let removed = asset.clean_inactive_texture_overrides(&active);
        self.textures = asset.texture_overrides;
        removed
    }
}

/// Infers `TextureType` from Material 2.0 texture slot naming conventions before `.meta` creation.
pub fn record_v2_texture_usage(mat: &MaterialTomlV2, usages: &mut BTreeMap<AssetUid, TextureType>) {
    let mut record = |uid: AssetUid, usage: TextureType| {
        let existing = usages.entry(uid).or_insert(usage);
        if *existing == TextureType::Grayscale {
            *existing = usage;
        }
    };
    for (slot, uid_opt) in &mat.textures {
        let Some(&uid) = uid_opt.as_ref() else {
            continue;
        };
        let lower = slot.to_ascii_lowercase();
        let usage = if lower.contains("normal") || lower.contains("detail") {
            TextureType::Normal
        } else if (mat.shader.is_none_or(|shader| shader == builtin_uids::lit_shader())
            && is_layer_map(&lower))
            || lower.contains("metallic")
            || lower.contains("roughness")
            || lower.contains("mr_")
            || lower.contains("orm")
            || lower.contains("mask")
        {
            TextureType::Masks
        } else if lower.contains("occlusion") || lower == "ao" || lower.ends_with("_ao") {
            TextureType::Grayscale
        } else {
            TextureType::Color
        };
        record(uid, usage);
    }
}

/// Lightweight shader texture declaration metadata parsed from `.wesl` / built-in shaders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderTextureSlotHint {
    pub name: String,
    pub bind_keyword: Option<String>,
    pub required_keyword_eq: Option<(String, VariantValue)>,
}

/// Lightweight shader metadata extracted without full WGSL/SPIR-V compilation so Material 2.0
/// inheritance resolution, Cook ghost-texture stripping, and Editor validation all honor the
/// real shader `@shader(...)` defaults, `@lock_static_switches`, domain, and declared textures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderMaterialHints {
    pub domain: ShaderDomain,
    pub hidden: bool,
    pub default_render_state: MaterialRenderState,
    pub lock_static_switches: bool,
    pub declared_textures: Option<Vec<ShaderTextureSlotHint>>,
    pub default_keywords: BTreeMap<String, VariantValue>,
    pub source_hash: Option<String>,
}

impl Default for ShaderMaterialHints {
    fn default() -> Self {
        Self {
            domain: ShaderDomain::Surface,
            hidden: false,
            default_render_state: MaterialRenderState::default(),
            lock_static_switches: false,
            declared_textures: None,
            default_keywords: BTreeMap::new(),
            source_hash: None,
        }
    }
}

impl ShaderMaterialHints {
    pub fn builtin_lit() -> Self {
        Self {
            domain: ShaderDomain::Surface,
            hidden: false,
            default_render_state: MaterialRenderState::default(),
            lock_static_switches: false,
            declared_textures: Some(vec![
                ShaderTextureSlotHint {
                    name: "base_color_map".into(),
                    bind_keyword: Some("USE_BASE_COLOR_MAP".into()),
                    required_keyword_eq: None,
                },
                ShaderTextureSlotHint {
                    name: "normal_map".into(),
                    bind_keyword: Some("USE_NORMAL_MAP".into()),
                    required_keyword_eq: None,
                },
                ShaderTextureSlotHint {
                    name: "metallic_roughness_map".into(),
                    bind_keyword: Some("USE_MR_MAP".into()),
                    required_keyword_eq: None,
                },
                ShaderTextureSlotHint {
                    name: "occlusion_map".into(),
                    bind_keyword: None,
                    required_keyword_eq: Some(("AO_SOURCE".into(), VariantValue::Int(2))),
                },
                ShaderTextureSlotHint {
                    name: "emissive_map".into(),
                    bind_keyword: Some("USE_EMISSIVE_MAP".into()),
                    required_keyword_eq: None,
                },
                ShaderTextureSlotHint {
                    name: "detail_map".into(),
                    bind_keyword: Some("USE_DETAIL_MAP".into()),
                    required_keyword_eq: None,
                },
                ShaderTextureSlotHint {
                    name: "coat_map".into(),
                    bind_keyword: Some(LAYER_MAPS.into()),
                    required_keyword_eq: Some(("SHADING_MODEL".into(), VariantValue::Int(2))),
                },
                ShaderTextureSlotHint {
                    name: "coat_roughness_map".into(),
                    bind_keyword: Some(LAYER_MAPS.into()),
                    required_keyword_eq: Some(("SHADING_MODEL".into(), VariantValue::Int(2))),
                },
                ShaderTextureSlotHint {
                    name: "transmission_map".into(),
                    bind_keyword: Some(LAYER_MAPS.into()),
                    required_keyword_eq: Some(("USE_TRANSMISSION".into(), VariantValue::Bool(true))),
                },
                ShaderTextureSlotHint {
                    name: "thickness_map".into(),
                    bind_keyword: Some(LAYER_MAPS.into()),
                    required_keyword_eq: Some(("USE_TRANSMISSION".into(), VariantValue::Bool(true))),
                },
            ]),
            default_keywords: BTreeMap::from([
                ("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(false)),
                ("USE_NORMAL_MAP".into(), VariantValue::Bool(false)),
                ("USE_MR_MAP".into(), VariantValue::Bool(false)),
                ("USE_EMISSIVE_MAP".into(), VariantValue::Bool(false)),
                ("USE_DETAIL_MAP".into(), VariantValue::Bool(false)),
                (LAYER_MAPS.into(), VariantValue::Bool(false)),
                ("AO_SOURCE".into(), VariantValue::Int(0)),
            ]),
            source_hash: None,
        }
    }

    pub fn builtin_unlit() -> Self {
        Self {
            domain: ShaderDomain::Surface,
            hidden: false,
            default_render_state: MaterialRenderState::default(),
            lock_static_switches: false,
            declared_textures: Some(vec![ShaderTextureSlotHint {
                name: "base_color_map".into(),
                bind_keyword: Some("USE_BASE_COLOR_MAP".into()),
                required_keyword_eq: None,
            }]),
            default_keywords: BTreeMap::from([(
                "USE_BASE_COLOR_MAP".into(),
                VariantValue::Bool(false),
            )]),
            source_hash: None,
        }
    }

    pub fn for_builtin(uid: AssetUid) -> Option<Self> {
        if uid == builtin_uids::lit_shader() {
            Some(Self::builtin_lit())
        } else if uid == builtin_uids::unlit_shader() {
            Some(Self::builtin_unlit())
        } else {
            builtin_uids::shader_info(uid).map(|info| Self {
                domain: info.domain,
                hidden: !info.domain.is_surface(),
                ..Default::default()
            })
        }
    }
}

/// Strips `//` line comments and nested `/* ... */` block comments from WGSL/WESL source.
fn strip_wgsl_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    let mut block_depth = 0usize;
    let mut in_line_comment = false;
    while i < bytes.len() {
        if in_line_comment {
            if bytes[i] == b'\n' {
                in_line_comment = false;
                out.push('\n');
            } else {
                out.push(' ');
            }
            i += 1;
            continue;
        }
        if block_depth > 0 {
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                block_depth += 1;
                out.push_str("  ");
                i += 2;
            } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                block_depth -= 1;
                out.push_str("  ");
                i += 2;
            } else {
                if bytes[i] == b'\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            in_line_comment = true;
            out.push_str("  ");
            i += 2;
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            block_depth = 1;
            out.push_str("  ");
            i += 2;
        } else {
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let part = s[start..i].trim();
                if !part.is_empty() {
                    out.push(part);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

fn extract_balanced_parens(s: &str) -> Option<(&str, &str)> {
    let rest = s.trim_start().strip_prefix('(')?;
    let mut depth = 1usize;
    for (i, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&rest[..i], &rest[i + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

fn take_ident(s: &str) -> Option<(&str, &str)> {
    let trimmed = s.trim_start();
    let first = trimmed.chars().next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    let end = trimmed
        .char_indices()
        .find(|(_, ch)| !(ch.is_ascii_alphanumeric() || *ch == '_'))
        .map_or(trimmed.len(), |(i, _)| i);
    Some((&trimmed[..end], &trimmed[end..]))
}

fn apply_shader_option(key: &str, val: &str, hints: &mut ShaderMaterialHints) {
    let cleaned = val.trim().trim_matches('"').trim_matches('\'');
    match key {
        "domain" => {
            if let Some(d) = ShaderDomain::parse_name(cleaned) {
                hints.domain = d;
            }
        }
        "blend" | "alpha_mode" => match cleaned.to_ascii_lowercase().as_str() {
            "opaque" | "replace" => hints.default_render_state.blend = MaterialBlendMode::Opaque,
            "mask" | "alpha_mask" | "cutout" => {
                hints.default_render_state.blend = MaterialBlendMode::Mask;
            }
            "blend" | "alpha" | "transparent" => {
                hints.default_render_state.blend = MaterialBlendMode::Blend;
            }
            "additive" | "add" => hints.default_render_state.blend = MaterialBlendMode::Additive,
            "premultiply" | "premultiplied" => {
                hints.default_render_state.blend = MaterialBlendMode::Premultiply;
            }
            _ => {}
        },
        "cull" => match cleaned.to_ascii_lowercase().as_str() {
            "none" | "off" => hints.default_render_state.cull = MaterialCullMode::None,
            "front" => hints.default_render_state.cull = MaterialCullMode::Front,
            "back" => hints.default_render_state.cull = MaterialCullMode::Back,
            _ => {}
        },
        "depth_write" => match cleaned.to_ascii_lowercase().as_str() {
            "true" => hints.default_render_state.depth_write = true,
            "false" => hints.default_render_state.depth_write = false,
            _ => {}
        },
        "depth_test" => match cleaned.to_ascii_lowercase().as_str() {
            "never" => hints.default_render_state.depth_test = DepthCompareOp::Never,
            "less" => hints.default_render_state.depth_test = DepthCompareOp::Less,
            "less_equal" | "lequal" => {
                hints.default_render_state.depth_test = DepthCompareOp::LessEqual;
            }
            "equal" => hints.default_render_state.depth_test = DepthCompareOp::Equal,
            "greater_equal" | "gequal" => {
                hints.default_render_state.depth_test = DepthCompareOp::GreaterEqual;
            }
            "greater" => hints.default_render_state.depth_test = DepthCompareOp::Greater,
            "always" => hints.default_render_state.depth_test = DepthCompareOp::Always,
            _ => {}
        },
        "queue_offset" => {
            if let Ok(q) = cleaned.parse::<i16>() {
                hints.default_render_state.queue_offset = q;
            }
        }
        "lock_static_switches" => {
            hints.lock_static_switches = !matches!(cleaned.to_ascii_lowercase().as_str(), "false");
        }
        _ => {}
    }
}

/// Parses `@shader(...)`, `@lock_static_switches`, `@keyword override ...`, and `@material_texture`
/// declarations directly from a `.wesl` source string (ignoring comments).
pub fn parse_shader_material_hints_from_wesl(src: &str) -> ShaderMaterialHints {
    let clean = strip_wgsl_comments(src);
    let mut hints = ShaderMaterialHints::default();
    let mut explicit_domain = false;
    let mut explicit_hidden: Option<bool> = None;
    let mut explicit_pass_roles: Vec<String> = Vec::new();
    let mut textures: Vec<ShaderTextureSlotHint> = Vec::new();
    let has_eval_post = clean.contains("fn eval_post");

    let mut cursor = clean.as_str();
    while let Some(at_idx) = cursor.find('@') {
        let after_at = &cursor[at_idx + 1..];
        let Some((attr_name, after_name)) = take_ident(after_at) else {
            cursor = after_at;
            continue;
        };
        match attr_name {
            "shader" => {
                if let Some((body, rest)) = extract_balanced_parens(after_name) {
                    for part in split_top_level_commas(body) {
                        if let Some((opt_name, opt_rest)) = take_ident(part) {
                            if opt_name == "domain" {
                                explicit_domain = true;
                            }
                            if let Some((inner, _)) = extract_balanced_parens(opt_rest) {
                                if opt_name == "hidden" {
                                    explicit_hidden = Some(
                                        !matches!(inner.trim().to_ascii_lowercase().as_str(), "false"),
                                    );
                                } else {
                                    apply_shader_option(opt_name, inner, &mut hints);
                                }
                            } else if opt_name == "lock_static_switches" {
                                hints.lock_static_switches = true;
                            } else if opt_name == "hidden" {
                                explicit_hidden = Some(true);
                            }
                        }
                    }
                    cursor = rest;
                    continue;
                }
            }
            "lock_static_switches" => {
                hints.lock_static_switches = true;
            }
            "pass" => {
                if let Some((body, rest)) = extract_balanced_parens(after_name) {
                    for part in split_top_level_commas(body) {
                        if let Some((opt_name, opt_rest)) = take_ident(part)
                            && opt_name == "role"
                            && let Some((inner, _)) = extract_balanced_parens(opt_rest)
                        {
                            let role = inner.trim().trim_matches('"').trim_matches('\'');
                            if !role.is_empty() {
                                explicit_pass_roles.push(role.to_owned());
                            }
                        }
                    }
                    cursor = rest;
                    continue;
                }
            }
            "keyword" => {
                let mut scan = after_name.trim_start();
                while scan.starts_with('@') {
                    let Some((_, after_a)) = take_ident(&scan[1..]) else {
                        break;
                    };
                    if let Some((_, rest)) = extract_balanced_parens(after_a) {
                        scan = rest.trim_start();
                    } else {
                        scan = after_a.trim_start();
                    }
                }
                if let Some(after_kw) = scan.strip_prefix("override")
                    && after_kw
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_whitespace())
                    && let Some((kw_name, after_kw_name)) = take_ident(after_kw)
                    && let Some(semi) = after_kw_name.find(';')
                {
                    let decl = &after_kw_name[..semi];
                    if let Some((_, rhs)) = decl.split_once('=') {
                        let rhs = rhs.trim();
                        if rhs == "true" {
                            hints
                                .default_keywords
                                .insert(kw_name.to_owned(), VariantValue::Bool(true));
                        } else if rhs == "false" {
                            hints
                                .default_keywords
                                .insert(kw_name.to_owned(), VariantValue::Bool(false));
                        } else if let Ok(v) = rhs.trim_end_matches(['i', 'u']).parse::<i32>() {
                            hints
                                .default_keywords
                                .insert(kw_name.to_owned(), VariantValue::Int(v));
                        }
                    }
                }
            }
            "material_texture" => {
                let mut scan = after_name.trim_start();
                let mut bind_keyword: Option<String> = None;
                while scan.starts_with('@') {
                    let Some((sub_attr, after_a)) = take_ident(&scan[1..]) else {
                        break;
                    };
                    if let Some((inner, rest)) = extract_balanced_parens(after_a) {
                        if sub_attr == "bind_keyword" {
                            let kw = inner.trim().trim_matches('"').trim_matches('\'');
                            if !kw.is_empty() {
                                bind_keyword = Some(kw.to_owned());
                            }
                        }
                        scan = rest.trim_start();
                    } else {
                        scan = after_a.trim_start();
                    }
                }
                if let Some(after_var) = scan.strip_prefix("var")
                    && after_var
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_whitespace())
                    && let Some((tex_name, _)) = take_ident(after_var)
                {
                    textures.push(ShaderTextureSlotHint {
                        name: tex_name.to_owned(),
                        bind_keyword,
                        required_keyword_eq: None,
                    });
                }
            }
            _ => {}
        }
        cursor = after_name;
    }

    if !explicit_domain && !explicit_pass_roles.is_empty() {
        let refs: Vec<&str> = explicit_pass_roles.iter().map(String::as_str).collect();
        hints.domain = ShaderDomain::infer_from_roles(&refs);
    } else if !explicit_domain && has_eval_post {
        hints.domain = ShaderDomain::PostProcess;
    }
    let is_eval_post =
        hints.domain == ShaderDomain::PostProcess && has_eval_post && explicit_pass_roles.is_empty();
    hints.hidden = explicit_hidden.unwrap_or(!(hints.domain.is_surface() || is_eval_post));
    if hints.domain.is_surface() || is_eval_post {
        hints.declared_textures = Some(textures);
    }
    hints
}

fn resolve_shader_hints_with_reader(
    registry: &AssetRegistry,
    shader_uid: AssetUid,
    read_file: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> ShaderMaterialHints {
    if let Some(builtin) = ShaderMaterialHints::for_builtin(shader_uid) {
        return builtin;
    }
    let Some(rec) = registry.get(shader_uid) else {
        return ShaderMaterialHints::default();
    };
    if rec.kind != ResourceKind::ShaderLibrary {
        return ShaderMaterialHints::default();
    }
    let Some(raw) = read_file(&rec.source_file) else {
        return ShaderMaterialHints::default();
    };
    let mut hasher = Blake3::new();
    hasher.update(rec.source_file.as_bytes());
    hasher.update(b"\0");
    hasher.update(&raw);

    let Ok(text) = std::str::from_utf8(&raw) else {
        return ShaderMaterialHints::default();
    };
    let mut hints = if rec.source_file.to_ascii_lowercase().ends_with(".wesl") {
        parse_shader_material_hints_from_wesl(text)
    } else {
        let mut h = ShaderMaterialHints::default();
        if let Ok(val) = toml::from_str::<toml::Value>(text) {
            if let Some(src_rel) = val.get("source").and_then(toml::Value::as_str) {
                let normalized = src_rel.replace('\\', "/");
                let wesl_candidate = if read_file(&normalized).is_some() {
                    Some(normalized)
                } else if let Some((parent, _)) = rec.source_file.rsplit_once('/') {
                    let cand = format!("{parent}/{normalized}");
                    read_file(&cand).is_some().then_some(cand)
                } else {
                    None
                };
                if let Some(wesl_path) = wesl_candidate
                    && let Some(wesl_bytes) = read_file(&wesl_path)
                {
                    hasher.update(b"\0");
                    hasher.update(wesl_path.as_bytes());
                    hasher.update(b"\0");
                    hasher.update(&wesl_bytes);
                    if let Ok(wesl_text) = std::str::from_utf8(&wesl_bytes) {
                        h = parse_shader_material_hints_from_wesl(wesl_text);
                    }
                }
            }
            if let Some(dom_str) = val.get("domain").and_then(toml::Value::as_str)
                && let Some(dom) = ShaderDomain::parse_name(dom_str)
            {
                h.domain = dom;
            } else if val.get("source").is_none()
                && let Some(passes) = val.get("passes").and_then(toml::Value::as_table)
            {
                let roles: Vec<&str> = passes
                    .values()
                    .filter_map(|p| p.get("role").and_then(toml::Value::as_str))
                    .collect();
                if !roles.is_empty() {
                    h.domain = ShaderDomain::infer_from_roles(&roles);
                }
            }
            if let Some(lock) = val
                .get("lock_static_switches")
                .and_then(toml::Value::as_bool)
            {
                h.lock_static_switches = lock;
            }
            for key in [
                "blend",
                "alpha_mode",
                "cull",
                "depth_write",
                "depth_test",
                "queue_offset",
            ] {
                if let Some(v) = val.get(key) {
                    match v {
                        toml::Value::String(s) => apply_shader_option(key, s, &mut h),
                        toml::Value::Boolean(b) => {
                            apply_shader_option(key, if *b { "true" } else { "false" }, &mut h);
                        }
                        toml::Value::Integer(i) => apply_shader_option(key, &i.to_string(), &mut h),
                        _ => {}
                    }
                }
            }
        }
        h
    };
    hints.source_hash = Some(hex_encode(&hasher.finalize()[..16]));
    hints
}

/// Resolves `ShaderMaterialHints` for `shader_uid` from an in-memory project file map + registry.
pub fn shader_material_hints_from_files(
    files: &BTreeMap<String, Vec<u8>>,
    registry: &AssetRegistry,
    shader_uid: AssetUid,
) -> ShaderMaterialHints {
    resolve_shader_hints_with_reader(registry, shader_uid, &|path| files.get(path).cloned())
}

/// Resolves `ShaderMaterialHints` for `shader_uid` from a `WorkspaceStore` + registry.
pub fn shader_material_hints_from_store(
    store: &dyn WorkspaceStore,
    registry: &AssetRegistry,
    shader_uid: AssetUid,
) -> ShaderMaterialHints {
    resolve_shader_hints_with_reader(registry, shader_uid, &|path| store.read_file(path).ok())
}

/// Strips undeclared ("ghost") texture overrides (and matching custom samplers) from a cooked
/// `ResolvedMaterialV2` against the shader's declared `@material_texture` slots so dead glTF
/// extended maps (e.g. `coat_normal_map` on `StandardLit`) and stale cross-shader
/// slots are never packed into `.fcook` / `.fpak` dependencies or streamed at runtime.
pub fn strip_ghost_textures_for_cook(
    resolved: &mut ResolvedMaterialV2,
    hints: &ShaderMaterialHints,
) -> Vec<String> {
    let Some(declared) = &hints.declared_textures else {
        return Vec::new();
    };
    let declared_slots: HashSet<&str> = declared.iter().map(|s| s.name.as_str()).collect();
    let mut removed = Vec::new();
    resolved.textures.retain(|slot, _| {
        let inactive_layer = resolved.shader_uid == builtin_uids::lit_shader()
            && is_layer_map(slot)
            && !layer_active(&resolved.keywords, slot);
        if declared_slots.contains(slot.as_str()) && !inactive_layer {
            true
        } else {
            removed.push(slot.clone());
            false
        }
    });
    for slot in &removed {
        resolved.samplers.remove(&format!("{slot}_sampler"));
    }
    removed
}

/// Material 2.0 inheritance resolver & reverse parent->child dependency graph.
#[derive(Clone, Debug, Default)]
pub struct MaterialInheritanceGraph {
    pub materials: BTreeMap<AssetUid, MaterialAssetV2>,
    pub raw_hashes: BTreeMap<AssetUid, String>,
    pub paths: BTreeMap<AssetUid, String>,
    /// Reverse edges: `parent_uid -> direct child UIDs`.
    pub children: BTreeMap<AssetUid, BTreeSet<AssetUid>>,
}

impl MaterialInheritanceGraph {
    fn insert_legacy(&mut self, v1: MaterialToml, path: String, bytes: &[u8]) -> Result<()> {
        let data = v1.to_legacy_data();
        check_layer_sources(&data, false).map_err(|e| Error(format!("{path}: {e}")))?;
        self.insert(v1.uid, path, convert_v1_material_data_to_v2(&data), bytes);
        Ok(())
    }

    /// Seeds built-in master materials (`/engine/materials/default` and `/engine/materials/default_unlit`)
    /// so user materials can inherit directly from built-in masters.
    pub fn with_builtins() -> Self {
        let mut g = Self::default();
        g.register_builtins();
        g
    }

    pub fn register_builtins(&mut self) {
        let std_lit = MaterialAssetV2::master(builtin_uids::lit_shader());
        self.insert(
            builtin_uids::default_material(),
            "/engine/materials/default".to_owned(),
            std_lit,
            b"builtin-default-standard-lit-v2",
        );
        let unlit = MaterialAssetV2::master(builtin_uids::unlit_shader());
        self.insert(
            builtin_uids::default_unlit_material(),
            "/engine/materials/default_unlit".to_owned(),
            unlit,
            b"builtin-default-unlit-v2",
        );
    }

    pub fn insert(&mut self, uid: AssetUid, path: String, asset: MaterialAssetV2, raw_bytes: &[u8]) {
        if let Some(parent) = asset.parent {
            self.children.entry(parent).or_default().insert(uid);
        }
        let mut h = Blake3::new();
        h.update(raw_bytes);
        self.raw_hashes.insert(uid, hex_encode(&h.finalize()[..16]));
        self.paths.insert(uid, path);
        self.materials.insert(uid, asset);
    }

    /// Loads all `.material.toml` files (both v2 and auto-converted v1) from an in-memory workspace.
    pub fn from_files(files: &BTreeMap<String, Vec<u8>>) -> Result<Self> {
        let mut graph = Self::with_builtins();
        for (path, bytes) in files {
            if path.starts_with("assets/") && path.to_ascii_lowercase().ends_with(".material.toml") {
                if is_v2_material_toml(bytes) {
                    let parsed = MaterialTomlV2::parse(path, bytes)?;
                    graph.insert(parsed.uid, path.clone(), parsed.to_asset(), bytes);
                } else {
                    let v1 = MaterialToml::parse(path, bytes)?;
                    graph.insert_legacy(v1, path.clone(), bytes)?;
                }
            }
        }
        Ok(graph)
    }

    /// Loads all `.material.toml` files from any `WorkspaceStore` (disk or memory).
    pub fn from_store(store: &dyn WorkspaceStore) -> Result<Self> {
        let mut graph = Self::with_builtins();
        for path in store.list_files()? {
            if path.starts_with("assets/") && path.to_ascii_lowercase().ends_with(".material.toml") {
                let bytes = store.read_file(&path)?;
                if is_v2_material_toml(&bytes) {
                    let parsed = MaterialTomlV2::parse(&path, &bytes)?;
                    graph.insert(parsed.uid, path, parsed.to_asset(), &bytes);
                } else {
                    let v1 = MaterialToml::parse(&path, &bytes)?;
                    graph.insert_legacy(v1, path, &bytes)?;
                }
            }
        }
        Ok(graph)
    }

    /// Returns the root master's `shader` UID for `uid` by walking up the inheritance chain.
    pub fn root_shader_uid(&self, uid: AssetUid) -> Result<AssetUid> {
        let chain = self.inheritance_chain(uid)?;
        let root_uid = *chain
            .first()
            .ok_or_else(|| Error(format!("empty material inheritance chain for {uid}")))?;
        self.materials
            .get(&root_uid)
            .and_then(|m| m.shader)
            .ok_or_else(|| Error(format!("root master material {root_uid} missing shader uid")))
    }

    /// Resolves `uid` through its full `parent` inheritance chain, rejecting cycles and enforcing
    /// `lock_static_switches` (from both the root shader and any ancestor material across all depths).
    pub fn resolve(
        &self,
        uid: AssetUid,
        default_render_state: MaterialRenderState,
        shader_locks_switches: impl Fn(AssetUid) -> bool,
    ) -> Result<ResolvedMaterialV2> {
        let shader_uid = self.root_shader_uid(uid)?;
        self.resolve_material(uid, default_render_state, shader_locks_switches(shader_uid))
    }

    fn resolve_material(
        &self,
        uid: AssetUid,
        default_render_state: MaterialRenderState,
        locked_by_shader: bool,
    ) -> Result<ResolvedMaterialV2> {
        let mut mat = ResolvedMaterialV2::resolve_chain_with_options(
            uid,
            default_render_state,
            locked_by_shader,
            |id| {
                self.materials
                    .get(&id)
                    .ok_or_else(|| Error(format!("missing material {id} in inheritance chain")))
            },
        )?;
        if mat.shader_uid != builtin_uids::lit_shader() {
            return Ok(mat);
        }
        let old = mat.keywords.get(LAYER_MAPS).cloned();
        sync_layer_maps(&mut mat.keywords, &mat.textures);
        // A texture override cannot implicitly enable a new variant below a lock.
        // Clearing the last image under a locked, enabled pair retains white bindings.
        if mat.lock_static_switches
            && let Some(parent) = mat.parent_uid
        {
            let mut inherited = BTreeMap::new();
            for id in self.inheritance_chain(parent)? {
                let ancestor = &self.materials[&id];
                for (slot, image) in &ancestor.texture_overrides {
                    if layer_active(&mat.keywords, slot) {
                        inherited.insert(slot, image);
                    }
                }
                if locked_by_shader || ancestor.lock_static_switches {
                    if inherited.values().any(|image| image.is_some()) {
                        mat.keywords
                            .insert(LAYER_MAPS.into(), VariantValue::Bool(true));
                    } else {
                        ensure(
                            !mat.keywords.contains_key(LAYER_MAPS),
                            &format!(
                                "{uid}: cannot enable {LAYER_MAPS} under locked static switches"
                            ),
                        )?;
                    }
                    break;
                }
            }
        }
        if old.as_ref() != mat.keywords.get(LAYER_MAPS) {
            mat.effective_compile_key = ResolvedMaterialV2::compute_compile_key(
                mat.shader_uid,
                &mat.keywords,
                mat.render_state,
            );
        }
        validate_lit_layers(&mat).map_err(|e| Error(format!("{uid}: {e}")))?;
        Ok(mat)
    }

    /// Resolves `uid` using real per-shader `ShaderMaterialHints` (`default_render_state` and
    /// `@lock_static_switches`) looked up from the chain's root `shader_uid`.
    pub fn resolve_with_hints(
        &self,
        uid: AssetUid,
        shader_hints: impl Fn(AssetUid) -> ShaderMaterialHints,
    ) -> Result<(ResolvedMaterialV2, ShaderMaterialHints)> {
        let shader_uid = self.root_shader_uid(uid)?;
        let hints = shader_hints(shader_uid);
        let resolved =
            self.resolve_material(uid, hints.default_render_state, hints.lock_static_switches)?;
        Ok((resolved, hints))
    }

    /// Returns the inheritance chain `[root_master, ..., leaf]` for diagnostics & editor UI.
    pub fn inheritance_chain(&self, uid: AssetUid) -> Result<Vec<AssetUid>> {
        let mut visited = BTreeSet::new();
        let mut chain = Vec::new();
        let mut cur = Some(uid);
        while let Some(id) = cur {
            ensure(
                visited.insert(id),
                &format!("material inheritance cycle detected at {id}"),
            )?;
            chain.push(id);
            cur = self.materials.get(&id).and_then(|m| m.parent);
        }
        chain.reverse();
        Ok(chain)
    }

    /// Returns the transitive set of all descendant materials (children, grandchildren, ...)
    /// that must be invalidated and recooked whenever `parent_uid` is modified.
    pub fn reverse_dependents(&self, parent_uid: AssetUid) -> BTreeSet<AssetUid> {
        let mut affected = BTreeSet::new();
        let mut stack = vec![parent_uid];
        while let Some(cur) = stack.pop() {
            if let Some(kids) = self.children.get(&cur) {
                for &kid in kids {
                    if affected.insert(kid) {
                        stack.push(kid);
                    }
                }
            }
        }
        affected
    }

    /// Computes a deterministic hash covering `uid` AND every ancestor in its `parent` chain
    /// (with cycle detection) so editing any parent automatically changes every descendant's
    /// cache freshness key in `DiskCooker` / `LazyCooker`.
    pub fn effective_source_hash(&self, uid: AssetUid) -> Result<String> {
        let chain = self.inheritance_chain(uid)?;
        let mut h = Blake3::new();
        h.update(b"FLXMAT02-CHAIN\0");
        // Recook only affected StandardLit chains whose maps were previously stripped.
        if self.materials[&chain[0]].shader == Some(builtin_uids::lit_shader())
            && chain.iter().any(|id| {
                self.materials[id]
                    .texture_overrides
                    .keys()
                    .any(|s| is_layer_map(s))
            })
        {
            h.update(b"StandardLit-layer-maps-v1\0");
        }
        for id in chain {
            let hash = self
                .raw_hashes
                .get(&id)
                .ok_or_else(|| Error(format!("missing parent material {id} in inheritance graph")))?;
            h.update(id.as_bytes());
            h.update(hash.as_bytes());
        }
        Ok(hex_encode(&h.finalize()[..16]))
    }

    pub fn validate_all(
        &self,
        shader_locks_switches: impl Fn(AssetUid) -> bool,
    ) -> Result<()> {
        for &uid in self.materials.keys() {
            self.resolve(uid, MaterialRenderState::default(), &shader_locks_switches)?;
        }
        Ok(())
    }
}

fn alpha_mode_to_blend(mode: AlphaMode) -> MaterialBlendMode {
    match mode {
        AlphaMode::Opaque => MaterialBlendMode::Opaque,
        AlphaMode::Mask => MaterialBlendMode::Mask,
        AlphaMode::Blend => MaterialBlendMode::Blend,
        AlphaMode::Additive => MaterialBlendMode::Additive,
    }
}

/// Losslessly converts a 1.0 `MaterialToml` into a 2.0 `MaterialTomlV2` targeting
/// `StandardLit` (or `Unlit` when `pbr.unlit == true`, or preserving a custom shader UID).
pub fn convert_v1_material_toml_to_v2(v1: &MaterialToml) -> MaterialTomlV2 {
    MaterialTomlV2::from_asset(v1.uid, &convert_v1_material_data_to_v2(&v1.to_legacy_data()))
}

/// Converts 1.0 intermediate material data (from `.material.toml` v1 or glTF import) into `MaterialAssetV2`.
pub fn convert_v1_material_data_to_v2(v1: &LegacyMaterialV1Data) -> MaterialAssetV2 {
    let pbr = v1.pbr.as_deref();
    let is_unlit = pbr.is_some_and(|p| p.unlit) && v1.shader == builtin_uids::lit_shader();
    let target_shader = if is_unlit {
        builtin_uids::unlit_shader()
    } else {
        v1.shader
    };

    let mut params = BTreeMap::new();
    let mut textures: BTreeMap<String, Option<AssetUid>> = BTreeMap::new();
    let mut keywords = BTreeMap::new();
    let mut render_state = MaterialRenderStateOverrides::default();

    let blend = alpha_mode_to_blend(v1.alpha_mode);
    if blend != MaterialBlendMode::Opaque {
        render_state.blend = Some(blend);
        if blend.is_transparent() {
            render_state.depth_write = Some(false);
        }
    }
    if v1.double_sided {
        render_state.cull = Some(MaterialCullMode::None);
    }

    if v1.base_color != [1.0, 1.0, 1.0, 1.0] {
        params.insert("base_color".into(), ParamValue::Vec4(v1.base_color));
    }
    if v1.uv_transform != LEGACY_IDENTITY_UV {
        params.insert("uv_transform".into(), ParamValue::Vec4(v1.uv_transform));
    }
    if (v1.alpha_cutoff - 0.5).abs() > 1e-6 {
        params.insert("alpha_cutoff".into(), ParamValue::F32(v1.alpha_cutoff));
    }
    if v1.alpha_mode == AlphaMode::Mask {
        keywords.insert("USE_ALPHA_MASK".into(), VariantValue::Bool(true));
    }
    if let Some(tex) = v1.base_color_texture {
        textures.insert("base_color_map".into(), Some(tex));
        keywords.insert("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(true));
    }

    if is_unlit {
        if let Some(p) = pbr
            && (p.emissive_strength - 1.0).abs() > 1e-6
        {
            params.insert("intensity".into(), ParamValue::F32(p.emissive_strength));
        }
        return MaterialAssetV2 {
            format_version: MATERIAL_V2_VERSION,
            shader: Some(target_shader),
            parent: None,
            lock_static_switches: false,
            render_state_overrides: render_state,
            keyword_overrides: keywords,
            param_overrides: params,
            texture_overrides: textures,
            sampler_overrides: BTreeMap::new(),
        };
    }

    // StandardLit (or custom surface shader): DOUBLE_SIDED derives automatically from cull = none.
    if v1.metallic != 0.0 {
        params.insert("metallic".into(), ParamValue::F32(v1.metallic));
    }
    if (v1.roughness - 0.5).abs() > 1e-6 {
        params.insert("roughness".into(), ParamValue::F32(v1.roughness));
    }
    if (v1.normal_scale - 1.0).abs() > 1e-6 {
        params.insert("normal_scale".into(), ParamValue::F32(v1.normal_scale));
    }
    if (v1.occlusion_strength - 1.0).abs() > 1e-6 {
        params.insert(
            "occlusion_strength".into(),
            ParamValue::F32(v1.occlusion_strength),
        );
    }
    if v1.emissive_factor != [0.0, 0.0, 0.0] {
        params.insert(
            "emissive_factor".into(),
            ParamValue::Vec4([
                v1.emissive_factor[0],
                v1.emissive_factor[1],
                v1.emissive_factor[2],
                1.0,
            ]),
        );
    }

    if let Some(tex) = v1.normal_texture {
        textures.insert("normal_map".into(), Some(tex));
        keywords.insert("USE_NORMAL_MAP".into(), VariantValue::Bool(true));
    }
    if let Some(tex) = v1.metallic_roughness_texture {
        textures.insert("metallic_roughness_map".into(), Some(tex));
        keywords.insert("USE_MR_MAP".into(), VariantValue::Bool(true));
    }
    if let Some(occ_tex) = v1.occlusion_texture {
        if v1.metallic_roughness_texture == Some(occ_tex) {
            keywords.insert("AO_SOURCE".into(), VariantValue::Int(1));
        } else {
            textures.insert("occlusion_map".into(), Some(occ_tex));
            keywords.insert("AO_SOURCE".into(), VariantValue::Int(2));
        }
    }
    if let Some(tex) = v1.emissive_texture {
        textures.insert("emissive_map".into(), Some(tex));
        keywords.insert("USE_EMISSIVE_MAP".into(), VariantValue::Bool(true));
    }
    if let Some(anim) = v1.emissive_animation {
        params.insert(
            "emissive_grid_fps".into(),
            ParamValue::Vec4([anim.columns as f32, anim.rows as f32, anim.fps, 0.0]),
        );
    }
    if let Some(det) = v1.detail {
        textures.insert("detail_map".into(), Some(det.texture));
        keywords.insert("USE_DETAIL_MAP".into(), VariantValue::Bool(true));
        params.insert(
            "detail_params".into(),
            ParamValue::Vec4([det.tiling, det.albedo, det.normal, det.roughness]),
        );
    }

    // Single-select SHADING_MODEL (Anisotropic=4 > Cloth=3 > ClearCoat=2 > SpecularTint=6 > Foliage=5 > DefaultLit=1)
    let sheen_color = pbr.map_or([0.0; 3], |p| p.sheen_color);
    let sheen_rough = pbr.map_or(0.5, |p| p.sheen_roughness);
    let has_aniso = pbr.is_some_and(|p| p.anisotropy > 0.0);
    let has_cloth = v1.sheen > 0.0 || sheen_color.iter().any(|&c| c > 0.0);
    let has_coat = v1.clearcoat > 0.0;
    let has_spec_tint = pbr.is_some_and(|p| {
        p.iridescence > 0.0
            || p.retroreflection > 0.0
            || p.specular_color != [1.0, 1.0, 1.0]
            || (p.specular - 1.0).abs() > 1e-6
    });
    let has_foliage = v1.translucency > 0.0;

    let selected_sm: i32 = if has_aniso {
        4
    } else if has_cloth {
        3
    } else if has_coat {
        2
    } else if has_spec_tint {
        6
    } else if has_foliage {
        5
    } else {
        1
    };
    if selected_sm != 1 {
        keywords.insert("SHADING_MODEL".into(), VariantValue::Int(selected_sm));
    }

    if selected_sm == 2 {
        params.insert("coat_weight".into(), ParamValue::F32(v1.clearcoat));
        params.insert("coat_roughness".into(), ParamValue::F32(v1.coat_roughness));
    }
    if selected_sm == 3 {
        if v1.sheen > 0.0 {
            params.insert("sheen".into(), ParamValue::F32(v1.sheen));
        }
        if sheen_color.iter().any(|&c| c > 0.0) {
            params.insert(
                "sheen_color".into(),
                ParamValue::Vec4([sheen_color[0], sheen_color[1], sheen_color[2], 1.0]),
            );
            params.insert(
                "sheen_roughness".into(),
                ParamValue::F32(sheen_rough.clamp(0.05, 1.0)),
            );
        }
        if v1.translucency > 0.0 {
            params.insert("translucency".into(), ParamValue::F32(v1.translucency));
        }
    }
    if selected_sm == 5 {
        params.insert("translucency".into(), ParamValue::F32(v1.translucency));
    }

    // Transmission / Optics / Lens
    let trans_factor = v1
        .transmission
        .map(|t| t.amount)
        .unwrap_or_else(|| pbr.map_or(0.0, |p| p.transmission));
    if trans_factor > 0.0 {
        keywords.insert("USE_TRANSMISSION".into(), VariantValue::Bool(true));
        params.insert("transmission".into(), ParamValue::F32(trans_factor));
        let ior = v1
            .transmission
            .map(|t| t.ior)
            .unwrap_or_else(|| pbr.map_or(1.5, |p| p.ior));
        if (ior - 1.5).abs() > 1e-6 {
            params.insert("ior".into(), ParamValue::F32(ior));
        }
        let thickness = v1
            .transmission
            .map(|t| t.thickness)
            .unwrap_or_else(|| pbr.map_or(0.01, |p| p.thickness));
        let atten_dist = v1
            .transmission
            .map(|t| t.attenuation_distance)
            .unwrap_or_else(|| pbr.and_then(|p| p.attenuation_distance).unwrap_or(1.0));
        let lens_radius = v1.transmission.map_or(0.0, |t| t.lens_radius);
        let dispersion = v1
            .transmission
            .map(|t| t.dispersion)
            .unwrap_or_else(|| pbr.map_or(0.0, |p| p.dispersion));
        params.insert(
            "optics_params".into(),
            ParamValue::Vec4([thickness, atten_dist, lens_radius, dispersion]),
        );
        if let Some(p) = pbr
            && p.attenuation_color != [1.0, 1.0, 1.0]
        {
            params.insert(
                "attenuation_color".into(),
                ParamValue::Vec4([
                    p.attenuation_color[0],
                    p.attenuation_color[1],
                    p.attenuation_color[2],
                    1.0,
                ]),
            );
        }
    }

    // Extended PBR features (`KHR_materials_*`)
    if let Some(p) = pbr {
        if (p.emissive_strength - 1.0).abs() > 1e-6 {
            params.insert(
                "emissive_strength".into(),
                ParamValue::F32(p.emissive_strength),
            );
        }
        if (p.ior - 1.5).abs() > 1e-6 && !params.contains_key("ior") {
            params.insert("ior".into(), ParamValue::F32(p.ior));
        }
        if (p.specular - 1.0).abs() > 1e-6 {
            params.insert("specular".into(), ParamValue::F32(p.specular));
        }
        if (p.specular - 1.0).abs() > 1e-6 || p.specular_color != [1.0, 1.0, 1.0] {
            params.insert(
                "specular_color".into(),
                ParamValue::Vec4([
                    p.specular_color[0],
                    p.specular_color[1],
                    p.specular_color[2],
                    p.specular,
                ]),
            );
        }
        if selected_sm == 4 && p.anisotropy > 0.0 {
            params.insert("anisotropy".into(), ParamValue::F32(p.anisotropy));
            if p.anisotropy_rotation != 0.0 {
                params.insert(
                    "anisotropy_rotation".into(),
                    ParamValue::F32(p.anisotropy_rotation),
                );
            }
        }
        if selected_sm == 6 && (p.iridescence > 0.0 || p.retroreflection > 0.0) {
            params.insert(
                "iridescence_params".into(),
                ParamValue::Vec4([
                    p.iridescence,
                    p.iridescence_ior,
                    p.thickness_max_nm,
                    p.retroreflection,
                ]),
            );
        }
        // Preserve extended glTF slots and sampler overrides. StandardLit shares
        // the base UV transform. Source validation rejects incompatible layer UVs.
        let mut samplers = BTreeMap::new();
        for (&slot, info) in &p.maps {
            use crate::legacy_v1_toml::LegacyMapSlot as S;
            let slot_name = match slot {
                S::Base => "base_color_map",
                S::Normal => "normal_map",
                S::MetalRough => "metallic_roughness_map",
                S::Occlusion => "occlusion_map",
                S::Emissive => "emissive_map",
                S::Coat => "coat_map",
                S::CoatRoughness => "coat_roughness_map",
                S::CoatNormal => "coat_normal_map",
                S::Specular => "specular_map",
                S::SpecularColor => "specular_color_map",
                S::SheenColor => "sheen_color_map",
                S::SheenRoughness => "sheen_roughness_map",
                S::Transmission => "transmission_map",
                S::Thickness => "thickness_map",
                S::Iridescence => "iridescence_map",
                S::IridescenceThickness => "iridescence_thickness_map",
                S::Anisotropy => "anisotropy_map",
                S::Retroreflection => "retroreflection_map",
            };
            if let Some(tex) = info.texture
                && !textures.contains_key(slot_name)
            {
                textures.insert(slot_name.into(), Some(tex));
            }
            if slot == S::Base
                && !params.contains_key("uv_transform")
                && (info.scale != [1.0, 1.0] || info.offset != [0.0, 0.0])
            {
                params.insert(
                    "uv_transform".into(),
                    ParamValue::Vec4([info.scale[0], info.scale[1], info.offset[0], info.offset[1]]),
                );
            }
            if info.wrap != [10497, 10497] || info.mag_filter != 9729 || info.min_filter != 9987 {
                use falx_runtime::fileloader::cooked::{FilterMode, WrapMode};
                let wrap = |w: u32| match w {
                    33071 => WrapMode::ClampToEdge,
                    33648 => WrapMode::MirrorRepeat,
                    _ => WrapMode::Repeat,
                };
                let mag = if info.mag_filter == 9728 {
                    FilterMode::Nearest
                } else {
                    FilterMode::Linear
                };
                let min = if matches!(info.min_filter, 9728 | 9984 | 9986) {
                    FilterMode::Nearest
                } else {
                    FilterMode::Linear
                };
                let mip = if matches!(info.min_filter, 9984 | 9985) {
                    FilterMode::Nearest
                } else {
                    FilterMode::Linear
                };
                samplers.insert(
                    format!("{slot_name}_sampler"),
                    MaterialSamplerDesc {
                        wrap_u: wrap(info.wrap[0]),
                        wrap_v: wrap(info.wrap[1]),
                        wrap_w: WrapMode::ClampToEdge,
                        min_filter: min,
                        mag_filter: mag,
                        mip_filter: mip,
                        anisotropy: 1,
                    },
                );
            }
        }
        if target_shader == builtin_uids::lit_shader() {
            sync_layer_maps(&mut keywords, &textures);
        }
        return MaterialAssetV2 {
            format_version: MATERIAL_V2_VERSION,
            shader: Some(target_shader),
            parent: None,
            lock_static_switches: false,
            render_state_overrides: render_state,
            keyword_overrides: keywords,
            param_overrides: params,
            texture_overrides: textures,
            sampler_overrides: samplers,
        };
    }

    MaterialAssetV2 {
        format_version: MATERIAL_V2_VERSION,
        shader: Some(target_shader),
        parent: None,
        lock_static_switches: false,
        render_state_overrides: render_state,
        keyword_overrides: keywords,
        param_overrides: params,
        texture_overrides: textures,
        sampler_overrides: BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy_v1_toml::{LegacyDetailLayer, LegacyEmissiveAnimation, LegacyPbrFeatures};
    use falx_runtime::fileloader::cooked::Transmission;

    #[test]
    fn three_level_inheritance_reverse_invalidation_cycle_and_switch_locks() {
        let master_uid = AssetUid::deterministic("test", "/assets/mat/master");
        let mid_uid = AssetUid::deterministic("test", "/assets/mat/mid");
        let leaf_uid = AssetUid::deterministic("test", "/assets/mat/leaf");
        let sibling_uid = AssetUid::deterministic("test", "/assets/mat/sibling");
        let tex_a = AssetUid::deterministic("test", "/assets/tex/a");
        let tex_b = AssetUid::deterministic("test", "/assets/tex/b");

        let master = MaterialTomlV2 {
            schema_version: 2,
            uid: master_uid,
            shader: Some(builtin_uids::lit_shader()),
            parent: None,
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::from([
                ("roughness".into(), ParamValue::F32(0.4)),
                ("metallic".into(), ParamValue::F32(0.2)),
            ]),
            textures: BTreeMap::from([("base_color_map".into(), Some(tex_a))]),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::from([("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(true))]),
        };
        let mid = MaterialTomlV2 {
            schema_version: 2,
            uid: mid_uid,
            shader: None,
            parent: Some(master_uid),
            lock_static_switches: true,
            render_state: MaterialRenderStateOverrides {
                cull: Some(MaterialCullMode::None),
                ..Default::default()
            },
            params: BTreeMap::from([("roughness".into(), ParamValue::F32(0.7))]),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::from([("USE_NORMAL_MAP".into(), VariantValue::Bool(true))]),
        };
        let leaf = MaterialTomlV2 {
            schema_version: 2,
            uid: leaf_uid,
            shader: None,
            parent: Some(mid_uid),
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::from([("metallic".into(), ParamValue::F32(0.9))]),
            textures: BTreeMap::from([("normal_map".into(), Some(tex_b))]),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        };
        let sibling = MaterialTomlV2 {
            schema_version: 2,
            uid: sibling_uid,
            shader: Some(builtin_uids::unlit_shader()),
            parent: None,
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::new(),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        };

        let mut files = BTreeMap::from([
            ("assets/mat/master.material.toml".into(), master.to_toml_bytes().unwrap()),
            ("assets/mat/mid.material.toml".into(), mid.to_toml_bytes().unwrap()),
            ("assets/mat/leaf.material.toml".into(), leaf.to_toml_bytes().unwrap()),
            ("assets/mat/sibling.material.toml".into(), sibling.to_toml_bytes().unwrap()),
        ]);
        let graph = MaterialInheritanceGraph::from_files(&files).unwrap();

        // 1. 3-level resolution: leaf inherits shader, base_color_map, roughness=0.7, cull=None, metallic=0.9
        let resolved = graph
            .resolve(leaf_uid, MaterialRenderState::default(), |_| false)
            .unwrap();
        assert_eq!(resolved.shader_uid, builtin_uids::lit_shader());
        assert_eq!(
            graph.inheritance_chain(leaf_uid).unwrap(),
            vec![master_uid, mid_uid, leaf_uid]
        );
        assert_eq!(resolved.params.get("roughness"), Some(&ParamValue::F32(0.7)));
        assert_eq!(resolved.params.get("metallic"), Some(&ParamValue::F32(0.9)));
        assert_eq!(resolved.textures.get("base_color_map"), Some(&Some(tex_a)));
        assert_eq!(resolved.textures.get("normal_map"), Some(&Some(tex_b)));
        assert_eq!(resolved.render_state.cull, MaterialCullMode::None);
        assert_eq!(resolved.keywords.get("USE_NORMAL_MAP"), Some(&VariantValue::Bool(true)));

        // 2. Reverse parent->child dirty propagation & cache hash invalidation
        let deps = graph.reverse_dependents(master_uid);
        assert!(deps.contains(&mid_uid));
        assert!(deps.contains(&leaf_uid));
        assert!(!deps.contains(&sibling_uid));

        let leaf_hash_before = graph.effective_source_hash(leaf_uid).unwrap();
        let sib_hash_before = graph.effective_source_hash(sibling_uid).unwrap();
        let mut master_edited = master.clone();
        master_edited.params.insert("roughness".into(), ParamValue::F32(0.25));
        files.insert(
            "assets/mat/master.material.toml".into(),
            master_edited.to_toml_bytes().unwrap(),
        );
        let graph2 = MaterialInheritanceGraph::from_files(&files).unwrap();
        assert_ne!(graph2.effective_source_hash(leaf_uid).unwrap(), leaf_hash_before);
        assert_eq!(graph2.effective_source_hash(sibling_uid).unwrap(), sib_hash_before);

        // 3. `lock_static_switches` enforcement: child trying to override keywords under locked `mid` fails!
        let mut illegal_leaf = leaf.clone();
        illegal_leaf
            .keywords
            .insert("USE_NORMAL_MAP".into(), VariantValue::Bool(false));
        files.insert(
            "assets/mat/leaf.material.toml".into(),
            illegal_leaf.to_toml_bytes().unwrap(),
        );
        let graph_locked = MaterialInheritanceGraph::from_files(&files).unwrap();
        let err = graph_locked
            .resolve(leaf_uid, MaterialRenderState::default(), |_| false)
            .unwrap_err();
        assert!(err.to_string().contains("locked static switches"), "{err}");

        // 4. Inheritance cycle detection (A -> B -> A)
        let mut cyc_a = master.clone();
        cyc_a.shader = None;
        cyc_a.parent = Some(mid_uid);
        files.insert("assets/mat/master.material.toml".into(), cyc_a.to_toml_bytes().unwrap());
        let graph_cyc = MaterialInheritanceGraph::from_files(&files).unwrap();
        assert!(
            graph_cyc
                .resolve(mid_uid, MaterialRenderState::default(), |_| false)
                .is_err()
        );
        assert!(graph_cyc.effective_source_hash(mid_uid).is_err());
    }

    #[test]
    fn ghost_texture_cleanup_and_v1_to_v2_conversion() {
        let uid = AssetUid::deterministic("test", "/assets/mat/glass");
        let tex_albedo = AssetUid::deterministic("test", "/assets/tex/albedo");
        let tex_orm = AssetUid::deterministic("test", "/assets/tex/orm");
        let tex_detail = AssetUid::deterministic("test", "/assets/tex/detail");

        let v1 = MaterialToml {
            uid,
            shader: builtin_uids::lit_shader(),
            base_color: [0.9, 0.95, 1.0, 0.8],
            emissive_factor: [0.2, 0.1, 0.0],
            metallic: 0.1,
            roughness: 0.15,
            normal_scale: 1.2,
            occlusion_strength: 0.8,
            alpha_mode: AlphaMode::Mask,
            alpha_cutoff: 0.35,
            double_sided: true,
            uv_transform: [2.0, 2.0, 0.1, 0.2],
            sheen: 0.3,
            translucency: 0.4,
            clearcoat: 0.9,
            coat_roughness: 0.08,
            emissive_animation: Some(LegacyEmissiveAnimation {
                columns: 4,
                rows: 4,
                fps: 12.0,
            }),
            detail: Some(LegacyDetailLayer {
                texture: tex_detail,
                tiling: 8.0,
                albedo: 0.2,
                normal: 0.5,
                roughness: 0.1,
            }),
            transmission: Some(Transmission {
                amount: 0.85,
                ior: 1.52,
                thickness: 0.02,
                attenuation_distance: 2.0,
                lens_radius: 0.5,
                dispersion: 0.04,
            }),
            base_color_texture: Some(tex_albedo),
            normal_texture: None,
            metallic_roughness_texture: Some(tex_orm),
            occlusion_texture: Some(tex_orm), // packed ORM!
            emissive_texture: None,
            pbr: Some(Box::new(LegacyPbrFeatures {
                anisotropy: 0.5,
                iridescence: 0.6,
                ..Default::default()
            })),
        };

        let mut v2 = convert_v1_material_toml_to_v2(&v1);
        assert_eq!(v2.schema_version, 2);
        assert_eq!(v2.render_state.blend, Some(MaterialBlendMode::Mask));
        assert_eq!(v2.render_state.cull, Some(MaterialCullMode::None));
        assert_eq!(v2.keywords.get("USE_ALPHA_MASK"), Some(&VariantValue::Bool(true)));
        assert_eq!(v2.keywords.get("AO_SOURCE"), Some(&VariantValue::Int(1)));
        assert_eq!(v2.keywords.get("SHADING_MODEL"), Some(&VariantValue::Int(4)));
        assert_eq!(v2.keywords.get("USE_TRANSMISSION"), Some(&VariantValue::Bool(true)));
        assert_eq!(v2.keywords.get("USE_DETAIL_MAP"), Some(&VariantValue::Bool(true)));
        assert!(!v2.keywords.contains_key("USE_CLEARCOAT"));
        assert!(!v2.keywords.contains_key("USE_PACKED_ORM"));
        assert!(!v2.keywords.contains_key("DOUBLE_SIDED"));
        assert!(!v2.textures.contains_key("occlusion_map"));

        // TOML roundtrip & FLXMAT02 resolved binary roundtrip
        let toml_bytes = v2.to_toml_bytes().unwrap();
        assert!(is_v2_material_toml(&toml_bytes));
        let parsed = MaterialTomlV2::parse("assets/mat/glass.material.toml", &toml_bytes).unwrap();
        assert_eq!(parsed, v2);
        let asset = parsed.to_asset();
        let resolved = ResolvedMaterialV2::resolve_chain(uid, MaterialRenderState::default(), |_| {
            Ok(&asset)
        })
        .unwrap();
        let bin = resolved.encode().unwrap();
        let dec = ResolvedMaterialV2::decode(&bin).unwrap();
        assert_eq!(dec, resolved);

        // Ghost texture cleanup removes inactive `detail_map`
        let removed = v2.clean_ghost_textures(&["base_color_map", "metallic_roughness_map"]);
        assert_eq!(removed, vec!["detail_map"]);
        assert!(!v2.textures.contains_key("detail_map"));
    }

    #[test]
    fn shader_hints_parse_defaults_ignore_comments_enforce_3_level_lock_and_strip_ghosts() {
        let custom_shader_uid = AssetUid::deterministic("test", "/assets/shaders/glass_fx");
        let wesl = r#"
// @shader(blend(opaque), cull(back), depth_write(true))
/* @shader(blend(mask), queue_offset(-5))
   /* nested comment @lock_static_switches */
*/
@shader(shading_model(default_lit), blend(blend), cull(none), depth_write(false), depth_test(less), queue_offset(12))
@lock_static_switches
@material_params
struct MaterialParams {
    tint: vec4<f32>,
};

@material_texture
@srgb
@bind_keyword(USE_ALBEDO)
var albedo_map: texture_2d<f32>;

@material_texture
var always_map: texture_2d<f32>;

@keyword
override USE_ALBEDO: bool = false;
"#;
        let hints = parse_shader_material_hints_from_wesl(wesl);
        assert_eq!(hints.domain, ShaderDomain::Surface);
        assert_eq!(hints.default_render_state.blend, MaterialBlendMode::Blend);
        assert_eq!(hints.default_render_state.cull, MaterialCullMode::None);
        assert!(!hints.default_render_state.depth_write);
        assert_eq!(hints.default_render_state.depth_test, DepthCompareOp::Less);
        assert_eq!(hints.default_render_state.queue_offset, 12);
        assert!(hints.lock_static_switches);
        let declared = hints.declared_textures.as_ref().unwrap();
        assert_eq!(declared.len(), 2);
        assert_eq!(declared[0].name, "albedo_map");
        assert_eq!(declared[0].bind_keyword.as_deref(), Some("USE_ALBEDO"));
        assert_eq!(declared[1].name, "always_map");
        assert_eq!(declared[1].bind_keyword, None);

        let root_uid = AssetUid::deterministic("test", "/assets/mat/glass_root");
        let mid_uid = AssetUid::deterministic("test", "/assets/mat/glass_mid");
        let leaf_uid = AssetUid::deterministic("test", "/assets/mat/glass_leaf");
        let tex_keep = AssetUid::deterministic("test", "/assets/tex/keep");
        let tex_ghost = AssetUid::deterministic("test", "/assets/tex/ghost");
        let tex_undecl = AssetUid::deterministic("test", "/assets/tex/undecl");

        let root = MaterialTomlV2 {
            schema_version: 2,
            uid: root_uid,
            shader: Some(custom_shader_uid),
            parent: None,
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::new(),
            textures: BTreeMap::from([
                ("always_map".into(), Some(tex_keep)),
                ("albedo_map".into(), Some(tex_ghost)),
                ("coat_map".into(), Some(tex_undecl)),
            ]),
            samplers: BTreeMap::from([(
                "coat_map_sampler".into(),
                MaterialSamplerDesc::default(),
            )]),
            keywords: BTreeMap::new(),
        };
        let mid_ok = MaterialTomlV2 {
            schema_version: 2,
            uid: mid_uid,
            shader: None,
            parent: Some(root_uid),
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::new(),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        };
        let leaf = MaterialTomlV2 {
            schema_version: 2,
            uid: leaf_uid,
            shader: None,
            parent: Some(mid_uid),
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::new(),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        };
        let mut files = BTreeMap::from([
            ("assets/mat/glass_root.material.toml".into(), root.to_toml_bytes().unwrap()),
            ("assets/mat/glass_mid.material.toml".into(), mid_ok.to_toml_bytes().unwrap()),
            ("assets/mat/glass_leaf.material.toml".into(), leaf.to_toml_bytes().unwrap()),
        ]);
        let graph = MaterialInheritanceGraph::from_files(&files).unwrap();
        let (mut resolved, resolved_hints) = graph
            .resolve_with_hints(leaf_uid, |_| hints.clone())
            .unwrap();
        assert_eq!(resolved.render_state.blend, MaterialBlendMode::Blend);
        assert_eq!(resolved.render_state.cull, MaterialCullMode::None);
        assert!(!resolved.render_state.depth_write);
        assert_eq!(resolved.render_state.queue_offset, 12);
        assert!(resolved.lock_static_switches);

        let stripped = strip_ghost_textures_for_cook(&mut resolved, &resolved_hints);
        assert_eq!(stripped, vec!["coat_map".to_string()]);
        assert_eq!(resolved.textures.len(), 2);
        assert_eq!(resolved.textures.get("always_map"), Some(&Some(tex_keep)));
        assert_eq!(resolved.textures.get("albedo_map"), Some(&Some(tex_ghost)));
        assert!(!resolved.samplers.contains_key("coat_map_sampler"));

        let mut mid_bad = mid_ok;
        mid_bad
            .keywords
            .insert("USE_ALBEDO".into(), VariantValue::Bool(true));
        files.insert(
            "assets/mat/glass_mid.material.toml".into(),
            mid_bad.to_toml_bytes().unwrap(),
        );
        let graph_bad = MaterialInheritanceGraph::from_files(&files).unwrap();
        let err = graph_bad
            .resolve_with_hints(leaf_uid, |_| hints.clone())
            .unwrap_err();
        assert!(err.to_string().contains("locked static switches"), "{err}");
    }
}
