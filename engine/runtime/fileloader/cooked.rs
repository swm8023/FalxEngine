use super::shader::ShaderLibrary;
use super::uid::{AssetUid, ResourceKind};
use crate::foundation::{
    CameraPose, Error, Result, Transform,
    binary::{Reader, Writer},
    ensure,
};
use crate::render::PostProcessSettings;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MESH_MAGIC: &[u8; 8] = b"FLXMSH01";
pub const TEXTURE_MAGIC: &[u8; 8] = b"FLXTEX01";
pub const IBL_MAGIC: &[u8; 8] = b"FLXIBL01";
pub const MATERIAL_MAGIC: &[u8; 8] = b"FLXMAT01";
pub const ANIMATION_MAGIC: &[u8; 8] = b"FLXANM01";
pub const SCENE_V3_MAGIC: &[u8; 8] = b"FLXSCN03";
const SCENE_LEGACY_VERSION: u32 = 1;
const SCENE_POST_PROCESS_VERSION: u32 = 2;
pub const COOKED_FORMAT_VERSION: u32 = 1;
pub const MAX_COOKED_ENTRY: u64 = 128 * 1024 * 1024;
pub const MAX_SCENE_ENTITIES: usize = 65_536;
pub const MAX_SUBMESHES: usize = 1024;
pub const MAX_TRACKS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub uv: [f32; 2],
}

impl MeshVertex {
    pub const STRIDE: usize = 48;

