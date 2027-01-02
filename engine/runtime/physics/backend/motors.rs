//! A single capsule sweep implementation for fixed input, root motion and socket probes.
use super::*;
use crate::animation::{GroundHit, Motion, MovementBounds};
use rapier3d::{
    control::{CharacterAutostep, CharacterLength, KinematicCharacterController},
    parry::query::ShapeCastOptions,
};
use std::sync::Weak;

struct Capsule<'a> {
    controller: KinematicCharacterController,
    shape: &'a dyn rp::Shape,
    queries: rp::QueryPipeline<'a>,
    skin: f32,
}

impl<'a> Capsule<'a> {
    fn new(state: &'a Simulation, entity: Entity, object: &Object, up: Vec3) -> Self {
        let motor = object.spec.motor.unwrap();
        let spec = object.spec.collider.unwrap();
        let collider = &state.sim.colliders[object.collider.unwrap()];
        let scale = object.spec.scale.abs();
        let radius = motor.radius * scale.x.max(scale.z);
        let skin = (radius * 0.02).clamp(0.0001, 0.02);
        let controller = KinematicCharacterController {
            up,
            offset: CharacterLength::Absolute(skin),
            max_slope_climb_angle: motor.max_slope,
            min_slope_slide_angle: motor.max_slope,
            autostep: (motor.step_height > 0.).then_some(CharacterAutostep {
                max_height: CharacterLength::Absolute(motor.step_height),
                min_width: CharacterLength::Absolute(radius * 0.5),
                include_dynamic_bodies: false,
            }),
            snap_to_ground: (motor.snap_distance > 0.)
                .then_some(CharacterLength::Absolute(motor.snap_distance)),
            ..Default::default()
        };
        let queries = state.queries(PhysicsQueryFilter {
            layer: spec.layer,
            mask: spec.mask,
            exclude: Some(entity),
            include_sensors: false,
        });
        Self {
            controller,
            shape: collider.shape(),
            queries,
            skin,
        }
    }

    /// Query the actual supporting face. Rapier also classifies several
    /// non-walkable contacts as grounded for the purposes of sliding.
    fn support(&self, mut pose: rp::Pose) -> Option<rp::ColliderHandle> {
        let up = self.controller.up;
        let lift = self.skin * 2.;
        pose.translation += up * lift;
        let (handle, hit) = self.queries.cast_shape(
            &pose,
            -up,
            self.shape,
            ShapeCastOptions {
                max_time_of_impact: lift + self.skin * 1.5 + 0.001,
                stop_at_penetration: false,
                ..Default::default()
            },
        )?;
        (hit.normal1.dot(up) + 1.0e-4 >= self.controller.max_slope_climb_angle.cos())
            .then_some(handle)
    }

    fn sweep(&self, pose: rp::Pose, motion: Vec3) -> (Vec3, bool) {
        let mut ceiling = false;
        // Platform displacement is taken from the two committed transforms,
        // including rotation. Don't extrapolate the previous velocity again.
        let result =
            self.controller
                .move_shape(0., &self.queries, self.shape, &pose, motion, |hit| {
                    ceiling |= hit.hit.normal1.dot(self.controller.up) < -0.01;
                });
        (result.translation, ceiling)
    }

    fn carry(&self, pose: rp::Pose, platform: &Object) -> Vec3 {
        let now = *self.queries.bodies[platform.body].position();
        if now == platform.committed {
            return Vec3::ZERO;
        }
        let motion = (now * platform.committed.inverse()) * pose.translation - pose.translation;
        // The platform already occupies its end pose when queried. Ignore
        // that one shape while transporting its passenger through the world.
        let mut queries = self.queries;
        queries.filter.exclude_collider = platform.collider;
        let controller = KinematicCharacterController {
            snap_to_ground: None,
            autostep: None,
            ..self.controller
        };
        controller
            .move_shape(0., &queries, self.shape, &pose, motion, |_| {})
            .translation
    }
}

