//! Runtime Morph Target (BlendShape) weight synthesis, priority resolution, and
//! LOD target-name remapping.
//!
//! Resolution priority per morph target name:
//! `gameplay overrides > AnimCurves (CurveOutputs.morphs) > blended clip tracks > mesh default`.

use crate::ecs::Component;
use std::{collections::BTreeMap, sync::Arc};

const MORPH_WEIGHT_EPS: f32 = 1e-6;

/// Resolved per-mesh morph target weights attached alongside `SkinPose`.
///
/// Ordered to match the currently displayed mesh LOD's `MorphTargets::names`.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct MorphWeights(pub Arc<[f32]>);

impl MorphWeights {
    pub fn new(weights: Arc<[f32]>) -> Self {
        Self(weights)
    }

    pub fn has_nonzero(&self) -> bool {
        self.0
            .iter()
            .any(|w| w.is_finite() && w.abs() > MORPH_WEIGHT_EPS)
    }

    pub fn as_slice(&self) -> &[f32] {
        &self.0
    }
}

/// Per-actor morph weight synthesis table tracking blended clip tracks,
/// PoseGraph `AnimCurves`, and persistent gameplay overrides.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MorphState {
    clip_weights: BTreeMap<String, f32>,
    curve_weights: BTreeMap<String, f32>,
    overrides: BTreeMap<String, f32>,
}

impl MorphState {
    /// Clears per-frame clip and curve morph weights while preserving persistent
    /// gameplay `overrides`.
    pub fn clear_frame(&mut self) {
        self.clip_weights.clear();
        self.curve_weights.clear();
    }

    /// Blends a sampled clip morph track weight into `clip_weights`.
    ///
    /// - Ignores non-finite inputs and non-positive `alpha`.
    /// - If `additive`, adds `value * alpha` onto the current value (defaulting to `0.0`).
    /// - Otherwise, smoothly lerps the current value toward `value` by `alpha.clamp(0.0, 1.0)`.
    pub fn blend_clip_weight(&mut self, name: &str, value: f32, alpha: f32, additive: bool) {
        if !value.is_finite() || !alpha.is_finite() || alpha <= 0.0 {
            return;
        }
        let current = self.clip_weights.get(name).copied().unwrap_or(0.0);
        let next = if additive {
            current + value * alpha
        } else {
            let a = alpha.clamp(0.0, 1.0);
            if a >= 1.0 {
                value
            } else {
                current * (1.0 - a) + value * a
            }
        };
        if !next.is_finite() {
            return;
        }
        if let Some(slot) = self.clip_weights.get_mut(name) {
            *slot = next;
        } else {
            self.clip_weights.insert(name.to_owned(), next);
        }
    }

    /// Copies finite morph weights produced by `CurveOutputs.morphs`.
    pub fn apply_curve_morphs(&mut self, morphs: &BTreeMap<String, f32>) {
        for (name, &weight) in morphs {
            if !weight.is_finite() {
                continue;
            }
            if let Some(slot) = self.curve_weights.get_mut(name) {
                *slot = weight;
            } else {
                self.curve_weights.insert(name.clone(), weight);
            }
        }
    }

    /// Sets a persistent gameplay override weight for `name` (ignores non-finite values).
    pub fn set_override(&mut self, name: &str, weight: f32) {
        if !weight.is_finite() {
            return;
        }
        if let Some(slot) = self.overrides.get_mut(name) {
            *slot = weight;
        } else {
            self.overrides.insert(name.to_owned(), weight);
        }
    }

    /// Removes a single gameplay override, returning `true` if one was present.
    pub fn clear_override(&mut self, name: &str) -> bool {
        self.overrides.remove(name).is_some()
    }

    /// Removes all persistent gameplay overrides.
    pub fn clear_overrides(&mut self) {
        self.overrides.clear();
    }

    /// Resolves the active weight for `name` using strict priority:
    /// `overrides > curve_weights > clip_weights`.
    pub fn get(&self, name: &str) -> Option<f32> {
        self.overrides
            .get(name)
            .or_else(|| self.curve_weights.get(name))
            .or_else(|| self.clip_weights.get(name))
            .copied()
    }

