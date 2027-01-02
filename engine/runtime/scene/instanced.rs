//! Runtime batch owner. Its child entities use the normal MeshRenderer hooks,
//! propagation, change ticks, extraction, streaming and generation checks.
use super::streaming::lod_cut::{
    Lod,
    rules::{LodRuleTable, RuleEdit},
};
use super::{
    CellMembership, MeshDescriptors, MeshHandle, MeshRenderer, Pose, Visibility, WorldTransform,
    components::MeshRendererSpec,
};
use crate::fileloader::world_format::cell_codec::RuleTableEntry;
use crate::{
    ecs::{ChildOf, Component, EcsWorld, Entity, lifecycle::HookContext, world::DeferredWorld},
    foundation::{Error, Result, ensure},
};

#[derive(Component)]
#[component(immutable,on_discard=discard)]
pub struct InstancedMeshRenderer {
    model: MeshHandle,
    spec: MeshRendererSpec,
}
#[derive(Component)]
struct Member(Entity);

fn discard(mut world: DeferredWorld, ctx: HookContext) {
    let model = world
        .get::<InstancedMeshRenderer>(ctx.entity)
        .unwrap()
        .model;
    world.resource_mut::<MeshDescriptors>().drop_model(model);
}

impl InstancedMeshRenderer {
    pub fn spawn(
        world: &mut EcsWorld,
        model: MeshHandle,
        spec: MeshRendererSpec,
    ) -> Result<Entity> {
        let mut table = world
            .get_resource_mut::<MeshDescriptors>()
            .ok_or_else(|| Error("model table unavailable".into()))?;
        let definition = table
            .get(model)
            .ok_or_else(|| Error("stale instance model".into()))?;
        if table.geometry_only(model) {
            spec.validate()?;
            ensure(definition.uid == spec.mesh, "mismatched geometry")?;
        } else {
            definition.validate_renderer("instanced", 0, &spec)?;
        }
        let _retained = table.retain(model)?;
        Ok(world
            .spawn((
                Self { model, spec },
                Pose::default(),
                WorldTransform::default(),
            ))
            .id())
    }

    fn check(world: &EcsWorld, owner: Entity, ids: impl Iterator<Item = Entity>) -> Result<()> {
        ensure(world.get::<Self>(owner).is_some(), "missing instance owner")?;
        for id in ids {
            ensure(
                world.get::<Member>(id).is_some_and(|m| m.0 == owner)
                    && world
                        .get::<ChildOf>(id)
                        .is_some_and(|link| link.parent() == owner),
                "stale or foreign instance",
            )?;
        }
        Ok(())
    }

    /// All IDs have the ECS generation. Input transforms are local to the owner.
    pub fn add(
        world: &mut EcsWorld,
        owner: Entity,
        values: &[(Pose, bool)],
    ) -> Result<Vec<Entity>> {
        let batch = world
            .get::<Self>(owner)
            .ok_or_else(|| Error("missing instance owner".into()))?;
        let (model, spec) = (batch.model, batch.spec.clone());
        let membership = world.get::<CellMembership>(owner).copied();
        // Compile once for the entire add operation. Use the caller's model
        // handle so default edits reach both ordinary and explicit instances.
        let definition = world
            .resource::<MeshDescriptors>()
            .get(model)
            .ok_or_else(|| Error("stale instance model".into()))?;
        let defaults = &definition.lod;
        let managed = definition.levels.len() > 1 || defaults.lod_range.is_some();
        let max_range = defaults.lod_range.unwrap_or(f32::MAX);
        let rule = (!defaults.thresholds.is_empty())
            .then(|| RuleTableEntry::from_defaults(defaults).compile())
            .transpose()?;
        let mut added = Vec::with_capacity(values.len());
        for &(pose, visible) in values {
            let mut child = world.spawn((
                Member(owner),
                ChildOf(owner),
                pose,
                WorldTransform::default(),
                Visibility(visible),
            ));
            if let Some(cell) = membership {
                child.insert(cell);
            }
            let id = child.id();
            added.push(id);
            if let Err(e) = MeshRenderer::install(world, id, model, spec.clone()) {
                for item in added {
                    world.despawn(item);
                }
                return Err(e);
            }
            if managed {
                world.entity_mut(id).insert(Lod::single(max_range, 1.));
                if let Some(rule) = &rule {
                    world
                        .get_resource_or_init::<LodRuleTable>()
                        .queue(RuleEdit::Mount {
                            entity: id,
                            source: model.rule_source(),
                            rule: rule.clone(),
                            max_range,
                            scale: 1.,
                        });
                }
            }
        }
        Ok(added)
    }

