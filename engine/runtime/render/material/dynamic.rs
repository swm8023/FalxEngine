//! Runtime `DynamicMaterial` / `MaterialInstanceHandle`:
//! - Zero-compile parameter, texture, sampler, and pure raster-state overrides backed by a sparse
//!   override layer + pre-packed GPU uniform fast path (avoiding 4-`BTreeMap` cloning on scalar edits).
//! - Pre-resolved O(1) [`ParamId`] & strict [`MaterialLayout`] name/type validation.
//! - Transactional batched edits via [`DynamicMaterial::edit`] (single lock + single dirty version).
//! - Automatic RAII `Drop` reclamation queueing retired UIDs to `AssetStore` -> GPU `MaterialHeap`.
//! - Compile-time branch safety: rejects `alpha_mode` flips and `cull = None` when the active
//!   variant lacks `DOUBLE_SIDED = true`, guiding callers to [`Self::swap_material_copying_params`].

use crate::fileloader::{
    material_v2::{
        MaterialCullMode, MaterialRenderState, MaterialRenderStateOverrides, MaterialSamplerDesc,
        ParamValue, ResolvedMaterialV2,
    },
    shader::VariantValue,
    shader_v2::{MaterialLayout, ParamId},
    uid::AssetUid,
};
use crate::foundation::{Error, Result, ensure};
use crate::scene::{AssetHandle, AssetStore, ShaderMaterialSchema};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// Preferred alias for the upgraded RAII runtime material instance handle.
pub type MaterialInstanceHandle = DynamicMaterial;

/// Lightweight O(1) parameter key for `DynamicMaterial::set_param`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ParamHandle {
    name: Arc<str>,
    resolved: Option<ParamId>,
}

impl ParamHandle {
    pub fn new(name: impl Into<Arc<str>>) -> Self {
        Self {
            name: name.into(),
            resolved: None,
        }
    }

