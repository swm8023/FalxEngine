//! Spatial bucketing and manual Cell packing into persistent Cell 0 and streamable Cells.

use super::collect::{CollectedUnit, ManualBoxConfig, PartitionDomain, transform_aabb};
use crate::registry::AssetRegistry;
use falx_runtime::fileloader::world_format::cell_codec::ResolvedInput;
use falx_runtime::{
    environment::EnvironmentSettings,
    fileloader::{
        cooked::LightKind,
        ecs_asset::{FalxComponent, Record},
        uid::{AssetUid, ResourceKind},
        world_format::{
            CellAsset, CellAssetSummary, CellDesc, CellId, DataLayerDef, WorldPartitionSettings,
        },
    },
    foundation::{Error, Result, Transform},
    scene::{
        components::{
            DataLayersSpec, Hierarchy, LightSpec, LodSpec, Pose, Volume, VolumeShape,
            VolumeShapeKind,
        },
        streaming::partition_math::{cell_coord_for_position, select_bucket_index},
    },
};
use glam::Mat4;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub struct BucketedCells {
    pub data_layers: Vec<DataLayerDef>,
    pub layer_name_to_id: BTreeMap<String, u16>,
    pub persistent_cell: CellAsset,
    pub persistent_uid: AssetUid,
    pub cell_descs: Vec<CellDesc>,
    pub cells: BTreeMap<AssetUid, CellAsset>,
}

pub(super) type WorldBoxes = HashMap<u32, ([f32; 3], [f32; 3])>;

/// Compute once in source order, before domain markers are removed. The
/// hierarchy and the partition then use the same corners even at a file root.
pub(super) fn world_bounds<'a>(
    records: impl IntoIterator<Item = &'a Record>,
    inputs: &BTreeMap<u32, ResolvedInput>,
) -> Result<WorldBoxes> {
    let mut worlds = HashMap::new();
    let mut bounds = WorldBoxes::new();
    for rec in records {
        let parent = match rec.require::<Hierarchy>()?.parent {
            None => Mat4::IDENTITY,
            Some(id) => *worlds.get(&id).ok_or_else(|| {
                Error(format!(
                    "entity {}: missing parent {id} during Cook",
                    rec.id
                ))
            })?,
        };
        let world = parent * rec.require::<Pose>()?.matrices().0;
        worlds.insert(rec.id, world);
        let model = inputs.get(&rec.id).and_then(|v| v.model.as_ref());
        let mut aabb = model
            .map(|m| transform_aabb(world, m.definition.aabb_min, m.definition.aabb_max))
            .transpose()
            .map_err(|e| Error(format!("entity {}: {e}", rec.id)))?;
        if let Some(volume) = rec.read::<Volume>()?
            && let Some((min, max)) = rec
                .read::<VolumeShape>()?
                .unwrap_or_default()
                .world(world)
                .and_then(|shape| shape.bounds(volume.blend_distance))
                .map_err(|e| Error(format!("entity {} {}: {e}", rec.id, VolumeShape::KEY)))?
        {
            // The same entity can also render a model. Keep both extents.
            let (lo, hi) = aabb.get_or_insert((min, max));
            for axis in 0..3 {
                lo[axis] = lo[axis].min(min[axis]);
                hi[axis] = hi[axis].max(max[axis]);
            }
        }
        let aabb = match aabb {
            Some(b) => b,
            None => transform_aabb(world, [-1.; 3], [1.; 3])
                .map_err(|e| Error(format!("entity {}: {e}", rec.id)))?,
        };
        bounds.insert(rec.id, aabb);
    }
    Ok(bounds)
}

