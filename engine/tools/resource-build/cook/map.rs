//! Project geometry once per source UID. Use the same model and slot semantics
//! for source import, map Cook, and the editor's effective-material view.
use super::*;
use falx_runtime::{
    fileloader::{cooked::GeometryInfo, ecs_asset::Document, world_format::cell_codec::*},
    foundation::ensure,
    scene::components::{LodSpec, MeshDefinition, MeshRendererSpec},
};

#[derive(serde::Serialize, serde::Deserialize)]
pub struct GeometryProjection {
    pub uid: AssetUid,
    pub version: String,
    info: GeometryInfo,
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
