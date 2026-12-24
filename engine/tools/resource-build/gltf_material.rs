//! Resolve glTF texture indices once, then map images to project UIDs into Material 2.0 at cook/extract time.
use super::{ImportedGltfMaterial, read_f32_array3};
use crate::legacy_v1_toml::{LegacyMapInfo, LegacyMapSlot, LegacyPbrFeatures};
use crate::material_v2::{MaterialTomlV2, convert_v1_material_data_to_v2};
use LegacyMapSlot::*;
use falx_runtime::{
    fileloader::{
        material_v2::{MaterialRenderState, ResolvedMaterialV2},
        uid::AssetUid,
    },
    foundation::{Error, Result, ensure},
};
use serde_json::Value;
use std::collections::BTreeMap;

fn scalar(v: &Value, default: f32) -> f32 {
    v.as_f64().map_or(default, |n| n as f32)
}
fn pair(v: &Value, default: [f32; 2]) -> [f32; 2] {
    [scalar(&v[0], default[0]), scalar(&v[1], default[1])]
}

pub(super) fn features(
    root: &Value,
    m: &Value,
) -> Result<(LegacyPbrFeatures, BTreeMap<LegacyMapSlot, usize>)> {
    let e = &m["extensions"];
    let get = |name: &str| &e[format!("KHR_materials_{name}").as_str()];
    let coat = get("clearcoat");
    let spec = get("specular");
    let volume = get("volume");
    let transmission = get("transmission");
    let sheen = get("sheen");
    let film = get("iridescence");
    let aniso = get("anisotropy");
    let retro = get("retroreflection");
    let mut p = LegacyPbrFeatures {
        unlit: get("unlit").is_object(),
        emissive_strength: scalar(&get("emissive_strength")["emissiveStrength"], 1.),
        coat_normal_scale: scalar(&coat["clearcoatNormalTexture"]["scale"], 1.),
        specular: scalar(&spec["specularFactor"], 1.),
        specular_color: read_f32_array3(&spec["specularColorFactor"]).unwrap_or([1.; 3]),
        ior: scalar(&get("ior")["ior"], 1.5),
        transmission: scalar(&transmission["transmissionFactor"], 0.),
        thickness: scalar(&volume["thicknessFactor"], 0.),
        attenuation_distance: volume["attenuationDistance"].as_f64().map(|v| v as f32),
        attenuation_color: read_f32_array3(&volume["attenuationColor"]).unwrap_or([1.; 3]),
        dispersion: scalar(&get("dispersion")["dispersion"], 0.),
        sheen_color: read_f32_array3(&sheen["sheenColorFactor"]).unwrap_or([0.; 3]),
        sheen_roughness: scalar(&sheen["sheenRoughnessFactor"], 0.),
        iridescence: scalar(&film["iridescenceFactor"], 0.),
        iridescence_ior: scalar(&film["iridescenceIor"], 1.3),
        thickness_min_nm: scalar(&film["iridescenceThicknessMinimum"], 100.),
        thickness_max_nm: scalar(&film["iridescenceThicknessMaximum"], 400.),
        anisotropy: scalar(&aniso["anisotropyStrength"], 0.),
        anisotropy_rotation: scalar(&aniso["anisotropyRotation"], 0.),
        retroreflection: scalar(&retro["retroreflectionFactor"], 0.),
        maps: BTreeMap::new(),
    };
    let core = &m["pbrMetallicRoughness"];
    let mut images = BTreeMap::new();
    for (slot, info) in [
        (Base, &core["baseColorTexture"]),
        (Normal, &m["normalTexture"]),
        (MetalRough, &core["metallicRoughnessTexture"]),
        (Occlusion, &m["occlusionTexture"]),
        (Emissive, &m["emissiveTexture"]),
        (Coat, &coat["clearcoatTexture"]),
        (CoatRoughness, &coat["clearcoatRoughnessTexture"]),
        (CoatNormal, &coat["clearcoatNormalTexture"]),
        (Specular, &spec["specularTexture"]),
        (SpecularColor, &spec["specularColorTexture"]),
        (SheenColor, &sheen["sheenColorTexture"]),
        (SheenRoughness, &sheen["sheenRoughnessTexture"]),
        (Transmission, &transmission["transmissionTexture"]),
        (Thickness, &volume["thicknessTexture"]),
        (Iridescence, &film["iridescenceTexture"]),
        (IridescenceThickness, &film["iridescenceThicknessTexture"]),
        (Anisotropy, &aniso["anisotropyTexture"]),
        (Retroreflection, &retro["retroreflectionTexture"]),
    ] {
        if info.is_null() {
            continue;
        }
        let idx = info["index"]
            .as_u64()
            .ok_or_else(|| Error(format!("missing {slot:?} texture index")))?;
        let tex = &root["textures"][idx as usize];
        let image = tex["source"]
            .as_u64()
            .ok_or_else(|| Error(format!("invalid {slot:?} texture {idx}")))?
            as usize;
        ensure(
            root["images"].get(image).is_some(),
            "material image index out of range",
        )?;
        let sampler = tex["sampler"]
            .as_u64()
            .map(|i| &root["samplers"][i as usize])
            .unwrap_or(&Value::Null);
        let t = &info["extensions"]["KHR_texture_transform"];
        let uv = t["texCoord"]
            .as_u64()
            .or_else(|| info["texCoord"].as_u64())
            .unwrap_or(0);
        ensure(uv < 4, "material uses unsupported TEXCOORD index above 3")?;
        let map = LegacyMapInfo {
            uv: uv as u32,
            offset: pair(&t["offset"], [0.; 2]),
            scale: pair(&t["scale"], [1.; 2]),
            rotation: scalar(&t["rotation"], 0.),
            wrap: ["wrapS", "wrapT"].map(|k| sampler[k].as_u64().unwrap_or(10497) as u32),
            mag_filter: sampler["magFilter"].as_u64().unwrap_or(9729) as u32,
            min_filter: sampler["minFilter"].as_u64().unwrap_or(9987) as u32,
            texture: None,
        };
        images.insert(slot, image);
        p.maps.insert(slot, map);
    }
    p.validate()?;
    Ok((p, images))
}

