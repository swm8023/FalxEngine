//! Project geometry once per source UID. Use the same model and slot semantics
//! for source import, map Cook, and the editor's effective-material view.
use super::*;
use falx_runtime::{
    fileloader::{
        cooked::GeometryInfo,
        ecs_asset::{Document, Record, Registry, collect_uids},
        world_format::cell_codec::*,
    },
    foundation::ensure,
    scene::components::{LodSpec, MeshDefinition, MeshRendererSpec},
};

#[derive(serde::Serialize, serde::Deserialize)]
pub struct GeometryProjection {
    pub uid: AssetUid,
    pub version: String,
    info: GeometryInfo,
}

impl crate::partition::ColumnCook {
    /// Build a v8 directory and only the changed files. The caller retains
    /// validated prior objects and supplies geometry projections, never child
    /// scene contents. Resolve models only after filtering the frozen snapshot.
    pub fn build_map_incremental(
        &self,
        source: &Document,
        assets: &AssetRegistry,
        platform: CookPlatform,
        purpose: Purpose,
        previous: &BTreeMap<AssetUid, crate::partition::CellBuild>,
        load: impl FnMut(AssetUid) -> Result<GeometryProjection>,
    ) -> Result<crate::partition::BuiltMap> {
        let doc = crate::partition::column_source(source, purpose, &self.registry)?;
        let mut inputs = resolve_inputs(&doc, &assets.models, load)?;
        // A distance multiplier or an authored rule alone is not a range
        // gate. Do not turn the partition fallback of 128 m into a v8 cut.
        for row in &doc.entities {
            if let Some(input) = inputs.get_mut(&row.id)
                && let Some(model) = &input.model
            {
                input.range = row
                    .read::<LodSpec>()?
                    .and_then(|l| l.lod_range)
                    .or(model.definition.lod.lod_range);
            }
        }
        crate::partition::build_normalized(
            &doc,
            assets,
            platform,
            purpose,
            crate::partition::MapFormat::Columns(self),
            &inputs,
            previous,
        )
    }
}

/// A fixed single-tier model without a range needs no selection column.
/// Keep an authored LodSpec even if all its values match the model defaults.
pub(crate) fn register_model_layout(cook: &mut crate::partition::ColumnCook) {
    cook.include_when::<LodSpec>(2, |_, input| {
        input.is_some_and(|v| {
            v.model
                .as_ref()
                .is_some_and(|m| m.definition.levels.len() > 1 || v.range.is_some())
        })
    });
}

/// Logical models live in module shared data. Only their geometry, material
/// and other referenced assets belong to the downloadable dependency set.
pub(crate) fn column_dependencies<'a>(
    rows: &[Record],
    inputs: &'a BTreeMap<u32, ResolvedInput>,
    registry: &Registry,
) -> Result<(BTreeSet<AssetUid>, BTreeMap<AssetUid, &'a str>)> {
    let mut deps = BTreeSet::new();
    let mut models = BTreeMap::new();
    for row in rows {
        deps.extend(row.all_package_dependencies());
        // Extension fields may use names outside the scene's built-in list.
        for (key, value) in &row.components {
            for (field, kind) in registry.get(key)?.fields {
                if kind.contains("AssetUid")
                    || kind.starts_with("asset:")
                    || kind.contains("SoftAssetRef")
                {
                    collect_uids(&value[*field], &mut deps);
                }
            }
        }
        let Some(input) = inputs.get(&row.id) else {
            continue;
        };
        if let Some(rule) = &input.rule {
            rule.compile()?;
        }
        if let Some(model) = &input.model {
            ensure(
                input.rule.as_ref().map_or(1, |rule| rule.thresholds.len())
                    == model.definition.levels.len(),
                &format!("entity {}: LOD count mismatch", row.id),
            )?;
            models.insert(model.definition.uid, model.as_ref());
        }
        deps.extend(input.overrides.iter().map(|item| item.material));
    }
    for uid in models.keys() {
        deps.remove(uid);
    }
    let mut versions = BTreeMap::new();
    for (uid, model) in models {
        versions.insert(uid, model.version.as_str());
        deps.extend(crate::mesh_source::references(&model.definition));
    }
    Ok((deps, versions))
}

pub fn project_geometry(
    uid: AssetUid,
    version: String,
    asset: CookedAsset,
) -> Result<GeometryProjection> {
    let CookedAsset::Mesh(mesh) = asset else {
        return Err(Error(format!("{uid}: expected geometry")));
    };
    Ok(GeometryProjection {
        uid,
        version,
        info: mesh.geometry_info(),
    })
}

