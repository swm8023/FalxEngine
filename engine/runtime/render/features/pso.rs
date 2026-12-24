//! O(1) `ShaderIndex` variant routing and data-driven Canonical `PipelineCache`.
//!
//! All geometry PSOs sharing a Canonical Pass Family (`Forward`, `Shadow`, `PrePass`) and ABI
//! (`Storage` vs `LegacyUniform`) construct identical `BindGroupLayout` sequences directly from
//! `fileloader::shader::effective_layout_groups`, guaranteeing 100% alignment with
//! `falx-shader-build` (WebGPU WGSL, DX12 SM6 DXIL, PC/Android Vulkan SPIR-V) and maximizing
//! `PipelineLayout` sharing across culling/blending/depth-reuse PSO variants.

use super::{DEPTH, PbrShaders, SCENE_COLOR, SHADOW_DEPTH, StageProgram, VERTEX_STRIDE};
use crate::fileloader::{
    cooked::AlphaMode,
    shader::{
        Binding, BindingKind, CanonicalPassKind, DepthRoles, EffectiveBinding, MaterialAbi,
        ObjectAbi, ShaderLibrary, ShaderVariant, Stage, VariantValue, detect_geometry_abi,
        effective_layout_groups,
    },
    uid::AssetUid,
};
use crate::foundation::{Error, Result};
use crate::render::scene_draw::{DRAW_INSTANCE_VERTEX_LAYOUT, PassTag};
use crate::rhi::{gfx, gpu};
use std::collections::{HashMap, HashSet};
use std::ops::Index;

#[derive(Clone, Copy, Debug)]
struct ForwardVariantEntry {
    variant: usize,
    use_alpha_mask: Option<bool>,
    planar_clip: Option<bool>,
    use_base_color_texture: Option<bool>,
}

#[derive(Default)]
struct ShaderRecord {
    is_builtin: bool,
    forward_variants: Vec<ForwardVariantEntry>,
    deferred_variants: [Option<usize>; 2],
    role_variants: HashMap<String, usize>,
    pass_variants: HashMap<String, usize>,
}

/// Pre-indexed O(1) lookup table over a `ShaderLibrary`.
/// Eliminates per-draw `AssetUid::to_canonical()` heap allocations and linear variant scans.
#[derive(Default)]
pub struct ShaderIndex {
    library_sig: (usize, usize, usize, usize),
    shaders: Vec<ShaderRecord>,
    uid_to_shader: HashMap<AssetUid, usize>,
    builtin_lit_shader: Option<usize>,
    builtin_shadow_shader: Option<usize>,
    builtin_velocity_shader: Option<usize>,
    builtin_role_variants: HashMap<String, usize>,
    global_role_variants: HashMap<String, usize>,
    global_pass_variants: HashMap<String, usize>,
    skybox_variant: Option<usize>,
    opaque_snapshot_variant: Option<usize>,
    tone_map_linear: Option<usize>,
    tone_map_srgb: Option<usize>,
    ui_linear: Option<usize>,
    ui_srgb: Option<usize>,
}

impl ShaderIndex {
    pub fn build(library: &ShaderLibrary) -> Self {
        let mut idx = Self {
            library_sig: Self::signature(library),
            ..Default::default()
        };
        let mut name_to_shader: HashMap<&str, usize> = HashMap::new();

        for (v_idx, v) in library.variants.iter().enumerate() {
            let shader_id = *name_to_shader.entry(v.shader.as_str()).or_insert_with(|| {
                let id = idx.shaders.len();
                idx.shaders.push(ShaderRecord {
                    is_builtin: v.shader.starts_with("engine/"),
                    ..Default::default()
                });
                id
            });
            let rec = &mut idx.shaders[shader_id];
            rec.role_variants.entry(v.role.clone()).or_insert(v_idx);
            rec.pass_variants.entry(v.pass.clone()).or_insert(v_idx);
            idx.global_role_variants
                .entry(v.role.clone())
                .or_insert(v_idx);
            idx.global_pass_variants
                .entry(v.pass.clone())
                .or_insert(v_idx);
            if rec.is_builtin {
                idx.builtin_role_variants
                    .entry(v.role.clone())
                    .or_insert(v_idx);
            }

            if v.role == "deferred" {
                let masked = matches!(
                    v.values.get("USE_ALPHA_MASK"),
                    Some(VariantValue::Bool(true))
                );
                rec.deferred_variants[usize::from(masked)] = Some(v_idx);
            } else if v.role == "forward_opaque" {
                let flag = |name: &str| match v.values.get(name) {
                    Some(VariantValue::Bool(b)) => Some(*b),
                    _ => None,
                };
                rec.forward_variants.push(ForwardVariantEntry {
                    variant: v_idx,
                    use_alpha_mask: flag("USE_ALPHA_MASK"),
                    planar_clip: flag("USE_PLANAR_CLIP"),
                    use_base_color_texture: flag("USE_BASE_COLOR_TEXTURE"),
                });
            } else if v.role == "skybox" && idx.skybox_variant.is_none() {
                idx.skybox_variant = Some(v_idx);
            } else if v.role == "opaque_snapshot" && idx.opaque_snapshot_variant.is_none() {
                idx.opaque_snapshot_variant = Some(v_idx);
            } else if v.role == "tone_map" {
                match v.values.get("OUTPUT_SRGB") {
                    Some(VariantValue::Bool(true)) if idx.tone_map_srgb.is_none() => {
                        idx.tone_map_srgb = Some(v_idx);
                    }
                    Some(VariantValue::Bool(false)) if idx.tone_map_linear.is_none() => {
                        idx.tone_map_linear = Some(v_idx);
                    }
                    _ => {}
                }
            } else if v.role == "ui_2d" {
                match v.values.get("OUTPUT_SRGB") {
                    Some(VariantValue::Bool(true)) if idx.ui_srgb.is_none() => {
                        idx.ui_srgb = Some(v_idx);
                    }
                    Some(VariantValue::Bool(false)) if idx.ui_linear.is_none() => {
                        idx.ui_linear = Some(v_idx);
                    }
                    _ => {}
                }
            }
        }

        idx.builtin_lit_shader = name_to_shader.get("engine/lit.shader.toml").copied();
        idx.builtin_shadow_shader = name_to_shader.get("engine/shadow.shader.toml").copied();
        idx.builtin_velocity_shader = name_to_shader.get("engine/velocity.shader.toml").copied();

        for (uid_str, shader_name) in &library.shader_uids {
            if let Ok(uid) = AssetUid::parse(uid_str)
                && let Some(&shader_id) = name_to_shader.get(shader_name.as_str())
            {
                idx.uid_to_shader.insert(uid, shader_id);
            }
        }
        idx
    }

