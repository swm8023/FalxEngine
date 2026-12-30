//! Offline & server-side project dependency, startup footprint, numeric distance bucket,
//! duplicate content, orphan asset, and large-asset analyzer (`falx-cli analyze`).

use crate::{Result, export::Target, project_assets};
use falx_build::{
    cook::{DiskCooker, collect_project_export_roots, encode_fcook_storage, resolve_bindings},
    partition::world_manifest_uid_for_scene,
    project::{ProjectManifest, RenderSettings},
    registry::AssetRegistry,
    store::WorkspaceStore,
};
use falx_runtime::{
    fileloader::{
        cooked::{CookedAsset, decompress_fcook_if_zstd},
        uid::{AssetUid, ResourceKind},
    },
    foundation::binary::{hex_encode, sha256},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub const DEFAULT_LARGE_ASSET_WARN_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AnalyzedAssetEntry {
    pub uid: AssetUid,
    pub path: String,
    pub kind: ResourceKind,
    pub cooked_bytes: u64,
    pub uncompressed_bytes: u64,
    pub content_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BucketBreakdown {
    pub bucket_range_m: f32,
    pub cell_count: usize,
    pub entity_count: u32,
    pub estimated_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DataLayerBreakdown {
    pub name: String,
    pub default_active: bool,
    pub cell_count: usize,
    pub estimated_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DagNode {
    pub uid: AssetUid,
    pub path: String,
    pub kind: ResourceKind,
    pub cooked_bytes: u64,
    pub dependencies: Vec<AssetUid>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LargeAssetWarning {
    pub uid: AssetUid,
    pub path: String,
    pub kind: ResourceKind,
    pub cooked_bytes: u64,
    pub threshold_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DuplicateGroup {
    pub content_hash: String,
    pub byte_len: u64,
    pub assets: Vec<(AssetUid, String)>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct OrphanAssetEntry {
    pub uid: AssetUid,
    pub path: String,
    pub kind: ResourceKind,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProjectAnalysisReport {
    pub project_name: String,
    pub platform: String,
    pub entry_scene: AssetUid,
    pub is_partitioned: bool,
    pub total_assets: usize,
    pub total_cooked_bytes: u64,
    pub total_uncompressed_bytes: u64,
    pub startup_required_bytes: u64,
    pub startup_initial_stream_bytes: u64,
    pub hidden_deferred_bytes: u64,
    pub startup_required: Vec<AnalyzedAssetEntry>,
    pub hidden_deferred_assets: Vec<AnalyzedAssetEntry>,
    pub buckets: Vec<BucketBreakdown>,
    pub data_layers: Vec<DataLayerBreakdown>,
    pub dag: Vec<DagNode>,
    pub top_assets: Vec<AnalyzedAssetEntry>,
    pub large_asset_warnings: Vec<LargeAssetWarning>,
    pub duplicate_content_groups: Vec<DuplicateGroup>,
    pub orphan_assets: Vec<OrphanAssetEntry>,
}

fn expand_transitive(
    seeds: impl IntoIterator<Item = AssetUid>,
    deps_map: &BTreeMap<AssetUid, Vec<AssetUid>>,
) -> BTreeSet<AssetUid> {
    let mut visited = BTreeSet::new();
    let mut stack: Vec<AssetUid> = seeds.into_iter().collect();
    while let Some(uid) = stack.pop() {
        if !visited.insert(uid) {
            continue;
        }
        if let Some(children) = deps_map.get(&uid) {
            for &c in children {
                if !visited.contains(&c) {
                    stack.push(c);
                }
            }
        }
    }
    visited
}

pub fn analyze_project_store(
    store: &dyn WorkspaceStore,
    manifest: &ProjectManifest,
    settings: &RenderSettings,
    registry: &AssetRegistry,
    target: Target,
    large_warn_bytes: u64,
) -> Result<ProjectAnalysisReport> {
    let platform = target.cook_platform();
    let mut cooker = DiskCooker::new(store, registry);
    let roots = collect_project_export_roots(manifest, registry);

    let mut visited = BTreeSet::new();
    let mut queue = roots.clone();
    let mut entries: BTreeMap<AssetUid, AnalyzedAssetEntry> = BTreeMap::new();
    let mut deps_map: BTreeMap<AssetUid, Vec<AssetUid>> = BTreeMap::new();
    let mut is_partitioned = false;
    let mut buckets_map: BTreeMap<u32, BucketBreakdown> = BTreeMap::new();
    let mut datalayers_map: BTreeMap<String, DataLayerBreakdown> = BTreeMap::new();

    let mut startup_required_seeds: BTreeSet<AssetUid> = BTreeSet::new();
    let mut startup_initial_seeds: BTreeSet<AssetUid> = BTreeSet::new();
    let mut entry_all_seeds: BTreeSet<AssetUid> = BTreeSet::new();
    let mut entry_root_containers: BTreeSet<AssetUid> = BTreeSet::new();
    entry_root_containers.insert(manifest.entry_scene);
    entry_all_seeds.insert(manifest.entry_scene);

    while let Some(uid) = queue.pop() {
        if !visited.insert(uid) {
            continue;
        }
        let Some(rec) = registry.get(uid).cloned() else {
            continue;
        };
        if rec.kind == ResourceKind::ShaderLibrary {
            continue;
        }
        let (kind, raw_bytes, _) = cooker.cook_uid_bytes(uid, platform)?;
        let mut cooked = CookedAsset::decode(kind, &raw_bytes)?;
        let resolve = matches!(kind, ResourceKind::Scene | ResourceKind::UiLayout);
        if resolve {
            resolve_bindings(&mut cooked, registry, &|p| store.read_file(p))?;
        }
        let mut deps = cooked.dependencies();
        if let CookedAsset::Scene(scene) = &mut cooked {
            let mut map =
                falx_build::cook::map::release_map(uid, scene, registry, platform, |id| {
                    cooker.cook_uid(id, platform)
                })?;
            settings.apply_to_scene(scene);
            settings.apply_to_map(&mut map.entry.manifest);
            let manifest_uid = world_manifest_uid_for_scene(uid);
            let part = &map.entry;
            deps = vec![manifest_uid];
            if uid == manifest.entry_scene {
                is_partitioned = !part.manifest.cells.is_empty();
                entry_root_containers.insert(manifest_uid);
                entry_root_containers.insert(part.manifest.persistent_cell);
                for d in &part.manifest.cells {
                    if d.always_loaded {
                        entry_root_containers.insert(d.cell_uid);
                    }
                }
                entry_all_seeds.extend(&map.dependencies);
            }
            let layer_id_to_def: BTreeMap<u16, (String, bool)> = part
                .manifest
                .data_layers
                .iter()
                .map(|d| (d.id, (d.name.clone(), d.default_active)))
                .collect();

            for dl in &part.manifest.data_layers {
                datalayers_map
                    .entry(dl.name.clone())
                    .or_insert(DataLayerBreakdown {
                        name: dl.name.clone(),
                        default_active: dl.default_active,
                        cell_count: 0,
                        estimated_bytes: 0,
                    });
            }

            for cell_desc in &part.manifest.cells {
                let bkey = cell_desc.bucket_range.round() as u32;
                let b = buckets_map.entry(bkey).or_insert(BucketBreakdown {
                    bucket_range_m: cell_desc.bucket_range,
                    cell_count: 0,
                    entity_count: 0,
                    estimated_bytes: 0,
                });
                b.cell_count += 1;
                b.entity_count += cell_desc.entity_count;
                b.estimated_bytes = b
                    .estimated_bytes
                    .saturating_add(cell_desc.estimated_gpu_bytes);

                for dl_id in &cell_desc.data_layers {
                    if let Some((name, default_active)) = layer_id_to_def.get(dl_id) {
                        let d = datalayers_map
                            .entry(name.clone())
                            .or_insert(DataLayerBreakdown {
                                name: name.clone(),
                                default_active: *default_active,
                                cell_count: 0,
                                estimated_bytes: 0,
                            });
                        d.cell_count += 1;
                        d.estimated_bytes = d
                            .estimated_bytes
                            .saturating_add(cell_desc.estimated_gpu_bytes);
                    }
                }
            }

            // Record WorldManifest & Cells into DAG / entries so total size includes them.
            let mut record_virtual =
                |vuid: AssetUid, vpath: String, vasset: &CookedAsset| -> Result<()> {
                    let vbytes = encode_fcook_storage(vasset)?;
                    let vuncomp = decompress_fcook_if_zstd(&vbytes)?.len() as u64;
                    let vhash = hex_encode(&sha256(&vbytes));
                    let vdeps = vasset.dependencies();
                    for &d in &vdeps {
                        if !visited.contains(&d) {
                            queue.push(d);
                        }
                        if uid == manifest.entry_scene {
                            entry_all_seeds.insert(d);
                        }
                    }
                    deps_map.insert(vuid, vdeps);
                    entries.insert(
                        vuid,
                        AnalyzedAssetEntry {
                            uid: vuid,
                            path: vpath,
                            kind: vasset.kind(),
                            cooked_bytes: vbytes.len() as u64,
                            uncompressed_bytes: vuncomp,
                            content_hash: vhash,
                        },
                    );
                    Ok(())
                };
            let persistent_uid = part.manifest.persistent_cell;
            record_virtual(
                manifest_uid,
                format!("{}:world_manifest", rec.package_path.as_str()),
                &CookedAsset::Map(map.entry.clone().into()),
            )?;
            // Join final batch IDs back to the frozen source for startup policy.
            // The package closure itself comes only from the encoded dependency table.
            let records: BTreeMap<_, _> = scene.entities.iter().map(|r| (r.id, r)).collect();
            let columns = falx_runtime::fileloader::world_format::columns::scene_registry()?;
            for (cell_uid, bytes) in &map.cells {
                let cell = part.decode_cell_v8(*cell_uid, bytes, &columns)?;
                if uid == manifest.entry_scene && entry_root_containers.contains(cell_uid) {
                    for id in cell.batches.iter().flat_map(|batch| &batch.ids) {
                        let row = records.get(id).ok_or_else(|| {
                            format!("missing source row {id} for Cell {cell_uid}")
                        })?;
                        let mut required = row.startup_dependencies();
                        let mut initial: BTreeSet<_> = row
                            .initial_stream_dependencies()
                            .into_iter()
                            .map(|(id, _)| id)
                            .collect();
                        if let Some(renderer) =
                            row.read::<falx_runtime::scene::components::MeshRendererSpec>()?
                            && let Some(model) = registry.model(renderer.mesh)
                        {
                            let lod = row
                                .read::<falx_runtime::scene::components::LodSpec>()?
                                .filter(|l| !l.levels.is_empty())
                                .map_or(model.lod.entry_lod, |l| l.entry_lod);
                            let draw = model.resolve(lod, &renderer, &[])?;
                            for ids in [&mut initial, &mut required] {
                                if ids.remove(&renderer.mesh) {
                                    for a in &renderer.material_overrides {
                                        ids.remove(&a.material);
                                    }
                                    ids.insert(draw.geometry);
                                    ids.extend(draw.ranges.iter().filter_map(|r| r.material));
                                }
                            }
                        }
                        startup_required_seeds.extend(required);
                        startup_initial_seeds.extend(initial);
                    }
                }
                let suffix = if *cell_uid == persistent_uid {
                    "cell_0".to_string()
                } else {
                    format!("cell/{}", cell.name)
                };
                record_virtual(
                    *cell_uid,
                    format!("{}:{suffix}", rec.package_path.as_str()),
                    &CookedAsset::decode(ResourceKind::Cell, bytes)?,
                )?;
            }
        }

        let final_bytes = if resolve {
            encode_fcook_storage(&cooked)?
        } else {
            raw_bytes
        };
        let uncompressed_len = decompress_fcook_if_zstd(&final_bytes)?.len() as u64;
        let content_hash = hex_encode(&sha256(&final_bytes));
        for &dep in &deps {
            if !visited.contains(&dep) {
                queue.push(dep);
            }
        }
        deps_map.insert(uid, deps);
        entries.insert(
            uid,
            AnalyzedAssetEntry {
                uid,
                path: rec.package_path.as_str().to_owned(),
                kind,
                cooked_bytes: final_bytes.len() as u64,
                uncompressed_bytes: uncompressed_len,
                content_hash,
            },
        );
    }

    // Compute transitive startup closures & hidden/deferred savings on entry scene.
    // Do NOT walk full all-package edges out of entry_root_containers (Scene / WorldManifest / Cell 0)
    // so hidden Auto entities, OnDemand assets, non-entry LODs, and unmounted streaming Cells
    // stay accurately classified in `hidden_deferred_assets`.
    let mut required_closure = expand_transitive(startup_required_seeds, &deps_map);
    required_closure.extend(entry_root_containers.iter().copied());
    let mut initial_stream_closure = expand_transitive(startup_initial_seeds, &deps_map);
    initial_stream_closure.extend(entry_root_containers.iter().copied());
    let entry_all_closure = expand_transitive(entry_all_seeds, &deps_map);

    let mut startup_required = Vec::new();
    let mut startup_required_bytes = 0u64;
    for uid in &required_closure {
        if let Some(e) = entries.get(uid) {
            startup_required_bytes = startup_required_bytes.saturating_add(e.cooked_bytes);
            startup_required.push(e.clone());
        }
    }
    let startup_initial_stream_bytes: u64 = initial_stream_closure
        .iter()
        .filter_map(|u| entries.get(u))
        .map(|e| e.cooked_bytes)
        .sum();

    let mut hidden_deferred_assets = Vec::new();
    let mut hidden_deferred_bytes = 0u64;
    for uid in &entry_all_closure {
        if !initial_stream_closure.contains(uid)
            && !required_closure.contains(uid)
            && let Some(e) = entries.get(uid)
        {
            hidden_deferred_bytes = hidden_deferred_bytes.saturating_add(e.cooked_bytes);
            hidden_deferred_assets.push(e.clone());
        }
    }
    hidden_deferred_assets.sort_by_key(|a| std::cmp::Reverse(a.cooked_bytes));

    let total_cooked_bytes: u64 = entries.values().map(|e| e.cooked_bytes).sum();
    let total_uncompressed_bytes: u64 = entries.values().map(|e| e.uncompressed_bytes).sum();

    let mut top_assets: Vec<AnalyzedAssetEntry> = entries.values().cloned().collect();
    top_assets.sort_by(|a, b| {
        b.cooked_bytes
            .cmp(&a.cooked_bytes)
            .then(a.path.cmp(&b.path))
    });
    top_assets.truncate(20);

    let mut large_asset_warnings: Vec<LargeAssetWarning> = entries
        .values()
        .filter(|e| e.cooked_bytes > large_warn_bytes)
        .map(|e| LargeAssetWarning {
            uid: e.uid,
            path: e.path.clone(),
            kind: e.kind,
            cooked_bytes: e.cooked_bytes,
            threshold_bytes: large_warn_bytes,
        })
        .collect();
    large_asset_warnings.sort_by_key(|a| std::cmp::Reverse(a.cooked_bytes));

    // Duplicate content hashes across reachable project assets.
    let mut by_hash: BTreeMap<String, (u64, Vec<(AssetUid, String)>)> = BTreeMap::new();
    for e in entries.values() {
        let g = by_hash
            .entry(e.content_hash.clone())
            .or_insert_with(|| (e.cooked_bytes, Vec::new()));
        g.1.push((e.uid, e.path.clone()));
    }
    let mut duplicate_content_groups: Vec<DuplicateGroup> = by_hash
        .into_iter()
        .filter(|(_, (_, list))| list.len() > 1)
        .map(|(content_hash, (byte_len, assets))| DuplicateGroup {
            content_hash,
            byte_len,
            assets,
        })
        .collect();
    duplicate_content_groups.sort_by_key(|a| std::cmp::Reverse(a.byte_len));

    // Orphan assets: non-builtin registered assets never reached from any project root.
    let mut orphan_assets: Vec<OrphanAssetEntry> = registry
        .records
        .values()
        .filter(|r| {
            !r.is_builtin && r.kind != ResourceKind::ShaderLibrary && !entries.contains_key(&r.uid)
        })
        .map(|r| OrphanAssetEntry {
            uid: r.uid,
            path: r.package_path.as_str().to_owned(),
            kind: r.kind,
        })
        .collect();
    orphan_assets.sort_by(|a, b| a.path.cmp(&b.path));

    let dag: Vec<DagNode> = entries
        .values()
        .map(|e| DagNode {
            uid: e.uid,
            path: e.path.clone(),
            kind: e.kind,
            cooked_bytes: e.cooked_bytes,
            dependencies: deps_map.get(&e.uid).cloned().unwrap_or_default(),
        })
        .collect();

    Ok(ProjectAnalysisReport {
        project_name: manifest.name.clone(),
        platform: target.name().to_owned(),
        entry_scene: manifest.entry_scene,
        is_partitioned,
        total_assets: entries.len(),
        total_cooked_bytes,
        total_uncompressed_bytes,
        startup_required_bytes,
        startup_initial_stream_bytes,
        hidden_deferred_bytes,
        startup_required,
        hidden_deferred_assets,
        buckets: buckets_map.into_values().collect(),
        data_layers: datalayers_map.into_values().collect(),
        dag,
        top_assets,
        large_asset_warnings,
        duplicate_content_groups,
        orphan_assets,
    })
}

pub fn analyze_project_path(path: &Path, target: Target) -> Result<ProjectAnalysisReport> {
    let loaded = project_assets::load_project_store(path)?;
    analyze_project_store(
        loaded.store.as_ref(),
        &loaded.manifest,
        &loaded.settings,
        &loaded.registry,
        target,
        DEFAULT_LARGE_ASSET_WARN_BYTES,
    )
}

pub fn format_analysis_report(report: &ProjectAnalysisReport, json: bool) -> Result<String> {
    if json {
        return Ok(serde_json::to_string_pretty(report)?);
    }
    let mut out = String::new();
    out.push_str(&format!(
        "Falx Project Analysis: {} [{}]\n",
        report.project_name, report.platform
    ));
    out.push_str(&format!(
        "  Entry Scene: {} (partitioned={})\n",
        report.entry_scene, report.is_partitioned
    ));
    out.push_str(&format!(
        "  Reachable Assets: {} | Cooked: {:.2} MiB | Uncompressed: {:.2} MiB\n",
        report.total_assets,
        report.total_cooked_bytes as f64 / (1024.0 * 1024.0),
        report.total_uncompressed_bytes as f64 / (1024.0 * 1024.0),
    ));
    out.push_str(&format!(
        "  Startup Required: {:.2} MiB | Initial Stream: {:.2} MiB | Hidden/Deferred Saved: {:.2} MiB\n",
        report.startup_required_bytes as f64 / (1024.0 * 1024.0),
        report.startup_initial_stream_bytes as f64 / (1024.0 * 1024.0),
        report.hidden_deferred_bytes as f64 / (1024.0 * 1024.0),
    ));
    if !report.buckets.is_empty() {
        out.push_str("\nNumeric Distance Buckets:\n");
        for b in &report.buckets {
            out.push_str(&format!(
                "  {:>5.0}m bucket: {} Cells, {} entities, est {:.2} MiB\n",
                b.bucket_range_m,
                b.cell_count,
                b.entity_count,
                b.estimated_bytes as f64 / (1024.0 * 1024.0)
            ));
        }
    }
    if !report.large_asset_warnings.is_empty() {
        out.push_str("\nLarge Asset Warnings:\n");
        for w in &report.large_asset_warnings {
            out.push_str(&format!(
                "  [WARN] {} ({:?}): {:.2} MiB > {:.2} MiB\n",
                w.path,
                w.kind,
                w.cooked_bytes as f64 / (1024.0 * 1024.0),
                w.threshold_bytes as f64 / (1024.0 * 1024.0)
            ));
        }
    }
    out.push_str(&format!(
        "\nDuplicates: {} groups | Orphans: {} assets\n",
        report.duplicate_content_groups.len(),
        report.orphan_assets.len()
    ));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_build::{
        material_v2::{MATERIAL_TOML_SCHEMA_V2, MaterialTomlV2},
        project::{MeshRendererToml, ProjectManifest, RenderSettings, SceneTemplate, SceneToml},
        registry::scan_workspace,
        store::MemoryWorkspaceStore,
    };
    use falx_runtime::fileloader::material_v2::MaterialRenderStateOverrides;
    use falx_runtime::fileloader::uid::builtin_uids;
    use falx_runtime::fileloader::world_format::WorldPartitionSettings;
    use falx_runtime::residency::AssetLoadMode;
    use falx_runtime::scene::components::{CellBox, CellBoxMode, LoadModeSpec};
    use std::collections::BTreeMap;

    fn make_mat_v2(uid: AssetUid) -> Vec<u8> {
        MaterialTomlV2 {
            schema_version: MATERIAL_TOML_SCHEMA_V2,
            uid,
            shader: Some(builtin_uids::lit_shader()),
            parent: None,
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::new(),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        }
        .to_toml_bytes()
        .unwrap()
    }

    #[test]
    fn analyze_reports_startup_hidden_duplicates_orphans_and_large_asset_warning() {
        let mut files = BTreeMap::new();
        let scene_uid = AssetUid::deterministic("ana.t", "main_scene");
        let mat_a = AssetUid::deterministic("ana.t", "mat_a");
        let mat_b = AssetUid::deterministic("ana.t", "mat_b");
        let mat_orphan = AssetUid::deterministic("ana.t", "mat_orphan");

        // Two distinct Material 2.0 files with identical resolved parameters -> duplicate content group.
        files.insert("assets/mat/a.material.toml".into(), make_mat_v2(mat_a));
        files.insert("assets/mat/b.material.toml".into(), make_mat_v2(mat_b));
        files.insert(
            "assets/mat/orphan.material.toml".into(),
            make_mat_v2(mat_orphan),
        );

        let mut hidden_row = SceneTemplate {
            id: 2,
            parent: None,
            name: "HiddenCodex".into(),
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
            visible: false,
            mesh_renderer: Some(MeshRendererToml {
                material_overrides: vec![falx_runtime::fileloader::cooked::MaterialOverride {
                    slot: "main".into(),
                    lod: None,
                    material: mat_b,
                }],
                mesh: falx_runtime::fileloader::uid::builtin_uids::cube_mesh(),
                cast_shadow: true,
                receive_shadow: true,
                render_layer_mask: 1,
            }),
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .create(1);
        hidden_row.put(LoadModeSpec {
            mode: AssetLoadMode::Auto,
        });

        let visible_row = SceneTemplate {
            id: 1,
            parent: None,
            name: "VisibleProp".into(),
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
            visible: true,
            mesh_renderer: Some(MeshRendererToml {
                material_overrides: vec![falx_runtime::fileloader::cooked::MaterialOverride {
                    slot: "main".into(),
                    lod: None,
                    material: mat_a,
                }],
                mesh: falx_runtime::fileloader::uid::builtin_uids::cube_mesh(),
                cast_shadow: true,
                receive_shadow: true,
                render_layer_mask: 1,
            }),
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .create(0);

        let mut scene = SceneToml::new(scene_uid, "Main".into(), vec![]);
        scene.next_id = 3;
        scene.entities = vec![visible_row, hidden_row];
        files.insert(
            "assets/scenes/main.scene.toml".into(),
            scene.to_toml_bytes().unwrap(),
        );

        let manifest = ProjectManifest {
            name: "AnalyzeDemo".into(),
            engine_version: "0.1.0".into(),
            entry_scene: scene_uid,
            editor_startup_scene: None,
            default_environment: None,
            default_font: None,
        };
        files.insert("project.toml".into(), manifest.to_toml_bytes().unwrap());
        let cube = falx_runtime::fileloader::uid::builtin_uids::cube_mesh();
        let model = falx_build::mesh_source::geometry_model(
            cube,
            &falx_build::import_gltf::builtin_cube_mesh().geometry_info(),
        )
        .unwrap();
        files.insert(
            falx_build::mesh_source::model_path(cube),
            falx_build::mesh_source::encode_model(&model).unwrap(),
        );
        let (registry, _) = scan_workspace(&mut files).unwrap();
        let store = MemoryWorkspaceStore::from_files(files);

        // Use low large-asset warning threshold (128 bytes) to verify warning emission deterministically.
        let report = analyze_project_store(
            &store,
            &manifest,
            &RenderSettings::default(),
            &registry,
            Target::Web,
            128,
        )
        .unwrap();

        assert_eq!(report.project_name, "AnalyzeDemo");
        assert!(report.orphan_assets.iter().any(|o| o.uid == mat_orphan));
        assert!(report.hidden_deferred_assets.iter().any(|h| h.uid == mat_b));
        assert!(!report.hidden_deferred_assets.iter().any(|h| h.uid == mat_a));
        assert!(!report.duplicate_content_groups.is_empty());
        assert!(!report.large_asset_warnings.is_empty());
        let json = format_analysis_report(&report, true).unwrap();
        let parsed: ProjectAnalysisReport = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.entry_scene, scene_uid);
    }

    #[test]
    fn analyze_partitioned_domains_separates_persistent_always_loaded_and_streaming() {
        let mut files = BTreeMap::new();
        let scene_uid = AssetUid::deterministic("ana.dom", "world");
        let mat_persistent = AssetUid::deterministic("ana.dom", "mat_persistent");
        let mat_always_box = AssetUid::deterministic("ana.dom", "mat_always_box");
        let mat_streaming = AssetUid::deterministic("ana.dom", "mat_streaming");

        files.insert(
            "assets/mat/persistent.material.toml".into(),
            make_mat_v2(mat_persistent),
        );
        files.insert(
            "assets/mat/always_box.material.toml".into(),
            make_mat_v2(mat_always_box),
        );
        files.insert(
            "assets/mat/streaming.material.toml".into(),
            make_mat_v2(mat_streaming),
        );

        let mut persistent_root = SceneTemplate {
            id: 1,
            parent: None,
            name: "Persistent".into(),
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
            visible: true,
            mesh_renderer: None,
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .create(0);
        persistent_root.put(CellBox {
            mode: CellBoxMode::Persistent,
            ..Default::default()
        });

        let mut persistent_prop = SceneTemplate {
            id: 2,
            parent: Some(1),
            name: "Ground".into(),
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
            visible: true,
            mesh_renderer: Some(MeshRendererToml {
                material_overrides: vec![falx_runtime::fileloader::cooked::MaterialOverride {
                    slot: "main".into(),
                    lod: None,
                    material: mat_persistent,
                }],
                mesh: builtin_uids::cube_mesh(),
                cast_shadow: true,
                receive_shadow: true,
                render_layer_mask: 1,
            }),
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .create(0);
        persistent_prop.put(LoadModeSpec {
            mode: AssetLoadMode::AlwaysResident,
        });

        let mut manual_box = SceneTemplate {
            id: 3,
            parent: None,
            name: "AlwaysLandmarkBox".into(),
            position: [200.0, 0.0, 0.0],
            rotation: [0.0; 3],
            scale: [1.0; 3],
            visible: true,
            mesh_renderer: None,
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .create(1);
        manual_box.put(CellBox {
            mode: CellBoxMode::Manual,
            always_loaded: true,
            ..Default::default()
        });

        let mut manual_prop = SceneTemplate {
            id: 4,
            parent: Some(3),
            name: "Landmark".into(),
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
            visible: true,
            mesh_renderer: Some(MeshRendererToml {
                material_overrides: vec![falx_runtime::fileloader::cooked::MaterialOverride {
                    slot: "main".into(),
                    lod: None,
                    material: mat_always_box,
                }],
                mesh: builtin_uids::cube_mesh(),
                cast_shadow: true,
                receive_shadow: true,
                render_layer_mask: 1,
            }),
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .create(0);
        manual_prop.put(LoadModeSpec {
            mode: AssetLoadMode::AlwaysResident,
        });

        let mut streaming_root = SceneTemplate {
            id: 5,
            parent: None,
            name: "Streaming".into(),
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
            visible: true,
            mesh_renderer: None,
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .create(2);
        streaming_root.put(CellBox {
            mode: CellBoxMode::AutoPartition,
            ..Default::default()
        });

        let streaming_prop = SceneTemplate {
            id: 6,
            parent: Some(5),
            name: "FarCrate".into(),
            position: [300.0, 0.0, 0.0],
            rotation: [0.0; 3],
            scale: [1.0; 3],
            visible: true,
            mesh_renderer: Some(MeshRendererToml {
                material_overrides: vec![falx_runtime::fileloader::cooked::MaterialOverride {
                    slot: "main".into(),
                    lod: None,
                    material: mat_streaming,
                }],
                mesh: builtin_uids::cube_mesh(),
                cast_shadow: true,
                receive_shadow: true,
                render_layer_mask: 1,
            }),
            light: None,
            camera: None,
            environment: None,
            animator: None,
        }
        .create(0);

        let mut scene = SceneToml::new(scene_uid, "PartitionedAnalyze".into(), vec![]);
        scene.next_id = 10;
        scene.world_partition = Some(WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });
        scene.entities = vec![
            persistent_root,
            persistent_prop,
            manual_box,
            manual_prop,
            streaming_root,
            streaming_prop,
        ];
        files.insert(
            "assets/scenes/world.scene.toml".into(),
            scene.to_toml_bytes().unwrap(),
        );
        let manifest = ProjectManifest {
            name: "PartitionedAnalyze".into(),
            engine_version: "0.1.0".into(),
            entry_scene: scene_uid,
            editor_startup_scene: None,
            default_environment: None,
            default_font: None,
        };
        files.insert("project.toml".into(), manifest.to_toml_bytes().unwrap());
        let cube = falx_runtime::fileloader::uid::builtin_uids::cube_mesh();
        let model = falx_build::mesh_source::geometry_model(
            cube,
            &falx_build::import_gltf::builtin_cube_mesh().geometry_info(),
        )
        .unwrap();
        files.insert(
            falx_build::mesh_source::model_path(cube),
            falx_build::mesh_source::encode_model(&model).unwrap(),
        );
        let (registry, _) = scan_workspace(&mut files).unwrap();
        let store = MemoryWorkspaceStore::from_files(files);

        let report = analyze_project_store(
            &store,
            &manifest,
            &RenderSettings::default(),
            &registry,
            Target::Web,
            DEFAULT_LARGE_ASSET_WARN_BYTES,
        )
        .unwrap();

        assert!(report.is_partitioned);
        assert!(
            report
                .startup_required
                .iter()
                .any(|a| a.uid == mat_persistent)
        );
        assert!(
            report
                .startup_required
                .iter()
                .any(|a| a.uid == mat_always_box)
        );
        assert!(
            !report
                .startup_required
                .iter()
                .any(|a| a.uid == mat_streaming)
        );
        assert!(
            report
                .hidden_deferred_assets
                .iter()
                .any(|a| a.uid == mat_streaming)
        );
    }
}
