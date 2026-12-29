//! Source files install every Entity. The hierarchy supplies authored domains
//! and inherited data layers directly, without generating or requesting Cells.
use super::{
    CellMembership, DataLayerMembership, SourceActivity, cell_box::collect_streaming_sources,
};
use crate::{
    ecs::{Changed, Component, EcsWorld, EcsWorldExt, Entity, Or, With, query::QueryState},
    fileloader::{
        ecs_asset::Record,
        uid::AssetUid,
        world_format::{GroupDesc, SpatialAxes},
    },
    foundation::math::{Affine3, Vec3},
    scene::{
        Children, Parent, World, WorldTransform,
        components::{CellBox, CellBoxMode, DataLayersSpec, MeshDefinition, MeshRendererSpec},
    },
};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Component, Clone, Copy, PartialEq, Eq)]
struct SourceDomain(Entity);

/// Build just the HLOD hierarchy from an open file. No additional file reads.
pub(super) fn source_groups(
    world: &World,
    records: &[Record],
    models: &BTreeMap<AssetUid, MeshDefinition>,
) -> Vec<GroupDesc> {
    if !records.iter().any(|row| {
        row.components
            .get("falx.lod")
            .is_some_and(|value| value.get("represents_group").is_some())
    }) {
        return Vec::new();
    }
    let names = world
        .streaming_state()
        .map(|s| {
            s.data_layer_name_to_id
                .iter()
                .map(|(k, &v)| (k.clone(), v))
                .collect()
        })
        .unwrap_or_default();
    let inherited_range = |row: &Record| {
        let renderer = row.read::<MeshRendererSpec>().ok()??;
        models.get(&renderer.mesh)?.lod.lod_range
    };
    match super::groups::build_and_validate_groups(
        records,
        &[],
        &Default::default(),
        &names,
        inherited_range,
    ) {
        Ok(groups) => groups,
        Err(error) => {
            // An author may still be assembling a group. Keep the file editable.
            log::warn!("incomplete source HLOD: {error}");
            Vec::new()
        }
    }
}

/// Resolve file-local inheritance after attaching roots to a Level. Cells with no
/// authored layers or domains need neither a hierarchy walk nor extra columns.
pub(crate) fn install_domains(world: &mut World, entities: &[Entity]) {
    if world.streaming_state().is_none()
        || !entities.iter().any(|&e| {
            world.ecs.get::<CellBox>(e).is_some() || world.ecs.get::<DataLayersSpec>(e).is_some()
        })
    {
        return;
    }
    let mut stack: Vec<_> = entities
        .iter()
        .copied()
        .filter(|&e| local_parent(&world.ecs, e).is_none())
        .collect();
    propagate_domains(world, &mut stack);
}

fn local_parent(ecs: &EcsWorld, entity: Entity) -> Option<Entity> {
    let parent = ecs.get::<Parent>(entity)?.parent();
    // Attaching a file to its placement determines the transform, but its
    // own domain must never inherit a layer from the parent file.
    ecs.get::<CellMembership>(entity)
        .is_none_or(|cell| Some(cell) == ecs.get::<CellMembership>(parent))
        .then_some(parent)
}