    fn signature(library: &ShaderLibrary) -> (usize, usize, usize, usize) {
        (
            std::ptr::from_ref(library) as usize,
            library.variants.len(),
            library.shader_uids.len(),
            library.sources.len(),
        )
    }

    /// Rebuilds the index if `library` differs from the previously indexed library.
    /// Returns `true` when rebuilt (signaling callers to invalidate cached `Pipeline`s).
    pub fn ensure_library(&mut self, library: &ShaderLibrary) -> bool {
        let sig = Self::signature(library);
        if self.library_sig == sig && !self.shaders.is_empty() {
            return false;
        }
        *self = Self::build(library);
        true
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    fn pick_forward_in(
        &self,
        shader_id: usize,
        use_base_color_texture: bool,
        use_alpha_mask: bool,
        planar_clip: bool,
    ) -> Option<usize> {
        let variants = &self.shaders.get(shader_id)?.forward_variants;
        // Legacy libraries had only one discard switch for both features.
        let matches_mask = |v: &ForwardVariantEntry| {
            let mask = use_alpha_mask || (planar_clip && v.planar_clip.is_none());
            v.use_alpha_mask.unwrap_or(false) == mask
        };
        let matches_texture = |v: &ForwardVariantEntry| {
            v.use_base_color_texture
                .is_none_or(|b| b == use_base_color_texture)
        };
        let candidates = variants
            .iter()
            .filter(|v| v.planar_clip.is_none_or(|b| b == planar_clip));
        candidates
            .min_by_key(|v| (!matches_texture(v), !matches_mask(v)))
            .map(|v| v.variant)
    }

    fn find_role_for_shader(&self, shader_id: Option<usize>, role: &str) -> Option<usize> {
        shader_id.and_then(|id| self.shaders.get(id)?.role_variants.get(role).copied())
    }

    fn find_custom_for_shader(&self, shader_id: Option<usize>, role: &str) -> Option<usize> {
        let rec = self.shaders.get(shader_id?)?;
        rec.role_variants
            .get(role)
            .copied()
            .or_else(|| rec.pass_variants.get(role).copied())
    }

    fn pick_deferred_in(&self, shader_id: usize, alpha: AlphaMode) -> Option<usize> {
        if !matches!(alpha, AlphaMode::Opaque | AlphaMode::Mask) {
            return None;
        }
        self.shaders.get(shader_id)?.deferred_variants[usize::from(alpha == AlphaMode::Mask)]
    }

    pub(crate) fn has_deferred_for(&self, shader_uid: AssetUid, alpha: AlphaMode) -> bool {
        let shader_id = if shader_uid == crate::fileloader::uid::builtin_uids::lit_shader() {
            self.uid_to_shader
                .get(&shader_uid)
                .copied()
                .or(self.builtin_lit_shader)
        } else {
            self.uid_to_shader.get(&shader_uid).copied()
        };
        shader_id
            .and_then(|id| self.pick_deferred_in(id, alpha))
            .is_some()
    }

    pub(crate) fn has_builtin(&self, role: &str) -> bool {
        self.builtin_role_variants.contains_key(role)
    }

    pub fn forward(
        &self,
        shader_uid: AssetUid,
        use_base_color_texture: bool,
        alpha: AlphaMode,
        double_sided: bool,
        planar_clip: bool,
    ) -> Result<PipelineKey> {
        let use_alpha_mask = alpha == AlphaMode::Mask;
        let pick =
            |id| self.pick_forward_in(id, use_base_color_texture, use_alpha_mask, planar_clip);
        let requested = self.uid_to_shader.get(&shader_uid).copied();
        let variant = requested
            .and_then(pick)
            .or_else(|| self.builtin_lit_shader.and_then(pick))
            .or_else(|| (0..self.shaders.len()).find_map(pick))
            .ok_or_else(|| Error("shader library missing forward_opaque variant".into()))?;
        Ok(PipelineKey {
            variant,
            color: Some(SCENE_COLOR),
            depth: Some(DEPTH),
            samples: 1,
            cull_override: double_sided.then_some(gfx::CullMode::None),
            blend: match alpha {
                AlphaMode::Blend => gfx::Blend::Alpha,
                AlphaMode::Additive => gfx::Blend::Additive,
                _ => gfx::Blend::Replace,
            },
            reuse_depth: false,
        })
    }

    pub fn shadow(&self, mask: bool, both: bool) -> Option<PipelineKey> {
        let role = DepthRoles::SHADOW.select(mask);
        let variant = self
            .find_role_for_shader(self.builtin_shadow_shader, role)
            .or_else(|| self.global_role_variants.get(role).copied())?;
        Some(PipelineKey {
            variant,
            color: None,
            depth: Some(SHADOW_DEPTH),
            samples: 1,
            cull_override: both.then_some(gfx::CullMode::None),
            blend: gfx::Blend::Replace,
            reuse_depth: false,
        })
    }

    pub fn skybox(&self, color: gfx::Format) -> Option<PipelineKey> {
        self.skybox_variant.map(|variant| PipelineKey {
            variant,
            color: Some(color),
            depth: Some(DEPTH),
            samples: 1,
            cull_override: None,
            blend: gfx::Blend::Replace,
            reuse_depth: false,
        })
    }

    pub fn opaque_snapshot(&self) -> Result<PipelineKey> {
        let variant = self
            .opaque_snapshot_variant
            .ok_or_else(|| Error("missing opaque_snapshot shader for glass".into()))?;
        Ok(PipelineKey {
            variant,
            color: Some(SCENE_COLOR),
            depth: None,
            samples: 1,
            cull_override: None,
            blend: gfx::Blend::Replace,
            reuse_depth: false,
        })
    }

    pub fn tone_map(&self, color: gfx::Format) -> Result<PipelineKey> {
        let is_srgb = matches!(color, gfx::Format::Rgba8 | gfx::Format::Bgra8);
        let variant = if is_srgb {
            self.tone_map_srgb
        } else {
            self.tone_map_linear
        }
        .ok_or_else(|| Error("missing tone_map shader variant".into()))?;
        Ok(PipelineKey {
            variant,
            color: Some(color),
            depth: None,
            samples: 1,
            cull_override: None,
            blend: gfx::Blend::Replace,
            reuse_depth: false,
        })
    }

    /// Resolves the built-in 2D ECS-UI overlay shader PSO key for `color` target format.
    pub fn ui_2d(&self, color: gfx::Format) -> Option<PipelineKey> {
        let is_srgb = matches!(color, gfx::Format::Rgba8 | gfx::Format::Bgra8);
        let variant = if is_srgb {
            self.ui_srgb
        } else {
            self.ui_linear
        }?;
        Some(PipelineKey {
            variant,
            color: Some(color),
            depth: None,
            samples: 1,
            cull_override: None,
            blend: gfx::Blend::Alpha,
            reuse_depth: false,
        })
    }

    /// Resolves a built-in post-processing or pre-pass shader key.
    /// Automatically bridges `"pre_depth"` / `"velocity"` to split `*_opaque` variants when present.
    pub fn post_key(&self, role: &str, format: gfx::Format, both: bool) -> Result<PipelineKey> {
        let variant = match role {
            "pre_depth" => self
                .builtin_role_variants
                .get(DepthRoles::PRE_DEPTH.opaque)
                .or_else(|| self.builtin_role_variants.get("pre_depth"))
                .copied(),
            "velocity" => self
                .builtin_role_variants
                .get(DepthRoles::VELOCITY.opaque)
                .or_else(|| self.builtin_role_variants.get("velocity"))
                .copied(),
            _ => self.builtin_role_variants.get(role).copied(),
        }
        .ok_or_else(|| Error(format!("missing built-in pass {role}")))?;

        let depth_role = DepthRoles::classify(role);
        let is_depth_only = role == "pre_depth"
            || matches!(
                depth_role,
                Some((DepthRoles::PRE_DEPTH | DepthRoles::PLANAR, _))
            );
        let has_depth = is_depth_only
            || matches!(depth_role, Some((DepthRoles::VELOCITY, _)))
            || matches!(role, "velocity" | "post_exterior");
        Ok(PipelineKey {
            variant,
            color: (!is_depth_only).then_some(format),
            depth: has_depth.then_some(DEPTH),
            samples: 1,
            cull_override: both.then_some(gfx::CullMode::None),
            blend: match role {
                "tiled_lighting" => gfx::Blend::AdditiveRgb,
                "post_dust" => gfx::Blend::Additive,
                "post_exterior" => gfx::Blend::Alpha,
                _ => gfx::Blend::Replace,
            },
            reuse_depth: false,
        })
    }

    /// Resolves the canonical `@group(0)` reference `PipelineKey` for `PrePassDepth` or `PrePassVelocity`.
    pub fn prepass_group0_key(&self, is_velocity: bool) -> Result<PipelineKey> {
        let role = if is_velocity { "velocity" } else { "pre_depth" };
        self.post_key(role, SCENE_COLOR, false)
    }

    /// Both clipped variants must exist before a capture can reuse its prepass.
    /// Older libraries fall back to clipping in Forward.
    pub fn planar_depth_key(&self) -> Option<PipelineKey> {
        self.builtin_role_variants.get(DepthRoles::PLANAR.mask)?;
        self.post_key(DepthRoles::PLANAR.opaque, SCENE_COLOR, false)
            .ok()
    }

    /// Returns true if `shader_uid` explicitly declares a custom pass matching `role`
    /// (including split `pre_depth_opaque`/`pre_depth_mask` and `velocity_opaque`/`velocity_mask`).
    pub fn has_custom_pass(&self, shader_uid: AssetUid, role: &str) -> bool {
        let Some(&shader_id) = self.uid_to_shader.get(&shader_uid) else {
            return false;
        };
        let rec = &self.shaders[shader_id];
        if rec.role_variants.contains_key(role) {
            return true;
        }
        let roles = match role {
            "pre_depth" => DepthRoles::PRE_DEPTH,
            "velocity" => DepthRoles::VELOCITY,
            _ => return false,
        };
        rec.role_variants.contains_key(roles.opaque) || rec.role_variants.contains_key(roles.mask)
    }

    /// Unity-style O(1) PassTag routing: resolves `pass_tag` on `shader_uid` first, falling back to
    /// built-in engine passes (`engine/lit.shader.toml`, `engine/shadow.shader.toml`,
    /// `engine/velocity.shader.toml`) whenever a custom shader omits that pass.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_pass(
        &self,
        shader_uid: AssetUid,
        pass_tag: PassTag,
        use_base_color_texture: bool,
        alpha: AlphaMode,
        double_sided: bool,
        reuse_depth: bool,
        color_format: Option<gfx::Format>,
        depth_format: Option<gfx::Format>,
        planar_clip: bool,
    ) -> Result<Option<PipelineKey>> {
        let requested = self.uid_to_shader.get(&shader_uid).copied();

        match pass_tag {
            PassTag::Deferred => {
                if !matches!(alpha, AlphaMode::Opaque | AlphaMode::Mask) || !reuse_depth {
                    return Ok(None);
                }
                let shader_id = if shader_uid == crate::fileloader::uid::builtin_uids::lit_shader() {
                    requested.or(self.builtin_lit_shader)
                } else {
                    requested
                };
                Ok(shader_id
                    .and_then(|id| self.pick_deferred_in(id, alpha))
                    .map(|variant| PipelineKey {
                        variant,
                        color: Some(color_format.unwrap_or(SCENE_COLOR)),
                        depth: Some(depth_format.unwrap_or(DEPTH)),
                        samples: 1,
                        cull_override: double_sided.then_some(gfx::CullMode::None),
                        blend: gfx::Blend::Replace,
                        reuse_depth: true,
                    }))
            }
            PassTag::Forward => {
                let mut key = self.forward(
                    shader_uid,
                    use_base_color_texture,
                    alpha,
                    double_sided,
                    planar_clip,
                )?;
                key.reuse_depth = reuse_depth && key.blend == gfx::Blend::Replace;
                if let Some(fmt) = color_format {
                    key.color = Some(fmt);
                }
                if let Some(dfmt) = depth_format {
                    key.depth = Some(dfmt);
                }
                Ok(Some(key))
            }
            PassTag::ShadowDepth | PassTag::ShadowMask => {
                let role = DepthRoles::SHADOW
                    .select(pass_tag == PassTag::ShadowMask || alpha == AlphaMode::Mask);
                let variant = self
                    .find_role_for_shader(requested, role)
                    .or_else(|| self.find_role_for_shader(self.builtin_shadow_shader, role))
                    .or_else(|| self.global_role_variants.get(role).copied());
                Ok(variant.map(|variant| PipelineKey {
                    variant,
                    color: None,
                    depth: Some(depth_format.unwrap_or(SHADOW_DEPTH)),
                    samples: 1,
                    cull_override: double_sided.then_some(gfx::CullMode::None),
                    blend: gfx::Blend::Replace,
                    reuse_depth: false,
                }))
            }
            PassTag::PreDepth | PassTag::PlanarDepth | PassTag::Velocity => {
                let (roles, legacy_role) = match pass_tag {
                    PassTag::PreDepth => (DepthRoles::PRE_DEPTH, Some("pre_depth")),
                    PassTag::PlanarDepth => (DepthRoles::PLANAR, None),
                    PassTag::Velocity => (DepthRoles::VELOCITY, Some("velocity")),
                    _ => unreachable!(),
                };
                let split_role = roles.select(alpha == AlphaMode::Mask);
                let pick = |id| {
                    self.find_role_for_shader(id, split_role).or_else(|| {
                        legacy_role.and_then(|role| self.find_role_for_shader(id, role))
                    })
                };
                let variant = pick(requested)
                    .or_else(|| pick(self.builtin_velocity_shader))
                    .or_else(|| self.global_role_variants.get(split_role).copied())
                    .or_else(|| {
                        legacy_role.and_then(|role| self.global_role_variants.get(role).copied())
                    });
                let color = if pass_tag == PassTag::Velocity {
                    Some(color_format.unwrap_or(SCENE_COLOR))
                } else {
                    None
                };
                Ok(variant.map(|variant| PipelineKey {
                    variant,
                    color,
                    depth: Some(depth_format.unwrap_or(DEPTH)),
                    samples: 1,
                    cull_override: double_sided.then_some(gfx::CullMode::None),
                    blend: gfx::Blend::Replace,
                    reuse_depth: false,
                }))
            }
            PassTag::Custom(role) => {
                let variant = self
                    .find_custom_for_shader(requested, role)
                    .or_else(|| self.global_role_variants.get(role).copied())
                    .or_else(|| self.global_pass_variants.get(role).copied());
                Ok(variant.map(|variant| PipelineKey {
                    variant,
                    color: color_format,
                    depth: depth_format.or_else(|| reuse_depth.then_some(DEPTH)),
                    samples: 1,
                    cull_override: double_sided.then_some(gfx::CullMode::None),
                    blend: match alpha {
                        AlphaMode::Blend => gfx::Blend::Alpha,
                        AlphaMode::Additive => gfx::Blend::Additive,
                        _ => gfx::Blend::Replace,
                    },
                    reuse_depth,
                }))
            }
        }
    }
}

