//! Offline 1.0 `.material.toml` parsing & glTF intermediate structs strictly for
//! `falx migrate-materials` and automatic v1->v2 conversion during workspace cook.
//! Zero 1.0 material types exist in `falx-runtime`.

use falx_runtime::{
    fileloader::{
        cooked::{AlphaMode, Transmission},
        uid::{AssetUid, builtin_uids},
    },
    foundation::{Error, Result, ensure},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const LEGACY_IDENTITY_UV: [f32; 4] = [1.0, 1.0, 0.0, 0.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegacyMapSlot {
    Base,
    Normal,
    MetalRough,
    Occlusion,
    Emissive,
    Coat,
    CoatRoughness,
    CoatNormal,
    Specular,
    SpecularColor,
    SheenColor,
    SheenRoughness,
    Transmission,
    Thickness,
    Iridescence,
    IridescenceThickness,
    Anisotropy,
    Retroreflection,
}

impl LegacyMapSlot {
    pub const ALL: [Self; 18] = [
        Self::Base,
        Self::Normal,
        Self::MetalRough,
        Self::Occlusion,
        Self::Emissive,
        Self::Coat,
        Self::CoatRoughness,
        Self::CoatNormal,
        Self::Specular,
        Self::SpecularColor,
        Self::SheenColor,
        Self::SheenRoughness,
        Self::Transmission,
        Self::Thickness,
        Self::Iridescence,
        Self::IridescenceThickness,
        Self::Anisotropy,
        Self::Retroreflection,
    ];
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LegacyMapInfo {
    #[serde(default)]
    pub uv: u32,
    #[serde(default)]
    pub offset: [f32; 2],
    #[serde(default = "default_pair_one")]
    pub scale: [f32; 2],
    #[serde(default)]
    pub rotation: f32,
    #[serde(default = "default_wrap")]
    pub wrap: [u32; 2],
    #[serde(default = "default_mag")]
    pub mag_filter: u32,
    #[serde(default = "default_min")]
    pub min_filter: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<AssetUid>,
}

fn default_pair_one() -> [f32; 2] {
    [1.0, 1.0]
}
fn default_wrap() -> [u32; 2] {
    [10497, 10497]
}
fn default_mag() -> u32 {
    9729
}
fn default_min() -> u32 {
    9987
}

impl Default for LegacyMapInfo {
    fn default() -> Self {
        Self {
            uv: 0,
            offset: [0.0, 0.0],
            scale: default_pair_one(),
            rotation: 0.0,
            wrap: default_wrap(),
            mag_filter: default_mag(),
            min_filter: default_min(),
            texture: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LegacyPbrFeatures {
    #[serde(default)]
    pub unlit: bool,
    #[serde(default = "default_one")]
    pub emissive_strength: f32,
    #[serde(default = "default_one")]
    pub coat_normal_scale: f32,
    #[serde(default = "default_one")]
    pub specular: f32,
    #[serde(default = "default_rgb_one")]
    pub specular_color: [f32; 3],
    #[serde(default = "default_ior")]
    pub ior: f32,
    #[serde(default)]
    pub transmission: f32,
    #[serde(default)]
    pub thickness: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attenuation_distance: Option<f32>,
    #[serde(default = "default_rgb_one")]
    pub attenuation_color: [f32; 3],
    #[serde(default)]
    pub dispersion: f32,
    #[serde(default)]
    pub sheen_color: [f32; 3],
    #[serde(default)]
    pub sheen_roughness: f32,
    #[serde(default)]
    pub iridescence: f32,
    #[serde(default = "default_iridescence_ior")]
    pub iridescence_ior: f32,
    #[serde(default = "default_thickness_min")]
    pub thickness_min_nm: f32,
    #[serde(default = "default_thickness_max")]
    pub thickness_max_nm: f32,
    #[serde(default)]
    pub anisotropy: f32,
    #[serde(default)]
    pub anisotropy_rotation: f32,
    #[serde(default)]
    pub retroreflection: f32,
    #[serde(default)]
    pub maps: BTreeMap<LegacyMapSlot, LegacyMapInfo>,
}

fn default_one() -> f32 {
    1.0
}
fn default_rgb_one() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}
fn default_ior() -> f32 {
    1.5
}
fn default_iridescence_ior() -> f32 {
    1.3
}
fn default_thickness_min() -> f32 {
    100.0
}
fn default_thickness_max() -> f32 {
    400.0
}

impl Default for LegacyPbrFeatures {
    fn default() -> Self {
        Self {
            unlit: false,
            emissive_strength: 1.0,
            coat_normal_scale: 1.0,
            specular: 1.0,
            specular_color: [1.0; 3],
            ior: 1.5,
            transmission: 0.0,
            thickness: 0.0,
            attenuation_distance: None,
            attenuation_color: [1.0; 3],
            dispersion: 0.0,
            sheen_color: [0.0; 3],
            sheen_roughness: 0.0,
            iridescence: 0.0,
            iridescence_ior: 1.3,
            thickness_min_nm: 100.0,
            thickness_max_nm: 400.0,
            anisotropy: 0.0,
            anisotropy_rotation: 0.0,
            retroreflection: 0.0,
            maps: BTreeMap::new(),
        }
    }
}

impl LegacyPbrFeatures {
    pub fn validate(&self) -> Result<()> {
        ensure(self.emissive_strength.is_finite() && self.emissive_strength >= 0.0, "invalid emissive_strength")?;
        ensure(self.ior.is_finite() && self.ior >= 1.0, "invalid ior")?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LegacyEmissiveAnimation {
    pub columns: u32,
    pub rows: u32,
    pub fps: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LegacyDetailLayer {
    pub texture: AssetUid,
    pub tiling: f32,
    pub albedo: f32,
    pub normal: f32,
    pub roughness: f32,
}

/// Offline intermediate representing a 1.0 material (from `.material.toml` v1 or glTF import)
/// before conversion into Shader & Material 2.0 (`MaterialAssetV2` / `ResolvedMaterialV2`).
#[derive(Clone, Debug, PartialEq)]
pub struct LegacyMaterialV1Data {
    pub pbr: Option<Box<LegacyPbrFeatures>>,
    pub shader: AssetUid,
    pub base_color: [f32; 4],
    pub emissive_factor: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub normal_scale: f32,
    pub occlusion_strength: f32,
    pub alpha_mode: AlphaMode,
    pub alpha_cutoff: f32,
    pub double_sided: bool,
    pub uv_transform: [f32; 4],
    pub sheen: f32,
    pub translucency: f32,
    pub clearcoat: f32,
    pub coat_roughness: f32,
    pub emissive_animation: Option<LegacyEmissiveAnimation>,
    pub detail: Option<LegacyDetailLayer>,
    pub transmission: Option<Transmission>,
    pub base_color_texture: Option<AssetUid>,
    pub normal_texture: Option<AssetUid>,
    pub metallic_roughness_texture: Option<AssetUid>,
    pub occlusion_texture: Option<AssetUid>,
    pub emissive_texture: Option<AssetUid>,
}

/// Legacy 1.0 `.material.toml` authoring schema (read-only offline migration support).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MaterialToml {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pbr: Option<Box<LegacyPbrFeatures>>,
    pub uid: AssetUid,
    #[serde(default = "builtin_uids::lit_shader")]
    pub shader: AssetUid,
    #[serde(default = "default_base_color")]
    pub base_color: [f32; 4],
    #[serde(default)]
    pub emissive_factor: [f32; 3],
    #[serde(default)]
    pub metallic: f32,
    #[serde(default = "default_roughness")]
    pub roughness: f32,
    #[serde(default = "default_one")]
    pub normal_scale: f32,
    #[serde(default = "default_one")]
    pub occlusion_strength: f32,
    #[serde(default)]
    pub alpha_mode: AlphaMode,
    #[serde(default = "default_roughness")]
    pub alpha_cutoff: f32,
    #[serde(default)]
    pub double_sided: bool,
    #[serde(default = "default_uv_transform")]
    pub uv_transform: [f32; 4],
    #[serde(default)]
    pub sheen: f32,
    #[serde(default)]
    pub translucency: f32,
    #[serde(default)]
    pub clearcoat: f32,
    #[serde(default = "default_coat_roughness")]
    pub coat_roughness: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive_animation: Option<LegacyEmissiveAnimation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<LegacyDetailLayer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transmission: Option<Transmission>,
    #[serde(default)]
    pub base_color_texture: Option<AssetUid>,
    #[serde(default)]
    pub normal_texture: Option<AssetUid>,
    #[serde(default)]
    pub metallic_roughness_texture: Option<AssetUid>,
    #[serde(default)]
    pub occlusion_texture: Option<AssetUid>,
    #[serde(default)]
    pub emissive_texture: Option<AssetUid>,
}

fn default_coat_roughness() -> f32 {
    0.22
}
fn default_uv_transform() -> [f32; 4] {
    LEGACY_IDENTITY_UV
}
fn default_base_color() -> [f32; 4] {
    [1.0, 1.0, 1.0, 1.0]
}
fn default_roughness() -> f32 {
    0.5
}

impl MaterialToml {
    pub fn parse(path: &str, bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|e| Error(format!("{path}: {e}")))?;
        let parsed: Self = toml::from_str(text).map_err(|e| Error(format!("{path}: {e}")))?;
        ensure(!parsed.uid.is_nil(), &format!("{path}: uid cannot be nil"))?;
        Ok(parsed)
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        toml::to_string_pretty(self)
            .map(String::into_bytes)
            .map_err(|e| Error(format!("serialize material.toml: {e}")))
    }

    pub fn to_legacy_data(&self) -> LegacyMaterialV1Data {
        LegacyMaterialV1Data {
            pbr: self.pbr.clone(),
            shader: self.shader,
            base_color: self.base_color,
            emissive_factor: self.emissive_factor,
            metallic: self.metallic,
            roughness: self.roughness,
            normal_scale: self.normal_scale,
            occlusion_strength: self.occlusion_strength,
            alpha_mode: self.alpha_mode,
            alpha_cutoff: self.alpha_cutoff,
            double_sided: self.double_sided,
            uv_transform: self.uv_transform,
            sheen: self.sheen,
            translucency: self.translucency,
            clearcoat: self.clearcoat,
            coat_roughness: self.coat_roughness,
            emissive_animation: self.emissive_animation,
            detail: self.detail,
            transmission: self.transmission,
            base_color_texture: self.base_color_texture,
            normal_texture: self.normal_texture,
            metallic_roughness_texture: self.metallic_roughness_texture,
            occlusion_texture: self.occlusion_texture,
            emissive_texture: self.emissive_texture,
        }
    }

    pub fn referenced_uids(&self) -> Vec<AssetUid> {
        let mut out = vec![self.shader];
        for uid in [
            self.base_color_texture,
            self.normal_texture,
            self.metallic_roughness_texture,
            self.occlusion_texture,
            self.emissive_texture,
            self.detail.map(|d| d.texture),
        ]
        .into_iter()
        .flatten()
        {
            out.push(uid);
        }
        if let Some(pbr) = &self.pbr {
            out.extend(pbr.maps.values().filter_map(|m| m.texture));
        }
        out
    }
}
