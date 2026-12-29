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
        LocalTransform, Lod, LodCutNode, LodTierRef, MeshDescriptors, MeshRenderer, World,
        WorldTransform,
        components::{MeshDefinition, MeshRendererSpec},
        streaming::lod_cut::rules::{LodRuleTable, RuleEdit},
    },
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[allow(clippy::too_many_arguments)]
fn build_node(
    ecs: &EcsWorld,
    entity: Entity,
    definition: &MeshDefinition,
    lod: &Lod,
    rule: Option<&RuleTableEntry>,
    range: Option<f32>,
    offset: crate::foundation::Transform,
    tiers: &mut Option<Arc<[LodTierRef]>>,
) -> Option<LodCutNode> {
    if rule.is_some()
        || range.is_some()
        || lod.represents_group.is_some()
        || lod.parent_group.is_some()
    {
        let metric = rule.map_or(lod.metric, |r| r.metric);
        let tiers = tiers.get_or_insert_with(|| {
            definition
                .levels
                .iter()
                .enumerate()
                .map(|(i, _)| {
                    World::build_lod_tier_ref(
                        metric,
                        rule.map_or(0., |r| r.hysteresis),
                        rule.map_or(0., |r| r.preload),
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
            Some((center, radius)) => (Vec3::from_array(offset.point(center)), radius, false),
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
            max_range: range.unwrap_or(f32::MAX),
            tiers: tiers.clone(),
            leased_lods: Default::default(),
        })
    } else {
        None
    }
}

/// Install a source model using exactly the same descriptors, tiers and rules as a cooked Cell.
pub fn install_source_model(
    ecs: &mut EcsWorld,
    entity: Entity,
    definition: &MeshDefinition,
    spec: MeshRendererSpec,
    instance: Option<&Lod>,
) -> Result<()> {
    let digest = sha256(&serde_json::to_vec(definition).map_err(|e| Error(e.to_string()))?);
    let version = u64::from_le_bytes(digest[..8].try_into().unwrap());
    install_source_revision(
        ecs,
        entity,
        definition,
        spec,
        instance,
        version,
        Default::default(),
    )
}

pub(crate) fn install_source_revision(
    ecs: &mut EcsWorld,
    entity: Entity,
    definition: &MeshDefinition,
    spec: MeshRendererSpec,
    instance: Option<&Lod>,
    version: u64,
    offset: crate::foundation::Transform,
) -> Result<()> {
    definition.validate_renderer("source", entity.index().index(), &spec)?;
    if let Some(lod) = instance {
        lod.validate()?;
    }
    let defaults = &definition.lod;
    let default_rule =
        (!defaults.thresholds.is_empty()).then(|| RuleTableEntry::from_defaults(defaults));
    let custom = instance
        .filter(|lod| !lod.levels.is_empty())
        .map(RuleTableEntry::from_lod);
    let rule = custom.as_ref().or(default_rule.as_ref());
    ensure(
        rule.map_or(1, |r| r.thresholds.len()) == definition.levels.len(),
        "source model LOD count mismatch",
    )?;
    let range = instance
        .map(|lod| lod.effective_range(defaults.lod_range))
        .or(defaults.lod_range);
    let lod = instance.cloned().unwrap_or_default();
    let node = build_node(
        ecs, entity, definition, &lod, rule, range, offset, &mut None,
    );
    let selected = rule.map(RuleTableEntry::compile).transpose()?;
    let shared = default_rule
        .as_ref()
        .map(RuleTableEntry::compile)
        .transpose()?;
    let remap = ecs
        .get_resource_or_init::<MeshDescriptors>()
        .retain_source(version, definition)?;
    let handle = remap.handle(0).ok_or_else(missing)?;
    let result = MeshRenderer::install(ecs, entity, handle, spec);
    ecs.resource_mut::<MeshDescriptors>().release(remap)?;
    result?;
    // Replacing a managed node through insert alone bypasses its on_remove hook.
    // Drain the outgoing leases and unlink the prior rule before scheduling a new one.
    if ecs.get::<LodCutNode>(entity).is_some() {
        ecs.entity_mut(entity).remove::<(
            LodCutNode,
            super::lod_cut::LodWindow,
            super::lod_cut::rules::EffectiveLod,
        )>();
    }
    if let Some(node) = node {
        let max_range = node.max_range;
        ecs.entity_mut(entity).insert(node);
        if let Some(rule) = selected {
            let mut table = ecs.get_resource_or_init::<LodRuleTable>();
            let default = shared.unwrap_or_else(|| rule.clone());
            let overridden = default != rule;
            table.queue(RuleEdit::Mount {
                entity,
                source: handle.rule_source(),
                rule: default,
                max_range,
                scale: lod.distance_scale,
            });
            if overridden {
                table.queue(RuleEdit::Override {
                    entity,
                    rule: Some(rule),
                });
            }
        }
    }
    Ok(())
}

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
    let mut tier_sets = HashMap::<(u32, Option<u32>), Option<Arc<[LodTierRef]>>>::new();
    for ((dest, local), row) in entities
        .iter()
        .zip(&cell.instances)
        .zip(&cell.cell.entities)
    {
        let (renderer, lod) = cell.validate_instance(row, local)?;
        let (Some(entity), Some(index)) = (*dest, local.model) else {
            continue;
        };
        ensure(
            ecs.get_entity(entity).is_ok()
                && seen.insert(entity)
                && ecs
                    .get::<PersistentId>(entity)
                    .is_none_or(|id| id.0 == row.id)
                && ecs.get::<MeshRenderer>(entity).is_none()
                && ecs.get::<LodCutNode>(entity).is_none(),
            "invalid or occupied Cell model destination",
        )?;
        let definition = &cell
            .models
            .get(index as usize)
            .ok_or_else(missing)?
            .definition;
        let spec = renderer.ok_or_else(missing)?;
        let rule = local
            .rule
            .map(|i| cell.rules.get(i as usize).ok_or_else(missing))
            .transpose()?;
        let lod = lod.unwrap_or_default();
        let node = build_node(
            ecs,
            entity,
            definition,
            &lod,
            rule,
            local.range,
            cell.cell.local_offset,
            tier_sets.entry((index, local.rule)).or_default(),
        );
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
            MeshRenderer::install(ecs, entity, handle, spec)?;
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
            MeshRenderer::remove(ecs, e);
        }
        return Err(error);
    }
    let mut table = ecs.resource_mut::<LodRuleTable>();
    for edit in edits {
        table.queue(edit);
    }
    Ok(())
}
