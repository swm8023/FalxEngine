//! Cook-time numeric distance bucket partitioner, explicit `SubLevel` expander,
//! and flat `group_id` / `entry_lod` closure validator producing `FLXWLD01` + `FLXSEC01`.

use crate::project::SceneToml;
use crate::registry::AssetRegistry;
use falx_runtime::{
    ecs::{
        document::{Document, FalxComponent, Record},
        fields::{
            Behaviors, CameraSpec, DataLayersSpec, DisplayName, EnvironmentSpec, Hierarchy,
            HlodProxySpec, LightSpec, LoadModeSpec, LodGroupSpec, MeshRendererSpec, Pose,
            SubLevelSpec, UiDocument, Visible,
        },
    },
    fileloader::{
        cooked::{
            DataLayerDef, GroupDesc, LodMetric, SectionAsset, SectionAssetSummary, SectionId,
            StreamingBoxDesc, WorldManifest, WorldPartitionSettings, cell_coord_for_position,
            select_bucket_index,
        },
        uid::{AssetUid, ResourceKind},
    },
    foundation::{Error, Result, Transform, ensure},
    scene::lifecycle::AssetLoadMode,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Output of cook-time partitioning for a world scene that enables `[world_partition]`
/// or references explicit `falx.sub_level` components.
#[derive(Clone, Debug)]
pub struct PartitionedWorld {
    pub manifest_uid: AssetUid,
    pub manifest: WorldManifest,
    pub persistent_section: SectionAsset,
    pub sections: BTreeMap<AssetUid, SectionAsset>,
}

/// Deterministic `WorldManifest` UID derived from a source scene UID.
pub fn world_manifest_uid_for_scene(scene_uid: AssetUid) -> AssetUid {
    falx_runtime::fileloader::world_streaming::world_manifest_uid_for_scene(scene_uid)
}

/// Returns `true` when `doc` requires partitioning (`[world_partition].enabled` or any `falx.sub_level`).
pub fn needs_world_partition(doc: &Document) -> bool {
    if doc.world_partition.as_ref().is_some_and(|wp| wp.enabled) {
        return true;
    }
    doc.entities
        .iter()
        .any(|r| r.components.contains_key(SubLevelSpec::KEY))
}

#[derive(Clone)]
struct RootSubtree {
    records: Vec<Record>,
    source_sub_level: Option<AssetUid>,
    inherited_layers: Vec<String>,
    max_range_override: Option<f32>,
    force_single_bucket: bool,
}

fn collect_root_subtrees(
    doc: &Document,
    source_sub_level: Option<AssetUid>,
    inherited_layers: &[String],
    root_offset: Option<Transform>,
) -> Result<Vec<RootSubtree>> {
    let play_doc = doc.for_play()?;
    let mut by_id: HashMap<u32, Record> = HashMap::with_capacity(play_doc.entities.len());
    let mut children: HashMap<Option<u32>, Vec<u32>> = HashMap::new();
    for rec in play_doc.entities {
        let h = rec.require::<Hierarchy>()?;
        children.entry(h.parent).or_default().push(rec.id);
        by_id.insert(rec.id, rec);
    }

    let roots = children.remove(&None).unwrap_or_default();
    let mut out = Vec::with_capacity(roots.len());
    for root_id in roots {
        let mut stack = vec![root_id];
        let mut records = Vec::new();
        while let Some(id) = stack.pop() {
            let mut rec = by_id.remove(&id).unwrap();
            if id == root_id
                && let Some(offset) = root_offset
                && offset != Transform::default()
                && let Some(mut pose) = rec.read::<Pose>()?
            {
                pose.translation = offset.point(pose.translation);
                pose.rotation = [
                    offset.rotation[0] + pose.rotation[0],
                    offset.rotation[1] + pose.rotation[1],
                    offset.rotation[2] + pose.rotation[2],
                ];
                pose.scale = [
                    offset.scale[0] * pose.scale[0],
                    offset.scale[1] * pose.scale[1],
                    offset.scale[2] * pose.scale[2],
                ];
                rec.put(pose);
            }
            // Also offset any HlodProxySpec own_bounds if mounted under a SubLevel transform.
            if let Some(offset) = root_offset
                && offset != Transform::default()
                && let Some(mut proxy) = rec.read::<HlodProxySpec>()?
            {
                proxy.own_bounds.0 = offset.point(proxy.own_bounds.0);
                if let Some((c, r)) = proxy.next_bounds {
                    proxy.next_bounds = Some((offset.point(c), r));
                }
                rec.put(proxy);
            }
            if let Some(kids) = children.remove(&Some(id)) {
                for k in kids.into_iter().rev() {
                    stack.push(k);
                }
            }
            records.push(rec);
        }
        out.push(RootSubtree {
            records,
            source_sub_level,
            inherited_layers: inherited_layers.to_vec(),
            max_range_override: None,
            force_single_bucket: false,
        });
    }
    Ok(out)
}

fn is_persistent_subtree(subtree: &RootSubtree) -> Result<bool> {
    if subtree.source_sub_level.is_some() {
        return Ok(false);
    }
    let mut has_spatial_render = false;
    for rec in &subtree.records {
        if rec.components.contains_key(CameraSpec::KEY)
            || rec.components.contains_key(LightSpec::KEY)
            || rec.components.contains_key(EnvironmentSpec::KEY)
            || rec.components.contains_key(UiDocument::KEY)
            || rec.components.contains_key(Behaviors::KEY)
        {
            return Ok(true);
        }
        if let Some(lm) = rec.read::<LoadModeSpec>()?
            && lm.mode == AssetLoadMode::AlwaysResident
        {
            return Ok(true);
        }
        if rec.components.contains_key(MeshRendererSpec::KEY)
            || rec.components.contains_key(LodGroupSpec::KEY)
            || rec.components.contains_key(HlodProxySpec::KEY)
        {
            has_spatial_render = true;
        }
    }
    Ok(!has_spatial_render)
}

fn compute_subtree_aabb_and_range(
    subtree: &RootSubtree,
    default_range: f32,
) -> Result<([f32; 3], [f32; 3], f32)> {
    let mut aabb_min = [f32::INFINITY; 3];
    let mut aabb_max = [f32::NEG_INFINITY; 3];
    let mut max_range = 0.0_f32;

    for rec in &subtree.records {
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
        if let Some(proxy) = rec.read::<HlodProxySpec>()? {
            let (c, r) = proxy.own_bounds;
            for i in 0..3 {
                aabb_min[i] = aabb_min[i].min(c[i] - r);
                aabb_max[i] = aabb_max[i].max(c[i] + r);
            }
            max_range = max_range.max(proxy.max_range);
        }
        if let Some(lod) = rec.read::<LodGroupSpec>()? {
            max_range = max_range.max(lod.max_range);
        }
    }

    if !aabb_min[0].is_finite() {
        aabb_min = [-1.0; 3];
        aabb_max = [1.0; 3];
    }
    if let Some(ov) = subtree.max_range_override {
        max_range = ov;
    } else if max_range <= 0.0 {
        max_range = default_range;
    }
    Ok((aabb_min, aabb_max, max_range))
}

fn collect_subtree_layers(subtree: &RootSubtree) -> Result<BTreeSet<String>> {
    let mut set: BTreeSet<String> = subtree.inherited_layers.iter().cloned().collect();
    for rec in &subtree.records {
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

fn remap_subtrees_into_records(subtrees: &[RootSubtree]) -> Result<Vec<Record>> {
    let mut out = Vec::new();
    let mut next_id = 1u32;
    let mut root_order = 0u32;

    for subtree in subtrees {
        let mut id_map = BTreeMap::new();
        for rec in &subtree.records {
            id_map.insert(rec.id, next_id);
            next_id = next_id
                .checked_add(1)
                .ok_or_else(|| Error("section entity id overflow".into()))?;
        }
        for rec in &subtree.records {
            let mut cloned = rec.clone();
            cloned.remap(&id_map);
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
            ResourceKind::Mesh | ResourceKind::Texture | ResourceKind::Ibl | ResourceKind::Material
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

/// Partitions `doc` into `WorldManifest` (`FLXWLD01`) + persistent `Section 0` + per-bucket
/// `SectionAsset`s (`FLXSEC01`).
/// Returns `Ok(None)` when `doc` is a standard unpartitioned scene (zero-migration legacy path).
pub fn partition_scene_document(
    doc: &Document,
    registry: &AssetRegistry,
    read_file: &dyn Fn(&str) -> Result<Vec<u8>>,
) -> Result<Option<PartitionedWorld>> {
    if !needs_world_partition(doc) {
        return Ok(None);
    }

    let settings = doc
        .world_partition
        .clone()
        .unwrap_or_else(|| WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });
    settings.validate()?;

    // Register declared DataLayers first, then auto-assign IDs to any ad-hoc layer names.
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

    // Collect top-level subtrees from main scene.
    let root_subtrees = collect_root_subtrees(doc, None, &[], None)?;

    // Track highest explicitly used group_id so synthesized SubLevel proxy groups never collide.
    let mut max_explicit_group_id = 0u32;
    for st in &root_subtrees {
        for rec in &st.records {
            if let Some(p) = rec.read::<HlodProxySpec>()? {
                max_explicit_group_id = max_explicit_group_id.max(p.group_id);
            }
            if let Some(l) = rec.read::<LodGroupSpec>()?
                && let Some(gid) = l.replaces_group
            {
                max_explicit_group_id = max_explicit_group_id.max(gid);
            }
        }
    }
    let mut next_auto_group_id = max_explicit_group_id.saturating_add(1000);

    let mut persistent_subtrees: Vec<RootSubtree> = Vec::new();
    let mut streamable_subtrees: Vec<RootSubtree> = Vec::new();

    for st in root_subtrees {
        // Check if this root entity is an explicit SubLevel reference.
        let sub_spec = st
            .records
            .first()
            .and_then(|r| r.read::<SubLevelSpec>().ok().flatten());
        if let Some(sub) = sub_spec {
            sub.validate()?;
            let sub_root_pose = st.records[0].read::<Pose>()?.unwrap_or(Pose {
                translation: [0.0; 3],
                rotation: [0.0; 3],
                scale: [1.0; 3],
            });
            let sub_offset = Transform {
                translation: sub_root_pose.translation,
                rotation: sub_root_pose.rotation,
                scale: sub_root_pose.scale,
            };
            let sub_rec = registry.get(sub.scene).ok_or_else(|| {
                Error(format!(
                    "sub_level references unregistered scene {}",
                    sub.scene
                ))
            })?;
            let sub_bytes = read_file(&sub_rec.source_file)?;
            let sub_doc = SceneToml::parse(&sub_rec.source_file, &sub_bytes)?.0;
            let mut merged_layers: BTreeSet<String> = sub.data_layers.iter().cloned().collect();
            if let Some(dl) = st.records[0].read::<DataLayersSpec>()? {
                merged_layers.extend(dl.layers);
            }
            let inherited: Vec<String> = merged_layers.into_iter().collect();

            let mut child_subtrees =
                collect_root_subtrees(&sub_doc, Some(sub.scene), &inherited, Some(sub_offset))?;

            // Compute combined SubLevel bounds for optional synthesized Level Proxy.
            let mut combined_min = [f32::INFINITY; 3];
            let mut combined_max = [f32::NEG_INFINITY; 3];
            for cst in &child_subtrees {
                let (cmin, cmax, _) =
                    compute_subtree_aabb_and_range(cst, settings.default_entity_range)?;
                for i in 0..3 {
                    combined_min[i] = combined_min[i].min(cmin[i]);
                    combined_max[i] = combined_max[i].max(cmax[i]);
                }
            }
            if let Some((ov_min, ov_max)) = sub.bounds_override {
                combined_min = sub_offset.point(ov_min);
                combined_max = sub_offset.point(ov_max);
                for i in 0..3 {
                    if combined_min[i] > combined_max[i] {
                        std::mem::swap(&mut combined_min[i], &mut combined_max[i]);
                    }
                }
            }
            if !combined_min[0].is_finite() {
                combined_min = [
                    sub_offset.translation[0] - 10.0,
                    sub_offset.translation[1] - 10.0,
                    sub_offset.translation[2] - 10.0,
                ];
                combined_max = [
                    sub_offset.translation[0] + 10.0,
                    sub_offset.translation[1] + 10.0,
                    sub_offset.translation[2] + 10.0,
                ];
            }

            // If explicit proxy_mesh or proxy_scene is specified on SubLevel, synthesize a static
            // HlodProxy entity in the distant numeric bucket and bind mid-range replacement members.
            let has_proxy = sub.proxy_mesh.is_some() || sub.proxy_scene.is_some();
            if has_proxy {
                let explicit_gid = st.records[0]
                    .read::<HlodProxySpec>()?
                    .map(|p| p.group_id);
                let proxy_gid = explicit_gid.unwrap_or_else(|| {
                    let id = next_auto_group_id;
                    next_auto_group_id = next_auto_group_id.saturating_add(1);
                    id
                });
                let proxy_center = [
                    0.5 * (combined_min[0] + combined_max[0]),
                    0.5 * (combined_min[1] + combined_max[1]),
                    0.5 * (combined_min[2] + combined_max[2]),
                ];
                let half_ext = [
                    0.5 * (combined_max[0] - combined_min[0]),
                    0.5 * (combined_max[1] - combined_min[1]),
                    0.5 * (combined_max[2] - combined_min[2]),
                ];
                let proxy_radius = (half_ext[0] * half_ext[0]
                    + half_ext[1] * half_ext[1]
                    + half_ext[2] * half_ext[2])
                    .sqrt()
                    .max(1.0);
                let proxy_max_range = sub.proxy_max_range.unwrap_or((sub.max_range * 3.0).max(512.0));

                // Bind ONLY SubLevel replacement members whose max_range >= 0.5 * sub.max_range
                // (never binding short-range 64m props to a 200m+ SubLevel proxy!).
                let min_member_range = sub.max_range * 0.5;
                let mut bound_members = 0usize;
                for cst in &mut child_subtrees {
                    let (_, _, r) =
                        compute_subtree_aabb_and_range(cst, settings.default_entity_range)?;
                    if r < min_member_range {
                        continue;
                    }
                    for rec in &mut cst.records {
                        if let Some(mut lod) = rec.read::<LodGroupSpec>()? {
                            if lod.replaces_group.is_none() {
                                lod.replaces_group = Some(proxy_gid);
                                rec.put(lod);
                                bound_members += 1;
                            }
                        } else if let Some(mr) = rec.read::<MeshRendererSpec>()? {
                            // Promote plain mid-range mesh member into a 1-tier LodGroup bound to proxy_gid.
                            let lod = LodGroupSpec {
                                metric: LodMetric::Distance,
                                max_range: r,
                                hysteresis_ratio: 0.1,
                                preload_margin_ratio: 0.15,
                                levels: vec![falx_runtime::ecs::fields::LodLevelSpec {
                                    mesh: mr.mesh,
                                    materials: mr.materials,
                                    threshold: r,
                                }],
                                replaces_group: Some(proxy_gid),
                                entry_lod: 0,
                            };
                            rec.put(lod);
                            bound_members += 1;
                        }
                    }
                }

                if bound_members > 0 {
                    if let Some(proxy_mesh_uid) = sub.proxy_mesh {
                        let mut p_rec = Record::new(1);
                        let label = st.records[0]
                            .read::<DisplayName>()?
                            .map(|n| format!("{}_Proxy", n.value))
                            .unwrap_or_else(|| format!("SubLevelProxy_{proxy_gid}"));
                        p_rec.put(DisplayName { value: label });
                        p_rec.put(Hierarchy {
                            parent: None,
                            order: 0,
                        });
                        p_rec.put(Pose {
                            translation: sub_offset.translation,
                            rotation: sub_offset.rotation,
                            scale: sub_offset.scale,
                        });
                        p_rec.put(Visible { value: true });
                        p_rec.put(MeshRendererSpec {
                            mesh: proxy_mesh_uid,
                            materials: sub.proxy_materials.clone(),
                            cast_shadow: false,
                            receive_shadow: false,
                            lightmap: None,
                            reflection_plane: None,
                            render_layer_mask: 1,
                        });
                        p_rec.put(HlodProxySpec {
                            group_id: proxy_gid,
                            own_bounds: (proxy_center, proxy_radius),
                            split_threshold: sub.max_range,
                            max_range: proxy_max_range,
                            next_group_id: None,
                            next_bounds: None,
                            next_threshold: None,
                        });
                        if !inherited.is_empty() {
                            p_rec.put(DataLayersSpec {
                                layers: inherited.clone(),
                            });
                        }
                        streamable_subtrees.push(RootSubtree {
                            records: vec![p_rec],
                            source_sub_level: Some(sub.scene),
                            inherited_layers: inherited.clone(),
                            max_range_override: Some(proxy_max_range),
                            force_single_bucket: false,
                        });
                    } else if let Some(proxy_scene_uid) = sub.proxy_scene {
                        let p_entry = registry.get(proxy_scene_uid).ok_or_else(|| {
                            Error(format!(
                                "sub_level proxy_scene {} is unregistered",
                                proxy_scene_uid
                            ))
                        })?;
                        let p_bytes = read_file(&p_entry.source_file)?;
                        let p_doc = SceneToml::parse(&p_entry.source_file, &p_bytes)?.0;
                        let mut proxy_trees = collect_root_subtrees(
                            &p_doc,
                            Some(sub.scene),
                            &inherited,
                            Some(sub_offset),
                        )?;
                        for pt in &mut proxy_trees {
                            pt.max_range_override = Some(proxy_max_range);
                            if let Some(first) = pt.records.first_mut()
                                && first.read::<HlodProxySpec>()?.is_none()
                            {
                                first.put(HlodProxySpec {
                                    group_id: proxy_gid,
                                    own_bounds: (proxy_center, proxy_radius),
                                    split_threshold: sub.max_range,
                                    max_range: proxy_max_range,
                                    next_group_id: None,
                                    next_bounds: None,
                                    next_threshold: None,
                                });
                            }
                        }
                        streamable_subtrees.extend(proxy_trees);
                    }
                }
            }

            if !sub.partition_buckets {
                for cst in &mut child_subtrees {
                    cst.max_range_override = Some(sub.max_range);
                    cst.force_single_bucket = true;
                }
            }
            streamable_subtrees.extend(child_subtrees);
            continue;
        }

        if is_persistent_subtree(&st)? {
            persistent_subtrees.push(st);
        } else {
            streamable_subtrees.push(st);
        }
    }

    // Group streamable subtrees into numeric distance bucket cells:
    // key = (source_sub_level, bucket_index, cell_coord, sorted_layer_ids)
    type BucketCellKey = (Option<AssetUid>, usize, [i32; 3], Vec<u16>);
    struct CellAcc {
        subtrees: Vec<RootSubtree>,
        aabb_min: [f32; 3],
        aabb_max: [f32; 3],
        actual_max_range: f32,
    }
    let mut cell_map: BTreeMap<BucketCellKey, CellAcc> = BTreeMap::new();

    for st in streamable_subtrees {
        let (smin, smax, max_range) =
            compute_subtree_aabb_and_range(&st, settings.default_entity_range)?;
        let bucket_idx = select_bucket_index(&settings.buckets, max_range);
        let bucket = settings.buckets[bucket_idx];
        let center = [
            0.5 * (smin[0] + smax[0]),
            0.5 * (smin[1] + smax[1]),
            0.5 * (smin[2] + smax[2]),
        ];
        let cell_coord = if st.force_single_bucket {
            [0, 0, 0]
        } else {
            cell_coord_for_position(center, bucket.effective_cell_size(), settings.spatial_axes)
        };
        let layer_names = collect_subtree_layers(&st)?;
        let mut layer_ids: Vec<u16> = layer_names.iter().map(|n| ensure_layer(n)).collect();
        layer_ids.sort_unstable();
        layer_ids.dedup();

        let key = (st.source_sub_level, bucket_idx, cell_coord, layer_ids);
        let entry = cell_map.entry(key).or_insert_with(|| CellAcc {
            subtrees: Vec::new(),
            aabb_min: [f32::INFINITY; 3],
            aabb_max: [f32::NEG_INFINITY; 3],
            actual_max_range: 0.0,
        });
        for i in 0..3 {
            entry.aabb_min[i] = entry.aabb_min[i].min(smin[i]);
            entry.aabb_max[i] = entry.aabb_max[i].max(smax[i]);
        }
        entry.actual_max_range = entry.actual_max_range.max(max_range);
        entry.subtrees.push(st);
    }

    // Build Persistent Section 0.
    let persistent_entities = remap_subtrees_into_records(&persistent_subtrees)?;
    let (persistent_summary, _) = build_section_asset_summary(&persistent_entities, registry);
    let persistent_uid =
        AssetUid::deterministic("falx.section", &format!("{}:sec0", doc.uid.to_canonical()));
    let persistent_section = SectionAsset {
        section_id: SectionId::PERSISTENT,
        name: format!("{}_persistent", doc.name),
        local_offset: Transform::default(),
        entities: persistent_entities,
        asset_summary: persistent_summary,
    };
    persistent_section.validate()?;

    // Build streamable SectionAssets (SectionId 1..=N) + collect group descriptors for validation.
    let mut section_descs = Vec::with_capacity(cell_map.len());
    let mut sections_map = BTreeMap::new();

    struct ProxyInfo {
        spec: HlodProxySpec,
        section_id: SectionId,
        data_layers: Vec<u16>,
    }
    let mut proxy_infos: BTreeMap<u32, ProxyInfo> = BTreeMap::new();
    let mut child_counts: BTreeMap<u32, u16> = BTreeMap::new();
    let mut referenced_groups: BTreeSet<u32> = BTreeSet::new();

    let mut next_section_id = 1u32;
    for ((sub_level, bucket_idx, cell_coord, layer_ids), acc) in cell_map {
        let section_id = SectionId(next_section_id);
        next_section_id += 1;
        let bucket = settings.buckets[bucket_idx];
        let (load_range, unload_range) = bucket.tightened_ranges(acc.actual_max_range);
        let entities = remap_subtrees_into_records(&acc.subtrees)?;

        for rec in &entities {
            if let Some(proxy) = rec.read::<HlodProxySpec>()? {
                proxy.validate()?;
                ensure(
                    !proxy_infos.contains_key(&proxy.group_id),
                    &format!("duplicate HlodProxySpec group_id {}", proxy.group_id),
                )?;
                proxy_infos.insert(
                    proxy.group_id,
                    ProxyInfo {
                        spec: proxy,
                        section_id,
                        data_layers: layer_ids.clone(),
                    },
                );
            }
            if let Some(lod) = rec.read::<LodGroupSpec>()? {
                lod.validate()?;
                ensure(
                    !lod.levels.is_empty(),
                    &format!("entity {} falx.lod_group has no levels", rec.id),
                )?;
                if let Some(gid) = lod.replaces_group {
                    referenced_groups.insert(gid);
                    let cnt = child_counts.entry(gid).or_insert(0);
                    *cnt = cnt.saturating_add(1);
                }
            }
        }

        let (summary, est_gpu) = build_section_asset_summary(&entities, registry);
        let label = match sub_level {
            Some(suid) => {
                let sub_name = registry
                    .get(suid)
                    .map(|r| r.package_path.as_str())
                    .unwrap_or("sublevel");
                format!(
                    "{sub_name}/{}m_({},{},{})",
                    bucket.max_range as u32, cell_coord[0], cell_coord[1], cell_coord[2]
                )
            }
            None => format!(
                "bucket_{}m_({},{},{})",
                bucket.max_range as u32, cell_coord[0], cell_coord[1], cell_coord[2]
            ),
        };
        let section_uid = AssetUid::deterministic(
            "falx.section",
            &format!(
                "{}:sec{}:{label}:{}",
                doc.uid.to_canonical(),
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

        section_descs.push(StreamingBoxDesc {
            section_id,
            label,
            source_sub_level: sub_level,
            bucket_range: bucket.max_range,
            cell_coord,
            aabb_min: acc.aabb_min,
            aabb_max: acc.aabb_max,
            load_range,
            unload_range,
            data_layers: layer_ids,
            section_uid,
            entity_count: sec.entities.len() as u32,
            estimated_gpu_bytes: est_gpu,
        });
        sections_map.insert(section_uid, sec);
    }

    // Validate group_id closure:
    // 1. Every referenced replaces_group must have a corresponding HlodProxySpec.
    for gid in &referenced_groups {
        ensure(
            proxy_infos.contains_key(gid),
            &format!("replaces_group {gid} has no matching HlodProxySpec"),
        )?;
    }
    // 2. Detect cycles in proxy next_group_id chains.
    for &start in proxy_infos.keys() {
        let mut visited = HashSet::new();
        let mut cursor = Some(start);
        while let Some(gid) = cursor {
            ensure(
                visited.insert(gid),
                &format!("hlod group cycle detected at group_id {gid}"),
            )?;
            cursor = proxy_infos
                .get(&gid)
                .and_then(|info| info.spec.next_group_id);
        }
    }

    // Build flat GroupDesc table for Stage 1 WorldManifest.
    let mut groups = Vec::with_capacity(proxy_infos.len());
    for (gid, info) in proxy_infos {
        let enter_threshold = info.spec.split_threshold;
        let exit_threshold = enter_threshold * 1.1;
        let total_children = child_counts.get(&gid).copied().unwrap_or(0);
        groups.push(GroupDesc {
            group_id: gid,
            center: info.spec.own_bounds.0,
            radius: info.spec.own_bounds.1,
            metric: LodMetric::Distance,
            enter_threshold,
            exit_threshold,
            total_children,
            proxy_section: Some(info.section_id),
            data_layers: info.data_layers,
            parent_group_id: info.spec.next_group_id,
        });
    }

    let manifest_uid = world_manifest_uid_for_scene(doc.uid);
    let manifest = WorldManifest {
        world_uid: doc.uid,
        name: doc.name.clone(),
        lighting_path: Default::default(),
        post_process: Default::default(),
        spatial_axes: settings.spatial_axes,
        buckets: settings.buckets,
        data_layers,
        persistent_section: persistent_uid,
        sections: section_descs,
        groups,
    };
    manifest.validate()?;

    Ok(Some(PartitionedWorld {
        manifest_uid,
        manifest,
        persistent_section,
        sections: sections_map,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Source;
    use crate::registry::scan_workspace;
    use falx_runtime::ecs::fields::{
        DataLayersSpec, DisplayName, Hierarchy, HlodProxySpec, LodGroupSpec, LodLevelSpec,
        MeshRendererSpec, Pose, SubLevelSpec, Visible,
    };
    use falx_runtime::fileloader::cooked::{LodMetric, WorldPartitionSettings};

    fn make_base_record(id: u32, name: &str, pos: [f32; 3], order: u32) -> Record {
        let mut r = Record::new(id);
        r.put(DisplayName { value: name.into() });
        r.put(Hierarchy {
            parent: None,
            order,
        });
        r.put(Pose {
            translation: pos,
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        r.put(Visible { value: true });
        r
    }

    #[test]
    fn non_partitioned_legacy_scene_passes_through_without_manifest() {
        let uid = AssetUid::deterministic("wp.test", "legacy");
        let doc = Document::new("scene", uid, "Legacy".into());
        let mut files = BTreeMap::new();
        files.insert(
            "assets/scenes/legacy.scene.toml".into(),
            Source::<false>(doc.clone()).to_toml_bytes().unwrap(),
        );
        let (registry, _) = scan_workspace(&mut files).unwrap();
        assert!(!needs_world_partition(&doc));
        let out = partition_scene_document(&doc, &registry, &|p| {
            files
                .get(p)
                .cloned()
                .ok_or_else(|| Error(format!("missing {p}")))
        })
        .unwrap();
        assert!(out.is_none());
    }

    #[test]
    fn partitions_64m_200m_800m_and_sublevel_into_numeric_buckets_and_validates_groups() {
        let world_uid = AssetUid::deterministic("wp.test", "main_world");
        let sub_uid = AssetUid::deterministic("wp.test", "outpost_east");
        let prop_mesh = AssetUid::deterministic("wp.test", "prop64");
        let lod0 = AssetUid::deterministic("wp.test", "bldg_lod0");
        let lod1 = AssetUid::deterministic("wp.test", "bldg_lod1");
        let lod2 = AssetUid::deterministic("wp.test", "bldg_lod2");
        let proxy_mesh = AssetUid::deterministic("wp.test", "bldg_proxy");
        let sub_proxy_mesh = AssetUid::deterministic("wp.test", "outpost_proxy");
        let sub_prop_mesh = AssetUid::deterministic("wp.test", "outpost_crate");
        let sub_bldg_mesh = AssetUid::deterministic("wp.test", "outpost_tower");

        // Author explicit SubLevel mixing a 64m crate and a 200m tower.
        let mut sub_doc = Document::new("scene", sub_uid, "OutpostEast".into());
        sub_doc.next_id = 10;
        let mut s1 = make_base_record(1, "Crate64", [5.0, 0.0, 0.0], 0);
        s1.put(LodGroupSpec {
            metric: LodMetric::Distance,
            max_range: 64.0,
            hysteresis_ratio: 0.1,
            preload_margin_ratio: 0.15,
            levels: vec![LodLevelSpec {
                mesh: sub_prop_mesh,
                materials: vec![None],
                threshold: 64.0,
            }],
            replaces_group: None,
            entry_lod: 0,
        });
        let mut s2 = make_base_record(2, "Tower200", [10.0, 0.0, 0.0], 1);
        s2.put(LodGroupSpec {
            metric: LodMetric::Distance,
            max_range: 200.0,
            hysteresis_ratio: 0.1,
            preload_margin_ratio: 0.15,
            levels: vec![LodLevelSpec {
                mesh: sub_bldg_mesh,
                materials: vec![None],
                threshold: 200.0,
            }],
            replaces_group: None,
            entry_lod: 0,
        });
        sub_doc.entities = vec![s1, s2];

        // Main world doc with [world_partition], 64m prop, 200m 3-LOD building, 800m proxy, and SubLevel.
        let mut main_doc = Document::new("scene", world_uid, "MainWorld".into());
        main_doc.next_id = 20;
        main_doc.world_partition = Some(WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });

        let mut e_prop = make_base_record(1, "Prop64", [0.0, 0.0, 0.0], 0);
        e_prop.put(LodGroupSpec {
            metric: LodMetric::Distance,
            max_range: 64.0,
            hysteresis_ratio: 0.1,
            preload_margin_ratio: 0.15,
            levels: vec![LodLevelSpec {
                mesh: prop_mesh,
                materials: vec![None],
                threshold: 64.0,
            }],
            replaces_group: None,
            entry_lod: 0,
        });

        let mut e_bldg = make_base_record(2, "Building200", [0.0, 0.0, 0.0], 1);
        e_bldg.put(LodGroupSpec {
            metric: LodMetric::Distance,
            max_range: 200.0,
            hysteresis_ratio: 0.1,
            preload_margin_ratio: 0.15,
            levels: vec![
                LodLevelSpec {
                    mesh: lod0,
                    materials: vec![None],
                    threshold: 40.0,
                },
                LodLevelSpec {
                    mesh: lod1,
                    materials: vec![None],
                    threshold: 100.0,
                },
                LodLevelSpec {
                    mesh: lod2,
                    materials: vec![None],
                    threshold: 200.0,
                },
            ],
            replaces_group: Some(10),
            entry_lod: 2,
        });

        let mut e_proxy = make_base_record(3, "Proxy800", [0.0, 0.0, 0.0], 2);
        e_proxy.put(MeshRendererSpec {
            mesh: proxy_mesh,
            materials: vec![None],
            cast_shadow: false,
            receive_shadow: false,
            lightmap: None,
            reflection_plane: None,
            render_layer_mask: 1,
        });
        e_proxy.put(HlodProxySpec {
            group_id: 10,
            own_bounds: ([0.0; 3], 12.0),
            split_threshold: 200.0,
            max_range: 800.0,
            next_group_id: None,
            next_bounds: None,
            next_threshold: None,
        });

        let mut e_sub = make_base_record(4, "Outpost", [400.0, 0.0, 0.0], 3);
        e_sub.put(SubLevelSpec {
            scene: sub_uid,
            bounds_override: None,
            max_range: 256.0,
            data_layers: vec!["outpost".into()],
            proxy_mesh: Some(sub_proxy_mesh),
            proxy_materials: vec![None],
            proxy_scene: None,
            proxy_max_range: Some(800.0),
            partition_buckets: true,
        });
        e_sub.put(DataLayersSpec {
            layers: vec!["outpost".into()],
        });

        main_doc.entities = vec![e_prop, e_bldg, e_proxy, e_sub];

        let mut files = BTreeMap::new();
        files.insert(
            "assets/scenes/world.scene.toml".into(),
            Source::<false>(main_doc.clone()).to_toml_bytes().unwrap(),
        );
        files.insert(
            "assets/scenes/sublevels/outpost_east.scene.toml".into(),
            Source::<false>(sub_doc).to_toml_bytes().unwrap(),
        );
        let (registry, _) = scan_workspace(&mut files).unwrap();

        let part = partition_scene_document(&main_doc, &registry, &|p| {
            files
                .get(p)
                .cloned()
                .ok_or_else(|| Error(format!("missing {p}")))
        })
        .unwrap()
        .expect("partitioned world");

        // Verify numeric buckets: 64m, 256m, 1024m exist and isolate entities!
        assert!(part.manifest.sections.iter().any(|b| b.bucket_range == 64.0));
        assert!(
            part.manifest
                .sections
                .iter()
                .any(|b| b.bucket_range == 256.0)
        );
        assert!(
            part.manifest
                .sections
                .iter()
                .any(|b| b.bucket_range == 1024.0)
        );
        // SubLevel with partition_buckets=true split its 64m crate & 200m tower into separate boxes!
        let sub_boxes: Vec<_> = part
            .manifest
            .sections
            .iter()
            .filter(|b| b.source_sub_level == Some(sub_uid))
            .collect();
        assert!(sub_boxes.iter().any(|b| b.bucket_range == 64.0));
        assert!(sub_boxes.iter().any(|b| b.bucket_range == 256.0));
        assert!(sub_boxes.iter().any(|b| b.bucket_range == 1024.0));
        // Group 10 counts ONLY the 1 building replacing it (never the 64m prop!).
        let g10 = part
            .manifest
            .groups
            .iter()
            .find(|g| g.group_id == 10)
            .unwrap();
        assert_eq!(g10.total_children, 1);
        // Synthesized SubLevel proxy group binds ONLY Tower200, NOT Crate64!
        let sub_grp = part
            .manifest
            .groups
            .iter()
            .find(|g| g.group_id != 10)
            .unwrap();
        assert_eq!(sub_grp.total_children, 1);
    }

    #[test]
    fn rejects_orphaned_replaces_group_and_proxy_cycles() {
        let world_uid = AssetUid::deterministic("wp.test", "bad_world");
        let mesh = AssetUid::deterministic("wp.test", "m");
        let mut doc = Document::new("scene", world_uid, "BadWorld".into());
        doc.next_id = 10;
        doc.world_partition = Some(WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });
        let mut b = make_base_record(1, "Orphan", [0.0; 3], 0);
        b.put(LodGroupSpec {
            metric: LodMetric::Distance,
            max_range: 200.0,
            hysteresis_ratio: 0.1,
            preload_margin_ratio: 0.15,
            levels: vec![LodLevelSpec {
                mesh,
                materials: vec![None],
                threshold: 200.0,
            }],
            replaces_group: Some(99),
            entry_lod: 0,
        });
        doc.entities = vec![b];
        let mut files = BTreeMap::new();
        files.insert(
            "assets/scenes/bad.scene.toml".into(),
            Source::<false>(doc.clone()).to_toml_bytes().unwrap(),
        );
        let (registry, _) = scan_workspace(&mut files).unwrap();
        assert!(
            partition_scene_document(&doc, &registry, &|p| {
                files
                    .get(p)
                    .cloned()
                    .ok_or_else(|| Error(format!("missing {p}")))
            })
            .is_err()
        );

        // Cycle between group 1 -> 2 -> 1.
        let mut cyc = Document::new("scene", world_uid, "CycleWorld".into());
        cyc.next_id = 10;
        cyc.world_partition = Some(WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });
        let mut p1 = make_base_record(1, "P1", [0.0; 3], 0);
        p1.put(HlodProxySpec {
            group_id: 1,
            own_bounds: ([0.0; 3], 10.0),
            split_threshold: 200.0,
            max_range: 500.0,
            next_group_id: Some(2),
            next_bounds: None,
            next_threshold: None,
        });
        let mut p2 = make_base_record(2, "P2", [0.0; 3], 1);
        p2.put(HlodProxySpec {
            group_id: 2,
            own_bounds: ([0.0; 3], 20.0),
            split_threshold: 400.0,
            max_range: 900.0,
            next_group_id: Some(1),
            next_bounds: None,
            next_threshold: None,
        });
        cyc.entities = vec![p1, p2];
        assert!(
            partition_scene_document(&cyc, &registry, &|p| {
                files
                    .get(p)
                    .cloned()
                    .ok_or_else(|| Error(format!("missing {p}")))
            })
            .is_err()
        );
    }
}
