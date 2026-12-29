//! Source previews and live model editing. Cooked models use registered columns.
use crate::{
    ecs::{EcsWorld, Entity},
    fileloader::world_format::cell_codec::RuleTableEntry,
    foundation::{Error, Result, binary::sha256, ensure, math::Affine3},
    scene::{
        HlodMember, HlodProxy, Lod, MeshDescriptors, MeshRenderer, Pose, WorldBounds,
        WorldTransform,
        components::{LodSpec, MeshDefinition, MeshRendererSpec},
        streaming::lod_cut::rules::{LodRuleTable, RuleEdit},
        streaming::lod_cut::{FixedBounds, LodComponents},
    },
};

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
    placement: Affine3,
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
        Some((center, radius)) => WorldBounds::placed(placement, center, radius),
        None => {
            let model = ecs
                .get::<WorldTransform>(entity)
                .map(|wt| wt.model)
                .or_else(|| ecs.get::<Pose>(entity).map(Pose::affine))
                .unwrap_or_default();
            WorldBounds::from_model(model, definition)
        }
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
    placement: Affine3,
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
        placement,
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