    pub fn with_id(name: impl Into<Arc<str>>, id: ParamId) -> Self {
        Self {
            name: name.into(),
            resolved: Some(id),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn id(&self) -> Option<ParamId> {
        self.resolved
    }
}

impl From<&str> for ParamHandle {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for ParamHandle {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

static NEXT_DYNAMIC_MAT_ID: AtomicU64 = AtomicU64::new(1);

/// Reference-counted RAII lease owned by all clones of a `DynamicMaterial`.
/// When the last handle drops, the UID is pushed onto `AssetStore`'s retirement queue so CPU
/// slots and GPU `MaterialHeap` blocks are reclaimed automatically at the next frame sync.
#[derive(Debug)]
struct DynamicMaterialLease {
    uid: AssetUid,
    retirement: Weak<Mutex<Vec<AssetUid>>>,
}

impl Drop for DynamicMaterialLease {
    fn drop(&mut self) {
        if let Some(queue) = self.retirement.upgrade()
            && let Ok(mut pending) = queue.lock()
        {
            pending.push(self.uid);
        }
    }
}

/// Runtime mutable material instance backed by a dedicated RAII-reclaimed slot in `AssetStore`.
///
/// - Mutating uniforms (`set_param` / `set_param_by_id`), textures (`set_texture`), samplers
///   (`set_sampler`), or pure raster state (`set_render_state`) executes with **zero shader
///   compilation** and strict `MaterialLayout` validation when the shader schema is registered.
/// - Batching multiple mutations inside [`Self::edit`] acquires `AssetStore` once and bumps the
///   material version once.
/// - Changing compile-time shader branches (`Opaque <-> Mask <-> Transparent`, or enabling
///   `cull = None` on a shader that compiles `DOUBLE_SIDED` normal-flipping) must switch to a
///   pre-compiled child template via [`Self::swap_material_copying_params`].
#[derive(Clone, Debug)]
pub struct DynamicMaterial {
    uid: AssetUid,
    handle: AssetHandle<ResolvedMaterialV2>,
    lease: Arc<DynamicMaterialLease>,
    /// Shared immutable base asset (no upfront 4-`BTreeMap` clone on `from_asset`).
    base: Arc<ResolvedMaterialV2>,
    /// Optional reflected shader layout + `DOUBLE_SIDED` metadata for O(1) validation & packing.
    schema: Option<Arc<ShaderMaterialSchema>>,
    /// Lazily materialized local mirror (only allocated upon first mutation so `from_asset` is O(1)).
    material_cache: Option<ResolvedMaterialV2>,
    /// Pre-packed `MaterialHeap` uniform bytes updated in place on scalar edits when `schema` exists.
    packed_uniforms: Option<Vec<u8>>,
    /// Sparse runtime overrides preserved cleanly across `swap_material_copying_params`.
    overridden_params: BTreeMap<String, ParamValue>,
    overridden_textures: BTreeMap<String, Option<AssetUid>>,
    overridden_samplers: BTreeMap<String, MaterialSamplerDesc>,
    overridden_state: MaterialRenderStateOverrides,
}

/// Transactional batch editor passed to [`DynamicMaterial::edit`].
/// Accumulates validated mutations and flushes once to `AssetStore` on completion.
pub struct DynamicMaterialEdit<'a> {
    mat: &'a mut DynamicMaterial,
    staged_params: Vec<(String, ParamValue)>,
    staged_textures: Vec<(String, Option<AssetUid>)>,
    staged_samplers: Vec<(String, MaterialSamplerDesc)>,
    staged_state: Option<MaterialRenderState>,
    packed_dirty: bool,
}

impl<'a> DynamicMaterialEdit<'a> {
    pub fn resolve_param(&self, name: &str) -> Result<ParamId> {
        self.mat.resolve_param(name)
    }

    pub fn set_param(
        &mut self,
        param: impl Into<ParamHandle>,
        value: ParamValue,
    ) -> Result<&mut Self> {
        value.validate()?;
        let handle = param.into();
        let (name, id_opt) = self.mat.validate_param_write(handle.name(), handle.id(), &value)?;
        self.apply_param_validated(name, id_opt, value)?;
        Ok(self)
    }

    pub fn set_param_by_id(&mut self, id: ParamId, value: ParamValue) -> Result<&mut Self> {
        value.validate()?;
        let name = self.mat.validate_param_id_write(id, &value)?;
        self.apply_param_validated(name, Some(id), value)?;
        Ok(self)
    }

    fn apply_param_validated(
        &mut self,
        name: String,
        id_opt: Option<ParamId>,
        value: ParamValue,
    ) -> Result<()> {
        if let (Some(schema), Some(id)) = (self.mat.schema.as_ref(), id_opt) {
            if self.mat.packed_uniforms.is_none() {
                let initial = schema.layout.pack_material_bytes(&self.mat.material().params);
                self.mat.packed_uniforms = Some(initial);
            }
            let buf = self.mat.packed_uniforms.as_mut().unwrap();
            schema.layout.write_param_bytes(id, &value, buf)?;
            self.packed_dirty = true;
        }
        self.mat.overridden_params.insert(name.clone(), value.clone());
        self.mat
            .ensure_cache_mut()
            .params
            .insert(name.clone(), value.clone());
        self.staged_params.push((name, value));
        Ok(())
    }

    pub fn set_texture(&mut self, slot: &str, texture: Option<AssetUid>) -> Result<&mut Self> {
        self.mat.validate_texture_slot(slot)?;
        let key = slot.to_owned();
        self.mat.overridden_textures.insert(key.clone(), texture);
        self.mat
            .ensure_cache_mut()
            .textures
            .insert(key.clone(), texture);
        self.staged_textures.push((key, texture));
        Ok(self)
    }

    pub fn set_sampler(&mut self, slot: &str, desc: MaterialSamplerDesc) -> Result<&mut Self> {
        self.mat.validate_sampler_slot(slot)?;
        let key = slot.to_owned();
        self.mat.overridden_samplers.insert(key.clone(), desc);
        self.mat
            .ensure_cache_mut()
            .samplers
            .insert(key.clone(), desc);
        self.staged_samplers.push((key, desc));
        Ok(self)
    }

    pub fn set_render_state(
        &mut self,
        overrides: MaterialRenderStateOverrides,
    ) -> Result<&mut Self> {
        let next = self.mat.validate_render_state_overrides(overrides)?;
        self.mat.record_state_overrides(overrides);
        self.mat.ensure_cache_mut().render_state = next;
        self.staged_state = Some(next);
        Ok(self)
    }
}

impl DynamicMaterial {
    /// Creates a fresh unique RAII runtime material instance inheriting from `source_uid`
    /// without eagerly cloning its parameter/texture maps.
    pub fn from_asset(store: &AssetStore, source_uid: AssetUid) -> Result<Self> {
        let (_, base) = store
            .get_material_by_uid(source_uid)
            .ok_or_else(|| Error(format!("source material {source_uid} not loaded")))?;
        let schema = store.shader_material_schema(base.shader_uid);
        Ok(Self::from_base_and_schema(store, source_uid, base, schema))
    }

    /// Creates a runtime material instance with an explicit reflected [`MaterialLayout`] and
    /// `DOUBLE_SIDED` flag (useful when the caller holds a compiled shader outside `AssetStore`).
    pub fn from_asset_with_layout(
        store: &AssetStore,
        source_uid: AssetUid,
        layout: MaterialLayout,
        has_double_sided_keyword: bool,
    ) -> Result<Self> {
        let (_, base) = store
            .get_material_by_uid(source_uid)
            .ok_or_else(|| Error(format!("source material {source_uid} not loaded")))?;
        let schema = Some(Arc::new(ShaderMaterialSchema {
            layout,
            has_double_sided_keyword,
        }));
        Ok(Self::from_base_and_schema(store, source_uid, base, schema))
    }

    fn from_base_and_schema(
        store: &AssetStore,
        source_uid: AssetUid,
        base: Arc<ResolvedMaterialV2>,
        schema: Option<Arc<ShaderMaterialSchema>>,
    ) -> Self {
        let seq = NEXT_DYNAMIC_MAT_ID.fetch_add(1, Ordering::Relaxed);
        let uid = AssetUid::deterministic("falx.dynamic", &format!("/{source_uid}/{seq}"));
        let packed_uniforms = schema
            .as_ref()
            .map(|s| s.layout.pack_material_bytes(&base.params));
        let packed_pair = schema
            .as_ref()
            .zip(packed_uniforms.as_ref())
            .map(|(s, bytes)| (s.layout.layout_hash, Arc::<[u8]>::from(bytes.as_slice())));
        let handle = store.upsert_material_with_packed(uid, Arc::clone(&base), packed_pair);
        let lease = Arc::new(DynamicMaterialLease {
            uid,
            retirement: store.dynamic_material_retirement(),
        });
        Self {
            uid,
            handle,
            lease,
            base,
            schema,
            material_cache: None,
            packed_uniforms,
            overridden_params: BTreeMap::new(),
            overridden_textures: BTreeMap::new(),
            overridden_samplers: BTreeMap::new(),
            overridden_state: MaterialRenderStateOverrides::default(),
        }
    }

    #[inline]
    pub fn uid(&self) -> AssetUid {
        self.uid
    }

    #[inline]
    pub fn handle(&self) -> AssetHandle<ResolvedMaterialV2> {
        self.handle
    }

    #[inline]
    pub fn material(&self) -> &ResolvedMaterialV2 {
        self.material_cache.as_ref().unwrap_or(&self.base)
    }

    /// Pre-resolves a parameter name to an O(1) [`ParamId`] against this material's shader layout.
    pub fn resolve_param(&self, name: &str) -> Result<ParamId> {
        let schema = self.schema.as_ref().ok_or_else(|| {
            Error(format!(
                "cannot resolve ParamId('{name}'): shader {} has no registered MaterialLayout",
                self.material().shader_uid
            ))
        })?;
        schema.layout.param_id(name).ok_or_else(|| {
            Error(format!(
                "unknown material parameter '{name}' for shader {}",
                self.material().shader_uid
            ))
        })
    }

    /// Executes a batch of validated parameter/texture/sampler/render-state mutations under a
    /// single `AssetStore` write lock and single version bump.
    pub fn edit<F>(&mut self, store: &AssetStore, f: F) -> Result<()>
    where
        F: FnOnce(&mut DynamicMaterialEdit<'_>) -> Result<()>,
    {
        // Snapshot sparse overrides so an error mid-closure never leaves partial state published.
        let prev_cache = self.material_cache.clone();
        let prev_packed = self.packed_uniforms.clone();
        let prev_params = self.overridden_params.clone();
        let prev_textures = self.overridden_textures.clone();
        let prev_samplers = self.overridden_samplers.clone();
        let prev_state = self.overridden_state;

        let mut tx = DynamicMaterialEdit {
            mat: self,
            staged_params: Vec::new(),
            staged_textures: Vec::new(),
            staged_samplers: Vec::new(),
            staged_state: None,
            packed_dirty: false,
        };
        if let Err(err) = f(&mut tx) {
            self.material_cache = prev_cache;
            self.packed_uniforms = prev_packed;
            self.overridden_params = prev_params;
            self.overridden_textures = prev_textures;
            self.overridden_samplers = prev_samplers;
            self.overridden_state = prev_state;
            return Err(err);
        }
        let DynamicMaterialEdit {
            staged_params,
            staged_textures,
            staged_samplers,
            staged_state,
            packed_dirty,
            ..
        } = tx;
        if staged_params.is_empty()
            && staged_textures.is_empty()
            && staged_samplers.is_empty()
            && staged_state.is_none()
        {
            return Ok(());
        }
        let packed_pair = if packed_dirty || self.packed_uniforms.is_some() {
            self.schema
                .as_ref()
                .zip(self.packed_uniforms.as_ref())
                .map(|(s, bytes)| (s.layout.layout_hash, Arc::<[u8]>::from(bytes.as_slice())))
        } else {
            None
        };
        store.update_dynamic_material_batch(
            self.uid,
            &self.base,
            &staged_params,
            &staged_textures,
            &staged_samplers,
            staged_state,
            packed_pair,
        );
        Ok(())
    }

    /// Updates a scalar/vector/matrix uniform parameter in O(1) with **zero shader compile**
    /// and strict name/type checking against the shader's `MaterialLayout`.
    pub fn set_param(
        &mut self,
        store: &AssetStore,
        param: impl Into<ParamHandle>,
        value: ParamValue,
    ) -> Result<()> {
        let handle = param.into();
        self.edit(store, |m| {
            m.set_param(handle, value)?;
            Ok(())
        })
    }

    /// Updates a scalar/vector/matrix uniform parameter via a pre-resolved [`ParamId`] in O(1).
    pub fn set_param_by_id(
        &mut self,
        store: &AssetStore,
        id: ParamId,
        value: ParamValue,
    ) -> Result<()> {
        self.edit(store, |m| {
            m.set_param_by_id(id, value)?;
            Ok(())
        })
    }

    /// Swaps a texture binding slot with **zero shader compile** and schema slot validation.
    pub fn set_texture(
        &mut self,
        store: &AssetStore,
        slot: &str,
        texture: Option<AssetUid>,
    ) -> Result<()> {
        self.edit(store, |m| {
            m.set_texture(slot, texture)?;
            Ok(())
        })
    }

    /// Updates a custom sampler descriptor with **zero shader compile** and schema slot validation.
    pub fn set_sampler(
        &mut self,
        store: &AssetStore,
        slot: &str,
        desc: MaterialSamplerDesc,
    ) -> Result<()> {
        self.edit(store, |m| {
            m.set_sampler(slot, desc)?;
            Ok(())
        })
    }

    /// Modifies pure raster state (`cull`, `depth_write`, `depth_test`, `queue_offset`, and
    /// same-variant blend modes) via PSO swap with **zero shader compile**.
    ///
    /// Rejects compile-time shader-branch transitions (`Opaque <-> Mask <-> Transparent`, or
    /// switching `cull = None` when the active shader uses `DOUBLE_SIDED` normal-flipping and the
    /// current variant was not compiled with `DOUBLE_SIDED = true`) so callers explicitly use
    /// [`Self::swap_material_copying_params`] with a pre-compiled child template.
    pub fn set_render_state(
        &mut self,
        store: &AssetStore,
        overrides: MaterialRenderStateOverrides,
    ) -> Result<()> {
        self.edit(store, |m| {
            m.set_render_state(overrides)?;
            Ok(())
        })
    }

    /// Switches this dynamic instance onto a pre-compiled template material (e.g., an `AlphaMask`
    /// dissolve or `DOUBLE_SIDED` child instance) while preserving all compatible dynamic parameter
    /// & texture overrides from this instance — **zero runtime shader compilation**.
    pub fn swap_material_copying_params(
        &mut self,
        store: &AssetStore,
        target_template_uid: AssetUid,
    ) -> Result<()> {
        let (_, target) = store.get_material_by_uid(target_template_uid).ok_or_else(|| {
            Error(format!(
                "target material template {target_template_uid} not loaded"
            ))
        })?;
        let target_schema = store.shader_material_schema(target.shader_uid);
        let mut next = (*target).clone();
        // Carry over all compatible dynamically mutated params, textures, samplers, and non-blend raster overrides.
        for (k, v) in &self.overridden_params {
            let compatible = match target_schema.as_ref() {
                Some(schema) => schema
                    .layout
                    .params
                    .iter()
                    .any(|p| p.name == *k && p.ty == v.param_type()),
                None => target
                    .params
                    .get(k)
                    .is_none_or(|base_v| base_v.param_type() == v.param_type()),
            };
            if compatible {
                next.params.insert(k.clone(), v.clone());
            }
        }
        for (k, v) in &self.overridden_textures {
            let compatible = target_schema
                .as_ref()
                .is_none_or(|s| s.layout.has_texture(k));
            if compatible {
                next.textures.insert(k.clone(), *v);
            }
        }
        for (k, v) in &self.overridden_samplers {
            let compatible = target_schema
                .as_ref()
                .is_none_or(|s| s.layout.has_sampler(k));
            if compatible {
                next.samplers.insert(k.clone(), *v);
            }
        }
        if let Some(cull) = self.overridden_state.cull {
            let double_sided_blocked = cull == MaterialCullMode::None
                && (target_schema
                    .as_ref()
                    .is_some_and(|s| s.has_double_sided_keyword)
                    || next.keywords.contains_key("DOUBLE_SIDED"))
                && next.keywords.get("DOUBLE_SIDED") != Some(&VariantValue::Bool(true));
            if !double_sided_blocked {
                next.render_state.cull = cull;
            }
        }
        if let Some(queue_offset) = self.overridden_state.queue_offset {
            next.render_state.queue_offset = queue_offset;
        }
        let packed = target_schema
            .as_ref()
            .map(|s| s.layout.pack_material_bytes(&next.params));
        let packed_pair = target_schema
            .as_ref()
            .zip(packed.as_ref())
            .map(|(s, bytes)| (s.layout.layout_hash, Arc::<[u8]>::from(bytes.as_slice())));
        self.base = target;
        self.schema = target_schema;
        self.packed_uniforms = packed;
        let published = Arc::new(next.clone());
        self.material_cache = Some(next);
        store.upsert_material_with_packed(self.uid, published, packed_pair);
        let _ = &self.lease;
        Ok(())
    }

    pub fn render_state(&self) -> MaterialRenderState {
        self.material().render_state
    }

    pub fn overridden_param_names(&self) -> BTreeSet<String> {
        self.overridden_params.keys().cloned().collect()
    }

    fn ensure_cache_mut(&mut self) -> &mut ResolvedMaterialV2 {
        self.material_cache
            .get_or_insert_with(|| (*self.base).clone())
    }

    fn validate_param_write(
        &self,
        name: &str,
        hinted_id: Option<ParamId>,
        value: &ParamValue,
    ) -> Result<(String, Option<ParamId>)> {
        if let Some(schema) = &self.schema {
            let id = match hinted_id {
                Some(id) if id.layout_hash == schema.layout.layout_hash => {
                    let p = schema.layout.param_by_id(id)?;
                    ensure(
                        p.name == name,
                        &format!("ParamHandle name '{name}' does not match ParamId '{}'", p.name),
                    )?;
                    id
                }
                _ => schema.layout.param_id(name).ok_or_else(|| {
                    Error(format!(
                        "unknown material parameter '{name}' for shader {}",
                        self.material().shader_uid
                    ))
                })?,
            };
            let p = schema.layout.param_by_id(id)?;
            ensure(
                value.param_type() == p.ty,
                &format!(
                    "material parameter '{}' expects {:?}, got {:?}",
                    p.name,
                    p.ty,
                    value.param_type()
                ),
            )?;
            return Ok((p.name.clone(), Some(id)));
        }
        // Fallback when no ShaderLibraryV2 layout was registered: validate type against base param if present.
        if let Some(existing) = self.base.params.get(name) {
            ensure(
                value.param_type() == existing.param_type(),
                &format!(
                    "material parameter '{name}' expects {:?}, got {:?}",
                    existing.param_type(),
                    value.param_type()
                ),
            )?;
        }
        Ok((name.to_owned(), None))
    }

    fn validate_param_id_write(&self, id: ParamId, value: &ParamValue) -> Result<String> {
        let schema = self.schema.as_ref().ok_or_else(|| {
            Error(format!(
                "set_param_by_id requires a registered MaterialLayout for shader {}",
                self.material().shader_uid
            ))
        })?;
        let p = schema.layout.param_by_id(id)?;
        ensure(
            value.param_type() == p.ty,
            &format!(
                "material parameter '{}' expects {:?}, got {:?}",
                p.name,
                p.ty,
                value.param_type()
            ),
        )?;
        Ok(p.name.clone())
    }

    fn validate_texture_slot(&self, slot: &str) -> Result<()> {
        if let Some(schema) = &self.schema {
            ensure(
                schema.layout.has_texture(slot),
                &format!(
                    "unknown texture slot '{slot}' for shader {}",
                    self.material().shader_uid
                ),
            )?;
        }
        Ok(())
    }

    fn validate_sampler_slot(&self, slot: &str) -> Result<()> {
        if let Some(schema) = &self.schema {
            ensure(
                schema.layout.has_sampler(slot),
                &format!(
                    "unknown sampler slot '{slot}' for shader {}",
                    self.material().shader_uid
                ),
            )?;
        }
        Ok(())
    }

    fn validate_render_state_overrides(
        &self,
        overrides: MaterialRenderStateOverrides,
    ) -> Result<MaterialRenderState> {
        let cur = self.material();
        let next = overrides.apply_to(cur.render_state);
        if next.blend.is_alpha_mask() != cur.render_state.blend.is_alpha_mask()
            || next.blend.is_transparent() != cur.render_state.blend.is_transparent()
        {
            return Err(Error(
                "DynamicMaterial::set_render_state cannot change compile-time alpha_mode \
                 (Opaque/Mask/Transparent); swap to a pre-compiled child material via \
                 swap_material_copying_params() instead"
                    .into(),
            ));
        }
        if overrides.cull == Some(MaterialCullMode::None) {
            let uses_double_sided = self
                .schema
                .as_ref()
                .is_some_and(|s| s.has_double_sided_keyword)
                || cur.keywords.contains_key("DOUBLE_SIDED");
            let has_double_sided_enabled =
                cur.keywords.get("DOUBLE_SIDED") == Some(&VariantValue::Bool(true));
            if uses_double_sided && !has_double_sided_enabled {
                return Err(Error(
                    "DynamicMaterial::set_render_state(cull = None) requires a shader variant \
                     compiled with DOUBLE_SIDED=true; swap to a pre-compiled double-sided child \
                     material via swap_material_copying_params() instead"
                        .into(),
                ));
            }
        }
        Ok(next)
    }

    fn record_state_overrides(&mut self, overrides: MaterialRenderStateOverrides) {
        if overrides.blend.is_some() {
            self.overridden_state.blend = overrides.blend;
        }
        if overrides.cull.is_some() {
            self.overridden_state.cull = overrides.cull;
        }
        if overrides.depth_write.is_some() {
            self.overridden_state.depth_write = overrides.depth_write;
        }
        if overrides.depth_test.is_some() {
            self.overridden_state.depth_test = overrides.depth_test;
        }
        if overrides.queue_offset.is_some() {
            self.overridden_state.queue_offset = overrides.queue_offset;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::{
        material_v2::{MaterialBlendMode, MaterialCullMode},
        shader::VariantValue,
        shader_v2::{
            ParamDeclInput, ParamType, ReflectedSampler, ReflectedTexture, SamplerRef, TextureDim,
            TextureFallback,
        },
        uid::{ResourceKind, builtin_uids},
    };
    use crate::render::material::MaterialBindGroupCache;

    fn sample_lit_layout() -> MaterialLayout {
        MaterialLayout::build(
            &[
                ParamDeclInput {
                    name: "base_color".into(),
                    ty: ParamType::Vec4,
                    default_value: ParamValue::Vec4([1.0, 1.0, 1.0, 1.0]),
                },
                ParamDeclInput {
                    name: "roughness".into(),
                    ty: ParamType::F32,
                    default_value: ParamValue::F32(0.5),
                },
                ParamDeclInput {
                    name: "metallic".into(),
                    ty: ParamType::F32,
                    default_value: ParamValue::F32(0.0),
                },
            ],
            vec![ReflectedTexture {
                name: "albedo_map".into(),
                binding: 1,
                dim: TextureDim::D2,
                default_fallback: TextureFallback::White,
                expected_srgb: true,
                sampler_ref: SamplerRef::default(),
            }],
            vec![ReflectedSampler {
                name: "custom_samp".into(),
                binding: 2,
                default_desc: MaterialSamplerDesc::default(),
            }],
        )
        .unwrap()
    }

    #[test]
    fn dynamic_material_mutates_params_raster_state_and_swaps_to_mask_template() {
        let store = AssetStore::default();
        let opaque_uid = builtin_uids::default_material();

        let mut dissolve_template = ResolvedMaterialV2::default_standard_lit();
        dissolve_template.render_state.blend = MaterialBlendMode::Mask;
        dissolve_template
            .keywords
            .insert("USE_ALPHA_MASK".into(), VariantValue::Bool(true));
        dissolve_template
            .params
            .insert("alpha_cutoff".into(), ParamValue::F32(0.5));
        dissolve_template.recompute_compile_key();
        let dissolve_uid = AssetUid::deterministic("test", "/assets/mat/dissolve_mask");
        store.upsert_material(dissolve_uid, Arc::new(dissolve_template));

        let mut dyn_mat = DynamicMaterial::from_asset(&store, opaque_uid).unwrap();
        let initial_key = dyn_mat.material().effective_compile_key;

        // O(1) uniform & raster-state mutations preserve compile key (0 shader compile).
        let color_handle = ParamHandle::new("base_color");
        dyn_mat
            .set_param(&store, color_handle, ParamValue::Vec4([0.9, 0.2, 0.1, 1.0]))
            .unwrap();
        dyn_mat
            .set_render_state(
                &store,
                MaterialRenderStateOverrides {
                    cull: Some(MaterialCullMode::None),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(dyn_mat.material().effective_compile_key, initial_key);
        assert_eq!(dyn_mat.render_state().cull, MaterialCullMode::None);

        // Illegal Opaque->Mask flip via set_render_state is rejected.
        assert!(
            dyn_mat
                .set_render_state(
                    &store,
                    MaterialRenderStateOverrides {
                        blend: Some(MaterialBlendMode::Mask),
                        ..Default::default()
                    },
                )
                .is_err()
        );

        // Swapping to pre-made Mask dissolve child template preserves dynamic base_color + cull!
        dyn_mat
            .swap_material_copying_params(&store, dissolve_uid)
            .unwrap();
        assert_eq!(dyn_mat.render_state().blend, MaterialBlendMode::Mask);
        assert_eq!(dyn_mat.render_state().cull, MaterialCullMode::None);
        assert_eq!(
            dyn_mat.material().params.get("base_color"),
            Some(&ParamValue::Vec4([0.9, 0.2, 0.1, 1.0]))
        );
        assert_eq!(
            dyn_mat.material().params.get("alpha_cutoff"),
            Some(&ParamValue::F32(0.5))
        );
        assert_ne!(dyn_mat.material().effective_compile_key, initial_key);
        let (_, stored) = store.get_material(dyn_mat.handle()).unwrap();
        assert_eq!(*stored, *dyn_mat.material());
    }

    #[test]
    fn material_instance_handle_validates_layout_batches_edits_guards_double_sided_and_reclaims_on_drop() {
        let store = AssetStore::default();
        let layout = sample_lit_layout();
        store.register_shader_layout(builtin_uids::lit_shader(), layout.clone(), true);

        let mut single_sided = ResolvedMaterialV2::default_standard_lit();
        single_sided
            .keywords
            .insert("DOUBLE_SIDED".into(), VariantValue::Bool(false));
        single_sided.recompute_compile_key();
        let base_uid = AssetUid::deterministic("test.raii", "/assets/mat/hero");
        store.upsert_material(base_uid, Arc::new(single_sided));

        let mut double_sided = ResolvedMaterialV2::default_standard_lit();
        double_sided.render_state.cull = MaterialCullMode::None;
        double_sided
            .keywords
            .insert("DOUBLE_SIDED".into(), VariantValue::Bool(true));
        double_sided.recompute_compile_key();
        let ds_uid = AssetUid::deterministic("test.raii", "/assets/mat/hero_double_sided");
        store.upsert_material(ds_uid, Arc::new(double_sided));

        let mut inst: MaterialInstanceHandle =
            MaterialInstanceHandle::from_asset(&store, base_uid).unwrap();
        let dyn_uid = inst.uid();
        let initial_ver = store.resident_version(ResourceKind::Material, dyn_uid).unwrap();

        // 1. Strict name & type validation against registered MaterialLayout.
        assert!(
            inst.set_param(&store, "nonexistent_param", ParamValue::F32(1.0))
                .unwrap_err()
                .0
                .contains("unknown material parameter")
        );
        assert!(
            inst.set_param(&store, "base_color", ParamValue::F32(1.0))
                .unwrap_err()
                .0
                .contains("expects Vec4")
        );
        assert!(
            inst.set_texture(&store, "bogus_tex", None)
                .unwrap_err()
                .0
                .contains("unknown texture slot")
        );
        assert!(
            inst.set_sampler(&store, "bogus_samp", MaterialSamplerDesc::default())
                .unwrap_err()
                .0
                .contains("unknown sampler slot")
        );

        // 2. DOUBLE_SIDED guard blocks cull=None on single-sided variant with swap guidance.
        let ds_err = inst
            .set_render_state(
                &store,
                MaterialRenderStateOverrides {
                    cull: Some(MaterialCullMode::None),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(
            ds_err.0.contains("DOUBLE_SIDED")
                && ds_err.0.contains("swap_material_copying_params"),
            "unexpected err: {ds_err}"
        );

        // 3. Batched edit(|m| ...) updates multiple params + texture under ONE version bump.
        let roughness_id = inst.resolve_param("roughness").unwrap();
        let metallic_id = inst.resolve_param("metallic").unwrap();
        let tex_uid = AssetUid::deterministic("test.raii", "/assets/tex/albedo");
        inst.edit(&store, |m| {
            m.set_param("base_color", ParamValue::Vec4([0.2, 0.8, 0.4, 1.0]))?
                .set_param_by_id(roughness_id, ParamValue::F32(0.15))?
                .set_param_by_id(metallic_id, ParamValue::F32(0.9))?
                .set_texture("albedo_map", Some(tex_uid))?
                .set_sampler("custom_samp", MaterialSamplerDesc::default())?;
            Ok(())
        })
        .unwrap();
        let after_batch_ver = store.resident_version(ResourceKind::Material, dyn_uid).unwrap();
        assert_eq!(
            after_batch_ver,
            initial_ver + 1,
            "batched edit must bump AssetStore version exactly once"
        );
        assert!(
            store
                .dynamic_packed_bytes(dyn_uid, layout.layout_hash, after_batch_ver)
                .is_some(),
            "scalar/batch edit must publish pre-packed GPU bytes for MaterialHeap fast path"
        );

        // 4. Sync into MaterialHeap, then verify swap to DOUBLE_SIDED child succeeds & allows cull=None.
        let mut cache = MaterialBindGroupCache::default();
        let (_, _, _, offset_before) = cache.sync_material_v2(&store, dyn_uid, &layout).unwrap();
        assert_eq!(cache.heap().allocation_count(), 1);
        inst.swap_material_copying_params(&store, ds_uid).unwrap();
        inst.set_render_state(
            &store,
            MaterialRenderStateOverrides {
                cull: Some(MaterialCullMode::None),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(inst.render_state().cull, MaterialCullMode::None);

        // 5. Cloning the handle keeps the slot alive; dropping the last handle reclaims both
        //    AssetStore residency and MaterialHeap free-list block!
        let clone_handle = inst.clone();
        drop(inst);
        assert!(store.drain_retired_dynamic_materials().is_empty());
        assert!(store.is_resident(ResourceKind::Material, dyn_uid));

        drop(clone_handle);
        let retired = store.drain_retired_dynamic_materials();
        assert_eq!(retired, vec![dyn_uid]);
        assert!(!store.is_resident(ResourceKind::Material, dyn_uid));
        for uid in retired {
            assert!(cache.evict_material(uid));
        }
        assert_eq!(cache.heap().allocation_count(), 0);
        // A new dynamic material of the same stride immediately reuses the freed MaterialHeap slot!
        let inst2 = MaterialInstanceHandle::from_asset(&store, base_uid).unwrap();
        let (_, _, _, offset_reused) = cache.sync_material_v2(&store, inst2.uid(), &layout).unwrap();
        assert_eq!(offset_reused, offset_before);
    }
}