impl Simulation {
    pub(super) fn ensure_motors(&mut self, ecs: &mut EcsWorld, tick: u64, dt: f32) {
        if self.prepared == Some(tick) {
            return;
        }
        self.prepared = Some(tick);
        if self.stats.motors == 0 {
            return;
        }
        let mut targets = Vec::with_capacity(self.stats.motors);
        for (&entity, object) in &self.objects {
            let Some(motor) = object.spec.motor else {
                continue;
            };
            let Some(mut local) = ecs.get::<Pose>(entity).copied() else {
                continue;
            };
            let Some((mut position, _)) = bodies::world_pose(object.basis, local) else {
                continue;
            };
            let start = position.translation;
            let up = position.rotation * Vec3::Y;
            let capsule = Capsule::new(self, entity, object, up);
            if let Some(platform) = object
                .support
                .and_then(|handle| self.sim.colliders.get(handle))
                .and_then(|collider| self.objects.get(&owner(collider)))
                .filter(|p| p.spec.body.kind == BodyKind::Kinematic && p.spec.motor.is_none())
            {
                position.translation += capsule.carry(position, platform);
            }
            let input = ecs.get::<MotorInput>(entity).copied().unwrap_or_default();
            if input.jump {
                ecs.get_mut::<MotorInput>(entity).unwrap().jump = false;
            }
            let mut vertical = ecs
                .get::<MotorState>(entity)
                .map_or(0., |m| m.vertical_speed);
            if !vertical.is_finite() {
                vertical = 0.;
            }
            if vertical <= 0. && capsule.support(position).is_some() {
                vertical = if input.jump { motor.jump_speed } else { 0. };
            }
            vertical -= motor.gravity * dt;
            let velocity = Vec3::from(input.velocity);
            let velocity = if velocity.is_finite() {
                velocity - up * velocity.dot(up)
            } else {
                Vec3::ZERO
            };
            let (motion, ceiling) = capsule.sweep(position, (velocity + vertical * up) * dt);
            position.translation += motion;
            let grounded = vertical <= 0. && capsule.support(position).is_some();
            if grounded || (ceiling && vertical > 0.) {
                vertical = 0.;
            }
            local.translation = object
                .basis
                .inverse()
                .transform_point3(position.translation)
                .to_array();
            if !local.valid() {
                continue;
            }
            bodies::publish(ecs, entity, local);
            bodies::publish(
                ecs,
                entity,
                MotorState {
                    grounded,
                    vertical_speed: vertical,
                    displacement: (position.translation - start).to_array(),
                },
            );
            targets.push((entity, position));
        }
        // All input sweeps read one snapshot. Publish their targets together for animation.
        for (entity, position) in targets {
            let object = self.objects.get_mut(&entity).unwrap();
            if self.sim.bodies[object.body].position() == &position {
                continue;
            }
            self.sim.bodies[object.body].set_position(position, false);
            self.sim.colliders[object.collider.unwrap()].set_position(position);
            bodies::index_collider(&self.sim, &mut self.query_bvh, object);
        }
    }

    pub(super) fn refresh_support(&mut self, ecs: &mut EcsWorld) {
        if self.stats.motors == 0 {
            return;
        }
        let mut supports = Vec::with_capacity(self.stats.motors);
        for (&entity, object) in &self.objects {
            if object.spec.motor.is_none() {
                continue;
            }
            let Some(mut motor) = ecs.get_mut::<MotorState>(entity) else {
                continue;
            };
            let support = if motor.vertical_speed > 0. {
                None
            } else {
                let capsule =
                    Capsule::new(self, entity, object, object.committed.rotation * Vec3::Y);
                capsule.support(object.committed)
            };
            motor.grounded = support.is_some();
            if motor.grounded {
                motor.vertical_speed = 0.;
            }
            supports.push((entity, support));
        }
        for (entity, support) in supports {
            self.objects.get_mut(&entity).unwrap().support = support;
        }
    }
}

/// Exposes read-only sweeps to parallel animation jobs. Non-motor characters
/// retain the controller installed by the game, including its socket sampling.
pub(super) struct AnimationBridge {
    state: Weak<RwLock<Simulation>>,
    fallback: Arc<dyn CharacterController>,
}

