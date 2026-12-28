//! Projection used by the structural Cell commit system. File-local numbers
//! never escape the call. On success each installed renderer owns one retain.
use crate::{
    ecs::{EcsWorld, Entity},
    fileloader::{
        ecs_asset::PersistentId,
        world_format::cell_codec::{DecodedCell, RuleTableEntry},
    },
    foundation::{Error, Result, binary::sha256, ensure, math::Vec3},
    scene::{
        CompactMeshRenderer, LocalTransform, Lod, LodCutNode, LodTierRef, MeshDescriptors,
        MeshRenderer, World, WorldTransform,
        components::MeshRendererSpec,
        streaming::lod_cut::rules::{LodRuleTable, RuleEdit},
    },
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

fn missing() -> Error {
    Error("invalid Cell model, rule or assignment index".into())
}

/// Call within the World Schedule after creating a file's base entities, before
/// publishing their activation. The row order is DecodedCell::cell.entities.
/// Pass None for a deleted or detached row. This only accepts fresh destinations.
/// The caller owns rollback of the base entities if any part of the commit fails.
pub fn install_cell_models(
    ecs: &mut EcsWorld,
    platform: &str,
    cell: &DecodedCell,
    entities: &[Option<Entity>],
) -> Result<()> {
    ensure(
        entities.len() == cell.instances.len() && entities.len() == cell.cell.entities.len(),
        "Cell destination count mismatch",
    )?;
    if cell.models.is_empty() && cell.instances.iter().all(|item| item.model.is_none()) {
        return Ok(());
    }
    let rules = cell
        .rules
        .iter()
        .map(RuleTableEntry::compile)
        .collect::<Result<Vec<_>>>()?;
    let defaults = cell
        .models
        .iter()
        .map(|m| {
            let lod = &m.definition.lod;
            (!lod.thresholds.is_empty())
                .then(|| RuleTableEntry::from_defaults(lod).compile())
                .transpose()
        })
        .collect::<Result<Vec<_>>>()?;

    // Resolve every fallible row before touching any existing World ownership.
    let mut seen = HashSet::new();
    let mut pending = Vec::new();
    let mut tier_sets = HashMap::<(u32, Option<u32>), Arc<[LodTierRef]>>::new();
    for ((dest, local), row) in entities
        .iter()
        .zip(&cell.instances)
        .zip(&cell.cell.entities)
    {
        let (Some(entity), Some(index)) = (*dest, local.model) else {
            continue;
        };
        ensure(
            ecs.get_entity(entity).is_ok()
                && seen.insert(entity)
                && ecs
                    .get::<PersistentId>(entity)
                    .is_none_or(|id| id.0 == row.id)
                && ecs.get::<CompactMeshRenderer>(entity).is_none()
                && ecs.get::<MeshRenderer>(entity).is_none()
                && ecs.get::<LodCutNode>(entity).is_none(),
            "invalid or occupied Cell model destination",
        )?;
        let definition = &cell
            .models
            .get(index as usize)
            .ok_or_else(missing)?
            .definition;
        let mut spec = row.require::<MeshRendererSpec>()?;
        spec.material_overrides = match local.overrides {
            Some(i) => cell.overrides.get(i as usize).ok_or_else(missing)?.clone(),
            None => Vec::new(),
        };
        definition.validate_renderer(&cell.cell.name, row.id, &spec)?;
        let rule = local
            .rule
            .map(|i| cell.rules.get(i as usize).ok_or_else(missing))
            .transpose()?;
        ensure(
            rule.map_or(1, |r| r.thresholds.len()) == definition.levels.len()
                && local.multiplier.is_finite()
                && local.multiplier > 0.
                && local.range.is_none_or(|r| r.is_finite() && r > 0.),
            "invalid Cell selection parameters",
        )?;
        let lod = row.read::<Lod>()?.unwrap_or_default();
        let node = if rule.is_some()
            || local.range.is_some()
            || lod.represents_group.is_some()
            || lod.parent_group.is_some()
        {
            let metric = rule.map_or(lod.metric, |r| r.metric);
            let tiers = tier_sets.entry((index, local.rule)).or_insert_with(|| {
                definition
                    .levels
                    .iter()
                    .enumerate()
                    .map(|(i, level)| {
                        World::build_lod_tier_ref(
                            metric,
                            rule.map_or(0., |r| r.hysteresis),
                            rule.map_or(0., |r| r.preload),
                            level.geometry,
                            Vec::new(),
                            rule.map_or(f32::MAX, |r| r.thresholds[i]),
                        )
                    })
                    .collect()
            });
            let pos = ecs
                .get::<WorldTransform>(entity)
                .map(|wt| wt.model.w_axis.truncate())
                .or_else(|| {
                    ecs.get::<LocalTransform>(entity)
                        .map(|lt| Vec3::from_array(lt.0.translation))
                })
                .unwrap_or(Vec3::ZERO);
            let min = Vec3::from_array(definition.aabb_min);
            let max = Vec3::from_array(definition.aabb_max);
            let (own_center, own_radius, use_live_transform) = match lod.bounds_override {
                Some((center, radius)) => (
                    Vec3::from_array(cell.cell.local_offset.point(center)),
                    radius,
                    false,
                ),
                None => (pos, (max - min).length() * 0.5, true),
            };
            Some(LodCutNode {
                own_center,
                own_radius,
                use_live_transform,
                parent_group_id: lod.parent_group,
                represents_group: lod.represents_group,
                metric,
                entry_lod: rule.map_or(0, |r| r.entry),
                target_lod: None,
                active_lod: None,
                reported_ready_as_child: false,
                reported_ready_as_proxy: false,
                max_range: local.range.unwrap_or(f32::MAX),
                tiers: tiers.clone(),
                leased_lods: Default::default(),
            })
        } else {
            None
        };
        pending.push((entity, index as usize, spec, node, local));
    }
    if pending.is_empty() {
        return Ok(());
    }

    ecs.init_resource::<MeshDescriptors>();
    ecs.init_resource::<LodRuleTable>();
    let remap = ecs.resource_mut::<MeshDescriptors>().remap(
        &cell.cell.name,
        platform,
        cell.models.iter().map(|m| {
            let version = u64::from_le_bytes(sha256(m.version.as_bytes())[..8].try_into().unwrap());
            (version, m.definition.clone())
        }),
    )?;
    let mut installed = Vec::with_capacity(pending.len());
    let mut edits = Vec::with_capacity(pending.len());
    let result = (|| -> Result<()> {
        for (entity, index, spec, node, local) in pending {
            let handle = remap.handle(index).ok_or_else(missing)?;
            CompactMeshRenderer::install(ecs, entity, handle, spec)?;
            installed.push(entity);
            if let Some(node) = node {
                let max_range = node.max_range;
                ecs.entity_mut(entity).insert(node);
                if let Some(i) = local.rule {
                    let rule = &rules[i as usize];
                    let default = defaults[index].as_ref().unwrap_or(rule);
                    edits.push(RuleEdit::Mount {
                        entity,
                        source: handle.rule_source(),
                        rule: default.clone(),
                        max_range,
                        scale: local.multiplier,
                    });
                    if default != rule {
                        edits.push(RuleEdit::Override {
                            entity,
                            rule: Some(rule.clone()),
                        });
                    }
                }
            }
        }
        Ok(())
    })();
    ecs.resource_mut::<MeshDescriptors>().release(remap)?;
    if let Err(error) = result {
        for e in installed {
            ecs.entity_mut(e).remove::<LodCutNode>();
            CompactMeshRenderer::remove(ecs, e);
        }
        return Err(error);
    }
    let mut table = ecs.resource_mut::<LodRuleTable>();
    for edit in edits {
        table.queue(edit);
    }
    Ok(())
}
