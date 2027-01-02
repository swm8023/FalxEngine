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

pub(crate) mod collision;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct GeometryProjection {
    pub uid: AssetUid,
    pub version: String,
    info: GeometryInfo,
    // Available while consuming a fresh projection. Never expand the service's
    // metadata cache with vertex buffers from render-only models.
    #[serde(skip)]
    mesh: Option<falx_runtime::fileloader::cooked::MeshAsset>,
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
        let (mut inputs, collisions) = self.resolve_geometry(&doc, assets, purpose, load)?;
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
            self,
            (&inputs, &collisions),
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
    purpose: Purpose,
) -> Result<(BTreeSet<AssetUid>, BTreeMap<AssetUid, &'a str>)> {
    use falx_runtime::{fileloader::ecs_asset::FalxComponent, physics::CollisionSource};
    let mut deps = BTreeSet::new();
    let mut models = BTreeMap::new();
    for source in rows {
        // An independent collision source is fully baked. Edit and Play keep
        // its version dependency for live replacement. Release needs the
        // render payload only if some other component actually references it.
        let mut filtered;
        let row = if purpose == Purpose::Release
            && source.components.contains_key(CollisionSource::KEY)
        {
            filtered = source.clone();
            filtered.components.remove(CollisionSource::KEY);
            &filtered
        } else {
            source
        };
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
        mesh: Some(mesh),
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
                            let mut item = load(uid).map_err(|e| {
                                Error(format!("{file} entity {} LOD {level}: {e}", row.id))
                            })?;
                            item.mesh = None;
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
    let cook = crate::partition::ColumnCook::new()?;
    let mut map = cook.build_map_incremental(
        &doc,
        registry,
        platform,
        Purpose::Release,
        &BTreeMap::new(),
        |id| {
            let asset = geometry(id)?;
            project_geometry(id, digest(&asset.encode()?), asset)
        },
    )?;
    map.entry.manifest.lighting_path = scene.lighting_path;
    map.entry.manifest.post_process = scene.post_process;
    Ok(map)
}