impl ImportedGltfMaterial {
    /// Resolves glTF image indices into a standalone Material 2.0 authoring document (`MaterialTomlV2`).
    pub fn resolve_v2_toml(
        &self,
        uid: AssetUid,
        image: impl Fn(usize) -> Option<AssetUid>,
    ) -> MaterialTomlV2 {
        let mut m = self.material.clone();
        for (&slot, &index) in &self.images {
            let img_uid = image(index);
            match slot {
                Base => m.base_color_texture = img_uid,
                Normal => m.normal_texture = img_uid,
                MetalRough => m.metallic_roughness_texture = img_uid,
                Occlusion => m.occlusion_texture = img_uid,
                Emissive => m.emissive_texture = img_uid,
                _ => {
                    if let Some(p) = &mut m.pbr {
                        p.maps.entry(slot).or_default().texture = img_uid;
                    }
                }
            }
        }
        let asset = convert_v1_material_data_to_v2(&m);
        MaterialTomlV2::from_asset(uid, &asset)
    }

    /// Resolves glTF image indices directly into a cooked Shader & Material 2.0 `ResolvedMaterialV2` (`FLXMAT02`).
    pub fn resolve(&self, image: impl Fn(usize) -> Option<AssetUid>) -> ResolvedMaterialV2 {
        let toml = self.resolve_v2_toml(AssetUid::NIL, image);
        let asset = toml.to_asset();
        ResolvedMaterialV2::resolve_chain(AssetUid::NIL, MaterialRenderState::default(), |_| {
            Ok(&asset)
        })
        .unwrap_or_else(|_| ResolvedMaterialV2::default_standard_lit())
    }
}
