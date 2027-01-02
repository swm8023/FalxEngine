//! One simulation per ECS world. Rapier handles never leave this module.
use super::components::*;
use crate::{
    animation::{CharacterController, CharacterPhysics},
    ecs::{Component, EcsWorld, Entity, Resource, WorldInstanceId, query::QueryState},
    scene::{Pose, hierarchy, streaming},
};
use glam::{EulerRot, Mat4, Quat, Vec3};
use rapier3d::{
    parry::partitioning::{Bvh, BvhLeafUpdateStatus, BvhWorkspace},
    prelude as rp,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock, RwLockReadGuard},
};

mod bodies;
mod events;
mod joints;
mod motors;
mod query;
#[cfg(test)]
mod tests;
mod vehicles;

use bodies::Object;
pub use bodies::{apply_force, apply_impulse};
pub use events::*;
pub use joints::*;
pub use query::*;
pub use vehicles::*;

#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct PhysicsSettings {
    pub gravity: Vec3,
}

impl Default for PhysicsSettings {
    fn default() -> Self {
        Self {
            gravity: Vec3::new(0., -9.81, 0.),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhysicsStats {
    pub tick: u64,
    pub bodies: usize,
    pub fixed: usize,
    pub kinematic: usize,
    pub dynamic: usize,
    pub sleeping: usize,
    pub colliders: usize,
    pub sensors: usize,
    pub motors: usize,
    pub joints: usize,
    pub broken_joints: usize,
    pub vehicles: usize,
    pub wheels: usize,
    pub contacts: usize,
    pub intersections: usize,
    pub events: usize,
    /// Entities skipped for invalid parameters, missing geometry or invalid hierarchy.
    pub skipped: usize,
}

#[derive(Resource)]
struct Backend {
    instance: WorldInstanceId,
    state: Arc<RwLock<Simulation>>,
    bridge: Option<Arc<motors::AnimationBridge>>,
    events: Vec<PhysicsEvent>,
    breaks: Vec<JointBreakEvent>,
    bodies: bodies::BodyQuery,
    joints: QueryState<(Entity, &'static PhysicsJoint)>,
    vehicles: QueryState<(Entity, &'static RaycastVehicle)>,
}

impl Backend {
    fn new(ecs: &mut EcsWorld, instance: WorldInstanceId) -> Self {
        Self {
            instance,
            state: Arc::new(RwLock::new(Simulation {
                world: instance,
                sim: rp::PhysicsWorld::default(),
                objects: BTreeMap::new(),
                joints: BTreeMap::new(),
                vehicles: BTreeMap::new(),
                query_bvh: Bvh::default(),
                query_workspace: BvhWorkspace::default(),
                pairs: events::Pairs::default(),
                stats: PhysicsStats::default(),
                prepared: None,
            })),
            bridge: None,
            events: Vec::new(),
            breaks: Vec::new(),
            bodies: ecs.query_filtered(),
            joints: ecs.query(),
            vehicles: ecs.query(),
        }
    }
}

struct Simulation {
    world: WorldInstanceId,
    sim: rp::PhysicsWorld,
    objects: BTreeMap<Entity, Object>,
    joints: BTreeMap<Entity, joints::Binding>,
    vehicles: BTreeMap<Entity, vehicles::Vehicle>,
    // A collision-only step would drain the solver's pending body/island changes.
    // Index the same colliders separately so paused edits are immediately queryable.
    query_bvh: Bvh,
    query_workspace: BvhWorkspace,
    pairs: events::Pairs,
    stats: PhysicsStats,
    prepared: Option<u64>,
}

fn owner(collider: &rp::Collider) -> Entity {
    Entity::from_bits(collider.user_data as u64)
}

fn backend(ecs: &EcsWorld) -> Option<&Backend> {
    let backend = ecs.get_resource::<Backend>()?;
    (ecs.get_resource::<PhysicsInstance>()?.0 == backend.instance).then_some(backend)
}

fn read(ecs: &EcsWorld) -> Option<RwLockReadGuard<'_, Simulation>> {
    Some(backend(ecs)?.state.read().expect("physics state"))
}

/// Statistics for the last synchronization or completed fixed step in this world.
pub fn stats(ecs: &EcsWorld) -> PhysicsStats {
    read(ecs).map_or_else(PhysicsStats::default, |s| s.stats)
}

/// All pairs from the last completed fixed step, stable until the next step.
pub fn events(ecs: &EcsWorld) -> &[PhysicsEvent] {
    backend(ecs).map_or(&[], |b| &b.events)
}

/// Publish edits and unloads without integrating time or consuming gameplay commands.
pub(crate) fn sync(ecs: &mut EcsWorld) {
    let instance = ecs
        .get_resource_or_insert_with(|| PhysicsInstance(WorldInstanceId::next()))
        .0;
    if backend(ecs).is_none() {
        if let Some(old) = ecs.remove_resource::<Backend>() {
            old.restore_controller(ecs);
        }
        let new = Backend::new(ecs, instance);
        ecs.insert_resource(new);
    }
    ecs.resource_scope::<Backend, _>(|ecs, mut backend| {
        let has_motors = {
            let Backend {
                state,
                bodies,
                joints,
                vehicles,
                ..
            } = &mut *backend;
            let mut state = state.write().expect("physics state");
            state.sync_objects(ecs, bodies);
            state.sync_joints(ecs, joints);
            state.sync_vehicles(ecs, vehicles);
            state.stats.motors > 0
        };
        backend.bind_controller(ecs, has_motors);
    });
}

/// Integrate unanimated input, platform motion, jump and gravity before animation.
pub(crate) fn prepare_motors(ecs: &mut EcsWorld, tick: u64, dt: f32) {
    if !dt.is_finite() || dt <= 0.0 {
        return;
    }
    if backend(ecs).is_none() {
        sync(ecs);
    }
    ecs.resource_scope::<Backend, _>(|ecs, backend| {
        let mut state = backend.state.write().expect("physics state");
        state.ensure_motors(ecs, tick, dt);
    });
}

/// Commit root motion and kinematic targets, simulate once and publish local poses.
pub(crate) fn step(ecs: &mut EcsWorld, tick: u64, dt: f32) {
    if !dt.is_finite() || dt <= 0.0 {
        return;
    }
    if backend(ecs).is_none() {
        sync(ecs);
    }
    ecs.resource_scope::<Backend, _>(|ecs, mut backend| {
        let Backend {
            state,
            events,
            breaks,
            ..
        } = &mut *backend;
        let mut state = state.write().expect("physics state");
        state.ensure_motors(ecs, tick, dt);
        state.sim.integration_parameters.dt = dt;
        state.sim.gravity = ecs
            .get_resource::<PhysicsSettings>()
            .filter(|s| s.gravity.is_finite())
            .copied()
            .unwrap_or_default()
            .gravity;
        state.apply_inputs(ecs);
        state.drive_vehicles(ecs, dt);
        let sensors = events::SensorStarts::default();
        state.sim.step_with_events(&(), &sensors);
        state.write_back(ecs);
        state.publish_vehicles(ecs, tick);
        state.publish_events(tick, events, sensors);
        state.break_joints(ecs, tick, breaks);
        state.stats.tick = tick;
    });
}
