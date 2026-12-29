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
        HlodMember, HlodProxy, LocalTransform, Lod, MeshDescriptors, MeshRenderer, WorldBounds,
        WorldTransform,
        components::{LodSpec, MeshDefinition, MeshRendererSpec},
        streaming::lod_cut::rules::{LodRuleTable, RuleEdit},
        streaming::lod_cut::{FixedBounds, LodComponents},
    },
};
use std::collections::HashSet;

struct Selection {
    input: Lod,
    bounds: WorldBounds,
    fixed: bool,
    parent: Option<u32>,
    proxy: Option<u32>,
}

impl Selection {
    fn install(self, ecs: &mut EcsWorld, entity: Entity) {
        let mut e = ecs.entity_mut(entity);
        e.insert((self.input, self.bounds));
        if self.fixed {
            e.insert(FixedBounds);
        }
        if let Some(id) = self.parent {
            e.insert(HlodMember(id));
        }
        if let Some(id) = self.proxy {
            e.insert(HlodProxy(id));
        }
    }
}

fn selection(
    ecs: &EcsWorld,
    entity: Entity,
    definition: &MeshDefinition,
    lod: &LodSpec,
    range: Option<f32>,
    scale: f32,
    offset: crate::foundation::Transform,
) -> Option<Selection> {
    // A lone threshold does not limit visibility. With no range or group
    // gate the only possible target is always tier zero.
    if definition.levels.len() == 1
        && range.is_none()
        && lod.represents_group.is_none()
        && lod.parent_group.is_none()
    {
        return None;
    }
    let bounds = match lod.bounds_override {
        Some((center, radius)) => WorldBounds {
            center: Vec3::from_array(offset.point(center)),
            radius,
        },
        None => WorldBounds {
            center: ecs
                .get::<WorldTransform>(entity)
                .map(|wt| wt.model.w_axis.truncate())
                .or_else(|| {
                    ecs.get::<LocalTransform>(entity)
                        .map(|lt| Vec3::from_array(lt.0.translation))
                })
                .unwrap_or_default(),
            radius: (Vec3::from_array(definition.aabb_max) - Vec3::from_array(definition.aabb_min))
                .length()
                * 0.5,
        },
    };
    Some(Selection {
        input: Lod::single(range.unwrap_or(f32::MAX), scale),
        bounds,
        fixed: lod.bounds_override.is_some(),
        parent: lod.parent_group,
        proxy: lod.represents_group,
    })
}

/// Install a source model using exactly the same descriptors, tiers and rules as a cooked Cell.
pub fn install_source_model(
    ecs: &mut EcsWorld,
    entity: Entity,
    definition: &MeshDefinition,
    spec: MeshRendererSpec,
    instance: Option<&LodSpec>,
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
    instance: Option<&LodSpec>,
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
    let fallback = LodSpec::default();
    let lod = instance.unwrap_or(&fallback);
    let node = selection(
        ecs,
        entity,
        definition,
        lod,
        range,
        lod.distance_scale,
        offset,
    );
    let shared = default_rule
        .as_ref()
        .map(RuleTableEntry::compile)
        .transpose()?;
    let selected = custom.as_ref().map(RuleTableEntry::compile).transpose()?;
    let remap = ecs
        .get_resource_or_init::<MeshDescriptors>()
        .retain_source(version, definition)?;
    let handle = remap.handle(0).ok_or_else(missing)?;
    let result = MeshRenderer::install(ecs, entity, handle, spec);
    ecs.resource_mut::<MeshDescriptors>().release(remap)?;
    result?;
    // Replacing a managed node through insert alone bypasses its on_remove hook.
    // Drain the outgoing leases and unlink the prior rule before scheduling a new one.
    if ecs.get::<Lod>(entity).is_some() {
        ecs.entity_mut(entity).remove::<LodComponents>();
    }
    if let Some(node) = node {
        let max_range = node.input.max_range();
        node.install(ecs, entity);
        if let Some(default) = shared.or_else(|| selected.clone()) {
            let mut table = ecs.get_resource_or_init::<LodRuleTable>();
            table.queue(RuleEdit::Mount {
                entity,
                source: handle.rule_source(),
                rule: default,
                max_range,
                scale: lod.distance_scale,
            });
            if selected.is_some() {
                table.queue(RuleEdit::Override {
                    entity,
                    rule: selected,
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
                && ecs.get::<Lod>(entity).is_none(),
            "invalid or occupied Cell model destination",
        )?;
        let definition = &cell
            .models
            .get(index as usize)
            .ok_or_else(missing)?
            .definition;
        let spec = renderer.ok_or_else(missing)?;
        let lod = lod.unwrap_or_default();
        let node = selection(
            ecs,
            entity,
            definition,
            &lod,
            local.range,
            local.multiplier,
            cell.cell.local_offset,
        );
        pending.push((
            entity,
            index as usize,
            spec,
            node,
            local,
            !lod.levels.is_empty(),
        ));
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
        for (entity, index, spec, node, local, custom) in pending {
            let handle = remap.handle(index).ok_or_else(missing)?;
            MeshRenderer::install(ecs, entity, handle, spec)?;
            installed.push(entity);
            if let Some(node) = node {
                let max_range = node.input.max_range();
                node.install(ecs, entity);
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
                    if custom {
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
            ecs.entity_mut(e).remove::<LodComponents>();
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
