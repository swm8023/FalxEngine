//! PoseGraph-evaluated float curves and declarative ECS engine bindings.
//!
//! `CurveEvalTable` travels alongside poses through the V2 `PoseGraph` DAG so
//! branch weights, masks, additive layers, and zero-weight pruning affect curve
//! outputs identically to skeleton poses. `CurveOutputs` materializes per-actor
//! targets for graph parameters, IK weights, morph targets, and `DynamicMaterial`
//! uniform overrides, and `apply_curve_bindings` pushes material updates into
//! `AssetStore` with zero shader compilation.

use super::{Clip, CurveBinding, CurveTarget};
use crate::{
    ecs::{Component, Query, Res},
    fileloader::material_v2::ParamValue,
    render::material::DynamicMaterial,
    scene::AssetStore,
};
use std::collections::BTreeMap;

/// Evaluates a piecewise-linear curve key list at clip-local time `t`.
/// Keys are `[local_time, value]` pairs ordered by timestamp.
fn sample_curve_keys(keys: &[[f32; 2]], t: f32) -> Option<f32> {
    if keys.is_empty() || !t.is_finite() {
        return None;
    }
    let i = keys.partition_point(|k| k[0] <= t).saturating_sub(1);
    let a = keys[i];
    let b = keys[(i + 1).min(keys.len() - 1)];
    let u = if b[0] > a[0] {
        ((t - a[0]) / (b[0] - a[0])).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let y = a[1] + u * (b[1] - a[1]);
    y.is_finite().then_some(y)
}

/// Sparse deterministic float curve table evaluated in lockstep with a `PoseGraph`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CurveEvalTable {
    values: BTreeMap<String, f32>,
}

impl CurveEvalTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.values.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn copy_from(&mut self, other: &Self) {
        self.values.clone_from(&other.values);
    }

    pub fn set(&mut self, name: impl Into<String>, value: f32) {
        if value.is_finite() {
            self.values.insert(name.into(), value);
        }
    }

    /// Replaces this table with all authored curves on `clip` evaluated at absolute `source_time`.
    pub fn sample_clip(&mut self, clip: &Clip, source_time: f32) {
        self.values.clear();
        if !source_time.is_finite() {
            return;
        }
        let local_time = source_time - clip.start;
        for curve in &clip.curves {
            if let Some(y) = sample_curve_keys(&curve.keys, local_time) {
                self.values.insert(curve.name.clone(), y);
            }
        }
    }

    /// Blends `clip`'s curves evaluated at `source_time` directly into `self` without
    /// allocating a temporary `CurveEvalTable`.
    ///
    /// Semantics match [`Self::blend_from`]:
    /// - Zero or non-finite weights are a no-op (pruned branches never insert curves).
    /// - For non-additive blends at weight `w` (`[0, 1]`), every existing curve in `self`
    ///   is attenuated by `(1.0 - w)` even if `clip` does not define that curve, and every
    ///   curve defined on `clip` adds `w * value`.
    /// - For additive blends, existing curves remain unattenuated and every curve on `clip`
    ///   adds `weight * value`.
    pub fn blend_clip(&mut self, clip: &Clip, source_time: f32, weight: f32, additive: bool) {
        if !source_time.is_finite() || !weight.is_finite() || weight <= 0.0 {
            return;
        }
        let local_time = source_time - clip.start;
        if additive {
            for curve in &clip.curves {
                if let Some(y) = sample_curve_keys(&curve.keys, local_time) {
                    let delta = weight * y;
                    if let Some(slot) = self.values.get_mut(&curve.name) {
                        *slot += delta;
                    } else {
                        self.values.insert(curve.name.clone(), delta);
                    }
                }
            }
        } else {
            let w = weight.clamp(0.0, 1.0);
            let keep = 1.0 - w;
            for value in self.values.values_mut() {
                *value *= keep;
            }
            for curve in &clip.curves {
                if let Some(y) = sample_curve_keys(&curve.keys, local_time) {
                    let delta = w * y;
                    if let Some(slot) = self.values.get_mut(&curve.name) {
                        *slot += delta;
                    } else {
                        self.values.insert(curve.name.clone(), delta);
                    }
                }
            }
        }
    }

    /// Blends `rhs` into `self` for `PoseGraph` `Blend`, `Slot`, `AimOffset`, and `BlendList` nodes.
    ///
    /// - Zero or non-finite weights are a no-op (pruned branches contribute nothing).
    /// - For non-additive blends at weight `w` (`[0, 1]`), every existing curve in `self`
    ///   is attenuated by `(1.0 - w)` even when `rhs` does not define that curve, and every
    ///   curve in `rhs` adds `w * rhs_val`.
    /// - For additive blends, existing curves are preserved and every curve in `rhs` adds
    ///   `weight * rhs_val`.
    pub fn blend_from(&mut self, rhs: &CurveEvalTable, weight: f32, additive: bool) {
        if !weight.is_finite() || weight <= 0.0 {
            return;
        }
        if additive {
            for (name, &rhs_val) in &rhs.values {
                if !rhs_val.is_finite() {
                    continue;
                }
                let delta = weight * rhs_val;
                if let Some(slot) = self.values.get_mut(name) {
                    *slot += delta;
                } else {
                    self.values.insert(name.clone(), delta);
                }
            }
        } else {
            let w = weight.clamp(0.0, 1.0);
            let keep = 1.0 - w;
            for value in self.values.values_mut() {
                *value *= keep;
            }
            for (name, &rhs_val) in &rhs.values {
                if !rhs_val.is_finite() {
                    continue;
                }
                let delta = w * rhs_val;
                if let Some(slot) = self.values.get_mut(name) {
                    *slot += delta;
                } else {
                    self.values.insert(name.clone(), delta);
                }
            }
        }
    }

    /// Mask-aware variant of [`Self::blend_from`]: scales `weight` by the peak branch weight
    /// of `mask` (an all-zero or empty mask produces `0.0`, pruning the masked branch).
    pub fn blend_from_masked(
        &mut self,
        rhs: &CurveEvalTable,
        weight: f32,
        mask: Option<&[f32]>,
        additive: bool,
    ) {
        let mask_scale = match mask {
            Some(weights) => weights
                .iter()
                .copied()
                .filter(|v| v.is_finite())
                .fold(0.0_f32, f32::max)
                .clamp(0.0, 1.0),
            None => 1.0,
        };
        self.blend_from(rhs, weight * mask_scale, additive);
    }

    pub fn get(&self, name: &str) -> Option<f32> {
        self.values.get(name).copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, f32)> {
        self.values.iter().map(|(k, &v)| (k.as_str(), v))
    }

    pub fn snapshot(&self) -> BTreeMap<String, f32> {
        self.values.clone()
    }
}