    /// Returns the active weight for `name`, falling back to `default_weight`.
    pub fn effective_weight(&self, name: &str, default_weight: f32) -> f32 {
        let w = self.get(name).unwrap_or(default_weight);
        if w.is_finite() { w } else { 0.0 }
    }

    /// Remaps active weights by target name for a specific mesh / LOD's morph target
    /// ordering. Returns `None` when `target_names` is empty or every resolved weight
    /// satisfies `w.abs() <= 1e-6`, allowing zero-weight meshes to skip GPU morph work.
    pub fn resolve_for_mesh(
        &self,
        target_names: &[String],
        default_weights: &[f32],
    ) -> Option<MorphWeights> {
        if target_names.is_empty() {
            return None;
        }
        if self.overrides.is_empty()
            && self.curve_weights.is_empty()
            && self.clip_weights.is_empty()
            && default_weights
                .iter()
                .take(target_names.len())
                .all(|w| !w.is_finite() || w.abs() <= MORPH_WEIGHT_EPS)
        {
            return None;
        }

        let mut resolved = Vec::with_capacity(target_names.len());
        let mut any_nonzero = false;
        for (i, name) in target_names.iter().enumerate() {
            let default_w = default_weights.get(i).copied().unwrap_or(0.0);
            let w = self.effective_weight(name, default_w);
            if w.abs() > MORPH_WEIGHT_EPS {
                any_nonzero = true;
            }
            resolved.push(w);
        }

        if !any_nonzero {
            return None;
        }
        Some(MorphWeights::new(Arc::from(resolved)))
    }

    /// Returns a compact JSON summary of active clip, curve, and override weights
    /// for inspector diagnostics.
    pub fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "clip": self.clip_weights,
            "curves": self.curve_weights,
            "overrides": self.overrides,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_blending_override_and_additive() {
        let mut state = MorphState::default();

        // Non-finite or non-positive alpha must be ignored.
        state.blend_clip_weight("Smile", 0.5, 0.0, false);
        state.blend_clip_weight("Smile", 0.5, -0.25, false);
        state.blend_clip_weight("Smile", f32::NAN, 1.0, false);
        state.blend_clip_weight("Smile", 0.5, f32::INFINITY, true);
        assert_eq!(state.get("Smile"), None);

        // Override blending smoothly lerps current toward target by alpha.
        state.blend_clip_weight("Smile", 0.8, 1.0, false);
        assert!((state.get("Smile").unwrap() - 0.8).abs() < 1e-6);

        state.blend_clip_weight("Smile", 0.2, 0.5, false);
        assert!((state.get("Smile").unwrap() - 0.5).abs() < 1e-6);

        // Additive blending adds value * alpha on top of current weight.
        state.blend_clip_weight("Smile", 0.4, 0.5, true);
        assert!((state.get("Smile").unwrap() - 0.7).abs() < 1e-6);

        // Additive blending on an absent target starts from 0.0.
        state.blend_clip_weight("JawOpen", 0.6, 0.5, true);
        assert!((state.get("JawOpen").unwrap() - 0.3).abs() < 1e-6);
    }

    #[test]
    fn priority_curve_over_clip_and_override_over_all() {
        let mut state = MorphState::default();
        state.blend_clip_weight("Blink", 0.25, 1.0, false);
        state.blend_clip_weight("Smile", 0.4, 1.0, false);

        // AnimCurves take priority over clip weights (non-finite entries ignored).
        let mut curves = BTreeMap::new();
        curves.insert("Blink".into(), 0.65);
        curves.insert("BrowUp".into(), 0.8);
        curves.insert("BadNan".into(), f32::NAN);
        state.apply_curve_morphs(&curves);

        assert!((state.get("Blink").unwrap() - 0.65).abs() < 1e-6);
        assert!((state.get("Smile").unwrap() - 0.4).abs() < 1e-6);
        assert!((state.get("BrowUp").unwrap() - 0.8).abs() < 1e-6);
        assert_eq!(state.get("BadNan"), None);

        // Gameplay set_override takes priority over both curves and clips.
        state.set_override("Blink", 0.95);
        state.set_override("Smile", 0.0);
        state.set_override("IgnoredInf", f32::INFINITY);
        assert!((state.get("Blink").unwrap() - 0.95).abs() < 1e-6);
        assert!((state.get("Smile").unwrap() - 0.0).abs() < 1e-6);
        assert_eq!(state.get("IgnoredInf"), None);

        let snap = state.snapshot();
        assert!((snap["clip"]["Blink"].as_f64().unwrap() - 0.25).abs() < 1e-6);
        assert!((snap["curves"]["Blink"].as_f64().unwrap() - 0.65).abs() < 1e-6);
        assert!((snap["overrides"]["Blink"].as_f64().unwrap() - 0.95).abs() < 1e-6);

        // clear_frame resets clip and curve weights while preserving gameplay overrides.
        state.clear_frame();
        assert!((state.get("Blink").unwrap() - 0.95).abs() < 1e-6);
        assert!((state.get("Smile").unwrap() - 0.0).abs() < 1e-6);
        assert_eq!(state.get("BrowUp"), None);

        // Clearing overrides restores default fallback.
        assert!(state.clear_override("Blink"));
        assert!(!state.clear_override("Blink"));
        assert_eq!(state.get("Blink"), None);
        assert!((state.effective_weight("Blink", 0.15) - 0.15).abs() < 1e-6);

        state.clear_overrides();
        assert_eq!(state.get("Smile"), None);
    }

