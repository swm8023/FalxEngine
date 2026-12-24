//! Runtime `DynamicMaterial` (zero-compile parameter, texture, sampler, and pure raster-state
//! overrides, plus pre-compiled variant template swap preserving compatible dynamic parameters).

use crate::fileloader::{
    material_v2::{
        MaterialRenderState, MaterialRenderStateOverrides, MaterialSamplerDesc, ParamValue,
        ResolvedMaterialV2,
    },
    uid::AssetUid,
};
use crate::foundation::{Error, Result};
use crate::scene::{AssetHandle, AssetStore};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Lightweight O(1) parameter key for `DynamicMaterial::set_param`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ParamHandle {
    name: Arc<str>,
}

impl ParamHandle {
    pub fn new(name: impl Into<Arc<str>>) -> Self {
        Self { name: name.into() }
    }

    pub fn name(&self) -> &str {
        &self.name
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

/// Runtime mutable material instance backed by a dedicated slot in `AssetStore`.
///
/// - Mutating uniforms (`set_param`), textures (`set_texture`), samplers (`set_sampler`), or
///   pure raster state (`set_render_state`: cull/depth_write/depth_test/queue_offset) executes
///   with **zero shader compilation**.
/// - Changing shader-branch state (e.g. `Opaque` -> `Mask` dissolve) switches to a pre-compiled
///   child/template material via [`Self::swap_material_copying_params`], automatically carrying
///   over all dynamic parameter and texture overrides with **zero shader compilation**.
#[derive(Clone, Debug)]
pub struct DynamicMaterial {
    uid: AssetUid,
    handle: AssetHandle<ResolvedMaterialV2>,
    current: ResolvedMaterialV2,
    /// Tracks keys explicitly mutated at runtime so template swaps copy them cleanly.
    overridden_params: BTreeMap<String, ParamValue>,
    overridden_textures: BTreeMap<String, Option<AssetUid>>,
    overridden_samplers: BTreeMap<String, MaterialSamplerDesc>,
    overridden_state: MaterialRenderStateOverrides,
}

impl DynamicMaterial {
    /// Clones `source_uid` from `store` into a fresh unique runtime material instance.
    pub fn from_asset(store: &AssetStore, source_uid: AssetUid) -> Result<Self> {
        let (_, base) = store
            .get_material_by_uid(source_uid)
            .ok_or_else(|| Error(format!("source material {source_uid} not loaded")))?;
        let seq = NEXT_DYNAMIC_MAT_ID.fetch_add(1, Ordering::Relaxed);
        let uid = AssetUid::deterministic("falx.dynamic", &format!("/{source_uid}/{seq}"));
        let current = (*base).clone();
        let handle = store.upsert_material(uid, Arc::new(current.clone()));
        Ok(Self {
            uid,
            handle,
            current,
            overridden_params: BTreeMap::new(),
            overridden_textures: BTreeMap::new(),
            overridden_samplers: BTreeMap::new(),
            overridden_state: MaterialRenderStateOverrides::default(),
        })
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
        &self.current
    }

    /// Updates a scalar/vector/matrix uniform parameter in O(1) with **zero shader compile**.
    pub fn set_param(
        &mut self,
        store: &AssetStore,
        param: impl Into<ParamHandle>,
        value: ParamValue,
    ) -> Result<()> {
        value.validate()?;
        let name = param.into().name().to_owned();
        self.overridden_params.insert(name.clone(), value.clone());
        self.current.params.insert(name, value);
        store.upsert_material(self.uid, Arc::new(self.current.clone()));
        Ok(())
    }

    /// Swaps a texture binding slot with **zero shader compile**.
    pub fn set_texture(
        &mut self,
        store: &AssetStore,
        slot: &str,
        texture: Option<AssetUid>,
    ) -> Result<()> {
        self.overridden_textures.insert(slot.to_owned(), texture);
        self.current.textures.insert(slot.to_owned(), texture);
        store.upsert_material(self.uid, Arc::new(self.current.clone()));
        Ok(())
    }

    /// Updates a custom sampler descriptor with **zero shader compile**.
    pub fn set_sampler(
        &mut self,
        store: &AssetStore,
        slot: &str,
        desc: MaterialSamplerDesc,
    ) -> Result<()> {
        self.overridden_samplers.insert(slot.to_owned(), desc);
        self.current.samplers.insert(slot.to_owned(), desc);
        store.upsert_material(self.uid, Arc::new(self.current.clone()));
        Ok(())
    }

    /// Modifies pure raster state (`cull`, `depth_write`, `depth_test`, `queue_offset`, and
    /// same-variant blend modes) via PSO swap with **zero shader compile**.
    ///
    /// Rejects compile-time shader-branch transitions (such as `Opaque <-> Mask` or
    /// `Opaque <-> Transparent`) so callers explicitly use [`Self::swap_material_copying_params`]
    /// with a pre-compiled variant template instead of triggering runtime shader compilation.
    pub fn set_render_state(
        &mut self,
        store: &AssetStore,
        overrides: MaterialRenderStateOverrides,
    ) -> Result<()> {
        let next = overrides.apply_to(self.current.render_state);
        if next.blend.is_alpha_mask() != self.current.render_state.blend.is_alpha_mask()
            || next.blend.is_transparent() != self.current.render_state.blend.is_transparent()
        {
            return Err(Error(
                "DynamicMaterial::set_render_state cannot change compile-time alpha_mode \
                 (Opaque/Mask/Transparent); swap to a pre-compiled child material via \
                 swap_material_copying_params() instead"
                    .into(),
            ));
        }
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
        self.current.render_state = next;
        store.upsert_material(self.uid, Arc::new(self.current.clone()));
        Ok(())
    }

    /// Switches this dynamic instance onto a pre-compiled template material (e.g., an `AlphaMask`
    /// dissolve child instance) while preserving all compatible dynamic parameter & texture
    /// overrides from this instance — **zero runtime shader compilation**.
    pub fn swap_material_copying_params(
        &mut self,
        store: &AssetStore,
        target_template_uid: AssetUid,
    ) -> Result<()> {
        let (_, target) = store
            .get_material_by_uid(target_template_uid)
            .ok_or_else(|| Error(format!("target material template {target_template_uid} not loaded")))?;
        let mut next = (*target).clone();
        // Carry over all dynamically mutated params, textures, samplers, and non-blend raster overrides.
        for (k, v) in &self.overridden_params {
            next.params.insert(k.clone(), v.clone());
        }
        for (k, v) in &self.overridden_textures {
            next.textures.insert(k.clone(), *v);
        }
        for (k, v) in &self.overridden_samplers {
            next.samplers.insert(k.clone(), *v);
        }
        if let Some(cull) = self.overridden_state.cull {
            next.render_state.cull = cull;
        }
        if let Some(queue_offset) = self.overridden_state.queue_offset {
            next.render_state.queue_offset = queue_offset;
        }
        self.current = next;
        store.upsert_material(self.uid, Arc::new(self.current.clone()));
        Ok(())
    }

    pub fn render_state(&self) -> MaterialRenderState {
        self.current.render_state
    }

    pub fn overridden_param_names(&self) -> BTreeSet<String> {
        self.overridden_params.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::{
        material_v2::{MaterialBlendMode, MaterialCullMode},
        shader::VariantValue,
        uid::builtin_uids,
    };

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
}