/// Complete data-driven graphics pipeline cache key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PipelineKey {
    pub variant: usize,
    pub color: Option<gfx::Format>,
    pub depth: Option<gfx::Format>,
    pub samples: u32,
    pub cull_override: Option<gfx::CullMode>,
    pub blend: gfx::Blend,
    pub reuse_depth: bool,
}

/// Compiled graphics pipeline plus pre-classified Canonical Layout / ABI / Sort metadata.
pub struct Pipeline {
    pub raw: gfx::GraphicsPipeline,
    /// Positional BindGroup layouts (`layouts[g]` matches `@group(g)`).
    /// Constructed from `effective_layout_groups` so compatible variants share one `PipelineLayout`.
    pub layouts: Vec<gpu::BindGroupLayout>,
    /// Effective bindings per `@group(g)` matching `layouts[g]`.
    pub group_bindings: Vec<Vec<Binding>>,
    pub pass_kind: Option<CanonicalPassKind>,
    pub material_abi: MaterialAbi,
    pub object_abi: ObjectAbi,
    pub uses_lightmap: bool,
    pub uses_planar_color: bool,
    pub uses_instance_slot1: bool,
    pub pipeline_layout_id: u16,
    pub shader_program_id: u16,
    /// Structured 15-bit sort ID `(pipeline_layout_id << 9) | (shader_program_id << 4) | raster_id`
    /// keeping PSOs with shared `PipelineLayout`s adjacent in `SortKey` ordering.
    pub pso_sort_id: u32,
}

