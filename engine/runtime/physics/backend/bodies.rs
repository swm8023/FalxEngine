use super::*;
use crate::ecs::{DetectChangesMut, Or, With, component::Mutable};

pub(super) type BodyQuery = QueryState<
    (
        Entity,
        Option<&'static Pose>,
        Option<&'static streaming::StreamingActivity>,
    ),
    Or<(With<RigidBody>, With<Collider>, With<CharacterMotor>)>,
>;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Spec {
    pub body: RigidBody,
    pub collider: Option<Collider>,
    pub motor: Option<CharacterMotor>,
    pub scale: Vec3,
    mesh_version: Option<u64>,
}

pub(super) struct Object {
    pub body: rp::RigidBodyHandle,
    pub collider: Option<rp::ColliderHandle>,
    pub spec: Spec,
    pub basis: Mat4,
    /// Last pose committed by the solver. Sync may publish a newer kinematic target.
    pub committed: rp::Pose,
    pub support: Option<rp::ColliderHandle>,
    indexed: rp::Pose,
    local: Pose,
    previous: Pose,
    live: bool,
}

pub(super) fn basis(ecs: &EcsWorld, entity: Entity) -> Option<Mat4> {
    let basis = hierarchy::pose_basis(ecs, entity, hierarchy::parent(ecs, entity)).ok()?;
    (basis.is_finite() && basis.determinant() != 0.).then_some(basis)
}

pub(super) fn world_pose(basis: Mat4, local: Pose) -> Option<(rp::Pose, Vec3)> {
    if !local.valid() {
        return None;
    }
    let model = basis * Mat4::from(local.affine());
    if !model.is_finite() || model.determinant() == 0. {
        return None;
    }
    let (scale, rotation, position) = model.to_scale_rotation_translation();
    if !scale.is_finite() || scale.abs().min_element() <= 0. || !rotation.is_finite() {
        return None;
    }
    Some((rp::Pose::from_parts(position, rotation.normalize()), scale))
}

fn local_pose(basis: Mat4, world: rp::Pose, scale: Vec3, local: Pose) -> Option<Pose> {
    let model = basis.inverse()
        * Mat4::from_scale_rotation_translation(scale, world.rotation, world.translation)
        * Mat4::from_scale(Vec3::from(local.scale).recip());
    if !model.is_finite() {
        return None;
    }
    let rotation = model.to_scale_rotation_translation().1.normalize();
    let (x, y, z) = rotation.to_euler(EulerRot::XYZEx);
    let pose = Pose {
        translation: model.w_axis.truncate().to_array(),
        rotation: [x, y, z],
        ..local
    };
    pose.valid().then_some(pose)
}

impl Spec {
    fn resolve(
        ecs: &EcsWorld,
        entity: Entity,
        scale: Vec3,
    ) -> Option<(Spec, Option<rp::SharedShape>)> {
        let mut body = ecs.get::<RigidBody>(entity).copied().unwrap_or(RigidBody {
            kind: BodyKind::Static,
            ..Default::default()
        });
        let mut collider = ecs.get::<Collider>(entity).copied();
        let motor = ecs.get::<CharacterMotor>(entity).copied();
        if let Some(m) = motor {
            if !m.valid() {
                return None;
            }
            // A motor always owns one solid capsule. An optional collider supplies
            // its layers and material without introducing a second physical shape.
            body.kind = BodyKind::Kinematic;
            collider = Some(Collider {
                shape: ColliderShape::Capsule,
                radius: m.radius,
                half_height: m.half_height,
                offset: [0.; 3],
                sensor: false,
                ..collider.unwrap_or_default()
            });
        }
        collider = collider.map(|c| super::super::geometry::effective_collider(ecs, entity, c));
        if !body.valid() {
            return None;
        }
        let mut mesh = None;
        if let Some(c) = collider {
            // Motors also allow a zero-length segment (a sphere).
            if motor.is_none() && !c.valid() {
                return None;
            }
            if !c.friction.is_finite() || c.friction < 0. || !(0.0..=1.0).contains(&c.restitution) {
                return None;
            }
            if matches!(c.shape, ColliderShape::ConvexHull | ColliderShape::TriMesh) {
                mesh = Some(super::super::geometry::mesh_shape(ecs, entity)?);
            }
        }
        let mesh_version = mesh.as_ref().map(|(version, _)| *version);
        Some((
            Spec {
                body,
                collider,
                motor,
                scale,
                mesh_version,
            },
            mesh.map(|(_, shape)| shape),
        ))
    }

