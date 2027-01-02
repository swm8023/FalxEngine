//! O(1) Shader 2.0 `ShaderIndex` variant routing with strict Shadow/Depth/Velocity fallback gating.
//!
//! A draw falls back to `engine/system/shadow.shader.toml` or `engine/system/velocity.shader.toml`
//! **strictly iff** compiler IR reflection proves `!has_wpo && !has_alpha_clip && !has_pdo && !is_transparent`
//! for its effective variant. Any active WPO, AlphaClip, or PDO runs its own auto-synthesized geometric pass.

use super::pipeline_cache::{ComputePipelineKey, PipelineKey, StencilMode};
use crate::fileloader::{
    material_v2::{MaterialRenderState, ResolvedMaterialV2},
    shader::{DepthRoles, VariantValue},
    shader_v2::{
        ExtraPassDesc, PostStage, ShaderCapabilities, ShaderDomain, ShaderLibraryV2,
        ShadingModelId, StageBlobPayload, compute_variant_key_hash, has_sun_cascades,
    },
    uid::{AssetUid, builtin_uids},
};
use crate::foundation::{Error, Result};
use crate::render::DebugViewMode;
use crate::render::features::{DEPTH, SCENE_COLOR, SHADOW_DEPTH};
use crate::render::graph::{SystemShaderContract, validate_pass_contract};
use crate::render::scene_draw::PassTag;
use crate::rhi::gfx;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

/// Explicit raster state for `ShaderIndex::system_key`.
#[derive(Clone, Copy, Debug)]
pub struct SystemPipelineState {
    pub color: Option<gfx::Format>,
    pub depth: Option<gfx::Format>,
    pub cull: gfx::CullMode,
    pub blend: gfx::Blend,
    pub depth_write: bool,
    pub depth_compare: gfx::DepthCompare,
    pub stencil: StencilMode,
}

impl SystemPipelineState {
    pub const fn fullscreen(color: gfx::Format) -> Self {
        Self {
            color: Some(color),
            depth: None,
            cull: gfx::CullMode::None,
            blend: gfx::Blend::Replace,
            depth_write: false,
            depth_compare: gfx::DepthCompare::Always,
            stencil: StencilMode::None,
        }
    }
}

#[derive(Default)]
struct RoleVariantIndex {
    /// 2 = built-in non-surface/system shader, 1 = built-in surface shader, 0 = project shader.
    priority: u8,
    shader_idx: u16,
    scope_keywords: Vec<String>,
    declared_keywords: HashSet<String>,
    default_keywords: BTreeMap<String, VariantValue>,
    by_values: HashMap<BTreeMap<String, VariantValue>, u16>,
}

/// Indexed reflection only. No executable program or pipeline is required to
/// decide which queues an instance belongs to.
#[derive(Default)]
struct SurfaceCapabilities {
    scope: Vec<String>,
    entries: HashMap<Vec<VariantValue>, ShaderCapabilities>,
}

/// Shared by all instances of one static configuration in this library.
/// Cells contain program indices only. Render state stays on the instance.
#[derive(Debug)]
pub(crate) struct MaterialVariants {
    shader_uid: AssetUid,
    shader_idx: Option<u16>,
    keywords: BTreeMap<String, VariantValue>,
    mask: bool,
    transparent: bool,
    pub capabilities: ShaderCapabilities,
    passes: HashMap<String, OnceLock<Option<u16>>>,
    clipped_forward: OnceLock<Option<u16>>,
}

/// Reflected optional inputs consumed by a compiled `custom_post` variant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CustomPostRequirements {
    pub needs_depth: bool,
    pub needs_velocity: bool,
    pub needs_gbuffer: bool,
    pub has_group1: bool,
}

#[derive(Default)]
struct ShaderRecord {
    domain: ShaderDomain,
    post_stage: Option<PostStage>,
    post_order: i32,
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
    surfaces: Vec<SurfaceCapabilities>,
    legacy_sun: bool,
}

/// Pre-indexed O(1) lookup table over a Shader 2.0 `ShaderLibraryV2` (`FLXSHD02`).
#[derive(Default)]
pub struct ShaderIndex {
    library_sig: Option<[u8; 32]>,
    shaders: Vec<ShaderRecord>,
    materials: HashMap<[u8; 32], Arc<MaterialVariants>>,
    uid_to_shader: HashMap<AssetUid, u16>,
    builtin_lit: Option<u16>,
    builtin_unlit: Option<u16>,
    builtin_shadow: Option<u16>,
    builtin_velocity: Option<u16>,
    builtin_role_variants: HashMap<String, (u16, u16)>,
    global_role_variants: HashMap<String, (u16, u16)>,
    global_pass_variants: HashMap<String, (u16, u16)>,
    role_variants: HashMap<String, RoleVariantIndex>,
    pub(crate) binds_sun_cascades: bool,
    legacy_tiled_sun: bool,
    legacy_scatter: bool,
    legacy_dust: bool,
}

impl ShaderIndex {
    pub fn signature(&self) -> Option<[u8; 32]> {
        self.library_sig
    }

    pub fn build(library: &ShaderLibraryV2) -> Self {
        Self::build_with_signature(library, library.content_signature())
    }

