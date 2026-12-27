//! Source files install every Entity. The hierarchy supplies authored domains
//! and inherited data layers directly, without generating or requesting Cells.
use super::{DataLayerMembership, SourceActivity, section_box::collect_streaming_sources};
use crate::{
    ecs::{Component, Entity},
    fileloader::{
        ecs_asset::Record,
        world_format::{GroupDesc, SpatialAxes},
    },
    foundation::math::{Mat4, Vec3},
    scene::{
        Children, Parent, World, WorldTransform,
        components::{CellBoxMode, CellBoxSpec},
    },
};
use std::collections::HashMap;

#[derive(Component, Clone, Copy)]
struct SourceDomain(Entity);

/// Build just the HLOD hierarchy from an open file. No additional file reads.
pub(super) fn source_groups(world: &World, records: &[Record]) -> Vec<GroupDesc> {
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
    match super::groups::build_and_validate_groups(records, &[], &Default::default(), &names) {
        Ok(groups) => groups,
        Err(error) => {
            // An author may still be assembling a group. Keep the file editable.
            log::warn!("incomplete source HLOD: {error}");
            Vec::new()
        }
    }
}

/// Resolve file-local inheritance once, before the file is attached to a Level.
/// The spawn pass has already written each row's own data layers.
pub(crate) fn install_domains(world: &mut World, entities: &[Entity]) {
    let Some(state) = world.streaming_state() else {
        return;
    };
    let has_layers = !state.data_layer_name_to_id.is_empty();
    if !entities.iter().any(|&e| {
        world.ecs.get::<CellBoxSpec>(e).is_some()
            || (has_layers
                && world
                    .ecs
                    .get::<DataLayerMembership>(e)
                    .is_some_and(|layers| !layers.layer_ids.is_empty()))
    }) {
        return;
    }

    // Visit parents first, independent of record order. Each edge is walked
    // once even for a deeply nested file.
    let mut stack: Vec<_> = entities
        .iter()
        .copied()
        .filter(|&e| world.ecs.get::<Parent>(e).is_none())
        .collect();
    while let Some(entity) = stack.pop() {
        let parent = world.ecs.get::<Parent>(entity).map(|p| p.parent());
        let mut inherited = Vec::new();
        if let Some(layers) = parent.and_then(|e| world.ecs.get::<DataLayerMembership>(e)) {
            inherited.extend_from_slice(&layers.layer_ids);
        }
        let domain = if let Some(spec) = world.ecs.get::<CellBoxSpec>(entity) {
            if let Some(state) = world.streaming_state() {
                inherited.extend(state.resolve_data_layer_ids(&spec.data_layers));
            }
            (spec.mode == CellBoxMode::Manual && !spec.always_loaded && spec.load_range.is_some())
                .then_some(SourceDomain(entity))
        } else {
            parent.and_then(|e| world.ecs.get::<SourceDomain>(e).copied())
        };
        if let Some(mut layers) = world.ecs.get_mut::<DataLayerMembership>(entity)
            && (!inherited.is_empty() || layers.layer_ids.len() > 1)
        {
            if layers.layer_ids.is_empty() {
                layers.layer_ids = inherited;
            } else {
                layers.layer_ids.extend(inherited);
            }
            layers.layer_ids.sort_unstable();
            layers.layer_ids.dedup();
        }
        if let Some(domain) = domain {
            world
                .ecs
                .entity_mut(entity)
                .insert((domain, SourceActivity(false)));
        }
        if let Some(children) = world.ecs.get::<Children>(entity) {
            stack.extend(children.iter().copied());
        }
    }
}

fn distance(
    bounds: Option<(Mat4, Vec3, Vec3)>,
    model: Mat4,
    eye: [f32; 3],
    axes: SpatialAxes,
) -> f32 {
    let eye = Vec3::from_array(eye);
    let mut delta = if let Some((inverse, min, max)) = bounds {
        let local = inverse.transform_point3(eye);
        model.transform_vector3(local - local.clamp(min, max))
    } else {
        eye - model.w_axis.truncate()
    };
    if axes == SpatialAxes::Xz {
        delta.y = 0.;
    }
    delta.length()
}

pub(super) fn step_domains(world: &mut World) {
    if world
        .ecs
        .query::<&SourceDomain>()
        .iter(&world.ecs)
        .next()
        .is_none()
    {
        return;
    }
    let sources = collect_streaming_sources(world);
    let Some(state) = world.streaming_state() else {
        return;
    };
    let axes = state.manifest.spatial_axes;
    let scale = state.global_radius_scale;
    let all = state.load_all_override;
    let mut active = HashMap::new();
    for (entity, spec, transform, previous) in world
        .ecs
        .query::<(Entity, &CellBoxSpec, &WorldTransform, &SourceActivity)>()
        .iter(&world.ecs)
    {
        let Some(load) = spec.load_range else {
            continue;
        };
        let threshold = if previous.0 {
            spec.unload_range.unwrap_or(load)
        } else {
            load
        };
        let on = all || {
            let bounds = spec.bounds_override.map(|(min, max)| {
                (
                    transform.model.inverse(),
                    Vec3::from_array(min),
                    Vec3::from_array(max),
                )
            });
            sources.iter().any(|&(eye, k)| {
                distance(bounds, transform.model, eye, axes) <= threshold * k * scale
            })
        };
        active.insert(entity, on);
    }
    for (owner, mut activity) in world
        .ecs
        .query::<(&SourceDomain, &mut SourceActivity)>()
        .iter_mut(&mut world.ecs)
    {
        let on = *active.get(&owner.0).unwrap_or(&false);
        if activity.0 != on {
            activity.0 = on;
        }
    }
}