fn propagate_domains(world: &mut World, stack: &mut Vec<Entity>) {
    let mut sources = None;
    while let Some(entity) = stack.pop() {
        let parent = local_parent(&world.ecs, entity);
        let mut ids = Vec::new();
        if let Some(layers) = parent.and_then(|e| world.ecs.get::<DataLayerMembership>(e)) {
            ids.extend_from_slice(&layers.layer_ids);
        }
        let state = world.ecs.resource::<super::WorldStreamingState>();
        let spec = world.ecs.get::<CellBox>(entity);
        let local_names = world
            .ecs
            .get::<DataLayersSpec>(entity)
            .into_iter()
            .flat_map(|s| &s.layers)
            .chain(spec.into_iter().flat_map(|s| &s.data_layers));
        ids.extend(local_names.filter_map(|n| state.data_layer_name_to_id.get(n).copied()));
        ids.sort_unstable();
        ids.dedup();
        let domain = if let Some(spec) = spec {
            (spec.mode == CellBoxMode::Manual && !spec.always_loaded && spec.load_range.is_some())
                .then_some(SourceDomain(entity))
        } else {
            parent.and_then(|e| world.ecs.get::<SourceDomain>(e).copied())
        };

        let current = world.ecs.get::<DataLayerMembership>(entity);
        if ids.is_empty() {
            if current.is_some() {
                world.ecs.entity_mut(entity).remove::<DataLayerMembership>();
            }
        } else if current.is_none_or(|m| m.layer_ids != ids) {
            world
                .ecs
                .entity_mut(entity)
                .insert(DataLayerMembership { layer_ids: ids });
        }
        if world.ecs.get::<SourceDomain>(entity).copied() != domain {
            if let Some(domain) = domain {
                // A new domain may arrive *after* the scheduled domain pass.
                // Resolve its root against the frozen sources now. Descendants
                // are installed parent-first and inherit that decision.
                let on = if domain.0 == entity {
                    let sources = sources.get_or_insert_with(|| collect_streaming_sources(world));
                    world
                        .ecs
                        .get::<WorldTransform>(entity)
                        .is_some_and(|transform| {
                            domain_active(
                                world.ecs.get::<CellBox>(entity).unwrap(),
                                transform,
                                false,
                                sources,
                                world.ecs.resource::<super::WorldStreamingState>(),
                            )
                        })
                } else {
                    world
                        .ecs
                        .get::<SourceActivity>(domain.0)
                        .is_some_and(|v| v.0)
                };
                world
                    .ecs
                    .entity_mut(entity)
                    .insert((domain, SourceActivity(on)));
            } else {
                world
                    .ecs
                    .entity_mut(entity)
                    .remove::<(SourceDomain, SourceActivity)>();
            }
        }
        if let Some(children) = world.ecs.get::<Children>(entity) {
            stack.extend(
                children
                    .iter()
                    .copied()
                    .filter(|&e| local_parent(&world.ecs, e) == Some(entity)),
            );
        }
    }
}

type DomainInputs = Or<(
    With<CellBox>,
    With<DataLayersSpec>,
    With<SourceDomain>,
    With<DataLayerMembership>,
)>;
type DomainChanges = Or<(Changed<Parent>, Changed<CellBox>, Changed<DataLayersSpec>)>;
type DomainRoots = (
    Entity,
    &'static CellBox,
    Option<&'static WorldTransform>,
    &'static SourceActivity,
);

struct DomainWork {
    inputs: QueryState<Entity, DomainInputs>,
    changed: QueryState<Entity, DomainChanges>,
    roots: QueryState<DomainRoots>,
    members: QueryState<(&'static SourceDomain, &'static mut SourceActivity)>,
    dirty: HashSet<Entity>,
    stack: Vec<Entity>,
    active: HashMap<Entity, bool>,
}

impl DomainWork {
    fn new(ecs: &mut EcsWorld) -> Self {
        Self {
            inputs: ecs.query_filtered(),
            changed: ecs.query_filtered(),
            roots: ecs.query(),
            members: ecs.query(),
            dirty: HashSet::new(),
            stack: Vec::new(),
            active: HashMap::new(),
        }
    }

    fn refresh(&mut self, world: &mut World) {
        if self.inputs.iter(&world.ecs).next().is_none() {
            return;
        }
        self.dirty.clear();
        self.dirty.extend(self.changed.iter(&world.ecs));
        self.dirty.extend(
            world
                .ecs
                .removed::<Parent>()
                .chain(world.ecs.removed::<CellBox>())
                .chain(world.ecs.removed::<DataLayersSpec>())
                .filter(|&e| world.ecs.contains_entity(e)),
        );
        'roots: for &root in &self.dirty {
            let mut cursor = root;
            while let Some(parent) = local_parent(&world.ecs, cursor) {
                if self.dirty.contains(&parent) {
                    continue 'roots;
                }
                cursor = parent;
            }
            self.stack.push(root);
        }
        propagate_domains(world, &mut self.stack);
    }
}