    fn build_with_signature(library: &ShaderLibraryV2, signature: [u8; 32]) -> Self {
        let mut idx = Self {
            library_sig: Some(signature),
            ..Default::default()
        };

        for (s_i, shader) in library.shaders.iter().enumerate() {
            let shader_idx = s_i as u16;
            let is_builtin_surface = shader.uid == builtin_uids::lit_shader()
                || shader.uid == builtin_uids::unlit_shader()
                || shader.path.starts_with("engine/surface/")
                || shader.path == "engine/lit.shader.toml"
                || shader.path == "engine/unlit.shader.toml";
            let is_builtin = is_builtin_surface || shader.path.starts_with("engine/");
            let role_priority = if is_builtin && !is_builtin_surface {
                2u8
            } else if is_builtin {
                1u8
            } else {
                0u8
            };
            let mut rec = ShaderRecord {
                domain: shader.domain,
                post_stage: shader.post_stage,
                post_order: shader.post_order,
                shading_model: shader.shading_model,
                inferred_pass_keywords: shader.inferred_pass_keywords.clone(),
                default_keywords: shader.default_keywords.clone(),
                extra_passes: shader.extra_passes.clone(),
                by_pass_hash: HashMap::with_capacity(shader.variants.len()),
                default_by_pass: HashMap::new(),
                by_role: HashMap::new(),
                surfaces: Vec::new(),
                legacy_sun: false,
            };

            for (v_i, v) in shader.variants.iter().enumerate() {
                // Index reflection once per library, including clipped forward
                // and extra passes. Stripped-out programs require no bindings.
                if has_sun_cascades(&v.bindings) {
                    idx.binds_sun_cascades = true;
                } else {
                    let reads_sun = v.bindings.iter().any(|b| b.group == 0 && b.name == "shadow_map");
                    match v.role.as_str() {
                        "post_scatter" => idx.legacy_scatter = true,
                        "post_dust" => idx.legacy_dust = true,
                        "tiled_lighting" => idx.legacy_tiled_sun |= reads_sun || v.bindings.is_empty(),
                        _ => {
                            rec.legacy_sun |= reads_sun
                                || (v.bindings.is_empty() && v.role.starts_with("forward_"));
                        }
                    }
                }
                let variant_idx = v_i as u16;
                let pair = (shader_idx, variant_idx);
                rec.by_pass_hash
                    .entry((v.pass.clone(), v.variant_key_hash))
                    .or_insert(variant_idx);
                rec.default_by_pass
                    .entry(v.pass.clone())
                    .or_insert(variant_idx);
                rec.by_role.entry(v.role.clone()).or_insert(variant_idx);

                idx.global_role_variants.entry(v.role.clone()).or_insert(pair);
                idx.global_pass_variants.entry(v.pass.clone()).or_insert(pair);
                if is_builtin {
                    idx.builtin_role_variants
                        .entry(v.role.clone())
                        .or_insert(pair);
                }

                let entry =
                    idx.role_variants
                        .entry(v.role.clone())
                        .or_insert_with(|| RoleVariantIndex {
                            priority: role_priority,
                            shader_idx,
                            scope_keywords: shader
                                .inferred_pass_keywords
                                .get(&v.pass)
                                .cloned()
                                .unwrap_or_default(),
                            declared_keywords: shader.default_keywords.keys().cloned().collect(),
                            default_keywords: shader.default_keywords.clone(),
                            by_values: HashMap::new(),
                        });
                if role_priority > entry.priority {
                    *entry = RoleVariantIndex {
                        priority: role_priority,
                        shader_idx,
                        scope_keywords: shader
                            .inferred_pass_keywords
                            .get(&v.pass)
                            .cloned()
                            .unwrap_or_default(),
                        declared_keywords: shader.default_keywords.keys().cloned().collect(),
                        default_keywords: shader.default_keywords.clone(),
                        by_values: HashMap::new(),
                    };
                }
                if entry.shader_idx == shader_idx {
                    for k in v.values.keys() {
                        entry.declared_keywords.insert(k.clone());
                        if !entry.scope_keywords.contains(k) {
                            entry.scope_keywords.push(k.clone());
                        }
                    }
                    let mut scoped = BTreeMap::new();
                    for kw in &entry.scope_keywords {
                        if let Some(val) = v.values.get(kw).or_else(|| entry.default_keywords.get(kw))
                        {
                            scoped.insert(kw.clone(), val.clone());
                        }
                    }
                    entry.by_values.entry(scoped).or_insert(variant_idx);
                }
            }

            // Prefer Forward pass reflection first so capabilities like `transmission`
            // (which are DCE-pruned in the opaque GBuffer pass) are preserved accurately.
            for pass in ["forward", "gbuffer"] {
                let mut surface = SurfaceCapabilities::default();
                for v in shader.variants.iter().filter(|v| v.pass == pass) {
                    if v.values.get("USE_PLANAR_CLIP") == Some(&VariantValue::Bool(true)) {
                        continue;
                    }
                    if surface.entries.is_empty() {
                        surface.scope = v.values.keys().cloned().collect();
                    }
                    surface
                        .entries
                        .insert(v.values.values().cloned().collect(), v.capabilities.clone());
                }
                if !surface.entries.is_empty() {
                    rec.surfaces.push(surface);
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

    /// Rebuilds the index if `library` content changed (returns `true` so callers invalidate PSO caches).
    pub fn ensure_library(&mut self, library: &ShaderLibraryV2) -> bool {
        let sig = library.content_signature();
        if self.library_sig == Some(sig) {
            return false;
        }
        *self = Self::build_with_signature(library, sig);
        true
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    // A single atlas is shared by surfaces, mirror/lens captures and fog.
    // Never leave a legacy receiver sampling only the new near projection.
    pub(crate) fn can_use_sun_cascades<'a>(
        &self,
        mut materials: impl Iterator<Item = &'a MaterialVariants>,
        deferred: bool,
        fog: bool,
        dust: bool,
    ) -> bool {
        self.binds_sun_cascades
            && !(deferred && self.legacy_tiled_sun)
            && !(fog && self.legacy_scatter)
            && !(dust && self.legacy_dust)
            && materials.all(|m| {
                let Some(s) = m.shader_idx else { return false };
                let rec = &self.shaders[s as usize];
                !rec.legacy_sun
                    && (rec.default_by_pass.contains_key("forward")
                        || self.builtin_lit.is_none_or(|i| !self.shaders[i as usize].legacy_sun))
            })
    }

    pub(crate) fn has_builtin(&self, role: &str) -> bool {
        self.builtin_role_variants.contains_key(role)
    }

    pub fn has_role(&self, role: &str) -> bool {
        self.role_variants.contains_key(role)
    }

    pub fn has_role_keyword(&self, role: &str, kw: &str) -> bool {
        self.role_variants
            .get(role)
            .is_some_and(|e| e.declared_keywords.contains(kw))
    }

    /// Strict O(1) lookup for System / Compute / PostProcess / Skybox / Ui roles.
    /// Rejects unknown roles, undeclared keywords, value type mismatches, and missing variants
    /// without silently falling back to a default variant.
    pub fn resolve_role_strict(
        &self,
        role: &str,
        variants: &[(&str, VariantValue)],
    ) -> Result<(u16, u16)> {
        let entry = self
            .role_variants
            .get(role)
            .ok_or_else(|| Error(format!("missing system shader role '{role}'")))?;
        for &(kw, ref val) in variants {
            if !entry.declared_keywords.contains(kw) {
                return Err(Error(format!(
                    "unknown keyword '{kw}' for system shader role '{role}'"
                )));
            }
            if let Some(def) = entry.default_keywords.get(kw)
                && std::mem::discriminant(def) != std::mem::discriminant(val)
            {
                return Err(Error(format!(
                    "keyword '{kw}' value type mismatch for system shader role '{role}': expected {:?}, got {:?}",
                    def, val
                )));
            }
        }
        let mut scoped = BTreeMap::new();
        for kw in &entry.scope_keywords {
            let val = variants
                .iter()
                .find(|(k, _)| *k == kw.as_str())
                .map(|(_, v)| v.clone())
                .or_else(|| entry.default_keywords.get(kw).cloned());
            if let Some(v) = val {
                scoped.insert(kw.clone(), v);
            }
        }
        let variant_idx = entry.by_values.get(&scoped).copied().ok_or_else(|| {
            Error(format!(
                "missing compiled variant for system shader role '{role}' with values {scoped:?}"
            ))
        })?;
        Ok((entry.shader_idx, variant_idx))
    }

    /// Resolves a compute pipeline key strictly by `role` and specialization keyword overrides.
    pub fn compute_key(
        &self,
        role: &str,
        variants: &[(&str, VariantValue)],
    ) -> Result<ComputePipelineKey> {
        let (shader_idx, variant_idx) = self.resolve_role_strict(role, variants)?;
        Ok(ComputePipelineKey {
            shader_idx,
            variant_idx,
        })
    }

    /// Resolves a standard fullscreen graphics pipeline key strictly by `role` and keyword overrides.
    pub fn fullscreen_key(
        &self,
        role: &str,
        color: gfx::Format,
        variants: &[(&str, VariantValue)],
    ) -> Result<PipelineKey> {
        self.system_key(role, SystemPipelineState::fullscreen(color), variants)
    }

    /// Resolves a system graphics pipeline key with explicit raster state strictly by `role` and keyword overrides.
    pub fn system_key(
        &self,
        role: &str,
        state: SystemPipelineState,
        variants: &[(&str, VariantValue)],
    ) -> Result<PipelineKey> {
        let (shader_idx, variant_idx) = self.resolve_role_strict(role, variants)?;
        Ok(PipelineKey {
            shader_idx,
            variant_idx,
            color: state.color,
            depth: state.depth,
            samples: 1,
            cull: state.cull,
            blend: state.blend,
            depth_write: state.depth_write,
            depth_compare: state.depth_compare,
            reuse_depth: false,
            stencil: state.stencil,
        })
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

    /// Resolves a programmable `domain(post_process)` (`eval_post`) material into its
    /// fullscreen `PipelineKey`, injection `PostStage`, and sort `post_order`.
    pub fn custom_post_entry(
        &self,
        mat: &ResolvedMaterialV2,
        color_format: gfx::Format,
    ) -> Option<(PipelineKey, PostStage, i32)> {
        let shader_idx = self.shader_idx(mat.shader_uid)?;
        let rec = self.shaders.get(shader_idx as usize)?;
        if rec.domain != ShaderDomain::PostProcess {
            return None;
        }
        let variant_idx = self.resolve_variant_in(shader_idx, "custom_post", &mat.keywords, &[])?;
        let key = PipelineKey {
            shader_idx,
            variant_idx,
            color: Some(color_format),
            depth: None,
            samples: 1,
            cull: gfx::CullMode::None,
            blend: gfx::Blend::Replace,
            depth_write: false,
            depth_compare: gfx::DepthCompare::Always,
            reuse_depth: false,
            stencil: StencilMode::None,
        };
        Some((key, rec.post_stage.unwrap_or_default(), rec.post_order))
    }

    /// Inspects reflected bindings of a compiled `custom_post` variant so the pipeline only
    /// enables optional depth/velocity/gbuffer inputs and `@group(1)` material binding when used.
    pub fn custom_post_requirements(
        &self,
        library: &ShaderLibraryV2,
        key: PipelineKey,
    ) -> CustomPostRequirements {
        let Some(shader) = library.shaders.get(key.shader_idx as usize) else {
            return CustomPostRequirements::default();
        };
        let Some(variant) = shader.variants.get(key.variant_idx as usize) else {
            return CustomPostRequirements::default();
        };
        let mut req = CustomPostRequirements::default();
        for b in &variant.bindings {
            if b.group == 0 {
                match b.name.as_str() {
                    "depth_tex" => req.needs_depth = true,
                    "velocity_tex" => req.needs_velocity = true,
                    "gb_a" => req.needs_gbuffer = true,
                    _ => {}
                }
            } else if b.group == 1 {
                req.has_group1 = true;
            }
        }
        req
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
        let lookup = |values: &BTreeMap<String, VariantValue>| {
            let hash = compute_variant_key_hash(pass_name, values, scope.map(Vec::as_slice));
            rec.by_pass_hash.get(&(pass_name.to_owned(), hash)).copied()
        };
        if let Some(exact) = lookup(&scoped_vals) {
            return Some(exact);
        }
        // The compact startup library lacks many combinations of maps and sidedness.
        // Prefer its glass variant with the same mask and clip over solid StandardLit.
        if self.builtin_lit == Some(shader_idx)
            && pass_name == "forward"
            && scoped_vals.get("USE_TRANSMISSION") == Some(&VariantValue::Bool(true))
        {
            let mut glass = rec.default_keywords.clone();
            for kw in ["USE_TRANSMISSION", "USE_ALPHA_MASK", "USE_PLANAR_CLIP"] {
                if let Some(value) = scoped_vals.get(kw) {
                    glass.insert(kw.into(), value.clone());
                }
            }
            if let Some(fallback) = lookup(&glass) {
                return Some(fallback);
            }
        }
        rec.default_by_pass.get(pass_name).copied()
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
        let lookup_surface = |override_kws: &BTreeMap<String, VariantValue>| {
            rec.surfaces.iter().find_map(|surface| {
                let values: Option<Vec<_>> = surface
                    .scope
                    .iter()
                    .map(|k| match k.as_str() {
                        "USE_ALPHA_MASK" => Some(VariantValue::Bool(use_mask)),
                        "USE_PLANAR_CLIP" => Some(VariantValue::Bool(false)),
                        _ => override_kws
                            .get(k)
                            .or_else(|| rec.default_keywords.get(k))
                            .cloned(),
                    })
                    .collect();
                surface.entries.get(&values?)
            })
        };
        let mut caps = lookup_surface(keywords)
            .or_else(|| {
                if self.builtin_lit == Some(sid)
                    && keywords.get("USE_TRANSMISSION") == Some(&VariantValue::Bool(true))
                {
                    let mut glass = rec.default_keywords.clone();
                    glass.insert("USE_TRANSMISSION".into(), VariantValue::Bool(true));
                    lookup_surface(&glass)
                } else {
                    None
                }
            })
            .cloned()
            .unwrap_or_else(|| ShaderCapabilities {
                shading_model: rec.shading_model,
                ..Default::default()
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

    /// Resolved once per static material, including after a shader library swap.
    pub(crate) fn material_variants(&mut self, mat: &ResolvedMaterialV2) -> Arc<MaterialVariants> {
        let mask = mat.render_state.blend.is_alpha_mask();
        let transparent = mat.render_state.blend.is_transparent();
        if let Some(cached) = self.materials.get(&mat.effective_compile_key)
            && cached.shader_uid == mat.shader_uid
            && cached.mask == mask
            && cached.transparent == transparent
            && cached.keywords == mat.keywords
        {
            return Arc::clone(cached);
        }
        let shader_idx = self.shader_idx(mat.shader_uid).or(self.builtin_lit);
        let passes = shader_idx
            .into_iter()
            .flat_map(|s| self.shaders[s as usize].default_by_pass.keys())
            .map(|name| (name.clone(), OnceLock::new()))
            .collect();
        let resolved = Arc::new(MaterialVariants {
            shader_uid: mat.shader_uid,
            shader_idx,
            keywords: mat.keywords.clone(),
            mask,
            transparent,
            capabilities: self.capabilities_for(mat.shader_uid, &mat.keywords, mat.render_state),
            passes,
            clipped_forward: OnceLock::new(),
        });
        self.materials
            .insert(mat.effective_compile_key, Arc::clone(&resolved));
        resolved
    }

    /// Explicit request for the default forward PSO.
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
            stencil: StencilMode::None,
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
            stencil: StencilMode::None,
        })
    }

    pub fn skybox(&self, color: gfx::Format) -> Option<PipelineKey> {
        self.system_key(
            "skybox",
            SystemPipelineState {
                color: Some(color),
                depth: Some(DEPTH),
                cull: gfx::CullMode::None,
                blend: gfx::Blend::Replace,
                depth_write: false,
                depth_compare: gfx::DepthCompare::LessEqual,
                stencil: StencilMode::None,
            },
            &[],
        )
        .ok()
    }

    pub fn opaque_snapshot(&self) -> Result<PipelineKey> {
        self.fullscreen_key("opaque_snapshot", SCENE_COLOR, &[])
    }

    pub fn tone_map(&self, color: gfx::Format) -> Result<PipelineKey> {
        let is_srgb = matches!(color, gfx::Format::Rgba8 | gfx::Format::Bgra8);
        if self.has_role_keyword("tone_map", "OUTPUT_SRGB") {
            self.fullscreen_key("tone_map", color, &[("OUTPUT_SRGB", VariantValue::Bool(is_srgb))])
        } else {
            self.fullscreen_key("tone_map", color, &[])
        }
    }

    pub fn ui_2d(&self, color: gfx::Format) -> Option<PipelineKey> {
        let is_srgb = matches!(color, gfx::Format::Rgba8 | gfx::Format::Bgra8);
        let state = SystemPipelineState {
            color: Some(color),
            depth: None,
            cull: gfx::CullMode::None,
            blend: gfx::Blend::Alpha,
            depth_write: false,
            depth_compare: gfx::DepthCompare::Always,
            stencil: StencilMode::None,
        };
        if self.has_role_keyword("ui_2d", "OUTPUT_SRGB") {
            self.system_key("ui_2d", state, &[("OUTPUT_SRGB", VariantValue::Bool(is_srgb))])
                .ok()
        } else {
            self.system_key("ui_2d", state, &[]).ok()
        }
    }

    /// Resolves fullscreen Deferred Lighting PSO:
    /// - `DebugViewMode::Lit`: specialized variant `shading_model` (`1..=7`) with `Blend::AdditiveRgb`,
    ///   read-only `DEPTH`, and 3-bit hardware Stencil `Equal` test (`mask = 0x07`).
    /// - `DebugViewMode != Lit`: generic variant `0` with `Blend::Replace` and no Stencil test.
    pub fn tiled_lighting_key(
        &self,
        format: gfx::Format,
        shading_model: u8,
        debug_view_mode: DebugViewMode,
    ) -> Result<PipelineKey> {
        let is_debug = debug_view_mode != DebugViewMode::Lit;
        let slot = if is_debug {
            0i32
        } else {
            i32::from(shading_model.min(7))
        };
        let state = SystemPipelineState {
            color: Some(format),
            depth: (!is_debug).then_some(DEPTH),
            cull: gfx::CullMode::None,
            blend: if is_debug {
                gfx::Blend::Replace
            } else {
                gfx::Blend::AdditiveRgb
            },
            depth_write: false,
            depth_compare: gfx::DepthCompare::Always,
            stencil: if is_debug {
                StencilMode::None
            } else {
                StencilMode::LightingTest3Bit
            },
        };
        if self.has_role_keyword("tiled_lighting", "DEFERRED_SHADING_MODEL") {
            self.system_key(
                "tiled_lighting",
                state,
                &[("DEFERRED_SHADING_MODEL", VariantValue::Int(slot))],
            )
        } else {
            self.system_key("tiled_lighting", state, &[])
        }
    }

    /// Validates all built-in system shader contracts whose `role` is present in `library`
    /// with real compiled stage bytecode (skipping synthetic unit-test libraries whose stage
    /// blobs are empty stubs).
    pub fn validate_present_contracts(
        &self,
        library: &ShaderLibraryV2,
        contracts: &[SystemShaderContract],
    ) -> Result<()> {
        for contract in contracts {
            if !self.has_role(contract.role) {
                continue;
            }
            let has_compiled_blob = library.shaders.iter().any(|shader| {
                if shader.domain == ShaderDomain::Surface {
                    return false;
                }
                shader.variants.iter().any(|v| {
                    v.role == contract.role
                        && v.stages.iter().any(|st| {
                            library.blobs.get(st.blob_index as usize).is_some_and(|blob| {
                                match &blob.payload {
                                    StageBlobPayload::Wgsl(s) => !s.is_empty(),
                                    StageBlobPayload::Dxil(b) => !b.is_empty(),
                                    StageBlobPayload::Spirv(w) => !w.is_empty(),
                                }
                            })
                        })
                })
            });
            if has_compiled_blob {
                validate_pass_contract(contract, library)?;
            }
        }
        Ok(())
    }

    pub fn prepass_group0_key(&self, is_velocity: bool) -> Result<PipelineKey> {
        let role = if is_velocity {
            if self.has_role(DepthRoles::VELOCITY.opaque) {
                DepthRoles::VELOCITY.opaque
            } else {
                "velocity"
            }
        } else if self.has_role(DepthRoles::PRE_DEPTH.opaque) {
            DepthRoles::PRE_DEPTH.opaque
        } else {
            "pre_depth"
        };
        self.system_key(
            role,
            SystemPipelineState {
                color: is_velocity.then_some(SCENE_COLOR),
                depth: Some(DEPTH),
                cull: gfx::CullMode::Back,
                blend: gfx::Blend::Replace,
                depth_write: true,
                depth_compare: gfx::DepthCompare::LessEqual,
                stencil: StencilMode::None,
            },
            &[],
        )
    }

    pub fn planar_depth_key(&self) -> Option<PipelineKey> {
        self.system_key(
            DepthRoles::PLANAR.opaque,
            SystemPipelineState {
                color: None,
                depth: Some(DEPTH),
                cull: gfx::CullMode::Back,
                blend: gfx::Blend::Replace,
                depth_write: true,
                depth_compare: gfx::DepthCompare::LessEqual,
                stencil: StencilMode::None,
            },
            &[],
        )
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
        let caps = self.capabilities_for(shader_uid, keywords, render_state);
        self.resolve_program(
            self.shader_idx(shader_uid).or(self.builtin_lit),
            pass_tag,
            keywords,
            &caps,
            None,
            render_state,
            is_skinned,
            reuse_depth,
            color_format,
            depth_format,
            planar_clip,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resolve_material_pass(
        &self,
        mat: &MaterialVariants,
        pass_tag: PassTag,
        render_state: MaterialRenderState,
        is_skinned: bool,
        reuse_depth: bool,
        color_format: Option<gfx::Format>,
        depth_format: Option<gfx::Format>,
        planar_clip: bool,
    ) -> Result<Option<PipelineKey>> {
        self.resolve_program(
            mat.shader_idx,
            pass_tag,
            &mat.keywords,
            &mat.capabilities,
            Some(mat),
            render_state,
            is_skinned,
            reuse_depth,
            color_format,
            depth_format,
            planar_clip,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_program(
        &self,
        sid: Option<u16>,
        pass_tag: PassTag,
        keywords: &BTreeMap<String, VariantValue>,
        caps: &ShaderCapabilities,
        cache: Option<&MaterialVariants>,
        render_state: MaterialRenderState,
        is_skinned: bool,
        reuse_depth: bool,
        color_format: Option<gfx::Format>,
        depth_format: Option<gfx::Format>,
        planar_clip: bool,
    ) -> Result<Option<PipelineKey>> {
        let lookup = |s, pass: &str, overrides: &[(&str, VariantValue)]| {
            let cell = cache.and_then(|m| {
                if pass == "forward" && planar_clip {
                    Some(&m.clipped_forward)
                } else {
                    m.passes.get(pass)
                }
            });
            let resolve = || self.resolve_variant_in(s, pass, keywords, overrides);
            match cell {
                Some(slot) => *slot.get_or_init(resolve),
                None => resolve(),
            }
        };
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
                let Some(variant_idx) = lookup(
                    shader_idx,
                    "gbuffer",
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
                    stencil: StencilMode::BasePassWrite3Bit,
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
                let overrides = [
                    ("USE_ALPHA_MASK", VariantValue::Bool(use_alpha_mask)),
                    ("USE_PLANAR_CLIP", VariantValue::Bool(planar_clip)),
                ];
                let (shader_idx, variant_idx) = lookup(shader_idx, "forward", &overrides)
                    .map(|v| (shader_idx, v))
                    .or_else(|| {
                        let lit = self.builtin_lit?;
                        self.resolve_variant_in(lit, "forward", &BTreeMap::new(), &overrides)
                            .map(|v| (lit, v))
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
                    stencil: StencilMode::None,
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
                        lookup(
                            s,
                            "shadow",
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
                    stencil: StencilMode::None,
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
                    let overrides = [("USE_ALPHA_MASK", VariantValue::Bool(use_alpha_mask))];
                    match pass_tag {
                        PassTag::PreDepth => {
                            sid.and_then(|s| lookup(s, "pre_depth", &overrides).map(|v| (s, v)))
                        }
                        PassTag::PlanarDepth => {
                            sid.and_then(|s| lookup(s, "planar", &overrides).map(|v| (s, v)))
                        }
                        PassTag::Velocity if is_skinned => sid.and_then(|s| {
                            lookup(s, "velocity_skinned", &overrides)
                                .or_else(|| lookup(s, "velocity", &overrides))
                                .map(|v| (s, v))
                        }),
                        PassTag::Velocity => {
                            sid.and_then(|s| lookup(s, "velocity", &overrides).map(|v| (s, v)))
                        }
                        _ => unreachable!(),
                    }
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
                    stencil: StencilMode::None,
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
                let Some(variant_idx) = lookup(shader_idx, &desc.name, &[]) else {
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
                    stencil: StencilMode::None,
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
                    stencil: StencilMode::None,
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::material_v2::{MaterialBlendMode, MaterialCullMode};
    use crate::fileloader::shader::Stage;
    use crate::fileloader::shader_v2::{
        CompiledStageRef, CompiledVariant, MaterialLayout, ShaderEntry, StageBlob,
    };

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
    fn material_variant_slots_are_lazy_and_scoped_to_the_library() {
        let mut lib = crate::fileloader::shader_v2::ShaderLibraryV2::default();
        let mut mat = ResolvedMaterialV2::default_standard_lit();
        let values = BTreeMap::from([("USE_PLANAR_CLIP".into(), VariantValue::Bool(false))]);
        let mut caps = ShaderCapabilities {
            has_wpo: true,
            ..Default::default()
        };
        caps.recompute_fallback_gates(false);
        let base = mk_variant(
            "forward",
            "forward_opaque",
            values.clone(),
            &["USE_PLANAR_CLIP"],
            caps.clone(),
        );
        let clip = mk_variant(
            "forward",
            "forward_opaque",
            BTreeMap::from([("USE_PLANAR_CLIP".into(), VariantValue::Bool(true))]),
            &["USE_PLANAR_CLIP"],
            caps,
        );
        lib.shaders.push(ShaderEntry {
            uid: mat.shader_uid,
            inferred_pass_keywords: BTreeMap::from([(
                "forward".into(),
                vec!["USE_PLANAR_CLIP".into()],
            )]),
            default_keywords: values,
            variants: vec![base, clip],
            ..Default::default()
        });
        let mut index = ShaderIndex::build(&lib);
        let first = index.material_variants(&mat);
        assert!(first.capabilities.has_wpo);
        assert!(first.passes["forward"].get().is_none());
        let resolve = |index: &ShaderIndex, variants: &MaterialVariants, state, clip| {
            index
                .resolve_material_pass(
                    variants,
                    PassTag::Forward,
                    state,
                    false,
                    false,
                    None,
                    None,
                    clip,
                )
                .unwrap()
                .unwrap()
        };
        let a = resolve(&index, &first, mat.render_state, false);
        assert_eq!(first.passes["forward"].get(), Some(&Some(0)));
        assert!(first.clipped_forward.get().is_none());
        mat.render_state.cull = MaterialCullMode::None;
        let next = index.material_variants(&mat);
        assert!(Arc::ptr_eq(&first, &next));
        let b = resolve(&index, &next, mat.render_state, false);
        assert_eq!(a.variant_idx, b.variant_idx);
        assert_ne!(a.cull, b.cull);
        assert_eq!(
            resolve(&index, &next, mat.render_state, true).variant_idx,
            1
        );

        let mut replacement = lib.clone();
        replacement.shaders[0].variants.reverse();
        assert!(index.ensure_library(&replacement));
        let fresh = index.material_variants(&mat);
        assert!(!Arc::ptr_eq(&first, &fresh));
        assert_eq!(
            resolve(&index, &fresh, mat.render_state, false).variant_idx,
            1
        );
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
            path: "engine/system/shadow.shader.toml".into(),
            name: "Shadow".into(),
            variants: vec![mk_variant(
                "shadow",
                "shadow_depth",
                BTreeMap::new(),
                &[],
                Default::default(),
            )],
            ..Default::default()
        });
        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.engine", "/shaders/velocity"),
            path: "engine/system/velocity.shader.toml".into(),
            name: "GeometryPrepass".into(),
            variants: vec![
                mk_variant(
                    "pre-depth-opaque",
                    "pre_depth_opaque",
                    BTreeMap::new(),
                    &[],
                    Default::default(),
                ),
                mk_variant(
                    "velocity-opaque",
                    "velocity_opaque",
                    BTreeMap::new(),
                    &[],
                    Default::default(),
                ),
                mk_variant(
                    "velocity-skinned-opaque",
                    "velocity_skinned_opaque",
                    BTreeMap::new(),
                    &[],
                    Default::default(),
                ),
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
                (
                    "forward".into(),
                    vec!["USE_ALPHA_MASK".into(), "USE_WIND".into()],
                ),
                (
                    "gbuffer".into(),
                    vec!["USE_ALPHA_MASK".into(), "USE_WIND".into()],
                ),
                (
                    "shadow".into(),
                    vec!["USE_ALPHA_MASK".into(), "USE_WIND".into()],
                ),
                (
                    "pre_depth".into(),
                    vec!["USE_ALPHA_MASK".into(), "USE_WIND".into()],
                ),
                (
                    "velocity".into(),
                    vec!["USE_ALPHA_MASK".into(), "USE_WIND".into()],
                ),
                (
                    "velocity_skinned".into(),
                    vec!["USE_ALPHA_MASK".into(), "USE_WIND".into()],
                ),
            ]),
            default_keywords: k_off.clone(),
            variants: vec![
                mk_variant(
                    "forward",
                    "forward_opaque",
                    k_off.clone(),
                    &wind_scope,
                    rigid_caps.clone(),
                ),
                mk_variant(
                    "forward",
                    "forward_opaque",
                    k_on.clone(),
                    &wind_scope,
                    wpo_caps.clone(),
                ),
                mk_variant(
                    "forward",
                    "forward_opaque",
                    k_mask.clone(),
                    &wind_scope,
                    mask_caps.clone(),
                ),
                mk_variant(
                    "gbuffer",
                    "deferred",
                    k_off.clone(),
                    &wind_scope,
                    rigid_caps.clone(),
                ),
                mk_variant(
                    "shadow",
                    "shadow_depth",
                    k_on.clone(),
                    &wind_scope,
                    wpo_caps.clone(),
                ),
                mk_variant(
                    "shadow",
                    "shadow_mask",
                    k_mask.clone(),
                    &wind_scope,
                    mask_caps.clone(),
                ),
                mk_variant(
                    "pre_depth",
                    "pre_depth_opaque",
                    k_on.clone(),
                    &wind_scope,
                    wpo_caps.clone(),
                ),
                mk_variant(
                    "velocity",
                    "velocity_opaque",
                    k_on.clone(),
                    &wind_scope,
                    wpo_caps.clone(),
                ),
                mk_variant(
                    "velocity",
                    "velocity_mask",
                    k_mask.clone(),
                    &wind_scope,
                    mask_caps.clone(),
                ),
                mk_variant(
                    "velocity_skinned",
                    "velocity_skinned_opaque",
                    k_on,
                    &wind_scope,
                    wpo_caps,
                ),
                mk_variant(
                    "velocity_skinned",
                    "velocity_skinned_opaque",
                    k_mask,
                    &wind_scope,
                    mask_caps,
                ),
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

        // 1. USE_WIND = false (opaque) -> safely falls back to engine/system/shadow & velocity!
        let kw_off = BTreeMap::from([("USE_WIND".into(), VariantValue::Bool(false))]);
        let s_off = index
            .resolve_pass_v2(
                wind_uid,
                PassTag::ShadowDepth,
                &kw_off,
                rs_opaque,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            lib.shaders[s_off.shader_idx as usize].path,
            "engine/system/shadow.shader.toml"
        );

        let v_rigid = index
            .resolve_pass_v2(
                wind_uid,
                PassTag::Velocity,
                &kw_off,
                rs_opaque,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            lib.shaders[v_rigid.shader_idx as usize].path,
            "engine/system/velocity.shader.toml"
        );
        assert_eq!(
            lib.shaders[v_rigid.shader_idx as usize].variants[v_rigid.variant_idx as usize].role,
            "velocity_opaque"
        );

        // Skinned rigid opaque -> routes to velocity_skinned_opaque (Slot 2)!
        let v_skinned = index
            .resolve_pass_v2(
                wind_uid,
                PassTag::Velocity,
                &kw_off,
                rs_opaque,
                true,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            lib.shaders[v_skinned.shader_idx as usize].variants[v_skinned.variant_idx as usize]
                .role,
            "velocity_skinned_opaque"
        );

        // 2. USE_WIND = true (active WPO) -> NEVER falls back to Default; runs WindFoliage's own passes!
        let kw_on = BTreeMap::from([("USE_WIND".into(), VariantValue::Bool(true))]);
        for tag in [PassTag::ShadowDepth, PassTag::PreDepth, PassTag::Velocity] {
            let key = index
                .resolve_pass_v2(
                    wind_uid, tag, &kw_on, rs_opaque, false, false, None, None, false,
                )
                .unwrap()
                .unwrap();
            assert_eq!(
                lib.shaders[key.shader_idx as usize].uid, wind_uid,
                "active WPO must run its own synthesized {tag:?} pass"
            );
        }
        // Active WPO + skinned -> routes to WindFoliage's own synthesized `velocity_skinned` pass!
        let v_wpo_skinned = index
            .resolve_pass_v2(
                wind_uid,
                PassTag::Velocity,
                &kw_on,
                rs_opaque,
                true,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(lib.shaders[v_wpo_skinned.shader_idx as usize].uid, wind_uid);
        let v_wpo_skinned_var = &lib.shaders[v_wpo_skinned.shader_idx as usize].variants
            [v_wpo_skinned.variant_idx as usize];
        assert_eq!(v_wpo_skinned_var.pass, "velocity_skinned");
        assert_eq!(v_wpo_skinned_var.role, "velocity_skinned_opaque");

        // 3. AlphaMask -> NEVER falls back to Default Shadow/Velocity; runs WindFoliage's own passes!
        let s_mask = index
            .resolve_pass_v2(
                wind_uid,
                PassTag::ShadowDepth,
                &kw_off,
                rs_mask,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(lib.shaders[s_mask.shader_idx as usize].uid, wind_uid);
        assert_eq!(s_mask.cull, gfx::CullMode::None);

        let v_mask_skinned = index
            .resolve_pass_v2(
                wind_uid,
                PassTag::Velocity,
                &kw_off,
                rs_mask,
                true,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            lib.shaders[v_mask_skinned.shader_idx as usize].uid,
            wind_uid
        );
        let v_mask_skinned_var = &lib.shaders[v_mask_skinned.shader_idx as usize].variants
            [v_mask_skinned.variant_idx as usize];
        assert_eq!(v_mask_skinned_var.pass, "velocity_skinned");
        assert_eq!(v_mask_skinned_var.role, "velocity_skinned_opaque");
        assert_eq!(
            v_mask_skinned_var.values.get("USE_ALPHA_MASK"),
            Some(&VariantValue::Bool(true))
        );

        // 4. CustomForward never supports Deferred
        assert!(
            !index
                .capabilities_for(toon_uid, &BTreeMap::new(), rs_opaque)
                .supports_deferred
        );
        assert!(
            index
                .resolve_pass_v2(
                    toon_uid,
                    PassTag::Deferred,
                    &BTreeMap::new(),
                    rs_opaque,
                    false,
                    true,
                    None,
                    None,
                    false
                )
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn strict_system_and_compute_lookup_rejects_unknown_role_keyword_and_type() {
        use crate::fileloader::shader_v2::ShaderDomain;

        let mut lib = ShaderLibraryV2::default();
        let make_variant = |pass: &str, role: &str, vals: BTreeMap<String, VariantValue>, scope: &[String]| CompiledVariant {
            pass: pass.into(),
            role: role.into(),
            variant_key_hash: compute_variant_key_hash(pass, &vals, Some(scope)),
            values: vals,
            bindings: Vec::new(),
            stages: Vec::new(),
            capabilities: ShaderCapabilities::default(),
            default_render_state: MaterialRenderState::default(),
        };
        let scope = vec!["OUTPUT_SRGB".to_owned()];
        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.test", "/tone_map"),
            path: "engine/system/tone-map.shader.toml".into(),
            name: "ToneMap".into(),
            domain: ShaderDomain::PostProcess,
            hidden: true,
            inferred_pass_keywords: BTreeMap::from([("tone_map".into(), scope.clone())]),
            default_keywords: BTreeMap::from([("OUTPUT_SRGB".into(), VariantValue::Bool(false))]),
            variants: vec![
                make_variant(
                    "tone_map",
                    "tone_map",
                    BTreeMap::from([("OUTPUT_SRGB".into(), VariantValue::Bool(false))]),
                    &scope,
                ),
                make_variant(
                    "tone_map",
                    "tone_map",
                    BTreeMap::from([("OUTPUT_SRGB".into(), VariantValue::Bool(true))]),
                    &scope,
                ),
            ],
            ..Default::default()
        });
        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.test", "/light_tiles"),
            path: "engine/system/light_tiles.shader.toml".into(),
            name: "LightTiles".into(),
            domain: ShaderDomain::Compute,
            hidden: true,
            inferred_pass_keywords: BTreeMap::from([("build_light_tiles".into(), Vec::new())]),
            variants: vec![make_variant(
                "build_light_tiles",
                "build_light_tiles",
                BTreeMap::new(),
                &[],
            )],
            ..Default::default()
        });

        let index = ShaderIndex::build(&lib);
        let k_lin = index
            .fullscreen_key("tone_map", gfx::Format::Rgba16Float, &[("OUTPUT_SRGB", VariantValue::Bool(false))])
            .unwrap();
        let k_srgb = index
            .fullscreen_key("tone_map", gfx::Format::Rgba8, &[("OUTPUT_SRGB", VariantValue::Bool(true))])
            .unwrap();
        assert_ne!(k_lin.variant_idx, k_srgb.variant_idx);

        let comp = index.compute_key("build_light_tiles", &[]).unwrap();
        assert_eq!(comp.shader_idx, 1);

        // Unknown role -> Err
        assert!(index.fullscreen_key("nonexistent_role", gfx::Format::Rgba8, &[]).is_err());
        assert!(index.compute_key("nonexistent_cs", &[]).is_err());

        // Unknown keyword -> Err (must NOT silently fall back)
        let err = index
            .fullscreen_key("tone_map", gfx::Format::Rgba8, &[("OUTPUT_SRGBS", VariantValue::Bool(true))])
            .unwrap_err();
        assert!(err.0.contains("OUTPUT_SRGBS"), "got: {}", err.0);

        // Wrong keyword value type -> Err
        let err = index
            .fullscreen_key("tone_map", gfx::Format::Rgba8, &[("OUTPUT_SRGB", VariantValue::Int(1))])
            .unwrap_err();
        assert!(err.0.contains("type mismatch") || err.0.contains("OUTPUT_SRGB"), "got: {}", err.0);
    }

    #[test]
    fn synthesized_velocity_skinned_material_cache_fallback_and_system_priority() {
        let mut lib = ShaderLibraryV2::default();
        lib.intern_blob(StageBlob::from_wgsl(String::new()));

        let mut mask_caps = ShaderCapabilities {
            shading_model: ShadingModelId::DefaultLit,
            has_alpha_clip: true,
            ..Default::default()
        };
        mask_caps.recompute_fallback_gates(false);

        let scope = ["USE_ALPHA_MASK"];
        let k_mask = BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(true))]);
        let k_off = BTreeMap::from([("USE_ALPHA_MASK".into(), VariantValue::Bool(false))]);

        // Place StandardLit BEFORE engine/system/velocity to verify built-in system role priority.
        lib.shaders.push(ShaderEntry {
            uid: builtin_uids::lit_shader(),
            path: "engine/surface/lit.shader.toml".into(),
            name: "StandardLit".into(),
            inferred_pass_keywords: BTreeMap::from([
                ("forward".into(), vec!["USE_ALPHA_MASK".into()]),
                ("velocity".into(), vec!["USE_ALPHA_MASK".into()]),
                ("velocity_skinned".into(), vec!["USE_ALPHA_MASK".into()]),
            ]),
            default_keywords: k_off,
            variants: vec![
                mk_variant(
                    "forward",
                    "forward_opaque",
                    k_mask.clone(),
                    &scope,
                    mask_caps.clone(),
                ),
                mk_variant(
                    "velocity",
                    "velocity_mask",
                    k_mask.clone(),
                    &scope,
                    mask_caps.clone(),
                ),
                mk_variant(
                    "velocity_skinned",
                    "velocity_skinned_opaque",
                    k_mask.clone(),
                    &scope,
                    mask_caps.clone(),
                ),
            ],
            ..Default::default()
        });

        // Legacy/stripped shader without synthesized `velocity_skinned`: must fall back to `velocity`.
        let legacy_uid = AssetUid::deterministic("falx.test", "/shaders/legacy_masked");
        lib.shaders.push(ShaderEntry {
            uid: legacy_uid,
            path: "assets/shaders/legacy_masked.shader.toml".into(),
            name: "LegacyMasked".into(),
            inferred_pass_keywords: BTreeMap::from([
                ("forward".into(), vec!["USE_ALPHA_MASK".into()]),
                ("velocity".into(), vec!["USE_ALPHA_MASK".into()]),
            ]),
            default_keywords: k_mask.clone(),
            variants: vec![
                mk_variant(
                    "forward",
                    "forward_opaque",
                    k_mask.clone(),
                    &scope,
                    mask_caps.clone(),
                ),
                mk_variant("velocity", "velocity_mask", k_mask, &scope, mask_caps),
            ],
            ..Default::default()
        });

        lib.shaders.push(ShaderEntry {
            uid: AssetUid::deterministic("falx.engine", "/shaders/velocity"),
            path: "engine/system/velocity.shader.toml".into(),
            name: "GeometryPrepass".into(),
            variants: vec![
                mk_variant(
                    "velocity-opaque",
                    "velocity_opaque",
                    BTreeMap::new(),
                    &[],
                    Default::default(),
                ),
                mk_variant(
                    "velocity-skinned-opaque",
                    "velocity_skinned_opaque",
                    BTreeMap::new(),
                    &[],
                    Default::default(),
                ),
            ],
            ..Default::default()
        });

        let mut index = ShaderIndex::build(&lib);

        // System role lookup resolves to `engine/system/velocity.shader.toml`, not StandardLit.
        let (sys_sid, _) = index
            .resolve_role_strict("velocity_skinned_opaque", &[])
            .unwrap();
        assert_eq!(
            lib.shaders[sys_sid as usize].path,
            "engine/system/velocity.shader.toml"
        );

        // One masked MaterialVariants caches `"velocity"` and `"velocity_skinned"` independently.
        let mut mat = ResolvedMaterialV2::default_standard_lit();
        mat.render_state.blend = MaterialBlendMode::Mask;
        let mv = index.material_variants(&mat);
        assert!(mv.passes.contains_key("velocity"));
        assert!(mv.passes.contains_key("velocity_skinned"));
        let rigid_key = index
            .resolve_material_pass(
                &mv,
                PassTag::Velocity,
                mat.render_state,
                false,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        let skinned_key = index
            .resolve_material_pass(
                &mv,
                PassTag::Velocity,
                mat.render_state,
                true,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            lib.shaders[rigid_key.shader_idx as usize].variants[rigid_key.variant_idx as usize]
                .pass,
            "velocity"
        );
        assert_eq!(
            lib.shaders[skinned_key.shader_idx as usize].variants[skinned_key.variant_idx as usize]
                .pass,
            "velocity_skinned"
        );
        assert_eq!(
            lib.shaders[skinned_key.shader_idx as usize].variants[skinned_key.variant_idx as usize]
                .role,
            "velocity_skinned_opaque"
        );
        assert_ne!(rigid_key.variant_idx, skinned_key.variant_idx);

        // When `"velocity_skinned"` is absent, skinned non-fallback materials fall back to `"velocity"`.
        let fallback_key = index
            .resolve_pass_v2(
                legacy_uid,
                PassTag::Velocity,
                &BTreeMap::new(),
                mat.render_state,
                true,
                false,
                None,
                None,
                false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            lib.shaders[fallback_key.shader_idx as usize].uid,
            legacy_uid
        );
        assert_eq!(
            lib.shaders[fallback_key.shader_idx as usize].variants
                [fallback_key.variant_idx as usize]
                .pass,
            "velocity"
        );
    }

    #[test]
    fn cached_draw_extra_pass_tracks_in_place_edits() {
        use crate::fileloader::material_v2::DepthCompareOp;

        let mat = ResolvedMaterialV2::default_standard_lit();
        let original = ExtraPassDesc {
            name: "outline".into(),
            role: "extra_outline".into(),
            ..Default::default()
        };
        let mut lib = ShaderLibraryV2::default();
        lib.shaders.push(ShaderEntry {
            uid: mat.shader_uid,
            extra_passes: vec![original.clone()],
            variants: ["outline", "overlay"]
                .map(|name| mk_variant(name, name, BTreeMap::new(), &[], Default::default()))
                .into(),
            ..Default::default()
        });
        let mut index = ShaderIndex::build(&lib);
        let signature = index.signature();
        let verify = |index: &mut ShaderIndex, pass: &ExtraPassDesc| {
            assert_eq!(&index.shaders[0].extra_passes[0], pass);
            let variants = index.material_variants(&mat);
            let key = index
                .resolve_material_pass(
                    &variants,
                    PassTag::ExtraPass(0),
                    mat.render_state,
                    false,
                    false,
                    None,
                    None,
                    false,
                )
                .unwrap()
                .unwrap();
            assert_eq!(key.variant_idx, u16::from(pass.name == "overlay"));
            assert_eq!(key.cull, pass.render_state.cull.to_gfx_cull());
            assert_eq!(key.blend, pass.render_state.blend.to_gfx_blend());
            assert_eq!(key.depth_write, pass.render_state.depth_write);
            assert_eq!(
                key.depth_compare,
                pass.render_state.depth_test.to_gfx_compare()
            );
        };
        verify(&mut index, &original);
        lib.shaders[0].category = Some("UI only".into());
        assert!(!index.ensure_library(&lib));
        let mut check = |edit: fn(&mut ExtraPassDesc)| {
            edit(&mut lib.shaders[0].extra_passes[0]);
            assert!(
                index.ensure_library(&lib),
                "{:?}",
                lib.shaders[0].extra_passes[0]
            );
            verify(&mut index, &lib.shaders[0].extra_passes[0]);
            assert!(!index.ensure_library(&lib));
            lib.shaders[0].extra_passes[0] = original.clone();
            assert!(index.ensure_library(&lib));
            assert_eq!(index.signature(), signature);
            verify(&mut index, &original);
            assert!(!index.ensure_library(&lib));
        };
        check(|p| p.name = "overlay".into());
        check(|p| p.role = "extra_overlay".into());
        check(|p| p.render_state.cull = MaterialCullMode::Front);
        check(|p| p.render_state.blend = MaterialBlendMode::Additive);
        check(|p| p.render_state.depth_write = false);
        check(|p| p.render_state.depth_test = DepthCompareOp::Equal);
        check(|p| p.render_state.queue_offset = -7);
    }

    #[track_caller]
    fn check_cached_capability_edit(
        edit: fn(&mut ShaderCapabilities),
    ) -> (ResolvedMaterialV2, Arc<MaterialVariants>) {
        use crate::fileloader::material_v2::ParamValue;
        use crate::fileloader::shader_v2::{OpticalFieldRef, TransmissionCaps};

        let mut mat = ResolvedMaterialV2::default_standard_lit();
        mat.params
            .insert("lens".into(), ParamValue::Vec2([0.25, 0.75]));
        let original = ShaderCapabilities {
            active_params: vec![0, 1],
            active_textures: vec![0],
            transmission: TransmissionCaps {
                enabled: true,
                amount_param: Some("roughness".into()),
                thickness_param: Some(OpticalFieldRef {
                    param: "lens".into(),
                    component: Some(0),
                }),
                lens_radius_param: Some(OpticalFieldRef {
                    param: "roughness".into(),
                    component: None,
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut lib = ShaderLibraryV2::default();
        lib.shaders.push(ShaderEntry {
            uid: mat.shader_uid,
            variants: vec![mk_variant(
                "forward",
                "forward_opaque",
                BTreeMap::new(),
                &[],
                original.clone(),
            )],
            ..Default::default()
        });
        let mut index = ShaderIndex::build(&lib);
        let signature = index.signature();
        let first = index.material_variants(&mat);
        assert!(mat.has_active_transmission(&first.capabilities));
        assert_eq!(
            mat.optical_lens(&first.capabilities).unwrap().thickness,
            0.25
        );
        assert!(!index.ensure_library(&lib));

        edit(&mut lib.shaders[0].variants[0].capabilities);
        assert!(
            index.ensure_library(&lib),
            "cached stale shader capabilities"
        );
        let next = index.material_variants(&mat);
        assert!(!Arc::ptr_eq(&first, &next));
        let expected = &lib.shaders[0].variants[0].capabilities;
        assert_eq!(&next.capabilities.transmission, &expected.transmission);
        assert_eq!(next.capabilities.active_params, expected.active_params);
        assert_eq!(next.capabilities.active_textures, expected.active_textures);
        assert_eq!(next.capabilities.vertex_streams, expected.vertex_streams);
        assert_eq!(
            next.capabilities.needs_prev_frame,
            expected.needs_prev_frame
        );
        assert_eq!(next.capabilities.is_transparent, expected.is_transparent);
        assert!(!index.ensure_library(&lib));
        assert!(Arc::ptr_eq(&next, &index.material_variants(&mat)));

        lib.shaders[0].variants[0].capabilities = original;
        assert!(index.ensure_library(&lib));
        assert_eq!(index.signature(), signature);
        assert_eq!(
            index.material_variants(&mat).capabilities,
            first.capabilities
        );
        assert!(!index.ensure_library(&lib));
        (mat, next)
    }

    #[test]
    fn cached_draw_transmission_tracks_in_place_edits() {
        let (mat, edited) =
            check_cached_capability_edit(|c| c.transmission.amount_param = Some("metallic".into()));
        assert!(!mat.has_active_transmission(&edited.capabilities));
        check_cached_capability_edit(|c| c.transmission.metallic_param = Some("metallic".into()));
        check_cached_capability_edit(|c| {
            c.transmission.metallic_texture = Some("metal_map".into())
        });
        check_cached_capability_edit(|c| c.transmission.ior_param = Some(String::new()));
    }

    #[test]
    fn cached_draw_optical_fields_track_in_place_edits() {
        let (mat, edited) = check_cached_capability_edit(|c| {
            c.transmission.thickness_param.as_mut().unwrap().component = Some(1);
        });
        assert_eq!(
            mat.optical_lens(&edited.capabilities).unwrap().thickness,
            0.75
        );
        check_cached_capability_edit(|c| {
            c.transmission.thickness_param.as_mut().unwrap().component = None;
        });
        check_cached_capability_edit(|c| {
            c.transmission.lens_radius_param.as_mut().unwrap().param = "metallic".into();
        });
        check_cached_capability_edit(|c| {
            c.transmission.attenuation_distance_param = c.transmission.thickness_param.clone();
        });
        check_cached_capability_edit(|c| {
            c.transmission.dispersion_param = c.transmission.thickness_param.clone();
        });
    }

    #[test]
    fn cached_draw_streams_and_flags_track_in_place_edits() {
        check_cached_capability_edit(|c| c.is_transparent = true);
        check_cached_capability_edit(|c| c.needs_prev_frame = true);
        check_cached_capability_edit(|c| {
            c.vertex_streams.0 = crate::fileloader::shader_v2::VertexStreamMask::PREV_POSITION;
        });
        check_cached_capability_edit(|c| c.active_params[1] = 3);
        check_cached_capability_edit(|c| c.active_textures[0] = 1);
    }

    #[test]
    fn reflection_signature_tracks_in_place_edits_and_stays_stable_on_hits() {
        use crate::fileloader::shader::{Binding, BindingKind, BufferField, EntryInput};

        let mut lib = ShaderLibraryV2::default();
        let mut index = ShaderIndex::default();
        assert!(index.ensure_library(&lib));
        assert!(!index.ensure_library(&lib));

        let mut variant = mk_variant(
            "forward",
            "forward_opaque",
            BTreeMap::new(),
            &[],
            Default::default(),
        );
        variant.bindings.push(Binding {
            group: 0,
            binding: 1,
            name: "buffer".into(),
            kind: BindingKind::Storage { read_only: true },
            stages: vec![Stage::Vertex],
            minimum_size: None,
            fields: vec![BufferField {
                name: "time".into(),
                offset: 0,
                ty: "f32".into(),
            }],
        });
        variant.stages[0].inputs.push(EntryInput {
            location: 0,
            ty: "f32".into(),
        });
        lib.intern_blob(StageBlob::from_wgsl("fn vs() {}".into()));
        lib.shaders.push(ShaderEntry {
            variants: vec![variant.clone()],
            ..Default::default()
        });
        assert!(index.ensure_library(&lib));
        let original = index.signature();
        assert!(!index.ensure_library(&lib.clone()));

        // Keep the same library, blob, variant key and binding count throughout.
        let mut check = |edit: fn(&mut CompiledVariant)| {
            edit(&mut lib.shaders[0].variants[0]);
            assert!(index.ensure_library(&lib));
            assert_ne!(index.signature(), original);
            assert!(!index.ensure_library(&lib));
            lib.shaders[0].variants[0] = variant.clone();
            assert!(index.ensure_library(&lib));
            assert_eq!(index.signature(), original);
            assert!(!index.ensure_library(&lib));
        };
        check(|v| v.bindings[0].kind = BindingKind::Storage { read_only: false });
        check(|v| v.bindings[0].kind = BindingKind::Uniform);
        check(|v| v.bindings[0].minimum_size = Some(0));
        check(|v| v.bindings[0].stages[0] = Stage::Fragment);
        check(|v| v.bindings[0].fields[0].name = "wind".into());
        check(|v| v.bindings[0].fields[0].offset = 16);
        check(|v| v.bindings[0].fields[0].ty = "u32".into());
        check(|v| v.stages[0].kind = Stage::Compute);
        check(|v| v.stages[0].inputs[0].location = 1);
        check(|v| v.stages[0].inputs[0].ty = "u32".into());
        check(|v| v.stages[0].entry = "fs".into());
        check(|v| v.stages[0].constants.push(("scale".into(), 0.5)));
        check(|v| v.stages[0].workgroup_size[0] = 2);
        check(|v| {
            v.values.insert("USE_FOG".into(), VariantValue::Bool(true));
        });

        // An identical next binding may reuse the preceding variant's record.
        // A change to either copy must still be visible, including which copy.
        lib.shaders[0].variants.push(variant);
        assert!(index.ensure_library(&lib));
        let pair = index.signature();
        lib.shaders[0].variants[1].bindings[0].fields[0].offset = 16;
        assert!(index.ensure_library(&lib));
        lib.shaders[0].variants.swap(0, 1);
        assert!(index.ensure_library(&lib));
        lib.shaders[0].variants[0].bindings[0].fields[0].offset = 0;
        assert!(index.ensure_library(&lib));
        assert_eq!(index.signature(), pair);
        assert!(!index.ensure_library(&lib));
        lib.shaders[0].variants[1].stages[0].inputs[0].ty = "i32".into();
        assert!(index.ensure_library(&lib));
        assert!(!index.ensure_library(&lib));

        // More distinct reflected types than the stack table can hold.
        let inputs = &mut lib.shaders[0].variants[1].stages[0].inputs;
        inputs.extend((1..=32).map(|location| EntryInput {
            location,
            ty: format!("type_{location}"),
        }));
        assert!(index.ensure_library(&lib));
        lib.shaders[0].variants[1].stages[0].inputs[32].ty = "type_31".into();
        assert!(index.ensure_library(&lib));
        assert!(!index.ensure_library(&lib));
    }

    #[test]
    fn content_signature_detects_in_place_library_mutation_at_same_address() {
        let mut lib = ShaderLibraryV2::default();
        let b0 = lib.intern_blob(StageBlob::from_wgsl("fn vs() {}".into()));
        let uid = AssetUid::deterministic("falx.test", "/hot_reload_same_addr");
        lib.shaders.push(ShaderEntry {
            uid,
            path: "assets/shaders/hot.shader.toml".into(),
            name: "Hot".into(),
            variants: vec![CompiledVariant {
                pass: "forward".into(),
                role: "forward_opaque".into(),
                variant_key_hash: compute_variant_key_hash("forward", &BTreeMap::new(), None),
                values: BTreeMap::new(),
                bindings: Vec::new(),
                stages: vec![CompiledStageRef {
                    kind: Stage::Vertex,
                    entry: "vs".into(),
                    blob_index: b0,
                    constants: Vec::new(),
                    inputs: Vec::new(),
                    workgroup_size: [0; 3],
                }],
                capabilities: ShaderCapabilities::default(),
                default_render_state: MaterialRenderState::default(),
            }],
            ..Default::default()
        });

        let mut index = ShaderIndex::build(&lib);
        assert!(
            !index.ensure_library(&lib),
            "unchanged library must not rebuild index"
        );

        // Mutate blob content in-place at the exact same address and vector lengths.
        lib.blobs[0] = StageBlob::from_wgsl("fn vs() { /* hot reloaded */ }".into());
        assert!(
            index.ensure_library(&lib),
            "in-place blob mutation at same address must invalidate ShaderIndex"
        );
        assert!(!index.ensure_library(&lib));
    }
}