fn compute_unit_aabb_and_range(
    unit: &CollectedUnit,
    default_range: f32,
    inputs: &BTreeMap<u32, ResolvedInput>,
    bounds: &WorldBoxes,
) -> Result<([f32; 3], [f32; 3], f32)> {
    let mut aabb_min = [f32::INFINITY; 3];
    let mut aabb_max = [f32::NEG_INFINITY; 3];
    let mut lod_range = 0.0_f32;
    let mut local_light_range = 0.0_f32;
    for rec in &unit.records {
        let input = inputs.get(&rec.id);
        let (min, max) = bounds[&rec.id];
        for i in 0..3 {
            aabb_min[i] = aabb_min[i].min(min[i]);
            aabb_max[i] = aabb_max[i].max(max[i]);
        }
        let effective = input.and_then(|v| v.range);
        lod_range = lod_range.max(effective.unwrap_or_default());
        if let Some(lod) = rec.read::<LodSpec>()? {
            lod_range = lod_range.max(effective.unwrap_or_else(|| lod.effective_range(None)));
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
        lod_range.max(local_light_range)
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

/// Each Cell comes from one source file. Preserve its persistent IDs unchanged,
/// including IDs referenced by other Cells and scripts.
fn units_into_records(units: &[CollectedUnit]) -> Result<Vec<Record>> {
    let mut out = Vec::new();
    let mut root_order = 0u32;
    for unit in units {
        for rec in &unit.records {
            let mut cloned = rec.clone();
            let mut h = cloned.require::<Hierarchy>()?;
            if h.parent.is_none() {
                h.order = root_order;
                root_order += 1;
                cloned.put(h);
                // Domain markers disappear at partition time. Keep their layer
                // gates on the file root, including always-resident content.
                if !unit.inherited_layers.is_empty() {
                    cloned.put(DataLayersSpec {
                        layers: unit.inherited_layers.iter().cloned().collect(),
                    });
                }
            }
            out.push(cloned);
        }
    }
    Ok(out)
}

pub(super) fn estimated_bytes(kind: ResourceKind) -> u64 {
    match kind {
        ResourceKind::Mesh => 64 * 1024,
        ResourceKind::Texture => 256 * 1024,
        ResourceKind::Ibl => 512 * 1024,
        ResourceKind::Material => 1024,
        _ => 4096,
    }
}

fn build_cell_asset_summary(
    records: &[Record],
    registry: &AssetRegistry,
) -> (Vec<CellAssetSummary>, u64) {
    let mut uids = BTreeSet::new();
    for rec in records {
        uids.extend(rec.all_package_dependencies());
    }
    let mut summary = Vec::with_capacity(uids.len());
    let mut est_gpu = 0u64;
    for uid in uids {
        let kind = registry.get(uid).map_or(ResourceKind::Mesh, |rec| rec.kind);
        let est = estimated_bytes(kind);
        if matches!(
            kind,
            ResourceKind::Mesh | ResourceKind::Texture | ResourceKind::Ibl | ResourceKind::Material
        ) {
            est_gpu = est_gpu.saturating_add(est);
        }
        summary.push(CellAssetSummary {
            uid,
            kind,
            estimated_bytes: est,
        });
    }
    (summary, est_gpu)
}

/// Packs collected units into `Persistent Cell 0`, dedicated `Manual` `CellDesc`s,
/// and auto-partitioned numeric distance bucket `CellDesc`s.
pub fn bucket_units_into_cells(
    world_uid: AssetUid,
    world_name: &str,
    settings: &WorldPartitionSettings,
    units: Vec<CollectedUnit>,
    registry: &AssetRegistry,
) -> Result<BucketedCells> {
    let inputs = BTreeMap::new();
    let bounds = world_bounds(units.iter().flat_map(|unit| &unit.records), &inputs)?;
    bucket_resolved(
        world_uid, world_name, settings, units, registry, &inputs, &bounds,
    )
}

pub(super) fn bucket_resolved(
    world_uid: AssetUid,
    world_name: &str,
    settings: &WorldPartitionSettings,
    units: Vec<CollectedUnit>,
    registry: &AssetRegistry,
    inputs: &BTreeMap<u32, ResolvedInput>,
    bounds: &WorldBoxes,
) -> Result<BucketedCells> {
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

    for mut unit in units {
        // Keep the hierarchy unit intact, just like AlwaysResident. This is
        // the persistent Cell of this source, never the parent's root Cell.
        for row in &unit.records {
            if row.components.contains_key(EnvironmentSettings::KEY)
                || (row.components.contains_key(Volume::KEY)
                    && row.read::<VolumeShape>()?.unwrap_or_default().kind
                        == VolumeShapeKind::Global)
            {
                unit.domain = PartitionDomain::Persistent;
                break;
            }
        }
        match &unit.domain {
            PartitionDomain::Persistent => {
                persistent_units.push(unit);
            }
            PartitionDomain::ManualBox(cfg) => {
                let (umin, umax, range) = compute_unit_aabb_and_range(
                    &unit,
                    settings.default_entity_range,
                    inputs,
                    bounds,
                )?;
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
                let (umin, umax, range) = compute_unit_aabb_and_range(
                    &unit,
                    settings.default_entity_range,
                    inputs,
                    bounds,
                )?;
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
                let mut layer_ids: Vec<u16> = layer_names.iter().map(|n| ensure_layer(n)).collect();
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

    // Build Persistent Cell 0.
    let persistent_entities = units_into_records(&persistent_units)?;
    let (persistent_summary, _) = build_cell_asset_summary(&persistent_entities, registry);
    let persistent_uid = AssetUid::deterministic(
        super::CELL_UID_NAMESPACE,
        &format!("{}:cell0", world_uid.to_canonical()),
    );
    let persistent_cell = CellAsset {
        models: Default::default(),
        cell_id: CellId::PERSISTENT,
        name: format!("{world_name}_persistent"),
        local_offset: Transform::default(),
        entities: persistent_entities,
        asset_summary: persistent_summary,
    };
    persistent_cell.validate()?;

    let mut cell_descs = Vec::with_capacity(manual_boxes.len() + auto_cells.len());
    let mut cells = BTreeMap::new();
    let mut assigned = BTreeSet::from([0]);
    let mut stable_id = |uid: AssetUid| {
        let mut id = u32::from_le_bytes(uid.0[..4].try_into().unwrap());
        while !assigned.insert(id) {
            id = id.wrapping_add(1);
        }
        CellId(id)
    };

    // 1. Emit Manual Cells.
    for (_, acc) in manual_boxes {
        let bucket_idx = select_bucket_index(&settings.buckets, acc.actual_max_range);
        let bucket = settings.buckets[bucket_idx];
        let default_load = acc.actual_max_range + bucket.preload_margin;
        let default_unload = default_load + bucket.hysteresis;
        let load_range = acc
            .config
            .load_range
            .unwrap_or(default_load)
            .max(acc.actual_max_range);
        let unload_range = acc
            .config
            .unload_range
            .unwrap_or_else(|| default_unload.max(load_range + bucket.hysteresis))
            .max(load_range);
        let (aabb_min, aabb_max) = match acc.config.bounds_override {
            Some((mn, mx)) => (
                std::array::from_fn(|i| mn[i].min(acc.aabb_min[i])),
                std::array::from_fn(|i| mx[i].max(acc.aabb_max[i])),
            ),
            None if acc.aabb_min[0].is_finite() => (acc.aabb_min, acc.aabb_max),
            None => ([-1.0; 3], [1.0; 3]),
        };

        let entities = units_into_records(&acc.units)?;
        let (summary, est_gpu) = build_cell_asset_summary(&entities, registry);
        let label = acc.config.label.clone();
        let cell_uid = AssetUid::deterministic(
            super::CELL_UID_NAMESPACE,
            &format!("{world_uid}:manual:{}", acc.config.box_id),
        );
        let cell_id = stable_id(cell_uid);
        let cell = CellAsset {
            models: Default::default(),
            cell_id,
            name: label.clone(),
            local_offset: Transform::default(),
            entities,
            asset_summary: summary,
        };
        cell.validate()?;

        cell_descs.push(CellDesc {
            cell_id,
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
            cell_uid,
            entity_count: cell.entities.len() as u32,
            estimated_gpu_bytes: est_gpu,
        });
        cells.insert(cell_uid, cell);
    }

    // 2. Emit AutoPartition Numeric Distance Bucket Cells.
    for ((bucket_idx, cell_coord, layer_ids, always_loaded), acc) in auto_cells {
        let bucket = settings.buckets[bucket_idx];
        let load_range = acc.actual_max_range + bucket.preload_margin;
        let unload_range = load_range + bucket.hysteresis;
        let entities = units_into_records(&acc.units)?;
        let (summary, est_gpu) = build_cell_asset_summary(&entities, registry);
        let label = format!(
            "bucket_{}m_({},{},{})",
            bucket.max_range as u32, cell_coord[0], cell_coord[1], cell_coord[2]
        );
        let cell_uid = AssetUid::deterministic(
            super::CELL_UID_NAMESPACE,
            &format!("{world_uid}:auto:{bucket_idx}:{cell_coord:?}:{layer_ids:?}:{always_loaded}"),
        );
        let cell_id = stable_id(cell_uid);
        let cell = CellAsset {
            models: Default::default(),
            cell_id,
            name: label.clone(),
            local_offset: Transform::default(),
            entities,
            asset_summary: summary,
        };
        cell.validate()?;

        cell_descs.push(CellDesc {
            cell_id,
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
            cell_uid,
            entity_count: cell.entities.len() as u32,
            estimated_gpu_bytes: est_gpu,
        });
        cells.insert(cell_uid, cell);
    }

    Ok(BucketedCells {
        data_layers,
        layer_name_to_id,
        persistent_cell,
        persistent_uid,
        cell_descs,
        cells,
    })
}
