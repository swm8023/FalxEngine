//! Shader 2.0 binary library (`FLXSHD02`), end-to-end reflection layout,
//! capability flags, and separated editor UI schema.

use super::MAX_ENTRY;
use super::material_v2::{MaterialRenderState, MaterialSamplerDesc, ParamValue};
use super::shader::{
    Binding, BindingKind, CANONICAL_DEFERRED_OBJECT_STORAGE_GROUP2,
    CANONICAL_FORWARD_OBJECT_STORAGE_GROUP2, CANONICAL_MINIMAL_OBJECT_STORAGE_GROUP2,
    CanonicalBindingSpec, EffectiveBinding, EntryInput, Stage, VariantValue,
};
use super::uid::AssetUid;
use crate::foundation::{
    Error, Result,
    binary::{Blake3, Reader, Writer, blake3_256, blake3_u64},
    ensure,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

pub const SHADER_LIB_V2_MAGIC: &[u8; 8] = b"FLXSHD02";
// v7 adds compiler-reflected `ShaderCapabilities::transmission` metadata (replacing
// hardcoded StandardLit parameter/texture checks) and wraps deferred planar receivers
// in `struct PlanarReceivers` for full CPU-GPU layout contract validation.
pub const SHADER_LIB_V2_VERSION: u32 = 7;
pub const MAX_SHADER_NAME: usize = 512;
pub const MAX_TEXT_FIELD: usize = 4096;

/// Reflection-driven shader usage domain separating 3D material-assignable Surface shaders
/// from internal pipeline / post-process / UI / skybox / compute shaders.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum ShaderDomain {
    #[default]
    Surface = 0,
    System = 1,
    PostProcess = 2,
    Ui = 3,
    Skybox = 4,
    Compute = 5,
}

impl ShaderDomain {
    pub fn parse_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "surface" | "material" => Some(Self::Surface),
            "system" | "internal" => Some(Self::System),
            "post_process" | "postprocess" | "post" => Some(Self::PostProcess),
            "ui" | "ui_2d" => Some(Self::Ui),
            "skybox" | "sky" => Some(Self::Skybox),
            "compute" => Some(Self::Compute),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Surface => "surface",
            Self::System => "system",
            Self::PostProcess => "post_process",
            Self::Ui => "ui",
            Self::Skybox => "skybox",
            Self::Compute => "compute",
        }
    }

    pub const fn is_surface(self) -> bool {
        matches!(self, Self::Surface)
    }

    /// Infers `ShaderDomain` for explicit `[passes.*]` system manifests from their pass roles.
    pub fn infer_from_roles(roles: &[&str]) -> Self {
        if roles.iter().any(|r| r.starts_with("post_") || *r == "tone_map" || *r == "opaque_snapshot") {
            Self::PostProcess
        } else if roles.iter().any(|r| *r == "ui_2d") {
            Self::Ui
        } else if roles.iter().any(|r| *r == "skybox") {
            Self::Skybox
        } else if roles
            .iter()
            .any(|r| matches!(*r, "skinning" | "build_light_tiles" | "compute" | "compute_check"))
        {
            Self::Compute
        } else {
            Self::System
        }
    }
}

/// Injection stage for programmable `domain(post_process)` (`eval_post`) shaders.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum PostStage {
    /// After opaque geometry and skybox, before `OpaqueSnapshot` and `TransparentFeature`.
    BeforeTransparency = 0,
    /// After transparency and native HDR post passes, immediately before tone mapping / color grading.
    #[default]
    BeforeTonemap = 1,
    /// After tone mapping / color grading, immediately before final display output.
    AfterTonemap = 2,
}

impl PostStage {
    pub fn parse_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "before_transparency" | "before_translucency" | "after_opaque" => {
                Some(Self::BeforeTransparency)
            }
            "before_tonemap" | "before_tonemapping" | "before_color" => Some(Self::BeforeTonemap),
            "after_tonemap" | "after_tonemapping" | "after_color" => Some(Self::AfterTonemap),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BeforeTransparency => "before_transparency",
            Self::BeforeTonemap => "before_tonemap",
            Self::AfterTonemap => "after_tonemap",
        }
    }
}

/// Shading Model ID matching `falx::gbuffer` 4-bit GBuffer encoding + Forward-only `CustomForward`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum ShadingModelId {
    Unlit = 0,
    #[default]
    DefaultLit = 1,
    ClearCoat = 2,
    Cloth = 3,
    Anisotropic = 4,
    Foliage = 5,
    SpecularTint = 6,
    Subsurface = 7,
    /// Custom Forward lighting hook (`eval_custom_lighting`); never writes GBuffer.
    CustomForward = 255,
}

impl ShadingModelId {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Unlit),
            1 => Ok(Self::DefaultLit),
            2 => Ok(Self::ClearCoat),
            3 => Ok(Self::Cloth),
            4 => Ok(Self::Anisotropic),
            5 => Ok(Self::Foliage),
            6 => Ok(Self::SpecularTint),
            7 => Ok(Self::Subsurface),
            255 => Ok(Self::CustomForward),
            _ => Err(Error(format!("unknown shading model id {v}"))),
        }
    }

    pub fn parse_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "unlit" => Some(Self::Unlit),
            "default_lit" | "lit" | "standard_lit" => Some(Self::DefaultLit),
            "clear_coat" | "clearcoat" => Some(Self::ClearCoat),
            "cloth" => Some(Self::Cloth),
            "anisotropic" | "aniso" => Some(Self::Anisotropic),
            "foliage" => Some(Self::Foliage),
            "specular_tint" | "speculartint" => Some(Self::SpecularTint),
            "subsurface" | "sss" | "skin" => Some(Self::Subsurface),
            "custom_forward" | "custom" => Some(Self::CustomForward),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unlit => "unlit",
            Self::DefaultLit => "default_lit",
            Self::ClearCoat => "clear_coat",
            Self::Cloth => "cloth",
            Self::Anisotropic => "anisotropic",
            Self::Foliage => "foliage",
            Self::SpecularTint => "specular_tint",
            Self::Subsurface => "subsurface",
            Self::CustomForward => "custom_forward",
        }
    }

    pub fn supports_deferred(self) -> bool {
        !matches!(self, Self::CustomForward)
    }
}

/// Reflected WGSL parameter scalar/vector/matrix type for `MaterialParams` packing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum ParamType {
    F32 = 0,
    I32 = 1,
    U32 = 2,
    Bool = 3,
    Vec2 = 4,
    Vec3 = 5,
    Vec4 = 6,
    Mat4 = 7,
}

