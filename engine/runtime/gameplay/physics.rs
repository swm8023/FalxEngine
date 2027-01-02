//! Gameplay-facing queries and commands. Keep Rapier handles inside the simulation.
use super::GameplayContext;
use crate::{
    animation::AnimationEvent,
    ecs::Entity,
    physics::{
        self, CharacterMotor, MotorInput, MotorState, PhysicsEvent, PhysicsHit, PhysicsQueryFilter,
        PhysicsStats, QueryShape,
    },
    scene::{EntityHandle, World, hierarchy, streaming},
};
use glam::{Mat4, Quat, Vec3};

/// A borrow of the active Play world. Query positions and directions use world coordinates.
pub struct GameplayPhysics<'a> {
    world: &'a mut World,
}

impl GameplayContext<'_> {
    pub fn physics(&mut self) -> GameplayPhysics<'_> {
        GameplayPhysics { world: self.world }
    }

    /// Contacts from the last completed step. Consume in on_after_physics to receive
    /// every tick once, including frames that perform multiple catch-up steps.
    pub fn physics_events(&self) -> &[PhysicsEvent] {
        physics::events(&self.world.ecs)
    }

    /// Notifications carry socket poses in the actor's parent frame. Resolve the
    /// live parent chain including the Cell offset before tracing from the muzzle.
    pub fn event_socket_world(&self, event: &AnimationEvent) -> Option<Mat4> {
        if event.world != self.world.instance_id
            || self.fixed_tick.is_some_and(|t| t != event.tick)
            || !streaming::active(&self.world.ecs, event.actor)
        {
            return None;
        }
        let parent = hierarchy::parent(&self.world.ecs, event.actor);
        let basis = hierarchy::pose_basis(&self.world.ecs, event.actor, parent).ok()?;
        Some(basis * event.socket?)
    }
}

impl PhysicsHit {
    /// Convert a query result into a reference that can be checked after a map change.
    pub fn handle(self) -> EntityHandle {
        EntityHandle {
            instance: self.world,
            entity: self.entity,
        }
    }
}

impl PhysicsEvent {
    /// End events can refer to an entity which has already left its Cell.
    pub fn handles(self) -> [EntityHandle; 2] {
        [self.a, self.b].map(|entity| EntityHandle {
            instance: self.world,
            entity,
        })
    }
}

impl GameplayPhysics<'_> {
    /// Refresh after structural edits or teleports when a query must see them
    /// immediately. The normal schedule already does this at simulation boundaries.
    pub fn sync(&mut self) {
        physics::sync(&mut self.world.ecs);
    }

    pub fn stats(&self) -> PhysicsStats {
        physics::stats(&self.world.ecs)
    }

    pub fn raycast(
        &self,
        origin: Vec3,
        direction: Vec3,
        distance: f32,
        filter: PhysicsQueryFilter,
    ) -> Option<PhysicsHit> {
        physics::raycast(&self.world.ecs, origin, direction, distance, filter)
    }

    pub fn cast_shape(
        &self,
        shape: QueryShape,
        origin: Vec3,
        rotation: Quat,
        displacement: Vec3,
        filter: PhysicsQueryFilter,
    ) -> Option<PhysicsHit> {
        physics::cast_shape(
            &self.world.ecs,
            shape,
            origin,
            rotation,
            displacement,
            filter,
        )
    }

    pub fn sphere_cast(
        &self,
        origin: Vec3,
        radius: f32,
        displacement: Vec3,
        filter: PhysicsQueryFilter,
    ) -> Option<PhysicsHit> {
        self.cast_shape(
            QueryShape::Sphere { radius },
            origin,
            Quat::IDENTITY,
            displacement,
            filter,
        )
    }

    pub fn capsule_cast(
        &self,
        origin: Vec3,
        radius: f32,
        half_height: f32,
        displacement: Vec3,
        filter: PhysicsQueryFilter,
    ) -> Option<PhysicsHit> {
        self.cast_shape(
            QueryShape::Capsule {
                radius,
                half_height,
            },
            origin,
            Quat::IDENTITY,
            displacement,
            filter,
        )
    }

    pub fn overlap_shape(
        &self,
        shape: QueryShape,
        origin: Vec3,
        rotation: Quat,
        filter: PhysicsQueryFilter,
    ) -> Vec<Entity> {
        physics::overlap_shape(&self.world.ecs, shape, origin, rotation, filter)
    }

    pub fn overlap_sphere(
        &self,
        origin: Vec3,
        radius: f32,
        filter: PhysicsQueryFilter,
    ) -> Vec<Entity> {
        physics::overlap_sphere(&self.world.ecs, origin, radius, filter)
    }

    pub fn overlap_box(
        &self,
        origin: Vec3,
        half_extents: Vec3,
        rotation: Quat,
        filter: PhysicsQueryFilter,
    ) -> Vec<Entity> {
        self.overlap_shape(QueryShape::Box { half_extents }, origin, rotation, filter)
    }

    pub fn apply_impulse(&mut self, entity: Entity, impulse: Vec3) -> bool {
        physics::apply_impulse(&mut self.world.ecs, entity, impulse)
    }

    pub fn apply_force(&mut self, entity: Entity, force: Vec3) -> bool {
        physics::apply_force(&mut self.world.ecs, entity, force)
    }

    /// Horizontal velocity in metres per second. Jump requests are consumed once.
    pub fn move_character(&mut self, entity: Entity, velocity: Vec3, jump: bool) -> bool {
        let ecs = &mut self.world.ecs;
        if !velocity.is_finite()
            || !streaming::active(ecs, entity)
            || ecs.get::<CharacterMotor>(entity).is_none()
        {
            return false;
        }
        let jump = jump || ecs.get::<MotorInput>(entity).is_some_and(|i| i.jump);
        ecs.entity_mut(entity).insert(MotorInput {
            velocity: velocity.to_array(),
            jump,
        });
        true
    }

    pub fn character_state(&self, entity: Entity) -> Option<MotorState> {
        self.world.ecs.get::<MotorState>(entity).copied()
    }
}