    fn shape(&self, c: Collider, mesh: Option<rp::SharedShape>) -> Option<rp::SharedShape> {
        let scale = self.scale.abs();
        let radius = c.radius * scale.x.max(scale.z);
        let half_height = c.half_height * scale.y;
        match c.shape {
            ColliderShape::Box => QueryShape::Box {
                half_extents: Vec3::from(c.size) * scale * 0.5,
            }
            .build(),
            ColliderShape::Sphere => QueryShape::Sphere {
                radius: c.radius * scale.max_element(),
            }
            .build(),
            ColliderShape::Capsule => QueryShape::Capsule {
                radius,
                half_height,
            }
            .build(),
            ColliderShape::Cylinder
                if radius.is_finite()
                    && radius > 0.
                    && half_height.is_finite()
                    && half_height > 0. =>
            {
                Some(rp::SharedShape::cylinder(half_height, radius))
            }
            ColliderShape::Cylinder => None,
            // The geometry cache keys its baked shape by the signed world scale.
            ColliderShape::ConvexHull | ColliderShape::TriMesh => mesh,
        }
    }

    fn spawn(
        self,
        sim: &mut rp::PhysicsWorld,
        entity: Entity,
        position: rp::Pose,
        mesh: Option<rp::SharedShape>,
        basis: Mat4,
        local: Pose,
    ) -> Option<Object> {
        let mut builder = match self.body.kind {
            BodyKind::Static => rp::RigidBodyBuilder::fixed(),
            BodyKind::Kinematic => rp::RigidBodyBuilder::kinematic_position_based(),
            BodyKind::Dynamic => rp::RigidBodyBuilder::dynamic(),
        }
        .pose(position)
        .user_data(entity.to_bits() as u128)
        .gravity_scale(self.body.gravity_scale)
        .linear_damping(self.body.linear_damping)
        .angular_damping(self.body.angular_damping)
        .ccd_enabled(self.body.ccd);
        if self.body.lock_rotation {
            builder = builder.lock_rotations();
        }
        // Rapier wheel braking reads local inverse mass even for a fixed or
        // kinematic road. Give those bodies zero inverse mass at the source.
        let mass = match self.body.kind {
            BodyKind::Dynamic => self.body.mass,
            BodyKind::Static | BodyKind::Kinematic => 0.,
        };
        let (body, collider) = if let Some(c) = self.collider {
            let shape = self.shape(c, mesh)?;
            let types = if c.sensor {
                rp::ActiveCollisionTypes::all()
            } else {
                rp::ActiveCollisionTypes::default()
                    | rp::ActiveCollisionTypes::KINEMATIC_FIXED
                    | rp::ActiveCollisionTypes::KINEMATIC_KINEMATIC
            };
            let builder_c = rp::ColliderBuilder::new(shape)
                .translation(self.scale * Vec3::from(c.offset))
                .user_data(entity.to_bits() as u128)
                .sensor(c.sensor)
                .active_events(if c.sensor {
                    rp::ActiveEvents::COLLISION_EVENTS
                } else {
                    rp::ActiveEvents::empty()
                })
                .collision_groups(query::groups(c.layer, c.mask))
                .active_collision_types(types)
                .friction(c.friction)
                .restitution(c.restitution)
                .mass(mass);
            let (b, c) = sim.insert(builder, builder_c);
            (b, Some(c))
        } else {
            (sim.insert_body(builder.additional_mass(mass)), None)
        };
        // Impulses issued on the first frame need the final inverse mass already.
        sim.bodies[body].recompute_mass_properties_from_colliders(&sim.colliders);
        Some(Object {
            body,
            collider,
            spec: self,
            basis,
            committed: position,
            indexed: position,
            local,
            previous: local,
            support: None,
            live: true,
        })
    }
}

fn remove(sim: &mut rp::PhysicsWorld, index: &mut Bvh, object: &Object) {
    if let Some(c) = object.collider {
        index.remove(c.into_raw_parts().0);
    }
    sim.remove_body(object.body);
}