impl ParamType {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::F32),
            1 => Ok(Self::I32),
            2 => Ok(Self::U32),
            3 => Ok(Self::Bool),
            4 => Ok(Self::Vec2),
            5 => Ok(Self::Vec3),
            6 => Ok(Self::Vec4),
            7 => Ok(Self::Mat4),
            _ => Err(Error(format!("unknown param type {v}"))),
        }
    }

    /// WGSL storage buffer alignment in bytes (`Bool` is stored as `u32` in GPU storage buffers).
    pub const fn wgsl_align(self) -> u32 {
        match self {
            Self::F32 | Self::I32 | Self::U32 | Self::Bool => 4,
            Self::Vec2 => 8,
            Self::Vec3 | Self::Vec4 | Self::Mat4 => 16,
        }
    }

    /// WGSL storage buffer byte size (`Bool` is stored as 4-byte `u32`).
    pub const fn wgsl_size(self) -> u32 {
        match self {
            Self::F32 | Self::I32 | Self::U32 | Self::Bool => 4,
            Self::Vec2 => 8,
            Self::Vec3 => 12,
            Self::Vec4 => 16,
            Self::Mat4 => 64,
        }
    }

    pub const fn wgsl_storage_type(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::I32 => "i32",
            Self::U32 | Self::Bool => "u32",
            Self::Vec2 => "vec2<f32>",
            Self::Vec3 => "vec3<f32>",
            Self::Vec4 => "vec4<f32>",
            Self::Mat4 => "mat4x4<f32>",
        }
    }

    pub fn parse_wgsl_type(ty: &str) -> Option<Self> {
        match ty.trim() {
            "f32" => Some(Self::F32),
            "i32" => Some(Self::I32),
            "u32" => Some(Self::U32),
            "bool" => Some(Self::Bool),
            "vec2<f32>" | "vec2f" => Some(Self::Vec2),
            "vec3<f32>" | "vec3f" => Some(Self::Vec3),
            "vec4<f32>" | "vec4f" => Some(Self::Vec4),
            "mat4x4<f32>" | "mat4x4f" => Some(Self::Mat4),
            _ => None,
        }
    }

    pub fn default_value(self) -> ParamValue {
        match self {
            Self::F32 => ParamValue::F32(0.0),
            Self::I32 => ParamValue::I32(0),
            Self::U32 => ParamValue::U32(0),
            Self::Bool => ParamValue::Bool(false),
            Self::Vec2 => ParamValue::Vec2([0.0; 2]),
            Self::Vec3 => ParamValue::Vec3([0.0; 3]),
            Self::Vec4 => ParamValue::Vec4([0.0; 4]),
            Self::Mat4 => ParamValue::Mat4([
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ]),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum TextureDim {
    #[default]
    D2 = 0,
    Cube = 1,
    D2Array = 2,
    D3 = 3,
}

impl TextureDim {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::D2),
            1 => Ok(Self::Cube),
            2 => Ok(Self::D2Array),
            3 => Ok(Self::D3),
            _ => Err(Error(format!("unknown texture dim {v}"))),
        }
    }

    pub fn to_binding_kind(self) -> BindingKind {
        match self {
            Self::D2 => BindingKind::Texture2D,
            Self::Cube => BindingKind::TextureCube,
            Self::D2Array => BindingKind::Texture2DArray,
            Self::D3 => BindingKind::Texture3D,
        }
    }

    pub fn wgsl_type(self) -> &'static str {
        match self {
            Self::D2 => "texture_2d<f32>",
            Self::Cube => "texture_cube<f32>",
            Self::D2Array => "texture_2d_array<f32>",
            Self::D3 => "texture_3d<f32>",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum TextureFallback {
    #[default]
    White = 0,
    Black = 1,
    FlatNormal = 2,
    Orm = 3,
    ErrorMagenta = 4,
}

impl TextureFallback {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::White),
            1 => Ok(Self::Black),
            2 => Ok(Self::FlatNormal),
            3 => Ok(Self::Orm),
            4 => Ok(Self::ErrorMagenta),
            _ => Err(Error(format!("unknown texture fallback {v}"))),
        }
    }

    pub fn parse_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "white" => Some(Self::White),
            "black" => Some(Self::Black),
            "flat_normal" | "normal" => Some(Self::FlatNormal),
            "orm" | "metal_rough" => Some(Self::Orm),
            "error" | "error_magenta" | "magenta" => Some(Self::ErrorMagenta),
            _ => None,
        }
    }
}

/// Engine-provided static shared samplers bound once in `@group(0)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum StaticSamplerKind {
    #[default]
    LinearRepeat = 0,
    LinearClamp = 1,
    NearestClamp = 2,
    AnisoRepeat = 3,
}

