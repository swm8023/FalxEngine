use falx_runtime::{
    fileloader::{
        ANDROID_PACKAGE_TARGET, PC_VULKAN_PACKAGE_TARGET,
        cooked::{CookedPixelFormat, CookedTextureDimension, SamplerConfig},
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "web" => Ok(Self::Web),
            "pc" | "dx12" | "vulkan" => Ok(Self::Pc),
            "android" => Ok(Self::Android),
            other => Err(Error(format!("unknown cook platform {other}"))),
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

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum TextureType {
    Color,
    Normal,
    Masks,
    Grayscale,
    Height,
    Lightmap,
    Ui,
    Custom,
    // Only used while reading pre-TextureType sidecars.
    #[default]
    #[serde(skip)]
    Legacy,
}

impl TextureType {
    pub fn infer(path: &str) -> Self {
        let lower = path.to_ascii_lowercase();
        let file = lower
            .trim_end_matches(".meta")
            .rsplit('/')
            .next()
            .unwrap_or("");
        let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
        let tokens: Vec<_> = stem.split(['_', '-', '.']).collect();
        let has = |keys: &[&str]| tokens.iter().any(|s| keys.contains(s));
        if has(&["normal", "normalmap", "nrm", "n", "nr", "nrh"]) || stem.ends_with("normal") {
            Self::Normal
        } else if has(&["lightmap", "gi"]) {
            Self::Lightmap
        } else if has(&["height", "displacement", "bump"]) {
            Self::Height
        } else if has(&[
            "orm",
            "mra",
            "mrao",
            "arm",
            "mr",
            "m",
            "mask",
            "masks",
            "metallicroughness",
        ]) {
            Self::Masks
        } else if has(&[
            "ao",
            "occlusion",
            "roughness",
            "rough",
            "metallic",
            "metal",
            "gray",
            "grayscale",
        ]) {
            Self::Grayscale
        } else if lower.split('/').any(|s| s == "ui") || has(&["ui"]) {
            Self::Ui
        } else {
            Self::Color
        }
    }
}

#[derive(Deserialize)]
struct TextureDefaults {
    color_space: ColorSpace,
    generate_mips: bool,
    #[serde(flatten)]
    formats: PlatformFormats,
}

#[derive(Deserialize)]
struct AutoSizePreset {
    max_size: u32,
    psnr_db: BTreeMap<TextureType, u8>,
}

#[derive(Deserialize)]
struct TexturePresets {
    auto_size: BTreeMap<CookPlatform, AutoSizePreset>,
    types: BTreeMap<TextureType, TextureDefaults>,
    packed_detail: PlatformFormats,
}

#[derive(Deserialize)]
struct PlatformFormats {
    pc: CookedPixelFormat,
    web: CookedPixelFormat,
    android: CookedPixelFormat,
}

// The inspector and cooker read the same presets. Formats are stored as
// linear variants and combined with the resolved color space below.
static PRESETS: std::sync::LazyLock<TexturePresets> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("texture-defaults.json")).expect("invalid texture defaults")
});

pub const TEXTURE_SETTINGS_PATH: &str = "settings/textures.json";

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlatformCompression {
    pub max_size: Option<u32>,
    pub psnr_db: BTreeMap<TextureType, u8>,
    pub formats: BTreeMap<TextureType, CookedPixelFormat>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(transparent)]
pub struct TextureSettings(pub BTreeMap<CookPlatform, PlatformCompression>);

impl TextureSettings {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let settings: Self = serde_json::from_slice(bytes)
            .map_err(|e| Error(format!("{TEXTURE_SETTINGS_PATH}: {e}")))?;
        for options in settings.0.values() {
            if let Some(size) = options.max_size {
                ensure(
                    size.is_power_of_two() && (64..=8192).contains(&size),
                    "Auto max_size must be a power of two from 64 to 8192",
                )?;
            }
            ensure(
                options.psnr_db.values().all(|v| (1..=100).contains(v)),
                "Texture PSNR must be between 1 and 100 dB",
            )?;
            ensure(
                !options
                    .formats
                    .values()
                    .any(|f| *f == CookedPixelFormat::Rgba16Float),
                "Unsupported texture format in project settings",
            )?;
        }
        Ok(settings)
    }

    pub fn load(store: &dyn crate::store::WorkspaceStore) -> Result<Self> {
        if store.exists(TEXTURE_SETTINGS_PATH) {
            Self::parse(&store.read_file(TEXTURE_SETTINGS_PATH)?)
        } else {
            Ok(Self::default())
        }
    }
}

