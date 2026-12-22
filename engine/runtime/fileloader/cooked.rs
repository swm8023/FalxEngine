use super::shader::ShaderLibrary;
use super::uid::{AssetUid, ResourceKind};
pub use super::ui_asset::{
    BootManifest, FONT_MAGIC, FontAsset, SCRIPT_MAGIC, SceneGameplayData, ScriptAsset,
    UI_LAYOUT_MAGIC, UiAlignItems, UiBorderDef, UiDisplay, UiFlexDirection, UiFlexWrap,
    UiImageDef, UiImageScaleMode, UiJustifyContent, UiLayoutAsset, UiNodeDef, UiOutlineDef,
    UiOverflowAxis, UiPositionType, UiRectDef, UiStyleDef, UiTextAlign, UiTextDef, UiVal,
    UiWidgetDef,
};
use crate::foundation::{
    CameraPose, Error, Result, Transform,
    binary::{Reader, Writer},
    ensure,
};
use crate::render::{LightingPath, PostProcessSettings};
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
const SCENE_LIGHTING_VERSION: u32 = 3;
const SCENE_AREA_VERSION: u32 = 4;
const SCENE_LAYER_MASK_VERSION: u32 = 5;
const SCENE_LIGHTING_PATH_VERSION: u32 = 6;
const SCENE_GAMEPLAY_VERSION: u32 = 7;
pub const DEFAULT_RENDER_LAYER_MASK: u32 = 1;
const MESH_LIGHTMAP_VERSION: u32 = 2;
const MATERIAL_SURFACE_VERSION: u32 = 2;
const MATERIAL_LAYER_VERSION: u32 = 3;
const MATERIAL_DETAIL_VERSION: u32 = 4;
const MATERIAL_TRANSMISSION_VERSION: u32 = 5;
const MATERIAL_LENS_VERSION: u32 = 6;
const MATERIAL_PBR_VERSION: u32 = 7;
const MESH_RIG_VERSION: u32 = 4;
const MESH_COLOR_VERSION: u32 = 3;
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
    pub lightmap_uv: [f32; 2],
    pub color: [f32; 4],
    pub extra_uv: [f32; 4],
}

impl MeshVertex {
    pub const STRIDE: usize = 88;

    pub fn write_bytes(&self, out: &mut Vec<u8>) {
        for v in self
            .position
            .into_iter()
            .chain(self.normal)
            .chain(self.tangent)
            .chain(self.uv)
            .chain(self.lightmap_uv)
            .chain(self.color)
            .chain(self.extra_uv)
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
    pub binding: Option<Box<crate::rig::Binding>>,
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
            self.vertices.iter().all(|v| {
                v.lightmap_uv
                    .into_iter()
                    .chain(v.extra_uv)
                    .chain(v.color)
                    .all(f32::is_finite)
            }),
            "invalid vertex color or UV",
        )?;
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
        let colors = self.binding.is_some()
            || self
                .vertices
                .iter()
                .any(|v| v.color != [1.; 4] || v.extra_uv != [0.; 4]);
        let lightmap = colors || self.vertices.iter().any(|v| v.lightmap_uv != [0.; 2]);
        w.u32(if self.binding.is_some() {
            MESH_RIG_VERSION
        } else if colors {
            MESH_COLOR_VERSION
        } else if lightmap {
            MESH_LIGHTMAP_VERSION
        } else {
            COOKED_FORMAT_VERSION
        });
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
            if lightmap {
                for f in v.lightmap_uv {
                    w.f32(f);
                }
            }
            if colors {
                for f in v.color.into_iter().chain(v.extra_uv) {
                    w.f32(f);
                }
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
        if let Some(binding) = &self.binding {
            let rig = serde_json::to_vec(&binding.rig).map_err(|e| Error(e.to_string()))?;
            w.u32(rig.len() as u32);
            w.bytes(&rig);
            w.u32(binding.weights.len() as u32);
            for v in &binding.weights {
                for j in v.joints {
                    w.u32(j);
                }
                for x in v.weights {
                    w.f32(x);
                }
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
        let version = r.u32()?;
        ensure(
            matches!(
                version,
                COOKED_FORMAT_VERSION
                    | MESH_LIGHTMAP_VERSION
                    | MESH_COLOR_VERSION
                    | MESH_RIG_VERSION
            ),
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
                lightmap_uv: if version >= MESH_LIGHTMAP_VERSION {
                    [r.f32()?, r.f32()?]
                } else {
                    [0.; 2]
                },
                color: if version >= MESH_COLOR_VERSION {
                    [r.f32()?, r.f32()?, r.f32()?, r.f32()?]
                } else {
                    [1.; 4]
                },
                extra_uv: if version >= MESH_COLOR_VERSION {
                    [r.f32()?, r.f32()?, r.f32()?, r.f32()?]
                } else {
                    [0.; 4]
                },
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
        let binding = if version == MESH_RIG_VERSION {
            let len = r.u32()? as usize;
            let rig: crate::rig::Rig =
                serde_json::from_slice(r.bytes(len)?).map_err(|e| Error(e.to_string()))?;
            rig.order()?;
            let count = r.u32()? as usize;
            ensure(
                count == 0 || (!vertices.is_empty() && count.is_multiple_of(vertices.len()) && count <= bytes.len() / 32),
                "skin weights count mismatch",
            )?;
            let mut weights = Vec::with_capacity(count);
            for _ in 0..count {
                weights.push(crate::rig::Weights {
                    joints: [r.u32()?, r.u32()?, r.u32()?, r.u32()?],
                    weights: [r.f32()?, r.f32()?, r.f32()?, r.f32()?],
                });
            }
            Some(Box::new(crate::rig::Binding { rig, weights }))
        } else {
            None
        };
        r.done()?;
        let mesh = Self {
            binding,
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

#[derive(Clone, Copy, Debug)]
pub struct TextureMipRef<'a> {
    pub width: u32,
    pub height: u32,
    pub data: &'a [u8],
}

#[derive(Clone, Debug)]
pub struct TextureAssetRef<'a> {
    pub width: u32,
    pub height: u32,
    pub layers: u32,
    pub dimension: CookedTextureDimension,
    pub format: CookedPixelFormat,
    pub sampler: SamplerConfig,
    pub mips: Vec<TextureMipRef<'a>>,
}

impl<'a> TextureAssetRef<'a> {
    pub fn validate(&self) -> Result<()> {
        ensure(
            self.width > 0 && self.height > 0 && self.width <= 8192 && self.height <= 8192,
            "invalid texture dimensions",
        )?;
        match self.dimension {
            CookedTextureDimension::D2 => ensure(self.layers == 1, "2D texture must have 1 layer")?,
            CookedTextureDimension::Cube => {
                ensure(self.layers == 6, "cubemap must have 6 layers")?;
                ensure(self.width == self.height, "cubemap faces must be square")?;
            }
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

    /// Zero-copy parser for uncompressed `FLXTEX01` payloads, borrowing mip slices directly from `bytes`.
    pub fn decode(bytes: &'a [u8]) -> Result<Self> {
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
            let data = r.bytes(len)?;
            mips.push(TextureMipRef {
                width: mw,
                height: mh,
                data,
            });
        }
        r.done()?;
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
}

impl TextureAsset {
    pub fn as_borrowed(&self) -> TextureAssetRef<'_> {
        TextureAssetRef {
            width: self.width,
            height: self.height,
            layers: self.layers,
            dimension: self.dimension,
            format: self.format,
            sampler: self.sampler,
            mips: self
                .mips
                .iter()
                .map(|m| TextureMipRef {
                    width: m.width,
                    height: m.height,
                    data: &m.data,
                })
                .collect(),
        }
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
    Blend = 2,
    Additive = 3,
}

impl AlphaMode {
    fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Opaque),
            1 => Ok(Self::Mask),
            2 => Ok(Self::Blend),
            3 => Ok(Self::Additive),
            _ => Err(Error("invalid alpha mode".into())),
        }
    }
}

/// Row-major atlas of equally sized emission frames. The shader blends
/// consecutive cells in linear light and wraps the final cell to the first.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmissiveAnimation {
    pub columns: u32,
    pub rows: u32,
    pub fps: f32,
}

/// Tiled high-frequency layer. The linear texture stores signed slopes in
/// RG and signed surface contrast in B, all with 128 as the neutral value.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetailLayer {
    pub texture: AssetUid,
    pub tiling: f32,
    pub albedo: f32,
    pub normal: f32,
    pub roughness: f32,
}

impl DetailLayer {
    pub fn parameters(self) -> [f32; 4] {
        [self.tiling, self.albedo, self.normal, self.roughness]
    }