impl StaticSamplerKind {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::LinearRepeat),
            1 => Ok(Self::LinearClamp),
            2 => Ok(Self::NearestClamp),
            3 => Ok(Self::AnisoRepeat),
            _ => Err(Error(format!("unknown static sampler kind {v}"))),
        }
    }

    pub fn parse_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "linear_repeat" | "sampler_linear_repeat" => Some(Self::LinearRepeat),
            "linear_clamp" | "sampler_linear_clamp" => Some(Self::LinearClamp),
            "nearest_clamp" | "sampler_nearest_clamp" => Some(Self::NearestClamp),
            "aniso_repeat" | "sampler_aniso_repeat" => Some(Self::AnisoRepeat),
            _ => None,
        }
    }

    pub fn wgsl_name(self) -> &'static str {
        match self {
            Self::LinearRepeat => "sampler_linear_repeat",
            Self::LinearClamp => "sampler_linear_clamp",
            Self::NearestClamp => "sampler_nearest_clamp",
            Self::AnisoRepeat => "sampler_aniso_repeat",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SamplerRef {
    Static(StaticSamplerKind),
    Custom(String),
}

impl Default for SamplerRef {
    fn default() -> Self {
        Self::Static(StaticSamplerKind::LinearRepeat)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReflectedParam {
    pub name: String,
    pub ty: ParamType,
    pub offset: u32,
    pub size: u32,
    pub default_bytes: Vec<u8>,
}

/// Pre-resolved O(1) material parameter index tied to a `MaterialLayout::layout_hash`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParamId {
    pub layout_hash: u64,
    pub index: u16,
    pub ty: ParamType,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReflectedTexture {
    pub name: String,
    pub binding: u32,
    pub dim: TextureDim,
    pub default_fallback: TextureFallback,
    pub expected_srgb: bool,
    pub sampler_ref: SamplerRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReflectedSampler {
    pub name: String,
    pub binding: u32,
    pub default_desc: MaterialSamplerDesc,
}

/// Complete `@group(1)` GPU layout contract shared identically by `falx-shader-build`,
/// `MaterialHeap`, and `falx-editor`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialLayout {
    pub layout_hash: u64,
    pub stride_bytes: u32,
    pub params: Vec<ReflectedParam>,
    pub textures: Vec<ReflectedTexture>,
    pub samplers: Vec<ReflectedSampler>,
}

#[derive(Clone, Debug)]
pub struct ParamDeclInput {
    pub name: String,
    pub ty: ParamType,
    pub default_value: ParamValue,
}

impl MaterialLayout {
    /// Packs material parameters by WGSL alignment & size descending (with deterministic name tie-break),
    /// eliminating std140/storage padding holes and rounding stride up to 16-byte alignment.
    pub fn build(
        decls: &[ParamDeclInput],
        textures: Vec<ReflectedTexture>,
        samplers: Vec<ReflectedSampler>,
    ) -> Result<Self> {
        let mut sorted: Vec<&ParamDeclInput> = decls.iter().collect();
        sorted.sort_by(|a, b| {
            b.ty.wgsl_align()
                .cmp(&a.ty.wgsl_align())
                .then_with(|| b.ty.wgsl_size().cmp(&a.ty.wgsl_size()))
                .then_with(|| a.name.cmp(&b.name))
        });

        let mut params = Vec::with_capacity(sorted.len());
        let mut cursor = 0u32;
        for decl in sorted {
            ensure(
                decl.default_value.param_type() == decl.ty,
                "parameter default value type mismatch",
            )?;
            let align = decl.ty.wgsl_align();
            let size = decl.ty.wgsl_size();
            cursor = (cursor + align - 1) & !(align - 1);
            let default_bytes = decl.default_value.to_gpu_bytes();
            ensure(default_bytes.len() == size as usize, "invalid packed byte size")?;
            params.push(ReflectedParam {
                name: decl.name.clone(),
                ty: decl.ty,
                offset: cursor,
                size,
                default_bytes,
            });
            cursor += size;
        }
        // Minimum 16 bytes so storage buffer struct is always non-empty and 16-byte aligned.
        let stride_bytes = ((cursor.max(16) + 15) & !15).max(16);

        let mut layout = Self {
            layout_hash: 0,
            stride_bytes,
            params,
            textures,
            samplers,
        };
        layout.layout_hash = layout.compute_hash();
        Ok(layout)
    }

    pub fn compute_hash(&self) -> u64 {
        let mut w = Writer::default();
        w.u32(self.stride_bytes);
        w.u32(self.params.len() as u32);
        for p in &self.params {
            w.string(&p.name);
            w.u8(p.ty as u8);
            w.u32(p.offset);
            w.u32(p.size);
        }
        w.u32(self.textures.len() as u32);
        for t in &self.textures {
            w.string(&t.name);
            w.u32(t.binding);
            w.u8(t.dim as u8);
        }
        w.u32(self.samplers.len() as u32);
        for s in &self.samplers {
            w.string(&s.name);
            w.u32(s.binding);
        }
        blake3_u64(&w.0)
    }

    pub fn default_gpu_bytes(&self) -> Vec<u8> {
        let mut buf = vec![0u8; self.stride_bytes as usize];
        for p in &self.params {
            let start = p.offset as usize;
            let end = start + p.size as usize;
            if end <= buf.len() && p.default_bytes.len() == p.size as usize {
                buf[start..end].copy_from_slice(&p.default_bytes);
            }
        }
        buf
    }

    /// Resolves a parameter name into a pre-validated O(1) [`ParamId`].
    pub fn param_id(&self, name: &str) -> Option<ParamId> {
        self.params.iter().enumerate().find_map(|(i, p)| {
            (p.name == name).then_some(ParamId {
                layout_hash: self.layout_hash,
                index: i as u16,
                ty: p.ty,
            })
        })
    }

    /// Resolves a [`ParamId`] back to its reflected metadata after verifying layout identity.
    pub fn param_by_id(&self, id: ParamId) -> Result<&ReflectedParam> {
        ensure(
            id.layout_hash == self.layout_hash,
            "ParamId belongs to a different shader MaterialLayout",
        )?;
        self.params
            .get(id.index as usize)
            .filter(|p| p.ty == id.ty)
            .ok_or_else(|| Error(format!("stale or invalid ParamId index {}", id.index)))
    }

    /// Validates and patches a single parameter directly into a packed `MaterialHeap` byte buffer.
    pub fn write_param_bytes(
        &self,
        id: ParamId,
        value: &ParamValue,
        dst: &mut [u8],
    ) -> Result<()> {
        let p = self.param_by_id(id)?;
        ensure(
            value.param_type() == p.ty,
            &format!(
                "material parameter '{}' expects {:?}, got {:?}",
                p.name,
                p.ty,
                value.param_type()
            ),
        )?;
        let bytes = value.to_gpu_bytes();
        let start = p.offset as usize;
        let end = start + p.size as usize;
        ensure(
            bytes.len() == p.size as usize && end <= dst.len(),
            &format!("material parameter '{}' out of layout bounds", p.name),
        )?;
        dst[start..end].copy_from_slice(&bytes);
        Ok(())
    }

    pub fn has_texture(&self, slot: &str) -> bool {
        self.textures.iter().any(|t| t.name == slot)
    }

    pub fn has_sampler(&self, slot: &str) -> bool {
        self.samplers.iter().any(|s| s.name == slot)
    }

    /// Reflection-driven generic CPU-to-GPU parameter packer (zero hardcoded parameter names).
    pub fn pack_material_bytes(&self, values: &BTreeMap<String, ParamValue>) -> Vec<u8> {
        let mut buf = self.default_gpu_bytes();
        for p in &self.params {
            if let Some(val) = values.get(&p.name)
                && val.param_type() == p.ty
            {
                let raw = val.to_gpu_bytes();
                let start = p.offset as usize;
                let end = start + p.size as usize;
                if end <= buf.len() && raw.len() == p.size as usize {
                    buf[start..end].copy_from_slice(&raw);
                }
            }
        }
        buf
    }

    pub fn param_index(&self, name: &str) -> Option<usize> {
        self.params.iter().position(|p| p.name == name)
    }
}

/// Bitmask of reflected vertex attribute streams consumed by a shader variant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VertexStreamMask(pub u32);

impl VertexStreamMask {
    pub const POSITION: u32 = 1 << 0;
    pub const NORMAL: u32 = 1 << 1;
    pub const TANGENT: u32 = 1 << 2;
    pub const UV0: u32 = 1 << 3;
    pub const UV1: u32 = 1 << 4;
    pub const COLOR: u32 = 1 << 5;
    pub const EXTRA: u32 = 1 << 6;
    pub const DRAW_IDS: u32 = 1 << 7;
    pub const PREV_POSITION: u32 = 1 << 8;

    pub fn contains(self, bit: u32) -> bool {
        (self.0 & bit) == bit
    }
}

/// Reflected scalar component reference inside `MaterialParams` (`param` + optional vector component `0..=3`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpticalFieldRef {
    pub param: String,
    #[serde(default)]
    pub component: Option<u8>,
}

/// Compiler-reflected transmission capability metadata for a shader variant.
/// Eliminates hardcoded `StandardLit` UID, parameter, and texture-name checks in runtime queue routing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransmissionCaps {
    /// True iff this specialized variant's fragment stage writes a non-zero `SurfaceData.transmission`.
    pub enabled: bool,
    /// Optional `MaterialParams` `f32` field controlling transmission amount (`> 0.0` activates transmission).
    /// When `None` and `enabled == true`, transmission is always active for this variant.
    #[serde(default)]
    pub amount_param: Option<String>,
    /// Optional `MaterialParams` `f32` field driving `SurfaceData.metallic` (`>= 1.0` suppresses
    /// dielectric transmission unless overridden by `metallic_texture`).
    #[serde(default)]
    pub metallic_param: Option<String>,
    /// Optional `@material_texture` slot name participating in `SurfaceData.metallic`.
    #[serde(default)]
    pub metallic_texture: Option<String>,
    /// Optional `MaterialParams` `f32` field driving `SurfaceData.ior`.
    #[serde(default)]
    pub ior_param: Option<String>,
    /// Optional `MaterialParams` fields driving optical lens refraction parameters.
    #[serde(default)]
    pub thickness_param: Option<OpticalFieldRef>,
    #[serde(default)]
    pub attenuation_distance_param: Option<OpticalFieldRef>,
    #[serde(default)]
    pub lens_radius_param: Option<OpticalFieldRef>,
    #[serde(default)]
    pub dispersion_param: Option<OpticalFieldRef>,
}

/// Compiler-reflected per-variant capability flags driving zero-hardcoded RenderGraph routing
/// and safe Default geometric pass fallback.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShaderCapabilities {
    pub shading_model: ShadingModelId,
    pub supports_deferred: bool,
    pub has_wpo: bool,
    pub has_alpha_clip: bool,
    pub has_pdo: bool,
    pub needs_prev_frame: bool,
    pub is_transparent: bool,
    /// Strictly true iff `!has_wpo && !has_alpha_clip && !has_pdo && !is_transparent`.
    pub can_fallback_default_shadow_depth: bool,
    /// Strictly true iff `can_fallback_default_shadow_depth && !is_skinned`.
    pub can_fallback_default_velocity: bool,
    pub vertex_streams: VertexStreamMask,
    /// Indices into `MaterialLayout::params` that survived dead-branch pruning.
    pub active_params: Vec<u16>,
    /// Indices into `MaterialLayout::textures` that survived dead-branch pruning.
    pub active_textures: Vec<u16>,
    /// Compiler-reflected transmission/optical-lens metadata for this variant.
    #[serde(default)]
    pub transmission: TransmissionCaps,
}

impl ShaderCapabilities {
    pub fn recompute_fallback_gates(&mut self, is_skinned: bool) {
        self.can_fallback_default_shadow_depth =
            !self.has_wpo && !self.has_alpha_clip && !self.has_pdo && !self.is_transparent;
        self.can_fallback_default_velocity = self.can_fallback_default_shadow_depth && !is_skinned;
        self.supports_deferred = self.shading_model.supports_deferred() && !self.is_transparent;
    }
}