impl Backend {
    fn installed(&self, ecs: &EcsWorld) -> bool {
        self.bridge.as_ref().is_some_and(|bridge| {
            let controller: Arc<dyn CharacterController> = bridge.clone();
            ecs.get_resource::<CharacterPhysics>()
                .is_some_and(|p| Arc::ptr_eq(&controller, &p.0))
        })
    }

    pub(super) fn restore_controller(&self, ecs: &mut EcsWorld) {
        if self.installed(ecs) {
            ecs.insert_resource(CharacterPhysics(
                self.bridge.as_ref().unwrap().fallback.clone(),
            ));
        }
    }

    pub(super) fn bind_controller(&mut self, ecs: &mut EcsWorld, active: bool) {
        if !active {
            self.restore_controller(ecs);
            self.bridge = None;
        } else if !self.installed(ecs) {
            let previous = ecs
                .remove_resource::<CharacterPhysics>()
                .unwrap_or_default();
            let bridge = Arc::new(AnimationBridge {
                state: Arc::downgrade(&self.state),
                fallback: previous.0,
            });
            ecs.insert_resource(CharacterPhysics(bridge.clone()));
            self.bridge = Some(bridge);
        }
    }
}

impl AnimationBridge {
    fn with_motor<T>(&self, actor: Entity, f: impl FnOnce(&Simulation, &Object) -> T) -> Option<T> {
        let state = self.state.upgrade()?;
        let state = state.read().ok()?;
        let object = state.objects.get(&actor)?;
        object.spec.motor?;
        Some(f(&state, object))
    }

    fn swept(&self, actor: Entity, root: Pose, intent: Motion) -> Option<Pose> {
        self.with_motor(actor, |state, object| {
            let Some((position, _)) = bodies::world_pose(object.basis, root) else {
                return root;
            };
            let mut next = root;
            MovementBounds::default().move_root(actor, &mut next, intent, 0.);
            let delta = object
                .basis
                .transform_vector3(Vec3::from(next.translation) - Vec3::from(root.translation));
            if delta != Vec3::ZERO && delta.is_finite() {
                let capsule = Capsule::new(state, actor, object, position.rotation * Vec3::Y);
                let (motion, _) = capsule.sweep(position, delta);
                next.translation = object
                    .basis
                    .inverse()
                    .transform_point3(position.translation + motion)
                    .to_array();
            }
            if next.valid() { next } else { root }
        })
    }
}

impl CharacterController for AnimationBridge {
    fn move_root(&self, actor: Entity, root: &mut Pose, intent: Motion, dt: f32) {
        if let Some(next) = self.swept(actor, *root, intent) {
            *root = next;
        } else {
            self.fallback.move_root(actor, root, intent, dt);
        }
    }

    fn root_at(
        &self,
        actor: Entity,
        start: Pose,
        end: Pose,
        intent: Motion,
        fraction: f32,
    ) -> Mat4 {
        // The player already supplied the partial intent at this notify time.
        self.swept(actor, start, intent).map_or_else(
            || self.fallback.root_at(actor, start, end, intent, fraction),
            |pose| Mat4::from(pose.affine()),
        )
    }

    fn ground(&self, actor: Entity, position: Vec3) -> Option<GroundHit> {
        self.with_motor(actor, |state, object| {
            let motor = object.spec.motor?;
            let collider = object.spec.collider?;
            let up = object.committed.rotation * Vec3::Y;
            let scale = object.spec.scale.abs();
            let reach = motor.radius * scale.x.max(scale.z)
                + motor.half_height * scale.y
                + motor.step_height
                + motor.snap_distance;
            let start = object.basis.transform_point3(position) + up * reach;
            let hit = state.ray(
                start,
                -up,
                reach * 2.,
                PhysicsQueryFilter {
                    layer: collider.layer,
                    mask: collider.mask,
                    exclude: Some(actor),
                    include_sensors: false,
                },
            )?;
            Some(GroundHit {
                position: object.basis.inverse().transform_point3(hit.point),
                normal: crate::animation::parent_normal_to_model(object.basis, hit.normal)?,
            })
        })
        .unwrap_or_else(|| self.fallback.ground(actor, position))
    }
}