/// Resolved per-actor curve outputs produced from `CurveEvalTable` + `GraphSource::curve_bindings`.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct CurveOutputs {
    pub parameters: Vec<(String, f32)>,
    pub ik_weights: Vec<(String, f32)>,
    pub morphs: BTreeMap<String, f32>,
    pub material_params: Vec<(Option<u32>, String, f32)>,
}

impl CurveOutputs {
    pub fn clear(&mut self) {
        self.parameters.clear();
        self.ik_weights.clear();
        self.morphs.clear();
        self.material_params.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.parameters.is_empty()
            && self.ik_weights.is_empty()
            && self.morphs.is_empty()
            && self.material_params.is_empty()
    }

    /// Evaluates every binding whose source curve is present in `table` via `v * scale + bias`.
    pub fn evaluate(table: &CurveEvalTable, bindings: &[CurveBinding]) -> Self {
        let mut out = Self::default();
        out.evaluate_into(table, bindings);
        out
    }

    /// Re-evaluates bindings in place, reusing existing allocations across frames.
    pub fn evaluate_into(&mut self, table: &CurveEvalTable, bindings: &[CurveBinding]) {
        self.clear();
        for binding in bindings {
            let Some(raw) = table.get(&binding.curve) else {
                continue;
            };
            let value = raw * binding.scale + binding.bias;
            if !value.is_finite() {
                continue;
            }
            match &binding.target {
                CurveTarget::Parameter { name } => {
                    self.parameters.push((name.clone(), value));
                }
                CurveTarget::IkWeight { name } => {
                    self.ik_weights.push((name.clone(), value));
                }
                CurveTarget::Morph { name } => {
                    self.morphs.insert(name.clone(), value);
                }
                CurveTarget::MaterialParam { param, slot } => {
                    self.material_params.push((*slot, param.clone(), value));
                }
            }
        }
    }
}

