//! O(1) Shader 2.0 `ShaderIndex` variant routing and data-driven Canonical `PipelineCache`.
//!
//! All 2.0 geometry passes use the unified 3-group Storage ABI (`effective_layout_groups_v2`):
//! - `@group(0)`: Canonical per pass family (`Forward`/`Deferred`/`Shadow`/`PrePass` + `user_globals` + 4 static samplers)
//! - `@group(1)`: 100% reflection-driven per-variant material bindings (`materials` SSBO + active textures/samplers)
//! - `@group(2)`: Canonical per pass family (`objects` 304B SSBO + optional `lightmap`/`planar_color`)
//!
//! Strict Default geometric pass fallback gating:
//! A draw falls back to `engine/shadow.shader.toml` or `engine/velocity.shader.toml` **strictly iff**
//! compiler IR reflection proves `!has_wpo && !has_alpha_clip && !has_pdo && !is_transparent` for its
//! effective variant. Any active WPO, AlphaClip, or PDO runs its own auto-synthesized geometric pass.

use super::{DEPTH, PbrShaders, SCENE_COLOR, SHADOW_DEPTH, StageProgram, VERTEX_STRIDE};
use crate::fileloader::{
    material_v2::MaterialRenderState,
    shader::{Binding, BindingKind, DepthRoles, EffectiveBinding, Stage, VariantValue},
    shader_v2::{
        CompiledVariant, ExtraPassDesc, ShaderCapabilities, ShaderEntry, ShaderLibraryV2,
        ShadingModelId, compute_variant_key_hash, effective_layout_groups_v2,
    },
    uid::{AssetUid, builtin_uids},
};
use crate::foundation::{Error, Result};
use crate::render::DebugViewMode;
use crate::render::scene_draw::{
    DRAW_INSTANCE_VERTEX_LAYOUT, PREV_POSITION_VERTEX_LAYOUT, PassTag,
};
use crate::rhi::{gfx, gpu};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Index;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjectGroupKind {
    None,
    Minimal,
    Deferred,
    Forward,
}

#[derive(Default)]
struct ShaderRecord {
    shading_model: ShadingModelId,
    inferred_pass_keywords: BTreeMap<String, Vec<String>>,
    default_keywords: BTreeMap<String, VariantValue>,
    extra_passes: Vec<ExtraPassDesc>,
    /// O(1) lookup by `(pass_name, variant_key_hash)`.
    by_pass_hash: HashMap<(String, u64), u16>,
    /// Fallback first compiled variant index per `pass_name`.
    default_by_pass: HashMap<String, u16>,
    /// First compiled variant index per `role`.
    by_role: HashMap<String, u16>,
    variant_caps: Vec<ShaderCapabilities>,
    variant_roles: Vec<String>,
}

/// Pre-indexed O(1) lookup table over a Shader 2.0 `ShaderLibraryV2` (`FLXSHD02`).
#[derive(Default)]
pub struct ShaderIndex {
    library_sig: (usize, usize, usize),
    shaders: Vec<ShaderRecord>,
    uid_to_shader: HashMap<AssetUid, u16>,
    builtin_lit: Option<u16>,
    builtin_unlit: Option<u16>,
    builtin_shadow: Option<u16>,
    builtin_velocity: Option<u16>,
    builtin_role_variants: HashMap<String, (u16, u16)>,
    global_role_variants: HashMap<String, (u16, u16)>,
    global_pass_variants: HashMap<String, (u16, u16)>,
    skybox_variant: Option<(u16, u16)>,
    opaque_snapshot_variant: Option<(u16, u16)>,
    tone_map_linear: Option<(u16, u16)>,
    tone_map_srgb: Option<(u16, u16)>,
    ui_linear: Option<(u16, u16)>,
    ui_srgb: Option<(u16, u16)>,
}

