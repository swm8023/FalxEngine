//! Material 2.0 binary asset (`FLXMAT02`), multi-level `parent` inheritance,
//! sparse overrides, `EffectiveCompileKey`, and ghost-texture override cleanup.

use super::cooked::{FilterMode, MAX_COOKED_ENTRY, WrapMode};
use super::shader::VariantValue;
use super::shader_v2::ParamType;
use super::uid::{AssetUid, builtin_uids};
use crate::foundation::{
    Error, Result,
    binary::{Reader, Writer, blake3_256},
    ensure,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const MATERIAL_V2_MAGIC: &[u8; 8] = b"FLXMAT02";
pub const MATERIAL_V2_VERSION: u32 = 2;
pub const MAX_INHERITANCE_DEPTH: usize = 32;

/// Typed scalar / vector / matrix parameter value stored in `.material.toml` v2 and `FLXMAT02`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum ParamValue {
    F32(f32),
    I32(i32),
    U32(u32),
    Bool(bool),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
    Mat4([f32; 16]),
}

impl ParamValue {
    pub fn param_type(&self) -> ParamType {
        match self {
            Self::F32(_) => ParamType::F32,
            Self::I32(_) => ParamType::I32,
            Self::U32(_) => ParamType::U32,
            Self::Bool(_) => ParamType::Bool,
            Self::Vec2(_) => ParamType::Vec2,
            Self::Vec3(_) => ParamType::Vec3,
            Self::Vec4(_) => ParamType::Vec4,
            Self::Mat4(_) => ParamType::Mat4,
        }
    }

    pub fn validate(&self) -> Result<()> {
        let finite = match self {
            Self::F32(v) => v.is_finite(),
            Self::I32(_) | Self::U32(_) | Self::Bool(_) => true,
            Self::Vec2(v) => v.iter().all(|x| x.is_finite()),
            Self::Vec3(v) => v.iter().all(|x| x.is_finite()),
            Self::Vec4(v) => v.iter().all(|x| x.is_finite()),
            Self::Mat4(v) => v.iter().all(|x| x.is_finite()),
        };
        ensure(finite, "non-finite material parameter value")
    }

