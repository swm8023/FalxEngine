use super::MAX_ENTRY;
use crate::foundation::{
    Result,
    binary::{Reader, Writer},
    ensure,
};
use std::{collections::BTreeMap, sync::Arc};

pub const MAX_FILES: usize = 1024;
pub const MAX_PATH: usize = 512;

pub fn valid_asset_path(path: &str) -> bool {
    path.len() <= MAX_PATH
        && path.split('/').all(|part| {
            !part.is_empty() && part != "." && part != ".." && !part.contains(['\\', ':', '\0'])
        })
}

#[derive(Clone, Debug, PartialEq)]
pub struct MaterialData {
    pub shader: String,
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub base_color_texture: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextureData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl TextureData {
    pub fn byte_len(width: u32, height: u32) -> Result<usize> {
        let bytes = u64::from(width) * u64::from(height);
        ensure(
            bytes > 0 && bytes <= MAX_ENTRY / 4,
            "invalid texture extent",
        )?;
        ensure(
            width <= 4096 && height <= 4096,
            "texture dimension exceeds 4096",
        )?;
        Ok(bytes as usize * 4)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RenderAssets {
    pub materials: BTreeMap<String, MaterialData>,
    pub textures: BTreeMap<String, Arc<TextureData>>,
    pub object_materials: BTreeMap<u32, String>,
    /// Compiled Web shader library. Native players use an independently embedded library.
    pub web_shaders: Arc<[u8]>,
}

impl RenderAssets {
    pub fn validate(&self) -> Result<()> {
        ensure(
            self.materials.len() <= MAX_FILES && self.textures.len() <= MAX_FILES,
            "too many render assets",
        )?;
        ensure(
            self.web_shaders.len() as u64 <= MAX_ENTRY,
            "shader library too large",
        )?;
        for (name, material) in &self.materials {
            ensure(
                valid_asset_path(name) && valid_asset_path(&material.shader),
                &format!("invalid material or shader path in {name}"),
            )?;
            ensure(
                material
                    .base_color
                    .into_iter()
                    .chain([material.metallic, material.roughness])
                    .all(|value| (0.0..=1.0).contains(&value)),
                &format!("material {name} parameters must be between 0 and 1"),
            )?;
            if let Some(texture) = &material.base_color_texture {
                ensure(
                    self.textures.contains_key(texture),
                    &format!("material {name}: missing texture {texture}"),
                )?;
            }
        }
        for (name, texture) in &self.textures {
            ensure(
                valid_asset_path(name),
                &format!("invalid texture path {name}"),
            )?;
            ensure(
                texture.rgba.len() == TextureData::byte_len(texture.width, texture.height)?,
                &format!("invalid texture bytes for {name}"),
            )?;
        }
        for (object, material) in &self.object_materials {
            ensure(
                self.materials.contains_key(material),
                &format!("object {object}: missing material {material}"),
            )?;
        }
        Ok(())
    }

    pub fn encode(&self, w: &mut Writer) -> Result<()> {
        self.validate()?;
        w.u32(self.materials.len() as u32);
        for (name, material) in &self.materials {
            w.string(name);
            w.string(&material.shader);
            for value in material
                .base_color
                .into_iter()
                .chain([material.metallic, material.roughness])
            {
                w.f32(value);
            }
            w.string(material.base_color_texture.as_deref().unwrap_or(""));
        }
        w.u32(self.textures.len() as u32);
        for (name, texture) in &self.textures {
            w.string(name);
            w.u32(texture.width);
            w.u32(texture.height);
            w.bytes(&texture.rgba);
        }
        w.u32(self.object_materials.len() as u32);
        for (object, material) in &self.object_materials {
            w.u32(*object);
            w.string(material);
        }
        w.u32(self.web_shaders.len() as u32);
        w.bytes(&self.web_shaders);
        Ok(())
    }

    pub fn decode(r: &mut Reader<'_>) -> Result<Self> {
        let mut assets = Self::default();
        let material_count = r.u32()? as usize;
        ensure(material_count <= MAX_FILES, "too many materials")?;
        for _ in 0..material_count {
            let name = r.string(MAX_PATH)?;
            let shader = r.string(MAX_PATH)?;
            let base_color = [r.f32()?, r.f32()?, r.f32()?, r.f32()?];
            let metallic = r.f32()?;
            let roughness = r.f32()?;
            let texture = r.string(MAX_PATH)?;
            let material = MaterialData {
                shader,
                base_color,
                metallic,
                roughness,
                base_color_texture: (!texture.is_empty()).then_some(texture),
            };
            ensure(
                assets.materials.insert(name, material).is_none(),
                "duplicate material",
            )?;
        }
        let texture_count = r.u32()? as usize;
        ensure(texture_count <= MAX_FILES, "too many textures")?;
        for _ in 0..texture_count {
            let name = r.string(MAX_PATH)?;
            let width = r.u32()?;
            let height = r.u32()?;
            let rgba = r.bytes(TextureData::byte_len(width, height)?)?.to_vec();
            ensure(
                assets
                    .textures
                    .insert(
                        name,
                        Arc::new(TextureData {
                            width,
                            height,
                            rgba,
                        }),
                    )
                    .is_none(),
                "duplicate texture",
            )?;
        }
        let object_count = r.u32()? as usize;
        ensure(
            object_count <= super::MAX_OBJECTS,
            "too many material assignments",
        )?;
        for _ in 0..object_count {
            ensure(
                assets
                    .object_materials
                    .insert(r.u32()?, r.string(MAX_PATH)?)
                    .is_none(),
                "duplicate material assignment",
            )?;
        }
        let bytes = r.u32()? as usize;
        ensure(bytes as u64 <= MAX_ENTRY, "shader library too large")?;
        assets.web_shaders = Arc::from(r.bytes(bytes)?);
        assets.validate()?;
        Ok(assets)
    }
}
