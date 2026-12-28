//! Lightweight model authoring data. Resolving a draw never accesses AssetStore or IO.
use super::{LodMetric, LodSpec, MaterialOverride, MeshRendererSpec, SlotId};
use crate::{
    fileloader::{
        cooked::{GeometryInfo, MAX_SUBMESHES, MaterialSlot},
        ecs_asset::Record,
        uid::AssetUid,
    },
    foundation::{Error, Result},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshDefinition {
    pub uid: AssetUid,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
    pub slots: Vec<MaterialSlot>,
    pub levels: Vec<MeshLevel>,
    pub lod: MeshLodDefaults,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshLodDefaults {
    /// None preserves unlimited legacy scenes without a Lod component.
    pub lod_range: Option<f32>,
    pub metric: LodMetric,
    pub hysteresis_ratio: f32,
    pub preload_margin_ratio: f32,
    pub entry_lod: u8,
    pub thresholds: Vec<f32>,
}

impl MeshLodDefaults {
    pub fn from_lod(input: Option<&LodSpec>) -> Self {
        let defaults = LodSpec::default();
        let lod = input.unwrap_or(&defaults);
        Self {
            lod_range: input.map(|v| v.lod_range),
            metric: lod.metric,
            hysteresis_ratio: lod.hysteresis_ratio,
            preload_margin_ratio: lod.preload_margin_ratio,
            entry_lod: lod.entry_lod,
            thresholds: lod.levels.iter().map(|item| item.threshold).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshLevel {
    pub geometry: AssetUid,
    /// Draw order, including repeated slots.
    pub ranges: Vec<SlotId>,
    /// An explicit None here requests fallback even when the shared slot has a default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<MaterialSlot>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaterialSource {
    GameplayLod,
    Gameplay,
    InstanceLod,
    Instance,
    Positional,
    ModelLod,
    Model,
    Fallback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveRange {
    pub slot: SlotId,
    pub material: Option<AssetUid>,
    pub source: MaterialSource,
}

/// A candidate for binding, never the currently committed draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeshDraw {
    pub geometry: AssetUid,
    pub ranges: Vec<EffectiveRange>,
}

fn invalid(file: &str, entity: u32, lod: usize, field: impl std::fmt::Display) -> Error {
    Error(format!(
        "{file}: entity {entity} LOD {lod} falx.mesh_renderer.{field}"
    ))
}

impl MeshDefinition {
    /// Normalize on a private record. The metadata lookup is only needed by legacy import.
    pub fn from_record<'a>(
        file: &str,
        row: &Record,
        lookup: impl Fn(AssetUid) -> Option<&'a GeometryInfo>,
    ) -> Result<(Self, MeshRendererSpec)> {
        let mut source = row.clone();
        let (spec, lod) = (|| -> Result<_> {
            source.normalize_lod_meshes()?;
            Ok((
                source.require::<MeshRendererSpec>()?,
                source.read::<LodSpec>()?,
            ))
        })()
        .map_err(|e| {
            Error(format!(
                "{file}: entity {} falx.mesh_renderer / falx.lod: {e}",
                row.id
            ))
        })?;
        Ok((
            Self::from_renderer(file, row.id, &spec, lod.as_ref(), lookup)?,
            spec,
        ))
    }

    /// Legacy scenes use the base mesh UID. Include the effective legacy tier list and
    /// defaults in the descriptor version when the same base appears in multiple sets.
    pub fn from_renderer<'a>(
        file: &str,
        entity: u32,
        spec: &MeshRendererSpec,
        lod: Option<&LodSpec>,
        lookup: impl Fn(AssetUid) -> Option<&'a GeometryInfo>,
    ) -> Result<Self> {
        if let Some(lod) = lod
            && lod
                .levels
                .iter()
                .any(|v| !v.mesh.is_nil() || !v.materials.is_empty())
        {
            let mut row = Record::new(entity);
            row.put(spec.clone());
            row.put(lod.clone());
            return Self::from_record(file, &row, lookup).map(|(model, _)| model);
        }
        let mut model = Self {
            uid: spec.mesh,
            aabb_min: [f32::INFINITY; 3],
            aabb_max: [f32::NEG_INFINITY; 3],
            slots: Vec::new(),
            levels: Vec::new(),
            lod: MeshLodDefaults::from_lod(lod),
        };
        let count = (spec.lod_meshes.len() + 1).max(model.lod.thresholds.len());
        if count > 256 {
            return Err(invalid(file, entity, 256, "lod_meshes exceeds 256 tiers"));
        }
        let mut shared = BTreeMap::new();
        for i in 0..count {
            let err = |field: &str| invalid(file, entity, i, field);
            let geometry = spec.mesh_for_lod(i).ok_or_else(|| err("mesh is nil"))?;
            let info = lookup(geometry)
                .ok_or_else(|| err(&format!("mesh {geometry} missing metadata")))?;
            for axis in 0..3 {
                let (min, max) = (info.aabb_min[axis], info.aabb_max[axis]);
                if !min.is_finite() || !max.is_finite() || min > max {
                    return Err(err("invalid bounds"));
                }
                model.aabb_min[axis] = model.aabb_min[axis].min(min);
                model.aabb_max[axis] = model.aabb_max[axis].max(max);
            }
            let mut level = MeshLevel {
                geometry,
                ranges: Vec::new(),
                exceptions: Vec::new(),
            };
            let mut seen = BTreeMap::new();
            for (j, range) in info.ranges.iter().enumerate() {
                let mut slot = range.clone();
                // Anonymous legacy ranges have positional identity only. Never share
                // them across distinct geometry UIDs or with explicit names.
                if slot.id.is_empty() {
                    slot.id = format!("@legacy/{geometry}/{j}");
                } else if slot.id.starts_with("@legacy/") {
                    return Err(err(&format!("ranges[{j}] reserved slot ID")));
                }
                level.ranges.push(slot.id.clone());
                if let Some(previous) = seen.insert(slot.id.clone(), slot.default_material) {
                    if previous != slot.default_material {
                        return Err(err(&format!(
                            "ranges[{j}] conflicting defaults for {}",
                            slot.id
                        )));
                    }
                    continue;
                }
                if let Some(default) = shared.get(&slot.id) {
                    if *default != slot.default_material {
                        level.exceptions.push(slot);
                    }
                } else {
                    shared.insert(slot.id.clone(), slot.default_material);
                    model.slots.push(slot);
                }
            }
            model.levels.push(level);
        }
        model.validate(file, entity)?;
        model.validate_renderer(file, entity, spec)?;
        Ok(model)
    }

    pub fn validate(&self, file: &str, entity: u32) -> Result<()> {
        let err = |field: &str| invalid(file, entity, 0, field);
        if self.uid.is_nil() || self.levels.is_empty() || self.levels.len() > 256 {
            return Err(err("invalid mesh or levels"));
        }
        if self
            .aabb_min
            .into_iter()
            .zip(self.aabb_max)
            .any(|(a, b)| !a.is_finite() || !b.is_finite() || a > b)
        {
            return Err(err("invalid bounds"));
        }
        let lod = &self.lod;
        if lod.lod_range.is_some_and(|v| !v.is_finite() || v <= 0.)
            || !(0.0..=1.0).contains(&lod.hysteresis_ratio)
            || !(0.0..=2.0).contains(&lod.preload_margin_ratio)
            || lod.entry_lod as usize >= self.levels.len()
            || (!lod.thresholds.is_empty() && lod.thresholds.len() != self.levels.len())
        {
            return Err(err("invalid lod defaults"));
        }
        for (i, t) in lod.thresholds.iter().enumerate() {
            if !t.is_finite() || *t < 0. {
                return Err(invalid(file, entity, i, "lod.threshold"));
            }
        }
        let mut ids = BTreeSet::new();
        for (j, slot) in self.slots.iter().enumerate() {
            if !ids.insert(&slot.id)
                || slot.id.trim().is_empty()
                || slot.id.len() > 256
                || slot.default_material.is_some_and(|v| v.is_nil())
            {
                return Err(err(&format!("invalid or duplicate slots[{j}]")));
            }
        }
        for (i, level) in self.levels.iter().enumerate() {
            let err = |field: &str| invalid(file, entity, i, field);
            if level.geometry.is_nil()
                || level.ranges.is_empty()
                || level.ranges.len() > MAX_SUBMESHES
            {
                return Err(err("invalid geometry or ranges"));
            }
            for (j, id) in level.ranges.iter().enumerate() {
                if !ids.contains(id) {
                    return Err(err(&format!("ranges[{j}] unknown slot {id}")));
                }
            }
            let mut exceptions = BTreeSet::new();
            for (j, slot) in level.exceptions.iter().enumerate() {
                if !level.ranges.contains(&slot.id)
                    || !exceptions.insert(&slot.id)
                    || slot.default_material.is_some_and(|v| v.is_nil())
                {
                    return Err(err(&format!("invalid exceptions[{j}] for {}", slot.id)));
                }
            }
        }
        Ok(())
    }

    pub fn validate_renderer(
        &self,
        file: &str,
        entity: u32,
        spec: &MeshRendererSpec,
    ) -> Result<()> {
        spec.validate().map_err(|e| invalid(file, entity, 0, e))?;
        if spec.mesh != self.uid || spec.lod_meshes.len() >= self.levels.len() {
            return Err(invalid(file, entity, 0, "mesh or lod_meshes mismatch"));
        }
        for (i, level) in self.levels.iter().enumerate() {
            if !spec.lod_meshes.is_empty() && spec.mesh_for_lod(i) != Some(level.geometry) {
                return Err(invalid(file, entity, i, "lod_meshes geometry mismatch"));
            }
            let mut seen = BTreeMap::new();
            for (j, value) in spec.materials_for_lod(i).iter().enumerate() {
                let Some(id) = level.ranges.get(j) else {
                    return Err(invalid(
                        file,
                        entity,
                        i,
                        format!("materials[{j}] out of range"),
                    ));
                };
                if seen.insert(id, value).is_some_and(|prev| prev != value) {
                    return Err(invalid(
                        file,
                        entity,
                        i,
                        format!("materials[{j}] conflicting assignments for {id}"),
                    ));
                }
            }
        }
        for (j, item) in spec.material_overrides.iter().enumerate() {
            let valid = match item.lod {
                Some(i) => self
                    .levels
                    .get(i as usize)
                    .is_some_and(|level| level.ranges.contains(&item.slot)),
                None => self.slots.iter().any(|s| s.id == item.slot),
            };
            if !valid {
                return Err(invalid(
                    file,
                    entity,
                    item.lod.unwrap_or(0) as usize,
                    format!("material_overrides[{j}] unknown slot {}", item.slot),
                ));
            }
        }
        Ok(())
    }

    /// Explicit conversion for a save to a new model UID. The old scene stays
    /// untouched. Named overrides keep precedence over legacy positional values.
    pub fn logical_renderer(
        &self,
        file: &str,
        entity: u32,
        legacy: &MeshRendererSpec,
        uid: AssetUid,
    ) -> Result<MeshRendererSpec> {
        self.validate_renderer(file, entity, legacy)?;
        if uid.is_nil() {
            return Err(invalid(file, entity, 0, "mesh is nil"));
        }
        let mut spec = legacy.clone();
        spec.mesh = uid;
        spec.lod_meshes.clear();
        spec.materials.clear();
        for (i, level) in self.levels.iter().enumerate() {
            let positions = legacy.materials_for_lod(i);
            for (j, slot) in level.ranges.iter().enumerate() {
                if let Some(value) = positions.get(j).copied().flatten().filter(|v| !v.is_nil())
                    && MaterialOverride::assignment(&legacy.material_overrides, slot, i as u8)
                        .is_none()
                {
                    if level
                        .ranges
                        .iter()
                        .enumerate()
                        .any(|(k, id)| id == slot && positions.get(k) != Some(&Some(value)))
                    {
                        return Err(invalid(
                            file,
                            entity,
                            i,
                            format!("materials[{j}] ambiguous shared slot {slot}"),
                        ));
                    }
                    spec.set_material(slot, Some(i as u8), Some(value));
                }
            }
        }
        Ok(spec)
    }

    pub fn resolve(
        &self,
        lod: u8,
        spec: &MeshRendererSpec,
        gameplay: &[MaterialOverride],
    ) -> Result<MeshDraw> {
        self.validate_renderer("renderer", 0, spec)?;
        self.draw(
            lod,
            spec.materials_for_lod(lod as usize),
            &spec.material_overrides,
            gameplay,
        )
    }

    pub(crate) fn draw(
        &self,
        lod: u8,
        positional: &[Option<AssetUid>],
        instance: &[MaterialOverride],
        gameplay: &[MaterialOverride],
    ) -> Result<MeshDraw> {
        use MaterialSource::*;
        let level = self
            .levels
            .get(lod as usize)
            .ok_or_else(|| Error(format!("LOD {lod} out of range")))?;
        let mut ranges = Vec::with_capacity(level.ranges.len());
        for (j, id) in level.ranges.iter().enumerate() {
            let (material, source) =
                if let Some(v) = MaterialOverride::assignment(gameplay, id, lod) {
                    (
                        Some(v.material),
                        if v.lod.is_some() {
                            GameplayLod
                        } else {
                            Gameplay
                        },
                    )
                } else if let Some(v) = MaterialOverride::assignment(instance, id, lod) {
                    (
                        Some(v.material),
                        if v.lod.is_some() {
                            InstanceLod
                        } else {
                            Instance
                        },
                    )
                } else if let Some(v) = positional.get(j).copied().flatten().filter(|v| !v.is_nil())
                {
                    (Some(v), Positional)
                } else if let Some(slot) = level.exceptions.iter().find(|s| s.id == *id) {
                    (slot.default_material, ModelLod)
                } else {
                    let slot =
                        self.slots.iter().find(|s| s.id == *id).ok_or_else(|| {
                            Error(format!("LOD {lod} ranges[{j}] unknown slot {id}"))
                        })?;
                    (slot.default_material, Model)
                };
            ranges.push(EffectiveRange {
                slot: id.clone(),
                material,
                source: if material.is_none() { Fallback } else { source },
            });
        }
        Ok(MeshDraw {
            geometry: level.geometry,
            ranges,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fileloader::cooked::MeshAsset;
    use crate::scene::assets::fallback_plane_mesh;
    use serde_json::json;

    pub fn uid(key: &str) -> AssetUid {
        AssetUid::deterministic("tower", key)
    }

    pub fn tower() -> (MeshDefinition, MeshRendererSpec) {
        let mut row = Record::new(42);
        row.put(
            serde_json::from_value::<LodSpec>(json!({
                "lod_range":300., "levels":[
                    {"mesh":uid("G0"),"threshold":30,"materials":["","",""]},
                    {"mesh":uid("G1"),"threshold":80,"materials":["",""]},
                    {"mesh":uid("G2"),"threshold":160,"materials":[""]},
                    {"mesh":uid("G3"),"threshold":300,"materials":[""]}
                ]
            }))
            .unwrap(),
        );
        let original = row.components.clone();
        let geometries = [
            vec!["10", "20", "10"],
            vec!["20", "10"],
            vec!["10"],
            vec!["10"],
        ]
        .into_iter()
        .enumerate()
        .map(|(i, slots)| {
            let mut mesh = fallback_plane_mesh();
            let part = mesh.submeshes[0].clone();
            mesh.submeshes = slots
                .iter()
                .map(|slot| {
                    let material = match (*slot, i) {
                        ("10", _) => "stone",
                        ("20", 1) => "frost",
                        _ => "glass",
                    };
                    crate::fileloader::cooked::SubMesh {
                        slot_id: slot.to_string(),
                        default_material: Some(uid(material)),
                        ..part.clone()
                    }
                })
                .collect();
            MeshAsset::decode(&mesh.encode().unwrap())
                .unwrap()
                .geometry_info()
        })
        .collect::<Vec<_>>();
        let lookup = |id| {
            (0..4)
                .find(|i| uid(&format!("G{i}")) == id)
                .map(|i| &geometries[i])
        };
        let result = MeshDefinition::from_record("city.scene", &row, lookup).unwrap();
        assert_eq!(original, row.components);
        row.normalize_lod_meshes().unwrap();
        let saved = serde_json::to_vec(&row).unwrap();
        let reopened = serde_json::from_slice(&saved).unwrap();
        assert_eq!(
            MeshDefinition::from_record("city.scene", &reopened, lookup).unwrap(),
            result
        );
        result
    }

    #[test]
    fn tower_roundtrip_and_precedence() {
        use MaterialSource::*;
        let (def, mut spec) = tower();
        let reopened: MeshDefinition =
            serde_json::from_slice(&serde_json::to_vec(&def).unwrap()).unwrap();
        assert_eq!(def, reopened);
        assert_eq!(def.lod.thresholds, [30., 80., 160., 300.]);
        assert_eq!(def.slots.len(), 2);
        spec.set_material("10", None, Some(uid("gold")));
        for (i, expected) in [
            vec!["10", "20", "10"],
            vec!["20", "10"],
            vec!["10"],
            vec!["10"],
        ]
        .iter()
        .enumerate()
        {
            let draw = reopened.resolve(i as u8, &spec, &[]).unwrap();
            assert_eq!(draw.geometry, uid(&format!("G{i}")));
            assert_eq!(
                &draw
                    .ranges
                    .iter()
                    .map(|s| s.slot.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(spec.materials_for_lod(i), vec![None; expected.len()]);
            for r in draw.ranges {
                let (name, source) = match (r.slot.as_str(), i) {
                    ("10", _) => ("gold", Instance),
                    ("20", 1) => ("frost", ModelLod),
                    _ => ("glass", Model),
                };
                assert_eq!((r.material, r.source), (Some(uid(name)), source));
            }
            let mut invalid = def.clone();
            invalid.levels[i].ranges[0] = "missing".into();
            let err = invalid.validate("city.scene", 42).unwrap_err().0;
            for part in ["city.scene", "entity 42", &format!("LOD {i}"), "ranges[0]"] {
                assert!(err.contains(part), "{err}");
            }
        }
        spec.set_material("10", Some(1), Some(uid("silver")));
        let check = |spec: &MeshRendererSpec, game: &[MaterialOverride]| {
            def.resolve(1, spec, game).unwrap().ranges[1].source
        };
        assert_eq!(check(&spec, &[]), InstanceLod);
        let mut game = vec![MaterialOverride {
            slot: "10".into(),
            material: uid("play"),
            lod: None,
        }];
        assert_eq!(check(&spec, &game), Gameplay);
        game.push(MaterialOverride {
            lod: Some(1),
            ..game[0].clone()
        });
        assert_eq!(check(&spec, &game), GameplayLod);
        spec.set_material("10", Some(1), None);
        spec.set_material("10", None, None);
        assert_eq!(check(&spec, &[]), Model);
        assert_eq!(
            def.resolve(1, &spec, &[]).unwrap().ranges[1].material,
            Some(uid("stone"))
        );
        assert!(def.resolve(4, &spec, &[]).is_err());
        spec.materials = vec![None, Some(uid("paint")), None];
        let logical = def
            .logical_renderer("city.scene", 42, &spec, def.uid)
            .unwrap();
        let mut reordered = def.clone();
        reordered.levels[0].ranges.swap(0, 1);
        assert_eq!(
            reordered.resolve(0, &logical, &[]).unwrap().ranges[0].material,
            Some(uid("paint"))
        );
        for i in 0..4 {
            let mut bad = spec.clone();
            bad.set_material("missing", Some(i), Some(uid("paint")));
            let msg = def.validate_renderer("city.scene", 42, &bad).unwrap_err().0;
            assert!(msg.contains(&format!("LOD {i}")) && msg.contains("material_overrides[0]"));
            bad.material_overrides.clear();
            if i == 0 {
                bad.materials.push(None);
            } else if let super::super::LodMeshRef::Positional { materials, .. } =
                &mut bad.lod_meshes[i as usize - 1]
            {
                materials.push(None);
            }
            assert!(
                def.validate_renderer("city.scene", 42, &bad)
                    .unwrap_err()
                    .0
                    .contains("out of range")
            );
        }
        spec.materials = vec![Some(uid("paint")), None, Some(uid("other"))];
        assert!(
            def.validate_renderer("city.scene", 42, &spec)
                .unwrap_err()
                .0
                .contains("materials[2]")
        );
    }

    #[test]
    fn single_legacy_anonymous_ranges_keep_holes() {
        let mut mesh = fallback_plane_mesh();
        mesh.submeshes[0].slot_id.clear();
        mesh.submeshes[0].default_material = None;
        mesh.submeshes.push(mesh.submeshes[0].clone());
        let info = mesh.geometry_info();
        let spec = serde_json::from_value::<MeshRendererSpec>(
            json!({"mesh":uid("G0"),"materials":["",uid("paint")]}),
        )
        .unwrap();
        let def =
            MeshDefinition::from_renderer("old.scene", 7, &spec, None, |_| Some(&info)).unwrap();
        let draw = def.resolve(0, &spec, &[]).unwrap();
        assert_eq!(draw.ranges[0].source, MaterialSource::Fallback);
        assert_eq!(draw.ranges[1].material, Some(uid("paint")));
        assert_eq!(draw.ranges[1].source, MaterialSource::Positional);
    }
}
