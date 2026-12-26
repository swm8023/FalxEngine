//! Spatial bucketing and manual `Section Box` packing into `Persistent Section 0` + `FLXSEC01`.

use super::collect::{CollectedUnit, ManualBoxConfig, PartitionDomain};
use crate::registry::AssetRegistry;
use falx_runtime::{
    fileloader::{
        cooked::LightKind,
        ecs_asset::Record,
        uid::{AssetUid, ResourceKind},
        world_format::{
            DataLayerDef, SectionAsset, SectionAssetSummary, SectionBoxDesc, SectionId,
            WorldPartitionSettings,
        },
    },
    foundation::{Error, Result, Transform},
    scene::{
        components::{DataLayersSpec, Hierarchy, LightSpec, LodSpec, Pose},
        streaming::partition_math::{
            cell_coord_for_position, select_bucket_index, tightened_ranges,
        },
    },
};
use std::collections::{BTreeMap, BTreeSet};

pub struct BucketedSections {
    pub data_layers: Vec<DataLayerDef>,
    pub layer_name_to_id: BTreeMap<String, u16>,
    pub persistent_section: SectionAsset,
    pub persistent_uid: AssetUid,
    pub section_descs: Vec<SectionBoxDesc>,
    pub sections: BTreeMap<AssetUid, SectionAsset>,
}

fn compute_unit_aabb_and_range(
    unit: &CollectedUnit,
    default_range: f32,
) -> Result<([f32; 3], [f32; 3], f32)> {
    let mut aabb_min = [f32::INFINITY; 3];
    let mut aabb_max = [f32::NEG_INFINITY; 3];
    let mut lod_range = 0.0_f32;
    let mut local_light_range = 0.0_f32;

    for rec in &unit.records {
        if let Some(pose) = rec.read::<Pose>()? {
            let ext = [
                pose.scale[0].abs().max(0.5),
                pose.scale[1].abs().max(0.5),
                pose.scale[2].abs().max(0.5),
            ];
            for i in 0..3 {
                aabb_min[i] = aabb_min[i].min(pose.translation[i] - ext[i]);
                aabb_max[i] = aabb_max[i].max(pose.translation[i] + ext[i]);
            }
        }
        if let Some(lod) = rec.read::<LodSpec>()? {
            lod_range = lod_range.max(lod.lod_range);
            if let Some((c, r)) = lod.bounds_override {
                for i in 0..3 {
                    aabb_min[i] = aabb_min[i].min(c[i] - r);
                    aabb_max[i] = aabb_max[i].max(c[i] + r);
                }
            }
        }
        if let Some(light) = rec.read::<LightSpec>()?
            && light.kind != LightKind::Directional
        {
            local_light_range = local_light_range.max(light.range);
        }
    }

    if !aabb_min[0].is_finite() {
        aabb_min = [-1.0; 3];
        aabb_max = [1.0; 3];
    }

    let range = if lod_range > 0.0 {
        lod_range
    } else if local_light_range > 0.0 {
        local_light_range
    } else {
        default_range
    };
    Ok((aabb_min, aabb_max, range))
}

fn collect_unit_layers(unit: &CollectedUnit) -> Result<BTreeSet<String>> {
    let mut set = unit.inherited_layers.clone();
    for rec in &unit.records {
        if let Some(dl) = rec.read::<DataLayersSpec>()? {
            for name in dl.layers {
                if !name.trim().is_empty() {
                    set.insert(name);
                }
            }
        }
    }
    Ok(set)
}

/// Remaps records from one or more `CollectedUnit`s into dense `1..=N` section entity IDs,
/// preserving cross-entity references between sibling units originating from the same document instance.
fn remap_units_into_records(units: &[CollectedUnit]) -> Result<Vec<Record>> {
    let mut by_instance: BTreeMap<u32, BTreeMap<u32, u32>> = BTreeMap::new();
    let mut next_id = 1u32;
    for unit in units {
        let map = by_instance.entry(unit.source_instance).or_default();
        for rec in &unit.records {
            if let std::collections::btree_map::Entry::Vacant(e) = map.entry(rec.id) {
                e.insert(next_id);
                next_id = next_id
                    .checked_add(1)
                    .ok_or_else(|| Error("section entity id overflow".into()))?;
            }
        }
    }

    let mut out = Vec::new();
    let mut root_order = 0u32;
    for unit in units {
        let id_map = &by_instance[&unit.source_instance];
        for rec in &unit.records {
            let mut cloned = rec.clone();
            cloned.remap(id_map);
            let mut h = cloned.require::<Hierarchy>()?;
            if h.parent.is_none() {
                h.order = root_order;
                root_order += 1;
                cloned.put(h);
            }
            out.push(cloned);
        }
    }
    Ok(out)
}