/// The source has been normalized by the document loader. Projection is pure:
/// it neither mutates the scene nor persists an instance override on the model.
pub fn resolve_inputs(
    doc: &Document,
    models: &BTreeMap<AssetUid, MeshDefinition>,
    mut load: impl FnMut(AssetUid) -> Result<GeometryProjection>,
) -> Result<BTreeMap<u32, ResolvedInput>> {
    let mut projections = BTreeMap::new();
    let mut descriptors = BTreeMap::<_, std::sync::Arc<ModelTableEntry>>::new();
    let mut result = BTreeMap::new();
    let file = doc.uid.to_string();
    for row in &doc.entities {
        let renderer = row.read::<MeshRendererSpec>()?.filter(|m| !m.mesh.is_nil());
        let lod = row.read::<LodSpec>()?;
        if renderer.is_none() && lod.is_none() {
            continue;
        }
        let mut resolved = ResolvedInput {
            model: None,
            overrides: vec![],
            range: lod.as_ref().map(|l| l.effective_range(None)),
            multiplier: lod.as_ref().map_or(1., |l| l.distance_scale),
            rule: lod
                .as_ref()
                .filter(|l| !l.levels.is_empty())
                .map(RuleTableEntry::from_lod),
        };
        if let Some(renderer) = renderer {
            let model = match descriptors.entry(renderer.mesh) {
                std::collections::btree_map::Entry::Occupied(e) => e.get().clone(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    let definition = models.get(&renderer.mesh).ok_or_else(|| {
                        Error(format!(
                            "{file} entity {}: missing {}",
                            row.id,
                            crate::mesh_source::model_path(renderer.mesh)
                        ))
                    })?;
                    definition.validate(&file, row.id)?;
                    let mut versions = Vec::with_capacity(definition.levels.len());
                    for (level, tier) in definition.levels.iter().enumerate() {
                        let uid = tier.geometry;
                        if let std::collections::btree_map::Entry::Vacant(slot) =
                            projections.entry(uid)
                        {
                            let item = load(uid).map_err(|e| {
                                Error(format!("{file} entity {} LOD {level}: {e}", row.id))
                            })?;
                            ensure(
                                item.uid == uid && !item.version.is_empty(),
                                "wrong geometry projection",
                            )?;
                            slot.insert(item);
                        }
                        let projection = &projections[&uid];
                        ensure(
                            projection.info.ranges.len() == tier.ranges.len(),
                            &format!(
                                "{file} entity {} LOD {level}: range count does not match geometry {uid}",
                                row.id
                            ),
                        )?;
                        versions.push(projection.version.clone());
                    }
                    let version = digest(
                        &serde_json::to_vec(&(versions, definition))
                            .map_err(|e| Error(e.to_string()))?,
                    );
                    e.insert(std::sync::Arc::new(ModelTableEntry {
                        version,
                        definition: definition.clone(),
                    }))
                    .clone()
                }
            };
            model
                .definition
                .validate_renderer(&file, row.id, &renderer)?;
            resolved = ResolvedInput::from_model(model, &renderer, lod.as_ref(), 1.)?;
        }
        result.insert(row.id, resolved);
    }
    Ok(result)
}

/// Shared release builder for disk packages, memory packages, cloud and analysis.
/// The caller has already resolved gameplay defaults on this exact snapshot.
pub fn release_map(
    uid: AssetUid,
    scene: &falx_runtime::fileloader::cooked::SceneAsset,
    registry: &AssetRegistry,
    platform: CookPlatform,
    mut geometry: impl FnMut(AssetUid) -> Result<CookedAsset>,
) -> Result<crate::partition::BuiltMap> {
    let doc = SceneToml::from_cooked(uid, scene);
    let inputs = resolve_inputs(&doc, &registry.models, |id| {
        let asset = geometry(id)?;
        let version = digest(&asset.encode()?);
        project_geometry(id, version, asset)
    })?;
    let version = digest(
        &serde_json::to_vec(&(
            MAP_VERSION,
            crate::partition::CELL_UID_NAMESPACE,
            COOKER_VERSION,
            platform,
            scene.lighting_path,
            &scene.post_process,
            &doc.0,
            &inputs,
        ))
        .map_err(|e| Error(e.to_string()))?,
    );
    let mut map = crate::partition::build_map(
        &doc,
        registry,
        platform,
        Purpose::Release,
        &version,
        &inputs,
    )?;
    map.entry.manifest.lighting_path = scene.lighting_path;
    map.entry.manifest.post_process = scene.post_process;
    Ok(map)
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
        files.len() == map.entry.manifest.cells.len() + 1,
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
