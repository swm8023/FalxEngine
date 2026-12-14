use falx_runtime::{
    fileloader::{
        ANDROID_PACKAGE_TARGET, PC_VULKAN_PACKAGE_TARGET,
        cooked::{CookedPixelFormat, SamplerConfig},
        uid::{AssetUid, ResourceKind},
    },
    foundation::{
        Error, Result,
        binary::{hex_encode, sha256},
        ensure,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const IMPORTER_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CookPlatform {
    Pc,
    Android,
    Web,
}

impl CookPlatform {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pc => "pc",
            Self::Android => "android",
            Self::Web => "web",
        }
    }

    pub fn from_pak_target(target: u32) -> Result<Self> {
        match target {
            1 => Ok(Self::Web),
            2 | PC_VULKAN_PACKAGE_TARGET => Ok(Self::Pc),
            ANDROID_PACKAGE_TARGET => Ok(Self::Android),
            0 => Ok(Self::Web),
            _ => Err(Error(format!("unknown pak target {target}"))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpace {
    Srgb,
    Linear,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TexturePlatformRule {
    pub format: CookedPixelFormat,
    #[serde(default)]
    pub max_size: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TextureMeta {
    pub color_space: ColorSpace,
    #[serde(default = "default_true")]
    pub generate_mips: bool,
    /// Convert the source luminance to a tileable packed detail layer before mip generation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub detail_from_height: bool,
    #[serde(default = "default_max_size")]
    pub max_size: u32,
    #[serde(default)]
    pub sampler: SamplerConfig,
    #[serde(default)]
    pub platforms: BTreeMap<String, TexturePlatformRule>,
}

fn default_true() -> bool {
    true
}
fn default_max_size() -> u32 {
    2048
}

impl TextureMeta {
    fn is_normal_name(lower: &str) -> bool {
        lower.contains("normal") || lower.contains("_nrm") || lower.contains("_n.")
    }

    pub fn default_for_name(file_name: &str) -> Self {
        let lower = file_name.to_ascii_lowercase();
        let is_normal = Self::is_normal_name(&lower);
        let is_linear = is_normal
            || lower.contains("rough")
            || lower.contains("metal")
            || lower.contains("_mr")
            || lower.contains("_orm")
            || lower.contains("ao")
            || lower.contains("occl");
        let color_space = if is_linear {
            ColorSpace::Linear
        } else {
            ColorSpace::Srgb
        };
        Self {
            color_space,
            generate_mips: true,
            detail_from_height: false,
            max_size: default_max_size(),
            sampler: SamplerConfig::default(),
            platforms: Self::default_platforms(color_space, is_normal),
        }
    }

    fn default_platforms(
        color_space: ColorSpace,
        is_normal: bool,
    ) -> BTreeMap<String, TexturePlatformRule> {
        let mut platforms = BTreeMap::new();
        if is_normal {
            platforms.insert(
                "pc".into(),
                TexturePlatformRule {
                    format: CookedPixelFormat::Bc5RgUnorm,
                    max_size: None,
                },
            );
            platforms.insert(
                "android".into(),
                TexturePlatformRule {
                    format: CookedPixelFormat::Astc4x4Unorm,
                    max_size: None,
                },
            );
            platforms.insert(
                "web".into(),
                TexturePlatformRule {
                    format: CookedPixelFormat::Bc5RgUnorm,
                    max_size: None,
                },
            );
        } else if color_space == ColorSpace::Srgb {
            platforms.insert(
                "pc".into(),
                TexturePlatformRule {
                    format: CookedPixelFormat::Bc7RgbaUnormSrgb,
                    max_size: None,
                },
            );
            platforms.insert(
                "android".into(),
                TexturePlatformRule {
                    format: CookedPixelFormat::Astc4x4UnormSrgb,
                    max_size: None,
                },
            );
            platforms.insert(
                "web".into(),
                TexturePlatformRule {
                    format: CookedPixelFormat::Bc3RgbaUnormSrgb,
                    max_size: None,
                },
            );
        } else {
            platforms.insert(
                "pc".into(),
                TexturePlatformRule {
                    format: CookedPixelFormat::Bc7RgbaUnorm,
                    max_size: None,
                },
            );
            platforms.insert(
                "android".into(),
                TexturePlatformRule {
                    format: CookedPixelFormat::Astc4x4Unorm,
                    max_size: None,
                },
            );
            platforms.insert(
                "web".into(),
                TexturePlatformRule {
                    format: CookedPixelFormat::Bc3RgbaUnorm,
                    max_size: None,
                },
            );
        }
        platforms
    }

    pub fn effective_rule(&self, platform: CookPlatform) -> (CookedPixelFormat, u32) {
        if let Some(rule) = self.platforms.get(platform.as_str()) {
            (rule.format, rule.max_size.unwrap_or(self.max_size))
        } else {
            let fallback = match self.color_space {
                ColorSpace::Srgb => CookedPixelFormat::Rgba8UnormSrgb,
                ColorSpace::Linear => CookedPixelFormat::Rgba8Unorm,
            };
            (fallback, self.max_size)
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HdriMeta {
    #[serde(default = "default_skybox_size")]
    pub skybox_size: u32,
    #[serde(default = "default_irradiance_size")]
    pub irradiance_size: u32,
    #[serde(default = "default_prefilter_size")]
    pub prefilter_size: u32,
    #[serde(default = "default_brdf_size")]
    pub brdf_lut_size: u32,
}

fn default_skybox_size() -> u32 {
    128
}
fn default_irradiance_size() -> u32 {
    16
}
fn default_prefilter_size() -> u32 {
    64
}
fn default_brdf_size() -> u32 {
    64
}

impl Default for HdriMeta {
    fn default() -> Self {
        Self {
            skybox_size: default_skybox_size(),
            irradiance_size: default_irradiance_size(),
            prefilter_size: default_prefilter_size(),
            brdf_lut_size: default_brdf_size(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubAssetMeta {
    pub sub_name: String,
    pub kind: ResourceKind,
    pub uid: AssetUid,
    pub source_index: u32,
    #[serde(default)]
    pub extracted_to: Option<AssetUid>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelMeta {
    #[serde(default = "default_scale")]
    pub scale: f32,
    #[serde(default = "default_true")]
    pub generate_tangents: bool,
    #[serde(default)]
    pub sub_assets: Vec<SubAssetMeta>,
    #[serde(default)]
    pub material_overrides: BTreeMap<String, AssetUid>,
}

fn default_scale() -> f32 {
    1.0
}

impl Default for ModelMeta {
    fn default() -> Self {
        Self {
            scale: 1.0,
            generate_tangents: true,
            sub_assets: Vec::new(),
            material_overrides: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetaKind {
    Texture,
    Hdri,
    Model,
}

/// Sidecar `.meta` file created strictly for external raw source assets (`.png`/`.jpg`/`.hdr`/`.glb`/`.gltf`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AssetMeta {
    pub uid: AssetUid,
    #[serde(default = "default_importer_version")]
    pub importer_version: u32,
    pub kind: MetaKind,
    #[serde(default)]
    pub texture: Option<TextureMeta>,
    #[serde(default)]
    pub hdri: Option<HdriMeta>,
    #[serde(default)]
    pub model: Option<ModelMeta>,
}

fn default_importer_version() -> u32 {
    IMPORTER_VERSION
}

impl AssetMeta {
    pub fn new_texture(uid: AssetUid, file_name: &str) -> Self {
        Self {
            uid,
            importer_version: IMPORTER_VERSION,
            kind: MetaKind::Texture,
            texture: Some(TextureMeta::default_for_name(file_name)),
            hdri: None,
            model: None,
        }
    }

    pub fn new_hdri(uid: AssetUid) -> Self {
        Self {
            uid,
            importer_version: IMPORTER_VERSION,
            kind: MetaKind::Hdri,
            texture: None,
            hdri: Some(HdriMeta::default()),
            model: None,
        }
    }

    pub fn new_model(uid: AssetUid, sub_assets: Vec<SubAssetMeta>) -> Self {
        Self {
            uid,
            importer_version: IMPORTER_VERSION,
            kind: MetaKind::Model,
            texture: None,
            hdri: None,
            model: Some(ModelMeta {
                sub_assets,
                ..Default::default()
            }),
        }
    }

    pub fn parse(path: &str, bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|e| Error(format!("{path}: {e}")))?;
        let mut meta: Self = toml::from_str(text).map_err(|e| Error(format!("{path}: {e}")))?;
        ensure(!meta.uid.is_nil(), &format!("{path}: uid cannot be nil"))?;
        // A source importer may know the color space and UID but leave all
        // platform choices to Falx. Preserve explicit and partial platform maps.
        if let Some(texture) = &mut meta.texture
            && texture.platforms.is_empty()
        {
            let normal = texture.color_space == ColorSpace::Linear
                && !texture.detail_from_height
                && TextureMeta::is_normal_name(&path.to_ascii_lowercase());
            texture.platforms = TextureMeta::default_platforms(texture.color_space, normal);
        }
        Ok(meta)
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        toml::to_string_pretty(self)
            .map(String::into_bytes)
            .map_err(|e| Error(format!("serialize meta: {e}")))
    }

    /// Computes a hash sensitive ONLY to this asset's common settings and the active platform's rule.
    /// Editing Android compression settings will not invalidate PC or Web cache entries.
    pub fn platform_rule_hash(&self, platform: CookPlatform) -> String {
        let mut buf = Vec::new();
        buf.extend_from_slice(&self.importer_version.to_le_bytes());
        buf.extend_from_slice(platform.as_str().as_bytes());
        match self.kind {
            MetaKind::Texture => {
                if let Some(t) = &self.texture {
                    let (fmt, max_size) = t.effective_rule(platform);
                    buf.push(t.color_space as u8);
                    buf.push(u8::from(t.generate_mips));
                    buf.extend_from_slice(&max_size.to_le_bytes());
                    buf.push(fmt as u8);
                    buf.push(t.sampler.wrap_u as u8);
                    buf.push(t.sampler.wrap_v as u8);
                    buf.push(t.sampler.min_filter as u8);
                    buf.push(t.sampler.mag_filter as u8);
                    buf.push(t.sampler.mip_filter as u8);
                    if t.detail_from_height {
                        buf.extend_from_slice(b"detail1");
                    }
                }
            }
            MetaKind::Hdri => {
                if let Some(h) = &self.hdri {
                    buf.extend_from_slice(&h.skybox_size.to_le_bytes());
                    buf.extend_from_slice(&h.irradiance_size.to_le_bytes());
                    buf.extend_from_slice(&h.prefilter_size.to_le_bytes());
                    buf.extend_from_slice(&h.brdf_lut_size.to_le_bytes());
                }
            }
            MetaKind::Model => {
                if let Some(m) = &self.model {
                    buf.extend_from_slice(&m.scale.to_bits().to_le_bytes());
                    buf.push(u8::from(m.generate_tangents));
                    for (slot, uid) in &m.material_overrides {
                        buf.extend_from_slice(slot.as_bytes());
                        buf.extend_from_slice(uid.as_bytes());
                    }
                    for sub in &m.sub_assets {
                        buf.extend_from_slice(sub.sub_name.as_bytes());
                        buf.extend_from_slice(sub.uid.as_bytes());
                        if let Some(ext) = sub.extracted_to {
                            buf.extend_from_slice(ext.as_bytes());
                        }
                    }
                }
            }
        }
        hex_encode(&sha256(&buf)[..8])
    }
}