pub(super) fn index_collider(sim: &rp::PhysicsWorld, index: &mut Bvh, object: &mut Object) {
    if let Some(c) = object.collider {
        object.indexed = *sim.bodies[object.body].position();
        // Reinsert sparse edits instead of growing the ancestor bounds forever.
        let _ = index.reinsert_or_update_with_change_detection(
            sim.colliders[c].compute_aabb(),
            c.into_raw_parts().0,
            sim.integration_parameters.prediction_distance(),
        );
    }
}

impl Simulation {
    fn sync_one(&mut self, ecs: &EcsWorld, entity: Entity, local: Pose) -> Option<bool> {
        let basis = basis(ecs, entity)?;
        let (position, scale) = match self.objects.get(&entity) {
            Some(o) if local == o.local && basis == o.basis => {
                (*self.sim.bodies[o.body].position(), o.spec.scale)
            }
            _ => world_pose(basis, local)?,
        };
        let (mut spec, mesh) = Spec::resolve(ecs, entity, scale)?;
        if let Some(object) = self.objects.get_mut(&entity) {
            // Decomposing a rotating TRS introduces tiny changes in column lengths.
            if spec.scale.abs_diff_eq(object.spec.scale, 1.0e-5) {
                spec.scale = object.spec.scale;
            }
            if object.spec == spec {
                if local != object.local || basis != object.basis {
                    self.sim.bodies[object.body].set_position(position, true);
                    if let Some(c) = object.collider {
                        let collider = &mut self.sim.colliders[c];
                        let offset = *collider.position_wrt_parent().unwrap();
                        collider.set_position(position * offset);
                        index_collider(&self.sim, &mut self.query_bvh, object);
                    }
                    if spec.body.kind != BodyKind::Kinematic || spec.motor.is_some() {
                        // A scripted teleport must not impart platform velocity.
                        object.committed = position;
                        object.previous = local;
                        object.support = None;
                    }
                    object.local = local;
                    object.basis = basis;
                }
                object.live = true;
                return Some(false);
            }
        }
        let mut object = spec.spawn(&mut self.sim, entity, position, mesh, basis, local)?;
        index_collider(&self.sim, &mut self.query_bvh, &mut object);
        if let Some(old) = self.objects.insert(entity, object) {
            remove(&mut self.sim, &mut self.query_bvh, &old);
            return Some(true);
        }
        Some(false)
    }

    pub(super) fn sync_objects(&mut self, ecs: &mut EcsWorld, query: &mut BodyQuery) {
        let mut skipped = 0;
        let mut replaced = Vec::new();
        for (entity, local, activity) in query.iter(ecs) {
            if activity.is_some_and(|a| !a.is_active()) {
                continue;
            }
            match local.and_then(|&pose| self.sync_one(ecs, entity, pose)) {
                Some(true) => replaced.push(entity),
                Some(false) => {}
                None => skipped += 1,
            }
        }
        let reconfigured = !replaced.is_empty();
        // Removing a motor or rigid body can leave a static collider behind.
        for entity in replaced {
            let spec = self.objects[&entity].spec;
            if spec.motor.is_none() && ecs.get::<MotorState>(entity).is_some() {
                ecs.entity_mut(entity).remove::<MotorState>();
            }
            if spec.body.kind != BodyKind::Dynamic {
                ecs.entity_mut(entity)
                    .remove::<(ExternalForce, ExternalImpulse)>();
            }
            if spec.body.kind == BodyKind::Static {
                ecs.entity_mut(entity).remove::<(PhysicsPose, Velocity)>();
            }
        }
        let before = self.objects.len();
        self.objects.retain(|&entity, object| {
            let live = std::mem::take(&mut object.live);
            if !live {
                remove(&mut self.sim, &mut self.query_bvh, object);
                if let Ok(mut row) = ecs.get_entity_mut(entity) {
                    row.remove::<(PhysicsPose, MotorState, ExternalForce, ExternalImpulse)>();
                    if !row.contains::<RigidBody>() {
                        row.remove::<Velocity>();
                    }
                }
            }
            live
        });
        if reconfigured || before != self.objects.len() {
            self.pairs.retire_missing(&self.objects, &mut self.stats);
        }
        self.stats.skipped = skipped;
        self.stats.bodies = self.objects.len();
        self.stats.colliders = self.sim.colliders.len();
        self.stats.dynamic = 0;
        self.stats.kinematic = 0;
        self.stats.fixed = 0;
        self.stats.sleeping = 0;
        self.stats.sensors = 0;
        self.stats.motors = 0;
        for (&entity, object) in &mut self.objects {
            match object.spec.body.kind {
                BodyKind::Static => self.stats.fixed += 1,
                BodyKind::Kinematic => self.stats.kinematic += 1,
                BodyKind::Dynamic => {
                    self.stats.dynamic += 1;
                    self.stats.sleeping += self.sim.bodies[object.body].is_sleeping() as usize;
                }
            }
            self.stats.sensors += object.spec.collider.is_some_and(|c| c.sensor) as usize;
            if object.spec.motor.is_some() {
                self.stats.motors += 1;
                // A replaced collider on the same entity is a new surface.
                // Never carry the passenger across a despawn or shape change.
                object.support = object.support.filter(|h| self.sim.colliders.contains(*h));
                if object.support.is_none()
                    && let Some(mut state) = ecs.get_mut::<MotorState>(entity)
                    && state.grounded
                {
                    state.grounded = false;
                }
            }
        }
    }

