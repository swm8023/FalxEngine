pub use super::material_v2::{MATERIAL_V2_MAGIC, ResolvedMaterialV2};
pub use super::shader_v2::{SHADER_LIB_V2_MAGIC, ShaderLibraryV2};
pub use super::ui_asset::{
    BEHAVIOR_MAGIC, BOOT_MANIFEST_VERSION, BehaviorAsset, BootManifest, FONT_MAGIC, FontAsset,
    UI_LAYOUT_MAGIC, UiAlignItems, UiBorderDef, UiDisplay, UiFlexDirection, UiFlexWrap,
    UiHitTestMode, UiImageDef, UiImageScaleMode, UiJustifyContent, UiLayoutAsset, UiNodeDef,
    UiOutlineDef, UiOverflowAxis, UiPositionType, UiRectDef, UiStyleDef, UiTextAlign, UiTextDef,
    UiVal, UiWidgetDef,
};
use super::uid::{AssetUid, ResourceKind};
pub use super::world_format::{
    CELL_ASSET_MAGIC, CellAsset, CellAssetSummary, CellDesc, CellId, DataLayerDef, GroupDesc,
    LodMetric, SpatialAxes, StreamingBucketConfig, WORLD_MANIFEST_MAGIC, WorldManifest,
    WorldPartitionSettings, world_manifest_uid_for_scene,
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
pub const ANIMATION_GRAPH_MAGIC: &[u8; 8] = b"FLXAGR01";
/// Shared with the graph Cook cache key. V4 adds inertial, gait and ground
/// nodes to the V3 pose DAG, retaining the FLXAGR01 envelope and source.
pub const ANIMATION_GRAPH_PLAN_VERSION: u32 = 4;
pub const ANIMATION_MAGIC: &[u8; 8] = b"FLXANM01";
pub const SCENE_V3_MAGIC: &[u8; 8] = b"FLXSCN03";
const ECS_SCENE_VERSION: u32 = 8;
pub const DEFAULT_RENDER_LAYER_MASK: u32 = 1;
const MESH_LIGHTMAP_VERSION: u32 = 2;
const MESH_RIG_VERSION: u32 = 4;
const MESH_COLOR_VERSION: u32 = 3;
const MESH_SLOTS_VERSION: u32 = 5;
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

/// An authoring identity shared by any number of geometry ranges and LODs.
pub type SlotId = String;

/// Shared table entry in the cooked file. Decoding also projects the entry
/// onto each range for direct use by existing draw and thumbnail code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialSlot {
    pub id: SlotId,
    pub display_name: String,
    pub default_material: Option<AssetUid>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialOverride {
    pub slot: SlotId,
    pub material: AssetUid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lod: Option<u8>,
}

impl MaterialOverride {
    pub fn resolve(overrides: &[Self], slot: &str, lod: u8) -> Option<AssetUid> {
        Self::assignment(overrides, slot, lod).map(|item| item.material)
    }

    pub fn assignment<'a>(overrides: &'a [Self], slot: &str, lod: u8) -> Option<&'a Self> {
        let mut shared = None;
        for entry in overrides {
            if entry.slot != slot || entry.material.is_nil() {
                continue;
            }
            match entry.lod {
                Some(tier) if tier == lod => return Some(entry),
                None => shared = Some(entry),
                _ => {}
            }
        }
        shared
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubMesh {
    pub slot_id: SlotId,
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

/// Import-time projection in draw order. Does not retain vertices, indices or skin data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GeometryInfo {
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
    pub ranges: Vec<MaterialSlot>,
}

impl MeshAsset {
    pub fn geometry_info(&self) -> GeometryInfo {
        GeometryInfo {
            aabb_min: self.aabb_min,
            aabb_max: self.aabb_max,
            ranges: self
                .submeshes
                .iter()
                .map(|s| MaterialSlot {
                    id: s.slot_id.clone(),
                    display_name: s.name.clone(),
                    default_material: s.default_material.filter(|uid| !uid.is_nil()),
                })
                .collect(),
        }
    }

    pub fn material_slots(&self) -> Vec<MaterialSlot> {
        let mut seen = BTreeSet::new();
        self.submeshes
            .iter()
            .filter(|sub| seen.insert((&sub.slot_id, sub.default_material)))
            .map(|sub| MaterialSlot {
                id: sub.slot_id.clone(),
                display_name: sub.name.clone(),
                default_material: sub.default_material,
            })
            .collect()
    }

    /// One result per geometry range. Missing assignments use the engine's fallback.
    pub fn resolved_materials(
        &self,
        authored: &[MaterialOverride],
        gameplay: &[MaterialOverride],
        lod: u8,
    ) -> Vec<Option<AssetUid>> {
        self.submeshes
            .iter()
            .map(|sub| {
                MaterialOverride::resolve(gameplay, &sub.slot_id, lod)
                    .or_else(|| MaterialOverride::resolve(authored, &sub.slot_id, lod))
                    .or_else(|| sub.default_material.filter(|id| !id.is_nil()))
            })
            .collect()
    }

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
            ensure(s.slot_id.len() <= 256, "mesh slot ID exceeds 256 bytes")?;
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
        w.u32(MESH_SLOTS_VERSION);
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
        let slots = self.material_slots();
        w.u32(slots.len() as u32);
        let mut indices = std::collections::BTreeMap::new();
        for (i, slot) in slots.iter().enumerate() {
            indices.insert((&slot.id, slot.default_material), i as u32);
            w.string(&slot.id);
            w.string(&slot.display_name);
            w.bool(slot.default_material.is_some());
            if let Some(uid) = slot.default_material {
                w.bytes(uid.as_bytes());
            }
        }
        w.u32(self.submeshes.len() as u32);
        for s in &self.submeshes {
            w.string(&s.name);
            w.u32(indices[&(&s.slot_id, s.default_material)]);
            w.u32(s.first_index);
            w.u32(s.index_count);
            w.i32(s.base_vertex);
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
        // Older assets stored only the vertex layout version. Preserve their
        // positional semantics until a re-cook supplies stable slot identities.
        let format = r.u32()?;
        let version = if format == MESH_SLOTS_VERSION {
            r.u32()?
        } else {
            format
        };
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
        let mut slots = Vec::new();
        if format == MESH_SLOTS_VERSION {
            let count = r.u32()? as usize;
            ensure(
                count > 0 && count <= MAX_SUBMESHES,
                "invalid material slot count",
            )?;
            for _ in 0..count {
                slots.push(MaterialSlot {
                    id: r.string(256)?,
                    display_name: r.string(256)?,
                    default_material: if r.bool()? {
                        Some(AssetUid::from_bytes(r.fixed::<16>()?))
                    } else {
                        None
                    },
                });
            }
        }
        let scount = r.u32()? as usize;
        ensure(
            scount > 0 && scount <= MAX_SUBMESHES,
            "invalid submesh count",
        )?;
        let mut submeshes = Vec::with_capacity(scount);
        for _ in 0..scount {
            let name = r.string(256)?;
            let slot = if format == MESH_SLOTS_VERSION {
                Some(
                    slots
                        .get(r.u32()? as usize)
                        .ok_or_else(|| Error("material slot out of range".into()))?,
                )
            } else {
                None
            };
            let first_index = r.u32()?;
            let index_count = r.u32()?;
            let base_vertex = r.i32()?;
            let default_material = if let Some(slot) = slot {
                slot.default_material
            } else if r.bool()? {
                Some(AssetUid::from_bytes(r.fixed::<16>()?))
            } else {
                None
            };
            let s_min = [r.f32()?, r.f32()?, r.f32()?];
            let s_max = [r.f32()?, r.f32()?, r.f32()?];
            submeshes.push(SubMesh {
                slot_id: slot.map(|s| s.id.clone()).unwrap_or_default(),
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
                count == 0
                    || (!vertices.is_empty()
                        && count.is_multiple_of(vertices.len())
                        && count <= bytes.len() / 32),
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
    D2Array = 2,
}

impl CookedTextureDimension {
    fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::D2),
            1 => Ok(Self::Cube),
            2 => Ok(Self::D2Array),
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
#[serde(default)]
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
        match self.dimension {
            CookedTextureDimension::D2 => ensure(self.layers == 1, "2D texture must have 1 layer")?,
            CookedTextureDimension::Cube => {
                ensure(self.layers == 6, "cubemap must have 6 layers")?;
                ensure(self.width == self.height, "cubemap faces must be square")?;
            }
            CookedTextureDimension::D2Array => ensure(
                self.layers >= 1 && self.layers <= 2048,
                "2D texture array layer count must be in 1..=2048",
            )?,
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
            CookedTextureDimension::D2Array => ensure(
                self.layers >= 1 && self.layers <= 2048,
                "2D texture array layer count must be in 1..=2048",
            )?,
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

/// Optional FLXIRR01/02 companion to an environment. The byte layout after the
/// magic is shared by the Blender baker and the read-only lighting buffer.
/// Keep the bytes private so later uploads never need to revalidate the grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrradianceVolume(Vec<u8>);

impl IrradianceVolume {
    const MAGIC: &'static [u8; 8] = b"FLXIRR01";
    const DUAL_MAGIC: &'static [u8; 8] = b"FLXIRR02";
    const MAX_PROBES: usize = 262_144;
    const PROBE_BYTES: usize = 6 * 16;
    pub const MAX_BYTES: usize = 8 + 3 * 16 + 2 * Self::MAX_PROBES * Self::PROBE_BYTES;

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let magic = r.bytes(8)?;
        let dual = magic == Self::DUAL_MAGIC;
        ensure(dual || magic == Self::MAGIC, "invalid irradiance volume signature")?;
        // origin.xyz in world units, linear gain
        for _ in 0..3 {
            ensure(r.f32()?.abs() <= 1e8, "invalid irradiance volume origin")?;
        }
        ensure((0.0..=256.0).contains(&r.f32()?), "invalid irradiance gain")?;
        // step.xyz in world units, boundary fade in cells
        for _ in 0..3 {
            ensure((1e-4..=1e6).contains(&r.f32()?), "invalid irradiance spacing")?;
        }
        ensure((0.0..=1024.0).contains(&r.f32()?), "invalid irradiance fade")?;
        // Integer-valued dimensions stored as f32 for uniform vec4 addressing.
        let mut count = 1;
        for _ in 0..3 {
            let dim = r.f32()?;
            ensure(
                dim >= 2.0 && dim.fract() == 0.0 && dim <= (Self::MAX_PROBES / count) as f32,
                "invalid irradiance grid dimensions",
            )?;
            count *= dim as usize;
        }
        ensure((0.0..=1.0).contains(&r.f32()?), "invalid irradiance normal bias")?;
        let state_bytes = count * Self::PROBE_BYTES;
        let states = if dual { 2 } else { 1 };
        ensure(r.remaining() == states * state_bytes, "invalid irradiance data length")?;
        if dual {
            // One lattice and visibility field serves both light states.
            // Reject captures made with different occluders or transforms.
            let (a, b) = bytes[bytes.len() - r.remaining()..].split_at(state_bytes);
            ensure(
                a.chunks_exact(16).zip(b.chunks_exact(16)).all(|(x, y)| x[12..] == y[12..]),
                "irradiance states must share visibility",
            )?;
        }
        // X fastest. Each probe has +X,-X,+Y,-Y,+Z,-Z linear E/pi and the
        // corresponding distance to an occluder, measured in cells.
        for _ in 0..states * count * 6 * 4 {
            ensure((0.0..=65504.0).contains(&r.f32()?), "invalid irradiance sample")?;
        }
        Ok(Self(bytes.to_vec()))
    }

    pub fn gpu_bytes(&self) -> &[u8] {
        &self.0[Self::MAGIC.len()..]
    }
}

/// GGX-filtered octahedral maps for a bounded set of local reflection probes.
/// All offsets are vec4 indices in the shared environment storage buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflectionAtlas(Vec<u8>);

impl ReflectionAtlas {
    pub const MAGIC: &'static [u8; 8] = b"FLXRFL01";
    pub const DUAL_MAGIC: &'static [u8; 8] = b"FLXRFL02";
    pub const MAX_PROBES: u32 = 8;
    pub const DESCRIPTOR_BYTES: usize = 48;

    /// Each probe has a one-texel seam gutter at every mip. Stop at 4x4 so
    /// directions are still defined for a fully rough, coloured environment.
    pub fn layout(count: u32, size: u32) -> Result<[u32; 4]> {
        ensure((1..=Self::MAX_PROBES).contains(&count), "invalid reflection count")?;
        ensure(
            (16..=512).contains(&size) && size.is_power_of_two(),
            "invalid reflection map size",
        )?;
        let max_mip = size.ilog2() - 2;
        let stride = (0..=max_mip).map(|m| ((size >> m) + 2).pow(2) / 2).sum();
        Ok([count, size, stride, max_mip])
    }

    pub fn validate_descriptors(bytes: &[u8]) -> Result<()> {
        let mut r = Reader::new(bytes);
        while r.remaining() != 0 {
            let position = [r.f32()?, r.f32()?, r.f32()?];
            let gain = r.f32()?;
            let min = [r.f32()?, r.f32()?, r.f32()?];
            let fade = r.f32()?;
            let max = [r.f32()?, r.f32()?, r.f32()?];
            let weight = r.f32()?;
            ReflectionProbe { position, min, max }.validate()?;
            ensure(
                (0..3).all(|i| min[i] >= -1e8 && max[i] <= 1e8 && max[i] - min[i] >= 1e-4)
                    && (0.0..=256.0).contains(&gain)
                    && fade > 0.0 && fade <= 1e6
                    && (0.0..=256.0).contains(&weight),
                "invalid local reflection parameters",
            )?;
        }
        Ok(())
    }

    fn split_prefix(bytes: &[u8]) -> Result<(Self, &[u8])> {
        let mut r = Reader::new(bytes);
        let magic = r.bytes(8)?;
        let dual = magic == Self::DUAL_MAGIC;
        ensure(dual || magic == Self::MAGIC, "invalid reflection atlas signature")?;
        let [count, _, stride, max_mip] = Self::layout(r.u32()?, r.u32()?)?;
        ensure(r.u32()? == stride && r.u32()? == max_mip, "invalid reflection atlas layout")?;
        Self::validate_descriptors(r.bytes(count as usize * Self::DESCRIPTOR_BYTES)?)?;
        let states = if dual { 2 } else { 1 };
        let pixels = r.bytes((states * count * stride * 16) as usize)?;
        // Only finite, non-negative half floats are valid scene radiance.
        ensure(
            pixels.chunks_exact(2).all(|h| u16::from_le_bytes([h[0], h[1]]) <= 0x7bff),
            "invalid reflection sample",
        )?;
        let (atlas, rest) = bytes.split_at(bytes.len() - r.remaining());
        Ok((Self(atlas.to_vec()), rest))
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let (atlas, rest) = Self::split_prefix(bytes)?;
        ensure(rest.is_empty(), "unexpected trailing reflection data")?;
        Ok(atlas)
    }

    pub fn gpu_bytes(&self) -> &[u8] {
        &self.0[Self::MAGIC.len()..]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IblAsset {
    pub skybox: TextureAsset,
    pub irradiance: TextureAsset,
    pub prefilter: TextureAsset,
    pub brdf_lut: TextureAsset,
    pub irradiance_volume: Option<IrradianceVolume>,
    pub local_reflections: Option<ReflectionAtlas>,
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
        if let Some(atlas) = &self.local_reflections {
            w.bytes(&atlas.0);
        }
        if let Some(volume) = &self.irradiance_volume {
            w.bytes(&volume.0);
        }
        ensure(w.0.len() as u64 <= MAX_COOKED_ENTRY, "IBL exceeds size limit")?;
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
        let mut ibl = Self {
            skybox: TextureAsset::read_body(&mut r)?,
            irradiance: TextureAsset::read_body(&mut r)?,
            prefilter: TextureAsset::read_body(&mut r)?,
            brdf_lut: TextureAsset::read_body(&mut r)?,
            irradiance_volume: None,
            local_reflections: None,
        };
        let mut tail = r.bytes(r.remaining())?;
        if tail.starts_with(ReflectionAtlas::MAGIC) || tail.starts_with(ReflectionAtlas::DUAL_MAGIC) {
            let (atlas, rest) = ReflectionAtlas::split_prefix(tail)?;
            ibl.local_reflections = Some(atlas);
            tail = rest;
        }
        if !tail.is_empty() {
            ibl.irradiance_volume = Some(IrradianceVolume::decode(tail)?);
        }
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

/// Baked, diffuse irradiance divided by pi. Atlas RGB stores sqrt(E/scale),
/// independent of the surface albedo. UV1 selects the per-instance chart.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lightmap {
    pub texture: AssetUid,
    pub uv_transform: [f32; 4],
    pub scale: f32,
    /// Two equal, side-by-side LDR pages (A on the left, B on the right).
    /// Both use this page-relative UV transform, decode scale and the same AO alpha.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dual_state: bool,
    /// Column-major world transform at bake time, for moved-object fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baked_model: Option<[f32; 16]>,
}

impl Lightmap {
    /// Each half must start on its own block, even if the GPU decodes a
    /// compressed source to RGBA8 during upload. RGB stores linear sqrt(E/scale).
    pub fn supports_dual_state(
        dimension: CookedTextureDimension,
        format: CookedPixelFormat,
        width: u32,
    ) -> bool {
        use CookedPixelFormat::*;
        dimension == CookedTextureDimension::D2
            && width > 0
            && width.is_multiple_of(2 * format.block_dimensions().0)
            && matches!(
                format,
                Rgba8Unorm | Bc1RgbaUnorm | Bc3RgbaUnorm | Bc7RgbaUnorm
                    | Astc4x4Unorm | Astc6x6Unorm
            )
    }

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
                && (!self.dual_state || self.scale > 0.)
                && self
                    .baked_model
                    .is_none_or(|m| m.into_iter().all(f32::is_finite)),
            "invalid lightmap",
        )
    }
}
use super::ecs_asset::{FalxComponent, Record};
pub use crate::scene::components::{
    AnimatorSpec as AnimatorData, EnvironmentSpec as EnvironmentData, LightSpec as LightData,
    MeshRendererSpec as MeshRendererData,
};
use crate::scene::{
    LocalTransform, Name, Visibility,
    components::{CameraSpec, Hierarchy, HierarchyOrder, LodSpec, registry},
};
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

impl From<CameraData> for CameraSpec {
    fn from(c: CameraData) -> Self {
        Self {
            eye: c.pose.eye,
            look_at: c.pose.look_at,
            fov_y: c.pose.fov_y,
            near: c.pose.near,
            far: c.pose.far,
            is_main: c.is_main,
            exposure: c.exposure,
        }
    }
}

/// Temporary projection for the renderer and preview templates. Never serialized.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderBundle {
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

impl RenderBundle {
    pub fn project(e: &Record) -> Result<Self> {
        Self::project_with_parent(e, e.require::<Hierarchy>()?.parent)
    }

    fn project_with_parent(e: &Record, parent: Option<u32>) -> Result<Self> {
        Ok(Self {
            id: e.id,
            name: e.require::<Name>()?.0,
            parent,
            transform: e.require::<LocalTransform>()?.0,
            visible: e.read::<Visibility>()?.is_none_or(|v| v.0),
            mesh_renderer: e.read()?,
            light: e.read()?,
            environment: e.read()?,
            animator: e.read()?,
            camera: e.read::<CameraSpec>()?.map(|c| CameraData {
                pose: CameraPose {
                    eye: c.eye,
                    look_at: c.look_at,
                    near: c.near,
                    far: c.far,
                    fov_y: c.fov_y,
                },
                is_main: c.is_main,
                exposure: c.exposure,
            }),
        })
    }
    pub fn record(self, order: u32) -> Record {
        let mut r = Record::new(self.id);
        r.put(Name(self.name));
        r.put(Hierarchy {
            parent: self.parent,
            order,
        });
        r.put(LocalTransform(self.transform));
        r.put(Visibility(self.visible));
        if let Some(v) = self.light {
            r.put(v);
        }
        if let Some(v) = self.environment {
            r.put(v);
        }
        if let Some(v) = self.mesh_renderer {
            r.put(v);
        }
        if let Some(v) = self.animator {
            r.put(v);
        }
        if let Some(c) = self.camera {
            r.put(CameraSpec::from(c));
        }
        r
    }
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneAsset {
    /// Source preview definitions. Cooked maps carry file-local model tables.
    #[serde(skip)]
    pub models: std::collections::BTreeMap<
        crate::fileloader::uid::AssetUid,
        crate::scene::components::MeshDefinition,
    >,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_partition: Option<crate::fileloader::world_format::WorldPartitionSettings>,
    pub lighting_path: LightingPath,
    pub post_process: PostProcessSettings,
    pub name: String,
    pub entities: Vec<Record>,
}

/// A short-lived projection from schema validation to the current file's ECS
/// commit. It never lives on an unloaded Cell or in a cache.
pub(crate) struct PreparedRecord {
    pub render: RenderBundle,
    pub hierarchy: Hierarchy,
    pub lod: Option<LodSpec>,
}

impl PreparedRecord {
    /// Decode independent rows in storage order, without touching the World.
    /// Validation, hierarchy linking and the atomic commit remain ordered.
    pub(super) fn project_rows(
        rows: &[Record],
        parallel: bool,
    ) -> impl Iterator<Item = Result<Self>> + '_ {
        use crate::foundation::tasks::{ComputeTaskPool, ParallelSlice};
        let chunks = if parallel
            && cfg!(all(feature = "multi_threaded", not(target_arch = "wasm32")))
            && rows.len() >= 192
            && ComputeTaskPool::get().thread_num() > 1
        {
            let pool = ComputeTaskPool::get();
            let size = rows.len().div_ceil(pool.thread_num()).max(64);
            rows.par_chunk_map(pool, size, |_, chunk| {
                chunk.iter().map(Self::project).collect::<Vec<_>>()
            })
        } else {
            Vec::new()
        };
        let mut chunks = chunks.into_iter().flatten();
        rows.iter()
            .map(move |row| chunks.next().unwrap_or_else(|| Self::project(row)))
    }

    pub(crate) fn project(row: &Record) -> Result<Self> {
        let hierarchy = row.require::<Hierarchy>()?;
        Ok(Self {
            render: RenderBundle::project_with_parent(row, hierarchy.parent)?,
            hierarchy,
            lod: row.read()?,
        })
    }

    /// These registered components have already been decoded through
    /// Record::read. Every other key still goes through its registry descriptor.
    pub(crate) fn projected(key: &str) -> bool {
        matches!(
            key,
            Name::KEY
                | Hierarchy::KEY
                | LocalTransform::KEY
                | Visibility::KEY
                | MeshRendererData::KEY
                | LodSpec::KEY
                | CameraSpec::KEY
                | crate::scene::TransformAnimator::KEY
                | EnvironmentData::KEY
                | LightData::KEY
        )
    }
}

pub(super) fn validate_scene_entities(
    entities: &[Record],
    parallel: bool,
    mut prepared: impl FnMut(PreparedRecord),
) -> Result<()> {
    ensure(
        entities.len() <= MAX_SCENE_ENTITIES,
        "too many scene entities",
    )?;
    let mut order = HierarchyOrder::default();
    let reg = registry();
    for (row, projection) in entities
        .iter()
        .zip(PreparedRecord::project_rows(entities, parallel))
    {
        let projection = projection?;
        let e = &projection.render;
        order.add(row.id, u32::MAX, &projection.hierarchy)?;
        for (key, value) in &row.components {
            if !PreparedRecord::projected(key) {
                (reg.get(key)?.validate)(value)
                    .map_err(|err| Error(format!("entity {} {key}: {err}", row.id)))?;
            }
        }
        row.validate_values(false, e.mesh_renderer.as_ref(), projection.lod.as_ref())?;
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
        prepared(projection);
    }
    order.finish()?;
    Ok(())
}

impl SceneAsset {
    pub fn needs_play_partition(&self) -> bool {
        self.world_partition.as_ref().is_some_and(|p| p.enabled)
            || self
                .entities
                .iter()
                .any(|r| r.components.contains_key("falx.cell_box"))
    }
    pub fn validate(&self) -> Result<()> {
        self.post_process.validate()?;
        if let Some(settings) = &self.world_partition {
            settings.validate()?;
        }
        validate_scene_entities(&self.entities, false, |_| {})
    }
    pub fn dependencies(&self) -> Vec<AssetUid> {
        self.entities
            .iter()
            .flat_map(Record::dependencies)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        for row in &self.entities {
            row.validate_model_fields()?;
        }
        let data = serde_json::to_vec(self).map_err(|e| Error(e.to_string()))?;
        let mut w = Writer::default();
        w.bytes(SCENE_V3_MAGIC);
        w.u32(ECS_SCENE_VERSION);
        w.u32(data.len() as u32);
        w.bytes(&data);
        Ok(w.0)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        ensure(
            r.bytes(8)? == SCENE_V3_MAGIC && r.u32()? == ECS_SCENE_VERSION,
            "unsupported ECS scene format",
        )?;
        let size = r.u32()? as usize;
        let data = r.bytes(size)?;
        r.done()?;
        let scene: Self = serde_json::from_slice(data).map_err(|e| Error(e.to_string()))?;
        scene.validate()?;
        for row in &scene.entities {
            row.validate_model_fields()?;
        }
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
        (bytes, bytes.len().saturating_mul(2).min(MAX_ZSTD_PREALLOC))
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

#[derive(Serialize)]
struct VersionedGraph<'a> {
    plan_version: u32,
    #[serde(flatten)]
    program: &'a crate::animation::Program,
}

fn decode_animation_graph(bytes: &[u8]) -> Result<crate::animation::Program> {
    use crate::animation::{PoseNode, PoseNodeKind, Program};

    // A retagged V4 graph can reproduce every stored instruction. Check the
    // original V3 node vocabulary independently of the current compiler.
    fn supported_in_v3(node: &PoseNode) -> bool {
        matches!(
            &node.kind,
            PoseNodeKind::Machine
                | PoseNodeKind::Rest
                | PoseNodeKind::Clip { .. }
                | PoseNodeKind::Slot { .. }
                | PoseNodeKind::Blend { .. }
                | PoseNodeKind::Ik { .. }
                | PoseNodeKind::Output { .. }
        )
    }

    // Distinguish missing fields from explicit null without materializing a
    // second copy of the source or the execution tables during dispatch.
    fn present<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
        serde::de::IgnoredAny::deserialize(d).map(|_| true)
    }

    #[derive(Deserialize)]
    struct SourceHeader {
        #[serde(default, deserialize_with = "present")]
        pose_graph: bool,
    }

    #[derive(Deserialize)]
    struct Header {
        #[serde(default)]
        plan_version: u32,
        source: SourceHeader,
        #[serde(default, deserialize_with = "present")]
        pose_plan: bool,
    }

    let bytes = bytes
        .strip_prefix(ANIMATION_GRAPH_MAGIC)
        .ok_or_else(|| Error("invalid animation graph signature or version".into()))?;
    let invalid = |e| Error(format!("invalid animation graph: {e}"));
    let header: Header = serde_json::from_slice(bytes).map_err(invalid)?;
    match header.plan_version {
        0 | 2 if header.source.pose_graph || header.pose_plan => Err(Error(
            "pose graph fields require animation graph plan version 3 or later".into(),
        )),
        // Every versioned plan must match a fresh compilation, including all
        // pose operands. Never fall back to unversioned migration on mismatch.
        2 | 3 | ANIMATION_GRAPH_PLAN_VERSION => {
            let stored: Program = serde_json::from_slice(bytes).map_err(invalid)?;
            if header.plan_version == 3
                && let Some(graph) = &stored.source.pose_graph
            {
                ensure(
                    graph.nodes.iter().all(supported_in_v3),
                    "unsupported pose node in animation graph plan version 3",
                )?;
            }
            let compiled = Program::compile(stored.source.clone())?;
            ensure(
                stored == compiled,
                "animation graph execution plan does not match its source",
            )?;
            Ok(compiled)
        }
        0 => upgrade_legacy_graph(bytes),
        version => Err(Error(format!(
            "unsupported animation graph plan version {version}"
        ))),
    }
}

fn upgrade_legacy_graph(bytes: &[u8]) -> Result<crate::animation::Program> {
    use serde::de::IgnoredAny;

    // Only the original untagged shape qualifies. This rejects an explicit
    // version zero and current plans with the version field stripped.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct LegacyGraph {
        source: crate::animation::GraphSource,
        actions: LegacyActions,
        parameters: std::collections::BTreeMap<String, usize>,
        initial: usize,
        states: Vec<IgnoredAny>,
        marker_origins: Vec<usize>,
    }

    #[derive(Deserialize)]
    struct LegacyActions {
        bindings: Vec<IgnoredAny>,
        tracks: Vec<IgnoredAny>,
    }

    let old: LegacyGraph = serde_json::from_slice(bytes)
        .map_err(|e| Error(format!("invalid legacy animation graph: {e}")))?;
    let source = old.source;
    ensure(
        old.states.len() == source.states.len()
            && old.marker_origins.len() == source.clips.len()
            && old.actions.tracks.len() == source.clips.len()
            && old.actions.bindings.len() == source.actions.len()
            && old.parameters.len() == source.parameters.len()
            && source
                .states
                .get(old.initial)
                .is_some_and(|s| s.name == source.initial),
        "invalid legacy animation graph envelope",
    )?;
    // Rebuild every index from validated source, including the 2D triangulation.
    crate::animation::Program::compile(source)
}

#[derive(Clone, Debug)]
pub enum CookedAsset {
    Scene(SceneAsset),
    Mesh(MeshAsset),
    Texture(TextureAsset),
    Ibl(IblAsset),
    Material(ResolvedMaterialV2),
    ShaderLibrary(ShaderLibraryV2),
    AnimationClip(AnimationClipAsset),
    AnimationGraph(crate::animation::Program),
    UiLayout(UiLayoutAsset),
    Behavior(BehaviorAsset),
    Font(FontAsset),
    WorldManifest(WorldManifest),
    Cell(CellAsset),
    /// Versioned files retain the side tables required for structural commit.
    Map(std::sync::Arc<super::world_format::cell_codec::MapEntry>),
    MapCell(
        std::sync::Arc<super::world_format::cell_codec::DecodedCell>,
        String,
    ),
}

impl CookedAsset {
    pub fn manifest(&self) -> Option<&WorldManifest> {
        match self {
            Self::WorldManifest(m) => Some(m),
            Self::Map(m) => Some(&m.manifest),
            _ => None,
        }
    }
    pub fn manifest_mut(&mut self) -> Option<&mut WorldManifest> {
        match self {
            Self::WorldManifest(m) => Some(m),
            Self::Map(m) => Some(&mut std::sync::Arc::make_mut(m).manifest),
            _ => None,
        }
    }
    pub fn kind(&self) -> ResourceKind {
        match self {
            Self::Scene(_) => ResourceKind::Scene,
            Self::Mesh(_) => ResourceKind::Mesh,
            Self::Texture(_) => ResourceKind::Texture,
            Self::Ibl(_) => ResourceKind::Ibl,
            Self::Material(_) => ResourceKind::Material,
            Self::ShaderLibrary(_) => ResourceKind::ShaderLibrary,
            Self::AnimationClip(_) => ResourceKind::AnimationClip,
            Self::AnimationGraph(_) => ResourceKind::AnimationGraph,
            Self::UiLayout(_) => ResourceKind::UiLayout,
            Self::Behavior(_) => ResourceKind::Behavior,
            Self::Font(_) => ResourceKind::Font,
            Self::WorldManifest(_) | Self::Map(_) => ResourceKind::WorldManifest,
            Self::Cell(_) | Self::MapCell(..) => ResourceKind::Cell,
        }
    }

    pub fn dependencies(&self) -> Vec<AssetUid> {
        match self {
            Self::Scene(s) => s.dependencies(),
            Self::Mesh(m) => m.dependencies(),
            Self::Material(m) => m.dependencies(),
            Self::UiLayout(u) => u.dependencies(),
            Self::WorldManifest(w) => w.dependencies(),
            Self::Cell(s) => s.dependencies(),
            Self::Map(m) => m.manifest.dependencies(),
            Self::MapCell(c, _) => c.resources.clone(),
            Self::AnimationGraph(p) => p
                .assets()
                .map(|(uid, _)| uid)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            Self::Texture(_)
            | Self::Ibl(_)
            | Self::ShaderLibrary(_)
            | Self::AnimationClip(_)
            | Self::Behavior(_)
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
            Self::AnimationGraph(p) => {
                let mut data = ANIMATION_GRAPH_MAGIC.to_vec();
                let graph = VersionedGraph {
                    plan_version: ANIMATION_GRAPH_PLAN_VERSION,
                    program: p,
                };
                serde_json::to_writer(&mut data, &graph).map_err(|e| Error(e.to_string()))?;
                Ok(data)
            }
            Self::UiLayout(u) => u.encode(),
            Self::Behavior(s) => s.encode(),
            Self::Font(f) => f.encode(),
            Self::WorldManifest(_) | Self::Cell(_) => Err(Error(
                "a map must be built with its directory and Cell tables before encoding".into(),
            )),
            Self::Map(m) => m.encode(),
            Self::MapCell(c, _) => c.encode(),
        }
    }

    pub fn decode(kind: ResourceKind, bytes: &[u8]) -> Result<Self> {
        let raw = decompress_fcook_if_zstd(bytes)?;
        let bytes = raw.as_ref();
        use super::world_format::cell_codec as maps;
        Ok(match kind {
            ResourceKind::Scene => Self::Scene(SceneAsset::decode(bytes)?),
            ResourceKind::Mesh => Self::Mesh(MeshAsset::decode(bytes)?),
            ResourceKind::Texture => Self::Texture(TextureAsset::decode(bytes)?),
            ResourceKind::Ibl => Self::Ibl(IblAsset::decode(bytes)?),
            ResourceKind::Material => Self::Material(ResolvedMaterialV2::decode(bytes)?),
            ResourceKind::ShaderLibrary => Self::ShaderLibrary(ShaderLibraryV2::decode(bytes)?),
            ResourceKind::AnimationClip => Self::AnimationClip(AnimationClipAsset::decode(bytes)?),
            ResourceKind::AnimationGraph => Self::AnimationGraph(decode_animation_graph(bytes)?),
            ResourceKind::UiLayout => Self::UiLayout(UiLayoutAsset::decode(bytes)?),
            ResourceKind::Behavior => Self::Behavior(BehaviorAsset::decode(bytes)?),
            ResourceKind::Font => Self::Font(FontAsset::decode(bytes)?),
            ResourceKind::WorldManifest => Self::Map(maps::MapEntry::decode(bytes)?.into()),
            ResourceKind::Cell => Self::MapCell(
                maps::DecodedCell::decode(bytes)?.into(),
                maps::digest(bytes),
            ),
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
                b if b == MATERIAL_V2_MAGIC => return Ok(ResourceKind::Material),
                b if b == SHADER_LIB_V2_MAGIC => return Ok(ResourceKind::ShaderLibrary),
                b if b == ANIMATION_MAGIC => return Ok(ResourceKind::AnimationClip),
                b if b == ANIMATION_GRAPH_MAGIC => return Ok(ResourceKind::AnimationGraph),
                b if b == UI_LAYOUT_MAGIC => return Ok(ResourceKind::UiLayout),
                b if b == BEHAVIOR_MAGIC => return Ok(ResourceKind::Behavior),
                b if b == FONT_MAGIC => return Ok(ResourceKind::Font),
                b if b == WORLD_MANIFEST_MAGIC => return Ok(ResourceKind::WorldManifest),
                b if b == CELL_ASSET_MAGIC => return Ok(ResourceKind::Cell),
                _ => {}
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_auto_identifies_all_cooked_kinds_from_magic_headers() {
        let samples = [
            CookedAsset::Scene(SceneAsset::default()),
            CookedAsset::Material(ResolvedMaterialV2::default_standard_lit()),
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
            CookedAsset::ShaderLibrary(ShaderLibraryV2::default()),
            CookedAsset::UiLayout(UiLayoutAsset {
                name: "Hud".into(),
                default_font: None,
                nodes: crate::fileloader::cooked::UiLayoutAsset::records(vec![UiNodeDef {
                    id: "root".into(),
                    ..Default::default()
                }]),
            }),
            CookedAsset::Behavior(BehaviorAsset {
                name: "mode".into(),
                properties: vec![],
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
        assert!(SceneAsset::decode(legacy).is_err());
        let mut scene = SceneAsset::default();
        assert!(!scene.post_process.enabled());
        // Even a disabled effect's parameters must round-trip.
        scene.post_process.bloom_intensity = 1.35;
        let mut payload = scene.encode().unwrap();
        assert_eq!(&payload[8..12], &ECS_SCENE_VERSION.to_le_bytes());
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
            models: Default::default(),
            world_partition: None,
            lighting_path: LightingPath::Deferred,
            post_process: Default::default(),
            name: "SwitchScene".into(),
            entities: vec![
                RenderBundle {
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
                }
                .record(0),
            ],
        };
        let default_bytes = scene.encode().unwrap();
        assert_eq!(&default_bytes[8..12], &ECS_SCENE_VERSION.to_le_bytes());
        assert_eq!(SceneAsset::decode(&default_bytes).unwrap(), scene);

        for path in [
            LightingPath::DeferredPrimary,
            LightingPath::TiledForward,
            LightingPath::Forward,
        ] {
            scene.lighting_path = path;
            let bytes = scene.encode().unwrap();
            assert_eq!(&bytes[8..12], &ECS_SCENE_VERSION.to_le_bytes());
            let decoded = SceneAsset::decode(&bytes).unwrap();
            assert_eq!(decoded, scene);
            assert!(SceneAsset::decode(&bytes[..bytes.len() - 1]).is_err());
        }
    }

    #[test]
    fn material_v2_cooked_roundtrip_and_rejects_v1_magic() {
        let tex = AssetUid::deterministic("test", "albedo");
        let mut mat = ResolvedMaterialV2::default_standard_lit();
        mat.textures.insert("base_color_map".into(), Some(tex));
        let bytes = mat.encode().unwrap();
        assert_eq!(&bytes[..8], MATERIAL_V2_MAGIC);
        assert_eq!(ResolvedMaterialV2::decode(&bytes).unwrap(), mat);
        assert_eq!(mat.dependencies(), vec![tex]);
        assert!(ResolvedMaterialV2::decode(&bytes[..bytes.len() - 1]).is_err());
        assert!(CookedAsset::decode_auto(b"FLXMAT01\x01\0\0\0").is_err());
    }

    #[test]
    fn dual_state_lightmap_defaults_and_layout_validation() {
        use CookedPixelFormat::*;
        use CookedTextureDimension::*;

        let uid = AssetUid::deterministic("test", "baked");
        let legacy = serde_json::json!({
            "texture": uid, "uv_transform": [0.5, 1.0, 0.25, 0.0], "scale": 4.0
        });
        let mut map: Lightmap = serde_json::from_value(legacy.clone()).unwrap();
        assert!(!map.dual_state);
        assert_eq!(serde_json::to_value(map).unwrap(), legacy);
        map.dual_state = true;
        map.validate().unwrap();
        let mut value = serde_json::to_value(map).unwrap();
        assert_eq!(value["dual_state"], true);
        assert_eq!(serde_json::from_value::<Lightmap>(value.clone()).unwrap(), map);
        value["dual_state"] = serde_json::json!("true");
        assert!(serde_json::from_value::<Lightmap>(value).is_err());
        for scale in [0.0, -1.0, f32::INFINITY, f32::NAN] {
            assert!(Lightmap { scale, ..map }.validate().is_err());
        }
        map.uv_transform[2] = 0.75;
        assert!(map.validate().is_err());

        assert!(Lightmap::supports_dual_state(D2, Rgba8Unorm, 2));
        assert!(Lightmap::supports_dual_state(D2, Rgba8Unorm, 4096));
        assert!(Lightmap::supports_dual_state(D2, Astc4x4Unorm, 1024));
        for (dim, format, width) in [
            (D2, Rgba8Unorm, 0),
            (D2, Rgba8Unorm, 3),
            (D2, Rgba8UnormSrgb, 8),
            (D2, Rgba16Float, 8),
            (D2, Bc5RgUnorm, 8),
            (D2, Bc7RgbaUnorm, 12),
            (Cube, Rgba8Unorm, 8),
            (D2Array, Rgba8Unorm, 8),
        ] {
            assert!(!Lightmap::supports_dual_state(dim, format, width));
        }
    }

    #[test]
    fn interior_lighting_roundtrip_and_invalid_placements() {
        let tex = AssetUid::deterministic("test", "GI");
        let renderer = MeshRendererData {
            material_overrides: vec![],
            mesh: AssetUid::deterministic("test", "desk"),
            cast_shadow: true,
            receive_shadow: true,
            reflection_plane: None,
            render_layer_mask: DEFAULT_RENDER_LAYER_MASK,
            lightmap: Some(Lightmap {
                texture: tex,
                uv_transform: [0.25, 0.25, 0.5, 0.5],
                scale: 13.6,
                dual_state: false,
                baked_model: Some([
                    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
                ]),
            }),
        };
        let mut scene = SceneAsset {
            models: Default::default(),
            world_partition: None,
            lighting_path: Default::default(),
            name: "Study".into(),
            post_process: PostProcessSettings {
                local_exposure: true,
                ..Default::default()
            },
            entities: vec![
                RenderBundle {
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
                }
                .record(1),
            ],
        };
        let verify = |scene: &SceneAsset, version: u32| {
            let payload = scene.encode().unwrap();
            assert_eq!(&payload[8..12], &version.to_le_bytes());
            assert_eq!(SceneAsset::decode(&payload).unwrap(), *scene);
            assert!(scene.dependencies().contains(&tex));
        };
        verify(&scene, ECS_SCENE_VERSION);
        let row = &mut scene.entities[0];
        row.components.get_mut("falx.mesh_renderer").unwrap()["reflection_plane"] =
            serde_json::json!([0., 1., 0., -0.78]);
        row.put(LightData {
            kind: LightKind::Rect,
            rect_size: [1.8, 2.9],
            baked_diffuse: 0.75,
            flicker: 0.04,
            ..Default::default()
        });
        verify(&scene, ECS_SCENE_VERSION);
        let mut invalid = scene.encode().unwrap();
        invalid[8..12].copy_from_slice(&7u32.to_le_bytes());
        assert!(SceneAsset::decode(&invalid).is_err());
        for plane in [[0., 2., 0., 0.], [0.; 4], [0., 1., 0., f32::NAN]] {
            scene.entities[0]
                .components
                .get_mut("falx.mesh_renderer")
                .unwrap()["reflection_plane"] = serde_json::json!(plane);
            assert!(scene.encode().is_err());
        }
        let mr = scene.entities[0]
            .components
            .get_mut("falx.mesh_renderer")
            .unwrap();
        mr.as_object_mut().unwrap().remove("reflection_plane");
        mr["lightmap"]["uv_transform"][2] = serde_json::json!(0.9);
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
    fn baked_lighting_dual_states_roundtrip_and_require_consistent_visibility() {
        let mut grid = Writer::default();
        grid.bytes(b"FLXIRR02");
        for f in [-2., 0., 1., 1., 0.5, 0.5, 1., 0.75, 2., 2., 2., 0.12] {
            grid.f32(f);
        }
        for red in [1., 0.1] {
            for _ in 0..8 * 6 {
                for f in [red, 0.5, 0.2, 2.] {
                    grid.f32(f);
                }
            }
        }
        let volume = IrradianceVolume::decode(&grid.0).unwrap();
        assert_eq!(volume.gpu_bytes().len(), 48 + 2 * 8 * 96);
        assert!(IrradianceVolume::decode(&grid.0[..56 + 8 * 96]).is_err());
        let end = grid.0.len();
        grid.0[end - 4..].copy_from_slice(&0.25f32.to_le_bytes());
        assert!(IrradianceVolume::decode(&grid.0).is_err());

        let mut raw = Writer::default();
        raw.bytes(ReflectionAtlas::DUAL_MAGIC);
        let layout = ReflectionAtlas::layout(1, 16).unwrap();
        for value in layout {
            raw.u32(value);
        }
        for f in [0., 0., 0., 1., -1., -1., -1., 0.1, 1., 1., 1., 0.] {
            raw.f32(f);
        }
        raw.bytes(&vec![0; layout[2] as usize * 16]);
        assert!(ReflectionAtlas::decode(&raw.0).is_err());
        raw.bytes(&vec![0; layout[2] as usize * 16]);
        let atlas = ReflectionAtlas::decode(&raw.0).unwrap();
        let end = raw.0.len();
        raw.0[end - 2..].copy_from_slice(&0x7fffu16.to_le_bytes());
        assert!(ReflectionAtlas::decode(&raw.0).is_err());
        let mut lut = sample_cube_tex(2);
        lut.dimension = CookedTextureDimension::D2;
        lut.layers = 1;
        lut.mips[0].data.truncate(2 * 2 * 8);
        let ibl = IblAsset {
            skybox: sample_cube_tex(2),
            irradiance: sample_cube_tex(2),
            prefilter: sample_cube_tex(2),
            brdf_lut: lut,
            irradiance_volume: Some(volume),
            local_reflections: Some(atlas),
        };
        assert_eq!(IblAsset::decode(&ibl.encode().unwrap()).unwrap(), ibl);
    }

    #[test]
    fn local_reflection_atlas_checks_dimensions_descriptors_and_complete_pixels() {
        let mut raw = Writer::default();
        raw.bytes(ReflectionAtlas::MAGIC);
        let layout = ReflectionAtlas::layout(1, 16).unwrap();
        assert_eq!(layout, [1, 16, (18 * 18 + 10 * 10 + 6 * 6) / 2, 2]);
        for field in layout {
            raw.u32(field);
        }
        for v in [0., 0., 0., 1., -2., -1., -1., 0.1, 2., 1., 1., 1.] {
            raw.f32(v);
        }
        raw.bytes(&vec![0; layout[2] as usize * 16]);
        let atlas = ReflectionAtlas::decode(&raw.0).unwrap();
        assert_eq!(atlas.gpu_bytes(), &raw.0[8..]);
        for (count, size) in [(0, 16), (9, 16), (4, 0), (1, 33), (8, 1024)] {
            assert!(ReflectionAtlas::layout(count, size).is_err());
        }
        for (i, word) in [
            (0, 0), (2, 0), (3, 1), (4, f32::NAN.to_bits()), (8, 0),
            (11, 0), (15, (-1f32).to_bits()), (16, 0x7c00),
        ] {
            let mut bad = raw.0.clone();
            bad[8 + i * 4..12 + i * 4].copy_from_slice(&word.to_le_bytes());
            assert!(ReflectionAtlas::decode(&bad).is_err(), "field {i}");
        }
        assert!(ReflectionAtlas::decode(&raw.0[..raw.0.len() - 1]).is_err());
        raw.u8(0);
        assert!(ReflectionAtlas::decode(&raw.0).is_err());
    }

    #[test]
    fn irradiance_volume_preserves_legacy_ibl_and_rejects_bad_grids() {
        let mut lut = sample_cube_tex(2);
        lut.dimension = CookedTextureDimension::D2;
        lut.layers = 1;
        lut.mips[0].data.truncate(2 * 2 * 8);
        let mut ibl = IblAsset {
            skybox: sample_cube_tex(2),
            irradiance: sample_cube_tex(2),
            prefilter: sample_cube_tex(2),
            brdf_lut: lut,
            irradiance_volume: None,
            local_reflections: None,
        };
        let legacy = ibl.encode().unwrap();
        assert_eq!(IblAsset::decode(&legacy).unwrap(), ibl);
        let mut sidecar = Writer::default();
        sidecar.bytes(b"FLXIRR01");
        for f in [-2., 0., 1., 1., 0.5, 0.5, 1., 0.75, 2., 2., 2., 0.12] {
            sidecar.f32(f);
        }
        for _ in 0..8 * 6 {
            for f in [1., 0.5, 0.2, 2.] {
                sidecar.f32(f);
            }
        }
        let volume = IrradianceVolume::decode(&sidecar.0).unwrap();
        assert_eq!(volume.gpu_bytes(), &sidecar.0[8..]);
        ibl.irradiance_volume = Some(volume);
        let mut extended = legacy;
        extended.extend_from_slice(&sidecar.0);
        assert_eq!(ibl.encode().unwrap(), extended);
        assert_eq!(IblAsset::decode(&extended).unwrap(), ibl);
        for (index, value) in [
            (0, f32::NAN), (3, -1.), (4, 0.), (7, -1.), (8, 2.5),
            (9, 1.), (10, 1e20), (11, 2.), (12, -0.1), (15, f32::INFINITY),
        ] {
            let mut bad = sidecar.0.clone();
            bad[8 + 4 * index..12 + 4 * index].copy_from_slice(&value.to_le_bytes());
            assert!(IrradianceVolume::decode(&bad).is_err(), "field {index}");
        }
        for count in [1, 8, 56, sidecar.0.len() - 1] {
            assert!(IrradianceVolume::decode(&sidecar.0[..count]).is_err());
        }
        extended.push(0);
        assert!(IblAsset::decode(&extended).is_err());
        sidecar.0[7] = b'2';
        assert!(IrradianceVolume::decode(&sidecar.0).is_err());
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
                slot_id: "main".into(),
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
            irradiance_volume: None,
            local_reflections: None,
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

        let mut mat = ResolvedMaterialV2::default_standard_lit();
        mat.textures.insert("base_color_map".into(), Some(tex_uid));
        assert_eq!(
            ResolvedMaterialV2::decode(&mat.encode().unwrap()).unwrap(),
            mat
        );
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
            models: Default::default(),
            world_partition: None,
            lighting_path: Default::default(),
            post_process: Default::default(),
            name: "SmallScene".into(),
            entities: vec![
                RenderBundle {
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
                }
                .record(2),
                RenderBundle {
                    id: 2,
                    parent: Some(1),
                    name: "Hero".into(),
                    transform: Transform {
                        translation: [0.0, 1.0, 0.0],
                        ..Default::default()
                    },
                    visible: true,
                    mesh_renderer: Some(MeshRendererData {
                        material_overrides: vec![MaterialOverride {
                            slot: "main".into(),
                            material: mat_uid,
                            lod: None,
                        }],
                        mesh: mesh_uid,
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
                }
                .record(3),
            ],
        };
        assert_eq!(SceneAsset::decode(&scene.encode().unwrap()).unwrap(), scene);
        assert_eq!(scene.dependencies().len(), 4);
    }
}
