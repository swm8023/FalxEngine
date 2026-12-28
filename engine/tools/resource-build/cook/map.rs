//! Project geometry once per source UID. Use the same model and slot semantics
//! for source import, map Cook, and the editor's effective-material view.
use super::*;
use falx_runtime::{
    fileloader::{cooked::GeometryInfo, ecs_asset::Document, world_format::cell_codec::*},
    foundation::ensure,
    scene::components::{LodSpec, MeshDefinition, MeshLodDefaults, MeshRendererSpec},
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
            range: lod.as_ref().map(|l| l.lod_range),
            multiplier: 1.,
            rule: lod
                .as_ref()
                .filter(|l| !l.levels.is_empty())
                .map(RuleTableEntry::from_lod),
        };
        if let Some(renderer) = renderer {
            let count =
                (renderer.lod_meshes.len() + 1).max(lod.as_ref().map_or(0, |l| l.levels.len()));
            let mut geometry = Vec::with_capacity(count);
            for level in 0..count {
                let uid = renderer.mesh_for_lod(level).ok_or_else(|| {
                    Error(format!(
                        "{file} entity {} LOD {level}: missing mesh",
                        row.id
                    ))
                })?;
                if let std::collections::btree_map::Entry::Vacant(slot) = projections.entry(uid) {
                    let item = load(uid)
                        .map_err(|e| Error(format!("{file} entity {} LOD {level}: {e}", row.id)))?;
                    ensure(
                        item.uid == uid && !item.version.is_empty(),
                        "wrong geometry projection",
                    )?;
                    slot.insert(item);
                }
                geometry.push(uid);
            }
            // The projection cache lives for one map version. A base mesh can be
            // reused in different tier orders. Instance overrides do not split it.
            let profile = MeshLodDefaults::from_lod(lod.as_ref());
            let key = (
                geometry,
                serde_json::to_vec(&profile).map_err(|e| Error(e.to_string()))?,
            );
            let model = match descriptors.entry(key) {
                std::collections::btree_map::Entry::Occupied(e) => e.get().clone(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    let definition = MeshDefinition::from_renderer(
                        &file,
                        row.id,
                        &renderer,
                        lod.as_ref(),
                        |id| projections.get(&id).map(|p| &p.info),
                    )?;
                    let versions: Vec<_> = e
                        .key()
                        .0
                        .iter()
                        .map(|uid| &projections[uid].version)
                        .collect();
                    let version = digest(
                        &serde_json::to_vec(&(versions, &definition))
                            .map_err(|e| Error(e.to_string()))?,
                    );
                    e.insert(std::sync::Arc::new(ModelTableEntry {
                        version,
                        definition,
                    }))
                    .clone()
                }
            };
            resolved = ResolvedInput::from_model(model, &renderer, None, 1.)?;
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
