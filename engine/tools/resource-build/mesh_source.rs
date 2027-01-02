//! Logical models live beside source geometry. Only their referenced geometry
//! and materials are loadable resources. Maps intern model data in each Cell.
use falx_runtime::{
    fileloader::{
        cooked::{GeometryInfo, SceneAsset},
        uid::AssetUid,
    },
    foundation::{Error, Result, ensure},
    scene::components::{MeshDefinition, MeshRendererSpec},
};

pub fn model_path(uid: AssetUid) -> String {
    format!("assets/meshes/{uid}.mesh.toml")
}

pub fn parse_model(path: &str, bytes: &[u8]) -> Result<MeshDefinition> {
    let model: MeshDefinition = toml::from_slice(bytes)
        .map_err(|e| Error(format!("{path}: invalid Mesh definition: {e}")))?;
    ensure(
        path == model_path(model.uid),
        &format!("{path}: expected {}", model_path(model.uid)),
    )?;
    model.validate(path, 0)?;
    Ok(model)
}

pub fn encode_model(model: &MeshDefinition) -> Result<Vec<u8>> {
    model.validate(&model_path(model.uid), 0)?;
    crate::compact_toml::to_compact_toml_bytes_raw(model)
}

/// Create a single-level model at import time, including named material slots.
pub fn geometry_model(uid: AssetUid, info: &GeometryInfo) -> Result<MeshDefinition> {
    MeshDefinition::from_geometries(&model_path(uid), 0, uid, &[uid], None, |_| Some(info))
}

/// Rebuild imported geometry bindings. A manually composed multi-level model
/// owns its mappings. Reimport only updates the generated one-geometry sources.
pub fn import_definitions(
    store: &dyn crate::store::WorkspaceStore,
    registry: &crate::registry::AssetRegistry,
    source: &str,
) -> Result<std::collections::BTreeMap<String, Vec<u8>>> {
    refresh_definitions(store, registry, source, None)
}

/// For explicit importer edits, compare projections of the same source with
/// both metadata revisions. Only changed importer slots replace model values.
pub fn refresh_definitions(
    store: &dyn crate::store::WorkspaceStore,
    registry: &crate::registry::AssetRegistry,
    source: &str,
    previous_meta: Option<&[u8]>,
) -> Result<std::collections::BTreeMap<String, Vec<u8>>> {
    use crate::meta::AssetMeta;
    use falx_runtime::fileloader::uid::ResourceKind;
    let path = format!("{source}.meta");
    let meta = AssetMeta::parse(&path, &store.read_file(&path)?)?
        .model
        .unwrap_or_default();
    let old = previous_meta
        .map(|bytes| AssetMeta::parse(&path, bytes))
        .transpose()?
        .and_then(|m| m.model);
    // Project every root and sub-asset from one decode, without cloning vertices.
    let mut imported = crate::import_model_source(
        source,
        &store.read_file(source)?,
        meta.scale,
        meta.generate_tangents,
        &|path| store.read_file(path).ok(),
    )?;
    let mut outputs = std::collections::BTreeMap::new();
    for record in registry
        .records
        .values()
        .filter(|r| r.source_file == source && r.kind == ResourceKind::Mesh)
    {
        let uid = record.uid;
        let prior = registry.model(uid);
        if prior.is_some_and(|m| m.levels.len() != 1 || m.levels[0].geometry != uid) {
            continue;
        }
        let index = record.sub_index.unwrap_or(0) as usize;
        let mesh = imported
            .meshes
            .get_mut(index)
            .ok_or_else(|| Error(format!("{source}: missing mesh sub-asset index {index}")))?;
        crate::hybrid_cache::resolve_geometry(
            crate::hybrid_cache::source_geometry(source, index),
            &mut mesh.mesh,
            &meta,
            &|path| store.read_file(path),
            &mut |path, bytes| store.publish_immutable(path, bytes),
        )?;
        let project = |meta| geometry_model(uid, &crate::cook::imported_geometry(mesh, meta));
        let mut model = project(&meta)?;
        let baseline = old.as_ref().map(project).transpose()?;
        if let Some(old) = prior {
            model.cluster_rendering = old.cluster_rendering;
            model.lod = old.lod.clone();
            for slot in &mut model.slots {
                if let Some(previous) = old.slots.iter().find(|s| s.id == slot.id) {
                    // The source model owns the artist's slot choices after import.
                    slot.display_name.clone_from(&previous.display_name);
                    let importer_changed = baseline
                        .as_ref()
                        .and_then(|m| m.slots.iter().find(|s| s.id == slot.id))
                        .is_some_and(|initial| initial.default_material != slot.default_material);
                    if !importer_changed {
                        slot.default_material = previous.default_material;
                    }
                }
            }
            model.levels[0].exceptions = old.levels[0]
                .exceptions
                .iter()
                .filter(|s| model.levels[0].ranges.contains(&s.id))
                .cloned()
                .collect();
        }
        if Some(&model) != prior {
            outputs.insert(model_path(uid), encode_model(&model)?);
        }
    }
    Ok(outputs)
}

pub fn references(model: &MeshDefinition) -> impl Iterator<Item = AssetUid> + '_ {
    model.levels.iter().map(|level| level.geometry).chain(
        model
            .slots
            .iter()
            .chain(model.levels.iter().flat_map(|l| &l.exceptions))
            .filter_map(|slot| slot.default_material),
    )
}

/// The authoring and preview records have the same identity. Intern a model
/// once per scene, leaving the World to resolve its effective rules and draws.
pub fn project_scene(
    scene: &mut SceneAsset,
    mut lookup: impl FnMut(AssetUid) -> Result<Option<MeshDefinition>>,
) -> Result<()> {
    let mut models = std::collections::BTreeMap::new();
    for row in &scene.entities {
        let Some(renderer) = row.read::<MeshRendererSpec>()?.filter(|m| !m.mesh.is_nil()) else {
            continue;
        };
        let uid = renderer.mesh;
        let model = match models.entry(uid) {
            std::collections::btree_map::Entry::Occupied(value) => value.into_mut(),
            std::collections::btree_map::Entry::Vacant(value) => {
                value.insert(lookup(uid)?.ok_or_else(|| {
                    Error(format!(
                        "{} entity {}: missing {}",
                        scene.name,
                        row.id,
                        model_path(uid)
                    ))
                })?)
            }
        };
        model.validate_renderer(&scene.name, row.id, &renderer)?;
    }
    scene.models = models;
    Ok(())
}