    pub fn write_bytes(&self, out: &mut Vec<u8>) {
        for v in self
            .position
            .into_iter()
            .chain(self.normal)
            .chain(self.tangent)
            .chain(self.uv)
        {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubMesh {
    pub name: String,
    pub first_index: u32,
    pub index_count: u32,
    pub base_vertex: i32,
    pub default_material: Option<AssetUid>,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeshAsset {
    pub vertices: Vec<MeshVertex>,
    pub indices: Vec<u32>,
    pub submeshes: Vec<SubMesh>,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
}

impl MeshAsset {
    pub fn validate(&self) -> Result<()> {
        ensure(!self.vertices.is_empty(), "mesh has no vertices")?;
        ensure(!self.indices.is_empty(), "mesh has no indices")?;
        ensure(
            !self.submeshes.is_empty() && self.submeshes.len() <= MAX_SUBMESHES,
            "invalid submesh count",
        )?;
        for s in &self.submeshes {
            let end = s
                .first_index
                .checked_add(s.index_count)
                .ok_or_else(|| Error("submesh index range overflow".into()))?;
            ensure(
                end as usize <= self.indices.len() && s.index_count > 0,
                "submesh index range out of bounds",
            )?;
        }
        Ok(())
    }

    pub fn dependencies(&self) -> Vec<AssetUid> {
        let mut deps = BTreeSet::new();
        for s in &self.submeshes {
            if let Some(mat) = s.default_material
                && !mat.is_nil()
            {
                deps.insert(mat);
            }
        }
        deps.into_iter().collect()
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut w = Writer::default();
        w.bytes(MESH_MAGIC);
        w.u32(COOKED_FORMAT_VERSION);
        for v in self.aabb_min.into_iter().chain(self.aabb_max) {
            w.f32(v);
        }
        w.u32(self.vertices.len() as u32);
        for v in &self.vertices {
            for f in v
                .position
                .into_iter()
                .chain(v.normal)
                .chain(v.tangent)
                .chain(v.uv)
            {
                w.f32(f);
            }
        }
        w.u32(self.indices.len() as u32);
        for &idx in &self.indices {
            w.u32(idx);
        }
        w.u32(self.submeshes.len() as u32);
        for s in &self.submeshes {
            w.string(&s.name);
            w.u32(s.first_index);
            w.u32(s.index_count);
            w.i32(s.base_vertex);
            w.bool(s.default_material.is_some());
            if let Some(uid) = s.default_material {
                w.bytes(uid.as_bytes());
            }
            for f in s.aabb_min.into_iter().chain(s.aabb_max) {
                w.f32(f);
            }
        }
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure(
            bytes.len() as u64 <= MAX_COOKED_ENTRY,
            "mesh exceeds size limit",
        )?;
        let mut r = Reader::new(bytes);
        ensure(r.bytes(8)? == MESH_MAGIC, "invalid mesh signature")?;
        ensure(
            r.u32()? == COOKED_FORMAT_VERSION,
            "unsupported mesh version",
        )?;
        let aabb_min = [r.f32()?, r.f32()?, r.f32()?];
        let aabb_max = [r.f32()?, r.f32()?, r.f32()?];
        let vcount = r.u32()? as usize;
        ensure(vcount > 0 && vcount <= 4_000_000, "invalid vertex count")?;
        let mut vertices = Vec::with_capacity(vcount);
        for _ in 0..vcount {
            vertices.push(MeshVertex {
                position: [r.f32()?, r.f32()?, r.f32()?],
                normal: [r.f32()?, r.f32()?, r.f32()?],
                tangent: [r.f32()?, r.f32()?, r.f32()?, r.f32()?],
                uv: [r.f32()?, r.f32()?],
            });
        }
        let icount = r.u32()? as usize;
        ensure(icount > 0 && icount <= 16_000_000, "invalid index count")?;
        let mut indices = Vec::with_capacity(icount);
        for _ in 0..icount {
            indices.push(r.u32()?);
        }
        let scount = r.u32()? as usize;
        ensure(
            scount > 0 && scount <= MAX_SUBMESHES,
            "invalid submesh count",
        )?;
        let mut submeshes = Vec::with_capacity(scount);
        for _ in 0..scount {
            let name = r.string(256)?;
            let first_index = r.u32()?;
            let index_count = r.u32()?;
            let base_vertex = r.i32()?;
            let default_material = if r.bool()? {
                Some(AssetUid::from_bytes(r.fixed::<16>()?))
            } else {
                None
            };
            let s_min = [r.f32()?, r.f32()?, r.f32()?];
            let s_max = [r.f32()?, r.f32()?, r.f32()?];
            submeshes.push(SubMesh {
                name,
                first_index,
                index_count,
                base_vertex,
                default_material,
                aabb_min: s_min,
                aabb_max: s_max,
            });
        }
        r.done()?;
        let mesh = Self {
            vertices,
            indices,
            submeshes,
            aabb_min,
            aabb_max,
        };
        mesh.validate()?;
        Ok(mesh)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum CookedTextureDimension {
    D2 = 0,
    Cube = 1,
}

impl CookedTextureDimension {
    fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::D2),
            1 => Ok(Self::Cube),
            _ => Err(Error("invalid texture dimension".into())),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum CookedPixelFormat {
    Rgba8Unorm = 0,
    Rgba8UnormSrgb = 1,
    Rgba16Float = 2,
    Bc1RgbaUnorm = 3,
    Bc1RgbaUnormSrgb = 4,
    Bc3RgbaUnorm = 5,
    Bc3RgbaUnormSrgb = 6,
    Bc4RUnorm = 7,
    Bc5RgUnorm = 8,
    Bc7RgbaUnorm = 9,
    Bc7RgbaUnormSrgb = 10,
    Astc4x4Unorm = 11,
    Astc4x4UnormSrgb = 12,
    Astc6x6Unorm = 13,
    Astc6x6UnormSrgb = 14,
}

impl CookedPixelFormat {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Rgba8Unorm),
            1 => Ok(Self::Rgba8UnormSrgb),
            2 => Ok(Self::Rgba16Float),
            3 => Ok(Self::Bc1RgbaUnorm),
            4 => Ok(Self::Bc1RgbaUnormSrgb),
            5 => Ok(Self::Bc3RgbaUnorm),
            6 => Ok(Self::Bc3RgbaUnormSrgb),
            7 => Ok(Self::Bc4RUnorm),
            8 => Ok(Self::Bc5RgUnorm),
            9 => Ok(Self::Bc7RgbaUnorm),
            10 => Ok(Self::Bc7RgbaUnormSrgb),
            11 => Ok(Self::Astc4x4Unorm),
            12 => Ok(Self::Astc4x4UnormSrgb),
            13 => Ok(Self::Astc6x6Unorm),
            14 => Ok(Self::Astc6x6UnormSrgb),
            _ => Err(Error(format!("unknown pixel format {v}"))),
        }
    }

    pub fn block_dimensions(self) -> (u32, u32) {
        match self {
            Self::Rgba8Unorm | Self::Rgba8UnormSrgb | Self::Rgba16Float => (1, 1),
            Self::Bc1RgbaUnorm
            | Self::Bc1RgbaUnormSrgb
            | Self::Bc3RgbaUnorm
            | Self::Bc3RgbaUnormSrgb
            | Self::Bc4RUnorm
            | Self::Bc5RgUnorm
            | Self::Bc7RgbaUnorm
            | Self::Bc7RgbaUnormSrgb
            | Self::Astc4x4Unorm
            | Self::Astc4x4UnormSrgb => (4, 4),
            Self::Astc6x6Unorm | Self::Astc6x6UnormSrgb => (6, 6),
        }
    }

    pub fn block_byte_size(self) -> u32 {
        match self {
            Self::Rgba8Unorm | Self::Rgba8UnormSrgb => 4,
            Self::Rgba16Float | Self::Bc1RgbaUnorm | Self::Bc1RgbaUnormSrgb | Self::Bc4RUnorm => 8,
            Self::Bc3RgbaUnorm
            | Self::Bc3RgbaUnormSrgb
            | Self::Bc5RgUnorm
            | Self::Bc7RgbaUnorm
            | Self::Bc7RgbaUnormSrgb
            | Self::Astc4x4Unorm
            | Self::Astc4x4UnormSrgb
            | Self::Astc6x6Unorm
            | Self::Astc6x6UnormSrgb => 16,
        }
    }

    pub fn is_bc(self) -> bool {
        matches!(
            self,
            Self::Bc1RgbaUnorm
                | Self::Bc1RgbaUnormSrgb
                | Self::Bc3RgbaUnorm
                | Self::Bc3RgbaUnormSrgb
                | Self::Bc4RUnorm
                | Self::Bc5RgUnorm
                | Self::Bc7RgbaUnorm
                | Self::Bc7RgbaUnormSrgb
        )
    }

    pub fn is_astc(self) -> bool {
        matches!(
            self,
            Self::Astc4x4Unorm
                | Self::Astc4x4UnormSrgb
                | Self::Astc6x6Unorm
                | Self::Astc6x6UnormSrgb
        )
    }

    pub fn is_srgb(self) -> bool {
        matches!(
            self,
            Self::Rgba8UnormSrgb
                | Self::Bc1RgbaUnormSrgb
                | Self::Bc3RgbaUnormSrgb
                | Self::Bc7RgbaUnormSrgb
                | Self::Astc4x4UnormSrgb
                | Self::Astc6x6UnormSrgb
        )
    }

    pub fn layer_byte_len(self, width: u32, height: u32) -> Result<usize> {
        ensure(
            width > 0 && height > 0 && width <= 8192 && height <= 8192,
            "invalid texture mip size",
        )?;
        let (bw, bh) = self.block_dimensions();
        let blocks_x = width.div_ceil(bw) as u64;
        let blocks_y = height.div_ceil(bh) as u64;
        let bytes = blocks_x * blocks_y * self.block_byte_size() as u64;
        ensure(bytes <= MAX_COOKED_ENTRY, "texture mip exceeds size limit")?;
        Ok(bytes as usize)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum WrapMode {
    Repeat = 0,
    ClampToEdge = 1,
    MirrorRepeat = 2,
}

impl WrapMode {
    fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Repeat),
            1 => Ok(Self::ClampToEdge),
            2 => Ok(Self::MirrorRepeat),
            _ => Err(Error("invalid wrap mode".into())),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum FilterMode {
    Nearest = 0,
    Linear = 1,
}

impl FilterMode {
    fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Nearest),
            1 => Ok(Self::Linear),
            _ => Err(Error("invalid filter mode".into())),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SamplerConfig {
    pub wrap_u: WrapMode,
    pub wrap_v: WrapMode,
    pub min_filter: FilterMode,
    pub mag_filter: FilterMode,
    pub mip_filter: FilterMode,
}

impl Default for SamplerConfig {
    fn default() -> Self {
        Self {
            wrap_u: WrapMode::Repeat,
            wrap_v: WrapMode::Repeat,
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            mip_filter: FilterMode::Linear,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextureMip {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextureAsset {
    pub width: u32,
    pub height: u32,
    pub layers: u32,
    pub dimension: CookedTextureDimension,
    pub format: CookedPixelFormat,
    pub sampler: SamplerConfig,
    pub mips: Vec<TextureMip>,
}

impl TextureAsset {
    pub fn validate(&self) -> Result<()> {
        ensure(
            self.width > 0 && self.height > 0 && self.width <= 8192 && self.height <= 8192,
            "invalid texture dimensions",
        )?;
        let expected_layers = match self.dimension {
            CookedTextureDimension::D2 => 1,
            CookedTextureDimension::Cube => 6,
        };
        ensure(
            self.layers == expected_layers,
            "texture layer count mismatch for dimension",
        )?;
        if self.dimension == CookedTextureDimension::Cube {
            ensure(self.width == self.height, "cubemap faces must be square")?;
        }
        ensure(
            !self.mips.is_empty() && self.mips.len() <= 16,
            "invalid mip count",
        )?;
        for (i, mip) in self.mips.iter().enumerate() {
            let ew = (self.width >> i).max(1);
            let eh = (self.height >> i).max(1);
            ensure(mip.width == ew && mip.height == eh, "unexpected mip extent")?;
            let per_layer = self.format.layer_byte_len(mip.width, mip.height)?;
            ensure(
                mip.data.len() == per_layer * self.layers as usize,
                "texture mip byte length mismatch",
            )?;
        }
        Ok(())
    }

    pub fn write_body(&self, w: &mut Writer) -> Result<()> {
        self.validate()?;
        w.u32(self.width);
        w.u32(self.height);
        w.u32(self.layers);
        w.u8(self.dimension as u8);
        w.u8(self.format as u8);
        w.u8(self.sampler.wrap_u as u8);
        w.u8(self.sampler.wrap_v as u8);
        w.u8(self.sampler.min_filter as u8);
        w.u8(self.sampler.mag_filter as u8);
        w.u8(self.sampler.mip_filter as u8);
        w.u32(self.mips.len() as u32);
        for mip in &self.mips {
            w.u32(mip.width);
            w.u32(mip.height);
            w.u32(mip.data.len() as u32);
            w.bytes(&mip.data);
        }
        Ok(())
    }

    pub fn read_body(r: &mut Reader<'_>) -> Result<Self> {
        let width = r.u32()?;
        let height = r.u32()?;
        let layers = r.u32()?;
        let dimension = CookedTextureDimension::from_u8(r.u8()?)?;
        let format = CookedPixelFormat::from_u8(r.u8()?)?;
        let sampler = SamplerConfig {
            wrap_u: WrapMode::from_u8(r.u8()?)?,
            wrap_v: WrapMode::from_u8(r.u8()?)?,
            min_filter: FilterMode::from_u8(r.u8()?)?,
            mag_filter: FilterMode::from_u8(r.u8()?)?,
            mip_filter: FilterMode::from_u8(r.u8()?)?,
        };
        let mip_count = r.u32()? as usize;
        ensure(mip_count > 0 && mip_count <= 16, "invalid mip count")?;
        let mut mips = Vec::with_capacity(mip_count);
        for _ in 0..mip_count {
            let mw = r.u32()?;
            let mh = r.u32()?;
            let len = r.u32()? as usize;
            let data = r.bytes(len)?.to_vec();
            mips.push(TextureMip {
                width: mw,
                height: mh,
                data,
            });
        }
        let tex = Self {
            width,
            height,
            layers,
            dimension,
            format,
            sampler,
            mips,
        };
        tex.validate()?;
        Ok(tex)
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut w = Writer::default();
        w.bytes(TEXTURE_MAGIC);
        w.u32(COOKED_FORMAT_VERSION);
        self.write_body(&mut w)?;
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure(
            bytes.len() as u64 <= MAX_COOKED_ENTRY,
            "texture exceeds size limit",
        )?;
        let mut r = Reader::new(bytes);
        ensure(r.bytes(8)? == TEXTURE_MAGIC, "invalid texture signature")?;
        ensure(
            r.u32()? == COOKED_FORMAT_VERSION,
            "unsupported texture version",
        )?;
        let tex = Self::read_body(&mut r)?;
        r.done()?;
        Ok(tex)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IblAsset {
    pub skybox: TextureAsset,
    pub irradiance: TextureAsset,
    pub prefilter: TextureAsset,
    pub brdf_lut: TextureAsset,
}

impl IblAsset {
    pub fn validate(&self) -> Result<()> {
        self.skybox.validate()?;
        self.irradiance.validate()?;
        self.prefilter.validate()?;
        self.brdf_lut.validate()?;
        ensure(
            self.skybox.dimension == CookedTextureDimension::Cube
                && self.irradiance.dimension == CookedTextureDimension::Cube
                && self.prefilter.dimension == CookedTextureDimension::Cube
                && self.brdf_lut.dimension == CookedTextureDimension::D2,
            "IBL texture dimension mismatch",
        )
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut w = Writer::default();
        w.bytes(IBL_MAGIC);
        w.u32(COOKED_FORMAT_VERSION);
        self.skybox.write_body(&mut w)?;
        self.irradiance.write_body(&mut w)?;
        self.prefilter.write_body(&mut w)?;
        self.brdf_lut.write_body(&mut w)?;
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure(
            bytes.len() as u64 <= MAX_COOKED_ENTRY,
            "IBL exceeds size limit",
        )?;
        let mut r = Reader::new(bytes);
        ensure(r.bytes(8)? == IBL_MAGIC, "invalid IBL signature")?;
        ensure(r.u32()? == COOKED_FORMAT_VERSION, "unsupported IBL version")?;
        let ibl = Self {
            skybox: TextureAsset::read_body(&mut r)?,
            irradiance: TextureAsset::read_body(&mut r)?,
            prefilter: TextureAsset::read_body(&mut r)?,
            brdf_lut: TextureAsset::read_body(&mut r)?,
        };
        r.done()?;
        ibl.validate()?;
        Ok(ibl)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum AlphaMode {
    #[default]
    Opaque = 0,
    Mask = 1,
}

impl AlphaMode {
    fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Opaque),
            1 => Ok(Self::Mask),
            _ => Err(Error("invalid alpha mode".into())),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MaterialAsset {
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
    pub base_color_texture: Option<AssetUid>,
    pub normal_texture: Option<AssetUid>,
    pub metallic_roughness_texture: Option<AssetUid>,
    pub occlusion_texture: Option<AssetUid>,
    pub emissive_texture: Option<AssetUid>,
}

impl MaterialAsset {
    pub fn default_pbr() -> Self {
        Self {
            shader: super::uid::builtin_uids::lit_shader(),
            base_color: [1.0, 1.0, 1.0, 1.0],
            emissive_factor: [0.0, 0.0, 0.0],
            metallic: 0.0,
            roughness: 0.5,
            normal_scale: 1.0,
            occlusion_strength: 1.0,
            alpha_mode: AlphaMode::Opaque,
            alpha_cutoff: 0.5,
            double_sided: false,
            base_color_texture: None,
            normal_texture: None,
            metallic_roughness_texture: None,
            occlusion_texture: None,
            emissive_texture: None,
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure(!self.shader.is_nil(), "material shader uid is nil")?;
        ensure(
            self.base_color
                .into_iter()
                .chain([
                    self.metallic,
                    self.roughness,
                    self.occlusion_strength,
                    self.alpha_cutoff,
                ])
                .all(|v| v.is_finite() && (0.0..=1.0).contains(&v)),
            "material scalar/color parameter out of [0, 1]",
        )?;
        ensure(
            self.emissive_factor
                .into_iter()
                .chain([self.normal_scale])
                .all(|v| v.is_finite() && v >= 0.0),
            "material emissive or normal_scale must be non-negative",
        )
    }

    pub fn dependencies(&self) -> Vec<AssetUid> {
        let mut deps = BTreeSet::new();
        for uid in [
            self.base_color_texture,
            self.normal_texture,
            self.metallic_roughness_texture,
            self.occlusion_texture,
            self.emissive_texture,
        ]
        .into_iter()
        .flatten()
        {
            if !uid.is_nil() {
                deps.insert(uid);
            }
        }
        deps.into_iter().collect()
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut w = Writer::default();
        w.bytes(MATERIAL_MAGIC);
        w.u32(COOKED_FORMAT_VERSION);
        w.bytes(self.shader.as_bytes());
        for f in self
            .base_color
            .into_iter()
            .chain(self.emissive_factor)
            .chain([
                self.metallic,
                self.roughness,
                self.normal_scale,
                self.occlusion_strength,
                self.alpha_cutoff,
            ])
        {
            w.f32(f);
        }
        w.u8(self.alpha_mode as u8);
        w.bool(self.double_sided);
        for slot in [
            self.base_color_texture,
            self.normal_texture,
            self.metallic_roughness_texture,
            self.occlusion_texture,
            self.emissive_texture,
        ] {
            write_opt_uid(&mut w, slot);
        }
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        ensure(r.bytes(8)? == MATERIAL_MAGIC, "invalid material signature")?;
        ensure(
            r.u32()? == COOKED_FORMAT_VERSION,
            "unsupported material version",
        )?;
        let shader = AssetUid::from_bytes(r.fixed::<16>()?);
        let base_color = [r.f32()?, r.f32()?, r.f32()?, r.f32()?];
        let emissive_factor = [r.f32()?, r.f32()?, r.f32()?];
        let metallic = r.f32()?;
        let roughness = r.f32()?;
        let normal_scale = r.f32()?;
        let occlusion_strength = r.f32()?;
        let alpha_cutoff = r.f32()?;
        let alpha_mode = AlphaMode::from_u8(r.u8()?)?;
        let double_sided = r.bool()?;
        let base_color_texture = read_opt_uid(&mut r)?;
        let normal_texture = read_opt_uid(&mut r)?;
        let metallic_roughness_texture = read_opt_uid(&mut r)?;
        let occlusion_texture = read_opt_uid(&mut r)?;
        let emissive_texture = read_opt_uid(&mut r)?;
        r.done()?;
        let mat = Self {
            shader,
            base_color,
            emissive_factor,
            metallic,
            roughness,
            normal_scale,
            occlusion_strength,
            alpha_mode,
            alpha_cutoff,
            double_sided,
            base_color_texture,
            normal_texture,
            metallic_roughness_texture,
            occlusion_texture,
            emissive_texture,
        };
        mat.validate()?;
        Ok(mat)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum TrackProperty {
    Translation = 0,
    RotationEuler = 1,
    RotationQuat = 2,
    Scale = 3,
}

impl TrackProperty {
    fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Translation),
            1 => Ok(Self::RotationEuler),
            2 => Ok(Self::RotationQuat),
            3 => Ok(Self::Scale),
            _ => Err(Error("invalid animation track property".into())),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TransformTrack {
    pub target_node: String,
    pub property: TrackProperty,
    pub times: Vec<f32>,
    pub values: Vec<[f32; 4]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnimationClipAsset {
    pub name: String,
    pub duration: f32,
    pub looping: bool,
    pub tracks: Vec<TransformTrack>,
}

impl AnimationClipAsset {
    pub fn validate(&self) -> Result<()> {
        ensure(
            self.duration.is_finite() && self.duration >= 0.0,
            "invalid animation duration",
        )?;
        ensure(self.tracks.len() <= MAX_TRACKS, "too many animation tracks")?;
        for t in &self.tracks {
            ensure(
                !t.times.is_empty() && t.times.len() == t.values.len(),
                "animation track keyframe mismatch",
            )?;
            ensure(
                t.times.windows(2).all(|w| w[0] <= w[1]),
                "animation keyframe times must be monotonic",
            )?;
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut w = Writer::default();
        w.bytes(ANIMATION_MAGIC);
        w.u32(COOKED_FORMAT_VERSION);
        w.string(&self.name);
        w.f32(self.duration);
        w.bool(self.looping);
        w.u32(self.tracks.len() as u32);
        for t in &self.tracks {
            w.string(&t.target_node);
            w.u8(t.property as u8);
            w.u32(t.times.len() as u32);
            for &time in &t.times {
                w.f32(time);
            }
            for &val in &t.values {
                for f in val {
                    w.f32(f);
                }
            }
        }
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        ensure(
            r.bytes(8)? == ANIMATION_MAGIC,
            "invalid animation signature",
        )?;
        ensure(
            r.u32()? == COOKED_FORMAT_VERSION,
            "unsupported animation version",
        )?;
        let name = r.string(256)?;
        let duration = r.f32()?;
        let looping = r.bool()?;
        let tcount = r.u32()? as usize;
        ensure(tcount <= MAX_TRACKS, "too many animation tracks")?;
        let mut tracks = Vec::with_capacity(tcount);
        for _ in 0..tcount {
            let target_node = r.string(512)?;
            let property = TrackProperty::from_u8(r.u8()?)?;
            let kcount = r.u32()? as usize;
            ensure(kcount > 0 && kcount <= 100_000, "invalid keyframe count")?;
            let mut times = Vec::with_capacity(kcount);
            for _ in 0..kcount {
                times.push(r.f32()?);
            }
            let mut values = Vec::with_capacity(kcount);
            for _ in 0..kcount {
                values.push([r.f32()?, r.f32()?, r.f32()?, r.f32()?]);
            }
            tracks.push(TransformTrack {
                target_node,
                property,
                times,
                values,
            });
        }
        r.done()?;
        let clip = Self {
            name,
            duration,
            looping,
            tracks,
        };
        clip.validate()?;
        Ok(clip)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum LightKind {
    Directional = 0,
    Point = 1,
    Spot = 2,
}

impl LightKind {
    fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Directional),
            1 => Ok(Self::Point),
            2 => Ok(Self::Spot),
            _ => Err(Error("invalid light kind".into())),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeshRendererData {
    pub mesh: AssetUid,
    pub materials: Vec<Option<AssetUid>>,
    pub cast_shadow: bool,
    pub receive_shadow: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightData {
    pub kind: LightKind,
    pub color: [f32; 3],
    pub intensity: f32,
    pub range: f32,
    pub inner_cone: f32,
    pub outer_cone: f32,
    pub cast_shadow: bool,
    pub shadow_bias: f32,
}

impl Default for LightData {
    fn default() -> Self {
        Self {
            kind: LightKind::Directional,
            color: [1.0, 0.96, 0.90],
            intensity: 3.0,
            range: 20.0,
            inner_cone: 0.4,
            outer_cone: 0.6,
            cast_shadow: true,
            shadow_bias: 0.002,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraData {
    pub pose: CameraPose,
    pub is_main: bool,
    pub exposure: f32,
}

impl Default for CameraData {
    fn default() -> Self {
        Self {
            pose: CameraPose::default(),
            is_main: true,
            exposure: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnvironmentData {
    pub ibl: Option<AssetUid>,
    pub skybox_intensity: f32,
    pub ibl_intensity: f32,
    pub ambient_color: [f32; 3],
    pub ambient_intensity: f32,
}

impl Default for EnvironmentData {
    fn default() -> Self {
        Self {
            ibl: None,
            skybox_intensity: 1.0,
            ibl_intensity: 1.0,
            ambient_color: [0.15, 0.18, 0.24],
            ambient_intensity: 0.25,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimatorData {
    pub clip: AssetUid,
    pub speed: f32,
    pub playing: bool,
    pub looping: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SceneEntityData {
    pub id: u32,
    pub parent: Option<u32>,
    pub name: String,
    pub transform: Transform,
    pub visible: bool,
    pub mesh_renderer: Option<MeshRendererData>,
    pub light: Option<LightData>,
    pub camera: Option<CameraData>,
    pub environment: Option<EnvironmentData>,
    pub animator: Option<AnimatorData>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct SceneAsset {
    pub post_process: PostProcessSettings,
    pub name: String,
    pub entities: Vec<SceneEntityData>,
}

impl SceneAsset {
    pub fn validate(&self) -> Result<()> {
        self.post_process.validate()?;
        ensure(
            self.entities.len() <= MAX_SCENE_ENTITIES,
            "too many scene entities",
        )?;
        let mut ids = BTreeSet::new();
        for e in &self.entities {
            ensure(e.id > 0 && ids.insert(e.id), "duplicate or zero entity id")?;
            ensure(e.transform.valid(), "invalid entity transform")?;
            if let Some(cam) = &e.camera {
                ensure(cam.pose.valid(), "invalid camera pose")?;
                ensure(
                    cam.exposure.is_finite() && cam.exposure > 0.0,
                    "invalid exposure",
                )?;
            }
            if let Some(light) = &e.light {
                ensure(
                    light.intensity.is_finite()
                        && light.intensity >= 0.0
                        && light.range.is_finite()
                        && light.range > 0.0,
                    "invalid light parameters",
                )?;
            }
        }
        for e in &self.entities {
            if let Some(parent) = e.parent {
                ensure(
                    parent != e.id && ids.contains(&parent),
                    "invalid entity parent",
                )?;
            }
        }
        Ok(())
    }

    pub fn dependencies(&self) -> Vec<AssetUid> {
        let mut deps = BTreeSet::new();
        for e in &self.entities {
            if let Some(mr) = &e.mesh_renderer {
                if !mr.mesh.is_nil() {
                    deps.insert(mr.mesh);
                }
                for mat in mr.materials.iter().flatten() {
                    if !mat.is_nil() {
                        deps.insert(*mat);
                    }
                }
            }
            if let Some(env) = &e.environment
                && let Some(ibl) = env.ibl
                && !ibl.is_nil()
            {
                deps.insert(ibl);
            }
            if let Some(anim) = &e.animator
                && !anim.clip.is_nil()
            {
                deps.insert(anim.clip);
            }
        }
        deps.into_iter().collect()
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut w = Writer::default();
        w.bytes(SCENE_V3_MAGIC);
        let with_settings = self.post_process != PostProcessSettings::default();
        w.u32(if with_settings {
            SCENE_POST_PROCESS_VERSION
        } else {
            SCENE_LEGACY_VERSION
        });
        w.string(&self.name);
        w.u32(self.entities.len() as u32);
        for e in &self.entities {
            w.u32(e.id);
            w.u32(e.parent.unwrap_or(0));
            w.string(&e.name);
            for f in e
                .transform
                .translation
                .into_iter()
                .chain(e.transform.rotation)
                .chain(e.transform.scale)
            {
                w.f32(f);
            }
            w.bool(e.visible);
            let mut flags = 0_u8;
            if e.mesh_renderer.is_some() {
                flags |= 1 << 0;
            }
            if e.light.is_some() {
                flags |= 1 << 1;
            }
            if e.camera.is_some() {
                flags |= 1 << 2;
            }
            if e.environment.is_some() {
                flags |= 1 << 3;
            }
            if e.animator.is_some() {
                flags |= 1 << 4;
            }
            w.u8(flags);
            if let Some(mr) = &e.mesh_renderer {
                w.bytes(mr.mesh.as_bytes());
                w.u32(mr.materials.len() as u32);
                for mat in &mr.materials {
                    write_opt_uid(&mut w, *mat);
                }
                w.bool(mr.cast_shadow);
                w.bool(mr.receive_shadow);
            }
            if let Some(l) = &e.light {
                w.u8(l.kind as u8);
                for f in l.color {
                    w.f32(f);
                }
                w.f32(l.intensity);
                w.f32(l.range);
                w.f32(l.inner_cone);
                w.f32(l.outer_cone);
                w.bool(l.cast_shadow);
                w.f32(l.shadow_bias);
            }
            if let Some(c) = &e.camera {
                for f in c.pose.eye.into_iter().chain(c.pose.look_at) {
                    w.f32(f);
                }
                w.f32(c.pose.fov_y);
                w.f32(c.pose.near);
                w.f32(c.pose.far);
                w.bool(c.is_main);
                w.f32(c.exposure);
            }
            if let Some(env) = &e.environment {
                write_opt_uid(&mut w, env.ibl);
                w.f32(env.skybox_intensity);
                w.f32(env.ibl_intensity);
                for f in env.ambient_color {
                    w.f32(f);
                }
                w.f32(env.ambient_intensity);
            }
            if let Some(anim) = &e.animator {
                w.bytes(anim.clip.as_bytes());
                w.f32(anim.speed);
                w.bool(anim.playing);
                w.bool(anim.looping);
            }
        }
        if with_settings {
            // A bounded, named record keeps the scene payload independent of
            // Rust field order and shares the editor's serialization schema.
            let json = serde_json::to_string(&self.post_process)
                .map_err(|e| Error(format!("encode scene post_process: {e}")))?;
            w.string(&json);
        }
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        ensure(r.bytes(8)? == SCENE_V3_MAGIC, "invalid scene v3 signature")?;
        let version = r.u32()?;
        if !matches!(version, SCENE_LEGACY_VERSION | SCENE_POST_PROCESS_VERSION) {
            return Err(Error(format!(
                "unsupported scene payload version {version}"
            )));
        }
        let name = r.string(256)?;
        let count = r.u32()? as usize;
        ensure(count <= MAX_SCENE_ENTITIES, "too many scene entities")?;
        let mut entities = Vec::with_capacity(count);
        for _ in 0..count {
            let id = r.u32()?;
            let parent_raw = r.u32()?;
            let parent = (parent_raw != 0).then_some(parent_raw);
            let ename = r.string(256)?;
            let transform = Transform {
                translation: [r.f32()?, r.f32()?, r.f32()?],
                rotation: [r.f32()?, r.f32()?, r.f32()?],
                scale: [r.f32()?, r.f32()?, r.f32()?],
            };
            let visible = r.bool()?;
            let flags = r.u8()?;
            let mesh_renderer = if flags & (1 << 0) != 0 {
                let mesh = AssetUid::from_bytes(r.fixed::<16>()?);
                let mcount = r.u32()? as usize;
                ensure(mcount <= MAX_SUBMESHES, "too many material slots")?;
                let mut materials = Vec::with_capacity(mcount);
                for _ in 0..mcount {
                    materials.push(read_opt_uid(&mut r)?);
                }
                let cast_shadow = r.bool()?;
                let receive_shadow = r.bool()?;
                Some(MeshRendererData {
                    mesh,
                    materials,
                    cast_shadow,
                    receive_shadow,
                })
            } else {
                None
            };
            let light = if flags & (1 << 1) != 0 {
                Some(LightData {
                    kind: LightKind::from_u8(r.u8()?)?,
                    color: [r.f32()?, r.f32()?, r.f32()?],
                    intensity: r.f32()?,
                    range: r.f32()?,
                    inner_cone: r.f32()?,
                    outer_cone: r.f32()?,
                    cast_shadow: r.bool()?,
                    shadow_bias: r.f32()?,
                })
            } else {
                None
            };
            let camera = if flags & (1 << 2) != 0 {
                Some(CameraData {
                    pose: CameraPose {
                        eye: [r.f32()?, r.f32()?, r.f32()?],
                        look_at: [r.f32()?, r.f32()?, r.f32()?],
                        fov_y: r.f32()?,
                        near: r.f32()?,
                        far: r.f32()?,
                    },
                    is_main: r.bool()?,
                    exposure: r.f32()?,
                })
            } else {
                None
            };
            let environment = if flags & (1 << 3) != 0 {
                Some(EnvironmentData {
                    ibl: read_opt_uid(&mut r)?,
                    skybox_intensity: r.f32()?,
                    ibl_intensity: r.f32()?,
                    ambient_color: [r.f32()?, r.f32()?, r.f32()?],
                    ambient_intensity: r.f32()?,
                })
            } else {
                None
            };
            let animator = if flags & (1 << 4) != 0 {
                Some(AnimatorData {
                    clip: AssetUid::from_bytes(r.fixed::<16>()?),
                    speed: r.f32()?,
                    playing: r.bool()?,
                    looping: r.bool()?,
                })
            } else {
                None
            };
            entities.push(SceneEntityData {
                id,
                parent,
                name: ename,
                transform,
                visible,
                mesh_renderer,
                light,
                camera,
                environment,
                animator,
            });
        }
        let post_process = if version == SCENE_POST_PROCESS_VERSION {
            serde_json::from_str(&r.string(16 * 1024)?)
                .map_err(|e| Error(format!("decode scene post_process: {e}")))?
        } else {
            PostProcessSettings::default()
        };
        r.done()?;
        let scene = Self {
            name,
            entities,
            post_process,
        };
        scene.validate()?;
        Ok(scene)
    }
}

#[derive(Clone, Debug)]
pub enum CookedAsset {
    Scene(SceneAsset),
    Mesh(MeshAsset),
    Texture(TextureAsset),
    Ibl(IblAsset),
    Material(MaterialAsset),
    ShaderLibrary(ShaderLibrary),
    AnimationClip(AnimationClipAsset),
}

impl CookedAsset {
    pub fn kind(&self) -> ResourceKind {
        match self {
            Self::Scene(_) => ResourceKind::Scene,
            Self::Mesh(_) => ResourceKind::Mesh,
            Self::Texture(_) => ResourceKind::Texture,
            Self::Ibl(_) => ResourceKind::Ibl,
            Self::Material(_) => ResourceKind::Material,
            Self::ShaderLibrary(_) => ResourceKind::ShaderLibrary,
            Self::AnimationClip(_) => ResourceKind::AnimationClip,
        }
    }

    pub fn dependencies(&self) -> Vec<AssetUid> {
        match self {
            Self::Scene(s) => s.dependencies(),
            Self::Mesh(m) => m.dependencies(),
            Self::Material(m) => m.dependencies(),
            Self::Texture(_) | Self::Ibl(_) | Self::ShaderLibrary(_) | Self::AnimationClip(_) => {
                Vec::new()
            }
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        match self {
            Self::Scene(s) => s.encode(),
            Self::Mesh(m) => m.encode(),
            Self::Texture(t) => t.encode(),
            Self::Ibl(i) => i.encode(),
            Self::Material(m) => m.encode(),
            Self::ShaderLibrary(s) => s.encode(),
            Self::AnimationClip(a) => a.encode(),
        }
    }

    pub fn decode(kind: ResourceKind, bytes: &[u8]) -> Result<Self> {
        Ok(match kind {
            ResourceKind::Scene => Self::Scene(SceneAsset::decode(bytes)?),
            ResourceKind::Mesh => Self::Mesh(MeshAsset::decode(bytes)?),
            ResourceKind::Texture => Self::Texture(TextureAsset::decode(bytes)?),
            ResourceKind::Ibl => Self::Ibl(IblAsset::decode(bytes)?),
            ResourceKind::Material => Self::Material(MaterialAsset::decode(bytes)?),
            ResourceKind::ShaderLibrary => Self::ShaderLibrary(ShaderLibrary::decode(bytes)?),
            ResourceKind::AnimationClip => Self::AnimationClip(AnimationClipAsset::decode(bytes)?),
        })
    }
}

fn write_opt_uid(w: &mut Writer, uid: Option<AssetUid>) {
    w.bool(uid.is_some());
    if let Some(u) = uid {
        w.bytes(u.as_bytes());
    }
}

fn read_opt_uid(r: &mut Reader<'_>) -> Result<Option<AssetUid>> {
    if r.bool()? {
        Ok(Some(AssetUid::from_bytes(r.fixed::<16>()?)))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::uid::builtin_uids;

    #[test]
    fn scene_post_process_versioned_payload() {
        // FLXSCN03, version 1, empty name, no entities.
        let legacy = b"FLXSCN03\x01\0\0\0\0\0\0\0\0\0\0\0";
        let mut scene = SceneAsset::decode(legacy).unwrap();
        assert_eq!(scene.encode().unwrap(), legacy);
        assert!(!scene.post_process.enabled());
        // Even a disabled effect's parameters must round-trip.
        scene.post_process.bloom_intensity = 1.35;
        let mut payload = scene.encode().unwrap();
        assert_eq!(&payload[8..12], &2u32.to_le_bytes());
        assert_eq!(SceneAsset::decode(&payload).unwrap(), scene);
        assert!(
            SceneAsset::decode(&payload[..payload.len() - 1])
                .unwrap_err()
                .0
                .contains("truncated")
        );
        payload[8] = 99;
        assert!(
            SceneAsset::decode(&payload)
                .unwrap_err()
                .0
                .contains("unsupported")
        );
    }

    fn sample_cube_tex(size: u32) -> TextureAsset {
        let len = CookedPixelFormat::Rgba16Float
            .layer_byte_len(size, size)
            .unwrap()
            * 6;
        TextureAsset {
            width: size,
            height: size,
            layers: 6,
            dimension: CookedTextureDimension::Cube,
            format: CookedPixelFormat::Rgba16Float,
            sampler: SamplerConfig::default(),
            mips: vec![TextureMip {
                width: size,
                height: size,
                data: vec![0; len],
            }],
        }
    }

    #[test]
    fn all_cooked_asset_formats_roundtrip() {
        let mat_uid = AssetUid::deterministic("test", "/assets/mat/copper");
        let tex_uid = AssetUid::deterministic("test", "/assets/tex/albedo");
        let mesh_uid = AssetUid::deterministic("test", "/assets/models/hero.body");
        let ibl_uid = AssetUid::deterministic("test", "/assets/env/studio");
        let anim_uid = AssetUid::deterministic("test", "/assets/models/hero.idle");

        let mesh = MeshAsset {
            vertices: vec![
                MeshVertex {
                    position: [0.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: [0.0, 0.0],
                },
                MeshVertex {
                    position: [1.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: [1.0, 0.0],
                },
                MeshVertex {
                    position: [0.0, 0.0, 1.0],
                    normal: [0.0, 1.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: [0.0, 1.0],
                },
            ],
            indices: vec![0, 1, 2],
            submeshes: vec![SubMesh {
                name: "tri".into(),
                first_index: 0,
                index_count: 3,
                base_vertex: 0,
                default_material: Some(mat_uid),
                aabb_min: [0.0; 3],
                aabb_max: [1.0, 0.0, 1.0],
            }],
            aabb_min: [0.0; 3],
            aabb_max: [1.0, 0.0, 1.0],
        };
        assert_eq!(MeshAsset::decode(&mesh.encode().unwrap()).unwrap(), mesh);
        assert_eq!(mesh.dependencies(), vec![mat_uid]);

        let bc5_len = CookedPixelFormat::Bc5RgUnorm.layer_byte_len(8, 8).unwrap();
        let bc5_mip1 = CookedPixelFormat::Bc5RgUnorm.layer_byte_len(4, 4).unwrap();
        let tex = TextureAsset {
            width: 8,
            height: 8,
            layers: 1,
            dimension: CookedTextureDimension::D2,
            format: CookedPixelFormat::Bc5RgUnorm,
            sampler: SamplerConfig::default(),
            mips: vec![
                TextureMip {
                    width: 8,
                    height: 8,
                    data: vec![7; bc5_len],
                },
                TextureMip {
                    width: 4,
                    height: 4,
                    data: vec![9; bc5_mip1],
                },
            ],
        };
        assert_eq!(TextureAsset::decode(&tex.encode().unwrap()).unwrap(), tex);

        let ibl = IblAsset {
            skybox: sample_cube_tex(4),
            irradiance: sample_cube_tex(2),
            prefilter: sample_cube_tex(4),
            brdf_lut: TextureAsset {
                width: 4,
                height: 4,
                layers: 1,
                dimension: CookedTextureDimension::D2,
                format: CookedPixelFormat::Rgba16Float,
                sampler: SamplerConfig::default(),
                mips: vec![TextureMip {
                    width: 4,
                    height: 4,
                    data: vec![0; 4 * 4 * 8],
                }],
            },
        };
        assert_eq!(IblAsset::decode(&ibl.encode().unwrap()).unwrap(), ibl);

        let mat = MaterialAsset {
            shader: builtin_uids::lit_shader(),
            base_color_texture: Some(tex_uid),
            ..MaterialAsset::default_pbr()
        };
        assert_eq!(MaterialAsset::decode(&mat.encode().unwrap()).unwrap(), mat);
        assert_eq!(mat.dependencies(), vec![tex_uid]);

        let anim = AnimationClipAsset {
            name: "spin".into(),
            duration: 2.0,
            looping: true,
            tracks: vec![TransformTrack {
                target_node: "Root/Turntable".into(),
                property: TrackProperty::RotationEuler,
                times: vec![0.0, 2.0],
                values: vec![[0.0, 0.0, 0.0, 0.0], [0.0, std::f32::consts::TAU, 0.0, 0.0]],
            }],
        };
        assert_eq!(
            AnimationClipAsset::decode(&anim.encode().unwrap()).unwrap(),
            anim
        );

        let scene = SceneAsset {
            post_process: Default::default(),
            name: "SmallScene".into(),
            entities: vec![
                SceneEntityData {
                    id: 1,
                    parent: None,
                    name: "Root".into(),
                    transform: Transform::default(),
                    visible: true,
                    mesh_renderer: None,
                    light: Some(LightData::default()),
                    camera: Some(CameraData::default()),
                    environment: Some(EnvironmentData {
                        ibl: Some(ibl_uid),
                        ..Default::default()
                    }),
                    animator: Some(AnimatorData {
                        clip: anim_uid,
                        speed: 1.0,
                        playing: true,
                        looping: true,
                    }),
                },
                SceneEntityData {
                    id: 2,
                    parent: Some(1),
                    name: "Hero".into(),
                    transform: Transform {
                        translation: [0.0, 1.0, 0.0],
                        ..Default::default()
                    },
                    visible: true,
                    mesh_renderer: Some(MeshRendererData {
                        mesh: mesh_uid,
                        materials: vec![Some(mat_uid)],
                        cast_shadow: true,
                        receive_shadow: true,
                    }),
                    light: None,
                    camera: None,
                    environment: None,
                    animator: None,
                },
            ],
        };
        assert_eq!(SceneAsset::decode(&scene.encode().unwrap()).unwrap(), scene);
        assert_eq!(scene.dependencies().len(), 4);
    }
}