impl ShaderIndex {
    pub fn build(library: &ShaderLibraryV2) -> Self {
        let mut idx = Self {
            library_sig: Self::signature(library),
            ..Default::default()
        };

        for (s_i, shader) in library.shaders.iter().enumerate() {
            let shader_idx = s_i as u16;
            let is_builtin = shader.path.starts_with("engine/")
                || shader.uid == builtin_uids::lit_shader()
                || shader.uid == builtin_uids::unlit_shader();
            let mut rec = ShaderRecord {
                shading_model: shader.shading_model,
                inferred_pass_keywords: shader.inferred_pass_keywords.clone(),
                default_keywords: shader.default_keywords.clone(),
                extra_passes: shader.extra_passes.clone(),
                by_pass_hash: HashMap::with_capacity(shader.variants.len()),
                default_by_pass: HashMap::new(),
                by_role: HashMap::new(),
                variant_caps: Vec::with_capacity(shader.variants.len()),
                variant_roles: Vec::with_capacity(shader.variants.len()),
            };

            for (v_i, v) in shader.variants.iter().enumerate() {
                let variant_idx = v_i as u16;
                let pair = (shader_idx, variant_idx);
                rec.by_pass_hash
                    .entry((v.pass.clone(), v.variant_key_hash))
                    .or_insert(variant_idx);
                rec.default_by_pass
                    .entry(v.pass.clone())
                    .or_insert(variant_idx);
                rec.by_role.entry(v.role.clone()).or_insert(variant_idx);
                rec.variant_caps.push(v.capabilities.clone());
                rec.variant_roles.push(v.role.clone());

                idx.global_role_variants.entry(v.role.clone()).or_insert(pair);
                idx.global_pass_variants.entry(v.pass.clone()).or_insert(pair);
                if is_builtin {
                    idx.builtin_role_variants
                        .entry(v.role.clone())
                        .or_insert(pair);
                }

                match v.role.as_str() {
                    "skybox" if idx.skybox_variant.is_none() => idx.skybox_variant = Some(pair),
                    "opaque_snapshot" if idx.opaque_snapshot_variant.is_none() => {
                        idx.opaque_snapshot_variant = Some(pair);
                    }
                    "tone_map" => match v.values.get("OUTPUT_SRGB") {
                        Some(VariantValue::Bool(true)) if idx.tone_map_srgb.is_none() => {
                            idx.tone_map_srgb = Some(pair);
                        }
                        Some(VariantValue::Bool(false)) | None if idx.tone_map_linear.is_none() => {
                            idx.tone_map_linear = Some(pair);
                        }
                        _ => {}
                    },
                    "ui_2d" => match v.values.get("OUTPUT_SRGB") {
                        Some(VariantValue::Bool(true)) if idx.ui_srgb.is_none() => {
                            idx.ui_srgb = Some(pair);
                        }
                        Some(VariantValue::Bool(false)) | None if idx.ui_linear.is_none() => {
                            idx.ui_linear = Some(pair);
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }

            idx.uid_to_shader.insert(shader.uid, shader_idx);
            if shader.uid == builtin_uids::lit_shader()
                || shader.path == "engine/surface/lit.shader.toml"
                || shader.path == "engine/lit.shader.toml"
            {
                idx.builtin_lit = Some(shader_idx);
            }
            if shader.uid == builtin_uids::unlit_shader()
                || shader.path == "engine/surface/unlit.shader.toml"
                || shader.path == "engine/unlit.shader.toml"
            {
                idx.builtin_unlit = Some(shader_idx);
            }
            if shader.uid == builtin_uids::shadow_shader()
                || shader.path == "engine/system/shadow.shader.toml"
                || shader.path == "engine/shadow.shader.toml"
            {
                idx.builtin_shadow = Some(shader_idx);
            }
            if shader.path == "engine/system/velocity.shader.toml"
                || shader.path == "engine/velocity.shader.toml"
            {
                idx.builtin_velocity = Some(shader_idx);
            }
            idx.shaders.push(rec);
        }

        idx
    }

    fn signature(library: &ShaderLibraryV2) -> (usize, usize, usize) {
        let total_variants: usize = library.shaders.iter().map(|s| s.variants.len()).sum();
        (
            std::ptr::from_ref(library) as usize,
            library.shaders.len(),
            total_variants ^ (library.blobs.len().wrapping_mul(31)),
        )
    }

    /// Rebuilds the index if `library` changed (returns `true` so callers invalidate PSO caches).
    pub fn ensure_library(&mut self, library: &ShaderLibraryV2) -> bool {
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

    pub(crate) fn has_builtin(&self, role: &str) -> bool {
        self.builtin_role_variants.contains_key(role)
    }

    pub fn shader_idx(&self, uid: AssetUid) -> Option<u16> {
        self.uid_to_shader.get(&uid).copied().or_else(|| {
            if uid == builtin_uids::lit_shader() {
                self.builtin_lit
            } else if uid == builtin_uids::unlit_shader() {
                self.builtin_unlit
            } else {
                None
            }
        })
    }

    pub fn extra_pass_count(&self, shader_uid: AssetUid) -> u16 {
        let Some(id) = self.shader_idx(shader_uid) else {
            return 0;
        };
        self.shaders
            .get(id as usize)
            .map_or(0, |r| r.extra_passes.len() as u16)
    }

    /// O(1) scoped variant lookup inside `shader_idx` for `pass_name`.
    fn resolve_variant_in(
        &self,
        shader_idx: u16,
        pass_name: &str,
        keywords: &BTreeMap<String, VariantValue>,
        overrides: &[(&str, VariantValue)],
    ) -> Option<u16> {
        let rec = self.shaders.get(shader_idx as usize)?;
        let scope = rec.inferred_pass_keywords.get(pass_name);
        let mut scoped_vals = BTreeMap::new();
        if let Some(scope_kws) = scope {
            for kw in scope_kws {
                let val = overrides
                    .iter()
                    .find(|(k, _)| *k == kw.as_str())
                    .map(|(_, v)| v.clone())
                    .or_else(|| keywords.get(kw).cloned())
                    .or_else(|| rec.default_keywords.get(kw).cloned());
                if let Some(v) = val {
                    scoped_vals.insert(kw.clone(), v);
                }
            }
        } else {
            for (k, v) in &rec.default_keywords {
                scoped_vals.insert(k.clone(), v.clone());
            }
            for (k, v) in keywords {
                scoped_vals.insert(k.clone(), v.clone());
            }
            for (k, v) in overrides {
                scoped_vals.insert((*k).to_owned(), v.clone());
            }
        }
        let hash = compute_variant_key_hash(pass_name, &scoped_vals, scope.map(Vec::as_slice));
        rec.by_pass_hash
            .get(&(pass_name.to_owned(), hash))
            .copied()
            .or_else(|| rec.default_by_pass.get(pass_name).copied())
    }

    fn find_role_in(&self, shader_idx: Option<u16>, role: &str) -> Option<(u16, u16)> {
        let sid = shader_idx?;
        let vid = self.shaders.get(sid as usize)?.by_role.get(role).copied()?;
        Some((sid, vid))
    }

    /// Computes effective compiler-reflected `ShaderCapabilities` for `(shader_uid, keywords, render_state)`.
    pub fn capabilities_for(
        &self,
        shader_uid: AssetUid,
        keywords: &BTreeMap<String, VariantValue>,
        render_state: MaterialRenderState,
    ) -> ShaderCapabilities {
        let sid = self.shader_idx(shader_uid).or(self.builtin_lit);
        let Some(sid) = sid else {
            return ShaderCapabilities::default();
        };
        let rec = &self.shaders[sid as usize];
        let use_mask = render_state.blend.is_alpha_mask();
        let fwd_vid = self.resolve_variant_in(
            sid,
            "forward",
            keywords,
            &[
                ("USE_ALPHA_MASK", VariantValue::Bool(use_mask)),
                ("USE_PLANAR_CLIP", VariantValue::Bool(false)),
            ],
        );
        let mut caps = fwd_vid
            .and_then(|vid| rec.variant_caps.get(vid as usize).cloned())
            .unwrap_or_else(|| {
                let mut c = ShaderCapabilities {
                    shading_model: rec.shading_model,
                    ..Default::default()
                };
                c.recompute_fallback_gates(false);
                c
            });
        // Merge runtime MaterialRenderState blend switches (Opaque -> Mask/Blend overrides).
        if use_mask {
            caps.has_alpha_clip = true;
        }
        if render_state.blend.is_transparent() {
            caps.is_transparent = true;
        }
        caps.recompute_fallback_gates(false);
        // Verify this shader actually compiled a deferred GBuffer pass before claiming deferred support.
        if caps.supports_deferred && !rec.default_by_pass.contains_key("gbuffer") {
            caps.supports_deferred = false;
        }
        caps
    }

    /// Resolves default forward PSO for built-in or requested shader (used for Group 0 reference layout).
    pub fn default_forward_key(&self, color: gfx::Format) -> Result<PipelineKey> {
        let sid = self
            .builtin_lit
            .or_else(|| {
                self.shaders
                    .iter()
                    .position(|s| s.default_by_pass.contains_key("forward"))
                    .map(|i| i as u16)
            })
            .ok_or_else(|| Error("shader library missing forward shader".into()))?;
        let vid = self
            .resolve_variant_in(
                sid,
                "forward",
                &BTreeMap::new(),
                &[
                    ("USE_ALPHA_MASK", VariantValue::Bool(false)),
                    ("USE_PLANAR_CLIP", VariantValue::Bool(false)),
                ],
            )
            .ok_or_else(|| Error("shader library missing forward variant".into()))?;
        Ok(PipelineKey {
            shader_idx: sid,
            variant_idx: vid,
            color: Some(color),
            depth: Some(DEPTH),
            samples: 1,
            cull: gfx::CullMode::Back,
            blend: gfx::Blend::Replace,
            depth_write: true,
            depth_compare: gfx::DepthCompare::Less,
            reuse_depth: false,
        })
    }

    pub fn shadow_default_key(&self, double_sided: bool) -> Option<PipelineKey> {
        let (sid, vid) = self
            .find_role_in(self.builtin_shadow, "shadow_depth")
            .or_else(|| self.global_role_variants.get("shadow_depth").copied())?;
        Some(PipelineKey {
            shader_idx: sid,
            variant_idx: vid,
            color: None,
            depth: Some(SHADOW_DEPTH),
            samples: 1,
            cull: if double_sided {
                gfx::CullMode::None
            } else {
                gfx::CullMode::Back
            },
            blend: gfx::Blend::Replace,
            depth_write: true,
            depth_compare: gfx::DepthCompare::LessEqual,
            reuse_depth: false,
        })
    }

    pub fn skybox(&self, color: gfx::Format) -> Option<PipelineKey> {
        self.skybox_variant.map(|(shader_idx, variant_idx)| PipelineKey {
            shader_idx,
            variant_idx,
            color: Some(color),
            depth: Some(DEPTH),
            samples: 1,
            cull: gfx::CullMode::None,
            blend: gfx::Blend::Replace,
            depth_write: false,
            depth_compare: gfx::DepthCompare::LessEqual,
            reuse_depth: false,
        })
    }

    pub fn opaque_snapshot(&self) -> Result<PipelineKey> {
        let (shader_idx, variant_idx) = self
            .opaque_snapshot_variant
            .ok_or_else(|| Error("missing opaque_snapshot shader for glass".into()))?;
        Ok(PipelineKey {
            shader_idx,
            variant_idx,
            color: Some(SCENE_COLOR),
            depth: None,
            samples: 1,
            cull: gfx::CullMode::None,
            blend: gfx::Blend::Replace,
            depth_write: false,
            depth_compare: gfx::DepthCompare::Always,
            reuse_depth: false,
        })
    }

    pub fn tone_map(&self, color: gfx::Format) -> Result<PipelineKey> {
        let is_srgb = matches!(color, gfx::Format::Rgba8 | gfx::Format::Bgra8);
        let (shader_idx, variant_idx) = if is_srgb {
            self.tone_map_srgb.or(self.tone_map_linear)
        } else {
            self.tone_map_linear.or(self.tone_map_srgb)
        }
        .ok_or_else(|| Error("missing tone_map shader variant".into()))?;
        Ok(PipelineKey {
            shader_idx,
            variant_idx,
            color: Some(color),
            depth: None,
            samples: 1,
            cull: gfx::CullMode::None,
            blend: gfx::Blend::Replace,
            depth_write: false,
            depth_compare: gfx::DepthCompare::Always,
            reuse_depth: false,
        })
    }

    pub fn ui_2d(&self, color: gfx::Format) -> Option<PipelineKey> {
        let is_srgb = matches!(color, gfx::Format::Rgba8 | gfx::Format::Bgra8);
        let (shader_idx, variant_idx) = if is_srgb {
            self.ui_srgb.or(self.ui_linear)
        } else {
            self.ui_linear.or(self.ui_srgb)
        }?;
        Some(PipelineKey {
            shader_idx,
            variant_idx,
            color: Some(color),
            depth: None,
            samples: 1,
            cull: gfx::CullMode::None,
            blend: gfx::Blend::Alpha,
            depth_write: false,
            depth_compare: gfx::DepthCompare::Always,
            reuse_depth: false,
        })
    }

    /// Resolves fullscreen Deferred Lighting PSO: `Blend::AdditiveRgb` in normal `Lit` mode,
    /// `Blend::Replace` in GBuffer diagnostic `DebugViewMode`s (1..=8).
    pub fn tiled_lighting_key(
        &self,
        format: gfx::Format,
        debug_view_mode: DebugViewMode,
    ) -> Result<PipelineKey> {
        let mut key = self.post_key("tiled_lighting", format, false)?;
        key.blend = if debug_view_mode == DebugViewMode::Lit {
            gfx::Blend::AdditiveRgb
        } else {
            gfx::Blend::Replace
        };
        Ok(key)
    }

    /// Resolves a built-in post-processing or pre-pass shader key.
    pub fn post_key(&self, role: &str, format: gfx::Format, both: bool) -> Result<PipelineKey> {
        let (shader_idx, variant_idx) = match role {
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
            _ => self
                .builtin_role_variants
                .get(role)
                .or_else(|| self.global_role_variants.get(role))
                .copied(),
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
            || matches!(role, "velocity" | "velocity_skinned_opaque" | "post_exterior");
        let is_prepass = is_depth_only
            || matches!(depth_role, Some((DepthRoles::VELOCITY, _)))
            || matches!(role, "velocity" | "velocity_skinned_opaque");

        Ok(PipelineKey {
            shader_idx,
            variant_idx,
            color: (!is_depth_only).then_some(format),
            depth: has_depth.then_some(DEPTH),
            samples: 1,
            cull: if both {
                gfx::CullMode::None
            } else if is_prepass {
                gfx::CullMode::Back
            } else {
                gfx::CullMode::None
            },
            blend: match role {
                "tiled_lighting" => gfx::Blend::AdditiveRgb,
                "post_dust" => gfx::Blend::Additive,
                "post_exterior" => gfx::Blend::Alpha,
                _ => gfx::Blend::Replace,
            },
            depth_write: is_prepass,
            depth_compare: if has_depth {
                gfx::DepthCompare::LessEqual
            } else {
                gfx::DepthCompare::Always
            },
            reuse_depth: false,
        })
    }

    pub fn prepass_group0_key(&self, is_velocity: bool) -> Result<PipelineKey> {
        let role = if is_velocity { "velocity" } else { "pre_depth" };
        self.post_key(role, SCENE_COLOR, false)
    }

    pub fn planar_depth_key(&self) -> Option<PipelineKey> {
        self.post_key(DepthRoles::PLANAR.opaque, SCENE_COLOR, false)
            .ok()
    }

    /// Shader 2.0 O(1) PassTag routing with strict Shadow/Depth/Velocity default fallback gating,
    /// dual-buffer skinned velocity routing, and zero-compile runtime `MaterialRenderState`.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_pass_v2(
        &self,
        shader_uid: AssetUid,
        pass_tag: PassTag,
        keywords: &BTreeMap<String, VariantValue>,
        render_state: MaterialRenderState,
        is_skinned: bool,
        reuse_depth: bool,
        color_format: Option<gfx::Format>,
        depth_format: Option<gfx::Format>,
        planar_clip: bool,
    ) -> Result<Option<PipelineKey>> {
        let sid = self.shader_idx(shader_uid).or(self.builtin_lit);
        let caps = self.capabilities_for(shader_uid, keywords, render_state);
        let use_alpha_mask = render_state.blend.is_alpha_mask() || caps.has_alpha_clip;
        let is_transparent = render_state.blend.is_transparent();
        let cull = render_state.cull.to_gfx_cull();
        let blend = render_state.blend.to_gfx_blend();
        let depth_write = render_state.depth_write;
        let depth_compare = render_state.depth_test.to_gfx_compare();

        match pass_tag {
            PassTag::Deferred => {
                if !caps.supports_deferred || is_transparent || !reuse_depth {
                    return Ok(None);
                }
                let Some(shader_idx) = sid else {
                    return Ok(None);
                };
                let Some(variant_idx) = self.resolve_variant_in(
                    shader_idx,
                    "gbuffer",
                    keywords,
                    &[("USE_ALPHA_MASK", VariantValue::Bool(use_alpha_mask))],
                ) else {
                    return Ok(None);
                };
                Ok(Some(PipelineKey {
                    shader_idx,
                    variant_idx,
                    color: Some(color_format.unwrap_or(SCENE_COLOR)),
                    depth: Some(depth_format.unwrap_or(DEPTH)),
                    samples: 1,
                    cull,
                    blend: gfx::Blend::Replace,
                    depth_write: false,
                    depth_compare: gfx::DepthCompare::Equal,
                    reuse_depth: true,
                }))
            }
            PassTag::Forward => {
                let shader_idx = sid
                    .or_else(|| {
                        self.shaders
                            .iter()
                            .position(|s| s.default_by_pass.contains_key("forward"))
                            .map(|i| i as u16)
                    })
                    .ok_or_else(|| Error("shader library missing forward shader".into()))?;
                let variant_idx = self
                    .resolve_variant_in(
                        shader_idx,
                        "forward",
                        keywords,
                        &[
                            ("USE_ALPHA_MASK", VariantValue::Bool(use_alpha_mask)),
                            ("USE_PLANAR_CLIP", VariantValue::Bool(planar_clip)),
                        ],
                    )
                    .or_else(|| {
                        self.builtin_lit.and_then(|lit| {
                            self.resolve_variant_in(
                                lit,
                                "forward",
                                &BTreeMap::new(),
                                &[
                                    ("USE_ALPHA_MASK", VariantValue::Bool(use_alpha_mask)),
                                    ("USE_PLANAR_CLIP", VariantValue::Bool(planar_clip)),
                                ],
                            )
                        })
                    })
                    .ok_or_else(|| Error("shader library missing forward variant".into()))?;
                let effective_reuse = reuse_depth && !is_transparent;
                Ok(Some(PipelineKey {
                    shader_idx,
                    variant_idx,
                    color: Some(color_format.unwrap_or(SCENE_COLOR)),
                    depth: Some(depth_format.unwrap_or(DEPTH)),
                    samples: 1,
                    cull,
                    blend,
                    depth_write: if effective_reuse {
                        false
                    } else {
                        depth_write && !is_transparent
                    },
                    depth_compare: if effective_reuse {
                        gfx::DepthCompare::Equal
                    } else {
                        depth_compare
                    },
                    reuse_depth: effective_reuse,
                }))
            }
            PassTag::ShadowDepth | PassTag::ShadowMask => {
                let allow_default =
                    caps.can_fallback_default_shadow_depth && pass_tag != PassTag::ShadowMask;
                let pair = if allow_default {
                    self.find_role_in(self.builtin_shadow, "shadow_depth")
                        .or_else(|| self.global_role_variants.get("shadow_depth").copied())
                } else {
                    // STRICT GATING: active WPO / AlphaClip / PDO MUST run its own synthesized `shadow` pass!
                    sid.and_then(|s| {
                        self.resolve_variant_in(
                            s,
                            "shadow",
                            keywords,
                            &[("USE_ALPHA_MASK", VariantValue::Bool(use_alpha_mask))],
                        )
                        .map(|v| (s, v))
                    })
                };
                Ok(pair.map(|(shader_idx, variant_idx)| PipelineKey {
                    shader_idx,
                    variant_idx,
                    color: None,
                    depth: Some(depth_format.unwrap_or(SHADOW_DEPTH)),
                    samples: 1,
                    cull,
                    blend: gfx::Blend::Replace,
                    depth_write: true,
                    depth_compare: gfx::DepthCompare::LessEqual,
                    reuse_depth: false,
                }))
            }
            PassTag::PreDepth | PassTag::PlanarDepth | PassTag::Velocity => {
                let pair = if caps.can_fallback_default_shadow_depth {
                    let default_role = match pass_tag {
                        PassTag::PreDepth => DepthRoles::PRE_DEPTH.opaque,
                        PassTag::PlanarDepth => DepthRoles::PLANAR.opaque,
                        PassTag::Velocity if is_skinned => "velocity_skinned_opaque",
                        PassTag::Velocity => DepthRoles::VELOCITY.opaque,
                        _ => unreachable!(),
                    };
                    self.find_role_in(self.builtin_velocity, default_role)
                        .or_else(|| {
                            if pass_tag == PassTag::Velocity && is_skinned {
                                self.find_role_in(
                                    self.builtin_velocity,
                                    DepthRoles::VELOCITY.opaque,
                                )
                            } else {
                                None
                            }
                        })
                        .or_else(|| self.global_role_variants.get(default_role).copied())
                        .or_else(|| {
                            (pass_tag == PassTag::Velocity && is_skinned)
                                .then(|| {
                                    self.global_role_variants
                                        .get(DepthRoles::VELOCITY.opaque)
                                        .copied()
                                })
                                .flatten()
                        })
                } else {
                    // STRICT GATING: active WPO / AlphaClip / PDO MUST run its own synthesized pass!
                    let pass_name = match pass_tag {
                        PassTag::PreDepth => "pre_depth",
                        PassTag::PlanarDepth => "planar",
                        PassTag::Velocity => "velocity",
                        _ => unreachable!(),
                    };
                    sid.and_then(|s| {
                        self.resolve_variant_in(
                            s,
                            pass_name,
                            keywords,
                            &[("USE_ALPHA_MASK", VariantValue::Bool(use_alpha_mask))],
                        )
                        .map(|v| (s, v))
                    })
                };
                let color = if pass_tag == PassTag::Velocity {
                    Some(color_format.unwrap_or(SCENE_COLOR))
                } else {
                    None
                };
                Ok(pair.map(|(shader_idx, variant_idx)| PipelineKey {
                    shader_idx,
                    variant_idx,
                    color,
                    depth: Some(depth_format.unwrap_or(DEPTH)),
                    samples: 1,
                    cull,
                    blend: gfx::Blend::Replace,
                    depth_write: true,
                    depth_compare: gfx::DepthCompare::LessEqual,
                    reuse_depth: false,
                }))
            }
            PassTag::ExtraPass(idx) => {
                let Some(shader_idx) = sid else {
                    return Ok(None);
                };
                let Some(desc) = self
                    .shaders
                    .get(shader_idx as usize)
                    .and_then(|r| r.extra_passes.get(idx as usize))
                else {
                    return Ok(None);
                };
                let Some(variant_idx) =
                    self.resolve_variant_in(shader_idx, &desc.name, keywords, &[])
                else {
                    return Ok(None);
                };
                let rs = desc.render_state;
                Ok(Some(PipelineKey {
                    shader_idx,
                    variant_idx,
                    color: Some(color_format.unwrap_or(SCENE_COLOR)),
                    depth: Some(depth_format.unwrap_or(DEPTH)),
                    samples: 1,
                    cull: rs.cull.to_gfx_cull(),
                    blend: rs.blend.to_gfx_blend(),
                    depth_write: rs.depth_write,
                    depth_compare: rs.depth_test.to_gfx_compare(),
                    reuse_depth: false,
                }))
            }
            PassTag::Custom(role) => {
                let pair = sid
                    .and_then(|s| {
                        let rec = self.shaders.get(s as usize)?;
                        rec.by_role
                            .get(role)
                            .or_else(|| rec.default_by_pass.get(role))
                            .copied()
                            .map(|v| (s, v))
                    })
                    .or_else(|| self.global_role_variants.get(role).copied())
                    .or_else(|| self.global_pass_variants.get(role).copied());
                Ok(pair.map(|(shader_idx, variant_idx)| PipelineKey {
                    shader_idx,
                    variant_idx,
                    color: color_format,
                    depth: depth_format.or_else(|| reuse_depth.then_some(DEPTH)),
                    samples: 1,
                    cull,
                    blend,
                    depth_write: !reuse_depth && depth_write && !is_transparent,
                    depth_compare: if reuse_depth {
                        gfx::DepthCompare::Equal
                    } else {
                        depth_compare
                    },
                    reuse_depth,
                }))
            }
        }
    }
}

/// Complete Shader 2.0 graphics pipeline cache key (supports zero-compile runtime render state swaps).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PipelineKey {
    pub shader_idx: u16,
    pub variant_idx: u16,
    pub color: Option<gfx::Format>,
    pub depth: Option<gfx::Format>,
    pub samples: u32,
    pub cull: gfx::CullMode,
    pub blend: gfx::Blend,
    pub depth_write: bool,
    pub depth_compare: gfx::DepthCompare,
    pub reuse_depth: bool,
}

/// Compiled graphics pipeline plus pre-classified Canonical Layout & Sort metadata.
pub struct Pipeline {
    pub raw: gfx::GraphicsPipeline,
    pub layouts: Vec<gpu::BindGroupLayout>,
    pub group_bindings: Vec<Vec<Binding>>,
    pub shader_idx: u16,
    pub variant_idx: u16,
    pub is_geometry: bool,
    pub has_material_group: bool,
    pub object_group_kind: ObjectGroupKind,
    pub uses_instance_slot1: bool,
    pub uses_prev_vertex_slot2: bool,
    pub pipeline_layout_id: u16,
    pub shader_program_id: u16,
    /// Structured 15-bit sort ID `(pipeline_layout_id << 9) | (shader_program_id << 4) | raster_id`.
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
    gfx::CullMode,
    gfx::Blend,
    bool,
    gfx::DepthCompare,
    bool,
);

/// On-demand + prewarmable graphics pipeline cache assigning structured `pso_sort_id`s
/// grouped by shared `PipelineLayout`, plus O(1) Blake3-keyed RHI `gpu::ShaderModule` reuse.
#[derive(Default)]
pub struct PipelineCache {
    pub(crate) tiles: Option<super::tiles::TileProgram>,
    shader_modules: HashMap<([u8; 32], String, [u32; 3]), gpu::ShaderModule>,
    pipelines: HashMap<PipelineKey, Pipeline>,
    pending_forward: HashSet<PipelineKey>,
    background: bool,
    layout_ids: HashMap<Vec<usize>, u16>,
    next_layout_id: u16,
    program_ids: HashMap<(u16, u16, u16), u16>,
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
        self.shader_modules.clear();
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

    pub(crate) fn get_or_create_shader_module(
        &mut self,
        device: &dyn gpu::Device,
        label: &str,
        program: &StageProgram<'_>,
        workgroup_size: [u32; 3],
    ) -> Result<gpu::ShaderModule> {
        let key = program.module_key(workgroup_size);
        if let Some(cached) = self.shader_modules.get(&key) {
            return Ok(cached.clone());
        }
        let module = program.create_module(device, label, workgroup_size)?;
        self.shader_modules.insert(key, module.clone());
        Ok(module)
    }

    pub fn cached_shader_module_count(&self) -> usize {
        self.shader_modules.len()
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

    fn variant_of<'a>(
        shaders: PbrShaders<'a>,
        key: PipelineKey,
    ) -> Result<(&'a ShaderEntry, &'a CompiledVariant)> {
        let shader = shaders
            .library
            .shaders
            .get(key.shader_idx as usize)
            .ok_or_else(|| Error(format!("invalid shader index {}", key.shader_idx)))?;
        let variant = shader
            .variants
            .get(key.variant_idx as usize)
            .ok_or_else(|| {
                Error(format!(
                    "invalid variant index {} on shader '{}'",
                    key.variant_idx, shader.name
                ))
            })?;
        Ok((shader, variant))
    }

    fn is_forward_role(role: &str) -> bool {
        matches!(role, "forward_opaque" | "forward_transparent") || role.starts_with("extra_")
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
            if let Some(built) =
                self.build_pipeline(device, shaders, key, empty_layout, background)?
            {
                self.pipelines.insert(key, built);
            } else if Self::variant_of(shaders, key)
                .is_ok_and(|(_, v)| Self::is_forward_role(&v.role))
            {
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
        if !self.contains_key(&key)
            && self.background
            && Self::variant_of(shaders, key).is_ok_and(|(_, v)| Self::is_forward_role(&v.role))
        {
            let Some(pipe) = self.build_pipeline(device, shaders, key, empty_layout, true)? else {
                self.pending_forward.insert(key);
                return Ok(None);
            };
            self.pipelines.insert(key, pipe);
        }
        self.get_or_create(device, shaders, key, empty_layout)
            .map(Some)
    }

    pub fn get_or_create(
        &mut self,
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        key: PipelineKey,
        empty_layout: &gpu::BindGroupLayout,
    ) -> Result<&Pipeline> {
        if !self.pipelines.contains_key(&key) {
            let built = self
                .build_pipeline(device, shaders, key, empty_layout, false)?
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
        let (shader, variant) = Self::variant_of(shaders, key)?;
        let is_geometry = is_geometry_role(&variant.role)
            || variant.bindings.iter().any(|b| b.group == 2);
        validate_geometry_binding_groups_v2(shader, variant, is_geometry)?;

        let mut eff_groups = effective_layout_groups_v2(&variant.role, &variant.bindings);
        if eff_groups.is_empty() {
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

        let has_material_group = eff_groups.get(1).is_some_and(|g1| !g1.is_empty());
        let object_group_kind = classify_object_group_kind(&variant.role, eff_groups.get(2));
        let vs_inputs = variant
            .stages
            .iter()
            .find(|s| s.kind == Stage::Vertex)
            .map(|s| s.inputs.as_slice())
            .unwrap_or(&[]);
        let uses_instance_slot1 = is_geometry || vs_inputs.iter().any(|i| i.location == 7);
        let uses_prev_vertex_slot2 = variant.role == "velocity_skinned_opaque"
            || vs_inputs.iter().any(|i| i.location == 8);

        let vertex = shaders.stage(variant, Stage::Vertex)?;
        let vertex_module =
            self.get_or_create_shader_module(device, &variant.pass, &vertex, [0; 3])?;
        let fragment = if variant.stages.iter().any(|s| s.kind == Stage::Fragment) {
            let program = shaders.stage(variant, Stage::Fragment)?;
            let module =
                self.get_or_create_shader_module(device, &variant.pass, &program, [0; 3])?;
            Some((program, module))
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

        let mut vb_layout = Vec::with_capacity(3);
        if is_geometry {
            let needs_extra_mesh_attrs = vs_inputs
                .iter()
                .any(|i| (1..=6).contains(&i.location));
            let pos_only = !needs_extra_mesh_attrs
                && (matches!(DepthRoles::classify(&variant.role), Some((_, false)))
                    || variant.role == "velocity_skinned_opaque");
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
            if uses_prev_vertex_slot2 {
                vb_layout.push(PREV_POSITION_VERTEX_LAYOUT);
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
        let depth = key.depth.map(|format| gfx::DepthState {
            format,
            write: key.depth_write,
            compare: key.depth_compare,
            bias: if is_shadow {
                gfx::DepthBias {
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                }
            } else {
                gfx::DepthBias::ZERO
            },
        });

        let desc = gpu::GraphicsPipelineDesc {
            label: &variant.pass,
            vertex: vertex.as_gpu(&vertex_module),
            fragment: fragment.as_ref().map(|(prog, module)| prog.as_gpu(module)),
            layout: &layouts,
            vertex_buffers: &vb_layout,
            colors: &colors,
            depth,
            topology: gfx::Topology::TriangleList,
            cull: key.cull,
            samples: key.samples.max(1),
        };

        let layout_sig: Vec<usize> = layouts
            .iter()
            .map(gpu::BindGroupLayout::resource_key)
            .collect();
        let pipeline_layout_id = *self.layout_ids.entry(layout_sig).or_insert_with(|| {
            self.next_layout_id = self.next_layout_id.saturating_add(1);
            self.next_layout_id
        });
        let shader_program_id = *self
            .program_ids
            .entry((pipeline_layout_id, key.shader_idx, key.variant_idx))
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
            key.cull,
            key.blend,
            key.depth_write,
            key.depth_compare,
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
            let Some(raw) = device.prepare_graphics_pipeline(&desc)? else {
                return Ok(None);
            };
            raw
        } else {
            device.graphics_pipeline(&desc)?
        };

        Ok(Some(Pipeline {
            raw,
            layouts,
            group_bindings,
            shader_idx: key.shader_idx,
            variant_idx: key.variant_idx,
            is_geometry,
            has_material_group,
            object_group_kind,
            uses_instance_slot1,
            uses_prev_vertex_slot2,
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

fn is_geometry_role(role: &str) -> bool {
    matches!(
        role,
        "forward_opaque"
            | "forward_transparent"
            | "deferred"
            | "shadow_depth"
            | "shadow_mask"
            | "shadow_opaque"
            | "pre_depth_opaque"
            | "pre_depth_mask"
            | "pre_depth_planar_opaque"
            | "pre_depth_planar_mask"
            | "velocity_opaque"
            | "velocity_skinned_opaque"
            | "velocity_mask"
    ) || role.starts_with("extra_")
}

fn classify_object_group_kind(
    role: &str,
    g2: Option<&Vec<EffectiveBinding>>,
) -> ObjectGroupKind {
    let Some(g2) = g2 else {
        return ObjectGroupKind::None;
    };
    if g2.is_empty() {
        return ObjectGroupKind::None;
    }
    if role == "deferred" {
        return ObjectGroupKind::Deferred;
    }
    if g2.iter().any(|b| b.name == "planar_color") {
        ObjectGroupKind::Forward
    } else if g2.iter().any(|b| b.name == "lightmap") {
        ObjectGroupKind::Deferred
    } else {
        ObjectGroupKind::Minimal
    }
}

fn validate_geometry_binding_groups_v2(
    shader: &ShaderEntry,
    variant: &CompiledVariant,
    is_geometry: bool,
) -> Result<()> {
    if !is_geometry || variant.bindings.is_empty() {
        return Ok(());
    }
    const FORBIDDEN_GROUP0: &[&str] = &[
        "object",
        "objects",
        "instance",
        "material",
        "materials",
        "material_heap",
        "surface",
        "mask",
        "base_color_texture",
        "normal_texture",
        "mr_texture",
        "occlusion_texture",
        "emissive_texture",
        "detail_texture",
        "base_color_sampler",
        "lightmap",
        "planar_color",
        "albedo",
    ];
    for b in &variant.bindings {
        if b.group == 0 && FORBIDDEN_GROUP0.contains(&b.name.as_str()) {
            return Err(Error(format!(
                "shader '{}' pass '{}' places '{}' in @group(0); \
                 Shader 2.0 enforces the 3-group ABI (@group(0) Pass, @group(1) Material, @group(2) Object)",
                shader.path, variant.pass, b.name
            )));
        }
    }
    let has_group2_object = variant.bindings.iter().any(|b| {
        b.group == 2 && b.binding == 0 && matches!(b.kind, BindingKind::Storage { read_only: true })
    });
    if !has_group2_object {
        return Err(Error(format!(
            "geometry shader '{}' pass '{}' (role '{}') is missing @group(2) @binding(0) Object storage buffer",
            shader.path, variant.pass, variant.role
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::material_v2::{MaterialBlendMode, MaterialCullMode};
    use crate::fileloader::shader_v2::{CompiledStageRef, MaterialLayout, StageBlob};

    fn mk_variant(
        pass: &str,
        role: &str,
        values: BTreeMap<String, VariantValue>,
        scope: &[&str],
        caps: ShaderCapabilities,
    ) -> CompiledVariant {
        let scope_vec: Vec<String> = scope.iter().map(|s| (*s).to_owned()).collect();
        let hash = compute_variant_key_hash(pass, &values, Some(&scope_vec));
        CompiledVariant {
            pass: pass.into(),
            role: role.into(),
            variant_key_hash: hash,
            values,
            bindings: Vec::new(),
            stages: vec![CompiledStageRef {
                kind: Stage::Vertex,
                entry: "vs".into(),
                blob_index: 0,
                constants: vec![],
                inputs: vec![],
                workgroup_size: [1, 1, 1],
            }],
            capabilities: caps,
            default_render_state: MaterialRenderState::default(),
        }
    }

    #[test]
    fn strict_shadow_depth_velocity_gating_and_skinned_slot2_routing() {
        let mut lib = ShaderLibraryV2::default();
        lib.intern_blob(StageBlob::from_wgsl(String::new()));

        let mut rigid_caps = ShaderCapabilities {
            shading_model: ShadingModelId::DefaultLit,
            ..Default::default()
        };
        rigid_caps.recompute_fallback_gates(false);
        assert!(rigid_caps.can_fallback_default_shadow_depth);

        let mut wpo_caps = ShaderCapabilities {
            shading_model: ShadingModelId::Foliage,
            has_wpo: true,
            ..Default::default()
        };
        wpo_caps.recompute_fallback_gates(false);
        assert!(!wpo_caps.can_fallback_default_shadow_depth);

        let mut mask_caps = ShaderCapabilities {
            shading_model: ShadingModelId::DefaultLit,
            has_alpha_clip: true,
            ..Default::default()
        };
        mask_caps.recompute_fallback_gates(false);
        assert!(!mask_caps.can_fallback_default_shadow_depth);

        let mut custom_fwd_caps = ShaderCapabilities {
            shading_model: ShadingModelId::CustomForward,
            ..Default::default()
        };
        custom_fwd_caps.recompute_fallback_gates(false);
        assert!(!custom_fwd_caps.supports_deferred);

        // Built-in shadow + velocity system shaders
        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.engine", "/shaders/shadow"),
            path: "engine/shadow.shader.toml".into(),
            name: "Shadow".into(),
            variants: vec![mk_variant("shadow", "shadow_depth", BTreeMap::new(), &[], Default::default())],
            ..Default::default()
        });
        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.engine", "/shaders/velocity"),
            path: "engine/velocity.shader.toml".into(),
            name: "GeometryPrepass".into(),
            variants: vec![
                mk_variant("pre-depth-opaque", "pre_depth_opaque", BTreeMap::new(), &[], Default::default()),
                mk_variant("velocity-opaque", "velocity_opaque", BTreeMap::new(), &[], Default::default()),
                mk_variant("velocity-skinned-opaque", "velocity_skinned_opaque", BTreeMap::new(), &[], Default::default()),
            ],
            ..Default::default()
        });

        // Custom Foliage shader with USE_WIND switch (false => rigid, true => WPO!)
        let wind_uid = AssetUid::deterministic("falx.test", "/shaders/wind_foliage");
        let wind_scope = ["USE_ALPHA_MASK", "USE_WIND"];
        let k_off = BTreeMap::from([
            ("USE_ALPHA_MASK".into(), VariantValue::Bool(false)),
            ("USE_WIND".into(), VariantValue::Bool(false)),
        ]);
        let k_on = BTreeMap::from([
            ("USE_ALPHA_MASK".into(), VariantValue::Bool(false)),
            ("USE_WIND".into(), VariantValue::Bool(true)),
        ]);
        let k_mask = BTreeMap::from([
            ("USE_ALPHA_MASK".into(), VariantValue::Bool(true)),
            ("USE_WIND".into(), VariantValue::Bool(false)),
        ]);
        lib.shaders.push(ShaderEntry {
            uid: wind_uid,
            path: "assets/shaders/wind_foliage.shader.toml".into(),
            name: "WindFoliage".into(),
            shading_model: ShadingModelId::Foliage,
            layout: MaterialLayout::build(&[], vec![], vec![]).unwrap(),
            inferred_pass_keywords: BTreeMap::from([
                ("forward".into(), vec!["USE_ALPHA_MASK".into(), "USE_WIND".into()]),
                ("gbuffer".into(), vec!["USE_ALPHA_MASK".into(), "USE_WIND".into()]),
                ("shadow".into(), vec!["USE_ALPHA_MASK".into(), "USE_WIND".into()]),
                ("pre_depth".into(), vec!["USE_ALPHA_MASK".into(), "USE_WIND".into()]),
                ("velocity".into(), vec!["USE_ALPHA_MASK".into(), "USE_WIND".into()]),
            ]),
            default_keywords: k_off.clone(),
            variants: vec![
                mk_variant("forward", "forward_opaque", k_off.clone(), &wind_scope, rigid_caps.clone()),
                mk_variant("forward", "forward_opaque", k_on.clone(), &wind_scope, wpo_caps.clone()),
                mk_variant("forward", "forward_opaque", k_mask.clone(), &wind_scope, mask_caps.clone()),
                mk_variant("gbuffer", "deferred", k_off.clone(), &wind_scope, rigid_caps.clone()),
                mk_variant("shadow", "shadow_depth", k_on.clone(), &wind_scope, wpo_caps.clone()),
                mk_variant("shadow", "shadow_mask", k_mask.clone(), &wind_scope, mask_caps.clone()),
                mk_variant("pre_depth", "pre_depth_opaque", k_on.clone(), &wind_scope, wpo_caps.clone()),
                mk_variant("velocity", "velocity_opaque", k_on.clone(), &wind_scope, wpo_caps.clone()),
            ],
            ..Default::default()
        });

        // CustomForward shader
        let toon_uid = AssetUid::deterministic("falx.test", "/shaders/toon");
        lib.shaders.push(ShaderEntry {
            uid: toon_uid,
            path: "assets/shaders/toon.shader.toml".into(),
            name: "Toon".into(),
            shading_model: ShadingModelId::CustomForward,
            variants: vec![mk_variant(
                "forward",
                "forward_opaque",
                BTreeMap::new(),
                &[],
                custom_fwd_caps,
            )],
            ..Default::default()
        });

        let index = ShaderIndex::build(&lib);
        let rs_opaque = MaterialRenderState::default();
        let rs_mask = MaterialRenderState {
            blend: MaterialBlendMode::Mask,
            cull: MaterialCullMode::None,
            ..Default::default()
        };

        // 1. USE_WIND = false (opaque) -> safely falls back to engine/shadow & engine/velocity!
        let kw_off = BTreeMap::from([("USE_WIND".into(), VariantValue::Bool(false))]);
        let s_off = index
            .resolve_pass_v2(wind_uid, PassTag::ShadowDepth, &kw_off, rs_opaque, false, false, None, None, false)
            .unwrap()
            .unwrap();
        assert_eq!(lib.shaders[s_off.shader_idx as usize].path, "engine/shadow.shader.toml");

        let v_rigid = index
            .resolve_pass_v2(wind_uid, PassTag::Velocity, &kw_off, rs_opaque, false, false, None, None, false)
            .unwrap()
            .unwrap();
        assert_eq!(lib.shaders[v_rigid.shader_idx as usize].path, "engine/velocity.shader.toml");
        assert_eq!(
            lib.shaders[v_rigid.shader_idx as usize].variants[v_rigid.variant_idx as usize].role,
            "velocity_opaque"
        );

        // Skinned rigid opaque -> routes to velocity_skinned_opaque (Slot 2)!
        let v_skinned = index
            .resolve_pass_v2(wind_uid, PassTag::Velocity, &kw_off, rs_opaque, true, false, None, None, false)
            .unwrap()
            .unwrap();
        assert_eq!(
            lib.shaders[v_skinned.shader_idx as usize].variants[v_skinned.variant_idx as usize].role,
            "velocity_skinned_opaque"
        );

        // 2. USE_WIND = true (active WPO) -> NEVER falls back to Default; runs WindFoliage's own passes!
        let kw_on = BTreeMap::from([("USE_WIND".into(), VariantValue::Bool(true))]);
        for tag in [PassTag::ShadowDepth, PassTag::PreDepth, PassTag::Velocity] {
            let key = index
                .resolve_pass_v2(wind_uid, tag, &kw_on, rs_opaque, false, false, None, None, false)
                .unwrap()
                .unwrap();
            assert_eq!(
                lib.shaders[key.shader_idx as usize].uid, wind_uid,
                "active WPO must run its own synthesized {tag:?} pass"
            );
        }

        // 3. AlphaMask -> NEVER falls back to Default Shadow; runs WindFoliage's own shadow_mask pass!
        let s_mask = index
            .resolve_pass_v2(wind_uid, PassTag::ShadowDepth, &kw_off, rs_mask, false, false, None, None, false)
            .unwrap()
            .unwrap();
        assert_eq!(lib.shaders[s_mask.shader_idx as usize].uid, wind_uid);
        assert_eq!(s_mask.cull, gfx::CullMode::None);

        // 4. CustomForward never supports Deferred
        assert!(!index.capabilities_for(toon_uid, &BTreeMap::new(), rs_opaque).supports_deferred);
        assert!(
            index
                .resolve_pass_v2(toon_uid, PassTag::Deferred, &BTreeMap::new(), rs_opaque, false, true, None, None, false)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn pipeline_cache_reuses_shader_modules_o1_by_blake3_hash() {
        use crate::render::graph::tests::FakeDevice;
        use crate::rhi::gpu::Device as _;

        let device = FakeDevice::default_wgpu_like();
        let empty_layout = device.bind_group_layout(&[]).unwrap();

        let mut lib = ShaderLibraryV2::default();
        // Same WGSL source interned twice shares identical Blake3 hash & blob_index.
        let vs_blob = lib.intern_blob(StageBlob::from_wgsl("@vertex fn vs_main() {}".into()));
        let fs_blob_a = lib.intern_blob(StageBlob::from_wgsl("@fragment fn fs_a() {}".into()));
        let fs_blob_b = lib.intern_blob(StageBlob::from_wgsl("@fragment fn fs_b() {}".into()));

        let mk_var = |pass: &str, fs_blob: u32, fs_entry: &str| CompiledVariant {
            pass: pass.into(),
            role: "forward_opaque".into(),
            variant_key_hash: 0,
            values: BTreeMap::new(),
            bindings: Vec::new(),
            stages: vec![
                CompiledStageRef {
                    kind: Stage::Vertex,
                    entry: "vs_main".into(),
                    blob_index: vs_blob,
                    constants: Vec::new(),
                    inputs: Vec::new(),
                    workgroup_size: [0; 3],
                },
                CompiledStageRef {
                    kind: Stage::Fragment,
                    entry: fs_entry.into(),
                    blob_index: fs_blob,
                    constants: Vec::new(),
                    inputs: Vec::new(),
                    workgroup_size: [0; 3],
                },
            ],
            capabilities: Default::default(),
            default_render_state: MaterialRenderState::default(),
        };

        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.test", "/shaders/mod_cache"),
            path: "assets/shaders/mod_cache.shader.toml".into(),
            name: "ModCache".into(),
            variants: vec![
                mk_var("fwd_a", fs_blob_a, "fs_a"),
                mk_var("fwd_b", fs_blob_b, "fs_b"),
            ],
            ..Default::default()
        });

        let shaders = PbrShaders::web(&lib);
        let mut cache = PipelineCache::new();
        let key_a = PipelineKey {
            shader_idx: 0,
            variant_idx: 0,
            color: Some(gfx::Format::Rgba8),
            depth: Some(gfx::Format::Depth32Float),
            samples: 1,
            cull: gfx::CullMode::Back,
            blend: gfx::Blend::Replace,
            depth_write: true,
            depth_compare: gfx::DepthCompare::LessEqual,
            reuse_depth: false,
        };
        let key_a_cull_none = PipelineKey {
            cull: gfx::CullMode::None,
            ..key_a
        };
        let key_b = PipelineKey {
            variant_idx: 1,
            ..key_a
        };

        // First pipeline creates 2 ShaderModules (vs + fs_a).
        cache
            .get_or_create(&device, shaders, key_a, &empty_layout)
            .unwrap();
        assert_eq!(device.created_shader_module_count(), 2);
        assert_eq!(cache.cached_shader_module_count(), 2);

        // Raster state change (different cull) reuses BOTH ShaderModules -> 0 new modules!
        cache
            .get_or_create(&device, shaders, key_a_cull_none, &empty_layout)
            .unwrap();
        assert_eq!(device.created_shader_module_count(), 2);
        assert_eq!(cache.cached_shader_module_count(), 2);

        // Variant B shares vs_blob (same Blake3 hash) and adds fs_b -> only 1 new module!
        cache
            .get_or_create(&device, shaders, key_b, &empty_layout)
            .unwrap();
        assert_eq!(device.created_shader_module_count(), 3);
        assert_eq!(cache.cached_shader_module_count(), 3);

        // Clearing PipelineCache invalidates the module cache cleanly (hot-reload).
        cache.clear();
        assert_eq!(cache.cached_shader_module_count(), 0);
    }
}