impl Pipeline {
    pub fn layout(&self, group: usize) -> Option<&gpu::BindGroupLayout> {
        self.layouts.get(group)
    }

    pub fn bindings(&self, group: usize) -> &[Binding] {
        self.group_bindings
            .get(group)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn group0(&self) -> Result<(&gpu::BindGroupLayout, &[Binding])> {
        let layout = self
            .layouts
            .first()
            .ok_or_else(|| Error("pipeline missing @group(0) layout".into()))?;
        Ok((layout, self.bindings(0)))
    }
}

type RasterKey = (
    Option<gfx::Format>,
    Option<gfx::Format>,
    u32,
    Option<gfx::CullMode>,
    gfx::Blend,
    bool,
);

/// On-demand + prewarmable graphics pipeline cache assigning structured `pso_sort_id`s
/// grouped by shared `PipelineLayout`.
#[derive(Default)]
pub struct PipelineCache {
    pub(crate) tiles: Option<super::tiles::TileProgram>,
    pipelines: HashMap<PipelineKey, Pipeline>,
    pending_forward: HashSet<PipelineKey>,
    background: bool,
    layout_ids: HashMap<Vec<usize>, u16>,
    next_layout_id: u16,
    program_ids: HashMap<(u16, usize), u16>,
    next_program_per_layout: HashMap<u16, u16>,
    raster_ids: HashMap<(u16, u16, RasterKey), u16>,
    next_raster_per_program: HashMap<(u16, u16), u16>,
}

impl PipelineCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.tiles = None;
        self.pipelines.clear();
        self.pending_forward.clear();
        self.background = false;
        self.layout_ids.clear();
        self.next_layout_id = 0;
        self.program_ids.clear();
        self.next_program_per_layout.clear();
        self.raster_ids.clear();
        self.next_raster_per_program.clear();
    }

    pub(crate) fn tile_program(&self) -> Result<&super::tiles::TileProgram> {
        self.tiles
            .as_ref()
            .ok_or_else(|| Error("missing light grid compute pipeline".into()))
    }

    pub fn get(&self, key: &PipelineKey) -> Option<&Pipeline> {
        self.pipelines.get(key)
    }

    pub fn contains_key(&self, key: &PipelineKey) -> bool {
        self.pipelines.contains_key(key)
    }

    pub fn len(&self) -> usize {
        self.pipelines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pipelines.is_empty()
    }

    /// Prewarms a set of known `PipelineKey`s ahead of render pass execution.
    pub fn warm_keys(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        keys: impl IntoIterator<Item = PipelineKey>,
        empty_layout: &gpu::BindGroupLayout,
        background: bool,
    ) -> Result<bool> {
        // Creation order assigns PSO sort IDs. HashSet iteration can otherwise
        // reorder equal-depth draws when a new shader variant is introduced.
        let mut missing: Vec<_> = keys
            .into_iter()
            .filter(|key| !self.pipelines.contains_key(key))
            .collect();
        missing.sort_unstable();
        missing.dedup();
        self.pending_forward.clear();
        self.background = background;
        let mut ready = true;
        for key in missing {
            if let Some(built) = self.build_pipeline(device, shaders, key, empty_layout, background)? {
                self.pipelines.insert(key, built);
            } else if shaders.library.variants[key.variant].role == "forward_opaque" {
                self.pending_forward.insert(key);
            } else {
                ready = false;
            }
        }
        Ok(ready)
    }

    pub(crate) fn pending_forward(&self, key: &PipelineKey) -> bool {
        self.pending_forward.contains(key)
    }

    pub(crate) fn all_draws_ready(&self) -> bool {
        self.pending_forward.is_empty()
    }

    /// Forward lists can omit individual draws. A depth, shadow or fullscreen
    /// dependency must be ready before scheduling the corresponding render graph.
    pub(crate) fn prepare_draw(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        key: PipelineKey,
        empty_layout: &gpu::BindGroupLayout,
    ) -> Result<Option<&Pipeline>> {
        if self.pending_forward(&key) {
            return Ok(None);
        }
        if !self.contains_key(&key) && self.background
            && shaders.library.variants.get(key.variant).is_some_and(|v| v.role == "forward_opaque")
        {
            let Some(pipe) = self.build_pipeline(device, shaders, key, empty_layout, true)? else {
                self.pending_forward.insert(key);
                return Ok(None);
            };
            self.pipelines.insert(key, pipe);
        }
        self.get_or_create(device, shaders, key, empty_layout).map(Some)
    }

    /// Looks up `key` or compiles and caches the `Pipeline` on demand (enabling `PassTag::Custom`
    /// and dynamic render target format combinations without requiring manual prewarm).
    pub fn get_or_create(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        key: PipelineKey,
        empty_layout: &gpu::BindGroupLayout,
    ) -> Result<&Pipeline> {
        if !self.pipelines.contains_key(&key) {
            let built = self.build_pipeline(device, shaders, key, empty_layout, false)?
                .ok_or_else(|| Error("synchronous graphics pipeline was not created".into()))?;
            self.pipelines.insert(key, built);
        }
        Ok(&self.pipelines[&key])
    }

    fn build_pipeline(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        key: PipelineKey,
        empty_layout: &gpu::BindGroupLayout,
        background: bool,
    ) -> Result<Option<Pipeline>> {
        let variant = shaders
            .library
            .variants
            .get(key.variant)
            .ok_or_else(|| Error(format!("invalid shader variant index {}", key.variant)))?;

        let (pass_kind, material_abi, object_abi) =
            detect_geometry_abi(&variant.role, &variant.bindings);
        validate_geometry_binding_groups(variant, pass_kind)?;

        let mut eff_groups = effective_layout_groups(&variant.role, &variant.bindings);
        if eff_groups.is_empty() {
            // Preserve at least an empty @group(0) layout so `Pipeline::group0()` works
            // uniformly on binding-free test / fullscreen passes.
            eff_groups.push(Vec::new());
        }

        let mut layouts = Vec::with_capacity(eff_groups.len());
        let mut group_bindings = Vec::with_capacity(eff_groups.len());
        for (g, entries) in eff_groups.iter().enumerate() {
            if entries.is_empty() {
                layouts.push(empty_layout.clone());
                group_bindings.push(Vec::new());
            } else {
                let gpu_entries: Vec<gpu::BindingLayoutEntry> = entries
                    .iter()
                    .map(effective_to_gpu_layout_entry)
                    .collect();
                layouts.push(device.bind_group_layout(&gpu_entries)?);
                group_bindings.push(
                    entries
                        .iter()
                        .map(|e| effective_to_binding(g as u32, e))
                        .collect(),
                );
            }
        }

        let is_geometry = pass_kind.is_some()
            || eff_groups.get(2).is_some_and(|g2| !g2.is_empty());
        let uses_instance_slot1 = is_geometry
            && (object_abi != ObjectAbi::LegacyUniform
                || matches!(
                    material_abi,
                    MaterialAbi::StorageForward | MaterialAbi::StorageCutout
                ));
        let uses_lightmap = eff_groups
            .get(2)
            .is_some_and(|g2| g2.iter().any(|b| b.name == "lightmap"));
        let uses_planar_color = eff_groups
            .get(2)
            .is_some_and(|g2| g2.iter().any(|b| b.name == "planar_color"));

        let vertex = shaders.stage(variant, Stage::Vertex)?;
        let fragment = if variant.stages.iter().any(|s| s.kind == Stage::Fragment) {
            Some(shaders.stage(variant, Stage::Fragment)?)
        } else {
            None
        };

        let mesh_attrs_full = [
            gpu::VertexAttribute {
                location: 0,
                offset: 0,
                format: gpu::VertexFormat::Float32x3,
            },
            gpu::VertexAttribute {
                location: 1,
                offset: 12,
                format: gpu::VertexFormat::Float32x3,
            },
            gpu::VertexAttribute {
                location: 2,
                offset: 24,
                format: gpu::VertexFormat::Float32x4,
            },
            gpu::VertexAttribute {
                location: 3,
                offset: 40,
                format: gpu::VertexFormat::Float32x2,
            },
            gpu::VertexAttribute {
                location: 4,
                offset: 48,
                format: gpu::VertexFormat::Float32x2,
            },
            gpu::VertexAttribute {
                location: 5,
                offset: 56,
                format: gpu::VertexFormat::Float32x4,
            },
            gpu::VertexAttribute {
                location: 6,
                offset: 72,
                format: gpu::VertexFormat::Float32x4,
            },
        ];
        let mesh_attrs_pos = [gpu::VertexAttribute {
            location: 0,
            offset: 0,
            format: gpu::VertexFormat::Float32x3,
        }];

        let mut vb_layout = Vec::with_capacity(2);
        if is_geometry {
            let pos_only = matches!(DepthRoles::classify(&variant.role), Some((_, false)));
            vb_layout.push(gpu::VertexBufferLayout {
                stride: VERTEX_STRIDE,
                step_mode: gpu::VertexStepMode::Vertex,
                attributes: if pos_only {
                    &mesh_attrs_pos
                } else {
                    &mesh_attrs_full
                },
            });
            if uses_instance_slot1 {
                vb_layout.push(DRAW_INSTANCE_VERTEX_LAYOUT);
            }
        }

        let colors: Vec<_> = match (variant.role.as_str(), key.color) {
            ("deferred", Some(scene_fmt)) => std::iter::once(scene_fmt)
                .chain(super::GBUFFER_FORMATS)
                .map(|format| gpu::ColorTarget {
                    format,
                    blend: key.blend,
                })
                .collect(),
            (_, Some(format)) => vec![gpu::ColorTarget {
                format,
                blend: key.blend,
            }],
            (_, None) => Vec::new(),
        };

        let is_shadow = matches!(
            DepthRoles::classify(&variant.role),
            Some((DepthRoles::SHADOW, _))
        );
        let depth = key.depth.map(|format| match variant.role.as_str() {
            role if DepthRoles::classify(role).is_some()
                || matches!(role, "velocity" | "pre_depth") =>
            {
                gfx::DepthState {
                    format,
                    write: true,
                    compare: gfx::DepthCompare::LessEqual,
                    bias: if is_shadow {
                        gfx::DepthBias {
                            constant: 2,
                            slope_scale: 2.0,
                            clamp: 0.0,
                        }
                    } else {
                        gfx::DepthBias::ZERO
                    },
                }
            }
            "skybox" | "post_exterior" => gfx::DepthState {
                format,
                write: false,
                compare: gfx::DepthCompare::LessEqual,
                bias: gfx::DepthBias::ZERO,
            },
            _ => gfx::DepthState {
                format,
                write: !key.reuse_depth && key.blend == gfx::Blend::Replace && variant.depth_write,
                compare: if key.reuse_depth {
                    gfx::DepthCompare::Equal
                } else {
                    gfx::DepthCompare::Less
                },
                bias: gfx::DepthBias::ZERO,
            },
        });

        let cull = key.cull_override.unwrap_or(match variant.cull.as_str() {
            "back" => gfx::CullMode::Back,
            "front" => gfx::CullMode::Front,
            _ => gfx::CullMode::None,
        });

        let desc = gpu::GraphicsPipelineDesc {
            label: &variant.pass,
            vertex: vertex.as_gpu(),
            fragment: fragment.as_ref().map(StageProgram::as_gpu),
            layout: &layouts,
            vertex_buffers: &vb_layout,
            colors: &colors,
            depth,
            topology: gfx::Topology::TriangleList,
            cull,
            samples: key.samples.max(1),
        };
        // Reserve sort IDs in key order, independent of worker completion order.
        let layout_sig: Vec<usize> = layouts.iter().map(gpu::BindGroupLayout::resource_key).collect();
        let pipeline_layout_id = *self.layout_ids.entry(layout_sig).or_insert_with(|| {
            self.next_layout_id = self.next_layout_id.saturating_add(1);
            self.next_layout_id
        });
        let shader_program_id = *self
            .program_ids
            .entry((pipeline_layout_id, key.variant))
            .or_insert_with(|| {
                let next = self
                    .next_program_per_layout
                    .entry(pipeline_layout_id)
                    .or_insert(0);
                let id = *next;
                *next = next.saturating_add(1);
                id
            });
        let raster_key: RasterKey = (
            key.color,
            key.depth,
            key.samples,
            key.cull_override,
            key.blend,
            key.reuse_depth,
        );
        let raster_id = *self
            .raster_ids
            .entry((pipeline_layout_id, shader_program_id, raster_key))
            .or_insert_with(|| {
                let next = self
                    .next_raster_per_program
                    .entry((pipeline_layout_id, shader_program_id))
                    .or_insert(0);
                let id = *next;
                *next = next.saturating_add(1);
                id
            });
        let pso_sort_id = (u32::from(pipeline_layout_id & 0x3f) << 9)
            | (u32::from(shader_program_id & 0x1f) << 4)
            | u32::from(raster_id & 0x0f);

        let raw = if background {
            let Some(raw) = device.prepare_graphics_pipeline(&desc)? else { return Ok(None) };
            raw
        } else {
            device.graphics_pipeline(&desc)?
        };
        Ok(Some(Pipeline {
            raw,
            layouts,
            group_bindings,
            pass_kind,
            material_abi,
            object_abi,
            uses_lightmap,
            uses_planar_color,
            uses_instance_slot1,
            pipeline_layout_id,
            shader_program_id,
            pso_sort_id,
        }))
    }
}