/// Separated editor-only UI metadata block (stripped from release cooks).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiWidgetKind {
    Default,
    Slider { min: f32, max: f32 },
    Color { hdr: bool },
    Enum { labels: Vec<String> },
    ChannelMask,
    MixVec { channels: Vec<MixVecChannel> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MixVecChannel {
    pub label: String,
    pub min: Option<f32>,
    pub max: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiParamSchema {
    pub name: String,
    pub display_name: String,
    pub group: String,
    pub order: i32,
    pub tooltip: String,
    pub hidden: bool,
    pub visible_if: Option<String>,
    pub widget: UiWidgetKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_meta: Option<crate::foundation::property_meta::PropertyUiMeta>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiTextureSchema {
    pub name: String,
    pub display_name: String,
    pub group: String,
    pub order: i32,
    pub tooltip: String,
    pub channel_hints: [Option<String>; 4],
    pub bind_keyword: Option<String>,
    pub hidden: bool,
    pub visible_if: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiKeywordOption {
    pub value: VariantValue,
    pub name: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiKeywordSchema {
    pub name: String,
    pub display_name: String,
    pub group: String,
    pub order: i32,
    pub tooltip: String,
    pub locked_for_children: bool,
    pub default_value: VariantValue,
    pub allowed_values: Vec<VariantValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<UiKeywordOption>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_if: Option<String>,
    #[serde(default)]
    pub surface_option: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiGroupMeta {
    pub name: String,
    pub order: i32,
}

/// Optional editor-only semantic descriptor for per-entity `Object.custom_data` (`slot0` / `slot1`,
/// 32 B total) parsed from `@custom_data` annotations in `.wesl`. Stripped from release cooks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiCustomDataField {
    pub name: String,
    pub display_name: String,
    /// `0` maps to `Object.custom_data[0]`, `1` maps to `Object.custom_data[1]`.
    pub slot: u8,
    /// Swizzle within the vec4: e.g. `"x"`, `"xy"`, `"xyz"`, `"xyzw"`, `"rgb"`, `"rgba"`.
    pub components: String,
    #[serde(default)]
    pub tooltip: String,
    pub widget: UiWidgetKind,
    #[serde(default)]
    pub default_value: Vec<f32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShaderUiSchema {
    pub shader_uid: AssetUid,
    pub display_name: String,
    #[serde(default)]
    pub domain: ShaderDomain,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_stage: Option<PostStage>,
    #[serde(default)]
    pub post_order: i32,
    pub shading_model: ShadingModelId,
    pub lock_static_switches: bool,
    pub default_render_state: MaterialRenderState,
    pub groups: Vec<UiGroupMeta>,
    pub params: Vec<UiParamSchema>,
    pub textures: Vec<UiTextureSchema>,
    pub keywords: Vec<UiKeywordSchema>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_data: Vec<UiCustomDataField>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StageBlobPayload {
    Wgsl(String),
    Dxil(Vec<u8>),
    Spirv(Vec<u32>),
}

/// Blake3-deduplicated compiled stage bytecode/WGSL blob.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageBlob {
    pub hash: [u8; 32],
    pub payload: StageBlobPayload,
}

impl StageBlob {
    pub fn from_wgsl(wgsl: String) -> Self {
        let mut h = Blake3::new();
        h.update(b"WGSL\0");
        h.update(wgsl.as_bytes());
        Self {
            hash: h.finalize(),
            payload: StageBlobPayload::Wgsl(wgsl),
        }
    }

    pub fn from_dxil(bytes: Vec<u8>) -> Self {
        let mut h = Blake3::new();
        h.update(b"DXIL\0");
        h.update(&bytes);
        Self {
            hash: h.finalize(),
            payload: StageBlobPayload::Dxil(bytes),
        }
    }

    pub fn from_spirv(words: Vec<u32>) -> Self {
        let mut h = Blake3::new();
        h.update(b"SPV0\0");
        for &w in &words {
            h.update(&w.to_le_bytes());
        }
        Self {
            hash: h.finalize(),
            payload: StageBlobPayload::Spirv(words),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompiledStageRef {
    pub kind: Stage,
    pub entry: String,
    pub blob_index: u32,
    pub constants: Vec<(String, f64)>,
    pub inputs: Vec<EntryInput>,
    pub workgroup_size: [u32; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompiledVariant {
    pub pass: String,
    pub role: String,
    /// Canonical hash of `(pass, sorted_effective_values_for_inferred_scope)`.
    pub variant_key_hash: u64,
    pub values: BTreeMap<String, VariantValue>,
    pub bindings: Vec<Binding>,
    pub stages: Vec<CompiledStageRef>,
    pub capabilities: ShaderCapabilities,
    pub default_render_state: MaterialRenderState,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraPassDesc {
    pub name: String,
    pub role: String,
    pub render_state: MaterialRenderState,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShaderEntry {
    pub uid: AssetUid,
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub domain: ShaderDomain,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_stage: Option<PostStage>,
    #[serde(default)]
    pub post_order: i32,
    pub shading_model: ShadingModelId,
    pub lock_static_switches: bool,
    pub default_render_state: MaterialRenderState,
    pub layout: MaterialLayout,
    /// Auto-inferred keyword names referenced per pass (`pass_name -> sorted keyword names`).
    pub inferred_pass_keywords: BTreeMap<String, Vec<String>>,
    /// Default keyword values declared in `.wesl` (used by `ShaderIndex` for exact O(1) hash lookup).
    #[serde(default)]
    pub default_keywords: BTreeMap<String, VariantValue>,
    pub extra_passes: Vec<ExtraPassDesc>,
    pub variants: Vec<CompiledVariant>,
}

/// Computes canonical 64-bit lookup hash for `(pass_role, keyword_values)` filtered by inferred scope.
pub fn compute_variant_key_hash(
    pass: &str,
    values: &BTreeMap<String, VariantValue>,
    scope: Option<&[String]>,
) -> u64 {
    let mut w = Writer::default();
    w.string(pass);
    for (k, v) in values {
        if let Some(allowed) = scope
            && !allowed.iter().any(|name| name == k)
        {
            continue;
        }
        w.string(k);
        match v {
            VariantValue::Bool(b) => {
                w.u8(0);
                w.bool(*b);
            }
            VariantValue::Int(i) => {
                w.u8(1);
                w.i32(*i);
            }
            VariantValue::Enum(s) => {
                w.u8(2);
                w.string(s);
            }
        }
    }
    blake3_u64(&w.0)
}

/// Compact binary Shader 2.0 library (`FLXSHD02`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShaderLibraryV2 {
    pub blobs: Vec<StageBlob>,
    pub shaders: Vec<ShaderEntry>,
    pub ui_schemas: Option<Vec<ShaderUiSchema>>,
}

// Frame-time index key only. Keep the archive format and the stored layout,
// variant and stage hashes independent of this representation.
fn sign_str(h: &mut Blake3, value: &str) {
    h.update(&(value.len() as u32).to_le_bytes());
    h.update(value.as_bytes());
}

fn sign_keywords(h: &mut Blake3, keywords: &BTreeMap<String, VariantValue>) {
    h.update(&(keywords.len() as u32).to_le_bytes());
    for (name, value) in keywords {
        sign_str(h, name);
        match value {
            VariantValue::Bool(v) => h.update(&[0, u8::from(*v)]),
            VariantValue::Int(v) => {
                h.update(&[1]);
                h.update(&v.to_le_bytes());
            }
            VariantValue::Enum(v) => {
                h.update(&[2]);
                sign_str(h, v);
            }
        }
    }
}

// ShaderIndex caches these values for material routing and optical draws.
// Destructure the reflected fields so adding a new slot requires signing it.
fn sign_capabilities(h: &mut Blake3, caps: &ShaderCapabilities) {
    let TransmissionCaps {
        enabled,
        amount_param,
        metallic_param,
        metallic_texture,
        ior_param,
        thickness_param,
        attenuation_distance_param,
        lens_radius_param,
        dispersion_param,
    } = &caps.transmission;
    h.update(&[
        caps.shading_model as u8,
        u8::from(caps.supports_deferred),
        u8::from(caps.has_wpo),
        u8::from(caps.has_alpha_clip),
        u8::from(caps.has_pdo),
        u8::from(caps.needs_prev_frame),
        u8::from(caps.is_transparent),
        u8::from(caps.can_fallback_default_shadow_depth),
        u8::from(caps.can_fallback_default_velocity),
        u8::from(*enabled),
    ]);
    h.update(&caps.vertex_streams.0.to_le_bytes());
    for indices in [&caps.active_params, &caps.active_textures] {
        h.update(&(indices.len() as u32).to_le_bytes());
        for index in indices {
            h.update(&index.to_le_bytes());
        }
    }

    // Preserve slot identity even for absent names and scalar vs. component 0.
    let names = [amount_param, metallic_param, metallic_texture, ior_param];
    let fields = [
        thickness_param,
        attenuation_distance_param,
        lens_radius_param,
        dispersion_param,
    ];
    h.update(&names.map(|name| u8::from(name.is_some())));
    h.update(&fields.map(|field| u8::from(field.is_some())));
    for name in names.into_iter().flatten() {
        sign_str(h, name);
    }
    for field in fields.into_iter().flatten() {
        sign_str(h, &field.param);
        h.update(&[
            u8::from(field.component.is_some()),
            field.component.unwrap_or_default(),
        ]);
    }
}

// Reflected type strings are verbose and shared by many inputs and fields.
// Use only exact matches from this shader in this call. Unseen types beyond
// the fixed stack table are always hashed literally.
#[derive(Default)]
struct SignatureTypes<'a>([Option<&'a str>; 16]);

impl<'a> SignatureTypes<'a> {
    fn sign(&mut self, h: &mut Blake3, ty: &'a str) {
        for (index, slot) in self.0.iter_mut().enumerate() {
            match *slot {
                Some(known) if ty == known => {
                    h.update(&[index as u8]);
                    return;
                }
                None => {
                    *slot = Some(ty);
                    break;
                }
                _ => {}
            }
        }
        h.update(&[u8::MAX]);
        sign_str(h, ty);
    }
}

fn sign_bindings<'a>(
    h: &mut Blake3,
    bindings: &'a [Binding],
    previous: &[Binding],
    types: &mut SignatureTypes<'a>,
) {
    h.update(&(bindings.len() as u32).to_le_bytes());
    for (i, b) in bindings.iter().enumerate() {
        // Zero means exactly the same reflected binding at this position in
        // the preceding variant. No references or hashes survive this call.
        if previous.get(i) == Some(b) {
            h.update(&[0]);
            continue;
        }
        let kind = match b.kind {
            BindingKind::Uniform => 1,
            BindingKind::Storage { read_only: false } => 2,
            BindingKind::Storage { read_only: true } => 3,
            BindingKind::Texture2D => 4,
            BindingKind::Texture2DArray => 5,
            BindingKind::Texture3D => 6,
            BindingKind::TextureCube => 7,
            BindingKind::DepthTexture2D => 8,
            BindingKind::Sampler => 9,
            BindingKind::ComparisonSampler => 10,
        };
        h.update(&[kind, u8::from(b.minimum_size.is_some())]);
        if let Some(size) = b.minimum_size {
            h.update(&size.to_le_bytes());
        }
        h.update(&b.group.to_le_bytes());
        h.update(&b.binding.to_le_bytes());
        sign_str(h, &b.name);
        h.update(&(b.stages.len() as u32).to_le_bytes());
        for stage in &b.stages {
            h.update(&[*stage as u8]);
        }
        h.update(&(b.fields.len() as u32).to_le_bytes());
        for field in &b.fields {
            sign_str(h, &field.name);
            h.update(&field.offset.to_le_bytes());
            types.sign(h, &field.ty);
        }
    }
}

impl ShaderLibraryV2 {
    pub fn intern_blob(&mut self, blob: StageBlob) -> u32 {
        if let Some(idx) = self.blobs.iter().position(|b| b.hash == blob.hash) {
            return idx as u32;
        }
        let idx = self.blobs.len() as u32;
        self.blobs.push(blob);
        idx
    }

    pub fn strip_ui_schemas(&mut self) {
        self.ui_schemas = None;
    }

    pub fn shader_by_uid(&self, uid: AssetUid) -> Option<&ShaderEntry> {
        self.shaders.iter().find(|s| s.uid == uid)
    }

    pub fn ui_schema_by_uid(&self, uid: AssetUid) -> Option<&ShaderUiSchema> {
        self.ui_schemas
            .as_ref()
            .and_then(|list| list.iter().find(|s| s.shader_uid == uid))
    }

    /// Inserts or replaces a single shader entry and its UI schema (incremental editor hot reload).
    pub fn upsert_shader(
        &mut self,
        mut incoming: ShaderEntry,
        incoming_blobs: &[StageBlob],
        incoming_ui: Option<ShaderUiSchema>,
    ) -> Result<()> {
        let mut remap: HashMap<u32, u32> = HashMap::new();
        for variant in &mut incoming.variants {
            for stage in &mut variant.stages {
                let old_idx = stage.blob_index;
                let new_idx = if let Some(&mapped) = remap.get(&old_idx) {
                    mapped
                } else {
                    let blob = incoming_blobs
                        .get(old_idx as usize)
                        .ok_or_else(|| Error("invalid incoming blob index".into()))?
                        .clone();
                    let idx = self.intern_blob(blob);
                    remap.insert(old_idx, idx);
                    idx
                };
                stage.blob_index = new_idx;
            }
        }
        if let Some(existing) = self.shaders.iter_mut().find(|s| s.uid == incoming.uid) {
            *existing = incoming;
        } else {
            self.shaders.push(incoming);
        }
        if let Some(ui) = incoming_ui {
            let list = self.ui_schemas.get_or_insert_with(Vec::new);
            if let Some(existing) = list.iter_mut().find(|s| s.shader_uid == ui.shader_uid) {
                *existing = ui;
            } else {
                list.push(ui);
            }
        }
        Ok(())
    }

    /// Cache identity for shader selection and binding contracts. Reflection can
    /// change in place without changing a compiled blob or a variant key.
    pub fn content_signature(&self) -> [u8; 32] {
        let mut h = Blake3::new();
        h.update(&(self.blobs.len() as u32).to_le_bytes());
        for blob in &self.blobs {
            h.update(&blob.hash);
            // Empty placeholder stages do not participate in contract checks.
            let (kind, empty) = match &blob.payload {
                StageBlobPayload::Wgsl(s) => (0, s.is_empty()),
                StageBlobPayload::Dxil(b) => (1, b.is_empty()),
                StageBlobPayload::Spirv(w) => (2, w.is_empty()),
            };
            h.update(&[kind, u8::from(empty)]);
        }
        h.update(&(self.shaders.len() as u32).to_le_bytes());
        for s in &self.shaders {
            h.update(s.uid.as_bytes());
            sign_str(&mut h, &s.path);
            h.update(&s.layout.layout_hash.to_le_bytes());
            // Surface depth validation consults the live material slots, even
            // if a hot edit has not regenerated the stored layout hash.
            h.update(&s.layout.stride_bytes.to_le_bytes());
            h.update(&(s.layout.params.len() as u32).to_le_bytes());
            for p in &s.layout.params {
                sign_str(&mut h, &p.name);
                h.update(&[p.ty as u8]);
                h.update(&p.offset.to_le_bytes());
                h.update(&p.size.to_le_bytes());
            }
            h.update(&(s.layout.textures.len() as u32).to_le_bytes());
            for t in &s.layout.textures {
                sign_str(&mut h, &t.name);
                h.update(&t.binding.to_le_bytes());
                h.update(&[t.dim as u8]);
            }
            h.update(&(s.layout.samplers.len() as u32).to_le_bytes());
            for sampler in &s.layout.samplers {
                sign_str(&mut h, &sampler.name);
                h.update(&sampler.binding.to_le_bytes());
            }
            sign_keywords(&mut h, &s.default_keywords);
            h.update(&(s.inferred_pass_keywords.len() as u32).to_le_bytes());
            for (pass, names) in &s.inferred_pass_keywords {
                sign_str(&mut h, pass);
                h.update(&(names.len() as u32).to_le_bytes());
                for name in names {
                    sign_str(&mut h, name);
                }
            }
            h.update(&[
                s.domain as u8,
                s.shading_model as u8,
                u8::from(s.hidden),
                s.post_stage.map_or(255u8, |ps| ps as u8),
            ]);
            h.update(&s.post_order.to_le_bytes());
            h.update(&(s.extra_passes.len() as u32).to_le_bytes());
            for pass in &s.extra_passes {
                sign_str(&mut h, &pass.name);
                sign_str(&mut h, &pass.role);
                let state = pass.render_state;
                h.update(&[
                    state.blend as u8,
                    state.cull as u8,
                    u8::from(state.depth_write),
                    state.depth_test as u8,
                ]);
                h.update(&state.queue_offset.to_le_bytes());
            }
            h.update(&(s.variants.len() as u32).to_le_bytes());
            let mut types = SignatureTypes::default();
            let mut previous: Option<&CompiledVariant> = None;
            for v in &s.variants {
                sign_str(&mut h, &v.pass);
                sign_str(&mut h, &v.role);
                h.update(&v.variant_key_hash.to_le_bytes());
                sign_keywords(&mut h, &v.values);
                sign_capabilities(&mut h, &v.capabilities);
                h.update(&(v.stages.len() as u32).to_le_bytes());
                for (i, st) in v.stages.iter().enumerate() {
                    h.update(&[st.kind as u8]);
                    h.update(&st.blob_index.to_le_bytes());
                    sign_str(&mut h, &st.entry);
                    h.update(&(st.constants.len() as u32).to_le_bytes());
                    for (name, value) in &st.constants {
                        sign_str(&mut h, name);
                        h.update(&value.to_le_bytes());
                    }
                    let same_inputs = previous
                        .and_then(|v| v.stages.get(i))
                        .is_some_and(|prev| prev.inputs == st.inputs);
                    h.update(&[u8::from(same_inputs)]);
                    if !same_inputs {
                        h.update(&(st.inputs.len() as u32).to_le_bytes());
                        for input in &st.inputs {
                            h.update(&input.location.to_le_bytes());
                            types.sign(&mut h, &input.ty);
                        }
                    }
                    for n in st.workgroup_size {
                        h.update(&n.to_le_bytes());
                    }
                }
                let prior_bindings = previous.map_or(&[][..], |v| v.bindings.as_slice());
                sign_bindings(&mut h, &v.bindings, prior_bindings, &mut types);
                previous = Some(v);
            }
        }
        h.finalize()
    }

    /// Compact binary `FLXSHD02` encoder (deduplicated raw stage blobs + structured metadata).
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut w = Writer::default();
        w.bytes(SHADER_LIB_V2_MAGIC);
        w.u32(SHADER_LIB_V2_VERSION);
        w.u32(self.blobs.len() as u32);
        for blob in &self.blobs {
            w.bytes(&blob.hash);
            match &blob.payload {
                StageBlobPayload::Wgsl(text) => {
                    w.u8(0);
                    w.u32(text.len() as u32);
                    w.bytes(text.as_bytes());
                }
                StageBlobPayload::Dxil(bytes) => {
                    w.u8(1);
                    w.u32(bytes.len() as u32);
                    w.bytes(bytes);
                }
                StageBlobPayload::Spirv(words) => {
                    w.u8(2);
                    w.u32(words.len() as u32);
                    for &word in words {
                        w.u32(word);
                    }
                }
            }
        }
        // Encode shader metadata table in compact binary envelope (JSON-encoded metadata chunk
        // keeps schema evolution lightweight while heavy WGSL/DXIL/SPIR-V blobs stay raw binary).
        let meta_bytes =
            serde_json::to_vec(&self.shaders).map_err(|e| Error(format!("encode shaders: {e}")))?;
        w.u32(meta_bytes.len() as u32);
        w.bytes(&meta_bytes);
        match &self.ui_schemas {
            Some(schemas) => {
                w.bool(true);
                let ui_bytes = serde_json::to_vec(schemas)
                    .map_err(|e| Error(format!("encode ui schemas: {e}")))?;
                w.u32(ui_bytes.len() as u32);
                w.bytes(&ui_bytes);
            }
            None => w.bool(false),
        }
        let content_hash = blake3_256(&w.0);
        w.bytes(&content_hash);
        ensure(
            w.0.len() as u64 <= MAX_ENTRY,
            "FLXSHD02 shader library exceeds resource limit",
        )?;
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure(
            bytes.len() >= 44 && bytes.len() as u64 <= MAX_ENTRY,
            "invalid FLXSHD02 library size",
        )?;
        let (payload, checksum) = bytes.split_at(bytes.len() - 32);
        ensure(
            blake3_256(payload) == checksum,
            "FLXSHD02 checksum mismatch",
        )?;
        let mut r = Reader::new(payload);
        ensure(
            r.bytes(8)? == SHADER_LIB_V2_MAGIC,
            "invalid FLXSHD02 magic",
        )?;
        let version = r.u32()?;
        if version != SHADER_LIB_V2_VERSION {
            return Err(Error(format!(
                "incompatible FLXSHD02 v{version} (expected v{SHADER_LIB_V2_VERSION}), \
                 rebuild shaders with matching Falx editor and build tools"
            )));
        }
        let blob_count = r.u32()? as usize;
        let mut blobs = Vec::with_capacity(blob_count);
        for _ in 0..blob_count {
            let hash = r.fixed::<32>()?;
            let kind = r.u8()?;
            let len = r.u32()? as usize;
            let payload = match kind {
                0 => {
                    let s = std::str::from_utf8(r.bytes(len)?)
                        .map_err(|_| Error("invalid UTF-8 WGSL blob".into()))?
                        .to_owned();
                    StageBlobPayload::Wgsl(s)
                }
                1 => StageBlobPayload::Dxil(r.bytes(len)?.to_vec()),
                2 => {
                    let raw = r.bytes(len.checked_mul(4).ok_or_else(|| Error("spirv len overflow".into()))?)?;
                    let words: Vec<u32> = raw
                        .chunks_exact(4)
                        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
                        .collect();
                    StageBlobPayload::Spirv(words)
                }
                _ => return Err(Error(format!("unknown stage blob kind {kind}"))),
            };
            blobs.push(StageBlob { hash, payload });
        }
        let meta_len = r.u32()? as usize;
        let shaders: Vec<ShaderEntry> = serde_json::from_slice(r.bytes(meta_len)?)
            .map_err(|e| Error(format!("invalid FLXSHD02 shader table: {e}")))?;
        let ui_schemas = if r.bool()? {
            let ui_len = r.u32()? as usize;
            let schemas: Vec<ShaderUiSchema> = serde_json::from_slice(r.bytes(ui_len)?)
                .map_err(|e| Error(format!("invalid FLXSHD02 ui schema table: {e}")))?;
            Some(schemas)
        } else {
            None
        };
        r.done()?;
        for shader in &shaders {
            for variant in &shader.variants {
                for stage in &variant.stages {
                    ensure(
                        (stage.blob_index as usize) < blobs.len(),
                        "FLXSHD02 stage blob index out of range",
                    )?;
                }
            }
        }
        Ok(Self {
            blobs,
            shaders,
            ui_schemas,
        })
    }
}

/// Shader 2.0 Canonical Forward `@group(0)` bindings:
/// 6 sampled textures (`shadow_map`, `irradiance_map`, `prefilter_map`, `brdf_lut`, `screen_ao`,
/// `screen_ssr`) + `view`, `light_tiles`, `user_globals`, `irradiance_volume`, and 6 samplers.
/// Paired with `CANONICAL_FORWARD_OBJECT_STORAGE_GROUP2` (2 textures), leaving **8 material
/// texture slots** within the WebGPU 16-texture baseline.
pub const CANONICAL_V2_FORWARD_GROUP0: &[CanonicalBindingSpec] = &[
    CanonicalBindingSpec { binding: 0, name: "view", kind: BindingKind::Uniform, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 1, name: "shadow_map", kind: BindingKind::DepthTexture2D, vertex: false, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 2, name: "shadow_sampler", kind: BindingKind::ComparisonSampler, vertex: false, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 3, name: "irradiance_map", kind: BindingKind::TextureCube, vertex: false, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 4, name: "prefilter_map", kind: BindingKind::TextureCube, vertex: false, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 5, name: "brdf_lut", kind: BindingKind::Texture2D, vertex: false, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 6, name: "ibl_sampler", kind: BindingKind::Sampler, vertex: false, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 7, name: "screen_ao", kind: BindingKind::Texture2D, vertex: false, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 8, name: "screen_ssr", kind: BindingKind::Texture2D, vertex: false, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 11, name: "light_tiles", kind: BindingKind::Storage { read_only: true }, vertex: false, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 12, name: "user_globals", kind: BindingKind::Uniform, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 13, name: "sampler_linear_repeat", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 14, name: "sampler_linear_clamp", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 15, name: "sampler_nearest_clamp", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 16, name: "sampler_aniso_repeat", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 22, name: "irradiance_volume", kind: BindingKind::Storage { read_only: true }, vertex: false, fragment: true, has_dynamic_offset: false },
];

/// Shader 2.0 Canonical Forward-Lite `@group(0)` bindings for `Unlit` and `CustomForward` shaders
/// that do not consume engine lighting/shadow/IBL textures (0 engine textures; paired with
/// `CANONICAL_MINIMAL_OBJECT_STORAGE_GROUP2` to leave all **16 texture slots** for `@group(1)`).
pub const CANONICAL_V2_FORWARD_LITE_GROUP0: &[CanonicalBindingSpec] = &[
    CanonicalBindingSpec { binding: 0, name: "view", kind: BindingKind::Uniform, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 12, name: "user_globals", kind: BindingKind::Uniform, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 13, name: "sampler_linear_repeat", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 14, name: "sampler_linear_clamp", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 15, name: "sampler_nearest_clamp", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 16, name: "sampler_aniso_repeat", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
];

/// Shader 2.0 Canonical Deferred BasePass `@group(0)` bindings (sparse indices match Forward).
pub const CANONICAL_V2_DEFERRED_GROUP0: &[CanonicalBindingSpec] = &[
    CanonicalBindingSpec { binding: 0, name: "view", kind: BindingKind::Uniform, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 5, name: "brdf_lut", kind: BindingKind::Texture2D, vertex: false, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 6, name: "ibl_sampler", kind: BindingKind::Sampler, vertex: false, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 7, name: "screen_ao", kind: BindingKind::Texture2D, vertex: false, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 12, name: "user_globals", kind: BindingKind::Uniform, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 13, name: "sampler_linear_repeat", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 14, name: "sampler_linear_clamp", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 15, name: "sampler_nearest_clamp", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 16, name: "sampler_aniso_repeat", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
];

/// Shader 2.0 Canonical Shadow `@group(0)` bindings (`shadow` + `user_globals` + 4 static samplers).
pub const CANONICAL_V2_SHADOW_GROUP0: &[CanonicalBindingSpec] = &[
    CanonicalBindingSpec { binding: 0, name: "shadow", kind: BindingKind::Uniform, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 12, name: "user_globals", kind: BindingKind::Uniform, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 13, name: "sampler_linear_repeat", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 14, name: "sampler_linear_clamp", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 15, name: "sampler_nearest_clamp", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 16, name: "sampler_aniso_repeat", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
];

/// Shader 2.0 Canonical PreDepth / Velocity / Planar `@group(0)` bindings.
pub const CANONICAL_V2_PREPASS_GROUP0: &[CanonicalBindingSpec] = &[
    CanonicalBindingSpec { binding: 0, name: "geometry", kind: BindingKind::Uniform, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 12, name: "user_globals", kind: BindingKind::Uniform, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 13, name: "sampler_linear_repeat", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 14, name: "sampler_linear_clamp", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 15, name: "sampler_nearest_clamp", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
    CanonicalBindingSpec { binding: 16, name: "sampler_aniso_repeat", kind: BindingKind::Sampler, vertex: true, fragment: true, has_dynamic_offset: false },
];

/// Opt in per compiled variant. Changing the original canonical group would
/// renumber subsequent DX12 CBVs even for precompiled single-shadow libraries.
pub const SUN_CASCADES_BYTES: u32 = 448;

pub(crate) fn has_sun_cascades(bindings: &[Binding]) -> bool {
    bindings.iter().any(|b| {
        b.group == 0
            && b.binding == 23
            && b.name == "sun_cascades"
            && b.kind == BindingKind::Uniform
            && b.minimum_size == Some(SUN_CASCADES_BYTES)
    })
}

/// Computes the exact per-group `PipelineLayout` binding sequence for Shader 2.0 passes, shared
/// identically between `falx-shader-build` (DX12 HLSL / Vulkan SPIR-V) and `falx-runtime`
/// (`PipelineCache` BindGroupLayout construction).
///
/// - `@group(0)`: Canonical per pass family (`Forward` / `Deferred` / `Shadow` / `PrePass`)
/// - `@group(1)`: 100% reflection-driven per variant's active material bindings (never exceeds WebGPU 16-texture limit)
/// - `@group(2)`: Canonical per pass family (`objects` + optional `lightmap`/`planar_color`)
pub fn effective_layout_groups_v2(role: &str, bindings: &[Binding]) -> Vec<Vec<EffectiveBinding>> {
    let reflected_group = |group: u32| -> Vec<EffectiveBinding> {
        let mut entries: Vec<EffectiveBinding> = bindings
            .iter()
            .filter(|b| b.group == group)
            .map(|b| EffectiveBinding {
                binding: b.binding,
                name: b.name.clone(),
                kind: b.kind,
                vertex: b.stages.contains(&Stage::Vertex),
                fragment: b.stages.contains(&Stage::Fragment),
                compute: b.stages.contains(&Stage::Compute),
                has_dynamic_offset: false,
            })
            .collect();
        entries.sort_unstable_by_key(|e| e.binding);
        entries
    };

    let select_forward_groups = || -> (&[CanonicalBindingSpec], &[CanonicalBindingSpec]) {
        if bindings.is_empty() {
            return (
                CANONICAL_V2_FORWARD_GROUP0,
                CANONICAL_FORWARD_OBJECT_STORAGE_GROUP2,
            );
        }
        let uses_lighting = bindings
            .iter()
            .any(|b| b.group == 0 && !matches!(b.binding, 0 | 12 | 13 | 14 | 15 | 16));
        let uses_g2_textures = bindings.iter().any(|b| b.group == 2 && b.binding != 0);
        let g0 = if uses_lighting {
            CANONICAL_V2_FORWARD_GROUP0
        } else {
            CANONICAL_V2_FORWARD_LITE_GROUP0
        };
        let g2 = if uses_g2_textures {
            CANONICAL_FORWARD_OBJECT_STORAGE_GROUP2
        } else {
            CANONICAL_MINIMAL_OBJECT_STORAGE_GROUP2
        };
        (g0, g2)
    };

    let (g0_spec, g2_spec): (&[CanonicalBindingSpec], &[CanonicalBindingSpec]) = match role {
        "forward_opaque" | "forward_transparent" => select_forward_groups(),
        r if r.starts_with("extra_") => select_forward_groups(),
        "deferred" => (
            CANONICAL_V2_DEFERRED_GROUP0,
            CANONICAL_DEFERRED_OBJECT_STORAGE_GROUP2,
        ),
        "shadow_depth" | "shadow_mask" | "shadow_opaque" => (
            CANONICAL_V2_SHADOW_GROUP0,
            CANONICAL_MINIMAL_OBJECT_STORAGE_GROUP2,
        ),
        "pre_depth_opaque"
        | "pre_depth_mask"
        | "pre_depth_planar_opaque"
        | "pre_depth_planar_mask"
        | "velocity_opaque"
        | "velocity_skinned_opaque"
        | "velocity_skinned_mask"
        | "velocity_mask" => (
            CANONICAL_V2_PREPASS_GROUP0,
            CANONICAL_MINIMAL_OBJECT_STORAGE_GROUP2,
        ),
        "custom_post" => {
            let g0 = reflected_group(0);
            let g1 = reflected_group(1);
            return if g1.is_empty() {
                vec![g0]
            } else {
                vec![g0, g1]
            };
        }
        _ if bindings
            .iter()
            .any(|b| b.group == 0 && b.binding == 0 && b.name == "view")
            && bindings.iter().any(|b| b.group == 2 && b.binding == 0) =>
        {
            select_forward_groups()
        }
        _ => {
            let Some(max_group) = bindings.iter().map(|b| b.group).max() else {
                return Vec::new();
            };
            return (0..=max_group).map(reflected_group).collect();
        }
    };

    let mut g0: Vec<EffectiveBinding> = g0_spec.iter().copied().map(EffectiveBinding::from).collect();
    if has_sun_cascades(bindings) && g0_spec == CANONICAL_V2_FORWARD_GROUP0 {
        g0.push(EffectiveBinding::from(CanonicalBindingSpec {
            binding: 23,
            name: "sun_cascades",
            kind: BindingKind::Uniform,
            vertex: false,
            fragment: true,
            has_dynamic_offset: false,
        }));
    }
    let g1: Vec<EffectiveBinding> = reflected_group(1);
    let g2: Vec<EffectiveBinding> = g2_spec.iter().copied().map(EffectiveBinding::from).collect();
    let mut groups = vec![g0, g1, g2];
    if let Some(max_group) = bindings.iter().map(|b| b.group).max()
        && max_group >= 3
    {
        for g in 3..=max_group {
            groups.push(reflected_group(g));
        }
    }
    groups
}

/// Additional native-only vertex program for the same material variant.
/// Group 3 is appended, leaving the canonical layout of groups 0..2 intact.
pub const CLUSTER_ENTRY:&str="falx_cluster_packed_main";

pub fn cluster_bindings()->[Binding;2]{
    std::array::from_fn(|i|Binding{
        group:3,binding:i as u32,name:["falx_cluster_vertices","falx_cluster_refs"][i].into(),
        kind:BindingKind::Storage{read_only:true},stages:vec![Stage::Vertex],minimum_size:None,fields:Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn material_layout_packs_alignment_descending_and_serializes_bytes() {
        let decls = vec![
            ParamDeclInput { name: "roughness".into(), ty: ParamType::F32, default_value: ParamValue::F32(0.5) },
            ParamDeclInput { name: "uv_scale".into(), ty: ParamType::Vec2, default_value: ParamValue::Vec2([2.0, 3.0]) },
            ParamDeclInput { name: "base_color".into(), ty: ParamType::Vec4, default_value: ParamValue::Vec4([1.0, 0.5, 0.25, 1.0]) },
            ParamDeclInput { name: "metallic".into(), ty: ParamType::F32, default_value: ParamValue::F32(0.1) },
            ParamDeclInput { name: "enabled".into(), ty: ParamType::Bool, default_value: ParamValue::Bool(true) },
        ];
        let layout = MaterialLayout::build(&decls, vec![], vec![]).unwrap();
        // Order: base_color (align 16, offset 0..16), uv_scale (align 8, offset 16..24),
        // enabled (align 4, offset 24..28), metallic (28..32), roughness (32..36) -> stride 48.
        assert_eq!(layout.params[0].name, "base_color");
        assert_eq!(layout.params[0].offset, 0);
        assert_eq!(layout.params[1].name, "uv_scale");
        assert_eq!(layout.params[1].offset, 16);
        assert_eq!(layout.params[2].name, "enabled");
        assert_eq!(layout.params[2].offset, 24);
        assert_eq!(layout.stride_bytes, 48);

        let mut overrides = BTreeMap::new();
        overrides.insert("roughness".into(), ParamValue::F32(0.8));
        let packed = layout.pack_material_bytes(&overrides);
        assert_eq!(packed.len(), 48);
        let rough_off = layout.params.iter().find(|p| p.name == "roughness").unwrap().offset as usize;
        assert_eq!(f32::from_le_bytes(packed[rough_off..rough_off + 4].try_into().unwrap()), 0.8);
    }

    #[test]
    fn flxshd02_binary_roundtrip_and_ui_strip_and_blob_dedup() {
        let mut lib = ShaderLibraryV2::default();
        let b0 = lib.intern_blob(StageBlob::from_wgsl("fn vs() {}".into()));
        let b1 = lib.intern_blob(StageBlob::from_wgsl("fn vs() {}".into()));
        let b2 = lib.intern_blob(StageBlob::from_spirv(vec![0x0723_0203, 0x0001_0500]));
        assert_eq!(b0, b1);
        assert_ne!(b0, b2);
        assert_eq!(lib.blobs.len(), 2);

        let mut caps = ShaderCapabilities {
            shading_model: ShadingModelId::Subsurface,
            has_wpo: false,
            has_alpha_clip: false,
            has_pdo: false,
            is_transparent: false,
            ..Default::default()
        };
        caps.recompute_fallback_gates(false);
        assert!(caps.can_fallback_default_shadow_depth);
        assert!(caps.supports_deferred);

        let uid = AssetUid::deterministic("test", "/assets/shaders/skin");
        lib.shaders.push(ShaderEntry {
            uid,
            path: "assets/shaders/skin.shader.toml".into(),
            name: "Skin".into(),
            domain: ShaderDomain::Surface,
            hidden: false,
            category: Some("Character/Skin".into()),
            post_stage: None,
            post_order: 0,
            shading_model: ShadingModelId::Subsurface,
            lock_static_switches: true,
            default_render_state: MaterialRenderState::default(),
            layout: MaterialLayout::build(&[], vec![], vec![]).unwrap(),
            inferred_pass_keywords: BTreeMap::from([("forward".into(), vec!["USE_SSS".into()])]),
            default_keywords: BTreeMap::new(),
            extra_passes: vec![],
            variants: vec![CompiledVariant {
                pass: "forward".into(),
                role: "forward_opaque".into(),
                variant_key_hash: compute_variant_key_hash("forward", &BTreeMap::new(), None),
                values: BTreeMap::new(),
                bindings: vec![],
                stages: vec![CompiledStageRef {
                    kind: Stage::Vertex,
                    entry: "vs".into(),
                    blob_index: b0,
                    constants: vec![],
                    inputs: vec![],
                    workgroup_size: [1, 1, 1],
                }],
                capabilities: caps,
                default_render_state: MaterialRenderState::default(),
            }],
        });
        lib.ui_schemas = Some(vec![ShaderUiSchema {
            shader_uid: uid,
            display_name: "皮肤材质".into(),
            domain: ShaderDomain::Surface,
            hidden: false,
            category: Some("Character/Skin".into()),
            post_stage: None,
            post_order: 0,
            shading_model: ShadingModelId::Subsurface,
            ..Default::default()
        }]);

        let bytes = lib.encode().unwrap();
        let decoded = ShaderLibraryV2::decode(&bytes).unwrap();
        assert_eq!(decoded, lib);
        assert_eq!(decoded.shaders[0].domain, ShaderDomain::Surface);
        assert_eq!(decoded.shaders[0].category.as_deref(), Some("Character/Skin"));
        assert_eq!(decoded.ui_schema_by_uid(uid).unwrap().display_name, "皮肤材质");

        let mut release_lib = decoded;
        release_lib.strip_ui_schemas();
        let rel_bytes = release_lib.encode().unwrap();
        let rel_decoded = ShaderLibraryV2::decode(&rel_bytes).unwrap();
        assert!(rel_decoded.ui_schemas.is_none());
    }

    #[test]
    fn flxshd02_rejects_incompatible_shader_abis_on_every_backend() {
        for blob in [
            StageBlob::from_wgsl("fn vs() {}".into()),
            StageBlob::from_dxil(b"DXIL".to_vec()),
            StageBlob::from_spirv(vec![0x0723_0203, 0x0001_0500]),
        ] {
            let mut lib = ShaderLibraryV2::default();
            lib.intern_blob(blob);
            let bytes = lib.encode().unwrap();
            assert_eq!(&bytes[8..12], &7u32.to_le_bytes());
            for version in [3u32, 4, 5, 6, 8] {
                // Keep the checksum valid so only the ABI check rejects this object.
                let mut stale = bytes.clone();
                stale[8..12].copy_from_slice(&version.to_le_bytes());
                let payload_len = stale.len() - 32;
                let (payload, checksum) = stale.split_at_mut(payload_len);
                checksum.copy_from_slice(&blake3_256(payload));
                let error = ShaderLibraryV2::decode(&stale).unwrap_err().0;
                assert!(error.contains(&format!("FLXSHD02 v{version}")));
                assert!(error.contains("expected v7") && error.contains("rebuild"));
            }
            assert_eq!(ShaderLibraryV2::decode(&bytes).unwrap(), lib);
        }
    }

    #[test]
    fn flxshd02_keyword_enum_options_and_ui_flags_roundtrip() {
        let uid = AssetUid::deterministic("test", "/assets/shaders/enum_kw");
        let lib = ShaderLibraryV2 {
            ui_schemas: Some(vec![ShaderUiSchema {
                shader_uid: uid,
                display_name: "EnumKw".into(),
                keywords: vec![UiKeywordSchema {
                    name: "SHADING_MODEL".into(),
                    display_name: "着色模型".into(),
                    group: "Surface".into(),
                    order: 10,
                    tooltip: "单选模型".into(),
                    locked_for_children: false,
                    default_value: VariantValue::Int(1),
                    allowed_values: vec![VariantValue::Int(1), VariantValue::Int(2)],
                    options: vec![
                        UiKeywordOption {
                            value: VariantValue::Int(1),
                            name: "DefaultLit".into(),
                            label: "标准 PBR".into(),
                        },
                        UiKeywordOption {
                            value: VariantValue::Int(2),
                            name: "ClearCoat".into(),
                            label: "清漆".into(),
                        },
                    ],
                    hidden: false,
                    visible_if: Some("!USE_TRANSMISSION".into()),
                    surface_option: true,
                }],
                ..Default::default()
            }]),
            ..Default::default()
        };
        let bytes = lib.encode().unwrap();
        let decoded = ShaderLibraryV2::decode(&bytes).unwrap();
        let kw = &decoded.ui_schema_by_uid(uid).unwrap().keywords[0];
        assert!(kw.surface_option);
        assert!(!kw.hidden);
        assert_eq!(kw.visible_if.as_deref(), Some("!USE_TRANSMISSION"));
        assert_eq!(kw.options.len(), 2);
        assert_eq!(kw.options[1].name, "ClearCoat");
        assert_eq!(kw.options[1].label, "清漆");
    }
}