    #[test]
    fn lod_target_name_reordering_remaps_correctly() {
        let mut state = MorphState::default();
        state.blend_clip_weight("BlinkL", 0.9, 1.0, false);
        state.blend_clip_weight("Smile", 0.4, 1.0, false);
        state.set_override("JawOpen", 0.75);

        let lod0_names = vec!["BlinkL".into(), "Smile".into(), "JawOpen".into()];
        let lod0_defaults = [0.0, 0.0, 0.0];
        let lod0 = state.resolve_for_mesh(&lod0_names, &lod0_defaults).unwrap();
        assert!(lod0.has_nonzero());
        assert_eq!(lod0.as_slice(), &[0.9, 0.4, 0.75]);

        // LOD1 reorders targets, drops Smile, and adds a mesh-default target.
        let lod1_names = vec!["JawOpen".into(), "BlinkL".into(), "RestCheek".into()];
        let lod1_defaults = [0.0, 0.0, 0.2];
        let lod1 = state.resolve_for_mesh(&lod1_names, &lod1_defaults).unwrap();
        assert!(lod1.has_nonzero());
        assert_eq!(lod1.as_slice(), &[0.75, 0.9, 0.2]);
    }

    #[test]
    fn zero_weight_skipping_returns_none() {
        let names = vec!["Blink".into(), "Smile".into()];
        let zero_defaults = [0.0, 0.0];

        // Empty targets list always returns None.
        let mut state = MorphState::default();
        assert_eq!(state.resolve_for_mesh(&[], &[]), None);

        // Empty state with zero/sub-eps defaults returns None.
        assert_eq!(state.resolve_for_mesh(&names, &zero_defaults), None);
        assert_eq!(state.resolve_for_mesh(&names, &[5e-7, -1e-6]), None);

        // Sub-epsilon active clip/curve/override weights also skip GPU dispatch.
        state.blend_clip_weight("Blink", 5e-7, 1.0, false);
        state.set_override("Smile", -1e-6);
        assert_eq!(state.resolve_for_mesh(&names, &zero_defaults), None);

        // Active weight on an unrelated target not present on this mesh returns None.
        state.clear_overrides();
        state.clear_frame();
        state.set_override("UnrelatedTarget", 1.0);
        assert_eq!(state.resolve_for_mesh(&names, &zero_defaults), None);

        // Explicit 0.0 override silencing an otherwise active clip target returns None.
        state.clear_overrides();
        state.blend_clip_weight("Blink", 0.85, 1.0, false);
        assert!(state.resolve_for_mesh(&names, &zero_defaults).is_some());
        state.set_override("Blink", 0.0);
        assert_eq!(state.resolve_for_mesh(&names, &zero_defaults), None);

        // MorphWeights::has_nonzero matches the same 1e-6 threshold.
        assert!(!MorphWeights::default().has_nonzero());
        assert!(!MorphWeights::new(Arc::from([0.0, 1e-6, -5e-7])).has_nonzero());
        assert!(MorphWeights::new(Arc::from([0.0, -0.01])).has_nonzero());
    }
}