impl Index<&PipelineKey> for PipelineCache {
    type Output = Pipeline;

    fn index(&self, key: &PipelineKey) -> &Self::Output {
        &self.pipelines[key]
    }
}

fn validate_geometry_binding_groups(
    variant: &ShaderVariant,
    pass_kind: Option<CanonicalPassKind>,
) -> Result<()> {
    if pass_kind.is_none() || variant.bindings.is_empty() {
        return Ok(());
    }
    const FORBIDDEN_GROUP0: &[&str] = &[
        "object",
        "objects",
        "instance",
        "material",
        "materials",
        "surface",
        "mask",
        "base_color_texture",
        "normal_texture",
        "mr_texture",
        "occlusion_texture",
        "emissive_texture",
        "detail_texture",
        "base_color_sampler",
        "layer_texels",
        "lightmap",
        "planar_color",
        "albedo",
    ];
    for b in &variant.bindings {
        if b.group == 0 && FORBIDDEN_GROUP0.contains(&b.name.as_str()) {
            return Err(Error(format!(
                "legacy single-group geometry shader '{}' pass '{}' places '{}' in @group(0); \
                 upgrade shader to the 3-group ABI (@group(0) Pass, @group(1) Material, @group(2) Object)",
                variant.shader, variant.pass, b.name
            )));
        }
    }
    let has_group2_object = variant.bindings.iter().any(|b| {
        b.group == 2
            && b.binding == 0
            && (matches!(b.kind, BindingKind::Storage { read_only: true })
                || matches!(b.kind, BindingKind::Uniform))
    });
    if !has_group2_object {
        return Err(Error(format!(
            "geometry shader '{}' pass '{}' (role '{}') is missing @group(2) @binding(0) Object buffer (storage or dynamic uniform)",
            variant.shader, variant.pass, variant.role
        )));
    }
    Ok(())
}