/// Effective cook rule for a texture on a target platform, distinguishing inherited
/// platform defaults from explicit `[texture.platforms.<platform>]` overrides in `.meta`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveTextureRule {
    pub format: CookedPixelFormat,
    /// The platform ceiling in Auto mode, or the explicit user limit (0 = unlimited).
    pub max_size: u32,
    pub min_psnr_db: Option<u8>,
    pub is_override: bool,
}

impl EffectiveTextureRule {
    fn append_cache_key(self, output: &mut Vec<u8>) {
        output.extend_from_slice(&self.max_size.to_le_bytes());
        output.push(self.format as u8);
        if let Some(db) = self.min_psnr_db {
            output.extend_from_slice(b"auto-size-v2");
            output.push(db);
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TexturePlatformRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<CookedPixelFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u32>,
    /// Select Auto on one platform even when the common limit is fixed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_size: bool,
}

fn default_true() -> bool {
    true
}
fn default_sampler(sampler: &SamplerConfig) -> bool {
    *sampler == SamplerConfig::default()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TextureMeta {
    #[serde(default)]
    pub texture_type: TextureType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_space: Option<ColorSpace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generate_mips: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub detail_from_height: bool,
    /// Optional vertical strip layer count (`>= 2`) to cook this source image as a `Texture2DArray`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub array_layers: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u32>,
    #[serde(default, skip_serializing_if = "default_sampler")]
    pub sampler: SamplerConfig,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub platforms: BTreeMap<String, TexturePlatformRule>,
}

impl TextureMeta {
    pub fn is_normal_name(file_name: &str) -> bool {
        let lower = file_name.to_ascii_lowercase();
        lower.contains("normal") || lower.contains("_nrm") || lower.contains("_n.")
    }

    /// Generates default `.meta` texture settings without writing platform overrides.
    pub fn default_for_name(file_name: &str) -> Self {
        Self::for_type(TextureType::infer(file_name))
    }

    pub fn for_type(texture_type: TextureType) -> Self {
        Self {
            texture_type,
            color_space: None,
            generate_mips: None,
            detail_from_height: false,
            array_layers: None,
            max_size: None,
            sampler: SamplerConfig::default(),
            platforms: BTreeMap::new(),
        }
    }

    fn defaults(&self) -> &TextureDefaults {
        PRESETS
            .types
            .get(&self.texture_type)
            .unwrap_or(&PRESETS.types[&TextureType::Color])
    }

    pub fn effective_color_space(&self) -> ColorSpace {
        self.color_space.unwrap_or_else(|| {
            if self.detail_from_height {
                ColorSpace::Linear
            } else {
                self.defaults().color_space
            }
        })
    }

    pub fn effective_mips(&self) -> bool {
        self.generate_mips.unwrap_or(self.defaults().generate_mips)
    }

    pub fn effective_dimension(&self) -> CookedTextureDimension {
        if self.array_layers.is_some_and(|layers| layers >= 2) {
            CookedTextureDimension::D2Array
        } else {
            CookedTextureDimension::D2
        }
    }

    pub fn default_format(&self, platform: CookPlatform) -> CookedPixelFormat {
        self.platform_format(platform, None)
    }

    fn platform_format(
        &self,
        platform: CookPlatform,
        project: Option<&PlatformCompression>,
    ) -> CookedPixelFormat {
        use CookedPixelFormat::*;
        let cs = self.effective_color_space();
        // Detail packing stores independent slopes and luminance in RGB.
        let d = if self.detail_from_height {
            &PRESETS.packed_detail
        } else {
            &self.defaults().formats
        };
        let format = match platform {
            CookPlatform::Pc => d.pc,
            CookPlatform::Android => d.android,
            CookPlatform::Web => d.web,
        };
        let format = if self.detail_from_height {
            format
        } else {
            project
                .and_then(|p| p.formats.get(&self.texture_type))
                .copied()
                .unwrap_or(format)
        };
        let resolved = if cs == ColorSpace::Srgb && matches!(format, Bc4RUnorm | Bc5RgUnorm) {
            Rgba8UnormSrgb
        } else {
            format
        };
        align_format_color_space(resolved, cs)
    }

    pub fn effective_rule_detail(&self, platform: CookPlatform) -> EffectiveTextureRule {
        self.rule_with_settings(platform, &TextureSettings::default())
    }

    pub fn rule_with_settings(
        &self,
        platform: CookPlatform,
        settings: &TextureSettings,
    ) -> EffectiveTextureRule {
        let project = settings.0.get(&platform);
        let rule = self.platforms.get(platform.as_str());
        let cs = self.effective_color_space();
        let is_override =
            rule.is_some_and(|r| r.format.is_some() || r.max_size.is_some() || r.auto_size);
        let format = rule
            .and_then(|r| r.format)
            .map(|f| align_format_color_space(f, cs))
            .unwrap_or_else(|| self.platform_format(platform, project));
        let fixed = match rule {
            Some(r) if r.auto_size => None,
            _ => rule.and_then(|r| r.max_size).or(self.max_size),
        };
        let preset = &PRESETS.auto_size[&platform];
        let kind = if self.detail_from_height {
            TextureType::Height
        } else {
            self.texture_type
        };
        EffectiveTextureRule {
            format,
            max_size: fixed
                .or_else(|| project.and_then(|p| p.max_size))
                .unwrap_or(preset.max_size),
            min_psnr_db: fixed.is_none().then(|| {
                project
                    .and_then(|p| p.psnr_db.get(&kind))
                    .or_else(|| preset.psnr_db.get(&kind))
                    .copied()
                    .unwrap_or(preset.psnr_db[&TextureType::Color])
            }),
            is_override,
        }
    }

    pub fn effective_rule(&self, platform: CookPlatform) -> (CookedPixelFormat, u32) {
        let eff = self.effective_rule_detail(platform);
        (eff.format, eff.max_size)
    }

    pub fn validate(&self) -> Result<()> {
        use CookedPixelFormat::*;
        ensure(
            self.texture_type != TextureType::Legacy,
            "missing texture_type",
        )?;
        let cs = self.effective_color_space();
        if self.texture_type == TextureType::Custom {
            ensure(
                self.color_space.is_some()
                    && self.generate_mips.is_some()
                    && ["pc", "web", "android"]
                        .iter()
                        .all(|p| self.platforms.get(*p).and_then(|r| r.format).is_some()),
                "custom requires color_space, generate_mips and formats for PC, Web and Android",
            )?;
        }
        ensure(
            !self.detail_from_height || cs == ColorSpace::Linear,
            "height detail requires linear color",
        )?;
        if let Some(layers) = self.array_layers {
            ensure(
                (2..=2048).contains(&layers),
                "array_layers must be in 2..=2048",
            )?;
            ensure(
                !self.detail_from_height,
                "array_layers cannot be combined with detail_from_height",
            )?;
        }
        for rule in self.platforms.values() {
            ensure(
                !rule.auto_size || rule.max_size.is_none(),
                "choose either auto_size or max_size",
            )?;
            ensure(
                rule.format != Some(Rgba16Float),
                "RGBA16F requires an HDR source",
            )?;
            if matches!(rule.format, Some(Bc4RUnorm | Bc5RgUnorm)) {
                ensure(
                    cs == ColorSpace::Linear && !self.detail_from_height,
                    "BC4 and BC5 require linear data without packed height detail",
                )?;
            }
        }
        Ok(())
    }
}

fn align_format_color_space(fmt: CookedPixelFormat, cs: ColorSpace) -> CookedPixelFormat {
    match (fmt, cs) {
        (CookedPixelFormat::Rgba8Unorm, ColorSpace::Srgb) => CookedPixelFormat::Rgba8UnormSrgb,
        (CookedPixelFormat::Rgba8UnormSrgb, ColorSpace::Linear) => CookedPixelFormat::Rgba8Unorm,
        (CookedPixelFormat::Bc1RgbaUnorm, ColorSpace::Srgb) => CookedPixelFormat::Bc1RgbaUnormSrgb,
        (CookedPixelFormat::Bc1RgbaUnormSrgb, ColorSpace::Linear) => {
            CookedPixelFormat::Bc1RgbaUnorm
        }
        (CookedPixelFormat::Bc3RgbaUnorm, ColorSpace::Srgb) => CookedPixelFormat::Bc3RgbaUnormSrgb,
        (CookedPixelFormat::Bc3RgbaUnormSrgb, ColorSpace::Linear) => {
            CookedPixelFormat::Bc3RgbaUnorm
        }
        (CookedPixelFormat::Bc7RgbaUnorm, ColorSpace::Srgb) => CookedPixelFormat::Bc7RgbaUnormSrgb,
        (CookedPixelFormat::Bc7RgbaUnormSrgb, ColorSpace::Linear) => {
            CookedPixelFormat::Bc7RgbaUnorm
        }
        (CookedPixelFormat::Astc4x4Unorm, ColorSpace::Srgb) => CookedPixelFormat::Astc4x4UnormSrgb,
        (CookedPixelFormat::Astc4x4UnormSrgb, ColorSpace::Linear) => {
            CookedPixelFormat::Astc4x4Unorm
        }
        (CookedPixelFormat::Astc6x6Unorm, ColorSpace::Srgb) => CookedPixelFormat::Astc6x6UnormSrgb,
        (CookedPixelFormat::Astc6x6UnormSrgb, ColorSpace::Linear) => {
            CookedPixelFormat::Astc6x6Unorm
        }
        (other, _) => other,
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

/// Editor-only source facts. No vertex weights or keyframes are duplicated here.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelInfo {
    #[serde(default)]
    pub variants: Vec<String>,
    #[serde(default)]
    pub material_version: u32,
    pub skins: Vec<SkinInfo>,
    pub texture_types: Vec<TextureType>,
    pub animations: Vec<AnimationInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SkinInfo {
    pub name: String,
    pub joints: Vec<String>,
    pub meshes: Vec<String>,
    pub inverse_bind_matrices: bool,
    pub weighted_primitives: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AnimationInfo {
    pub name: String,
    /// A generated display name such as anim_0 cannot identify the clip after a reorder.
    #[serde(default)]
    pub unnamed: bool,
    /// Hash of the track paths and raw key data, independent of storage and source indices.
    #[serde(default)]
    pub track_hash: Option<String>,
    pub duration: f32,
    pub tracks: usize,
    pub keyframes: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_variant: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info_source_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<ModelInfo>,
    #[serde(default = "default_scale")]
    pub scale: f32,
    #[serde(default = "default_true")]
    pub generate_tangents: bool,
    #[serde(default)]
    pub sub_assets: Vec<SubAssetMeta>,
    #[serde(default)]
    pub material_overrides: BTreeMap<String, AssetUid>,
    #[serde(
        default,
        skip_serializing_if = "crate::anim_compress::AnimationCompressionConfig::is_default"
    )]
    pub animation_compression: crate::anim_compress::AnimationCompressionConfig,
}

fn default_scale() -> f32 {
    1.0
}

impl ModelMeta {
    pub(crate) fn references(&self, uid: AssetUid) -> bool {
        self.material_overrides.values().any(|&u| u == uid)
            || self.sub_assets.iter().any(|s| s.extracted_to == Some(uid))
    }
}

impl Default for ModelMeta {
    fn default() -> Self {
        Self {
            active_variant: None,
            info_source_hash: None,
            info: None,
            scale: 1.0,
            generate_tangents: true,
            sub_assets: Vec::new(),
            material_overrides: BTreeMap::new(),
            animation_compression: crate::anim_compress::AnimationCompressionConfig::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetaKind {
    Texture,
    Hdri,
    Model,
    Behavior,
    Font,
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

impl AssetMeta {
    pub fn texture_settings(&self, index: Option<u32>) -> Option<TextureMeta> {
        if let Some(texture) = &self.texture {
            return Some(texture.clone());
        }
        let info = self.model.as_ref()?.info.as_ref()?;
        Some(TextureMeta::for_type(
            *info.texture_types.get(index? as usize)?,
        ))
    }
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

    pub fn new_behavior(uid: AssetUid) -> Self {
        Self {
            uid,
            importer_version: falx_runtime::fileloader::ui_asset::BEHAVIOR_ASSET_FORMAT_VERSION,
            kind: MetaKind::Behavior,
            texture: None,
            hdri: None,
            model: None,
        }
    }

    pub fn new_font(uid: AssetUid) -> Self {
        Self {
            uid,
            importer_version: IMPORTER_VERSION,
            kind: MetaKind::Font,
            texture: None,
            hdri: None,
            model: None,
        }
    }

    pub fn parse(path: &str, bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|e| Error(format!("{path}: {e}")))?;
        let mut meta: Self = toml::from_str(text).map_err(|e| Error(format!("{path}: {e}")))?;
        ensure(!meta.uid.is_nil(), &format!("{path}: uid cannot be nil"))?;
        if let Some(texture) = &mut meta.texture {
            if texture.texture_type == TextureType::Legacy {
                texture.texture_type = if texture.detail_from_height {
                    TextureType::Height
                } else {
                    TextureType::infer(path)
                };
            }
            texture
                .validate()
                .map_err(|e| Error(format!("{path}: {e}")))?;
        }
        Ok(meta)
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        crate::compact_toml::to_compact_toml_bytes(self, &["uid", "importer_version", "kind"])
            .map_err(|e| Error(format!("serialize meta: {e}")))
    }

    /// Computes a hash sensitive ONLY to this asset's common settings and the active platform's
    /// effective rule (whether inherited from platform defaults or explicitly overridden).
    pub fn platform_rule_hash(&self, platform: CookPlatform) -> String {
        self.rule_hash_with_settings(platform, &TextureSettings::default())
    }

    pub fn rule_hash_with_settings(
        &self,
        platform: CookPlatform,
        settings: &TextureSettings,
    ) -> String {
        let mut buf = Vec::new();
        buf.extend_from_slice(&self.importer_version.to_le_bytes());
        buf.extend_from_slice(platform.as_str().as_bytes());
        match self.kind {
            MetaKind::Texture => {
                if let Some(t) = &self.texture {
                    let rule = t.rule_with_settings(platform, settings);
                    buf.push(t.texture_type as u8);
                    buf.push(t.effective_color_space() as u8);
                    buf.push(u8::from(t.effective_mips()));
                    rule.append_cache_key(&mut buf);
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
                    // Imported material layers and vertex colors changed the model cook format.
                    buf.extend_from_slice(b"gltf-pbr-v1");
                    buf.extend_from_slice(
                        &m.active_variant
                            .map_or(u64::MAX, |i| i as u64)
                            .to_le_bytes(),
                    );
                    buf.extend_from_slice(&m.scale.to_bits().to_le_bytes());
                    buf.push(u8::from(m.generate_tangents));
                    if !m.animation_compression.is_default() {
                        buf.extend_from_slice(b"anm-tier1");
                        buf.push(m.animation_compression.tier as u8);
                        for (clip_name, &tier) in &m.animation_compression.clip_overrides {
                            buf.extend_from_slice(clip_name.as_bytes());
                            buf.push(0);
                            buf.push(tier as u8);
                        }
                    }
                    for (slot, uid) in &m.material_overrides {
                        buf.extend_from_slice(slot.as_bytes());
                        buf.extend_from_slice(uid.as_bytes());
                    }
                    for sub in &m.sub_assets {
                        buf.extend_from_slice(sub.sub_name.as_bytes());
                        buf.extend_from_slice(sub.uid.as_bytes());
                        // Embedded images are cooked from the same texture presets as standalone files.
                        if sub.kind == ResourceKind::Texture {
                            let texture = self
                                .texture_settings(Some(sub.source_index))
                                .unwrap_or_else(|| TextureMeta::for_type(TextureType::Color));
                            texture
                                .rule_with_settings(platform, settings)
                                .append_cache_key(&mut buf);
                            buf.push(u8::from(texture.effective_mips()));
                        }
                        if let Some(ext) = sub.extracted_to {
                            buf.extend_from_slice(ext.as_bytes());
                        }
                    }
                }
            }
            MetaKind::Behavior => {
                buf.extend_from_slice(b"behavior-v2");
            }
            MetaKind::Font => {
                buf.extend_from_slice(b"font-v1");
            }
        }
        hex_encode(&sha256(&buf)[..8])
    }

    pub fn platform_rule_hash_for(&self, platform: CookPlatform, _source_path: &str) -> String {
        self.platform_rule_hash(platform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_policy_only_invalidates_assets_using_the_changed_rule() {
        let project =
            TextureSettings::parse(br#"{"web":{"max_size":512,"psnr_db":{"normal":48}}}"#).unwrap();
        let mut meta = AssetMeta::new_texture(
            AssetUid::deterministic("test", "texture"),
            "wall_normal.png",
        );
        let web = CookPlatform::Web;
        let rule = meta
            .texture
            .as_ref()
            .unwrap()
            .rule_with_settings(web, &project);
        assert_eq!((rule.max_size, rule.min_psnr_db), (512, Some(48)));
        assert_ne!(
            meta.platform_rule_hash(web),
            meta.rule_hash_with_settings(web, &project)
        );
        let pc = CookPlatform::Pc;
        assert_eq!(
            meta.platform_rule_hash(pc),
            meta.rule_hash_with_settings(pc, &project)
        );
        meta.texture.as_mut().unwrap().max_size = Some(1024);
        assert_eq!(
            meta.platform_rule_hash(web),
            meta.rule_hash_with_settings(web, &project)
        );
        assert!(TextureSettings::parse(br#"{"web":{"max_size":0}}"#).is_err());
        assert!(TextureSettings::parse(br#"{"web":{"psnr_db":{"ui":101}}}"#).is_err());
    }

    #[test]
    fn embedded_image_preset_is_part_of_the_model_cache_key() {
        let image = SubAssetMeta {
            sub_name: "image".into(),
            kind: ResourceKind::Texture,
            uid: AssetUid::deterministic("test", "image"),
            source_index: 0,
            extracted_to: None,
        };
        let mut meta = AssetMeta::new_model(AssetUid::deterministic("test", "model"), vec![image]);
        let legacy = meta.platform_rule_hash(CookPlatform::Web);
        meta.model.as_mut().unwrap().info = Some(ModelInfo {
            variants: vec![],
            material_version: 0,
            skins: vec![],
            texture_types: vec![TextureType::Normal],
            animations: vec![],
        });
        assert_ne!(legacy, meta.platform_rule_hash(CookPlatform::Web));
    }

    #[test]
    fn active_variant_invalidates_cooked_model() {
        let mut meta = AssetMeta::new_model(AssetUid::deterministic("test", "layers"), vec![]);
        let original = meta.platform_rule_hash(CookPlatform::Web);
        meta.model.as_mut().unwrap().active_variant = Some(0);
        let first = meta.platform_rule_hash(CookPlatform::Web);
        assert_ne!(original, first);
        meta.model.as_mut().unwrap().active_variant = Some(1);
        assert_ne!(first, meta.platform_rule_hash(CookPlatform::Web));
    }

    #[test]
    fn default_texture_meta_leaves_platforms_empty_and_resolves_defaults_without_writing() {
        let uid = AssetUid::deterministic("test", "/assets/textures/brick_albedo");
        let meta = AssetMeta::new_texture(uid, "assets/textures/brick_albedo.png");
        let tex = meta.texture.as_ref().unwrap();
        assert!(
            tex.platforms.is_empty(),
            "default meta must not prefill platforms"
        );
        let toml_text = String::from_utf8(meta.to_toml_bytes().unwrap()).unwrap();
        assert!(
            !toml_text.contains("[texture.platforms"),
            "serialized default meta must omit platform overrides: {toml_text}"
        );

        let web_rule = tex.effective_rule_detail(CookPlatform::Web);
        assert_eq!(web_rule.format, CookedPixelFormat::Bc3RgbaUnormSrgb);
        assert!(!web_rule.is_override);
        assert!(
            tex.platforms.is_empty(),
            "resolving default must not mutate meta"
        );

        let normal_meta = AssetMeta::new_texture(uid, "assets/textures/wall_normal.png");
        let n_web = normal_meta
            .texture
            .as_ref()
            .unwrap()
            .effective_rule_detail(CookPlatform::Web);
        assert_eq!(n_web.format, CookedPixelFormat::Bc5RgUnorm);
        assert!(!n_web.is_override);

        let mut explicit = tex.clone();
        explicit.platforms.insert(
            "web".into(),
            TexturePlatformRule {
                format: Some(CookedPixelFormat::Rgba8UnormSrgb),
                max_size: Some(512),
                ..Default::default()
            },
        );
        let eff = explicit.effective_rule_detail(CookPlatform::Web);
        assert_eq!(eff.format, CookedPixelFormat::Rgba8UnormSrgb);
        assert_eq!(eff.max_size, 512);
        assert!(eff.is_override);
    }
}