    pub(super) fn apply_inputs(&mut self, ecs: &mut EcsWorld) {
        for (&entity, object) in &mut self.objects {
            match object.spec.body.kind {
                BodyKind::Static => {}
                BodyKind::Kinematic => {
                    let Some((target, _)) = ecs
                        .get::<Pose>(entity)
                        .and_then(|&local| world_pose(basis(ecs, entity)?, local))
                    else {
                        continue;
                    };
                    let body = &mut self.sim.bodies[object.body];
                    // Restore the preceding solver pose so Rapier derives the real
                    // velocity even if sync exposed the new target several times.
                    body.set_position(object.committed, false);
                    body.set_next_kinematic_position(target);
                }
                BodyKind::Dynamic => {
                    if let Some(velocity) = ecs.get::<Velocity>(entity) {
                        let linear = Vec3::from(velocity.linear);
                        let angular = if object.spec.body.lock_rotation {
                            Vec3::ZERO
                        } else {
                            Vec3::from(velocity.angular)
                        };
                        if linear.is_finite() && self.sim.bodies[object.body].linvel() != linear {
                            self.sim.bodies[object.body].set_linvel(linear, true);
                        }
                        if angular.is_finite() && self.sim.bodies[object.body].angvel() != angular {
                            self.sim.bodies[object.body].set_angvel(angular, true);
                        }
                    }
                    if let Some(mut force) = ecs.get_mut::<ExternalForce>(entity)
                        && force.0 != [0.; 3]
                    {
                        let value = Vec3::from(std::mem::take(&mut force.0));
                        if value.is_finite() && value != Vec3::ZERO {
                            self.sim.bodies[object.body].add_force(value, true);
                        }
                    }
                    if let Some(mut impulse) = ecs.get_mut::<ExternalImpulse>(entity)
                        && impulse.0 != [0.; 3]
                    {
                        let value = Vec3::from(std::mem::take(&mut impulse.0));
                        if value.is_finite() && value != Vec3::ZERO {
                            self.sim.bodies[object.body].apply_impulse(value, true);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn write_back(&mut self, ecs: &mut EcsWorld) {
        self.stats.sleeping = 0;
        // Parents are resolved first, so a child converts through its parent's
        // new transform even when ECS allocation order is reversed.
        let mut moving: Vec<_> = self
            .objects
            .iter_mut()
            .filter(|(_, o)| o.spec.body.kind != BodyKind::Static)
            .collect();
        // Count real changes. Sync already indexed platform targets and
        // prepare_motors already indexed the input sweeps.
        let leaves = self.stats.colliders;
        let bulk = leaves > 2
            && moving
                .iter()
                .filter(|(_, o)| {
                    o.collider.is_some() && o.indexed != *self.sim.bodies[o.body].position()
                })
                .count()
                * leaves.ilog2() as usize
                >= leaves;
        let mut refit = false;
        if moving
            .iter()
            .any(|(e, _)| hierarchy::parent(ecs, **e).is_some())
        {
            moving.sort_by_cached_key(|(entity, _)| {
                std::iter::successors(hierarchy::parent(ecs, **entity), |&p| {
                    hierarchy::parent(ecs, p)
                })
                .take(ecs.entity_count() as usize)
                .count()
            });
        }
        for (&entity, object) in moving {
            let Some(mut local) = ecs.get::<Pose>(entity).copied() else {
                continue;
            };
            let Some(basis) = basis(ecs, entity) else {
                continue;
            };
            let body = &self.sim.bodies[object.body];
            let position = *body.position();
            let velocity = Velocity {
                linear: body.linvel().to_array(),
                angular: body.angvel().to_array(),
            };
            let reset_force = body.user_force() != Vec3::ZERO;
            if body.is_dynamic() {
                self.stats.sleeping += body.is_sleeping() as usize;
                if (position != object.committed || basis != object.basis)
                    && let Some(next) = local_pose(basis, position, object.spec.scale, local)
                {
                    local = next;
                    publish(ecs, entity, local);
                }
            }
            if reset_force {
                self.sim.bodies[object.body].reset_forces(false);
            }
            if position != object.indexed
                && let Some(c) = object.collider
            {
                if bulk {
                    object.indexed = position;
                    let update = self.query_bvh.insert_or_update_partially(
                        self.sim.colliders[c].compute_aabb(),
                        c.into_raw_parts().0,
                        self.sim.integration_parameters.prediction_distance(),
                    );
                    refit |= !matches!(update, BvhLeafUpdateStatus::Unchanged);
                } else {
                    index_collider(&self.sim, &mut self.query_bvh, object);
                }
            }
            if object.spec.motor.is_some()
                && let Some(mut motor) = ecs.get_mut::<MotorState>(entity)
            {
                motor.displacement =
                    (position.translation - object.committed.translation).to_array();
            }
            publish(ecs, entity, velocity);
            publish(
                ecs,
                entity,
                PhysicsPose {
                    previous: object.previous,
                    current: local,
                },
            );
            object.previous = local;
            object.local = local;
            object.basis = basis;
            object.committed = position;
        }
        if refit {
            // Parry skips some ancestor updates during incremental optimization.
            // A refit must follow it, before any support probes or scene queries.
            if self.stats.tick.is_multiple_of(4) {
                self.query_bvh
                    .optimize_incremental(&mut self.query_workspace);
                self.query_bvh.refit(&mut self.query_workspace);
            } else {
                self.query_bvh.refit_without_opt();
            }
        }
        self.refresh_support(ecs);
    }
}

pub(super) fn publish<T: Component<Mutability = Mutable> + PartialEq>(
    ecs: &mut EcsWorld,
    entity: Entity,
    value: T,
) {
    if let Some(mut current) = ecs.get_mut::<T>(entity) {
        current.set_if_neq(value);
    } else {
        ecs.entity_mut(entity).insert(value);
    }
}

fn accepts_force(ecs: &EcsWorld, entity: Entity) -> bool {
    streaming::active(ecs, entity)
        && ecs.get::<CharacterMotor>(entity).is_none()
        && ecs
            .get::<RigidBody>(entity)
            .is_some_and(|b| b.kind == BodyKind::Dynamic && b.valid())
}

/// Accumulate a world-space force at the centre of mass for exactly one fixed step.
pub fn apply_force(ecs: &mut EcsWorld, entity: Entity, force: Vec3) -> bool {
    let total = force
        + ecs
            .get::<ExternalForce>(entity)
            .map_or(Vec3::ZERO, |f| Vec3::from(f.0));
    if !total.is_finite() || !accepts_force(ecs, entity) {
        return false;
    }
    publish(ecs, entity, ExternalForce(total.to_array()));
    true
}

/// Accumulate a world-space impulse for the next fixed step, including newly spawned bodies.
pub fn apply_impulse(ecs: &mut EcsWorld, entity: Entity, impulse: Vec3) -> bool {
    let total = impulse
        + ecs
            .get::<ExternalImpulse>(entity)
            .map_or(Vec3::ZERO, |f| Vec3::from(f.0));
    if !total.is_finite() || !accepts_force(ecs, entity) {
        return false;
    }
    publish(ecs, entity, ExternalImpulse(total.to_array()));
    true
}