/// Per-actor runtime `DynamicMaterial` slots driven by animation `CurveOutputs`.
#[derive(Component, Clone, Debug, Default)]
pub struct AnimatedMaterials(pub BTreeMap<u32, DynamicMaterial>);

impl AnimatedMaterials {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_single(material: DynamicMaterial) -> Self {
        let mut map = BTreeMap::new();
        map.insert(0, material);
        Self(map)
    }

    pub fn insert(&mut self, slot: u32, material: DynamicMaterial) -> Option<DynamicMaterial> {
        self.0.insert(slot, material)
    }

    pub fn get(&self, slot: u32) -> Option<&DynamicMaterial> {
        self.0.get(&slot)
    }

    pub fn get_mut(&mut self, slot: u32) -> Option<&mut DynamicMaterial> {
        self.0.get_mut(&slot)
    }
}

/// Pushes resolved `CurveTarget::MaterialParam` values into each actor's `AnimatedMaterials`
/// inside `AssetStore` with zero shader compilation.
pub fn apply_curve_bindings(
    store: Res<AssetStore>,
    mut actors: Query<(&CurveOutputs, &mut AnimatedMaterials)>,
) {
    for (outputs, mut materials) in &mut actors {
        if outputs.material_params.is_empty() || materials.0.is_empty() {
            continue;
        }
        for (slot, param, value) in &outputs.material_params {
            if !value.is_finite() {
                continue;
            }
            match slot {
                Some(index) => {
                    if let Some(material) = materials.0.get_mut(index)
                        && let Err(err) =
                            material.set_param(&store, param.as_str(), ParamValue::F32(*value))
                    {
                        log::warn!("curve binding material param '{param}' failed: {err}");
                    }
                }
                None => {
                    for material in materials.0.values_mut() {
                        if let Err(err) =
                            material.set_param(&store, param.as_str(), ParamValue::F32(*value))
                        {
                            log::warn!("curve binding material param '{param}' failed: {err}");
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        animation::Curve,
        ecs::{EcsWorld, Schedule},
        fileloader::uid::{AssetUid, builtin_uids},
    };

    fn make_clip(name: &str, start: f32, end: f32, curves: Vec<(&str, Vec<[f32; 2]>)>) -> Clip {
        Clip {
            name: name.to_owned(),
            asset: AssetUid::deterministic("curve-binding-test", name),
            start,
            end,
            speed: 1.0,
            looping: true,
            markers: Vec::new(),
            events: Vec::new(),
            curves: curves
                .into_iter()
                .map(|(curve_name, keys)| Curve {
                    name: curve_name.to_owned(),
                    keys,
                })
                .collect(),
            motion: Vec::new(),
            motion_bone: None,
            sync_group: None,
            streaming: false,
        }
    }

    #[test]
    fn sample_clip_interpolates_clamps_and_skips_empty_curves() {
        let clip = make_clip(
            "run",
            1.0,
            3.0,
            vec![
                ("emissive", vec![[0.0, 0.2], [1.0, 1.0], [2.0, 0.0]]),
                ("const_only", vec![[0.5, 0.75]]),
                ("empty", vec![]),
            ],
        );
        let mut table = CurveEvalTable::new();
        table.set("stale", 99.0);

        // source_time = 1.5 -> local_time = 0.5 -> midpoint between 0.2 and 1.0 = 0.6.
        table.sample_clip(&clip, 1.5);
        assert_eq!(table.get("stale"), None);
        assert_eq!(table.get("empty"), None);
        assert!((table.get("emissive").unwrap() - 0.6).abs() < 1e-6);
        assert!((table.get("const_only").unwrap() - 0.75).abs() < 1e-6);

        // Clamp before first key and after last key.
        table.sample_clip(&clip, 0.5);
        assert!((table.get("emissive").unwrap() - 0.2).abs() < 1e-6);
        table.sample_clip(&clip, 5.0);
        assert!((table.get("emissive").unwrap() - 0.0).abs() < 1e-6);

        let keys: Vec<&str> = table.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec!["const_only", "emissive"]);
    }

    #[test]
    fn dag_curve_blending_override_attenuation_additive_and_zero_weight_pruning() {
        let clip_a = make_clip(
            "base_a",
            0.0,
            1.0,
            vec![("heel", vec![[0.0, 1.0]]), ("glow", vec![[0.0, 0.8]])],
        );
        let clip_b = make_clip(
            "override_b",
            0.0,
            1.0,
            vec![("glow", vec![[0.0, 0.2]]), ("spark", vec![[0.0, 1.0]])],
        );
        let clip_add = make_clip(
            "additive_c",
            0.0,
            1.0,
            vec![("glow", vec![[0.0, 0.4]]), ("recoil", vec![[0.0, 0.6]])],
        );
        let clip_pruned = make_clip(
            "pruned",
            0.0,
            1.0,
            vec![("should_not_exist", vec![[0.0, 5.0]])],
        );

        let mut base = CurveEvalTable::new();
        base.sample_clip(&clip_a, 0.0);

        let mut rhs = CurveEvalTable::new();
        rhs.sample_clip(&clip_b, 0.0);

        // Zero-weight branch skip: pruned curve must never appear and base stays intact.
        let mut pruned = CurveEvalTable::new();
        pruned.sample_clip(&clip_pruned, 0.0);
        base.blend_from(&pruned, 0.0, false);
        base.blend_from(&pruned, 0.0, true);
        base.blend_from(&pruned, f32::NAN, false);
        base.blend_from_masked(&pruned, 1.0, Some(&[0.0, 0.0]), false);
        assert_eq!(base.get("should_not_exist"), None);
        assert!((base.get("heel").unwrap() - 1.0).abs() < 1e-6);

        // Non-additive override at weight 0.4:
        // - `heel` (absent from rhs) is attenuated by (1 - 0.4) = 0.6
        // - `glow` becomes 0.6 * 0.8 + 0.4 * 0.2 = 0.56
        // - `spark` becomes 0.4 * 1.0 = 0.4
        let mut direct = base.clone();
        base.blend_from(&rhs, 0.4, false);
        direct.blend_clip(&clip_b, 0.0, 0.4, false);
        assert_eq!(base.snapshot(), direct.snapshot());
        assert!((base.get("heel").unwrap() - 0.6).abs() < 1e-6);
        assert!((base.get("glow").unwrap() - 0.56).abs() < 1e-6);
        assert!((base.get("spark").unwrap() - 0.4).abs() < 1e-6);

        // Additive layer at weight 0.5:
        // - `heel` unchanged (0.6)
        // - `glow` becomes 0.56 + 0.5 * 0.4 = 0.76
        // - `recoil` becomes 0.5 * 0.6 = 0.30
        let mut add = CurveEvalTable::new();
        add.sample_clip(&clip_add, 0.0);
        base.blend_from(&add, 0.5, true);
        direct.blend_clip(&clip_add, 0.0, 0.5, true);
        assert_eq!(base.snapshot(), direct.snapshot());
        assert!((base.get("heel").unwrap() - 0.6).abs() < 1e-6);
        assert!((base.get("glow").unwrap() - 0.76).abs() < 1e-6);
        assert!((base.get("recoil").unwrap() - 0.30).abs() < 1e-6);

        // Partial mask scales effective blend weight by peak mask weight (0.5 * 0.5 = 0.25).
        let mut masked_target = CurveEvalTable::new();
        masked_target.set("heel", 1.0);
        masked_target.blend_from_masked(&pruned, 0.5, Some(&[0.0, 0.5, 0.25]), false);
        assert!((masked_target.get("heel").unwrap() - 0.75).abs() < 1e-6);
        assert!((masked_target.get("should_not_exist").unwrap() - 1.25).abs() < 1e-6);
    }

    #[test]
    fn curve_outputs_evaluates_scale_bias_and_routes_all_target_kinds() {
        let mut table = CurveEvalTable::new();
        table.set("emissive_pulse", 0.5);
        table.set("ik_left_hand", 0.8);
        table.set("speed_boost", 0.25);
        table.set("blink", 0.9);

        let bindings = vec![
            CurveBinding {
                curve: "emissive_pulse".into(),
                target: CurveTarget::MaterialParam {
                    param: "emissive_strength".into(),
                    slot: Some(1),
                },
                scale: 2.0,
                bias: 0.25,
            },
            CurveBinding {
                curve: "ik_left_hand".into(),
                target: CurveTarget::IkWeight {
                    name: "LeftHand".into(),
                },
                scale: 1.0,
                bias: -0.1,
            },
            CurveBinding {
                curve: "speed_boost".into(),
                target: CurveTarget::Parameter {
                    name: "MoveScale".into(),
                },
                scale: 4.0,
                bias: 1.0,
            },
            CurveBinding {
                curve: "blink".into(),
                target: CurveTarget::Morph {
                    name: "EyeBlinkL".into(),
                },
                scale: 0.5,
                bias: 0.05,
            },
            CurveBinding {
                curve: "absent_pruned_curve".into(),
                target: CurveTarget::MaterialParam {
                    param: "should_skip".into(),
                    slot: None,
                },
                scale: 1.0,
                bias: 10.0,
            },
        ];

        let mut outputs = CurveOutputs::evaluate(&table, &bindings);
        assert_eq!(outputs.parameters.len(), 1);
        assert_eq!(outputs.parameters[0].0, "MoveScale");
        assert!((outputs.parameters[0].1 - 2.0).abs() < 1e-6);

        assert_eq!(outputs.ik_weights.len(), 1);
        assert_eq!(outputs.ik_weights[0].0, "LeftHand");
        assert!((outputs.ik_weights[0].1 - 0.7).abs() < 1e-6);

        assert!((outputs.morphs["EyeBlinkL"] - 0.5).abs() < 1e-6);

        assert_eq!(outputs.material_params.len(), 1);
        assert_eq!(outputs.material_params[0].0, Some(1));
        assert_eq!(outputs.material_params[0].1, "emissive_strength");
        assert!((outputs.material_params[0].2 - 1.25).abs() < 1e-6);

        // Re-evaluating with an empty table clears stale frame outputs.
        outputs.evaluate_into(&CurveEvalTable::new(), &bindings);
        assert!(outputs.is_empty());
    }

    #[test]
    fn apply_curve_bindings_updates_dynamic_materials_in_asset_store() {
        let store = AssetStore::default();
        let base_uid = builtin_uids::default_material();
        let mat0 = DynamicMaterial::from_asset(&store, base_uid).unwrap();
        let mat1 = DynamicMaterial::from_asset(&store, base_uid).unwrap();
        let handle0 = mat0.handle();
        let handle1 = mat1.handle();
        let key0 = mat0.material().effective_compile_key;
        let key1 = mat1.material().effective_compile_key;

        let mut materials = AnimatedMaterials::new();
        materials.insert(0, mat0);
        materials.insert(1, mat1);

        let mut table = CurveEvalTable::new();
        table.set("weapon_glow", 0.5);
        table.set("hit_flash", 0.75);

        let bindings = vec![
            CurveBinding {
                curve: "weapon_glow".into(),
                target: CurveTarget::MaterialParam {
                    param: "emissive_pulse".into(),
                    slot: Some(1),
                },
                scale: 2.0,
                bias: 0.25,
            },
            CurveBinding {
                curve: "hit_flash".into(),
                target: CurveTarget::MaterialParam {
                    param: "flash_amount".into(),
                    slot: None,
                },
                scale: 1.0,
                bias: 0.0,
            },
        ];
        let outputs = CurveOutputs::evaluate(&table, &bindings);

        let mut ecs = EcsWorld::new();
        ecs.insert_resource(store.clone());
        let entity = ecs.spawn((outputs, materials)).id();

        let mut schedule = Schedule::default();
        schedule.add_systems(apply_curve_bindings);
        schedule.run(&mut ecs);

        let (_, stored0) = store.get_material(handle0).unwrap();
        let (_, stored1) = store.get_material(handle1).unwrap();
        assert_eq!(stored0.effective_compile_key, key0);
        assert_eq!(stored1.effective_compile_key, key1);

        // Slot-targeted param updates only slot 1.
        assert_eq!(stored0.params.get("emissive_pulse"), None);
        assert_eq!(
            stored1.params.get("emissive_pulse"),
            Some(&ParamValue::F32(1.25))
        );

        // Wildcard (slot: None) param updates every bound material slot.
        assert_eq!(
            stored0.params.get("flash_amount"),
            Some(&ParamValue::F32(0.75))
        );
        assert_eq!(
            stored1.params.get("flash_amount"),
            Some(&ParamValue::F32(0.75))
        );

        // Component's own DynamicMaterial mirrors AssetStore state.
        let mats = ecs.get::<AnimatedMaterials>(entity).unwrap();
        assert_eq!(
            mats.get(1).unwrap().material().params.get("emissive_pulse"),
            Some(&ParamValue::F32(1.25))
        );
    }
}