    pub fn set_transforms(
        world: &mut EcsWorld,
        owner: Entity,
        edits: &[(Entity, Pose)],
    ) -> Result<()> {
        Self::check(world, owner, edits.iter().map(|x| x.0))?;
        for &(id, pose) in edits {
            if world.get::<Pose>(id) != Some(&pose) {
                world.entity_mut(id).insert(pose);
            }
        }
        Ok(())
    }

    pub fn set_visible(
        world: &mut EcsWorld,
        owner: Entity,
        ids: &[Entity],
        visible: bool,
    ) -> Result<()> {
        Self::check(world, owner, ids.iter().copied())?;
        for &id in ids {
            if world.get::<Visibility>(id) != Some(&Visibility(visible)) {
                world.entity_mut(id).insert(Visibility(visible));
            }
        }
        Ok(())
    }

    pub fn remove(world: &mut EcsWorld, owner: Entity, ids: &[Entity]) -> Result<()> {
        Self::check(world, owner, ids.iter().copied())?;
        let mut seen = std::collections::HashSet::new();
        for &id in ids {
            if seen.insert(id) {
                world.despawn(id);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::components::mesh_definition::tests::tower;
    #[test]
    fn driven_instanced_shared_model_generations_and_lifetime() {
        let mut w = EcsWorld::new();
        let (def, spec) = tower();
        let remap = w
            .get_resource_or_init::<MeshDescriptors>()
            .remap("test", "win", [(1, def)])
            .unwrap();
        let model = remap.handle(0).unwrap();
        let owner = InstancedMeshRenderer::spawn(&mut w, model, spec.clone()).unwrap();
        w.resource_mut::<MeshDescriptors>().release(remap).unwrap();
        let ordinary = w.spawn_empty().id();
        MeshRenderer::install(&mut w, ordinary, model, spec).unwrap();
        let ids = InstancedMeshRenderer::add(&mut w, owner, &[(Pose::default(), true); 2]).unwrap();
        assert_eq!(w.get::<Lod>(ids[0]).unwrap().max_range(), 300.);
        assert!(w.contains_resource::<LodRuleTable>());
        let pose = Pose {
            scale: [-1., 2., 1.],
            ..Default::default()
        };
        InstancedMeshRenderer::set_transforms(&mut w, owner, &[(ids[0], pose)]).unwrap();
        assert_eq!(w.get::<Pose>(ids[0]), Some(&pose));
        InstancedMeshRenderer::set_visible(&mut w, owner, &ids, false).unwrap();
        assert_eq!(w.get::<Visibility>(ids[1]), Some(&Visibility(false)));
        InstancedMeshRenderer::remove(&mut w, owner, &ids[..1]).unwrap();
        let next = InstancedMeshRenderer::add(&mut w, owner, &[(pose, true)]).unwrap()[0];
        assert_ne!(next, ids[0]);
        assert!(InstancedMeshRenderer::remove(&mut w, owner, &[next, ids[0]]).is_err());
        assert!(InstancedMeshRenderer::remove(&mut w, owner, &[ordinary]).is_err());
        assert_eq!(w.resource::<MeshDescriptors>().references(model), 4);
        w.despawn(owner);
        assert!(w.get_entity(next).is_err());
        assert_eq!(w.resource::<MeshDescriptors>().references(model), 1);
        w.despawn(ordinary);
        assert!(w.resource::<MeshDescriptors>().is_empty());
    }
}