    pub fn to_gpu_bytes(&self) -> Vec<u8> {
        match self {
            Self::F32(v) => v.to_le_bytes().to_vec(),
            Self::I32(v) => v.to_le_bytes().to_vec(),
            Self::U32(v) => v.to_le_bytes().to_vec(),
            Self::Bool(b) => u32::from(*b).to_le_bytes().to_vec(),
            Self::Vec2(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
            Self::Vec3(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
            Self::Vec4(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
            Self::Mat4(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum MaterialBlendMode {
    Opaque = 0,
    Mask = 1,
    Blend = 2,
    Additive = 3,
    Premultiply = 4,
}

impl Default for MaterialBlendMode {
    fn default() -> Self {
        Self::Opaque
    }
}

impl MaterialBlendMode {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Opaque),
            1 => Ok(Self::Mask),
            2 => Ok(Self::Blend),
            3 => Ok(Self::Additive),
            4 => Ok(Self::Premultiply),
            _ => Err(Error(format!("unknown material blend mode {v}"))),
        }
    }

    pub fn is_transparent(self) -> bool {
        matches!(self, Self::Blend | Self::Additive | Self::Premultiply)
    }

    pub fn is_alpha_mask(self) -> bool {
        matches!(self, Self::Mask)
    }

    pub fn to_alpha_mode(self) -> super::cooked::AlphaMode {
        use super::cooked::AlphaMode;
        match self {
            Self::Opaque => AlphaMode::Opaque,
            Self::Mask => AlphaMode::Mask,
            Self::Blend | Self::Premultiply => AlphaMode::Blend,
            Self::Additive => AlphaMode::Additive,
        }
    }

    pub fn to_gfx_blend(self) -> crate::rhi::gfx::Blend {
        use crate::rhi::gfx::Blend;
        match self {
            Self::Opaque | Self::Mask => Blend::Replace,
            Self::Blend => Blend::Alpha,
            Self::Additive => Blend::Additive,
            Self::Premultiply => Blend::Premultiply,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum MaterialCullMode {
    None = 0,
    Front = 1,
    #[default]
    Back = 2,
}

impl MaterialCullMode {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::None),
            1 => Ok(Self::Front),
            2 => Ok(Self::Back),
            _ => Err(Error(format!("unknown cull mode {v}"))),
        }
    }

    pub fn to_gfx_cull(self) -> crate::rhi::gfx::CullMode {
        use crate::rhi::gfx::CullMode;
        match self {
            Self::None => CullMode::None,
            Self::Front => CullMode::Front,
            Self::Back => CullMode::Back,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum DepthCompareOp {
    Never = 0,
    Less = 1,
    #[default]
    LessEqual = 2,
    Equal = 3,
    GreaterEqual = 4,
    Greater = 5,
    Always = 6,
}

impl DepthCompareOp {
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Never),
            1 => Ok(Self::Less),
            2 => Ok(Self::LessEqual),
            3 => Ok(Self::Equal),
            4 => Ok(Self::GreaterEqual),
            5 => Ok(Self::Greater),
            6 => Ok(Self::Always),
            _ => Err(Error(format!("unknown depth compare op {v}"))),
        }
    }

    pub fn to_gfx_compare(self) -> crate::rhi::gfx::DepthCompare {
        use crate::rhi::gfx::DepthCompare;
        match self {
            Self::Never => DepthCompare::Never,
            Self::Less => DepthCompare::Less,
            Self::LessEqual => DepthCompare::LessEqual,
            Self::Equal => DepthCompare::Equal,
            Self::GreaterEqual => DepthCompare::GreaterEqual,
            Self::Greater => DepthCompare::Greater,
            Self::Always => DepthCompare::Always,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct MaterialRenderState {
    pub blend: MaterialBlendMode,
    pub cull: MaterialCullMode,
    pub depth_write: bool,
    pub depth_test: DepthCompareOp,
    pub queue_offset: i16,
}

impl Default for MaterialRenderState {
    fn default() -> Self {
        Self {
            blend: MaterialBlendMode::Opaque,
            cull: MaterialCullMode::Back,
            depth_write: true,
            depth_test: DepthCompareOp::LessEqual,
            queue_offset: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct MaterialRenderStateOverrides {
    pub blend: Option<MaterialBlendMode>,
    pub cull: Option<MaterialCullMode>,
    pub depth_write: Option<bool>,
    pub depth_test: Option<DepthCompareOp>,
    pub queue_offset: Option<i16>,
}

impl MaterialRenderStateOverrides {
    pub fn apply_to(&self, base: MaterialRenderState) -> MaterialRenderState {
        MaterialRenderState {
            blend: self.blend.unwrap_or(base.blend),
            cull: self.cull.unwrap_or(base.cull),
            depth_write: self.depth_write.unwrap_or(base.depth_write),
            depth_test: self.depth_test.unwrap_or(base.depth_test),
            queue_offset: self.queue_offset.unwrap_or(base.queue_offset),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.blend.is_none()
            && self.cull.is_none()
            && self.depth_write.is_none()
            && self.depth_test.is_none()
            && self.queue_offset.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct MaterialSamplerDesc {
    pub wrap_u: WrapMode,
    pub wrap_v: WrapMode,
    pub wrap_w: WrapMode,
    pub min_filter: FilterMode,
    pub mag_filter: FilterMode,
    pub mip_filter: FilterMode,
    pub anisotropy: u16,
}

impl Default for MaterialSamplerDesc {
    fn default() -> Self {
        Self {
            wrap_u: WrapMode::Repeat,
            wrap_v: WrapMode::Repeat,
            wrap_w: WrapMode::ClampToEdge,
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            mip_filter: FilterMode::Linear,
            anisotropy: 1,
        }
    }
}

impl MaterialSamplerDesc {
    pub fn to_gfx_sampler_desc(self) -> crate::rhi::gfx::SamplerDesc {
        use crate::rhi::gfx::{AddressMode, FilterMode as GfxFilter, SamplerDesc};
        let addr = |w: WrapMode| match w {
            WrapMode::Repeat => AddressMode::Repeat,
            WrapMode::ClampToEdge => AddressMode::ClampToEdge,
            WrapMode::MirrorRepeat => AddressMode::MirrorRepeat,
        };
        let filt = |f: FilterMode| match f {
            FilterMode::Nearest => GfxFilter::Nearest,
            FilterMode::Linear => GfxFilter::Linear,
        };
        SamplerDesc {
            address_u: addr(self.wrap_u),
            address_v: addr(self.wrap_v),
            address_w: addr(self.wrap_w),
            mag_filter: filt(self.mag_filter),
            min_filter: filt(self.min_filter),
            mipmap_filter: filt(self.mip_filter),
            compare: None,
            anisotropy: self.anisotropy.clamp(1, 16),
        }
    }
}

/// Authoring / inheritance representation of a Material 2.0 asset (Master or Child Instance).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MaterialAssetV2 {
    pub format_version: u32,
    pub shader: Option<AssetUid>,
    pub parent: Option<AssetUid>,
    pub lock_static_switches: bool,
    pub render_state_overrides: MaterialRenderStateOverrides,
    pub keyword_overrides: BTreeMap<String, VariantValue>,
    pub param_overrides: BTreeMap<String, ParamValue>,
    pub texture_overrides: BTreeMap<String, Option<AssetUid>>,
    pub sampler_overrides: BTreeMap<String, MaterialSamplerDesc>,
}

impl Default for MaterialAssetV2 {
    fn default() -> Self {
        Self {
            format_version: MATERIAL_V2_VERSION,
            shader: Some(builtin_uids::lit_shader()),
            parent: None,
            lock_static_switches: false,
            render_state_overrides: MaterialRenderStateOverrides::default(),
            keyword_overrides: BTreeMap::new(),
            param_overrides: BTreeMap::new(),
            texture_overrides: BTreeMap::new(),
            sampler_overrides: BTreeMap::new(),
        }
    }
}

impl MaterialAssetV2 {
    pub fn master(shader: AssetUid) -> Self {
        Self {
            format_version: MATERIAL_V2_VERSION,
            shader: Some(shader),
            parent: None,
            ..Default::default()
        }
    }

    pub fn child(parent: AssetUid) -> Self {
        Self {
            format_version: MATERIAL_V2_VERSION,
            shader: None,
            parent: Some(parent),
            ..Default::default()
        }
    }

    pub fn is_child(&self) -> bool {
        self.parent.is_some()
    }

    pub fn validate_authoring(&self) -> Result<()> {
        ensure(
            self.format_version == MATERIAL_V2_VERSION,
            "unsupported Material 2.0 format_version",
        )?;
        match (self.shader, self.parent) {
            (Some(s), None) => ensure(!s.is_nil(), "master material shader uid is nil")?,
            (None, Some(p)) => ensure(!p.is_nil(), "child material parent uid is nil")?,
            (Some(_), Some(_)) => {
                return Err(Error(
                    "material cannot specify both shader and parent (child inherits root shader)"
                        .into(),
                ));
            }
            (None, None) => {
                return Err(Error("material must specify either shader or parent".into()));
            }
        }
        for val in self.param_overrides.values() {
            val.validate()?;
        }
        Ok(())
    }

    /// Removes texture overrides whose names are NOT in the compiler's `active_texture_names`
    /// set (prevents dead static-branch "ghost textures" from being cooked or loaded).
    /// Returns the sorted list of purged texture slot names.
    pub fn clean_inactive_texture_overrides(
        &mut self,
        active_texture_names: &HashSet<String>,
    ) -> Vec<String> {
        let stale: Vec<String> = self
            .texture_overrides
            .keys()
            .filter(|name| !active_texture_names.contains(name.as_str()))
            .cloned()
            .collect();
        for key in &stale {
            self.texture_overrides.remove(key);
        }
        stale
    }
}

/// Fully resolved Material 2.0 cooked runtime asset (`FLXMAT02`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResolvedMaterialV2 {
    pub shader_uid: AssetUid,
    pub parent_uid: Option<AssetUid>,
    pub lock_static_switches: bool,
    /// Blake3 digest of `(shader_uid, sorted_effective_keywords, effective_compile_state)`.
    /// Identical keys share 100% of compiled shader variants & PipelineLayouts.
    pub effective_compile_key: [u8; 32],
    pub render_state: MaterialRenderState,
    pub keywords: BTreeMap<String, VariantValue>,
    pub params: BTreeMap<String, ParamValue>,
    pub textures: BTreeMap<String, Option<AssetUid>>,
    pub samplers: BTreeMap<String, MaterialSamplerDesc>,
}

impl ResolvedMaterialV2 {
    pub fn compute_compile_key(
        shader_uid: AssetUid,
        keywords: &BTreeMap<String, VariantValue>,
        render_state: MaterialRenderState,
    ) -> [u8; 32] {
        let mut w = Writer::default();
        w.bytes(shader_uid.as_bytes());
        // Only compile-time-affecting blend states (AlphaMask vs Transparent vs Opaque) alter shader code.
        w.bool(render_state.blend.is_alpha_mask());
        w.bool(render_state.blend.is_transparent());
        w.u32(keywords.len() as u32);
        for (k, v) in keywords {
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
        blake3_256(&w.0)
    }

    /// Resolves a multi-level inheritance chain (`root master -> ... -> leaf`) with cycle detection
    /// and strict `lock_static_switches` enforcement.
    pub fn resolve_chain<'a, F>(
        leaf_uid: AssetUid,
        default_render_state: MaterialRenderState,
        load: F,
    ) -> Result<Self>
    where
        F: FnMut(AssetUid) -> Result<&'a MaterialAssetV2>,
    {
        Self::resolve_chain_with_options(leaf_uid, default_render_state, false, load)
    }

    /// Resolves a multi-level inheritance chain (`root master -> ... -> leaf`) with cycle detection,
    /// shader default render state, and strict `lock_static_switches` enforcement from both the
    /// root shader (`@lock_static_switches`) and any ancestor material across all child depths.
    pub fn resolve_chain_with_options<'a, F>(
        leaf_uid: AssetUid,
        default_render_state: MaterialRenderState,
        shader_locks_switches: bool,
        mut load: F,
    ) -> Result<Self>
    where
        F: FnMut(AssetUid) -> Result<&'a MaterialAssetV2>,
    {
        let mut chain: Vec<(AssetUid, &'a MaterialAssetV2)> = Vec::new();
        let mut visited = HashSet::new();
        let mut current = leaf_uid;
        loop {
            ensure(
                visited.insert(current),
                "cyclic material parent inheritance detected",
            )?;
            ensure(
                chain.len() < MAX_INHERITANCE_DEPTH,
                "material inheritance depth exceeds maximum limit (32)",
            )?;
            let mat = load(current)?;
            mat.validate_authoring()?;
            chain.push((current, mat));
            if let Some(parent) = mat.parent {
                current = parent;
            } else {
                break;
            }
        }
        chain.reverse(); // root master first, leaf last

        let (_, root) = chain[0];
        let shader_uid = root
            .shader
            .ok_or_else(|| Error("root master material missing shader uid".into()))?;
        let mut locked_by_ancestor = shader_locks_switches;
        let mut render_state = default_render_state;
        let mut keywords: BTreeMap<String, VariantValue> = BTreeMap::new();
        let mut params: BTreeMap<String, ParamValue> = BTreeMap::new();
        let mut textures: BTreeMap<String, Option<AssetUid>> = BTreeMap::new();
        let mut samplers: BTreeMap<String, MaterialSamplerDesc> = BTreeMap::new();

        for (idx, (_, mat)) in chain.iter().enumerate() {
            if idx > 0 && locked_by_ancestor {
                for (k, v) in &mat.keyword_overrides {
                    if keywords.get(k) != Some(v) {
                        return Err(Error(format!(
                            "cannot override static keyword '{k}': ancestor or shader locked static switches"
                        )));
                    }
                }
                if let Some(child_blend) = mat.render_state_overrides.blend
                    && (child_blend.is_alpha_mask() != render_state.blend.is_alpha_mask()
                        || child_blend.is_transparent() != render_state.blend.is_transparent())
                {
                    return Err(Error(
                        "cannot override compile-time alpha_mode: ancestor or shader locked static switches"
                            .into(),
                    ));
                }
            }
            render_state = mat.render_state_overrides.apply_to(render_state);
            for (k, v) in &mat.keyword_overrides {
                keywords.insert(k.clone(), v.clone());
            }
            for (k, v) in &mat.param_overrides {
                params.insert(k.clone(), v.clone());
            }
            for (k, v) in &mat.texture_overrides {
                textures.insert(k.clone(), *v);
            }
            for (k, v) in &mat.sampler_overrides {
                samplers.insert(k.clone(), *v);
            }
            if mat.lock_static_switches {
                locked_by_ancestor = true;
            }
        }

        // Sync standard built-in alpha mask & double-sided keywords with render_state.
        if render_state.blend.is_alpha_mask() {
            keywords.insert("USE_ALPHA_MASK".into(), VariantValue::Bool(true));
        } else {
            keywords
                .entry("USE_ALPHA_MASK".into())
                .or_insert(VariantValue::Bool(false));
        }
        keywords.insert(
            "DOUBLE_SIDED".into(),
            VariantValue::Bool(render_state.cull == MaterialCullMode::None),
        );

        let leaf = chain.last().unwrap().1;
        let effective_compile_key =
            Self::compute_compile_key(shader_uid, &keywords, render_state);
        Ok(Self {
            shader_uid,
            parent_uid: leaf.parent,
            lock_static_switches: locked_by_ancestor,
            effective_compile_key,
            render_state,
            keywords,
            params,
            textures,
            samplers,
        })
    }

    pub fn default_standard_lit() -> Self {
        let shader_uid = builtin_uids::lit_shader();
        let render_state = MaterialRenderState::default();
        let mut keywords = BTreeMap::new();
        keywords.insert("USE_ALPHA_MASK".into(), VariantValue::Bool(false));
        let mut params = BTreeMap::new();
        params.insert("base_color".into(), ParamValue::Vec4([1.0, 1.0, 1.0, 1.0]));
        params.insert("emissive_factor".into(), ParamValue::Vec4([0.0, 0.0, 0.0, 1.0]));
        params.insert("metallic".into(), ParamValue::F32(0.0));
        params.insert("roughness".into(), ParamValue::F32(0.5));
        params.insert("normal_scale".into(), ParamValue::F32(1.0));
        params.insert("occlusion_strength".into(), ParamValue::F32(1.0));
        params.insert("alpha_cutoff".into(), ParamValue::F32(0.5));
        let effective_compile_key =
            Self::compute_compile_key(shader_uid, &keywords, render_state);
        Self {
            shader_uid,
            parent_uid: None,
            lock_static_switches: false,
            effective_compile_key,
            render_state,
            keywords,
            params,
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
        }
    }

    pub fn default_unlit() -> Self {
        let shader_uid = builtin_uids::unlit_shader();
        let render_state = MaterialRenderState::default();
        let mut keywords = BTreeMap::new();
        keywords.insert("USE_ALPHA_MASK".into(), VariantValue::Bool(false));
        let mut params = BTreeMap::new();
        params.insert("base_color".into(), ParamValue::Vec4([1.0, 1.0, 1.0, 1.0]));
        params.insert("intensity".into(), ParamValue::F32(1.0));
        params.insert("alpha_cutoff".into(), ParamValue::F32(0.5));
        let effective_compile_key =
            Self::compute_compile_key(shader_uid, &keywords, render_state);
        Self {
            shader_uid,
            parent_uid: None,
            lock_static_switches: false,
            effective_compile_key,
            render_state,
            keywords,
            params,
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure(!self.shader_uid.is_nil(), "resolved material shader_uid is nil")?;
        for val in self.params.values() {
            val.validate()?;
        }
        Ok(())
    }

    pub fn dependencies(&self) -> Vec<AssetUid> {
        let mut deps = BTreeSet::new();
        if let Some(parent) = self.parent_uid
            && !parent.is_nil()
        {
            deps.insert(parent);
        }
        for uid in self.textures.values().flatten() {
            if !uid.is_nil() {
                deps.insert(*uid);
            }
        }
        deps.into_iter().collect()
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut w = Writer::default();
        w.bytes(MATERIAL_V2_MAGIC);
        w.u32(MATERIAL_V2_VERSION);
        w.bytes(self.shader_uid.as_bytes());
        match self.parent_uid {
            Some(uid) => {
                w.bool(true);
                w.bytes(uid.as_bytes());
            }
            None => w.bool(false),
        }
        w.bool(self.lock_static_switches);
        w.bytes(&self.effective_compile_key);
        w.u8(self.render_state.blend as u8);
        w.u8(self.render_state.cull as u8);
        w.bool(self.render_state.depth_write);
        w.u8(self.render_state.depth_test as u8);
        w.i32(i32::from(self.render_state.queue_offset));
        let body = serde_json::to_vec(&(
            &self.keywords,
            &self.params,
            &self.textures,
            &self.samplers,
        ))
        .map_err(|e| Error(format!("encode FLXMAT02 body: {e}")))?;
        w.u32(body.len() as u32);
        w.bytes(&body);
        ensure(
            w.0.len() as u64 <= MAX_COOKED_ENTRY,
            "FLXMAT02 material exceeds size limit",
        )?;
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure(
            bytes.len() as u64 <= MAX_COOKED_ENTRY,
            "FLXMAT02 material exceeds size limit",
        )?;
        let mut r = Reader::new(bytes);
        ensure(r.bytes(8)? == MATERIAL_V2_MAGIC, "invalid FLXMAT02 signature")?;
        ensure(
            r.u32()? == MATERIAL_V2_VERSION,
            "unsupported FLXMAT02 version",
        )?;
        let shader_uid = AssetUid::from_bytes(r.fixed::<16>()?);
        let parent_uid = if r.bool()? {
            Some(AssetUid::from_bytes(r.fixed::<16>()?))
        } else {
            None
        };
        let lock_static_switches = r.bool()?;
        let effective_compile_key = r.fixed::<32>()?;
        let blend = MaterialBlendMode::from_u8(r.u8()?)?;
        let cull = MaterialCullMode::from_u8(r.u8()?)?;
        let depth_write = r.bool()?;
        let depth_test = DepthCompareOp::from_u8(r.u8()?)?;
        let queue_raw = r.i32()?;
        let queue_offset = i16::try_from(queue_raw)
            .map_err(|_| Error("FLXMAT02 queue_offset out of range".into()))?;
        let body_len = r.u32()? as usize;
        let (keywords, params, textures, samplers): (
            BTreeMap<String, VariantValue>,
            BTreeMap<String, ParamValue>,
            BTreeMap<String, Option<AssetUid>>,
            BTreeMap<String, MaterialSamplerDesc>,
        ) = serde_json::from_slice(r.bytes(body_len)?)
            .map_err(|e| Error(format!("invalid FLXMAT02 body: {e}")))?;
        r.done()?;
        let mat = Self {
            shader_uid,
            parent_uid,
            lock_static_switches,
            effective_compile_key,
            render_state: MaterialRenderState {
                blend,
                cull,
                depth_write,
                depth_test,
                queue_offset,
            },
            keywords,
            params,
            textures,
            samplers,
        };
        mat.validate()?;
        Ok(mat)
    }

    pub fn alpha_mode(&self) -> super::cooked::AlphaMode {
        self.render_state.blend.to_alpha_mode()
    }

    pub fn is_double_sided(&self) -> bool {
        self.render_state.cull == MaterialCullMode::None
    }

    /// Static keyword flag used before shader compilation to retain planar-clip variants.
    /// Runtime queue routing uses compiler-reflected `ShaderCapabilities::transmission` instead.
    pub fn is_transmissive(&self) -> bool {
        matches!(
            self.keywords.get("USE_TRANSMISSION"),
            Some(VariantValue::Bool(true))
        )
    }

    /// Queue membership driven strictly by compiler-reflected `ShaderCapabilities::transmission`
    /// (zero hardcoded shader UIDs, parameter names, or texture slot names).
    /// Animating the material parameters reclassifies queues without changing shader variants.
    pub fn has_active_transmission(
        &self,
        caps: &super::shader_v2::ShaderCapabilities,
    ) -> bool {
        let tx = &caps.transmission;
        if !tx.enabled {
            return false;
        }
        if let Some(amount_name) = tx.amount_param.as_deref()
            && !matches!(self.params.get(amount_name), Some(ParamValue::F32(v)) if *v > 0.0)
        {
            return false;
        }
        if let Some(metallic_name) = tx.metallic_param.as_deref()
            && matches!(self.params.get(metallic_name), Some(ParamValue::F32(m)) if *m >= 1.0)
        {
            let has_metallic_map = tx
                .metallic_texture
                .as_deref()
                .is_some_and(|tex| matches!(self.textures.get(tex), Some(Some(_))));
            if !has_metallic_map {
                return false;
            }
        }
        true
    }

    pub fn optical_lens(
        &self,
        caps: &super::shader_v2::ShaderCapabilities,
    ) -> Option<super::cooked::Transmission> {
        let tx = &caps.transmission;
        if !tx.enabled {
            return None;
        }
        let amount = match tx.amount_param.as_deref() {
            Some(name) => match self.params.get(name) {
                Some(ParamValue::F32(v)) if *v > 0.0 => *v,
                _ => return None,
            },
            None => 1.0,
        };
        let read_opt = |field: &Option<super::shader_v2::OpticalFieldRef>, default: f32| -> f32 {
            let Some(spec) = field.as_ref() else {
                return default;
            };
            match (self.params.get(&spec.param), spec.component) {
                (Some(ParamValue::F32(v)), None) => *v,
                (Some(ParamValue::Vec2(v)), Some(c)) if (c as usize) < 2 => v[c as usize],
                (Some(ParamValue::Vec3(v)), Some(c)) if (c as usize) < 3 => v[c as usize],
                (Some(ParamValue::Vec4(v)), Some(c)) if (c as usize) < 4 => v[c as usize],
                _ => default,
            }
        };
        let ior = tx
            .ior_param
            .as_deref()
            .and_then(|name| match self.params.get(name) {
                Some(ParamValue::F32(v)) => Some(*v),
                _ => None,
            })
            .unwrap_or(1.5);
        let thickness = read_opt(&tx.thickness_param, 0.01);
        let attenuation_distance = read_opt(&tx.attenuation_distance_param, 1.0);
        let lens_radius = read_opt(&tx.lens_radius_param, 0.0);
        let dispersion = read_opt(&tx.dispersion_param, 0.0);
        (lens_radius > 0.0).then_some(super::cooked::Transmission {
            amount,
            ior,
            thickness,
            attenuation_distance,
            lens_radius,
            dispersion,
        })
    }

    pub fn recompute_compile_key(&mut self) {
        self.effective_compile_key =
            Self::compute_compile_key(self.shader_uid, &self.keywords, self.render_state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn three_level_inheritance_resolves_and_shares_compile_key_when_only_params_differ() {
        let shader = builtin_uids::lit_shader();
        let master_uid = AssetUid::deterministic("test", "/assets/mat/master");
        let child_uid = AssetUid::deterministic("test", "/assets/mat/child");
        let grand_uid = AssetUid::deterministic("test", "/assets/mat/grand");
        let tex_a = AssetUid::deterministic("test", "/assets/tex/a");
        let tex_b = AssetUid::deterministic("test", "/assets/tex/b");

        let mut master = MaterialAssetV2::master(shader);
        master.param_overrides.insert("roughness".into(), ParamValue::F32(0.4));
        master.param_overrides.insert("metallic".into(), ParamValue::F32(0.0));
        master.texture_overrides.insert("albedo_map".into(), Some(tex_a));

        let mut child = MaterialAssetV2::child(master_uid);
        child.param_overrides.insert("roughness".into(), ParamValue::F32(0.8));

        let mut grand = MaterialAssetV2::child(child_uid);
        grand.texture_overrides.insert("albedo_map".into(), Some(tex_b));
        grand.render_state_overrides.depth_test = Some(DepthCompareOp::Less);

        let mut store = HashMap::new();
        store.insert(master_uid, master);
        store.insert(child_uid, child);
        store.insert(grand_uid, grand);

        let resolved_master = ResolvedMaterialV2::resolve_chain(
            master_uid,
            MaterialRenderState::default(),
            |id| store.get(&id).ok_or_else(|| Error("missing".into())),
        )
        .unwrap();
        let resolved_grand = ResolvedMaterialV2::resolve_chain(
            grand_uid,
            MaterialRenderState::default(),
            |id| store.get(&id).ok_or_else(|| Error("missing".into())),
        )
        .unwrap();

        assert_eq!(resolved_grand.shader_uid, shader);
        assert_eq!(resolved_grand.params.get("roughness"), Some(&ParamValue::F32(0.8)));
        assert_eq!(resolved_grand.params.get("metallic"), Some(&ParamValue::F32(0.0)));
        assert_eq!(resolved_grand.textures.get("albedo_map"), Some(&Some(tex_b)));
        assert_eq!(resolved_grand.render_state.depth_test, DepthCompareOp::Less);
        // Pure param/texture/raster depth_test overrides keep exact same EffectiveCompileKey!
        assert_eq!(
            resolved_master.effective_compile_key,
            resolved_grand.effective_compile_key
        );

        let bytes = resolved_grand.encode().unwrap();
        let decoded = ResolvedMaterialV2::decode(&bytes).unwrap();
        assert_eq!(decoded, resolved_grand);
    }

    #[test]
    fn cull_none_automatically_derives_double_sided_keyword() {
        let shader = builtin_uids::lit_shader();
        let single_uid = AssetUid::deterministic("test", "/assets/mat/single");
        let double_uid = AssetUid::deterministic("test", "/assets/mat/double");

        let single = MaterialAssetV2::master(shader);
        let mut double = MaterialAssetV2::master(shader);
        double.render_state_overrides.cull = Some(MaterialCullMode::None);

        let mut store = HashMap::new();
        store.insert(single_uid, single);
        store.insert(double_uid, double);

        let res_single = ResolvedMaterialV2::resolve_chain(
            single_uid,
            MaterialRenderState::default(),
            |id| store.get(&id).ok_or_else(|| Error("missing".into())),
        )
        .unwrap();
        let res_double = ResolvedMaterialV2::resolve_chain(
            double_uid,
            MaterialRenderState::default(),
            |id| store.get(&id).ok_or_else(|| Error("missing".into())),
        )
        .unwrap();

        assert_eq!(
            res_single.keywords.get("DOUBLE_SIDED"),
            Some(&VariantValue::Bool(false))
        );
        assert_eq!(
            res_double.keywords.get("DOUBLE_SIDED"),
            Some(&VariantValue::Bool(true))
        );
        assert_ne!(
            res_single.effective_compile_key,
            res_double.effective_compile_key
        );
    }

    #[test]
    fn inheritance_rejects_cycles_and_enforces_locked_static_switches() {
        let shader = builtin_uids::lit_shader();
        let a_uid = AssetUid::deterministic("test", "/assets/mat/a");
        let b_uid = AssetUid::deterministic("test", "/assets/mat/b");

        let mut cycle_store = HashMap::new();
        cycle_store.insert(a_uid, MaterialAssetV2::child(b_uid));
        cycle_store.insert(b_uid, MaterialAssetV2::child(a_uid));
        let err = ResolvedMaterialV2::resolve_chain(
            a_uid,
            MaterialRenderState::default(),
            |id| cycle_store.get(&id).ok_or_else(|| Error("missing".into())),
        )
        .unwrap_err();
        assert!(err.to_string().contains("cyclic"));

        let mut master = MaterialAssetV2::master(shader);
        master.lock_static_switches = true;
        master
            .keyword_overrides
            .insert("USE_WIND".into(), VariantValue::Bool(false));
        let mut child = MaterialAssetV2::child(a_uid);
        child
            .keyword_overrides
            .insert("USE_WIND".into(), VariantValue::Bool(true));

        let mut lock_store = HashMap::new();
        lock_store.insert(a_uid, master);
        lock_store.insert(b_uid, child);
        let err = ResolvedMaterialV2::resolve_chain(
            b_uid,
            MaterialRenderState::default(),
            |id| lock_store.get(&id).ok_or_else(|| Error("missing".into())),
        )
        .unwrap_err();
        assert!(err.to_string().contains("locked static switches"));
    }

    #[test]
    fn cleans_inactive_ghost_texture_overrides() {
        let mut mat = MaterialAssetV2::default();
        let t1 = AssetUid::deterministic("test", "/assets/tex/albedo");
        let t2 = AssetUid::deterministic("test", "/assets/tex/detail");
        mat.texture_overrides.insert("albedo_map".into(), Some(t1));
        mat.texture_overrides.insert("detail_map".into(), Some(t2));
        let active: HashSet<String> = ["albedo_map".into()].into_iter().collect();
        let removed = mat.clean_inactive_texture_overrides(&active);
        assert_eq!(removed, vec!["detail_map".to_string()]);
        assert!(mat.texture_overrides.contains_key("albedo_map"));
        assert!(!mat.texture_overrides.contains_key("detail_map"));
    }

    #[test]
    fn shader_lock_static_switches_enforced_across_three_level_chain_and_blend() {
        let shader = builtin_uids::lit_shader();
        let root_uid = AssetUid::deterministic("test", "/assets/mat/sh_lock_root");
        let mid_uid = AssetUid::deterministic("test", "/assets/mat/sh_lock_mid");
        let leaf_uid = AssetUid::deterministic("test", "/assets/mat/sh_lock_leaf");

        let mut root = MaterialAssetV2::master(shader);
        root.keyword_overrides
            .insert("USE_WIND".into(), VariantValue::Bool(false));

        // 1. Intermediate child overriding static keyword under shader-level lock must fail even when leaf has no overrides.
        let mut mid_kw = MaterialAssetV2::child(root_uid);
        mid_kw
            .keyword_overrides
            .insert("USE_WIND".into(), VariantValue::Bool(true));
        let leaf = MaterialAssetV2::child(mid_uid);
        let store_kw = HashMap::from([
            (root_uid, root.clone()),
            (mid_uid, mid_kw),
            (leaf_uid, leaf.clone()),
        ]);
        let err = ResolvedMaterialV2::resolve_chain_with_options(
            leaf_uid,
            MaterialRenderState::default(),
            true,
            |id| store_kw.get(&id).ok_or_else(|| Error("missing".into())),
        )
        .unwrap_err();
        assert!(err.to_string().contains("locked static switches"), "{err}");

        // 2. Intermediate child changing compile-time blend (Opaque -> Mask) under shader-level lock must fail.
        let mut mid_blend = MaterialAssetV2::child(root_uid);
        mid_blend.render_state_overrides.blend = Some(MaterialBlendMode::Mask);
        let store_blend = HashMap::from([
            (root_uid, root.clone()),
            (mid_uid, mid_blend),
            (leaf_uid, leaf.clone()),
        ]);
        let err = ResolvedMaterialV2::resolve_chain_with_options(
            leaf_uid,
            MaterialRenderState::default(),
            true,
            |id| store_blend.get(&id).ok_or_else(|| Error("missing".into())),
        )
        .unwrap_err();
        assert!(err.to_string().contains("locked static switches"), "{err}");

        // 3. Valid dynamic param override on 3-level chain under shader-level lock succeeds and propagates lock flag.
        let mut mid_ok = MaterialAssetV2::child(root_uid);
        mid_ok
            .param_overrides
            .insert("roughness".into(), ParamValue::F32(0.3));
        let store_ok = HashMap::from([(root_uid, root), (mid_uid, mid_ok), (leaf_uid, leaf)]);
        let resolved = ResolvedMaterialV2::resolve_chain_with_options(
            leaf_uid,
            MaterialRenderState::default(),
            true,
            |id| store_ok.get(&id).ok_or_else(|| Error("missing".into())),
        )
        .unwrap();
        assert!(resolved.lock_static_switches);
        assert_eq!(resolved.params.get("roughness"), Some(&ParamValue::F32(0.3)));
    }
}