fn build_section_asset_summary(
    records: &[Record],
    registry: &AssetRegistry,
) -> (Vec<SectionAssetSummary>, u64) {
    let mut uids = BTreeSet::new();
    for rec in records {
        uids.extend(rec.all_package_dependencies());
    }
    let mut summary = Vec::with_capacity(uids.len());
    let mut est_gpu = 0u64;
    for uid in uids {
        let (kind, est) = if let Some(rec) = registry.get(uid) {
            let bytes = match rec.kind {
                ResourceKind::Mesh => 64 * 1024,
                ResourceKind::Texture => 256 * 1024,
                ResourceKind::Ibl => 512 * 1024,
                ResourceKind::Material => 1024,
                _ => 4096,
            };
            (rec.kind, bytes)
        } else {
            (ResourceKind::Mesh, 64 * 1024)
        };
        if matches!(
            kind,
            ResourceKind::Mesh
                | ResourceKind::Texture
                | ResourceKind::Ibl
                | ResourceKind::Material
        ) {
            est_gpu = est_gpu.saturating_add(est);
        }
        summary.push(SectionAssetSummary {
            uid,
            kind,
            estimated_bytes: est,
        });
    }
    (summary, est_gpu)
}

/// Packs collected units into `Persistent Section 0`, dedicated `Manual` `SectionBoxDesc`s,
/// and auto-partitioned numeric distance bucket `SectionBoxDesc`s.
pub fn bucket_units_into_sections(
    world_uid: AssetUid,
    world_name: &str,
    settings: &WorldPartitionSettings,
    units: Vec<CollectedUnit>,
    registry: &AssetRegistry,
) -> Result<BucketedSections> {
    let mut data_layers: Vec<DataLayerDef> = settings.data_layers.clone();
    let mut layer_name_to_id: BTreeMap<String, u16> = BTreeMap::new();
    let mut next_layer_id = 1u16;
    for dl in &data_layers {
        layer_name_to_id.insert(dl.name.clone(), dl.id);
        next_layer_id = next_layer_id.max(dl.id.saturating_add(1));
    }
    let mut ensure_layer = |name: &str| -> u16 {
        if let Some(&id) = layer_name_to_id.get(name) {
            return id;
        }
        let id = next_layer_id;
        next_layer_id = next_layer_id.saturating_add(1);
        layer_name_to_id.insert(name.to_owned(), id);
        data_layers.push(DataLayerDef {
            id,
            name: name.to_owned(),
            default_active: true,
        });
        id
    };

    let mut persistent_units: Vec<CollectedUnit> = Vec::new();

    struct ManualAcc {
        config: ManualBoxConfig,
        units: Vec<CollectedUnit>,
        aabb_min: [f32; 3],
        aabb_max: [f32; 3],
        actual_max_range: f32,
        layer_ids: BTreeSet<u16>,
    }
    let mut manual_boxes: BTreeMap<u32, ManualAcc> = BTreeMap::new();

    // Key: (bucket_index, cell_coord, sorted_layer_ids, always_loaded)
    type AutoCellKey = (usize, [i32; 3], Vec<u16>, bool);
    struct AutoAcc {
        units: Vec<CollectedUnit>,
        aabb_min: [f32; 3],
        aabb_max: [f32; 3],
        actual_max_range: f32,
    }
    let mut auto_cells: BTreeMap<AutoCellKey, AutoAcc> = BTreeMap::new();

    for unit in units {
        match &unit.domain {
            PartitionDomain::Persistent => {
                persistent_units.push(unit);
            }
            PartitionDomain::ManualBox(cfg) => {
                let (umin, umax, range) =
                    compute_unit_aabb_and_range(&unit, settings.default_entity_range)?;
                let layer_names = collect_unit_layers(&unit)?;
                let entry = manual_boxes.entry(cfg.box_id).or_insert_with(|| ManualAcc {
                    config: cfg.clone(),
                    units: Vec::new(),
                    aabb_min: [f32::INFINITY; 3],
                    aabb_max: [f32::NEG_INFINITY; 3],
                    actual_max_range: 0.0,
                    layer_ids: BTreeSet::new(),
                });
                for name in layer_names {
                    entry.layer_ids.insert(ensure_layer(&name));
                }
                for i in 0..3 {
                    entry.aabb_min[i] = entry.aabb_min[i].min(umin[i]);
                    entry.aabb_max[i] = entry.aabb_max[i].max(umax[i]);
                }
                entry.actual_max_range = entry.actual_max_range.max(range);
                entry.units.push(unit);
            }
            PartitionDomain::AutoPartition { always_loaded } => {
                let always_loaded = *always_loaded;
                let (umin, umax, range) =
                    compute_unit_aabb_and_range(&unit, settings.default_entity_range)?;
                let bucket_idx = select_bucket_index(&settings.buckets, range);
                let bucket = settings.buckets[bucket_idx];
                let center = [
                    0.5 * (umin[0] + umax[0]),
                    0.5 * (umin[1] + umax[1]),
                    0.5 * (umin[2] + umax[2]),
                ];
                let cell_coord = cell_coord_for_position(
                    center,
                    bucket.effective_cell_size(),
                    settings.spatial_axes,
                );
                let layer_names = collect_unit_layers(&unit)?;
                let mut layer_ids: Vec<u16> =
                    layer_names.iter().map(|n| ensure_layer(n)).collect();
                layer_ids.sort_unstable();
                layer_ids.dedup();

                let entry = auto_cells
                    .entry((bucket_idx, cell_coord, layer_ids, always_loaded))
                    .or_insert_with(|| AutoAcc {
                        units: Vec::new(),
                        aabb_min: [f32::INFINITY; 3],
                        aabb_max: [f32::NEG_INFINITY; 3],
                        actual_max_range: 0.0,
                    });
                for i in 0..3 {
                    entry.aabb_min[i] = entry.aabb_min[i].min(umin[i]);
                    entry.aabb_max[i] = entry.aabb_max[i].max(umax[i]);
                }
                entry.actual_max_range = entry.actual_max_range.max(range);
                entry.units.push(unit);
            }
        }
    }

    // Build Persistent Section 0.
    let persistent_entities = remap_units_into_records(&persistent_units)?;
    let (persistent_summary, _) = build_section_asset_summary(&persistent_entities, registry);
    let persistent_uid =
        AssetUid::deterministic("falx.section", &format!("{}:sec0", world_uid.to_canonical()));
    let persistent_section = SectionAsset {
        section_id: SectionId::PERSISTENT,
        name: format!("{world_name}_persistent"),
        local_offset: Transform::default(),
        entities: persistent_entities,
        asset_summary: persistent_summary,
    };
    persistent_section.validate()?;

    let mut section_descs = Vec::with_capacity(manual_boxes.len() + auto_cells.len());
    let mut sections = BTreeMap::new();
    let mut next_section_id = 1u32;

    // 1. Emit Manual Section Boxes.
    for (_, acc) in manual_boxes {
        let section_id = SectionId(next_section_id);
        next_section_id += 1;
        let bucket_idx = select_bucket_index(&settings.buckets, acc.actual_max_range);
        let bucket = settings.buckets[bucket_idx];
        let (default_load, default_unload) = tightened_ranges(&bucket, acc.actual_max_range);
        let load_range = acc.config.load_range.unwrap_or(default_load);
        let unload_range = acc
            .config
            .unload_range
            .unwrap_or_else(|| default_unload.max(load_range + bucket.hysteresis));
        let (aabb_min, aabb_max) = match acc.config.bounds_override {
            Some((mn, mx)) => (mn, mx),
            None if acc.aabb_min[0].is_finite() => (acc.aabb_min, acc.aabb_max),
            None => ([-1.0; 3], [1.0; 3]),
        };

        let entities = remap_units_into_records(&acc.units)?;
        let (summary, est_gpu) = build_section_asset_summary(&entities, registry);
        let label = acc.config.label.clone();
        let section_uid = AssetUid::deterministic(
            "falx.section",
            &format!(
                "{}:sec{}:manual:{label}:{}",
                world_uid.to_canonical(),
                section_id.0,
                entities.len()
            ),
        );
        let sec = SectionAsset {
            section_id,
            name: label.clone(),
            local_offset: Transform::default(),
            entities,
            asset_summary: summary,
        };
        sec.validate()?;

        section_descs.push(SectionBoxDesc {
            section_id,
            label,
            bucket_range: bucket.max_range,
            cell_coord: [0, 0, 0],
            aabb_min,
            aabb_max,
            load_range,
            unload_range,
            always_loaded: acc.config.always_loaded,
            is_manual: true,
            data_layers: acc.layer_ids.into_iter().collect(),
            section_uid,
            entity_count: sec.entities.len() as u32,
            estimated_gpu_bytes: est_gpu,
        });
        sections.insert(section_uid, sec);
    }

    // 2. Emit AutoPartition Numeric Distance Bucket Section Boxes.
    for ((bucket_idx, cell_coord, layer_ids, always_loaded), acc) in auto_cells {
        let section_id = SectionId(next_section_id);
        next_section_id += 1;
        let bucket = settings.buckets[bucket_idx];
        let (load_range, unload_range) = tightened_ranges(&bucket, acc.actual_max_range);
        let entities = remap_units_into_records(&acc.units)?;
        let (summary, est_gpu) = build_section_asset_summary(&entities, registry);
        let label = format!(
            "bucket_{}m_({},{},{})",
            bucket.max_range as u32, cell_coord[0], cell_coord[1], cell_coord[2]
        );
        let section_uid = AssetUid::deterministic(
            "falx.section",
            &format!(
                "{}:sec{}:{label}:{}",
                world_uid.to_canonical(),
                section_id.0,
                entities.len()
            ),
        );
        let sec = SectionAsset {
            section_id,
            name: label.clone(),
            local_offset: Transform::default(),
            entities,
            asset_summary: summary,
        };
        sec.validate()?;

        section_descs.push(SectionBoxDesc {
            section_id,
            label,
            bucket_range: bucket.max_range,
            cell_coord,
            aabb_min: acc.aabb_min,
            aabb_max: acc.aabb_max,
            load_range,
            unload_range,
            always_loaded,
            is_manual: false,
            data_layers: layer_ids,
            section_uid,
            entity_count: sec.entities.len() as u32,
            estimated_gpu_bytes: est_gpu,
        });
        sections.insert(section_uid, sec);
    }

    Ok(BucketedSections {
        data_layers,
        layer_name_to_id,
        persistent_section,
        persistent_uid,
        section_descs,
        sections,
    })
}