pub(super) fn effective_to_gpu_layout_entry(e: &EffectiveBinding) -> gpu::BindingLayoutEntry {
    let mut visibility = gpu::ShaderStages::empty();
    if e.vertex {
        visibility |= gpu::ShaderStages::VERTEX;
    }
    if e.fragment {
        visibility |= gpu::ShaderStages::FRAGMENT;
    }
    if e.compute {
        visibility |= gpu::ShaderStages::COMPUTE;
    }
    if visibility.is_empty() {
        visibility = gpu::ShaderStages::FRAGMENT;
    }
    let kind = match e.kind {
        BindingKind::Uniform => gpu::BindingKind::Uniform,
        BindingKind::Storage { read_only } => gpu::BindingKind::Storage { read_only },
        BindingKind::Texture2D => gpu::BindingKind::Texture2D,
        BindingKind::Texture2DArray => gpu::BindingKind::Texture2DArray,
        BindingKind::Texture3D => gpu::BindingKind::Texture3D,
        BindingKind::TextureCube => gpu::BindingKind::TextureCube,
        BindingKind::DepthTexture2D => gpu::BindingKind::DepthTexture2D,
        BindingKind::Sampler => gpu::BindingKind::Sampler,
        BindingKind::ComparisonSampler => gpu::BindingKind::ComparisonSampler,
    };
    gpu::BindingLayoutEntry {
        binding: e.binding,
        visibility,
        kind,
        has_dynamic_offset: e.has_dynamic_offset,
    }
}

fn effective_to_binding(group: u32, e: &EffectiveBinding) -> Binding {
    let mut stages = Vec::with_capacity(3);
    if e.vertex {
        stages.push(Stage::Vertex);
    }
    if e.fragment {
        stages.push(Stage::Fragment);
    }
    if e.compute {
        stages.push(Stage::Compute);
    }
    Binding {
        group,
        binding: e.binding,
        name: e.name.clone(),
        kind: e.kind,
        stages,
        minimum_size: None,
        fields: Vec::new(),
    }
}