    pub fn validate(&self) -> Result<()> {
        ensure(
            !self.texture.is_nil()
                && (0.001..=1024.).contains(&self.tiling)
                && (0.0..=2.0).contains(&self.albedo)
                && (0.0..=4.0).contains(&self.normal)
                && (-1.0..=1.0).contains(&self.roughness),
            "invalid material detail layer",
        )
    }
}

/// Dielectric sheet or symmetric biconvex lens. Distances are in world metres. Base colour
/// is the transmitted fraction of white light at the attenuation distance.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transmission {
    pub amount: f32,
    pub ior: f32,
    pub thickness: f32,
    pub attenuation_distance: f32,
    /// Curvature radius of both optical faces. Local Z is the optical axis.
    /// Zero selects the thin sheet approximation.
    #[serde(default)]
    pub lens_radius: f32,
    /// Difference between the blue and red indices of refraction.
    #[serde(default)]
    pub dispersion: f32,
}

impl Transmission {
    pub fn parameters(self) -> [f32; 4] {
        [
            self.amount,
            self.ior,
            self.thickness,
            self.attenuation_distance,
        ]
    }

    fn validate(self, mode: AlphaMode) -> Result<()> {
        ensure(
            mode == AlphaMode::Blend
                && (0.0..=1.0).contains(&self.amount)
                && (1.0..=3.0).contains(&self.ior)
                && (0.0..=100.).contains(&self.thickness)
                && (0.0001..=10000.).contains(&self.attenuation_distance)
                && (0.0..=1000.).contains(&self.lens_radius)
                && (0.0..=0.2).contains(&self.dispersion)
                && (self.lens_radius == 0.
                    || (self.thickness > 0. && self.thickness <= 2. * self.lens_radius)),
            "transmission requires alpha blending, a valid refractive index and distances in metres",
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MaterialAsset {
    pub pbr: Option<Box<super::pbr::PbrFeatures>>,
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
    /// Scale then translate UV0, shared by all maps including cutouts.
    pub uv_transform: [f32; 4],
    /// Grazing reflection of fibrous surfaces.
    pub sheen: f32,
    /// Diffuse backlighting through thin surfaces such as leaves.
    pub translucency: f32,
    pub clearcoat: f32,
    pub coat_roughness: f32,
    pub emissive_animation: Option<EmissiveAnimation>,
    pub detail: Option<DetailLayer>,
    pub transmission: Option<Transmission>,
    pub base_color_texture: Option<AssetUid>,
    pub normal_texture: Option<AssetUid>,
    pub metallic_roughness_texture: Option<AssetUid>,
    pub occlusion_texture: Option<AssetUid>,
    pub emissive_texture: Option<AssetUid>,
}

impl MaterialAsset {
    pub const IDENTITY_UV: [f32; 4] = [1., 1., 0., 0.];

    pub fn default_pbr() -> Self {
        Self {
            pbr: None,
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
            uv_transform: Self::IDENTITY_UV,
            sheen: 0.,
            translucency: 0.,
            clearcoat: 0.,
            coat_roughness: 0.22,
            emissive_animation: None,
            detail: None,
            transmission: None,
            base_color_texture: None,
            normal_texture: None,
            metallic_roughness_texture: None,
            occlusion_texture: None,
            emissive_texture: None,
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure(!self.shader.is_nil(), "material shader uid is nil")?;
        if let Some(layer) = self.detail {
            layer.validate()?;
        }
        if let Some(layer) = self.transmission {
            layer.validate(self.alpha_mode)?;
        }
        if let Some(p) = &self.pbr {
            p.validate()?;
        }
        if let Some(a) = self.emissive_animation {
            ensure(
                (1..=256).contains(&a.columns)
                    && (1..=256).contains(&a.rows)
                    && (0.0..=240.0).contains(&a.fps),
                "invalid emissive atlas",
            )?;
        }
        ensure(
            self.uv_transform
                .into_iter()
                .all(|x| x.is_finite() && x.abs() <= 65536.),
            "invalid UV transform",
        )?;
        ensure(
            self.base_color
                .into_iter()
                .chain([
                    self.metallic,
                    self.roughness,
                    self.occlusion_strength,
                    self.sheen,
                    self.translucency,
                    self.clearcoat,
                    self.coat_roughness,
                ])
                .all(|v| v.is_finite() && (0.0..=1.0).contains(&v)),
            "material scalar/color parameter out of [0, 1]",
        )?;
        ensure(
            self.emissive_factor
                .into_iter()
                .chain([self.alpha_cutoff])
                .all(|v| v.is_finite() && v >= 0.0)
                && self.normal_scale.is_finite(),
            "expected non-negative emissive and alpha cutoff and finite normal scale",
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
            self.detail.map(|d| d.texture),
        ]
        .into_iter()
        .flatten()
        {
            if !uid.is_nil() {
                deps.insert(uid);
            }
        }
        if let Some(p) = &self.pbr {
            deps.extend(p.maps.values().filter_map(|m| m.texture));
        }
        deps.into_iter().collect()
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut w = Writer::default();
        w.bytes(MATERIAL_MAGIC);
        let pbr = self.pbr.is_some();
        let layered = pbr
            || self.transmission.is_some()
            || self.detail.is_some()
            || self.clearcoat != 0.
            || self.coat_roughness != 0.22
            || self.emissive_animation.is_some();
        let extended = layered
            || self.uv_transform != Self::IDENTITY_UV
            || self.sheen != 0.
            || self.translucency != 0.
            || matches!(self.alpha_mode, AlphaMode::Blend | AlphaMode::Additive);
        let optical = self
            .transmission
            .is_some_and(|t| t.lens_radius > 0. || t.dispersion > 0.);
        w.u32(if pbr {
            MATERIAL_PBR_VERSION
        } else if optical {
            MATERIAL_LENS_VERSION
        } else if self.transmission.is_some() {
            MATERIAL_TRANSMISSION_VERSION
        } else if self.detail.is_some() {
            MATERIAL_DETAIL_VERSION
        } else if layered {
            MATERIAL_LAYER_VERSION
        } else if extended {
            MATERIAL_SURFACE_VERSION
        } else {
            COOKED_FORMAT_VERSION
        });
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
        if extended {
            for x in self
                .uv_transform
                .into_iter()
                .chain([self.sheen, self.translucency])
            {
                w.f32(x);
            }
        }
        if layered {
            w.f32(self.clearcoat);
            w.f32(self.coat_roughness);
            w.bool(self.emissive_animation.is_some());
            if let Some(a) = self.emissive_animation {
                w.u32(a.columns);
                w.u32(a.rows);
                w.f32(a.fps);
            }
        }
        if pbr {
            w.bool(self.transmission.is_some());
        }
        if let Some(t) = self.transmission {
            for p in t.parameters() {
                w.f32(p);
            }
            if pbr || optical {
                w.f32(t.lens_radius);
                w.f32(t.dispersion);
            }
        }
        if pbr || self.transmission.is_some() {
            w.bool(self.detail.is_some());
        }
        if let Some(d) = self.detail {
            w.bytes(d.texture.as_bytes());
            for p in d.parameters() {
                w.f32(p);
            }
        }
        if let Some(p) = &self.pbr {
            w.string(&serde_json::to_string(p).map_err(|e| Error(e.to_string()))?);
        }
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        ensure(r.bytes(8)? == MATERIAL_MAGIC, "invalid material signature")?;
        let version = r.u32()?;
        ensure(
            matches!(
                version,
                COOKED_FORMAT_VERSION
                    | MATERIAL_SURFACE_VERSION
                    | MATERIAL_LAYER_VERSION
                    | MATERIAL_DETAIL_VERSION
                    | MATERIAL_TRANSMISSION_VERSION
                    | MATERIAL_LENS_VERSION
                    | MATERIAL_PBR_VERSION
            ),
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
        let (uv_transform, sheen, translucency) = if version >= MATERIAL_SURFACE_VERSION {
            ([r.f32()?, r.f32()?, r.f32()?, r.f32()?], r.f32()?, r.f32()?)
        } else {
            ensure(
                matches!(alpha_mode, AlphaMode::Opaque | AlphaMode::Mask),
                "invalid legacy alpha mode",
            )?;
            (Self::IDENTITY_UV, 0., 0.)
        };
        let (clearcoat, coat_roughness, emissive_animation) = if version >= MATERIAL_LAYER_VERSION {
            (
                r.f32()?,
                r.f32()?,
                if r.bool()? {
                    Some(EmissiveAnimation {
                        columns: r.u32()?,
                        rows: r.u32()?,
                        fps: r.f32()?,
                    })
                } else {
                    None
                },
            )
        } else {
            (0., 0.22, None)
        };
        let pbr_version = version == MATERIAL_PBR_VERSION;
        let transmission =
            if version >= MATERIAL_TRANSMISSION_VERSION && (!pbr_version || r.bool()?) {
                Some(Transmission {
                    amount: r.f32()?,
                    ior: r.f32()?,
                    thickness: r.f32()?,
                    attenuation_distance: r.f32()?,
                    lens_radius: if version >= MATERIAL_LENS_VERSION {
                        r.f32()?
                    } else {
                        0.
                    },
                    dispersion: if version >= MATERIAL_LENS_VERSION {
                        r.f32()?
                    } else {
                        0.
                    },
                })
            } else {
                None
            };
        let detail = if version == MATERIAL_DETAIL_VERSION
            || ((pbr_version || transmission.is_some()) && r.bool()?)
        {
            Some(DetailLayer {
                texture: AssetUid::from_bytes(r.fixed::<16>()?),
                tiling: r.f32()?,
                albedo: r.f32()?,
                normal: r.f32()?,
                roughness: r.f32()?,
            })
        } else {
            None
        };
        let pbr = if pbr_version {
            Some(
                serde_json::from_str(&r.string(65536)?)
                    .map_err(|e| Error(format!("invalid PBR data: {e}")))?,
            )
        } else {
            None
        };
        r.done()?;
        let mat = Self {
            pbr,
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
            uv_transform,
            sheen,
            translucency,
            clearcoat,
            coat_roughness,
            emissive_animation,
            detail,
            transmission,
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
    pub node_index: Option<u32>,
    pub interpolation: crate::rig::Interpolation,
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
                !t.times.is_empty()
                    && t.times.len()
                        * if t.interpolation == crate::rig::Interpolation::Cubic {
                            3
                        } else {
                            1
                        }
                        == t.values.len()
                    && t.values.iter().flatten().all(|v| v.is_finite()),
                "animation track keyframe mismatch",
            )?;
            ensure(
                t.times.iter().all(|x| x.is_finite())
                    && t.times.windows(2).all(|w| {
                        if t.node_index.is_some() {
                            w[0] < w[1]
                        } else {
                            w[0] <= w[1]
                        }
                    }),
                "animation keyframe times must be monotonic",
            )?;
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut w = Writer::default();
        w.bytes(ANIMATION_MAGIC);
        let indexed = self
            .tracks
            .iter()
            .any(|t| t.node_index.is_some() || t.interpolation != Default::default());
        w.u32(if indexed { 2 } else { COOKED_FORMAT_VERSION });
        w.string(&self.name);
        w.f32(self.duration);
        w.bool(self.looping);
        w.u32(self.tracks.len() as u32);
        for t in &self.tracks {
            w.string(&t.target_node);
            if indexed {
                w.u32(t.node_index.unwrap_or(u32::MAX));
                w.u8(t.interpolation as u8);
            }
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
        let version = r.u32()?;
        ensure(
            matches!(version, COOKED_FORMAT_VERSION | 2),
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
            use crate::rig::Interpolation;
            let (node_index, interpolation) = if version == 2 {
                let id = r.u32()?;
                (
                    (id != u32::MAX).then_some(id),
                    match r.u8()? {
                        0 => Interpolation::Linear,
                        1 => Interpolation::Step,
                        2 => Interpolation::Cubic,
                        _ => return Err(Error("invalid interpolation".into())),
                    },
                )
            } else {
                (None, Interpolation::Linear)
            };
            let property = TrackProperty::from_u8(r.u8()?)?;
            let kcount = r.u32()? as usize;
            ensure(kcount > 0 && kcount <= 100_000, "invalid keyframe count")?;
            let mut times = Vec::with_capacity(kcount);
            for _ in 0..kcount {
                times.push(r.f32()?);
            }
            let kcount = if interpolation == Interpolation::Cubic {
                kcount * 3
            } else {
                kcount
            };
            let mut values = Vec::with_capacity(kcount);
            for _ in 0..kcount {
                values.push([r.f32()?, r.f32()?, r.f32()?, r.f32()?]);
            }
            tracks.push(TransformTrack {
                node_index,
                interpolation,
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
    Rect = 3,
}

impl LightKind {
    fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Directional),
            1 => Ok(Self::Point),
            2 => Ok(Self::Spot),
            3 => Ok(Self::Rect),
            _ => Err(Error("invalid light kind".into())),
        }
    }
}

/// Baked, diffuse irradiance divided by pi. Atlas RGB stores sqrt(E/scale),
/// independent of the surface albedo. UV1 selects the per-instance chart.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lightmap {
    pub texture: AssetUid,
    pub uv_transform: [f32; 4],
    pub scale: f32,
    /// Column-major world transform at bake time, for moved-object fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baked_model: Option<[f32; 16]>,
}

impl Lightmap {
    pub fn validate(&self) -> Result<()> {
        let [x, y, u, v] = self.uv_transform;
        ensure(
            !self.texture.is_nil()
                && x > 0.
                && y > 0.
                && u >= 0.
                && v >= 0.
                && u + x <= 1.00001
                && v + y <= 1.00001
                && (0.0..=65504.).contains(&self.scale)
                && self
                    .baked_model
                    .is_none_or(|m| m.into_iter().all(f32::is_finite)),
            "invalid lightmap",
        )
    }

    fn write(&self, w: &mut Writer) {
        w.bytes(self.texture.as_bytes());
        for f in self.uv_transform {
            w.f32(f);
        }
        w.f32(self.scale);
        w.bool(self.baked_model.is_some());
        if let Some(model) = self.baked_model {
            for f in model {
                w.f32(f);
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let texture = AssetUid::from_bytes(r.fixed::<16>()?);
        let uv_transform = [r.f32()?, r.f32()?, r.f32()?, r.f32()?];
        let scale = r.f32()?;
        let baked_model = if r.bool()? {
            let mut model = [0.; 16];
            for f in &mut model {
                *f = r.f32()?;
            }
            Some(model)
        } else {
            None
        };
        Ok(Self {
            texture,
            uv_transform,
            scale,
            baked_model,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeshRendererData {
    pub mesh: AssetUid,
    pub materials: Vec<Option<AssetUid>>,
    pub cast_shadow: bool,
    pub receive_shadow: bool,
    pub lightmap: Option<Lightmap>,
    /// Local plane (normal.xyz, signed offset). Only coplanar fragments receive the reflection.
    pub reflection_plane: Option<[f32; 4]>,
    pub render_layer_mask: u32,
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
    /// Point/spot emitter radius in metres. For a directional light this
    /// is the tangent of its angular half-width (radius at a distance of 1 m).
    pub source_radius: f32,
    /// Width and height of a local XY emitter, facing local -Z.
    pub rect_size: [f32; 2],
    /// Fraction of direct diffuse already present in a valid static bake.
    pub baked_diffuse: f32,
    /// Peak amplitude of deterministic temporal intensity modulation.
    pub flicker: f32,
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
            source_radius: 0.,
            rect_size: [1., 1.],
            baked_diffuse: 0.,
            flicker: 0.,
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

/// Parallax-correct a finite interior IBL. The capture need not lie at
/// the centre of its proxy volume. All three positions are in world space.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReflectionProbe {
    pub position: [f32; 3],
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl ReflectionProbe {
    pub fn validate(&self) -> Result<()> {
        ensure(
            (0..3).all(|i| {
                self.min[i].is_finite()
                    && self.max[i].is_finite()
                    && self.min[i] < self.position[i]
                    && self.position[i] < self.max[i]
            }),
            "invalid reflection probe bounds or capture position",
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnvironmentData {
    pub ibl: Option<AssetUid>,
    pub skybox_intensity: f32,
    pub ibl_intensity: f32,
    pub ambient_color: [f32; 3],
    pub ambient_intensity: f32,
    pub probe: Option<ReflectionProbe>,
}

impl Default for EnvironmentData {
    fn default() -> Self {
        Self {
            ibl: None,
            skybox_intensity: 1.0,
            ibl_intensity: 1.0,
            ambient_color: [0.15, 0.18, 0.24],
            ambient_intensity: 0.25,
            probe: None,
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
    pub lighting_path: LightingPath,
    pub post_process: PostProcessSettings,
    pub gameplay: SceneGameplayData,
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
            if let Some(probe) = e.environment.and_then(|e| e.probe) {
                probe.validate()?;
            }
            if let Some(map) = e.mesh_renderer.as_ref().and_then(|m| m.lightmap) {
                map.validate()?;
            }
            if let Some([x, y, z, d]) = e.mesh_renderer.as_ref().and_then(|m| m.reflection_plane) {
                ensure(
                    d.is_finite() && (x * x + y * y + z * z - 1.0).abs() < 0.001,
                    "reflection plane needs a unit normal and a finite offset",
                )?;
            }
            if let Some(light) = &e.light {
                ensure(
                    light.intensity.is_finite()
                        && light.intensity >= 0.0
                        && light.range.is_finite()
                        && light.range > 0.0
                        && (0.0..=10000.).contains(&light.source_radius)
                        && light
                            .rect_size
                            .into_iter()
                            .all(|v| (0.001..=10000.).contains(&v))
                        && (0.0..=1.0).contains(&light.baked_diffuse)
                        && (0.0..=1.0).contains(&light.flicker),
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
        if let Some(gm) = self.gameplay.game_mode
            && !gm.is_nil()
        {
            deps.insert(gm);
        }
        if let Some(ui) = self.gameplay.initial_ui
            && !ui.is_nil()
        {
            deps.insert(ui);
        }
        for e in &self.entities {
            if let Some(mr) = &e.mesh_renderer {
                if let Some(map) = mr.lightmap {
                    deps.insert(map.texture);
                }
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
        let with_gameplay = !self.gameplay.is_empty();
        let with_lighting_path = with_gameplay || self.lighting_path != LightingPath::Deferred;
        let with_layer_mask = self.entities.iter().any(|e| {
            e.mesh_renderer
                .as_ref()
                .is_some_and(|m| m.render_layer_mask != DEFAULT_RENDER_LAYER_MASK)
        });
        let with_area = with_lighting_path
            || with_layer_mask
            || self.entities.iter().any(|e| {
                e.mesh_renderer
                    .as_ref()
                    .is_some_and(|m| m.reflection_plane.is_some())
                    || e.light.is_some_and(|l| {
                        l.kind == LightKind::Rect
                            || l.rect_size != [1., 1.]
                            || l.baked_diffuse != 0.
                            || l.flicker != 0.
                    })
            });
        let with_lighting = with_area
            || self.entities.iter().any(|e| {
                e.light.is_some_and(|l| l.source_radius != 0.)
                    || e.environment.is_some_and(|env| env.probe.is_some())
                    || e.mesh_renderer
                        .as_ref()
                        .is_some_and(|m| m.lightmap.is_some())
            });
        let with_settings = with_lighting || self.post_process != PostProcessSettings::default();
        w.u32(if with_gameplay {
            SCENE_GAMEPLAY_VERSION
        } else if with_lighting_path {
            SCENE_LIGHTING_PATH_VERSION
        } else if with_layer_mask {
            SCENE_LAYER_MASK_VERSION
        } else if with_area {
            SCENE_AREA_VERSION
        } else if with_lighting {
            SCENE_LIGHTING_VERSION
        } else if with_settings {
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
            if e.mesh_renderer
                .as_ref()
                .is_some_and(|m| m.lightmap.is_some())
            {
                flags |= 1 << 5;
            }
            if e.mesh_renderer
                .as_ref()
                .is_some_and(|m| m.reflection_plane.is_some())
            {
                flags |= 1 << 6;
            }
            if e.mesh_renderer
                .as_ref()
                .is_some_and(|m| m.render_layer_mask != DEFAULT_RENDER_LAYER_MASK)
            {
                flags |= 1 << 7;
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
                if let Some(map) = &mr.lightmap {
                    map.write(&mut w);
                }
                if let Some(plane) = mr.reflection_plane {
                    for f in plane {
                        w.f32(f);
                    }
                }
                if mr.render_layer_mask != DEFAULT_RENDER_LAYER_MASK {
                    w.u32(mr.render_layer_mask);
                }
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
                if with_lighting {
                    w.f32(l.source_radius);
                }
                if with_area {
                    for f in [l.rect_size[0], l.rect_size[1], l.baked_diffuse, l.flicker] {
                        w.f32(f);
                    }
                }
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
                if with_lighting {
                    w.bool(env.probe.is_some());
                    if let Some(probe) = env.probe {
                        for f in probe.position.into_iter().chain(probe.min).chain(probe.max) {
                            w.f32(f);
                        }
                    }
                }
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
        if with_lighting_path {
            w.string(self.lighting_path.as_str());
        }
        if with_gameplay {
            write_opt_uid(&mut w, self.gameplay.game_mode);
            write_opt_uid(&mut w, self.gameplay.initial_ui);
        }
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        ensure(r.bytes(8)? == SCENE_V3_MAGIC, "invalid scene v3 signature")?;
        let version = r.u32()?;
        if !matches!(
            version,
            SCENE_LEGACY_VERSION
                | SCENE_POST_PROCESS_VERSION
                | SCENE_LIGHTING_VERSION
                | SCENE_AREA_VERSION
                | SCENE_LAYER_MASK_VERSION
                | SCENE_LIGHTING_PATH_VERSION
                | SCENE_GAMEPLAY_VERSION
        ) {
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
            ensure(flags & 0x80 == 0, "unsupported scene component")?;
            let has_layer_mask = flags & (1 << 7) != 0;
            ensure(
                !has_layer_mask || (version >= SCENE_LAYER_MASK_VERSION && flags & 1 != 0),
                "unsupported render layer mask",
            )?;
            let has_plane = flags & (1 << 6) != 0;
            ensure(
                !has_plane || (version >= SCENE_AREA_VERSION && flags & 1 != 0),
                "unsupported reflection plane",
            )?;
            let has_lightmap = flags & (1 << 5) != 0;
            ensure(
                !has_lightmap || (version >= SCENE_LIGHTING_VERSION && flags & 1 != 0),
                "unsupported lightmap component",
            )?;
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
                    lightmap: if has_lightmap {
                        Some(Lightmap::read(&mut r)?)
                    } else {
                        None
                    },
                    reflection_plane: if has_plane {
                        Some([r.f32()?, r.f32()?, r.f32()?, r.f32()?])
                    } else {
                        None
                    },
                    render_layer_mask: if has_layer_mask {
                        r.u32()?
                    } else {
                        DEFAULT_RENDER_LAYER_MASK
                    },
                })
            } else {
                None
            };
            let light = if flags & (1 << 1) != 0 {
                Some(LightData {
                    kind: {
                        let kind = LightKind::from_u8(r.u8()?)?;
                        ensure(
                            version >= SCENE_AREA_VERSION || kind != LightKind::Rect,
                            "invalid legacy light kind",
                        )?;
                        kind
                    },
                    color: [r.f32()?, r.f32()?, r.f32()?],
                    intensity: r.f32()?,
                    range: r.f32()?,
                    inner_cone: r.f32()?,
                    outer_cone: r.f32()?,
                    cast_shadow: r.bool()?,
                    shadow_bias: r.f32()?,
                    source_radius: if version >= SCENE_LIGHTING_VERSION {
                        r.f32()?
                    } else {
                        0.
                    },
                    rect_size: if version >= SCENE_AREA_VERSION {
                        [r.f32()?, r.f32()?]
                    } else {
                        [1., 1.]
                    },
                    baked_diffuse: if version >= SCENE_AREA_VERSION {
                        r.f32()?
                    } else {
                        0.
                    },
                    flicker: if version >= SCENE_AREA_VERSION {
                        r.f32()?
                    } else {
                        0.
                    },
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
                    probe: if version >= SCENE_LIGHTING_VERSION && r.bool()? {
                        Some(ReflectionProbe {
                            position: [r.f32()?, r.f32()?, r.f32()?],
                            min: [r.f32()?, r.f32()?, r.f32()?],
                            max: [r.f32()?, r.f32()?, r.f32()?],
                        })
                    } else {
                        None
                    },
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
        let post_process = if version >= SCENE_POST_PROCESS_VERSION {
            serde_json::from_str(&r.string(16 * 1024)?)
                .map_err(|e| Error(format!("decode scene post_process: {e}")))?
        } else {
            PostProcessSettings::default()
        };
        let lighting_path = if version >= SCENE_LIGHTING_PATH_VERSION {
            LightingPath::parse(&r.string(64)?)?
        } else {
            LightingPath::Deferred
        };
        let gameplay = if version >= SCENE_GAMEPLAY_VERSION {
            SceneGameplayData {
                game_mode: read_opt_uid(&mut r)?,
                initial_ui: read_opt_uid(&mut r)?,
            }
        } else {
            SceneGameplayData::default()
        };
        r.done()?;
        let scene = Self {
            lighting_path,
            gameplay,
            name,
            entities,
            post_process,
        };
        scene.validate()?;
        Ok(scene)
    }
}

pub const FCOOK_ZSTD_MAGIC: &[u8; 8] = b"FLXZ0001";
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
const MAX_ZSTD_PREALLOC: usize = 256 * 1024 * 1024;

/// Returns `true` when `bytes` begins with an RFC 8878 standard zstd frame header.
pub fn is_zstd_frame(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[..4] == ZSTD_MAGIC
}

/// Returns `true` when `bytes` begins with Falx's `FLXZ0001` zstd envelope or a raw zstd frame.
pub fn is_zstd_fcook(bytes: &[u8]) -> bool {
    (bytes.len() >= 16 && &bytes[..8] == FCOOK_ZSTD_MAGIC) || is_zstd_frame(bytes)
}

/// Transparently decompresses a Falx `FLXZ0001`-wrapped or raw RFC 8878 zstd `.fcook` payload
/// using pure-Rust `ruzstd`, or borrows the slice untouched when already uncompressed.
pub fn decompress_fcook_if_zstd(bytes: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>> {
    let (zstd_slice, initial_cap) = if bytes.len() >= 16 && &bytes[..8] == FCOOK_ZSTD_MAGIC {
        let len_bytes: [u8; 8] = bytes[8..16].try_into().unwrap();
        let expected = usize::try_from(u64::from_le_bytes(len_bytes))
            .unwrap_or(MAX_ZSTD_PREALLOC)
            .min(MAX_ZSTD_PREALLOC);
        (&bytes[16..], expected)
    } else if is_zstd_frame(bytes) {
        (
            bytes,
            bytes.len().saturating_mul(2).min(MAX_ZSTD_PREALLOC),
        )
    } else {
        return Ok(std::borrow::Cow::Borrowed(bytes));
    };
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(zstd_slice)
        .map_err(|e| Error(format!("invalid zstd fcook header: {e}")))?;
    let mut out = Vec::with_capacity(initial_cap);
    std::io::Read::read_to_end(&mut decoder, &mut out)
        .map_err(|e| Error(format!("zstd decompress fcook failed: {e}")))?;
    Ok(std::borrow::Cow::Owned(out))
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
    UiLayout(UiLayoutAsset),
    Script(ScriptAsset),
    Font(FontAsset),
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
            Self::UiLayout(_) => ResourceKind::UiLayout,
            Self::Script(_) => ResourceKind::Script,
            Self::Font(_) => ResourceKind::Font,
        }
    }

    pub fn dependencies(&self) -> Vec<AssetUid> {
        match self {
            Self::Scene(s) => s.dependencies(),
            Self::Mesh(m) => m.dependencies(),
            Self::Material(m) => m.dependencies(),
            Self::UiLayout(u) => u.dependencies(),
            Self::Texture(_)
            | Self::Ibl(_)
            | Self::ShaderLibrary(_)
            | Self::AnimationClip(_)
            | Self::Script(_)
            | Self::Font(_) => Vec::new(),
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
            Self::UiLayout(u) => u.encode(),
            Self::Script(s) => s.encode(),
            Self::Font(f) => f.encode(),
        }
    }

    pub fn decode(kind: ResourceKind, bytes: &[u8]) -> Result<Self> {
        let raw = decompress_fcook_if_zstd(bytes)?;
        let bytes = raw.as_ref();
        Ok(match kind {
            ResourceKind::Scene => Self::Scene(SceneAsset::decode(bytes)?),
            ResourceKind::Mesh => Self::Mesh(MeshAsset::decode(bytes)?),
            ResourceKind::Texture => Self::Texture(TextureAsset::decode(bytes)?),
            ResourceKind::Ibl => Self::Ibl(IblAsset::decode(bytes)?),
            ResourceKind::Material => Self::Material(MaterialAsset::decode(bytes)?),
            ResourceKind::ShaderLibrary => Self::ShaderLibrary(ShaderLibrary::decode(bytes)?),
            ResourceKind::AnimationClip => Self::AnimationClip(AnimationClipAsset::decode(bytes)?),
            ResourceKind::UiLayout => Self::UiLayout(UiLayoutAsset::decode(bytes)?),
            ResourceKind::Script => Self::Script(ScriptAsset::decode(bytes)?),
            ResourceKind::Font => Self::Font(FontAsset::decode(bytes)?),
        })
    }

    /// Detects the `ResourceKind` of a self-describing `.fcook` payload from its header bytes.
    pub fn detect_kind(bytes: &[u8]) -> Result<ResourceKind> {
        let raw = decompress_fcook_if_zstd(bytes)?;
        Self::detect_kind_uncompressed(raw.as_ref())
    }

    fn detect_kind_uncompressed(bytes: &[u8]) -> Result<ResourceKind> {
        if bytes.len() >= 8 {
            match &bytes[..8] {
                b if b == SCENE_V3_MAGIC => return Ok(ResourceKind::Scene),
                b if b == MESH_MAGIC => return Ok(ResourceKind::Mesh),
                b if b == TEXTURE_MAGIC => return Ok(ResourceKind::Texture),
                b if b == IBL_MAGIC => return Ok(ResourceKind::Ibl),
                b if b == MATERIAL_MAGIC => return Ok(ResourceKind::Material),
                b if b == ANIMATION_MAGIC => return Ok(ResourceKind::AnimationClip),
                b if b == UI_LAYOUT_MAGIC => return Ok(ResourceKind::UiLayout),
                b if b == SCRIPT_MAGIC => return Ok(ResourceKind::Script),
                b if b == FONT_MAGIC => return Ok(ResourceKind::Font),
                _ => {}
            }
        }
        if bytes.first() == Some(&b'[') {
            return Ok(ResourceKind::ShaderLibrary);
        }
        Err(Error("unrecognized cooked asset magic header".into()))
    }

    /// Self-describing decode of any `.fcook` payload (uncompressed or zstd-compressed).
    pub fn decode_auto(bytes: &[u8]) -> Result<Self> {
        let raw = decompress_fcook_if_zstd(bytes)?;
        let bytes = raw.as_ref();
        let kind = Self::detect_kind_uncompressed(bytes)?;
        Self::decode(kind, bytes)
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
    fn decode_auto_identifies_all_cooked_kinds_from_magic_headers() {
        let samples = [
            CookedAsset::Scene(SceneAsset::default()),
            CookedAsset::Material(MaterialAsset::default_pbr()),
            CookedAsset::Mesh(crate::scene::assets::fallback_cube_mesh()),
            CookedAsset::Texture(TextureAsset {
                width: 1,
                height: 1,
                layers: 1,
                dimension: CookedTextureDimension::D2,
                format: CookedPixelFormat::Rgba8UnormSrgb,
                sampler: SamplerConfig::default(),
                mips: vec![TextureMip {
                    width: 1,
                    height: 1,
                    data: vec![255, 255, 255, 255],
                }],
            }),
            CookedAsset::AnimationClip(AnimationClipAsset {
                name: "idle".into(),
                duration: 1.0,
                looping: true,
                tracks: vec![],
            }),
            CookedAsset::ShaderLibrary(ShaderLibrary::default()),
            CookedAsset::UiLayout(UiLayoutAsset {
                name: "Hud".into(),
                default_font: None,
                nodes: vec![UiNodeDef {
                    id: "root".into(),
                    ..Default::default()
                }],
            }),
            CookedAsset::Script(ScriptAsset {
                name: "mode".into(),
                source: "fn on_start(ctx) {}".into(),
            }),
            CookedAsset::Font(FontAsset {
                name: "fallback".into(),
                bytes: vec![0, 1, 0, 0],
            }),
        ];
        for sample in samples {
            let expected_kind = sample.kind();
            let bytes = sample.encode().unwrap();
            let decoded = CookedAsset::decode_auto(&bytes).unwrap();
            assert_eq!(decoded.kind(), expected_kind);
        }
        assert!(CookedAsset::decode_auto(b"NOTFALX!").is_err());
        assert!(!is_zstd_frame(b"FLXTEX01"));
        assert!(is_zstd_frame(&ZSTD_MAGIC));
        assert!(decompress_fcook_if_zstd(&ZSTD_MAGIC).is_err());
    }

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

    #[test]
    fn scene_lighting_path_versioned_payload() {
        let mut scene = SceneAsset {
            lighting_path: LightingPath::Deferred,
            post_process: Default::default(),
            gameplay: Default::default(),
            name: "SwitchScene".into(),
            entities: vec![SceneEntityData {
                id: 1,
                parent: None,
                name: "Rig".into(),
                transform: Transform::default(),
                visible: true,
                mesh_renderer: None,
                light: Some(LightData::default()),
                camera: Some(CameraData::default()),
                environment: Some(EnvironmentData::default()),
                animator: None,
            }],
        };
        let default_bytes = scene.encode().unwrap();
        assert_eq!(&default_bytes[8..12], &SCENE_LEGACY_VERSION.to_le_bytes());
        assert_eq!(SceneAsset::decode(&default_bytes).unwrap(), scene);

        for path in [
            LightingPath::DeferredPrimary,
            LightingPath::TiledForward,
            LightingPath::Forward,
        ] {
            scene.lighting_path = path;
            let bytes = scene.encode().unwrap();
            assert_eq!(&bytes[8..12], &SCENE_LIGHTING_PATH_VERSION.to_le_bytes());
            let decoded = SceneAsset::decode(&bytes).unwrap();
            assert_eq!(decoded, scene);
            assert!(SceneAsset::decode(&bytes[..bytes.len() - 1]).is_err());
        }
    }

    #[test]
    fn scene_gameplay_v7_roundtrip_and_v6_compatibility() {
        let gm_uid = AssetUid::deterministic("test", "/scripts/arena_mode");
        let ui_uid = AssetUid::deterministic("test", "/assets/ui/arena_hud");
        let mut scene = SceneAsset {
            lighting_path: LightingPath::Forward,
            post_process: Default::default(),
            gameplay: Default::default(),
            name: "Arena".into(),
            entities: vec![],
        };
        let v6_bytes = scene.encode().unwrap();
        assert_eq!(&v6_bytes[8..12], &SCENE_LIGHTING_PATH_VERSION.to_le_bytes());
        let decoded_v6 = SceneAsset::decode(&v6_bytes).unwrap();
        assert!(decoded_v6.gameplay.is_empty());

        scene.gameplay = SceneGameplayData {
            game_mode: Some(gm_uid),
            initial_ui: Some(ui_uid),
        };
        let v7_bytes = scene.encode().unwrap();
        assert_eq!(&v7_bytes[8..12], &SCENE_GAMEPLAY_VERSION.to_le_bytes());
        let decoded_v7 = SceneAsset::decode(&v7_bytes).unwrap();
        assert_eq!(decoded_v7, scene);
        assert!(decoded_v7.dependencies().contains(&gm_uid));
        assert!(decoded_v7.dependencies().contains(&ui_uid));
        assert!(SceneAsset::decode(&v7_bytes[..v7_bytes.len() - 1]).is_err());
    }

    #[test]
    fn surface_layers_use_the_earliest_compatible_material_format() {
        let roundtrip = |mat: &MaterialAsset, version: u32| {
            let bytes = mat.encode().unwrap();
            assert_eq!(&bytes[8..12], &version.to_le_bytes());
            assert_eq!(MaterialAsset::decode(&bytes).unwrap(), *mat);
            assert!(MaterialAsset::decode(&bytes[..bytes.len() - 1]).is_err());
        };
        let mut mat = MaterialAsset::default_pbr();
        roundtrip(&mat, COOKED_FORMAT_VERSION);
        mat.uv_transform = [4., 1., 0., 0.25];
        mat.sheen = 0.33;
        mat.translucency = 0.41;
        mat.alpha_mode = AlphaMode::Blend;
        roundtrip(&mat, MATERIAL_SURFACE_VERSION);
        mat.alpha_mode = AlphaMode::Additive;
        mat.clearcoat = 0.3;
        mat.coat_roughness = 0.16;
        mat.emissive_animation = Some(EmissiveAnimation {
            columns: 8,
            rows: 8,
            fps: 24.,
        });
        roundtrip(&mat, MATERIAL_LAYER_VERSION);
        let texture = AssetUid::deterministic("test", "detail");
        mat.detail = Some(DetailLayer {
            texture,
            tiling: 6.,
            albedo: 0.29,
            normal: 0.35,
            roughness: -0.1,
        });
        assert_eq!(mat.dependencies(), vec![texture]);
        mat.normal_texture = Some(texture);
        assert_eq!(mat.dependencies(), vec![texture]);
        roundtrip(&mat, MATERIAL_DETAIL_VERSION);
        mat.transmission = Some(Transmission {
            amount: 0.88,
            ior: 1.52,
            thickness: 0.03,
            attenuation_distance: 0.1,
            lens_radius: 0.,
            dispersion: 0.,
        });
        assert!(mat.encode().is_err());
        mat.alpha_mode = AlphaMode::Blend;
        roundtrip(&mat, MATERIAL_TRANSMISSION_VERSION);
        mat.detail.as_mut().unwrap().tiling = f32::NAN;
        assert!(mat.encode().is_err());
        mat.detail = None;
        roundtrip(&mat, MATERIAL_TRANSMISSION_VERSION);
        mat.transmission.as_mut().unwrap().lens_radius = 0.28;
        mat.transmission.as_mut().unwrap().dispersion = 0.008;
        roundtrip(&mat, MATERIAL_LENS_VERSION);
        mat.transmission.as_mut().unwrap().lens_radius = 0.01;
        assert!(mat.encode().is_err());
        mat.transmission.as_mut().unwrap().lens_radius = 0.;
        mat.transmission.as_mut().unwrap().dispersion = f32::NAN;
        assert!(mat.encode().is_err());
        mat.transmission.as_mut().unwrap().dispersion = 0.;
        mat.transmission.as_mut().unwrap().attenuation_distance = 0.;
        assert!(mat.encode().is_err());
        mat.transmission = None;
        mat.emissive_animation.as_mut().unwrap().columns = 0;
        assert!(mat.encode().is_err());
    }

    #[test]
    fn interior_lighting_roundtrip_and_invalid_placements() {
        let tex = AssetUid::deterministic("test", "GI");
        let renderer = MeshRendererData {
            mesh: AssetUid::deterministic("test", "desk"),
            materials: vec![None],
            cast_shadow: true,
            receive_shadow: true,
            reflection_plane: None,
            render_layer_mask: DEFAULT_RENDER_LAYER_MASK,
            lightmap: Some(Lightmap {
                texture: tex,
                uv_transform: [0.25, 0.25, 0.5, 0.5],
                scale: 13.6,
                baked_model: Some([
                    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
                ]),
            }),
        };
        let mut scene = SceneAsset {
            lighting_path: Default::default(),
            gameplay: Default::default(),
            name: "Study".into(),
            post_process: PostProcessSettings {
                local_exposure: true,
                ..Default::default()
            },
            entities: vec![SceneEntityData {
                id: 1,
                parent: None,
                name: "Desk".into(),
                transform: Default::default(),
                visible: true,
                mesh_renderer: Some(renderer),
                camera: None,
                animator: None,
                light: Some(LightData {
                    source_radius: 0.015,
                    ..Default::default()
                }),
                environment: Some(EnvironmentData {
                    probe: Some(ReflectionProbe {
                        min: [-2.; 3],
                        max: [2.; 3],
                        position: [0., 1., 0.5],
                    }),
                    ..Default::default()
                }),
            }],
        };
        let verify = |scene: &SceneAsset, version: u32| {
            let payload = scene.encode().unwrap();
            assert_eq!(&payload[8..12], &version.to_le_bytes());
            assert_eq!(SceneAsset::decode(&payload).unwrap(), *scene);
            assert!(scene.dependencies().contains(&tex));
        };
        verify(&scene, SCENE_LIGHTING_VERSION);
        scene.entities[0]
            .mesh_renderer
            .as_mut()
            .unwrap()
            .reflection_plane = Some([0., 1., 0., -0.78]);
        verify(&scene, SCENE_AREA_VERSION);
        let mut invalid = scene.encode().unwrap();
        invalid[8..12].copy_from_slice(&SCENE_LIGHTING_VERSION.to_le_bytes());
        assert!(SceneAsset::decode(&invalid).is_err());
        scene.entities[0].light = Some(LightData {
            kind: LightKind::Rect,
            rect_size: [1.8, 2.9],
            baked_diffuse: 0.75,
            flicker: 0.04,
            ..Default::default()
        });
        verify(&scene, SCENE_AREA_VERSION);
        for plane in [[0., 2., 0., 0.], [0.; 4], [0., 1., 0., f32::NAN]] {
            scene.entities[0]
                .mesh_renderer
                .as_mut()
                .unwrap()
                .reflection_plane = Some(plane);
            assert!(scene.encode().is_err());
        }
        scene.entities[0]
            .mesh_renderer
            .as_mut()
            .unwrap()
            .reflection_plane = None;
        verify(&scene, SCENE_AREA_VERSION);
        scene.entities[0]
            .mesh_renderer
            .as_mut()
            .unwrap()
            .lightmap
            .as_mut()
            .unwrap()
            .uv_transform[2] = 0.9;
        assert!(scene.encode().is_err());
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
            binding: None,
            vertices: vec![
                MeshVertex {
                    color: [1.; 4],
                    extra_uv: [0.; 4],
                    position: [0.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: [0.0, 0.0],
                    lightmap_uv: [0.; 2],
                },
                MeshVertex {
                    color: [1.; 4],
                    extra_uv: [0.; 4],
                    position: [1.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: [1.0, 0.0],
                    lightmap_uv: [0.; 2],
                },
                MeshVertex {
                    color: [1.; 4],
                    extra_uv: [0.; 4],
                    position: [0.0, 0.0, 1.0],
                    normal: [0.0, 1.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: [0.0, 1.0],
                    lightmap_uv: [0.; 2],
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
                node_index: None,
                interpolation: Default::default(),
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
            lighting_path: Default::default(),
            post_process: Default::default(),
            gameplay: Default::default(),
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
                        lightmap: None,
                        reflection_plane: None,
                        render_layer_mask: DEFAULT_RENDER_LAYER_MASK,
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
