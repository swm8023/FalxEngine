//! Optional glTF surface state shared by the authoring and runtime material formats.
use super::uid::AssetUid;
use crate::foundation::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MapSlot {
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

impl MapSlot {
    // Order is shared with lit.wesl. The first five use native texture bindings.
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MapInfo {
    /// Core slots keep the texture in MaterialAsset so existing overrides still apply.
    pub texture: Option<AssetUid>,
    pub uv: u32,
    pub offset: [f32; 2],
    pub scale: [f32; 2],
    pub rotation: f32,
    pub wrap: [u32; 2],
    pub mag_filter: u32,
    pub min_filter: u32,
}
impl Default for MapInfo {
    fn default() -> Self {
        Self {
            texture: None,
            uv: 0,
            offset: [0.; 2],
            scale: [1.; 2],
            rotation: 0.,
            wrap: [10497; 2],
            mag_filter: 9729,
            min_filter: 9987,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PbrFeatures {
    pub unlit: bool,
    pub emissive_strength: f32,
    pub coat_normal_scale: f32,
    pub specular: f32,
    pub specular_color: [f32; 3],
    pub ior: f32,
    pub transmission: f32,
    pub thickness: f32,
    pub attenuation_distance: Option<f32>,
    pub attenuation_color: [f32; 3],
    pub dispersion: f32,
    pub sheen_color: [f32; 3],
    pub sheen_roughness: f32,
    pub iridescence: f32,
    pub iridescence_ior: f32,
    pub thickness_min_nm: f32,
    pub thickness_max_nm: f32,
    pub anisotropy: f32,
    pub anisotropy_rotation: f32,
    pub retroreflection: f32,
    pub maps: BTreeMap<MapSlot, MapInfo>,
}

impl Default for PbrFeatures {
    fn default() -> Self {
        Self {
            unlit: false,
            emissive_strength: 1.,
            coat_normal_scale: 1.,
            specular: 1.,
            specular_color: [1.; 3],
            ior: 1.5,
            transmission: 0.,
            thickness: 0.,
            attenuation_distance: None,
            attenuation_color: [1.; 3],
            dispersion: 0.,
            sheen_color: [0.; 3],
            sheen_roughness: 0.,
            iridescence: 0.,
            iridescence_ior: 1.3,
            thickness_min_nm: 100.,
            thickness_max_nm: 400.,
            anisotropy: 0.,
            anisotropy_rotation: 0.,
            retroreflection: 0.,
            maps: BTreeMap::new(),
        }
    }
}

impl PbrFeatures {
    pub fn validate(&self) -> Result<()> {
        ensure(
            [
                self.specular,
                self.transmission,
                self.sheen_roughness,
                self.iridescence,
                self.anisotropy,
                self.retroreflection,
            ]
            .into_iter()
            .chain(self.specular_color)
            .chain(self.attenuation_color)
            .chain(self.sheen_color)
            .all(|v| (0.0..=1.).contains(&v)),
            "invalid PBR color or weight",
        )?;
        ensure(
            [
                self.ior,
                self.iridescence_ior,
                self.emissive_strength,
                self.dispersion,
                self.thickness,
                self.thickness_min_nm,
                self.thickness_max_nm,
            ]
            .into_iter()
            .all(|x| x.is_finite() && x >= 0.)
                && (self.ior == 0. || self.ior >= 1.)
                && self.iridescence_ior >= 1.
                && self.thickness_max_nm >= self.thickness_min_nm
                && self.coat_normal_scale.is_finite()
                && self.anisotropy_rotation.is_finite()
                && self
                    .attenuation_distance
                    .is_none_or(|x| x.is_finite() && x > 0.),
            "invalid optical material parameters",
        )?;
        for (slot, map) in &self.maps {
            ensure(
                map.uv < 4
                    && map
                        .offset
                        .into_iter()
                        .chain(map.scale)
                        .chain([map.rotation])
                        .all(f32::is_finite)
                    && map.wrap.iter().all(|v| matches!(*v, 10497 | 33071 | 33648))
                    && matches!(map.mag_filter, 9728 | 9729)
                    && matches!(map.min_filter, 9728 | 9729 | 9984..=9987)
                    && map
                        .texture
                        .is_none_or(|u| !u.is_nil() && *slot >= MapSlot::Coat),
                "invalid material map, expected TEXCOORD_0 through TEXCOORD_3 and valid wrap modes",
            )?;
        }
        Ok(())
    }
}