fn distance(
    bounds: Option<(Affine3, Vec3, Vec3)>,
    model: Affine3,
    eye: [f32; 3],
    axes: SpatialAxes,
) -> f32 {
    let eye = Vec3::from_array(eye);
    let mut delta = if let Some((inverse, min, max)) = bounds {
        let local = inverse.transform_point3(eye);
        model.transform_vector3(local - local.clamp(min, max))
    } else {
        eye - model.translation
    };
    if axes == SpatialAxes::Xz {
        delta.y = 0.;
    }
    delta.length()
}

fn domain_active(
    spec: &CellBox,
    transform: &WorldTransform,
    previous: bool,
    sources: &[([f32; 3], f32)],
    state: &super::WorldStreamingState,
) -> bool {
    let Some(load) = spec.load_range else {
        return false;
    };
    let threshold = if previous {
        spec.unload_range.unwrap_or(load)
    } else {
        load
    };
    state.load_all_override || {
        let bounds = spec.bounds_override.map(|(min, max)| {
            (
                transform.model.inverse(),
                Vec3::from_array(min),
                Vec3::from_array(max),
            )
        });
        sources.iter().any(|&(eye, k)| {
            distance(bounds, transform.model, eye, state.manifest.spatial_axes)
                <= threshold * k * state.global_radius_scale
        })
    }
}

pub(super) fn step_domains(world: &mut World) {
    if world.streaming_state().is_none() {
        return;
    }
    let mut work = super::Scratch::<DomainWork>::take(&mut world.ecs)
        .unwrap_or_else(|| Box::new(DomainWork::new(&mut world.ecs)));
    work.refresh(world);
    if work.members.iter(&world.ecs).next().is_none() {
        super::Scratch::put(&mut world.ecs, work);
        return;
    }
    let sources = collect_streaming_sources(world);
    let state = world.ecs.resource::<super::WorldStreamingState>();
    work.active.clear();
    for (entity, spec, transform, previous) in work.roots.iter(&world.ecs) {
        let on = transform.is_some_and(|t| domain_active(spec, t, previous.0, &sources, state));
        if previous.0 != on {
            work.active.insert(entity, on);
        }
    }
    if !work.active.is_empty() {
        for (owner, mut activity) in work.members.iter_mut(&mut world.ecs) {
            if let Some(&on) = work.active.get(&owner.0) {
                activity.0 = on;
            }
        }
    }
    super::Scratch::put(&mut world.ecs, work);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        foundation::WorldId,
        scene::components::{LodSpec, mesh_definition::tests::tower},
    };

    #[test]
    fn automatic_split_inherits_model_range_before_instance_or_group_override() {
        let (model, renderer) = tower();
        let models = BTreeMap::from([(model.uid, model)]);
        let world = World::new(WorldId(97));
        let proxy = Record::new(1);
        let mut child = Record::new(2);
        child.put(renderer);
        let split = |range, threshold| {
            let mut proxy = proxy.clone();
            let mut child = child.clone();
            proxy.put(LodSpec {
                represents_group: Some(1),
                split_threshold: threshold,
                ..Default::default()
            });
            child.put(LodSpec {
                parent_group: Some(1),
                lod_range: range,
                distance_scale: 2.,
                ..Default::default()
            });
            source_groups(&world, &[proxy, child], &models)[0].enter_threshold
        };
        assert_eq!(split(None, None), 300.);
        assert_eq!(split(Some(90.), None), 90.);
        assert_eq!(split(Some(90.), Some(40.)), 40.);
    }
}
