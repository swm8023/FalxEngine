//! Apply the root's interpolated motion only to the renderer's transform delta.
//! Physics queries, gameplay and hierarchy propagation retain the current tick.
use super::PhysicsPose;
use crate::{
    animation::{FixedClock, RuntimeAnimator},
    ecs::{EcsWorld, Entity, query::QueryState},
    scene::{Pose, WorldTransform, hierarchy, streaming},
};
use glam::{Affine3, EulerRot, Quat, Vec3};
use std::collections::HashMap;

pub(crate) struct Interpolation {
    roots: QueryState<(
        Entity,
        &'static PhysicsPose,
        &'static Pose,
        &'static WorldTransform,
    )>,
    current: HashMap<Entity, Affine3>,
    last: HashMap<Entity, Affine3>,
    stack: Vec<Entity>,
}

impl Interpolation {
    pub fn new(ecs: &mut EcsWorld) -> Self {
        Self {
            roots: ecs.query(),
            current: Default::default(),
            last: Default::default(),
            stack: vec![],
        }
    }

    pub fn collect(&mut self, ecs: &EcsWorld) {
        std::mem::swap(&mut self.last, &mut self.current);
        self.current.clear();
        let Some(clock) = ecs
            .get_resource::<FixedClock>()
            .filter(|c| c.is_interpolated())
        else {
            return;
        };
        let alpha = clock.render_alpha();
        for (root, motion, local, world) in self.roots.iter(ecs) {
            if motion.current == motion.previous || local != &motion.current
                || !streaming::active(ecs, root)
                // Skinned players already submit a render-only root correction in their palette.
                || ecs.get::<RuntimeAnimator>(root).and_then(RuntimeAnimator::render_root_pose).is_some()
            {
                continue;
            }
            let Some(model) = interpolated(motion, world.model, alpha) else {
                continue;
            };
            self.current.insert(root, model);
            let children = hierarchy::children(ecs, root);
            if children.is_empty() {
                continue;
            }
            let inverse = world.model.inverse();
            if !inverse.is_finite() {
                continue;
            }
            let delta = model * inverse;
            self.stack.extend_from_slice(children);
            while let Some(e) = self.stack.pop() {
                if ecs.get::<PhysicsPose>(e).is_some() {
                    continue;
                }
                if let Some(transform) = ecs.get::<WorldTransform>(e) {
                    self.current.insert(e, delta * transform.model);
                }
                self.stack.extend_from_slice(hierarchy::children(ecs, e));
            }
        }
    }

    /// Also send the logical matrix once when a body sleeps, leaves simulation or pauses.
    pub fn model(&self, entity: Entity, logical: Affine3, dirty: bool) -> Option<Affine3> {
        if self.current.is_empty() && self.last.is_empty() {
            return dirty.then_some(logical);
        }
        let display = self.current.get(&entity);
        (dirty || display != self.last.get(&entity)).then(|| display.copied().unwrap_or(logical))
    }
}

fn interpolated(motion: &PhysicsPose, model: Affine3, alpha: f32) -> Option<Affine3> {
    let (a, b) = (motion.previous, motion.current);
    if !a.valid() || !b.valid() || a.scale != b.scale || !model.is_finite() {
        return None;
    }
    let rotation = |[x, y, z]: [f32; 3]| Quat::from_euler(EulerRot::XYZEx, x, y, z);
    let local = Affine3::from_scale_rotation_translation(
        b.scale.into(),
        rotation(a.rotation).slerp(rotation(b.rotation), alpha),
        Vec3::from(a.translation).lerp(b.translation.into(), alpha),
    );
    // Preserve the already-resolved parent matrix and any Cell placement offset.
    let render = model * b.affine().inverse() * local;
    render.is_finite().then_some(render)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::ChildOf;

    #[test]
    fn interpolation_moves_children_and_restores_the_last_transform_on_pause() {
        let mut ecs = EcsWorld::new();
        let mut clock = FixedClock::default();
        clock.begin_frame(true, FixedClock::STEP * 0.5);
        ecs.insert_resource(clock);
        let mut cache = Interpolation::new(&mut ecs);
        let current = Pose {
            translation: [2., 0., 0.],
            ..Default::default()
        };
        let world = Affine3::from_translation(Vec3::X * 12.);
        let child_world = Affine3::from_translation(Vec3::X * 13.);
        let root = ecs
            .spawn((
                current,
                WorldTransform { model: world },
                PhysicsPose {
                    previous: Pose::default(),
                    current,
                },
            ))
            .id();
        let child = ecs
            .spawn((ChildOf(root), WorldTransform { model: child_world }))
            .id();
        cache.collect(&ecs);
        assert!((cache.model(root, world, false).unwrap().translation.x - 11.).abs() < 1e-4);
        assert!(
            (cache
                .model(child, child_world, false)
                .unwrap()
                .translation
                .x
                - 12.)
                .abs()
                < 1e-4
        );
        assert_eq!(ecs.get::<Pose>(root).unwrap(), &current);
        assert_eq!(ecs.get::<WorldTransform>(child).unwrap().model, child_world);
        ecs.resource_mut::<FixedClock>().begin_frame(false, 0.);
        cache.collect(&ecs);
        assert_eq!(cache.model(root, world, false), Some(world));
        assert_eq!(cache.model(child, child_world, false), Some(child_world));
        cache.collect(&ecs);
        assert_eq!(cache.model(root, world, false), None);
    }
}
