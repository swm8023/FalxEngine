//! Physics configuration lives on scene entities. Each running world owns its simulation.
mod backend;
mod components;
pub mod geometry;
pub(crate) mod interpolation;
mod links;
#[cfg(test)]
mod tests;
pub use crate::animation::FixedClock;
use crate::ecs::EcsWorld;
pub use backend::*;
pub use components::*;
pub use geometry::{CollisionMesh, CollisionSource, PhysicsMaterial, PhysicsMaterialRef};
pub use links::{Joint, JointType};

// A version update must not silently give physics a second set of math types.
const _: fn(rapier3d::prelude::Vector) -> glam::Vec3 = |v| v;
const _: fn(rapier3d::prelude::Rotation) -> glam::Quat = |q| q;

fn has_physics(ecs: &EcsWorld) -> bool {
    ecs.component_id::<Collider>().is_some()
        || ecs.component_id::<RigidBody>().is_some()
        || ecs.component_id::<CharacterMotor>().is_some()
}

/// Publish local edits, activity gates and newly mounted or unloaded Cells to queries.
/// No rigid body or clock is advanced here.
pub fn sync(ecs: &mut EcsWorld) {
    // Worlds without physics must not construct a Rapier scene or walk archetypes.
    if !has_physics(ecs) {
        return;
    }
    crate::profile_scope!(crate::profiler::MODULE_CPU, "Physics.Sync");
    geometry::prepare(ecs);
    links::sync(ecs);
    backend::sync(ecs);
}

pub(crate) fn begin_step(ecs: &mut EcsWorld, tick: u64, dt: f32) {
    sync(ecs);
    if has_physics(ecs) {
        crate::profile_scope!(crate::profiler::MODULE_CPU, "Physics.Characters");
        backend::prepare_motors(ecs, tick, dt);
    }
}

pub(crate) fn end_step(ecs: &mut EcsWorld, tick: u64, dt: f32) {
    if has_physics(ecs) {
        crate::profile_scope!(crate::profiler::MODULE_CPU, "Physics.Step");
        backend::step(ecs, tick, dt);
    }
}
