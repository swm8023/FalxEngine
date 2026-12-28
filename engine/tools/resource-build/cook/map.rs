//! Adapter for existing single-geometry assets. Once projected, retain only
//! bounds, slot identities and defaults. A logical model importer may instead
//! pass resolved inputs straight to partition::build_map.
use super::*;
use falx_runtime::{
    fileloader::{ecs_asset::Document, world_format::cell_codec::*},
    foundation::ensure,
    scene::components::{LodSpec, MeshRendererSpec},
};

pub fn project_geometry(
    uid: AssetUid,
    version: String,
    asset: CookedAsset,
) -> Result<ModelTableEntry> {
    let CookedAsset::Mesh(mesh) = asset else {
        return Err(Error(format!("{uid}: expected geometry")));
    };
    let mut slots = BTreeMap::new();
    let mut segments = Vec::new();
    for (n, sub) in mesh.submeshes.into_iter().enumerate() {
        let id = if sub.slot_id.is_empty() {
            format!("legacy/{uid}/{n}")
        } else {
            sub.slot_id
        };
        if let Some(old) = slots.insert(id.clone(), sub.default_material) {
            ensure(
                old == sub.default_material,
                &format!("{uid}: conflicting defaults for {id}"),
            )?;
        }
        segments.push(id);
    }
    Ok(ModelTableEntry {
        uid,
        version,
        bounds: (mesh.aabb_min, mesh.aabb_max),
        slots,
        tiers: vec![GeometryRef {
            geometry: uid,
            segments,
            exceptions: BTreeMap::new(),
        }],
    })
}

/// Input must already have passed Document::normalize, including legacy inline LOD migration.
/// Positional assignments (including empty slots) stay on the original component row.
pub fn resolve_inputs(
    doc: &Document,
    mut load: impl FnMut(AssetUid) -> Result<ModelTableEntry>,
) -> Result<BTreeMap<u32, ResolvedInput>> {
    let mut projections = BTreeMap::new();
    let mut result = BTreeMap::new();
    for row in &doc.entities {
        let renderer = row.read::<MeshRendererSpec>()?.filter(|m| !m.mesh.is_nil());
        let lod = row.read::<LodSpec>()?;
        if renderer.is_none() && lod.is_none() {
            continue;
        }
        let mut resolved = ResolvedInput {
            model: None,
            overrides: vec![],
            range: lod.as_ref().map(|l| l.lod_range),
            multiplier: 1.,
            rule: lod.as_ref().map(|l| RuleTableEntry {
                metric: l.metric,
                entry: l.entry_lod,
                hysteresis: l.hysteresis_ratio,
                preload: l.preload_margin_ratio,
                // The legacy last tier has its own terminal threshold in the Lod record.
                thresholds: l
                    .levels
                    .iter()
                    .take(l.levels.len().saturating_sub(1))
                    .map(|t| t.threshold)
                    .collect(),
            }),
        };
        if let Some(renderer) = renderer {
            let count = lod.as_ref().map_or(1, |l| l.levels.len().max(1));
            let mut model = ModelTableEntry {
                uid: renderer.mesh,
                version: String::new(),
                bounds: ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]),
                slots: BTreeMap::new(),
                tiers: vec![],
            };
            let mut versions = Vec::new();
            for level in 0..count {
                let uid = renderer.mesh_for_lod(level).ok_or_else(|| {
                    Error(format!(
                        "{} entity {} LOD {level}: missing mesh",
                        doc.uid, row.id
                    ))
                })?;
                if let std::collections::btree_map::Entry::Vacant(slot) = projections.entry(uid) {
                    slot.insert(load(uid).map_err(|e| {
                        Error(format!("{} entity {} LOD {level}: {e}", doc.uid, row.id))
                    })?);
                }
                let item = &projections[&uid];
                ensure(
                    item.uid == uid && item.tiers.len() == 1,
                    "expected single geometry projection",
                )?;
                versions.push((uid, item.version.clone()));
                for i in 0..3 {
                    model.bounds.0[i] = model.bounds.0[i].min(item.bounds.0[i]);
                    model.bounds.1[i] = model.bounds.1[i].max(item.bounds.1[i]);
                }
                let mut tier = item.tiers[0].clone();
                for (slot, mat) in &item.slots {
                    let default = model.slots.entry(slot.clone()).or_insert(*mat);
                    if *default != *mat {
                        if let Some(mat) = mat {
                            tier.exceptions.insert(slot.clone(), *mat);
                        } else {
                            // Absence of a legacy default must not inherit a different tier's material.
                            let unique = format!("legacy/{uid}/{slot}");
                            for segment in &mut tier.segments {
                                if segment == slot {
                                    segment.clone_from(&unique);
                                }
                            }
                            model.slots.insert(unique, None);
                        }
                    }
                }
                model.tiers.push(tier);
            }
            model.version =
                digest(&serde_json::to_vec(&versions).map_err(|e| Error(e.to_string()))?);
            resolved.model = Some(model);
            resolved.overrides = renderer.material_overrides;
        }
        result.insert(row.id, resolved);
    }
    Ok(result)
}

/// Encode typed map objects for a package writer. The optional hierarchy is an
/// independent sidecar (not a CookedAsset). The caller must also package the
/// resource closure from BuiltMap::dependencies and publish the boot index last.
pub fn package_inputs(
    map: &mut crate::partition::BuiltMap,
) -> Result<Vec<falx_runtime::fileloader::mount::PakV3Input>> {
    use falx_runtime::fileloader::mount::PakV3Input;
    let mut files = Vec::with_capacity(map.cells.len() + 1);
    for (uid, raw) in std::mem::take(&mut map.cells) {
        let build = map
            .reuse
            .get(&uid)
            .ok_or_else(|| Error(format!("unknown package Cell {uid}")))?;
        ensure(
            map.entry.hashes.get(&uid) == Some(&digest(&raw)),
            "package Cell hash mismatch",
        )?;
        files.push(PakV3Input {
            uid,
            kind: ResourceKind::Cell,
            payload: compress_fcook_bytes(raw)?,
            dependencies: build.resources.clone(),
        });
    }
    ensure(
        files.len() == map.entry.manifest.sections.len() + 1,
        "export requires a full map",
    )?;
    files.push(PakV3Input {
        uid: crate::partition::world_manifest_uid_for_scene(map.entry.manifest.world_uid),
        kind: ResourceKind::WorldManifest,
        payload: compress_fcook_bytes(map.entry.encode()?)?,
        dependencies: map.entry.manifest.dependencies(),
    });
    Ok(files)
}
