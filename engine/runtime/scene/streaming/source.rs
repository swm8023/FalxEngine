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
        Parent, World, WorldTransform,
        components::{CellBoxMode, CellBoxSpec, DataLayersSpec},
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

/// Resolve inheritance once per file after all parent links have been installed.
pub(crate) fn install_domains(world: &mut World, entities: &[Entity]) {
    if world.streaming_state().is_none() {
        return;
    }
    for &entity in entities {
        let mut layers = Vec::new();
        let mut domain = None;
        let mut node = Some(entity);
        while let Some(e) = node {
            if let Some(spec) = world.ecs.get::<DataLayersSpec>(e) {
                if let Some(state) = world.streaming_state() {
                    layers.extend(state.resolve_data_layer_ids(&spec.layers));
                }
            }
            if let Some(spec) = world.ecs.get::<CellBoxSpec>(e) {
                if let Some(state) = world.streaming_state() {
                    layers.extend(state.resolve_data_layer_ids(&spec.data_layers));
                }
                if domain.is_none() {
                    domain = Some((
                        e,
                        spec.mode == CellBoxMode::Manual
                            && !spec.always_loaded
                            && spec.load_range.is_some(),
                    ));
                }
            }
            node = world.ecs.get::<Parent>(e).map(|p| p.parent());
        }
        if !layers.is_empty() {
            layers.sort_unstable();
            layers.dedup();
            world
                .ecs
                .entity_mut(entity)
                .insert(DataLayerMembership { layer_ids: layers });
        }
        if let Some((owner, true)) = domain {
            world
                .ecs
                .entity_mut(entity)
                .insert((SourceDomain(owner), SourceActivity(false)));
        }
    }
}

fn distance(
    bounds: Option<([f32; 3], [f32; 3])>,
    model: Mat4,
    eye: [f32; 3],
    axes: SpatialAxes,
) -> f32 {
    let p = model.inverse().transform_point3(Vec3::from_array(eye));
    let nearest = bounds.map_or(Vec3::ZERO, |(min, max)| {
        p.clamp(Vec3::from_array(min), Vec3::from_array(max))
    });
    let mut delta = model.transform_vector3(p - nearest);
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
        let on = all
            || sources.iter().any(|&(eye, k)| {
                distance(spec.bounds_override, transform.model, eye, axes) <= threshold * k * scale
            });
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
