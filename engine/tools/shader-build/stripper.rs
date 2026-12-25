//! Minimal `.shader.toml` 2.0 header parser and optional variant Stripper rules.

use crate::Result;
use falx_runtime::fileloader::{shader::VariantValue, uid::AssetUid};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StripperConfig {
    /// Explicit forbidden keyword combinations (each map is a conjunction: if all entries match, strip).
    pub exclude: Vec<BTreeMap<String, VariantValue>>,
    /// Per-platform keyword exclusions (`"web" | "dx12" | "vulkan" | "android"`).
    pub platform_exclude: BTreeMap<String, Vec<BTreeMap<String, VariantValue>>>,
    /// Per-quality-tier keyword exclusions (`"low" | "medium" | "high"`).
    pub quality_exclude: BTreeMap<String, Vec<BTreeMap<String, VariantValue>>>,
    /// Optional pass-name exclusions (e.g. skip `"planar"` on a shader that never reflects).
    pub skip_passes: Vec<String>,
}

/// Minimal 2.0 `.shader.toml` asset header (single-file `.wesl` holds all shader/UI declarations).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShaderHeaderV2 {
    #[serde(default)]
    pub uid: Option<String>,
    pub name: String,
    pub source: String,
    #[serde(default)]
    pub stripper: StripperConfig,
}

impl ShaderHeaderV2 {
    pub fn parse(toml_str: &str, path: &str) -> Result<Self> {
        toml::from_str(toml_str)
            .map_err(|e| format!("{path}: invalid 2.0 .shader.toml header: {e}").into())
    }

    pub fn resolved_uid(&self, normalized_path: &str) -> Result<AssetUid> {
        if let Some(raw) = &self.uid {
            AssetUid::parse(raw)
                .map_err(|e| format!("{normalized_path}: invalid shader uid '{raw}': {e}").into())
        } else {
            Ok(default_shader_uid_for_path(normalized_path))
        }
    }
}

pub fn default_shader_uid_for_path(normalized_path: &str) -> AssetUid {
    let norm = normalized_path.replace('\\', "/");
    if !norm.contains('/') {
        let stem = norm.strip_suffix(".shader.toml").unwrap_or(&norm);
        return AssetUid::deterministic("falx.engine", &format!("/engine/shaders/{stem}"));
    }
    if let Some(rel) = norm.strip_prefix("engine/") {
        let stripped = rel
            .strip_prefix("surface/")
            .or_else(|| rel.strip_prefix("system/"))
            .or_else(|| rel.strip_prefix("internal/"))
            .or_else(|| rel.strip_prefix("include/"))
            .unwrap_or(rel);
        let stem = stripped.strip_suffix(".shader.toml").unwrap_or(stripped);
        return AssetUid::deterministic("falx.engine", &format!("/engine/shaders/{stem}"));
    }
    let stem = norm.strip_suffix(".shader.toml").unwrap_or(&norm);
    let pkg = if stem.starts_with('/') {
        stem.to_owned()
    } else {
        format!("/{stem}")
    };
    AssetUid::deterministic("falx.shader", &pkg)
}

impl StripperConfig {
    fn rule_matches(
        rule: &BTreeMap<String, VariantValue>,
        values: &BTreeMap<String, VariantValue>,
    ) -> bool {
        !rule.is_empty() && rule.iter().all(|(k, v)| values.get(k) == Some(v))
    }

    pub fn should_strip(
        &self,
        pass: &str,
        values: &BTreeMap<String, VariantValue>,
        platform: Option<&str>,
        quality: Option<&str>,
    ) -> bool {
        if self.skip_passes.iter().any(|p| p == pass) {
            return true;
        }
        if self.exclude.iter().any(|r| Self::rule_matches(r, values)) {
            return true;
        }
        if let Some(plat) = platform
            && let Some(rules) = self.platform_exclude.get(plat)
            && rules.iter().any(|r| Self::rule_matches(r, values))
        {
            return true;
        }
        if let Some(qual) = quality
            && let Some(rules) = self.quality_exclude.get(qual)
            && rules.iter().any(|r| Self::rule_matches(r, values))
        {
            return true;
        }
        false
    }
}
